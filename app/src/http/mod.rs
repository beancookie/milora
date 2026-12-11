//! axum HTTP 服务：静态资源（rust-embed）与 API 路由。

pub mod api;

use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::DefaultBodyLimit;
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use rust_embed::RustEmbed;

use crate::import::MAX_IMPORT_BYTES;

use crate::models::Registry;
use crate::net::{llm, xerj};
use crate::process;
use crate::state::{Notice, Shared};

/// 构建时嵌入 `app/web/` 下的前端资源。
#[derive(RustEmbed)]
#[folder = "web"]
struct Assets;

pub fn has_asset(path: &str) -> bool {
    Assets::get(path).is_some()
}

pub fn router(state: Shared) -> Router {
    Router::new()
        .route("/api/state", get(api::get_state))
        .route("/api/chat", post(api::post_chat))
        .route("/api/chats", get(api::get_chats))
        .route(
            "/api/chats/{id}",
            get(api::get_chat).delete(api::delete_chat),
        )
        .route("/api/prefs", get(api::get_prefs).post(api::post_prefs))
        .route(
            "/api/settings",
            get(api::get_settings).post(api::post_settings),
        )
        .route("/api/settings/reset", post(api::post_settings_reset))
        .route("/api/settings/pick", post(api::post_settings_pick))
        .route("/api/restart", post(api::post_restart))
        .route("/api/models/select", post(api::post_select))
        .route("/api/index", post(api::post_index))
        .route("/api/notice/dismiss", post(api::post_dismiss))
        .route("/api/source/open", post(api::post_open))
        .route("/api/lang", post(api::post_lang))
        .route("/api/index/cancel", post(api::post_index_cancel))
        .route("/api/shutdown", post(api::post_shutdown))
        .route("/api/corpus", get(api::get_corpus))
        .route("/api/corpus/scan", get(api::get_corpus_scan))
        .route("/api/corpus/file", get(api::get_corpus_file))
        .route("/api/corpus/raw", get(api::get_corpus_raw))
        .route("/api/corpus/delete", post(api::post_corpus_delete))
        .route("/api/corpus/rename", post(api::post_corpus_rename))
        .route("/api/watch", get(api::get_watch).post(api::post_watch))
        .route("/api/watch/{id}", delete(api::delete_watch))
        .route("/api/watch/pick", post(api::post_watch_pick))
        .route("/api/watch/sync", post(api::post_watch_sync))
        .route("/library", get(library_page))
        .route("/settings", get(settings_page))
        .route(
            "/api/import/text",
            post(api::post_import_text).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)),
        )
        .route(
            "/api/import/file",
            post(api::post_import_file).layer(DefaultBodyLimit::max(MAX_IMPORT_BYTES)),
        )
        .fallback(static_handler)
        .with_state(state)
}

/// 启动外部进程：端口空闲则自己拉起，已占用则接管。
pub fn bootstrap(state: &Shared) {
    let cfg = state.cfg.clone();
    let mut notices: Vec<(String, String)> = Vec::new();

    let adopted_xerj = process::port_open(cfg.xerj_port);
    let xerj_proc = if adopted_xerj {
        None
    } else {
        match process::spawn_xerj(&cfg) {
            Ok(child) => Some(process::Proc::new(child)),
            Err(error) => {
                notices.push((format!("{error:#}"), format!("{error:#}")));
                None
            }
        }
    };

    let adopted_llama = process::port_open(cfg.llm_port);
    let llama_proc = if adopted_llama {
        None
    } else {
        match Registry::load(&cfg.registry_path) {
            Ok(registry) => {
                let id = registry.default_id();
                match registry.find(&id).cloned() {
                    // 模型还没下载时不要尝试启动；首次启动会自动下载。
                    Some(model) if !model.installed(&cfg.models_dir) => None,
                    Some(model) => match process::spawn_llama(&cfg, &model) {
                        Ok(child) => Some(process::Proc::new(child)),
                        Err(error) => {
                            notices.push((format!("{error:#}"), format!("{error:#}")));
                            None
                        }
                    },
                    None => {
                        notices.push((
                            "模型注册表里没有可用模型".into(),
                            "No usable model in the registry".into(),
                        ));
                        None
                    }
                }
            }
            Err(error) => {
                notices.push((format!("{error:#}"), format!("{error:#}")));
                None
            }
        }
    };

    let mut inner = state.inner();
    inner.adopted_xerj = adopted_xerj;
    inner.adopted_llama = adopted_llama;
    inner.xerj = xerj_proc;
    inner.llama = llama_proc;
    inner.corpus_files = crate::corpus::count_files(&cfg, &state.store);
    if let Some((zh, en)) = notices.into_iter().next() {
        inner.notice = Some(Notice::new(zh, en, true));
    }
}

/// 每 3 秒探测一次 xerj / llama-server 的可用状态。
pub fn spawn_health(state: Shared) {
    tokio::spawn(async move {
        let started = Instant::now();
        let mut warned_xerj = false;
        let mut warned_llama = false;
        loop {
            let cfg = state.cfg.clone();
            let xerj_loaded = xerj::facts(&cfg.xerj_base())
                .await
                .map(|facts| facts.is_loaded())
                .unwrap_or(false);
            let llama_ok = llm::healthy(&cfg.llm_base()).await;
            let info = if llama_ok {
                llm::info(&cfg.llm_base()).await.ok()
            } else {
                None
            };

            {
                let mut inner = state.inner();
                inner.xerj_loaded = xerj_loaded;
                inner.llama_ok = llama_ok;
                // 切换模型期间旧进程可能还没完全退出，不要让健康检查把 current 改回去。
                if inner.switching.is_none() {
                    if let Some(info) = info {
                        inner.llama_ctx = info.n_ctx;
                        if !info.model.is_empty() {
                            inner.current = Some(info.model);
                        }
                    }
                }

                let mut warning: Option<(&'static str, &'static str)> = None;
                if !warned_xerj && started.elapsed() > Duration::from_secs(60) {
                    warned_xerj = true;
                    if !xerj_loaded {
                        warning = Some((
                            "检索服务启动超时，请查看 .tmp/xerj.log 或重启应用",
                            "The search service did not start in time. Check .tmp/xerj.log or restart the app.",
                        ));
                    }
                }
                if !warned_llama && started.elapsed() > Duration::from_secs(150) {
                    warned_llama = true;
                    if !llama_ok && inner.switching.is_none() {
                        warning = Some((
                            "本地模型启动超时，请查看 .tmp/llama-server.log 或重启应用",
                            "The local model did not start in time. Check .tmp/llama-server.log or restart the app.",
                        ));
                    }
                }
                if let Some((zh, en)) = warning {
                    if inner.notice.is_none() {
                        inner.notice = Some(Notice::new(zh, en, true));
                    }
                }
            }

            // 监听器在 xerj 就绪前记下了待同步：现在补跑一次增量索引。
            if xerj_loaded {
                let pending = {
                    let mut inner = state.inner();
                    if inner.sync_pending && !inner.index.running {
                        inner.sync_pending = false;
                        true
                    } else {
                        false
                    }
                };
                if pending {
                    crate::index::request_sync(state.clone());
                }
            }

            tokio::time::sleep(Duration::from_secs(3)).await;
        }
    });
}

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    served(path).unwrap_or_else(|| served("index.html").unwrap_or_else(not_found))
}

async fn library_page() -> Response {
    served("library.html").unwrap_or_else(not_found)
}

async fn settings_page() -> Response {
    served("settings.html").unwrap_or_else(not_found)
}

fn served(path: &str) -> Option<Response> {
    let file = Assets::get(path)?;
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    let mut response = Response::new(Body::from(file.data.into_owned()));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, mime.as_ref().parse().ok()?);
    Some(response)
}

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not Found").into_response()
}
