//! 主栏图标列的视图模型与纯布局计算。
//!
//! 平台无关：图标资源与绘制留在平台层，本模块只回答三个问题——
//! 主栏上有哪些项（[`BarItem`]）、这一列如何排布（[`BarLayout`]）、
//! 某个坐标落在第几项（[`BarLayout::index_at`]）。
//!
//! **几何口径**：所有尺寸都是物理像素，按 DPI 从 96 基准派生，数值对齐 Win11 任务栏
//! （48 厚、44 格距、24 图标），只是把任务栏的横条整体旋转 90° 贴到屏幕右缘——
//! 因此格子沿栏的**纵向**排布，运行指示条是竖向胶囊、贴在图标靠屏幕内侧的一边。
//! 栏内整列垂直居中，超出栏长（需要折叠进"更多"层）的项只计数，不在本模块裁剪。

use crate::badge::Progress;
use crate::types::Rect;

/// 主栏图标列的几何令牌（物理像素）。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarMetrics {
    /// 图标绘制边长（Win11 任务栏口径：96 DPI 下 24）。
    pub icon: i32,
    /// 单个格子的纵向步距（含图标与上下留白；96 DPI 下 44）。
    pub slot: i32,
    /// 格子宽度，等于栏厚（Win11 任务栏里格子横向占满栏高）。
    pub width: i32,
    /// 悬停 / 按下底色的内缩量（96 DPI 下 2）。
    pub inset: i32,
}

impl BarMetrics {
    /// 按栏厚与 DPI 派生几何令牌。
    ///
    /// 96 DPI 基准：48 厚栏 → 24 图标 / 44 格距 / 48 宽 / 2 内缩。
    /// DPI 为 0 时按 96 处理。
    pub fn for_thickness(thickness: i32, dpi: u32) -> Self {
        let icon = scale(24, dpi);
        let slot = scale(44, dpi);
        let inset = scale(2, dpi);
        Self {
            icon,
            slot,
            width: thickness.max(icon),
            inset,
        }
    }

    /// 运行指示条的长边（胶囊沿栏方向，96 DPI 下 16）。
    pub fn indicator_len(self) -> i32 {
        (self.icon * 2 / 3).max(scale(3, 96))
    }

    /// 运行指示条的短边（胶囊厚度，96 DPI 下 3）。
    pub fn indicator_thickness(self) -> i32 {
        ((self.icon * 3 + 12) / 24).max(2)
    }

    /// 图标与运行指示条之间的留白（96 DPI 下 4）。
    pub fn indicator_gap(self) -> i32 {
        (self.icon / 6).max(2)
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
    /// 是否处于运行（激活成功）状态，决定图标下方的指示条。
    pub running: bool,
    /// 是否可交互；加载失败 / 版本不兼容时为 `false`，平台层绘禁用态。
    pub enabled: bool,
    /// 是否处于前台（焦点窗口属于该插件），决定指示条用强调色。
    ///
    /// 与任务栏同口径：运行中但未聚焦用中性色，前台窗口对应的项用强调色。
    pub active: bool,
    /// 本地化的运行状态文案（如"正在运行"/"已停止"），由编排层按当前语言填入；
    /// 为空时读屏名称只报 [`Self::label`]。平台层不感知语言，只做拼接。
    pub status: String,
    /// 本地化的动作提示（悬停浮层的第三行），如"点击打开"/"插件不可用"。
    ///
    /// 与 [`Self::status`] 一样由编排层按当前语言填入；为空时浮层只显示前两行。
    pub hint: String,
    /// 徽标数字（未读 / 待办计数）；`None` 与 `0` 都不画，`>99` 显示 `99+`。
    ///
    /// 由插件经 `PluginContext::set_badge` 表态、编排层搬到这里，平台层只负责画。
    pub badge: Option<u32>,
    /// 图标进度；`None` 不画，[`Progress::Indeterminate`] 画不确定态。
    ///
    /// 与徽标同一条链路（`PluginContext::set_progress`）。
    pub progress: Option<Progress>,
}

impl BarItem {
    /// 构造一项，默认 `running = false`、`active = false`、`enabled = true`、无状态文案。
    pub fn new(key: impl Into<String>, label: impl Into<String>, icon: Option<String>) -> Self {
        Self {
            key: key.into(),
            label: label.into(),
            icon,
            running: false,
            active: false,
            enabled: true,
            status: String::new(),
            hint: String::new(),
            badge: None,
            progress: None,
        }
    }

    /// 设置运行状态（链式）。
    pub fn with_running(mut self, running: bool) -> Self {
        self.running = running;
        self
    }

    /// 设置前台状态（链式）；前台项隐含运行中。
    pub fn with_active(mut self, active: bool) -> Self {
        self.active = active;
        if active {
            self.running = true;
        }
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

    /// 设置本地化动作提示（链式），供悬停浮层的第三行使用。
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }

    /// 设置徽标数字（链式）；`0` 与 `None` 等价，都不画。
    pub fn with_badge(mut self, count: Option<u32>) -> Self {
        self.badge = count.filter(|value| *value > 0);
        self
    }

    /// 设置图标进度（链式）；`None` 清除。
    pub fn with_progress(mut self, progress: Option<Progress>) -> Self {
        self.progress = progress;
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
/// 格子高度取 [`BarMetrics::slot`]，因此第 `i` 格的顶边是 `top + i * slot`。
/// 横向位置直接铺满栏厚（Win11 任务栏里格子也占满栏的横向厚度）。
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
    ///
    /// 与 Win11 任务栏的居中一组同口径：格子之间没有额外间距，只有首尾各半格留白。
    fn top_for(&self, slots: usize) -> i32 {
        if slots == 0 {
            return 0;
        }
        let total = slots as i32 * self.metrics.slot;
        ((self.length - total) / 2).max(0)
    }

    /// 一列能完整放下的项数（不含「更多」占位）；纵向长度不足一格时为 0。
    pub fn capacity(&self) -> usize {
        let slot = self.metrics.slot;
        if slot <= 0 || slot > self.length {
            return 0;
        }
        (self.length / slot) as usize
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

    /// 某个单元在栏内的**格子**矩形（占满栏厚、高度为格距）；越界返回 `None`。
    pub fn tile_rect(&self, page: usize, slot: usize) -> Option<Rect> {
        let slots = self.page_tiles(page).len();
        if slot >= slots {
            return None;
        }
        let y = self.top_for(slots) + slot as i32 * self.metrics.slot;
        let rect = Rect::new(0, y, self.metrics.width, self.metrics.slot);
        if rect.y + rect.h > self.length {
            return None;
        }
        Some(rect)
    }

    /// 格子里的图标矩形：在格子内水平、垂直居中（Win11 任务栏口径）。
    pub fn icon_rect(&self, slot: Rect) -> Rect {
        let icon = self.metrics.icon.min(slot.w).min(slot.h);
        Rect::new(
            slot.x + (slot.w - icon) / 2,
            slot.y + (slot.h - icon) / 2,
            icon,
            icon,
        )
    }

    /// 悬停 / 按下底色矩形：格子内缩，Win11 任务栏的圆角胶囊感由平台层描圆角。
    pub fn hover_rect(&self, slot: Rect) -> Rect {
        let inset = self.metrics.inset.min(slot.w / 2).min(slot.h / 2);
        Rect::new(
            slot.x + inset,
            slot.y + inset,
            (slot.w - inset * 2).max(1),
            (slot.h - inset * 2).max(1),
        )
    }

    /// 运行指示条矩形：竖向胶囊，贴在图标靠屏幕内侧（左）的一边，与任务栏横条旋转同构。
    ///
    /// 96 DPI 下：图标左边 12，指示条右边 12-4=8，宽 3，长 16，与图标同中心。
    pub fn indicator_rect(&self, slot: Rect) -> Rect {
        let icon = self.icon_rect(slot);
        let len = self.metrics.indicator_len().min(slot.h);
        let thickness = self.metrics.indicator_thickness();
        let gap = self.metrics.indicator_gap();
        let right = (icon.x - gap).max(slot.x + 1);
        let left = (right - thickness).max(slot.x);
        Rect::new(
            left,
            icon.y + (icon.h - len) / 2,
            (right - left).max(1),
            len,
        )
    }

    /// 某页按栏内纵坐标命中的单元；落在栏外或折叠格返回 `None`。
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

    /// 第 `index` 项的格子矩形；越界返回 `None`。
    pub fn item_rect(&self, index: usize) -> Option<Rect> {
        if index >= self.count {
            return None;
        }
        let y = self.top() + index as i32 * self.metrics.slot;
        Some(Rect::new(0, y, self.metrics.width, self.metrics.slot))
    }

    /// 按栏内纵坐标命中的项下标；落在栏外返回 `None`。
    ///
    /// 只命中完整落在栏内的项：折叠进"更多"层的项不响应点击。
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

    /// 超出栏长、需要折叠进"更多"层的项数（B2 溢出层后置，此处只给计数）。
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

/// 两组栏项是否「同一序列」：项数与逐项 `key` 都一致。
///
/// 名称、图标、角标、进度变化都算同一序列——插件自报状态时不该被当成「换了项集」，
/// 否则每刷一次角标就会把用户正在看的溢出页踢回第一页。
pub fn same_sequence(current: &[BarItem], next: &[BarItem]) -> bool {
    current.len() == next.len()
        && current
            .iter()
            .zip(next)
            .all(|(old, new)| old.key == new.key)
}

/// 项集刷新后的页码：同一序列保留原页（越界按布局夹回），换序列回到第 0 页。
///
/// 「换序列」意味着某个插件被装上 / 卸下 / 换位，此时原页码已无意义，回第 0 页是
/// 用户能预期的结果；而插件只是改了自己的角标/进度时，页面必须留在原处。
pub fn retained_page(
    current: &[BarItem],
    current_page: usize,
    next: &[BarItem],
    layout: &BarLayout,
) -> usize {
    if same_sequence(current, next) {
        layout.normalize_page(current_page)
    } else {
        0
    }
}

/// 影响读屏名称与状态的字段签名：只覆盖 `key` / `label` / `status` / `enabled` / `active`。
///
/// 角标与进度只改变画面、不改变播报文本，因此不进签名——插件高频更新进度时不该让
/// 读屏反复播报。签名只在同一进程内比较，不要求跨版本稳定。
pub fn name_signature(items: &[BarItem]) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    items.len().hash(&mut hasher);
    for item in items {
        item.key.hash(&mut hasher);
        item.label.hash(&mut hasher);
        item.status.hash(&mut hasher);
        item.enabled.hash(&mut hasher);
        item.active.hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metrics_follow_taskbar_and_dpi() {
        let base = BarMetrics::for_thickness(48, 96);
        assert_eq!(base.icon, 24, "96 DPI 图标对齐 Win11 任务栏的 24");
        assert_eq!(base.slot, 44, "格距对齐任务栏按钮的 44");
        assert_eq!(base.width, 48, "格子横向铺满栏厚");
        assert_eq!(base.inset, 2);

        // 150% 缩放：图标 36 / 格距 66 / 栏厚 72。
        let scaled = BarMetrics::for_thickness(72, 144);
        assert_eq!(scaled.icon, 36);
        assert_eq!(scaled.slot, 66);
        assert_eq!(scaled.width, 72);
        assert_eq!(scaled.inset, 3);
        assert_eq!(scaled.indicator_len(), 24);
        assert_eq!(scaled.indicator_thickness(), 5);
    }

    #[test]
    fn zero_dpi_falls_back_to_baseline() {
        assert_eq!(BarMetrics::for_thickness(48, 0).icon, 24);
    }

    #[test]
    fn slot_rect_fills_thickness_and_icon_is_centered() -> crate::Result<()> {
        // 150%：栏厚 72 → 格距 66 / 图标 36；栏的纵向长度只影响纵向排布。
        let layout = BarLayout::new(33, 72, 1432, 144);
        let Some(rect) = layout.tile_rect(0, 0) else {
            return Err(crate::Error::InvalidState("首格应存在".into()));
        };
        assert_eq!(rect.x, 0);
        assert_eq!(rect.w, 72);
        assert_eq!(rect.h, 66);
        let icon = layout.icon_rect(rect);
        assert_eq!(icon.x, (72 - 36) / 2, "图标横向居中");
        assert_eq!(icon.y, rect.y + (66 - 36) / 2, "图标纵向居中");
        assert_eq!(icon.w, 36);
        assert!(icon.x + icon.w <= 72, "图标必须落在栏宽内");
        assert_eq!(layout.thickness(), 72);
        assert_eq!(layout.length(), 1432);
        assert!(layout.has_overflow());
        Ok(())
    }

    #[test]
    fn indicator_is_vertical_pill_on_inner_side() -> crate::Result<()> {
        // 96 DPI：格子 48x44、图标 24 居中（x 12..36）；指示条贴左侧、竖放。
        let layout = BarLayout::new(1, 48, 44, 96);
        let Some(slot) = layout.item_rect(0) else {
            return Err(crate::Error::InvalidState("单项应存在".into()));
        };
        let icon = layout.icon_rect(slot);
        let pill = layout.indicator_rect(slot);
        assert_eq!(icon.x, 12);
        assert_eq!(pill.w, 3, "胶囊厚度 3");
        assert_eq!(pill.h, 16, "胶囊长边 16");
        assert_eq!(pill.x + pill.w, icon.x - 4, "与图标留白 4");
        assert_eq!(pill.x, icon.x - 4 - 3);
        assert_eq!(pill.y + pill.h / 2, icon.y + icon.h / 2, "胶囊与图标同中心");
        Ok(())
    }

    #[test]
    fn hover_rect_is_inset_within_slot() -> crate::Result<()> {
        let layout = BarLayout::new(1, 48, 44, 96);
        let Some(slot) = layout.item_rect(0) else {
            return Err(crate::Error::InvalidState("单项应存在".into()));
        };
        let hover = layout.hover_rect(slot);
        assert_eq!(hover.x, 2);
        assert_eq!(hover.y, slot.y + 2);
        assert_eq!(hover.w, 44);
        assert_eq!(hover.h, 40);
        Ok(())
    }

    #[test]
    fn empty_column_has_no_rects() {
        let layout = BarLayout::new(0, 48, 48, 96);
        assert!(layout.item_rect(0).is_none());
        assert_eq!(layout.index_at(0), None);
        assert_eq!(layout.overflow(), 0);
        assert_eq!(layout.capacity(), 1);
    }

    #[test]
    fn single_item_is_vertically_centered() -> crate::Result<()> {
        let layout = BarLayout::new(1, 48, 48, 96);
        let Some(rect) = layout.item_rect(0) else {
            return Err(crate::Error::InvalidState("单项应存在".into()));
        };
        assert_eq!(rect.y, (48 - 44) / 2);
        assert_eq!(rect.w, 48);
        Ok(())
    }

    #[test]
    fn items_are_slot_pitch_apart_and_centered() {
        let layout = BarLayout::new(3, 48, 144, 96);
        let total = 3 * 44;
        let top = (144 - total) / 2;
        for index in 0..3 {
            assert_eq!(
                layout.item_rect(index).map(|rect| rect.y),
                Some(top + index as i32 * 44)
            );
        }
        assert_eq!(layout.overflow(), 0);
    }

    #[test]
    fn hit_test_distinguishes_outside() {
        let layout = BarLayout::new(2, 48, 144, 96);
        let first_y = layout.item_rect(0).map(|rect| rect.y).unwrap_or(-1);
        assert_eq!(layout.index_at(first_y), Some(0));
        assert_eq!(layout.index_at(first_y + 43), Some(0));
        assert_eq!(layout.index_at(first_y + 44), Some(1), "相邻格无空隙");
        assert_eq!(layout.index_at(-1), None);
        assert_eq!(layout.index_at(144), None);
    }

    #[test]
    fn overflow_counts_items_past_bar_length() {
        // 48 长只放得下 1 格（44），第 2 项已越界。
        let layout = BarLayout::new(3, 48, 48, 96);
        assert_eq!(layout.capacity(), 1);
        assert_eq!(
            layout.item_rect(0).map(|rect| rect.y),
            Some(0),
            "放不下时贴顶"
        );
        assert!(layout.overflow() >= 2);
    }

    #[test]
    fn capacity_follows_slot() {
        // 96 DPI：格距 44；栏长 144 放得下 3 项。
        assert_eq!(BarLayout::new(0, 48, 144, 96).capacity(), 3);
        assert_eq!(BarLayout::new(0, 48, 44, 96).capacity(), 1);
        // 比一格还短：0 项。
        assert_eq!(BarLayout::new(0, 48, 40, 96).capacity(), 0);
    }

    #[test]
    fn pagination_splits_items_into_layers() {
        // 栏长 144 → 容量 3；溢出时每页 2 项 + 1 个「更多」。
        let layout = BarLayout::new(10, 48, 144, 96);
        assert!(layout.has_overflow());
        assert_eq!(layout.page_len(), 2);
        assert_eq!(layout.page_count(), 5);
        assert_eq!(layout.page_items(0), (0, 2));
        assert_eq!(layout.page_items(1), (2, 4));
        assert_eq!(layout.page_items(4), (8, 10));

        let first = layout.page_tiles(0);
        assert_eq!(first.len(), 3);
        assert_eq!(first[0], BarTile::Item(0));
        assert_eq!(first[2], BarTile::More { page: 1, hidden: 8 });
        let last = layout.page_tiles(4);
        assert_eq!(last, vec![BarTile::Item(8), BarTile::Item(9)]);
    }

    #[test]
    fn non_overflow_column_is_single_page_without_more_tile() {
        let layout = BarLayout::new(3, 48, 144, 96);
        assert!(!layout.has_overflow());
        assert_eq!(layout.page_count(), 1);
        assert_eq!(layout.page_items(0), (0, 3));
        assert_eq!(layout.page_tiles(0).len(), 3);
        assert_eq!(layout.normalize_page(5), 0);
        assert_eq!(BarLayout::new(0, 48, 144, 96).page_count(), 0);
    }

    #[test]
    fn single_slot_column_keeps_item_and_skips_more_tile() {
        let layout = BarLayout::new(3, 48, 44, 96);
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
        let more = layout.tile_rect(0, 2).map(|r| r.y + r.h / 2).unwrap_or(-1);
        assert_eq!(
            layout.tile_at(0, more),
            Some(BarTile::More { page: 1, hidden: 8 })
        );
        assert!(layout.tile_rect(0, 3).is_none());
        let page_one = layout.tile_rect(1, 0).map(|r| r.y + r.h / 2).unwrap_or(-1);
        assert_eq!(layout.tile_at(1, page_one), Some(BarTile::Item(2)));
    }

    #[test]
    fn step_in_walks_page_slots() {
        assert_eq!(BarLayout::step_in(3, Some(1), true), Some(2));
        assert_eq!(BarLayout::step_in(3, Some(2), true), Some(0));
        assert_eq!(BarLayout::step_in(3, None, false), Some(2));
        assert_eq!(BarLayout::step_in(0, None, true), None);
    }

    #[test]
    fn builder_sets_state_flags() {
        let item = BarItem::new("clock", "时钟", Some("icon.ico".to_owned()))
            .with_running(true)
            .with_enabled(false);
        assert_eq!(item.key, "clock");
        assert!(item.running);
        assert!(!item.active, "默认非前台");
        assert!(!item.enabled);
    }

    #[test]
    fn active_item_implies_running() {
        let item = BarItem::new("clock", "时钟", None).with_active(true);
        assert!(item.active);
        assert!(item.running, "前台项必须同时计入运行中");
        let cleared = item.with_running(false);
        assert!(!cleared.running, "显式停用仍以显式值为准");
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
        assert_eq!(layout.step(None, true), Some(0));
        assert_eq!(layout.step(None, false), Some(2));
        assert_eq!(layout.step(Some(0), false), Some(2));
        assert_eq!(layout.step(Some(2), true), Some(0));
        assert_eq!(layout.step(Some(1), true), Some(2));
        assert_eq!(layout.step(Some(1), false), Some(0));
        assert_eq!(layout.step(Some(9), true), Some(0));
        assert_eq!(BarLayout::new(0, 48, 48, 96).step(None, true), None);
    }

    #[test]
    fn same_sequence_ignores_state_but_tracks_keys() {
        let old = vec![
            BarItem::new("clock", "时钟", None),
            BarItem::new("mail", "邮件", None),
        ];
        // 只改状态 / 角标 / 进度 / 名称：仍是同一序列。
        let restyled = vec![
            BarItem::new("clock", "时钟", None).with_badge(Some(3)),
            BarItem::new("mail", "邮件（新）", None).with_progress(Some(Progress::permille(500))),
        ];
        assert!(same_sequence(&old, &restyled), "状态变化不算换序列");
        // 换序 / 增删：换序列。
        assert!(!same_sequence(&old, &[old[1].clone(), old[0].clone()]));
        assert!(!same_sequence(&old, &old[..1]));
        assert!(!same_sequence(
            &old,
            &[old[0].clone(), BarItem::new("sync", "同步", None),]
        ));
    }

    #[test]
    fn retained_page_keeps_page_when_only_state_changed() {
        // 150% 下栏长 1432 / 格距 66 → 整列容量 21 格，让出「更多」后每页 20 项，40 项 = 2 页。
        let layout = BarLayout::new(40, 72, 1432, 144);
        assert_eq!(layout.page_count(), 2, "构造前提：正好两页");
        let old: Vec<BarItem> = (0..40)
            .map(|index| BarItem::new(format!("p{index}"), format!("插件 {index}"), None))
            .collect();
        let restyled: Vec<BarItem> = old
            .iter()
            .cloned()
            .map(|item| item.with_badge(Some(2)))
            .collect();

        // 同一序列：用户停在第 1 页，刷一次角标不能把他踢回第 0 页。
        assert_eq!(retained_page(&old, 0, &restyled, &layout), 0);
        assert_eq!(retained_page(&old, 1, &restyled, &layout), 1);
        // 页码越界时按布局规范化（取模回绕），不是无条件归零。
        assert_eq!(retained_page(&old, 3, &restyled, &layout), 1);

        // 项集收缩到一页以内：页码规范化后归 0（此时只有一页，无「保留」可言）。
        let shrunk: Vec<BarItem> = old[..3].to_vec();
        let small = BarLayout::new(3, 72, 1432, 144);
        assert_eq!(small.page_count(), 1);
        assert_eq!(retained_page(&old, 1, &shrunk, &small), 0);

        // 换序列：回第 0 页。
        let replaced: Vec<BarItem> = (0..40)
            .map(|index| BarItem::new(format!("q{index}"), format!("插件 {index}"), None))
            .collect();
        assert_eq!(retained_page(&old, 1, &replaced, &layout), 0);
        // 空列：页码恒为 0。
        assert_eq!(retained_page(&old, 1, &[], &layout), 0);
    }

    #[test]
    fn name_signature_tracks_only_announced_fields() {
        let base = vec![
            BarItem::new("clock", "时钟", None).with_status("已停止"),
            BarItem::new("mail", "邮件", None).with_running(true),
        ];
        let baseline = name_signature(&base);

        // 角标 / 进度 / 图标只改画面，不该触发读屏重播。
        let decorated = vec![
            base[0].clone().with_badge(Some(9)),
            base[1].clone().with_progress(Some(Progress::permille(250))),
        ];
        assert_eq!(name_signature(&decorated), baseline, "角标与进度不进签名");

        // 名称 / 状态 / 启用态 / 前台态变化必须改签名（要重播）。
        let mut renamed_item = base[0].clone();
        renamed_item.label = "时钟（改）".to_owned();
        let renamed = vec![renamed_item, base[1].clone()];
        assert_ne!(name_signature(&renamed), baseline);
        let status_changed = vec![base[0].clone().with_status("正在运行"), base[1].clone()];
        assert_ne!(name_signature(&status_changed), baseline);
        let disabled = vec![base[0].clone().with_enabled(false), base[1].clone()];
        assert_ne!(name_signature(&disabled), baseline);
        let focused = vec![base[0].clone(), base[1].clone().with_active(true)];
        assert_ne!(name_signature(&focused), baseline);
        // 项数变化必然改签名。
        assert_ne!(name_signature(&base[..1]), baseline);
    }
}
