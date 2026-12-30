//! 测试替身与契约测试。
//!
//! 本模块只在 `cfg(test)` 或启用 `testing` feature 时编译，生产构建里不存在。
//!
//! ## 为什么放在 core
//!
//! 1. **G1.1**：`core` 里 10 个 trait 各有一套内存实现，业务代码与测试都能脱离 Win32 运行；
//! 2. **G3.1 / G3.2**：契约测试写成接受 `&dyn Trait` 的函数，同一套断言既能跑假实现，
//!    也能跑真实平台实现，新增平台实现时不需要重写测试；
//! 3. 测试里禁止 `unwrap` / `expect` / `panic`（workspace lint），所以替身必须提供
//!    可断言的状态读取接口，而不是只记录"调用过"。
//!
//! ## 用法
//!
//! ```ignore
//! use deskmat_core::testing::{surface_contract, FakeSurface};
//!
//! surface_contract(&FakeSurface::new());        // 假实现
//! surface_contract(&Win32Window::create(..)?);  // 真实实现，同一套断言
//! ```

mod contract;
mod fakes;

pub use contract::{
    appbar_contract, background_registry_contract, config_migration_contract,
    config_store_contract, config_subscriber_contract, event_bus_contract,
    event_subscriber_contract, intent_forwarder_contract, permission_authorizer_contract,
    plugin_context_contract, plugin_contract, plugin_storage_contract, scheduler_contract,
    single_instance_guard_contract, surface_contract, theme_source_contract,
    ui_dispatcher_contract, ui_host_contract,
};
pub use fakes::{
    FakeAppBar, FakeBackgroundRegistry, FakeConfigMigration, FakeConfigStore, FakeConfigSubscriber,
    FakeEventPublisher, FakeEventSubscriber, FakeIntentForwarder, FakePlugin, FakePluginContext,
    FakePluginStorage, FakePrompter, FakeScheduler, FakeSingleInstanceGuard, FakeSurface,
    FakeThemeSource, FakeUiDispatcher, FakeUiHost,
};
