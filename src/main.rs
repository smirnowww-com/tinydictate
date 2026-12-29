#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
fn main() {
    if let Err(e) = tinydictate::run_gui() {
        eprintln!("Ошибка запуска интерфейса: {e}");
        std::process::exit(1);
    }
}
