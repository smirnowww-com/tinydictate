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
    logo_tex: Option<egui::TextureHandle>,
    mic_tex: Option<egui::TextureHandle>,
    show_perm_steps: bool,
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
            logo_tex: None,
            mic_tex: None,
            show_perm_steps: false,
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

    fn ensure_ui_textures(&mut self, ctx: &egui::Context) {
        if self.logo_tex.is_none() {
            let data = crate::icons::window_icon_data();
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [data.width as usize, data.height as usize],
                &data.rgba,
            );
            self.logo_tex = Some(ctx.load_texture("brand_logo", img, egui::TextureOptions::LINEAR));
        }
        if self.mic_tex.is_none() {
            let size = crate::icons::MIC_GLYPH_SIZE as usize;
            let img = egui::ColorImage::from_rgba_unmultiplied(
                [size, size],
                crate::icons::mic_glyph_rgba(),
            );
            self.mic_tex = Some(ctx.load_texture("mic_glyph_btn", img, egui::TextureOptions::LINEAR));
        }
    }

    fn apply_hotkey_preset(&mut self, i: usize) {
        if i == self.hotkey_idx && self.hotkey.is_some() {
            return;
        }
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
                        PRESETS[i].label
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
                        PRESETS[i].label
                    ));
                }
            }
        }
    }

    /// Строка автозапуска с тумблером (всегда активна, независимо от готовности моделей).
    fn draw_autostart_row(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Запускать при входе").size(13.0).color(palette::TEXT_SOFT));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let on = self.autostart_status == autostart::Status::OnCurrent;
                let resp = draw_toggle(ui, on)
                    .on_hover_text("При входе в систему TinyDictate будет запускаться фоном в трей (--hidden), без открытия окна. Ручной запуск открывает настройки.");
                if resp.clicked() {
                    let enable = !on;
                    match autostart::set_enabled(enable) {
                        Ok(()) => {
                            self.status_note = if enable {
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
            });
        });

        if let autostart::Status::StalePath(old) = &self.autostart_status {
            ui.add_space(2.0);
            ui.colored_label(
                palette::AMBER,
                egui::RichText::new("Запись автозапуска указывает на старую копию программы").size(12.0),
            );
            ui.add(
                egui::Label::new(egui::RichText::new(old).size(11.5).color(palette::TEXT_MUTED)).wrap(),
            );
            ui.horizontal_wrapped(|ui| {
                if ui.button("Обновить путь").clicked() {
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
        self.ensure_ui_textures(ui.ctx());
        ui.vertical(|ui| {
            ui.set_min_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 12.0;
            ui.spacing_mut().button_padding = egui::vec2(10.0, 5.0);

            // ---- 1. Шапка: лого, название, чипы статуса и кнопки трея/справки ----
            ui.horizontal(|ui| {
                if let Some(tex) = &self.logo_tex {
                    ui.image((tex.id(), egui::vec2(38.0, 38.0)));
                }
                ui.vertical(|ui| {
                    ui.add_space(1.0);
                    ui.label(egui::RichText::new("TinyDictate").size(20.0).strong().color(palette::TEXT));
                    ui.label(egui::RichText::new("Офлайн-диктовка голосом").size(12.0).color(palette::TEXT_DIM));
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("i").size(15.0).strong().color(palette::MINT_SOFT))
                                .fill(palette::CARD)
                                .stroke(egui::Stroke::new(1.0, palette::STROKE))
                                .corner_radius(egui::CornerRadius::same(10))
                                .min_size(egui::vec2(32.0, 32.0)),
                        )
                        .on_hover_text("О программе и исходники")
                        .clicked()
                    {
                        self.show_about = true;
                    }
                    if self.tray.is_some()
                        && ui
                            .add(
                                egui::Button::new(egui::RichText::new("—").size(14.0).color(palette::TEXT_MUTED))
                                    .fill(palette::CARD)
                                    .stroke(egui::Stroke::new(1.0, palette::STROKE))
                                    .corner_radius(egui::CornerRadius::same(10))
                                    .min_size(egui::vec2(32.0, 32.0)),
                            )
                            .on_hover_text("Свернуть в трей (окно скроется, хоткей продолжит работать)")
                            .clicked()
                    {
                        self.hide_to_tray(ui.ctx());
                    }

                    // Чип разрешений (на macOS при выключенной автовставке управление не требуется).
                    if cfg!(target_os = "macos") && !self.accessibility_ok {
                        if self.auto_paste {
                            if draw_chip(
                                ui,
                                "Нужен доступ к вставке",
                                palette::AMBER,
                                palette::AMBER,
                                egui::Color32::from_rgba_unmultiplied(251, 191, 36, 18),
                                egui::Color32::from_rgba_unmultiplied(251, 191, 36, 60),
                            )
                            .on_hover_text("Открыть инструкцию и кнопки выдачи разрешения")
                            .clicked()
                            {
                                self.show_perm_steps = true;
                            }
                        } else {
                            draw_chip(
                                ui,
                                "Режим буфера",
                                palette::MINT,
                                palette::MINT_SOFT,
                                egui::Color32::from_rgba_unmultiplied(15, 118, 110, 28),
                                egui::Color32::from_rgba_unmultiplied(94, 234, 212, 45),
                            )
                            .on_hover_text("Доступ к управлению Mac не нужен: текст копируется в буфер, вставляете Cmd+V сами");
                        }
                    } else {
                        draw_chip(
                            ui,
                            "Разрешения ок",
                            palette::MINT,
                            palette::MINT_SOFT,
                            egui::Color32::from_rgba_unmultiplied(15, 118, 110, 28),
                            egui::Color32::from_rgba_unmultiplied(94, 234, 212, 45),
                        )
                        .on_hover_text("Доступные права проверены — диктовка готова к работе");
                    }

                    match &self.model_state {
                        ModelState::Ready => {
                            let folder = model_paths()
                                .asr
                                .parent()
                                .map(|p| p.display().to_string())
                                .unwrap_or_default();
                            draw_chip(
                                ui,
                                "Модели готовы",
                                palette::MINT,
                                palette::MINT_SOFT,
                                egui::Color32::from_rgba_unmultiplied(15, 118, 110, 28),
                                egui::Color32::from_rgba_unmultiplied(94, 234, 212, 45),
                            )
                            .on_hover_text(format!("Модели на устройстве:\n{folder}"));
                        }
                        ModelState::Missing => {
                            draw_chip(
                                ui,
                                "Модели не скачаны",
                                palette::AMBER,
                                palette::AMBER,
                                egui::Color32::from_rgba_unmultiplied(251, 191, 36, 18),
                                egui::Color32::from_rgba_unmultiplied(251, 191, 36, 60),
                            );
                        }
                        ModelState::Downloading => {
                            let text = format!("Загрузка {}%", (self.dl_fraction * 100.0).round() as u32);
                            draw_chip(
                                ui,
                                &text,
                                palette::MINT,
                                palette::MINT_SOFT,
                                palette::CARD,
                                palette::STROKE,
                            );
                        }
                        ModelState::LoadingIntoRam => {
                            draw_chip(
                                ui,
                                "Загрузка в память…",
                                palette::MINT,
                                palette::MINT_SOFT,
                                palette::CARD,
                                palette::STROKE,
                            );
                        }
                        ModelState::Error(_) => {
                            draw_chip(
                                ui,
                                "Ошибка моделей",
                                palette::DANGER,
                                palette::DANGER,
                                palette::CARD,
                                palette::STROKE,
                            );
                        }
                    }
                });
            });

            if let Some(err) = &self.tray_error {
                ui.label(
                    egui::RichText::new(format!("Значок в трее недоступен ({err}) — окно работает в обычном режиме."))
                        .size(11.5)
                        .color(palette::TEXT_DIM),
                );
            }

            // ---- Карточка моделей (только когда они не готовы; путь — в тултипе чипа) ----
            if self.model_state != ModelState::Ready {
                card_frame().show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match &self.model_state {
                        ModelState::Missing => {
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(palette::AMBER, egui::RichText::new("● Модели распознавания ещё не скачаны").size(13.5).strong());
                            });
                            ui.horizontal_wrapped(|ui| {
                                if ui
                                    .button(egui::RichText::new("Скачать модели (36 МБ)").color(palette::MINT))
                                    .clicked()
                                {
                                    self.start_download(false);
                                }
                                ui.hyperlink_to("Страница на HuggingFace", HF_PAGE_URL);
                            });
                            ui.label(
                                egui::RichText::new("Оригинальные модели (~36 МБ) с официального HuggingFace автора · лицензия GPL-3.0")
                                    .size(11.5)
                                    .color(palette::TEXT_DIM),
                            );
                        }
                        ModelState::Downloading => {
                            ui.label(egui::RichText::new(&self.dl_stage).size(13.0).color(palette::TEXT));
                            ui.add(egui::ProgressBar::new(self.dl_fraction).show_percentage());
                        }
                        ModelState::LoadingIntoRam => {
                            ui.colored_label(palette::MINT, "Загрузка моделей в оперативную память…");
                        }
                        ModelState::Error(e) => {
                            ui.colored_label(palette::DANGER, format!("Ошибка: {e}"));
                            if ui.button("Перекачать модели заново").clicked() {
                                self.start_download(true);
                            }
                        }
                        ModelState::Ready => {}
                    }
                });
            }

            // ---- 2. Герой-карточка записи ----
            egui::Frame::NONE
                .fill(palette::HERO)
                .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(94, 234, 212, 48)))
                .corner_radius(egui::CornerRadius::same(20))
                .inner_margin(egui::Margin::symmetric(20, 14))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 9.0;
                            let (title, color) = if self.finishing {
                                ("Обработка прохода…".to_string(), palette::TEXT_MUTED)
                            } else if self.recording {
                                ("● Слушаю вас…".to_string(), palette::MINT)
                            } else {
                                ("Готов к диктовке".to_string(), palette::TEXT)
                            };
                            // Название статуса — обычный текст без юникод-маркеров (у активной записи подсветка цветом).
                            let title_text = title.trim_start_matches("● ");
                            ui.label(egui::RichText::new(title_text).size(22.0).strong().color(color));

                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Нажмите").size(13.0).color(palette::HERO_SUB));
                                egui::Frame::NONE
                                    .fill(egui::Color32::from_rgba_unmultiplied(15, 23, 42, 165))
                                    .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(94, 234, 212, 90)))
                                    .corner_radius(egui::CornerRadius::same(6))
                                    .inner_margin(egui::Margin::symmetric(7, 2))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(PRESETS[self.hotkey_idx].label)
                                                .monospace()
                                                .size(12.0)
                                                .color(palette::MINT),
                                        );
                                    });
                                ui.label(egui::RichText::new("в любом приложении и говорите").size(13.0).color(palette::HERO_SUB));
                            });

                            ui.add_enabled_ui(self.model_state == ModelState::Ready && !self.recording, |ui| {
                                draw_mode_segment(ui, &mut self.push_to_talk);
                            });
                        });

                        // Правая кнопка микрофона прижата к правому краю карточки.
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.scope(|ui| {
                                ui.set_width(112.0);
                                ui.vertical_centered(|ui| {
                                ui.spacing_mut().item_spacing.y = 6.0;

                                let models_ready = self.model_state == ModelState::Ready;
                                let (fill, stroke_col, tip) = if self.recording && !self.finishing {
                                    (
                                        egui::Color32::from_rgb(60, 26, 36),
                                        egui::Color32::from_rgba_unmultiplied(251, 113, 133, 150),
                                        "Остановить диктовку (или нажмите горячую клавишу)",
                                    )
                                } else if self.finishing {
                                    (palette::HERO, palette::STROKE, "Идёт финальный проход распознавания…")
                                } else if models_ready {
                                    (
                                        palette::MIC_BG,
                                        egui::Color32::from_rgba_unmultiplied(94, 234, 212, 105),
                                        "Начать диктовку (или нажмите горячую клавишу)",
                                    )
                                } else {
                                    (palette::HERO, palette::STROKE, "Сначала дождитесь загрузки моделей")
                                };

                                let btn = egui::Button::new("")
                                    .fill(fill)
                                    .stroke(egui::Stroke::new(1.5, stroke_col))
                                    .corner_radius(egui::CornerRadius::same(28))
                                    .min_size(egui::vec2(96.0, 96.0));
                                let resp = ui
                                    .add_enabled(models_ready, btn)
                                    .on_hover_text(tip)
                                    .on_disabled_hover_text(tip);
                                if let Some(tex) = &self.mic_tex {
                                    egui::Image::new(tex)
                                        .fit_to_exact_size(egui::vec2(70.0, 70.0))
                                        .paint_at(ui, egui::Rect::from_center_size(resp.rect.center(), egui::vec2(70.0, 70.0)));
                                }
                                if resp.clicked() {
                                    if self.recording && !self.finishing {
                                        self.stop_recording(false);
                                    } else if !self.recording {
                                        self.start_recording(false);
                                    }
                                }
                                let sub = if self.finishing {
                                    "Подождите…"
                                } else if self.recording {
                                    "Остановить"
                                } else {
                                    "Начать запись"
                                };
                                ui.label(egui::RichText::new(sub).size(12.0).color(if self.recording { palette::DANGER } else { palette::MINT_SOFT }));
                                });
                            });
                        });
                    });
                });

            if let Some(err) = &self.hotkey_err {
                ui.label(egui::RichText::new(err).size(11.5).color(palette::DANGER));
            }

            // ---- 3. Настройки в двух колонках ----
            ui.columns(2, |cols| {
                // Левая карточка: Диктовка
                card_frame().show(&mut cols[0], |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.set_min_height(158.0);
                    {
                        ui.spacing_mut().item_spacing.y = 9.0;
                        card_caption(ui, "Диктовка", "Язык распознавания, горячая клавиша и режим вывода текста");
                        ui.add_enabled_ui(self.model_state == ModelState::Ready && !self.recording, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Язык речи").size(13.0).color(palette::TEXT_SOFT));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    egui::ComboBox::from_id_salt("lang_combo")
                                        .width(110.0)
                                        .selected_text(LANGS[self.lang_idx].0)
                                        .show_ui(ui, |ui| {
                                            for (i, (label, _)) in LANGS.iter().enumerate() {
                                                ui.selectable_value(&mut self.lang_idx, i, *label);
                                            }
                                        });
                                });
                            });

                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Горячая клавиша").size(13.0).color(palette::TEXT_SOFT));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    egui::ComboBox::from_id_salt("hotkey_combo")
                                        .width(110.0)
                                        .selected_text(PRESETS[self.hotkey_idx].label)
                                        .show_ui(ui, |ui| {
                                            for (i, p) in PRESETS.iter().enumerate() {
                                                if ui.selectable_label(self.hotkey_idx == i, p.label).clicked() {
                                                    self.apply_hotkey_preset(i);
                                                }
                                            }
                                        });
                                });
                            });

                            ui.horizontal(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(egui::RichText::new("Вставлять сразу").size(13.0).color(palette::TEXT_SOFT));
                                    draw_hint(
                                        ui,
                                        if cfg!(windows) {
                                            "Вкл: текст сразу вставляется в поле, которое было в фокусе при остановке (Ctrl+V), с проверкой окна и цели. Выкл: текст просто копируется в буфер — вы вставляете Ctrl+V сами."
                                        } else {
                                            "Вкл: текст сразу вставляется в поле, которое было в фокусе при остановке (Cmd+V) — нужно разрешение на управление Mac. Выкл: текст копируется в буфер, вы вставляете Cmd+V сами — разрешение на управление не нужно."
                                        },
                                    );
                                });
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let resp = draw_toggle(ui, self.auto_paste);
                                    if resp.clicked() {
                                        self.auto_paste = !self.auto_paste;
                                    }
                                });
                            });
                        });
                    }
                });

                // Правая карточка: Словарь и система
                card_frame().show(&mut cols[1], |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.set_min_height(158.0);
                    {
                        ui.spacing_mut().item_spacing.y = 9.0;
                        card_caption(ui, "Словарь и система", "Горячие слова для точного распознавания терминов, автозапуск и индикатор записи");

                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Горячие слова").size(13.0).color(palette::TEXT_SOFT));
                            draw_hint(ui, "Термины и названия через запятую — подсказывают модели, как правильно записывать эти слова.");
                        });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.hotwords_text)
                                .hint_text("Через запятую — например: TinyDictate, GitHub")
                                .desired_width(f32::INFINITY),
                        );

                        self.draw_autostart_row(ui);

                        ui.horizontal(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new("Значок записи на экране").size(13.0).color(palette::TEXT_SOFT));
                                draw_hint(ui, "Небольшой значок по центру экрана только во время записи. Он прозрачен для кликов и не забирает фокус у текстового поля.");
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let resp = draw_toggle(ui, self.show_recording_hud);
                                if resp.clicked() {
                                    self.show_recording_hud = !self.show_recording_hud;
                                }
                            });
                        });
                    }
                });
            });

            // ---- Компактный блок разрешений macOS (только если прав нет) ----
            #[cfg(target_os = "macos")]
            if !self.accessibility_ok {
                if !self.auto_paste {
                    ui.label(
                        egui::RichText::new("Режим без доступа к управлению: готовый текст кладётся в буфер — вставьте его сами (Cmd+V).")
                            .size(12.0)
                            .color(palette::TEXT_DIM),
                    );
                } else {
                    egui::Frame::NONE
                        .fill(egui::Color32::from_rgb(36, 32, 22))
                        .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(251, 191, 36, 90)))
                        .corner_radius(egui::CornerRadius::same(14))
                        .inner_margin(egui::Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal_wrapped(|ui| {
                                ui.colored_label(palette::AMBER, egui::RichText::new("Для авто-вставки нужен доступ к управлению Mac").size(13.5).strong());
                                ui.label(egui::RichText::new("· macOS 27.3+: «Обход защиты системы и приложений»").size(12.0).color(palette::TEXT_MUTED));
                            });
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Открыть настройки").clicked() {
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
                                if ui
                                    .button(if self.show_perm_steps { "Скрыть шаги" } else { "Шаги выдачи »" })
                                    .clicked()
                                {
                                    self.show_perm_steps = !self.show_perm_steps;
                                }
                            });
                            if self.show_perm_steps {
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(
                                        "1. Нажмите «Открыть настройки» — откроется нужный раздел (ссылка Accessibility ведёт туда же).\n2. Нажмите «+» и выберите TinyDictate (или перетащите значок из «Показать в Finder»).\n3. Для вставки в любую программу выберите «Обойти системную защиту» (или «Выбрать приложения» для пары конкретных программ).",
                                    )
                                    .size(12.0)
                                    .color(palette::TEXT_MUTED),
                                );
                            }
                        });
                }
            }

            // ---- 4. Последний результат ----
            card_frame().show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 9.0;
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(if self.recording { "ИДЁТ РАСПОЗНАВАНИЕ…" } else { "ПОСЛЕДНИЙ РЕЗУЛЬТАТ" })
                                .size(11.0)
                                .strong()
                                .color(palette::TEXT_DIM),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let paste_btn = egui::Button::new(
                                egui::RichText::new("Вставить через 3 с").size(12.5).color(palette::MINT),
                            )
                            .fill(egui::Color32::from_rgba_unmultiplied(15, 118, 110, 48))
                            .stroke(egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(94, 234, 212, 85)))
                            .corner_radius(egui::CornerRadius::same(9));
                            if ui
                                .add(paste_btn)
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
                            if ui.button("Копировать результат").clicked() && !self.last_text.is_empty() {
                                match copy_to_clipboard(&self.last_text) {
                                    Ok(()) => self.status_note = "Скопировано в буфер обмена".to_string(),
                                    Err(e) => self.status_note = e.to_string(),
                                }
                            }
                        });
                    });

                    egui::Frame::NONE
                        .fill(palette::CARD_DEEP)
                        .stroke(egui::Stroke::new(1.0, palette::STROKE_DIM))
                        .corner_radius(egui::CornerRadius::same(11))
                        .inner_margin(egui::Margin::symmetric(13, 11))
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.set_min_height(58.0);
                            let current = if self.recording || self.finishing {
                                &self.live_text
                            } else {
                                &self.last_text
                            };
                            if current.is_empty() {
                                ui.label(
                                    egui::RichText::new("Текст появится здесь…").size(14.5).color(palette::TEXT_DIM),
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(egui::RichText::new(current).size(14.5).color(palette::TEXT)).wrap(),
                                );
                            }
                        });

                    if !self.status_note.is_empty() {
                        ui.add(
                            egui::Label::new(egui::RichText::new(&self.status_note).size(11.5).color(palette::TEXT_MUTED)).wrap(),
                        );
                    }
                });
            });

            // ---- 5. Тонкий футер: лицензия и информация о трее ----
            ui.add_space(2.0);
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new("Офлайн · tinyasr · GPL-3.0").size(11.5).color(palette::TEXT_DIM));
                if ui
                    .add(egui::Button::new(egui::RichText::new("Лицензия GPL-3.0").size(11.5).color(palette::MINT_SOFT)).frame(false))
                    .clicked()
                {
                    self.show_license = true;
                }
                ui.label(egui::RichText::new("·").size(11.5).color(palette::TEXT_DIM));
                if ui
                    .add(egui::Button::new(egui::RichText::new("О программе и исходники").size(11.5).color(palette::MINT_SOFT)).frame(false))
                    .clicked()
                {
                    self.show_about = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.tray.is_some() {
                        ui.label(
                            egui::RichText::new("Значок в трее активен").size(11.5).color(palette::TEXT_DIM),
                        )
                        .on_hover_text("Крестик и сворачивание прячут окно в трей — хоткей продолжает работать. Полный выход — через меню значка «Закрыть TinyDictate».");
                    }
                });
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

mod palette {
    use eframe::egui::Color32;
    pub const BG: Color32 = Color32::from_rgb(15, 23, 42);           // #0F172A
    pub const CARD: Color32 = Color32::from_rgb(27, 37, 57);         // карточки на тёмном фоне
    pub const CARD_DEEP: Color32 = Color32::from_rgb(11, 19, 36);    // #0B1324 подложка текста
    pub const HERO: Color32 = Color32::from_rgb(20, 62, 60);         // глубокий teal в духе иконки
    pub const HERO_SUB: Color32 = Color32::from_rgb(167, 243, 208);
    pub const MIC_BG: Color32 = Color32::from_rgb(24, 53, 56);
    pub const STROKE: Color32 = Color32::from_rgb(38, 51, 72);
    pub const STROKE_DIM: Color32 = Color32::from_rgb(32, 44, 63);
    pub const MINT: Color32 = Color32::from_rgb(94, 234, 212);       // #5EEAD4
    pub const MINT_SOFT: Color32 = Color32::from_rgb(153, 246, 228);
    pub const TEAL: Color32 = Color32::from_rgb(15, 118, 110);       // #0F766E
    pub const TEXT: Color32 = Color32::from_rgb(241, 245, 249);
    pub const TEXT_SOFT: Color32 = Color32::from_rgb(203, 213, 225);
    pub const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);
    pub const TEXT_DIM: Color32 = Color32::from_rgb(100, 116, 139);
    pub const AMBER: Color32 = Color32::from_rgb(251, 191, 36);
    pub const DANGER: Color32 = Color32::from_rgb(251, 113, 133);
}

/// Тёмная тема в цветах иконки (слейт + бирюза + мята). Вызывается один раз при создании GUI.
pub fn apply_theme(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = palette::BG;
    v.window_fill = palette::CARD;
    v.window_stroke = egui::Stroke::new(1.0, palette::STROKE);
    v.window_corner_radius = egui::CornerRadius::same(14);
    v.extreme_bg_color = palette::BG;
    v.text_edit_bg_color = Some(palette::BG);
    v.faint_bg_color = palette::CARD;
    v.hyperlink_color = palette::MINT;
    v.weak_text_color = Some(palette::TEXT_MUTED);
    v.warn_fg_color = palette::AMBER;
    v.error_fg_color = palette::DANGER;
    v.selection.bg_fill = egui::Color32::from_rgba_unmultiplied(94, 234, 212, 55);

    let cr = egui::CornerRadius::same(9);
    v.widgets.noninteractive.bg_fill = palette::CARD;
    v.widgets.noninteractive.weak_bg_fill = palette::CARD;
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0, palette::STROKE);
    v.widgets.noninteractive.corner_radius = cr;
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0, palette::TEXT);

    v.widgets.inactive.weak_bg_fill = palette::BG;
    v.widgets.inactive.bg_fill = palette::BG;
    v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, palette::STROKE);
    v.widgets.inactive.corner_radius = cr;
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0, palette::TEXT);

    v.widgets.hovered.weak_bg_fill = egui::Color32::from_rgb(30, 42, 64);
    v.widgets.hovered.bg_fill = egui::Color32::from_rgb(30, 42, 64);
    v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(94, 234, 212, 90));
    v.widgets.hovered.corner_radius = cr;
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0, palette::MINT_SOFT);

    v.widgets.active.weak_bg_fill = palette::TEAL;
    v.widgets.active.bg_fill = palette::TEAL;
    v.widgets.active.bg_stroke = egui::Stroke::new(1.0, palette::MINT);
    v.widgets.active.corner_radius = cr;
    v.widgets.active.fg_stroke = egui::Stroke::new(1.0, palette::MINT);

    v.widgets.open.weak_bg_fill = palette::CARD;
    v.widgets.open.bg_stroke = egui::Stroke::new(1.0, palette::STROKE);
    v.widgets.open.corner_radius = cr;

    ctx.set_visuals(v);
}

fn card_frame() -> egui::Frame {
    egui::Frame::NONE
        .fill(palette::CARD)
        .stroke(egui::Stroke::new(1.0, palette::STROKE))
        .corner_radius(egui::CornerRadius::same(16))
        .inner_margin(egui::Margin::symmetric(16, 13))
}

fn card_caption(ui: &mut egui::Ui, text: &str, tip: &str) {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(text.to_uppercase())
                .size(11.0)
                .strong()
                .color(palette::TEXT_DIM),
        );
        draw_hint(ui, tip);
    });
}

fn draw_hint(ui: &mut egui::Ui, tip: &str) -> egui::Response {
    ui.add(egui::Label::new(egui::RichText::new("?").size(11.5).color(palette::TEXT_MUTED)).sense(egui::Sense::hover()))
        .on_hover_text(tip)
}

fn draw_chip(ui: &mut egui::Ui, label: &str, dot: egui::Color32, fg: egui::Color32, bg: egui::Color32, border: egui::Color32) -> egui::Response {
    let font_id = egui::FontId::proportional(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font_id, fg);
    let pad_x = 12.0;
    let dot_r = 3.5;
    let gap = 7.0;
    let text_w = galley.size().x;
    let w = pad_x + dot_r * 2.0 + gap + text_w + pad_x;
    let h = 28.0;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        ui.painter().rect(
            rect,
            egui::CornerRadius::same(255),
            bg,
            egui::Stroke::new(1.0, border),
            egui::StrokeKind::Inside,
        );
        let cy = rect.center().y;
        ui.painter().circle_filled(egui::pos2(rect.min.x + pad_x + dot_r, cy), dot_r, dot);
        ui.painter().galley(
            egui::pos2(rect.min.x + pad_x + dot_r * 2.0 + gap, cy - galley.size().y * 0.5),
            galley,
            fg,
        );
    }
    response
}

/// Тумблер вкл/выкл в мятных тонах иконки.
fn draw_toggle(ui: &mut egui::Ui, on: bool) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(36.0, 20.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let bg = if on {
            palette::TEAL
        } else {
            egui::Color32::from_rgb(65, 80, 102)
        };
        let stroke = if on {
            egui::Stroke::new(1.0, egui::Color32::from_rgba_unmultiplied(94, 234, 212, 90))
        } else {
            egui::Stroke::new(1.0, palette::STROKE)
        };
        ui.painter().rect(rect, egui::CornerRadius::same(10), bg, stroke, egui::StrokeKind::Inside);
        let knob_color = if on {
            palette::MINT
        } else {
            egui::Color32::from_rgb(203, 213, 225)
        };
        let cx = if on { rect.max.x - 10.5 } else { rect.min.x + 10.5 };
        ui.painter().circle_filled(egui::pos2(cx, rect.center().y), 7.0, knob_color);
    }
    response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response
}

/// Сегмент-переключатель режима горячей клавиши. Возвращает прямоугольники двух кнопок.
fn draw_mode_segment(ui: &mut egui::Ui, push_to_talk: &mut bool) -> (egui::Rect, egui::Rect) {
    let mut r_left = egui::Rect::NOTHING;
    let mut r_right = egui::Rect::NOTHING;
    egui::Frame::NONE
        .fill(egui::Color32::from_rgb(11, 21, 36))
        .stroke(egui::Stroke::new(1.0, palette::STROKE))
        .corner_radius(egui::CornerRadius::same(10))
        .inner_margin(egui::Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;
                for (label, target_val) in [("Нажал и говорю", false), ("Зажал клавишу", true)] {
                    let active = *push_to_talk == target_val;
                    let fill = if active {
                        egui::Color32::from_rgba_unmultiplied(94, 234, 212, 38)
                    } else {
                        egui::Color32::TRANSPARENT
                    };
                    let fg = if active { palette::MINT } else { palette::TEXT_MUTED };
                    let resp = ui.add(
                        egui::Button::new(egui::RichText::new(label).size(12.5).color(fg))
                            .fill(fill)
                            .stroke(egui::Stroke::new(1.0, egui::Color32::TRANSPARENT))
                            .corner_radius(egui::CornerRadius::same(8))
                            .min_size(egui::vec2(112.0, 26.0)),
                    );
                    if resp.clicked() {
                        *push_to_talk = target_val;
                    }
                    if target_val { r_right = resp.rect; } else { r_left = resp.rect; }
                }
            });
        });
    (r_left, r_right)
}

impl eframe::App for TinyDictateApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.handle_tray_and_close(ctx);
        // poll() внутри вызывает request_repaint_after(60 мс) — поэтому даже при скрытом
        // окне eframe продолжает вызывать logic() (через update_logic_only) и хоткеи работают.
        self.poll(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(palette::BG)
                    .inner_margin(egui::Margin::symmetric(22, 16)),
            )
            .show(ui, |ui| {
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
    fn mode_segment_fits_within_680_and_780_width_without_clipping() {
        for width in [680.0_f32, 780.0] {
            let ctx = egui::Context::default();
            apply_theme(&ctx);
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 720.0))),
                ..Default::default()
            };
            let mut push_to_talk = false;
            let mut rects = (egui::Rect::NOTHING, egui::Rect::NOTHING);
            let mut avail_right = 0.0_f32;
            let mut output = ctx.run_ui(input, |root_ui| {
                avail_right = root_ui.max_rect().right();
                rects = draw_mode_segment(root_ui, &mut push_to_talk);
            });
            output.textures_delta.clear();
            assert!(rects.0.right() <= avail_right, "левая часть сегмента в пределах окна {width}");
            assert!(rects.1.right() <= avail_right, "правая часть сегмента в пределах окна {width}");
            assert!(rects.0.right() <= rects.1.left(), "кнопки сегмента не накладываются друг на друга");
            assert!((rects.0.height() - rects.1.height()).abs() < 1.0, "кнопки сегмента одной высоты");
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
