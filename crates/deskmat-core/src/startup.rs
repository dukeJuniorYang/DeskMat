//! 声明式启动计划与执行记录（对应清单 B2.1 / B2.2 / B2.3）。
//!
//! 启动序列在这里以**有序步骤列表**声明，而不是写死在某个函数的函数体里；
//! 执行器顺序运行每一步，记录步骤名、耗时与成功 / 失败状态。
//!
//! - 某一步失败时：记录失败步骤名、此前已完成的步骤，并按**逆序**执行已完成步骤
//!   注册的清理动作，然后中止后续步骤。
//! - 全部成功时：已注册的清理动作保留给关闭阶段（B3）逆序释放，本阶段不执行。
//!
//! 本模块只做编排与记录，不接触平台对象；具体动作由组装层（shell）以闭包注入。

use crate::error::{Error, Result};
use std::time::{Duration, Instant};

/// 一步启动动作成功后的返回值：可选携带一个逆序清理动作。
pub struct StepResult {
    cleanup: Option<Box<dyn FnOnce() + Send>>,
}

impl StepResult {
    /// 无清理动作的成功结果。
    pub fn ok() -> Self {
        Self { cleanup: None }
    }

    /// 注册一个清理动作，将在关闭阶段（或启动失败回滚时）逆序执行。
    pub fn with_cleanup(cleanup: Box<dyn FnOnce() + Send>) -> Self {
        Self {
            cleanup: Some(cleanup),
        }
    }
}

/// 单步执行状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    /// 尚未执行。
    Pending,
    /// 执行成功。
    Succeeded,
    /// 执行失败。
    Failed,
}

/// 单步执行记录。
#[derive(Debug)]
pub struct StepRecord {
    /// 步骤名（声明式计划中给出的可读名称）。
    pub name: String,
    /// 执行状态。
    pub status: StepStatus,
    /// 执行耗时；未执行时为 `None`。
    pub elapsed: Option<Duration>,
    /// 失败时的错误；成功时为 `None`。
    pub error: Option<Error>,
}

/// 启动动作闭包类型：成功返回 [`StepResult`]，失败返回 [`Error`]。
type StepFn = Box<dyn FnOnce() -> Result<StepResult> + Send>;

/// 一个声明式启动步骤：名字 + 动作。
pub struct StartupStep {
    name: String,
    run: StepFn,
}

impl StartupStep {
    /// 构造一个启动步骤。
    ///
    /// `name` 用于执行记录与日志；`run` 为该步实际动作。
    pub fn new(name: impl Into<String>, run: StepFn) -> Self {
        Self {
            name: name.into(),
            run,
        }
    }

    /// 步骤名。
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// 启动执行结果。
pub struct StartupOutcome {
    /// 各步记录（按执行顺序，含未执行步骤的占位）。
    pub records: Vec<StepRecord>,
    /// 整体是否成功。
    pub succeeded: bool,
    /// 失败步骤名（整体成功时为 `None`）。
    pub failed_step: Option<String>,
    /// 已完成步骤名（按完成顺序）。
    pub completed: Vec<String>,
    /// 成功时保留给关闭阶段逆序释放的清理动作；启动失败回滚后已被清空。
    pub cleanups: Vec<Box<dyn FnOnce() + Send>>,
}

impl std::fmt::Debug for StartupOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StartupOutcome")
            .field("records", &self.records)
            .field("succeeded", &self.succeeded)
            .field("failed_step", &self.failed_step)
            .field("completed", &self.completed)
            .field("cleanup_count", &self.cleanups.len())
            .finish()
    }
}

/// 按声明顺序执行启动计划。
///
/// 每一步开始前记录起点，结束后记录耗时；失败时逆序回滚已完成步骤的清理动作，
/// 并在结果中保留失败步骤、已完成步骤等信息。
pub fn run_plan(steps: Vec<StartupStep>) -> StartupOutcome {
    let mut records: Vec<StepRecord> = Vec::with_capacity(steps.len());
    let mut cleanups: Vec<Box<dyn FnOnce() + Send>> = Vec::new();
    let mut completed: Vec<String> = Vec::new();
    let mut succeeded = true;
    let mut failed_step: Option<String> = None;

    for step in steps {
        let name = step.name;
        let start = Instant::now();

        match (step.run)() {
            Ok(result) => {
                let elapsed = start.elapsed();
                completed.push(name.clone());
                if let Some(cleanup) = result.cleanup {
                    cleanups.push(cleanup);
                }
                records.push(StepRecord {
                    name: name.clone(),
                    status: StepStatus::Succeeded,
                    elapsed: Some(elapsed),
                    error: None,
                });
            }
            Err(err) => {
                let elapsed = start.elapsed();
                succeeded = false;
                failed_step = Some(name.clone());
                records.push(StepRecord {
                    name: name.clone(),
                    status: StepStatus::Failed,
                    elapsed: Some(elapsed),
                    error: Some(err),
                });
                break;
            }
        }
    }

    // 启动失败：逆序执行已完成步骤注册的清理动作并清空。
    if !succeeded {
        while let Some(cleanup) = cleanups.pop() {
            cleanup();
        }
    }

    StartupOutcome {
        records,
        succeeded,
        failed_step,
        completed,
        cleanups,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use std::sync::{Arc, Mutex};

    fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    fn all_steps_succeed_and_recorded() {
        let steps = vec![
            StartupStep::new("init-bus", Box::new(|| Ok(StepResult::ok()))),
            StartupStep::new("init-theme", Box::new(|| Ok(StepResult::ok()))),
            StartupStep::new("init-surface", Box::new(|| Ok(StepResult::ok()))),
        ];

        let outcome = run_plan(steps);

        assert!(outcome.succeeded, "全部成功应标记 succeeded");
        assert!(outcome.failed_step.is_none());
        assert_eq!(
            outcome.completed,
            vec!["init-bus", "init-theme", "init-surface"]
        );
        assert_eq!(outcome.records.len(), 3);
        for record in &outcome.records {
            assert_eq!(record.status, StepStatus::Succeeded);
            assert!(record.elapsed.is_some(), "应记录每步耗时");
            assert!(record.error.is_none());
        }
    }

    #[test]
    fn middle_failure_records_step_and_completed() {
        let steps = vec![
            StartupStep::new("init-bus", Box::new(|| Ok(StepResult::ok()))),
            StartupStep::new(
                "init-theme",
                Box::new(|| Err(Error::InvalidState("主题源不可用".into()))),
            ),
            StartupStep::new("init-surface", Box::new(|| Ok(StepResult::ok()))),
        ];

        let outcome = run_plan(steps);

        assert!(!outcome.succeeded, "中间步骤失败应整体失败");
        assert_eq!(outcome.failed_step.as_deref(), Some("init-theme"));
        assert_eq!(outcome.completed, vec!["init-bus"]);
        // 失败步骤之后的步骤不应被执行。
        let last = outcome.records.last();
        assert!(last.is_some(), "应有记录");
        if let Some(last) = last {
            assert_eq!(last.status, StepStatus::Failed);
            assert!(last.error.is_some());
        }
        assert_eq!(outcome.records.len(), 2, "第三步未执行，不应出现在记录中");
    }

    #[test]
    fn failure_runs_completed_cleanups_in_reverse() {
        let order = Arc::new(Mutex::new(Vec::<String>::new()));

        let order_a = Arc::clone(&order);
        let cleanup_a = Box::new(move || {
            locked(&order_a).push("cleanup-a".to_string());
        });
        let first = StartupStep::new(
            "step-a",
            Box::new(move || Ok(StepResult::with_cleanup(cleanup_a))),
        );

        let order_b = Arc::clone(&order);
        let cleanup_b = Box::new(move || {
            locked(&order_b).push("cleanup-b".to_string());
        });
        let second = StartupStep::new(
            "step-b",
            Box::new(move || Ok(StepResult::with_cleanup(cleanup_b))),
        );

        let failing = StartupStep::new(
            "step-c",
            Box::new(|| Err(Error::InvalidState("boom".into()))),
        );

        let outcome = run_plan(vec![first, second, failing]);

        assert!(!outcome.succeeded);
        assert!(outcome.cleanups.is_empty(), "回滚后清理动作应已清空");
        assert_eq!(
            *locked(&order),
            vec!["cleanup-b".to_string(), "cleanup-a".to_string()],
            "清理动作应逆序执行"
        );
    }

    #[test]
    fn success_keeps_cleanups_for_shutdown() {
        let steps = vec![StartupStep::new(
            "step-a",
            Box::new(|| Ok(StepResult::with_cleanup(Box::new(|| {})))),
        )];

        let outcome = run_plan(steps);

        assert!(outcome.succeeded);
        assert_eq!(outcome.cleanups.len(), 1, "成功时清理动作应保留给关闭阶段");
    }

    #[test]
    fn empty_plan_succeeds_without_records() {
        let outcome = run_plan(Vec::new());

        assert!(outcome.succeeded, "空计划应视为成功");
        assert!(outcome.records.is_empty());
        assert!(outcome.completed.is_empty());
        assert!(outcome.cleanups.is_empty());
        assert!(outcome.failed_step.is_none());
    }

    #[test]
    fn first_step_failure_leaves_no_completed_or_cleanup() {
        let failing = StartupStep::new(
            "init-bus",
            Box::new(|| Err(Error::InvalidState("boom".into()))),
        );

        let outcome = run_plan(vec![failing]);

        assert!(!outcome.succeeded);
        assert_eq!(outcome.failed_step.as_deref(), Some("init-bus"));
        assert!(outcome.completed.is_empty(), "首步失败无已完成步骤");
        assert!(outcome.cleanups.is_empty(), "首步失败无清理动作可回滚");
        assert_eq!(outcome.records.len(), 1);
    }
}
