//! The toolbar: buttons, dropdown panels, countdown / recording controls and the toast.

use super::{App, AudioSource, GREEN, Phase, Purpose, RED};
use crate::audio;
use crate::screen;
use crate::settings::{Mode, Quality};
use eframe::egui::{self, Color32, CornerRadius, Key, RichText, Sense, ViewportCommand, vec2};
use std::time::Instant;

/// Which dropdown is open.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Panel {
    None,
    Mic,
    Quality,
    Folder,
}

impl App {
    pub(super) fn toolbar_ui(&mut self, ui: &mut egui::Ui) {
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
                    if b.clicked() || b.is_pointer_button_down_on() {
                        cancel = true;
                    }
                });
                if cancel {
                    self.phase = Phase::Idle;
                }
            }
            Phase::Recording(rec, _) => {
                let secs = rec.started.elapsed().as_secs();
                let mut stop = false;
                ui.horizontal(|ui| {
                    stop = big_button(ui, RichText::new("■  Stop").color(Color32::WHITE), Some(RED))
                        .on_hover_text("Stop and save the recording")
                        .clicked();
                    let blink = (ctx.input(|i| i.time) * 2.0) as i64 % 2 == 0;
                    ui.label(RichText::new("●").color(if blink { RED } else { Color32::TRANSPARENT }));
                    ui.label(RichText::new(format!("{:02}:{:02}", secs / 60, secs % 60)).monospace().size(16.0));
                    for (icon, source) in [("🎤", &self.mic), ("💻", &self.sys)] {
                        if source.live.is_some() {
                            ui.label(icon);
                            level_bar(ui, source.level, 60.0);
                        }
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
                let when_off = if self.s.mic_on { "No microphone" } else { "Mic off" };
                source_status(ui, &self.mic, when_off, 26, 120.0);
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
                let when_off = if on { "No playback device" } else { "System sound off" };
                source_status(ui, &self.sys, when_off, 22, 100.0);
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
            self.mic_default = audio::default_input_name().unwrap_or_else(|| "none".into());
        }
    }

    fn mic_panel(&mut self, ui: &mut egui::Ui) {
        panel_frame(ui, |ui| {
            ui.label(RichText::new("Microphone").strong());
            let default = &self.mic_default;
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

fn big_button(ui: &mut egui::Ui, text: RichText, fill: Option<Color32>) -> egui::Response {
    let mut b = egui::Button::new(text).min_size(vec2(44.0, 40.0)).corner_radius(CornerRadius::same(8));
    if let Some(f) = fill {
        b = b.fill(f);
    }
    ui.add(b)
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

/// Device name (or what's wrong) with a live level bar underneath.
fn source_status(ui: &mut egui::Ui, source: &AudioSource, when_off: &str, max_chars: usize, bar_width: f32) {
    let name = source.name().unwrap_or(when_off);
    let color = if source.error.is_some() { RED } else { Color32::LIGHT_GRAY };
    ui.label(RichText::new(truncate(name, max_chars)).size(11.0).color(color)).on_hover_text(name);
    level_bar(ui, if source.live.is_some() { source.level } else { 0.0 }, bar_width);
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
