//! 崩溃转储的 shell 接线（清单 E6.1 / E6.2）。
//!
//! 目录解析与文件名在此完成；minidump 写入由平台层 [`write_minidump`] 收口。
//! 当前只挂钩 Rust panic 路径；访问越界等 SEH 异常的 VEH 接入、单次崩溃去重，
//! 以及发布符号（PDB）随包分发，留待运行时与发布流水线落地。

use std::env;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use deskmat_platform_win32::write_minidump;

/// 解析崩溃转储目录：`%LOCALAPPDATA%\DeskMat\crash`，回退 `%USERPROFILE%`。
pub fn resolve_crash_dir() -> std::io::Result<PathBuf> {
    let base = env::var("LOCALAPPDATA")
        .or_else(|_| env::var("USERPROFILE"))
        .map(PathBuf::from)
        .map_err(std::io::Error::other)?;
    Ok(base.join("DeskMat").join("crash"))
}

/// 生成带毫秒时间戳的转储文件路径。
pub fn crash_dump_path() -> std::io::Result<PathBuf> {
    let dir = resolve_crash_dir()?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(std::io::Error::other)?
        .as_millis();
    Ok(dir.join(format!("crash-{stamp}.dmp")))
}

/// 安装 panic 钩子：panic 时写一份 minidump，再转交原钩子继续处理。
///
/// 仅覆盖 Rust panic；SEH 故障（访问越界等）的向量异常处理器待运行时接线。
pub fn install_panic_dumper() -> Result<(), String> {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Ok(path) = crash_dump_path() {
            if let Err(err) = write_minidump(&path) {
                tracing::warn!("写入崩溃转储失败: {err}");
            }
        }
        previous(info);
    }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_dump_path_is_under_crash_dir() -> std::io::Result<()> {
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
}
