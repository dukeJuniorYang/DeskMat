//! 日志级别与级别过滤（对应清单 E1.1 / E1.2 / E1.3 的纯模型部分）。
//!
//! 本模块只定义级别、严重程度排序与最小级别过滤；实际日志订阅、落盘轮转和
//! 格式化输出由组装层（shell）接入。core 不引入第三方日志依赖。

use std::str::FromStr;

/// 日志级别，按严重程度由低到高排序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Level {
    /// 细粒度跟踪信息。
    Trace,
    /// 调试信息。
    Debug,
    /// 正常运行信息。
    Info,
    /// 警告。
    Warn,
    /// 错误。
    Error,
}

impl Level {
    /// 可读的级别名（小写）。
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Trace => "trace",
            Level::Debug => "debug",
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

impl FromStr for Level {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "trace" => Ok(Level::Trace),
            "debug" => Ok(Level::Debug),
            "info" => Ok(Level::Info),
            "warn" => Ok(Level::Warn),
            "error" => Ok(Level::Error),
            _ => Err(()),
        }
    }
}

/// 级别过滤器：低于最小级别的日志被丢弃。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelFilter {
    minimum: Level,
}

impl LevelFilter {
    /// 以最小级别构造过滤器。
    pub fn new(minimum: Level) -> Self {
        Self { minimum }
    }

    /// 从环境变量字符串读取最小级别；缺失或非法时回退到默认级别 [`Level::Info`]。
    pub fn from_env(var: &str) -> Self {
        let minimum = std::env::var(var)
            .ok()
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(Level::Info);
        Self { minimum }
    }

    /// 该级别是否满足过滤条件（允许被记录）。
    pub fn is_enabled(&self, level: Level) -> bool {
        level >= self.minimum
    }

    /// 当前最小级别。
    pub fn minimum(&self) -> Level {
        self.minimum
    }
}

impl Default for LevelFilter {
    fn default() -> Self {
        Self::new(Level::Info)
    }
}

/// 结构化字段值（类型化，避免裸字符串承载 `plugin_id` / `duration_ms` 等）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FieldValue {
    /// 文本值，如插件 id。
    Text(String),
    /// 整数数值，如耗时毫秒。
    Number(i64),
    /// 布尔值。
    Boolean(bool),
}

impl FieldValue {
    /// 渲染为可解析的纯文本值。
    pub fn as_str(&self) -> String {
        match self {
            FieldValue::Text(v) => v.clone(),
            FieldValue::Number(n) => n.to_string(),
            FieldValue::Boolean(b) => b.to_string(),
        }
    }
}

/// 一条日志上的结构化字段：键 + 类型化值。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogField {
    /// 字段名。
    pub key: String,
    /// 字段值。
    pub value: FieldValue,
}

impl LogField {
    /// 文本字段。
    pub fn text(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: FieldValue::Text(value.into()),
        }
    }

    /// 整数字段（如 `duration_ms`）。
    pub fn number(key: impl Into<String>, value: i64) -> Self {
        Self {
            key: key.into(),
            value: FieldValue::Number(value),
        }
    }

    /// 布尔字段。
    pub fn boolean(key: impl Into<String>, value: bool) -> Self {
        Self {
            key: key.into(),
            value: FieldValue::Boolean(value),
        }
    }

    /// 渲染为 `key=value` 纯文本，便于按字段过滤查询。
    pub fn as_key_value(&self) -> (String, String) {
        (self.key.clone(), self.value.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_ordered_by_severity() {
        assert!(Level::Trace < Level::Debug);
        assert!(Level::Debug < Level::Info);
        assert!(Level::Info < Level::Warn);
        assert!(Level::Warn < Level::Error);
    }

    #[test]
    fn parses_level_from_string() {
        assert_eq!("trace".parse::<Level>(), Ok(Level::Trace));
        assert_eq!("DEBUG".parse::<Level>(), Ok(Level::Debug));
        assert_eq!("info".parse::<Level>(), Ok(Level::Info));
        assert_eq!("warn".parse::<Level>(), Ok(Level::Warn));
        assert_eq!("Error".parse::<Level>(), Ok(Level::Error));
        assert_eq!("fatal".parse::<Level>(), Err(()));
    }

    #[test]
    fn as_str_roundtrips() {
        for level in [
            Level::Trace,
            Level::Debug,
            Level::Info,
            Level::Warn,
            Level::Error,
        ] {
            assert_eq!(level.as_str().parse::<Level>(), Ok(level));
        }
    }

    #[test]
    fn filter_drops_below_minimum() {
        let filter = LevelFilter::new(Level::Info);
        assert!(!filter.is_enabled(Level::Debug));
        assert!(!filter.is_enabled(Level::Trace));
        assert!(filter.is_enabled(Level::Info));
        assert!(filter.is_enabled(Level::Warn));
        assert!(filter.is_enabled(Level::Error));
    }

    #[test]
    fn default_filter_is_info() {
        let filter = LevelFilter::default();
        assert_eq!(filter.minimum(), Level::Info);
    }

    #[test]
    fn builds_typed_fields() {
        let plugin = LogField::text("plugin_id", "pomodoro");
        let duration = LogField::number("duration_ms", 128);
        let ok = LogField::boolean("ok", true);

        assert_eq!(
            plugin.as_key_value(),
            ("plugin_id".to_string(), "pomodoro".to_string())
        );
        assert_eq!(
            duration.as_key_value(),
            ("duration_ms".to_string(), "128".to_string())
        );
        assert_eq!(ok.as_key_value(), ("ok".to_string(), "true".to_string()));
    }

    #[test]
    fn field_value_renders_plain_text() {
        assert_eq!(FieldValue::Text("x".into()).as_str(), "x");
        assert_eq!(FieldValue::Number(7).as_str(), "7");
        assert_eq!(FieldValue::Boolean(false).as_str(), "false");
    }
}
