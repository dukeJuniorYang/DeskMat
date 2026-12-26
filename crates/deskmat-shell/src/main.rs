//! DeskMat 入口。
//!
//! 只负责调用组装层，不做任何其他事情。

mod app;
mod archive;
mod config_file;
mod config_schema;
mod config_store;
mod crash;
mod diag;
mod log;

use deskmat_core::config::{ConfigStore, ValidatingConfigStore};
use std::time::Instant;

fn main() {
    if let Err(err) = run() {
        eprintln!("DeskMat 启动失败: {err}");
        std::process::exit(1);
    }
}

fn run() -> deskmat_core::error::Result<()> {
    let started = Instant::now();
    log::init_logging()
        .map_err(|e| deskmat_core::error::Error::InvalidState(format!("初始化日志失败: {e}")))?;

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
        let prompt = format!("配置文件已损坏，已备份到：{backup}\n将使用默认设置启动。");
        if let Err(err) = deskmat_platform_win32::message_box(
            "DeskMat 配置异常",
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

    // D2/D1.2：基线 schema 校验包装层包裹文件存储，注入组装层（trait 对象持有）。
    let schema = config_schema::baseline_schema()?;
    let inner = config_store::FileConfigStore::open_entries(config_path, migrated.entries);
    let entry_count = inner.len();
    let config: Box<dyn ConfigStore> = Box::new(ValidatingConfigStore::new(schema, inner));
    tracing::debug!(entries = entry_count, "配置存储就绪");

    // E6：panic 时写一份 minidump；SEH 故障转储待运行时接线。
    crash::install_panic_dumper()
        .map_err(|e| deskmat_core::error::Error::InvalidState(format!("安装崩溃钩子失败: {e}")))?;

    let mut app = app::App::build(started, config)?;
    app.run()
}
