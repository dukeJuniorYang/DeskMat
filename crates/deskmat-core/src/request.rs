//! 请求-响应式调用模型（A3.3）。
//!
//! 模块间单向通知走 [`crate::bus`]；需要"发出去并等一个结果"的请求-响应调用，
//! 走本模块定义的信封类型。core 只定义**数据模型、超时与错误码**：
//!
//! - 不实现 channel、阻塞等待或超时中断（那是 shell / 平台层的接线职责）；
//! - 不做序列化（跨边界传输格式归 shell / 插件边界，见 ADR-0002）。
//!
//! 对端返回的结果统一用 [`Response`] 信封承载：成功带负载，失败带错误码，
//! 调用方按 [`RequestCode`] 分支，不直接匹配具体平台错误。

use crate::error::Error;
use std::marker::PhantomData;
use std::time::Duration;

/// 请求标识。
///
/// 由调用方生成并贯穿请求与响应，用于在传输层把响应对回原始请求。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(u64);

impl RequestId {
    /// 用底层数值构造请求标识。
    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    /// 取底层数值。
    pub const fn as_u64(self) -> u64 {
        self.0
    }
}

/// 请求-响应调用的错误码。
///
/// 与跨边界传输层解耦的纯决策枚举；对端失败、超时、参数非法等都映射到这里，
/// 调用方不需要感知底层是 Win32、插件 IPC 还是内存替身。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RequestCode {
    /// 成功。
    Ok,
    /// 调用方传入非法参数。
    InvalidArgument,
    /// 该能力在当前实现上不支持。
    Unsupported,
    /// 权限不足。
    PermissionDenied,
    /// 资源处于错误状态。
    InvalidState,
    /// 对端在约定时限内未响应。
    Timeout,
    /// 对端内部错误（含平台、插件、协议、配置、IO 等未单独归类的失败）。
    Internal,
}

impl RequestCode {
    /// 从统一 [`Error`] 映射到请求错误码；[`Error::Timeout`] 之外的可恢复失败
    /// 按语义归类，其余统一落到 [`RequestCode::Internal`]。
    pub fn from_error(err: &Error) -> Self {
        match err {
            Error::InvalidArgument(_) => Self::InvalidArgument,
            Error::Unsupported(_) => Self::Unsupported,
            Error::PermissionDenied(_) => Self::PermissionDenied,
            Error::InvalidState(_) => Self::InvalidState,
            Error::Timeout(_) => Self::Timeout,
            Error::Platform(_)
            | Error::Plugin(_)
            | Error::Protocol(_)
            | Error::Config(_)
            | Error::Io(_) => Self::Internal,
        }
    }

    /// 是否为成功码。
    pub fn is_ok(self) -> bool {
        matches!(self, Self::Ok)
    }
}

/// 一次请求-响应调用的请求信封。
///
/// `Req` / `Resp` 为各能力自有的负载类型；core 不对其做序列化。
///
/// - `id`：请求标识，响应必须原样带回；
/// - `timeout`：等待对端响应的时限，超时判定由 shell 接线执行；
/// - `payload`：请求负载。
#[derive(Debug, Clone)]
pub struct Request<Req, Resp> {
    /// 请求标识。
    pub id: RequestId,
    /// 等待响应的时限。
    pub timeout: Duration,
    /// 请求负载。
    pub payload: Req,
    _response: PhantomData<Resp>,
}

impl<Req, Resp> Request<Req, Resp> {
    /// 用请求标识、时限与负载构造请求。
    pub fn new(id: RequestId, timeout: Duration, payload: Req) -> Self {
        Self {
            id,
            timeout,
            payload,
            _response: PhantomData,
        }
    }

    /// 以给定错误码与可选负载构造响应信封（响应带回原请求标识）。
    pub fn respond(self, code: RequestCode, payload: Option<Resp>) -> Response<Resp> {
        Response {
            id: self.id,
            code,
            payload,
        }
    }

    /// 成功响应，携带返回负载。
    pub fn respond_ok(self, payload: Resp) -> Response<Resp> {
        self.respond(RequestCode::Ok, Some(payload))
    }

    /// 失败响应，不带负载。
    pub fn respond_err(self, code: RequestCode) -> Response<Resp> {
        self.respond(code, None)
    }
}

/// 一次请求-响应调用的响应信封。
#[derive(Debug, Clone)]
pub struct Response<Resp> {
    /// 对应请求的标识。
    pub id: RequestId,
    /// 结果错误码。
    pub code: RequestCode,
    /// 返回负载；失败码下为 `None`。
    pub payload: Option<Resp>,
}

impl<Resp> Response<Resp> {
    /// 是否为成功响应。
    pub fn is_ok(&self) -> bool {
        self.code.is_ok()
    }

    /// 拆出返回负载；失败或无负载时返回对应错误码。
    pub fn into_payload(self) -> std::result::Result<Resp, RequestCode> {
        match (self.code, self.payload) {
            (RequestCode::Ok, Some(payload)) => Ok(payload),
            (code, _) => Err(code),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use std::time::Duration;

    #[test]
    fn request_carries_id_and_timeout_into_response() {
        let id = RequestId::from_u64(7);
        let request: Request<u32, &'static str> = Request::new(id, Duration::from_millis(200), 42);

        let response = request.respond_ok("done");

        assert_eq!(response.id, id, "响应必须带回原请求标识");
        assert!(response.is_ok());
        assert_eq!(response.into_payload(), Ok("done"));
    }

    #[test]
    fn failed_response_carries_code_and_no_payload() {
        let request: Request<(), &'static str> =
            Request::new(RequestId::from_u64(1), Duration::ZERO, ());

        let response = request.respond_err(RequestCode::PermissionDenied);

        assert!(!response.is_ok());
        assert_eq!(response.payload, None);
        assert_eq!(response.into_payload(), Err(RequestCode::PermissionDenied));
    }

    #[test]
    fn error_maps_to_request_code() {
        assert_eq!(
            RequestCode::from_error(&Error::Timeout("x".into())),
            RequestCode::Timeout
        );
        assert_eq!(
            RequestCode::from_error(&Error::InvalidArgument("x".into())),
            RequestCode::InvalidArgument
        );
        assert_eq!(
            RequestCode::from_error(&Error::Platform("x".into())),
            RequestCode::Internal
        );
    }

    #[test]
    fn every_error_variant_maps_to_expected_code() {
        let cases: Vec<(Error, RequestCode)> = vec![
            (
                Error::InvalidArgument("x".into()),
                RequestCode::InvalidArgument,
            ),
            (Error::Unsupported("x".into()), RequestCode::Unsupported),
            (
                Error::PermissionDenied("x".into()),
                RequestCode::PermissionDenied,
            ),
            (Error::InvalidState("x".into()), RequestCode::InvalidState),
            (Error::Timeout("x".into()), RequestCode::Timeout),
            (Error::Platform("x".into()), RequestCode::Internal),
            (Error::Plugin("x".into()), RequestCode::Internal),
            (Error::Protocol("x".into()), RequestCode::Internal),
            (Error::Config("x".into()), RequestCode::Internal),
            (
                Error::Io(std::io::Error::other("io")),
                RequestCode::Internal,
            ),
        ];

        for (err, expected) in cases {
            assert_eq!(
                RequestCode::from_error(&err),
                expected,
                "{err:?} 应映射到 {expected:?}"
            );
        }
    }
}
