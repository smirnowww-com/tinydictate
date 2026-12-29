use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Ошибка или отмена вставки. Различаем «вставка точно не отправлена» и «команда вставки
/// уже отправлена, но старый буфер обмена восстановить не удалось».
#[derive(Debug, Clone, PartialEq)]
pub enum PasteError {
    /// Клавиша вставки (V) точно не была отправлена.
    NotSent(String),
    /// Сочетание вставки было отправлено (либо исход нажатия V неизвестен), но снимок буфера восстановить не удалось.
    SentBufferNotRestored(String),
}

impl PasteError {
    pub fn not_sent(msg: impl Into<String>) -> Self {
        Self::NotSent(msg.into())
    }

    /// Сообщение для пользователя в UI. Никогда не предлагает считать буфер «уже скопированным» —
    /// при отмене предлагает явную кнопку «Копировать результат», при сбое восстановления после отправки
    /// предупреждает, чтобы не вставлять текст повторно, не проверив буфер.
    pub fn user_message(&self, is_auto: bool) -> String {
        let prefix = if is_auto { "Авто-вставка отменена" } else { "Вставка не выполнена" };
        match self {
            PasteError::NotSent(msg) => format!(
                "{prefix}: {msg}. Текст остался в «Последнем результате» — нажмите «Копировать результат» для ручной вставки."
            ),
            PasteError::SentBufferNotRestored(msg) => format!(
                "Команда вставки уже отправлена, но прежний буфер обмена восстановить не удалось: {msg}. Не вставляйте текст повторно, не проверив буфер обмена — там может остаться распознанный текст или часть старого снимка. Распознанный текст сохранён в «Последнем результате»."
            ),
        }
    }
}

impl fmt::Display for PasteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PasteError::NotSent(m) | PasteError::SentBufferNotRestored(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for PasteError {}

/// Сериализует целиком всю операцию «снимок буфера → подмена → эмуляция → восстановление»,
/// чтобы две быстрые вставки подряд не перезаписывали буфер друг у друга.
static PASTE_MUTEX: Mutex<()> = Mutex::new(());

fn with_paste_lock<F: FnOnce() -> Result<(), PasteError>>(f: F) -> Result<(), PasteError> {
    let _guard = PASTE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Идентификатор поля, которое было в фокусе в момент остановки диктовки.
/// На macOS — PID приложения + AXUIElement фокусного элемента и его окна;
/// на Windows — PID + HWND активного окна, а фокусный HWND и runtime ID UIA — мягкие дополнения.
#[derive(Clone)]
pub struct FocusTarget(Arc<platform::FocusTargetInner>);

impl fmt::Debug for FocusTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FocusTarget").field(&self.0.debug_desc()).finish()
    }
}

/// Снимает текущую цель фокуса. Возвращает None, если цель определить нельзя
/// (на macOS нет права Accessibility или неизвестен AX-элемент; на обеих ОС фокус в самой TinyDictate
/// или нет активного окна другого приложения).
pub fn capture_focus_target() -> Option<FocusTarget> {
    platform::capture_focus_target().map(|inner| FocusTarget(Arc::new(inner)))
}

/// Проверяет, что цель всё ещё та же самая. Если текущую цель невозможно надёжно определить —
/// возвращает false (в этом случае автовставка должна быть отменена).
pub fn focus_target_is_current(target: &FocusTarget) -> bool {
    platform::target_is_current(&target.0)
}

pub fn has_accessibility_permission(open_prompt: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        let settings = Settings {
            open_prompt_to_get_permissions: open_prompt,
            ..Default::default()
        };
        Enigo::new(&settings).is_ok()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = open_prompt;
        true
    }
}

pub fn open_accessibility_settings() {
    #[cfg(target_os = "macos")]
    {
        let ok = std::process::Command::new("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            let _ = std::process::Command::new("open")
                .args(["-b", "com.apple.systempreferences"])
                .spawn();
        }
    }
}

/// Показывает сам .app-бандл в Finder — удобно перетащить его в список разрешений.
pub fn reveal_app_in_finder() {
    #[cfg(target_os = "macos")]
    {
        if let Ok(exe) = std::env::current_exe() {
            let mut p = exe.as_path();
            let mut found_app = None;
            loop {
                if p.extension().is_some_and(|ext| ext == "app") {
                    found_app = Some(p.to_path_buf());
                    break;
                }
                match p.parent() {
                    Some(parent) => p = parent,
                    None => break,
                }
            }
            let mut cmd = std::process::Command::new("open");
            cmd.arg("-R");
            cmd.arg(found_app.unwrap_or_else(|| exe.clone()));
            let _ = cmd.spawn();
        }
    }
}

/// Эмулирует Cmd+V (macOS) или Ctrl+V (Windows).
/// `verify_target` вызывается дважды: до нажатия модификатора и уже после нажатия модификатора
/// вплотную перед клавишей V. Если проверка не прошла — модификатор отпускается, V НЕ отправляется.
fn send_paste_shortcut(verify_target: &dyn Fn() -> bool) -> Result<(), PasteError> {
    let settings = Settings {
        open_prompt_to_get_permissions: false,
        ..Default::default()
    };
    let mut enigo = Enigo::new(&settings).map_err(|e| {
        PasteError::not_sent(format!(
            "нет права на эмуляцию клавиатуры (на macOS включите разрешение на управление): {e}"
        ))
    })?;

    #[cfg(target_os = "macos")]
    let modifier = Key::Meta;
    #[cfg(not(target_os = "macos"))]
    let modifier = Key::Control;

    if !verify_target() {
        return Err(PasteError::not_sent(
            "целевое поле или буфер обмена изменились до отправки сочетания вставки",
        ));
    }

    let res = (|| -> Result<(), PasteError> {
        enigo
            .key(modifier, Direction::Press)
            .map_err(|e| PasteError::not_sent(format!("не удалось нажать модификатор: {e}")))?;
        std::thread::sleep(Duration::from_millis(35));

        if !verify_target() {
            let _ = enigo.key(modifier, Direction::Release);
            return Err(PasteError::not_sent(
                "поле или буфер обмена изменились непосредственно перед вставкой — клавиша V не отправлена",
            ));
        }

        #[cfg(target_os = "macos")]
        {
            // kVK_ANSI_V (9) — физическая клавиша V, работает и при русской раскладке.
            enigo
                .raw(9, Direction::Click)
                .map_err(|e| PasteError::not_sent(format!("не удалось нажать клавишу V: {e}")))?;
        }
        #[cfg(windows)]
        {
            // Key::V -> VK_V -> системный скан-код V. Не использовать enigo.raw(0x56):
            // на Windows raw() принимает скан-код (0x2F), а не виртуальный код 0x56!
            enigo
                .key(Key::V, Direction::Click)
                .map_err(|e| PasteError::not_sent(format!("не удалось нажать клавишу V: {e}")))?;
        }
        std::thread::sleep(Duration::from_millis(35));
        enigo
            .key(modifier, Direction::Release)
            .map_err(|e| PasteError::not_sent(format!("не удалось отпустить модификатор: {e}")))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = enigo.key(modifier, Direction::Release);
    }
    res
}

/// Как завершилась ошибка записи временного текста в буфер.
#[derive(Debug, Clone, Copy, PartialEq)]
enum WriteFailKind {
    /// Буфер нами вообще не очищался (снимок неактуален, ошибка подготовки/открытия/очистки).
    Untouched,
    /// Другой клиент изменил буфер, поэтому старый снимок восстанавливать нельзя.
    Superseded,
    /// Буфер начали перезаписывать, но снимок успешно восстановили в той же операции.
    Restored,
    /// Буфер начали перезаписывать и снимок восстановить НЕ удалось.
    RestoreFailed,
}

#[derive(Debug)]
struct WriteTextError {
    kind: WriteFailKind,
    message: String,
}

impl WriteTextError {
    fn new(kind: WriteFailKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

/// Подтверждение записи нашего временного текста в буфер обмена.
/// macOS владеет буфером по `seq` (`changeCount`); на Windows важна уникальная метка операции `tag`,
/// записанная в отдельном зарегистрированном формате вместе с текстом: она переживает системный
/// синтез CF_TEXT/CF_OEMTEXT/CF_LOCALE, но исчезает при любой новой копии пользователя.
#[derive(Debug, Clone)]
struct WriteReceipt {
    // На macOS владение проверяется по `seq`, на Windows — по тексту и метке `tag`.
    #[cfg_attr(windows, allow(dead_code))]
    seq: u64,
    // Метка в собственном формате Windows читается только на Windows; на macOS владение по `seq`.
    #[cfg_attr(not(windows), allow(dead_code))]
    tag: String,
}

type EmulateFn<'a> = &'a mut dyn FnMut(&dyn Fn() -> bool) -> Result<(), PasteError>;

struct PasteHooks<'a> {
    /// Полный снимок текущего буфера со счётчиком `seq` исходного буфера (или ошибка без записи).
    snapshot: &'a dyn Fn() -> Result<platform::ClipboardSnapshot, PasteError>,
    /// Записывает наш текст, только если снимок актуален (`snap.seq`), и возвращает `WriteReceipt`
    /// (`seq` и уникальная метка операции `tag` для Windows). При сбое после очистки сам пытается восстановить снимок.
    write_text: &'a dyn Fn(&str, &platform::ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError>,
    /// Восстанавливает снимок, только если буфер всё ещё принадлежит этой операции по `receipt`.
    /// Ok(true) — восстановили, Ok(false) — буфер уже изменился пользователем (не трогали), Err — сбой.
    restore: &'a dyn Fn(&platform::ClipboardSnapshot, &WriteReceipt) -> Result<bool, PasteError>,
    /// Проверяет, что в буфере всё ещё наш текст `our_text` и наша запись `receipt`, и возвращает
    /// `Some(seq)` — системный счётчик буфера, снятый **внутри той же сессии проверки** (macOS — `changeCount`,
    /// Windows — `GetClipboardSequenceNumber` внутри `OpenClipboard`); иначе `None`.
    /// macOS дополнительно требует `changeCount == receipt.seq`; Windows — совпадение текста и метки, а не счётчика записи.
    is_ours: &'a dyn Fn(&WriteReceipt, &str) -> Option<u64>,
    /// Мгновенное чтение текущего счётчика буфера БЕЗ `OpenClipboard` (для проверки после запроса фокуса перед V).
    buffer_seq_now: &'a dyn Fn() -> Option<u64>,
    emulate: EmulateFn<'a>,
    sleep: &'a dyn Fn(Duration),
}

fn restore_reporting_error(
    hooks: &PasteHooks<'_>,
    snapshot: &platform::ClipboardSnapshot,
    receipt: &WriteReceipt,
) -> Result<(), String> {
    match (hooks.restore)(snapshot, receipt) {
        Ok(true) => Ok(()),
        Ok(false) => Ok(()), // Буфер изменил пользователь — оставляем его данные в покое.
        Err(e) => Err(e.to_string()),
    }
}

fn paste_text_inner(
    text: &str,
    target_ok: Option<&dyn Fn() -> bool>,
    hooks: &mut PasteHooks<'_>,
) -> Result<(), PasteError> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let is_target_ok = || target_ok.map(|f| f()).unwrap_or(true);

    if !is_target_ok() {
        return Err(PasteError::not_sent(
            "целевое поле сменилось или его нельзя надёжно определить — буфер обмена не менялся",
        ));
    }

    let snapshot = (hooks.snapshot)().map_err(|e| PasteError::not_sent(e.to_string()))?;

    let receipt = match (hooks.write_text)(text, &snapshot) {
        Ok(r) => r,
        Err(e) => {
            let detail = match e.kind {
                WriteFailKind::Untouched | WriteFailKind::Superseded => e.message,
                WriteFailKind::Restored => format!("{} (прежний буфер восстановлен)", e.message),
                WriteFailKind::RestoreFailed => format!(
                    "{}. Буфер НЕ удалось восстановить — проверьте его вручную перед использованием",
                    e.message
                ),
            };
            return Err(PasteError::not_sent(detail));
        }
    };

    // Защита в обе стороны (закрывает и ожидание OpenClipboard, и медленный запрос UIA/AX):
    // 1) Внутри одной сессии проверяем наш текст/метку и снимаем текущий счётчик `sampled_seq`
    //    (сравниваем с НЕДАВНИМ счётчиком, а не с моментом записи — поздний синтез форматов уже учтён).
    // 2) Проверяем целевое поле/окно (фокус проверяется после ожидания буфера).
    // 3) Прямо перед клавишей V сверяем, что счётчик буфера не ушёл от `sampled_seq` за время проверки фокуса.
    //    Если за время UIA/AX-запроса пользователь скопировал новый текст — V не отправляется.
    let can_send_paste = || {
        let Some(sampled_seq) = (hooks.is_ours)(&receipt, text) else {
            return false;
        };
        is_target_ok() && (hooks.buffer_seq_now)() == Some(sampled_seq)
    };

    (hooks.sleep)(Duration::from_millis(60));

    if !can_send_paste() {
        // restore сам сверит счётчик: чужие данные пользователя не затрутся.
        let restore_note = match restore_reporting_error(hooks, &snapshot, &receipt) {
            Ok(()) => String::new(),
            Err(re) => format!(" Кроме того, восстановить снимок не удалось: {re}."),
        };
        return Err(PasteError::not_sent(format!(
            "целевое поле или содержимое буфера обмена изменилось во время подготовки — клавиша вставки не нажималась, новое содержимое буфера сохранено{restore_note}"
        )));
    }

    let key_result = (hooks.emulate)(&can_send_paste);

    // Даём целевому приложению прочитать наш текст (при успехе, отмене и ошибке эмуляции).
    (hooks.sleep)(Duration::from_millis(400));
    let restore_result = restore_reporting_error(hooks, &snapshot, &receipt);

    match (key_result, restore_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(re)) => Err(PasteError::SentBufferNotRestored(re)),
        (Err(key_err), Ok(())) => Err(key_err),
        (Err(key_err), Err(re)) => {
            // Если эмулятор явно подтвердил, что клавиша V не отправлялась (NotSent), сохраняем это.
            if matches!(key_err, PasteError::NotSent(_)) {
                Err(PasteError::not_sent(format!("{key_err}. Прежний буфер восстановить не удалось: {re}")))
            } else {
                Err(PasteError::SentBufferNotRestored(re))
            }
        }
    }
}

/// Подменяет буфер обмена текстом, эмулирует Cmd+V / Ctrl+V и восстанавливает полный снимок буфера.
///
/// - `target = Some(...)`: вставка отменяется, если привязанное поле сменилось или его нельзя надёжно определить.
/// - `target = None`: только для ручной кнопки «Вставить в поле (через 3 с)», где пользователь сам выбирает поле.
/// - Владение буфером проверяется до отправки V и перед восстановлением: на macOS по счётчику изменений,
///   на Windows по совпадению текста `CF_UNICODETEXT` И уникальной метки операции в собственном формате
///   (атомарно внутри одной открытой сессии `OpenClipboard` при восстановлении).
/// - На macOS проверки `changeCount` не являются атомарными с последующей записью (возможно малое окно гонки),
///   поэтому это защита от типичных переключений/копирований, а не транзакционная блокировка системного буфера.
/// - Вся операция сериализована через `PASTE_MUTEX`.
pub fn paste_text_into_active_field(text: &str, target: Option<&FocusTarget>) -> Result<(), PasteError> {
    with_paste_lock(|| {
        let target_check: Option<Box<dyn Fn() -> bool + '_>> =
            target.map(|t| Box::new(move || focus_target_is_current(t)) as Box<dyn Fn() -> bool + '_>);
        let mut emulate = |verify: &dyn Fn() -> bool| send_paste_shortcut(verify);

        #[cfg(target_os = "macos")]
        let is_ours = |r: &WriteReceipt, _text: &str| {
            let c = platform::clipboard_change_counter();
            if c == Some(r.seq) { c } else { None }
        };
        #[cfg(windows)]
        let is_ours = |r: &WriteReceipt, our_text: &str| {
            platform::our_entry_and_recent_seq(our_text, &r.tag)
        };
        let buffer_seq_now = || platform::clipboard_change_counter();

        #[cfg(target_os = "macos")]
        let restore = |snap: &platform::ClipboardSnapshot, r: &WriteReceipt| {
            platform::restore_clipboard(snap, r.seq)
        };
        #[cfg(windows)]
        let restore = |snap: &platform::ClipboardSnapshot, r: &WriteReceipt| {
            platform::restore_clipboard_if_ours(snap, text, &r.tag)
        };

        let mut hooks = PasteHooks {
            snapshot: &platform::snapshot_clipboard,
            write_text: &platform::write_clipboard_text,
            restore: &restore,
            is_ours: &is_ours,
            buffer_seq_now: &buffer_seq_now,
            emulate: &mut emulate,
            sleep: &std::thread::sleep,
        };
        paste_text_inner(text, target_check.as_deref(), &mut hooks)
    })
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut cb = Clipboard::new().map_err(|e| format!("Буфер обмена: {e}"))?;
    cb.set_text(text.to_owned()).map_err(|e| format!("Буфер обмена: {e}"))?;
    Ok(())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::{PasteError, WriteFailKind, WriteReceipt, WriteTextError};
    use std::ffi::{CStr, c_char, c_void};

    type Obj = *mut c_void;
    type Sel = *const c_void;
    type CFRef = *mut c_void;

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const AX_SUCCESS: i32 = 0;

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}
    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> u8;
        fn AXUIElementCreateSystemWide() -> CFRef;
        fn AXUIElementCreateApplication(pid: i32) -> CFRef;
        fn AXUIElementCopyAttributeValue(el: CFRef, attr: CFRef, out: *mut CFRef) -> i32;
        fn AXUIElementGetPid(el: CFRef, pid: *mut i32) -> i32;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRetain(ptr: CFRef) -> CFRef;
        fn CFRelease(ptr: CFRef);
        fn CFEqual(a: CFRef, b: CFRef) -> u8;
        fn CFStringCreateWithBytes(
            alloc: CFRef,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> CFRef;
    }
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Obj;
        fn sel_registerName(name: *const c_char) -> *const c_void;
        fn objc_msgSend();
    }

    fn sel(name: &CStr) -> Sel {
        unsafe { sel_registerName(name.as_ptr()) }
    }

    unsafe fn msg_id_0(obj: Obj, s: Sel) -> Obj {
        let f: unsafe extern "C" fn(Obj, Sel) -> Obj =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }
    unsafe fn msg_usize_0(obj: Obj, s: Sel) -> usize {
        let f: unsafe extern "C" fn(Obj, Sel) -> usize =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }
    unsafe fn msg_isize_0(obj: Obj, s: Sel) -> isize {
        let f: unsafe extern "C" fn(Obj, Sel) -> isize =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }
    unsafe fn msg_i32_0(obj: Obj, s: Sel) -> i32 {
        let f: unsafe extern "C" fn(Obj, Sel) -> i32 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }
    unsafe fn msg_id_1(obj: Obj, s: Sel, a: Obj) -> Obj {
        let f: unsafe extern "C" fn(Obj, Sel, Obj) -> Obj =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) }
    }
    unsafe fn msg_bool_2(obj: Obj, s: Sel, a: Obj, b: Obj) -> u8 {
        let f: unsafe extern "C" fn(Obj, Sel, Obj, Obj) -> u8 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a, b) }
    }
    unsafe fn msg_bool_1(obj: Obj, s: Sel, a: Obj) -> bool {
        let f: unsafe extern "C" fn(Obj, Sel, Obj) -> u8 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) != 0 }
    }
    unsafe fn msg_usize_1(obj: Obj, s: Sel, a: usize) -> Obj {
        let f: unsafe extern "C" fn(Obj, Sel, usize) -> Obj =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) }
    }
    unsafe fn msg_void_0(obj: Obj, s: Sel) {
        let f: unsafe extern "C" fn(Obj, Sel) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }
    unsafe fn msg_void_1(obj: Obj, s: Sel, a: Obj) {
        let f: unsafe extern "C" fn(Obj, Sel, Obj) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) }
    }

    fn class(name: &CStr) -> Obj {
        unsafe { objc_getClass(name.as_ptr()) }
    }

    /// Удерживаемая ссылка на CF/ObjC объект с корректным освобождением в Drop.
    pub struct RetainedCf(CFRef);

    impl RetainedCf {
        pub fn retain(ptr: CFRef) -> Option<Self> {
            if ptr.is_null() {
                None
            } else {
                unsafe { CFRetain(ptr) };
                Some(Self(ptr))
            }
        }

        pub fn from_new(ptr: CFRef) -> Option<Self> {
            if ptr.is_null() { None } else { Some(Self(ptr)) }
        }

        pub fn ptr(&self) -> CFRef {
            self.0
        }

        pub fn utf8(s: &str) -> Result<Self, PasteError> {
            let ptr = unsafe {
                CFStringCreateWithBytes(
                    std::ptr::null_mut(),
                    s.as_ptr(),
                    s.len() as isize,
                    K_CF_STRING_ENCODING_UTF8,
                    0,
                )
            };
            Self::from_new(ptr).ok_or_else(|| PasteError::not_sent("Не удалось создать CFString"))
        }

        pub fn eq(&self, other: &Self) -> bool {
            unsafe { CFEqual(self.0, other.0) != 0 }
        }
    }

    impl Drop for RetainedCf {
        fn drop(&mut self) {
            unsafe { CFRelease(self.0) };
        }
    }

    // CF/AX-объекты неизменяемы (AXUIElementRef потокобезопасен).
    unsafe impl Send for RetainedCf {}
    unsafe impl Sync for RetainedCf {}

    pub enum SavedRep {
        /// Сырые NSData из dataForType: — восстанавливаются через setData:forType: без перекодирования.
        Data,
        /// Не-NSData property list (например, список файлов) — через setPropertyList:forType:.
        Plist,
        /// Строка из stringForType: — через setString:forType:.
        Text,
    }

    pub struct ClipboardSnapshot {
        pub seq: u64,
        pub items: Vec<Vec<(RetainedCf, RetainedCf, SavedRep)>>,
    }

    pub struct FocusTargetInner {
        pub pid: i32,
        pub window: Option<RetainedCf>,
        pub element: RetainedCf,
    }

    impl FocusTargetInner {
        pub fn debug_desc(&self) -> String {
            format!("macOS pid={} window={} element={}", self.pid, self.window.is_some(), self.element.0 as usize)
        }
    }

    fn general_pasteboard() -> Result<Obj, PasteError> {
        unsafe {
            let cls = class(c"NSPasteboard");
            if cls.is_null() {
                return Err(PasteError::not_sent("NSPasteboard недоступен"));
            }
            let pb = msg_id_0(cls, sel(c"generalPasteboard"));
            if pb.is_null() {
                Err(PasteError::not_sent("Не удалось получить общий буфер обмена"))
            } else {
                Ok(pb)
            }
        }
    }

    fn change_count_on(pb: Obj) -> Option<u64> {
        if pb.is_null() {
            None
        } else {
            Some(unsafe { msg_isize_0(pb, sel(c"changeCount")) as u64 })
        }
    }

    fn frontmost_pid() -> Option<i32> {
        unsafe {
            let cls = class(c"NSWorkspace");
            if cls.is_null() {
                return None;
            }
            let ws = msg_id_0(cls, sel(c"sharedWorkspace"));
            if ws.is_null() {
                return None;
            }
            let app = msg_id_0(ws, sel(c"frontmostApplication"));
            if app.is_null() {
                return None;
            }
            let pid = msg_i32_0(app, sel(c"processIdentifier"));
            if pid > 0 { Some(pid) } else { None }
        }
    }

    fn copy_ax_attr(el: CFRef, attr: CFRef) -> Option<RetainedCf> {
        if el.is_null() || attr.is_null() {
            return None;
        }
        let mut out: CFRef = std::ptr::null_mut();
        let err = unsafe { AXUIElementCopyAttributeValue(el, attr, &mut out) };
        if err != AX_SUCCESS || out.is_null() {
            None
        } else {
            // AXUIElementCopyAttributeValue возвращает уже удерживаемую (+1) ссылку (Copy rule).
            RetainedCf::from_new(out)
        }
    }

    fn capture_mac_focus() -> Option<FocusTargetInner> {
        unsafe {
            if AXIsProcessTrusted() == 0 {
                return None;
            }
            let pid = frontmost_pid()?;
            if pid == std::process::id() as i32 {
                // Фокус внутри самой TinyDictate — не вставляем в собственное окно.
                return None;
            }
            let attr_focused_ui = RetainedCf::utf8("AXFocusedUIElement").ok()?;
            let attr_window = RetainedCf::utf8("AXWindow").ok()?;
            let attr_focused_win = RetainedCf::utf8("AXFocusedWindow").ok()?;

            let app_el = RetainedCf::from_new(AXUIElementCreateApplication(pid))?;
            let element = copy_ax_attr(app_el.ptr(), attr_focused_ui.ptr())
                .or_else(|| {
                    // Запасной путь: некоторые приложения отдают фокус только через systemwide.
                    let syswide = RetainedCf::from_new(AXUIElementCreateSystemWide())?;
                    copy_ax_attr(syswide.ptr(), attr_focused_ui.ptr())
                })?;

            let mut el_pid: i32 = 0;
            if AXUIElementGetPid(element.ptr(), &mut el_pid) != AX_SUCCESS || el_pid != pid {
                return None;
            }

            let window = copy_ax_attr(element.ptr(), attr_window.ptr()).or_else(|| {
                let app_el = RetainedCf::from_new(AXUIElementCreateApplication(pid))?;
                copy_ax_attr(app_el.ptr(), attr_focused_win.ptr())
            });

            Some(FocusTargetInner { pid, window, element })
        }
    }

    pub fn capture_focus_target() -> Option<FocusTargetInner> {
        capture_mac_focus()
    }

    pub fn target_is_current(saved: &FocusTargetInner) -> bool {
        let Some(now) = capture_mac_focus() else {
            return false; // Не можем надёжно определить текущую цель — отменяем вставку.
        };
        if now.pid != saved.pid || !now.element.eq(&saved.element) {
            return false;
        }
        match (&now.window, &saved.window) {
            (Some(a), Some(b)) => a.eq(b),
            (None, None) => true,
            _ => false,
        }
    }

    fn snapshot_on(pb: Obj) -> Result<ClipboardSnapshot, PasteError> {
        unsafe {
            let seq_before = change_count_on(pb)
                .ok_or_else(|| PasteError::not_sent("Счётчик буфера обмена недоступен"))?;

            let items_arr = msg_id_0(pb, sel(c"pasteboardItems"));
            let count = if items_arr.is_null() { 0 } else { msg_usize_0(items_arr, sel(c"count")) };
            let mut items = Vec::with_capacity(count);

            for i in 0..count {
                let item = msg_usize_1(items_arr, sel(c"objectAtIndex:"), i);
                if item.is_null() {
                    return Err(PasteError::not_sent("Не удалось прочитать элемент буфера обмена — буфер не изменён."));
                }
                let types_arr = msg_id_0(item, sel(c"types"));
                let ntypes = if types_arr.is_null() { 0 } else { msg_usize_0(types_arr, sel(c"count")) };
                let mut pairs = Vec::with_capacity(ntypes);
                for t in 0..ntypes {
                    let uti = msg_usize_1(types_arr, sel(c"objectAtIndex:"), t);
                    if uti.is_null() {
                        return Err(PasteError::not_sent("Тип данных в буфере недоступен — буфер не изменён."));
                    }
                    let data_obj = msg_id_1(item, sel(c"dataForType:"), uti);
                    let (raw_obj, rep) = if !data_obj.is_null() {
                        (data_obj, SavedRep::Data)
                    } else {
                        let plist = msg_id_1(item, sel(c"propertyListForType:"), uti);
                        if !plist.is_null() {
                            (plist, SavedRep::Plist)
                        } else {
                            let s = msg_id_1(item, sel(c"stringForType:"), uti);
                            (s, SavedRep::Text)
                        }
                    };
                    let uti_rc = RetainedCf::retain(uti);
                    let val_rc = RetainedCf::retain(raw_obj);
                    match (uti_rc, val_rc) {
                        (Some(u), Some(v)) => pairs.push((u, v, rep)),
                        _ => {
                            return Err(PasteError::not_sent(
                                "Один из форматов буфера нельзя сохранить полностью — буфер не тронут.",
                            ));
                        }
                    }
                }
                items.push(pairs);
            }

            let seq_after = change_count_on(pb)
                .ok_or_else(|| PasteError::not_sent("Счётчик буфера недоступен — буфер не тронут"))?;
            if seq_before != seq_after {
                return Err(PasteError::not_sent("Буфер обмена изменился во время чтения снимка — попробуйте ещё раз."));
            }

            Ok(ClipboardSnapshot { seq: seq_before, items })
        }
    }

    fn write_on(pb: Obj, text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
        unsafe {
            // Подготавливаем CFString до очистки буфера, чтобы сбой подготовки не стёр данные.
            let uti = match RetainedCf::utf8("public.utf8-plain-text") {
                Ok(u) => u,
                Err(e) => return Err(WriteTextError::new(WriteFailKind::Untouched, e.to_string())),
            };
            let s = match RetainedCf::utf8(text) {
                Ok(u) => u,
                Err(e) => return Err(WriteTextError::new(WriteFailKind::Untouched, e.to_string())),
            };

            // Проверяем актуальность исходного снимка максимально близко к записи.
            if change_count_on(pb) != Some(snap.seq) {
                return Err(WriteTextError::new(
                    WriteFailKind::Untouched,
                    "буфер обмена изменился между снимком и подменой — подмена не выполнена, чужие данные сохранены",
                ));
            }

            // clearContents возвращает счётчик именно нашего захвата буфера.
            let our_seq = msg_isize_0(pb, sel(c"clearContents")) as u64;
            if our_seq == snap.seq {
                return Err(WriteTextError::new(
                    WriteFailKind::RestoreFailed,
                    "не удалось подтвердить захват буфера обмена после очистки",
                ));
            }
            let written = change_count_on(pb) == Some(our_seq)
                && msg_bool_2(pb, sel(c"setString:forType:"), s.ptr(), uti.ptr()) != 0;
            finish_write_on(pb, snap, our_seq, written).map(|seq| WriteReceipt { seq, tag: String::new() })
        }
    }

    fn finish_write_on(
        pb: Obj,
        snap: &ClipboardSnapshot,
        our_seq: u64,
        written: bool,
    ) -> Result<u64, WriteTextError> {
        let superseded = || {
            WriteTextError::new(
                WriteFailKind::Superseded,
                "содержимое буфера обмена изменилось во время записи — прежний снимок не восстановлен",
            )
        };
        if change_count_on(pb) != Some(our_seq) {
            return Err(superseded());
        }
        if written {
            return Ok(our_seq);
        }

        match restore_on(pb, snap, our_seq) {
            Ok(true) => Err(WriteTextError::new(
                WriteFailKind::Restored,
                "не удалось записать временный текст в буфер обмена",
            )),
            Ok(false) => Err(superseded()),
            Err(error) => Err(WriteTextError::new(
                WriteFailKind::RestoreFailed,
                format!("не удалось записать временный текст в буфер обмена ({error})"),
            )),
        }
    }

    /// Собирает массив NSPasteboardItem ДО очистки буфера. Если сборка невозможна — буфер не трогаем.
    unsafe fn build_items_array(snap: &ClipboardSnapshot) -> Result<(Obj, Vec<Obj>), PasteError> {
        unsafe {
            let arr_cls = class(c"NSMutableArray");
            let item_cls = class(c"NSPasteboardItem");
            let arr = msg_id_0(msg_id_0(arr_cls, sel(c"alloc")), sel(c"init"));
            if arr.is_null() {
                return Err(PasteError::not_sent("Не удалось подготовить массив восстановления буфера"));
            }
            let mut created: Vec<Obj> = Vec::with_capacity(snap.items.len());
            for item_data in &snap.items {
                let item = msg_id_0(msg_id_0(item_cls, sel(c"alloc")), sel(c"init"));
                if item.is_null() {
                    break;
                }
                let mut item_ok = true;
                for (uti, val, rep) in item_data {
                    let ok = match rep {
                        SavedRep::Data => msg_bool_2(item, sel(c"setData:forType:"), val.ptr(), uti.ptr()),
                        SavedRep::Plist => {
                            msg_bool_2(item, sel(c"setPropertyList:forType:"), val.ptr(), uti.ptr())
                        }
                        SavedRep::Text => msg_bool_2(item, sel(c"setString:forType:"), val.ptr(), uti.ptr()),
                    };
                    if ok == 0 {
                        item_ok = false;
                        break;
                    }
                }
                if item_ok {
                    msg_void_1(arr, sel(c"addObject:"), item);
                    created.push(item);
                } else {
                    msg_void_0(item, sel(c"release"));
                    break;
                }
            }
            let complete = created.len() == snap.items.len();
            if !complete {
                for item in created {
                    msg_void_0(item, sel(c"release"));
                }
                msg_void_0(arr, sel(c"release"));
                return Err(PasteError::not_sent("Часть форматов буфера не удалось подготовить к восстановлению"));
            }
            Ok((arr, created))
        }
    }

    fn restore_on(pb: Obj, snap: &ClipboardSnapshot, expected_seq: u64) -> Result<bool, PasteError> {
        unsafe {
            if change_count_on(pb) != Some(expected_seq) {
                return Ok(false); // Буфер уже не принадлежит нашей операции — не трогаем.
            }
            // Собираем объекты заранее (до clearContents), затем проверяем счётчик ещё раз вплотную к очистке.
            if !snap.items.is_empty() {
                let (arr, created) = build_items_array(snap)?;
                if change_count_on(pb) != Some(expected_seq) {
                    for item in created {
                        msg_void_0(item, sel(c"release"));
                    }
                    msg_void_0(arr, sel(c"release"));
                    return Ok(false);
                }
                msg_isize_0(pb, sel(c"clearContents"));
                let write_ok = msg_bool_1(pb, sel(c"writeObjects:"), arr);
                for item in created {
                    msg_void_0(item, sel(c"release"));
                }
                msg_void_0(arr, sel(c"release"));
                if write_ok {
                    return Ok(change_count_on(pb).is_some());
                }
                return Err(PasteError::not_sent("writeObjects не смог записать снимок в буфер"));
            }
            // Пустой снимок — очищаем обратно до пустого состояния.
            msg_isize_0(pb, sel(c"clearContents"));
            Ok(change_count_on(pb).is_some())
        }
    }

    pub fn snapshot_clipboard() -> Result<ClipboardSnapshot, PasteError> {
        snapshot_on(general_pasteboard()?)
    }

    pub fn write_clipboard_text(text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
        let pb = general_pasteboard().map_err(|e| WriteTextError::new(WriteFailKind::Untouched, e.to_string()))?;
        write_on(pb, text, snap)
    }

    pub fn restore_clipboard(snap: &ClipboardSnapshot, expected_seq: u64) -> Result<bool, PasteError> {
        let pb = general_pasteboard().map_err(|e| PasteError::not_sent(e.to_string()))?;
        restore_on(pb, snap, expected_seq)
    }

    pub fn clipboard_change_counter() -> Option<u64> {
        general_pasteboard().ok().and_then(change_count_on)
    }

    #[cfg(test)]
    pub mod test_support {
        use super::*;
        use std::sync::OnceLock;
        unsafe extern "C" {
            fn CFDataGetLength(data: CFRef) -> isize;
            fn CFDataGetBytePtr(data: CFRef) -> *const u8;
            fn CFDataCreate(alloc: CFRef, bytes: *const u8, len: isize) -> CFRef;
        }

        fn create_cf_data(bytes: &[u8]) -> CFRef {
            unsafe { CFDataCreate(std::ptr::null_mut(), bytes.as_ptr(), bytes.len() as isize) }
        }

        /// Отдельный именованный pasteboard — тесты никогда не трогают общий буфер пользователя.
        pub fn test_pasteboard_ptr() -> usize {
            static PB: OnceLock<usize> = OnceLock::new();
            *PB.get_or_init(|| {
                let name = RetainedCf::utf8("com.tinydictate.autotests.pasteboard").unwrap();
                let obj = unsafe {
                    let cls = class(c"NSPasteboard");
                    msg_id_1(cls, sel(c"pasteboardWithName:"), name.ptr())
                };
                // Удерживаем ссылку навсегда для всех тестов процесса.
                RetainedCf::retain(obj).map(|rc| {
                    let raw = rc.ptr() as usize;
                    std::mem::forget(rc);
                    raw
                })
                .unwrap()
            })
        }

        pub fn snapshot_named() -> Result<ClipboardSnapshot, PasteError> {
            snapshot_on(test_pasteboard_ptr() as Obj)
        }

        pub fn write_text_named(text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
            write_on(test_pasteboard_ptr() as Obj, text, snap)
        }

        pub fn finish_write_named(
            snap: &ClipboardSnapshot,
            our_seq: u64,
            written: bool,
        ) -> Result<u64, WriteTextError> {
            finish_write_on(test_pasteboard_ptr() as Obj, snap, our_seq, written)
        }

        pub fn restore_named(snap: &ClipboardSnapshot, expected_seq: u64) -> Result<bool, PasteError> {
            restore_on(test_pasteboard_ptr() as Obj, snap, expected_seq)
        }

        pub fn counter_named() -> Option<u64> {
            change_count_on(test_pasteboard_ptr() as Obj)
        }

        pub fn clear_named() {
            unsafe {
                let pb = test_pasteboard_ptr() as Obj;
                msg_isize_0(pb, sel(c"clearContents"));
            }
        }

        pub fn write_user_text_named(text: &str) -> Result<(), PasteError> {
            // Безусловная запись «от имени пользователя» (как ручная копия): changeCount растёт естественно.
            unsafe {
                let pb = test_pasteboard_ptr() as Obj;
                msg_isize_0(pb, sel(c"clearContents"));
                let uti = RetainedCf::utf8("public.utf8-plain-text")?;
                let s = RetainedCf::utf8(text)?;
                if msg_bool_2(pb, sel(c"setString:forType:"), s.ptr(), uti.ptr()) == 0 {
                    return Err(PasteError::not_sent("setString failed in test"));
                }
                Ok(())
            }
        }

        pub fn utf8_for_test(s: &str) -> RetainedCf {
            RetainedCf::utf8(s).unwrap()
        }

        pub fn write_items_named(items: &[Vec<(String, Vec<u8>)>]) -> Result<(), PasteError> {
            unsafe {
                let pb = test_pasteboard_ptr() as Obj;
                msg_isize_0(pb, sel(c"clearContents"));
                if items.is_empty() {
                    return Ok(());
                }
                let arr = msg_id_0(msg_id_0(class(c"NSMutableArray"), sel(c"alloc")), sel(c"init"));
                if arr.is_null() {
                    return Err(PasteError::not_sent("NSMutableArray alloc failed"));
                }
                for row in items {
                    let item = msg_id_0(msg_id_0(class(c"NSPasteboardItem"), sel(c"alloc")), sel(c"init"));
                    for (uti_str, bytes) in row {
                        let uti = RetainedCf::utf8(uti_str)?;
                        let data = RetainedCf::from_new(create_cf_data(bytes))
                            .ok_or_else(|| PasteError::not_sent("CFDataCreate failed"))?;
                        let ok = msg_bool_2(item, sel(c"setData:forType:"), data.ptr(), uti.ptr());
                        if ok == 0 {
                            return Err(PasteError::not_sent(format!("setData failed for {uti_str}")));
                        }
                    }
                    msg_void_1(arr, sel(c"addObject:"), item);
                    msg_void_0(item, sel(c"release"));
                }
                let ok = msg_bool_1(pb, sel(c"writeObjects:"), arr);
                msg_void_0(arr, sel(c"release"));
                if ok { Ok(()) } else { Err(PasteError::not_sent("writeObjects failed in test setup")) }
            }
        }

        pub fn read_items_named() -> Vec<Vec<(String, Vec<u8>)>> {
            unsafe {
                let mut out = Vec::new();
                let pb = test_pasteboard_ptr() as Obj;
                let items_arr = msg_id_0(pb, sel(c"pasteboardItems"));
                if items_arr.is_null() {
                    return out;
                }
                let count = msg_usize_0(items_arr, sel(c"count"));
                for i in 0..count {
                    let item = msg_usize_1(items_arr, sel(c"objectAtIndex:"), i);
                    let types_arr = msg_id_0(item, sel(c"types"));
                    let ntypes = if types_arr.is_null() { 0 } else { msg_usize_0(types_arr, sel(c"count")) };
                    let mut row = Vec::new();
                    for t in 0..ntypes {
                        let uti_obj = msg_usize_1(types_arr, sel(c"objectAtIndex:"), t);
                        let utf8_ptr = msg_ptr_0(uti_obj, sel(c"UTF8String"));
                        if utf8_ptr.is_null() {
                            continue;
                        }
                        let uti = CStr::from_ptr(utf8_ptr as *const c_char)
                            .to_string_lossy()
                            .into_owned();
                        let data_obj = msg_id_1(item, sel(c"dataForType:"), uti_obj);
                        let bytes = if data_obj.is_null() {
                            Vec::new()
                        } else {
                            let len = CFDataGetLength(data_obj).max(0) as usize;
                            let ptr = CFDataGetBytePtr(data_obj);
                            if len > 0 && !ptr.is_null() {
                                std::slice::from_raw_parts(ptr, len).to_vec()
                            } else {
                                Vec::new()
                            }
                        };
                        row.push((uti, bytes));
                    }
                    out.push(row);
                }
                out
            }
        }

        unsafe fn msg_ptr_0(obj: Obj, s: Sel) -> *const u8 {
            let f: unsafe extern "C" fn(Obj, Sel) -> *const u8 =
                unsafe { std::mem::transmute(objc_msgSend as *const ()) };
            unsafe { f(obj, s) }
        }

        pub fn read_plain_named() -> Option<String> {
            for row in read_items_named() {
                for (uti, bytes) in row {
                    if uti == "public.utf8-plain-text" {
                        return String::from_utf8(bytes).ok();
                    }
                }
            }
            None
        }
    }
}

/// Чистые правила сопоставления фокуса на Windows (отделены от ОС, чтобы тестировать на любой ОС).
/// Кортеж: (pid, hwnd_foreground, hwnd_focus, runtime_id).
/// PID и активное окно обязательны. Если при остановке конкретный контрол / UIA runtime ID был ИЗВЕСТЕН,
/// перед вставкой он обязан остаться известным и совпасть — потеря идентификатора отменяет вставку.
/// Мягкая проверка только по окну допускается лишь если окно уже на старте отдавало только окно.
#[cfg(any(windows, test))]
pub(crate) fn windows_focus_rules_match(
    saved: (u32, usize, usize, &[i32]),
    now: (u32, usize, usize, &[i32]),
) -> bool {
    if now.0 == 0 || now.0 != saved.0 || now.1 != saved.1 {
        return false;
    }
    if saved.2 != 0 && now.2 != saved.2 {
        return false;
    }
    if !saved.3.is_empty() && now.3 != saved.3 {
        return false;
    }
    true
}

#[cfg(windows)]
mod platform {
    use super::{PasteError, WriteFailKind, WriteReceipt, WriteTextError};
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::{Mutex, OnceLock};
    use std::thread;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        ERROR_CLASS_ALREADY_EXISTS, GetLastError, GlobalFree, SetLastError,
    };
    use windows_sys::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, SAFEARRAY,
    };
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
        GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::{
        CF_BITMAP, CF_ENHMETAFILE, CF_METAFILEPICT, CF_PALETTE, CF_UNICODETEXT, SafeArrayAccessData,
        SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
    };
    use windows_sys::Win32::UI::Accessibility::CUIAutomation;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetGUIThreadInfo,
        GetMessageW, GetWindowThreadProcessId, GUITHREADINFO, HMENU, MSG, RegisterClassW, TranslateMessage,
        WNDCLASSW, WS_POPUP,
    };

    type Hwnd = *mut c_void;
    type ComPtr = *mut c_void;
    const CF_OWNERDISPLAY_FMT: u32 = 0x0080;
    const RPC_E_CHANGED_MODE_HR: i32 = 0x8001_0106u32 as i32;

    /// Сессия открытого буфера обмена с обязательным CloseClipboard в Drop.
    struct OpenClipboardGuard;

    impl OpenClipboardGuard {
        fn open() -> Result<Self, PasteError> {
            let owner = clipboard_owner_hwnd()?;
            for _ in 0..10 {
                unsafe {
                    if OpenClipboard(owner) != 0 {
                        return Ok(Self);
                    }
                }
                thread::sleep(Duration::from_millis(10));
            }
            Err(PasteError::not_sent("Буфер обмена занят другой программой — попробуйте ещё раз"))
        }
    }

    impl Drop for OpenClipboardGuard {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    unsafe extern "system" fn owner_wnd_proc(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    /// Создаёт служебное невидимое окно, принадлежащее TinyDictate, на отдельном потоке с циклом Win32-сообщений.
    /// Нужно, чтобы OpenClipboard(hwnd) / EmptyClipboard() назначали владельцем буфера НАШЕ окно,
    /// а SetClipboardData после EmptyClipboard не падал.
    fn clipboard_owner_hwnd() -> Result<Hwnd, PasteError> {
        static OWNER: OnceLock<usize> = OnceLock::new();
        static INIT_LOCK: Mutex<()> = Mutex::new(());

        if let Some(&h) = OWNER.get() {
            return Ok(h as Hwnd);
        }
        let _guard = INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&h) = OWNER.get() {
            return Ok(h as Hwnd);
        }

        let (tx, rx) = std::sync::mpsc::channel::<Result<usize, String>>();
        thread::Builder::new()
            .name("tinydictate-clipboard-owner".to_string())
            .spawn(move || unsafe {
                let class_name: Vec<u16> = "TinyDictateClipboardOwnerWnd\0".encode_utf16().collect();
                let title: Vec<u16> = "TinyDictate Clipboard\0".encode_utf16().collect();
                let hinst = GetModuleHandleW(ptr::null());

                let mut wc: WNDCLASSW = std::mem::zeroed();
                wc.lpfnWndProc = Some(owner_wnd_proc);
                wc.hInstance = hinst as _;
                wc.lpszClassName = class_name.as_ptr();

                let atom = RegisterClassW(&wc);
                if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                    let _ = tx.send(Err(format!("RegisterClassW failed, err={}", GetLastError())));
                    return;
                }

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP, // Без WS_VISIBLE — окно скрыто.
                    0,
                    0,
                    0,
                    0,
                    ptr::null_mut(),
                    ptr::null_mut::<c_void>() as HMENU,
                    hinst as _,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    let _ = tx.send(Err(format!("CreateWindowExW failed, err={}", GetLastError())));
                    return;
                }

                let _ = tx.send(Ok(hwnd as usize));
                // Цикл сообщений работает всю жизнь приложения — окно обрабатывает сообщения владельца буфера.
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .map_err(|e| PasteError::not_sent(format!("Не удалось запустить поток служебного окна буфера: {e}")))?;

        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(h)) => {
                let _ = OWNER.set(h);
                Ok(h as Hwnd)
            }
            Ok(Err(e)) => Err(PasteError::not_sent(e)),
            Err(_) => Err(PasteError::not_sent("Служебное окно буфера обмена не создалось за 3 с")),
        }
    }

    pub struct ClipboardSnapshot {
        pub seq: u64,
        pub formats: Vec<(u32, Vec<u8>)>,
    }

    pub struct FocusTargetInner {
        pub pid: u32,
        pub hwnd_foreground: usize,
        pub hwnd_focus: usize,
        pub control_type: i32,
        pub runtime_id: Vec<i32>,
    }

    impl FocusTargetInner {
        pub fn debug_desc(&self) -> String {
            format!(
                "Windows pid={} hwnd={:#x} focus={:#x} ct={} runtime_id_len={}",
                self.pid, self.hwnd_foreground, self.hwnd_focus, self.control_type, self.runtime_id.len()
            )
        }
    }

    // ---- Windows UI Automation через COM IUIAutomation (raw vtable, C-ABI Win32) ----

    const IID_IUIAUTOMATION: windows_sys::core::GUID =
        windows_sys::core::GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee);

    // Слоты vtable по UIAutomationClient.idl (IUnknown = слоты 0..=2):
    // IUIAutomation: GetFocusedElement = 8.
    // IUIAutomationElement: GetRuntimeId = 4, get_CurrentControlType = 21.
    const SLOT_RELEASE: usize = 2;
    const UIA_GET_FOCUSED_ELEMENT_SLOT: usize = 8;
    const ELEM_GET_RUNTIME_ID_SLOT: usize = 4;
    const ELEM_GET_CONTROL_TYPE_SLOT: usize = 21;

    struct ComInitGuard {
        uninit: bool,
    }

    impl ComInitGuard {
        fn new() -> Option<Self> {
            unsafe {
                let hr = CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32);
                if hr == 0 || hr == 1 {
                    Some(Self { uninit: true })
                } else if hr == RPC_E_CHANGED_MODE_HR {
                    // Поток уже инициализирован в STA — использовать COM можно, CoUninitialize не вызываем.
                    Some(Self { uninit: false })
                } else {
                    None
                }
            }
        }
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct UiaSession {
        // Поля drop'ятся в порядке объявления: сначала automation отпускаем вручную в Drop::drop,
        // затем com_init вызывает CoUninitialize — корректный порядок освобождения COM.
        com_init: ComInitGuard,
        automation: ComPtr,
    }

    unsafe fn com_slot(obj: ComPtr, slot: usize) -> *const c_void {
        unsafe {
            let vtbl = *(obj as *const *const *const c_void);
            *vtbl.add(slot)
        }
    }

    unsafe fn release_com(obj: ComPtr) {
        if !obj.is_null() {
            let f: unsafe extern "system" fn(ComPtr) -> u32 =
                unsafe { std::mem::transmute(com_slot(obj, SLOT_RELEASE)) };
            unsafe { f(obj) };
        }
    }

    impl UiaSession {
        fn new() -> Option<Self> {
            let com_init = ComInitGuard::new()?;
            let mut automation: ComPtr = ptr::null_mut();
            unsafe {
                let hr = CoCreateInstance(
                    &CUIAutomation as *const _,
                    ptr::null_mut(),
                    CLSCTX_INPROC_SERVER,
                    &IID_IUIAUTOMATION as *const _,
                    &mut automation,
                );
                if hr != 0 || automation.is_null() {
                    return None; // com_init здесь же корректно деинициализируется.
                }
            }
            Some(Self { com_init, automation })
        }

        fn focused_element(&self) -> Option<ComPtr> {
            unsafe {
                let get_focused: unsafe extern "system" fn(ComPtr, *mut ComPtr) -> i32 =
                    std::mem::transmute(com_slot(self.automation, UIA_GET_FOCUSED_ELEMENT_SLOT));
                let mut el: ComPtr = ptr::null_mut();
                let hr = get_focused(self.automation, &mut el);
                if hr != 0 || el.is_null() { None } else { Some(el) }
            }
        }
    }

    impl Drop for UiaSession {
        fn drop(&mut self) {
            let _ = self.com_init.uninit;
            unsafe { release_com(self.automation) };
        }
    }

    fn elem_control_type(elem: ComPtr) -> Option<i32> {
        unsafe {
            let f: unsafe extern "system" fn(ComPtr, *mut i32) -> i32 =
                std::mem::transmute(com_slot(elem, ELEM_GET_CONTROL_TYPE_SLOT));
            let mut ct: i32 = 0;
            if f(elem, &mut ct) != 0 || ct <= 0 {
                None
            } else {
                Some(ct)
            }
        }
    }

    fn elem_runtime_id(elem: ComPtr) -> Option<Vec<i32>> {
        unsafe {
            let f: unsafe extern "system" fn(ComPtr, *mut *mut SAFEARRAY) -> i32 =
                std::mem::transmute(com_slot(elem, ELEM_GET_RUNTIME_ID_SLOT));
            let mut psa: *mut SAFEARRAY = ptr::null_mut();
            if f(elem, &mut psa) != 0 || psa.is_null() {
                return None;
            }
            struct PsaGuard(*mut SAFEARRAY);
            impl Drop for PsaGuard {
                fn drop(&mut self) {
                    unsafe { SafeArrayDestroy(self.0) };
                }
            }
            let guard = PsaGuard(psa);
            let mut lb: i32 = 0;
            let mut ub: i32 = -1;
            if SafeArrayGetLBound(guard.0, 1, &mut lb) != 0 || SafeArrayGetUBound(guard.0, 1, &mut ub) != 0 {
                return None;
            }
            if ub < lb {
                return None;
            }
            let len = (ub - lb + 1) as usize;
            let mut data: *mut c_void = ptr::null_mut();
            if SafeArrayAccessData(guard.0, &mut data) != 0 || data.is_null() {
                return None;
            }
            let slice = std::slice::from_raw_parts(data as *const i32, len).to_vec();
            SafeArrayUnaccessData(guard.0);
            if slice.iter().all(|&v| v == 0) {
                return None;
            }
            Some(slice)
        }
    }

    struct FocusedUiaElement {
        ptr: ComPtr,
    }

    impl Drop for FocusedUiaElement {
        fn drop(&mut self) {
            unsafe { release_com(self.ptr) };
        }
    }

    /// Мягкий запрос UIA: контейнеры (Pane/Group и т.п.) и отсутствие runtime ID не делают цель неизвестной.
    /// Возвращает None, только если сам фокусный COM-элемент получить не удалось.
    fn query_uia_focused_soft(session: &UiaSession) -> Option<(i32, Vec<i32>)> {
        // Оборачиваем COM-указатель владельцем с Drop — никаких утечек при выходе.
        let elem = FocusedUiaElement { ptr: session.focused_element()? };
        let ct = elem_control_type(elem.ptr).unwrap_or(0);
        let runtime_id = elem_runtime_id(elem.ptr).unwrap_or_default();
        Some((ct, runtime_id))
    }

    fn capture_win_focus() -> Option<FocusTargetInner> {
        unsafe {
            let hwnd_fg: Hwnd = GetForegroundWindow();
            if hwnd_fg.is_null() {
                return None;
            }
            let mut pid: u32 = 0;
            let tid = GetWindowThreadProcessId(hwnd_fg, &mut pid);
            if tid == 0 || pid == 0 || pid == std::process::id() {
                return None;
            }
            // hwndFocus best-effort: в ряде приложений временно равен null — окно (HWND+PID) всё равно известно.
            let mut info: GUITHREADINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
            let hwnd_focus = if GetGUIThreadInfo(tid, &mut info) != 0 && !info.hwndFocus.is_null() {
                info.hwndFocus as usize
            } else {
                0
            };

            // UIA — только дополнение к окну. Не проверяем PID native HWND элемента: у хостовых окон
            // (ApplicationFrameHost и др.) активное окно принадлежит хост-процессу, а контрол — приложению.
            let (control_type, runtime_id) = match UiaSession::new() {
                Some(session) => query_uia_focused_soft(&session).unwrap_or((0, Vec::new())),
                None => (0, Vec::new()),
            };

            Some(FocusTargetInner {
                pid,
                hwnd_foreground: hwnd_fg as usize,
                hwnd_focus,
                control_type,
                runtime_id,
            })
        }
    }

    pub fn capture_focus_target() -> Option<FocusTargetInner> {
        capture_win_focus()
    }

    pub fn focus_target_matches(saved: &FocusTargetInner, now: &FocusTargetInner) -> bool {
        super::windows_focus_rules_match(
            (saved.pid, saved.hwnd_foreground, saved.hwnd_focus, &saved.runtime_id),
            (now.pid, now.hwnd_foreground, now.hwnd_focus, &now.runtime_id),
        )
    }

    pub fn target_is_current(saved: &FocusTargetInner) -> bool {
        let Some(now) = capture_win_focus() else {
            return false;
        };
        focus_target_matches(saved, &now)
    }

    fn is_non_hglobal_or_owner_format(fmt: u32) -> bool {
        fmt == u32::from(CF_BITMAP)
            || fmt == u32::from(CF_METAFILEPICT)
            || fmt == u32::from(CF_PALETTE)
            || fmt == u32::from(CF_ENHMETAFILE)
            || fmt == CF_OWNERDISPLAY_FMT
    }

    fn global_to_vec(h: *mut c_void) -> Option<Vec<u8>> {
        unsafe {
            SetLastError(0);
            let size = GlobalSize(h);
            if size == 0 && GetLastError() != 0 {
                return None; // GlobalSize==0 из-за ошибки, а не из-за пустого HGLOBAL.
            }
            if size == 0 {
                return Some(Vec::new());
            }
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                return None;
            }
            let bytes = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
            GlobalUnlock(h);
            Some(bytes)
        }
    }

    pub fn snapshot_clipboard() -> Result<ClipboardSnapshot, PasteError> {
        unsafe {
            let guard = OpenClipboardGuard::open()?;
            let seq_start = GetClipboardSequenceNumber();
            let mut formats: Vec<(u32, Vec<u8>)> = Vec::new();

            let mut fmt: u32 = 0;
            loop {
                SetLastError(0);
                let next = EnumClipboardFormats(fmt);
                if next == 0 {
                    if GetLastError() != 0 {
                        return Err(PasteError::not_sent("Не удалось перечислить форматы буфера обмена — буфер не тронут"));
                    }
                    break;
                }
                fmt = next;
                if fmt == marker_format_id() {
                    // Служебный формат метки TinyDictate (если остался от прежнего сбоя) в снимок не берём.
                    continue;
                }

                if is_non_hglobal_or_owner_format(fmt) {
                    return Err(PasteError::not_sent(
                        "В буфере данные в формате GDI-хендла/owner-display — авто-вставка их не трогает, чтобы не потерять",
                    ));
                }

                let h = GetClipboardData(fmt);
                if h.is_null() {
                    return Err(PasteError::not_sent("Формат буфера недоступен для чтения — буфер не тронут"));
                }
                let Some(bytes) = global_to_vec(h) else {
                    return Err(PasteError::not_sent("Не удалось полностью прочитать формат буфера — буфер не тронут"));
                };
                formats.push((fmt, bytes));
            }

            let seq_end = GetClipboardSequenceNumber();
            drop(guard); // CloseClipboard
            if seq_start != seq_end || GetClipboardSequenceNumber() != seq_start {
                return Err(PasteError::not_sent("Буфер обмена менялся во время чтения снимка — буфер не тронут"));
            }

            Ok(ClipboardSnapshot { seq: seq_start as u64, formats })
        }
    }

    unsafe fn alloc_hglobal(data: &[u8]) -> *mut c_void {
        unsafe {
            let hg = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1));
            if hg.is_null() {
                return ptr::null_mut();
            }
            let ptr = GlobalLock(hg);
            if ptr.is_null() {
                GlobalFree(hg);
                return ptr::null_mut();
            }
            if !data.is_empty() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
            }
            GlobalUnlock(hg);
            hg
        }
    }

    /// Восстанавливает снимок В УЖЕ ОТКРЫТОЙ сессии OpenClipboard.
    /// Все HGLOBAL подготавливаются ДО EmptyClipboard — при ошибке подготовки буфер не очищается.
    unsafe fn restore_in_open_session(snap: &ClipboardSnapshot) -> Result<(), String> {
        unsafe {
            let mut prepared: Vec<(u32, *mut c_void)> = Vec::with_capacity(snap.formats.len());
            for (fmt, data) in &snap.formats {
                let hg = alloc_hglobal(data);
                if hg.is_null() {
                    for (_, h) in prepared {
                        GlobalFree(h);
                    }
                    return Err("не удалось выделить память под снимок до очистки буфера".to_string());
                }
                prepared.push((*fmt, hg));
            }

            if EmptyClipboard() == 0 {
                for (_, h) in prepared {
                    GlobalFree(h);
                }
                return Err("EmptyClipboard не смог очистить буфер при восстановлении".to_string());
            }

            let mut all_ok = true;
            for (fmt, hg) in prepared {
                if SetClipboardData(fmt, hg).is_null() {
                    GlobalFree(hg);
                    all_ok = false;
                }
            }
            if all_ok { Ok(()) } else { Err("SetClipboardData вернул ошибку для части форматов снимка".to_string()) }
        }
    }

    fn marker_format_id() -> u32 {
        static FMT: OnceLock<u32> = OnceLock::new();
        *FMT.get_or_init(|| unsafe {
            let name: Vec<u16> = "TinyDictate.PasteOpToken.v1\0".encode_utf16().collect();
            RegisterClipboardFormatW(name.as_ptr())
        })
    }

    fn next_marker_tag() -> String {
        static NEXT_OP: AtomicU64 = AtomicU64::new(1);
        let n = NEXT_OP.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("tinydictate:{}:{n}:{nanos}", std::process::id())
    }

    pub fn write_clipboard_text(text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
        unsafe {
            let fmt_marker = marker_format_id();
            if fmt_marker == 0 {
                return Err(WriteTextError::new(
                    WriteFailKind::Untouched,
                    "не удалось зарегистрировать формат метки буфера — буфер не тронут",
                ));
            }
            let tag = next_marker_tag();

            // HGLOBAL и текста, и метки готовим ДО OpenClipboard/EmptyClipboard.
            let mut wide: Vec<u16> = text.encode_utf16().collect();
            wide.push(0);
            let text_bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let our_hg = alloc_hglobal(text_bytes);
            if our_hg.is_null() {
                return Err(WriteTextError::new(
                    WriteFailKind::Untouched,
                    "не удалось подготовить память под временный текст — буфер не тронут",
                ));
            }

            let mut marker_wide: Vec<u16> = tag.encode_utf16().collect();
            marker_wide.push(0);
            let marker_bytes_raw =
                std::slice::from_raw_parts(marker_wide.as_ptr() as *const u8, marker_wide.len() * 2);
            let marker_hg = alloc_hglobal(marker_bytes_raw);
            if marker_hg.is_null() {
                GlobalFree(our_hg);
                return Err(WriteTextError::new(
                    WriteFailKind::Untouched,
                    "не удалось подготовить память под метку операции — буфер не тронут",
                ));
            }

            let guard = match OpenClipboardGuard::open() {
                Ok(g) => g,
                Err(e) => {
                    GlobalFree(our_hg);
                    GlobalFree(marker_hg);
                    return Err(WriteTextError::new(WriteFailKind::Untouched, e.to_string()));
                }
            };

            if GetClipboardSequenceNumber() as u64 != snap.seq {
                GlobalFree(our_hg);
                GlobalFree(marker_hg);
                return Err(WriteTextError::new(
                    WriteFailKind::Superseded,
                    "буфер обмена изменился между снимком и подменой — подмена отменена, чужие данные сохранены",
                ));
            }

            if EmptyClipboard() == 0 {
                GlobalFree(our_hg);
                GlobalFree(marker_hg);
                return Err(WriteTextError::new(
                    WriteFailKind::Untouched,
                    "EmptyClipboard не смог очистить временный буфер — запись отменена",
                ));
            }

            if SetClipboardData(u32::from(CF_UNICODETEXT), our_hg).is_null() {
                GlobalFree(our_hg);
                GlobalFree(marker_hg);
                return match restore_in_open_session(snap) {
                    Ok(()) => Err(WriteTextError::new(
                        WriteFailKind::Restored,
                        "SetClipboardData не смог записать временный текст",
                    )),
                    Err(re) => Err(WriteTextError::new(
                        WriteFailKind::RestoreFailed,
                        format!("SetClipboardData не смог записать временный текст ({re})"),
                    )),
                };
            }

            // Текст уже передан системе (our_hg не освобождаем). Если метка не записалась — откатываем снимок.
            if SetClipboardData(fmt_marker, marker_hg).is_null() {
                GlobalFree(marker_hg);
                return match restore_in_open_session(snap) {
                    Ok(()) => Err(WriteTextError::new(
                        WriteFailKind::Restored,
                        "SetClipboardData не смог записать метку операции",
                    )),
                    Err(re) => Err(WriteTextError::new(
                        WriteFailKind::RestoreFailed,
                        format!("SetClipboardData не смог записать метку операции ({re})"),
                    )),
                };
            }

            drop(guard); // CloseClipboard — после закрытия Windows досинтезирует CF_TEXT/CF_LOCALE, наши форматы остаются.
            let our_seq = GetClipboardSequenceNumber() as u64;
            Ok(WriteReceipt { seq: our_seq, tag })
        }
    }

    /// Читает UTF-16 строку из HGLOBAL в открытой сессии с ограничением по GlobalSize (без чтения за границей).
    unsafe fn read_wide_handle_in_open_session(h: *mut c_void) -> Option<String> {
        unsafe {
            if h.is_null() {
                return None;
            }
            SetLastError(0);
            let size = GlobalSize(h);
            if size == 0 && GetLastError() != 0 {
                return None;
            }
            if size < 2 {
                return Some(String::new());
            }
            let p = GlobalLock(h);
            if p.is_null() {
                return None;
            }
            let max_units = size / 2;
            let ptr_u16 = p as *const u16;
            let mut len = 0usize;
            while len < max_units && *ptr_u16.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr_u16, len);
            let out = String::from_utf16_lossy(slice);
            GlobalUnlock(h);
            Some(out)
        }
    }

    unsafe fn entry_matches_in_open_session(expected_text: &str, expected_tag: &str) -> bool {
        unsafe {
            let text_h = GetClipboardData(u32::from(CF_UNICODETEXT));
            if read_wide_handle_in_open_session(text_h).as_deref() != Some(expected_text) {
                return false;
            }
            let marker_h = GetClipboardData(marker_format_id());
            read_wide_handle_in_open_session(marker_h).as_deref() == Some(expected_tag)
        }
    }

    /// Владение буфером на Windows: совпадают И наш временный текст, И уникальная метка операции в своём формате.
    /// Системный синтез форматов и рост счётчика не мешают, а любая новая копия пользователя (даже того же текста)
    /// очищает буфер и стирает метку — поэтому чужая копия не принимается за нашу.
    pub fn our_entry_and_recent_seq(expected_text: &str, expected_tag: &str) -> Option<u64> {
        match OpenClipboardGuard::open() {
            Ok(guard) => {
                let out = unsafe {
                    if entry_matches_in_open_session(expected_text, expected_tag) {
                        // Счётчик снимаем ВНУТРИ той же открытой сессии — пока она открыта, запись другими невозможна.
                        Some(GetClipboardSequenceNumber() as u64)
                    } else {
                        None
                    }
                };
                drop(guard);
                out
            }
            Err(_) => None,
        }
    }

    pub fn clipboard_change_counter() -> Option<u64> {
        Some(unsafe { GetClipboardSequenceNumber() as u64 })
    }

    /// Восстанавливает снимок, только если текст и метка нашей операции на месте. Проверка и восстановление
    /// происходят внутри ОДНОЙ открытой сессии OpenClipboard — другой процесс не может вклиниться между ними.
    pub fn restore_clipboard_if_ours(
        snap: &ClipboardSnapshot,
        expected_text: &str,
        expected_tag: &str,
    ) -> Result<bool, PasteError> {
        unsafe {
            let guard = OpenClipboardGuard::open().map_err(|e| PasteError::not_sent(e.to_string()))?;
            if !entry_matches_in_open_session(expected_text, expected_tag) {
                drop(guard);
                return Ok(false);
            }
            restore_in_open_session(snap).map_err(PasteError::not_sent)?;
            drop(guard);
            Ok(true)
        }
    }
}

#[cfg(test)]
mod tests;
