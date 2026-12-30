# DeskMat

面向桌面效率场景的 Rust 应用骨架。当前 P0~P4 主体（地基决策、生命周期、可观测性、配置系统、
L1 WASM 插件运行时）已落地，最小设置面板与主题令牌部分收口；剩余 R1 运行时接线、R2 体验完善、
R3 流水线工程化、R4 端到端残留，详见 `docs/checklists/roadmap-2026-12-29.md`。

## 仓库镜像

- GitHub（主远端）：https://github.com/dukeJuniorYang/DeskMat
- Gitee（镜像，与主远端保持同步）：https://gitee.com/futbyte/DeskMat

## 仓库布局

四 crate 单向依赖，依赖方向只能向下：

```
shell (deskmat-shell)            组装层：唯一知道所有具体实现
  ├─ platform-win32              平台适配器：实现 core 的 trait，unsafe Win32 收口
  ├─ plugin-wasm                 WASM / 组件模型引擎
  └─ core (deskmat-core)         领域层：trait 与纯数据/纯决策，零平台依赖，可单元测试

platform-win32 与 plugin-wasm 均向下依赖 core；shell 同时依赖 platform-win32 与 plugin-wasm。
```

| 路径 | 职责 |
|---|---|
| `crates/deskmat-core` | 领域端口、值对象、纯决策模型；不依赖 Windows / UI / 序列化库 |
| `crates/deskmat-platform-win32` | Win32 适配器；所有 `unsafe` 集中在本 crate |
| `crates/deskmat-plugin-wasm` | WASM / 组件模型运行时引擎；隔离配额、钩子转发、组件桥接 |
| `crates/deskmat-shell` | 组装根；绑定订阅、消息循环与跨层接线 |
| `xtask/` | 统一构建 / 门禁入口（`cargo xtask`），不进入发布二进制 |
| `docs/` | 架构、线程模型、ADR、框架清单 |

## 前置环境

### 操作系统与目标

- 目标平台：**Windows x86_64**，链接方式 **MSVC**（非 GNU）。
- core crate 不依赖平台，可在 Linux 上编译与单测。

### 本机开发工具链

| 组件 | 版本 / 要求 | 说明 |
|---|---|---|
| Rust stable | rustc 1.101.0 / cargo 1.101.0 | 本机已验证版本 |
| MSRV | 1.98 | 根 `Cargo.toml` `rust-version`，各 crate 经 `rust-version.workspace = true` 继承；跟随 wasmtime 52 运行时依赖下限 |
| Rust nightly | 已安装 | 仅用于公开 API 基线比对（`cargo-public-api`） |
| MSVC Build Tools | 17.14 | 需包含 “Desktop development with C++” |
| Windows SDK | 10.0.26100.0 | 与目标 Windows 版本匹配 |
| Git | 2.56.1.windows.2 | 版本控制 |
| `cargo-deny` | 0.22.3 | 许可证 / 漏洞门禁 |
| `cargo-public-api` | 0.53.0 | 公开 API 基线比对 |

可选工具（当前构建链路未使用）：`just`、`cargo-nextest`。

> 已钉定 MSRV 为 **1.98**（见根 `Cargo.toml` 的 `rust-version`；随 L1 WASM 运行时引入 wasmtime 52 而抬升）。

### 国内镜像配置

本机直连 GitHub 与官方源较慢，必须使用镜像：

- crates 源：`rsproxy.cn` sparse 源，配置在 `%USERPROFILE%\.cargo\config.toml`。
- rustup 源：`RUSTUP_DIST_SERVER` / `RUSTUP_UPDATE_ROOT` 指向 rsproxy。
- git 依赖拉取：`net.git-fetch-with-cli = true`。

`cargo deny check advisories` 需要访问 RustSec 公告库；若网络不可达，该步骤会失败，
需与代码本身产生的许可证 / 漏洞告警区分。

## 构建与测试

```powershell
# 在仓库根目录执行
cargo build --workspace
cargo test --workspace
```

## 本地 demo

最小可运行桌面演示：构建并启动 `deskmat.exe`，附带一个真实 Rust WASM 组件演示插件。

一键启动（脚本自动把 `tests/fixtures/guest-hello` 产物部署到用户插件目录）：

```powershell
pwsh scripts/run-demo.ps1
```

或手动分步：

```powershell
cargo build --release -p deskmat-shell
# 演示插件目录：%LOCALAPPDATA%\DeskMat\plugins\hello（manifest.json + plugin.wasm）
./target/release/deskmat.exe
```

演示插件 `hello` 在 `activate` 时主动回调宿主：发送通知、设置徽标、私有存储读写往返；
启动后事件与主题钩子自动派发到插件适配器。右键边栏可打开设置面板。

- 日志：`%LOCALAPPDATA%\DeskMat\logs\deskmat-<日期>.log`（JSONL；`DESKMAT_LOG=debug` 提高级别）。
- 私有存储：`%LOCALAPPDATA%\DeskMat\data\<plugin-id>\`。

## 门禁

统一入口：在仓库根目录执行 `cargo xtask gate`，依次编排全量门禁（检查逻辑全部在 xtask Rust 内，无游离脚本）：

```powershell
cargo xtask gate
```

Linux / CI 的 core 范围门禁：

```powershell
cargo xtask gate-core
```

单条子命令（排查单步失败时使用）：

```powershell
cargo xtask api         # 公开 API 基线比对；--update 刷新 api.txt
cargo xtask deps        # 依赖白名单与数量门禁
cargo xtask boundary   # 分层内部依赖方向门禁
cargo xtask features    # 特性组合编译门禁
cargo xtask coverage    # （预留）core 覆盖率 ≥80% 门禁，采集待 R3
cargo xtask perf        # （预留）冷启动 P90 ≤500ms / 空闲 ≤80MiB 基线
cargo xtask size        # （预留）release 产物体积 +10% 告警线
```

等价的底层 cargo 命令：

```powershell
cargo fmt --check
cargo clippy --all-targets --workspace -- -D warnings
cargo test --workspace
cargo doc --no-deps --workspace
cargo deny check
```

- API 基线在仓库根目录 `api.txt`（1084 个符号，仅覆盖 `deskmat-core`）。
- 有意调整公开 API 后，用 `cargo xtask api --update` 刷新基线。

> 说明：API 基线比对依赖 nightly 工具链与 `cargo-public-api`。xtask 派生子进程时会剥离 `cargo run` 注入的清单 / 包元数据与活动工具链 PATH，避免嵌套 cargo / rustdoc 落到稳定工具链；若单步仍异常，可直接在终端重跑对应 `cargo xtask` 子命令复核。

### CI 分工

- **Gitee Go 公共 runner（Linux）**：只能编译并门禁 **core 范围**（格式、core clippy、
  core 单测、core 文档、deny、依赖白名单、分层边界、API 基线，统一经 `cargo xtask gate-core`）。
  流水线定义见 `.gitee/workflows/ci.yml`。
- **全量工作区构建 + Win32 集成测试**：依赖 MSVC + Windows SDK，Linux runner 跑不了。
  已在本机注册 Gitee Go 自托管 agent（主机组 `deskmat-windows`，runner 1.2.5），
  `windows-full-build` 阶段已启用，阶段内统一跑 `cargo xtask gate`，等价分步命令见该文件注释块。
  - 接入记录：控制台「主机管理」新建主机组并关联本仓库；Windows 主机经「命令逐台添加」，
    在本机执行一次性注册命令（令牌约 9 分 20 秒过期）完成入库；agent 为后台进程，开机自启待补。
- GitHub Actions 版本见 `.github/workflows/ci.yml`，步骤与本地全量 `cargo xtask gate` 一一对应
  （fixtures / fmt / clippy / test / doc / deny / deps / boundary / api / features），运行在
  `windows-latest`；已接入远端 `github.com/dukeJuniorYang/DeskMat` 并实跑通过全量门禁，作为
  Gitee 流水线受阻时的 Windows 全量门禁兜底。

## 项目约定

- 换行符 **LF**（`.gitattributes` 强制）；`*.ps1 / *.cmd / *.bat` 除外。
- `unsafe` 全部收口在 `deskmat-platform-win32`；shell 不开 crate 级豁免。
- core 不出现任何平台类型；跨层只通过 trait 交互。
- 提交信息前缀：`feat:` / `fix:` / `chore:` / `docs:`。
- 工作区 lint：`unsafe_code = deny`、`missing_docs = deny`；clippy 对
  `unwrap` / `expect` / `panic` 告警。

## 文档索引

- 架构分层与硬性规则：`docs/architecture.md`
- 治理约定（废弃 / 变更日志 / 所有权与边界）：`docs/governance.md`
- 更新日志：`CHANGELOG.md`
- 线程模型：`docs/threading.md`
- 插件 ABI 决策：ADR-0001（混合分层 L0~L3，已采纳）
- 插件目录结构与安装包格式：ADR-0005（代码/数据分根、目录式安装）
- 框架清单与验收：`docs/checklists/framework-checklist.md`
- 本地环境记录：`docs/dev-environment.md`

## 许可

本仓库为**源码可见、保留所有权利**的专有许可，非开源软件：公开代码仅供检视，未授予使用、修改、再分发或商业利用的权利，详见根目录 [`LICENSE`](LICENSE)。

版权方为 dukeJuniorYang；商业使用、托管服务或嵌入分发须取得版权方书面授权，授权联系方式：futbyte@qq.com。

第三方组件的许可证归属清单见 [`NOTICE.md`](NOTICE.md)。
