//! Единое место для иконок приложения (трей, окно, индикатор записи).
//!
//! Чтобы поменять логотип, править код НЕ нужно:
//! 1. Замените `src/assets/icon.svg` (цветной значок с квадратом) и при желании
//!    `src/assets/icon-macos-template.svg` (силуэт символа для строки меню macOS).
//! 2. Запустите `python3 scripts/generate-icon-assets.py`.
//! 3. Пересоберите приложение. Все размеры и пути собраны здесь и в этом скрипте.

/// Размер иконки окна/панели задач (RGBA байты).
pub const APP_ICON_SIZE: u32 = 128;
/// Цветная иконка трея Windows (RGBA).
pub const TRAY_WIN_SIZE: u32 = 32;
/// Монохромный шаблон строки меню macOS (альфа — форма символа, RGB не важен).
pub const TRAY_MAC_SIZE: u32 = 64;
/// Размер глифа микрофона для кнопки в главном окне (RGBA).
pub const MIC_GLYPH_SIZE: u32 = 256;

const APP_ICON_RGBA: &[u8] = include_bytes!("assets/app-icon-128.rgba");
const MIC_GLYPH_RGBA: &[u8] = include_bytes!("assets/mic-glyph-256.rgba");
#[cfg(any(target_os = "windows", test))]
const TRAY_WIN_RGBA: &[u8] = include_bytes!("assets/tray-win-32.rgba");
#[cfg(any(target_os = "macos", test))]
const TRAY_MAC_RGBA: &[u8] = include_bytes!("assets/tray-mac-64.rgba");

/// Иконка для `egui::IconData` (заголовок окна, панель задач и Alt+Tab в Windows, Dock в fallback-режиме).
pub fn window_icon_data() -> egui::IconData {
    egui::IconData {
        rgba: APP_ICON_RGBA.to_vec(),
        width: APP_ICON_SIZE,
        height: APP_ICON_SIZE,
    }
}

/// RGBA-пиксели глифа микрофона для кнопки записи в окне.
pub fn mic_glyph_rgba() -> &'static [u8] {
    MIC_GLYPH_RGBA
}

/// Пиксели и размер для иконки трея под текущую ОС.
/// На macOS `tray-icon` вызывает `with_icon_templated`, поэтому важна только альфа-маска символа.
pub fn tray_rgba_and_size() -> (Vec<u8>, u32) {
    #[cfg(target_os = "macos")]
    {
        (TRAY_MAC_RGBA.to_vec(), TRAY_MAC_SIZE)
    }
    #[cfg(target_os = "windows")]
    {
        (TRAY_WIN_RGBA.to_vec(), TRAY_WIN_SIZE)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        (TRAY_WIN_RGBA.to_vec(), TRAY_WIN_SIZE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icon_buffers_match_declared_sizes() {
        assert_eq!(APP_ICON_RGBA.len(), (APP_ICON_SIZE * APP_ICON_SIZE * 4) as usize);
        assert_eq!(MIC_GLYPH_RGBA.len(), (MIC_GLYPH_SIZE * MIC_GLYPH_SIZE * 4) as usize);
        assert_eq!(TRAY_WIN_RGBA.len(), (TRAY_WIN_SIZE * TRAY_WIN_SIZE * 4) as usize);
        assert_eq!(TRAY_MAC_RGBA.len(), (TRAY_MAC_SIZE * TRAY_MAC_SIZE * 4) as usize);

        let win = window_icon_data();
        assert_eq!(win.rgba.len(), (win.width * win.height * 4) as usize);
        // У квадратного значка центральная часть непрозрачна.
        let center = (64 * APP_ICON_SIZE + 64) as usize * 4;
        assert_eq!(APP_ICON_RGBA[center + 3], 255);
        assert_eq!(APP_ICON_RGBA[3], 0, "угол за пределами скруглённого квадрата прозрачен");
    }
}
