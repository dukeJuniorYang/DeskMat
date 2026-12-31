//! 命名空间化的插件私有文件存储（ADR-0005、D5.1）。
//!
//! 每个 [`FilePluginStorage`] 绑定一个 [`StorageNamespace`]，数据落在
//! `<data_root>\<plugin_id>\` 下；跨插件目录天然隔离。键穿越校验在入口完成，
//! core 只提供命名空间决策，文件读写由本 shell 模块承担。

#![allow(dead_code)] // 插件注册表 / PluginContext 接入后启用本存储

use std::fs;
use std::path::{Path, PathBuf};

use deskmat_core::plugin::{
    check_storage_quota, PluginStorage, StorageNamespace, STORAGE_QUOTA_BYTES,
};

use crate::plugin_dirs::{dir_for, is_safe_key};

/// 按插件命名空间落盘的私有存储。
#[derive(Debug)]
pub struct FilePluginStorage {
    dir: PathBuf,
    quota: u64,
}

impl FilePluginStorage {
    /// 用数据根与插件命名空间构造存储；实际目录为 `<data_root>\<plugin_id>\`，配额取 core 基线。
    pub fn new(data_root: &Path, namespace: &StorageNamespace) -> Self {
        Self {
            dir: dir_for(data_root, &namespace.plugin_id),
            quota: STORAGE_QUOTA_BYTES,
        }
    }

    /// 测试用：注入较小配额，便于覆盖超额拒绝路径。
    #[allow(dead_code)]
    fn with_quota(data_root: &Path, namespace: &StorageNamespace, quota: u64) -> Self {
        Self {
            dir: dir_for(data_root, &namespace.plugin_id),
            quota,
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

    /// 统计存储目录下当前已用字节；`exclude` 指向的目标文件不计入（覆盖写时按旧值扣除）。
    fn dir_bytes(&self, exclude: &Path) -> u64 {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return 0;
        };
        let mut total = 0u64;
        for entry in entries.flatten() {
            let path = entry.path();
            if path == exclude {
                continue;
            }
            if let Ok(meta) = entry.metadata() {
                if meta.is_file() {
                    total = total.saturating_add(meta.len());
                }
            }
        }
        total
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
        let incoming = u64::try_from(value.len()).unwrap_or(u64::MAX);
        let current = self.dir_bytes(&path);
        let decision = check_storage_quota(current, incoming, self.quota);
        if !decision.allowed() {
            tracing::warn!(plugin_key = key, "插件存储超出配额，拒绝写入");
            return;
        }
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
    use deskmat_core::testing::plugin_storage_contract;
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
    fn storage_files_land_in_per_namespace_dirs() {
        let root = test_dir("dirlayout");
        let clock = StorageNamespace::new("clock");
        let weather = StorageNamespace::new("weather");
        let mut clock_store = FilePluginStorage::new(&root, &clock);
        let weather_store = FilePluginStorage::new(&root, &weather);

        clock_store.set("city", "Beijing");

        let clock_file = clock_store.dir().join("city");
        let weather_file = weather_store.dir().join("city");
        assert!(clock_file.exists(), "clock 数据应落在 clock 专属目录");
        assert_eq!(
            fs::read_to_string(&clock_file).ok().as_deref(),
            Some("Beijing")
        );
        assert!(
            !weather_file.exists(),
            "跨命名空间目录不应出现 clock 的文件"
        );
        assert!(weather_store.get("city").is_none());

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

    #[test]
    fn rejects_write_over_quota() {
        let root = test_dir("quota");
        let ns = StorageNamespace::new("clock");
        let mut storage = FilePluginStorage::with_quota(&root, &ns, 10);

        storage.set("city", "12345");
        assert_eq!(storage.get("city").as_deref(), Some("12345"));

        storage.set("note", "1234567890");
        assert!(storage.get("note").is_none(), "超额写入必须被拒绝");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn satisfies_core_contract() {
        let root = test_dir("contract");
        let ns = StorageNamespace::new("clock");
        let mut storage = FilePluginStorage::new(&root, &ns);
        plugin_storage_contract(&mut storage);
        let _ = fs::remove_dir_all(&root);
    }
}
