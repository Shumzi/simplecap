#![windows_subsystem = "windows"]

mod app;
mod audio;
mod border;
mod recorder;
mod screen;
mod settings;

use eframe::egui;

fn main() -> eframe::Result {
    // (winit makes the process per-monitor DPI aware before any window exists.)

    // Never show a crash dialog; leave a note next to the exe instead.
    std::panic::set_hook(Box::new(|info| {
        if let Some(dir) = std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())) {
            let msg = format!("{}  {info}\n", screen::timestamp());
            use std::io::Write;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("simplecap.log")) {
                let _ = f.write_all(msg.as_bytes());
            }
        }
    }));

    // Present through a DirectComposition visual: when the window resizes (opening a dropdown), the
    // old frame stays 1:1 until the next one. An HWND swapchain gets stretched by DWM and jitters.
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SimpleCap")
            .with_app_id("SimpleCap")
            .with_decorations(false)
            .with_always_on_top()
            .with_resizable(false)
            .with_inner_size([620.0, 80.0])
            .with_icon(icon()),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options: eframe::egui_wgpu::WgpuConfiguration { wgpu_setup: setup.into(), ..Default::default() },
        ..Default::default()
    };
    eframe::run_native("SimpleCap", options, Box::new(|cc| Ok(Box::new(app::App::new(cc)))))
}

/// A dark rounded square with a red record dot, drawn in code (no asset files).
fn icon() -> egui::IconData {
    const N: u32 = 64;
    let mut rgba = Vec::with_capacity((N * N * 4) as usize);
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let c = N as f32 / 2.0;
            // rounded-square mask
            let r = 12.0;
            let dx = (fx - c).abs() - (c - r);
            let dy = (fy - c).abs() - (c - r);
            let outside = dx.max(0.0).hypot(dy.max(0.0)) - r;
            let a = (0.5 - outside).clamp(0.0, 1.0);
            let dot = 0.5 - ((fx - c).hypot(fy - c) - 16.0).clamp(-0.5, 0.5);
            let (r, g, b) = (
                (40.0 * (1.0 - dot) + 232.0 * dot) as u8,
                (44.0 * (1.0 - dot) + 64.0 * dot) as u8,
                (52.0 * (1.0 - dot) + 64.0 * dot) as u8,
            );
            rgba.extend_from_slice(&[r, g, b, (a * 255.0) as u8]);
        }
    }
    egui::IconData { rgba, width: N, height: N }
}

