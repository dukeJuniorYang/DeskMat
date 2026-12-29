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

/// 主题手动偏好：跟随系统，或手动固定浅色 / 深色。
///
/// 配置键 `theme` 取值 `auto` / `light` / `dark`；`auto` 表示跟随系统采样，
/// 手动 `light` / `dark` 覆盖系统深浅模式，强调色与高对比度标记仍保留系统值。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemePreference {
    /// 跟随系统深浅模式（默认）。
    #[default]
    Auto,
    /// 手动固定浅色。
    Light,
    /// 手动固定深色。
    Dark,
}

impl ThemePreference {
    /// 从配置字符串解析；非法或空值返回 `None`。
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "auto" => Some(Self::Auto),
            "light" => Some(Self::Light),
            "dark" => Some(Self::Dark),
            _ => None,
        }
    }

    /// 序列化为配置字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// 把手动偏好叠加到系统采样主题上。
    ///
    /// - `Auto`：原样保留系统主题。
    /// - `Light` / `Dark`：仅覆盖深浅模式，强调色与高对比度标记沿用系统值。
    pub fn apply_to(self, system: Theme) -> Theme {
        let mode = match self {
            Self::Auto => system.mode,
            Self::Light => crate::types::ThemeMode::Light,
            Self::Dark => crate::types::ThemeMode::Dark,
        };
        Theme { mode, ..system }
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

    #[test]
    fn preference_parses_known_values_and_rejects_unknown() {
        assert_eq!(ThemePreference::parse("auto"), Some(ThemePreference::Auto));
        assert_eq!(
            ThemePreference::parse("light"),
            Some(ThemePreference::Light)
        );
        assert_eq!(ThemePreference::parse("dark"), Some(ThemePreference::Dark));
        assert_eq!(ThemePreference::parse("blue"), None);
        assert_eq!(ThemePreference::parse(""), None);
        assert_eq!(ThemePreference::Auto.as_str(), "auto");
    }

    #[test]
    fn auto_keeps_system_mode_and_manual_overrides_mode_only() {
        let system_light = Theme::new(ThemeMode::Light, 0x11_22_33);
        let system_dark = Theme::new(ThemeMode::Dark, 0x11_22_33);

        assert_eq!(ThemePreference::Auto.apply_to(system_light), system_light);
        assert_eq!(ThemePreference::Auto.apply_to(system_dark), system_dark);

        let forced_dark = ThemePreference::Dark.apply_to(system_light);
        assert_eq!(forced_dark.mode, ThemeMode::Dark);
        assert_eq!(forced_dark.accent, 0x11_22_33, "强调色沿用系统值");

        let forced_light = ThemePreference::Light.apply_to(system_dark);
        assert_eq!(forced_light.mode, ThemeMode::Light);
        assert_eq!(forced_light.accent, 0x11_22_33, "强调色沿用系统值");
    }

    #[test]
    fn manual_preference_preserves_high_contrast_flag() {
        let system = Theme::with_contrast(ThemeMode::Light, 0x11_22_33, true);
        let forced = ThemePreference::Dark.apply_to(system);
        assert!(forced.high_contrast, "高对比度标记必须沿用系统值");
    }
}
