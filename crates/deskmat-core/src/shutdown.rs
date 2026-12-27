//! 优雅关闭编排（对应清单 B3.1 / B3.2 / B3.3）。
//!
//! 关闭按启动步骤的**逆序**释放资源；控制器保证关闭幂等：重复调用不会重复释放。
//! 本模块只做编排与记录；真正的线程归属、超时看门狗与平台资源清理由组装层（shell）
//! 与异步运行时（F3）落地。后台任务关闭时的 join + 超时清理模型见 ADR-0003。

use std::time::{Duration, Instant};

/// 单个关闭动作的超时预算（对应 B3.1：任一模块关闭超过 2 秒即强制终止）。
///
/// 这里只定义预算值；超时看门狗、挂起任务的强制中断随 F3 / shell 接入。
pub const SHUTDOWN_ACTION_TIMEOUT: Duration = Duration::from_secs(2);

/// 关闭动作：名字 + 释放闭包。
pub struct ShutdownAction {
    name: String,
    action: Box<dyn FnOnce() + Send>,
}

impl ShutdownAction {
    /// 构造一个关闭动作。
    ///
    /// `name` 用于关闭记录与日志；`action` 为该步释放动作。
    pub fn new(name: impl Into<String>, action: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            name: name.into(),
            action,
        }
    }

    /// 动作名。
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// 单步关闭状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShutdownStatus {
    /// 在预算内正常完成。
    Succeeded,
    /// 超过预算仍未结束（看门狗强制中断随 F3 接入）。
    TimedOut,
}

/// 单步关闭记录。
#[derive(Debug)]
pub struct ShutdownRecord {
    /// 动作名。
    pub name: String,
    /// 关闭状态。
    pub status: ShutdownStatus,
    /// 关闭耗时。
    pub elapsed: Duration,
}

/// 关闭执行结果。
#[derive(Debug)]
pub struct ShutdownOutcome {
    /// 各动作记录（按逆序关闭顺序）。
    pub records: Vec<ShutdownRecord>,
    /// 整体是否完成。
    pub succeeded: bool,
    /// 超时动作名。
    pub timed_out: Vec<String>,
    /// 是否此前已经关闭过（幂等的第二次调用时为 `true`）。
    pub already_closed: bool,
}

/// 关闭控制器：持有待释放动作与关闭标志，保证关闭幂等。
pub struct ShutdownController {
    actions: Vec<ShutdownAction>,
    closed: bool,
}

impl ShutdownController {
    /// 用待关闭动作构造控制器。动作按启动顺序给出，关闭时逆序执行。
    pub fn new(actions: Vec<ShutdownAction>) -> Self {
        Self {
            actions,
            closed: false,
        }
    }

    /// 是否已关闭。
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    /// 逆序执行关闭动作。
    ///
    /// 已关闭时直接返回空结果，不重复释放任何动作（幂等）。
    pub fn shutdown(&mut self) -> ShutdownOutcome {
        if self.closed {
            return ShutdownOutcome {
                records: Vec::new(),
                succeeded: true,
                timed_out: Vec::new(),
                already_closed: true,
            };
        }

        self.closed = true;
        let mut records = Vec::with_capacity(self.actions.len());

        for action in self.actions.drain(..).rev() {
            let start = Instant::now();
            (action.action)();
            let elapsed = start.elapsed();
            records.push(ShutdownRecord {
                name: action.name,
                status: ShutdownStatus::Succeeded,
                elapsed,
            });
        }

        ShutdownOutcome {
            records,
            succeeded: true,
            timed_out: Vec::new(),
            already_closed: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn shutdown_runs_in_reverse_order() {
        let actions = vec![
            ShutdownAction::new("a", Box::new(|| {})),
            ShutdownAction::new("b", Box::new(|| {})),
            ShutdownAction::new("c", Box::new(|| {})),
        ];
        let mut controller = ShutdownController::new(actions);

        let outcome = controller.shutdown();

        assert!(outcome.succeeded);
        assert_eq!(
            outcome
                .records
                .iter()
                .map(|r| r.name.as_str())
                .collect::<Vec<_>>(),
            vec!["c", "b", "a"]
        );
    }

    #[test]
    fn shutdown_is_idempotent() {
        let counter = Arc::new(AtomicUsize::new(0));
        let counted = {
            let counter = Arc::clone(&counter);
            ShutdownAction::new(
                "a",
                Box::new(move || {
                    counter.fetch_add(1, Ordering::SeqCst);
                }),
            )
        };
        let mut controller = ShutdownController::new(vec![counted]);

        let first = controller.shutdown();
        let second = controller.shutdown();

        assert!(!first.already_closed);
        assert!(second.already_closed, "第二次调用应识别为已关闭");
        assert!(second.records.is_empty());
        assert_eq!(counter.load(Ordering::SeqCst), 1, "动作只应执行一次");
        assert!(controller.is_closed());
    }

    #[test]
    fn timeout_budget_is_two_seconds() {
        assert_eq!(SHUTDOWN_ACTION_TIMEOUT, Duration::from_secs(2));
    }
}
