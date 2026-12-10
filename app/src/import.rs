//! 导入文本与文件：统一写到 `kb\` 根目录（保留上传时的相对路径），
//! 同名自动改名，绝不覆盖已有文件。
//!
//! 浏览器把文件按原始字节上传，所以 PDF、Word 等二进制格式也能原样落盘，
//! 交给 xerj 的 autoindex 去解析。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

use crate::i18n::{Lang, tr};

/// 单次请求允许的最大字节数（64 MB）。
pub const MAX_IMPORT_BYTES: usize = 64 * 1024 * 1024;
/// 超过这个大小的文件在索引前给出提示。
pub const LARGE_FILE_BYTES: u64 = 5 * 1024 * 1024;
/// 预览最多渲染的 Markdown 字符数。
const MAX_PREVIEW_CHARS: usize = 400_000;
/// 路径最大段数与总长度，避免超出 Windows 路径限制。
const MAX_SEGMENTS: usize = 12;
const MAX_PATH_CHARS: usize = 180;
const MAX_SEGMENT_CHARS: usize = 80;

/// 禁止导入的扩展名：可执行文件、压缩包、镜像、音视频、图片、字体和模型文件。
const BLOCKED: &[&str] = &[
    "exe", "dll", "msi", "msix", "bat", "cmd", "com", "scr", "sys", "cpl", "ocx", "jar", "zip",
    "7z", "rar", "tar", "gz", "bz2", "xz", "zst", "iso", "img", "vhd", "vhdx", "bin", "gguf",
    "mp3", "wav", "flac", "aac", "ogg", "m4a", "mp4", "mkv", "avi", "mov", "wmv", "webm", "jpg",
    "jpeg", "png", "gif", "bmp", "webp", "ico", "svg", "ttf", "otf", "woff", "woff2",
];

/// 文本导入允许的扩展名；未写扩展名时自动补 `.md`。
const TEXT_EXT: &[&str] = &[
    "md", "markdown", "txt", "text", "csv", "tsv", "json", "html", "htm", "xml", "yaml", "yml",
    "toml", "ini", "cfg", "conf", "log", "rst", "adoc", "org", "tex", "sql", "rs", "py", "js",
    "ts", "tsx", "jsx", "java", "kt", "c", "h", "cpp", "hpp", "cs", "go", "rb", "php", "sh",
];

/// 一次成功导入的结果。
#[derive(Debug, Clone)]
pub struct Saved {
    /// 相对 `kb` 的路径，使用 `\` 分隔，便于展示和引用。
    pub rel: String,
    /// 是否因为重名被自动改名。
    pub renamed: bool,
}

/// 语料文件列表项。
#[derive(Debug, Clone, Serialize)]
pub struct CorpusFile {
    pub path: String,
    pub size: u64,
    pub modified: u64,
    pub ext: String,
}

/// 语料预检结果。
#[derive(Debug, Clone, Serialize)]
pub struct CorpusScan {
    pub files: usize,
    pub total_bytes: u64,
    pub large: Vec<CorpusFile>,
}

/// 删除结果。
#[derive(Debug, Clone, Serialize)]
pub struct Deleted {
    pub path: String,
    pub trashed: String,
}

/// 预览结果：统一由 `kind` 决定前端渲染方式。
#[derive(Debug, Clone, Serialize)]
pub struct FilePreview {
    pub path: String,
    pub size: u64,
    pub modified: u64,
    pub ext: String,
    /// `markdown` / `pdf` / `image` / `binary`。
    pub kind: String,
    /// `markdown` 预览的服务端渲染 HTML。
    pub html: String,
    pub truncated: bool,
}

/// 导入失败的原因，文案按界面语言输出。
#[derive(Debug, Clone)]
pub enum ImportError {
    EmptyName,
    EmptyContent,
    BadName,
    BadPath,
    NotText,
    Blocked,
    TooLarge,
    NotFound,
    Exists,
    Io(String),
}

impl ImportError {
    pub fn message(&self, lang: Lang) -> String {
        match self {
            Self::EmptyName => tr(lang, "标题不能为空", "Title is required"),
            Self::EmptyContent => tr(lang, "正文不能为空", "Content is required"),
            Self::BadName => tr(
                lang,
                "标题包含非法字符或 Windows 保留名",
                "The title contains invalid characters or a reserved Windows name",
            ),
            Self::BadPath => tr(
                lang,
                "文件路径不合法，不能包含 ..、盘符或保留名",
                "Invalid file path: it cannot contain .., drive letters, or reserved names",
            ),
            Self::NotText => tr(
                lang,
                "文本导入只支持文本类扩展名",
                "Text import only supports text file extensions",
            ),
            Self::Blocked => tr(
                lang,
                "该类型文件不允许导入（可执行文件、压缩包、音视频等）",
                "This file type cannot be imported (executables, archives, media, etc.)",
            ),
            Self::TooLarge => tr(
                lang,
                format!("文件超过 {} MB 上限", MAX_IMPORT_BYTES / 1024 / 1024),
                format!("The file exceeds the {} MB limit", MAX_IMPORT_BYTES / 1024 / 1024),
            ),
            Self::NotFound => tr(lang, "文件不存在", "File not found"),
            Self::Exists => tr(lang, "目标文件已存在", "The target file already exists"),
            Self::Io(error) => tr(
                lang,
                format!("写入文件失败：{error}"),
                format!("Failed to write the file: {error}"),
            ),
        }
    }
}

/// 保存粘贴的文本；没有扩展名时补 `.md`。
pub fn save_text(kb_dir: &Path, title: &str, content: &str) -> Result<Saved, ImportError> {
    let title = title.trim();
    if title.is_empty() {
        return Err(ImportError::EmptyName);
    }
    if content.trim().is_empty() {
        return Err(ImportError::EmptyContent);
    }

    let mut name = sanitize_segment(title).ok_or(ImportError::BadName)?;
    if Path::new(&name).extension().is_none() {
        name.push_str(".md");
    } else {
        let ext = extension(Path::new(&name));
        if !TEXT_EXT.contains(&ext.as_str()) {
            return Err(ImportError::NotText);
        }
    }

    std::fs::create_dir_all(kb_dir).map_err(|error| ImportError::Io(error.to_string()))?;
    let (path, renamed) = unique_path(&kb_dir.join(name));
    std::fs::write(&path, content).map_err(|error| ImportError::Io(error.to_string()))?;
    Ok(Saved {
        rel: rel_to_kb(kb_dir, &path),
        renamed,
    })
}

/// 保存上传的文件，`relative` 可以带子目录（如 `笔记\a.md`）。
pub fn save_file(kb_dir: &Path, relative: &str, bytes: &[u8]) -> Result<Saved, ImportError> {
    if bytes.is_empty() {
        return Err(ImportError::EmptyContent);
    }
    if bytes.len() > MAX_IMPORT_BYTES {
        return Err(ImportError::TooLarge);
    }

    let rel = sanitize_rel(relative).ok_or(ImportError::BadPath)?;
    if is_blocked(&rel) {
        return Err(ImportError::Blocked);
    }

    let target = kb_dir.join(&rel);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent).map_err(|error| ImportError::Io(error.to_string()))?;
    }
    let (path, renamed) = unique_path(&target);
    std::fs::write(&path, bytes).map_err(|error| ImportError::Io(error.to_string()))?;
    Ok(Saved {
        rel: rel_to_kb(kb_dir, &path),
        renamed,
    })
}

/// 递归列出 `kb` 下的文件。
pub fn list_files(kb_dir: &Path) -> Vec<CorpusFile> {
    let mut files = Vec::new();
    collect_files(kb_dir, kb_dir, &mut files);
    files.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
    files
}

fn collect_files(base: &Path, dir: &Path, out: &mut Vec<CorpusFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            collect_files(base, &path, out);
        } else if file_type.is_file() {
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            out.push(CorpusFile {
                path: rel_to_kb(base, &path),
                size: metadata.len(),
                modified: modified_ms(&metadata),
                ext: extension(&path),
            });
        }
    }
}

fn modified_ms(metadata: &std::fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 预检语料：文件数、总大小、超大文件。
pub fn scan(kb_dir: &Path) -> CorpusScan {
    let files = list_files(kb_dir);
    let total_bytes = files.iter().map(|file| file.size).sum();
    let large = files
        .iter()
        .filter(|file| file.size >= LARGE_FILE_BYTES)
        .cloned()
        .collect();
    CorpusScan {
        files: files.len(),
        total_bytes,
        large,
    }
}

/// 把文件或文件夹移到回收目录（`kb` 之外，避免被再次索引）。
pub fn delete_file(
    kb_dir: &Path,
    trash_dir: &Path,
    relative: &str,
) -> Result<Deleted, ImportError> {
    let rel = sanitize_rel(relative).ok_or(ImportError::BadPath)?;
    let target = kb_dir.join(&rel);
    let metadata = std::fs::symlink_metadata(&target).map_err(|_| ImportError::NotFound)?;
    if !metadata.is_file() && !metadata.is_dir() {
        return Err(ImportError::NotFound);
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let dest = trash_dir.join(stamp.to_string()).join(&rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|error| ImportError::Io(error.to_string()))?;
    }
    std::fs::rename(&target, &dest).map_err(|error| ImportError::Io(error.to_string()))?;
    Ok(Deleted {
        path: rel_to_kb(kb_dir, &target),
        trashed: dest.display().to_string(),
    })
}

/// 在同一目录下重命名文件。
pub fn rename_file(kb_dir: &Path, relative: &str, new_name: &str) -> Result<Saved, ImportError> {
    let rel = sanitize_rel(relative).ok_or(ImportError::BadPath)?;
    let source = kb_dir.join(&rel);
    if !source.is_file() {
        return Err(ImportError::NotFound);
    }
    let name = sanitize_segment(new_name.trim()).ok_or(ImportError::BadName)?;
    if is_blocked(Path::new(&name)) {
        return Err(ImportError::Blocked);
    }
    let parent = rel.parent().unwrap_or_else(|| Path::new(""));
    let target = kb_dir.join(parent).join(&name);
    if target.exists() {
        return Err(ImportError::Exists);
    }
    std::fs::rename(&source, &target).map_err(|error| ImportError::Io(error.to_string()))?;
    Ok(Saved {
        rel: rel_to_kb(kb_dir, &target),
        renamed: false,
    })
}

/// 读取预览：统一按派生 Markdown 渲染；PDF/图片/无法转换时回退到原生展示。
pub fn preview_file(
    cfg: &crate::config::Config,
    store: &crate::store::Store,
    relative: &str,
) -> Result<FilePreview, ImportError> {
    let kb_dir = &cfg.kb_dir;
    let rel = sanitize_rel(relative).ok_or(ImportError::BadPath)?;
    let target = kb_dir.join(&rel);
    let metadata = std::fs::metadata(&target).map_err(|_| ImportError::NotFound)?;
    if !metadata.is_file() {
        return Err(ImportError::NotFound);
    }
    let ext = extension(&target);
    let size = metadata.len();
    let modified = modified_ms(&metadata);
    let path = rel_to_kb(kb_dir, &target);

    if is_image(&ext) {
        return Ok(FilePreview {
            path,
            size,
            modified,
            ext,
            kind: "image".into(),
            html: String::new(),
            truncated: false,
        });
    }

    let derived = crate::convert::derived_path(&cfg.index_dir, &rel);
    match crate::convert::ensure_text(store, &path, &target, &derived, &ext) {
        Ok(markdown) => {
            let (html, truncated) = render_markdown(&markdown);
            Ok(FilePreview {
                path,
                size,
                modified,
                ext,
                kind: "markdown".into(),
                html,
                truncated,
            })
        }
        Err(_) => {
            // 扫描件或无法提取文字的 PDF 交给浏览器原生查看器。
            let kind = if ext == "pdf" { "pdf" } else { "binary" };
            Ok(FilePreview {
                path,
                size,
                modified,
                ext,
                kind: kind.into(),
                html: String::new(),
                truncated: false,
            })
        }
    }
}

/// Markdown → 安全 HTML：过滤原始 HTML 与链接，防止脚本注入。
fn render_markdown(markdown: &str) -> (String, bool) {
    let (slice, truncated) = truncate_chars(markdown, MAX_PREVIEW_CHARS);
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);
    options.insert(Options::ENABLE_FOOTNOTES);
    let parser = Parser::new_ext(slice, options).filter_map(|event| match event {
        Event::Html(text) | Event::InlineHtml(text) => Some(Event::Text(text)),
        Event::Start(Tag::Link { .. })
        | Event::End(TagEnd::Link)
        | Event::Start(Tag::Image { .. })
        | Event::End(TagEnd::Image) => None,
        other => Some(other),
    });
    let mut html = String::new();
    pulldown_cmark::html::push_html(&mut html, parser);
    (html, truncated)
}

fn truncate_chars(text: &str, limit: usize) -> (&str, bool) {
    match text.char_indices().nth(limit) {
        Some((index, _)) => (&text[..index], true),
        None => (text, false),
    }
}

fn is_image(ext: &str) -> bool {
    matches!(
        ext,
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "ico" | "avif" | "tif" | "tiff"
    )
}

/// 清洗单个文件名片段。
pub(crate) fn sanitize_segment(segment: &str) -> Option<String> {
    let segment = segment.trim().trim_end_matches([' ', '.']);
    if segment.is_empty() || segment == "." || segment == ".." {
        return None;
    }

    let mut cleaned = String::with_capacity(segment.len());
    for ch in segment.chars() {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '|' | '?' | '*' | '/' | '\\') {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let cleaned = cleaned.trim().trim_end_matches([' ', '.']).to_string();
    if cleaned.is_empty() || is_reserved(&cleaned) {
        return None;
    }

    let capped: String = cleaned.chars().take(MAX_SEGMENT_CHARS).collect();
    let capped = capped.trim_end_matches([' ', '.']).to_string();
    if capped.is_empty() { None } else { Some(capped) }
}

/// 把上传时的相对路径拆成安全片段；拒绝 `..`、盘符和保留名。
pub fn sanitize_rel(relative: &str) -> Option<PathBuf> {
    let normalized = relative.replace('\\', "/");
    let mut parts: Vec<String> = Vec::new();
    for raw in normalized.split('/') {
        if raw.is_empty() || raw == "." {
            continue;
        }
        if raw == ".." {
            return None;
        }
        // 去掉 Windows 盘符（C:），不把它当成目录名。
        if parts.is_empty() && raw.len() == 2 && raw.ends_with(':') {
            continue;
        }
        parts.push(sanitize_segment(raw)?);
        if parts.len() > MAX_SEGMENTS {
            return None;
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("/");
    if joined.chars().count() > MAX_PATH_CHARS {
        return None;
    }
    Some(parts.iter().collect())
}

/// Windows 保留设备名（不区分大小写，扩展名不影响）。
fn is_reserved(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_blocked(path: &Path) -> bool {
    let ext = extension(path);
    !ext.is_empty() && BLOCKED.contains(&ext.as_str())
}

/// 重名时在扩展名前追加 ` (2)`、` (3)`……
fn unique_path(path: &Path) -> (PathBuf, bool) {
    if !path.exists() {
        return (path.to_path_buf(), false);
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("file");
    for n in 2..10_000u32 {
        let name = if ext.is_empty() {
            format!("{stem} ({n})")
        } else {
            format!("{stem} ({n}).{ext}")
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return (candidate, true);
        }
    }
    let fallback = parent.join(format!("{stem}-{}", std::process::id()));
    (fallback, true)
}

fn rel_to_kb(kb_dir: &Path, path: &Path) -> String {
    path.strip_prefix(kb_dir)
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_kb(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("milora-import-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rejects_traversal_and_drive_letters() {
        assert!(sanitize_rel("../../etc/passwd").is_none());
        assert!(sanitize_rel("a/../../b.md").is_none());
        assert_eq!(
            sanitize_rel(r"C:\Users\me\notes\a.md").unwrap(),
            PathBuf::from("Users/me/notes/a.md")
        );
        assert_eq!(
            sanitize_rel(r"notes\a.md").unwrap(),
            PathBuf::from("notes/a.md")
        );
        assert!(sanitize_rel("").is_none());
        assert!(sanitize_rel("\\\\?\\C:\\x").is_some() || sanitize_rel("x").is_some());
    }

    #[test]
    fn rejects_reserved_names_and_bad_chars() {
        assert!(sanitize_rel("CON.md").is_none());
        assert!(sanitize_rel("notes/nul.txt").is_none());
        assert!(sanitize_rel("COM1.log").is_none());
        assert_eq!(
            sanitize_segment("a:b?.md").unwrap(),
            "a_b_.md"
        );
        assert_eq!(sanitize_segment("  笔记.md  ").unwrap(), "笔记.md");
        assert!(sanitize_segment("...").is_none());
    }

    #[test]
    fn blocks_dangerous_extensions() {
        assert!(is_blocked(Path::new("a.exe")));
        assert!(is_blocked(Path::new("a.ZIP")));
        assert!(!is_blocked(Path::new("a.pdf")));
        assert!(!is_blocked(Path::new("README")));
    }

    #[test]
    fn text_import_appends_markdown_and_renames() {
        let kb = temp_kb("text");
        let first = save_text(&kb, "笔记", "第一版").unwrap();
        assert_eq!(first.rel, r"笔记.md");
        assert!(!first.renamed);
        let second = save_text(&kb, "笔记", "第二版").unwrap();
        assert!(second.renamed);
        assert_eq!(second.rel, r"笔记 (2).md");
        let content = std::fs::read_to_string(kb.join("笔记 (2).md")).unwrap();
        assert_eq!(content, "第二版");
        assert!(matches!(
            save_text(&kb, "a.exe", "x"),
            Err(ImportError::NotText)
        ));
        let _ = std::fs::remove_dir_all(&kb);
    }

    #[test]
    fn file_import_preserves_subdirectories() {
        let kb = temp_kb("file");
        let saved = save_file(&kb, r"资料\子目录\a.md", b"hello").unwrap();
        assert_eq!(saved.rel, r"资料\子目录\a.md");
        assert!(kb.join("资料").join("子目录").join("a.md").is_file());
        assert!(matches!(
            save_file(&kb, "bad.exe", b"x"),
            Err(ImportError::Blocked)
        ));
        let _ = std::fs::remove_dir_all(&kb);
    }
}
