//! 装配层按插件持有的宿主上下文转发器（ADR-0006）。
//!
//! 注册表为每个已登记插件装配一个 owned [`PluginContext`]：封装该插件的命名空间私有存储，
//! 能力查询委托权限检查点。徽标 / 进度 / 预览按钮 / 通知等需要落到 UI 委托的方法，随 R2
//! UI 层接入，当前为空操作（deny / no-op 兜底）。
//!
//! 本类型是 shell 组装层的 owned 转发器：与 WASM 实例 Store 内的转发器指向同一套上下文
//! 语义；core `Plugin::activate` 借用参数的收敛见 ADR-0006 §5。

use deskmat_core::error::Result;
use deskmat_core::permission::PermissionAuthorizer;
use deskmat_core::plugin::{PluginContext, PluginStorage};

/// 能力名：系统通知（对应 [`PluginContext::notify`]）。
const CAP_NOTIFY: &str = "notify";
/// 能力名：图标徽标（对应 [`PluginContext::set_badge`]）。
const CAP_BADGE: &str = "badge";
/// 能力名：图标进度（对应 [`PluginContext::set_progress`]）。
const CAP_PROGRESS: &str = "progress";
/// 能力名：悬停预览按钮组（对应 [`PluginContext::set_preview_actions`]）。
const CAP_PREVIEW_ACTIONS: &str = "preview.actions";

/// 装配层宿主上下文转发器：按插件持有私有存储与（可选）授权检查点。
pub struct HostPluginContext {
    /// 该插件的命名空间私有存储（owned）。
    storage: Box<dyn PluginStorage>,
    /// 权限检查点；未装配时能力查询按拒绝兜底（deny-by-default）。
    authorizer: Option<Box<dyn PermissionAuthorizer>>,
}

impl HostPluginContext {
    /// 用私有存储与可选授权检查点构造转发器。
    pub fn new(
        storage: Box<dyn PluginStorage>,
        authorizer: Option<Box<dyn PermissionAuthorizer>>,
    ) -> Self {
        Self {
            storage,
            authorizer,
        }
    }

    /// 集中授权判定：能力是否已授予；未装配检查点一律按拒绝处理（C2.2 deny-by-default）。
    fn allowed(&self, capability: &str) -> bool {
        self.authorizer
            .as_ref()
            .map(|authorizer| authorizer.authorize(capability).is_allowed())
            .unwrap_or(false)
    }

    /// 授予能力（C2.1 授权入口）；检查点未装配返回 `InvalidState`。
    ///
    /// 授权弹窗 UI 接入后由编排层调用；当前供测试与后续端口复用。
    #[allow(dead_code)] // 授权弹窗随 R2 UI 接入后启用
    pub(crate) fn grant(&mut self, capability: &str) -> Result<()> {
        self.authorizer
            .as_mut()
            .ok_or_else(|| deskmat_core::error::Error::InvalidState("权限检查点未装配".into()))?
            .grant(capability)
    }

    /// 拒绝能力（C2.3 粘性，后续不再重复询问）。
    #[allow(dead_code)] // 授权弹窗随 R2 UI 接入后启用
    pub(crate) fn deny(&mut self, capability: &str) {
        if let Some(authorizer) = self.authorizer.as_mut() {
            authorizer.deny(capability);
        }
    }

    /// 撤销已授予 / 拒绝的能力（C2.4 立即回到未授予状态）。
    #[allow(dead_code)] // 授权弹窗随 R2 UI 接入后启用
    pub(crate) fn revoke(&mut self, capability: &str) {
        if let Some(authorizer) = self.authorizer.as_mut() {
            authorizer.revoke(capability);
        }
    }
}

impl PluginContext for HostPluginContext {
    fn set_badge(&mut self, _count: Option<u32>) {
        // R2 UI 委托待接：徽标数字需落到插件入口图标；未授予 `badge` 能力直接拒绝（C2.1）。
        if self.allowed(CAP_BADGE) {
            // 待 R2 UI 委托接入。
        }
    }

    fn set_progress(&mut self, _progress: Option<f32>) {
        // R2 UI 委托待接：进度条需落到入口图标；未授予 `progress` 能力直接拒绝（C2.1）。
        if self.allowed(CAP_PROGRESS) {
            // 待 R2 UI 委托接入。
        }
    }

    fn set_preview_actions(&mut self, _actions: Vec<String>) {
        // R2 UI 委托待接：预览按钮需经 UI 调度注册；未授予 `preview.actions` 能力直接拒绝（C2.1）。
        if self.allowed(CAP_PREVIEW_ACTIONS) {
            // 待 R2 UI 委托接入。
        }
    }

    fn notify(&mut self, _title: &str, _body: &str) {
        // R2 通知委托待接：系统通知需经平台通知通道；未授予 `notify` 能力直接拒绝（C2.1）。
        if self.allowed(CAP_NOTIFY) {
            // 待 R2 UI 委托接入。
        }
    }

    fn request_capability(&mut self, name: &str) -> bool {
        self.allowed(name)
    }

    fn storage(&mut self) -> &mut dyn PluginStorage {
        // 私有存储走命名空间目录隔离（D5.1），不挂对外能力门；读写边界由存储配额与目录约束。
        &mut *self.storage
    }
}

/// 空操作私有存储：仅用于激活批次借用上下文占位，不落地任何键值。
struct NullPluginStorage;

impl PluginStorage for NullPluginStorage {
    fn get(&self, _key: &str) -> Option<String> {
        None
    }

    fn set(&mut self, _key: &str, _value: &str) {}

    fn remove(&mut self, _key: &str) {}
}

/// 空操作激活上下文：承接 `Plugin::activate` 的借用参数接缝。
///
/// 各插件的 owned 上下文已经 `attach_context` 装入适配器；本占位不持有存储 / 权限，
/// 待 ADR-0006 §5 收敛 `activate` 签名后移除。能力查询按拒绝兜底。
pub(crate) struct NullPluginContext {
    storage: NullPluginStorage,
}

impl NullPluginContext {
    /// 构造空操作激活上下文。
    pub(crate) fn new() -> Self {
        Self {
            storage: NullPluginStorage,
        }
    }
}

impl PluginContext for NullPluginContext {
    fn set_badge(&mut self, _count: Option<u32>) {}

    fn set_progress(&mut self, _progress: Option<f32>) {}

    fn set_preview_actions(&mut self, _actions: Vec<String>) {}

    fn notify(&mut self, _title: &str, _body: &str) {}

    fn request_capability(&mut self, _name: &str) -> bool {
        false
    }

    fn storage(&mut self) -> &mut dyn PluginStorage {
        &mut self.storage
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::permission::MemoryAuthorizer;
    use std::collections::BTreeMap;

    /// 内存存储替身，供测试验证私有存储读写不挂能力门。
    struct MemoryStorage(BTreeMap<String, String>);

    impl PluginStorage for MemoryStorage {
        fn get(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }

        fn set(&mut self, key: &str, value: &str) {
            self.0.insert(key.to_owned(), value.to_owned());
        }

        fn remove(&mut self, key: &str) {
            self.0.remove(key);
        }
    }

    fn ctx_with(declared: &[&str]) -> HostPluginContext {
        let authorizer =
            MemoryAuthorizer::new(declared.iter().map(|item| (*item).to_owned()).collect());
        HostPluginContext::new(
            Box::new(MemoryStorage(BTreeMap::new())),
            Some(Box::new(authorizer)),
        )
    }

    #[test]
    fn unassembled_authorizer_denies_by_default_and_grant_fails() {
        let mut ctx = HostPluginContext::new(Box::new(MemoryStorage(BTreeMap::new())), None);
        assert!(!ctx.request_capability("notify"));
        assert!(ctx.grant("notify").is_err());
    }

    #[test]
    fn grant_then_allow_then_deny_then_revoke() {
        let mut ctx = ctx_with(&["notify"]);
        // 声明但未授予：拒绝。
        assert!(!ctx.request_capability("notify"));

        // 授予后放行。
        assert!(ctx.grant("notify").is_ok());
        assert!(ctx.request_capability("notify"));

        // 拒绝粘性：再次拒绝。
        ctx.deny("notify");
        assert!(!ctx.request_capability("notify"));

        // 撤销后立即回到未授予。
        ctx.revoke("notify");
        assert!(!ctx.request_capability("notify"));
    }

    #[test]
    fn grant_undeclared_capability_is_rejected() {
        let mut ctx = ctx_with(&["notify"]);
        assert!(ctx.grant("clipboard.read").is_err());
        assert!(!ctx.request_capability("clipboard.read"));
    }

    #[test]
    fn each_voiced_capability_maps_to_its_own_authorizer() {
        let mut ctx = ctx_with(&[CAP_BADGE, CAP_PROGRESS, CAP_PREVIEW_ACTIONS, CAP_NOTIFY]);
        for cap in [CAP_BADGE, CAP_PROGRESS, CAP_PREVIEW_ACTIONS, CAP_NOTIFY] {
            assert!(!ctx.request_capability(cap), "授予前应拒绝: {cap}");
            assert!(ctx.grant(cap).is_ok());
            assert!(ctx.request_capability(cap), "授予后应放行: {cap}");
        }
    }

    #[test]
    fn private_storage_read_write_is_not_gated_by_capability() {
        let mut ctx = ctx_with(&[]);
        // 未授予任何对外能力，私有存储仍可读写（D5.1 命名空间隔离为主防线）。
        ctx.storage().set("k", "v");
        assert_eq!(ctx.storage().get("k"), Some("v".to_owned()));
        ctx.storage().remove("k");
        assert!(ctx.storage().get("k").is_none());
    }
}
