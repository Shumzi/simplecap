//! App state and the recording state machine. Drawing lives in `toolbar` and `overlay`.

mod overlay;
mod source;
mod toolbar;

use crate::audio::Live;
use crate::border::RegionBorder;
use crate::recorder::{RecordOptions, Recording};
use crate::screen::{self, MonitorInfo, PixelRect};
use crate::settings::{Mode, Settings};
use eframe::egui::{self, Align, Color32, Layout, Pos2, Stroke, TextWrapMode, Vec2, ViewportCommand, pos2};
use overlay::{Cloak, Purpose, Selecting};
use source::AudioSource;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use toolbar::Panel;

const RED: Color32 = Color32::from_rgb(232, 64, 64);
const ACCENT: Color32 = Color32::from_rgb(90, 160, 255);
const GREEN: Color32 = Color32::from_rgb(80, 200, 120);
const MARGIN: f32 = 8.0;
const COUNTDOWN: u64 = 3;
const TOAST_SECS: u64 = 8;

enum Phase {
    Idle,
    Selecting(Box<Selecting>),
    /// The border (region recordings only) is handed on to `Recording`, and disappears when dropped.
    Countdown { until: Instant, mon: MonitorInfo, crop: Option<PixelRect>, border: Option<RegionBorder> },
    #[expect(dead_code, reason = "the border only needs to stay alive")]
    Recording(Recording, Option<RegionBorder>),
    Saving(Recording),
}

struct Toast {
    text: String,
    file: Option<PathBuf>,
    error: bool,
    at: Instant,
}

impl Toast {
    fn ok(text: impl Into<String>, file: PathBuf) -> Self {
        Self { text: text.into(), file: Some(file), error: false, at: Instant::now() }
    }
    fn err(text: impl Into<String>) -> Self {
        Self { text: text.into(), file: None, error: true, at: Instant::now() }
    }
}

pub struct App {
    s: Settings,
    hwnd: Option<isize>,
    positioned: bool,
    mic: AudioSource,
    sys: AudioSource,
    mic_retry: Option<Instant>,
    /// Looked up when the mic dropdown opens.
    mic_devices: Vec<String>,
    mic_default: String,
    panel: Panel,
    phase: Phase,
    toast: Option<Toast>,
    jobs: Vec<mpsc::Receiver<Toast>>,
    toolbar_pos: Option<Pos2>,
    /// Window is cloaked while it switches between toolbar and fullscreen overlay
    /// (otherwise DWM briefly stretches the old frame across the screen).
    cloaked: Option<Cloak>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut app = Self {
            s: Settings::load(),
            hwnd: None,
            positioned: false,
            mic: AudioSource::default(),
            sys: AudioSource::default(),
            mic_retry: None,
            mic_devices: Vec::new(),
            mic_default: String::new(),
            panel: Panel::None,
            phase: Phase::Idle,
            toast: None,
            jobs: Vec::new(),
            toolbar_pos: None,
            cloaked: None,
        };
        setup_fonts(&cc.egui_ctx);
        app.reopen_mic();
        app.reopen_sys();
        app
    }

    fn reopen_mic(&mut self) {
        self.mic.reopen(self.s.mic_on, || Live::mic(self.s.mic_device.as_deref()));
    }

    fn reopen_sys(&mut self) {
        self.sys.reopen(self.s.system_audio, Live::system);
    }

    fn monitor(&self) -> Option<MonitorInfo> {
        self.hwnd.and_then(screen::monitor_for_window)
    }

    // ---------- actions ----------

    fn take_screenshot(&mut self, ctx: &egui::Context) {
        let Some(mon) = self.monitor() else {
            self.toast = Some(Toast::err("Couldn't find the screen"));
            return;
        };
        match screen::grab_monitor(&mon) {
            Ok(img) if self.s.mode == Mode::Region => self.begin_select(ctx, Purpose::Shot, img, mon),
            Ok(img) => self.save_screenshot(ctx, img),
            Err(e) => self.toast = Some(Toast::err(e)),
        }
    }

    fn start_record_flow(&mut self, ctx: &egui::Context) {
        let Some(mon) = self.monitor() else {
            self.toast = Some(Toast::err("Couldn't find the screen"));
            return;
        };
        if self.s.mode == Mode::Region {
            match screen::grab_monitor(&mon) {
                Ok(img) => self.begin_select(ctx, Purpose::Record, img, mon),
                Err(e) => self.toast = Some(Toast::err(e)),
            }
        } else {
            self.start_countdown(mon, None);
        }
    }

    fn start_countdown(&mut self, mon: MonitorInfo, crop: Option<PixelRect>) {
        let until = Instant::now() + Duration::from_secs(COUNTDOWN);
        let border = crop.and_then(|region| RegionBorder::show(&mon, region));
        self.phase = Phase::Countdown { until, mon, crop, border };
    }

    fn save_screenshot(&mut self, ctx: &egui::Context, img: image::RgbaImage) {
        let dir = self.s.screenshot_dir.clone();
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let toast = std::panic::catch_unwind(move || {
                let copied = arboard::Clipboard::new()
                    .and_then(|mut c| {
                        c.set_image(arboard::ImageData {
                            width: img.width() as usize,
                            height: img.height() as usize,
                            bytes: std::borrow::Cow::Borrowed(img.as_raw()),
                        })
                    })
                    .is_ok();
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    return Toast::err(format!("Can't create folder: {e}"));
                }
                let path = screen::unique_path(&dir, &format!("Screenshot {}", screen::timestamp()), "png");
                match img.save(&path) {
                    Ok(()) => {
                        let note = if copied { "Screenshot saved & copied" } else { "Screenshot saved" };
                        Toast::ok(note, path)
                    }
                    Err(e) => Toast::err(format!("Couldn't save screenshot: {e}")),
                }
            })
            .unwrap_or_else(|_| Toast::err("Couldn't save screenshot"));
            let _ = tx.send(toast);
            ctx.request_repaint();
        });
        self.jobs.push(rx);
    }

    fn start_recording(&mut self, mon: MonitorInfo, crop: Option<PixelRect>, border: Option<RegionBorder>) {
        let path = screen::unique_path(&self.s.video_dir, &format!("Recording {}", screen::timestamp()), "mp4");
        let opts = RecordOptions {
            monitor: mon,
            crop,
            quality: self.s.quality,
            rings: [self.mic.start_feeding(), self.sys.start_feeding()].into_iter().flatten().collect(),
            path,
        };
        match Recording::start(opts) {
            Ok(r) => self.phase = Phase::Recording(r, border),
            Err(e) => {
                self.detach_audio();
                self.toast = Some(Toast::err(e));
                self.phase = Phase::Idle;
            }
        }
    }

    fn detach_audio(&mut self) {
        self.mic.stop_feeding();
        self.sys.stop_feeding();
    }

    fn finish_recording(&mut self, mut rec: Recording) {
        self.detach_audio();
        self.toast = Some(match rec.join() {
            Ok(path) => Toast::ok("Video saved", path),
            Err(e) => Toast::err(e),
        });
        self.phase = Phase::Idle;
    }

    // ---------- per-frame housekeeping ----------

    fn tick(&mut self, ctx: &egui::Context) {
        let levels_moved = self.tick_audio();

        let mut done = Vec::new();
        self.jobs.retain(|rx| match rx.try_recv() {
            Ok(t) => {
                done.push(t);
                false
            }
            Err(mpsc::TryRecvError::Empty) => true,
            Err(mpsc::TryRecvError::Disconnected) => false,
        });
        if let Some(t) = done.pop() {
            self.toast = Some(t);
        }

        if self.toast.as_ref().is_some_and(|t| t.at.elapsed() > Duration::from_secs(TOAST_SECS)) {
            self.toast = None;
        }

        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Countdown { until, mon, crop, border } if Instant::now() >= until => {
                self.start_recording(mon, crop, border)
            }
            Phase::Recording(rec, _) if rec.is_finished() => self.finish_recording(rec),
            Phase::Saving(rec) if rec.is_finished() => self.finish_recording(rec),
            other => self.phase = other,
        }

        // Don't let Alt+F4 cut a recording short and corrupt the file.
        if ctx.input(|i| i.viewport().close_requested()) {
            match &self.phase {
                Phase::Recording(..) | Phase::Saving(_) | Phase::Countdown { .. } => {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    self.stop_or_cancel();
                }
                _ => {}
            }
        }

        // Draw often while something moves, rarely when all is quiet.
        let listening = self.mic.live.is_some() || self.sys.live.is_some() || self.mic_retry.is_some();
        if levels_moved || !matches!(self.phase, Phase::Idle) || !self.jobs.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if listening {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    /// Reconnect lost devices and update the level bars. Returns true if a level moved.
    fn tick_audio(&mut self) -> bool {
        if self.mic.failed() {
            self.mic.live = None;
            self.mic.error = Some("Mic disconnected".into());
            self.mic_retry = Some(Instant::now() + Duration::from_secs(2));
        }
        // Quietly try to get the mic back (unplugged headset, driver reset…).
        if self.s.mic_on && self.mic.live.is_none() && self.mic_retry.is_some_and(|t| Instant::now() >= t) {
            let first_error = self.mic.error.clone();
            self.reopen_mic();
            if self.mic.live.is_some() {
                self.mic_retry = None;
            } else {
                self.mic.error = first_error.or(self.mic.error.take());
                self.mic_retry = Some(Instant::now() + Duration::from_secs(2));
            }
        }
        if self.sys.failed() {
            // Playback device changed (e.g. headphones plugged in): follow the new default.
            self.reopen_sys();
        }
        let mic_moved = self.mic.update_level();
        let sys_moved = self.sys.update_level();
        mic_moved || sys_moved
    }

    fn stop_or_cancel(&mut self) {
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Recording(rec, _) => {
                rec.request_stop();
                self.phase = Phase::Saving(rec);
            }
            Phase::Countdown { .. } => {}
            other => self.phase = other,
        }
    }

}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if self.hwnd.is_none() {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            if let Ok(h) = frame.window_handle()
                && let RawWindowHandle::Win32(w) = h.as_raw()
            {
                let hwnd = w.hwnd.get();
                screen::exclude_from_capture(hwnd);
                self.hwnd = Some(hwnd);
            }
        }
        if !self.positioned
            && let Some(m) = self.monitor()
        {
            self.positioned = true;
            let ppp = ctx.pixels_per_point();
            let width = ctx.input(|i| i.viewport().outer_rect.map_or(560.0, |r| r.width()));
            let x = m.x as f32 / ppp + (m.width as f32 / ppp - width) / 2.0;
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(pos2(x, m.y as f32 / ppp + 12.0)));
        }

        self.tick(&ctx);
        ui.style_mut().wrap_mode = Some(TextWrapMode::Extend);

        if matches!(self.phase, Phase::Selecting(_)) {
            let ready = egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.overlay_ui(ui)).inner;
            let expect = match &self.phase {
                Phase::Selecting(sel) => (sel.img.width(), sel.img.height()),
                _ => (0, 0),
            };
            self.maybe_uncloak(ready, expect);
            if self.cloaked.is_some() {
                ctx.request_repaint();
            }
            return;
        }

        let frame_style = egui::Frame::new()
            .fill(ui.visuals().panel_fill)
            .stroke(Stroke::new(1.0, Color32::from_gray(70)))
            .inner_margin(MARGIN);
        let used = egui::CentralPanel::default()
            .frame(frame_style)
            .show(ui, |ui| {
                // Measure the toolbar itself; the panel's own rect always fills the window.
                ui.with_layout(Layout::top_down(Align::Min), |ui| self.toolbar_ui(ui)).response.rect.size()
            })
            .inner;

        // Shrink-wrap the window around the toolbar.
        let fullscreen = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
        let mut settled = false;
        let mut expect = (0, 0);
        if !fullscreen {
            let want = (used + Vec2::splat(MARGIN * 2.0 + 2.0)).ceil();
            let have = ctx.input(|i| i.viewport().inner_rect.map(|r| r.size())).unwrap_or(want);
            if (want - have).length() > 1.0 {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(want));
            } else {
                settled = true;
                let ppp = ctx.pixels_per_point();
                expect = ((have.x * ppp).round() as u32, (have.y * ppp).round() as u32);
            }
        }
        self.maybe_uncloak(settled, expect);
        if self.cloaked.is_some() {
            ctx.request_repaint();
        }
    }
}

/// Use the system's Segoe UI (+ a symbol fallback) so text looks native and icons render.
fn setup_fonts(ctx: &egui::Context) {
    let dir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("Fonts");
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |name: &str, file: &str, first: bool| {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_owned(bytes)));
            for (fam, front) in [(egui::FontFamily::Proportional, first), (egui::FontFamily::Monospace, false)] {
                let list = fonts.families.entry(fam).or_default();
                if front { list.insert(0, name.into()) } else { list.push(name.into()) }
            }
        }
    };
    add("segoe-ui", "segoeui.ttf", true);
    add("segoe-symbol", "seguisym.ttf", false);
    ctx.set_fonts(fonts);
}
