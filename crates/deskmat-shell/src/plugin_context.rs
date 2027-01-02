//! 装配层按插件持有的宿主上下文转发器（ADR-0006）。
//!
//! 注册表为每个已登记插件装配一个 owned [`PluginContext`]：封装该插件的命名空间私有存储，
//! 能力查询委托权限检查点。徽标 / 进度这类「落到主栏图标上的状态」经 [`SharedUiState`]
//! 写进注册表持有的共享槽，由编排层在主栏刷新时读取；预览按钮 / 通知仍随 R2 UI 层接入。
//!
//! 本类型是 shell 组装层的 owned 转发器：与 WASM 实例 Store 内的转发器指向同一套上下文
//! 语义；core `Plugin::activate` 借用参数的收敛见 ADR-0006 §5。

use deskmat_core::badge::Progress;
use deskmat_core::error::{Error, Result};
use deskmat_core::notify::{Notification, NOTIFY_PENDING_MAX};
use deskmat_core::permission::{
    PermissionAuthorizer, PermissionPrompter, PermissionState, PromptDecision,
};
use deskmat_core::plugin::{PluginContext, PluginStorage};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::permission_store::PermissionStore;

/// 能力名：系统通知（对应 [`PluginContext::notify`]）。
const CAP_NOTIFY: &str = "notify";
/// 能力名：图标徽标（对应 [`PluginContext::set_badge`]）。
const CAP_BADGE: &str = "badge";
/// 能力名：图标进度（对应 [`PluginContext::set_progress`]）。
const CAP_PROGRESS: &str = "progress";
/// 能力名：悬停预览按钮组（对应 [`PluginContext::set_preview_actions`]）。
const CAP_PREVIEW_ACTIONS: &str = "preview.actions";

/// 共享授权检查点：上下文交出适配器后，注册表条目仍持同一实例供编排层撤销 / 查询。
pub(crate) type SharedAuthorizer = Arc<Mutex<Box<dyn PermissionAuthorizer>>>;

/// 插件自报的图标状态（徽标数字 + 进度）。
///
/// 插件在自己的工作线程里经 [`PluginContext`] 写入，主栏刷新时由 UI 线程读取——这是
/// worker → 主线程的第一条状态回传通路。`revision` 只增不减，编排层据此判断「有没有
/// 变化」，避免每轮消息循环都重载图标。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PluginUiState {
    /// 徽标数字；`None` 与 `0` 都不画。
    pub(crate) badge: Option<u32>,
    /// 图标进度；`None` 不画。
    pub(crate) progress: Option<Progress>,
    /// 写入计数：每次 `set_badge` / `set_progress` 自增。
    pub(crate) revision: u64,
}

impl PluginUiState {
    /// 写入徽标并推进修订号；`0` 与 `None` 等价（都表示「无未读」）。
    fn set_badge(&mut self, count: Option<u32>) {
        let normalized = count.filter(|value| *value > 0);
        if self.badge != normalized {
            self.badge = normalized;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// 写入进度并推进修订号；`f32` 归一化失败（`NaN`）按清除处理。
    fn set_progress(&mut self, progress: Option<f32>) {
        let normalized = progress.and_then(Progress::from_f32);
        if self.progress != normalized {
            self.progress = normalized;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

/// 注册表与上下文共享的 UI 状态槽。
pub(crate) type SharedUiState = Arc<Mutex<PluginUiState>>;

/// 插件通知的投递槽：插件线程入队，UI 线程每轮取走弹托盘气泡（U3b）。
///
/// 与 [`SharedUiState`] 的区别：徽标 / 进度是「覆盖式状态」，通知是「一次性事件」，
/// 故这里用队列而非单值。队列有上限（[`NOTIFY_PENDING_MAX`]），满了丢最旧的一条并计数，
/// 避免插件一次刷屏把 UI 线程拖住。
#[derive(Default)]
pub(crate) struct NotificationSink {
    /// 待弹通知，按入队顺序保存。
    queue: Mutex<Vec<Notification>>,
    /// 因未授予 `notify` 能力被拒的次数（可观测：宿主不静默吞掉拒绝）。
    rejected: AtomicU64,
    /// 因队列满被丢弃的次数。
    dropped: AtomicU64,
}

impl NotificationSink {
    /// 入队一条通知；队列满时丢最旧的一条并计数。
    fn push(&self, notification: Notification) {
        let Ok(mut queue) = self.queue.lock() else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        if queue.len() >= NOTIFY_PENDING_MAX {
            queue.remove(0);
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
        queue.push(notification);
    }

    /// 取走当前全部待弹通知（UI 线程调用）。
    pub(crate) fn take(&self) -> Vec<Notification> {
        let Ok(mut queue) = self.queue.lock() else {
            return Vec::new();
        };
        std::mem::take(&mut *queue)
    }

    /// 记一次「未授予被拒」。
    fn record_rejected(&self) {
        self.rejected.fetch_add(1, Ordering::Relaxed);
    }

    /// 被拒次数。
    pub(crate) fn rejected(&self) -> u64 {
        self.rejected.load(Ordering::Relaxed)
    }

    /// 丢弃次数。
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// 注册表与上下文共享的通知投递槽。
pub(crate) type SharedNotificationSink = Arc<NotificationSink>;

/// 装配层宿主上下文转发器：按插件持有私有存储与（可选）授权检查点。
pub struct HostPluginContext {
    /// 插件标识，用于授权询问定位。
    plugin_id: String,
    /// 插件展示名，用于授权弹窗文案。
    plugin_name: String,
    /// 该插件的命名空间私有存储（owned）。
    storage: Box<dyn PluginStorage>,
    /// 权限检查点；与注册表条目共享同一实例，上下文交出适配器后编排层仍可经条目撤销。
    /// 未装配时能力查询按拒绝兜底（deny-by-default）。
    authorizer: Option<SharedAuthorizer>,
    /// 未知状态下的授权询问器；未装配时首次询问直接按拒绝兜底（C2.2）。
    prompter: Option<Arc<dyn PermissionPrompter>>,
    /// 授权状态持久化句柄；未装配时授权状态仅内存态（B6.5）。
    permissions: Option<Arc<PermissionStore>>,
    /// 与注册表条目共享的图标状态槽；未装配时徽标 / 进度只做能力校验、不落地（测试与
    /// 旧构造路径按此兜底）。
    ui: Option<SharedUiState>,
    /// 与注册表条目共享的通知投递槽；未装配时 `notify` 按 `InvalidState` 失败（旧构造路径）。
    notifications: Option<SharedNotificationSink>,
}

// 授权状态查询 / 授予 / 拒绝 / 撤销端口供后续设置面板（B6.4）逐项查看与撤销接线；
// 本轮面板动态列表 UI 后置，这些端口先经状态机与注册表编排单测覆盖，暂未被生产路径调用。
#[allow(dead_code)]
impl HostPluginContext {
    /// 用私有存储、可选授权检查点、可选询问器与可选持久化句柄构造转发器。
    pub fn new(
        plugin_id: String,
        plugin_name: String,
        storage: Box<dyn PluginStorage>,
        authorizer: Option<SharedAuthorizer>,
        prompter: Option<Arc<dyn PermissionPrompter>>,
        permissions: Option<Arc<PermissionStore>>,
    ) -> Self {
        Self {
            plugin_id,
            plugin_name,
            storage,
            authorizer,
            prompter,
            permissions,
            ui: None,
            notifications: None,
        }
    }

    /// 接上图标状态槽（链式）：装配时注册表与上下文共享同一个 [`SharedUiState`]。
    pub(crate) fn with_ui(mut self, ui: SharedUiState) -> Self {
        self.ui = Some(ui);
        self
    }

    /// 接上通知投递槽（链式）：装配时注册表与上下文共享同一个 [`NotificationSink`]。
    pub(crate) fn with_notifications(mut self, notifications: SharedNotificationSink) -> Self {
        self.notifications = Some(notifications);
        self
    }

    /// 把一次 UI 状态写入落到共享槽（能力已校验通过后调用）。
    fn write_ui(&self, write: impl FnOnce(&mut PluginUiState)) {
        let Some(ui) = self.ui.as_ref() else {
            return;
        };
        if let Ok(mut guard) = ui.lock() {
            write(&mut guard);
        }
    }

    /// 集中授权判定：已授予放行；未声明 / 未装配拒绝；未知状态先询问一次，
    /// 按用户决策回写后再判定（拒绝粘性，后续不再重复询问）。
    fn ensure(&mut self, capability: &str) -> bool {
        let Some(authorizer) = self.authorizer.as_ref() else {
            return false;
        };
        let Ok(mut guard) = authorizer.lock() else {
            return false;
        };
        if !guard.is_declared(capability) {
            return false;
        }
        match guard.state(capability) {
            PermissionState::Granted => true,
            PermissionState::Denied => false,
            PermissionState::Unknown => {
                let Some(prompter) = self.prompter.as_ref() else {
                    return false;
                };
                let decision = prompter.prompt(&self.plugin_id, &self.plugin_name, capability);
                match decision {
                    PromptDecision::Allowed => {
                        // 已在上面判定为已声明；授予失败不改变拒绝兜底。
                        let _ = guard.grant(capability);
                        self.record_permission(capability, PermissionState::Granted);
                        true
                    }
                    PromptDecision::Denied => {
                        guard.deny(capability);
                        self.record_permission(capability, PermissionState::Denied);
                        false
                    }
                }
            }
        }
    }

    /// 把最新授权状态记入持久化句柄并回写文件；未装配句柄时为纯内存态。
    fn record_permission(&self, capability: &str, state: PermissionState) {
        if let Some(store) = self.permissions.as_ref() {
            store.record(&self.plugin_id, capability, state);
            store.persist();
        }
    }

    /// 查询能力当前授权状态（供后续设置面板汇总；不触发询问）。
    pub(crate) fn state(&self, capability: &str) -> PermissionState {
        self.authorizer
            .as_ref()
            .and_then(|authorizer| authorizer.lock().ok())
            .map(|guard| guard.state(capability))
            .unwrap_or(PermissionState::Unknown)
    }

    /// 授予能力（C2.1 授权入口）；检查点未装配返回 `InvalidState`。
    pub(crate) fn grant(&mut self, capability: &str) -> Result<()> {
        let Some(authorizer) = self.authorizer.as_ref() else {
            return Err(deskmat_core::error::Error::InvalidState(
                "权限检查点未装配".into(),
            ));
        };
        let mut guard = authorizer
            .lock()
            .map_err(|_| deskmat_core::error::Error::InvalidState("权限检查点锁定中毒".into()))?;
        guard.grant(capability)
    }

    /// 拒绝能力（C2.3 粘性，后续不再重复询问）。
    pub(crate) fn deny(&mut self, capability: &str) {
        if let Some(authorizer) = self.authorizer.as_ref() {
            if let Ok(mut guard) = authorizer.lock() {
                guard.deny(capability);
            }
        }
    }

    /// 撤销已授予 / 拒绝的能力（C2.4 立即回到未授予状态）。
    pub(crate) fn revoke(&mut self, capability: &str) {
        if let Some(authorizer) = self.authorizer.as_ref() {
            if let Ok(mut guard) = authorizer.lock() {
                guard.revoke(capability);
            }
        }
    }
}

impl PluginContext for HostPluginContext {
    fn set_badge(&mut self, count: Option<u32>) {
        // 未授予 `badge` 能力直接拒绝（C2.1）；授予后写进共享槽，主栏刷新时读出来画角标。
        if self.ensure(CAP_BADGE) {
            self.write_ui(|state| state.set_badge(count));
        }
    }

    fn set_progress(&mut self, progress: Option<f32>) {
        // 同上：能力校验在前，写入共享槽在后；`-1.0` 由 core 归一化成不确定态。
        if self.ensure(CAP_PROGRESS) {
            self.write_ui(|state| state.set_progress(progress));
        }
    }

    fn set_preview_actions(&mut self, _actions: Vec<String>) {
        // R2 UI 委托待接：预览按钮需经 UI 调度注册；未授予 `preview.actions` 能力直接拒绝（C2.1）。
        if self.ensure(CAP_PREVIEW_ACTIONS) {
            // 待 R2 UI 委托接入。
        }
    }

    fn notify_result(&mut self, title: &str, body: &str) -> Result<()> {
        // 未授予 `notify` 能力直接拒绝（C2.1）：拒绝要能被调用方看到，不静默吞掉。
        if !self.ensure(CAP_NOTIFY) {
            if let Some(sink) = self.notifications.as_ref() {
                sink.record_rejected();
            }
            tracing::warn!(
                plugin_id = %self.plugin_id,
                "插件调用 notify 但未授予 notify 能力，通知被拒绝"
            );
            return Err(Error::PermissionDenied(format!(
                "插件 {} 未授予 notify 能力",
                self.plugin_id
            )));
        }
        // 内容校验 / 清洗 / 截断在 core 完成；平台层只负责把结果塞进气泡。
        let notification = Notification::new(title, body)?;
        let Some(sink) = self.notifications.as_ref() else {
            return Err(Error::InvalidState("通知投递槽未装配".into()));
        };
        sink.push(notification);
        Ok(())
    }

    fn request_capability(&mut self, name: &str) -> bool {
        self.ensure(name)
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

    // 通知不覆盖：走 trait 默认实现（转发 `notify_result` → `Unsupported`），
    // 让「激活占位上下文没有通知通路」成为可被调用方看到的失败，而不是静默无操作。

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
    use deskmat_core::permission::{MemoryAuthorizer, PromptDecision};
    use deskmat_core::testing::{plugin_context_contract, FakePrompter};
    use std::collections::BTreeMap;
    use std::sync::Arc;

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
        ctx_with_prompter(declared, None)
    }

    fn ctx_with_prompter(
        declared: &[&str],
        prompter: Option<Arc<dyn PermissionPrompter>>,
    ) -> HostPluginContext {
        let authorizer: SharedAuthorizer = Arc::new(Mutex::new(Box::new(MemoryAuthorizer::new(
            declared.iter().map(|item| (*item).to_owned()).collect(),
        ))
            as Box<dyn PermissionAuthorizer>));
        HostPluginContext::new(
            "test-plugin".to_owned(),
            "测试插件".to_owned(),
            Box::new(MemoryStorage(BTreeMap::new())),
            Some(authorizer),
            prompter,
            None,
        )
    }

    #[test]
    fn unassembled_authorizer_denies_by_default_and_grant_fails() {
        let mut ctx = HostPluginContext::new(
            "test-plugin".to_owned(),
            "测试插件".to_owned(),
            Box::new(MemoryStorage(BTreeMap::new())),
            None,
            None,
            None,
        );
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

    #[test]
    fn allow_decision_grants_and_does_not_reprompt() {
        let prompter = Arc::new(FakePrompter::new(PromptDecision::Allowed));
        let mut ctx = ctx_with_prompter(&["notify"], Some(prompter.clone()));
        assert!(ctx.request_capability("notify"));
        assert!(ctx.request_capability("notify"));
        assert_eq!(prompter.asked_count(), 1, "授予后不应再次询问");
    }

    #[test]
    fn deny_decision_is_sticky_and_does_not_reprompt() {
        let prompter = Arc::new(FakePrompter::new(PromptDecision::Denied));
        let mut ctx = ctx_with_prompter(&["notify"], Some(prompter.clone()));
        assert!(!ctx.request_capability("notify"));
        assert!(!ctx.request_capability("notify"));
        assert_eq!(prompter.asked_count(), 1, "拒绝粘性，不应再次询问");
    }

    #[test]
    fn revoke_returns_to_unknown_and_reprompts() {
        let prompter = Arc::new(FakePrompter::new(PromptDecision::Allowed));
        let mut ctx = ctx_with_prompter(&["notify"], Some(prompter.clone()));
        assert!(ctx.request_capability("notify"));
        ctx.revoke("notify");
        assert!(ctx.request_capability("notify"));
        assert_eq!(prompter.asked_count(), 2, "撤销后再次访问应重新询问");
    }

    #[test]
    fn undeclared_capability_is_not_prompted() {
        let prompter = Arc::new(FakePrompter::new(PromptDecision::Allowed));
        let mut ctx = ctx_with_prompter(&["notify"], Some(prompter.clone()));
        assert!(!ctx.request_capability("clipboard.read"));
        assert_eq!(prompter.asked_count(), 0, "未声明能力不询问");
    }

    #[test]
    fn badge_and_progress_land_in_the_shared_slot_only_after_grant() {
        let slot: SharedUiState = Arc::new(Mutex::new(PluginUiState::default()));
        let mut ctx = ctx_with(&[CAP_BADGE, CAP_PROGRESS]).with_ui(slot.clone());

        // 声明但未授予：写入必须被拒绝，槽保持不变。
        ctx.set_badge(Some(3));
        ctx.set_progress(Some(0.5));
        assert_eq!(read(&slot), PluginUiState::default());

        assert!(ctx.grant(CAP_BADGE).is_ok());
        ctx.set_badge(Some(3));
        assert_eq!(read(&slot).badge, Some(3));
        let revision = read(&slot).revision;

        // 重复写同一个值不推进修订号（避免主栏每轮都重载图标）。
        ctx.set_badge(Some(3));
        assert_eq!(read(&slot).revision, revision, "同值写入不推进修订号");
        // 0 与 None 等价，都清空。
        ctx.set_badge(Some(0));
        assert_eq!(read(&slot).badge, None);

        assert!(ctx.grant(CAP_PROGRESS).is_ok());
        ctx.set_progress(Some(-1.0));
        assert_eq!(read(&slot).progress, Some(Progress::Indeterminate));
        ctx.set_progress(Some(f32::NAN));
        assert_eq!(read(&slot).progress, None, "NaN 按清除处理");
        ctx.set_progress(Some(0.25));
        assert_eq!(read(&slot).progress, Some(Progress::permille(250)));
    }

    /// 读一份共享槽快照。
    fn read(slot: &SharedUiState) -> PluginUiState {
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    #[test]
    #[allow(unsafe_code)]
    fn satisfies_core_contract() {
        let mut ctx = HostPluginContext::new(
            "test-plugin".to_owned(),
            "测试插件".to_owned(),
            Box::new(MemoryStorage(BTreeMap::new())),
            None,
            None,
            None,
        );
        plugin_context_contract(&mut ctx);
    }
}
