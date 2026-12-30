//! Нативный индикатор записи macOS (без права стать key-window, клики сквозные).

use crate::hud::{HUD_FRAME_COUNT, HUD_OFFSET_X, HUD_OFFSET_Y};

const HUD_SIZE_PT: f64 = 80.0;
use std::ffi::{c_char, c_void};

type Id = *mut c_void;
type Sel = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct NSPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct NSRect {
    origin: NSPoint,
    size: NSSize,
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
}

fn sel(name: &std::ffi::CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}

const FRAME_PNGS: [&[u8]; HUD_FRAME_COUNT] = [
    include_bytes!("../../assets/hud-frames/f00.png"),
    include_bytes!("../../assets/hud-frames/f01.png"),
    include_bytes!("../../assets/hud-frames/f02.png"),
    include_bytes!("../../assets/hud-frames/f03.png"),
    include_bytes!("../../assets/hud-frames/f04.png"),
    include_bytes!("../../assets/hud-frames/f05.png"),
    include_bytes!("../../assets/hud-frames/f06.png"),
    include_bytes!("../../assets/hud-frames/f07.png"),
    include_bytes!("../../assets/hud-frames/f08.png"),
    include_bytes!("../../assets/hud-frames/f09.png"),
    include_bytes!("../../assets/hud-frames/f10.png"),
    include_bytes!("../../assets/hud-frames/f11.png"),
    include_bytes!("../../assets/hud-frames/f12.png"),
    include_bytes!("../../assets/hud-frames/f13.png"),
    include_bytes!("../../assets/hud-frames/f14.png"),
    include_bytes!("../../assets/hud-frames/f15.png"),
];

unsafe fn msg_id_0(obj: Id, s: Sel) -> Id {
    let f: unsafe extern "C" fn(Id, Sel) -> Id = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_void_1_usize(obj: Id, s: Sel, a: usize) {
    let f: unsafe extern "C" fn(Id, Sel, usize) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a) }
}
unsafe fn msg_void_1_isize(obj: Id, s: Sel, a: isize) {
    let f: unsafe extern "C" fn(Id, Sel, isize) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a) }
}
unsafe fn msg_void_1_bool(obj: Id, s: Sel, b: u8) {
    let f: unsafe extern "C" fn(Id, Sel, u8) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, b) }
}
unsafe fn msg_void_1_id(obj: Id, s: Sel, a: Id) {
    let f: unsafe extern "C" fn(Id, Sel, Id) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a) }
}
unsafe fn msg_init_rect(obj: Id, s: Sel, r: NSRect) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, NSRect) -> Id = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, r) }
}
unsafe fn msg_rect_0(obj: Id, s: Sel) -> NSRect {
    let f: unsafe extern "C" fn(Id, Sel) -> NSRect = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_point_0(obj: Id, s: Sel) -> NSPoint {
    let f: unsafe extern "C" fn(Id, Sel) -> NSPoint = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_void_1_point(obj: Id, s: Sel, p: NSPoint) {
    let f: unsafe extern "C" fn(Id, Sel, NSPoint) = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, p) }
}
unsafe fn msg_init_window(obj: Id, r: NSRect) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, NSRect, usize, isize, u8) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, sel(c"initWithContentRect:styleMask:backing:defer:"), r, 0, 2, 0) }
}
unsafe fn msg_data_with_bytes(cls: Id, bytes: *const u8, len: usize) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, *const u8, usize) -> Id =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(cls, sel(c"dataWithBytes:length:"), bytes, len) }
}

pub(crate) struct HudWindow {
    ns_window: Id,
    image_view: Id,
    images: Vec<Id>,
}

impl HudWindow {
    pub(crate) fn create() -> Option<Self> {
        unsafe {
            let win_cls = objc_getClass(c"NSWindow".as_ptr());
            let data_cls = objc_getClass(c"NSData".as_ptr());
            let img_cls = objc_getClass(c"NSImage".as_ptr());
            let view_cls = objc_getClass(c"NSImageView".as_ptr());
            let color_cls = objc_getClass(c"NSColor".as_ptr());
            if win_cls.is_null() || data_cls.is_null() || img_cls.is_null() || view_cls.is_null() || color_cls.is_null() {
                return None;
            }

            let content_rect = NSRect {
                origin: NSPoint { x: 0.0, y: 0.0 },
                size: NSSize { width: HUD_SIZE_PT, height: HUD_SIZE_PT },
            };
            let alloc_win = msg_id_0(win_cls, sel(c"alloc"));
            if alloc_win.is_null() {
                return None;
            }
            let win = msg_init_window(alloc_win, content_rect);
            if win.is_null() {
                return None;
            }

            msg_void_1_bool(win, sel(c"setReleasedWhenClosed:"), 0);
            msg_void_1_bool(win, sel(c"setOpaque:"), 0);
            let clear_color = msg_id_0(color_cls, sel(c"clearColor"));
            msg_void_1_id(win, sel(c"setBackgroundColor:"), clear_color);
            msg_void_1_bool(win, sel(c"setHasShadow:"), 0);
            // NSStatusWindowLevel (25) — поверх обычных окон документов/браузеров.
            msg_void_1_isize(win, sel(c"setLevel:"), 25);
            // Мышь проходит сквозь иконку — индикатор никогда не перехватит клик или фокус мыши.
            msg_void_1_bool(win, sel(c"setIgnoresMouseEvents:"), 1);
            // Иначе AppKit прячет окно при деактивации нашего приложения.
            msg_void_1_bool(win, sel(c"setHidesOnDeactivate:"), 0);
            // NSWindowCollectionBehaviorCanJoinAllSpaces (1).
            msg_void_1_usize(win, sel(c"setCollectionBehavior:"), 1);

            // Заранее декодируем все 16 PNG-кадров в NSImage один раз при создании окна.
            let mut images: Vec<Id> = Vec::with_capacity(HUD_FRAME_COUNT);
            for png in FRAME_PNGS {
                let data = msg_data_with_bytes(data_cls, png.as_ptr(), png.len());
                if data.is_null() {
                    return None;
                }
                let img_alloc = msg_id_0(img_cls, sel(c"alloc"));
                let f_init_img: unsafe extern "C" fn(Id, Sel, Id) -> Id =
                    std::mem::transmute(objc_msgSend as *const ());
                let image = f_init_img(img_alloc, sel(c"initWithData:"), data);
                if image.is_null() {
                    return None;
                }
                images.push(image);
            }

            let view_alloc = msg_id_0(view_cls, sel(c"alloc"));
            let view = msg_init_rect(view_alloc, sel(c"initWithFrame:"), content_rect);
            if view.is_null() {
                return None;
            }
            msg_void_1_id(view, sel(c"setImage:"), images[0]);
            // NSImageScaleProportionallyUpOrDown = 3.
            msg_void_1_isize(view, sel(c"setImageScaling:"), 3);
            msg_void_1_id(win, sel(c"setContentView:"), view);

            Some(Self { ns_window: win, image_view: view, images })
        }
    }

    /// Меняет только картинку внутри NSImageView — окно, фокус и уровень не трогаются.
    pub(crate) fn apply_frame(&self, frame_idx: usize) {
        let idx = frame_idx.min(self.images.len().saturating_sub(1));
        if let Some(&img) = self.images.get(idx) {
            unsafe { msg_void_1_id(self.image_view, sel(c"setImage:"), img) };
        }
    }

    pub(crate) fn show_centered(&self) {
        unsafe {
            let (ox, oy) = screen_center_cocoa();
            let origin = NSPoint {
                x: ox - HUD_SIZE_PT / 2.0 + HUD_OFFSET_X,
                y: oy - HUD_SIZE_PT / 2.0 + HUD_OFFSET_Y,
            };
            msg_void_1_point(self.ns_window, sel(c"setFrameOrigin:"), origin);
            // orderFrontRegardless показывает окно поверх, НЕ делая его key-window и НЕ активируя приложение.
            let f: unsafe extern "C" fn(Id, Sel) = std::mem::transmute(objc_msgSend as *const ());
            f(self.ns_window, sel(c"orderFrontRegardless"));
        }
    }

    pub(crate) fn hide(&self) {
        unsafe {
            let f: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
            f(self.ns_window, sel(c"orderOut:"), std::ptr::null_mut());
        }
    }
}

impl Drop for HudWindow {
    fn drop(&mut self) {
        self.hide();
    }
}

/// Центр видимого кадра (visibleFrame) экрана, на котором сейчас курсор мыши, в координатах Cocoa.
unsafe fn screen_center_cocoa() -> (f64, f64) {
    unsafe {
        let screen_cls = objc_getClass(c"NSScreen".as_ptr());
        let event_cls = objc_getClass(c"NSEvent".as_ptr());
        let mouse = msg_point_0(event_cls, sel(c"mouseLocation"));
        if !screen_cls.is_null() {
            let screens = msg_id_0(screen_cls, sel(c"screens"));
            if !screens.is_null() {
                let count = msg_usize_0(screens, sel(c"count"));
                for i in 0..count {
                    let s = msg_id_at(screens, sel(c"objectAtIndex:"), i);
                    if s.is_null() { continue; }
                    let f = msg_rect_0(s, sel(c"visibleFrame"));
                    if point_in_rect(mouse, f) {
                        return (f.origin.x + f.size.width / 2.0, f.origin.y + f.size.height / 2.0);
                    }
                }
            }
        }
        if !screen_cls.is_null() {
            let main_s = msg_id_0(screen_cls, sel(c"mainScreen"));
            if !main_s.is_null() {
                let f = msg_rect_0(main_s, sel(c"visibleFrame"));
                return (f.origin.x + f.size.width / 2.0, f.origin.y + f.size.height / 2.0);
            }
        }
        (720.0, 450.0)
    }
}

fn point_in_rect(p: NSPoint, r: NSRect) -> bool {
    p.x >= r.origin.x && p.x <= r.origin.x + r.size.width
        && p.y >= r.origin.y && p.y <= r.origin.y + r.size.height
}

unsafe fn msg_usize_0(obj: Id, s: Sel) -> usize {
    let f: unsafe extern "C" fn(Id, Sel) -> usize = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_id_at(obj: Id, s: Sel, idx: usize) -> Id {
    let f: unsafe extern "C" fn(Id, Sel, usize) -> Id = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, idx) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn embedded_frames_buffers_have_full_length() {
        assert_eq!(super::FRAME_PNGS.len(), crate::hud::HUD_FRAME_COUNT);
        for p in super::FRAME_PNGS {
            assert!(!p.is_empty());
        }
    }
}
