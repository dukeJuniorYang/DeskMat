//! # deskmat-core
//!
//! 领域层（端口层）。**这个 crate 不依赖 Windows、不依赖 UI 框架、不依赖任何渲染器。**
//!
//! 它只回答一个问题：DeskMat 需要哪些能力，以及这些能力的调用契约是什么。
//!
//! ## 设计约定
//!
//! 1. 每个能力一个文件，每个能力一个 trait。
//! 2. 具体"怎么做到"由 `deskmat-platform-win32` 等适配器 crate 实现。
//! 3. 上层模块只能依赖本 crate 的 trait，不能依赖具体实现。
//! 4. 新增平台支持时，只需新增一个实现 crate，本文件不动。
//!
//! ## 模块一览
//!
//! | 模块 | 职责 |
//! |---|---|
//! | [`error`] | 统一错误类型 |
//! | [`types`] | 跨模块共享的值对象 |
//! | [`animation`] | 过渡动效：缓动、帧进度与交叉淡入淡出 |
//! | [`number_field`] | 数值字段：滑轨与数字框的取值口径 |
//! | [`appbar`] | 桌面边缘占位（AppBar） |
//! | [`bar`] | 主栏图标列的视图模型与纯布局 |
//! | [`badge`] | 徽标数字与进度条的格式化与纯几何 |
//! | [`flyout`] | 悬停浮层的内容模型与纯几何 |
//! | [`skin`] | 主栏皮肤（对齐 Win11 任务栏的配色令牌） |
//! | [`backdrop`] | 栏体背景快照的模糊与压色 |
//! | [`autohide`] | 主栏自动隐藏状态机（仿任务栏自动隐藏） |
//! | [`surface`] | 可绘制表面（窗口） |
//! | [`theme`] | 系统主题来源 |
//! | [`plugin`] | 插件契约与宿主上下文 |
//! | [`bus`] | 模块间事件总线 |
//! | [`dispatch`] | UI 线程投递与跨线程句柄 |
//! | [`background`] | 后台任务登记、取消与关闭清理 |
//! | [`permission`] | 权限检查点与授权状态机 |
//! | [`lifecycle`] | 应用生命周期状态机 |
//! | [`crash`] | 崩溃记录与安全模式恢复 |
//! | [`diagnostic`] | 诊断快照模型与脱敏决策 |
//! | [`log`] | 日志级别与级别过滤 |
//! | [`notify`] | 系统通知的内容校验与截断 |
//! | [`panel`] | 普通窗口（设置面板）的居中落点 |
//! | [`startup`] | 声明式启动计划与执行记录 |
//! | [`shutdown`] | 逆序关闭编排与幂等控制器 |
//! | [`single_instance`] | 单实例守卫与意图转发 |
//! | [`tray`] | 系统托盘图标与菜单命令 |
//!
//! ## 线程模型
//!
//! 端口 trait（[`surface::Surface`] / [`appbar::AppBarHost`]）**不要求 `Send`**：
//! 它们代表只属于 UI 线程的对象。跨线程访问必须经 [`dispatch::SurfaceHandle`] /
//! [`dispatch::AppBarHandle`] 投递，详见 [`dispatch`] 模块文档。

pub mod animation;
pub mod appbar;
pub mod autohide;
pub mod backdrop;
pub mod background;
pub mod badge;
pub mod bar;
pub mod bus;
pub mod config;
pub mod console;
pub mod crash;
pub mod diagnostic;
pub mod dispatch;
pub mod error;
pub mod flyout;
pub mod lifecycle;
pub mod log;
pub mod notify;
pub mod number_field;
pub mod panel;
pub mod permission;
pub mod plugin;
pub mod request;
pub mod reserve;
pub mod scheduler;
pub mod shutdown;
pub mod single_instance;
pub mod skin;
pub mod startup;
pub mod surface;
pub mod theme;
pub mod tray;
pub mod types;

#[cfg(any(test, feature = "testing"))]
pub mod testing;

pub use animation::{
    alpha_u8, ease_out, lerp, progress, Fade, HoverPill, FRAME_MS, HOVER_FADE_MS, PANEL_POPUP_MS,
};
pub use autohide::{AutoHide, AutoHidePhase, HIDE_DELAY_MS, STRIP_LOGICAL};
pub use backdrop::{box_blur, tint};
pub use background::{
    BackgroundCloseReport, BackgroundId, BackgroundJob, BackgroundOutcome, BackgroundRecord,
    BackgroundRegistry, BackgroundState, CancellationToken, BACKGROUND_COLLECT_BUDGET,
};
pub use badge::{format_badge, BadgeMetrics, Progress, BADGE_MAX_COUNT, BADGE_OVERFLOW_TEXT};
pub use bar::{BarItem, BarLayout, BarMetrics};
pub use config::{
    ConfigChange, ConfigChangeSubscriber, ConfigMigration, ConfigSchema, ConfigSchemaEntry,
    ConfigStore, ConfigType, MigrationChain, ValidatingConfigStore, ValueRange, VersionedConfig,
};
pub use console::{
    plan_step, ConsoleHost, ConsoleLaunch, ConsoleRequest, ConsoleStep, NullConsole,
    DEFAULT_CONSOLE_ARGS, DEFAULT_CONSOLE_PROGRAM,
};
pub use crash::{startup_mode, CrashRecord, CrashTracker, SAFE_MODE_THRESHOLD};
pub use diagnostic::{
    is_sensitive_key, ConfigEntry, DiagnosticSnapshot, LoadedPlugin, LogExcerpt, SystemInfo,
    REDACTED,
};
pub use dispatch::{AppBarHandle, SurfaceHandle, UiDispatcher, UiHost};
pub use error::{Error, Result};
pub use flyout::{bounds as flyout_bounds, FlyoutContent, FlyoutMetrics};
pub use lifecycle::{AppState, StateMachine};
pub use log::{FieldValue, Level, LevelFilter, LogField, LogFileStat, RetentionPolicy};
pub use notify::{
    coalesce, Notification, NOTIFY_BODY_MAX_CHARS, NOTIFY_PENDING_MAX, NOTIFY_TITLE_MAX_CHARS,
};
pub use number_field::{NumberSpec, SLIDER_STEPS};
pub use panel::centered;
pub use permission::{
    MemoryAuthorizer, PermissionAuthorizer, PermissionDecision, PermissionPrompter,
    PermissionState, PromptDecision,
};
pub use request::{Request, RequestCode, RequestId, Response};
pub use reserve::{edge_strip, same_rect, shrink_to_thickness};
pub use scheduler::{ScheduledJob, Scheduler, TaskId};
pub use shutdown::{
    ShutdownAction, ShutdownController, ShutdownOutcome, ShutdownRecord, ShutdownStatus,
    SHUTDOWN_ACTION_TIMEOUT,
};
pub use single_instance::{
    decide, AppIntent, ForwardResult, HandshakeOutcome, InstanceLock, IntentForwarder,
    SingleInstanceGuard, FORWARD_TIMEOUT,
};
pub use skin::BarSkin;
pub use startup::{run_plan, StartupOutcome, StartupStep, StepRecord, StepResult, StepStatus};
pub use tray::{
    menu_items, render_tooltip, MenuItem, TrayCommand, TrayHost, TrayLabels, TrayMenu,
    TOOLTIP_MAX_CHARS,
};
pub use types::{Edge, Rect, ThemeMode};
