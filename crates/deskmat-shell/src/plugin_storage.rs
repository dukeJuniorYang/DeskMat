//! 命名空间化的插件私有文件存储（ADR-0005、D5.1）。
//!
//! 每个 [`FilePluginStorage`] 绑定一个 [`StorageNamespace`]，数据落在
//! `<data_root>\<plugin_id>\` 下；跨插件目录天然隔离。键穿越校验在入口完成，
//! core 只提供命名空间决策，文件读写由本 shell 模块承担。

#![allow(dead_code)] // 插件注册表 / PluginContext 接入后启用本存储

use std::fs;
use std::path::{Path, PathBuf};

use deskmat_core::plugin::{PluginStorage, StorageNamespace};

use crate::plugin_dirs::{dir_for, is_safe_key};

/// 按插件命名空间落盘的私有存储。
#[derive(Debug)]
pub struct FilePluginStorage {
    dir: PathBuf,
}

impl FilePluginStorage {
    /// 用数据根与插件命名空间构造存储；实际目录为 `<data_root>\<plugin_id>\`。
    pub fn new(data_root: &Path, namespace: &StorageNamespace) -> Self {
        Self {
            dir: dir_for(data_root, &namespace.plugin_id),
        }
    }

    /// 校验键并解析到存储目录内的文件路径；越界键返回 `None`。
    fn resolve(&self, key: &str) -> Option<PathBuf> {
        if is_safe_key(key) {
            Some(self.dir.join(key))
        } else {
            None
        }
    }

    /// 存储目录（供诊断 / 卸载清理使用）。
    #[allow(dead_code)] // 运行时注册表与卸载流程接入后使用
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl PluginStorage for FilePluginStorage {
    fn get(&self, key: &str) -> Option<String> {
        let path = self.resolve(key)?;
        fs::read_to_string(path).ok()
    }

    fn set(&mut self, key: &str, value: &str) {
        let Some(path) = self.resolve(key) else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, value);
    }

    fn remove(&mut self, key: &str) {
        let Some(path) = self.resolve(key) else {
            return;
        };
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn test_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("deskmat-data-{tag}-{stamp}"))
    }

    #[test]
    fn set_get_remove_roundtrip() {
        let root = test_dir("roundtrip");
        let ns = StorageNamespace::new("clock");
        let mut storage = FilePluginStorage::new(&root, &ns);

        storage.set("city", "Beijing");
        assert_eq!(storage.get("city").as_deref(), Some("Beijing"));

        storage.remove("city");
        assert!(storage.get("city").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn namespaces_are_isolated() {
        let root = test_dir("isolated");
        let clock = StorageNamespace::new("clock");
        let weather = StorageNamespace::new("weather");
        let mut clock_store = FilePluginStorage::new(&root, &clock);
        let weather_store = FilePluginStorage::new(&root, &weather);

        clock_store.set("city", "Beijing");
        assert!(weather_store.get("city").is_none());
        assert_eq!(clock_store.get("city").as_deref(), Some("Beijing"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn traversal_key_is_rejected() {
        let root = test_dir("traversal");
        let ns = StorageNamespace::new("clock");
        let mut storage = FilePluginStorage::new(&root, &ns);

        storage.set("../secret", "x");
        storage.set("..\\secret", "x");
        assert!(storage.get("../secret").is_none());
        assert!(storage.get("..\\secret").is_none());

        let _ = fs::remove_dir_all(&root);
    }
}
