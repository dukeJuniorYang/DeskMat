//! 组件模型 L1 插件适配器（WIT + WASI Preview 2 真实 Rust guest 产物）。
//!
//! 与 [`super::WasmPlugin`]（core-module ABI，env 宿主函数 + 固定槽位编解码）并列：本模块
//! 承载经 `cargo-component` 产出的 wasm32-wasip2 组件，宿主能力经 bindgen 生成的 `host`
//! 接口回调到按插件持有的 [`PluginContext`] 转发器（ADR-0006 方案 A）。
//!
//! 当前为上下文转发骨架：权限 / 通知 / 徽标 / 进度 / 预览动作 / 私有存储经转发器落地。
//!
//! WASI preview2 上下文 / 资源表在生产运行时一并装配（`wasmtime-wasi` 为正式依赖）：状态
//! 内嵌 [`WasiCtx`] / [`ResourceTable`] 并实现 [`WasiView`]，Linker 经 `add_to_linker_sync`
//! 挂载整套 WASI 实现，使链入 Rust std 的真实 Rust guest 可在生产路径实例化。

use std::any::Any;
use std::sync::Arc;

use deskmat_core::bus::AppEvent;
use deskmat_core::config::ConfigChange;
use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin, PluginContext};
use wasmtime::component::{Component, HasData, Linker};
use wasmtime::{Config, Engine, Store, StoreLimits};
use wasmtime_wasi::{
    p2::add_to_linker_sync, ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
};

use crate::bindings::exports::deskmat::l1::plugin::{
    ConfigChange as GuestConfigChange, PluginEvent,
};
use crate::{classify_call, RuntimeLimits};

/// 组件实例宿主状态：持有按插件装配的上下文转发器、本实例资源限额与 WASI preview2 上下文 / 资源表。
///
/// 归属模型对齐 ADR-0006：上下文由上层装配拥有，本状态只承载 owned 转发器；宿主函数只经
/// 转发器访问权限 / 通知 / 私有存储，不直接持有上层借用。WASI 上下文随实例隔离，为 guest 提供
/// 标准启动链所需的标准库 / 文件 / 随机数等宿主能力。
struct ComponentHostState {
    /// 按插件装配的上下文转发器；未装配时能力查询按拒绝、通知 / 存储不落地（deny-by-default）。
    context: Option<Box<dyn PluginContext>>,
    /// 本实例线性内存 / 表资源限额；随实例隔离，约束 guest 爆内存。
    limits: StoreLimits,
    /// WASI preview2 上下文：标准流、参数、环境变量与标准库启动所需的宿主状态。
    wasi: WasiCtx,
    /// WASI 资源表：登记文件 / 目录 / 流等 host 侧资源句柄。
    table: ResourceTable,
}

impl Default for ComponentHostState {
    fn default() -> Self {
        Self {
            context: None,
            limits: StoreLimits::default(),
            wasi: WasiCtxBuilder::new().build(),
            table: ResourceTable::new(),
        }
    }
}

impl WasiView for ComponentHostState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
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

/// 组件模型装配配额端口；引擎 / 链接器在每次 [`load`](Self::load) 时为单个实例独立创建。
///
/// 与 [`super::WasmRuntime`] 并列；燃料 / 内存限额 / epoch 中断复用同一 [`RuntimeLimits`] 端口，
/// 错误归类复用 [`crate::classify_call`]（OutOfFuel/Interrupt→Timeout，其余 Trap→Plugin）。
/// 每插件独占引擎（ADR-0008 B2.1）：看门狗 epoch 只作用本实例，并发派发不误伤健康实例。
pub struct ComponentRuntime {
    limits: RuntimeLimits,
}

impl ComponentRuntime {
    /// 创建运行时，使用默认配额并注册 bindgen 生成的 host 导入。
    pub fn new() -> wasmtime::Result<Self> {
        Self::with_limits(RuntimeLimits::default())
    }

    /// 按指定执行配额创建运行时（测试 / 后续按插件分级限额时使用）。
    pub fn with_limits(limits: RuntimeLimits) -> wasmtime::Result<Self> {
        Ok(Self { limits })
    }

    /// 为单个实例创建独立引擎与组件 Linker，注册 bindgen host 导入与整套 WASI preview2 实现。
    fn assemble() -> wasmtime::Result<(Engine, Linker<ComponentHostState>)> {
        let mut config = Config::default();
        // 燃料计量 + epoch 中断：燃料约束单次确定性步数，epoch 提供外部主动终止通路。
        config.consume_fuel(true);
        config.epoch_interruption(true);
        let engine = Engine::new(&config)?;
        let mut linker: Linker<ComponentHostState> = Linker::new(&engine);
        crate::bindings::Deskmat::add_to_linker::<ComponentHostState, ComponentHostState>(
            &mut linker,
            |state: &mut ComponentHostState| state,
        )?;
        // 挂载整套 WASI preview2 实现，供链入 Rust std 的真实 guest 启动链使用。
        add_to_linker_sync(&mut linker)?;
        Ok((engine, linker))
    }

    /// 判别字节是否为可由本组件运行时装配的组件模型产物。
    ///
    /// 仅做组件格式识别（`Component::new` 解析），不实例化；识别失败由工厂回退到 core-module
    /// 运行时。识别不执行 guest 代码，临时引擎不复用实例装配引擎。
    pub fn recognizes(&self, bytes: &[u8]) -> bool {
        let Ok(probe) = Engine::new(&Config::default()) else {
            return false;
        };
        Component::new(&probe, bytes).is_ok()
    }

    /// 加载一段组件字节，编译并实例化为一个可驱动的 [`ComponentPlugin`]。
    pub fn load(&self, manifest: Manifest, bytes: &[u8]) -> wasmtime::Result<ComponentPlugin> {
        let (engine, linker) = Self::assemble()?;
        let component = Component::new(&engine, bytes)?;
        let limits = self.limits.store_limits();
        let mut store = Store::new(
            &engine,
            ComponentHostState {
                limits,
                ..ComponentHostState::default()
            },
        );
        // 资源限额器约束线性内存 / 表增长；限额器挂在 Store 状态上，随实例隔离。
        store.limiter(|data: &mut ComponentHostState| &mut data.limits);
        // epoch 截止到期即陷阱；中断由本实例看门狗推进独占引擎 epoch 触发。
        store.set_epoch_deadline(1);
        store.epoch_deadline_trap();
        // 实例化（含 active data 段初始化）也消耗燃料；先注入一份预算，避免默认燃料为零。
        store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        let bindings = crate::bindings::Deskmat::instantiate(&mut store, &component, &linker)?;
        Ok(ComponentPlugin {
            manifest,
            store,
            bindings,
            fuel_per_call: self.limits.fuel_per_call,
            engine,
            hook_timeout: self.limits.hook_timeout,
        })
    }
}

/// 重置单次钩子调用的燃料预算；设置失败归为无效状态。
fn reset_fuel(store: &mut Store<ComponentHostState>, fuel: u64) -> deskmat_core::Result<()> {
    store
        .set_fuel(fuel)
        .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))
}

/// 单个组件模型 L1 插件：拥有自己的 [`Store`] 与实例，对外是 core 侧 [`Plugin`] 适配器。
pub struct ComponentPlugin {
    manifest: Manifest,
    store: Store<ComponentHostState>,
    bindings: crate::bindings::Deskmat,
    /// 单次钩子调用的燃料预算（来自装配时的 [`RuntimeLimits`]）。
    fuel_per_call: u64,
    /// 独占引擎句柄：看门狗墙钟到期时推进 epoch 中断卡死实例。
    engine: Engine,
    /// 单次钩子调用的墙钟预算（来自装配时的 [`RuntimeLimits`]）。
    hook_timeout: std::time::Duration,
}

impl ComponentPlugin {
    /// 把已装配的上下文转发器装入本实例 Store（ADR-0006 挂载接缝）。
    ///
    /// 宿主函数只经该转发器访问权限 / 通知 / 私有存储；重复装配覆盖上一个转发器。
    pub fn attach_context(&mut self, context: Box<dyn PluginContext>) {
        self.store.data_mut().context = Some(context);
    }

    /// 推进本实例独占引擎的 epoch，打断卡在检查点的 guest（测试 / 编排终止用）。
    ///
    /// 引擎按实例独占，中断只作用于本插件，不波及其余实例。
    #[allow(dead_code)] // 测试 / 后续编排终止卡死实例接缝
    pub(crate) fn interrupt(&self) {
        self.engine.increment_epoch();
    }

    /// 按墙钟预算派生看门狗；返回的 guard 在钩子返回后取消看门狗线程。
    fn watchdog(&self) -> crate::watchdog::Watchdog {
        let engine = self.engine.clone();
        let interrupt: crate::watchdog::Interrupt = Arc::new(move || engine.increment_epoch());
        crate::watchdog::Watchdog::arm(interrupt, self.hook_timeout)
    }
}

impl Plugin for ComponentPlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
        // 宿主函数经 `attach_context` 装入 Store 的 owned 转发器访问上下文；`_ctx` 为激活批次
        // 借用参数，trait 签名收敛见 ADR-0006 §5，骨架阶段暂不使用。
        let _watchdog = self.watchdog();
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_activate(&mut self.store)
            .map_err(classify_call)
    }

    fn deactivate(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_deactivate(&mut self.store)
            .map_err(classify_call)
    }

    fn attach_context(&mut self, context: Box<dyn PluginContext>) {
        ComponentPlugin::attach_context(self, context);
    }

    fn on_app_event(&mut self, event: &AppEvent) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        let (name, body) = component_event_parts(event);
        let guest_event = PluginEvent {
            name: name.to_string(),
            body: body.to_string(),
        };
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_on_event(&mut self.store, &guest_event)
            .map_err(classify_call)
    }

    fn on_suspend(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_on_suspend(&mut self.store)
            .map_err(classify_call)
    }

    fn on_resume(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_on_resume(&mut self.store)
            .map_err(classify_call)
    }

    fn on_config_changed(&mut self, change: &ConfigChange) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        let guest_change = GuestConfigChange {
            key: change.key.clone(),
            old: change.old_value.clone(),
            new: change.new_value.clone(),
        };
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_on_config_changed(&mut self.store, &guest_change)
            .map_err(classify_call)
    }

    fn on_theme_changed(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_on_theme_changed(&mut self.store)
            .map_err(classify_call)
    }

    fn on_tick(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        reset_fuel(&mut self.store, self.fuel_per_call)?;
        self.bindings
            .deskmat_l1_plugin()
            .call_on_tick(&mut self.store)
            .map_err(classify_call)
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

    /// 未装配上下文时，宿主能力按 deny-by-default 兜底：能力查询拒绝，通知 / 存储方法空操作。
    #[test]
    fn unassembled_context_denies_capability_and_noops_host_calls() {
        let mut state = ComponentHostState::default();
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
    /// 与生产 [`ComponentHostState`] 并列：测试态在 dev 链路额外挂 core 上下文替身，便于
    /// 直接断言 guest→host 回调落到替身；WASI 装配模式与生产一致。宿主回调经同一转发决策
    /// 落到 core 上下文替身，验证适配器的 guest→host 接缝。
    struct GuestTestState {
        fake: FakePluginContext,
        wasi: WasiCtx,
        table: ResourceTable,
        /// 拒绝模式：复刻装配层 HostPluginContext 的对外能力门语义——对外能力拒绝、私有存储豁免。
        deny_external: bool,
    }

    impl GuestTestState {
        fn new() -> Self {
            Self {
                fake: FakePluginContext::new(),
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
                deny_external: false,
            }
        }

        /// 拒绝模式：能力查询恒拒绝，通知 / 徽标 / 进度 / 预览动作不落地，私有存储仍可读写。
        fn deny_external() -> Self {
            Self {
                fake: FakePluginContext::new(),
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
                deny_external: true,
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
            if self.deny_external {
                return false;
            }
            self.fake.request_capability(&name)
        }

        fn notify(&mut self, title: String, body: String) {
            if !self.deny_external {
                self.fake.notify(&title, &body);
            }
        }

        fn set_badge(&mut self, count: Option<u32>) {
            if !self.deny_external {
                self.fake.set_badge(count);
            }
        }

        fn set_progress(&mut self, progress: Option<f32>) {
            if !self.deny_external {
                self.fake.set_progress(progress);
            }
        }

        fn set_preview_actions(&mut self, actions: Vec<String>) {
            if !self.deny_external {
                self.fake.set_preview_actions(actions);
            }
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

    /// 真实 Rust guest 在拒绝模式（对外能力未授予）下激活：通知 / 徽标等对外能力不落地、不 trap，
    /// 私有存储豁免能力门仍可读写。复刻装配层 HostPluginContext 的 deny 语义（C2.2 未授权复测）。
    /// 产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn denied_external_capabilities_noop_but_storage_still_roundtrips() -> wasmtime::Result<()> {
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
        add_to_linker_sync(&mut linker)?;

        let mut store = Store::new(&engine, GuestTestState::deny_external());
        let component = Component::new(&engine, &bytes)?;
        let bindings = crate::bindings::Deskmat::instantiate(&mut store, &component, &linker)?;
        bindings.deskmat_l1_plugin().call_activate(&mut store)?;

        let fake = &store.data().fake;
        assert!(
            fake.notifications().is_empty(),
            "未授予 notify 能力，通知不应落地: {:?}",
            fake.notifications()
        );
        assert_eq!(fake.badge(), None, "未授予 badge 能力，徽标不应落地");
        assert_eq!(
            fake.storage().get("roundtrip").as_deref(),
            Some("ok"),
            "私有存储豁免能力门，往返仍应命中"
        );
        Ok(())
    }

    /// 真实 Rust guest 经 `PluginEvent` / `ConfigChange` record 入参往返：宿主把两字符串字段与
    /// 两个 `option<string>` 经组件边界传给 guest，guest 把字段经私有存储回显，宿主断言无损。
    /// 产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn guest_record_fields_round_trip_through_boundary() -> wasmtime::Result<()> {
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
        add_to_linker_sync(&mut linker)?;

        let mut store = Store::new(&engine, GuestTestState::new());
        let component = Component::new(&engine, &bytes)?;
        let bindings = crate::bindings::Deskmat::instantiate(&mut store, &component, &linker)?;
        bindings.deskmat_l1_plugin().call_activate(&mut store)?;

        // PluginEvent record：name / body 两字符串字段往返。
        let event = PluginEvent {
            name: "evt-demo".to_string(),
            body: "负载✓".to_string(),
        };
        bindings
            .deskmat_l1_plugin()
            .call_on_event(&mut store, &event)?;

        // ConfigChange record：key 字符串 + old `Some` + new `none` 两个 option 往返。
        let change = GuestConfigChange {
            key: "theme".to_string(),
            old: Some("light".to_string()),
            new: None,
        };
        bindings
            .deskmat_l1_plugin()
            .call_on_config_changed(&mut store, &change)?;

        let fake = &store.data().fake;
        assert_eq!(
            fake.storage().get("event-name").as_deref(),
            Some("evt-demo"),
            "PluginEvent.name 应跨边界无损"
        );
        assert_eq!(
            fake.storage().get("event-body").as_deref(),
            Some("负载✓"),
            "PluginEvent.body 应跨边界无损"
        );
        assert_eq!(fake.storage().get("cfg-key").as_deref(), Some("theme"));
        assert_eq!(fake.storage().get("cfg-old").as_deref(), Some("light"));
        assert_eq!(
            fake.storage().get("cfg-new").as_deref(),
            Some("__none__"),
            "ConfigChange.new 为 none 时应回显哨兵，不与空串混淆"
        );
        Ok(())
    }

    /// 真实 Rust guest 经生产 [`ComponentRuntime::load`] 装配（内嵌 WASI 上下文 / 资源表、限额与
    /// 燃料预算），生命周期往返不 trap；回调落地断言由 [`GuestTestState`] 直连测试覆盖，本测试
    /// 验证生产实例化链路：WASI 装配让 guest 启动链跑通、host 导入解析成功、实例化不抛陷阱。
    /// 产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn real_guest_loads_through_production_runtime() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: guest fixture component not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;

        let runtime = ComponentRuntime::new()?;
        let mut plugin = runtime.load(
            Manifest::new("hello", "组件样例", "1.0.0", "icon.png"),
            &bytes,
        )?;
        // 未装配转发器时 host 回调按 deny-by-default 兜底空操作，guest 不应 trap。
        let mut activation_ctx = FakePluginContext::new();
        plugin.activate(&mut activation_ctx)?;
        plugin.deactivate()?;
        Ok(())
    }

    /// 故障 guest（`activate` 内 panic → Rust panic runtime abort）经生产 [`ComponentRuntime::load`]
    /// 装配，陷阱必须归类为插件故障（`CoreError::Plugin`），而非超时；故障收敛在宿主边界，不污染
    /// 健康实例。产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn faulty_guest_panic_is_classified_as_plugin_error() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-faulty/target/wasm32-wasip2/debug/guest_faulty.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: faulty guest fixture not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;

        let runtime = ComponentRuntime::new()?;
        let mut plugin = runtime.load(
            Manifest::new("faulty", "故障组件", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut activation_ctx = FakePluginContext::new();
        let result = plugin.activate(&mut activation_ctx);
        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "guest panic/abort 陷阱必须归类为插件故障: {result:?}"
        );
        Ok(())
    }

    /// 越界访问 guest（`activate` 内 volatile 读取线性内存范围外地址）经生产 [`ComponentRuntime`]
    /// 装配，原生内存越界 trap 必须归类为插件故障（`CoreError::Plugin`），而非超时；故障收敛在
    /// 宿主边界。产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn oob_guest_memory_access_is_classified_as_plugin_error() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-oob/target/wasm32-wasip2/debug/guest_oob.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: oob guest fixture not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;

        let runtime = ComponentRuntime::new()?;
        let mut plugin = runtime.load(
            Manifest::new("oob", "越界组件", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut activation_ctx = FakePluginContext::new();
        let result = plugin.activate(&mut activation_ctx);
        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "原生内存越界访问必须归类为插件故障: {result:?}"
        );
        Ok(())
    }

    /// 无界递归 guest（`activate` 逐层压帧耗尽调用栈）经生产 [`ComponentRuntime`] 装配，栈溢出
    /// trap 必须归类为插件故障（`CoreError::Plugin`），而非超时；故障收敛在宿主边界。
    /// 产物缺失时跳过。
    #[test]
    fn recursive_guest_stack_overflow_is_classified_as_plugin_error() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-recursive/target/wasm32-wasip2/debug/guest_recursive.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: recursive guest fixture not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;

        // 放开单次燃料预算，让调用栈先于燃料耗尽而触发栈溢出 trap（默认预算会先把递归截断为超时）。
        let limits = RuntimeLimits {
            fuel_per_call: u64::MAX,
            ..RuntimeLimits::default()
        };
        let runtime = ComponentRuntime::with_limits(limits)?;
        let mut plugin = runtime.load(
            Manifest::new("recursive", "递归组件", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut activation_ctx = FakePluginContext::new();
        let result = plugin.activate(&mut activation_ctx);
        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "栈溢出必须归类为插件故障: {result:?}"
        );
        Ok(())
    }

    /// 爆内存 guest（`activate` 按块持续分配直到 `memory.grow` 被限额器拒绝）经生产
    /// [`ComponentRuntime`] 装配，grow 失败必须归类为插件故障（`CoreError::Plugin`），而非超时；
    /// 故障收敛在宿主边界。产物缺失时跳过。
    #[test]
    fn bigmem_guest_memory_growth_rejected_as_plugin_error() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-bigmem/target/wasm32-wasip2/debug/guest_bigmem.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: bigmem guest fixture not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;

        // 限额高于 guest 最小内存（约 18 页）、低于持续分配目标；放开燃料预算，让内存限额先于
        // 燃料耗尽触发 grow 拒绝。
        let limits = RuntimeLimits {
            fuel_per_call: u64::MAX,
            max_memory_bytes: Some(2 * 1024 * 1024),
            ..RuntimeLimits::default()
        };
        let runtime = ComponentRuntime::with_limits(limits)?;
        let mut plugin = runtime.load(
            Manifest::new("bigmem", "爆内存", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut activation_ctx = FakePluginContext::new();
        let result = plugin.activate(&mut activation_ctx);
        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "内存 grow 被拒必须归类为插件故障: {result:?}"
        );
        Ok(())
    }

    /// 死循环 guest（`activate` 内 `loop {}`）经生产 [`ComponentRuntime::load`] 装配，必须在燃料
    /// 耗尽后被归类为超时（`CoreError::Timeout`），而不是卡死宿主线程；故障收敛在宿主边界。
    /// 产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn loop_guest_infinite_loop_is_classified_as_timeout() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-loop/target/wasm32-wasip2/debug/guest_loop.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: loop guest fixture not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;

        let runtime = ComponentRuntime::new()?;
        let mut plugin =
            runtime.load(Manifest::new("loop", "死循环", "1.0.0", "icon.png"), &bytes)?;
        let mut activation_ctx = FakePluginContext::new();
        let result = plugin.activate(&mut activation_ctx);
        assert!(
            matches!(result, Err(CoreError::Timeout(_))),
            "死循环必须因燃料耗尽归类为超时: {result:?}"
        );
        Ok(())
    }

    /// 内存限额拒绝：最小线性内存超出装配限额的组件必须在加载阶段（实例化 active data 段）被
    /// 限额器拒绝，不能爆内存。产物缺失时跳过。
    #[test]
    fn oversized_memory_component_is_rejected_at_load() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: guest fixture component not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;
        // 限额压到 1 页（64 KiB）；真实 Rust guest 最小内存约 17 页，实例化创建内存即超限。
        let limits = RuntimeLimits {
            max_memory_bytes: Some(64 * 1024),
            ..RuntimeLimits::default()
        };
        let runtime = ComponentRuntime::with_limits(limits)?;

        let result = runtime.load(
            Manifest::new("bigmem", "大内存", "1.0.0", "icon.png"),
            &bytes,
        );
        assert!(
            result.is_err(),
            "最小内存超出限额的组件必须在加载阶段被限额器拒绝"
        );
        Ok(())
    }

    /// 组件格式识别须与 core-module 字节区分：core-module WAT 不被识别为组件，真实 guest 组件
    /// 被识别为组件；后者产物缺失时跳过（fixture 构建纳入 xtask 前的兜底）。
    #[test]
    fn recognizes_distinguishes_component_from_core_module() -> wasmtime::Result<()> {
        let runtime = ComponentRuntime::new()?;
        let core_wat = r#"
            (module
                (func $activate (export "activate"))
                (func $deactivate (export "deactivate"))
            )"#;
        let core_bytes = wat::parse_str(core_wat)?;
        assert!(
            !runtime.recognizes(&core_bytes),
            "core-module 字节不应识别为组件模型产物"
        );

        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        let Ok(bytes) = std::fs::read(path) else {
            eprintln!("skip: guest fixture component not built");
            return Ok(());
        };
        assert!(
            runtime.recognizes(&bytes),
            "guest-hello 组件字节应识别为组件"
        );
        Ok(())
    }

    /// 多插件并发崩溃隔离（生产组件适配器路径）：共享同一 [`ComponentRuntime`] 配额端口，
    /// 每实例经 `load` 装配独立引擎 / 链接器 / [`Store`]；scoped 线程内并发拉起多个健康 guest
    /// 实例与 1 个故障 guest 实例，故障 `activate` 收敛为插件故障，健康实例装配与激活不 trap，
    /// 线程错误不传染主线程。通知 / 私有存储互不串扰的细粒度断言由早期直连并发测试覆盖；本测试验证
    /// 生产运行时下独立引擎 + Store 隔离在并发负载下成立。产物缺失时跳过。
    #[test]
    fn concurrent_faulty_guest_does_not_pollute_healthy_instances() -> wasmtime::Result<()> {
        let healthy_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        let faulty_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-faulty/target/wasm32-wasip2/debug/guest_faulty.wasm"
        );
        if std::fs::metadata(healthy_path).is_err() || std::fs::metadata(faulty_path).is_err() {
            eprintln!("skip: healthy/faulty guest fixtures not built");
            return Ok(());
        }
        let healthy_bytes = std::fs::read(healthy_path)?;
        let faulty_bytes = std::fs::read(faulty_path)?;

        const HEALTHY_COUNT: usize = 3;
        let runtime = &ComponentRuntime::new()?;

        let (healthy_results, faulty_result) = std::thread::scope(|scope| {
            let mut healthy_handles = Vec::with_capacity(HEALTHY_COUNT);
            for _ in 0..HEALTHY_COUNT {
                let healthy_bytes = &healthy_bytes;
                let handle = scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                    let mut plugin = runtime.load(
                        Manifest::new("hello", "组件样例", "1.0.0", "icon.png"),
                        healthy_bytes,
                    )?;
                    let mut ctx = FakePluginContext::new();
                    Ok(plugin.activate(&mut ctx))
                });
                healthy_handles.push(handle);
            }

            let faulty_handle =
                scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                    let mut plugin = runtime.load(
                        Manifest::new("faulty", "故障组件", "1.0.0", "icon.png"),
                        &faulty_bytes,
                    )?;
                    let mut ctx = FakePluginContext::new();
                    Ok(plugin.activate(&mut ctx))
                });

            let healthy: Vec<wasmtime::Result<deskmat_core::Result<()>>> = healthy_handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(wasmtime::Error::msg("健康实例线程 join 失败")))
                })
                .collect();
            let faulty = faulty_handle
                .join()
                .unwrap_or_else(|_| Err(wasmtime::Error::msg("故障实例线程 join 失败")));
            (healthy, faulty)
        });

        // 故障实例：并发下仍收敛为插件故障，错误不传染主线程或健康实例。
        let faulty_is_plugin = matches!(faulty_result, Ok(Err(CoreError::Plugin(_))));
        assert!(
            faulty_is_plugin,
            "并发故障 guest 必须收敛为插件故障: {faulty_result:?}"
        );

        // 健康实例：装配与激活均成功，独立 Store 未被故障实例污染。
        assert_eq!(healthy_results.len(), HEALTHY_COUNT);
        for result in &healthy_results {
            let ok = match result {
                Ok(inner) => inner.is_ok(),
                Err(_) => false,
            };
            assert!(ok, "并发下健康实例装配 / 激活不应失败: {result:?}");
        }
        Ok(())
    }

    /// 超时（卡死）实例与健康实例并发：死循环 guest 燃料耗尽归类为 [`CoreError::Timeout`]，
    /// 且不影响同引擎健康实例的装配 / 激活；独立 Store 隔离在 Timeout 场景下成立。
    /// 产物缺失时跳过。
    #[test]
    fn concurrent_timeout_guest_does_not_pollute_healthy_instances() -> wasmtime::Result<()> {
        let healthy_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        let loop_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-loop/target/wasm32-wasip2/debug/guest_loop.wasm"
        );
        if std::fs::metadata(healthy_path).is_err() || std::fs::metadata(loop_path).is_err() {
            eprintln!("skip: healthy/loop guest fixtures not built");
            return Ok(());
        }
        let healthy_bytes = std::fs::read(healthy_path)?;
        let loop_bytes = std::fs::read(loop_path)?;

        const HEALTHY_COUNT: usize = 3;
        let runtime = &ComponentRuntime::new()?;

        let (healthy_results, loop_result) = std::thread::scope(|scope| {
            let mut healthy_handles = Vec::with_capacity(HEALTHY_COUNT);
            for _ in 0..HEALTHY_COUNT {
                let healthy_bytes = &healthy_bytes;
                let handle = scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                    let mut plugin = runtime.load(
                        Manifest::new("hello", "组件样例", "1.0.0", "icon.png"),
                        healthy_bytes,
                    )?;
                    let mut ctx = FakePluginContext::new();
                    Ok(plugin.activate(&mut ctx))
                });
                healthy_handles.push(handle);
            }

            let loop_handle = scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                let mut plugin = runtime.load(
                    Manifest::new("loop", "死循环组件", "1.0.0", "icon.png"),
                    &loop_bytes,
                )?;
                let mut ctx = FakePluginContext::new();
                Ok(plugin.activate(&mut ctx))
            });

            let healthy: Vec<wasmtime::Result<deskmat_core::Result<()>>> = healthy_handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(wasmtime::Error::msg("健康实例线程 join 失败")))
                })
                .collect();
            let timed_out = loop_handle
                .join()
                .unwrap_or_else(|_| Err(wasmtime::Error::msg("超时实例线程 join 失败")));
            (healthy, timed_out)
        });

        // 死循环实例：并发下收敛为超时，错误不传染主线程或健康实例。
        let loop_is_timeout = matches!(loop_result, Ok(Err(CoreError::Timeout(_))));
        assert!(
            loop_is_timeout,
            "并发死循环 guest 必须收敛为超时: {loop_result:?}"
        );

        // 健康实例：装配与激活均成功，独立 Store 未被卡死实例污染。
        assert_eq!(healthy_results.len(), HEALTHY_COUNT);
        for result in &healthy_results {
            let ok = match result {
                Ok(inner) => inner.is_ok(),
                Err(_) => false,
            };
            assert!(ok, "并发下健康实例装配 / 激活不应失败: {result:?}");
        }
        Ok(())
    }
}
