//! DeskMat 入口。
//!
//! 只负责调用组装层，不做任何其他事情。

mod app;

fn main() {
    if let Err(err) = run() {
        eprintln!("DeskMat 启动失败: {err}");
        std::process::exit(1);
    }
}

fn run() -> deskmat_core::error::Result<()> {
    let mut app = app::App::build()?;
    app.run()
}
