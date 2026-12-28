use arboard::{Clipboard, ImageData};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::fmt;
use std::time::Duration;

#[derive(Debug)]
pub enum PasteError {
    /// Буфер обмена вообще не меняли (например, в нём были файлы неизвестного формата).
    /// Копировать текст в буфер как запасной вариант тоже НЕЛЬЗЯ — затрёт данные пользователя.
    ClipboardNotTouched(String),
    /// Вставка не удалась, но копирование текста в буфер безопасно как запасной вариант.
    Failed(String),
}

impl fmt::Display for PasteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PasteError::ClipboardNotTouched(m) | PasteError::Failed(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for PasteError {}

/// Идентификатор процесса, чьё окно сейчас активно (фокус ввода).
/// Возвращает None, если определить не удалось — тогда проверка фокуса мягко пропускается.
/// Не использует AppleScript/UI-запросы, поэтому не вызывает лишних системных разрешений.
pub fn foreground_app_id() -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::{CString, c_char, c_void};
        type Obj = *mut c_void;
        #[link(name = "AppKit", kind = "framework")]
        unsafe extern "C" {}
        unsafe extern "C" {
            fn objc_getClass(name: *const c_char) -> Obj;
            fn sel_registerName(name: *const c_char) -> *const c_void;
            fn objc_msgSend();
        }
        unsafe {
            let ws_name = CString::new("NSWorkspace").ok()?;
            let ws_cls = objc_getClass(ws_name.as_ptr());
            if ws_cls.is_null() {
                return None;
            }
            let sel_shared = sel_registerName(c"sharedWorkspace".as_ptr());
            let msg_obj: unsafe extern "C" fn(Obj, *const c_void) -> Obj =
                std::mem::transmute(objc_msgSend as *const ());
            let ws: Obj = msg_obj(ws_cls, sel_shared);
            if ws.is_null() {
                return None;
            }
            let sel_front = sel_registerName(c"frontmostApplication".as_ptr());
            let app: Obj = msg_obj(ws, sel_front);
            if app.is_null() {
                return None;
            }
            let sel_pid = sel_registerName(c"processIdentifier".as_ptr());
            let msg_i32: unsafe extern "C" fn(Obj, *const c_void) -> i32 =
                std::mem::transmute(objc_msgSend as *const ());
            let pid = msg_i32(app, sel_pid);
            if pid > 0 { Some(pid as u64) } else { None }
        }
    }
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return None;
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid > 0 { Some(pid as u64) } else { None }
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

fn focus_changed_since(expected: Option<u64>) -> bool {
    match (expected, foreground_app_id()) {
        (Some(want), Some(now)) => want != now,
        _ => false,
    }
}

enum ClipboardBackup {
    Text(String),
    Image(ImageData<'static>),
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

fn send_paste_shortcut() -> Result<(), PasteError> {
    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| PasteError::Failed(format!("Нет права на эмуляцию клавиатуры (на macOS включите разрешение на управление): {e}")))?;

    #[cfg(target_os = "macos")]
    let modifier = Key::Meta;
    #[cfg(not(target_os = "macos"))]
    let modifier = Key::Control;

    let res = (|| -> Result<(), PasteError> {
        enigo.key(modifier, Direction::Press).map_err(|e| PasteError::Failed(format!("key press modifier: {e}")))?;
        std::thread::sleep(Duration::from_millis(35));
        #[cfg(target_os = "macos")]
        {
            // kVK_ANSI_V (9) — физическая клавиша V, работает и при русской раскладке.
            enigo.raw(9, Direction::Click).map_err(|e| PasteError::Failed(format!("key V (macOS): {e}")))?;
        }
        #[cfg(windows)]
        {
            // Key::V -> VK_V -> системный скан-код V. Не использовать enigo.raw(0x56):
            // на Windows raw() принимает скан-код (0x2F), а не виртуальный код 0x56!
            enigo.key(Key::V, Direction::Click).map_err(|e| PasteError::Failed(format!("key V (Windows): {e}")))?;
        }
        std::thread::sleep(Duration::from_millis(35));
        enigo.key(modifier, Direction::Release).map_err(|e| PasteError::Failed(format!("key release modifier: {e}")))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = enigo.key(modifier, Direction::Release);
    }
    res
}

/// Подменяет буфер обмена текстом, эмулирует Cmd+V (macOS) или Ctrl+V (Windows)
/// в активное поле ввода, затем восстанавливает прежнее содержимое буфера.
///
/// Гарантии безопасности:
/// - Если активное приложение сменилось с момента остановки записи (`expected_focus`)
///   или сменится во время подготовки буфера — клавиши не нажимаются (текст не уйдёт в чужое окно).
/// - Если в буфере были файлы/нестандартные данные, которые нельзя точно сохранить и вернуть —
///   возвращаем ClipboardNotTouched и вообще не трогаем буфер.
/// - Восстанавливаем буфер и при ошибке эмуляции клавиш, но только если в буфере всё ещё
///   лежит наш вставляемый текст (чтобы не затереть то, что пользователь успел скопировать сам).
pub fn paste_text_into_active_field(text: &str, expected_focus: Option<u64>) -> Result<(), PasteError> {
    if text.trim().is_empty() {
        return Ok(());
    }

    if focus_changed_since(expected_focus) {
        return Err(PasteError::Failed(
            "окно в фокусе изменилось с момента остановки записи".to_string(),
        ));
    }

    let mut clipboard = Clipboard::new()
        .map_err(|e| PasteError::Failed(format!("Не удалось открыть буфер обмена: {e}")))?;

    let backup = if let Ok(t) = clipboard.get_text() {
        ClipboardBackup::Text(t)
    } else if let Ok(img) = clipboard.get_image() {
        ClipboardBackup::Image(img)
    } else {
        return Err(PasteError::ClipboardNotTouched(
            "В буфере обмена файлы или данные нестандартного формата — авто-вставка их не трогает, чтобы не стереть."
                .to_string(),
        ));
    };

    clipboard
        .set_text(text.to_owned())
        .map_err(|e| PasteError::Failed(format!("Не удалось записать в буфер обмена: {e}")))?;

    std::thread::sleep(Duration::from_millis(120));

    if focus_changed_since(expected_focus) {
        // Восстанавливаем буфер перед выходом и не нажимаем клавиши.
        restore_clipboard_if_ours(&mut clipboard, text, &backup);
        return Err(PasteError::Failed(
            "окно в фокусе изменилось во время подготовки вставки".to_string(),
        ));
    }

    let key_result = send_paste_shortcut();

    // Даём целевому приложению обработать вставку (независимо от успеха нажатия клавиш).
    std::thread::sleep(Duration::from_millis(400));
    restore_clipboard_if_ours(&mut clipboard, text, &backup);

    key_result
}

fn restore_clipboard_if_ours(clipboard: &mut Clipboard, our_text: &str, backup: &ClipboardBackup) {
    let still_ours = clipboard.get_text().map(|cur| cur == our_text).unwrap_or(false);
    if !still_ours {
        return; // Пользователь сам успел скопировать что-то новое — не трогаем его буфер.
    }
    match backup {
        ClipboardBackup::Text(s) => {
            let _ = clipboard.set_text(s.clone());
        }
        ClipboardBackup::Image(img) => {
            let _ = clipboard.set_image(img.clone());
        }
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut cb = Clipboard::new().map_err(|e| format!("Буфер обмена: {e}"))?;
    cb.set_text(text.to_owned()).map_err(|e| format!("Буфер обмена: {e}"))?;
    Ok(())
}
