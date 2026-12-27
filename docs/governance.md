# 治理约定（废弃流程 / 变更日志 / 代码所有权与边界守卫）

本文件对应框架清单 J3、J4、J5；约定优先级低于 ADR 与架构硬性规则，冲突时以后者为准。

---

## 一、废弃流程（J3）

### J3.1 废弃必须有标记与替代方案

当某个公开 API（pub trait / 类型 / 函数 / 字段）计划移除时，在定义处打 `#[deprecated]`，
且必须写明引入版本与替代方案：

```rust
#[deprecated(since = "0.2.0", note = "替代方案：使用 deskmat_core::新模块::新接口")]
pub fn old_interface() -> Result<()> { /* ... */ }
```

约束：

- `note` 必须给出可落地的替代项（模块路径或新接口名），不得只写「请迁移」。
- 同步在 `CHANGELOG.md` 的 **废弃（Deprecated）** 分区登记。
- 未提供替代路径的废弃，先在 ADR 或 issue 记录替代设计，再打标记。
- 当前代码扫描（2026-12-27）：无已标记为 `#[deprecated]` 的公开 API。

### J3.2 移除周期

- 已废弃的公开项至少保留 **2 个次要版本**（SemVer 中的 minor，如 0.2 → 0.4）后才允许移除。
- 处于 0.x pre-1.0 阶段时，可放宽至至少 **1 个次要版本**，但每次都必须在 CHANGELOG 记录
  废弃时间与移除时间。
- 移除时在 `CHANGELOG.md` 的 **移除（Removed）** 分区记录，并附迁移说明；公开 API 基线
  `api.txt` 需经 `cargo xtask api --update` 同步刷新。

---

## 二、变更日志（J4）

### J4.1 按版本记录

- 每次发布在根目录 `CHANGELOG.md` 记录；格式遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)。
- 未发布的改动先写入 **未发布（Unreleased）** 分区；发版时把该分区内容归档到对应版本号与日期。
- 标准分区：**新增（Added）/ 变更（Changed）/ 废弃（Deprecated）/ 移除（Removed）/
  修复（Fixed）/ 安全（Security）**。
- 公开 API 变更必须与 `api.txt` 基线、依赖矩阵同步更新。

### J4.2 破坏性变更显著标注

- 破坏性变更在版本分区内单独列出 **破坏性变更（Breaking Changes）** 小节，不得混入普通变更。
- 每条破坏性变更必须包含：受影响范围（crate / 模块 / 接口）、旧行为与新行为差异、迁移步骤。
- pre-1.0 阶段即使不承诺兼容，也仍需在此小节说明，避免使用者在升级时意外中断。

---

## 三、代码所有权与边界守卫（J5）

### J5.1 目录归属

- 目录负责人通过 `.github/CODEOWNERS` 声明；修改对应路径需所列 owner 审批。
- 单一维护者阶段，owner 统一为仓库账号；多人协作时再按 crate / 层拆分为 reviewer 组。

### J5.2 架构边界守卫

- **自动拦截**：内部依赖方向由 xtask 边界门禁固化（`cargo xtask boundary`），允许边矩阵见
  `xtask/src/checks/boundary.rs`，违反 `shell → platform / wasm → core` 的反向或越层依赖直接失败。
- **评审把关**：修改 `deskmat-core` 的依赖、或新增跨层引用时，除自动门禁外，必须经 CODEOWNERS
  指定的 reviewer 批准；core 不得出现平台类型、序列化库或异步运行时（见 `docs/architecture.md` 硬性规则）。
- 调整允许的内部依赖边矩阵前，先在 `docs/architecture.md` 与对应 ADR 留痕，再改矩阵。
