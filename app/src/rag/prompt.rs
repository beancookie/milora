//! RAG 提示词拼装。

use serde_json::{Value, json};

use crate::i18n::Lang;

pub const SYSTEM_PROMPT_ZH: &str = "\
你是 Milora 本地知识库的问答助手。你只能依据系统提供的「资料」回答，不能使用资料以外的知识。

必须遵守的规则：
1. 每条结论后面用方括号编号标注来源，例如 [1] 或 [2][3]，编号就是资料前的序号。
2. 资料里没有相关信息时，只回答「资料中没有提到」，不要猜测、不要补充常识。
3. 不要编造文件名、行号、数字和结论。
4. 用简体中文回答，先给结论，再给必要的解释，保持简短。
5. 多个资料冲突时，指出冲突并分别标注来源。";

pub const SYSTEM_PROMPT_EN: &str = "\
You are the Q&A assistant for the local Milora knowledge base. Answer only from the \"Sources\" supplied by the system; never use outside knowledge.

Rules you must follow:
1. After every claim, cite the source number in square brackets, e.g. [1] or [2][3]; the number is the index in front of each source.
2. If the sources do not contain the information, answer only \"The sources do not mention that\". Do not guess or add common knowledge.
3. Never invent file names, line numbers, figures, or conclusions.
4. Answer in English. State the conclusion first, then only the explanation you need. Keep it short.
5. If sources conflict, say so and cite each side.";

/// 一条检索命中，进入提示词前会截断。
#[derive(Debug, Clone)]
pub struct Passage {
    pub title: String,
    pub path: String,
    pub locator: String,
    pub text: String,
}

impl Passage {
    /// 截断到 `limit` 个字符，保证不切断 UTF-8 边界。
    pub fn snippet(&self, limit: usize) -> String {
        let mut out = String::new();
        for (count, ch) in self.text.chars().enumerate() {
            if count >= limit {
                out.push('…');
                break;
            }
            out.push(ch);
        }
        out.trim().to_string()
    }

    fn render(&self, index: usize, limit: usize, lang: Lang) -> String {
        let location = if self.locator.is_empty() {
            self.path.clone()
        } else {
            match lang {
                Lang::Zh => format!("{}（{}）", self.path, self.locator),
                Lang::En => format!("{} ({})", self.path, self.locator),
            }
        };
        match lang {
            Lang::Zh => format!(
                "[{}] 文件：{}\n标题：{}\n正文：{}",
                index,
                location,
                self.title,
                self.snippet(limit)
            ),
            Lang::En => format!(
                "[{}] File: {}\nTitle: {}\nBody: {}",
                index,
                location,
                self.title,
                self.snippet(limit)
            ),
        }
    }
}

/// 生成 `/v1/chat/completions` 的 `messages` 数组。
pub fn build_messages(
    question: &str,
    passages: &[Passage],
    history: &[(String, String)],
    snippet_chars: usize,
    history_limit: usize,
    lang: Lang,
) -> Vec<Value> {
    let mut system = String::from(match lang {
        Lang::Zh => SYSTEM_PROMPT_ZH,
        Lang::En => SYSTEM_PROMPT_EN,
    });
    system.push_str(match lang {
        Lang::Zh => "\n\n资料：\n",
        Lang::En => "\n\nSources:\n",
    });
    if passages.is_empty() {
        system.push_str(match lang {
            Lang::Zh => "（本次没有检索到任何资料，请直接回答「资料中没有提到」。）",
            Lang::En => "(No sources were retrieved. Answer only \"The sources do not mention that\".)",
        });
    } else {
        for (index, passage) in passages.iter().enumerate() {
            system.push_str(&passage.render(index + 1, snippet_chars, lang));
            system.push_str("\n\n");
        }
    }

    let mut messages = vec![json!({ "role": "system", "content": system })];
    let skip = history.len().saturating_sub(history_limit);
    for (role, content) in history.iter().skip(skip) {
        messages.push(json!({ "role": role, "content": content }));
    }
    messages.push(json!({ "role": "user", "content": question }));
    messages
}

#[cfg(test)]
mod tests {
    use super::*;

    fn passage(text: &str) -> Passage {
        Passage {
            title: "t.md".into(),
            path: "kb/t.md".into(),
            locator: "L3-9".into(),
            text: text.into(),
        }
    }

    #[test]
    fn snippets_respect_char_boundaries() {
        let p = passage("中文片段测试");
        assert_eq!(p.snippet(2), "中文…");
        assert_eq!(p.snippet(99), "中文片段测试");
    }

    #[test]
    fn system_message_carries_numbered_passages() {
        let messages = build_messages("问题", &[passage("正文")], &[], 800, 6, Lang::Zh);
        let system = messages[0]["content"].as_str().unwrap();
        assert!(system.contains("[1] 文件：kb/t.md"));
        assert_eq!(messages.last().unwrap()["content"], "问题");
    }

    #[test]
    fn english_prompt_localizes_sources() {
        let messages = build_messages("q", &[passage("body")], &[], 800, 6, Lang::En);
        let system = messages[0]["content"].as_str().unwrap();
        assert!(system.contains("[1] File: kb/t.md"));
        assert!(system.contains("Answer in English"));
    }
}
