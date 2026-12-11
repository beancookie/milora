# Milora 本地知识库

完全离线的本地知识库问答工具：**xerj** 负责文档索引与检索，**llama.cpp** 负责加载 GGUF
模型并生成回答，界面是用 **Rust + axum + Tailwind** 写的本地 Web 应用。三部分都跑在本机，
回答过程不访问网络（只有下载模型时会连接 ModelScope / Hugging Face 镜像）。

界面是中英双语三栏布局：左边是语料、模型和索引日志，中间是流式对话，右边是检索到的原文片段。
回答里的 `[1]`、`[2]` 编号与右栏来源一一对应，点编号可以定位。右上角可以在 6 套皮肤之间切换，
并支持中文 / English 界面切换，两者都会被记住。

## 目录

```
app/                      Rust + axum 本地 Web 应用（唯一入口）
  src/
    main.rs               启动服务、打开浏览器、--selftest、单实例
    tray.rs               Windows 系统托盘（打开页面 / 目录 / 重启 / 退出）
    logging.rs            运行日志与发布版控制台处理
    instance.rs           单实例互斥量
    http/                 路由、SSE、静态资源（rust-embed）
    net/                  xerj / llama-server 的 HTTP 客户端与 SSE 解析
    rag/                  检索、提示词、流式问答
    state.rs              共享状态（进程、模型、下载、索引进度）
    control.rs            模型切换 / 下载编排
    index.rs              调用 xerj autoindex 并上报进度
    convert.rs            文档转 Markdown（anydoc），维护派生目录
    pdf.rs                扫描版 PDF 逐页渲染与 OCR（PDFium + rusto）
    import.rs             导入文本 / 文件 / 目录到 kb\（保留相对路径）
    i18n.rs               中英文案
    models.rs             models.json 与 GGUF 下载
    process.rs            子进程托管
    config.rs             项目根目录与 kb.toml
  web/                    前端源码与构建产物（index.html / library.html / common.js / chat.js / library.js / styles.css）
  assets/milora.ico       应用与托盘图标（installer/make_icon.py 生成）
  build.rs                构建时用 windres 把图标嵌进 exe
  tailwind.css            Tailwind + daisyUI 源样式
  package.json            Tailwind 构建脚本
kb/                       示例语料：项目说明、架构、FAQ、CSV（原始文档）
models/                   GGUF 模型、OCR 模型与 PDFium 运行库
  ocr/                    PaddleOCR PP-OCRv6 Small（det.mnn / rec.mnn / dict.txt）
  pdfium/                 四平台 PDFium 动态库（见该目录 README）
tools/llama.cpp/          llama-server.exe 等运行文件
tools/xerj/               安装包内置的 xerj.exe（本地打包用，不进版本库）
installer/                Inno Setup 安装器、图标生成脚本与说明
models.json               模型清单
kb.toml.example           应用配置示例（复制为 kb.toml 后生效）
.kb-data/                 本地派生与索引数据（自动生成，可删除重建）
  markdown/               由 kb\ 转换出的 Markdown，预览与索引的来源
```

## 准备

1. **xerj**：默认从 `~/.local/bin/xerj.exe` 启动，也可以用 `kb.toml` 的 `xerj_exe`
   指定完整路径。
2. **llama.cpp**：把 Windows 版解压到 `tools\llama.cpp\`，确保
   `tools\llama.cpp\llama-server.exe` 存在。
3. **模型**：至少下载一个 GGUF 放到 `models\`。仓库默认使用
   `Qwen3.5-0.8B-Q8_0.gguf`（约 774 MB）；界面上选中未下载的模型也会自动下载。
4. **构建环境**：Rust（本项目在 `x86_64-pc-windows-gnu` 工具链下构建，需要 MinGW 的
   `gcc` 在 PATH 上）和 Node.js（只在构建前端时需要）。

## 构建前端

前端用 Tailwind + daisyUI 构建，产物 `app/web/styles.css` 已提交到仓库；改动样式后重新生成：

```powershell
cd app
npm install
npm run build
```

## 运行

```powershell
cargo run --release --manifest-path app\Cargo.toml
```

启动后会自动打开浏览器，也可以手动访问 <http://127.0.0.1:17600>。服务启动时会检查端口：

- `17610` 没被占用 → 自动启动 `xerj`，数据目录是项目下的 `.kb-data\`；
- `17620` 没被占用 → 按 `models.json` 的 `default` 启动 `llama-server`；
- 端口上已经有进程 → 直接接管，不重复启动；外部启动的 llama-server 不参与模型切换。

界面分成两个页面，顶部导航切换：

- **对话 `/`**：左栏是按日期分组的历史会话（可折叠），中栏问答，底部输入框内嵌模型下拉，右侧是可开合的来源面板（展开时占用侧边空间，不遮挡输入框）；
- **知识库 `/library`**：索引状态、文档列表、导入 / 删除 / 重命名和多格式预览。

启动后会自动检查语料指纹，`kb\` 有变化就在后台做**增量索引**；导入、删除、重命名后也会自动更新索引，
不需要手动点按钮。索引前会先把 `kb\` 的文档转换成派生 Markdown（见下文），xerj 只索引派生目录。
只有在需要彻底清理时，才到 **知识库** 页点 **重新整理**（会先清空派生 Markdown 和旧索引，再重新转换、索引全部文档）。

### 托盘与退出

发布版是 GUI 子系统，双击 `milora.exe` 不会弹控制台，而是常驻系统托盘：

- 左键单击 / 双击图标 → 打开 `http://127.0.0.1:17600`；
- 右键菜单 → **打开 Web 页面 / 打开知识库文件夹 / 重启 Milora / 退出 Milora**；
- 悬停图标可看到提示；Explorer 重启后图标会自动恢复。

重复启动 `milora.exe` 只会唤起已有实例并打开浏览器，不会再起第二个服务。退出时（托盘菜单、
网页右上角的 ⏻ 按钮或 Ctrl+C），应用会结束自己启动的 xerj 和 llama-server，并把日志写进
`.tmp\milora.log`。

## 使用

- 在对话页底部输入问题，Enter 发送；生成中可点 **停止**。
- 回答下方列出 `[n]` 来源编号；点编号会打开右侧来源抽屉，点 **打开文件** 用系统默认程序打开原文。
- 输入框左侧的模型下拉可直接切换模型：已下载的直接重启 llama-server；未下载的先显示下载进度，
  完成后自动切换。
- 左栏按今天 / 昨天 / 最近 7 天 / 更早分组显示历史会话，点标题继续对话，× 删除；顶部按钮可折叠侧栏。
- 顶部的 `xerj` / `llama` 状态点每 1.5 秒轮询刷新。

## 键盘快捷键

按 `?`（或点顶栏的 `⌨` 按钮）随时查看当前页面的快捷键；`Esc` 关闭帮助。

**通用**

| 快捷键 | 功能 |
| --- | --- |
| `?` | 打开快捷键帮助 |
| `Esc` | 按层关闭下拉菜单、来源抽屉、提示条 |
| `/` | 聚焦输入框（对话页）或文件搜索框（知识库） |
| `Alt+P` | 对话 → 知识库 → 设置循环切换 |
| `Alt+,` | 直接打开设置页 |
| `Alt+T` | 循环切换主题 |
| `Alt+L` | 中文 / English 切换 |
| `Alt+X` | 停止生成（对话）或取消索引（知识库） |

**对话**

| 快捷键 | 功能 |
| --- | --- |
| `Alt+N` | 新对话 |
| `Alt+B` | 收起 / 展开历史侧栏 |
| `Alt+S` | 展开 / 收起来源面板 |
| `Alt+M` | 打开模型菜单，`↑` / `↓` 选择，`Enter` 切换 |
| `Alt+[` / `Alt+]` | 上一个 / 下一个来源 |
| `Alt+O` | 用系统程序打开当前来源 |
| `Alt+↑` / `Alt+↓` | 上一条 / 下一条历史会话 |
| `Alt+E` | 聚焦示例问题 |
| `Enter` / `Shift+Enter` | 发送 / 换行 |

**知识库**

| 快捷键 | 功能 |
| --- | --- |
| `Alt+V` | 粘贴文本导入 |
| `Alt+O` | 导入文件 |
| `Alt+U` | 导入目录 |
| `Alt+W` | 打开关联目录菜单 |
| `Alt+I` | 更新知识库 |
| `Alt+R` | 重新整理（仍会确认） |
| `Alt+G` | 展开 / 收起索引日志 |
| `Alt+Enter` | 用系统程序打开当前预览 |
| `F2` | 重命名当前聚焦行或预览 |
| `Delete` | 删除当前聚焦行、文件夹或预览（仍会确认） |
| `Alt+[` / `Alt+]` | 图片预览切换「图片 / 识别文字」 |
| `↑` / `↓`、`Home` / `End` | 在文档树中移动 |
| `←` / `→` | 折叠 / 展开文件夹 |
| `Enter` | 打开预览 |

在文件搜索框按 `↓` 可进入文档树；文档树的文件夹和文件行也可用 `Tab` 逐个聚焦。

关联目录中的文件是只读的，`F2` / `Delete` 会被忽略并给出提示；移除关联目录请聚焦该行后按 `Delete`。

## 导入资料

知识库页的 **＋ 导入** 下拉菜单提供三种方式：

- **粘贴文本**：填标题和正文，保存为 `kb\<标题>.md`；
- **导入文件**：在系统文件框中多选，按原始字节保存，支持 PDF、Word、图片等格式；
- **导入目录**：选择文件夹，保留子目录结构保存到 `kb\`。

所有导入的文件直接落在 `kb\`（文件夹导入会保留原目录结构），同名文件自动改成 `a (2).md`，
不会覆盖已有内容。可执行文件、压缩包、音视频等类型会被拒绝；单文件上限 64 MB。导入完成后会
自动触发一次增量索引，新内容随后即可检索。图片会由 OCR 识别出文字后再进入索引。引用路径显示为
相对 `kb\` 的路径，例如 `笔记.md`、`资料\a.md`、`截图.png`。

知识库页还可以搜索文档、预览、重命名，或把文件移到 `.kb-data\trash\`（移出 `kb\`，不会被
再次索引）。删除或重命名后会自动更新知识库。

## 文档预览与派生 Markdown

为了让预览和检索使用同一种内容，应用会把 `kb\` 下的文档转换成 GitHub-Flavored Markdown，
写到 `.kb-data\markdown\<相对路径>.md`（例如 `资料\a.pdf` → `资料\a.pdf.md`）。原始文件始终保留。

- **转换**：使用纯 Rust 的 [anydoc](https://github.com/firecrawl/anydoc)，支持 DOC/DOCX/ODT/RTF、
  PPT/PPTX、XLS/XLSX/XLSB/ODS、PDF、EPUB、CSV；Markdown/文本/JSON/HTML 和代码文件直接读取。
- **图片识别**：`png/jpg/jpeg/webp/bmp/gif/tif/tiff/ico` 在转换阶段用内置 OCR 提取文字
  （PaddleOCR PP-OCRv6 Small，纯 Rust 引擎），生成带标题和来源说明的 Markdown 后再进入索引。
  模型位于 `models\ocr\`，随仓库分发，全程离线。
- **增量**：按「大小 + 修改时间」只转换新增或变化的文件；原文件删除或改名后，派生文件会自动清理。
- **预览**：Markdown 在服务端渲染成 HTML（过滤原始 HTML 与链接，防止脚本注入）；PDF 用浏览器
  原生查看器（`<iframe>`）；图片提供「图片 / 识别文字」两个页签切换查看；其余无法预览的格式提供
  「用系统程序打开」。
- **索引**：xerj 的语料根改为 `.kb-data\markdown\`，因此整个索引只包含 Markdown，不再受 CSV
  列类型推断、Office 二进制解析差异影响。搜索命中回显时会去掉派生后缀，还原成原始文件路径。
- **扫描版 PDF**：先用 anydoc 抽取文字层；没有文字或含扫描页的 PDF 会按页交给 PDFium
  渲染成图片，再用同一个 OCR 引擎识别，最后拼成带页码的 Markdown 进入索引。文字层优先，
  只有扫描页 / 缺文字页才识别；页面图片只在内存里，不落到 `kb\`。预览不会现场阻塞识别，
  扫描件会提示「待识别 / 识别中」并先显示原文，索引完成后即可看到文字版。加密、损坏或超过
  页数上限的 PDF 会跳过并在索引警告里列出。

派生目录和清单都可以删除；下次索引会重新生成。首次升级到该结构时会自动全量转换并重建一次索引。

## 外观与语言

- 右上角的皮肤菜单提供 6 套主题：`Milora 暗夜`、`light`、`nord`、`dracula`、`sunset`、`forest`。
- 旁边的 `EN / 中文` 按钮切换界面语言；默认跟随浏览器语言。
- 主题和语言都保存在浏览器 `localStorage`，刷新后保持；切换语言会通过 `/api/lang` 同步给后端，
  使提示词、提示信息和模型描述随之切换。

## 配置

复制 `kb.toml.example` 为 `kb.toml`，按需修改。所有键都有内置默认值，相对路径相对项目根目录。

`kb.toml` 只作为默认值；在浏览器打开 **设置** 页（`/settings`，快捷键 `Alt+,`）修改后，配置会写入
`milora.db` 的 `settings` 表（`config.*`），优先级为 **网页保存值 > `kb.toml` > 内置默认值**。
设置页里点 `↺` 或「恢复全部默认」会删除对应覆盖值，回落到 `kb.toml` / 内置默认。检索与 OCR 参数
（`top_k`、`snippet_chars`、`history_limit`、`pdf_ocr*`）保存后立即生效；路径、端口、可执行文件、
`index_prefix`、`threads` 需要重启，设置页会提示并提供「立即重启」。

| 键 | 默认值 | 说明 |
| --- | --- | --- |
| `kb_dir` | `kb` | 原始语料目录 |
| `index_dir` | `.kb-data\markdown` | 派生 Markdown 目录（预览与索引来源） |
| `data_dir` | `.kb-data` | xerj 索引、清单与状态 |
| `models_dir` | `models` | GGUF 目录 |
| `log_dir` | `.tmp` | 子进程日志 |
| `models_json` | `models.json` | 模型注册表路径 |
| `xerj_exe` | `~/.local/bin/xerj.exe` | xerj 可执行文件 |
| `llama_server_exe` | `tools/llama.cpp/llama-server.exe` | llama-server 可执行文件 |
| `xerj_port` | `17610` | xerj 查询端口（同时占用 17611、17612） |
| `llm_port` | `17620` | llama-server 端口 |
| `web_port` | `17600` | 本地 Web 界面端口 |
| `index_prefix` | `kb` | 索引前缀，索引名形如 `kb-*` |
| `threads` | `6` | 生成线程数 |
| `top_k` | `3` | 每次检索送入提示词的片段数 |
| `snippet_chars` | `800` | 单个片段截断长度 |
| `history_limit` | `6` | 提示词里保留的历史消息条数 |
| `facts_model_dir` | 自动探测 | xerj facts 模型目录；填 `none` 表示不传 |
| `pdf_ocr` | `true` | 是否对扫描版 PDF 执行离线 OCR |
| `pdf_ocr_dpi` | `180` | PDF 渲染分辨率（限制在 96–300） |
| `pdf_ocr_max_pages` | `200` | 单个 PDF 最多识别的页数；`0` 表示不限制 |
| `pdfium_lib` | 自动查找 | PDFium 动态库文件或目录 |

## 模型清单

`models.json` 是应用和下载逻辑共用的配置。每一项包含：

```json
{
  "id": "qwen35-0.8b-q8",
  "name": "Qwen3.5-0.8B · Q8_0",
  "repo": "unsloth/Qwen3.5-0.8B-GGUF",
  "files": ["Qwen3.5-0.8B-Q8_0.gguf"],
  "size_gb": 0.756,
  "ctx": 8192,
  "note": "阿里通义 · 同模型的高精度量化，更准、更占内存 · Apache-2.0",
  "runnable": true
}
```

命名约定是 **`模型名 · 量化`**，描述约定是 **`开发者 · 定位/特点 · 许可`**。`id` 同时作为
llama-server 的 `--alias`，不要随意改动。新增模型时放入 GGUF、加一项配置即可；只填
`repo` + `files` 也能让应用负责下载（先写 `.part`，完成后改名）。

下载按 **ModelScope（国内）→ hf-mirror → Hugging Face** 的顺序尝试，第一个成功的源生效；
ModelScope 会 302 到国内 CDN。安装包不带 GGUF，首次启动会自动下载默认模型，之后也可以
在模型菜单里手动切换或重新下载。

当前只保留 `qwen35-0.8b-q8` 一个模型：同系列里精度最高的一档，适合知识库问答。
需要更快或更小的模型时，在 `models.json` 里重新加回对应条目即可。

## 检索与回答

1. 应用先把 `kb\` 下的文档转换成派生 Markdown 写到 `.kb-data\markdown\`，再用 `xerj autoindex` 把派生目录切块写入 `kb-*` 索引；启动时和语料变更后按「路径 + 修改时间 + 大小」的指纹自动做增量转换与索引，只有主动点「重新整理」才先清空派生目录和旧索引。
2. 提问后向 `POST /kb-*/_search` 发送 `multi_match` 查询，字段为 `body` / `title` / `path`，取回最相关的 3 个片段。
3. 片段编号后拼进系统提示词，连同最近 6 条对话发给 llama-server 的
   `/v1/chat/completions`，以 SSE 流式返回给浏览器。
4. 系统提示词要求模型只依据资料回答、用 `[n]` 标注来源，资料里没有时回答
   「资料中没有提到」。检索失败会直接报错，不会退化成普通聊天。

xerj 内置的是词法检索（中文使用 CJK 分析器），不是神经网络向量检索；提问时使用文档里
出现过的词，命中率最高。转换由 anydoc 负责，支持 Markdown、纯文本、CSV、Excel、PDF、Word、
PowerPoint、EPUB、HTML、JSON 和常见代码文件；图片先经 OCR 提取文字。扫描版 PDF 没有文字层，
只能原生查看。

为了稳定输出，应用通过 `chat_template_kwargs.enable_thinking = false` 关闭 Qwen3.5 的
思考阶段：0.8B 模型的思考很容易占满 `max_tokens`，导致正文为空。

## HTTP 接口

前端就是普通静态页面，所有能力都通过同源 JSON / SSE 接口暴露：

| 方法 | 路径 | 说明 |
| --- | --- | --- |
| `GET` | `/` | 对话页 |
| `GET` | `/library` | 知识库维护页 |
| `GET` | `/api/state` | 健康状态、模型列表、下载与索引进度 |
| `POST` | `/api/chat` | 检索 + 生成，SSE 事件：`sources` / `delta` / `done` / `error` |
| `POST` | `/api/models/select` | 切换或下载模型 |
| `POST` | `/api/index` | 建立（`{"rebuild":false}`）或重建索引，返回 `{ok, started, reason}` |
| `POST` | `/api/index/cancel` | 取消正在运行的索引 |
| `POST` | `/api/notice/dismiss` | 关闭顶部提示 |
| `POST` | `/api/source/open` | 用系统默认程序打开来源文件 |
| `POST` | `/api/lang` | 切换界面语言（`{"lang":"zh"}` 或 `{"lang":"en"}`），并写入设置表 |
| `GET` | `/api/prefs` | 读取界面偏好（主题、语言、折叠目录） |
| `POST` | `/api/prefs` | 保存界面偏好（JSON `{theme, lang, collapsed}`，字段可选） |
| `GET` | `/api/settings` | 配置页：分组、字段当前值/默认值/来源、待重启项、数据库状态 |
| `POST` | `/api/settings` | 保存配置（JSON `{values:{key:value}}`，只提交改动字段）；校验失败返回 400 与 `errors` |
| `POST` | `/api/settings/reset` | 恢复默认（JSON `{keys:[...]}`，省略 `keys` 表示全部） |
| `POST` | `/api/settings/pick` | 弹出目录 / 文件选择框（JSON `{field}`） |
| `POST` | `/api/restart` | 重启应用并返回新地址 `{ok, url}` |
| `GET` | `/api/chats` | 对话历史列表（按最近更新排序） |
| `GET` | `/api/chats/{id}` | 读取某个对话的完整消息 |
| `DELETE` | `/api/chats/{id}` | 删除某个对话 |
| `GET` | `/api/corpus` | 列出 `kb\` 下的文件 |
| `GET` | `/api/corpus/scan` | 预检：文件数、总大小、超大文件 |
| `GET` | `/api/corpus/file?path=<相对路径>` | 预览：Markdown 渲染 HTML，PDF/图片返回 kind |
| `GET` | `/api/corpus/raw?path=<相对路径>` | 原文件字节流（仅 PDF 与图片，供内嵌查看） |
| `POST` | `/api/corpus/delete` | 把文件移到 `.kb-data\trash\`（JSON `{path}`） |
| `POST` | `/api/corpus/rename` | 重命名文件（JSON `{path, name}`） |
| `POST` | `/api/import/text` | 导入粘贴的文本（JSON `{name, content}`） |
| `POST` | `/api/import/file?path=<相对路径>` | 上传单个文件（请求体为原始字节） |

## 日志与排错

- `.tmp\xerj.log`：xerj 输出
- `.tmp\llama-server.log`：llama-server 输出
- `.tmp\autoindex.log`：索引的 stdout（失败时界面会附带末尾几行）
- `.kb-data\markdown\`：派生 Markdown；转换状态记录在 `milora.db` 的 `documents` 表
- `.kb-data\`：索引数据；删除后重新建立索引即可（派生目录会顺带重建）
- `milora.db`：SQLite 数据库，保存转换状态、索引结果、界面偏好和对话历史。删除后会重新转换并重建索引，同时丢失设置与对话记录

常见情况：

**端口被占用 / 模型切换被禁用**
如果 17620 上已经有别的 llama-server，应用会接管它以保证能问答，但不会结束或重启它。
关掉那个进程再启动应用，才能使用模型切换。

**索引失败，提示 journal / 0 documents**
通常是 `.kb-data\autoindex` 里残留了另一个数据目录的进度日志。点 **重新整理**，应用会先
清理状态再重新写入。

**某些 PDF 没进索引**
扫描版 PDF 会在后台逐页识别，页数多时需要几分钟；识别完成前预览显示「待识别」并先展示原文。
如果提示「PDF 识别组件缺失」，确认 `models\pdfium\<平台>\` 与 `models\ocr\` 都存在
（`--selftest` 会分别打印 `pdfium` 和 `ocr` 状态）。加密、损坏、超过 `pdf_ocr_max_pages`
或整本没有文字的 PDF 会被跳过，具体原因见 **知识库** 页的索引警告；补回组件后重新索引会
自动重试之前失败的扫描件。

**图片提示「识别模型缺失」**
确认 `models\ocr\` 下有 `det.mnn`、`rec.mnn`、`dict.txt` 三个文件（可用 `SHA256SUMS` 校验）。
补回模型后再点一次 **重建索引**，之前失败的图片会自动重试。图片里没有文字时会提示
「没有识别到文字」，原文件仍保留。

**第一次回答很慢**
首个请求要处理约 1700 个提示词 token，0.8B Q8_0 在本机（Ryzen 5 5500U，6 线程）约
40 秒；之后系统提示词命中缓存，通常几秒内开始输出。生成速度约 12 token/s。

**想确认安装是否完整**

```powershell
.\app\target\release\milora.exe --selftest
```

会打印项目路径、可执行文件、Web 资源、OCR 模型和模型清单，不启动任何进程。

单独验证 OCR（图片或扫描版 PDF，不启动 Web 服务）：

```powershell
.\app\target\release\milora.exe --ocr .\screenshot.png
.\app\target\release\milora.exe --ocr .\扫描件.pdf
```

## 打包安装版（Windows）

安装包用 Inno Setup 做成**按用户安装**（免管理员）：

```powershell
# 1. 准备 xerj 与构建产物
New-Item -ItemType Directory -Force .\tools\xerj | Out-Null
Copy-Item "$env:USERPROFILE\.local\bin\xerj.exe" .\tools\xerj\xerj.exe -Force
cd app
cargo build --release
cd ..

# 2. 编译安装器（产物在 dist\）
$iscc = @(
  "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
  "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
  "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
& $iscc installer\milora.iss
```

安装包约 280 MB，包含程序、xerj、llama.cpp、OCR 模型和当前平台的 PDFium；
**不含 `models\*.gguf`**，首次启动后在模型菜单里按需下载。安装目录下的 `kb\`、`.kb-data\`、
`milora.db` 和已下载模型在升级时保留，卸载时可选择是否一并删除。

详细步骤、卸载行为和代码签名说明见 [`installer/README.md`](installer/README.md)。

## 许可

应用代码随项目分发。各模型的许可见 `models.json` 中的 `note` 字段（均为 Apache-2.0）。
图片 OCR 模型位于 `models/ocr/`，来源与许可见 `models/ocr/README.md`。
PDFium 运行库位于 `models/pdfium/`，来源、版本与许可见该目录的 `README.md`。
