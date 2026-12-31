//! На Windows значок живёт в системном трее, специальная политика Dock не нужна.

pub(crate) fn apply_dock_visibility_mode(tray_available: bool) {
    let _ = tray_available;
}

pub(crate) fn activate_app_window() {}
