//! 插件注册表骨架（ADR-0005、C6.1）。
//!
//! 承接扫描阶段的 [`LoadReport`]：为每个成功清单建立命名空间私有存储，保留失败记录；
//! 适配器（可驱动的 [`Plugin`] 实例）挂载位预留，待资产加载（WASM 字节 / L2/L3 资产）
//! 接线后填充。注册表本身不派生线程，生命周期调度由上层编排。

use std::path::Path;

use deskmat_core::plugin::{
    HookFailure, LoadFailure, LoadReport, Manifest, Plugin, PluginContext, PluginHook,
    StorageNamespace,
};

use crate::plugin_storage::FilePluginStorage;

/// 单个已登记插件：清单、私有存储与可选适配器。
struct RegistryEntry {
    manifest: Manifest,
    #[allow(dead_code)] // 注册表与 PluginContext 接入后启用
    storage: FilePluginStorage,
    /// 可驱动适配器；资产加载接线前为 `None`。
    adapter: Option<Box<dyn Plugin>>,
}

impl RegistryEntry {
    fn id(&self) -> &str {
        &self.manifest.id
    }
}

/// 插件注册表：持有已登记条目与加载失败记录。
pub struct PluginRegistry {
    entries: Vec<RegistryEntry>,
    failures: Vec<LoadFailure>,
}

impl PluginRegistry {
    /// 由扫描报告构建注册表：成功条目各建命名空间存储，失败条目原样保留。
    pub fn from_report(report: LoadReport, data_root: &Path) -> Self {
        let entries = report
            .loaded
            .into_iter()
            .map(|manifest| {
                let namespace = StorageNamespace::new(manifest.id.clone());
                let storage = FilePluginStorage::new(data_root, &namespace);
                RegistryEntry {
                    manifest,
                    storage,
                    adapter: None,
                }
            })
            .collect();
        Self {
            entries,
            failures: report.failed,
        }
    }

    /// 已登记插件 id 列表（按扫描顺序）。
    pub fn loaded_ids(&self) -> Vec<&str> {
        self.entries.iter().map(|entry| entry.id()).collect()
    }

    /// 已登记清单（按扫描顺序），供诊断快照等汇总使用。
    pub fn loaded_manifests(&self) -> Vec<&Manifest> {
        self.entries.iter().map(|entry| &entry.manifest).collect()
    }

    /// 加载失败记录（来源 / id / 原因）。
    pub fn failures(&self) -> &[LoadFailure] {
        &self.failures
    }

    /// 按 id 判断是否已登记插件。
    pub fn has_plugin(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| entry.id() == id)
    }

    /// 按 id 取私有存储。
    #[allow(dead_code)] // 运行时注册表与 PluginContext 接入后使用
    pub fn storage_for(&self, id: &str) -> Option<&FilePluginStorage> {
        self.entries
            .iter()
            .find(|entry| entry.id() == id)
            .map(|entry| &entry.storage)
    }

    /// 为指定插件挂载适配器；id 不存在或已有适配器时返回错误。
    #[allow(dead_code)] // 资产加载接线后启用
    pub fn attach_adapter(
        &mut self,
        id: &str,
        adapter: Box<dyn Plugin>,
    ) -> deskmat_core::Result<()> {
        let entry = self
            .entries
            .iter_mut()
            .find(|entry| entry.id() == id)
            .ok_or_else(|| {
                deskmat_core::error::Error::InvalidArgument(format!("未登记的插件 id: {id}"))
            })?;
        if entry.adapter.is_some() {
            return Err(deskmat_core::error::Error::InvalidState(format!(
                "插件 {id} 适配器已挂载"
            )));
        }
        entry.adapter = Some(adapter);
        Ok(())
    }

    /// 逐个激活已挂载适配器；任一钩子失败记入 [`HookFailure`]，不中断其余条目。
    ///
    /// 尚未挂载适配器的条目跳过。上下文装配（权限 / UI 委托）由上层提供。
    #[allow(dead_code)] // 资产加载与上下文接线后启用
    pub fn activate(&mut self, ctx: &mut dyn PluginContext) -> Vec<HookFailure> {
        let mut failures = Vec::new();
        for entry in &mut self.entries {
            let Some(adapter) = entry.adapter.as_mut() else {
                continue;
            };
            if let Err(err) = adapter.activate(ctx) {
                failures.push(HookFailure::new(
                    entry.id().to_string(),
                    PluginHook::Activate,
                    err.to_string(),
                ));
            }
        }
        failures
    }

    /// 按 id 激活单个已挂载适配器（对齐 `PluginActivated` 事件的单目标语义）。
    ///
    /// 返回 [`Some`] 仅当适配器存在且 `activate` 报错；未登记 id、未挂载适配器或激活成功
    /// 均返回 [`None`]。上下文装配（权限 / UI 委托）由上层提供。
    #[allow(dead_code)] // 运行时注册表与插件事件接线后启用
    pub fn activate_one(&mut self, id: &str, ctx: &mut dyn PluginContext) -> Option<HookFailure> {
        let entry = self.entries.iter_mut().find(|entry| entry.id() == id)?;
        let adapter = entry.adapter.as_mut()?;
        match adapter.activate(ctx) {
            Ok(()) => None,
            Err(err) => Some(HookFailure::new(
                entry.id().to_string(),
                PluginHook::Activate,
                err.to_string(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::error::Error;
    use deskmat_core::plugin::{LoadOutcome, Manifest, Plugin, PluginContext};
    use deskmat_core::testing::{FakePlugin, FakePluginContext};
    use std::any::Any;
    use std::fs;
    use std::time::SystemTime;

    /// 固定激活即报错的测试适配器，用于覆盖 `activate_one` 的失败路径。
    struct FailingPlugin {
        manifest: Manifest,
    }

    impl Plugin for FailingPlugin {
        fn manifest(&self) -> &Manifest {
            &self.manifest
        }

        fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
            Err(Error::InvalidArgument("模拟激活失败".into()))
        }

        fn deactivate(&mut self) -> deskmat_core::Result<()> {
            Ok(())
        }

        fn as_any(&mut self) -> &mut dyn Any {
            self
        }
    }

    fn test_dir(tag: &str) -> std::path::PathBuf {
        let stamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("deskmat-registry-{tag}-{stamp}"))
    }

    fn manifest(id: &str) -> Manifest {
        Manifest::new(id, "名称", "1.0.0", "icon.png")
    }

    #[test]
    fn builds_entries_and_keeps_failures() {
        let root = test_dir("build");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        report.push(LoadOutcome::Failed(LoadFailure::new(
            "notes",
            None,
            vec!["缺少 id".to_string()],
        )));

        let registry = PluginRegistry::from_report(report, &root);

        assert_eq!(registry.loaded_ids(), vec!["clock", "weather"]);
        assert!(registry.has_plugin("clock"));
        assert!(registry.has_plugin("weather"));
        assert!(!registry.has_plugin("notes"));
        assert_eq!(registry.failures().len(), 1);
        assert!(registry.storage_for("clock").is_some());
        assert!(registry.storage_for("missing").is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn storage_is_namespaced_per_plugin() {
        let root = test_dir("namespace");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let registry = PluginRegistry::from_report(report, &root);

        let clock = registry.storage_for("clock");
        let weather = registry.storage_for("weather");
        assert!(clock.is_some());
        assert!(weather.is_some());
        let clock_dir = clock.map(|store| store.dir().to_path_buf());
        let weather_dir = weather.map(|store| store.dir().to_path_buf());
        assert_ne!(clock_dir, weather_dir);
        assert!(clock_dir.as_ref().is_some_and(|dir| dir.ends_with("clock")));
        assert!(weather_dir
            .as_ref()
            .is_some_and(|dir| dir.ends_with("weather")));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn attach_adapter_rejects_unknown_or_duplicate() {
        let root = test_dir("attach");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        let mut registry = PluginRegistry::from_report(report, &root);

        let unknown =
            registry.attach_adapter("weather", Box::new(FakePlugin::new(manifest("weather"))));
        assert!(unknown.is_err(), "未登记 id 必须拒绝挂载");

        let first = registry.attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))));
        assert!(first.is_ok());
        let duplicate =
            registry.attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))));
        assert!(duplicate.is_err(), "重复挂载必须拒绝");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn activate_one_covers_success_unknown_unattached_and_failure() {
        let root = test_dir("activate-one");
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(manifest("clock")));
        report.push(LoadOutcome::Loaded(manifest("weather")));
        let mut registry = PluginRegistry::from_report(report, &root);

        let attach_clock =
            registry.attach_adapter("clock", Box::new(FakePlugin::new(manifest("clock"))));
        assert!(attach_clock.is_ok());
        let mut ctx = FakePluginContext::new();

        // 已挂载且激活成功：无失败记录。
        assert!(registry.activate_one("clock", &mut ctx).is_none());
        // 未登记 id：无失败记录。
        assert!(registry.activate_one("missing", &mut ctx).is_none());
        // 已登记但未挂载适配器：无失败记录。
        assert!(registry.activate_one("weather", &mut ctx).is_none());

        let attach_weather = registry.attach_adapter(
            "weather",
            Box::new(FailingPlugin {
                manifest: manifest("weather"),
            }),
        );
        assert!(attach_weather.is_ok());

        let failure = registry.activate_one("weather", &mut ctx);
        assert!(failure.is_some());
        if let Some(failure) = failure {
            assert_eq!(failure.plugin_id, "weather");
            assert!(failure.error.contains("模拟激活失败"));
        }

        let _ = fs::remove_dir_all(&root);
    }
}
