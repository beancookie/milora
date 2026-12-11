//! 流式问答：检索 → 拼提示词 → SSE 生成。
//!
//! HTTP 处理器开一个任务调用 [`run`]，通过频道把事件推给 SSE 响应。

use std::time::Instant;

use futures::StreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc::Sender;

use crate::i18n::tr;
use crate::net::{llm, xerj};
use crate::rag::prompt::{self, Passage};
use crate::state::Shared;

const MAX_TOKENS: u32 = 1024;

#[derive(Debug, Deserialize)]
pub struct ChatRequest {
    pub question: String,
    /// 会话 ID；为空时服务端新建一个会话。
    #[serde(default)]
    pub session_id: Option<String>,
}

/// 会话标题：取第一个问题（去掉换行），最多 40 个字符。
pub fn title_of(question: &str) -> String {
    let title: String = question
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.chars().count() <= 40 {
        title
    } else {
        let truncated: String = title.chars().take(40).collect();
        format!("{truncated}…")
    }
}

/// 一次问答推给前端的事件。
pub enum Event {
    Session {
        id: String,
        title: String,
    },
    Sources(Vec<Value>),
    /// 生成阶段提示：`retrieving` / `retrieved` / `generating` / `streaming`。
    Status {
        phase: &'static str,
        detail: Value,
    },
    Delta {
        content: String,
        reasoning: String,
    },
    Done {
        stats: Value,
    },
    Error(String),
}

impl Event {
    pub fn into_sse(self) -> axum::response::sse::Event {
        use axum::response::sse::Event as SseEvent;
        match self {
            Event::Session { id, title } => SseEvent::default()
                .event("session")
                .data(json!({ "id": id, "title": title }).to_string()),
            Event::Sources(hits) => SseEvent::default()
                .event("sources")
                .data(json!(hits).to_string()),
            Event::Status { phase, detail } => SseEvent::default()
                .event("status")
                .data(json!({ "phase": phase, "detail": detail }).to_string()),
            Event::Delta { content, reasoning } => SseEvent::default()
                .event("delta")
                .data(json!({ "content": content, "reasoning": reasoning }).to_string()),
            Event::Done { stats } => SseEvent::default()
                .event("done")
                .data(json!({ "stats": stats }).to_string()),
            Event::Error(message) => SseEvent::default()
                .event("error")
                .data(json!({ "message": message }).to_string()),
        }
    }
}

/// 完整问答流程。所有错误都通过 `error` 事件回到前端，不做纯聊天兜底。
pub async fn run(state: Shared, req: ChatRequest, tx: Sender<Event>) {
    let cfg = state.cfg.clone();
    let hot = state.hot();
    let lang = state.inner().lang;
    let question = req.question.trim().to_string();
    if question.is_empty() {
        let _ = tx
            .send(Event::Error(tr(
                lang,
                "问题是空的",
                "The question is empty",
            )))
            .await;
        return;
    }

    // 先检查所有耗时服务的就绪状态，再决定是否创建会话，避免空会话和列表闪烁。
    let (switching, llama_ok, xerj_loaded, model) = {
        let inner = state.inner();
        (
            inner.switching.is_some(),
            inner.llama_ok,
            inner.xerj_loaded,
            inner
                .current
                .clone()
                .or_else(|| Some(state.registry.default_id()))
                .filter(|id| !id.is_empty()),
        )
    };
    if switching {
        let _ = tx
            .send(Event::Error(tr(
                lang,
                "正在切换模型，请稍候",
                "A model switch is in progress; please wait",
            )))
            .await;
        return;
    }
    if !llama_ok {
        let _ = tx
            .send(Event::Error(tr(
                lang,
                "llama-server 未就绪，等待启动完成",
                "llama-server is not ready yet, please wait for it to finish starting",
            )))
            .await;
        return;
    }
    let Some(model) = model else {
        let _ = tx
            .send(Event::Error(tr(
                lang,
                "没有可用模型",
                "No model is available",
            )))
            .await;
        return;
    };
    if !xerj_loaded {
        let _ = tx
            .send(Event::Error(tr(
                lang,
                "检索服务正在启动，请稍候",
                "The search service is starting; please wait",
            )))
            .await;
        return;
    }
    if !crate::index::index_present(&cfg) {
        let _ = tx
            .send(Event::Error(tr(
                lang,
                "知识库索引尚未就绪，请先导入资料并等待索引完成",
                "The knowledge base index is not ready. Import documents and wait for indexing to finish.",
            )))
            .await;
        return;
    }

    // 已有会话直接复用；新会话等检索成功后再创建。
    let existing = req
        .session_id
        .as_deref()
        .filter(|id| !id.is_empty())
        .filter(|id| state.store.chat_exists(id))
        .map(str::to_string);

    // 本轮计时：总耗时从检索前开始，检索耗时单独记录。
    let started = Instant::now();
    let _ = tx
        .send(Event::Status {
            phase: "retrieving",
            detail: json!({}),
        })
        .await;
    let search_started = Instant::now();
    let hits = match xerj::search(&cfg.xerj_base(), &cfg.index_prefix, &question, hot.top_k).await {
        Ok(hits) => hits,
        Err(error) => {
            let _ = tx
                .send(Event::Error(tr(
                    lang,
                    format!("检索不可用：{error:#}"),
                    format!("Retrieval is unavailable: {error:#}"),
                )))
                .await;
            return;
        }
    };
    let retrieval_ms = search_started.elapsed().as_millis() as u64;
    let _ = tx
        .send(Event::Status {
            phase: "retrieved",
            detail: json!({ "hits": hits.len(), "retrieval_ms": retrieval_ms }),
        })
        .await;

    let history = existing
        .as_deref()
        .map(|id| {
            state
                .store
                .chat_history(id, hot.history_limit.saturating_mul(4).max(8))
        })
        .unwrap_or_default();

    let (session_id, created) = match existing {
        Some(id) => (id, false),
        None => (state.store.create_chat(&title_of(&question)), true),
    };
    let title = state
        .store
        .load_chat(&session_id)
        .map(|chat| chat.title)
        .unwrap_or_default();
    if tx
        .send(Event::Session {
            id: session_id.clone(),
            title,
        })
        .await
        .is_err()
    {
        if created {
            state.store.delete_chat(&session_id);
        }
        return;
    }

    let payload: Vec<Value> = hits
        .iter()
        .enumerate()
        .map(|(index, hit)| {
            json!({
                "index": index + 1,
                "title": hit.title,
                "path": hit.path,
                "locator": hit.locator_label(),
                "location": hit.location(),
                "score": hit.score,
                "text": hit.text,
            })
        })
        .collect();
    if tx.send(Event::Sources(payload)).await.is_err() {
        if created {
            state.store.delete_chat(&session_id);
        }
        return;
    }
    let _ = tx
        .send(Event::Status {
            phase: "generating",
            detail: json!({ "passages": hits.len() }),
        })
        .await;

    // 检索成功、即将生成回答，此时才把问题写入历史。
    state.store.append_message(&session_id, "user", &question);

    let passages: Vec<Passage> = hits
        .iter()
        .map(|hit| Passage {
            title: hit.title.clone(),
            path: hit.path.clone(),
            locator: match hit.line_range() {
                Some((start, end)) => match lang {
                    crate::i18n::Lang::Zh => format!("第 {start}-{end} 行"),
                    crate::i18n::Lang::En => format!("lines {start}-{end}"),
                },
                None => hit.locator_label(),
            },
            text: hit.text.clone(),
        })
        .collect();

    let messages = prompt::build_messages(
        &question,
        &passages,
        &history,
        hot.snippet_chars,
        hot.history_limit,
        lang,
    );
    let body = llm::chat_body(&model, messages, MAX_TOKENS);

    let stream = match llm::chat_stream(&cfg.llm_base(), body).await {
        Ok(stream) => stream,
        Err(error) => {
            let _ = tx.send(Event::Error(format!("{error:#}"))).await;
            return;
        }
    };

    let mut answer = String::new();
    let mut first_delta: Option<Instant> = None;
    let mut chunk_stats: Option<llm::ChunkStats> = None;
    let mut stream = Box::pin(stream);
    while let Some(item) = stream.next().await {
        match item {
            Ok(chunk) => {
                if chunk.stats.is_some() {
                    chunk_stats = chunk.stats;
                }
                if !chunk.content.is_empty() {
                    answer.push_str(&chunk.content);
                }
                if !chunk.content.is_empty() || !chunk.reasoning.is_empty() {
                    if first_delta.is_none() {
                        let at = Instant::now();
                        first_delta = Some(at);
                        let ttft = at.saturating_duration_since(started).as_millis() as u64;
                        let _ = tx
                            .send(Event::Status {
                                phase: "streaming",
                                detail: json!({ "ttft_ms": ttft }),
                            })
                            .await;
                    }
                    let event = Event::Delta {
                        content: chunk.content,
                        reasoning: chunk.reasoning,
                    };
                    if tx.send(event).await.is_err() {
                        // 用户停止或断开连接：保留已经生成的部分回答。
                        save_partial(&state, &session_id, &answer, None);
                        return;
                    }
                }
            }
            Err(error) => {
                save_partial(&state, &session_id, &answer, None);
                let _ = tx.send(Event::Error(error)).await;
                return;
            }
        }
    }

    let elapsed_ms = started.elapsed().as_millis() as u64;
    let ttft_ms = first_delta.map(|at| at.saturating_duration_since(started).as_millis() as u64);
    let stats = build_stats(retrieval_ms, elapsed_ms, ttft_ms, chunk_stats.as_ref());
    save_partial(&state, &session_id, &answer, Some(&stats));
    state.store.prune_chats();
    let _ = tx.send(Event::Done { stats }).await;
}

/// 汇总本轮的耗时、速度与 token 用量（缺失项写 `null`，前端显示 `—`）。
fn build_stats(
    retrieval_ms: u64,
    elapsed_ms: u64,
    ttft_ms: Option<u64>,
    chunk: Option<&llm::ChunkStats>,
) -> Value {
    let prompt_tokens = chunk.and_then(|s| s.prompt_tokens.or(s.prompt_n));
    let completion_tokens = chunk.and_then(|s| s.completion_tokens.or(s.predicted_n));
    let total_tokens =
        chunk
            .and_then(|s| s.total_tokens)
            .or_else(|| match (prompt_tokens, completion_tokens) {
                (Some(prompt), Some(completion)) => Some(prompt + completion),
                _ => None,
            });
    let gen_ms = chunk.and_then(|s| s.predicted_ms);
    let output_tps =
        chunk
            .and_then(|s| s.predicted_per_second)
            .or_else(|| match (completion_tokens, gen_ms) {
                (Some(completion), Some(ms)) if ms > 0.0 => Some(completion as f64 * 1000.0 / ms),
                _ => None,
            });
    let prompt_tps = chunk.and_then(|s| s.prompt_per_second).or_else(|| {
        chunk.and_then(|s| match (s.prompt_n, s.prompt_ms) {
            (Some(prompt), Some(ms)) if ms > 0.0 => Some(prompt as f64 * 1000.0 / ms),
            _ => None,
        })
    });
    json!({
        "retrieval_ms": retrieval_ms,
        "elapsed_ms": elapsed_ms,
        "ttft_ms": ttft_ms,
        "prompt_tokens": prompt_tokens,
        "completion_tokens": completion_tokens,
        "total_tokens": total_tokens,
        "gen_ms": gen_ms,
        "output_tps": output_tps,
        "prompt_tps": prompt_tps,
    })
}

fn save_partial(state: &Shared, session_id: &str, answer: &str, stats: Option<&Value>) {
    if answer.trim().is_empty() {
        return;
    }
    state
        .store
        .append_message_with_meta(session_id, "assistant", answer, stats);
    state.store.prune_chats();
}
