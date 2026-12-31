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

/// 主栏上的一个可视单元：普通项或「更多」入口。
///
/// 溢出时每页最后一个格子换成 [`BarTile::More`]，点击翻到下一页，从而形成多层分页：
/// 第 0 页放前 `page_len` 项，第 1 页接着放，直到放完；不溢出时整列一页、没有「更多」。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarTile {
    /// 普通项，值是 `items` 里的全局下标。
    Item(usize),
    /// 「更多」入口：翻到 `page` 页，本页之后还剩 `hidden` 项。
    More {
        /// 点击后应切换到的页码（已按页数取模，末页回到第 0 页）。
        page: usize,
        /// 本页之后仍未展示的项数。
        hidden: usize,
    },
}

/// 一列图标在栏内的垂直布局。
///
/// 整列在栏的**纵向长度**（`length`）内垂直居中；`count` 为 0 时没有任何矩形。
/// 项高等于图标边长，项间距取 [`BarMetrics::gap`]，因此第 `i` 项的顶边是
/// `top + i * (icon + gap)`。横向位置由栏厚（`thickness`）决定：图标列在栏宽内居中。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarLayout {
    count: usize,
    thickness: i32,
    length: i32,
    metrics: BarMetrics,
}

impl BarLayout {
    /// 按项数、栏厚、栏的纵向长度与 DPI 建立布局。
    ///
    /// `thickness` 是栏的横向厚度（决定图标边长与可点击宽度），`length` 是栏沿屏幕边缘
    /// 的纵向长度（决定一列能放几项、整列如何居中）。
    pub fn new(count: usize, thickness: i32, length: i32, dpi: u32) -> Self {
        Self {
            count,
            thickness,
            length,
            metrics: BarMetrics::for_thickness(thickness, dpi),
        }
    }

    /// 几何令牌。
    pub fn metrics(&self) -> BarMetrics {
        self.metrics
    }

    /// 栏厚（物理像素，横向）。
    pub fn thickness(&self) -> i32 {
        self.thickness
    }

    /// 栏的纵向长度（物理像素）。
    pub fn length(&self) -> i32 {
        self.length
    }

    /// 项数。
    pub fn count(&self) -> usize {
        self.count
    }

    /// 整列顶端坐标：垂直居中，放不下时贴顶（多出的项计入 [`Self::overflow`]）。
    fn top(&self) -> i32 {
        self.top_for(self.count)
    }

    /// 按给定格数算顶端坐标：整列垂直居中，放不下时贴顶。
    fn top_for(&self, slots: usize) -> i32 {
        if slots == 0 {
            return 0;
        }
        let pitch = self.metrics.icon + self.metrics.gap;
        let total = slots as i32 * pitch - self.metrics.gap;
        ((self.length - total) / 2).max(0)
    }

    /// 一列能完整放下的项数（不含「更多」占位）；纵向长度不足一个图标时为 0。
    pub fn capacity(&self) -> usize {
        let icon = self.metrics.icon;
        if icon <= 0 || icon > self.length {
            return 0;
        }
        let pitch = (icon + self.metrics.gap).max(1);
        (1 + (self.length - icon) / pitch) as usize
    }

    /// 是否溢出出页：容量至少 2（留得出「更多」格）且项数超过整列容量。
    ///
    /// 容量只剩 1 格时不显示「更多」入口——那样会把唯一可见项也挤掉。
    pub fn has_overflow(&self) -> bool {
        self.capacity() >= 2 && self.count > self.capacity()
    }

    /// 每页展示的项数：不溢出时为整列项数；溢出时让出一格给「更多」。
    pub fn page_len(&self) -> usize {
        if !self.has_overflow() {
            return self.count;
        }
        self.capacity().saturating_sub(1).max(1)
    }

    /// 分页数：不溢出为 1 页（空列为 0 页）；溢出时按 `page_len` 向上取整。
    pub fn page_count(&self) -> usize {
        let len = self.page_len();
        if len == 0 {
            0
        } else {
            self.count.div_ceil(len)
        }
    }

    /// 页码规范化：越界或末页之后回到 0，空列固定为 0。
    pub fn normalize_page(&self, page: usize) -> usize {
        let pages = self.page_count();
        if pages == 0 {
            0
        } else {
            page % pages
        }
    }

    /// 某页展示的项下标区间 `[start, end)`。
    pub fn page_items(&self, page: usize) -> (usize, usize) {
        let len = self.page_len();
        if len == 0 {
            return (0, 0);
        }
        let start = self.normalize_page(page) * len;
        (start, (start + len).min(self.count))
    }

    /// 某页的可视单元列表：项按顺序排列，未放完时末尾追加一个「更多」。
    pub fn page_tiles(&self, page: usize) -> Vec<BarTile> {
        let (start, end) = self.page_items(page);
        let mut tiles: Vec<BarTile> = (start..end).map(BarTile::Item).collect();
        if end < self.count {
            let next = self.normalize_page(self.normalize_page(page) + 1);
            tiles.push(BarTile::More {
                page: next,
                hidden: self.count - end,
            });
        }
        tiles
    }

    /// 某页第 `slot` 个单元的点击矩形；越界或该格放不下时返回 `None`。
    pub fn tile_rect(&self, page: usize, slot: usize) -> Option<Rect> {
        let slots = self.page_tiles(page).len();
        if slot >= slots {
            return None;
        }
        let pitch = self.metrics.icon + self.metrics.gap;
        let x = ((self.thickness - self.metrics.width) / 2).max(0);
        let y = self.top_for(slots) + slot as i32 * pitch;
        let rect = Rect::new(x, y, self.metrics.width, self.metrics.icon);
        if rect.y + rect.h > self.length {
            return None;
        }
        Some(rect)
    }

    /// 某页按栏内纵坐标命中的单元；落在间距、栏外或折叠格返回 `None`。
    pub fn tile_at(&self, page: usize, y: i32) -> Option<BarTile> {
        if y < 0 || y >= self.length {
            return None;
        }
        let tiles = self.page_tiles(page);
        (0..tiles.len()).find_map(|slot| {
            let rect = self.tile_rect(page, slot)?;
            (y >= rect.y && y < rect.y + rect.h).then_some(tiles[slot])
        })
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
        if y < 0 || y >= self.length {
            return None;
        }
        (0..self.count).find(|&index| {
            self.item_rect(index).is_some_and(|rect| {
                y >= rect.y && y < rect.y + rect.h && rect.y + rect.h <= self.length
            })
        })
    }

    /// 超出栏厚、需要折叠进"更多"层的项数（B2 溢出层后置，此处只给计数）。
    pub fn overflow(&self) -> usize {
        (0..self.count)
            .filter(|&index| {
                self.item_rect(index)
                    .is_some_and(|rect| rect.y + rect.h > self.length)
            })
            .count()
    }

    /// 键盘遍历命中的项下标：`Tab` 向前、`Shift+Tab` 向后，首尾循环。
    ///
    /// `current` 为 `None` 时从首项（向前）或末项（向后）进入；无可聚焦项返回 `None`。
    pub fn step(&self, current: Option<usize>, forward: bool) -> Option<usize> {
        Self::step_in(self.count, current, forward)
    }

    /// 在给定长度里做首尾循环的键盘步进。
    ///
    /// 溢出分页时一页只有 `page_tiles(page).len()` 个单元（含「更多」格），
    /// 键盘遍历必须按页内单元数走，不能按整列项数走。
    pub fn step_in(len: usize, current: Option<usize>, forward: bool) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let last = len - 1;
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
    fn tile_rect_is_horizontal_centered_inside_thickness() {
        // 150%：栏厚 72 → 图标 42 / 宽 60；栏的纵向长度 1432 只影响纵向排布，
        // 绝不能参与横向居中（否则格子会算成 1420 宽，图标被画到窗口外）。
        let layout = BarLayout::new(33, 72, 1432, 144);
        let rect = layout.tile_rect(0, 0);
        assert_eq!(rect.map(|r| r.x), Some((72 - 60) / 2));
        assert_eq!(rect.map(|r| r.w), Some(60));
        assert_eq!(rect.map(|r| r.h), Some(42));
        assert!(rect.is_some_and(|r| r.x + r.w <= 72), "格子必须落在栏宽内");
        assert_eq!(layout.thickness(), 72);
        assert_eq!(layout.length(), 1432);
        assert!(layout.has_overflow());
    }

    #[test]
    fn empty_column_has_no_rects() {
        let layout = BarLayout::new(0, 48, 48, 96);
        assert!(layout.item_rect(0).is_none());
        assert_eq!(layout.index_at(0), None);
        assert_eq!(layout.overflow(), 0);
    }

    #[test]
    fn single_item_is_vertically_centered() {
        let layout = BarLayout::new(1, 48, 48, 96);
        let rect = layout.item_rect(0);
        assert_eq!(rect.map(|rect| rect.y), Some((48 - 28) / 2));
        assert_eq!(rect.map(|rect| rect.w), Some(40));
        assert_eq!(rect.map(|rect| rect.x), Some((48 - 40) / 2));
    }

    #[test]
    fn items_are_pitch_apart_and_centered() {
        let layout = BarLayout::new(3, 48, 144, 96);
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
        let layout = BarLayout::new(2, 48, 144, 96);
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
        let layout = BarLayout::new(3, 48, 48, 96);
        assert_eq!(layout.item_rect(0).map(|rect| rect.y), Some(0));
        assert!(layout.overflow() >= 2);
    }

    #[test]
    fn capacity_follows_pitch_and_thickness() {
        // 96 DPI：图标 28 + 间距 8 → 步距 36；栏厚 144 放得下 4 项（28+36*3=136）。
        assert_eq!(BarLayout::new(0, 48, 144, 96).capacity(), 4);
        // 刚好一格：28 → 1 项。
        assert_eq!(BarLayout::new(0, 48, 28, 96).capacity(), 1);
        // 比一个图标还矮：0 项。
        assert_eq!(BarLayout::new(0, 48, 20, 96).capacity(), 0);
    }

    #[test]
    fn pagination_splits_items_into_layers() {
        // 栏厚 144 → 容量 4；溢出时每页 3 项 + 1 个「更多」。
        let layout = BarLayout::new(10, 48, 144, 96);
        assert!(layout.has_overflow());
        assert_eq!(layout.page_len(), 3);
        assert_eq!(layout.page_count(), 4);
        assert_eq!(layout.page_items(0), (0, 3));
        assert_eq!(layout.page_items(1), (3, 6));
        assert_eq!(layout.page_items(3), (9, 10));

        // 第 0 页：3 项 + 更多（指向第 1 页，剩 7 项）。
        let first = layout.page_tiles(0);
        assert_eq!(first.len(), 4);
        assert_eq!(first[0], BarTile::Item(0));
        assert_eq!(first[3], BarTile::More { page: 1, hidden: 7 });
        // 末页刚好放完：没有「更多」。
        let last = layout.page_tiles(3);
        assert_eq!(last, vec![BarTile::Item(9)]);
    }

    #[test]
    fn non_overflow_column_is_single_page_without_more_tile() {
        let layout = BarLayout::new(4, 48, 144, 96);
        assert!(!layout.has_overflow());
        assert_eq!(layout.page_count(), 1);
        assert_eq!(layout.page_items(0), (0, 4));
        assert_eq!(layout.page_tiles(0).len(), 4);
        // 页码越界回卷到 0；空列 0 页。
        assert_eq!(layout.normalize_page(5), 0);
        assert_eq!(BarLayout::new(0, 48, 144, 96).page_count(), 0);
    }

    #[test]
    fn single_slot_column_keeps_item_and_skips_more_tile() {
        // 容量只剩 1 格时不显示「更多」，否则唯一可见项也会被挤掉。
        let layout = BarLayout::new(3, 48, 28, 96);
        assert_eq!(layout.capacity(), 1);
        assert!(!layout.has_overflow());
        assert_eq!(layout.page_tiles(0).len(), 3);
        assert_eq!(layout.tile_at(0, 0), Some(BarTile::Item(0)));
    }

    #[test]
    fn tile_hit_test_maps_slots_to_tiles() {
        let layout = BarLayout::new(10, 48, 144, 96);
        let first = layout.tile_rect(0, 0).map(|r| r.y + r.h / 2).unwrap_or(-1);
        assert_eq!(layout.tile_at(0, first), Some(BarTile::Item(0)));
        // 第 4 格是「更多」；它之后没有第 5 格。
        let more = layout.tile_rect(0, 3).map(|r| r.y + r.h / 2).unwrap_or(-1);
        assert_eq!(
            layout.tile_at(0, more),
            Some(BarTile::More { page: 1, hidden: 7 })
        );
        assert!(layout.tile_rect(0, 4).is_none());
        // 第 1 页首格对应全局第 4 项。
        let page_one = layout.tile_rect(1, 0).map(|r| r.y + r.h / 2).unwrap_or(-1);
        assert_eq!(layout.tile_at(1, page_one), Some(BarTile::Item(3)));
    }

    #[test]
    fn step_in_walks_page_slots() {
        // 溢出页里最后一个单元是「更多」，Tab 也要能走到它。
        assert_eq!(BarLayout::step_in(4, Some(2), true), Some(3));
        assert_eq!(BarLayout::step_in(4, Some(3), true), Some(0));
        assert_eq!(BarLayout::step_in(4, None, false), Some(3));
        assert_eq!(BarLayout::step_in(0, None, true), None);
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
        let layout = BarLayout::new(3, 48, 144, 96);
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
        assert_eq!(BarLayout::new(0, 48, 48, 96).step(None, true), None);
    }
}
