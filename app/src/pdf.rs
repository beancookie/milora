//! 扫描版 PDF 的离线识别：文字层交给 `pdf-inspector`，缺文字的页用
//! `firecrawl-pdfium` 渲染成图片后复用 [`crate::ocr`]（rusto-rs）。
//!
//! 整个过程不联网，页面图片只在内存里，不落盘。PDFium 在运行时用 `libloading`
//! 加载（`models/pdfium/<平台>/` 或 `PDFIUM_LIB_PATH`），编译期不下载任何东西。
//!
//! PDFium 是单线程的，`firecrawl-pdfium` 用一把进程级互斥锁串行化所有调用；
//! 因此这里只需加载一次文档，逐页渲染 → 编码 PNG → OCR，用完即释放。

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use firecrawl_pdfium::{Pdfium, PixelFormat, RenderConfig, RenderedPage};

use crate::config::Config;
use crate::convert::ConvertError;

/// 当前平台的 PDFium 子目录名（`models/pdfium/<dir>/`）。
pub const PLATFORM_DIR: &str = if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
    "win-x64"
} else if cfg!(all(target_os = "windows", target_arch = "aarch64")) {
    "win-arm64"
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "linux-x64"
} else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
    "linux-arm64"
} else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
    "mac-arm64"
} else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
    "mac-x64"
} else {
    "unknown"
};

/// 动态库文件名。
pub const LIB_NAME: &str = if cfg!(windows) {
    "pdfium.dll"
} else if cfg!(target_os = "macos") {
    "libpdfium.dylib"
} else {
    "libpdfium.so"
};

/// 单页渲染输出的上限（256 MiB），避免异常页面吃光内存。
const MAX_PAGE_BYTES: u64 = 256 * 1024 * 1024;

/// 当前平台在 `models/pdfium/` 下的库文件候选路径（可能不存在）。
pub fn platform_lib(cfg: &Config) -> PathBuf {
    cfg.pdfium_dir().join(PLATFORM_DIR).join(LIB_NAME)
}

/// PDF 识别所需配置（由转换层按文件传入）。
pub struct Settings<'a> {
    /// OCR 模型目录。
    pub ocr_dir: &'a Path,
    /// 渲染分辨率。
    pub dpi: f32,
    /// 单文件最多识别的页数；`0` 表示不限制。
    pub max_pages: usize,
    /// 显式指定的 PDFium 库；`None` 时走系统发现链。
    pub pdfium_lib: Option<&'a Path>,
}

static PDFIUM: OnceLock<Pdfium> = OnceLock::new();

/// 加载（或复用）PDFium。失败不缓存，补齐库文件后下一次调用可重试。
fn pdfium(lib: Option<&Path>) -> Result<Pdfium, firecrawl_pdfium::Error> {
    if let Some(existing) = PDFIUM.get() {
        return Ok(*existing);
    }
    let loaded = match lib {
        Some(path) => Pdfium::load_from_path(path)?,
        None => Pdfium::load()?,
    };
    let _ = PDFIUM.set(loaded);
    Ok(*PDFIUM.get().expect("PDFium 刚初始化"))
}

/// 把 PDF 转成派生 Markdown：文字页用抽取结果，缺文字页交给 OCR。
///
/// `on_page(done, total)` 在每识别完一页后调用，用于刷新界面进度。
pub fn convert(
    bytes: &[u8],
    name: &str,
    settings: &Settings<'_>,
    cancel: &AtomicBool,
    on_page: &mut dyn FnMut(usize, usize),
) -> Result<String, ConvertError> {
    // 1. 逐页抽取文字层并判定哪些页需要 OCR（此阶段不渲染）。
    let extraction = pdf_inspector::extract_pages_markdown_mem(bytes, None).map_err(map_pdf_error)?;
    let total = extraction.pages.len();
    if total == 0 {
        return Err(ConvertError::PdfCorrupt);
    }
    if settings.max_pages > 0 && total > settings.max_pages {
        return Err(ConvertError::PdfTooManyPages);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(ConvertError::Cancelled);
    }

    // `pages_needing_ocr` 是 1-based、已排序；`PageMarkdown.page` 是 0-based。
    let ocr_pages = &extraction.pages_needing_ocr;
    if ocr_pages.is_empty() {
        return Ok(assemble(name, &extraction.pages, &HashMap::new(), total));
    }

    if !crate::ocr::ready(settings.ocr_dir) {
        return Err(ConvertError::PdfOcrMissing);
    }
    let pdfium = pdfium(settings.pdfium_lib).map_err(map_render_error)?;

    let document = pdfium
        .load_document(bytes.to_vec(), None)
        .map_err(map_render_error)?;
    // 表单字段尽量一起渲染；不支持时忽略，不影响正文。
    let _ = document.enable_form_rendering();
    let config = RenderConfig::new()
        .dpi(settings.dpi)
        .pixel_format(PixelFormat::Bgra8)
        .max_output_bytes(MAX_PAGE_BYTES);

    let mut texts: HashMap<u32, String> = HashMap::new();
    let mut render_failed = false;
    let mut done = 0usize;
    let total_ocr = ocr_pages.len();

    // 2. 逐页渲染 + OCR。坏页跳过，不拖垮整本。
    for &page_no in ocr_pages {
        if cancel.load(Ordering::Relaxed) {
            return Err(ConvertError::Cancelled);
        }
        let page = match document.page(page_no as usize - 1) {
            Ok(page) => page,
            Err(_) => {
                render_failed = true;
                done += 1;
                on_page(done, total_ocr);
                continue;
            }
        };
        let rendered = match page.render(&config) {
            Ok(rendered) => rendered,
            Err(_) => {
                render_failed = true;
                done += 1;
                on_page(done, total_ocr);
                continue;
            }
        };
        drop(page);
        if let Some(text) = ocr_page(settings, &rendered)? {
            texts.insert(page_no, text);
        }
        done += 1;
        on_page(done, total_ocr);
    }

    if texts.is_empty() {
        return Err(if render_failed {
            ConvertError::PdfOcrFailed
        } else {
            ConvertError::PdfOcrEmpty
        });
    }
    Ok(assemble(name, &extraction.pages, &texts, total))
}

/// 渲染一页并识别；空白页返回 `None`。
fn ocr_page(settings: &Settings<'_>, page: &RenderedPage) -> Result<Option<String>, ConvertError> {
    let png = encode_png(page)?;
    match crate::ocr::recognize(settings.ocr_dir, &png) {
        Ok(text) => Ok(Some(text.text)),
        Err(crate::ocr::OcrError::Empty) => Ok(None),
        Err(crate::ocr::OcrError::Missing) => Err(ConvertError::PdfOcrMissing),
        Err(_) => Err(ConvertError::PdfOcrFailed),
    }
}

/// 把渲染出的位图编码成 RGB PNG（rusto 只接受已编码图片）。
fn encode_png(page: &RenderedPage) -> Result<Vec<u8>, ConvertError> {
    let width = page.width();
    let height = page.height();
    // `to_rgba8` 已处理 stride 和 BGRA/灰度等格式，这里只丢掉 alpha。
    let rgba = page.to_rgba8();
    let mut rgb = Vec::with_capacity(width as usize * height as usize * 3);
    for pixel in rgba.chunks_exact(4) {
        rgb.push(pixel[0]);
        rgb.push(pixel[1]);
        rgb.push(pixel[2]);
    }
    let image =
        image::RgbImage::from_raw(width, height, rgb).ok_or(ConvertError::PdfOcrFailed)?;
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|_| ConvertError::PdfOcrFailed)?;
    Ok(cursor.into_inner())
}

/// 按页拼接派生 Markdown；没有文字的页直接跳过。
fn assemble(
    name: &str,
    pages: &[pdf_inspector::PageMarkdown],
    texts: &HashMap<u32, String>,
    total: usize,
) -> String {
    let ocr_count = pages.iter().filter(|page| page.needs_ocr).count();
    let text_count = total.saturating_sub(ocr_count);
    let mut out = String::new();
    out.push_str(&format!("# {name}\n\n"));
    out.push_str(&format!(
        "> PDF · {total} 页 · 文字层 {text_count} 页 · OCR {ocr_count} 页\n\n"
    ));
    for page in pages {
        let page_no = page.page + 1;
        let body = if page.needs_ocr {
            texts.get(&page_no).map(String::as_str).unwrap_or("")
        } else {
            page.markdown.trim()
        };
        if body.is_empty() {
            continue;
        }
        out.push_str(&format!("## 第 {page_no} 页\n\n{body}\n\n"));
    }
    out
}

fn map_pdf_error(error: pdf_inspector::PdfError) -> ConvertError {
    use pdf_inspector::PdfError;
    match error {
        PdfError::Encrypted => ConvertError::PdfLocked,
        PdfError::Io(_) => ConvertError::Io,
        _ => ConvertError::PdfCorrupt,
    }
}

fn map_render_error(error: firecrawl_pdfium::Error) -> ConvertError {
    use firecrawl_pdfium::Error;
    match error {
        Error::Load(_) | Error::AlreadyLoaded { .. } => ConvertError::PdfOcrMissing,
        Error::Io(_) => ConvertError::Io,
        Error::PasswordRequired | Error::IncorrectPassword | Error::UnsupportedSecurity => {
            ConvertError::PdfLocked
        }
        Error::InvalidPdf | Error::PageLoadFailed { .. } | Error::PageIndexOutOfBounds { .. } => {
            ConvertError::PdfCorrupt
        }
        _ => ConvertError::PdfOcrFailed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_paths_are_known() {
        assert_ne!(PLATFORM_DIR, "");
        assert!(LIB_NAME.contains("pdfium"));
    }

    #[test]
    fn cancellation_stops_before_ocr() {
        let bytes = scanned_pdf();
        let settings = Settings {
            ocr_dir: Path::new("."),
            dpi: 96.0,
            max_pages: 0,
            pdfium_lib: None,
        };
        let cancel = AtomicBool::new(true);
        let result = convert(&bytes, "scan.pdf", &settings, &cancel, &mut |_, _| {});
        assert!(matches!(result, Err(ConvertError::Cancelled)));
    }

    /// 单页纯图片 PDF（无文字层），用于触发 OCR 分支。
    fn scanned_pdf() -> Vec<u8> {
        let content = b"q 200 0 0 200 0 0 cm /Im0 Do Q";
        let mut image = Vec::new();
        image.extend_from_slice(
            b"<< /Type /XObject /Subtype /Image /Width 8 /Height 8 /ColorSpace /DeviceRGB \
              /BitsPerComponent 8 /Length 192 >>\nstream\n",
        );
        image.extend(std::iter::repeat(0xEE).take(8 * 8 * 3));
        image.extend_from_slice(b"\nendstream");
        let objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] \
              /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>"
                .to_vec(),
            image,
            format!("<< /Length {} >>\nstream\n", content.len())
                .into_bytes()
                .into_iter()
                .chain(content.iter().copied())
                .chain(b"\nendstream".iter().copied())
                .collect(),
        ];
        let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for offset in offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .as_bytes(),
        );
        out
    }
}
