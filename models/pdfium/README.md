# PDFium 运行库

Milora 用 PDFium 把扫描版 PDF 的页面栅格化成图片，再交给本地 OCR 模型识别。
这些动态库只在运行时通过 `libloading` 加载，编译阶段不会联网下载任何东西。

- 上游：[bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries)
- 版本：Chromium `160.0.8179.0`（release 标签 `chromium/8179`）
- 许可：BSD-3-Clause（见 `LICENSE` 与 `licenses/`）

## 目录

| 平台 | 文件 |
| --- | --- |
| Windows x64 | `win-x64/pdfium.dll` |
| Linux x64 | `linux-x64/libpdfium.so` |
| macOS Apple Silicon | `mac-arm64/libpdfium.dylib` |
| macOS Intel | `mac-x64/libpdfium.dylib` |

程序按当前平台自动选择：`win-x64`、`win-arm64`、`linux-x64`、`linux-arm64`、
`mac-arm64`、`mac-x64`。目前仓库只附带上表中的四个平台；其他平台需要自行
放置同名文件，或用 `pdfium_lib` / `PDFIUM_LIB_PATH` 指定。

## 校验

```powershell
# 在 models/pdfium 下
Get-FileHash win-x64/pdfium.dll -Algorithm SHA256
# 或 Linux / macOS
sha256sum -c SHA256SUMS
```

`SHA256SUMS` 记录的就是上表四个文件。更新版本时请同时替换文件、`LICENSE`、
`licenses/` 与 `SHA256SUMS`。

## 查找顺序

1. `kb.toml` 里的 `pdfium_lib`
2. 环境变量 `PDFIUM_LIB_PATH`
3. `models/pdfium/<平台>/<库名>`
4. PDFium 自身的系统发现链（例如已安装到系统目录）

前两项可以指向单个文件，也可以指向包含库文件的目录。

## 体积说明

四个平台合计约 31 MB。这些文件直接提交进仓库（不使用 Git LFS），
以便离线克隆后立即可用；代价是仓库体积会随版本更新增长。
