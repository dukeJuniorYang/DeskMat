//! 日志级别、过滤、结构化字段与保留策略（对应清单 E1 / E3 / E2 的纯模型部分）。
//!
//! 本模块只定义类型与纯决策；实际日志订阅、落盘轮转、文件删除由组装层（shell）
//! 通过文件系统接入。core 不引入第三方日志依赖。

use std::str::FromStr;
use std::time::{Duration, SystemTime};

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

/// 单个日志文件的信息（供保留策略做淘汰判断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogFileStat {
    /// 文件名。
    pub name: String,
    /// 文件大小（字节）。
    pub size: u64,
    /// 最后修改时间。
    pub last_modified: SystemTime,
}

/// 日志保留策略：总量上限与按天数保留。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetentionPolicy {
    /// 全部日志文件允许的总字节数上限。
    pub max_total_bytes: u64,
    /// 保留最近多少天的日志；超出的最旧文件优先删除。
    pub retain_days: u64,
}

impl RetentionPolicy {
    /// 以总量上限与保留天数构造策略。
    pub fn new(max_total_bytes: u64, retain_days: u64) -> Self {
        Self {
            max_total_bytes,
            retain_days,
        }
    }

    /// 依据策略计算需要删除的文件名列表。
    ///
    /// 先删除超过保留天数的文件；若剩余总量仍超过上限，按最旧优先淘汰，
    /// 直到总量回落到上限以内。`now` 为当前时间，便于测试可控。
    pub fn evict_list(&self, files: &[LogFileStat], now: SystemTime) -> Vec<String> {
        let mut sorted: Vec<&LogFileStat> = files.iter().collect();
        sorted.sort_by_key(|f| f.last_modified);

        let age_limit = Duration::from_secs(self.retain_days.saturating_mul(86_400));
        let mut kept: Vec<&LogFileStat> = Vec::new();
        let mut total: u64 = 0;
        let mut evict = Vec::new();

        for file in sorted {
            let too_old = now
                .duration_since(file.last_modified)
                .ok()
                .map(|age| age > age_limit)
                .unwrap_or(false);

            if too_old {
                evict.push(file.name.clone());
                continue;
            }

            kept.push(file);
            total += file.size;
        }

        // 总量超限时淘汰最旧的文件，直到回落到上限以内。
        while total > self.max_total_bytes {
            let oldest = kept.remove(0);
            evict.push(oldest.name.clone());
            total -= oldest.size;
        }

        evict
    }
}

impl Default for RetentionPolicy {
    /// 默认：总量上限 100 MiB，保留最近 7 天。
    fn default() -> Self {
        Self::new(100 * 1024 * 1024, 7)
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

    #[test]
    fn evicts_files_past_retain_days() {
        let now = SystemTime::now();
        let old = now - Duration::from_secs(20 * 86_400);
        let recent = now - Duration::from_secs(600);
        let files = [
            LogFileStat {
                name: "old.log".into(),
                size: 100,
                last_modified: old,
            },
            LogFileStat {
                name: "recent.log".into(),
                size: 100,
                last_modified: recent,
            },
        ];
        let evict = RetentionPolicy::default().evict_list(&files, now);
        assert_eq!(evict, vec!["old.log"]);
    }

    #[test]
    fn evicts_oldest_when_over_total_limit() {
        let now = SystemTime::now();
        let newer = now - Duration::from_secs(3600);
        let older = now - Duration::from_secs(7200);
        let files = [
            LogFileStat {
                name: "newer.log".into(),
                size: 60 * 1024 * 1024,
                last_modified: newer,
            },
            LogFileStat {
                name: "older.log".into(),
                size: 60 * 1024 * 1024,
                last_modified: older,
            },
        ];
        let policy = RetentionPolicy::new(100 * 1024 * 1024, 365);
        let evict = policy.evict_list(&files, now);
        assert_eq!(evict, vec!["older.log"]);
    }

    #[test]
    fn keeps_all_under_limit() {
        let now = SystemTime::now();
        let files = [
            LogFileStat {
                name: "a.log".into(),
                size: 100,
                last_modified: now,
            },
            LogFileStat {
                name: "b.log".into(),
                size: 200,
                last_modified: now,
            },
        ];
        let evict = RetentionPolicy::default().evict_list(&files, now);
        assert!(evict.is_empty());
    }

    #[test]
    fn default_policy_is_100mib_seven_days() {
        let policy = RetentionPolicy::default();
        assert_eq!(policy.max_total_bytes, 100 * 1024 * 1024);
        assert_eq!(policy.retain_days, 7);
    }
}
