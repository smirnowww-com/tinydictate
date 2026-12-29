//! Маленькая иконка записи поверх экрана (индикатор «идёт запись»).
//!
//! Принцип «не сломать текущий функционал»:
//! - Окно создаётся ОДИН раз скрытым, дальше только показывается/прячется — без пересоздания.
//! - Окно НИКОГДА не активирует TinyDictate и НЕ забирает фокус клавиатуры:
//!   * macOS: бордерлесс `NSWindow` без права стать key-window, показ через `orderFrontRegardless`
//!     (не меняет ни активное приложение, ни фокусный элемент), клики сквозные (`ignoresMouseEvents`).
//!   * Windows: `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED`,
//!     показ через `ShowWindow(SW_SHOWNOACTIVATE)` + `SetWindowPos(... SWP_NOACTIVATE)` — окно
//!     никогда не становится `GetForegroundWindow` и не ловит клики мыши.
//! - Окно не трогает главное окно egui/winit и не участвует в его логике трея/минимизации.
//! - Перед захватом цели вставки (`stop_recording` -> `capture_focus_target`) иконка принудительно скрывается.
//!
//! Настройка внешнего вида и положения — только константы ниже + ассеты в `src/assets/`:
//! - Картинка: `src/assets/hud-icon-256.png` (Mac) и `src/assets/hud-win-80.bgra` (Windows),
//!   пересобираются скриптом `scripts/generate-icon-assets.py`.
//! - Размер: `HUD_SIZE_PT` (Mac, логические пункты) и размер битмапа на Windows (80 px в скрипте).

/// Индикатор включён по умолчанию; в окне настроек есть галочка отключения без пересборки.
pub const HUD_ENABLED_BY_DEFAULT: bool = true;
/// Размер окна индикатора на macOS в логических пунктах (на Retina даёт 2x чёткость).
#[cfg(target_os = "macos")]
pub const HUD_SIZE_PT: f64 = 80.0;
/// Размер окна индикатора на Windows в физических пикселях (совпадает с битмапом 80x80).
#[cfg(windows)]
pub const HUD_SIZE_PX: i32 = 80;
/// Сдвиг от точного центра экрана (можно изменить, чтобы сместить индикатор).
pub const HUD_OFFSET_X: f64 = 0.0;
pub const HUD_OFFSET_Y: f64 = 0.0;

/// Чистое правило видимости: индикатор показан только во время активной записи (не финализации).
pub fn should_show_hud(enabled: bool, recording: bool, finishing: bool) -> bool {
    enabled && recording && !finishing
}

pub struct RecordingHud {
    window: Option<imp::HudWindow>,
    is_shown: bool,
}

impl RecordingHud {
    /// Создаёт нативное окно скрытым. Если создание не удалось — приложение работает как раньше без индикатора.
    pub fn new() -> Self {
        Self {
            window: imp::HudWindow::create(),
            is_shown: false,
        }
    }

    /// Синхронизирует видимость с состоянием записи. При неизменном состоянии ничего не вызывает ОС.
    pub fn set_visible(&mut self, visible: bool) {
        if visible == self.is_shown {
            return;
        }
        if let Some(w) = self.window.as_ref() {
            if visible {
                w.show_centered();
            } else {
                w.hide();
            }
        }
        self.is_shown = visible;
    }

    /// Принудительно скрывает индикатор немедленно (вызывается ДО захвата цели вставки при остановке).
    pub fn hide_now(&mut self) {
        if let Some(w) = self.window.as_ref() {
            w.hide();
        }
        self.is_shown = false;
    }
}

impl Default for RecordingHud {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RecordingHud {
    fn drop(&mut self) {
        self.hide_now();
        if let Some(w) = self.window.take() {
            w.destroy();
        }
    }
}

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------
#[cfg(target_os = "macos")]
mod imp {
    use super::{HUD_OFFSET_X, HUD_OFFSET_Y, HUD_SIZE_PT};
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
    unsafe fn msg_void_1_rect(obj: Id, s: Sel, r: NSRect) -> Id {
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

    pub struct HudWindow {
        ns_window: Id,
    }

    impl HudWindow {
        pub fn create() -> Option<Self> {
            unsafe {
                let win_cls = objc_getClass(c"NSWindow".as_ptr());
                let data_cls = objc_getClass(c"NSData".as_ptr());
                let img_cls = objc_getClass(c"NSImage".as_ptr());
                let view_cls = objc_getClass(c"NSImageView".as_ptr());
                let color_cls = objc_getClass(c"NSColor".as_ptr());
                if win_cls.is_null() || data_cls.is_null() || img_cls.is_null() || view_cls.is_null() || color_cls.is_null() {
                    return None;
                }

                // Создаём бордерлесс NSWindow: styleMask=0 (Borderless) — у него по умолчанию canBecomeKeyWindow = NO.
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
                // Критично: иначе AppKit прячет окно при деактивации нашего приложения (а оно активно у целевой программы!).
                msg_void_1_bool(win, sel(c"setHidesOnDeactivate:"), 0);
                // NSWindowCollectionBehaviorCanJoinAllSpaces (1) — видна на текущем рабочем столе Spaces.
                msg_void_1_usize(win, sel(c"setCollectionBehavior:"), 1);

                let png = include_bytes!("assets/hud-icon-256.png");
                let data = msg_data_with_bytes(data_cls, png.as_ptr(), png.len());
                if !data.is_null() {
                    let img_alloc = msg_id_0(img_cls, sel(c"alloc"));
                    let f_init_img: unsafe extern "C" fn(Id, Sel, Id) -> Id =
                        std::mem::transmute(objc_msgSend as *const ());
                    let image = f_init_img(img_alloc, sel(c"initWithData:"), data);
                    if !image.is_null() {
                        let view_alloc = msg_id_0(view_cls, sel(c"alloc"));
                        let view = msg_void_1_rect(view_alloc, sel(c"initWithFrame:"), content_rect);
                        if !view.is_null() {
                            msg_void_1_id(view, sel(c"setImage:"), image);
                            // NSImageScaleProportionallyUpOrDown = 3 (2 = NSImageScaleNone — обрезает угол 256pt PNG).
                            msg_void_1_isize(view, sel(c"setImageScaling:"), 3);
                            msg_void_1_id(win, sel(c"setContentView:"), view);
                        }
                    }
                }

                Some(Self { ns_window: win })
            }
        }

        pub fn show_centered(&self) {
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

        pub fn hide(&self) {
            unsafe {
                let f: unsafe extern "C" fn(Id, Sel, Id) = std::mem::transmute(objc_msgSend as *const ());
                f(self.ns_window, sel(c"orderOut:"), std::ptr::null_mut());
            }
        }

        pub fn destroy(self) {
            self.hide();
            // Сам NSWindow намеренно оставляем под контролем ОС до завершения процесса (живёт один инстанс приложения).
            std::mem::forget(self);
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
            // Fallback: главный экран (visibleFrame без строки меню/Dock).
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
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------
#[cfg(windows)]
mod imp {
    use super::{HUD_OFFSET_X, HUD_OFFSET_Y, HUD_SIZE_PX};
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
        CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetMonitorInfoW, HGDIOBJ, MONITORINFO,
        MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint, ReleaseDC, SelectObject,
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

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    pub struct HudWindow {
        hwnd: HWND,
    }

    impl HudWindow {
        pub fn create() -> Option<Self> {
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
                // Если класс уже зарегистрирован — RegisterClassExW вернёт 0, CreateWindowExW всё равно сработает.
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

                let hud = Self { hwnd };
                if !hud.upload_bitmap() {
                    DestroyWindow(hwnd);
                    return None;
                }
                Some(hud)
            }
        }

        /// Загружает готовый premultiplied BGRA буфер в слоистое окно один раз при создании.
        unsafe fn upload_bitmap(&self) -> bool {
            const BMP: &[u8] = include_bytes!("assets/hud-win-80.bgra");
            unsafe {
                let screen_dc = GetDC(std::ptr::null_mut());
                if screen_dc.is_null() {
                    return false;
                }
                let mem_dc = CreateCompatibleDC(screen_dc);
                if mem_dc.is_null() {
                    ReleaseDC(std::ptr::null_mut(), screen_dc);
                    return false;
                }

                let mut bmi: BITMAPINFO = std::mem::zeroed();
                bmi.bmiHeader = BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: HUD_SIZE_PX,
                    biHeight: -HUD_SIZE_PX, // отрицательная высота = top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: BMP.len() as u32,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let hbm = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                if hbm.is_null() || bits.is_null() {
                    DeleteDC(mem_dc);
                    ReleaseDC(std::ptr::null_mut(), screen_dc);
                    return false;
                }

                std::ptr::copy_nonoverlapping(BMP.as_ptr(), bits as *mut u8, BMP.len());
                let prev_obj = SelectObject(mem_dc, hbm as HGDIOBJ);

                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let size = SIZE { cx: HUD_SIZE_PX, cy: HUD_SIZE_PX };
                let src_pt = POINT { x: 0, y: 0 };
                let dst_pt = POINT { x: 0, y: 0 };
                let ok = UpdateLayeredWindow(
                    self.hwnd,
                    screen_dc,
                    &dst_pt,
                    &size,
                    mem_dc,
                    &src_pt,
                    0,
                    &blend,
                    ULW_ALPHA,
                ) != 0;

                SelectObject(mem_dc, prev_obj);
                DeleteObject(hbm as HGDIOBJ);
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                ok
            }
        }

        pub fn show_centered(&self) {
            unsafe {
                let (x, y) = monitor_work_center(self.hwnd);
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

        pub fn hide(&self) {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }

        pub fn destroy(self) {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
                DestroyWindow(self.hwnd);
            }
            std::mem::forget(self);
        }
    }

    impl Drop for HudWindow {
        fn drop(&mut self) {
            self.hide();
        }
    }

    unsafe fn monitor_work_center(_hwnd: HWND) -> (i32, i32) {
        unsafe {
            let mut pt = POINT { x: 0, y: 0 };
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut pt);
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if hmon != std::ptr::null_mut() && GetMonitorInfoW(hmon, &mut mi) != 0 {
                let r = mi.rcWork;
                let x = (r.left + r.right) / 2 - HUD_SIZE_PX / 2 + HUD_OFFSET_X as i32;
                let y = (r.top + r.bottom) / 2 - HUD_SIZE_PX / 2 + HUD_OFFSET_Y as i32;
                return (x, y);
            }
            (640, 360)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_visibility_only_during_active_recording() {
        assert!(should_show_hud(true, true, false));
        assert!(!should_show_hud(true, true, true), "во время финального распознавания иконка уже не показывается");
        assert!(!should_show_hud(true, false, false), "после остановки иконка скрыта");
        assert!(!should_show_hud(false, true, false), "галочка отключения выключает индикатор даже при записи");
    }
}
