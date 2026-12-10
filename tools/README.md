# tools

这里放应用在**运行时**启动的第三方二进制。它们不参与编译，默认也不进版本库
（见根目录 `.gitignore`，只跟踪本说明文件）。

## llama.cpp

`llama.cpp/` 是 [llama.cpp](https://github.com/ggml-org/llama.cpp/releases) 的 Windows
x86_64 发布包原样解压，应用默认从这里启动 `llama-server`（`config.rs` 的
`llama_server_exe`）：

- 版本：`1.1.1-dev`（build 12977，commit `1579b0254`）
- 构建：Clang 22.1.8，Windows x86_64
- 下载：<https://github.com/ggml-org/llama.cpp/releases>

升级步骤：

1. 从 releases 下载 `llama-*-bin-win-cpu-x64.zip`；
2. 清空 `llama.cpp/` 后解压覆盖，保持 **DLL 与 exe 同目录**；
3. 更新上面的版本号、build 和 commit。

> 目录是扁平结构，这是刻意的：Windows 下 `llama-server.exe` 依赖同级的 `llama.dll`、
> `ggml.dll`、`ggml-base.dll`、`mtmd.dll`、`libomp.dll`，以及全部 `ggml-cpu-*.dll`
> （CPU 调度器会按当前机器挑一个）。不要把这些文件挪进 `bin/` 子目录。
>
> 完整发布包里还有 `llama-cli`、`llama-bench`、`llama-quantize`、各种 vision CLI 等，
> 本应用用不到，但保留它们可以让升级变成“整包覆盖”，避免少拷文件。
