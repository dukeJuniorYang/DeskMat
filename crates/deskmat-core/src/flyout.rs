//! 悬停浮层（flyout）的视图模型与纯几何。
//!
//! 主栏只有一格宽，图标名称与运行状态放不下，悬停时需要在栏体内侧弹一块浮层。
//! 平台无关：本模块只回答三个问题——浮层该显示哪几行文字（[`FlyoutContent`]）、
//! 尺寸令牌取多少（[`FlyoutMetrics`]）、矩形落在哪（[`bounds`]）。
//! 窗口创建、文本测量与绘制留在平台层。
//!
//! **定位口径**：浮层贴主栏的**内侧**（栏贴屏幕右缘，所以浮层落在锚点左边），
//! 纵向与悬停的格子居中对齐；左边放不下就翻到锚点右侧，上下越界则夹进屏幕。
//! 副屏坐标为负时同样按原样计算，不做归一化。

use crate::bar::BarItem;
use crate::types::Rect;

/// 浮层要显示的三行文字，全部由编排层按当前语言填好。
///
/// 行可以为空（例如离线插件没有状态文案），空行在绘制时跳过，不影响其余行的位置。
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FlyoutContent {
    /// 标题行：插件显示名。
    pub title: String,
    /// 状态行：本地化的运行状态（如「正在运行」）。
    pub status: String,
    /// 提示行：本地化的动作提示（如「点击打开」或不可用原因）。
    pub hint: String,
}

impl FlyoutContent {
    /// 直接按三行文字构造（编排层或测试用；空串表示该行不显示）。
    pub fn new(
        title: impl Into<String>,
        status: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            status: status.into(),
            hint: hint.into(),
        }
    }

    /// 逐行构造；`title` 为空白时返回 `None`（没有名称的项不弹浮层）。
    pub fn from_item(item: &BarItem) -> Option<Self> {
        if item.label.trim().is_empty() {
            return None;
        }
        Some(Self {
            title: item.label.clone(),
            status: item.status.clone(),
            hint: item.hint.clone(),
        })
    }

    /// 非空行按「标题 → 状态 → 提示」顺序输出，供平台层逐行绘制。
    pub fn lines(&self) -> Vec<&str> {
        [
            self.title.as_str(),
            self.status.as_str(),
            self.hint.as_str(),
        ]
        .into_iter()
        .filter(|line| !line.trim().is_empty())
        .collect()
    }

    /// 行数（空行不计）。
    pub fn line_count(&self) -> usize {
        self.lines().len()
    }
}

/// 浮层尺寸令牌（物理像素，按 DPI 从 96 基准派生）。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlyoutMetrics {
    /// 内边距（四边相同）。
    pub pad: i32,
    /// 行距（相邻两行基线之间的距离）。
    pub line_gap: i32,
    /// 字号（像素高度）。
    pub font: i32,
    /// 圆角半径。
    pub radius: i32,
    /// 浮层最大宽度：超过就按此宽度截断换行。
    pub max_width: i32,
    /// 浮层与栏体之间的空隙。
    pub offset: i32,
}

impl FlyoutMetrics {
    /// 按 DPI 派生：96 DPI 下 12 内边距 / 20 行距 / 14 字号 / 8 圆角 / 280 最大宽 / 8 空隙。
    pub fn for_dpi(dpi: u32) -> Self {
        Self {
            pad: scale(12, dpi),
            line_gap: scale(20, dpi),
            font: scale(14, dpi),
            radius: scale(8, dpi),
            max_width: scale(280, dpi),
            offset: scale(8, dpi),
        }
    }

    /// 给定行数时的浮层高度（上下各一份内边距 + 行数 × 行距）。
    pub fn height_for(self, lines: usize) -> i32 {
        if lines == 0 {
            return 0;
        }
        self.pad * 2 + lines as i32 * self.line_gap
    }

    /// 文本区最大宽度（扣掉左右内边距）。
    pub fn text_width(self) -> i32 {
        (self.max_width - self.pad * 2).max(1)
    }
}

/// 以 96 DPI 为基准缩放尺寸（四舍五入，与主栏几何同口径）。
fn scale(base: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((base as i64 * dpi as i64 + 48) / 96) as i32
}

/// 计算浮层矩形：贴锚点靠屏幕内侧，纵向居中对齐锚点，越界时夹进屏幕。
///
/// - `anchor` 是悬停格子的矩形（栏体客户区坐标换算到屏幕坐标后的值）；
/// - `width` / `height` 由平台层按文本实测得出，本函数只做夹取，不改尺寸语义；
/// - `screen` 是浮层可用的屏幕矩形，副屏负坐标照样按原值参与计算。
pub fn bounds(anchor: Rect, width: i32, height: i32, screen: Rect) -> Rect {
    let screen_w = screen.w.max(1);
    let screen_h = screen.h.max(1);
    let w = width.max(1).min(screen_w);
    let h = height.max(1).min(screen_h);

    // 默认落在锚点左侧（主栏贴屏幕右缘），左侧放不下就翻到右侧，仍越界则夹进屏幕。
    let mut x = anchor.x - w;
    if x < screen.x {
        x = anchor.x + anchor.w;
    }
    if x + w > screen.x + screen_w {
        x = (screen.x + screen_w - w).max(screen.x);
    }

    let mut y = anchor.y + (anchor.h - h) / 2;
    if y < screen.y {
        y = screen.y;
    }
    if y + h > screen.y + screen_h {
        y = (screen.y + screen_h - h).max(screen.y);
    }

    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item() -> BarItem {
        BarItem::new("clock", "时钟", None)
            .with_status("正在运行")
            .with_hint("点击打开")
    }

    #[test]
    fn content_takes_title_status_and_hint() {
        let content = FlyoutContent::from_item(&item());
        assert!(content.is_some(), "有名称的项应生成浮层内容");
        let content = content.unwrap_or_default();
        assert_eq!(content.title, "时钟");
        assert_eq!(content.status, "正在运行");
        assert_eq!(content.hint, "点击打开");
        assert_eq!(content.lines(), vec!["时钟", "正在运行", "点击打开"]);
        assert_eq!(content.line_count(), 3);
    }

    #[test]
    fn empty_lines_are_skipped_but_title_is_required() {
        let bare = BarItem::new("clock", "时钟", None);
        let content = FlyoutContent::from_item(&bare).unwrap_or_default();
        assert_eq!(content.lines(), vec!["时钟"], "状态与提示为空时不占行");
        assert!(FlyoutContent::from_item(&BarItem::new("x", "   ", None)).is_none());

        // 只有提示没有状态：行序仍是标题在前。
        let partial = BarItem::new("x", "标题", None).with_hint("点击打开");
        let partial = FlyoutContent::from_item(&partial);
        assert!(partial.is_some(), "有名称的项应生成浮层内容");
        let partial = partial.unwrap_or_default();
        assert_eq!(partial.lines(), vec!["标题", "点击打开"]);
    }

    #[test]
    fn metrics_scale_from_96_dpi_baseline() {
        let base = FlyoutMetrics::for_dpi(96);
        assert_eq!(base.pad, 12);
        assert_eq!(base.line_gap, 20);
        assert_eq!(base.font, 14);
        assert_eq!(base.radius, 8);
        assert_eq!(base.max_width, 280);
        assert_eq!(base.offset, 8);
        assert_eq!(base.height_for(3), 24 + 60, "上下内边距 + 三行行距");
        assert_eq!(base.height_for(0), 0);
        assert_eq!(base.text_width(), 256);

        // 150%：全部按 1.5 倍放大，口径与主栏一致。
        let scaled = FlyoutMetrics::for_dpi(144);
        assert_eq!(scaled.pad, 18);
        assert_eq!(scaled.line_gap, 30);
        assert_eq!(scaled.font, 21);
        assert_eq!(FlyoutMetrics::for_dpi(0).font, 14, "DPI 为 0 按 96 处理");
    }

    #[test]
    fn bounds_sit_left_of_anchor_and_center_vertically() {
        let screen = Rect::new(0, 0, 2256, 1504);
        let anchor = Rect::new(2184, 700, 72, 66);
        let rect = bounds(anchor, 300, 80, screen);
        assert_eq!(rect.x + rect.w, anchor.x, "浮层右边贴住栏体左边");
        assert_eq!(rect.x, 1884);
        assert_eq!(rect.y, 700 + (66 - 80) / 2, "纵向居中对齐锚点");
        assert_eq!(rect.w, 300);
        assert_eq!(rect.h, 80);
    }

    #[test]
    fn bounds_flip_to_right_when_left_side_is_too_narrow() {
        // 锚点已在屏幕最左侧（栏在左边的情况）：往左放不下，翻到右侧。
        let screen = Rect::new(0, 0, 1200, 800);
        let anchor = Rect::new(0, 100, 72, 66);
        let rect = bounds(anchor, 300, 80, screen);
        assert_eq!(rect.x, 72, "翻到锚点右侧");
        assert!(rect.x + rect.w <= screen.w);
    }

    #[test]
    fn bounds_clamp_into_screen_and_keep_negative_origin() {
        // 顶部越界：夹到屏幕顶。
        let screen = Rect::new(0, 0, 2256, 1504);
        let top = bounds(Rect::new(2184, 0, 72, 66), 300, 200, screen);
        assert_eq!(top.y, 0);
        // 底部越界：夹到底。
        let bottom = bounds(Rect::new(2184, 1440, 72, 66), 300, 200, screen);
        assert_eq!(bottom.y + bottom.h, 1504);

        // 副屏在主屏左侧（负坐标）：原样参与计算，不归一化到 0。
        let left_screen = Rect::new(-1920, 0, 1920, 1080);
        let rect = bounds(Rect::new(-72, 400, 72, 66), 300, 80, left_screen);
        assert_eq!(rect.x, -372, "负坐标屏上的浮层保持负横坐标");
        assert_eq!(rect.x + rect.w, -72);
        // 比屏幕还宽时按屏幕宽夹住，不越界。
        let wide = bounds(Rect::new(-72, 400, 72, 66), 5000, 80, left_screen);
        assert_eq!(wide.w, 1920);
        assert_eq!(wide.x, -1920);
    }
}
