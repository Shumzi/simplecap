//! The rectangle shown around the recorded region: a click-through window shaped like a frame.

use crate::screen::{self, MonitorInfo, PixelRect};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CombineRgn, CreateRectRgn, CreateSolidBrush, DeleteObject, RGN_DIFF, SetWindowRgn};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, LWA_ALPHA, RegisterClassW, SW_SHOWNOACTIVATE,
    SetLayeredWindowAttributes, ShowWindow, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

const THICKNESS: i32 = 3;
const RED: COLORREF = COLORREF(0x0040_40E8); // 0x00BBGGRR

/// Visible until dropped. Must be created and dropped on the UI thread.
pub struct RegionBorder(HWND);

impl RegionBorder {
    /// `None` if Windows refuses; recording works fine without it.
    pub fn show(mon: &MonitorInfo, region: PixelRect) -> Option<Self> {
        let (left, top) = (region.x as i32, region.y as i32);
        let (right, bottom) = (left + region.w as i32, top + region.h as i32);
        // Just outside the region, but never off the monitor (there it overlaps the region's edge;
        // it's excluded from the recording anyway).
        let (mon_w, mon_h) = (mon.width as i32, mon.height as i32);
        let (x0, y0) = ((left - THICKNESS).max(0), (top - THICKNESS).max(0));
        let (x1, y1) = ((right + THICKNESS).min(mon_w), (bottom + THICKNESS).min(mon_h));
        let (w, h) = (x1 - x0, y1 - y0);
        unsafe {
            static CLASS: std::sync::Once = std::sync::Once::new();
            CLASS.call_once(|| {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hbrBackground: CreateSolidBrush(RED),
                    lpszClassName: w!("SimpleCapBorder"),
                    ..Default::default()
                });
            });
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                w!("SimpleCapBorder"),
                w!(""),
                WS_POPUP,
                mon.x + x0,
                mon.y + y0,
                w,
                h,
                None,
                None,
                None,
                None,
            )
            .ok()?;
            let border = Self(hwnd);
            // Cut out the middle.
            let frame = CreateRectRgn(0, 0, w, h);
            let hole = CreateRectRgn(THICKNESS, THICKNESS, w - THICKNESS, h - THICKNESS);
            CombineRgn(Some(frame), Some(frame), Some(hole), RGN_DIFF);
            let _ = DeleteObject(hole.into());
            SetWindowRgn(hwnd, Some(frame), false); // the system owns `frame` now
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA).ok()?;
            screen::exclude_from_capture(hwnd.0 as isize);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Some(border)
        }
    }
}

impl Drop for RegionBorder {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

extern "system" fn wnd_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}
