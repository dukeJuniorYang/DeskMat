//! 组装层国际化：语言检测、资源目录加载与占位符格式化。
//!
//! 所有面向用户的界面文案集中存放在 `resources/i18n/<locale>.json`；代码只通过 key 取词，
//! 平台层设置面板也由本模块注入文案，不自行硬编码具体语言。

use std::collections::BTreeMap;

/// 支持的语言。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Locale {
    /// 简体中文。
    ZhCn,
    /// 英文。
    EnUs,
}

impl Locale {
    /// 解析语言标识（支持 `zh-CN` / `zh_*` 与 `en-US` / `en_*`）。
    pub fn parse(raw: &str) -> Option<Self> {
        let normalized = raw.to_ascii_lowercase();
        if normalized.starts_with("zh") {
            Some(Self::ZhCn)
        } else if normalized.starts_with("en") {
            Some(Self::EnUs)
        } else {
            None
        }
    }

    /// 检测当前语言：优先配置项 `locale`，其次 `DESKMAT_LOCALE` 环境变量，
    /// 再次系统用户区域语言，最后回退中文。
    ///
    /// 配置值为 `auto`（或缺省/非法）时视为未显式指定，继续向后回退；
    /// 显式 `zh-CN` / `en-US`（及 `zh`* / `en`* 前缀）直接命中。
    pub fn resolve(configured: Option<&str>) -> Self {
        if let Some(raw) = configured {
            if let Some(locale) = Self::parse(raw) {
                return locale;
            }
            // `auto` 或未识别值：继续向后回退链。
        }
        if let Ok(raw) = std::env::var("DESKMAT_LOCALE") {
            if let Some(locale) = Self::parse(&raw) {
                return locale;
            }
        }
        if let Some(locale) = Self::parse(&system_locale_name()) {
            return locale;
        }
        Self::ZhCn
    }

    /// 检测当前语言（不读取配置项，等价于 `resolve(None)`）。
    pub fn detect() -> Self {
        Self::resolve(None)
    }
}

#[cfg(windows)]
fn system_locale_name() -> String {
    // SAFETY: 缓冲区在栈上有效，API 写入至多 len 个 UTF-16 单元并返回含结尾 NUL 的长度。
    #[allow(unsafe_code)]
    unsafe {
        let mut buffer = [0u16; 85];
        let len = windows::Win32::Globalization::GetUserDefaultLocaleName(&mut buffer);
        if len > 0 {
            let units = usize::try_from(len - 1).unwrap_or(0);
            String::from_utf16_lossy(&buffer[..units.min(buffer.len())])
        } else {
            String::new()
        }
    }
}

#[cfg(not(windows))]
fn system_locale_name() -> String {
    String::new()
}

/// 某一语言下的资源目录。
#[derive(Debug, Clone)]
pub struct Messages {
    entries: BTreeMap<String, String>,
}

impl Messages {
    /// 加载指定语言的内嵌资源；缺失或损坏的资源会退化为空表（由测试保证表完整）。
    pub fn for_locale(locale: Locale) -> Self {
        let raw = match locale {
            Locale::ZhCn => include_str!("../resources/i18n/zh-CN.json"),
            Locale::EnUs => include_str!("../resources/i18n/en-US.json"),
        };
        let entries = serde_json::from_str::<BTreeMap<String, String>>(raw).unwrap_or_default();
        Self { entries }
    }

    /// 按当前环境检测结果加载资源。
    pub fn detect() -> Self {
        Self::for_locale(Locale::detect())
    }

    /// 按 key 取词；缺失时回退为 key 本身，避免界面空白。
    pub fn text(&self, key: &str) -> String {
        self.entries
            .get(key)
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    /// 按 key 取词；缺失时使用调用方提供的回退文案。
    pub fn text_or(&self, key: &str, fallback: &str) -> String {
        self.entries
            .get(key)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }

    /// 按 key 取词并替换 `{name}` 占位符。
    pub fn format(&self, key: &str, args: &[(&str, &str)]) -> String {
        let mut rendered = self.text(key);
        for (name, value) in args {
            rendered = rendered.replace(&format!("{{{name}}}"), value);
        }
        rendered
    }

    #[cfg(test)]
    fn keys(&self) -> Vec<&str> {
        self.entries.keys().map(String::as_str).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_parse_accepts_common_tags() {
        assert_eq!(Locale::parse("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::parse("zh_TW"), Some(Locale::ZhCn));
        assert_eq!(Locale::parse("en-US"), Some(Locale::EnUs));
        assert_eq!(Locale::parse("en"), Some(Locale::EnUs));
        assert_eq!(Locale::parse("fr-FR"), None);
    }

    #[test]
    fn resolve_prefers_explicit_configured_locale() {
        assert_eq!(Locale::resolve(Some("en-US")), Locale::EnUs);
        assert_eq!(Locale::resolve(Some("zh-CN")), Locale::ZhCn);
        assert_eq!(Locale::resolve(Some("en")), Locale::EnUs);
    }

    #[test]
    fn resolve_auto_is_not_an_explicit_language() {
        // `auto` 与未识别值不被当作显式语言，进入 env / 系统区域回退链；
        // 最终取值受环境影响，这里只断言它不被 parse 直接命中。
        assert!(Locale::parse("auto").is_none());
        assert!(Locale::parse("").is_none());
    }

    #[test]
    fn catalogs_cover_same_keys_and_format_placeholders() {
        let zh = Messages::for_locale(Locale::ZhCn);
        let en = Messages::for_locale(Locale::EnUs);
        assert!(!zh.keys().is_empty(), "中文资源不得为空");
        assert_eq!(zh.keys(), en.keys(), "中英文资源 key 必须一一对应");
        assert_eq!(
            zh.format("settings.status.saved", &[("count", "3")]),
            "已保存 3 项，已通知插件"
        );
        assert_eq!(
            en.format("settings.status.save_failed", &[("error", "bad")]),
            "Save failed: bad"
        );
        assert_eq!(zh.text("missing.key").as_str(), "missing.key");
    }
}
