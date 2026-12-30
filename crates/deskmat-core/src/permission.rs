//! 权限检查点与授权状态机（对应清单 C2）。
//!
//! 本模块只做集中授权判定与状态记录；弹窗提示、系统授权策略、撤销后的即时生效联动
//! 分别随 UI / 平台层接入。core 不持有任何平台句柄。
//!
//! - **C2.1 集中检查点**：所有敏感能力调用都经过 [`PermissionAuthorizer::authorize`]，
//!   业务侧不得绕开本端口直接判断能力。
//! - **C2.2 未授权拒绝**：未声明或未授予的能力判定为 [`PermissionDecision::Denied`]，
//!   由调用方映射为 `Error::PermissionDenied`，插件不崩溃。
//! - **C2.3 拒绝粘性**：被拒绝的能力状态为 [`PermissionState::Denied`]，后续调用直接拒绝、
//!   不再重复弹窗；调用方仅凭 [`PermissionAuthorizer::state`] 判断是否需要询问。
//! - **C2.4 可撤销**：[`PermissionAuthorizer::revoke`] 立即清除授权状态，下次访问按未授予处理。

use crate::error::{Error, Result};
use std::collections::BTreeMap;

/// 单个能力的授权状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
    /// 尚未询问 / 未登记，调用方才可向用户弹窗。
    Unknown,
    /// 已授予。
    Granted,
    /// 已被拒绝（粘性：后续不再重复询问，直接拒绝）。
    Denied,
}

/// 授权判定结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionDecision {
    /// 允许调用。
    Allowed,
    /// 拒绝调用（未声明、未授予或已撤销均归为拒绝）。
    Denied,
}

impl PermissionDecision {
    /// 是否允许。
    pub fn is_allowed(&self) -> bool {
        matches!(self, PermissionDecision::Allowed)
    }
}

/// 授权询问的用户决策（C2.2 首次询问回写结果）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptDecision {
    /// 用户允许该能力，回写为 [`PermissionState::Granted`]。
    Allowed,
    /// 用户拒绝该能力，回写为 [`PermissionState::Denied`]（粘性，C2.3）。
    Denied,
}

/// 授权询问端口：能力处于 [`PermissionState::Unknown`] 时向用户询问一次。
///
/// 生产实现接原生弹窗；测试替身可固定决策或记录询问次数。core 不持有任何平台句柄，
/// 询问文案与能力用途映射由装配层提供。
pub trait PermissionPrompter: Send + Sync {
    /// 询问是否授予 `capability`；`plugin_id` / `plugin_name` 仅用于弹窗定位与文案。
    fn prompt(&self, plugin_id: &str, plugin_name: &str, capability: &str) -> PromptDecision;
}

/// 权限端口：所有敏感能力调用都经过 [`authorize`](Self::authorize) 这一个检查点。
///
/// 业务 / 插件代码只依赖本 trait；测试与生产可互换。
pub trait PermissionAuthorizer: Send {
    /// 能力是否在清单中声明；未声明能力不进入询问 / 授予流程。
    fn is_declared(&self, capability: &str) -> bool;

    /// 能力当前状态；供调用方判断是否需要弹窗——仅 [`PermissionState::Unknown`] 时询问，
    /// [`PermissionState::Denied`] / [`PermissionState::Granted`] 都不再重复询问。
    fn state(&self, capability: &str) -> PermissionState;

    /// 集中授权检查点：返回该能力本次是否允许调用。
    fn authorize(&self, capability: &str) -> PermissionDecision;

    /// 授予能力；未在清单声明的能力返回 [`Error::InvalidArgument`]。
    fn grant(&mut self, capability: &str) -> Result<()>;

    /// 拒绝能力（粘性，C2.3）。
    fn deny(&mut self, capability: &str);

    /// 撤销已授予 / 拒绝的能力（C2.4，立即生效，回到 [`PermissionState::Unknown`]）。
    fn revoke(&mut self, capability: &str);
}

/// 内存授权状态机（纯决策，可直接作为测试替身；真实实现可对接系统授权与弹窗）。
#[derive(Debug, Default)]
pub struct MemoryAuthorizer {
    /// 清单中声明的能力集合。
    declared: Vec<String>,
    /// 各能力当前授权状态；缺省视为 [`PermissionState::Unknown`]。
    state: BTreeMap<String, PermissionState>,
}

impl MemoryAuthorizer {
    /// 用清单声明的能力集合构造授权状态机。
    pub fn new(declared: Vec<String>) -> Self {
        Self {
            declared,
            state: BTreeMap::new(),
        }
    }

    /// 导出当前非缺省（非 [`PermissionState::Unknown`]）的能力状态快照，供持久化层回写。
    ///
    /// 纯只读决策导出；`Unknown` 缺省不落盘，重启后按未授予处理。
    pub fn snapshot(&self) -> BTreeMap<String, PermissionState> {
        self.state
            .iter()
            .filter(|(_, state)| **state != PermissionState::Unknown)
            .map(|(capability, state)| (capability.clone(), *state))
            .collect()
    }
}

impl PermissionAuthorizer for MemoryAuthorizer {
    fn is_declared(&self, capability: &str) -> bool {
        self.declared.iter().any(|item| item == capability)
    }

    fn state(&self, capability: &str) -> PermissionState {
        self.state
            .get(capability)
            .copied()
            .unwrap_or(PermissionState::Unknown)
    }

    fn authorize(&self, capability: &str) -> PermissionDecision {
        if self.is_declared(capability) && self.state(capability) == PermissionState::Granted {
            PermissionDecision::Allowed
        } else {
            PermissionDecision::Denied
        }
    }

    fn grant(&mut self, capability: &str) -> Result<()> {
        if !self.is_declared(capability) {
            return Err(Error::InvalidArgument(format!(
                "能力未在清单声明: {capability}"
            )));
        }
        self.state
            .insert(capability.to_string(), PermissionState::Granted);
        Ok(())
    }

    fn deny(&mut self, capability: &str) {
        self.state
            .insert(capability.to_string(), PermissionState::Denied);
    }

    fn revoke(&mut self, capability: &str) {
        self.state.remove(capability);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undeclared_capability_is_denied() {
        let authorizer = MemoryAuthorizer::new(vec!["clipboard.read".to_string()]);
        let decision = authorizer.authorize("storage.write");
        assert!(!decision.is_allowed(), "未声明能力必须被拒绝");
        assert_eq!(authorizer.state("storage.write"), PermissionState::Unknown);
    }

    #[test]
    fn grant_then_allow() {
        let mut authorizer = MemoryAuthorizer::new(vec!["clipboard.read".to_string()]);
        assert!(!authorizer.authorize("clipboard.read").is_allowed());
        assert!(authorizer.grant("clipboard.read").is_ok());
        assert!(authorizer.authorize("clipboard.read").is_allowed());
        assert_eq!(authorizer.state("clipboard.read"), PermissionState::Granted);
    }

    #[test]
    fn deny_is_sticky_and_does_not_reprompt() {
        let mut authorizer = MemoryAuthorizer::new(vec!["clipboard.read".to_string()]);
        authorizer.deny("clipboard.read");
        assert!(!authorizer.authorize("clipboard.read").is_allowed());
        assert_eq!(authorizer.state("clipboard.read"), PermissionState::Denied);
        // 撤销前一直保持拒绝，调用方不应再弹窗。
        assert!(!authorizer.authorize("clipboard.read").is_allowed());
    }

    #[test]
    fn revoke_takes_effect_immediately() {
        let mut authorizer = MemoryAuthorizer::new(vec!["clipboard.read".to_string()]);
        assert!(authorizer.grant("clipboard.read").is_ok());
        assert!(authorizer.authorize("clipboard.read").is_allowed());

        authorizer.revoke("clipboard.read");
        assert!(!authorizer.authorize("clipboard.read").is_allowed());
        assert_eq!(authorizer.state("clipboard.read"), PermissionState::Unknown);
    }

    #[test]
    fn grant_undeclared_is_rejected() {
        let mut authorizer = MemoryAuthorizer::new(vec!["clipboard.read".to_string()]);
        assert!(authorizer.grant("storage.write").is_err());
        assert!(!authorizer.authorize("storage.write").is_allowed());
    }

    #[test]
    fn snapshot_excludes_unknown_and_revoked() {
        let mut authorizer = MemoryAuthorizer::new(vec!["notify".to_string(), "badge".to_string()]);
        assert!(authorizer.snapshot().is_empty(), "缺省状态不应进入快照");

        assert!(authorizer.grant("notify").is_ok());
        authorizer.deny("badge");
        let snapshot = authorizer.snapshot();
        assert_eq!(snapshot.get("notify"), Some(&PermissionState::Granted));
        assert_eq!(snapshot.get("badge"), Some(&PermissionState::Denied));

        authorizer.revoke("notify");
        let snapshot = authorizer.snapshot();
        assert!(!snapshot.contains_key("notify"), "撤销后回到缺省，不进快照");
        assert_eq!(snapshot.get("badge"), Some(&PermissionState::Denied));
    }
}
