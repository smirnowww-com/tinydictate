//! Индикатор записи поверх экрана: микрофон с нашим логотипом внутри капсулы и пульс бордера.
//!
//! Анимация (выбор Макса):
//! - Анимация — пульс мятного кольца по контуру скруглённого квадрата с постоянным ритмом
//!   (16 кадров по ~65 мс ≈ 1,04 с на цикл). НЕ зависит от громкости голоса.
//! - Анимация идёт только пока идёт речь/распознавание слов (`LiveText` обновлялся недавно,
//!   окно удержания `SPEECH_HOLD_MS`). В тишине окно переключается на кадр 0 (чистый значок
//!   без кольца) и больше не перерисовывается — нулевая нагрузка в простое.
//!
//! Принцип «не сломать текущий функционал»:
//! - Окно создаётся ОДИН раз скрытым, дальше только показывается/прячется — без пересоздания.
//! - Окно НИКОГДА не активирует TinyDictate и НЕ забирает фокус клавиатуры:
//!   * macOS: бордерлесс `NSWindow` без права стать key-window, показ через `orderFrontRegardless`,
//!     смена кадра — только `setImage:` у `NSImageView` (окно не трогает фокус/уровень/позицию),
//!     клики сквозные (`ignoresMouseEvents`), `hidesOnDeactivate = false`.
//!   * Windows: `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED`,
//!     показ через `SW_SHOWNOACTIVATE` + `SetWindowPos(... SWP_NOACTIVATE)`, смена кадра — только
//!     обновление пикселей слоистого окна (`UpdateLayeredWindow` с `pptdst = NULL`, позиция не меняется).
//! - Перед захватом цели вставки (`stop_recording` -> `capture_focus_target`) иконка принудительно скрывается.

/// Индикатор включён по умолчанию; в окне настроек есть галочка отключения без пересборки.
pub const HUD_ENABLED_BY_DEFAULT: bool = true;
/// Сколько мс после последнего изменения распознанного текста анимация считается активной.
pub const SPEECH_HOLD_MS: u64 = 1300;
/// Шаг покадровой анимации в мс.
pub const FRAME_INTERVAL_MS: u64 = 65;
/// Всего кадров в цикле пульса (кадр 0 — без кольца, чистый значок для тишины).
pub const HUD_FRAME_COUNT: usize = 16;

/// Сдвиг от центра рабочей области экрана с курсором (0, 0 — ровно по центру).
pub const HUD_OFFSET_X: f64 = 0.0;
pub const HUD_OFFSET_Y: f64 = 0.0;


use crate::platform::current::hud as imp;

/// Чистое правило видимости: индикатор показан только во время активной записи (не финализации).
pub fn should_show_hud(enabled: bool, recording: bool, finishing: bool) -> bool {
    enabled && recording && !finishing
}

/// Речь считается активной (для анимации), если распознанный текст недавно обновлялся.
pub fn is_speech_active(last_text_update: std::time::Instant, now: std::time::Instant, hold: std::time::Duration) -> bool {
    now.saturating_duration_since(last_text_update) <= hold
}

/// Чистый переход номера кадра: в тишине — кадр 0 (без кольца), при анимации — следующий по кругу по таймеру.
fn next_frame(current: usize, animate: bool, tick_due: bool) -> usize {
    if !animate {
        0
    } else if tick_due {
        (current + 1) % HUD_FRAME_COUNT
    } else {
        current
    }
}

pub struct RecordingHud {
    window: Option<imp::HudWindow>,
    is_shown: bool,
    frame_idx: usize,
    last_frame_at: std::time::Instant,
}

impl RecordingHud {
    /// Создаёт нативное окно скрытым. Если создание не удалось — приложение работает как раньше без индикатора.
    pub fn new() -> Self {
        Self {
            window: imp::HudWindow::create(),
            is_shown: false,
            frame_idx: 0,
            last_frame_at: std::time::Instant::now(),
        }
    }

    /// Синхронизирует показ и кадр анимации. В неизменном состоянии не дёргает нативное окно лишний раз.
    pub fn sync(&mut self, visible: bool, animate: bool) {
        let Some(w) = self.window.as_ref() else {
            self.is_shown = visible;
            return;
        };

        if !visible {
            if self.is_shown {
                w.hide();
                self.is_shown = false;
            }
            if self.frame_idx != 0 {
                self.frame_idx = 0;
                w.apply_frame(0);
            }
            return;
        }

        if !self.is_shown {
            // Перед показом гарантируем чистый статичный кадр (без кольца).
            self.frame_idx = 0;
            w.apply_frame(0);
            w.show_centered();
            self.is_shown = true;
            self.last_frame_at = std::time::Instant::now();
            return;
        }

        let tick_due = self.last_frame_at.elapsed() >= std::time::Duration::from_millis(FRAME_INTERVAL_MS);
        let next = next_frame(self.frame_idx, animate, tick_due);
        if next != self.frame_idx {
            self.frame_idx = next;
            w.apply_frame(next);
        }
        if animate && tick_due {
            self.last_frame_at = std::time::Instant::now();
        }
    }

    /// Принудительно скрывает индикатор немедленно (вызывается ДО захвата цели вставки при остановке).
    pub fn hide_now(&mut self) {
        if let Some(w) = self.window.as_ref() {
            w.hide();
            if self.frame_idx != 0 {
                self.frame_idx = 0;
                w.apply_frame(0);
            }
        }
        self.is_shown = false;
    }
}

impl Default for RecordingHud {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for RecordingHud {
    fn drop(&mut self) {
        self.hide_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn hud_visibility_only_during_active_recording() {
        assert!(should_show_hud(true, true, false));
        assert!(!should_show_hud(true, true, true), "во время финального распознавания иконка уже не показывается");
        assert!(!should_show_hud(true, false, false), "после остановки иконка скрыта");
        assert!(!should_show_hud(false, true, false), "галочка отключения выключает индикатор даже при записи");
    }

    #[test]
    fn speech_animation_stops_after_hold_window() {
        let now = Instant::now();
        let hold = Duration::from_millis(SPEECH_HOLD_MS);
        assert!(is_speech_active(now, now, hold), "только что распознано слово — анимация идёт");
        assert!(is_speech_active(now, now + Duration::from_millis(SPEECH_HOLD_MS), hold));
        assert!(
            !is_speech_active(now, now + Duration::from_millis(SPEECH_HOLD_MS + 1), hold),
            "после окна удержания — тишина, анимация стоит"
        );
    }

    #[test]
    fn frame_state_static_in_silence_and_cycles_in_speech() {
        assert_eq!(next_frame(9, false, true), 0, "при остановке анимации сразу возвращаемся на статичный кадр 0");
        assert_eq!(next_frame(9, false, false), 0);
        assert_eq!(next_frame(5, true, false), 5, "между тиками таймера кадр не меняется");
        assert_eq!(next_frame(5, true, true), 6, "по таймеру кадр двигается вперёд");
        assert_eq!(next_frame(HUD_FRAME_COUNT - 1, true, true), 0, "после последнего кадра цикл идёт с начала");
    }
}

