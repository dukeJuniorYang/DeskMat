//! 配置存储端口与 schema 校验（对应清单 D1 / D2）。
//!
//! 本模块只定义读、写、订阅的契约，以及类型 / 默认值 / 取值范围的纯决策校验；
//! 文件持久化、热更新通知时效分别由后续阶段（D3 / D4）接入。core 不引入序列化或文件 IO 依赖。

use crate::error::{Error, Result};
use std::collections::BTreeMap;

/// 一条配置变更记录：键、旧值、新值。
///
/// 旧值为 `None` 表示此前该键不存在；新值为 `None` 表示该键被移除（D1 暂不提供移除写操作）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfigChange {
    /// 发生变更的配置键。
    pub key: String,
    /// 变更前的值；此前不存在时为 `None`。
    pub old_value: Option<String>,
    /// 变更后的值；被移除时为 `None`。
    pub new_value: Option<String>,
}

impl ConfigChange {
    /// 构造一条变更记录。
    pub fn new(
        key: impl Into<String>,
        old_value: Option<String>,
        new_value: Option<String>,
    ) -> Self {
        Self {
            key: key.into(),
            old_value,
            new_value,
        }
    }
}

/// 配置变更订阅者：非阻塞地取下一条变更。
pub trait ConfigChangeSubscriber: Send {
    /// 尝试取出一条变更；无变更时立即返回 `None`（非阻塞）。
    fn try_recv(&mut self) -> Option<ConfigChange>;
}

/// 配置存储端口：读、写、订阅变化。
///
/// 业务代码只依赖本 trait；测试用内存实现，生产用文件实现，二者可互换（D1.2）。
/// 本端口本身**不做 schema 校验**；类型与取值范围校验由 [`ValidatingConfigStore`] 包装层完成（D2）。
pub trait ConfigStore: Send {
    /// 读取配置值；不存在时返回 `None`。
    fn get(&self, key: &str) -> Option<String>;

    /// 写入配置值；成功后向各订阅者推送一条变更记录。
    ///
    /// 非法值的拒绝与原值保留由 [`ValidatingConfigStore`] 保证，本端口不拦截。
    fn set(&mut self, key: &str, value: String) -> Result<()>;

    /// 订阅后续配置变更，返回独立的变更队列。
    fn subscribe(&self) -> Box<dyn ConfigChangeSubscriber>;
}

/// 配置值的声明类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigType {
    /// 布尔：`true` / `false`。
    Bool,
    /// 整数。
    Integer,
    /// 浮点。
    Float,
    /// 自由文本。
    String,
    /// 枚举：取值必须落在允许值集合内。
    Enum,
}

/// 配置项的取值范围约束。
#[derive(Debug, Clone, PartialEq)]
pub enum ValueRange {
    /// 无范围限制。
    Free,
    /// 闭区间 [min, max]；整数 / 浮点按数值比较，字符串按字符长度比较。
    MinMax {
        /// 下界（含）。
        min: f64,
        /// 上界（含）。
        max: f64,
    },
    /// 允许值集合（区分大小写），用于枚举或受限文本。
    Variants(Vec<String>),
}

/// 单个配置项的元信息（schema 条目）。
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigSchemaEntry {
    /// 配置键。
    pub key: String,
    /// 声明类型。
    pub value_type: ConfigType,
    /// 默认值；不存在默认值时为 `None`。
    pub default_value: Option<String>,
    /// 取值范围约束。
    pub range: ValueRange,
    /// 面向用户的说明文案（后续配置 UI 展示）。
    pub description: String,
}

impl ConfigSchemaEntry {
    /// 构造一条 schema 条目；不校验默认值合法性，注册进 [`ConfigSchema`] 时统一校验。
    pub fn new(
        key: impl Into<String>,
        value_type: ConfigType,
        default_value: Option<String>,
        range: ValueRange,
        description: impl Into<String>,
    ) -> Self {
        Self {
            key: key.into(),
            value_type,
            default_value,
            range,
            description: description.into(),
        }
    }

    /// 校验候选值是否符合本条目声明的类型与取值范围。
    ///
    /// 校验失败返回 [`Error::Config`]，并指明是哪个键、违反了哪条约束。
    pub fn validate(&self, value: &str) -> Result<()> {
        match self.value_type {
            ConfigType::Bool => {
                if value == "true" || value == "false" {
                    Ok(())
                } else {
                    Err(Error::Config(format!(
                        "key '{}': 期望 true/false，got '{value}'",
                        self.key
                    )))
                }
            }
            ConfigType::Integer => {
                let n = value.parse::<i64>().map_err(|_| {
                    Error::Config(format!("key '{}': 期望整数，got '{value}'", self.key))
                })?;
                self.check_number_range(n as f64)
            }
            ConfigType::Float => {
                let n = value.parse::<f64>().map_err(|_| {
                    Error::Config(format!("key '{}': 期望浮点，got '{value}'", self.key))
                })?;
                self.check_number_range(n)
            }
            ConfigType::String => match &self.range {
                ValueRange::Free => Ok(()),
                ValueRange::MinMax { min, max } => {
                    let len = value.chars().count() as f64;
                    if len >= *min && len <= *max {
                        Ok(())
                    } else {
                        Err(Error::Config(format!(
                            "key '{}': 长度 {len} 超出范围 [{min}, {max}]",
                            self.key
                        )))
                    }
                }
                ValueRange::Variants(variants) => self.check_variant(variants, value),
            },
            ConfigType::Enum => match &self.range {
                ValueRange::Variants(variants) => self.check_variant(variants, value),
                ValueRange::Free | ValueRange::MinMax { .. } => Err(Error::Config(format!(
                    "key '{}': 枚举类型必须搭配 Variants 范围",
                    self.key
                ))),
            },
        }
    }

    fn check_number_range(&self, n: f64) -> Result<()> {
        match &self.range {
            ValueRange::Free => Ok(()),
            ValueRange::MinMax { min, max } => {
                if n >= *min && n <= *max {
                    Ok(())
                } else {
                    Err(Error::Config(format!(
                        "key '{}': 值 {n} 超出范围 [{min}, {max}]",
                        self.key
                    )))
                }
            }
            ValueRange::Variants(_) => Err(Error::Config(format!(
                "key '{}': 数值类型不能使用 Variants 范围",
                self.key
            ))),
        }
    }

    fn check_variant(&self, variants: &[String], value: &str) -> Result<()> {
        if variants.iter().any(|variant| variant == value) {
            Ok(())
        } else {
            Err(Error::Config(format!(
                "key '{}': 值 '{value}' 不在允许集合 [{}] 内",
                self.key,
                variants.join(", ")
            )))
        }
    }
}

/// 配置 schema 注册表：键 → 元信息（D2.1）。
///
/// 注册表本身是纯决策结构，不触碰文件或序列化。
#[derive(Debug, Clone, Default)]
pub struct ConfigSchema {
    entries: BTreeMap<String, ConfigSchemaEntry>,
}

impl ConfigSchema {
    /// 创建空注册表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 注册一条 schema 条目。
    ///
    /// 重复键拒绝；默认值若存在，必须通过本条目自身的类型 / 范围校验，否则拒绝注册。
    pub fn register(&mut self, entry: ConfigSchemaEntry) -> Result<()> {
        if self.entries.contains_key(&entry.key) {
            return Err(Error::Config(format!("重复注册配置键 '{}'", entry.key)));
        }
        if let Some(default) = &entry.default_value {
            entry.validate(default)?;
        }
        self.entries.insert(entry.key.clone(), entry);
        Ok(())
    }

    /// 按键取 schema 条目；未注册返回 `None`。
    pub fn entry(&self, key: &str) -> Option<&ConfigSchemaEntry> {
        self.entries.get(key)
    }

    /// 校验候选值：未知键拒绝，已知键按类型与范围校验（D2.2）。
    pub fn validate(&self, key: &str, value: &str) -> Result<()> {
        let entry = self
            .entries
            .get(key)
            .ok_or_else(|| Error::Config(format!("未知配置键 '{key}'")))?;
        entry.validate(value)
    }

    /// 全部条目，按键字典序返回。
    pub fn entries(&self) -> Vec<&ConfigSchemaEntry> {
        self.entries.values().collect()
    }
}

/// 按 schema 校验的配置存储包装层（D2.2）。
///
/// 写入前先经 [`ConfigSchema::validate`] 校验；校验不通过时**不触碰内部存储**，
/// 原值保持不变，并返回 [`Error::Config`]。读取与订阅直接委托内部存储。
#[derive(Debug)]
pub struct ValidatingConfigStore<S> {
    schema: ConfigSchema,
    inner: S,
}

impl<S: ConfigStore> ValidatingConfigStore<S> {
    /// 用 schema 包装一个内部存储。
    pub fn new(schema: ConfigSchema, inner: S) -> Self {
        Self { schema, inner }
    }

    /// 内部存储的只读视图。
    pub fn inner(&self) -> &S {
        &self.inner
    }

    /// 解包，取出内部存储。
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: ConfigStore> ConfigStore for ValidatingConfigStore<S> {
    fn get(&self, key: &str) -> Option<String> {
        self.inner.get(key)
    }

    fn set(&mut self, key: &str, value: String) -> Result<()> {
        self.schema.validate(key, &value)?;
        self.inner.set(key, value)
    }

    fn subscribe(&self) -> Box<dyn ConfigChangeSubscriber> {
        self.inner.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeConfigStore;

    fn build_schema() -> ConfigSchema {
        let mut schema = ConfigSchema::new();
        let entries = [
            ConfigSchemaEntry::new(
                "theme",
                ConfigType::Enum,
                Some("dark".into()),
                ValueRange::Variants(vec!["dark".into(), "light".into()]),
                "界面主题",
            ),
            ConfigSchemaEntry::new(
                "opacity",
                ConfigType::Float,
                Some("0.8".into()),
                ValueRange::MinMax { min: 0.0, max: 1.0 },
                "透明度",
            ),
            ConfigSchemaEntry::new(
                "count",
                ConfigType::Integer,
                Some("3".into()),
                ValueRange::MinMax {
                    min: 0.0,
                    max: 10.0,
                },
                "数量",
            ),
            ConfigSchemaEntry::new(
                "enabled",
                ConfigType::Bool,
                Some("true".into()),
                ValueRange::Free,
                "启用开关",
            ),
            ConfigSchemaEntry::new("label", ConfigType::String, None, ValueRange::Free, "标签"),
        ];
        for entry in entries {
            assert!(schema.register(entry).is_ok(), "测试 schema 必须注册成功");
        }
        schema
    }

    #[test]
    fn bool_accepts_true_false_only() {
        let schema = build_schema();
        assert!(schema.validate("enabled", "true").is_ok());
        assert!(schema.validate("enabled", "false").is_ok());
        assert!(schema.validate("enabled", "yes").is_err());
        assert!(schema.validate("enabled", "1").is_err());
    }

    #[test]
    fn integer_enforces_type_and_range() {
        let schema = build_schema();
        assert!(schema.validate("count", "5").is_ok());
        assert!(schema.validate("count", "0").is_ok());
        assert!(schema.validate("count", "11").is_err());
        assert!(schema.validate("count", "-1").is_err());
        assert!(schema.validate("count", "3.5").is_err());
    }

    #[test]
    fn float_enforces_range() {
        let schema = build_schema();
        assert!(schema.validate("opacity", "0.5").is_ok());
        assert!(schema.validate("opacity", "1.0").is_ok());
        assert!(schema.validate("opacity", "1.5").is_err());
        assert!(schema.validate("opacity", "abc").is_err());
    }

    #[test]
    fn enum_restricts_to_variants() {
        let schema = build_schema();
        assert!(schema.validate("theme", "light").is_ok());
        assert!(schema.validate("theme", "blue").is_err());
    }

    #[test]
    fn unknown_key_is_rejected() {
        let schema = build_schema();
        assert!(schema.validate("missing", "anything").is_err());
    }

    #[test]
    fn duplicate_key_and_invalid_default_are_rejected() {
        let mut schema = build_schema();
        let dup = ConfigSchemaEntry::new(
            "theme",
            ConfigType::Enum,
            None,
            ValueRange::Variants(vec!["dark".into()]),
            "重复",
        );
        assert!(schema.register(dup).is_err(), "重复键必须拒绝");

        let bad_default = ConfigSchemaEntry::new(
            "zoom",
            ConfigType::Float,
            Some("9.0".into()),
            ValueRange::MinMax { min: 0.0, max: 1.0 },
            "缩放",
        );
        assert!(
            schema.register(bad_default).is_err(),
            "默认值越界必须拒绝注册"
        );
    }

    #[test]
    fn validating_store_rejects_invalid_value_and_keeps_original() {
        let schema = build_schema();
        let mut store = ValidatingConfigStore::new(schema, FakeConfigStore::new());

        assert!(store.set("theme", "dark".into()).is_ok());
        assert_eq!(store.get("theme").as_deref(), Some("dark"));

        let rejected = store.set("theme", "blue".into());
        assert!(rejected.is_err(), "越界枚举值必须被拒绝");
        assert_eq!(
            store.get("theme").as_deref(),
            Some("dark"),
            "拒绝写入时原值必须保留"
        );

        assert!(store.set("opacity", "0.4".into()).is_ok());
        assert_eq!(store.get("opacity").as_deref(), Some("0.4"));

        let unknown = store.set("missing", "x".into());
        assert!(unknown.is_err(), "未知键必须拒绝");
        assert!(store.get("missing").is_none(), "未知键不得落库");
    }

    #[test]
    fn validating_store_still_pushes_change_on_valid_write() {
        let schema = build_schema();
        let mut store = ValidatingConfigStore::new(schema, FakeConfigStore::new());
        let mut subscriber = store.subscribe();

        assert!(store.set("theme", "light".into()).is_ok());
        let change = subscriber.try_recv();
        assert!(
            matches!(&change, Some(c) if c.key == "theme" && c.new_value.as_deref() == Some("light")),
            "合法写入后订阅者必须收到变更"
        );
        assert!(subscriber.try_recv().is_none(), "不得重复推送");
    }
}
