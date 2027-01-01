//! 命令行（CLI）控制台的 Win32 实现。
//!
//! 对应 [`deskmat_core::console::ConsoleHost`]。
//!
//! DeskMat 自身是 GUI 子系统进程、不带控制台，所以这里**起一个独立进程**承载命令行：
//! `CREATE_NEW_CONSOLE` 让系统为它新建控制台窗口，之后「隐藏」只是 `ShowWindow(SW_HIDE)`，
//! 进程与会话现场都保留，再点一次 `SW_SHOW` 即可唤回。
//!
//! # 窗口归属
//!
//! 控制台窗口不属于 DeskMat 的子窗口，需要反查句柄：
//!
//! 1. 优先按子进程 pid 命中经典控制台窗口（`ConsoleWindowClass`，即 conhost 托管）；
//! 2. 若系统的「默认终端应用程序」是 Windows 终端，控制台会话被交接给现有的
//!    `WindowsTerminal.exe` 进程（窗口类 `CASCADIA_HOSTING_WINDOW_CLASS`，pid 不是子进程），
//!    这时改为「启动前后对比」：记录启动前的可见窗口集合，取出新出现的那个。
//!
//! 两种映射都不成立（例如 Windows 终端把新会话塞进已有窗口的新标签页）时返回错误，由编排层
//! 落日志提示，不静默假装成功。

use deskmat_core::console::{plan_step, ConsoleHost, ConsoleLaunch, ConsoleRequest, ConsoleStep};
use deskmat_core::error::{Error, Result};
use std::collections::HashSet;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{BOOL, HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, IsWindow, IsWindowVisible,
    SetForegroundWindow, ShowWindow, SW_HIDE, SW_SHOW,
};

/// `CreateProcess` 的 `CREATE_NEW_CONSOLE`：为新进程分配独立控制台窗口。
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

/// 经典控制台窗口类（conhost 托管）。
const CONSOLE_CLASS: &str = "ConsoleWindowClass";
/// Windows 终端窗口类（默认终端为 Windows 终端时的宿主窗口）。
const TERMINAL_CLASS: &str = "CASCADIA_HOSTING_WINDOW_CLASS";

/// 启动后等待控制台窗口出现的轮询间隔与总预算。
const WINDOW_POLL_INTERVAL: Duration = Duration::from_millis(100);
const WINDOW_POLL_BUDGET: Duration = Duration::from_secs(5);

/// 一个候选的顶层窗口句柄（用于启动前后对比）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WindowProbe {
    hwnd: HWND,
    pid: u32,
}

/// 控制台宿主：持有子进程与反查到的窗口句柄。
///
/// 隐藏只是把窗口收起来；[`Win32Console`] 被丢弃时**不结束**控制台进程，避免销毁用户现场
/// （需要彻底关闭时由用户在控制台窗口里 `exit`）。
#[derive(Debug, Default)]
pub struct Win32Console {
    child: Option<Child>,
    window: Option<HWND>,
}

impl Win32Console {
    /// 创建一个尚未启动控制台的宿主。
    pub fn new() -> Self {
        Self::default()
    }

    /// 当前跟踪的子进程 pid（未启动时为 `None`）。
    #[allow(dead_code)]
    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(Child::id)
    }

    /// 启动控制台进程并反查窗口句柄。
    fn launch(&mut self, launch: &ConsoleLaunch) -> Result<()> {
        let before = candidate_windows();
        let child = Command::new(launch.program())
            .args(launch.args())
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|err| {
                Error::Platform(format!(
                    "启动命令行程序失败（{}）：{err}",
                    launch.command_line()
                ))
            })?;
        let pid = child.id();
        self.child = Some(child);
        self.window = Some(wait_for_window(pid, &before, launch)?);
        Ok(())
    }

    /// 统一把窗口显示 / 隐藏，并在句柄失效时清空跟踪状态。
    #[allow(unsafe_code)]
    fn set_visible(&mut self, visible: bool) -> Result<()> {
        let Some(hwnd) = self.window else {
            return Err(Error::InvalidState(
                "控制台尚未启动，没有可显隐的窗口".into(),
            ));
        };
        // SAFETY: hwnd 来自 EnumWindows 反查，调用前用 IsWindow 复核有效性。
        unsafe {
            if !IsWindow(hwnd).as_bool() {
                self.window = None;
                return Err(Error::InvalidState("控制台窗口已失效".into()));
            }
            let _ = ShowWindow(hwnd, if visible { SW_SHOW } else { SW_HIDE });
            if visible {
                let _ = SetForegroundWindow(hwnd);
            }
        }
        Ok(())
    }
}

impl ConsoleHost for Win32Console {
    #[allow(unsafe_code)]
    fn is_visible(&self) -> bool {
        let Some(hwnd) = self.window else {
            return false;
        };
        // SAFETY: 句柄可能已随子进程退出而失效，IsWindow 先复核再取可见性。
        unsafe { IsWindow(hwnd).as_bool() && IsWindowVisible(hwnd).as_bool() }
    }

    fn apply(&mut self, launch: &ConsoleLaunch, request: ConsoleRequest) -> Result<()> {
        match plan_step(
            self.child.is_some() && self.window.is_some(),
            self.is_visible(),
            request,
        ) {
            Some(ConsoleStep::Launch) => self.launch(launch),
            Some(ConsoleStep::Show) => self.set_visible(true),
            Some(ConsoleStep::Hide) => self.set_visible(false),
            None => Ok(()),
        }
    }
}

/// 枚举当前可见、且类名属于「控制台宿主」的顶层窗口。
#[allow(unsafe_code)]
fn candidate_windows() -> Vec<WindowProbe> {
    let mut found = Vec::new();
    // SAFETY: 回调只读写入本地 Vec；EnumWindows 在调用返回前完成枚举。
    unsafe {
        let _ = EnumWindows(
            Some(collect_candidate),
            LPARAM(&mut found as *mut Vec<WindowProbe> as isize),
        );
    }
    found
}

#[allow(unsafe_code)]
unsafe extern "system" fn collect_candidate(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: lparam 由 `candidate_windows` 传入，指向存活到 EnumWindows 返回的 Vec。
    unsafe {
        let list = &mut *(lparam.0 as *mut Vec<WindowProbe>);
        if !IsWindowVisible(hwnd).as_bool() {
            return true.into();
        }
        if !is_console_host_window(hwnd) {
            return true.into();
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
        list.push(WindowProbe { hwnd, pid });
    }
    true.into()
}

/// 判断窗口类名是否属于控制台宿主（经典 conhost 或 Windows 终端）。
#[allow(unsafe_code)]
fn is_console_host_window(hwnd: HWND) -> bool {
    let mut buffer = [0u16; 64];
    // SAFETY: buffer 为本地定长数组，长度按元素数传入。
    let len = unsafe { GetClassNameW(hwnd, &mut buffer) };
    if len <= 0 {
        return false;
    }
    let class = String::from_utf16_lossy(&buffer[..len as usize]);
    class == CONSOLE_CLASS || class == TERMINAL_CLASS
}

/// 轮询等待控制台窗口出现：先按子进程 pid 命中，再退回「启动前后对比」找新窗口。
fn wait_for_window(pid: u32, before: &[WindowProbe], launch: &ConsoleLaunch) -> Result<HWND> {
    let known: HashSet<isize> = before.iter().map(|probe| probe.hwnd.0 as isize).collect();
    let deadline = Instant::now() + WINDOW_POLL_BUDGET;
    loop {
        let windows = candidate_windows();
        if let Some(probe) = windows.iter().find(|probe| probe.pid == pid) {
            return Ok(probe.hwnd);
        }
        if let Some(probe) = windows
            .iter()
            .find(|probe| !known.contains(&(probe.hwnd.0 as isize)))
        {
            return Ok(probe.hwnd);
        }
        if Instant::now() >= deadline {
            return Err(Error::Platform(format!(
                "命令行程序已启动，但未找到它的控制台窗口（{}）；\
                 若默认终端为 Windows 终端并把新会话并入已有窗口，请改用 conhost 或调整终端设置",
                launch.command_line()
            )));
        }
        sleep(WINDOW_POLL_INTERVAL);
    }
}
