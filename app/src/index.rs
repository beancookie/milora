//! 语料索引：调用 `xerj autoindex`，把 stderr 的进度实时写入共享状态。

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::Notify;

use crate::config::Config;
use crate::i18n::{Lang, tr};
use crate::state::{IndexOutcome, IndexState, Notice, Shared};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn current_lang(state: &Shared) -> Lang {
    state.inner().lang
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 启动索引任务；已有任务在跑时返回 `false`。
pub fn start(state: Shared, rebuild: bool) -> bool {
    let cancel = Arc::new(Notify::new());
    let flag = Arc::new(AtomicBool::new(false));
    {
        let lang = state.inner().lang;
        let mut inner = state.inner();
        if inner.index.running {
            return false;
        }
        inner.index = IndexState {
            running: true,
            percent: Some(0.0),
            phase: tr(lang, "准备中", "Preparing"),
            started_at: Some(now_ms()),
            outcome: IndexOutcome::Running,
            rebuild,
            ..IndexState::default()
        };
        inner.index_cancel = Some(cancel.clone());
        inner.index_cancel_flag = Some(flag.clone());
    }
    tokio::spawn(run(state, rebuild, cancel, flag));
    true
}

/// 语料变化后请求一次增量索引；索引进行中时合并为一次补跑。
pub fn request_sync(state: Shared) {
    // xerj 尚未就绪时先记下，等健康检查确认服务可用后再补跑。
    if !state.inner().xerj_loaded {
        state.inner().sync_pending = true;
        return;
    }
    if start(state.clone(), false) {
        return;
    }
    state.inner().sync_pending = true;
}

/// 启动后在后台检查语料指纹；和上次成功索引不一致就自动增量索引。
///
/// 只做增量，不自动重建；语料为空时直接跳过。
pub fn auto_start(state: Shared) {
    tokio::spawn(async move {
        // 端口已监听不代表 xerj 能处理请求，等 `_facts` 真正可访问再开始。
        let mut ready = false;
        for _ in 0..120 {
            if crate::net::xerj::facts(&state.cfg.xerj_base())
                .await
                .is_ok()
            {
                ready = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if !ready {
            let mut inner = state.inner();
            if inner.notice.is_none() {
                inner.notice = Some(Notice::new(
                    "检索服务启动超时，请查看 .tmp/xerj.log 或重启应用",
                    "The search service did not start in time. Check .tmp/xerj.log or restart the app.",
                    true,
                ));
            }
            return;
        }
        if crate::corpus::list_files(&state.cfg, &state.store).is_empty() {
            return;
        }
        // 是否变化交给 `run` 里的清单 diff；这里只处理首次升级和派生目录丢失。
        let rebuild = !crate::convert::is_ready(&state.store) || !state.cfg.index_dir.is_dir();
        start(state, rebuild);
    });
}

/// 索引产物是否存在（至少一个 `kb-*` 目录）。
pub(crate) fn index_present(cfg: &Config) -> bool {
    let prefix = format!("{}-", cfg.index_prefix);
    std::fs::read_dir(&cfg.data_dir)
        .map(|entries| {
            entries
                .flatten()
                .any(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        })
        .unwrap_or(false)
}

/// 请求取消当前索引任务；返回是否真的发出了取消。
pub fn cancel(state: &Shared) -> bool {
    let inner = state.inner();
    if !inner.index.running {
        return false;
    }
    match &inner.index_cancel {
        Some(cancel) => {
            // 转换阶段靠标志位中断，xerj 阶段靠 Notify，两者都发。
            if let Some(flag) = &inner.index_cancel_flag {
                flag.store(true, Ordering::SeqCst);
            }
            cancel.notify_one();
            true
        }
        None => false,
    }
}

async fn run(state: Shared, rebuild: bool, cancel: Arc<Notify>, cancel_flag: Arc<AtomicBool>) {
    let mut cfg = state.cfg.clone();
    let hot = state.hot();
    cfg.pdf_ocr = hot.pdf_ocr;
    cfg.pdf_ocr_dpi = hot.pdf_ocr_dpi;
    cfg.pdf_ocr_max_pages = hot.pdf_ocr_max_pages;
    let lang = current_lang(&state);

    if !cfg.kb_dir.is_dir()
        && crate::corpus::roots(&cfg, &state.store)
            .iter()
            .all(|root| !root.path.is_dir())
    {
        push_line(
            &state,
            &tr(
                lang,
                format!("找不到知识库目录：{}", cfg.kb_dir.display()),
                format!("Knowledge base folder not found: {}", cfg.kb_dir.display()),
            ),
        );
        finish(
            &state,
            IndexOutcome::Failed,
            tr(lang, "找不到知识库目录", "Knowledge base folder not found"),
            None,
        );
        return;
    }

    if rebuild {
        let state_dir = cfg.data_dir.join("autoindex");
        if state_dir.exists() {
            push_line(&state, &tr(lang, "正在清理旧数据…", "Cleaning old data…"));
            if let Err(error) = std::fs::remove_dir_all(&state_dir) {
                push_line(
                    &state,
                    &tr(
                        lang,
                        format!("清理旧数据失败（继续尝试重新整理）：{error}"),
                        format!("Failed to clean old data (continuing with reorganize): {error}"),
                    ),
                );
            }
        }
        // 派生 Markdown 也一起清空，强制按当前原始文档重新转换。
        crate::convert::reset(&cfg, &state.store);
        push_line(
            &state,
            &tr(lang, "正在清空旧内容…", "Clearing old content…"),
        );
        match remove(&cfg).await {
            Ok(text) => {
                for line in text.lines().filter(|line| !line.trim().is_empty()) {
                    push_line(&state, line);
                }
            }
            Err(error) => {
                finish(
                    &state,
                    IndexOutcome::Failed,
                    tr(
                        lang,
                        format!("清空旧内容失败：{error:#}"),
                        format!("Failed to clear old content: {error:#}"),
                    ),
                    None,
                );
                return;
            }
        }
    }

    // 先把 `kb\` 的文档转换成派生 Markdown，xerj 只索引派生目录。
    push_line(&state, &tr(lang, "正在转换文档…", "Converting documents…"));
    let sync_cfg = cfg.clone();
    let store = state.store.clone();
    let sync_cancel = cancel_flag.clone();
    let progress_state = state.clone();
    let progress = move |name: &str, done: usize, total: usize| {
        set_pdf_progress(&progress_state, lang, name, done, total);
    };
    let summary = match tokio::task::spawn_blocking(move || {
        crate::convert::sync(&sync_cfg, &store, &sync_cancel, &progress)
    })
    .await
    {
        Ok(Ok(summary)) => summary,
        Ok(Err(error)) => {
            finish(
                &state,
                IndexOutcome::Failed,
                tr(
                    lang,
                    format!("转换文档失败：{error}"),
                    format!("Failed to convert documents: {error}"),
                ),
                None,
            );
            return;
        }
        Err(error) => {
            finish(
                &state,
                IndexOutcome::Failed,
                tr(
                    lang,
                    format!("转换任务异常退出：{error}"),
                    format!("The conversion task crashed: {error}"),
                ),
                None,
            );
            return;
        }
    };
    if cancel_flag.load(Ordering::SeqCst) {
        finish(
            &state,
            IndexOutcome::Cancelled,
            tr(
                lang,
                format!("已取消，本次已转换 {} 个文档", summary.converted),
                format!(
                    "Cancelled after converting {} document(s)",
                    summary.converted
                ),
            ),
            None,
        );
        return;
    }
    if summary.converted > 0 {
        push_line(
            &state,
            &tr(
                lang,
                format!(
                    "已转换 {} 个文档（跳过 {} 个）",
                    summary.converted, summary.skipped
                ),
                format!(
                    "Converted {} document(s) ({} skipped)",
                    summary.converted, summary.skipped
                ),
            ),
        );
    }
    for failure in &summary.failed {
        push_failure(&state, lang, failure);
    }

    // 没有变化且上次索引成功时，跳过 xerj，直接复用结果。
    let prev_ok = {
        let inner = state.inner();
        inner.index.outcome == IndexOutcome::Ok
            && inner.index.fingerprint.as_deref() == Some(summary.fingerprint.as_str())
    };
    let unchanged = !rebuild
        && prev_ok
        && index_present(&cfg)
        && summary.converted == 0
        && summary.removed == 0
        && state.store.meta("index_dirty").is_none();
    if unchanged {
        finish(
            &state,
            IndexOutcome::Ok,
            String::new(),
            Some(summary.fingerprint),
        );
        return;
    }

    let stdout_path = cfg.log_dir.join("autoindex.log");
    std::fs::create_dir_all(&cfg.log_dir).ok();
    let stdout = match std::fs::File::create(&stdout_path) {
        Ok(file) => file,
        Err(error) => {
            finish(
                &state,
                IndexOutcome::Failed,
                tr(
                    lang,
                    format!("无法创建日志：{error}"),
                    format!("Cannot create log file: {error}"),
                ),
                None,
            );
            return;
        }
    };

    let mut command = build_command(&cfg, stdout);

    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(error) => {
            finish(
                &state,
                IndexOutcome::Failed,
                tr(
                    lang,
                    format!("启动 xerj autoindex 失败：{error}"),
                    format!("Failed to start xerj autoindex: {error}"),
                ),
                None,
            );
            return;
        }
    };

    let mut cancelled = false;
    let mut done_ok: Option<bool> = None;
    if let Some(stderr) = child.stderr.take() {
        let mut lines = BufReader::new(stderr).lines();
        loop {
            tokio::select! {
                _ = cancel.notified() => {
                    cancelled = true;
                    let _ = child.start_kill();
                    break;
                }
                line = lines.next_line() => {
                    match line {
                        Ok(Some(line)) => {
                            if !line.trim().is_empty() {
                                if line.starts_with("xerj-done ") {
                                    done_ok = Some(line.contains(" ok=true"));
                                }
                                push_line(&state, &line);
                            }
                        }
                        _ => break,
                    }
                }
            }
        }
    }

    let status = child.wait().await;
    let summary_text = std::fs::read_to_string(&stdout_path)
        .map(|text| tail(&text, 12))
        .unwrap_or_default();
    // xerj 用退出码 3 表示「完成，但有文件被跳过」，此时 ok=true，应算成功。
    let ok = done_ok.unwrap_or_else(|| status.map(|status| status.success()).unwrap_or(false));
    {
        let mut inner = state.inner();
        inner.corpus_files = crate::corpus::count_files(&cfg, &state.store);
    }

    let outcome = if cancelled {
        IndexOutcome::Cancelled
    } else if ok {
        IndexOutcome::Ok
    } else {
        IndexOutcome::Failed
    };
    let fingerprint = (outcome == IndexOutcome::Ok).then(|| summary.fingerprint.clone());
    finish(&state, outcome, summary_text, fingerprint);
}

/// 解析一行输出：`xerj-progress` / `xerj-bar` 更新进度，其余进日志。
fn push_line(state: &Shared, line: &str) {
    if line.trim().is_empty() {
        return;
    }
    let mut inner = state.inner();
    let lang = inner.lang;

    if line.starts_with("xerj-progress") {
        let mut percent = None;
        let mut phase = None;
        let mut items = None;
        for token in line.split_whitespace() {
            if let Some(value) = token.strip_prefix("pct=") {
                percent = value.parse::<f32>().ok();
            } else if let Some(value) = token.strip_prefix("phase=") {
                phase = Some(value.to_string());
            } else if let Some(value) = token.strip_prefix("items=") {
                items = Some(value.to_string());
            }
        }
        if let Some(percent) = percent {
            inner.index.percent = Some(percent);
        }
        if let Some(phase) = phase {
            inner.index.phase = match (phase.as_str(), items) {
                ("index", Some(items)) => tr(
                    lang,
                    format!("正在整理内容 {items}"),
                    format!("Adding content {items}"),
                ),
                ("scan", _) => tr(lang, "读取文档", "Reading documents"),
                ("hash", _) => tr(lang, "检查文件", "Checking files"),
                ("prepare", _) => tr(lang, "整理结构", "Preparing structure"),
                ("walk", _) => tr(lang, "查找文档", "Finding documents"),
                ("finalize", _) => tr(lang, "收尾", "Finalizing"),
                (other, _) => other.to_string(),
            };
        }
        return;
    }

    if line.starts_with("xerj-bar") {
        if let Some(percent) = line
            .split('|')
            .next()
            .and_then(|bar| bar.split('%').next())
            .and_then(|head| head.split_whitespace().last())
            .and_then(|value| value.parse::<f32>().ok())
        {
            inner.index.percent = Some(percent);
        }
        return;
    }

    // 进度 / 汇总行（`xerj-progress`、`xerj-done`、`xerj-bar`）不算警告，
    // 否则 `junk_files=0` 这类字段会误报。
    let lower = line.to_lowercase();
    let warn = !line.starts_with("xerj-")
        && (lower.contains("cut short")
            || lower.contains("record cap")
            || lower.contains("section cap")
            || lower.contains("truncated")
            || (lower.contains("dropped") && !lower.contains("self-dropped")));
    if warn {
        let message = tr(
            lang,
            "有内容超出单个文件的上限，后面的部分没有加入",
            "Some content exceeded the per-file limit and was not added",
        );
        if !inner
            .index
            .warnings
            .iter()
            .any(|existing| existing == &message)
        {
            inner.index.warnings.push(message);
        }
    }
    if let Some(records) = parse_metric(line, "records=") {
        inner.index.records = Some(records);
    }
    if line.starts_with("xerj-done ") {
        if let Some(junk) = parse_metric(line, "junk_files=") {
            if junk > 0 {
                let message = tr(
                    lang,
                    format!(
                        "有 {junk} 个文件暂时无法加入（格式不支持或内容无法读取），其他文档不受影响"
                    ),
                    format!(
                        "{junk} file(s) could not be added (unsupported or unreadable); other documents are unaffected"
                    ),
                );
                if !inner
                    .index
                    .warnings
                    .iter()
                    .any(|existing| existing == &message)
                {
                    inner.index.warnings.push(message);
                }
            }
        }
    }

    inner.index.log.push(line.to_string());
    if inner.index.log.len() > 400 {
        inner.index.log.remove(0);
    }
}

/// 转换阶段每识别完一页 PDF，刷新一次阶段提示。
fn set_pdf_progress(state: &Shared, lang: Lang, name: &str, done: usize, total: usize) {
    let mut inner = state.inner();
    inner.index.phase = tr(
        lang,
        format!("识别 PDF：{name} 第 {done}/{total} 页"),
        format!("Recognizing PDF: {name} page {done}/{total}"),
    );
}

fn push_failure(state: &Shared, lang: Lang, failure: &crate::convert::Failure) {
    let text = match failure.code {
        "needsOcr" => tr(
            lang,
            "扫描版 PDF 无法提取文字，已保留原文件（可用原生查看器打开）",
            "Scanned PDF has no extractable text; the original is kept (open it with the native viewer)",
        ),
        "ocrMissing" => tr(
            lang,
            "图片识别模型缺失（models/ocr/ 下应有 det.mnn、rec.mnn、dict.txt），已跳过",
            "The image OCR model is missing (models/ocr/ should contain det.mnn, rec.mnn and dict.txt); skipped",
        ),
        "ocrEmpty" => tr(
            lang,
            "图片中没有识别到文字，已保留原文件",
            "No text was recognized in the image; the original is kept",
        ),
        "ocrFailed" => tr(lang, "图片识别失败，已跳过", "Image OCR failed; skipped"),
        "pdfOcrMissing" => tr(
            lang,
            "PDF 识别组件缺失（models/pdfium 或 models/ocr），已跳过",
            "PDF OCR is unavailable (models/pdfium or models/ocr is missing); skipped",
        ),
        "pdfOcrEmpty" => tr(
            lang,
            "PDF 没有识别到文字，已保留原文件",
            "No text was recognized in the PDF; the original is kept",
        ),
        "pdfOcrFailed" => tr(
            lang,
            "PDF 识别失败，可稍后重试",
            "PDF OCR failed; try again later",
        ),
        "pdfTooManyPages" => tr(
            lang,
            "PDF 页数超过识别上限（pdf_ocr_max_pages），已跳过",
            "The PDF exceeds the OCR page limit (pdf_ocr_max_pages); skipped",
        ),
        "pdfLocked" => tr(
            lang,
            "PDF 已加密，无法识别，已跳过",
            "The PDF is encrypted and was skipped",
        ),
        "pdfCorrupt" => tr(
            lang,
            "PDF 结构损坏，无法识别，已跳过",
            "The PDF is corrupt and was skipped",
        ),
        "encrypted" => tr(
            lang,
            "加密文档无法转换，已跳过",
            "Encrypted document was skipped",
        ),
        "unsupported" => tr(
            lang,
            "格式不支持转换，已跳过",
            "Unsupported format was skipped",
        ),
        "resourceLimit" => tr(
            lang,
            "文档超出转换上限，已跳过",
            "The document exceeds the conversion limit and was skipped",
        ),
        "io" => tr(
            lang,
            "读取文件失败，已跳过",
            "Failed to read the file; skipped",
        ),
        _ => tr(
            lang,
            "文档结构异常，无法转换，已跳过",
            "The document is malformed and was skipped",
        ),
    };
    let message = format!("{}：{text}", failure.path);
    let mut inner = state.inner();
    if !inner
        .index
        .warnings
        .iter()
        .any(|existing| existing == &message)
    {
        inner.index.warnings.push(message.clone());
    }
    inner.index.log.push(message);
    if inner.index.log.len() > 400 {
        inner.index.log.remove(0);
    }
}

fn parse_metric(text: &str, key: &str) -> Option<u64> {
    let start = text.find(key)? + key.len();
    let digits: String = text[start..]
        .chars()
        .take_while(|ch| ch.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse().ok()
    }
}

fn finish(state: &Shared, outcome: IndexOutcome, summary: String, fingerprint: Option<String>) {
    let saved = {
        let mut inner = state.inner();
        inner.index.running = false;
        inner.index.outcome = outcome;
        inner.index.rebuild = false;
        inner.index.finished_at = Some(now_ms());
        inner.index.percent = if outcome == IndexOutcome::Ok {
            Some(100.0)
        } else {
            None
        };
        inner.index_cancel = None;
        inner.index_cancel_flag = None;
        if outcome == IndexOutcome::Ok {
            if let Some(fingerprint) = fingerprint {
                inner.index.fingerprint = Some(fingerprint);
            }
        }
        for line in summary
            .lines()
            .rev()
            .take(4)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            if !line.trim().is_empty() {
                inner.index.log.push(line.to_string());
            }
        }
        if inner.index.log.len() > 400 {
            let drain = inner.index.log.len() - 400;
            inner.index.log.drain(0..drain);
        }
        let (zh, en, error) = match outcome {
            IndexOutcome::Ok => ("知识库已更新", "Knowledge base updated", false),
            IndexOutcome::Cancelled => ("已取消", "Cancelled", false),
            _ => (
                "更新失败，可查看详情",
                "Update failed, check the details",
                true,
            ),
        };
        inner.notice = Some(Notice::new(zh, en, error));
        inner.index.clone()
    };
    saved.save(&state.store);
    // 成功索引后记录指纹并清除「预览产生了新派生文件」的脏标记。
    if outcome == IndexOutcome::Ok {
        if let Some(fingerprint) = &saved.fingerprint {
            state.store.set_meta("index_fingerprint", fingerprint);
        }
        state.store.remove_meta("index_dirty");
    }
    // 索引期间文件又发生变化：合并成一次补跑；用户主动取消时不再自动重跑。
    let pending = {
        let mut inner = state.inner();
        if outcome == IndexOutcome::Cancelled {
            inner.sync_pending = false;
            false
        } else {
            std::mem::take(&mut inner.sync_pending)
        }
    };
    if pending {
        request_sync(state.clone());
    }
}

/// 构建 `xerj autoindex` 命令。
fn build_command(cfg: &Config, stdout: std::fs::File) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(&cfg.xerj_exe);
    command
        .arg("autoindex")
        .arg(&cfg.index_dir)
        .arg("--prefix")
        .arg(&cfg.index_prefix)
        .arg("--url")
        .arg(cfg.xerj_base())
        .arg("--state-dir")
        .arg(cfg.data_dir.join("autoindex"))
        .arg("--progress")
        .arg("plain")
        .arg("--yes")
        .arg("--disable-feedback");
    command
        .env("XERJ_DISABLE_FEEDBACK", "true")
        .current_dir(&cfg.root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::piped());
    command
}

async fn remove(cfg: &Config) -> anyhow::Result<String> {
    let mut command = tokio::process::Command::new(&cfg.xerj_exe);
    command
        .arg("autoindex")
        .arg("remove")
        .arg("--prefix")
        .arg(&cfg.index_prefix)
        .arg("--url")
        .arg(cfg.xerj_base())
        .arg("--yes")
        .arg("--disable-feedback")
        .env("XERJ_DISABLE_FEEDBACK", "true")
        .stdin(Stdio::null());

    #[cfg(windows)]
    {
        command.creation_flags(CREATE_NO_WINDOW);
    }

    let output = command.output().await?;
    let mut text = String::from_utf8_lossy(&output.stdout).to_string();
    if !output.status.success() {
        text.push_str(&String::from_utf8_lossy(&output.stderr));
        anyhow::bail!("{}", tail(&text, 8));
    }
    Ok(text)
}

pub fn tail(text: &str, lines: usize) -> String {
    let all: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    let start = all.len().saturating_sub(lines);
    all[start..].join("\n")
}
