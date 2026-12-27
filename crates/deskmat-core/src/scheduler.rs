//! 周期任务调度端口（对应清单 F6）。
//!
//! 本模块只定义"注册 / 取消周期任务"的契约；后台调度线程、触发时机、与插件生命周期
//! 的绑定由后续阶段（P6 / 插件系统）接线。core 不引入定时器或异步运行时依赖。
//! 运行时选型（std 线程 + channel，不引入 tokio / async-std）见 ADR-0003。

use crate::error::Result;
use std::time::Duration;

/// 已注册周期任务的标识。
///
/// 标记 `#[non_exhaustive]`：编号底层表示可能变化（例如换成代际编号），
/// 外部一律用 [`TaskId::new`] 构造。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub struct TaskId(
    /// 任务编号。
    pub u64,
);

impl TaskId {
    /// 用原始编号构造任务标识。
    pub fn new(raw: u64) -> Self {
        Self(raw)
    }
}

/// 周期任务回调：每次触发执行一次。
///
/// 闭包必须 `Send`；不接收宿主参数，需要操作界面时经调度方持有句柄投递。
pub type ScheduledJob = Box<dyn Fn() + Send + 'static>;

/// 后台调度端口：注册与取消周期任务。
///
/// 业务 / 插件代码只依赖本 trait；测试用内存替身，生产用真实调度器，二者可互换。
pub trait Scheduler: Send {
    /// 注册一个按 `interval` 周期触发的任务，返回任务标识。
    fn register(&mut self, interval: Duration, job: ScheduledJob) -> Result<TaskId>;

    /// 取消任务；任务不存在时视为幂等成功。
    fn cancel(&mut self, id: TaskId) -> Result<()>;
}
