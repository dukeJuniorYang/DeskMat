//! 图标徽标（未读数字）与进度条的几何与格式化。
//!
//! 这一层只有纯函数与常量：插件通过 `PluginContext::set_badge` / `set_progress` 表态，
//! 编排层把值带进 [`crate::bar::BarItem`]，平台层按这里的矩形落成像素。
//! 数字如何缩写、徽标贴哪一角、进度条贴哪一边都在这里定，平台层不重复算。

use crate::types::Rect;

/// 以 96 DPI 为基准缩放基准尺寸（四舍五入，与主栏其余几何同口径）。
fn scale(base: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((base as i64 * dpi as i64 + 48) / 96) as i32
}

/// 徽标数字的显示上限：超过这个值统一显示 [`BADGE_OVERFLOW_TEXT`]。
pub const BADGE_MAX_COUNT: u32 = 99;

/// 超过 [`BADGE_MAX_COUNT`] 时的显示文案。
pub const BADGE_OVERFLOW_TEXT: &str = "99+";

/// 把徽标数值格式化成显示文本；`0` 表示无需显示（返回 `None`）。
///
/// 与任务栏角标同口径：0 不画、1..=99 原样、再大用 `99+` 收敛宽度，
/// 避免长数字把徽标拉成横条。
pub fn format_badge(count: u32) -> Option<String> {
    match count {
        0 => None,
        1..=BADGE_MAX_COUNT => Some(count.to_string()),
        _ => Some(BADGE_OVERFLOW_TEXT.to_owned()),
    }
}

/// 图标进度状态。
///
/// 用千分比整数而不是 `f32`：`BarItem` 需要 `Eq`（项集比较用于跳帧重绘），
/// 浮点数会破坏相等语义；千分比在视觉上也足够（1/1000 个像素级差异看不出来）。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// 不确定态（插件只表达「在忙」，不知道还剩多少）：画一条来回流动的进度条。
    Indeterminate,
    /// 确定进度，千分比 `0..=1000`。
    Permille(u16),
}

impl Progress {
    /// 按千分比构造；超过 1000 收敛为 1000（100%）。
    pub const fn permille(value: u16) -> Self {
        Self::Permille(if value > 1000 { 1000 } else { value })
    }

    /// 由插件给的 `f32` 归一化：`NaN` 视为无进度、负数视为不确定态、其余夹到 `0..=1`。
    ///
    /// 插件侧口径见 `PluginContext::set_progress`：`Some(-1.0)` 表示不确定态。
    pub fn from_f32(value: f32) -> Option<Self> {
        if value.is_nan() {
            return None;
        }
        if value < 0.0 {
            return Some(Self::Indeterminate);
        }
        let clamped = value.min(1.0);
        Some(Self::Permille((clamped * 1000.0).round() as u16))
    }

    /// 确定进度的比例（`0.0..=1.0`）；不确定态返回 `None`。
    pub fn fraction(self) -> Option<f32> {
        match self {
            Self::Indeterminate => None,
            Self::Permille(value) => Some(f32::from(value.min(1000)) / 1000.0),
        }
    }

    /// 是否是不确定态。
    pub fn is_indeterminate(self) -> bool {
        matches!(self, Self::Indeterminate)
    }
}

/// 徽标与进度条的几何令牌（96 DPI 基准，绘制时按 DPI 缩放）。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadgeMetrics {
    /// 徽标最小高度（直径），同时也是圆角半径的两倍。
    pub height: i32,
    /// 徽标数字字号。
    pub font: i32,
    /// 徽标左右内边距：数字两侧留白，宽数字会把徽标拉成胶囊。
    pub pad: i32,
    /// 徽标相对图标外沿的外扩量（负方向即向右上顶出一点），进度条也用它做左右内缩。
    pub inset: i32,
    /// 进度条厚度。
    pub line: i32,
}

impl BadgeMetrics {
    /// 96 DPI：高 16、字 10、内边 4、外扩 2、条厚 3（150% 下为 24 / 15 / 6 / 3 / 5）。
    pub fn for_dpi(dpi: u32) -> Self {
        Self {
            height: scale(16, dpi),
            font: scale(10, dpi),
            pad: scale(4, dpi),
            inset: scale(2, dpi),
            line: scale(3, dpi),
        }
    }

    /// 徽标矩形：压在图标右上角并向上、向右各顶出 `inset`。
    ///
    /// `text_width` 由平台层实测（GDI 取文字外框），这里只负责把宽度并进最小直径、
    /// 保证「1」是正圆、「99+」是胶囊，且右缘与图标右缘对齐后整体向内收 `inset`。
    pub fn badge_rect(&self, icon: Rect, text_width: i32) -> Rect {
        let width = (text_width + self.pad * 2).max(self.height);
        Rect::new(
            icon.x + icon.w - width + self.inset,
            icon.y - self.inset,
            width,
            self.height,
        )
    }

    /// 进度条矩形：贴格子底部内侧的细条（不确定态与确定态共用同一槽位）。
    pub fn progress_rect(&self, slot: Rect) -> Rect {
        let inset = self.inset;
        Rect::new(
            slot.x + inset,
            slot.y + slot.h - self.line - inset,
            (slot.w - inset * 2).max(1),
            self.line,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_hides_the_badge_and_long_counts_collapse() {
        assert!(format_badge(0).is_none());
        assert_eq!(format_badge(1).as_deref(), Some("1"));
        assert_eq!(format_badge(99).as_deref(), Some("99"));
        assert_eq!(format_badge(100).as_deref(), Some("99+"));
        assert_eq!(format_badge(100_000).as_deref(), Some("99+"));
    }

    #[test]
    fn metrics_scale_from_96_dpi_baseline() {
        let base = BadgeMetrics::for_dpi(96);
        assert_eq!(
            (base.height, base.font, base.pad, base.inset, base.line),
            (16, 10, 4, 2, 3)
        );
        let scaled = BadgeMetrics::for_dpi(144);
        assert_eq!(
            (
                scaled.height,
                scaled.font,
                scaled.pad,
                scaled.inset,
                scaled.line
            ),
            (24, 15, 6, 3, 5)
        );
    }

    #[test]
    fn badge_hugs_the_icon_top_right_and_grows_into_a_pill() {
        let metrics = BadgeMetrics::for_dpi(96);
        let icon = Rect::new(10, 20, 24, 24);
        let single = metrics.badge_rect(icon, 6);
        assert_eq!(single.h, metrics.height, "单字符高度就是最小直径");
        assert_eq!(single.w, metrics.height, "单字符应该是正圆");
        assert_eq!(single.x + single.w, icon.x + icon.w + metrics.inset);
        assert_eq!(single.y, icon.y - metrics.inset);

        let wide = metrics.badge_rect(icon, 20);
        assert!(wide.w > wide.h, "长文本把徽标拉成胶囊");
        assert_eq!(
            wide.x + wide.w,
            icon.x + icon.w + metrics.inset,
            "右缘仍对齐"
        );
    }

    #[test]
    fn progress_bar_sits_inside_the_bottom_of_the_slot() {
        let metrics = BadgeMetrics::for_dpi(96);
        let slot = Rect::new(0, 100, 48, 44);
        let bar = metrics.progress_rect(slot);
        assert_eq!(bar.h, metrics.line);
        assert_eq!(bar.x, slot.x + metrics.inset);
        assert_eq!(bar.w, slot.w - metrics.inset * 2);
        assert_eq!(bar.y + bar.h, slot.y + slot.h - metrics.inset, "贴底内缩");
    }

    #[test]
    fn progress_normalizes_naive_floats() {
        assert!(Progress::from_f32(f32::NAN).is_none());
        assert_eq!(Progress::from_f32(-1.0), Some(Progress::Indeterminate));
        assert_eq!(Progress::from_f32(0.0), Some(Progress::Permille(0)));
        assert_eq!(Progress::from_f32(0.5), Some(Progress::Permille(500)));
        assert_eq!(Progress::from_f32(1.0), Some(Progress::Permille(1000)));
        assert_eq!(
            Progress::from_f32(9.0),
            Some(Progress::Permille(1000)),
            "超出 1.0 的时间进度按满格处理"
        );
    }

    #[test]
    fn permille_clamps_and_round_trips_to_fraction() {
        assert_eq!(Progress::permille(2000), Progress::Permille(1000));
        assert_eq!(Progress::permille(250).fraction(), Some(0.25));
        assert!(Progress::Indeterminate.is_indeterminate());
        assert!(Progress::Permille(500).fraction().is_some());
    }
}
