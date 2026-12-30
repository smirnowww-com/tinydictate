use crate::platform::current::inject as platform;
use arboard::Clipboard;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Ошибка или отмена вставки. Различаем «вставка точно не отправлена» и «команда вставки
/// уже отправлена, но старый буфер обмена восстановить не удалось».
#[derive(Debug, Clone, PartialEq)]
pub enum PasteError {
    /// Клавиша вставки (V) точно не была отправлена.
    NotSent(String),
    /// Сочетание вставки было отправлено (либо исход нажатия V неизвестен), но снимок буфера восстановить не удалось.
    SentBufferNotRestored(String),
}

impl PasteError {
    pub fn not_sent(msg: impl Into<String>) -> Self {
        Self::NotSent(msg.into())
    }

    /// Сообщение для пользователя в UI. Никогда не предлагает считать буфер «уже скопированным» —
    /// при отмене предлагает явную кнопку «Копировать результат», при сбое восстановления после отправки
    /// предупреждает, чтобы не вставлять текст повторно, не проверив буфер.
    pub fn user_message(&self, is_auto: bool) -> String {
        let prefix = if is_auto { "Авто-вставка отменена" } else { "Вставка не выполнена" };
        match self {
            PasteError::NotSent(msg) => format!(
                "{prefix}: {msg}. Текст остался в «Последнем результате» — нажмите «Копировать результат» для ручной вставки."
            ),
            PasteError::SentBufferNotRestored(msg) => format!(
                "Команда вставки уже отправлена, но прежний буфер обмена восстановить не удалось: {msg}. Не вставляйте текст повторно, не проверив буфер обмена — там может остаться распознанный текст или часть старого снимка. Распознанный текст сохранён в «Последнем результате»."
            ),
        }
    }
}

impl fmt::Display for PasteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PasteError::NotSent(m) | PasteError::SentBufferNotRestored(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for PasteError {}

/// Сериализует целиком всю операцию «снимок буфера → подмена → эмуляция → восстановление»,
/// чтобы две быстрые вставки подряд не перезаписывали буфер друг у друга.
static PASTE_MUTEX: Mutex<()> = Mutex::new(());

fn with_paste_lock<F: FnOnce() -> Result<(), PasteError>>(f: F) -> Result<(), PasteError> {
    let _guard = PASTE_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
    f()
}

/// Идентификатор поля, которое было в фокусе в момент остановки диктовки.
/// На macOS — PID приложения + AXUIElement фокусного элемента и его окна;
/// на Windows — PID + HWND активного окна, а фокусный HWND и runtime ID UIA — мягкие дополнения.
#[derive(Clone)]
pub struct FocusTarget(Arc<platform::FocusTargetInner>);

impl fmt::Debug for FocusTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("FocusTarget").field(&self.0.debug_desc()).finish()
    }
}

/// Снимает текущую цель фокуса. Возвращает None, если цель определить нельзя
/// (на macOS нет права Accessibility или неизвестен AX-элемент; на обеих ОС фокус в самой TinyDictate
/// или нет активного окна другого приложения).
pub fn capture_focus_target() -> Option<FocusTarget> {
    platform::capture_focus_target().map(|inner| FocusTarget(Arc::new(inner)))
}

/// Проверяет, что цель всё ещё та же самая. Если текущую цель невозможно надёжно определить —
/// возвращает false (в этом случае автовставка должна быть отменена).
pub fn focus_target_is_current(target: &FocusTarget) -> bool {
    platform::target_is_current(&target.0)
}

pub fn has_accessibility_permission(open_prompt: bool) -> bool {
    platform::has_accessibility_permission(open_prompt)
}

pub fn open_accessibility_settings() {
    platform::open_accessibility_settings();
}

/// Показывает сам .app-бандл в Finder — удобно перетащить его в список разрешений (на macOS).
pub fn reveal_app_in_finder() {
    platform::reveal_app_in_finder();
}

/// Как завершилась ошибка записи временного текста в буфер.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WriteFailKind {
    /// Буфер нами вообще не очищался (снимок неактуален, ошибка подготовки/открытия/очистки).
    Untouched,
    /// Другой клиент изменил буфер, поэтому старый снимок восстанавливать нельзя.
    Superseded,
    /// Буфер начали перезаписывать, но снимок успешно восстановили в той же операции.
    Restored,
    /// Буфер начали перезаписывать и снимок восстановить НЕ удалось.
    RestoreFailed,
}

#[derive(Debug)]
pub struct WriteTextError {
    pub kind: WriteFailKind,
    pub message: String,
}

impl WriteTextError {
    pub fn new(kind: WriteFailKind, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

/// Подтверждение записи нашего временного текста в буфер обмена.
/// macOS владеет буфером по `seq` (`changeCount`); на Windows важна уникальная метка операции `tag`,
/// записанная в отдельном зарегистрированном формате вместе с текстом: она переживает системный
/// синтез CF_TEXT/CF_OEMTEXT/CF_LOCALE, но исчезает при любой новой копии пользователя.
#[derive(Debug, Clone)]
pub struct WriteReceipt {
    // На macOS владение проверяется по `seq`, на Windows — по тексту и метке `tag`.
    #[cfg_attr(windows, allow(dead_code))]
    pub seq: u64,
    // Метка в собственном формате Windows читается только на Windows; на macOS владение по `seq`.
    #[cfg_attr(not(windows), allow(dead_code))]
    pub tag: String,
}

type EmulateFn<'a> = &'a mut dyn FnMut(&dyn Fn() -> bool) -> Result<(), PasteError>;

struct PasteHooks<'a> {
    /// Полный снимок текущего буфера со счётчиком `seq` исходного буфера (или ошибка без записи).
    snapshot: &'a dyn Fn() -> Result<platform::ClipboardSnapshot, PasteError>,
    /// Записывает наш текст, только если снимок актуален (`snap.seq`), и возвращает `WriteReceipt`
    /// (`seq` и уникальная метка операции `tag` для Windows). При сбое после очистки сам пытается восстановить снимок.
    write_text: &'a dyn Fn(&str, &platform::ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError>,
    /// Восстанавливает снимок, только если буфер всё ещё принадлежит этой операции по `receipt`.
    /// Ok(true) — восстановили, Ok(false) — буфер уже изменился пользователем (не трогали), Err — сбой.
    restore: &'a dyn Fn(&platform::ClipboardSnapshot, &WriteReceipt) -> Result<bool, PasteError>,
    /// Проверяет, что в буфере всё ещё наш текст `our_text` и наша запись `receipt`, и возвращает
    /// `Some(seq)` — системный счётчик буфера, снятый **внутри той же сессии проверки** (macOS — `changeCount`,
    /// Windows — `GetClipboardSequenceNumber` внутри `OpenClipboard`); иначе `None`.
    /// macOS дополнительно требует `changeCount == receipt.seq`; Windows — совпадение текста и метки, а не счётчика записи.
    is_ours: &'a dyn Fn(&WriteReceipt, &str) -> Option<u64>,
    /// Мгновенное чтение текущего счётчика буфера БЕЗ `OpenClipboard` (для проверки после запроса фокуса перед V).
    buffer_seq_now: &'a dyn Fn() -> Option<u64>,
    emulate: EmulateFn<'a>,
    sleep: &'a dyn Fn(Duration),
}

fn restore_reporting_error(
    hooks: &PasteHooks<'_>,
    snapshot: &platform::ClipboardSnapshot,
    receipt: &WriteReceipt,
) -> Result<(), String> {
    match (hooks.restore)(snapshot, receipt) {
        Ok(true) => Ok(()),
        Ok(false) => Ok(()), // Буфер изменил пользователь — оставляем его данные в покое.
        Err(e) => Err(e.to_string()),
    }
}

fn paste_text_inner(
    text: &str,
    target_ok: Option<&dyn Fn() -> bool>,
    hooks: &mut PasteHooks<'_>,
) -> Result<(), PasteError> {
    if text.trim().is_empty() {
        return Ok(());
    }
    let is_target_ok = || target_ok.map(|f| f()).unwrap_or(true);

    if !is_target_ok() {
        return Err(PasteError::not_sent(
            "целевое поле сменилось или его нельзя надёжно определить — буфер обмена не менялся",
        ));
    }

    let snapshot = (hooks.snapshot)().map_err(|e| PasteError::not_sent(e.to_string()))?;

    let receipt = match (hooks.write_text)(text, &snapshot) {
        Ok(r) => r,
        Err(e) => {
            let detail = match e.kind {
                WriteFailKind::Untouched | WriteFailKind::Superseded => e.message,
                WriteFailKind::Restored => format!("{} (прежний буфер восстановлен)", e.message),
                WriteFailKind::RestoreFailed => format!(
                    "{}. Буфер НЕ удалось восстановить — проверьте его вручную перед использованием",
                    e.message
                ),
            };
            return Err(PasteError::not_sent(detail));
        }
    };

    // Защита в обе стороны (закрывает и ожидание OpenClipboard, и медленный запрос UIA/AX):
    // 1) Внутри одной сессии проверяем наш текст/метку и снимаем текущий счётчик `sampled_seq`
    //    (сравниваем с НЕДАВНИМ счётчиком, а не с моментом записи — поздний синтез форматов уже учтён).
    // 2) Проверяем целевое поле/окно (фокус проверяется после ожидания буфера).
    // 3) Прямо перед клавишей V сверяем, что счётчик буфера не ушёл от `sampled_seq` за время проверки фокуса.
    //    Если за время UIA/AX-запроса пользователь скопировал новый текст — V не отправляется.
    let can_send_paste = || {
        let Some(sampled_seq) = (hooks.is_ours)(&receipt, text) else {
            return false;
        };
        is_target_ok() && (hooks.buffer_seq_now)() == Some(sampled_seq)
    };

    (hooks.sleep)(Duration::from_millis(60));

    if !can_send_paste() {
        // restore сам сверит счётчик: чужие данные пользователя не затрутся.
        let restore_note = match restore_reporting_error(hooks, &snapshot, &receipt) {
            Ok(()) => String::new(),
            Err(re) => format!(" Кроме того, восстановить снимок не удалось: {re}."),
        };
        return Err(PasteError::not_sent(format!(
            "целевое поле или содержимое буфера обмена изменилось во время подготовки — клавиша вставки не нажималась, новое содержимое буфера сохранено{restore_note}"
        )));
    }

    let key_result = (hooks.emulate)(&can_send_paste);

    // Даём целевому приложению прочитать наш текст (при успехе, отмене и ошибке эмуляции).
    (hooks.sleep)(Duration::from_millis(400));
    let restore_result = restore_reporting_error(hooks, &snapshot, &receipt);

    match (key_result, restore_result) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(re)) => Err(PasteError::SentBufferNotRestored(re)),
        (Err(key_err), Ok(())) => Err(key_err),
        (Err(key_err), Err(re)) => {
            // Если эмулятор явно подтвердил, что клавиша V не отправлялась (NotSent), сохраняем это.
            if matches!(key_err, PasteError::NotSent(_)) {
                Err(PasteError::not_sent(format!("{key_err}. Прежний буфер восстановить не удалось: {re}")))
            } else {
                Err(PasteError::SentBufferNotRestored(re))
            }
        }
    }
}

/// Подменяет буфер обмена текстом, эмулирует Cmd+V / Ctrl+V и восстанавливает полный снимок буфера.
///
/// - `target = Some(...)`: вставка отменяется, если привязанное поле сменилось или его нельзя надёжно определить.
/// - `target = None`: только для ручной кнопки «Вставить в поле (через 3 с)», где пользователь сам выбирает поле.
/// - Владение буфером проверяется до отправки V и перед восстановлением: на macOS по счётчику изменений,
///   на Windows по совпадению текста `CF_UNICODETEXT` И уникальной метки операции в собственном формате
///   (атомарно внутри одной открытой сессии `OpenClipboard` при восстановлении).
/// - На macOS проверки `changeCount` не являются атомарными с последующей записью (возможно малое окно гонки),
///   поэтому это защита от типичных переключений/копирований, а не транзакционная блокировка системного буфера.
/// - Вся операция сериализована через `PASTE_MUTEX`.
pub fn paste_text_into_active_field(text: &str, target: Option<&FocusTarget>) -> Result<(), PasteError> {
    with_paste_lock(|| {
        let target_check: Option<Box<dyn Fn() -> bool + '_>> =
            target.map(|t| Box::new(move || focus_target_is_current(t)) as Box<dyn Fn() -> bool + '_>);
        let mut emulate = |verify: &dyn Fn() -> bool| platform::send_paste_shortcut(verify);

        let is_ours = |r: &WriteReceipt, our_text: &str| platform::is_entry_ours(r, our_text);
        let buffer_seq_now = || platform::clipboard_change_counter();
        let restore = |snap: &platform::ClipboardSnapshot, r: &WriteReceipt| {
            platform::restore_entry(snap, r, text)
        };

        let mut hooks = PasteHooks {
            snapshot: &platform::snapshot_clipboard,
            write_text: &platform::write_clipboard_text,
            restore: &restore,
            is_ours: &is_ours,
            buffer_seq_now: &buffer_seq_now,
            emulate: &mut emulate,
            sleep: &std::thread::sleep,
        };
        paste_text_inner(text, target_check.as_deref(), &mut hooks)
    })
}

pub fn copy_to_clipboard(text: &str) -> Result<(), String> {
    let mut cb = Clipboard::new().map_err(|e| format!("Буфер обмена: {e}"))?;
    cb.set_text(text.to_owned()).map_err(|e| format!("Буфер обмена: {e}"))?;
    Ok(())
}

/// Чистые правила сопоставления фокуса на Windows (отделены от ОС, чтобы тестировать на любой ОС).
/// Кортеж: (pid, hwnd_foreground, hwnd_focus, runtime_id).
/// PID и активное окно обязательны. Если при остановке конкретный контрол / UIA runtime ID был ИЗВЕСТЕН,
/// перед вставкой он обязан остаться известным и совпасть — потеря идентификатора отменяет вставку.
/// Мягкая проверка только по окну допускается лишь если окно уже на старте отдавало только окно.
#[cfg(any(windows, test))]
pub(crate) fn windows_focus_rules_match(
    saved: (u32, usize, usize, &[i32]),
    now: (u32, usize, usize, &[i32]),
) -> bool {
    if now.0 == 0 || now.0 != saved.0 || now.1 != saved.1 {
        return false;
    }
    if saved.2 != 0 && now.2 != saved.2 {
        return false;
    }
    if !saved.3.is_empty() && now.3 != saved.3 {
        return false;
    }
    true
}


#[cfg(test)]
mod tests;
