//! 真机桌面验收（Windows 交互会话）：托盘 / 主栏几何 / 读屏 / 自动隐藏四套脚本的统一入口。
//!
//! 这几项都要真的起进程、真的点鼠标、真的读屏幕，无法在 CI 的无人会话里跑，
//! 因此**不并入** `gate` 的默认步骤；由 `cargo xtask desktop` 或 `cargo xtask gate --desktop`
//! 在本地提交前手动带上。无交互桌面时直接跳过并说明原因，避免误判为失败。

use crate::process;
use std::path::Path;

/// 运行 `scripts/run-desktop-acceptance.ps1`；`extra` 原样透传给脚本（如 `-Only autohide`）。
pub(crate) fn check(root: &Path, extra: &[String]) -> bool {
    let script = root.join("scripts").join("run-desktop-acceptance.ps1");
    if !script.exists() {
        eprintln!("找不到真机验收入口：{}", script.display());
        return false;
    }

    // 无交互桌面（CI runner / 服务会话 / 远程无桌面）跑不了 GUI 验收，跳过而不是失败。
    if std::env::var("CI")
        .map(|value| !value.is_empty() && value != "false" && value != "0")
        .unwrap_or(false)
    {
        eprintln!("检测到 CI 环境（无交互桌面），跳过真机桌面验收");
        return true;
    }

    let mut args: Vec<String> = vec![
        "-NoProfile".into(),
        "-File".into(),
        script.to_string_lossy().into_owned(),
    ];
    args.extend(extra.iter().cloned());
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    process::run("pwsh", &args)
}
