//! 窗口（可绘制表面）的 Win32 实现。
//!
//! 对应 [`deskmat_core::surface::Surface`]。

use deskmat_core::error::{Error, Result};
use deskmat_core::surface::Surface;
use deskmat_core::types::Rect;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::ThreadId;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowRect, LoadCursorW,
    PostQuitMessage, RegisterClassExW, SetWindowPos, ShowWindow, IDC_ARROW, SWP_NOZORDER,
    SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE, WINDOW_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_PAINT,
    WNDCLASSEXW,
};

/// 窗口类名。
const CLASS_NAME: PCWSTR = w!("DeskMatBarWindow");

/// AppBar 使用的窗口样式：不抢焦点、不进任务栏、无边框。
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW.0
        | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE.0,
);

/// 背景色（深色，接近 Win11 任务栏）。
const BG_COLOR: COLORREF = COLORREF(0x0020_2020);

/// Win32 窗口实现。
///
/// **不实现 `Send` / `Sync`**：Win32 窗口有线程亲和性，跨线程调用属于未定义行为。
/// 同一线程内的代码直接持有本类型；其他线程请使用
/// [`deskmat_core::dispatch::SurfaceHandle`]。
pub struct Win32Window {
    hwnd: HWND,
    visible: AtomicBool,
    /// 创建窗口的线程，即唯一允许操作本窗口的 UI 线程。
    ui_thread: ThreadId,
}

#[allow(unsafe_code)]
impl Win32Window {
    /// 创建窗口（不显示）。**必须在 UI 线程上调用。**
    pub fn create(title: &str, bounds: Rect) -> Result<Self> {
        // SAFETY: 传入的指针均指向有效静态字符串，尺寸参数由调用方保证非负。
        unsafe {
            let hinstance = crate::error::map_result(GetModuleHandleW(None))?;

            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(wndproc),
                hInstance: hinstance.into(),
                hCursor: crate::error::map_result(LoadCursorW(None, IDC_ARROW))?,
                lpszClassName: CLASS_NAME,
                ..Default::default()
            };

            // 已注册时返回 0，属正常情况，不视为错误。
            let _ = RegisterClassExW(&wc);

            let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
            let hwnd = crate::error::map_result(CreateWindowExW(
                EX_STYLE,
                CLASS_NAME,
                PCWSTR(wide.as_ptr()),
                WINDOW_STYLE(0x8000_0000), // WS_POPUP
                bounds.x,
                bounds.y,
                bounds.w,
                bounds.h,
                None,
                None,
                HINSTANCE::from(hinstance),
                None,
            ))?;
            Ok(Self {
                hwnd,
                visible: AtomicBool::new(false),
                ui_thread: std::thread::current().id(),
            })
        }
    }

    /// 底层窗口句柄，仅供平台层内部使用。
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 当前线程是否就是创建窗口的 UI 线程。
    pub fn on_ui_thread(&self) -> bool {
        std::thread::current().id() == self.ui_thread
    }

    /// 线程守卫：跨线程调用直接返回错误，而不是让 Win32 静默失败或崩溃。
    fn ensure_ui_thread(&self) -> Result<()> {
        if self.on_ui_thread() {
            Ok(())
        } else {
            Err(Error::InvalidState(
                "Win32Window 只能在创建它的 UI 线程上操作，跨线程请使用 SurfaceHandle".into(),
            ))
        }
    }
}

#[allow(unsafe_code)]
impl Surface for Win32Window {
    fn show(&self) -> Result<()> {
        self.ensure_ui_thread()?;
        // SAFETY: hwnd 有效；SW_SHOWNA 表示显示但不激活。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOWNA);
        }
        self.visible.store(true, Ordering::Release);
        Ok(())
    }

    fn hide(&self) -> Result<()> {
        self.ensure_ui_thread()?;
        // SAFETY: hwnd 有效。
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
        self.visible.store(false, Ordering::Release);
        Ok(())
    }

    fn set_bounds(&self, bounds: Rect) -> Result<()> {
        self.ensure_ui_thread()?;
        // SAFETY: hwnd 有效，参数为纯数值。
        unsafe {
            crate::error::map_result(SetWindowPos(
                self.hwnd,
                None,
                bounds.x,
                bounds.y,
                bounds.w,
                bounds.h,
                SWP_NOZORDER,
            ))?;
        }
        Ok(())
    }

    fn bounds(&self) -> Rect {
        // 只读查询同样有线程亲和性；Debug 下越线直接暴露问题。
        debug_assert!(
            self.on_ui_thread(),
            "Win32Window::bounds 只能在 UI 线程调用，跨线程请使用 SurfaceHandle"
        );
        // SAFETY: hwnd 有效，rc 指向有效的本地变量。
        unsafe {
            let mut rc = RECT::default();
            let _ = GetWindowRect(self.hwnd, &mut rc);
            Rect::new(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top)
        }
    }

    fn is_visible(&self) -> bool {
        debug_assert!(
            self.on_ui_thread(),
            "Win32Window::is_visible 只能在 UI 线程调用"
        );
        self.visible.load(Ordering::Acquire)
    }

    fn is_topmost(&self) -> bool {
        // 与 EX_STYLE 保持一致：当前样式只有 TOOLWINDOW | NOACTIVATE，没有 TOPMOST。
        false
    }
}

#[allow(unsafe_code)]
impl Drop for Win32Window {
    fn drop(&mut self) {
        // SAFETY: hwnd 有效。
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// 窗口过程。
///
/// # Safety
///
/// 由系统调用，参数由系统保证有效。
#[allow(unsafe_code)]
unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1), // 自绘背景，避免闪烁
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let brush = CreateSolidBrush(BG_COLOR);
                if !brush.is_invalid() {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let _ = FillRect(hdc, &rc, brush);
                    let _ = DeleteObject(brush);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        // 任务队列已在消息循环侧 drain，这里只负责吃掉消息，避免进入 DefWindowProcW。
        crate::dispatcher::WM_DESKMAT_JOB => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
