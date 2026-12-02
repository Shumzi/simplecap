//! Screen recording: Windows Graphics Capture -> fixed-rate frame pacer -> Media Foundation H.264/AAC MP4.

use crate::audio::{self, Ring};
use crate::screen::MonitorInfo;
use crate::settings::Quality;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::encoder::{
    AudioSettingsBuilder, ContainerSettingsBuilder, VideoEncoder, VideoSettingsBuilder, VideoSettingsSubType,
};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings, MinimumUpdateIntervalSettings,
    SecondaryWindowSettings, Settings,
};

const MAX_WIDTH: u32 = 2560;

/// Latest captured frame, already cropped/scaled and stored bottom-up BGRA (what the encoder wants).
type Slot = Arc<Mutex<Option<Arc<Vec<u8>>>>>;

#[derive(Clone)]
struct Geometry {
    /// Crop rectangle inside the monitor, in physical pixels.
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    /// 1 = native, 2 = half size.
    div: u32,
    out_w: u32,
    out_h: u32,
}

impl Geometry {
    fn new(crop: (u32, u32, u32, u32), mon: &MonitorInfo) -> Result<Self, String> {
        let (x, y) = (crop.0.min(mon.width - 1), crop.1.min(mon.height - 1));
        let w = crop.2.min(mon.width - x);
        let h = crop.3.min(mon.height - y);
        let div = if w > MAX_WIDTH { 2 } else { 1 };
        // H.264 needs even dimensions.
        let out_w = (w / div) & !1;
        let out_h = (h / div) & !1;
        if out_w < 16 || out_h < 16 {
            return Err("The selected area is too small to record".into());
        }
        Ok(Self { x, y, w: out_w * div, h: out_h * div, div, out_w, out_h })
    }
}

struct Flags {
    geo: Geometry,
    slot: Slot,
    min_interval: Duration,
    got_frame: Arc<AtomicBool>,
}

struct Capturer {
    flags: Flags,
    last: Option<Instant>,
}

impl GraphicsCaptureApiHandler for Capturer {
    type Flags = Flags;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self { flags: ctx.flags, last: None })
    }

    fn on_frame_arrived(&mut self, frame: &mut Frame, _: InternalCaptureControl) -> Result<(), Self::Error> {
        if self.last.is_some_and(|t| t.elapsed() < self.flags.min_interval) {
            return Ok(());
        }
        let g = &self.flags.geo;
        if g.x + g.w > frame.width() || g.y + g.h > frame.height() {
            return Ok(()); // display mode changed mid-recording; keep the last good frame
        }
        self.last = Some(Instant::now());
        let mut fb = frame.buffer_crop(g.x, g.y, g.x + g.w, g.y + g.h)?;
        let pitch = fb.row_pitch() as usize;
        let src = fb.as_raw_buffer();
        let (ow, oh) = (g.out_w as usize, g.out_h as usize);
        let mut out = vec![0u8; ow * oh * 4];
        for oy in 0..oh {
            let dst = &mut out[(oh - 1 - oy) * ow * 4..][..ow * 4];
            if g.div == 1 {
                dst.copy_from_slice(&src[oy * pitch..][..ow * 4]);
            } else {
                let r0 = &src[(oy * 2) * pitch..];
                let r1 = &src[(oy * 2 + 1) * pitch..];
                for ox in 0..ow {
                    let i = ox * 8;
                    for c in 0..4 {
                        let s = r0[i + c] as u16 + r0[i + 4 + c] as u16 + r1[i + c] as u16 + r1[i + 4 + c] as u16;
                        dst[ox * 4 + c] = (s / 4) as u8;
                    }
                }
            }
        }
        if let Ok(mut s) = self.flags.slot.lock() {
            *s = Some(Arc::new(out));
        }
        self.flags.got_frame.store(true, Ordering::Relaxed);
        Ok(())
    }
}

pub struct RecordOptions {
    pub monitor: MonitorInfo,
    /// Region inside the monitor in physical pixels; `None` = whole monitor.
    pub crop: Option<(u32, u32, u32, u32)>,
    pub quality: Quality,
    /// Rings the live mic / system sound feed while recording (None = off).
    pub mic_ring: Option<Arc<Ring>>,
    pub sys_ring: Option<Arc<Ring>>,
    pub path: PathBuf,
}

pub struct Recording {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<Result<PathBuf, String>>>,
    pub started: Instant,
}

impl Recording {
    pub fn start(opts: RecordOptions) -> Result<Recording, String> {
        let crop = opts.crop.unwrap_or((0, 0, opts.monitor.width, opts.monitor.height));
        let geo = Geometry::new(crop, &opts.monitor)?;
        if let Some(dir) = opts.path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("Can't create folder: {e}"))?;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = std::thread::Builder::new()
            .name("recorder".into())
            .spawn(move || {
                let path = opts.path.clone();
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(opts, geo, s)))
                    .unwrap_or_else(|_| Err("The recorder hit an unexpected error".into()));
                if r.is_err() && std::fs::metadata(&path).is_ok_and(|m| m.len() == 0) {
                    let _ = std::fs::remove_file(&path);
                }
                r
            })
            .map_err(|e| e.to_string())?;
        Ok(Recording { stop, thread: Some(thread), started: Instant::now() })
    }

    pub fn request_stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Thread ended (stopped or failed).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    pub fn join(&mut self) -> Result<PathBuf, String> {
        match self.thread.take() {
            Some(t) => t.join().unwrap_or_else(|_| Err("The recorder hit an unexpected error".into())),
            None => Err("Recording already finished".into()),
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.request_stop();
    }
}

fn run(opts: RecordOptions, geo: Geometry, stop: Arc<AtomicBool>) -> Result<PathBuf, String> {
    unsafe {
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
    let fps = opts.quality.fps();
    let slot: Slot = Arc::default();
    let got_frame = Arc::new(AtomicBool::new(false));

    let settings = Settings::new(
        Monitor::from_raw_hmonitor(opts.monitor.hmonitor as *mut _),
        CursorCaptureSettings::WithCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Bgra8,
        Flags {
            geo: geo.clone(),
            slot: slot.clone(),
            min_interval: Duration::from_millis((1000 / fps as u64).saturating_sub(3)),
            got_frame: got_frame.clone(),
        },
    );
    let control = Capturer::start_free_threaded(settings).map_err(|e| format!("Screen capture failed: {e}"))?;

    // Wait for the first frame so video and audio start together.
    let wait = Instant::now();
    while !got_frame.load(Ordering::Relaxed) {
        if stop.load(Ordering::Relaxed) || control.is_finished() || wait.elapsed() > Duration::from_secs(5) {
            let _ = control.stop();
            return Err("Screen capture didn't start".into());
        }
        std::thread::sleep(Duration::from_millis(5));
    }

    // Audio sources are fed by the UI's live mic / system-sound streams.
    let rings: Vec<Arc<Ring>> = opts.mic_ring.iter().chain(opts.sys_ring.iter()).cloned().collect();
    let has_audio = !rings.is_empty();

    let q = opts.quality;
    let mut encoder = VideoEncoder::new(
        VideoSettingsBuilder::new(geo.out_w, geo.out_h)
            .sub_type(VideoSettingsSubType::H264)
            .bitrate(q.video_bitrate())
            .frame_rate(fps),
        AudioSettingsBuilder::new()
            .bitrate(q.audio_bitrate())
            .channel_count(2)
            .sample_rate(audio::RATE)
            .bit_per_sample(16)
            .disabled(!has_audio),
        ContainerSettingsBuilder::default(),
        &opts.path,
    )
    .map_err(|e| format!("Couldn't start the video encoder: {e}"))?;

    let t0 = Instant::now();
    let mut frame_idx: u64 = 0;
    let mut audio_sent: u64 = 0;
    let mut mix = Vec::<f32>::new();
    let mut pcm = Vec::<u8>::new();
    let mut result = Ok(());

    while !stop.load(Ordering::Relaxed) {
        if control.is_finished() {
            result = Err("Screen capture stopped unexpectedly".to_string());
            break;
        }
        let secs = t0.elapsed().as_secs_f64();

        // Video: constant frame rate, repeating the latest frame when the screen is static.
        let due = (secs * fps as f64) as u64 + 1;
        if due > frame_idx {
            if due - frame_idx > fps as u64 {
                frame_idx = due - 1; // fell far behind; skip ahead instead of bursting
            }
            let frame = slot.lock().ok().and_then(|s| s.clone());
            if let Some(buf) = frame {
                let ts = (frame_idx * 10_000_000 / fps as u64) as i64;
                if let Err(e) = encoder.send_frame_buffer(&buf, ts) {
                    result = Err(format!("Video encoding failed: {e}"));
                    break;
                }
            }
            frame_idx += 1;
        }

        // Audio: keep exactly in step with the wall clock, padding with silence.
        if has_audio {
            let due = (secs * audio::RATE as f64) as u64;
            let n = due.saturating_sub(audio_sent) as usize;
            if n >= 960 {
                mix.clear();
                mix.resize(n * 2, 0.0);
                for r in &rings {
                    r.mix_into(&mut mix);
                }
                pcm.clear();
                for s in &mix {
                    pcm.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
                }
                if let Err(e) = encoder.send_audio_buffer(&pcm, 0) {
                    result = Err(format!("Audio encoding failed: {e}"));
                    break;
                }
                audio_sent += n as u64;
            }
        }
        std::thread::sleep(Duration::from_millis(3));
    }

    let _ = control.stop();
    let finished = encoder.finish().map_err(|e| format!("Couldn't finish the video: {e}"));
    result?;
    finished?;
    Ok(opts.path)
}
