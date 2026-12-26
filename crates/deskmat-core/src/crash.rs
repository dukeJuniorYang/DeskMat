//! 崩溃记录与安全模式恢复（对应清单 B5.1 / B5.2 / B5.3）。
//!
//! 本模块定义崩溃记录模型、连续崩溃计数与"是否进入安全模式"的判定；
//! 崩溃记录的落盘（写入 `%LOCALAPPDATA%\DeskMat\crash\`）与插件禁用动作由
//! 持久化层 / shell 接入。

use crate::lifecycle::AppState;
use std::time::SystemTime;

/// 连续崩溃达到多少次后，下次启动进入安全模式（B5.2：连续 2 次后第 3 次进入）。
pub const SAFE_MODE_THRESHOLD: u32 = 2;

/// 一次崩溃的记录。
///
/// 落盘时由持久化层序列化为带时间戳的记录；本结构只承载领域数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashRecord {
    /// 崩溃时间。
    pub timestamp: SystemTime,
    /// 崩溃时处于的生命周期状态。
    pub state: Option<AppState>,
    /// 崩溃概要 / 错误信息。
    pub detail: String,
}

impl CrashRecord {
    /// 构造一条崩溃记录。
    pub fn new(timestamp: SystemTime, state: Option<AppState>, detail: String) -> Self {
        Self {
            timestamp,
            state,
            detail,
        }
    }
}

/// 连续崩溃计数器，决定下次启动是否进入安全模式。
///
/// 成功正常运行后计数清零；只有"连续"崩溃才会累积到安全模式阈值。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CrashTracker {
    consecutive: u32,
}

impl CrashTracker {
    /// 计数从零开始的计数器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 以已持久化的连续崩溃次数构造计数器（从崩溃记录恢复启动时用）。
    pub fn from_consecutive(consecutive: u32) -> Self {
        Self { consecutive }
    }

    /// 记录一次崩溃，连续计数加一。
    pub fn record_crash(&mut self) {
        self.consecutive += 1;
    }

    /// 当前连续崩溃次数。
    pub fn consecutive(&self) -> u32 {
        self.consecutive
    }

    /// 正常运行（或成功完成一个会话）后清零计数。
    ///
    /// 用于 B5.3：在安全模式禁用问题插件后，下一次正常运行即视为恢复。
    pub fn mark_normal_run(&mut self) {
        self.consecutive = 0;
    }

    /// 是否应在下次启动进入安全模式。
    pub fn should_enter_safe_mode(&self) -> bool {
        self.consecutive >= SAFE_MODE_THRESHOLD
    }
}

/// 依据连续崩溃次数给出启动模式。
///
/// 达到阈值进入 [`AppState::SafeMode`]，否则正常进入 [`AppState::Running`]。
pub fn startup_mode(consecutive: u32) -> AppState {
    if consecutive >= SAFE_MODE_THRESHOLD {
        AppState::SafeMode
    } else {
        AppState::Running
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_consecutive_crashes_trigger_safe_mode() {
        let mut tracker = CrashTracker::new();
        assert!(!tracker.should_enter_safe_mode());

        tracker.record_crash();
        assert!(
            !tracker.should_enter_safe_mode(),
            "1 次崩溃不应进入安全模式"
        );

        tracker.record_crash();
        assert!(
            tracker.should_enter_safe_mode(),
            "2 次连续崩溃应进入安全模式"
        );
        assert_eq!(tracker.consecutive(), 2);
    }

    #[test]
    fn seeded_tracker_matches_threshold() {
        let tracker = CrashTracker::from_consecutive(2);
        assert_eq!(tracker.consecutive(), 2);
        assert!(tracker.should_enter_safe_mode());
    }

    #[test]
    fn normal_run_resets_counter() {
        let mut tracker = CrashTracker::new();
        tracker.record_crash();
        tracker.record_crash();
        assert!(tracker.should_enter_safe_mode());

        tracker.mark_normal_run();
        assert_eq!(tracker.consecutive(), 0);
        assert!(!tracker.should_enter_safe_mode());
    }

    #[test]
    fn startup_mode_matches_threshold() {
        assert_eq!(startup_mode(0), AppState::Running);
        assert_eq!(startup_mode(1), AppState::Running);
        assert_eq!(startup_mode(2), AppState::SafeMode);
        assert_eq!(startup_mode(5), AppState::SafeMode);
    }

    #[test]
    fn crash_record_holds_fields() {
        let now = SystemTime::now();
        let record = CrashRecord::new(now, Some(AppState::Running), "panic".to_string());
        assert_eq!(record.state, Some(AppState::Running));
        assert_eq!(record.detail, "panic");
    }
}
