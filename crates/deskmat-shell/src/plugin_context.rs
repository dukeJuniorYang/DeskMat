//! 装配层按插件持有的宿主上下文转发器（ADR-0006）。
//!
//! 注册表为每个已登记插件装配一个 owned [`PluginContext`]：封装该插件的命名空间私有存储，
//! 能力查询委托权限检查点。徽标 / 进度 / 预览按钮 / 通知等需要落到 UI 委托的方法，随 R2
//! UI 层接入，当前为空操作（deny / no-op 兜底）。
//!
//! 本类型是 shell 组装层的 owned 转发器：与 WASM 实例 Store 内的转发器指向同一套上下文
//! 语义；core `Plugin::activate` 借用参数的收敛见 ADR-0006 §5。

use deskmat_core::permission::PermissionAuthorizer;
use deskmat_core::plugin::{PluginContext, PluginStorage};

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
}

impl PluginContext for HostPluginContext {
    fn set_badge(&mut self, _count: Option<u32>) {
        // R2 UI 委托待接：徽标数字需落到插件入口图标，当前暂不落盘 / 不投递。
    }

    fn set_progress(&mut self, _progress: Option<f32>) {
        // R2 UI 委托待接：进度条需落到入口图标，当前为空操作。
    }

    fn set_preview_actions(&mut self, _actions: Vec<String>) {
        // R2 UI 委托待接：预览按钮需经 UI 调度注册，当前为空操作。
    }

    fn notify(&mut self, _title: &str, _body: &str) {
        // R2 通知委托待接：系统通知需经平台通知通道，当前为空操作。
    }

    fn request_capability(&mut self, name: &str) -> bool {
        self.authorizer
            .as_ref()
            .map(|authorizer| authorizer.authorize(name).is_allowed())
            .unwrap_or(false)
    }

    fn storage(&mut self) -> &mut dyn PluginStorage {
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
