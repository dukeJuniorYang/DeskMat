# guest-bigmem（L1 真实 Rust guest 爆内存探针）

最小 DeskMat L1 插件 guest 工程，用于在**真实 Rust 组件产物**（cargo-component +
wit-bindgen，而非手写 WAT）上复测宿主内存增长边界：`activate` 按块持续分配，线性内存
`memory.grow` 被宿主限额器拒绝后必须在边界内收敛为插件故障，宿主进程不崩溃。

## 契约

- `wit/` 三份文件与宿主 crate `crates/deskmat-plugin-wasm/wit/` 同一份 `deskmat:l1` 契约：
  `host`（宿主能力，guest 导入）、`plugin`（插件钩子，guest 导出）、`world deskmat`。
- 改动接口时请同步两侧 WIT，避免漂移。
- `src/bindings.rs` 由 `cargo component build` 自动生成（DO NOT EDIT），随 WIT 变更重新生成。

## 构建

```powershell
cargo component build --target wasm32-wasip2
```

产物：`target/wasm32-wasip2/debug/guest_bigmem.wasm`。

## 定位

- 本工程是独立 workspace（`Cargo.toml` 顶部 `[workspace]` 空表），**不属于**主仓库
  workspace members，不参与主仓 `cargo build` / 门禁编译。
- 当前实现：`activate` 循环 `extend_from_slice` 64 KiB 块分配；其余钩子空操作。宿主测试压小
  内存限额，断言 grow 失败收敛为插件故障，健康实例不受影响。
- 满足 `deskmat:l1` world 的手写组件 WAT 路径成本高、语法脆弱，故障探针统一走 Rust fixture。
- 产物由 cargo xtask fixtures 统一构建并校验落位；CI 实跑随 Windows 自托管 agent 启用。
