pub mod app;
pub mod autostart;
pub mod audio;
pub mod hotkey;
pub mod hud;
pub mod icons;
pub mod inject;
pub mod models;
pub mod platform;
pub mod text;
pub mod tray;
pub mod worker;

use eframe::egui;

pub fn run_gui() -> eframe::Result {
    // --hidden передаётся из автозапуска (и доступен вручную из командной строки):
    // окно сразу создаётся скрытым, а работа идёт через значок трея / строки меню.
    let args: Vec<String> = std::env::args().collect();
    let start_hidden = autostart::wants_hidden_start(&args);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("TinyDictate")
            .with_inner_size([880.0, 706.0])
            .with_min_inner_size([680.0, 560.0])
            .with_visible(!start_hidden)
            .with_icon(crate::icons::window_icon_data()),
        ..Default::default()
    };

    eframe::run_native(
        "TinyDictate",
        options,
        Box::new(|cc| {
            crate::app::apply_theme(&cc.egui_ctx);
            let win = cc.winit_window().cloned();
            let minimized_reader: std::sync::Arc<dyn Fn() -> Option<bool> + Send + Sync> =
                std::sync::Arc::new(move || win.as_ref().and_then(|w| w.is_minimized()));
            Ok(Box::new(app::TinyDictateApp::new(start_hidden, minimized_reader)))
        }),
    )
}
