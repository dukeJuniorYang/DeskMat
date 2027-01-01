//! AppBar 保留区几何：整屏边条 → 系统协商（`ABM_QUERYPOS`）后的可用区 → 收缩成自己的厚度。
//!
//! 标准 AppBar 占位流程是三段式的，缺第二段就会「抢区」：
//!
//! 1. 先用**整条边带**（铺满该边、厚 `thickness`）向系统声明意图；
//! 2. `ABM_QUERYPOS` 让系统把任务栏、其它 AppBar 已占的边扣掉，返回可用区域；
//! 3. 在可用区域里收缩出自己的厚度，再 `ABM_SETPOS` 提交并采用系统回填的矩形。
//!
//! 本模块只做纯几何，便于在没有窗口的环境里覆盖四边、变窄与负坐标情形。

use crate::types::{Edge, Rect};

/// 整屏上的一条边带：沿 `edge` 方向厚度为 `thickness`，另一方向铺满屏幕。
///
/// 负坐标副屏（`screen.x < 0`）按原始坐标计算，不做归一化。
pub fn edge_strip(edge: Edge, thickness: i32, screen: Rect) -> Rect {
    let thickness = thickness.max(0);
    match edge {
        Edge::Left => Rect::new(screen.x, screen.y, thickness, screen.h),
        Edge::Right => Rect::new(
            screen.x + screen.w - thickness,
            screen.y,
            thickness,
            screen.h,
        ),
        Edge::Top => Rect::new(screen.x, screen.y, screen.w, thickness),
        Edge::Bottom => Rect::new(
            screen.x,
            screen.y + screen.h - thickness,
            screen.w,
            thickness,
        ),
    }
}

/// 把系统协商后的可用矩形收缩成自己的厚度，保持贴合原边。
///
/// 可用区在该边上可能比 `thickness` 还窄（任务栏已占去大部分），此时按可用区宽度退化，
/// 不越出可用区，也不产生负尺寸。
pub fn shrink_to_thickness(edge: Edge, thickness: i32, available: Rect) -> Rect {
    let thickness = thickness.max(0);
    match edge {
        Edge::Left => {
            let w = thickness.min(available.w.max(0));
            Rect::new(available.x, available.y, w, available.h)
        }
        Edge::Right => {
            let w = thickness.min(available.w.max(0));
            Rect::new(available.x + available.w - w, available.y, w, available.h)
        }
        Edge::Top => {
            let h = thickness.min(available.h.max(0));
            Rect::new(available.x, available.y, available.w, h)
        }
        Edge::Bottom => {
            let h = thickness.min(available.h.max(0));
            Rect::new(available.x, available.y + available.h - h, available.w, h)
        }
    }
}

/// 两个矩形是否几何相等（用于 `ABM_SETPOS` 幂等去重）。
pub fn same_rect(left: Rect, right: Rect) -> bool {
    left.x == right.x && left.y == right.y && left.w == right.w && left.h == right.h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Rect {
        Rect::new(0, 0, 2256, 1504)
    }

    #[test]
    fn edge_strip_covers_the_whole_edge() {
        assert_eq!(
            edge_strip(Edge::Right, 72, screen()),
            Rect::new(2184, 0, 72, 1504)
        );
        assert_eq!(
            edge_strip(Edge::Left, 72, screen()),
            Rect::new(0, 0, 72, 1504)
        );
        assert_eq!(
            edge_strip(Edge::Top, 48, screen()),
            Rect::new(0, 0, 2256, 48)
        );
        assert_eq!(
            edge_strip(Edge::Bottom, 48, screen()),
            Rect::new(0, 1456, 2256, 48)
        );
    }

    #[test]
    fn edge_strip_keeps_negative_screen_origin() {
        let secondary = Rect::new(-1920, -120, 1920, 1080);
        assert_eq!(
            edge_strip(Edge::Right, 72, secondary),
            Rect::new(-72, -120, 72, 1080)
        );
    }

    #[test]
    fn shrink_keeps_the_bar_inside_the_negotiated_area() {
        // 任务栏占了右侧 96px：QUERYPOS 返回的可用区右缘已经内缩。
        let available = Rect::new(0, 0, 2160, 1504);
        assert_eq!(
            shrink_to_thickness(Edge::Right, 72, available),
            Rect::new(2088, 0, 72, 1504)
        );

        let available_bottom = Rect::new(0, 0, 2256, 1424);
        assert_eq!(
            shrink_to_thickness(Edge::Bottom, 48, available_bottom),
            Rect::new(0, 1376, 2256, 48)
        );
    }

    #[test]
    fn shrink_degrades_when_the_area_is_narrower_than_the_bar() {
        let sliver = Rect::new(0, 0, 20, 400);
        let rc = shrink_to_thickness(Edge::Right, 72, sliver);
        assert_eq!(rc, Rect::new(0, 0, 20, 400), "不得越出可用区");

        let empty = Rect::new(10, 10, 0, 0);
        let rc = shrink_to_thickness(Edge::Left, 72, empty);
        assert_eq!(rc.w, 0, "可用区为空时退化为零宽，不产生负尺寸");
    }

    #[test]
    fn same_rect_compares_all_four_fields() {
        let rc = Rect::new(1, 2, 3, 4);
        assert!(same_rect(rc, Rect::new(1, 2, 3, 4)));
        assert!(!same_rect(rc, Rect::new(1, 2, 3, 5)));
        assert!(!same_rect(rc, Rect::new(0, 2, 3, 4)));
    }
}
