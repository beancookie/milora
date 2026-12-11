//! 图片文字识别（OCR）：纯 Rust 引擎，PP-OCRv6 Small 模型。
//!
//! 模型固定放在 `models/ocr/`，由 `det.mnn`、`rec.mnn`、`dict.txt` 三个文件组成。
//! 引擎按需懒加载并常驻；模型缺失时返回 [`OcrError::Missing`]，绝不联网下载。
//!
//! 识别在后台索引的转换阶段执行（`convert::sync`），所以这里是同步阻塞接口，
//! 调用方必须放在 `spawn_blocking` 里，避免占用异步运行时线程。

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use rusto::{
    DetectTextResult, EngineError, ImageSource, InitializeConfig, OcrRunOptions,
    OutputGranularity, RustO,
};

/// 支持 OCR 的图片扩展名。
pub const IMAGE_EXT: &[&str] = &[
    "png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff", "ico",
];

/// 模型目录里的固定文件名。
pub const DET: &str = "det.mnn";
pub const REC: &str = "rec.mnn";
pub const DICT: &str = "dict.txt";

/// 模型名称，写进派生 Markdown 的来源说明。
pub const MODEL_NAME: &str = "PP-OCRv6 Small";

/// 判断扩展名是否走 OCR。
pub fn is_image(ext: &str) -> bool {
    IMAGE_EXT.iter().any(|item| item.eq_ignore_ascii_case(ext))
}

/// 模型文件名（自检用）。
pub fn model_files(dir: &Path) -> [PathBuf; 3] {
    [dir.join(DET), dir.join(REC), dir.join(DICT)]
}

/// 识别失败的原因，供转换层映射成错误码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OcrError {
    /// 模型文件缺失。
    Missing,
    /// 图片无法解码。
    Decode,
    /// 引擎初始化或推理失败。
    Engine,
    /// 图片里没有识别到文字。
    Empty,
}

/// 一次识别的结果。
#[derive(Debug, Clone)]
pub struct OcrText {
    /// 按阅读顺序拼接的正文，行之间用 `\n` 分隔。
    pub text: String,
    /// 识别到的行数。
    pub lines: usize,
}

/// 全局引擎；首次识别时加载，之后常驻。
static ENGINE: OnceLock<Mutex<Option<RustO>>> = OnceLock::new();

/// 模型是否齐全。
pub fn ready(dir: &Path) -> bool {
    model_files(dir).iter().all(|path| path.is_file())
}

/// 把识别结果包装成派生 Markdown。
pub fn to_markdown(name: &str, text: &OcrText) -> String {
    let title = if name.trim().is_empty() {
        "图片"
    } else {
        name.trim()
    };
    format!(
        "# {title}\n\n> OCR · {MODEL_NAME} · {} 行\n\n{}\n",
        text.lines,
        text.text.trim()
    )
}

fn ensure_engine(dir: &Path) -> Result<(), OcrError> {
    let cell = ENGINE.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock().map_err(|_| OcrError::Engine)?;
    if guard.is_some() {
        return Ok(());
    }
    rusto::init();
    let mut config = InitializeConfig::ppv6(dir.join(DET), dir.join(REC), dir.join(DICT));
    // 和 llama-server 共用 CPU：识别并发控制在 2 路，避免把本机占满。
    config.rec.rec_workers = Some(2);
    config.rec.max_rec_workers = 2;
    let engine = RustO::initialize(config).map_err(|_| OcrError::Engine)?;
    *guard = Some(engine);
    Ok(())
}

/// 识别一张图片。`dir` 是模型目录（`models/ocr`）。
pub fn recognize(dir: &Path, bytes: &[u8]) -> Result<OcrText, OcrError> {
    if !ready(dir) {
        return Err(OcrError::Missing);
    }
    ensure_engine(dir)?;

    let cell = ENGINE.get().ok_or(OcrError::Engine)?;
    let mut guard = cell.lock().map_err(|_| OcrError::Engine)?;
    let engine = guard.as_mut().ok_or(OcrError::Engine)?;

    let options = OcrRunOptions::new()
        .with_auto_unwarp(false)
        .with_layout_reading(false)
        .with_orientation_detection(false)
        .with_line_classification(false)
        .with_output(OutputGranularity::Lines);

    let result = engine
        .detect_text(&ImageSource::Bytes(bytes.to_vec()), &options)
        .map_err(|error| match error {
            EngineError::ImageError(_) => OcrError::Decode,
            _ => OcrError::Engine,
        })?;

    let raw = match result {
        DetectTextResult::Structured(items) => items
            .iter()
            .map(|item| item.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        DetectTextResult::Spatial(text) => text,
    };

    let text = normalize(&raw);
    if text.is_empty() {
        return Err(OcrError::Empty);
    }
    let lines = text.lines().count();
    Ok(OcrText { text, lines })
}

/// 去掉空行和相邻重复行，便于检索与展示。
fn normalize(raw: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if out.last().is_some_and(|last| *last == line) {
            continue;
        }
        out.push(line);
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_extensions_are_case_insensitive() {
        assert!(is_image("PNG"));
        assert!(is_image("jpeg"));
        assert!(!is_image("pdf"));
        assert!(!is_image("svg"));
    }

    #[test]
    fn normalizes_blank_and_duplicate_lines() {
        assert_eq!(normalize("  第一行 \n\n第一行\n第二行\n"), "第一行\n第二行");
        assert_eq!(normalize("\n \n"), "");
    }

    #[test]
    fn markdown_has_title_and_source_note() {
        let text = OcrText {
            text: "合同金额".into(),
            lines: 1,
        };
        let md = to_markdown("截图.png", &text);
        assert!(md.starts_with("# 截图.png"));
        assert!(md.contains("> OCR"));
        assert!(md.contains("合同金额"));
    }

    #[test]
    fn missing_models_are_reported_without_downloading() {
        let dir = std::env::temp_dir().join(format!("milora-ocr-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!ready(&dir));
        assert_eq!(
            recognize(&dir, b"not an image").unwrap_err(),
            OcrError::Missing
        );
    }
}
