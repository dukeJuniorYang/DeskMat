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
}
