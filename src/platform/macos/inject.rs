//! macOS-реализация: AX-фокус, NSPasteboard и эмуляция Cmd+V.

use crate::inject::{PasteError, WriteFailKind, WriteReceipt, WriteTextError};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::time::Duration;
use std::ffi::{CStr, c_char, c_void};

type Obj = *mut c_void;
type Sel = *const c_void;
type CFRef = *mut c_void;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const AX_SUCCESS: i32 = 0;

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {}
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateSystemWide() -> CFRef;
    fn AXUIElementCreateApplication(pid: i32) -> CFRef;
    fn AXUIElementCopyAttributeValue(el: CFRef, attr: CFRef, out: *mut CFRef) -> i32;
    fn AXUIElementGetPid(el: CFRef, pid: *mut i32) -> i32;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRetain(ptr: CFRef) -> CFRef;
    fn CFRelease(ptr: CFRef);
    fn CFEqual(a: CFRef, b: CFRef) -> u8;
    fn CFStringCreateWithBytes(
        alloc: CFRef,
        bytes: *const u8,
        num_bytes: isize,
        encoding: u32,
        is_external_representation: u8,
    ) -> CFRef;
}
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Obj;
    fn sel_registerName(name: *const c_char) -> *const c_void;
    fn objc_msgSend();
}

fn sel(name: &CStr) -> Sel {
    unsafe { sel_registerName(name.as_ptr()) }
}

unsafe fn msg_id_0(obj: Obj, s: Sel) -> Obj {
    let f: unsafe extern "C" fn(Obj, Sel) -> Obj =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_usize_0(obj: Obj, s: Sel) -> usize {
    let f: unsafe extern "C" fn(Obj, Sel) -> usize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_isize_0(obj: Obj, s: Sel) -> isize {
    let f: unsafe extern "C" fn(Obj, Sel) -> isize =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_i32_0(obj: Obj, s: Sel) -> i32 {
    let f: unsafe extern "C" fn(Obj, Sel) -> i32 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_id_1(obj: Obj, s: Sel, a: Obj) -> Obj {
    let f: unsafe extern "C" fn(Obj, Sel, Obj) -> Obj =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a) }
}
unsafe fn msg_bool_2(obj: Obj, s: Sel, a: Obj, b: Obj) -> u8 {
    let f: unsafe extern "C" fn(Obj, Sel, Obj, Obj) -> u8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a, b) }
}
unsafe fn msg_bool_1(obj: Obj, s: Sel, a: Obj) -> bool {
    let f: unsafe extern "C" fn(Obj, Sel, Obj) -> u8 =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a) != 0 }
}
unsafe fn msg_usize_1(obj: Obj, s: Sel, a: usize) -> Obj {
    let f: unsafe extern "C" fn(Obj, Sel, usize) -> Obj =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a) }
}
unsafe fn msg_void_0(obj: Obj, s: Sel) {
    let f: unsafe extern "C" fn(Obj, Sel) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s) }
}
unsafe fn msg_void_1(obj: Obj, s: Sel, a: Obj) {
    let f: unsafe extern "C" fn(Obj, Sel, Obj) =
        unsafe { std::mem::transmute(objc_msgSend as *const ()) };
    unsafe { f(obj, s, a) }
}

fn class(name: &CStr) -> Obj {
    unsafe { objc_getClass(name.as_ptr()) }
}

/// Удерживаемая ссылка на CF/ObjC объект с корректным освобождением в Drop.
pub(crate) struct RetainedCf(CFRef);

impl RetainedCf {
    pub(crate) fn retain(ptr: CFRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            unsafe { CFRetain(ptr) };
            Some(Self(ptr))
        }
    }

    pub(crate) fn from_new(ptr: CFRef) -> Option<Self> {
        if ptr.is_null() { None } else { Some(Self(ptr)) }
    }

    pub(crate) fn ptr(&self) -> CFRef {
        self.0
    }

    pub(crate) fn utf8(s: &str) -> Result<Self, PasteError> {
        let ptr = unsafe {
            CFStringCreateWithBytes(
                std::ptr::null_mut(),
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        };
        Self::from_new(ptr).ok_or_else(|| PasteError::not_sent("Не удалось создать CFString"))
    }

    pub(crate) fn eq(&self, other: &Self) -> bool {
        unsafe { CFEqual(self.0, other.0) != 0 }
    }
}

impl Drop for RetainedCf {
    fn drop(&mut self) {
        unsafe { CFRelease(self.0) };
    }
}

// CF/AX-объекты неизменяемы (AXUIElementRef потокобезопасен).
unsafe impl Send for RetainedCf {}
unsafe impl Sync for RetainedCf {}

pub enum SavedRep {
    /// Сырые NSData из dataForType: — восстанавливаются через setData:forType: без перекодирования.
    Data,
    /// Не-NSData property list (например, список файлов) — через setPropertyList:forType:.
    Plist,
    /// Строка из stringForType: — через setString:forType:.
    Text,
}

pub(crate) struct ClipboardSnapshot {
    pub seq: u64,
    pub items: Vec<Vec<(RetainedCf, RetainedCf, SavedRep)>>,
}

pub(crate) struct FocusTargetInner {
    pub pid: i32,
    pub window: Option<RetainedCf>,
    pub element: RetainedCf,
}

impl FocusTargetInner {
    pub(crate) fn debug_desc(&self) -> String {
        format!("macOS pid={} window={} element={}", self.pid, self.window.is_some(), self.element.0 as usize)
    }
}

fn general_pasteboard() -> Result<Obj, PasteError> {
    unsafe {
        let cls = class(c"NSPasteboard");
        if cls.is_null() {
            return Err(PasteError::not_sent("NSPasteboard недоступен"));
        }
        let pb = msg_id_0(cls, sel(c"generalPasteboard"));
        if pb.is_null() {
            Err(PasteError::not_sent("Не удалось получить общий буфер обмена"))
        } else {
            Ok(pb)
        }
    }
}

fn change_count_on(pb: Obj) -> Option<u64> {
    if pb.is_null() {
        None
    } else {
        Some(unsafe { msg_isize_0(pb, sel(c"changeCount")) as u64 })
    }
}

fn frontmost_pid() -> Option<i32> {
    unsafe {
        let cls = class(c"NSWorkspace");
        if cls.is_null() {
            return None;
        }
        let ws = msg_id_0(cls, sel(c"sharedWorkspace"));
        if ws.is_null() {
            return None;
        }
        let app = msg_id_0(ws, sel(c"frontmostApplication"));
        if app.is_null() {
            return None;
        }
        let pid = msg_i32_0(app, sel(c"processIdentifier"));
        if pid > 0 { Some(pid) } else { None }
    }
}

fn copy_ax_attr(el: CFRef, attr: CFRef) -> Option<RetainedCf> {
    if el.is_null() || attr.is_null() {
        return None;
    }
    let mut out: CFRef = std::ptr::null_mut();
    let err = unsafe { AXUIElementCopyAttributeValue(el, attr, &mut out) };
    if err != AX_SUCCESS || out.is_null() {
        None
    } else {
        // AXUIElementCopyAttributeValue возвращает уже удерживаемую (+1) ссылку (Copy rule).
        RetainedCf::from_new(out)
    }
}

fn capture_mac_focus() -> Option<FocusTargetInner> {
    unsafe {
        if AXIsProcessTrusted() == 0 {
            return None;
        }
        let pid = frontmost_pid()?;
        if pid == std::process::id() as i32 {
            // Фокус внутри самой TinyDictate — не вставляем в собственное окно.
            return None;
        }
        let attr_focused_ui = RetainedCf::utf8("AXFocusedUIElement").ok()?;
        let attr_window = RetainedCf::utf8("AXWindow").ok()?;
        let attr_focused_win = RetainedCf::utf8("AXFocusedWindow").ok()?;

        let app_el = RetainedCf::from_new(AXUIElementCreateApplication(pid))?;
        let element = copy_ax_attr(app_el.ptr(), attr_focused_ui.ptr())
            .or_else(|| {
                // Запасной путь: некоторые приложения отдают фокус только через systemwide.
                let syswide = RetainedCf::from_new(AXUIElementCreateSystemWide())?;
                copy_ax_attr(syswide.ptr(), attr_focused_ui.ptr())
            })?;

        let mut el_pid: i32 = 0;
        if AXUIElementGetPid(element.ptr(), &mut el_pid) != AX_SUCCESS || el_pid != pid {
            return None;
        }

        let window = copy_ax_attr(element.ptr(), attr_window.ptr()).or_else(|| {
            let app_el = RetainedCf::from_new(AXUIElementCreateApplication(pid))?;
            copy_ax_attr(app_el.ptr(), attr_focused_win.ptr())
        });

        Some(FocusTargetInner { pid, window, element })
    }
}

pub(crate) fn capture_focus_target() -> Option<FocusTargetInner> {
    capture_mac_focus()
}

pub(crate) fn target_is_current(saved: &FocusTargetInner) -> bool {
    let Some(now) = capture_mac_focus() else {
        return false; // Не можем надёжно определить текущую цель — отменяем вставку.
    };
    if now.pid != saved.pid || !now.element.eq(&saved.element) {
        return false;
    }
    match (&now.window, &saved.window) {
        (Some(a), Some(b)) => a.eq(b),
        (None, None) => true,
        _ => false,
    }
}

fn snapshot_on(pb: Obj) -> Result<ClipboardSnapshot, PasteError> {
    unsafe {
        let seq_before = change_count_on(pb)
            .ok_or_else(|| PasteError::not_sent("Счётчик буфера обмена недоступен"))?;

        let items_arr = msg_id_0(pb, sel(c"pasteboardItems"));
        let count = if items_arr.is_null() { 0 } else { msg_usize_0(items_arr, sel(c"count")) };
        let mut items = Vec::with_capacity(count);

        for i in 0..count {
            let item = msg_usize_1(items_arr, sel(c"objectAtIndex:"), i);
            if item.is_null() {
                return Err(PasteError::not_sent("Не удалось прочитать элемент буфера обмена — буфер не изменён."));
            }
            let types_arr = msg_id_0(item, sel(c"types"));
            let ntypes = if types_arr.is_null() { 0 } else { msg_usize_0(types_arr, sel(c"count")) };
            let mut pairs = Vec::with_capacity(ntypes);
            for t in 0..ntypes {
                let uti = msg_usize_1(types_arr, sel(c"objectAtIndex:"), t);
                if uti.is_null() {
                    return Err(PasteError::not_sent("Тип данных в буфере недоступен — буфер не изменён."));
                }
                let data_obj = msg_id_1(item, sel(c"dataForType:"), uti);
                let (raw_obj, rep) = if !data_obj.is_null() {
                    (data_obj, SavedRep::Data)
                } else {
                    let plist = msg_id_1(item, sel(c"propertyListForType:"), uti);
                    if !plist.is_null() {
                        (plist, SavedRep::Plist)
                    } else {
                        let s = msg_id_1(item, sel(c"stringForType:"), uti);
                        (s, SavedRep::Text)
                    }
                };
                let uti_rc = RetainedCf::retain(uti);
                let val_rc = RetainedCf::retain(raw_obj);
                match (uti_rc, val_rc) {
                    (Some(u), Some(v)) => pairs.push((u, v, rep)),
                    _ => {
                        return Err(PasteError::not_sent(
                            "Один из форматов буфера нельзя сохранить полностью — буфер не тронут.",
                        ));
                    }
                }
            }
            items.push(pairs);
        }

        let seq_after = change_count_on(pb)
            .ok_or_else(|| PasteError::not_sent("Счётчик буфера недоступен — буфер не тронут"))?;
        if seq_before != seq_after {
            return Err(PasteError::not_sent("Буфер обмена изменился во время чтения снимка — попробуйте ещё раз."));
        }

        Ok(ClipboardSnapshot { seq: seq_before, items })
    }
}

fn write_on(pb: Obj, text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
    unsafe {
        // Подготавливаем CFString до очистки буфера, чтобы сбой подготовки не стёр данные.
        let uti = match RetainedCf::utf8("public.utf8-plain-text") {
            Ok(u) => u,
            Err(e) => return Err(WriteTextError::new(WriteFailKind::Untouched, e.to_string())),
        };
        let s = match RetainedCf::utf8(text) {
            Ok(u) => u,
            Err(e) => return Err(WriteTextError::new(WriteFailKind::Untouched, e.to_string())),
        };

        // Проверяем актуальность исходного снимка максимально близко к записи.
        if change_count_on(pb) != Some(snap.seq) {
            return Err(WriteTextError::new(
                WriteFailKind::Untouched,
                "буфер обмена изменился между снимком и подменой — подмена не выполнена, чужие данные сохранены",
            ));
        }

        // clearContents возвращает счётчик именно нашего захвата буфера.
        let our_seq = msg_isize_0(pb, sel(c"clearContents")) as u64;
        if our_seq == snap.seq {
            return Err(WriteTextError::new(
                WriteFailKind::RestoreFailed,
                "не удалось подтвердить захват буфера обмена после очистки",
            ));
        }
        let written = change_count_on(pb) == Some(our_seq)
            && msg_bool_2(pb, sel(c"setString:forType:"), s.ptr(), uti.ptr()) != 0;
        finish_write_on(pb, snap, our_seq, written).map(|seq| WriteReceipt { seq, tag: String::new() })
    }
}

fn finish_write_on(
    pb: Obj,
    snap: &ClipboardSnapshot,
    our_seq: u64,
    written: bool,
) -> Result<u64, WriteTextError> {
    let superseded = || {
        WriteTextError::new(
            WriteFailKind::Superseded,
            "содержимое буфера обмена изменилось во время записи — прежний снимок не восстановлен",
        )
    };
    if change_count_on(pb) != Some(our_seq) {
        return Err(superseded());
    }
    if written {
        return Ok(our_seq);
    }

    match restore_on(pb, snap, our_seq) {
        Ok(true) => Err(WriteTextError::new(
            WriteFailKind::Restored,
            "не удалось записать временный текст в буфер обмена",
        )),
        Ok(false) => Err(superseded()),
        Err(error) => Err(WriteTextError::new(
            WriteFailKind::RestoreFailed,
            format!("не удалось записать временный текст в буфер обмена ({error})"),
        )),
    }
}

/// Собирает массив NSPasteboardItem ДО очистки буфера. Если сборка невозможна — буфер не трогаем.
unsafe fn build_items_array(snap: &ClipboardSnapshot) -> Result<(Obj, Vec<Obj>), PasteError> {
    unsafe {
        let arr_cls = class(c"NSMutableArray");
        let item_cls = class(c"NSPasteboardItem");
        let arr = msg_id_0(msg_id_0(arr_cls, sel(c"alloc")), sel(c"init"));
        if arr.is_null() {
            return Err(PasteError::not_sent("Не удалось подготовить массив восстановления буфера"));
        }
        let mut created: Vec<Obj> = Vec::with_capacity(snap.items.len());
        for item_data in &snap.items {
            let item = msg_id_0(msg_id_0(item_cls, sel(c"alloc")), sel(c"init"));
            if item.is_null() {
                break;
            }
            let mut item_ok = true;
            for (uti, val, rep) in item_data {
                let ok = match rep {
                    SavedRep::Data => msg_bool_2(item, sel(c"setData:forType:"), val.ptr(), uti.ptr()),
                    SavedRep::Plist => {
                        msg_bool_2(item, sel(c"setPropertyList:forType:"), val.ptr(), uti.ptr())
                    }
                    SavedRep::Text => msg_bool_2(item, sel(c"setString:forType:"), val.ptr(), uti.ptr()),
                };
                if ok == 0 {
                    item_ok = false;
                    break;
                }
            }
            if item_ok {
                msg_void_1(arr, sel(c"addObject:"), item);
                created.push(item);
            } else {
                msg_void_0(item, sel(c"release"));
                break;
            }
        }
        let complete = created.len() == snap.items.len();
        if !complete {
            for item in created {
                msg_void_0(item, sel(c"release"));
            }
            msg_void_0(arr, sel(c"release"));
            return Err(PasteError::not_sent("Часть форматов буфера не удалось подготовить к восстановлению"));
        }
        Ok((arr, created))
    }
}

fn restore_on(pb: Obj, snap: &ClipboardSnapshot, expected_seq: u64) -> Result<bool, PasteError> {
    unsafe {
        if change_count_on(pb) != Some(expected_seq) {
            return Ok(false); // Буфер уже не принадлежит нашей операции — не трогаем.
        }
        // Собираем объекты заранее (до clearContents), затем проверяем счётчик ещё раз вплотную к очистке.
        if !snap.items.is_empty() {
            let (arr, created) = build_items_array(snap)?;
            if change_count_on(pb) != Some(expected_seq) {
                for item in created {
                    msg_void_0(item, sel(c"release"));
                }
                msg_void_0(arr, sel(c"release"));
                return Ok(false);
            }
            msg_isize_0(pb, sel(c"clearContents"));
            let write_ok = msg_bool_1(pb, sel(c"writeObjects:"), arr);
            for item in created {
                msg_void_0(item, sel(c"release"));
            }
            msg_void_0(arr, sel(c"release"));
            if write_ok {
                return Ok(change_count_on(pb).is_some());
            }
            return Err(PasteError::not_sent("writeObjects не смог записать снимок в буфер"));
        }
        // Пустой снимок — очищаем обратно до пустого состояния.
        msg_isize_0(pb, sel(c"clearContents"));
        Ok(change_count_on(pb).is_some())
    }
}

pub(crate) fn snapshot_clipboard() -> Result<ClipboardSnapshot, PasteError> {
    snapshot_on(general_pasteboard()?)
}

pub(crate) fn write_clipboard_text(text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
    let pb = general_pasteboard().map_err(|e| WriteTextError::new(WriteFailKind::Untouched, e.to_string()))?;
    write_on(pb, text, snap)
}

pub(crate) fn restore_clipboard(snap: &ClipboardSnapshot, expected_seq: u64) -> Result<bool, PasteError> {
    let pb = general_pasteboard().map_err(|e| PasteError::not_sent(e.to_string()))?;
    restore_on(pb, snap, expected_seq)
}

pub(crate) fn clipboard_change_counter() -> Option<u64> {
    general_pasteboard().ok().and_then(change_count_on)
}


pub(crate) fn has_accessibility_permission(open_prompt: bool) -> bool {
    let settings = Settings {
        open_prompt_to_get_permissions: open_prompt,
        ..Default::default()
    };
    Enigo::new(&settings).is_ok()
}

pub(crate) fn open_accessibility_settings() {
    let ok = std::process::Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        let _ = std::process::Command::new("open")
            .args(["-b", "com.apple.systempreferences"])
            .spawn();
    }
}

/// Показывает сам .app-бандл в Finder — удобно перетащить его в список разрешений.
pub(crate) fn reveal_app_in_finder() {
    if let Ok(exe) = std::env::current_exe() {
        let mut p = exe.as_path();
        let mut found_app = None;
        loop {
            if p.extension().is_some_and(|ext| ext == "app") {
                found_app = Some(p.to_path_buf());
                break;
            }
            match p.parent() {
                Some(parent) => p = parent,
                None => break,
            }
        }
        let mut cmd = std::process::Command::new("open");
        cmd.arg("-R");
        cmd.arg(found_app.unwrap_or_else(|| exe.clone()));
        let _ = cmd.spawn();
    }
}

pub(crate) fn is_entry_ours(receipt: &WriteReceipt, _our_text: &str) -> Option<u64> {
    let c = clipboard_change_counter();
    if c == Some(receipt.seq) { c } else { None }
}

pub(crate) fn restore_entry(snap: &ClipboardSnapshot, receipt: &WriteReceipt, _our_text: &str) -> Result<bool, PasteError> {
    restore_clipboard(snap, receipt.seq)
}

/// Эмулирует Cmd+V (macOS) или Ctrl+V (Windows).
/// `verify_target` вызывается дважды: до нажатия модификатора и уже после нажатия модификатора
/// вплотную перед клавишей V. Если проверка не прошла — модификатор отпускается, V НЕ отправляется.
pub(crate) fn send_paste_shortcut(verify_target: &dyn Fn() -> bool) -> Result<(), PasteError> {
    let settings = Settings {
        open_prompt_to_get_permissions: false,
        ..Default::default()
    };
    let mut enigo = Enigo::new(&settings).map_err(|e| {
        PasteError::not_sent(format!(
            "нет права на эмуляцию клавиатуры (на macOS включите разрешение на управление): {e}"
        ))
    })?;

    let modifier = Key::Meta;

    if !verify_target() {
        return Err(PasteError::not_sent(
            "целевое поле или буфер обмена изменились до отправки сочетания вставки",
        ));
    }

    let res = (|| -> Result<(), PasteError> {
        enigo
            .key(modifier, Direction::Press)
            .map_err(|e| PasteError::not_sent(format!("не удалось нажать модификатор: {e}")))?;
        std::thread::sleep(Duration::from_millis(35));

        if !verify_target() {
            let _ = enigo.key(modifier, Direction::Release);
            return Err(PasteError::not_sent(
                "поле или буфер обмена изменились непосредственно перед вставкой — клавиша V не отправлена",
            ));
        }

        // kVK_ANSI_V (9) — физическая клавиша V, работает и при русской раскладке.
        enigo
            .raw(9, Direction::Click)
            .map_err(|e| PasteError::not_sent(format!("не удалось нажать клавишу V: {e}")))?;
        std::thread::sleep(Duration::from_millis(35));
        enigo
            .key(modifier, Direction::Release)
            .map_err(|e| PasteError::not_sent(format!("не удалось отпустить модификатор: {e}")))?;
        Ok(())
    })();
    if res.is_err() {
        let _ = enigo.key(modifier, Direction::Release);
    }
    res
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::sync::OnceLock;
    unsafe extern "C" {
        fn CFDataGetLength(data: CFRef) -> isize;
        fn CFDataGetBytePtr(data: CFRef) -> *const u8;
        fn CFDataCreate(alloc: CFRef, bytes: *const u8, len: isize) -> CFRef;
    }

    fn create_cf_data(bytes: &[u8]) -> CFRef {
        unsafe { CFDataCreate(std::ptr::null_mut(), bytes.as_ptr(), bytes.len() as isize) }
    }

    /// Отдельный именованный pasteboard — тесты никогда не трогают общий буфер пользователя.
    pub(crate) fn test_pasteboard_ptr() -> usize {
        static PB: OnceLock<usize> = OnceLock::new();
        *PB.get_or_init(|| {
            let name = RetainedCf::utf8("com.tinydictate.autotests.pasteboard").unwrap();
            let obj = unsafe {
                let cls = class(c"NSPasteboard");
                msg_id_1(cls, sel(c"pasteboardWithName:"), name.ptr())
            };
            // Удерживаем ссылку навсегда для всех тестов процесса.
            RetainedCf::retain(obj).map(|rc| {
                let raw = rc.ptr() as usize;
                std::mem::forget(rc);
                raw
            })
            .unwrap()
        })
    }

    pub(crate) fn snapshot_named() -> Result<ClipboardSnapshot, PasteError> {
        snapshot_on(test_pasteboard_ptr() as Obj)
    }

    pub(crate) fn write_text_named(text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
        write_on(test_pasteboard_ptr() as Obj, text, snap)
    }

    pub(crate) fn finish_write_named(
        snap: &ClipboardSnapshot,
        our_seq: u64,
        written: bool,
    ) -> Result<u64, WriteTextError> {
        finish_write_on(test_pasteboard_ptr() as Obj, snap, our_seq, written)
    }

    pub(crate) fn restore_named(snap: &ClipboardSnapshot, expected_seq: u64) -> Result<bool, PasteError> {
        restore_on(test_pasteboard_ptr() as Obj, snap, expected_seq)
    }

    pub(crate) fn counter_named() -> Option<u64> {
        change_count_on(test_pasteboard_ptr() as Obj)
    }

    pub(crate) fn clear_named() {
        unsafe {
            let pb = test_pasteboard_ptr() as Obj;
            msg_isize_0(pb, sel(c"clearContents"));
        }
    }

    pub(crate) fn write_user_text_named(text: &str) -> Result<(), PasteError> {
        // Безусловная запись «от имени пользователя» (как ручная копия): changeCount растёт естественно.
        unsafe {
            let pb = test_pasteboard_ptr() as Obj;
            msg_isize_0(pb, sel(c"clearContents"));
            let uti = RetainedCf::utf8("public.utf8-plain-text")?;
            let s = RetainedCf::utf8(text)?;
            if msg_bool_2(pb, sel(c"setString:forType:"), s.ptr(), uti.ptr()) == 0 {
                return Err(PasteError::not_sent("setString failed in test"));
            }
            Ok(())
        }
    }

    pub(crate) fn utf8_for_test(s: &str) -> RetainedCf {
        RetainedCf::utf8(s).unwrap()
    }

    pub(crate) fn write_items_named(items: &[Vec<(String, Vec<u8>)>]) -> Result<(), PasteError> {
        unsafe {
            let pb = test_pasteboard_ptr() as Obj;
            msg_isize_0(pb, sel(c"clearContents"));
            if items.is_empty() {
                return Ok(());
            }
            let arr = msg_id_0(msg_id_0(class(c"NSMutableArray"), sel(c"alloc")), sel(c"init"));
            if arr.is_null() {
                return Err(PasteError::not_sent("NSMutableArray alloc failed"));
            }
            for row in items {
                let item = msg_id_0(msg_id_0(class(c"NSPasteboardItem"), sel(c"alloc")), sel(c"init"));
                for (uti_str, bytes) in row {
                    let uti = RetainedCf::utf8(uti_str)?;
                    let data = RetainedCf::from_new(create_cf_data(bytes))
                        .ok_or_else(|| PasteError::not_sent("CFDataCreate failed"))?;
                    let ok = msg_bool_2(item, sel(c"setData:forType:"), data.ptr(), uti.ptr());
                    if ok == 0 {
                        return Err(PasteError::not_sent(format!("setData failed for {uti_str}")));
                    }
                }
                msg_void_1(arr, sel(c"addObject:"), item);
                msg_void_0(item, sel(c"release"));
            }
            let ok = msg_bool_1(pb, sel(c"writeObjects:"), arr);
            msg_void_0(arr, sel(c"release"));
            if ok { Ok(()) } else { Err(PasteError::not_sent("writeObjects failed in test setup")) }
        }
    }

    pub(crate) fn read_items_named() -> Vec<Vec<(String, Vec<u8>)>> {
        unsafe {
            let mut out = Vec::new();
            let pb = test_pasteboard_ptr() as Obj;
            let items_arr = msg_id_0(pb, sel(c"pasteboardItems"));
            if items_arr.is_null() {
                return out;
            }
            let count = msg_usize_0(items_arr, sel(c"count"));
            for i in 0..count {
                let item = msg_usize_1(items_arr, sel(c"objectAtIndex:"), i);
                let types_arr = msg_id_0(item, sel(c"types"));
                let ntypes = if types_arr.is_null() { 0 } else { msg_usize_0(types_arr, sel(c"count")) };
                let mut row = Vec::new();
                for t in 0..ntypes {
                    let uti_obj = msg_usize_1(types_arr, sel(c"objectAtIndex:"), t);
                    let utf8_ptr = msg_ptr_0(uti_obj, sel(c"UTF8String"));
                    if utf8_ptr.is_null() {
                        continue;
                    }
                    let uti = CStr::from_ptr(utf8_ptr as *const c_char)
                        .to_string_lossy()
                        .into_owned();
                    let data_obj = msg_id_1(item, sel(c"dataForType:"), uti_obj);
                    let bytes = if data_obj.is_null() {
                        Vec::new()
                    } else {
                        let len = CFDataGetLength(data_obj).max(0) as usize;
                        let ptr = CFDataGetBytePtr(data_obj);
                        if len > 0 && !ptr.is_null() {
                            std::slice::from_raw_parts(ptr, len).to_vec()
                        } else {
                            Vec::new()
                        }
                    };
                    row.push((uti, bytes));
                }
                out.push(row);
            }
            out
        }
    }

    unsafe fn msg_ptr_0(obj: Obj, s: Sel) -> *const u8 {
        let f: unsafe extern "C" fn(Obj, Sel) -> *const u8 =
            unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        unsafe { f(obj, s) }
    }

    pub(crate) fn read_plain_named() -> Option<String> {
        for row in read_items_named() {
            for (uti, bytes) in row {
                if uti == "public.utf8-plain-text" {
                    return String::from_utf8(bytes).ok();
                }
            }
        }
        None
    }
}
