//! 桌面边缘占位（AppBar）契约。
//!
//! 实现方负责向系统申请一条屏幕边缘，使最大化窗口自动避让。
//! 调用方（shell）只依赖本 trait，不关心是 `SHAppBarMessage` 还是别的机制。
//!
//! **线程约束**：本 trait 刻意**不要求 `Send`**。AppBar 与窗口同属 UI 线程；
//! 跨线程访问请使用 [`crate::dispatch::AppBarHandle`]。

use crate::error::Result;
use crate::types::{Edge, Rect};

/// AppBar 宿主能力。**只在 UI 线程使用。**
pub trait AppBarHost {
    /// 向系统注册一条边缘。
    ///
    /// # 参数
    /// - `edge`：要占据的屏幕边缘
    /// - `thickness`：占位厚度（物理像素）
    fn register(&mut self, edge: Edge, thickness: i32) -> Result<()>;

    /// 解除注册，释放占用的屏幕边缘。
    ///
    /// 实现必须保证幂等：重复调用不报错。
    fn unregister(&mut self) -> Result<()>;

    /// 更新占位区域（例如显示器分辨率或 DPI 变化后）。
    fn set_bounds(&mut self, bounds: Rect) -> Result<()>;

    /// 设置是否自动隐藏（鼠标贴边才弹出）。
    fn set_auto_hide(&mut self, enabled: bool) -> Result<()>;

    /// 当前是否已注册。
    fn is_registered(&self) -> bool;
}
