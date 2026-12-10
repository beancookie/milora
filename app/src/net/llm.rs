//! llama-server 的 HTTP 接口：健康检查、模型信息、SSE 解析。

use anyhow::{Context, Result};
use futures::{Stream, StreamExt};
use serde_json::{Value, json};

#[derive(Debug, Clone, Default)]
pub struct ChatChunk {
    pub content: String,
    pub reasoning: String,
    pub done: bool,
}

impl ChatChunk {
    pub fn is_empty(&self) -> bool {
        self.content.is_empty() && self.reasoning.is_empty() && !self.done
    }
}

#[derive(Debug, Clone, Default)]
pub struct LlmInfo {
    pub model: String,
    pub n_ctx: Option<u64>,
}

fn client() -> reqwest::Client {
    reqwest::Client::new()
}

/// `GET /health`。
pub async fn healthy(base: &str) -> bool {
    let url = format!("{base}/health");
    match client()
        .get(&url)
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await
    {
        Ok(response) if response.status().is_success() => {
            let value: Value = response.json().await.unwrap_or(Value::Null);
            value.get("status").and_then(Value::as_str) == Some("ok")
        }
        _ => false,
    }
}

/// 同时读 `/props` 和 `/v1/models`，拿到实际加载的模型和上下文长度。
pub async fn info(base: &str) -> Result<LlmInfo> {
    let props: Value = client()
        .get(format!("{base}/props"))
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
        .context("连接 llama-server 失败")?
        .error_for_status()?
        .json()
        .await
        .context("解析 /props 失败")?;

    let n_ctx = props
        .pointer("/default_generation_settings/n_ctx")
        .and_then(Value::as_u64);

    let models = match client()
        .get(format!("{base}/v1/models"))
        .timeout(std::time::Duration::from_secs(4))
        .send()
        .await
    {
        Ok(response) => response.json::<Value>().await.unwrap_or(Value::Null),
        Err(_) => Value::Null,
    };
    let model = models
        .pointer("/data/0/id")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    Ok(LlmInfo { model, n_ctx })
}

/// 组装对话请求体。
///
/// `chat_template_kwargs.enable_thinking = false` 让 Qwen3.5 跳过思考阶段：0.8B 模型
/// 的思考很容易吃满 `max_tokens`，导致正文为空。`cache_prompt` 复用重复的系统提示词。
pub fn chat_body(model: &str, messages: Vec<Value>, max_tokens: u32) -> Value {
    json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
        "temperature": 0.2,
        "top_p": 0.9,
        "repeat_penalty": 1.05,
        "max_tokens": max_tokens,
        "cache_prompt": true,
        "chat_template_kwargs": { "enable_thinking": false },
    })
}

/// `POST /v1/chat/completions`，返回 SSE 事件流。
pub async fn chat_stream(
    base: &str,
    body: Value,
) -> Result<impl Stream<Item = Result<ChatChunk, String>> + use<>> {
    let response = client()
        .post(format!("{base}/v1/chat/completions"))
        .json(&body)
        .send()
        .await
        .context("发起对话请求失败")?;

    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        anyhow::bail!("llama-server 返回 HTTP {status}：{}", truncate(&text, 300));
    }

    Ok(sse_stream(response))
}

/// 把 SSE 字节流解码成 `ChatChunk`。
pub fn sse_stream(
    response: reqwest::Response,
) -> impl Stream<Item = Result<ChatChunk, String>> + 'static {
    type Boxed = futures::stream::BoxStream<'static, reqwest::Result<Vec<u8>>>;

    struct State {
        stream: Boxed,
        buffer: String,
        finished: bool,
    }

    let state = State {
        stream: response
            .bytes_stream()
            .map(|chunk| chunk.map(|bytes| bytes.to_vec()))
            .boxed(),
        buffer: String::new(),
        finished: false,
    };

    futures::stream::unfold(state, |mut state| async move {
        loop {
            match next_event(&mut state.buffer) {
                Some(SseEvent::Done) => {
                    state.finished = true;
                }
                Some(SseEvent::Data(payload)) => {
                    if let Some(chunk) = parse_chunk(&payload) {
                        if !chunk.is_empty() {
                            return Some((Ok(chunk), state));
                        }
                    }
                }
                Some(SseEvent::Ignore) => {}
                None => {
                    if state.finished {
                        return None;
                    }
                    match state.stream.next().await {
                        Some(Ok(bytes)) => {
                            state.buffer.push_str(&String::from_utf8_lossy(&bytes));
                        }
                        Some(Err(error)) => {
                            return Some((Err(format!("流中断：{error}")), state));
                        }
                        None => {
                            // 流结束：丢掉没有换行结尾的残留内容。
                            state.finished = true;
                            state.buffer.clear();
                        }
                    }
                }
            }
        }
    })
}

enum SseEvent {
    Data(String),
    Done,
    Ignore,
}

fn next_event(buffer: &mut String) -> Option<SseEvent> {
    let position = buffer.find('\n')?;
    let line = buffer[..position].trim_end_matches('\r').to_string();
    buffer.drain(..=position);

    let line = line.trim();
    if line.is_empty() || line.starts_with(':') {
        return Some(SseEvent::Ignore);
    }
    let Some(data) = line.strip_prefix("data:") else {
        return Some(SseEvent::Ignore);
    };
    let data = data.trim();
    if data == "[DONE]" {
        Some(SseEvent::Done)
    } else if data.is_empty() {
        Some(SseEvent::Ignore)
    } else {
        Some(SseEvent::Data(data.to_string()))
    }
}

fn parse_chunk(payload: &str) -> Option<ChatChunk> {
    let value: Value = serde_json::from_str(payload).ok()?;
    if value.get("error").is_some() {
        return None;
    }
    let choice = value.pointer("/choices/0")?;
    let delta = choice.get("delta");
    let text = |key: &str| {
        delta
            .and_then(|delta| delta.get(key))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let done = choice
        .get("finish_reason")
        .map(|reason| !reason.is_null())
        .unwrap_or(false);

    Some(ChatChunk {
        content: text("content"),
        reasoning: text("reasoning_content"),
        done,
    })
}

fn truncate(text: &str, limit: usize) -> String {
    let mut out: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_and_reasoning() {
        let chunk = parse_chunk(
            r#"{"choices":[{"delta":{"content":"你好","reasoning_content":"想一想"},"finish_reason":null}]}"#,
        )
        .unwrap();
        assert_eq!(chunk.content, "你好");
        assert_eq!(chunk.reasoning, "想一想");
        assert!(!chunk.done);
    }

    #[test]
    fn marks_done_on_finish_reason() {
        let chunk = parse_chunk(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#).unwrap();
        assert!(chunk.done);
    }

    #[test]
    fn next_event_handles_partial_lines() {
        let mut buffer = String::from("data: {\"a\":1}\n");
        assert!(matches!(next_event(&mut buffer), Some(SseEvent::Data(_))));
        buffer.push_str("data: [DO");
        assert!(next_event(&mut buffer).is_none());
        buffer.push_str("NE]\n");
        assert!(matches!(next_event(&mut buffer), Some(SseEvent::Done)));
    }

    #[test]
    fn chat_body_disables_thinking() {
        let body = chat_body("m", Vec::new(), 512);
        assert_eq!(body["chat_template_kwargs"]["enable_thinking"], false);
        assert_eq!(body["stream"], true);
    }
}
