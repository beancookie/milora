//! Milora：xerj 检索 + llama.cpp 生成，本地 Web 应用。

mod config;
mod control;
mod convert;
mod corpus;
mod http;
mod i18n;
mod import;
mod index;
mod models;
mod net;
mod ocr;
mod pdf;
mod process;
mod rag;
mod state;
mod store;
mod watch;

use std::net::SocketAddr;

use anyhow::Context;

#[tokio::main]
async fn main() {
    if std::env::args().any(|arg| arg == "--selftest") {
        std::process::exit(selftest());
    }
    if let Some(path) = flag_value("--ocr") {
        std::process::exit(ocr_test(&path));
    }
    if let Err(error) = run().await {
        eprintln!("milora 启动失败：{error:#}");
        std::process::exit(1);
    }
}

async fn run() -> anyhow::Result<()> {
    let root = config::find_root();
    let cfg = config::load(root);
    std::fs::create_dir_all(&cfg.kb_dir).ok();

    let registry = models::Registry::load(&cfg.registry_path)
        .context("读取 models.json 失败，请确认项目根目录存在该文件")?;
    let store = store::Store::open(&cfg.db_path());
    if store.degraded() {
        eprintln!("milora: 数据库不可用，本次使用内存存储（设置与对话不会保留）");
    }
    store.import_legacy(&cfg);
    let shared = state::AppState::new(cfg.clone(), registry, store);

    http::bootstrap(&shared);
    http::spawn_health(shared.clone());
    index::auto_start(shared.clone());
    watch::restart(&shared);

    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.web_port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("绑定端口失败：{addr}"))?;
    let url = format!("http://127.0.0.1:{}", cfg.web_port);
    println!("Milora 知识库已启动：{url}");
    println!("按 Ctrl+C 退出。");
    open_browser(&url);

    axum::serve(listener, http::router(shared.clone()))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("HTTP 服务异常退出")?;

    shared.shutdown();
    Ok(())
}

/// 无界面自检：验证配置、路径、模型注册表与嵌入的前端资源。
fn selftest() -> i32 {
    let root = config::find_root();
    let cfg = config::load(root);
    println!("root        = {}", cfg.root.display());
    println!("kb_dir      = {}", cfg.kb_dir.display());
    println!("index_dir   = {}", cfg.index_dir.display());
    println!("data_dir    = {}", cfg.data_dir.display());
    println!("db          = {}", cfg.db_path().display());
    println!("models_dir  = {}", cfg.models_dir.display());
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
    println!("xerj_exe    = {} ({})", cfg.xerj_exe.display(), exists(cfg.xerj_exe.is_file()));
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
    let css_ok = http::has_asset("styles.css");
    println!(
        "web assets  = index:{} library:{} common:{} chat:{} library.js:{} css:{}",
        exists(index_ok),
        exists(library_ok),
        exists(common_ok),
        exists(chat_ok),
        exists(library_js_ok),
        exists(css_ok)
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

    if !(index_ok && library_ok && common_ok && chat_ok && library_js_ok && css_ok) {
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

/// 用默认浏览器打开界面。
fn open_browser(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(url)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
}
