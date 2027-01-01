//! 基线配置 schema（D2.1 / D2.2 组装层）。
//!
//! core 提供 schema 条目与校验模型；本模块登记当前版本的基线配置键。
//! 新增配置键时在此补充类型、默认值、取值范围与说明文案。
//! 非法值在写入 [`deskmat_core::config::ValidatingConfigStore`] 时、持久化之前被拒绝。

use crate::i18n::Messages;
use deskmat_core::config::{ConfigSchema, ConfigSchemaEntry, ConfigType, ValueRange};
use deskmat_core::console::{DEFAULT_CONSOLE_ARGS, DEFAULT_CONSOLE_PROGRAM};
use deskmat_core::error::Result;

/// 构造基线配置 schema（字段标签从国际化资源取词）。
///
/// 任一基线条目的默认值都必须合法；注册失败（重复键 / 默认值越界）会向上返回错误。
pub fn baseline_schema(messages: &Messages) -> Result<ConfigSchema> {
    let mut schema = ConfigSchema::new();

    schema.register(ConfigSchemaEntry::new(
        "theme",
        ConfigType::Enum,
        Some("auto".into()),
        ValueRange::Variants(vec!["auto".into(), "light".into(), "dark".into()]),
        messages.text("config.theme.label"),
    ))?;

    schema.register(ConfigSchemaEntry::new(
        "locale",
        ConfigType::Enum,
        Some("auto".into()),
        ValueRange::Variants(vec!["auto".into(), "zh-CN".into(), "en-US".into()]),
        messages.text("config.locale.label"),
    ))?;

    schema.register(ConfigSchemaEntry::new(
        "opacity",
        ConfigType::Float,
        Some("0.8".into()),
        ValueRange::MinMax { min: 0.0, max: 1.0 },
        messages.text("config.opacity.label"),
    ))?;

    schema.register(ConfigSchemaEntry::new(
        "enabled",
        ConfigType::Bool,
        Some("true".into()),
        ValueRange::Free,
        messages.text("config.enabled.label"),
    ))?;

    // 主栏自动显示/隐藏（仿 Win11 任务栏「自动隐藏」）：默认关闭，与任务栏默认一致。
    schema.register(ConfigSchemaEntry::new(
        "bar.auto_hide",
        ConfigType::Bool,
        Some("false".into()),
        ValueRange::Free,
        messages.text("config.bar_auto_hide.label"),
    ))?;

    // 命令行程序：设置面板「打开命令行」按钮按需拉起控制台时启动的可执行文件。
    schema.register(ConfigSchemaEntry::new(
        "console.program",
        ConfigType::String,
        Some(DEFAULT_CONSOLE_PROGRAM.into()),
        ValueRange::Free,
        messages.text("config.console.program.label"),
    ))?;

    // 命令行参数：按空白切分后原样传给上面的程序；留空回退默认 `-NoLogo -NoExit`。
    schema.register(ConfigSchemaEntry::new(
        "console.args",
        ConfigType::String,
        Some(DEFAULT_CONSOLE_ARGS.into()),
        ValueRange::Free,
        messages.text("config.console.args.label"),
    ))?;

    Ok(schema)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Locale;

    #[test]
    fn baseline_schema_accepts_valid_values() -> Result<()> {
        let messages = Messages::for_locale(Locale::ZhCn);
        let schema = baseline_schema(&messages)?;
        schema.validate("theme", "light")?;
        schema.validate("theme", "auto")?;
        schema.validate("locale", "zh-CN")?;
        schema.validate("locale", "en-US")?;
        schema.validate("opacity", "0.5")?;
        schema.validate("enabled", "false")?;
        schema.validate("bar.auto_hide", "true")?;
        schema.validate("console.program", "cmd.exe")?;
        schema.validate("console.args", "/k cd /d C:\\Work")?;
        Ok(())
    }

    #[test]
    fn baseline_schema_rejects_invalid_values() -> Result<()> {
        let messages = Messages::for_locale(Locale::ZhCn);
        let schema = baseline_schema(&messages)?;
        assert!(schema.validate("theme", "blue").is_err());
        assert!(schema.validate("locale", "fr-FR").is_err());
        assert!(schema.validate("opacity", "1.5").is_err());
        assert!(schema.validate("enabled", "yes").is_err());
        assert!(schema.validate("bar.auto_hide", "sometimes").is_err());
        // 自由文本键只拒绝未知键，任意程序与参数都合法。
        schema.validate("console.program", "")?;
        schema.validate("console.args", "")?;
        assert!(schema.validate("missing", "x").is_err());
        Ok(())
    }
}
