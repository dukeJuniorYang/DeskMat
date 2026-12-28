//! 配置存储端口与 schema 校验（对应清单 D1 / D2）。
//!
//! 本模块只定义读、写、订阅的契约，以及类型 / 默认值 / 取值范围的纯决策校验；
//! 文件持久化已在 shell 文件存储落地（D1.2 / D3）。配置变更由 shell 后台订阅泵线程
//! 轮询订阅队列投递到 UI 线程收件箱，再由消息循环排空派发到插件钩子；1 秒内通知
//! 到位的 SLA 由 shell 单测验证（D4.1）。core 不引入序列化或文件 IO 依赖。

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

    /// 枚举当前全部键值，按键字典序返回（供诊断快照汇总等只读场景）。
    fn entries(&self) -> Vec<(String, String)>;

    /// 写入配置值；成功后向各订阅者推送一条变更记录。
    ///
    /// 非法值的拒绝与原值保留由 [`ValidatingConfigStore`] 保证，本端口不拦截。
    fn set(&mut self, key: &str, value: String) -> Result<()>;

    /// 订阅后续配置变更，返回独立的变更队列。
    ///
    /// 写入会同步把变更推送到各订阅者队列；shell 后台订阅泵线程轮询队列并投递到
    /// UI 线程收件箱，消息循环排空后派发到插件钩子（1 秒 SLA 由 shell 单测验证）。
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

    fn entries(&self) -> Vec<(String, String)> {
        self.inner.entries()
    }

    fn set(&mut self, key: &str, value: String) -> Result<()> {
        self.schema.validate(key, &value)?;
        self.inner.set(key, value)
    }

    fn subscribe(&self) -> Box<dyn ConfigChangeSubscriber> {
        self.inner.subscribe()
    }
}

/// 版本化配置快照：版本号 + 键值表（纯数据，不涉及序列化）。
///
/// 落盘时序列化为带 `configVersion` 字段的文件；字段命名与序列化格式由 shell 层负责（D3.1）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VersionedConfig {
    /// 配置版本号；`0` 视为无版本的旧配置（legacy）。
    pub version: u32,
    /// 键值表。
    pub entries: BTreeMap<String, String>,
}

impl VersionedConfig {
    /// 构造一份版本化配置快照。
    pub fn new(version: u32, entries: BTreeMap<String, String>) -> Self {
        Self { version, entries }
    }
}

/// 单步配置迁移：把某一版本的键值表变换到下一版本。
///
/// 实现只需关心键值变换；版本衔接、顺序与失败回退由 [`MigrationChain`] 负责。
pub trait ConfigMigration: Send {
    /// 迁移来源版本号。
    fn source_version(&self) -> u32;

    /// 迁移目标版本号。
    fn target_version(&self) -> u32;

    /// 在键值表上执行变换；失败时返回 [`Error::Config`]。
    fn apply(&self, entries: &mut BTreeMap<String, String>) -> Result<()>;
}

/// 有序配置迁移链：把旧版本配置一步步迁移到当前版本（D3.2）。
///
/// 迁移在输入的**工作副本**上进行；任一步失败即返回 `Err`，原始配置不被改动。
/// 文件层在迁移前备份原文件、失败后回滚落盘，属于 shell 职责（D3.3）。
pub struct MigrationChain {
    current_version: u32,
    migrations: Vec<Box<dyn ConfigMigration>>,
}

impl std::fmt::Debug for MigrationChain {
    /// 迁移闭包不实现 `Debug`，只打印当前版本与迁移步数，不展开链内容。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MigrationChain")
            .field("current_version", &self.current_version)
            .field("steps", &self.migrations.len())
            .finish_non_exhaustive()
    }
}

impl MigrationChain {
    /// 以当前版本号创建空迁移链；空链表示当前基线为 v1。
    pub fn new(current_version: u32) -> Self {
        Self {
            current_version,
            migrations: Vec::new(),
        }
    }

    /// 注册一条迁移，并入链。
    ///
    /// 要求迁移方向递增、首尾衔接无缺口；首条必须从 v1 开始。
    pub fn register(&mut self, migration: Box<dyn ConfigMigration>) -> Result<()> {
        if migration.source_version() >= migration.target_version() {
            return Err(Error::Config(format!(
                "迁移必须从低版本到高版本，v{} → v{} 不合法",
                migration.source_version(),
                migration.target_version()
            )));
        }
        let expected_from = match self.migrations.last() {
            Some(last) => last.target_version(),
            None => 1,
        };
        if migration.source_version() != expected_from {
            return Err(Error::Config(format!(
                "迁移链存在版本缺口：期望从 v{expected_from} 开始，注册项从 v{} 开始",
                migration.source_version()
            )));
        }
        self.migrations.push(migration);
        Ok(())
    }

    /// 当前配置版本号。
    pub fn current_version(&self) -> u32 {
        self.current_version
    }

    /// 把一份配置迁移到当前版本。
    ///
    /// - 版本不低于当前版本：直接返回副本，不做降级；
    /// - 版本更低：在工作副本上按链顺序执行迁移；
    /// - 任一步失败：返回 `Err`，原始配置保持不变。
    pub fn migrate(&self, config: &VersionedConfig) -> Result<VersionedConfig> {
        self.check_chain()?;
        if config.version >= self.current_version {
            return Ok(config.clone());
        }

        let mut entries = config.entries.clone();
        let mut version = config.version;
        for migration in &self.migrations {
            if migration.source_version() < version {
                continue;
            }
            migration.apply(&mut entries)?;
            version = migration.target_version();
        }

        if version != self.current_version {
            return Err(Error::Config(format!(
                "迁移未能到达当前版本 v{}，停留在 v{version}",
                self.current_version
            )));
        }
        Ok(VersionedConfig { version, entries })
    }

    /// 校验迁移链首尾衔接、终点等于当前版本。
    fn check_chain(&self) -> Result<()> {
        let mut expected_from = 1;
        for migration in &self.migrations {
            if migration.source_version() != expected_from {
                return Err(Error::Config(format!(
                    "迁移链存在缺口：期望 v{expected_from}，实际 v{}",
                    migration.source_version()
                )));
            }
            if migration.target_version() <= migration.source_version() {
                return Err(Error::Config("迁移目标版本必须高于来源版本".to_string()));
            }
            expected_from = migration.target_version();
        }
        match self.migrations.last() {
            Some(last) => {
                if last.target_version() != self.current_version {
                    return Err(Error::Config(format!(
                        "迁移链终点 v{} 与当前版本 v{} 不一致",
                        last.target_version(),
                        self.current_version
                    )));
                }
            }
            None => {
                if self.current_version != 1 {
                    return Err(Error::Config(format!(
                        "空迁移链只能对应 v1，当前版本 v{} 不一致",
                        self.current_version
                    )));
                }
            }
        }
        Ok(())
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

    /// 迁移变换闭包：就地改造键值表。
    type MigrationTransform = Box<dyn Fn(&mut BTreeMap<String, String>) -> Result<()> + Send>;

    /// 测试用单步迁移：闭包执行键值变换。
    struct TestMigration {
        from: u32,
        to: u32,
        transform: MigrationTransform,
    }

    impl ConfigMigration for TestMigration {
        fn source_version(&self) -> u32 {
            self.from
        }

        fn target_version(&self) -> u32 {
            self.to
        }

        fn apply(&self, entries: &mut BTreeMap<String, String>) -> Result<()> {
            (self.transform)(entries)
        }
    }

    fn entry(map: &[(&str, &str)]) -> BTreeMap<String, String> {
        map.iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn migration_chain_steps_through_versions() {
        let mut chain = MigrationChain::new(3);
        let first = chain.register(Box::new(TestMigration {
            from: 1,
            to: 2,
            transform: Box::new(|entries| {
                if let Some(old) = entries.remove("old_theme") {
                    entries.insert("theme".into(), old);
                }
                Ok(())
            }),
        }));
        assert!(first.is_ok(), "v1→v2 必须注册成功");
        let second = chain.register(Box::new(TestMigration {
            from: 2,
            to: 3,
            transform: Box::new(|entries| {
                entries
                    .entry("opacity".into())
                    .or_insert_with(|| "0.8".into());
                Ok(())
            }),
        }));
        assert!(second.is_ok(), "v2→v3 必须注册成功");

        let old = VersionedConfig::new(1, entry(&[("old_theme", "dark")]));
        let migrated_result = chain.migrate(&old);
        assert!(migrated_result.is_ok(), "v1 必须迁移到 v3");
        if let Ok(migrated) = migrated_result {
            assert_eq!(migrated.version, 3, "迁移后版本必须为 v3");
            assert_eq!(
                migrated.entries.get("theme").map(|v| v.as_str()),
                Some("dark")
            );
            assert_eq!(
                migrated.entries.get("opacity").map(|v| v.as_str()),
                Some("0.8")
            );
            assert!(
                !migrated.entries.contains_key("old_theme"),
                "旧键必须被移除"
            );
        }
    }

    #[test]
    fn legacy_v0_migrates_through_chain() {
        let mut chain = MigrationChain::new(2);
        let registered = chain.register(Box::new(TestMigration {
            from: 1,
            to: 2,
            transform: Box::new(|entries| {
                entries.insert("upgraded".into(), "true".into());
                Ok(())
            }),
        }));
        assert!(registered.is_ok(), "迁移必须注册成功");

        let legacy = VersionedConfig::new(0, entry(&[("theme", "light")]));
        let migrated_result = chain.migrate(&legacy);
        assert!(migrated_result.is_ok(), "旧配置必须可迁移");
        if let Ok(migrated) = migrated_result {
            assert_eq!(migrated.version, 2);
            assert_eq!(
                migrated.entries.get("theme").map(|v| v.as_str()),
                Some("light")
            );
            assert_eq!(
                migrated.entries.get("upgraded").map(|v| v.as_str()),
                Some("true")
            );
        }
    }

    #[test]
    fn newer_config_is_untouched() {
        let chain = MigrationChain::new(1);
        let newer = VersionedConfig::new(4, entry(&[("theme", "dark")]));
        let migrated_result = chain.migrate(&newer);
        assert!(migrated_result.is_ok(), "高版本必须原样返回");
        if let Ok(migrated) = migrated_result {
            assert_eq!(migrated, newer, "高版本配置不得被降级或改动");
        }
    }

    #[test]
    fn failing_migration_leaves_input_unchanged() {
        let mut chain = MigrationChain::new(2);
        let registered = chain.register(Box::new(TestMigration {
            from: 1,
            to: 2,
            transform: Box::new(|_| Err(Error::Config("boom".into()))),
        }));
        assert!(registered.is_ok(), "迁移必须注册成功");

        let original = VersionedConfig::new(1, entry(&[("theme", "dark")]));
        let result = chain.migrate(&original);
        assert!(result.is_err(), "迁移失败必须返回 Err");
        assert_eq!(
            original.entries.get("theme").map(|v| v.as_str()),
            Some("dark"),
            "原始配置不得被改动"
        );
    }

    #[test]
    fn gap_in_chain_is_rejected() {
        let mut chain = MigrationChain::new(3);
        let first = chain.register(Box::new(TestMigration {
            from: 1,
            to: 2,
            transform: Box::new(|_| Ok(())),
        }));
        assert!(first.is_ok(), "首条迁移必须注册成功");

        let gap = chain.register(Box::new(TestMigration {
            from: 3,
            to: 4,
            transform: Box::new(|_| Ok(())),
        }));
        assert!(gap.is_err(), "存在版本缺口的迁移必须拒绝注册");
    }

    #[test]
    fn inconsistent_current_version_is_rejected() {
        let mut chain = MigrationChain::new(3);
        let registered = chain.register(Box::new(TestMigration {
            from: 1,
            to: 2,
            transform: Box::new(|_| Ok(())),
        }));
        assert!(registered.is_ok(), "迁移必须注册成功");

        let result = chain.migrate(&VersionedConfig::new(1, BTreeMap::new()));
        assert!(result.is_err(), "链终点与当前版本不一致时必须报错");
    }
}
