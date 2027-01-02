//! 窗口（可绘制表面）的 Win32 实现。
//!
//! 对应 [`deskmat_core::surface::Surface`]。

use deskmat_core::animation::{alpha_u8, HoverPill, FRAME_MS, HOVER_FADE_MS};
use deskmat_core::autohide::{AutoHide, AutoHidePhase, HIDE_DELAY_MS};
use deskmat_core::badge::{format_badge, BadgeMetrics, Progress};
use deskmat_core::bar::{BarItem, BarLayout, BarMetrics, BarTile};
use deskmat_core::error::{Error, Result};
use deskmat_core::flyout::FlyoutContent;
use deskmat_core::skin::{blend_onto, BarSkin};
use deskmat_core::surface::Surface;
use deskmat_core::theme::Theme;
use deskmat_core::types::Rect;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::ThreadId;
use windows::core::{w, Interface, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, ClientToScreen, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    CreateRoundRectRgn, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect,
    FillRgn, GetDC, GetTextExtentPoint32W, InvalidateRect, ReleaseDC, SelectObject, SetBkMode,
    SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DRAW_TEXT_FORMAT, DT_CENTER, DT_NOPREFIX,
    DT_SINGLELINE, DT_VCENTER, FF_DONTCARE, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS, PAINTSTRUCT, SRCCOPY,
    TRANSPARENT,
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
    GetWindowRect, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassExW, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, DI_NORMAL, EVENT_OBJECT_FOCUS,
    EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_STATECHANGE, GWLP_USERDATA, HICON, IDC_ARROW,
    OBJID_CLIENT, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_SHOWNA, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_APP, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_GETOBJECT, WM_KEYDOWN,
    WM_KILLFOCUS, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONUP, WM_SETFOCUS,
    WM_TIMER, WNDCLASSEXW,
};

use crate::a11y::{A11yChild, A11yCommand, A11yShared, A11ySnapshot, BarAccessible};
use crate::flyout_window::FlyoutWindow;
use crate::icon::IconCache;

/// 可访问对象投递命令用的自定义消息（`WM_APP` 段内，仅本窗口类使用）。
const WM_BAR_A11Y: u32 = WM_APP + 0x23;

/// 窗口类名。
const CLASS_NAME: PCWSTR = w!("DeskMatBarWindow");

/// 自动隐藏动画定时器（16ms ≈ 60fps）。
const TIMER_SLIDE: usize = 1;

/// 自动隐藏的延迟收起定时器（指针离开栏体后等一段时间再滑出）。
const TIMER_HIDE_DELAY: usize = 2;

/// 悬停浮层的延迟显示定时器（停在格子上超过该时长才弹，滑过时不会闪）。
const TIMER_FLYOUT: usize = 3;

/// 悬停浮层的显示延迟（毫秒）。
const FLYOUT_DELAY_MS: u32 = 350;

/// 悬停胶囊淡入淡出的帧定时器（16ms ≈ 60fps）。
///
/// 只在过渡进行中挂表，走完即停：静止时的主栏不产生任何定时器唤醒。
const TIMER_HOVER: usize = 4;

/// 浮层状态码：已安排延迟显示（悬停在插件项上）。
const FLYOUT_SCHEDULED: i32 = 1;
/// 浮层状态码：当前悬停位置不是插件项（或没有悬停）。
const FLYOUT_NOT_ON_ITEM: i32 = 2;
/// 浮层状态码：条目缺少可显示文字。
const FLYOUT_NO_CONTENT: i32 = 3;
/// 浮层状态码：取屏幕矩形失败。
const FLYOUT_NO_SCREEN: i32 = 4;
/// 浮层状态码：窗口显示成功。
const FLYOUT_SHOWN: i32 = 5;
/// 浮层状态码：窗口显示失败。
const FLYOUT_SHOW_FAILED: i32 = 6;
/// 浮层状态码：延迟定时器设置失败。
const FLYOUT_TIMER_FAILED: i32 = 7;

/// 自动隐藏每帧推进的物理像素；按 DPI 换算后约 300ms 走完整个栏厚。
const SLIDE_STEP_LOGICAL: i32 = 5;

/// 一帧滑动（16ms）推进的物理像素。
fn slide_step(dpi: u32) -> i32 {
    crate::dpi::scale(SLIDE_STEP_LOGICAL, dpi).max(1)
}

/// AppBar 使用的窗口样式：不抢焦点、不进任务栏、无边框。
const EX_STYLE: WINDOW_EX_STYLE = WINDOW_EX_STYLE(
    windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW.0
        | windows::Win32::UI::WindowsAndMessaging::WS_EX_NOACTIVATE.0,
);

/// 主栏绘制令牌：由 [`BarSkin`] 折算成的 GDI 颜色，外加圆角半径。
///
/// 半透明的悬停/按下色在这里就折算成「叠在栏体上之后」的实色——GDI 的 `FillRect`
/// 不吃 alpha，先算好再画，观感与任务栏的半透明胶囊一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BarTokens {
    /// 栏体兜底纯色（背景快照不可用时填这条）。
    surface: COLORREF,
    /// 同一栏体基色的 `0xRRGGBB` 形式：禁用态折算按 RGB 通道混色，需要非 COLORREF 的值。
    surface_rgb: u32,
    /// 图标占位块文字 / 「更多」省略号。
    foreground: COLORREF,
    /// 悬停胶囊（已叠成实色）。
    hover: COLORREF,
    /// 同一悬停色的 `0xRRGGBB` 形式：过渡帧要按 RGBA 混色，需要非 COLORREF 的值。
    hover_rgb: u32,
    /// 按下胶囊（已叠成实色）。
    pressed: COLORREF,
    /// 运行指示条：运行中但不在前台。
    indicator: COLORREF,
    /// 运行指示条：前台项（强调色）。
    indicator_active: COLORREF,
    /// 键盘焦点环（强调色）。
    focus: COLORREF,
    /// 悬停 / 指示条的圆角半径（96 DPI 基准，绘制时按 DPI 缩放）。
    radius: i32,
}

impl BarTokens {
    /// 按主题取一套绘制令牌；深浅与高对比度口径全部由 [`BarSkin`] 决定。
    fn for_theme(theme: &Theme) -> Self {
        let skin = BarSkin::for_theme(theme);
        Self {
            surface: rgb(skin.surface),
            surface_rgb: skin.surface,
            foreground: rgb(skin.foreground),
            hover: rgb(skin.hover_solid()),
            hover_rgb: skin.hover_solid(),
            pressed: rgb(skin.pressed_solid()),
            indicator: rgb(skin.indicator),
            indicator_active: rgb(skin.indicator_active),
            focus: rgb(skin.focus),
            radius: skin.radius,
        }
    }

    /// 运行指示条颜色：前台项取强调色。
    fn indicator_for(&self, active: bool) -> COLORREF {
        if active {
            self.indicator_active
        } else {
            self.indicator
        }
    }
}

/// 把 `0xRRGGBB` 转为 GDI `COLORREF`（`0x00BBGGRR`）。
fn rgb(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

/// 某一格此刻应填的悬停胶囊颜色。
///
/// GDI 不吃 alpha，所以「过渡到一半」按 [`blend_onto`] 预先折成实色再填充——
/// 与禁用图标灰化同一套口径。返回 `None` 表示这一格此刻完全透明，连圆角区域
/// 都不用建（省掉每帧一次 `CreateRoundRectRgn`）。
#[allow(unsafe_code)]
unsafe fn hover_pill_color(
    state: *mut WindowProcState,
    slot: usize,
    tokens: &BarTokens,
) -> Option<COLORREF> {
    if state.is_null() {
        return None;
    }
    // 锁序恒为「先 bar 后 pill」：调用方已持有 bar 锁，这里不再反向去拿别的锁。
    let alpha = {
        let pill = (*state)
            .hover_pill
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pill.alpha(slot)
    };
    if alpha <= 0.0 {
        return None;
    }
    if alpha >= 1.0 {
        return Some(tokens.hover);
    }
    Some(rgb(blend_onto(
        tokens.surface_rgb,
        tokens.hover_rgb,
        alpha_u8(alpha),
    )))
}

/// 抓一次栏体背后的屏幕像素并压色，作为栏体底色。
///
/// **必须在窗口显示之前调用**：此时目标区域还是壁纸，抓到的才是“栏体背后”的像素；
/// 窗口已经显示时抓到的会是自己。主题变化不重抓，只按缓存原图重新压色（见
/// [`refresh_backdrop_tint`]）。
#[allow(unsafe_code)]
unsafe fn capture_backdrop(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    let rect = Rect::new(rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top);
    let skin = *(*state)
        .skin
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut captured = crate::backdrop::Backdrop::capture(rect).map(|mut shot| {
        shot.retint(&skin);
        shot
    });
    // 抓不到（远程会话、区域被遮挡）时留空：绘制退回纯色兜底，不影响启动。
    let mut slot = (*state)
        .snapshot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *slot = captured.take();
}

/// 按当前皮肤重新压色已有快照（主题切换时调用，不重抓屏幕）。
#[allow(unsafe_code)]
unsafe fn refresh_backdrop_tint(state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let skin = *(*state)
        .skin
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut slot = (*state)
        .snapshot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(shot) = slot.as_mut() {
        shot.retint(&skin);
    }
}

/// 窗口交互事件：由窗口过程写入，UI 线程消息循环在每轮开头取走处理。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowEvent {
    /// 用户在边栏窗口上右键并选中了菜单中的一项。
    ///
    /// 主栏右键不再是「直接开设置」——它和任务栏一样弹菜单，选中后才派发命令；
    /// 具体语义与托盘菜单完全一致（同一份 [`deskmat_core::tray::menu_items`]）。
    MenuCommand(deskmat_core::tray::TrayCommand),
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
    /// 自动隐藏状态变化（仿任务栏自动隐藏）。
    ///
    /// `hidden` 为真表示栏体已完全滑出屏幕、只剩贴边细条，编排层应把 AppBar 保留区
    /// 一并收窄；为假表示已（或即将）完全展开，保留区恢复完整厚度。
    AutoHideChanged {
        /// 是否已完全隐藏。
        hidden: bool,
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
    /// 上次播报给读屏的「名称/状态签名」；只有它变了才重播事件。
    ///
    /// 插件高频改角标 / 进度时签名不变，于是既不重建可访问对象、也不打断读屏。
    a11y_signature: Option<u64>,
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
            a11y_signature: None,
        }
    }
}

/// 每个边栏窗口在 `GWLP_USERDATA` 中挂接的窗口过程状态。
struct WindowProcState {
    events: WindowEvents,
    /// 绘制令牌（GDI 颜色），随主题刷新。
    tokens: Mutex<BarTokens>,
    /// 皮肤令牌（含 alpha 口径），压色背景快照时要用完整版本。
    skin: Mutex<BarSkin>,
    /// 栏体背景快照：模糊后的壁纸 + 主题压色。`None` 表示抓取失败，绘制退回纯色。
    snapshot: Mutex<Option<crate::backdrop::Backdrop>>,
    /// 自动隐藏状态机（仿 Win11 任务栏自动隐藏）。
    autohide: Mutex<AutoHide>,
    /// 栏体完全展开时贴着屏幕边缘的右边界（物理像素），滑动时据此换算横坐标。
    anchor_right: AtomicI32,
    /// 当前是否高对比度模式；为真时不做模糊，栏体压成不透明纯色。
    high_contrast: AtomicBool,
    /// 是否已登记鼠标离开跟踪（`TrackMouseEvent` 只需登记一次）。
    tracking_leave: AtomicBool,
    /// 窗口当前是否持有键盘焦点；为真时才绘制焦点环。
    has_focus: AtomicBool,
    /// 焦点是否由键盘输入引起（Tab / Enter）。鼠标点击不算，框与任务栏一致不画焦点环。
    focus_visible: AtomicBool,
    /// 主栏图标列状态。
    bar: Mutex<BarState>,
    /// 图标资源缓存。
    icons: Mutex<IconCache>,
    /// 逐项可访问对象的共享快照与命令队列。
    a11y: A11yShared,
    /// 已交给系统的可访问对象（`WM_GETOBJECT` 时惰性建立，之后复用同一实例）。
    a11y_object: Mutex<Option<IAccessible>>,
    /// 悬停浮层窗口（懒创建；属主窗口销毁时随之关闭）。
    flyout: Mutex<Option<FlyoutWindow>>,
    /// 最近一次浮层推进的粗粒度结果码（诊断与回归断言用，见 [Win32Window::flyout_status]）。
    flyout_status: AtomicI32,
    /// 读屏重播次数（诊断与回归断言用，见 [Win32Window::a11y_announces]）。
    a11y_announces: AtomicU64,
    /// 右键菜单状态（文案 + 控制台勾选态），由编排层经 [`Surface::set_command_menu`] 推下来。
    ///
    /// 与托盘共用同一份菜单契约（[`deskmat_core::tray::menu_items`]），右键时现算菜单项。
    menu: Mutex<deskmat_core::tray::TrayMenu>,
    /// 悬停胶囊的交叉过渡状态（旧格淡出 + 新格淡入）。
    ///
    /// 指针位置仍是 [`BarState::hover`]（命中判定只有一份），这里只负责「画多浓」。
    hover_pill: Mutex<HoverPill>,
    /// 上一动画帧的时间戳（`GetTickCount64`，0 = 未起帧），用来算真实帧间隔。
    hover_frame_ms: AtomicU64,
    /// 系统「显示动画」开关；关掉时过渡时长取 0，立即到位。
    animations: AtomicBool,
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
            // 皮肤与绘制令牌都由主题折算；亚克力改走背景快照，不再依赖 DWM 未公开属性。
            let skin = BarSkin::for_theme(theme);
            let state = Box::into_raw(Box::new(WindowProcState {
                events: events.clone(),
                tokens: Mutex::new(tokens),
                skin: Mutex::new(skin),
                snapshot: Mutex::new(None),
                autohide: Mutex::new(AutoHide::new(
                    bounds.w,
                    crate::dpi::scale(deskmat_core::autohide::STRIP_LOGICAL, 96),
                    false,
                )),
                anchor_right: AtomicI32::new(bounds.x + bounds.w),
                high_contrast: AtomicBool::new(theme.high_contrast),
                tracking_leave: AtomicBool::new(false),
                has_focus: AtomicBool::new(false),
                focus_visible: AtomicBool::new(false),
                bar: Mutex::new(BarState::new()),
                icons: Mutex::new(IconCache::new()),
                a11y: A11yShared::new(),
                a11y_object: Mutex::new(None),
                flyout: Mutex::new(None),
                flyout_status: AtomicI32::new(0),
                a11y_announces: AtomicU64::new(0),
                menu: Mutex::new(deskmat_core::tray::TrayMenu::default()),
                hover_pill: Mutex::new(HoverPill::new()),
                hover_frame_ms: AtomicU64::new(0),
                animations: AtomicBool::new(crate::motion::animations_enabled()),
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

    /// 最近一次悬停浮层推进的粗粒度结果码（诊断与回归断言用）。
    ///
    /// `0` 尚未推进、`1` 已安排延迟显示、`2` 当前悬停位置不是插件项、`3` 条目无可显示文字、
    /// `4` 取屏幕矩形失败、`5` 已显示、`6` 显示失败。
    pub fn flyout_status(&self) -> i32 {
        match self.proc_state() {
            // SAFETY: state 指向本窗口状态；只读一个原子字段。
            Ok(state) => unsafe { (*state).flyout_status.load(Ordering::Acquire) },
            Err(_) => 0,
        }
    }

    /// 当前溢出页（0 起）：诊断与回归断言用。
    ///
    /// `set_bar_items` 传入「同一序列」（项数与逐项 key 都没变）时必须保持原页，
    /// 否则插件每刷一次角标就会把用户从第 N 页踢回第一页。
    pub fn bar_page(&self) -> usize {
        match self.proc_state() {
            // SAFETY: state 指向本窗口状态；只读锁保护的一个计数。
            Ok(state) => unsafe {
                (*state)
                    .bar
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .page
            },
            Err(_) => 0,
        }
    }

    /// 项集刷新时已向读屏重播「名称/状态」的次数：诊断与回归断言用。
    ///
    /// 只有 `label` / `status` / `enabled` / `active` / 项序列真的变了才重播；
    /// 角标与进度更新只重绘，不计入这里（键盘焦点切换另走 `set_bar_focus`，也不计入）。
    pub fn a11y_announces(&self) -> u64 {
        match self.proc_state() {
            // SAFETY: state 指向本窗口状态；只读一个原子字段。
            Ok(state) => unsafe { (*state).a11y_announces.load(Ordering::Relaxed) },
            Err(_) => 0,
        }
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
        let layout = deskmat_core::bar::BarLayout::new(items.len(), thickness, length, dpi);
        let signature = deskmat_core::bar::name_signature(items);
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
        let (announce, lost_hover) = unsafe {
            let mut bar = (*state)
                .bar
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            // 同一序列（只改了名称/状态/角标/进度/图标）保留用户当前页；换序列才回第 0 页。
            let page = deskmat_core::bar::retained_page(&bar.items, bar.page, items, &layout);
            // 名称与状态都没变就不必重播读屏（角标/进度更新走这条高频路径）。
            let announce = bar.a11y_signature != Some(signature);
            let slots = layout.page_tiles(page).len();
            let mut lost_hover = false;
            bar.items = items.to_vec();
            bar.icons = icons;
            bar.page = page;
            bar.a11y_signature = Some(signature);
            if bar.hover.is_some_and(|slot| slot >= slots) {
                bar.hover = None;
                lost_hover = true;
            }
            if bar.focus.is_some_and(|slot| slot >= slots) {
                bar.focus = None;
            }
            (announce, lost_hover)
        };
        // SAFETY: 同上；名称/状态真变了才重播读屏，其余情况只请求重绘。
        unsafe {
            if lost_hover {
                // 悬停格已不存在：胶囊没有可延续的起点，立即归位比停在半透明更像样。
                settle_hover(self.hwnd, state);
            }
            if announce {
                (*state).a11y_announces.fetch_add(1, Ordering::Relaxed);
                publish_bar_a11y(self.hwnd, state);
            }
            let _ = InvalidateRect(self.hwnd, None, true);
            // 浮层若正开着，状态文案（运行中/已停止）要跟着新条目刷新。
            let visible = (*state)
                .flyout
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
                .is_some_and(|flyout| flyout.is_visible());
            if visible {
                show_flyout(self.hwnd, state);
            }
        }
        Ok(())
    }
}

#[allow(unsafe_code)]
impl Surface for Win32Window {
    fn show(&self) -> Result<()> {
        self.ensure_ui_thread()?;
        // SAFETY: hwnd 有效；state 指针在 WM_NCDESTROY 前一直有效。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut WindowProcState;
            // 显示前抓背景：此刻窗口还没盖住目标区域，抓到的是它背后的壁纸。
            if !state.is_null()
                && (*state)
                    .snapshot
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .is_none()
            {
                capture_backdrop(self.hwnd, state);
            }
            // SW_SHOWNA 表示显示但不激活。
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
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut WindowProcState;
            if !state.is_null() {
                // 几何变了：记下新的贴边右界（自动隐藏按它换算横坐标），
                // 并丢掉旧快照——尺寸不符会被 `blit` 拒掉，等下次显示前重抓。
                (*state)
                    .anchor_right
                    .store(bounds.x + bounds.w, Ordering::Release);
                *(*state)
                    .snapshot
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
                (*state)
                    .autohide
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .set_thickness(
                        bounds.w,
                        crate::dpi::scale(
                            deskmat_core::autohide::STRIP_LOGICAL,
                            self.current_dpi(),
                        ),
                    );
            }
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
        let skin = BarSkin::for_theme(theme);
        // SAFETY: hwnd 有效；state 指针在 WM_NCDESTROY 前一直有效。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut WindowProcState;
            if !state.is_null() {
                *(*state)
                    .tokens
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = tokens;
                *(*state)
                    .skin
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = skin;
                (*state)
                    .high_contrast
                    .store(theme.high_contrast, Ordering::Release);
                // 背景快照不重抓屏幕（此时已被自己盖住），只按新皮肤重新压色。
                refresh_backdrop_tint(state);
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

    fn set_auto_hide(&self, enabled: bool) -> Result<()> {
        self.ensure_ui_thread()?;
        let state = self.proc_state()?;
        // SAFETY: state 非空且由本窗口持有；只改状态机与窗口位置。
        unsafe {
            let dpi = window_dpi(self.hwnd);
            let strip = crate::dpi::scale(deskmat_core::autohide::STRIP_LOGICAL, dpi);
            let mut autohide = (*state)
                .autohide
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut rc = RECT::default();
            let _ = GetWindowRect(self.hwnd, &mut rc);
            autohide.set_thickness(rc.right - rc.left, strip);
            let moved = autohide.set_enabled(enabled);
            let offset = autohide.offset();
            drop(autohide);
            // 关闭自动隐藏时若栏体正在屏幕外，立刻滑回原位。
            if moved || offset != 0 {
                slide_bar(self.hwnd, state, offset);
            }
            let _ = KillTimer(self.hwnd, TIMER_SLIDE);
            let _ = KillTimer(self.hwnd, TIMER_HIDE_DELAY);
            // 开启自动隐藏后立刻排一次收起：任务栏也是一开就收，不必等指针先划过栏体一次
            // （否则启动后要等首次 WM_MOUSELEAVE 才会隐藏）。
            if enabled {
                schedule_bar_hide(self.hwnd, state);
            }
        }
        Ok(())
    }

    fn set_command_menu(&self, menu: &deskmat_core::tray::TrayMenu) -> Result<()> {
        self.ensure_ui_thread()?;
        let state = self.proc_state()?;
        // SAFETY: state 非空且由本窗口持有；只改写菜单状态，下次右键时现算菜单项。
        unsafe {
            (*state)
                .menu
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone_from(menu);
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
    drop(bar);
    // 胶囊按旧栏厚算出来的位置已经失效：直接归位，别留在半透明状态。
    settle_hover_state(state);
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
/// 占位块的确定性配色（`0xRRGGBB`，绘制与禁用态折算共用）。
fn placeholder_rgb(key: &str) -> u32 {
    let hash = key.bytes().fold(0u32, |acc, byte| {
        acc.wrapping_mul(31).wrapping_add(byte as u32)
    });
    PLACEHOLDER_COLORS[(hash as usize) % PLACEHOLDER_COLORS.len()]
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

/// 绘制主栏图标列：悬停胶囊、图标（或占位块）、运行指示条、键盘焦点环。
///
/// 几何全部取自 [`BarLayout`] 的 `icon_rect` / `hover_rect` / `indicator_rect`，
/// 本函数只负责把矩形落成像素——图标 24、格距 44、指示条贴内侧等口径都在 core。
#[allow(unsafe_code)]
unsafe fn paint_bar_items(hdc: HDC, hwnd: HWND, state: *mut WindowProcState) {
    let Some(layout) = bar_layout(hwnd, state) else {
        return;
    };
    let metrics = layout.metrics();
    let dpi = window_dpi(hwnd);
    let tokens = *(*state)
        .tokens
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let radius = crate::dpi::scale(tokens.radius, dpi);
    let has_focus = (*state).has_focus.load(Ordering::Acquire);
    let focus_visible = (*state).focus_visible.load(Ordering::Acquire);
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
        let Some(slot_rect) = layout.tile_rect(page, slot) else {
            continue;
        };
        if slot_rect.y < 0 || slot_rect.y + slot_rect.h > client.bottom {
            continue;
        }
        let hover_rect = to_rect(layout.hover_rect(slot_rect));
        let icon_rect = layout.icon_rect(slot_rect);
        let icon_side = icon_rect.w.min(icon_rect.h);
        match tile {
            BarTile::Item(index) => {
                let Some(item) = bar.items.get(*index) else {
                    continue;
                };
                if item.enabled {
                    // 禁用项不画悬停胶囊：它本来就不能点，不该给出可点反馈。
                    if let Some(color) = hover_pill_color(state, slot, &tokens) {
                        fill_round(hdc, &hover_rect, radius, color);
                    }
                }
                match bar.icons.get(*index).copied().flatten() {
                    Some(icon) if item.enabled => {
                        let _ = DrawIconEx(
                            hdc,
                            icon_rect.x,
                            icon_rect.y,
                            icon,
                            icon_side,
                            icon_side,
                            0,
                            None,
                            DI_NORMAL,
                        );
                    }
                    Some(icon) => {
                        // 禁用态图标：`DrawIconEx` 没有灰度/透明度开关，先画进 32bpp DIB，
                        // 逐像素去饱和再混回栏体底色，最后整块 BitBlt 上来。
                        if !draw_disabled_icon(hdc, hwnd, icon, icon_rect, tokens.surface_rgb) {
                            paint_placeholder(
                                hdc,
                                icon_rect,
                                radius,
                                &item.key,
                                tokens.surface_rgb,
                                true,
                            );
                        }
                    }
                    None => {
                        // 无效 / 未提供图标：画确定性配色的占位块，避免出现空洞。
                        paint_placeholder(
                            hdc,
                            icon_rect,
                            radius,
                            &item.key,
                            tokens.surface_rgb,
                            !item.enabled,
                        );
                    }
                }
                if item.running {
                    // 运行指示条：贴图标内侧的细长圆角胶囊；前台项取强调色。
                    let indicator = to_rect(layout.indicator_rect(slot_rect));
                    let pill = (indicator.bottom - indicator.top) / 2;
                    fill_round(hdc, &indicator, pill, tokens.indicator_for(item.active));
                }
                // 徽标与进度是插件自报的状态：只在可用项上画，禁用项连状态一起灰掉。
                if item.enabled {
                    let badges = BadgeMetrics::for_dpi(dpi);
                    if let Some(count) = item.badge {
                        if let Some(text) = format_badge(count) {
                            paint_badge(hdc, icon_rect, &text, &badges, &tokens);
                        }
                    }
                    if let Some(progress) = item.progress {
                        paint_progress(hdc, slot_rect, progress, &badges, &tokens);
                    }
                }
            }
            BarTile::More { .. } => {
                if let Some(color) = hover_pill_color(state, slot, &tokens) {
                    fill_round(hdc, &hover_rect, radius, color);
                }
                // 「更多」格：三个并排小方块（省略号），沿用前景色；
                // 具体剩余项数由读屏与后续浮出列表承担，这里只做可点入口。
                let dot = (metrics.icon / 6).max(2);
                let gap = (dot * 3 / 2).max(1);
                let total = dot * 3 + gap * 2;
                let left = icon_rect.x + (icon_side - total) / 2;
                let top = icon_rect.y + (icon_side - dot) / 2;
                for step in 0..3 {
                    let dot_rc = RECT {
                        left: left + step * (dot + gap),
                        top,
                        right: left + step * (dot + gap) + dot,
                        bottom: top + dot,
                    };
                    fill_round(hdc, &dot_rc, dot / 2, tokens.foreground);
                }
            }
            // 新增单元类型默认不绘制，避免未实现时画出错位内容。
            #[allow(unreachable_patterns)]
            _ => {}
        }
        // 焦点环画在最上层：仅窗口持有键盘焦点时显示，颜色取强调色令牌。
        if has_focus && focus_visible && bar.focus == Some(slot) {
            stroke(hdc, &hover_rect, (metrics.icon / 14).max(1), tokens.focus);
        }
    }
}

/// `core` 的 [`Rect`] 转成 GDI 的 `RECT`。
fn to_rect(rect: Rect) -> RECT {
    RECT {
        left: rect.x,
        top: rect.y,
        right: rect.x + rect.w,
        bottom: rect.y + rect.h,
    }
}

/// 画徽标：强调色圆角胶囊 + 居中的白色数字。
///
/// 尺寸与位置全部来自 [`BadgeMetrics::badge_rect`]，宽度按实测文字外框决定——「1」是正圆、
/// 「99+」是胶囊，右缘始终贴住图标右缘再向外顶 `inset`。数字用 GDI 直接画，不做图标合成。
#[allow(unsafe_code)]
unsafe fn paint_badge(
    hdc: HDC,
    icon_rect: Rect,
    text: &str,
    metrics: &BadgeMetrics,
    tokens: &BarTokens,
) {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let size = measure_text(hdc, &wide, metrics.font);
    let rect = metrics.badge_rect(icon_rect, size);
    let rc = to_rect(rect);
    fill_round(hdc, &rc, (rect.h / 2).max(1), tokens.focus);

    let font = create_ui_font(metrics.font, 600);
    let old = SelectObject(hdc, font);
    let _ = SetBkMode(hdc, TRANSPARENT);
    let _ = SetTextColor(hdc, rgb(0xFF_FFFF));
    let mut line_rect = rc;
    DrawTextW(
        hdc,
        &mut wide,
        &mut line_rect,
        DRAW_TEXT_FORMAT(DT_CENTER.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0),
    );
    SelectObject(hdc, old);
    let _ = DeleteObject(font);
}

/// 画进度条：贴格子底部的细条，确定态按千分比填强调色，不确定态填一段居中的短条。
#[allow(unsafe_code)]
unsafe fn paint_progress(
    hdc: HDC,
    slot: Rect,
    progress: Progress,
    metrics: &BadgeMetrics,
    tokens: &BarTokens,
) {
    let track = metrics.progress_rect(slot);
    // 轨道用悬停胶囊色（比底色略深），填充用强调色：深浅两色保证任何壁纸下都分得清。
    fill_round(hdc, &to_rect(track), track.h / 2, tokens.hover);
    let mut fill = track;
    match progress.fraction() {
        Some(ratio) => {
            fill.w = ((track.w as f32) * ratio).round() as i32;
            fill.w = fill.w.clamp(1, track.w);
        }
        None => {
            // 不确定态：居中放一段 40% 宽的短条，动画留给后续帧循环（U4）。
            fill.w = (track.w * 2 / 5).max(1);
            fill.x = track.x + (track.w - fill.w) / 2;
        }
    }
    fill_round(hdc, &to_rect(fill), fill.h / 2, tokens.focus);
}

/// 按像素高度与字重建一枚 UI 字体（调用方负责 `DeleteObject`）。
#[allow(unsafe_code)]
unsafe fn create_ui_font(pixel_height: i32, weight: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    CreateFontW(
        -pixel_height.max(1),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        u32::from(DEFAULT_CHARSET.0),
        u32::from(OUT_DEFAULT_PRECIS.0),
        u32::from(CLIP_DEFAULT_PRECIS.0),
        u32::from(CLEARTYPE_QUALITY.0),
        u32::from(DEFAULT_PITCH.0 | FF_DONTCARE.0),
        w!("Segoe UI"),
    )
}

/// 用给定字号实测文字外框宽度（像素）；量不出来时按「字数 × 字高 × 0.6」估算。
#[allow(unsafe_code)]
unsafe fn measure_text(hdc: HDC, text: &[u16], font_height: i32) -> i32 {
    let font = create_ui_font(font_height, 600);
    let old = SelectObject(hdc, font);
    let mut size = windows::Win32::Foundation::SIZE::default();
    let ok = GetTextExtentPoint32W(hdc, text, &mut size).as_bool();
    SelectObject(hdc, old);
    let _ = DeleteObject(font);
    if ok && size.cx > 0 {
        size.cx
    } else {
        (text.len() as i32 * font_height * 6 / 10).max(1)
    }
}

/// 画图标占位块：外层确定性配色圆角方块 + 内侧白色圆角块。
///
/// `disabled` 为真时两层都先经 [`deskmat_core::skin::disabled_solid`] 去饱和并混回栏体底色，
/// 与禁用态图标的观感保持一致（不代表「空图标」，只代表「不可点」）。
#[allow(unsafe_code)]
unsafe fn paint_placeholder(
    hdc: HDC,
    icon_rect: Rect,
    radius: i32,
    key: &str,
    surface: u32,
    disabled: bool,
) {
    let base = placeholder_rgb(key);
    let outer = if disabled {
        deskmat_core::skin::disabled_solid(base, surface)
    } else {
        base
    };
    let inner = if disabled {
        deskmat_core::skin::disabled_solid(0xFF_FFFF, surface)
    } else {
        0xFF_FFFF
    };
    let tile_rc = to_rect(icon_rect);
    fill_round(hdc, &tile_rc, radius, rgb(outer));
    let inset = (icon_rect.w.min(icon_rect.h) / 4).max(1);
    let inner_rc = RECT {
        left: tile_rc.left + inset,
        top: tile_rc.top + inset,
        right: tile_rc.right - inset,
        bottom: tile_rc.bottom - inset,
    };
    fill_round(hdc, &inner_rc, radius, rgb(inner));
}

/// 画「禁用态」图标：降饱和 + 按 [`deskmat_core::skin::DISABLED_ALPHA`] 混回栏体底色。
///
/// GDI 的 `DrawIconEx` 既没有灰度模式也不吃 alpha，因此先画进一张同尺寸的 32bpp DIB
/// （底色先铺 `surface`，图标外的透明区因此保持「没有图标」的观感），逐像素折算成
/// 不透明色，再整块 `BitBlt` 到目标 DC。DIB 或位图建不出来时返回 `false`，
/// 由调用方退回灰化占位块——宁可降级也不画出彩色图标。
#[allow(unsafe_code)]
unsafe fn draw_disabled_icon(hdc: HDC, hwnd: HWND, icon: HICON, rect: Rect, surface: u32) -> bool {
    let width = rect.w;
    let height = rect.h;
    if width <= 0 || height <= 0 {
        return false;
    }
    let screen = GetDC(hwnd);
    let dc = CreateCompatibleDC(screen);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
    let Ok(bitmap) = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut raw, None, 0) else {
        let _ = DeleteDC(dc);
        ReleaseDC(hwnd, screen);
        return false;
    };
    SelectObject(dc, HGDIOBJ(bitmap.0));

    let background = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    fill(dc, &background, rgb(surface));
    let _ = DrawIconEx(dc, 0, 0, icon, width, height, 0, None, DI_NORMAL);

    // SAFETY: `raw` 指向刚建的 DIB 像素区，长度恰为 width*height*4（32bpp 自上而下）。
    let pixels = std::slice::from_raw_parts_mut(raw as *mut u8, (width * height * 4) as usize);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let color = (u32::from(pixel[2]) << 16) | (u32::from(pixel[1]) << 8) | u32::from(pixel[0]);
        let faded = deskmat_core::skin::disabled_solid(color, surface);
        pixel[0] = (faded & 0xFF) as u8;
        pixel[1] = ((faded >> 8) & 0xFF) as u8;
        pixel[2] = ((faded >> 16) & 0xFF) as u8;
        pixel[3] = 0xFF;
    }

    let copied = BitBlt(hdc, rect.x, rect.y, width, height, dc, 0, 0, SRCCOPY).is_ok();
    let _ = DeleteObject(HGDIOBJ(bitmap.0));
    let _ = DeleteDC(dc);
    ReleaseDC(hwnd, screen);
    copied
}

/// 画圆角实心矩形（悬停胶囊 / 指示条 / 占位块）。
///
/// GDI 的 `FillRect` 只能画直角，圆角走 `CreateRoundRectRgn` + `FillRgn`；
/// `radius <= 0` 时退回直角填充，避免退化路径上多建一次 region。
#[allow(unsafe_code)]
unsafe fn fill_round(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    if radius <= 0 || rect.right <= rect.left || rect.bottom <= rect.top {
        fill(hdc, rect, color);
        return;
    }
    // SAFETY: rect 由调用方给出有效矩形；region 与 brush 都是本函数创建的临时对象，
    // 用完立即释放，不会泄漏。
    let rgn = CreateRoundRectRgn(
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius * 2,
        radius * 2,
    );
    if rgn.is_invalid() {
        fill(hdc, rect, color);
        return;
    }
    let brush = CreateSolidBrush(color);
    if !brush.is_invalid() {
        let _ = FillRgn(hdc, rgn, brush);
        let _ = DeleteObject(brush);
    }
    let _ = DeleteObject(HGDIOBJ(rgn.0));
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
        // 翻页后原悬停格已换语义：胶囊直接归位，不跟到新页的同一槽位。
        settle_hover(hwnd, state);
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

/// 按自动隐藏的当前偏移把栏体横移到新位置：贴右缘，向左让出 `offset` 像素。
#[allow(unsafe_code)]
unsafe fn slide_bar(hwnd: HWND, state: *mut WindowProcState, offset: i32) {
    if state.is_null() {
        return;
    }
    let anchor = (*state).anchor_right.load(Ordering::Acquire);
    let mut rc = RECT::default();
    if GetWindowRect(hwnd, &mut rc).is_err() {
        return;
    }
    let thickness = rc.right - rc.left;
    let x = anchor - thickness + offset;
    if x == rc.left {
        return;
    }
    // 只移动不改变尺寸，也不激活窗口：与任务栏自动隐藏的「滑出」观感一致。
    let _ = SetWindowPos(
        hwnd,
        None,
        x,
        rc.top,
        0,
        0,
        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
    );
}

/// 指针贴边或收到展开请求：进入滑出阶段并起动画定时器。
#[allow(unsafe_code)]
unsafe fn request_bar_reveal(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let started = {
        let mut autohide = (*state)
            .autohide
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        autohide.request_reveal()
    };
    if !started {
        return;
    }
    // 先通知编排层恢复完整保留区，再开始滑动：否则滑入过程中栏体会压住工作区内容。
    (*state)
        .events
        .push(WindowEvent::AutoHideChanged { hidden: false });
    let _ = SetTimer(hwnd, TIMER_SLIDE, 16, None);
}

/// 指针离开栏体：等 [`HIDE_DELAY_MS`] 后再收起（避免贴边误触）。
#[allow(unsafe_code)]
unsafe fn schedule_bar_hide(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let enabled = (*state)
        .autohide
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .enabled();
    if enabled {
        let _ = SetTimer(hwnd, TIMER_HIDE_DELAY, HIDE_DELAY_MS as u32, None);
    }
}

/// 悬停浮层的显示延迟：停在项上超过 [`FLYOUT_DELAY_MS`] 才弹，滑过时不闪。
///
/// 悬停格不是插件项（「更多」格 / 空栏）时立刻收起，并取消待显示的定时器。
#[allow(unsafe_code)]
unsafe fn schedule_flyout(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    if is_item_hover(hwnd, state) {
        (*state)
            .flyout_status
            .store(FLYOUT_SCHEDULED, Ordering::Release);
        // 重复调用会重置间隔：「换一格」等于重新计时。
        if SetTimer(hwnd, TIMER_FLYOUT, FLYOUT_DELAY_MS, None) == 0 {
            (*state)
                .flyout_status
                .store(FLYOUT_TIMER_FAILED, Ordering::Release);
        }
    } else {
        (*state)
            .flyout_status
            .store(FLYOUT_NOT_ON_ITEM, Ordering::Release);
        let _ = KillTimer(hwnd, TIMER_FLYOUT);
        hide_flyout(state);
    }
}

/// 当前悬停格是否是一个插件项（浮层只对项弹，不对「更多」格弹）。
#[allow(unsafe_code)]
unsafe fn is_item_hover(hwnd: HWND, state: *mut WindowProcState) -> bool {
    let (hover, page) = {
        let bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (bar.hover, bar.page)
    };
    let Some(slot) = hover else {
        return false;
    };
    let Some(layout) = bar_layout(hwnd, state) else {
        return false;
    };
    matches!(layout.page_tiles(page).get(slot), Some(BarTile::Item(_)))
}

/// 就地按当前悬停格显示浮层；悬停已离开项时收起（幂等）。
#[allow(unsafe_code)]
unsafe fn show_flyout(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let (hover, page) = {
        let bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (bar.hover, bar.page)
    };
    let Some(slot) = hover else {
        (*state)
            .flyout_status
            .store(FLYOUT_NOT_ON_ITEM, Ordering::Release);
        hide_flyout(state);
        return;
    };
    let Some(layout) = bar_layout(hwnd, state) else {
        (*state)
            .flyout_status
            .store(FLYOUT_NOT_ON_ITEM, Ordering::Release);
        hide_flyout(state);
        return;
    };
    // 只有插件项有名称/状态可讲；「更多」格与空槽不弹。
    let index = match layout.page_tiles(page).get(slot) {
        Some(BarTile::Item(index)) => *index,
        _ => {
            (*state)
                .flyout_status
                .store(FLYOUT_NOT_ON_ITEM, Ordering::Release);
            hide_flyout(state);
            return;
        }
    };
    let tile = layout.tile_rect(page, slot);
    let item = {
        let bar = (*state)
            .bar
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        bar.items.get(index).cloned()
    };
    let (Some(tile), Some(item)) = (tile, item) else {
        hide_flyout(state);
        return;
    };
    let Some(content) = FlyoutContent::from_item(&item) else {
        (*state)
            .flyout_status
            .store(FLYOUT_NO_CONTENT, Ordering::Release);
        hide_flyout(state);
        return;
    };
    let Ok(screen) = crate::dpi::screen_area() else {
        (*state)
            .flyout_status
            .store(FLYOUT_NO_SCREEN, Ordering::Release);
        return;
    };

    // 格子矩形是客户区坐标，浮层窗口按屏幕坐标摆放，这里换算一次。
    let mut origin = POINT::default();
    let _ = ClientToScreen(hwnd, &mut origin);
    let anchor = Rect::new(origin.x + tile.x, origin.y + tile.y, tile.w, tile.h);
    let dpi = window_dpi(hwnd);
    let skin = *(*state)
        .skin
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut guard = (*state)
        .flyout
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let flyout = guard.get_or_insert_with(FlyoutWindow::new);
    let shown = flyout.show(&content, anchor, screen, &skin, dpi).is_ok();
    // 浮层是纯装饰：显示失败不影响主栏交互，下一次悬停会重试。
    (*state).flyout_status.store(
        if shown {
            FLYOUT_SHOWN
        } else {
            FLYOUT_SHOW_FAILED
        },
        Ordering::Release,
    );
}

/// 收起悬停浮层（窗口未创建或已隐藏时为空操作）。
#[allow(unsafe_code)]
unsafe fn hide_flyout(state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    let mut guard = (*state)
        .flyout
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(flyout) = guard.as_mut() {
        flyout.hide();
    }
}

/// 处理自动隐藏的两个定时器：延迟收起与逐帧滑动。
#[allow(unsafe_code)]
unsafe fn handle_autohide_timer(hwnd: HWND, state: *mut WindowProcState, id: usize) {
    if state.is_null() {
        return;
    }
    match id {
        TIMER_HIDE_DELAY => {
            let _ = KillTimer(hwnd, TIMER_HIDE_DELAY);
            let started = {
                let mut autohide = (*state)
                    .autohide
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                autohide.request_hide()
            };
            if started {
                let _ = SetTimer(hwnd, TIMER_SLIDE, 16, None);
            }
        }
        TIMER_SLIDE => {
            let step = slide_step(window_dpi(hwnd));
            let (terminal, offset) = {
                let mut autohide = (*state)
                    .autohide
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let terminal = autohide.tick(step);
                (terminal, autohide.offset())
            };
            slide_bar(hwnd, state, offset);
            if let Some(phase) = terminal {
                let _ = KillTimer(hwnd, TIMER_SLIDE);
                // 收起到端点时通知编排层收窄保留区；展开到端点无需再通知（前进已通知过）。
                if phase == AutoHidePhase::Hidden {
                    (*state)
                        .events
                        .push(WindowEvent::AutoHideChanged { hidden: true });
                }
                let _ = InvalidateRect(hwnd, None, false);
            }
        }
        _ => {}
    }
}

/// 悬停胶囊的过渡时长：系统关掉「显示动画」时为 0（立即到位）。
#[allow(unsafe_code)]
unsafe fn hover_fade_ms(state: *mut WindowProcState) -> u32 {
    if state.is_null() || !(*state).animations.load(Ordering::Acquire) {
        return 0;
    }
    HOVER_FADE_MS
}

/// 立即归位悬停胶囊：摘掉帧定时器、清掉当前与淡出格、透明度归 0。
///
/// 用于「悬停已失去意义」的时机（换页、条目变化、栏厚 / DPI 变化）：这些场景没有
/// 可延续的起点，停在半透明反而像残影。
#[allow(unsafe_code)]
unsafe fn settle_hover(hwnd: HWND, state: *mut WindowProcState) {
    let _ = KillTimer(hwnd, TIMER_HOVER);
    settle_hover_state(state);
}

/// [`settle_hover`] 的纯状态部分：把胶囊清到无色、帧基准归零（不碰定时器）。
#[allow(unsafe_code)]
unsafe fn settle_hover_state(state: *mut WindowProcState) {
    if state.is_null() {
        return;
    }
    (*state).hover_frame_ms.store(0, Ordering::Release);
    let mut pill = (*state)
        .hover_pill
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    // 时长 0：这一步本身也是瞬时的，随后 settle 把旧格彻底清掉。
    pill.hover(None, 0);
    pill.settle();
}

/// 推进悬停胶囊过渡：按真实帧间隔更新透明度并重绘，走完即停表。
///
/// 只在过渡进行中响：静止的主栏不唤醒消息循环（`SetTimer` 已在帧推进里按需挂/摘）。
#[allow(unsafe_code)]
unsafe fn handle_hover_timer(hwnd: HWND, state: *mut WindowProcState) {
    if state.is_null() {
        let _ = KillTimer(hwnd, TIMER_HOVER);
        return;
    }
    let delta = crate::motion::frame_elapsed_ms(&(*state).hover_frame_ms);
    let running = {
        let mut pill = (*state)
            .hover_pill
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pill.tick(delta)
    };
    let _ = InvalidateRect(hwnd, None, false);
    if !running {
        let _ = KillTimer(hwnd, TIMER_HOVER);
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
                let tokens = if state.is_null() {
                    BarTokens::for_theme(&Theme::DARK)
                } else {
                    *(*state)
                        .tokens
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                };
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                // 先铺底：贴背景快照（壁纸模糊 + 主题压色），与任务栏同源；
                // 快照缺失或尺寸不符时退回皮肤基色，保证任何情况下都有底色。
                let mut painted = false;
                if !state.is_null() {
                    let snapshot = (*state)
                        .snapshot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let Some(shot) = snapshot.as_ref() {
                        painted =
                            shot.blit(hdc, Rect::new(0, 0, rc.right - rc.left, rc.bottom - rc.top));
                    }
                }
                if !painted {
                    fill(hdc, &rc, tokens.surface);
                }
                // 图标列叠在栏体之上绘制（悬停胶囊 / 图标 / 运行指示条）。
                paint_bar_items(hdc, hwnd, state);
                let _ = EndPaint(hwnd, &ps);
            }
            // 绘制结束后内容与几何才是最终态：刷新可访问快照（不发事件，避免刷屏）。
            refresh_a11y(hwnd, state);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if !state.is_null() {
                // 指针进到栏体上：取消待收起、并（隐藏态时）滑出。
                // 收到 WM_MOUSEMOVE 本身就说明指针落在窗口内，隐藏态下窗口只剩一条边条。
                let _ = KillTimer(hwnd, TIMER_HIDE_DELAY);
                request_bar_reveal(hwnd, state);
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
                    // 换格：胶囊交叉过渡（旧格淡出、新格淡入）；过渡进行中才挂帧定时器。
                    let running = {
                        let mut pill = (*state)
                            .hover_pill
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        pill.hover(hovered, hover_fade_ms(state));
                        pill.is_running()
                    };
                    if running {
                        (*state).hover_frame_ms.store(0, Ordering::Release);
                        let _ = SetTimer(hwnd, TIMER_HOVER, FRAME_MS, None);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                    // 换格才重新计时：同一格内的微动不无限推迟浮层出现。
                    schedule_flyout(hwnd, state);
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
                    // 离开栏体：胶囊淡出（不是瞬间消失），同样只在过渡中挂帧定时器。
                    let running = {
                        let mut pill = (*state)
                            .hover_pill
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        pill.hover(None, hover_fade_ms(state));
                        pill.is_running()
                    };
                    if running {
                        (*state).hover_frame_ms.store(0, Ordering::Release);
                        let _ = SetTimer(hwnd, TIMER_HOVER, FRAME_MS, None);
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                // 指针离开栏体：浮层先收起，再按任务栏口径等 400ms 收栏。
                let _ = KillTimer(hwnd, TIMER_FLYOUT);
                hide_flyout(state);
                // 指针离开栏体：按任务栏口径等 400ms 再收起（自动隐藏关闭时是空操作）。
                schedule_bar_hide(hwnd, state);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_FLYOUT {
                // 停留够久：定时器只响一次，响完就地按当前悬停格弹浮层。
                let _ = KillTimer(hwnd, TIMER_FLYOUT);
                show_flyout(hwnd, state);
            } else if wparam.0 == TIMER_HOVER {
                handle_hover_timer(hwnd, state);
            } else {
                handle_autohide_timer(hwnd, state, wparam.0);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if !state.is_null() {
                // 点击后无论激活还是翻页，浮层都先收起（悬停语义已结束）。
                let _ = KillTimer(hwnd, TIMER_FLYOUT);
                hide_flyout(state);
                let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                if let Some((slot, tile)) = bar_tile_at(hwnd, state, y) {
                    // 鼠标点击：焦点落在该格，但不画焦点环（与任务栏一致，框只在键盘操作时出现）。
                    let _ = SetFocus(hwnd);
                    (*state).focus_visible.store(false, Ordering::Release);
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
                // 键盘一动就把焦点环显出来：任务栏也只在键盘操作时画那圈。
                (*state).focus_visible.store(true, Ordering::Release);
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
                // 与任务栏右键一致：弹菜单（同一份 `menu_items` 契约），选中后才派发命令。
                // SAFETY: state 来自 create_with_events 的 Box::into_raw，在 WM_NCDESTROY 前有效；
                // 菜单状态先拷出再弹，避免模态循环里持锁。
                let menu = (*state)
                    .menu
                    .lock()
                    .map(|guard| guard.clone())
                    .unwrap_or_default();
                let items = deskmat_core::tray::menu_items(&menu);
                if let Ok(Some(command)) = crate::menu::show_command_menu(hwnd, &items) {
                    (*state).events.push(WindowEvent::MenuCommand(command));
                }
                // 取消点击 / 弹不出菜单都只是「这次没选」，不产生事件。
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
    use deskmat_core::types::ThemeMode;

    #[test]
    fn light_bar_matches_win11_taskbar_palette() {
        let light = BarTokens::for_theme(&Theme::new(ThemeMode::Light, 0x0078D4));
        // 栏体基色对齐任务栏的 #F3F3F3；悬停/按下按 alpha 叠成实色，比基色略深。
        assert_eq!(light.surface, rgb(0xF3_F3F3));
        assert_eq!(light.foreground, rgb(0x1A_1A1A));
        assert_ne!(light.hover, light.surface, "悬停必须是可见的一层");
        assert_ne!(light.pressed, light.hover, "按下比悬停更明显");
        // 焦点环 / 前台指示条取系统强调色（本用例强调色为 #0078D4）。
        assert_eq!(light.focus, rgb(0x00_78_D4));
        assert_eq!(light.indicator_active, rgb(0x00_78_D4));

        let dark = BarTokens::for_theme(&Theme::DARK);
        assert_eq!(dark.surface, rgb(0x20_2020));
        assert_eq!(dark.foreground, rgb(0xFF_FFFF));
        assert_eq!(dark.focus, rgb(0x60_CDFF));
    }

    #[test]
    fn high_contrast_bar_uses_solid_black_and_white_tokens() {
        let contrast = Theme::with_contrast(ThemeMode::Light, 0x0078D4, true);
        let tokens = BarTokens::for_theme(&contrast);
        assert_eq!(tokens.surface, rgb(0x00_0000));
        assert_eq!(tokens.foreground, rgb(0xFF_FFFF));
        // 高对比度下悬停 alpha 不透明，直接取悬停基色。
        assert_eq!(tokens.hover, rgb(0x2A_2A2A));
        assert_eq!(tokens.indicator, rgb(0xFF_FFFF));
    }

    #[test]
    fn indicator_color_follows_active_state() {
        let tokens = BarTokens::for_theme(&Theme::new(ThemeMode::Light, 0x0078D4));
        assert_eq!(tokens.indicator_for(false), tokens.indicator);
        assert_eq!(tokens.indicator_for(true), tokens.indicator_active);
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

        // 切到深色后，窗口过程的绘制令牌应换成深色一套。
        window.apply_theme(&Theme::DARK)?;
        unsafe {
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null());
            let tokens = *(*state)
                .tokens
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(tokens.surface, rgb(0x20_2020));
            assert_eq!(tokens.foreground, rgb(0xFF_FFFF));
        }

        // 切到高对比度后，应记录 HC 标记并换成纯黑底 / 纯白前景。
        window.apply_theme(&Theme::with_contrast(ThemeMode::Dark, 0x0078D4, true))?;
        unsafe {
            let state = GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState;
            assert!(!state.is_null());
            assert!((*state).high_contrast.load(Ordering::Acquire));
            let tokens = *(*state)
                .tokens
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            assert_eq!(tokens.surface, rgb(0x00_0000));
            assert_eq!(tokens.foreground, rgb(0xFF_FFFF));
        }
        Ok(())
    }

    /// 右键菜单状态可注入并原样保存；**不**在这里触发 `WM_RBUTTONUP`。
    ///
    /// 主栏右键改为「弹菜单」后，`WM_RBUTTONUP` 会进入 `TrackPopupMenu` 的模态循环并阻塞
    /// 到用户操作，单测里触发必然挂死。因此这条只锁「状态注入」这一半契约：编排层推下来的
    /// 菜单（含控制台勾选态）必须原样落到窗口状态，右键时现算菜单项才不会漏项。
    /// 「右键真的弹出五项菜单」由真机脚本 `run-panel-check.ps1`（`--open-panel`）与人工目视覆盖。
    #[test]
    #[allow(unsafe_code)]
    fn command_menu_state_is_injectable() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, _events) =
            Win32Window::create_with_events("窗口菜单测试", Rect::new(0, 0, 48, 100), &theme)?;

        let menu = deskmat_core::tray::TrayMenu {
            labels: deskmat_core::tray::TrayLabels {
                open_settings: "打开设置".to_owned(),
                toggle_console_show: "打开命令行".to_owned(),
                toggle_console_hide: "隐藏命令行".to_owned(),
                export_snapshot: "导出诊断快照".to_owned(),
                about: "关于 DeskMat".to_owned(),
                quit: "退出".to_owned(),
                ..Default::default()
            },
            console_visible: true,
        };
        window.set_command_menu(&menu)?;

        // SAFETY: state 非空且由本窗口持有；只读拷贝菜单状态。
        let state = window.proc_state()?;
        let stored = unsafe {
            (*state)
                .menu
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        };
        assert_eq!(stored, menu);

        // 菜单项按同一份契约现算：五项、第二项带勾选态、两处分隔线。
        let items = deskmat_core::tray::menu_items(&stored);
        assert_eq!(items.len(), 5);
        assert!(items[1].checked);
        assert!(items[2].separator_before && items[4].separator_before);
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
            // 「未命中」坐标：新布局格子紧贴（pitch = 整格），取栏内首项上方的留白。
            let blank_y = layout.item_rect(0).map(|first| first.y / 2).unwrap_or(0);
            (rect.y + rect.h / 2, blank_y)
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

    /// 把图标列画进一张内存位图并返回 BGRA 像素（自上而下）。
    ///
    /// 用来断言「画出来的像素」而不是「算出来的矩形」：悬停胶囊、运行指示条这类观感
    /// 只有落到像素上才说明与任务栏一致。顺手落一张 BMP 供人工比对（`DESKMAT_BAR_PREVIEW`
    /// 环境变量给出路径时才写，正常测试不产生文件）。
    #[allow(unsafe_code)]
    unsafe fn render_bar_pixels(
        hwnd: HWND,
        state: *mut WindowProcState,
        width: i32,
        height: i32,
    ) -> Vec<u8> {
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, GetDC, ReleaseDC, SelectObject,
            BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };

        // SAFETY: 屏幕 DC 由系统给出，内存 DC 与 DIB 均在本函数内创建并释放。
        let screen = GetDC(hwnd);
        let dc = CreateCompatibleDC(screen);
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut raw, None, 0) else {
            let _ = DeleteDC(dc);
            ReleaseDC(hwnd, screen);
            return Vec::new();
        };
        SelectObject(dc, HGDIOBJ(bitmap.0));

        // 先铺栏体基色（真实绘制时这一层是背景快照），再画图标列。
        let tokens = *(*state)
            .tokens
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let client = RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        };
        fill(dc, &client, tokens.surface);
        paint_bar_items(dc, hwnd, state);

        let len = (width as usize) * (height as usize) * 4;
        let pixels = std::slice::from_raw_parts(raw as *const u8, len).to_vec();

        if let Ok(base) = std::env::var("DESKMAT_BAR_PREVIEW") {
            // 悬停 + 运行态就是当前这一张；再补一张「无悬停」的静止态，方便并排比对。
            let base = std::path::Path::new(&base);
            write_bmp(base, width, height, &pixels);
            let mut bar = (*state)
                .bar
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            bar.hover = None;
            drop(bar);
            fill(dc, &client, tokens.surface);
            paint_bar_items(dc, hwnd, state);
            let idle = std::slice::from_raw_parts(raw as *const u8, len).to_vec();
            if let Some(parent) = base.parent() {
                let _ = std::fs::create_dir_all(parent);
                write_bmp(&parent.join("bar-idle.bmp"), width, height, &idle);
            }
        }
        let _ = DeleteDC(dc);
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
        ReleaseDC(hwnd, screen);
        pixels
    }

    /// 写一张 32 位 BMP（自上而下），仅供人工查看渲染结果。
    fn write_bmp(path: &std::path::Path, width: i32, height: i32, bgra: &[u8]) {
        let stride = width as usize * 4;
        let mut out = Vec::with_capacity(54 + stride * height as usize);
        let file_size = (54 + stride * height as usize) as u32;
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&file_size.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&(-height).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&(stride * height as usize).to_le_bytes());
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(bgra);
        let _ = std::fs::write(path, out);
    }

    /// 取像素（BGRA → `(b, g, r)`）。
    fn pixel_at(pixels: &[u8], width: i32, x: i32, y: i32) -> (u8, u8, u8) {
        let offset = ((y * width + x) * 4) as usize;
        (pixels[offset], pixels[offset + 1], pixels[offset + 2])
    }

    #[test]
    #[allow(unsafe_code)]
    fn painted_bar_draws_hover_pill_and_accent_indicator_like_taskbar() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // 与真机同口径：150% DPI（144）、栏厚 72 物理像素。
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, _events) =
            Win32Window::create_with_events("像素校验", Rect::new(-400, -400, 72, 300), &theme)?;
        let items = vec![
            // 前台项：指示条应取强调色。
            BarItem::new("front", "前台项", None).with_active(true),
            // 运行但不在前台：指示条应取中性灰。
            BarItem::new("back", "后台项", None).with_running(true),
            BarItem::new("idle", "空闲项", None),
        ];
        window.set_bar_items(&items)?;

        // 布局取窗口自己算出来的那份，避免测试进程 DPI 与断言里写死的 144 不一致。
        // SAFETY: 窗口刚创建，USERDATA 指向存活的状态。
        let state =
            unsafe { GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState };
        assert!(!state.is_null());
        let layout = unsafe { bar_layout(window.hwnd(), state) }
            .ok_or_else(|| Error::InvalidState("取不到栏布局".into()))?;
        let metrics = layout.metrics();
        // 格距与图标同比例：24→44、36→66（与任务栏按钮 pitch 一致）。\n        assert_eq!(metrics.slot * 6, metrics.icon * 11, "格距按图标等比");
        assert!(metrics.width >= metrics.icon, "栏厚足以容纳图标");

        // 悬停第一格：胶囊底色应出现在内缩矩形的左内边。
        let slot0 = layout
            .tile_rect(0, 0)
            .ok_or_else(|| Error::InvalidState("布局缺格".into()))?;
        let hover = layout.hover_rect(slot0);
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_MOUSEMOVE,
                WPARAM(0),
                LPARAM(((slot0.y + slot0.h / 2) as isize) << 16),
            );
            // 悬停刚落下时胶囊是**全透明**（淡入首帧），这里直接把过渡推到终点，
            // 断言的是「完全显示后」的皮肤色；淡入过程本身由下一条测试单独验。
            (*state)
                .hover_pill
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .settle();
        }

        let pixels = unsafe { render_bar_pixels(window.hwnd(), state, 72, 300) };

        let tokens = BarTokens::for_theme(&theme);
        // 悬停胶囊：内缩矩形的左边缘（避开圆角），颜色是「叠在栏体上之后的实色」。
        let (b, g, r) = pixel_at(&pixels, 72, hover.x + 1, hover.y + hover.h / 2);
        // COLORREF 是 0x00BBGGRR，拆成 (r, g, b) 与像素比对。
        let expected = tokens.hover.0;
        assert_eq!(
            (r, g, b),
            (
                (expected & 0xFF) as u8,
                ((expected >> 8) & 0xFF) as u8,
                ((expected >> 16) & 0xFF) as u8
            ),
            "悬停胶囊未按皮肤色绘制"
        );

        // 前台项指示条：强调色，位置贴图标内侧、竖向细长胶囊。
        let indicator0 = layout.indicator_rect(slot0);
        let (b, g, r) = pixel_at(
            &pixels,
            72,
            indicator0.x + indicator0.w / 2,
            indicator0.y + indicator0.h / 2,
        );
        let accent = tokens.indicator_active.0;
        assert_eq!(
            (r, g, b),
            (
                (accent & 0xFF) as u8,
                ((accent >> 8) & 0xFF) as u8,
                ((accent >> 16) & 0xFF) as u8
            ),
            "前台项指示条应取强调色"
        );

        // 后台项指示条：中性灰。
        let slot1 = layout
            .tile_rect(0, 1)
            .ok_or_else(|| Error::InvalidState("布局缺格".into()))?;
        let indicator1 = layout.indicator_rect(slot1);
        let (b, g, r) = pixel_at(
            &pixels,
            72,
            indicator1.x + indicator1.w / 2,
            indicator1.y + indicator1.h / 2,
        );
        let neutral = tokens.indicator.0;
        assert_eq!(
            (r, g, b),
            (
                (neutral & 0xFF) as u8,
                ((neutral >> 8) & 0xFF) as u8,
                ((neutral >> 16) & 0xFF) as u8
            ),
            "未聚焦的运行项用中性灰"
        );

        // 空闲项没有指示条：同一位置应是栏体基色。
        let slot2 = layout
            .tile_rect(0, 2)
            .ok_or_else(|| Error::InvalidState("布局缺格".into()))?;
        let indicator2 = layout.indicator_rect(slot2);
        let (b, g, r) = pixel_at(
            &pixels,
            72,
            indicator2.x + indicator2.w / 2,
            indicator2.y + indicator2.h / 2,
        );
        assert_eq!((r, g, b), (0xF3, 0xF3, 0xF3), "未运行项不应有指示条");
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn painted_bar_fades_hover_pill_in_from_bare_surface() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, _events) =
            Win32Window::create_with_events("淡入校验", Rect::new(-400, -400, 72, 300), &theme)?;
        window.set_bar_items(&[BarItem::new("solo", "唯一项", None)])?;
        // SAFETY: 窗口刚创建，USERDATA 指向存活的状态。
        let state =
            unsafe { GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState };
        assert!(!state.is_null());
        let layout = unsafe { bar_layout(window.hwnd(), state) }
            .ok_or_else(|| Error::InvalidState("取不到栏布局".into()))?;
        let slot = layout
            .tile_rect(0, 0)
            .ok_or_else(|| Error::InvalidState("布局缺格".into()))?;
        let hover = layout.hover_rect(slot);
        let tokens = BarTokens::for_theme(&theme);
        let probe = |pixels: &[u8]| pixel_at(pixels, 72, hover.x + 1, hover.y + hover.h / 2);

        // 基线：没有悬停时胶囊位置就是栏体本身。
        let baseline = unsafe { render_bar_pixels(window.hwnd(), state, 72, 300) };
        let bare = probe(&baseline);

        // 悬停落下：过渡启动在 0，第一帧还没着色。
        unsafe {
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                window.hwnd(),
                WM_MOUSEMOVE,
                WPARAM(0),
                LPARAM(((slot.y + slot.h / 2) as isize) << 16),
            );
        }
        let first = unsafe { render_bar_pixels(window.hwnd(), state, 72, 300) };
        let animated = unsafe { (*state).animations.load(Ordering::Acquire) };
        if !animated {
            // 系统关掉「显示动画」（CI 的无交互会话就是这种）：过渡时长取 0，
            // 悬停落下即满色——这正是无障碍口径要的行为，别的地方不该再补动画。
            assert_eq!(
                probe(&first),
                colorref_bgr(tokens.hover),
                "关闭系统动画时悬停应立即到胶囊实色"
            );
            return Ok(());
        }
        assert_eq!(
            probe(&first),
            bare,
            "淡入首帧必须还是栏体本色（不能一步到位）"
        );

        // 推进半程：既已着色，又还没到胶囊实色。
        unsafe {
            (*state)
                .hover_pill
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .tick(HOVER_FADE_MS / 2);
        }
        let middle = unsafe { render_bar_pixels(window.hwnd(), state, 72, 300) };
        let mid = probe(&middle);
        assert_ne!(mid, bare, "过渡中段必须已经着色");
        assert_ne!(mid, colorref_bgr(tokens.hover), "过渡中段还不该到满色");

        // 走完：与「直接画满」的皮肤色完全一致。
        unsafe {
            (*state)
                .hover_pill
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .settle();
        }
        let done = unsafe { render_bar_pixels(window.hwnd(), state, 72, 300) };
        assert_eq!(
            probe(&done),
            colorref_bgr(tokens.hover),
            "过渡结束应到胶囊实色"
        );
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn painted_bar_greys_out_disabled_item_and_skips_hover() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, _events) =
            Win32Window::create_with_events("禁用态校验", Rect::new(-400, -400, 72, 300), &theme)?;
        // 两项都不提供图标：占位块的两层色块最能体现「灰化」前后的差别。
        let items = vec![
            BarItem::new("live", "可用项", None),
            BarItem::new("dead", "禁用项", None).with_enabled(false),
        ];
        window.set_bar_items(&items)?;

        // SAFETY: 窗口刚创建，USERDATA 指向存活的状态。
        let state =
            unsafe { GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState };
        assert!(!state.is_null());
        let layout = unsafe { bar_layout(window.hwnd(), state) }
            .ok_or_else(|| Error::InvalidState("取不到栏布局".into()))?;
        let live_slot = layout
            .tile_rect(0, 0)
            .ok_or_else(|| Error::InvalidState("缺第 0 格".into()))?;
        let dead_slot = layout
            .tile_rect(0, 1)
            .ok_or_else(|| Error::InvalidState("缺第 1 格".into()))?;

        // 把悬停落在**禁用**格上：禁用项不该给它画胶囊。
        unsafe {
            let mut bar = (*state)
                .bar
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            bar.hover = Some(1);
            drop(bar);
            // 胶囊透明度也要给到满：否则「没画」可能只是因为过渡还没开始。
            (*state)
                .hover_pill
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .hover(Some(1), 0);
        }

        let pixels = unsafe { render_bar_pixels(window.hwnd(), state, 72, 300) };
        let tokens = BarTokens::for_theme(&theme);
        let surface = (
            ((tokens.surface_rgb >> 16) & 0xFF) as u8,
            ((tokens.surface_rgb >> 8) & 0xFF) as u8,
            (tokens.surface_rgb & 0xFF) as u8,
        );

        // 占位块中心落在内侧白块上：可用项仍是纯白，禁用项必须被灰化。
        let live_icon = layout.icon_rect(live_slot);
        let dead_icon = layout.icon_rect(dead_slot);
        let live = pixel_at(
            &pixels,
            72,
            live_icon.x + live_icon.w / 2,
            live_icon.y + live_icon.h / 2,
        );
        let dead = pixel_at(
            &pixels,
            72,
            dead_icon.x + dead_icon.w / 2,
            dead_icon.y + dead_icon.h / 2,
        );
        assert_eq!(live, (0xFF, 0xFF, 0xFF), "可用项的占位内块应仍是纯白");
        assert_ne!(dead, (0xFF, 0xFF, 0xFF), "禁用项的内块必须被灰化");

        // 与栏体基色的亮度差：禁用项要明显靠向底色，而不是只暗一点。
        let to_rgb =
            |p: (u8, u8, u8)| (u32::from(p.0) << 16) | (u32::from(p.1) << 8) | u32::from(p.2);
        let surface_lum = i64::from(deskmat_core::skin::luminance(tokens.surface_rgb));
        let live_gap = (i64::from(deskmat_core::skin::luminance(to_rgb(live))) - surface_lum).abs();
        let dead_gap = (i64::from(deskmat_core::skin::luminance(to_rgb(dead))) - surface_lum).abs();
        assert!(
            dead_gap * 2 < live_gap,
            "禁用项与底色的亮度差应不到可用项的一半（{dead_gap} vs {live_gap}）"
        );

        // 悬停胶囊不画：禁用格的内缩左边缘应是栏体基色本身。
        let hover = layout.hover_rect(dead_slot);
        let hovered = pixel_at(&pixels, 72, hover.x + 1, hover.y + hover.h / 2);
        assert_eq!(hovered, surface, "禁用项的悬停位置不应出现胶囊底色");
        Ok(())
    }

    /// `COLORREF`（`0x00BBGGRR`）转成 [`pixel_at`] 的字节序 `(b, g, r)`。
    ///
    /// DIB 是 BGRA 排列，`pixel_at` 原样取前三个字节，所以这里也按 B 在前给出，
    /// 免得调用处各写一遍翻转。
    fn colorref_bgr(color: COLORREF) -> (u8, u8, u8) {
        (
            ((color.0 >> 16) & 0xFF) as u8,
            ((color.0 >> 8) & 0xFF) as u8,
            (color.0 & 0xFF) as u8,
        )
    }

    #[test]
    #[allow(unsafe_code)]
    fn painted_bar_draws_badge_and_progress() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let theme = Theme::new(ThemeMode::Light, 0x0078D4);
        let (window, _events) = Win32Window::create_with_events(
            "徽标进度校验",
            Rect::new(-400, -400, 72, 300),
            &theme,
        )?;
        // 项 0 带徽标 5 与 50% 进度；项 1 只带不确定态进度（用来区分「填一半」与「居中短条」）。
        let items = vec![
            BarItem::new("mail", "邮件", None)
                .with_badge(Some(5))
                .with_progress(Some(Progress::permille(500))),
            BarItem::new("sync", "同步", None).with_progress(Some(Progress::Indeterminate)),
        ];
        window.set_bar_items(&items)?;

        // SAFETY: 窗口刚创建，USERDATA 指向存活的状态。
        let state =
            unsafe { GetWindowLongPtrW(window.hwnd(), GWLP_USERDATA) as *mut WindowProcState };
        assert!(!state.is_null());
        let layout = unsafe { bar_layout(window.hwnd(), state) }
            .ok_or_else(|| Error::InvalidState("取不到栏布局".into()))?;
        let first = layout
            .tile_rect(0, 0)
            .ok_or_else(|| Error::InvalidState("缺第 0 格".into()))?;
        let second = layout
            .tile_rect(0, 1)
            .ok_or_else(|| Error::InvalidState("缺第 1 格".into()))?;
        let metrics = BadgeMetrics::for_dpi(unsafe { window_dpi(window.hwnd()) });
        let pixels = unsafe { render_bar_pixels(window.hwnd(), state, 72, 300) };
        let tokens = BarTokens::for_theme(&theme);
        let accent = colorref_bgr(tokens.focus);
        let track = colorref_bgr(tokens.hover);
        let surface = (
            (tokens.surface_rgb & 0xFF) as u8,
            ((tokens.surface_rgb >> 8) & 0xFF) as u8,
            ((tokens.surface_rgb >> 16) & 0xFF) as u8,
        );

        // 徽标：压在图标右上角，底部 1/4 处应是纯强调色填充（文字居中，画不到那里）。
        let badge = metrics.badge_rect(layout.icon_rect(first), 20);
        let badge_px = pixel_at(
            &pixels,
            72,
            badge.x + badge.w / 2,
            badge.y + badge.h - (badge.h / 4).max(1),
        );
        assert_eq!(badge_px, accent, "徽标底色应为强调色（实测 {badge_px:?}）");
        assert!(
            badge.y < layout.icon_rect(first).y,
            "徽标应向上顶出图标外沿"
        );

        // 确定态进度：左半是强调色，右半仍是轨道色。
        let bar = metrics.progress_rect(first);
        let left = pixel_at(&pixels, 72, bar.x + bar.w / 4, bar.y + bar.h / 2);
        let right = pixel_at(&pixels, 72, bar.x + bar.w * 3 / 4, bar.y + bar.h / 2);
        assert_eq!(left, accent, "进度条已填充部分应为强调色");
        assert_eq!(right, track, "进度条未填充部分应仍是轨道色");

        // 不确定态：两端是轨道色，中间那段短条是强调色。
        let spin = metrics.progress_rect(second);
        let spin_left = pixel_at(&pixels, 72, spin.x + 1, spin.y + spin.h / 2);
        let spin_mid = pixel_at(&pixels, 72, spin.x + spin.w / 2, spin.y + spin.h / 2);
        assert_eq!(spin_left, track, "不确定态两端不应有填充");
        assert_eq!(spin_mid, accent, "不确定态应在中间画一段强调色短条");

        // 无徽标的项不该在对应位置画出强调色块。
        let clean = pixel_at(&pixels, 72, second.x + second.w / 2, second.y + 4);
        assert_eq!(clean, surface, "无徽标项的格子上沿应仍是栏体底色");
        Ok(())
    }
}
