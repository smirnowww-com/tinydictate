//! Автозапуск Windows: реестр HKCU CurrentVersion\\Run.

use crate::autostart::{Status, autostart_command_for_path, classify_command};
use std::ptr;
use windows_sys::Win32::Foundation::{ERROR_SUCCESS, WIN32_ERROR};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "TinyDictate";
const ERROR_FILE_NOT_FOUND: u32 = 2;

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn open_run_key(access: u32) -> Result<RegKeyGuard, String> {
    unsafe {
        let sub = wide(RUN_SUBKEY);
        let mut hkey: HKEY = ptr::null_mut();
        let rc: WIN32_ERROR = RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut hkey);
        if rc != ERROR_SUCCESS || hkey.is_null() {
            return Err(format!("RegOpenKeyExW вернул код {rc}"));
        }
        Ok(RegKeyGuard(hkey))
    }
}

fn read_run_value() -> Result<Option<String>, String> {
    let Ok(key) = open_run_key(KEY_READ) else {
        return Ok(None);
    };
    unsafe {
        let name = wide(VALUE_NAME);
        let mut ty: u32 = 0;
        let mut size: u32 = 0;
        let rc = RegQueryValueExW(key.0, name.as_ptr(), ptr::null(), &mut ty, ptr::null_mut(), &mut size);
        if rc == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if rc != ERROR_SUCCESS {
            return Err(format!("RegQueryValueExW вернул код {rc}"));
        }
        if ty != REG_SZ || size == 0 || size > 32768 {
            return Ok(Some(String::new()));
        }
        let mut buf = vec![0u8; size as usize];
        let rc2 = RegQueryValueExW(
            key.0,
            name.as_ptr(),
            ptr::null(),
            &mut ty,
            buf.as_mut_ptr(),
            &mut size,
        );
        if rc2 != ERROR_SUCCESS {
            return Err(format!("RegQueryValueExW вернул код {rc2}"));
        }
        let units: Vec<u16> = buf[..size as usize]
            .chunks_exact(2)
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        let nul = units.iter().position(|&u| u == 0).unwrap_or(units.len());
        Ok(Some(String::from_utf16_lossy(&units[..nul])))
    }
}

pub(crate) fn status() -> Result<Status, String> {
    let value = read_run_value()?;
    let exe = std::env::current_exe()
        .map_err(|e| format!("не удалось определить путь к tinydictate.exe: {e}"))?;
    Ok(classify_command(value.as_deref(), &autostart_command_for_path(&exe)))
}

pub(crate) fn set_enabled(enable: bool) -> Result<(), String> {
    let key = open_run_key(KEY_READ | KEY_WRITE)?;
    unsafe {
        let name = wide(VALUE_NAME);
        if enable {
            let exe = std::env::current_exe()
                .map_err(|e| format!("не удалось определить путь к tinydictate.exe: {e}"))?;
            let command = autostart_command_for_path(&exe);
            let data_w = wide(&command);
            let byte_len = (data_w.len() * 2) as u32;
            let rc = RegSetValueExW(key.0, name.as_ptr(), 0, REG_SZ, data_w.as_ptr() as *const u8, byte_len);
            if rc != ERROR_SUCCESS {
                return Err(format!("RegSetValueExW вернул код {rc}"));
            }
        } else {
            let rc = RegDeleteValueW(key.0, name.as_ptr());
            if rc != ERROR_SUCCESS && rc != ERROR_FILE_NOT_FOUND {
                return Err(format!("RegDeleteValueW вернул код {rc}"));
            }
        }
    }
    Ok(())
}
