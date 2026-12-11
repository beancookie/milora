//! 单实例控制。
//!
//! 用一个命名互斥量标记“已经有 Milora 在运行”。重复启动时给已有的托盘窗口
//! 发消息，让它打开浏览器，然后本进程直接退出；`--restart` 则会等待旧实例
//! 释放互斥量后再继续启动。

#[cfg(windows)]
pub const WINDOW_CLASS: &str = "MiloraTrayWindow";
/// 让已有实例打开 Web 页面。
#[cfg(windows)]
pub const WM_APP_SHOW: u32 = 0x8000 + 2;

#[cfg(windows)]
const MUTEX_NAME: &str = "Local\\Milora.SingleInstance";

/// 返回 `true` 表示本进程成为唯一实例；`false` 表示已有实例接管了本次启动。
#[cfg(windows)]
pub fn acquire(restart: bool) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};

    let name = wide(MUTEX_NAME);
    let class = wide(WINDOW_CLASS);

    if restart {
        // 旧实例在托盘“重启”后开始退出，最多等 15 秒让它释放互斥量。
        for _ in 0..75 {
            if let Some(handle) = create_mutex(&name) {
                // 句柄要一直存活到进程退出，故意不 CloseHandle。
                let _ = handle;
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        return false;
    }

    if let Some(handle) = create_mutex(&name) {
        // 句柄要一直存活到进程退出，故意不 CloseHandle。
        let _ = handle;
        return true;
    }

    // 窗口可能还在创建中：短暂重试，确保重复启动也能打开页面。
    for _ in 0..20 {
        let hwnd = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
        if !hwnd.is_null() {
            unsafe {
                PostMessageW(hwnd, WM_APP_SHOW, 0, 0);
            }
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

#[cfg(not(windows))]
pub fn acquire(_restart: bool) -> bool {
    true
}

#[cfg(windows)]
fn create_mutex(name: &[u16]) -> Option<windows_sys::Win32::Foundation::HANDLE> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;

    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return None;
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        None
    } else {
        Some(handle)
    }
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
