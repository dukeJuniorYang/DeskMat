//! DeskMat 入口。
//!
//! 只负责调用组装层，不做任何其他事情。

mod app;
mod archive;
mod diag;
mod log;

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
    let mut app = app::App::build(started)?;
    app.run()
}
