//! 组件模型（WIT / WASI Preview 2）可行性桥接（ADR-0001 §6 决策 #2）。
//!
//! 本模块是 R1 接入组件模型的最小切口：在核心模块骨架（[`crate`] 根模块）之外，用
//! wasmtime 组件模型 [`Linker`] 注册宿主函数，guest 经组件类型系统在边界上 lifted /
//! lowered 传值。已打通 **字符串**、**字符串列表**、**记录（record）**、**variant**、
//! **option**、**enum**、**flags** 与 **result** 的入参 lowering 与出参 lift 往返，
//! 见 ADR-0001 §11、ADR-0004 §6、ADR-0006。
//!
//! > spike 阶段与核心模块运行时隔离：独立引擎 / 组件 Linker / Store，不复用核心模块的
//! > 缓冲区指针编解码（那一套是 core ABI；组件模型的字符串编解码由 canonical ABI 完成）。
//!
//! 本轮覆盖的方向：
//! - guest→host：guest 把静态字符串 / 字符串列表 / 记录 / variant / option / enum / flags /
//!   result 经 `canon lower` 交给宿主函数，宿主侧以对应类型收到并记录；
//! - host 侧出参：guest 导出函数经 `canon lift` 把上述类型回传给宿主。
//!
//! 待后续迭代：host→guest 入参 lowering，以及与真实插件上下文
//! （权限 / 通知 / 私有存储）的装配对齐。
//!
//! 正常往返探针已逐步迁到真实 Rust guest fixture `tests/fixtures/guest-bridge`（独立世界
//! `deskmat:bridge-spike`，不进生产契约）；本模块内手写 WAT 仅保留非法输入 / 越界判别值
//! / 陷阱探针。

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use wasmtime::component::{flags, Component, ComponentType, HasData, Lift, Linker, Lower};
    use wasmtime::{Engine, Store, StoreContextMut, Trap};
    use wasmtime_wasi::{
        p2::add_to_linker_sync, ResourceTable, WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView,
    };

    // 类型桥接探针世界绑定（独立于生产 `deskmat:l1` 契约）。
    // 指向 `tests/fixtures/guest-bridge/wit`，仅服务真实 Rust guest 类型往返探针；
    // 生成物只在测试态可见，不进入生产公开 API。
    wasmtime::component::bindgen!({
        path: "../../tests/fixtures/guest-bridge/wit",
        world: "bridge-spike",
    });

    /// 组件模型记录类型：两个字符串字段，对应 WIT
    /// `record note { title: string, body: string }`。
    ///
    /// 派生 `ComponentType` / `Lift` / `Lower` 由 wasmtime 组件模型宏生成 canonical
    /// ABI 编解码；字段顺序与名称必须与 guest 侧 WAT 记录一致。
    #[derive(ComponentType, Lift, Lower, Clone, PartialEq, Debug)]
    #[component(record)]
    struct Note {
        title: String,
        body: String,
    }

    /// 组件模型 variant 类型：一个无载荷 case + 一个字符串载荷 case，对应 WIT
    /// `variant choice { none, text(string) }`。
    ///
    /// 派生 `ComponentType` / `Lift` / `Lower`；case 顺序与名称必须与 guest 侧 WAT 一致。
    /// variant 在 canonical ABI 下按 `tag` + 载荷平铺：字符串载荷 case 降为 `(tag, ptr, len)`。
    #[derive(ComponentType, Lift, Lower, Clone, PartialEq, Debug)]
    #[component(variant)]
    enum Choice {
        #[component(name = "none")]
        None,
        #[component(name = "text")]
        Text(String),
    }

    // 组件模型 enum（C 风格无载荷）：对应 WIT `enum level { yes, no, auto }`。
    // enum 在 canonical ABI 下降为单个序号 `i32`；case 顺序与名称必须与 guest 侧 WAT 一致。
    // spike 夹具只往返 `no`，`yes` / `auto` 为对齐 WIT 契约保留，故放宽死代码告警。
    #[allow(dead_code)]
    #[derive(ComponentType, Lift, Lower, Clone, Copy, PartialEq, Debug)]
    #[component(enum)]
    #[repr(u8)]
    enum Level {
        #[component(name = "yes")]
        Yes,
        #[component(name = "no")]
        No,
        #[component(name = "auto")]
        Auto,
    }

    // 组件模型 flags（位集）：对应 WIT `flags perms { read, write, execute }`。
    // flags 在 canonical ABI 下降为单个位集 `i32`；位顺序与名称必须与 guest 侧 WAT 一致。
    flags! {
        Permissions {
            #[component(name = "read")]
            const READ;
            #[component(name = "write")]
            const WRITE;
            #[component(name = "execute")]
            const EXECUTE;
        }
    }

    /// 组件桥接宿主状态：记录 guest 经组件模型传入的字符串 / 字符串列表 / 记录，供断言。
    ///
    /// 归属模型与核心模块一致：每个组件实例独立一份状态，宿主函数只经此状态落数据，
    /// 不直接持有上层借用（ADR-0006）。
    #[derive(Default)]
    struct ComponentState {
        /// 组件模型字符串入参记录（按调用顺序追加）。
        received: Vec<String>,
        /// 组件模型字符串列表入参记录（按调用顺序追加）。
        received_lists: Vec<Vec<String>>,
        /// 组件模型记录入参记录（按调用顺序追加）。
        received_notes: Vec<Note>,
        /// 组件模型 variant 入参记录（按调用顺序追加）。
        received_choices: Vec<Choice>,
        /// 组件模型 option 入参记录（按调用顺序追加）。
        received_options: Vec<Option<String>>,
        /// 组件模型 enum 入参记录（按调用顺序追加）。
        received_levels: Vec<Level>,
        /// 组件模型 flags 入参记录（按调用顺序追加）。
        received_perms: Vec<Permissions>,
        /// 组件模型 result 入参记录（按调用顺序追加）。
        received_results: Vec<Result<String, String>>,
    }

    /// 组件模型探测运行时：引擎 + 组件 Linker。
    ///
    /// spike 阶段只承载探测用宿主函数；真实插件上下文接入后，再与核心模块的
    /// [`crate::HostState`] 对齐为统一上下文装配模型。
    struct ProbeRuntime {
        engine: Engine,
        linker: Linker<ComponentState>,
    }

    impl ProbeRuntime {
        /// 创建引擎并在组件 Linker 上注册探测宿主函数。
        fn new() -> wasmtime::Result<Self> {
            let engine = Engine::new(&wasmtime::Config::default())?;
            let mut linker: Linker<ComponentState> = Linker::new(&engine);

            // 字符串入参宿主函数：返回值为 unit，只记录 guest 传入的字符串。
            // 入参在宿主侧 lift 为 `String`；`(string) -> ()` 的 canonical core 签名为
            // `(param i32 i32)`（串指针 / 长度），不涉及结果区。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-string",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (input,): (String,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received.push(input);
                    Ok(())
                },
            )?;

            // 字符串列表入参宿主函数：`(list<string>) -> ()`，core 签名同样为 `(ptr, len)`
            // 对，列表元素在 guest 内存中按字符串对连续排布；宿主侧 lift 为 `Vec<String>`。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-list",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (items,): (Vec<String>,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received_lists.push(items);
                    Ok(())
                },
            )?;

            // 记录入参宿主函数：`(note: record) -> ()`。记录在 canonical ABI 中按字段
            // 平铺为核心参数，两个字符串字段各占 `(ptr, len)` 对，故 core 签名为
            // `(param i32 i32 i32 i32)`；宿主侧 lift 为 [`Note`] 记录结构。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-note",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (note,): (Note,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received_notes.push(note);
                    Ok(())
                },
            )?;

            // variant 入参宿主函数：`(choice: variant) -> ()`。variant 按 `tag` 平铺，
            // 字符串载荷 case 再带 `(ptr, len)` 对，故 core 签名为
            // `(param i32 i32 i32)`；宿主侧 lift 为 [`Choice`] 枚举。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-choice",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (choice,): (Choice,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received_choices.push(choice);
                    Ok(())
                },
            )?;

            // option 入参宿主函数：`(opt: option<string>) -> ()`。option 与 variant 同构，
            // core 签名为 `(param i32 i32 i32)`：tag i32，some 时再带字符串 `(ptr, len)`；
            // 宿主侧 lift 为 `Option<String>`。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-option",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (opt,): (Option<String>,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received_options.push(opt);
                    Ok(())
                },
            )?;

            // enum 入参宿主函数：`(level: enum) -> ()`。enum 降为单个序号 `i32`，
            // core 签名 `(param i32)`；宿主侧 lift 为 [`Level`]。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-level",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (level,): (Level,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received_levels.push(level);
                    Ok(())
                },
            )?;

            // flags 入参宿主函数：`(perms: flags) -> ()`。flags 降为单个位集 `i32`，
            // core 签名 `(param i32)`；宿主侧 lift 为 [`Permissions`]。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-perms",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (perms,): (Permissions,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received_perms.push(perms);
                    Ok(())
                },
            )?;

            // result 入参宿主函数：`(res: result<string,string>) -> ()`。result 与两-case
            // variant 同构，tag 0 = Ok、1 = Err；字符串载荷 case 带 `(ptr, len)` 对，故
            // core 签名为 `(param i32 i32 i32)`；宿主侧 lift 为 `Result<String, String>`。
            linker.instance("deskmat:host/bridge")?.func_wrap(
                "record-result",
                |mut ctx: StoreContextMut<'_, ComponentState>,
                 (res,): (Result<String, String>,)|
                 -> Result<(), wasmtime::Error> {
                    ctx.data_mut().received_results.push(res);
                    Ok(())
                },
            )?;

            Ok(Self { engine, linker })
        }

        /// 加载一段组件字节，实例化后调用 `probe-string` 导出，返回导出串与记录的入参。
        fn probe_string(&self, guest: &[u8]) -> wasmtime::Result<(String, Vec<String>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-string")
                .ok_or_else(|| wasmtime::Error::msg("probe-string 导出缺失"))?;
            let typed = func.typed::<(), (String,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received.clone();
            Ok((result, received))
        }

        /// 加载一段组件字节，实例化后调用 `probe-list` 导出，返回导出列表与记录的列表入参。
        fn probe_list(&self, guest: &[u8]) -> wasmtime::Result<(Vec<String>, Vec<Vec<String>>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-list")
                .ok_or_else(|| wasmtime::Error::msg("probe-list 导出缺失"))?;
            let typed = func.typed::<(), (Vec<String>,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received_lists.clone();
            Ok((result, received))
        }

        /// 加载一段组件字节，实例化后调用 `probe-note` 导出，返回导出记录与宿主记录到的记录入参。
        fn probe_note(&self, guest: &[u8]) -> wasmtime::Result<(Note, Vec<Note>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-note")
                .ok_or_else(|| wasmtime::Error::msg("probe-note 导出缺失"))?;
            let typed = func.typed::<(), (Note,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received_notes.clone();
            Ok((result, received))
        }

        /// 加载一段组件字节，实例化后调用 `probe-choice` 导出，返回导出 variant 与记录的入参。
        fn probe_choice(&self, guest: &[u8]) -> wasmtime::Result<(Choice, Vec<Choice>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-choice")
                .ok_or_else(|| wasmtime::Error::msg("probe-choice 导出缺失"))?;
            let typed = func.typed::<(), (Choice,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received_choices.clone();
            Ok((result, received))
        }

        /// 加载一段组件字节，实例化后调用 `probe-option` 导出，返回导出 option 与记录的入参。
        fn probe_option(
            &self,
            guest: &[u8],
        ) -> wasmtime::Result<(Option<String>, Vec<Option<String>>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-option")
                .ok_or_else(|| wasmtime::Error::msg("probe-option 导出缺失"))?;
            let typed = func.typed::<(), (Option<String>,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received_options.clone();
            Ok((result, received))
        }

        /// 加载一段组件字节，实例化后调用 `probe-level` 导出，返回导出 enum 与记录的入参。
        fn probe_level(&self, guest: &[u8]) -> wasmtime::Result<(Level, Vec<Level>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-level")
                .ok_or_else(|| wasmtime::Error::msg("probe-level 导出缺失"))?;
            let typed = func.typed::<(), (Level,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received_levels.clone();
            Ok((result, received))
        }

        /// 加载一段组件字节，实例化后调用 `probe-perms` 导出，返回导出 flags 与记录的入参。
        fn probe_perms(&self, guest: &[u8]) -> wasmtime::Result<(Permissions, Vec<Permissions>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-perms")
                .ok_or_else(|| wasmtime::Error::msg("probe-perms 导出缺失"))?;
            let typed = func.typed::<(), (Permissions,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received_perms.clone();
            Ok((result, received))
        }

        /// 加载一段组件字节，实例化后调用 `probe-result` 导出，返回导出 result 与记录的入参。
        #[allow(clippy::type_complexity)]
        fn probe_result(
            &self,
            guest: &[u8],
        ) -> wasmtime::Result<(Result<String, String>, Vec<Result<String, String>>)> {
            let component = Component::new(&self.engine, guest)?;
            let mut store = Store::new(&self.engine, ComponentState::default());
            let instance = self.linker.instantiate(&mut store, &component)?;
            let func = instance
                .get_func(&mut store, "probe-result")
                .ok_or_else(|| wasmtime::Error::msg("probe-result 导出缺失"))?;
            let typed = func.typed::<(), (Result<String, String>,)>(&store)?;
            let (result,) = typed.call(&mut store, ())?;
            let received = store.data().received_results.clone();
            Ok((result, received))
        }
    }

    /// 最小组件：guest 把静态字符串经 lowered 宿主函数交给 `record-string` 记录，
    /// 再把同一条静态串经 lift 作为 `probe-string` 导出结果。
    ///
    /// 组件结构：
    /// - 导入 `deskmat:host/bridge.record-string: (string) -> ()`；
    /// - `mem-provider` 核心模块持有静态消息、memory 与 bump 分配器，先实例化并 alias 出
    ///   memory / realloc，供导入函数的 `canon lower` 与导出函数的 `canon lift` 共用；
    /// - 导入的组件函数经 `canon lower` 接到 main 核心模块的导入；main 导出经 `canon lift`
    ///   接到组件导出。
    const PROBE_STRING_WAT: &str = r#"
        (component
            (import "deskmat:host/bridge" (instance $bridge
                (export "record-string" (func $record-comp (param "input" string)))))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好DeskMat")
                ;; 结果区 @128：字符串对 (ptr=0, len=13)，LE 两个 u32。
                (data (i32.const 128) "\00\00\00\00\0d\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-string" (func $record (param i32 i32)))
                (func $probe (result i32)
                    (i32.const 0)
                    (i32.const 13)
                    (call $record)
                    (i32.const 128))
                (export "probe" (func $probe)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-string" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-string" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe" (core func $probe-core))
            (func $probe-string (result string)
                (canon lift (core func $probe-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-string" (func $probe-string)))
    "#;

    /// 字符串长度越界夹具：`ptr=0` 但 `len=100000` 超出单页线性内存范围。
    ///
    /// 验证组件 canonical 解码路径下，长度越界不导致宿主 panic/UB，而是以内存访问
    /// 陷阱收敛；生产 [`crate::classify_call`] 将非燃料/中断 Trap 归 `Plugin`。
    const PROBE_STRING_OOB_WAT: &str = r#"
        (component
            (import "deskmat:host/bridge" (instance $bridge
                (export "record-string" (func $record-comp (param "input" string)))))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好DeskMat")
                (data (i32.const 128) "\00\00\00\00\0d\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-string" (func $record (param i32 i32)))
                (func $probe (result i32)
                    (i32.const 0)
                    (i32.const 100000)
                    (call $record)
                    (i32.const 128))
                (export "probe" (func $probe)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-string" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-string" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe" (core func $probe-core))
            (func $probe-string (result string)
                (canon lift (core func $probe-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-string" (func $probe-string)))
    "#;

    #[test]
    fn component_string_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_STRING_WAT)?;

        let (result, received) = runtime.probe_string(&guest)?;

        assert_eq!(received, vec!["你好DeskMat".to_string()]);
        assert_eq!(result, "你好DeskMat");
        Ok(())
    }

    #[test]
    fn oob_string_length_is_rejected_at_boundary() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_STRING_OOB_WAT)?;

        let outcome = runtime.probe_string(&guest);
        assert!(outcome.is_err(), "越界字符串长度必须在边界收敛为错误");
        let debug = format!("{:?}", outcome.err());
        assert!(
            debug.contains("bounds"),
            "长度越界应触发内存访问陷阱，实际错误: {debug}"
        );
        // 非燃料/中断的内存访问陷阱经 [`crate::classify_call`] 归 `Plugin`。
        Ok(())
    }

    /// 列表内存布局（provider memory）：
    /// - `@0`  `"apple"`（5 字节）；`@16` `"kiwi"`（4 字节）；
    /// - `@32` 元素数组：两个字符串对 `(ptr, len)`，LE 连续排布；
    /// - `@64` 列表头 `(elem-ptr=32, len=2)`；`@80` 结果区复制同一份列表头。
    const PROBE_LIST_WAT: &str = r#"
        (component
            (import "deskmat:host/bridge" (instance $bridge
                (export "record-list" (func $record-comp (param "items" (list string))))))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "apple")
                (data (i32.const 16) "kiwi")
                (data (i32.const 32) "\00\00\00\00\05\00\00\00\10\00\00\00\04\00\00\00")
                (data (i32.const 64) "\20\00\00\00\02\00\00\00")
                (data (i32.const 80) "\20\00\00\00\02\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-list" (func $record (param i32 i32)))
                (func $probe-list (result i32)
                    (i32.const 32)
                    (i32.const 2)
                    (call $record)
                    (i32.const 80))
                (export "probe-list" (func $probe-list)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-list" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-list" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-list" (core func $probe-list-core))
            (func $probe-list (result (list string))
                (canon lift (core func $probe-list-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-list" (func $probe-list)))
    "#;

    #[test]
    fn component_list_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_LIST_WAT)?;

        let (result, received) = runtime.probe_list(&guest)?;

        assert_eq!(
            received,
            vec![vec!["apple".to_string(), "kiwi".to_string()]]
        );
        assert_eq!(result, vec!["apple".to_string(), "kiwi".to_string()]);
        Ok(())
    }

    /// 列表元素数越界夹具：元素数组 `ptr=0` 但计数 `len=100000` 超出单页线性内存范围。
    ///
    /// list 与 string 同以 `(ptr, len)` 对承载，元素序列访问复用同一内存边界校验；此处
    /// 单独补一条探针，固化元素计数越界同样在 canonical 层以内存访问陷阱收敛，不以越界
    /// 元素进入宿主。生产 [`crate::classify_call`] 将非燃料/中断 Trap 归 `Plugin`。
    const PROBE_LIST_OOB_WAT: &str = r#"
        (component
            (import "deskmat:host/bridge" (instance $bridge
                (export "record-list" (func $record-comp (param "items" (list string))))))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-list" (func $record (param i32 i32)))
                (func $probe-list (result i32)
                    (i32.const 0)
                    (i32.const 100000)
                    (call $record)
                    (i32.const 128))
                (export "probe-list" (func $probe-list)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-list" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-list" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-list" (core func $probe-list-core))
            (func $probe-list (result (list string))
                (canon lift (core func $probe-list-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-list" (func $probe-list)))
    "#;

    #[test]
    fn oob_list_length_is_rejected_at_boundary() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_LIST_OOB_WAT)?;

        let outcome = runtime.probe_list(&guest);
        assert!(outcome.is_err(), "越界列表元素计数必须在边界收敛为错误");
        let debug = format!("{:?}", outcome.err());
        assert!(
            debug.contains("bounds"),
            "列表元素计数越界应触发内存访问陷阱，实际错误: {debug}"
        );
        Ok(())
    }

    /// 记录内存布局（provider memory）：
    /// - `@0`  `"你好"`（6 字节）；`@16` `"DeskMat"`（7 字节）；
    /// - `@32` title 字符串对 `(ptr=0, len=6)`；`@40` body 字符串对 `(ptr=16, len=7)`；
    /// - `@48` 记录结果区：两个字符串对连续排布（title 对 + body 对）。
    ///
    /// 导入实例类型块内先声明 record 命名类型并导出，宿主函数在该实例类型内按本地类型
    /// 索引引用（组件模型校验要求：被导入函数引用的类型必须是已注册的命名类型，不能在
    /// 导入函数签名里内联匿名 record）。组件导出 func 经 `alias export` 把该记录类型带出
    /// 导入实例，作为 lift 结果类型。
    const PROBE_NOTE_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $note (record (field "title" string) (field "body" string)))
                (export "note" (type (eq 0)))
                (type $record-func (func (param "note" 1)))
                (export "record-note" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "note" (type $note-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好")
                (data (i32.const 16) "DeskMat")
                (data (i32.const 32) "\00\00\00\00\06\00\00\00")
                (data (i32.const 40) "\10\00\00\00\07\00\00\00")
                (data (i32.const 48) "\00\00\00\00\06\00\00\00\10\00\00\00\07\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-note" (func $record (param i32 i32 i32 i32)))
                (func $probe-note (result i32)
                    (i32.const 0)
                    (i32.const 6)
                    (i32.const 16)
                    (i32.const 7)
                    (call $record)
                    (i32.const 48))
                (export "probe-note" (func $probe-note)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-note" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-note" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-note" (core func $probe-note-core))
            (func $probe-note (result $note-out)
                (canon lift (core func $probe-note-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-note" (func $probe-note)))
    "#;

    #[test]
    fn component_record_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_NOTE_WAT)?;

        let (result, received) = runtime.probe_note(&guest)?;

        let expected = Note {
            title: "你好".to_string(),
            body: "DeskMat".to_string(),
        };
        assert_eq!(received, vec![expected.clone()]);
        assert_eq!(result, expected);
        Ok(())
    }

    /// variant 内存布局（provider memory）：
    /// - `@0` `"你好"`（6 字节，`text` 载荷字符串）；
    /// - `@40` variant 结果区：`tag` u32 = 1（`text`），其后字符串对 `(ptr=0, len=6)` 连续排布。
    ///
    /// 导入实例类型块内声明 variant 命名类型并导出；宿主函数按本地类型索引引用。组件导出
    /// func 经 `alias export` 把 variant 类型带出导入实例，作为 lift 结果类型。
    const PROBE_CHOICE_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $choice (variant (case "none") (case "text" string)))
                (export "choice" (type (eq 0)))
                (type $choice-func (func (param "choice" 1)))
                (export "record-choice" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "choice" (type $choice-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好")
                (data (i32.const 40) "\01\00\00\00\00\00\00\00\06\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-choice" (func $record (param i32 i32 i32)))
                (func $probe-choice (result i32)
                    (i32.const 1)
                    (i32.const 0)
                    (i32.const 6)
                    (call $record)
                    (i32.const 40))
                (export "probe-choice" (func $probe-choice)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-choice" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-choice" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-choice" (core func $probe-choice-core))
            (func $probe-choice (result $choice-out)
                (canon lift (core func $probe-choice-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-choice" (func $probe-choice)))
    "#;

    /// 非法 variant tag 夹具：序号 `2` 超出 `none`/`text`（0/1）合法范围。
    ///
    /// 与 [`PROBE_CHOICE_WAT`] 布局一致，仅入参判别值改为非法序号；验证 variant
    /// 带载荷布局下越界 tag 同样在 canonical 层收敛，不进入宿主。
    const PROBE_CHOICE_INVALID_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $choice (variant (case "none") (case "text" string)))
                (export "choice" (type (eq 0)))
                (type $choice-func (func (param "choice" 1)))
                (export "record-choice" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "choice" (type $choice-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好")
                (data (i32.const 40) "\01\00\00\00\00\00\00\00\06\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-choice" (func $record (param i32 i32 i32)))
                (func $probe-choice (result i32)
                    (i32.const 2)
                    (i32.const 0)
                    (i32.const 6)
                    (call $record)
                    (i32.const 40))
                (export "probe-choice" (func $probe-choice)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-choice" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-choice" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-choice" (core func $probe-choice-core))
            (func $probe-choice (result $choice-out)
                (canon lift (core func $probe-choice-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-choice" (func $probe-choice)))
    "#;

    #[test]
    fn component_variant_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_CHOICE_WAT)?;

        let (result, received) = runtime.probe_choice(&guest)?;

        let expected = Choice::Text("你好".to_string());
        assert_eq!(received, vec![expected.clone()]);
        assert_eq!(result, expected);
        Ok(())
    }

    #[test]
    fn invalid_variant_tag_is_rejected_at_boundary() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_CHOICE_INVALID_WAT)?;

        let outcome = runtime.probe_choice(&guest);
        assert!(outcome.is_err(), "越界 variant tag 必须在边界收敛为错误");
        let debug = format!("{:?}", outcome.err());
        assert!(
            debug.contains("discriminant"),
            "非法 variant tag 应报越界判别值，实际错误: {debug}"
        );
        // 非燃料/中断的 canonical 解码错误经 [`crate::classify_call`] 同样归 `Plugin`。
        Ok(())
    }

    /// option 内存布局（provider memory）：
    /// - `@0` `"你好"`（6 字节，some 载荷字符串）；
    /// - `@40` option 结果区：`tag` u32 = 1（some），其后字符串对 `(ptr=0, len=6)` 连续排布。
    const PROBE_OPTION_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $opt (option string))
                (export "opt" (type (eq 0)))
                (type $opt-func (func (param "opt" 1)))
                (export "record-option" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "opt" (type $opt-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好")
                (data (i32.const 40) "\01\00\00\00\00\00\00\00\06\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-option" (func $record (param i32 i32 i32)))
                (func $probe-option (result i32)
                    (i32.const 1)
                    (i32.const 0)
                    (i32.const 6)
                    (call $record)
                    (i32.const 40))
                (export "probe-option" (func $probe-option)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-option" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-option" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-option" (core func $probe-option-core))
            (func $probe-option (result $opt-out)
                (canon lift (core func $probe-option-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-option" (func $probe-option)))
    "#;

    /// 非法 option tag 夹具：序号 `2` 超出 `none`/`some`（0/1）合法范围。
    ///
    /// 与 [`PROBE_OPTION_WAT`] 布局一致，仅判别值改为非法序号；验证 option 越界 tag 在
    /// canonical 层收敛，不以未定义 presence 进入宿主。
    const PROBE_OPTION_INVALID_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $opt (option string))
                (export "opt" (type (eq 0)))
                (type $opt-func (func (param "opt" 1)))
                (export "record-option" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "opt" (type $opt-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好")
                (data (i32.const 40) "\02\00\00\00\00\00\00\00\06\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-option" (func $record (param i32 i32 i32)))
                (func $probe-option (result i32)
                    (i32.const 2)
                    (i32.const 0)
                    (i32.const 6)
                    (call $record)
                    (i32.const 40))
                (export "probe-option" (func $probe-option)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-option" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-option" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-option" (core func $probe-option-core))
            (func $probe-option (result $opt-out)
                (canon lift (core func $probe-option-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-option" (func $probe-option)))
    "#;

    #[test]
    fn component_option_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_OPTION_WAT)?;

        let (result, received) = runtime.probe_option(&guest)?;

        let expected = Some("你好".to_string());
        assert_eq!(received, vec![expected.clone()]);
        assert_eq!(result, expected);
        Ok(())
    }

    #[test]
    fn invalid_option_tag_is_rejected_at_boundary() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_OPTION_INVALID_WAT)?;

        let outcome = runtime.probe_option(&guest);
        assert!(outcome.is_err(), "越界 option tag 必须在边界收敛为错误");
        let debug = match outcome.err() {
            Some(err) => format!("{err:?}"),
            None => String::new(),
        };
        assert!(
            debug.contains("discriminant"),
            "非法 option tag 应报越界判别值，实际错误: {debug}"
        );
        Ok(())
    }

    /// enum 夹具：序号 `1` 对应 `no`。enum 在 core ABI 下为单个序号 `i32`，标量结果直接经
    /// `i32` 回传，不经过结果区。
    const PROBE_LEVEL_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $level (enum "yes" "no" "auto"))
                (export "level" (type (eq 0)))
                (type $level-func (func (param "level" 1)))
                (export "record-level" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "level" (type $level-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-level" (func $record (param i32)))
                (func $probe-level (result i32)
                    (i32.const 1)
                    (call $record)
                    (i32.const 1))
                (export "probe-level" (func $probe-level)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-level" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-level" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-level" (core func $probe-level-core))
            (func $probe-level (result $level-out)
                (canon lift (core func $probe-level-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-level" (func $probe-level)))
    "#;

    /// 非法 enum tag 夹具：序号 `3` 超出 `yes`/`no`/`auto`（0/1/2）合法范围。
    ///
    /// 用于验证 canonical 层对越界判别值的收敛：非法 tag 在 lowering/lift 阶段必须 trap，
    /// 不允许以未定义枚举值进入宿主；生产 [`crate::classify_call`] 将非燃料/中断 Trap 归
    /// [`CoreError::Plugin`]。结构与 [`PROBE_LEVEL_WAT`] 一致，仅常量改为非法序号。
    const PROBE_LEVEL_INVALID_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $level (enum "yes" "no" "auto"))
                (export "level" (type (eq 0)))
                (type $level-func (func (param "level" 1)))
                (export "record-level" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "level" (type $level-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-level" (func $record (param i32)))
                (func $probe-level (result i32)
                    (i32.const 3)
                    (call $record)
                    (i32.const 3))
                (export "probe-level" (func $probe-level)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-level" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-level" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-level" (core func $probe-level-core))
            (func $probe-level (result $level-out)
                (canon lift (core func $probe-level-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-level" (func $probe-level)))
    "#;

    #[test]
    fn component_enum_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_LEVEL_WAT)?;

        let (result, received) = runtime.probe_level(&guest)?;

        let expected = Level::No;
        assert_eq!(received, vec![expected]);
        assert_eq!(result, expected);
        Ok(())
    }

    #[test]
    fn invalid_enum_tag_is_rejected_at_boundary() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_LEVEL_INVALID_WAT)?;

        let outcome = runtime.probe_level(&guest);
        assert!(outcome.is_err(), "越界 enum tag 必须在边界收敛为错误");
        // `to_string()` 只给外层摘要，越界判别值文案在 source 链里，用 Debug 格式覆盖整条链。
        let debug = match outcome.err() {
            Some(err) => format!("{err:?}"),
            None => String::new(),
        };
        assert!(
            debug.contains("discriminant"),
            "非法 enum tag 应报越界判别值（unexpected discriminant），实际错误: {debug}"
        );
        // 非燃料/中断的 canonical 解码错误经 [`crate::classify_call`] 同样归 `Plugin`。
        Ok(())
    }

    /// flags 夹具：位集 `0b011` = `read | write`。flags 在 core ABI 下为单个位集 `i32`，
    /// 标量结果直接经 `i32` 回传，不经过结果区。
    const PROBE_PERMS_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $perms (flags "read" "write" "execute"))
                (export "perms" (type (eq 0)))
                (type $perms-func (func (param "perms" 1)))
                (export "record-perms" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "perms" (type $perms-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-perms" (func $record (param i32)))
                (func $probe-perms (result i32)
                    (i32.const 3)
                    (call $record)
                    (i32.const 3))
                (export "probe-perms" (func $probe-perms)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-perms" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-perms" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-perms" (core func $probe-perms-core))
            (func $probe-perms (result $perms-out)
                (canon lift (core func $probe-perms-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-perms" (func $probe-perms)))
    "#;

    #[test]
    fn component_flags_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_PERMS_WAT)?;

        let (result, received) = runtime.probe_perms(&guest)?;

        let expected = Permissions::READ | Permissions::WRITE;
        assert_eq!(received, vec![expected]);
        assert_eq!(result, expected);
        Ok(())
    }

    /// flags 越界位夹具：位集 `0b1000` = 第 3 位（bit3），超出 `read`/`write`/`execute`
    /// （bit0/1/2）定义范围。与 enum/variant/option 不同，flags canonical ABI 规范对未定义
    /// 位做掩码忽略而非判别值校验；wasmtime 按此把未定义位丢弃，不以非法位集进入宿主。
    const PROBE_PERMS_INVALID_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $perms (flags "read" "write" "execute"))
                (export "perms" (type (eq 0)))
                (type $perms-func (func (param "perms" 1)))
                (export "record-perms" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "perms" (type $perms-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-perms" (func $record (param i32)))
                (func $probe-perms (result i32)
                    (i32.const 8)
                    (call $record)
                    (i32.const 8))
                (export "probe-perms" (func $probe-perms)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-perms" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-perms" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-perms" (core func $probe-perms-core))
            (func $probe-perms (result $perms-out)
                (canon lift (core func $probe-perms-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-perms" (func $probe-perms)))
    "#;

    #[test]
    fn flags_undefined_bit_is_masked_not_passed_through() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_PERMS_INVALID_WAT)?;

        let (result, received) = runtime.probe_perms(&guest)?;
        // 未定义位被掩码为空集，不污染任何已定义权限位。
        let empty = Permissions::empty();
        assert_eq!(received, vec![empty]);
        assert_eq!(result, empty);
        Ok(())
    }

    /// result（Ok 态）夹具：tag `0` = Ok，载荷字符串 `"你好"`。result 与两-case variant
    /// 同构，core ABI 为 `tag i32 + (ptr, len)`；结果区在内存中按 `tag` 后跟字符串对排布。
    const PROBE_RESULT_OK_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $res (result string (error string)))
                (export "res" (type (eq 0)))
                (type $res-func (func (param "res" 1)))
                (export "record-result" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "res" (type $res-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好")
                (data (i32.const 40) "\00\00\00\00\00\00\00\00\06\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-result" (func $record (param i32 i32 i32)))
                (func $probe-result (result i32)
                    (i32.const 0)
                    (i32.const 0)
                    (i32.const 6)
                    (call $record)
                    (i32.const 40))
                (export "probe-result" (func $probe-result)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-result" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-result" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-result" (core func $probe-result-core))
            (func $probe-result (result $res-out)
                (canon lift (core func $probe-result-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-result" (func $probe-result)))
    "#;

    #[test]
    fn component_result_ok_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_RESULT_OK_WAT)?;

        let (result, received) = runtime.probe_result(&guest)?;

        let expected: Result<String, String> = Ok("你好".to_string());
        assert_eq!(received, vec![expected.clone()]);
        assert_eq!(result, expected);
        Ok(())
    }

    /// result（Err 态）夹具：tag `1` = Err，载荷字符串 `"出错了"`。core ABI 布局与 Ok 态一致。
    const PROBE_RESULT_ERR_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $res (result string (error string)))
                (export "res" (type (eq 0)))
                (type $res-func (func (param "res" 1)))
                (export "record-result" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "res" (type $res-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 16) "出错了")
                (data (i32.const 40) "\01\00\00\00\10\00\00\00\09\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-result" (func $record (param i32 i32 i32)))
                (func $probe-result (result i32)
                    (i32.const 1)
                    (i32.const 16)
                    (i32.const 9)
                    (call $record)
                    (i32.const 40))
                (export "probe-result" (func $probe-result)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-result" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-result" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-result" (core func $probe-result-core))
            (func $probe-result (result $res-out)
                (canon lift (core func $probe-result-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-result" (func $probe-result)))
    "#;

    /// 非法 result tag 夹具：序号 `2` 超出 `Ok`/`Err`（0/1）合法范围。
    ///
    /// 与 [`PROBE_RESULT_OK_WAT`] 布局一致，仅入参判别值改为非法序号；验证带载荷
    /// variant 布局下越界 tag 同样在 canonical 层收敛，不进入宿主。
    const PROBE_RESULT_INVALID_WAT: &str = r#"
        (component
            (type $bridge-iface (instance
                (type $res (result string (error string)))
                (export "res" (type (eq 0)))
                (type $res-func (func (param "res" 1)))
                (export "record-result" (func (type 2)))))
            (import "deskmat:host/bridge" (instance $bridge (type $bridge-iface)))
            (alias export $bridge "res" (type $res-out))

            (core module $mem-provider
                (memory $mem 1)
                (global $free (mut i32) (i32.const 128))
                (data (i32.const 0) "你好")
                (data (i32.const 40) "\00\00\00\00\00\00\00\00\06\00\00\00")
                (func $realloc (param i32 i32 i32 i32) (result i32)
                    global.get $free
                    local.get 2
                    i32.add
                    global.set $free
                    global.get $free)
                (export "memory" (memory $mem))
                (export "realloc" (func $realloc)))

            (core module $main
                (import "mem" "memory" (memory $mem 1))
                (import "bridge" "record-result" (func $record (param i32 i32 i32)))
                (func $probe-result (result i32)
                    (i32.const 2)
                    (i32.const 0)
                    (i32.const 6)
                    (call $record)
                    (i32.const 40))
                (export "probe-result" (func $probe-result)))

            (core instance $mem-provider (instantiate $mem-provider))
            (alias core export $mem-provider "memory" (core memory $mem))
            (alias core export $mem-provider "realloc" (core func $realloc))

            (alias export $bridge "record-result" (func $record-comp))
            (core func $record-lower (canon lower (func $record-comp) (memory $mem) (realloc $realloc) string-encoding=utf8))

            (core instance $bridge-core (export "record-result" (func $record-lower)))
            (core instance $main (instantiate $main
                (with "mem" (instance $mem-provider))
                (with "bridge" (instance $bridge-core))))

            (alias core export $main "probe-result" (core func $probe-result-core))
            (func $probe-result (result $res-out)
                (canon lift (core func $probe-result-core) (memory $mem) (realloc $realloc) string-encoding=utf8))
            (export "probe-result" (func $probe-result)))
    "#;

    #[test]
    fn component_result_err_round_trips_through_host() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_RESULT_ERR_WAT)?;

        let (result, received) = runtime.probe_result(&guest)?;

        let expected: Result<String, String> = Err("出错了".to_string());
        assert_eq!(received, vec![expected.clone()]);
        assert_eq!(result, expected);
        Ok(())
    }

    #[test]
    fn invalid_result_tag_is_rejected_at_boundary() -> wasmtime::Result<()> {
        let runtime = ProbeRuntime::new()?;
        let guest = wat::parse_str(PROBE_RESULT_INVALID_WAT)?;

        let outcome = runtime.probe_result(&guest);
        assert!(outcome.is_err(), "越界 result tag 必须在边界收敛为错误");
        let debug = format!("{:?}", outcome.err());
        assert!(
            debug.contains("discriminant"),
            "非法 result tag 应报越界判别值，实际错误: {debug}"
        );
        // 非燃料/中断的 canonical 解码错误经 [`crate::classify_call`] 同样归 `Plugin`。
        Ok(())
    }

    #[test]
    fn real_rust_guest_component_parses() -> wasmtime::Result<()> {
        // 可行性验证：读取 cargo-component 产出的 wasm32-wasip2 组件，确认可被
        // wasmtime 52 组件模型解析。fixture 产物由 `cargo component build` 生成，尚未纳入
        // xtask 门禁；产物缺失时跳过，契约测试随 fixture 构建接线一并落地。
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: guest fixture component not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;
        let engine = Engine::new(&wasmtime::Config::default())?;
        let component = Component::new(&engine, &bytes)?;
        let _ = component;
        Ok(())
    }

    // ---- 真实 Rust guest 组件装配：bindgen Host trait + 组件 Linker 注册 host import ----

    /// 装配录制状态：记录宿主能力被 guest 调用的情况，作为 Host trait 实现的归属状态，
    /// 同时内嵌 WASI preview2 上下文与资源表，供真实 Rust guest（链入 std 启动）使用。
    struct AssemblyState {
        /// 收到的 `notify`（标题, 正文）。
        notified: Vec<(String, String)>,
        /// 最近一次 `set-badge` 入参（`None` 表示尚未调用）。
        badge: Option<Option<u32>>,
        /// WASI preview2 上下文配置。
        wasi: WasiCtx,
        /// guest 持有的资源表（文件/流/时钟等）。
        table: ResourceTable,
        /// 录制态私有存储，用于 guest `storage-set` / `storage-get` 往返断言。
        storage: HashMap<String, String>,
    }

    impl AssemblyState {
        fn new() -> Self {
            Self {
                notified: Vec::new(),
                badge: None,
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
                storage: HashMap::new(),
            }
        }
    }

    impl WasiView for AssemblyState {
        fn ctx(&mut self) -> WasiCtxView<'_> {
            WasiCtxView {
                ctx: &mut self.wasi,
                table: &mut self.table,
            }
        }
    }

    impl crate::bindings::deskmat::l1::host::Host for AssemblyState {
        fn request_capability(&mut self, _name: String) -> bool {
            false
        }

        fn notify(&mut self, title: String, body: String) {
            self.notified.push((title, body));
        }

        fn set_badge(&mut self, count: Option<u32>) {
            self.badge = Some(count);
        }

        fn set_progress(&mut self, _progress: Option<f32>) {}

        fn set_preview_actions(&mut self, _actions: Vec<String>) {}

        fn storage_get(&mut self, key: String) -> Option<String> {
            self.storage.get(&key).cloned()
        }

        fn storage_set(&mut self, key: String, value: String) {
            self.storage.insert(key, value);
        }

        fn storage_remove(&mut self, key: String) {
            self.storage.remove(&key);
        }
    }

    impl HasData for AssemblyState {
        type Data<'a> = &'a mut AssemblyState;
    }

    #[test]
    fn assemble_real_guest_component_and_call_hooks() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: guest fixture component not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;
        let engine = Engine::new(&wasmtime::Config::default())?;
        let mut linker: Linker<AssemblyState> = Linker::new(&engine);
        crate::bindings::Deskmat::add_to_linker::<AssemblyState, AssemblyState>(
            &mut linker,
            |s: &mut AssemblyState| s,
        )?;
        add_to_linker_sync(&mut linker)?;

        let mut store = Store::new(&engine, AssemblyState::new());
        let component = Component::new(&engine, &bytes)?;
        let bindings = crate::bindings::Deskmat::instantiate(&mut store, &component, &linker)?;

        let guest = bindings.deskmat_l1_plugin();
        guest.call_activate(&mut store)?;
        {
            let state = store.data();
            assert_eq!(state.badge, Some(Some(3)));
            assert!(state
                .notified
                .contains(&("guest-hello".to_string(), "activated".to_string())));
            assert_eq!(state.storage.get("roundtrip"), Some(&"ok".to_string()));
            assert!(state
                .notified
                .contains(&("guest-hello".to_string(), "ok".to_string())));
        }
        let event = crate::bindings::exports::deskmat::l1::plugin::PluginEvent {
            name: "theme_changed".to_string(),
            body: String::new(),
        };
        guest.call_on_event(&mut store, &event)?;
        guest.call_on_theme_changed(&mut store)?;
        Ok(())
    }

    /// 真实 Rust guest 故障隔离：`activate` 内 panic 的故障 guest 应在宿主边界内收敛为
    /// 错误，同一引擎 / 链接器下另一个健康 guest 的独立 Store 不受影响。
    #[test]
    fn faulty_real_guest_panic_is_isolated_from_healthy() -> wasmtime::Result<()> {
        let faulty_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-faulty/target/wasm32-wasip2/debug/guest_faulty.wasm"
        );
        let healthy_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        if std::fs::metadata(faulty_path).is_err() || std::fs::metadata(healthy_path).is_err() {
            eprintln!("skip: faulty/healthy guest components not built");
            return Ok(());
        }
        let faulty_bytes = std::fs::read(faulty_path)?;
        let healthy_bytes = std::fs::read(healthy_path)?;

        let engine = Engine::new(&wasmtime::Config::default())?;
        let mut linker: Linker<AssemblyState> = Linker::new(&engine);
        crate::bindings::Deskmat::add_to_linker::<AssemblyState, AssemblyState>(
            &mut linker,
            |s: &mut AssemblyState| s,
        )?;
        add_to_linker_sync(&mut linker)?;

        // 故障 guest：activate 内 panic，宿主应收到收敛错误，而不是把 panic 传染到测试线程。
        let mut faulty_store = Store::new(&engine, AssemblyState::new());
        let faulty_component = Component::new(&engine, &faulty_bytes)?;
        let faulty_bindings =
            crate::bindings::Deskmat::instantiate(&mut faulty_store, &faulty_component, &linker)?;
        let faulty_guest = faulty_bindings.deskmat_l1_plugin();
        let faulty_result = faulty_guest.call_activate(&mut faulty_store);
        assert!(
            faulty_result.is_err(),
            "故障 guest 的 activate 应收敛为错误: {faulty_result:?}"
        );
        let faulty_err = match faulty_result {
            Err(e) => e,
            Ok(()) => return Ok(()),
        };
        assert!(
            faulty_err.downcast_ref::<Trap>().is_some(),
            "故障应收敛为 wasm trap: {faulty_err:?}"
        );

        // 健康 guest：独立 Store，故障不应污染其上下文与执行。
        let mut healthy_store = Store::new(&engine, AssemblyState::new());
        let healthy_component = Component::new(&engine, &healthy_bytes)?;
        let healthy_bindings =
            crate::bindings::Deskmat::instantiate(&mut healthy_store, &healthy_component, &linker)?;
        let healthy_guest = healthy_bindings.deskmat_l1_plugin();
        healthy_guest.call_activate(&mut healthy_store)?;
        assert!(
            healthy_store
                .data()
                .notified
                .contains(&("guest-hello".to_string(), "activated".to_string())),
            "健康 guest 不应受故障 guest 影响"
        );
        Ok(())
    }

    /// 健康实例线程内回传的录制快照，供主线程断言各实例上下文 / 存储互不串扰。
    #[derive(Debug, Clone, PartialEq)]
    struct HealthySnapshot {
        notified: Vec<(String, String)>,
        badge: Option<Option<u32>>,
        storage: HashMap<String, String>,
    }

    /// 多插件并发崩溃隔离：同一引擎 / 链接器下，故障 guest 与多个健康 guest 在独立线程
    /// 各开独立 Store 并发调用；故障收敛为 Trap，健康实例的 WASI 上下文 / 资源表 / 私有
    /// 存储与通知互不污染。
    #[test]
    fn concurrent_faulty_guest_does_not_pollute_healthy_instances() -> wasmtime::Result<()> {
        let faulty_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-faulty/target/wasm32-wasip2/debug/guest_faulty.wasm"
        );
        let healthy_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-hello/target/wasm32-wasip2/debug/guest_hello.wasm"
        );
        if std::fs::metadata(faulty_path).is_err() || std::fs::metadata(healthy_path).is_err() {
            eprintln!("skip: faulty/healthy guest components not built");
            return Ok(());
        }
        let faulty_bytes = std::fs::read(faulty_path)?;
        let healthy_bytes = std::fs::read(healthy_path)?;

        let engine = Engine::new(&wasmtime::Config::default())?;
        let mut linker: Linker<AssemblyState> = Linker::new(&engine);
        crate::bindings::Deskmat::add_to_linker::<AssemblyState, AssemblyState>(
            &mut linker,
            |s: &mut AssemblyState| s,
        )?;
        add_to_linker_sync(&mut linker)?;

        let faulty_component = Component::new(&engine, &faulty_bytes)?;
        let healthy_component = Component::new(&engine, &healthy_bytes)?;

        const HEALTHY_COUNT: usize = 3;

        let (healthy_snapshots, faulty_err): (
            Vec<Option<HealthySnapshot>>,
            Option<wasmtime::Error>,
        ) = std::thread::scope(|scope| {
            let mut healthy_handles = Vec::with_capacity(HEALTHY_COUNT);
            for _ in 0..HEALTHY_COUNT {
                let healthy_component = &healthy_component;
                let engine = &engine;
                let linker = &linker;
                healthy_handles.push(scope.spawn(move || -> Option<HealthySnapshot> {
                    let mut store = Store::new(engine, AssemblyState::new());
                    let bindings = match crate::bindings::Deskmat::instantiate(
                        &mut store,
                        healthy_component,
                        linker,
                    ) {
                        Ok(bindings) => bindings,
                        Err(_) => return None,
                    };
                    let guest = bindings.deskmat_l1_plugin();
                    if guest.call_activate(&mut store).is_err() {
                        return None;
                    }
                    let state = store.data();
                    Some(HealthySnapshot {
                        notified: state.notified.clone(),
                        badge: state.badge,
                        storage: state.storage.clone(),
                    })
                }));
            }

            let faulty_component = &faulty_component;
            let engine = &engine;
            let linker = &linker;
            let faulty_handle = scope.spawn(move || -> Option<wasmtime::Error> {
                let mut store = Store::new(engine, AssemblyState::new());
                let bindings = match crate::bindings::Deskmat::instantiate(
                    &mut store,
                    faulty_component,
                    linker,
                ) {
                    Ok(bindings) => bindings,
                    Err(e) => return Some(e),
                };
                let guest = bindings.deskmat_l1_plugin();
                guest.call_activate(&mut store).err()
            });

            let healthy: Vec<Option<HealthySnapshot>> = healthy_handles
                .into_iter()
                .map(|handle| handle.join().unwrap_or_default())
                .collect();
            let faulty = faulty_handle.join().unwrap_or_default();
            (healthy, faulty)
        });

        // 故障实例：并发下仍收敛为 Trap，错误不传染到主线程或健康实例。
        let faulty_is_trap = match &faulty_err {
            Some(err) => err.downcast_ref::<Trap>().is_some(),
            None => false,
        };
        assert!(
            faulty_is_trap,
            "并发故障 guest 应收敛为 wasm trap: {faulty_err:?}"
        );

        // 健康实例：每个实例独立上下文与私有存储，通知 / 徽标 / 存储往返均到达。
        assert_eq!(healthy_snapshots.len(), HEALTHY_COUNT);
        assert!(
            healthy_snapshots.iter().all(|snapshot| snapshot.is_some()),
            "并发下健康 guest 实例不应失败: {healthy_snapshots:?}"
        );
        for snapshot in &healthy_snapshots {
            let snapshot = match snapshot {
                Some(snapshot) => snapshot,
                None => return Ok(()),
            };
            assert!(
                snapshot
                    .notified
                    .contains(&("guest-hello".to_string(), "activated".to_string())),
                "健康实例应收到 activate 通知: {snapshot:?}"
            );
            assert_eq!(snapshot.badge, Some(Some(3)));
            assert_eq!(snapshot.storage.get("roundtrip"), Some(&"ok".to_string()));
        }
        Ok(())
    }

    // ---- 真实 Rust guest（guest-bridge）类型桥接往返 ----

    /// 桥接探针录制态：记录 guest 经 `bridge` 导入回传的各类型值，内嵌
    /// WASI preview2 上下文与资源表，供链入 std 的真实 Rust guest 实例化使用。
    #[derive(Default)]
    struct BridgeState {
        received: Vec<String>,
        received_lists: Vec<Vec<String>>,
        received_notes: Vec<deskmat::bridge_spike::bridge::Note>,
        received_choices: Vec<deskmat::bridge_spike::bridge::Choice>,
        received_options: Vec<Option<String>>,
        received_levels: Vec<deskmat::bridge_spike::bridge::Level>,
        received_perms: Vec<deskmat::bridge_spike::bridge::Perms>,
        received_results: Vec<Result<String, String>>,
        wasi: WasiCtx,
        table: ResourceTable,
    }

    impl BridgeState {
        fn new() -> Self {
            Self {
                received: Vec::new(),
                received_lists: Vec::new(),
                received_notes: Vec::new(),
                received_choices: Vec::new(),
                received_options: Vec::new(),
                received_levels: Vec::new(),
                received_perms: Vec::new(),
                received_results: Vec::new(),
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
            }
        }
    }

    impl WasiView for BridgeState {
        fn ctx(&mut self) -> WasiCtxView<'_> {
            WasiCtxView {
                ctx: &mut self.wasi,
                table: &mut self.table,
            }
        }
    }

    impl deskmat::bridge_spike::bridge::Host for BridgeState {
        fn record_string(&mut self, input: String) {
            self.received.push(input);
        }

        fn record_list(&mut self, items: Vec<String>) {
            self.received_lists.push(items);
        }

        fn record_note(&mut self, note: deskmat::bridge_spike::bridge::Note) {
            self.received_notes.push(note);
        }

        fn record_choice(&mut self, choice: deskmat::bridge_spike::bridge::Choice) {
            self.received_choices.push(choice);
        }

        fn record_option(&mut self, opt: Option<String>) {
            self.received_options.push(opt);
        }

        fn record_level(&mut self, level: deskmat::bridge_spike::bridge::Level) {
            self.received_levels.push(level);
        }

        fn record_perms(&mut self, perms: deskmat::bridge_spike::bridge::Perms) {
            self.received_perms.push(perms);
        }

        fn record_result(&mut self, res: Result<String, String>) {
            self.received_results.push(res);
        }
    }

    impl HasData for BridgeState {
        type Data<'a> = &'a mut BridgeState;
    }

    #[test]
    fn bridge_real_rust_guest_roundtrips_string_list_note() -> wasmtime::Result<()> {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/guest-bridge/target/wasm32-wasip2/debug/guest_bridge.wasm"
        );
        if std::fs::metadata(path).is_err() {
            eprintln!("skip: guest-bridge fixture component not built");
            return Ok(());
        }
        let bytes = std::fs::read(path)?;
        let engine = Engine::new(&wasmtime::Config::default())?;
        let mut linker: Linker<BridgeState> = Linker::new(&engine);
        BridgeSpike::add_to_linker::<BridgeState, BridgeState>(
            &mut linker,
            |s: &mut BridgeState| s,
        )?;
        add_to_linker_sync(&mut linker)?;

        let mut store = Store::new(&engine, BridgeState::new());
        let component = Component::new(&engine, &bytes)?;
        let bindings = BridgeSpike::instantiate(&mut store, &component, &linker)?;

        let probe = bindings.deskmat_bridge_spike_probe();
        let text = probe.call_probe_string(&mut store)?;
        let list = probe.call_probe_list(&mut store)?;
        let note = probe.call_probe_note(&mut store)?;
        let choice = probe.call_probe_choice(&mut store)?;
        let option = probe.call_probe_option(&mut store)?;
        let level = probe.call_probe_level(&mut store)?;
        let perms = probe.call_probe_perms(&mut store)?;
        let result = probe.call_probe_result(&mut store)?;

        let state = store.data();
        assert_eq!(state.received, vec![text.clone()]);
        assert_eq!(state.received_lists, vec![list.clone()]);
        assert_eq!(state.received_notes.len(), 1);
        assert_eq!(state.received_notes[0].title, note.title);
        assert_eq!(state.received_notes[0].body, note.body);
        assert_eq!(state.received_choices.len(), 1);
        assert!(matches!(
            state.received_choices[0],
            deskmat::bridge_spike::bridge::Choice::Text(ref v) if v == "你好"
        ));
        assert_eq!(state.received_options, vec![option.clone()]);
        assert_eq!(state.received_levels, vec![level]);
        assert_eq!(state.received_perms, vec![perms]);
        assert_eq!(state.received_results, vec![result.clone()]);

        assert_eq!(text, "你好DeskMat");
        assert_eq!(list, vec!["你好".to_string(), "DeskMat".to_string()]);
        assert_eq!(note.title, "标题");
        assert_eq!(note.body, "正文");
        assert!(
            matches!(choice, deskmat::bridge_spike::bridge::Choice::Text(ref v) if v == "你好")
        );
        assert_eq!(option, Some("你好".to_string()));
        assert_eq!(level, deskmat::bridge_spike::bridge::Level::No);
        assert_eq!(
            perms,
            deskmat::bridge_spike::bridge::Perms::READ
                | deskmat::bridge_spike::bridge::Perms::WRITE
        );
        assert_eq!(result, Ok("你好".to_string()));
        Ok(())
    }
}
