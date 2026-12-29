pub mod app;
pub mod audio;
pub mod hotkey;
pub mod inject;
pub mod models;
pub mod text;
pub mod tray;
pub mod worker;

use eframe::egui;

pub fn run_gui() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("TinyDictate")
            .with_inner_size([780.0, 680.0])
            .with_min_inner_size([680.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "TinyDictate",
        options,
        Box::new(|_cc| Ok(Box::new(app::TinyDictateApp::new()))),
    )
}
