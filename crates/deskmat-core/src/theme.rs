//! 系统主题来源契约。
//!
//! 主题可能来自注册表、系统设置回调或用户手动覆盖。
//! 无论来源如何，上层只通过本 trait 读取。

use crate::types::ThemeMode;

/// 主题信息。
///
/// 标记 `#[non_exhaustive]`：后续可能增加亚克力开关等字段，
/// 外部用 [`Theme::new`] 构造。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Theme {
    /// 深浅模式。
    pub mode: ThemeMode,
    /// 系统强调色，0xRRGGBB。
    pub accent: u32,
    /// 是否处于系统高对比度模式。
    ///
    /// 高对比度下界面不使用半透明亚克力与柔和中间色，改用纯色底与高饱和前景，
    /// 保证文字和控件边界可读。
    pub high_contrast: bool,
}

impl Theme {
    /// 深色默认主题。
    pub const DARK: Self = Self {
        mode: ThemeMode::Dark,
        accent: 0x00_78_D4,
        high_contrast: false,
    };

    /// 构造普通深浅主题（高对比度关闭）。
    pub fn new(mode: ThemeMode, accent: u32) -> Self {
        Self::with_contrast(mode, accent, false)
    }

    /// 全参构造，显式指定是否高对比度模式。
    pub fn with_contrast(mode: ThemeMode, accent: u32, high_contrast: bool) -> Self {
        Self {
            mode,
            accent,
            high_contrast,
        }
    }
}

/// 主题来源。
pub trait ThemeSource: Send + Sync {
    /// 读取当前主题。
    fn current(&self) -> Theme;

    /// 主题是否发生了变化（供轮询型实现使用）。
    fn has_changed(&self) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_equal_when_mode_and_accent_match() {
        let a = Theme::new(ThemeMode::Dark, 0x11_22_33);
        let b = Theme::new(ThemeMode::Dark, 0x11_22_33);
        assert_eq!(a, b, "模式与强调色相同即相等");
    }

    #[test]
    fn theme_differs_on_accent_or_mode() {
        let base = Theme::new(ThemeMode::Dark, 0x11_22_33);
        assert_ne!(
            base,
            Theme::new(ThemeMode::Dark, 0x44_55_66),
            "强调色不同即不等"
        );
        assert_ne!(
            base,
            Theme::new(ThemeMode::Light, 0x11_22_33),
            "模式不同即不等"
        );
    }

    #[test]
    fn theme_differs_on_high_contrast() {
        let base = Theme::new(ThemeMode::Dark, 0x11_22_33);
        let contrast = Theme::with_contrast(ThemeMode::Dark, 0x11_22_33, true);
        assert_ne!(base, contrast, "高对比度标记不同即不等");
        assert!(contrast.high_contrast, "with_contrast 应保留高对比度标记");
        assert!(!base.high_contrast, "new 构造默认关闭高对比度");
    }

    #[test]
    fn dark_constant_matches_dark_mode_and_accent() {
        assert_eq!(Theme::DARK.mode, ThemeMode::Dark);
        assert_eq!(Theme::DARK.accent, 0x00_78_D4);
        assert_eq!(
            Theme::DARK,
            Theme::new(ThemeMode::Dark, 0x00_78_D4),
            "DARK 常量应与同参数构造一致"
        );
    }
}
