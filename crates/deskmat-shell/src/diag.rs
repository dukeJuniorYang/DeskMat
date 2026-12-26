//! 诊断快照的 shell IO：最近日志收集、快照组装与脱敏汇总（对应清单 E5.1 / E5.2）。
//!
//! 脱敏决策在 core；本模块只负责读取日志文件、收集运行环境中的敏感字面量、
//! 汇总系统信息并调用 core 的脱敏流程。插件/配置汇总待对应子系统落地；
//! JSON 序列化与 zip 打包留后续步骤。

use std::env;
use std::fs;
use std::io;
use std::path::Path;

use deskmat_core::diagnostic::{DiagnosticSnapshot, LogExcerpt, SystemInfo};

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

/// 组装脱敏前快照：版本 + 系统信息 + 最近日志。
///
/// 插件与配置汇总待插件注册表、配置存储等子系统落地后填充；当前为空。
#[allow(dead_code)] // 快照触发动作接入后由诊断导出流程调用
pub fn build_snapshot() -> io::Result<DiagnosticSnapshot> {
    let system = system_info();
    let mut snapshot = DiagnosticSnapshot::new(env!("CARGO_PKG_VERSION"), system);
    snapshot.logs = collect_recent_logs()?;
    Ok(snapshot)
}

/// 组装脱敏后的快照：收集敏感字面量后调用 core 脱敏决策，返回可安全导出的副本。
#[allow(dead_code)] // 快照触发动作接入后由诊断导出流程调用
pub fn build_sanitized_snapshot() -> io::Result<DiagnosticSnapshot> {
    let snapshot = build_snapshot()?;
    let literals = collect_sensitive_literals();
    Ok(snapshot.sanitized(&literals))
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
