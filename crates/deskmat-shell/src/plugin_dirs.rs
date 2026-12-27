//! 插件目录布局解析与命名 / 键校验（ADR-0005）。
//!
//! 代码 / 资源根与可写数据 / 缓存根分根；本模块只负责路径拼接与入口校验，
//! 目录扫描与文件存储见 [`crate::plugin_loader`] / [`crate::plugin_storage`]。
//! 路径穿越校验集中在 shell 入口，core 不接触文件系统。

use std::path::PathBuf;

/// 插件清单固定文件名。
pub const MANIFEST_FILE: &str = "manifest.json";

/// 取宿主数据根：优先 `%LOCALAPPDATA%`，回退 `%USERPROFILE%`，都缺失时用当前目录。
#[allow(dead_code)] // 运行时注册表接入后使用
fn data_base() -> PathBuf {
    std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."))
}

/// 内置插件根：可执行文件旁的 `plugins\`（随安装包分发，只读）。
#[allow(dead_code)] // 运行时注册表接入后使用
pub fn resolve_builtin_plugins_root() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("plugins")
}

/// 用户安装插件根：`%LOCALAPPDATA%\DeskMat\plugins`。
#[allow(dead_code)] // 运行时注册表接入后使用
pub fn resolve_plugins_root() -> PathBuf {
    data_base().join("DeskMat").join("plugins")
}

/// 持久私有存储根：`%LOCALAPPDATA%\DeskMat\data`。
#[allow(dead_code)] // 运行时注册表接入后使用
pub fn resolve_data_root() -> PathBuf {
    data_base().join("DeskMat").join("data")
}

/// 可重建缓存根：`%LOCALAPPDATA%\DeskMat\cache`。
#[allow(dead_code)] // 运行时注册表接入后使用
pub fn resolve_cache_root() -> PathBuf {
    data_base().join("DeskMat").join("cache")
}

/// 某插件在给定根下的专属目录：`<root>\<id>`。
#[allow(dead_code)] // 文件存储接入后使用
pub fn dir_for(root: &std::path::Path, id: &str) -> PathBuf {
    root.join(id)
}

/// 校验插件 id 字符集：`[a-z0-9-]`，非空、不以 `-` 开头或结尾，长度上限 64。
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.starts_with('-')
        && !id.ends_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// 校验存储键 / 资源引用不包含路径穿越或绝对路径成分。
pub fn is_safe_key(key: &str) -> bool {
    !key.is_empty()
        && !key.contains('\0')
        && !key.contains('/')
        && !key.contains('\\')
        && !key.contains(':')
        && key != ".."
        && !key.starts_with("../")
        && !key.starts_with("..\\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_ids() {
        assert!(is_valid_id("clock"));
        assert!(is_valid_id("weather-2"));
        assert!(is_valid_id("a"));
    }

    #[test]
    fn rejects_invalid_ids() {
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("Clock"));
        assert!(!is_valid_id("clock_1"));
        assert!(!is_valid_id("-clock"));
        assert!(!is_valid_id("clock-"));
        assert!(!is_valid_id("clock/1"));
    }

    #[test]
    fn accepts_safe_keys_and_rejects_traversal() {
        assert!(is_safe_key("city"));
        assert!(is_safe_key("theme_primary"));
        assert!(!is_safe_key("theme/primary"));
        assert!(!is_safe_key(".."));
        assert!(!is_safe_key("../secret"));
        assert!(!is_safe_key("..\\secret"));
        assert!(!is_safe_key("C:\\secret"));
        assert!(!is_safe_key(""));
    }

    #[test]
    fn dir_for_joins_root_and_id() {
        let dir = dir_for(std::path::Path::new("data"), "clock");
        assert_eq!(dir, std::path::Path::new("data").join("clock"));
    }
}
