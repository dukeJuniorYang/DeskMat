//! 系统主题来源的 Win32 实现（读注册表）。
//!
//! 对应 [`deskmat_core::theme::ThemeSource`]。

use deskmat_core::theme::{Theme, ThemeSource};
use deskmat_core::types::ThemeMode;
use std::sync::Mutex;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

/// 子键：个性化设置。
const PERSONALIZE_SUBKEY: PCWSTR =
    w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
/// 值名：系统是否使用浅色主题（1 = 浅色，0 = 深色）。
const LIGHT_THEME_VALUE: PCWSTR = w!("SystemUsesLightTheme");

/// 子键：DWM 设置。
const DWM_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\DWM");
/// 值名：强调色（0x00BBGGRR）。
const ACCENT_COLOR_VALUE: PCWSTR = w!("ColorizationColor");

/// 基于注册表的主题来源。
pub struct RegistryThemeSource {
    last: Mutex<Theme>,
}

impl Default for RegistryThemeSource {
    fn default() -> Self {
        Self::new()
    }
}

impl RegistryThemeSource {
    /// 创建，并立即读取一次当前主题作为基线。
    pub fn new() -> Self {
        let initial = Self::read_theme();
        Self {
            last: Mutex::new(initial),
        }
    }

    /// 从注册表读取当前主题。
    ///
    /// 深浅模式优先按壁纸明暗采样；壁纸缺失或解码失败时，回退系统
    /// `SystemUsesLightTheme` 注册表值，保证无壁纸环境仍可确定模式。
    fn read_theme() -> Theme {
        let mode = crate::wallpaper::wallpaper_mode().unwrap_or_else(|| {
            let light = read_dword(PERSONALIZE_SUBKEY, LIGHT_THEME_VALUE).unwrap_or(0);
            if light == 1 {
                ThemeMode::Light
            } else {
                ThemeMode::Dark
            }
        });
        let accent = read_dword(DWM_SUBKEY, ACCENT_COLOR_VALUE).unwrap_or(0x00_78_D4);
        Theme::new(mode, accent)
    }
}

impl ThemeSource for RegistryThemeSource {
    fn current(&self) -> Theme {
        Self::read_theme()
    }

    fn has_changed(&self) -> bool {
        let now = Self::read_theme();
        let mut guard = self
            .last
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let changed = *guard != now;
        *guard = now;
        changed
    }
}

/// 读取一个 `REG_DWORD` 值；不存在或失败时返回 `None`。
#[allow(unsafe_code)]
fn read_dword(subkey: PCWSTR, value: PCWSTR) -> Option<u32> {
    // SAFETY: subkey/value 指向有效静态字符串；data 与 size 均为有效本地变量。
    unsafe {
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let status = RegGetValueW(
            HKEY_CURRENT_USER,
            subkey,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        );
        if status.0 == 0 {
            Some(data)
        } else {
            None
        }
    }
}
