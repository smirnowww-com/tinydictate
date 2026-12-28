use crate::audio::{MicCapture, TARGET_RATE, LinearResampler};
use crate::models::{ModelPaths, model_paths};
use crate::text::words_to_text;
use anyhow::{Context, Result, anyhow};
use std::path::Path;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tinyasr::{Event, Models, Options, Session};

pub enum WorkerCmd {
    LoadModels,
    StartRecording { lang: String, hotwords: Vec<String> },
    StopRecording,
    Shutdown,
}

#[derive(Debug)]
pub enum WorkerEvent {
    ModelsLoading,
    ModelsLoaded { langs: Vec<String> },
    ModelsError(String),
    RecordingStarted,
    LiveText { text: String },
    Finishing,
    DictationFinished { text: String },
    Error(String),
}

pub fn spawn_worker() -> (mpsc::Sender<WorkerCmd>, mpsc::Receiver<WorkerEvent>, JoinHandle<()>) {
    let (cmd_tx, cmd_rx) = mpsc::channel::<WorkerCmd>();
    let (ev_tx, ev_rx) = mpsc::channel::<WorkerEvent>();

    let handle = std::thread::spawn(move || {
        let mut models: Option<Models> = None;
        while let Ok(cmd) = cmd_rx.recv() {
            match cmd {
                WorkerCmd::Shutdown => break,
                WorkerCmd::LoadModels => {
                    let _ = ev_tx.send(WorkerEvent::ModelsLoading);
                    let paths = model_paths();
                    match load_models_from(&paths) {
                        Ok(m) => {
                            let langs = m.langs().iter().map(|s| s.to_string()).collect();
                            models = Some(m);
                            let _ = ev_tx.send(WorkerEvent::ModelsLoaded { langs });
                        }
                        Err(e) => {
                            models = None;
                            let _ = ev_tx.send(WorkerEvent::ModelsError(format!("{e:#}")));
                        }
                    }
                }
                WorkerCmd::StartRecording { lang, hotwords } => {
                    if let Some(ref m) = models {
                        run_live_session(m, &lang, &hotwords, &cmd_rx, &ev_tx);
                    } else {
                        let _ = ev_tx.send(WorkerEvent::Error("Модели ещё не загружены".to_string()));
                    }
                }
                WorkerCmd::StopRecording => {}
            }
        }
    });

    (cmd_tx, ev_rx, handle)
}

pub fn load_models_from(paths: &ModelPaths) -> Result<Models> {
    let mut m = Models::load_file(&paths.asr, &paths.vad)
        .map_err(|e| anyhow!("Ошибка загрузки модели распознавания: {e}"))?;
    if paths.para.exists() {
        let _ = m.set_para_file(Some(&paths.para));
    }
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(4))
        .unwrap_or(2);
    m.set_threads(threads);
    Ok(m)
}

fn apply_events(
    events: Vec<Event>,
    committed: &mut Vec<tinyasr::Word>,
    partial_open: &mut Vec<tinyasr::Word>,
    partial_tail: &mut Vec<tinyasr::Word>,
) {
    for ev in events {
        match ev {
            Event::Commit(words) => {
                committed.extend(words);
                partial_open.clear();
                partial_tail.clear();
            }
            Event::Replace(words) => {
                *committed = words;
                partial_open.clear();
                partial_tail.clear();
            }
            Event::Partial { open, tail } => {
                *partial_open = open;
                *partial_tail = tail;
            }
            Event::Eou { .. } => {}
        }
    }
}

fn run_live_session(
    models: &Models,
    lang: &str,
    hotwords: &[String],
    cmd_rx: &mpsc::Receiver<WorkerCmd>,
    ev_tx: &mpsc::Sender<WorkerEvent>,
) {
    let mut session = match Session::new(models, lang, Options::default()) {
        Ok(s) => s,
        Err(e) => {
            let _ = ev_tx.send(WorkerEvent::Error(format!("Не удалось создать сессию ({lang}): {e}")));
            return;
        }
    };
    if !hotwords.is_empty() {
        let refs: Vec<&str> = hotwords.iter().map(|s| s.as_str()).collect();
        session.set_context_phrases(&refs, 0.0);
    }

    let (audio_tx, audio_rx) = mpsc::channel::<(Vec<f32>, u32)>();
    let _mic = match MicCapture::start(audio_tx) {
        Ok(m) => m,
        Err(e) => {
            let _ = ev_tx.send(WorkerEvent::Error(format!("Микрофон: {e:#}")));
            return;
        }
    };

    let _ = ev_tx.send(WorkerEvent::RecordingStarted);
    let mut resampler: Option<LinearResampler> = None;
    let mut committed: Vec<tinyasr::Word> = Vec::new();
    let mut partial_open: Vec<tinyasr::Word> = Vec::new();
    let mut partial_tail: Vec<tinyasr::Word> = Vec::new();
    let mut last_sent_text = String::new();
    let mut stop_requested = false;
    let deadline = Instant::now();

    loop {
        for cmd in cmd_rx.try_iter() {
            match cmd {
                WorkerCmd::StopRecording | WorkerCmd::Shutdown => stop_requested = true,
                WorkerCmd::StartRecording { .. } => {}
                WorkerCmd::LoadModels => {}
            }
        }

        let mut incoming: Vec<(Vec<f32>, u32)> = Vec::new();
        if !stop_requested {
            match audio_rx.recv_timeout(Duration::from_millis(30)) {
                Ok(first) => {
                    incoming.push(first);
                    incoming.extend(audio_rx.try_iter().take(32));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => stop_requested = true,
            }
        } else {
            // Все уже отправленные в канал порции аудио должны попасть в финальный проход.
            incoming.extend(audio_rx.try_iter());
        }

        let mut audio_dirty = false;
        for (chunk, rate) in incoming {
            if chunk.is_empty() {
                continue;
            }
            if resampler.is_none() || resampler.as_ref().unwrap().from_rate() != rate {
                resampler = Some(LinearResampler::new(rate));
            }
            let pcm16k = resampler.as_mut().unwrap().push(&chunk);
            if !pcm16k.is_empty() {
                let events = session.push(&pcm16k);
                apply_events(events, &mut committed, &mut partial_open, &mut partial_tail);
                audio_dirty = true;
            }
        }

        if audio_dirty {
            let mut all = committed.clone();
            all.extend_from_slice(&partial_open);
            all.extend_from_slice(&partial_tail);
            let text = words_to_text(&all);
            if text != last_sent_text {
                last_sent_text = text.clone();
                let _ = ev_tx.send(WorkerEvent::LiveText { text });
            }
        }

        if stop_requested {
            // Дообрабатываем остаток в ресемплере на всякий случай.
            if let Some(ref mut r) = resampler {
                let tail = r.push(&[0.0, 0.0, 0.0]);
                if !tail.is_empty() {
                    let events = session.push(&tail);
                    apply_events(events, &mut committed, &mut partial_open, &mut partial_tail);
                }
            }
            let _ = ev_tx.send(WorkerEvent::Finishing);
            let events = session.finish();
            apply_events(events, &mut committed, &mut partial_open, &mut partial_tail);
            let text = words_to_text(&committed);
            let _ = ev_tx.send(WorkerEvent::DictationFinished { text });
            break;
        }

        // Страховка от зависания, если что-то пошло не так.
        if deadline.elapsed() > Duration::from_secs(60 * 60) {
            break;
        }
    }
}

/// Офлайн-распознавание готового WAV-файла (для CLI и проверки качества).
pub fn transcribe_wav(models: &Models, wav_path: &Path, lang: &str) -> Result<(String, Duration)> {
    let mut reader = hound::WavReader::open(wav_path)
        .with_context(|| format!("Не удалось открыть WAV {}", wav_path.display()))?;
    let spec = reader.spec();
    let channels = spec.channels.max(1) as usize;

    let mono: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => {
            let samples: Vec<f32> = reader
                .samples::<f32>()
                .map(|s| s.unwrap_or(0.0))
                .collect();
            samples
                .chunks(channels)
                .map(|f| f.iter().sum::<f32>() / channels as f32)
                .collect()
        }
        hound::SampleFormat::Int => {
            let denom = (1u64 << (spec.bits_per_sample.saturating_sub(1))) as f32;
            let samples: Vec<f32> = reader
                .samples::<i32>()
                .map(|s| s.unwrap_or(0) as f32 / denom.max(1.0))
                .collect();
            samples
                .chunks(channels)
                .map(|f| f.iter().sum::<f32>() / channels as f32)
                .collect()
        }
    };

    let pcm16k = if spec.sample_rate == TARGET_RATE {
        mono
    } else {
        tinyasr::lid::resample(&mono, spec.sample_rate, TARGET_RATE)
    };

    let t0 = Instant::now();
    let mut session = Session::new(models, lang, Options::default())
        .map_err(|e| anyhow!("Session error: {e}"))?;
    let mut committed = Vec::new();
    let mut po = Vec::new();
    let mut pt = Vec::new();
    let chunk = (TARGET_RATE as usize) / 4;
    for part in pcm16k.chunks(chunk) {
        let ev = session.push(part);
        apply_events(ev, &mut committed, &mut po, &mut pt);
    }
    let ev = session.finish();
    apply_events(ev, &mut committed, &mut po, &mut pt);
    Ok((words_to_text(&committed), t0.elapsed()))
}
