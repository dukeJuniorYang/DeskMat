//! 崩溃转储（minidump）的 Win32 实现（清单 E6.1）。
//!
//! 调用 `dbghelp!MiniDumpWriteDump` 把当前进程写入 `.dmp` 文件。异常处理器注册、
//! 单次崩溃只产生一份转储的去重，以及发布符号（PDB）打包，分别由运行时接线与
//! 发布流水线负责（E6.2）。

use deskmat_core::error::{Error, Result};
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::{MiniDumpWithDataSegs, MiniDumpWriteDump};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};

/// 把当前进程写入指定路径的 minidump 文件。
///
/// 转储类型为 [`MiniDumpWithDataSegs`]：包含线程栈与全局数据段，配合发布时随包
/// 分发的 PDB 符号即可还原调用栈。文件由本函数创建并截断。
#[allow(unsafe_code)]
pub fn write_minidump(dest: &Path) -> Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(Error::Io)?;
    }
    let file = File::create(dest).map_err(Error::Io)?;
    let handle = HANDLE(file.as_raw_handle());

    // SAFETY: 当前进程句柄为伪句柄，进程 ID 由系统返回；文件句柄来自刚打开的有效
    // `File`，转储类型合法；其余可选指针传空。`File` 在函数返回后才关闭。
    unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            handle,
            MiniDumpWithDataSegs,
            None,
            None,
            None,
        )
        .map_err(crate::error::map)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    #[test]
    fn writes_nonempty_minidump() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_err(|e| Error::InvalidState(e.to_string()))?
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("deskmat-dump-test-{stamp}"));
        let dest = dir.join("crash.dmp");

        write_minidump(&dest)?;

        let metadata = std::fs::metadata(&dest).map_err(Error::Io)?;
        assert!(metadata.len() > 0, "minidump 不得为空文件");

        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}
