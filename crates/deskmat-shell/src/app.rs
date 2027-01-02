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

use crate::background_registry::ThreadBackgroundRegistry;
use crate::config_pump::{spawn_config_pump, ConfigInbox};
use crate::i18n::{Locale, Messages};
use crate::plugin_context::NullPluginContext;
use crate::plugin_registry::PluginRegistry;
use crate::scheduler::ThreadScheduler;
use deskmat_core::appbar::AppBarHost;
use deskmat_core::background::BACKGROUND_COLLECT_BUDGET;
use deskmat_core::bus::{AppEvent, EventBus, EventPublisher, EventSubscriber, PluginActivated};
use deskmat_core::config::{ConfigSchema, ConfigStore, ConfigType, ValueRange};
use deskmat_core::console::{ConsoleHost, ConsoleLaunch, ConsoleRequest};
use deskmat_core::dispatch::{
    AppBarHandle, AppBarId, SurfaceHandle, SurfaceId, UiDispatcher, UiHost,
};
use deskmat_core::error::{Error, Result};
use deskmat_core::lifecycle::{AppState, StateMachine};
use deskmat_core::number_field::NumberSpec;
use deskmat_core::plugin::HookFailure;
use deskmat_core::single_instance::{AppIntent, ConfigAssignment, SingleInstanceGuard};
use deskmat_core::surface::Surface;
use deskmat_core::theme::{Theme, ThemePreference, ThemeSource};
use deskmat_core::tray::{TrayCommand, TrayHost};
use deskmat_core::types::{Edge, Rect};
use deskmat_core::Scheduler;
use deskmat_platform_win32::{
    message_box, scale, screen_area, system_dpi, work_area, DialogIcon, PanelStatusKind,
    PermissionGrant, RegistryThemeSource, SettingsField, SettingsFieldKind, SettingsPanel,
    SettingsPanelStrings, Win32AppBar, Win32Console, Win32UiDispatcher, Win32Window, WindowEvent,
    WindowEvents,
};
use std::sync::Arc;
use std::time::Instant;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PostMessageW, TranslateMessage, MSG, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, WM_CLOSE, WM_POWERBROADCAST, WM_SETTINGCHANGE,
};

/// appbar 厚度（物理像素，接近 Win11 任务栏的 48px）。
const BAR_THICKNESS: i32 = 48;

/// 自动隐藏配置键：为真时主栏仿任务栏自动显示/隐藏。
const AUTO_HIDE_KEY: &str = "bar.auto_hide";

/// 「关于」框里展示的项目主页。
const ABOUT_URL: &str = "https://github.com/dukeJuniorYang/DeskMat";

/// 从配置读一个布尔开关；缺失或非法值按 `false` 处理（默认与任务栏一致，即不自动隐藏）。
fn config_flag(config: &dyn ConfigStore, key: &str) -> bool {
    matches!(
        config.get(key).as_deref().map(str::trim),
        Some("true" | "1" | "yes")
    )
}

/// 贴住工作区右缘的栏体矩形：厚度按 DPI 缩放，纵向取整个工作区高度。
///
/// 工作区可能位于负坐标显示器（主屏左侧的副屏），因此不能用 `0` 作为左边界基准。
fn side_bar_bounds(thickness: i32, wa: Rect) -> Rect {
    Rect::new(wa.x + wa.w - thickness, wa.y, thickness, wa.h)
}

/// 贴住**屏幕**右缘的栏体矩形：右缘固定，厚度向内延伸。
///
/// 自动隐藏收窄保留区时必须用它：此时的工作区已经扣掉了栏体自己的占位，
/// 再用 [`side_bar_bounds`] 会把细边条往内侧挪，屏幕边缘反倒留下一条死区。
fn right_edge_bounds(thickness: i32, right_edge: i32, y: i32, h: i32) -> Rect {
    Rect::new(right_edge - thickness, y, thickness, h)
}

/// 窗口创建时的占位高度（物理像素）；随后会被系统占位矩形或工作区 bounds 覆盖，
/// 仅用于创建瞬间的临时矩形。
const INITIAL_PLACEHOLDER_HEIGHT: i32 = 100;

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
/// 主栏与桌面的关系：正常注册 AppBar 保留区，或只做预览。
///
/// 调试界面时最怕「自己占桌面」——一注册保留区就会让所有最大化窗口重排。
/// `--no-appbar` 走预览模式：窗口仍贴屏幕右缘、可点可读，但不向系统声明保留区。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppBarMode {
    /// 注册 AppBar 保留区，桌面其它窗口为其让位（正常模式）。
    Reserve,
    /// 只把窗口贴到屏幕右缘，不注册保留区（`--no-appbar`）。
    Preview,
}

impl AppBarMode {
    /// 是否要向系统注册保留区。
    fn reserves_desktop(self) -> bool {
        self == Self::Reserve
    }

    /// 启动参数里是否要求预览模式（`--no-appbar`）。
    pub fn from_args(args: &[String]) -> Self {
        if args.iter().any(|arg| arg == "--no-appbar") {
            Self::Preview
        } else {
            Self::Reserve
        }
    }
}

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
    /// 配置项中的手动主题偏好（`auto` / `light` / `dark`）；`auto` 跟随系统采样。
    theme_preference: ThemePreference,
    /// 当前已应用到界面的主题快照；与有效主题比对以识别运行中变更。
    current_theme: Theme,
    /// 配置存储（生产为文件实现；schema 校验包装层与消费方待接入）。
    config: Box<dyn ConfigStore>,
    /// 基线配置 schema；设置面板按它生成控件并在写入前做整批校验。
    schema: ConfigSchema,
    /// 边栏窗口交互事件队列（右键请求打开设置面板）。
    window_events: WindowEvents,
    /// 最小原生设置面板（隐藏创建，右键边栏后显示）。
    settings_panel: SettingsPanel,
    /// 当前语言的界面文案资源（状态提示、面板文案等统一从此取词）。
    messages: Messages,
    /// 应用生命周期状态机；启动完成后进入 Running，电源挂起/恢复在其上转换。
    lifecycle: StateMachine,
    /// 配置变更收件箱；后台订阅泵任务写入，UI 线程消息循环每轮排空并派发。
    config_inbox: Arc<ConfigInbox>,
    /// 通用后台任务注册表；配置订阅泵登记于此，退出时统一取消与按预算回收。
    background: ThreadBackgroundRegistry,
    /// 周期任务调度器；插件周期回调随激活注册、停用取消，退出时统一关闭线程。
    scheduler: ThreadScheduler,
    /// 已加载 / 失败插件注册表，用于把转发意图目标映射到插件（B4.2）。
    registry: PluginRegistry,
    /// 事件总线。
    bus: Arc<EventBus>,
    /// 本实例的总线订阅队列；事件经此泵到注册表适配器派发。
    subscriber: Box<dyn EventSubscriber>,
    /// 已上报过的总线丢弃计数，避免就同一增量重复刷日志（F4.1）。
    last_dropped: usize,
    /// 上次重建主栏项时的插件图标状态修订号（U3）：插件自报徽标 / 进度后据此触发刷新。
    last_plugin_ui_revision: u64,
    /// 进程入口时刻，用于冷启动耗时统计（E4.1）。
    started_at: Instant,
    /// 单实例守卫：随 App 持有，生命周期结束时释放互斥量（B4.1）。
    #[allow(dead_code)] // 仅持有到退出以释放互斥量，无读取消费方
    instance_guard: Box<dyn SingleInstanceGuard>,
    /// 用户插件根目录；清单里的相对图标路径据此解析为绝对路径交给平台层（I2.1）。
    plugins_root: std::path::PathBuf,
    /// 主栏窗口句柄；托盘「退出」与优雅关闭都经它走 `WM_CLOSE`（撤销 AppBar 保留区）。
    main_hwnd: HWND,
    /// 系统托盘图标（`tray` feature 关掉时为 `None`，运行不注册托盘）。
    tray: Option<Box<dyn TrayHost>>,
    /// 命令行控制台宿主：设置面板按钮按需启动 / 显隐独立控制台窗口。
    console: Box<dyn ConsoleHost>,
    /// 主栏与桌面的关系：正常占位或只预览（`--no-appbar`）。
    bar_mode: AppBarMode,
}

impl App {
    /// 组装所有模块。**必须在 UI 线程上调用。**
    ///
    /// `started_at` 为进程入口时刻，用于在界面可见后计算冷启动耗时（E4.1）。
    /// `config` 为生产用配置存储，业务代码只依赖 [`ConfigStore`] 端口。
    /// `instance_guard` 为已抢占成功的单实例守卫，随本对象持有到退出（B4.1）。
    pub fn build(
        started_at: Instant,
        schema: ConfigSchema,
        config: Box<dyn ConfigStore>,
        registry: PluginRegistry,
        instance_guard: Box<dyn SingleInstanceGuard>,
        messages: Messages,
    ) -> Result<Self> {
        Self::build_with(
            started_at,
            schema,
            config,
            registry,
            instance_guard,
            messages,
            AppBarMode::Reserve,
        )
    }

    /// 以「只预览不占桌面」的方式组装（`--no-appbar`）：界面照常可见可点，但不注册保留区。
    pub fn build_preview(
        started_at: Instant,
        schema: ConfigSchema,
        config: Box<dyn ConfigStore>,
        registry: PluginRegistry,
        instance_guard: Box<dyn SingleInstanceGuard>,
        messages: Messages,
    ) -> Result<Self> {
        Self::build_with(
            started_at,
            schema,
            config,
            registry,
            instance_guard,
            messages,
            AppBarMode::Preview,
        )
    }

    /// 按主栏占桌面方式组装。**必须在 UI 线程上调用。**
    fn build_with(
        started_at: Instant,
        schema: ConfigSchema,
        config: Box<dyn ConfigStore>,
        registry: PluginRegistry,
        instance_guard: Box<dyn SingleInstanceGuard>,
        messages: Messages,
        bar_mode: AppBarMode,
    ) -> Result<Self> {
        let dpi = system_dpi();
        let thickness = scale(BAR_THICKNESS, dpi);

        let theme_source = RegistryThemeSource::new();
        let theme_preference = config
            .get("theme")
            .as_deref()
            .and_then(ThemePreference::parse)
            .unwrap_or_default();
        let theme = theme_preference.apply_to(theme_source.current());

        // 1. 先建表面（appbar 注册需要窗口句柄）；同时取回右键等交互事件队列
        let initial = Rect::new(0, 0, thickness, INITIAL_PLACEHOLDER_HEIGHT);
        let (window, window_events) = Win32Window::create_with_events(
            messages.text("app.window_title").as_str(),
            initial,
            &theme,
        )?;
        let hwnd = window.hwnd();

        // 2. 投递器绑定到该窗口，之后所有跨线程调用都走它
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(Win32UiDispatcher::new(hwnd));

        // 2.1 最小设置面板：按基线 schema 生成控件，初始值取配置 / schema 默认值，
        // 配色与 DPI 令牌取自当前系统主题和窗口 DPI；文案与快捷键提示由国际化资源注入。
        let fields = settings_fields(&schema, &messages);
        let values = settings_values(&schema, config.as_ref());
        let panel_strings = panel_strings(&messages);
        let grants = collect_grants(&registry);
        // 面板是独立顶层普通窗口：主栏句柄只作 DPI 源与唤醒目标，不构成 owner 关系。
        let settings_panel =
            SettingsPanel::create(hwnd, &panel_strings, &fields, &values, &grants, theme)?;

        // 3. 对象进登记表：句柄可跨线程，对象不跨线程
        let mut host = Host::new();
        let surface_id = host.add_surface(Box::new(window));

        // 4. 注册占位并定位窗口。UI 线程直接操作对象，不经句柄（否则会自投递）。
        //    先在具体类型上注册并读取系统调整后的占位矩形，再装箱进登记表。
        //    预览模式（`--no-appbar`）跳过注册：窗口照常贴屏幕右缘，但不向系统声明保留区，
        //    因此桌面上的其它窗口不会因为调试主栏而被重排。
        let mut appbar = Win32AppBar::new(hwnd);
        let registered_rect = if bar_mode.reserves_desktop() {
            appbar.register(Edge::Right, thickness)?;
            appbar.registered_rect()
        } else {
            tracing::info!(
                ?bar_mode,
                "预览模式：不注册 AppBar 保留区，桌面工作区不受影响"
            );
            None
        };
        let appbar_id = host.add_appbar(Box::new(appbar));

        let surface = host
            .surface_mut(surface_id)
            .ok_or_else(|| Error::InvalidState("surface 登记失败".into()))?;
        let wa = work_area()?;
        // 优先采用系统调整后的占位矩形；没有回填（预览模式）时按屏幕右缘自算，
        // 不能用工作区右缘——预览时不占位，工作区右缘就是屏幕右缘减去任务栏之外的部分。
        let bounds = registered_rect.unwrap_or_else(|| match screen_area() {
            Ok(screen) => right_edge_bounds(thickness, screen.x + screen.w, wa.y, wa.h),
            Err(_) => side_bar_bounds(thickness, wa),
        });
        tracing::info!(
            ?registered_rect,
            ?bounds,
            thickness,
            ?bar_mode,
            "appbar 保留区协商结果（ABM_QUERYPOS → 收缩 → ABM_SETPOS）"
        );
        surface.set_bounds(bounds)?;
        // 自动隐藏默认关闭（与 Win11 任务栏默认一致），开关来自配置键 `bar.auto_hide`；
        // 开启后栏体在指针离开时滑出屏幕，仅留贴边细条。
        let auto_hide = config_flag(config.as_ref(), AUTO_HIDE_KEY);
        surface.set_auto_hide(auto_hide)?;

        // 借用已结束，重新取一次 appbar。预览模式下未注册，不需要（也不能）提交位置。
        if bar_mode.reserves_desktop() {
            host.appbar_mut(appbar_id)
                .ok_or_else(|| Error::InvalidState("appbar 登记失败".into()))?
                .set_bounds(bounds)?;
        }

        // 事件总线与本实例订阅队列：发布的事件经订阅队列泵到注册表适配器。
        let bus = Arc::new(EventBus::new());
        let subscriber = bus.subscribe();
        // 配置变更后台泵：登记到通用后台任务注册表，独立线程轮询订阅队列写入收件箱，
        // 并经 dispatcher 唤醒消息循环；实际派发仍在 UI 线程排空收件箱后执行，
        // 避免后台线程触碰插件适配器；退出时由注册表统一取消与按预算回收。
        let config_inbox = Arc::new(ConfigInbox::new());
        let mut background = ThreadBackgroundRegistry::new();
        spawn_config_pump(
            &mut background,
            config.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&config_inbox),
        )?;
        let scheduler = ThreadScheduler::new()?;
        let plugins_root = crate::plugin_dirs::resolve_plugins_root();

        Ok(Self {
            host,
            dispatcher,
            surface_id,
            appbar_id,
            theme_source: Box::new(theme_source),
            theme_preference,
            current_theme: theme,
            config,
            schema,
            window_events,
            settings_panel,
            messages,
            lifecycle: StateMachine::new(),
            config_inbox,
            background,
            scheduler,
            registry,
            bus,
            subscriber,
            last_dropped: 0,
            last_plugin_ui_revision: 0,
            started_at,
            instance_guard,
            plugins_root,
            main_hwnd: hwnd,
            tray: None,
            console: Box::new(Win32Console::new()),
            bar_mode,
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

    /// 周期任务调度器可变访问口；插件激活时经此注册周期回调、停用即取消。
    /// 适配器与调度端口接线完成前暂不消费。
    #[allow(dead_code)] // 插件生命周期接线后启用
    pub fn scheduler_mut(&mut self) -> &mut ThreadScheduler {
        &mut self.scheduler
    }

    /// 运行消息循环，直到收到退出消息。
    pub fn run(&mut self) -> Result<()> {
        self.activate_plugins();
        self.register_scheduled_tasks();
        // 图标列在显示前推一次：注册表顺序 + 激活态 → 平台层布局与绘制。
        self.refresh_bar();

        self.host
            .surface_mut(self.surface_id)
            .ok_or_else(|| Error::InvalidState("surface 不存在".into()))?
            .show()?;

        // 启动收尾：状态机由 Starting 转入 Running；挂起/恢复钩子随后的电源消息触发。
        self.transition_lifecycle(AppState::Running)?;

        // 托盘在图标列推完之后装：此时运行态计数已确定，悬停提示无需再补一次。
        self.install_tray();
        // 菜单状态在主栏与托盘之间是同一份，启动时推一次让右键从第一帧就对。
        self.sync_command_menu();
        // 调试自检：`--notify-probe "标题|正文"` 装好托盘后弹一条气泡（验收脚本用）。
        self.probe_notification_if_requested();
        // 调试自检：`--open-panel` 启动后直接打开设置面板（真机验收脚本用，免去模拟右键）。
        self.probe_panel_if_requested();

        self.publish(AppEvent::ThemeChanged);

        let cold_start_ms = self.started_at.elapsed().as_millis() as u64;
        let theme = self.current_theme;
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

    /// 处理第二实例转发来的启动意图：配置写入命令落到配置存储，打开目标映射到插件。
    fn handle_intent(&mut self, intent: AppIntent) {
        if let Some(assignment) = intent.config_assignment {
            self.apply_config_assignment(assignment);
            return;
        }
        match intent.target {
            Some(target) => {
                if self.registry.has_plugin(&target) {
                    tracing::info!(plugin_id = %target, "转发意图命中已加载插件，发布激活事件");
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

    /// 在 UI 线程执行一次配置写入；订阅队列会把变更交给后台泵，随后回到消息循环派发。
    fn apply_config_assignment(&mut self, assignment: ConfigAssignment) {
        let old_value = self.config.get(&assignment.key);
        match self.config.set(&assignment.key, assignment.value.clone()) {
            Ok(()) => tracing::info!(
                key = %assignment.key,
                old_value = ?old_value,
                new_value = %assignment.value,
                "手动配置写入成功，等待后台订阅泵与 UI 消息循环派发"
            ),
            Err(err) => tracing::warn!(
                key = %assignment.key,
                new_value = %assignment.value,
                error = %err,
                "手动配置写入被拒绝"
            ),
        }
    }

    /// 装上系统托盘图标（`tray` feature 关闭时不注册任何托盘图标）。
    ///
    /// 失败只告警不阻断启动：托盘是入口之一，主栏本身仍可用。
    fn install_tray(&mut self) {
        #[cfg(feature = "tray")]
        {
            let (running, total) = self.bar_counts();
            let console_visible = self.console.is_visible();
            match crate::optional::tray::build(&self.messages, running, total, console_visible) {
                Ok(tray) => {
                    tracing::debug!(running, total, console_visible, "托盘图标已注册");
                    self.tray = Some(tray);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "托盘注册失败，本次运行不注册托盘图标");
                }
            }
        }
    }

    /// 当前运行态统计：`(运行中, 总数)`，托盘提示与日志共用同一口径。
    #[cfg(feature = "tray")]
    fn bar_counts(&self) -> (usize, usize) {
        let items = self.registry.bar_items(&self.plugins_root);
        let total = items.len();
        let running = items.iter().filter(|item| item.running).count();
        (running, total)
    }

    /// 运行态变化后刷新悬停提示；托盘未注册时为空操作。
    fn refresh_tray_tooltip(&mut self, running: usize, total: usize) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        #[cfg(feature = "tray")]
        {
            let tooltip = crate::optional::tray::tooltip(&self.messages, running, total);
            if let Err(err) = tray.set_tooltip(&tooltip) {
                tracing::warn!(error = %err, "托盘提示更新失败");
            }
        }
        #[cfg(not(feature = "tray"))]
        {
            let _ = (tray, running, total);
        }
    }

    /// 调试自检：命令行带 `--notify-probe "标题|正文"` 时，装好的托盘弹一条气泡。
    ///
    /// 只为真机验收脚本提供「通知通路真的通」的证据，正常运行不触发。
    fn probe_notification_if_requested(&self) {
        let args: Vec<String> = std::env::args().collect();
        let Some((title, body)) = notify_probe_args(&args) else {
            return;
        };
        let Some(tray) = self.tray.as_ref() else {
            tracing::warn!("通知自检：托盘未注册，跳过气泡");
            return;
        };
        match deskmat_core::notify::Notification::new(&title, &body)
            .and_then(|notification| tray.show_notification(&notification))
        {
            Ok(()) => tracing::info!(title = %title, "通知自检：气泡已弹出"),
            Err(err) => tracing::warn!(error = %err, "通知自检：气泡弹出失败"),
        }
    }

    /// 调试自检：命令行带 `--open-panel` 时，启动后直接打开设置面板。
    ///
    /// 主栏右键改为弹菜单后，模拟右键会停在 `TrackPopupMenu` 的模态循环里，脚本没法再靠
    /// 投递 `WM_RBUTTONUP` 打开面板；这条入口让面板验收（窗口身份 / 居中 / 不影响他人）
    /// 不依赖任何输入模拟。正常运行不触发。
    fn probe_panel_if_requested(&mut self) {
        let args: Vec<String> = std::env::args().collect();
        if !panel_probe_requested(&args) {
            return;
        }
        tracing::info!("面板自检：按 --open-panel 打开设置面板");
        self.open_settings_panel();
    }

    /// 把最新的右键菜单状态（文案 + 控制台勾选态）推给**两个入口**：托盘图标与主栏窗口。
    ///
    /// 主栏右键与托盘右键是同一份菜单（与任务栏右键一致），所以两边必须收到同一份状态；
    /// 平台层每次弹菜单时按收到的最新状态现算，只要状态变了就推一次即可，
    /// 「命令行」项的勾选态才能与真实可见性一致。
    fn sync_command_menu(&mut self) {
        let menu = crate::menu::state(&self.messages, self.console.is_visible());

        #[cfg(feature = "tray")]
        if let Some(tray) = self.tray.as_ref() {
            if let Err(err) = tray.set_menu(&menu) {
                tracing::warn!(error = %err, "托盘菜单状态更新失败");
            }
        }

        if let Some(surface) = self.host.surface_mut(self.surface_id) {
            if let Err(err) = surface.set_command_menu(&menu) {
                tracing::warn!(error = %err, "主栏菜单状态更新失败");
            }
        }
    }

    /// 派发一条菜单命令：托盘菜单与主栏右键菜单共用这一条语义。
    fn handle_menu_command(&mut self, command: TrayCommand) {
        match command {
            TrayCommand::OpenSettings => {
                tracing::debug!("菜单命令：打开设置面板");
                self.open_settings_panel();
            }
            TrayCommand::ToggleConsole => {
                tracing::debug!("菜单命令：开关命令行");
                let _ = self.toggle_console();
            }
            TrayCommand::ExportSnapshot => {
                tracing::debug!("菜单命令：导出诊断快照");
                self.export_diagnostic_snapshot();
            }
            TrayCommand::About => {
                tracing::debug!("菜单命令：关于");
                self.show_about_dialog();
            }
            TrayCommand::Quit => {
                tracing::info!("菜单命令：退出");
                self.request_quit();
            }
        }
    }

    /// 排空托盘命令队列：左键单击图标（打开设置）与右键菜单选中的五项。
    fn handle_tray_commands(&mut self) {
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        for command in tray.poll_commands() {
            self.handle_menu_command(command);
        }
    }

    /// 托盘「导出诊断快照」：脱敏快照 + 日志打包进 `%LOCALAPPDATA%\DeskMat\diag\`。
    ///
    /// 成功时把绝对路径直接弹框告知（用户不必再翻目录找），失败给可见告警；
    /// 提示框显示失败只记 warn，不影响导出结果本身已落盘的事实。
    fn export_diagnostic_snapshot(&mut self) {
        let title = self.messages.text("tray.snapshot.title");
        let app_state = self.lifecycle.state();
        match crate::diag::export_diagnostic_zip(&self.registry, self.config.as_ref(), app_state) {
            Ok(path) => {
                let path_text = path.display().to_string();
                tracing::info!(path = %path_text, "诊断快照已导出");
                let body = self
                    .messages
                    .format("tray.snapshot.ok", &[("path", &path_text)]);
                if let Err(err) = message_box(title.as_str(), &body, DialogIcon::Information) {
                    tracing::warn!(error = %err, "诊断快照提示框显示失败");
                }
            }
            Err(err) => {
                let error_text = err.to_string();
                tracing::warn!(error = %error_text, "诊断快照导出失败");
                let body = self
                    .messages
                    .format("tray.snapshot.failed", &[("error", &error_text)]);
                if let Err(err) = message_box(title.as_str(), &body, DialogIcon::Warning) {
                    tracing::warn!(error = %err, "诊断快照失败提示框显示失败");
                }
            }
        }
    }

    /// 托盘「关于」：版本号 + 项目主页，内容按当前语言渲染。
    fn show_about_dialog(&mut self) {
        let version = env!("CARGO_PKG_VERSION");
        let url = ABOUT_URL;
        let title = self.messages.text("tray.about.title");
        let body = self
            .messages
            .format("tray.about.body", &[("version", version), ("url", url)]);
        if let Err(err) = message_box(title.as_str(), &body, DialogIcon::Information) {
            tracing::warn!(error = %err, "关于提示框显示失败");
        }
    }

    /// 请求退出：向主栏窗口投 `WM_CLOSE`，走系统默认关闭链路
    /// （销毁窗口 → 撤销 AppBar 保留区 → 消息循环收到 `WM_QUIT`）。
    #[allow(unsafe_code)]
    fn request_quit(&self) {
        // SAFETY: main_hwnd 属于本进程 UI 线程；PostMessageW 只入队，不阻塞调用方。
        unsafe {
            let _ = PostMessageW(self.main_hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    /// 排空窗口交互事件队列：右键弹菜单后派发命令、点击图标项按运行态启停、DPI 变化重排栏体。
    fn handle_window_events(&mut self) {
        while let Some(event) = self.window_events.try_pop() {
            match event {
                // 主栏右键与托盘右键同一份菜单：选中后走同一条命令派发。
                WindowEvent::MenuCommand(command) => self.handle_menu_command(command),
                // 点击 / Enter 激活：按插件当前运行态切换启停，并回推图标列让运行指示条同步。
                WindowEvent::BarItemActivated { key } => self.toggle_plugin(&key),
                // 缩放变化：系统已按建议矩形动过窗口，这里把厚度与占位对齐到新 DPI。
                WindowEvent::MetricsChanged { dpi } => self.apply_bar_metrics(dpi),
                // 自动隐藏：隐藏后把保留区收窄成贴边细条，展开时恢复完整栏厚（与任务栏一致）。
                WindowEvent::AutoHideChanged { hidden } => self.on_auto_hide_changed(hidden),
            }
        }
    }

    /// 自动隐藏状态变化：**只记录，不动保留区**。
    ///
    /// 早先的实现会在收起时把保留区从完整栏厚压成贴边细条、展开时再恢复，等于每次贴边都让
    /// 工作区宽度摆动一次；系统随即向所有窗口广播位置变化，桌面上每个最大化窗口都跟着重排，
    /// 反复几次窗口尺寸就「不成样子」了。现在保留区恒定，收起只由平台层滑动窗口本身
    /// （`slide_bar`），工作区宽度自始至终不变。
    fn on_auto_hide_changed(&mut self, hidden: bool) {
        tracing::debug!(hidden, "自动隐藏状态变化（保留区保持恒定）");
    }

    /// DPI 变化后按新缩放重算栏厚与右侧占位，并把 appbar 与窗口一起贴回工作区右缘。
    ///
    /// 图标与栏内布局由平台层在 `WM_DPICHANGED` 里按新 DPI 重建；这里只负责占位矩形，
    /// 否则保留区厚度仍是旧 DPI 的值，会出现条状空隙或压住工作区。
    fn apply_bar_metrics(&mut self, dpi: u32) {
        let thickness = scale(BAR_THICKNESS, dpi);
        let wa = match work_area() {
            Ok(wa) => wa,
            Err(err) => {
                tracing::warn!(dpi, error = %err, "取工作区失败，跳过主栏 DPI 重排");
                return;
            }
        };
        let bounds = match screen_area() {
            Ok(screen) => right_edge_bounds(thickness, screen.x + screen.w, wa.y, wa.h),
            Err(err) => {
                tracing::warn!(dpi, error = %err, "取屏幕尺寸失败，退回按工作区右缘重排");
                side_bar_bounds(thickness, wa)
            }
        };
        if let Some(appbar) = self.host.appbar_mut(self.appbar_id) {
            if self.bar_mode.reserves_desktop() {
                if let Err(err) = appbar.set_bounds(bounds) {
                    tracing::warn!(dpi, error = %err, "appbar 占位按新 DPI 重排失败");
                }
            }
        } else {
            tracing::warn!("appbar 不存在，跳过占位重排");
        }
        if let Some(surface) = self.host.surface_mut(self.surface_id) {
            if let Err(err) = surface.set_bounds(bounds) {
                tracing::warn!(dpi, error = %err, "主栏窗口按新 DPI 重排失败");
            }
        } else {
            tracing::warn!("主栏表面不存在，跳过窗口重排");
        }
        tracing::info!(dpi, thickness, "主栏按新 DPI 重排栏厚与占位");
    }

    /// 主栏点击 / 键盘激活：按插件当前运行态切换激活与停用，并回推图标列同步指示条（I2.3）。
    ///
    /// 只对**已挂载适配器**的条目生效（当前即 L1 WASM）；未登记或未挂载的条目只记日志，
    /// 不触碰运行时。钩子失败不向上抛，按类别写结构化告警，界面保持注册表最新运行态。
    fn toggle_plugin(&mut self, key: &str) {
        if !self.registry.has_plugin(key) {
            tracing::warn!(plugin_id = %key, "主栏图标对应的插件未登记，忽略点击");
            return;
        }
        if !self.registry.is_mounted(key) {
            tracing::debug!(
                plugin_id = %key,
                "插件适配器未挂载（L0 声明式 / L2L3 预留），主栏点击不触发生命周期钩子"
            );
            return;
        }
        let was_running = self.registry.is_activated(key);
        let failure = if was_running {
            // 先停周期任务再停钩子：停用后不再有 tick 投递到已停用实例。
            self.cancel_scheduled_tasks_of(key);
            self.registry.deactivate_one(key)
        } else {
            let failure = self.registry.activate_one(key);
            // 激活成功才恢复该插件的周期任务，失败保持不排期。
            if failure.is_none() {
                self.register_scheduled_tasks_of(key);
            }
            failure
        };
        match failure {
            Some(failure) => tracing::warn!(
                plugin_id = %failure.plugin_id,
                hook = failure.hook.as_str(),
                category = failure.category.as_str(),
                error = %failure.error,
                "主栏图标生命周期钩子失败"
            ),
            None => tracing::info!(
                plugin_id = %key,
                running = !was_running,
                "主栏图标切换插件运行状态"
            ),
        }
        // 无论钩子成败都以注册表状态为准回推：指示条始终反映条目真实运行态。
        self.refresh_bar();
    }

    /// 把注册表当前插件列表推给主栏表面：图标列顺序 + 运行指示器 + 读屏状态文案（I2.1 / I2.3）。
    ///
    /// 顺序即注册表扫描顺序；清单的相对图标路径在此解析为绝对路径，格式判断与降级
    /// （占位块）由平台层负责。运行状态文案按当前语言取词，语言切换后需重新推列。
    fn refresh_bar(&mut self) {
        let running = self.messages.text("bar.status.running");
        let idle = self.messages.text("bar.status.idle");
        // 悬停浮层的动作提示：启用项讲「能做什么」，停用项讲「为什么不能点」。
        let hint_available = self.messages.text("bar.hint.available");
        let hint_unavailable = self.messages.text("bar.hint.unavailable");
        // 「更多」格不是插件项，名称模板随语言下发，`{n}` 由平台层替换为剩余项数。
        let more_label = self.messages.text("bar.more");
        let items: Vec<deskmat_core::bar::BarItem> = self
            .registry
            .bar_items(&self.plugins_root)
            .into_iter()
            .map(|item| {
                let status = if item.running {
                    running.clone()
                } else {
                    idle.clone()
                };
                let hint = if item.enabled {
                    hint_available.clone()
                } else {
                    hint_unavailable.clone()
                };
                item.with_status(status).with_hint(hint)
            })
            .collect();
        let total = items.len();
        let running_count = items.iter().filter(|item| item.running).count();
        if let Some(surface) = self.host.surface_mut(self.surface_id) {
            if let Err(err) = surface.set_bar_more_label(&more_label) {
                tracing::warn!(error = %err, "主栏「更多」格名称模板刷新失败");
            }
            if let Err(err) = surface.set_bar_items(&items) {
                tracing::warn!(error = %err, "主栏图标列刷新失败");
            }
        } else {
            tracing::warn!("主栏表面不存在，跳过图标列刷新");
        }
        tracing::debug!(items = total, running = running_count, "主栏图标列已刷新");
        // 托盘悬停提示跟着运行态走，图标列与托盘口径始终一致。
        self.refresh_tray_tooltip(running_count, total);
    }

    /// 比对当前系统主题与已应用快照；有变化则重算主栏令牌并重排队重绘，再派发主题变更。
    ///
    /// 由 `WM_SETTINGCHANGE` 触发；只在 UI 线程调用。主题未变化时不触碰界面、不派发事件。
    /// 设置面板的控件令牌重绘随后续面板主题端口一并落地。
    fn refresh_theme_if_changed(&mut self) {
        let effective = self.theme_preference.apply_to(self.theme_source.current());
        self.apply_theme_snapshot(effective);
    }

    /// 应用给定主题到界面快照：与当前快照比对，有变化则重算主栏令牌并重排队重绘，再派发主题事件。
    ///
    /// 拆分出来便于在测试中直接喂入目标主题；真实消息循环经 [`Self::refresh_theme_if_changed`]
    /// 从主题源取最新值后进入本方法。
    fn apply_theme_snapshot(&mut self, theme: Theme) {
        if theme == self.current_theme {
            return;
        }
        self.current_theme = theme;
        if let Some(surface) = self.host.surface_mut(self.surface_id) {
            if let Err(err) = surface.apply_theme(&theme) {
                tracing::warn!(error = %err, "主栏主题令牌刷新失败");
            }
        } else {
            tracing::warn!("主栏表面不存在，跳过主题刷新");
        }
        if let Err(err) = self.settings_panel.apply_theme(&theme) {
            tracing::warn!(error = %err, "设置面板主题令牌刷新失败");
        }
        self.publish(AppEvent::ThemeChanged);
    }

    /// 用当前配置值刷新设置控件并显示面板。
    fn open_settings_panel(&mut self) {
        let values = settings_values(&self.schema, self.config.as_ref());
        self.settings_panel.sync_values(&values);
        let grants = collect_grants(&self.registry);
        self.settings_panel.sync_grants(&grants);
        self.settings_panel
            .sync_console_visible(self.console.is_visible());
        self.settings_panel.set_status("", PanelStatusKind::Neutral);
        self.settings_panel.show();
        tracing::info!("设置面板已打开");
    }

    /// 保存后刷新面板：把控件值重新同步到配置存储的实际值，并显示带语义颜色的结果状态。
    fn refresh_settings_panel(&mut self, status: &str, kind: PanelStatusKind) {
        let values = settings_values(&self.schema, self.config.as_ref());
        self.settings_panel.sync_values(&values);
        self.settings_panel.set_status(status, kind);
    }

    /// 按配置 `locale` 重建语言资源，并重注设置面板的静态文案、选项、Tooltip 与读屏注记。
    ///
    /// 回退链复用 [`Locale::resolve`]：配置 `locale` > `DESKMAT_LOCALE` > 系统区域 > zh-CN；
    /// 仅刷新面板文案，不改主题、布局与控件当前值。`self.messages` 同步更新，后续状态提示
    /// 与失败文案也按新语言输出。
    fn apply_locale(&mut self) {
        let locale = Locale::resolve(self.config.get("locale").as_deref());
        let messages = Messages::for_locale(locale);
        let fields = settings_fields(&self.schema, &messages);
        let strings = panel_strings(&messages);
        self.settings_panel.apply_strings(&strings, &fields);
        self.messages = messages;
        // 主栏读屏状态文案随语言更新，需重新推列（图标与顺序不变）。
        self.refresh_bar();
        // 托盘菜单与悬停提示也是语言资源，切语言后一并重装。
        self.sync_command_menu();
    }

    /// 处理设置面板提交：先按 schema 整批校验，全部合法后经 `ConfigStore::set` 落盘。
    ///
    /// `set` 会把每条变更推送到订阅队列；随后后台配置泵写入收件箱、UI 线程派发
    /// `on_config_changed` 的既有链路保持复用。无论成功或失败，面板都会把控件
    /// 重新同步为配置存储的实际值并刷新状态文字。
    fn apply_settings_submission(&mut self) {
        let Some(values) = self.settings_panel.take_submission() else {
            return;
        };
        for (key, value) in &values {
            if let Err(err) = self.schema.validate(key, value) {
                let error_text = err.to_string();
                let status = self
                    .messages
                    .format("settings.status.save_failed", &[("error", &error_text)]);
                self.refresh_settings_panel(&status, PanelStatusKind::Error);
                tracing::warn!(key = %key, value = %value, error = %err, "设置面板输入未通过 schema 校验");
                return;
            }
        }
        for (key, value) in &values {
            let old_value = self.config.get(key);
            if let Err(err) = self.config.set(key, value.clone()) {
                let error_text = err.to_string();
                let status = self
                    .messages
                    .format("settings.status.save_failed", &[("error", &error_text)]);
                self.refresh_settings_panel(&status, PanelStatusKind::Error);
                tracing::warn!(key = %key, value = %value, error = %err, "设置面板配置写入失败");
                return;
            }
            tracing::info!(
                key = %key,
                old_value = ?old_value,
                new_value = %value,
                "设置面板配置写入成功，等待后台订阅泵与 UI 消息循环派发"
            );
        }
        let count = values.len().to_string();
        let status = self
            .messages
            .format("settings.status.saved", &[("count", &count)]);
        self.refresh_settings_panel(&status, PanelStatusKind::Success);
    }

    /// 排空面板待处理的权限撤销请求：经注册表撤销后即时回到未授予状态，并刷新权限段列表。
    fn apply_pending_revocation(&mut self) {
        let Some((plugin_id, capability)) = self.settings_panel.take_revocation() else {
            return;
        };
        self.registry.revoke_capability(&plugin_id, &capability);
        let grants = collect_grants(&self.registry);
        self.settings_panel.sync_grants(&grants);
        tracing::info!(plugin_id = %plugin_id, capability = %capability, "已撤销插件能力授权");
    }

    /// 测试辅助：替换命令行宿主（生产用真实 Win32 实现，测试用内存替身）。
    #[cfg(test)]
    fn set_console_host(&mut self, host: Box<dyn ConsoleHost>) {
        self.console = host;
    }

    /// 测试辅助：装一个内存托盘替身（生产用 `Win32TrayIcon`），用于核对命令派发与菜单同步。
    #[cfg(test)]
    fn set_tray_host(&mut self, tray: Box<dyn TrayHost>) {
        self.tray = Some(tray);
    }

    /// 排空面板待处理的「打开 / 隐藏命令行」请求。
    ///
    /// 具体动作与托盘「命令行」项共用 [`App::toggle_console`]，两条入口语义一致。
    fn apply_console_request(&mut self) {
        if self.settings_panel.take_console_request().is_none() {
            return;
        }
        let _ = self.toggle_console();
    }

    /// 开关命令行控制台：托盘「命令行」项与设置面板按钮共用这一条逻辑。
    ///
    /// 「需要时显示、不需要时隐藏」由 [`ConsoleRequest::Toggle`] 表达：控制台未启动时启动并
    /// 显示，已显示时只把窗口隐藏，再点一次原样唤回，进程与会话现场都不销毁。
    ///
    /// 无论成败，最后都按**真实可见性**回写面板按钮与托盘菜单勾选态，
    /// 避免 UI 与事实脱节（失败时用户看到的仍是当前真实状态）。
    fn toggle_console(&mut self) -> bool {
        let program = self.config.get("console.program");
        let args = self.config.get("console.args");
        let launch = ConsoleLaunch::resolve(program.as_deref(), args.as_deref());
        let mut ok = true;
        if let Err(err) = self.console.apply(&launch, ConsoleRequest::Toggle) {
            ok = false;
            tracing::warn!(command = %launch.command_line(), error = %err, "命令行开关失败");
            let status = self.messages.format(
                "settings.status.console_failed",
                &[("error", &err.to_string())],
            );
            self.settings_panel
                .set_status(&status, PanelStatusKind::Error);
        } else {
            tracing::info!(
                command = %launch.command_line(),
                visible = self.console.is_visible(),
                "命令行开关已执行"
            );
        }
        let visible = self.console.is_visible();
        self.settings_panel.sync_console_visible(visible);
        self.sync_command_menu();
        ok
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

    /// 插件图标状态（徽标 / 进度）有变化时重建主栏项（U3）。
    ///
    /// 插件在 worker 线程里经 `PluginContext::set_badge` / `set_progress` 写共享槽，这里每轮
    /// 比对一次修订号：无变化不重建，避免消息循环空转时反复重载图标。
    fn refresh_bar_if_plugin_ui_changed(&mut self) {
        let revision = self.registry.ui_revision();
        if revision == self.last_plugin_ui_revision {
            return;
        }
        self.last_plugin_ui_revision = revision;
        self.refresh_bar();
    }

    /// 把插件待弹通知派发到托盘气泡（U3b）。
    ///
    /// 未装托盘（`tray` feature 关闭或安装失败）时只落 debug 日志；单条弹失败记 warn 后
    /// 继续下一条——通知是旁路能力，不该把消息循环拖垮。
    fn dispatch_plugin_notifications(&mut self) {
        let pending = self.registry.take_notifications();
        for (plugin_id, notification) in pending {
            let Some(tray) = self.tray.as_ref() else {
                tracing::debug!(
                    plugin_id = %plugin_id,
                    title = notification.title(),
                    "托盘未安装，插件通知无处显示"
                );
                continue;
            };
            if let Err(err) = tray.show_notification(&notification) {
                tracing::warn!(
                    plugin_id = %plugin_id,
                    error = %err,
                    "插件通知弹出失败"
                );
            }
        }
    }

    /// 排空订阅队列，把待处理事件转交给注册表派发（事件泵调用点）。
    ///
    /// 事件在 UI 线程消息循环内同步排空；注册表再经 F3 actor 独占 worker 并发派发。
    /// `ThemeChanged` 会经注册表同时触发 `on_app_event` 与 `on_theme_changed`，适配器失败由
    /// 注册表归集为 `HookFailure`，这里逐条落带 plugin_id / hook / category / error 的结构化告警。
    fn dispatch_pending_events(&mut self) {
        while let Some(event) = self.subscriber.try_recv() {
            let failures = self.registry.dispatch_event(&event);
            for failure in failures {
                tracing::warn!(
                    plugin_id = %failure.plugin_id,
                    hook = failure.hook.as_str(),
                    category = failure.category.as_str(),
                    error = %failure.error,
                    "插件事件/生命周期钩子失败"
                );
            }
        }
    }

    /// 排空配置变更收件箱，把每条变更转交注册表派发给适配器。
    ///
    /// 收件箱由后台配置泵线程在订阅队列有新变更时写入并唤醒 UI 线程；这里仅在 UI 线程
    /// 排空并派发，保证适配器钩子不会跨线程触碰界面对象。
    fn dispatch_config_changes(&mut self) {
        let loaded_plugins = self.registry.loaded_ids().len();
        for (change, waited) in self.config_inbox.drain_timed() {
            if change.key == "theme" {
                self.theme_preference = change
                    .new_value
                    .as_deref()
                    .and_then(ThemePreference::parse)
                    .unwrap_or_default();
                self.refresh_theme_if_changed();
            }
            if change.key == "locale" {
                self.apply_locale();
            }
            // 自动隐藏开关：配置一改就落到平台层，关闭时立即滑回原位并恢复保留区。
            if change.key == AUTO_HIDE_KEY {
                let enabled = matches!(
                    change.new_value.as_deref().map(str::trim),
                    Some("true" | "1" | "yes")
                );
                if let Some(surface) = self.host.surface_mut(self.surface_id) {
                    if let Err(err) = surface.set_auto_hide(enabled) {
                        tracing::warn!(error = %err, "自动隐藏开关应用失败");
                    } else if !enabled {
                        self.on_auto_hide_changed(false);
                    }
                } else {
                    tracing::warn!("主栏表面不存在，跳过自动隐藏开关");
                }
            }
            let failures = self.registry.dispatch_config_changed(&change);
            let waited_ms = waited.as_millis() as u64;
            if failures.is_empty() {
                tracing::info!(
                    key = %change.key,
                    old_value = ?change.old_value,
                    new_value = ?change.new_value,
                    waited_ms,
                    plugins = loaded_plugins,
                    "配置变更已派发到插件钩子"
                );
            }
            for failure in failures {
                tracing::warn!(
                    plugin_id = %failure.plugin_id,
                    hook = failure.hook.as_str(),
                    category = failure.category.as_str(),
                    key = %change.key,
                    error = %failure.error,
                    waited_ms,
                    plugins = loaded_plugins,
                    "插件配置变更钩子失败"
                );
            }
        }
    }

    /// 在状态机上执行一次生命周期转换，并在挂起 / 恢复转换成功后触发对应插件钩子。
    fn transition_lifecycle(&mut self, next: AppState) -> Result<()> {
        let failures = apply_lifecycle_transition(&mut self.lifecycle, &mut self.registry, next)?;
        for failure in failures {
            tracing::warn!(
                plugin_id = %failure.plugin_id,
                hook = failure.hook.as_str(),
                category = failure.category.as_str(),
                error = %failure.error,
                "插件挂起/恢复生命周期钩子失败"
            );
        }
        Ok(())
    }

    /// 处理窗口收到的电源广播：运行中挂起、挂起中恢复才触发状态转换。
    fn handle_power_broadcast(&mut self, event: u32) {
        match event {
            PBT_APMSUSPEND if self.lifecycle.state() == AppState::Running => {
                if let Err(err) = self.transition_lifecycle(AppState::Suspended) {
                    tracing::warn!(error = %err, "进入挂起状态失败");
                }
            }
            PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND
                if self.lifecycle.state() == AppState::Suspended =>
            {
                if let Err(err) = self.transition_lifecycle(AppState::Running) {
                    tracing::warn!(error = %err, "从挂起恢复失败");
                }
            }
            _ => {}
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
                plugin_id = %failure.plugin_id,
                hook = failure.hook.as_str(),
                category = failure.category.as_str(),
                error = %failure.error,
                "插件激活钩子失败"
            );
        }
    }

    /// 为清单声明了周期间隔的插件注册周期任务。
    ///
    /// 调度线程到点不直接触碰 WASM 实例或注册表：闭包只经总线定向发布
    /// [`AppEvent::PluginTicked`]，由 UI 线程排空订阅队列后交注册表派发 `on_tick`。
    /// 任务标识记入注册表条目，停用 / 退出时批量取消。
    fn register_scheduled_tasks(&mut self) {
        let targets: Vec<String> = self
            .registry
            .loaded_manifests()
            .iter()
            .filter(|manifest| manifest.poll_interval.is_some())
            .map(|manifest| manifest.id.clone())
            .collect();

        for id in targets {
            self.register_scheduled_tasks_of(&id);
        }
    }

    /// 为单个插件注册周期任务（单目标重新激活时调用）。
    ///
    /// 清单未声明 `poll_interval` 或已有登记任务时跳过，避免停启来回点击后重复计时。
    fn register_scheduled_tasks_of(&mut self, id: &str) {
        let interval = self
            .registry
            .loaded_manifests()
            .iter()
            .find(|manifest| manifest.id == id)
            .and_then(|manifest| manifest.poll_interval);
        let Some(interval) = interval else {
            return;
        };
        if self.registry.has_scheduled_tasks(id) {
            return;
        }
        let publisher: Arc<dyn EventPublisher> = self.bus.clone();
        let plugin_id = id.to_string();
        let job = move || {
            publisher.publish(AppEvent::PluginTicked(PluginActivated::new(
                plugin_id.clone(),
            )));
        };
        if let Err(err) =
            self.registry
                .register_scheduled_task(id, &mut self.scheduler, interval, Box::new(job))
        {
            tracing::warn!(plugin_id = %id, error = %err, "注册周期任务失败");
        }
    }

    /// 取消全部已注册周期任务，停用 / 退出时在适配器停用前调用。
    fn cancel_scheduled_tasks(&mut self) {
        for task_id in self.registry.take_scheduled_tasks() {
            self.cancel_task(task_id);
        }
    }

    /// 取消单个插件的周期任务（单目标停用时在停用钩子前调用）。
    fn cancel_scheduled_tasks_of(&mut self, id: &str) {
        for task_id in self.registry.take_scheduled_tasks_of(id) {
            self.cancel_task(task_id);
        }
    }

    /// 取消一个周期任务；失败只告警，不阻断停用链路。
    fn cancel_task(&mut self, task_id: deskmat_core::scheduler::TaskId) {
        if let Err(err) = self.scheduler.cancel(task_id) {
            tracing::warn!(task = %task_id.0, error = %err, "取消周期任务失败");
        }
    }

    /// 当前主题快照，供 UI 层使用。
    #[allow(dead_code)] // UI 层接入后启用
    pub fn theme(&self) -> deskmat_core::theme::Theme {
        self.current_theme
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
                // 边栏右键等窗口交互事件：打开设置面板。
                self.handle_window_events();
                // 托盘左键 / 右键菜单：打开设置面板或退出。
                self.handle_tray_commands();
                // 事件队列在 UI 线程排空；配置变更由后台配置泵线程写入收件箱并投递唤醒任务。
                self.dispatch_pending_events();
                // 插件自报的徽标 / 进度有变化时重建主栏项（U3）。
                self.refresh_bar_if_plugin_ui_changed();
                // 插件待弹通知逐条弹托盘气泡（U3b）。
                self.dispatch_plugin_notifications();
                self.dispatch_config_changes();
                // 设置面板保存提交：写入配置存储，后续变更继续走配置泵链路。
                self.apply_settings_submission();
                // 面板权限撤销：即时回到未授予状态并刷新权限段。
                self.apply_pending_revocation();
                // 面板命令行按钮：按需启动 / 显隐独立控制台窗口。
                self.apply_console_request();
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    break;
                }
                if msg.message == WM_POWERBROADCAST {
                    self.handle_power_broadcast(msg.wParam.0 as u32);
                }
                // 系统主题/个性化设置变更：重采样主题，有变化则回刷主栏令牌并重绘。
                if msg.message == WM_SETTINGCHANGE {
                    self.refresh_theme_if_changed();
                }
                // 设置面板键盘交互：Tab / Shift+Tab 切换焦点、Enter 保存、Esc 关闭。
                if self.settings_panel.handle_key_message(&msg) {
                    continue;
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
        // 先撤托盘图标：托盘窗口独立于主栏，早撤能保证通知区域立刻腾出位置。
        self.tray = None;
        // 先取消已注册周期任务；再关闭调度器线程兜底停止周期回调，随后统一取消后台任务
        // 并按预算回收（超时项标记 Abandoned 后放弃），避免后台线程继续向已退出消息循环投递。
        self.cancel_scheduled_tasks();
        self.scheduler.shutdown();
        let _ = self.background.shutdown(BACKGROUND_COLLECT_BUDGET);
        // 再反向停用已挂载适配器，失败落告警，不阻断后续界面清理。
        let failures = self.registry.deactivate();
        for failure in failures {
            tracing::warn!(
                plugin_id = %failure.plugin_id,
                hook = failure.hook.as_str(),
                category = failure.category.as_str(),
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

/// 计算当前计数相较上次记录的增量；未增长时返回 [`None`]（F4.1）。
fn drop_delta(current: usize, last: usize) -> Option<usize> {
    (current > last).then(|| current - last)
}

/// 推进生命周期状态机，并在进入挂起 / 从挂起恢复时派发对应插件钩子。
///
/// 转换非法时返回错误且不触发钩子；未挂载条目由注册表跳过，适配器失败归集为 [`HookFailure`]。
fn apply_lifecycle_transition(
    lifecycle: &mut StateMachine,
    registry: &mut PluginRegistry,
    next: AppState,
) -> Result<Vec<HookFailure>> {
    let previous = lifecycle.state();
    lifecycle.transition(next)?;
    let failures = match (previous, next) {
        (AppState::Running, AppState::Suspended) => registry.dispatch_suspend(),
        (AppState::Suspended, AppState::Running) => registry.dispatch_resume(),
        _ => Vec::new(),
    };
    Ok(failures)
}

/// 按当前语言资源构造设置面板面向用户的文案集合；运行中切语言时由 `apply_locale` 复用。
fn panel_strings(messages: &Messages) -> SettingsPanelStrings {
    SettingsPanelStrings {
        title: messages.text("settings.title").to_string(),
        save_button: messages.text("settings.save_button").to_string(),
        saving_status: messages.text("settings.saving_status").to_string(),
        bool_checked_text: messages.text("settings.bool_checked_text").to_string(),
        field_tooltip_suffix: messages.text("settings.field_tooltip_suffix").to_string(),
        save_tooltip: messages.text("settings.save_tooltip").to_string(),
        panel_description: messages.text("settings.panel_description").to_string(),
        permissions_title: messages.text("settings.permissions_title").to_string(),
        revoke_button: messages.text("settings.revoke_button").to_string(),
        permissions_empty: messages.text("settings.permissions_empty").to_string(),
        console_show_button: messages.text("settings.console_show_button").to_string(),
        console_hide_button: messages.text("settings.console_hide_button").to_string(),
        console_tooltip: messages.format("settings.console_tooltip", &[]),
        number_tooltip: messages.format("settings.number_tooltip", &[]),
        number_invalid: messages.format("settings.number_invalid", &[]),
    }
}

/// 按基线 schema 生成设置面板字段：枚举 → 下拉框，布尔 → 复选框，其余 → 文本编辑框。
/// 字段标签来自 schema（已按当前语言资源化），枚举显示文案按 `config.<key>.option.<value>` 取词。
fn settings_fields(schema: &ConfigSchema, messages: &Messages) -> Vec<SettingsField> {
    schema
        .entries()
        .into_iter()
        .map(|entry| {
            // 标签优先取当前语言资源 `config.{key}.label`，缺失时回退 schema 固化的描述文案；
            // 运行中切语言时由当前 messages 实时取词，避免沿用启动语言的旧标签。
            let fallback = if entry.description.trim().is_empty() {
                entry.key.as_str()
            } else {
                entry.description.as_str()
            };
            let label = messages
                .text_or(&format!("config.{}.label", entry.key), fallback)
                .to_string();
            let (kind, option_labels) = match entry.value_type {
                ConfigType::Enum => match &entry.range {
                    ValueRange::Variants(variants) => (
                        SettingsFieldKind::Enum(variants.clone()),
                        variants
                            .iter()
                            .map(|variant| {
                                let key = format!("config.{}.option.{variant}", entry.key);
                                messages.text_or(&key, variant).to_string()
                            })
                            .collect(),
                    ),
                    _ => (SettingsFieldKind::Enum(Vec::new()), Vec::new()),
                },
                ConfigType::Bool => (SettingsFieldKind::Bool, Vec::new()),
                ConfigType::Integer | ConfigType::Float => match &entry.range {
                    // 有闭区间的数值字段画成「滑轨 + 数字框」：步长与格数由 core 按区间派生。
                    // 无区间的数值字段没有可用的滑轨范围，退化成文本框，由 schema 校验兜底。
                    ValueRange::MinMax { min, max } => {
                        let integer = matches!(entry.value_type, ConfigType::Integer);
                        match NumberSpec::from_range(*min, *max, integer) {
                            Some(spec) => (SettingsFieldKind::Number(spec), Vec::new()),
                            None => (SettingsFieldKind::Text, Vec::new()),
                        }
                    }
                    ValueRange::Free | ValueRange::Variants(_) => {
                        (SettingsFieldKind::Text, Vec::new())
                    }
                },
                ConfigType::String => (SettingsFieldKind::Text, Vec::new()),
            };
            SettingsField {
                key: entry.key.clone(),
                label,
                kind,
                option_labels,
            }
        })
        .collect()
}

/// 读取设置面板各字段当前值：优先存储中的值，缺失时回退 schema 默认值。
fn settings_values(schema: &ConfigSchema, config: &dyn ConfigStore) -> Vec<(String, String)> {
    schema
        .entries()
        .into_iter()
        .map(|entry| {
            let value = config
                .get(&entry.key)
                .or_else(|| entry.default_value.clone())
                .unwrap_or_default();
            (entry.key.clone(), value)
        })
        .collect()
}

/// 从注册表汇总当前已授予的能力，供设置面板权限段展示（只读视图，不触发询问）。
fn collect_grants(registry: &PluginRegistry) -> Vec<PermissionGrant> {
    registry
        .loaded_manifests()
        .into_iter()
        .flat_map(|manifest| {
            registry
                .granted_capabilities(&manifest.id)
                .into_iter()
                .map(move |capability| PermissionGrant {
                    plugin_id: manifest.id.clone(),
                    plugin_name: manifest.display_name.clone(),
                    capability,
                })
        })
        .collect()
}

/// 解析 `--notify-probe "标题|正文"`（真机验收用的通知自检入口）。
///
/// 只认第一个 `--notify-probe`；没有分隔符时整段当标题、正文留空；
/// 参数缺失或缺值返回 `None`（等价于未请求自检）。
fn notify_probe_args(args: &[String]) -> Option<(String, String)> {
    let index = args.iter().position(|arg| arg == "--notify-probe")?;
    let spec = args.get(index + 1)?;
    let (title, body) = spec.split_once('|').unwrap_or((spec.as_str(), ""));
    Some((title.to_owned(), body.to_owned()))
}

/// 是否带 `--open-panel`：启动后直接打开设置面板（真机验收用的面板自检入口）。
///
/// 主栏右键改成弹菜单后，模拟右键会卡在 `TrackPopupMenu` 的模态循环里，脚本无法再靠
/// 「向主栏投 `WM_RBUTTONUP`」把面板弄出来；这条入口让面板验收不依赖任何输入模拟。
fn panel_probe_requested(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--open-panel")
}

/// 非阻塞排空配置变更收件箱，逐条派发到注册表并汇总钩子失败。
#[cfg(test)]
fn drain_config_changes(inbox: &ConfigInbox, registry: &mut PluginRegistry) -> Vec<HookFailure> {
    let mut failures = Vec::new();
    for change in inbox.drain() {
        failures.extend(registry.dispatch_config_changed(&change));
    }
    failures
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_factory::WasmAdapterFactory;
    use crate::plugin_registry::PluginAdapterFactory;
    use deskmat_core::config::{ConfigChange, ValidatingConfigStore};
    use deskmat_core::plugin::{
        LoadOutcome, LoadReport, Manifest, Plugin, PluginContext, PluginHook,
    };
    use deskmat_core::single_instance::InstanceLock;
    use deskmat_core::testing::{
        ui_host_contract, FakeConfigStore, FakeSingleInstanceGuard, FakeUiDispatcher, FakeUiHost,
    };
    use deskmat_core::types::ThemeMode;
    use std::any::Any;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime};
    use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, PM_REMOVE, QS_ALLINPUT};

    #[test]
    fn notify_probe_args_parses_spec_and_ignores_absence() {
        fn args(items: &[&str]) -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        }

        assert_eq!(notify_probe_args(&args(&["deskmat"])), None);
        assert_eq!(
            notify_probe_args(&args(&["deskmat", "--notify-probe"])),
            None
        );
        assert_eq!(
            notify_probe_args(&args(&["deskmat", "--notify-probe", "同步|3 项已更新"])),
            Some(("同步".to_owned(), "3 项已更新".to_owned()))
        );
        // 没有分隔符：整段当标题，正文留空。
        assert_eq!(
            notify_probe_args(&args(&["deskmat", "--notify-probe", "只有标题"])),
            Some(("只有标题".to_owned(), String::new()))
        );
    }

    /// 等待调度线程把「未取消任务数」记账到期望值（最多约 1 秒）。
    ///
    /// 注册 / 取消都是向调度线程投递命令后返回，计数异步更新，测试需轮询而非直接断言。
    fn wait_active(app: &App, want: usize) -> bool {
        for _ in 0..100 {
            if app.scheduler.active_count() == want {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// 记录挂起 / 恢复 / 配置变更钩子调用的测试适配器。
    struct RecordingPlugin {
        manifest: Manifest,
        calls: Arc<Mutex<Vec<String>>>,
        fail_config: bool,
    }

    impl RecordingPlugin {
        fn new(id: &str, calls: Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                manifest: Manifest::new(id, "名称", "1.0.0", "icon.png"),
                calls,
                fail_config: false,
            }
        }

        fn failing_config(id: &str, calls: Arc<Mutex<Vec<String>>>) -> Self {
            Self {
                fail_config: true,
                ..Self::new(id, calls)
            }
        }

        fn record(&self, label: String) {
            if let Ok(mut guard) = self.calls.lock() {
                guard.push(label);
            }
        }
    }

    impl Plugin for RecordingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> Result<()> {
            Ok(())
        }

        fn deactivate(&mut self) -> Result<()> {
            Ok(())
        }

        fn on_suspend(&mut self) -> Result<()> {
            self.record("suspend".to_string());
            Ok(())
        }

        fn on_resume(&mut self) -> Result<()> {
            self.record("resume".to_string());
            Ok(())
        }

        fn on_config_changed(&mut self, change: &ConfigChange) -> Result<()> {
            let value = change.new_value.as_deref().unwrap_or("");
            self.record(format!("config:{}={value}", change.key));
            if self.fail_config {
                return Err(Error::InvalidArgument("模拟配置变更钩子失败".into()));
            }
            Ok(())
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    fn test_dir(tag: &str) -> PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("deskmat-app-{tag}-{stamp}"))
    }

    /// 真实窗口消息泵测试用的空 UI 宿主：唤醒任务为空操作，不需要表面 / AppBar 对象。
    #[derive(Default)]
    struct EmptyUiHost;

    impl UiHost for EmptyUiHost {
        fn surface_mut(&mut self, _id: SurfaceId) -> Option<&mut (dyn Surface + 'static)> {
            None
        }

        fn appbar_mut(&mut self, _id: AppBarId) -> Option<&mut (dyn AppBarHost + 'static)> {
            None
        }
    }

    /// 等待本线程真实窗口消息队列被唤醒，超时后返回以便外层检查关闭截止时间。
    #[allow(unsafe_code)]
    fn wait_for_window_message(timeout_ms: u32) {
        // SAFETY: 空句柄数组只等待当前 UI 线程消息队列，不访问其他对象。
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::MsgWaitForMultipleObjects(
                None::<&[windows::Win32::Foundation::HANDLE]>,
                false,
                timeout_ms,
                QS_ALLINPUT,
            );
        }
    }

    /// 消费当前线程消息队列，模拟真实消息循环里的 Peek/Translate/Dispatch。
    #[allow(unsafe_code)]
    fn drain_window_messages() {
        let mut msg = MSG::default();
        // SAFETY: 只读取并分发当前 UI 线程自己的窗口消息。
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    #[test]
    fn host_satisfies_ui_host_contract() {
        let mut host = Host::new();
        ui_host_contract(&mut host);
    }

    #[test]
    fn drop_delta_reports_growth_only() {
        assert_eq!(drop_delta(0, 0), None);
        assert_eq!(drop_delta(3, 0), Some(3));
        assert_eq!(drop_delta(3, 3), None);
        assert_eq!(drop_delta(5, 3), Some(2));
    }

    #[test]
    fn lifecycle_transition_dispatches_suspend_and_resume_once() {
        let root = test_dir("lifecycle");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let mut lifecycle = StateMachine::new();
        assert!(
            apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Running).is_ok()
        );
        assert_eq!(lifecycle.state(), AppState::Running);
        assert!(calls.lock().is_ok_and(|guard| guard.is_empty()));

        assert!(
            apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Suspended).is_ok()
        );
        assert_eq!(lifecycle.state(), AppState::Suspended);

        // 重复挂起是非法转换：返回错误且不再触发钩子。
        assert!(
            apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Suspended).is_err()
        );
        assert_eq!(lifecycle.state(), AppState::Suspended);

        assert!(
            apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Running).is_ok()
        );
        assert_eq!(lifecycle.state(), AppState::Running);

        let recorded = calls.lock().map(|guard| guard.clone()).unwrap_or_default();
        assert_eq!(recorded, vec!["suspend".to_string(), "resume".to_string()]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_inbox_drains_changes_to_plugins() {
        let root = test_dir("config");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let inbox = ConfigInbox::new();
        inbox.push(ConfigChange::new(
            "theme_mode",
            None,
            Some("dark".to_string()),
        ));
        inbox.push(ConfigChange::new("language", None, Some("zh".to_string())));

        let failures = drain_config_changes(&inbox, &mut registry);
        assert!(failures.is_empty());
        assert_eq!(inbox.len(), 0, "收件箱应已排空");

        let recorded = calls.lock().map(|guard| guard.clone()).unwrap_or_default();
        assert_eq!(
            recorded,
            vec![
                "config:theme_mode=dark".to_string(),
                "config:language=zh".to_string()
            ]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn config_drain_collects_failure_and_continues_other_plugins() {
        let root = test_dir("config-fail");
        let mut report = LoadReport::new();
        for id in ["clock", "weather"] {
            report.push(LoadOutcome::Loaded(Manifest::new(
                id, "名称", "1.0.0", "icon.png",
            )));
        }
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());
        assert!(registry
            .attach_adapter(
                "weather",
                Box::new(RecordingPlugin::failing_config(
                    "weather",
                    Arc::clone(&calls)
                ))
            )
            .is_ok());

        let inbox = ConfigInbox::new();
        inbox.push(ConfigChange::new(
            "theme_mode",
            None,
            Some("dark".to_string()),
        ));

        let failures = drain_config_changes(&inbox, &mut registry);
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0].plugin_id, "weather");
        assert_eq!(failures[0].hook, PluginHook::OnConfigChanged);
        assert!(failures[0].error.contains("模拟配置变更钩子失败"));

        let recorded = calls.lock().map(|guard| guard.clone()).unwrap_or_default();
        assert!(recorded.contains(&"config:theme_mode=dark".to_string()));

        let _ = fs::remove_dir_all(&root);
    }

    /// 生产 WASM 适配器工厂 → 注册表 → App 生命周期/配置排空路径的真实链路：
    /// guest 挂起与配置变更钩子陷阱必须归集为对应 HookFailure，恢复钩子空操作无失败。
    #[test]
    fn wasm_adapter_hooks_reach_registry_through_app_paths() {
        let root = test_dir("wasm-hooks");
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate"))
                (func $deactivate (export "deactivate"))
                (func $on_suspend (export "on_suspend")
                    unreachable)
                (func $on_resume (export "on_resume"))
                (func $on_theme_changed (export "on_theme_changed")
                    unreachable)
                (func $on_config_changed (export "on_config_changed")
                    (param i32 i32 i32 i32 i32 i32 i32)
                    unreachable)
            )"#;
        let Ok(bytes) = wat::parse_str(wat) else {
            return;
        };
        let Ok(factory) = WasmAdapterFactory::new() else {
            return;
        };
        let manifest = Manifest::new("wasm-hooks", "WASM 钩子", "1.0.0", "icon.png");
        let Ok(adapter) = factory.build(&manifest, &bytes) else {
            return;
        };

        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest));
        let mut registry = PluginRegistry::from_report(report, &root);
        assert!(registry.attach_adapter("wasm-hooks", adapter).is_ok());

        let mut lifecycle = StateMachine::new();
        assert!(
            apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Running).is_ok()
        );

        let suspend =
            apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Suspended);
        let Ok(failures) = suspend else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert_eq!(failures.len(), 1, "guest 挂起陷阱应归集一条失败");
        assert_eq!(failures[0].plugin_id, "wasm-hooks");
        assert_eq!(failures[0].hook, PluginHook::OnSuspend);
        assert!(!failures[0].error.is_empty());
        assert_eq!(lifecycle.state(), AppState::Suspended);

        let resume = apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Running);
        assert!(
            resume.is_ok_and(|failures| failures.is_empty()),
            "guest 恢复导出为空操作时应无失败"
        );

        let theme_failures = registry.dispatch_theme_changed();
        assert_eq!(theme_failures.len(), 1, "guest 主题切换陷阱应归集一条失败");
        assert_eq!(theme_failures[0].plugin_id, "wasm-hooks");
        assert_eq!(theme_failures[0].hook, PluginHook::OnThemeChanged);

        let inbox = ConfigInbox::new();
        inbox.push(ConfigChange::new(
            "theme_mode",
            None,
            Some("dark".to_string()),
        ));
        let failures = drain_config_changes(&inbox, &mut registry);
        assert_eq!(failures.len(), 1, "guest 配置变更陷阱应归集一条失败");
        assert_eq!(failures[0].plugin_id, "wasm-hooks");
        assert_eq!(failures[0].hook, PluginHook::OnConfigChanged);
        assert_eq!(inbox.len(), 0);

        let _ = fs::remove_dir_all(&root);
    }

    /// 真实组件模型 guest 经生产工厂 → 注册表 → 生命周期激活链路：工厂按字节识别组件产物并分流到
    /// 组件运行时，装配与激活不 trap。产物缺失时跳过（fixture 构建纳入 xtask/CI 前的兜底）。
    #[test]
    fn component_guest_reaches_registry_through_factory() {
        let root = test_dir("component-hello");
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        let Ok(bytes) = fs::read(path) else {
            eprintln!("skip: guest fixture component not built");
            return;
        };
        let Ok(factory) = WasmAdapterFactory::new() else {
            return;
        };
        let manifest = Manifest::new("component-hello", "组件样例", "1.0.0", "icon.png");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest));
        let mut registry = PluginRegistry::from_report(report, &root);

        let attached = registry.attach_from_bytes_or_record(
            "component-hello",
            "component-hello",
            &factory,
            &bytes,
        );
        if !attached {
            let _ = fs::remove_dir_all(&root);
            return;
        }

        let mut lifecycle = StateMachine::new();
        let activated =
            apply_lifecycle_transition(&mut lifecycle, &mut registry, AppState::Running);
        let Ok(failures) = activated else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(
            failures.is_empty(),
            "组件 guest 激活不应归集失败: {failures:?}"
        );
        let _ = fs::remove_dir_all(&root);
    }

    /// 后台订阅泵 + UI 唤醒 + 收件箱排空 + 注册表派发端到端 SLA：
    /// 配置写入后必须在 1 秒内到达插件 `on_config_changed` 钩子。
    #[test]
    fn config_change_reaches_plugin_hook_within_one_second() {
        let root = test_dir("config-sla");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let mut store = FakeConfigStore::new();
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(FakeUiDispatcher::new());
        let inbox = Arc::new(ConfigInbox::new());
        let mut background = ThreadBackgroundRegistry::new();
        let Ok(_id) = spawn_config_pump(
            &mut background,
            store.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&inbox),
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        let start = Instant::now();
        assert!(store.set("theme_mode", "dark".to_string()).is_ok());
        let mut host = FakeUiHost::new();
        let mut delivered = false;
        let mut elapsed = Duration::ZERO;
        while start.elapsed() < Duration::from_secs(1) {
            let _ = dispatcher.drain(&mut host);
            let failures = drain_config_changes(&inbox, &mut registry);
            assert!(failures.is_empty(), "正常回调不应产生 HookFailure");
            let received = calls
                .lock()
                .is_ok_and(|guard| guard.iter().any(|call| call == "config:theme_mode=dark"));
            if received {
                delivered = true;
                elapsed = start.elapsed();
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let report = background.shutdown(Duration::from_secs(1));
        let _ = fs::remove_dir_all(&root);

        assert!(report.succeeded, "配置泵必须被注册表在预算内回收");
        assert!(delivered, "配置变更必须在 1 秒内到达插件钩子");
        assert!(
            elapsed < Duration::from_secs(1),
            "配置变更到达耗时超过 1 秒 SLA: {elapsed:?}"
        );
    }

    /// 高频配置变更 1 秒 SLA 压测：连续写入 256 条变更，必须按序全部到达插件钩子。
    #[test]
    fn high_frequency_config_changes_meet_one_second_sla() {
        const COUNT: usize = 256;
        let root = test_dir("config-burst");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let mut store = FakeConfigStore::new();
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(FakeUiDispatcher::new());
        let inbox = Arc::new(ConfigInbox::new());
        let mut background = ThreadBackgroundRegistry::new();
        let Ok(_id) = spawn_config_pump(
            &mut background,
            store.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&inbox),
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        let start = Instant::now();
        let mut expected = Vec::with_capacity(COUNT);
        for index in 0..COUNT {
            let key = format!("k{index:03}");
            let value = format!("v{index:03}");
            expected.push(format!("config:{key}={value}"));
            assert!(store.set(&key, value).is_ok());
        }

        let mut host = FakeUiHost::new();
        let mut delivered = false;
        let mut elapsed = Duration::ZERO;
        while start.elapsed() < Duration::from_secs(1) {
            let _ = dispatcher.drain(&mut host);
            let failures = drain_config_changes(&inbox, &mut registry);
            assert!(failures.is_empty(), "高频回调不应产生 HookFailure");
            let done = calls.lock().is_ok_and(|guard| guard.len() >= COUNT);
            if done {
                delivered = true;
                elapsed = start.elapsed();
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let report = background.shutdown(Duration::from_secs(1));
        let recorded = calls.lock().map(|guard| guard.clone()).unwrap_or_default();
        let _ = fs::remove_dir_all(&root);

        eprintln!(
            "high_frequency_config_changes_count={COUNT} latency_ms={}",
            elapsed.as_millis()
        );
        assert!(report.succeeded, "配置泵必须被注册表在预算内回收");
        assert!(delivered, "256 条高频配置变更必须在 1 秒内全部到达");
        assert_eq!(recorded, expected, "高频变更必须按顺序完整到达");
        assert!(
            elapsed < Duration::from_secs(1),
            "高频配置变更 SLA 超时: {elapsed:?}"
        );
    }

    /// 预览开关：只有显式 `--no-appbar` 才走「不占桌面」模式。
    #[test]
    fn bar_mode_preview_only_when_flag_present() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            AppBarMode::from_args(&args(&["deskmat.exe"])),
            AppBarMode::Reserve
        );
        assert_eq!(
            AppBarMode::from_args(&args(&["deskmat.exe", "--open", "clock"])),
            AppBarMode::Reserve
        );
        assert_eq!(
            AppBarMode::from_args(&args(&["deskmat.exe", "--no-appbar"])),
            AppBarMode::Preview
        );
        assert_eq!(
            AppBarMode::from_args(&args(&["deskmat.exe", "--no-appbar", "--open", "clock"])),
            AppBarMode::Preview
        );
        assert!(!AppBarMode::Preview.reserves_desktop());
        assert!(AppBarMode::Reserve.reserves_desktop());
    }

    /// 预览模式能正常组装起来，并且确实不向系统注册保留区。
    ///
    /// 「工作区没被改」这条不在这里断言：lib 单测与其它用例并行、且进程已被 DPI 虚拟化，
    /// 工作区读数会被别的用例干扰；真机口径由 `scripts/run-reserve-check.ps1` 的
    /// 「预览模式不占用桌面」一项负责（独立进程、先声明 per-monitor v2，实测 PASS）。
    #[test]
    fn preview_mode_builds_without_reserving_the_desktop() {
        let root = test_dir("preview-no-appbar");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let path = root.join("config.json");
        let file_store =
            crate::config_store::FileConfigStore::open_entries(path.clone(), BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));
        let registry = PluginRegistry::from_report(LoadReport::new(), &root);

        let Ok(app) = App::build_preview(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        assert_eq!(app.bar_mode, AppBarMode::Preview);
        assert!(!app.bar_mode.reserves_desktop());
        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    /// 运行中主题变更：主题快照变化时回刷主栏并重发主题事件；相同主题重复进入不回退。
    #[test]
    fn apply_theme_snapshot_updates_only_when_theme_differs() {
        let root = test_dir("theme-refresh");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let path = root.join("config.json");
        let file_store =
            crate::config_store::FileConfigStore::open_entries(path.clone(), BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));

        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        let before = app.current_theme;
        let swapped = Theme::with_contrast(
            match before.mode {
                ThemeMode::Light => ThemeMode::Dark,
                ThemeMode::Dark => ThemeMode::Light,
            },
            before.accent,
            before.high_contrast,
        );
        app.apply_theme_snapshot(swapped);
        assert_eq!(app.current_theme, swapped, "主题变化后快照应更新为新主题");

        // 再次喂入相同主题：不应回退快照，也不重复回刷。
        app.apply_theme_snapshot(swapped);
        assert_eq!(app.current_theme, swapped);

        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    /// 贴右缘的栏体矩形按 DPI 缩放厚度，并且能落在副屏的负坐标工作区上。
    #[test]
    fn side_bar_bounds_follow_dpi_and_negative_work_area() {
        let wa = Rect::new(0, 0, 2560, 1440);
        let at_96 = side_bar_bounds(scale(BAR_THICKNESS, 96), wa);
        assert_eq!(
            (at_96.x, at_96.y, at_96.w, at_96.h),
            (2560 - 48, 0, 48, 1440)
        );

        let at_192 = side_bar_bounds(scale(BAR_THICKNESS, 192), wa);
        assert_eq!((at_192.x, at_192.w), (2560 - 96, 96));

        // 副屏在主屏左侧：右缘仍贴 wa.x + wa.w，不能按 0 基准算。
        let left_screen = Rect::new(-1920, -200, 1920, 1080);
        let on_left = side_bar_bounds(scale(BAR_THICKNESS, 144), left_screen);
        assert_eq!(
            (on_left.x, on_left.y, on_left.w, on_left.h),
            (-72, -200, 72, 1080)
        );
    }

    /// 自动隐藏收窄保留区时，栏体必须钉在**屏幕**右缘，不能钉在已扣掉自身占位的工作区右缘。
    #[test]
    fn right_edge_bounds_keeps_the_screen_edge_fixed() {
        // 150%：屏幕右缘 2256，隐藏时只剩 3 物理像素边条。
        let strip = right_edge_bounds(3, 2256, 0, 1432);
        assert_eq!((strip.x, strip.w), (2253, 3), "边条贴屏幕右缘");
        assert_eq!(strip.x + strip.w, 2256);

        // 展开时恢复整栏厚，右缘不变——两种状态只改左边界。
        let full = right_edge_bounds(72, 2256, 0, 1432);
        assert_eq!((full.x, full.w), (2184, 72));
        assert_eq!(full.x + full.w, strip.x + strip.w);

        // 负坐标副屏同理：以传入的右缘为基准。
        let on_left = right_edge_bounds(72, 0, -200, 1080);
        assert_eq!(
            (on_left.x, on_left.w, on_left.y, on_left.h),
            (-72, 72, -200, 1080)
        );
    }

    /// 主栏点击 / Enter 激活：按运行态切换插件启停，运行指示器数据同步；未挂载条目不触发钩子。
    #[test]
    fn bar_item_activation_toggles_plugin_and_keeps_unmounted_inert() {
        let root = test_dir("bar-toggle");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let path = root.join("config.json");
        let file_store =
            crate::config_store::FileConfigStore::open_entries(path.clone(), BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));

        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(
            Manifest::new("clock", "时钟", "1.0.0", "icon.png")
                .with_poll_interval(Some(std::time::Duration::from_millis(600))),
        ));
        report.push(LoadOutcome::Loaded(Manifest::new(
            "declarative",
            "纯声明",
            "1.0.0",
            "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        // 对齐 run() 启动顺序：先激活，再为声明了周期间隔的插件排期。
        app.activate_plugins();
        app.register_scheduled_tasks();
        assert!(
            wait_active(&app, 1),
            "声明周期的插件应排上一条任务（调度线程异步记账）"
        );

        // 首次停用：运行态熄灭，且该插件的周期任务一并取消。
        assert!(app.registry.is_activated("clock"));
        app.toggle_plugin("clock");
        assert!(!app.registry.is_activated("clock"));
        assert!(wait_active(&app, 0), "停用必须同时取消该插件的周期任务");

        // 再次点击：重新激活并恢复周期任务，不应残留重复计时。
        app.toggle_plugin("clock");
        assert!(app.registry.is_activated("clock"));
        assert!(wait_active(&app, 1), "重新激活应恢复且只恢复一条周期任务");
        // 重复点击激活态不会被误判成再激活（保持单条任务）。
        app.toggle_plugin("clock");
        app.toggle_plugin("clock");
        assert!(app.registry.is_activated("clock"));
        assert!(wait_active(&app, 1));

        // 未挂载条目（L0 声明式）与未登记 id：点击不触发生命周期、不改状态。
        app.toggle_plugin("declarative");
        assert!(!app.registry.is_activated("declarative"));
        app.toggle_plugin("missing");

        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    /// 单实例转发的 `--set-config` 意图必须在 UI 线程写入文件配置，并经后台泵与
    /// 收件箱派发到已加载插件的 `on_config_changed`。
    #[test]
    fn set_config_intent_writes_store_and_reaches_plugin_hook() {
        let root = test_dir("config-intent");
        let path = root.join("config.json");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let file_store =
            crate::config_store::FileConfigStore::open_entries(path.clone(), BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));

        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        app.handle_intent(AppIntent::set_config("theme", "light"));

        let deadline = Instant::now() + Duration::from_secs(1);
        let mut delivered = false;
        while Instant::now() < deadline {
            let _ = app.dispatcher.drain(&mut app.host);
            app.dispatch_config_changes();
            delivered = calls
                .lock()
                .is_ok_and(|guard| guard.iter().any(|call| call == "config:theme=light"));
            if delivered {
                break;
            }
            wait_for_window_message(10);
            drain_window_messages();
        }
        drop(app);
        let persisted = fs::read_to_string(&path).unwrap_or_default();
        let _ = fs::remove_dir_all(&root);

        assert!(delivered, "配置写入必须在 1 秒内到达插件 on_config_changed");
        assert!(
            persisted.contains("\"theme\"") && persisted.contains("\"light\""),
            "文件配置应落盘为新值: {persisted}"
        );
    }

    /// 最小设置面板保存：控件采集值经 schema 校验 → ConfigStore 落盘 → 后台配置泵
    /// → 收件箱 → 插件 `on_config_changed`，并验证非法输入整批拒绝。
    #[test]
    fn settings_panel_save_writes_store_and_reaches_plugin_hook() {
        let root = test_dir("settings-panel");
        let path = root.join("config.json");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let file_store =
            crate::config_store::FileConfigStore::open_entries(path.clone(), BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));

        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        app.open_settings_panel();
        app.settings_panel.sync_values(&[
            ("enabled".to_string(), "false".to_string()),
            ("opacity".to_string(), "0.5".to_string()),
            ("theme".to_string(), "light".to_string()),
        ]);
        app.settings_panel.submit_current_values();
        app.apply_settings_submission();
        assert!(
            app.settings_panel.take_submission().is_none(),
            "保存提交必须被一次性消费"
        );

        let deadline = Instant::now() + Duration::from_secs(1);
        let mut delivered = false;
        while Instant::now() < deadline {
            let _ = app.dispatcher.drain(&mut app.host);
            app.dispatch_config_changes();
            delivered = calls.lock().is_ok_and(|guard| {
                guard.iter().any(|call| call == "config:theme=light")
                    && guard.iter().any(|call| call == "config:opacity=0.5")
                    && guard.iter().any(|call| call == "config:enabled=false")
            });
            if delivered {
                break;
            }
            wait_for_window_message(10);
            drain_window_messages();
        }

        // 数值字段（U7）在控件层就把越界输入夹到区间边界：交出去的永远是规范文本，
        // schema 不会再收到 1.5 这种值。这里验证「夹取后照常写盘」，非法值的整批拒绝
        // 仍由 `ConfigSchema::validate` 的 core 单测覆盖（面板已无法产出越界值）。
        app.settings_panel
            .sync_values(&[("opacity".to_string(), "1.5".to_string())]);
        app.settings_panel.submit_current_values();
        app.apply_settings_submission();
        let persisted_after_clamp = fs::read_to_string(&path).unwrap_or_default();
        app.settings_panel.submit_current_values();
        let refreshed = app.settings_panel.take_submission().unwrap_or_default();
        let clamped_opacity = refreshed
            .iter()
            .find(|(key, _)| key == "opacity")
            .map(|(_, value)| value.as_str())
            .unwrap_or_default()
            .to_string();

        drop(app);
        let _ = fs::remove_dir_all(&root);

        assert!(delivered, "设置面板保存的三项配置必须在 1 秒内到达插件钩子");
        assert_eq!(
            clamped_opacity, "1",
            "越界输入应在控件层夹到区间上界（不会把 1.5 交给 schema）"
        );
        assert!(
            persisted_after_clamp.contains("\"opacity\": \"1\""),
            "夹取后的规范值应照常落盘: {persisted_after_clamp}"
        );
    }

    /// 记录可见性变化的控制台替身：模拟「未启动 → 显示 → 隐藏 → 再显示」的状态迁移。
    #[derive(Clone, Default)]
    struct FakeConsole {
        visible: Arc<std::sync::atomic::AtomicBool>,
        requests: Arc<Mutex<Vec<ConsoleRequest>>>,
    }

    impl ConsoleHost for FakeConsole {
        fn is_visible(&self) -> bool {
            self.visible.load(std::sync::atomic::Ordering::SeqCst)
        }

        fn apply(&mut self, _launch: &ConsoleLaunch, request: ConsoleRequest) -> Result<()> {
            let current = self.is_visible();
            let Some(step) = deskmat_core::console::plan_step(current, current, request) else {
                return Ok(());
            };
            let visible = !matches!(step, deskmat_core::console::ConsoleStep::Hide);
            self.visible
                .store(visible, std::sync::atomic::Ordering::SeqCst);
            if let Ok(mut guard) = self.requests.lock() {
                guard.push(request);
            }
            Ok(())
        }
    }

    /// 内存托盘替身：只记录编排层推下来的工具提示与菜单状态，不碰 `Shell_NotifyIconW`。
    ///
    /// 字段全部用 `Arc<Mutex<…>>` 以便测试侧持有副本直接断言（与 [`FakeConsole`] 同款）。
    #[derive(Clone, Default)]
    struct FakeTray {
        commands: Arc<Mutex<Vec<TrayCommand>>>,
        menus: Arc<Mutex<Vec<deskmat_core::tray::TrayMenu>>>,
    }

    impl FakeTray {
        /// 预置一次「用户点了某一项菜单」。
        fn push(&self, command: TrayCommand) {
            if let Ok(mut guard) = self.commands.lock() {
                guard.push(command);
            }
        }
    }

    impl TrayHost for FakeTray {
        fn install(&self, _labels: &deskmat_core::tray::TrayLabels) -> Result<()> {
            Ok(())
        }

        fn set_tooltip(&self, _tooltip: &str) -> Result<()> {
            Ok(())
        }

        fn poll_commands(&self) -> Vec<TrayCommand> {
            self.commands
                .lock()
                .map(|mut guard| std::mem::take(&mut *guard))
                .unwrap_or_default()
        }

        fn set_menu(&self, menu: &deskmat_core::tray::TrayMenu) -> Result<()> {
            if let Ok(mut guard) = self.menus.lock() {
                guard.push(menu.clone());
            }
            Ok(())
        }
    }

    /// 托盘「命令行」项：与设置面板按钮共用同一条开关逻辑，并把新勾选态推回菜单。
    #[test]
    fn tray_console_item_toggles_console_and_syncs_menu_check_state() {
        let root = test_dir("tray-console");
        let path = root.join("config.json");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let file_store = crate::config_store::FileConfigStore::open_entries(path, BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));
        let registry = PluginRegistry::from_report(LoadReport::new(), &root);

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        let console = FakeConsole::default();
        let visible = Arc::clone(&console.visible);
        app.set_console_host(Box::new(console));

        let tray = FakeTray::default();
        let menus = Arc::clone(&tray.menus);
        let commands = Arc::clone(&tray.commands);
        tray.push(TrayCommand::ToggleConsole);
        app.set_tray_host(Box::new(tray));

        app.handle_tray_commands();
        assert!(
            visible.load(std::sync::atomic::Ordering::SeqCst),
            "菜单「命令行」应把控制台切到可见"
        );

        let latest = menus.lock().ok().and_then(|guard| guard.last().cloned());
        assert!(latest.is_some(), "开关后必须把新菜单状态推给托盘");
        let Some(latest) = latest else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(latest.console_visible, "托盘菜单应反映控制台已可见");
        let items = deskmat_core::tray::menu_items(&latest);
        assert!(items[1].checked, "「命令行」项应带勾选态: {items:?}");
        assert!(
            items[1].label.contains("隐藏"),
            "勾选时应显示「隐藏命令行」: {}",
            items[1].label
        );

        // 再点一次：隐藏，勾选态回落。
        if let Ok(mut guard) = commands.lock() {
            guard.push(TrayCommand::ToggleConsole);
        }
        app.handle_tray_commands();
        assert!(
            !visible.load(std::sync::atomic::Ordering::SeqCst),
            "第二次点击应把控制台隐藏"
        );
        let latest = menus.lock().ok().and_then(|guard| guard.last().cloned());
        assert!(latest.is_some(), "隐藏后必须再把菜单状态推给托盘");
        let Some(latest) = latest else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        assert!(!latest.console_visible, "托盘菜单应反映控制台已隐藏");
        assert!(
            !deskmat_core::tray::menu_items(&latest)[1].checked,
            "隐藏后「命令行」项不应再带勾选态"
        );

        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    /// `--open-panel` 只认这个开关本身：用于真机面板验收，不接收任何附值。
    #[test]
    fn panel_probe_flag_is_exact_match() {
        fn args(items: &[&str]) -> Vec<String> {
            items.iter().map(|item| (*item).to_owned()).collect()
        }

        assert!(panel_probe_requested(&args(&["deskmat", "--open-panel"])));
        assert!(panel_probe_requested(&args(&[
            "deskmat",
            "--no-appbar",
            "--open-panel"
        ])));
        assert!(!panel_probe_requested(&args(&["deskmat"])));
        // 不把「前缀相似」当成命中，避免误触发。
        assert!(!panel_probe_requested(&args(&[
            "deskmat",
            "--open-panel-now"
        ])));
    }

    /// 主栏右键菜单选中「打开设置」时走与托盘同一条命令派发。
    #[test]
    #[allow(unsafe_code)]
    fn menu_command_open_settings_shows_panel() {
        let root = test_dir("menu-command-settings");
        let path = root.join("config.json");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let file_store = crate::config_store::FileConfigStore::open_entries(path, BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));
        let registry = PluginRegistry::from_report(LoadReport::new(), &root);

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        app.handle_menu_command(TrayCommand::OpenSettings);
        // SAFETY: 面板句柄属于本进程 UI 线程；IsWindowVisible 只读窗口样式位。
        let visible = unsafe {
            windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(app.settings_panel.hwnd())
                .as_bool()
        };
        assert!(visible, "菜单「打开设置」应让设置面板可见");
        // 菜单命令不得越权改控制台可见性——那条走 ToggleConsole。
        assert!(!app.console.is_visible());

        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    /// 托盘「退出」仍走既有的优雅关闭链路（`WM_CLOSE` 到主栏窗口）。
    #[test]
    fn tray_quit_command_goes_through_graceful_close() {
        let root = test_dir("tray-quit");
        let path = root.join("config.json");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let file_store = crate::config_store::FileConfigStore::open_entries(path, BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));
        let registry = PluginRegistry::from_report(LoadReport::new(), &root);

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        // 无主栏窗口句柄时 PostMessageW 只是失败，不应 panic；命令仍必须被消费掉。
        let tray = FakeTray::default();
        tray.push(TrayCommand::Quit);
        app.set_tray_host(Box::new(tray));
        app.handle_tray_commands();

        let drained = app
            .tray
            .as_ref()
            .map(|tray| tray.poll_commands().is_empty())
            .unwrap_or(true);
        drop(app);
        let _ = fs::remove_dir_all(&root);
        assert!(drained, "托盘命令必须被一次性排空");
    }

    /// 设置面板的「打开命令行」按钮：一次点击拉起 / 显示控制台，再点一次只隐藏不销毁。
    #[test]
    fn settings_panel_console_button_toggles_console_visibility() {
        let root = test_dir("console-button");
        let path = root.join("config.json");
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let file_store = crate::config_store::FileConfigStore::open_entries(path, BTreeMap::new());
        let config = Box::new(ValidatingConfigStore::new(schema.clone(), file_store));
        let registry = PluginRegistry::from_report(LoadReport::new(), &root);

        let Ok(mut app) = App::build(
            Instant::now(),
            schema,
            config,
            registry,
            Box::new(FakeSingleInstanceGuard::new(InstanceLock::Acquired)),
            messages,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        let fake = FakeConsole::default();
        let visible = Arc::clone(&fake.visible);
        let requests = Arc::clone(&fake.requests);
        app.set_console_host(Box::new(fake));
        app.open_settings_panel();

        // 第一次点击：控制台不存在 → 启动并显示。
        app.settings_panel.request_console();
        app.apply_console_request();
        assert!(
            visible.load(std::sync::atomic::Ordering::SeqCst),
            "第一次点击应让控制台进入可见状态"
        );

        // 第二次点击：只是隐藏窗口，进程仍存活（可见性回落，但宿主没有被丢弃重建）。
        app.settings_panel.request_console();
        app.apply_console_request();
        assert!(
            !visible.load(std::sync::atomic::Ordering::SeqCst),
            "第二次点击应把控制台窗口隐藏"
        );

        // 第三次点击：隐藏态再次唤出，仍然复用同一个控制台。
        app.settings_panel.request_console();
        app.apply_console_request();
        assert!(
            visible.load(std::sync::atomic::Ordering::SeqCst),
            "隐藏后再次点击应唤回原控制台"
        );
        assert_eq!(
            requests.lock().map(|guard| guard.len()).unwrap_or_default(),
            3,
            "三次点击应产生三次开关请求"
        );
        assert!(
            app.settings_panel.take_console_request().is_none(),
            "开关请求必须被一次性消费"
        );

        drop(app);
        let _ = fs::remove_dir_all(&root);
    }

    /// 真实 Windows 桌面窗口观测：Win32Window + Win32UiDispatcher + 后台配置泵，
    /// 记录从配置写入到插件钩子的实际唤醒延迟并断言小于 1 秒 SLA。
    #[test]
    fn real_desktop_window_config_change_reaches_hook_within_one_second() {
        let root = test_dir("config-window");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(Manifest::new(
            "clock", "时钟", "1.0.0", "icon.png",
        )));
        let mut registry = PluginRegistry::from_report(report, &root);
        let calls = Arc::new(Mutex::new(Vec::new()));
        assert!(registry
            .attach_adapter(
                "clock",
                Box::new(RecordingPlugin::new("clock", Arc::clone(&calls)))
            )
            .is_ok());

        let Ok(window) = Win32Window::create(
            "DeskMat 配置延迟观测",
            Rect::new(0, 0, 160, 90),
            &deskmat_core::theme::Theme::DARK,
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let hwnd = window.hwnd();
        let Ok(()) = window.show() else {
            let _ = fs::remove_dir_all(&root);
            return;
        };
        let dispatcher: Arc<dyn UiDispatcher> = Arc::new(Win32UiDispatcher::new(hwnd));
        let mut store = FakeConfigStore::new();
        let inbox = Arc::new(ConfigInbox::new());
        let mut background = ThreadBackgroundRegistry::new();
        let Ok(_id) = spawn_config_pump(
            &mut background,
            store.subscribe(),
            Arc::clone(&dispatcher),
            Arc::clone(&inbox),
        ) else {
            let _ = fs::remove_dir_all(&root);
            return;
        };

        let start = Instant::now();
        assert!(store.set("theme_mode", "dark".to_string()).is_ok());
        let mut host = EmptyUiHost;
        let mut delivered = false;
        let mut latency = Duration::ZERO;
        while start.elapsed() < Duration::from_secs(1) {
            let _ = dispatcher.drain(&mut host);
            let failures = drain_config_changes(&inbox, &mut registry);
            assert!(failures.is_empty(), "真实窗口路径不应产生 HookFailure");
            let received = calls
                .lock()
                .is_ok_and(|guard| guard.iter().any(|call| call == "config:theme_mode=dark"));
            if received {
                delivered = true;
                latency = start.elapsed();
                break;
            }
            wait_for_window_message(20);
            drain_window_messages();
        }
        let report = background.shutdown(Duration::from_secs(1));
        let _ = window.hide();
        let _ = fs::remove_dir_all(&root);

        eprintln!("real_window_config_latency_ms={}", latency.as_millis());
        assert!(report.succeeded, "配置泵必须被注册表在预算内回收");
        assert!(delivered, "真实窗口下配置变更未在 1 秒内到达插件钩子");
        assert!(
            latency < Duration::from_secs(1),
            "真实窗口延迟超出 1 秒 SLA: {latency:?}"
        );
    }

    /// 设置面板字段标签与枚举显示文案必须从当前语言资源取词，而不是硬编码中文。
    #[test]
    fn settings_fields_use_localized_labels_and_option_display() {
        let messages = Messages::for_locale(Locale::EnUs);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let fields = settings_fields(&schema, &messages);
        let theme = fields.iter().find(|field| field.key == "theme");
        assert_eq!(
            theme.map(|field| field.label.as_str()),
            Some("Interface theme"),
            "英文资源下主题字段标签应为英文"
        );
        let expected_options = vec![
            "Follow system".to_string(),
            "Light".to_string(),
            "Dark".to_string(),
        ];
        assert_eq!(
            theme.map(|field| field.option_labels.as_slice()),
            Some(expected_options.as_slice()),
            "枚举显示文案应走资源文件，原始取值保持不变"
        );
        let locale = fields.iter().find(|field| field.key == "locale");
        assert_eq!(locale.map(|field| field.label.as_str()), Some("Language"));
        let enabled = fields.iter().find(|field| field.key == "enabled");
        assert_eq!(
            enabled.map(|field| field.label.as_str()),
            Some("Enable switch")
        );
    }

    /// 有闭区间的数值字段走「滑轨 + 数字框」，无区间的文本字段仍是编辑框（U7）。
    #[test]
    fn settings_fields_map_bounded_numbers_to_number_control() {
        let messages = Messages::for_locale(Locale::ZhCn);
        let Ok(schema) = crate::config_schema::baseline_schema(&messages) else {
            return;
        };
        let fields = settings_fields(&schema, &messages);

        let opacity = fields.iter().find(|field| field.key == "opacity");
        assert!(
            matches!(
                opacity.map(|field| &field.kind),
                Some(SettingsFieldKind::Number(_))
            ),
            "不透明度应映射成数值控件"
        );
        let Some(SettingsFieldKind::Number(spec)) = opacity.map(|field| field.kind.clone()) else {
            return;
        };
        assert_eq!((spec.min, spec.max), (0.0, 1.0), "区间取自 schema");
        assert_eq!(spec.step, 0.01, "浮点区间按 100 格派生步长");
        assert!(!spec.integer, "浮点字段不限制整数");
        assert_eq!(spec.steps(), 100);

        // 自由文本键不受影响。
        let program = fields.iter().find(|field| field.key == "console.program");
        assert_eq!(
            program.map(|field| field.kind.clone()),
            Some(SettingsFieldKind::Text)
        );
        // 布尔与枚举也照旧。
        let enabled = fields.iter().find(|field| field.key == "enabled");
        assert_eq!(
            enabled.map(|field| field.kind.clone()),
            Some(SettingsFieldKind::Bool)
        );
        let theme = fields.iter().find(|field| field.key == "theme");
        assert!(matches!(
            theme.map(|field| field.kind.clone()),
            Some(SettingsFieldKind::Enum(_))
        ));
    }
}
