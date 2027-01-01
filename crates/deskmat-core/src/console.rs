//! 命令行（CLI）控制台宿主端口。
//!
//! DeskMat 以 GUI 子系统启动（见 `deskmat-shell/src/main.rs` 的 `windows_subsystem`），
//! 自身不带控制台。设置面板的「打开命令行」按钮按需拉起一个独立控制台窗口，再点一次只把
//! 该窗口隐藏而不结束进程，以便保留会话现场。
//!
//! 本模块只承载**纯逻辑**：启动参数的解析与校验、按当前状态推导平台层要执行的一步动作，
//! 以及 [`ConsoleHost`] 端口契约。真正的 Win32 实现（`CREATE_NEW_CONSOLE` 启动、
//! `ShowWindow` 显隐）在平台层，便于在无窗口的测试环境里替换为 [`NullConsole`]。

use crate::error::Result;

/// 未配置命令行程序时使用的默认程序（Windows 自带的 PowerShell 5.1）。
pub const DEFAULT_CONSOLE_PROGRAM: &str = "powershell.exe";
/// 未配置参数时使用的默认参数：不打印版权标志、命令结束后保留窗口。
pub const DEFAULT_CONSOLE_ARGS: &str = "-NoLogo -NoExit";

/// 一次控制台启动请求：程序与参数已由配置值解析完成。
///
/// 配置项 `console.program` / `console.args` 都是自由文本，空值回退默认值；参数按空白切分，
/// 不处理引号分组（与「一条命令行原样传给程序」的直觉一致，需要引号时请在程序侧处理）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleLaunch {
    program: String,
    args: Vec<String>,
}

impl ConsoleLaunch {
    /// 用配置里的程序与参数构造启动描述，缺省 / 空白时回退到默认 PowerShell。
    pub fn resolve(program: Option<&str>, args: Option<&str>) -> Self {
        let program = program.map(str::trim).filter(|text| !text.is_empty());
        let program = program.unwrap_or(DEFAULT_CONSOLE_PROGRAM).to_string();
        let args_text = args.map(str::trim).filter(|text| !text.is_empty());
        let args = match args_text {
            Some(text) => text.split_whitespace().map(str::to_string).collect(),
            None => DEFAULT_CONSOLE_ARGS
                .split_whitespace()
                .map(str::to_string)
                .collect(),
        };
        Self { program, args }
    }

    /// 默认启动描述（PowerShell + 默认参数）。
    pub fn default_launch() -> Self {
        Self::resolve(None, None)
    }

    /// 命令行程序（可执行文件名或绝对路径）。
    pub fn program(&self) -> &str {
        &self.program
    }

    /// 传给程序的参数（已按空白切分）。
    pub fn args(&self) -> &[String] {
        &self.args
    }

    /// 供 Tooltip / 日志展示的单行命令行预览。
    pub fn command_line(&self) -> String {
        if self.args.is_empty() {
            return self.program.clone();
        }
        format!("{} {}", self.program, self.args.join(" "))
    }
}

impl Default for ConsoleLaunch {
    fn default() -> Self {
        Self::default_launch()
    }
}

/// 用户发起的控制台请求（按钮 / 将来可能的快捷键与托盘菜单共用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleRequest {
    /// 可见则隐藏、隐藏则显示、未启动则启动（「打开命令行」按钮的默认语义）。
    Toggle,
    /// 显式要求显示（未启动时启动）。
    Show,
    /// 显式要求隐藏（未启动时什么都不做）。
    Hide,
}

/// 平台层要执行的一步动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsoleStep {
    /// 按 [`ConsoleLaunch`] 启动控制台并显示。
    Launch,
    /// 控制台已启动但被隐藏：把窗口重新显示出来并置于前台。
    Show,
    /// 控制台当前可见：把窗口隐藏，进程保持存活。
    Hide,
}

/// 依「是否存活 / 是否可见」与请求推导下一步动作；当前状态已满足请求时返回 `None`（幂等）。
///
/// 这条推导刻意做成纯函数：平台层只需按返回的步骤调用 Win32，状态一致性由单测覆盖。
pub fn plan_step(running: bool, visible: bool, request: ConsoleRequest) -> Option<ConsoleStep> {
    match (running, visible, request) {
        // 未启动：显示类请求一律走启动；隐藏类请求无事可做。
        (false, _, ConsoleRequest::Show | ConsoleRequest::Toggle) => Some(ConsoleStep::Launch),
        (false, _, ConsoleRequest::Hide) => None,
        // 已启动且可见：隐藏请求收起窗口，显示请求已是目标态。
        (true, true, ConsoleRequest::Hide | ConsoleRequest::Toggle) => Some(ConsoleStep::Hide),
        (true, true, ConsoleRequest::Show) => None,
        // 已启动但隐藏：显示请求唤出，隐藏请求已是目标态。
        (true, false, ConsoleRequest::Show | ConsoleRequest::Toggle) => Some(ConsoleStep::Show),
        (true, false, ConsoleRequest::Hide) => None,
    }
}

/// 控制台宿主端口：平台层实现真正的进程与窗口操作，测试可用 [`NullConsole`] 替身。
pub trait ConsoleHost {
    /// 控制台窗口当前是否可见；未启动或进程已退出时为 `false`。
    fn is_visible(&self) -> bool;

    /// 按请求执行一步动作：必要时启动、显示或隐藏控制台窗口。
    ///
    /// # Errors
    ///
    /// 启动进程失败、找不到控制台窗口或窗口显隐调用失败时返回平台错误。
    fn apply(&mut self, launch: &ConsoleLaunch, request: ConsoleRequest) -> Result<()>;
}

/// 不做任何实际动作的控制台宿主（用于无窗口环境与单测）。
#[derive(Debug, Default)]
pub struct NullConsole;

impl ConsoleHost for NullConsole {
    fn is_visible(&self) -> bool {
        false
    }

    fn apply(&mut self, _launch: &ConsoleLaunch, _request: ConsoleRequest) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_falls_back_to_powershell_defaults() {
        let launch = ConsoleLaunch::resolve(None, None);
        assert_eq!(launch.program(), DEFAULT_CONSOLE_PROGRAM);
        assert_eq!(launch.args(), ["-NoLogo", "-NoExit"]);
        assert_eq!(
            launch.command_line(),
            "powershell.exe -NoLogo -NoExit",
            "预览应拼成可直接阅读的一行"
        );
    }

    #[test]
    fn resolve_keeps_configured_program_and_splits_args() {
        let launch = ConsoleLaunch::resolve(Some("  cmd.exe "), Some("/k cd /d C:\\Work"));
        assert_eq!(launch.program(), "cmd.exe");
        assert_eq!(launch.args(), ["/k", "cd", "/d", "C:\\Work"]);
        assert_eq!(launch.command_line(), "cmd.exe /k cd /d C:\\Work");
    }

    #[test]
    fn resolve_treats_blank_values_as_missing() {
        let blank_program = ConsoleLaunch::resolve(Some("   "), Some("-NoExit"));
        assert_eq!(blank_program.program(), DEFAULT_CONSOLE_PROGRAM);
        assert_eq!(blank_program.args(), ["-NoExit"]);

        let blank_args = ConsoleLaunch::resolve(Some("wt.exe"), Some("  "));
        assert_eq!(blank_args.program(), "wt.exe");
        assert_eq!(blank_args.args(), ["-NoLogo", "-NoExit"]);
    }

    #[test]
    fn command_line_of_bare_program_has_no_trailing_space() {
        let launch = ConsoleLaunch::resolve(None, Some(" "));
        assert_eq!(launch.command_line(), "powershell.exe -NoLogo -NoExit");
    }

    #[test]
    fn plan_launches_when_console_is_not_running() {
        assert_eq!(
            plan_step(false, false, ConsoleRequest::Toggle),
            Some(ConsoleStep::Launch)
        );
        assert_eq!(
            plan_step(false, false, ConsoleRequest::Show),
            Some(ConsoleStep::Launch)
        );
        assert_eq!(plan_step(false, false, ConsoleRequest::Hide), None);
    }

    #[test]
    fn plan_toggles_visibility_of_a_running_console() {
        assert_eq!(
            plan_step(true, true, ConsoleRequest::Toggle),
            Some(ConsoleStep::Hide)
        );
        assert_eq!(
            plan_step(true, false, ConsoleRequest::Toggle),
            Some(ConsoleStep::Show)
        );
        assert_eq!(plan_step(true, true, ConsoleRequest::Show), None);
        assert_eq!(plan_step(true, false, ConsoleRequest::Hide), None);
        assert_eq!(
            plan_step(true, true, ConsoleRequest::Hide),
            Some(ConsoleStep::Hide)
        );
        assert_eq!(
            plan_step(true, false, ConsoleRequest::Show),
            Some(ConsoleStep::Show)
        );
    }

    #[test]
    fn null_console_stays_invisible_and_accepts_requests() -> Result<()> {
        let mut console = NullConsole;
        console.apply(&ConsoleLaunch::default_launch(), ConsoleRequest::Toggle)?;
        assert!(!console.is_visible());
        Ok(())
    }
}
