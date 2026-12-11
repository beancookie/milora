//! 模型切换与下载编排，以及打开来源文件等动作。

use std::path::Path;

use crate::i18n::tr;
use crate::models::{self, ModelDef};
use crate::net::llm;
use crate::process;
use crate::state::{Notice, Shared};

/// 选择模型：已安装则切换，未安装则先下载，下载完成后再切换。
pub fn select_model(state: Shared, id: String) -> Result<String, String> {
    let lang = state.inner().lang;
    {
        let mut inner = state.inner();
        if inner.switching.is_some() {
            return Ok("switching".into());
        }
        if inner.current.as_deref() == Some(id.as_str()) && inner.llama_ok {
            // 用户主动重新选中当前模型时，取消可能存在的下载后自动切换。
            inner.pending_switch = None;
            return Ok("current".into());
        }
    }

    let Some(model) = state.registry.find(&id).cloned() else {
        return Err(tr(
            lang,
            format!("未知模型：{id}"),
            format!("Unknown model: {id}"),
        ));
    };

    if !model.installed(&state.cfg.models_dir) {
        {
            let inner = state.inner();
            if inner.downloads.contains_key(&id) {
                return Ok("downloading".into());
            }
            if !inner.downloads.is_empty() {
                return Ok("busy".into());
            }
        }
        start_download(state, model);
        return Ok("downloading".into());
    }

    {
        let mut inner = state.inner();
        // 切换到已安装模型时，不再让残留的下载任务稍后抢走模型。
        inner.pending_switch = None;
        if inner.adopted_llama {
            inner.notice = Some(Notice::new(
                "当前 llama-server 是外部启动的，无法切换模型；关闭它后重启客户端即可",
                "The running llama-server was started externally, so model switching is disabled. Close it and restart the app.",
                true,
            ));
            return Ok("adopted".into());
        }
    }

    start_switch(state, id);
    Ok("switching".into())
}

fn start_download(state: Shared, model: ModelDef) {
    spawn_download(state, model, None);
}

/// 首次启动（默认模型还没下载）时自动开始下载，避免安装后一直停在“模型启动中”。
///
/// 只自动尝试一次，结果写进设置表；失败后用户仍可在模型菜单里手动重试。
pub fn auto_download(state: Shared) {
    if state.inner().adopted_llama {
        return;
    }
    let id = state.registry.default_id();
    let Some(model) = state.registry.find(&id).cloned() else {
        return;
    };
    if model.installed(&state.cfg.models_dir) {
        return;
    }
    if state.store.setting("firstrun.model_download").is_some() {
        return;
    }
    state.store.set_setting("firstrun.model_download", "1");
    let notice = Notice::new(
        format!(
            "首次启动：正在下载默认模型 {}（约 774 MB），完成后会自动加载",
            model.name
        ),
        format!(
            "First run: downloading the default model {} (about 774 MB); it will load automatically when done",
            model.name
        ),
        false,
    );
    spawn_download(state, model, Some(notice));
}

fn spawn_download(state: Shared, model: ModelDef, notice: Option<Notice>) {
    tokio::spawn(async move {
        {
            let mut inner = state.inner();
            if inner.downloads.contains_key(&model.id) {
                return;
            }
            inner.downloads.insert(model.id.clone(), 0.0);
            inner.pending_switch = Some(model.id.clone());
            inner.notice = notice;
        }

        let client = reqwest::Client::new();
        let id = model.id.clone();
        let progress_state = state.clone();
        let progress_id = id.clone();
        let result = models::download(&client, &model, &state.cfg.models_dir, move |progress| {
            let state = progress_state.clone();
            let id = progress_id.clone();
            async move {
                let mut inner = state.inner();
                inner.downloads.insert(id, progress.percent);
            }
        })
        .await;

        let pending = {
            let mut inner = state.inner();
            inner.downloads.remove(&id);
            let pending = inner.pending_switch.as_deref() == Some(id.as_str());
            if pending {
                inner.pending_switch = None;
            }
            pending
        };

        match result {
            Ok(_) => {
                if !pending {
                    return;
                }
                let adopted = {
                    let inner = state.inner();
                    inner.adopted_llama
                };
                if adopted {
                    let mut inner = state.inner();
                    inner.notice = Some(Notice::new(
                        format!("{id} 已下载；当前 llama-server 由外部启动，重启客户端后生效"),
                        format!(
                            "{id} downloaded; the running llama-server was started externally, restart the app for it to take effect"
                        ),
                        false,
                    ));
                } else {
                    switch_model(state, id).await;
                }
            }
            Err(error) => {
                let mut inner = state.inner();
                inner.notice = Some(Notice::new(
                    format!("下载失败：{error:#}"),
                    format!("Download failed: {error:#}"),
                    true,
                ));
            }
        }
    });
}

fn start_switch(state: Shared, id: String) {
    {
        let mut inner = state.inner();
        inner.switching = Some(id.clone());
        inner.notice = None;
    }
    tokio::spawn(switch_model(state, id));
}

async fn switch_model(state: Shared, id: String) {
    let old = {
        let mut inner = state.inner();
        inner.llama_ok = false;
        inner.llama_ctx = None;
        inner.llama.take()
    };
    if let Some(proc) = old {
        proc.stop();
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    let cfg = state.cfg.clone();
    let Some(model) = state.registry.find(&id).cloned() else {
        let mut inner = state.inner();
        inner.switching = None;
        inner.notice = Some(Notice::new(
            format!("模型不存在：{id}"),
            format!("Model not found: {id}"),
            true,
        ));
        return;
    };

    let child = match process::spawn_llama(&cfg, &model) {
        Ok(child) => process::Proc::new(child),
        Err(error) => {
            let mut inner = state.inner();
            inner.switching = None;
            inner.notice = Some(Notice::new(
                format!("切换失败：{error:#}"),
                format!("Switch failed: {error:#}"),
                true,
            ));
            return;
        }
    };

    for _ in 0..300 {
        if llm::healthy(&cfg.llm_base()).await {
            let mut inner = state.inner();
            inner.llama = Some(child);
            inner.switching = None;
            inner.current = Some(id.clone());
            inner.llama_ok = true;
            inner.notice = Some(Notice::new("模型已切换", "Model switched", false));
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(400)).await;
    }

    let mut inner = state.inner();
    inner.llama = Some(child);
    inner.switching = None;
    inner.notice = Some(Notice::new(
        "启动超时，查看 .tmp/llama-server.log",
        "Startup timed out, check .tmp/llama-server.log",
        true,
    ));
}

/// 用系统默认程序打开来源文件。
pub fn open_path(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(not(windows))]
    {
        let _ = std::process::Command::new("xdg-open").arg(path).spawn();
    }
}
