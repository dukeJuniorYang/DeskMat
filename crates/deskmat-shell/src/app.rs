//! # deskmat-shell
//!
//! 组装层（composition root）。
//!
//! ## 这个 crate 的职责边界
//!
//! - **只做拼装**：创建具体实现，注入到需要接口的地方。
//! - **不含业务逻辑**：所有能逻辑都应下沉到 `deskmat-core` 或各模块。
//! - **是唯一允许同时依赖 `deskmat-core` 与 `deskmat-platform-win32` 的地方。**
//!
//! 这样换平台实现时，只需改本文件，其余模块零改动。
//!
//! ## 线程模型
//!
//! 窗口与 AppBar 对象都装在 [`Host`] 里，**只在本线程（UI 线程）访问**。
//! 其他线程拿到的只有 `SurfaceHandle` / `AppBarHandle`，它们的调用会被投递回
//! 消息循环执行。`App` 因此不是 `Send`，无法被整体搬到别的线程。
//!
//! ## unsafe 策略
//!
//! 本 crate 不开 crate 级豁免；需要调 Win32 的地方各自标注 `#[allow(unsafe_code)]`，
//! 且必须写明安全前提。

use crate::plugin_context::NullPluginContext;
use crate::plugin_registry::PluginRegistry;
use deskmat_core::appbar::AppBarHost;
use deskmat_core::bus::{AppEvent, EventBus, EventPublisher, EventSubscriber, PluginActivated};
use deskmat_core::config::ConfigStore;
use deskmat_core::dispatch::{
    AppBarHandle, AppBarId, SurfaceHandle, SurfaceId, UiDispatcher, UiHost,
};
use deskmat_core::error::{Error, Result};
use deskmat_core::single_instance::{AppIntent, SingleInstanceGuard};
use deskmat_core::surface::Surface;
use deskmat_core::theme::ThemeSource;
use deskmat_core::types::{Edge, Rect};
use deskmat_platform_win32::{RegistryThemeSource, Win32AppBar, Win32UiDispatcher, Win32Window};
use std::sync::Arc;
use std::time::Instant;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, TranslateMessage, MSG,
};

/// appbar 厚度（物理像素，接近 Win11 任务栏的 48px）。
const BAR_THICKNESS: i32 = 48;

/// UI 线程持有的界面对象登记表。
///
/// 编号即向量下标，只增不减；注销通过把槽位置为 `None` 表达。
struct Host {
    surfaces: Vec<Option<Box<dyn Surface>>>,
    appbars: Vec<Option<Box<dyn AppBarHost>>>,
}

impl Host {
    fn new() -> Self {
        Self {
            surfaces: Vec::new(),
            appbars: Vec::new(),
        }
    }

    fn add_surface(&mut self, surface: Box<dyn Surface>) -> SurfaceId {
        self.surfaces.push(Some(surface));
        SurfaceId::new(self.surfaces.len() as u64 - 1)
    }

    fn add_appbar(&mut self, appbar: Box<dyn AppBarHost>) -> AppBarId {
        self.appbars.push(Some(appbar));
        AppBarId::new(self.appbars.len() as u64 - 1)
    }
}

impl UiHost for Host {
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

/// 应用本体。**只能在 UI 线程上构造与运行。**
pub struct App {
    /// UI 线程对象登记表。
    host: Host,
    /// 跨线程投递入口（端口类型，可替换为替身实现）。
    dispatcher: Arc<dyn UiDispatcher>,
    /// 表面编号。
    surface_id: SurfaceId,
    /// AppBar 编号。
    appbar_id: AppBarId,
    /// 主题来源（端口类型，可替换为替身实现）。
    theme_source: Box<dyn ThemeSource>,
    /// 配置存储（生产为文件实现；schema 校验包装层与消费方待接入）。
    config: Box<dyn ConfigStore>,
    /// 已加载 / 失败插件注册表，用于把转发意图目标映射到插件（B4.2）。
    registry: PluginRegistry,
    /// 事件总线。
    bus: Arc<EventBus>,
    /// 本实例的总线订阅队列；事件经此泵到注册表适配器派发。
    subscriber: Box<dyn EventSubscriber>,
    /// 已上报过的总线丢弃计数，避免就同一增量重复刷日志（F4.1）。
    last_dropped: usize,
    /// 进程入口时刻，用于冷启动耗时统计（E4.1）。
    started_at: Instant,
    /// 单实例守卫：随 App 持有，生命周期结束时释放互斥量（B4.1）。
    #[allow(dead_code)] // 仅持有到退出以释放互斥量，无读取消费方
    instance_guard: Box<dyn SingleInstanceGuard>,
}

impl App {
    /// 组装所有模块。**必须在 UI 线程上调用。**
    ///
    /// `started_at` 为进程入口时刻，用于在界面可见后计算冷启动耗时（E4.1）。
    /// `config` 为生产用配置存储，业务代码只依赖 [`ConfigStore`] 端口。
    /// `instance_guard` 为已抢占成功的单实例守卫，随本对象持有到退出（B4.1）。
    pub fn build(
        started_at: Instant,
        config: Box<dyn ConfigStore>,
        registry: PluginRegistry,
        instance_guard: Box<dyn SingleInstanceGuard>,
    ) -> Result<Self> {
        // 1. 先建表面（appbar 注册需要窗口句柄）
        let initial = Rect::new(0, 0, BAR_THICKNESS, 100);
        let window = Win32Window::create("DeskMat", initial)?;
        let hwnd = window.hwnd();

        // 2. 投递器绑定到该窗口，之后所有跨线程调用都走它
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(Win32UiDispatcher::new(hwnd));

        // 3. 对象进登记表：句柄可跨线程，对象不跨线程
        let mut host = Host::new();
        let surface_id = host.add_surface(Box::new(window));
        let appbar_id = host.add_appbar(Box::new(Win32AppBar::new(hwnd)));

        // 4. 注册占位并定位窗口。UI 线程直接操作对象，不经句柄（否则会自投递）
        let appbar = host
            .appbar_mut(appbar_id)
            .ok_or_else(|| Error::InvalidState("appbar 登记失败".into()))?;
        appbar.register(Edge::Right, BAR_THICKNESS)?;

        let surface = host
            .surface_mut(surface_id)
            .ok_or_else(|| Error::InvalidState("surface 登记失败".into()))?;
        let mut bounds = surface.bounds();
        bounds.w = BAR_THICKNESS;
        bounds.x = screen_width() - BAR_THICKNESS;
        bounds.y = 0;
        bounds.h = screen_height();
        surface.set_bounds(bounds)?;

        // 借用已结束，重新取一次 appbar
        host.appbar_mut(appbar_id)
            .ok_or_else(|| Error::InvalidState("appbar 登记失败".into()))?
            .set_bounds(bounds)?;

        // 事件总线与本实例订阅队列：发布的事件经订阅队列泵到注册表适配器。
        let bus = Arc::new(EventBus::new());
        let subscriber = bus.subscribe();

        Ok(Self {
            host,
            dispatcher,
            surface_id,
            appbar_id,
            theme_source: Box::new(RegistryThemeSource::new()),
            config,
            registry,
            bus,
            subscriber,
            last_dropped: 0,
            started_at,
            instance_guard,
        })
    }

    /// 供后台线程使用的表面句柄（UI 层与插件接入后启用）。
    #[allow(dead_code)] // 目前没有后台线程消费
    pub fn surface_handle(&self) -> SurfaceHandle {
        SurfaceHandle::new(
            self.surface_id,
            Arc::clone(&self.dispatcher) as Arc<dyn UiDispatcher>,
        )
    }

    /// 供后台线程使用的 AppBar 句柄（UI 层与插件接入后启用）。
    #[allow(dead_code)] // 目前没有后台线程消费
    pub fn appbar_handle(&self) -> AppBarHandle {
        AppBarHandle::new(
            self.appbar_id,
            Arc::clone(&self.dispatcher) as Arc<dyn UiDispatcher>,
        )
    }

    /// 运行消息循环，直到收到退出消息。
    pub fn run(&mut self) -> Result<()> {
        self.activate_plugins();

        self.host
            .surface_mut(self.surface_id)
            .ok_or_else(|| Error::InvalidState("surface 不存在".into()))?
            .show()?;

        self.publish(AppEvent::ThemeChanged);

        let cold_start_ms = self.started_at.elapsed().as_millis() as u64;
        let theme = self.theme_source.current();
        tracing::info!(
            mode = match theme.mode {
                deskmat_core::types::ThemeMode::Light => "light",
                deskmat_core::types::ThemeMode::Dark => "dark",
            },
            accent = format!("#{:06X}", theme.accent),
            duration_ms = cold_start_ms,
            "DeskMat 已启动"
        );

        // 克隆一份投递器，避免在循环里同时借用 self.host 与 self.dispatcher
        self.pump_messages()
    }

    /// 处理第二实例转发来的启动意图：命中已加载插件则发布激活事件，否则记为未知命令。
    ///
    /// 真正激活适配器 / 打开插件界面随 UI 与插件运行时接入；本方法只做目标映射与事件发布。
    fn handle_intent(&mut self, intent: AppIntent) {
        match intent.target {
            Some(target) => {
                if self.registry.has_plugin(&target) {
                    tracing::info!(plugin = %target, "转发意图命中已加载插件，发布激活事件");
                    self.publish(AppEvent::PluginActivated(PluginActivated::new(target)));
                } else {
                    tracing::warn!(
                        target = %target,
                        "转发意图目标未匹配已加载插件，按未知命令忽略"
                    );
                }
            }
            None => tracing::debug!("收到无目标的纯启动意图"),
        }
    }

    /// 发布事件并顺带核对总线丢弃计数（F4.1）。
    fn publish(&mut self, event: AppEvent) {
        self.bus.publish(event);
        self.note_bus_drops();
    }

    /// 比对总线累计丢弃计数，出现增量时落一条警告日志。
    fn note_bus_drops(&mut self) {
        let dropped = self.bus.dropped_count();
        if let Some(delta) = drop_delta(dropped, self.last_dropped) {
            tracing::warn!(
                dropped,
                dropped_delta = delta,
                "事件队列超过上限，已按丢弃最旧策略淘汰事件"
            );
            self.last_dropped = dropped;
        }
    }

    /// 排空订阅队列，把待处理事件转交给注册表派发（事件泵调用点）。
    ///
    /// 目前在 UI 线程消息循环内同步排空；后台订阅泵线程与跨线程投递随 F3 调度模型接线。
    /// 适配器失败由注册表归集为 `HookFailure`，这里落一条告警；结构化失败日志（C3.3）待补。
    fn dispatch_pending_events(&mut self) {
        while let Some(event) = self.subscriber.try_recv() {
            let failures = self.registry.dispatch_event(&event);
            for failure in failures {
                tracing::warn!(
                    plugin = %failure.plugin_id,
                    hook = failure.hook.as_str(),
                    error = %failure.error,
                    "插件事件钩子失败"
                );
            }
        }
    }

    /// 启动编排：批量激活已挂载适配器，失败逐条落告警，不中断其余条目。
    ///
    /// 激活借用上下文为占位空操作（ADR-0006 §5 签名收敛前）；各插件 owned 上下文已在装配时装入。
    fn activate_plugins(&mut self) {
        let mut ctx = NullPluginContext::new();
        let failures = self.registry.activate(&mut ctx);
        for failure in failures {
            tracing::warn!(
                plugin = %failure.plugin_id,
                hook = failure.hook.as_str(),
                error = %failure.error,
                "插件激活钩子失败"
            );
        }
    }

    /// 当前主题快照，供 UI 层使用。
    #[allow(dead_code)] // UI 层接入后启用
    pub fn theme(&self) -> deskmat_core::theme::Theme {
        self.theme_source.current()
    }

    /// 当前配置存储，供后续配置消费方 / UI 读取。
    #[allow(dead_code)] // 配置消费方接入后启用
    pub fn config(&self) -> &dyn ConfigStore {
        &*self.config
    }

    /// 运行 Win32 消息循环，是 shell 里唯一直接调用消息 API 的地方。
    ///
    /// 每轮先清空投递队列，再阻塞等消息：`PostMessageW` 会立刻唤醒 `GetMessageW`，
    /// 所以跨线程任务的最坏延迟就是一次消息往返。退出前再清一次，避免句柄调用等超时。
    #[allow(unsafe_code)]
    fn pump_messages(&mut self) -> Result<()> {
        let mut msg = MSG::default();
        let dispatcher = Arc::clone(&self.dispatcher);

        // SAFETY: 参数合法，msg 指向有效本地变量；消息循环在本线程（UI 线程）上运行。
        unsafe {
            loop {
                dispatcher.drain(&mut self.host)?;
                // B4.2：每轮轮询第二实例转发的意图并映射到插件 / 命令。
                if let Some(intent) = self.instance_guard.poll_intent() {
                    self.handle_intent(intent);
                }
                // 事件泵调用点：排空订阅队列并派发给注册表适配器（后台线程化随 F3 接线）。
                self.dispatch_pending_events();
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        dispatcher.drain(&mut self.host)?;
        Ok(())
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // 退出编排：先反向停用已挂载适配器，失败落告警，不阻断后续界面清理。
        let failures = self.registry.deactivate();
        for failure in failures {
            tracing::warn!(
                plugin = %failure.plugin_id,
                hook = failure.hook.as_str(),
                error = %failure.error,
                "插件停用钩子失败"
            );
        }
        // 保证退出时释放屏幕边缘，避免残留占位。
        if let Some(appbar) = self.host.appbar_mut(self.appbar_id) {
            let _ = appbar.unregister();
        }
        // 窗口销毁后停止接收任务，防止句柄调用阻塞在无人消费的队列上。
        self.dispatcher.detach();
    }
}

#[allow(unsafe_code)]
fn screen_width() -> i32 {
    // SAFETY: 纯查询函数。
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN,
        )
    }
}

#[allow(unsafe_code)]
fn screen_height() -> i32 {
    // SAFETY: 纯查询函数。
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
            windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN,
        )
    }
}

/// 计算当前计数相较上次记录的增量；未增长时返回 [`None`]（F4.1）。
fn drop_delta(current: usize, last: usize) -> Option<usize> {
    (current > last).then(|| current - last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_delta_reports_growth_only() {
        assert_eq!(drop_delta(0, 0), None);
        assert_eq!(drop_delta(3, 0), Some(3));
        assert_eq!(drop_delta(3, 3), None);
        assert_eq!(drop_delta(5, 3), Some(2));
    }
}
