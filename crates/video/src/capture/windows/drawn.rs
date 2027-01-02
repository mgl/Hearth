//! A picture of a window or of a screen as the system draws it, without a
//! capture session: starting one flashes a frame around what it records.

#![expect(unsafe_code, reason = "calls the drawing functions of the system")]

use super::super::{Sides, part_seen};
use crate::picture::{Order, Pixels};
use std::ffi::c_void;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleDC, CreateDIBSection,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GdiFlush, GetDC, GetMonitorInfoW, HBITMAP, HDC,
    HGDIOBJ, HMONITOR, MONITORINFO, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::HiDpi::{GetWindowDpiAwarenessContext, SetThreadDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, PW_RENDERFULLCONTENT};

/// No screen nor window is larger, each way.
const LARGEST: i32 = 16_384;

/// Memory the system draws in: rows from the top, blue, green, red and a byte
/// that means nothing.
struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    bits: *const u8,
    width: u32,
    height: u32,
}

impl Canvas {
    fn new(width: i32, height: i32) -> Option<Self> {
        if !(1..=LARGEST).contains(&width) || !(1..=LARGEST).contains(&height) {
            return None;
        }
        let header = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // from the top
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let info = BITMAPINFO {
            bmiHeader: header,
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut::<c_void>();
        // SAFETY: `info` and `bits` live through the calls that are given
        // them, and what was made is deleted when the rest fails.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return None;
            }
            let made = CreateDIBSection(
                Some(dc),
                &raw const info,
                DIB_RGB_COLORS,
                &raw mut bits,
                None,
                0,
            );
            let bitmap = match made {
                Ok(bitmap) if !bits.is_null() => bitmap,
                Ok(bitmap) => {
                    let _ = DeleteObject(bitmap.into());
                    let _ = DeleteDC(dc);
                    return None;
                }
                Err(_) => {
                    let _ = DeleteDC(dc);
                    return None;
                }
            };
            let before = SelectObject(dc, bitmap.into());
            Some(Self {
                dc,
                bitmap,
                before,
                bits: bits.cast(),
                width: width as u32,
                height: height as u32,
            })
        }
    }

    fn pixels(&self) -> Option<Pixels<'_>> {
        let (w, h) = (self.width as usize, self.height as usize);
        // SAFETY: the system gave `bits` for a bitmap of this size at 4
        // bytes a pixel, which lives as long as `self`; once flushed, it
        // draws in it no more until asked again.
        let data = unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, w * h * 4)
        };
        Pixels::new(data, self.width, self.height, w * 4, Order::Bgra)
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: made in `new`, used by nothing else, and deleted once: the
        // bitmap after it is taken out of the context.
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// What a window shows, even behind others: the system draws it again for
/// us. Without the margin it keeps around itself to be resized by.
pub fn window<T>(window: *mut c_void, with: impl FnOnce(Pixels) -> T) -> Option<T> {
    let window = HWND(window);
    let mut whole = RECT::default();
    // SAFETY: writes one `RECT`; a window that is gone is an error.
    unsafe { GetWindowRect(window, &raw mut whole) }.ok()?;
    let mut seen = whole;
    // SAFETY: this attribute is a `RECT`, and the size given is that of one.
    // Where it fails `seen` is untouched: the whole window.
    let _ = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut seen).cast(),
            size_of::<RECT>() as u32,
        )
    };
    // A program that knows nothing of the scale of the screen is enlarged by
    // the system, but drawn here at its own size: the one it is told.
    let mut own = whole;
    // SAFETY: only this thread sees positions as that window does, for one
    // call that writes one `RECT`, and sees them as before after it.
    unsafe {
        let ours = SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(window));
        let _ = GetWindowRect(window, &raw mut own);
        SetThreadDpiAwarenessContext(ours);
    }
    let canvas = Canvas::new(own.right - own.left, own.bottom - own.top)?;
    // SAFETY: both handles are valid for the call; it only draws in ours.
    let drawn = unsafe { PrintWindow(window, canvas.dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)) };
    if !drawn.as_bool() {
        return None;
    }
    let all = canvas.pixels()?;
    let sides = |r: RECT| Sides(r.left, r.top, r.right, r.bottom);
    let part = part_seen(sides(whole), sides(seen), (all.width, all.height))
        .and_then(|(x, y, w, h)| all.part(x, y, w, h));
    Some(with(part.unwrap_or(all)))
}

/// What a screen shows.
pub fn screen<T>(monitor: *mut c_void, with: impl FnOnce(Pixels) -> T) -> Option<T> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: writes one `MONITORINFO`, whose size it is told.
    if !unsafe { GetMonitorInfoW(HMONITOR(monitor), &raw mut info) }.as_bool() {
        return None;
    }
    let at = info.rcMonitor;
    let (w, h) = (at.right - at.left, at.bottom - at.top);
    let canvas = Canvas::new(w, h)?;
    // SAFETY: the context of all the screens is given back once copied from,
    // and the copy stays within the canvas, which is of this size.
    let drawn = unsafe {
        let screens = GetDC(None);
        let drawn = BitBlt(
            canvas.dc,
            0,
            0,
            w,
            h,
            Some(screens),
            at.left,
            at.top,
            SRCCOPY | CAPTUREBLT,
        );
        ReleaseDC(None, screens);
        drawn
    };
    drawn.ok()?;
    canvas.pixels().map(with)
}
