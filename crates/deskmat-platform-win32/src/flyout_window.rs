//! 悬停浮层窗口（名称 / 状态 / 动作提示）。
//!
//! 视图模型与矩形由 [`deskmat_core::flyout`] 给出，本模块只负责：
//! 建一个**不抢焦点、不进任务栏**的置顶小窗，按实测文本宽度落尺寸，落像素画三行字。
//!
//! 窗口类名 `DeskMatFlyoutWindow`（验收脚本按此名找窗），样式
//! `WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST` + `WS_POPUP`：
//! 悬停只发生在栏上，浮层出现时不能把用户当前窗口的焦点抢走。

use deskmat_core::error::{Error, Result};
use deskmat_core::flyout::{bounds, FlyoutContent, FlyoutMetrics};
use deskmat_core::skin::{blend_onto, BarSkin};
use deskmat_core::types::Rect;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CombineRgn, CreateFontW, CreateRoundRectRgn, CreateSolidBrush, DeleteObject,
    DrawTextW, EndPaint, FillRgn, GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject, SetBkMode,
    SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DRAW_TEXT_FORMAT, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER,
    FF_DONTCARE, FW_NORMAL, FW_SEMIBOLD, HDC, OUT_DEFAULT_PRECIS, PAINTSTRUCT, RGN_DIFF,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, GetWindowLongPtrW, IsWindow,
    IsWindowVisible, LoadCursorW, RegisterClassExW, SetWindowLongPtrW, SetWindowPos, ShowWindow,
    GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, SHOW_WINDOW_CMD, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNA,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_ERASEBKGND, WM_NCDESTROY, WM_PAINT, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

/// 浮层窗口类名（验收脚本按此名枚举窗口）。
const CLASS_NAME: PCWSTR = w!("DeskMatFlyoutWindow");

/// 文本对齐：左对齐、单行、垂直居中、超宽省略、不解析 `&` 前缀。
const TEXT_FLAGS: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(
    DT_LEFT.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0,
);

/// 置顶不抢焦点、不进任务栏。
const EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0 | WS_EX_TOPMOST.0);

/// 一次绘制需要的全部状态：文字行、尺寸令牌与配色。
struct FlyoutState {
    lines: Vec<String>,
    metrics: FlyoutMetrics,
    /// 面板底色（`0xRRGGBB`）。
    surface: u32,
    /// 面板边框色（`0xRRGGBB`）。
    border: u32,
    /// 文字色（`0xRRGGBB`）。
    foreground: u32,
}

impl FlyoutState {
    fn from_content(content: &FlyoutContent, skin: &BarSkin, dpi: u32) -> Self {
        Self {
            lines: content.lines().into_iter().map(str::to_owned).collect(),
            metrics: FlyoutMetrics::for_dpi(dpi),
            // 面板比栏体略「浮」一层：往栏体底色里掺一点前景色，深浅主题自动成立。
            surface: blend_onto(skin.surface, skin.foreground, 20),
            border: blend_onto(skin.surface, skin.foreground, 48),
            foreground: skin.foreground,
        }
    }
}

/// 悬停浮层窗口；`hwnd` 为 `None` 表示尚未创建（懒创建，第一次悬停才建）。
pub struct FlyoutWindow {
    hwnd: Option<HWND>,
}

impl FlyoutWindow {
    /// 尚未创建窗口的浮层句柄。
    pub fn new() -> Self {
        Self { hwnd: None }
    }

    /// 当前是否可见（窗口未创建时为 `false`）。
    pub fn is_visible(&self) -> bool {
        self.hwnd.is_some_and(is_window_visible)
    }

    /// 已创建的窗口句柄（诊断与测试用）。
    pub fn hwnd(&self) -> Option<HWND> {
        self.hwnd
    }

    /// 就地显示浮层：按实测文本宽高定尺寸，贴 `anchor` 靠屏幕内侧，不激活。
    ///
    /// `anchor` / `screen` 都是屏幕坐标；`screen` 取主栏所在屏的整屏矩形（副屏可为负）。
    pub fn show(
        &mut self,
        content: &FlyoutContent,
        anchor: Rect,
        screen: Rect,
        skin: &BarSkin,
        dpi: u32,
    ) -> Result<()> {
        let state = FlyoutState::from_content(content, skin, dpi);
        if state.lines.is_empty() {
            self.hide();
            return Ok(());
        }
        let hwnd = self.ensure_window()?;
        let metrics = state.metrics;

        // 文本实测宽度在窗口存在之后才拿得到 DC；用最长一行决定面板宽度。
        let text_width = measure_lines(hwnd, &state.lines, metrics)?;
        let width = (text_width + metrics.pad * 2).min(metrics.max_width);
        let height = metrics.height_for(state.lines.len());
        let rect = bounds(anchor, width, height, screen);

        // 状态先挂上再重绘，避免 WM_PAINT 读到旧的文字。
        set_state(hwnd, Box::new(state))?;
        move_and_show(hwnd, rect)
    }

    /// 隐藏浮层（幂等）。
    pub fn hide(&mut self) {
        if let Some(hwnd) = self.hwnd {
            show_window(hwnd, SW_HIDE);
        }
    }

    /// 懒创建窗口：窗口类同进程只注册一次（已注册时 `RegisterClassExW` 返回 0，属正常）。
    fn ensure_window(&mut self) -> Result<HWND> {
        if let Some(hwnd) = self.hwnd {
            if is_window(hwnd) {
                return Ok(hwnd);
            }
            self.hwnd = None;
        }
        let hwnd = create_flyout_window()?;
        self.hwnd = Some(hwnd);
        Ok(hwnd)
    }
}

impl Default for FlyoutWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FlyoutWindow {
    fn drop(&mut self) {
        if let Some(hwnd) = self.hwnd.take() {
            destroy_window(hwnd);
        }
    }
}

#[allow(unsafe_code)]
fn is_window(hwnd: HWND) -> bool {
    // SAFETY: 只读查询，句柄由本模块创建或已验证；窗口已销毁时返回 FALSE。
    unsafe { IsWindow(hwnd).as_bool() }
}

#[allow(unsafe_code)]
fn is_window_visible(hwnd: HWND) -> bool {
    // SAFETY: 只读查询；窗口已销毁时返回 FALSE。
    unsafe { IsWindowVisible(hwnd).as_bool() }
}

#[allow(unsafe_code)]
fn create_flyout_window() -> Result<HWND> {
    let instance = module_instance()?;
    // SAFETY: 注册窗口类只做一次性全局登记；同进程第二次登记失败可忽略。
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(flyout_proc),
            hInstance: instance,
            lpszClassName: CLASS_NAME,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);

        let hwnd = CreateWindowExW(
            EX_STYLE,
            CLASS_NAME,
            w!(""),
            WINDOW_STYLE(WS_POPUP.0),
            0,
            0,
            1,
            1,
            None,
            None,
            instance,
            None,
        )
        .map_err(|_| Error::Platform("创建悬停浮层窗口失败".into()))?;
        if hwnd.0.is_null() {
            return Err(Error::Platform("创建悬停浮层窗口失败".into()));
        }
        Ok(hwnd)
    }
}

#[allow(unsafe_code)]
fn module_instance() -> Result<HINSTANCE> {
    // SAFETY: 取当前模块句柄，无参数、无失败副作用。
    // SAFETY: 取当前模块句柄，无参数、无失败副作用。
    unsafe { GetModuleHandleW(None) }
        .map(Into::into)
        .map_err(|_| Error::Platform("取模块句柄失败".into()))
}

#[allow(unsafe_code)]
fn set_state(hwnd: HWND, state: Box<FlyoutState>) -> Result<()> {
    // SAFETY: 指针所有权转移给窗口；旧值在此回收，最后一份由 WM_NCDESTROY 回收。
    unsafe {
        let previous = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutState;
        if !previous.is_null() {
            drop(Box::from_raw(previous));
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
    }
    Ok(())
}

#[allow(unsafe_code)]
fn move_and_show(hwnd: HWND, rect: Rect) -> Result<()> {
    // SAFETY: 只改本进程窗口的矩形与可见性；SWP_NOACTIVATE 保证不抢焦点。
    unsafe {
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            SWP_NOACTIVATE,
        )
        .map_err(|_| Error::Platform("定位悬停浮层窗口失败".into()))?;
        let _ = ShowWindow(hwnd, SW_SHOWNA);
    }
    Ok(())
}

#[allow(unsafe_code)]
fn show_window(hwnd: HWND, command: SHOW_WINDOW_CMD) {
    // SAFETY: 只改可见性，无失败路径可报告。
    unsafe {
        let _ = ShowWindow(hwnd, command);
    }
}

#[allow(unsafe_code)]
fn destroy_window(hwnd: HWND) {
    // SAFETY: 句柄由本模块创建，只销毁一次；WM_NCDESTROY 里回收用户数据。
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

/// 用指定字号的界面字体测量最长一行文本的像素宽。
#[allow(unsafe_code)]
fn measure_lines(hwnd: HWND, lines: &[String], metrics: FlyoutMetrics) -> Result<i32> {
    // SAFETY: DC 与字体均在本次调用内创建并释放；文本转宽串后只读传入测量 API。
    unsafe {
        let hdc = GetDC(hwnd);
        if hdc.is_invalid() {
            return Err(Error::Platform("取浮层窗口 DC 失败".into()));
        }
        let font = create_font(metrics.font, FW_NORMAL.0 as i32);
        let previous = SelectObject(hdc, font);
        let mut widest = 0;
        for line in lines {
            let wide: Vec<u16> = line.encode_utf16().collect();
            let mut size = SIZE::default();
            if GetTextExtentPoint32W(hdc, &wide, &mut size).as_bool() {
                widest = widest.max(size.cx);
            }
        }
        SelectObject(hdc, previous);
        let _ = DeleteObject(font);
        ReleaseDC(hwnd, hdc);
        Ok(widest.max(1))
    }
}

#[allow(unsafe_code)]
unsafe fn create_font(pixel_height: i32, weight: i32) -> windows::Win32::Graphics::Gdi::HFONT {
    // SAFETY: 只创建字体对象，失败时返回的句柄由 SelectObject 忽略。
    unsafe {
        CreateFontW(
            -pixel_height,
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
}

/// 浮层窗口过程：只画三行字，不做交互（不抢焦点 + 隐藏由栏体窗口驱动）。
#[allow(unsafe_code)]
unsafe extern "system" fn flyout_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            // SAFETY: 标准 WM_PAINT 流程；状态为空时只结束绘制。
            unsafe {
                paint(hwnd);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCDESTROY => {
            // SAFETY: 窗口销毁时回收最后一次挂上的状态，之后不再有 WM_PAINT。
            unsafe {
                let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutState;
                if !state.is_null() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(state));
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        // SAFETY: 其余消息全部交默认处理。
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[allow(unsafe_code)]
unsafe fn paint(hwnd: HWND) {
    // SAFETY: BeginPaint / EndPaint 成对调用；绘制范围只限本窗口客户区。
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const FlyoutState;
        if state.is_null() || (*state).lines.is_empty() {
            let _ = EndPaint(hwnd, &ps);
            return;
        }
        let state = &*state;

        let mut client = RECT::default();
        let _ = GetClientRect(hwnd, &mut client);
        fill_round(hdc, &client, state.metrics.radius, rgb(state.surface));
        stroke_round(hdc, &client, state.metrics.radius, 1, rgb(state.border));

        let pad = state.metrics.pad;
        for (index, line) in state.lines.iter().enumerate() {
            // 标题行加粗，状态行与提示行用常规字重。
            let weight = if index == 0 {
                FW_SEMIBOLD.0 as i32
            } else {
                FW_NORMAL.0 as i32
            };
            let font = create_font(state.metrics.font, weight);
            let previous = SelectObject(hdc, font);
            SetBkMode(hdc, TRANSPARENT);
            SetTextColor(hdc, rgb(state.foreground));
            let mut line_rect = RECT {
                left: pad,
                top: pad + index as i32 * state.metrics.line_gap,
                right: client.right - pad,
                bottom: pad + (index as i32 + 1) * state.metrics.line_gap,
            };
            let mut wide: Vec<u16> = line.encode_utf16().collect();
            DrawTextW(hdc, &mut wide, &mut line_rect, TEXT_FLAGS);
            SelectObject(hdc, previous);
            let _ = DeleteObject(font);
        }

        let _ = EndPaint(hwnd, &ps);
    }
}

#[allow(unsafe_code)]
unsafe fn fill_round(hdc: HDC, rect: &RECT, radius: i32, color: COLORREF) {
    // SAFETY: 画刷与区域都在本函数内创建并删除。
    unsafe {
        let brush = CreateSolidBrush(color);
        let region = CreateRoundRectRgn(
            rect.left,
            rect.top,
            rect.right + 1,
            rect.bottom + 1,
            radius,
            radius,
        );
        let _ = FillRgn(hdc, region, brush);
        let _ = DeleteObject(region);
        let _ = DeleteObject(brush);
    }
}

/// 圆角描边：外圈圆角区域减去内圈，得到 1px 环。
#[allow(unsafe_code)]
unsafe fn stroke_round(hdc: HDC, rect: &RECT, radius: i32, thickness: i32, color: COLORREF) {
    // SAFETY: 三个区域与画刷都在本函数内创建并删除；CombineRgn 只作用于本地区域。
    unsafe {
        let brush = CreateSolidBrush(color);
        let outer = CreateRoundRectRgn(
            rect.left,
            rect.top,
            rect.right + 1,
            rect.bottom + 1,
            radius,
            radius,
        );
        let inner = CreateRoundRectRgn(
            rect.left + thickness,
            rect.top + thickness,
            rect.right + 1 - thickness,
            rect.bottom + 1 - thickness,
            (radius - thickness).max(0),
            (radius - thickness).max(0),
        );
        CombineRgn(outer, outer, inner, RGN_DIFF);
        let _ = DeleteObject(inner);
        let _ = FillRgn(hdc, outer, brush);
        let _ = DeleteObject(outer);
        let _ = DeleteObject(brush);
    }
}

/// `0xRRGGBB` → GDI `COLORREF`（`00BBGGRR`）。
fn rgb(value: u32) -> COLORREF {
    COLORREF((value & 0xFF) << 16 | (value & 0xFF_00) | ((value >> 16) & 0xFF))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::theme::Theme;
    use deskmat_core::types::ThemeMode;

    fn skin() -> BarSkin {
        BarSkin::for_theme(&Theme::new(ThemeMode::Dark, 0x00_78_d4))
    }

    fn content() -> FlyoutContent {
        FlyoutContent::new("时钟", "正在运行", "点击打开插件")
    }

    #[test]
    fn shows_non_activating_toolwindow_inside_the_bar_side() -> Result<()> {
        let mut flyout = FlyoutWindow::new();
        assert!(!flyout.is_visible(), "未显示前不可见");
        assert!(flyout.hwnd().is_none(), "第一次悬停前不占系统窗口");

        let screen = Rect::new(0, 0, 1920, 1080);
        let anchor = Rect::new(1800, 300, 72, 66);
        flyout.show(&content(), anchor, screen, &skin(), 96)?;

        assert!(flyout.is_visible(), "显示后立刻可见");
        let Some(hwnd) = flyout.hwnd() else {
            return Err(Error::InvalidState("浮层窗口未创建".into()));
        };
        let rect = window_rect(hwnd)?;
        assert_eq!(rect.right, anchor.x, "浮层右边贴住栏体左边");
        assert!(rect.bottom - rect.top > anchor.h, "三行文字比栏厚高");
        assert!(
            (rect.top..=rect.bottom).contains(&(anchor.y + anchor.h / 2)),
            "纵向应跨过锚点中心（实际 {rect:?}）"
        );

        let ex = get_ex_style(hwnd);
        for flag in [WS_EX_NOACTIVATE.0, WS_EX_TOOLWINDOW.0, WS_EX_TOPMOST.0] {
            assert_eq!(ex & flag, flag, "浮层必须带 {flag:#x} 扩展样式");
        }

        flyout.hide();
        assert!(!flyout.is_visible(), "收起后不可见");
        Ok(())
    }

    #[test]
    fn second_show_reuses_the_same_window() -> Result<()> {
        let mut flyout = FlyoutWindow::new();
        let screen = Rect::new(0, 0, 1920, 1080);
        flyout.show(
            &content(),
            Rect::new(1800, 300, 72, 66),
            screen,
            &skin(),
            96,
        )?;
        let first = flyout.hwnd();
        flyout.show(
            &FlyoutContent::new("邮件", "已停止", "插件不可用"),
            Rect::new(1800, 600, 72, 66),
            screen,
            &skin(),
            96,
        )?;
        assert_eq!(flyout.hwnd(), first, "重复悬停不重建窗口");
        Ok(())
    }

    #[test]
    fn empty_content_shows_nothing() -> Result<()> {
        let mut flyout = FlyoutWindow::new();
        let screen = Rect::new(0, 0, 1920, 1080);
        flyout.show(
            &FlyoutContent::default(),
            Rect::new(1800, 300, 72, 66),
            screen,
            &skin(),
            96,
        )?;
        assert!(!flyout.is_visible(), "没有文字时不弹窗");
        assert!(flyout.hwnd().is_none(), "没有文字时不创建窗口");
        Ok(())
    }

    #[allow(unsafe_code)]
    fn window_rect(hwnd: HWND) -> Result<RECT> {
        // SAFETY: 只读查询真实窗口位置；句柄刚由本测试创建。
        let mut rect = RECT::default();
        unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rect) }
            .map_err(|_| Error::Platform("取浮层窗口矩形失败".into()))?;
        Ok(rect)
    }

    #[allow(unsafe_code)]
    fn get_ex_style(hwnd: HWND) -> u32 {
        // SAFETY: 只读扩展样式。
        unsafe {
            GetWindowLongPtrW(hwnd, windows::Win32::UI::WindowsAndMessaging::GWL_EXSTYLE) as u32
        }
    }
}
