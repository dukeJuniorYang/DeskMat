# guest-faulty（L1 真实 Rust guest 故障探针）

最小 DeskMat L1 插件 guest 工程，用于在**真实 Rust 组件产物**（cargo-component +
wit-bindgen，而非手写 WAT）上复测宿主隔离边界：故障 guest 的错误在宿主边界内收敛为
`wasmtime::Trap`，同一引擎 / 链接器下另一个健康 guest 的独立 Store 不受影响。

## 契约

- `wit/` 三份文件与宿主 crate `crates/deskmat-plugin-wasm/wit/` 同一份 `deskmat:l1` 契约：
  `host`（宿主能力，guest 导入）、`plugin`（插件钩子，guest 导出）、`world deskmat`。
- 改动接口时请同步两侧 WIT，避免漂移。
- `src/bindings.rs` 由 `cargo component build` 自动生成（DO NOT EDIT），随 WIT 变更重新生成。

## 构建

```powershell
cargo component build --target wasm32-wasip2
```

产物：`target/wasm32-wasip2/debug/guest_faulty.wasm`。

## 定位

- 本工程是独立 workspace（`Cargo.toml` 顶部 `[workspace]` 空表），**不属于**主仓库
  workspace members，不参与主仓 `cargo build` / 门禁编译。
- 当前实现：`activate` 内主动 `panic!`，经 Rust panic runtime 走 `abort`，在 wasmtime
  侧表现为带 wasm backtrace 的 `Trap`；其余钩子空操作。宿主测试
  `faulty_real_guest_panic_is_isolated_from_healthy` 断言故障收敛为 trap，健康
  guest-hello 实例的通知 / 存储往返不受影响；`concurrent_faulty_guest_does_not_pollute_healthy_instances`
  在 scoped 线程并发拉起本故障实例与 3 个健康实例（各开独立 Store），健康实例通知 / 徽标 / 私有存储互不串扰。
- 后续扩展：无界递归（栈溢出）、循环分配（爆内存，需组件侧装配内存限额）。
- 产物由 cargo xtask fixtures 统一构建并校验落位；CI 实跑随 Windows 自托管 agent 启用。
