//! WIT 契约生成绑定（`wit/` 目录，世界 `deskmat`；ADR-0001 §11）。
//!
//! 本模块由 [`wasmtime::component::bindgen!`] 按 WIT 世界生成，作为 L1 组件模型接口的
//! 类型契约：`host` 接口（宿主能力）与 `plugin` 接口（插件钩子）的 record / option /
//! list / 基础类型映射在此落地。
//!
//! 当前运行时仍走 core-module ABI（线性内存指针-长度编码，见 `super::lib`）；组件模型
//! Host trait 实现、Linker 注册与真实 Rust guest 产物装配，随真实 guest 工具链落地后接入。

wasmtime::component::bindgen!({
    path: "wit",
    world: "deskmat",
});

#[cfg(test)]
mod contract_tests {
    //! 编译期契约解析：确认 `bindgen!` 按 `wit/` 世界生成的 record / trait 路径与字段名
    //! 可被 Rust 侧解析。这里只做类型构造与引用，不实例化组件、不实现 Host trait
    //! （组件模型装配随真实 guest 工具链接入）。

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
}
