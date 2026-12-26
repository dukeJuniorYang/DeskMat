//! 跨模块共享的值对象。
//!
//! 这些类型刻意不含任何平台类型（不是 `RECT`、不是 `HWND`），
//! 保证领域层可以被任意平台复用与单元测试。

/// 屏幕边缘。
///
/// 刻意**不加** `#[non_exhaustive]`：屏幕只有四条边，这是封闭集合，
/// 未来也不会新增变体。加标记反而会强迫每个 `match` 写一条不可达分支。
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
///
/// 标记 `#[non_exhaustive]`：后续可能增加缩放基准或显示器编号等字段，
/// 外部一律用 [`Rect::new`] 构造，不要写结构体字面量。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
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
///
/// 刻意**不加** `#[non_exhaustive]`：领域上只有浅色与深色，
/// 高对比度等模式属于令牌集差异，不新增枚举变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    /// 浅色。
    Light,
    /// 深色。
    #[default]
    Dark,
}
