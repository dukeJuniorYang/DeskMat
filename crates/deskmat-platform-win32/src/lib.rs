//! # deskmat-platform-win32
//!
//! Windows 平台适配器。**只实现 `deskmat-core` 定义的接口，不含任何业务逻辑。**
//!
//! 模块划分（一个能力一个文件）：
//!
//! | 模块 | 实现的接口 |
//! |---|---|
//! | [`appbar`] | [`deskmat_core::appbar::AppBarHost`] |
//! | [`window`] | [`deskmat_core::surface::Surface`] |
//! | [`theme`] | [`deskmat_core::theme::ThemeSource`] |
//! | [`dispatcher`] | [`deskmat_core::dispatch::UiDispatcher`] |
//! | [`single_instance`] | [`deskmat_core::single_instance::SingleInstanceGuard`] / [`deskmat_core::single_instance::IntentForwarder`] |
//! | [`tray`] | [`deskmat_core::tray::TrayHost`] |
//! | [`dialog`] | 原生消息框（面向用户提示） |
//! | `icon`（内部模块） | 图标资源加载（按 DPI 选档） |
//! | [`error`] | Win32 错误 → 统一错误 |
//!
//! ## 约定
//!
//! - 所有 `unsafe` 集中在本 crate，且每个 `unsafe` 块都要写明安全前提。
//! - 绘制只做"按 `core` 给出的矩形与令牌落像素"：布局与视图模型全在 `core`
//!   （如 [`deskmat_core::bar`]），本 crate 不自行决定尺寸、顺序或交互语义。
//! - 窗口与 AppBar 对象**只在 UI 线程操作**，本 crate 不为它们实现 `Send` / `Sync`；
//!   跨线程访问一律经 [`dispatcher::Win32UiDispatcher`]。
//!
//! ## unsafe 的收口方式
//!
//! workspace 级 `unsafe_code = "deny"`，本 crate **不开 crate 级豁免**：
//! 每个需要 `unsafe` 的 `impl` 块或函数各自 `#[allow(unsafe_code)]`，
//! 新增 unsafe 点必须显式打开，且块内必须有 `SAFETY` 说明。

mod a11y;
pub mod appbar;
mod backdrop;
pub mod console;
pub mod crash_dump;
pub mod dialog;
pub mod dispatcher;
pub mod dpi;
pub mod error;
pub mod flyout_window;
mod icon;
pub mod menu;
mod motion;
pub mod settings_panel;
pub mod single_instance;
pub mod theme;
pub mod time;
pub mod tray;
pub mod window;

/// 串行化创建顶层窗口的平台单测，避免并行测试相互抢占前台窗口与焦点。
#[cfg(test)]
pub(crate) static UI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub use appbar::Win32AppBar;
pub use console::Win32Console;
pub use crash_dump::write_minidump;
pub use dialog::{message_box, prompt_choice, DialogIcon, PromptChoice};
pub use dispatcher::Win32UiDispatcher;
pub use dpi::{declare_per_monitor_v2, scale, screen_area, system_dpi, work_area};
pub use menu::show_command_menu;
pub use settings_panel::{
    PanelStatusKind, PermissionGrant, SettingsField, SettingsFieldKind, SettingsPanel,
    SettingsPanelStrings,
};
pub use single_instance::{Win32IntentForwarder, Win32SingleInstanceGuard};
pub use theme::RegistryThemeSource;
pub use time::local_date;
pub use tray::Win32TrayIcon;
pub use window::{Win32Window, WindowEvent, WindowEvents};
