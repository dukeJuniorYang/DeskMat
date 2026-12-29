//! 窗口（可绘制表面）的 Win32 实现。
//!
//! 对应 [`deskmat_core::surface::Surface`]。

use deskmat_core::error::{Error, Result};
use deskmat_core::surface::Surface;
use deskmat_core::theme::Theme;
use deskmat_core::types::{Rect, ThemeMode};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW,
    GetWindowRect, LoadCursorW, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWLP_USERDATA, IDC_ARROW, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WNDCLASSEXW,
};

/// 窗口类名。
const CLASS_NAME: PCWSTR = w!("DeskMatBarWindow");

/// 栏体与桌面交界侧分隔线宽度（物理像素，96 DPI 基准）。
const SEPARATOR_WIDTH: i32 = 1;

/// AppBar 使用的窗口样式：不抢焦点、不进任务栏、无边框。
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW.0
        | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE.0,
);

/// 主栏皮肤令牌，配色对齐 Win11 任务栏（浅色/深色两套）。
///
/// 栏体背景走 Desktop Acrylic 合成透出壁纸；`background` 仅作为合成背景
/// 不可用时的纯色兜底，以及亚克力色调的参考基色。`separator` 用于栏体与
/// 桌面交界侧轮廓线；`foreground` / `hover` 为后续图标列与悬停态预留。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
struct BarTokens {
    /// 栏体背景兜底色（亚克力不可用时填充）。
    background: COLORREF,
    /// 图标 / 前景文字。
    foreground: COLORREF,
    /// 图标悬停底色。
    hover: COLORREF,
    /// 栏体与桌面交界侧轮廓线。
    separator: COLORREF,
}

impl BarTokens {
    /// 按深浅模式与高对比度取一套令牌；强调色暂不参与栏体背景。
    ///
    /// 高对比度下不使用柔和中间色，改用纯黑底 / 纯白前景 / 纯白分隔线，
    /// 悬停用深灰底保证白字对比；此时亚克力合成层也应关闭，强制纯色兜底。
    fn for_theme(theme: &Theme) -> Self {
        if theme.high_contrast {
            return Self {
                background: rgb(0x00_0000),
                foreground: rgb(0xFF_FFFF),
                hover: rgb(0x2A_2A2A),
                separator: rgb(0xFF_FFFF),
            };
        }
        match theme.mode {
            // Win11 浅色任务栏：浅灰白底、近黑前景、浅灰悬停。前景口径与设置面板文字令牌一致。
            ThemeMode::Light => Self {
                background: rgb(0xF3_F3F3),
                foreground: rgb(0x20_2020),
                hover: rgb(0xE5_E5E5),
                separator: rgb(0xDA_DADA),
            },
            ThemeMode::Dark => Self {
                background: rgb(0x20_2020),
                foreground: rgb(0xF0_F0F0),
                hover: rgb(0x2D_2D2D),
                separator: rgb(0x3A_3A3A),
            },
        }
    }
}

/// 把 `0xRRGGBB` 转为 GDI `COLORREF`（`0x00BBGGRR`）。
fn rgb(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

/// 为窗口启用 Desktop Acrylic（桌面亚克力）合成背景，材质对齐 Win11 任务栏。
///
/// 返回 DWM 调用是否成功；失败时窗口过程回退纯色兜底填充，不报错中断启动。
#[allow(unsafe_code)]
unsafe fn enable_desktop_acrylic(hwnd: HWND) -> bool {
    // SAFETY: hwnd 由调用方保证有效；`backdrop` 为局部枚举值，下面传入的
    // 指针指向其内存，大小与类型一致。
    let backdrop = DWMSBT_TRANSIENTWINDOW;
    DwmSetWindowAttribute(
        hwnd,
        DWMWA_SYSTEMBACKDROP_TYPE,
        &backdrop as *const _ as *const core::ffi::c_void,
        std::mem::size_of_val(&backdrop) as u32,
    )
    .is_ok()
}

/// 窗口交互事件：由窗口过程写入，UI 线程消息循环在每轮开头取走处理。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowEvent {
    /// 用户在边栏窗口上点击了右键，请求打开设置面板。
    SettingsRequested,
}

/// 可由 UI 线程非阻塞读取的窗口事件队列；窗口过程与 App 共享同一队列。
#[derive(Debug, Clone, Default)]
pub struct WindowEvents {
    queue: Arc<Mutex<Vec<WindowEvent>>>,
}

impl WindowEvents {
    /// 取出一条待处理事件；队列为空时返回 `None`。
    pub fn try_pop(&self) -> Option<WindowEvent> {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .pop()
    }

    fn push(&self, event: WindowEvent) {
        self.queue
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(event);
    }
}

/// 每个边栏窗口在 `GWLP_USERDATA` 中挂接的窗口过程状态。
struct WindowProcState {
    events: WindowEvents,
    /// 栏体背景色（GDI COLORREF，存为 u32，亚克力不可用时兜底填充）。
    background: AtomicU32,
    /// 栏体与桌面交界侧的分隔线颜色（GDI COLORREF，存为 u32）。
    separator: AtomicU32,
    /// Desktop Acrylic 合成背景是否启用成功（DWM 能力判定）。
    backdrop: AtomicBool,
    /// 当前是否高对比度模式；为真时即使 DWM 可用也强制纯色兜底。
    high_contrast: AtomicBool,
}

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
    pub fn create(title: &str, bounds: Rect, theme: &Theme) -> Result<Self> {
        Self::create_with_events(title, bounds, theme).map(|(window, _events)| window)
    }

    /// 创建窗口并返回其交互事件队列，供消息循环接收右键等窗口事件。
    pub fn create_with_events(
        title: &str,
        bounds: Rect,
        theme: &Theme,
    ) -> Result<(Self, WindowEvents)> {
        let events = WindowEvents::default();
        let tokens = BarTokens::for_theme(theme);
        let background = tokens.background.0;
        let separator = tokens.separator.0;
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
            // 先判定 DWM 亚克力能力；高对比度是叠加条件，绘制时再按模式决定是否铺合成层。
            let backdrop_available = enable_desktop_acrylic(hwnd);
            let state = Box::into_raw(Box::new(WindowProcState {
                events: events.clone(),
                background: AtomicU32::new(background),
                separator: AtomicU32::new(separator),
                backdrop: AtomicBool::new(backdrop_available),
                high_contrast: AtomicBool::new(theme.high_contrast),
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            Ok((
                Self {
                    hwnd,
                    visible: AtomicBool::new(false),
                    ui_thread: std::thread::current().id(),
                },
                events,
            ))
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

    fn apply_theme(&self, theme: &Theme) -> Result<()> {
        self.ensure_ui_thread()?;
        let tokens = BarTokens::for_theme(theme);
        let background = tokens.background.0;
        let separator = tokens.separator.0;
        // SAFETY: hwnd 有效；state 指针在 WM_NCDESTROY 前一直有效。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut WindowProcState;
            if !state.is_null() {
                (*state).background.store(background, Ordering::Release);
                (*state).separator.store(separator, Ordering::Release);
                (*state)
                    .high_contrast
                    .store(theme.high_contrast, Ordering::Release);
            }
            let _ = InvalidateRect(self.hwnd, None, true);
        }
        Ok(())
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
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowProcState;
    match msg {
        WM_ERASEBKGND => LRESULT(1), // 自绘背景，避免闪烁
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let (backdrop, high_contrast) = if state.is_null() {
                    (false, false)
                } else {
                    (
                        (*state).backdrop.load(Ordering::Acquire),
                        (*state).high_contrast.load(Ordering::Acquire),
                    )
                };
                // 高对比度下强制纯色兜底，不铺半透明合成层。
                let acrylic = backdrop && !high_contrast;
                let separator = if state.is_null() {
                    rgb(0xDA_DADA).0
                } else {
                    (*state).separator.load(Ordering::Acquire)
                };
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                // 亚克力合成成功时不铺不透明底色，留出合成层透出壁纸；失败时用兜底纯色填充。
                if !acrylic {
                    let background = if state.is_null() {
                        rgb(0xF3_F3F3).0
                    } else {
                        (*state).background.load(Ordering::Acquire)
                    };
                    let brush = CreateSolidBrush(COLORREF(background));
                    if !brush.is_invalid() {
                        let _ = FillRect(hdc, &rc, brush);
                        let _ = DeleteObject(brush);
                    }
                }
                // 左缘是与桌面交界侧：浅色 / 浅色壁纸背景对比偏弱时，靠这条分隔线勾勒栏体轮廓。
                let sep_brush = CreateSolidBrush(COLORREF(separator));
                if !sep_brush.is_invalid() {
                    let sep_rc = RECT {
                        left: 0,
                        top: 0,
                        right: SEPARATOR_WIDTH,
                        bottom: rc.bottom,
                    };
                    let _ = FillRect(hdc, &sep_rc, sep_brush);
                    let _ = DeleteObject(sep_brush);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            if !state.is_null() {
                // SAFETY: state 来自 create_with_events 的 Box::into_raw，在 WM_NCDESTROY 前有效。
                (*state).events.push(WindowEvent::SettingsRequested);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            if !state.is_null() {
                // SAFETY: 清除挂接指针并回收创建时泄漏的 Box，每个窗口只执行一次。
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(state));
            }
            LRESULT(0)
        }
        // 任务队列已在消息循环侧 drain，这里只负责吃掉消息，避免进入 DefWindowProcW。
        crate::dispatcher::WM_DESKMAT_JOB => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_bar_matches_win11_taskbar_palette() {
        let light = BarTokens::for_theme(&Theme::new(ThemeMode::Light, 0x0078D4));
        assert_eq!(light.background, rgb(0xF3_F3F3));
        assert_eq!(light.foreground, rgb(0x20_2020));
        assert_eq!(light.separator, rgb(0xDA_DADA));
        let dark = BarTokens::for_theme(&Theme::DARK);
        assert_eq!(dark.background, rgb(0x20_2020));
        assert_eq!(dark.foreground, rgb(0xF0_F0F0));
        assert_eq!(dark.separator, rgb(0x3A_3A3A));
    }

    #[test]
    fn high_contrast_bar_uses_solid_black_and_white_tokens() {
        let contrast = Theme::with_contrast(ThemeMode::Light, 0x0078D4, true);
        let tokens = BarTokens::for_theme(&contrast);
        assert_eq!(tokens.background, rgb(0x00_0000));
        assert_eq!(tokens.foreground, rgb(0xFF_FFFF));
        assert_eq!(tokens.separator, rgb(0xFF_FFFF));
        assert_eq!(tokens.hover, rgb(0x2A_2A2A));
    }

    #[test]
    #[allow(unsafe_code)]
    fn apply_theme_recomputes_tokens_and_redraws() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let light = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, _events) =
            Win32Window::create_with_events("令牌刷新", Rect::new(0, 0, 48, 100), &light)?;

        // 切到深色后，窗口过程状态中的兜底背景与分隔色应更新为深色令牌。
        window.apply_theme(&Theme::DARK)?;
        unsafe {
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null());
            assert_eq!(
                (*state).background.load(Ordering::Acquire),
                rgb(0x20_2020).0
            );
            assert_eq!((*state).separator.load(Ordering::Acquire), rgb(0x3A_3A3A).0);
        }

        // 切到高对比度后，应记录 HC 标记并换成纯黑底 / 纯白分隔线令牌。
        window.apply_theme(&Theme::with_contrast(ThemeMode::Dark, 0x0078D4, true))?;
        unsafe {
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null());
            assert!((*state).high_contrast.load(Ordering::Acquire));
            assert_eq!(
                (*state).background.load(Ordering::Acquire),
                rgb(0x00_0000).0
            );
            assert_eq!((*state).separator.load(Ordering::Acquire), rgb(0xFF_FFFF).0);
        }
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn right_click_enqueues_settings_requested() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, events) =
            Win32Window::create_with_events("窗口事件测试", Rect::new(0, 0, 48, 100), &theme)?;
        // SAFETY: hwnd 有效；WM_RBUTTONUP 同步进入窗口过程，仅向事件队列推入请求。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_RBUTTONUP,
                WPARAM(0),
                LPARAM(0),
            );
        }
        assert_eq!(events.try_pop(), Some(WindowEvent::SettingsRequested));
        assert_eq!(events.try_pop(), None);
        Ok(())
    }
}
