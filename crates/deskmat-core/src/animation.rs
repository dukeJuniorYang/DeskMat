//! 过渡动效：缓动曲线、帧进度与交叉淡入淡出状态机。
//!
//! 全部是纯计算与纯状态：**不读时钟、不碰窗口**。平台层用 `SetTimer` 按 [`FRAME_MS`]
//! 驱动，每帧把「距上一帧过了多少毫秒」喂进 [`Fade`] / [`HoverPill`]，再把本模块给出的
//! 进度落成像素混色（悬停胶囊）或窗口透明度（设置面板弹出）。
//!
//! 三条口径：
//!
//! 1. 时长是令牌（[`HOVER_FADE_MS`] / [`PANEL_POPUP_MS`]），不由各处自行拍数；
//! 2. 缓动统一 ease-out cubic —— 起步快、收尾慢，对齐 Win11 弹层观感；
//! 3. 系统关掉「在 Windows 中显示动画」时，调用方把时长传 0：本模块立即到位，
//!    需要减少动效的用户不必等渐变。

/// 一帧的标称时长（毫秒）：按 60Hz 驱动。
///
/// 丢帧时调用方应传**真实间隔**（上一帧到这一帧的实际毫秒数），本模块按真实间隔补进度，
/// 因此动画总时长不会因为系统合并定时器而变慢。
pub const FRAME_MS: u32 = 16;

/// 悬停胶囊淡入 / 淡出时长（毫秒）。
pub const HOVER_FADE_MS: u32 = 120;

/// 设置面板弹出淡入时长（毫秒）。
pub const PANEL_POPUP_MS: u32 = 150;

/// ease-out cubic：`1 - (1 - t)^3`。
///
/// 输入先夹到 `0.0..=1.0`；`t = 0` 得 0、`t = 1` 得 1，中段斜率递减。
pub fn ease_out(progress: f32) -> f32 {
    let t = progress.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    1.0 - inv * inv * inv
}

/// 把「已过毫秒 / 总时长」折算成 `0.0..=1.0` 的**缓动后**进度。
///
/// `duration_ms == 0` 视为瞬时完成（返回 1.0），供「关闭动画」场景直接到位。
pub fn progress(elapsed_ms: u32, duration_ms: u32) -> f32 {
    if duration_ms == 0 {
        return 1.0;
    }
    let linear = f64::from(elapsed_ms) / f64::from(duration_ms);
    ease_out(linear.clamp(0.0, 1.0) as f32)
}

/// 进度折算成 GDI 可用的 `0..=255` alpha。
///
/// 端点精确：进度 0 得 0、进度 1 得 255；其余按四舍五入，避免半透明层「永远差一格」。
pub fn alpha_u8(progress: f32) -> u8 {
    let clamped = progress.clamp(0.0, 1.0);
    (clamped * 255.0).round() as u8
}

/// 线性插值：`from` 到 `to`，`progress` 先夹到 `0.0..=1.0`。
pub fn lerp(from: f32, to: f32, progress: f32) -> f32 {
    let t = progress.clamp(0.0, 1.0);
    from + (to - from) * t
}

/// 单向过渡：从 `from` 走到 `to`，走完停在 `to`。
///
/// 只记「已过毫秒」与总时长，**不读时钟**：由调用方每帧喂间隔（见 [`Fade::tick`]）。
/// 时长 0 表示瞬时到位——构造出来就已经在终点。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fade {
    from: f32,
    to: f32,
    elapsed_ms: u32,
    duration_ms: u32,
}

impl Fade {
    /// 停在某个值上、不在过渡（`value()` 恒为该值，`is_running()` 为假）。
    pub fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            elapsed_ms: 0,
            duration_ms: 0,
        }
    }

    /// 在 `duration_ms` 内从 `from` 走到 `to`；时长为 0 时立即到位。
    pub fn between(from: f32, to: f32, duration_ms: u32) -> Self {
        Self {
            from,
            to,
            elapsed_ms: 0,
            duration_ms,
        }
    }

    /// 推进一帧，返回「推进后是否仍在过渡」。
    ///
    /// `delta_ms` 是距上一帧的真实间隔；累计到时长即停，多余部分丢弃（不跨帧累积余量）。
    pub fn tick(&mut self, delta_ms: u32) -> bool {
        if self.duration_ms == 0 {
            return false;
        }
        self.elapsed_ms = self
            .elapsed_ms
            .saturating_add(delta_ms)
            .min(self.duration_ms);
        self.elapsed_ms < self.duration_ms
    }

    /// 当前值（已缓动）。
    pub fn value(&self) -> f32 {
        if self.duration_ms == 0 || self.elapsed_ms >= self.duration_ms {
            return self.to;
        }
        lerp(
            self.from,
            self.to,
            progress(self.elapsed_ms, self.duration_ms),
        )
    }

    /// 是否还在过渡。
    pub fn is_running(&self) -> bool {
        self.duration_ms != 0 && self.elapsed_ms < self.duration_ms
    }

    /// 目标值（过渡结束后的落点）。
    pub fn target(&self) -> f32 {
        self.to
    }
}

/// 主栏悬停胶囊的交叉过渡：旧格淡出的同时新格淡入。
///
/// 为什么要两段：指针从一格移到另一格时，若只做「新格淡入」旧格会瞬间消失，
/// 在相邻两格之间来回移动会闪；任务栏的做法是两格交叉过渡。
///
/// 用页内槽位（`usize`）标识格子，与 `BarState::hover` 同一口径。同一格重复
/// [`HoverPill::hover`] 不会重启过渡（指针在格内微动不打断动画）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverPill {
    /// 指针当前所在格（`None` = 已离开栏体）。
    current: Option<usize>,
    /// `current` 的透明度（0 = 还没出现，1 = 完全显示）。
    fade_in: Fade,
    /// 正在淡出的旧格（与 `current` 不同时才有效）。
    previous: Option<usize>,
    /// `previous` 的透明度（1 → 0）。
    fade_out: Fade,
}

impl Default for HoverPill {
    fn default() -> Self {
        Self::new()
    }
}

impl HoverPill {
    /// 全透明、没有悬停格的初始状态。
    pub fn new() -> Self {
        Self {
            current: None,
            fade_in: Fade::settled(0.0),
            previous: None,
            fade_out: Fade::settled(0.0),
        }
    }

    /// 指针落到某格（`None` = 离开栏体）。
    ///
    /// - 落到新格：旧格从**当前实际透明度**开始淡出，新格从 0 开始淡入；
    /// - 落到同一格：不动（不重启动画）；
    /// - 离开：当前格转成淡出，不再有新格进场。
    pub fn hover(&mut self, slot: Option<usize>, duration_ms: u32) {
        if self.current == slot {
            return;
        }
        let leaving = self.current;
        let leaving_alpha = self.fade_in.value();
        self.previous = match leaving {
            Some(slot) if leaving_alpha > 0.0 => Some(slot),
            _ => None,
        };
        self.fade_out = match self.previous {
            Some(_) => Fade::between(leaving_alpha, 0.0, duration_ms),
            None => Fade::settled(0.0),
        };
        self.current = slot;
        self.fade_in = match slot {
            Some(_) => Fade::between(0.0, 1.0, duration_ms),
            None => Fade::settled(0.0),
        };
    }

    /// 推进一帧，返回「推进后是否还需要下一帧」。
    pub fn tick(&mut self, delta_ms: u32) -> bool {
        let fading_in = self.fade_in.tick(delta_ms);
        let fading_out = self.fade_out.tick(delta_ms);
        if !fading_out {
            // 淡出结束：旧格彻底退出绘制。
            self.previous = None;
        }
        fading_in || fading_out
    }

    /// 某格当前应画的胶囊透明度（0.0 = 不画）。
    pub fn alpha(&self, slot: usize) -> f32 {
        let mut alpha = if self.current == Some(slot) {
            self.fade_in.value()
        } else {
            0.0
        };
        if self.previous == Some(slot) && self.current != Some(slot) {
            alpha = alpha.max(self.fade_out.value());
        }
        alpha.clamp(0.0, 1.0)
    }

    /// 是否还有未走完的过渡（据此决定要不要继续驱动定时器）。
    pub fn is_running(&self) -> bool {
        self.fade_in.is_running() || self.fade_out.is_running()
    }

    /// 立即收尾到终态：当前格外其余全部清掉，当前格透明度按目标值落定。
    ///
    /// 用于窗口失焦、切换高对比度等「动画没有意义」的时机，避免残留半透明胶囊。
    pub fn settle(&mut self) {
        self.fade_in = Fade::settled(self.fade_in.target());
        self.fade_out = Fade::settled(0.0);
        self.previous = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_starts_at_zero_ends_at_one_and_is_monotonic() {
        assert_eq!(progress(0, HOVER_FADE_MS), 0.0);
        assert_eq!(progress(HOVER_FADE_MS, HOVER_FADE_MS), 1.0);
        // 超过时长仍夹在 1.0（定时器合并导致 delta 偏大时不越界）。
        assert_eq!(progress(HOVER_FADE_MS * 3, HOVER_FADE_MS), 1.0);
        let samples: Vec<f32> = (0..=HOVER_FADE_MS)
            .step_by(10)
            .map(|ms| progress(ms, HOVER_FADE_MS))
            .collect();
        for pair in samples.windows(2) {
            assert!(pair[1] >= pair[0], "进度必须单调不减：{pair:?}");
        }
    }

    #[test]
    fn zero_duration_is_instant() {
        assert_eq!(progress(0, 0), 1.0);
        let mut fade = Fade::between(0.0, 1.0, 0);
        assert!(!fade.is_running());
        assert_eq!(fade.value(), 1.0);
        // 时长 0 的帧推进不应报「还要下一帧」。
        assert!(!fade.tick(FRAME_MS));
    }

    #[test]
    fn ease_out_is_front_loaded() {
        // 缓动后前半段就该走完一半以上：起步快、收尾慢。
        let half = ease_out(0.5);
        assert!(half > 0.5, "ease-out 中段应已过半：{half}");
        assert!(ease_out(0.0) == 0.0 && ease_out(1.0) == 1.0);
        // 夹紧：越界输入不外扩。
        assert_eq!(ease_out(-1.0), 0.0);
        assert_eq!(ease_out(2.0), 1.0);
    }

    #[test]
    fn alpha_u8_hits_both_endpoints() {
        assert_eq!(alpha_u8(0.0), 0);
        assert_eq!(alpha_u8(1.0), 255);
        assert_eq!(alpha_u8(-0.5), 0);
        assert_eq!(alpha_u8(1.5), 255);
        // 中点落在半程附近（不做「永远差一格」的截断）。
        let mid = alpha_u8(0.5);
        assert!((127..=128).contains(&mid), "中点 alpha 应为 127/128：{mid}");
    }

    #[test]
    fn fade_walks_from_start_to_end_in_one_duration() {
        let mut fade = Fade::between(0.0, 1.0, HOVER_FADE_MS);
        assert_eq!(fade.value(), 0.0);
        let mut running = true;
        let mut frames = 0;
        while running {
            running = fade.tick(FRAME_MS);
            frames += 1;
        }
        assert_eq!(fade.value(), 1.0);
        // 120ms / 16ms = 7.5 → 8 帧收尾，不能无限驱动。
        assert_eq!(frames, 8, "帧数应与时长对应：{frames}");
        assert!(!fade.is_running());
    }

    #[test]
    fn hover_pill_fades_in_on_enter_and_out_on_leave() {
        let mut pill = HoverPill::new();
        assert_eq!(pill.alpha(0), 0.0);
        pill.hover(Some(0), HOVER_FADE_MS);
        assert!(pill.is_running());
        assert_eq!(pill.alpha(0), 0.0, "进场首帧从全透明开始");
        while pill.tick(FRAME_MS) {}
        assert_eq!(pill.alpha(0), 1.0);
        assert!(!pill.is_running());

        pill.hover(None, HOVER_FADE_MS);
        assert!(pill.is_running(), "离开时仍要淡出");
        assert!(pill.alpha(0) > 0.0, "淡出首帧保留可见度");
        while pill.tick(FRAME_MS) {}
        assert_eq!(pill.alpha(0), 0.0);
    }

    #[test]
    fn hover_pill_crosses_between_adjacent_slots() {
        let mut pill = HoverPill::new();
        pill.hover(Some(1), HOVER_FADE_MS);
        while pill.tick(FRAME_MS) {}
        assert_eq!(pill.alpha(1), 1.0);
        // 移到下一格：旧的淡出、新的淡入，两者都还在画。
        pill.hover(Some(2), HOVER_FADE_MS);
        assert_eq!(pill.alpha(1), 1.0, "旧格从当前值开始淡出");
        assert_eq!(pill.alpha(2), 0.0, "新格从 0 开始");
        pill.tick(FRAME_MS * 2);
        let old = pill.alpha(1);
        let new = pill.alpha(2);
        assert!(old > 0.0 && old < 1.0, "过渡中旧格应半隐：{old}");
        assert!(new > 0.0 && new < 1.0, "过渡中新格应半显：{new}");
        while pill.tick(FRAME_MS) {}
        assert_eq!(pill.alpha(1), 0.0, "过渡结束后旧格不再画");
        assert_eq!(pill.alpha(2), 1.0);
    }

    #[test]
    fn hover_pill_ignores_repeat_on_same_slot_and_settles() {
        let mut pill = HoverPill::new();
        pill.hover(Some(3), HOVER_FADE_MS);
        pill.tick(FRAME_MS * 3);
        let mid = pill.alpha(3);
        // 同一格重复命中不重启：进度保持原样。
        pill.hover(Some(3), HOVER_FADE_MS);
        assert_eq!(pill.alpha(3), mid);

        pill.settle();
        assert!(!pill.is_running());
        assert_eq!(pill.alpha(3), 1.0, "settle 直接把当前格落到位");
        assert_eq!(pill.alpha(0), 0.0);
    }

    #[test]
    fn lerp_clamps_and_hits_endpoints() {
        assert_eq!(lerp(0.0, 10.0, 0.5), 5.0);
        assert_eq!(lerp(2.0, 4.0, -1.0), 2.0);
        assert_eq!(lerp(2.0, 4.0, 3.0), 4.0);
    }
}
