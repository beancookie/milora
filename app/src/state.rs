//! 共享应用状态：进程、模型、下载与索引进度。
//!
//! 所有 HTTP 处理器都通过 `Shared`（`Arc<AppState>`）访问这里；内部用一把
//! `std::sync::Mutex` 保护可变字段，锁内不做任何 `await`。

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::i18n::Lang;
use crate::models::Registry;
use crate::process::Proc;
use crate::store::Store;

/// 顶部提示条：同时保留中英文，快照时按当前语言挑选。
#[derive(Debug, Clone)]
pub struct Notice {
    zh: String,
    en: String,
    pub error: bool,
}

impl Notice {
    pub fn new(zh: impl Into<String>, en: impl Into<String>, error: bool) -> Self {
        Self {
            zh: zh.into(),
            en: en.into(),
            error,
        }
    }

    pub fn text(&self, lang: Lang) -> &str {
        match lang {
            Lang::Zh => &self.zh,
            Lang::En => &self.en,
        }
    }
}

/// 发给前端的提示条。
#[derive(Debug, Clone, Serialize)]
pub struct NoticeOut {
    pub text: String,
    pub error: bool,
}

/// 索引任务的最终状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IndexOutcome {
    #[default]
    Idle,
    Running,
    Ok,
    Failed,
    Cancelled,
}

impl IndexOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Running => "running",
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_code(code: &str) -> Self {
        match code {
            "ok" => Self::Ok,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            "running" => Self::Running,
            _ => Self::Idle,
        }
    }
}

/// 索引任务进度。
#[derive(Debug, Clone, Default, Serialize)]
pub struct IndexState {
    pub running: bool,
    pub percent: Option<f32>,
    pub phase: String,
    pub log: Vec<String>,
    /// 开始时间（Unix 毫秒）。
    pub started_at: Option<u64>,
    /// 结束时间（Unix 毫秒）。
    pub finished_at: Option<u64>,
    pub outcome: IndexOutcome,
    /// 本次写入的片段数。
    pub records: Option<u64>,
    /// 本次是否为「重新整理」；重建期间索引暂时不可用。
    pub rebuild: bool,
    /// 需要提示用户的问题（文件被截断、被跳过等）。
    pub warnings: Vec<String>,
    /// 最近一次成功索引时的语料指纹。
    pub fingerprint: Option<String>,
}

impl IndexState {
    /// 从数据库恢复上次索引结果。
    pub fn load(store: &Store) -> Self {
        let Some(record) = store.load_index() else {
            return Self::default();
        };
        let outcome = IndexOutcome::from_code(&record.outcome);
        Self {
            running: false,
            percent: (outcome == IndexOutcome::Ok).then_some(100.0),
            phase: record.phase,
            log: Vec::new(),
            started_at: None,
            finished_at: record.finished_at,
            outcome,
            records: record.records,
            rebuild: false,
            warnings: record.warnings,
            fingerprint: record.fingerprint,
        }
    }

    /// 持久化上次索引结果，重启后仍可显示。
    pub fn save(&self, store: &Store) {
        let record = crate::store::IndexRecord {
            finished_at: self.finished_at,
            outcome: self.outcome.as_str().to_string(),
            records: self.records,
            warnings: self.warnings.clone(),
            phase: self.phase.clone(),
            fingerprint: self.fingerprint.clone(),
        };
        let _ = store.save_index(&record);
    }
}

/// 可以立即生效的配置项；修改后下一次提问 / 下一次索引就能用上。
#[derive(Debug, Clone, Copy)]
pub struct Hot {
    pub top_k: usize,
    pub snippet_chars: usize,
    pub history_limit: usize,
    pub pdf_ocr: bool,
    pub pdf_ocr_dpi: f32,
    pub pdf_ocr_max_pages: usize,
}

impl Default for Hot {
    fn default() -> Self {
        Self {
            top_k: 3,
            snippet_chars: 800,
            history_limit: 6,
            pdf_ocr: true,
            pdf_ocr_dpi: 180.0,
            pdf_ocr_max_pages: 200,
        }
    }
}

impl Hot {
    pub fn from_config(cfg: &Config) -> Self {
        Self {
            top_k: cfg.top_k,
            snippet_chars: cfg.snippet_chars,
            history_limit: cfg.history_limit,
            pdf_ocr: cfg.pdf_ocr,
            pdf_ocr_dpi: cfg.pdf_ocr_dpi,
            pdf_ocr_max_pages: cfg.pdf_ocr_max_pages,
        }
    }
}

/// 受互斥锁保护的可变状态。
#[derive(Debug, Default)]
pub struct Inner {
    pub current: Option<String>,
    pub switching: Option<String>,
    pub adopted_xerj: bool,
    pub adopted_llama: bool,
    pub xerj: Option<Proc>,
    pub llama: Option<Proc>,
    pub notice: Option<Notice>,
    /// 正在下载的模型 → 完成百分比。
    pub downloads: HashMap<String, f32>,
    /// 下载完成后要切换到的模型。
    pub pending_switch: Option<String>,
    pub index: IndexState,
    /// 当前索引任务的取消信号。
    pub index_cancel: Option<Arc<tokio::sync::Notify>>,
    /// 转换阶段的取消标志（阻塞任务用，不能 await Notify）。
    pub index_cancel_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub corpus_files: usize,
    pub llama_ok: bool,
    pub llama_ctx: Option<u64>,
    pub xerj_loaded: bool,
    /// 索引进行中又有文件变化：结束后补跑一次增量索引。
    pub sync_pending: bool,
    /// 界面语言，由前端通过 `POST /api/lang` 同步。
    pub lang: Lang,
    /// 配置页里可以立即生效的参数。
    pub hot: Hot,
}

pub struct AppState {
    pub cfg: Config,
    pub registry: Registry,
    pub store: Arc<Store>,
    /// 请求主循环退出（HTTP `/api/shutdown` 或托盘菜单）。
    pub quit: Arc<tokio::sync::Notify>,
    inner: Mutex<Inner>,
    /// 文件系统监听器；新增/移除关联目录时重建。
    watcher: Mutex<Option<notify::RecommendedWatcher>>,
}

/// 跨处理器共享的句柄。
pub type Shared = Arc<AppState>;

/// 前端轮询用的状态快照。
#[derive(Serialize)]
pub struct Snapshot {
    pub xerj_loaded: bool,
    pub llama_ok: bool,
    pub llama_ctx: Option<u64>,
    pub current: Option<String>,
    pub current_label: String,
    pub switching: Option<String>,
    pub pending_switch: Option<String>,
    pub adopted_xerj: bool,
    pub adopted_llama: bool,
    pub notice: Option<NoticeOut>,
    pub models: Vec<ModelOut>,
    pub downloads: HashMap<String, f32>,
    pub corpus_files: usize,
    /// 至少存在一个 `kb-*` 索引目录，聊天才有内容可检索。
    pub index_ready: bool,
    pub index_prefix: String,
    pub kb_dir: String,
    pub xerj_port: u16,
    pub llm_port: u16,
    pub lang: &'static str,
    pub index: IndexState,
}

#[derive(Serialize)]
pub struct ModelOut {
    pub id: String,
    pub name: String,
    pub note: String,
    pub ctx: u32,
    pub installed: bool,
}

impl AppState {
    pub fn new(cfg: Config, registry: Registry, store: Store) -> Shared {
        let index = IndexState::load(&store);
        let mut inner = Inner::default();
        inner.index = index;
        inner.hot = Hot::from_config(&cfg);
        inner.lang = store
            .setting("ui.lang")
            .map(|code| Lang::from_code(&code))
            .unwrap_or_default();
        Arc::new(Self {
            cfg,
            registry,
            store: Arc::new(store),
            quit: Arc::new(tokio::sync::Notify::new()),
            inner: Mutex::new(inner),
            watcher: Mutex::new(None),
        })
    }

    /// 请求主循环尽快退出；会唤醒托盘/HTTP 触发的关闭流程。
    pub fn request_quit(&self) {
        self.quit.notify_one();
    }

    /// 取锁；被毒化时也能继续使用。
    pub fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 文件系统监听器句柄。
    pub fn watcher(&self) -> MutexGuard<'_, Option<notify::RecommendedWatcher>> {
        self.watcher
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 切换界面语言，返回规范化后的语言代码。
    pub fn set_lang(&self, code: &str) -> &'static str {
        let lang = Lang::from_code(code);
        self.inner().lang = lang;
        lang.code()
    }

    /// 读取当前立即生效的配置。
    pub fn hot(&self) -> Hot {
        self.inner().hot
    }

    /// 配置页保存后刷新立即生效的配置。
    pub fn set_hot(&self, hot: Hot) {
        self.inner().hot = hot;
    }

    pub fn snapshot(&self) -> Snapshot {
        let index_ready = crate::index::index_present(&self.cfg);
        let inner = self.inner();
        let lang = inner.lang;
        Snapshot {
            xerj_loaded: inner.xerj_loaded,
            llama_ok: inner.llama_ok,
            llama_ctx: inner.llama_ctx,
            current: inner.current.clone(),
            current_label: self.label(&inner),
            switching: inner.switching.clone(),
            pending_switch: inner.pending_switch.clone(),
            adopted_xerj: inner.adopted_xerj,
            adopted_llama: inner.adopted_llama,
            notice: inner.notice.as_ref().map(|notice| NoticeOut {
                text: notice.text(lang).to_string(),
                error: notice.error,
            }),
            models: self.rows(lang),
            downloads: inner.downloads.clone(),
            corpus_files: inner.corpus_files,
            index_ready,
            index_prefix: self.cfg.index_prefix.clone(),
            kb_dir: self.cfg.kb_dir.display().to_string(),
            xerj_port: self.cfg.xerj_port,
            llm_port: self.cfg.llm_port,
            lang: lang.code(),
            index: inner.index.clone(),
        }
    }

    fn rows(&self, lang: Lang) -> Vec<ModelOut> {
        self.registry
            .models
            .iter()
            .filter(|model| model.runnable)
            .map(|model| ModelOut {
                id: model.id.clone(),
                name: model.name.clone(),
                note: model.note_for(lang).unwrap_or_default(),
                ctx: model.ctx.unwrap_or(8192),
                installed: model.installed(&self.cfg.models_dir),
            })
            .collect()
    }

    fn label(&self, inner: &Inner) -> String {
        if let Some(switching) = &inner.switching {
            return crate::i18n::tr(
                inner.lang,
                format!("切换中：{switching}"),
                format!("Switching: {switching}"),
            );
        }
        if let Some(current) = &inner.current {
            if let Some(model) = self
                .registry
                .models
                .iter()
                .find(|model| &model.id == current)
            {
                return model.name.clone();
            }
            return current.clone();
        }
        if inner.llama_ok {
            crate::i18n::tr(inner.lang, "未知模型", "Unknown model")
        } else {
            crate::i18n::tr(inner.lang, "未连接", "Disconnected")
        }
    }

    /// 退出时结束自己启动的子进程。
    pub fn shutdown(&self) {
        let mut inner = self.inner();
        if let Some(proc) = inner.xerj.take() {
            proc.stop();
        }
        if let Some(proc) = inner.llama.take() {
            proc.stop();
        }
    }
}
