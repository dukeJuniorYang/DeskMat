//! 统一错误类型。
//!
//! 所有模块对外只暴露这一个错误类型，避免调用方匹配各种具体错误。

use thiserror::Error;

/// DeskMat 统一结果类型。
pub type Result<T> = std::result::Result<T, Error>;

/// DeskMat 统一错误类型。
#[derive(Debug, Error)]
pub enum Error {
    /// 平台相关错误（Win32 API 调用失败等），附带可读描述。
    #[error("platform error: {0}")]
    Platform(String),

    /// 调用方传入了非法参数。
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    /// 该能力在当前实现上不支持。
    #[error("unsupported: {0}")]
    Unsupported(String),

    /// 插件自身的错误。
    #[error("plugin error: {0}")]
    Plugin(String),

    /// 资源已被占用或处于错误状态。
    #[error("invalid state: {0}")]
    InvalidState(String),
}
