//! An auto-reset, per-login-session kernel event is the single-instance
//! guard. Windows releases it even on abnormal exit. It never touches older
//! builds, other applications or the firewall.
use std::{io, ptr};
use windows_sys::{
    core::w,
    Win32::{
        Foundation::{
            CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, WAIT_OBJECT_0,
        },
        System::Threading::{CreateEventW, SetEvent, WaitForSingleObject},
        UI::WindowsAndMessaging::{
            EnumWindows, GetPropW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
            SetForegroundWindow, SetPropW, ShowWindowAsync, SW_RESTORE,
        },
    },
};
const TAG: *const u16 = w!("LanDrop.Native.Window.0.3");
pub struct Instance(HANDLE);
impl Drop for Instance {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
unsafe extern "system" fn visit(hwnd: HWND, register: LPARAM) -> i32 {
    if register != 0 {
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != std::process::id() {
            return 1;
        }
        let mut text = [0u16; 64];
        let len = GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32).max(0) as usize;
        if String::from_utf16_lossy(&text[..len]) != "LanDrop" {
            return 1;
        }
        SetPropW(hwnd, TAG, ptr::dangling_mut());
        return 0;
    }
    if GetPropW(hwnd, TAG).is_null() {
        return 1;
    }
    if IsIconic(hwnd) != 0 {
        ShowWindowAsync(hwnd, SW_RESTORE);
    }
    SetForegroundWindow(hwnd);
    0
}
impl Instance {
    pub fn acquire() -> io::Result<Option<Self>> {
        if std::env::args_os().any(|s| s == "--independent")
            && std::env::var_os("LANDROP_HOME")
                .is_some_and(|s| std::path::Path::new(&s).is_absolute())
        {
            return Ok(Some(Self(ptr::null_mut())));
        }
        unsafe {
            let handle = CreateEventW(ptr::null(), 0, 0, w!("Local\\LanDrop.Native.Activate.0.3"));
            let already = GetLastError() == ERROR_ALREADY_EXISTS;
            if handle.is_null() {
                return Err(io::Error::last_os_error());
            }
            let instance = Self(handle);
            if already {
                SetEvent(handle);
                EnumWindows(Some(visit), 0);
                return Ok(None);
            }
            Ok(Some(instance))
        }
    }
    pub fn attach(&self) {
        if !self.0.is_null() {
            unsafe {
                EnumWindows(Some(visit), 1);
            }
        }
    }
    pub fn requested(&self) -> bool {
        !self.0.is_null() && unsafe { WaitForSingleObject(self.0, 0) == WAIT_OBJECT_0 }
    }
}
