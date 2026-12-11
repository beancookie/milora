//! 项目路径探测与本地配置。
//!
//! 配置优先从项目根目录的 `kb.toml` 读取，缺失时使用内置默认值。
//! 为了避免引入额外的 TOML 依赖，这里实现一个够用的子集：
//! `key = "value"`、`key = value`、`#` 注释、空行。小节标题会被忽略。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

// 端口都选在不常用、且低于 Windows 动态端口范围（49152 起）的区间，避免和
// 本机其他开发服务或临时端口撞车。xerj 会额外占用 +1、+2。
pub const DEFAULT_XERJ_PORT: u16 = 17610;
pub const DEFAULT_LLM_PORT: u16 = 17620;
pub const DEFAULT_WEB_PORT: u16 = 17600;
pub const DEFAULT_INDEX_PREFIX: &str = "kb";

#[derive(Debug, Clone)]
pub struct Config {
    /// 项目根目录（`models.json` 所在目录）。
    pub root: PathBuf,
    /// 待检索的语料目录（原始文档）。
    pub kb_dir: PathBuf,
    /// 派生 Markdown 目录，预览与索引都以它为准。
    pub index_dir: PathBuf,
    /// xerj 数据目录。
    pub data_dir: PathBuf,
    /// GGUF 模型目录。
    pub models_dir: PathBuf,
    /// 日志目录。
    pub log_dir: PathBuf,
    /// `models.json` 路径。
    pub registry_path: PathBuf,
    /// xerj 可执行文件。
    pub xerj_exe: PathBuf,
    /// llama-server 可执行文件。
    pub llama_server_exe: PathBuf,
    /// xerj 查询端口（同时占用 +1、+2）。
    pub xerj_port: u16,
    /// llama-server 端口。
    pub llm_port: u16,
    /// 本地 Web 界面端口。
    pub web_port: u16,
    /// 索引前缀，决定索引名 `kb-*`。
    pub index_prefix: String,
    /// 生成线程数。
    pub threads: usize,
    /// 检索返回的片段数。
    pub top_k: usize,
    /// 单个片段送入提示词的最大字符数。
    pub snippet_chars: usize,
    /// 提示词里保留的历史消息条数。
    pub history_limit: usize,
    /// xerj facts 模型目录，空表示不传 `--facts-model-dir`。
    pub facts_model_dir: Option<PathBuf>,
    /// 是否对扫描版 PDF 执行离线 OCR。
    pub pdf_ocr: bool,
    /// PDF 渲染分辨率（限制在 96–300 DPI）。
    pub pdf_ocr_dpi: f32,
    /// 单个 PDF 最多识别的页数；`0` 表示不限制。
    pub pdf_ocr_max_pages: usize,
    /// 显式指定的 PDFium 动态库路径；`None` 表示按平台自动查找。
    pub pdfium_lib: Option<PathBuf>,
}

impl Config {
    /// 元数据与用户状态数据库，固定放在项目根目录，避免随 `.kb-data\` 一起被删除。
    pub fn db_path(&self) -> PathBuf {
        self.root.join("milora.db")
    }

    pub fn xerj_base(&self) -> String {
        format!("http://127.0.0.1:{}", self.xerj_port)
    }

    pub fn llm_base(&self) -> String {
        format!("http://127.0.0.1:{}", self.llm_port)
    }

    /// OCR 模型目录（`det.mnn`、`rec.mnn`、`dict.txt`）。
    pub fn ocr_dir(&self) -> PathBuf {
        self.models_dir.join("ocr")
    }

    /// PDF 渲染库目录（按平台分子目录）。
    pub fn pdfium_dir(&self) -> PathBuf {
        self.models_dir.join("pdfium")
    }

    /// 当前可用的 PDFium 动态库。
    ///
    /// 顺序：`kb.toml` 的 `pdfium_lib` → 环境变量 `PDFIUM_LIB_PATH` →
    /// `models/pdfium/<平台>/<库名>`。都找不到时返回 `None`，由调用方决定
    /// 是否回退到系统发现链。
    pub fn pdfium_lib(&self) -> Option<PathBuf> {
        if let Some(path) = &self.pdfium_lib {
            let candidate = if path.is_dir() {
                path.join(crate::pdf::LIB_NAME)
            } else {
                path.clone()
            };
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if let Some(value) = std::env::var_os("PDFIUM_LIB_PATH") {
            let path = PathBuf::from(value);
            let candidate = if path.is_dir() {
                path.join(crate::pdf::LIB_NAME)
            } else {
                path
            };
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let candidate = self
            .pdfium_dir()
            .join(crate::pdf::PLATFORM_DIR)
            .join(crate::pdf::LIB_NAME);
        candidate.is_file().then_some(candidate)
    }
}

/// 从可执行文件所在目录、再退到当前目录向上查找 `models.json` 或 `kb` 目录。
///
/// 安装版的快捷方式把“起始位置”设为安装目录，但用户也可能直接从 `release\`
/// 或任意工作目录启动；优先按 exe 位置定位，双击和命令行都更稳。
pub fn find_root() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Some(root) = find_root_from(dir) {
                return root;
            }
        }
    }
    let start = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    find_root_from(&start).unwrap_or(start)
}

fn find_root_from(start: &Path) -> Option<PathBuf> {
    // 从当前目录向上找 `models.json` 或 `kb` 目录，兼容从 `app/` 或项目根启动。
    let mut dir = Some(start);
    while let Some(current) = dir {
        if current.join("models.json").is_file() || current.join("kb").is_dir() {
            return Some(current.to_path_buf());
        }
        dir = current.parent();
    }
    None
}

pub fn load(root: PathBuf) -> Config {
    let raw = read_pairs(&root.join("kb.toml"));
    build(root, &raw)
}

/// 应用 sqlite 里的 `config.*` 覆盖值；顺序保证 `data_dir` 先于 `index_dir`。
///
/// 手工改坏数据库时，非法值会被忽略，继续使用 `kb.toml` / 内置默认。
pub fn load_with_overrides(root: PathBuf, overrides: &[(String, String)]) -> Config {
    let toml = read_pairs(&root.join("kb.toml"));
    let mut cfg = build(root, &toml);
    let mut ordered: Vec<&(String, String)> = overrides.iter().collect();
    ordered.sort_by_key(
        |(key, _)| match key.strip_prefix("config.").unwrap_or(key) {
            "data_dir" => 0,
            "index_dir" => 1,
            _ => 2,
        },
    );
    let has_index_override = overrides
        .iter()
        .any(|(key, _)| key.strip_prefix("config.").unwrap_or(key) == "index_dir");
    for (key, value) in ordered {
        let key = key.strip_prefix("config.").unwrap_or(key);
        let _ = set_raw(&mut cfg, key, value);
    }
    // `index_dir` 的默认值跟着 `data_dir` 走；只改数据目录时也要一起更新。
    if !has_index_override
        && !toml
            .get("index_dir")
            .is_some_and(|value| !value.trim().is_empty())
    {
        cfg.index_dir = cfg.data_dir.join("markdown");
    }
    cfg
}

/// 把单个配置键的字符串值写进 `Config`；供加载覆盖值和网页保存共用。
pub(crate) fn set_raw(cfg: &mut Config, key: &str, raw: &str) -> Result<(), String> {
    let text = raw.trim();
    match key {
        "kb_dir" => cfg.kb_dir = resolve(&cfg.root, text),
        "index_dir" => {
            cfg.index_dir = if text.is_empty() {
                cfg.data_dir.join("markdown")
            } else {
                resolve(&cfg.root, text)
            };
        }
        "data_dir" => cfg.data_dir = resolve(&cfg.root, text),
        "models_dir" => cfg.models_dir = resolve(&cfg.root, text),
        "log_dir" => cfg.log_dir = resolve(&cfg.root, text),
        "models_json" => cfg.registry_path = resolve(&cfg.root, text),
        "xerj_exe" => cfg.xerj_exe = resolve(&cfg.root, text),
        "llama_server_exe" => cfg.llama_server_exe = resolve(&cfg.root, text),
        "facts_model_dir" => {
            cfg.facts_model_dir = if text.is_empty() || text.eq_ignore_ascii_case("none") {
                None
            } else {
                Some(resolve(&cfg.root, text))
            };
        }
        "pdfium_lib" => {
            cfg.pdfium_lib = if text.is_empty() {
                None
            } else {
                Some(resolve(&cfg.root, text))
            };
        }
        "xerj_port" => {
            cfg.xerj_port = text.parse().map_err(|_| "端口需要是数字".to_string())?;
        }
        "llm_port" => {
            cfg.llm_port = text.parse().map_err(|_| "端口需要是数字".to_string())?;
        }
        "web_port" => {
            cfg.web_port = text.parse().map_err(|_| "端口需要是数字".to_string())?;
        }
        "index_prefix" => {
            if text.is_empty() {
                return Err("索引前缀不能为空".into());
            }
            cfg.index_prefix = text.to_string();
        }
        "threads" => {
            let value: usize = text.parse().map_err(|_| "线程数需要是数字".to_string())?;
            if value == 0 {
                return Err("线程数必须大于 0".into());
            }
            cfg.threads = value;
        }
        "top_k" => {
            let value: usize = text.parse().map_err(|_| "片段数需要是数字".to_string())?;
            if value == 0 {
                return Err("片段数必须大于 0".into());
            }
            cfg.top_k = value;
        }
        "snippet_chars" => {
            let value: usize = text.parse().map_err(|_| "字符数需要是数字".to_string())?;
            if value == 0 {
                return Err("字符数必须大于 0".into());
            }
            cfg.snippet_chars = value;
        }
        "history_limit" => {
            cfg.history_limit = text.parse().map_err(|_| "历史条数需要是数字".to_string())?;
        }
        "pdf_ocr" => {
            cfg.pdf_ocr = parse_flag(text).ok_or_else(|| "需要是 true 或 false".to_string())?;
        }
        "pdf_ocr_dpi" => {
            let value: f32 = text.parse().map_err(|_| "DPI 需要是数字".to_string())?;
            cfg.pdf_ocr_dpi = value.clamp(96.0, 300.0);
        }
        "pdf_ocr_max_pages" => {
            cfg.pdf_ocr_max_pages = text.parse().map_err(|_| "页数需要是数字".to_string())?;
        }
        _ => return Err(format!("未知配置项：{key}")),
    }
    Ok(())
}

/// 取单个配置键的可读值，供配置页和“待重启”比较使用。
pub fn value_text(cfg: &Config, key: &str) -> String {
    let path = |value: &Path| value.display().to_string();
    let opt = |value: &Option<PathBuf>| {
        value
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_default()
    };
    match key {
        "kb_dir" => path(&cfg.kb_dir),
        "index_dir" => path(&cfg.index_dir),
        "data_dir" => path(&cfg.data_dir),
        "models_dir" => path(&cfg.models_dir),
        "log_dir" => path(&cfg.log_dir),
        "models_json" => path(&cfg.registry_path),
        "xerj_exe" => path(&cfg.xerj_exe),
        "llama_server_exe" => path(&cfg.llama_server_exe),
        "facts_model_dir" => opt(&cfg.facts_model_dir),
        "pdfium_lib" => opt(&cfg.pdfium_lib),
        "xerj_port" => cfg.xerj_port.to_string(),
        "llm_port" => cfg.llm_port.to_string(),
        "web_port" => cfg.web_port.to_string(),
        "index_prefix" => cfg.index_prefix.clone(),
        "threads" => cfg.threads.to_string(),
        "top_k" => cfg.top_k.to_string(),
        "snippet_chars" => cfg.snippet_chars.to_string(),
        "history_limit" => cfg.history_limit.to_string(),
        "pdf_ocr" => cfg.pdf_ocr.to_string(),
        "pdf_ocr_dpi" => format!("{}", cfg.pdf_ocr_dpi),
        "pdf_ocr_max_pages" => cfg.pdf_ocr_max_pages.to_string(),
        _ => String::new(),
    }
}

fn build(root: PathBuf, raw: &HashMap<String, String>) -> Config {
    let get = |key: &str| raw.get(key).cloned();

    let path_of = |key: &str, default: &str| -> PathBuf {
        let value = get(key).unwrap_or_else(|| default.to_string());
        resolve(&root, &value)
    };

    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);

    let data_dir = path_of("data_dir", ".kb-data");
    let index_dir = match get("index_dir") {
        Some(value) if !value.trim().is_empty() => resolve(&root, &value),
        _ => data_dir.join("markdown"),
    };

    let facts_model_dir = match get("facts_model_dir") {
        Some(value) if value.trim().is_empty() || value == "none" => None,
        Some(value) => Some(resolve(&root, &value)),
        None => home
            .as_ref()
            .map(|home| home.join(".local/share/xerj/model"))
            .filter(|dir| dir.is_dir()),
    };

    let pdfium_lib = match get("pdfium_lib") {
        Some(value) if !value.trim().is_empty() => Some(resolve(&root, &value)),
        _ => None,
    };

    Config {
        kb_dir: path_of("kb_dir", "kb"),
        index_dir,
        data_dir,
        models_dir: path_of("models_dir", "models"),
        log_dir: path_of("log_dir", ".tmp"),
        registry_path: path_of("models_json", "models.json"),
        xerj_exe: path_of(
            "xerj_exe",
            &home
                .as_ref()
                .map(|home| home.join(".local/bin/xerj.exe").display().to_string())
                .unwrap_or_else(|| "xerj.exe".to_string()),
        ),
        llama_server_exe: path_of("llama_server_exe", "tools/llama.cpp/llama-server.exe"),
        xerj_port: number(&get, "xerj_port", DEFAULT_XERJ_PORT as usize) as u16,
        llm_port: number(&get, "llm_port", DEFAULT_LLM_PORT as usize) as u16,
        web_port: number(&get, "web_port", DEFAULT_WEB_PORT as usize) as u16,
        index_prefix: get("index_prefix").unwrap_or_else(|| DEFAULT_INDEX_PREFIX.to_string()),
        threads: number(&get, "threads", 6),
        top_k: number(&get, "top_k", 3),
        snippet_chars: number(&get, "snippet_chars", 800),
        history_limit: number(&get, "history_limit", 6),
        facts_model_dir,
        pdf_ocr: flag(&get, "pdf_ocr", true),
        pdf_ocr_dpi: number(&get, "pdf_ocr_dpi", 180).clamp(96, 300) as f32,
        pdf_ocr_max_pages: count(&get, "pdf_ocr_max_pages", 200),
        pdfium_lib,
        root,
    }
}

fn number(get: &impl Fn(&str) -> Option<String>, key: &str, default: usize) -> usize {
    get(key)
        .and_then(|value| value.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
        .unwrap_or(default)
}

/// 解析布尔开关：`true/false`、`1/0`、`yes/no`、`on/off`。
fn flag(get: &impl Fn(&str) -> Option<String>, key: &str, default: bool) -> bool {
    match get(key) {
        Some(value) => parse_flag(&value).unwrap_or(default),
        None => default,
    }
}

pub(crate) fn parse_flag(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// 解析数量，允许 `0`（表示不限制）。
fn count(get: &impl Fn(&str) -> Option<String>, key: &str, default: usize) -> usize {
    match get(key) {
        Some(value) => value.trim().parse::<usize>().unwrap_or(default),
        None => default,
    }
}

pub(crate) fn resolve(root: &Path, value: &str) -> PathBuf {
    let path = PathBuf::from(value.trim());
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

pub(crate) fn read_pairs(path: &Path) -> HashMap<String, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => parse_pairs(&text),
        Err(_) => HashMap::new(),
    }
}

fn parse_pairs(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    // 兼容 Windows 记事本保存的 UTF-8 BOM，否则第一行的键会被当成未知项。
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('[') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|rest| rest.strip_suffix('"'))
            .unwrap_or(value);
        out.insert(key.trim().to_string(), value.replace("\\\\", "\\"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_skip_bom_comments_and_quotes() {
        let pairs = parse_pairs("\u{feff}pdf_ocr = true\n# 注释\nkb_dir = \"资料\"\n");
        assert_eq!(pairs.get("pdf_ocr").map(String::as_str), Some("true"));
        assert_eq!(pairs.get("kb_dir").map(String::as_str), Some("资料"));
    }

    #[test]
    fn index_dir_follows_overridden_data_dir() {
        let root = std::env::temp_dir().join(format!("milora-config-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("kb.toml"), "").unwrap();

        let overrides = vec![("config.data_dir".to_string(), "D".to_string())];
        let cfg = load_with_overrides(root.clone(), &overrides);
        assert_eq!(cfg.data_dir, root.join("D"));
        assert_eq!(cfg.index_dir, root.join("D").join("markdown"));

        std::fs::write(root.join("kb.toml"), "index_dir = \"fixed\"\n").unwrap();
        let cfg = load_with_overrides(root.clone(), &overrides);
        assert_eq!(cfg.index_dir, root.join("fixed"));

        let _ = std::fs::remove_dir_all(root);
    }
}
