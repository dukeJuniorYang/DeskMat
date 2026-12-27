//! 插件目录布局解析与命名 / 键校验（ADR-0005）。
//!
//! 代码 / 资源根与可写数据 / 缓存根分根；本模块只负责路径拼接与入口校验，
//! 目录扫描与文件存储见 [`crate::plugin_loader`] / [`crate::plugin_storage`]。
//! 路径穿越校验集中在 shell 入口，core 不接触文件系统。

use std::fs;
use std::path::PathBuf;

/// 插件清单固定文件名。
pub const MANIFEST_FILE: &str = "manifest.json";

/// L1（WASM）插件模块文件名（相对插件根目录）。
pub const PLUGIN_WASM_FILE: &str = "plugin.wasm";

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

/// 某插件目录下的 L1 模块资产路径：`<dir>\plugin.wasm`（不做存在性校验）。
pub fn wasm_asset_path(dir: &std::path::Path) -> PathBuf {
    dir.join(PLUGIN_WASM_FILE)
}

/// 卸载插件时清理其私有持久存储与缓存目录（D5.3）。
///
/// 先校验 id 字符集，拒绝任何含穿越成分的 id；目录不存在视为已清理。
/// 返回成功删除的目录数（0~2）。安装源目录（`plugins\<id>`）由卸载流程另行处理。
#[allow(dead_code)] // 卸载流程接线后启用
pub fn cleanup_plugin_dirs(
    data_root: &std::path::Path,
    cache_root: &std::path::Path,
    id: &str,
) -> std::io::Result<u8> {
    if !is_valid_id(id) {
        return Err(std::io::Error::other(format!("非法插件 id: {id}")));
    }
    let mut removed = 0u8;
    for root in [data_root, cache_root] {
        let dir = dir_for(root, id);
        match fs::remove_dir_all(&dir) {
            Ok(_) => removed += 1,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    Ok(removed)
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

    use std::time::SystemTime;

    fn cleanup_root(tag: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("deskmat-cleanup-{tag}-{stamp}"))
    }

    #[test]
    fn cleanup_removes_data_and_cache_dirs() -> std::io::Result<()> {
        let root = cleanup_root("remove");
        let data = root.join("data");
        let cache = root.join("cache");
        let data_id = data.join("clock");
        let cache_id = cache.join("clock");
        fs::create_dir_all(&data_id)?;
        fs::create_dir_all(&cache_id)?;
        fs::write(data_id.join("city.json"), "{}")?;

        let removed = cleanup_plugin_dirs(&data, &cache, "clock")?;
        assert_eq!(removed, 2);
        assert!(!data_id.exists());
        assert!(!cache_id.exists());

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }

    #[test]
    fn cleanup_tolerates_missing_and_rejects_invalid_id() -> std::io::Result<()> {
        let root = cleanup_root("missing");
        let data = root.join("data");
        let cache = root.join("cache");

        let removed = cleanup_plugin_dirs(&data, &cache, "clock")?;
        assert_eq!(removed, 0);

        let bad = cleanup_plugin_dirs(&data, &cache, "../clock");
        assert!(bad.is_err(), "穿越 id 必须拒绝删除");
        let upper = cleanup_plugin_dirs(&data, &cache, "Clock");
        assert!(upper.is_err(), "非法 id 必须拒绝删除");

        let _ = fs::remove_dir_all(&root);
        Ok(())
    }
}
