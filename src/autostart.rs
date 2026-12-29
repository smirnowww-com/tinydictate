//! Опция «Запускать при входе в систему» и разбор флага скрытого старта `--hidden`.
//!
//! Автозапуск всегда запускает программу с аргументом `--hidden` (сразу в трей, без открытия окна).
//! Ручной запуск без аргументов по-прежнему открывает окно настроек.

#[cfg(windows)]
use std::path::Path;

/// Возвращает true, если в аргументах командной строки передан `--hidden` (или `--tray` как алиас).
pub fn wants_hidden_start(args: &[String]) -> bool {
    args.iter().any(|a| a == "--hidden" || a == "--tray")
}

pub fn is_enabled() -> Result<bool, String> {
    platform::is_enabled()
}

pub fn set_enabled(enable: bool) -> Result<(), String> {
    platform::set_enabled(enable)
}

/// Команда, которая прописывается в автозагрузку: полный путь к exe в кавычках + `--hidden`.
#[cfg(windows)]
fn autostart_command(exe: &Path) -> String {
    format!("\"{}\" --hidden", exe.display())
}

// ---- Windows: HKCU\Software\Microsoft\Windows\CurrentVersion\Run ----

#[cfg(windows)]
mod platform {
    use super::autostart_command;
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

    pub fn is_enabled() -> Result<bool, String> {
        let Ok(key) = open_run_key(KEY_READ) else {
            // Если раздел Run недоступен для чтения — считаем галочку выключенной, не пугаем окно ошибкой.
            return Ok(false);
        };
        unsafe {
            let name = wide(VALUE_NAME);
            let mut ty: u32 = 0;
            let mut size: u32 = 0;
            let rc = RegQueryValueExW(key.0, name.as_ptr(), ptr::null(), &mut ty, ptr::null_mut(), &mut size);
            if rc != ERROR_SUCCESS {
                return Ok(false);
            }
            if ty != REG_SZ || size == 0 || size > 32768 {
                return Ok(false);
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
                return Ok(false);
            }
            let units: Vec<u16> = buf[..size as usize]
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect();
            let nul = units.iter().position(|&u| u == 0).unwrap_or(units.len());
            let value = String::from_utf16_lossy(&units[..nul]);
            let current_exe = std::env::current_exe()
                .map_err(|e| format!("не удалось определить путь к tinydictate.exe: {e}"))?;
            Ok(value.trim().eq_ignore_ascii_case(&autostart_command(&current_exe)))
        }
    }

    pub fn set_enabled(enable: bool) -> Result<(), String> {
        let key = open_run_key(KEY_READ | KEY_WRITE)?;
        unsafe {
            let name = wide(VALUE_NAME);
            if enable {
                let exe = std::env::current_exe()
                    .map_err(|e| format!("не удалось определить путь к tinydictate.exe: {e}"))?;
                let command = autostart_command(&exe);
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
    use std::fs;
    use std::path::PathBuf;

    const LABEL: &str = "com.tinydictate.app.autostart";

    fn agent_path() -> Result<PathBuf, String> {
        let home = dirs::home_dir().ok_or_else(|| "не удалось определить домашнюю папку пользователя".to_string())?;
        Ok(home
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{LABEL}.plist")))
    }

    pub fn is_enabled() -> Result<bool, String> {
        let path = agent_path()?;
        match fs::read_to_string(&path) {
            Ok(content) => Ok(content.contains("<string>--hidden</string>") && content.contains(LABEL)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!("не удалось прочитать {}: {e}", path.display())),
        }
    }

    pub fn set_enabled(enable: bool) -> Result<(), String> {
        let path = agent_path()?;
        if enable {
            let exe = std::env::current_exe()
                .map_err(|e| format!("не удалось определить путь к исполняемому файлу: {e}"))?;
            let exe_str = exe.to_string_lossy().into_owned();
            // Тело LaunchAgent: ProgramArguments = [путь к бинарнику, "--hidden"], RunAtLoad = true.
            let args = [exe_str, "--hidden".to_string()];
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
            // Важно: НЕ вызываем `launchctl load` / `bootstrap` сразу — иначе прямо сейчас запустится
            // вторая копия TinyDictate. Правило подхватывается launchd при следующем входе в систему.
        } else if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| format!("не удалось удалить {}: {e}", path.display()))?;
        }
        Ok(())
    }

    pub(super) fn xml_escape(s: &str) -> String {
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

    pub(super) fn build_launch_agent_plist(label: &str, args: &[String]) -> String {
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
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    pub fn is_enabled() -> Result<bool, String> {
        Err("Автозапуск реализован только для Windows и macOS".to_string())
    }

    pub fn set_enabled(_enable: bool) -> Result<(), String> {
        Err("Автозапуск реализован только для Windows и macOS".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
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

    #[cfg(windows)]
    #[test]
    fn windows_autostart_command_quotes_path_with_spaces() {
        let cmd = autostart_command(Path::new(r"C:\Program Files\TinyDictate\tinydictate.exe"));
        assert_eq!(cmd, r#""C:\Program Files\TinyDictate\tinydictate.exe" --hidden"#);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_launch_agent_plist_is_valid_xml_and_escaped() {
        let args = vec![
            "/Users/test/A&B <dir>/TinyDictate.app/Contents/MacOS/tinydictate".to_string(),
            "--hidden".to_string(),
        ];
        let xml = platform::build_launch_agent_plist("com.tinydictate.app.autostart", &args);
        assert!(xml.contains("A&amp;B &lt;dir&gt;"), "символы пути XML-экранированы");
        assert!(xml.contains("<string>--hidden</string>"), "при входе передаётся --hidden");
        assert!(xml.contains("<key>RunAtLoad</key>"), "RunAtLoad включён");
        assert!(xml.contains("com.tinydictate.app.autostart"));
    }
}
