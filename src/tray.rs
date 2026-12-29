//! Значок в системном трее Windows и в строке меню macOS (без значка в Dock).
//!
//! Живёт на главном потоке внутри `TinyDictateApp`: `tray-icon` создаётся там, где `winit`
//! уже крутит цикл сообщений. События меню и кликов опрашиваются в `poll` (не требуют
//! глобальных обработчиков и `EventLoopProxy`).

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder, TrayIconEvent};
#[cfg(windows)]
use tray_icon::{MouseButton, MouseButtonState};

/// Команда от пользователя через значок в трее / строке меню.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    OpenWindow,
    HideWindow,
    Quit,
}

pub struct TrayController {
    /// Держим объект иконки живым, пока живо приложение. При `Drop` системный значок убирается.
    _tray: TrayIcon,
    open_id: MenuId,
    hide_id: MenuId,
    quit_id: MenuId,
}

impl TrayController {
    /// Создаёт значок и меню. Вызывать на главном потоке (из `TinyDictateApp::new`).
    pub fn new() -> Result<Self, String> {
        let menu = Menu::new();
        let open_item = MenuItem::new("Открыть окно", true, None);
        let hide_item = MenuItem::new("Скрыть окно", true, None);
        let separator = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new("Закрыть TinyDictate", true, None);

        let ids = (
            open_item.id().clone(),
            hide_item.id().clone(),
            quit_item.id().clone(),
        );

        menu.append(&open_item)
            .map_err(|e| format!("меню трея (открыть): {e}"))?;
        menu.append(&hide_item)
            .map_err(|e| format!("меню трея (скрыть): {e}"))?;
        menu.append(&separator)
            .map_err(|e| format!("меню трея (разделитель): {e}"))?;
        menu.append(&quit_item)
            .map_err(|e| format!("меню трея (закрыть): {e}"))?;

        let icon = make_tray_icon()?;

        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("TinyDictate — офлайн-диктовка")
            // macOS: меню по клику на значок в строке меню. Windows: правый клик — меню, левый — сразу окно.
            .with_menu_on_left_click(cfg!(target_os = "macos"));
        // На macOS шаблонная иконка сама подстраивается под светлую/тёмную строку меню.
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(icon);
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(icon);

        let tray = builder
            .build()
            .map_err(|e| format!("не удалось создать значок в трее: {e}"))?;

        Ok(Self {
            _tray: tray,
            open_id: ids.0,
            hide_id: ids.1,
            quit_id: ids.2,
        })
    }

    /// Опрашивает события меню и кликов по значку. Очереди вычитываются всегда (включая события
    /// наведения мыши), чтобы они не копились в памяти. Возвращает список действий в порядке событий.
    pub fn poll(&self) -> Vec<TrayAction> {
        let mut out = Vec::new();

        for ev in MenuEvent::receiver().try_iter() {
            if let Some(action) = action_for_menu_id(&ev.id, &self.open_id, &self.hide_id, &self.quit_id) {
                out.push(action);
            }
        }

        for ev in TrayIconEvent::receiver().try_iter() {
            // Левый клик по самому значку на Windows сразу показывает окно (на macOS он открывает меню).
            #[cfg(windows)]
            match ev {
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
                | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                } => out.push(TrayAction::OpenWindow),
                _ => {}
            }
            #[cfg(not(windows))]
            let _ = ev;
        }

        dedup_consecutive(out)
    }
}

/// Убирает дубли подряд (например, одиночный клик + даблклик не мешают друг другу и не дёргают окно).
fn dedup_consecutive(actions: Vec<TrayAction>) -> Vec<TrayAction> {
    let mut out = Vec::with_capacity(actions.len());
    for a in actions {
        if out.last() != Some(&a) {
            out.push(a);
        }
    }
    out
}

fn action_for_menu_id(
    id: &MenuId,
    open_id: &MenuId,
    hide_id: &MenuId,
    quit_id: &MenuId,
) -> Option<TrayAction> {
    if id == open_id {
        Some(TrayAction::OpenWindow)
    } else if id == hide_id {
        Some(TrayAction::HideWindow)
    } else if id == quit_id {
        Some(TrayAction::Quit)
    } else {
        None
    }
}

/// Решаем, надо ли перехватывать закрытие окна и спрятать его в трей вместо выхода.
/// При явном выходе через меню трея (`quit_from_tray`) закрытие не перехватывается.
pub fn should_hide_to_tray(close_requested: bool, quit_from_tray: bool, tray_available: bool) -> bool {
    close_requested && !quit_from_tray && tray_available
}

/// Сворачивание окна в трей: реагируем только на реальное сворачивание показанного окна
/// при живом значке трея и отсутствии команды выхода.
pub fn should_minimize_to_tray(
    native_minimized: Option<bool>,
    quit_from_tray: bool,
    tray_available: bool,
    window_visible: bool,
) -> bool {
    native_minimized == Some(true) && !quit_from_tray && tray_available && window_visible
}

/// Политика активации macOS: Accessory (1) — приложение живёт в строке меню и не висит в Dock,
/// Regular (0) — обычное приложение в Dock (fallback, если трей создать не удалось, чтобы окно
/// никогда не оставалось «сиротой» без способа его открыть).
pub fn macos_activation_policy(tray_available: bool) -> i32 {
    if tray_available { 1 } else { 0 }
}

/// Плоский цвет иконки микрофона (RGB); форма задаётся альфа-каналом — на macOS шаблонная
/// иконка берёт только альфа-канал, на Windows виден цвет.
const ICON_COLOR: [u8; 3] = [56, 176, 128];

fn draw_mic_rgba(size: usize) -> Vec<u8> {
    let mut rgba = vec![0u8; size * size * 4];
    let s = size as f32;

    // Параметры микрофона относительно 32x32 (масштабируем линейно).
    let k = s / 32.0;
    let px = 10.5 * k;
    let py = 4.0 * k;
    let pw = 11.0 * k;
    let ph = 16.0 * k;
    let pr = 5.0 * k;

    let arc_cx = 16.0 * k;
    let arc_cy = 14.5 * k;
    let arc_r_in = 8.0 * k;
    let arc_r_out = 10.0 * k;

    for y in 0..size {
        for x in 0..size {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;

            // Капсула микрофона — скруглённый прямоугольник.
            let in_capsule = {
                let dx = (fx - (px + pw / 2.0)).abs() - (pw / 2.0 - pr).max(0.0);
                let dy = (fy - (py + ph / 2.0)).abs() - (ph / 2.0 - pr).max(0.0);
                let ox = dx.max(0.0);
                let oy = dy.max(0.0);
                (ox * ox + oy * oy).sqrt() + dx.max(dy).min(0.0) <= pr
            };

            // Дуга крепления (нижняя половина кольца).
            let dist_arc = ((fx - arc_cx).powi(2) + (fy - arc_cy).powi(2)).sqrt();
            let in_arc = fy >= arc_cy - 1.2 * k && dist_arc >= arc_r_in && dist_arc <= arc_r_out;

            // Ножка и основание.
            let in_stem = fx >= 14.8 * k && fx <= 17.2 * k && fy >= 21.5 * k && fy <= 27.2 * k;
            let in_base = fx >= 10.5 * k && fx <= 21.5 * k && fy >= 26.2 * k && fy <= 28.2 * k;

            if in_capsule || in_arc || in_stem || in_base {
                let i = (y * size + x) * 4;
                rgba[i] = ICON_COLOR[0];
                rgba[i + 1] = ICON_COLOR[1];
                rgba[i + 2] = ICON_COLOR[2];
                rgba[i + 3] = 255;
            }
        }
    }
    rgba
}

fn make_tray_icon() -> Result<Icon, String> {
    let size = 32usize;
    let rgba = draw_mic_rgba(size);
    Icon::from_rgba(rgba, size as u32, size as u32).map_err(|e| format!("иконка трея: {e}"))
}

// ---- Нативное переключение режима приложения на macOS (строка меню вместо Dock) ----

#[cfg(target_os = "macos")]
mod macos_ns {
    use std::ffi::{c_char, c_void};

    type Id = *mut c_void;
    type Sel = *const c_void;

    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Sel;
        fn objc_msgSend();
    }

    unsafe fn msg_bool_isize(obj: Id, s: Sel, a: isize) -> bool {
        let f: unsafe extern "C" fn(Id, Sel, isize) -> bool =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) }
    }

    unsafe fn msg_void_usize(obj: Id, s: Sel, a: usize) {
        let f: unsafe extern "C" fn(Id, Sel, usize) =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, a) }
    }

    unsafe fn msg_id_0(obj: Id, s: Sel) -> Id {
        let f: unsafe extern "C" fn(Id, Sel) -> Id =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }

    fn shared_app() -> Option<Id> {
        unsafe {
            let cls = objc_getClass(c"NSApplication".as_ptr());
            if cls.is_null() {
                return None;
            }
            let sel_shared: Sel = sel_registerName(c"sharedApplication".as_ptr());
            let app = msg_id_0(cls, sel_shared);
            if app.is_null() { None } else { Some(app) }
        }
    }

    pub fn set_policy(policy: i32) {
        if let Some(app) = shared_app() {
            unsafe {
                let sel = sel_registerName(c"setActivationPolicy:".as_ptr());
                msg_bool_isize(app, sel, policy as isize);
            }
        }
    }

    unsafe fn msg_bool_sel(obj: Id, s: Sel, arg: Sel) -> bool {
        let f: unsafe extern "C" fn(Id, Sel, Sel) -> bool =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s, arg) }
    }

    pub fn activate() {
        // ВАЖНО: у самого объекта NSApplication в текущих macOS нет селектора activateWithOptions:
        // (проверено через class_respondsToSelector в рантайме — вызов упадёт с unrecognized selector).
        // Современный путь с поддержкой macOS 13 — NSRunningApplication.currentApplication.
        unsafe {
            let ra_cls = objc_getClass(c"NSRunningApplication".as_ptr());
            if ra_cls.is_null() {
                return;
            }
            let cur_app = msg_id_0(ra_cls, sel_registerName(c"currentApplication".as_ptr()));
            if cur_app.is_null() {
                return;
            }
            let responds_sel = sel_registerName(c"respondsToSelector:".as_ptr());
            let target_sel = sel_registerName(c"activateWithOptions:".as_ptr());
            if !msg_bool_sel(cur_app, responds_sel, target_sel) {
                return;
            }
            // NSRunningApplicationActivateAllWindows (1) | NSRunningApplicationActivateIgnoringOtherApps (2) = 3.
            msg_void_usize(cur_app, target_sel, 3);
        }
    }
}

/// Включает режим «живём в строке меню, без иконки в Dock» (Accessory) или возвращает обычный режим Dock.
pub fn apply_dock_visibility_mode(tray_available: bool) {
    #[cfg(target_os = "macos")]
    {
        macos_ns::set_policy(macos_activation_policy(tray_available));
    }
    #[cfg(not(target_os = "macos"))]
    let _ = tray_available;
}

/// Поднимает приложение и окно на передний план при открытии из трея (актуально для Accessory на macOS).
pub fn activate_app_window() {
    #[cfg(target_os = "macos")]
    macos_ns::activate();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_opaque_microphone_and_transparent_corners() {
        let rgba = draw_mic_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        assert_eq!(rgba[3], 0, "верхний левый угол прозрачный");
        assert_eq!(rgba[(31 * 32 + 31) * 4 + 3], 0, "нижний правый угол прозрачный");
        // Центр капсулы микрофона непрозрачен.
        let center_idx = (10 * 32 + 16) * 4;
        assert_eq!(rgba[center_idx + 3], 255);
        assert_eq!(rgba[center_idx], ICON_COLOR[0]);
    }

    #[test]
    fn menu_ids_map_to_expected_actions_and_ignore_unknown() {
        let open = MenuId::new("test-open");
        let hide = MenuId::new("test-hide");
        let quit = MenuId::new("test-quit");
        let other = MenuId::new("unrelated");

        assert_eq!(action_for_menu_id(&open, &open, &hide, &quit), Some(TrayAction::OpenWindow));
        assert_eq!(action_for_menu_id(&hide, &open, &hide, &quit), Some(TrayAction::HideWindow));
        assert_eq!(action_for_menu_id(&quit, &open, &hide, &quit), Some(TrayAction::Quit));
        assert_eq!(action_for_menu_id(&other, &open, &hide, &quit), None);
    }

    #[test]
    fn close_button_hides_to_tray_unless_quit_was_requested_from_tray() {
        assert!(should_hide_to_tray(true, false, true), "крестик прячет в трей, когда значок трея есть");
        assert!(!should_hide_to_tray(true, true, true), "выход из меню трея закрывает приложение");
        assert!(!should_hide_to_tray(false, false, true), "без запроса закрытия ничего не происходит");
        assert!(!should_hide_to_tray(true, false, false), "без значка в трее крестик обязан закрыть окно, а не потерять его");
    }

    #[test]
    fn macos_stays_in_dock_fallback_if_tray_creation_failed() {
        assert_eq!(macos_activation_policy(true), 1, "трей есть — Dock не нужен");
        assert_eq!(macos_activation_policy(false), 0, "трей не создался — оставляем Dock, чтобы окно можно было найти");
    }

    #[test]
    fn minimize_to_tray_only_when_window_visible_and_tray_alive() {
        assert!(should_minimize_to_tray(Some(true), false, true, true));
        assert!(!should_minimize_to_tray(Some(true), false, true, false), "уже скрытое окно не прячем повторно");
        assert!(!should_minimize_to_tray(Some(true), true, true, true), "при выходе не мешаем закрытию");
        assert!(!should_minimize_to_tray(Some(true), false, false, true), "без трея не прячем");
        assert!(!should_minimize_to_tray(Some(false), false, true, true), "обычное окно не трогаем");
    }

    #[test]
    fn duplicate_actions_in_same_tick_are_collapsed() {
        assert_eq!(
            dedup_consecutive(vec![TrayAction::OpenWindow, TrayAction::OpenWindow, TrayAction::Quit]),
            vec![TrayAction::OpenWindow, TrayAction::Quit]
        );
    }
}
