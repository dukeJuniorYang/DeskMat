//! 跨模块共享的值对象。
//!
//! 这些类型刻意不含任何平台类型（不是 `RECT`、不是 `HWND`），
//! 保证领域层可以被任意平台复用与单元测试。

/// 屏幕边缘。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    /// 左侧。
    Left,
    /// 顶部。
    Top,
    /// 右侧。
    Right,
    /// 底部。
    Bottom,
}

/// 矩形，物理像素坐标。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    /// 左上角 X。
    pub x: i32,
    /// 左上角 Y。
    pub y: i32,
    /// 宽度。
    pub w: i32,
    /// 高度。
    pub h: i32,
}

impl Rect {
    /// 构造矩形。
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// 矩形面积。
    pub fn area(&self) -> i64 {
        i64::from(self.w) * i64::from(self.h)
    }
}

/// 主题模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// 浅色。
    Light,
    /// 深色。
    #[default]
    Dark,
}
