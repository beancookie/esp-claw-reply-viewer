//! 把 `assets/esp-claw-tts.ico` 嵌进 Windows 可执行文件。
//!
//! 只使用 MinGW 自带的 `windres`；找不到时静默跳过，托盘仍可回退到
//! exe 同目录的 ico 文件或系统默认图标。

use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/esp-claw-tts.ico");

    let target = std::env::var("TARGET").unwrap_or_default();
    if !target.contains("windows") {
        return;
    }

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon = manifest.join("assets").join("esp-claw-tts.ico");
    if !icon.is_file() {
        return;
    }

    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let rc = out.join("esp-claw-tts.rc");
    let resource = out.join("esp-claw-tts.res.o");

    // 使用正斜杠，避免 RC 语法里的反斜杠转义。
    // 资源用数字 ID 1，托盘才能用 MAKEINTRESOURCEW(1) 加载。
    let icon_text = icon.display().to_string().replace('\\', "/");
    if std::fs::write(&rc, format!("1 ICON \"{icon_text}\"\n")).is_err() {
        return;
    }

    let Some(windres) = find_windres() else {
        return;
    };

    let windres_target = if target.starts_with("x86_64") {
        "pe-x86-64"
    } else if target.starts_with("i686") {
        "pe-i386"
    } else if target.starts_with("aarch64") {
        "pe-aarch64"
    } else {
        "pe-x86-64"
    };

    let status = Command::new(windres)
        .arg(format!("--target={windres_target}"))
        .args(["-O", "coff", "-i"])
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
