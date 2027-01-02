//! DeskMat 入口。
//!
//! 只负责调用组装层，不做任何其他事情。
//!
//! 二进制固定按 **GUI 子系统**链接：双击 / 命令行启动都不会弹出控制台窗口，
//! 日志一律落文件（`%LOCALAPPDATA%\DeskMat\logs`）。调试靠日志与崩溃转储，不靠 stdout。
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod archive;
mod background_registry;
mod config_file;
mod config_pump;
mod config_schema;
mod config_store;
mod crash;
mod diag;
mod i18n;
mod log;
mod menu;
mod optional;
mod permission_prompt;
mod permission_store;
mod plugin_context;
mod plugin_dirs;
mod plugin_factory;
mod plugin_loader;
mod plugin_registry;
mod plugin_storage;
mod plugin_worker;
mod scheduler;

use deskmat_core::config::{ConfigStore, ValidatingConfigStore};
use deskmat_core::crash::CrashTracker;
use deskmat_core::permission::PermissionPrompter;
use deskmat_core::plugin::LoadFailure;
use deskmat_core::single_instance::{
    decide, AppIntent, HandshakeOutcome, InstanceLock, IntentForwarder, SingleInstanceGuard,
};
use deskmat_platform_win32::{Win32IntentForwarder, Win32SingleInstanceGuard};
use std::sync::Arc;
use std::time::Instant;

use crate::permission_prompt::NativePermissionPrompter;

fn main() {
    // 必须在创建任何顶层窗口前声明 Per-Monitor V2 DPI 感知，避免高缩放下
    // 位图虚拟化导致 AppBar 保留区与窗口矩形口径错位。
    deskmat_platform_win32::declare_per_monitor_v2();
    let messages = i18n::Messages::detect();
    if let Err(err) = run(&messages) {
        let error_text = err.to_string();
        eprintln!(
            "{}",
            messages.format("error.startup_failed", &[("error", &error_text)])
        );
        std::process::exit(1);
    }
}

fn run(messages: &i18n::Messages) -> deskmat_core::error::Result<()> {
    // B4.1：启动早期先抢占单实例锁，第二实例不做配置 / 插件扫描等后续工作。
    let intent = AppIntent::from_args(&std::env::args().collect::<Vec<_>>());
    let mut guard = Win32SingleInstanceGuard::new()?;
    let lock = guard.acquire()?;
    if let InstanceLock::AlreadyRunning = lock {
        // 第二实例：把启动意图转发给主实例后退出；主实例无响应时给出提示（B4.2 / B4.3）。
        let forwarder = Win32IntentForwarder::new();
        let result = forwarder.forward(&intent)?;
        match decide(lock, Some(result)) {
            HandshakeOutcome::Forwarded => std::process::exit(0),
            HandshakeOutcome::PrimaryUnresponsive => {
                let _ = deskmat_platform_win32::message_box(
                    messages.text("app.window_title").as_str(),
                    messages.text("dialog.instance_unresponsive.body").as_str(),
                    deskmat_platform_win32::DialogIcon::Warning,
                );
                std::process::exit(1);
            }
            HandshakeOutcome::BecomePrimary => unreachable!("第二实例不可能成为主实例"),
        }
    }

    let started = Instant::now();
    log::init_logging().map_err(|e| {
        deskmat_core::error::Error::InvalidState(
            messages.format("error.init_logging_failed", &[("error", &e.to_string())]),
        )
    })?;

    // D6：读取配置；损坏时备份原文件并回退默认值，不中断启动流程。
    let config_path = config_file::resolve_config_path()?;
    let outcome = config_file::load_with_recovery(&config_path)?;
    tracing::debug!(status = ?outcome.status, "配置加载完成");

    // D6.1：配置损坏时给用户一个原生提示（best-effort，提示失败不阻断启动）。
    if outcome.status == config_file::ConfigLoadStatus::Corrupted {
        let backup = outcome
            .backup
            .as_deref()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let prompt = messages.format("dialog.config_corrupted.body", &[("backup", &backup)]);
        if let Err(err) = deskmat_platform_win32::message_box(
            messages.text("dialog.config_corrupted.title").as_str(),
            &prompt,
            deskmat_platform_win32::DialogIcon::Warning,
        ) {
            tracing::warn!("损坏配置提示框显示失败: {err}");
        }
    }

    // D3：解析版本化配置，经迁移链迁移到当前版本；迁移失败回退空默认配置，原文件保留。
    let parsed = config_store::parse_versioned(&outcome.value);
    let migrated = match config_store::build_migration_chain().migrate(&parsed) {
        Ok(config) => config,
        Err(err) => {
            tracing::warn!("配置版本迁移失败，回退默认配置: {err}");
            config_store::empty_versioned()
        }
    };

    // D3：按配置 locale 重建文案；回退链 配置 > DESKMAT_LOCALE 环境变量 > 系统区域 > zh-CN。
    // 早期损坏提示仍使用入参的兜底文案，到此处才按配置选定最终语言。
    let configured_locale = migrated.entries.get("locale").cloned();
    let messages = i18n::Messages::for_locale(i18n::Locale::resolve(configured_locale.as_deref()));

    // D2/D1.2：基线 schema 校验包装层包裹文件存储，注入组装层（trait 对象持有）。
    let schema = config_schema::baseline_schema(&messages)?;
    let inner = config_store::FileConfigStore::open_entries(config_path, migrated.entries);
    let entry_count = inner.len();
    let config: Box<dyn ConfigStore> = Box::new(ValidatingConfigStore::new(schema.clone(), inner));
    tracing::debug!(entries = entry_count, "配置存储就绪");

    // C6：扫描用户插件目录，成功 / 失败条目归集到报告；单条失败不中断批次。
    // 注册表为每个成功清单建立命名空间私有存储；适配器实例化随下方 L1 装配管线接线。
    let plugin_root = plugin_dirs::resolve_plugins_root();
    let data_root = plugin_dirs::resolve_data_root();
    let plugin_report =
        plugin_loader::scan_plugins(&plugin_root, &plugin_loader::current_host_version());
    // C2.2：首次调用未授权能力时，由原生弹窗询问；授权状态经持久化句柄落盘，重启读回（B6.5）。
    let prompter: Arc<dyn PermissionPrompter> = Arc::new(NativePermissionPrompter);
    let permissions = Arc::new(permission_store::PermissionStore::open(
        permission_store::resolve_permissions_path(),
    ));
    let mut registry = plugin_registry::PluginRegistry::from_report_with_permissions(
        plugin_report,
        &data_root,
        Some(prompter),
        Some(permissions),
    );

    // 分层分流：L1 WASM 经工厂装配；L0 声明式纯数据、L2/L3 进程 IPC 层预留，本次不构造
    // 适配器，待各自 ABI（宿主渲染 / 命名管道 + JSON-RPC 2.0）接线。非代码层清单合法，
    // 不计入加载失败。
    for manifest in registry.loaded_manifests() {
        if manifest.kind.is_declarative() {
            tracing::debug!(plugin_id = %manifest.id, "L0 声明式清单待宿主渲染预留");
        } else if manifest.kind.is_reserved_ipc() {
            tracing::debug!(
                plugin_id = %manifest.id,
                layer = ?manifest.kind,
                "L2/L3 进程 IPC 层待 ABI 接线，本次跳过装配"
            );
        }
    }

    // L1 装配：复用 WASM 运行时，逐条目读 `plugin.wasm` 字节 → 工厂实例化 → 挂载；
    // 资产读取 / 实例化失败归集为加载失败记录，不中断其余插件。
    match plugin_factory::WasmAdapterFactory::new() {
        Ok(factory) => {
            let wasm_ids: Vec<String> = registry
                .loaded_manifests()
                .into_iter()
                .filter(|manifest| manifest.kind.is_code_adapter())
                .map(|manifest| manifest.id.clone())
                .collect();
            for id in wasm_ids {
                let dir = plugin_dirs::dir_for(&plugin_root, &id);
                match plugin_loader::read_wasm_module(&dir) {
                    Ok(bytes) => {
                        registry.attach_from_bytes_or_record(&id, &id, &factory, &bytes);
                    }
                    Err(err) => {
                        registry.record_failure(LoadFailure::new(&id, Some(id.clone()), vec![err]))
                    }
                }
            }
        }
        Err(err) => {
            tracing::warn!(error = %err, "WASM 运行时初始化失败，L1 插件暂不挂载");
        }
    }
    tracing::debug!(
        loaded = registry.loaded_ids().len(),
        failed = registry.failures().len(),
        "插件扫描与 L1 装配完成"
    );

    // E6：panic 时写一份 minidump；SEH 故障转储待运行时接线。
    crash::install_panic_dumper().map_err(|e| {
        deskmat_core::error::Error::InvalidState(messages.format(
            "error.install_crash_hook_failed",
            &[("error", &e.to_string())],
        ))
    })?;

    // B5.2：读取持久化的连续崩溃次数，达到阈值时给出安全模式提示。
    // 实际禁用可疑插件的动作属 B5.3，待插件 ABI 落地。
    let consecutive = crash::read_consecutive().unwrap_or(0);
    let mut tracker = CrashTracker::from_consecutive(consecutive);
    if tracker.should_enter_safe_mode() {
        let consecutive_text = consecutive.to_string();
        let prompt = messages.format(
            "dialog.safe_mode.body",
            &[("consecutive", &consecutive_text)],
        );
        if let Err(err) = deskmat_platform_win32::message_box(
            messages.text("dialog.safe_mode.title").as_str(),
            &prompt,
            deskmat_platform_win32::DialogIcon::Warning,
        ) {
            tracing::warn!("安全模式提示框显示失败: {err}");
        }
    }

    // 调试 / 预览：`--no-appbar` 只把主栏贴到屏幕右缘，不注册保留区，桌面不被重排。
    let bar_mode = app::AppBarMode::from_args(&std::env::args().collect::<Vec<_>>());
    let mut app = match bar_mode {
        app::AppBarMode::Preview => app::App::build_preview(
            started,
            schema,
            config,
            registry,
            Box::new(guard),
            messages.clone(),
        )?,
        app::AppBarMode::Reserve => app::App::build(
            started,
            schema,
            config,
            registry,
            Box::new(guard),
            messages.clone(),
        )?,
    };
    app.run()?;

    // 正常完成一个会话后清零连续崩溃计数（B5.2 恢复判定）。
    tracker.mark_normal_run();
    if let Err(err) = crash::write_consecutive(0) {
        tracing::warn!("清零崩溃计数失败: {err}");
    }
    Ok(())
}
