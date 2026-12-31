//! 诊断快照的 shell IO：最近日志收集、快照组装、脱敏汇总与归档导出（清单 E5.1 / E5.2）。
//!
//! 脱敏决策在 core；本模块只负责读取日志文件、收集运行环境中的敏感字面量、
//! 汇总系统信息并调用 core 的脱敏流程。序列化与归档方案见 ADR-0002：
//! shell 侧把脱敏快照映射为 JSON，由 archive 模块打包为 STORE-only ZIP。
//! 插件/配置汇总待对应子系统落地；快照触发动作尚未接线。

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use deskmat_core::config::ConfigStore;
use deskmat_core::diagnostic::{
    ConfigEntry, DiagnosticSnapshot, FailedPlugin, LoadedPlugin, LogExcerpt, SystemInfo,
};
use deskmat_core::lifecycle::AppState;
use serde_json::Value;

use crate::archive::{write_zip_file, ZipEntry};
use crate::plugin_registry::PluginRegistry;

/// 快照最多附带的日志文件数。
pub const MAX_LOG_FILES: usize = 2;
/// 单个日志文件纳入快照的最大字符数（仅保留尾部片段）。
pub const MAX_EXCERPT_CHARS: usize = 4096;

/// 收集最近日志为片段。
///
/// 按修改时间倒序取最近 `max_files` 个日志文件，每个文件仅保留尾部 `max_chars` 字符；
/// 文件内容按丢失的 UTF-8 序列做无损替换，避免非法字节导致读取失败。
#[allow(dead_code)] // 快照触发动作接入后由诊断导出流程调用
pub fn collect_log_excerpts(
    dir: &Path,
    max_files: usize,
    max_chars: usize,
) -> io::Result<Vec<LogExcerpt>> {
    let mut files = crate::log::list_log_files(dir)?;
    files.sort_by(|a, b| {
        b.last_modified
            .cmp(&a.last_modified)
            .then_with(|| b.name.cmp(&a.name))
    });

    let mut excerpts = Vec::new();
    for file in files.into_iter().take(max_files) {
        let text = read_excerpt(&dir.join(&file.name), max_chars)?;
        excerpts.push(LogExcerpt {
            file_name: file.name,
            text,
        });
    }
    Ok(excerpts)
}

/// 用默认日志目录与默认上限收集最近日志。
#[allow(dead_code)] // 快照触发动作接入后由诊断导出流程调用
pub fn collect_recent_logs() -> io::Result<Vec<LogExcerpt>> {
    let dir = crate::log::resolve_log_dir()?;
    collect_log_excerpts(&dir, MAX_LOG_FILES, MAX_EXCERPT_CHARS)
}

/// 汇总系统信息：操作系统族与处理器架构。
///
/// 暂取 std 提供的粗粒度信息；具体 Windows 版本/版本名待平台查询层补充。
fn system_info() -> SystemInfo {
    SystemInfo {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
    }
}

/// 收集运行环境中的敏感字面量（用户目录、用户名、日志目录路径），
/// 传入 core 脱敏流程，把文本中出现的这些值替换为占位符。
pub fn collect_sensitive_literals() -> Vec<String> {
    let mut literals = Vec::new();
    for var in ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "USERNAME"] {
        if let Ok(value) = env::var(var) {
            if !value.is_empty() {
                literals.push(value);
            }
        }
    }
    if let Ok(dir) = crate::log::resolve_log_dir() {
        if let Some(path) = dir.to_str() {
            if !path.is_empty() {
                literals.push(path.to_string());
            }
        }
    }
    literals
}

/// 组装脱敏前快照：版本 + 系统信息 + 插件已加载/未加载概要 + 当前配置 + 最近日志。
///
/// 配置条目在脱敏副本阶段按敏感键名 / 已知字面量过滤；快照触发动作尚未接线。
#[allow(dead_code)] // 快照触发动作接入后由诊断导出流程调用
pub fn build_snapshot(
    registry: &PluginRegistry,
    config: &dyn ConfigStore,
    app_state: AppState,
) -> io::Result<DiagnosticSnapshot> {
    let system = system_info();
    let mut snapshot = DiagnosticSnapshot::new(env!("CARGO_PKG_VERSION"), system);
    snapshot.app_state = app_state;

    snapshot.plugins = registry
        .loaded_manifests()
        .into_iter()
        .map(|manifest| LoadedPlugin {
            id: manifest.id.clone(),
            name: manifest.display_name.clone(),
            version: manifest.version.clone(),
        })
        .collect();

    snapshot.failed_plugins = registry
        .failures()
        .iter()
        .map(|failure| {
            FailedPlugin::new(
                failure.plugin_id.clone(),
                failure.source.clone(),
                failure.issues.clone(),
            )
        })
        .collect();

    snapshot.config = config
        .entries()
        .into_iter()
        .map(|(key, value)| ConfigEntry::new(key, value, false))
        .collect();

    snapshot.logs = collect_recent_logs()?;
    Ok(snapshot)
}

/// 组装脱敏后的快照：收集敏感字面量后调用 core 脱敏决策，返回可安全导出的副本。
#[allow(dead_code)] // 快照触发动作接入后由诊断导出流程调用
pub fn build_sanitized_snapshot(
    registry: &PluginRegistry,
    config: &dyn ConfigStore,
    app_state: AppState,
) -> io::Result<DiagnosticSnapshot> {
    let snapshot = build_snapshot(registry, config, app_state)?;
    let literals = collect_sensitive_literals();
    Ok(snapshot.sanitized(&literals))
}

/// 把脱敏快照映射为 JSON 结构（DTO 不落地为独立类型，直接构造 [`Value`]）。
///
/// 输入必须已是脱敏副本；本函数不再做任何脱敏处理（ADR-0002 S-4）。
fn snapshot_to_value(snapshot: &DiagnosticSnapshot) -> Value {
    let plugins = snapshot
        .plugins
        .iter()
        .map(|plugin| {
            serde_json::json!({
                "id": plugin.id,
                "name": plugin.name,
                "version": plugin.version,
            })
        })
        .collect::<Vec<_>>();

    let failed_plugins = snapshot
        .failed_plugins
        .iter()
        .map(|failed| {
            serde_json::json!({
                "id": failed.id,
                "source": failed.source,
                "issues": failed.issues,
            })
        })
        .collect::<Vec<_>>();

    let config = snapshot
        .config
        .iter()
        .map(|entry| {
            serde_json::json!({
                "key": entry.key,
                "value": entry.value,
                "sensitive": entry.sensitive,
            })
        })
        .collect::<Vec<_>>();

    let logs = snapshot
        .logs
        .iter()
        .map(|excerpt| {
            serde_json::json!({
                "file_name": excerpt.file_name,
                "text": excerpt.text,
            })
        })
        .collect::<Vec<_>>();

    serde_json::json!({
        "app_version": snapshot.app_version,
        "app_state": snapshot.app_state.as_str(),
        "system": {
            "os": snapshot.system.os,
            "arch": snapshot.system.arch,
        },
        "plugins": plugins,
        "failed_plugins": failed_plugins,
        "config": config,
        "logs": logs,
    })
}

/// 解析诊断快照导出目录：日志目录同级的 `diag` 子目录。
fn resolve_diag_dir() -> io::Result<PathBuf> {
    let log_dir = crate::log::resolve_log_dir()?;
    let base = log_dir
        .parent()
        .ok_or_else(|| io::Error::other("日志目录缺少上级目录"))?;
    Ok(base.join("diag"))
}

/// 把快照打包为 ZIP 写入指定路径。
///
/// ZIP 内含 `snapshot.json`（结构化快照）与 `logs/<文件名>`（各段最近日志）。
/// 调用方须保证传入的是脱敏快照。
pub fn export_snapshot_zip(snapshot: &DiagnosticSnapshot, dest: &Path) -> io::Result<PathBuf> {
    let json =
        serde_json::to_string_pretty(&snapshot_to_value(snapshot)).map_err(io::Error::other)?;

    let mut entries = Vec::with_capacity(snapshot.logs.len() + 1);
    entries.push(ZipEntry {
        name: "snapshot.json".to_string(),
        data: json.into_bytes(),
    });
    for excerpt in &snapshot.logs {
        entries.push(ZipEntry {
            name: format!("logs/{}", excerpt.file_name),
            data: excerpt.text.as_bytes().to_vec(),
        });
    }

    write_zip_file(&entries, dest)?;
    Ok(dest.to_path_buf())
}

/// 组装脱敏快照并导出到默认诊断目录，返回生成的 ZIP 路径。
#[allow(dead_code)] // 快照触发动作接入后由诊断导出流程调用
pub fn export_diagnostic_zip(
    registry: &PluginRegistry,
    config: &dyn ConfigStore,
    app_state: AppState,
) -> io::Result<PathBuf> {
    let snapshot = build_sanitized_snapshot(registry, config, app_state)?;
    let dir = resolve_diag_dir()?;
    fs::create_dir_all(&dir)?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_millis();
    let dest = dir.join(format!("diagnostic-{stamp}.zip"));
    export_snapshot_zip(&snapshot, &dest)
}

/// 读取单个日志文件并截断到尾部 `max_chars` 字符。
fn read_excerpt(path: &Path, max_chars: usize) -> io::Result<String> {
    let bytes = fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(tail_chars(&text, max_chars))
}

/// 取文本尾部 `max_chars` 个字符，按字符边界截断。
fn tail_chars(text: &str, max_chars: usize) -> String {
    text.chars()
        .rev()
        .take(max_chars)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::read_zip;
    use deskmat_core::diagnostic::{ConfigEntry, FailedPlugin, LoadedPlugin};

    fn test_snapshot() -> DiagnosticSnapshot {
        let system = SystemInfo {
            os: "Windows".to_string(),
            arch: "x86_64".to_string(),
        };
        let mut snapshot = DiagnosticSnapshot::new("0.1.0", system);
        snapshot.app_state = AppState::Running;
        snapshot.plugins.push(LoadedPlugin {
            id: "pomodoro".to_string(),
            name: "Pomodoro".to_string(),
            version: "1.0.0".to_string(),
        });
        snapshot.failed_plugins.push(FailedPlugin::new(
            Some("notes".to_string()),
            "notes".to_string(),
            vec!["缺少 displayName".to_string()],
        ));
        snapshot
            .config
            .push(ConfigEntry::new("theme", "dark", false));
        snapshot.logs.push(LogExcerpt {
            file_name: "deskmat-2026-12-26.log".to_string(),
            text: "recent log line".to_string(),
        });
        snapshot
    }

    #[test]
    fn serializes_snapshot_fields_to_json() {
        let value = snapshot_to_value(&test_snapshot());

        assert_eq!(value["app_version"], "0.1.0");
        assert_eq!(value["app_state"], "running");
        assert_eq!(value["system"]["os"], "Windows");
        assert_eq!(value["system"]["arch"], "x86_64");
        assert_eq!(value["plugins"][0]["id"], "pomodoro");
        assert_eq!(value["failed_plugins"][0]["source"], "notes");
        assert_eq!(value["failed_plugins"][0]["issues"][0], "缺少 displayName");
        assert_eq!(value["config"][0]["key"], "theme");
        assert_eq!(value["logs"][0]["file_name"], "deskmat-2026-12-26.log");
    }

    #[test]
    fn export_zip_round_trips_snapshot_and_logs() -> io::Result<()> {
        let snapshot = test_snapshot();
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis();
        let dir = std::env::temp_dir().join(format!("deskmat-diag-test-{stamp}"));
        fs::create_dir_all(&dir)?;
        let dest = dir.join("diagnostic-test.zip");

        export_snapshot_zip(&snapshot, &dest)?;

        let bytes = fs::read(&dest)?;
        let entries = read_zip(&bytes)?;

        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_str()).collect();
        assert!(names.contains(&"snapshot.json"));
        assert!(names.contains(&"logs/deskmat-2026-12-26.log"));

        let json_entry = entries
            .iter()
            .find(|entry| entry.name == "snapshot.json")
            .ok_or_else(|| io::Error::other("缺少 snapshot.json"))?;
        let parsed: Value = serde_json::from_slice(&json_entry.data).map_err(io::Error::other)?;
        assert_eq!(parsed["app_version"], "0.1.0");
        assert_eq!(parsed["plugins"][0]["name"], "Pomodoro");

        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }
}
