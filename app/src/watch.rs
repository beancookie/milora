//! 文件系统监听：本地 `kb\` 与关联目录发生变化后自动增量同步。
//!
//! 使用 `notify` 的推荐实现（Windows 下是 `ReadDirectoryChangesW`）。事件先经过
//! 防抖，索引进行中产生的新变化会合并成一次补跑。

use std::path::Path;
use std::time::Duration;

use notify::{Event, EventKind, RecursiveMode, Watcher};

use crate::corpus;
use crate::state::Shared;

/// 首次事件后等待写入稳定，再触发索引。
const DEBOUNCE: Duration = Duration::from_millis(1500);

/// 启动监听；启动时和添加/移除关联目录后调用（会替换旧监听）。
pub fn restart(state: &Shared) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
    let mut watcher = match notify::recommended_watcher(move |event| {
        if let Ok(event) = event {
            if relevant(&event) {
                let _ = tx.send(());
            }
        }
    }) {
        Ok(watcher) => watcher,
        Err(error) => {
            crate::logging::log(
                &state.cfg.root,
                "WARN",
                &format!("无法启动文件监听：{error}"),
            );
            return;
        }
    };

    let mut watched = 0usize;
    for root in corpus::roots(&state.cfg, &state.store) {
        if !root.path.is_dir() {
            continue;
        }
        if watcher.watch(&root.path, RecursiveMode::Recursive).is_ok() {
            watched += 1;
        }
    }
    // 先放下旧监听器，再保存新的，避免短暂空窗。
    *state.watcher() = Some(watcher);
    if watched == 0 {
        return;
    }

    let state = state.clone();
    tokio::spawn(async move {
        while rx.recv().await.is_some() {
            // 防抖：等待写入稳定，并合并这段时间的重复事件。
            tokio::time::sleep(DEBOUNCE).await;
            while rx.try_recv().is_ok() {}
            crate::index::request_sync(state.clone());
        }
    });
}

/// 只关心创建、修改、删除、重命名，且路径不在忽略范围内。
fn relevant(event: &Event) -> bool {
    if !matches!(
        event.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_) | EventKind::Any
    ) {
        return false;
    }
    if event.paths.is_empty() {
        return true;
    }
    event.paths.iter().any(|path| !ignored(path))
}

fn ignored(path: &Path) -> bool {
    let in_ignored_dir = path.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        if name.len() > 1 && name.starts_with('.') {
            return true;
        }
        matches!(
            name.to_ascii_lowercase().as_str(),
            "node_modules" | "target" | "dist" | "build" | "vendor" | "__pycache__"
        )
    });
    if in_ignored_dir {
        return true;
    }
    path.file_name()
        .map(|name| {
            let name = name.to_string_lossy();
            let lower = name.to_ascii_lowercase();
            name.starts_with("~$")
                || lower.starts_with("milora.db")
                || name.ends_with(".tmp")
                || name.ends_with(".temp")
                || name.ends_with(".swp")
                || name.ends_with('~')
        })
        .unwrap_or(false)
}
