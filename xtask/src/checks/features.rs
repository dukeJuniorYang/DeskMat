//! 特性开关门禁（对应清单 A5.2）。
//!
//! 验证可选模块 feature 的最小 / 最大组合都能编译：
//! `--no-default-features`（不启用托盘 / 自动更新 / 遥测）与 `--all-features`（全部启用）。
//!
//! shell 依赖 Win32 链接，本检查只能在 Windows 上运行；Linux core 门禁不调用。

use crate::process::run;

/// 依次构建两个 feature 组合；任一失败返回 `false`。
pub(crate) fn check() -> bool {
    let cases: &[(&str, &[&str])] = &[
        (
            "no-default",
            &["build", "--no-default-features", "-p", "deskmat-shell"],
        ),
        (
            "all-features",
            &["build", "--all-features", "-p", "deskmat-shell"],
        ),
    ];

    let mut ok = true;
    for (name, args) in cases {
        eprintln!("== feature 组合: {name} ==");
        if !run("cargo", args) {
            ok = false;
        }
    }

    if ok {
        eprintln!("特性开关门禁通过（no-default / all-features 均可编译）");
    } else {
        eprintln!("特性开关门禁未通过（存在编译失败的 feature 组合）");
    }
    ok
}
