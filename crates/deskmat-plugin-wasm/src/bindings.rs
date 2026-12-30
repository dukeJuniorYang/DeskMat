//! WIT 契约生成绑定（`wit/` 目录，世界 `deskmat`；ADR-0001 §11）。
//!
//! 本模块由 [`wasmtime::component::bindgen!`] 按 WIT 世界生成，作为 L1 组件模型接口的
//! 类型契约：`host` 接口（宿主能力）与 `plugin` 接口（插件钩子）的 record / option /
//! list / 基础类型映射在此落地。
//!
//! 跨边界错误契约按 ADR-0007 方案 A：`host` / `plugin` 接口均不定义 `result<_, E>` 与
//! WIT 错误枚举；能力授权走 `bool`、存储未命中走 `option` `none`，其余失败在宿主侧日志
//! 归集，不回传给 guest。完整错误码表推迟到 L2/L3 跨进程 IPC。

wasmtime::component::bindgen!({
    path: "wit",
    world: "deskmat",
});

#[cfg(test)]
mod contract_tests {
    //! 编译期契约解析：确认 `bindgen!` 按 `wit/` 世界生成的 record 路径、字段名与派生
    //! trait（Clone / PartialEq）可被 Rust 侧解析。这里只做类型构造与等值断言，不实例化
    //! 组件、不实现 Host trait（真实边界往返由组件适配器集成测试覆盖）。

    use super::exports::deskmat::l1::plugin::{ConfigChange, PluginEvent};

    #[test]
    fn generated_records_resolve_with_expected_fields() {
        let event = PluginEvent {
            name: "theme_changed".to_string(),
            body: String::new(),
        };
        assert_eq!(event.name, "theme_changed");
        assert!(event.body.is_empty());

        let change = ConfigChange {
            key: "theme".to_string(),
            old: Some("light".to_string()),
            new: None,
        };
        assert_eq!(change.key, "theme");
        assert_eq!(change.old, Some("light".to_string()));
        assert_eq!(change.new, None);
    }

    /// `PluginEvent` 派生 `Clone`：克隆后逐字段与原值一致；不派生 `PartialEq`（bindgen
    /// 生成 record 仅带 Clone / Debug），故按字段比对而非整结构等值。
    #[test]
    fn plugin_event_is_cloneable_and_fields_match() {
        let event = PluginEvent {
            name: "evt-demo".to_string(),
            body: "负载✓".to_string(),
        };
        let cloned = event.clone();
        assert_eq!(cloned.name, event.name);
        assert_eq!(cloned.body, event.body);

        let mut changed = event.clone();
        changed.body = String::new();
        assert_ne!(changed.body, event.body);
    }

    /// `ConfigChange` 两个 `option<string>` 字段须覆盖对称形态：旧值存在 / 新值清除，
    /// 以及旧值不存在 / 新值写入（新增键）；`none` 与空字符串保持区分。
    #[test]
    fn config_change_covers_both_option_shapes() {
        let cleared = ConfigChange {
            key: "theme".to_string(),
            old: Some("light".to_string()),
            new: None,
        };
        let added = ConfigChange {
            key: "badge".to_string(),
            old: None,
            new: Some("3".to_string()),
        };

        assert_eq!(cleared.old, Some("light".to_string()));
        assert_eq!(cleared.new, None);
        assert_eq!(added.old, None);
        assert_eq!(added.new, Some("3".to_string()));

        let cloned_added = added.clone();
        assert_eq!(cloned_added.key, added.key);
        assert_eq!(cloned_added.old, added.old);
        assert_eq!(cloned_added.new, added.new);
    }
}
