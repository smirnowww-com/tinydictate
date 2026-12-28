use anyhow::{Context, Result, anyhow};
use arboard::Clipboard;
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::time::Duration;

/// На macOS требуется разрешение «Универсальный доступ» (Accessibility).
/// Вызов с `open_prompt = true` показывает системное окно запроса прав.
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

/// Показывает сам .app-бандл в Finder — удобно перетащить его в список Accessibility.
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

/// Подменяет буфер обмена текстом, эмулирует Cmd+V (macOS) или Ctrl+V (Windows)
/// в активное поле ввода, затем восстанавливает прежнее содержимое буфера.
pub fn paste_text_into_active_field(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let mut clipboard = Clipboard::new().map_err(|e| anyhow!("Не удалось открыть буфер обмена: {e}"))?;
    let previous = clipboard.get_text().ok();

    clipboard
        .set_text(text.to_owned())
        .map_err(|e| anyhow!("Не удалось записать в буфер обмена: {e}"))?;

    std::thread::sleep(Duration::from_millis(180));

    let mut enigo = Enigo::new(&Settings::default())
        .map_err(|e| anyhow!("Нет права на эмуляцию клавиатуры (на macOS включите Универсальный доступ): {e}"))?;

    #[cfg(target_os = "macos")]
    let modifier = Key::Meta;
    #[cfg(not(target_os = "macos"))]
    let modifier = Key::Control;

    let res = (|| -> Result<()> {
        enigo.key(modifier, Direction::Press).context("key press modifier")?;
        std::thread::sleep(Duration::from_millis(35));
        #[cfg(target_os = "macos")]
        {
            // kVK_ANSI_V (9) — физическая клавиша V, работает и при русской раскладке.
            enigo.raw(9, Direction::Click).context("key V (macOS)")?;
        }
        #[cfg(windows)]
        {
            // Key::V -> VK_V -> системный скан-код V. Не использовать enigo.raw(0x56):
            // на Windows raw() принимает скан-код (0x2F), а не виртуальный код 0x56!
            enigo.key(Key::V, Direction::Click).context("key V (Windows)")?;
        }
        std::thread::sleep(Duration::from_millis(35));
        enigo.key(modifier, Direction::Release).context("key release modifier")?;
        Ok(())
    })();
    if res.is_err() {
        let _ = enigo.key(modifier, Direction::Release);
    }
    res?;

    // Ждём, пока целевое приложение обработает вставку из буфера.
    std::thread::sleep(Duration::from_millis(400));
    if let Some(old) = previous {
        let _ = clipboard.set_text(old);
    }
    Ok(())
}

pub fn copy_to_clipboard(text: &str) -> Result<()> {
    let mut cb = Clipboard::new().map_err(|e| anyhow!("Буфер обмена: {e}"))?;
    cb.set_text(text.to_owned()).map_err(|e| anyhow!("Буфер обмена: {e}"))?;
    Ok(())
}
