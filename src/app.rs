//! The floating toolbar and the region-selection overlay.

use crate::audio::{self, Live, Ring};
use crate::recorder::{RecordOptions, Recording};
use crate::screen::{self, MonitorInfo};
use crate::settings::{Mode, Quality, Settings};
use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, Key, Layout, Pos2, Rect, RichText, Sense, Stroke, TextWrapMode,
    TextureHandle, TextureOptions, Vec2, ViewportCommand, pos2, vec2,
};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const RED: Color32 = Color32::from_rgb(232, 64, 64);
const ACCENT: Color32 = Color32::from_rgb(90, 160, 255);
const GREEN: Color32 = Color32::from_rgb(80, 200, 120);
const MARGIN: f32 = 8.0;
const COUNTDOWN: u64 = 3;
const TOAST_SECS: u64 = 8;

#[derive(Clone, Copy, PartialEq)]
enum Purpose {
    Shot,
    Record,
}

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    None,
    Mic,
    Quality,
    Folder,
}

struct Selecting {
    purpose: Purpose,
    img: image::RgbaImage,
    tex: Option<TextureHandle>,
    mon: MonitorInfo,
    start: Option<Pos2>,
    end: Option<Pos2>,
}

enum Phase {
    Idle,
    Selecting(Box<Selecting>),
    Countdown { until: Instant, mon: MonitorInfo, crop: Option<(u32, u32, u32, u32)> },
    Recording(Recording),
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
    mic: Option<Live>,
    sys: Option<Live>,
    sys_error: Option<String>,
    sys_level: f32,
    mic_error: Option<String>,
    mic_devices: Vec<String>,
    level: f32,
    panel: Panel,
    phase: Phase,
    toast: Option<Toast>,
    jobs: Vec<mpsc::Receiver<Toast>>,
    toolbar_pos: Option<Pos2>,
    /// Ring the mic feeds during a recording (re-attached if the mic reconnects).
    rec_ring: Option<Arc<Ring>>,
    /// Ring system sound feeds during a recording.
    sys_ring: Option<Arc<Ring>>,
    mic_retry: Option<Instant>,
    /// Window is cloaked while it switches between toolbar and fullscreen overlay
    /// (otherwise DWM briefly stretches the old frame across the screen).
    cloaked: Option<Cloak>,
    overlay_ready: bool,
}

struct Cloak {
    since: Instant,
    good_frames: u8,
    good_since: Option<Instant>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let mut app = Self {
            s: Settings::load(),
            hwnd: None,
            positioned: false,
            mic: None,
            mic_error: None,
            sys: None,
            sys_error: None,
            sys_level: 0.0,
            mic_devices: Vec::new(),
            level: 0.0,
            panel: Panel::None,
            phase: Phase::Idle,
            toast: None,
            jobs: Vec::new(),
            toolbar_pos: None,
            rec_ring: None,
            sys_ring: None,
            mic_retry: None,
            cloaked: None,
            overlay_ready: false,
        };
        setup_fonts(&cc.egui_ctx);
        app.reopen_mic();
        app.reopen_sys();
        app
    }

    fn reopen_mic(&mut self) {
        self.mic = None;
        self.mic_error = None;
        if !self.s.mic_on {
            return;
        }
        match Live::mic(self.s.mic_device.as_deref()) {
            Ok(m) => {
                m.attach(self.rec_ring.clone());
                self.mic = Some(m);
            }
            Err(e) => self.mic_error = Some(e),
        }
    }

    fn reopen_sys(&mut self) {
        self.sys = None;
        self.sys_error = None;
        if !self.s.system_audio {
            return;
        }
        match Live::system() {
            Ok(l) => {
                l.attach(self.sys_ring.clone());
                self.sys = Some(l);
            }
            Err(e) => self.sys_error = Some(e),
        }
    }

    fn sys_label(&self) -> String {
        if !self.s.system_audio {
            return "System sound off".into();
        }
        if let Some(e) = &self.sys_error {
            return e.clone();
        }
        self.sys.as_ref().map(|l| l.name.clone()).unwrap_or_else(|| "No playback device".into())
    }

    fn mic_label(&self) -> String {
        if !self.s.mic_on {
            return "Mic off".into();
        }
        if let Some(e) = &self.mic_error {
            return e.clone();
        }
        self.mic.as_ref().map(|m| m.name.clone()).unwrap_or_else(|| "No microphone".into())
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
            self.phase = Phase::Countdown { until: Instant::now() + Duration::from_secs(COUNTDOWN), mon, crop: None };
        }
    }

    fn begin_select(&mut self, ctx: &egui::Context, purpose: Purpose, img: image::RgbaImage, mon: MonitorInfo) {
        self.panel = Panel::None;
        self.toolbar_pos = ctx.input(|i| i.viewport().outer_rect.map(|r| r.min));
        self.cloak();
        self.overlay_ready = false;
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(true));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
        self.phase = Phase::Selecting(Box::new(Selecting { purpose, img, tex: None, mon, start: None, end: None }));
    }

    fn end_select(&mut self, ctx: &egui::Context) {
        self.cloak();
        ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        if let Some(p) = self.toolbar_pos {
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(p));
        }
        self.phase = Phase::Idle;
    }

    fn cloak(&mut self) {
        if let Some(h) = self.hwnd {
            screen::cloak(h, true);
            self.cloaked = Some(Cloak { since: Instant::now(), good_frames: 0, good_since: None });
        }
    }

    /// Uncloak once the window has really reached `expect` (physical px, checked with Win32, not
    /// egui's possibly stale idea of it) and has kept drawing at that size for a few frames.
    fn maybe_uncloak(&mut self, settled: bool, expect: (u32, u32)) {
        let Some(h) = self.hwnd else { return };
        let Some(c) = &mut self.cloaked else { return };
        let actual = screen::client_size(h);
        let close = |a: u32, b: u32| a.abs_diff(b) <= 2;
        if settled && close(actual.0, expect.0) && close(actual.1, expect.1) {
            c.good_frames = c.good_frames.saturating_add(1);
            c.good_since.get_or_insert_with(Instant::now);
        } else {
            c.good_frames = 0;
            c.good_since = None;
        }
        let stable = c.good_frames >= 3 && c.good_since.is_some_and(|t| t.elapsed() >= Duration::from_millis(60));
        if stable || c.since.elapsed() > Duration::from_millis(1500) {
            if let Some(h) = self.hwnd {
                screen::cloak(h, false);
            }
            self.cloaked = None;
        }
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

    fn start_recording(&mut self, mon: MonitorInfo, crop: Option<(u32, u32, u32, u32)>) {
        let mic_ring = self.mic.as_ref().map(|m| {
            let ring = Arc::new(Ring::default());
            m.attach(Some(ring.clone()));
            ring
        });
        self.rec_ring = mic_ring.clone();
        let sys_ring = self.sys.as_ref().map(|l| {
            let ring = Arc::new(Ring::default());
            l.attach(Some(ring.clone()));
            ring
        });
        self.sys_ring = sys_ring.clone();
        let path = screen::unique_path(&self.s.video_dir, &format!("Recording {}", screen::timestamp()), "mp4");
        let opts = RecordOptions {
            monitor: mon,
            crop,
            quality: self.s.quality,
            mic_ring,
            sys_ring,
            path,
        };
        match Recording::start(opts) {
            Ok(r) => self.phase = Phase::Recording(r),
            Err(e) => {
                self.detach_mic();
                self.toast = Some(Toast::err(e));
                self.phase = Phase::Idle;
            }
        }
    }

    fn detach_mic(&mut self) {
        self.rec_ring = None;
        self.sys_ring = None;
        if let Some(l) = &self.sys {
            l.attach(None);
        }
        if let Some(m) = &self.mic {
            m.attach(None);
        }
    }

    fn finish_recording(&mut self, mut rec: Recording) {
        self.detach_mic();
        self.toast = Some(match rec.join() {
            Ok(path) => Toast::ok("Video saved", path),
            Err(e) => Toast::err(e),
        });
        self.phase = Phase::Idle;
    }

    // ---------- per-frame housekeeping ----------

    fn tick(&mut self, ctx: &egui::Context) {
        if self.mic.as_ref().is_some_and(|m| m.failed()) {
            self.mic = None;
            self.mic_error = Some("Mic disconnected".into());
            self.mic_retry = Some(Instant::now() + Duration::from_secs(2));
        }
        // Quietly try to get the mic back (unplugged headset, driver reset…).
        if self.s.mic_on && self.mic.is_none() && self.mic_retry.is_some_and(|t| Instant::now() >= t) {
            let err = self.mic_error.clone();
            self.reopen_mic();
            if self.mic.is_none() {
                self.mic_error = err.or(self.mic_error.take());
                self.mic_retry = Some(Instant::now() + Duration::from_secs(2));
            } else {
                self.mic_retry = None;
            }
        }
        if self.sys.as_ref().is_some_and(|l| l.failed()) {
            // Playback device changed (e.g. headphones plugged in): follow the new default.
            self.reopen_sys();
        }
        self.level = smooth(self.mic.as_ref().map_or(0.0, |m| m.take_level()), self.level);
        self.sys_level = smooth(self.sys.as_ref().map_or(0.0, |l| l.take_level()), self.sys_level);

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
            Phase::Countdown { until, mon, crop } if Instant::now() >= until => self.start_recording(mon, crop),
            Phase::Recording(rec) if rec.is_finished() => self.finish_recording(rec),
            Phase::Saving(rec) if rec.is_finished() => self.finish_recording(rec),
            other => self.phase = other,
        }

        // Don't let Alt+F4 cut a recording short and corrupt the file.
        if ctx.input(|i| i.viewport().close_requested()) {
            match &self.phase {
                Phase::Recording(_) | Phase::Saving(_) | Phase::Countdown { .. } => {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    self.stop_or_cancel();
                }
                _ => self.s.save(),
            }
        }

        let busy = self.mic.is_some() || self.sys.is_some() || self.mic_retry.is_some() || !matches!(self.phase, Phase::Idle) || !self.jobs.is_empty();
        if busy {
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    fn stop_or_cancel(&mut self) {
        match std::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Recording(rec) => {
                rec.request_stop();
                self.phase = Phase::Saving(rec);
            }
            Phase::Countdown { .. } => {}
            other => self.phase = other,
        }
    }

    // ---------- overlay ----------

    fn overlay_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let Phase::Selecting(sel) = &mut self.phase else { return };
        let rect = ui.max_rect();
        let tex = sel.tex.get_or_insert_with(|| {
            let size = [sel.img.width() as usize, sel.img.height() as usize];
            let img = egui::ColorImage::from_rgba_unmultiplied(size, sel.img.as_raw());
            ctx.load_texture("frozen-screen", img, TextureOptions::LINEAR)
        });
        let painter = ui.painter().clone();
        painter.image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);

        let resp = ui.interact(rect, ui.scope_id().with("select"), Sense::drag());
        ctx.set_cursor_icon(CursorIcon::Crosshair);
        // Only accept the drag once the window really covers the monitor (DPI/fullscreen switch done).
        let ppp = ctx.pixels_per_point();
        let ready = ctx.input(|i| i.viewport().fullscreen == Some(true))
            && (rect.width() * ppp - sel.img.width() as f32).abs() < 4.0
            && (rect.height() * ppp - sel.img.height() as f32).abs() < 4.0;
        self.overlay_ready = ready;
        if ready && resp.drag_started() {
            sel.start = ctx.input(|i| i.pointer.press_origin());
            sel.end = sel.start;
        }
        if sel.start.is_some() && resp.dragged() {
            sel.end = ctx.input(|i| i.pointer.interact_pos()).or(sel.end);
        }

        let dim = Color32::from_black_alpha(110);
        let selection = match (sel.start, sel.end) {
            (Some(a), Some(b)) => Some(Rect::from_two_pos(a, b).intersect(rect)),
            _ => None,
        };
        match selection {
            Some(s) => {
                for r in [
                    Rect::from_min_max(rect.min, pos2(rect.max.x, s.min.y)),
                    Rect::from_min_max(pos2(rect.min.x, s.max.y), rect.max),
                    Rect::from_min_max(pos2(rect.min.x, s.min.y), pos2(s.min.x, s.max.y)),
                    Rect::from_min_max(pos2(s.max.x, s.min.y), pos2(rect.max.x, s.max.y)),
                ] {
                    painter.rect_filled(r, 0.0, dim);
                }
                painter.rect_stroke(s, 0.0, Stroke::new(2.0, ACCENT), egui::StrokeKind::Outside);
                let (w, h) = to_pixels(s, rect, &sel.img);
                let label = format!("{} × {}", w.2, h.2);
                let at = pos2(s.min.x, (s.min.y - 22.0).max(rect.min.y + 2.0));
                let galley = painter.layout_no_wrap(label, egui::FontId::proportional(14.0), Color32::WHITE);
                painter.rect_filled(
                    Rect::from_min_size(at, galley.size() + vec2(10.0, 4.0)),
                    4.0,
                    Color32::from_black_alpha(180),
                );
                painter.galley(at + vec2(5.0, 2.0), galley, Color32::WHITE);
            }
            None => {
                painter.rect_filled(rect, 0.0, dim);
            }
        }

        let hint = match sel.purpose {
            Purpose::Shot => "Drag to take a screenshot  ·  Esc to cancel",
            Purpose::Record => "Drag to choose the area to record  ·  Esc to cancel",
        };
        let galley = painter.layout_no_wrap(hint.into(), egui::FontId::proportional(16.0), Color32::WHITE);
        let at = pos2(rect.center().x - galley.size().x / 2.0, rect.min.y + 24.0);
        painter.rect_filled(
            Rect::from_min_size(at - vec2(12.0, 6.0), galley.size() + vec2(24.0, 12.0)),
            8.0,
            Color32::from_black_alpha(190),
        );
        painter.galley(at, galley, Color32::WHITE);

        let cancel = ctx.input(|i| i.key_pressed(Key::Escape) || i.pointer.secondary_clicked());
        if cancel {
            self.end_select(&ctx);
            return;
        }
        if resp.drag_stopped()
            && let Some(s) = selection
        {
            let (x, y) = to_pixels(s, rect, &sel.img);
            let (px, py, pw, ph) = (x.0, y.0, x.2, y.2);
            if pw < 8 || ph < 8 {
                sel.start = None; // a click, not a drag: keep selecting
                sel.end = None;
                return;
            }
            let purpose = sel.purpose;
            let mon = sel.mon;
            let Phase::Selecting(sel) = std::mem::replace(&mut self.phase, Phase::Idle) else { return };
            self.end_select(&ctx);
            match purpose {
                Purpose::Shot => {
                    let crop = image::imageops::crop_imm(&sel.img, px, py, pw, ph).to_image();
                    self.save_screenshot(&ctx, crop);
                }
                Purpose::Record => {
                    self.phase = Phase::Countdown {
                        until: Instant::now() + Duration::from_secs(COUNTDOWN),
                        mon,
                        crop: Some((px, py, pw, ph)),
                    };
                }
            }
        }
        ctx.request_repaint();
    }

    // ---------- toolbar ----------

    fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        // Drag the bar from any empty spot.
        let bg = ui.interact(ui.max_rect(), ui.scope_id().with("drag-bar"), Sense::click_and_drag());
        if bg.drag_started() {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        match &self.phase {
            Phase::Countdown { until, .. } => {
                let left = until.saturating_duration_since(Instant::now()).as_secs() + 1;
                let mut cancel = ctx.input(|i| i.key_pressed(Key::Escape));
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Recording in {left}…")).size(16.0).strong());
                    // Sense drag too so the draggable background can't steal the press,
                    // and react on press since the countdown may end before a release.
                    let b = big_button(ui, RichText::new("✕  Cancel"), None)
                        .interact(Sense::click_and_drag())
                        .on_hover_text("Cancel (Esc)");
                    if b.clicked() || b.drag_started() || b.is_pointer_button_down_on() {
                        cancel = true;
                    }
                });
                if cancel {
                    self.phase = Phase::Idle;
                }
            }
            Phase::Recording(rec) => {
                let secs = rec.started.elapsed().as_secs();
                let level = self.level;
                let sys_level = self.sys_level;
                let mic = self.mic.is_some();
                let sys = self.sys.is_some();
                let mut stop = false;
                ui.horizontal(|ui| {
                    stop = big_button(ui, RichText::new("■  Stop").color(Color32::WHITE), Some(RED))
                        .on_hover_text("Stop and save the recording")
                        .clicked();
                    let blink = (ctx.input(|i| i.time) * 2.0) as i64 % 2 == 0;
                    ui.label(RichText::new("●").color(if blink { RED } else { Color32::TRANSPARENT }));
                    ui.label(RichText::new(format!("{:02}:{:02}", secs / 60, secs % 60)).monospace().size(16.0));
                    if mic {
                        ui.label("🎤");
                        level_bar(ui, level, 60.0);
                    }
                    if sys {
                        ui.label("💻");
                        level_bar(ui, sys_level, 60.0);
                    }
                });
                if stop {
                    self.stop_or_cancel();
                }
            }
            Phase::Saving(_) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(RichText::new("Saving video…").size(15.0));
                });
            }
            _ => self.idle_ui(ui, &ctx),
        }

        if let Some(t) = &self.toast {
            ui.add_space(6.0);
            let mut close = false;
            ui.horizontal(|ui| {
                let color = if t.error { RED } else { GREEN };
                let icon = if t.error { "⚠" } else { "✔" };
                ui.label(RichText::new(format!("{icon} {}", t.text)).color(color));
                if let Some(f) = &t.file {
                    if ui.small_button("Open").clicked() {
                        screen::open_path(f);
                    }
                    if ui.small_button("Show in folder").clicked() {
                        screen::show_in_folder(f);
                    }
                }
                close = ui.small_button("✕").clicked();
            });
            if close {
                self.toast = None;
            }
        }
    }

    fn idle_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut action: Option<Purpose> = None;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                if ui.selectable_label(self.s.mode == Mode::Region, "▭ Region").on_hover_text("Drag to pick an area").clicked() {
                    self.s.mode = Mode::Region;
                    self.s.save();
                }
                if ui.selectable_label(self.s.mode == Mode::Full, "🖥 Full screen").on_hover_text("Capture this whole screen").clicked() {
                    self.s.mode = Mode::Full;
                    self.s.save();
                }
            });
            ui.separator();
            if big_button(ui, RichText::new("📷").size(22.0), None).on_hover_text("Take a screenshot").clicked() {
                action = Some(Purpose::Shot);
            }
            if big_button(ui, RichText::new("⏺").size(22.0).color(RED), None).on_hover_text("Start recording").clicked() {
                action = Some(Purpose::Record);
            }
            ui.separator();

            // Mic: toggle + caret, with the current mic and its live level underneath.
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let txt = if self.s.mic_on { RichText::new("🎤 Mic on") } else { RichText::new("🎤 Muted").color(Color32::GRAY) };
                    let tip = if self.s.mic_on { "Click to mute the microphone" } else { "Click to use the microphone" };
                    if ui.selectable_label(self.s.mic_on, txt).on_hover_text(tip).clicked() {
                        self.s.mic_on = !self.s.mic_on;
                        self.s.save();
                        self.reopen_mic();
                    }
                    let caret = ui.selectable_label(self.panel == Panel::Mic, "▾").on_hover_text("Choose microphone");
                    if caret.clicked() {
                        self.toggle_panel(Panel::Mic);
                    }
                });
                let label = truncate(&self.mic_label(), 26);
                let color = if self.mic_error.is_some() { RED } else { Color32::LIGHT_GRAY };
                ui.label(RichText::new(label).size(11.0).color(color)).on_hover_text(self.mic_label());
                level_bar(ui, if self.mic.is_some() { self.level } else { 0.0 }, 120.0);
            });

            // System sound: toggle with the playback device and its live level underneath.
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let on = self.s.system_audio;
                let txt = if on { RichText::new("💻 Sound on") } else { RichText::new("💻 Sound off").color(Color32::GRAY) };
                let tip = if on {
                    "Computer sound will be recorded (click to turn off)"
                } else {
                    "Click to also record what your computer plays"
                };
                if ui.selectable_label(on, txt).on_hover_text(tip).clicked() {
                    self.s.system_audio = !on;
                    self.s.save();
                    self.reopen_sys();
                }
                let color = if self.sys_error.is_some() { RED } else { Color32::LIGHT_GRAY };
                ui.label(RichText::new(truncate(&self.sys_label(), 22)).size(11.0).color(color))
                    .on_hover_text(self.sys_label());
                level_bar(ui, if self.sys.is_some() { self.sys_level } else { 0.0 }, 100.0);
            });
            ui.separator();
            let q = ui
                .selectable_label(self.panel == Panel::Quality, format!("{} ▾", self.s.quality.label()))
                .on_hover_text(format!("Video quality: {}", self.s.quality.hint()));
            if q.clicked() {
                self.toggle_panel(Panel::Quality);
            }
            if ui.selectable_label(self.panel == Panel::Folder, "📁").on_hover_text("Output folders").clicked() {
                self.toggle_panel(Panel::Folder);
            }
            if ui.button("✕").on_hover_text("Quit").clicked() {
                self.s.save();
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
        });

        match self.panel {
            Panel::None => {}
            Panel::Mic => self.mic_panel(ui),
            Panel::Quality => self.quality_panel(ui),
            Panel::Folder => self.folder_panel(ui),
        }

        match action {
            Some(Purpose::Shot) => self.take_screenshot(ctx),
            Some(Purpose::Record) => self.start_record_flow(ctx),
            None => {}
        }
    }

    fn toggle_panel(&mut self, p: Panel) {
        self.panel = if self.panel == p { Panel::None } else { p };
        if self.panel == Panel::Mic {
            self.mic_devices = audio::input_device_names();
        }
    }

    fn mic_panel(&mut self, ui: &mut egui::Ui) {
        panel_frame(ui, |ui| {
            ui.label(RichText::new("Microphone").strong());
            let default = audio::default_input_name().unwrap_or_else(|| "none".into());
            let mut choice: Option<Option<String>> = None;
            if ui.selectable_label(self.s.mic_device.is_none(), format!("Windows default ({default})")).clicked() {
                choice = Some(None);
            }
            for name in &self.mic_devices {
                let sel = self.s.mic_device.as_deref() == Some(name.as_str());
                if ui.selectable_label(sel, name).clicked() {
                    choice = Some(Some(name.clone()));
                }
            }
            if self.mic_devices.is_empty() {
                ui.label(RichText::new("No microphones found").color(Color32::GRAY));
            }
            if let Some(c) = choice {
                self.s.mic_device = c;
                self.s.mic_on = true;
                self.s.save();
                self.reopen_mic();
                self.panel = Panel::None;
            }
        });
    }

    fn quality_panel(&mut self, ui: &mut egui::Ui) {
        panel_frame(ui, |ui| {
            ui.label(RichText::new("Video quality").strong());
            for q in Quality::ALL {
                let text = format!("{:<9} {}", q.label(), q.hint());
                if ui.selectable_label(self.s.quality == q, RichText::new(text).monospace()).clicked() {
                    self.s.quality = q;
                    self.s.save();
                    self.panel = Panel::None;
                }
            }
        });
    }

    fn folder_panel(&mut self, ui: &mut egui::Ui) {
        panel_frame(ui, |ui| {
            for (label, video) in [("Screenshots", false), ("Videos", true)] {
                let dir = if video { self.s.video_dir.clone() } else { self.s.screenshot_dir.clone() };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{label}:")).strong());
                    ui.label(RichText::new(truncate(&dir.display().to_string(), 40)).size(12.0))
                        .on_hover_text(dir.display().to_string());
                });
                ui.horizontal(|ui| {
                    if ui.small_button("Open").clicked() {
                        let _ = std::fs::create_dir_all(&dir);
                        screen::open_path(&dir);
                    }
                    if ui.small_button("Change…").clicked()
                        && let Some(new) = rfd::FileDialog::new().set_directory(&dir).pick_folder()
                    {
                        if video {
                            self.s.video_dir = new;
                        } else {
                            self.s.screenshot_dir = new;
                        }
                        self.s.save();
                    }
                });
            }
        });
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
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ui, |ui| self.overlay_ui(ui));
            let ready = self.overlay_ready;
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

/// Selection rect (points) -> (start, end, len) pixel spans in the frozen image, for x and y.
fn to_pixels(s: Rect, full: Rect, img: &image::RgbaImage) -> ((u32, u32, u32), (u32, u32, u32)) {
    let span = |a: f32, b: f32, lo: f32, size: f32, px: u32| {
        let p0 = (((a - lo) / size) * px as f32).round().clamp(0.0, px as f32) as u32;
        let p1 = (((b - lo) / size) * px as f32).round().clamp(0.0, px as f32) as u32;
        (p0, p1, p1.saturating_sub(p0))
    };
    (
        span(s.min.x, s.max.x, full.min.x, full.width(), img.width()),
        span(s.min.y, s.max.y, full.min.y, full.height(), img.height()),
    )
}

fn big_button(ui: &mut egui::Ui, text: RichText, fill: Option<Color32>) -> egui::Response {
    let mut b = egui::Button::new(text).min_size(vec2(44.0, 40.0)).corner_radius(CornerRadius::same(8));
    if let Some(f) = fill {
        b = b.fill(f);
    }
    ui.add(b)
}

/// Peak -> bar position on a ~60 dB scale, with a gentle fall-off.
fn smooth(peak: f32, prev: f32) -> f32 {
    let target = if peak > 0.0 { (peak.max(1e-3).log10() / 3.0 + 1.0).clamp(0.0, 1.0) } else { 0.0 };
    target.max(prev * 0.85)
}

fn level_bar(ui: &mut egui::Ui, level: f32, width: f32) {
    let (rect, _) = ui.allocate_exact_size(vec2(width, 6.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, Color32::from_gray(55));
    let mut fill = rect;
    fill.set_width(rect.width() * level.clamp(0.0, 1.0));
    let color = if level > 0.9 { RED } else if level > 0.7 { Color32::from_rgb(230, 190, 60) } else { GREEN };
    p.rect_filled(fill, 3.0, color);
}

fn panel_frame(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    egui::Frame::new()
        .fill(Color32::from_gray(38))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(8.0)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 3.0;
            add(ui)
        });
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max - 1).collect::<String>())
    }
}

/// Use the system's Segoe UI (+ symbol/emoji fallbacks) so text looks native and icons render.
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
    add("segoe-emoji", "seguiemj.ttf", false);
    ctx.set_fonts(fonts);
}
