//! DeskMat 统一任务入口（xtask，对应清单 H3）。
//!
//! 用法：`cargo xtask <命令>`。xtask 只做编排，不承载业务逻辑；底层门禁仍由
//! `scripts/` 下的脚本与 cargo 命令完成。发布打包相关子命令（dist / installer / sign）
//! 预留占位，待打包阶段接入。

use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| "help".to_string());

    match cmd.as_str() {
        "gate" => gate(),
        "dist" | "installer" | "sign" => reserved(&cmd),
        "help" | "--help" | "-h" => {
            print_help();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("未知命令: {other}");
            print_help();
            ExitCode::FAILURE
        }
    }
}

/// 本地全量门禁编排（fmt / clippy / test / doc / API 基线 / 依赖 / 特性 / 许可证）。
fn gate() -> ExitCode {
    let cargo_steps: &[&[&str]] = &[
        &["fmt", "--check"],
        &[
            "clippy",
            "--all-targets",
            "--workspace",
            "--",
            "-D",
            "warnings",
        ],
        &["test", "--workspace"],
        &["doc", "--no-deps", "--workspace"],
        &["deny", "check", "bans", "licenses", "sources"],
    ];

    for step in cargo_steps {
        if !run("cargo", step) {
            return ExitCode::FAILURE;
        }
    }

    // 门禁脚本为 PowerShell 实现，仅在 Windows 本地 / Windows runner 上执行。
    let ps1_steps = ["check-api.ps1", "check-deps.ps1", "check-features.ps1"];
    for script in ps1_steps {
        if !run("pwsh", &[&format!("scripts/{script}")]) {
            return ExitCode::FAILURE;
        }
    }

    eprintln!("xtask gate 全部通过");
    ExitCode::SUCCESS
}

/// 预留的发布打包子命令：尚未实现。
fn reserved(cmd: &str) -> ExitCode {
    eprintln!(
        "`cargo xtask {cmd}` 尚未实现：待发布打包阶段接入（dist 构建产物 / installer 安装包 / sign 签名）。"
    );
    ExitCode::SUCCESS
}

fn print_help() {
    eprintln!(
        "可用命令:\n  cargo xtask gate        运行本地全量门禁\n  cargo xtask dist        （预留）发布构建产物\n  cargo xtask installer    （预留）生成安装包\n  cargo xtask sign        （预留）签名产物\n  cargo xtask help        显示本帮助"
    );
}

/// 执行一条命令，失败时打印启动错误；返回退出码是否成功。
///
/// 子命令在干净的 cargo 环境中运行：剥离 `cargo run` 注入的清单 / 包元数据与
/// 递归计数变量，避免嵌套 cargo 误把 xtask 的 manifest 当作工作区根，污染后续
/// 构建产物与 API 基线比对。
fn run(program: &str, args: &[&str]) -> bool {
    eprintln!("> {program} {}", args.join(" "));
    let mut cmd = Command::new(program);
    cmd.args(args);
    scrub_cargo_env(&mut cmd);

    match cmd.status() {
        Ok(status) => status.success(),
        Err(err) => {
            eprintln!("启动 {program} 失败: {err}");
            false
        }
    }
}

/// 移除仅由 `cargo run` 注入、不应透传给嵌套 cargo 的环境变量。
///
/// `cargo run` 会把当前包的清单路径、包元数据、递归计数、工具链覆盖变量，以及
/// 活动工具链的 bin / lib 目录注入子进程。清单 / 包元数据 / 递归计数 / 工具链覆盖
/// 直接剥离；PATH 中按 `toolchains` 路径过滤掉 per-toolchain 目录，避免
/// `cargo-public-api` 解析到裸 `rustdoc`/`rustc` 时落到稳定工具链、拒绝 nightly
/// 的 `-Z` 选项。保留 `.cargo\bin` 上的 rustup 代理与 `CARGO_HOME` / `RUSTUP_HOME`。
fn scrub_cargo_env(cmd: &mut Command) {
    for (key, _) in std::env::vars() {
        let leak = key == "CARGO"
            || key.starts_with("CARGO_MANIFEST_")
            || key.starts_with("CARGO_PKG_")
            || key == "RUSTUP_TOOLCHAIN"
            || key == "RUSTUP_TOOLCHAIN_SOURCE"
            || key == "RUST_RECURSION_COUNT";
        if leak {
            cmd.env_remove(&key);
        }
    }

    if let Some(path) = std::env::var_os("Path").or_else(|| std::env::var_os("PATH")) {
        let kept: Vec<std::path::PathBuf> = std::env::split_paths(&path)
            .filter(|entry| !entry.to_string_lossy().contains("toolchains"))
            .collect();
        if let Ok(joined) = std::env::join_paths(kept) {
            cmd.env("Path", joined);
        }
    }
}
