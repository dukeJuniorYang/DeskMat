//! 分层边界门禁（对应清单 J5.2）。
//!
//! 依赖方向只能向下：`shell → platform-win32 / plugin-wasm → core`，core 不得反向依赖
//! 任何上层 crate。本检查把允许的内部依赖边固化在矩阵里，出现反向或越层依赖即在门禁失败。

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use super::manifest::{self, INTERNAL_CRATES};

/// 允许的内部依赖边：crate → 可依赖的内部 crate 集合。
///
/// 与 `docs/architecture.md` 分层铁律一致；调整矩阵前先在架构文档与 ADR 留痕。
const ALLOWED_EDGES: &[(&str, &[&str])] = &[
    ("deskmat-core", &[]),
    ("deskmat-platform-win32", &["deskmat-core"]),
    ("deskmat-plugin-wasm", &["deskmat-core"]),
    (
        "deskmat-shell",
        &[
            "deskmat-core",
            "deskmat-platform-win32",
            "deskmat-plugin-wasm",
        ],
    ),
];

/// 扫描 `crates/*/Cargo.toml`，校验内部依赖边；通过返回 `true`。
pub(crate) fn check(root: &Path) -> bool {
    let allowed: BTreeMap<&str, &[&str]> = ALLOWED_EDGES.iter().copied().collect();

    let mut failed = false;
    let mut manifests = Vec::new();

    let Ok(entries) = fs::read_dir(root.join("crates")) else {
        eprintln!("边界门禁未通过：无法读取 crates 目录");
        return false;
    };

    for entry in entries.flatten() {
        let toml = entry.path().join("Cargo.toml");
        if toml.exists() {
            manifests.push(toml);
        }
    }
    manifests.sort();

    for toml in manifests {
        let crate_name = toml
            .parent()
            .and_then(|dir| dir.file_name())
            .and_then(|name| name.to_str())
            .unwrap_or("?")
            .to_string();
        let deps = manifest::direct_deps(&toml);
        let internal: Vec<&str> = deps
            .iter()
            .map(String::as_str)
            .filter(|dep| INTERNAL_CRATES.contains(dep))
            .collect();

        let Some(allowed_deps) = allowed.get(crate_name.as_str()) else {
            eprintln!("[{crate_name}] 未登记在边界矩阵中，请先补充 ALLOWED_EDGES");
            failed = true;
            continue;
        };

        for dep in internal {
            if !allowed_deps.contains(&dep) {
                eprintln!(
                    "[{crate_name}] 越层 / 反向依赖 `{dep}`，允许的内部依赖: {allowed_deps:?}"
                );
                failed = true;
            }
        }
    }

    if failed {
        eprintln!("边界门禁未通过（依赖方向违反分层铁律）");
    } else {
        eprintln!("边界门禁通过（内部依赖边符合分层矩阵）");
    }
    !failed
}
