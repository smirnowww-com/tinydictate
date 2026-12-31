//! Нативный индикатор записи Windows (WS_EX_NOACTIVATE | LAYERED | TRANSPARENT | TOOLWINDOW).

use crate::hud::{HUD_FRAME_COUNT, HUD_OFFSET_X, HUD_OFFSET_Y};

const HUD_SIZE_PX: i32 = 80;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ,
    MONITORINFO, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint, ReleaseDC, SelectObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_SHOWWINDOW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
    HWND_TOPMOST,
};

const CLASS_NAME: &[u16] = &[
    b'T' as u16, b'i' as u16, b'n' as u16, b'y' as u16, b'D' as u16, b'i' as u16, b'c' as u16,
    b't' as u16, b'a' as u16, b't' as u16, b'e' as u16, b'H' as u16, b'u' as u16, b'd' as u16,
    b'W' as u16, b'n' as u16, b'd' as u16, 0,
];

const FRAME_STRIDE: usize = (HUD_SIZE_PX as usize) * (HUD_SIZE_PX as usize) * 4;
const ALL_FRAMES: &[u8] = include_bytes!("../../assets/hud-frames-80.bgra");

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

pub(crate) struct HudWindow {
    hwnd: HWND,
    mem_dc: HDC,
    hbitmap: HBITMAP,
    prev_obj: HGDIOBJ,
    bits: *mut c_void,
}

impl HudWindow {
    pub(crate) fn create() -> Option<Self> {
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: CLASS_NAME.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            let _ = RegisterClassExW(&wc);

            let ex_style = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let hwnd = CreateWindowExW(
                ex_style,
                CLASS_NAME.as_ptr(),
                CLASS_NAME.as_ptr(),
                WS_POPUP,
                0,
                0,
                HUD_SIZE_PX,
                HUD_SIZE_PX,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }

            // Постоянная DIB-секция на всю жизнь окна: кадры копируются прямо в её память.
            let screen_dc = GetDC(std::ptr::null_mut());
            if screen_dc.is_null() {
                DestroyWindow(hwnd);
                return None;
            }
            let mem_dc = CreateCompatibleDC(screen_dc);
            if mem_dc.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                DestroyWindow(hwnd);
                return None;
            }

            let mut bmi: BITMAPINFO = std::mem::zeroed();
            bmi.bmiHeader = BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: HUD_SIZE_PX,
                biHeight: -HUD_SIZE_PX, // отрицательная высота = top-down DIB
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: FRAME_STRIDE as u32,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbitmap = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if hbitmap.is_null() || bits.is_null() {
                if !hbitmap.is_null() {
                    DeleteObject(hbitmap as HGDIOBJ);
                }
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                DestroyWindow(hwnd);
                return None;
            }

            let prev_obj = SelectObject(mem_dc, hbitmap as HGDIOBJ);
            let hud = Self { hwnd, mem_dc, hbitmap, prev_obj, bits };
            if !hud.push_frame_to_os(0) {
                return None; // Drop для hud корректно очистит GDI и HWND один раз
            }
            Some(hud)
        }
    }

    /// Заливает кадр в DIB и обновляет слоистое окно. Позицию не трогает: `pptdst = NULL` в `UpdateLayeredWindow`.
    fn push_frame_to_os(&self, frame_idx: usize) -> bool {
        unsafe {
            let idx = frame_idx.min(HUD_FRAME_COUNT - 1);
            let start = idx * FRAME_STRIDE;
            let src = &ALL_FRAMES[start..start + FRAME_STRIDE];
            std::ptr::copy_nonoverlapping(src.as_ptr(), self.bits as *mut u8, FRAME_STRIDE);

            let screen_dc = GetDC(std::ptr::null_mut());
            if screen_dc.is_null() {
                return false;
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let size = SIZE { cx: HUD_SIZE_PX, cy: HUD_SIZE_PX };
            let src_pt = POINT { x: 0, y: 0 };
            let ok = UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                std::ptr::null(), // позиция задаётся только через SetWindowPos
                &size,
                self.mem_dc,
                &src_pt,
                0,
                &blend,
                ULW_ALPHA,
            ) != 0;
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            ok
        }
    }

    pub(crate) fn apply_frame(&self, frame_idx: usize) {
        self.push_frame_to_os(frame_idx);
    }

    pub(crate) fn show_centered(&self) {
        unsafe {
            let (x, y) = monitor_work_center();
            // SW_SHOWNOACTIVATE + SWP_NOACTIVATE — ни один вызов не может активировать наше окно.
            ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                HUD_SIZE_PX,
                HUD_SIZE_PX,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub(crate) fn hide(&self) {
        unsafe {
            ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Освобождает GDI-ресурсы и уничтожает HWND (вызывается из Drop).
    fn cleanup(&mut self) {
        unsafe {
            if self.hwnd.is_null() {
                return;
            }
            ShowWindow(self.hwnd, SW_HIDE);
            if !self.prev_obj.is_null() {
                SelectObject(self.mem_dc, self.prev_obj);
                self.prev_obj = std::ptr::null_mut();
            }
            if !self.hbitmap.is_null() {
                DeleteObject(self.hbitmap as HGDIOBJ);
                self.hbitmap = std::ptr::null_mut();
            }
            if !self.mem_dc.is_null() {
                DeleteDC(self.mem_dc);
                self.mem_dc = std::ptr::null_mut();
            }
            DestroyWindow(self.hwnd);
            self.hwnd = std::ptr::null_mut();
        }
    }
}

impl Drop for HudWindow {
    fn drop(&mut self) {
        self.cleanup();
    }
}

unsafe fn monitor_work_center() -> (i32, i32) {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if !hmon.is_null() && GetMonitorInfoW(hmon, &mut mi) != 0 {
            let r = mi.rcWork;
            let x = (r.left + r.right) / 2 - HUD_SIZE_PX / 2 + HUD_OFFSET_X as i32;
            let y = (r.top + r.bottom) / 2 - HUD_SIZE_PX / 2 + HUD_OFFSET_Y as i32;
            return (x, y);
        }
        (640, 360)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_frames_buffers_have_full_length() {
        assert_eq!(super::ALL_FRAMES.len(), crate::hud::HUD_FRAME_COUNT * super::FRAME_STRIDE);
    }
}
