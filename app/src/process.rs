//! 子进程托管：xerj 与 llama-server。
//!
//! 只管理自己启动的进程；端口上已经存在的进程会被接管，退出时不动它。

use std::fs::File;
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};

use crate::config::Config;
use crate::models::ModelDef;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn port_open(port: u16) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&address, Duration::from_millis(250)).is_ok()
}

/// 启动 xerj。`--port` 会连带占用 `port+1`（REST）和 `port+2`（gRPC）。
pub fn spawn_xerj(cfg: &Config) -> Result<Child> {
    if !cfg.xerj_exe.is_file() {
        bail!(
            "找不到 xerj：{}\n请在 kb.toml 里用 xerj_exe 指定完整路径",
            cfg.xerj_exe.display()
        );
    }
    std::fs::create_dir_all(&cfg.data_dir)
        .with_context(|| format!("创建数据目录失败：{}", cfg.data_dir.display()))?;
    std::fs::create_dir_all(&cfg.log_dir).ok();
    let log = open_log(&cfg.log_dir.join("xerj.log"))?;

    let mut command = Command::new(&cfg.xerj_exe);
    command
        .arg("--insecure")
        .arg("--data-dir")
        .arg(&cfg.data_dir)
        .arg("--port")
        .arg(cfg.xerj_port.to_string())
        .arg("--disable-feedback")
        .env("XERJ_DISABLE_FEEDBACK", "true")
        .current_dir(&cfg.root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));

    if let Some(dir) = &cfg.facts_model_dir {
        command.arg("--facts-model-dir").arg(dir);
    }

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command
        .spawn()
        .with_context(|| format!("启动 xerj 失败：{}", cfg.xerj_exe.display()))
}

/// 启动 llama-server：参数与 Qwen3.5 的推荐配置保持一致。
pub fn spawn_llama(cfg: &Config, model: &ModelDef) -> Result<Child> {
    if !cfg.llama_server_exe.is_file() {
        bail!(
            "找不到 llama-server：{}\n请确认 tools/llama.cpp 已解压",
            cfg.llama_server_exe.display()
        );
    }
    let gguf = model
        .gguf_path(&cfg.models_dir)
        .context("模型没有配置文件")?;
    if !gguf.is_file() {
        bail!("模型文件不存在：{}", gguf.display());
    }
    std::fs::create_dir_all(&cfg.log_dir).ok();
    let log = open_log(&cfg.log_dir.join("llama-server.log"))?;

    let mut command = Command::new(&cfg.llama_server_exe);
    command
        .arg("-m")
        .arg(&gguf)
        .arg("--host")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(cfg.llm_port.to_string())
        .arg("-t")
        .arg(cfg.threads.to_string())
        .arg("-c")
        .arg(model.ctx.unwrap_or(8192).to_string())
        .arg("--jinja")
        .arg("--reasoning-format")
        .arg("deepseek")
        .arg("--alias")
        .arg(&model.id)
        .current_dir(&cfg.root)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }

    command
        .spawn()
        .with_context(|| format!("启动 llama-server 失败：{}", cfg.llama_server_exe.display()))
}

/// 可在消息里克隆传递的子进程句柄；真正的 `Child` 只有一份。
#[derive(Debug, Clone)]
pub struct Proc(Arc<Mutex<Child>>);

impl Proc {
    pub fn new(child: Child) -> Self {
        Self(Arc::new(Mutex::new(child)))
    }

    /// 结束进程；已经被回收或锁竞争失败时静默返回。
    pub fn stop(&self) {
        if let Ok(mut child) = self.0.lock() {
            stop(&mut child);
        }
    }
}

/// 结束自己启动的进程：先温和 terminate，再 kill。
pub fn stop(child: &mut Child) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn open_log(path: &Path) -> Result<File> {
    std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)
        .with_context(|| format!("创建日志文件失败：{}", path.display()))
}
