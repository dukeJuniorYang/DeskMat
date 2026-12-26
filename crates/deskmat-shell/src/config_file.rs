//! shell 侧配置文件读取与损坏恢复（清单 D6.1 / D6.2）。
//!
//! core 提供配置 schema、类型校验与版本迁移模型；本模块负责文件读取。读取时遇到
//! 非法 JSON：不向上抛出导致启动失败，把原文件重命名为 `.bak` 保留，回退空默认配置。
//! 解析结果交给 [`crate::config_store`] 的文件型存储接入校验与持久化（D1.2）。

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// 配置文件名。
const CONFIG_FILE: &str = "config.json";
/// 损坏备份文件后缀。
const BACKUP_SUFFIX: &str = ".bak";

/// 配置加载结果状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConfigLoadStatus {
    /// 配置文件不存在，使用空默认配置。
    Missing,
    /// 文件存在且解析成功。
    Loaded,
    /// 文件损坏，已备份为 `.bak`，回退空默认配置。
    Corrupted,
}

/// 配置加载结果。
#[derive(Debug, Clone)]
#[non_exhaustive]
#[allow(dead_code)] // 文件型配置存储接入后消费 value / backup 字段
pub struct ConfigLoadOutcome {
    /// 加载状态。
    pub status: ConfigLoadStatus,
    /// 解析成功时的配置 JSON；损坏 / 缺失时为空对象。
    pub value: Value,
    /// 损坏时保留的备份文件路径；否则为 `None`。
    pub backup: Option<PathBuf>,
}

/// 解析配置文件路径：优先 `%LOCALAPPDATA%\DeskMat\config.json`，回退 `%USERPROFILE%`。
pub fn resolve_config_path() -> io::Result<PathBuf> {
    let base = env::var("LOCALAPPDATA")
        .or_else(|_| env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(io::Error::other)?;
    Ok(base.join("DeskMat").join(CONFIG_FILE))
}

/// 读取配置文件；损坏时备份原文件并回退默认配置（D6.1 / D6.2）。
///
/// - 文件不存在：返回 [`ConfigLoadStatus::Missing`]；
/// - JSON 合法：返回 [`ConfigLoadStatus::Loaded`] 与解析结果；
/// - JSON 非法：原文件重命名为 `<配置名>.bak` 覆盖旧备份，返回
///   [`ConfigLoadStatus::Corrupted`] 与空对象，不报错中断启动流程。
pub fn load_with_recovery(path: &Path) -> io::Result<ConfigLoadOutcome> {
    if !path.exists() {
        return Ok(ConfigLoadOutcome {
            status: ConfigLoadStatus::Missing,
            value: empty_object(),
            backup: None,
        });
    }

    let text = fs::read_to_string(path)?;
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => Ok(ConfigLoadOutcome {
            status: ConfigLoadStatus::Loaded,
            value,
            backup: None,
        }),
        Err(_) => {
            let backup = back_up(path)?;
            tracing::warn!("配置文件损坏，已备份到 {}，回退默认配置", backup.display());
            Ok(ConfigLoadOutcome {
                status: ConfigLoadStatus::Corrupted,
                value: empty_object(),
                backup: Some(backup),
            })
        }
    }
}

/// 把损坏的原文件重命名为备份文件；已存在的旧备份先删除再覆盖。
fn back_up(path: &Path) -> io::Result<PathBuf> {
    let mut backup_os = path.as_os_str().to_owned();
    backup_os.push(BACKUP_SUFFIX);
    let backup = PathBuf::from(backup_os);
    if backup.exists() {
        fs::remove_file(&backup)?;
    }
    fs::rename(path, &backup)?;
    Ok(backup)
}

fn empty_object() -> Value {
    Value::Object(serde_json::Map::new())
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
        std::env::temp_dir().join(format!("deskmat-config-{tag}-{stamp}"))
    }

    fn write(path: &Path, content: &str) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, content)
    }

    #[test]
    fn missing_file_returns_default() -> io::Result<()> {
        let dir = test_dir("missing");
        let path = dir.join(CONFIG_FILE);

        let outcome = load_with_recovery(&path)?;
        assert_eq!(outcome.status, ConfigLoadStatus::Missing);
        assert!(outcome
            .value
            .as_object()
            .map(|o| o.is_empty())
            .unwrap_or(false));
        assert!(outcome.backup.is_none());

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn valid_json_is_parsed() -> io::Result<()> {
        let dir = test_dir("valid");
        let path = dir.join(CONFIG_FILE);
        write(&path, r#"{ "theme": "dark", "opacity": 0.8 }"#)?;

        let outcome = load_with_recovery(&path)?;
        assert_eq!(outcome.status, ConfigLoadStatus::Loaded);
        assert_eq!(outcome.value["theme"], "dark");
        assert_eq!(outcome.value["opacity"], 0.8);
        assert!(outcome.backup.is_none());
        assert!(path.exists(), "合法文件不得被移动");

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn corrupted_file_is_backed_up_and_falls_back() -> io::Result<()> {
        let dir = test_dir("corrupt");
        let path = dir.join(CONFIG_FILE);
        let bad = "{ this is not valid json ,,";
        write(&path, bad)?;

        let outcome = load_with_recovery(&path)?;
        assert_eq!(outcome.status, ConfigLoadStatus::Corrupted);
        assert!(outcome
            .value
            .as_object()
            .map(|o| o.is_empty())
            .unwrap_or(false));

        let backup = match &outcome.backup {
            Some(path) => path,
            None => return Err(io::Error::other("损坏时必须返回备份路径")),
        };
        assert!(backup.exists(), "原文件必须被保留为 .bak");
        assert!(!path.exists(), "损坏原文件被重命名后不再留在原位");
        assert_eq!(fs::read_to_string(backup)?, bad, "备份内容必须是原损坏文件");

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn new_backup_overwrites_old_one() -> io::Result<()> {
        let dir = test_dir("backup");
        let path = dir.join(CONFIG_FILE);
        let backup = path.with_extension("json.bak");

        write(&backup, "old backup content")?;
        write(&path, "{ also broken")?;

        let outcome = load_with_recovery(&path)?;
        assert_eq!(outcome.status, ConfigLoadStatus::Corrupted);
        assert_eq!(
            fs::read_to_string(backup)?,
            "{ also broken",
            "旧备份必须被覆盖"
        );

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
