//! Region selection: the toolbar window goes fullscreen, shows the frozen screen, and you drag a rectangle.

use super::{ACCENT, App, Panel, Phase};
use crate::screen::{self, MonitorInfo, PixelRect};
use eframe::egui::{
    self, Color32, CursorIcon, Key, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, ViewportCommand, pos2, vec2,
};
use std::time::{Duration, Instant};

/// What the selected area is for.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Purpose {
    Shot,
    Record,
}

/// A region selection in progress.
pub(super) struct Selecting {
    purpose: Purpose,
    pub(super) img: image::RgbaImage,
    tex: Option<TextureHandle>,
    mon: MonitorInfo,
    start: Option<Pos2>,
    end: Option<Pos2>,
}

/// Progress towards showing the window again, see `App::cloaked`.
pub(super) struct Cloak {
    since: Instant,
    good_frames: u8,
    good_since: Option<Instant>,
}

impl App {
    pub(super) fn begin_select(&mut self, ctx: &egui::Context, purpose: Purpose, img: image::RgbaImage, mon: MonitorInfo) {
        self.panel = Panel::None;
        self.toolbar_pos = ctx.input(|i| i.viewport().outer_rect.map(|r| r.min));
        self.cloak();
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
    pub(super) fn maybe_uncloak(&mut self, settled: bool, expect: (u32, u32)) {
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
            screen::cloak(h, false);
            self.cloaked = None;
        }
    }

    /// Draws the frozen screen and handles the drag. Returns true once the window covers the monitor.
    pub(super) fn overlay_ui(&mut self, ui: &mut egui::Ui) -> bool {
        let ctx = ui.ctx().clone();
        let Phase::Selecting(sel) = &mut self.phase else { return false };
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
                let px = to_pixels(s, rect, &sel.img);
                let label = format!("{} × {}", px.w, px.h);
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
            return false;
        }
        if resp.drag_stopped()
            && let Some(s) = selection
        {
            let px = to_pixels(s, rect, &sel.img);
            if px.w < 8 || px.h < 8 {
                sel.start = None; // a click, not a drag: keep selecting
                sel.end = None;
                return ready;
            }
            let purpose = sel.purpose;
            let mon = sel.mon;
            let Phase::Selecting(sel) = std::mem::replace(&mut self.phase, Phase::Idle) else { return false };
            self.end_select(&ctx);
            match purpose {
                Purpose::Shot => {
                    let crop = image::imageops::crop_imm(&sel.img, px.x, px.y, px.w, px.h).to_image();
                    self.save_screenshot(&ctx, crop);
                }
                Purpose::Record => {
                    self.start_countdown(mon, Some(px));
                }
            }
        }
        ready
    }
}

/// Selection rect (points) -> pixels in the frozen image.
fn to_pixels(s: Rect, full: Rect, img: &image::RgbaImage) -> PixelRect {
    let scale = |v: f32, lo: f32, size: f32, px: u32| (((v - lo) / size) * px as f32).round().clamp(0.0, px as f32) as u32;
    let x = scale(s.min.x, full.min.x, full.width(), img.width());
    let y = scale(s.min.y, full.min.y, full.height(), img.height());
    let right = scale(s.max.x, full.min.x, full.width(), img.width());
    let bottom = scale(s.max.y, full.min.y, full.height(), img.height());
    PixelRect { x, y, w: right.saturating_sub(x), h: bottom.saturating_sub(y) }
}
