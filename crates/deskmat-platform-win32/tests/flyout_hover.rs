//! 悬停浮层的真窗口回归：投递 `WM_MOUSEMOVE` 后，延迟定时器应把浮层弹出来。
//!
//! 独立测试二进制：进程在建窗口前就声明 per-monitor v2 DPI 感知，避免 lib 单测里
//! 其它窗口用例先把进程锁在 DPI 虚拟化口径上（栏厚/格高会跟着变）。

use deskmat_core::bar::BarItem;
use deskmat_core::error::{Error, Result};
use deskmat_core::surface::Surface;
use deskmat_core::theme::Theme;
use deskmat_core::types::{Rect, ThemeMode};
use deskmat_platform_win32::window::{Win32Window, WindowEvent};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, FindWindowW, GetWindowLongPtrW, IsWindowVisible, PeekMessageW, PostMessageW,
    TranslateMessage, GWL_EXSTYLE, MSG, PM_REMOVE, WM_LBUTTONUP,
};

/// 浮层窗口类名（与 `flyout_window` 模块同名）。
const FLYOUT_CLASS: PCWSTR = w!("DeskMatFlyoutWindow");

/// `WS_EX_NOACTIVATE`：浮层出现时不抢焦点。
const WS_EX_NOACTIVATE_FLAG: u32 = 0x0800_0000;

/// 两个用例都会创建同名浮层窗口：并行跑时 `FindWindowW` 会串到对方的窗口上，
/// 断言全部失真。文件内串行执行。
static UI_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn ui_lock() -> std::sync::MutexGuard<'static, ()> {
    UI_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}
fn theme() -> Theme {
    Theme::new(ThemeMode::Dark, 0x00_78_d4)
}

fn item() -> BarItem {
    BarItem::new("clock", "时钟", None)
        .with_status("正在运行")
        .with_hint("点击打开插件")
}

/// 跑指定时长的消息循环，让 `WM_TIMER` 与绘制消息真正被处理。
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

#[allow(unsafe_code)]
fn find_flyout() -> Option<HWND> {
    // SAFETY: 只读查询，找不到时返回 NULL。
    let hwnd = unsafe { FindWindowW(FLYOUT_CLASS, PCWSTR::null()) }.ok()?;
    if hwnd.0.is_null() {
        return None;
    }
    // SAFETY: 只读查询可见性。
    if !unsafe { IsWindowVisible(hwnd).as_bool() } {
        return None;
    }
    Some(hwnd)
}

#[allow(unsafe_code)]
fn rect_of(hwnd: HWND) -> Result<windows::Win32::Foundation::RECT> {
    // SAFETY: 只读查询本进程窗口的屏幕矩形。
    let mut rect = windows::Win32::Foundation::RECT::default();
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect) }
        .map_err(|_| Error::Platform("取主栏窗口矩形失败".into()))?;
    Ok(rect)
}

#[allow(unsafe_code)]
fn pointer_position() -> (i32, i32) {
    // SAFETY: 只读查询指针位置。
    let mut point = windows::Win32::Foundation::POINT::default();
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut point) };
    (point.x, point.y)
}

#[allow(unsafe_code)]
fn set_pointer(x: i32, y: i32) {
    // SAFETY: 只移动指针，失败时保持原位。
    let _ = unsafe { windows::Win32::UI::WindowsAndMessaging::SetCursorPos(x, y) };
}

#[allow(unsafe_code)]
fn ex_style(hwnd: HWND) -> u32 {
    // SAFETY: 只读扩展样式。
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 }
}

/// 给定屏幕点上最顶层的窗口类名（失败时给 `none`）：悬停没触发时用来判断是不是被挡住了。
#[allow(unsafe_code)]
fn top_window_at(x: i32, y: i32) -> String {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, IsWindowVisible, WindowFromPoint,
    };
    let point = windows::Win32::Foundation::POINT { x, y };
    // SAFETY: 只读查询；返回的窗口句柄只用于再查询类名与可见性。
    unsafe {
        let target = WindowFromPoint(point);
        if target.0.is_null() {
            return "none".to_owned();
        }
        let mut buffer = [0u16; 256];
        let len = GetClassNameW(target, &mut buffer).max(0) as usize;
        format!(
            "{}(visible={})",
            String::from_utf16_lossy(&buffer[..len]),
            IsWindowVisible(target).as_bool()
        )
    }
}

#[test]
#[allow(unsafe_code)]
fn hovering_an_item_pops_the_flyout_and_clicking_hides_it() -> Result<()> {
    deskmat_platform_win32::dpi::declare_per_monitor_v2();
    let _guard = ui_lock();
    let pointer_backup = pointer_position();
    let (window, events) =
        Win32Window::create_with_events("浮层回归", Rect::new(200, 200, 72, 400), &theme())?;
    window.show()?;
    window.set_bar_items(&[item()])?;
    // 让窗口先完成首帧绘制，格高与命中区才是最终值。
    pump(200);

    let hwnd = window.hwnd();
    // 真实主栏占着 AppBar 保留区，普通窗口压不到它上面；测试窗口没有保留区，
    // 桌面上任何前台窗口（浏览器等）都可能压在上层、把指针消息抢走，
    // 于是 `SetCursorPos` 移到了坐标却触发不了本窗口的 `WM_MOUSEMOVE`。临时置顶来
    // 还原「主栏不被遮挡」这一真实前提。
    // SAFETY: 只调整本进程窗口的 z 序，不改大小与位置，也不激活。
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST,
            0,
            0,
            0,
            0,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                | windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
        )
    }
    .map_err(|_| Error::Platform("把测试主栏置顶失败".into()))?;
    // 先用点击探测真实命中区（不同 DPI 下格高不同，硬编码 y 不可靠），
    // 命中即拿到会推到事件队列的 `BarItemActivated`。
    let mut hit_y = None;
    for y in (8..392).step_by(8) {
        // SAFETY: 投递点击到本进程窗口，y 打包进 lparam 高 16 位。
        unsafe { PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), LPARAM((y as isize) << 16)) }
            .map_err(|_| Error::Platform("投递 WM_LBUTTONUP 失败".into()))?;
        pump(60);
        if let Some(WindowEvent::BarItemActivated { .. }) = events.try_pop() {
            hit_y = Some(y);
            break;
        }
    }
    let Some(hit_y) = hit_y else {
        return Err(Error::Platform(format!(
            "点击扫过整个栏体都没命中插件格（flyout_status={}）",
            window.flyout_status()
        )));
    };

    // 命中点上悬停：必须用**真实指针**移动。伪造的 `PostMessage(WM_MOUSEMOVE)` 会让
    // `TrackMouseEvent` 的 TME_LEAVE 立刻判定「指针不在窗口内」，刚安排的延迟定时器
    // 会被 `WM_MOUSELEAVE` 当场撤掉，浮层永远弹不出来。
    let window_rect = rect_of(hwnd)?;
    // 先把指针挪到窗口外再挪回来：若指针原本恰好停在目标点，`SetCursorPos` 不产生
    // `WM_MOUSEMOVE`，悬停就永远不会开始。
    set_pointer(window_rect.left - 40, window_rect.top + 4);
    pump(80);
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::SetCursorPos(
            window_rect.left + 36,
            window_rect.top + hit_y,
        )
    }
    .map_err(|_| Error::Platform("移动指针到主栏失败".into()))?;

    // 浮层延迟 350ms，留出余量。
    pump(1400);
    let Some(flyout) = find_flyout() else {
        return Err(Error::Platform(format!(
            "悬停 1.2s 后仍未出现 DeskMatFlyoutWindow（flyout_status={}，命中 y={hit_y}，\
             指针处最上层窗口={}）",
            window.flyout_status(),
            top_window_at(window_rect.left + 36, window_rect.top + hit_y)
        )));
    };
    if ex_style(flyout) & WS_EX_NOACTIVATE_FLAG == 0 {
        return Err(Error::Platform("浮层窗口缺少 WS_EX_NOACTIVATE".into()));
    }

    // 点击栏体格：浮层先收起，再走正常的激活逻辑。
    // SAFETY: 同一窗口的点击消息，落在刚探测到的命中点。
    unsafe {
        PostMessageW(
            hwnd,
            WM_LBUTTONUP,
            WPARAM(0),
            LPARAM((hit_y as isize) << 16),
        )
    }
    .map_err(|_| Error::Platform("投递 WM_LBUTTONUP 失败".into()))?;
    pump(400);
    if find_flyout().is_some() {
        return Err(Error::Platform("点击后浮层应收起".into()));
    }
    let _ = events.try_pop();

    window.hide()?;
    drop(window);
    pump(200);
    set_pointer(pointer_backup.0, pointer_backup.1);
    Ok(())
}

#[test]
#[allow(unsafe_code)]
fn direct_show_creates_visible_window() -> Result<()> {
    deskmat_platform_win32::dpi::declare_per_monitor_v2();
    let _guard = ui_lock();
    use deskmat_core::flyout::FlyoutContent;
    use deskmat_core::skin::BarSkin;
    let mut flyout = deskmat_platform_win32::flyout_window::FlyoutWindow::new();
    let skin = BarSkin::for_theme(&theme());
    flyout.show(
        &FlyoutContent::new("时钟", "正在运行", "点击打开插件"),
        Rect::new(1800, 300, 72, 66),
        Rect::new(0, 0, 1920, 1080),
        &skin,
        96,
    )?;
    if find_flyout().is_none() {
        return Err(Error::Platform("直接 show 后找不到可见浮层窗口".into()));
    }
    flyout.hide();
    Ok(())
}
