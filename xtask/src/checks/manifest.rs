//! Cargo.toml 直接依赖解析（std-only，供依赖数量门禁与分层边界门禁复用）。

use std::fs;
use std::path::Path;

/// 工作区内部 path 依赖；第三方依赖计数时不计入这些 crate。
pub(crate) const INTERNAL_CRATES: &[&str] = &[
    "deskmat-core",
    "deskmat-platform-win32",
    "deskmat-plugin-wasm",
];

/// 读取一个 Cargo.toml 的 `[dependencies]` 直接依赖名（不含 dev-dependencies）。
///
/// 只解析键名，不判断版本 / 路径 / workspace 继承形式；空文件或读不到返回空列表。
pub(crate) fn direct_deps(toml: &Path) -> Vec<String> {
    let Ok(text) = fs::read_to_string(toml) else {
        return Vec::new();
    };

    let mut section = String::new();
    let mut deps = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = inner.trim().to_string();
            continue;
        }
        if section != "dependencies" {
            continue;
        }
        if let Some(eq) = trimmed.find('=') {
            let name = trimmed[..eq]
                .trim()
                .trim_end_matches(".workspace")
                .to_string();
            deps.push(name);
        }
    }
    deps
}
