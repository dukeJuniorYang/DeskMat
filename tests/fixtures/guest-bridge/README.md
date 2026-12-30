# guest-bridge（类型桥接探针真实 Rust guest）

独立于生产 `deskmat:l1` 契约的类型往返探针 fixture：用于在真实 Rust guest（cargo-component
+ wit-bindgen）下验证组件模型 canonical ABI 各复合类型跨边界无损往返，替代手写 WAT 的正常
往返探针；WAT 仅保留非法输入 / 越界判别值 / 陷阱探针。

## 契约

- `wit/` 定义独立世界 `deskmat:bridge-spike`：
  - `bridge`（guest 导入）：宿主回传录制接口，含 `record-string` / `record-list` /
    `record-note` / `record-choice` / `record-option` / `record-level` /
    `record-perms` / `record-result`，以及 `note` record、`choice` variant、
    `level` enum、`perms` flags；
  - `probe`（guest 导出）：宿主触发接口，`probe-string` / `probe-list` /
    `probe-note` / `probe-choice` / `probe-option` / `probe-level` /
    `probe-perms` / `probe-result`，先经 `bridge` 回传同值再作为返回值交还宿主。
- 本 fixture 不属于插件生产 ABI，类型定义不进入 `crates/deskmat-plugin-wasm/wit`。
- `src/bindings.rs` 由 `cargo component build` 自动生成（DO NOT EDIT），随 WIT 变更重新生成。

## 构建

```powershell
cargo component build --target wasm32-wasip2
```

产物：`target/wasm32-wasip2/debug/guest_bridge.wasm`。

## 定位

- 本工程是独立 workspace（`Cargo.toml` 顶部 `[workspace]` 空表），**不属于**主仓库
  workspace members，不参与主仓 `cargo build` / 门禁编译。
- 宿主测试经测试态独立 `bindgen!` 指向本 fixture 的 `wit/`，装配后调用 `probe-*` 并对照
  宿主录制值与返回值；产物缺失时测试跳过。
- fixture 产物由 `cargo xtask fixtures` 统一构建并校验落位；CI 实跑随 Windows 自托管
  agent 启用。
