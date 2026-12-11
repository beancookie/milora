# Milora Windows 安装包

按用户安装、免管理员的 Inno Setup 安装器。程序装到
`%LOCALAPPDATA%\Programs\Milora`，数据（`kb\`、`.kb-data\`、`milora.db`）也
留在安装目录，升级和重装都不会碰它们。

## 方案要点

| 项目 | 说明 |
|---|---|
| 安装位置 | `%LOCALAPPDATA%\Programs\Milora`，不需要管理员 |
| 安装包体积 | 约 280 MB（不含 GGUF 模型） |
| GGUF 模型 | **不打包**，首次启动后在界面里按需下载（约 774 MB） |
| xerj | 内置到 `tools\xerj\xerj.exe`，开箱即用 |
| llama.cpp | `tools\llama.cpp\` 整目录，DLL 必须和 exe 同级 |
| PDFium | 只装 `win-x64`，另外三平台库仍保留在仓库 |
| 控制台 | 发布版是 GUI 子系统，不弹黑框；日志写 `.tmp\milora.log` |
| 常驻入口 | 系统托盘图标：左键打开页面；右键菜单可打开目录、重启、退出 |
| 单实例 | 重复启动会唤起已有实例并打开浏览器，不会报端口占用 |

## 构建前准备

1. **Rust GNU 工具链**：仓库使用 `stable-x86_64-pc-windows-gnu`，构建前确保
   MinGW 的 `windres.exe` 在 `PATH` 里（用于把图标嵌进 exe）。
2. **前端样式**：`app/web/styles.css` 已提交；如果改过前端，先在 `app/` 下
   执行 `npm run build`。
3. **xerj**：把现有二进制放到安装包期望的位置：

   ```powershell
   New-Item -ItemType Directory -Force .\tools\xerj | Out-Null
   Copy-Item "$env:USERPROFILE\.local\bin\xerj.exe" .\tools\xerj\xerj.exe -Force
   ```

   `tools/` 已被 `.gitignore` 忽略，这个文件不会进版本库。
4. **Inno Setup 6**：

   ```powershell
   winget install JRSoftware.InnoSetup
   ```

## 构建

```powershell
cd app
cargo build --release

cd ..
$iscc = @(
  "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
  "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
  "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
& $iscc installer\milora.iss
```

产物：`dist\Milora-Setup-0.1.0.exe`。`winget` 默认按用户安装，ISCC 通常在
`%LOCALAPPDATA%\Programs\Inno Setup 6\`。

## 安装包里有什么

```text
Milora\
  milora.exe                 # Web 资源已内嵌，不需要 app\web
  models.json
  kb.toml                    # 安装器只在不存在时写入
  assets\milora.ico
  kb\                        # 空目录，首次启动自动创建
  tools\xerj\xerj.exe
  tools\llama.cpp\...        # llama-server.exe 与全部 DLL
  models\ocr\...             # PP-OCRv6 Small
  models\pdfium\win-x64\pdfium.dll
```

`models\*.gguf` 不在其中。第一次打开界面后，在模型菜单里选择
`Qwen3.5-0.8B · Q8_0` 会触发下载；下载完成后自动启动并切换。

## 首次启动

1. 安装完成后勾选“Launch Milora”，或从开始菜单启动；
2. 浏览器自动打开 `http://127.0.0.1:17600`；
3. 托盘出现 Milora 图标（如果浏览器没弹出，右键托盘 → 打开 Web 页面）；
4. 在模型菜单下载 GGUF，导入或关联资料，等待索引完成即可提问。

## 升级与卸载

- **升级**：直接运行新安装包覆盖安装。程序文件会更新，`kb.toml`、`kb\`、
  `.kb-data\`、`milora.db` 和已下载的模型都会保留。
- **安装前请先退出 Milora**：右键托盘图标 → 退出 Milora。安装器检测到
  运行中的实例会提示先关闭（`AppMutex`）。
- **卸载**：程序文件和 `.tmp\`、`.kb-data\` 会删除；卸载器最后会询问是否
  同时删除 `kb\`、已下载模型和 `milora.db`，选“否”可保留数据。

## 代码签名与 SmartScreen

未签名的 exe / 安装器首次运行可能触发 SmartScreen，`xerj.exe` 和
`llama-server.exe` 也常被杀软误报。正式分发建议：

```powershell
signtool sign /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 `
  /a dist\Milora-Setup-0.1.0.exe
```

自签名证书仍需要用户手动信任，只适合内部测试。

## 重新生成图标

```powershell
python installer\make_icon.py
```

输出 `app\assets\milora.ico`（16/24/32/48/64/128/256 多尺寸）。`app/build.rs`
会在构建时尝试用 `windres` 把它写进 exe；找不到 `windres` 时静默跳过，托盘
和安装器仍会从 `assets\milora.ico` 读取图标。
