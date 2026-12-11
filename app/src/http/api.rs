//! JSON / SSE API 处理器。

use std::convert::Infallible;

use axum::Json;
use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{StatusCode, header};
use axum::response::sse::{KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures::stream;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::control;
use crate::i18n::tr;
use crate::import;
use crate::index;
use crate::rag::chat::{self, ChatRequest};
use crate::state::{Shared, Snapshot};

pub async fn get_state(State(shared): State<Shared>) -> Json<Snapshot> {
    Json(shared.snapshot())
}

/* ---------- 配置页 ---------- */

pub async fn get_settings(State(shared): State<Shared>) -> Json<Value> {
    Json(crate::settings::view(&shared))
}

pub async fn post_settings(
    State(shared): State<Shared>,
    Json(request): Json<crate::settings::SaveRequest>,
) -> Response {
    match crate::settings::save(&shared, &request.values) {
        Ok(value) => Json(value).into_response(),
        Err(error) => settings_error(error),
    }
}

pub async fn post_settings_reset(
    State(shared): State<Shared>,
    Json(request): Json<crate::settings::ResetRequest>,
) -> Response {
    match crate::settings::reset(&shared, request.keys.as_deref()) {
        Ok(value) => Json(value).into_response(),
        Err(error) => settings_error(error),
    }
}

fn settings_error(error: crate::settings::ConfigError) -> Response {
    let message = error.errors.values().next().cloned().unwrap_or_default();
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "ok": false, "error": message, "errors": error.errors })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct PickRequest {
    pub field: String,
}

/// 按字段类型弹出目录 / 可执行文件 / 动态库选择框。
pub async fn post_settings_pick(Json(request): Json<PickRequest>) -> Json<Value> {
    let field = crate::settings::FIELDS
        .iter()
        .find(|field| field.key == request.field);
    let pick = field.and_then(|field| field.pick).unwrap_or("file");
    let picked = tokio::task::spawn_blocking(move || {
        let dialog = rfd::FileDialog::new();
        match pick {
            "dir" => dialog.pick_folder(),
            "exe" => dialog.add_filter("Executable", &["exe"]).pick_file(),
            "dll" => dialog.add_filter("Dynamic library", &["dll"]).pick_file(),
            "json" => dialog.add_filter("JSON", &["json"]).pick_file(),
            _ => dialog.pick_file(),
        }
    })
    .await
    .ok()
    .flatten();
    match picked {
        Some(path) => Json(json!({ "ok": true, "path": path.display().to_string() })),
        None => Json(json!({ "ok": true, "cancelled": true })),
    }
}

/// 重启应用：先拉起带 `--restart` 的新进程，再让旧进程退出。
pub async fn post_restart(State(shared): State<Shared>) -> Response {
    let effective = crate::config::load_with_overrides(
        shared.cfg.root.clone(),
        &shared.store.settings_with_prefix("config."),
    );
    let url = format!("http://127.0.0.1:{}", effective.web_port);
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": format!("找不到程序路径：{error}") })),
            )
                .into_response();
        }
    };

    let mut command = std::process::Command::new(exe);
    command.arg("--restart").current_dir(&shared.cfg.root);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    if let Err(error) = command.spawn() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": format!("启动新进程失败：{error}") })),
        )
            .into_response();
    }

    crate::logging::log(&shared.cfg.root, "INFO", "网页请求重启");
    let shared = shared.clone();
    tokio::spawn(async move {
        // 先让当前响应写回浏览器，再退出。
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        shared.request_quit();
    });
    Json(json!({ "ok": true, "url": url })).into_response()
}

pub async fn post_chat(State(shared): State<Shared>, Json(request): Json<ChatRequest>) -> Response {
    let (tx, rx) = tokio::sync::mpsc::channel::<chat::Event>(64);
    tokio::spawn(chat::run(shared, request, tx));
    let stream = stream::unfold(rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|event| (Ok::<_, Infallible>(event.into_sse()), rx))
    });
    Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[derive(Deserialize)]
pub struct SelectRequest {
    pub id: String,
}

pub async fn post_select(
    State(shared): State<Shared>,
    Json(request): Json<SelectRequest>,
) -> Json<Value> {
    match control::select_model(shared, request.id) {
        Ok(status) => Json(json!({ "ok": true, "status": status })),
        Err(error) => Json(json!({ "ok": false, "error": error })),
    }
}

#[derive(Deserialize, Default)]
pub struct IndexRequest {
    #[serde(default)]
    pub rebuild: bool,
}

pub async fn post_index(
    State(shared): State<Shared>,
    body: Option<Json<IndexRequest>>,
) -> Json<Value> {
    let rebuild = body.map(|Json(body)| body.rebuild).unwrap_or(false);
    // xerj 还没响应时，autoindex 必然失败；直接告诉前端稍后重试。
    if crate::net::xerj::facts(&shared.cfg.xerj_base())
        .await
        .is_err()
    {
        return Json(json!({
            "ok": true,
            "started": false,
            "reason": "xerj-not-ready",
        }));
    }
    let started = index::start(shared, rebuild);
    Json(json!({
        "ok": true,
        "started": started,
        "reason": if started { "" } else { "already-running" },
    }))
}

pub async fn post_index_cancel(State(shared): State<Shared>) -> Json<Value> {
    let cancelled = index::cancel(&shared);
    Json(json!({ "ok": true, "cancelled": cancelled }))
}

/// 退出应用：停止 xerj / llama-server，并移除托盘图标。
pub async fn post_shutdown(State(shared): State<Shared>) -> Json<Value> {
    crate::logging::log(&shared.cfg.root, "INFO", "网页请求退出");
    shared.request_quit();
    Json(json!({ "ok": true }))
}

pub async fn get_corpus(State(shared): State<Shared>) -> Json<Value> {
    let files = crate::corpus::list_files(&shared.cfg, &shared.store);
    Json(json!({ "ok": true, "files": files }))
}

pub async fn get_corpus_scan(State(shared): State<Shared>) -> Json<Value> {
    let scan = crate::corpus::scan(&shared.cfg, &shared.store);
    Json(json!({ "ok": true, "scan": scan }))
}

#[derive(Deserialize)]
pub struct PathRequest {
    pub path: String,
}

#[derive(Deserialize)]
pub struct RenameRequest {
    pub path: String,
    pub name: String,
}

pub async fn post_corpus_delete(
    State(shared): State<Shared>,
    Json(request): Json<PathRequest>,
) -> Json<Value> {
    let lang = shared.inner().lang;
    let trash = shared.cfg.data_dir.join("trash");
    match import::delete_file(&shared.cfg.kb_dir, &trash, &request.path) {
        Ok(deleted) => {
            {
                let mut inner = shared.inner();
                inner.corpus_files = crate::corpus::count_files(&shared.cfg, &shared.store);
            }
            Json(json!({
                "ok": true,
                "path": deleted.path,
                "trashed": deleted.trashed,
            }))
        }
        Err(error) => Json(json!({ "ok": false, "error": error.message(lang) })),
    }
}

pub async fn post_corpus_rename(
    State(shared): State<Shared>,
    Json(request): Json<RenameRequest>,
) -> Json<Value> {
    let lang = shared.inner().lang;
    match import::rename_file(&shared.cfg.kb_dir, &request.path, &request.name) {
        Ok(saved) => Json(json!({ "ok": true, "path": saved.rel })),
        Err(error) => Json(json!({ "ok": false, "error": error.message(lang) })),
    }
}

#[derive(Deserialize)]
pub struct FileQuery {
    pub path: String,
}

pub async fn get_corpus_file(
    State(shared): State<Shared>,
    Query(query): Query<FileQuery>,
) -> Json<Value> {
    let lang = shared.inner().lang;
    match import::preview_file(&shared.cfg, &shared.store, &query.path) {
        Ok(preview) => Json(json!({ "ok": true, "file": preview })),
        Err(error) => Json(json!({ "ok": false, "error": error.message(lang) })),
    }
}

/// 原文件字节流：只放行 PDF 与图片，供 `<iframe>` / `<img>` 直接加载。
pub async fn get_corpus_raw(
    State(shared): State<Shared>,
    Query(query): Query<FileQuery>,
) -> Response {
    let Some((_, target)) = crate::corpus::resolve(&shared.cfg, &shared.store, &query.path) else {
        return (StatusCode::BAD_REQUEST, "Bad path").into_response();
    };
    if !target.is_file() {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    }
    let ext = target
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "tif" | "tiff" => "image/tiff",
        _ => return (StatusCode::UNSUPPORTED_MEDIA_TYPE, "Unsupported").into_response(),
    };
    let Ok(bytes) = tokio::fs::read(&target).await else {
        return (StatusCode::NOT_FOUND, "Not found").into_response();
    };
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, mime.parse().unwrap());
    headers.insert(header::CONTENT_DISPOSITION, "inline".parse().unwrap());
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    headers.insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

pub async fn post_dismiss(State(shared): State<Shared>) -> Json<Value> {
    {
        let mut inner = shared.inner();
        inner.notice = None;
    }
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
pub struct OpenRequest {
    pub path: String,
}

#[derive(Deserialize)]
pub struct LangRequest {
    pub lang: String,
}

pub async fn post_lang(
    State(shared): State<Shared>,
    Json(request): Json<LangRequest>,
) -> Json<Value> {
    let code = shared.set_lang(&request.lang);
    shared.store.set_setting("ui.lang", code);
    Json(json!({ "ok": true, "lang": code }))
}

pub async fn post_open(
    State(shared): State<Shared>,
    Json(request): Json<OpenRequest>,
) -> Json<Value> {
    let target = crate::corpus::resolve(&shared.cfg, &shared.store, &request.path)
        .map(|(_, path)| path)
        .filter(|path| path.is_file())
        .unwrap_or_else(|| shared.cfg.kb_dir.clone());
    control::open_path(&target);
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
pub struct TextImport {
    pub name: String,
    pub content: String,
}

pub async fn post_import_text(
    State(shared): State<Shared>,
    Json(request): Json<TextImport>,
) -> Json<Value> {
    let lang = shared.inner().lang;
    match import::save_text(&shared.cfg.kb_dir, &request.name, &request.content) {
        Ok(saved) => Json(json!({
            "ok": true,
            "path": saved.rel,
            "renamed": saved.renamed,
        })),
        Err(error) => Json(json!({ "ok": false, "error": error.message(lang) })),
    }
}

#[derive(Deserialize)]
pub struct ImportQuery {
    pub path: String,
}

pub async fn post_import_file(
    State(shared): State<Shared>,
    Query(query): Query<ImportQuery>,
    bytes: Bytes,
) -> Json<Value> {
    let lang = shared.inner().lang;
    match import::save_file(&shared.cfg.kb_dir, &query.path, &bytes) {
        Ok(saved) => Json(json!({
            "ok": true,
            "path": saved.rel,
            "renamed": saved.renamed,
        })),
        Err(error) => Json(json!({ "ok": false, "error": error.message(lang) })),
    }
}

#[derive(Deserialize, Default)]
pub struct PrefsRequest {
    pub theme: Option<String>,
    pub lang: Option<String>,
    pub collapsed: Option<Vec<String>>,
}

/// 读取服务端保存的界面偏好；前端启动后以这里为准。
pub async fn get_prefs(State(shared): State<Shared>) -> Json<Value> {
    let prefs = shared.store.prefs();
    Json(json!({
        "ok": true,
        "theme": prefs.theme,
        "lang": prefs.lang,
        "collapsed": prefs.collapsed,
    }))
}

pub async fn post_prefs(
    State(shared): State<Shared>,
    Json(request): Json<PrefsRequest>,
) -> Json<Value> {
    if let Some(theme) = request.theme {
        let theme = theme.trim();
        let valid = !theme.is_empty()
            && theme.len() <= 40
            && theme
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
        if valid {
            shared.store.set_setting("ui.theme", theme);
        }
    }
    if let Some(lang) = request.lang {
        let code = shared.set_lang(&lang);
        shared.store.set_setting("ui.lang", code);
    }
    if let Some(collapsed) = request.collapsed {
        let capped: Vec<String> = collapsed.into_iter().take(1000).collect();
        if let Ok(text) = serde_json::to_string(&capped) {
            shared.store.set_setting("ui.collapsed", &text);
        }
    }
    Json(json!({ "ok": true }))
}

/// 会话列表，按最近更新排序。
pub async fn get_chats(State(shared): State<Shared>) -> Json<Value> {
    Json(json!({ "ok": true, "chats": shared.store.list_chats() }))
}

pub async fn get_chat(State(shared): State<Shared>, AxumPath(id): AxumPath<String>) -> Json<Value> {
    match shared.store.load_chat(&id) {
        Some(chat) => Json(json!({ "ok": true, "chat": chat })),
        None => Json(json!({ "ok": false, "error": "not found" })),
    }
}

pub async fn delete_chat(
    State(shared): State<Shared>,
    AxumPath(id): AxumPath<String>,
) -> Json<Value> {
    shared.store.delete_chat(&id);
    Json(json!({ "ok": true }))
}

/* ---------- 关联目录 ---------- */

#[derive(Deserialize)]
pub struct WatchRequest {
    pub path: String,
}

fn watch_payload(shared: &Shared) -> Value {
    let (running, finished_at) = {
        let inner = shared.inner();
        (inner.index.running, inner.index.finished_at)
    };
    let dirs: Vec<Value> = shared
        .store
        .watch_dirs()
        .into_iter()
        .map(|dir| {
            let path = std::path::PathBuf::from(&dir.path);
            let available = path.is_dir();
            let files = if available {
                crate::corpus::list_from(&[crate::corpus::Root { id: dir.id, path }]).len()
            } else {
                0
            };
            let status = if !available {
                "unavailable"
            } else if running {
                "syncing"
            } else {
                "ok"
            };
            json!({
                "id": dir.id,
                "path": dir.path,
                "label": dir.label,
                "enabled": dir.enabled,
                "available": available,
                "files": files,
                "status": status,
                "last_sync": finished_at,
            })
        })
        .collect();
    json!({ "ok": true, "dirs": dirs })
}

pub async fn get_watch(State(shared): State<Shared>) -> Json<Value> {
    Json(watch_payload(&shared))
}

fn add_watch(shared: &Shared, raw: &str) -> Value {
    let lang = shared.inner().lang;
    let raw = raw.trim();
    if raw.is_empty() {
        return json!({ "ok": false, "error": tr(lang, "请选择目录", "Choose a folder") });
    }
    let path = crate::corpus::normalize_dir(std::path::Path::new(raw));
    if !path.is_dir() {
        return json!({
            "ok": false,
            "error": tr(lang, "目录不存在或不可访问", "The folder does not exist or is not accessible"),
        });
    }
    if crate::corpus::overlaps(&path, &shared.cfg.kb_dir) {
        return json!({
            "ok": false,
            "error": tr(lang, "该目录与本地知识库重叠，请选择其他目录", "This folder overlaps the local knowledge base; choose another one"),
        });
    }
    for dir in shared.store.watch_dirs() {
        if crate::corpus::overlaps(&path, std::path::Path::new(&dir.path)) {
            return json!({
                "ok": false,
                "error": tr(lang, "该目录已关联，或与已关联目录重叠", "This folder is already linked, or overlaps a linked folder"),
            });
        }
    }
    let text = path.display().to_string();
    let label = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(|name| name.to_string())
        .unwrap_or_else(|| text.clone());
    match shared.store.add_watch_dir(&text, &label) {
        Ok(dir) => {
            crate::watch::restart(shared);
            crate::index::request_sync(shared.clone());
            json!({ "ok": true, "dir": dir })
        }
        Err(error) => json!({ "ok": false, "error": error.to_string() }),
    }
}

pub async fn post_watch(
    State(shared): State<Shared>,
    Json(request): Json<WatchRequest>,
) -> Json<Value> {
    Json(add_watch(&shared, &request.path))
}

/// 弹出系统文件夹选择器；取消时返回 `cancelled`。
pub async fn post_watch_pick(State(shared): State<Shared>) -> Json<Value> {
    let picked = tokio::task::spawn_blocking(|| rfd::FileDialog::new().pick_folder())
        .await
        .ok()
        .flatten();
    match picked {
        Some(path) => Json(add_watch(&shared, &path.display().to_string())),
        None => Json(json!({ "ok": true, "cancelled": true })),
    }
}

pub async fn delete_watch(
    State(shared): State<Shared>,
    AxumPath(id): AxumPath<i64>,
) -> Json<Value> {
    let removed = shared.store.remove_watch_dir(id);
    if removed {
        crate::convert::remove_linked_derived(&shared.cfg, id);
        {
            let mut inner = shared.inner();
            inner.corpus_files = crate::corpus::count_files(&shared.cfg, &shared.store);
        }
        crate::watch::restart(&shared);
        crate::index::request_sync(shared.clone());
    }
    Json(json!({ "ok": true, "removed": removed }))
}

pub async fn post_watch_sync(State(shared): State<Shared>) -> Json<Value> {
    crate::index::request_sync(shared.clone());
    Json(json!({ "ok": true }))
}
