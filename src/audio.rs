//! Microphone / system-sound capture via WASAPI (cpal), converted to 48 kHz stereo f32.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SizedSample};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

pub const RATE: u32 = 48_000;
/// Never buffer more than this many stereo frames per source (~1 s); older audio is dropped.
const MAX_BUFFERED: usize = RATE as usize;

/// Interleaved 48 kHz stereo samples shared between a capture callback and the encoder thread.
#[derive(Default)]
pub struct Ring(Mutex<VecDeque<f32>>);

impl Ring {
    fn push(&self, samples: &[f32]) {
        if let Ok(mut q) = self.0.lock() {
            q.extend(samples);
            let excess = q.len().saturating_sub(MAX_BUFFERED * 2);
            q.drain(..excess);
        }
    }

    /// Mix up to `frames` stereo frames into `out` (missing audio stays silent).
    pub fn mix_into(&self, out: &mut [f32]) {
        if let Ok(mut q) = self.0.lock() {
            // Drift control: if we're more than 200 ms ahead, drop the oldest audio.
            let keep = out.len() + (RATE as usize / 5) * 2;
            if q.len() > keep {
                let drop = q.len() - keep;
                q.drain(..drop);
            }
            let n = out.len().min(q.len());
            for (o, s) in out.iter_mut().zip(q.drain(..n)) {
                *o += s;
            }
        }
    }
}

pub fn input_device_names() -> Vec<String> {
    let host = cpal::default_host();
    let Ok(devices) = host.input_devices() else { return Vec::new() };
    devices.filter_map(|d| d.description().ok().map(|d| d.name().to_string())).collect()
}

pub fn default_input_name() -> Option<String> {
    let host = cpal::default_host();
    host.default_input_device()?.description().ok().map(|d| d.name().to_string())
}

fn find_input(name: Option<&str>) -> Option<cpal::Device> {
    let host = cpal::default_host();
    if let Some(name) = name
        && let Ok(mut devices) = host.input_devices()
        && let Some(d) = devices.find(|d| d.description().is_ok_and(|desc| desc.name() == name))
    {
        return Some(d);
    }
    host.default_input_device()
}

/// Linear resampler + channel mapper to 48 kHz stereo.
struct Converter {
    channels: usize,
    step: f64,
    pos: f64,
    prev: [f32; 2],
    frames: Vec<[f32; 2]>,
    out: Vec<f32>,
}

impl Converter {
    fn new(channels: u16, rate: u32) -> Self {
        Self {
            channels: channels.max(1) as usize,
            step: rate as f64 / RATE as f64,
            pos: 0.0,
            prev: [0.0; 2],
            frames: Vec::new(),
            out: Vec::new(),
        }
    }

    fn process<T>(&mut self, data: &[T]) -> (&[f32], f32)
    where
        T: Sample,
        f32: FromSample<T>,
    {
        let mut peak = 0f32;
        self.frames.clear();
        for f in data.chunks_exact(self.channels) {
            let l = f32::from_sample(f[0]);
            let r = if self.channels > 1 { f32::from_sample(f[1]) } else { l };
            peak = peak.max(l.abs()).max(r.abs());
            self.frames.push([l, r]);
        }
        self.out.clear();
        let n = self.frames.len();
        if n == 0 {
            return (&self.out, peak);
        }
        if (self.step - 1.0).abs() < 1e-9 {
            self.out.extend(self.frames.iter().flatten());
        } else {
            let at = |i: isize| if i < 0 { self.prev } else { self.frames[i as usize] };
            while self.pos < (n - 1) as f64 {
                let i = self.pos.floor() as isize;
                let t = (self.pos - i as f64) as f32;
                let (a, b) = (at(i), at(i + 1));
                self.out.push(a[0] + (b[0] - a[0]) * t);
                self.out.push(a[1] + (b[1] - a[1]) * t);
                self.pos += self.step;
            }
            self.pos -= n as f64;
            self.prev = self.frames[n - 1];
        }
        (&self.out, peak)
    }
}

/// Open `device` as an input (an output device gives loopback = "what you hear").
/// `on_data` receives 48 kHz stereo samples and the chunk's peak level.
fn open_stream(
    device: &cpal::Device,
    loopback: bool,
    failed: Arc<AtomicBool>,
    on_data: impl FnMut(&[f32], f32) + Send + 'static,
) -> Result<cpal::Stream, String> {
    let cfg = if loopback { device.default_output_config() } else { device.default_input_config() }
        .map_err(|e| e.to_string())?;
    let conv = Converter::new(cfg.channels(), cfg.sample_rate());
    let config = cfg.config();
    // Only errors that actually kill the stream count; route changes etc. are just notices.
    let err = move |e: cpal::Error| {
        use cpal::ErrorKind as K;
        if matches!(e.kind(), K::DeviceNotAvailable | K::StreamInvalidated | K::HostUnavailable | K::PermissionDenied) {
            failed.store(true, Ordering::Relaxed);
        }
    };

    fn build<T>(
        device: &cpal::Device,
        config: &cpal::StreamConfig,
        mut conv: Converter,
        mut on_data: impl FnMut(&[f32], f32) + Send + 'static,
        err: impl FnMut(cpal::Error) + Send + 'static,
    ) -> Result<cpal::Stream, String>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        device
            .build_input_stream::<T, _, _>(
                config.clone(),
                move |data: &[T], _| {
                    let (out, peak) = conv.process(data);
                    on_data(out, peak);
                },
                err,
                None,
            )
            .map_err(|e| e.to_string())
    }

    use cpal::SampleFormat as F;
    let stream = match cfg.sample_format() {
        F::F32 => build::<f32>(device, &config, conv, on_data, err),
        F::I16 => build::<i16>(device, &config, conv, on_data, err),
        F::I32 => build::<i32>(device, &config, conv, on_data, err),
        F::U16 => build::<u16>(device, &config, conv, on_data, err),
        F::U8 => build::<u8>(device, &config, conv, on_data, err),
        F::F64 => build::<f64>(device, &config, conv, on_data, err),
        other => Err(format!("Unsupported sample format {other:?}")),
    }?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

/// A live input (microphone or system sound): drives a level bar, and feeds a recording when one is attached.
pub struct Live {
    _stream: cpal::Stream,
    pub name: String,
    level: Arc<AtomicU32>,
    sink: Arc<Mutex<Option<Arc<Ring>>>>,
    failed: Arc<AtomicBool>,
}

impl Live {
    /// A microphone by friendly name (`None` = Windows default).
    pub fn mic(name: Option<&str>) -> Result<Live, String> {
        let device = find_input(name).ok_or("No microphone found")?;
        Self::open(device, false)
    }

    /// System sound ("what you hear") from the default playback device.
    pub fn system() -> Result<Live, String> {
        let device = cpal::default_host().default_output_device().ok_or("No playback device found")?;
        Self::open(device, true)
    }

    fn open(device: cpal::Device, loopback: bool) -> Result<Live, String> {
        let name = device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "Audio device".into());
        let level = Arc::new(AtomicU32::new(0));
        let sink: Arc<Mutex<Option<Arc<Ring>>>> = Arc::default();
        let failed = Arc::new(AtomicBool::new(false));
        let (l, s) = (level.clone(), sink.clone());
        let stream = open_stream(&device, loopback, failed.clone(), move |samples, peak| {
            // Keep the loudest peak until the UI reads it.
            let _ = l.try_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                Some(f32::from_bits(old).max(peak.min(1.0)).to_bits())
            });
            if let Ok(guard) = s.lock()
                && let Some(ring) = guard.as_ref()
            {
                ring.push(samples);
            }
        })?;
        Ok(Live { _stream: stream, name, level, sink, failed })
    }

    /// Peak since the last call (0 when nothing is playing / no data arrived).
    pub fn take_level(&self) -> f32 {
        f32::from_bits(self.level.swap(0, Ordering::Relaxed))
    }

    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn attach(&self, ring: Option<Arc<Ring>>) {
        if let Ok(mut g) = self.sink.lock() {
            *g = ring;
        }
    }
}
