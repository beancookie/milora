//! SQLite 元数据与用户状态。
//!
//! 只保存「目录 / 状态」，不保存文档正文：
//! - `documents`：原始文件与派生 Markdown 的同步状态（替代旧的 manifest）；
//! - `index_runs`：最近一次索引结果（替代 `last-index.json`）；
//! - `settings`：主题、语言、折叠目录等界面偏好；
//! - `chat_sessions` / `chat_messages`：对话历史。
//!
//! 数据库默认在项目根目录的 `milora.db`，**不在**可删除重建的 `.kb-data\` 里。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::Config;

const SCHEMA_VERSION: i64 = 3;
const KEEP_CHATS: usize = 100;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS documents (
  rel_path     TEXT PRIMARY KEY,
  size         INTEGER NOT NULL,
  mtime        INTEGER NOT NULL,
  status       TEXT NOT NULL,
  error_code   TEXT NOT NULL DEFAULT '',
  attempts     INTEGER NOT NULL DEFAULT 0,
  converted_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS index_runs (
  id          INTEGER PRIMARY KEY CHECK (id = 1),
  finished_at INTEGER,
  outcome     TEXT NOT NULL,
  records     INTEGER,
  warnings    TEXT NOT NULL DEFAULT '[]',
  phase       TEXT NOT NULL DEFAULT '',
  fingerprint TEXT
);

CREATE TABLE IF NOT EXISTS settings (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS watch_dirs (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  path       TEXT NOT NULL UNIQUE,
  label      TEXT NOT NULL,
  enabled    INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_sessions (
  id         TEXT PRIMARY KEY,
  title      TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_messages (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id TEXT NOT NULL REFERENCES chat_sessions(id) ON DELETE CASCADE,
  role       TEXT NOT NULL,
  content    TEXT NOT NULL,
  meta       TEXT NOT NULL DEFAULT '',
  created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS chat_messages_session ON chat_messages(session_id, id);
"#;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 原始文件与派生 Markdown 的同步状态。
#[derive(Debug, Clone)]
pub struct DocRow {
    pub rel_path: String,
    pub size: u64,
    pub mtime: u64,
    /// `ok` 或 `failed`。
    pub status: String,
    pub error_code: String,
    pub attempts: i64,
    pub converted_at: u64,
}

impl DocRow {
    pub fn ok(rel_path: impl Into<String>, size: u64, mtime: u64) -> Self {
        Self {
            rel_path: rel_path.into(),
            size,
            mtime,
            status: "ok".into(),
            error_code: String::new(),
            attempts: 0,
            converted_at: now_ms(),
        }
    }

    pub fn failed(rel_path: impl Into<String>, size: u64, mtime: u64, code: &str) -> Self {
        Self {
            rel_path: rel_path.into(),
            size,
            mtime,
            status: "failed".into(),
            error_code: code.into(),
            attempts: 1,
            converted_at: now_ms(),
        }
    }
}

/// 最近一次索引结果。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct IndexRecord {
    pub finished_at: Option<u64>,
    #[serde(default)]
    pub outcome: String,
    pub records: Option<u64>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub fingerprint: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Prefs {
    pub theme: Option<String>,
    pub lang: Option<String>,
    /// `None` 表示用户还没保存过折叠状态。
    pub collapsed: Option<Vec<String>>,
}

/// 用户关联的外部目录。
#[derive(Debug, Clone, Serialize)]
pub struct WatchDir {
    pub id: i64,
    pub path: String,
    pub label: String,
    pub enabled: bool,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatSummary {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
    pub messages: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    pub created_at: u64,
    /// 助手回答的统计（耗时 / 速度 / token），旧消息为空。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stats: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChatDetail {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
    pub messages: Vec<ChatMessage>,
}

pub struct Store {
    conn: Mutex<Connection>,
    fresh: bool,
    degraded: bool,
}

impl Store {
    /// 打开（或创建）数据库。损坏时改名为 `.bak` 后重建；仍然失败则退回内存库。
    pub fn open(path: &Path) -> Self {
        let fresh = !path.exists();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }

        let mut degraded = false;
        let mut conn = match open_conn(path) {
            Ok(conn) => conn,
            Err(_) => {
                // 不要覆盖用户可能还想抢救的文件：改名后重试。
                let backup = PathBuf::from(format!("{}.bak", path.display()));
                let _ = std::fs::remove_file(&backup);
                let _ = std::fs::rename(path, &backup);
                match open_conn(path) {
                    Ok(conn) => conn,
                    Err(_) => {
                        degraded = true;
                        open_memory().expect("in-memory SQLite should always open")
                    }
                }
            }
        };
        if !degraded && init_conn(&mut conn).is_err() {
            degraded = true;
            conn = open_memory().expect("in-memory SQLite should always open");
            let _ = init_conn(&mut conn);
        }

        Self {
            conn: Mutex::new(conn),
            fresh,
            degraded,
        }
    }

    #[cfg(test)]
    pub fn memory() -> Self {
        Self::open(Path::new(":memory:"))
    }

    /// 是否退回了内存库（此时每次启动都会重新全量转换）。
    pub fn degraded(&self) -> bool {
        self.degraded
    }

    /// 首次创建数据库时导入旧的 `last-index.json`，并清理已废弃的清单文件。
    pub fn import_legacy(&self, cfg: &Config) {
        if !self.fresh || self.degraded {
            return;
        }
        let last = cfg.data_dir.join("last-index.json");
        if let Ok(text) = std::fs::read_to_string(&last) {
            if let Ok(record) = serde_json::from_str::<IndexRecord>(&text) {
                let _ = self.save_index(&record);
            }
        }
        for name in [
            "markdown-manifest.json",
            "markdown.ready",
            "index-skip.json",
        ] {
            let _ = std::fs::remove_file(cfg.data_dir.join(name));
        }
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /* ---------- documents ---------- */

    pub fn documents(&self) -> HashMap<String, DocRow> {
        let conn = self.lock();
        let mut out = HashMap::new();
        let Ok(mut stmt) = conn.prepare(
            "SELECT rel_path, size, mtime, status, error_code, attempts, converted_at FROM documents",
        ) else {
            return out;
        };
        let rows = stmt.query_map([], |row| {
            Ok(DocRow {
                rel_path: row.get(0)?,
                size: row.get::<_, i64>(1)? as u64,
                mtime: row.get::<_, i64>(2)? as u64,
                status: row.get(3)?,
                error_code: row.get(4)?,
                attempts: row.get(5)?,
                converted_at: row.get::<_, i64>(6)? as u64,
            })
        });
        if let Ok(rows) = rows {
            for row in rows.flatten() {
                out.insert(row.rel_path.clone(), row);
            }
        }
        out
    }

    pub fn apply_documents(&self, upserts: &[DocRow], deletes: &[String]) -> rusqlite::Result<()> {
        if upserts.is_empty() && deletes.is_empty() {
            return Ok(());
        }
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut insert = tx.prepare(
                "INSERT INTO documents
                   (rel_path, size, mtime, status, error_code, attempts, converted_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(rel_path) DO UPDATE SET
                   size = excluded.size,
                   mtime = excluded.mtime,
                   status = excluded.status,
                   error_code = excluded.error_code,
                   attempts = excluded.attempts,
                   converted_at = excluded.converted_at",
            )?;
            for row in upserts {
                insert.execute(params![
                    row.rel_path,
                    row.size as i64,
                    row.mtime as i64,
                    row.status,
                    row.error_code,
                    row.attempts,
                    row.converted_at as i64,
                ])?;
            }
            let mut delete = tx.prepare("DELETE FROM documents WHERE rel_path = ?1")?;
            for path in deletes {
                delete.execute([path])?;
            }
        }
        tx.commit()
    }

    pub fn upsert_document(&self, row: &DocRow) {
        let _ = self.apply_documents(std::slice::from_ref(row), &[]);
    }

    pub fn remove_all_documents(&self) {
        let _ = self.lock().execute("DELETE FROM documents", []);
    }

    /* ---------- meta ---------- */

    pub fn meta(&self, key: &str) -> Option<String> {
        self.lock()
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_meta(&self, key: &str, value: &str) {
        let _ = self.lock().execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        );
    }

    pub fn remove_meta(&self, key: &str) {
        let _ = self
            .lock()
            .execute("DELETE FROM meta WHERE key = ?1", [key]);
    }

    /* ---------- index_runs ---------- */

    pub fn load_index(&self) -> Option<IndexRecord> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT finished_at, outcome, records, warnings, phase, fingerprint
                 FROM index_runs WHERE id = 1",
                [],
                |row| {
                    Ok((
                        row.get::<_, Option<i64>>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<String>>(5)?,
                    ))
                },
            )
            .optional()
            .ok()
            .flatten()?;
        Some(IndexRecord {
            finished_at: row.0.map(|value| value as u64),
            outcome: row.1,
            records: row.2.map(|value| value as u64),
            warnings: serde_json::from_str(&row.3).unwrap_or_default(),
            phase: row.4,
            fingerprint: row.5,
        })
    }

    pub fn save_index(&self, record: &IndexRecord) -> rusqlite::Result<()> {
        let warnings = serde_json::to_string(&record.warnings).unwrap_or_else(|_| "[]".into());
        self.lock().execute(
            "INSERT INTO index_runs (id, finished_at, outcome, records, warnings, phase, fingerprint)
             VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(id) DO UPDATE SET
               finished_at = excluded.finished_at,
               outcome = excluded.outcome,
               records = excluded.records,
               warnings = excluded.warnings,
               phase = excluded.phase,
               fingerprint = excluded.fingerprint",
            params![
                record.finished_at.map(|value| value as i64),
                record.outcome,
                record.records.map(|value| value as i64),
                warnings,
                record.phase,
                record.fingerprint,
            ],
        )?;
        Ok(())
    }

    /* ---------- settings ---------- */

    pub fn setting(&self, key: &str) -> Option<String> {
        self.lock()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) {
        let _ = self.lock().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        );
    }

    /// 取出某个前缀的设置项，用于应用 `config.*` 覆盖值。
    pub fn settings_with_prefix(&self, prefix: &str) -> Vec<(String, String)> {
        let conn = self.lock();
        let Ok(mut stmt) =
            conn.prepare("SELECT key, value FROM settings WHERE key LIKE ?1 ORDER BY key")
        else {
            return Vec::new();
        };
        let pattern = format!("{prefix}%");
        stmt.query_map([pattern], |row| Ok((row.get(0)?, row.get(1)?)))
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    /// 事务写入多条设置，避免配置页只保存成功一半。
    pub fn set_settings(&self, items: &[(String, String)]) -> rusqlite::Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            )?;
            for (key, value) in items {
                stmt.execute(params![key, value])?;
            }
        }
        tx.commit()
    }

    /// 事务删除多条设置。
    pub fn remove_settings(&self, keys: &[String]) -> rusqlite::Result<()> {
        let mut conn = self.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare("DELETE FROM settings WHERE key = ?1")?;
            for key in keys {
                stmt.execute([key])?;
            }
        }
        tx.commit()
    }

    pub fn prefs(&self) -> Prefs {
        let collapsed = self
            .setting("ui.collapsed")
            .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok());
        Prefs {
            theme: self.setting("ui.theme"),
            lang: self.setting("ui.lang"),
            collapsed,
        }
    }

    /* ---------- watch_dirs ---------- */

    pub fn watch_dirs(&self) -> Vec<WatchDir> {
        let conn = self.lock();
        let Ok(mut stmt) = conn
            .prepare("SELECT id, path, label, enabled, created_at FROM watch_dirs ORDER BY id ASC")
        else {
            return Vec::new();
        };
        let rows = stmt.query_map([], |row| {
            Ok(WatchDir {
                id: row.get(0)?,
                path: row.get(1)?,
                label: row.get(2)?,
                enabled: row.get::<_, i64>(3)? != 0,
                created_at: row.get::<_, i64>(4)? as u64,
            })
        });
        rows.map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn watch_dir_path(&self, id: i64) -> Option<String> {
        self.lock()
            .query_row("SELECT path FROM watch_dirs WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()
            .ok()
            .flatten()
    }

    /// 新增关联目录；`path` 由调用方规范化并保证唯一。
    pub fn add_watch_dir(&self, path: &str, label: &str) -> rusqlite::Result<WatchDir> {
        let created_at = now_ms();
        let conn = self.lock();
        conn.execute(
            "INSERT INTO watch_dirs (path, label, enabled, created_at) VALUES (?1, ?2, 1, ?3)",
            params![path, label, created_at as i64],
        )?;
        Ok(WatchDir {
            id: conn.last_insert_rowid(),
            path: path.to_string(),
            label: label.to_string(),
            enabled: true,
            created_at,
        })
    }

    pub fn remove_watch_dir(&self, id: i64) -> bool {
        self.lock()
            .execute("DELETE FROM watch_dirs WHERE id = ?1", [id])
            .map(|count| count > 0)
            .unwrap_or(false)
    }

    /* ---------- chats ---------- */

    pub fn chat_exists(&self, id: &str) -> bool {
        self.lock()
            .query_row(
                "SELECT 1 FROM chat_sessions WHERE id = ?1",
                [id],
                |_| Ok(()),
            )
            .optional()
            .ok()
            .flatten()
            .is_some()
    }

    pub fn list_chats(&self) -> Vec<ChatSummary> {
        let conn = self.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT s.id, s.title, s.updated_at,
                    (SELECT COUNT(*) FROM chat_messages m WHERE m.session_id = s.id)
             FROM chat_sessions s
             ORDER BY s.updated_at DESC, s.id DESC
             LIMIT ?1",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map([KEEP_CHATS as i64], |row| {
            Ok(ChatSummary {
                id: row.get(0)?,
                title: row.get(1)?,
                updated_at: row.get::<_, i64>(2)? as u64,
                messages: row.get::<_, i64>(3)? as u64,
            })
        });
        rows.map(|rows| rows.flatten().collect())
            .unwrap_or_default()
    }

    pub fn load_chat(&self, id: &str) -> Option<ChatDetail> {
        let conn = self.lock();
        let (title, updated_at) = conn
            .query_row(
                "SELECT title, updated_at FROM chat_sessions WHERE id = ?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64)),
            )
            .optional()
            .ok()
            .flatten()?;
        let mut stmt = conn
            .prepare(
                "SELECT role, content, created_at, meta FROM chat_messages
                 WHERE session_id = ?1 ORDER BY id ASC",
            )
            .ok()?;
        let messages = stmt
            .query_map([id], |row| {
                let meta: String = row.get(3)?;
                let stats = if meta.trim().is_empty() {
                    None
                } else {
                    serde_json::from_str(&meta).ok()
                };
                Ok(ChatMessage {
                    role: row.get(0)?,
                    content: row.get(1)?,
                    created_at: row.get::<_, i64>(2)? as u64,
                    stats,
                })
            })
            .ok()?
            .flatten()
            .collect();
        Some(ChatDetail {
            id: id.to_string(),
            title,
            updated_at,
            messages,
        })
    }

    pub fn create_chat(&self, title: &str) -> String {
        let id = new_id();
        let now = now_ms();
        let _ = self.lock().execute(
            "INSERT INTO chat_sessions (id, title, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?3)",
            params![id, title, now as i64],
        );
        id
    }

    pub fn append_message(&self, session_id: &str, role: &str, content: &str) {
        self.append_message_with_meta(session_id, role, content, None);
    }

    pub fn append_message_with_meta(
        &self,
        session_id: &str,
        role: &str,
        content: &str,
        meta: Option<&Value>,
    ) {
        let now = now_ms();
        let meta_json = meta.map(|value| value.to_string()).unwrap_or_default();
        let Ok(mut conn) = self.conn.lock().map_err(|_| ()) else {
            return;
        };
        let Ok(tx) = conn.transaction() else {
            return;
        };
        let _ = tx.execute(
            "INSERT INTO chat_messages (session_id, role, content, meta, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![session_id, role, content, meta_json, now as i64],
        );
        let _ = tx.execute(
            "UPDATE chat_sessions SET updated_at = ?1 WHERE id = ?2",
            params![now as i64, session_id],
        );
        let _ = tx.commit();
    }

    pub fn chat_history(&self, session_id: &str, limit: usize) -> Vec<(String, String)> {
        let conn = self.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT role, content FROM chat_messages
             WHERE session_id = ?1 ORDER BY id DESC LIMIT ?2",
        ) else {
            return Vec::new();
        };
        let rows = stmt.query_map(params![session_id, limit as i64], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        });
        let mut out: Vec<(String, String)> = rows
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default();
        out.reverse();
        out
    }

    pub fn delete_chat(&self, id: &str) {
        let _ = self
            .lock()
            .execute("DELETE FROM chat_sessions WHERE id = ?1", [id]);
    }

    pub fn prune_chats(&self) {
        let _ = self.lock().execute(
            "DELETE FROM chat_sessions WHERE id NOT IN (
               SELECT id FROM chat_sessions ORDER BY updated_at DESC, id DESC LIMIT ?1
             )",
            [KEEP_CHATS as i64],
        );
    }
}

fn open_conn(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    init_conn(&conn)?;
    Ok(conn)
}

fn open_memory() -> rusqlite::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    init_conn(&conn)?;
    Ok(conn)
}

fn init_conn(conn: &Connection) -> rusqlite::Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    // `journal_mode` 会返回一行结果，用 query_row 读取；内存库返回 "memory"。
    let _: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
    let version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version < SCHEMA_VERSION {
        conn.execute_batch(SCHEMA)?;
        // v3：历史库的 `chat_messages` 可能已存在但缺 `meta` 列，补一次。
        let has_meta = {
            let mut stmt = conn.prepare("PRAGMA table_info(chat_messages)")?;
            let names = stmt.query_map([], |row| row.get::<_, String>(1))?;
            names.flatten().any(|name| name == "meta")
        };
        if !has_meta {
            conn.execute(
                "ALTER TABLE chat_messages ADD COLUMN meta TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    }
    Ok(())
}

fn new_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}", now_ms(), seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_upsert_and_delete() {
        let store = Store::memory();
        let first = DocRow::ok("a.md", 10, 100);
        let second = DocRow::ok("b.md", 20, 200);
        store
            .apply_documents(&[first.clone(), second], &[])
            .unwrap();
        let rows = store.documents();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows["a.md"].size, 10);

        let updated = DocRow::ok("a.md", 11, 101);
        store.apply_documents(&[updated], &["b.md".into()]).unwrap();
        let rows = store.documents();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows["a.md"].size, 11);
        assert!(!rows.contains_key("b.md"));
    }

    #[test]
    fn index_record_roundtrip() {
        let store = Store::memory();
        let record = IndexRecord {
            finished_at: Some(123),
            outcome: "ok".into(),
            records: Some(9),
            warnings: vec!["w".into()],
            phase: "done".into(),
            fingerprint: Some("abc".into()),
        };
        store.save_index(&record).unwrap();
        let loaded = store.load_index().unwrap();
        assert_eq!(loaded.outcome, "ok");
        assert_eq!(loaded.records, Some(9));
        assert_eq!(loaded.warnings, vec!["w"]);
        assert_eq!(loaded.fingerprint.as_deref(), Some("abc"));
    }

    #[test]
    fn chat_crud_and_cascade() {
        let store = Store::memory();
        let id = store.create_chat("hello");
        assert!(store.chat_exists(&id));
        store.append_message(&id, "user", "q");
        let stats = serde_json::json!({ "elapsed_ms": 1000, "output_tps": 42.1 });
        store.append_message_with_meta(&id, "assistant", "a", Some(&stats));
        let chat = store.load_chat(&id).unwrap();
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[1].stats.as_ref().unwrap()["output_tps"], 42.1);
        assert_eq!(store.list_chats().len(), 1);
        assert_eq!(
            store.chat_history(&id, 8),
            vec![
                ("user".to_string(), "q".to_string()),
                ("assistant".to_string(), "a".to_string())
            ]
        );
        store.delete_chat(&id);
        assert!(!store.chat_exists(&id));
        assert!(store.chat_history(&id, 8).is_empty());
    }

    #[test]
    fn prefs_roundtrip() {
        let store = Store::memory();
        assert!(store.prefs().collapsed.is_none());
        store.set_setting("ui.theme", "nord");
        store.set_setting("ui.collapsed", r#"["a","b"]"#);
        let prefs = store.prefs();
        assert_eq!(prefs.theme.as_deref(), Some("nord"));
        assert_eq!(prefs.collapsed.unwrap(), vec!["a", "b"]);
    }

    #[test]
    fn settings_prefix_batch_and_remove() {
        let store = Store::memory();
        store.set_setting("ui.theme", "nord");
        store.set_setting("config.top_k", "3");
        store.set_setting("config.web_port", "17600");
        let items = store.settings_with_prefix("config.");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0, "config.top_k");

        store
            .set_settings(&[
                ("config.top_k".to_string(), "5".to_string()),
                ("config.pdf_ocr".to_string(), "false".to_string()),
            ])
            .unwrap();
        let items = store.settings_with_prefix("config.");
        assert_eq!(items.len(), 3);
        assert_eq!(store.setting("config.top_k").as_deref(), Some("5"));

        store
            .remove_settings(&["config.top_k".to_string(), "config.web_port".to_string()])
            .unwrap();
        let items = store.settings_with_prefix("config.");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].0, "config.pdf_ocr");
        assert_eq!(store.setting("ui.theme").as_deref(), Some("nord"));
    }
}
