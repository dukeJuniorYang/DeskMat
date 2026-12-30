# DeskMat 本地开发环境

> 记录日期：2026-12-25
> 机器：WIN-J6BJKEFO0I6 · Windows 11 (10.0.26300) · 管理员权限

---

## 一、已安装组件

| 组件 | 版本 | 安装位置 |
|---|---|---|
| MSVC Build Tools | 17.14.38010.16 | `C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools` |
| MSVC 编译器 | 14.44.35207 | `...\VC\Tools\MSVC\14.44.35207` |
| Windows SDK | 10.0.26100.0 | `C:\Program Files (x86)\Windows Kits\10` |
| Rust stable | rustc 1.101.0 / cargo 1.101.0 | `%USERPROFILE%\.rustup` |
| Rust nightly | nightly-x86_64-pc-windows-msvc | 仅用于公开 API 基线比对（`cargo-public-api`） |
| rustup | 1.29.4 | `%USERPROFILE%\.cargo\bin` |
| Git | 2.56.1.windows.2 | `C:\Program Files\Git` |
| WebView2 Runtime | 159.0.4402.78 | 系统预装；当前 UI 层尚未消费，属未来依赖 |

### 辅助工具（cargo install）

| 工具 | 版本 | 用途 |
|---|---|---|
| `cargo-deny` | 0.22.3 | 许可证 / 安全漏洞门禁 |
| `cargo-public-api` | 0.53.0 | 公开 API 基线比对（配合 nightly） |
| `cargo-component` | 0.21.1 | L1 guest fixture 组件构建（配合 `wasm32-wasip2` target） |
| `just` | 1.60.0 | 可选，任务入口；当前仓库无 justfile，链路未使用 |
| `cargo-nextest` | 0.9.154 | 可选，测试运行器；当前链路使用 `cargo test` |

> 未安装：`cargo-insta`（快照测试）、`sccache`（编译缓存）。
> L1 fixture 构建所需 `wasm32-wasip2` target 已经 `rustup target add wasm32-wasip2` 安装。
> 需要时执行 `cargo install cargo-insta` / `cargo install sccache`。
> Gitee Go 自托管 agent 已在本机注册在线（runner 1.2.5，目录 `C:\Users\Administrator\gitee-go-runner`，
> 主机组 `deskmat-windows`），`.gitee/workflows/ci.yml` 的 `windows-full-build` 阶段已启用；agent 当前
> 为后台进程，开机自启 / 服务化注册待补。
> 注：本机从源码编译较慢，`cargo-nextest` 约 15 分钟、`just` 约 6 分钟、`cargo-deny` 约 5 分钟。

---

## 二、国内镜像配置（重要）

本机直连 GitHub 与 `static.rust-lang.org` 极慢（几分钟仅数 KB），**必须使用镜像**。

### 2.1 rustup 工具链镜像

已写入用户级环境变量（永久生效，新开终端自动生效）：

```
RUSTUP_DIST_SERVER = https://rsproxy.cn
RUSTUP_UPDATE_ROOT = https://rsproxy.cn/rustup
```

### 2.2 cargo 包镜像

已写入 `%USERPROFILE%\.cargo\config.toml`：

```toml
[source.crates-io]
replace-with = 'rsproxy-sparse'

[source.rsproxy-sparse]
registry = "sparse+https://rsproxy.cn/index/"

[net]
git-fetch-with-cli = true
```

> 换回官方源：删除 `%USERPROFILE%\.cargo\config.toml`，并清空两个环境变量。

### 2.3 漏洞公告库的网络依赖

`cargo deny check advisories` 需要拉取 RustSec 公告数据库（GitHub）。本网络环境下
若 GitHub 不可达，该步骤会拉取失败；这属于环境网络问题，不是代码告警。
`bans` / `licenses` / `sources` 检查不依赖远程公告库，可离线通过。

---

## 三、环境变量

用户级 `Path` 已追加（永久生效）：

```
%USERPROFILE%\.cargo\bin
C:\Program Files\Git\cmd
```

> **当前已打开的终端不会自动刷新 PATH**，需重开终端，或临时执行：
> ```powershell
> $env:PATH = "$env:USERPROFILE\.cargo\bin;C:\Program Files\Git\cmd;$env:PATH"
> ```

---

## 四、验证方式

```powershell
# 1. 版本检查
rustc --version      # rustc 1.101.0
cargo --version     # cargo 1.101.0
git --version       # git version 2.56.1.windows.2

# 2. 编译一个 Win32 程序（验证 MSVC 链接器 + Windows SDK + cargo 镜像）
cd C:\Temp\deskmat-smoke
cargo run --release
```

预期输出：

```
Win32 链接成功，前台窗口句柄: HWND(0x...)
Rust + MSVC + Windows SDK 全链路 OK
```

---

## 五、常见问题

### Q1：`rustc` 不是内部或外部命令

PATH 未刷新。重开终端，或按第三节临时设置。

### Q2：`cargo build` 卡在 `Updating crates.io index`

镜像配置未生效。检查 `%USERPROFILE%\.cargo\config.toml` 是否存在。

### Q3：`error: linker 'link.exe' not found`

MSVC Build Tools 未安装或未含 "Desktop development with C++"。用
`"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe" -all -products *`
确认安装实例存在。

### Q4：rustup 代理报 `os error 183`（文件已存在）

本机曾出现过。原因是 `%USERPROFILE%\.cargo\bin` 下残留了 0 字节代理文件。

修复方式（用复制代替硬链接，rustup 代理靠 argv[0] 分发，复制同样有效）：

```powershell
$bin = "$env:USERPROFILE\.cargo\bin"
Get-ChildItem $bin -Filter *.exe | Where-Object { $_.Name -ne 'rustup.exe' } |
  Remove-Item -Force
'rustc','cargo','rustfmt','clippy','rust-analyzer','rust-docs','rust-lld','rust-gdb' |
  ForEach-Object { Copy-Item "$bin\rustup.exe" "$bin\$_.exe" }
```

### Q5：Git 提示 LF/CRLF 转换

已在仓库中通过 `.gitattributes` 强制 LF，并设置 `core.autocrlf=false`。

---

## 六、项目约定

- 换行符：**LF**（`.gitattributes` 强制）
- 编辑器建议：VS Code + `rust-analyzer` + `Even Better TOML` + `Error Lens`
- 提交信息：`feat:` / `fix:` / `chore:` / `docs:` 前缀
- 仓库已钉定 MSRV：根 `Cargo.toml` `rust-version = "1.98"`，各 crate 经 `rust-version.workspace = true` 继承；随 L1 WASM 运行时引入 wasmtime 52 而抬升。
