//! Индикатор записи поверх экрана: микрофон с нашим логотипом внутри капсулы и пульс бордера.
//!
//! Анимация (выбор Макса):
//! - Анимация — пульс мятного кольца по контуру скруглённого квадрата с постоянным ритмом
//!   (16 кадров по ~65 мс ≈ 1,04 с на цикл). НЕ зависит от громкости голоса.
//! - Анимация идёт только пока идёт речь/распознавание слов (`LiveText` обновлялся недавно,
//!   окно удержания `SPEECH_HOLD_MS`). В тишине окно переключается на кадр 0 (чистый значок
//!   без кольца) и больше не перерисовывается — нулевая нагрузка в простое.
//!
//! Принцип «не сломать текущий функционал»:
//! - Окно создаётся ОДИН раз скрытым, дальше только показывается/прячется — без пересоздания.
//! - Окно НИКОГДА не активирует TinyDictate и НЕ забирает фокус клавиатуры:
//!   * macOS: бордерлесс `NSWindow` без права стать key-window, показ через `orderFrontRegardless`,
//!     смена кадра — только `setImage:` у `NSImageView` (окно не трогает фокус/уровень/позицию),
//!     клики сквозные (`ignoresMouseEvents`), `hidesOnDeactivate = false`.
//!   * Windows: `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED`,
//!     показ через `SW_SHOWNOACTIVATE` + `SetWindowPos(... SWP_NOACTIVATE)`, смена кадра — только
//!     обновление пикселей слоистого окна (`UpdateLayeredWindow` с `pptdst = NULL`, позиция не меняется).
//! - Перед захватом цели вставки (`stop_recording` -> `capture_focus_target`) иконка принудительно скрывается.

/// Индикатор включён по умолчанию; в окне настроек есть галочка отключения без пересборки.
pub const HUD_ENABLED_BY_DEFAULT: bool = true;
/// Сколько мс после последнего изменения распознанного текста анимация считается активной.
pub const SPEECH_HOLD_MS: u64 = 1300;
/// Шаг покадровой анимации в мс.
pub const FRAME_INTERVAL_MS: u64 = 65;
/// Всего кадров в цикле пульса (кадр 0 — без кольца, чистый значок для тишины).
pub const HUD_FRAME_COUNT: usize = 16;

/// Размер окна индикатора на macOS в логических пунктах.
#[cfg(target_os = "macos")]
pub const HUD_SIZE_PT: f64 = 80.0;
/// Размер окна индикатора на Windows в физических пикселях (совпадает с битмапом кадра 80x80).
#[cfg(windows)]
pub const HUD_SIZE_PX: i32 = 80;
/// Сдвиг от центра рабочей области экрана с курсором (0, 0 — ровно по центру).
pub const HUD_OFFSET_X: f64 = 0.0;
pub const HUD_OFFSET_Y: f64 = 0.0;

/// Чистое правило видимости: индикатор показан только во время активной записи (не финализации).
pub fn should_show_hud(enabled: bool, recording: bool, finishing: bool) -> bool {
    enabled && recording && !finishing
}

/// Речь считается активной (для анимации), если распознанный текст недавно обновлялся.
pub fn is_speech_active(last_text_update: std::time::Instant, now: std::time::Instant, hold: std::time::Duration) -> bool {
    now.saturating_duration_since(last_text_update) <= hold
}

/// Чистый переход номера кадра: в тишине — кадр 0 (без кольца), при анимации — следующий по кругу по таймеру.
fn next_frame(current: usize, animate: bool, tick_due: bool) -> usize {
    if !animate {
        0
    } else if tick_due {
        (current + 1) % HUD_FRAME_COUNT
    } else {
        current
    }
}

pub struct RecordingHud {
    window: Option<imp::HudWindow>,
    is_shown: bool,
    frame_idx: usize,
    last_frame_at: std::time::Instant,
}

impl RecordingHud {
    /// Создаёт нативное окно скрытым. Если создание не удалось — приложение работает как раньше без индикатора.
    pub fn new() -> Self {
        Self {
            window: imp::HudWindow::create(),
            is_shown: false,
            frame_idx: 0,
            last_frame_at: std::time::Instant::now(),
        }
    }

    /// Синхронизирует показ и кадр анимации. В неизменном состоянии не дёргает нативное окно лишний раз.
    pub fn sync(&mut self, visible: bool, animate: bool) {
        let Some(w) = self.window.as_ref() else {
            self.is_shown = visible;
            return;
        };

        if !visible {
            if self.is_shown {
                w.hide();
                self.is_shown = false;
            }
            if self.frame_idx != 0 {
                self.frame_idx = 0;
                w.apply_frame(0);
            }
            return;
        }

        if !self.is_shown {
            // Перед показом гарантируем чистый статичный кадр (без кольца).
            self.frame_idx = 0;
            w.apply_frame(0);
            w.show_centered();
            self.is_shown = true;
            self.last_frame_at = std::time::Instant::now();
            return;
        }

        let tick_due = self.last_frame_at.elapsed() >= std::time::Duration::from_millis(FRAME_INTERVAL_MS);
        let next = next_frame(self.frame_idx, animate, tick_due);
        if next != self.frame_idx {
            self.frame_idx = next;
            w.apply_frame(next);
        }
        if animate && tick_due {
            self.last_frame_at = std::time::Instant::now();
        }
    }

    /// Принудительно скрывает индикатор немедленно (вызывается ДО захвата цели вставки при остановке).
    pub fn hide_now(&mut self) {
        if let Some(w) = self.window.as_ref() {
            w.hide();
            if self.frame_idx != 0 {
                self.frame_idx = 0;
                w.apply_frame(0);
            }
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
    }
}

// ---------------------------------------------------------------------------
// macOS
// ---------------------------------------------------------------------------
#[cfg(target_os = "macos")]
mod imp {
    use super::{HUD_FRAME_COUNT, HUD_OFFSET_X, HUD_OFFSET_Y, HUD_SIZE_PT};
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

    pub(super) const FRAME_PNGS: [&[u8]; HUD_FRAME_COUNT] = [
        include_bytes!("assets/hud-frames/f00.png"),
        include_bytes!("assets/hud-frames/f01.png"),
        include_bytes!("assets/hud-frames/f02.png"),
        include_bytes!("assets/hud-frames/f03.png"),
        include_bytes!("assets/hud-frames/f04.png"),
        include_bytes!("assets/hud-frames/f05.png"),
        include_bytes!("assets/hud-frames/f06.png"),
        include_bytes!("assets/hud-frames/f07.png"),
        include_bytes!("assets/hud-frames/f08.png"),
        include_bytes!("assets/hud-frames/f09.png"),
        include_bytes!("assets/hud-frames/f10.png"),
        include_bytes!("assets/hud-frames/f11.png"),
        include_bytes!("assets/hud-frames/f12.png"),
        include_bytes!("assets/hud-frames/f13.png"),
        include_bytes!("assets/hud-frames/f14.png"),
        include_bytes!("assets/hud-frames/f15.png"),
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

    pub struct HudWindow {
        ns_window: Id,
        image_view: Id,
        images: Vec<Id>,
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
        pub fn apply_frame(&self, frame_idx: usize) {
            let idx = frame_idx.min(self.images.len().saturating_sub(1));
            if let Some(&img) = self.images.get(idx) {
                unsafe { msg_void_1_id(self.image_view, sel(c"setImage:"), img) };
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
}

// ---------------------------------------------------------------------------
// Windows
// ---------------------------------------------------------------------------
#[cfg(windows)]
mod imp {
    use super::{HUD_FRAME_COUNT, HUD_OFFSET_X, HUD_OFFSET_Y, HUD_SIZE_PX};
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

    pub(super) const FRAME_STRIDE: usize = (HUD_SIZE_PX as usize) * (HUD_SIZE_PX as usize) * 4;
    pub(super) const ALL_FRAMES: &[u8] = include_bytes!("assets/hud-frames-80.bgra");

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    pub struct HudWindow {
        hwnd: HWND,
        mem_dc: HDC,
        hbitmap: HBITMAP,
        prev_obj: HGDIOBJ,
        bits: *mut c_void,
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

        pub fn apply_frame(&self, frame_idx: usize) {
            self.push_frame_to_os(frame_idx);
        }

        pub fn show_centered(&self) {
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

        pub fn hide(&self) {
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn hud_visibility_only_during_active_recording() {
        assert!(should_show_hud(true, true, false));
        assert!(!should_show_hud(true, true, true), "во время финального распознавания иконка уже не показывается");
        assert!(!should_show_hud(true, false, false), "после остановки иконка скрыта");
        assert!(!should_show_hud(false, true, false), "галочка отключения выключает индикатор даже при записи");
    }

    #[test]
    fn speech_animation_stops_after_hold_window() {
        let now = Instant::now();
        let hold = Duration::from_millis(SPEECH_HOLD_MS);
        assert!(is_speech_active(now, now, hold), "только что распознано слово — анимация идёт");
        assert!(is_speech_active(now, now + Duration::from_millis(SPEECH_HOLD_MS), hold));
        assert!(
            !is_speech_active(now, now + Duration::from_millis(SPEECH_HOLD_MS + 1), hold),
            "после окна удержания — тишина, анимация стоит"
        );
    }

    #[test]
    fn frame_state_static_in_silence_and_cycles_in_speech() {
        assert_eq!(next_frame(9, false, true), 0, "при остановке анимации сразу возвращаемся на статичный кадр 0");
        assert_eq!(next_frame(9, false, false), 0);
        assert_eq!(next_frame(5, true, false), 5, "между тиками таймера кадр не меняется");
        assert_eq!(next_frame(5, true, true), 6, "по таймеру кадр двигается вперёд");
        assert_eq!(next_frame(HUD_FRAME_COUNT - 1, true, true), 0, "после последнего кадра цикл идёт с начала");
    }

    #[test]
    fn embedded_frames_buffers_have_full_length() {
        #[cfg(target_os = "macos")]
        {
            assert_eq!(imp::FRAME_PNGS.len(), HUD_FRAME_COUNT);
            for p in imp::FRAME_PNGS {
                assert!(!p.is_empty());
            }
        }
        #[cfg(windows)]
        {
            assert_eq!(imp::ALL_FRAMES.len(), HUD_FRAME_COUNT * imp::FRAME_STRIDE);
        }
    }
}
