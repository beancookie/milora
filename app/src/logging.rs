//! 运行日志与发布版控制台处理。
//!
//! 发布版在 Windows 上是 GUI 子系统，没有控制台窗口；启动、退出和错误都写
//! 到项目根目录的 `.tmp/milora.log`。`--selftest` / `--ocr` 需要把结果打印到
//! 启动它的终端，因此会临时附加到父进程控制台。

use std::io::Write;
use std::path::Path;

/// 命令行诊断模式：`--selftest` 和 `--ocr` 需要终端输出。
///
/// 调试构建自带控制台，也按“有控制台”处理，避免启动错误时弹消息框。
pub fn console_mode() -> bool {
    cfg!(debug_assertions)
        || std::env::args().any(|arg| arg == "--selftest" || arg == "--ocr")
}

/// 附加到启动本进程的控制台，并把标准输出/错误指向 `CONOUT$`。
#[cfg(windows)]
pub fn attach_console() {
    use std::ptr;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_OUTPUT_HANDLE,
        SetStdHandle,
    };

    unsafe {
        // 在管道/重定向里运行时，标准输出已经有效，不要换成 CONOUT$，
        // 否则 `--selftest | Out-String` 这类用法拿不到内容。
        let existing = GetStdHandle(STD_OUTPUT_HANDLE);
        if !existing.is_null() && existing != INVALID_HANDLE_VALUE {
            return;
        }
    }

    let name: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        let mut handle = CreateFileW(
            name.as_ptr(),
            FILE_GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null(),
            OPEN_EXISTING,
            0,
            ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            // 没有父控制台（例如双击）时退到 NUL，避免 println! 写失败后 panic。
            let nul: Vec<u16> = "NUL\0".encode_utf16().collect();
            handle = CreateFileW(
                nul.as_ptr(),
                FILE_GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            );
        }
        if handle != INVALID_HANDLE_VALUE {
            SetStdHandle(STD_OUTPUT_HANDLE, handle);
            SetStdHandle(STD_ERROR_HANDLE, handle);
        }
    }
}

#[cfg(not(windows))]
pub fn attach_console() {}

/// 追加一条日志；日志目录不可写时静默忽略，不影响主流程。
pub fn log(root: &Path, level: &str, message: &str) {
    let dir = root.join(".tmp");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let path = dir.join("milora.log");
    // 单文件超过 2 MB 就轮换一次，避免长期运行无限增长。
    if std::fs::metadata(&path)
        .map(|meta| meta.len() > 2 * 1024 * 1024)
        .unwrap_or(false)
    {
        let _ = std::fs::remove_file(&path);
    }
    let line = format!("{} [{level}] {message}\n", now());
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
}

/// 启动失败：写日志；没有控制台时弹一个消息框，避免双击后“什么都没发生”。
pub fn startup_error(root: &Path, message: &str) {
    log(root, "ERROR", message);
    #[cfg(windows)]
    {
        if !console_mode() {
            message_box("Milora 启动失败", message);
        }
    }
}

#[cfg(windows)]
pub fn message_box(title: &str, text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    };

    let title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
        );
    }
}

#[cfg(windows)]
fn now() -> String {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;

    let mut time: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { GetLocalTime(&mut time) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        time.wYear, time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond, time.wMilliseconds
    )
}

#[cfg(not(windows))]
fn now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format!("epoch {secs}")
}
