# OCR 模型（PP-OCRv6 Tiny）

Milora 的图片识别使用 [RustO!](https://github.com/byrizki/rusto-rs) 纯 Rust 引擎，
模型为 PaddleOCR PP-OCRv6 Tiny，支持中文和英文。

| 文件 | 用途 | 大小 |
|---|---|---|
| `det.mnn` | 文字检测 | 1.75 MB |
| `rec.mnn` | 文字识别 | 4.46 MB |
| `dict.txt` | 识别字典（6904 个字符） | 27 KB |

## 来源

- 模型：<https://huggingface.co/byrizki/rusto-models/tree/main/ppocrv6-tiny>
- 上游项目：PaddleOCR / RapidOCR
- 引擎：`rusto-rs` 0.4.1（MIT），纯 Rust 推理，不需要 C++ 运行时或 DLL

## 许可

模型来自 PaddleOCR，遵循其上游发布许可（Apache-2.0）。随仓库分发仅用于本应用的
离线图片文字识别。

## 校验

```text
7d5badf4799718dbe17113b29d75ffcf37e90fc575fcba4e7b7dd1cb641508a1  det.mnn
c5cbe34ef40c29c4df07ed012bf96569cb69a2d2a01a07027e9f13cb832bd9cd  dict.txt
539ad7adcdc2bc92d824903eba323b19205d1091ef7c2f1c119daf7fcfb5d285  rec.mnn
```

Windows PowerShell 校验：

```powershell
Get-FileHash models\ocr\*.mnn, models\ocr\dict.txt -Algorithm SHA256
```

## 说明

- 模型随应用分发，clone 后开箱即用，全程离线；
- 删除或缺少任一文件时，图片会记录为 `ocrMissing`，不会被删除，补回模型后下次
  增量索引会自动重试；
- 首次识别后引擎常驻，内存占用约增加 200–300 MB。
