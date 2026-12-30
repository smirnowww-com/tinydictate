use crate::autostart;
use crate::hotkey::{HotkeyController, PRESETS};
use crate::inject::{
    FocusTarget, PasteError, capture_focus_target, copy_to_clipboard, has_accessibility_permission,
    paste_text_into_active_field,
};
#[cfg(target_os = "macos")]
use crate::inject::{open_accessibility_settings, reveal_app_in_finder};
use crate::models::{DownloadProgress, HF_PAGE_URL, download_models, model_paths, models_ready};
use crate::tray::{self, TrayAction, TrayController};
use crate::worker::{WorkerCmd, WorkerEvent, spawn_worker};
use eframe::egui;
use global_hotkey::HotKeyState;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Ссылка на репозиторий с исходниками TinyDictate.
/// Замените на адрес вашего репозитория сразу после его создания на GitHub.
pub const PROJECT_SOURCE_URL: &str = "https://github.com/smirnowww-com/tinydictate";
pub const UPSTREAM_REPO_URL: &str = "https://github.com/dkaraush/tinyasr";

const LICENSE_TEXT: &str = include_str!("../LICENSE");
const THIRD_PARTY_NOTICES: &str = include_str!("../THIRD-PARTY-NOTICES.txt");

fn no_focus_target_hint() -> String {
    if cfg!(windows) {
        "не удалось определить активное окно другой программы при остановке записи (фокус был на самой TinyDictate или окно свёрнуто/недоступно — кликните в нужное текстовое поле перед диктовкой)".to_string()
    } else {
        "не удалось надёжно определить конкретное поле в фокусе при остановке записи (проверьте разрешение «Обход защиты системы и приложений» и что фокус был в текстовом поле другой программы)".to_string()
    }
}

const LANGS: &[(&str, &str)] = &[
    ("Русский", "ru"),
    ("English", "en"),
    ("Украинский", "uk"),
];

#[derive(Debug, Clone, PartialEq)]
enum ModelState {
    Missing,
    Downloading,
    LoadingIntoRam,
    Ready,
    Error(String),
}

pub struct TinyDictateApp {
    cmd_tx: mpsc::Sender<WorkerCmd>,
    ev_rx: mpsc::Receiver<WorkerEvent>,
    dl_rx: Option<mpsc::Receiver<DownloadProgress>>,

    model_state: ModelState,
    dl_stage: String,
    dl_fraction: f32,

    lang_idx: usize,
    hotkey_idx: usize,
    push_to_talk: bool,
    auto_paste: bool,
    hotwords_text: String,
    hotkey: Option<HotkeyController>,

    recording: bool,
    finishing: bool,
    stop_via_hotkey: bool,
    last_toggle: Instant,
    live_text: String,
    last_text: String,

    status_note: String,
    accessibility_ok: bool,
    last_perm_check: Instant,
    show_license: bool,
    show_about: bool,
    paste_err_rx: mpsc::Receiver<String>,
    paste_err_tx: mpsc::Sender<String>,
    hotkey_err: Option<String>,
    focus_at_stop: Option<FocusTarget>,
    tray: Option<TrayController>,
    tray_error: Option<String>,
    quit_from_tray: bool,
    window_visible: bool,
    /// Чтение реального состояния сворачивания нативного окна (winit `is_minimized` -> `NSWindow isMiniaturized`).
    /// Используем вместо `viewport.minimized`, потому что egui-winit на macOS обновляет поле только при инициализации.
    minimized_reader: std::sync::Arc<dyn Fn() -> Option<bool> + Send + Sync>,
    /// Действие по видимости при старте: Some(false) — удержать скрытым (успешный старт в трей), Some(true) — показать окно.
    startup_visibility: Option<bool>,
    autostart_status: autostart::Status,
    last_autostart_check: Instant,
    /// Небольшая нативная иконка поверх экрана во время записи (не забирает фокус).
    recording_hud: crate::hud::RecordingHud,
    show_recording_hud: bool,
    /// Момент последнего обновления непустого распознанного текста (для анимации индикатора без привязки к громкости).
    last_speech_text_at: Instant,
}

impl Default for TinyDictateApp {
    fn default() -> Self {
        Self::new(false, std::sync::Arc::new(|| None))
    }
}

impl TinyDictateApp {
    pub fn new(
        start_hidden: bool,
        minimized_reader: std::sync::Arc<dyn Fn() -> Option<bool> + Send + Sync>,
    ) -> Self {
        let (cmd_tx, ev_rx, _handle) = spawn_worker();
        let (paste_err_tx, paste_err_rx) = mpsc::channel();
        let (hotkey, hotkey_err) = match HotkeyController::new(0) {
            Ok(hk) => (Some(hk), None),
            Err(e) => (None, Some(format!("{e:#}"))),
        };
        // Значок в трее / строке меню создаётся на главном потоке, когда цикл событий уже запущен.
        // Если трей недоступен — оставляем обычную иконку в Dock (на macOS), чтобы окно не потерялось.
        let tray_res = TrayController::new();
        tray::apply_dock_visibility_mode(tray_res.is_ok());
        let tray_available = tray_res.is_ok();
        let (tray, tray_error) = match tray_res {
            Ok(t) => (Some(t), None),
            Err(e) => (None, Some(e)),
        };
        // Автозапуск с --hidden: прячем окно только если значок трея реально создан.
        // Если трей недоступен — показываем окно, чтобы у пользователя остался способ управления программой.
        let (window_visible, startup_visibility) = if start_hidden {
            if tray_available { (false, Some(false)) } else { (true, Some(true)) }
        } else {
            (true, None)
        };

        let ready_files = models_ready();
        let model_state = if ready_files {
            let _ = cmd_tx.send(WorkerCmd::LoadModels);
            ModelState::LoadingIntoRam
        } else {
            ModelState::Missing
        };

        Self {
            cmd_tx,
            ev_rx,
            dl_rx: None,
            model_state,
            dl_stage: String::new(),
            dl_fraction: 0.0,
            lang_idx: 0,
            hotkey_idx: 0,
            push_to_talk: false,
            auto_paste: true,
            hotwords_text: "pull request, commit, merge, Kubernetes, Docker, GitHub".to_string(),
            hotkey,
            recording: false,
            finishing: false,
            stop_via_hotkey: true,
            last_toggle: Instant::now() - Duration::from_secs(2),
            live_text: String::new(),
            last_text: String::new(),
            status_note: String::new(),
            accessibility_ok: has_accessibility_permission(false),
            last_perm_check: Instant::now(),
            show_license: false,
            show_about: false,
            paste_err_rx,
            paste_err_tx,
            hotkey_err,
            focus_at_stop: None,
            tray,
            tray_error,
            quit_from_tray: false,
            window_visible,
            minimized_reader,
            startup_visibility,
            autostart_status: autostart::status().unwrap_or(autostart::Status::Off),
            last_autostart_check: Instant::now(),
            recording_hud: crate::hud::RecordingHud::new(),
            show_recording_hud: crate::hud::HUD_ENABLED_BY_DEFAULT,
            last_speech_text_at: Instant::now() - Duration::from_secs(10),
        }
    }

    fn hide_to_tray(&mut self, ctx: &egui::Context) {
        self.window_visible = false;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    fn open_from_tray(&mut self, ctx: &egui::Context) {
        self.window_visible = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        tray::activate_app_window();
        ctx.request_repaint();
    }

    fn handle_tray_and_close(&mut self, ctx: &egui::Context) {
        if let Some(visible) = self.startup_visibility.take() {
            if visible {
                self.open_from_tray(ctx);
            } else {
                self.hide_to_tray(ctx);
            }
        }

        if let Some(tray) = &self.tray {
            for action in tray.poll() {
                match action {
                    TrayAction::OpenWindow => self.open_from_tray(ctx),
                    TrayAction::HideWindow => {
                        if self.tray.is_some() {
                            self.hide_to_tray(ctx);
                        }
                    }
                    TrayAction::Quit => {
                        self.quit_from_tray = true;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }

        let tray_available = self.tray.is_some();
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if tray::should_hide_to_tray(close_requested, self.quit_from_tray, tray_available) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide_to_tray(ctx);
            return;
        }

        // Кнопка сворачивания (включая жёлтую кнопку macOS) прячет окно в трей.
        // Читаем нативное состояние окна через winit `is_minimized` — не `viewport.minimized`,
        // которое egui-winit на macOS обновляет только при создании окна.
        let native_minimized = if tray_available && !self.quit_from_tray && self.window_visible {
            (self.minimized_reader)()
        } else {
            None
        };
        if tray::should_minimize_to_tray(native_minimized, self.quit_from_tray, tray_available, self.window_visible) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            self.hide_to_tray(ctx);
        }
    }

    fn start_download(&mut self, force: bool) {
        if self.model_state == ModelState::Downloading {
            return;
        }
        let (tx, rx) = mpsc::channel::<DownloadProgress>();
        thread::spawn(move || {
            if let Err(e) = download_models(tx.clone(), force) {
                let _ = tx.send(DownloadProgress {
                    stage: "Ошибка загрузки".to_string(),
                    file_bytes: 0,
                    file_total: 0,
                    overall_fraction: 0.0,
                    done: true,
                    error: Some(format!("{e:#}")),
                });
            }
        });
        self.dl_rx = Some(rx);
        self.dl_fraction = 0.0;
        self.dl_stage = "Подключение к HuggingFace…".to_string();
        self.model_state = ModelState::Downloading;
    }

    fn hotwords(&self) -> Vec<String> {
        self.hotwords_text
            .split([',', ';', '\n'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }

    fn start_recording(&mut self, via_hotkey: bool) {
        if self.model_state != ModelState::Ready || self.recording || self.finishing {
            return;
        }
        let lang = LANGS[self.lang_idx].1.to_string();
        self.live_text.clear();
        self.status_note.clear();
        if self.cmd_tx
            .send(WorkerCmd::StartRecording {
                lang,
                hotwords: self.hotwords(),
            })
            .is_ok()
        {
            // Флаг ставим сразу, чтобы UI мгновенно отреагировал.
            self.recording = true;
            self.finishing = false;
            self.stop_via_hotkey = via_hotkey;
            self.focus_at_stop = None;
            self.last_speech_text_at = Instant::now() - Duration::from_secs(10);
        }
    }

    fn stop_recording(&mut self, via_hotkey: bool) {
        if !self.recording {
            return;
        }
        // Прячем иконку-индикатор ДО захвата цели вставки, чтобы она никак не могла на неё повлиять.
        self.recording_hud.hide_now();
        self.stop_via_hotkey = via_hotkey;
        // Запоминаем конкретное поле в фокусе на момент остановки записи (PID + фокусный элемент и окно).
        // Если за время финального распознавания поле, чат, окно или приложение сменится,
        // либо цель нельзя будет надёжно определить — автовставка будет отменена.
        self.focus_at_stop = if via_hotkey { capture_focus_target() } else { None };
        self.finishing = true;
        let _ = self.cmd_tx.send(WorkerCmd::StopRecording);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        // Прогресс скачивания моделей.
        if let Some(rx) = &self.dl_rx {
            let events: Vec<DownloadProgress> = rx.try_iter().collect();
            for ev in events {
                self.dl_stage = ev.stage;
                self.dl_fraction = ev.overall_fraction;
                if ev.done {
                    self.dl_rx = None;
                    if let Some(err) = ev.error {
                        self.model_state = ModelState::Error(err);
                    } else {
                        self.model_state = ModelState::LoadingIntoRam;
                        let _ = self.cmd_tx.send(WorkerCmd::LoadModels);
                    }
                    break;
                }
            }
        }

        // События движка распознавания.
        while let Ok(ev) = self.ev_rx.try_recv() {
            match ev {
                WorkerEvent::ModelsLoading => {
                    self.model_state = ModelState::LoadingIntoRam;
                }
                WorkerEvent::ModelsLoaded { .. } => {
                    self.model_state = ModelState::Ready;
                    self.status_note = "Модели загружены. Можно диктовать!".to_string();
                }
                WorkerEvent::ModelsError(e) => {
                    self.model_state = ModelState::Error(e);
                    self.recording = false;
                    self.finishing = false;
                }
                WorkerEvent::RecordingStarted => {
                    self.recording = true;
                    self.finishing = false;
                    self.live_text.clear();
                    self.last_speech_text_at = Instant::now() - Duration::from_secs(10);
                }
                WorkerEvent::LiveText { text } => {
                    if !text.trim().is_empty() {
                        self.last_speech_text_at = Instant::now();
                    }
                    self.live_text = text;
                }
                WorkerEvent::Finishing => {
                    self.finishing = true;
                }
                WorkerEvent::DictationFinished { text } => {
                    self.recording = false;
                    self.finishing = false;
                    // Очищаем черновик live_text и сохраняем именно финальный текст —
                    // чтобы в окне и при копировании показывалось одно и то же.
                    self.live_text.clear();
                    self.last_text = text.clone();

                    if text.trim().is_empty() {
                        self.status_note =
                            "Речь не распознана (тишина или слишком короткая фраза).".to_string();
                    } else if self.auto_paste && self.stop_via_hotkey {
                        let target = self.focus_at_stop.take();
                        let err_tx = self.paste_err_tx.clone();
                        thread::spawn(move || {
                            // Поле уже запомнено в focus_at_stop. В тестовой сборке с feature
                            // `manual-paste-delay` даём ~2 с спокойно перейти в другое поле.
                            #[cfg(feature = "manual-paste-delay")]
                            thread::sleep(Duration::from_millis(2000));
                            thread::sleep(Duration::from_millis(80));
                            let result = match target {
                                Some(target) => paste_text_into_active_field(&text, Some(&target)),
                                None => Err(PasteError::not_sent(no_focus_target_hint())),
                            };
                            if let Err(e) = result {
                                // Никакого автоматического копирования в буфер при отмене/сбое:
                                // там мог быть восстановленный снимок или новые данные пользователя.
                                let _ = err_tx.send(e.user_message(true));
                            }
                        });
                    } else if !self.auto_paste {
                        match copy_to_clipboard(&text) {
                            Ok(()) => {
                                self.status_note =
                                    "Готово: текст скопирован в буфер обмена. Кликните в нужное поле и нажмите Ctrl+V / Cmd+V."
                                        .to_string();
                            }
                            Err(e) => {
                                self.status_note = format!("Распознано, но не скопировалось в буфер: {e}");
                            }
                        }
                    } else {
                        self.status_note =
                            "Текст готов. Нажмите «Вставить в поле (через 3 с)» и кликните в нужное место."
                                .to_string();
                    }
                }
                WorkerEvent::Error(e) => {
                    self.status_note = e;
                    self.recording = false;
                    self.finishing = false;
                }
            }
        }

        for err in self.paste_err_rx.try_iter() {
            self.status_note = err;
        }

        // Горячие клавиши.
        if let Some(hk) = &self.hotkey {
            for state in hk.poll_states() {
                let now = Instant::now();
                if self.push_to_talk {
                    match state {
                        HotKeyState::Pressed => {
                            // Защита только от повторных Pressed при удержании клавиши.
                            if now.duration_since(self.last_toggle) >= Duration::from_millis(150) {
                                self.last_toggle = now;
                                self.start_recording(true);
                            }
                        }
                        HotKeyState::Released => {
                            // Отпускание НЕ фильтруем по времени: короткий клик (<300 мс)
                            // обязан остановить запись, иначе микрофон останется включённым.
                            if self.recording && !self.finishing {
                                self.last_toggle = now;
                                self.stop_recording(true);
                            }
                        }
                    }
                } else if state == HotKeyState::Pressed {
                    if now.duration_since(self.last_toggle) < Duration::from_millis(350) {
                        continue;
                    }
                    self.last_toggle = now;
                    if self.recording && !self.finishing {
                        self.stop_recording(true);
                    } else if !self.recording {
                        self.start_recording(true);
                    }
                }
            }
        }

        // Периодическая проверка фактического состояния записи автозапуска (раз в 3 с).
        if self.last_autostart_check.elapsed() >= Duration::from_secs(3) {
            if let Ok(st) = autostart::status() {
                self.autostart_status = st;
            }
            self.last_autostart_check = Instant::now();
        }

        // Периодическая проверка прав Accessibility на macOS.
        if !self.accessibility_ok && self.last_perm_check.elapsed() > Duration::from_secs(2) {
            self.accessibility_ok = has_accessibility_permission(false);
            self.last_perm_check = Instant::now();
        }

        let show_hud = crate::hud::should_show_hud(self.show_recording_hud, self.recording, self.finishing);
        let speech_now = show_hud
            && crate::hud::is_speech_active(
                self.last_speech_text_at,
                Instant::now(),
                Duration::from_millis(crate::hud::SPEECH_HOLD_MS),
            );
        self.recording_hud.sync(show_hud, speech_now);

        ctx.request_repaint_after(Duration::from_millis(60));
    }

    fn refresh_autostart_status(&mut self) {
        self.last_autostart_check = Instant::now();
        if let Ok(st) = autostart::status() {
            self.autostart_status = st;
        }
    }

    fn draw_autostart_section(&mut self, ui: &mut egui::Ui) {
        // Блок НАМЕРЕННО находится вне add_enabled_ui(модели готовы): галочку и старую запись
        // можно отключить или переписать всегда, даже до скачивания моделей или при их ошибке.
        ui.add_space(4.0);
        let mut checked = self.autostart_status == autostart::Status::OnCurrent;
        if ui
            .checkbox(&mut checked, "Запускать при входе в систему (сразу в трей)")
            .on_hover_text("При входе в Windows/macOS TinyDictate будет запускаться фоном с аргументом --hidden (без открытия окна). Ручной запуск по-прежнему открывает настройки.")
            .changed()
        {
            match autostart::set_enabled(checked) {
                Ok(()) => {
                    self.status_note = if checked {
                        "Автозапуск включён для текущего расположения программы — сработает при следующем входе".to_string()
                    } else {
                        "Автозапуск отключён".to_string()
                    };
                }
                Err(e) => {
                    self.status_note = format!("Не удалось изменить автозапуск: {e}");
                }
            }
            self.refresh_autostart_status();
        }

        if let autostart::Status::StalePath(old) = &self.autostart_status {
            ui.colored_label(
                egui::Color32::YELLOW,
                "Автозапуск сейчас прописан для старого или другого пути — для этой копии программы он не сработает:",
            );
            ui.small(old);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Обновить путь на текущую копию").clicked() {
                    if let Err(e) = autostart::set_enabled(true) {
                        self.status_note = format!("Не удалось обновить автозапуск: {e}");
                    } else {
                        self.status_note = "Путь автозапуска обновлён на текущий бинарник".to_string();
                    }
                    self.refresh_autostart_status();
                }
                if ui.button("Удалить старую запись").clicked() {
                    if let Err(e) = autostart::set_enabled(false) {
                        self.status_note = format!("Не удалось удалить запись автозапуска: {e}");
                    } else {
                        self.status_note = "Старая запись автозапуска удалена".to_string()
                    }
                    self.refresh_autostart_status();
                }
            });
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        ui.vertical(|ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading("TinyDictate");
                if self.tray.is_some() && ui.button("Свернуть в трей").clicked() {
                    self.hide_to_tray(ui.ctx());
                }
            });
            if self.tray.is_some() {
                ui.label(
                    egui::RichText::new("Значок приложения живёт в трее / строке меню: крестик и сворачивание прячут окно, но горячая клавиша продолжает работать. Полный выход — через меню значка «Закрыть TinyDictate».")
                        .small()
                        .weak(),
                );
            }
            if let Some(err) = &self.tray_error {
                ui.label(egui::RichText::new(format!("Значок в трее недоступен ({err}) — окно работает в обычном режиме.")).small().weak());
            }
            ui.label("Офлайн-диктовка в любое поле ввода. Движок tinyasr (GPL-3.0).");

            ui.add_space(10.0);

            // Статус моделей и скачивание.
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_width(ui.available_width());
                match &self.model_state {
                    ModelState::Missing => {
                        ui.colored_label(egui::Color32::YELLOW, "● Модели распознавания ещё не скачаны");
                        ui.label(
                            "При первом запуске скачаются оригинальные модели (~36 МБ) с официального репозитория HuggingFace автора.",
                        );
                        ui.label("Лицензия моделей: GPL-3.0.");
                        if ui.button("⬇ Скачать модели (36 МБ)").clicked() {
                            self.start_download(false);
                        }
                        ui.hyperlink_to("Страница моделей на HuggingFace", HF_PAGE_URL);
                    }
                    ModelState::Downloading => {
                        ui.label(&self.dl_stage);
                        ui.add(egui::ProgressBar::new(self.dl_fraction).show_percentage());
                    }
                    ModelState::LoadingIntoRam => {
                        ui.label("⏳ Загрузка моделей в оперативную память…");
                    }
                    ModelState::Ready => {
                        let p = model_paths();
                        ui.colored_label(egui::Color32::from_rgb(80, 210, 110), "● Модели готовы (на устройстве)");
                        ui.small(format!("Папка моделей: {}", p.asr.parent().unwrap_or(&p.asr).display()));
                    }
                    ModelState::Error(e) => {
                        ui.colored_label(egui::Color32::LIGHT_RED, format!("Ошибка: {e}"));
                        if ui.button("Перекачать модели заново (если файлы повреждены)").clicked() {
                            self.start_download(true);
                        }
                    }
                }
            });

            ui.add_space(8.0);

            // Настройки диктовки.
            ui.add_enabled_ui(self.model_state == ModelState::Ready && !self.recording, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Язык речи:");
                    egui::ComboBox::from_id_salt("lang_combo")
                        .selected_text(LANGS[self.lang_idx].0)
                        .show_ui(ui, |ui| {
                            for (i, (label, _)) in LANGS.iter().enumerate() {
                                ui.selectable_value(&mut self.lang_idx, i, *label);
                            }
                        });

                    ui.add_space(12.0);
                    ui.label("Горячая клавиша:");
                    egui::ComboBox::from_id_salt("hotkey_combo")
                        .selected_text(PRESETS[self.hotkey_idx].label)
                        .show_ui(ui, |ui| {
                            for (i, p) in PRESETS.iter().enumerate() {
                                if ui.selectable_label(self.hotkey_idx == i, p.label).clicked() {
                                    if self.hotkey.is_none() {
                                        // Стартовая регистрация не удалась — пробуем создать контроллер заново.
                                        match HotkeyController::new(i) {
                                            Ok(hk) => {
                                                self.hotkey = Some(hk);
                                                self.hotkey_idx = i;
                                                self.hotkey_err = None;
                                            }
                                            Err(e) => {
                                                self.hotkey_err = Some(format!(
                                                    "Клавиша «{}» недоступна: {e}. Выберите другую клавишу.",
                                                    p.label
                                                ));
                                            }
                                        }
                                    } else if let Some(hk) = self.hotkey.as_mut() {
                                        match hk.set_preset(i) {
                                            Ok(()) => {
                                                self.hotkey_idx = i;
                                                self.hotkey_err = None;
                                            }
                                            Err(e) => {
                                                self.hotkey_err = Some(format!(
                                                    "Не переключилось на «{}»: {e} — оставлена предыдущая клавиша.",
                                                    p.label
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                        });
                });

                if let Some(err) = &self.hotkey_err {
                    ui.colored_label(egui::Color32::LIGHT_RED, err);
                }

                draw_mode_checkboxes(ui, &mut self.push_to_talk, &mut self.auto_paste);

                ui.horizontal(|ui| {
                    ui.label("Горячие слова (через запятую):");
                    ui.text_edit_singleline(&mut self.hotwords_text);
                });
            });

            ui.checkbox(&mut self.show_recording_hud, "Показывать иконку записи на экране")
                .on_hover_text("Небольшой значок по центру экрана только во время записи. Он прозрачен для кликов и не забирает фокус у текстового поля.");

            self.draw_autostart_section(ui);

            ui.add_space(10.0);

            // Кнопка управления записью.
            ui.horizontal(|ui| {
                let (label, color) = if self.finishing {
                    ("Обработка финального прохода…".to_string(), egui::Color32::GRAY)
                } else if self.recording {
                    ("■ Остановить (или клавиша)".to_string(), egui::Color32::from_rgb(220, 70, 70))
                } else {
                    ("● Начать диктовку (или клавиша)".to_string(), egui::Color32::from_rgb(60, 170, 90))
                };
                let btn = egui::Button::new(egui::RichText::new(label).size(16.0).color(egui::Color32::WHITE))
                    .fill(color)
                    .min_size(egui::vec2(280.0, 38.0));
                if ui.add_enabled(self.model_state == ModelState::Ready, btn).clicked() {
                    if self.recording && !self.finishing {
                        self.stop_recording(false);
                    } else if !self.recording {
                        self.start_recording(false);
                    }
                }
            });

            ui.add_space(6.0);
            let current = if self.recording || self.finishing {
                &self.live_text
            } else {
                &self.last_text
            };
            ui.label(if self.recording { "Текст (идёт распознавание):" } else { "Последний результат:" });
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.set_min_height(64.0);
                ui.set_width(ui.available_width());
                ui.label(if current.is_empty() { "…" } else { current });
            });

            ui.horizontal_wrapped(|ui| {
                if ui.button("Копировать результат").clicked() && !self.last_text.is_empty() {
                    match copy_to_clipboard(&self.last_text) {
                        Ok(()) => self.status_note = "Скопировано в буфер обмена".to_string(),
                        Err(e) => self.status_note = e.to_string(),
                    }
                }
                if ui
                    .button("Вставить в поле (через 3 с — кликните в нужное место)")
                    .on_hover_text("У вас будет 3 секунды, чтобы переключиться в нужное приложение и кликнуть в поле ввода")
                    .clicked()
                    && !self.last_text.is_empty()
                {
                    let text = self.last_text.clone();
                    let err_tx = self.paste_err_tx.clone();
                    thread::spawn(move || {
                        thread::sleep(Duration::from_secs(3));
                        if let Err(e) = paste_text_into_active_field(&text, None) {
                            let _ = err_tx.send(e.user_message(false));
                        }
                    });
                    self.status_note =
                        "Вставка через 3 секунды — переключитесь и кликните в нужное поле ввода".to_string();
                }
            });

            if !self.status_note.is_empty() {
                ui.label(egui::RichText::new(&self.status_note).small());
            }

            // Разрешения macOS.
            #[cfg(target_os = "macos")]
            if !self.accessibility_ok && !self.auto_paste {
                ui.label(
                    egui::RichText::new(
                        "Режим без доступа к управлению: нужен только «Микрофон». Готовый текст сам кладётся в буфер — вы нажимаете Cmd+V сами.",
                    )
                    .small()
                    .weak(),
                );
            }
            #[cfg(target_os = "macos")]
            if !self.accessibility_ok && self.auto_paste {
                ui.add_space(6.0);
                egui::Frame::group(ui.style())
                    .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgb(220, 170, 50)))
                    .show(ui, |ui| {
                        ui.colored_label(
                            egui::Color32::YELLOW,
                            "Для авто-вставки (нажатия Cmd+V вместо тебя) нужно разрешение на управление Mac. В macOS 27.3+ оно называется «Обход защиты системы и приложений» (на старых macOS — «Универсальный доступ»).",
                        );
                        ui.label("С macOS 27.3 Apple больше не показывает системный диалог — разрешение выдаётся только вручную в настройках:\n1) Нажми кнопку ниже — откроется нужный раздел (это и есть «Обход защиты системы и приложений», несмотря на ссылку Accessibility).\n2) Нажми «+» и выбери TinyDictate (или перетащи его значок из «Показать в Finder» в список).\n3) Для вставки в любую программу выбери «Обойти системную защиту». (Если диктуешь только в пару конкретных программ — можно выбрать «Выбрать приложения» и ограничить список ими.)\nГотово — жёлтая рамка исчезнет сама через пару секунд. Либо просто выключи галочку «Вставлять в поле автоматически» выше — тогда никакой доступ к управлению не нужен.");
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Открыть раздел в Системных настройках").clicked() {
                                self.accessibility_ok = has_accessibility_permission(false);
                                if !self.accessibility_ok {
                                    open_accessibility_settings();
                                    self.status_note =
                                        "В настройках нажмите «+», добавьте TinyDictate и выберите «Обойти системную защиту»"
                                            .to_string();
                                }
                            }
                            if ui.button("Показать в Finder").clicked() {
                                reveal_app_in_finder();
                            }
                        });
                    });
            }

            ui.add_space(10.0);
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Лицензия GPL-3.0").clicked() {
                    self.show_license = true;
                }
                if ui.button("О программе и исходники").clicked() {
                    self.show_about = true;
                }
            });
        });

        // Модальные/всплывающие окна.
        let ctx = ui.ctx().clone();
        if self.show_license {
            egui::Window::new("Лицензия GNU GPL-3.0")
                .open(&mut self.show_license)
                .default_size([720.0, 520.0])
                .show(&ctx, |ui| {
                    ui.label("TinyDictate распространяется под лицензией GNU General Public License v3.0 или новее (GPL-3.0-or-later).");
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.monospace(LICENSE_TEXT);
                    });
                });
        }

        if self.show_about {
            egui::Window::new("О программе и исходный код")
                .open(&mut self.show_about)
                .default_size([680.0, 520.0])
                .show(&ctx, |ui| {
                    ui.heading(format!("TinyDictate {}", env!("CARGO_PKG_VERSION")));
                    ui.label("Программа поставляется без каких-либо гарантий (as is) в соответствии с GPL-3.0.");
                    ui.add_space(6.0);
                    ui.label("Лицензия приложения и движка: GPL-3.0-or-later.");
                    ui.label("Исходный код TinyDictate (соответствующая версия):");
                    ui.hyperlink_to(PROJECT_SOURCE_URL, PROJECT_SOURCE_URL);
                    ui.add_space(4.0);
                    ui.label("Официальный движок tinyasr и исходные модели:");
                    ui.hyperlink_to(UPSTREAM_REPO_URL, UPSTREAM_REPO_URL);
                    ui.hyperlink_to(HF_PAGE_URL, HF_PAGE_URL);
                    ui.add_space(8.0);
                    ui.separator();
                    ui.label("Уведомления сторонних компонентов:");
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.monospace(THIRD_PARTY_NOTICES);
                    });
                });
        }
    }
}

/// Чекбоксы режимов диктовки рисуются друг под другом (не в одну строку), чтобы гарантированно
/// помещаться в минимальную ширину окна 680 pt. Возвращает их экранные прямоугольники для тестов вёрстки.
fn draw_mode_checkboxes(ui: &mut egui::Ui, push_to_talk: &mut bool, auto_paste: &mut bool) -> (egui::Rect, egui::Rect) {
    let paste_label = if cfg!(windows) {
        "Вставлять в поле автоматически (Ctrl+V)"
    } else {
        "Вставлять в поле автоматически (Cmd+V)"
    };
    let paste_hint = if cfg!(windows) {
        "Выкл: программа кладёт текст в буфер обмена, а вы нажимаете Ctrl+V сами. Вкл: вставляет в поле/окно, которое было в фокусе при остановке. Строго проверяются приложение и активное окно; если при остановке системе был известен конкретный контрол или элемент UIA, то перед вставкой он тоже должен совпадать. В программах, которые отдают только окно без конкретного поля, проверяется только это окно."
    } else {
        "Выкл: программа сама кладёт текст в буфер обмена, а вы нажимаете Cmd+V сами — специальное разрешение на управление Mac НЕ нужно. Вкл: вставляет сразу в поле под курсором, но требует разрешение на эмуляцию клавиш."
    };
    let r1 = ui.checkbox(push_to_talk, "Режим «зажал и говорю» (иначе: нажал — нажал)");
    let r2 = ui.checkbox(auto_paste, paste_label).on_hover_text(paste_hint);
    (r1.rect, r2.rect)
}

impl eframe::App for TinyDictateApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray_and_close(ctx);
        // poll() внутри вызывает request_repaint_after(60 мс) — поэтому даже при скрытом
        // окне eframe продолжает вызывать logic() (через update_logic_only) и хоткеи работают.
        self.poll(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| {
            draw_main_scrollable(ui, |ui| self.draw(ui));
        });
    }
}

/// Вертикальная прокрутка содержимого главного окна: если окно не растянуто по высоте,
/// кнопки и нижние блоки (предупреждения, настройки, лицензия) можно пролистать.
/// Один виджет egui работает и на macOS (трекпад/колесо), и на Windows (колесо/ползунок).
fn draw_main_scrollable(
    ui: &mut egui::Ui,
    add_contents: impl FnOnce(&mut egui::Ui),
) -> egui::scroll_area::ScrollAreaOutput<()> {
    egui::ScrollArea::vertical()
        .id_salt("main_window_scroll")
        .auto_shrink([false, false])
        .show(ui, add_contents)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_paste_not_sent_error_offers_manual_copy_without_touching_clipboard() {
        for msg in [
            "фокусное поле сменилось",
            "содержимое буфера обмена изменилось",
            "нет права на эмуляцию клавиатуры",
        ] {
            let text = PasteError::not_sent(msg).user_message(true);
            assert!(text.contains("Авто-вставка отменена"));
            assert!(text.contains(msg));
            assert!(text.contains("«Копировать результат»"));
            assert!(text.contains("«Последнем результате»"));
            assert!(!text.contains("уже скопирован в буфер"));
        }
    }

    #[test]
    fn sent_paste_restore_failure_warns_not_to_paste_twice() {
        let text = PasteError::SentBufferNotRestored("writeObjects error".into()).user_message(true);
        assert!(text.contains("уже отправлена"));
        assert!(text.contains("Не вставляйте текст повторно"));
        assert!(text.contains("«Последнем результате»"));
        assert!(!text.contains("Авто-вставка отменена"));
        assert!(!text.contains("«Копировать результат» для ручной вставки"));
    }

    #[test]
    fn mode_checkboxes_fit_within_680_and_780_width_without_clipping() {
        for width in [680.0_f32, 780.0] {
            let ctx = egui::Context::default();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 720.0))),
                ..Default::default()
            };
            let mut r1 = false;
            let mut r2 = true;
            let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
            let mut avail_right = 0.0_f32;
            let mut output = ctx.run_ui(input, |root_ui| {
                avail_right = root_ui.max_rect().right();
                rects = draw_mode_checkboxes(root_ui, &mut r1, &mut r2);
            });
            output.textures_delta.clear(); // Текстуры не отрисовываем в headless-тесте — дельты очищаем перед Drop.
            assert!(rects.0.right() <= avail_right, "первый чекбокс помещается в ширину {width}: {:?} > {avail_right}", rects.0);
            assert!(rects.1.right() <= avail_right, "второй чекбокс помещается в ширину {width}: {:?} > {avail_right}", rects.1);
            assert!(rects.1.min.y > rects.0.min.y, "чекбоксы идут вертикально друг под другом");
            assert!(avail_right <= width);
            drop(output);
        }
    }

    #[test]
    fn main_content_scrolls_vertically_in_small_window() {
        let ctx = egui::Context::default();
        let run_frame = |dt: f64, scroll_delta: f32| -> (f32, f32, f32) {
            let mut events = vec![egui::Event::PointerMoved(egui::pos2(320.0, 180.0))];
            if scroll_delta != 0.0 {
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    source: egui::MouseWheelSource::Wheel,
                    delta: egui::vec2(0.0, scroll_delta),
                    modifiers: egui::Modifiers::default(),
                    phase: egui::TouchPhase::Move,
                });
            }
            let mut input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 360.0))),
                events,
                ..Default::default()
            };
            input.time = Some(dt);
            let mut offset_y = 0.0_f32;
            let mut content_h = 0.0_f32;
            let mut inner_h = 0.0_f32;
            let mut output = ctx.run_ui(input, |root_ui| {
                let out = draw_main_scrollable(root_ui, |ui| {
                    ui.add_space(1200.0);
                });
                offset_y = out.state.clamped_offset().y;
                content_h = out.content_size.y;
                inner_h = out.inner_rect.height();
            });
            output.textures_delta.clear();
            drop(output);
            (offset_y, content_h, inner_h)
        };

        let (off0, ch, ih) = run_frame(0.0, 0.0);
        assert_eq!(off0, 0.0, "в начале прокрутка наверху");
        assert!(ch > ih, "контент выше маленького окна — скролл нужен и доступен");

        // Колесо мыши вниз + ~15 кадров плавного скролла (как реальная прокрутка в окне).
        run_frame(0.016, -240.0);
        let mut off = 0.0;
        for i in 2..20 {
            (off, _, _) = run_frame(0.016 * i as f64, 0.0);
        }
        assert!(off > 1.0, "после прокрутки колесом мыши контент прокрутился вниз (offset={off})");
    }
}
