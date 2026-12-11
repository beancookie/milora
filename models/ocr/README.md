# OCR 模型（PP-OCRv6 Small）

Milora 的图片识别使用 [RustO!](https://github.com/byrizki/rusto-rs) 纯 Rust 引擎，
模型为 PaddleOCR PP-OCRv6 Small，支持中文和英文。

| 文件 | 用途 | 大小 |
|---|---|---|
| `det.mnn` | 文字检测 | 9.85 MB |
| `rec.mnn` | 文字识别 | 21.18 MB |
| `dict.txt` | 识别字典（18708 个字符） | 74.9 KB |

## 来源

- 模型：<https://huggingface.co/byrizki/rusto-models/tree/main/ppocrv6-small>
- 上游项目：PaddleOCR / RapidOCR
- 引擎：`rusto-rs` 0.4.1（MIT），纯 Rust 推理，不需要 C++ 运行时或 DLL

## 许可

模型来自 PaddleOCR，遵循其上游发布许可（Apache-2.0）。随仓库分发仅用于本应用的
离线图片文字识别。

## 校验

```text
fbcd3bd844e95c4f262b080b45ba0e8c5f498807c8e69c049d83f195d598584b  det.mnn
b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d  dict.txt
dc13dbe52e7eabc20f597cd02ddde1d283b68f1c8f3386f16f2b7d3835579f2d  rec.mnn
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
