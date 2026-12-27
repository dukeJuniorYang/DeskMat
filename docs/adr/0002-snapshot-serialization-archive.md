# ADR-0002：诊断快照的序列化与归档方案

| 项目 | 内容 |
|---|---|
| **状态** | 已采纳（2026-12-26 决策） |
| **日期** | 2026-12-26 |
| **相关检查项** | E5.1、E5.2、A6.1、H5.1 |
| **影响范围** | `deskmat-shell/src/diag.rs`、shell 依赖清单；core 不变 |

---

## 1. 背景

E5.1 要求触发后导出一个 zip，内含版本、系统信息、已加载插件、配置、最近日志。
当前现状：

- core 的 `DiagnosticSnapshot` / `SystemInfo` / `LoadedPlugin` / `ConfigEntry` /
  `LogExcerpt` 模型与脱敏决策已就绪，但**不含序列化实现**。
- shell 已能组装脱敏后的快照（见 `diag.rs::build_sanitized_snapshot`）。
- 尚未落盘：JSON/文本序列化、打包为 zip。

## 2. 不可协商的约束

| 编号 | 约束 | 来源 |
|---|---|---|
| S-1 | `deskmat-core` 依赖只能是 `thiserror`，不得引入 serde 等序列化库 | A6.1 |
| S-2 | 新增第三方 crate 许可证必须落在白名单：MIT / Apache-2.0 / Unicode-3.0 | H5.2 |
| S-3 | 优先控制第三方依赖数量；能不引入新 crate 就不引入 | H5.1 |
| S-4 | 快照脱敏必须在序列化之前完成，序列化层不接触未脱敏数据 | E5.2 |

## 3. 当前依赖基线（已核实 Cargo.lock / cargo tree）

- 已在依赖树：`serde 1.0.230`、`serde_json 1.0.157`、`serde_core`、`serde_derive`、
  `tracing-serde`（由 tracing-subscriber 的 `json` feature 间接引入）。
- 不在依赖树：`zip`、`flate2`、`miniz_oxide`、任何 CRC32 crate。
- `serde` / `serde_json` 许可证均为 **MIT OR Apache-2.0**，落在白名单内。

## 4. 候选方案

### 方案 A：core 上加 serde derive

在 core 各模型上 `#[derive(Serialize, Deserialize)]`，core 依赖加 `serde`。

- 优点：序列化最直接，shell 端映射量最小。
- **否决**：违反 S-1（A6.1），core 被迫引入序列化依赖。

### 方案 B：shell 侧 DTO + serde_json（推荐用于序列化）

core 类型保持纯净；在 shell 定义一套与快照对齐的普通结构（DTO），把脱敏后的快照
逐字段映射到 DTO，再用 `serde_json` 序列化为 JSON。

- 优点：
  - core 零新增依赖，满足 S-1。
  - `serde_json` 已在依赖树，作为 shell 直接依赖不新增底层 crate，满足 S-3。
  - 序列化只处理脱敏后数据，满足 S-4。
- 代价：需要维护一份字段映射；DTO 与 core 模型同构。

### 方案 C：标准库手工拼 JSON（不加 serde_json）

shell 用字符串拼接自行产出 JSON。

- 优点：连 serde_json 都不作为直接依赖。
- **否决**：JSON 转义、字符串换行、数值/布尔处理容易出错，手工维护成本与风险高，
  且 serde_json 已在树内，省掉它收益很小。

### 归档方案选择

| 选项 | 做法 | 新 crate | 取舍 |
|---|---|---|---|
| 归档-1 | 标准库实现 STORE（不压缩）ZIP：本地文件头 + 中央目录 + EOCD，CRC32 自行实现 | 无 | 零新依赖；代码需自测；快照为 STORE 存储 |
| 归档-2 | 引入 `zip` crate，走 deflate 压缩 | `zip` + `flate2` + `miniz_oxide` | 生态成熟；新增多个传递依赖，与 H5.1 冲突 |

诊断快照体积很小（日志已按尾部截断、插件/配置有限），STORE 存储完全可接受。

## 5. 采纳决策

- **序列化**：采用**方案 B**。shell 侧 DTO + `serde_json`；core 不加 serde、不加 derive。
- **归档**：采用**归档-1**。标准库实现 STORE-only ZIP 写入，CRC32 自行实现，
  不引入 `zip` / `flate2`。

### 落地边界

- 新增代码全部在 `deskmat-shell`；core 公开 API 不变（`api.txt` 基线保持）。
- 序列化输入必须是 `build_sanitized_snapshot()` 的脱敏副本。
- 日志在 zip 内仍按文件逐项写入，JSON 清单作为单独条目（如 `snapshot.json`）。

## 后果

**正面**

- `deskmat-core` 零新增依赖，满足 A6.1 白名单；序列化只处理脱敏后的副本，不接触未脱敏数据。
- 不引入 `zip` / `flate2` / 任何 CRC32 crate，依赖数量与许可证面保持最小。

**代价 / 负面**

- 需要在 shell 维护一份与 core 模型同构的 DTO 字段映射。
- 手写 ZIP 中央目录 / 偏移量与 CRC32 必须靠往返单测兜底；日后快照体积变大，STORE 存储可能需要再评估切换到 `zip` crate。

## 6. 风险与缓解

| 风险 | 缓解 |
|---|---|
| 手写 ZIP 中央目录 / 偏移量写错 | 补单测：写入后重新读回，校验条目清单、CRC32 与解压内容一致 |
| CRC32 实现有误 | 复用标准 CRC32 查表实现，单测用已知向量校验 |
| 日后快照变大、STORE 体积偏大 | 规模上来后再评估切换到 `zip` crate；当前不提前引入 |

## 7. 后续实现清单（待落地）

- [x] shell 增加快照到 serde_json::Value / JSON 的映射
- [x] shell 增加标准库 STORE-only ZIP 写入（CRC32 + 本地头 + 中央目录 + EOCD）
- [x] 导出函数：组装脱敏快照 → 序列化 JSON → 写入 zip 到诊断目录
- [x] ZIP 往返读回单测（条目、CRC32、内容一致性）
- [ ] 接入触发动作（菜单/快捷键）前，导出函数保持 `#[allow(dead_code)]`
- [ ] 插件 / 配置汇总待对应子系统落地后回填快照
