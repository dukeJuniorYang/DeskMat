//! 诊断快照的 shell IO：最近日志收集（对应清单 E5.1）。
//!
//! 脱敏决策在 core；本模块只负责读取日志文件、按最近优先选取并把每个文件截断到片段大小。
//! 系统信息读取、插件/配置汇总与 zip 打包仍留后续步骤。

use std::fs;
use std::io;
use std::path::Path;

use deskmat_core::diagnostic::LogExcerpt;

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
