# guest-hello（L1 真实 Rust guest 样例）

最小 DeskMat L1 插件 guest 工程，用于打通真实 Rust → 组件模型产物的工具链
（cargo-component + wit-bindgen），并验证宿主 wasmtime 52 可消费该组件。

## 契约

- `wit/` 三份文件与宿主 crate `crates/deskmat-plugin-wasm/wit/` 同一份 `deskmat:l1` 契约：
  `host`（宿主能力，guest 导入）、`plugin`（插件钩子，guest 导出）、`world deskmat`。
- 改动接口时请同步两侧 WIT，避免漂移。
- `src/bindings.rs` 由 `cargo component build` 自动生成（DO NOT EDIT），随 WIT 变更重新生成。

## 构建

```powershell
cargo component build --target wasm32-wasip2
```

产物：`target/wasm32-wasip2/debug/guest_hello.wasm`。

## 定位

- 本工程是独立 workspace（`Cargo.toml` 顶部 `[workspace]` 空表），**不属于**主仓库
  workspace members，不参与主仓 `cargo build` / 门禁编译。
- 当前实现为 `plugin` 接口全部钩子的空操作样例；`activate` 内主动回调 `notify` /
  `set-badge` / `storage-set` / `storage-get`，宿主测试已断言通知、徽标与存储往返到达；
  产物由 cargo xtask fixtures 统一构建并校验落位；CI 实跑随 Windows 自托管 agent 启用。
