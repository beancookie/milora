//! Windows 系统托盘图标。
//!
//! 发布版没有控制台窗口，托盘是唯一的常驻入口：左键/双击打开 Web 页面，
//! 右键弹出菜单（打开页面、打开知识库文件夹、重启、退出）。
//!
//! 实现只依赖 `windows-sys`，在一个独立线程里跑原生 Win32 消息循环；
//! 非 Windows 平台编译为空实现，主程序仍可用 Ctrl+C 退出。

#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::sync::OnceLock;
#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

#[cfg(windows)]
use tokio::sync::Notify;
#[cfg(windows)]
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
#[cfg(windows)]
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
#[cfg(windows)]
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
#[cfg(windows)]
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetSystemMetrics, HICON, HMENU, IDI_APPLICATION,
    IMAGE_ICON, LR_DEFAULTCOLOR, LR_LOADFROMFILE, LoadIconW, LoadImageW, MF_SEPARATOR, MF_STRING,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON,
    SM_CYSMICON, SetForegroundWindow, SetMenuDefaultItem, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_APP,
    WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP,
    WNDCLASSW,
};

#[cfg(windows)]
const WM_APP_TRAY: u32 = WM_APP + 1;
#[cfg(windows)]
const ICON_ID: u32 = 1;
#[cfg(windows)]
const CMD_OPEN: u32 = 1;
#[cfg(windows)]
const CMD_FOLDER: u32 = 2;
#[cfg(windows)]
const CMD_RESTART: u32 = 3;
#[cfg(windows)]
const CMD_EXIT: u32 = 4;

#[cfg(windows)]
static WINDOW: AtomicIsize = AtomicIsize::new(0);
#[cfg(windows)]
static ICON_ADDED: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static CONTEXT: OnceLock<Context> = OnceLock::new();

#[cfg(windows)]
struct Context {
    url: String,
    root: PathBuf,
    kb_dir: PathBuf,
    icon_path: Option<PathBuf>,
    quit: Arc<Notify>,
    zh: bool,
    tooltip: String,
    taskbar_created: u32,
    icon_handle: AtomicIsize,
}

/// 启动托盘线程。Windows 之外返回 `None`。
pub fn spawn(
    url: String,
    kb_dir: std::path::PathBuf,
    icon_path: Option<std::path::PathBuf>,
    quit: std::sync::Arc<tokio::sync::Notify>,
    zh: bool,
) -> Option<std::thread::JoinHandle<()>> {
    #[cfg(windows)]
    {
        std::thread::Builder::new()
            .name("milora-tray".into())
            .spawn(move || unsafe { run(url, kb_dir, icon_path, quit, zh) })
            .ok()
    }
    #[cfg(not(windows))]
    {
        let _ = (url, kb_dir, icon_path, quit, zh);
        None
    }
}

/// 请求托盘线程移除图标并退出消息循环；主线程在 HTTP 服务结束后调用。
pub fn stop() {
    #[cfg(windows)]
    unsafe {
        let hwnd = WINDOW.load(Ordering::SeqCst) as HWND;
        if !hwnd.is_null() {
            // 先从通知区域移除，避免线程卡在菜单里时留下“幽灵图标”。
            remove_icon(hwnd);
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }
}

/// 在项目根目录里找一个可用的图标文件，作为未嵌入资源时的回退。
pub fn find_icon(root: &std::path::Path) -> Option<std::path::PathBuf> {
    let candidates = [
        root.join("assets").join("milora.ico"),
        root.join("app").join("assets").join("milora.ico"),
    ];
    candidates
        .into_iter()
        .find(|path| path.is_file())
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(|dir| dir.join("milora.ico")))
                .filter(|path| path.is_file())
        })
}

#[cfg(windows)]
unsafe fn run(
    url: String,
    kb_dir: PathBuf,
    icon_path: Option<PathBuf>,
    quit: Arc<Notify>,
    zh: bool,
) {
    let root = kb_dir
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| kb_dir.clone());
    crate::logging::log(&root, "INFO", "托盘线程启动");

    let taskbar_created = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
    let tooltip = if zh {
        format!("Milora 本地知识库 · {url}")
    } else {
        format!("Milora knowledge base · {url}")
    };
    let _ = CONTEXT.set(Context {
        url,
        root,
        kb_dir,
        icon_path,
        quit,
        zh,
        tooltip: tooltip.to_string(),
        taskbar_created,
        icon_handle: AtomicIsize::new(0),
    });
    let Some(ctx) = CONTEXT.get() else { return };

    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let class_name = wide(crate::instance::WINDOW_CLASS);
    let window_name = wide("Milora");
    let class = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: instance,
        hIcon: unsafe { load_icon(ctx) },
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_name.as_ptr(),
    };
    // 已注册过时返回 0，但同一个类仍可继续创建窗口。
    let atom = unsafe { RegisterClassW(&class) };
    if atom == 0 {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        crate::logging::log(&ctx.root, "WARN", &format!("RegisterClassW 失败：{error}"));
    }

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            window_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        crate::logging::log(&ctx.root, "WARN", &format!("创建托盘窗口失败：{error}"));
        return;
    }

    WINDOW.store(hwnd as isize, Ordering::SeqCst);
    let added = unsafe { add_icon(hwnd, ctx) };
    crate::logging::log(
        &ctx.root,
        "INFO",
        if added {
            "托盘图标已添加"
        } else {
            "托盘图标添加失败"
        },
    );

    let mut message: MSG = unsafe { std::mem::zeroed() };
    loop {
        let result = unsafe { GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) };
        if result == 0 {
            crate::logging::log(&ctx.root, "INFO", "托盘消息循环收到 WM_QUIT");
            break;
        }
        if result == -1 {
            let error = unsafe { windows_sys::Win32::Foundation::GetLastError() };
            crate::logging::log(&ctx.root, "WARN", &format!("GetMessageW 失败：{error}"));
            break;
        }
        unsafe {
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }

    WINDOW.store(0, Ordering::SeqCst);
    crate::logging::log(&ctx.root, "INFO", "托盘线程结束");
}

#[cfg(windows)]
unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let context = CONTEXT.get();

    if message == WM_APP_TRAY {
        // 版本 4 通知：lParam 低 16 位才是鼠标消息。
        match (lparam as u32) & 0xFFFF {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => unsafe { open_page() },
            WM_RBUTTONUP | WM_CONTEXTMENU => unsafe { show_menu(hwnd) },
            _ => {}
        }
        return 0;
    }

    if message == crate::instance::WM_APP_SHOW {
        unsafe { open_page() };
        return 0;
    }

    if let Some(context) = context {
        if message == context.taskbar_created {
            // Explorer 重启后托盘图标会消失，需要重新挂上。
            ICON_ADDED.store(false, Ordering::SeqCst);
            unsafe { add_icon(hwnd, context) };
            return 0;
        }
    }

    match message {
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe {
                remove_icon(hwnd);
                WINDOW.store(0, Ordering::SeqCst);
                PostQuitMessage(0);
            }
            if let Some(context) = context {
                context.quit.notify_one();
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

#[cfg(windows)]
unsafe fn add_icon(hwnd: HWND, context: &Context) -> bool {
    if ICON_ADDED.load(Ordering::SeqCst) {
        return true;
    }
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = ICON_ID;
    data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    data.uCallbackMessage = WM_APP_TRAY;
    data.hIcon = context.icon_handle.load(Ordering::SeqCst) as HICON;
    copy_wide(&mut data.szTip, &context.tooltip);
    if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
        return false;
    }
    ICON_ADDED.store(true, Ordering::SeqCst);
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    unsafe {
        Shell_NotifyIconW(NIM_SETVERSION, &data);
    }
    true
}

#[cfg(windows)]
unsafe fn remove_icon(hwnd: HWND) {
    if !ICON_ADDED.swap(false, Ordering::SeqCst) {
        return;
    }
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = ICON_ID;
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &data);
    }
}

#[cfg(windows)]
unsafe fn show_menu(hwnd: HWND) {
    let Some(context) = CONTEXT.get() else { return };
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }

    let (open_label, folder_label, restart_label, exit_label) = if context.zh {
        (
            "打开 Web 页面",
            "打开知识库文件夹",
            "重启 Milora",
            "退出 Milora",
        )
    } else {
        (
            "Open web page",
            "Open knowledge base folder",
            "Restart Milora",
            "Exit Milora",
        )
    };
    unsafe {
        append(menu, open_label, CMD_OPEN);
        append(menu, folder_label, CMD_FOLDER);
        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        append(menu, restart_label, CMD_RESTART);
        append(menu, exit_label, CMD_EXIT);
        SetMenuDefaultItem(menu, CMD_OPEN, 0);

        let mut point = POINT { x: 0, y: 0 };
        GetCursorPos(&mut point);
        SetForegroundWindow(hwnd);
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        // 不补这一条，菜单会在某些情况下“粘”在屏幕上。
        PostMessageW(hwnd, WM_NULL, 0, 0);

        match command as u32 {
            CMD_OPEN => open_page(),
            CMD_FOLDER => open_folder(&context.kb_dir),
            CMD_RESTART => restart(),
            CMD_EXIT => exit(),
            _ => {}
        }
    }
}

#[cfg(windows)]
unsafe fn append(menu: HMENU, label: &str, id: u32) {
    let text = wide(label);
    unsafe {
        AppendMenuW(menu, MF_STRING, id as usize, text.as_ptr());
    }
}

#[cfg(windows)]
unsafe fn open_page() {
    if let Some(context) = CONTEXT.get() {
        crate::open_browser(&context.root, &context.url);
    }
}

#[cfg(windows)]
unsafe fn open_folder(path: &std::path::Path) {
    let _ = std::process::Command::new("explorer.exe").arg(path).spawn();
}

#[cfg(windows)]
unsafe fn restart() {
    if let Some(context) = CONTEXT.get() {
        crate::logging::log(&context.root, "INFO", "托盘菜单：重启");
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--restart").spawn();
    }
    unsafe { exit() };
}

#[cfg(windows)]
unsafe fn exit() {
    if let Some(context) = CONTEXT.get() {
        crate::logging::log(&context.root, "INFO", "托盘菜单：退出");
        context.quit.notify_one();
    }
    let hwnd = WINDOW.load(Ordering::SeqCst) as HWND;
    if !hwnd.is_null() {
        unsafe {
            remove_icon(hwnd);
            DestroyWindow(hwnd);
        }
    }
}

#[cfg(windows)]
unsafe fn load_icon(context: &Context) -> HICON {
    let instance = unsafe { GetModuleHandleW(std::ptr::null()) };
    let width = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let height = unsafe { GetSystemMetrics(SM_CYSMICON) };

    // 资源 ID 1 由 build.rs 写入 exe。
    let embedded = unsafe {
        LoadImageW(
            instance,
            1 as *const u16,
            IMAGE_ICON,
            width,
            height,
            LR_DEFAULTCOLOR,
        )
    };
    if !embedded.is_null() {
        let icon = embedded as HICON;
        context.icon_handle.store(icon as isize, Ordering::SeqCst);
        return icon;
    }

    if let Some(path) = &context.icon_path {
        let text = wide(&path.display().to_string());
        let loaded = unsafe {
            LoadImageW(
                std::ptr::null_mut(),
                text.as_ptr(),
                IMAGE_ICON,
                width,
                height,
                LR_LOADFROMFILE | LR_DEFAULTCOLOR,
            )
        };
        if !loaded.is_null() {
            let icon = loaded as HICON;
            context.icon_handle.store(icon as isize, Ordering::SeqCst);
            return icon;
        }
    }

    let fallback = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION as *const u16) };
    context
        .icon_handle
        .store(fallback as isize, Ordering::SeqCst);
    fallback
}

#[cfg(windows)]
fn copy_wide(destination: &mut [u16], text: &str) {
    let source: Vec<u16> = text.encode_utf16().collect();
    let count = source.len().min(destination.len().saturating_sub(1));
    destination[..count].copy_from_slice(&source[..count]);
    destination[count] = 0;
}

#[cfg(windows)]
fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}
