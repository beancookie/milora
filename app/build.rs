//! 把 `assets/milora.ico` 嵌进 Windows 可执行文件。
//!
//! 只用 MinGW 自带的 `windres`，不引入额外构建依赖；找不到 `windres` 时
//! 静默跳过，托盘与安装器仍会从 `assets/milora.ico` 读取图标。

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/milora.ico");

    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon = manifest.join("assets").join("milora.ico");
    if !icon.is_file() {
        return;
    }

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let rc = out.join("milora.rc");
    let resource = out.join("milora.res.o");

    // 使用正斜杠，避免 RC 语法里的反斜杠转义。
    // 资源用数字 ID 1，托盘才能用 MAKEINTRESOURCEW(1) 加载；写成 IDI_ICON1
    // 会变成命名资源，按数字 ID 查不到。
    let icon_text = icon.display().to_string().replace('\\', "/");
    if std::fs::write(&rc, format!("1 ICON \"{icon_text}\"\n")).is_err() {
        return;
    }

    let windres = find_windres();
    let Some(windres) = windres else {
        return;
    };

    let status = Command::new(windres)
        .args(["--target=pe-x86-64", "-O", "coff", "-i"])
        .arg(&rc)
        .arg("-o")
        .arg(&resource)
        .status();

    if matches!(status, Ok(status) if status.success()) {
        println!("cargo:rustc-link-arg={}", resource.display());
    }
}

fn find_windres() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("WINDRES") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(format!("windres{}", std::env::consts::EXE_SUFFIX)))
        .find(|candidate| candidate.is_file())
}
