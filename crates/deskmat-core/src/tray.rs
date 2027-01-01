//! 系统托盘契约：图标、右键菜单与悬停提示。
//!
//! 托盘图标与窗口同属 UI 线程（同一套消息循环），因此本 trait **刻意不要求 `Send` /
//! `Sync`**；用户操作由平台层在消息过程里入队，编排层在消息循环每轮排空队列后处理。
//!
//! 文案一律由编排层按当前语言填进 [`TrayLabels`]，平台层不硬编码任何语言。

use crate::error::Result;

/// 悬停提示的最大可见字符数。
///
/// 托盘提示落在 `NOTIFYICONDATAW::szTip`（128 个 UTF-16 单元，含结尾 NUL），
/// 故正文最多 127 个字符；超长时按字符边界截断并补省略号。
pub const TOOLTIP_MAX_CHARS: usize = 127;

/// 托盘需要的界面文案。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayLabels {
    /// 悬停提示模板，可含 `{running}` / `{total}` 占位符。
    pub tooltip: String,
    /// 右键菜单「打开设置」。
    pub open_settings: String,
    /// 右键菜单「退出」。
    pub quit: String,
}

/// 用户在托盘图标上触发的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// 左键单击图标，或选择菜单「打开设置」。
    OpenSettings,
    /// 选择菜单「退出」。
    Quit,
}

/// 系统托盘宿主。**只在 UI 线程使用。**
pub trait TrayHost {
    /// 按给定文案装上托盘图标与右键菜单；重复调用等价于更新文案后重装。
    fn install(&self, labels: &TrayLabels) -> Result<()>;

    /// 更新悬停提示（已渲染好的文本）；未安装时为空操作。
    fn set_tooltip(&self, tooltip: &str) -> Result<()>;

    /// 排空用户操作命令队列，按发生顺序返回。
    fn poll_commands(&self) -> Vec<TrayCommand>;
}

/// 渲染悬停提示：先替换 `{running}` / `{total}`，再按托盘上限截断。
///
/// 模板里没有占位符时原样保留（允许纯静态提示如 `DeskMat`）。
pub fn render_tooltip(template: &str, running: usize, total: usize) -> String {
    let running_text = running.to_string();
    let total_text = total.to_string();
    let rendered = template
        .replace("{running}", &running_text)
        .replace("{total}", &total_text);
    truncate_chars(&rendered, TOOLTIP_MAX_CHARS)
}

/// 按字符（不按字节）截断，超长时以省略号收尾，保证不切开多字节字符。
fn truncate_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let keep = max.saturating_sub(1);
    let mut truncated: String = text.chars().take(keep).collect();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_replaces_running_and_total_placeholders() {
        let rendered = render_tooltip("DeskMat · {running}/{total} 个插件运行中", 3, 5);
        assert_eq!(rendered, "DeskMat · 3/5 个插件运行中");
    }

    #[test]
    fn tooltip_without_placeholders_is_kept_as_is() {
        assert_eq!(render_tooltip("DeskMat", 0, 0), "DeskMat");
        assert_eq!(render_tooltip("", 0, 0), "");
    }

    #[test]
    fn tooltip_truncates_by_chars_not_bytes() {
        // 每个字符都是 3 字节的 CJK：按字节截断会切出非法 UTF-8。
        let long = "栏".repeat(TOOLTIP_MAX_CHARS + 10);
        let rendered = render_tooltip(&long, 0, 0);
        assert_eq!(rendered.chars().count(), TOOLTIP_MAX_CHARS);
        assert!(rendered.ends_with('…'));
        assert!(rendered
            .chars()
            .take(TOOLTIP_MAX_CHARS - 1)
            .all(|c| c == '栏'));
    }

    #[test]
    fn tooltip_at_exact_limit_is_not_truncated() {
        let exact = "栏".repeat(TOOLTIP_MAX_CHARS);
        let rendered = render_tooltip(&exact, 0, 0);
        assert_eq!(rendered, exact);
        assert!(!rendered.ends_with('…'));
    }

    #[test]
    fn labels_default_to_empty_strings() {
        let labels = TrayLabels::default();
        assert!(labels.tooltip.is_empty());
        assert!(labels.open_settings.is_empty());
        assert!(labels.quit.is_empty());
    }
}
