//! Milora：xerj 检索 + llama.cpp 生成，本地 Web 应用。

// 发布版是 GUI 子系统，双击时不弹控制台窗口；托盘提供打开页面与退出入口。
// `--selftest` / `--ocr` 会在启动时附加到父进程控制台。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod control;
mod convert;
mod corpus;
mod http;
mod i18n;
mod import;
mod index;
mod instance;
mod logging;
mod models;
mod net;
mod ocr;
mod pdf;
mod process;
mod rag;
mod settings;
mod state;
mod store;
mod tray;
mod watch;

use std::net::SocketAddr;

use anyhow::Context;

#[tokio::main]
async fn main() {
    if logging::console_mode() {
        logging::attach_console();
    }
    if std::env::args().any(|arg| arg == "--selftest") {
        std::process::exit(selftest());
    }
    if let Some(path) = flag_value("--ocr") {
        std::process::exit(ocr_test(&path));
    }

    let restart = std::env::args().any(|arg| arg == "--restart");
    if !instance::acquire(restart) {
        // 已有实例：它已经收到“打开 Web 页面”的消息，本次启动结束。
        return;
    }

    if let Err(error) = run().await {
        let message = format!("{error:#}");
        logging::startup_error(&config::find_root(), &message);
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let root = config::find_root();
    // 数据库先打开，才能把网页里保存的 `config.*` 覆盖值应用到启动配置。
    let store = store::Store::open(&root.join("milora.db"));
    let cfg = config::load_with_overrides(root, &store.settings_with_prefix("config."));
    std::fs::create_dir_all(&cfg.kb_dir).ok();

    let registry = models::Registry::load(&cfg.registry_path)
        .context("读取 models.json 失败，请确认项目根目录存在该文件")?;
    if store.degraded() {
        logging::log(
            &cfg.root,
            "WARN",
            "数据库不可用，本次使用内存存储（设置与对话不会保留）",
        );
    }
    store.import_legacy(&cfg);
    let shared = state::AppState::new(cfg.clone(), registry, store);

    http::bootstrap(&shared);
    control::auto_download(shared.clone());
    http::spawn_health(shared.clone());
    index::auto_start(shared.clone());
    watch::restart(&shared);

    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.web_port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("绑定端口失败：{addr}"))?;
    let url = format!("http://127.0.0.1:{}", cfg.web_port);

    let zh = matches!(shared.inner().lang, i18n::Lang::Zh);
    let tray_thread = tray::spawn(
        url.clone(),
        cfg.kb_dir.clone(),
        tray::find_icon(&cfg.root),
        shared.quit.clone(),
        zh,
    );

    logging::log(&cfg.root, "INFO", &format!("已启动 {url}"));
    if logging::console_mode() {
        println!("Milora 知识库已启动：{url}");
        println!("按 Ctrl+C 退出（托盘菜单也可以退出）。");
    }
    open_browser(&cfg.root, &url);

    // 托盘“退出”或 `POST /api/shutdown` 会唤醒 quit；直接放弃 serve 的优雅
    // 等待，避免长连接（SSE）把退出拖住。子进程由 shared.shutdown() 结束。
    let quit = shared.quit.clone();
    let result = tokio::select! {
        result = axum::serve(listener, http::router(shared.clone())) => {
            logging::log(&cfg.root, "INFO", "HTTP 服务结束");
            Some(result)
        }
        _ = tokio::signal::ctrl_c() => {
            logging::log(&cfg.root, "INFO", "收到 Ctrl+C");
            None
        }
        _ = quit.notified() => {
            logging::log(&cfg.root, "INFO", "收到退出请求");
            None
        }
    };

    shared.shutdown();
    tray::stop();
    // 托盘线程在正常路径会自己退出；这里不 join，避免菜单/消息框阻塞退出。
    drop(tray_thread);
    logging::log(&cfg.root, "INFO", "已退出");

    if let Some(result) = result {
        result.context("HTTP 服务异常退出")?;
    }
    Ok(())
}

/// 无界面自检：验证配置、路径、模型注册表与嵌入的前端资源。
fn selftest() -> i32 {
    let root = config::find_root();
    let store = store::Store::open(&root.join("milora.db"));
    let overrides = store.settings_with_prefix("config.");
    let cfg = config::load_with_overrides(root, &overrides);
    println!("root        = {}", cfg.root.display());
    println!("kb_dir      = {}", cfg.kb_dir.display());
    println!("index_dir   = {}", cfg.index_dir.display());
    println!("data_dir    = {}", cfg.data_dir.display());
    println!("db          = {}", cfg.db_path().display());
    println!("models_dir  = {}", cfg.models_dir.display());
    println!("settings    = {} 个覆盖值", overrides.len());
    println!("ocr_dir     = {}", cfg.ocr_dir().display());
    println!(
        "ocr         = {} (rusto {})",
        exists(ocr::ready(&cfg.ocr_dir())),
        rusto::version()
    );
    match cfg.pdfium_lib() {
        Some(path) => println!("pdfium      = ok ({})", path.display()),
        None => println!(
            "pdfium      = missing (expected {})",
            crate::pdf::platform_lib(&cfg).display()
        ),
    }
    println!(
        "xerj_exe    = {} ({})",
        cfg.xerj_exe.display(),
        exists(cfg.xerj_exe.is_file())
    );
    println!(
        "llama_exe   = {} ({})",
        cfg.llama_server_exe.display(),
        exists(cfg.llama_server_exe.is_file())
    );
    println!("web         = http://127.0.0.1:{}", cfg.web_port);
    println!("xerj_port   = {}", cfg.xerj_port);
    println!("llm_port    = {}", cfg.llm_port);

    let index_ok = http::has_asset("index.html");
    let library_ok = http::has_asset("library.html");
    let common_ok = http::has_asset("common.js");
    let chat_ok = http::has_asset("chat.js");
    let library_js_ok = http::has_asset("library.js");
    let settings_ok = http::has_asset("settings.html");
    let settings_js_ok = http::has_asset("settings.js");
    let css_ok = http::has_asset("styles.css");
    let favicon_ok = http::has_asset("favicon.ico");
    println!(
        "web assets  = index:{} library:{} settings:{} common:{} chat:{} library.js:{} settings.js:{} css:{} favicon:{}",
        exists(index_ok),
        exists(library_ok),
        exists(settings_ok),
        exists(common_ok),
        exists(chat_ok),
        exists(library_js_ok),
        exists(settings_js_ok),
        exists(css_ok),
        exists(favicon_ok)
    );

    let mut code = 0;
    match models::Registry::load(&cfg.registry_path) {
        Ok(registry) => {
            println!(
                "registry    = {} 个模型，默认 {}",
                registry.models.len(),
                registry.default_id()
            );
            for model in &registry.models {
                println!(
                    "  {:<24} ctx={:<6} {}",
                    model.id,
                    model.ctx.unwrap_or(0),
                    if model.installed(&cfg.models_dir) {
                        "已安装"
                    } else {
                        "未下载"
                    }
                );
            }
        }
        Err(error) => {
            eprintln!("registry    = 读取失败：{error:#}");
            code = 1;
        }
    }

    if !(index_ok
        && library_ok
        && settings_ok
        && common_ok
        && chat_ok
        && library_js_ok
        && settings_js_ok
        && css_ok
        && favicon_ok)
    {
        eprintln!("web assets  = 缺少前端资源，先运行 npm run build");
        code = 1;
    }
    code
}

fn exists(ok: bool) -> &'static str {
    if ok { "ok" } else { "missing" }
}

/// 读取 `--flag value` 形式的参数。
fn flag_value(name: &str) -> Option<String> {
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == name {
            return args.next();
        }
    }
    None
}

/// 离线 OCR 诊断：识别图片或扫描版 PDF 并打印文字，不启动 Web 服务。
fn ocr_test(path: &str) -> i32 {
    let cfg = config::load(config::find_root());
    let dir = cfg.ocr_dir();
    if !ocr::ready(&dir) {
        eprintln!(
            "OCR 模型缺失：{}（需要 {}、{}、{}）",
            dir.display(),
            ocr::DET,
            ocr::REC,
            ocr::DICT
        );
        return 1;
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!("读取文件失败：{error}");
            return 1;
        }
    };
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "pdf" {
        return pdf_test(&cfg, path, &bytes);
    }
    match ocr::recognize(&dir, &bytes) {
        Ok(text) => {
            println!("{} 行", text.lines);
            println!("{}", text.text);
            0
        }
        Err(ocr::OcrError::Empty) => {
            eprintln!("没有识别到文字");
            0
        }
        Err(error) => {
            eprintln!("识别失败：{error:?}");
            1
        }
    }
}

/// `--ocr` 的 PDF 分支：走与索引相同的逐页识别流程。
fn pdf_test(cfg: &config::Config, path: &str, bytes: &[u8]) -> i32 {
    let ocr_dir = cfg.ocr_dir();
    let pdfium = cfg.pdfium_lib();
    let settings = crate::pdf::Settings {
        ocr_dir: &ocr_dir,
        dpi: cfg.pdf_ocr_dpi,
        max_pages: cfg.pdf_ocr_max_pages,
        pdfium_lib: pdfium.as_deref(),
    };
    let name = std::path::Path::new(path)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("test.pdf")
        .to_string();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    match crate::pdf::convert(bytes, &name, &settings, &cancel, &mut |done, total| {
        eprintln!("第 {done}/{total} 页");
    }) {
        Ok(markdown) => {
            println!("{markdown}");
            0
        }
        Err(error) => {
            eprintln!("识别失败：{}", error.code());
            1
        }
    }
}

/// 用系统默认浏览器打开界面；托盘和首次启动都走这里。
///
/// 不直接依赖 `cmd /C start`：部分机器的 URL 关联哈希失效后，ShellExecute /
/// `start` 会静默失败（本机就是这种情况）。优先从注册表解析默认浏览器的 exe，
/// 直接带 URL 启动；再按常见浏览器路径兜底，最后才退回系统关联。
pub(crate) fn open_browser(root: &std::path::Path, url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let exe = default_browser_exe().or_else(common_browser_exe);
        if let Some(exe) = exe {
            match std::process::Command::new(&exe)
                .arg(url)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                Ok(child) => {
                    logging::log(
                        root,
                        "INFO",
                        &format!("已用 {} 打开 {url}（pid {}）", exe.display(), child.id()),
                    );
                    return;
                }
                Err(error) => {
                    logging::log(
                        root,
                        "WARN",
                        &format!("启动浏览器失败：{}（{error:#}）", exe.display()),
                    );
                }
            }
        }

        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(url)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
        logging::log(root, "INFO", &format!("已请求系统打开 {url}"));
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// 从注册表解析 `http` 协议默认浏览器的可执行文件路径。
#[cfg(windows)]
fn default_browser_exe() -> Option<std::path::PathBuf> {
    let prog_id = reg_string(
        windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\Shell\Associations\UrlAssociations\http\UserChoice",
        "ProgId",
    )?;
    let command = reg_string(
        windows_sys::Win32::System::Registry::HKEY_CLASSES_ROOT,
        &format!(r"{prog_id}\shell\open\command"),
        "",
    )?;
    browser_command_exe(&command)
}

/// 从 `"...\chrome.exe" --single-argument %1` 形式的命令里取出 exe 路径。
#[cfg(windows)]
fn browser_command_exe(command: &str) -> Option<std::path::PathBuf> {
    let command = command.trim();
    let path = if let Some(rest) = command.strip_prefix('"') {
        rest.split('"').next().unwrap_or_default()
    } else {
        command.split_whitespace().next().unwrap_or_default()
    };
    let path = std::path::PathBuf::from(path);
    path.is_file().then_some(path)
}

/// 注册表不可用或路径失效时的兜底列表。
#[cfg(windows)]
fn common_browser_exe() -> Option<std::path::PathBuf> {
    let candidates = [
        ("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
        ("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
        ("LOCALAPPDATA", r"Google\Chrome\Application\chrome.exe"),
        (
            "ProgramFiles(x86)",
            r"Microsoft\Edge\Application\msedge.exe",
        ),
        ("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
        ("ProgramFiles", r"Mozilla Firefox\firefox.exe"),
        (
            "ProgramFiles",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
        ),
    ];
    candidates.into_iter().find_map(|(variable, rest)| {
        let base = std::env::var_os(variable)?;
        let path = std::path::PathBuf::from(base).join(rest);
        path.is_file().then_some(path)
    })
}

/// 读取 `REG_SZ` 注册表值；失败返回 `None`。
#[cfg(windows)]
fn reg_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RRF_RT_REG_SZ, RegGetValueW};

    let subkey = wide(subkey);
    let value = wide(value);
    let mut bytes: u32 = 1024;
    loop {
        let mut buffer = vec![0u16; (bytes as usize) / 2];
        let mut size = bytes;
        let result = unsafe {
            RegGetValueW(
                root,
                subkey.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buffer.as_mut_ptr() as *mut _,
                &mut size,
            )
        };
        if result == 0 {
            let len = buffer
                .iter()
                .position(|&unit| unit == 0)
                .unwrap_or(buffer.len());
            return Some(String::from_utf16_lossy(&buffer[..len]));
        }
        // 234 = ERROR_MORE_DATA：按返回值扩容后重试。
        if result != 234 || size <= bytes || size > 1 << 20 {
            return None;
        }
        bytes = size;
    }
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}
