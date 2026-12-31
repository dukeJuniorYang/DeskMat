//! shell 侧文件型配置存储（清单 D1.2）。
//!
//! core 提供 [`ConfigStore`] 端口；本模块给出生产用文件实现：内存持有键值表，
//! 每次写入先持久化到 JSON 文件，再向各订阅者推送变更记录。类型 / 取值范围校验由
//! [`deskmat_core::ValidatingConfigStore`] 包装层在组装时接入（D2.2）；损坏文件的读取与备份恢复
//! 见 [`crate::config_file`]。
//!
//! 落盘格式为带版本号的信封：
//!
//! ```json
//! {
//!   "configVersion": 1,
//!   "entries": { "theme": "dark" }
//! }
//! ```
//!
//! 读取时兼容无 `entries` 包裹的旧平铺对象；非标量（对象 / 数组 / null）条目不进入键值表。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Mutex;

use deskmat_core::config::{
    ConfigChange, ConfigChangeSubscriber, ConfigStore, MigrationChain, VersionedConfig,
};
use deskmat_core::error::Result;
use serde_json::Value;

/// 配置文件当前版本号（落盘 `configVersion` 字段）。
pub const CURRENT_CONFIG_VERSION: u32 = 1;
/// 持久化信封中承载键值表的字段名。
const ENTRIES_FIELD: &str = "entries";
/// 持久化信封中承载版本号的字段名。
const VERSION_FIELD: &str = "configVersion";

/// 文件型配置存储。
///
/// 键值表常驻内存；写入后整体回写文件。订阅者各自持有独立的变更队列，
/// 订阅方全部释放后对应发送端被清理。
#[derive(Debug)]
pub struct FileConfigStore {
    path: PathBuf,
    entries: Mutex<BTreeMap<String, String>>,
    subscribers: Mutex<Vec<Sender<ConfigChange>>>,
}

impl FileConfigStore {
    /// 用给定键值表直接打开文件存储（迁移完成后载入）。
    pub fn open_entries(path: PathBuf, entries: BTreeMap<String, String>) -> Self {
        Self {
            path,
            entries: Mutex::new(entries),
            subscribers: Mutex::new(Vec::new()),
        }
    }

    /// 当前条目数量。
    pub fn len(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// 是否没有任何条目。
    #[allow(dead_code)] // 与 len / keys 配套，供诊断与消费方使用
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 当前全部键，按字典序返回。
    #[allow(dead_code)] // 与 len / keys 配套，供诊断与消费方使用
    pub fn keys(&self) -> Vec<String> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// 把当前键值表序列化为信封并回写到文件；父目录缺失时先创建。
    fn persist(&self, entries: &BTreeMap<String, String>) -> Result<()> {
        let envelope = serde_json::json!({
            VERSION_FIELD: CURRENT_CONFIG_VERSION,
            ENTRIES_FIELD: entries,
        });
        let text = serde_json::to_string_pretty(&envelope)
            .map_err(|err| deskmat_core::error::Error::Config(format!("序列化配置失败: {err}")))?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&self.path, text)?;
        Ok(())
    }
}

impl ConfigStore for FileConfigStore {
    fn get(&self, key: &str) -> Option<String> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(key)
            .cloned()
    }

    fn entries(&self) -> Vec<(String, String)> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }

    fn set(&mut self, key: &str, value: String) -> Result<()> {
        let old_value = {
            let guard = self
                .entries
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.get(key).cloned()
        };
        let mut next = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        next.insert(key.to_owned(), value.clone());

        // 先持久化成功，再提交到内存表；回写失败时内存表保持原样，不产生半写状态。
        self.persist(&next)?;

        let mut guard = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = next;
        drop(guard);

        let change = ConfigChange::new(key, old_value, Some(value));
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        subscribers.retain(|tx| tx.send(change.clone()).is_ok());
        Ok(())
    }

    fn subscribe(&self) -> Box<dyn ConfigChangeSubscriber> {
        let (tx, rx) = mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(tx);
        Box::new(FileConfigSubscriber { rx })
    }
}

/// 文件型配置存储的变更订阅者。
#[derive(Debug)]
struct FileConfigSubscriber {
    rx: Receiver<ConfigChange>,
}

impl ConfigChangeSubscriber for FileConfigSubscriber {
    fn try_recv(&mut self) -> Option<ConfigChange> {
        self.rx.try_recv().ok()
    }
}

/// 把配置 JSON 解析为版本化配置快照：读取 `configVersion`，扁平化标量条目。
///
/// 缺少版本号字段时按当前版本处理；版本号存在但非数值时按 legacy 处理。
pub fn parse_versioned(value: &Value) -> VersionedConfig {
    let version = match value.get(VERSION_FIELD).and_then(|v| v.as_u64()) {
        Some(number) => number as u32,
        None => CURRENT_CONFIG_VERSION,
    };
    VersionedConfig::new(version, flatten_entries(value))
}

/// 当前版本的配置迁移链。
///
/// 当前为 v1，空链；后续出现 v2 时在此注册 v1→v2 的迁移步骤。迁移在工作副本上执行，
/// 失败时原配置文件不被覆写（D3.3）。
pub fn build_migration_chain() -> MigrationChain {
    MigrationChain::new(CURRENT_CONFIG_VERSION)
}

/// 一份空的当前版本配置（迁移失败 / 文件缺失时回退用）。
pub fn empty_versioned() -> VersionedConfig {
    VersionedConfig::new(CURRENT_CONFIG_VERSION, BTreeMap::new())
}

/// 把配置 JSON 扁平化为键值表；兼容信封与旧平铺对象，非标量条目跳过。
fn flatten_entries(value: &Value) -> BTreeMap<String, String> {
    let map = match value {
        Value::Object(map) => match map.get(ENTRIES_FIELD) {
            Some(Value::Object(inner)) => inner,
            _ => map,
        },
        _ => return BTreeMap::new(),
    };

    let mut entries = BTreeMap::new();
    for (key, raw) in map {
        if let Some(scalar) = scalar_to_string(raw) {
            entries.insert(key.clone(), scalar);
        }
    }
    entries
}

/// 标量 JSON 值转字符串；对象 / 数组 / null 返回 `None`。
fn scalar_to_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Number(number) => Some(number.to_string()),
        Value::Null | Value::Array(_) | Value::Object(_) => None,
    }
}

/// 读取路径上的只读辅助：路径字段用于持久化，测试可经此查看。
impl FileConfigStore {
    /// 存储文件路径。
    #[allow(dead_code)] // 运行时诊断 / 快照接入后使用
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::testing::config_store_contract;
    use std::time::SystemTime;

    fn test_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("deskmat-store-{tag}-{stamp}"))
    }

    #[test]
    fn loads_scalar_entries_from_envelope() {
        let value = serde_json::json!({
            VERSION_FIELD: 1,
            ENTRIES_FIELD: { "theme": "dark", "enabled": true, "count": 3 }
        });

        let parsed = parse_versioned(&value);
        let store = FileConfigStore::open_entries(PathBuf::from("unused.json"), parsed.entries);
        assert_eq!(store.get("theme").as_deref(), Some("dark"));
        assert_eq!(store.get("enabled").as_deref(), Some("true"));
        assert_eq!(store.get("count").as_deref(), Some("3"));
        assert_eq!(store.len(), 3);
    }

    #[test]
    fn tolerates_legacy_flat_object_and_skips_non_scalar() {
        let value = serde_json::json!({
            "opacity": 0.8,
            "nested": { "a": 1 },
            "items": [1, 2],
            "nothing": null
        });

        let parsed = parse_versioned(&value);
        let store = FileConfigStore::open_entries(PathBuf::from("unused.json"), parsed.entries);
        assert_eq!(store.get("opacity").as_deref(), Some("0.8"));
        assert!(store.get("nested").is_none());
        assert!(store.get("items").is_none());
        assert!(store.get("nothing").is_none());
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn parse_extracts_version_and_entries() {
        let value = serde_json::json!({
            VERSION_FIELD: 2,
            ENTRIES_FIELD: { "theme": "dark", "enabled": true }
        });
        let versioned = parse_versioned(&value);
        assert_eq!(versioned.version, 2);
        assert_eq!(
            versioned.entries.get("theme").map(String::as_str),
            Some("dark")
        );
        assert_eq!(
            versioned.entries.get("enabled").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn missing_version_defaults_to_current() {
        let value = serde_json::json!({ "opacity": 0.8 });
        let versioned = parse_versioned(&value);
        assert_eq!(versioned.version, CURRENT_CONFIG_VERSION);
        assert_eq!(
            versioned.entries.get("opacity").map(String::as_str),
            Some("0.8")
        );
    }

    #[test]
    fn migration_chain_preserves_current_entries() -> Result<()> {
        let value = serde_json::json!({
            VERSION_FIELD: 1,
            ENTRIES_FIELD: { "theme": "light" }
        });
        let parsed = parse_versioned(&value);
        let migrated = build_migration_chain().migrate(&parsed)?;
        assert_eq!(migrated.version, CURRENT_CONFIG_VERSION);
        assert_eq!(
            migrated.entries.get("theme").map(String::as_str),
            Some("light")
        );
        Ok(())
    }

    #[test]
    fn set_persists_and_reload_reflects_value() -> Result<()> {
        let dir = test_dir("persist");
        let path = dir.join("config.json");
        let mut store = FileConfigStore::open_entries(path.clone(), BTreeMap::new());

        assert!(store.set("theme", "light".to_string()).is_ok());
        assert_eq!(store.get("theme").as_deref(), Some("light"));

        // 重新从落盘文件打开，验证写入确实持久化。
        let text = fs::read_to_string(&path)?;
        let saved: Value = serde_json::from_str(&text).map_err(|err| {
            deskmat_core::error::Error::Config(format!("解析落盘配置失败: {err}"))
        })?;
        let reopened = FileConfigStore::open_entries(path.clone(), parse_versioned(&saved).entries);
        assert_eq!(reopened.get("theme").as_deref(), Some("light"));
        assert_eq!(saved[VERSION_FIELD], CURRENT_CONFIG_VERSION);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn set_pushes_change_with_old_and_new_value() -> Result<()> {
        let dir = test_dir("notify");
        let path = dir.join("config.json");
        let mut store = FileConfigStore::open_entries(path.clone(), BTreeMap::new());
        let mut subscriber = store.subscribe();

        assert!(store.set("opacity", "0.5".to_string()).is_ok());
        let first = subscriber.try_recv();
        match first {
            Some(change) => {
                assert_eq!(change.key, "opacity");
                assert!(change.old_value.is_none());
                assert_eq!(change.new_value.as_deref(), Some("0.5"));
            }
            None => return Err(deskmat_core::error::Error::Config("缺少变更通知".into())),
        }

        assert!(store.set("opacity", "0.9".to_string()).is_ok());
        let second = subscriber.try_recv();
        match second {
            Some(change) => {
                assert_eq!(change.old_value.as_deref(), Some("0.5"));
                assert_eq!(change.new_value.as_deref(), Some("0.9"));
            }
            None => {
                return Err(deskmat_core::error::Error::Config(
                    "缺少二次变更通知".into(),
                ))
            }
        }
        assert!(subscriber.try_recv().is_none());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn failed_persist_keeps_in_memory_table_unchanged() -> Result<()> {
        // 路径指向一个已存在的目录，回写文件必然失败；此时内存表不得被半写。
        let dir = test_dir("readonly");
        fs::create_dir_all(&dir)?;
        let mut store = FileConfigStore::open_entries(dir.clone(), BTreeMap::new());

        let blocked = store.set("theme", "dark".to_string());
        assert!(blocked.is_err(), "写入目录路径必须失败");
        assert!(store.is_empty(), "持久化失败时内存表不得提交条目");

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn satisfies_core_contract() -> Result<()> {
        let dir = test_dir("contract");
        let path = dir.join("config.json");
        let mut store = FileConfigStore::open_entries(path, BTreeMap::new());
        config_store_contract(&mut store);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
