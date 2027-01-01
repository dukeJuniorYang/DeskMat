//! 把 `assets/deskmat.rc`（应用图标 + 版本信息）编译进 `deskmat.exe`。
//!
//! 不引第三方构建依赖：直接找 Windows SDK 自带的 `rc.exe` 编译成 `.res`，再把该文件
//! 作为链接参数交给 MSVC 链接器。找不到 `rc.exe` 时只发 `cargo:warning` 并跳过——
//! 图标属于界面细节，不该让整个构建失败；`scripts/run-icon-check.ps1` 会把「exe 真带图标」
//! 作为验收项，缺了会明确报 FAIL 而不是悄悄降级。

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=../../assets/deskmat.rc");
    println!("cargo:rerun-if-changed=../../assets/deskmat.ico");

    // 只有 Windows 目标才需要资源；其它平台（CI 的 ubuntu 静态门禁）直接跳过。
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let assets = Path::new("../../assets");
    let rc_file = assets.join("deskmat.rc");
    if !rc_file.exists() {
        println!("cargo:warning=缺少 assets/deskmat.rc，跳过图标与版本信息");
        return;
    }
    let Some(rc_exe) = find_rc() else {
        println!("cargo:warning=找不到 Windows SDK 的 rc.exe，deskmat.exe 将不带自定义图标");
        return;
    };

    let out_dir = match env::var("OUT_DIR") {
        Ok(dir) => PathBuf::from(dir),
        Err(_) => {
            println!("cargo:warning=缺少 OUT_DIR，跳过资源编译");
            return;
        }
    };
    let res_file = out_dir.join("deskmat.res");

    // rc.exe 按**当前工作目录**解析 .rc 里的相对路径（`deskmat.ico`），所以切到 assets 再跑。
    let status = Command::new(&rc_exe)
        .current_dir(assets)
        .args(["/nologo", "/fo"])
        .arg(&res_file)
        .arg("deskmat.rc")
        .status();

    match status {
        Ok(status) if status.success() => {
            // 作为链接器输入；MSVC 的 link.exe 直接接受 `.res`。
            println!("cargo:rustc-link-arg-bins={}", res_file.display());
        }
        Ok(status) => println!(
            "cargo:warning=rc.exe 退出码 {:?}，deskmat.exe 将不带自定义图标",
            status.code()
        ),
        Err(err) => println!("cargo:warning=调用 rc.exe 失败：{err}，跳过图标资源"),
    }
}

/// 在 Windows SDK 的 `bin\<版本>\x64\rc.exe` 里找最新一份资源编译器。
fn find_rc() -> Option<PathBuf> {
    let sdk_bin = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let versions = std::fs::read_dir(&sdk_bin).ok()?;
    let mut candidates: Vec<PathBuf> = versions
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("x64").join("rc.exe"))
        .filter(|rc| rc.is_file())
        .collect();
    // 版本目录名是 10.0.xxxxx.0，按字典序倒排即可取最新。
    candidates.sort();
    candidates.pop()
}
