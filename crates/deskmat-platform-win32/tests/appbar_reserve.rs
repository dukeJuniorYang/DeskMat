//! AppBar 占位与撤销的真机回归（独立测试二进制）。
//!
//! 放在 `tests/` 而不是 lib 单测里，是为了让**本进程**能在创建任何窗口之前声明
//! per-monitor v2 DPI 感知：`SetProcessDpiAwarenessContext` 只在首次调用时生效，而 lib 单测
//! 里其它用例（各类窗口测试）会先一步建窗口，把进程锁在 DPI 虚拟化状态，
//! 那时 `GetSystemMetrics` 与 `ABM_QUERYPOS` 的坐标系不一致，工作区数字会错位。
//!
//! 覆盖两件事：
//!
//! 1. 正常注册 → 工作区被恰好扣掉栏厚、保留区贴住屏幕右缘；撤销后工作区复原。
//! 2. 同边缘已被占满 → 后来者拿到**明确错误**、不进注册态、不额外扣减工作区、不留残留。

use deskmat_core::appbar::AppBarHost;
use deskmat_core::error::{Error, Result};
use deskmat_core::theme::Theme;
use deskmat_core::types::{Edge, Rect, ThemeMode};
use deskmat_platform_win32::appbar::Win32AppBar;
use deskmat_platform_win32::dpi::{declare_per_monitor_v2, screen_area, work_area};
use deskmat_platform_win32::window::Win32Window;

fn light() -> Theme {
    Theme::new(ThemeMode::Light, 0x0078D4)
}

/// 两个用例都会改真实桌面工作区，必须串行：并行跑时后来者的 `ABM_QUERYPOS`
/// 会看到前者的占位，断言口径全乱。
static UI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn ui_lock() -> std::sync::MutexGuard<'static, ()> {
    UI_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// 无交互桌面（CI / 服务会话）时窗口建不出来，用例直接跳过而不是失败。
fn desktop_available() -> bool {
    screen_area().is_ok() && work_area().is_ok()
}

fn invalid(message: &str) -> Error {
    Error::InvalidState(message.to_string())
}

#[test]
fn register_reserves_thickness_and_unregister_restores_work_area() -> Result<()> {
    declare_per_monitor_v2();
    let _guard = ui_lock();
    if !desktop_available() {
        return Ok(());
    }

    let screen = screen_area()?;
    let before = work_area()?;

    let (window, _events) =
        Win32Window::create_with_events("占位测试", Rect::new(0, 0, 72, 200), &light())?;
    let mut bar = Win32AppBar::new(window.hwnd());
    assert!(!bar.is_registered());

    bar.register(Edge::Right, 72)?;
    assert!(bar.is_registered());
    let Some(reserved) = bar.registered_rect() else {
        return Err(invalid("注册后应拿到系统回填矩形"));
    };
    assert_eq!(reserved.w, 72, "保留区厚度等于栏厚");
    assert_eq!(
        reserved.x + reserved.w,
        screen.x + screen.w,
        "保留区应贴住屏幕右缘（reserved={reserved:?} screen={screen:?}）"
    );
    let during = work_area()?;
    assert_eq!(
        during.w,
        before.w - 72,
        "注册后工作区应恰好被扣掉栏厚（during={during:?} before={before:?}）"
    );
    assert_eq!(during.h, before.h, "注册不得改变工作区高度");

    bar.unregister()?;
    assert!(!bar.is_registered());
    assert_eq!(bar.registered_rect(), None);
    assert_eq!(work_area()?, before, "撤销后工作区应复原");
    Ok(())
}

#[test]
fn fully_occupied_edge_reports_clear_error_without_residue() -> Result<()> {
    declare_per_monitor_v2();
    let _guard = ui_lock();
    if !desktop_available() {
        return Ok(());
    }

    let screen = screen_area()?;
    let before = work_area()?;

    // 先用一个占位者把整条右边占满：`ABM_QUERYPOS` 对后来者只剩空区域。
    let (first, _first_events) =
        Win32Window::create_with_events("占满右边", Rect::new(0, 0, 72, 200), &light())?;
    let mut occupier = Win32AppBar::new(first.hwnd());
    occupier.register(Edge::Right, screen.w)?;
    let occupied = work_area()?;

    let (second, _second_events) =
        Win32Window::create_with_events("后来的栏", Rect::new(0, 0, 72, 200), &light())?;
    let mut late = Win32AppBar::new(second.hwnd());
    let err = match late.register(Edge::Right, 72) {
        Ok(()) => return Err(invalid("边缘已被占满，后来者不应注册成功")),
        Err(err) => err,
    };
    let text = format!("{err}");
    assert!(
        text.contains("占满") || text.contains("可用区域") || text.contains("收窄为 0"),
        "错误信息应说明为什么占不上：{text}"
    );
    assert!(!late.is_registered(), "失败后不得标记为已注册");
    assert_eq!(late.registered_rect(), None, "失败后不得留下回填矩形");
    assert_eq!(work_area()?, occupied, "失败的一次注册不得额外扣减工作区");

    occupier.unregister()?;
    assert_eq!(work_area()?, before, "两侧都撤销后工作区应复原");
    Ok(())
}
