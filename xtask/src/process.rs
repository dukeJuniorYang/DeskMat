//! xtask 子进程执行辅助：统一命令启动、环境剥离与输出捕获。

use std::process::Command;

/// 执行一条命令，返回退出码是否成功。不捕获标准输出（直接透传到终端）。
///
/// 子命令在干净的 cargo 环境中运行：剥离 `cargo run` 注入的清单 / 包元数据与
/// 递归计数变量，避免嵌套 cargo 误把 xtask 的 manifest 当作工作区根。
pub(crate) fn run(program: &str, args: &[&str]) -> bool {
    run_in(None, program, args)
}

/// 同 [`run`]，但在指定工作目录下执行（用于独立 workspace 的 fixture 构建）。
pub(crate) fn run_in(dir: Option<&std::path::Path>, program: &str, args: &[&str]) -> bool {
    eprintln!("> {program} {}", args.join(" "));
    let mut cmd = Command::new(program);
    cmd.args(args);
    if let Some(dir) = dir {
        cmd.current_dir(dir);
    }
    scrub_cargo_env(&mut cmd);

    match cmd.status() {
        Ok(status) => status.success(),
        Err(err) => {
            eprintln!("启动 {program} 失败: {err}");
            false
        }
    }
}

/// 执行一条命令并捕获标准输出；失败（非零退出码或启动失败）时返回 `None`。
///
/// 标准错误与标准输出分离，stderr 原样丢弃，行为与门禁脚本中
/// `2>/dev/null` 的处理一致。
pub(crate) fn run_capture(program: &str, args: &[&str]) -> Option<Vec<String>> {
    eprintln!("> {program} {}", args.join(" "));
    let mut cmd = Command::new(program);
    cmd.args(args);
    scrub_cargo_env(&mut cmd);

    match cmd.output() {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            Some(text.lines().map(str::to_string).collect())
        }
        Ok(_) => None,
        Err(err) => {
            eprintln!("启动 {program} 失败: {err}");
            None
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
