//! 模型注册表（`models.json`）与 GGUF 下载。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use serde::Deserialize;
use tokio::io::AsyncWriteExt;

use crate::i18n::Lang;

#[derive(Debug, Clone, Deserialize)]
pub struct Registry {
    pub default: String,
    pub models: Vec<ModelDef>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ModelDef {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub repo: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub size_gb: Option<f64>,
    #[serde(default)]
    pub ctx: Option<u32>,
    #[serde(default)]
    pub note: Option<String>,
    /// 英文描述；缺失时回退到 `note`。
    #[serde(default)]
    pub note_en: Option<String>,
    #[serde(default = "default_true")]
    pub runnable: bool,
}

fn default_true() -> bool {
    true
}

impl Registry {
    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("读取模型注册表失败：{}", path.display()))?;
        let registry: Registry = serde_json::from_str(&text)
            .with_context(|| format!("解析模型注册表失败：{}", path.display()))?;
        if registry.models.is_empty() {
            bail!("模型注册表为空：{}", path.display());
        }
        Ok(registry)
    }

    pub fn find(&self, id: &str) -> Option<&ModelDef> {
        self.models.iter().find(|model| model.id == id)
    }

    /// `models.json` 里没有 `default` 时退回第一个模型。
    pub fn default_id(&self) -> String {
        if self.find(&self.default).is_some() {
            self.default.clone()
        } else {
            self.models
                .first()
                .map(|model| model.id.clone())
                .unwrap_or_default()
        }
    }
}

impl ModelDef {
    /// 模型卡片上的描述，按界面语言挑选。
    pub fn note_for(&self, lang: Lang) -> Option<String> {
        match lang {
            Lang::En => self.note_en.clone().or_else(|| self.note.clone()),
            Lang::Zh => self.note.clone(),
        }
    }

    pub fn gguf_path(&self, models_dir: &Path) -> Option<PathBuf> {
        self.files
            .first()
            .map(|file| models_dir.join(file.trim_end_matches(".part")))
    }

    pub fn installed(&self, models_dir: &Path) -> bool {
        !self.files.is_empty()
            && self
                .files
                .iter()
                .all(|file| models_dir.join(file).is_file())
    }

    pub fn size_bytes(&self) -> u64 {
        self.size_gb
            .map(|gb| (gb * 1024.0 * 1024.0 * 1024.0) as u64)
            .unwrap_or(0)
    }

    /// 按顺序尝试的下载地址：国内 ModelScope 优先，其次 hf-mirror，最后 Hugging Face。
    pub fn download_urls(&self, file: &str) -> Result<Vec<String>> {
        let repo = self
            .repo
            .as_deref()
            .filter(|repo| !repo.is_empty())
            .context("该模型没有配置下载仓库")?;
        Ok(vec![
            format!("https://modelscope.cn/models/{repo}/resolve/master/{file}"),
            format!("https://hf-mirror.com/{repo}/resolve/main/{file}?download=true"),
            format!("https://huggingface.co/{repo}/resolve/main/{file}?download=true"),
        ])
    }
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub percent: f32,
}

/// 依次尝试下载源，返回第一个成功的响应；全部失败时给出最后一个错误。
async fn open_file(
    client: &reqwest::Client,
    model: &ModelDef,
    file: &str,
) -> Result<reqwest::Response> {
    let urls = model.download_urls(file)?;
    let mut last_error = None;
    for url in &urls {
        match client.get(url).send().await {
            Ok(response) if response.status().is_success() => return Ok(response),
            Ok(response) => {
                last_error = Some(anyhow!(
                    "下载 {file} 失败：HTTP {}（{url}）",
                    response.status()
                ));
            }
            Err(error) => {
                last_error = Some(anyhow!("请求失败：{url}（{error}）"));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("没有可用的下载源")))
}

/// 流式下载一个模型，先写 `.part` 再改名，`on_progress` 在每个整百分点变化时触发。
pub async fn download<F, Fut>(
    client: &reqwest::Client,
    model: &ModelDef,
    models_dir: &Path,
    mut on_progress: F,
) -> Result<PathBuf>
where
    F: FnMut(Progress) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    if model.files.is_empty() {
        bail!("模型 {} 没有配置文件", model.id);
    }
    tokio::fs::create_dir_all(models_dir).await.ok();
    let mut last_path = PathBuf::new();
    let mut done_before = 0u64;
    let grand_total = model.size_bytes();

    for file in &model.files {
        let dest = models_dir.join(file);
        let part = models_dir.join(format!("{file}.part"));
        last_path = dest.clone();
        if dest.is_file() {
            continue;
        }

        let response = open_file(client, model, file).await?;

        let total_file = response.content_length().unwrap_or(0);
        let total = if grand_total > 0 {
            grand_total
        } else {
            total_file
        };

        let mut stream = response.bytes_stream();
        let mut out = tokio::fs::File::create(&part)
            .await
            .with_context(|| format!("创建临时文件失败：{}", part.display()))?;

        let mut written = 0u64;
        let mut last_emit: i32 = -1;

        while let Some(chunk) = stream.next().await {
            let chunk = chunk.with_context(|| format!("下载 {file} 中断"))?;
            out.write_all(&chunk).await?;
            written += chunk.len() as u64;

            let done = done_before + written;
            let percent = if total > 0 {
                (done as f64 / total as f64 * 100.0).min(100.0) as f32
            } else {
                0.0
            };
            let percent_floor = percent as i32;
            if percent_floor != last_emit {
                last_emit = percent_floor;
                on_progress(Progress { percent }).await;
            }
        }

        out.flush().await?;
        drop(out);
        tokio::fs::rename(&part, &dest)
            .await
            .with_context(|| format!("重命名失败：{}", part.display()))?;
        done_before += written;
    }

    on_progress(Progress { percent: 100.0 }).await;
    Ok(last_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model() -> ModelDef {
        serde_json::from_str(
            r#"{
                "id": "qwen35-0.8b-q8",
                "name": "Qwen3.5-0.8B · Q8_0",
                "repo": "unsloth/Qwen3.5-0.8B-GGUF",
                "files": ["Qwen3.5-0.8B-Q8_0.gguf"],
                "size_gb": 0.756,
                "ctx": 8192
            }"#,
        )
        .expect("模型配置应可解析")
    }

    #[test]
    fn download_urls_prefer_domestic_source() {
        let urls = model().download_urls("Qwen3.5-0.8B-Q8_0.gguf").unwrap();
        assert_eq!(
            urls[0],
            "https://modelscope.cn/models/unsloth/Qwen3.5-0.8B-GGUF/resolve/master/Qwen3.5-0.8B-Q8_0.gguf"
        );
        assert!(urls[1].starts_with("https://hf-mirror.com/"));
        assert!(urls[2].starts_with("https://huggingface.co/"));
    }
}
