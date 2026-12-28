use anyhow::{Context, Result, anyhow};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, Stream};
use std::sync::mpsc;

pub const TARGET_RATE: u32 = 16_000;

/// Потоковый линейный ресемплер с непрерывной фазой:
/// не теряет сэмплы на стыках аудио-чанков от микрофона.
pub struct LinearResampler {
    from_rate: u32,
    step: f64,
    pos: f64,
    buf: Vec<f32>,
}

impl LinearResampler {
    pub fn new(from_rate: u32) -> Self {
        Self {
            from_rate,
            step: from_rate.max(1) as f64 / TARGET_RATE as f64,
            pos: 0.0,
            buf: Vec::with_capacity(4096),
        }
    }

    pub fn from_rate(&self) -> u32 {
        self.from_rate
    }

    pub fn push(&mut self, input: &[f32]) -> Vec<f32> {
        self.buf.extend_from_slice(input);
        let mut out = Vec::with_capacity((input.len() as f64 / self.step) as usize + 2);
        if self.buf.len() < 2 {
            return out;
        }
        while self.pos + 1.0 < self.buf.len() as f64 {
            let i = self.pos as usize;
            let frac = (self.pos - i as f64) as f32;
            let s = self.buf[i] * (1.0 - frac) + self.buf[i + 1] * frac;
            out.push(s.clamp(-1.0, 1.0));
            self.pos += self.step;
        }
        let drop_n = self.pos.floor() as usize;
        if drop_n > 0 && drop_n <= self.buf.len() {
            self.buf.drain(..drop_n);
            self.pos -= drop_n as f64;
        }
        out
    }
}

fn interleaved_to_mono_f32<T>(data: &[T], channels: usize) -> Vec<f32>
where
    f32: FromSample<T>,
    T: Copy,
{
    if channels <= 1 {
        return data.iter().map(|&s| f32::from_sample(s)).collect();
    }
    data.chunks_exact(channels)
        .map(|frame| {
            let sum: f32 = frame.iter().map(|&s| f32::from_sample(s)).sum();
            sum / channels as f32
        })
        .collect()
}

/// Захват микрофона: запускает поток и отправляет моно-кадры `Vec<f32>` в канал.
/// Стрим живёт, пока жив `MicCapture`; при `drop` запись останавливается.
pub struct MicCapture {
    stream: Stream,
}

impl MicCapture {
    pub fn start(sample_tx: mpsc::Sender<(Vec<f32>, u32)>) -> Result<Self> {
        let host = cpal::default_host();
        let device = host
            .default_input_device()
            .context("Микрофон по умолчанию не найден (проверьте разрешение Микрофон и подключение устройства)")?;
        let supported = device
            .default_input_config()
            .context("Не удалось получить настройки микрофона")?;

        let channels = supported.channels() as usize;
        let rate = supported.sample_rate();
        let stream_config: cpal::StreamConfig = supported.clone().into();
        let err_fn = |e| eprintln!("Ошибка аудиопотока: {e}");

        macro_rules! build_stream {
            ($t:ty) => {{
                let tx = sample_tx.clone();
                device.build_input_stream::<$t, _, _>(
                    stream_config.clone(),
                    move |data: &[$t], _| {
                        let mono = interleaved_to_mono_f32::<$t>(data, channels);
                        let _ = tx.send((mono, rate));
                    },
                    err_fn,
                    None,
                )?
            }};
        }

        let stream = match supported.sample_format() {
            SampleFormat::F32 => build_stream!(f32),
            SampleFormat::I16 => build_stream!(i16),
            SampleFormat::U16 => build_stream!(u16),
            SampleFormat::I32 => build_stream!(i32),
            SampleFormat::U32 => build_stream!(u32),
            SampleFormat::I8 => build_stream!(i8),
            other => return Err(anyhow!("Неподдерживаемый формат сэмплов микрофона: {other:?}")),
        };

        stream.play().context("Не удалось запустить запись с микрофона")?;
        Ok(Self { stream })
    }
}

impl Drop for MicCapture {
    fn drop(&mut self) {
        let _ = self.stream.pause();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_to_16k_continuously() {
        let mut r = LinearResampler::new(48_000);
        // Синусоида 440 Гц 1 секунда, подаём кусками по 317 сэмплов (не кратно 3).
        let full: Vec<f32> = (0..48_000)
            .map(|i| ((2.0 * std::f32::consts::PI * 440.0 * i as f32) / 48_000.0).sin())
            .collect();
        let mut out = Vec::new();
        for chunk in full.chunks(317) {
            out.extend(r.push(chunk));
        }
        // Ожидаем ~16000 сэмплов (линейная интерполяция не требует крайнего +1).
        assert!(out.len() >= 15_998 && out.len() <= 16_002, "got {}", out.len());
        // Амплитуда 440 Гц должна сохраниться близко к 1.
        let peak = out[2000..14000].iter().fold(0.0f32, |a, &b| a.max(b.abs()));
        assert!(peak > 0.98, "peak = {peak}");
    }
}
