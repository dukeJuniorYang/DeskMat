//! 依赖门禁（对应清单 A6.2 / H5.1）。
//!
//! A6.2：`deskmat-core` 直接依赖白名单，只允许 `thiserror`，其余第三方依赖一律失败。
//! H5.1：每个 crate 的第三方直接依赖数量不超过上限；工作区内部 path 依赖不计入数量。

use std::fs;
use std::path::Path;

use super::manifest::{self, INTERNAL_CRATES};

/// A6.2：core 直接依赖白名单。
const CORE_WHITELIST: [&str; 1] = ["thiserror"];
/// H5.1：单个 crate 的第三方直接依赖上限。
const MAX_THIRD_PARTY: usize = 6;

/// 扫描 `crates/*/Cargo.toml`，执行白名单与数量门禁；通过返回 `true`。
pub(crate) fn check(root: &Path) -> bool {
    let mut failed = false;
    let mut manifests = Vec::new();

    let Ok(entries) = fs::read_dir(root.join("crates")) else {
        eprintln!("依赖门禁未通过：无法读取 crates 目录");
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
        let third_party: Vec<&String> = deps
            .iter()
            .filter(|dep| !INTERNAL_CRATES.contains(&dep.as_str()))
            .collect();

        if third_party.len() > MAX_THIRD_PARTY {
            eprintln!(
                "[{crate_name}] 第三方直接依赖 {} 个，超过上限 {MAX_THIRD_PARTY}:",
                third_party.len()
            );
            for dep in &third_party {
                eprintln!("  - {dep}");
            }
            failed = true;
        } else {
            eprintln!(
                "[{crate_name}] 第三方直接依赖 {}/{}",
                third_party.len(),
                MAX_THIRD_PARTY
            );
        }

        if crate_name == "deskmat-core" {
            let illegal: Vec<&String> = deps
                .iter()
                .filter(|dep| !CORE_WHITELIST.contains(&dep.as_str()))
                .collect();
            if !illegal.is_empty() {
                eprintln!("[deskmat-core] 出现白名单外直接依赖:");
                for dep in &illegal {
                    eprintln!("  - {dep}");
                }
                failed = true;
            }
        }
    }

    if failed {
        eprintln!("依赖门禁未通过（core 白名单 / 第三方依赖上限）");
    } else {
        eprintln!("依赖门禁通过（core 白名单 + 每 crate 第三方直接依赖上限 {MAX_THIRD_PARTY}）");
    }
    !failed
}
