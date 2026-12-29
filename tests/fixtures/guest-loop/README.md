# guest-loop（L1 真实 Rust guest 死循环探针）

最小 DeskMat L1 插件 guest 工程，用于在**真实 Rust 组件产物**（cargo-component +
wit-bindgen，而非手写 WAT）上复测宿主超时边界：`activate` 进入无限循环，必须在组件适配器
边界内被燃料预算耗尽（必要时 epoch 中断）收敛为超时错误，而不是卡死宿主线程。

## 契约

- `wit/` 三份文件与宿主 crate `crates/deskmat-plugin-wasm/wit/` 同一份 `deskmat:l1` 契约：
  `host`（宿主能力，guest 导入）、`plugin`（插件钩子，guest 导出）、`world deskmat`。
- 改动接口时请同步两侧 WIT，避免漂移。
- `src/bindings.rs` 由 `cargo component build` 自动生成（DO NOT EDIT），随 WIT 变更重新生成。

## 构建

```powershell
cargo component build --target wasm32-wasip2
```

产物：`target/wasm32-wasip2/debug/guest_loop.wasm`。

## 定位

- 本工程是独立 workspace（`Cargo.toml` 顶部 `[workspace]` 空表），**不属于**主仓库
  workspace members，不参与主仓 `cargo build` / 门禁编译。
- 当前实现：`activate` 内 `loop {}` 无限循环；其余钩子空操作。宿主测试断言该 guest 经组件
  适配器运行时装配后，激活被归类为超时（`CoreError::Timeout`），故障收敛在宿主边界。
- 后续扩展：无界递归（栈溢出）、循环分配（爆内存）。
- 产物由 cargo xtask fixtures 统一构建并校验落位；CI 实跑随 Windows 自托管 agent 启用。
