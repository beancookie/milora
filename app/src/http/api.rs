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
use crate::import;
use crate::index;
use crate::rag::chat::{self, ChatRequest};
use crate::state::{Shared, Snapshot};

pub async fn get_state(State(shared): State<Shared>) -> Json<Snapshot> {
    Json(shared.snapshot())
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
    if crate::net::xerj::facts(&shared.cfg.xerj_base()).await.is_err() {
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

pub async fn get_corpus(State(shared): State<Shared>) -> Json<Value> {
    let files = import::list_files(&shared.cfg.kb_dir);
    Json(json!({ "ok": true, "files": files }))
}

pub async fn get_corpus_scan(State(shared): State<Shared>) -> Json<Value> {
    let scan = import::scan(&shared.cfg.kb_dir);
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
                inner.corpus_files = control::count_files(&shared.cfg.kb_dir);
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
    let Some(rel) = import::sanitize_rel(&query.path) else {
        return (StatusCode::BAD_REQUEST, "Bad path").into_response();
    };
    let target = shared.cfg.kb_dir.join(&rel);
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
    let target = shared.cfg.root.join(&request.path);
    let target = if target.is_file() {
        target
    } else {
        shared.cfg.kb_dir.clone()
    };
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

pub async fn get_chat(
    State(shared): State<Shared>,
    AxumPath(id): AxumPath<String>,
) -> Json<Value> {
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

