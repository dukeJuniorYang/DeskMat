//! 统一错误类型。
//!
//! 所有模块对外只暴露这一个错误类型，避免调用方匹配各种具体错误。
//!
//! 枚举标记 `#[non_exhaustive]`：后续阶段还会增加配置、协议、超时等分支，
//! 调用方必须保留 `_` 分支，否则新增错误变体将成为破坏性变更。

use thiserror::Error;

/// DeskMat 统一结果类型。
pub type Result<T> = std::result::Result<T, Error>;

/// DeskMat 统一错误类型。
#[derive(Debug, Error)]
#[non_exhaustive]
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

    /// 权限不足：插件未声明该能力，或用户已拒绝。
    #[error("permission denied: {0}")]
    PermissionDenied(String),

    /// 配置读写或解析失败。
    #[error("config error: {0}")]
    Config(String),

    /// 跨边界通信协议错误（插件 IPC / JSON-RPC）。
    #[error("protocol error: {0}")]
    Protocol(String),

    /// 操作超时，通常意味着对端线程或进程已卡死。
    #[error("timeout: {0}")]
    Timeout(String),

    /// 标准库 IO 错误，通常来自配置文件读写。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
