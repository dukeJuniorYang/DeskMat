//! 各 trait 的内存实现。
//!
//! 命名统一为 `Fake*`，与真实实现（`Win32*`）对应。
//! 替身只实现契约要求的行为，**不做额外校验**——额外校验会让契约测试失去意义。

use crate::appbar::AppBarHost;
use crate::background::{
    BackgroundCloseReport, BackgroundId, BackgroundJob, BackgroundOutcome, BackgroundRecord,
    BackgroundRegistry, BackgroundState, CancellationToken,
};
use crate::bus::{AppEvent, EventPublisher, EventSubscriber};
use crate::config::{ConfigChange, ConfigChangeSubscriber, ConfigMigration, ConfigStore};
use crate::dispatch::{AppBarId, SurfaceId, UiDispatcher, UiHost, UiJob};
use crate::error::{Error, Result};
use crate::permission::{PermissionPrompter, PromptDecision};
use crate::plugin::{Manifest, Plugin, PluginContext, PluginStorage};
use crate::scheduler::{ScheduledJob, Scheduler, TaskId};
use crate::single_instance::{
    AppIntent, ForwardResult, InstanceLock, IntentForwarder, SingleInstanceGuard,
};
use crate::surface::Surface;
use crate::theme::{Theme, ThemeSource};
use crate::types::{Edge, Rect};
use std::any::Any;
use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, MutexGuard};
use std::thread::ThreadId;
use std::time::Duration;

/// 假表面的内部状态。
#[derive(Debug, Default)]
struct SurfaceState {
    visible: bool,
    bounds: Rect,
    topmost: bool,
    /// 最近一次 `apply_theme 传入的主题；未收到调用时为 `None`。
    last_theme: Option<Theme>,
}

/// 内存实现的 [`Surface`]。
#[derive(Debug, Default)]
pub struct FakeSurface {
    state: Mutex<SurfaceState>,
}

impl FakeSurface {
    /// 创建不可见、位于原点的假表面。
    pub fn new() -> Self {
        Self::default()
    }

    /// 指定初始几何信息。
    pub fn with_bounds(self, bounds: Rect) -> Self {
        self.lock().bounds = bounds;
        self
    }

    /// 指定是否为顶层窗口。
    pub fn with_topmost(self, topmost: bool) -> Self {
        self.lock().topmost = topmost;
        self
    }

    /// 最近一次应用的主题；未收到 `apply_theme` 时为 `None`。
    pub fn last_theme(&self) -> Option<Theme> {
        self.lock().last_theme
    }

    /// 加锁；锁中毒时恢复内部数据，避免一个测试的 panic 污染后续断言。
    fn lock(&self) -> MutexGuard<'_, SurfaceState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl Surface for FakeSurface {
    fn show(&self) -> Result<()> {
        self.lock().visible = true;
        Ok(())
    }

    fn hide(&self) -> Result<()> {
        self.lock().visible = false;
        Ok(())
    }

    fn set_bounds(&self, bounds: Rect) -> Result<()> {
        self.lock().bounds = bounds;
        Ok(())
    }

    fn bounds(&self) -> Rect {
        self.lock().bounds
    }

    fn is_visible(&self) -> bool {
        self.lock().visible
    }

    fn is_topmost(&self) -> bool {
        self.lock().topmost
    }

    fn apply_theme(&self, theme: &Theme) -> Result<()> {
        self.lock().last_theme = Some(*theme);
        Ok(())
    }
}

/// 内存实现的 [`AppBarHost`]。
#[derive(Debug, Default)]
pub struct FakeAppBar {
    registered: bool,
    edge: Option<Edge>,
    thickness: i32,
    auto_hide: bool,
    bounds: Option<Rect>,
}

impl FakeAppBar {
    /// 创建未注册的假 AppBar。
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前占用的边缘。
    pub fn edge(&self) -> Option<Edge> {
        self.edge
    }

    /// 当前占位厚度。
    pub fn thickness(&self) -> i32 {
        self.thickness
    }

    /// 当前是否启用自动隐藏。
    pub fn auto_hide(&self) -> bool {
        self.auto_hide
    }

    /// 最后一次设置的占位区域。
    pub fn last_bounds(&self) -> Option<Rect> {
        self.bounds
    }
}

impl AppBarHost for FakeAppBar {
    fn register(&mut self, edge: Edge, thickness: i32) -> Result<()> {
        if thickness <= 0 {
            return Err(Error::InvalidArgument(format!(
                "thickness must be positive, got {thickness}"
            )));
        }
        if self.registered {
            // 与真实实现一致：已注册时幂等返回，不覆盖已有占位。
            return Ok(());
        }
        self.registered = true;
        self.edge = Some(edge);
        self.thickness = thickness;
        Ok(())
    }

    fn unregister(&mut self) -> Result<()> {
        // 注销只释放占位；保留最后注册的边缘与厚度，供契约测试读取校验。
        self.registered = false;
        Ok(())
    }

    fn set_bounds(&mut self, bounds: Rect) -> Result<()> {
        if !self.registered {
            return Err(Error::InvalidState("appbar 尚未注册，无法设置位置".into()));
        }
        self.bounds = Some(bounds);
        Ok(())
    }

    fn set_auto_hide(&mut self, enabled: bool) -> Result<()> {
        if !self.registered {
            return Err(Error::InvalidState("appbar 尚未注册".into()));
        }
        self.auto_hide = enabled;
        Ok(())
    }

    fn is_registered(&self) -> bool {
        self.registered
    }
}

/// 假主题来源的内部状态。
#[derive(Debug, Clone, Copy)]
struct ThemeState {
    theme: Theme,
    seen: Theme,
}

/// 内存实现的 [`ThemeSource`]。
///
/// 与真实实现不同，这里的主题可以随时 [`FakeThemeSource::set`] 改写，
/// 用来验证变更检测逻辑，而不必真的去改系统设置。
#[derive(Debug)]
pub struct FakeThemeSource {
    state: Mutex<ThemeState>,
}

impl FakeThemeSource {
    /// 用初始主题创建。
    pub fn new(theme: Theme) -> Self {
        Self {
            state: Mutex::new(ThemeState { theme, seen: theme }),
        }
    }

    /// 改写当前主题，下一次 [`ThemeSource::has_changed`] 会返回 `true`。
    pub fn set(&self, theme: Theme) {
        self.lock().theme = theme;
    }

    fn lock(&self) -> MutexGuard<'_, ThemeState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl ThemeSource for FakeThemeSource {
    fn current(&self) -> Theme {
        self.lock().theme
    }

    fn has_changed(&self) -> bool {
        let mut state = self.lock();
        let changed = state.theme != state.seen;
        state.seen = state.theme;
        changed
    }
}

/// 内存实现的 [`EventPublisher`]，把发布的事件记在列表里。
#[derive(Debug, Default)]
pub struct FakeEventPublisher {
    events: Mutex<Vec<AppEvent>>,
}

impl FakeEventPublisher {
    /// 创建空记录器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 已发布事件的快照。
    pub fn events(&self) -> Vec<AppEvent> {
        self.lock().clone()
    }

    /// 取出并清空记录，便于分阶段断言。
    pub fn take(&self) -> Vec<AppEvent> {
        let mut guard = self.lock();
        std::mem::take(&mut *guard)
    }

    /// 已发布事件数量。
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// 是否还没有发布过事件。
    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }

    fn lock(&self) -> MutexGuard<'_, Vec<AppEvent>> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl EventPublisher for FakeEventPublisher {
    fn publish(&self, event: AppEvent) {
        self.lock().push(event);
    }
}

/// 内存实现的 [`EventSubscriber`]，队列可手动塞入事件。
#[derive(Debug, Default)]
pub struct FakeEventSubscriber {
    queue: VecDeque<AppEvent>,
}

impl FakeEventSubscriber {
    /// 创建空队列。
    pub fn new() -> Self {
        Self::default()
    }

    /// 手动压入一个事件（模拟上游发布）。
    pub fn push(&mut self, event: AppEvent) {
        self.queue.push_back(event);
    }

    /// 尚未消费的事件数量。
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// 队列是否已空。
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

impl EventSubscriber for FakeEventSubscriber {
    fn try_recv(&mut self) -> Option<AppEvent> {
        self.queue.pop_front()
    }
}

/// 内存实现的 [`PluginStorage`]。
#[derive(Debug, Default)]
pub struct FakePluginStorage {
    entries: BTreeMap<String, String>,
}

impl FakePluginStorage {
    /// 创建空存储。
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前条目数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有任何条目。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 全部键，按字典序。
    pub fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }
}

impl PluginStorage for FakePluginStorage {
    fn get(&self, key: &str) -> Option<String> {
        self.entries.get(key).cloned()
    }

    fn set(&mut self, key: &str, value: &str) {
        self.entries.insert(key.to_owned(), value.to_owned());
    }

    fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }
}

/// 内存实现的 [`ConfigStore`]。
#[derive(Debug, Default)]
pub struct FakeConfigStore {
    entries: BTreeMap<String, String>,
    subscribers: Mutex<Vec<Sender<ConfigChange>>>,
}

impl FakeConfigStore {
    /// 创建空存储。
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前条目数量。
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// 是否没有任何条目。
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 全部键，按字典序。
    pub fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }
}

impl ConfigStore for FakeConfigStore {
    fn get(&self, key: &str) -> Option<String> {
        self.entries.get(key).cloned()
    }

    fn entries(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }

    fn set(&mut self, key: &str, value: String) -> Result<()> {
        let old_value = self.entries.get(key).cloned();
        self.entries.insert(key.to_owned(), value.clone());

        let change = ConfigChange::new(key, old_value, Some(value));
        let mut subscribers = self
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 订阅者已全部释放时，移除失效 sender，避免队列无限增长。
        subscribers.retain(|tx| tx.send(change.clone()).is_ok());
        Ok(())
    }

    fn subscribe(&self) -> Box<dyn ConfigChangeSubscriber> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(tx);
        Box::new(FakeConfigSubscriber { rx })
    }
}

/// 内存配置存储的变更订阅者。
#[derive(Debug)]
pub struct FakeConfigSubscriber {
    rx: Receiver<ConfigChange>,
}

impl ConfigChangeSubscriber for FakeConfigSubscriber {
    fn try_recv(&mut self) -> Option<ConfigChange> {
        self.rx.try_recv().ok()
    }
}

/// 内存实现的 [`PluginContext`]。
///
/// 记录插件对宿主的所有请求，供测试断言"插件确实调用了某个能力"。
#[derive(Debug, Default)]
pub struct FakePluginContext {
    badge: Option<u32>,
    progress: Option<f32>,
    actions: Vec<String>,
    notifications: Vec<(String, String)>,
    granted: Vec<String>,
    storage: FakePluginStorage,
}

impl FakePluginContext {
    /// 创建空白上下文，默认不授予任何能力。
    pub fn new() -> Self {
        Self::default()
    }

    /// 预先授予能力，构造后 `request_capability` 对这些名字返回 `true`。
    pub fn with_granted(mut self, capabilities: &[&str]) -> Self {
        self.granted = capabilities.iter().map(|item| (*item).to_owned()).collect();
        self
    }

    /// 当前徽标数字。
    pub fn badge(&self) -> Option<u32> {
        self.badge
    }

    /// 当前进度值。
    pub fn progress(&self) -> Option<f32> {
        self.progress
    }

    /// 当前预览按钮组。
    pub fn actions(&self) -> &[String] {
        &self.actions
    }

    /// 已发送的通知列表。
    pub fn notifications(&self) -> &[(String, String)] {
        &self.notifications
    }

    /// 插件私有存储的只读视图。
    pub fn storage(&self) -> &FakePluginStorage {
        &self.storage
    }
}

impl PluginContext for FakePluginContext {
    fn set_badge(&mut self, count: Option<u32>) {
        self.badge = count;
    }

    fn set_progress(&mut self, progress: Option<f32>) {
        self.progress = progress;
    }

    fn set_preview_actions(&mut self, actions: Vec<String>) {
        self.actions = actions;
    }

    fn notify(&mut self, title: &str, body: &str) {
        self.notifications.push((title.to_owned(), body.to_owned()));
    }

    fn request_capability(&mut self, name: &str) -> bool {
        self.granted.iter().any(|item| item == name)
    }

    fn storage(&mut self) -> &mut dyn PluginStorage {
        &mut self.storage
    }
}

/// 内存实现的 [`Plugin`]，记录生命周期调用。
#[derive(Debug)]
pub struct FakePlugin {
    manifest: Manifest,
    activated: bool,
    events: Vec<AppEvent>,
    deactivations: usize,
    suspends: usize,
    resumes: usize,
    config_changes: Vec<ConfigChange>,
    theme_changes: usize,
    ticks: usize,
}

impl FakePlugin {
    /// 用给定清单创建未激活的假插件。
    pub fn new(manifest: Manifest) -> Self {
        Self {
            manifest,
            activated: false,
            events: Vec::new(),
            deactivations: 0,
            suspends: 0,
            resumes: 0,
            config_changes: Vec::new(),
            theme_changes: 0,
            ticks: 0,
        }
    }

    /// 当前是否处于激活状态。
    pub fn is_activated(&self) -> bool {
        self.activated
    }

    /// 收到过的类型化事件（按到达顺序）。
    pub fn events(&self) -> &[AppEvent] {
        &self.events
    }

    /// 被停用的次数。
    pub fn deactivations(&self) -> usize {
        self.deactivations
    }

    /// 被挂起的次数。
    pub fn suspends(&self) -> usize {
        self.suspends
    }

    /// 从挂起恢复的次数。
    pub fn resumes(&self) -> usize {
        self.resumes
    }

    /// 收到的配置变更记录（按到达顺序）。
    pub fn config_changes(&self) -> &[ConfigChange] {
        &self.config_changes
    }

    /// 被触发主题切换钩子的次数。
    pub fn theme_changes(&self) -> usize {
        self.theme_changes
    }

    /// 被触发周期任务钩子的次数。
    pub fn ticks(&self) -> usize {
        self.ticks
    }
}

impl Plugin for FakePlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&mut self, _ctx: &mut dyn PluginContext) -> Result<()> {
        self.activated = true;
        Ok(())
    }

    fn deactivate(&mut self) -> Result<()> {
        self.activated = false;
        self.deactivations += 1;
        Ok(())
    }

    fn on_app_event(&mut self, event: &AppEvent) -> Result<()> {
        self.events.push(event.clone());
        Ok(())
    }

    fn on_suspend(&mut self) -> Result<()> {
        self.suspends += 1;
        Ok(())
    }

    fn on_resume(&mut self) -> Result<()> {
        self.resumes += 1;
        Ok(())
    }

    fn on_config_changed(&mut self, change: &ConfigChange) -> Result<()> {
        self.config_changes.push(change.clone());
        Ok(())
    }

    fn on_theme_changed(&mut self) -> Result<()> {
        self.theme_changes += 1;
        Ok(())
    }

    fn on_tick(&mut self) -> Result<()> {
        self.ticks += 1;
        Ok(())
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

/// 内存实现的 [`UiHost`]，按编号保存界面对象。
#[derive(Default)]
pub struct FakeUiHost {
    surfaces: Vec<Option<Box<dyn Surface>>>,
    appbars: Vec<Option<Box<dyn AppBarHost>>>,
}

impl FakeUiHost {
    /// 创建空登记表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一个表面，返回其编号。
    pub fn add_surface(&mut self, surface: Box<dyn Surface>) -> SurfaceId {
        self.surfaces.push(Some(surface));
        SurfaceId::new(self.surfaces.len() as u64 - 1)
    }

    /// 登记一个 AppBar，返回其编号。
    pub fn add_appbar(&mut self, appbar: Box<dyn AppBarHost>) -> AppBarId {
        self.appbars.push(Some(appbar));
        AppBarId::new(self.appbars.len() as u64 - 1)
    }

    /// 注销一个表面（编号保留，槽位置空）。
    pub fn remove_surface(&mut self, id: SurfaceId) {
        if let Some(slot) = self.surfaces.get_mut(id.0 as usize) {
            *slot = None;
        }
    }

    /// 注销一个 AppBar（编号保留，槽位置空）。
    pub fn remove_appbar(&mut self, id: AppBarId) {
        if let Some(slot) = self.appbars.get_mut(id.0 as usize) {
            *slot = None;
        }
    }
}

impl UiHost for FakeUiHost {
    fn surface_mut(&mut self, id: SurfaceId) -> Option<&mut (dyn Surface + 'static)> {
        self.surfaces
            .get_mut(id.0 as usize)
            .and_then(|slot| slot.as_deref_mut())
    }

    fn appbar_mut(&mut self, id: AppBarId) -> Option<&mut (dyn AppBarHost + 'static)> {
        self.appbars
            .get_mut(id.0 as usize)
            .and_then(|slot| slot.as_deref_mut())
    }
}

/// 内存实现的 [`UiDispatcher`]：只入队，由调用方手动 [`FakeUiDispatcher::drain`]。
///
/// 适合验证"任务入队后能被执行"，**不能**用于同步句柄调用：
/// 那种场景需要真的有一个线程在跑消息循环，见 `dispatch` 模块的单元测试。
#[derive(Default)]
pub struct FakeUiDispatcher {
    queue: Mutex<VecDeque<UiJob>>,
    ui_thread: Mutex<Option<ThreadId>>,
}

impl std::fmt::Debug for FakeUiDispatcher {
    /// 任务闭包不实现 `Debug`，因此只打印排队任务数与线程标记，不展开队列内容。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeUiDispatcher")
            .field("pending", &self.pending())
            .field(
                "claimed_ui_thread",
                &self.ui_thread.lock().unwrap_or_else(|p| p.into_inner()),
            )
            .finish_non_exhaustive()
    }
}

impl FakeUiDispatcher {
    /// 创建空队列。
    pub fn new() -> Self {
        Self::default()
    }

    /// 把当前线程标记为 UI 线程，用于验证"UI 线程不得调句柄"。
    pub fn claim_ui_thread(&self) {
        *self
            .ui_thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(std::thread::current().id());
    }

    /// 在调用线程上执行全部排队任务，返回执行数量。
    pub fn drain(&self, host: &mut dyn UiHost) -> Result<usize> {
        let mut done = 0;
        loop {
            let job = self
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .pop_front();
            match job {
                Some(job) => {
                    job(host);
                    done += 1;
                }
                None => break,
            }
        }
        Ok(done)
    }

    /// 尚在排队的任务数。
    pub fn pending(&self) -> usize {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

impl UiDispatcher for FakeUiDispatcher {
    fn post(&self, job: UiJob) -> Result<()> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push_back(job);
        Ok(())
    }

    fn is_ui_thread(&self) -> bool {
        let claimed = *self
            .ui_thread
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        claimed == Some(std::thread::current().id())
    }

    fn detach(&self) {
        // 内存替身无窗口句柄需要释放； detach 仅为满足端口语义。
    }

    fn drain(&self, host: &mut dyn UiHost) -> Result<usize> {
        Self::drain(self, host)
    }
}

/// 内存实现的 [`SingleInstanceGuard`]。
#[derive(Debug)]
pub struct FakeSingleInstanceGuard {
    lock: InstanceLock,
    acquired: Mutex<usize>,
    pending: Mutex<Vec<AppIntent>>,
}

impl FakeSingleInstanceGuard {
    /// 指定抢占结果；可用于模拟主实例或第二实例。
    pub fn new(lock: InstanceLock) -> Self {
        Self {
            lock,
            acquired: Mutex::new(0),
            pending: Mutex::new(Vec::new()),
        }
    }

    /// `acquire` 被调用的次数。
    pub fn acquire_count(&self) -> usize {
        *self
            .acquired
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 塞入一条待处理意图，模拟第二实例转发到达。
    pub fn push_intent(&self, intent: AppIntent) {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(intent);
    }
}

impl SingleInstanceGuard for FakeSingleInstanceGuard {
    fn acquire(&mut self) -> Result<InstanceLock> {
        *self
            .acquired
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) += 1;
        Ok(self.lock)
    }

    fn poll_intent(&self) -> Option<AppIntent> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (!pending.is_empty()).then(|| pending.remove(0))
    }
}

/// 内存实现的 [`IntentForwarder`]。
#[derive(Debug)]
pub struct FakeIntentForwarder {
    result: ForwardResult,
    received: Mutex<Vec<AppIntent>>,
}

impl FakeIntentForwarder {
    /// 指定转发返回结果，并记录收到的意图。
    pub fn new(result: ForwardResult) -> Self {
        Self {
            result,
            received: Mutex::new(Vec::new()),
        }
    }

    /// 收到的转发意图（按顺序）。
    pub fn received(&self) -> Vec<AppIntent> {
        self.received
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl IntentForwarder for FakeIntentForwarder {
    fn forward(&self, intent: &AppIntent) -> Result<ForwardResult> {
        self.received
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(intent.clone());
        Ok(self.result)
    }
}

/// 内存实现的 [`Scheduler`]。
///
/// 只记录注册与取消，不真正触发回调；调度时机由真实调度器负责。
pub struct FakeScheduler {
    next: u64,
    tasks: BTreeMap<TaskId, (Duration, ScheduledJob)>,
    cancelled: Vec<TaskId>,
}

impl std::fmt::Debug for FakeScheduler {
    /// 任务闭包不实现 `Debug`，只打印任务数量与已取消编号。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeScheduler")
            .field("active", &self.tasks.len())
            .field("cancelled", &self.cancelled)
            .finish_non_exhaustive()
    }
}

impl FakeScheduler {
    /// 创建空调度器。
    pub fn new() -> Self {
        Self {
            next: 0,
            tasks: BTreeMap::new(),
            cancelled: Vec::new(),
        }
    }

    /// 当前存活任务数量。
    pub fn len(&self) -> usize {
        self.tasks.len()
    }

    /// 是否没有存活任务。
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    /// 存活任务编号，按字典序。
    pub fn active_ids(&self) -> Vec<TaskId> {
        self.tasks.keys().copied().collect()
    }

    /// 已取消的任务编号，按取消顺序。
    pub fn cancelled_ids(&self) -> &[TaskId] {
        &self.cancelled
    }
}

impl Default for FakeScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl Scheduler for FakeScheduler {
    fn register(&mut self, interval: Duration, job: ScheduledJob) -> Result<TaskId> {
        let id = TaskId::new(self.next);
        self.next += 1;
        self.tasks.insert(id, (interval, job));
        Ok(id)
    }

    fn cancel(&mut self, id: TaskId) -> Result<()> {
        if self.tasks.remove(&id).is_some() {
            self.cancelled.push(id);
        }
        Ok(())
    }
}

/// 迁移变换闭包：就地改造键值表。
type MigrationTransform = Box<dyn Fn(&mut BTreeMap<String, String>) -> Result<()> + Send>;

/// 内存实现的 [`ConfigMigration`]。
///
/// 不注入变换时为恒等迁移（只衔接版本，不改键值）；也可闭包注入键值改造，
/// 用来模拟真实迁移的重命名、补默认值等行为。
pub struct FakeConfigMigration {
    from: u32,
    to: u32,
    transform: Option<MigrationTransform>,
}

impl std::fmt::Debug for FakeConfigMigration {
    /// 变换闭包不实现 `Debug`，只打印版本衔接与是否带变换，不展开闭包内容。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeConfigMigration")
            .field("from", &self.from)
            .field("to", &self.to)
            .field("has_transform", &self.transform.is_some())
            .finish_non_exhaustive()
    }
}

impl FakeConfigMigration {
    /// 构造恒等迁移：衔接给定版本，不改动键值。
    pub fn new(from: u32, to: u32) -> Self {
        Self {
            from,
            to,
            transform: None,
        }
    }

    /// 构造带变换的迁移；闭包就地改造键值表。
    pub fn with_transform(from: u32, to: u32, transform: MigrationTransform) -> Self {
        Self {
            from,
            to,
            transform: Some(transform),
        }
    }
}

impl ConfigMigration for FakeConfigMigration {
    fn source_version(&self) -> u32 {
        self.from
    }

    fn target_version(&self) -> u32 {
        self.to
    }

    fn apply(&self, entries: &mut BTreeMap<String, String>) -> Result<()> {
        match &self.transform {
            Some(transform) => transform(entries),
            None => Ok(()),
        }
    }
}

/// 后台任务替身内部条目。
#[derive(Debug)]
struct BackgroundEntry {
    name: String,
    token: CancellationToken,
    state: BackgroundState,
}

/// 内存实现的 [`BackgroundRegistry`]。
///
/// 只登记与记录取消 / 回收，不真正派生线程、不执行闭包；任务的真实生命周期由
/// 真实注册表负责。替身里回收一律视为"预算内响应取消"，不产生 Abandoned 项。
pub struct FakeBackgroundRegistry {
    next: u64,
    tasks: BTreeMap<BackgroundId, BackgroundEntry>,
    cancelled: Vec<BackgroundId>,
    last_report: Option<BackgroundCloseReport>,
}

impl std::fmt::Debug for FakeBackgroundRegistry {
    /// 任务闭包不实现 `Debug`，只打印存活数量与已取消编号。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FakeBackgroundRegistry")
            .field("active", &self.tasks.len())
            .field("cancelled", &self.cancelled)
            .finish_non_exhaustive()
    }
}

impl FakeBackgroundRegistry {
    /// 创建空注册表。
    pub fn new() -> Self {
        Self {
            next: 0,
            tasks: BTreeMap::new(),
            cancelled: Vec::new(),
            last_report: None,
        }
    }

    /// 当前尚未回收的任务数量。
    pub fn active_count(&self) -> usize {
        self.tasks.len()
    }

    /// 存活任务编号，按字典序。
    pub fn active_ids(&self) -> Vec<BackgroundId> {
        self.tasks.keys().copied().collect()
    }

    /// 已取消的任务编号，按取消顺序。
    pub fn cancelled_ids(&self) -> &[BackgroundId] {
        &self.cancelled
    }

    /// 最近一次回收汇总；尚未回收过时为 `None`。
    pub fn last_report(&self) -> Option<&BackgroundCloseReport> {
        self.last_report.as_ref()
    }
}

impl Default for FakeBackgroundRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl BackgroundRegistry for FakeBackgroundRegistry {
    fn spawn(&mut self, name: String, _job: BackgroundJob) -> Result<BackgroundId> {
        let id = BackgroundId::new(self.next);
        self.next += 1;
        self.tasks.insert(
            id,
            BackgroundEntry {
                name,
                token: CancellationToken::new(),
                state: BackgroundState::Queued,
            },
        );
        Ok(id)
    }

    fn cancel(&mut self, id: BackgroundId) -> Result<()> {
        if let Some(entry) = self.tasks.get_mut(&id) {
            entry.token.cancel();
            entry.state = BackgroundState::Cancelling;
            if !self.cancelled.contains(&id) {
                self.cancelled.push(id);
            }
        }
        Ok(())
    }

    fn cancel_all(&mut self) {
        for entry in self.tasks.values_mut() {
            entry.token.cancel();
            entry.state = BackgroundState::Cancelling;
        }
        for id in self.tasks.keys().copied() {
            if !self.cancelled.contains(&id) {
                self.cancelled.push(id);
            }
        }
    }

    fn collect(&mut self, _budget: Duration) -> BackgroundCloseReport {
        let taken = std::mem::take(&mut self.tasks);
        let records: Vec<BackgroundRecord> = taken
            .into_iter()
            .map(|(id, entry)| BackgroundRecord {
                id,
                name: entry.name,
                state: BackgroundState::Joined,
                outcome: Some(BackgroundOutcome::Cancelled),
                elapsed: Duration::ZERO,
            })
            .collect();
        let report = BackgroundCloseReport::from_records(records);
        self.last_report = Some(report.clone());
        report
    }

    fn active_count(&self) -> usize {
        self.tasks.len()
    }
}

/// 固定决策的授权询问替身；记录被询问过的 `(plugin_id, capability)`，供断言询问是否触发 / 是否重复。
pub struct FakePrompter {
    decision: PromptDecision,
    asked: Mutex<Vec<(String, String)>>,
}

impl FakePrompter {
    /// 按固定决策构造；后续每次询问都返回同一结果。
    pub fn new(decision: PromptDecision) -> Self {
        Self {
            decision,
            asked: Mutex::new(Vec::new()),
        }
    }

    /// 被询问的次数。
    pub fn asked_count(&self) -> usize {
        self.asked.lock().map(|list| list.len()).unwrap_or(0)
    }

    /// 被询问过的 `(plugin_id, capability)` 清单（按询问顺序）。
    pub fn asked(&self) -> Vec<(String, String)> {
        self.asked
            .lock()
            .map(|list| list.clone())
            .unwrap_or_default()
    }
}

impl PermissionPrompter for FakePrompter {
    fn prompt(&self, plugin_id: &str, plugin_name: &str, capability: &str) -> PromptDecision {
        if let Ok(mut list) = self.asked.lock() {
            list.push((plugin_id.to_owned(), capability.to_owned()));
        }
        // plugin_name 仅用于文案，替身不记录。
        let _ = plugin_name;
        self.decision
    }
}
