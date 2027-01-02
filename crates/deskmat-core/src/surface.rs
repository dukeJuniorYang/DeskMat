//! 可绘制表面（窗口）契约。
//!
//! 抽象掉 `HWND`，让 UI 层与平台层解耦：UI 层只拿一个 `dyn Surface`，
//! 不关心它是 Win32 窗口、Slint 窗口还是测试用的假窗口。
//!
//! **线程约束**：本 trait 刻意**不要求 `Send` / `Sync`**。窗口对象只允许在创建它的
//! UI 线程上操作；跨线程访问请使用 [`crate::dispatch::SurfaceHandle`]。

use crate::bar::BarItem;
use crate::error::Result;
use crate::theme::Theme;
use crate::types::Rect;

/// 可绘制表面。**只在 UI 线程使用。**
pub trait Surface {
    /// 显示表面。
    fn show(&self) -> Result<()>;

    /// 隐藏表面。
    fn hide(&self) -> Result<()>;

    /// 设置表面在屏幕上的位置与大小（物理像素）。
    fn set_bounds(&self, bounds: Rect) -> Result<()>;

    /// 读取当前几何信息。
    fn bounds(&self) -> Rect;

    /// 当前是否可见。
    fn is_visible(&self) -> bool;

    /// 是否为顶层窗口（影响焦点与任务栏行为）。
    fn is_topmost(&self) -> bool;

    /// 按新主题重算皮肤令牌并重排队重绘；用于运行中主题变更不经刷新。
    ///
    /// 只在 UI 线程调用；实现应只更新自绘令牌并请求重绘，不重建窗口。
    fn apply_theme(&self, theme: &Theme) -> Result<()>;

    /// 注入主栏图标列内容并请求重绘；纯展示表面（如测试替身、对话框）可不实现。
    ///
    /// 默认实现直接忽略，表示该表面不承载图标列。实现方按栏厚与 DPI 自行派生
    /// 布局（见 [`crate::bar::BarLayout`]），只需保证调用后下一次绘制呈现新内容。
    fn set_bar_items(&self, _items: &[BarItem]) -> Result<()> {
        Ok(())
    }

    /// 注入「更多」格的读屏名称模板，`{n}` 会被替换成本页之后仍未展示的项数。
    ///
    /// 「更多」格不是插件项，名称无法从 [`BarItem`] 取到，因此由编排层把当前语言的模板
    /// 传下来（纯展示表面与默认实现直接忽略）。只在 UI 线程调用。
    fn set_bar_more_label(&self, _template: &str) -> Result<()> {
        Ok(())
    }

    /// 开关「仿任务栏自动隐藏」：开启后栏体在指针离开时滑出屏幕，仅留一条贴边细条。
    ///
    /// 纯展示表面（测试替身等）默认忽略；实现方需保证再次关闭时栏体立即滑回原位。
    fn set_auto_hide(&self, _enabled: bool) -> Result<()> {
        Ok(())
    }

    /// 注入「右键菜单」状态（文案 + 控制台勾选态）。
    ///
    /// 主栏右键与托盘右键共用同一份菜单契约（[`crate::tray::menu_items`]），与任务栏右键
    /// 弹菜单的行为一致——不再直接把右键当成「打开设置」。默认实现忽略：不弹菜单的表面
    /// 不需要这份状态。只在 UI 线程调用。
    fn set_command_menu(&self, _menu: &crate::tray::TrayMenu) -> Result<()> {
        Ok(())
    }
}
