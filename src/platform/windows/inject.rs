//! Windows-реализация: Win32/UIA фокус, буфер с меткой владения и эмуляция Ctrl+V.

use crate::inject::{PasteError, WriteFailKind, WriteReceipt, WriteTextError};
use enigo::{Direction, Enigo, Key, Keyboard, Settings};
use std::time::Duration;
use std::ffi::c_void;
use std::ptr;
use std::sync::{Mutex, OnceLock};
use std::thread;
use windows_sys::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, GetLastError, GlobalFree, SetLastError,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, SAFEARRAY,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Ole::{
    CF_BITMAP, CF_ENHMETAFILE, CF_METAFILEPICT, CF_PALETTE, CF_UNICODETEXT, SafeArrayAccessData,
    SafeArrayDestroy, SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayUnaccessData,
};
use windows_sys::Win32::UI::Accessibility::CUIAutomation;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetForegroundWindow, GetGUIThreadInfo,
    GetMessageW, GetWindowThreadProcessId, GUITHREADINFO, HMENU, MSG, RegisterClassW, TranslateMessage,
    WNDCLASSW, WS_POPUP,
};

type Hwnd = *mut c_void;
type ComPtr = *mut c_void;
const CF_OWNERDISPLAY_FMT: u32 = 0x0080;
const RPC_E_CHANGED_MODE_HR: i32 = 0x8001_0106u32 as i32;

/// Сессия открытого буфера обмена с обязательным CloseClipboard в Drop.
struct OpenClipboardGuard;

impl OpenClipboardGuard {
    fn open() -> Result<Self, PasteError> {
        let owner = clipboard_owner_hwnd()?;
        for _ in 0..10 {
            unsafe {
                if OpenClipboard(owner) != 0 {
                    return Ok(Self);
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        Err(PasteError::not_sent("Буфер обмена занят другой программой — попробуйте ещё раз"))
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

unsafe extern "system" fn owner_wnd_proc(hwnd: Hwnd, msg: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Создаёт служебное невидимое окно, принадлежащее TinyDictate, на отдельном потоке с циклом Win32-сообщений.
/// Нужно, чтобы OpenClipboard(hwnd) / EmptyClipboard() назначали владельцем буфера НАШЕ окно,
/// а SetClipboardData после EmptyClipboard не падал.
fn clipboard_owner_hwnd() -> Result<Hwnd, PasteError> {
    static OWNER: OnceLock<usize> = OnceLock::new();
    static INIT_LOCK: Mutex<()> = Mutex::new(());

    if let Some(&h) = OWNER.get() {
        return Ok(h as Hwnd);
    }
    let _guard = INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(&h) = OWNER.get() {
        return Ok(h as Hwnd);
    }

    let (tx, rx) = std::sync::mpsc::channel::<Result<usize, String>>();
    thread::Builder::new()
        .name("tinydictate-clipboard-owner".to_string())
        .spawn(move || unsafe {
            let class_name: Vec<u16> = "TinyDictateClipboardOwnerWnd\0".encode_utf16().collect();
            let title: Vec<u16> = "TinyDictate Clipboard\0".encode_utf16().collect();
            let hinst = GetModuleHandleW(ptr::null());

            let mut wc: WNDCLASSW = std::mem::zeroed();
            wc.lpfnWndProc = Some(owner_wnd_proc);
            wc.hInstance = hinst as _;
            wc.lpszClassName = class_name.as_ptr();

            let atom = RegisterClassW(&wc);
            if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                let _ = tx.send(Err(format!("RegisterClassW failed, err={}", GetLastError())));
                return;
            }

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                title.as_ptr(),
                WS_POPUP, // Без WS_VISIBLE — окно скрыто.
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut::<c_void>() as HMENU,
                hinst as _,
                ptr::null(),
            );
            if hwnd.is_null() {
                let _ = tx.send(Err(format!("CreateWindowExW failed, err={}", GetLastError())));
                return;
            }

            let _ = tx.send(Ok(hwnd as usize));
            // Цикл сообщений работает всю жизнь приложения — окно обрабатывает сообщения владельца буфера.
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        })
        .map_err(|e| PasteError::not_sent(format!("Не удалось запустить поток служебного окна буфера: {e}")))?;

    match rx.recv_timeout(Duration::from_secs(3)) {
        Ok(Ok(h)) => {
            let _ = OWNER.set(h);
            Ok(h as Hwnd)
        }
        Ok(Err(e)) => Err(PasteError::not_sent(e)),
        Err(_) => Err(PasteError::not_sent("Служебное окно буфера обмена не создалось за 3 с")),
    }
}

pub(crate) struct ClipboardSnapshot {
    pub seq: u64,
    pub formats: Vec<(u32, Vec<u8>)>,
}

pub(crate) struct FocusTargetInner {
    pub pid: u32,
    pub hwnd_foreground: usize,
    pub hwnd_focus: usize,
    pub control_type: i32,
    pub runtime_id: Vec<i32>,
}

impl FocusTargetInner {
    pub(crate) fn debug_desc(&self) -> String {
        format!(
            "Windows pid={} hwnd={:#x} focus={:#x} ct={} runtime_id_len={}",
            self.pid, self.hwnd_foreground, self.hwnd_focus, self.control_type, self.runtime_id.len()
        )
    }
}

// ---- Windows UI Automation через COM IUIAutomation (raw vtable, C-ABI Win32) ----

const IID_IUIAUTOMATION: windows_sys::core::GUID =
    windows_sys::core::GUID::from_u128(0x30cbe57d_d9d0_452a_ab13_7ac5ac4825ee);

// Слоты vtable по UIAutomationClient.idl (IUnknown = слоты 0..=2):
// IUIAutomation: GetFocusedElement = 8.
// IUIAutomationElement: GetRuntimeId = 4, get_CurrentControlType = 21.
const SLOT_RELEASE: usize = 2;
const UIA_GET_FOCUSED_ELEMENT_SLOT: usize = 8;
const ELEM_GET_RUNTIME_ID_SLOT: usize = 4;
const ELEM_GET_CONTROL_TYPE_SLOT: usize = 21;

struct ComInitGuard {
    uninit: bool,
}

impl ComInitGuard {
    fn new() -> Option<Self> {
        unsafe {
            let hr = CoInitializeEx(ptr::null(), COINIT_MULTITHREADED as u32);
            if hr == 0 || hr == 1 {
                Some(Self { uninit: true })
            } else if hr == RPC_E_CHANGED_MODE_HR {
                // Поток уже инициализирован в STA — использовать COM можно, CoUninitialize не вызываем.
                Some(Self { uninit: false })
            } else {
                None
            }
        }
    }
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct UiaSession {
    // Поля drop'ятся в порядке объявления: сначала automation отпускаем вручную в Drop::drop,
    // затем com_init вызывает CoUninitialize — корректный порядок освобождения COM.
    com_init: ComInitGuard,
    automation: ComPtr,
}

unsafe fn com_slot(obj: ComPtr, slot: usize) -> *const c_void {
    unsafe {
        let vtbl = *(obj as *const *const *const c_void);
        *vtbl.add(slot)
    }
}

unsafe fn release_com(obj: ComPtr) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(ComPtr) -> u32 =
            unsafe { std::mem::transmute(com_slot(obj, SLOT_RELEASE)) };
        unsafe { f(obj) };
    }
}

impl UiaSession {
    fn new() -> Option<Self> {
        let com_init = ComInitGuard::new()?;
        let mut automation: ComPtr = ptr::null_mut();
        unsafe {
            let hr = CoCreateInstance(
                &CUIAutomation as *const _,
                ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IUIAUTOMATION as *const _,
                &mut automation,
            );
            if hr != 0 || automation.is_null() {
                return None; // com_init здесь же корректно деинициализируется.
            }
        }
        Some(Self { com_init, automation })
    }

    fn focused_element(&self) -> Option<ComPtr> {
        unsafe {
            let get_focused: unsafe extern "system" fn(ComPtr, *mut ComPtr) -> i32 =
                std::mem::transmute(com_slot(self.automation, UIA_GET_FOCUSED_ELEMENT_SLOT));
            let mut el: ComPtr = ptr::null_mut();
            let hr = get_focused(self.automation, &mut el);
            if hr != 0 || el.is_null() { None } else { Some(el) }
        }
    }
}

impl Drop for UiaSession {
    fn drop(&mut self) {
        let _ = self.com_init.uninit;
        unsafe { release_com(self.automation) };
    }
}

fn elem_control_type(elem: ComPtr) -> Option<i32> {
    unsafe {
        let f: unsafe extern "system" fn(ComPtr, *mut i32) -> i32 =
            std::mem::transmute(com_slot(elem, ELEM_GET_CONTROL_TYPE_SLOT));
        let mut ct: i32 = 0;
        if f(elem, &mut ct) != 0 || ct <= 0 {
            None
        } else {
            Some(ct)
        }
    }
}

fn elem_runtime_id(elem: ComPtr) -> Option<Vec<i32>> {
    unsafe {
        let f: unsafe extern "system" fn(ComPtr, *mut *mut SAFEARRAY) -> i32 =
            std::mem::transmute(com_slot(elem, ELEM_GET_RUNTIME_ID_SLOT));
        let mut psa: *mut SAFEARRAY = ptr::null_mut();
        if f(elem, &mut psa) != 0 || psa.is_null() {
            return None;
        }
        struct PsaGuard(*mut SAFEARRAY);
        impl Drop for PsaGuard {
            fn drop(&mut self) {
                unsafe { SafeArrayDestroy(self.0) };
            }
        }
        let guard = PsaGuard(psa);
        let mut lb: i32 = 0;
        let mut ub: i32 = -1;
        if SafeArrayGetLBound(guard.0, 1, &mut lb) != 0 || SafeArrayGetUBound(guard.0, 1, &mut ub) != 0 {
            return None;
        }
        if ub < lb {
            return None;
        }
        let len = (ub - lb + 1) as usize;
        let mut data: *mut c_void = ptr::null_mut();
        if SafeArrayAccessData(guard.0, &mut data) != 0 || data.is_null() {
            return None;
        }
        let slice = std::slice::from_raw_parts(data as *const i32, len).to_vec();
        SafeArrayUnaccessData(guard.0);
        if slice.iter().all(|&v| v == 0) {
            return None;
        }
        Some(slice)
    }
}

struct FocusedUiaElement {
    ptr: ComPtr,
}

impl Drop for FocusedUiaElement {
    fn drop(&mut self) {
        unsafe { release_com(self.ptr) };
    }
}

/// Мягкий запрос UIA: контейнеры (Pane/Group и т.п.) и отсутствие runtime ID не делают цель неизвестной.
/// Возвращает None, только если сам фокусный COM-элемент получить не удалось.
fn query_uia_focused_soft(session: &UiaSession) -> Option<(i32, Vec<i32>)> {
    // Оборачиваем COM-указатель владельцем с Drop — никаких утечек при выходе.
    let elem = FocusedUiaElement { ptr: session.focused_element()? };
    let ct = elem_control_type(elem.ptr).unwrap_or(0);
    let runtime_id = elem_runtime_id(elem.ptr).unwrap_or_default();
    Some((ct, runtime_id))
}

fn capture_win_focus() -> Option<FocusTargetInner> {
    unsafe {
        let hwnd_fg: Hwnd = GetForegroundWindow();
        if hwnd_fg.is_null() {
            return None;
        }
        let mut pid: u32 = 0;
        let tid = GetWindowThreadProcessId(hwnd_fg, &mut pid);
        if tid == 0 || pid == 0 || pid == std::process::id() {
            return None;
        }
        // hwndFocus best-effort: в ряде приложений временно равен null — окно (HWND+PID) всё равно известно.
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        let hwnd_focus = if GetGUIThreadInfo(tid, &mut info) != 0 && !info.hwndFocus.is_null() {
            info.hwndFocus as usize
        } else {
            0
        };

        // UIA — только дополнение к окну. Не проверяем PID native HWND элемента: у хостовых окон
        // (ApplicationFrameHost и др.) активное окно принадлежит хост-процессу, а контрол — приложению.
        let (control_type, runtime_id) = match UiaSession::new() {
            Some(session) => query_uia_focused_soft(&session).unwrap_or((0, Vec::new())),
            None => (0, Vec::new()),
        };

        Some(FocusTargetInner {
            pid,
            hwnd_foreground: hwnd_fg as usize,
            hwnd_focus,
            control_type,
            runtime_id,
        })
    }
}

pub(crate) fn capture_focus_target() -> Option<FocusTargetInner> {
    capture_win_focus()
}

pub(crate) fn focus_target_matches(saved: &FocusTargetInner, now: &FocusTargetInner) -> bool {
    crate::inject::windows_focus_rules_match(
        (saved.pid, saved.hwnd_foreground, saved.hwnd_focus, &saved.runtime_id),
        (now.pid, now.hwnd_foreground, now.hwnd_focus, &now.runtime_id),
    )
}

pub(crate) fn target_is_current(saved: &FocusTargetInner) -> bool {
    let Some(now) = capture_win_focus() else {
        return false;
    };
    focus_target_matches(saved, &now)
}

fn is_non_hglobal_or_owner_format(fmt: u32) -> bool {
    fmt == u32::from(CF_BITMAP)
        || fmt == u32::from(CF_METAFILEPICT)
        || fmt == u32::from(CF_PALETTE)
        || fmt == u32::from(CF_ENHMETAFILE)
        || fmt == CF_OWNERDISPLAY_FMT
}

fn global_to_vec(h: *mut c_void) -> Option<Vec<u8>> {
    unsafe {
        SetLastError(0);
        let size = GlobalSize(h);
        if size == 0 && GetLastError() != 0 {
            return None; // GlobalSize==0 из-за ошибки, а не из-за пустого HGLOBAL.
        }
        if size == 0 {
            return Some(Vec::new());
        }
        let ptr = GlobalLock(h);
        if ptr.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(ptr as *const u8, size).to_vec();
        GlobalUnlock(h);
        Some(bytes)
    }
}

pub(crate) fn snapshot_clipboard() -> Result<ClipboardSnapshot, PasteError> {
    unsafe {
        let guard = OpenClipboardGuard::open()?;
        let seq_start = GetClipboardSequenceNumber();
        let mut formats: Vec<(u32, Vec<u8>)> = Vec::new();

        let mut fmt: u32 = 0;
        loop {
            SetLastError(0);
            let next = EnumClipboardFormats(fmt);
            if next == 0 {
                if GetLastError() != 0 {
                    return Err(PasteError::not_sent("Не удалось перечислить форматы буфера обмена — буфер не тронут"));
                }
                break;
            }
            fmt = next;
            if fmt == marker_format_id() {
                // Служебный формат метки TinyDictate (если остался от прежнего сбоя) в снимок не берём.
                continue;
            }

            if is_non_hglobal_or_owner_format(fmt) {
                return Err(PasteError::not_sent(
                    "В буфере данные в формате GDI-хендла/owner-display — авто-вставка их не трогает, чтобы не потерять",
                ));
            }

            let h = GetClipboardData(fmt);
            if h.is_null() {
                return Err(PasteError::not_sent("Формат буфера недоступен для чтения — буфер не тронут"));
            }
            let Some(bytes) = global_to_vec(h) else {
                return Err(PasteError::not_sent("Не удалось полностью прочитать формат буфера — буфер не тронут"));
            };
            formats.push((fmt, bytes));
        }

        let seq_end = GetClipboardSequenceNumber();
        drop(guard); // CloseClipboard
        if seq_start != seq_end || GetClipboardSequenceNumber() != seq_start {
            return Err(PasteError::not_sent("Буфер обмена менялся во время чтения снимка — буфер не тронут"));
        }

        Ok(ClipboardSnapshot { seq: seq_start as u64, formats })
    }
}

unsafe fn alloc_hglobal(data: &[u8]) -> *mut c_void {
    unsafe {
        let hg = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1));
        if hg.is_null() {
            return ptr::null_mut();
        }
        let ptr = GlobalLock(hg);
        if ptr.is_null() {
            GlobalFree(hg);
            return ptr::null_mut();
        }
        if !data.is_empty() {
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
        }
        GlobalUnlock(hg);
        hg
    }
}

/// Восстанавливает снимок В УЖЕ ОТКРЫТОЙ сессии OpenClipboard.
/// Все HGLOBAL подготавливаются ДО EmptyClipboard — при ошибке подготовки буфер не очищается.
unsafe fn restore_in_open_session(snap: &ClipboardSnapshot) -> Result<(), String> {
    unsafe {
        let mut prepared: Vec<(u32, *mut c_void)> = Vec::with_capacity(snap.formats.len());
        for (fmt, data) in &snap.formats {
            let hg = alloc_hglobal(data);
            if hg.is_null() {
                for (_, h) in prepared {
                    GlobalFree(h);
                }
                return Err("не удалось выделить память под снимок до очистки буфера".to_string());
            }
            prepared.push((*fmt, hg));
        }

        if EmptyClipboard() == 0 {
            for (_, h) in prepared {
                GlobalFree(h);
            }
            return Err("EmptyClipboard не смог очистить буфер при восстановлении".to_string());
        }

        let mut all_ok = true;
        for (fmt, hg) in prepared {
            if SetClipboardData(fmt, hg).is_null() {
                GlobalFree(hg);
                all_ok = false;
            }
        }
        if all_ok { Ok(()) } else { Err("SetClipboardData вернул ошибку для части форматов снимка".to_string()) }
    }
}

fn marker_format_id() -> u32 {
    static FMT: OnceLock<u32> = OnceLock::new();
    *FMT.get_or_init(|| unsafe {
        let name: Vec<u16> = "TinyDictate.PasteOpToken.v1\0".encode_utf16().collect();
        RegisterClipboardFormatW(name.as_ptr())
    })
}

fn next_marker_tag() -> String {
    static NEXT_OP: AtomicU64 = AtomicU64::new(1);
    let n = NEXT_OP.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("tinydictate:{}:{n}:{nanos}", std::process::id())
}

pub(crate) fn write_clipboard_text(text: &str, snap: &ClipboardSnapshot) -> Result<WriteReceipt, WriteTextError> {
    unsafe {
        let fmt_marker = marker_format_id();
        if fmt_marker == 0 {
            return Err(WriteTextError::new(
                WriteFailKind::Untouched,
                "не удалось зарегистрировать формат метки буфера — буфер не тронут",
            ));
        }
        let tag = next_marker_tag();

        // HGLOBAL и текста, и метки готовим ДО OpenClipboard/EmptyClipboard.
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        let text_bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
        let our_hg = alloc_hglobal(text_bytes);
        if our_hg.is_null() {
            return Err(WriteTextError::new(
                WriteFailKind::Untouched,
                "не удалось подготовить память под временный текст — буфер не тронут",
            ));
        }

        let mut marker_wide: Vec<u16> = tag.encode_utf16().collect();
        marker_wide.push(0);
        let marker_bytes_raw =
            std::slice::from_raw_parts(marker_wide.as_ptr() as *const u8, marker_wide.len() * 2);
        let marker_hg = alloc_hglobal(marker_bytes_raw);
        if marker_hg.is_null() {
            GlobalFree(our_hg);
            return Err(WriteTextError::new(
                WriteFailKind::Untouched,
                "не удалось подготовить память под метку операции — буфер не тронут",
            ));
        }

        let guard = match OpenClipboardGuard::open() {
            Ok(g) => g,
            Err(e) => {
                GlobalFree(our_hg);
                GlobalFree(marker_hg);
                return Err(WriteTextError::new(WriteFailKind::Untouched, e.to_string()));
            }
        };

        if GetClipboardSequenceNumber() as u64 != snap.seq {
            GlobalFree(our_hg);
            GlobalFree(marker_hg);
            return Err(WriteTextError::new(
                WriteFailKind::Superseded,
                "буфер обмена изменился между снимком и подменой — подмена отменена, чужие данные сохранены",
            ));
        }

        if EmptyClipboard() == 0 {
            GlobalFree(our_hg);
            GlobalFree(marker_hg);
            return Err(WriteTextError::new(
                WriteFailKind::Untouched,
                "EmptyClipboard не смог очистить временный буфер — запись отменена",
            ));
        }

        if SetClipboardData(u32::from(CF_UNICODETEXT), our_hg).is_null() {
            GlobalFree(our_hg);
            GlobalFree(marker_hg);
            return match restore_in_open_session(snap) {
                Ok(()) => Err(WriteTextError::new(
                    WriteFailKind::Restored,
                    "SetClipboardData не смог записать временный текст",
                )),
                Err(re) => Err(WriteTextError::new(
                    WriteFailKind::RestoreFailed,
                    format!("SetClipboardData не смог записать временный текст ({re})"),
                )),
            };
        }

        // Текст уже передан системе (our_hg не освобождаем). Если метка не записалась — откатываем снимок.
        if SetClipboardData(fmt_marker, marker_hg).is_null() {
            GlobalFree(marker_hg);
            return match restore_in_open_session(snap) {
                Ok(()) => Err(WriteTextError::new(
                    WriteFailKind::Restored,
                    "SetClipboardData не смог записать метку операции",
                )),
                Err(re) => Err(WriteTextError::new(
                    WriteFailKind::RestoreFailed,
                    format!("SetClipboardData не смог записать метку операции ({re})"),
                )),
            };
        }

        drop(guard); // CloseClipboard — после закрытия Windows досинтезирует CF_TEXT/CF_LOCALE, наши форматы остаются.
        let our_seq = GetClipboardSequenceNumber() as u64;
        Ok(WriteReceipt { seq: our_seq, tag })
    }
}

/// Читает UTF-16 строку из HGLOBAL в открытой сессии с ограничением по GlobalSize (без чтения за границей).
unsafe fn read_wide_handle_in_open_session(h: *mut c_void) -> Option<String> {
    unsafe {
        if h.is_null() {
            return None;
        }
        SetLastError(0);
        let size = GlobalSize(h);
        if size == 0 && GetLastError() != 0 {
            return None;
        }
        if size < 2 {
            return Some(String::new());
        }
        let p = GlobalLock(h);
        if p.is_null() {
            return None;
        }
        let max_units = size / 2;
        let ptr_u16 = p as *const u16;
        let mut len = 0usize;
        while len < max_units && *ptr_u16.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr_u16, len);
        let out = String::from_utf16_lossy(slice);
        GlobalUnlock(h);
        Some(out)
    }
}

unsafe fn entry_matches_in_open_session(expected_text: &str, expected_tag: &str) -> bool {
    unsafe {
        let text_h = GetClipboardData(u32::from(CF_UNICODETEXT));
        if read_wide_handle_in_open_session(text_h).as_deref() != Some(expected_text) {
            return false;
        }
        let marker_h = GetClipboardData(marker_format_id());
        read_wide_handle_in_open_session(marker_h).as_deref() == Some(expected_tag)
    }
}

/// Владение буфером на Windows: совпадают И наш временный текст, И уникальная метка операции в своём формате.
/// Системный синтез форматов и рост счётчика не мешают, а любая новая копия пользователя (даже того же текста)
/// очищает буфер и стирает метку — поэтому чужая копия не принимается за нашу.
pub(crate) fn our_entry_and_recent_seq(expected_text: &str, expected_tag: &str) -> Option<u64> {
    match OpenClipboardGuard::open() {
        Ok(guard) => {
            let out = unsafe {
                if entry_matches_in_open_session(expected_text, expected_tag) {
                    // Счётчик снимаем ВНУТРИ той же открытой сессии — пока она открыта, запись другими невозможна.
                    Some(GetClipboardSequenceNumber() as u64)
                } else {
                    None
                }
            };
            drop(guard);
            out
        }
        Err(_) => None,
    }
}

pub(crate) fn clipboard_change_counter() -> Option<u64> {
    Some(unsafe { GetClipboardSequenceNumber() as u64 })
}

/// Восстанавливает снимок, только если текст и метка нашей операции на месте. Проверка и восстановление
/// происходят внутри ОДНОЙ открытой сессии OpenClipboard — другой процесс не может вклиниться между ними.
pub(crate) fn restore_clipboard_if_ours(
    snap: &ClipboardSnapshot,
    expected_text: &str,
    expected_tag: &str,
) -> Result<bool, PasteError> {
    unsafe {
        let guard = OpenClipboardGuard::open().map_err(|e| PasteError::not_sent(e.to_string()))?;
        if !entry_matches_in_open_session(expected_text, expected_tag) {
            drop(guard);
            return Ok(false);
        }
        restore_in_open_session(snap).map_err(PasteError::not_sent)?;
        drop(guard);
        Ok(true)
    }
}

pub(crate) fn has_accessibility_permission(_open_prompt: bool) -> bool {
    true
}

pub(crate) fn open_accessibility_settings() {}

pub(crate) fn reveal_app_in_finder() {}

pub(crate) fn is_entry_ours(receipt: &WriteReceipt, our_text: &str) -> Option<u64> {
    our_entry_and_recent_seq(our_text, &receipt.tag)
}

pub(crate) fn restore_entry(snap: &ClipboardSnapshot, receipt: &WriteReceipt, our_text: &str) -> Result<bool, PasteError> {
    restore_clipboard_if_ours(snap, our_text, &receipt.tag)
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

    let modifier = Key::Control;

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

        // Key::V -> VK_V -> системный скан-код V. Не использовать enigo.raw(0x56):
        // на Windows raw() принимает скан-код (0x2F), а не виртуальный код 0x56!
        enigo
            .key(Key::V, Direction::Click)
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
