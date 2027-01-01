//! 主栏皮肤：把系统主题折算成一组可直接绘制的颜色令牌。
//!
//! 口径对齐 Win11 任务栏，深浅两套；`surface_alpha` 是栏体背景亚克力/模糊快照的色调
//! 透明度，0 表示不压色（完全透出背景），255 表示纯色。
//!
//! 颜色统一写成 `0xRRGGBB`，与 [`crate::theme::Theme::accent`] 同口径；平台层负责转成
//! GDI 的 `COLORREF`（`0x00BBGGRR`）。

use crate::theme::Theme;
use crate::types::ThemeMode;

/// 主栏皮肤令牌。
///
/// 字段全是纯值，渲染层可以直接照抄；判断口径（谁是前景色、谁是底色）由本模块负责，
/// 平台层不再自己算深浅。
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarSkin {
    /// 栏体基色（模糊快照的压色，也是亚克力不可用时的纯色兜底）。
    pub surface: u32,
    /// 栏体压色透明度：0 = 完全透出背景，255 = 纯色。
    pub surface_alpha: u8,
    /// 前景（图标占位块文字、菜单图标、指示条默认色）。
    pub foreground: u32,
    /// 悬停底色基色。
    pub hover: u32,
    /// 悬停底色透明度（叠加在栏体上）。
    pub hover_alpha: u8,
    /// 按下底色基色。
    pub pressed: u32,
    /// 按下底色透明度。
    pub pressed_alpha: u8,
    /// 运行指示条：运行中但未聚焦。
    pub indicator: u32,
    /// 运行指示条：前台窗口对应的项（任务栏用强调色）。
    pub indicator_active: u32,
    /// 键盘焦点环颜色。
    pub focus: u32,
    /// 圆角半径基准（96 DPI 下），悬停胶囊 / 指示条共用。
    pub radius: i32,
}

impl BarSkin {
    /// 按主题取一套皮肤。
    ///
    /// - 浅色：`#F3F3F3` 压色、`#1A1A1A` 前景、中性灰指示条、强调色作前台指示条；
    /// - 深色：`#202020` 压色、`#FFFFFF` 前景、`#A8A8A8` 指示条、`#60CDFF` 作前台指示条；
    /// - 高对比度：纯黑底 + 纯白前景与指示条，压色不透明（不做模糊，边界优先）。
    pub fn for_theme(theme: &Theme) -> Self {
        if theme.high_contrast {
            return Self {
                surface: 0x00_0000,
                surface_alpha: 255,
                foreground: 0xFF_FFFF,
                hover: 0x2A_2A2A,
                hover_alpha: 255,
                pressed: 0x3A_3A3A,
                pressed_alpha: 255,
                indicator: 0xFF_FFFF,
                indicator_active: 0xFF_FFFF,
                focus: 0xFF_FFFF,
                radius: 4,
            };
        }
        match theme.mode {
            ThemeMode::Light => Self {
                surface: 0xF3_F3F3,
                // 与 Win11 浅色任务栏同量级的透出：模糊快照压一层浅灰白，壁纸仍可辨。
                surface_alpha: 0xCC,
                foreground: 0x1A_1A1A,
                hover: 0x00_0000,
                hover_alpha: 0x0F,
                pressed: 0x00_0000,
                pressed_alpha: 0x1A,
                indicator: 0x5C_5C5C,
                indicator_active: accent_or(theme.accent, 0x00_67C0),
                focus: accent_or(theme.accent, 0x00_67C0),
                radius: 4,
            },
            ThemeMode::Dark => Self {
                surface: 0x20_2020,
                surface_alpha: 0xD9,
                foreground: 0xFF_FFFF,
                hover: 0xFF_FFFF,
                hover_alpha: 0x0F,
                pressed: 0xFF_FFFF,
                pressed_alpha: 0x1A,
                indicator: 0xA8_A8A8,
                indicator_active: accent_or(theme.accent, 0x60_CDFF),
                focus: 0x60_CDFF,
                radius: 4,
            },
        }
    }

    /// 栏体压色是否完全不透明（此时不需要模糊快照，直接纯色填充）。
    pub fn is_opaque(self) -> bool {
        // u8 只到 255，等价于「等于 255」；判等可避开 clippy 的恒真恒假判定。
        self.surface_alpha == u8::MAX
    }

    /// 悬停底的实色版本：按 `hover_alpha` 混合到栏体基色上。
    ///
    /// GDI 的 `FillRect` 不支持 alpha，平台层因此预先算好「叠在栏体上之后的颜色」，
    /// 再按实色填充——观感与任务栏的半透明悬停一致。
    pub fn hover_solid(self) -> u32 {
        blend(self.surface, self.hover, self.hover_alpha)
    }

    /// 按下底的实色版本。
    pub fn pressed_solid(self) -> u32 {
        blend(self.surface, self.pressed, self.pressed_alpha)
    }

    /// 运行指示条颜色：前台项取强调色，其余取中性色。
    pub fn indicator_for(self, active: bool) -> u32 {
        if active {
            self.indicator_active
        } else {
            self.indicator
        }
    }
}

/// 按 `alpha`（0..=255）把 `over` 混到 `base` 上，返回不透明结果。
fn blend(base: u32, over: u32, alpha: u8) -> u32 {
    if alpha == u8::MAX {
        return over & 0x00FF_FFFF;
    }
    if alpha == 0 {
        return base & 0x00FF_FFFF;
    }
    let a = u32::from(alpha);
    let inv = 255 - a;
    let mix = |shift: u32| {
        let base_c = (base >> shift) & 0xFF;
        let over_c = (over >> shift) & 0xFF;
        (((base_c * inv + over_c * a) + 127) / 255) & 0xFF
    };
    (mix(16) << 16) | (mix(8) << 8) | mix(0)
}

/// 禁用态图标/占位块叠回栏体底色时不透明度（96 DPI 下 0x66 ≈ 40%）。
///
/// 与 Win11 的禁用控件同量级：形状仍可辨，但明显「退到背景里」，
/// 与可点击项的饱和观感拉开差距；悬停胶囊同样不画（见平台层 `paint_bar_items`）。
pub const DISABLED_ALPHA: u8 = 0x66;

/// 把 `over` 按 `alpha` 混到 `base` 上，等价于 [`BarSkin`] 内部的半透明折算。
///
/// GDI 不吃 alpha，平台层因此把「半透明叠色」预先折成实色再填充；
/// 这个入口对外暴露同一套折算，避免平台层自己写一遍混合公式。
pub fn blend_onto(base: u32, over: u32, alpha: u8) -> u32 {
    blend(base, over, alpha)
}

/// 去饱和：按 [`luminance`] 求灰度并写回 RGB 三通道（保留色相空间以外的明度差）。
///
/// 禁用项的图标本身是彩色资源，GDI 的 `DrawIconEx` 没有「灰度绘制」开关，
/// 因此平台层先画进 32bpp DIB，再逐像素调用本函数降饱和，最后与栏体底色混合。
pub fn desaturate(color: u32) -> u32 {
    let gray = luminance(color) & 0xFF;
    (gray << 16) | (gray << 8) | gray
}

/// 禁用态实色：先把 `over` 去饱和，再按 [`DISABLED_ALPHA`] 混到栏体底色 `surface` 上。
///
/// 结果是不透明的，可直接交给 GDI 填充；用于图标、占位块两层色块与徽标文字。
pub fn disabled_solid(over: u32, surface: u32) -> u32 {
    blend(surface, desaturate(over), DISABLED_ALPHA)
}

/// 强调色兜底：主题强调色为 0（读不到）时退回品牌蓝。
fn accent_or(accent: u32, fallback: u32) -> u32 {
    if accent & 0x00FF_FFFF == 0 {
        fallback
    } else {
        accent & 0x00FF_FFFF
    }
}

/// 亮度（0..=255 的近似 Rec.601），供对比与测试判定用。
pub fn luminance(color: u32) -> u32 {
    let r = (color >> 16) & 0xFF;
    let g = (color >> 8) & 0xFF;
    let b = color & 0xFF;
    (r * 299 + g * 587 + b * 114) / 1000
}

#[cfg(test)]
mod tests {
    use super::*;

    fn light() -> BarSkin {
        BarSkin::for_theme(&Theme::new(ThemeMode::Light, 0x00_6F_C4))
    }

    fn dark() -> BarSkin {
        BarSkin::for_theme(&Theme::new(ThemeMode::Dark, 0x00_6F_C4))
    }

    #[test]
    fn light_skin_matches_win11_taskbar_tokens() {
        let skin = light();
        assert_eq!(skin.surface, 0xF3_F3F3, "浅色任务栏基色");
        assert_eq!(skin.surface_alpha, 0xCC, "浅色半透出背景");
        assert!(!skin.is_opaque(), "浅色栏体应允许透出背景");
        assert_eq!(skin.foreground, 0x1A_1A1A);
        assert_eq!(skin.indicator, 0x5C_5C5C);
        assert_eq!(skin.indicator_active, 0x00_6F_C4, "前台指示条取强调色");
        assert_eq!(skin.focus, 0x00_6F_C4);
        assert!(luminance(skin.surface) > 200, "浅色底必须是亮色");
        assert!(luminance(skin.foreground) < 80, "浅色底上的前景必须是暗色");
    }

    #[test]
    fn dark_skin_matches_win11_taskbar_tokens() {
        let skin = dark();
        assert_eq!(skin.surface, 0x20_2020);
        assert_eq!(skin.surface_alpha, 0xD9);
        assert_eq!(skin.foreground, 0xFF_FFFF);
        assert_eq!(skin.indicator, 0xA8_A8A8);
        assert_eq!(skin.indicator_active, 0x00_6F_C4);
        assert!(luminance(skin.surface) < 50, "深色底必须是暗色");
        assert_eq!(skin.focus, 0x60_CDFF, "深色焦点环沿用 Win11 浅蓝");
    }

    #[test]
    fn high_contrast_is_opaque_black_white() {
        let skin = BarSkin::for_theme(&Theme::with_contrast(ThemeMode::Light, 0x00_6F_C4, true));
        assert!(skin.is_opaque(), "高对比度不做半透明");
        assert_eq!(skin.surface, 0, "纯黑底");
        assert_eq!(skin.foreground, 0xFF_FFFF, "纯白前景");
        assert_eq!(skin.indicator, 0xFF_FFFF, "指示条也用纯白");
    }

    #[test]
    fn zero_accent_falls_back_to_brand_or_light_blue() {
        let light = BarSkin::for_theme(&Theme::new(ThemeMode::Light, 0));
        assert_eq!(light.focus, 0x00_67C0, "浅色兜底深蓝");
        let dark = BarSkin::for_theme(&Theme::new(ThemeMode::Dark, 0));
        assert_eq!(dark.focus, 0x60_CDFF, "深色兜底浅蓝");
    }

    #[test]
    fn accent_is_masked_to_rgb() {
        // 注册表里强调色可能带 0x00 以上的高位，皮肤只取低 24 位。
        let skin = BarSkin::for_theme(&Theme::new(ThemeMode::Light, 0xFF_12_34_56));
        assert_eq!(skin.indicator_active, 0x12_34_56);
    }

    #[test]
    fn hover_and_pressed_blend_into_solid_colors() {
        let light = light();
        // 浅色：黑 6% 叠在 #F3F3F3 上 → 比基色更深，但仍属亮色。
        let hover = light.hover_solid();
        assert!(
            luminance(hover) < luminance(light.surface),
            "悬停应比栏体深"
        );
        assert!(luminance(hover) > 200, "浅色悬停仍是浅色");
        // 按下比悬停更明显。
        assert!(luminance(light.pressed_solid()) < luminance(hover));

        let dark = dark();
        // 深色：白 6% 叠在 #202020 上 → 比基色更亮。
        assert!(luminance(dark.hover_solid()) > luminance(dark.surface));
        assert!(luminance(dark.pressed_solid()) > luminance(dark.hover_solid()));

        // 高对比度：alpha 全 255，直接取基色本身。
        let hc = BarSkin::for_theme(&Theme::with_contrast(ThemeMode::Light, 0x00_6F_C4, true));
        assert_eq!(hc.hover_solid(), hc.hover);
        assert_eq!(hc.pressed_solid(), hc.pressed);
    }

    #[test]
    fn indicator_picks_accent_only_for_active_items() {
        let skin = light();
        assert_eq!(skin.indicator_for(true), skin.indicator_active);
        assert_eq!(skin.indicator_for(false), skin.indicator);
    }

    #[test]
    fn blend_endpoints_are_exact() {
        assert_eq!(blend(0x11_22_33, 0xAA_BB_CC, 0), 0x11_22_33);
        assert_eq!(blend(0x11_22_33, 0xAA_BB_CC, 255), 0xAA_BB_CC);
        // 中值混合落在两色之间。
        let mid = blend(0x00_00_00, 0xFF_FF_FF, 128);
        assert!((0x7E..=0x81).contains(&((mid >> 16) & 0xFF)));
    }

    #[test]
    fn desaturate_flattens_channels_keeping_luminance() {
        let brand = 0x00_78_D4;
        let gray = desaturate(brand);
        let r = (gray >> 16) & 0xFF;
        let g = (gray >> 8) & 0xFF;
        let b = gray & 0xFF;
        assert_eq!(r, g, "去饱和后三通道相等");
        assert_eq!(g, b);
        assert!(
            (i64::from(r) - i64::from(luminance(brand))).abs() <= 2,
            "灰度应保留原色亮度"
        );
        // 已经是灰阶的颜色不变。
        assert_eq!(desaturate(0x80_80_80), 0x80_80_80);
    }

    #[test]
    fn disabled_solid_fades_toward_surface() {
        let light = light();
        let brand = 0x00_78_D4;
        let faded = disabled_solid(brand, light.surface);
        let surface_lum = i64::from(luminance(light.surface));
        let brand_gap = (i64::from(luminance(brand)) - surface_lum).abs();
        let faded_gap = (i64::from(luminance(faded)) - surface_lum).abs();
        assert!(
            faded_gap < brand_gap / 2,
            "禁用色必须明显靠向栏体底色（{faded_gap} vs {brand_gap}）"
        );
        assert!(
            !light.is_opaque(),
            "浅色栏体仍是半透，禁用以外的观感不受影响"
        );

        // 深色主题同样靠向底色，而不是一律变亮或变暗。
        let dark = dark();
        let faded_dark = disabled_solid(brand, dark.surface);
        let dark_gap = (i64::from(luminance(dark.surface)) - i64::from(luminance(brand))).abs();
        let faded_dark_gap =
            (i64::from(luminance(faded_dark)) - i64::from(luminance(dark.surface))).abs();
        assert!(faded_dark_gap < dark_gap / 2);
    }

    #[test]
    fn blend_onto_matches_skin_internal_blend() {
        let light = light();
        assert_eq!(
            blend_onto(light.surface, light.hover, light.hover_alpha),
            light.hover_solid()
        );
        assert_eq!(
            blend_onto(light.surface, light.pressed, light.pressed_alpha),
            light.pressed_solid()
        );
    }
}
