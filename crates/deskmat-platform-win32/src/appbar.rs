//! AppBar 的 Win32 实现。
//!
//! 对应 [`deskmat_core::appbar::AppBarHost`]。

use crate::dpi::screen_area;
use deskmat_core::appbar::AppBarHost;
use deskmat_core::error::{Error, Result};
use deskmat_core::reserve::{edge_strip, same_rect, shrink_to_thickness};
use deskmat_core::types::{Edge, Rect};
use std::thread::ThreadId;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_NEW, ABM_QUERYPOS, ABM_REMOVE,
    ABM_SETAUTOHIDEBAR, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::WM_APP;

/// AppBar 回调消息。系统通过它通知位置变化、全屏应用等事件。
pub const WM_APPBAR_NOTIFY: u32 = WM_APP + 1;

/// Win32 AppBar 实现。
///
/// **不实现 `Send`**：AppBar 与窗口同属 UI 线程，跨线程请使用
/// [`deskmat_core::dispatch::AppBarHandle`]。
pub struct Win32AppBar {
    hwnd: HWND,
    registered: bool,
    edge: Option<Edge>,
    thickness: i32,
    /// 系统在 `ABM_SETPOS` 后返回（调整后）的占位矩形，供窗口定位对齐。
    registered_rect: Option<Rect>,
    /// 上一次真正提交给系统的矩形（`ABM_SETPOS` 幂等去重）。
    last_submitted: Option<(Edge, Rect)>,
    /// 创建本对象的线程，即唯一允许操作它的 UI 线程。
    ui_thread: ThreadId,
}

#[allow(unsafe_code)]
impl Win32AppBar {
    /// 用已有的窗口句柄创建。窗口必须在本对象之前创建，且同属 UI 线程。
    pub fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            registered: false,
            edge: None,
            thickness: 0,
            registered_rect: None,
            last_submitted: None,
            ui_thread: std::thread::current().id(),
        }
    }

    /// 当前线程是否就是 UI 线程。
    pub fn on_ui_thread(&self) -> bool {
        std::thread::current().id() == self.ui_thread
    }

    /// 线程守卫：跨线程调用直接返回错误。
    fn ensure_ui_thread(&self) -> Result<()> {
        if self.on_ui_thread() {
            Ok(())
        } else {
            Err(Error::InvalidState(
                "Win32AppBar 只能在 UI 线程上操作，跨线程请使用 AppBarHandle".into(),
            ))
        }
    }

    /// 系统返回（调整后）的占位矩形；未注册时为 `None`。
    pub fn registered_rect(&self) -> Option<Rect> {
        self.registered_rect
    }

    /// 走标准三段式向系统提交占位：整条边带 → `ABM_QUERYPOS` 协商 → 收缩厚度 → `ABM_SETPOS`。
    ///
    /// 返回「实际提交的矩形」与「系统回填的矩形」两者，前者用于 `SETPOS` 幂等去重，
    /// 后者用于窗口定位（系统可能因其它 AppBar / 任务栏而再调整一次）。
    ///
    /// # Safety
    ///
    /// `abd.hWnd` 必须是本对象持有的有效窗口句柄，且调用发生在 UI 线程。
    #[allow(unsafe_code)]
    unsafe fn submit_reserve(
        abd: &mut APPBARDATA,
        edge: Edge,
        thickness: i32,
        candidate: Rect,
    ) -> Result<Negotiated> {
        abd.uEdge = to_abe(edge);
        abd.rc = to_rect(candidate);
        // SAFETY: abd 已按调用方要求初始化；QUERYPOS 只读 hWnd/uEdge/rc。
        unsafe {
            if SHAppBarMessage(ABM_QUERYPOS, abd) == 0 {
                return Err(Error::Platform(
                    "SHAppBarMessage(ABM_QUERYPOS) 返回 0，无法与任务栏协商".into(),
                ));
            }
        }
        // 系统把任务栏与其它 AppBar 已占的边扣掉后回填 rc，我们只在本边收缩自己的厚度。
        let available = from_rect(abd.rc);
        let submitted = shrink_to_thickness(edge, thickness, available);
        // 可用区已被别人占满时 `ABM_QUERYPOS` 会回填空矩形；此时提交零宽保留区既没有意义，
        // 又会让系统把工作区压成一条缝。明确报错并交给调用方回滚，避免留下「看不见的占位」。
        if !has_area(edge, submitted) {
            return Err(Error::Platform(format!(
                "同边缘已被其它 AppBar 或任务栏占满，ABM_QUERYPOS 未协商出可用区域（{edge:?}）"
            )));
        }
        abd.rc = to_rect(submitted);
        // SAFETY: 同上，SETPOS 使用已收缩的 rc。
        unsafe {
            if SHAppBarMessage(ABM_SETPOS, abd) == 0 {
                return Err(Error::Platform("SHAppBarMessage(ABM_SETPOS) 失败".into()));
            }
        }
        let applied = from_rect(abd.rc);
        // SETPOS 成功但系统把矩形再收窄成零：同样视为无法占位，免得上层拿零矩形去定位窗口。
        if !has_area(edge, applied) {
            return Err(Error::Platform(format!(
                "系统把保留区收窄为 0（{edge:?}），本边缘已无可用区域"
            )));
        }
        Ok(Negotiated { submitted, applied })
    }
}

/// 协商出来的矩形在本边上是否还有可用厚度（`Left/Right` 看宽，`Top/Bottom` 看高）。
fn has_area(edge: Edge, rect: Rect) -> bool {
    match edge {
        Edge::Left | Edge::Right => rect.w > 0 && rect.h > 0,
        Edge::Top | Edge::Bottom => rect.h > 0 && rect.w > 0,
    }
}

/// 把领域层的边缘枚举转换成 Win32 的 `ABE_*` 常量。
fn to_abe(edge: Edge) -> u32 {
    match edge {
        Edge::Left => ABE_LEFT,
        Edge::Top => ABE_TOP,
        Edge::Right => ABE_RIGHT,
        Edge::Bottom => ABE_BOTTOM,
    }
}

/// 一次占位协商的结果：实际提交的矩形与系统回填的矩形。
#[derive(Debug, Clone, Copy)]
struct Negotiated {
    /// 收缩厚度后真正交给 `ABM_SETPOS` 的矩形（幂等比较用）。
    submitted: Rect,
    /// 系统在 `ABM_SETPOS` 后回填的最终矩形（窗口定位用）。
    applied: Rect,
}

/// 领域矩形 → Win32 `RECT`。
fn to_rect(rect: Rect) -> RECT {
    RECT {
        left: rect.x,
        top: rect.y,
        right: rect.x + rect.w,
        bottom: rect.y + rect.h,
    }
}

/// Win32 `RECT` → 领域矩形。
fn from_rect(rc: RECT) -> Rect {
    Rect::new(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
}

#[allow(unsafe_code)]
impl AppBarHost for Win32AppBar {
    fn register(&mut self, edge: Edge, thickness: i32) -> Result<()> {
        self.ensure_ui_thread()?;
        if self.registered {
            return Ok(());
        }
        if thickness <= 0 {
            return Err(Error::InvalidArgument(format!(
                "thickness must be positive, got {thickness}"
            )));
        }

        // 以**整屏**为基准声明意图：先把这条边整条铺满，再由系统协商可用区域。
        // 用工作区当基准会把自己已经占掉的那块再算一遍，越改越窄。
        let screen = screen_area()?;

        // SAFETY: abd 已完整初始化，cbSize 为正确的大小，
        // hWnd 是有效窗口句柄（由构造函数保证）。
        unsafe {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                uCallbackMessage: WM_APPBAR_NOTIFY,
                ..Default::default()
            };

            if SHAppBarMessage(ABM_NEW, &mut abd) == 0 {
                return Err(Error::Platform(
                    "SHAppBarMessage(ABM_NEW) 返回 0，注册失败".into(),
                ));
            }

            let candidate = edge_strip(edge, thickness, screen);
            let negotiated = match Self::submit_reserve(&mut abd, edge, thickness, candidate) {
                Ok(negotiated) => negotiated,
                Err(err) => {
                    // 注册成功但占位失败：回滚以免留下僵尸保留区。
                    let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
                    return Err(err);
                }
            };

            // 窗口定位必须用系统回填矩形，避免自算矩形与保留区口径不一致。
            self.registered_rect = Some(negotiated.applied);
            self.last_submitted = Some((edge, negotiated.submitted));
        }

        self.registered = true;
        self.edge = Some(edge);
        self.thickness = thickness;
        Ok(())
    }

    fn unregister(&mut self) -> Result<()> {
        self.ensure_ui_thread()?;
        if !self.registered {
            return Ok(());
        }

        // SAFETY: 与 register 使用相同的初始化方式，句柄有效。
        unsafe {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                ..Default::default()
            };
            // 即使失败也要清除本地状态，避免进程残留占位。
            let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
        }

        self.registered = false;
        self.edge = None;
        self.registered_rect = None;
        self.last_submitted = None;
        Ok(())
    }

    fn set_bounds(&mut self, bounds: Rect) -> Result<()> {
        self.ensure_ui_thread()?;
        let Some(edge) = self.edge else {
            return Err(Error::InvalidState("appbar 尚未注册，无法设置位置".into()));
        };

        // 幂等去重：矩形没变就不重发 `ABM_SETPOS`。每次 SETPOS 系统都会向所有 AppBar 与
        // 桌面窗口广播位置变化，重复调用等于反复「让整个桌面重排一次」。
        if let Some((last_edge, last_rect)) = self.last_submitted {
            if last_edge == edge && same_rect(last_rect, bounds) {
                return Ok(());
            }
        }

        let thickness = match edge {
            Edge::Left | Edge::Right => bounds.w,
            Edge::Top | Edge::Bottom => bounds.h,
        };

        // SAFETY: 同 register。
        unsafe {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                ..Default::default()
            };
            let negotiated = Self::submit_reserve(&mut abd, edge, thickness, bounds)?;
            self.registered_rect = Some(negotiated.applied);
            self.last_submitted = Some((edge, negotiated.submitted));
            self.thickness = thickness;
        }
        Ok(())
    }

    fn set_auto_hide(&mut self, enabled: bool) -> Result<()> {
        self.ensure_ui_thread()?;
        let Some(edge) = self.edge else {
            return Err(Error::InvalidState("appbar 尚未注册".into()));
        };

        // SAFETY: 同 register。lParam 为 TRUE/FALSE 表示启用/停用。
        unsafe {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                uEdge: to_abe(edge),
                lParam: LPARAM(i32::from(enabled) as isize),
                ..Default::default()
            };
            if SHAppBarMessage(ABM_SETAUTOHIDEBAR, &mut abd) == 0 {
                return Err(Error::Platform(
                    "设置自动隐藏失败：同一边缘可能已有其他自动隐藏栏".into(),
                ));
            }
        }
        Ok(())
    }

    fn is_registered(&self) -> bool {
        debug_assert!(
            self.on_ui_thread(),
            "Win32AppBar::is_registered 只能在 UI 线程调用"
        );
        self.registered
    }
}

#[allow(unsafe_code)]
impl Drop for Win32AppBar {
    fn drop(&mut self) {
        // 兜底：即使调用方忘记 unregister，也不留下僵尸占位。
        let _ = self.unregister();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn has_area_rejects_empty_negotiated_rects() {
        assert!(has_area(Edge::Right, Rect::new(2184, 0, 72, 1432)));
        assert!(!has_area(Edge::Right, Rect::new(2256, 0, 0, 1432)));
        assert!(has_area(Edge::Bottom, Rect::new(0, 1384, 2256, 48)));
        assert!(!has_area(Edge::Bottom, Rect::new(0, 1432, 2256, 0)));
    }
}
