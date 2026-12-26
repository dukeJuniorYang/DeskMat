//! 崩溃转储与崩溃记录的 shell 接线（清单 B5.1 / B5.2 / E6.1 / E6.2）。
//!
//! 目录解析、计数持久化与崩溃记录在此完成；minidump 写入由平台层
//! [`write_minidump`] 收口。当前只挂钩 Rust panic 路径；访问越界等 SEH
//! 异常的 VEH 接入、单次崩溃去重，以及发布符号（PDB）随包分发，留待运行时
//! 与发布流水线落地。

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use deskmat_platform_win32::write_minidump;
use serde_json::Value;

/// 连续崩溃计数持久化文件名。
const COUNT_FILE: &str = "consecutive.json";
/// 崩溃记录文件名前缀。
const RECORD_PREFIX: &str = "record-";
/// 崩溃记录文件名后缀。
const RECORD_SUFFIX: &str = ".json";

/// 解析崩溃转储目录：`%LOCALAPPDATA%\DeskMat\crash`，回退 `%USERPROFILE%`。
pub fn resolve_crash_dir() -> io::Result<PathBuf> {
    let base = env::var("LOCALAPPDATA")
        .or_else(|_| env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(io::Error::other)?;
    Ok(base.join("DeskMat").join("crash"))
}

/// 生成带毫秒时间戳的转储文件路径。
pub fn crash_dump_path() -> io::Result<PathBuf> {
    let dir = resolve_crash_dir()?;
    let stamp = now_millis()?;
    Ok(dir.join(format!("crash-{stamp}.dmp")))
}

/// 读取持久化的连续崩溃次数；文件缺失或损坏时按 0 处理。
pub fn read_consecutive() -> io::Result<u32> {
    let dir = resolve_crash_dir()?;
    read_consecutive_in(&dir)
}

/// 持久化连续崩溃次数。
pub fn write_consecutive(count: u32) -> io::Result<()> {
    let dir = resolve_crash_dir()?;
    write_consecutive_in(&dir, count)
}

/// 写入一条带时间戳的崩溃记录（B5.1），返回记录文件路径。
pub fn write_crash_record(detail: &str) -> io::Result<PathBuf> {
    let dir = resolve_crash_dir()?;
    write_record_in(&dir, detail)
}

fn now_millis() -> io::Result<u128> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .map_err(io::Error::other)
}

fn count_path_in(dir: &Path) -> PathBuf {
    dir.join(COUNT_FILE)
}

fn read_consecutive_in(dir: &Path) -> io::Result<u32> {
    let path = count_path_in(dir);
    if !path.exists() {
        return Ok(0);
    }
    let text = fs::read_to_string(&path)?;
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(_) => return Ok(0),
    };
    Ok(value
        .get("consecutive")
        .and_then(|v| v.as_u64())
        .map(|n| n as u32)
        .unwrap_or(0))
}

fn write_consecutive_in(dir: &Path, count: u32) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let value = serde_json::json!({ "consecutive": count });
    fs::write(count_path_in(dir), serde_json::to_string_pretty(&value)?)
}

fn write_record_in(dir: &Path, detail: &str) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let stamp = now_millis()?;
    let path = dir.join(format!("{RECORD_PREFIX}{stamp}{RECORD_SUFFIX}"));
    let value = serde_json::json!({
        "timestamp_ms": stamp,
        "state": Value::Null,
        "detail": detail,
    });
    fs::write(&path, serde_json::to_string_pretty(&value)?)?;
    Ok(path)
}

/// 安装 panic 钩子：panic 时写 minidump、崩溃记录并累加连续崩溃计数，再转交
/// 原钩子继续处理。
///
/// 仅覆盖 Rust panic；SEH 故障（访问越界等）的向量异常处理器待运行时接线。
pub fn install_panic_dumper() -> Result<(), String> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let detail = format!("{info}");

        if let Ok(path) = crash_dump_path() {
            if let Err(err) = write_minidump(&path) {
                tracing::warn!("写入崩溃转储失败: {err}");
            }
        }
        if let Err(err) = write_crash_record(&detail) {
            tracing::warn!("写入崩溃记录失败: {err}");
        }
        let current = read_consecutive().unwrap_or(0);
        if let Err(err) = write_consecutive(current + 1) {
            tracing::warn!("持久化崩溃计数失败: {err}");
        }

        previous(info);
    }));
    Ok(())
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
        std::env::temp_dir().join(format!("deskmat-crash-{tag}-{stamp}"))
    }

    #[test]
    fn crash_dump_path_is_under_crash_dir() -> io::Result<()> {
        let path = crash_dump_path()?;
        assert!(path.extension().map(|ext| ext == "dmp").unwrap_or(false));
        assert!(path
            .file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.starts_with("crash-"))
            .unwrap_or(false));
        let parent = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(|s| s.to_string());
        assert_eq!(parent.as_deref(), Some("crash"));
        Ok(())
    }

    #[test]
    fn consecutive_count_round_trips() -> io::Result<()> {
        let dir = test_dir("count");
        assert_eq!(read_consecutive_in(&dir)?, 0);

        write_consecutive_in(&dir, 2)?;
        assert_eq!(read_consecutive_in(&dir)?, 2);

        write_consecutive_in(&dir, 0)?;
        assert_eq!(read_consecutive_in(&dir)?, 0);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn corrupted_count_file_falls_back_to_zero() -> io::Result<()> {
        let dir = test_dir("corrupt");
        fs::create_dir_all(&dir)?;
        fs::write(count_path_in(&dir), "{ not json")?;

        assert_eq!(read_consecutive_in(&dir)?, 0);

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    #[test]
    fn crash_record_carries_timestamp_and_detail() -> io::Result<()> {
        let dir = test_dir("record");
        let path = write_record_in(&dir, "index out of bounds: 5 > 3")?;

        let text = fs::read_to_string(&path)?;
        let value: Value = serde_json::from_str(&text)?;
        assert!(value.get("timestamp_ms").and_then(|v| v.as_u64()).is_some());
        assert_eq!(value.get("state"), Some(&Value::Null));
        assert_eq!(
            value.get("detail"),
            Some(&Value::String("index out of bounds: 5 > 3".into()))
        );

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
