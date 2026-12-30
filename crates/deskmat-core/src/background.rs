//! 后台任务登记、取消与关闭清理（对应清单 F3.2 / F3.3，ADR-0003 方案 A）。
//!
//! 本模块只立**决策契约**：后台任务如何登记、如何收到取消信号、关闭时如何按预算回收。
//! 真正的线程派生、`JoinHandle` 持有、阻塞 join 与平台资源回收由 shell / 平台层落地
//! （shell 生产实现为 `ThreadBackgroundRegistry`）；core 不引入异步运行时，也不派生线程。
//!
//! ## 与消息循环共存（F3.2）
//!
//! - 后台任务一律跑在非 UI 线程；禁止在后台线程直接持有或调用界面对象。
//! - 需要落界面时，经 [`crate::dispatch::UiDispatcher`] 把任务投递回 UI 线程执行。
//! - 后台线程不做同步网络 / 磁盘长阻塞；耗时操作拆到后台，结果回传 UI。
//!
//! ## 关闭清理（F3.3）
//!
//! 优雅关闭顺序：先 [`BackgroundRegistry::cancel_all`] 置停止标志并通知各 worker，
//! 再 [`BackgroundRegistry::collect`] 带预算回收；预算内仍未退出的任务标记为
//! [`BackgroundOutcome::Abandoned`]，记录后交由进程退出回收，绝不在 UI 线程无上限等待。

use crate::error::Result;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 后台任务回收的默认预算（对齐 `SHUTDOWN_ACTION_TIMEOUT` / `UI_CALL_TIMEOUT`）。
pub const BACKGROUND_COLLECT_BUDGET: Duration = Duration::from_secs(2);

/// 后台任务在注册表中的标识。
///
/// 标记 `#[non_exhaustive]`：编号底层表示可能变化（例如换成代际编号），外部一律用
/// [`BackgroundId::new`] 构造。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub struct BackgroundId(
    /// 任务编号。
    pub u64,
);

impl BackgroundId {
    /// 用原始编号构造任务标识。
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// 共享取消信号（F3.3 停止信号）。
///
/// 轻量原子标志：后台任务在长循环里轮询 [`is_cancelled`](Self::is_cancelled)；
/// 关闭路径调用 [`cancel`](Self::cancel) 置位。克隆句柄共享同一标志，因此注册方与
/// 执行线程各持一个副本即可协调取消。
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    inner: Arc<AtomicBool>,
}

impl CancellationToken {
    /// 构造一个尚未取消的信号。
    pub fn new() -> Self {
        Self {
            inner: Arc::new(AtomicBool::new(false)),
        }
    }

    /// 置位取消；重复置位幂等。
    pub fn cancel(&self) {
        self.inner.store(true, Ordering::SeqCst);
    }

    /// 是否已收到取消信号。
    pub fn is_cancelled(&self) -> bool {
        self.inner.load(Ordering::SeqCst)
    }
}

/// 后台任务生命周期状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundState {
    /// 已登记，尚未开始执行。
    Queued,
    /// 后台线程执行中。
    Running,
    /// 已收到取消信号，等待退出。
    Cancelling,
    /// 已在预算内结束并回收。
    Joined,
    /// 超过预算仍未退出，被放弃（进程退出时回收）。
    Abandoned,
}

impl BackgroundState {
    /// 是否已进入终态：已预算内回收 [`Joined`](Self::Joined)，或已放弃 [`Abandoned`](Self::Abandoned)。
    ///
    /// 终态任务不再需要后续回收动作；非终态（排队 / 执行中 / 取消中）仍存活于注册表。
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Joined | Self::Abandoned)
    }
}

/// 关闭阶段的任务结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundOutcome {
    /// 预算内正常结束。
    Completed,
    /// 预算内响应取消信号后结束。
    Cancelled,
    /// 预算超时仍未退出，被放弃。
    Abandoned,
}

/// 一次后台任务：闭包接收取消信号；需要落界面时经 `UiDispatcher` 投递，不直接碰界面对象。
pub type BackgroundJob = Box<dyn FnOnce(&CancellationToken) + Send + 'static>;

/// 单任务关闭记录。
#[derive(Debug, Clone)]
pub struct BackgroundRecord {
    /// 任务标识。
    pub id: BackgroundId,
    /// 任务可读名称（用于日志与关闭记录）。
    pub name: String,
    /// 关闭时所处的生命周期状态。
    pub state: BackgroundState,
    /// 关闭结果；任务尚未进入回收阶段时为 `None`。
    pub outcome: Option<BackgroundOutcome>,
    /// 从登记到回收的耗时。
    pub elapsed: Duration,
}

/// 关闭回收汇总。
#[derive(Debug, Clone)]
pub struct BackgroundCloseReport {
    /// 各任务记录（按登记顺序）。
    pub records: Vec<BackgroundRecord>,
    /// 被放弃（超时未退出）的任务标识。
    pub abandoned: Vec<BackgroundId>,
    /// 是否没有遗留任务需要强制回收（`abandoned` 即为 `true`）。
    pub succeeded: bool,
}

impl BackgroundCloseReport {
    /// 从关闭记录推导汇总（纯决策，不涉及线程 / 句柄）。
    ///
    /// `outcome` 为 [`BackgroundOutcome::Abandoned`] 的任务计入 `abandoned`；
    /// 无遗留放弃任务时 `succeeded` 为 `true`。各实现方只负责构造 `records`，
    /// 放弃清单与成功标志统一由本函数推导，避免重复且口径不一致。
    pub fn from_records(records: Vec<BackgroundRecord>) -> Self {
        let abandoned = records
            .iter()
            .filter(|record| record.outcome == Some(BackgroundOutcome::Abandoned))
            .map(|record| record.id)
            .collect::<Vec<_>>();
        let succeeded = abandoned.is_empty();
        Self {
            records,
            abandoned,
            succeeded,
        }
    }
}

/// 后台任务登记端口。
///
/// 业务 / 插件代码只依赖本 trait；测试用内存替身，生产用真实线程注册表，二者可互换。
/// 实现方负责把任务派生到非 UI 线程，并在 [`cancel_all`](Self::cancel_all) /
/// [`collect`](Self::collect) 时完成通知与回收。
pub trait BackgroundRegistry: Send {
    /// 登记一个一次性后台任务，返回任务标识。
    fn spawn(&mut self, name: String, job: BackgroundJob) -> Result<BackgroundId>;

    /// 取消指定任务；任务不存在或已取消时幂等成功。
    fn cancel(&mut self, id: BackgroundId) -> Result<()>;

    /// 置取消信号并通知全部存活任务（F3.3 关闭第一步）。
    fn cancel_all(&mut self);

    /// 带预算回收全部存活任务（F3.3 关闭第二步）；预算内未退出的标记为
    /// [`BackgroundOutcome::Abandoned`]，不做无上限等待。
    fn collect(&mut self, budget: Duration) -> BackgroundCloseReport;

    /// 当前尚未回收的任务数量。
    fn active_count(&self) -> usize;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_flag_is_observable_and_shared() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled(), "新信号不得已取消");

        let cloned = token.clone();
        token.cancel();
        assert!(cloned.is_cancelled(), "克隆句柄必须共享同一取消标志");
        assert!(token.is_cancelled());
    }

    #[test]
    fn cancel_is_idempotent() {
        let token = CancellationToken::new();
        token.cancel();
        token.cancel();
        assert!(token.is_cancelled(), "重复置位后仍须为已取消");
    }

    fn record(id: u64, outcome: BackgroundOutcome, state: BackgroundState) -> BackgroundRecord {
        BackgroundRecord {
            id: BackgroundId::new(id),
            name: format!("task-{id}"),
            state,
            outcome: Some(outcome),
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn report_from_empty_records_is_succeeded() {
        let report = BackgroundCloseReport::from_records(Vec::new());
        assert!(report.succeeded, "无遗留任务必须视为成功");
        assert!(report.abandoned.is_empty());
        assert!(report.records.is_empty());
    }

    #[test]
    fn report_from_completed_or_cancelled_is_not_abandoned() {
        let records = vec![
            record(1, BackgroundOutcome::Completed, BackgroundState::Joined),
            record(2, BackgroundOutcome::Cancelled, BackgroundState::Joined),
        ];
        let report = BackgroundCloseReport::from_records(records);
        assert!(report.succeeded);
        assert!(report.abandoned.is_empty());
        assert_eq!(report.records.len(), 2);
    }

    #[test]
    fn report_collects_only_abandoned_ids_and_marks_unsucceeded() {
        let records = vec![
            record(1, BackgroundOutcome::Completed, BackgroundState::Joined),
            record(2, BackgroundOutcome::Abandoned, BackgroundState::Abandoned),
            record(3, BackgroundOutcome::Abandoned, BackgroundState::Abandoned),
        ];
        let report = BackgroundCloseReport::from_records(records);
        assert!(!report.succeeded, "存在放弃任务时不得视为成功");
        assert_eq!(
            report.abandoned,
            vec![BackgroundId::new(2), BackgroundId::new(3)]
        );
        assert_eq!(report.records.len(), 3);
    }

    #[test]
    fn terminal_state_only_joined_or_abandoned() {
        assert!(!BackgroundState::Queued.is_terminal());
        assert!(!BackgroundState::Running.is_terminal());
        assert!(!BackgroundState::Cancelling.is_terminal());
        assert!(BackgroundState::Joined.is_terminal());
        assert!(BackgroundState::Abandoned.is_terminal());
    }
}
