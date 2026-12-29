//! 契约测试：同一套断言同时适用于假实现与真实平台实现。
//!
//! 约定：
//! - 函数接受 `&dyn Trait` / `&mut dyn Trait`，不关心具体类型；
//! - 只断言**契约层面**的行为（幂等性、错误时机、顺序），不断言实现细节；
//! - 断言消息写清"违反了哪条约定"，失败时不需要回溯测试代码。

use crate::appbar::AppBarHost;
use crate::background::{BackgroundId, BackgroundRegistry};
use crate::bus::{AppEvent, CustomEvent, EventBus, EventPublisher, EventSubscriber};
use crate::config::{ConfigChange, ConfigChangeSubscriber, ConfigMigration, ConfigStore};
use crate::dispatch::{AppBarId, SurfaceId, UiDispatcher, UiHost};
use crate::permission::{PermissionAuthorizer, PermissionState};
use crate::plugin::{Plugin, PluginContext, PluginStorage};
use crate::scheduler::{Scheduler, TaskId};
use crate::single_instance::{AppIntent, ForwardResult, IntentForwarder, SingleInstanceGuard};
use crate::surface::Surface;
use crate::theme::ThemeSource;
use crate::types::{Edge, Rect};
use std::collections::BTreeMap;
use std::time::Duration;

/// [`Surface`] 契约。
///
/// 覆盖：初始不可见、show/hide 幂等、几何写入可读回、`is_topmost` 稳定。
pub fn surface_contract(surface: &dyn Surface) {
    assert!(!surface.is_visible(), "新表面默认必须不可见");

    assert!(surface.show().is_ok(), "show 必须成功");
    assert!(surface.is_visible(), "show 之后必须可见");
    assert!(surface.show().is_ok(), "重复 show 必须幂等成功");
    assert!(surface.is_visible(), "幂等 show 之后仍须可见");

    let bounds = Rect::new(10, 20, 48, 600);
    assert!(surface.set_bounds(bounds).is_ok(), "set_bounds 必须成功");
    let actual = surface.bounds();
    assert_eq!(actual.w, bounds.w, "set_bounds 后宽度必须生效");
    assert_eq!(actual.h, bounds.h, "set_bounds 后高度必须生效");

    let topmost = surface.is_topmost();
    assert_eq!(
        surface.is_topmost(),
        topmost,
        "is_topmost 必须稳定，不能两次调用给出不同答案"
    );

    assert!(surface.hide().is_ok(), "hide 必须成功");
    assert!(!surface.is_visible(), "hide 之后必须不可见");
    assert!(surface.hide().is_ok(), "重复 hide 必须幂等成功");
}

/// [`AppBarHost`] 契约。
///
/// 覆盖：初始未注册、未注册时写操作报错、注册/注销幂等、注册后可设置几何。
pub fn appbar_contract(appbar: &mut dyn AppBarHost) {
    assert!(!appbar.is_registered(), "新 AppBar 默认必须未注册");

    assert!(
        appbar.set_bounds(Rect::new(0, 0, 48, 600)).is_err(),
        "未注册时 set_bounds 必须报错，不能静默忽略"
    );
    assert!(
        appbar.set_auto_hide(true).is_err(),
        "未注册时 set_auto_hide 必须报错，不能静默忽略"
    );

    assert!(appbar.register(Edge::Right, 48).is_ok(), "注册必须成功");
    assert!(appbar.is_registered(), "注册之后必须处于已注册状态");
    assert!(
        appbar.register(Edge::Right, 48).is_ok(),
        "重复注册必须幂等成功"
    );

    assert!(
        appbar.set_bounds(Rect::new(0, 0, 48, 600)).is_ok(),
        "已注册时 set_bounds 必须成功"
    );
    assert!(
        appbar.set_auto_hide(true).is_ok(),
        "已注册时 set_auto_hide 必须成功"
    );

    assert!(appbar.unregister().is_ok(), "注销必须成功");
    assert!(!appbar.is_registered(), "注销之后必须处于未注册状态");
    assert!(appbar.unregister().is_ok(), "重复注销必须幂等成功");
    assert!(!appbar.is_registered(), "幂等注销之后仍须未注册");
}

/// [`ThemeSource`] 契约。
///
/// 只覆盖**可观测且不依赖改系统设置**的部分：连续读取稳定、无变化时 `has_changed` 为假。
/// "变化后返回一次 true" 无法在真实实现上安全验证（需要改系统主题），由假实现单独覆盖。
pub fn theme_source_contract(source: &dyn ThemeSource) {
    let first = source.current();
    let second = source.current();
    assert_eq!(first.mode, second.mode, "连续读取的主题模式必须稳定");
    assert_eq!(first.accent, second.accent, "连续读取的强调色必须稳定");
    assert_eq!(
        first.high_contrast, second.high_contrast,
        "连续读取的高对比度标记必须稳定"
    );

    assert!(!source.has_changed(), "没有变化时 has_changed 必须为假");
    assert!(!source.has_changed(), "连续探测 has_changed 必须幂等返回假");
}

/// [`EventBus`] 契约。
///
/// 覆盖：空队列立即返回、多订阅者各收一份、单订阅者内按发布顺序到达。
pub fn event_bus_contract(bus: &EventBus) {
    let mut first = bus.subscribe();
    let mut second = bus.subscribe();

    assert!(
        first.try_recv().is_none(),
        "空队列的 try_recv 必须立即返回 None（非阻塞）"
    );

    bus.publish(AppEvent::QuitRequested);
    bus.publish(AppEvent::Custom(CustomEvent::new("core", "ping")));

    assert_eq!(
        first.try_recv(),
        Some(AppEvent::QuitRequested),
        "第一个事件必须原样送达"
    );
    assert_eq!(
        first.try_recv(),
        Some(AppEvent::Custom(CustomEvent::new("core", "ping"))),
        "事件必须按发布顺序送达"
    );
    assert!(
        first.try_recv().is_none(),
        "队列取空后 try_recv 必须返回 None"
    );
    assert_eq!(
        second.try_recv(),
        Some(AppEvent::QuitRequested),
        "每个订阅者都必须收到独立副本"
    );
}

/// [`PluginStorage`] 契约。
///
/// 覆盖：缺省返回 `None`、写入可读、覆盖生效、删除幂等。
pub fn plugin_storage_contract(storage: &mut dyn PluginStorage) {
    assert!(storage.get("missing").is_none(), "未写入的键必须返回 None");

    storage.set("key", "v1");
    assert_eq!(
        storage.get("key").as_deref(),
        Some("v1"),
        "写入后必须能原样读出"
    );

    storage.set("key", "v2");
    assert_eq!(storage.get("key").as_deref(), Some("v2"), "覆盖写必须生效");

    storage.remove("key");
    assert!(storage.get("key").is_none(), "删除后必须返回 None");
    storage.remove("key");
    assert!(
        storage.get("key").is_none(),
        "重复删除必须幂等，不得报错或复活旧值"
    );
}

/// [`ConfigStore`] 契约。
///
/// 覆盖：缺省返回 `None`、写入可读、覆盖生效、各订阅者独立收到含键/旧值/新值的变更。
pub fn config_store_contract(store: &mut dyn ConfigStore) {
    assert!(store.get("theme").is_none(), "未写入的键必须返回 None");

    assert!(
        store.set("theme", "dark".to_string()).is_ok(),
        "写入必须成功"
    );
    assert_eq!(
        store.get("theme").as_deref(),
        Some("dark"),
        "写入后必须能原样读出"
    );

    assert!(
        store.set("theme", "light".to_string()).is_ok(),
        "覆盖写必须成功"
    );
    assert_eq!(
        store.get("theme").as_deref(),
        Some("light"),
        "覆盖写必须生效"
    );

    let mut first = store.subscribe();
    let mut second = store.subscribe();
    assert!(
        first.try_recv().is_none(),
        "空队列的 try_recv 必须立即返回 None（非阻塞）"
    );

    assert!(
        store.set("accent", "0078D4".to_string()).is_ok(),
        "第二次写入必须成功"
    );

    let first_change = first.try_recv();
    assert!(
        matches!(&first_change, Some(c) if c.key == "accent" && c.new_value.as_deref() == Some("0078D4")),
        "第一个订阅者必须收到 accent 变更"
    );
    let second_change = second.try_recv();
    assert!(
        matches!(&second_change, Some(c) if c.key == "accent"),
        "每个订阅者都必须收到独立副本"
    );

    assert!(
        store.set("accent", "FFFFFF".to_string()).is_ok(),
        "再次覆盖必须成功"
    );
    let update = first.try_recv();
    assert!(
        matches!(&update, Some(c) if c.old_value.as_deref() == Some("0078D4") && c.new_value.as_deref() == Some("FFFFFF")),
        "变更记录必须携带旧值与新值"
    );

    let entries = store.entries();
    assert_eq!(entries.len(), 2, "枚举必须覆盖全部写入键");
    assert!(
        entries
            .iter()
            .any(|(key, value)| key == "theme" && value == "light"),
        "枚举必须包含 theme 的当前值"
    );
    assert!(
        entries
            .iter()
            .any(|(key, value)| key == "accent" && value == "FFFFFF"),
        "枚举必须包含 accent 的当前值"
    );
}

/// [`Scheduler`] 契约。
///
/// 覆盖：注册返回独立标识、取消已注册任务成功、取消不存在 / 重复取消幂等成功。
pub fn scheduler_contract(scheduler: &mut dyn Scheduler) {
    let first = scheduler.register(Duration::from_secs(1), Box::new(|| {}));
    let second = scheduler.register(Duration::from_secs(5), Box::new(|| {}));
    assert!(first.is_ok(), "注册必须成功");
    assert!(second.is_ok(), "注册必须成功");
    let first_id = match first {
        Ok(id) => id,
        Err(_) => return,
    };
    let second_id = match second {
        Ok(id) => id,
        Err(_) => return,
    };
    assert_ne!(first_id, second_id, "每次注册必须返回独立标识");

    assert!(scheduler.cancel(first_id).is_ok(), "取消已注册任务必须成功");
    assert!(
        scheduler.cancel(TaskId::new(999_999)).is_ok(),
        "取消不存在的任务必须幂等成功"
    );
    assert!(scheduler.cancel(first_id).is_ok(), "重复取消必须幂等成功");
}

/// [`BackgroundRegistry`] 契约。
///
/// 覆盖：登记返回独立标识、取消已注册任务成功、取消不存在 / 重复取消幂等、
/// `collect` 后存活数清零、重复回收幂等。真实注册表的 Abandoned 判定由其自身测试覆盖。
pub fn background_registry_contract(reg: &mut dyn BackgroundRegistry) {
    let first = reg.spawn("a".to_string(), Box::new(|_| {}));
    let second = reg.spawn("b".to_string(), Box::new(|_| {}));
    assert!(first.is_ok(), "登记必须成功");
    assert!(second.is_ok(), "登记必须成功");
    let first_id = match first {
        Ok(id) => id,
        Err(_) => return,
    };
    let second_id = match second {
        Ok(id) => id,
        Err(_) => return,
    };
    assert_ne!(first_id, second_id, "每次登记必须返回独立标识");
    assert_eq!(reg.active_count(), 2, "登记后存活数应为 2");

    assert!(reg.cancel(first_id).is_ok(), "取消已注册任务必须成功");
    assert!(
        reg.cancel(BackgroundId::new(999_999)).is_ok(),
        "取消不存在的任务必须幂等成功"
    );
    assert!(reg.cancel(first_id).is_ok(), "重复取消必须幂等成功");

    let report = reg.collect(Duration::from_secs(1));
    assert_eq!(report.records.len(), 2, "回收记录应覆盖全部存活任务");
    assert!(report.abandoned.is_empty(), "契约实现不得遗留 Abandoned 项");
    assert!(report.succeeded, "回收后不应遗留需要强制回收的任务");
    assert_eq!(reg.active_count(), 0, "回收后存活数必须清零");

    let repeated = reg.collect(Duration::from_secs(1));
    assert!(
        repeated.records.is_empty(),
        "重复回收必须幂等，不再产生记录"
    );
}

/// [`PermissionAuthorizer`] 契约。
///
/// 覆盖：未登记能力状态为 Unknown、授权判定为拒绝；撤销未知状态保持 Unknown。
/// 授予 / 拒绝粘性 / 撤销后立即生效的转换由替身自身测试覆盖。
pub fn permission_authorizer_contract(authorizer: &mut dyn PermissionAuthorizer) {
    assert_eq!(
        authorizer.state("clipboard.read"),
        PermissionState::Unknown,
        "未登记能力状态必须为 Unknown"
    );
    assert!(
        !authorizer.authorize("clipboard.read").is_allowed(),
        "未授予能力必须被拒绝"
    );

    authorizer.revoke("clipboard.read");
    assert_eq!(
        authorizer.state("clipboard.read"),
        PermissionState::Unknown,
        "撤销未知能力不应产生新状态"
    );
}

/// [`EventSubscriber`] 契约。
///
/// 只覆盖订阅者自身可观测的部分：空队列立即返回 `None`（非阻塞）；
/// 投递顺序与多订阅者副本由 [`event_bus_contract`] 覆盖。
pub fn event_subscriber_contract(subscriber: &mut dyn EventSubscriber) {
    assert!(
        subscriber.try_recv().is_none(),
        "空队列的 try_recv 必须立即返回 None（非阻塞）"
    );
}

/// [`ConfigChangeSubscriber`] 契约。
///
/// 只覆盖订阅者自身可观测的部分：空队列立即返回 `None`；变更载荷由
/// [`config_store_contract`] 覆盖。
pub fn config_subscriber_contract(subscriber: &mut dyn ConfigChangeSubscriber) {
    assert!(
        subscriber.try_recv().is_none(),
        "空队列的 try_recv 必须立即返回 None（非阻塞）"
    );
}

/// [`ConfigMigration`] 契约。
///
/// 覆盖：方向必须由低版本到高版本；对空键值表执行 `apply` 必须成功。
/// 具体键值变换由迁移实现自身的单元测试覆盖。
pub fn config_migration_contract(migration: &dyn ConfigMigration) {
    assert!(
        migration.source_version() < migration.target_version(),
        "迁移必须从低版本到高版本，v{} → v{} 不合法",
        migration.source_version(),
        migration.target_version()
    );

    let mut entries = BTreeMap::new();
    assert!(
        migration.apply(&mut entries).is_ok(),
        "在空键值表上执行迁移必须成功"
    );
}

/// [`UiHost`] 契约。
///
/// 覆盖：未知编号的表面 / AppBar 都必须返回 `None`，不得越界或返回悬空对象。
/// 已登记对象的读写由替身自身测试覆盖。
pub fn ui_host_contract(host: &mut dyn UiHost) {
    assert!(
        host.surface_mut(SurfaceId::new(99_999)).is_none(),
        "未知表面编号必须返回 None"
    );
    assert!(
        host.appbar_mut(AppBarId::new(99_999)).is_none(),
        "未知 AppBar 编号必须返回 None"
    );
}

/// [`UiDispatcher`] 契约。
///
/// 覆盖：任务入队成功；`is_ui_thread` 连续调用结果稳定。
/// 任务最终在 UI 线程执行的语义由 dispatch 模块的线程集成测试覆盖。
pub fn ui_dispatcher_contract(dispatcher: &dyn UiDispatcher) {
    assert!(
        dispatcher.post(Box::new(|_| {})).is_ok(),
        "投递任务必须成功"
    );

    let first = dispatcher.is_ui_thread();
    let second = dispatcher.is_ui_thread();
    assert_eq!(
        first, second,
        "is_ui_thread 两次调用结果必须稳定，不能前后矛盾"
    );
}

/// [`PluginContext`] 契约。
///
/// 覆盖：私有存储读写可往返；未声明的能力请求返回 `false`。
/// 徽标 / 进度 / 通知等记录性设置由替身自身测试覆盖。
pub fn plugin_context_contract(ctx: &mut dyn PluginContext) {
    assert!(
        ctx.storage().get("missing").is_none(),
        "未写入的存储键必须返回 None"
    );
    ctx.storage().set("key", "v1");
    assert_eq!(
        ctx.storage().get("key").as_deref(),
        Some("v1"),
        "存储写入后必须能原样读出"
    );

    assert!(
        !ctx.request_capability("unknown.capability"),
        "未授予的能力必须返回 false"
    );
}

/// [`Plugin`] 契约。
///
/// 覆盖：清单 id 非空；激活、事件投递、停用均成功。
/// 激活态与事件记录由替身自身测试覆盖。
pub fn plugin_contract(plugin: &mut dyn Plugin, ctx: &mut dyn PluginContext) {
    assert!(!plugin.manifest().id.is_empty(), "插件清单 id 不得为空");
    assert!(plugin.activate(ctx).is_ok(), "激活必须成功");
    assert!(plugin.on_suspend().is_ok(), "挂起钩子必须成功");
    assert!(plugin.on_resume().is_ok(), "恢复钩子必须成功");
    let change = ConfigChange {
        key: "theme".to_string(),
        old_value: Some("light".to_string()),
        new_value: Some("dark".to_string()),
    };
    assert!(
        plugin.on_config_changed(&change).is_ok(),
        "配置变更钩子必须成功"
    );
    assert!(plugin.on_theme_changed().is_ok(), "主题变更钩子必须成功");
    assert!(
        plugin
            .on_app_event(&AppEvent::Custom(CustomEvent::new("tick", "payload")))
            .is_ok(),
        "事件投递必须成功"
    );
    assert!(plugin.deactivate().is_ok(), "停用必须成功");
}

/// [`SingleInstanceGuard`] 契约。
///
/// 覆盖：抢占成功；同一守卫重复抢占返回一致的锁结果。
pub fn single_instance_guard_contract(guard: &mut dyn SingleInstanceGuard) {
    assert!(
        guard.poll_intent().is_none(),
        "无转发意图时轮询必须返回 None"
    );
    let first = guard.acquire();
    assert!(first.is_ok(), "抢占必须成功");
    let second = guard.acquire();
    assert!(second.is_ok(), "重复抢占必须成功");
    if let (Ok(first_lock), Ok(second_lock)) = (first, second) {
        assert_eq!(first_lock, second_lock, "同一守卫重复抢占的锁结果必须一致");
    }
}

/// [`IntentForwarder`] 契约。
///
/// 覆盖：转发成功；返回结果与预期的握手结论一致。
pub fn intent_forwarder_contract(forwarder: &dyn IntentForwarder, expected: ForwardResult) {
    let intent = AppIntent::new(Some("pomodoro".into()));
    let result = forwarder.forward(&intent);
    assert!(result.is_ok(), "转发必须成功");
    assert_eq!(
        result.ok(),
        Some(expected),
        "转发结果必须与预期的握手结论一致"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::EVENT_QUEUE_CAPACITY;
    use crate::permission::MemoryAuthorizer;
    use crate::plugin::Manifest;
    use crate::single_instance::{ForwardResult, InstanceLock};
    use crate::testing::{
        FakeAppBar, FakeBackgroundRegistry, FakeConfigMigration, FakeConfigStore,
        FakeEventPublisher, FakeEventSubscriber, FakeIntentForwarder, FakePlugin,
        FakePluginContext, FakePluginStorage, FakeScheduler, FakeSingleInstanceGuard, FakeSurface,
        FakeThemeSource, FakeUiDispatcher, FakeUiHost,
    };
    use crate::theme::Theme;
    use crate::types::ThemeMode;

    #[test]
    fn fake_surface_satisfies_contract() {
        surface_contract(&FakeSurface::new());
    }

    #[test]
    fn fake_appbar_satisfies_contract() {
        let mut appbar = FakeAppBar::new();
        appbar_contract(&mut appbar);
        assert_eq!(appbar.edge(), Some(Edge::Right), "注册边缘必须被记住");
        assert_eq!(appbar.thickness(), 48, "占位厚度必须被记住");
    }

    #[test]
    fn fake_theme_source_satisfies_contract() {
        let source = FakeThemeSource::new(Theme::new(ThemeMode::Dark, 0x00_78_D4));
        theme_source_contract(&source);
    }

    #[test]
    fn real_event_bus_satisfies_contract() {
        event_bus_contract(&EventBus::new());
    }

    #[test]
    fn event_bus_preserves_fifo_and_independent_subscribers() {
        let bus = EventBus::new();
        let mut first = bus.subscribe();
        let mut second = bus.subscribe();

        let events = [
            AppEvent::ThemeChanged,
            AppEvent::DisplayChanged,
            AppEvent::QuitRequested,
            AppEvent::Custom(CustomEvent::new("core", "x")),
        ];
        for event in &events {
            bus.publish(event.clone());
        }

        for expected in &events {
            assert_eq!(
                first.try_recv(),
                Some(expected.clone()),
                "同一订阅者必须按发布顺序 FIFO 到达"
            );
            assert_eq!(
                second.try_recv(),
                Some(expected.clone()),
                "每个订阅者都必须收到独立副本"
            );
        }

        assert!(first.try_recv().is_none(), "队列取空后不得重复推送");
        assert!(second.try_recv().is_none(), "队列取空后不得重复推送");
    }

    #[test]
    fn event_bus_drops_oldest_when_over_capacity() {
        let bus = EventBus::new();
        let mut subscriber = bus.subscribe();

        let total = EVENT_QUEUE_CAPACITY + 3;
        for i in 0..total {
            bus.publish(AppEvent::Custom(CustomEvent::new("core", format!("{i}"))));
        }

        assert_eq!(bus.dropped_count(), 3, "超出上限的最旧事件必须被丢弃");

        // 队列只保留最后 CAPACITY 条：首条应是第 4 条（index 3）。
        let first = subscriber.try_recv();
        assert!(
            matches!(first, Some(AppEvent::Custom(ref event)) if event.body == "3"),
            "被淘汰的必须是最旧事件"
        );
        let mut remaining = 1;
        while subscriber.try_recv().is_some() {
            remaining += 1;
        }
        assert_eq!(
            remaining, EVENT_QUEUE_CAPACITY,
            "队列长度必须封顶在容量上限"
        );
    }

    #[test]
    fn slow_consumer_queue_stays_bounded() {
        let bus = EventBus::new();
        let _subscriber = bus.subscribe(); // 一直不消费

        for i in 0..(EVENT_QUEUE_CAPACITY * 2) {
            bus.publish(AppEvent::Custom(CustomEvent::new("core", format!("{i}"))));
        }

        assert_eq!(bus.subscriber_count(), 1, "存活订阅者不应被回收");
        assert_eq!(
            bus.dropped_count(),
            EVENT_QUEUE_CAPACITY,
            "慢消费者最多只保留上限条数，其余旧事件被淘汰"
        );
    }

    #[test]
    fn fake_plugin_storage_satisfies_contract() {
        let mut storage = FakePluginStorage::new();
        plugin_storage_contract(&mut storage);
    }

    #[test]
    fn fake_config_store_satisfies_contract() {
        let mut store = FakeConfigStore::new();
        config_store_contract(&mut store);
    }

    #[test]
    fn fake_scheduler_satisfies_contract() {
        let mut scheduler = FakeScheduler::new();
        scheduler_contract(&mut scheduler);
        assert_eq!(scheduler.len(), 1, "取消后只保留第二个任务");
        assert_eq!(scheduler.cancelled_ids(), &[TaskId::new(0)]);
    }

    #[test]
    fn fake_background_registry_satisfies_contract() {
        let mut registry = FakeBackgroundRegistry::new();
        background_registry_contract(&mut registry);
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn fake_background_cancel_all_records_every_task() {
        let mut registry = FakeBackgroundRegistry::new();
        let first = registry.spawn("a".to_string(), Box::new(|_| {}));
        let second = registry.spawn("b".to_string(), Box::new(|_| {}));
        let (first_id, second_id) = match (first, second) {
            (Ok(a), Ok(b)) => (a, b),
            _ => return,
        };

        registry.cancel_all();

        assert_eq!(registry.cancelled_ids(), &[first_id, second_id]);
        let report = registry.collect(Duration::from_secs(1));
        assert_eq!(report.records.len(), 2);
        assert_eq!(registry.active_count(), 0);
    }

    #[test]
    fn memory_authorizer_satisfies_contract() {
        let mut authorizer = MemoryAuthorizer::new(vec!["clipboard.read".to_string()]);
        permission_authorizer_contract(&mut authorizer);
    }

    #[test]
    fn fake_event_subscriber_satisfies_contract() {
        let mut subscriber = FakeEventSubscriber::new();
        event_subscriber_contract(&mut subscriber);
    }

    #[test]
    fn fake_config_subscriber_satisfies_contract() {
        let store = FakeConfigStore::new();
        let mut subscriber = store.subscribe();
        config_subscriber_contract(&mut *subscriber);
    }

    #[test]
    fn fake_config_migration_satisfies_contract() {
        let migration = FakeConfigMigration::new(1, 2);
        config_migration_contract(&migration);
    }

    #[test]
    fn fake_ui_host_satisfies_contract() {
        let mut host = FakeUiHost::new();
        ui_host_contract(&mut host);
    }

    #[test]
    fn fake_ui_dispatcher_satisfies_contract() {
        let dispatcher = FakeUiDispatcher::new();
        ui_dispatcher_contract(&dispatcher);
    }

    #[test]
    fn fake_plugin_context_satisfies_contract() {
        let mut ctx = FakePluginContext::new();
        plugin_context_contract(&mut ctx);
    }

    #[test]
    fn fake_plugin_satisfies_contract() {
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png");
        let mut plugin = FakePlugin::new(manifest);
        let mut ctx = FakePluginContext::new();
        plugin_contract(&mut plugin, &mut ctx);

        assert_eq!(plugin.suspends(), 1, "替身应记录挂起调用");
        assert_eq!(plugin.resumes(), 1, "替身应记录恢复调用");
        assert_eq!(plugin.config_changes().len(), 1, "替身应记录配置变更");
        assert_eq!(plugin.config_changes()[0].key, "theme");
        assert_eq!(plugin.theme_changes(), 1, "替身应记录主题切换调用");
    }

    #[test]
    fn fake_single_instance_guard_satisfies_contract() {
        let mut guard = FakeSingleInstanceGuard::new(InstanceLock::Acquired);
        single_instance_guard_contract(&mut guard);
    }

    #[test]
    fn fake_intent_forwarder_satisfies_contract() {
        let forwarder = FakeIntentForwarder::new(ForwardResult::Delivered);
        intent_forwarder_contract(&forwarder, ForwardResult::Delivered);
    }

    #[test]
    fn fake_theme_source_reports_change_exactly_once() {
        let source = FakeThemeSource::new(Theme::new(ThemeMode::Dark, 0x00_78_D4));
        assert!(!source.has_changed(), "初始状态不应报告变化");

        source.set(Theme::new(ThemeMode::Light, 0x00_78_D4));
        assert!(source.has_changed(), "主题改变后必须报告一次变化");
        assert!(!source.has_changed(), "同一次变化不得重复上报");
    }

    #[test]
    fn fake_event_publisher_records_events() {
        let publisher = FakeEventPublisher::new();
        assert!(publisher.is_empty());

        publisher.publish(AppEvent::ThemeChanged);
        assert_eq!(publisher.len(), 1);

        let taken = publisher.take();
        assert_eq!(
            taken,
            vec![AppEvent::ThemeChanged],
            "取出的顺序必须与发布一致"
        );
        assert!(publisher.is_empty(), "取空之后记录必须清空");
    }
}
