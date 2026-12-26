//! AppBar 的 Win32 实现。
//!
//! 对应 [`deskmat_core::appbar::AppBarHost`]。

use deskmat_core::appbar::AppBarHost;
use deskmat_core::error::{Error, Result};
use deskmat_core::types::{Edge, Rect};
use std::thread::ThreadId;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_NEW, ABM_REMOVE,
    ABM_SETAUTOHIDEBAR, ABM_SETPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN, WM_APP};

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

    /// 当前占位区域。
    fn compute_rect(&self, edge: Edge, thickness: i32) -> RECT {
        // SAFETY: GetSystemMetrics 是纯查询函数，无副作用，参数合法。
        let (cx, cy) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
        match edge {
            Edge::Left => RECT {
                left: 0,
                top: 0,
                right: thickness,
                bottom: cy,
            },
            Edge::Top => RECT {
                left: 0,
                top: 0,
                right: cx,
                bottom: thickness,
            },
            Edge::Right => RECT {
                left: cx - thickness,
                top: 0,
                right: cx,
                bottom: cy,
            },
            Edge::Bottom => RECT {
                left: 0,
                top: cy - thickness,
                right: cx,
                bottom: cy,
            },
        }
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

            abd.uEdge = to_abe(edge);
            abd.rc = self.compute_rect(edge, thickness);

            if SHAppBarMessage(ABM_SETPOS, &mut abd) == 0 {
                // 注册成功但设置位置失败，回滚以免留下僵尸占位。
                let _ = SHAppBarMessage(ABM_REMOVE, &mut abd);
                return Err(Error::Platform(
                    "SHAppBarMessage(ABM_SETPOS) 返回 0，设置位置失败".into(),
                ));
            }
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
        Ok(())
    }

    fn set_bounds(&mut self, bounds: Rect) -> Result<()> {
        self.ensure_ui_thread()?;
        let Some(edge) = self.edge else {
            return Err(Error::InvalidState("appbar 尚未注册，无法设置位置".into()));
        };

        // SAFETY: 同 register。
        unsafe {
            let mut abd = APPBARDATA {
                cbSize: std::mem::size_of::<APPBARDATA>() as u32,
                hWnd: self.hwnd,
                uEdge: to_abe(edge),
                rc: RECT {
                    left: bounds.x,
                    top: bounds.y,
                    right: bounds.x + bounds.w,
                    bottom: bounds.y + bounds.h,
                },
                ..Default::default()
            };
            if SHAppBarMessage(ABM_SETPOS, &mut abd) == 0 {
                return Err(Error::Platform("SHAppBarMessage(ABM_SETPOS) 失败".into()));
            }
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
