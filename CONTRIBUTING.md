# 贡献指南

感谢你愿意参与 DeskMat。本文档说明提交 Issue、改动代码与提交 PR 的流程、约定和本地门禁口径。

## 开发环境

- 目标平台：Windows x86_64（MSVC 工具链 + Windows SDK）；`deskmat-core` 不依赖平台，可在 Linux 编译与单测。
- Rust stable 工具链；MSRV 见根 `Cargo.toml` 的 `rust-version`（当前 1.98）。
- 完整环境要求见 `README.md` 的「前置环境」一节。

## 开始之前

1. 在 Issue 中说明你要解决的问题（bug 复现步骤 / 期望行为 / 背景），先确认方向再动手，避免返工。
2. Fork 本仓库并切出特性分支：分支名建议 `feat/<切片编号>-<简述>` 或 `fix/<简述>`。

```powershell
git checkout -b feat/<切片编号>-<简述>
```

## 代码约定

- 四 crate 单向依赖，依赖方向只能向下：`shell → platform-win32 / plugin-wasm → core`；core 不得反向依赖平台或 UI 类型。
- `unsafe` 全部收口在 `deskmat-platform-win32`，shell 不开 crate 级豁免。
- core 不出现任何平台类型；跨层只通过 trait 交互。
- 工作区 lint：`unsafe_code = deny`、`missing_docs = deny`；clippy 对 `unwrap` / `expect` / `panic` 告警。
- 换行符 LF（`.gitattributes` 强制）；`*.ps1 / *.cmd / *.bat` 除外。
- 提交信息前缀：`feat:` / `fix:` / `chore:` / `docs:`。

## 本地门禁

提交前在仓库根目录跑通统一门禁入口：

```powershell
cargo xtask gate
```

等价分步命令（单步排查失败时使用）：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo doc --no-deps --workspace
```

- 公开 API 基线在 `api.txt`；有意调整公开 API 后用 `cargo xtask api --update` 刷新基线。
- 许可证 / 漏洞门禁：`cargo deny check bans licenses sources`。

## 测试要求

- 新增逻辑必须补对应单测；临时文件、临时插件在测试结尾清理。
- core 层补纯函数与决策语义断言，不要把线程 / 句柄等平台对象拉进 core。
- 既有行为、响应文案与公开 API 不回归；破坏性变更需在 `CHANGELOG.md` 独立小节标注迁移说明。

## 提交 Pull Request

1. 推送特性分支到远端，开启 PR，标题沿用提交信息前缀。
2. PR 正文写清：改动动机、改动面、验收方式、关联 Issue（`Closes #12`）。
3. 等待 CI 门禁通过（GitHub Actions `windows-latest` 全量 gate）；评审意见修改后推送更新即可。
4. 合并前确认：本地门禁全绿、新增测试覆盖、文档与基线已同步。

## 许可证

本仓库为**源码可见、保留所有权利**的专有许可（见根目录 `LICENSE`），不属于开源软件：公开仓库仅用于代码检视，未授予使用、修改、再分发或商业利用的许可。

- 提交贡献即表示你确认：你是该贡献的原始作者，或你有权将其提交；贡献的版权与相关权利归版权方所有，版权方可将其纳入专有许可或后续任何商业 / 开源许可版本。
- 你授予版权方免费、不可撤销、可再许可、全球范围的许可，在本仓库现有及后续许可条款下使用、复制、修改、分发和商业利用你的贡献。
- 未经版权方书面许可，不得使用本项目的产品名、Logo 与商标；任何商业使用、托管服务或嵌入分发须另行签订商业授权。

