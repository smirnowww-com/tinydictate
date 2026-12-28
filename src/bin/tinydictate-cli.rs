use std::path::PathBuf;
use tinydictate::models::{model_paths, models_ready};
use tinydictate::worker::{load_models_from, transcribe_wav};

/// Консольная проверка движка без GUI:
/// cargo run --release --bin tinydictate-cli -- path/to/audio.wav ru
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Использование: tinydictate-cli <audio.wav> [язык: ru|en|uk]");
        std::process::exit(2);
    }
    let wav = PathBuf::from(&args[1]);
    let lang = args.get(2).map(|s| s.as_str()).unwrap_or("ru");

    if !models_ready() {
        eprintln!(
            "Модели не найдены. Сначала скачайте их через приложение или положите в {:?}",
            model_paths()
        );
        std::process::exit(1);
    }

    eprintln!("Загрузка моделей…");
    let models = match load_models_from(&model_paths()) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(1);
        }
    };
    eprintln!("Языки модели: {:?}", models.langs());

    match transcribe_wav(&models, &wav, lang) {
        Ok((text, elapsed)) => {
            println!("{text}");
            eprintln!("Время распознавания: {:.2} с", elapsed.as_secs_f64());
        }
        Err(e) => {
            eprintln!("Ошибка распознавания: {e:#}");
            std::process::exit(1);
        }
    }
}
