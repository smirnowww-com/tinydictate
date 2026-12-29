//! Опция «Запускать при входе в систему» и разбор флага скрытого старта `--hidden`.
//!
//! Автозапуск всегда запускает программу с аргументом `--hidden` (сразу в трей, без открытия окна).
//! Ручной запуск без аргументов по-прежнему открывает окно настроек.

use std::path::Path;

/// Возвращает true, если в аргументах командной строки передан `--hidden` (или `--tray` как алиас).
pub fn wants_hidden_start(args: &[String]) -> bool {
    args.iter().any(|a| a == "--hidden" || a == "--tray")
}

/// Фактическое состояние записи автозапуска в системе относительно ТЕКУЩЕГО бинарника.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Запись автозапуска выключена.
    Off,
    /// Включена именно для текущего исполняемого файла с флагом `--hidden`.
    OnCurrent,
    /// Запись есть, но указывает на старый/другой путь или повреждена — в окне предлагаем обновить или удалить.
    StalePath(String),
}

pub fn status() -> Result<Status, String> {
    platform::status()
}

pub fn is_enabled() -> Result<bool, String> {
    Ok(matches!(status()?, Status::OnCurrent))
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    platform::set_enabled(enable)
}

/// Чистая классификация значения реестра / команды запуска относительно ожидаемой команды.
/// Компилируется на всех ОС, чтобы тесты проверяли Windows-логику и на macOS.
pub fn classify_command(entry: Option<&str>, expected_command: &str) -> Status {
    match entry {
        None => Status::Off,
        Some(v) if v.trim().eq_ignore_ascii_case(expected_command.trim()) => Status::OnCurrent,
        Some(v) => Status::StalePath(v.to_string()),
    }
}

/// Команда, которая прописывается в автозагрузку: полный путь к exe в кавычках + `--hidden`.
pub fn autostart_command_for_path(exe: &Path) -> String {
    format!("\"{}\" --hidden", exe.display())
}

// ---- XML-хелперы для LaunchAgent (нужны на macOS и в тестах любой ОС) ----

#[cfg(any(target_os = "macos", test))]
pub(crate) fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(any(target_os = "macos", test))]
fn xml_unescape(s: &str) -> String {
    // Однопроходная распаковка: «&amp;lt;» корректно становится «&lt;», а не «<».
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        if let Some(end) = after.find(';') {
            let entity = &after[..end];
            let replacement = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ => None,
            };
            if let Some(ch) = replacement {
                out.push(ch);
                rest = &after[end + 1..];
                continue;
            }
        }
        // Неизвестная или незакрытая сущность — оставляем '&' как есть.
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

#[cfg(any(target_os = "macos", test))]
fn plist_value_after_key(content: &str, key: &str) -> Option<String> {
    let key_tag = format!("<key>{key}</key>");
    let start = content.find(&key_tag)? + key_tag.len();
    let rest = &content[start..];
    let open = rest.find("<string>")? + "<string>".len();
    let close = rest[open..].find("</string>")? + open;
    Some(xml_unescape(&rest[open..close]))
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn plist_program_arguments(content: &str) -> Vec<String> {
    let Some(key_pos) = content.find("<key>ProgramArguments</key>") else {
        return Vec::new();
    };
    let rest = &content[key_pos + "<key>ProgramArguments</key>".len()..];
    let Some(arr_open_rel) = rest.find("<array>") else {
        return Vec::new();
    };
    let arr_start = arr_open_rel + "<array>".len();
    let Some(arr_close_rel) = rest[arr_start..].find("</array>") else {
        return Vec::new();
    };
    let inner = &rest[arr_start..arr_start + arr_close_rel];

    let mut out = Vec::new();
    let mut tail = inner;
    while let Some(s) = tail.find("<string>") {
        let val_start = s + "<string>".len();
        let Some(e) = tail[val_start..].find("</string>") else {
            break;
        };
        out.push(xml_unescape(&tail[val_start..val_start + e]));
        tail = &tail[val_start + e + "</string>".len()..];
    }
    out
}

#[cfg(any(target_os = "macos", test))]
pub(crate) fn build_launch_agent_plist(label: &str, args: &[String]) -> String {
    let mut arr = String::new();
    for a in args {
        arr.push_str(&format!("\n    <string>{}</string>", xml_escape(a)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>{}</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>{arr}\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         \t<key>ProcessType</key>\n\
         \t<string>Interactive</string>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(label)
    )
}

#[cfg(any(target_os = "macos", test))]
fn classify_macos_plist(content: &str, current_exe: &str, label: &str) -> Status {
    if plist_value_after_key(content, "Label").as_deref() != Some(label) {
        return Status::StalePath("повреждённый файл LaunchAgent (чужой Label)".to_string());
    }
    let args = plist_program_arguments(content);
    if args.len() >= 2 && args[0] == current_exe && args[1..].iter().any(|a| a == "--hidden") {
        return Status::OnCurrent;
    }
    match args.first() {
        Some(first) => Status::StalePath(first.clone()),
        None => Status::StalePath("запись LaunchAgent без ProgramArguments".to_string()),
    }
}

// ---- Windows: HKCU\Software\Microsoft\Windows\CurrentVersion\Run ----

#[cfg(windows)]
mod platform {
    use super::{Status, autostart_command_for_path, classify_command};
    use std::ptr;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
        RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    };

    const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const VALUE_NAME: &str = "TinyDictate";
    const ERROR_FILE_NOT_FOUND: u32 = 2;

    struct RegKeyGuard(HKEY);

    impl Drop for RegKeyGuard {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open_run_key(access: u32) -> Result<RegKeyGuard, String> {
        unsafe {
            let sub = wide(RUN_SUBKEY);
            let mut hkey: HKEY = ptr::null_mut();
            let rc: WIN32_ERROR = RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut hkey);
            if rc != ERROR_SUCCESS || hkey.is_null() {
                return Err(format!("RegOpenKeyExW вернул код {rc}"));
            }
            Ok(RegKeyGuard(hkey))
        }
    }

    fn read_run_value() -> Result<Option<String>, String> {
        let Ok(key) = open_run_key(KEY_READ) else {
            return Ok(None);
        };
        unsafe {
            let name = wide(VALUE_NAME);
            let mut ty: u32 = 0;
            let mut size: u32 = 0;
            let rc = RegQueryValueExW(key.0, name.as_ptr(), ptr::null(), &mut ty, ptr::null_mut(), &mut size);
            if rc == ERROR_FILE_NOT_FOUND {
                return Ok(None);
            }
            if rc != ERROR_SUCCESS {
                return Err(format!("RegQueryValueExW вернул код {rc}"));
            }
            if ty != REG_SZ || size == 0 || size > 32768 {
                return Ok(Some(String::new()));
            }
            let mut buf = vec![0u8; size as usize];
            let rc2 = RegQueryValueExW(
                key.0,
                name.as_ptr(),
                ptr::null(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut size,
            );
            if rc2 != ERROR_SUCCESS {
                return Err(format!("RegQueryValueExW вернул код {rc2}"));
            }
            let units: Vec<u16> = buf[..size as usize]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            let nul = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            Ok(Some(String::from_utf16_lossy(&units[..nul])))
        }
    }

    pub fn status() -> Result<Status, String> {
        let value = read_run_value()?;
        let exe = std::env::current_exe()
            .map_err(|e| format!("не удалось определить путь к tinydictate.exe: {e}"))?;
        Ok(classify_command(value.as_deref(), &autostart_command_for_path(&exe)))
    }

    pub fn set_enabled(enable: bool) -> Result<(), String> {
        let key = open_run_key(KEY_READ | KEY_WRITE)?;
        unsafe {
            let name = wide(VALUE_NAME);
            if enable {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("не удалось определить путь к tinydictate.exe: {e}"))?;
                let command = autostart_command_for_path(&exe);
                let data_w = wide(&command);
                let byte_len = (data_w.len() * 2) as u32;
                let rc = RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, data_w.as_ptr() as *const u8, byte_len);
                if rc != ERROR_SUCCESS {
                    return Err(format!("RegSetValueExW вернул код {rc}"));
                }
            } else {
                let rc = RegDeleteValueW(key.0, name.as_ptr());
                if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
                    return Err(format!("RegDeleteValueW вернул код {rc}"));
                }
            }
        }
        Ok(())
    }
}

// ---- macOS: пользовательский LaunchAgent в ~/Library/LaunchAgents ----

#[cfg(target_os = "macos")]
mod platform {
    use super::{Status, build_launch_agent_plist, classify_macos_plist};
    use std::fs;
    use std::path::PathBuf;

    pub(super) const LABEL: &str = "com.tinydictate.app.autostart";

    fn agent_path() -> Result<PathBuf, String> {
        let home = dirs::home_dir().ok_or_else(|| "не удалось определить домашнюю папку пользователя".to_string())?;
        Ok(home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist")))
    }

    pub fn status() -> Result<Status, String> {
        let path = agent_path()?;
        let current_exe = std::env::current_exe()
            .map_err(|e| format!("не удалось определить путь к исполняемому файлу: {e}"))?
            .to_string_lossy()
            .into_owned();
        match fs::read_to_string(&path) {
            Ok(content) => Ok(classify_macos_plist(&content, &current_exe, LABEL)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Status::Off),
            Err(e) => Err(format!("не удалось прочитать {}: {e}", path.display())),
        }
    }

    pub fn set_enabled(enable: bool) -> Result<(), String> {
        let path = agent_path()?;
        if enable {
            let exe = std::env::current_exe()
                .map_err(|e| format!("не удалось определить путь к исполняемому файлу: {e}"))?
                .to_string_lossy()
                .into_owned();
            let args = [exe, "--hidden".to_string()];
            let xml = build_launch_agent_plist(LABEL, &args);
            let parent = path
                .parent()
                .ok_or_else(|| "путь LaunchAgents без родительской папки".to_string())?;
            fs::create_dir_all(parent)
                .map_err(|e| format!("не удалось создать папку {}: {e}", parent.display()))?;
            // Атомарная запись через .tmp + rename, чтобы при сбое не оставался обрезанный plist.
            let tmp = path.with_extension("plist.tmp");
            fs::write(&tmp, xml)
                .map_err(|e| format!("не удалось записать {}: {e}", tmp.display()))?;
            fs::rename(&tmp, &path)
                .map_err(|e| format!("не удалось заменить {}: {e}", path.display()))?;
            // Сразу `launchctl bootstrap` НЕ вызываем — вторая копия прямо сейчас не запускается.
            // Правило применяется launchd при следующем входе в систему.
        } else if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| format!("не удалось удалить {}: {e}", path.display()))?;
        }
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub fn status() -> Result<super::Status, String> {
        Ok(super::Status::Off)
    }

    pub fn set_enabled(_enable: bool) -> Result<(), String> {
        Err("Автозапуск реализован только для Windows и macOS".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn hidden_flag_parsing_matches_only_explicit_flag() {
        let bin = vec!["tinydictate".to_string()];
        assert!(!wants_hidden_start(&bin), "обычный запуск открывает окно");
        let with_hidden = vec!["tinydictate".to_string(), "--hidden".to_string()];
        assert!(wants_hidden_start(&with_hidden));
        let unrelated = vec!["tinydictate".to_string(), "--hidden-extra".to_string()];
        assert!(!wants_hidden_start(&unrelated));
    }

    #[test]
    fn registry_command_classifier_detects_stale_and_current_paths() {
        let expected = r#""C:\Apps\TinyDictate\tinydictate.exe" --hidden"#;
        assert_eq!(classify_command(None, expected), Status::Off);
        assert_eq!(
            classify_command(Some(r#""c:\apps\tinydictate\tinydictate.exe" --hidden"#), expected),
            Status::OnCurrent,
            "пути в реестре Windows сравниваются без учёта регистра"
        );
        assert_eq!(
            classify_command(Some(r#""D:\Moved\tinydictate.exe" --hidden"#), expected),
            Status::StalePath(r#""D:\Moved\tinydictate.exe" --hidden"#.to_string()),
            "перенос exe не должен показываться как активный автозапуск текущей копии"
        );
    }

    #[test]
    fn autostart_command_quotes_path_with_spaces() {
        let cmd = autostart_command_for_path(Path::new(r"C:\Program Files\TinyDictate\tinydictate.exe"));
        assert_eq!(cmd, r#""C:\Program Files\TinyDictate\tinydictate.exe" --hidden"#);
    }

    #[test]
    fn macos_plist_parser_detects_program_argument0_and_stale_paths() {
        let label = "com.tinydictate.app.autostart";
        let exe = "/Users/test/A&B <dir>/TinyDictate.app/Contents/MacOS/tinydictate";
        let args = vec![exe.to_string(), "--hidden".to_string()];
        let xml = build_launch_agent_plist(label, &args);

        assert!(xml.contains("A&amp;B &lt;dir&gt;"), "путь XML-экранирован");
        assert_eq!(plist_program_arguments(&xml), args, "ProgramArguments распарсен с XML-unescape");
        assert_eq!(classify_macos_plist(&xml, exe, label), Status::OnCurrent);

        let other_exe = "/Users/test/NewFolder/TinyDictate.app/Contents/MacOS/tinydictate";
        assert_eq!(
            classify_macos_plist(&xml, other_exe, label),
            Status::StalePath(exe.to_string()),
            "после переноса приложения статус показывает StalePath со старым путём"
        );
    }

    #[test]
    fn xml_unescape_is_single_pass_and_handles_missing_semicolon() {
        assert_eq!(xml_unescape("a&amp;b&lt;c"), "a&b<c");
        assert_eq!(xml_unescape("a&amp;lt;b"), "a&lt;b", "не должно двойного раскодирования");
        assert_eq!(xml_unescape("a&unknown;b"), "a&unknown;b");
        assert_eq!(xml_unescape("a&broken"), "a&broken");
    }
}
