//! 系统主题来源的 Win32 实现（读注册表）。
//!
//! 对应 [`deskmat_core::theme::ThemeSource`]。

use deskmat_core::theme::{Theme, ThemeSource};
use deskmat_core::types::ThemeMode;
use std::sync::Mutex;
use windows::core::{w, PCWSTR};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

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
    /// 深浅模式跟随系统 `SystemUsesLightTheme`，与 Win11 任务栏同源；
    /// 任务栏本身不按壁纸明暗变色，因此这里也不以壁纸亮度覆盖系统模式。
    /// 高对比度标记经 `SystemParametersInfoW(SPI_GETHIGHCONTRAST)` 读取，
    /// 与系统辅助功能开关同源。
    fn read_theme() -> Theme {
        let light = read_dword(PERSONALIZE_SUBKEY, LIGHT_THEME_VALUE).unwrap_or(0);
        let mode = if light == 1 {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        let accent = read_dword(DWM_SUBKEY, ACCENT_COLOR_VALUE).unwrap_or(0x00_78_D4);
        let high_contrast = read_high_contrast();
        Theme::with_contrast(mode, accent, high_contrast)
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

/// 读取系统高对比度开关；读取失败时按关闭处理（普通深浅令牌）。
#[allow(unsafe_code)]
fn read_high_contrast() -> bool {
    // SAFETY: hc 为本地有效结构，cbSize 与结构大小一致；pvparam 指向其内存。
    unsafe {
        let mut hc = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        let ok = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok();
        ok && (hc.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0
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
