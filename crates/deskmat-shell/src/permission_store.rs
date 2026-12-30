//! 授权状态落盘持久化（清单 B6.5）。
//!
//! core 只做纯决策与内存状态机；本模块负责把非缺省（已授予 / 已拒绝）授权状态序列化为
//! JSON 文件、启动读回与损坏回退。文件与 `config.json` 同目录，信封带版本号，便于后续
//! 迁移。落盘失败不阻断授权判定：内存状态保留，仅记告警（与配置存储写盘口径一致）。
//!
//! 落盘信封：
//!
//! ```json
//! {
//!   "permissionsVersion": 1,
//!   "entries": {
//!     "clock": { "notify": "granted", "badge": "denied" }
//!   }
//! }
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use deskmat_core::permission::PermissionState;

/// 授权快照：`plugin_id` → (`capability` → 非缺省状态)。
///
/// 缺省（[`PermissionState::Unknown`]）不落盘；重启后按未授予处理。
pub type PermissionSnapshot = BTreeMap<String, BTreeMap<String, PermissionState>>;

/// 持久化文件名（与 `config.json` 同目录）。
const PERMISSIONS_FILE: &str = "permissions.json";
/// 信封版本号字段名。
const VERSION_FIELD: &str = "permissionsVersion";
/// 信封授权条目字段名。
const ENTRIES_FIELD: &str = "entries";
/// 当前落盘格式版本号。
const CURRENT_VERSION: u32 = 1;

/// 已授予状态标签。
const GRANTED: &str = "granted";
/// 已拒绝状态标签。
const DENIED: &str = "denied";

/// 解析授权文件路径：优先 `%LOCALAPPDATA%\DeskMat\permissions.json`，回退 `%USERPROFILE%`。
pub fn resolve_permissions_path() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("."));
    base.join("DeskMat").join(PERMISSIONS_FILE)
}

/// 状态转落盘标签；[`PermissionState::Unknown`] 不持久化，返回 `None`。
fn state_label(state: PermissionState) -> Option<&'static str> {
    match state {
        PermissionState::Granted => Some(GRANTED),
        PermissionState::Denied => Some(DENIED),
        PermissionState::Unknown => None,
    }
}

/// 解析落盘标签；非法 / 未知标签返回 `None`。
fn parse_state(label: &str) -> Option<PermissionState> {
    match label {
        GRANTED => Some(PermissionState::Granted),
        DENIED => Some(PermissionState::Denied),
        _ => None,
    }
}

/// 从 JSON 值解析授权快照；非标量 / 非法状态条目跳过。
fn parse_snapshot(value: &serde_json::Value) -> PermissionSnapshot {
    let map = match value.get(ENTRIES_FIELD).and_then(|inner| inner.as_object()) {
        Some(inner) => inner,
        None => return PermissionSnapshot::new(),
    };
    let mut snapshot = PermissionSnapshot::new();
    for (plugin_id, raw_caps) in map {
        let Some(caps) = raw_caps.as_object() else {
            continue;
        };
        let mut entries = BTreeMap::new();
        for (capability, raw_state) in caps {
            let Some(label) = raw_state.as_str() else {
                continue;
            };
            if let Some(state) = parse_state(label) {
                entries.insert(capability.clone(), state);
            }
        }
        if !entries.is_empty() {
            snapshot.insert(plugin_id.clone(), entries);
        }
    }
    snapshot
}

/// 读取授权快照；文件缺失返回空快照；JSON 损坏记告警并回退空快照，不中断启动流程。
pub fn load_snapshot(path: &Path) -> PermissionSnapshot {
    if !path.exists() {
        return PermissionSnapshot::new();
    }
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "读取授权文件失败，回退空授权状态");
            return PermissionSnapshot::new();
        }
    };
    match serde_json::from_str::<serde_json::Value>(&text) {
        Ok(value) => parse_snapshot(&value),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "授权文件损坏，已回退空授权状态");
            PermissionSnapshot::new()
        }
    }
}

/// 把授权快照序列化为信封并回写到文件；父目录缺失时先创建。
pub fn save_snapshot(path: &Path, snapshot: &PermissionSnapshot) -> io::Result<()> {
    let mut entries = serde_json::Map::new();
    for (plugin_id, caps) in snapshot {
        let mut cap_map = serde_json::Map::new();
        for (capability, state) in caps {
            if let Some(label) = state_label(*state) {
                cap_map.insert(capability.clone(), serde_json::Value::from(label));
            }
        }
        if !cap_map.is_empty() {
            entries.insert(plugin_id.clone(), serde_json::Value::Object(cap_map));
        }
    }
    let envelope = serde_json::json!({
        VERSION_FIELD: CURRENT_VERSION,
        ENTRIES_FIELD: serde_json::Value::Object(entries),
    });
    let text = serde_json::to_string_pretty(&envelope)
        .map_err(|err| io::Error::other(format!("序列化授权快照失败: {err}")))?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)
}

/// 共享授权持久化句柄：注册表条目与宿主上下文共享同一实例，变更后同步内存快照并回写文件。
///
/// 句柄内部用独立 `Mutex` 保护快照；调用方持有权限检查点锁期间可记录变更，不反向持有
/// 句柄锁，避免与注册表条目锁交叉。
pub struct PermissionStore {
    inner: Mutex<PermissionStoreInner>,
}

struct PermissionStoreInner {
    path: PathBuf,
    snapshot: PermissionSnapshot,
}

impl PermissionStore {
    /// 打开持久化句柄并从文件读回初始快照。
    pub fn open(path: PathBuf) -> Self {
        let snapshot = load_snapshot(&path);
        Self {
            inner: Mutex::new(PermissionStoreInner { path, snapshot }),
        }
    }

    /// 记录某插件能力的最新状态；`Unknown` 移除对应条目，插件条目清空时移除插件键。
    pub fn record(&self, plugin_id: &str, capability: &str, state: PermissionState) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        match state {
            PermissionState::Unknown => {
                if let Some(caps) = guard.snapshot.get_mut(plugin_id) {
                    caps.remove(capability);
                    if caps.is_empty() {
                        guard.snapshot.remove(plugin_id);
                    }
                }
            }
            _ => {
                let caps = guard.snapshot.entry(plugin_id.to_owned()).or_default();
                caps.insert(capability.to_owned(), state);
            }
        }
    }

    /// 把当前快照整体回写到文件；失败时内存快照保留，仅记告警。
    pub fn persist(&self) {
        let snapshot = match self.inner.lock() {
            Ok(guard) => guard.snapshot.clone(),
            Err(poisoned) => poisoned.into_inner().snapshot.clone(),
        };
        let path = match self.inner.lock() {
            Ok(guard) => guard.path.clone(),
            Err(poisoned) => poisoned.into_inner().path.clone(),
        };
        if let Err(err) = save_snapshot(&path, &snapshot) {
            tracing::warn!(path = %path.display(), error = %err, "授权状态落盘失败");
        }
    }

    /// 当前授权快照克隆（供装配 / 汇总）。
    pub fn snapshot(&self) -> PermissionSnapshot {
        match self.inner.lock() {
            Ok(guard) => guard.snapshot.clone(),
            Err(poisoned) => poisoned.into_inner().snapshot.clone(),
        }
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
        std::env::temp_dir().join(format!("deskmat-perm-{tag}-{stamp}"))
    }

    fn sample() -> PermissionSnapshot {
        let mut clock = BTreeMap::new();
        clock.insert("notify".to_owned(), PermissionState::Granted);
        clock.insert("badge".to_owned(), PermissionState::Denied);
        let mut snapshot = PermissionSnapshot::new();
        snapshot.insert("clock".to_owned(), clock);
        snapshot
    }

    #[test]
    fn missing_file_loads_empty() {
        let dir = test_dir("missing");
        let path = dir.join(PERMISSIONS_FILE);
        assert!(load_snapshot(&path).is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_then_load_round_trip() -> io::Result<()> {
        let dir = test_dir("roundtrip");
        let path = dir.join(PERMISSIONS_FILE);
        let snapshot = sample();
        save_snapshot(&path, &snapshot)?;

        let loaded = load_snapshot(&path);
        assert_eq!(loaded, snapshot);
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn corrupted_file_falls_back_empty() -> io::Result<()> {
        let dir = test_dir("corrupt");
        let path = dir.join(PERMISSIONS_FILE);
        fs::create_dir_all(&dir)?;
        fs::write(&path, "{ broken ,, ")?;
        assert!(load_snapshot(&path).is_empty());
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn unknown_entries_are_not_written() -> io::Result<()> {
        let dir = test_dir("unknown");
        let path = dir.join(PERMISSIONS_FILE);
        let mut snapshot = sample();
        if let Some(caps) = snapshot.get_mut("clock") {
            caps.insert("progress".to_owned(), PermissionState::Unknown);
        }
        save_snapshot(&path, &snapshot)?;

        let loaded = load_snapshot(&path);
        let Some(caps) = loaded.get("clock") else {
            return Err(io::Error::other("缺少 clock 授权条目"));
        };
        assert!(!caps.contains_key("progress"), "Unknown 状态不得落盘");
        assert_eq!(caps.get("notify"), Some(&PermissionState::Granted));
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn store_record_unknown_prunes_entry() -> io::Result<()> {
        let dir = test_dir("store");
        let path = dir.join(PERMISSIONS_FILE);
        let store = PermissionStore::open(path.clone());
        store.record("clock", "notify", PermissionState::Granted);
        store.persist();

        let loaded = load_snapshot(&path);
        let Some(caps) = loaded.get("clock") else {
            return Err(io::Error::other("缺少 clock 授权条目"));
        };
        assert_eq!(caps.get("notify"), Some(&PermissionState::Granted));

        // 撤销回到 Unknown：条目被移除，插件键清空后一并删除。
        store.record("clock", "notify", PermissionState::Unknown);
        store.persist();
        let reloaded = load_snapshot(&path);
        assert!(reloaded.is_empty());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
