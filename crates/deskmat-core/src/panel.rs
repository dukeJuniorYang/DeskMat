//! 普通窗口（设置面板等）的落点口径：居中于工作区、整体夹进工作区。
//!
//! 与 [`crate::flyout::bounds`] 的区别：浮层要**贴着锚点**（紧邻某个图标格），
//! 而普通窗口是独立界面——它不该贴主栏，也不该压到屏幕边角上，
//! 居中放置才符合「普通软件窗口」的观感。
//!
//! 本模块只做整数几何，不碰任何平台 API，便于单测。

use crate::types::Rect;

/// 把 `width` × `height` 的普通窗口居中放进工作区。
///
/// 规则：
/// - 窗口小于工作区：严格居中；
/// - 窗口宽 / 高超过工作区：贴左上，右边 / 下边越界部分交给调用方处理（例如滚动）；
/// - 工作区带负坐标（副屏在主屏左侧 / 上方）时原样参与计算，不做坐标归一化。
pub fn centered(width: i32, height: i32, work_area: Rect) -> Rect {
    let x = (work_area.x + (work_area.w - width) / 2).max(work_area.x);
    let y = (work_area.y + (work_area.h - height) / 2).max(work_area.y);
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen() -> Rect {
        Rect::new(0, 0, 1920, 1040)
    }

    #[test]
    fn centers_window_inside_work_area() {
        let rect = centered(400, 300, screen());
        assert_eq!(rect, Rect::new(760, 370, 400, 300));
    }

    #[test]
    fn clamps_to_left_top_when_larger_than_work_area() {
        let rect = centered(2400, 1200, screen());
        assert_eq!(rect.x, 0);
        assert_eq!(rect.y, 0);
        assert_eq!(rect.w, 2400, "尺寸原样返回，越界由调用方处理");
    }

    #[test]
    fn keeps_negative_origin_on_secondary_screen() {
        let secondary = Rect::new(-1920, -200, 1920, 1040);
        let rect = centered(400, 300, secondary);
        assert_eq!(rect, Rect::new(-1160, 170, 400, 300));
    }

    #[test]
    fn exact_fit_lands_on_work_area_origin() {
        let rect = centered(1920, 1040, screen());
        assert_eq!(rect, Rect::new(0, 0, 1920, 1040));
    }
}
