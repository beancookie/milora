//! Web 配置页：字段元数据、校验与 sqlite 持久化。
//!
//! 优先级：`settings` 表的 `config.*` > `kb.toml` > 内置默认。保存只写 sqlite，
//! 「恢复默认」删除对应的覆盖行，让字段回落到 `kb.toml` / 内置默认。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::config::{self, Config};
use crate::i18n::{Lang, tr};
use crate::models::Registry;
use crate::state::{Hot, Shared};

/// 字段类型，前端据此渲染输入控件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Path,
    OptionalPath,
    File,
    Number,
    Bool,
    Port,
}

/// 单个配置项的元数据。
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub key: &'static str,
    pub group: &'static str,
    pub kind: Kind,
    pub optional: bool,
    pub restart: bool,
    pub min: Option<i64>,
    pub max: Option<i64>,
    /// 路径选择框类型：`dir` / `exe` / `dll` / `json`。
    pub pick: Option<&'static str>,
}

const fn mk(
    key: &'static str,
    group: &'static str,
    kind: Kind,
    optional: bool,
    restart: bool,
    min: Option<i64>,
    max: Option<i64>,
    pick: Option<&'static str>,
) -> Field {
    Field {
        key,
        group,
        kind,
        optional,
        restart,
        min,
        max,
        pick,
    }
}

pub const GROUPS: &[&str] = &["paths", "files", "ports", "index", "pdf"];

pub const FIELDS: &[Field] = &[
    mk(
        "kb_dir",
        "paths",
        Kind::Path,
        false,
        true,
        None,
        None,
        Some("dir"),
    ),
    mk(
        "index_dir",
        "paths",
        Kind::Path,
        false,
        true,
        None,
        None,
        Some("dir"),
    ),
    mk(
        "data_dir",
        "paths",
        Kind::Path,
        false,
        true,
        None,
        None,
        Some("dir"),
    ),
    mk(
        "models_dir",
        "paths",
        Kind::Path,
        false,
        true,
        None,
        None,
        Some("dir"),
    ),
    mk(
        "log_dir",
        "paths",
        Kind::Path,
        false,
        true,
        None,
        None,
        Some("dir"),
    ),
    mk(
        "models_json",
        "files",
        Kind::File,
        false,
        true,
        None,
        None,
        Some("json"),
    ),
    mk(
        "xerj_exe",
        "files",
        Kind::File,
        false,
        true,
        None,
        None,
        Some("exe"),
    ),
    mk(
        "llama_server_exe",
        "files",
        Kind::File,
        false,
        true,
        None,
        None,
        Some("exe"),
    ),
    mk(
        "facts_model_dir",
        "files",
        Kind::OptionalPath,
        true,
        true,
        None,
        None,
        Some("dir"),
    ),
    mk(
        "pdfium_lib",
        "files",
        Kind::OptionalPath,
        true,
        true,
        None,
        None,
        Some("dll"),
    ),
    mk(
        "web_port",
        "ports",
        Kind::Port,
        false,
        true,
        Some(1024),
        Some(65535),
        None,
    ),
    mk(
        "xerj_port",
        "ports",
        Kind::Port,
        false,
        true,
        Some(1024),
        Some(65535),
        None,
    ),
    mk(
        "llm_port",
        "ports",
        Kind::Port,
        false,
        true,
        Some(1024),
        Some(65535),
        None,
    ),
    mk(
        "index_prefix",
        "index",
        Kind::Text,
        false,
        true,
        None,
        None,
        None,
    ),
    mk(
        "threads",
        "index",
        Kind::Number,
        false,
        true,
        Some(1),
        Some(128),
        None,
    ),
    mk(
        "top_k",
        "index",
        Kind::Number,
        false,
        false,
        Some(1),
        Some(20),
        None,
    ),
    mk(
        "snippet_chars",
        "index",
        Kind::Number,
        false,
        false,
        Some(100),
        Some(8000),
        None,
    ),
    mk(
        "history_limit",
        "index",
        Kind::Number,
        false,
        false,
        Some(0),
        Some(50),
        None,
    ),
    mk("pdf_ocr", "pdf", Kind::Bool, false, false, None, None, None),
    mk(
        "pdf_ocr_dpi",
        "pdf",
        Kind::Number,
        false,
        false,
        Some(96),
        Some(300),
        None,
    ),
    mk(
        "pdf_ocr_max_pages",
        "pdf",
        Kind::Number,
        false,
        false,
        Some(0),
        Some(10000),
        None,
    ),
];

#[derive(Debug, Deserialize)]
pub struct SaveRequest {
    #[serde(default)]
    pub values: Map<String, Value>,
}

#[derive(Debug, Deserialize)]
pub struct ResetRequest {
    #[serde(default)]
    pub keys: Option<Vec<String>>,
}

#[derive(Debug)]
pub struct ConfigError {
    pub errors: BTreeMap<String, String>,
}

impl ConfigError {
    fn new() -> Self {
        Self {
            errors: BTreeMap::new(),
        }
    }

    fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }
}

pub fn view(shared: &Shared) -> Value {
    let root = shared.cfg.root.clone();
    let base = config::load(root.clone());
    let overrides = shared.store.settings_with_prefix("config.");
    let effective = config::load_with_overrides(root.clone(), &overrides);
    let toml = config::read_pairs(&root.join("kb.toml"));
    let custom: HashSet<&str> = overrides
        .iter()
        .filter_map(|(key, _)| key.strip_prefix("config."))
        .collect();
    let pending = pending_restart(shared, &effective);

    let groups: Vec<Value> = GROUPS
        .iter()
        .map(|group| {
            let fields: Vec<Value> = FIELDS
                .iter()
                .filter(|field| field.group == *group)
                .map(|field| field_view(field, &effective, &base, &custom, &toml, &pending))
                .collect();
            json!({ "id": group, "fields": fields })
        })
        .collect();

    json!({
        "ok": true,
        "root": root.display().to_string(),
        "db": shared.cfg.db_path().display().to_string(),
        "degraded": shared.store.degraded(),
        "groups": groups,
        "pending_restart": pending,
    })
}

fn field_view(
    field: &Field,
    effective: &Config,
    base: &Config,
    custom: &HashSet<&str>,
    toml: &HashMap<String, String>,
    pending: &[String],
) -> Value {
    let value = config::value_text(effective, field.key);
    let fallback = config::value_text(base, field.key);
    let source = if custom.contains(field.key) {
        "custom"
    } else if toml.contains_key(field.key) {
        "toml"
    } else {
        "default"
    };
    json!({
        "key": field.key,
        "group": field.group,
        "kind": kind_name(field.kind),
        "optional": field.optional,
        "restart": field.restart,
        "min": field.min,
        "max": field.max,
        "pick": field.pick,
        "value": typed(field, &value),
        "fallback": typed(field, &fallback),
        "overridden": custom.contains(field.key),
        "source": source,
        "pending": pending.iter().any(|key| key == field.key),
    })
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Text => "text",
        Kind::Path => "path",
        Kind::OptionalPath => "path",
        Kind::File => "file",
        Kind::Number => "number",
        Kind::Bool => "bool",
        Kind::Port => "port",
    }
}

fn typed(field: &Field, text: &str) -> Value {
    match field.kind {
        Kind::Bool => Value::Bool(text == "true"),
        Kind::Number | Kind::Port => {
            if let Ok(number) = text.parse::<i64>() {
                return Value::from(number);
            }
            text.parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map(Value::Number)
                .unwrap_or(Value::Null)
        }
        _ => {
            if text.is_empty() && field.optional {
                Value::Null
            } else {
                Value::String(text.to_string())
            }
        }
    }
}

/// 当前运行配置与 sqlite 中最新值不一致的重启项。
pub fn pending_restart(shared: &Shared, effective: &Config) -> Vec<String> {
    FIELDS
        .iter()
        .filter(|field| field.restart)
        .filter(|field| {
            config::value_text(effective, field.key) != config::value_text(&shared.cfg, field.key)
        })
        .map(|field| field.key.to_string())
        .collect()
}

/// 保存一组配置值；返回写入的键和需要重启的键。
pub fn save(shared: &Shared, values: &Map<String, Value>) -> Result<Value, ConfigError> {
    let lang = shared.inner().lang;
    let root = shared.cfg.root.clone();
    let overrides = shared.store.settings_with_prefix("config.");
    let before = config::load_with_overrides(root.clone(), &overrides);

    let mut error = ConfigError::new();
    let mut keys: Vec<&str> = values.keys().map(String::as_str).collect();
    keys.sort_by_key(|key| order_key(key));
    let mut raw_items: Vec<(String, String)> = Vec::new();

    for key in keys {
        let Some(field) = FIELDS.iter().find(|field| field.key == key) else {
            error
                .errors
                .insert(key.to_string(), tr(lang, "未知配置项", "Unknown setting"));
            continue;
        };
        match normalize(field, &values[key], lang) {
            Ok(raw) => raw_items.push((format!("config.{key}"), raw)),
            Err(message) => {
                error.errors.insert(key.to_string(), message);
            }
        }
    }

    if !error.is_empty() {
        return Err(error);
    }

    // 合并已有覆盖值，重新按 `data_dir` → `index_dir` 的顺序解析一遍。
    let mut merged: HashMap<String, String> = overrides.into_iter().collect();
    for (key, value) in &raw_items {
        merged.insert(key.clone(), value.clone());
    }
    let merged: Vec<(String, String)> = merged.into_iter().collect();
    let draft = config::load_with_overrides(root, &merged);

    let validation = validate(shared, &draft, lang);
    if !validation.is_empty() {
        return Err(ConfigError { errors: validation });
    }

    if !raw_items.is_empty()
        && let Err(message) = shared.store.set_settings(&raw_items)
    {
        let mut error = ConfigError::new();
        error.errors.insert(
            "_".into(),
            tr(
                lang,
                format!("写入数据库失败：{message}"),
                format!("Failed to write settings: {message}"),
            ),
        );
        return Err(error);
    }

    shared.set_hot(Hot::from_config(&draft));
    sync_if_hot_changed(shared, &before, &draft);

    Ok(json!({
        "ok": true,
        "applied": raw_items.iter().map(|(key, _)| key.trim_start_matches("config.").to_string()).collect::<Vec<_>>(),
        "pending_restart": pending_restart(shared, &draft),
    }))
}

/// 删除覆盖值；`keys` 为空表示全部恢复默认。
pub fn reset(shared: &Shared, keys: Option<&[String]>) -> Result<Value, ConfigError> {
    let lang = shared.inner().lang;
    let root = shared.cfg.root.clone();
    let overrides = shared.store.settings_with_prefix("config.");
    let before = config::load_with_overrides(root.clone(), &overrides);

    let mut error = ConfigError::new();
    let remove: Vec<String> = match keys {
        None => overrides.iter().map(|(key, _)| key.clone()).collect(),
        Some(keys) => {
            let mut wanted = HashSet::new();
            for key in keys {
                if FIELDS.iter().any(|field| field.key == key) {
                    wanted.insert(format!("config.{key}"));
                } else {
                    error
                        .errors
                        .insert(key.clone(), tr(lang, "未知配置项", "Unknown setting"));
                }
            }
            overrides
                .iter()
                .filter(|(key, _)| wanted.contains(key))
                .map(|(key, _)| key.clone())
                .collect()
        }
    };

    if !error.is_empty() {
        return Err(error);
    }

    if !remove.is_empty()
        && let Err(message) = shared.store.remove_settings(&remove)
    {
        let mut error = ConfigError::new();
        error.errors.insert(
            "_".into(),
            tr(
                lang,
                format!("删除数据库配置失败：{message}"),
                format!("Failed to delete settings: {message}"),
            ),
        );
        return Err(error);
    }

    let overrides = shared.store.settings_with_prefix("config.");
    let effective = config::load_with_overrides(root, &overrides);
    shared.set_hot(Hot::from_config(&effective));
    sync_if_hot_changed(shared, &before, &effective);

    Ok(json!({
        "ok": true,
        "reset": remove.iter().map(|key| key.trim_start_matches("config.").to_string()).collect::<Vec<_>>(),
        "pending_restart": pending_restart(shared, &effective),
    }))
}

fn order_key(key: &str) -> u8 {
    match key {
        "data_dir" => 0,
        "index_dir" => 1,
        _ => 2,
    }
}

fn normalize(field: &Field, value: &Value, lang: Lang) -> Result<String, String> {
    match field.kind {
        Kind::Bool => value
            .as_bool()
            .or_else(|| value.as_str().and_then(config::parse_flag))
            .map(|flag| flag.to_string())
            .ok_or_else(|| tr(lang, "需要是 true 或 false", "Must be true or false")),
        Kind::Number | Kind::Port => {
            let number = value
                .as_f64()
                .or_else(|| value.as_str().and_then(|text| text.trim().parse().ok()))
                .ok_or_else(|| tr(lang, "需要是数字", "Must be a number"))?;
            let rounded = number.round();
            if (number - rounded).abs() > f64::EPSILON {
                return Err(tr(lang, "需要是整数", "Must be a whole number"));
            }
            let number = rounded as i64;
            if let Some(min) = field.min
                && number < min
            {
                return Err(tr(
                    lang,
                    format!("不能小于 {min}"),
                    format!("Must be at least {min}"),
                ));
            }
            if let Some(max) = field.max
                && number > max
            {
                return Err(tr(
                    lang,
                    format!("不能大于 {max}"),
                    format!("Must be at most {max}"),
                ));
            }
            Ok(number.to_string())
        }
        _ => {
            let text = value
                .as_str()
                .ok_or_else(|| tr(lang, "需要是文本", "Must be text"))?
                .trim()
                .to_string();
            if text.is_empty() && !field.optional {
                return Err(tr(lang, "不能为空", "Cannot be empty"));
            }
            if text.chars().count() > 1024 {
                return Err(tr(lang, "内容过长", "Value is too long"));
            }
            if text.chars().any(|ch| ch == '\0' || ch.is_control()) {
                return Err(tr(lang, "包含非法字符", "Contains invalid characters"));
            }
            Ok(text)
        }
    }
}

fn validate(shared: &Shared, draft: &Config, lang: Lang) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();

    if !valid_prefix(&draft.index_prefix) {
        errors.insert(
            "index_prefix".into(),
            tr(
                lang,
                "只能使用字母、数字、下划线和连字符，长度 1–32",
                "Use only letters, digits, underscore, and hyphen (1–32 characters)",
            ),
        );
    }

    let mut ports: HashMap<u16, &str> = HashMap::new();
    for (key, port) in [
        ("web_port", draft.web_port),
        ("xerj_port", draft.xerj_port),
        ("llm_port", draft.llm_port),
    ] {
        if let Some(other) = ports.insert(port, key) {
            errors.insert(
                key.into(),
                tr(lang, "端口不能和其他服务重复", "Port must be unique"),
            );
            errors.insert(
                other.into(),
                tr(lang, "端口不能和其他服务重复", "Port must be unique"),
            );
        }
    }
    if u32::from(draft.xerj_port) + 2 > u32::from(u16::MAX) {
        errors.insert(
            "xerj_port".into(),
            tr(
                lang,
                "端口过大，xerj 还需要占用后面两个端口",
                "Port is too high; xerj also needs the next two ports",
            ),
        );
    }

    if draft.web_port != shared.cfg.web_port
        && std::net::TcpListener::bind(("127.0.0.1", draft.web_port)).is_err()
    {
        errors.insert(
            "web_port".into(),
            tr(
                lang,
                "端口已被其他程序占用",
                "Port is already in use by another program",
            ),
        );
    }

    if draft.root.starts_with(&draft.kb_dir) {
        errors.insert(
            "kb_dir".into(),
            tr(
                lang,
                "知识库目录不能是程序目录或它的上级",
                "The knowledge base folder cannot be the app folder or its parent",
            ),
        );
    }
    for (key, path) in [
        ("index_dir", &draft.index_dir),
        ("data_dir", &draft.data_dir),
        ("models_dir", &draft.models_dir),
    ] {
        if path.starts_with(&draft.kb_dir) {
            errors.insert(
                key.into(),
                tr(
                    lang,
                    "不能放在知识库目录内部，否则会被当成资料索引",
                    "Cannot be inside the knowledge base folder; it would be indexed as documents",
                ),
            );
        }
    }

    if !draft.registry_path.is_file() {
        errors.insert(
            "models_json".into(),
            tr(
                lang,
                "找不到模型注册表文件",
                "Model registry file not found",
            ),
        );
    } else if let Err(error) = Registry::load(&draft.registry_path) {
        errors.insert(
            "models_json".into(),
            tr(
                lang,
                format!("模型注册表无法解析：{error:#}"),
                format!("Cannot parse model registry: {error:#}"),
            ),
        );
    }
    if !draft.xerj_exe.is_file() {
        errors.insert(
            "xerj_exe".into(),
            tr(lang, "找不到 xerj.exe", "xerj.exe not found"),
        );
    }
    if !draft.llama_server_exe.is_file() {
        errors.insert(
            "llama_server_exe".into(),
            tr(
                lang,
                "找不到 llama-server.exe",
                "llama-server.exe not found",
            ),
        );
    }
    if let Some(path) = &draft.facts_model_dir
        && !path.is_dir()
    {
        errors.insert(
            "facts_model_dir".into(),
            tr(lang, "目录不存在", "Folder does not exist"),
        );
    }
    if let Some(path) = &draft.pdfium_lib {
        let exists = if path.is_dir() {
            path.join(crate::pdf::LIB_NAME).is_file()
        } else {
            path.is_file()
        };
        if !exists {
            errors.insert(
                "pdfium_lib".into(),
                tr(lang, "找不到 PDFium 动态库", "PDFium library not found"),
            );
        }
    }

    errors
}

pub fn valid_prefix(prefix: &str) -> bool {
    let len = prefix.chars().count();
    (1..=32).contains(&len)
        && prefix
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn sync_if_hot_changed(shared: &Shared, before: &Config, after: &Config) {
    let before = Hot::from_config(before);
    let after = Hot::from_config(after);
    let changed = before.pdf_ocr != after.pdf_ocr
        || before.pdf_ocr_dpi != after.pdf_ocr_dpi
        || before.pdf_ocr_max_pages != after.pdf_ocr_max_pages;
    if !changed {
        return;
    }
    if crate::corpus::list_files(&shared.cfg, &shared.store).is_empty() {
        return;
    }
    // 让转换阶段用上新参数；索引进行中时会合并为一次补跑。
    crate::index::request_sync(shared.clone());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_index_prefix() {
        assert!(valid_prefix("kb"));
        assert!(valid_prefix("kb-2026_v2"));
        assert!(!valid_prefix(""));
        assert!(!valid_prefix("kb/2026"));
        assert!(!valid_prefix(&"a".repeat(33)));
    }

    #[test]
    fn normalize_rejects_fractional_and_out_of_range() {
        let port = FIELDS.iter().find(|field| field.key == "web_port").unwrap();
        assert!(normalize(port, &json!(17600), Lang::Zh).is_ok());
        assert!(normalize(port, &json!(80), Lang::Zh).is_err());
        assert!(normalize(port, &json!(17600.5), Lang::Zh).is_err());

        let top_k = FIELDS.iter().find(|field| field.key == "top_k").unwrap();
        assert!(normalize(top_k, &json!(5), Lang::Zh).is_ok());
        assert!(normalize(top_k, &json!(0), Lang::Zh).is_err());
        assert!(normalize(top_k, &json!(100), Lang::Zh).is_err());
    }

    #[test]
    fn normalize_accepts_optional_empty_path() {
        let field = FIELDS
            .iter()
            .find(|field| field.key == "facts_model_dir")
            .unwrap();
        assert_eq!(
            normalize(field, &json!(""), Lang::Zh).unwrap(),
            String::new()
        );
        assert!(normalize(field, &json!(null), Lang::Zh).is_err());
    }

    #[test]
    fn overrides_are_applied_in_order() {
        let root = std::env::temp_dir().join(format!("milora-settings-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let overrides = vec![
            ("config.index_dir".to_string(), "custom-md".to_string()),
            ("config.data_dir".to_string(), "custom-data".to_string()),
            ("config.top_k".to_string(), "7".to_string()),
        ];
        let cfg = config::load_with_overrides(root.clone(), &overrides);
        assert_eq!(cfg.data_dir, root.join("custom-data"));
        assert_eq!(cfg.index_dir, root.join("custom-md"));
        assert_eq!(cfg.top_k, 7);
        let _ = std::fs::remove_dir_all(root);
    }
}
