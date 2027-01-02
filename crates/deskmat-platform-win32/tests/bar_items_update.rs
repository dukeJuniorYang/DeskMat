//! 主栏项集刷新的两条回归：**同序列保页**（插件刷角标不能把用户踢回第一页）与
//! **读屏去重播**（角标/进度更新不该反复打断读屏）。
//!
//! 独立测试二进制：进程在建窗口前声明 per-monitor v2，避免 lib 单测把 DPI 口径锁死。

use deskmat_core::bar::BarItem;
use deskmat_core::error::{Error, Result};
use deskmat_core::surface::Surface;
use deskmat_core::theme::Theme;
use deskmat_core::types::{Rect, ThemeMode};
use deskmat_platform_win32::window::Win32Window;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, PostMessageW, TranslateMessage, MSG, PM_REMOVE, WM_LBUTTONUP,
};

/// 两个用例都会创建同名主栏窗口类，并行跑会互相干扰；文件内串行执行。
static UI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn ui_lock() -> std::sync::MutexGuard<'static, ()> {
    UI_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn theme() -> Theme {
    Theme::new(ThemeMode::Dark, 0x00_78_d4)
}

/// 40 项：150% 下每页 20 项 + 「更多」格，正好两页。
fn items(prefix: char) -> Vec<BarItem> {
    (0..40)
        .map(|index| BarItem::new(format!("{prefix}{index}"), format!("插件 {index}"), None))
        .collect()
}

/// 跑指定时长的消息循环，让绘制与定时器真正被处理。
#[allow(unsafe_code)]
fn pump(millis: u64) {
    let deadline = Instant::now() + Duration::from_millis(millis);
    while Instant::now() < deadline {
        // SAFETY: 标准消息泵；队列消息由本线程窗口过程处理。
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[allow(unsafe_code)]
fn badge_update_keeps_page_and_skips_a11y_announce() -> Result<()> {
    deskmat_platform_win32::dpi::declare_per_monitor_v2();
    let _guard = ui_lock();
    // 栏体贴屏幕左上（x 与 flyout_hover 的 200 刻意错开：两个二进制若被并行执行，
    // 窗口重叠会让真实指针落到别人窗口上，悬停/点击断言全部失真）；高度不超工作区免被裁。
    let (window, events) =
        Win32Window::create_with_events("项集刷新回归", Rect::new(900, 0, 72, 1400), &theme())?;
    window.show()?;

    let original = items('p');
    window.set_bar_items(&original)?;
    pump(200);
    let first = window.a11y_announces();
    assert!(first >= 1, "首次注入项集必须播报一次，实际 {first}");
    assert_eq!(window.bar_page(), 0);

    // 从栏底向上扫，点到「更多」格就翻到第 1 页（插件格只会派发激活事件，不改页码）。
    let hwnd = window.hwnd();
    let mut paged = false;
    let mut y = 1392;
    while y > 8 {
        // SAFETY: 投递点击到本进程窗口，y 打包进 lparam 高 16 位。
        unsafe { PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), LPARAM((y as isize) << 16)) }
            .map_err(|_| Error::Platform("投递 WM_LBUTTONUP 失败".into()))?;
        pump(40);
        while events.try_pop().is_some() {}
        if window.bar_page() == 1 {
            paged = true;
            break;
        }
        y -= 16;
    }
    if !paged {
        return Err(Error::Platform(format!(
            "扫过整条栏体都没能翻到第 1 页（page={}，announces={}）",
            window.bar_page(),
            window.a11y_announces()
        )));
    }

    // 同一序列、只改角标：页码必须留在第 1 页，读屏不该被重播。
    let before = window.a11y_announces();
    let decorated: Vec<BarItem> = original
        .iter()
        .cloned()
        .map(|item| item.with_badge(Some(3)))
        .collect();
    window.set_bar_items(&decorated)?;
    pump(150);
    assert_eq!(window.bar_page(), 1, "只改角标不得把用户踢回第 0 页");
    assert_eq!(
        window.a11y_announces(),
        before,
        "只改角标不该重播读屏（角标不进名称签名）"
    );

    // 同一序列、改名称：仍保页，但要重播一次。
    let mut renamed = decorated.clone();
    renamed[0].label = "插件 0（改）".to_owned();
    window.set_bar_items(&renamed)?;
    pump(150);
    assert_eq!(window.bar_page(), 1, "改名称也是同一序列，仍须保页");
    assert_eq!(window.a11y_announces(), before + 1, "名称变化必须重播一次");

    // 换序列（插件被装/卸/换位）：回第 0 页。
    window.set_bar_items(&items('q'))?;
    pump(150);
    assert_eq!(window.bar_page(), 0, "换序列应回到第 0 页");

    window.hide()?;
    drop(window);
    pump(100);
    Ok(())
}

#[test]
#[allow(unsafe_code)]
fn progress_only_update_does_not_announce() -> Result<()> {
    deskmat_platform_win32::dpi::declare_per_monitor_v2();
    let _guard = ui_lock();
    use deskmat_core::badge::Progress;

    // 与上一个用例同一 x（900），但与 flyout_hover 的 200 分开，避免跨二进制遮挡。
    let (window, _events) =
        Win32Window::create_with_events("进度刷新回归", Rect::new(900, 0, 72, 400), &theme())?;
    window.show()?;
    let mut single = vec![BarItem::new("clock", "时钟", None).with_status("正在运行")];
    window.set_bar_items(&single)?;
    pump(150);
    let baseline = window.a11y_announces();
    assert!(baseline >= 1);

    // 进度连续变化（模拟插件每 100ms 报一次）：只重绘，不重播。
    for step in 1..=5u16 {
        single[0] = single[0]
            .clone()
            .with_progress(Some(Progress::permille(step * 100)));
        window.set_bar_items(&single)?;
        pump(60);
    }
    assert_eq!(
        window.a11y_announces(),
        baseline,
        "连续进度更新不该触发读屏重播"
    );

    window.hide()?;
    drop(window);
    pump(100);
    Ok(())
}
