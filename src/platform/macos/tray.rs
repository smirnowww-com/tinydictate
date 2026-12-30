//! Нативные вызовы AppKit для режима строки меню без Dock.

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

    pub(crate) fn set_policy(policy: i32) {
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

    pub(crate) fn activate() {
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
pub(crate) fn apply_dock_visibility_mode(tray_available: bool) {
    macos_ns::set_policy(crate::tray::macos_activation_policy(tray_available));
}

/// Поднимает приложение и окно на передний план при открытии из трея (актуально для Accessory на macOS).
pub(crate) fn activate_app_window() {
    macos_ns::activate();
}
