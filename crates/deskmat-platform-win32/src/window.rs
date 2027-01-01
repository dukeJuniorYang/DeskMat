//! 窗口（可绘制表面）的 Win32 实现。
//!
//! 对应 [`deskmat_core::surface::Surface`]。

use deskmat_core::bar::{BarItem, BarLayout, BarMetrics, BarTile};
use deskmat_core::error::{Error, Result};
use deskmat_core::surface::Surface;
use deskmat_core::theme::Theme;
use deskmat_core::types::{Rect, ThemeMode};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, ClientToScreen, CreateSolidBrush, DeleteObject, EndPaint, FillRect, InvalidateRect,
    HDC, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{IAccessible, LresultFromObject, NotifyWinEvent};
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_ESCAPE, VK_RETURN,
    VK_SHIFT, VK_SPACE, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DrawIconEx, GetClientRect, GetWindowLongPtrW,
    GetWindowRect, LoadCursorW, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, DI_NORMAL, EVENT_OBJECT_FOCUS, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_STATECHANGE,
    GWLP_USERDATA, IDC_ARROW, OBJID_CLIENT, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNA,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETOBJECT,
    WM_KEYDOWN, WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP,
    WM_SETFOCUS, WNDCLASSEXW,
};

use crate::a11y::{A11yChild, A11yCommand, A11yShared, A11ySnapshot, BarAccessible};
use crate::icon::IconCache;

/// 可访问对象投递命令用的自定义消息（`WM_APP` 段内，仅本窗口类使用）。
const WM_BAR_A11Y: u32 = WM_APP + 0x23;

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
/// 桌面交界侧轮廓线；`foreground` 用于运行指示条与占位块文字，`hover` 为图标悬停底色。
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
    /// 键盘焦点环颜色（强调色）。
    focus: COLORREF,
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
                focus: rgb(0xFF_FFFF),
            };
        }
        match theme.mode {
            // Win11 浅色任务栏：浅灰白底、近黑前景、浅灰悬停。前景口径与设置面板文字令牌一致。
            ThemeMode::Light => Self {
                background: rgb(0xF3_F3F3),
                foreground: rgb(0x20_2020),
                hover: rgb(0xE5_E5E5),
                separator: rgb(0xDA_DADA),
                focus: rgb(0x00_67C0),
            },
            ThemeMode::Dark => Self {
                background: rgb(0x20_2020),
                foreground: rgb(0xF0_F0F0),
                hover: rgb(0x2D_2D2D),
                separator: rgb(0x3A_3A3A),
                focus: rgb(0x60_CDFF),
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowEvent {
    /// 用户在边栏窗口上点击了右键，请求打开设置面板。
    SettingsRequested,
    /// 用户点击了主栏图标列中的某一项。
    BarItemActivated {
        /// 被点击项的稳定标识（插件 id），由注入主栏时的 [`BarItem::key`] 提供。
        key: String,
    },
    /// 窗口所在显示器的 DPI 变了（`WM_DPICHANGED` 已按系统建议矩形重排并重建图标）。
    ///
    /// 负载是新 DPI；编排层据此按新缩放重算 appbar 厚度与占位，否则会留出条状空隙或压住工作区。
    MetricsChanged {
        /// 新显示器的 DPI（96 = 100% 缩放）。
        dpi: u32,
    },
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

/// 主栏图标列的可变状态：项内容、与项一一对应的图标句柄、当前悬停项与键盘焦点项。
///
/// 图标句柄是借用语义：所有权在 [`IconCache`]，这里只存副本用于重绘。
struct BarState {
    items: Vec<BarItem>,
    icons: Vec<Option<windows::Win32::UI::WindowsAndMessaging::HICON>>,
    hover: Option<usize>,
    /// 键盘焦点项（`Tab` / `Shift+Tab` 遍历，`Enter` 激活）；窗口失焦时保留以便恢复。
    /// 值为**页内槽位**，溢出分页时最后一格可能是「更多」。
    focus: Option<usize>,
    /// 当前溢出页（0 起）；不溢出时恒为 0。
    page: usize,
    /// 「更多」格读屏名称模板（`{n}` 为剩余项数），由编排层按语言传入。
    more_label: Option<String>,
}

impl BarState {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            icons: Vec::new(),
            hover: None,
            focus: None,
            page: 0,
            more_label: None,
        }
    }
}

/// 每个边栏窗口在 `GWLP_USERDATA` 中挂接的窗口过程状态。
struct WindowProcState {
    events: WindowEvents,
    /// 栏体背景色（GDI COLORREF，存为 u32，亚克力不可用时兜底填充）。
    background: AtomicU32,
    /// 栏体与桌面交界侧的分隔线颜色（GDI COLORREF，存为 u32）。
    separator: AtomicU32,
    /// 图标 / 运行指示条前景色（GDI COLORREF，存为 u32）。
    foreground: AtomicU32,
    /// 图标悬停底色（GDI COLORREF，存为 u32）。
    hover: AtomicU32,
    /// 键盘焦点环颜色（GDI COLORREF，存为 u32）。
    focus_ring: AtomicU32,
    /// Desktop Acrylic 合成背景是否启用成功（DWM 能力判定）。
    backdrop: AtomicBool,
    /// 当前是否高对比度模式；为真时即使 DWM 可用也强制纯色兜底。
    high_contrast: AtomicBool,
    /// 是否已登记鼠标离开跟踪（`TrackMouseEvent` 只需登记一次）。
    tracking_leave: AtomicBool,
    /// 窗口当前是否持有键盘焦点；为真时才绘制焦点环。
    has_focus: AtomicBool,
    /// 主栏图标列状态。
    bar: Mutex<BarState>,
    /// 图标资源缓存。
    icons: Mutex<IconCache>,
    /// 逐项可访问对象的共享快照与命令队列。
    a11y: A11yShared,
    /// 已交给系统的可访问对象（`WM_GETOBJECT` 时惰性建立，之后复用同一实例）。
    a11y_object: Mutex<Option<IAccessible>>,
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
                foreground: AtomicU32::new(tokens.foreground.0),
                hover: AtomicU32::new(tokens.hover.0),
                focus_ring: AtomicU32::new(tokens.focus.0),
                backdrop: AtomicBool::new(backdrop_available),
                high_contrast: AtomicBool::new(theme.high_contrast),
                tracking_leave: AtomicBool::new(false),
                has_focus: AtomicBool::new(false),
                bar: Mutex::new(BarState::new()),
                icons: Mutex::new(IconCache::new()),
                a11y: A11yShared::new(),
                a11y_object: Mutex::new(None),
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

    /// 当前窗口所在显示器的 DPI；取不到时回退系统 DPI。
    fn current_dpi(&self) -> u32 {
        debug_assert!(
            self.on_ui_thread(),
            "Win32Window::current_dpi 只能在 UI 线程调用"
        );
        // SAFETY: hwnd 有效；纯查询，无副作用。
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi > 0 {
            dpi
        } else {
            crate::dpi::system_dpi()
        }
    }

    /// 客户区高度，即栏沿屏幕边缘的纵向长度（物理像素）。
    fn client_height(&self) -> i32 {
        debug_assert!(
            self.on_ui_thread(),
            "Win32Window::client_height 只能在 UI 线程调用"
        );
        // SAFETY: hwnd 有效；rc 指向有效的本地变量。
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rc);
            rc.bottom - rc.top
        }
    }

    /// 客户区宽度，即栏厚（物理像素，横向）；图标列在这么宽内水平居中。
    fn client_width(&self) -> i32 {
        debug_assert!(
            self.on_ui_thread(),
            "Win32Window::client_width 只能在 UI 线程调用"
        );
        // SAFETY: hwnd 有效；rc 指向有效的本地变量。
        unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut rc);
            rc.right - rc.left
        }
    }

    /// 挂接窗口状态指针；未挂接说明窗口已进入销毁路径。
    fn proc_state(&self) -> Result<*mut WindowProcState> {
        // SAFETY: hwnd 有效；状态指针在 WM_NCDESTROY 前一直有效。
        let state = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut WindowProcState };
        if state.is_null() {
            Err(Error::InvalidState(
                "窗口状态未挂接，无法操作主栏图标列".into(),
            ))
        } else {
            Ok(state)
        }
    }

    /// 注入主栏图标列内容：按当前 DPI 与栏厚派生图标边长、预加载图标资源，随后请求重绘。
    ///
    /// 图标路径由编排层解析为绝对路径；不支持或加载失败的格式留空，绘制侧降级为占位块。
    fn set_bar_items_inner(&self, items: &[BarItem]) -> Result<()> {
        let dpi = self.current_dpi();
        // 栏厚（横向）决定图标边长，栏的纵向长度决定一列放几项：两者不能混用，
        // 否则图标会被按长度居中而画到窗口外。
        let thickness = self.client_width();
        let length = self.client_height();
        let metrics = deskmat_core::bar::BarMetrics::for_thickness(thickness, dpi);
        // 项集变化后页数可能收缩：回到第 0 页，并按页内槽位数裁剪焦点。
        let slots = deskmat_core::bar::BarLayout::new(items.len(), thickness, length, dpi)
            .page_tiles(0)
            .len();
        let state = self.proc_state()?;
        // SAFETY: state 非空且由本窗口持有；锁只在该指针有效期内使用。
        let icons: Vec<Option<windows::Win32::UI::WindowsAndMessaging::HICON>> = unsafe {
            let mut cache = (*state)
                .icons
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            items
                .iter()
                .map(|item| {
                    item.icon
                        .as_deref()
                        .and_then(|path| cache.load(std::path::Path::new(path), metrics.icon))
                })
                .collect()
        };
        // SAFETY: 同上；只改写状态并释放锁。
        unsafe {
            let mut bar = (*state)
                .bar
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            bar.items = items.to_vec();
            bar.icons = icons;
            bar.page = 0;
            if bar.hover.is_some_and(|slot| slot >= slots) {
                bar.hover = None;
            }
            if bar.focus.is_some_and(|slot| slot >= slots) {
                bar.focus = None;
            }
        }
        // SAFETY: 同上；项内容变化后重播读屏名称并请求整窗重绘。
        unsafe {
            publish_bar_a11y(self.hwnd, state);
            let _ = InvalidateRect(self.hwnd, None, true);
        }
        Ok(())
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
                    .foreground
                    .store(tokens.foreground.0, Ordering::Release);
                (*state).hover.store(tokens.hover.0, Ordering::Release);
                (*state).focus_ring.store(tokens.focus.0, Ordering::Release);
                (*state)
                    .high_contrast
                    .store(theme.high_contrast, Ordering::Release);
            }
            let _ = InvalidateRect(self.hwnd, None, true);
        }
        Ok(())
    }

    fn set_bar_items(&self, items: &[BarItem]) -> Result<()> {
        self.ensure_ui_thread()?;
        self.set_bar_items_inner(items)
    }

    fn set_bar_more_label(&self, template: &str) -> Result<()> {
        self.ensure_ui_thread()?;
        let state = self.proc_state()?;
        // SAFETY: state 非空且由本窗口持有；只改写字段后重播读屏名称并重绘。
        unsafe {
            (*state)
                .bar
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .more_label = Some(template.to_owned());
            publish_bar_a11y(self.hwnd, state);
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

/// DPI 变化后收口项状态：裁剪越界索引，并清掉随栏厚变化的悬停态与页码。
#[allow(unsafe_code)]
unsafe fn clamp_bar_state(state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let mut bar = (*state)
        .bar
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if bar.focus.is_some_and(|index| index >= bar.items.len()) {
        bar.focus = None;
    }
    // 命中位置与页容量都随栏厚 / DPI 变化失效：悬停与页码一并复位，避免停在不存在的页。
    bar.hover = None;
    bar.page = 0;
}

/// DPI 变化后按新边长重建图标缓存（项内容与顺序保持不变）。
///
/// `IconCache` 按边长选档，栏厚与 DPI 变化后必须重新挑选图标尺寸，否则会拉伸出模糊图标。
#[allow(unsafe_code)]
unsafe fn reload_bar_icons(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let metrics = BarMetrics::for_thickness(rc.right - rc.left, window_dpi(hwnd));
    let items = {
        let bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bar.items.clone()
    };
    let icons: Vec<Option<windows::Win32::UI::WindowsAndMessaging::HICON>> = {
        let mut cache = (*state)
            .icons
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        items
            .iter()
            .map(|item| {
                item.icon
                    .as_deref()
                    .and_then(|path| cache.load(std::path::Path::new(path), metrics.icon))
            })
            .collect()
    };
    {
        let mut bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bar.icons = icons;
    }
    clamp_bar_state(state);
    // 焦点项名称未变，但索引与布局变了，重播一次让读屏拿到新几何下的项。
    publish_bar_a11y(hwnd, state);
    let _ = InvalidateRect(hwnd, None, true);
}

/// 占位块配色：按 key 稳定散列取一档，保证同一插件每次绘制同色。
const PLACEHOLDER_COLORS: [u32; 8] = [
    0x4C_8BF5, 0x34_A853, 0xF9_AB00, 0xEA_4335, 0x9C_27B0, 0x00_ACC1, 0x8D_6E63, 0x60_7D8B,
];

/// 按 key 取占位块底色。
fn placeholder_color(key: &str) -> COLORREF {
    let hash = key.bytes().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u32)
    });
    rgb(PLACEHOLDER_COLORS[(hash as usize) % PLACEHOLDER_COLORS.len()])
}

/// 用临时刷子填充矩形；刷子用完立即删除。
#[allow(unsafe_code)]
unsafe fn fill(hdc: HDC, rect: &RECT, color: COLORREF) {
    let brush = CreateSolidBrush(color);
    if !brush.is_invalid() {
        let _ = FillRect(hdc, rect, brush);
        let _ = DeleteObject(brush);
    }
}

/// 当前窗口的 DPI（窗口过程内使用，不依赖 `Win32Window` 句柄对象）。
#[allow(unsafe_code)]
unsafe fn window_dpi(hwnd: HWND) -> u32 {
    let dpi = GetDpiForWindow(hwnd);
    if dpi > 0 {
        dpi
    } else {
        96
    }
}

/// 按当前客户区与 DPI 建立一次主栏布局；状态未挂接或没有项时返回 `None`。
#[allow(unsafe_code)]
unsafe fn bar_layout(hwnd: HWND, state: *mut WindowProcState) -> Option<BarLayout> {
    if state.is_null() {
        return None;
    }
    let bar = (*state)
        .bar
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if bar.items.is_empty() {
        return None;
    }
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    Some(BarLayout::new(
        bar.items.len(),
        rc.right - rc.left,
        rc.bottom - rc.top,
        window_dpi(hwnd),
    ))
}

/// 绘制主栏图标列：悬停底色、图标（或占位块）、运行指示条、键盘焦点环。
///
/// 按当前页码的页内单元逐格绘制；页内最后一个单元可能是「更多」入口（三个小方块），
/// 点击它翻页而不是激活插件。
#[allow(unsafe_code)]
unsafe fn paint_bar_items(hdc: HDC, hwnd: HWND, state: *mut WindowProcState) {
    let Some(layout) = bar_layout(hwnd, state) else {
        return;
    };
    let metrics = layout.metrics();
    let foreground = COLORREF((*state).foreground.load(Ordering::Acquire));
    let hover_color = COLORREF((*state).hover.load(Ordering::Acquire));
    let focus_color = COLORREF((*state).focus_ring.load(Ordering::Acquire));
    let has_focus = (*state).has_focus.load(Ordering::Acquire);
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);

    let bar = (*state)
        .bar
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let page = bar.page;
    let tiles = layout.page_tiles(page);
    // 页内最后一个单元可能是「更多」入口：溢出层的翻页手柄。
    for (slot, tile) in tiles.iter().enumerate() {
        let Some(rect) = layout.tile_rect(page, slot) else {
            continue;
        };
        if rect.y < 0 || rect.y + rect.h > client.bottom {
            continue;
        }
        let slot_rc = RECT {
            left: rect.x,
            top: rect.y,
            right: rect.x + rect.w,
            bottom: rect.y + rect.h,
        };
        let x = rect.x + (rect.w - metrics.icon) / 2;
        let y = rect.y;
        match tile {
            BarTile::Item(index) => {
                let Some(item) = bar.items.get(*index) else {
                    continue;
                };
                if item.enabled && bar.hover == Some(slot) {
                    fill(hdc, &slot_rc, hover_color);
                }
                match bar.icons.get(*index).copied().flatten() {
                    Some(icon) => {
                        let _ = DrawIconEx(
                            hdc,
                            x,
                            y,
                            icon,
                            metrics.icon,
                            metrics.icon,
                            0,
                            None,
                            DI_NORMAL,
                        );
                    }
                    None => {
                        // 无效 / 未提供图标：画确定性配色的占位块，避免出现空洞。
                        let tile_rc = RECT {
                            left: x,
                            top: y,
                            right: x + metrics.icon,
                            bottom: y + metrics.icon,
                        };
                        fill(hdc, &tile_rc, placeholder_color(&item.key));
                        let inset = (metrics.icon / 4).max(1);
                        let inner = RECT {
                            left: x + inset,
                            top: y + inset,
                            right: x + metrics.icon - inset,
                            bottom: y + metrics.icon - inset,
                        };
                        fill(hdc, &inner, rgb(0xFF_FFFF));
                    }
                }
                if item.running {
                    // 运行指示条：图标正下方居中，宽度取图标一半（对齐 Win11 任务栏观感）。
                    let width = (metrics.icon / 2).max(3);
                    let indicator = RECT {
                        left: x + (metrics.icon - width) / 2,
                        top: y + metrics.icon + 1,
                        right: x + (metrics.icon - width) / 2 + width,
                        bottom: y + metrics.icon + 3,
                    };
                    fill(hdc, &indicator, foreground);
                }
            }
            BarTile::More { .. } => {
                if bar.hover == Some(slot) {
                    fill(hdc, &slot_rc, hover_color);
                }
                // 「更多」格：三个并排小方块（省略号），沿用前景色；
                // 具体剩余项数由读屏与后续浮出列表承担，这里只做可点入口。
                let dot = (metrics.icon / 6).max(2);
                let gap = (dot * 3 / 2).max(1);
                let total = dot * 3 + gap * 2;
                let left = x + (metrics.icon - total) / 2;
                let top = y + (metrics.icon - dot) / 2;
                for step in 0..3 {
                    let dot_rc = RECT {
                        left: left + step * (dot + gap),
                        top,
                        right: left + step * (dot + gap) + dot,
                        bottom: top + dot,
                    };
                    fill(hdc, &dot_rc, foreground);
                }
            }
            // 新增单元类型默认不绘制，避免未实现时画出错位内容。
            #[allow(unreachable_patterns)]
            _ => {}
        }
        // 焦点环画在最上层：仅窗口持有键盘焦点时显示，颜色取强调色令牌。
        if has_focus && bar.focus == Some(slot) {
            stroke(hdc, &slot_rc, (metrics.icon / 14).max(1), focus_color);
        }
    }
}

/// 命中的页内单元与槽位（按栏内纵坐标）；未命中返回 `None`。
#[allow(unsafe_code)]
unsafe fn bar_tile_at(
    hwnd: HWND,
    state: *mut WindowProcState,
    y: i32,
) -> Option<(usize, deskmat_core::bar::BarTile)> {
    let layout = bar_layout(hwnd, state)?;
    let page = (*state)
        .bar
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .page;
    let tile = layout.tile_at(page, y)?;
    layout
        .page_tiles(page)
        .iter()
        .position(|candidate| *candidate == tile)
        .map(|slot| (slot, tile))
}

/// 画矩形边框（`thickness` 物理像素，向内收）。
#[allow(unsafe_code)]
unsafe fn stroke(hdc: HDC, rect: &RECT, thickness: i32, color: COLORREF) {
    let thickness = thickness.max(1);
    let top = RECT {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.top + thickness,
    };
    let bottom = RECT {
        left: rect.left,
        top: rect.bottom - thickness,
        right: rect.right,
        bottom: rect.bottom,
    };
    let left = RECT {
        left: rect.left,
        top: rect.top + thickness,
        right: rect.left + thickness,
        bottom: rect.bottom - thickness,
    };
    let right = RECT {
        left: rect.right - thickness,
        top: rect.top + thickness,
        right: rect.right,
        bottom: rect.bottom - thickness,
    };
    for edge in [top, bottom, left, right] {
        fill(hdc, &edge, color);
    }
}

/// 渲染「更多」格的读屏名称：按编排层传入的语言模板替换 `{n}`。
///
/// 模板未注入时退回内置中文模板（`更多 {n}`），保证任何情况下都有可播报的名称而不是空串。
fn render_more_label(template: Option<&str>, hidden: usize) -> String {
    let template = template.unwrap_or("更多 {n}");
    template.replace("{n}", &hidden.to_string())
}

/// 按当前页与布局重建可访问快照，供逐项 `IAccessible` 读取。
///
/// 快照内容是**屏幕物理像素**矩形与当前状态，绘制后 / 项集变化后 / 翻页后重建；
/// 多个线程只读同一份快照，避免可访问对象回调里再读窗口状态。
#[allow(unsafe_code)]
unsafe fn a11y_snapshot(hwnd: HWND, state: *mut WindowProcState) -> Option<A11ySnapshot> {
    if state.is_null() {
        return None;
    }
    let layout = bar_layout(hwnd, state)?;
    let mut client = RECT::default();
    let _ = GetClientRect(hwnd, &mut client);
    // 客户区原点在屏幕上的位置：子元素要给 MSAA 客户端屏幕坐标。
    let mut origin = POINT::default();
    let _ = ClientToScreen(hwnd, &mut origin);
    let has_focus = (*state).has_focus.load(Ordering::Acquire);
    let mut children = Vec::new();
    {
        let bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let page = bar.page;
        for (slot, tile) in layout.page_tiles(page).iter().enumerate() {
            let Some(rect) = layout.tile_rect(page, slot) else {
                continue;
            };
            // 只暴露真正落在客户区内的单元：滚出可视区的项读屏不该念到。
            if rect.y < 0 || rect.y + rect.h > client.bottom {
                continue;
            }
            let (name, enabled, running) = match tile {
                BarTile::Item(index) => match bar.items.get(*index) {
                    Some(item) => (item.a11y_name(), item.enabled, item.running),
                    None => continue,
                },
                BarTile::More { hidden, .. } => (
                    render_more_label(bar.more_label.as_deref(), *hidden),
                    true,
                    false,
                ),
                // `BarTile` 非穷尽：新增单元类型暂不暴露，避免念错内容。
                _ => continue,
            };
            children.push(A11yChild {
                name,
                rect: RECT {
                    left: origin.x + rect.x,
                    top: origin.y + rect.y,
                    right: origin.x + rect.x + rect.w,
                    bottom: origin.y + rect.y + rect.h,
                },
                focused: has_focus && bar.focus == Some(slot),
                enabled,
                running,
            });
        }
    }
    Some(A11ySnapshot { children })
}

/// 重建快照供可访问对象读取（不发事件；绘制路径也走这里）。
#[allow(unsafe_code)]
unsafe fn refresh_a11y(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    if let Some(snapshot) = a11y_snapshot(hwnd, state) {
        (*state).a11y.publish(snapshot);
    }
}

/// 重建快照并通知读屏（best-effort）。
///
/// 事件里的子元素编号取 MSAA 的 1 起编号（槽位 + 1），无焦点时用 0 表示对象自身。
#[allow(unsafe_code)]
unsafe fn publish_bar_a11y(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    refresh_a11y(hwnd, state);
    let focus = (*state)
        .a11y
        .focused()
        .map(|child| child as i32)
        .unwrap_or(0);
    NotifyWinEvent(EVENT_OBJECT_FOCUS, hwnd, OBJID_CLIENT.0, focus);
    NotifyWinEvent(EVENT_OBJECT_STATECHANGE, hwnd, OBJID_CLIENT.0, focus);
    NotifyWinEvent(EVENT_OBJECT_NAMECHANGE, hwnd, OBJID_CLIENT.0, focus);
}

/// 改写图标列焦点项：同步读屏播报与重绘；返回是否发生变化。
#[allow(unsafe_code)]
unsafe fn set_bar_focus(hwnd: HWND, state: *mut WindowProcState, target: Option<usize>) -> bool {
    if state.is_null() {
        return false;
    }
    let changed = {
        let mut bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if bar.focus == target {
            false
        } else {
            bar.focus = target;
            true
        }
    };
    if changed {
        publish_bar_a11y(hwnd, state);
        let _ = InvalidateRect(hwnd, None, false);
    }
    changed
}

/// 切换到指定溢出页：页码由布局规范化，切换后清掉旧页的悬停 / 焦点并重绘。
#[allow(unsafe_code)]
unsafe fn set_bar_page(hwnd: HWND, state: *mut WindowProcState, page: usize) {
    if state.is_null() {
        return;
    }
    let Some(layout) = bar_layout(hwnd, state) else {
        return;
    };
    let page = layout.normalize_page(page);
    let changed = {
        let mut bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if bar.page == page {
            false
        } else {
            bar.page = page;
            // 槽位含义随页变化，悬停与焦点一并复位，避免指到别的项上。
            bar.hover = None;
            bar.focus = None;
            true
        }
    };
    if changed {
        publish_bar_a11y(hwnd, state);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

/// 激活当前焦点单元：普通项出队 `BarItemActivated`，「更多」格翻页；返回是否消费按键。
#[allow(unsafe_code)]
unsafe fn activate_bar_focus(hwnd: HWND, state: *mut WindowProcState) -> bool {
    if state.is_null() {
        return false;
    }
    let Some(layout) = bar_layout(hwnd, state) else {
        return false;
    };
    let (slot, page) = {
        let bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (bar.focus, bar.page)
    };
    let Some(slot) = slot else {
        return false;
    };
    let Some(tile) = layout.page_tiles(page).get(slot).copied() else {
        return false;
    };
    match tile {
        BarTile::Item(index) => {
            let key = {
                let bar = (*state)
                    .bar
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                bar.items
                    .get(index)
                    .filter(|item| item.enabled)
                    .map(|item| item.key.clone())
            };
            match key {
                Some(key) => {
                    (*state).events.push(WindowEvent::BarItemActivated { key });
                    true
                }
                None => false,
            }
        }
        BarTile::More { page, .. } => {
            set_bar_page(hwnd, state, page);
            true
        }
        #[allow(unreachable_patterns)]
        _ => false,
    }
}

/// 应答 `WM_GETOBJECT`：把（惰性建立并缓存的）逐项可访问对象交给系统。
///
/// 返回 `None` 表示建立对象失败，调用方退回 `DefWindowProcW`（系统给默认对象）。
#[allow(unsafe_code)]
unsafe fn bar_accessibility_lresult(
    hwnd: HWND,
    state: *mut WindowProcState,
    wparam: WPARAM,
) -> Option<LRESULT> {
    let mut cache = (*state)
        .a11y_object
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if cache.is_none() {
        let accessible: IAccessible =
            BarAccessible::new((*state).a11y.clone(), hwnd, WM_BAR_A11Y).into();
        *cache = Some(accessible);
    }
    let accessible = cache.as_ref()?;
    // SAFETY: 对象实现了 OLE 自由线程/套间要求的 IUnknown，且与窗口同线程；失败只表示系统拒绝。
    Some(LresultFromObject(&IAccessible::IID, wparam, accessible))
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
        WM_GETOBJECT => {
            // 客户端（讲述人 / NVDA / Inspect）要窗口的 MSAA 对象：给出逐项实现。
            // 注意 lparam 里的对象编号按低 32 位比对：不同客户端分别以 `-4` 与
            // `0xFFFFFFFC` 两种形式填写，只看符号扩展会漏掉后半类请求。
            if !state.is_null() && lparam.0 as u32 == OBJID_CLIENT.0 as u32 {
                if let Some(lresult) = bar_accessibility_lresult(hwnd, state, wparam) {
                    return lresult;
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_BAR_A11Y => {
            // 可访问对象只入队命令，改窗口状态的动作统一回到 UI 线程执行。
            if !state.is_null() {
                for command in (*state).a11y.drain() {
                    match command {
                        A11yCommand::Activate(slot) => {
                            let _ = set_bar_focus(hwnd, state, Some(slot));
                            let _ = activate_bar_focus(hwnd, state);
                        }
                        A11yCommand::Focus(slot) => {
                            // 读屏请求落焦点：窗口取焦点后再把焦点环移到该格。
                            let _ = SetFocus(hwnd);
                            let _ = set_bar_focus(hwnd, state, Some(slot));
                        }
                    }
                }
            }
            LRESULT(0)
        }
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
                // 图标列叠在栏体之上绘制（悬停底色 / 图标 / 运行指示条）。
                paint_bar_items(hdc, hwnd, state);
                let _ = EndPaint(hwnd, &ps);
            }
            // 绘制结束后内容与几何才是最终态：刷新可访问快照（不发事件，避免刷屏）。
            refresh_a11y(hwnd, state);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !state.is_null() {
                let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                let hovered = bar_tile_at(hwnd, state, y).map(|(slot, _tile)| slot);
                let changed = {
                    let mut bar = (*state)
                        .bar
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if bar.hover == hovered {
                        false
                    } else {
                        bar.hover = hovered;
                        true
                    }
                };
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                // 首次进入窗口时登记离开跟踪，用户移出后收到 WM_MOUSELEAVE 清悬停。
                if !(*state).tracking_leave.swap(true, Ordering::AcqRel) {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut track);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if !state.is_null() {
                (*state).tracking_leave.store(false, Ordering::Release);
                let changed = {
                    let mut bar = (*state)
                        .bar
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    bar.hover.take().is_some()
                };
                if changed {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !state.is_null() {
                let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                if let Some((slot, tile)) = bar_tile_at(hwnd, state, y) {
                    // 点击既激活单元，也把键盘焦点落在该格上（不激活窗口，保持不抢前台）。
                    let _ = SetFocus(hwnd);
                    let _ = set_bar_focus(hwnd, state, Some(slot));
                    match tile {
                        BarTile::Item(index) => {
                            let key = {
                                let bar = (*state)
                                    .bar
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                bar.items.get(index).map(|item| item.key.clone())
                            };
                            if let Some(key) = key {
                                (*state).events.push(WindowEvent::BarItemActivated { key });
                            }
                        }
                        // 「更多」格：翻到下一页，不触发生命周期。
                        BarTile::More { page, .. } => set_bar_page(hwnd, state, page),
                        #[allow(unreachable_patterns)]
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_SETFOCUS => {
            if !state.is_null() {
                (*state).has_focus.store(true, Ordering::Release);
                let has_items = {
                    let bar = (*state)
                        .bar
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    !bar.items.is_empty()
                };
                if has_items {
                    // 首次进入焦点时落到首项；已有焦点项则原位恢复并重播名称。
                    let current = (*state)
                        .bar
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .focus;
                    match current {
                        Some(index) => {
                            publish_bar_a11y(hwnd, state);
                            let _ = set_bar_focus(hwnd, state, Some(index));
                        }
                        None => {
                            let _ = set_bar_focus(hwnd, state, Some(0));
                        }
                    }
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            if !state.is_null() {
                (*state).has_focus.store(false, Ordering::Release);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            // 只有持有键盘焦点的窗口才消费按键；失焦时交回系统默认处理。
            if !state.is_null() && (*state).has_focus.load(Ordering::Acquire) {
                let forward = GetKeyState(VK_SHIFT.0 as i32) >= 0;
                let key = wparam.0 as u32;
                if key == VK_TAB.0 as u32 {
                    // Tab / Shift+Tab：在**当前页的单元**之间循环移动焦点（含「更多」格）。
                    if let Some(layout) = bar_layout(hwnd, state) {
                        let (current, page) = {
                            let bar = (*state)
                                .bar
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            (bar.focus, bar.page)
                        };
                        let slots = layout.page_tiles(page).len();
                        let next = BarLayout::step_in(slots, current, forward);
                        let _ = set_bar_focus(hwnd, state, next);
                    }
                    return LRESULT(0);
                }
                if key == VK_RETURN.0 as u32 || key == VK_SPACE.0 as u32 {
                    // Enter / 空格：激活当前焦点单元（普通项或「更多」翻页）。
                    let _ = activate_bar_focus(hwnd, state);
                    return LRESULT(0);
                }
                if key == VK_ESCAPE.0 as u32 {
                    // Esc：收起焦点环（键盘焦点仍留在窗口，便于继续 Tab）。
                    let _ = set_bar_focus(hwnd, state, None);
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_RBUTTONUP => {
            if !state.is_null() {
                // SAFETY: state 来自 create_with_events 的 Box::into_raw，在 WM_NCDESTROY 前有效。
                (*state).events.push(WindowEvent::SettingsRequested);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // DPI 变化：先按系统建议矩形重排（不建议自行推算，宏边框/工作区口径由系统给），
            // 再按新 DPI 重建图标并通知编排层重算 appbar 厚度与占位。
            // SAFETY: lparam 指向系统提供的 RECT（仅在本消息处理期间有效），按值拷出。
            let suggested = unsafe { *(lparam.0 as *const RECT) };
            // SAFETY: hwnd 有效；建议矩形来自系统，无需再校验范围。
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            let dpi = (wparam.0 & 0xFFFF) as u32;
            if !state.is_null() {
                // SAFETY: state 在 WM_NCDESTROY 前有效；重建只改写图标缓存与项状态。
                unsafe {
                    reload_bar_icons(hwnd, state);
                    (*state).events.push(WindowEvent::MetricsChanged { dpi });
                }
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
        assert_eq!(light.focus, rgb(0x00_67C0));
        let dark = BarTokens::for_theme(&Theme::DARK);
        assert_eq!(dark.background, rgb(0x20_2020));
        assert_eq!(dark.foreground, rgb(0xF0_F0F0));
        assert_eq!(dark.separator, rgb(0x3A_3A3A));
        assert_eq!(dark.focus, rgb(0x60_CDFF));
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

    #[test]
    #[allow(unsafe_code)]
    fn bar_click_enqueues_activated_key() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, events) =
            Win32Window::create_with_events("图标列点击", Rect::new(0, 0, 48, 160), &theme)?;
        let items = vec![
            BarItem::new("clock", "时钟", None).with_running(true),
            BarItem::new("notes", "便签", None),
            BarItem::new("todo", "待办", None),
        ];
        window.set_bar_items(&items)?;

        // 取第 2 项（`notes`）的纵向中心，模拟一次左键抬起。
        let (y, in_gap) = unsafe {
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null());
            let mut rc = RECT::default();
            let _ = GetClientRect(window.hwnd(), &mut rc);
            let layout = BarLayout::new(
                items.len(),
                rc.right - rc.left,
                rc.bottom - rc.top,
                window_dpi(window.hwnd()),
            );
            let rect = layout.item_rect(1).unwrap_or_default();
            // 间距坐标：两项之间的缝隙应命中不到任何项。
            let gap_y = rect.y + rect.h + layout.metrics().gap / 2;
            (rect.y + rect.h / 2, gap_y)
        };

        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_MOUSEMOVE,
                WPARAM(0),
                LPARAM((y as isize) << 16),
            );
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_LBUTTONUP,
                WPARAM(0),
                LPARAM((y as isize) << 16),
            );
        }
        assert_eq!(
            events.try_pop(),
            Some(WindowEvent::BarItemActivated {
                key: "notes".into()
            })
        );
        // 缝隙不产生点击事件。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_LBUTTONUP,
                WPARAM(0),
                LPARAM((in_gap as isize) << 16),
            );
        }
        assert_eq!(events.try_pop(), None);

        // 清空图标列后不再命中。
        window.set_bar_items(&[])?;
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn dpi_change_applies_suggested_rect_and_reloads_bar() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, events) =
            Win32Window::create_with_events("DPI 变化", Rect::new(0, 0, 48, 160), &theme)?;
        let items = vec![
            BarItem::new("clock", "时钟", None).with_running(true),
            BarItem::new("notes", "便签", None),
        ];
        window.set_bar_items(&items)?;

        // 模拟系统在 150% 显示器上投递的 `WM_DPICHANGED`：wparam 低字为新 DPI，
        // lparam 指向建议矩形（这里故意取负坐标，覆盖副屏在主屏左侧的情形）。
        let suggested = RECT {
            left: -480,
            top: -20,
            right: -408,
            bottom: 400,
        };
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_DPICHANGED,
                WPARAM(((150 << 16) | 150) as usize),
                LPARAM(&suggested as *const RECT as isize),
            );
        }

        // 窗口直接采用系统建议矩形（不自算，避免宏边框与工作区口径不一致）。
        let bounds = window.bounds();
        assert_eq!(
            (bounds.x, bounds.y, bounds.w, bounds.h),
            (-480, -20, 72, 420)
        );
        // 编排层据此重算 appbar 厚度与占位。
        assert_eq!(
            events.try_pop(),
            Some(WindowEvent::MetricsChanged { dpi: 150 })
        );

        // 图标按新边长重建：项与图标槽位一一对应，悬停态随旧命中位置清空。
        unsafe {
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null());
            let bar = (*state)
                .bar
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(bar.items.len(), 2);
            assert_eq!(bar.icons.len(), 2);
            assert_eq!(bar.hover, None);
        }
        assert_eq!(events.try_pop(), None);
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn overflow_more_tile_pages_to_next_layer() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        // 窗口高度远远放不下 10 项，必然进入溢出分页。
        let (window, events) =
            Win32Window::create_with_events("溢出分页", Rect::new(0, 0, 48, 160), &theme)?;
        let items: Vec<BarItem> = (0..10)
            .map(|index| BarItem::new(format!("p{index}"), format!("项{index}"), None))
            .collect();
        window.set_bar_items(&items)?;

        let (page_len, more_slot, more_y, first_next_y) = unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(window.hwnd(), &mut rc);
            let layout = BarLayout::new(
                items.len(),
                rc.right - rc.left,
                rc.bottom - rc.top,
                window_dpi(window.hwnd()),
            );
            assert!(layout.has_overflow(), "160 高度装不下 10 项");
            let tiles = layout.page_tiles(0);
            let more_slot = tiles
                .iter()
                .position(|tile| matches!(tile, BarTile::More { .. }))
                .unwrap_or(0);
            let more_y = layout.tile_rect(0, more_slot).map(|r| r.y + r.h / 2);
            let first_next_y = layout.tile_rect(1, 0).map(|r| r.y + r.h / 2);
            (layout.page_len(), more_slot, more_y, first_next_y)
        };

        // 点击「更多」格：翻到第 1 页，不产生激活事件。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_LBUTTONUP,
                WPARAM(0),
                LPARAM((more_y.unwrap_or(0) as isize) << 16),
            );
        }
        assert_eq!(events.try_pop(), None, "翻页不应触发插件激活");

        // 第 1 页首格对应全局第 page_len 项：点它应激活该项。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_LBUTTONUP,
                WPARAM(0),
                LPARAM((first_next_y.unwrap_or(0) as isize) << 16),
            );
        }
        assert_eq!(
            events.try_pop(),
            Some(WindowEvent::BarItemActivated {
                key: format!("p{page_len}")
            })
        );
        assert!(more_slot > 0);
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn click_focuses_item_and_enter_activates_it() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, events) =
            Win32Window::create_with_events("图标列键盘", Rect::new(0, 0, 48, 160), &theme)?;
        let items = vec![
            BarItem::new("clock", "时钟", None),
            BarItem::new("notes", "便签", None),
            BarItem::new("todo", "待办", None),
        ];
        window.set_bar_items(&items)?;

        // 点击第 3 项：既出队激活事件，也把键盘焦点落到该项。
        let y = unsafe {
            let mut rc = RECT::default();
            let _ = GetClientRect(window.hwnd(), &mut rc);
            let layout = BarLayout::new(
                items.len(),
                rc.right - rc.left,
                rc.bottom - rc.top,
                window_dpi(window.hwnd()),
            );
            let rect = layout.item_rect(2).unwrap_or_default();
            rect.y + rect.h / 2
        };
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_LBUTTONUP,
                WPARAM(0),
                LPARAM((y as isize) << 16),
            );
        }
        assert_eq!(
            events.try_pop(),
            Some(WindowEvent::BarItemActivated { key: "todo".into() })
        );

        // Enter 激活当前焦点项（仍是第 3 项）。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_KEYDOWN,
                WPARAM(VK_RETURN.0 as usize),
                LPARAM(0),
            );
        }
        assert_eq!(
            events.try_pop(),
            Some(WindowEvent::BarItemActivated { key: "todo".into() })
        );

        // Esc 收起焦点环后 Enter 不再激活。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_KEYDOWN,
                WPARAM(VK_ESCAPE.0 as usize),
                LPARAM(0),
            );
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_KEYDOWN,
                WPARAM(VK_RETURN.0 as usize),
                LPARAM(0),
            );
        }
        assert_eq!(events.try_pop(), None);
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn window_focus_lands_on_first_item_and_publishes_snapshot() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, events) =
            Win32Window::create_with_events("读屏名称", Rect::new(0, 0, 48, 160), &theme)?;
        let items = vec![
            BarItem::new("clock", "时钟", None)
                .with_running(true)
                .with_status("正在运行"),
            BarItem::new("notes", "便签", None).with_status("已停止"),
        ];
        window.set_bar_items(&items)?;

        // 窗口获得键盘焦点：焦点落到首项，读屏名称按"标题 + 项名 + 状态"拼接。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_SETFOCUS,
                WPARAM(0),
                LPARAM(0),
            );
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null());
            assert!((*state).has_focus.load(Ordering::Acquire));
            assert_eq!(
                (*state)
                    .bar
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .focus,
                Some(0)
            );
            let snapshot = (*state).a11y.snapshot_for_test();
            assert_eq!(snapshot.children.len(), 2);
            assert!(snapshot.children[0].focused);
            assert_eq!(snapshot.children[0].name, "时钟 正在运行");
            assert_eq!(snapshot.children[1].name, "便签 已停止");
            assert!(!snapshot.children[1].running);
            // 子元素矩形是屏幕坐标，且横向落在栏厚内（回归 60px 格宽那次布局缺陷）。
            let first = snapshot.children[0].rect;
            assert!(
                first.right - first.left <= 48,
                "子元素宽度: {}",
                first.right - first.left
            );
            assert!(first.left >= 0);
        }

        // 失焦后焦点环熄灭，Enter 不再激活。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_KILLFOCUS,
                WPARAM(0),
                LPARAM(0),
            );
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_KEYDOWN,
                WPARAM(VK_RETURN.0 as usize),
                LPARAM(0),
            );
        }
        assert_eq!(events.try_pop(), None);
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn accessible_object_exposes_items_and_dispatches_default_action() -> Result<()> {
        use windows::core::VARIANT;

        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // MSAA 客户端走 COM：本线程按 STA 初始化（若编排层已初始化会返回 CHANGED_MODE，忽略）。
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(
                None,
                windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
            );
        }
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, events) =
            Win32Window::create_with_events("主栏读屏", Rect::new(0, 0, 48, 160), &theme)?;
        let items = vec![
            BarItem::new("clock", "时钟", None)
                .with_running(true)
                .with_status("正在运行"),
            BarItem::new("notes", "便签", None).with_status("已停止"),
        ];
        window.set_bar_items(&items)?;

        unsafe {
            // 先直连一次 WM_GETOBJECT：返回 0 说明对象没能交给系统（LresultFromObject 失败）。
            let answered = windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_GETOBJECT,
                WPARAM(0),
                LPARAM(OBJID_CLIENT.0 as isize),
            );
            assert_ne!(answered.0, 0, "WM_GETOBJECT 应返回可访问对象的 lresult");
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null(), "窗口应挂接过程状态");
            let mut raw: *mut std::ffi::c_void = std::ptr::null_mut();
            crate::error::map_result(
                windows::Win32::UI::Accessibility::AccessibleObjectFromWindow(
                    window.hwnd(),
                    OBJID_CLIENT.0 as u32,
                    &IAccessible::IID,
                    &mut raw,
                ),
            )?;
            assert!(!raw.is_null(), "WM_GETOBJECT 应返回主栏的可访问对象");
            let acc: IAccessible = Interface::from_raw(raw);
            assert_eq!(
                crate::error::map_result(acc.accChildCount())?,
                2,
                "两个插件项应对应两个简单子元素"
            );
            let first = VARIANT::from(1i32);
            assert_eq!(
                crate::error::map_result(acc.get_accName(&first))?.to_string(),
                "时钟 正在运行"
            );
            assert_eq!(
                crate::error::map_result(acc.get_accName(&VARIANT::from(2i32)))?.to_string(),
                "便签 已停止"
            );
            // 命中测试取第一格中心点：应命回同一个子元素编号。
            let (mut left, mut top, mut width, mut height) = (0i32, 0i32, 0i32, 0i32);
            crate::error::map_result(acc.accLocation(
                &mut left,
                &mut top,
                &mut width,
                &mut height,
                &first,
            ))?;
            assert!(width > 0 && height > 0, "子元素应有非空屏幕矩形");
            let hit = crate::error::map_result(acc.accHitTest(left + width / 2, top + height / 2))?;
            assert_eq!(i32::try_from(&hit).unwrap_or(0), 1);
            // 默认动作：只入队命令，窗口过程消费后才出队一次激活事件。
            crate::error::map_result(acc.accDoDefaultAction(&first))?;
            assert_eq!(events.try_pop(), None, "命令应先停在队列里");
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_BAR_A11Y,
                WPARAM(0),
                LPARAM(0),
            );
        }
        assert!(
            matches!(events.try_pop(), Some(WindowEvent::BarItemActivated { key }) if key == "clock")
        );
        Ok(())
    }
}
