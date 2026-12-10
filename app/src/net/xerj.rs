//! xerj 的 HTTP 接口：健康检查、文档检索、索引信息。

use anyhow::{Context, Result};
use serde_json::{Value, json};

/// 一条检索命中。
#[derive(Debug, Clone, Default)]
pub struct Hit {
    pub score: f64,
    pub text: String,
    pub title: String,
    pub path: String,
    pub locator: String,
    pub start_line: Option<i64>,
    pub end_line: Option<i64>,
}

impl Hit {
    /// 右栏和卡片标题用的位置文本。
    pub fn location(&self) -> String {
        let file = self
            .path
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&self.path)
            .to_string();
        match (self.start_line, self.end_line) {
            (Some(start), Some(end)) if end >= start => format!("{file}:{start}-{end}"),
            _ => {
                let label = self.locator_label();
                if label.is_empty() {
                    file
                } else {
                    format!("{file} · {label}")
                }
            }
        }
    }

    /// CSV 的 `ax_locator` 形如 `r1`，换算成文件行号；其他格式原样返回。
    pub fn locator_label(&self) -> String {
        if let Some(row) = self
            .locator
            .strip_prefix('r')
            .and_then(|value| value.parse::<usize>().ok())
        {
            return format!("第 {} 行", row + 2);
        }
        self.locator.clone()
    }

    pub fn line_range(&self) -> Option<(i64, i64)> {
        match (self.start_line, self.end_line) {
            (Some(start), Some(end)) => Some((start, end)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Facts {
    pub state: String,
}

impl Facts {
    pub fn is_loaded(&self) -> bool {
        self.state == "loaded"
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .unwrap_or_default()
}

/// `GET /_facts`：facts 模型加载状态。连接失败说明 xerj 没起来。
pub async fn facts(base: &str) -> Result<Facts> {
    let url = format!("{base}/_facts");
    let value: Value = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(2500))
        .build()
        .unwrap_or_default()
        .get(&url)
        .send()
        .await
        .with_context(|| format!("连接 xerj 失败：{url}"))?
        .error_for_status()?
        .json()
        .await
        .context("解析 /_facts 响应失败")?;
    let state = value
        .pointer("/model/state")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    Ok(Facts { state })
}

/// `POST /kb-*/_search`：语料已统一为派生 Markdown，只需要查 `body/title/path`。
pub async fn search(base: &str, prefix: &str, query: &str, size: usize) -> Result<Vec<Hit>> {
    let url = format!("{base}/{prefix}-*/_search");
    let body = json!({
        "query": {
            "multi_match": {
                "query": query,
                "fields": ["body", "title", "path"]
            }
        },
        "size": size
    });

    let response = client()
        .post(&url)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("检索请求失败：{url}"))?;

    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("检索失败（HTTP {status}）：{}", tail_chars(&text, 400));
    }

    let value: Value = response.json().await.context("解析检索响应失败")?;
    if let Some(error) = value.get("error") {
        anyhow::bail!("检索失败：{error}");
    }

    Ok(parse_hits(&value))
}

fn parse_hits(value: &Value) -> Vec<Hit> {
    let Some(hits) = value.pointer("/hits/hits").and_then(Value::as_array) else {
        return Vec::new();
    };
    hits.iter()
        .filter_map(|item| {
            let source = item.get("_source")?;
            let body = source
                .get("body")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|text| !text.is_empty());
            let text = match body {
                Some(text) => text.to_string(),
                None => flatten_row(source),
            };
            if text.is_empty() {
                return None;
            }

            let raw_path = source
                .get("path")
                .or_else(|| source.get("ax_path"))
                .and_then(Value::as_str)
                .unwrap_or("");
            // 索引里的路径带派生后缀（`a.pdf.md`），回显时还原成原始文件路径。
            let path = raw_path
                .strip_suffix(".md")
                .unwrap_or(raw_path)
                .to_string();
            let raw_title = source.get("title").and_then(Value::as_str).unwrap_or("");
            let title = raw_title.trim_start_matches('#').trim().to_string();
            let title = if title.is_empty() {
                path.clone()
            } else {
                title
            };

            Some(Hit {
                score: item.get("_score").and_then(Value::as_f64).unwrap_or(0.0),
                text,
                title,
                path,
                locator: source
                    .get("ax_locator")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                start_line: source.get("start_line").and_then(Value::as_i64),
                end_line: source.get("end_line").and_then(Value::as_i64),
            })
        })
        .collect()
}

/// CSV 行没有 `body`：把非 `ax_*` 的标量列拼成一段可读文本。
fn flatten_row(source: &Value) -> String {
    let Some(object) = source.as_object() else {
        return String::new();
    };
    let mut parts = Vec::new();
    for (key, value) in object {
        if key.starts_with("ax_") || key == "body" || key == "title" || key == "path" {
            continue;
        }
        match value {
            Value::String(text) => {
                let text = text.trim();
                if !text.is_empty() && text.chars().count() <= 200 {
                    parts.push(text.to_string());
                }
            }
            Value::Number(number) => parts.push(number.to_string()),
            _ => {}
        }
    }
    parts.join(" · ")
}

fn tail_chars(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    let skip = count - limit;
    text.chars().skip(skip).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hits_and_skips_empty_text() {
        let value: Value = serde_json::from_str(
            r##"{"hits":{"total":{"value":2},"hits":[
                {"_score":1.5,"_source":{"body":"正文","title":"# a","path":"kb/a.md.md","ax_locator":"L1-2","start_line":1,"end_line":2}},
                {"_score":1.0,"_source":{"title":"b.md"}}
            ]}}"##,
        )
        .unwrap();
        let hits = parse_hits(&value);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].location(), "a.md:1-2");
        assert_eq!(hits[0].path, "kb/a.md");
        assert_eq!(hits[0].title, "a");
        assert_eq!(hits[0].score, 1.5);
    }

    #[test]
    fn flattens_csv_rows_without_body() {
        let value: Value = serde_json::from_str(
            r##"{"hits":{"hits":[
                {"_score":2.0,"_source":{"ID":"m1","field":"模型 A","field_2":"Q8_0","field_2_2_2":8192,"ax_locator":"r1","ax_path":"m.csv","path":"m.csv"}}
            ]}}"##,
        )
        .unwrap();
        let hits = parse_hits(&value);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].text.contains("模型 A"));
        assert!(hits[0].text.contains("Q8_0"));
        assert!(hits[0].text.contains("8192"));
        assert!(!hits[0].text.contains("r1"));
        assert_eq!(hits[0].title, "m.csv");
        assert_eq!(hits[0].locator_label(), "第 3 行");
    }
}
