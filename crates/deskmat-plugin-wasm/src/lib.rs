//! L1 WASM 插件运行时（对应 ADR-0001 分层 L1；引擎选型与 crate 归属见 ADR-0004）。
//!
//! 本 crate 承载 wasmtime 引擎、链接器与实例封装，并提供把 core 侧 [`Plugin`] 适配器
//! 转发到 WASM 实例的宿主侧实现。core 保持零第三方依赖，引擎与运行时只放在本 crate（ADR-0004）。
//!
//! > 当前为最小骨架：完成引擎 / 模块 / 实例加载、生命周期函数往返，宿主函数经
//! > Linker → Caller → Store 状态注册，`request_capability` 与 `notify` 经已装配的
//! > 上下文转发器接通。WIT 组件模型绑定、徽标 / 进度 / 预览按钮 / 存储等其余上下文方法转发、
//! > 跨边界字符串全集编解码、epoch 中断与配额计量随后续迭代补齐，见 ADR-0001 §11、
//! > ADR-0004 §6、ADR-0006。

use deskmat_core::bus::AppEvent;
use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin, PluginContext};
use std::any::Any;
use wasmtime::{Caller, Config, Engine, Extern, Instance, Linker, Store, Trap, TypedFunc};

/// 每次钩子调用允许消耗的燃料上限（A1.3 隔离）。
///
/// 燃料是 wasmtime 的执行预算： guest 代码耗尽预算会触发 [`Trap::OutOfFuel`]，
/// 由宿主归类为超时，避免死循环把宿主线程拖死。预算按每次调用重置，只约束单次钩子。
const FUEL_BUDGET: u64 = 100_000;

/// 单个插件实例的宿主侧状态，随 [`Store`] 隔离。
///
/// wasmtime 要求 Store 状态 `T: 'static`（见 ADR-0006 §3），因此本结构不能保存钩子窗口内
/// 由上层传入的 `&mut dyn PluginContext` 借用；需要转发给宿主函数的上下文，以** owned
/// 转发器**形式在此挂载（[`HostState::context`]）。跨边界字符串与 guest 内存编解码随
/// WIT 协议落地（ADR-0001 §11、ADR-0004 §6），本结构不持有 guest 句柄。
#[derive(Default)]
struct HostState {
    /// guest 调用宿主函数的次数（机制验证用，真实上下文接入后替换）。
    host_calls: u32,
    /// 本实例的上下文转发器；未装配时宿主能力查询按"拒绝"处理（deny-by-default）。
    ///
    /// 归属模型见 ADR-0006：注册表为每个插件装配一个 owned `PluginContext`，适配器在激活前
    /// 把它装入实例 Store；宿主函数只经此转发器调用上下文，不直接持有上层借用。
    context: Option<Box<dyn PluginContext>>,
}

/// 把 wasmtime 调用错误归类为 core 统一错误。
///
/// - 燃料耗尽 / 被中断：归为 [`CoreError::Timeout`]（执行卡死，不视为插件逻辑错误）；
/// - 其余 wasm 陷阱（unreachable、越界、栈溢出等）：归为 [`CoreError::Plugin`]；
/// - 非陷阱类宿主错误：同样归为 [`CoreError::Plugin`]。
fn classify_call(err: wasmtime::Error) -> CoreError {
    match err.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) | Some(Trap::Interrupt) => {
            CoreError::Timeout(format!("wasm 执行超出燃料预算: {err}"))
        }
        Some(_) => CoreError::Plugin(format!("wasm 陷阱: {err}")),
        None => CoreError::Plugin(err.to_string()),
    }
}

/// 从 guest 线性内存读取一段 UTF-8 字符串；内存缺失 / 越界 / 长度非法时返回 [`None`]。
///
/// 这是跨边界字符串读取的最小路径（只入参、不出参）；回写字符串、所有权与编码校验随 WIT
/// 协议统一落地，见 ADR-0004 §6。
fn read_guest_string(caller: &mut Caller<'_, HostState>, ptr: i32, len: i32) -> Option<String> {
    let memory = caller.get_export("memory").and_then(Extern::into_memory)?;
    let ptr = usize::try_from(ptr).ok()?;
    let len = usize::try_from(len).ok()?;
    let mut buffer = vec![0u8; len];
    memory.read(caller, ptr, &mut buffer).ok()?;
    Some(String::from_utf8_lossy(&buffer).into_owned())
}

/// 事件名在 guest 线性内存中的固定槽位偏移（骨架编码；WIT 落地后替换为参数化缓冲区，
/// 见 ADR-0004 §6）。
const EVENT_NAME_SLOT: usize = 0;
/// 事件负载在 guest 线性内存中的固定槽位偏移。
const EVENT_PAYLOAD_SLOT: usize = 32;

/// 把类型化事件映射为骨架事件名与负载字符串。
///
/// 这是跨边界事件编码的最小决策：unit 变体负载为空；定向事件负载为目标插件 id；
/// `Custom` 事件取其 `name` / `body`。严格 UTF-8 校验、负载结构与 WIT 类型桥接仍推迟。
fn event_parts(event: &AppEvent) -> (&str, &str) {
    match event {
        AppEvent::ThemeChanged => ("theme_changed", ""),
        AppEvent::DisplayChanged => ("display_changed", ""),
        AppEvent::QuitRequested => ("quit_requested", ""),
        AppEvent::PluginActivated(target) => ("plugin_activated", target.plugin_id.as_str()),
        AppEvent::PluginPreviewRequested(target) => {
            ("plugin_preview_requested", target.plugin_id.as_str())
        }
        AppEvent::Custom(custom) => (custom.name.as_str(), custom.body.as_str()),
        // `#[non_exhaustive]`：core 后续新增变体在边界层先按空事件名 / 空负载透传，
        // 待事件目录扩展时补上映射。
        &_ => ("", ""),
    }
}

/// 宿主函数：转发 `request_capability` 到本实例已装配的上下文转发器。
///
/// 未装配转发器、内存不可读或能力名非法时一律按未授予（`0`）处理，deny-by-default。
/// 参数为 guest 内存中的能力名指针与字节长度；返回 `1` 表示已授予，`0` 表示未授予。
fn forward_capability(mut caller: Caller<'_, HostState>, ptr: i32, len: i32) -> i32 {
    let Some(name) = read_guest_string(&mut caller, ptr, len) else {
        return 0;
    };
    let granted = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.request_capability(&name))
        .unwrap_or(false);
    i32::from(granted)
}

/// 宿主函数：转发 `notify(title, body)` 到本实例已装配的上下文转发器。
///
/// 未装配转发器或两段字符串任一不可读时不投递（返回 `0`）；转发成功返回 `1`。
/// 参数依次为标题指针 / 长度、正文指针 / 长度。
fn forward_notify(
    mut caller: Caller<'_, HostState>,
    title_ptr: i32,
    title_len: i32,
    body_ptr: i32,
    body_len: i32,
) -> i32 {
    let Some(title) = read_guest_string(&mut caller, title_ptr, title_len) else {
        return 0;
    };
    let Some(body) = read_guest_string(&mut caller, body_ptr, body_len) else {
        return 0;
    };
    let forwarded = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.notify(&title, &body))
        .is_some();
    i32::from(forwarded)
}

/// 宿主函数：转发 `set_badge(Option<u32>)` 到上下文转发器。
///
/// `has_value` 为 `0` 表示清除徽标（`None`）；非 0 时 `value` 视为徽标数字，负值或非法
/// 数值按未转发处理（返回 `0`）。转发成功返回 `1`。
fn forward_badge(mut caller: Caller<'_, HostState>, has_value: i32, value: i32) -> i32 {
    let count = match has_value {
        0 => None,
        _ => match u32::try_from(value) {
            Ok(number) => Some(number),
            Err(_) => return 0,
        },
    };
    let forwarded = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.set_badge(count))
        .is_some();
    i32::from(forwarded)
}

/// 宿主函数：转发 `set_progress(Option<f32>)` 到上下文转发器。
///
/// `has_value` 为 `0` 表示清除进度（`None`）；非 0 时 `value` 为进度值。转发成功返回 `1`。
fn forward_progress(mut caller: Caller<'_, HostState>, has_value: i32, value: f32) -> i32 {
    let progress = match has_value {
        0 => None,
        _ => Some(value),
    };
    let forwarded = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.set_progress(progress))
        .is_some();
    i32::from(forwarded)
}

/// 预览按钮向量在 guest 内存中的编码：连续记录，每条记录为
/// `len: u32 LE`（4 字节）+ `len` 字节 UTF-8 文本；以一条 `len = u32::MAX` 的哨兵记录结束。
///
/// 这是 WIT 落地前的骨架编码，只入参、不出参；严格编码校验与所有权随组件模型统一替换。
const ACTIONS_SENTINEL: u32 = u32::MAX;

/// 宿主函数：按 [`ACTIONS_SENTINEL`] 编码读取按钮向量，转发 `set_preview_actions`。
///
/// 内存缺失 / 越界 / 记录长度非法时整批不转发（返回 `0`）；转发成功返回 `1`。
fn forward_actions(mut caller: Caller<'_, HostState>, ptr: i32) -> i32 {
    let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory) else {
        return 0;
    };
    let Ok(mut cursor) = usize::try_from(ptr) else {
        return 0;
    };

    let mut actions = Vec::new();
    loop {
        let mut length_buffer = [0u8; 4];
        if memory.read(&caller, cursor, &mut length_buffer).is_err() {
            return 0;
        }
        let length = u32::from_le_bytes(length_buffer);
        if length == ACTIONS_SENTINEL {
            break;
        }
        let Ok(length) = usize::try_from(length) else {
            return 0;
        };
        cursor += 4;
        let mut bytes = vec![0u8; length];
        if memory.read(&caller, cursor, &mut bytes).is_err() {
            return 0;
        }
        actions.push(String::from_utf8_lossy(&bytes).into_owned());
        cursor += length;
    }

    let forwarded = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.set_preview_actions(actions))
        .is_some();
    i32::from(forwarded)
}

/// 宿主函数：转发 `storage.set(key, value)` 到上下文私有存储。
///
/// 两段字符串任一不可读时不写入（返回 `0`）；写入成功返回 `1`。
fn forward_storage_set(
    mut caller: Caller<'_, HostState>,
    key_ptr: i32,
    key_len: i32,
    value_ptr: i32,
    value_len: i32,
) -> i32 {
    let Some(key) = read_guest_string(&mut caller, key_ptr, key_len) else {
        return 0;
    };
    let Some(value) = read_guest_string(&mut caller, value_ptr, value_len) else {
        return 0;
    };
    let forwarded = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.storage().set(&key, &value))
        .is_some();
    i32::from(forwarded)
}

/// 宿主函数：转发 `storage.remove(key)` 到上下文私有存储。
///
/// 键名不可读时不删除（返回 `0`）；删除成功返回 `1`。
fn forward_storage_remove(mut caller: Caller<'_, HostState>, key_ptr: i32, key_len: i32) -> i32 {
    let Some(key) = read_guest_string(&mut caller, key_ptr, key_len) else {
        return 0;
    };
    let forwarded = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.storage().remove(&key))
        .is_some();
    i32::from(forwarded)
}

/// `storage_get` 状态位：命中并已把结果写出到 guest 缓冲区。
const GET_OK: i32 = 1;
/// `storage_get` 状态位：未命中（`get` 返回 `None`），长度回写 0。
const GET_MISSING: i32 = 2;
/// `storage_get` 状态位：输出缓冲区容量不足，未写入。
const GET_BUFFER_TOO_SMALL: i32 = 3;

/// 出参写回骨架编码（WIT 落地后替换）：guest 提供结果缓冲区 `out_ptr`（容量 `out_capacity`
/// 字节），宿主把 UTF-8 结果写入缓冲区，并在 `out_len_ptr` 处回写 `u32 LE` 长度。宿主函数按
/// [`GET_OK`] / [`GET_MISSING`] / [`GET_BUFFER_TOO_SMALL`] / 0 回写状态位；未装配或内存
/// 非法一律返回 0（deny-by-default）。
fn forward_storage_get(
    mut caller: Caller<'_, HostState>,
    key_ptr: i32,
    key_len: i32,
    out_ptr: i32,
    out_len_ptr: i32,
    out_capacity: i32,
) -> i32 {
    let Some(key) = read_guest_string(&mut caller, key_ptr, key_len) else {
        return 0;
    };
    let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory) else {
        return 0;
    };
    let Some(value) = caller
        .data_mut()
        .context
        .as_mut()
        .map(|context| context.storage().get(&key))
    else {
        return 0;
    };

    let Some(value) = value else {
        // 未命中：长度回写 0，便于 guest 区分“未命中”与“未装配/失败”。
        let Ok(len_ptr) = usize::try_from(out_len_ptr) else {
            return 0;
        };
        return match memory.write(&mut caller, len_ptr, &[0u8; 4]) {
            Ok(()) => GET_MISSING,
            Err(_) => 0,
        };
    };

    let Ok(capacity) = usize::try_from(out_capacity) else {
        return 0;
    };
    if value.len() > capacity {
        return GET_BUFFER_TOO_SMALL;
    }
    let Ok(buf_ptr) = usize::try_from(out_ptr) else {
        return 0;
    };
    if memory
        .write(&mut caller, buf_ptr, value.as_bytes())
        .is_err()
    {
        return 0;
    }
    let Ok(len_ptr) = usize::try_from(out_len_ptr) else {
        return 0;
    };
    if memory
        .write(&mut caller, len_ptr, &(value.len() as u32).to_le_bytes())
        .is_err()
    {
        return 0;
    }
    GET_OK
}

/// WASM 实例导出的激活函数名。
const ACTIVATE_EXPORT: &str = "activate";
/// WASM 实例导出的停用函数名。
const DEACTIVATE_EXPORT: &str = "deactivate";
/// WASM 实例导出的事件处理函数名；模块未导出时按"不处理事件"处理。
const ON_EVENT_EXPORT: &str = "on_event";

/// 持有 wasmtime 引擎与宿主函数链接器的运行时。
///
/// 引擎在多个插件间复用；每个插件实例在自己的 [`Store`] 中隔离。
pub struct WasmRuntime {
    engine: Engine,
    linker: Linker<HostState>,
}

impl WasmRuntime {
    /// 创建运行时，开启燃料计量、注册宿主函数并初始化默认引擎。
    pub fn new() -> wasmtime::Result<Self> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config)?;
        let mut linker: Linker<HostState> = Linker::new(&engine);

        // 首个宿主函数：guest 调用一次，宿主在本实例状态内计数并回传最新次数。
        // 用于打通 Linker → Caller → Store 状态的通路。
        linker.func_wrap(
            "env",
            "bump_host_call",
            |mut caller: Caller<'_, HostState>| -> i32 {
                caller.data_mut().host_calls += 1;
                caller.data().host_calls as i32
            },
        )?;

        // 能力查询转发：guest 传能力名指针 / 长度，宿主经已装配的上下文转发器判定是否授予。
        linker.func_wrap("env", "request_capability", forward_capability)?;

        // 通知转发：guest 传标题 / 正文两段字符串指针与长度，宿主经转发器投递通知。
        linker.func_wrap("env", "notify", forward_notify)?;

        // 徽标 / 进度 / 预览按钮转发：数值与向量经转发器落到上下文。
        linker.func_wrap("env", "set_badge", forward_badge)?;
        linker.func_wrap("env", "set_progress", forward_progress)?;
        linker.func_wrap("env", "set_preview_actions", forward_actions)?;

        // 私有存储写入转发：set / remove 经上下文私有存储落地；get 走出参写回通路。
        linker.func_wrap("env", "storage_set", forward_storage_set)?;
        linker.func_wrap("env", "storage_remove", forward_storage_remove)?;
        linker.func_wrap("env", "storage_get", forward_storage_get)?;

        Ok(Self { engine, linker })
    }

    /// 加载一段 WASM 模块字节，编译并实例化为一个可驱动的 [`WasmPlugin`]。
    ///
    /// 模块必须导出 `activate` / `deactivate` 两个无参函数；缺失或签名不符时返回错误。
    pub fn load(&self, manifest: Manifest, bytes: &[u8]) -> Result<WasmPlugin, wasmtime::Error> {
        let module = wasmtime::Module::new(&self.engine, bytes)?;
        let mut store = Store::new(&self.engine, HostState::default());
        // 实例化（含 active data 段初始化）也会消耗燃料；先注入一份预算，避免默认燃料为零。
        store
            .set_fuel(FUEL_BUDGET)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        let instance = self.linker.instantiate(&mut store, &module)?;
        let activate = instance.get_typed_func::<(), ()>(&mut store, ACTIVATE_EXPORT)?;
        let deactivate = instance.get_typed_func::<(), ()>(&mut store, DEACTIVATE_EXPORT)?;
        // 事件处理为可选导出：旧模块未提供时留空，收到事件按空操作处理。
        let on_event = instance
            .get_typed_func::<(i32, i32, i32, i32), ()>(&mut store, ON_EVENT_EXPORT)
            .ok();

        Ok(WasmPlugin {
            manifest,
            store,
            instance,
            activate,
            deactivate,
            on_event,
        })
    }
}

/// 单个 L1 WASM 插件：拥有自己的 [`Store`] 与实例，对外是 core 侧 [`Plugin`] 适配器。
pub struct WasmPlugin {
    manifest: Manifest,
    store: Store<HostState>,
    instance: Instance,
    activate: TypedFunc<(), ()>,
    deactivate: TypedFunc<(), ()>,
    /// guest 导出的事件处理函数；未提供时为 [`None`]。
    on_event: Option<TypedFunc<(i32, i32, i32, i32), ()>>,
}

impl WasmPlugin {
    /// 把已装配的上下文转发器装入本实例 Store（ADR-0006 挂载接缝）。
    ///
    /// 宿主函数只经该转发器访问权限 / 通知 / 私有存储；注册表完成权限与 UI 委托装配后调用。
    /// 重复装配会覆盖上一个转发器。
    pub fn attach_context(&mut self, context: Box<dyn PluginContext>) {
        self.store.data_mut().context = Some(context);
    }

    /// 底层实例（后续读取导出状态 / 宿主句柄用）。
    pub fn instance(&self) -> &Instance {
        &self.instance
    }

    /// 本实例已收到的宿主调用次数（机制验证用，仅测试断言）。
    #[cfg(test)]
    fn host_calls(&self) -> u32 {
        self.store.data().host_calls
    }

    /// 读取 guest 线性内存指定偏移处的单字节（仅测试断言能力查询回写结果用）。
    #[cfg(test)]
    fn read_memory_byte(&mut self, offset: usize) -> u8 {
        let Some(memory) = self
            .instance
            .get_export(&mut self.store, "memory")
            .and_then(Extern::into_memory)
        else {
            return 0;
        };
        let mut buffer = [0u8; 1];
        match memory.read(&self.store, offset, &mut buffer) {
            Ok(()) => buffer[0],
            Err(_) => 0,
        }
    }

    /// 读取 guest 线性内存指定区间（仅测试断言出参结果字节用）。
    #[cfg(test)]
    fn read_memory_slice(&mut self, offset: usize, len: usize) -> Vec<u8> {
        let Some(memory) = self
            .instance
            .get_export(&mut self.store, "memory")
            .and_then(Extern::into_memory)
        else {
            return Vec::new();
        };
        let mut buffer = vec![0u8; len];
        match memory.read(&self.store, offset, &mut buffer) {
            Ok(()) => buffer,
            Err(_) => Vec::new(),
        }
    }

    /// 重置单次调用燃料预算并执行 guest 导出函数，错误按 [`classify_call`] 归类。
    fn call_with_fuel(
        store: &mut Store<HostState>,
        func: &TypedFunc<(), ()>,
    ) -> deskmat_core::Result<()> {
        store
            .set_fuel(FUEL_BUDGET)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        func.call(store, ()).map_err(classify_call)
    }
}

impl Plugin for WasmPlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
        // 宿主函数经 `attach_context` 装入 Store 的 owned 转发器访问上下文；`_ctx` 为激活批次
        // 借用参数，trait 签名收敛待装配层对齐（ADR-0006 §5），骨架阶段暂不使用。
        Self::call_with_fuel(&mut self.store, &self.activate)
    }

    fn deactivate(&mut self) -> deskmat_core::Result<()> {
        Self::call_with_fuel(&mut self.store, &self.deactivate)
    }

    /// 把宿主事件经骨架编码转发到 guest 导出的 `on_event` 处理函数。
    ///
    /// 事件名与负载写入固定槽位后，以（指针 / 长度）元组调用处理函数；模块未导出处理函数、
    /// 缺内存或写出越界时按空操作处理。处理函数陷阱 / 超时仍按 [`classify_call`] 归类。
    fn on_app_event(&mut self, event: &AppEvent) -> deskmat_core::Result<()> {
        let Some(handler) = self.on_event.as_ref() else {
            return Ok(());
        };
        let (name, payload) = event_parts(event);
        let Some(memory) = self
            .instance
            .get_export(&mut self.store, "memory")
            .and_then(Extern::into_memory)
        else {
            return Ok(());
        };
        if memory
            .write(&mut self.store, EVENT_NAME_SLOT, name.as_bytes())
            .is_err()
        {
            return Ok(());
        }
        if memory
            .write(&mut self.store, EVENT_PAYLOAD_SLOT, payload.as_bytes())
            .is_err()
        {
            return Ok(());
        }
        self.store
            .set_fuel(FUEL_BUDGET)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        handler
            .call(
                &mut self.store,
                (
                    EVENT_NAME_SLOT as i32,
                    name.len() as i32,
                    EVENT_PAYLOAD_SLOT as i32,
                    payload.len() as i32,
                ),
            )
            .map_err(classify_call)
    }

    /// 满足 core 挂载接缝：把转发器装入实例 Store（委托给固有方法）。
    fn attach_context(&mut self, context: Box<dyn PluginContext>) {
        WasmPlugin::attach_context(self, context);
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deskmat_core::bus::{CustomEvent, PluginActivated};
    use deskmat_core::plugin::PluginStorage;
    use deskmat_core::testing::FakePluginContext;
    use std::sync::{Arc, Mutex};

    /// 测试录制存储：把 set / remove 追加到共享状态，供激活后断言；get 暂不返回数据。
    struct RecordingStorage {
        state: Arc<Mutex<RecordingState>>,
    }

    impl PluginStorage for RecordingStorage {
        fn get(&self, key: &str) -> Option<String> {
            let Ok(state) = self.state.lock() else {
                return None;
            };
            state
                .entries
                .iter()
                .rev()
                .find(|(stored_key, _)| stored_key == key)
                .map(|(_, value)| value.clone())
        }

        fn set(&mut self, key: &str, value: &str) {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.entries.push((key.to_owned(), value.to_owned()));
        }

        fn remove(&mut self, key: &str) {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.removed.push(key.to_owned());
        }
    }

    /// 测试录制状态：记录上下文收到的徽标 / 进度 / 按钮 / 通知与私有存储写入 / 删除。
    #[derive(Default)]
    struct RecordingState {
        badge: Option<u32>,
        progress: Option<f32>,
        actions: Vec<String>,
        notifications: Vec<(String, String)>,
        entries: Vec<(String, String)>,
        removed: Vec<String>,
    }

    /// 测试用录制上下文：把收到的写入追加到共享状态，供激活后断言。
    struct RecordingContext {
        state: Arc<Mutex<RecordingState>>,
        storage: RecordingStorage,
    }

    impl PluginContext for RecordingContext {
        fn set_badge(&mut self, count: Option<u32>) {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.badge = count;
        }

        fn set_progress(&mut self, progress: Option<f32>) {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.progress = progress;
        }

        fn set_preview_actions(&mut self, actions: Vec<String>) {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state.actions = actions;
        }

        fn notify(&mut self, title: &str, body: &str) {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            state
                .notifications
                .push((title.to_owned(), body.to_owned()));
        }

        fn request_capability(&mut self, _name: &str) -> bool {
            false
        }

        fn storage(&mut self) -> &mut dyn PluginStorage {
            &mut self.storage
        }
    }

    /// 最小 WASM 模块：仅导出空的激活 / 停用函数。
    const MINIMAL_WAT: &str = r#"
        (module
            (func $activate (export "activate"))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn loads_module_and_runs_lifecycle() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(MINIMAL_WAT)?;
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png");

        let mut plugin = runtime.load(manifest, &bytes)?;
        let mut ctx = FakePluginContext::new();
        plugin.activate(&mut ctx)?;
        plugin.deactivate()?;
        Ok(())
    }

    /// 事件转发模块：导出 `on_event`，把事件名长度写到偏移 48、负载长度写到偏移 52。
    const EVENT_WAT: &str = r#"
        (module
            (memory (export "memory") 1)
            (func $on_event (export "on_event") (param i32 i32 i32 i32)
                (i32.const 48)
                (local.get 1)
                (i32.store8)
                (i32.const 52)
                (local.get 3)
                (i32.store8))
            (func $activate (export "activate"))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn on_app_event_forwards_parts_to_guest_handler() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(EVENT_WAT)?;
        let mut plugin = runtime.load(Manifest::new("evt", "事件", "1.0.0", "icon.png"), &bytes)?;

        // 无负载变体：负载长度为 0。
        plugin.on_app_event(&AppEvent::ThemeChanged)?;
        assert_eq!(
            plugin.read_memory_byte(48),
            "theme_changed".len() as u8,
            "无负载事件的事件名必须到达 guest 处理函数"
        );
        assert_eq!(plugin.read_memory_byte(52), 0, "无负载变体负载长度应为 0");

        // 定向事件：负载为目标插件 id。
        plugin.on_app_event(&AppEvent::PluginActivated(PluginActivated::new("clock")))?;
        assert_eq!(
            plugin.read_memory_byte(48),
            "plugin_activated".len() as u8,
            "定向事件事件名必须到达 guest 处理函数"
        );
        assert_eq!(plugin.read_memory_byte(52), "clock".len() as u8);

        // 自定义事件：name / body 原样到达。
        plugin.on_app_event(&AppEvent::Custom(CustomEvent::new("tick", "payload")))?;
        assert_eq!(plugin.read_memory_byte(48), "tick".len() as u8);
        assert_eq!(plugin.read_memory_byte(52), "payload".len() as u8);
        Ok(())
    }

    /// 未导出 `on_event` 的模块：收到事件必须按空操作处理，不报错。
    #[test]
    fn on_app_event_without_handler_export_is_noop() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(MINIMAL_WAT)?;
        let mut plugin = runtime.load(
            Manifest::new("raw", "无处理函数", "1.0.0", "icon.png"),
            &bytes,
        )?;
        plugin.on_app_event(&AppEvent::ThemeChanged)?;
        plugin.on_app_event(&AppEvent::Custom(CustomEvent::new("tick", "body")))?;
        Ok(())
    }

    /// 无限循环模块：激活函数进入死循环，必须在燃料耗尽后被归类为超时，而不是卡死宿主线程。
    #[test]
    fn infinite_loop_is_classified_as_timeout() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (func $activate (export "activate")
                    (loop $l
                        (i32.const 0)
                        (drop)
                        (br $l))
                )
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;
        let manifest = Manifest::new("loop", "死循环", "1.0.0", "icon.png");

        let mut plugin = runtime.load(manifest, &bytes)?;
        let mut ctx = FakePluginContext::new();
        let result = plugin.activate(&mut ctx);

        assert!(
            matches!(result, Err(CoreError::Timeout(_))),
            "无限循环必须因燃料耗尽归类为超时: {result:?}"
        );
        Ok(())
    }

    /// `unreachable` 陷阱模块：guest 主动触发陷阱，归类为插件故障而非超时。
    #[test]
    fn unreachable_trap_is_classified_as_plugin_error() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (func $activate (export "activate") unreachable)
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;
        let manifest = Manifest::new("panic", "陷阱", "1.0.0", "icon.png");

        let mut plugin = runtime.load(manifest, &bytes)?;
        let mut ctx = FakePluginContext::new();
        let result = plugin.activate(&mut ctx);

        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "unreachable 陷阱必须归类为插件故障: {result:?}"
        );
        Ok(())
    }

    /// 导入宿主函数：guest 激活时调用 `env.bump_host_call`，宿主在本实例状态计数并回传；
    /// 验证 Linker → Caller → Store 状态通路，且各实例状态互不串扰。
    #[test]
    fn guest_call_reaches_host_state_isolated_per_instance() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (import "env" "bump_host_call" (func $bump (result i32)))
                (func $activate (export "activate")
                    (call $bump)
                    drop)
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;

        let mut first = runtime.load(
            Manifest::new("imp-a", "导入 A", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let second = runtime.load(
            Manifest::new("imp-b", "导入 B", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut ctx = FakePluginContext::new();

        assert_eq!(first.host_calls(), 0);
        assert_eq!(second.host_calls(), 0);

        first.activate(&mut ctx)?;
        assert_eq!(first.host_calls(), 1, "首个实例应记一次宿主调用");
        assert_eq!(second.host_calls(), 0, "另一实例状态不得串扰");
        Ok(())
    }

    /// 能力名写入 guest 内存，激活时调用 `env.request_capability(ptr, len)`，把授予结果
    /// 回写到偏移 16 处的单字节。验证转发器命中授予 / 拒绝两条路径，以及未装配转发器时
    /// deny-by-default。
    const CAPABILITY_WAT: &str = r#"
        (module
            (import "env" "request_capability" (func $req (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "clipboard")
            (func $activate (export "activate")
                (i32.const 16)
                (i32.const 0)
                (i32.const 9)
                (call $req)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn request_capability_forwards_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(CAPABILITY_WAT)?;

        let mut granted =
            runtime.load(Manifest::new("clip", "剪贴板", "1.0.0", "icon.png"), &bytes)?;
        let mut denied =
            runtime.load(Manifest::new("note", "笔记", "1.0.0", "icon.png"), &bytes)?;
        let mut unattached =
            runtime.load(Manifest::new("raw", "未装配", "1.0.0", "icon.png"), &bytes)?;

        granted.attach_context(Box::new(
            FakePluginContext::new().with_granted(&["clipboard"]),
        ));
        denied.attach_context(Box::new(FakePluginContext::new()));

        let mut activation_ctx = FakePluginContext::new();
        granted.activate(&mut activation_ctx)?;
        denied.activate(&mut activation_ctx)?;
        unattached.activate(&mut activation_ctx)?;

        assert_eq!(granted.read_memory_byte(16), 1, "已授予能力应回写 1");
        assert_eq!(denied.read_memory_byte(16), 0, "未授予能力应回写 0");
        assert_eq!(
            unattached.read_memory_byte(16),
            0,
            "未装配转发器必须按拒绝处理"
        );
        Ok(())
    }

    /// 标题 / 正文写入 guest 内存，激活时调用 `env.notify(title, title_len, body, body_len)`，
    /// 把投递结果回写到偏移 32 处的单字节。验证通知经转发器到达录制上下文，未装配时不投递。
    const NOTIFY_WAT: &str = r#"
        (module
            (import "env" "notify" (func $notify (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "Hello")
            (data (i32.const 16) "World")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (i32.const 5)
                (i32.const 16)
                (i32.const 5)
                (call $notify)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn notify_forwards_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(NOTIFY_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder =
            runtime.load(Manifest::new("hello", "通知", "1.0.0", "icon.png"), &bytes)?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));
        let mut unattached =
            runtime.load(Manifest::new("raw", "未装配", "1.0.0", "icon.png"), &bytes)?;

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;
        unattached.activate(&mut activation_ctx)?;

        let Ok(guard) = state.lock() else {
            return Ok(());
        };
        assert_eq!(
            &guard.notifications,
            &[("Hello".to_owned(), "World".to_owned())],
            "通知标题与正文必须原样到达转发器"
        );
        assert_eq!(recorder.read_memory_byte(32), 1, "转发成功应回写 1");
        assert_eq!(
            unattached.read_memory_byte(32),
            0,
            "未装配转发器不应投递通知"
        );
        Ok(())
    }

    /// 徽标写入：调用 `env.set_badge(has_value, value)`，结果回写到偏移 32。
    const BADGE_WAT: &str = r#"
        (module
            (import "env" "set_badge" (func $badge (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 1)
                (i32.const 7)
                (call $badge)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn badge_forwards_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(BADGE_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder =
            runtime.load(Manifest::new("badge", "徽标", "1.0.0", "icon.png"), &bytes)?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;

        let Ok(guard) = state.lock() else {
            return Ok(());
        };
        assert_eq!(guard.badge, Some(7), "徽标数字必须原样到达转发器");
        assert_eq!(recorder.read_memory_byte(32), 1, "转发成功应回写 1");
        Ok(())
    }

    /// 进度写入：调用 `env.set_progress(has_value, value)`，结果回写到偏移 32。
    const PROGRESS_WAT: &str = r#"
        (module
            (import "env" "set_progress" (func $prog (param i32 f32) (result i32)))
            (memory (export "memory") 1)
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 1)
                (f32.const 0.5)
                (call $prog)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn progress_forwards_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(PROGRESS_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder =
            runtime.load(Manifest::new("prog", "进度", "1.0.0", "icon.png"), &bytes)?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;

        let Ok(guard) = state.lock() else {
            return Ok(());
        };
        assert_eq!(guard.progress, Some(0.5), "进度值必须原样到达转发器");
        assert_eq!(recorder.read_memory_byte(32), 1, "转发成功应回写 1");
        Ok(())
    }

    /// 预览按钮向量：内存按 `len: u32 LE + UTF-8` 记录、`u32::MAX` 哨兵结束；调用
    /// `env.set_preview_actions(ptr)`，结果回写到偏移 32。
    const ACTIONS_WAT: &str = r#"
        (module
            (import "env" "set_preview_actions" (func $actions (param i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "\03\00\00\00Run\FF\FF\FF\FF")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (call $actions)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn preview_actions_forwards_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(ACTIONS_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("actions", "按钮", "1.0.0", "icon.png"),
            &bytes,
        )?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;

        let Ok(guard) = state.lock() else {
            return Ok(());
        };
        assert_eq!(
            guard.actions,
            &["Run".to_owned()],
            "按钮向量必须按编码解析后到达转发器"
        );
        assert_eq!(recorder.read_memory_byte(32), 1, "转发成功应回写 1");
        Ok(())
    }

    /// 私有存储写入：内存偏移 0 为键名、16 为值；调用 `env.storage_set(key, key_len,
    /// value, value_len)`，结果回写到偏移 32。`storage.get` 出参通路推迟。
    const STORAGE_SET_WAT: &str = r#"
        (module
            (import "env" "storage_set" (func $set (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "theme")
            (data (i32.const 16) "dark")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (i32.const 5)
                (i32.const 16)
                (i32.const 4)
                (call $set)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn storage_set_forwards_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(STORAGE_SET_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("storage", "存储", "1.0.0", "icon.png"),
            &bytes,
        )?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));
        let mut unattached =
            runtime.load(Manifest::new("raw", "未装配", "1.0.0", "icon.png"), &bytes)?;

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;
        unattached.activate(&mut activation_ctx)?;

        let Ok(guard) = state.lock() else {
            return Ok(());
        };
        assert_eq!(
            guard.entries,
            &[("theme".to_owned(), "dark".to_owned())],
            "存储键值必须原样到达私有存储"
        );
        assert_eq!(recorder.read_memory_byte(32), 1, "转发成功应回写 1");
        assert_eq!(
            unattached.read_memory_byte(32),
            0,
            "未装配转发器不应写入存储"
        );
        Ok(())
    }

    /// 私有存储删除：内存偏移 0 为键名；调用 `env.storage_remove(key, key_len)`，结果回写到偏移 32。
    const STORAGE_REMOVE_WAT: &str = r#"
        (module
            (import "env" "storage_remove" (func $remove (param i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "theme")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (i32.const 5)
                (call $remove)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn storage_remove_forwards_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(STORAGE_REMOVE_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("storage", "存储", "1.0.0", "icon.png"),
            &bytes,
        )?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;

        let Ok(guard) = state.lock() else {
            return Ok(());
        };
        assert_eq!(
            guard.removed,
            &["theme".to_owned()],
            "删除键名必须到达私有存储"
        );
        assert_eq!(recorder.read_memory_byte(32), 1, "转发成功应回写 1");
        Ok(())
    }

    /// 私有存储读取（命中）：先 `storage_set(theme, dark)`，再 `storage_get` 把结果写到
    /// 偏移 32 的缓冲区（容量 16），长度回写到偏移 48，状态位回写到偏移 52。
    const STORAGE_GET_WAT: &str = r#"
        (module
            (import "env" "storage_set" (func $set (param i32 i32 i32 i32) (result i32)))
            (import "env" "storage_get" (func $get (param i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "theme")
            (data (i32.const 16) "dark")
            (func $activate (export "activate")
                (i32.const 0)
                (i32.const 5)
                (i32.const 16)
                (i32.const 4)
                (call $set)
                (drop)
                (i32.const 52)
                (i32.const 0)
                (i32.const 5)
                (i32.const 32)
                (i32.const 48)
                (i32.const 16)
                (call $get)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn storage_get_returns_value_to_attached_context() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(STORAGE_GET_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("storage", "存储", "1.0.0", "icon.png"),
            &bytes,
        )?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;

        assert_eq!(recorder.read_memory_byte(52), 1, "命中应回写状态位 1");
        assert_eq!(
            recorder.read_memory_slice(32, 4),
            b"dark",
            "结果值必须按写出编码到达 guest 缓冲区"
        );
        let length = read_u32_le(&recorder.read_memory_slice(48, 4));
        assert_eq!(length, 4, "回写长度必须与结果字节数一致");
        Ok(())
    }

    /// 私有存储读取（未命中）：读取不存在的键，状态位应为 2，长度回写 0。
    const STORAGE_GET_MISSING_WAT: &str = r#"
        (module
            (import "env" "storage_get" (func $get (param i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "absent")
            (func $activate (export "activate")
                (i32.const 52)
                (i32.const 0)
                (i32.const 6)
                (i32.const 32)
                (i32.const 48)
                (i32.const 16)
                (call $get)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn storage_get_missing_writes_zero_length() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(STORAGE_GET_MISSING_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("storage", "存储", "1.0.0", "icon.png"),
            &bytes,
        )?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;

        assert_eq!(recorder.read_memory_byte(52), 2, "未命中应回写状态位 2");
        assert_eq!(
            read_u32_le(&recorder.read_memory_slice(48, 4)),
            0,
            "未命中长度必须回写 0"
        );
        Ok(())
    }

    /// 私有存储读取（容量不足）：缓冲区容量 2 小于结果长度 4，状态位应为 3，且不写入缓冲区。
    const STORAGE_GET_SMALL_BUFFER_WAT: &str = r#"
        (module
            (import "env" "storage_set" (func $set (param i32 i32 i32 i32) (result i32)))
            (import "env" "storage_get" (func $get (param i32 i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "theme")
            (data (i32.const 16) "dark")
            (func $activate (export "activate")
                (i32.const 0)
                (i32.const 5)
                (i32.const 16)
                (i32.const 4)
                (call $set)
                (drop)
                (i32.const 52)
                (i32.const 0)
                (i32.const 5)
                (i32.const 32)
                (i32.const 48)
                (i32.const 2)
                (call $get)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn storage_get_rejects_small_buffer() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(STORAGE_GET_SMALL_BUFFER_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("storage", "存储", "1.0.0", "icon.png"),
            &bytes,
        )?;
        recorder.attach_context(Box::new(RecordingContext {
            state: state.clone(),
            storage: RecordingStorage {
                state: state.clone(),
            },
        }));

        let mut activation_ctx = FakePluginContext::new();
        recorder.activate(&mut activation_ctx)?;

        assert_eq!(recorder.read_memory_byte(52), 3, "容量不足应回写状态位 3");
        Ok(())
    }

    /// 把 4 字节小端序列还原为 `u32`（长度不足按 0 处理，测试断言用）。
    fn read_u32_le(bytes: &[u8]) -> u32 {
        if bytes.len() == 4 {
            u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
        } else {
            0
        }
    }
}
