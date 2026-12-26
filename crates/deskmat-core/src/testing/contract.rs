//! 契约测试：同一套断言同时适用于假实现与真实平台实现。
//!
//! 约定：
//! - 函数接受 `&dyn Trait` / `&mut dyn Trait`，不关心具体类型；
//! - 只断言**契约层面**的行为（幂等性、错误时机、顺序），不断言实现细节；
//! - 断言消息写清"违反了哪条约定"，失败时不需要回溯测试代码。

use crate::appbar::AppBarHost;
use crate::bus::{AppEvent, EventBus, EventPublisher};
use crate::config::ConfigStore;
use crate::plugin::PluginStorage;
use crate::scheduler::{Scheduler, TaskId};
use crate::surface::Surface;
use crate::theme::ThemeSource;
use crate::types::{Edge, Rect};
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
    bus.publish(AppEvent::Custom("ping".into()));

    assert_eq!(
        first.try_recv(),
        Some(AppEvent::QuitRequested),
        "第一个事件必须原样送达"
    );
    assert_eq!(
        first.try_recv(),
        Some(AppEvent::Custom("ping".into())),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::EVENT_QUEUE_CAPACITY;
    use crate::testing::{
        FakeAppBar, FakeConfigStore, FakeEventPublisher, FakePluginStorage, FakeScheduler,
        FakeSurface, FakeThemeSource,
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
            AppEvent::Custom("x".into()),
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
            bus.publish(AppEvent::Custom(format!("{i}")));
        }

        assert_eq!(bus.dropped_count(), 3, "超出上限的最旧事件必须被丢弃");

        // 队列只保留最后 CAPACITY 条：首条应是第 4 条（index 3）。
        let first = subscriber.try_recv();
        assert!(
            matches!(first, Some(AppEvent::Custom(ref value)) if value == "3"),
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
            bus.publish(AppEvent::Custom(format!("{i}")));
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
