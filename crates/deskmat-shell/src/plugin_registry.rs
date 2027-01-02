//! 插件注册表骨架（ADR-0005、C6.1）。
//!
//! 承接扫描阶段的 [`LoadReport`]：为每个成功清单建立命名空间私有存储，保留失败记录；
//! 适配器（可驱动的 [`Plugin`] 实例）挂载位预留，待资产加载（WASM 字节 / L2/L3 资产）
//! 接线后填充。注册表本身不派生线程，生命周期调度由上层编排。

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};

use deskmat_core::bus::AppEvent;
use deskmat_core::config::ConfigChange;
use deskmat_core::permission::{
    MemoryAuthorizer, PermissionAuthorizer, PermissionPrompter, PermissionState,
};
use deskmat_core::plugin::{
    HookFailure, HookFailureCategory, LoadFailure, LoadReport, Manifest, Plugin, PluginContext,
    PluginHook, StorageNamespace, HOOK_TIMEOUT,
};
use deskmat_core::scheduler::{ScheduledJob, Scheduler, TaskId};

use crate::permission_store::PermissionStore;
use crate::plugin_context::{
    HostPluginContext, NotificationSink, PluginUiState, SharedAuthorizer, SharedNotificationSink,
    SharedUiState,
};
use crate::plugin_storage::FilePluginStorage;
use crate::plugin_worker::PluginWorker;

/// 模块字节 → 可挂载适配器 的装配端口（运行时接缝）。
///
/// 生产实现为持有复用 `WasmRuntime` 的 WASM 适配器工厂；测试替身返回录制适配器。注册表只
/// 依赖本端口，不直接接触 wasmtime 与模块字节格式。
///
/// 分层归属（对应 `PluginLayer`）：本端口当前只服务 L1 WASM；L0 声明式无代码、不走适配器，
/// 由宿主直接渲染；L2 面板 / L3 原生进程预留各自工厂 ABI（WebView2 通信、命名管道 JSON-RPC），
/// 接线前不在本端口装配。
pub trait PluginAdapterFactory: Send {
    /// 由清单与模块字节构造适配器；构造失败返回 core 统一错误。
    fn build(&self, manifest: &Manifest, bytes: &[u8]) -> deskmat_core::Result<Box<dyn Plugin>>;
}

/// 单个已登记插件：清单、私有存储、owned 上下文转发器与可选适配器。
struct RegistryEntry {
    manifest: Manifest,
    /// 命名空间私有存储（供诊断 / 卸载清理读取目录）。
    storage: FilePluginStorage,
    /// 按插件装配的 owned 上下文转发器；挂载适配器时经 `Plugin::attach_context` 接缝交出。
    context: Option<Box<dyn PluginContext>>,
    /// 与上下文共享的授权检查点；上下文交出后编排层仍可经此撤销 / 查询授权状态。
    #[allow(dead_code)]
    authorizer: Option<SharedAuthorizer>,
    /// 独占工作线程：挂载装配完成后持有适配器，钩子经 worker 派发（ADR-0008 方案 B）。
    worker: Option<PluginWorker>,
    /// 挂载（工厂构造 / 实例化）起点；激活时据此核算加载→激活全链路耗时（E4.3 观测）。
    loaded_at: Option<std::time::Instant>,
    /// 该插件已注册的周期任务标识；停用 / 卸载时据此批量取消。
    task_ids: Vec<TaskId>,
    /// 最近一次激活是否成功（主栏运行指示器的数据来源，I2.3）。
    ///
    /// 适配器已移入 worker 线程，激活态无法从适配器查询，故由编排层在激活 / 停用时记账。
    activated: bool,
    /// 与上下文共享的图标状态槽（徽标 / 进度）：插件在工作线程里写入，UI 线程读出来刷新主栏。
    ui: SharedUiState,
    /// 与上下文共享的通知投递槽：插件入队，UI 线程取出来弹托盘气泡（U3b）。
    notifications: SharedNotificationSink,
}

impl RegistryEntry {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    /// 读一份图标状态快照（锁中毒时取默认值：徽标 / 进度只是装饰，不值得让编排层失败）。
    fn ui_snapshot(&self) -> PluginUiState {
        *self
            .ui
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// 记录单次适配器钩子的执行耗时到结构化日志（E3.1 观测）。
///
/// 成功 / 失败均记 `debug` 并带 `duration_ms`；失败的上层告警仍由 app 编排层遍历
/// [`HookFailure`] 输出，这里不重复告警文案。耗时仅作观测字段，不进纯决策结构。
fn record_hook_timing(
    plugin_id: &str,
    hook: PluginHook,
    start: std::time::Instant,
    result: &deskmat_core::Result<()>,
) {
    let elapsed = start.elapsed();
    let duration_ms = elapsed.as_millis() as u64;
    // 墙钟预算对照（C3.2）：仅作观测标记；强制打断由燃料耗尽 / epoch 中断在运行时边界收敛。
    let timed_out = elapsed >= HOOK_TIMEOUT;
    match result {
        Ok(()) => tracing::debug!(
            plugin_id = plugin_id,
            hook = hook.as_str(),
            duration_ms,
            timed_out,
            "插件钩子执行完成"
        ),
        Err(err) => tracing::debug!(
            plugin_id = plugin_id,
            hook = hook.as_str(),
            category = HookFailureCategory::from_error(err).as_str(),
            duration_ms,
            timed_out,
            error = %err,
            "插件钩子执行失败"
        ),
    }
}

/// 记录从挂载（工厂构造 / 实例化）到激活完成的全链路耗时（E4.3 观测）。
///
/// 与单次钩子执行耗时区分：本值覆盖加载链路，仅作观测字段，不进纯决策结构。
/// 条目尚无挂载起点（手工装配或未走工厂构造）时跳过。
fn record_load_to_activate(
    plugin_id: &str,
    loaded_at: Option<std::time::Instant>,
    result: &deskmat_core::Result<()>,
) {
    let Some(loaded_at) = loaded_at else {
        return;
    };
    let duration_ms = loaded_at.elapsed().as_millis() as u64;
    match result {
        Ok(()) => tracing::debug!(
            plugin_id = plugin_id,
            hook = "load-to-activate",
            duration_ms,
            "插件加载到激活完成"
        ),
        Err(err) => tracing::debug!(
            plugin_id = plugin_id,
            hook = "load-to-activate",
            duration_ms,
            error = %err,
            "插件加载到激活失败"
        ),
    }
}

/// 已投递、等待回传的单条钩子命令（B2.2 批量并发派发）。
struct PendingHook {
    plugin_id: String,
    hook: PluginHook,
    receiver: Receiver<deskmat_core::Result<()>>,
    started: std::time::Instant,
    loaded_at: Option<std::time::Instant>,
}

/// 批量等待已投出命令的回传通道，逐条归集失败。
///
/// 命令已在投递阶段全量发往各独占 worker 线程并行执行；此处仅按收集顺序回收结果，
/// 失败归集、计时观测口径与逐条串行派发保持一致。
fn await_pending(pending: Vec<PendingHook>) -> Vec<HookFailure> {
    let mut failures = Vec::new();
    for item in pending {
        let result = PluginWorker::wait(item.receiver);
        record_hook_timing(&item.plugin_id, item.hook, item.started, &result);
        if let Some(loaded_at) = item.loaded_at {
            record_load_to_activate(&item.plugin_id, Some(loaded_at), &result);
        }
        if let Err(err) = result {
            failures.push(HookFailure::from_error(item.plugin_id, item.hook, &err));
        }
    }
    failures
}

/// 投递阶段失败的归集：记录观测并把错误记入失败清单（与等待阶段口径一致）。
fn record_dispatch_failure(
    failures: &mut Vec<HookFailure>,
    plugin_id: String,
    hook: PluginHook,
    started: std::time::Instant,
    err: deskmat_core::Error,
) {
    let result: deskmat_core::Result<()> = Err(err);
    record_hook_timing(&plugin_id, hook, started, &result);
    if let Err(err) = &result {
        failures.push(HookFailure::from_error(plugin_id, hook, err));
    }
}

/// 插件注册表：持有已登记条目与加载失败记录。
pub struct PluginRegistry {
    entries: Vec<RegistryEntry>,
    failures: Vec<LoadFailure>,
    /// 授权状态持久化句柄；`None` 时为纯内存模式（测试 / 未装配落盘）。
    permissions: Option<Arc<PermissionStore>>,
}

// 授权编排端口（授予 / 撤销 / 状态查询 / 已授列表）供后续设置面板（B6.4）接线；
// 本轮面板动态插件×能力列表 UI 后置，这些端口先经注册表编排单测覆盖，暂未被生产路径调用。
#[allow(dead_code)]
impl PluginRegistry {
    /// 由扫描报告构建注册表：成功条目各建命名空间存储与 owned 上下文转发器，失败条目原样保留。
    ///
    /// 不装配授权询问器与持久化句柄，能力首次访问按拒绝兜底（deny-by-default）；生产装配经
    /// [`Self::from_report_with_prompter`] / [`Self::from_report_with_permissions`] 注入。
    pub fn from_report(report: LoadReport, data_root: &Path) -> Self {
        Self::from_report_with_permissions(report, data_root, None, None)
    }

    /// 同 [`Self::from_report`]，额外注入授权询问器（C2.2 首次询问弹窗）。
    pub fn from_report_with_prompter(
        report: LoadReport,
        data_root: &Path,
        prompter: Option<Arc<dyn PermissionPrompter>>,
    ) -> Self {
        Self::from_report_with_permissions(report, data_root, prompter, None)
    }

    /// 同 [`Self::from_report_with_prompter`]，额外注入授权状态持久化句柄（B6.5 重启读回）。
    pub fn from_report_with_permissions(
        report: LoadReport,
        data_root: &Path,
        prompter: Option<Arc<dyn PermissionPrompter>>,
        permissions: Option<Arc<PermissionStore>>,
    ) -> Self {
        let initial = permissions
            .as_ref()
            .map(|store| store.snapshot())
            .unwrap_or_default();
        let entries = report
            .loaded
            .into_iter()
            .map(|manifest| {
                let namespace = StorageNamespace::new(manifest.id.clone());
                let storage = FilePluginStorage::new(data_root, &namespace);
                // 每个插件一枚图标状态槽：上下文写、条目读（徽标 / 进度回传通路）。
                let ui: SharedUiState = Arc::new(Mutex::new(PluginUiState::default()));
                // 每个插件一条通知投递槽：上下文入队、条目取走（U3b 通知通路）。
                let notifications: SharedNotificationSink = Arc::new(NotificationSink::default());
                // 权限决策模型按清单声明能力装配；未授予前一律拒绝（C2.2 deny-by-default）。
                // 检查点与上下文共享同一 `Arc<Mutex<..>>`，上下文交出适配器后编排层仍可撤销。
                let mut authorizer_inner = MemoryAuthorizer::new(manifest.capabilities.clone());
                // 回读落盘的非缺省授权状态；清单已移除的旧能力灌入授予时被声明校验拒绝，拒绝不校验。
                if let Some(caps) = initial.get(&manifest.id) {
                    for (capability, state) in caps {
                        match state {
                            PermissionState::Granted => {
                                let _ = authorizer_inner.grant(capability);
                            }
                            PermissionState::Denied => authorizer_inner.deny(capability),
                            PermissionState::Unknown => {}
                        }
                    }
                }
                let authorizer: SharedAuthorizer = Arc::new(Mutex::new(
                    Box::new(authorizer_inner) as Box<dyn PermissionAuthorizer>
                ));
                // 上下文转发器持有同一命名空间的私有存储实例；与上面的诊断存储共享磁盘目录，
                // 各自不持有内存缓存，读写直接落盘。
                let context = Box::new(
                    HostPluginContext::new(
                        manifest.id.clone(),
                        manifest.display_name.clone(),
                        Box::new(FilePluginStorage::new(data_root, &namespace)),
                        Some(authorizer.clone()),
                        prompter.clone(),
                        permissions.clone(),
                    )
                    .with_ui(ui.clone())
                    .with_notifications(notifications.clone()),
                );
                RegistryEntry {
                    manifest,
                    storage,
                    context: Some(context),
                    authorizer: Some(authorizer),
                    worker: None,
                    loaded_at: None,
                    task_ids: Vec::new(),
                    activated: false,
                    ui,
                    notifications,
                }
            })
            .collect();
        Self {
            entries,
            failures: report.failed,
            permissions,
        }
    }

    /// 已登记插件 id 列表（按扫描顺序）。
    pub fn loaded_ids(&self) -> Vec<&str> {
        self.entries.iter().map(|entry| entry.id()).collect()
    }

    /// 已登记清单（按扫描顺序），供诊断快照等汇总使用。
    pub fn loaded_manifests(&self) -> Vec<&Manifest> {
        self.entries.iter().map(|entry| &entry.manifest).collect()
    }

    /// 生成主栏图标列项（按扫描顺序 = 注册表插件顺序，I2.1 / I2.3）。
    ///
    /// 清单的 `icon` 是相对插件根的路径，这里解析为绝对路径交给平台层加载；
    /// 空字段或 `.ico` / `.png` 之外的格式由平台层降级为占位块，注册表不做格式判断。
    pub fn bar_items(&self, plugins_root: &Path) -> Vec<deskmat_core::bar::BarItem> {
        self.entries
            .iter()
            .map(|entry| {
                let icon = if entry.manifest.icon.trim().is_empty() {
                    None
                } else {
                    Some(
                        crate::plugin_dirs::dir_for(plugins_root, entry.id())
                            .join(&entry.manifest.icon)
                            .to_string_lossy()
                            .into_owned(),
                    )
                };
                deskmat_core::bar::BarItem::new(
                    entry.manifest.id.clone(),
                    entry.manifest.display_name.clone(),
                    icon,
                )
                .with_running(entry.activated)
                .with_badge(entry.ui_snapshot().badge)
                .with_progress(entry.ui_snapshot().progress)
            })
            .collect()
    }

    /// 某插件的图标状态快照（徽标 / 进度）；未登记 id 返回 `None`。
    pub(crate) fn ui_state(&self, id: &str) -> Option<PluginUiState> {
        self.entries
            .iter()
            .find(|entry| entry.id() == id)
            .map(|entry| entry.ui_snapshot())
    }

    /// 全部插件图标状态的修订号之和：任何插件写入徽标 / 进度都会改变它。
    ///
    /// 编排层每轮消息循环比一次这个数，不同才重建主栏项——避免无变化时重载图标。
    pub(crate) fn ui_revision(&self) -> u64 {
        self.entries.iter().fold(0u64, |acc, entry| {
            acc.wrapping_add(entry.ui_snapshot().revision)
        })
    }

    /// 取走全部插件待弹的通知，按「注册表顺序」返回并带插件 id（U3b）。
    ///
    /// 每个插件每轮最多返回 **一条**：同一插件的多条积压会先经
    /// [`deskmat_core::notify::coalesce`] 合并（标题 `"{插件名}：N 条新通知"`，正文取最新一条）。
    /// 托盘气泡在同一图标上只会保留最后一条可见，逐条弹等于互相覆盖，合并才能让用户看到
    /// 「有多少条、是谁发的」。剩下的（合并后的那一条）弹完即清空，不会跨轮重复。
    pub(crate) fn take_notifications(&self) -> Vec<(String, deskmat_core::notify::Notification)> {
        let mut drained = Vec::new();
        for entry in &self.entries {
            let queued = entry.notifications.take();
            if queued.is_empty() {
                continue;
            }
            if let Some(notification) =
                deskmat_core::notify::coalesce(&entry.manifest.display_name, &queued)
            {
                drained.push((entry.id().to_owned(), notification));
            }
        }
        drained
    }

    /// 通知被拒 / 丢弃的累计计数（`未授予被拒`、`队列满丢弃`），供测试与诊断核对。
    pub(crate) fn notification_stats(&self) -> (u64, u64) {
        self.entries.iter().fold((0u64, 0u64), |acc, entry| {
            (
                acc.0 + entry.notifications.rejected(),
                acc.1 + entry.notifications.dropped(),
            )
        })
    }

    /// 该插件是否处于已激活态（主栏运行指示器口径，I2.3）。
    pub fn is_activated(&self, id: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.id() == id && entry.activated)
    }

    /// 已激活插件数量（诊断快照 / 单测用）。
    pub fn activated_count(&self) -> usize {
        self.entries.iter().filter(|entry| entry.activated).count()
    }

    /// 加载失败记录（来源 / id / 原因）。
    pub fn failures(&self) -> &[LoadFailure] {
        &self.failures
    }

    /// 按 id 判断是否已登记插件。
    pub fn has_plugin(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.id() == id)
    }

    fn authorizer_for(&self, id: &str) -> Option<&SharedAuthorizer> {
        self.entries
            .iter()
            .find(|entry| entry.id() == id)
            .and_then(|entry| entry.authorizer.as_ref())
    }

    /// 授予指定插件的能力（C2.1 编排入口）；未登记或检查点未装配返回错误。
    pub fn grant_capability(&mut self, id: &str, capability: &str) -> deskmat_core::Result<()> {
        let Some(authorizer) = self.authorizer_for(id) else {
            return Err(deskmat_core::error::Error::InvalidArgument(format!(
                "未登记的插件 id: {id}"
            )));
        };
        let mut guard = authorizer
            .lock()
            .map_err(|_| deskmat_core::error::Error::InvalidState("权限检查点锁定中毒".into()))?;
        guard.grant(capability)?;
        if let Some(store) = self.permissions.as_ref() {
            store.record(id, capability, PermissionState::Granted);
            store.persist();
        }
        Ok(())
    }

    /// 撤销指定插件的能力（C2.4 立即回到 `Unknown`，下次访问重新判定）。
    pub fn revoke_capability(&mut self, id: &str, capability: &str) {
        if let Some(authorizer) = self.authorizer_for(id) {
            if let Ok(mut guard) = authorizer.lock() {
                guard.revoke(capability);
            }
        }
        if let Some(store) = self.permissions.as_ref() {
            store.record(id, capability, PermissionState::Unknown);
            store.persist();
        }
    }

    /// 查询能力当前授权状态（供后续设置面板汇总；不触发询问）。
    pub fn capability_state(&self, id: &str, capability: &str) -> PermissionState {
        self.authorizer_for(id)
            .and_then(|authorizer| authorizer.lock().ok())
            .map(|guard| guard.state(capability))
            .unwrap_or(PermissionState::Unknown)
    }

    /// 列出指定插件当前已授予的能力（供后续设置面板逐项撤销）。
    pub fn granted_capabilities(&self, id: &str) -> Vec<String> {
        let Some(entry) = self.entries.iter().find(|entry| entry.id() == id) else {
            return Vec::new();
        };
        let Some(authorizer) = entry.authorizer.as_ref() else {
            return Vec::new();
        };
        let Ok(guard) = authorizer.lock() else {
            return Vec::new();
        };
        entry
            .manifest
            .capabilities
            .iter()
            .filter(|cap| guard.state(cap) == PermissionState::Granted)
            .cloned()
            .collect()
    }

    /// 按 id 取私有存储。
    #[allow(dead_code)] // 运行时注册表与 PluginContext 接入后使用
    pub fn storage_for(&self, id: &str) -> Option<&FilePluginStorage> {
        self.entries
            .iter()
            .find(|entry| entry.id() == id)
            .map(|entry| &entry.storage)
    }

    /// 向调度器注册该插件的周期任务，并把任务标识记入条目。
    ///
    /// 注册失败时不记入条目；id 不存在返回 [`deskmat_core::error::Error::InvalidArgument`]。
    pub fn register_scheduled_task(
        &mut self,
        id: &str,
        scheduler: &mut dyn Scheduler,
        interval: std::time::Duration,
        job: ScheduledJob,
    ) -> deskmat_core::Result<TaskId> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id() == id)
            .ok_or_else(|| {
                deskmat_core::error::Error::InvalidArgument(format!("未登记的插件 id: {id}"))
            })?;
        let task_id = scheduler.register(interval, job)?;
        entry.task_ids.push(task_id);
        Ok(task_id)
    }

    /// 取出（并清空）全部已注册周期任务标识，供停用 / 卸载时批量取消。
    pub fn take_scheduled_tasks(&mut self) -> Vec<TaskId> {
        self.entries
            .iter_mut()
            .flat_map(|entry| std::mem::take(&mut entry.task_ids))
            .collect()
    }

    /// 取出（并清空）**指定插件**的周期任务标识，供单目标停用时取消（I2.3）。
    ///
    /// 单目标停用必须连带停掉周期任务，否则停用后调度线程仍会投递 tick；停用再启用时
    /// 由调用方按清单 `poll_interval` 重新注册。未登记 id 返回空列表。
    pub fn take_scheduled_tasks_of(&mut self, id: &str) -> Vec<TaskId> {
        self.entries
            .iter_mut()
            .filter(|entry| entry.id() == id)
            .flat_map(|entry| std::mem::take(&mut entry.task_ids))
            .collect()
    }

    /// 该插件是否已有登记的周期任务（重新激活时用于避免重复注册）。
    pub fn has_scheduled_tasks(&self, id: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.id() == id && !entry.task_ids.is_empty())
    }

    /// 为指定插件挂载适配器；id 不存在或已有适配器时返回错误。
    ///
    /// 挂载时把条目持有的 owned 上下文转发器经 [`Plugin::attach_context`] 接缝装入适配器。
    #[allow(dead_code)] // 资产加载接线后启用
    pub fn attach_adapter(
        &mut self,
        id: &str,
        mut adapter: Box<dyn Plugin>,
    ) -> deskmat_core::Result<()> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id() == id)
            .ok_or_else(|| {
                deskmat_core::error::Error::InvalidArgument(format!("未登记的插件 id: {id}"))
            })?;
        if entry.worker.is_some() {
            return Err(deskmat_core::error::Error::InvalidState(format!(
                "插件 {id} 适配器已挂载"
            )));
        }
        let start = std::time::Instant::now();
        if let Some(context) = entry.context.take() {
            adapter.attach_context(context);
        }
        entry.worker = Some(PluginWorker::spawn(adapter)?);
        entry.loaded_at = Some(start);
        Ok(())
    }

    /// 由模块字节经工厂构造适配器并挂载到指定条目。
    ///
    /// 与 `attach_adapter` 共用同一挂载接缝：未知 id / 重复挂载拒绝；工厂构造失败时不挂载、
    /// 错误原样返回。上下文转发器仍经 [`Plugin::attach_context`] 接缝交付。
    pub fn attach_adapter_from_bytes(
        &mut self,
        id: &str,
        factory: &dyn PluginAdapterFactory,
        bytes: &[u8],
    ) -> deskmat_core::Result<()> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id() == id)
            .ok_or_else(|| {
                deskmat_core::error::Error::InvalidArgument(format!("未登记的插件 id: {id}"))
            })?;
        if entry.worker.is_some() {
            return Err(deskmat_core::error::Error::InvalidState(format!(
                "插件 {id} 适配器已挂载"
            )));
        }
        let start = std::time::Instant::now();
        let mut adapter = factory.build(&entry.manifest, bytes)?;
        if let Some(context) = entry.context.take() {
            adapter.attach_context(context);
        }
        entry.worker = Some(PluginWorker::spawn(adapter)?);
        entry.loaded_at = Some(start);
        Ok(())
    }

    /// 追加一条加载 / 实例化失败记录；单条失败不中断批次（C6.1 / C6.2）。
    pub fn record_failure(&mut self, failure: LoadFailure) {
        self.failures.push(failure);
    }

    /// 由字节经工厂挂载适配器；工厂构造失败时归集为加载失败记录并返回 `false`，不中断其余条目。
    ///
    /// 与 `attach_adapter_from_bytes` 同一接缝；失败条目保持未挂载，错误明细进入 `Self::failures`。
    pub fn attach_from_bytes_or_record(
        &mut self,
        id: &str,
        source: &str,
        factory: &dyn PluginAdapterFactory,
        bytes: &[u8],
    ) -> bool {
        match self.attach_adapter_from_bytes(id, factory, bytes) {
            Ok(()) => true,
            Err(err) => {
                self.failures.push(LoadFailure::new(
                    source,
                    Some(id.to_string()),
                    vec![err.to_string()],
                ));
                false
            }
        }
    }

    /// 逐个激活已挂载适配器；任一钩子失败记入 [`HookFailure`]，不中断其余条目。
    ///
    /// 尚未挂载适配器的条目跳过。上下文装配（权限 / UI 委托）在挂载时经
    /// [`Plugin::attach_context`] 装入适配器；worker 模型下激活钩子由独占线程内的占位
    /// 上下文执行，外部传入的 `ctx` 仅保留接口兼容。
    pub fn activate(&mut self, _ctx: &mut dyn PluginContext) -> Vec<HookFailure> {
        let mut pending: Vec<PendingHook> = Vec::new();
        let mut failures = Vec::new();
        // 已下发激活请求的条目；等待钩子结果后再按成败更新运行态（I2.3 指示器数据源）。
        let mut dispatched: Vec<String> = Vec::new();
        for entry in &mut self.entries {
            let Some(worker) = entry.worker.as_ref() else {
                continue;
            };
            let started = std::time::Instant::now();
            match worker.dispatch_activate() {
                Ok(receiver) => {
                    dispatched.push(entry.id().to_string());
                    pending.push(PendingHook {
                        plugin_id: entry.id().to_string(),
                        hook: PluginHook::Activate,
                        receiver,
                        started,
                        loaded_at: entry.loaded_at,
                    });
                }
                Err(err) => record_dispatch_failure(
                    &mut failures,
                    entry.id().to_string(),
                    PluginHook::Activate,
                    started,
                    err,
                ),
            }
        }
        failures.extend(await_pending(pending));
        for id in dispatched {
            let failed = failures
                .iter()
                .any(|failure| failure.plugin_id == id && failure.hook == PluginHook::Activate);
            if failed {
                continue;
            }
            if let Some(entry) = self.entries.iter_mut().find(|entry| entry.id() == id) {
                entry.activated = true;
            }
        }
        failures
    }

    /// 按 id 激活单个已挂载适配器（对齐 `PluginActivated` 事件的单目标语义）。
    ///
    /// 返回 [`Some`] 仅当适配器存在且 `activate` 报错；未登记 id、未挂载适配器或激活成功
    /// 均返回 [`None`]。上下文在挂载时经 `attach_context` 交给适配器，这里不再传。
    pub fn activate_one(&mut self, id: &str) -> Option<HookFailure> {
        let entry = self.entries.iter_mut().find(|entry| entry.id() == id)?;
        let worker = entry.worker.as_ref()?;
        let start = std::time::Instant::now();
        let result = worker.activate();
        record_hook_timing(entry.id(), PluginHook::Activate, start, &result);
        record_load_to_activate(entry.id(), entry.loaded_at, &result);
        match result {
            Ok(()) => {
                entry.activated = true;
                None
            }
            Err(err) => Some(HookFailure::from_error(
                entry.id().to_string(),
                PluginHook::Activate,
                &err,
            )),
        }
    }

    /// 按 id 停用单个已挂载适配器；未登记或未挂载返回 [`None`]。
    ///
    /// 停用钩子报错时仍把条目置为未运行态（运行指示器随之熄灭），错误经 [`HookFailure`] 返回。
    pub fn deactivate_one(&mut self, id: &str) -> Option<HookFailure> {
        let entry = self.entries.iter_mut().find(|entry| entry.id() == id)?;
        let worker = entry.worker.as_ref()?;
        let started = std::time::Instant::now();
        let failure = match worker.dispatch_deactivate() {
            Ok(receiver) => {
                let result = PluginWorker::wait(receiver);
                record_hook_timing(entry.id(), PluginHook::Deactivate, started, &result);
                result.err().map(|err| {
                    HookFailure::from_error(entry.id().to_string(), PluginHook::Deactivate, &err)
                })
            }
            Err(err) => {
                let mut failures = Vec::new();
                record_dispatch_failure(
                    &mut failures,
                    entry.id().to_string(),
                    PluginHook::Deactivate,
                    started,
                    err,
                );
                failures.into_iter().next()
            }
        };
        entry.activated = false;
        failure
    }

    /// 该插件的适配器是否已挂载（主栏点击是否值得尝试激活的判断依据）。
    pub fn is_mounted(&self, id: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.id() == id && entry.worker.is_some())
    }

    /// 逐个停用已挂载适配器；任一钩子失败记入 [`HookFailure`]，不中断其余条目。
    ///
    /// 尚未挂载适配器的条目跳过。停用顺序与激活顺序相反（后进先出），贴近生命周期编排。
    pub fn deactivate(&mut self) -> Vec<HookFailure> {
        let mut pending: Vec<PendingHook> = Vec::new();
        let mut failures = Vec::new();
        for entry in self.entries.iter_mut().rev() {
            let Some(worker) = entry.worker.as_ref() else {
                continue;
            };
            let started = std::time::Instant::now();
            match worker.dispatch_deactivate() {
                Ok(receiver) => pending.push(PendingHook {
                    plugin_id: entry.id().to_string(),
                    hook: PluginHook::Deactivate,
                    receiver,
                    started,
                    loaded_at: None,
                }),
                Err(err) => record_dispatch_failure(
                    &mut failures,
                    entry.id().to_string(),
                    PluginHook::Deactivate,
                    started,
                    err,
                ),
            }
        }
        failures.extend(await_pending(pending));
        // 停用请求已下发：无论钩子是否报错，适配器都不再处于运行态（主栏指示器随之熄灭）。
        for entry in self.entries.iter_mut() {
            entry.activated = false;
        }
        failures
    }

    /// 逐个通知已挂载适配器进入挂起；任一钩子失败记入 [`HookFailure`]，不中断其余条目。
    ///
    /// 尚未挂载适配器的条目跳过。触发源为 App 电源广播（挂起）经生命周期状态机转换。
    pub fn dispatch_suspend(&mut self) -> Vec<HookFailure> {
        self.dispatch_lifecycle_hook(PluginHook::OnSuspend, |worker| worker.dispatch_on_suspend())
    }

    /// 逐个通知已挂载适配器从挂起恢复；任一钩子失败记入 [`HookFailure`]，不中断其余条目。
    ///
    /// 尚未挂载适配器的条目跳过。触发源为 App 电源广播（恢复）经生命周期状态机转换。
    pub fn dispatch_resume(&mut self) -> Vec<HookFailure> {
        self.dispatch_lifecycle_hook(PluginHook::OnResume, |worker| worker.dispatch_on_resume())
    }

    /// 把配置变更逐个派发给已挂载适配器；任一钩子失败记入 [`HookFailure`]，不中断其余条目。
    ///
    /// 尚未挂载适配器的条目跳过。触发源为配置变更订阅队列排空。
    pub fn dispatch_config_changed(&mut self, change: &ConfigChange) -> Vec<HookFailure> {
        self.dispatch_lifecycle_hook(PluginHook::OnConfigChanged, |worker| {
            worker.dispatch_on_config_changed(change.clone())
        })
    }

    /// 逐个通知已挂载适配器主题已切换；任一钩子失败记入 [`HookFailure`]，不中断其余条目。
    ///
    /// 尚未挂载适配器的条目跳过。由 `ThemeChanged` 事件经 `dispatch_event` 联动触发。
    pub fn dispatch_theme_changed(&mut self) -> Vec<HookFailure> {
        self.dispatch_lifecycle_hook(PluginHook::OnThemeChanged, |worker| {
            worker.dispatch_on_theme_changed()
        })
    }

    /// 次要生命周期钩子的统一批量派发：先全量投出命令收集回传通道，再并行等待归集失败。
    fn dispatch_lifecycle_hook(
        &mut self,
        hook: PluginHook,
        mut call: impl FnMut(&PluginWorker) -> deskmat_core::Result<Receiver<deskmat_core::Result<()>>>,
    ) -> Vec<HookFailure> {
        let mut pending: Vec<PendingHook> = Vec::new();
        let mut failures = Vec::new();
        for entry in &mut self.entries {
            let plugin_id = entry.id().to_string();
            let Some(worker) = entry.worker.as_ref() else {
                continue;
            };
            let started = std::time::Instant::now();
            match call(worker) {
                Ok(receiver) => pending.push(PendingHook {
                    plugin_id,
                    hook,
                    receiver,
                    started,
                    loaded_at: None,
                }),
                Err(err) => record_dispatch_failure(&mut failures, plugin_id, hook, started, err),
            }
        }
        failures.extend(await_pending(pending));
        failures
    }

    /// 把类型化事件派发给已挂载适配器（A3.1 事件目录）。
    ///
    /// 定向事件（`PluginActivated` / `PluginPreviewRequested`）只投给负载指定的插件；其余
    /// 事件广播给全部已挂载适配器。单条适配器失败记入 [`HookFailure`]，不中断其余条目；
    /// 未登记 id、未挂载适配器的条目跳过且不记失败（与 `activate_one` 语义一致）。
    /// `ThemeChanged` 在广播事件后还会触发次要生命周期钩子 [`Plugin::on_theme_changed`]，
    /// 对应失败以 [`PluginHook::OnThemeChanged`] 记入同一批 [`HookFailure`]。
    pub fn dispatch_event(&mut self, event: &AppEvent) -> Vec<HookFailure> {
        let mut failures = Vec::new();
        match event {
            AppEvent::PluginActivated(target) => {
                self.dispatch_one(&target.plugin_id, event, &mut failures);
            }
            AppEvent::PluginPreviewRequested(target) => {
                self.dispatch_one(&target.plugin_id, event, &mut failures);
            }
            AppEvent::PluginTicked(target) => {
                self.dispatch_one_tick(&target.plugin_id, &mut failures);
            }
            AppEvent::ThemeChanged => {
                failures.extend(self.broadcast_event(event));
                failures.extend(self.dispatch_theme_changed());
            }
            _ => {
                failures.extend(self.broadcast_event(event));
            }
        }
        failures
    }

    /// 广播类型化事件：先全量投出命令收集回传通道，再并行等待归集失败。
    fn broadcast_event(&mut self, event: &AppEvent) -> Vec<HookFailure> {
        let mut pending: Vec<PendingHook> = Vec::new();
        let mut failures = Vec::new();
        for entry in &mut self.entries {
            let Some(worker) = entry.worker.as_ref() else {
                continue;
            };
            let started = std::time::Instant::now();
            match worker.dispatch_on_event(event.clone()) {
                Ok(receiver) => pending.push(PendingHook {
                    plugin_id: entry.id().to_string(),
                    hook: PluginHook::OnEvent,
                    receiver,
                    started,
                    loaded_at: None,
                }),
                Err(err) => record_dispatch_failure(
                    &mut failures,
                    entry.id().to_string(),
                    PluginHook::OnEvent,
                    started,
                    err,
                ),
            }
        }
        failures.extend(await_pending(pending));
        failures
    }

    /// 定向派发：只投给指定 id 的已挂载适配器。
    fn dispatch_one(&mut self, id: &str, event: &AppEvent, failures: &mut Vec<HookFailure>) {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id() == id) else {
            return;
        };
        Self::dispatch_entry(entry, event, failures);
    }

    /// 定向触发指定插件的周期钩子；适配器缺失或未登记 id 跳过且不记失败。
    /// 定向 `on_tick` 派发；未登记、未挂载或**未处于运行态**的条目跳过。
    ///
    /// 运行态判定是单目标停用语义的一部分：停用后（含停用瞬间已投递在途的 tick）不再
    /// 把 tick 交给已停用实例，避免停用后界面仍在跑业务逻辑。
    fn dispatch_one_tick(&mut self, id: &str, failures: &mut Vec<HookFailure>) {
        let Some(entry) = self.entries.iter_mut().find(|entry| entry.id() == id) else {
            return;
        };
        if !entry.activated {
            return;
        }
        let Some(worker) = entry.worker.as_ref() else {
            return;
        };
        let start = std::time::Instant::now();
        let result = worker.on_tick();
        record_hook_timing(entry.id(), PluginHook::OnTick, start, &result);
        if let Err(err) = result {
            failures.push(HookFailure::from_error(
                entry.id().to_string(),
                PluginHook::OnTick,
                &err,
            ));
        }
    }

    /// 单条目事件派发；适配器缺失时跳过，报错时归集失败记录。
    fn dispatch_entry(
        entry: &mut RegistryEntry,
        event: &AppEvent,
        failures: &mut Vec<HookFailure>,
    ) {
        let Some(worker) = entry.worker.as_ref() else {
            return;
        };
        let start = std::time::Instant::now();
        let result = worker.on_app_event(event.clone());
        record_hook_timing(entry.id(), PluginHook::OnEvent, start, &result);
        if let Err(err) = result {
            failures.push(HookFailure::from_error(
                entry.id().to_string(),
                PluginHook::OnEvent,
                &err,
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::bus::{AppEvent, CustomEvent, PluginActivated, PluginPreviewRequested};
    use deskmat_core::config::ConfigChange;
    use deskmat_core::error::Error;
    use deskmat_core::plugin::{
        LoadFailure, LoadOutcome, Manifest, Plugin, PluginContext, PluginHook, PluginStorage,
    };
    use deskmat_core::testing::{FakePlugin, FakePluginContext, FakeScheduler};
    use std::any::Any;
    use std::fs;
    use std::sync::Mutex;
    use std::time::Duration;
    use std::time::SystemTime;

    /// 固定激活即报错的测试适配器，用于覆盖 `activate_one` 的失败路径。
    struct FailingPlugin {
        manifest: Manifest,
    }

    impl Plugin for FailingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟激活失败".into()))
        }

        fn deactivate(&mut self) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    /// 固定停用即报错的测试适配器，用于覆盖批量停用的失败归集路径。
    struct DeactivateFailingPlugin {
        manifest: Manifest,
    }

    impl Plugin for DeactivateFailingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn deactivate(&mut self) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟停用失败".into()))
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    /// 记录挂载时收到的 owned 上下文，用于验证 `attach_context` 接缝把上下文交给适配器。
    struct ContextCapturingPlugin {
        manifest: Manifest,
        attached: Mutex<Option<Box<dyn PluginContext>>>,
    }

    impl Plugin for ContextCapturingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn deactivate(&mut self) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn attach_context(&mut self, context: Box<dyn PluginContext>) {
            if let Ok(mut guard) = self.attached.lock() {
                *guard = Some(context);
            }
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    /// 收到事件即报错的测试适配器，用于覆盖 `dispatch_event` 的失败归集路径。
    struct EventFailingPlugin {
        manifest: Manifest,
    }

    impl Plugin for EventFailingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn deactivate(&mut self) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn on_app_event(&mut self, _event: &AppEvent) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟事件失败".into()))
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    /// 四类次要生命周期钩子均报错的测试适配器，用于覆盖 HookFailure 归集。
    struct SecondaryHookFailingPlugin {
        manifest: Manifest,
    }

    impl Plugin for SecondaryHookFailingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn deactivate(&mut self) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn on_suspend(&mut self) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟挂起失败".into()))
        }

        fn on_resume(&mut self) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟恢复失败".into()))
        }

        fn on_config_changed(&mut self, _change: &ConfigChange) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟配置变更失败".into()))
        }

        fn on_theme_changed(&mut self) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟主题切换失败".into()))
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    /// 经 worker 独占线程内的探查闭包读取指定 id 的 `FakePlugin` 录制状态，回传 owned 快照结果。
    ///
    /// 适配器移入 worker 后外部不可达；下转型与状态收集在 worker 线程内完成，闭包与结果要求 `Send`。
    fn inspect_fake<F, T>(registry: &mut PluginRegistry, id: &str, f: F) -> Option<T>
    where
        F: FnOnce(&mut FakePlugin) -> T + Send + 'static,
        T: Send + 'static,
    {
        let entry = registry.entries.iter_mut().find(|entry| entry.id() == id)?;
        let worker = entry.worker.as_ref()?;
        worker
            .inspect(|adapter| {
                let fp = adapter.as_any().downcast_mut::<FakePlugin>()?;
                Some(f(fp))
            })
            .ok()
            .flatten()
    }

    /// 在 worker 线程内持锁调用闭包操作指定 id 适配器捕获到的 owned 上下文转发器，供双插件
    /// 存储隔离断言使用；适配器未捕获上下文时返回 `None`。
    fn with_captured_context<F, T>(registry: &mut PluginRegistry, id: &str, f: F) -> Option<T>
    where
        F: FnOnce(&mut dyn PluginContext) -> T + Send + 'static,
        T: Send + 'static,
    {
        let entry = registry.entries.iter_mut().find(|entry| entry.id() == id)?;
        let worker = entry.worker.as_ref()?;
        worker
            .inspect(|adapter| {
                let captured = adapter.as_any().downcast_mut::<ContextCapturingPlugin>()?;
                let mut guard = captured.attached.lock().ok()?;
                let ctx = guard.as_mut()?;
                Some(f(ctx.as_mut()))
            })
            .ok()
            .flatten()
    }

    fn test_dir(tag: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("deskmat-registry-{tag}-{stamp}"))
    }

    /// 录制工厂：记录收到的清单 id 与模块字节，返回录制适配器；可注入构造失败。
    struct RecordingFactory {
        calls: Mutex<Vec<(String, Vec<u8>)>>,
        fail: bool,
    }

    impl RecordingFactory {
        fn new() -> Self {
            Self {
                calls: Mutex::new(Vec::new()),
                fail: false,
            }
        }

        fn failing(mut self) -> Self {
            self.fail = true;
            self
        }
    }

    impl PluginAdapterFactory for RecordingFactory {
        fn build(
            &self,
            manifest: &Manifest,
            bytes: &[u8],
        ) -> deskmat_core::Result<Box<dyn Plugin>> {
            if self.fail {
                return Err(Error::InvalidArgument("模拟工厂构造失败".into()));
            }
            if let Ok(mut calls) = self.calls.lock() {
                calls.push((manifest.id.clone(), bytes.to_vec()));
            }
            Ok(Box::new(FakePlugin::new(manifest.clone())))
        }
    }

    fn manifest(id: &str) -> Manifest {
        Manifest::new(id, "名称", "1.0.0", "icon.png")
    }

    #[test]
    fn builds_entries_and_keeps_failures() {
        let root = test_dir("build");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        report.push(LoadOutcome::Failed(LoadFailure::new(
            "notes",
            None,
            vec!["缺少 id".to_string()],
        )));

        let registry = PluginRegistry::from_report(report, &root);

        assert_eq!(registry.loaded_ids(), vec!["clock", "weather"]);
        assert!(registry.has_plugin("clock"));
        assert!(registry.has_plugin("weather"));
        assert!(!registry.has_plugin("notes"));
        assert_eq!(registry.failures().len(), 1);
        assert!(registry.storage_for("clock").is_some());
        assert!(registry.storage_for("missing").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn storage_is_namespaced_per_plugin() {
        let root = test_dir("namespace");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let registry = PluginRegistry::from_report(report, &root);

        let clock = registry.storage_for("clock");
        let weather = registry.storage_for("weather");
        assert!(clock.is_some());
        assert!(weather.is_some());
        let clock_dir = clock.map(|store| store.dir().to_path_buf());
        let weather_dir = weather.map(|store| store.dir().to_path_buf());
        assert_ne!(clock_dir, weather_dir);
        assert!(clock_dir.as_ref().is_some_and(|dir| dir.ends_with("clock")));
        assert!(weather_dir
            .as_ref()
            .is_some_and(|dir| dir.ends_with("weather")));

        let _ = fs::remove_dir_all(&root);
    }

    /// 双插件经注册表装配链路的私有存储隔离（D5.1）：两个清单各自落盘命名空间目录，
    /// 上下文转发器随适配器挂载；经各自私有存储写同名键、不同值后，上下文级与磁盘目录
    /// 级互不可见。
    #[test]
    fn dual_plugins_storage_isolated_through_registry() {
        let root = test_dir("dual-storage");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);

        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(ContextCapturingPlugin {
                    manifest: manifest("clock"),
                    attached: Mutex::new(None),
                })
            )
            .is_ok());
        assert!(registry
            .attach_adapter(
                "weather",
                Box::new(ContextCapturingPlugin {
                    manifest: manifest("weather"),
                    attached: Mutex::new(None),
                })
            )
            .is_ok());

        let Some(_) = with_captured_context(&mut registry, "clock", |ctx| {
            ctx.storage().set("city", "Beijing");
            assert_eq!(ctx.storage().get("city").as_deref(), Some("Beijing"));
        }) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let Some(_) = with_captured_context(&mut registry, "weather", |ctx| {
            ctx.storage().set("city", "Shanghai");
            assert_eq!(ctx.storage().get("city").as_deref(), Some("Shanghai"));
        }) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        // 诊断存储（同一命名空间目录）读回各自值。
        let Some(clock_store) = registry.storage_for("clock") else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let Some(weather_store) = registry.storage_for("weather") else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(clock_store.get("city").as_deref(), Some("Beijing"));
        assert_eq!(weather_store.get("city").as_deref(), Some("Shanghai"));

        // 文件系统级：各自目录落位，跨目录不出现对方内容。
        let clock_file = clock_store.dir().join("city");
        let weather_file = weather_store.dir().join("city");
        assert!(clock_file.exists(), "clock 数据应落在 clock 专属目录");
        assert!(weather_file.exists(), "weather 数据应落在 weather 专属目录");
        assert_eq!(
            fs::read_to_string(&clock_file).ok().as_deref(),
            Some("Beijing")
        );
        assert_eq!(
            fs::read_to_string(&weather_file).ok().as_deref(),
            Some("Shanghai")
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn attach_adapter_rejects_unknown_or_duplicate() {
        let root = test_dir("attach");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        let mut registry = PluginRegistry::from_report(report, &root);

        let unknown =
            registry.attach_adapter("weather", Box::new(FakePlugin::new(manifest("weather"))));
        assert!(unknown.is_err(), "未登记 id 必须拒绝挂载");

        let first = registry.attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))));
        assert!(first.is_ok());
        let duplicate =
            registry.attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))));
        assert!(duplicate.is_err(), "重复挂载必须拒绝");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bar_items_carry_badge_and_progress_written_through_owned_context() {
        let root = test_dir("ui-state");
        let plugins_root = test_dir("ui-state-plugins");
        let privileged =
            manifest("clock").with_capabilities(vec!["badge".to_owned(), "progress".to_owned()]);
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(privileged.clone()));
        let mut registry = PluginRegistry::from_report(report, &root);
        let adapter = Box::new(ContextCapturingPlugin {
            manifest: privileged,
            attached: Mutex::new(None),
        });
        if registry.attach_adapter("clock", adapter).is_err() {
            let _ = fs::remove_dir_all(&root);
            let _ = fs::remove_dir_all(&plugins_root);
            return;
        }

        // 未授予：写入被拒绝，主栏项不带徽标 / 进度，修订号不动。
        let Some(unwritten) = with_captured_context(&mut registry, "clock", |context| {
            context.set_badge(Some(7));
            context.set_progress(Some(0.5));
            true
        }) else {
            let _ = fs::remove_dir_all(&root);
            let _ = fs::remove_dir_all(&plugins_root);
            return;
        };
        assert!(unwritten, "捕获上下文应可用");
        let items = registry.bar_items(&plugins_root);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].badge, None, "未授予能力不得落徽标");
        assert_eq!(items[0].progress, None, "未授予能力不得落进度");
        assert_eq!(registry.ui_revision(), 0);

        // 授予后：上下文写入进共享槽，主栏项读得到，修订号推进到 2。
        if registry.grant_capability("clock", "badge").is_err()
            || registry.grant_capability("clock", "progress").is_err()
        {
            let _ = fs::remove_dir_all(&root);
            let _ = fs::remove_dir_all(&plugins_root);
            return;
        }
        let Some(written) = with_captured_context(&mut registry, "clock", |context| {
            context.set_badge(Some(7));
            context.set_progress(Some(0.5));
            true
        }) else {
            let _ = fs::remove_dir_all(&root);
            let _ = fs::remove_dir_all(&plugins_root);
            return;
        };
        assert!(written, "捕获上下文应可用");
        let items = registry.bar_items(&plugins_root);
        assert_eq!(items[0].badge, Some(7));
        assert_eq!(
            items[0].progress,
            Some(deskmat_core::badge::Progress::permille(500))
        );
        assert_eq!(registry.ui_revision(), 2, "两次写入各推进一次修订号");
        assert_eq!(
            registry.ui_state("clock").map(|state| state.badge),
            Some(Some(7))
        );

        // 清空：徽标归 None，修订号再推进（编排层据此重绘一次空白角标）。
        let cleared = with_captured_context(&mut registry, "clock", |context| {
            context.set_badge(None);
            true
        });
        assert!(cleared.is_some(), "捕获上下文应可用");
        assert_eq!(registry.bar_items(&plugins_root)[0].badge, None);
        assert_eq!(registry.ui_revision(), 3);

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&plugins_root);
    }

    #[test]
    fn attach_adapter_installs_owned_context_into_adapter() {
        let root = test_dir("context");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        let mut registry = PluginRegistry::from_report(report, &root);

        let adapter = Box::new(ContextCapturingPlugin {
            manifest: manifest("clock"),
            attached: Mutex::new(None),
        });
        let attach = registry.attach_adapter("clock", adapter);
        assert!(attach.is_ok());

        // 经 owned 上下文的私有存储写入，应落到该插件命名空间目录；诊断存储实例可读回。
        // 闭包在 worker 线程内持锁执行，回传未授予能力是否被拒绝。
        let Some(denied) = with_captured_context(&mut registry, "clock", |context| {
            context.storage().set("k", "v");
            !context.request_capability("clipboard")
        }) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(denied, "清单未声明能力：未授予前按 deny-by-default 拒绝");

        let Some(store) = registry.storage_for("clock") else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(store.get("k"), Some("v".to_string()));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dispatch_event_broadcasts_and_targets_by_plugin() {
        let root = test_dir("dispatch");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);

        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter("weather", Box::new(FakePlugin::new(manifest("weather"))))
            .is_ok());

        // 广播事件：两个适配器都收到。
        assert!(registry.dispatch_event(&AppEvent::ThemeChanged).is_empty());

        // 定向事件：激活 / 预览请求各走单目标分支；未登记 id 跳过且不记失败。
        assert!(registry
            .dispatch_event(&AppEvent::PluginActivated(PluginActivated::new("clock")))
            .is_empty());
        assert!(registry
            .dispatch_event(&AppEvent::PluginPreviewRequested(
                PluginPreviewRequested::new("weather")
            ))
            .is_empty());
        assert!(registry
            .dispatch_event(&AppEvent::PluginActivated(PluginActivated::new("missing")))
            .is_empty());

        let Some(clock_events) =
            inspect_fake(&mut registry, "clock", |clock| clock.events().to_vec())
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let Some(weather_events) = inspect_fake(&mut registry, "weather", |weather| {
            weather.events().to_vec()
        }) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        assert_eq!(clock_events.len(), 2);
        assert!(matches!(clock_events[0], AppEvent::ThemeChanged));
        assert!(matches!(clock_events[1], AppEvent::PluginActivated(_)));
        assert_eq!(weather_events.len(), 2);
        assert!(matches!(weather_events[0], AppEvent::ThemeChanged));
        assert!(matches!(
            weather_events[1],
            AppEvent::PluginPreviewRequested(_)
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bar_items_follow_scan_order_and_report_running_state() {
        let root = test_dir("bar");
        let plugins_root = test_dir("bar-plugins");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);
        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter("weather", Box::new(FakePlugin::new(manifest("weather"))))
            .is_ok());

        // 未激活：顺序同扫描顺序，图标解析为插件根下的绝对路径，均不显示运行指示。
        let items = registry.bar_items(&plugins_root);
        assert_eq!(
            items
                .iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            vec!["clock", "weather"]
        );
        assert_eq!(items[0].label, "名称");
        assert!(items.iter().all(|item| !item.running));
        let expected = plugins_root
            .join("clock")
            .join("icon.png")
            .to_string_lossy()
            .into_owned();
        assert_eq!(items[0].icon.as_deref(), Some(expected.as_str()));

        // 激活后运行指示器点亮；停用后熄灭。
        let mut ctx = FakePluginContext::new();
        let _ = registry.activate(&mut ctx);
        assert!(registry
            .bar_items(&plugins_root)
            .iter()
            .all(|item| item.running));
        assert_eq!(registry.activated_count(), 2);
        let _ = registry.deactivate();
        assert!(registry
            .bar_items(&plugins_root)
            .iter()
            .all(|item| !item.running));
        assert_eq!(registry.activated_count(), 0);

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&plugins_root);
    }

    #[test]
    fn dispatch_plugin_ticked_targets_on_tick_hook() {
        let root = test_dir("tick");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);

        if registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_err()
        {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        if registry
            .attach_adapter("weather", Box::new(FakePlugin::new(manifest("weather"))))
            .is_err()
        {
            let _ = fs::remove_dir_all(&root);
            return;
        }

        // tick 只在运行态派发：先激活，再验证定向投递。
        let mut ctx = FakePluginContext::new();
        let _ = registry.activate(&mut ctx);

        // 定向 tick：只触发目标插件的 on_tick；未登记 id 跳过且不记失败。
        assert!(registry
            .dispatch_event(&AppEvent::PluginTicked(PluginActivated::new("clock")))
            .is_empty());
        assert!(registry
            .dispatch_event(&AppEvent::PluginTicked(PluginActivated::new("missing")))
            .is_empty());

        let Some(clock_ticks) = inspect_fake(&mut registry, "clock", |clock| clock.ticks()) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(clock_ticks, 1, "定向 tick 只应触发 clock");
        let Some(weather_ticks) = inspect_fake(&mut registry, "weather", |weather| weather.ticks())
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(weather_ticks, 0, "weather 不应收到 tick");

        // 单目标停用后：clock 不再接收 tick，weather 保持运行。
        let _ = registry.deactivate_one("clock");
        assert!(registry
            .dispatch_event(&AppEvent::PluginTicked(PluginActivated::new("clock")))
            .is_empty());
        let Some(clock_ticks) = inspect_fake(&mut registry, "clock", |clock| clock.ticks()) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(clock_ticks, 1, "停用后 tick 必须被丢弃");
        let Some(weather_ticks) = inspect_fake(&mut registry, "weather", |weather| weather.ticks())
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(weather_ticks, 0);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scheduled_tasks_scope_to_single_plugin_and_rebuild_after_reactivation() {
        let root = test_dir("sched-one");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);
        let mut scheduler = FakeScheduler::new();
        let job: Box<dyn Fn() + Send + 'static> = Box::new(|| {});
        let interval = Duration::from_millis(500);

        let Ok(clock_task) =
            registry.register_scheduled_task("clock", &mut scheduler, interval, job)
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(registry.has_scheduled_tasks("clock"));
        assert!(!registry.has_scheduled_tasks("weather"));

        // 单目标取出只清目标插件，其余条目不受影响。
        let taken = registry.take_scheduled_tasks_of("clock");
        assert_eq!(taken, vec![clock_task]);
        assert!(!registry.has_scheduled_tasks("clock"));
        assert!(registry.take_scheduled_tasks_of("weather").is_empty());
        // 幂等：再次取出为空。
        assert!(registry.take_scheduled_tasks_of("clock").is_empty());

        for task_id in taken {
            assert!(scheduler.cancel(task_id).is_ok());
        }
        assert_eq!(scheduler.cancelled_ids(), &[clock_task]);

        // 重新激活：再次注册得到新任务标识，调度器里重新有一条在跑。
        let job: Box<dyn Fn() + Send + 'static> = Box::new(|| {});
        let Ok(again) = registry.register_scheduled_task("clock", &mut scheduler, interval, job)
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_ne!(again, clock_task, "重新注册应分配新的任务标识");
        assert_eq!(scheduler.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn scheduled_tasks_are_registered_then_cancelled_via_registry() {
        let root = test_dir("sched");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        let mut registry = PluginRegistry::from_report(report, &root);
        let mut scheduler = FakeScheduler::new();

        let interval = Duration::from_millis(500);
        let job: Box<dyn Fn() + Send + 'static> = Box::new(|| {});
        let Ok(task_id) = registry.register_scheduled_task("clock", &mut scheduler, interval, job)
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(scheduler.len(), 1);

        // 取出并清空条目归集的任务编号；再次取出应为空（幂等）。
        let taken = registry.take_scheduled_tasks();
        assert_eq!(taken, vec![task_id]);
        assert!(registry.take_scheduled_tasks().is_empty());

        for task_id in taken {
            if scheduler.cancel(task_id).is_err() {
                let _ = fs::remove_dir_all(&root);
                return;
            }
        }
        assert_eq!(scheduler.len(), 0);
        assert_eq!(scheduler.cancelled_ids(), &[task_id]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn dispatch_event_collects_failure_without_aborting_others() {
        let root = test_dir("dispatch-fail");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);
        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter(
                "weather",
                Box::new(EventFailingPlugin {
                    manifest: manifest("weather")
                })
            )
            .is_ok());

        let failures =
            registry.dispatch_event(&AppEvent::Custom(CustomEvent::new("tick", "payload")));
        assert_eq!(failures.len(), 1);
        let failure = &failures[0];
        assert_eq!(failure.plugin_id, "weather");
        assert_eq!(failure.hook, PluginHook::OnEvent);
        assert!(failure.error.contains("模拟事件失败"));

        // 报错适配器不影响其余条目：clock 仍收到事件。
        let Some(clock_events) =
            inspect_fake(&mut registry, "clock", |clock| clock.events().to_vec())
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(clock_events.len(), 1);
        assert!(matches!(clock_events[0], AppEvent::Custom(_)));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn activate_one_covers_success_unknown_unattached_and_failure() {
        let root = test_dir("activate-one");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);

        let attach_clock =
            registry.attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))));
        assert!(attach_clock.is_ok());

        // 已挂载且激活成功：无失败记录。
        assert!(registry.activate_one("clock").is_none());
        // 未登记 id：无失败记录。
        assert!(registry.activate_one("missing").is_none());
        // 已登记但未挂载适配器：无失败记录。
        assert!(registry.activate_one("weather").is_none());

        let attach_weather = registry.attach_adapter(
            "weather",
            Box::new(FailingPlugin {
                manifest: manifest("weather"),
            }),
        );
        assert!(attach_weather.is_ok());

        let failure = registry.activate_one("weather");
        assert!(failure.is_some());
        if let Some(failure) = failure {
            assert_eq!(failure.plugin_id, "weather");
            assert!(failure.error.contains("模拟激活失败"));
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deactivate_one_clears_only_target_running_state() {
        let root = test_dir("deactivate-one");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);
        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter("weather", Box::new(FakePlugin::new(manifest("weather"))))
            .is_ok());
        let mut ctx = FakePluginContext::new();
        assert!(registry.activate(&mut ctx).is_empty());
        assert!(registry.is_activated("clock") && registry.is_activated("weather"));
        assert!(registry.is_mounted("clock"));
        assert!(!registry.is_mounted("missing"));

        // 单目标停用：只熄灭 clock，weather 保持运行态。
        assert!(registry.deactivate_one("clock").is_none());
        assert!(!registry.is_activated("clock"));
        assert!(registry.is_activated("weather"));
        // 未登记 / 未挂载：无失败记录且不改动任何状态。
        assert!(registry.deactivate_one("missing").is_none());
        assert!(registry.deactivate_one("unmounted").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn batch_activate_isolates_failing_from_healthy_peers() {
        let root = test_dir("batch-activate");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("alpha")));
        report.push(LoadOutcome::Loaded(manifest("beta")));
        report.push(LoadOutcome::Loaded(manifest("gamma")));
        let mut registry = PluginRegistry::from_report(report, &root);
        assert!(registry
            .attach_adapter("alpha", Box::new(FakePlugin::new(manifest("alpha"))))
            .is_ok());
        assert!(registry
            .attach_adapter(
                "beta",
                Box::new(FailingPlugin {
                    manifest: manifest("beta")
                })
            )
            .is_ok());
        assert!(registry
            .attach_adapter("gamma", Box::new(FakePlugin::new(manifest("gamma"))))
            .is_ok());

        let mut ctx = FakePluginContext::new();
        let failures = registry.activate(&mut ctx);
        assert_eq!(failures.len(), 1, "仅激活报错的 beta 应被归集");
        assert_eq!(failures[0].plugin_id, "beta");
        assert_eq!(failures[0].hook, PluginHook::Activate);
        assert!(failures[0].error.contains("模拟激活失败"));

        // 报错适配器不污染健康条目：alpha / gamma 均进入激活态。
        let Some(alpha_active) =
            inspect_fake(&mut registry, "alpha", |plugin| plugin.is_activated())
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let Some(gamma_active) =
            inspect_fake(&mut registry, "gamma", |plugin| plugin.is_activated())
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(alpha_active, "alpha 为健康适配器，应激活成功");
        assert!(gamma_active, "gamma 为健康适配器，应激活成功");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn attach_from_bytes_forwards_manifest_and_bytes_to_factory() {
        let root = test_dir("factory-ok");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        let mut registry = PluginRegistry::from_report(report, &root);
        let factory = RecordingFactory::new();

        let attach = registry.attach_adapter_from_bytes("clock", &factory, b"wasm-bytes");
        assert!(attach.is_ok(), "工厂构造成功应允许挂载");

        let Ok(calls) = factory.calls.lock() else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "clock");
        assert_eq!(calls[0].1, b"wasm-bytes");
        drop(calls);

        let mounted = registry
            .entries
            .iter()
            .find(|e| e.id() == "clock")
            .and_then(|e| e.worker.as_ref());
        assert!(mounted.is_some(), "挂载后条目应持有适配器");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn attach_from_bytes_rejects_unknown_duplicate_and_factory_failure() {
        let root = test_dir("factory-reject");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        let mut registry = PluginRegistry::from_report(report, &root);

        // 未登记 id：拒绝且不调用工厂。
        let unknown = registry.attach_adapter_from_bytes("weather", &RecordingFactory::new(), b"x");
        assert!(unknown.is_err());

        // 工厂构造失败：错误原样返回，条目仍未挂载。
        let failing =
            registry.attach_adapter_from_bytes("clock", &RecordingFactory::new().failing(), b"x");
        assert!(failing.is_err());
        let still_unmounted = registry
            .entries
            .iter()
            .find(|e| e.id() == "clock")
            .and_then(|e| e.worker.as_ref());
        assert!(still_unmounted.is_none());

        // 首次成功挂载后，重复挂载拒绝。
        let factory = RecordingFactory::new();
        assert!(registry
            .attach_adapter_from_bytes("clock", &factory, b"x")
            .is_ok());
        let duplicate = registry.attach_adapter_from_bytes("clock", &factory, b"x");
        assert!(duplicate.is_err(), "重复挂载必须拒绝");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn attach_or_record_collects_failure_and_keeps_entry_unmounted() {
        let root = test_dir("factory-record");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        let mut registry = PluginRegistry::from_report(report, &root);

        let attached = registry.attach_from_bytes_or_record(
            "clock",
            "clock",
            &RecordingFactory::new().failing(),
            b"x",
        );
        assert!(!attached, "工厂构造失败应返回未挂载");
        assert_eq!(registry.failures().len(), 1);
        let failure = &registry.failures()[0];
        assert_eq!(failure.plugin_id, Some("clock".to_string()));
        assert!(failure
            .issues
            .iter()
            .any(|i| i.contains("模拟工厂构造失败")));

        let unmounted = registry
            .entries
            .iter()
            .find(|e| e.id() == "clock")
            .and_then(|e| e.worker.as_ref());
        assert!(unmounted.is_none(), "失败条目必须保持未挂载");

        // 手动追加一条失败记录（资产读取失败归集路径）。
        registry.record_failure(LoadFailure::new("notes", None, vec!["缺失模块".into()]));
        assert_eq!(registry.failures().len(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn deactivate_batch_collects_failure_without_aborting_others() {
        let root = test_dir("deactivate");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);

        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter(
                "weather",
                Box::new(DeactivateFailingPlugin {
                    manifest: manifest("weather")
                })
            )
            .is_ok());

        let failures = registry.deactivate();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].plugin_id, "weather");
        assert_eq!(failures[0].hook, PluginHook::Deactivate);
        assert!(failures[0].error.contains("模拟停用失败"));

        // 停用失败不中断其余条目：clock 仍被停用一次。
        let Some(clock_deactivations) =
            inspect_fake(&mut registry, "clock", |clock| clock.deactivations())
        else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(clock_deactivations, 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn secondary_hooks_batch_dispatch_to_mounted_adapters() {
        let root = test_dir("secondary-ok");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        report.push(LoadOutcome::Loaded(manifest("notes")));
        let mut registry = PluginRegistry::from_report(report, &root);

        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter("weather", Box::new(FakePlugin::new(manifest("weather"))))
            .is_ok());

        let change = ConfigChange::new(
            "theme_mode",
            Some("light".to_string()),
            Some("dark".to_string()),
        );
        assert!(registry.dispatch_suspend().is_empty());
        assert!(registry.dispatch_resume().is_empty());
        assert!(registry.dispatch_config_changed(&change).is_empty());
        assert!(registry.dispatch_theme_changed().is_empty());

        for id in ["clock", "weather"] {
            let Some(snapshot) = inspect_fake(&mut registry, id, |p| {
                (
                    p.suspends(),
                    p.resumes(),
                    p.config_changes().to_vec(),
                    p.theme_changes(),
                )
            }) else {
                let _ = fs::remove_dir_all(&root);
                return;
            };
            let (suspends, resumes, config_changes, theme_changes) = snapshot;
            assert_eq!(suspends, 1, "{id} 应收到一次挂起钩子");
            assert_eq!(resumes, 1, "{id} 应收到一次恢复钩子");
            assert_eq!(config_changes.len(), 1, "{id} 应收到一次配置变更");
            assert_eq!(config_changes.first(), Some(&change));
            assert_eq!(theme_changes, 1, "{id} 应收到一次主题切换钩子");
        }

        let notes = registry
            .entries
            .iter()
            .find(|entry| entry.id() == "notes")
            .and_then(|entry| entry.worker.as_ref());
        assert!(notes.is_none(), "未挂载条目应被批量派发跳过");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn secondary_hooks_collect_failures_without_aborting_others() {
        let root = test_dir("secondary-fail");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);
        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter(
                "weather",
                Box::new(SecondaryHookFailingPlugin {
                    manifest: manifest("weather"),
                })
            )
            .is_ok());

        let cases = [
            (
                registry.dispatch_suspend(),
                PluginHook::OnSuspend,
                "模拟挂起失败",
            ),
            (
                registry.dispatch_resume(),
                PluginHook::OnResume,
                "模拟恢复失败",
            ),
            (
                registry.dispatch_config_changed(&ConfigChange::new("k", None, Some("v".into()))),
                PluginHook::OnConfigChanged,
                "模拟配置变更失败",
            ),
            (
                registry.dispatch_theme_changed(),
                PluginHook::OnThemeChanged,
                "模拟主题切换失败",
            ),
        ];
        for (failures, expected_hook, expected_error) in cases {
            assert_eq!(failures.len(), 1, "每次批量派发应只归集失败条目");
            let failure = &failures[0];
            assert_eq!(failure.plugin_id, "weather");
            assert_eq!(failure.hook, expected_hook);
            assert!(failure.error.contains(expected_error));
        }

        // 报错适配器不中断其余条目：clock 四类钩子均收到一次。
        let Some(snapshot) = inspect_fake(&mut registry, "clock", |p| {
            (
                p.suspends(),
                p.resumes(),
                p.config_changes().to_vec(),
                p.theme_changes(),
            )
        }) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let (suspends, resumes, config_changes, theme_changes) = snapshot;
        assert_eq!(suspends, 1);
        assert_eq!(resumes, 1);
        assert_eq!(config_changes.len(), 1);
        assert_eq!(theme_changes, 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn theme_changed_event_also_dispatches_theme_hook_and_collects_failure() {
        let root = test_dir("theme-event");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);
        assert!(registry
            .attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))))
            .is_ok());
        assert!(registry
            .attach_adapter(
                "weather",
                Box::new(SecondaryHookFailingPlugin {
                    manifest: manifest("weather"),
                })
            )
            .is_ok());

        let failures = registry.dispatch_event(&AppEvent::ThemeChanged);
        assert_eq!(failures.len(), 1, "主题钩子失败应归集到事件派发结果");
        let failure = &failures[0];
        assert_eq!(failure.plugin_id, "weather");
        assert_eq!(failure.hook, PluginHook::OnThemeChanged);
        assert!(failure.error.contains("模拟主题切换失败"));

        // 失败适配器不影响其余条目：clock 同时收到事件与主题钩子。
        let Some(snapshot) = inspect_fake(&mut registry, "clock", |p| {
            (p.events().to_vec(), p.theme_changes())
        }) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let (events, theme_changes) = snapshot;
        assert_eq!(events, vec![AppEvent::ThemeChanged]);
        assert_eq!(theme_changes, 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn grant_revoke_and_list_capabilities_via_registry_port() {
        let root = test_dir("perm-port");
        let mut report = LoadReport::new();
        let with_capabilities = Manifest::new("clock", "时钟", "1.0.0", "icon.png")
            .with_capabilities(vec!["notify".to_string(), "badge".to_string()]);
        report.push(LoadOutcome::Loaded(with_capabilities));
        let mut registry = PluginRegistry::from_report(report, &root);

        assert_eq!(
            registry.capability_state("clock", "notify"),
            PermissionState::Unknown
        );
        assert!(registry.granted_capabilities("clock").is_empty());

        assert!(registry.grant_capability("clock", "notify").is_ok());
        assert_eq!(
            registry.capability_state("clock", "notify"),
            PermissionState::Granted
        );
        assert_eq!(
            registry.granted_capabilities("clock"),
            vec!["notify".to_string()]
        );

        // 未声明能力授予被拒。
        assert!(registry
            .grant_capability("clock", "clipboard.read")
            .is_err());

        registry.revoke_capability("clock", "notify");
        assert_eq!(
            registry.capability_state("clock", "notify"),
            PermissionState::Unknown
        );
        assert!(registry.granted_capabilities("clock").is_empty());

        // 未登记 id 兜底为错误 / 空列表。
        assert!(registry.grant_capability("missing", "notify").is_err());
        assert!(registry.granted_capabilities("missing").is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    fn report_with_clock() -> LoadReport {
        let mut report = LoadReport::new();
        let with_caps = Manifest::new("clock", "时钟", "1.0.0", "icon.png")
            .with_capabilities(vec!["notify".to_string(), "badge".to_string()]);
        report.push(LoadOutcome::Loaded(with_caps));
        report
    }

    #[test]
    fn persisted_grants_survive_registry_rebuild() {
        let root = test_dir("perm-persist");
        let perm_path = root.join("permissions.json");

        // 首次装配并授予 notify，授权状态落盘。
        let store = Arc::new(PermissionStore::open(perm_path.clone()));
        let mut registry = PluginRegistry::from_report_with_permissions(
            report_with_clock(),
            &root,
            None,
            Some(store),
        );
        assert!(registry.grant_capability("clock", "notify").is_ok());
        assert_eq!(
            registry.capability_state("clock", "notify"),
            PermissionState::Granted
        );

        // 模拟重启：全新句柄从落盘文件读回，新注册表装配后授权保持 Granted。
        let reopened = Arc::new(PermissionStore::open(perm_path.clone()));
        let mut registry2 = PluginRegistry::from_report_with_permissions(
            report_with_clock(),
            &root,
            None,
            Some(reopened),
        );
        assert_eq!(
            registry2.capability_state("clock", "notify"),
            PermissionState::Granted
        );
        assert_eq!(
            registry2.granted_capabilities("clock"),
            vec!["notify".to_string()]
        );

        // 撤销后再次重建：回到 Unknown，快照条目被清除。
        registry2.revoke_capability("clock", "notify");
        let reverted = Arc::new(PermissionStore::open(perm_path.clone()));
        let registry3 = PluginRegistry::from_report_with_permissions(
            report_with_clock(),
            &root,
            None,
            Some(reverted),
        );
        assert_eq!(
            registry3.capability_state("clock", "notify"),
            PermissionState::Unknown
        );
        assert!(registry3.granted_capabilities("clock").is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn notify_is_rejected_without_capability_then_queued_after_grant() {
        let root = test_dir("notify-queue");
        let privileged = manifest("clock").with_capabilities(vec!["notify".to_owned()]);
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(privileged.clone()));
        let mut registry = PluginRegistry::from_report(report, &root);
        let adapter = Box::new(ContextCapturingPlugin {
            manifest: privileged,
            attached: Mutex::new(None),
        });
        if registry.attach_adapter("clock", adapter).is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }

        // 未授予：必须拿到明确失败（PermissionDenied），队列里不落任何东西，拒绝计数 +1。
        let denied = with_captured_context(&mut registry, "clock", |context| {
            context.notify_result("同步完成", "3 项已更新")
        });
        let Some(denied) = denied else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(
            matches!(denied, Err(Error::PermissionDenied(_))),
            "未授予 notify 能力必须回报 PermissionDenied，实际 {denied:?}"
        );
        assert!(registry.take_notifications().is_empty(), "被拒通知不得入队");
        assert_eq!(registry.notification_stats().0, 1, "被拒要计数可观测");

        // 授予后：内容清洗（控制字符 → 空格、折叠空白）后入队。
        if registry.grant_capability("clock", "notify").is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        let accepted = with_captured_context(&mut registry, "clock", |context| {
            context.notify_result("  同步\t完成 ", "3 项\r\n已更新")
        });
        let Some(accepted) = accepted else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(accepted.is_ok(), "授予后应当入队成功，实际 {accepted:?}");
        let drained = registry.take_notifications();
        assert_eq!(drained.len(), 1);
        assert_eq!(drained[0].0, "clock");
        assert_eq!(drained[0].1.title(), "同步 完成");
        assert_eq!(drained[0].1.body(), "3 项 已更新");
        assert!(registry.take_notifications().is_empty(), "取走后队列应为空");

        // 内容非法：标题清洗后为空，按 InvalidArgument 拒绝，不占队列。
        let blank = with_captured_context(&mut registry, "clock", |context| {
            context.notify_result(" \t\n ", "正文")
        });
        let Some(blank) = blank else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(
            matches!(blank, Err(Error::InvalidArgument(_))),
            "空标题必须回报 InvalidArgument，实际 {blank:?}"
        );
        assert!(registry.take_notifications().is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn notify_from_same_plugin_coalesces_into_one_popup() {
        let root = test_dir("notify-coalesce");
        let privileged = manifest("clock").with_capabilities(vec!["notify".to_owned()]);
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(privileged.clone()));
        let mut registry = PluginRegistry::from_report(report, &root);
        let adapter = Box::new(ContextCapturingPlugin {
            manifest: privileged,
            attached: Mutex::new(None),
        });
        if registry.attach_adapter("clock", adapter).is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        if registry.grant_capability("clock", "notify").is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }

        let pushed = with_captured_context(&mut registry, "clock", |context| {
            let mut accepted = 0usize;
            for title in ["第一条", "第二条", "第三条"] {
                if context.notify_result(title, "详情").is_ok() {
                    accepted += 1;
                }
            }
            accepted
        });
        let Some(accepted) = pushed else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(accepted, 3, "三条都应入队成功");

        // 同一插件的积压合并成一条：标题带插件名与条数，正文取最新一条。
        let drained = registry.take_notifications();
        assert_eq!(drained.len(), 1, "同插件多条积压只弹一次");
        assert_eq!(drained[0].0, "clock");
        assert_eq!(drained[0].1.title(), "名称：3 条新通知");
        assert_eq!(drained[0].1.body(), "第三条 · 详情");
        assert!(registry.take_notifications().is_empty(), "合并后不留残条");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn notify_queue_drops_oldest_when_full() {
        let root = test_dir("notify-overflow");
        let privileged = manifest("clock").with_capabilities(vec!["notify".to_owned()]);
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(privileged.clone()));
        let mut registry = PluginRegistry::from_report(report, &root);
        let adapter = Box::new(ContextCapturingPlugin {
            manifest: privileged,
            attached: Mutex::new(None),
        });
        if registry.attach_adapter("clock", adapter).is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }
        if registry.grant_capability("clock", "notify").is_err() {
            let _ = fs::remove_dir_all(&root);
            return;
        }

        let push = with_captured_context(&mut registry, "clock", |context| {
            let total = deskmat_core::notify::NOTIFY_PENDING_MAX + 2;
            for index in 0..total {
                let _ = context.notify_result(&format!("通知 {index}"), "正文");
            }
            total
        });
        let Some(total) = push else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        // 队列只留 8 条（最旧两条被丢），且这 8 条在派发时合并成一条。
        let drained = registry.take_notifications();
        assert_eq!(drained.len(), 1, "同一插件的积压合并成一条气泡");
        assert_eq!(
            drained[0].1.title(),
            format!(
                "名称：{} 条新通知",
                deskmat_core::notify::NOTIFY_PENDING_MAX
            )
        );
        // 正文取最新一条（索引 total-1），丢失的两条是最旧的。
        assert_eq!(drained[0].1.body(), format!("通知 {} · 正文", total - 1));
        assert_eq!(registry.notification_stats().1, 2, "丢弃要计数可观测");

        let _ = fs::remove_dir_all(&root);
    }
}
