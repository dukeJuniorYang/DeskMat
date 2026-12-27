//! 单实例守卫与启动意图转发（对应清单 B4.1 / B4.2 / B4.3）。
//!
//! 本模块定义意图模型、抢占结果、转发结果与处置决策；真正的进程级锁（命名互斥量）
//! 与进程间信号通道由平台层（shell / platform）实现。
//!
//! ## 握手流程
//!
//! 1. 实例先抢占单实例锁。
//! 2. 抢占成功（主实例）→ 继续运行。
//! 3. 锁已被占用（第二实例）→ 把启动意图转发给主实例：
//!    - 送达：第二实例退出，由主实例处理；
//!    - 超时无响应：第二实例退出并提示无法连接主实例。

use crate::error::Result;
use std::time::Duration;

/// 转发意图给主实例的超时预算（B4.3：主实例无响应时，第二实例在 3 秒内退出）。
pub const FORWARD_TIMEOUT: Duration = Duration::from_secs(3);

/// 启动意图：第二实例希望主实例执行的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppIntent {
    /// 要打开的目标（插件 id / 命令等）；为空表示纯启动，不带动作。
    pub target: Option<String>,
}

impl AppIntent {
    /// 用目标构造意图。
    pub fn new(target: Option<String>) -> Self {
        Self { target }
    }

    /// 从命令行参数解析意图。
    ///
    /// 识别 `--open <target>`；其余未知参数忽略。`--open` 后缺少目标时记为空意图。
    pub fn from_args(args: &[String]) -> Self {
        let mut target: Option<String> = None;
        let mut i = 0;
        while i < args.len() {
            if args[i] == "--open" {
                let next = args.get(i + 1).cloned();
                if let Some(next) = next {
                    if !next.starts_with("--") {
                        target = Some(next);
                    }
                }
                i += 2;
            } else {
                i += 1;
            }
        }
        Self { target }
    }
}

/// 抢占单实例锁的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstanceLock {
    /// 本实例成功抢占锁，是主实例。
    Acquired,
    /// 已有实例在运行，本实例为第二实例。
    AlreadyRunning,
}

/// 向主实例转发意图的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardResult {
    /// 意图已送达主实例。
    Delivered,
    /// 主实例无响应，转发超时。
    TimedOut,
}

/// 握手后的处置决策。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeOutcome {
    /// 本实例是主实例，继续运行。
    BecomePrimary,
    /// 已转发给主实例，第二实例可退出。
    Forwarded,
    /// 主实例无响应，第二实例退出并提示。
    PrimaryUnresponsive,
}

/// 单实例锁端口。平台层实现进程级互斥量。
pub trait SingleInstanceGuard {
    /// 抢占单实例锁。
    fn acquire(&mut self) -> Result<InstanceLock>;

    /// 非阻塞取出主实例收到的待处理启动意图；无待处理时返回 [`None`]（B4.2）。
    ///
    /// 具体阻塞 / 超时等待由平台层决定；本方法不等待，供运行时事件循环每轮轮询。
    fn poll_intent(&self) -> Option<AppIntent>;
}

/// 意图转发端口。平台层实现到主实例的进程间信号通道。
pub trait IntentForwarder {
    /// 把启动意图转发给已运行的主实例。
    fn forward(&self, intent: &AppIntent) -> Result<ForwardResult>;
}

/// 依据锁抢占结果与转发结果得出处置决策。
///
/// - 主实例（`Acquired`）→ [`HandshakeOutcome::BecomePrimary`]。
/// - 第二实例：送达 → [`HandshakeOutcome::Forwarded`]；超时 / 未转发 →
///   [`HandshakeOutcome::PrimaryUnresponsive`]。
pub fn decide(lock: InstanceLock, forward: Option<ForwardResult>) -> HandshakeOutcome {
    match (lock, forward) {
        (InstanceLock::Acquired, _) => HandshakeOutcome::BecomePrimary,
        (InstanceLock::AlreadyRunning, Some(ForwardResult::Delivered)) => {
            HandshakeOutcome::Forwarded
        }
        (InstanceLock::AlreadyRunning, _) => HandshakeOutcome::PrimaryUnresponsive,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_target() {
        let args = vec![
            "deskmat".to_string(),
            "--open".to_string(),
            "pomodoro".to_string(),
        ];
        let intent = AppIntent::from_args(&args);
        assert_eq!(intent.target, Some("pomodoro".to_string()));
    }

    #[test]
    fn empty_target_without_open() {
        let args = vec!["deskmat".to_string()];
        let intent = AppIntent::from_args(&args);
        assert_eq!(intent.target, None);
    }

    #[test]
    fn open_without_following_target_is_empty() {
        let args = vec!["deskmat".to_string(), "--open".to_string()];
        let intent = AppIntent::from_args(&args);
        assert_eq!(intent.target, None);
    }

    #[test]
    fn decide_becomes_primary_when_acquired() {
        let outcome = decide(InstanceLock::Acquired, None);
        assert_eq!(outcome, HandshakeOutcome::BecomePrimary);
    }

    #[test]
    fn decide_acquired_ignores_forward_result() {
        // 已抢占锁即为本地主实例，转发结果（送达 / 超时）不影响处置决策。
        assert_eq!(
            decide(InstanceLock::Acquired, Some(ForwardResult::Delivered)),
            HandshakeOutcome::BecomePrimary
        );
        assert_eq!(
            decide(InstanceLock::Acquired, Some(ForwardResult::TimedOut)),
            HandshakeOutcome::BecomePrimary
        );
    }

    #[test]
    fn open_target_looking_like_a_flag_is_rejected() {
        let args = vec![
            "deskmat".to_string(),
            "--open".to_string(),
            "--other".to_string(),
        ];
        let intent = AppIntent::from_args(&args);
        assert_eq!(intent.target, None, "标志位形式的后续参数不得作为目标");
    }

    #[test]
    fn repeated_open_uses_last_target() {
        let args = vec![
            "deskmat".to_string(),
            "--open".to_string(),
            "first".to_string(),
            "--open".to_string(),
            "second".to_string(),
        ];
        let intent = AppIntent::from_args(&args);
        assert_eq!(intent.target, Some("second".to_string()));
    }

    #[test]
    fn decide_forwarded_on_delivered() {
        let outcome = decide(InstanceLock::AlreadyRunning, Some(ForwardResult::Delivered));
        assert_eq!(outcome, HandshakeOutcome::Forwarded);
    }

    #[test]
    fn decide_unresponsive_on_timeout() {
        let outcome = decide(InstanceLock::AlreadyRunning, Some(ForwardResult::TimedOut));
        assert_eq!(outcome, HandshakeOutcome::PrimaryUnresponsive);

        let outcome = decide(InstanceLock::AlreadyRunning, None);
        assert_eq!(outcome, HandshakeOutcome::PrimaryUnresponsive);
    }

    #[test]
    fn forward_timeout_is_three_seconds() {
        assert_eq!(FORWARD_TIMEOUT, Duration::from_secs(3));
    }
}
