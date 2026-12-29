# AGENTS.md — контекст проекта для AI-агента

Этот файл читает агент, который продолжает разработку проекта (в том числе при открытии склонированного репозитория на Windows). Не меняй правила и лицензионные условия ниже без явного согласия владельца (Макса).

## Правило работы с владельцем

Макс просит вносить правки в код/файлы **только когда он явно попросил**. Вопросы «почему», «зачем», «как работает» — сначала объяснить и предложить вариант решения текстом, дождаться «делай / исправь». Без непрошеных пересборок, перезапусков и дополнительных улучшений сверх заказанного.

## Что это за проект

**TinyDictate** — офлайн-диктовка голоса в любое текстовое поле в фокусе для **macOS** и **Windows**.
Репозиторий: `https://github.com/smirnowww-com/tinydictate` (публичный).
Оболочка написана с нуля на **Rust** (без Node.js, Electron и вебвью). Движок распознавания — `tinyasr` (Telegram), подключённый как **Rust-библиотека в одном процессе** (не отдельный бинарник, не сокеты).

## Жёсткие правила лицензии (GPL-3.0) — не нарушать

- Лицензия проекта: **GPL-3.0-or-later** (поле `license` в `Cargo.toml`, файл `LICENSE`). Макс принципиально требует полного соблюдения GPL, никаких обходов.
- Движок `tinyasr` лежит в `vendor/tinyasr` **без изменений** исходников апстрима (коммит в `vendor/tinyasr/UPSTREAM.txt`, репо `https://github.com/dkaraush/tinyasr`). Не клонировать полный git-репо tinyasr в сборку — он весит ~2 ГБ из-за моделей в git history.
- Модели (`en-ru-uk.tzf`, `silero_vad.onnx`, `tinypar.tpar`) **НЕ коммитятся в git и НЕ вшиваются в zip/установщик**. Приложение скачивает их при первом запуске по кнопке напрямую с официального HuggingFace автора (`https://huggingface.co/TelegramMessenger/TinyASR`, код в `src/models.rs`). Проверка целостности идёт по размеру скачиваемого архива `.tgz` (`Content-Length` ответа сервера против `expected_gz_bytes` в `MODEL_FILES`). Важно: фактический `Content-Length` для `tinypar.tpar.gz` на сервере оказался `714_826` (не 714 848, как в ранних данных) — константа уже исправлена, не откатывать без проверки `curl -sI`.
- При раздаче бинарников (`TinyDictate-Windows-x64.zip`, `TinyDictate-macOS.zip`) обязательно сохранять в архиве `LICENSE` и `THIRD-PARTY-NOTICES.txt`, а в релизе — `source-code.zip` (генерируется в `.github/workflows/build.yml` — это Corresponding Source по GPL).
- В `src/app.rs` константа `PROJECT_SOURCE_URL` должна вести на репозиторий соответствующей версии исходников (сейчас `https://github.com/smirnowww-com/tinydictate`). Если кто-то делает форк и раздаёт свои сборки — обновить URL на свой форк.

## Карта кода (`src/`)

- `main.rs` → `lib.rs` (`run_gui()`) → `app.rs`: окно `eframe/egui 0.38`. `App::logic()` вызывает `poll(ctx)` (опрос каналов событий каждые 60 мс), `App::ui()` рисует панель.
  - `HotkeyController` создаётся **на главном потоке** в `App::new` (требование крейта `global-hotkey`).
  - Ошибки фоновой вставки передаются в UI через канал `paste_err_tx`/`paste_err_rx` в поле `status_note`.
  - Два режима вывода текста: `auto_paste = true` (авто-`Cmd/Ctrl+V`, требует Accessibility/«Обход защиты» на macOS) и `auto_paste = false` (просто копирует результат в буфер обмена, пользователь жмёт вставку сам — **никаких специальных разрешений на Windows и «Обхода защиты» на macOS не нужно, только микрофон**).
- `worker.rs`: фоновый поток, владеет `Option<Models>` и живёт всю сессию. `Session` создаётся **внутри** `run_live_session` (потому что ссылается на `&Models` — избегаем self-referential структур и лайфтаймов). Команды `StartRecording`, `StopRecording`, `LoadModels`; события `LiveText`, `DictationFinished` и др.
- `audio.rs`: `cpal` захват микрофона, усреднение каналов в моно, `LinearResampler` с непрерывной фазой в `16_000` Гц `f32` (`TARGET_RATE`).
- `text.rs`: `words_to_text` склеивает `Vec<Word>` из событий движка. Учитывает `Word.join` (`true` = писать слитно без пробела; переносы строк от `tinypar` приходят как слово `"\n\n"` с `join=true`, и следующее слово тоже имеет `join=true`).
- `models.rs`: функция `models_dir()` = `dirs::data_local_dir() + TinyDictate/models`. На macOS это `~/Library/Application Support/TinyDictate/models/`, на Windows — `C:\Users\<имя>\AppData\Local\TinyDictate\models\` (именно `Local`, не Roaming). Скачивание в `.part`, проверка размера `.tgz` по `Content-Length`, распаковка во временный файл `.tmp` с проверкой точного `expected_raw_bytes` и атомарный `rename`. `models_ready()` проверяет точные размеры всех трёх файлов. `download_models(tx, force)`: при `force = false` пропускает целые файлы, при `force = true` перекачивает заново (кнопка «Перекачать модели» в `ModelState::Error`).
- `inject.rs`: `paste_text_into_active_field(text, target: Option<&FocusTarget>) -> Result<(), PasteError>` (`#[path = "inject/tests.rs"] mod tests;` — тесты лежат в `src/inject/tests.rs`).
  - Ошибки `PasteError::{NotSent(msg), SentBufferNotRestored(msg)}`: `NotSent` = клавиша V точно не отправлена; `SentBufferNotRestored` = сочетание уже отправлено, но снимок восстановить не удалось. Метод `user_message(is_auto)` формирует текст для `status_note` (при `SentBufferNotRestored` предупреждает «не вставляйте текст повторно, не проверив буфер»). Никаких ошибок восстановления через `let _ = ...` не теряем.
  - Цель `FocusTarget`: `capture_focus_target()` в `app.rs::stop_recording` при остановке хоткеем (сохраняется в `focus_at_stop` ДО фонового потока).
    - macOS: AX API (`AXFocusedUIElement`, `AXWindow`/`AXFocusedWindow` — в современных SDK это `#define CFSTR(...)`, символов в линкере нет, поэтому `RetainedCf::utf8("AXWindow")`) + PID frontmost (`AXIsProcessTrusted()`, фокус в самой TinyDictate → `None`). Сравнение через `CFEqual` (элемент + окно + PID). Проверено на живой macOS: если у frontmost приложения нет AX-фокусного элемента (`kAXErrorNoValue` = -25204), цель возвращает `None` и авто-вставка отменяется.
    - Windows: `GetForegroundWindow` (PID != наш) + `GetGUIThreadInfo` (`hwndFocus` best-effort — `null` не отменяет цель, хранится как `0`) + мягкий UI Automation COM `IUIAutomation::GetFocusedElement` (`GetRuntimeId` SAFEARRAY, `CurrentControlType`). Слоты vtable (IUnknown = 0..=2): `GetFocusedElement` = 8; у элемента `GetRuntimeId` = 4, `CurrentControlType` = 21. Контейнеры (Pane/Group/Window), пустые `runtime_id` и сбой UIA целью быть НЕ мешают (иначе авто-вставка отклонялась бы во многих приложениях). Сверка `focus_target_matches`: строго совпадают PID и `hwnd_foreground`; `hwnd_focus` сравнивается, только если оба ненулевые и различаются; `runtime_id` сравнивается, только если непустой у обоих. PID native HWND элемента UIA с PID окна НЕ сверяем (у хостов типа `ApplicationFrameHost` они разные).
  - Проверка цели: до снимка, после паузы подготовки 60 мс и внутри `send_paste_shortcut` дважды (до нажатия модификатора и после нажатия модификатора прямо перед клавишей V — при неудаче модификатор отпускается, V не шлётся). `target = None` — только у ручной кнопки «Вставить в поле (через 3 с)».
  - Буфер и владение им (`is_ours` в `PasteHooks` + closure `restore`):
    - Снимок хранит `seq` исходного буфера. `write_text` проверяет `counter == snap.seq` перед очисткой (на Windows — внутри той же сессии `OpenClipboard`), пишет наш текст и возвращает `our_seq` (на Windows считывается уже ПОСЛЕ `CloseClipboard`).
    - **macOS:** владение строго по `changeCount == our_seq` (`is_ours` сравнивает счётчик); повторное копирование того же текста ловится по счётчику.
    - **Windows:** владение проверяется ПО ТЕКСТУ `CF_UNICODETEXT` (`clipboard_contains_text`), а не по `GetClipboardSequenceNumber` — на Windows после `CloseClipboard` система синтезирует `CF_TEXT`/`CF_OEMTEXT`/`CF_LOCALE` и фоновые службы (`cbdhsvc`, менеджеры буфера) пишут в буфер, из-за чего счётчик растёт при неизменном нашем тексте (именно из-за строгой сверки `our_seq` релиз 0.1.1 отменял вставку на Windows). Перед восстановлением `restore_clipboard_if_ours` внутри ОДНОЙ открытой сессии `OpenClipboard` проверяет `CF_UNICODETEXT == our_text` и сразу восстанавливает снимок — открытый буфер заблокирован от чужой записи до `CloseClipboard`, поэтому проверка+восстановление атомарны. Плата за это: повторное копирование ровно нашего же текста отличить от нашей записи нельзя (на macOS по счётчику можно).
    - macOS проверки `changeCount` НЕ атомарны с последующей `clearContents`/`setData` — между проверкой и записью остаётся узкое окно гонки, это защита от типичных переключений, а не транзакция. Повторное копирование того же текста ловится по счётчику, не по строке.
    - macOS снимок через `dataForType:` → `setData:forType:` (НЕ `setPropertyList:` — AppKit переупакует строки в `bplist00`; `Plist`/`Text` только fallback). Массив `NSPasteboardItem` собирается ДО `clearContents`.
    - Windows `OpenClipboard` вызывается с реальным HWND нашего скрытого служебного окна (окно живёт на своём потоке `tinydictate-clipboard-owner` с циклом `GetMessageW`/`DispatchMessageW`), НЕ `NULL`. Все `HGLOBAL` (и временного текста, и снимка) выделяются ДО `EmptyClipboard`. Ошибка чтения формата → отмена без очистки. Если сломалось после `EmptyClipboard` — снимок восстанавливается в той же ещё открытой сессии `OpenClipboard`. Форматы GDI-хендлов и `CF_OWNERDISPLAY` → отказ до очистки. Пустой буфер — валидный пустой снимок (после вставки снова пустой). `GlobalSize==0` проверяется через `GetLastError` (`SetLastError(0)` перед вызовом).
    - Вся операция сериализована через `PASTE_MUTEX`. `enigo` в `send_paste_shortcut` с `open_prompt_to_get_permissions: false`. На Windows нажимаем `Key::V` (НЕ `enigo.raw(0x56)` — raw берёт скан-код 0x2F), на macOS `enigo.raw(9, Click)` (kVK_ANSI_V = 9, работает при русской раскладке).
  - При любой отмене/сбое авто-вставки `app.rs` НЕ копирует текст в буфер автоматически — показывает причину и предлагает кнопку «Копировать результат». Автокопирование при распознавании сохраняется только если пользователь сам выключил `auto_paste`.
  - Тесты НЕ трогают общий системный буфер пользователя: логика проверяется виртуальным `MockWorld`, нативный `NSPasteboard` на macOS — только отдельный именованный `pasteboardWithName:@"com.tinydictate.autotests.pasteboard"`. Нативный тест системного буфера Windows помечен `#[ignore]` (делает снимок и паникует ДО первой записи, если снимок не удался): запускать вручную `cargo test --lib native_windows_system_clipboard -- --ignored --test-threads=1`.
  - Для ручной проверки смены поля/чата/окна есть feature `manual-paste-delay` (`Cargo.toml [features]`): в потоке авто-вставки после запоминания цели добавляется пауза 2 с перед вставкой. Запуск: `cargo run --features manual-paste-delay` (в обычной сборке тайминг прежний).
  - **macOS:** `Key::Meta` + `enigo.raw(9, Direction::Click)` — физический keycode `kVK_ANSI_V` = 9, работает и при русской раскладке.
  - **Windows:** `Key::Control` + `enigo.key(Key::V, Direction::Click)` (виртуальный код `VK_V`). **Никогда не передавать `enigo.raw(0x56)` на Windows** — там `raw()` принимает скан-код клавиши (`V` = `0x2F`), а не виртуальный код!
- `tray.rs` + трей/строка меню в `app.rs` и `lib.rs`: иконка в системном трее Windows и в строке меню macOS через `tray-icon 0.29` (default-features = false; `Menu`/`MenuItem`/`MenuEvent` берутся из `tray_icon::menu` — реэкспорта muda 0.22, отдельную `muda` в Cargo.toml не добавлять). Важно:
  - `TrayController` создаётся в `TinyDictateApp::new` на главном потоке (там `winit` уже запустил цикл событий), объект хранится в `self.tray` всю жизнь приложения — `Drop` убирает значок из трея. События опрашиваются через `MenuEvent::receiver().try_iter()` и `TrayIconEvent::receiver().try_iter()` в `handle_tray_and_close` (вызывается из `App::logic`); глобальные `set_event_handler` намеренно НЕ ставятся, очереди `Move`-событий всё равно вычитываются целиком.
  - `menu_on_left_click`: macOS = true (клик по значку в строке меню открывает меню), Windows = false (левый клик/даблклик сразу шлёт `OpenWindow`, меню — по правому клику).
  - Закрытие и сворачивание: в `App::logic` при `close_requested` и `should_hide_to_tray(...)` отправляются `CancelClose` + `Visible(false)`; кнопка сворачивания (включая жёлтую кнопку macOS) проверяется через `minimized_reader` — замыкание из `CreationContext::winit_window().is_minimized()` (winit вызывает `NSWindow isMiniaturized`), НЕ через `viewport.minimized`, которое `egui-winit` на macOS заполняет только при инициализации. Чистая функция решения — `tray::should_minimize_to_tray`. Выход — только при `TrayAction::Quit` (ставит `self.quit_from_tray = true` и шлёт `ViewportCommand::Close`). Если трей не создался (`self.tray.is_none()`), закрытие НЕ перехватывается.
  - В `eframe 0.38` для скрытого окна `App::ui` не вызывается, но `App::logic` вызывается через `update_logic_only` на каждый `request_repaint` — `poll()` уже вызывает `ctx.request_repaint_after(60 мс)`, поэтому хоткеи и каналы работают при скрытом окне без дополнительного фонового цикла UI.
  - macOS без Dock: `LSUIElement` = true в `scripts/build-mac-app.sh` + при успешном трей `setActivationPolicy(1)` (`Accessory`) в рантайме (`apply_dock_visibility_mode`). Открытие окна из трея: `Minimized(false)`, `Visible(true)`, `Focus` и активацией через `NSRunningApplication.currentApplication` → `activateWithOptions(3)` (предварительно проверяем `respondsToSelector:`). НЕ вызывать `activateWithOptions:` на `NSApplication` — у него в рантайме macOS этого селектора нет (`class_respondsToSelector` = false), приложение упадёт. При провале создания трея политика остаётся `Regular(0)`.
- `autostart.rs` и `src/main.rs`: галочка «Запускать при входе в систему» + аргумент `--hidden` (алиас `--tray`).
  - `src/main.rs` начинается с `#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]` — GUI `.exe` при двойном клике не открывает чёрную консоль. Консольный бинарник `src/bin/tinydictate-cli.rs` атрибут НЕ ставит — CLI должен писать в терминал.
  - Windows автозапуск: реестр `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, значение `TinyDictate` = `"<current_exe>" --hidden` через `RegOpenKeyExW`/`RegSetValueExW`/`RegDeleteValueW` (`windows-sys` фича `Win32_System_Registry`). Статус записи возвращается через `autostart::status()` → `Status::{Off, OnCurrent, StalePath}` (классификаторы `classify_command` и `classify_macos_plist` чистые и тестируются на любой ОС). Галочка `OnCurrent` показывается ТОЛЬКО если путь (`ProgramArguments[0]` в plist или значение в реестре) совпадает с текущим `current_exe`. При `StalePath` окно показывает старый путь и кнопки «Обновить путь на текущую копию» и «Удалить старую запись». Секция автозапуска (`draw_autostart_section`) находится ВНЕ `add_enabled_ui(модели готовы)` и рисуется всегда; чекбоксы `push_to_talk` и `auto_paste` рисуются вертикально через `draw_mode_checkboxes` (тестируется headless `egui` на ширинах 680 и 780). При разборе XML plist используется однопроходный `xml_unescape` (без двойного раскодирования `&amp;lt;`).
  - macOS автозапуск: `~/Library/LaunchAgents/com.tinydictate.app.autostart.plist` (`ProgramArguments = [current_exe, "--hidden"]`, `RunAtLoad = true`, `ProcessType = Interactive`), запись атомарная через `.tmp` + `rename`, путь XML-экранируется. Сразу `launchctl bootstrap` НЕ вызываем, чтобы не запускать вторую копию прямо сейчас — применяется при следующем логине.
  - Запуск с `--hidden`: `run_gui` ставит `viewport.with_visible(false)`, в `TinyDictateApp::new` поле `startup_visibility`: если трей создан — окно остаётся скрытым (`Some(false)`), если трей не создался — в первом `logic` вызывается `open_from_tray` и окно показывается.
- `hotkey.rs`: пресеты `F8`, `F9`, `F6`, `Ctrl+Alt+D`, `Ctrl+Alt+Space`. Намеренно избегаем `Ctrl+Shift` и `Alt+Shift` — в Windows они переключают раскладку клавиатуры. `set_preset` сначала регистрирует новую клавишу, потом снимает старую (при занятой клавише старая продолжает работать). В `app.rs` ошибки регистрации показываются в `hotkey_err`; если контроллер на старте не создался (`None`), клик по выпадающему списку пробует `HotkeyController::new(i)` заново. В режиме push-to-talk `Released` не фильтруется дебаунсом — обрабатывается всегда.

## Команды (на Windows — в PowerShell или CMD)

Предварительные требования на Windows:
1. **Rustup** с официального `https://rustup.rs` (или `winget install Rustlang.Rustup`). Во время установки нужны **Visual Studio Build Tools** с рабочей нагрузкой «Desktop development with C++» (MSVC + Windows SDK) — `rustup` сам предложит скачать и установить. Тулчейн должен быть `stable-x86_64-pc-windows-msvc` (`rustup show` проверяет). После установки Rust **закрыть и заново открыть терминал**, чтобы обновился `PATH`.
2. **Git** (`winget install Git.Git` или `https://git-scm.com`). Git LFS не нужен.

Команды сборки и проверки:
```powershell
git clone https://github.com/smirnowww-com/tinydictate.git
cd tinydictate
cargo test                                      # unit-тесты (не трогают системный буфер обмена)
cargo run --release --bin tinydictate           # GUI-приложение (первый билд ~3–8 мин)
```

Тест движка **без микрофона и без разрешений** (очень рекомендуется сделать первым на новой ОС):
```powershell
cargo run --release --bin tinydictate-cli -- C:\полный\путь\к\sample.wav ru
```
CLI читает WAV через `hound` (в `src/worker.rs` функция `transcribe_wav`), ресемплит в 16 кГц и возвращает распознанный текст в stdout. Важно: если модели ещё не скачаны, CLI не качает их сам, а печатает путь `model_paths()` и завершается с кодом 1 — тогда сначала запустить GUI (`cargo run --release --bin tinydictate`) и нажать «Скачать модели (36 МБ)», после чего CLI сразу подхватит файлы из `C:\Users\<имя>\AppData\Local\TinyDictate\models\`.

## Что на маке уже проверено, а что ещё НЕ проверено

Проверено (macOS arm64, macOS 27.3):
- Сборка `.app` скриптом `scripts/build-mac-app.sh` (ad-hoc подпись, `Info.plist` с `NSMicrophoneUsageDescription`, `CFBundleIdentifier com.tinydictate.app`).
- `cargo test` — unit-тесты зелёные; `Cargo.toml` содержит `default-run = "tinydictate"` (команда `cargo run --release` работает однозначно).
- CLI на синтезированной речи `say` (RU и EN) распознал текст слово в слово менее чем за 0,6 с.
- GUI открывается без паники; модели подхватываются из локальной папки.
- GitHub Actions: сборка Windows (`windows-latest`, `cargo build --release --locked --bin tinydictate`) **уже прошла успешно** и упаковала `TinyDictate-Windows-x64.zip` (проверено на теге v0.1.0). Маковская джоба на `macos-latest` провисела в очереди 15 минут и была отменена — в workflow закреплён раннер `macos-14` (arm64).

**НЕ проверено (чек-лист для теста на Windows):**
1. Компиляция на Windows (`cargo test`, `cargo build --release`). Сборка Windows через GitHub Actions уже настроена в `.github/workflows/build.yml` — проверить вкладку Actions и релизы: https://github.com/smirnowww-com/tinydictate/releases
2. Захват микрофона через WASAPI (`cpal`): на Windows проверить Системные настройки → Конфиденциальность и безопасность → Микрофон → «Доступ к микрофону для настольных приложений» (Let desktop apps access your microphone) — должно быть включено, иначе `cpal` получит тишину без явной ошибки.
3. Горячая клавиша `F8` (на ноутбуках может быть мультимедийной клавишей — тогда `Fn+F8` или выбрать `Ctrl+Alt+D` в выпадающем списке). На Windows при первом нажатии проверить, что окно настроек не уводит фокус: сначала выбрать хоткей в окне TinyDictate, потом кликнуть в целевое поле ввода другой программы и нажимать хоткей, не кликая по TinyDictate.
4. Авто-вставка `Ctrl+V` (`paste_text_into_active_field` в `inject.rs`) в разные программы (Блокнот/Notepad, Telegram, браузер, Word/VS Code) и при русской раскладке клавиатуры. Проверить, что текст не затирается: старый буфер обмена должен восстанавливаться через ~0,4 с. Если в какой-то программе текст вставился пустым/не вставился — возможно, целевая программа обрабатывает Ctrl+V медленнее 400 мс (попробовать увеличить задержку восстановления буфера до 800–1000 мс, предложив правку Максу).
5. Режим «зажал и говорю» (`push_to_talk`) на Windows: не залипает ли клавиша при сворачивании окна/переключении фокуса (обработка `HotKeyState::Pressed`/`Released` в `app.rs`).
6. Первый запуск на чистой машине без моделей: кнопка «Скачать модели (36 МБ)», прогресс-бар и корректное появление папки моделей.
7. Предупреждение **SmartScreen** у скачанного из интернета неподписанного `tinydictate.exe` — ожидаемо для ad-hoc/безподписного бинарника: «Подробнее» → «Выполнить в любом случае». Подпись кода сертификатом пока не делаем.

## Особенность macOS 27.3 (на будущее, если вернёмся к маку)

В macOS 27.3+ разрешение «Универсальный доступ» для обычных приложений называется **«Обход защиты системы и приложений»** (System & App Protection Override), системный диалог больше не показывается — выдаётся вручную через «+» в этом разделе с вариантом «Обойти системную защиту» (или «Выбрать приложения» для ограниченного списка программ). При пересборке ad-hoc меняется хеш бинаря — тумблер разрешения надо передёрнуть заново.

## Git и релизы

- Коммиты и пуш в GitHub — только по явной просьбе Макса (первичный push v0.1.0 он запросил).
- Ветка `main`. `Cargo.lock` коммитим обязательно (CI собирает с `--locked`).
- Новый релиз: поднять `version` в `Cargo.toml` (и `Cargo.lock`) и запушить тег `v*`, например `git tag v0.1.1 && git push origin v0.1.1`. GitHub Actions соберёт на реальных раннерах `macos-14` и `windows-latest` и выложит в GitHub Release: `TinyDictate-macOS.zip`, `TinyDictate-Windows-x64.zip`, `source-code.zip`. Нейтральный шаблон описания релиза задан в `body` у `softprops/action-gh-release` в `.github/workflows/build.yml` (+ авто-список коммитов `generate_release_notes: true`). Перед пушем тега полезно прогнать `gh workflow run "Build TinyDictate (macOS & Windows)" --ref main`, чтобы убедиться, что Windows-код компилируется в CI (Windows-специфичный код нельзя проверить локально на macOS).
