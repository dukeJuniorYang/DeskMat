//! 公开 API 基线比对（对应清单 A2.3 / H2.1）。
//!
//! 重新生成 deskmat-core 的公开 API 清单，与仓库根目录的 `api.txt` 逐条比对；
//! 出现新增、删除或改动的公开符号时以非零退出码失败。`--update` 用当前 API 刷新基线。

use crate::process::run_capture;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

/// 生成当前公开 API（生产默认特征集，省略 blanket / auto trait / derived 实现噪声）。
fn current_api() -> Option<Vec<String>> {
    let mut lines = run_capture(
        "cargo",
        &["+nightly", "public-api", "-p", "deskmat-core", "-sss"],
    )?;
    lines.retain(|line| !line.is_empty());
    lines.sort();
    Some(lines)
}

/// 执行基线比对；`update` 为真时用当前清单刷新 `api.txt`。通过返回 `true`。
pub(crate) fn check(root: &Path, update: bool) -> bool {
    let Some(current) = current_api() else {
        return false;
    };

    let baseline = root.join("api.txt");
    if update {
        return write_baseline(&baseline, &current);
    }

    let Ok(baseline_text) = fs::read_to_string(&baseline) else {
        eprintln!("无法读取基线: {}", baseline.display());
        return false;
    };
    let baseline_lines: Vec<String> = baseline_text
        .lines()
        .filter(|line| !line.is_empty() && *line != "#" && !line.starts_with("# "))
        .map(str::to_string)
        .collect();

    let base: HashSet<&String> = HashSet::from_iter(baseline_lines.iter());
    let cur: HashSet<&String> = HashSet::from_iter(current.iter());

    let added: Vec<&String> = cur.iter().filter(|s| !base.contains(*s)).copied().collect();
    let removed: Vec<&String> = base.iter().filter(|s| !cur.contains(*s)).copied().collect();

    if !added.is_empty() || !removed.is_empty() {
        eprintln!("公开 API 与基线不一致:");
        if !added.is_empty() {
            eprintln!("  新增:");
            for sym in &added {
                eprintln!("    + {sym}");
            }
        }
        if !removed.is_empty() {
            eprintln!("  删除:");
            for sym in &removed {
                eprintln!("    - {sym}");
            }
        }
        eprintln!("如为有意变更，请运行: cargo xtask api --update");
        return false;
    }

    eprintln!("公开 API 与基线一致 ({} 个符号)", current.len());
    true
}

/// 用当前公开 API 清单刷新基线文件（UTF-8 无 BOM，LF 换行）。
fn write_baseline(baseline: &Path, current: &[String]) -> bool {
    let header = [
        "# DeskMat 公开 API 基线（deskmat-core）",
        "# 生成命令: cargo +nightly public-api -p deskmat-core -sss",
        "# 说明: 仅记录生产默认特征集（不含 testing feature 的测试替身与契约函数）。",
        "# 比对: cargo xtask api 重新生成清单并与本文件比对；CI 中意外新增/删除公开符号即失败。",
        "#",
    ];

    let mut body = String::new();
    for line in header {
        body.push_str(line);
        body.push('\n');
    }
    for line in current {
        body.push_str(line);
        body.push('\n');
    }

    match fs::write(baseline, body) {
        Ok(()) => {
            eprintln!(
                "已刷新 API 基线: {} ({} 个符号)",
                baseline.display(),
                current.len()
            );
            true
        }
        Err(err) => {
            eprintln!("写入基线失败: {err}");
            false
        }
    }
}
