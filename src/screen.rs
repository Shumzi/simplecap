//! Monitor geometry, GDI screenshots, and small Win32 helpers.

use std::path::Path;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW, HGDIOBJ, MONITOR_DEFAULTTONEAREST,
    MONITORINFO, MonitorFromWindow, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, SW_SHOWNORMAL, SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE,
};
use windows::core::{HSTRING, w};

/// A rectangle inside a monitor, in physical pixels.
#[derive(Clone, Copy)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// A monitor in physical pixels (virtual-desktop coordinates).
#[derive(Clone, Copy)]
pub struct MonitorInfo {
    pub hmonitor: isize,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

pub fn monitor_for_window(hwnd: isize) -> Option<MonitorInfo> {
    unsafe {
        let hmon = MonitorFromWindow(HWND(hwnd as *mut _), MONITOR_DEFAULTTONEAREST);
        if hmon.is_invalid() {
            return None;
        }
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut info).as_bool() {
            return None;
        }
        let RECT { left, top, right, bottom } = info.rcMonitor;
        Some(MonitorInfo {
            hmonitor: hmon.0 as isize,
            x: left,
            y: top,
            width: (right - left).max(1) as u32,
            height: (bottom - top).max(1) as u32,
        })
    }
}

/// Keep our own windows out of screenshots and recordings (Windows 10 2004+).
pub fn exclude_from_capture(hwnd: isize) {
    // Debug builds only: SIMPLECAP_VISIBLE=1 lets a test script film our windows.
    if cfg!(debug_assertions) && std::env::var_os("SIMPLECAP_VISIBLE").is_some() {
        return;
    }
    unsafe {
        let _ = SetWindowDisplayAffinity(HWND(hwnd as *mut _), WDA_EXCLUDEFROMCAPTURE);
    }
}

/// Hide/show the window via DWM without un-mapping it (it keeps rendering while cloaked).
pub fn cloak(hwnd: isize, on: bool) {
    use windows::core::BOOL;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    let v = BOOL::from(on);
    unsafe {
        let _ = DwmSetWindowAttribute(
            HWND(hwnd as *mut _),
            DWMWA_CLOAK,
            &v as *const BOOL as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );
    }
}

/// The window's real client size in physical pixels.
pub fn client_size(hwnd: isize) -> (u32, u32) {
    let mut r = RECT::default();
    unsafe {
        let _ = GetClientRect(HWND(hwnd as *mut _), &mut r);
    }
    ((r.right - r.left).max(0) as u32, (r.bottom - r.top).max(0) as u32)
}

/// Grab the given monitor as an RGBA image using GDI.
pub fn grab_monitor(m: &MonitorInfo) -> Result<image::RgbaImage, String> {
    let (w, h) = (m.width as i32, m.height as i32);
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            return Err("Could not access the screen".into());
        }
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, HGDIOBJ(bmp.0));
        let ok = BitBlt(mem, 0, 0, w, h, Some(screen), m.x, m.y, SRCCOPY | CAPTUREBLT).is_ok();

        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let lines = if ok {
            GetDIBits(mem, bmp, 0, h as u32, Some(buf.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS)
        } else {
            0
        };

        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);

        if lines == 0 {
            return Err("Screen capture failed".into());
        }
        for px in buf.as_chunks_mut::<4>().0 {
            px.swap(0, 2); // BGRA -> RGBA
            px[3] = 255;
        }
        image::RgbaImage::from_raw(m.width, m.height, buf).ok_or_else(|| "Bad screen buffer".into())
    }
}

pub fn open_path(path: &Path) {
    unsafe {
        let _ = ShellExecuteW(None, w!("open"), &HSTRING::from(path.as_os_str()), None, None, SW_SHOWNORMAL);
    }
}

pub fn show_in_folder(path: &Path) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
}

/// Local time as "2026-12-02 14-03-05" for file names.
pub fn timestamp() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// A file name in `dir` that doesn't exist yet.
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> std::path::PathBuf {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    p
}
