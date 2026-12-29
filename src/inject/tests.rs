use super::*;
use std::cell::RefCell;
use std::rc::Rc;

fn rcpt(seq: u64) -> WriteReceipt {
    WriteReceipt { seq, tag: format!("test-marker-{seq}") }
}

#[cfg(target_os = "macos")]
type EmulateCallback<'a> = dyn FnMut(&dyn Fn() -> bool) -> Result<(), PasteError> + 'a;

/// Полностью виртуальная модель буфера и фокуса — системный буфер и клавиатура не трогаются.
struct MockWorld {
    counter: Option<u64>,
    buffer: String,
    writes: usize,
    restores: usize,
    emulates: usize,
    v_sent: bool,
}

impl Default for MockWorld {
    fn default() -> Self {
        Self {
            counter: Some(100),
            buffer: "USER-ORIGINAL".to_string(),
            writes: 0,
            restores: 0,
            emulates: 0,
            v_sent: false,
        }
    }
}

impl MockWorld {
    fn bump_user_copy(&mut self, text: &str) {
        self.buffer = text.to_string();
        self.counter = self.counter.map(|c| c + 1);
    }
}

/// Запускает paste_text_inner на виртуальном мире.
/// `on_sleep` вызывается на шагах паузы (0 — после записи текста, 1 — после эмуляции).
/// `on_emulate` выполняет эмуляцию (или свою логику) с переданным can_send_paste.
#[allow(clippy::type_complexity)]
fn run_mock(
    world: &Rc<RefCell<MockWorld>>,
    target_ok: Option<&dyn Fn() -> bool>,
    on_sleep: impl Fn(usize, &Rc<RefCell<MockWorld>>) + 'static,
    on_emulate: impl FnMut(&dyn Fn() -> bool, &Rc<RefCell<MockWorld>>) -> Result<(), PasteError> + 'static,
) -> Result<(), PasteError> {
    let snapshot_fn = {
        let w = world.clone();
        move || {
            Ok(dummy_snapshot_with_seq(w.borrow().counter.unwrap_or(100)))
        }
    };
    let write_fn = {
        let w = world.clone();
        move |text: &str, snap: &platform::ClipboardSnapshot| {
            let mut st = w.borrow_mut();
            if st.counter != Some(snap.seq) {
                return Err(WriteTextError::new(
                    WriteFailKind::Untouched,
                    "буфер изменился между снимком и подменой",
                ));
            }
            st.writes += 1;
            st.buffer = text.to_string();
            st.counter = st.counter.map(|c| c + 1);
            Ok(rcpt(st.counter.unwrap()))
        }
    };
    let restore_fn = {
        let w = world.clone();
        move |snap: &platform::ClipboardSnapshot, expected: &WriteReceipt| {
            let expected_seq = expected.seq;
            let mut st = w.borrow_mut();
            st.restores += 1;
            if st.counter != Some(expected_seq) {
                return Ok(false);
            }
            st.buffer = "USER-ORIGINAL".to_string();
            st.counter = st.counter.map(|c| c + 1);
            let _ = snap;
            Ok(true)
        }
    };
    let is_ours_fn = {
        let w = world.clone();
        move |r: &WriteReceipt, _text: &str| {
            let c = w.borrow().counter;
            if c == Some(r.seq) { c } else { None }
        }
    };
    let buffer_seq_now = {
        let w = world.clone();
        move || w.borrow().counter
    };
    let mut emulate_fn = {
        let w = world.clone();
        let mut on_emulate = on_emulate;
        move |verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
            {
                let mut s = w.borrow_mut();
                s.emulates += 1;
            }
            on_emulate(verify, &w)
        }
    };

    let sleep_fn = {
        let calls = std::cell::Cell::new(0usize);
        let w = world.clone();
        move |_dur: Duration| {
            let idx = calls.get();
            calls.set(idx + 1);
            on_sleep(idx, &w);
        }
    };

    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &buffer_seq_now,
        emulate: &mut emulate_fn,
        sleep: &sleep_fn,
    };
    paste_text_inner("наш диктованный текст", target_ok, &mut hooks)
}

fn dummy_snapshot_with_seq(seq: u64) -> platform::ClipboardSnapshot {
    #[cfg(target_os = "macos")]
    { platform::ClipboardSnapshot { seq, items: Vec::new() } }
    #[cfg(windows)]
    { platform::ClipboardSnapshot { seq, formats: vec![(13, vec![0, 0])] } }
}

#[test]
fn focus_switch_before_v_is_not_sent_and_snapshot_restored() {
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let focus_is_a = Rc::new(RefCell::new(true));
    let focus_check = {
        let f = focus_is_a.clone();
        move || *f.borrow()
    };

    // Смена фокуса A → B прямо внутри эмуляции, вплотную перед проверкой V.
    let res = run_mock(
        &world,
        Some(&focus_check),
        |_idx, _w| {},
        move |verify, _w| {
            *focus_is_a.borrow_mut() = false; // Пользователь перешёл в поле B.
            if !verify() {
                // Модификатор отпускаем, клавишу V НЕ отправляем.
                return Err(PasteError::not_sent("фокус сменился непосредственно перед V"));
            }
            unreachable!("V не должна быть отправлена");
        },
    );

    assert!(res.is_err());
    assert!(matches!(res.unwrap_err(), PasteError::NotSent(_)));
    let s = world.borrow();
    assert!(!s.v_sent, "клавиша V не должна быть отправлена");
    assert_eq!(s.emulates, 1);
    assert_eq!(s.restores, 1);
    assert_eq!(s.buffer, "USER-ORIGINAL", "буфер восстановлен");
}

#[test]
fn copy_between_snapshot_and_substitution_aborts_before_clearing() {
    let world = Rc::new(RefCell::new(MockWorld::default()));
    // Подменяем снимок так, чтобы сразу ПОСЛЕ чтения снимка пользователь скопировал новый текст.
    let snapshot_fn = {
        let w = world.clone();
        move || {
            let snap = dummy_snapshot_with_seq(w.borrow().counter.unwrap_or(100));
            // Снимок уже прочитан, пользователь копирует новый текст до подмены:
            w.borrow_mut().bump_user_copy("СВЕЖАЯ КОПИЯ ПОЛЬЗОВАТЕЛЯ");
            Ok(snap)
        }
    };
    let write_fn = {
        let w = world.clone();
        move |text: &str, snap: &platform::ClipboardSnapshot| {
            let mut st = w.borrow_mut();
            if st.counter != Some(snap.seq) {
                return Err(WriteTextError::new(WriteFailKind::Untouched, "буфер изменился перед записью"));
            }
            st.buffer = text.to_string();
            st.counter = st.counter.map(|c| c + 1);
            Ok(rcpt(st.counter.unwrap()))
        }
    };
    let restore_fn = |_: &platform::ClipboardSnapshot, _expected: &WriteReceipt| -> Result<bool, PasteError> {
        panic!("буфер нами не менялся — restore не должен вызываться")
    };
    let is_ours_fn = {
        let w = world.clone();
        move |r: &WriteReceipt, _t: &str| {
            let c = w.borrow().counter;
            if c == Some(r.seq) { c } else { None }
        }
    };
    let mut emulate = |_v: &dyn Fn() -> bool| -> Result<(), PasteError> {
        panic!("эмуляция при отмене до записи запрещена")
    };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &{ let w = world.clone(); move || w.borrow().counter },
        emulate: &mut emulate,
        sleep: &|_| {},
    };
    let res = paste_text_inner("наш текст", None, &mut hooks);
    assert!(res.is_err());
    assert_eq!(world.borrow().buffer, "СВЕЖАЯ КОПИЯ ПОЛЬЗОВАТЕЛЯ", "копия пользователя сохранена");
}

#[test]
fn copy_during_preparation_cancels_before_emulation_and_keeps_new_copy() {
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let res = run_mock(
        &world,
        None,
        |idx, w| {
            if idx == 0 {
                // Пользователь копирует новый текст во время паузы подготовки.
                w.borrow_mut().bump_user_copy("КОПИЯ ВО ВРЕМЯ ПОДГОТОВКИ");
            }
        },
        |_verify, _w| {
            panic!("при изменении буфера в подготовке эмуляция не должна вызываться")
        },
    );
    assert!(res.is_err());
    assert_eq!(world.borrow().buffer, "КОПИЯ ВО ВРЕМЯ ПОДГОТОВКИ");
    assert!(!world.borrow().v_sent);
}

#[test]
fn copy_right_before_v_inside_shortcut_is_caught_by_verify_and_kept() {
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let res = run_mock(
        &world,
        None,
        |_idx, _w| {},
        |verify, w| {
            // Сочетание: модификатор нажат, пользователь успел скопировать перед самой клавишей V.
            w.borrow_mut().bump_user_copy("СКОПИРОВАНО ПРЯМО ПЕРЕД V");
            if !verify() {
                return Err(PasteError::not_sent("буфер изменился прямо перед V — модификатор отпущен"));
            }
            w.borrow_mut().v_sent = true;
            Ok(())
        },
    );
    assert!(matches!(res, Err(PasteError::NotSent(_))));
    let s = world.borrow();
    assert!(!s.v_sent, "V не отправлена");
    assert_eq!(s.buffer, "СКОПИРОВАНО ПРЯМО ПЕРЕД V", "буфер пользователя не перезаписан снимком");
}

#[test]
fn copy_result_button_copy_during_wait_cancels_pending_paste_and_keeps_copied_text() {
    // Аналогично клику по кнопке «Копировать результат»: copy_to_clipboard меняет системный счётчик.
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let res = run_mock(
        &world,
        None,
        |idx, w| {
            if idx == 0 {
                w.borrow_mut().bump_user_copy("наш диктованный текст"); // пользователь нажал «Копировать результат»
            }
        },
        |verify, w| {
            if !verify() {
                return Err(PasteError::not_sent("отменено: пользователь скопировал результат сам"));
            }
            w.borrow_mut().v_sent = true;
            Ok(())
        },
    );
    assert!(matches!(res, Err(PasteError::NotSent(_))));
    assert!(!world.borrow().v_sent);
    assert_eq!(world.borrow().buffer, "наш диктованный текст", "буфер пользователя оставлен как есть");
}

#[test]
fn user_copy_after_v_before_restore_is_not_overwritten() {
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let res = run_mock(
        &world,
        None,
        |_idx, _w| {},
        |_verify, w| {
            w.borrow_mut().v_sent = true;
            // После нажатия V (но до восстановления) пользователь скопировал что-то новое.
            w.borrow_mut().bump_user_copy("ПОЗЖЕ СКОПИРОВАННОЕ ПОЛЬЗОВАТЕЛЕМ");
            Ok(())
        },
    );
    assert!(res.is_ok());
    let s = world.borrow();
    assert!(s.v_sent);
    assert_eq!(s.buffer, "ПОЗЖЕ СКОПИРОВАННОЕ ПОЛЬЗОВАТЕЛЕМ");
}

#[test]
fn recopying_same_text_is_detected_by_counter_not_string() {
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let res = run_mock(
        &world,
        None,
        |_idx, _w| {},
        |_verify, w| {
            // Пользователь заново скопировал ровно наш вставляемый текст — строка та же, счётчик вырос.
            w.borrow_mut().bump_user_copy("наш диктованный текст");
            Ok(())
        },
    );
    assert!(res.is_ok());
    let s = world.borrow();
    assert_eq!(s.restores, 1, "restore вызывался, но внутри пропущен по счётчику");
    assert_eq!(s.buffer, "наш диктованный текст");
}

#[test]
fn lost_buffer_ownership_cancels_paste_before_v() {
    // Буфер больше не принадлежит нашей записи (на macOS — счётчик недоступен/изменён,
    // на Windows — текст в буфере заменён).
    let is_ours_fn = |_r: &WriteReceipt, _text: &str| None;
    let snapshot_fn = || Ok(dummy_snapshot_with_seq(100));
    let write_fn = |_t: &str, _s: &platform::ClipboardSnapshot| Ok(rcpt(101));
    let restore_fn = |_s: &platform::ClipboardSnapshot, _seq: &WriteReceipt| Ok(true);
    let mut emulate = |_v: &dyn Fn() -> bool| -> Result<(), PasteError> {
        panic!("при потере владения буфером клавиша V не должна отправляться")
    };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &|| Some(101),
        emulate: &mut emulate,
        sleep: &|_| {},
    };
    let res = paste_text_inner("текст", None, &mut hooks);
    assert!(matches!(res, Err(PasteError::NotSent(_))));
}

#[test]
fn windows_style_counter_bump_with_same_text_still_pastes_and_restores() {
    // Воспроизводит баг v0.1.1 на Windows: после CloseClipboard Windows синтезирует CF_TEXT/CF_OEMTEXT
    // и счётчик растёт с our_seq=101 до 102, хотя в буфере по-прежнему наш текст.
    // С is_ours по тексту вставка обязана пройти, а восстановление — вернуть снимок пользователя.
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let snapshot_fn = {
        let w = world.clone();
        move || Ok(dummy_snapshot_with_seq(w.borrow().counter.unwrap_or(100)))
    };
    let write_fn = {
        let w = world.clone();
        move |text: &str, _snap: &platform::ClipboardSnapshot| {
            let mut st = w.borrow_mut();
            st.writes += 1;
            st.buffer = text.to_string();
            st.counter = st.counter.map(|c| c + 1);
            Ok(rcpt(st.counter.unwrap()))
        }
    };
    let restore_fn = {
        let w = world.clone();
        move |_snap: &platform::ClipboardSnapshot, _expected: &WriteReceipt| {
            let mut st = w.borrow_mut();
            st.restores += 1;
            if st.buffer != "наш диктованный текст" {
                return Ok(false);
            }
            st.buffer = "USER-ORIGINAL".to_string();
            st.counter = st.counter.map(|c| c + 1);
            Ok(true)
        }
    };
    // Проверка владения по тексту и метке + снимок текущего счётчика внутри проверки — как на Windows.
    let is_ours_fn = {
        let w = world.clone();
        move |_r: &WriteReceipt, text: &str| {
            let st = w.borrow();
            if st.buffer == text { st.counter } else { None }
        }
    };
    let mut emulate = |_verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
        let mut s = world.borrow_mut();
        s.emulates += 1;
        s.v_sent = true;
        Ok(())
    };
    let sleep_fn = {
        let w = world.clone();
        let calls = std::cell::Cell::new(0usize);
        move |_dur: Duration| {
            if calls.get() == 0 {
                // Синтез скрытых форматов при закрытии буфера: счётчик вырос, текст тот же.
                w.borrow_mut().counter = Some(102);
            }
            calls.set(calls.get() + 1);
        }
    };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &{ let w = world.clone(); move || w.borrow().counter },
        emulate: &mut emulate,
        sleep: &sleep_fn,
    };
    let res = paste_text_inner("наш диктованный текст", None, &mut hooks);
    assert!(res.is_ok(), "синтез форматов не должен отменять вставку нашего текста: {res:?}");
    let s = world.borrow();
    assert!(s.v_sent);
    assert_eq!(s.buffer, "USER-ORIGINAL", "снимок восстановлен даже при выросшем счётчике");
}

#[test]
fn restore_failure_after_sent_v_is_reported_as_sent_buffer_not_restored() {
    let snapshot_fn = || Ok(dummy_snapshot_with_seq(100));
    let write_fn = |_t: &str, _s: &platform::ClipboardSnapshot| Ok(rcpt(101));
    let is_ours_fn = |_r: &WriteReceipt, _t: &str| Some(101);
    let restore_fn = |_s: &platform::ClipboardSnapshot, _seq: &WriteReceipt| -> Result<bool, PasteError> {
        Err(PasteError::not_sent("не удалось открыть/записать снимок"))
    };
    let mut emulate = |_v: &dyn Fn() -> bool| Ok(()); // V отправлена успешно
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &|| Some(101),
        emulate: &mut emulate,
        sleep: &|_| {},
    };
    let res = paste_text_inner("текст", None, &mut hooks);
    assert!(matches!(res, Err(PasteError::SentBufferNotRestored(_))));
}

#[test]
fn write_failure_after_clear_does_not_emulate_v() {
    let snapshot_fn = || Ok(dummy_snapshot_with_seq(100));
    let write_fn = |_t: &str, _s: &platform::ClipboardSnapshot| {
        Err(WriteTextError::new(WriteFailKind::RestoreFailed, "запись сломалась после очистки"))
    };
    let restore_fn = |_s: &platform::ClipboardSnapshot, _seq: &WriteReceipt| panic!("восстановление уже выполнено внутри write");
    let is_ours_fn = |_r: &WriteReceipt, _t: &str| Some(101);
    let mut emulate = |_v: &dyn Fn() -> bool| -> Result<(), PasteError> {
        panic!("при ошибке записи клавиши не нажимаются")
    };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &|| Some(101),
        emulate: &mut emulate,
        sleep: &|_| {},
    };
    let res = paste_text_inner("текст", None, &mut hooks);
    assert!(matches!(res, Err(PasteError::NotSent(_))));
}

#[test]
fn snapshot_failure_touches_nothing() {
    let snapshot_fn = || Err(PasteError::not_sent("неизвестный формат в буфере"));
    let write_fn = |_t: &str, _s: &platform::ClipboardSnapshot| -> Result<WriteReceipt, WriteTextError> {
        panic!("при ошибке снимка буфер писать нельзя")
    };
    let restore_fn = |_s: &platform::ClipboardSnapshot, _seq: &WriteReceipt| -> Result<bool, PasteError> {
        panic!("при ошибке снимка восстановление не нужно")
    };
    let is_ours_fn = |_r: &WriteReceipt, _t: &str| Some(101);
    let mut emulate = |_v: &dyn Fn() -> bool| -> Result<(), PasteError> { panic!("нельзя") };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &|| Some(101),
        emulate: &mut emulate,
        sleep: &|_| {},
    };
    assert!(paste_text_inner("текст", None, &mut hooks).is_err());
}

#[test]
fn two_concurrent_pastes_are_serialized_and_never_mix_buffers() {
    // Общий виртуальный буфер в памяти (системный буфер не используется).
    let shared = Arc::new(Mutex::new(MockWorld::default()));
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));

    let mut handles = Vec::new();
    for text in ["текст потока 1", "текст потока 2"] {
        let shared = shared.clone();
        let seen = seen.clone();
        let owned = text.to_string();
        handles.push(std::thread::spawn(move || {
            with_paste_lock(|| {
                let snapshot_shared = shared.clone();
                let snapshot_fn = move || {
                    let s = snapshot_shared.lock().unwrap();
                    Ok(dummy_snapshot_with_seq(s.counter.unwrap_or(100)))
                };
                let write_shared = shared.clone();
                let write_fn = move |t: &str, snap: &platform::ClipboardSnapshot| {
                    let mut s = write_shared.lock().unwrap();
                    if s.counter != Some(snap.seq) {
                        return Err(WriteTextError::new(WriteFailKind::Untouched, "снимок неактуален"));
                    }
                    s.buffer = t.to_string();
                    s.counter = s.counter.map(|c| c + 1);
                    Ok(rcpt(s.counter.unwrap()))
                };
                let restore_shared = shared.clone();
                let restore_fn = move |_snap: &platform::ClipboardSnapshot, expected: &WriteReceipt| {
                    let expected = expected.seq;
                    let mut s = restore_shared.lock().unwrap();
                    if s.counter != Some(expected) {
                        return Ok(false);
                    }
                    s.buffer = "USER-ORIGINAL".to_string();
                    s.counter = s.counter.map(|c| c + 1);
                    Ok(true)
                };
                let is_ours_shared = shared.clone();
                let is_ours_fn = move |r: &WriteReceipt, _t: &str| {
                    let c = is_ours_shared.lock().unwrap().counter;
                    if c == Some(r.seq) { c } else { None }
                };

                let emulate_shared = shared.clone();
                let seen_clone = seen.clone();
                let expected_own = owned.clone();
                let mut emulate = move |_verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
                    let cur = emulate_shared.lock().unwrap().buffer.clone();
                    seen_clone.lock().unwrap().push(cur);
                    std::thread::sleep(Duration::from_millis(60));
                    Ok(())
                };
                let mut hooks = PasteHooks {
                    snapshot: &snapshot_fn,
                    write_text: &write_fn,
                    restore: &restore_fn,
                    is_ours: &is_ours_fn,
                    buffer_seq_now: &{ let s = shared.clone(); move || s.lock().unwrap().counter },
        emulate: &mut emulate,
                    sleep: &|_| {},
                };
                let res = paste_text_inner(&owned, None, &mut hooks);
                assert_eq!(expected_own, owned);
                res
            })
        }));
    }
    for h in handles {
        h.join().unwrap().unwrap();
    }

    let mut got = seen.lock().unwrap().clone();
    got.sort();
    let mut expected = vec!["текст потока 1".to_string(), "текст потока 2".to_string()];
    expected.sort();
    assert_eq!(got, expected, "каждый поток видит в общем буфере только свой текст");
    assert_eq!(shared.lock().unwrap().buffer, "USER-ORIGINAL", "после обеих вставок восстановлен буфер пользователя");
}

#[test]
fn capture_focus_target_does_not_panic_or_prompt() {
    let perm = has_accessibility_permission(false);
    let target = capture_focus_target();
    eprintln!(
        "accessibility_ok={perm}, capture_focus_target={}",
        if target.is_some() { "Some" } else { "None" }
    );
}

#[cfg(target_os = "macos")]
mod named_clipboard {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Mutex, MutexGuard};

    // Сериализует только обращения к НАШЕМУ именованному тестовому pasteboard (общий буфер не трогается).
    static NAMED_PB_LOCK: Mutex<()> = Mutex::new(());

    struct NamedBoardGuard {
        _lock: MutexGuard<'static, ()>,
    }

    impl NamedBoardGuard {
        fn new() -> Self {
            let lock = NAMED_PB_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            platform::test_support::clear_named();
            Self { _lock: lock }
        }
    }

    impl Drop for NamedBoardGuard {
        fn drop(&mut self) {
            platform::test_support::clear_named();
        }
    }

    fn run_on_named_board(
        text: &str,
        emulate: &mut EmulateCallback<'_>,
    ) -> Result<(), PasteError> {
        let is_ours = |r: &WriteReceipt, _t: &str| {
            let c = platform::test_support::counter_named();
            if c == Some(r.seq) { c } else { None }
        };
        let mut hooks = PasteHooks {
            snapshot: &platform::test_support::snapshot_named,
            write_text: &platform::test_support::write_text_named,
            restore: &|snap, r: &WriteReceipt| platform::test_support::restore_named(snap, r.seq),
            is_ours: &is_ours,
            buffer_seq_now: &platform::test_support::counter_named,
            emulate,
            sleep: &|_| {},
        };
        paste_text_inner(text, None, &mut hooks)
    }

    fn map_of(rows: &[Vec<(String, Vec<u8>)>]) -> BTreeMap<String, Vec<u8>> {
        assert_eq!(rows.len(), 1, "ожидался один элемент в pasteboard");
        rows[0].iter().cloned().collect()
    }

    #[test]
    fn text_html_rtf_and_custom_bytes_roundtrip_on_named_pasteboard() {
        let _g = NamedBoardGuard::new();
        let input = vec![
            ("public.utf8-plain-text".into(), "исходный текст".as_bytes().to_vec()),
            ("public.html".into(), b"<b>bold</b> html".to_vec()),
            ("public.rtf".into(), br#"{\rtf1\ansi test}"#.to_vec()),
            ("com.tinydictate.test.bin".into(), vec![0, 255, 17, 0, 42]),
        ];
        platform::test_support::write_items_named(std::slice::from_ref(&input)).unwrap();
        let before_map = map_of(&platform::test_support::read_items_named());

        let mut saw_our_text = false;
        let mut emulate = |_verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
            saw_our_text = platform::test_support::read_plain_named().as_deref() == Some("диктовка");
            Ok(())
        };
        run_on_named_board("диктовка", &mut emulate).unwrap();

        assert!(saw_our_text, "во время вставки в тестовом буфере был наш текст");
        let after = map_of(&platform::test_support::read_items_named());
        assert_eq!(after, before_map, "все форматы восстановлены один в один");
        for (uti, data) in &input {
            assert_eq!(after.get(uti), Some(data));
        }
    }

    #[test]
    fn png_image_roundtrip_on_named_pasteboard() {
        let _g = NamedBoardGuard::new();
        let png: Vec<u8> = vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
            0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
            0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
            0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
            0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let input = vec![
            ("public.png".into(), png),
            ("public.utf8-plain-text".into(), b"caption".to_vec()),
        ];
        platform::test_support::write_items_named(std::slice::from_ref(&input)).unwrap();
        let before_map = map_of(&platform::test_support::read_items_named());

        let mut emulate = |_verify: &dyn Fn() -> bool| Ok(());
        run_on_named_board("текст вместо png", &mut emulate).unwrap();
        assert_eq!(map_of(&platform::test_support::read_items_named()), before_map);
    }

    #[test]
    fn multiple_file_items_roundtrip_on_named_pasteboard() {
        let _g = NamedBoardGuard::new();
        let i1 = vec![
            ("public.file-url".into(), b"file:///tmp/a.txt".to_vec()),
            ("public.utf8-plain-text".into(), b"a.txt".to_vec()),
        ];
        let i2 = vec![
            ("public.file-url".into(), b"file:///tmp/b.txt".to_vec()),
            ("public.utf8-plain-text".into(), b"b.txt".to_vec()),
        ];
        platform::test_support::write_items_named(&[i1, i2]).unwrap();
        let before = platform::test_support::read_items_named();

        let mut emulate = |_verify: &dyn Fn() -> bool| Ok(());
        run_on_named_board("вставка текста", &mut emulate).unwrap();
        let after = platform::test_support::read_items_named();
        assert_eq!(after.len(), 2);
        assert_eq!(after, before);
    }

    #[test]
    fn empty_named_clipboard_is_restored_empty() {
        let _g = NamedBoardGuard::new();
        platform::test_support::clear_named();
        let seq_before = platform::test_support::counter_named().unwrap();
        let mut emulate = |_verify: &dyn Fn() -> bool| Ok(());
        run_on_named_board("из пустого", &mut emulate).unwrap();
        assert!(platform::test_support::read_items_named().is_empty());
        assert!(platform::test_support::counter_named().unwrap() > seq_before);
    }

    #[test]
    fn copy_during_paste_on_named_board_cancels_or_preserves_new_content() {
        let _g = NamedBoardGuard::new();
        platform::test_support::write_items_named(&[vec![(
            "public.utf8-plain-text".into(),
            b"old-marker".to_vec(),
        )]])
        .unwrap();

        let mut emulate = |_verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
            // Симулируем ручное копирование пользователем уже во время эмуляции, до проверки verify.
            platform::test_support::write_user_text_named("пользователь скопировал")?;
            Ok(())
        };
        run_on_named_board("наш текст", &mut emulate).unwrap();
        assert_eq!(
            platform::test_support::read_plain_named().as_deref(),
            Some("пользователь скопировал"),
            "пользовательская копия в буфере сохранена"
        );
    }

    #[test]
    fn copy_right_before_v_on_named_board_is_blocked_by_verify() {
        let _g = NamedBoardGuard::new();
        platform::test_support::write_items_named(&[vec![(
            "public.utf8-plain-text".into(),
            b"user-original".to_vec(),
        )]])
        .unwrap();

        let mut v_sent = false;
        let mut emulate = |verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
            // Пользователь копирует новый текст прямо между проверкой подготовки и клавишей V.
            platform::test_support::write_user_text_named("новое от пользователя").unwrap();
            if !verify() {
                return Err(PasteError::not_sent("буфер сменился прямо перед V"));
            }
            v_sent = true;
            Ok(())
        };
        let res = run_on_named_board("наш текст", &mut emulate);
        assert!(matches!(res, Err(PasteError::NotSent(_))));
        assert!(!v_sent, "клавиша V не отправлена после копирования пользователем");
        assert_eq!(
            platform::test_support::read_plain_named().as_deref(),
            Some("новое от пользователя"),
            "новая копия пользователя осталась в буфере"
        );
    }

    #[test]
    fn recopying_same_text_on_named_board_is_not_mistaken_for_ours() {
        let _g = NamedBoardGuard::new();
        platform::test_support::write_items_named(&[vec![(
            "public.utf8-plain-text".into(),
            "старый буфер".as_bytes().to_vec(),
        )]])
        .unwrap();

        let mut emulate = |_verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
            // Пользователь заново скопировал ровно наш текст «recognised».
            platform::test_support::write_user_text_named("recognised").unwrap();
            Ok(())
        };
        run_on_named_board("recognised", &mut emulate).unwrap();
        assert_eq!(platform::test_support::read_plain_named().as_deref(), Some("recognised"));
        // Проверяем, что это именно запись пользователя (снимок «старый буфер» НЕ восстановлен):
        let snap = platform::test_support::snapshot_named().unwrap();
        assert_eq!(snap.seq, platform::test_support::counter_named().unwrap());
    }

    #[test]
    fn new_copy_before_write_completion_is_neither_claimed_nor_overwritten() {
        let _g = NamedBoardGuard::new();
        platform::test_support::write_user_text_named("исходный буфер").unwrap();
        let snapshot = platform::test_support::snapshot_named().unwrap();
        let our_seq = platform::test_support::write_text_named("диктовка", &snapshot).unwrap().seq;
        platform::test_support::write_user_text_named("новая копия").unwrap();

        for written in [true, false] {
            let err = platform::test_support::finish_write_named(&snapshot, our_seq, written)
                .unwrap_err();
            assert_eq!(err.kind, WriteFailKind::Superseded);
            assert_eq!(
                platform::test_support::read_plain_named().as_deref(),
                Some("новая копия")
            );
        }
    }

    #[test]
    fn write_failure_restores_snapshot_while_tinydictate_still_owns_board() {
        let _g = NamedBoardGuard::new();
        platform::test_support::write_user_text_named("исходный буфер").unwrap();
        let snapshot = platform::test_support::snapshot_named().unwrap();
        let our_seq = platform::test_support::write_text_named("диктовка", &snapshot).unwrap().seq;

        let err = platform::test_support::finish_write_named(&snapshot, our_seq, false).unwrap_err();
        assert_eq!(err.kind, WriteFailKind::Restored);
        assert_eq!(
            platform::test_support::read_plain_named().as_deref(),
            Some("исходный буфер")
        );
    }

    #[test]
    fn restore_failure_on_named_board_is_reported_not_silently_dropped() {
        let _g = NamedBoardGuard::new();
        platform::test_support::write_items_named(&[vec![(
            "public.utf8-plain-text".into(),
            b"user-before".to_vec(),
        )]])
        .unwrap();

        let restore_fail = |_s: &platform::ClipboardSnapshot, _seq: &WriteReceipt| -> Result<bool, PasteError> {
            Err(PasteError::not_sent("сбой восстановления тестовой записи"))
        };
        let mut emulate = |_v: &dyn Fn() -> bool| Ok(());
        let is_ours = |r: &WriteReceipt, _t: &str| {
            let c = platform::test_support::counter_named();
            if c == Some(r.seq) { c } else { None }
        };
        let mut hooks = PasteHooks {
            snapshot: &platform::test_support::snapshot_named,
            write_text: &platform::test_support::write_text_named,
            restore: &restore_fail,
            is_ours: &is_ours,
            buffer_seq_now: &platform::test_support::counter_named,
        emulate: &mut emulate,
            sleep: &|_| {},
        };
        let res = paste_text_inner("наш текст", None, &mut hooks);
        assert!(matches!(res, Err(PasteError::SentBufferNotRestored(_))));
        assert_eq!(
            platform::test_support::read_plain_named().as_deref(),
            Some("наш текст"),
            "в буфере остался наш текст — пользователю об этом явно сказано"
        );
    }

    #[test]
    fn cf_string_equality_works_for_focus_comparison() {
        let a = platform::test_support::utf8_for_test("AX test element token");
        let a2 = platform::test_support::utf8_for_test("AX test element token");
        let b = platform::test_support::utf8_for_test("other element");
        assert!(a.eq(&a2));
        assert!(!a.eq(&b));
    }
}

#[test]
fn focus_switch_during_clipboard_check_must_skip_v() {
    // Регрессия пункта 1: is_ours (OpenClipboard с ретраями) занял время, за это время фокус ушёл в другое окно.
    let focus_is_a = Rc::new(std::cell::Cell::new(true));
    let focus_check = {
        let f = focus_is_a.clone();
        move || f.get()
    };
    let snapshot_fn = || Ok(dummy_snapshot_with_seq(100));
    let write_fn = |_t: &str, _s: &platform::ClipboardSnapshot| Ok(rcpt(101));
    let restore_fn = |_s: &platform::ClipboardSnapshot, _r: &WriteReceipt| Ok(true);
    let is_ours_fn = {
        let f = focus_is_a.clone();
        move |_r: &WriteReceipt, _t: &str| {
            // Пока читали буфер (до ~100 мс), пользователь переключился в другое окно.
            f.set(false);
            Some(101)
        }
    };
    let v_sent = Rc::new(std::cell::Cell::new(false));
    let mut emulate = {
        let v_sent = v_sent.clone();
        move |verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
            if verify() {
                v_sent.set(true);
                Ok(())
            } else {
                Err(PasteError::not_sent("фокус ушёл за время проверки буфера — V не отправлена"))
            }
        }
    };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &|| Some(101),
        emulate: &mut emulate,
        sleep: &|_| {},
    };
    let res = paste_text_inner("наш текст", Some(&focus_check), &mut hooks);
    assert!(matches!(res, Err(PasteError::NotSent(_))));
    assert!(!v_sent.get(), "V не отправлена после смены фокуса во время проверки буфера");
}

/// Виртуальный буфер с поддержкой служебного формата метки — проверяет логику метки без Windows API.
struct TagBoard {
    plain: String,
    tag: Option<String>,
    has_html: bool,
    counter: u64,
}

#[test]
fn marker_survives_format_synthesis_but_user_recopy_of_same_text_cancels_paste() {
    // Сценарий A: синтез форматов / рост счётчика при нашей метке и тексте — вставка проходит, снимок возвращается.
    let board = Rc::new(RefCell::new(TagBoard {
        plain: "USER ORIGINAL".to_string(),
        tag: None,
        has_html: true,
        counter: 100,
    }));
    let snapshot_fn = || Ok(dummy_snapshot_with_seq(100));
    let write_fn = {
        let b = board.clone();
        move |t: &str, _s: &platform::ClipboardSnapshot| {
            let mut st = b.borrow_mut();
            st.plain = t.to_string();
            st.tag = Some("op-token-1".to_string());
            st.counter += 1;
            Ok(WriteReceipt { seq: st.counter, tag: "op-token-1".to_string() })
        }
    };
    let restore_fn = {
        let b = board.clone();
        move |_s: &platform::ClipboardSnapshot, r: &WriteReceipt| {
            let mut st = b.borrow_mut();
            let ours = st.tag.as_deref() == Some(r.tag.as_str()) && st.plain == "наш текст";
            if !ours {
                return Ok(false);
            }
            st.plain = "USER ORIGINAL".to_string();
            st.tag = None;
            st.has_html = true;
            st.counter += 1;
            Ok(true)
        }
    };
    let is_ours_fn = {
        let b = board.clone();
        move |r: &WriteReceipt, t: &str| {
            let st = b.borrow();
            if st.plain == t && st.tag.as_deref() == Some(r.tag.as_str()) { Some(st.counter) } else { None }
        }
    };
    let mut emulate = |_v: &dyn Fn() -> bool| -> Result<(), PasteError> { Ok(()) };
    let sleep_fn = {
        let b = board.clone();
        let first = std::cell::Cell::new(true);
        move |_d: Duration| {
            if first.replace(false) {
                // Windows синтезировала CF_TEXT/CF_LOCALE: счётчик вырос, наш текст и метка на месте.
                b.borrow_mut().counter += 5;
            }
        }
    };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &{ let b = board.clone(); move || Some(b.borrow().counter) },
        emulate: &mut emulate,
        sleep: &sleep_fn,
    };
    assert!(paste_text_inner("наш текст", None, &mut hooks).is_ok());
    assert_eq!(board.borrow().plain, "USER ORIGINAL");
    assert!(board.borrow().has_html);

    // Сценарий B: пользователь скопировал РОВНО ТОТ ЖЕ текст (причём с HTML), но без нашей метки.
    let board2 = Rc::new(RefCell::new(TagBoard {
        plain: "USER ORIGINAL".to_string(),
        tag: None,
        has_html: true,
        counter: 100,
    }));
    let restore_calls = Rc::new(std::cell::Cell::new(0));
    let write_fn2 = {
        let b = board2.clone();
        move |t: &str, _s: &platform::ClipboardSnapshot| {
            let mut st = b.borrow_mut();
            st.plain = t.to_string();
            st.tag = Some("op-token-2".to_string());
            st.has_html = false;
            st.counter += 1;
            Ok(WriteReceipt { seq: st.counter, tag: "op-token-2".to_string() })
        }
    };
    let restore_fn2 = {
        let b = board2.clone();
        let rc = restore_calls.clone();
        move |_s: &platform::ClipboardSnapshot, r: &WriteReceipt| {
            let mut st = b.borrow_mut();
            let ours = st.tag.as_deref() == Some(r.tag.as_str());
            rc.set(rc.get() + 1);
            if !ours {
                return Ok(false);
            }
            st.plain = "USER ORIGINAL".to_string();
            st.has_html = true;
            Ok(true)
        }
    };
    let is_ours_fn2 = {
        let b = board2.clone();
        move |r: &WriteReceipt, t: &str| {
            let st = b.borrow();
            if st.plain == t && st.tag.as_deref() == Some(r.tag.as_str()) { Some(st.counter) } else { None }
        }
    };
    let mut emulate2 = |_v: &dyn Fn() -> bool| -> Result<(), PasteError> {
        panic!("V не должна нажиматься после чужого копирования того же текста без метки")
    };
    let sleep_fn2 = {
        let b = board2.clone();
        let first = std::cell::Cell::new(true);
        move |_d: Duration| {
            if first.replace(false) {
                let mut st = b.borrow_mut();
                // Пользователь нажал «Копировать результат» или скопировал тот же текст с HTML:
                // обычный текст совпал с нашим, но метка исчезла, а новые форматы появились.
                st.plain = "наш текст".to_string();
                st.tag = None;
                st.has_html = true;
                st.counter += 1;
            }
        }
    };
    let mut hooks2 = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn2,
        restore: &restore_fn2,
        is_ours: &is_ours_fn2,
        buffer_seq_now: &{ let b = board2.clone(); move || Some(b.borrow().counter) },
        emulate: &mut emulate2,
        sleep: &sleep_fn2,
    };
    let res = paste_text_inner("наш текст", None, &mut hooks2);
    assert!(matches!(res, Err(PasteError::NotSent(_))));
    let fin = board2.borrow();
    assert_eq!(fin.plain, "наш текст", "копия пользователя не затёрта старым снимком");
    assert!(fin.has_html, "HTML/RTF форматы пользователя не затёрты");
}

#[test]
fn copy_during_final_focus_query_must_skip_v_and_keep_new_copy() {
    // Обратная гонка (дополнение ревью Codex): наш текст и метка прошли проверку (seq=101),
    // но пока шёл медленный запрос целевого поля пользователь скопировал новый текст (счётчик стал 102).
    let world = Rc::new(RefCell::new(MockWorld::default()));
    let snapshot_fn = {
        let w = world.clone();
        move || Ok(dummy_snapshot_with_seq(w.borrow().counter.unwrap_or(100)))
    };
    let write_fn = {
        let w = world.clone();
        move |text: &str, _s: &platform::ClipboardSnapshot| {
            let mut st = w.borrow_mut();
            st.buffer = text.to_string();
            st.counter = st.counter.map(|c| c + 1);
            Ok(rcpt(st.counter.unwrap()))
        }
    };
    let restore_fn = {
        let w = world.clone();
        move |_s: &platform::ClipboardSnapshot, r: &WriteReceipt| {
            let mut st = w.borrow_mut();
            if st.counter != Some(r.seq) {
                return Ok(false); // Чужие данные уже в буфере — не перезаписываем снимком.
            }
            st.buffer = "USER-ORIGINAL".to_string();
            Ok(true)
        }
    };
    let is_ours_fn = {
        let w = world.clone();
        move |_r: &WriteReceipt, _t: &str| w.borrow().counter // Снимаем счётчик в момент проверки (101).
    };
    let buffer_seq_now = {
        let w = world.clone();
        move || w.borrow().counter // Мгновенное чтение счётчика перед V (уже 102).
    };
    let focus_with_copy_during_query = {
        let w = world.clone();
        move || {
            // Пока шёл UIA/AX-запрос фокуса, пришла новая копия пользователя.
            let mut st = w.borrow_mut();
            st.counter = Some(102);
            st.buffer = "НОВАЯ КОПИЯ ВО ВРЕМЯ ПРОВЕРКИ ФОКУСА".to_string();
            true
        }
    };
    let mut emulate = |_verify: &dyn Fn() -> bool| -> Result<(), PasteError> {
        panic!("V не должна отправляться: буфер изменился во время запроса фокуса")
    };
    let mut hooks = PasteHooks {
        snapshot: &snapshot_fn,
        write_text: &write_fn,
        restore: &restore_fn,
        is_ours: &is_ours_fn,
        buffer_seq_now: &buffer_seq_now,
        emulate: &mut emulate,
        sleep: &|_| {},
    };
    let res = paste_text_inner("наш текст", Some(&focus_with_copy_during_query), &mut hooks);
    assert!(matches!(res, Err(PasteError::NotSent(_))));
    assert_eq!(world.borrow().buffer, "НОВАЯ КОПИЯ ВО ВРЕМЯ ПРОВЕРКИ ФОКУСА", "новая копия пользователя сохранена");
}

#[test]
fn windows_focus_rules_match_preserves_only_initial_window_level_softness() {
    // Окно-only цель (на старте ни hwndFocus, ни runtime_id не было) — мягкость допустима в пределах окна.
    assert!(windows_focus_rules_match((10, 100, 0, &[]), (10, 100, 0, &[])));
    assert!(windows_focus_rules_match((10, 100, 0, &[]), (10, 100, 201, &[5, 6])));
    // Потеря ранее известного hwnd_focus перед вставкой — отмена.
    assert!(!windows_focus_rules_match((10, 100, 200, &[]), (10, 100, 0, &[])));
    // Потеря ранее известного UIA runtime ID перед вставкой — отмена.
    assert!(!windows_focus_rules_match((10, 100, 0, &[1, 2]), (10, 100, 0, &[])));
    // Смена известных идентификаторов — отмена.
    assert!(!windows_focus_rules_match((10, 100, 200, &[]), (10, 100, 201, &[])));
    assert!(!windows_focus_rules_match((10, 100, 0, &[1, 2]), (10, 100, 0, &[1, 3])));
    // Другое окно или другой процесс — отмена.
    assert!(!windows_focus_rules_match((10, 100, 0, &[]), (10, 101, 0, &[])));
    assert!(!windows_focus_rules_match((10, 100, 0, &[]), (11, 100, 0, &[])));
}

#[cfg(target_os = "windows")]
mod windows_focus_tests {
    use super::*;

    fn target(pid: u32, fg: usize, focus: usize, rid: &[i32]) -> platform::FocusTargetInner {
        platform::FocusTargetInner {
            pid,
            hwnd_foreground: fg,
            hwnd_focus: focus,
            control_type: 50004,
            runtime_id: rid.to_vec(),
        }
    }

    #[test]
    fn windows_focus_rejects_when_previously_known_field_disappears() {
        let saved = target(10, 100, 200, &[1, 2, 3]);
        // Известные ранее hwndFocus/runtime_id потерялись перед вставкой — отменяем.
        let now = target(10, 100, 0, &[]);
        assert!(!platform::focus_target_matches(&saved, &now));
    }

    #[test]
    fn windows_focus_window_only_target_remains_soft() {
        let saved = target(10, 100, 0, &[]);
        assert!(platform::focus_target_matches(&saved, &target(10, 100, 0, &[])));
        assert!(platform::focus_target_matches(&saved, &target(10, 100, 201, &[7, 7])));
    }

    #[test]
    fn windows_focus_rejects_other_pid_or_other_foreground_window() {
        let saved = target(10, 100, 200, &[1, 2, 3]);
        assert!(!platform::focus_target_matches(&saved, &target(11, 100, 200, &[1, 2, 3])));
        assert!(!platform::focus_target_matches(&saved, &target(10, 101, 200, &[1, 2, 3])));
        assert!(!platform::focus_target_matches(&saved, &target(0, 100, 200, &[1, 2, 3])));
    }

    #[test]
    fn windows_focus_rejects_changed_control_inside_same_window_when_known() {
        let saved = target(10, 100, 200, &[1, 2, 3]);
        assert!(!platform::focus_target_matches(&saved, &target(10, 100, 201, &[1, 2, 3])));
        assert!(!platform::focus_target_matches(&saved, &target(10, 100, 200, &[1, 2, 9])));
    }

    #[test]
    fn windows_focus_restores_and_recaptures_on_real_desktop() {
        let _ = capture_focus_target();
    }
}

/// Нативные проверки Windows с системным буфером обмена.
/// Обычный `cargo test` их НЕ запускает. Запускать только вручную в тестовой сессии на Windows:
/// `cargo test --lib native_windows_system_clipboard -- --ignored --test-threads=1`
#[cfg(target_os = "windows")]
#[test]
#[ignore = "меняет системный буфер обмена Windows — запускать вручную в тестовой сессии"]
fn native_windows_system_clipboard_roundtrip_and_counter() {
    // Если исходный буфер не удалось сохранить — паникуем ДО первой записи в буфер.
    let original = platform::snapshot_clipboard().expect("не удалось сохранить исходный буфер Windows — запись запрещена");

    let snap = platform::snapshot_clipboard().unwrap();
    let receipt = platform::write_clipboard_text("тест Windows TinyDictate", &snap).unwrap();
    assert_ne!(receipt.seq, snap.seq);
    assert!(platform::our_entry_and_recent_seq("тест Windows TinyDictate", &receipt.tag).is_some());
    // Буфер наш — восстановление должно пройти, даже если счётчик с тех пор вырос от синтеза форматов.
    assert!(platform::restore_clipboard_if_ours(&snap, "тест Windows TinyDictate", &receipt.tag).unwrap());
    assert!(!platform::our_entry_and_recent_seq("тест Windows TinyDictate", &receipt.tag).is_some());
    assert_eq!(platform::snapshot_clipboard().unwrap().formats.len(), original.formats.len());
}
