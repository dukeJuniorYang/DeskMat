//! L1 guest fixture 构建门禁（对应清单 H3.2 / R1 测试夹具链路）。
//!
//! `tests/fixtures/<name>/` 下的真实 Rust guest 是独立 workspace，经 `cargo-component`
//! 编译为 wasm32-wasip2 组件供组件适配器测试加载。本检查统一遍历并构建这些 fixture，
//! 校验 wasm 产物落位，避免测试侧因产物缺失走“跳过”兜底而掩盖构建回归。
//!
//! 工具链缺失兜底：若环境未安装 `cargo-component` 或 wasm32-wasip2 target，无法在本
//! 检查内构建（如 Linux core 范围 CI），此时仅告警并放行；测试侧仍保留产物缺失跳过逻辑。

use std::fs;
use std::path::{Path, PathBuf};

use super::super::process;

/// 目标 target 三元组与产物 profile（与测试读取路径一致）。
const TARGET: &str = "wasm32-wasip2";
const PROFILE: &str = "debug";

/// 遍历 `tests/fixtures/*` 构建 guest 组件并校验产物；全部通过返回 `true`。
pub(crate) fn build(root: &Path) -> bool {
    if !component_available() {
        eprintln!("fixture 构建跳过：未检测到 `cargo-component` 工具链；测试侧将按产物缺失跳过。");
        return true;
    }

    let fixtures_dir = root.join("tests").join("fixtures");
    let Ok(entries) = fs::read_dir(&fixtures_dir) else {
        eprintln!("fixture 构建跳过：未找到 {} 目录", fixtures_dir.display());
        return true;
    };

    let mut fixtures: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.path())
        .collect();
    fixtures.sort();

    let mut failed = false;
    for dir in &fixtures {
        match build_one(dir) {
            Ok(()) => eprintln!(
                "fixture 构建通过: {}",
                dir.file_name().unwrap_or_default().to_string_lossy()
            ),
            Err(err) => {
                eprintln!("fixture 构建失败: {dir:?}: {err}");
                failed = true;
            }
        }
    }

    if failed {
        eprintln!("fixture 构建门禁未通过");
        false
    } else {
        eprintln!(
            "fixture 构建门禁通过（{} 个 guest 产物已落位）",
            fixtures.len()
        );
        true
    }
}

/// 构建单个 fixture 并校验 wasm 产物存在；失败时返回错误描述。
fn build_one(dir: &Path) -> Result<(), String> {
    let toml = dir.join("Cargo.toml");
    if !toml.exists() {
        return Ok(());
    }
    let pkg_name = package_name(&toml)
        .ok_or_else(|| format!("无法解析 Cargo.toml 的 package name: {}", toml.display()))?;
    let wasm_name = format!("{}.wasm", pkg_name.replace('-', "_"));
    let wasm_path = dir
        .join("target")
        .join(TARGET)
        .join(PROFILE)
        .join(&wasm_name);

    let ok = process::run_in(
        Some(dir),
        "cargo",
        &["component", "build", "--target", TARGET],
    );
    if !ok {
        return Err("cargo-component build 退出非零".to_string());
    }
    if !wasm_path.exists() {
        return Err(format!("产物未落位: {}", wasm_path.display()));
    }
    Ok(())
}

/// 检测 `cargo-component` 子命令是否可用（`cargo component --version` 退出码为零）。
fn component_available() -> bool {
    process::run_capture("cargo", &["component", "--version"]).is_some()
}

/// 解析 `[package]` 段下的 `name = "..."`；读不到返回 `None`。
fn package_name(toml: &Path) -> Option<String> {
    let text = fs::read_to_string(toml).ok()?;
    let mut in_package = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_package = trimmed == "[package]";
            continue;
        }
        if !in_package {
            continue;
        }
        let Some(eq) = trimmed.find('=') else {
            continue;
        };
        let key = trimmed[..eq].trim();
        if key != "name" {
            continue;
        }
        let value = trimmed[eq + 1..].trim();
        let value = value.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
        return value.map(str::to_string);
    }
    None
}
