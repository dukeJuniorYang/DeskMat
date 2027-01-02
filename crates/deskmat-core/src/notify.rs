//! 插件系统通知的内容契约：校验、清洗、截断与队列上限。
//!
//! 本模块只做「一段文本能不能变成一条通知」的纯决策，不碰任何平台 API；
//! 真正把通知弹到托盘上的是 [`crate::tray::TrayHost::show_notification`]。
//!
//! ## 为什么校验放在 core
//!
//! 通知内容来自插件（不可信输入），需要统一收敛：标题非空、控制字符不得带进系统
//! 通知区、长度不超系统字段容量。这些规则在 core 里用纯函数表达即可单测，
//! 平台层只负责把它们塞进 `NOTIFYICONDATAW`。
//!
//! ## 容量口径
//!
//! 托盘气泡走 `NOTIFYICONDATAW`：`szInfoTitle` 是 64 个 UTF-16 单元、
//! `szInfo` 是 256 个，都要留结尾 NUL，故可见字符上限分别是 63 / 255
//! （与 [`crate::tray::TOOLTIP_MAX_CHARS`] 同口径：按字符而非字节截断）。

use crate::error::{Error, Result};

/// 通知标题最大字符数（`szInfoTitle` 64 单元减去结尾 NUL）。
pub const NOTIFY_TITLE_MAX_CHARS: usize = 63;

/// 通知正文最大字符数（`szInfo` 256 单元减去结尾 NUL）。
pub const NOTIFY_BODY_MAX_CHARS: usize = 255;

/// 单个插件待发通知队列的容量；超出后丢最旧的一条（防止插件一次刷屏淹没通知区）。
pub const NOTIFY_PENDING_MAX: usize = 8;

/// 一条已校验的系统通知。
///
/// 只能经 [`Notification::new`] 构造，构造成功即意味着内容已清洗且不超系统字段上限。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    title: String,
    body: String,
}

impl Notification {
    /// 校验并清洗标题 / 正文。
    ///
    /// 规则：控制字符替换为空格、连续空白折叠为单个空格（气泡是单行文本）、
    /// 超长按字符边界截断并补 `…`；标题清洗后为空则拒绝（不允许「无标题通知」）。
    /// 正文允许为空（只发一行标题）。
    pub fn new(title: &str, body: &str) -> Result<Self> {
        let title = normalize(title, NOTIFY_TITLE_MAX_CHARS);
        if title.is_empty() {
            return Err(Error::InvalidArgument("通知标题不得为空".into()));
        }
        Ok(Self {
            title,
            body: normalize(body, NOTIFY_BODY_MAX_CHARS),
        })
    }

    /// 清洗后的标题。
    pub fn title(&self) -> &str {
        &self.title
    }

    /// 清洗后的正文（可能为空串）。
    pub fn body(&self) -> &str {
        &self.body
    }
}

/// 清洗单段文本：控制字符 → 空格、空白折叠、按字符截断。
fn normalize(text: &str, max: usize) -> String {
    let mut folded = String::with_capacity(text.len().min(max * 4));
    let mut last_was_space = true; // 顺手吃掉前导空白
    for ch in text.chars() {
        // 换行 / 制表 / 其它控制字符在单行气泡里一律视为分隔空白。
        let ch = if ch.is_control() { ' ' } else { ch };
        if ch == ' ' {
            if last_was_space {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        folded.push(ch);
    }
    let trimmed = folded.trim_end();
    truncate_chars(trimmed, max)
}

/// 按字符截断，超长时以省略号收尾（不切开多字节字符）。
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
    fn empty_or_blank_title_is_rejected() {
        assert!(Notification::new("", "正文").is_err());
        assert!(Notification::new("   \t\r\n", "正文").is_err());
    }

    #[test]
    fn body_may_be_empty_but_title_is_kept() {
        let built = Notification::new("备份完成", "");
        assert!(built.is_ok(), "只有标题的通知应当合法");
        if let Ok(note) = built {
            assert_eq!(note.title(), "备份完成");
            assert_eq!(note.body(), "");
        }
    }

    #[test]
    fn control_chars_are_replaced_and_whitespace_folded() {
        let built = Notification::new(
            "  同步	完成

请查看 ",
            "  3 项
已更新  ",
        );
        assert!(built.is_ok(), "清洗后应合法");
        if let Ok(note) = built {
            assert_eq!(note.title(), "同步 完成 请查看");
            assert_eq!(note.body(), "3 项 已更新");
        }
    }

    #[test]
    fn overlong_text_is_truncated_by_chars_not_bytes() {
        // 每个字符 3 字节：按字节截断会切出非法 UTF-8。
        let long = "栏".repeat(NOTIFY_TITLE_MAX_CHARS + 5);
        let body = "文".repeat(NOTIFY_BODY_MAX_CHARS + 5);
        let built = Notification::new(&long, &body);
        assert!(built.is_ok(), "超长文本截断后应合法");
        if let Ok(note) = built {
            assert_eq!(note.title().chars().count(), NOTIFY_TITLE_MAX_CHARS);
            assert!(note.title().ends_with('…'));
            assert_eq!(note.body().chars().count(), NOTIFY_BODY_MAX_CHARS);
            assert!(note.body().ends_with('…'));
        }
    }

    #[test]
    fn text_at_exact_limit_is_not_truncated() {
        let exact = "栏".repeat(NOTIFY_TITLE_MAX_CHARS);
        let built = Notification::new(&exact, "同");
        assert!(built.is_ok(), "恰好上限应合法");
        if let Ok(note) = built {
            assert_eq!(note.title(), exact);
            assert!(!note.title().ends_with('…'));
        }
    }

    #[test]
    fn limits_match_tray_balloon_field_capacity() {
        // szInfoTitle 64 / szInfo 256 个 UTF-16 单元，各留一位结尾 NUL。
        assert_eq!(NOTIFY_TITLE_MAX_CHARS, 64 - 1);
        assert_eq!(NOTIFY_BODY_MAX_CHARS, 256 - 1);
    }
}
