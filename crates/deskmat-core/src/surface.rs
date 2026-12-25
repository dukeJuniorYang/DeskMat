//! 可绘制表面（窗口）契约。
//!
//! 抽象掉 `HWND`，让 UI 层与平台层解耦：UI 层只拿一个 `dyn Surface`，
//! 不关心它是 Win32 窗口、Slint 窗口还是测试用的假窗口。

use crate::error::Result;
use crate::types::Rect;

/// 可绘制表面。
pub trait Surface: Send + Sync {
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
}
