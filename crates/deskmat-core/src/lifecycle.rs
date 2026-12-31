//! 应用生命周期状态机（对应清单 B1.1 / B1.2 / B1.3）。
//!
//! 这里只定义状态与合法转换，不依赖平台、不接触消息循环；具体何时触发转换，
//! 由组装层（shell）在启动、挂起、退出、崩溃等事件点驱动。
//!
//! ## 状态语义
//!
//! | 状态 | 含义 |
//! |---|---|
//! | [`AppState::Starting`] | 启动进行中，尚未完成资源装配 |
//! | [`AppState::Running`] | 正常运行，表面可见、可响应交互 |
//! | [`AppState::Suspended`] | 挂起（锁屏 / 休眠 / 切出前台），暂停后台活动 |
//! | [`AppState::ShuttingDown`] | 关闭进行中，正在释放模块与屏幕占位 |
//! | [`AppState::Crashed`] | 运行中崩溃，处于失败态 |
//! | [`AppState::SafeMode`] | 安全模式：降级运行，禁用可疑插件与增强能力 |

use crate::error::{Error, Result};

/// 应用生命周期状态。
///
/// 标记 `#[non_exhaustive]`：后续可能补充新的生命周期阶段（如预热中），
/// 调用方在 `match` 时须保留 `_` 分支。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AppState {
    /// 启动进行中。
    Starting,
    /// 正常运行。
    Running,
    /// 挂起。
    Suspended,
    /// 关闭进行中。
    ShuttingDown,
    /// 崩溃。
    Crashed,
    /// 安全模式。
    SafeMode,
}

impl AppState {
    /// 判断从当前状态能否转换到目标状态。
    ///
    /// 转换表是唯一事实来源；`StateMachine` 的合法性校验直接调用本函数。
    pub fn can_transition(self, to: AppState) -> bool {
        matches!(
            (self, to),
            // 启动阶段：成功进入运行态，或失败进入崩溃 / 安全模式。
            (AppState::Starting, AppState::Running)
                | (AppState::Starting, AppState::Crashed)
                | (AppState::Starting, AppState::SafeMode)
            // 运行 / 挂起：可互相恢复，也可进入关闭、崩溃、安全模式。
            | (AppState::Running, AppState::Suspended)
                | (AppState::Running, AppState::ShuttingDown)
                | (AppState::Running, AppState::Crashed)
                | (AppState::Running, AppState::SafeMode)
            | (AppState::Suspended, AppState::Running)
                | (AppState::Suspended, AppState::ShuttingDown)
                | (AppState::Suspended, AppState::Crashed)
                | (AppState::Suspended, AppState::SafeMode)
            // 崩溃后可降级进入安全模式。
            | (AppState::Crashed, AppState::SafeMode)
            // 安全模式：可回正常运行，或退出。
            | (AppState::SafeMode, AppState::Running)
                | (AppState::SafeMode, AppState::ShuttingDown)
        )
    }

    /// 稳定的小写蛇串标识，供诊断快照 / 日志等机器可读场景落盘。
    pub fn as_str(self) -> &'static str {
        match self {
            AppState::Starting => "starting",
            AppState::Running => "running",
            AppState::Suspended => "suspended",
            AppState::ShuttingDown => "shutting_down",
            AppState::Crashed => "crashed",
            AppState::SafeMode => "safe_mode",
        }
    }
}

/// 应用状态跟踪器。
///
/// 只保存当前状态并校验转换合法性；不持有对象、不跨线程。
/// 初始状态为 [`AppState::Starting`]。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateMachine {
    current: AppState,
}

impl Default for StateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl StateMachine {
    /// 以 [`AppState::Starting`] 初始状态创建状态机。
    pub fn new() -> Self {
        Self {
            current: AppState::Starting,
        }
    }

    /// 当前状态。
    pub fn state(&self) -> AppState {
        self.current
    }

    /// 尝试转换到目标状态。
    ///
    /// 合法转换直接更新当前状态；非法转换返回
    /// [`Error::InvalidState`]，不静默放行。
    pub fn transition(&mut self, to: AppState) -> Result<()> {
        if !self.current.can_transition(to) {
            return Err(Error::InvalidState(format!(
                "非法状态转换: {self:?} -> {to:?}"
            )));
        }
        self.current = to;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_in_starting() {
        let sm = StateMachine::new();
        assert_eq!(sm.state(), AppState::Starting);
    }

    #[test]
    fn legal_start_to_running_succeeds() {
        let mut sm = StateMachine::new();
        let res = sm.transition(AppState::Running);
        assert!(res.is_ok(), "启动到运行应合法: {res:?}");
        assert_eq!(sm.state(), AppState::Running);
    }

    #[test]
    fn illegal_transition_is_rejected() {
        let mut sm = StateMachine::new();
        assert!(sm.transition(AppState::Running).is_ok(), "setup");
        // 运行态不能回退到启动态。
        let res = sm.transition(AppState::Starting);
        assert!(res.is_err(), "非法转换应报错: {res:?}");
        assert!(
            matches!(res, Err(Error::InvalidState(_))),
            "应为 InvalidState"
        );
        // 状态未被改动。
        assert_eq!(sm.state(), AppState::Running);
    }

    #[test]
    fn crashed_can_only_go_to_safe_mode() {
        let mut sm = StateMachine::new();
        assert!(sm.transition(AppState::Running).is_ok(), "setup");
        assert!(sm.transition(AppState::Crashed).is_ok(), "崩溃转换合法");
        // 崩溃态不能直接回运行。
        let res = sm.transition(AppState::Running);
        assert!(res.is_err(), "崩溃到运行应非法: {res:?}");
        assert!(
            matches!(res, Err(Error::InvalidState(_))),
            "应为 InvalidState"
        );
        // 但可降级到安全模式。
        let res = sm.transition(AppState::SafeMode);
        assert!(res.is_ok(), "崩溃到安全模式合法: {res:?}");
        assert_eq!(sm.state(), AppState::SafeMode);
    }

    #[test]
    fn suspended_and_run_can_recover() {
        let mut sm = StateMachine::new();
        assert!(sm.transition(AppState::Running).is_ok(), "setup");
        assert!(sm.transition(AppState::Suspended).is_ok(), "运行到挂起合法");
        assert!(sm.transition(AppState::Running).is_ok(), "挂起到运行合法");
        assert_eq!(sm.state(), AppState::Running);
    }

    #[test]
    fn self_transition_is_rejected() {
        let mut sm = StateMachine::new();
        assert!(sm.transition(AppState::Running).is_ok(), "setup");
        let res = sm.transition(AppState::Running);
        assert!(res.is_err(), "同态转换应非法: {res:?}");
        assert_eq!(sm.state(), AppState::Running);
    }

    #[test]
    fn shutting_down_is_terminal() {
        let mut sm = StateMachine::new();
        assert!(sm.transition(AppState::Running).is_ok(), "setup");
        assert!(
            sm.transition(AppState::ShuttingDown).is_ok(),
            "进入关闭态合法"
        );
        let res = sm.transition(AppState::Running);
        assert!(res.is_err(), "关闭态不能回到运行态: {res:?}");
        assert_eq!(sm.state(), AppState::ShuttingDown);
    }

    #[test]
    fn starting_can_go_directly_to_crashed_or_safe_mode() {
        let mut crashed = StateMachine::new();
        assert!(
            crashed.transition(AppState::Crashed).is_ok(),
            "启动失败进入崩溃态合法"
        );
        assert_eq!(crashed.state(), AppState::Crashed);

        let mut safe = StateMachine::new();
        assert!(
            safe.transition(AppState::SafeMode).is_ok(),
            "启动降级进入安全模式合法"
        );
        assert_eq!(safe.state(), AppState::SafeMode);
    }

    #[test]
    fn state_strings_are_stable_snake_case() {
        assert_eq!(AppState::Starting.as_str(), "starting");
        assert_eq!(AppState::Running.as_str(), "running");
        assert_eq!(AppState::Suspended.as_str(), "suspended");
        assert_eq!(AppState::ShuttingDown.as_str(), "shutting_down");
        assert_eq!(AppState::Crashed.as_str(), "crashed");
        assert_eq!(AppState::SafeMode.as_str(), "safe_mode");
    }
}
