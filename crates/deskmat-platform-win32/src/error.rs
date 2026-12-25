//! Win32 错误到统一错误的转换。

use deskmat_core::error::Error;

/// 把 `windows` crate 的错误转换成 DeskMat 统一错误。
pub fn map(err: windows::core::Error) -> Error {
    Error::Platform(err.to_string())
}

/// 把 `windows` crate 的 `Result` 转换成 DeskMat 统一 `Result`。
pub fn map_result<T>(r: windows::core::Result<T>) -> deskmat_core::error::Result<T> {
    r.map_err(map)
}
