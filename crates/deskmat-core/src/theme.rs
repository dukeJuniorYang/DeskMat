//! 系统主题来源契约。
//!
//! 主题可能来自注册表、系统设置回调或用户手动覆盖。
//! 无论来源如何，上层只通过本 trait 读取。

use crate::types::ThemeMode;

/// 主题信息。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// 深浅模式。
    pub mode: ThemeMode,
    /// 系统强调色，0xRRGGBB。
    pub accent: u32,
}

impl Theme {
    /// 深色默认主题。
    pub const DARK: Self = Self {
        mode: ThemeMode::Dark,
        accent: 0x00_78_D4,
    };
}

/// 主题来源。
pub trait ThemeSource: Send + Sync {
    /// 读取当前主题。
    fn current(&self) -> Theme;

    /// 主题是否发生了变化（供轮询型实现使用）。
    fn has_changed(&self) -> bool;
}
