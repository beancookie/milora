//! 文档转 Markdown：把 `kb\` 下的原始文档转换到派生目录（默认 `.kb-data\markdown`）。
//!
//! 原始文件始终保留；派生目录是预览和检索的统一来源。`sync` 按「大小 + 修改时间」
//! 增量转换，转换失败只记录，不影响其余文档。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::UNIX_EPOCH;

use crate::config::Config;
use crate::pdf::Settings as PdfSettings;
use crate::store::{DocRow, Store};

/// 派生目录结构版本；变化时强制重新转换。
/// v2：OCR 模型升级为 PP-OCRv6 Small，重新生成图片 / 扫描版 PDF 的派生 Markdown。
const READY_VERSION: &str = "2";
/// 纯文本格式：原样输出。
const PLAIN: &[&str] = &["md", "markdown", "txt", "text", "log", "rst", "adoc", "org", "tex"];
/// 源码格式：放进带语言标记的代码块。
const CODE: &[&str] = &[
    "rs", "py", "js", "mjs", "cjs", "ts", "tsx", "jsx", "java", "kt", "c", "h", "cpp", "hpp",
    "cc", "cs", "go", "rb", "php", "sh", "bash", "zsh", "ps1", "sql", "css", "scss", "less",
    "vue", "lua", "pl", "swift", "dart", "r", "scala", "clj", "hs", "ex", "exs", "zig", "nim",
];
/// 配置格式：放进代码块。
const CONFIG: &[&str] = &["yaml", "yml", "toml", "ini", "cfg", "conf", "env", "properties"];
/// 标记语言：抽取正文。
const MARKUP: &[&str] = &["html", "htm", "xml", "svg"];

/// 转换失败的类型，供调用方决定回退方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConvertError {
    /// 扫描版 PDF，需要 OCR。
    Ocr,
    /// 图片 OCR 模型缺失。
    OcrMissing,
    /// 图片里没有识别到文字。
    OcrEmpty,
    /// 图片 OCR 引擎出错。
    OcrFailed,
    /// PDF 识别组件（PDFium 或 OCR 模型）缺失。
    PdfOcrMissing,
    /// PDF 所有页都没有识别到文字。
    PdfOcrEmpty,
    /// PDF 渲染或识别失败。
    PdfOcrFailed,
    /// PDF 超过单文件页数上限。
    PdfTooManyPages,
    /// PDF 已加密。
    PdfLocked,
    /// PDF 结构损坏。
    PdfCorrupt,
    /// 用户取消。
    Cancelled,
    /// 不支持的格式。
    Unsupported,
    /// 加密文档。
    Encrypted,
    /// 结构损坏或没有可提取内容。
    Malformed,
    /// 超出资源上限。
    TooLarge,
    /// 读写失败。
    Io,
}

impl ConvertError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Ocr => "needsOcr",
            Self::OcrMissing => "ocrMissing",
            Self::OcrEmpty => "ocrEmpty",
            Self::OcrFailed => "ocrFailed",
            Self::PdfOcrMissing => "pdfOcrMissing",
            Self::PdfOcrEmpty => "pdfOcrEmpty",
            Self::PdfOcrFailed => "pdfOcrFailed",
            Self::PdfTooManyPages => "pdfTooManyPages",
            Self::PdfLocked => "pdfLocked",
            Self::PdfCorrupt => "pdfCorrupt",
            Self::Cancelled => "cancelled",
            Self::Unsupported => "unsupported",
            Self::Encrypted => "encrypted",
            Self::Malformed => "malformed",
            Self::TooLarge => "resourceLimit",
            Self::Io => "io",
        }
    }
}

impl From<crate::ocr::OcrError> for ConvertError {
    fn from(error: crate::ocr::OcrError) -> Self {
        use crate::ocr::OcrError;
        match error {
            OcrError::Missing => Self::OcrMissing,
            OcrError::Decode => Self::Malformed,
            OcrError::Engine => Self::OcrFailed,
            OcrError::Empty => Self::OcrEmpty,
        }
    }
}

impl From<anydoc::ConvertError> for ConvertError {
    fn from(error: anydoc::ConvertError) -> Self {
        use anydoc::ConvertError as Source;
        match error {
            Source::NeedsOcr { .. } => Self::Ocr,
            Source::Unsupported(_) => Self::Unsupported,
            Source::Encrypted => Self::Encrypted,
            Source::ResourceLimit { .. } => Self::TooLarge,
            Source::Malformed { .. } | Source::MissingPart { .. } => Self::Malformed,
            Source::Io(_) => Self::Io,
            _ => Self::Malformed,
        }
    }
}

/// 一次同步的结果。
#[derive(Debug, Default, Clone)]
pub struct Summary {
    /// 已就绪（本次转换或复用）的文件数。
    pub ok: usize,
    /// 本次实际转换的文件数。
    pub converted: usize,
    /// 转换失败或被跳过的文件数。
    pub skipped: usize,
    /// 清理掉的孤儿派生文件数。
    pub removed: usize,
    /// 本次新出现的失败。
    pub failed: Vec<Failure>,
    /// 本次扫描得到的原始语料指纹（路径 + 大小 + 修改时间）。
    pub fingerprint: String,
}

/// 单个转换失败。
#[derive(Debug, Clone)]
pub struct Failure {
    /// 原始文件的相对路径。
    pub path: String,
    /// [`ConvertError::code`]。
    pub code: &'static str,
}

/// 派生文件路径：在原相对路径后追加 `.md`（`docs\a.pdf → docs\a.pdf.md`）。
pub fn derived_rel(rel: &Path) -> PathBuf {
    let mut name = rel.as_os_str().to_os_string();
    name.push(".md");
    PathBuf::from(name)
}

pub fn derived_path(index_dir: &Path, rel: &Path) -> PathBuf {
    index_dir.join(derived_rel(rel))
}

/// 是否已完成首次全量转换。
pub fn is_ready(store: &Store) -> bool {
    store.meta("convert_version").as_deref() == Some(READY_VERSION)
}

/// 移除某个关联目录的派生 Markdown（含空目录）；源目录不受影响。
pub fn remove_linked_derived(cfg: &Config, id: i64) {
    let dir = cfg
        .index_dir
        .join(crate::corpus::LINKED)
        .join(id.to_string());
    let _ = std::fs::remove_dir_all(dir);
}

/// 清理派生目录与转换状态，准备全量重建；不动设置和聊天记录。
pub fn reset(cfg: &Config, store: &Store) {
    // 防御性检查：绝不删除原始语料目录。
    if cfg.index_dir != cfg.kb_dir {
        let _ = std::fs::remove_dir_all(&cfg.index_dir);
    }
    store.remove_all_documents();
    store.remove_meta("convert_version");
}

/// 增量同步：只转换新增/变化的文件，清理原文件已删除的记录。
///
/// `cancel` 在每处理一个文件前检查；取消后只提交已完成的转换，不清理未扫描到的记录。
pub fn sync(
    cfg: &Config,
    store: &Store,
    cancel: &AtomicBool,
    progress: &dyn Fn(&str, usize, usize),
) -> std::io::Result<Summary> {
    std::fs::create_dir_all(&cfg.index_dir)?;
    let ocr_dir = cfg.ocr_dir();
    let roots = crate::corpus::roots(cfg, store);
    // 暂时不可用的关联目录（拔盘、断网）保留已有索引，不能当成「文件已删除」。
    let unavailable = crate::corpus::unavailable_prefixes(cfg, store);
    let files = crate::corpus::list_from(&roots);
    let mut existing = store.documents();
    let mut summary = Summary {
        fingerprint: fingerprint(&files),
        ..Summary::default()
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut upserts: Vec<DocRow> = Vec::new();
    let mut cancelled = false;

    // 先处理文本类文件，图片 OCR 放后面：文本几秒内可搜，图片逐步补齐。
    let text_files = files.iter().filter(|file| !crate::ocr::is_image(&file.ext));
    let image_files = files.iter().filter(|file| crate::ocr::is_image(&file.ext));

    for file in text_files.chain(image_files) {
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            break;
        }
        seen.insert(file.path.clone());
        let rel = Path::new(&file.path);
        let dest = derived_path(&cfg.index_dir, rel);

        if let Some(row) = existing.remove(&file.path) {
            if row.size == file.size && row.mtime == file.modified {
                if row.status == "failed" {
                    // 图片：OCR 上线前会被记为 unsupported；模型补齐后 ocrMissing 也重试。
                    // ocrEmpty（图里没文字）保持跳过，避免每次索引都重复识别。
                    let is_image = crate::ocr::is_image(&file.ext);
                    let is_pdf = file.ext.eq_ignore_ascii_case("pdf");
                    let retry = if is_image {
                        row.error_code == "unsupported"
                            || (row.error_code == "ocrMissing" && crate::ocr::ready(&ocr_dir))
                    } else if is_pdf && cfg.pdf_ocr {
                        // 扫描版 PDF：组件补齐后重试历史失败；空文字 / 超页数 /
                        // 加密 / 损坏不反复重试。
                        matches!(
                            row.error_code.as_str(),
                            "unsupported" | "needsOcr" | "pdfOcrMissing"
                        )
                    } else {
                        false
                    };
                    if !retry {
                        summary.skipped += 1;
                        continue;
                    }
                } else if dest.is_file() {
                    summary.ok += 1;
                    continue;
                }
            }
        }

        let file_name = file.display.clone();
        let mut on_page = |done: usize, total: usize| progress(&file_name, done, total);
        match convert_file(cfg, &file.absolute, &dest, cancel, &mut on_page) {
            Ok(()) => {
                upserts.push(DocRow::ok(&file.path, file.size, file.modified));
                summary.ok += 1;
                summary.converted += 1;
            }
            Err(ConvertError::Cancelled) => {
                // 用户取消：不记为失败，保留原记录。
                cancelled = true;
                break;
            }
            Err(error) => {
                let _ = std::fs::remove_file(&dest);
                upserts.push(DocRow::failed(
                    &file.path,
                    file.size,
                    file.modified,
                    error.code(),
                ));
                summary.skipped += 1;
                summary.failed.push(Failure {
                    path: file.path.clone(),
                    code: error.code(),
                });
            }
        }
    }

    if cancelled {
        // 没扫描完就不做删除/孤儿清理，避免把还没看到的文件当成「已删除」。
        store
            .apply_documents(&upserts, &[])
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        return Ok(summary);
    }

    // 目录不可用时保留其派生文件；其余消失的文件才真正删除。
    let mut keep = seen.clone();
    for path in existing.keys() {
        if unavailable.iter().any(|prefix| path.starts_with(prefix)) {
            keep.insert(path.clone());
        }
    }
    let deletes: Vec<String> = existing
        .keys()
        .filter(|path| !unavailable.iter().any(|prefix| path.starts_with(prefix)))
        .cloned()
        .collect();
    summary.removed = deletes.len();
    // 有文件从语料中消失时，顺带清理预览按需生成、没有登记到清单的派生文件。
    if !deletes.is_empty() {
        cleanup_derived(cfg, &keep);
    }
    store
        .apply_documents(&upserts, &deletes)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    store.set_meta("convert_version", READY_VERSION);
    Ok(summary)
}

/// 原始语料指纹：路径 + 大小 + 修改时间，排序后哈希。
pub fn fingerprint(files: &[crate::corpus::CorpusFile]) -> String {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for file in files {
        file.path.hash(&mut hasher);
        file.size.hash(&mut hasher);
        file.modified.hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

/// 扫描派生目录，删除不属于当前语料的 `.md` 文件（预览按需生成、尚未登记的孤儿）。
fn cleanup_derived(cfg: &Config, seen: &HashSet<String>) -> usize {
    let mut expected: HashSet<String> = HashSet::new();
    for key in seen {
        let derived = derived_rel(Path::new(key));
        expected.insert(derived.to_string_lossy().replace('\\', "/").to_lowercase());
    }

    let mut removed = 0;
    let mut stack = vec![cfg.index_dir.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !entry.file_name().to_string_lossy().starts_with('.') {
                    stack.push(path);
                }
                continue;
            }
            if !path
                .extension()
                .and_then(|value| value.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("md"))
                .unwrap_or(false)
            {
                continue;
            }
            let Ok(rel) = path.strip_prefix(&cfg.index_dir) else {
                continue;
            };
            let rel = rel
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/")
                .to_lowercase();
            if !expected.contains(&rel) && std::fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
    }
    removed
}

/// 转换所需的运行环境。
struct Env<'a> {
    /// OCR 模型目录；`None` 表示不允许 OCR（预览 / 测试）。
    ocr_dir: Option<&'a Path>,
    /// PDF 识别配置；`None` 表示只取文字层，不现场 OCR。
    pdf: Option<&'a PdfSettings<'a>>,
    /// 取消标志。
    cancel: Option<&'a AtomicBool>,
}

/// 没有取消标志时的占位（永不取消）。
static NEVER_CANCEL: AtomicBool = AtomicBool::new(false);

fn convert_file(
    cfg: &Config,
    source: &Path,
    dest: &Path,
    cancel: &AtomicBool,
    on_page: &mut dyn FnMut(usize, usize),
) -> Result<(), ConvertError> {
    let bytes = std::fs::read(source).map_err(|_| ConvertError::Io)?;
    let ext = file_ext(source);
    let name = display_name(source);
    let ocr_dir = cfg.ocr_dir();
    let pdfium = cfg.pdfium_lib();
    let settings = PdfSettings {
        ocr_dir: &ocr_dir,
        dpi: cfg.pdf_ocr_dpi,
        max_pages: cfg.pdf_ocr_max_pages,
        pdfium_lib: pdfium.as_deref(),
    };
    let env = Env {
        ocr_dir: Some(&ocr_dir),
        pdf: cfg.pdf_ocr.then_some(&settings),
        cancel: Some(cancel),
    };
    let text = convert_bytes_with(&bytes, &ext, &name, &env, on_page)?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|_| ConvertError::Io)?;
    }
    std::fs::write(dest, text).map_err(|_| ConvertError::Io)
}

fn file_ext(path: &Path) -> String {
    path.extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// 预览用：派生文件比原图新时直接返回，不触发 OCR。
///
/// 图片的识别在后台索引里完成；预览只读缓存，避免点开图片卡住一两秒。
pub fn peek_text(original: &Path, derived: &Path) -> Option<String> {
    if !is_fresh(original, derived) {
        return None;
    }
    std::fs::read_to_string(derived).ok()
}

fn display_name(source: &Path) -> String {
    source
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("图片")
        .to_string()
}

/// 预览用：读取派生 Markdown；缺失或过期时按需转换并写回。
///
/// 预览只抽取文字层，绝不现场 OCR：扫描版 PDF 会立即返回 [`ConvertError::Ocr`]，
/// 由前端提示并回退到原生查看器，避免点开就卡住一两分钟。
/// 同时把结果登记到 `documents`，这样预览按需生成的文件在原始文件被删除后
/// 也能被下一次同步识别出来。
pub fn ensure_text(
    store: &Store,
    relative: &str,
    original: &Path,
    derived: &Path,
    ext: &str,
) -> Result<String, ConvertError> {
    if is_fresh(original, derived) {
        if let Ok(text) = std::fs::read_to_string(derived) {
            if let Some((size, mtime)) = file_stamp(original) {
                store.upsert_document(&DocRow::ok(relative, size, mtime));
            }
            return Ok(text);
        }
    }
    let bytes = std::fs::read(original).map_err(|_| ConvertError::Io)?;
    let env = Env {
        ocr_dir: None,
        pdf: None,
        cancel: None,
    };
    match convert_bytes_with(&bytes, ext, &display_name(original), &env, &mut |_, _| {}) {
        Ok(text) => {
            if let Some(parent) = derived.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(derived, &text);
            // 预览按需生成了新的派生文件，提醒下一次更新不要走「无变化」快路径。
            store.set_meta("index_dirty", "1");
            if let Some((size, mtime)) = file_stamp(original) {
                store.upsert_document(&DocRow::ok(relative, size, mtime));
            }
            Ok(text)
        }
        Err(error) => {
            // 预览只做快速判断，不能覆盖后台同步写下的具体失败码（例如
            // pdfOcrEmpty）。否则每次打开预览都会把「不重试」改成
            // 「needsOcr」，下次同步又白跑一遍识别。
            let failed_before = store
                .documents()
                .get(relative)
                .is_some_and(|row| row.status == "failed");
            if !failed_before {
                if let Some((size, mtime)) = file_stamp(original) {
                    store.upsert_document(&DocRow::failed(relative, size, mtime, error.code()));
                }
            }
            Err(error)
        }
    }
}

fn file_stamp(path: &Path) -> Option<(u64, u64)> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    Some((metadata.len(), modified))
}

fn is_fresh(original: &Path, derived: &Path) -> bool {
    let source = original.metadata().and_then(|meta| meta.modified()).ok();
    let target = derived.metadata().and_then(|meta| meta.modified()).ok();
    match (source, target) {
        (Some(source), Some(target)) => target >= source,
        _ => false,
    }
}

/// 按扩展名把字节转换成 GitHub-Flavored Markdown（不含 OCR）。
///
/// 只用于测试与非图片格式；图片需要 OCR 模型目录，请走 [`convert_bytes_with`]。
#[cfg(test)]
pub fn convert_bytes(bytes: &[u8], ext: &str) -> Result<String, ConvertError> {
    let env = Env {
        ocr_dir: None,
        pdf: None,
        cancel: None,
    };
    convert_bytes_with(bytes, ext, "", &env, &mut |_, _| {})
}

fn convert_bytes_with(
    bytes: &[u8],
    ext: &str,
    name: &str,
    env: &Env<'_>,
    on_page: &mut dyn FnMut(usize, usize),
) -> Result<String, ConvertError> {
    let ext = ext.to_ascii_lowercase();
    if crate::ocr::is_image(&ext) {
        let Some(dir) = env.ocr_dir else {
            return Err(ConvertError::Unsupported);
        };
        let text = crate::ocr::recognize(dir, bytes)?;
        return Ok(crate::ocr::to_markdown(name, &text));
    }
    if ext.is_empty() || PLAIN.contains(&ext.as_str()) {
        return Ok(decode(bytes));
    }
    if CODE.contains(&ext.as_str()) {
        return Ok(fence(&decode(bytes), &ext));
    }
    if CONFIG.contains(&ext.as_str()) {
        return Ok(fence(&decode(bytes), &ext));
    }
    if MARKUP.contains(&ext.as_str()) {
        return Ok(html_to_text(&decode(bytes)));
    }
    if ext == "json" {
        let text = decode(bytes);
        let formatted = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| serde_json::to_string_pretty(&value).ok())
            .unwrap_or(text);
        return Ok(fence(&formatted, "json"));
    }
    if ext == "csv" {
        let text = decode(bytes);
        return anydoc::to_markdown_bytes(text.as_bytes(), anydoc::Format::Csv)
            .map_err(ConvertError::from);
    }
    if ext == "tsv" {
        return Ok(tsv_to_markdown(&decode(bytes)));
    }

    let format = anydoc::Format::from_extension(&ext);
    match anydoc::to_markdown_bytes(bytes, format) {
        Ok(markdown) if !markdown.trim().is_empty() => Ok(markdown),
        // 扫描版 PDF：文字层为空或需要 OCR 时改走 pdf-inspector。
        Ok(_) if ext == "pdf" => pdf_fallback(bytes, name, env, on_page, ConvertError::Ocr),
        Ok(_) => Err(ConvertError::Malformed),
        Err(anydoc::ConvertError::NeedsOcr { .. }) if ext == "pdf" => {
            pdf_fallback(bytes, name, env, on_page, ConvertError::Ocr)
        }
        // 损坏或不是 PDF 时也走统一分流，交给 PDFium 给出更具体的 pdfCorrupt。
        Err(anydoc::ConvertError::Malformed { .. }) if ext == "pdf" => {
            pdf_fallback(bytes, name, env, on_page, ConvertError::PdfCorrupt)
        }
        Err(anydoc::ConvertError::Unsupported(_)) if ext == "pdf" => {
            pdf_fallback(bytes, name, env, on_page, ConvertError::Unsupported)
        }
        Err(anydoc::ConvertError::Encrypted) if ext == "pdf" => Err(ConvertError::PdfLocked),
        Err(error) => Err(error.into()),
    }
}

/// PDF 需要 OCR 时的分流：后台索引执行识别，预览只提示、不阻塞。
///
/// `preview_error` 是预览（不现场 OCR）时返回的原因码；扫描页是
/// [`ConvertError::Ocr`]，损坏文件是 [`ConvertError::PdfCorrupt`]。
fn pdf_fallback(
    bytes: &[u8],
    name: &str,
    env: &Env<'_>,
    on_page: &mut dyn FnMut(usize, usize),
    preview_error: ConvertError,
) -> Result<String, ConvertError> {
    let Some(settings) = env.pdf else {
        return Err(preview_error);
    };
    let cancel = env.cancel.unwrap_or(&NEVER_CANCEL);
    crate::pdf::convert(bytes, name, settings, cancel, on_page)
}

/// 探测编码并解码（优先 UTF-8，其次 GBK 等）。
pub fn decode(bytes: &[u8]) -> String {
    let mut detector =
        chardetng::EncodingDetector::new(chardetng::Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    let encoding = detector.guess(None, chardetng::Utf8Detection::Allow);
    let (text, _, _) = encoding.decode(bytes);
    text.into_owned()
}

fn fence(text: &str, lang: &str) -> String {
    let marker = if text.contains("```") { "````" } else { "```" };
    format!("{marker}{lang}\n{}\n{marker}", text.trim_end())
}

fn tsv_to_markdown(text: &str) -> String {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()).take(500) {
        rows.push(
            line.split('\t')
                .take(40)
                .map(|cell| cell.replace('|', "\\|").trim().to_string())
                .collect(),
        );
    }
    if rows.is_empty() {
        return String::new();
    }
    let width = rows.iter().map(|row| row.len()).max().unwrap_or(0);
    let mut out = String::new();
    for (index, row) in rows.iter().enumerate() {
        let mut cells = row.clone();
        cells.resize(width, String::new());
        out.push('|');
        for cell in &cells {
            out.push(' ');
            out.push_str(cell);
            out.push(' ');
            out.push('|');
        }
        out.push('\n');
        if index == 0 {
            out.push('|');
            for _ in 0..width {
                out.push_str(" --- |");
            }
            out.push('\n');
        }
    }
    out
}

/// 极简 HTML → 文本：去掉脚本/样式和标签，保留段落换行。
fn html_to_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::new();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'<' {
            let Some(offset) = html[index..].find('>') else {
                break;
            };
            let end = index + offset;
            let raw = html[index + 1..end].trim();
            let closing = raw.starts_with('/');
            let name = raw
                .trim_start_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .to_ascii_lowercase();
            if !closing && (name == "script" || name == "style") {
                let close = format!("</{name}");
                if let Some(position) = lower[end..].find(&close) {
                    let after = lower[end + position..]
                        .find('>')
                        .map(|spot| end + position + spot + 1)
                        .unwrap_or(bytes.len());
                    index = after;
                    continue;
                }
                break;
            }
            if matches!(
                name.as_str(),
                "p" | "div"
                    | "br"
                    | "li"
                    | "tr"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "table"
                    | "ul"
                    | "ol"
                    | "blockquote"
                    | "section"
                    | "article"
            ) && !out.is_empty()
                && !out.ends_with('\n')
            {
                out.push('\n');
            }
            index = end + 1;
        } else {
            let next = html[index..]
                .find('<')
                .map(|offset| index + offset)
                .unwrap_or(bytes.len());
            out.push_str(&decode_entities(&html[index..next]));
            index = next;
        }
    }

    let mut collapsed = String::new();
    let mut blank = 0;
    for line in out.lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        collapsed.push_str(line);
        collapsed.push('\n');
    }
    collapsed.trim().to_string()
}

fn decode_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_and_code_are_wrapped() {
        assert_eq!(convert_bytes("你好".as_bytes(), "md").unwrap(), "你好");
        let code = convert_bytes(b"fn main() {}", "rs").unwrap();
        assert!(code.starts_with("```rs\n"));
        assert!(code.trim_end().ends_with("```"));
    }

    #[test]
    fn json_is_pretty_printed() {
        let md = convert_bytes(br#"{"a":1,"b":[2]}"#, "json").unwrap();
        assert!(md.contains("\"a\": 1"));
        assert!(md.contains("```json"));
    }

    #[test]
    fn csv_becomes_a_table() {
        let md = convert_bytes("name,age\nAlice,30\n".as_bytes(), "csv").unwrap();
        assert!(md.contains('|'));
        assert!(md.contains("Alice"));
    }

    #[test]
    fn tsv_becomes_a_table() {
        let md = tsv_to_markdown("a\tb\n1\t2\n");
        assert!(md.contains("| a | b |"));
        assert!(md.contains("| 1 | 2 |"));
    }

    #[test]
    fn html_tags_are_removed() {
        let md = html_to_text("<h1>标题</h1><p>正文 &amp; 更多</p><script>x()</script>");
        assert!(md.contains("标题"));
        assert!(md.contains("正文 & 更多"));
        assert!(!md.contains("<h1>"));
        assert!(!md.contains("x()"));
    }

    #[test]
    fn images_need_ocr() {
        assert_eq!(
            convert_bytes(b"not an image", "png").unwrap_err(),
            ConvertError::Unsupported
        );
    }

    #[test]
    fn derives_markdown_path_by_appending_suffix() {
        assert_eq!(
            derived_rel(Path::new(r"docs\a.pdf")),
            PathBuf::from(r"docs\a.pdf.md")
        );
        assert_eq!(
            derived_rel(Path::new(r"docs\a.md")),
            PathBuf::from(r"docs\a.md.md")
        );
    }
}
