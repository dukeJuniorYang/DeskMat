//! 组件模型 L1 插件适配器（WIT + WASI Preview 2 真实 Rust guest 产物）。
//!
//! 与 [`super::WasmPlugin`]（core-module ABI，env 宿主函数 + 固定槽位编解码）并列：本模块
//! 承载经 `cargo-component` 产出的 wasm32-wasip2 组件，宿主能力经 bindgen 生成的 `host`
//! 接口回调到按插件持有的 [`PluginContext`] 转发器（ADR-0006 方案 A）。
//!
//! 当前为上下文转发骨架：权限 / 通知 / 徽标 / 进度 / 预览动作 / 私有存储经转发器落地。
//!
//! WASI preview2 上下文 / 资源表目前仅在测试链路装配（`wasmtime-wasi` 为 dev 依赖，不进生产
//! 二进制）；生产运行时的 WASI 装配与依赖层级（是否把 `wasmtime-wasi` 提升为正式依赖），连同
//! 燃料 / 内存限额 / epoch 中断与超时归类，随生产接线片一并评审落地（#29 后续片）。

use std::any::Any;

use deskmat_core::bus::AppEvent;
use deskmat_core::config::ConfigChange;
use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin, PluginContext};
use wasmtime::component::{Component, HasData, Linker};
use wasmtime::{Engine, Store};

use crate::bindings::exports::deskmat::l1::plugin::{
    ConfigChange as GuestConfigChange, PluginEvent,
};

/// 组件实例宿主状态：持有按插件装配的上下文转发器。
///
/// 归属模型对齐 ADR-0006：上下文由上层装配拥有，本状态只承载 owned 转发器；宿主函数只经
/// 转发器访问权限 / 通知 / 私有存储，不直接持有上层借用。WASI 上下文 / 资源表待正式依赖接入。
struct ComponentHostState {
    /// 按插件装配的上下文转发器；未装配时能力查询按拒绝、通知 / 存储不落地（deny-by-default）。
    context: Option<Box<dyn PluginContext>>,
}

impl ComponentHostState {
    fn new() -> Self {
        Self { context: None }
    }
}

impl HasData for ComponentHostState {
    type Data<'a> = &'a mut ComponentHostState;
}

impl crate::bindings::deskmat::l1::host::Host for ComponentHostState {
    fn request_capability(&mut self, name: String) -> bool {
        self.context
            .as_mut()
            .map(|context| context.request_capability(&name))
            .unwrap_or(false)
    }

    fn notify(&mut self, title: String, body: String) {
        if let Some(context) = self.context.as_mut() {
            context.notify(&title, &body);
        }
    }

    fn set_badge(&mut self, count: Option<u32>) {
        if let Some(context) = self.context.as_mut() {
            context.set_badge(count);
        }
    }

    fn set_progress(&mut self, progress: Option<f32>) {
        if let Some(context) = self.context.as_mut() {
            context.set_progress(progress);
        }
    }

    fn set_preview_actions(&mut self, actions: Vec<String>) {
        if let Some(context) = self.context.as_mut() {
            context.set_preview_actions(actions);
        }
    }

    fn storage_get(&mut self, key: String) -> Option<String> {
        self.context
            .as_mut()
            .and_then(|context| context.storage().get(&key))
    }

    fn storage_set(&mut self, key: String, value: String) {
        if let Some(context) = self.context.as_mut() {
            context.storage().set(&key, &value);
        }
    }

    fn storage_remove(&mut self, key: String) {
        if let Some(context) = self.context.as_mut() {
            context.storage().remove(&key);
        }
    }
}

/// 跨边界事件名 / 负载映射（对齐 core ABI `event_parts` 的最小决策）。
///
/// unit 变体负载为空；定向事件负载为目标插件 id；`Custom` 取其 `name` / `body`；
/// `#[non_exhaustive]` 新增变体先按空事件名 / 空负载透传，待事件目录扩展补上映射。
fn component_event_parts(event: &AppEvent) -> (&str, &str) {
    match event {
        AppEvent::ThemeChanged => ("theme_changed", ""),
        AppEvent::DisplayChanged => ("display_changed", ""),
        AppEvent::QuitRequested => ("quit_requested", ""),
        AppEvent::PluginActivated(target) => ("plugin_activated", target.plugin_id.as_str()),
        AppEvent::PluginPreviewRequested(target) => {
            ("plugin_preview_requested", target.plugin_id.as_str())
        }
        AppEvent::Custom(custom) => (custom.name.as_str(), custom.body.as_str()),
        &_ => ("", ""),
    }
}

/// 把组件 guest 调用错误归类为 core 统一错误。
///
/// 骨架阶段：组件 guest 陷阱与宿主错误统一归 [`CoreError::Plugin`]；燃料耗尽 / epoch 中断
/// 的超时归类随组件侧配额接线补齐（#29 后续片）。
fn classify_component_call(err: wasmtime::Error) -> CoreError {
    CoreError::Plugin(format!("组件 guest 调用失败: {err}"))
}

/// 组件模型复用运行时：持有引擎与组件 Linker，把 L1 组件字节装配为 [`ComponentPlugin`]。
///
/// 与 [`super::WasmRuntime`] 并列；当前引擎未挂 WASI、燃料 / 限额 / epoch 中断，配额端口随后续片接入。
pub struct ComponentRuntime {
    engine: Engine,
    linker: Linker<ComponentHostState>,
}

impl ComponentRuntime {
    /// 创建运行时，注册 bindgen 生成的 host 导入。
    pub fn new() -> wasmtime::Result<Self> {
        let engine = Engine::new(&wasmtime::Config::default())?;
        let mut linker: Linker<ComponentHostState> = Linker::new(&engine);
        crate::bindings::Deskmat::add_to_linker::<ComponentHostState, ComponentHostState>(
            &mut linker,
            |state: &mut ComponentHostState| state,
        )?;
        Ok(Self { engine, linker })
    }

    /// 加载一段组件字节，编译并实例化为一个可驱动的 [`ComponentPlugin`]。
    pub fn load(&self, manifest: Manifest, bytes: &[u8]) -> wasmtime::Result<ComponentPlugin> {
        let component = Component::new(&self.engine, bytes)?;
        let mut store = Store::new(&self.engine, ComponentHostState::new());
        let bindings = crate::bindings::Deskmat::instantiate(&mut store, &component, &self.linker)?;
        Ok(ComponentPlugin {
            manifest,
            store,
            bindings,
        })
    }
}

/// 单个组件模型 L1 插件：拥有自己的 [`Store`] 与实例，对外是 core 侧 [`Plugin`] 适配器。
pub struct ComponentPlugin {
    manifest: Manifest,
    store: Store<ComponentHostState>,
    bindings: crate::bindings::Deskmat,
}

impl ComponentPlugin {
    /// 把已装配的上下文转发器装入本实例 Store（ADR-0006 挂载接缝）。
    ///
    /// 宿主函数只经该转发器访问权限 / 通知 / 私有存储；重复装配覆盖上一个转发器。
    pub fn attach_context(&mut self, context: Box<dyn PluginContext>) {
        self.store.data_mut().context = Some(context);
    }
}

impl Plugin for ComponentPlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
        // 宿主函数经 `attach_context` 装入 Store 的 owned 转发器访问上下文；`_ctx` 为激活批次
        // 借用参数，trait 签名收敛见 ADR-0006 §5，骨架阶段暂不使用。
        self.bindings
            .deskmat_l1_plugin()
            .call_activate(&mut self.store)
            .map_err(classify_component_call)
    }

    fn deactivate(&mut self) -> deskmat_core::Result<()> {
        self.bindings
            .deskmat_l1_plugin()
            .call_deactivate(&mut self.store)
            .map_err(classify_component_call)
    }

    fn attach_context(&mut self, context: Box<dyn PluginContext>) {
        ComponentPlugin::attach_context(self, context);
    }

    fn on_app_event(&mut self, event: &AppEvent) -> deskmat_core::Result<()> {
        let (name, body) = component_event_parts(event);
        let guest_event = PluginEvent {
            name: name.to_string(),
            body: body.to_string(),
        };
        self.bindings
            .deskmat_l1_plugin()
            .call_on_event(&mut self.store, &guest_event)
            .map_err(classify_component_call)
    }

    fn on_suspend(&mut self) -> deskmat_core::Result<()> {
        self.bindings
            .deskmat_l1_plugin()
            .call_on_suspend(&mut self.store)
            .map_err(classify_component_call)
    }

    fn on_resume(&mut self) -> deskmat_core::Result<()> {
        self.bindings
            .deskmat_l1_plugin()
            .call_on_resume(&mut self.store)
            .map_err(classify_component_call)
    }

    fn on_config_changed(&mut self, change: &ConfigChange) -> deskmat_core::Result<()> {
        let guest_change = GuestConfigChange {
            key: change.key.clone(),
            old: change.old_value.clone(),
            new: change.new_value.clone(),
        };
        self.bindings
            .deskmat_l1_plugin()
            .call_on_config_changed(&mut self.store, &guest_change)
            .map_err(classify_component_call)
    }

    fn on_theme_changed(&mut self) -> deskmat_core::Result<()> {
        self.bindings
            .deskmat_l1_plugin()
            .call_on_theme_changed(&mut self.store)
            .map_err(classify_component_call)
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bindings::deskmat::l1::host::Host;
    use deskmat_core::plugin::PluginStorage;
    use deskmat_core::testing::FakePluginContext;
    use wasmtime::component::{Component, HasData, Linker};
    use wasmtime::{Engine, Store};
    use wasmtime_wasi::{
        p2::add_to_linker_sync, ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
    };

    /// 未装配上下文时，宿主能力按 deny-by-default 兜底：能力查询拒绝，通知 / 存储方法空操作。
    #[test]
    fn unassembled_context_denies_capability_and_noops_host_calls() {
        let mut state = ComponentHostState::new();
        assert!(!Host::request_capability(&mut state, "read".into()));
        Host::notify(&mut state, "title".into(), "body".into());
        Host::set_badge(&mut state, None);
        Host::set_progress(&mut state, None);
        Host::set_preview_actions(&mut state, Vec::new());
        Host::storage_set(&mut state, "key".into(), "value".into());
        assert!(Host::storage_get(&mut state, "key".into()).is_none());
        Host::storage_remove(&mut state, "key".into());
    }

    /// 集成测试装配状态：内嵌 core 上下文替身（接收宿主回调）与 WASI preview2 上下文 / 资源表。
    ///
    /// 生产 [`ComponentHostState`] 只持有 `Box<dyn PluginContext>`，不引用 wasi 类型；本测试态
    /// 在 dev 链路额外挂上 WASI，使链入 Rust std 的真实 guest 可实例化。宿主回调经同一转发决策
    /// 落到 core 上下文替身，验证适配器的 guest→host 接缝。
    struct GuestTestState {
        fake: FakePluginContext,
        wasi: WasiCtx,
        table: ResourceTable,
    }

    impl GuestTestState {
        fn new() -> Self {
            Self {
                fake: FakePluginContext::new(),
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
            }
        }
    }

    impl WasiView for GuestTestState {
        fn ctx(&mut self) -> WasiCtxView<'_> {
            WasiCtxView {
                ctx: &mut self.wasi,
                table: &mut self.table,
            }
        }
    }

    impl HasData for GuestTestState {
        type Data<'a> = &'a mut GuestTestState;
    }

    impl Host for GuestTestState {
        fn request_capability(&mut self, name: String) -> bool {
            self.fake.request_capability(&name)
        }

        fn notify(&mut self, title: String, body: String) {
            self.fake.notify(&title, &body);
        }

        fn set_badge(&mut self, count: Option<u32>) {
            self.fake.set_badge(count);
        }

        fn set_progress(&mut self, progress: Option<f32>) {
            self.fake.set_progress(progress);
        }

        fn set_preview_actions(&mut self, actions: Vec<String>) {
            self.fake.set_preview_actions(actions);
        }

        fn storage_get(&mut self, key: String) -> Option<String> {
            self.fake.storage().get(&key)
        }

        fn storage_set(&mut self, key: String, value: String) {
            PluginContext::storage(&mut self.fake).set(&key, &value);
        }

        fn storage_remove(&mut self, key: String) {
            PluginContext::storage(&mut self.fake).remove(&key);
        }
    }

    /// 真实 Rust guest（guest-hello）在 WASI 装配下实例化，activate 回调经 core 上下文替身落地：
    /// 通知到达、徽标置 3、私有存储往返命中。产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn real_guest_forwarding_flows_through_plugin_context() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: guest fixture component not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;

        let engine = Engine::new(&wasmtime::Config::default())?;
        let mut linker: Linker<GuestTestState> = Linker::new(&engine);
        crate::bindings::Deskmat::add_to_linker::<GuestTestState, GuestTestState>(
            &mut linker,
            |state: &mut GuestTestState| state,
        )?;
        // 真实 guest 链入 Rust std 启动链，必须提供整套 WASI preview2 实现。
        add_to_linker_sync(&mut linker)?;

        let mut store = Store::new(&engine, GuestTestState::new());
        let component = Component::new(&engine, &bytes)?;
        let bindings = crate::bindings::Deskmat::instantiate(&mut store, &component, &linker)?;
        bindings.deskmat_l1_plugin().call_activate(&mut store)?;

        let fake = &store.data().fake;
        assert!(
            fake.notifications()
                .contains(&("guest-hello".to_string(), "activated".to_string())),
            "activate 首条通知应到达上下文: {:?}",
            fake.notifications()
        );
        assert_eq!(fake.badge(), Some(3));
        assert_eq!(
            fake.storage().get("roundtrip").as_deref(),
            Some("ok"),
            "私有存储往返应命中"
        );
        assert!(
            fake.notifications()
                .contains(&("guest-hello".to_string(), "ok".to_string())),
            "存储回读值应经第二条通知到达: {:?}",
            fake.notifications()
        );
        Ok(())
    }
}
