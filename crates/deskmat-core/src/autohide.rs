//! 主栏自动隐藏：仿 Win11 任务栏「自动隐藏」的状态机与几何口径。
//!
//! 只做纯计算，不含定时器和窗口操作：平台层按帧调 [`AutoHide::tick`]，把
//! [`AutoHide::offset`] 应用成窗口的横向偏移；指针进入/离开边沿时调
//! [`AutoHide::request_reveal`] / [`AutoHide::request_hide`]。
//!
//! 口径与任务栏一致：
//! - 隐藏后仍留 [`AutoHide::strip`] 宽的一条「边条」可被指针碰到；
//! - 指针贴到边条即滑出，滑出后完整占位；
//! - 指针离开栏体并停留 [`HIDE_DELAY_MS`] 才滑回，避免边缘误触。

/// 指针离开后到开始收起之间的等待（毫秒），对应任务栏的「停一下再收」。
pub const HIDE_DELAY_MS: u64 = 400;

/// 边条宽度（96 DPI 逻辑像素）；隐藏后留在屏幕边缘、可被指针碰到的宽度。
pub const STRIP_LOGICAL: i32 = 2;

/// 自动隐藏所处的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoHidePhase {
    /// 完全显示。
    Shown,
    /// 正在滑入（收起中）。
    Hiding,
    /// 完全隐藏，只剩边条。
    Hidden,
    /// 正在滑出（展开中）。
    Revealing,
}

/// 自动隐藏状态机。
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoHide {
    enabled: bool,
    thickness: i32,
    strip: i32,
    /// 横向偏移：0 = 完全显示；`thickness - strip` = 完全隐藏。
    offset: i32,
    phase: AutoHidePhase,
}

impl AutoHide {
    /// 新建状态机；`thickness` 与 `strip` 都是物理像素。
    pub fn new(thickness: i32, strip: i32, enabled: bool) -> Self {
        let thickness = thickness.max(1);
        let strip = clamp_strip(strip, thickness);
        Self {
            enabled,
            thickness,
            strip,
            offset: 0,
            phase: AutoHidePhase::Shown,
        }
    }

    /// 是否启用自动隐藏。
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// 边条宽度（物理像素）。
    pub fn strip(&self) -> i32 {
        self.strip
    }

    /// 栏厚（物理像素）。
    pub fn thickness(&self) -> i32 {
        self.thickness
    }

    /// 当前横向偏移（物理像素）：0 = 完全显示。
    pub fn offset(&self) -> i32 {
        self.offset
    }

    /// 完全隐藏时的偏移上限。
    pub fn hidden_offset(&self) -> i32 {
        (self.thickness - self.strip).max(0)
    }

    /// 当前阶段。
    pub fn phase(&self) -> AutoHidePhase {
        self.phase
    }

    /// 是否已经完全隐藏（只剩边条）。
    pub fn is_fully_hidden(&self) -> bool {
        self.phase == AutoHidePhase::Hidden
    }

    /// 指针到屏幕边缘的距离是否落在边条内（隐藏时唯一的唤醒热区）。
    pub fn hits_strip(&self, distance_to_edge: i32) -> bool {
        (0..=self.strip).contains(&distance_to_edge)
    }

    /// 指针是否仍在栏体范围内（用于判断"离开"而不是"在栏内换格"）。
    pub fn inside_bar(&self, distance_to_edge: i32) -> bool {
        (0..=self.thickness).contains(&distance_to_edge)
    }

    /// 请求滑出（指针贴到边条 / 收到展开命令）。
    ///
    /// 返回是否真的进入了新的阶段；已显示或正在滑出时返回 `false`，
    /// 保证平台层只在必要时起定时器。
    pub fn request_reveal(&mut self) -> bool {
        if !self.enabled
            || self.phase == AutoHidePhase::Shown
            || self.phase == AutoHidePhase::Revealing
        {
            return false;
        }
        self.phase = AutoHidePhase::Revealing;
        true
    }

    /// 请求收起（指针离开栏体且已过 [`HIDE_DELAY_MS`]）。
    ///
    /// 返回是否真的进入了新的阶段；已隐藏或正在收起时返回 `false`。
    pub fn request_hide(&mut self) -> bool {
        if !self.enabled
            || self.phase == AutoHidePhase::Hidden
            || self.phase == AutoHidePhase::Hiding
        {
            return false;
        }
        self.phase = AutoHidePhase::Hiding;
        true
    }

    /// 推进一帧动画。
    ///
    /// `step` 为本帧最大位移（物理像素，平台层按栏厚派生成 2~8）。返回值：
    /// * `Some(phase)` —— 本帧到达端点，阶段切换为 `Hidden` / `Shown`；
    /// * `None` —— 仍在移动或静止。
    pub fn tick(&mut self, step: i32) -> Option<AutoHidePhase> {
        let step = step.max(1);
        match self.phase {
            AutoHidePhase::Hiding => {
                let limit = self.hidden_offset();
                if self.offset + step >= limit {
                    self.offset = limit;
                    self.phase = AutoHidePhase::Hidden;
                    Some(AutoHidePhase::Hidden)
                } else {
                    self.offset += step;
                    None
                }
            }
            AutoHidePhase::Revealing => {
                if self.offset - step <= 0 {
                    self.offset = 0;
                    self.phase = AutoHidePhase::Shown;
                    Some(AutoHidePhase::Shown)
                } else {
                    self.offset -= step;
                    None
                }
            }
            AutoHidePhase::Shown | AutoHidePhase::Hidden => None,
        }
    }

    /// 是否还有未走完的动画（平台层据此决定是否继续跑定时器）。
    pub fn is_animating(&self) -> bool {
        matches!(self.phase, AutoHidePhase::Hiding | AutoHidePhase::Revealing)
    }

    /// 开关自动隐藏；关闭时立刻复位到完全显示并返回是否需要重排窗口。
    pub fn set_enabled(&mut self, enabled: bool) -> bool {
        if self.enabled == enabled {
            return false;
        }
        self.enabled = enabled;
        if !enabled {
            let moved = self.offset != 0;
            self.offset = 0;
            self.phase = AutoHidePhase::Shown;
            return moved;
        }
        self.phase = AutoHidePhase::Shown;
        false
    }

    /// 栏厚变化（DPI / 缩放改变）时更新几何；偏移量按新上限夹取。
    pub fn set_thickness(&mut self, thickness: i32, strip: i32) {
        self.thickness = thickness.max(1);
        self.strip = clamp_strip(strip, self.thickness);
        self.offset = self.offset.clamp(0, self.hidden_offset());
        if self.offset == 0 && self.phase == AutoHidePhase::Hidden {
            self.phase = AutoHidePhase::Shown;
        }
    }
}

/// 边条宽度夹取：至少 1px，最多到「栏厚 - 1」，栏厚只有 1px 时取 1。
fn clamp_strip(strip: i32, thickness: i32) -> i32 {
    let max = (thickness - 1).max(1);
    strip.clamp(1, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_state_stays_shown() {
        let mut state = AutoHide::new(48, 2, false);
        assert!(!state.request_hide());
        assert!(!state.request_reveal());
        assert_eq!(state.offset(), 0);
        assert_eq!(state.phase(), AutoHidePhase::Shown);
    }

    #[test]
    fn hide_then_show_walks_through_phases() {
        let mut state = AutoHide::new(48, 2, true);
        assert!(state.request_hide(), "首次请求收起应生效");
        assert_eq!(state.phase(), AutoHidePhase::Hiding);
        // 每帧 8px：48-2=46 → 6 帧。
        let mut frames = 0;
        while state.is_animating() && frames < 20 {
            state.tick(8);
            frames += 1;
        }
        assert_eq!(state.phase(), AutoHidePhase::Hidden);
        assert_eq!(state.offset(), 46, "完全隐藏后只留 2px 边条");
        assert!(state.is_fully_hidden());

        assert!(state.request_reveal(), "隐藏后应能被唤醒");
        let mut frames = 0;
        while state.is_animating() && frames < 20 {
            state.tick(8);
            frames += 1;
        }
        assert_eq!(state.phase(), AutoHidePhase::Shown);
        assert_eq!(state.offset(), 0);
    }

    #[test]
    fn repeated_requests_are_idempotent() {
        let mut state = AutoHide::new(48, 2, true);
        assert!(state.request_hide());
        assert!(!state.request_hide(), "已在收起中，不应重复触发");
        assert!(state.request_reveal(), "收起途中仍可反悔展开");
        assert!(!state.request_reveal());
    }

    #[test]
    fn tick_reports_terminal_phase_once() {
        let mut state = AutoHide::new(48, 2, true);
        state.request_hide();
        let mut terminal = Vec::new();
        for _ in 0..10 {
            if let Some(phase) = state.tick(100) {
                terminal.push(phase);
            }
        }
        assert_eq!(terminal, vec![AutoHidePhase::Hidden], "端点只报一次");
    }

    #[test]
    fn strip_and_bar_hit_testing() {
        let state = AutoHide::new(48, 2, true);
        assert!(state.hits_strip(0));
        assert!(state.hits_strip(2));
        assert!(!state.hits_strip(3), "边条外不算唤醒");
        assert!(state.inside_bar(48));
        assert!(!state.inside_bar(49));
    }

    #[test]
    fn disabling_snaps_back_to_shown() {
        let mut state = AutoHide::new(48, 2, true);
        state.request_hide();
        for _ in 0..10 {
            state.tick(8);
        }
        assert_eq!(state.phase(), AutoHidePhase::Hidden);
        assert!(state.set_enabled(false), "隐藏态关掉开关需要重排窗口");
        assert_eq!(state.offset(), 0);
        assert_eq!(state.phase(), AutoHidePhase::Shown);
        assert!(!state.set_enabled(false), "重复关闭不应再报变化");
    }

    #[test]
    fn thickness_change_clamps_offset_and_strip() {
        let mut state = AutoHide::new(48, 2, true);
        state.request_hide();
        for _ in 0..10 {
            state.tick(8);
        }
        state.set_thickness(72, 3);
        assert_eq!(state.hidden_offset(), 69);
        assert_eq!(state.offset(), 46, "仍在隐藏态，偏移沿用旧值但被上限夹取");
        state.set_thickness(20, 40);
        assert_eq!(state.strip(), 19, "边条不能宽过栏");
        assert!(state.offset() <= state.hidden_offset());
    }

    #[test]
    fn tiny_thickness_keeps_state_machine_sane() {
        let mut state = AutoHide::new(1, 2, true);
        assert_eq!(state.strip(), 1, "栏厚不足时边条至少 1px");
        assert_eq!(state.hidden_offset(), 0);
        assert!(state.request_hide());
        assert_eq!(
            state.tick(1),
            Some(AutoHidePhase::Hidden),
            "偏移上限为 0 时立即到位"
        );
    }
}
