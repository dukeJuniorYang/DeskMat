//! 平台真实实现的契约测试。
//!
//! 复用 `deskmat-core` 的契约函数（`testing` feature），把同一套断言跑在
//! Win32 真实类型上，验证平台实现满足领域层约定。
//!
//! 这些测试直接操作真实 Win32 窗口/AppBar，只能在 Windows 上、且在创建对象的
//! 线程上运行；cargo 集成测试单线程串行执行，线程归属由测试框架保证。

use deskmat_core::error::Result;
use deskmat_core::testing::{appbar_contract, surface_contract, theme_source_contract};
use deskmat_core::theme::Theme;
use deskmat_core::types::Rect;
use deskmat_platform_win32::{RegistryThemeSource, Win32AppBar, Win32Window};

/// 真实窗口满足 [`Surface`] 契约。
#[test]
fn win32_window_satisfies_surface_contract() -> Result<()> {
    let bounds = Rect::new(0, 0, 48, 600);
    let window = Win32Window::create("DeskMat contract", bounds, &Theme::DARK)?;
    surface_contract(&window);
    Ok(())
}

/// 真实 AppBar 满足 [`AppBarHost`] 契约。
///
/// AppBar 必须绑定一个已创建的窗口；契约结束时注销，避免残留占位。
#[test]
fn win32_appbar_satisfies_contract() -> Result<()> {
    let window = Win32Window::create("DeskMat contract", Rect::new(0, 0, 48, 600), &Theme::DARK)?;
    let mut appbar = Win32AppBar::new(window.hwnd());
    appbar_contract(&mut appbar);
    Ok(())
}

/// 注册表主题来源满足 [`ThemeSource`] 契约。
#[test]
fn registry_theme_source_satisfies_contract() {
    let source = RegistryThemeSource::new();
    theme_source_contract(&source);
}
