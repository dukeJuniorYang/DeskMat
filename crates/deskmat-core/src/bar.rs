//! 主栏图标列的视图模型与纯布局计算。
//!
//! 平台无关：图标资源与绘制留在平台层，本模块只回答三个问题——
//! 主栏上有哪些项（[`BarItem`]）、这一列如何排布（[`BarLayout`]）、
//! 某个坐标落在第几项（[`BarLayout::index_at`]）。
//!
//! **几何口径**：所有尺寸都是物理像素，按 DPI 从 96 基准派生；栏内图标整列垂直居中，
//! 超出栏厚（需要折叠进"更多"层）的项只计数，不在本模块裁剪。

use crate::types::Rect;

/// 主栏图标列的几何令牌（物理像素）。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarMetrics {
    /// 图标绘制边长。
    pub icon: i32,
    /// 相邻图标之间的垂直间距。
    pub gap: i32,
    /// 图标可点击宽度（栏厚扣除两侧留白）。
    pub width: i32,
}

impl BarMetrics {
    /// 按栏厚与 DPI 派生几何令牌。
    ///
    /// 96 DPI 基准：48 厚栏 → 28 图标 / 8 间距 / 40 宽。DPI 为 0 时按 96 处理。
    pub fn for_thickness(thickness: i32, dpi: u32) -> Self {
        let icon = scale(28, dpi);
        let gap = scale(8, dpi);
        let padding = scale(4, dpi);
        let width = (thickness - padding * 2).max(icon);
        Self { icon, gap, width }
    }
}

/// 以 96 DPI 为基准缩放基准尺寸（四舍五入，与平台层 DPI 口径一致）。
fn scale(base: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((base as i64 * dpi as i64 + 48) / 96) as i32
}

/// 主栏图标列的一项展示元数据（不含图标资源本身）。
///
/// `key` 为稳定标识（插件 id），点击回传与去重都按它判定；`icon` 是相对插件根的
/// 资源路径，缺省或加载失败时由平台层降级为首字母占位块。
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarItem {
    /// 稳定标识，点击事件回传用。
    pub key: String,
    /// 显示名，用于 Tooltip 与读屏名称。
    pub label: String,
    /// 图标资源路径（相对插件根）；`None` 表示用占位块。
    pub icon: Option<String>,
    /// 是否处于运行（激活成功）状态，决定图标下方指示条。
    pub running: bool,
    /// 是否可交互；加载失败 / 版本不兼容时为 `false`，平台层绘禁用态。
    pub enabled: bool,
    /// 本地化的运行状态文案（如"正在运行"/"已停止"），由编排层按当前语言填入；
    /// 为空时读屏名称只报 [`Self::label`]。平台层不感知语言，只做拼接。
    pub status: String,
}

impl BarItem {
    /// 构造一项，默认 `running = false`、`enabled = true`、无状态文案。
    pub fn new(key: impl Into<String>, label: impl Into<String>, icon: Option<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            icon,
            running: false,
            enabled: true,
            status: String::new(),
        }
    }

    /// 设置运行状态（链式）。
    pub fn with_running(mut self, running: bool) -> Self {
        self.running = running;
        self
    }

    /// 设置可交互状态（链式）。
    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// 设置本地化运行状态文案（链式）。
    pub fn with_status(mut self, status: impl Into<String>) -> Self {
        self.status = status.into();
        self
    }

    /// 读屏播报用的名称：显示名，有状态文案时以空格拼接。
    pub fn a11y_name(&self) -> String {
        if self.status.is_empty() {
            self.label.clone()
        } else {
            format!("{} {}", self.label, self.status)
        }
    }
}

/// 一列图标在栏内的垂直布局。
///
/// 整列垂直居中；`count` 为 0 时没有任何矩形。项高等于图标边长，项间距取
/// [`BarMetrics::gap`]，因此第 `i` 项的顶边是 `top + i * (icon + gap)`。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarLayout {
    count: usize,
    thickness: i32,
    metrics: BarMetrics,
}

impl BarLayout {
    /// 按项数、栏厚与 DPI 建立布局。
    pub fn new(count: usize, thickness: i32, dpi: u32) -> Self {
        Self {
            count,
            thickness,
            metrics: BarMetrics::for_thickness(thickness, dpi),
        }
    }

    /// 几何令牌。
    pub fn metrics(&self) -> BarMetrics {
        self.metrics
    }

    /// 栏厚（物理像素）。
    pub fn thickness(&self) -> i32 {
        self.thickness
    }

    /// 项数。
    pub fn count(&self) -> usize {
        self.count
    }

    /// 整列顶端坐标：垂直居中，放不下时贴顶（多出的项计入 [`Self::overflow`]）。
    fn top(&self) -> i32 {
        if self.count == 0 {
            return 0;
        }
        let pitch = self.metrics.icon + self.metrics.gap;
        let total = self.count as i32 * pitch - self.metrics.gap;
        ((self.thickness - total) / 2).max(0)
    }

    /// 第 `index` 项的点击矩形；越界返回 `None`。
    pub fn item_rect(&self, index: usize) -> Option<Rect> {
        if index >= self.count {
            return None;
        }
        let pitch = self.metrics.icon + self.metrics.gap;
        let x = ((self.thickness - self.metrics.width) / 2).max(0);
        let y = self.top() + index as i32 * pitch;
        Some(Rect::new(x, y, self.metrics.width, self.metrics.icon))
    }

    /// 按栏内纵坐标命中的项下标；落在间距或栏外返回 `None`。
    ///
    /// 只命中完整落在栏厚内的项：折叠进"更多"层的项不响应点击。
    pub fn index_at(&self, y: i32) -> Option<usize> {
        if y < 0 || y >= self.thickness {
            return None;
        }
        (0..self.count).find(|&index| {
            self.item_rect(index).is_some_and(|rect| {
                y >= rect.y && y < rect.y + rect.h && rect.y + rect.h <= self.thickness
            })
        })
    }

    /// 超出栏厚、需要折叠进"更多"层的项数（B2 溢出层后置，此处只给计数）。
    pub fn overflow(&self) -> usize {
        (0..self.count)
            .filter(|&index| {
                self.item_rect(index)
                    .is_some_and(|rect| rect.y + rect.h > self.thickness)
            })
            .count()
    }

    /// 键盘遍历命中的项下标：`Tab` 向前、`Shift+Tab` 向后，首尾循环。
    ///
    /// `current` 为 `None` 时从首项（向前）或末项（向后）进入；无可聚焦项返回 `None`。
    pub fn step(&self, current: Option<usize>, forward: bool) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        let last = self.count - 1;
        Some(match current {
            None => {
                if forward {
                    0
                } else {
                    last
                }
            }
            Some(index) if index > last => 0,
            Some(index) => {
                if forward {
                    if index == last {
                        0
                    } else {
                        index + 1
                    }
                } else if index == 0 {
                    last
                } else {
                    index - 1
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_follow_dpi() {
        let base = BarMetrics::for_thickness(48, 96);
        assert_eq!(base.icon, 28);
        assert_eq!(base.gap, 8);
        assert_eq!(base.width, 40);

        // 150% 缩放：图标 42 / 间距 12 / 栏厚 72 → 宽 60。
        let scaled = BarMetrics::for_thickness(72, 144);
        assert_eq!(scaled.icon, 42);
        assert_eq!(scaled.gap, 12);
        assert_eq!(scaled.width, 60);
    }

    #[test]
    fn zero_dpi_falls_back_to_baseline() {
        assert_eq!(BarMetrics::for_thickness(48, 0).icon, 28);
    }

    #[test]
    fn empty_column_has_no_rects() {
        let layout = BarLayout::new(0, 48, 96);
        assert!(layout.item_rect(0).is_none());
        assert_eq!(layout.index_at(0), None);
        assert_eq!(layout.overflow(), 0);
    }

    #[test]
    fn single_item_is_vertically_centered() {
        let layout = BarLayout::new(1, 48, 96);
        let rect = layout.item_rect(0);
        assert_eq!(rect.map(|rect| rect.y), Some((48 - 28) / 2));
        assert_eq!(rect.map(|rect| rect.w), Some(40));
        assert_eq!(rect.map(|rect| rect.x), Some((48 - 40) / 2));
    }

    #[test]
    fn items_are_pitch_apart_and_centered() {
        let layout = BarLayout::new(3, 144, 96);
        let pitch = 28 + 8;
        let total = 3 * pitch - 8;
        let top = (144 - total) / 2;
        for index in 0..3 {
            assert_eq!(
                layout.item_rect(index).map(|rect| rect.y),
                Some(top + index as i32 * pitch)
            );
        }
        assert_eq!(layout.overflow(), 0);
    }

    #[test]
    fn hit_test_distinguishes_gaps_and_outside() {
        let layout = BarLayout::new(2, 144, 96);
        let first_y = layout.item_rect(0).map(|rect| rect.y).unwrap_or(-1);
        let first_h = layout.item_rect(0).map(|rect| rect.h).unwrap_or(0);
        assert_eq!(layout.index_at(first_y), Some(0));
        assert_eq!(layout.index_at(first_y + first_h - 1), Some(0));
        // 落在两项之间的间距：不命中。
        assert_eq!(layout.index_at(first_y + first_h), None);
        assert_eq!(layout.index_at(-1), None);
        assert_eq!(layout.index_at(144), None);
    }

    #[test]
    fn overflow_counts_items_past_thickness() {
        // 48 厚只放得下 1 项（28 + 8 间距后第 2 项已越界）。
        let layout = BarLayout::new(3, 48, 96);
        assert_eq!(layout.item_rect(0).map(|rect| rect.y), Some(0));
        assert!(layout.overflow() >= 2);
    }

    #[test]
    fn builder_sets_state_flags() {
        let item = BarItem::new("clock", "时钟", Some("icon.ico".to_owned()))
            .with_running(true)
            .with_enabled(false);
        assert_eq!(item.key, "clock");
        assert!(item.running);
        assert!(!item.enabled);
    }

    #[test]
    fn a11y_name_appends_localized_status() {
        let idle = BarItem::new("clock", "时钟", None);
        assert_eq!(idle.a11y_name(), "时钟");
        let running = idle.clone().with_status("正在运行");
        assert_eq!(running.a11y_name(), "时钟 正在运行");
    }

    #[test]
    fn step_wraps_in_both_directions() {
        let layout = BarLayout::new(3, 144, 96);
        // 无焦点时从两端进入。
        assert_eq!(layout.step(None, true), Some(0));
        assert_eq!(layout.step(None, false), Some(2));
        // 首尾循环。
        assert_eq!(layout.step(Some(0), false), Some(2));
        assert_eq!(layout.step(Some(2), true), Some(0));
        assert_eq!(layout.step(Some(1), true), Some(2));
        assert_eq!(layout.step(Some(1), false), Some(0));
        // 越界下标回到首项；空列无焦点。
        assert_eq!(layout.step(Some(9), true), Some(0));
        assert_eq!(BarLayout::new(0, 48, 96).step(None, true), None);
    }
}
