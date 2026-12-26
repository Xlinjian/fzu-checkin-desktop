//! Windows 单实例保护与已有窗口唤醒，对应 `desktop/single_instance.py`。

use std::path::Path;
use sha2::{Digest, Sha256};

pub const APP_WINDOW_TITLE: &str = "福大晚点名 · 桌面管理";
pub const SHOW_WINDOW_MESSAGE: u32 = 0x8000 + 0x4F5B;
pub const ERROR_ALREADY_EXISTS: u32 = 183;

pub fn default_scope() -> String {
    let executable = std::env::current_exe()
        .or_else(|_| std::env::args_os().next().map(std::path::PathBuf::from).ok_or(std::io::Error::other("no argv")))
        .unwrap_or_default();
    let resolved = executable.canonicalize().unwrap_or(executable);
    resolved.to_string_lossy().to_lowercase()
}

pub fn mutex_name(scope: &str) -> String {
    let digest = Sha256::digest(scope.to_lowercase().as_bytes());
    format!("Local\\FzuAutoCheckin.{}", &hex::encode(digest)[..20])
}

#[cfg(windows)]
mod win {
    use super::*;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, BOOL, ERROR_ALREADY_EXISTS as WIN_ALREADY, HANDLE, HWND, LPARAM,
    };
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, OpenProcess, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowW, GetWindowTextW, GetWindowThreadProcessId, PostMessageW,
        SetForegroundWindow, ShowWindowAsync,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn window_belongs_to_executable(hwnd: HWND, executable: &str) -> bool {
        unsafe {
            let mut pid: u32 = 0;
            if GetWindowThreadProcessId(hwnd, &mut pid) == 0 {
                return false;
            }
            let handle = OpenProcess(0x1000, 0, pid);
            if handle.is_null() {
                return false;
            }
            let mut buf = vec![0u16; 32768];
            let mut size = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size);
            CloseHandle(handle);
            if ok == 0 {
                return false;
            }
            let actual = String::from_utf16_lossy(&buf[..size as usize]);
            let actual = Path::new(&actual)
                .canonicalize()
                .map(|p| p.to_string_lossy().replace('/', "\\").to_lowercase())
                .unwrap_or_else(|_| actual.replace('/', "\\").to_lowercase());
            let expected = Path::new(executable)
                .canonicalize()
                .map(|p| p.to_string_lossy().replace('/', "\\").to_lowercase())
                .unwrap_or_else(|_| executable.replace('/', "\\").to_lowercase());
            actual == expected
        }
    }

    struct EnumContext<'a> {
        executable: &'a str,
        matched: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam as *mut EnumContext);
        let mut title_buf = vec![0u16; 256];
        let len = GetWindowTextW(hwnd, title_buf.as_mut_ptr(), title_buf.len() as i32);
        if len > 0 {
            let title = String::from_utf16_lossy(&title_buf[..len as usize]);
            if title == APP_WINDOW_TITLE && window_belongs_to_executable(hwnd, ctx.executable) {
                ctx.matched = Some(hwnd);
            }
        }
        1
    }

    fn find_window_for_executable(executable: &str) -> HWND {
        let mut ctx = EnumContext {
            executable,
            matched: None,
        };
        unsafe {
            EnumWindows(Some(enum_proc), &mut ctx as *mut _ as LPARAM);
        }
        ctx.matched.unwrap_or(std::ptr::null_mut())
    }

    pub fn activate_existing_window(timeout: f64, executable: Option<&str>) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(timeout.max(0.0));
        let title = wide(APP_WINDOW_TITLE);
        loop {
            let hwnd = match executable {
                Some(exe) => find_window_for_executable(exe),
                None => unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) },
            };
            if !hwnd.is_null() {
                unsafe {
                    let posted =
                        PostMessageW(hwnd, SHOW_WINDOW_MESSAGE, 0, 0) != 0;
                    ShowWindowAsync(hwnd, 5);
                    SetForegroundWindow(hwnd);
                    return posted;
                }
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }

    pub struct SingleInstance {
        pub scope: String,
        pub handle: Option<HANDLE>,
        pub is_owner: bool,
    }

    impl SingleInstance {
        pub fn new(scope: Option<&str>) -> Self {
            SingleInstance {
                scope: scope.map(ToString::to_string).unwrap_or_else(default_scope),
                handle: None,
                is_owner: false,
            }
        }

        pub fn acquire(&mut self) -> Result<bool, std::io::Error> {
            if self.is_owner {
                return Ok(true);
            }
            let name = wide(&mutex_name(&self.scope));
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            if unsafe { GetLastError() } == WIN_ALREADY {
                unsafe {
                    CloseHandle(handle);
                }
                activate_existing_window(3.0, Some(&self.scope));
                return Ok(false);
            }
            self.handle = Some(handle);
            self.is_owner = true;
            Ok(true)
        }

        /// 与 `acquire` 相同的存在性互斥锁，但冲突时不尝试唤起窗口、不等待，
        /// 直接返回 false，供签到队列循环重试。
        pub fn try_acquire(&mut self) -> Result<bool, std::io::Error> {
            if self.is_owner {
                return Ok(true);
            }
            let name = wide(&mutex_name(&self.scope));
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            if handle.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            if unsafe { GetLastError() } == WIN_ALREADY {
                unsafe {
                    CloseHandle(handle);
                }
                return Ok(false);
            }
            self.handle = Some(handle);
            self.is_owner = true;
            Ok(true)
        }

        pub fn release(&mut self) {
            if let Some(handle) = self.handle.take() {
                unsafe {
                    CloseHandle(handle);
                }
            }
            self.is_owner = false;
        }
    }

    impl Drop for SingleInstance {
        fn drop(&mut self) {
            self.release();
        }
    }
}

#[cfg(not(windows))]
mod win {
    pub struct SingleInstance {
        pub scope: String,
        pub is_owner: bool,
    }

    impl SingleInstance {
        pub fn new(scope: Option<&str>) -> Self {
            SingleInstance {
                scope: scope.map(ToString::to_string).unwrap_or_else(default_scope),
                is_owner: false,
            }
        }
        pub fn acquire(&mut self) -> Result<bool, std::io::Error> {
            self.is_owner = true;
            Ok(true)
        }
        pub fn try_acquire(&mut self) -> Result<bool, std::io::Error> {
            self.is_owner = true;
            Ok(true)
        }
        pub fn release(&mut self) {
            self.is_owner = false;
        }
    }

    impl Drop for SingleInstance {
        fn drop(&mut self) {
            self.release();
        }
    }
}

pub use win::SingleInstance;

pub fn activate_existing_window(timeout: f64, executable: Option<&str>) -> bool {
    #[cfg(windows)]
    {
        win::activate_existing_window(timeout, executable)
    }
    #[cfg(not(windows))]
    {
        let _ = (timeout, executable);
        false
    }
}

#[allow(dead_code)]
fn _keep_constant() {
    let _ = ERROR_ALREADY_EXISTS;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutex_name_is_stable() {
        assert_eq!(mutex_name("C:\\a"), mutex_name("c:\\a"));
        assert!(mutex_name("C:\\a").starts_with("Local\\FzuAutoCheckin."));
        assert_eq!(mutex_name("C:\\a").len(), "Local\\FzuAutoCheckin.".len() + 20);
    }
}
