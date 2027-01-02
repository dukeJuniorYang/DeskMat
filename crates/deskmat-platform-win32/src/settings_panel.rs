//! 最小原生设置面板（R2 UI）：按 schema 字段渲染系统控件，并把保存结果交给持有者。
//!
//! 面板本身不直接触碰 `ConfigStore`：点击“保存”或按 Enter 时从控件采集 `(key, value)` 列表
//! 放入共享待提交槽，再向主栏窗口投递 `WM_NULL` 唤醒 UI 消息循环；由 shell 取出后经
//! `ValidatingConfigStore` 写入并复用现有后台订阅泵 / 插件钩子派发链路。
//!
//! 交互与外观：支持 Tab / Shift+Tab 在字段和保存按钮间循环移动焦点、Esc 关闭面板、Enter
//! 提交保存；主题色与间距取自 `PanelTokens`（由 `deskmat_core::theme::Theme` 与窗口 DPI
//! 派生），窗口收到 `WM_DPICHANGED` 时重建字体并按新 DPI 重排控件。
//!
//! 窗口身份：面板是**独立顶层普通窗口**——无 owner、`WS_EX_APPWINDOW`（进任务栏与 Alt+Tab）、
//! 居中于工作区、不置顶。因此它不跟随主栏滑动、不占据保留区、也不改变其他软件窗口的位置
//! 或遮挡关系；主栏句柄只用来取 DPI 和投递唤醒消息。

use deskmat_core::animation::{alpha_u8, Fade, FRAME_MS, PANEL_POPUP_MS};
use deskmat_core::error::{Error, Result};
use deskmat_core::number_field::NumberSpec;
use deskmat_core::theme::Theme;
use deskmat_core::types::ThemeMode;
use std::ffi::c_void;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject, EndPaint,
    FillRect, InvalidateRect, SetBkColor, SetTextColor, SetWindowRgn, CLEARTYPE_QUALITY,
    DEFAULT_CHARSET, FF_DONTCARE, FW_NORMAL, HBRUSH, HDC, HFONT, HRGN, PAINTSTRUCT,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{
    CLSID_AccPropServices, IAccPropServices, PROPID_ACC_DESCRIPTION, PROPID_ACC_KEYBOARDSHORTCUT,
    PROPID_ACC_NAME,
};
use windows::Win32::UI::Controls::{
    HOVER_DEFAULT, TOOLTIPS_CLASS, TTF_IDISHWND, TTF_SUBCLASS, TTM_ADDTOOLW, TTM_SETMAXTIPWIDTH,
    TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW, WM_MOUSEHOVER, WM_MOUSELEAVE,
};
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, SetFocus, TrackMouseEvent, TME_HOVER, TME_LEAVE, TRACKMOUSEEVENT,
    VIRTUAL_KEY, VK_ESCAPE, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallWindowProcW, CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetParent,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW, IsChild, IsZoomed,
    KillTimer, LoadCursorW, MoveWindow, PostMessageW, RegisterClassExW, SendMessageW,
    SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowTextW,
    ShowWindow, BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_PUSHBUTTON, CBS_DROPDOWNLIST,
    CB_ADDSTRING, CB_GETCURSEL, CB_GETDROPPEDSTATE, CB_RESETCONTENT, CB_SETCURSEL, ES_AUTOHSCROLL,
    GWLP_USERDATA, GWLP_WNDPROC, HMENU, IDC_ARROW, LWA_ALPHA, MSG, OBJID_CLIENT, SW_HIDE, SW_SHOW,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT,
    WM_CTLCOLORLISTBOX, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_ERASEBKGND, WM_HSCROLL, WM_KEYDOWN,
    WM_MOUSEMOVE, WM_NCDESTROY, WM_NULL, WM_PAINT, WM_SETFONT, WM_SIZE, WM_TIMER, WNDCLASSEXW,
    WNDPROC, WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_POPUP, WS_SYSMENU, WS_TABSTOP,
    WS_VISIBLE, WS_VSCROLL,
};

/// 设置面板窗口类名。
const PANEL_CLASS_NAME: PCWSTR = w!("DeskMatSettingsWindow");
/// 保存按钮控件 ID。
const ID_SAVE: u32 = 1001;
/// 命令行按钮控件 ID。
const ID_CONSOLE: u32 = 1002;
/// 权限撤销按钮控件 ID 起始基址（每行一个，依次递增）。
const ID_REVOKE_BASE: u32 = 2001;

// 设计令牌（96 DPI 基准值，实际布局经 `PanelTokens::scale` 按 DPI 缩放）。
//
// 间距令牌：元素之间的横向/纵向留白。
const SPACE_XS: i32 = 4;
const BUTTON_GAP: i32 = 8;

// 位置令牌：控件在面板内的坐标基准（窗口自身的落点由 `deskmat_core::panel::centered` 决定）。
const LABEL_X: i32 = 16;
const CONTROL_X: i32 = 150;
const STATUS_OFFSET_Y: i32 = 34;

// 尺寸令牌：面板与各控件的宽高。
const OUTER_WIDTH: i32 = 440;
const OUTER_HEIGHT_BASE: i32 = 124;
const ROW_HEIGHT: i32 = 38;
const LABEL_WIDTH: i32 = 125;
const LABEL_HEIGHT: i32 = 20;
const CONTROL_WIDTH: i32 = 260;
const COMBO_HEIGHT: i32 = 180;
const BOOL_HEIGHT: i32 = 22;
const EDIT_HEIGHT: i32 = 24;
const BUTTON_WIDTH: i32 = 90;
const BUTTON_HEIGHT: i32 = 26;
const STATUS_WIDTH: i32 = 400;
const STATUS_HEIGHT: i32 = 22;
// 数值字段令牌：滑轨占控件区左侧大部分，数字框靠右（滑轨 + 数字框同一行）。
const NUMBER_SLIDER_WIDTH: i32 = 142;
const NUMBER_SLIDER_HEIGHT: i32 = 24;
const NUMBER_EDIT_GAP: i32 = 8;
const NUMBER_EDIT_WIDTH: i32 = 110;
const NUMBER_EDIT_HEIGHT: i32 = 22;
// 权限段令牌：段标题与字段区间距、每行高度、撤销按钮宽度。
const PERMISSION_TITLE_GAP: i32 = 12;
const PERMISSION_ROW_HEIGHT: i32 = 30;
const REVOKE_BUTTON_WIDTH: i32 = 70;
const PERMISSION_TEXT_WIDTH: i32 = 300;

// 字号令牌（GDI 字体高度，96 DPI 基准）。
const FONT_HEIGHT: i32 = 15;

// Tooltip 文本最大宽度（96 DPI 基准，随 DPI 缩放）。
const TOOLTIP_MAX_WIDTH: i32 = 320;

// 浮窗圆角半径（96 DPI 基准，随 DPI 缩放）；最大化/全屏时复位为直角。
const CORNER_RADIUS: i32 = 8;

// 过渡动效的时长令牌已迁到 `deskmat_core::animation`（`HOVER_FADE_MS` / `PANEL_POPUP_MS`），
// 平台层不再各留一份：悬停胶囊与面板弹出用同一套曲线与时长的口径。

/// 设置面板弹出淡入的帧定时器（16ms ≈ 60fps）。
///
/// 只在淡入进行中挂表，到终点即停；面板静止时没有任何定时器唤醒。
const TIMER_PANEL_POPUP: usize = 1;

/// 滑轨控件的窗口类名（原生 `msctls_trackbar32`，无需额外的公共控件初始化）。
const TRACKBAR_CLASS: PCWSTR = w!("msctls_trackbar32");
/// 滑轨样式：水平、不画刻度（刻度在高 DPI 下噪点明显，价值不如数字框）。
const TRACKBAR_STYLE: u32 = 0x0000_0010; // TBS_NOTICKS（水平是默认方向）
/// `TBM_SETRANGE`：设置滑轨区间（wparam 非零时传 `(min, max)` 打包）。
const TBM_SETRANGE: u32 = 0x0406;
/// `TBM_SETPOS`：移到指定位置（wparam 非零时重绘）。
const TBM_SETPOS: u32 = 0x0405;
/// `TBM_GETPOS`：读当前位置。
const TBM_GETPOS: u32 = 0x0400;
/// 编辑框「失去焦点」通知码（`WM_COMMAND` 的高位字）。
const EN_KILLFOCUS_NOTIFY: u16 = 0x0200;
/// 编辑框右对齐样式（`ES_RIGHT`）：数字框里的数值靠右，与 Windows 设置页一致。
const ES_RIGHT_STYLE: u32 = 0x0002;

/// 设置字段的控件类型。
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsFieldKind {
    /// 枚举字段：下拉框，取值限定在给定选项中。
    Enum(Vec<String>),
    /// 布尔字段：复选框。
    Bool,
    /// 文本 / 数值字段：单行编辑框。
    Text,
    /// 数值字段：滑轨 + 数字框（取值口径在 `deskmat_core::number_field`）。
    Number(NumberSpec),
}

/// 一条设置字段的视图描述（由 shell 按 `ConfigSchema` 生成）。
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsField {
    /// 配置键，用于把控件值映射回 `ConfigStore::set`。
    pub key: String,
    /// 界面显示标签（来自 schema 描述）。
    pub label: String,
    /// 字段控件类型。
    pub kind: SettingsFieldKind,
    /// 枚举项显示文案（与 [`SettingsFieldKind::Enum`] 的取值一一对应；缺失时回退显示取值）。
    pub option_labels: Vec<String>,
}

/// 面板“已授予权限”段的一条视图记录（由 shell 从注册表授权状态汇总）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PermissionGrant {
    /// 插件 id（撤销时回传给编排层，不直接展示）。
    pub plugin_id: String,
    /// 插件显示名（与能力名一并展示在权限行）。
    pub plugin_name: String,
    /// 已授予的能力名。
    pub capability: String,
}

/// 设置面板面向用户的文案集合（由 shell 的国际化资源注入，平台层不硬编码语言）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPanelStrings {
    /// 面板窗口标题与读屏名称。
    pub title: String,
    /// 保存按钮文字与读屏名称。
    pub save_button: String,
    /// 提交后、写入完成前的状态文案。
    pub saving_status: String,
    /// 布尔复选框旁的启用文字。
    pub bool_checked_text: String,
    /// 字段控件 Tooltip / 读屏说明中的快捷键提示后缀。
    pub field_tooltip_suffix: String,
    /// 保存按钮 Tooltip / 读屏说明。
    pub save_tooltip: String,
    /// 面板自身的读屏说明（概括 Tab / Enter / Esc 操作）。
    pub panel_description: String,
    /// “已授予权限”段标题。
    pub permissions_title: String,
    /// 单项权限行的撤销按钮文字与读屏名称。
    pub revoke_button: String,
    /// 暂无已授予权限时的空提示文案。
    pub permissions_empty: String,
    /// 「打开命令行」按钮文字（控制台未显示 / 未启动时）。
    pub console_show_button: String,
    /// 「隐藏命令行」按钮文字（控制台窗口正在显示时）。
    pub console_hide_button: String,
    /// 命令行按钮的 Tooltip / 读屏说明（不含当前命令行预览）。
    pub console_tooltip: String,
    /// 数值字段的范围提示模板（占位符 `{min}` / `{max}` / `{step}`）。
    pub number_tooltip: String,
    /// 数值字段输入非法时的状态栏模板（占位符 `{min}` / `{max}` / `{error}`）。
    pub number_invalid: String,
}

/// 设置面板底部状态提示的语义类别，用于区分文字颜色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelStatusKind {
    /// 普通 / 清空状态，使用强调色。
    #[default]
    Neutral,
    /// 保存成功，使用成功色。
    Success,
    /// 校验或写入失败，使用错误色。
    Error,
}

#[derive(Clone)]
struct PanelField {
    key: String,
    kind: SettingsFieldKind,
    label_text: String,
    label: HWND,
    /// 主控件：下拉框 / 复选框 / 编辑框 / 数字框。
    control: HWND,
    /// 数值字段的滑轨句柄；非数值字段为空句柄。
    slider: HWND,
}

/// 权限段一行：展示文本句柄 + 撤销按钮句柄，携带回传给编排层的插件 / 能力标识。
struct PermissionRow {
    plugin_id: String,
    capability: String,
    text: HWND,
    button: HWND,
}

type PendingSubmission = Arc<Mutex<Option<Vec<(String, String)>>>>;
type RevocationSlot = Arc<Mutex<Option<(String, String)>>>;
/// 待处理的「打开 / 隐藏命令行」请求（一次性取走）。
type ConsoleSlot = Arc<Mutex<bool>>;

/// 丢弃面板上所有「一次性」状态：未提交的编辑、待处理的撤销、待处理的命令行开关。
///
/// 关闭面板（`WM_CLOSE` 或 Esc）时调用，保证窗口复用不会把上次的半成品带进下一次打开。
fn discard_transient(state: &PanelState) {
    if let Ok(mut slot) = state.pending.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = state.revocation.lock() {
        *slot = None;
    }
    if let Ok(mut slot) = state.console.lock() {
        *slot = false;
    }
}

/// 面板主题令牌与 DPI 缩放上下文。
#[derive(Debug, Clone, Copy)]
struct PanelTokens {
    dpi: u32,
    background: COLORREF,
    surface: COLORREF,
    text: COLORREF,
    accent: COLORREF,
    success: COLORREF,
    error: COLORREF,
    hover: COLORREF,
}

impl PanelTokens {
    /// 由系统主题与窗口 DPI 派生面板配色和缩放比例。
    fn for_theme(theme: Theme, dpi: u32) -> Self {
        let dpi = if dpi == 0 { 96 } else { dpi };
        // 高对比度：纯黑底、纯白文字、高饱和强调色，编辑/下拉框与面板同底色，
        // 不使用柔和中间色，保证文字与控件边界可读。
        let (background, surface, text, success, error, hover) = if theme.high_contrast {
            (
                COLORREF(0x0000_0000),
                COLORREF(0x0000_0000),
                COLORREF(0x00FF_FFFF),
                rgb_to_colorref(0x007C_FF7C),
                rgb_to_colorref(0x00FF_5C5C),
                COLORREF(0x001A_1A1A),
            )
        } else {
            match theme.mode {
                ThemeMode::Light => (
                    COLORREF(0x00F3_F3F3),
                    COLORREF(0x00FF_FFFF),
                    COLORREF(0x0020_2020),
                    rgb_to_colorref(0x0010_7C10),
                    rgb_to_colorref(0x00C4_2B1C),
                    COLORREF(0x00E5_E5E5),
                ),
                ThemeMode::Dark => (
                    COLORREF(0x0020_2020),
                    COLORREF(0x002D_2D2D),
                    COLORREF(0x00F0_F0F0),
                    rgb_to_colorref(0x006A_DC6A),
                    rgb_to_colorref(0x00FF_6347),
                    COLORREF(0x002D_2D2D),
                ),
            }
        };
        let accent = if theme.high_contrast {
            rgb_to_colorref(0x00FF_D900)
        } else {
            rgb_to_colorref(theme.accent)
        };
        Self {
            dpi,
            background,
            surface,
            text,
            accent,
            success,
            error,
            hover,
        }
    }

    fn scale(&self, base: i32) -> i32 {
        scale(base, self.dpi)
    }

    fn set_dpi(&mut self, dpi: u32) {
        if dpi > 0 {
            self.dpi = dpi;
        }
    }

    fn status_color(&self, kind: PanelStatusKind) -> COLORREF {
        match kind {
            PanelStatusKind::Neutral => self.accent,
            PanelStatusKind::Success => self.success,
            PanelStatusKind::Error => self.error,
        }
    }
}

fn scale(base: i32, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((base as i64 * dpi as i64 + 48) / 96) as i32
}

/// 把 `0xRRGGBB` 转为 GDI `COLORREF`（`0x00BBGGRR`）。
fn rgb_to_colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0x0000_FF00) | ((rgb >> 16) & 0xFF))
}

/// 窗口过程持有的面板状态；通过 `GWLP_USERDATA` 挂接到面板 HWND。
struct PanelState {
    fields: Vec<PanelField>,
    save_button: HWND,
    /// 「打开 / 隐藏命令行」按钮。
    console_button: HWND,
    /// 控制台窗口当前是否可见（决定按钮文字是「打开」还是「隐藏」）。
    console_visible: bool,
    status_label: HWND,
    /// 唤醒目标与 DPI 来源（主栏窗口）。**不是窗口 owner**：面板是独立顶层窗口。
    owner: HWND,
    pending: PendingSubmission,
    /// 待处理的权限撤销请求（plugin_id, capability）。
    revocation: RevocationSlot,
    /// 待处理的命令行开关请求（一次性取走）。
    console: ConsoleSlot,
    tokens: PanelTokens,
    strings: SettingsPanelStrings,
    status_kind: PanelStatusKind,
    font: HFONT,
    font_owned: bool,
    background_brush: HBRUSH,
    surface_brush: HBRUSH,
    hover_brush: HBRUSH,
    save_button_hover: bool,
    save_button_tracking: bool,
    save_button_orig_proc: WNDPROC,
    tooltip_hwnd: HWND,
    _tooltip_texts: Vec<Box<[u16]>>,
    permission_title: HWND,
    permission_empty: HWND,
    permission_rows: Vec<PermissionRow>,
    /// 弹出淡入的过渡（0 → 1 的窗口不透明度）。
    ///
    /// 窗口带 `WS_EX_LAYERED`，每帧用 `SetLayeredWindowAttributes` 写整窗 alpha：
    /// 子控件照常绘制，只是整窗被合成器按当前 alpha 混到桌面上。
    popup: Fade,
    /// 上一动画帧的时间戳（`GetTickCount64`，0 = 未起帧），用来算真实帧间隔。
    popup_frame_ms: AtomicU64,
    /// 系统「显示动画」开关；关掉时淡入时长取 0，面板直接到位。
    animations: bool,
}

/// 原生设置面板句柄。**只能在创建它的 UI 线程上使用。**
pub struct SettingsPanel {
    hwnd: HWND,
    pending: PendingSubmission,
    revocation: RevocationSlot,
    console: ConsoleSlot,
}

#[allow(unsafe_code)]
impl SettingsPanel {
    /// 创建隐藏的设置面板（不显示）。
    ///
    /// `owner` 只承担两件事：取它的 DPI 来缩放字体与间距、保存后向它投递 `WM_NULL` 唤醒 UI 循环。
    /// 面板本身是**独立顶层普通窗口**（无 owner、`WS_EX_APPWINDOW`、居中于工作区），
    /// 因此不跟随主栏滑动、不置顶、也不影响其他软件的窗口位置。
    ///
    /// `strings` 注入面板全部用户可见文案及读屏 / Tooltip 快捷键提示；`theme` 决定面板配色令牌。
    ///
    /// # Errors
    ///
    /// 系统窗口 / 控件 / 字体 / 画刷创建失败或窗口句柄无效时返回平台错误。
    pub fn create(
        owner: HWND,
        strings: &SettingsPanelStrings,
        fields: &[SettingsField],
        values: &[(String, String)],
        grants: &[PermissionGrant],
        theme: Theme,
    ) -> Result<Self> {
        let pending: PendingSubmission = Arc::new(Mutex::new(None));
        let revocation: RevocationSlot = Arc::new(Mutex::new(None));
        let console: ConsoleSlot = Arc::new(Mutex::new(false));
        // SAFETY: 静态窗口类名与 UTF-16 文本在调用期间有效；创建后所有子控件都在同一 UI 线程。
        unsafe {
            let hinstance = crate::error::map_result(GetModuleHandleW(None))?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(panel_wndproc),
                hInstance: hinstance.into(),
                hCursor: crate::error::map_result(LoadCursorW(None, IDC_ARROW))?,
                hbrBackground: HBRUSH::default(),
                lpszClassName: PANEL_CLASS_NAME,
                ..Default::default()
            };
            // 已注册时返回 0，属正常情况。
            let _ = RegisterClassExW(&wc);

            let dpi = dpi_for_window(owner);
            let tokens = PanelTokens::for_theme(theme, dpi);
            let outer_width = tokens.scale(OUTER_WIDTH);
            let permission_row_count = grants.len().max(1);
            let permission_height = tokens.scale(PERMISSION_ROW_HEIGHT)
                + permission_row_count as i32 * tokens.scale(PERMISSION_ROW_HEIGHT);
            let outer_height = tokens.scale(OUTER_HEIGHT_BASE)
                + fields.len() as i32 * tokens.scale(ROW_HEIGHT)
                + permission_height;
            // 普通软件窗口的落点：居中于工作区，不贴主栏、不压屏幕边角。
            // 几何决策在 core（`panel::centered`）里做，平台层只取工作区。
            let bounds =
                deskmat_core::panel::centered(outer_width, outer_height, crate::dpi::work_area()?);
            let title_wide = wide(&strings.title);
            let hwnd = crate::error::map_result(CreateWindowExW(
                // 普通应用窗口：独立顶层、进任务栏与 Alt+Tab，不再是主栏的附属工具窗口。
                // 与主栏没有 owner 关系，所以不会跟着条体滑动、也不会永远压在别人之上。
                // 不加 `WS_EX_NOACTIVATE`——面板要拿键盘焦点才能用 Tab / Enter / Esc。
                // `WS_EX_LAYERED` 只为弹出淡入服务：整窗 alpha 逐帧推进，子控件绘制路径不变。
                WINDOW_EX_STYLE(
                    windows::Win32::UI::WindowsAndMessaging::WS_EX_APPWINDOW.0 | WS_EX_LAYERED.0,
                ),
                PANEL_CLASS_NAME,
                PCWSTR(title_wide.as_ptr()),
                WS_POPUP | WS_CAPTION | WS_SYSMENU,
                bounds.x,
                bounds.y,
                bounds.w,
                bounds.h,
                // 不传 owner：面板是独立界面，`owner` 句柄只用于取 DPI 与投递唤醒消息。
                HWND::default(),
                HMENU(std::ptr::null_mut()),
                HINSTANCE::from(hinstance),
                None,
            ))?;

            let mut panel_fields = Vec::with_capacity(fields.len());
            for (index, field) in fields.iter().enumerate() {
                let row_y = tokens.scale(LABEL_X) + index as i32 * tokens.scale(ROW_HEIGHT);
                let label = create_control(
                    hinstance.into(),
                    w!("STATIC"),
                    &field.label,
                    WS_CHILD | WS_VISIBLE,
                    (
                        tokens.scale(LABEL_X),
                        row_y + tokens.scale(SPACE_XS),
                        tokens.scale(LABEL_WIDTH),
                        tokens.scale(LABEL_HEIGHT),
                    ),
                    hwnd,
                    0,
                )?;

                // 数值字段比其他字段多一个滑轨：控制区左侧放滑轨、右侧放数字框，
                // 两者共用同一行（`slider` 只对数值字段有效，其余为空句柄）。
                let (control, slider) = match &field.kind {
                    SettingsFieldKind::Number(spec) => {
                        let slider = create_control(
                            hinstance.into(),
                            TRACKBAR_CLASS,
                            "",
                            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(TRACKBAR_STYLE),
                            (
                                tokens.scale(CONTROL_X),
                                row_y + tokens.scale(SPACE_XS),
                                tokens.scale(NUMBER_SLIDER_WIDTH),
                                tokens.scale(NUMBER_SLIDER_HEIGHT),
                            ),
                            hwnd,
                            0,
                        )?;
                        // 区间按格数设（0..=steps），位置与值的换算全在 core 的 `NumberSpec`。
                        SendMessageW(
                            slider,
                            TBM_SETRANGE,
                            WPARAM(1),
                            LPARAM(pack_slider_range(0, spec.steps())),
                        );
                        let edit = create_control(
                            hinstance.into(),
                            w!("EDIT"),
                            "",
                            WS_CHILD
                                | WS_VISIBLE
                                | WS_TABSTOP
                                | WS_BORDER
                                | WINDOW_STYLE((ES_AUTOHSCROLL as u32) | ES_RIGHT_STYLE),
                            (
                                tokens.scale(CONTROL_X)
                                    + tokens.scale(NUMBER_SLIDER_WIDTH)
                                    + tokens.scale(NUMBER_EDIT_GAP),
                                row_y + tokens.scale(SPACE_XS),
                                tokens.scale(NUMBER_EDIT_WIDTH),
                                tokens.scale(NUMBER_EDIT_HEIGHT),
                            ),
                            hwnd,
                            0,
                        )?;
                        (edit, slider)
                    }
                    _ => {
                        let style = match &field.kind {
                            SettingsFieldKind::Enum(_) => {
                                let base = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL;
                                base | WINDOW_STYLE(CBS_DROPDOWNLIST as u32)
                            }
                            SettingsFieldKind::Bool => {
                                let base = WS_CHILD | WS_VISIBLE | WS_TABSTOP;
                                base | WINDOW_STYLE(BS_AUTOCHECKBOX as u32)
                            }
                            _ => {
                                WS_CHILD
                                    | WS_VISIBLE
                                    | WS_TABSTOP
                                    | WS_BORDER
                                    | WINDOW_STYLE(ES_AUTOHSCROLL as u32)
                            }
                        };
                        let (class, text, height) = match &field.kind {
                            SettingsFieldKind::Bool => (
                                w!("BUTTON"),
                                strings.bool_checked_text.as_str(),
                                BOOL_HEIGHT,
                            ),
                            SettingsFieldKind::Enum(_) => (w!("COMBOBOX"), "", COMBO_HEIGHT),
                            _ => (w!("EDIT"), "", EDIT_HEIGHT),
                        };
                        let control = create_control(
                            hinstance.into(),
                            class,
                            text,
                            style,
                            (
                                tokens.scale(CONTROL_X),
                                row_y,
                                tokens.scale(CONTROL_WIDTH),
                                tokens.scale(height),
                            ),
                            hwnd,
                            0,
                        )?;
                        (control, HWND(std::ptr::null_mut()))
                    }
                };

                if let SettingsFieldKind::Enum(variants) = &field.kind {
                    for (index, variant) in variants.iter().enumerate() {
                        let display = field
                            .option_labels
                            .get(index)
                            .filter(|label| !label.is_empty())
                            .map_or(variant.as_str(), String::as_str);
                        let item = wide(display);
                        SendMessageW(
                            control,
                            CB_ADDSTRING,
                            WPARAM(0),
                            LPARAM(item.as_ptr() as isize),
                        );
                    }
                }
                let panel_field = PanelField {
                    key: field.key.clone(),
                    kind: field.kind.clone(),
                    label_text: field.label.clone(),
                    label,
                    control,
                    slider,
                };
                if let Some((_, value)) = values.iter().find(|(key, _)| key == &field.key) {
                    set_control_value(&panel_field, value);
                }
                panel_fields.push(panel_field);
            }

            // 权限段：段标题 + 已授能力行（文本 + 撤销按钮）；无已授能力时显示空提示。
            let fields_end = tokens.scale(LABEL_X) + fields.len() as i32 * tokens.scale(ROW_HEIGHT);
            let title_y = fields_end + tokens.scale(PERMISSION_TITLE_GAP);
            let permission_title = create_control(
                hinstance.into(),
                w!("STATIC"),
                &strings.permissions_title,
                WS_CHILD | WS_VISIBLE,
                (
                    tokens.scale(LABEL_X),
                    title_y,
                    tokens.scale(PERMISSION_TEXT_WIDTH),
                    tokens.scale(LABEL_HEIGHT),
                ),
                hwnd,
                0,
            )?;
            let empty_y = title_y + tokens.scale(PERMISSION_ROW_HEIGHT);
            let permission_empty = create_control(
                hinstance.into(),
                w!("STATIC"),
                &strings.permissions_empty,
                WS_CHILD | WS_VISIBLE,
                (
                    tokens.scale(LABEL_X),
                    empty_y,
                    tokens.scale(PERMISSION_TEXT_WIDTH),
                    tokens.scale(LABEL_HEIGHT),
                ),
                hwnd,
                0,
            )?;
            let mut permission_rows = Vec::with_capacity(grants.len());
            for (index, grant) in grants.iter().enumerate() {
                let row_y = title_y
                    + tokens.scale(PERMISSION_ROW_HEIGHT)
                    + index as i32 * tokens.scale(PERMISSION_ROW_HEIGHT);
                let row_text = format!("{} · {}", grant.plugin_name, grant.capability);
                let text = create_control(
                    hinstance.into(),
                    w!("STATIC"),
                    &row_text,
                    WS_CHILD | WS_VISIBLE,
                    (
                        tokens.scale(LABEL_X),
                        row_y,
                        tokens.scale(PERMISSION_TEXT_WIDTH),
                        tokens.scale(LABEL_HEIGHT),
                    ),
                    hwnd,
                    0,
                )?;
                let button_x = tokens.scale(OUTER_WIDTH)
                    - tokens.scale(LABEL_X)
                    - tokens.scale(REVOKE_BUTTON_WIDTH);
                let button = create_control(
                    hinstance.into(),
                    w!("BUTTON"),
                    &strings.revoke_button,
                    WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                    (
                        button_x,
                        row_y,
                        tokens.scale(REVOKE_BUTTON_WIDTH),
                        tokens.scale(BUTTON_HEIGHT),
                    ),
                    hwnd,
                    ID_REVOKE_BASE + index as u32,
                )?;
                permission_rows.push(PermissionRow {
                    plugin_id: grant.plugin_id.clone(),
                    capability: grant.capability.clone(),
                    text,
                    button,
                });
            }
            let _ = ShowWindow(
                permission_empty,
                if grants.is_empty() { SW_SHOW } else { SW_HIDE },
            );

            let permission_end = title_y
                + tokens.scale(PERMISSION_ROW_HEIGHT)
                + permission_row_count as i32 * tokens.scale(PERMISSION_ROW_HEIGHT);
            let button_y = permission_end + tokens.scale(BUTTON_GAP);
            let save_button = create_control(
                hinstance.into(),
                w!("BUTTON"),
                &strings.save_button,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                (
                    tokens.scale(CONTROL_X),
                    button_y,
                    tokens.scale(BUTTON_WIDTH),
                    tokens.scale(BUTTON_HEIGHT),
                ),
                hwnd,
                ID_SAVE,
            )?;
            // 「打开命令行」按钮：与保存按钮同一行、位于其右侧；文字随控制台是否显示切换。
            let console_button = create_control(
                hinstance.into(),
                w!("BUTTON"),
                &strings.console_show_button,
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
                (
                    tokens.scale(CONTROL_X) + tokens.scale(BUTTON_WIDTH) + tokens.scale(BUTTON_GAP),
                    button_y,
                    tokens.scale(BUTTON_WIDTH),
                    tokens.scale(BUTTON_HEIGHT),
                ),
                hwnd,
                ID_CONSOLE,
            )?;
            let status_label = create_control(
                hinstance.into(),
                w!("STATIC"),
                "",
                WS_CHILD | WS_VISIBLE,
                (
                    tokens.scale(LABEL_X),
                    button_y + tokens.scale(STATUS_OFFSET_Y),
                    tokens.scale(STATUS_WIDTH),
                    tokens.scale(STATUS_HEIGHT),
                ),
                hwnd,
                0,
            )?;

            let (font, font_owned) = create_panel_font(tokens.dpi)?;
            for field in &panel_fields {
                apply_font(field.label, font);
                apply_font(field.control, font);
            }
            apply_font(permission_title, font);
            apply_font(permission_empty, font);
            for row in &permission_rows {
                apply_font(row.text, font);
                apply_font(row.button, font);
            }
            apply_font(save_button, font);
            apply_font(console_button, font);
            apply_font(status_label, font);

            let background_brush = match create_panel_brush(tokens.background) {
                Ok(brush) => brush,
                Err(err) => {
                    if font_owned {
                        let _ = DeleteObject(font);
                    }
                    let _ = DestroyWindow(hwnd);
                    return Err(err);
                }
            };
            let surface_brush = match create_panel_brush(tokens.surface) {
                Ok(brush) => brush,
                Err(err) => {
                    if font_owned {
                        let _ = DeleteObject(font);
                    }
                    let _ = DeleteObject(background_brush);
                    let _ = DestroyWindow(hwnd);
                    return Err(err);
                }
            };
            let hover_brush = match create_panel_brush(tokens.hover) {
                Ok(brush) => brush,
                Err(err) => {
                    if font_owned {
                        let _ = DeleteObject(font);
                    }
                    let _ = DeleteObject(background_brush);
                    let _ = DeleteObject(surface_brush);
                    let _ = DestroyWindow(hwnd);
                    return Err(err);
                }
            };

            let tooltip_hwnd = match create_control(
                hinstance.into(),
                TOOLTIPS_CLASS,
                "",
                WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX),
                (0, 0, 0, 0),
                hwnd,
                0,
            ) {
                Ok(handle) => handle,
                Err(_) => HWND(std::ptr::null_mut()),
            };
            let mut tooltip_texts = Vec::new();
            if !tooltip_hwnd.0.is_null() {
                let _ = SendMessageW(
                    tooltip_hwnd,
                    TTM_SETMAXTIPWIDTH,
                    WPARAM(0),
                    LPARAM(tokens.scale(TOOLTIP_MAX_WIDTH) as isize),
                );
                for field in &panel_fields {
                    let tooltip = field_tooltip_text(strings, field);
                    add_tooltip(
                        tooltip_hwnd,
                        hwnd,
                        field.control,
                        &tooltip,
                        &mut tooltip_texts,
                    );
                    // 滑轨也是操作面：鼠标停在滑轨上同样给出「范围 + 步长」提示。
                    if !field.slider.0.is_null() {
                        add_tooltip(
                            tooltip_hwnd,
                            hwnd,
                            field.slider,
                            &tooltip,
                            &mut tooltip_texts,
                        );
                    }
                }
                add_tooltip(
                    tooltip_hwnd,
                    hwnd,
                    save_button,
                    &strings.save_tooltip,
                    &mut tooltip_texts,
                );
                add_tooltip(
                    tooltip_hwnd,
                    hwnd,
                    console_button,
                    &strings.console_tooltip,
                    &mut tooltip_texts,
                );
                for row in &permission_rows {
                    add_tooltip(
                        tooltip_hwnd,
                        hwnd,
                        row.button,
                        &strings.revoke_button,
                        &mut tooltip_texts,
                    );
                }
            }
            annotate_accessibility(hwnd, &strings.title, Some(&strings.panel_description), None);
            for field in &panel_fields {
                let tooltip = field_tooltip_text(strings, field);
                annotate_accessibility(
                    field.control,
                    &field.label_text,
                    Some(&tooltip),
                    Some("Tab"),
                );
                if !field.slider.0.is_null() {
                    annotate_accessibility(field.slider, &field.label_text, Some(&tooltip), None);
                }
            }
            annotate_accessibility(
                save_button,
                &strings.save_button,
                Some(&strings.save_tooltip),
                Some("Enter"),
            );
            annotate_accessibility(
                console_button,
                &strings.console_show_button,
                Some(&strings.console_tooltip),
                Some("Tab"),
            );
            for row in &permission_rows {
                let label = format!("{}：{}", strings.revoke_button, row.capability);
                annotate_accessibility(
                    row.button,
                    &label,
                    Some(&strings.revoke_button),
                    Some("Tab"),
                );
            }

            let save_button_orig_proc = subclass_save_button(save_button);

            let state = Box::into_raw(Box::new(PanelState {
                fields: panel_fields,
                save_button,
                console_button,
                console_visible: false,
                status_label,
                owner,
                pending: Arc::clone(&pending),
                revocation: Arc::clone(&revocation),
                console: Arc::clone(&console),
                tokens,
                strings: strings.clone(),
                status_kind: PanelStatusKind::Neutral,
                font,
                font_owned,
                background_brush,
                surface_brush,
                hover_brush,
                save_button_hover: false,
                save_button_tracking: false,
                save_button_orig_proc,
                tooltip_hwnd,
                _tooltip_texts: tooltip_texts,
                permission_title,
                permission_empty,
                permission_rows,
                // 创建时是隐藏的：过渡停在「全透明」，首次 show 时从 0 起步。
                popup: Fade::settled(0.0),
                popup_frame_ms: AtomicU64::new(0),
                animations: crate::motion::animations_enabled(),
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            // 初始浮动尺寸挂圆角区域；最大化/全屏时由 WM_SIZE 复位为直角。
            apply_corner_region(hwnd, tokens.scale(CORNER_RADIUS));
            Ok(Self {
                hwnd,
                pending,
                revocation,
                console,
            })
        }
    }

    /// 底层窗口句柄（供 UI 线程测试或自动化定位窗口）。
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 显示设置面板、尝试置于前台，并把键盘焦点落到第一个字段。
    ///
    /// 弹出带 [`PANEL_POPUP_MS`] 的淡入：先写 alpha=0 再 `ShowWindow`，避免出现
    /// 「先闪一帧满色再渐变」；随后挂帧定时器逐帧推进。系统关掉动画时直接到位。
    pub fn show(&self) {
        // SAFETY: hwnd 由本结构持有且仍在有效期内，仅在 UI 线程调用。
        unsafe {
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), 0, LWA_ALPHA);
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(self.hwnd);
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if !state.is_null() {
                let target = (*state)
                    .fields
                    .first()
                    .map_or((*state).save_button, |field| field.control);
                let _ = SetFocus(target);
                start_panel_popup(self.hwnd, &mut *state);
            }
        }
    }

    /// 隐藏设置面板（保留窗口与控件以便再次打开）。
    pub fn hide(&self) {
        // SAFETY: hwnd 有效且仅在 UI 线程调用。
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_PANEL_POPUP);
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if !state.is_null() {
                // 隐藏时把过渡推开：下次 show 从 0 重新起步，不会停在上一轮的中途。
                stop_panel_popup(&mut *state);
            }
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// 处理面板及其子控件收到的键盘消息。
    ///
    /// 返回 `true` 表示消息已被面板消费（Tab 切换焦点、Enter 提交保存、Esc 关闭面板）；
    /// 返回 `false` 时由消息循环继续分发（例如下拉框展开时把 Esc / Enter 留给下拉列表）。
    pub fn handle_key_message(&self, msg: &MSG) -> bool {
        if msg.message != WM_KEYDOWN {
            return false;
        }
        // SAFETY: 仅在 UI 线程调用；hwnd 与挂接状态在 Drop 前有效。
        unsafe {
            if msg.hwnd != self.hwnd && !IsChild(self.hwnd, msg.hwnd).as_bool() {
                return false;
            }
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if state.is_null() {
                return false;
            }
            let focus = GetFocus();
            let focused_dropdown = (&*state).fields.iter().any(|field| {
                matches!(&field.kind, SettingsFieldKind::Enum(_))
                    && field.control == focus
                    && SendMessageW(field.control, CB_GETDROPPEDSTATE, WPARAM(0), LPARAM(0)).0 != 0
            });
            match VIRTUAL_KEY(msg.wParam.0 as u16) {
                VK_ESCAPE => {
                    if focused_dropdown {
                        return false;
                    }
                    // Esc 与窗口关闭等价：丢弃未提交的编辑，下次打开是全新一份。
                    discard_transient(&*state);
                    let _ = KillTimer(self.hwnd, TIMER_PANEL_POPUP);
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                    true
                }
                VK_RETURN => {
                    if focused_dropdown {
                        return false;
                    }
                    // 焦点在数字框上：先按规格把键入文本落定，再走回车原本的「保存面板」语义，
                    // 避免刚键入的越界值被当成保存失败。
                    let number_field = (&*state)
                        .fields
                        .iter()
                        .find(|field| {
                            field.control == focus
                                && matches!(&field.kind, SettingsFieldKind::Number(_))
                        })
                        .cloned();
                    if let Some(field) = number_field {
                        commit_number_field(&mut *state, &field);
                    }
                    submit_state(state);
                    true
                }
                VK_TAB => {
                    let state_ref = &*state;
                    let reverse = GetKeyState(VK_SHIFT.0 as i32) < 0;
                    let field_count = state_ref.fields.len();
                    let row_count = state_ref.permission_rows.len();
                    let total = field_count + row_count + 1;
                    let mut current = state_ref
                        .fields
                        .iter()
                        .position(|field| field.control == focus);
                    if current.is_none() {
                        if let Some(row) = state_ref
                            .permission_rows
                            .iter()
                            .position(|row| row.button == focus)
                        {
                            current = Some(field_count + row);
                        }
                    }
                    if current.is_none() && state_ref.save_button == focus {
                        current = Some(field_count + row_count);
                    }
                    if let Some(next) = next_tab_index(current, total, reverse) {
                        let target = if next < field_count {
                            state_ref.fields[next].control
                        } else if next < field_count + row_count {
                            state_ref.permission_rows[next - field_count].button
                        } else {
                            state_ref.save_button
                        };
                        let _ = SetFocus(target);
                    }
                    true
                }
                _ => false,
            }
        }
    }

    /// 用给定的 `(key, value)` 列表刷新控件当前值（打开面板前或保存后从配置存储同步）。
    pub fn sync_values(&self, values: &[(String, String)]) {
        // SAFETY: 面板窗口与挂接状态在 Drop 前有效。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if state.is_null() {
                return;
            }
            for field in &(*state).fields {
                if let Some((_, value)) = values.iter().find(|(key, _)| key == &field.key) {
                    set_control_value(field, value);
                }
            }
        }
    }

    /// 采集当前控件值并提交，行为等同用户点击“保存”按钮或按 Enter（供自动化与测试使用）。
    pub fn submit_current_values(&self) {
        // SAFETY: 面板窗口与挂接状态在 Drop 前有效。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if !state.is_null() {
                submit_state(state);
            }
        }
    }

    /// 取走最近一次保存提交；尚未提交时返回 `None`。
    pub fn take_submission(&self) -> Option<Vec<(String, String)>> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// 取走最近一次权限撤销请求（`plugin_id`, `capability`）；尚未撤销时返回 `None`。
    pub fn take_revocation(&self) -> Option<(String, String)> {
        self.revocation
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    /// 按「打开 / 隐藏命令行」按钮的语义入队一次开关请求。
    ///
    /// 面板内的按钮点击已自动入队；本方法供**其它入口**（托盘菜单、将来的快捷键）复用同一
    /// 通道，再由编排层统一排空并驱动控制台宿主。
    pub fn request_console(&self) {
        if let Ok(mut guard) = self.console.lock() {
            *guard = true;
        }
    }

    /// 取走 `true` 时表示用户点了「打开 / 隐藏命令行」按钮；没有待处理请求时返回 `None`。
    pub fn take_console_request(&self) -> Option<bool> {
        let mut guard = self
            .console
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *guard {
            *guard = false;
            Some(true)
        } else {
            None
        }
    }

    /// 同步控制台窗口的当前可见性：把按钮文字在「打开命令行 / 隐藏命令行」之间切换。
    ///
    /// 由 shell 在每次开关控制台、以及打开面板时调用；`visible` 未变化时不重写控件文字。
    /// **只在 UI 线程调用。**
    pub fn sync_console_visible(&self, visible: bool) {
        // SAFETY: 面板窗口与挂接状态在 Drop 前有效；仅在 UI 线程调用。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if state.is_null() {
                return;
            }
            let state = &mut *state;
            if state.console_visible == visible {
                return;
            }
            state.console_visible = visible;
            apply_console_label(state);
        }
    }

    /// 按最新已授权限列表刷新权限段（重建权限行并切换空提示可见性）。
    /// 由 shell 在打开面板或撤销一项权限后调用；只刷新展示，不触碰授权状态机本身。
    /// **只在 UI 线程调用。**
    pub fn sync_grants(&self, grants: &[PermissionGrant]) {
        // SAFETY: 面板窗口与挂接状态在 Drop 前有效；仅在 UI 线程调用。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if state.is_null() {
                return;
            }
            let state = &mut *state;
            let _ = rebuild_permission_rows(state, self.hwnd, grants);
        }
    }

    /// 更新面板底部状态提示文字，并按语义类别切换成功 / 错误颜色。
    pub fn set_status(&self, text: &str, kind: PanelStatusKind) {
        // SAFETY: 面板窗口与挂接状态在 Drop 前有效。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if !state.is_null() {
                let state = &mut *state;
                state.status_kind = kind;
                write_control_text(state.status_label, text);
                let _ = InvalidateRect(state.status_label, None, true);
            }
        }
    }

    /// 按新主题重算面板背景 / 文字 / 控件令牌并重建背景画刷，排队重绘。
    ///
    /// **只在 UI 线程调用。** 保留当前 DPI 与字体，仅刷新配色令牌；新画刷就绪后再释放旧画刷，
    /// 避免重绘间隙取到失效句柄。面板在主题变更后与主栏保持同源。
    pub fn apply_theme(&self, theme: &Theme) -> Result<()> {
        // SAFETY: 面板窗口与挂接状态在 Drop 前有效；本方法只在 UI 线程调用。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if state.is_null() {
                return Ok(());
            }
            let state = &mut *state;
            let tokens = PanelTokens::for_theme(*theme, state.tokens.dpi);
            let new_background = create_panel_brush(tokens.background)?;
            let new_surface = match create_panel_brush(tokens.surface) {
                Ok(brush) => brush,
                Err(err) => {
                    let _ = DeleteObject(new_background);
                    return Err(err);
                }
            };
            let new_hover = match create_panel_brush(tokens.hover) {
                Ok(brush) => brush,
                Err(err) => {
                    let _ = DeleteObject(new_background);
                    let _ = DeleteObject(new_surface);
                    return Err(err);
                }
            };
            let old_background = std::mem::replace(&mut state.background_brush, new_background);
            let old_surface = std::mem::replace(&mut state.surface_brush, new_surface);
            let old_hover = std::mem::replace(&mut state.hover_brush, new_hover);
            let _ = DeleteObject(old_background);
            let _ = DeleteObject(old_surface);
            let _ = DeleteObject(old_hover);
            state.tokens = tokens;

            let _ = InvalidateRect(self.hwnd, None, true);
            for field in &state.fields {
                let _ = InvalidateRect(field.label, None, true);
                let _ = InvalidateRect(field.control, None, true);
            }
            let _ = InvalidateRect(state.save_button, None, true);
            let _ = InvalidateRect(state.status_label, None, true);
        }
        Ok(())
    }

    /// 用新的语言文案重注面板静态文字、下拉选项、Tooltip 与读屏注记（运行中切换语言）。
    ///
    /// **只在 UI 线程调用。** `fields` 由 shell 按当前语言资源重新生成；按字段 `key` 对齐
    /// 现有控件，标签与枚举选项文案随新语言更新，复选框文字与保存按钮文案一并刷新；下拉
    /// 重建选项时保留原选中值。主题令牌、控件布局与当前控件值不受影响。
    pub fn apply_strings(&self, strings: &SettingsPanelStrings, fields: &[SettingsField]) {
        // SAFETY: 面板窗口与挂接状态在 Drop 前有效；本方法只在 UI 线程调用。
        unsafe {
            let state = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut PanelState;
            if state.is_null() {
                return;
            }
            let state = &mut *state;
            state.strings = strings.clone();

            // 面板标题 / 读屏名称与面板说明。
            write_control_text(self.hwnd, &strings.title);
            annotate_accessibility(
                self.hwnd,
                &strings.title,
                Some(&strings.panel_description),
                None,
            );

            // 保存按钮文字 / 读屏名称 / Tooltip。
            write_control_text(state.save_button, &strings.save_button);
            annotate_accessibility(
                state.save_button,
                &strings.save_button,
                Some(&strings.save_tooltip),
                Some("Enter"),
            );

            // 命令行按钮：文字在「打开 / 隐藏」之间由可见性决定，随语言切换一并重注。
            apply_console_label(state);

            let mut tooltip_buffers: Vec<Box<[u16]>> = Vec::new();
            for field in &mut state.fields {
                let new_field = fields.iter().find(|candidate| candidate.key == field.key);
                let label_text = new_field
                    .map(|candidate| candidate.label.clone())
                    .unwrap_or_else(|| field.label_text.clone());
                field.label_text = label_text.clone();
                write_control_text(field.label, &label_text);

                match &field.kind {
                    SettingsFieldKind::Bool => {
                        write_control_text(field.control, &strings.bool_checked_text);
                    }
                    SettingsFieldKind::Enum(variants) => {
                        let selected =
                            SendMessageW(field.control, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                        let _ = SendMessageW(field.control, CB_RESETCONTENT, WPARAM(0), LPARAM(0));
                        let option_labels = new_field
                            .map(|candidate| candidate.option_labels.clone())
                            .unwrap_or_default();
                        for (index, variant) in variants.iter().enumerate() {
                            let display = option_labels
                                .get(index)
                                .filter(|label| !label.is_empty())
                                .map_or(variant.as_str(), String::as_str);
                            let item = wide(display);
                            SendMessageW(
                                field.control,
                                CB_ADDSTRING,
                                WPARAM(0),
                                LPARAM(item.as_ptr() as isize),
                            );
                        }
                        let selected = selected as i32;
                        let selected = selected.max(0).min(variants.len() as i32 - 1);
                        SendMessageW(
                            field.control,
                            CB_SETCURSEL,
                            WPARAM(selected as usize),
                            LPARAM(0),
                        );
                    }
                    SettingsFieldKind::Text | SettingsFieldKind::Number(_) => {}
                }

                let tooltip = field_tooltip_text(strings, field);
                update_tooltip_text(
                    state.tooltip_hwnd,
                    self.hwnd,
                    field.control,
                    &tooltip,
                    &mut tooltip_buffers,
                );
                annotate_accessibility(field.control, &label_text, Some(&tooltip), Some("Tab"));
                if !field.slider.0.is_null() {
                    update_tooltip_text(
                        state.tooltip_hwnd,
                        self.hwnd,
                        field.slider,
                        &tooltip,
                        &mut tooltip_buffers,
                    );
                    annotate_accessibility(field.slider, &label_text, Some(&tooltip), None);
                }
            }

            update_tooltip_text(
                state.tooltip_hwnd,
                self.hwnd,
                state.save_button,
                &strings.save_tooltip,
                &mut tooltip_buffers,
            );

            // 权限段标题 / 空提示 / 撤销按钮文案随语言重注。
            write_control_text(state.permission_title, &strings.permissions_title);
            write_control_text(state.permission_empty, &strings.permissions_empty);
            for row in &mut state.permission_rows {
                write_control_text(row.button, &strings.revoke_button);
                let label = format!("{}：{}", strings.revoke_button, row.capability);
                annotate_accessibility(
                    row.button,
                    &label,
                    Some(&strings.revoke_button),
                    Some("Tab"),
                );
            }

            // 旧 Tooltip 缓冲随替换释放；指针已由 TTM_UPDATETIPTEXTW 指向新缓冲。
            state._tooltip_texts = tooltip_buffers;
        }
    }
}

#[allow(unsafe_code)]
impl Drop for SettingsPanel {
    fn drop(&mut self) {
        // SAFETY: hwnd 有效；销毁消息链会在 WM_NCDESTROY 中释放挂接状态。
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[allow(unsafe_code)]
unsafe fn dpi_for_window(hwnd: HWND) -> u32 {
    let dpi = if hwnd.0.is_null() {
        0
    } else {
        GetDpiForWindow(hwnd)
    };
    if dpi > 0 {
        dpi
    } else {
        let system = GetDpiForSystem();
        if system > 0 {
            system
        } else {
            96
        }
    }
}

#[allow(unsafe_code)]
unsafe fn create_panel_font(dpi: u32) -> Result<(HFONT, bool)> {
    let height = -scale(FONT_HEIGHT, dpi).max(1);
    let font = CreateFontW(
        height,
        0,
        0,
        0,
        FW_NORMAL.0 as i32,
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        0,
        0,
        CLEARTYPE_QUALITY.0 as u32,
        FF_DONTCARE.0 as u32,
        w!("Microsoft YaHei UI"),
    );
    if font.is_invalid() {
        return Err(Error::Platform("创建设置面板字体失败".into()));
    }
    Ok((font, true))
}

#[allow(unsafe_code)]
unsafe fn create_panel_brush(color: COLORREF) -> Result<HBRUSH> {
    let brush = CreateSolidBrush(color);
    if brush.is_invalid() {
        return Err(Error::Platform("创建设置面板画刷失败".into()));
    }
    Ok(brush)
}

/// 按当前窗口状态重算窗口裁剪区域：普通浮动尺寸用圆角矩形；最大化 / 全屏时复位直角。
///
/// `radius` 为已按 DPI 缩放的圆角半径。`SetWindowRgn` 取得区域对象所有权，
/// 之后由系统释放，调用方不得再 `DeleteObject`；传空区域即恢复默认矩形（直角）。
#[allow(unsafe_code)]
unsafe fn apply_corner_region(hwnd: HWND, radius: i32) {
    // 最大化（IsZoomed）即按全屏口径处理；独占全屏本面板不触发，规则保持一致。
    if IsZoomed(hwnd).as_bool() {
        let _ = SetWindowRgn(hwnd, HRGN::default(), TRUE);
        return;
    }
    let mut rc = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rc);
    let width = rc.right - rc.left;
    let height = rc.bottom - rc.top;
    if width <= 0 || height <= 0 {
        return;
    }
    let region = CreateRoundRectRgn(0, 0, width, height, radius, radius);
    if region.is_invalid() {
        return;
    }
    let _ = SetWindowRgn(hwnd, region, TRUE);
}

/// 注册保存按钮的悬停 / 离开跟踪（`TME_HOVER | TME_LEAVE`）。
///
/// 按 Win32 约定：`TrackMouseEvent` 产出一条 `WM_MOUSEHOVER` / `WM_MOUSELEAVE` 后跟踪自动重置；
/// 重注册必须等到下一条 `WM_MOUSEMOVE`，在离开处理器内立即重注册（或经私有消息延迟到空闲
/// 迭代）都会让窗口被跟踪消息充斥、形成忙等。
#[allow(unsafe_code)]
unsafe fn track_save_button(button: HWND) {
    let mut track = TRACKMOUSEEVENT {
        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_HOVER | TME_LEAVE,
        hwndTrack: button,
        dwHoverTime: HOVER_DEFAULT,
    };
    let _ = TrackMouseEvent(&mut track);
}

/// 子类化保存按钮，拦截悬停 / 离开消息；返回按钮原窗口过程，供销毁前恢复。
///
/// 标准按钮把 `WM_MOUSEHOVER` / `WM_MOUSELEAVE` 发给自身过程，父窗口收不到，因此用经典
/// 子类化替换按钮窗口过程，在子类过程里维护悬停态并触发重绘；其余消息原样转发原过程。
#[allow(unsafe_code)]
unsafe fn subclass_save_button(button: HWND) -> WNDPROC {
    let orig = SetWindowLongPtrW(
        button,
        GWLP_WNDPROC,
        save_button_subclass_proc as *const () as isize,
    );
    // SAFETY: 原值是按钮注册类的窗口过程地址，按 `WNDPROC` 语义还原；按钮在面板生命周期内
    // 有效，销毁前会经 `WM_NCDESTROY` 恢复原过程，转发期间原过程始终有效。
    let orig_proc: WNDPROC = std::mem::transmute(orig);
    track_save_button(button);
    orig_proc
}

/// 保存按钮子类窗口过程：维护悬停态并重绘，其余消息转发原过程。
#[allow(unsafe_code)]
unsafe extern "system" fn save_button_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let parent = GetParent(hwnd).ok();
    let state = parent
        .map(|p| GetWindowLongPtrW(p, GWLP_USERDATA) as *mut PanelState)
        .unwrap_or(std::ptr::null_mut());
    match msg {
        WM_MOUSEHOVER if !state.is_null() => {
            (*state).save_button_hover = true;
            (*state).save_button_tracking = false;
            let _ = InvalidateRect(hwnd, None, true);
        }
        WM_MOUSELEAVE if !state.is_null() => {
            (*state).save_button_hover = false;
            (*state).save_button_tracking = false;
            let _ = InvalidateRect(hwnd, None, true);
        }
        // 鼠标在按钮内移动：官方认可的重注册时机；仅在跟踪已重置时再注册，避免高频移动反复重置悬停计时。
        WM_MOUSEMOVE if !state.is_null() && !(*state).save_button_tracking => {
            track_save_button(hwnd);
            (*state).save_button_tracking = true;
        }
        _ => {}
    }
    let orig = if state.is_null() {
        None
    } else {
        (*state).save_button_orig_proc
    };
    match orig {
        Some(proc) => CallWindowProcW(Some(proc), hwnd, msg, wparam, lparam),
        None => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 起一次面板弹出淡入：过渡从 0 走到 1，并按需挂帧定时器。
///
/// 时长取 [`PANEL_POPUP_MS`]；系统关掉动画时为 0，`Fade` 立即到位、定时器根本不会挂。
#[allow(unsafe_code)]
unsafe fn start_panel_popup(hwnd: HWND, state: &mut PanelState) {
    let duration = if state.animations { PANEL_POPUP_MS } else { 0 };
    state.popup = Fade::between(0.0, 1.0, duration);
    state
        .popup_frame_ms
        .store(0, std::sync::atomic::Ordering::Release);
    if state.popup.is_running() {
        let _ = SetTimer(hwnd, TIMER_PANEL_POPUP, FRAME_MS, None);
    } else {
        // 关闭动画：一次写到位，别让窗口停在半透明。
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), u8::MAX, LWA_ALPHA);
    }
}

/// 收掉面板弹出淡入：摘定时器、过渡复位到全透明（下次 show 重新起步）。
#[allow(unsafe_code)]
unsafe fn stop_panel_popup(state: &mut PanelState) {
    state.popup = Fade::settled(0.0);
    state
        .popup_frame_ms
        .store(0, std::sync::atomic::Ordering::Release);
}

#[allow(unsafe_code)]
unsafe fn create_control(
    hinstance: HINSTANCE,
    class: PCWSTR,
    text: &str,
    style: WINDOW_STYLE,
    bounds: (i32, i32, i32, i32),
    parent: HWND,
    id: u32,
) -> Result<HWND> {
    let text_wide = wide(text);
    crate::error::map_result(CreateWindowExW(
        WINDOW_EX_STYLE(0),
        class,
        PCWSTR(text_wide.as_ptr()),
        style,
        bounds.0,
        bounds.1,
        bounds.2,
        bounds.3,
        parent,
        HMENU(id as isize as *mut c_void),
        hinstance,
        None,
    ))
}

#[allow(unsafe_code)]
unsafe fn apply_font(control: HWND, font: HFONT) {
    SendMessageW(
        control,
        WM_SETFONT,
        WPARAM(font.0 as isize as usize),
        LPARAM(1),
    );
}

#[allow(unsafe_code)]
unsafe fn set_control_value(field: &PanelField, value: &str) {
    match &field.kind {
        SettingsFieldKind::Enum(variants) => {
            let selected = variants
                .iter()
                .position(|variant| variant == value)
                .unwrap_or(0);
            SendMessageW(field.control, CB_SETCURSEL, WPARAM(selected), LPARAM(0));
        }
        SettingsFieldKind::Bool => {
            let checked = if value == "true" { 1 } else { 0 };
            SendMessageW(field.control, BM_SETCHECK, WPARAM(checked), LPARAM(0));
        }
        SettingsFieldKind::Text => {
            write_control_text(field.control, value);
        }
        SettingsFieldKind::Number(spec) => {
            // 灌入的值可能不是规范文本（配置文件被手改过），先按规格夹取再回填：
            // 数字框拿到规范文本，滑轨拿到落格后的位置，两边从同一份值出发。
            let parsed = spec.parse(value).unwrap_or(spec.min);
            let normalized = spec.normalize(parsed);
            write_control_text(field.control, &spec.format(normalized));
            set_slider_position(field, spec.index_of(normalized));
        }
    }
}

/// 把滑轨移到指定格位（非数值字段或滑轨未建时什么都不做）。
#[allow(unsafe_code)]
unsafe fn set_slider_position(field: &PanelField, index: u32) {
    if field.slider.0.is_null() {
        return;
    }
    SendMessageW(field.slider, TBM_SETPOS, WPARAM(1), LPARAM(index as isize));
}

/// 读滑轨当前格位（滑轨未建时返回 0）。
#[allow(unsafe_code)]
unsafe fn slider_position(field: &PanelField) -> u32 {
    if field.slider.0.is_null() {
        return 0;
    }
    SendMessageW(field.slider, TBM_GETPOS, WPARAM(0), LPARAM(0))
        .0
        .max(0) as u32
}

/// 打包滑轨区间：`(min, max)` 各占低 / 高 16 位。
fn pack_slider_range(min: u32, max: u32) -> isize {
    ((max.min(0xFFFF) << 16) | min.min(0xFFFF)) as isize
}

/// 滑轨滚动后把当前位置写回数字框（拖动中只更新草稿，不触发保存）。
#[allow(unsafe_code)]
unsafe fn sync_number_from_slider(state: &PanelState, slider: HWND) {
    if slider.0.is_null() {
        return;
    }
    let Some(field) = state.fields.iter().find(|field| field.slider == slider) else {
        return;
    };
    let SettingsFieldKind::Number(spec) = &field.kind else {
        return;
    };
    let value = spec.value_of(slider_position(field));
    write_control_text(field.control, &spec.format(value));
}

/// 数字框提交：回车 / 失焦时把键入文本规范化回填，并与滑轨对齐。
///
/// 解析失败不阻塞面板保存：回退到滑轨承载的上一个有效值，同时在状态栏写一条错误提示。
#[allow(unsafe_code)]
unsafe fn commit_number_field(state: &mut PanelState, field: &PanelField) {
    let SettingsFieldKind::Number(spec) = &field.kind else {
        return;
    };
    let raw = read_control_text(field.control);
    match spec.commit(&raw) {
        Ok(text) => {
            let value = spec.parse(&text).unwrap_or(spec.min);
            write_control_text(field.control, &text);
            set_slider_position(field, spec.index_of(value));
            if state.status_kind == PanelStatusKind::Error {
                // 上一次的输入错误已经修好：把状态栏收回中性态。
                state.status_kind = PanelStatusKind::Neutral;
                write_control_text(state.status_label, "");
                let _ = InvalidateRect(state.status_label, None, true);
            }
        }
        Err(err) => {
            let fallback = spec.value_of(slider_position(field));
            write_control_text(field.control, &spec.format(fallback));
            let (min, max, _) = spec.range_parts();
            let text = state
                .strings
                .number_invalid
                .replace("{min}", &min)
                .replace("{max}", &max)
                .replace("{error}", &err.to_string());
            state.status_kind = PanelStatusKind::Error;
            write_control_text(state.status_label, &text);
            let _ = InvalidateRect(state.status_label, None, true);
        }
    }
}

#[allow(unsafe_code)]
unsafe fn read_control_value(field: &PanelField) -> String {
    match &field.kind {
        SettingsFieldKind::Enum(variants) => {
            let selected = SendMessageW(field.control, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            variants.get(selected as usize).cloned().unwrap_or_default()
        }
        SettingsFieldKind::Bool => {
            let checked = SendMessageW(field.control, BM_GETCHECK, WPARAM(0), LPARAM(0)).0;
            if checked != 0 {
                "true".to_string()
            } else {
                "false".to_string()
            }
        }
        SettingsFieldKind::Text => read_control_text(field.control),
        SettingsFieldKind::Number(spec) => {
            // 以数字框文本为准（用户可能刚键入还没失焦）；文本非法时回退滑轨位置，
            // 保证交出去的值永远能通过 schema 校验。
            let text = read_control_text(field.control);
            spec.commit(&text)
                .unwrap_or_else(|_| spec.format(spec.value_of(slider_position(field))))
        }
    }
}

#[allow(unsafe_code)]
unsafe fn read_control_text(control: HWND) -> String {
    let length = GetWindowTextLengthW(control);
    if length <= 0 {
        return String::new();
    }
    let mut buffer = vec![0u16; length as usize + 1];
    let copied = GetWindowTextW(control, &mut buffer);
    if copied <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buffer[..copied as usize])
}

#[allow(unsafe_code)]
unsafe fn write_control_text(control: HWND, text: &str) {
    let wide = wide(text);
    let _ = SetWindowTextW(control, PCWSTR(wide.as_ptr()));
}

/// 纯函数：按字段创建顺序 + 末尾保存按钮计算下一个 Tab 焦点位置。
fn next_tab_index(current: Option<usize>, total: usize, reverse: bool) -> Option<usize> {
    if total == 0 {
        return None;
    }
    Some(match (current, reverse) {
        (None, false) => 0,
        (None, true) => total - 1,
        (Some(index), false) => (index.min(total - 1) + 1) % total,
        (Some(index), true) => (index.min(total - 1) + total - 1) % total,
    })
}

/// 把控件值写入待提交槽并唤醒 owner 窗口的消息循环。
#[allow(unsafe_code)]
unsafe fn submit_state(state: *mut PanelState) {
    let state = &mut *state;
    let values: Vec<(String, String)> = state
        .fields
        .iter()
        .map(|field| (field.key.clone(), read_control_value(field)))
        .collect();
    if let Ok(mut guard) = state.pending.lock() {
        *guard = Some(values);
    }
    state.status_kind = PanelStatusKind::Neutral;
    write_control_text(state.status_label, &state.strings.saving_status);
    let _ = InvalidateRect(state.status_label, None, true);
    if !state.owner.0.is_null() {
        let _ = PostMessageW(state.owner, WM_NULL, WPARAM(0), LPARAM(0));
    }
}

/// 按当前 DPI 令牌重排所有子控件（与创建时的布局公式保持一致）。
#[allow(unsafe_code)]
unsafe fn layout_controls(state: &PanelState) {
    let tokens = state.tokens;
    for (index, field) in state.fields.iter().enumerate() {
        let row_y = tokens.scale(LABEL_X) + index as i32 * tokens.scale(ROW_HEIGHT);
        let _ = MoveWindow(
            field.label,
            tokens.scale(LABEL_X),
            row_y + tokens.scale(SPACE_XS),
            tokens.scale(LABEL_WIDTH),
            tokens.scale(LABEL_HEIGHT),
            true,
        );
        let height = match &field.kind {
            SettingsFieldKind::Enum(_) => COMBO_HEIGHT,
            SettingsFieldKind::Bool => BOOL_HEIGHT,
            SettingsFieldKind::Text => EDIT_HEIGHT,
            SettingsFieldKind::Number(_) => NUMBER_EDIT_HEIGHT,
        };
        if !field.slider.0.is_null() {
            let _ = MoveWindow(
                field.slider,
                tokens.scale(CONTROL_X),
                row_y + tokens.scale(SPACE_XS),
                tokens.scale(NUMBER_SLIDER_WIDTH),
                tokens.scale(NUMBER_SLIDER_HEIGHT),
                true,
            );
        }
        let control_x = if matches!(&field.kind, SettingsFieldKind::Number(_)) {
            tokens.scale(CONTROL_X)
                + tokens.scale(NUMBER_SLIDER_WIDTH)
                + tokens.scale(NUMBER_EDIT_GAP)
        } else {
            tokens.scale(CONTROL_X)
        };
        let control_width = if matches!(&field.kind, SettingsFieldKind::Number(_)) {
            tokens.scale(NUMBER_EDIT_WIDTH)
        } else {
            tokens.scale(CONTROL_WIDTH)
        };
        let _ = MoveWindow(
            field.control,
            control_x,
            row_y
                + if matches!(&field.kind, SettingsFieldKind::Number(_)) {
                    tokens.scale(SPACE_XS)
                } else {
                    0
                },
            control_width,
            tokens.scale(height),
            true,
        );
    }
    let title_y = tokens.scale(LABEL_X)
        + state.fields.len() as i32 * tokens.scale(ROW_HEIGHT)
        + tokens.scale(PERMISSION_TITLE_GAP);
    let _ = MoveWindow(
        state.permission_title,
        tokens.scale(LABEL_X),
        title_y,
        tokens.scale(PERMISSION_TEXT_WIDTH),
        tokens.scale(LABEL_HEIGHT),
        true,
    );
    let empty_y = title_y + tokens.scale(PERMISSION_ROW_HEIGHT);
    let _ = MoveWindow(
        state.permission_empty,
        tokens.scale(LABEL_X),
        empty_y,
        tokens.scale(PERMISSION_TEXT_WIDTH),
        tokens.scale(LABEL_HEIGHT),
        true,
    );
    for (index, row) in state.permission_rows.iter().enumerate() {
        let row_y = title_y
            + tokens.scale(PERMISSION_ROW_HEIGHT)
            + index as i32 * tokens.scale(PERMISSION_ROW_HEIGHT);
        let _ = MoveWindow(
            row.text,
            tokens.scale(LABEL_X),
            row_y,
            tokens.scale(PERMISSION_TEXT_WIDTH),
            tokens.scale(LABEL_HEIGHT),
            true,
        );
        let button_x =
            tokens.scale(OUTER_WIDTH) - tokens.scale(LABEL_X) - tokens.scale(REVOKE_BUTTON_WIDTH);
        let _ = MoveWindow(
            row.button,
            button_x,
            row_y,
            tokens.scale(REVOKE_BUTTON_WIDTH),
            tokens.scale(BUTTON_HEIGHT),
            true,
        );
    }
    let permission_row_count = state.permission_rows.len().max(1);
    let permission_end = title_y
        + tokens.scale(PERMISSION_ROW_HEIGHT)
        + permission_row_count as i32 * tokens.scale(PERMISSION_ROW_HEIGHT);
    let button_y = permission_end + tokens.scale(BUTTON_GAP);
    let _ = MoveWindow(
        state.save_button,
        tokens.scale(CONTROL_X),
        button_y,
        tokens.scale(BUTTON_WIDTH),
        tokens.scale(BUTTON_HEIGHT),
        true,
    );
    let _ = MoveWindow(
        state.console_button,
        tokens.scale(CONTROL_X) + tokens.scale(BUTTON_WIDTH) + tokens.scale(BUTTON_GAP),
        button_y,
        tokens.scale(BUTTON_WIDTH),
        tokens.scale(BUTTON_HEIGHT),
        true,
    );
    let _ = MoveWindow(
        state.status_label,
        tokens.scale(LABEL_X),
        button_y + tokens.scale(STATUS_OFFSET_Y),
        tokens.scale(STATUS_WIDTH),
        tokens.scale(STATUS_HEIGHT),
        true,
    );
}

/// 销毁旧权限行控件并按最新 grants 重建；段标题与空提示句柄复用。
#[allow(unsafe_code)]
unsafe fn rebuild_permission_rows(
    state: &mut PanelState,
    parent: HWND,
    grants: &[PermissionGrant],
) -> Result<()> {
    let tokens = state.tokens;
    for row in &state.permission_rows {
        let _ = DestroyWindow(row.button);
        let _ = DestroyWindow(row.text);
    }
    state.permission_rows.clear();

    let hinstance = crate::error::map_result(GetModuleHandleW(None))?;
    let title_y = tokens.scale(LABEL_X)
        + state.fields.len() as i32 * tokens.scale(ROW_HEIGHT)
        + tokens.scale(PERMISSION_TITLE_GAP);
    let empty_y = title_y + tokens.scale(PERMISSION_ROW_HEIGHT);
    let _ = MoveWindow(
        state.permission_empty,
        tokens.scale(LABEL_X),
        empty_y,
        tokens.scale(PERMISSION_TEXT_WIDTH),
        tokens.scale(LABEL_HEIGHT),
        true,
    );

    let mut rows = Vec::with_capacity(grants.len());
    for (index, grant) in grants.iter().enumerate() {
        let row_y = title_y
            + tokens.scale(PERMISSION_ROW_HEIGHT)
            + index as i32 * tokens.scale(PERMISSION_ROW_HEIGHT);
        let row_text = format!("{} · {}", grant.plugin_name, grant.capability);
        let text = create_control(
            hinstance.into(),
            w!("STATIC"),
            &row_text,
            WS_CHILD | WS_VISIBLE,
            (
                tokens.scale(LABEL_X),
                row_y,
                tokens.scale(PERMISSION_TEXT_WIDTH),
                tokens.scale(LABEL_HEIGHT),
            ),
            parent,
            0,
        )?;
        let button_x =
            tokens.scale(OUTER_WIDTH) - tokens.scale(LABEL_X) - tokens.scale(REVOKE_BUTTON_WIDTH);
        let button = create_control(
            hinstance.into(),
            w!("BUTTON"),
            &state.strings.revoke_button,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
            (
                button_x,
                row_y,
                tokens.scale(REVOKE_BUTTON_WIDTH),
                tokens.scale(BUTTON_HEIGHT),
            ),
            parent,
            ID_REVOKE_BASE + index as u32,
        )?;
        apply_font(text, state.font);
        apply_font(button, state.font);
        let label = format!("{}：{}", state.strings.revoke_button, grant.capability);
        annotate_accessibility(
            button,
            &label,
            Some(&state.strings.revoke_button),
            Some("Tab"),
        );
        rows.push(PermissionRow {
            plugin_id: grant.plugin_id.clone(),
            capability: grant.capability.clone(),
            text,
            button,
        });
    }
    state.permission_rows = rows;
    let _ = ShowWindow(
        state.permission_empty,
        if grants.is_empty() { SW_SHOW } else { SW_HIDE },
    );
    Ok(())
}

/// `WM_DPICHANGED`：更新 DPI 令牌、重建字体并按系统建议矩形重排面板。
#[allow(unsafe_code)]
unsafe fn relayout_for_dpi(
    hwnd: HWND,
    state: &mut PanelState,
    new_dpi: u32,
    suggested: *const RECT,
) {
    state.tokens.set_dpi(new_dpi);
    if !state.tooltip_hwnd.0.is_null() {
        let _ = SendMessageW(
            state.tooltip_hwnd,
            TTM_SETMAXTIPWIDTH,
            WPARAM(0),
            LPARAM(state.tokens.scale(TOOLTIP_MAX_WIDTH) as isize),
        );
    }
    if let Ok((new_font, _owned)) = create_panel_font(state.tokens.dpi) {
        for field in &state.fields {
            apply_font(field.label, new_font);
            apply_font(field.control, new_font);
        }
        apply_font(state.save_button, new_font);
        apply_font(state.status_label, new_font);
        if state.font_owned {
            let _ = DeleteObject(state.font);
        }
        state.font = new_font;
    }
    if !suggested.is_null() {
        let rc = *suggested;
        let _ = MoveWindow(
            hwnd,
            rc.left,
            rc.top,
            rc.right - rc.left,
            rc.bottom - rc.top,
            true,
        );
    }
    layout_controls(state);
    apply_corner_region(hwnd, state.tokens.scale(CORNER_RADIUS));
    let _ = InvalidateRect(hwnd, None, true);
}

#[allow(unsafe_code)]
unsafe fn control_color_brush(state: *mut PanelState, brush: HBRUSH) -> LRESULT {
    if state.is_null() {
        return LRESULT(0);
    }
    LRESULT(brush.0 as isize)
}

#[allow(unsafe_code)]
unsafe extern "system" fn panel_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PanelState;
    match msg {
        WM_ERASEBKGND => {
            let hdc = HDC(wparam.0 as *mut c_void);
            if !state.is_null() && !hdc.is_invalid() {
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let _ = FillRect(hdc, &rc, (*state).background_brush);
            }
            LRESULT(1)
        }
        WM_CTLCOLORSTATIC => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let ctrl = HWND(lparam.0 as *mut c_void);
            if !state.is_null() && !hdc.is_invalid() {
                let state_ref = &*state;
                let text_color = if ctrl == state_ref.status_label {
                    state_ref.tokens.status_color(state_ref.status_kind)
                } else {
                    state_ref.tokens.text
                };
                let _ = SetTextColor(hdc, text_color);
                let _ = SetBkColor(hdc, state_ref.tokens.background);
                return control_color_brush(state, (*state).background_brush);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORBTN => {
            let hdc = HDC(wparam.0 as *mut c_void);
            let ctrl = HWND(lparam.0 as *mut c_void);
            if !state.is_null() && !hdc.is_invalid() {
                let state_ref = &*state;
                let _ = SetTextColor(hdc, state_ref.tokens.text);
                let hover = state_ref.save_button_hover && ctrl == state_ref.save_button;
                let brush = if hover {
                    state_ref.hover_brush
                } else {
                    state_ref.background_brush
                };
                let _ = SetBkColor(hdc, state_ref.tokens.background);
                return control_color_brush(state, brush);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut c_void);
            if !state.is_null() && !hdc.is_invalid() {
                let state_ref = &*state;
                let _ = SetTextColor(hdc, state_ref.tokens.text);
                let _ = SetBkColor(hdc, state_ref.tokens.surface);
                return control_color_brush(state, (*state).surface_brush);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CTLCOLORLISTBOX => {
            let hdc = HDC(wparam.0 as *mut c_void);
            if !state.is_null() && !hdc.is_invalid() {
                let state_ref = &*state;
                let _ = SetTextColor(hdc, state_ref.tokens.text);
                let _ = SetBkColor(hdc, state_ref.tokens.surface);
                return control_color_brush(state, (*state).surface_brush);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_SIZE => {
            // 最大化 / 还原 / 尺寸变化后重算圆角区域：全屏直角，浮动圆角。
            if !state.is_null() {
                let tokens = (*state).tokens;
                apply_corner_region(hwnd, tokens.scale(CORNER_RADIUS));
            }
            LRESULT(0)
        }
        WM_TIMER if !state.is_null() && wparam.0 == TIMER_PANEL_POPUP => {
            // 弹出淡入：按真实帧间隔推进整窗 alpha，到终点摘表并落定不透明。
            let state_ref = &mut *state;
            let delta = crate::motion::frame_elapsed_ms(&state_ref.popup_frame_ms);
            let running = state_ref.popup.tick(delta);
            let alpha = alpha_u8(state_ref.popup.value());
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
            if !running {
                let _ = KillTimer(hwnd, TIMER_PANEL_POPUP);
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), u8::MAX, LWA_ALPHA);
            }
            LRESULT(0)
        }
        WM_DPICHANGED => {
            if !state.is_null() {
                let new_dpi = (wparam.0 & 0xFFFF) as u32;
                let suggested = lparam.0 as *const RECT;
                relayout_for_dpi(hwnd, &mut *state, new_dpi, suggested);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            if !hdc.is_invalid() {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_HSCROLL => {
            // 滑轨滚动（拖动 / 键盘 / 点击槽位）：位置本身就是合法值，直接同步数字框文本。
            // 这里不写盘、不提交——真正的保存仍由保存按钮或 Enter 统一触发。
            if !state.is_null() {
                sync_number_from_slider(&*state, HWND(lparam.0 as *mut c_void));
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u32;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u16;
            if state.is_null() {
                return LRESULT(0);
            }
            let control = HWND(lparam.0 as *mut c_void);
            // 数字框失焦 = 一次「提交」：把键入文本规范化回填（不改滑轨以外的任何状态）。
            if code == EN_KILLFOCUS_NOTIFY && id == 0 {
                let number_field = (&*state)
                    .fields
                    .iter()
                    .find(|field| field.control == control)
                    .filter(|field| matches!(&field.kind, SettingsFieldKind::Number(_)))
                    .cloned();
                if let Some(field) = number_field {
                    commit_number_field(&mut *state, &field);
                }
                return LRESULT(0);
            }
            let state_ref = &*state;
            if id == ID_SAVE && state_ref.save_button.0 == lparam.0 as *mut c_void {
                submit_state(state);
            } else if id == ID_CONSOLE && state_ref.console_button.0 == lparam.0 as *mut c_void {
                // 只置位请求、唤醒编排层；真正的进程与窗口操作在 shell 侧完成。
                if let Ok(mut guard) = state_ref.console.lock() {
                    *guard = true;
                }
                if !state_ref.owner.0.is_null() {
                    let _ = PostMessageW(state_ref.owner, WM_NULL, WPARAM(0), LPARAM(0));
                }
            } else if id >= ID_REVOKE_BASE {
                let index = (id - ID_REVOKE_BASE) as usize;
                if let Some(row) = state_ref.permission_rows.get(index) {
                    if row.button.0 == lparam.0 as *mut c_void {
                        if let Ok(mut guard) = state_ref.revocation.lock() {
                            *guard = Some((row.plugin_id.clone(), row.capability.clone()));
                        }
                        if !state_ref.owner.0.is_null() {
                            let _ = PostMessageW(state_ref.owner, WM_NULL, WPARAM(0), LPARAM(0));
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // 关闭 = 「关掉这个界面」。窗口本身复用（不重建控件 / 字体 / 画刷，避免闪烁与
            // 句柄抖动），但未提交的编辑与一次性请求一律丢弃：下次打开由 shell 重新灌入
            // 持久值，用户视角等价于「每次都是全新一份」。
            if !state.is_null() {
                discard_transient(&*state);
                stop_panel_popup(&mut *state);
            }
            let _ = KillTimer(hwnd, TIMER_PANEL_POPUP);
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            if !state.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                let state = Box::from_raw(state);
                // 销毁前恢复按钮原窗口过程，避免子类过程在按钮释放后被回调。
                if !state.save_button.0.is_null() {
                    if let Some(proc) = state.save_button_orig_proc {
                        SetWindowLongPtrW(state.save_button, GWLP_WNDPROC, proc as usize as isize);
                    }
                }
                if !state.tooltip_hwnd.0.is_null() {
                    let _ = DestroyWindow(state.tooltip_hwnd);
                }
                if state.font_owned {
                    let _ = DeleteObject(state.font);
                }
                let _ = DeleteObject(state.background_brush);
                let _ = DeleteObject(state.surface_brush);
                let _ = DeleteObject(state.hover_brush);
                drop(state);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 字段的 Tooltip / 读屏说明：标签 + 快捷键后缀；数值字段再追加取值范围与步长。
fn field_tooltip_text(strings: &SettingsPanelStrings, field: &PanelField) -> String {
    let base = format!("{}{}", field.label_text, strings.field_tooltip_suffix);
    let SettingsFieldKind::Number(spec) = &field.kind else {
        return base;
    };
    let (min, max, step) = spec.range_parts();
    let mut hint = strings
        .number_tooltip
        .replace("{min}", &min)
        .replace("{max}", &max)
        .replace("{step}", &step);
    if let Some(unit) = spec.unit.as_deref() {
        hint = hint.replace("{unit}", unit);
    }
    format!("{base} {hint}")
}

/// 按当前控制台可见性重写「打开 / 隐藏命令行」按钮的文字、读屏名称与 Tooltip。
#[allow(unsafe_code)]
unsafe fn apply_console_label(state: &PanelState) {
    // SAFETY: 控件句柄随面板存活；本函数由 UI 线程在面板未销毁时调用。
    unsafe {
        let text = if state.console_visible {
            &state.strings.console_hide_button
        } else {
            &state.strings.console_show_button
        };
        write_control_text(state.console_button, text);
        annotate_accessibility(
            state.console_button,
            text,
            Some(&state.strings.console_tooltip),
            Some("Tab"),
        );
    }
}

/// 为控件挂接 Tooltip 快捷键提示；`buffers` 持有 Tooltip 文本缓冲区直到面板销毁。
#[allow(unsafe_code)]
unsafe fn add_tooltip(
    tooltip: HWND,
    owner: HWND,
    control: HWND,
    text: &str,
    buffers: &mut Vec<Box<[u16]>>,
) {
    if tooltip.0.is_null() || control.0.is_null() {
        return;
    }
    let buffer: Box<[u16]> = wide(text).into_boxed_slice();
    let ptr = buffer.as_ptr() as *mut u16;
    buffers.push(buffer);
    let mut info = TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd: owner,
        uId: control.0 as usize,
        lpszText: PWSTR(ptr),
        ..Default::default()
    };
    let _ = SendMessageW(
        tooltip,
        TTM_ADDTOOLW,
        WPARAM(0),
        LPARAM(&mut info as *mut TTTOOLINFOW as isize),
    );
}

/// 更新已挂接 Tooltip 的提示文本；`buffers` 持有新文本缓冲直到面板销毁。
#[allow(unsafe_code)]
unsafe fn update_tooltip_text(
    tooltip: HWND,
    owner: HWND,
    control: HWND,
    text: &str,
    buffers: &mut Vec<Box<[u16]>>,
) {
    if tooltip.0.is_null() || control.0.is_null() {
        return;
    }
    let buffer: Box<[u16]> = wide(text).into_boxed_slice();
    let ptr = buffer.as_ptr() as *mut u16;
    buffers.push(buffer);
    let mut info = TTTOOLINFOW {
        cbSize: std::mem::size_of::<TTTOOLINFOW>() as u32,
        uFlags: TTF_IDISHWND | TTF_SUBCLASS,
        hwnd: owner,
        uId: control.0 as usize,
        lpszText: PWSTR(ptr),
        ..Default::default()
    };
    let _ = SendMessageW(
        tooltip,
        TTM_UPDATETIPTEXTW,
        WPARAM(0),
        LPARAM(&mut info as *mut TTTOOLINFOW as isize),
    );
}

/// 通过 MSAA 动态注记设置控件的读屏名称、说明与快捷键提示（best-effort）。
#[allow(unsafe_code)]
unsafe fn annotate_accessibility(
    hwnd: HWND,
    name: &str,
    description: Option<&str>,
    shortcut: Option<&str>,
) {
    if hwnd.0.is_null() {
        return;
    }
    let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let com_initialized = init.is_ok();
    let services: std::result::Result<IAccPropServices, windows::core::Error> = CoCreateInstance(
        &CLSID_AccPropServices,
        None::<&windows::core::IUnknown>,
        CLSCTX_INPROC_SERVER,
    );
    if let Ok(services) = services {
        let object_id = OBJID_CLIENT.0 as u32;
        let name_wide = wide(name);
        let _ = services.SetHwndPropStr(
            hwnd,
            object_id,
            0,
            PROPID_ACC_NAME,
            PCWSTR(name_wide.as_ptr()),
        );
        if let Some(description) = description {
            let description_wide = wide(description);
            let _ = services.SetHwndPropStr(
                hwnd,
                object_id,
                0,
                PROPID_ACC_DESCRIPTION,
                PCWSTR(description_wide.as_ptr()),
            );
        }
        if let Some(shortcut) = shortcut {
            let shortcut_wide = wide(shortcut);
            let _ = services.SetHwndPropStr(
                hwnd,
                object_id,
                0,
                PROPID_ACC_KEYBOARDSHORTCUT,
                PCWSTR(shortcut_wide.as_ptr()),
            );
        }
    }
    if com_initialized {
        CoUninitialize();
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::Win32Window;
    use deskmat_core::types::Rect;
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;

    fn test_strings() -> SettingsPanelStrings {
        SettingsPanelStrings {
            title: "DeskMat 设置测试".to_string(),
            save_button: "保存".to_string(),
            saving_status: "正在保存…".to_string(),
            bool_checked_text: "启用".to_string(),
            field_tooltip_suffix: "（Tab 切换焦点，Enter 保存，Esc 关闭）".to_string(),
            save_tooltip: "保存设置（Enter）".to_string(),
            panel_description: "设置面板：Tab 或 Shift+Tab 切换控件，Enter 保存，Esc 关闭"
                .to_string(),
            permissions_title: "已授予的权限".to_string(),
            revoke_button: "撤销".to_string(),
            permissions_empty: "暂无已授予的权限".to_string(),
            console_show_button: "打开命令行".to_string(),
            console_hide_button: "隐藏命令行".to_string(),
            console_tooltip: "按配置的命令行程序打开控制台，再点一次隐藏（不结束进程）".to_string(),
            number_tooltip: "范围 {min}–{max}，步长 {step}".to_string(),
            number_invalid: "数值需在 {min}–{max} 之间（{error}）".to_string(),
        }
    }

    #[test]
    #[allow(unsafe_code)]
    fn panel_is_standalone_window_centered_on_work_area() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GWLP_HWNDPARENT, GWL_EXSTYLE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        };

        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create(
            "设置面板独立窗口 Owner",
            Rect::new(0, 0, 48, 100),
            &Theme::DARK,
        )?;
        let strings = test_strings();
        let panel = SettingsPanel::create(owner.hwnd(), &strings, &[], &[], &[], Theme::DARK)?;
        let hwnd = panel.hwnd();
        assert!(!hwnd.0.is_null());

        // 无 owner：面板不会跟着主栏滑动，也不会被主栏永远抬高在别人之上。
        let owner_handle = unsafe { GetWindowLongPtrW(hwnd, GWLP_HWNDPARENT) };
        assert_eq!(owner_handle, 0, "设置面板不应挂在主栏窗口下");

        // 普通应用窗口：进任务栏与 Alt+Tab，而不是不进任务栏的工具窗口。
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        assert_ne!(ex_style & WS_EX_APPWINDOW.0, 0, "设置面板应为普通应用窗口");
        assert_eq!(ex_style & WS_EX_TOOLWINDOW.0, 0, "设置面板不应是工具窗口");

        // 居中于工作区（不是贴右缘压住别人的窗口）。
        let mut rect = RECT::default();
        crate::error::map_result(unsafe { GetWindowRect(hwnd, &mut rect) })?;
        let work = crate::dpi::work_area()?;
        let panel_cx = (rect.left + rect.right) / 2;
        let panel_cy = (rect.top + rect.bottom) / 2;
        let work_cx = work.x + work.w / 2;
        let work_cy = work.y + work.h / 2;
        assert!(
            (panel_cx - work_cx).abs() <= 2,
            "面板应横向居中于工作区：面板中心 {panel_cx}，工作区中心 {work_cx}"
        );
        assert!(
            (panel_cy - work_cy).abs() <= 2,
            "面板应纵向居中于工作区：面板中心 {panel_cy}，工作区中心 {work_cy}"
        );
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn panel_pops_in_with_frame_by_frame_alpha() -> Result<()> {
        use windows::Win32::UI::WindowsAndMessaging::{
            GetLayeredWindowAttributes, GWL_EXSTYLE, WS_EX_LAYERED,
        };

        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner =
            Win32Window::create("面板淡入测试 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let strings = test_strings();
        let panel = SettingsPanel::create(owner.hwnd(), &strings, &[], &[], &[], Theme::DARK)?;
        let hwnd = panel.hwnd();

        // 淡入靠分层窗口的整窗 alpha，先确认窗口确实是 layered。
        let ex_style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
        assert_ne!(ex_style & WS_EX_LAYERED.0, 0, "弹出淡入需要 WS_EX_LAYERED");

        let read_alpha = || -> u8 {
            let mut alpha: u8 = 255;
            let mut flags =
                windows::Win32::UI::WindowsAndMessaging::LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            let _ = unsafe {
                GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags))
            };
            alpha
        };
        let animated = unsafe {
            let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PanelState;
            !state.is_null() && (*state).animations
        };

        panel.show();
        let first = read_alpha();
        if animated {
            assert_eq!(first, 0, "淡入首帧必须全透明（不能先闪一帧满色）");
            // 手动喂 WM_TIMER 逐帧推进；帧间隔取自真实时间，所以每帧之间要真等一会儿。
            let mut last = first;
            let mut risen = false;
            for _ in 0..24 {
                std::thread::sleep(std::time::Duration::from_millis(17));
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                        hwnd,
                        WM_TIMER,
                        WPARAM(TIMER_PANEL_POPUP),
                        LPARAM(0),
                    );
                }
                let now = read_alpha();
                if now > last {
                    risen = true;
                }
                assert!(now >= last, "alpha 必须单调上升：{last} → {now}");
                last = now;
                if now == u8::MAX {
                    break;
                }
            }
            assert!(risen, "淡入过程中 alpha 应有中间帧");
            assert_eq!(last, u8::MAX, "淡入结束应落到完全不透明");
        } else {
            assert_eq!(first, u8::MAX, "关闭系统动画时应一步到位");
        }
        panel.hide();
        Ok(())
    }

    #[test]
    fn panel_round_trips_enum_bool_and_text_values() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner =
            Win32Window::create("设置面板测试 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let fields = vec![
            SettingsField {
                key: "theme".to_string(),
                label: "主题".to_string(),
                kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
                option_labels: vec!["深色".to_string(), "浅色".to_string()],
            },
            SettingsField {
                key: "enabled".to_string(),
                label: "启用".to_string(),
                kind: SettingsFieldKind::Bool,
                option_labels: Vec::new(),
            },
            SettingsField {
                key: "opacity".to_string(),
                label: "不透明度".to_string(),
                kind: SettingsFieldKind::Text,
                option_labels: Vec::new(),
            },
        ];
        let initial = vec![
            ("theme".to_string(), "dark".to_string()),
            ("enabled".to_string(), "true".to_string()),
            ("opacity".to_string(), "0.8".to_string()),
        ];
        let strings = test_strings();
        let panel =
            SettingsPanel::create(owner.hwnd(), &strings, &fields, &initial, &[], Theme::DARK)?;
        assert!(!panel.hwnd().0.is_null());

        panel.sync_values(&[
            ("theme".to_string(), "light".to_string()),
            ("enabled".to_string(), "false".to_string()),
            ("opacity".to_string(), "0.5".to_string()),
        ]);
        panel.submit_current_values();
        let submitted = panel.take_submission().unwrap_or_default();
        assert_eq!(
            submitted,
            vec![
                ("theme".to_string(), "light".to_string()),
                ("enabled".to_string(), "false".to_string()),
                ("opacity".to_string(), "0.5".to_string()),
            ]
        );
        assert!(panel.take_submission().is_none(), "提交值应被一次性取走");
        panel.hide();
        panel.set_status("已保存", PanelStatusKind::Success);
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn number_field_slider_and_edit_stay_in_sync() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create("数值字段 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let spec = NumberSpec::from_range(0.0, 1.0, false)
            .ok_or_else(|| Error::InvalidState("0..1 应能派生数值规格".into()))?;
        let fields = vec![SettingsField {
            key: "opacity".to_string(),
            label: "不透明度".to_string(),
            kind: SettingsFieldKind::Number(spec),
            option_labels: Vec::new(),
        }];
        let initial = vec![("opacity".to_string(), "0.8".to_string())];
        let strings = test_strings();
        let panel =
            SettingsPanel::create(owner.hwnd(), &strings, &fields, &initial, &[], Theme::DARK)?;

        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!state.is_null());
            let field = (&(*state).fields)[0].clone();
            assert!(!field.slider.0.is_null(), "数值字段应建滑轨");
            // 初始值灌进两个控件：滑轨落到第 80 格，数字框是规范文本。
            assert_eq!(slider_position(&field), 80, "0.8 应落在第 80 格");
            assert_eq!(read_control_text(field.control), "0.8");

            // 滑轨滚动：位置直接同步成数字框文本（拖动中不提交）。
            set_slider_position(&field, 25);
            SendMessageW(
                panel.hwnd(),
                WM_HSCROLL,
                WPARAM(0),
                LPARAM(field.slider.0 as isize),
            );
            assert_eq!(read_control_text(field.control), "0.25");

            // 键入越界值 + 失焦：夹到边界，不阻塞保存。
            write_control_text(field.control, "7");
            SendMessageW(
                panel.hwnd(),
                WM_COMMAND,
                WPARAM((EN_KILLFOCUS_NOTIFY as usize) << 16),
                LPARAM(field.control.0 as isize),
            );
            assert_eq!(read_control_text(field.control), "1");

            // 键入乱码 + 失焦：回退到滑轨承载的上一个有效值。
            set_slider_position(&field, 40);
            write_control_text(field.control, "abc");
            SendMessageW(
                panel.hwnd(),
                WM_COMMAND,
                WPARAM((EN_KILLFOCUS_NOTIFY as usize) << 16),
                LPARAM(field.control.0 as isize),
            );
            assert_eq!(read_control_text(field.control), "0.4");
            // 非法输入在状态栏留了提示，且是错误色。
            assert_eq!((*state).status_kind, PanelStatusKind::Error);
        }

        // 交出去的是规范文本（能直接过 schema 校验）。
        panel.submit_current_values();
        let submitted = panel.take_submission().unwrap_or_default();
        assert_eq!(submitted, vec![("opacity".to_string(), "0.4".to_string())]);
        panel.hide();
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn permission_grants_render_rows_and_revoke_via_command() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create("权限段 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let grants = vec![
            PermissionGrant {
                plugin_id: "clock".to_string(),
                plugin_name: "时钟".to_string(),
                capability: "notify".to_string(),
            },
            PermissionGrant {
                plugin_id: "weather".to_string(),
                plugin_name: "天气".to_string(),
                capability: "badge".to_string(),
            },
        ];
        let strings = test_strings();
        let panel = SettingsPanel::create(owner.hwnd(), &strings, &[], &[], &grants, Theme::DARK)?;

        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!state.is_null());
            let state_ref = &*state;
            assert_eq!(state_ref.permission_rows.len(), 2, "应渲染两条权限行");
            let first = &state_ref.permission_rows[0];
            assert_eq!(first.plugin_id, "clock");
            assert_eq!(first.capability, "notify");
            let text = read_control_text(first.text);
            assert!(
                text.contains("时钟") && text.contains("notify"),
                "行文本应含插件名与能力: {text}"
            );

            // 模拟点击第一行撤销按钮：WM_COMMAND 低字为撤销按钮 ID，lparam 为按钮句柄。
            SendMessageW(
                panel.hwnd(),
                WM_COMMAND,
                WPARAM(ID_REVOKE_BASE as usize),
                LPARAM(first.button.0 as isize),
            );
        }
        assert_eq!(
            panel.take_revocation(),
            Some(("clock".to_string(), "notify".to_string())),
            "撤销按钮应把插件 / 能力写入待撤销槽"
        );
        assert!(panel.take_revocation().is_none(), "撤销请求应被一次性取走");

        // 刷新为空列表：权限行清空，空提示可见。
        panel.sync_grants(&[]);
        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!state.is_null());
            let state_ref = &*state;
            assert_eq!(state_ref.permission_rows.len(), 0, "刷新后权限行应清空");
            let empty_text = read_control_text(state_ref.permission_empty);
            assert!(!empty_text.is_empty(), "空提示文案应已写入");
        }
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn console_button_reports_one_shot_request_and_follows_visibility() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner =
            Win32Window::create("命令行按钮 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let strings = test_strings();
        let fields = vec![SettingsField {
            key: "enabled".to_string(),
            label: "启用".to_string(),
            kind: SettingsFieldKind::Bool,
            option_labels: Vec::new(),
        }];
        let panel = SettingsPanel::create(
            owner.hwnd(),
            &strings,
            &fields,
            &[("enabled".to_string(), "true".to_string())],
            &[],
            Theme::DARK,
        )?;

        // 初始态：控制台未显示，按钮文字是「打开命令行」。
        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!state.is_null());
            let button = (*state).console_button;
            assert!(!button.0.is_null(), "面板必须带命令行按钮");
            assert_eq!(read_control_text(button), strings.console_show_button);

            // 模拟点击：WM_COMMAND 低字为命令行按钮 ID，lparam 为按钮句柄。
            SendMessageW(
                panel.hwnd(),
                WM_COMMAND,
                WPARAM(ID_CONSOLE as usize),
                LPARAM(button.0 as isize),
            );
        }
        assert_eq!(
            panel.take_console_request(),
            Some(true),
            "点击应写入一次性开关请求"
        );
        assert!(
            panel.take_console_request().is_none(),
            "开关请求应被一次性取走"
        );

        // 控制台显示后按钮改为「隐藏命令行」，隐藏回来再切回「打开命令行」。
        panel.sync_console_visible(true);
        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert_eq!(
                read_control_text((*state).console_button),
                strings.console_hide_button
            );
        }
        panel.sync_console_visible(false);
        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert_eq!(
                read_control_text((*state).console_button),
                strings.console_show_button
            );
        }
        Ok(())
    }

    #[test]
    fn tokens_follow_theme_and_dpi_scale() {
        let light = PanelTokens::for_theme(Theme::new(ThemeMode::Light, 0x11_22_33), 144);
        let dark = PanelTokens::for_theme(Theme::new(ThemeMode::Dark, 0x11_22_33), 96);

        assert_ne!(light.background, dark.background, "深浅主题背景令牌应不同");
        assert_eq!(
            light.accent,
            COLORREF(0x0033_2211),
            "强调色需转换为 COLORREF"
        );
        assert_eq!(
            light.scale(ROW_HEIGHT),
            57,
            "144 DPI 下 38px 行高应缩放为 57px"
        );
        assert_eq!(dark.scale(ROW_HEIGHT), ROW_HEIGHT);
        assert_ne!(
            light.status_color(PanelStatusKind::Success),
            light.status_color(PanelStatusKind::Error),
            "成功与错误状态颜色必须可区分"
        );
        assert_ne!(
            dark.status_color(PanelStatusKind::Success),
            dark.status_color(PanelStatusKind::Error),
            "深色主题下成功与错误状态颜色也必须可区分"
        );
        assert_ne!(
            light.status_color(PanelStatusKind::Error),
            light.status_color(PanelStatusKind::Neutral)
        );
    }

    #[test]
    fn corner_radius_scales_with_dpi() {
        let base = PanelTokens::for_theme(Theme::new(ThemeMode::Light, 0x11_22_33), 96);
        let hi_dpi = PanelTokens::for_theme(Theme::new(ThemeMode::Light, 0x11_22_33), 144);
        assert_eq!(base.scale(CORNER_RADIUS), 8);
        assert_eq!(
            hi_dpi.scale(CORNER_RADIUS),
            12,
            "144 DPI 下圆角半径按比例放大"
        );
    }

    #[test]
    fn hover_tokens_distinguish_states_and_motion_durations_are_reasonable() {
        let light = PanelTokens::for_theme(Theme::new(ThemeMode::Light, 0x11_22_33), 96);
        let dark = PanelTokens::for_theme(Theme::new(ThemeMode::Dark, 0x11_22_33), 96);
        let contrast =
            PanelTokens::for_theme(Theme::with_contrast(ThemeMode::Light, 0x0078D4, true), 96);

        assert_ne!(light.hover, dark.hover, "深浅主题悬停背景应不同");
        assert_ne!(
            light.hover, light.background,
            "浅色主题悬停背景应区别于面板背景"
        );
        assert_ne!(
            dark.hover, dark.background,
            "深色主题悬停背景应区别于面板背景"
        );
        assert_ne!(
            contrast.hover, contrast.background,
            "高对比主题悬停背景仍须与纯黑底区分"
        );

        // 三态悬停背景固定为灰度令牌（COLORREF 0x00BBGGRR），替代目视像素比对：
        // 浅 #E5E5E5、深 #2D2D2D、高对比 #1A1A1A。
        assert_eq!(light.hover.0, 0x00E5_E5E5, "浅色 hover 应为 #E5E5E5");
        assert_eq!(dark.hover.0, 0x002D_2D2D, "深色 hover 应为 #2D2D2D");
        assert_eq!(contrast.hover.0, 0x001A_1A1A, "高对比 hover 应为 #1A1A1A");

        // 动效时长令牌由 `deskmat_core::animation` 统一持有（那边有范围与单调性测试），
        // 面板只消费它，不再在本文件里重复断言。
    }

    #[test]
    fn high_contrast_panel_uses_solid_black_and_high_saturation() {
        let contrast =
            PanelTokens::for_theme(Theme::with_contrast(ThemeMode::Light, 0x0078D4, true), 96);
        assert_eq!(contrast.background, COLORREF(0x0000_0000));
        assert_eq!(contrast.surface, COLORREF(0x0000_0000));
        assert_eq!(contrast.text, COLORREF(0x00FF_FFFF));
        assert_eq!(contrast.accent, rgb_to_colorref(0x00FF_D900));
        assert_eq!(contrast.success, rgb_to_colorref(0x007C_FF7C));
        assert_eq!(contrast.error, rgb_to_colorref(0x00FF_5C5C));
        // HC 下成功与错误仍须可区分。
        assert_ne!(contrast.success, contrast.error);
    }

    #[test]
    #[allow(unsafe_code)]
    fn apply_strings_reapplies_labels_options_and_keeps_selection() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create("语言重注 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let fields = vec![SettingsField {
            key: "theme".to_string(),
            label: "主题".to_string(),
            kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
            option_labels: vec!["深色".to_string(), "浅色".to_string()],
        }];
        let initial = vec![("theme".to_string(), "light".to_string())];
        let strings = test_strings();
        let panel =
            SettingsPanel::create(owner.hwnd(), &strings, &fields, &initial, &[], Theme::DARK)?;

        let en_fields = vec![SettingsField {
            key: "theme".to_string(),
            label: "Interface theme".to_string(),
            kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
            option_labels: vec!["Dark".to_string(), "Light".to_string()],
        }];
        let en_strings = SettingsPanelStrings {
            title: "DeskMat Settings".to_string(),
            save_button: "Save".to_string(),
            saving_status: "Saving…".to_string(),
            bool_checked_text: "Enabled".to_string(),
            field_tooltip_suffix: " (Tab to move focus, Enter to save, Esc to close)".to_string(),
            save_tooltip: "Save settings (Enter)".to_string(),
            panel_description: "Settings panel: Tab or Shift+Tab to move between controls"
                .to_string(),
            permissions_title: "Authorized permissions".to_string(),
            revoke_button: "Revoke".to_string(),
            permissions_empty: "No permissions granted".to_string(),
            console_show_button: "Open command line".to_string(),
            console_hide_button: "Hide command line".to_string(),
            console_tooltip: "Open a console with the configured shell; click again to hide it"
                .to_string(),
            number_tooltip: "Range {min}–{max}, step {step}".to_string(),
            number_invalid: "Value must be between {min} and {max} ({error})".to_string(),
        };
        panel.apply_strings(&en_strings, &en_fields);

        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!state.is_null());
            let fields = &(*state).fields;
            let field = &fields[0];
            // 重注选项后应保留原选中值（light = index 1）。
            let selected = SendMessageW(field.control, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
            assert_eq!(selected, 1, "重注选项后应保留原选中值");
            assert_eq!(
                read_control_text(field.label),
                "Interface theme",
                "字段标签应随新语言重注"
            );
            assert_eq!(
                read_control_text((*state).save_button),
                "Save",
                "保存按钮文案应重注"
            );
            assert_eq!(
                read_control_text(panel.hwnd()),
                "DeskMat Settings",
                "窗口标题应重注"
            );
        }
        panel.hide();
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn apply_theme_recomputes_panel_tokens_and_brush() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner =
            Win32Window::create("面板主题刷新 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let fields = vec![SettingsField {
            key: "theme".to_string(),
            label: "主题".to_string(),
            kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
            option_labels: vec!["深色".to_string(), "浅色".to_string()],
        }];
        let initial = vec![("theme".to_string(), "dark".to_string())];
        let strings = test_strings();
        let panel =
            SettingsPanel::create(owner.hwnd(), &strings, &fields, &initial, &[], Theme::DARK)?;

        // 深色面板切到浅色后，面板背景与文字令牌应更新为浅色令牌，画刷一并重建。
        panel.apply_theme(&Theme::new(ThemeMode::Light, 0x0078D4))?;
        unsafe {
            let state = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!state.is_null());
            assert_eq!((*state).tokens.background, COLORREF(0x00F3_F3F3));
            assert_eq!((*state).tokens.text, COLORREF(0x0020_2020));
        }
        panel.hide();
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn panel_attaches_corner_region_when_not_maximized() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create("圆角区域 Owner", Rect::new(0, 0, 48, 100), &Theme::DARK)?;
        let fields = vec![SettingsField {
            key: "theme".to_string(),
            label: "主题".to_string(),
            kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
            option_labels: vec!["深色".to_string(), "浅色".to_string()],
        }];
        let initial = vec![("theme".to_string(), "dark".to_string())];
        let strings = test_strings();
        let panel =
            SettingsPanel::create(owner.hwnd(), &strings, &fields, &initial, &[], Theme::DARK)?;

        unsafe {
            assert!(
                !IsZoomed(panel.hwnd()).as_bool(),
                "测试环境面板应为非最大化"
            );
            let mut window_rc = RECT::default();
            let _ = GetWindowRect(panel.hwnd(), &mut window_rc);
            let mut region_rc = RECT::default();
            windows::Win32::Graphics::Gdi::GetWindowRgnBox(panel.hwnd(), &mut region_rc);
            // 圆角区域相对窗口坐标；GDI 区域不含右/下边线，外接盒宽高与窗口容差 1px。
            let region_w = region_rc.right - region_rc.left;
            let region_h = region_rc.bottom - region_rc.top;
            let window_w = window_rc.right - window_rc.left;
            let window_h = window_rc.bottom - window_rc.top;
            assert!((region_w - window_w).abs() <= 1, "区域宽应与窗口一致");
            assert!((region_h - window_h).abs() <= 1, "区域高应与窗口一致");
        }
        panel.hide();
        Ok(())
    }

    #[test]
    fn tab_order_cycles_fields_then_save_button() {
        // 3 个字段 + 1 个保存按钮 = 4 个 Tab 停靠点。
        assert_eq!(next_tab_index(None, 4, false), Some(0));
        assert_eq!(next_tab_index(Some(0), 4, false), Some(1));
        assert_eq!(next_tab_index(Some(2), 4, false), Some(3));
        assert_eq!(next_tab_index(Some(3), 4, false), Some(0));

        assert_eq!(next_tab_index(None, 4, true), Some(3));
        assert_eq!(next_tab_index(Some(0), 4, true), Some(3));
        assert_eq!(next_tab_index(Some(3), 4, true), Some(2));
        assert_eq!(next_tab_index(Some(0), 0, false), None);
    }

    #[test]
    #[allow(unsafe_code)]
    fn closing_panel_discards_unsubmitted_edits() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create(
            "设置面板关闭语义 Owner",
            Rect::new(0, 0, 48, 100),
            &Theme::DARK,
        )?;
        let fields = vec![SettingsField {
            key: "theme".to_string(),
            label: "主题".to_string(),
            kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
            option_labels: vec!["深色".to_string(), "浅色".to_string()],
        }];
        let initial = vec![("theme".to_string(), "light".to_string())];
        let strings = test_strings();
        let panel =
            SettingsPanel::create(owner.hwnd(), &strings, &fields, &initial, &[], Theme::DARK)?;
        // SAFETY: 面板句柄有效，仅在本测试线程展示窗口，不抢前台焦点。
        unsafe {
            let _ = ShowWindow(panel.hwnd(), SW_SHOW);
        }

        // 造出「按了保存但 shell 还没取走」的提交，以及一次待处理的命令行请求。
        panel.submit_current_values();
        assert!(panel.take_submission().is_some(), "前提：提交槽确实有值");
        panel.submit_current_values();
        panel.request_console();

        // 用户点 X：窗口复用可以，但半成品状态必须丢掉。
        // SAFETY: 面板句柄有效，WM_CLOSE 由面板自己的窗口过程处理。
        unsafe {
            let _ = SendMessageW(panel.hwnd(), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        assert!(
            panel.take_submission().is_none(),
            "关闭后未提交的编辑应被丢弃"
        );
        assert!(
            panel.take_console_request().is_none(),
            "关闭后待处理的命令行请求应被丢弃"
        );
        // SAFETY: 仅查询可见性。
        assert!(
            !unsafe { IsWindowVisible(panel.hwnd()).as_bool() },
            "关闭应隐藏窗口"
        );

        // Esc 与关闭等价。
        panel.show();
        panel.request_console();
        let escape = MSG {
            hwnd: panel.hwnd(),
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_ESCAPE.0 as usize),
            ..Default::default()
        };
        assert!(panel.handle_key_message(&escape), "Esc 应被面板消费");
        assert!(
            panel.take_console_request().is_none(),
            "Esc 关闭后待处理的请求应被丢弃"
        );

        // 再打开（窗口复用）时是全新一份：没有残留提交。
        panel.show();
        panel.submit_current_values();
        assert!(
            panel.take_submission().is_some(),
            "重新打开后应能正常产出新提交"
        );
        Ok(())
    }

    #[test]
    #[allow(unsafe_code)]
    fn escape_hides_panel_and_enter_submits() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create(
            "设置面板键盘测试 Owner",
            Rect::new(0, 0, 48, 100),
            &Theme::DARK,
        )?;
        let fields = vec![SettingsField {
            key: "theme".to_string(),
            label: "主题".to_string(),
            kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
            option_labels: vec!["深色".to_string(), "浅色".to_string()],
        }];
        let initial = vec![("theme".to_string(), "light".to_string())];
        let strings = test_strings();
        let panel =
            SettingsPanel::create(owner.hwnd(), &strings, &fields, &initial, &[], Theme::DARK)?;
        // SAFETY: 面板窗口句柄有效且仅在本测试线程展示窗口，不抢占前台焦点。
        unsafe {
            let _ = ShowWindow(panel.hwnd(), SW_SHOW);
        }

        let escape = MSG {
            hwnd: panel.hwnd(),
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_ESCAPE.0 as usize),
            ..Default::default()
        };
        assert!(panel.handle_key_message(&escape), "Esc 应被面板消费");
        // SAFETY: 窗口句柄有效，仅查询可见性。
        assert!(
            !unsafe { IsWindowVisible(panel.hwnd()).as_bool() },
            "Esc 应隐藏面板"
        );

        let enter = MSG {
            hwnd: panel.hwnd(),
            message: WM_KEYDOWN,
            wParam: WPARAM(VK_RETURN.0 as usize),
            ..Default::default()
        };
        assert!(panel.handle_key_message(&enter), "Enter 应被面板消费");
        assert_eq!(
            panel.take_submission(),
            Some(vec![("theme".to_string(), "light".to_string())])
        );
        Ok(())
    }

    #[allow(unsafe_code)]
    fn accessible_name(hwnd: HWND) -> Option<String> {
        use windows::core::{Interface, VARIANT};
        use windows::Win32::UI::Accessibility::{AccessibleObjectFromWindow, IAccessible};

        // SAFETY: hwnd 为有效控件句柄；COM 已在调用线程初始化，返回接口由局部变量持有。
        unsafe {
            let mut accessible: Option<IAccessible> = None;
            AccessibleObjectFromWindow(
                hwnd,
                OBJID_CLIENT.0 as u32,
                &IAccessible::IID,
                &mut accessible as *mut _ as *mut *mut c_void,
            )
            .ok()?;
            let accessible = accessible?;
            let child = VARIANT::default();
            Some(accessible.get_accName(&child).ok()?.to_string())
        }
    }

    #[test]
    #[allow(unsafe_code)]
    fn panel_exposes_accessibility_names_tooltips_and_status_colors() -> Result<()> {
        let _guard = crate::UI_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owner = Win32Window::create(
            "设置面板无障碍测试 Owner",
            Rect::new(0, 0, 48, 100),
            &Theme::DARK,
        )?;
        let fields = vec![
            SettingsField {
                key: "theme".to_string(),
                label: "界面主题".to_string(),
                kind: SettingsFieldKind::Enum(vec!["dark".to_string(), "light".to_string()]),
                option_labels: vec!["深色".to_string(), "浅色".to_string()],
            },
            SettingsField {
                key: "enabled".to_string(),
                label: "启用开关".to_string(),
                kind: SettingsFieldKind::Bool,
                option_labels: Vec::new(),
            },
        ];
        let strings = test_strings();
        let panel = SettingsPanel::create(owner.hwnd(), &strings, &fields, &[], &[], Theme::DARK)?;

        // SAFETY: 面板窗口有效且 state 在 Drop 前由 GWLP_USERDATA 持有。
        let state = unsafe {
            let ptr = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!ptr.is_null());
            &*ptr
        };
        assert!(
            !state.tooltip_hwnd.0.is_null(),
            "面板应创建 Tooltip 控件承载快捷键提示"
        );
        let tooltip_texts: Vec<String> = state
            ._tooltip_texts
            .iter()
            .map(|buffer| String::from_utf16_lossy(&buffer[..buffer.len().saturating_sub(1)]))
            .collect();
        assert!(
            tooltip_texts.iter().any(|text| text.contains("界面主题")
                && text.contains("Enter")
                && text.contains("Esc")),
            "字段 Tooltip 应包含快捷键提示: {tooltip_texts:?}"
        );
        assert!(
            tooltip_texts
                .iter()
                .any(|text| text.contains("保存设置（Enter）")),
            "保存按钮 Tooltip 应显示 Enter 快捷键: {tooltip_texts:?}"
        );

        let field_control = state.fields[0].control;
        assert_eq!(
            accessible_name(field_control).as_deref(),
            Some("界面主题"),
            "字段控件读屏名称应为字段标签"
        );
        assert_eq!(
            accessible_name(state.save_button).as_deref(),
            Some("保存"),
            "保存按钮读屏名称应为按钮文案"
        );
        assert_eq!(
            accessible_name(panel.hwnd()).as_deref(),
            Some(strings.title.as_str()),
            "面板读屏名称应为面板标题"
        );

        let tokens = state.tokens;
        assert_ne!(
            tokens.status_color(PanelStatusKind::Success),
            tokens.status_color(PanelStatusKind::Error)
        );
        panel.set_status("保存失败：示例错误", PanelStatusKind::Error);
        panel.set_status("已保存 3 项，已通知插件", PanelStatusKind::Success);
        // SAFETY: 状态更新后读取同一有效面板状态。
        let state_after = unsafe {
            let ptr = GetWindowLongPtrW(panel.hwnd(), GWLP_USERDATA) as *mut PanelState;
            assert!(!ptr.is_null());
            &*ptr
        };
        assert_eq!(state_after.status_kind, PanelStatusKind::Success);
        Ok(())
    }
}
