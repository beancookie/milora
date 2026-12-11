//! 多根语料：把项目内的 `kb\` 与用户关联的外部目录统一成一套「虚拟路径」。
//!
//! 虚拟路径始终使用 `/` 分隔：
//! - 本地知识库：`docs/a.pdf`
//! - 关联目录：`_linked_/<id>/docs/a.pdf`
//!
//! 派生 Markdown 沿用同一虚拟路径写入 `index_dir`，因此 xerj 的索引方式不需要改。
//! 关联目录里的文件在应用内只读，绝不写回源目录。

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Serialize;

use crate::config::Config;
use crate::store::Store;

/// 关联目录在虚拟路径里的固定前缀。
pub const LINKED: &str = "_linked_";

/// 超过这个大小的文件在索引前给出提示。
pub const LARGE_FILE_BYTES: u64 = 5 * 1024 * 1024;

/// 需要跳过的目录名（不区分大小写）。
const IGNORE_DIRS: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    "vendor",
    "__pycache__",
    ".idea",
    ".vscode",
];

/// 一个语料根目录。
#[derive(Debug, Clone)]
pub struct Root {
    /// `0` 表示项目内的 `kb\`，其余为关联目录 id。
    pub id: i64,
    pub path: PathBuf,
}

impl Root {
    pub fn local(&self) -> bool {
        self.id == 0
    }
}

/// 语料文件列表项。
#[derive(Debug, Clone, Serialize)]
pub struct CorpusFile {
    /// 虚拟路径，前后端用它定位文件。
    pub path: String,
    /// 相对所属根目录的路径，仅用于展示。
    pub display: String,
    pub size: u64,
    pub modified: u64,
    pub ext: String,
    /// `local` 或 `linked`。
    pub source: String,
    /// 所属关联目录 id（本地为 0）。
    pub link_id: i64,
    /// 关联目录内的文件为只读。
    pub readonly: bool,
    /// 转换状态：为空表示正常；`failed` 表示上次转换失败。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// 失败错误码（`needsOcr`、`pdfOcrMissing`、`ocrEmpty` 等）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// 真实绝对路径；不发给前端。
    #[serde(skip)]
    pub absolute: PathBuf,
}

/// 语料预检结果。
#[derive(Debug, Clone, Serialize)]
pub struct CorpusScan {
    pub files: usize,
    pub total_bytes: u64,
    pub large: Vec<CorpusFile>,
}

/// 所有启用的根目录：本地 `kb\` 在前，其余按 id 排序。
pub fn roots(cfg: &Config, store: &Store) -> Vec<Root> {
    let mut out = vec![Root {
        id: 0,
        path: cfg.kb_dir.clone(),
    }];
    for dir in store.watch_dirs() {
        if !dir.enabled {
            continue;
        }
        out.push(Root {
            id: dir.id,
            path: PathBuf::from(&dir.path),
        });
    }
    out
}

/// 把相对路径拼成虚拟路径。
fn join_virtual(id: i64, relative: &Path) -> String {
    let rel = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/");
    if id == 0 {
        rel
    } else {
        format!("{LINKED}/{id}/{rel}")
    }
}

/// 关联目录的虚拟前缀（带结尾斜杠），用于判断「目录不可用」时保留旧索引。
pub fn linked_prefix(id: i64) -> String {
    format!("{LINKED}/{id}/")
}

/// 拆分虚拟路径：`(root_id, relative)`；非法路径返回 `None`。
pub fn split(virtual_path: &str) -> Option<(i64, PathBuf)> {
    let normalized = virtual_path.replace('\\', "/");
    let trimmed = normalized.trim_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split('/');
    let first = parts.next()?;
    if first.is_empty() {
        return None;
    }
    // 拒绝盘符和绝对路径。
    if first.len() == 2 && first.ends_with(':') {
        return None;
    }

    let (id, rest): (i64, Vec<&str>) = if first == LINKED {
        let id = parts.next()?.parse::<i64>().ok()?;
        (id, parts.collect())
    } else {
        (0, std::iter::once(first).chain(parts).collect())
    };
    if rest.is_empty() {
        return None;
    }
    for part in &rest {
        if part.is_empty() || *part == "." || *part == ".." {
            return None;
        }
    }
    Some((id, rest.iter().collect()))
}

/// 解析虚拟路径到真实绝对路径；根目录不存在时返回 `None`。
pub fn resolve(cfg: &Config, store: &Store, virtual_path: &str) -> Option<(String, PathBuf)> {
    let (id, relative) = split(virtual_path)?;
    let root = if id == 0 {
        cfg.kb_dir.clone()
    } else {
        PathBuf::from(store.watch_dir_path(id)?)
    };
    let canonical = join_virtual(id, &relative);
    Some((canonical, root.join(&relative)))
}

/// 递归列出所有可用根目录下的文件。
pub fn list_files(cfg: &Config, store: &Store) -> Vec<CorpusFile> {
    let mut files = list_from(&roots(cfg, store));
    // 把「上次转换失败」的状态带出去，供树行显示待识别 / 失败徽标。
    let documents = store.documents();
    for file in &mut files {
        if let Some(row) = documents.get(&file.path) {
            if row.status == "failed" && !row.error_code.is_empty() {
                file.status = Some("failed".to_string());
                file.error = Some(row.error_code.clone());
            }
        }
    }
    files
}

/// 使用给定的根目录列表扫描，供同步流程复用。
pub fn list_from(roots: &[Root]) -> Vec<CorpusFile> {
    let mut files = Vec::new();
    for root in roots {
        if !root.path.is_dir() {
            continue;
        }
        collect_files(root, &root.path, &mut files);
    }
    files.sort_by(|a, b| a.path.to_lowercase().cmp(&b.path.to_lowercase()));
    files
}

fn collect_files(root: &Root, dir: &Path, out: &mut Vec<CorpusFile>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if ignored_dir(&name) {
                continue;
            }
            collect_files(root, &path, out);
        } else if file_type.is_file() {
            if ignored_file(&name) {
                continue;
            }
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            let Ok(relative) = path.strip_prefix(&root.path) else {
                continue;
            };
            out.push(CorpusFile {
                path: join_virtual(root.id, relative),
                display: join_virtual(0, relative),
                size: metadata.len(),
                modified: modified_ms(&metadata),
                ext: extension(&path),
                source: if root.local() { "local" } else { "linked" }.to_string(),
                link_id: root.id,
                readonly: !root.local(),
                status: None,
                error: None,
                absolute: path,
            });
        }
    }
}

/// 目录不可用时保留其旧索引：返回这些根目录的虚拟前缀。
pub fn unavailable_prefixes(cfg: &Config, store: &Store) -> Vec<String> {
    roots(cfg, store)
        .into_iter()
        .filter(|root| !root.local() && !root.path.is_dir())
        .map(|root| linked_prefix(root.id))
        .collect()
}

/// 预检语料：文件数、总大小、超大文件。
pub fn scan(cfg: &Config, store: &Store) -> CorpusScan {
    let files = list_files(cfg, store);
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

/// 统计所有可用根目录的文件数。
pub fn count_files(cfg: &Config, store: &Store) -> usize {
    list_files(cfg, store).len()
}

/// 规范化用户选择/粘贴的目录路径：去掉 Windows 的 `\\?\` 前缀。
pub fn normalize_dir(path: &Path) -> PathBuf {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = canonical.display().to_string();
    let text = text
        .strip_prefix(r"\\?\")
        .or_else(|| text.strip_prefix(r"\??\"))
        .unwrap_or(&text)
        .to_string();
    PathBuf::from(text)
}

/// 两个目录是否相等或互相包含。
pub fn overlaps(a: &Path, b: &Path) -> bool {
    let a = normalize_dir(a).to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let b = normalize_dir(b).to_string_lossy().replace('/', "\\").to_ascii_lowercase();
    let a = a.trim_end_matches('\\').to_string();
    let b = b.trim_end_matches('\\').to_string();
    a == b || a.starts_with(&format!("{b}\\")) || b.starts_with(&format!("{a}\\"))
}

fn ignored_dir(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    IGNORE_DIRS.contains(&lower.as_str())
}

fn ignored_file(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    name.starts_with("~$")
        || lower == "thumbs.db"
        || lower == "desktop.ini"
        || lower.starts_with("milora.db")
        || lower.ends_with(".tmp")
        || lower.ends_with(".temp")
        || lower.ends_with(".swp")
        || name.ends_with('~')
}

fn modified_ms(metadata: &std::fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_local_and_linked_paths() {
        assert_eq!(
            split("docs/a.pdf"),
            Some((0, PathBuf::from("docs").join("a.pdf")))
        );
        assert_eq!(
            split("_linked_/3/docs/a.pdf"),
            Some((3, PathBuf::from("docs").join("a.pdf")))
        );
        // 反斜杠也要能识别。
        assert_eq!(
            split(r"_linked_\7\a.md"),
            Some((7, PathBuf::from("a.md")))
        );
        assert!(split("").is_none());
        assert!(split("../etc/passwd").is_none());
        assert!(split("_linked_/x/a.md").is_none());
        assert!(split("_linked_/3").is_none());
        assert!(split("C:/Windows/a.md").is_none());
    }

    #[test]
    fn builds_virtual_paths() {
        assert_eq!(join_virtual(0, Path::new("docs").join("a.pdf").as_path()), "docs/a.pdf");
        assert_eq!(
            join_virtual(12, Path::new("docs").join("a.pdf").as_path()),
            "_linked_/12/docs/a.pdf"
        );
        assert_eq!(linked_prefix(5), "_linked_/5/");
    }

    #[test]
    fn filters_temp_and_hidden_names() {
        assert!(ignored_dir(".git"));
        assert!(ignored_dir("node_modules"));
        assert!(ignored_dir("target"));
        assert!(!ignored_dir("docs"));
        assert!(ignored_file("~$报价.docx"));
        assert!(ignored_file("notes.tmp"));
        assert!(ignored_file("Thumbs.db"));
        assert!(!ignored_file("合同.pdf"));
    }

    #[test]
    fn detects_overlapping_directories() {
        let base = std::env::temp_dir().join(format!("milora-corpus-{}", std::process::id()));
        let child = base.join("sub");
        std::fs::create_dir_all(&child).unwrap();
        assert!(overlaps(&base, &child));
        assert!(overlaps(&child, &base));
        assert!(overlaps(&base, &base));
        let other = std::env::temp_dir().join(format!("milora-corpus-other-{}", std::process::id()));
        std::fs::create_dir_all(&other).unwrap();
        assert!(!overlaps(&base, &other));
        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&other);
    }
}
