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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_area_multiplies_dimensions() {
        let rect = Rect::new(0, 0, 10, 20);
        assert_eq!(rect.area(), 200, "面积应为宽高之积");
    }

    #[test]
    fn rect_area_zero_when_side_is_zero() {
        assert_eq!(Rect::new(3, 4, 0, 20).area(), 0, "宽为零面积为零");
        assert_eq!(Rect::new(3, 4, 10, 0).area(), 0, "高为零面积为零");
    }

    #[test]
    fn rect_area_fits_max_i32_dimensions() {
        // 两个 i32 极值相乘仍落在 i64 范围内（(2^31-1)^2 < i64::MAX），不应溢出。
        let rect = Rect::new(0, 0, i32::MAX, i32::MAX);
        assert_eq!(
            rect.area(),
            i64::from(i32::MAX) * i64::from(i32::MAX),
            "极值宽高乘积应可由 i64 承载"
        );
    }

    #[test]
    fn rect_area_arithmetic_with_negative_sides() {
        // 记录当前算术行为：负负得正、负号随单边负宽/高；合法性由上层矩形校验负责。
        assert_eq!(Rect::new(0, 0, -1, -1).area(), 1, "负负相乘为正");
        assert_eq!(Rect::new(0, 0, -5, 4).area(), -20, "单边负值面积带负号");
    }

    #[test]
    fn edge_variants_are_distinct() {
        let edges = [Edge::Left, Edge::Top, Edge::Right, Edge::Bottom];
        for (i, a) in edges.iter().enumerate() {
            for b in edges.iter().skip(i + 1) {
                assert_ne!(a, b, "四条边必须两两不等");
            }
        }
    }

    #[test]
    fn theme_mode_defaults_to_dark_and_is_distinct() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark, "默认主题为深色");
        assert_ne!(ThemeMode::Light, ThemeMode::Dark);
    }
}
