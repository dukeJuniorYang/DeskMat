//! 诊断快照：导出内容模型与脱敏决策（对应清单 E5.1 / E5.2）。
//!
//! 本模块只定义快照的数据结构、字段敏感分级与纯文本脱敏规则；
//! zip 打包、日志文件收集、系统信息读取、路径解析由组装层（shell）接入。
//! core 不引入第三方序列化 / 压缩依赖。

use crate::lifecycle::AppState;

/// 脱敏后在导出物中替换敏感值所用的占位文本。
pub const REDACTED: &str = "[redacted]";

/// 敏感字段名关键词（小写子串包含即判为敏感）。
const SENSITIVE_KEY_KEYWORDS: &[&str] = &[
    "token",
    "secret",
    "password",
    "passwd",
    "credential",
    "api_key",
    "apikey",
    "clipboard",
    "home",
    "path",
    "user",
    "username",
    "account",
];

/// 判断配置 / 日志字段名是否属于敏感类别。
///
/// 匹配基于小写子串包含，例如 `access_token`、`clipboard_content`、
/// `home_path`、`user_name` 都会被判为敏感。
pub fn is_sensitive_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    SENSITIVE_KEY_KEYWORDS
        .iter()
        .any(|keyword| lower.contains(keyword))
}

/// 系统信息（只保留脱敏后可安全导出的部分）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemInfo {
    /// 操作系统描述，如 `Windows 11`。
    pub os: String,
    /// 处理器架构，如 `x86_64`。
    pub arch: String,
}

/// 已加载插件的概要（不含插件私有数据）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPlugin {
    /// 插件唯一标识。
    pub id: String,
    /// 显示名称。
    pub name: String,
    /// 插件版本号。
    pub version: String,
}

/// 未能加载的插件概要（来源 / id / 失败原因）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailedPlugin {
    /// 解析出的插件 id（清单缺 id 时为 `None`）。
    pub id: Option<String>,
    /// 清单来源（目录名 / 文件名）。
    pub source: String,
    /// 失败原因明细。
    pub issues: Vec<String>,
}

impl FailedPlugin {
    /// 构造一条未加载插件概要。
    pub fn new(id: Option<String>, source: impl Into<String>, issues: Vec<String>) -> Self {
        Self {
            id,
            source: source.into(),
            issues,
        }
    }
}

/// 一条配置项；`sensitive` 显式标记敏感字段，与 [`is_sensitive_key`] 判定叠加。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigEntry {
    /// 配置键。
    pub key: String,
    /// 配置值。
    pub value: String,
    /// 是否显式标记为敏感。
    pub sensitive: bool,
}

impl ConfigEntry {
    /// 构造一条配置项。
    pub fn new(key: impl Into<String>, value: impl Into<String>, sensitive: bool) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            sensitive,
        }
    }

    /// 脱敏后的配置项：显式敏感或键名命中敏感类别时，值替换为 [`REDACTED`]；
    /// 非敏感值仍会经过已知敏感字面量（如用户目录）的替换。
    pub fn sanitized(&self, sensitive_literals: &[String]) -> Self {
        if self.sensitive || is_sensitive_key(&self.key) {
            Self {
                key: self.key.clone(),
                value: REDACTED.to_string(),
                sensitive: true,
            }
        } else {
            Self {
                key: self.key.clone(),
                value: redact_literals(&self.value, sensitive_literals),
                sensitive: false,
            }
        }
    }
}

/// 快照内附带的一段最近日志文本（落盘文件名与已脱敏文本）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogExcerpt {
    /// 日志文件名（不含目录）。
    pub file_name: String,
    /// 日志文本（已脱敏）。
    pub text: String,
}

/// 诊断快照：一键导出的内容模型。
///
/// 实际打包为 zip、收集最近日志、读取系统信息由 shell 层完成；
/// 导出前应调用 [`DiagnosticSnapshot::sanitized`] 得到脱敏副本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSnapshot {
    /// 应用版本号。
    pub app_version: String,
    /// 快照采集时的应用生命周期状态。
    pub app_state: AppState,
    /// 系统信息。
    pub system: SystemInfo,
    /// 已加载插件概要。
    pub plugins: Vec<LoadedPlugin>,
    /// 未能加载插件概要。
    pub failed_plugins: Vec<FailedPlugin>,
    /// 配置项（脱敏前）。
    pub config: Vec<ConfigEntry>,
    /// 最近日志片段（脱敏前）。
    pub logs: Vec<LogExcerpt>,
}

impl DiagnosticSnapshot {
    /// 以应用版本与系统信息构造空快照，插件 / 配置 / 日志随后填入；
    /// 生命周期状态默认为 [`AppState::Starting`]，装配层可在采集时覆盖。
    pub fn new(app_version: impl Into<String>, system: SystemInfo) -> Self {
        Self {
            app_version: app_version.into(),
            app_state: AppState::Starting,
            system,
            plugins: Vec::new(),
            failed_plugins: Vec::new(),
            config: Vec::new(),
            logs: Vec::new(),
        }
    }

    /// 生成脱敏副本：敏感配置值替换为占位符，日志文本中的 Bearer 令牌与
    /// 已知敏感字面量（如用户目录、用户名）被替换。`sensitive_literals`
    /// 由 shell 层根据运行环境收集传入。
    pub fn sanitized(&self, sensitive_literals: &[String]) -> Self {
        Self {
            app_version: self.app_version.clone(),
            app_state: self.app_state,
            system: self.system.clone(),
            plugins: self.plugins.clone(),
            failed_plugins: self.failed_plugins.clone(),
            config: self
                .config
                .iter()
                .map(|entry| entry.sanitized(sensitive_literals))
                .collect(),
            logs: self
                .logs
                .iter()
                .map(|excerpt| LogExcerpt {
                    file_name: excerpt.file_name.clone(),
                    text: redact_literals(&redact_secrets(&excerpt.text), sensitive_literals),
                })
                .collect(),
        }
    }
}

/// 自由文本中触发后续值脱敏的关键词（小写，词边界匹配）。
const SECRET_KEYWORDS: &[&str] = &[
    "bearer",
    "token",
    "secret",
    "password",
    "passwd",
    "credential",
];

/// 脱敏自由文本中的凭证：`Bearer <token>`、`<keyword> <token>`、`keyword=token`
/// 中的令牌值替换为 [`REDACTED`]；普通单词保留。
fn redact_secrets(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }

    let mut out = String::with_capacity(text.len());
    let mut pending_secret = false;

    for word in text.split_whitespace() {
        let lower = word.to_ascii_lowercase();
        let bare = lower.trim_matches(|c: char| !c.is_alphanumeric());

        if pending_secret {
            out.push_str(REDACTED);
            out.push(' ');
            pending_secret = false;
            continue;
        }

        if let Some(eq) = word.find('=') {
            let key = lower[..eq].trim_matches(|c: char| !c.is_alphanumeric());
            if SECRET_KEYWORDS.contains(&key) {
                out.push_str(&word[..eq + 1]);
                out.push_str(REDACTED);
                out.push(' ');
                continue;
            }
        }

        if SECRET_KEYWORDS.contains(&bare) {
            out.push_str(word);
            out.push(' ');
            pending_secret = true;
        } else {
            out.push_str(word);
            out.push(' ');
        }
    }

    out.pop();
    out
}

/// 把文本中出现的已知敏感字面量（用户目录、用户名等）替换为占位符。
fn redact_literals(text: &str, literals: &[String]) -> String {
    let mut out = text.to_string();
    for literal in literals {
        if !literal.is_empty() {
            out = out.replace(literal, REDACTED);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_sensitive_keys() {
        for key in [
            "access_token",
            "api_key",
            "password",
            "secret",
            "clipboard_content",
            "home_path",
            "user_name",
            "account_id",
        ] {
            assert!(is_sensitive_key(key), "应判定为敏感: {key}");
        }
    }

    #[test]
    fn keeps_normal_keys_non_sensitive() {
        for key in [
            "theme",
            "duration_ms",
            "enabled",
            "plugin_id",
            "max_log_files",
        ] {
            assert!(!is_sensitive_key(key), "不应判定为敏感: {key}");
        }
    }

    #[test]
    fn sensitive_key_match_is_case_insensitive() {
        assert!(is_sensitive_key("ACCESS_TOKEN"), "大写键名也应命中敏感类别");
        assert!(is_sensitive_key("ApiKey"), "混合大小写键名应命中敏感类别");
    }

    #[test]
    fn sensitive_config_entry_value_redacted() {
        let entry = ConfigEntry::new("access_token", "ghp_abcdef123456", false);
        let sanitized = entry.sanitized(&[]);
        assert_eq!(sanitized.value, REDACTED);
        assert!(sanitized.sensitive);
    }

    #[test]
    fn explicit_sensitive_entry_redacted_even_with_plain_key() {
        let entry = ConfigEntry::new("preference", "secret-value", true);
        let sanitized = entry.sanitized(&[]);
        assert_eq!(sanitized.value, REDACTED);
    }

    #[test]
    fn non_sensitive_entry_keeps_value() {
        let entry = ConfigEntry::new("theme", "dark", false);
        let sanitized = entry.sanitized(&[]);
        assert_eq!(sanitized.value, "dark");
        assert!(!sanitized.sensitive);
    }

    #[test]
    fn redacts_bearer_token_in_text() {
        let text = "Authorization: Bearer ghp_abcdef123456 next hop";
        let redacted = redact_secrets(text);
        assert_eq!(redacted, "Authorization: Bearer [redacted] next hop");
    }

    #[test]
    fn redacts_token_after_keyword() {
        let text = "login token ghp_xyz; retry";
        let redacted = redact_secrets(text);
        assert!(!redacted.contains("ghp_xyz"));
        assert!(redacted.contains(REDACTED));
    }

    #[test]
    fn redacts_equals_form_secret() {
        let redacted = redact_secrets("password=abc123");
        assert!(!redacted.contains("abc123"));
        assert!(redacted.contains(REDACTED));
    }

    #[test]
    fn empty_text_redacts_to_empty() {
        assert_eq!(redact_secrets(""), "");
    }

    #[test]
    fn empty_literal_is_skipped() {
        let text = "keep me";
        let redacted = redact_literals(text, &[String::new()]);
        assert_eq!(redacted, text, "空字面量不得触发替换");
    }

    #[test]
    fn redacts_known_literals_in_text() {
        let text = "config dir C:\\Users\\Alice\\AppData\\Roaming\\DeskMat";
        let redacted = redact_literals(text, &["C:\\Users\\Alice".to_string()]);
        assert_eq!(redacted, "config dir [redacted]\\AppData\\Roaming\\DeskMat");
    }

    #[test]
    fn sanitized_snapshot_strips_secrets_and_keeps_plugins() {
        let system = SystemInfo {
            os: "Windows 11".to_string(),
            arch: "x86_64".to_string(),
        };
        let mut snapshot = DiagnosticSnapshot::new("0.1.0", system);
        snapshot.app_state = AppState::Running;
        snapshot.plugins.push(LoadedPlugin {
            id: "pomodoro".to_string(),
            name: "Pomodoro".to_string(),
            version: "1.0.0".to_string(),
        });
        snapshot.config.push(ConfigEntry::new(
            "clipboard",
            "secret clipboard content",
            false,
        ));
        snapshot
            .config
            .push(ConfigEntry::new("theme", "dark", false));
        snapshot.logs.push(LogExcerpt {
            file_name: "deskmat.log".to_string(),
            text: "login token ghp_xyz; home C:\\Users\\Alice".to_string(),
        });

        let sanitized = snapshot.sanitized(&["C:\\Users\\Alice".to_string()]);

        let clipboard = sanitized
            .config
            .iter()
            .find(|e| e.key == "clipboard")
            .map(|e| e.value.clone());
        assert_eq!(clipboard, Some(REDACTED.to_string()));

        let theme = sanitized
            .config
            .iter()
            .find(|e| e.key == "theme")
            .map(|e| e.value.clone());
        assert_eq!(theme, Some("dark".to_string()));

        assert_eq!(sanitized.plugins.len(), 1);
        assert_eq!(sanitized.plugins[0].id, "pomodoro");
        assert_eq!(sanitized.app_state, AppState::Running);

        let log = &sanitized.logs[0].text;
        assert!(!log.contains("ghp_xyz"));
        assert!(!log.contains("Alice"));
        assert!(log.contains(REDACTED));
    }
}
