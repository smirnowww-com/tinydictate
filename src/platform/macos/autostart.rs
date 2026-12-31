//! Автозапуск macOS: пользовательский LaunchAgent в ~/Library/LaunchAgents.

use crate::autostart::{Status, build_launch_agent_plist, classify_macos_plist};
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

pub(crate) fn status() -> Result<Status, String> {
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

pub(crate) fn set_enabled(enable: bool) -> Result<(), String> {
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
