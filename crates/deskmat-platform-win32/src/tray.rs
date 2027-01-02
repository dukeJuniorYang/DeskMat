//! 系统托盘图标的 Win32 实现（`Shell_NotifyIconW`）。
//!
//! 对应 [`deskmat_core::tray::TrayHost`]。
//!
//! 托盘需要一个能收消息的窗口：这里用一个 **message-only 窗口**（父为 `HWND_MESSAGE`，
//! 不进任务栏、不参与 `Alt+Tab`、不显示）。用户操作经窗口过程入队，编排层在消息循环里
//! [`Win32TrayIcon::poll_commands`] 取走——窗口过程里不调用任何业务代码，避免在
//! `TrackPopupMenu` 的模态消息循环里重入注册表 / 插件钩子。
//!
//! 图标是**运行时按尺寸绘制**的（不依赖 exe 资源），按 `SM_CXSMICON` 取当前 DPI 的小图标
//! 边长，用 4×4 超采样出抗锯齿的 32bpp 图，再经 `CreateIconIndirect` 合成 `HICON`。

use deskmat_core::error::{Error, Result};
use deskmat_core::notify::Notification;
use deskmat_core::tray::{
    menu_items, TrayCommand, TrayHost, TrayLabels, TrayMenu, TOOLTIP_MAX_CHARS,
};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIM_ADD,
    NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW, NOTIFY_ICON_DATA_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DestroyWindow, GetCursorPos, GetSystemMetrics, GetWindowLongPtrW, LoadCursorW,
    PostMessageW, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW,
    TrackPopupMenu, GWLP_USERDATA, HICON, HWND_MESSAGE, ICONINFO, IDC_ARROW, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, SM_CXSMICON, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_LBUTTONUP, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP,
    WNDCLASSEXW,
};

/// 托盘窗口类名。
const CLASS_NAME: PCWSTR = w!("DeskMatTrayWindow");

/// 托盘回调消息（`WM_APP` 段内，仅本窗口类使用）。
const CALLBACK_MESSAGE: u32 = WM_APP + 0x24;

/// 托盘图标编号；同窗口内唯一即可。
const ICON_ID: u32 = 1;

/// 右键菜单项 id 由菜单项在 [`menu_items`] 里的序号决定（从 1 起），
/// 平台层不另设常量——顺序即 id 映射。
const MENU_FIRST_ID: usize = 1;

/// 通知气泡的停留毫秒数（老系统生效；Win10+ 由通知中心托管）。
const BALLOON_TIMEOUT_MS: u32 = 5000;

/// 菜单与图标绘制用的品牌色 `#0078D4`（与主栏浅色主题强调色一致）。
const BRAND: (u8, u8, u8) = (0x00, 0x78, 0xD4);

/// 窗口过程持有的托盘状态；经 `GWLP_USERDATA` 挂接，`WM_NCDESTROY` 时回收。
struct TrayState {
    /// 用户操作队列，与 [`Win32TrayIcon`] 共享（窗口过程入队、编排层排空）。
    commands: Arc<Mutex<Vec<TrayCommand>>>,
    /// 当前右键菜单状态（文案 + 控制台勾选态）；每次弹出菜单时现算。
    menu: TrayMenu,
    /// `TaskbarCreated` 广播消息 id：资源管理器重启后需要重新加图标。
    taskbar_created: u32,
    /// 托盘图标句柄，重加图标时复用。
    icon: HICON,
}

/// 系统托盘图标。**只在 UI 线程使用**（内部不实现 `Send` / `Sync`）。
pub struct Win32TrayIcon {
    hwnd: HWND,
    commands: Arc<Mutex<Vec<TrayCommand>>>,
    icon: Cell<HICON>,
    installed: Cell<bool>,
}

#[allow(unsafe_code)]
impl Win32TrayIcon {
    /// 建一个 message-only 窗口用于接收托盘回调；此时还未加图标。
    pub fn new() -> Result<Self> {
        let hinstance = unsafe { GetModuleHandleW(None) }.map_err(win_err)?;
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.map_err(win_err)?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: HINSTANCE::from(hinstance),
            hCursor: cursor,
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // 已注册时返回 0 并置 ERROR_CLASS_ALREADY_EXISTS，重复创建实例不算失败。
        let _ = unsafe { RegisterClassExW(&wc) };

        let commands = Arc::new(Mutex::new(Vec::new()));
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let state = Box::into_raw(Box::new(TrayState {
            commands: Arc::clone(&commands),
            menu: TrayMenu::default(),
            taskbar_created,
            icon: HICON::default(),
        }));

        // SAFETY: 类已注册；父窗口取 HWND_MESSAGE 得到 message-only 窗口，不显示、不进任务栏。
        let hwnd = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS_NAME,
                w!("DeskMat"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                windows::Win32::UI::WindowsAndMessaging::HMENU(std::ptr::null_mut()),
                HINSTANCE::from(hinstance),
                None,
            )
        }
        .map_err(win_err)?;

        // SAFETY: 窗口刚创建、尚未对外可见，挂接状态指针后窗口过程才开始使用它。
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize) };

        Ok(Self {
            hwnd,
            commands,
            icon: Cell::new(HICON::default()),
            installed: Cell::new(false),
        })
    }

    /// 托盘窗口句柄（验收脚本可据此确认托盘宿主存在）。
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 托盘图标是否已加进通知区域。
    pub fn is_installed(&self) -> bool {
        self.installed.get()
    }

    /// 当前实际使用的图标句柄。
    pub fn icon_handle(&self) -> HICON {
        self.icon.get()
    }

    /// 按文案加图标（已加过则更新）。
    fn apply(&self, labels: &TrayLabels) -> Result<()> {
        // 首次安装时按当前 DPI 的小图标边长画一枚图标。
        let icon = if self.icon.get().is_invalid() {
            let size = unsafe { GetSystemMetrics(SM_CXSMICON) };
            let size = if size <= 0 { 16 } else { size };
            let created = create_app_icon(size)?;
            self.icon.set(created);
            created
        } else {
            self.icon.get()
        };

        // SAFETY: 状态指针在 WM_NCDESTROY 前有效。
        unsafe {
            let state = state_of(self.hwnd);
            if !state.is_null() {
                (*state).menu.labels = labels.clone();
                (*state).icon = icon;
            }
        }

        let mut data = self.notify_data(NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP, icon);
        fill_tip(&mut data.szTip, &labels.tooltip);

        let action = if self.installed.get() {
            NIM_MODIFY
        } else {
            NIM_ADD
        };
        // SAFETY: data 结构在栈上有效，hWnd 属于本进程 UI 线程。
        if unsafe { Shell_NotifyIconW(action, &data) }.as_bool() {
            self.installed.set(true);
            Ok(())
        } else {
            Err(Error::InvalidState("托盘图标注册失败".into()))
        }
    }

    /// 组装 `NOTIFYICONDATAW`：只填公共字段，提示文本由调用方补。
    fn notify_data(&self, flags: NOTIFY_ICON_DATA_FLAGS, icon: HICON) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: ICON_ID,
            uFlags: flags,
            uCallbackMessage: CALLBACK_MESSAGE,
            hIcon: icon,
            ..Default::default()
        }
    }
}

#[allow(unsafe_code)]
impl TrayHost for Win32TrayIcon {
    fn install(&self, labels: &TrayLabels) -> Result<()> {
        self.apply(labels)
    }

    fn set_tooltip(&self, tooltip: &str) -> Result<()> {
        if !self.installed.get() {
            return Ok(());
        }
        let mut data = self.notify_data(NIF_TIP | NIF_SHOWTIP, self.icon.get());
        fill_tip(&mut data.szTip, tooltip);
        // SAFETY: data 在栈上有效；hWnd 属于本进程 UI 线程。
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            Ok(())
        } else {
            Err(Error::InvalidState("托盘提示更新失败".into()))
        }
    }

    fn poll_commands(&self) -> Vec<TrayCommand> {
        let mut queue = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *queue)
    }

    fn set_menu(&self, menu: &TrayMenu) -> Result<()> {
        // SAFETY: 状态指针在 WM_NCDESTROY 前有效；只改本地状态，不触 Syscall。
        unsafe {
            let state = state_of(self.hwnd);
            if state.is_null() {
                return Err(Error::InvalidState("托盘窗口已销毁".into()));
            }
            (*state).menu = menu.clone();
        }
        Ok(())
    }

    fn show_notification(&self, notification: &Notification) -> Result<()> {
        // 托盘没装上就没有承载气泡的图标；这里明确报错，不假装弹出去过。
        if !self.installed.get() {
            return Err(Error::InvalidState("托盘未安装，通知无处显示".into()));
        }
        let data = balloon_data(self.notify_data(NIF_INFO, self.icon.get()), notification);
        // SAFETY: data 在栈上有效；hWnd 属于本进程 UI 线程。
        if unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) }.as_bool() {
            Ok(())
        } else {
            Err(Error::InvalidState("托盘气泡弹出失败".into()))
        }
    }
}

/// 把一条已校验的通知组装成气泡 `NOTIFYICONDATAW`（`NIF_INFO`）。
///
/// 纯数据组装、不触 Syscall，便于单测核对字段与截断；真正弹出由调用方发起。
fn balloon_data(mut data: NOTIFYICONDATAW, notification: &Notification) -> NOTIFYICONDATAW {
    data.uFlags |= NIF_INFO;
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    fill_field(&mut data.szInfoTitle, notification.title());
    fill_field(&mut data.szInfo, notification.body());
    data.dwInfoFlags = NIIF_INFO;
    // 气泡停留 5s（Win10+ 已改由通知中心托管，此值仅老系统生效）。
    data.Anonymous.uTimeout = BALLOON_TIMEOUT_MS;
    data
}

#[allow(unsafe_code)]
impl Drop for Win32TrayIcon {
    fn drop(&mut self) {
        if self.installed.get() {
            let data = self.notify_data(NIF_MESSAGE, HICON::default());
            // SAFETY: 图标已安装时才删除；hWnd 有效。
            let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
            self.installed.set(false);
        }
        // SAFETY: hwnd 由本对象持有且只销毁一次；WM_NCDESTROY 里回收状态 Box。
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            if !self.icon.get().is_invalid() {
                let _ = DestroyIcon(self.icon.get());
            }
        }
        self.icon.set(HICON::default());
    }
}

/// 取窗口过程挂接的状态指针。
#[allow(unsafe_code)]
unsafe fn state_of(hwnd: HWND) -> *mut TrayState {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayState
}

/// 把 utf16 文本写进固定长度字段（末尾补 NUL，最多 `target.len() - 1` 个 UTF-16 单元）。
///
/// 传入文本的长度上限已由 core 的 [`deskmat_core::notify`] / `TOOLTIP_MAX_CHARS` 收敛，
/// 这里只按字段容量做最后一道截断，避免越界写。
fn fill_field<const N: usize>(target: &mut [u16; N], text: &str) {
    let limit = N.saturating_sub(1);
    let mut written = 0usize;
    for unit in text.encode_utf16().take(limit) {
        target[written] = unit;
        written += 1;
    }
    // 写满时仍保证结尾有 NUL：`written <= limit`，即 `target[N-1]` 始终可写。
    target[written] = 0;
}

/// 把 utf16 文本写进 `szTip`（最多 `TOOLTIP_MAX_CHARS` 个字符，末尾补 NUL）。
fn fill_tip(target: &mut [u16; 128], text: &str) {
    let limit = TOOLTIP_MAX_CHARS.min(target.len() - 1);
    let mut written = 0usize;
    for unit in text.encode_utf16().take(limit) {
        target[written] = unit;
        written += 1;
    }
    target[written] = 0;
}

/// 把文本转成以 NUL 结尾的 UTF-16，供 Win32 `PCWSTR` 参数使用。
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Win32 调用失败 → 统一错误（保留原始错误码文本）。
fn win_err(err: windows::core::Error) -> Error {
    Error::Platform(format!("托盘 Win32 调用失败: {err}"))
}

/// 托盘窗口过程：只做入队与菜单，不碰业务对象。
#[allow(unsafe_code)]
unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state = state_of(hwnd);
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if !state.is_null() {
            drop(Box::from_raw(state));
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if state.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    // 资源管理器重启后会广播 TaskbarCreated：重新加图标，否则托盘里就没了。
    if msg == (*state).taskbar_created && msg != 0 {
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK_MESSAGE,
            hIcon: (*state).icon,
            ..Default::default()
        };
        fill_tip(&mut data.szTip, &(*state).menu.labels.tooltip);
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
        return LRESULT(0);
    }

    if msg != CALLBACK_MESSAGE {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    match (lparam.0 as usize) & 0xFFFF {
        event if event == WM_LBUTTONUP as usize => {
            push_command(state, TrayCommand::OpenSettings);
            LRESULT(0)
        }
        event if event == WM_RBUTTONUP as usize => {
            show_menu(hwnd, state);
            LRESULT(0)
        }
        // 悬停等其余通知不入队，交回默认处理。
        _ => LRESULT(0),
    }
}

/// 入队一条用户命令。
#[allow(unsafe_code)]
unsafe fn push_command(state: *mut TrayState, command: TrayCommand) {
    if state.is_null() {
        return;
    }
    let mut queue = (*state)
        .commands
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    queue.push(command);
}

/// 弹出右键菜单并接管选择结果。
///
/// 菜单内容由 core 的 [`menu_items`] 现算（顺序固定：设置 / 命令行 / — / 诊断快照 / 关于 / — / 退出），
/// 平台层只负责把「勾选态 / 分隔线 / 文案」翻成 `AppendMenuW` 参数，并按序号回查命令。
#[allow(unsafe_code)]
unsafe fn show_menu(hwnd: HWND, state: *mut TrayState) {
    let mut point = POINT::default();
    if GetCursorPos(&mut point).is_err() {
        return;
    }
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };

    let items = menu_items(&(*state).menu);
    for (index, item) in items.iter().enumerate() {
        if item.separator_before {
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR(std::ptr::null()));
        }
        let mut flags = MF_STRING;
        if item.checked {
            flags |= MF_CHECKED;
        }
        let label = wide(&item.label);
        let _ = AppendMenuW(menu, flags, MENU_FIRST_ID + index, PCWSTR(label.as_ptr()));
    }

    // 托盘菜单必须先置前台，否则点菜单外部不会收起（Win32 托盘的既有脾气）。
    let _ = SetForegroundWindow(hwnd);
    let picked = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
        point.x,
        point.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(menu);
    // 菜单关掉后补一条空消息，避免菜单残影。
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));

    let picked = picked.0 as usize;
    if picked >= MENU_FIRST_ID {
        if let Some(item) = items.get(picked - MENU_FIRST_ID) {
            push_command(state, item.command);
        }
    }
}

/// 按边长画一枚应用图标并合成 `HICON`。
#[allow(unsafe_code)]
fn create_app_icon(size: i32) -> Result<HICON> {
    let size_u32 = u32::try_from(size).unwrap_or(16).clamp(8, 256);
    let pixels = icon_pixels(size_u32);
    let width = size_u32 as i32;

    let color_header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            // 负高度 = 自顶向下 DIB，像素顺序与 `icon_pixels` 一致，不用上下翻转。
            biHeight: -width,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut color_bits: *mut c_void = std::ptr::null_mut();
    let color = unsafe {
        CreateDIBSection(
            None,
            &color_header,
            DIB_RGB_COLORS,
            &mut color_bits,
            None,
            0,
        )
    }
    .map_err(win_err)?;

    let mask_header = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -width,
            biPlanes: 1,
            biBitCount: 1,
            biCompression: BI_RGB.0,
            biClrUsed: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut mask_bits: *mut c_void = std::ptr::null_mut();
    let mask =
        unsafe { CreateDIBSection(None, &mask_header, DIB_RGB_COLORS, &mut mask_bits, None, 0) }
            .map_err(win_err)?;

    // SAFETY: 两张 DIB 都已创建且 ppvbits 非空；逐字节写入画好的像素。
    unsafe {
        if color_bits.is_null() || mask_bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(color.0));
            let _ = DeleteObject(HGDIOBJ(mask.0));
            return Err(Error::Platform("托盘图标位图缓冲为空".into()));
        }
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), color_bits as *mut u8, pixels.len());
        // AND 掩码全零：透明度由 32bpp 的 alpha 决定，掩码只表达「全不透明」。
        let mask_stride = size_u32.div_ceil(32) as usize * 4;
        std::ptr::write_bytes(mask_bits as *mut u8, 0, mask_stride * size_u32 as usize);
    }

    let info = ICONINFO {
        fIcon: BOOL(1),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    // SAFETY: info 指向栈上结构，两张位图有效；合成后立刻释放位图（HICON 已持有副本）。
    let icon = unsafe { CreateIconIndirect(&info) };
    unsafe {
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
    }
    icon.map_err(win_err)
}

/// 生成 `size × size` 的 32bpp 预乘 BGRA 图标像素。
///
/// 造型：品牌色圆角方块 + 2×2 白色插件格（与主栏图标列同一套视觉语言）；
/// 每个像素按 4×4 超采样求覆盖率，边缘因此是抗锯齿的。
fn icon_pixels(size: u32) -> Vec<u8> {
    const SAMPLES: u32 = 4;
    const BACKGROUND: (f32, f32, f32, f32) = (0.04, 0.04, 0.96, 0.96);
    const BACKGROUND_RADIUS: f32 = 0.22;
    const TILES: [(f32, f32, f32, f32); 4] = [
        (0.20, 0.20, 0.46, 0.46),
        (0.54, 0.20, 0.80, 0.46),
        (0.20, 0.54, 0.46, 0.80),
        (0.54, 0.54, 0.80, 0.80),
    ];
    const TILE_RADIUS: f32 = 0.06;

    let side = size.max(1);
    let mut pixels = vec![0u8; (side * side * 4) as usize];
    let samples = (SAMPLES * SAMPLES) as f32;
    let sample_step = 1.0 / SAMPLES as f32;

    for y in 0..side {
        for x in 0..side {
            let mut background_hits = 0.0f32;
            let mut tile_hits = 0.0f32;
            for sy in 0..SAMPLES {
                for sx in 0..SAMPLES {
                    let px = (x as f32 + (sx as f32 + 0.5) * sample_step) / side as f32;
                    let py = (y as f32 + (sy as f32 + 0.5) * sample_step) / side as f32;
                    background_hits += inside_rounded(px, py, BACKGROUND, BACKGROUND_RADIUS);
                    let in_tile = TILES
                        .iter()
                        .any(|tile| inside_rounded(px, py, *tile, TILE_RADIUS) > 0.5);
                    if in_tile {
                        tile_hits += 1.0;
                    }
                }
            }
            let background = background_hits / samples;
            let tile = (tile_hits / samples).min(background);
            let backdrop = background - tile;

            let (brand_r, brand_g, brand_b) = BRAND;
            let blue = brand_b as f32 * backdrop + 255.0 * tile;
            let green = brand_g as f32 * backdrop + 255.0 * tile;
            let red = brand_r as f32 * backdrop + 255.0 * tile;
            let alpha = (background * 255.0).round().clamp(0.0, 255.0) as u8;

            let index = ((y * side + x) * 4) as usize;
            pixels[index] = blue.round().clamp(0.0, alpha as f32) as u8;
            pixels[index + 1] = green.round().clamp(0.0, alpha as f32) as u8;
            pixels[index + 2] = red.round().clamp(0.0, alpha as f32) as u8;
            pixels[index + 3] = alpha;
        }
    }
    pixels
}

/// 点是否落在圆角矩形内（返回 1.0 / 0.0，供超采样累加）。
fn inside_rounded(point_x: f32, point_y: f32, rect: (f32, f32, f32, f32), radius: f32) -> f32 {
    let (left, top, right, bottom) = rect;
    if point_x < left || point_x > right || point_y < top || point_y > bottom {
        return 0.0;
    }
    // 圆角处退化为到「内矩形」的距离判定；内矩形退化（半径过大）时按整块算。
    let inner_left = (left + radius).min(right - radius);
    let inner_top = (top + radius).min(bottom - radius);
    let nearest_x = point_x
        .max(left + radius)
        .min(right - radius)
        .max(inner_left);
    let nearest_y = point_y
        .max(top + radius)
        .min(bottom - radius)
        .max(inner_top);
    let dx = point_x - nearest_x;
    let dy = point_y - nearest_y;
    if dx * dx + dy * dy <= radius * radius {
        1.0
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha_at(pixels: &[u8], size: u32, x: u32, y: u32) -> u8 {
        pixels[((y * size + x) * 4 + 3) as usize]
    }

    #[test]
    fn icon_buffer_matches_requested_size() {
        let pixels = icon_pixels(16);
        assert_eq!(pixels.len(), 16 * 16 * 4);
        let pixels = icon_pixels(32);
        assert_eq!(pixels.len(), 32 * 32 * 4);
    }

    #[test]
    fn icon_corner_is_transparent_and_center_is_opaque() {
        let size = 32;
        let pixels = icon_pixels(size);
        assert_eq!(alpha_at(&pixels, size, 0, 0), 0, "圆角外侧必须透明");
        assert_eq!(
            alpha_at(&pixels, size, size / 2, size / 2),
            255,
            "中心必须不透明"
        );
    }

    #[test]
    fn icon_tile_is_white_and_background_is_brand_blue() {
        let size = 32;
        let pixels = icon_pixels(size);
        // 左上角插件格中心：白色。
        let tile_index = (((size / 3) * size + (size / 3)) * 4) as usize;
        let tile = &pixels[tile_index..tile_index + 3];
        assert!(
            tile.iter().all(|channel| *channel >= 200),
            "插件格应为白色: {tile:?}"
        );
        // 格间留白：品牌蓝（#0078D4 → BGRA = D4 78 00）。
        let gap_index = (((size / 2) * size + size / 2 - 1) * 4) as usize;
        let gap = &pixels[gap_index..gap_index + 3];
        assert!(
            gap[0] > 150 && gap[1] < 160 && gap[2] < 60,
            "留白应为品牌蓝: {gap:?}"
        );
    }

    #[test]
    fn icon_is_horizontally_mirrored() {
        let size = 32;
        let pixels = icon_pixels(size);
        for y in 0..size {
            for x in 0..size {
                let left = ((y * size + x) * 4) as usize;
                let right = ((y * size + (size - 1 - x)) * 4) as usize;
                assert_eq!(
                    &pixels[left..left + 4],
                    &pixels[right..right + 4],
                    "像素 ({x},{y}) 左右不对称"
                );
            }
        }
    }

    #[test]
    fn icon_pixels_are_premultiplied() {
        let size = 16;
        let pixels = icon_pixels(size);
        for chunk in pixels.as_chunks::<4>().0 {
            let alpha = chunk[3];
            for channel in &chunk[..3] {
                assert!(*channel <= alpha, "预乘通道必须不超过 alpha: {chunk:?}");
            }
        }
    }

    #[test]
    fn icon_generation_is_deterministic() {
        assert_eq!(icon_pixels(24), icon_pixels(24));
    }

    /// 把定长 UTF-16 字段解回 `String`（到第一个 NUL 为止）。
    fn decode_field(field: &[u16]) -> String {
        let end = field
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(field.len());
        String::from_utf16_lossy(&field[..end])
    }

    #[test]
    #[allow(unsafe_code)]
    fn balloon_data_carries_title_body_and_info_flags() {
        let built = deskmat_core::notify::Notification::new("同步完成", "3 项已更新");
        assert!(built.is_ok(), "内容合法");
        let Some(note) = built.ok() else {
            return;
        };
        let data = balloon_data(NOTIFYICONDATAW::default(), &note);

        assert!(data.uFlags.contains(NIF_INFO), "uFlags 必须带 NIF_INFO");
        assert_eq!(data.dwInfoFlags, NIIF_INFO);
        assert_eq!(decode_field(&data.szInfoTitle), "同步完成");
        assert_eq!(decode_field(&data.szInfo), "3 项已更新");
        // SAFETY: `Anonymous` 已在 `balloon_data` 里写入 `uTimeout`，按同一字段读回。
        let timeout = unsafe { data.Anonymous.uTimeout };
        assert_eq!(timeout, BALLOON_TIMEOUT_MS);
        assert_eq!(
            data.cbSize as usize,
            std::mem::size_of::<NOTIFYICONDATAW>(),
            "cbSize 必须与结构体实际大小一致"
        );
    }

    #[test]
    fn fill_field_truncates_and_keeps_terminator() {
        // 直接把超长文本塞进字段：写满时最后一个单元必须是 NUL，不得越界。
        let long: String = "栏".repeat(64);
        let mut field = [0u16; 64];
        fill_field(&mut field, &long);
        assert_eq!(field[63], 0, "末尾必须留 NUL");
        assert_eq!(
            decode_field(&field).chars().count(),
            63,
            "最多写 N-1 个单元"
        );

        // 短文本原样写入并补 NUL。
        let mut short = [0u16; 64];
        fill_field(&mut short, "ok");
        assert_eq!(decode_field(&short), "ok");
        assert_eq!(short[2], 0);
    }
}
