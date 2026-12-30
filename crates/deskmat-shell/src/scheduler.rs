//! 真实线程实现的周期任务调度器（F6，ADR-0003 方案 A）。
//!
//! 一个后台定时器线程集中管理全部周期任务；注册 / 取消经命令 channel 投递，调度线程
//! 按各任务 `interval` 到点触发。周期任务闭包在调度线程上**串行**执行：需要落界面时
//! 必须经 [`UiDispatcher`](deskmat_core::dispatch::UiDispatcher) 投递回 UI 线程，禁止在
//! 调度线程上直接持有或调用界面对象（F3.2）。重活应转一次性后台任务，结果再回传 UI。
//!
//! 关闭时发送 [`Command::Shutdown`] 并 join 调度线程，不遗留后台线程；任务取消幂等。
//! 本模块只落地调度线程与生命周期，任务与插件的激活 / 停用绑定由上层编排接线。

use deskmat_core::error::{Error, Result};
use deskmat_core::scheduler::{ScheduledJob, Scheduler, TaskId};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// 调度线程命令。
enum Command {
    /// 注册一个周期任务。
    Register {
        id: TaskId,
        interval: Duration,
        job: ScheduledJob,
    },
    /// 取消任务；不存在时幂等。
    Cancel(TaskId),
    /// 停止调度线程并退出循环。
    Shutdown,
}

/// 调度线程持有的周期任务条目。
struct TaskEntry {
    interval: Duration,
    job: ScheduledJob,
    /// 下一次触发时刻；到期后由调度线程按 `interval` 顺延。
    next_run: Instant,
}

/// 用标准库单定时器线程实现 [`Scheduler`] 的生产调度器。
pub struct ThreadScheduler {
    next_id: u64,
    tx: Sender<Command>,
    active: Arc<AtomicUsize>,
    handle: Option<JoinHandle<()>>,
}

impl ThreadScheduler {
    /// 创建调度器并派生后台定时器线程。
    pub fn new() -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let active = Arc::new(AtomicUsize::new(0));
        let worker_active = Arc::clone(&active);
        let handle = thread::Builder::new()
            .name("deskmat-scheduler".to_string())
            .spawn(move || scheduler_loop(rx, worker_active))
            .map_err(|err| Error::Platform(format!("启动调度线程失败: {err}")))?;
        Ok(Self {
            next_id: 0,
            tx,
            active,
            handle: Some(handle),
        })
    }

    /// 当前尚未取消的周期任务数量（观测 / 测试断言用）。
    #[allow(dead_code)] // 观测与测试断言使用，生产接线后再纳入面板计数
    pub fn active_count(&self) -> usize {
        self.active.load(Ordering::SeqCst)
    }

    /// 关闭调度器：发送停止命令并 join 调度线程；重复调用幂等。
    ///
    /// 关闭后不再接受新任务；线程退出时未触发的任务随进程丢弃，与 F3.3 口径一致。
    pub fn shutdown(&mut self) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        let _ = self.tx.send(Command::Shutdown);
        let joined = handle.join();
        if joined.is_err() {
            tracing::warn!("调度线程异常退出");
        }
        self.active.store(0, Ordering::SeqCst);
    }
}

impl Scheduler for ThreadScheduler {
    fn register(&mut self, interval: Duration, job: ScheduledJob) -> Result<TaskId> {
        if interval.is_zero() {
            return Err(Error::InvalidArgument("周期任务间隔不得为零".to_string()));
        }
        let id = TaskId::new(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        self.tx
            .send(Command::Register { id, interval, job })
            .map_err(|err| Error::InvalidState(format!("调度线程已退出: {err}")))?;
        Ok(id)
    }

    fn cancel(&mut self, id: TaskId) -> Result<()> {
        self.tx
            .send(Command::Cancel(id))
            .map_err(|err| Error::InvalidState(format!("调度线程已退出: {err}")))?;
        Ok(())
    }
}

/// 调度线程主循环：按最近到期时刻等待命令，超时则触发到期任务并顺延。
fn scheduler_loop(rx: Receiver<Command>, active: Arc<AtomicUsize>) {
    let mut tasks: BTreeMap<TaskId, TaskEntry> = BTreeMap::new();

    loop {
        let now = Instant::now();
        let next_deadline = tasks.values().map(|entry| entry.next_run).min();
        let command = match next_deadline {
            Some(deadline) => {
                let wait = deadline.saturating_duration_since(now);
                match rx.recv_timeout(wait) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(command) => Some(command),
                Err(_) => break,
            },
        };

        match command {
            Some(Command::Shutdown) => break,
            Some(Command::Register { id, interval, job }) => {
                tasks.insert(
                    id,
                    TaskEntry {
                        interval,
                        job,
                        next_run: Instant::now() + interval,
                    },
                );
                active.fetch_add(1, Ordering::SeqCst);
            }
            Some(Command::Cancel(id)) => {
                if tasks.remove(&id).is_some() {
                    active.fetch_sub(1, Ordering::SeqCst);
                }
            }
            None => {
                // 等待超时：触发所有到期任务，再按各自 interval 顺延下一次时刻。
                let now = Instant::now();
                let due: Vec<TaskId> = tasks
                    .iter()
                    .filter(|(_, entry)| entry.next_run <= now)
                    .map(|(id, _)| *id)
                    .collect();
                for id in due {
                    let Some(entry) = tasks.get_mut(&id) else {
                        continue;
                    };
                    entry.next_run = now + entry.interval;
                    (entry.job)();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::testing::scheduler_contract;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    /// 轮询直到断言成立或超时；返回是否在超时前就绪。
    fn wait_until(deadline: Duration, mut ready: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < deadline {
            if ready() {
                return true;
            }
            thread::sleep(Duration::from_millis(2));
        }
        ready()
    }

    #[test]
    fn satisfies_core_contract() {
        let Ok(mut scheduler) = ThreadScheduler::new() else {
            return;
        };
        scheduler_contract(&mut scheduler);
        scheduler.shutdown();
    }

    #[test]
    fn registered_job_fires_repeatedly_on_interval() {
        let Ok(mut scheduler) = ThreadScheduler::new() else {
            return;
        };
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_for_job = Arc::clone(&ticks);
        let Ok(_id) = scheduler.register(
            Duration::from_millis(20),
            Box::new(move || {
                ticks_for_job.fetch_add(1, Ordering::SeqCst);
            }),
        ) else {
            scheduler.shutdown();
            return;
        };

        let ready = wait_until(Duration::from_secs(1), || ticks.load(Ordering::SeqCst) >= 2);
        let count = ticks.load(Ordering::SeqCst);
        scheduler.shutdown();

        assert!(ready, "周期任务应在 1 秒内至少触发两次: {count}");
        assert_eq!(scheduler.active_count(), 0);
    }

    #[test]
    fn cancelled_job_stops_firing() {
        let Ok(mut scheduler) = ThreadScheduler::new() else {
            return;
        };
        let ticks = Arc::new(AtomicUsize::new(0));
        let ticks_for_job = Arc::clone(&ticks);
        let Ok(id) = scheduler.register(
            Duration::from_millis(15),
            Box::new(move || {
                ticks_for_job.fetch_add(1, Ordering::SeqCst);
            }),
        ) else {
            scheduler.shutdown();
            return;
        };

        let before_cancel =
            wait_until(Duration::from_secs(1), || ticks.load(Ordering::SeqCst) >= 1);
        assert!(before_cancel, "取消前任务应至少触发一次");
        assert!(scheduler.cancel(id).is_ok());

        let snapshot = ticks.load(Ordering::SeqCst);
        thread::sleep(Duration::from_millis(60));
        let after = ticks.load(Ordering::SeqCst);
        scheduler.shutdown();

        assert_eq!(after, snapshot, "取消后任务不得再触发");
        assert_eq!(scheduler.active_count(), 0);
    }

    #[test]
    fn two_jobs_count_independently() {
        let Ok(mut scheduler) = ThreadScheduler::new() else {
            return;
        };
        let first = Arc::new(AtomicUsize::new(0));
        let second = Arc::new(AtomicUsize::new(0));
        let first_for_job = Arc::clone(&first);
        let second_for_job = Arc::clone(&second);

        let Ok(_) = scheduler.register(
            Duration::from_millis(20),
            Box::new(move || {
                first_for_job.fetch_add(1, Ordering::SeqCst);
            }),
        ) else {
            scheduler.shutdown();
            return;
        };
        let Ok(_) = scheduler.register(
            Duration::from_millis(40),
            Box::new(move || {
                second_for_job.fetch_add(1, Ordering::SeqCst);
            }),
        ) else {
            scheduler.shutdown();
            return;
        };

        let ready = wait_until(Duration::from_secs(1), || {
            first.load(Ordering::SeqCst) >= 2 && second.load(Ordering::SeqCst) >= 1
        });
        scheduler.shutdown();

        assert!(ready, "两个周期任务应各自独立计数");
        assert_eq!(scheduler.active_count(), 0);
    }

    #[test]
    fn zero_interval_is_rejected() {
        let Ok(mut scheduler) = ThreadScheduler::new() else {
            return;
        };
        let result = scheduler.register(Duration::ZERO, Box::new(|| {}));
        assert!(result.is_err(), "零间隔必须拒绝");
        assert_eq!(scheduler.active_count(), 0);
        scheduler.shutdown();
    }
}
