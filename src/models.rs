use anyhow::{Context, Result, anyhow};
use flate2::read::GzDecoder;
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

/// Официальные модели из репозитория HuggingFace правообладателя (TelegramMessenger).
/// Лицензия моделей: GPL-3.0.
pub const HF_MODELS_BASE: &str = "https://huggingface.co/TelegramMessenger/TinyASR/resolve/main/models";
pub const HF_PAGE_URL: &str = "https://huggingface.co/TelegramMessenger/TinyASR";

struct ModelFile {
    gz_name: &'static str,
    raw_name: &'static str,
    /// Ожидаемый размер сжатого файла в байтах (для проверки полноты скачивания).
    expected_gz_bytes: u64,
    /// Точный размер распакованной модели в байтах (защита от битых файлов на диске).
    expected_raw_bytes: u64,
}

const FILES: &[ModelFile] = &[
    ModelFile {
        gz_name: "en-ru-uk.tzf.gz",
        raw_name: "en-ru-uk.tzf",
        expected_gz_bytes: 33_400_935,
        expected_raw_bytes: 38_257_705,
    },
    ModelFile {
        gz_name: "silero_vad.onnx.gz",
        raw_name: "silero_vad.onnx",
        expected_gz_bytes: 1_936_861,
        expected_raw_bytes: 2_204_103,
    },
    ModelFile {
        gz_name: "tinypar.tpar.gz",
        raw_name: "tinypar.tpar",
        expected_gz_bytes: 714_826,
        expected_raw_bytes: 809_036,
    },
];

fn is_model_intact(path: &Path, expected_bytes: u64) -> bool {
    path.metadata().map(|m| m.len() == expected_bytes).unwrap_or(false)
}

#[derive(Clone, Debug)]
pub struct ModelPaths {
    pub asr: PathBuf,
    pub vad: PathBuf,
    pub para: PathBuf,
}

pub fn models_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(std::env::temp_dir)
        .join("TinyDictate")
        .join("models")
}

pub fn model_paths() -> ModelPaths {
    let dir = models_dir();
    ModelPaths {
        asr: dir.join("en-ru-uk.tzf"),
        vad: dir.join("silero_vad.onnx"),
        para: dir.join("tinypar.tpar"),
    }
}

pub fn models_ready() -> bool {
    let dir = models_dir();
    FILES.iter().all(|mf| is_model_intact(&dir.join(mf.raw_name), mf.expected_raw_bytes))
}

pub struct DownloadProgress {
    pub stage: String,
    pub file_bytes: u64,
    pub file_total: u64,
    pub overall_fraction: f32,
    pub done: bool,
    pub error: Option<String>,
}

/// Скачивает модели с HuggingFace. Если `force == false`, пропускает файлы,
/// у которых размер на диске точно совпадает с эталонным; при `force == true`
/// перекачивает всё заново (для кнопки «Повторить скачивание» после ошибки).
pub fn download_models(ev_tx: mpsc::Sender<DownloadProgress>, force: bool) -> Result<()> {
    let dir = models_dir();
    fs::create_dir_all(&dir).context("Не удалось создать папку моделей")?;

    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(900))
        .user_agent("TinyDictate/0.1 (GPL-3.0; on-device ASR shell)")
        .build()
        .context("Не удалось создать HTTP-клиент")?;

    let total_all: u64 = FILES.iter().map(|f| f.expected_gz_bytes).sum();
    let mut completed_before: u64 = 0;

    for mf in FILES {
        let raw_path = dir.join(mf.raw_name);
        if !force && is_model_intact(&raw_path, mf.expected_raw_bytes) {
            completed_before += mf.expected_gz_bytes;
            continue;
        }

        let gz_tmp = dir.join(format!("{}.part", mf.gz_name));
        let url = format!("{}/{}", HF_MODELS_BASE, mf.gz_name);

        let send_progress = |bytes: u64, stage: &str, done: bool| {
            let overall = ((completed_before + bytes) as f32 / total_all as f32).min(1.0);
            let _ = ev_tx.send(DownloadProgress {
                stage: stage.to_string(),
                file_bytes: bytes,
                file_total: mf.expected_gz_bytes,
                overall_fraction: overall,
                done,
                error: None,
            });
        };

        send_progress(0, &format!("Скачивание {}…", mf.gz_name), false);

        let mut resp = client.get(&url).send().context("Ошибка сети при скачивании модели")?;
        if !resp.status().is_success() {
            return Err(anyhow!("Сервер вернул ошибку HTTP {} для {}", resp.status(), url));
        }
        let server_len = resp.content_length();
        let expected = server_len.unwrap_or(mf.expected_gz_bytes);

        {
            let file = File::create(&gz_tmp).context("Не удалось создать временный файл модели")?;
            let mut writer = BufWriter::new(file);
            let mut buf = [0u8; 65_536];
            let mut written: u64 = 0;
            loop {
                let n = resp.read(&mut buf).context("Обрыв при скачивании модели")?;
                if n == 0 {
                    break;
                }
                writer.write_all(&buf[..n])?;
                written += n as u64;
                send_progress(written, &format!("Скачивание {}…", mf.gz_name), false);
            }
            writer.flush()?;
            if written < 1024 || (server_len.is_some() && written != expected) {
                let _ = fs::remove_file(&gz_tmp);
                return Err(anyhow!("Файл {} скачался не полностью ({written} байт)", mf.gz_name));
            }
        }

        send_progress(expected, &format!("Распаковка {}…", mf.raw_name), false);
        let raw_tmp = dir.join(format!("{}.tmp", mf.raw_name));
        let unpack_result = (|| -> Result<()> {
            let gz_file = File::open(&gz_tmp)?;
            let mut decoder = GzDecoder::new(gz_file);
            let mut out = BufWriter::new(File::create(&raw_tmp)?);
            std::io::copy(&mut decoder, &mut out).context("Не удалось распаковать модель (.gz повреждён)")?;
            out.flush()?;
            drop(out);
            if !is_model_intact(&raw_tmp, mf.expected_raw_bytes) {
                let got = raw_tmp.metadata().map(|m| m.len()).unwrap_or(0);
                return Err(anyhow!(
                    "Распакованный файл {} имеет размер {got} вместо ожидаемого {} — файл повреждён",
                    mf.raw_name,
                    mf.expected_raw_bytes
                ));
            }
            Ok(())
        })();
        if let Err(e) = unpack_result {
            let _ = fs::remove_file(&raw_tmp);
            let _ = fs::remove_file(&gz_tmp);
            return Err(e);
        }
        // На Windows rename поверх существующего файла может не пройти — удаляем старый заранее.
        if raw_path.exists() {
            fs::remove_file(&raw_path).context("Не удалось заменить повреждённый файл модели (закрыт другой программой?)")?;
        }
        fs::rename(&raw_tmp, &raw_path).context("Не удалось сохранить модель")?;
        let _ = fs::remove_file(&gz_tmp);

        completed_before += mf.expected_gz_bytes;
    }

    let _ = ev_tx.send(DownloadProgress {
        stage: "Модели скачаны и распакованы".to_string(),
        file_bytes: total_all,
        file_total: total_all,
        overall_fraction: 1.0,
        done: true,
        error: None,
    });
    Ok(())
}
