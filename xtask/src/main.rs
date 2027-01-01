//! DeskMat 统一任务入口（xtask，对应清单 H3）。
//!
//! 用法：`cargo xtask <命令>`。xtask 自身为 std-only 工具 crate，不承载业务逻辑；
//! 门禁编排与各检查（依赖 / API 基线 / 特性组合）均在本 crate 内完成。发布打包相关
//! 子命令（dist / installer / sign）预留占位，待打包阶段接入。

mod checks;
mod process;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| "help".to_string());
    let rest: Vec<String> = args.collect();

    match cmd.as_str() {
        "gate" => gate(rest.iter().any(|arg| arg == "--desktop")),
        "gate-core" => gate_core(),
        "api" => {
            let update = rest.iter().any(|arg| arg == "--update");
            to_exit(checks::api::check(&workspace_root(), update))
        }
        "desktop" => to_exit(checks::desktop::check(&workspace_root(), &rest)),
        "deps" => to_exit(checks::deps::check(&workspace_root())),
        "boundary" => to_exit(checks::boundary::check(&workspace_root())),
        "features" => to_exit(checks::features::check()),
        "fixtures" => to_exit(checks::fixtures::build(&workspace_root())),
        "coverage" => to_exit(checks::coverage::check()),
        "perf" => to_exit(checks::perf::check()),
        "size" => to_exit(checks::size::check(&workspace_root())),
        "dist" | "installer" | "sign" => reserved(
            &cmd,
            "发布打包产物（dist 构建 / installer 安装包 / sign 签名）",
        ),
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

/// 本地全量门禁（Windows）：格式 / clippy / 测试 / 文档 / 许可证 / 依赖 / API / 特性。
///
/// `with_desktop` 为真时追加真机桌面验收（托盘 / 主栏几何 / 读屏 / 自动隐藏）——
/// 这几项要真的起进程、真的读屏幕，需要交互桌面，所以不是默认步骤。
fn gate(with_desktop: bool) -> ExitCode {
    // 先构建 L1 guest fixture 组件产物，确保后续 wasm 测试加载真实产物而非走跳过兜底。
    if !checks::fixtures::build(&workspace_root()) {
        return ExitCode::FAILURE;
    }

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
        if !process::run("cargo", step) {
            return ExitCode::FAILURE;
        }
    }

    if !checks::deps::check(&workspace_root()) {
        return ExitCode::FAILURE;
    }
    if !checks::boundary::check(&workspace_root()) {
        return ExitCode::FAILURE;
    }
    if !checks::api::check(&workspace_root(), false) {
        return ExitCode::FAILURE;
    }
    if !checks::features::check() {
        return ExitCode::FAILURE;
    }

    if with_desktop && !checks::desktop::check(&workspace_root(), &[]) {
        return ExitCode::FAILURE;
    }

    eprintln!("xtask gate 全部通过");
    ExitCode::SUCCESS
}

/// Linux / CI 可运行的 core 范围门禁：不构建平台层与 shell，仅 core 相关检查。
fn gate_core() -> ExitCode {
    let cargo_steps: &[&[&str]] = &[
        &["fmt", "--", "--check"],
        &[
            "clippy",
            "-p",
            "deskmat-core",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        &["test", "-p", "deskmat-core"],
        &["doc", "-p", "deskmat-core", "--no-deps"],
        &["deny", "check", "bans", "licenses", "sources"],
    ];

    for step in cargo_steps {
        if !process::run("cargo", step) {
            return ExitCode::FAILURE;
        }
    }

    if !checks::deps::check(&workspace_root()) {
        return ExitCode::FAILURE;
    }
    if !checks::boundary::check(&workspace_root()) {
        return ExitCode::FAILURE;
    }
    if !checks::api::check(&workspace_root(), false) {
        return ExitCode::FAILURE;
    }

    eprintln!("xtask gate-core 全部通过");
    ExitCode::SUCCESS
}

/// 预留的指标 / 打包子命令：尚未实现。
///
/// `cmd` 为子命令名，`purpose` 说明其将来对应的门禁项；当前仅占位，本地可跑、不接 CI。
fn reserved(cmd: &str, purpose: &str) -> ExitCode {
    eprintln!("`cargo xtask {cmd}` 尚未实现：{purpose}，待对应阶段接入。");
    ExitCode::SUCCESS
}

fn print_help() {
    eprintln!(
        "可用命令:\n\
         cargo xtask gate        运行本地全量门禁（Windows）；加 --desktop 追加真机验收\n\
         cargo xtask gate-core   运行 core 范围门禁（Linux CI）\n\
         cargo xtask api         比对公开 API 基线；加 --update 刷新 api.txt\n\
         cargo xtask deps        依赖白名单与数量门禁\n\
         cargo xtask boundary    分层内部依赖方向门禁\n\
         cargo xtask features    特性组合编译门禁\n\
         cargo xtask desktop     真机桌面验收（托盘 / 主栏几何 / 读屏 / 自动隐藏）\n\
         cargo xtask fixtures    构建并校验 L1 guest 组件产物\n\
         cargo xtask coverage    （预留）core 行覆盖 ≥80% 覆盖率门禁（G2.1）\n\
         cargo xtask perf        （预留）冷启动 P90 ≤500ms / 空闲 ≤80MiB 基线（G6.1 / G6.2）\n\
         cargo xtask size        （预留）release 产物体积基线 +10% 告警（H6.1）\n\
         cargo xtask dist        （预留）发布构建产物\n\
         cargo xtask installer    （预留）生成安装包\n\
         cargo xtask sign        （预留）签名产物\n\
         cargo xtask help        显示本帮助"
    );
}

/// 把布尔结果映射为进程退出码。
fn to_exit(ok: bool) -> ExitCode {
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// 仓库根目录：`CARGO_MANIFEST_DIR` 指向 xtask crate 目录，其上级即仓库根；
/// 脱离 cargo 直接调用时回退到当前工作目录。
fn workspace_root() -> PathBuf {
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    match PathBuf::from(&dir).parent() {
        Some(parent) => parent.to_path_buf(),
        None => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    }
}
