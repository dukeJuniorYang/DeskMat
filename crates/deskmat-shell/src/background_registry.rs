//! 真实线程实现的后台任务注册表（F3.2 / F3.3，ADR-0003 方案 A）。
//!
//! 每个任务对应一个标准库线程与 [`JoinHandle`]；`cancel` / `cancel_all` 置位 core
//! 提供的 [`CancellationToken`]，`collect(budget)` 在总预算内轮询 join，预算内未退出的
//! 任务标记为 [`BackgroundOutcome::Abandoned`] 并放弃等待（线程随进程退出回收），
//! 不在 UI 线程上无上限阻塞。

use deskmat_core::background::{
    BackgroundCloseReport, BackgroundId, BackgroundJob, BackgroundOutcome, BackgroundRecord,
    BackgroundRegistry, BackgroundState, CancellationToken,
};
use deskmat_core::error::{Error, Result};
use std::collections::BTreeMap;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// 回收轮询步长：既避免忙等占满 CPU，也让及时退出的任务尽快被 join。
const COLLECT_POLL_STEP: Duration = Duration::from_millis(2);

struct ThreadEntry {
    name: String,
    token: CancellationToken,
    state: BackgroundState,
    registered_at: Instant,
    handle: Option<JoinHandle<()>>,
}

/// 用标准库线程实现 [`BackgroundRegistry`] 的生产注册表。
#[derive(Default)]
pub struct ThreadBackgroundRegistry {
    next_id: u64,
    entries: BTreeMap<BackgroundId, ThreadEntry>,
}

impl ThreadBackgroundRegistry {
    /// 创建空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 按注册表预算回收全部任务并记录告警日志。
    ///
    /// 这是 shell 关闭路径的统一入口：先 `cancel_all` 再 `collect(BACKGROUND_COLLECT_BUDGET)`，
    /// 把超时未退出的任务记录为 `Abandoned`；返回回收报告供调用方 / 测试断言。
    pub fn shutdown(&mut self, budget: Duration) -> BackgroundCloseReport {
        let close_started = Instant::now();
        self.cancel_all();
        let report = self.collect(budget);
        let close_ms = close_started.elapsed().as_millis() as u64;
        for record in &report.records {
            tracing::debug!(
                task = %record.name,
                state = ?record.state,
                outcome = ?record.outcome,
                task_age_ms = record.elapsed.as_millis() as u64,
                close_ms,
                "后台任务关闭回收"
            );
        }
        if !report.succeeded {
            tracing::warn!(
                abandoned = ?report.abandoned,
                budget_ms = budget.as_millis() as u64,
                "后台任务在回收预算内未退出，已标记放弃"
            );
        }
        report
    }
}

impl BackgroundRegistry for ThreadBackgroundRegistry {
    fn spawn(&mut self, name: String, job: BackgroundJob) -> Result<BackgroundId> {
        let id = BackgroundId::new(self.next_id);
        let token = CancellationToken::new();
        let worker_token = token.clone();
        let thread_name = format!("deskmat-bg-{name}");
        let handle = thread::Builder::new()
            .name(thread_name)
            .spawn(move || job(&worker_token))
            .map_err(|err| Error::Platform(format!("启动后台任务 {name} 失败: {err}")))?;
        self.next_id = self.next_id.saturating_add(1);
        self.entries.insert(
            id,
            ThreadEntry {
                name,
                token,
                state: BackgroundState::Running,
                registered_at: Instant::now(),
                handle: Some(handle),
            },
        );
        Ok(id)
    }

    fn cancel(&mut self, id: BackgroundId) -> Result<()> {
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.token.cancel();
            entry.state = BackgroundState::Cancelling;
        }
        Ok(())
    }

    fn cancel_all(&mut self) {
        for entry in self.entries.values_mut() {
            entry.token.cancel();
            entry.state = BackgroundState::Cancelling;
        }
    }

    fn collect(&mut self, budget: Duration) -> BackgroundCloseReport {
        let started = Instant::now();
        let deadline = started + budget;
        let entries = std::mem::take(&mut self.entries);
        let mut records = Vec::with_capacity(entries.len());
        let mut abandoned = Vec::new();

        for (id, mut entry) in entries {
            let cancelled = entry.state == BackgroundState::Cancelling;
            let joined = join_within(&mut entry.handle, deadline);
            let (state, outcome) = if joined {
                (
                    BackgroundState::Joined,
                    if cancelled {
                        BackgroundOutcome::Cancelled
                    } else {
                        BackgroundOutcome::Completed
                    },
                )
            } else {
                abandoned.push(id);
                (BackgroundState::Abandoned, BackgroundOutcome::Abandoned)
            };
            records.push(BackgroundRecord {
                id,
                name: entry.name,
                state,
                outcome: Some(outcome),
                elapsed: entry.registered_at.elapsed(),
            });
        }

        let succeeded = abandoned.is_empty();
        BackgroundCloseReport {
            records,
            abandoned,
            succeeded,
        }
    }

    fn active_count(&self) -> usize {
        self.entries.len()
    }
}

/// 在全局截止时间前等待任务线程结束；结束后 join 并吞掉线程 panic（已记录告警）。
fn join_within(handle: &mut Option<JoinHandle<()>>, deadline: Instant) -> bool {
    loop {
        let Some(thread_handle) = handle.as_ref() else {
            return true;
        };
        if thread_handle.is_finished() {
            if let Some(thread_handle) = handle.take() {
                if thread_handle.join().is_err() {
                    tracing::warn!("后台任务线程异常退出");
                }
            }
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        thread::sleep((deadline - now).min(COLLECT_POLL_STEP));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::testing::background_registry_contract;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn satisfies_core_contract() {
        let mut registry = ThreadBackgroundRegistry::new();
        background_registry_contract(&mut registry);
    }

    #[test]
    fn cancel_all_collects_responsive_job_as_cancelled() {
        let mut registry = ThreadBackgroundRegistry::new();
        let seen_cancel = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&seen_cancel);
        let id = registry
            .spawn(
                "responsive".to_string(),
                Box::new(move |token| {
                    while !token.is_cancelled() {
                        thread::sleep(Duration::from_millis(1));
                    }
                    seen.store(true, Ordering::SeqCst);
                }),
            )
            .ok();
        let Some(id) = id else {
            return;
        };
        assert_eq!(registry.active_count(), 1);

        let report = registry.shutdown(Duration::from_secs(1));
        assert!(report.succeeded, "响应取消的任务不应被放弃");
        assert!(report.abandoned.is_empty());
        assert_eq!(report.records.len(), 1);
        assert_eq!(report.records[0].id, id);
        assert_eq!(
            report.records[0].outcome,
            Some(BackgroundOutcome::Cancelled)
        );
        assert!(seen_cancel.load(Ordering::SeqCst), "任务应观察到取消信号");
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn collect_marks_unresponsive_job_abandoned_after_budget() {
        let mut registry = ThreadBackgroundRegistry::new();
        let release = Arc::new(AtomicBool::new(false));
        let release_for_job = Arc::clone(&release);
        let id = registry
            .spawn(
                "stubborn".to_string(),
                Box::new(move |_token| {
                    let deadline = Instant::now() + Duration::from_millis(250);
                    while !release_for_job.load(Ordering::SeqCst) && Instant::now() < deadline {
                        thread::sleep(Duration::from_millis(2));
                    }
                }),
            )
            .ok();
        let Some(id) = id else {
            return;
        };

        let start = Instant::now();
        let report = registry.collect(Duration::from_millis(20));
        let elapsed = start.elapsed();
        assert!(!report.succeeded, "超时任务必须被标记失败");
        assert_eq!(report.abandoned, vec![id]);
        assert_eq!(report.records.len(), 1);
        assert_eq!(report.records[0].state, BackgroundState::Abandoned);
        assert_eq!(
            report.records[0].outcome,
            Some(BackgroundOutcome::Abandoned)
        );
        assert!(
            elapsed >= Duration::from_millis(18),
            "应等待回收预算: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "回收必须受预算限制: {elapsed:?}"
        );
        assert_eq!(registry.active_count(), 0, "放弃的任务也必须从存活表移除");
        release.store(true, Ordering::SeqCst);
    }

    #[test]
    fn naturally_finished_job_reports_completed() {
        let mut registry = ThreadBackgroundRegistry::new();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_for_job = Arc::clone(&ran);
        let id = registry
            .spawn(
                "quick".to_string(),
                Box::new(move |_token| {
                    ran_for_job.store(true, Ordering::SeqCst);
                }),
            )
            .ok();
        let Some(id) = id else {
            return;
        };

        let report = registry.collect(Duration::from_secs(1));
        assert!(report.succeeded);
        assert_eq!(report.records.len(), 1);
        assert_eq!(report.records[0].id, id);
        assert_eq!(
            report.records[0].outcome,
            Some(BackgroundOutcome::Completed)
        );
        assert!(ran.load(Ordering::SeqCst));
    }
}
