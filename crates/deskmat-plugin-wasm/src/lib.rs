//! L1 WASM 插件运行时（对应 ADR-0001 分层 L1；引擎选型与 crate 归属见 ADR-0004）。
//!
//! 本 crate 承载 wasmtime 引擎、链接器与实例封装，并提供把 core 侧 [`Plugin`] 适配器
//! 转发到 WASM 实例的宿主侧实现。core 保持零第三方依赖，引擎与运行时只放在本 crate（ADR-0004）。
//!
//! > 当前为最小骨架：完成引擎 / 模块 / 实例加载、生命周期函数往返，宿主函数经
//! > Linker → Caller → Store 状态注册，`request_capability` 与 `notify` 经已装配的
//! > 上下文转发器接通。入参字符串走严格 UTF-8 解码 + 边界 / 所有权守卫，出参走缓冲区
//! > 写回骨架；WIT 组件模型绑定、字符串 / 向量类型桥接与完整编解码随后续迭代补齐，
//! > 见 ADR-0001 §11、ADR-0004 §6、ADR-0006。

use deskmat_core::bus::AppEvent;
use deskmat_core::config::ConfigChange;
use deskmat_core::error::Error as CoreError;
use deskmat_core::plugin::{Manifest, Plugin, PluginContext, HOOK_TIMEOUT};
use std::any::Any;
use std::sync::Arc;
use wasmtime::{
    Caller, Config, Engine, Extern, Instance, Linker, Memory, Store, StoreLimits,
    StoreLimitsBuilder, Trap, TypedFunc,
};

mod bindings;
mod component;
mod component_plugin;
mod watchdog;

pub use component_plugin::{ComponentPlugin, ComponentRuntime};

/// 每次钩子调用允许消耗的燃料上限（A1.3 隔离，默认值；可经 [`RuntimeLimits`] 覆盖）。
///
/// 燃料是 wasmtime 的执行预算： guest 代码耗尽预算会触发 [`Trap::OutOfFuel`]，
/// 由宿主归类为超时，避免死循环把宿主线程拖死。预算按每次调用重置，只约束单次钩子。
const FUEL_BUDGET: u64 = 100_000;

/// 单个线性内存允许增长到的默认字节上限（A1.3 爆内存防护）。
///
/// 64 KiB 为一个 WASM 页；链入 Rust std 的真实 guest（wasm32-wasip2）最小内存已约 17 页且
/// 运行时会按需增长堆 / 栈，故默认按 16 MiB 封顶；超出限额的 `memory.grow` 仍被限额器拒绝。
const DEFAULT_MAX_MEMORY_BYTES: usize = 16 * 1024 * 1024;

/// 单个 WASM 插件实例的执行配额（host 侧、引擎专属；core 不感知 wasmtime）。
///
/// 这是 A1.3 隔离的端口：CPU 执行步数由燃料预算约束，线性内存由资源限额约束；
/// 实际的超限处置（超时归类 / 增长拒绝）由运行时在调用边界统一完成。
#[derive(Debug, Clone, Copy)]
pub struct RuntimeLimits {
    /// 单次钩子调用的燃料预算（执行步数）。
    pub fuel_per_call: u64,
    /// 单个线性内存允许增长到的最大字节数；`None` 不限制。
    pub max_memory_bytes: Option<usize>,
    /// 单次钩子调用的墙钟超时预算（C3.2，对齐 core [`HOOK_TIMEOUT`]）。
    ///
    /// 与燃料 / epoch 互补：燃料约束确定性步数，本字段是墙钟口径上限。看门狗在每次钩子
    /// 调用旁按本预算等待，到期自动推进 epoch 中断卡死实例（见 `watchdog` 模块）；
    /// 被中断的实例归类为超时。
    pub hook_timeout: std::time::Duration,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            fuel_per_call: FUEL_BUDGET,
            max_memory_bytes: Some(DEFAULT_MAX_MEMORY_BYTES),
            hook_timeout: HOOK_TIMEOUT,
        }
    }
}

impl RuntimeLimits {
    /// 把内存上限转换为 wasmtime 资源限额（燃料不经过限额器，由 Store 燃料接口约束）。
    pub(crate) fn store_limits(&self) -> StoreLimits {
        let mut builder = StoreLimitsBuilder::new();
        if let Some(max_memory) = self.max_memory_bytes {
            builder = builder.memory_size(max_memory);
        }
        builder.build()
    }
}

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
    /// 本实例的线性内存 / 表资源限额；由 [`RuntimeLimits`] 装配，约束 guest 爆内存。
    limits: StoreLimits,
}

/// 把 wasmtime 调用错误归类为 core 统一错误。
///
/// - 燃料耗尽 / 被中断：归为 [`CoreError::Timeout`]（执行卡死，不视为插件逻辑错误）；
/// - 其余 wasm 陷阱（unreachable、越界、栈溢出等）：归为 [`CoreError::Plugin`]；
/// - 非陷阱类宿主错误：同样归为 [`CoreError::Plugin`]。
pub(crate) fn classify_call(err: wasmtime::Error) -> CoreError {
    match err.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) | Some(Trap::Interrupt) => {
            CoreError::Timeout(format!("wasm 执行超出燃料预算: {err}"))
        }
        Some(_) => CoreError::Plugin(format!("wasm 陷阱: {err}")),
        None => CoreError::Plugin(err.to_string()),
    }
}

/// 跨边界缓冲区解码失败原因（骨架阶段；WIT 接线后由协议层统一归类到 core 错误）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuestDecodeError {
    /// 实例未导出线性内存。
    NoMemory,
    /// 指针 / 长度为负或无法转换为宿主 usize。
    OutOfRangePointer,
    /// 读取区间越过线性内存边界。
    OutOfRangeAccess,
    /// 字节序列不是合法 UTF-8（严格解码，不做 U+FFFD 替换）。
    InvalidUtf8,
}

impl std::fmt::Display for GuestDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::NoMemory => "实例未导出线性内存",
            Self::OutOfRangePointer => "指针或长度越界",
            Self::OutOfRangeAccess => "访问区间越过线性内存边界",
            Self::InvalidUtf8 => "非法 UTF-8 序列",
        };
        f.write_str(message)
    }
}

/// 取实例导出的线性内存；未导出时返回 [`GuestDecodeError::NoMemory`]。
fn guest_memory(caller: &mut Caller<'_, HostState>) -> Result<Memory, GuestDecodeError> {
    caller
        .get_export("memory")
        .and_then(Extern::into_memory)
        .ok_or(GuestDecodeError::NoMemory)
}

/// 读取 guest 线性内存一段字节；指针 / 长度非法或越界时返回解码错误。
///
/// 缓冲区所有权归 guest：宿主只在本次调用期间读取这段字节，不保留任何跨调用引用。
fn read_guest_bytes(
    caller: &mut Caller<'_, HostState>,
    ptr: i32,
    len: i32,
) -> Result<Vec<u8>, GuestDecodeError> {
    let memory = guest_memory(caller)?;
    let ptr = usize::try_from(ptr).map_err(|_| GuestDecodeError::OutOfRangePointer)?;
    let len = usize::try_from(len).map_err(|_| GuestDecodeError::OutOfRangePointer)?;
    let mut buffer = vec![0u8; len];
    memory
        .read(caller, ptr, &mut buffer)
        .map_err(|_| GuestDecodeError::OutOfRangeAccess)?;
    Ok(buffer)
}

/// 严格 UTF-8 解码 guest 字符串；非法字节序列直接拒绝，不做有损替换。
///
/// 这是入参字符串读取的统一路径：容量 / 边界由 [`read_guest_bytes`] 守卫，解码失败按
/// [`GuestDecodeError::InvalidUtf8`] 上报；出参字符串走缓冲区写回路径（见
/// `forward_storage_get`）。WIT 类型桥接落地后，本路径替换为组件模型字符串类型。
fn read_guest_str(
    caller: &mut Caller<'_, HostState>,
    ptr: i32,
    len: i32,
) -> Result<String, GuestDecodeError> {
    let bytes = read_guest_bytes(caller, ptr, len)?;
    String::from_utf8(bytes).map_err(|_| GuestDecodeError::InvalidUtf8)
}

/// 向 guest 线性内存写一段字节；指针非法或越界时返回解码错误。
///
/// 出参缓冲区所有权归 guest：宿主按调用方声明的容量写入结果字节，不增长也不释放缓冲区。
fn write_guest_bytes(
    memory: &Memory,
    caller: &mut Caller<'_, HostState>,
    ptr: i32,
    bytes: &[u8],
) -> Result<(), GuestDecodeError> {
    let ptr = usize::try_from(ptr).map_err(|_| GuestDecodeError::OutOfRangePointer)?;
    memory
        .write(caller, ptr, bytes)
        .map_err(|_| GuestDecodeError::OutOfRangeAccess)
}

/// 向 guest 线性内存写一个小端 u32（长度 / 计数前缀的统一编码）。
fn write_u32_le(
    memory: &Memory,
    caller: &mut Caller<'_, HostState>,
    ptr: i32,
    value: u32,
) -> Result<(), GuestDecodeError> {
    write_guest_bytes(memory, caller, ptr, &value.to_le_bytes())
}

/// 事件名在 guest 线性内存中的固定槽位偏移（骨架编码；WIT 落地后替换为参数化缓冲区，
/// 见 ADR-0004 §6）。
const EVENT_NAME_SLOT: usize = 0;
/// 事件负载在 guest 线性内存中的固定槽位偏移。
const EVENT_PAYLOAD_SLOT: usize = 32;

/// 把类型化事件映射为骨架事件名与负载字符串。
///
/// 这是跨边界事件编码的最小决策：unit 变体负载为空；定向事件负载为目标插件 id；
/// `Custom` 事件取其 `name` / `body`。出参负载结构与 WIT 类型桥接仍推迟。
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
    let Ok(name) = read_guest_str(&mut caller, ptr, len) else {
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
    let Ok(title) = read_guest_str(&mut caller, title_ptr, title_len) else {
        return 0;
    };
    let Ok(body) = read_guest_str(&mut caller, body_ptr, body_len) else {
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

/// 预览按钮向量在 guest 内存中的骨架编码：`count: u32 LE` 前缀，其后 `count` 条记录，
/// 每条为 `len: u32 LE` + `len` 字节严格 UTF-8 文本。
///
/// 这是 WIT 落地前的类型化长度前缀骨架；缓冲区所有权、字符串类型与容错随组件模型统一替换。
fn forward_actions(mut caller: Caller<'_, HostState>, ptr: i32) -> i32 {
    let Ok(memory) = guest_memory(&mut caller) else {
        return 0;
    };
    let Ok(mut cursor) = usize::try_from(ptr) else {
        return 0;
    };

    let mut count_buffer = [0u8; 4];
    if memory.read(&caller, cursor, &mut count_buffer).is_err() {
        return 0;
    }
    let Ok(count) = usize::try_from(u32::from_le_bytes(count_buffer)) else {
        return 0;
    };
    cursor += 4;

    let mut actions = Vec::with_capacity(count);
    for _ in 0..count {
        let mut length_buffer = [0u8; 4];
        if memory.read(&caller, cursor, &mut length_buffer).is_err() {
            return 0;
        }
        let Ok(length) = usize::try_from(u32::from_le_bytes(length_buffer)) else {
            return 0;
        };
        cursor += 4;
        let Ok(text) = read_guest_str(&mut caller, cursor as i32, length as i32) else {
            return 0;
        };
        cursor = match cursor.checked_add(length) {
            Some(next) => next,
            None => return 0,
        };
        actions.push(text);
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
    let Ok(key) = read_guest_str(&mut caller, key_ptr, key_len) else {
        return 0;
    };
    let Ok(value) = read_guest_str(&mut caller, value_ptr, value_len) else {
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
    let Ok(key) = read_guest_str(&mut caller, key_ptr, key_len) else {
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

/// 出参写回骨架编码（WIT 落地后替换）：guest 拥有结果缓冲区，`out_ptr` 指向缓冲区、
/// `out_capacity` 为容量；宿主只把 UTF-8 结果字节写入缓冲区，并在 `out_len_ptr` 处回写
/// `u32 LE` 长度，不增长也不释放缓冲区。宿主函数按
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
    let Ok(key) = read_guest_str(&mut caller, key_ptr, key_len) else {
        return 0;
    };
    let Ok(memory) = guest_memory(&mut caller) else {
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
        return match write_u32_le(&memory, &mut caller, out_len_ptr, 0) {
            Ok(()) => GET_MISSING,
            Err(_) => 0,
        };
    };

    let Ok(capacity) = usize::try_from(out_capacity) else {
        return 0;
    };
    let Ok(value_len) = u32::try_from(value.len()) else {
        return GET_BUFFER_TOO_SMALL;
    };
    if value.len() > capacity {
        return GET_BUFFER_TOO_SMALL;
    }
    if write_guest_bytes(&memory, &mut caller, out_ptr, value.as_bytes()).is_err() {
        return 0;
    }
    if write_u32_le(&memory, &mut caller, out_len_ptr, value_len).is_err() {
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
/// WASM 实例导出的挂起钩子名；模块未导出时按空操作处理。
const ON_SUSPEND_EXPORT: &str = "on_suspend";
/// WASM 实例导出的恢复钩子名；模块未导出时按空操作处理。
const ON_RESUME_EXPORT: &str = "on_resume";
/// WASM 实例导出的配置变更钩子名；模块未导出时按空操作处理。
const ON_CONFIG_CHANGED_EXPORT: &str = "on_config_changed";
/// WASM 实例导出的主题切换钩子名；模块未导出时按空操作处理。
const ON_THEME_CHANGED_EXPORT: &str = "on_theme_changed";
/// WASM 实例导出的周期任务钩子名；模块未导出时按空操作处理。
const ON_TICK_EXPORT: &str = "on_tick";

/// 配置变更 guest 导出函数类型：key/old/new 的指针-长度对加 presence 位。
type ConfigChangedFunc = TypedFunc<(i32, i32, i32, i32, i32, i32, i32), ()>;

/// 持有执行配额装配端口；引擎 / 链接器在每次 [`load`](Self::load) 时为单个实例独立创建。
///
/// 每插件独占引擎（ADR-0008 B2.1）：看门狗推进 epoch 只作用本实例，并发派发时不会误伤
/// 同一引擎上的其他健康实例。实例隔离边界仍在各自 [`Store`]。
pub struct WasmRuntime {
    limits: RuntimeLimits,
}

impl WasmRuntime {
    /// 创建运行时，开启燃料计量与 epoch 中断、注册宿主函数并初始化默认配额。
    pub fn new() -> wasmtime::Result<Self> {
        Self::with_limits(RuntimeLimits::default())
    }

    /// 按指定执行配额创建运行时（测试 / 后续按插件分级限额时使用）。
    pub fn with_limits(limits: RuntimeLimits) -> wasmtime::Result<Self> {
        Ok(Self { limits })
    }

    /// 为单个实例创建独立引擎与链接器并注册宿主函数。
    ///
    /// 引擎绑定链接器、不能跨引擎复用；每实例独立装配后，链接器在实例化完成即随局部作用域丢弃。
    fn assemble() -> wasmtime::Result<(Engine, Linker<HostState>)> {
        let mut config = Config::default();
        config.consume_fuel(true);
        // epoch 中断作为燃料之外的外部终止通路：看门狗 / 编排可经引擎 epoch 打断卡死实例。
        config.epoch_interruption(true);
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

        Ok((engine, linker))
    }

    /// 加载一段 WASM 模块字节，编译并实例化为一个可驱动的 [`WasmPlugin`]。
    ///
    /// 模块必须导出 `activate` / `deactivate` 两个无参函数；缺失或签名不符时返回错误。
    pub fn load(&self, manifest: Manifest, bytes: &[u8]) -> Result<WasmPlugin, wasmtime::Error> {
        let (engine, linker) = Self::assemble()?;
        let module = wasmtime::Module::new(&engine, bytes)?;
        let limits = self.limits.store_limits();
        let mut store = Store::new(
            &engine,
            HostState {
                limits,
                ..HostState::default()
            },
        );
        // 资源限额器约束线性内存 / 表增长；限额器挂在 Store 状态上，随实例隔离。
        store.limiter(|data: &mut HostState| &mut data.limits);
        // epoch 截止到期即陷阱；截止在加载时设定，中断由本实例看门狗推进独占引擎 epoch 触发。
        store.set_epoch_deadline(1);
        store.epoch_deadline_trap();
        // 实例化（含 active data 段初始化）也会消耗燃料；先注入一份预算，避免默认燃料为零。
        store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        let instance = linker.instantiate(&mut store, &module)?;
        let activate = instance.get_typed_func::<(), ()>(&mut store, ACTIVATE_EXPORT)?;
        let deactivate = instance.get_typed_func::<(), ()>(&mut store, DEACTIVATE_EXPORT)?;
        // 事件处理为可选导出：旧模块未提供时留空，收到事件按空操作处理。
        let on_event = instance
            .get_typed_func::<(i32, i32, i32, i32), ()>(&mut store, ON_EVENT_EXPORT)
            .ok();
        // 次要生命周期钩子同样为可选导出；缺导出时保持默认空操作语义。
        let on_suspend = instance
            .get_typed_func::<(), ()>(&mut store, ON_SUSPEND_EXPORT)
            .ok();
        let on_resume = instance
            .get_typed_func::<(), ()>(&mut store, ON_RESUME_EXPORT)
            .ok();
        // 配置变更导出签名：key_ptr, key_len, old_ptr, old_len, new_ptr, new_len, presence。
        // presence 低两位分别表示 old_value / new_value 是否为 Some（区分 None 与空字符串）。
        let on_config_changed: Option<ConfigChangedFunc> = instance
            .get_typed_func(&mut store, ON_CONFIG_CHANGED_EXPORT)
            .ok();
        let on_theme_changed = instance
            .get_typed_func::<(), ()>(&mut store, ON_THEME_CHANGED_EXPORT)
            .ok();
        let on_tick = instance
            .get_typed_func::<(), ()>(&mut store, ON_TICK_EXPORT)
            .ok();

        Ok(WasmPlugin {
            manifest,
            store,
            instance,
            activate,
            deactivate,
            on_event,
            on_suspend,
            on_resume,
            on_config_changed,
            on_theme_changed,
            on_tick,
            fuel_per_call: self.limits.fuel_per_call,
            engine,
            hook_timeout: self.limits.hook_timeout,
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
    /// guest 导出的挂起钩子；未提供时为 [`None`]。
    on_suspend: Option<TypedFunc<(), ()>>,
    /// guest 导出的恢复钩子；未提供时为 [`None`]。
    on_resume: Option<TypedFunc<(), ()>>,
    /// guest 导出的配置变更钩子；未提供时为 [`None`]。
    on_config_changed: Option<ConfigChangedFunc>,
    /// guest 导出的主题切换钩子；未提供时为 [`None`]。
    on_theme_changed: Option<TypedFunc<(), ()>>,
    /// guest 导出的周期任务钩子；未提供时为 [`None`]。
    on_tick: Option<TypedFunc<(), ()>>,
    /// 单次钩子调用的燃料预算（来自装配时的 [`RuntimeLimits`]）。
    fuel_per_call: u64,
    /// 独占引擎句柄：看门狗墙钟到期时推进 epoch 中断卡死实例。
    engine: Engine,
    /// 单次钩子调用的墙钟预算（来自装配时的 [`RuntimeLimits`]）。
    hook_timeout: std::time::Duration,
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

    /// 读取 guest 线性内存偏移处的小端 i32（仅测试断言 grow 结果用）。
    #[cfg(test)]
    fn read_memory_i32(&mut self, offset: usize) -> i32 {
        let bytes = self.read_memory_slice(offset, 4);
        let mut raw = [0u8; 4];
        raw.copy_from_slice(&bytes[..4.min(bytes.len())]);
        i32::from_le_bytes(raw)
    }

    /// guest 线性内存当前页数（64 KiB/页，仅测试断言内存上限用）。
    #[cfg(test)]
    fn memory_pages(&mut self) -> u64 {
        let Some(memory) = self
            .instance
            .get_export(&mut self.store, "memory")
            .and_then(Extern::into_memory)
        else {
            return 0;
        };
        memory.size(&self.store)
    }

    /// 无参 guest 钩子的统一调用：可选导出缺失时为空操作，陷阱 / 超时按 [`classify_call`] 归类。
    fn call_optional_hook(
        store: &mut Store<HostState>,
        handler: Option<&TypedFunc<(), ()>>,
        fuel: u64,
    ) -> deskmat_core::Result<()> {
        let Some(handler) = handler else {
            return Ok(());
        };
        store
            .set_fuel(fuel)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        handler.call(store, ()).map_err(classify_call)
    }

    /// 重置单次调用燃料预算并执行 guest 导出函数，错误按 [`classify_call`] 归类。
    fn call_with_fuel(
        store: &mut Store<HostState>,
        func: &TypedFunc<(), ()>,
        fuel: u64,
    ) -> deskmat_core::Result<()> {
        store
            .set_fuel(fuel)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        func.call(store, ()).map_err(classify_call)
    }

    /// 推进本实例独占引擎的 epoch，打断卡在检查点的 guest（测试 / 编排终止用）。
    ///
    /// 引擎按实例独占，中断只作用于本插件，不波及其余实例。
    #[allow(dead_code)] // 测试 / 后续编排终止卡死实例接缝
    pub(crate) fn interrupt(&self) {
        self.engine.increment_epoch();
    }

    /// 按墙钟预算派生看门狗；返回的 guard 在钩子返回后取消看门狗线程。
    fn watchdog(&self) -> watchdog::Watchdog {
        let engine = self.engine.clone();
        let interrupt: watchdog::Interrupt = Arc::new(move || engine.increment_epoch());
        watchdog::Watchdog::arm(interrupt, self.hook_timeout)
    }
}

impl Plugin for WasmPlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&mut self, _ctx: &mut dyn PluginContext) -> deskmat_core::Result<()> {
        // 宿主函数经 `attach_context` 装入 Store 的 owned 转发器访问上下文；`_ctx` 为激活批次
        // 借用参数，trait 签名收敛待装配层对齐（ADR-0006 §5），骨架阶段暂不使用。
        let _watchdog = self.watchdog();
        Self::call_with_fuel(&mut self.store, &self.activate, self.fuel_per_call)
    }

    fn deactivate(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        Self::call_with_fuel(&mut self.store, &self.deactivate, self.fuel_per_call)
    }

    /// 把宿主事件经骨架编码转发到 guest 导出的 `on_event` 处理函数。
    ///
    /// 事件名与负载写入固定槽位后，以（指针 / 长度）元组调用处理函数；模块未导出处理函数、
    /// 缺内存或写出越界时按空操作处理。处理函数陷阱 / 超时仍按 `classify_call` 归类。
    fn on_app_event(&mut self, event: &AppEvent) -> deskmat_core::Result<()> {
        let Some(handler) = self.on_event.as_ref() else {
            return Ok(());
        };
        let _watchdog = self.watchdog();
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
            .set_fuel(self.fuel_per_call)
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

    /// 把挂起钩子转发到 guest 可选导出 `on_suspend()`；缺导出时按空操作处理。
    fn on_suspend(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        Self::call_optional_hook(
            &mut self.store,
            self.on_suspend.as_ref(),
            self.fuel_per_call,
        )
    }

    /// 把恢复钩子转发到 guest 可选导出 `on_resume()`；缺导出时按空操作处理。
    fn on_resume(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        Self::call_optional_hook(&mut self.store, self.on_resume.as_ref(), self.fuel_per_call)
    }

    /// 把配置变更转发到 guest 可选导出 `on_config_changed`。
    ///
    /// 骨架编码把 key / 旧值 / 新值依次写入 guest 线性内存偏移 0 起的连续区间，并通过
    /// 指针 / 长度参数传入；`presence` 低两位分别标记旧值 / 新值是否为 `Some`，用于区分
    /// `None` 与空字符串。模块未导出处理函数、缺内存或写出越界时按空操作处理；处理函数
    /// 陷阱 / 超时仍按 `classify_call` 归类。
    fn on_config_changed(&mut self, change: &ConfigChange) -> deskmat_core::Result<()> {
        let Some(handler) = self.on_config_changed.as_ref() else {
            return Ok(());
        };
        let _watchdog = self.watchdog();
        let Some(memory) = self
            .instance
            .get_export(&mut self.store, "memory")
            .and_then(Extern::into_memory)
        else {
            return Ok(());
        };

        let key = change.key.as_bytes();
        let old_value = change.old_value.as_deref().unwrap_or("").as_bytes();
        let new_value = change.new_value.as_deref().unwrap_or("").as_bytes();
        let old_ptr = key.len();
        let Some(new_ptr) = old_ptr.checked_add(old_value.len()) else {
            return Ok(());
        };
        let total = new_ptr.checked_add(new_value.len());
        let Some(total) = total else {
            return Ok(());
        };
        if i32::try_from(total).is_err() {
            return Ok(());
        }

        if !key.is_empty() && memory.write(&mut self.store, 0, key).is_err() {
            return Ok(());
        }
        if !old_value.is_empty() && memory.write(&mut self.store, old_ptr, old_value).is_err() {
            return Ok(());
        }
        if !new_value.is_empty() && memory.write(&mut self.store, new_ptr, new_value).is_err() {
            return Ok(());
        }

        let presence =
            i32::from(change.old_value.is_some()) | (i32::from(change.new_value.is_some()) << 1);
        self.store
            .set_fuel(self.fuel_per_call)
            .map_err(|e| CoreError::InvalidState(format!("燃料预算设置失败: {e}")))?;
        handler
            .call(
                &mut self.store,
                (
                    0,
                    key.len() as i32,
                    old_ptr as i32,
                    old_value.len() as i32,
                    new_ptr as i32,
                    new_value.len() as i32,
                    presence,
                ),
            )
            .map_err(classify_call)
    }

    /// 把主题切换钩子转发到 guest 可选导出 `on_theme_changed()`；缺导出时按空操作处理。
    fn on_theme_changed(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        Self::call_optional_hook(
            &mut self.store,
            self.on_theme_changed.as_ref(),
            self.fuel_per_call,
        )
    }

    /// 把周期任务钩子转发到 guest 可选导出 `on_tick()`；缺导出时按空操作处理。
    fn on_tick(&mut self) -> deskmat_core::Result<()> {
        let _watchdog = self.watchdog();
        Self::call_optional_hook(&mut self.store, self.on_tick.as_ref(), self.fuel_per_call)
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
    use deskmat_core::config::ConfigChange;
    use deskmat_core::plugin::PluginStorage;
    use deskmat_core::testing::FakePluginContext;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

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

    /// 次要生命周期钩子模块：导出挂起 / 恢复 / 配置变更处理函数。
    const LIFECYCLE_WAT: &str = r#"
        (module
            (memory (export "memory") 1)
            (func $activate (export "activate"))
            (func $deactivate (export "deactivate"))
            (func $on_suspend (export "on_suspend")
                (i32.const 64)
                (i32.const 1)
                (i32.store8))
            (func $on_resume (export "on_resume")
                (i32.const 65)
                (i32.const 1)
                (i32.store8))
            (func $on_theme_changed (export "on_theme_changed")
                (i32.const 66)
                (i32.const 1)
                (i32.store8))
            (func $on_tick (export "on_tick")
                (i32.const 67)
                (i32.const 1)
                (i32.store8))
            (func $on_config_changed (export "on_config_changed")
                (param i32 i32 i32 i32 i32 i32 i32)
                (i32.const 80)
                (local.get 1)
                (i32.store8)
                (i32.const 81)
                (local.get 3)
                (i32.store8)
                (i32.const 82)
                (local.get 5)
                (i32.store8)
                (i32.const 83)
                (local.get 6)
                (i32.store8))
        )"#;

    #[test]
    fn on_theme_changed_forwards_to_optional_guest_export() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(LIFECYCLE_WAT)?;
        let mut plugin =
            runtime.load(Manifest::new("theme", "主题", "1.0.0", "icon.png"), &bytes)?;

        assert_eq!(plugin.read_memory_byte(66), 0);
        plugin.on_theme_changed()?;
        assert_eq!(plugin.read_memory_byte(66), 1, "主题切换导出必须被调用");
        Ok(())
    }

    #[test]
    fn on_tick_forwards_to_optional_guest_export() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(LIFECYCLE_WAT)?;
        let mut plugin = runtime.load(
            Manifest::new("tick", "周期任务", "1.0.0", "icon.png"),
            &bytes,
        )?;

        assert_eq!(plugin.read_memory_byte(67), 0);
        plugin.on_tick()?;
        assert_eq!(plugin.read_memory_byte(67), 1, "周期任务导出必须被调用");
        Ok(())
    }

    #[test]
    fn secondary_hooks_forward_to_guest_exports() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(LIFECYCLE_WAT)?;
        let mut plugin = runtime.load(
            Manifest::new("life", "生命周期", "1.0.0", "icon.png"),
            &bytes,
        )?;

        assert_eq!(plugin.read_memory_byte(64), 0);
        assert_eq!(plugin.read_memory_byte(65), 0);
        assert_eq!(plugin.read_memory_byte(66), 0);
        assert_eq!(plugin.read_memory_byte(67), 0);
        plugin.on_suspend()?;
        assert_eq!(plugin.read_memory_byte(64), 1, "挂起导出必须被调用");
        assert_eq!(plugin.read_memory_byte(65), 0);
        plugin.on_resume()?;
        assert_eq!(plugin.read_memory_byte(65), 1, "恢复导出必须被调用");
        plugin.on_theme_changed()?;
        assert_eq!(plugin.read_memory_byte(66), 1, "主题切换导出必须被调用");
        plugin.on_tick()?;
        assert_eq!(plugin.read_memory_byte(67), 1, "周期任务导出必须被调用");

        let change = ConfigChange::new("theme_mode", Some("light".into()), Some("dark".into()));
        plugin.on_config_changed(&change)?;
        assert_eq!(plugin.read_memory_byte(80), "theme_mode".len() as u8);
        assert_eq!(plugin.read_memory_byte(81), "light".len() as u8);
        assert_eq!(plugin.read_memory_byte(82), "dark".len() as u8);
        assert_eq!(plugin.read_memory_byte(83), 3, "旧值与新值都为 Some");
        assert_eq!(
            plugin.read_memory_slice(0, "theme_modelightdark".len()),
            b"theme_modelightdark".to_vec(),
            "key / 旧值 / 新值必须按顺序写入 guest 内存"
        );

        // None 与空字符串通过 presence 位区分。
        let cleared = ConfigChange::new("flag", None, Some(String::new()));
        plugin.on_config_changed(&cleared)?;
        assert_eq!(plugin.read_memory_byte(80), "flag".len() as u8);
        assert_eq!(plugin.read_memory_byte(81), 0);
        assert_eq!(plugin.read_memory_byte(82), 0);
        assert_eq!(plugin.read_memory_byte(83), 2, "仅新值为 Some");
        assert_eq!(plugin.read_memory_slice(0, "flag".len()), b"flag".to_vec());
        Ok(())
    }

    /// 未导出次要钩子的模块：三类调用均按空操作处理，不报错。
    #[test]
    fn secondary_hooks_without_exports_are_noop() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(MINIMAL_WAT)?;
        let mut plugin =
            runtime.load(Manifest::new("raw", "无钩子", "1.0.0", "icon.png"), &bytes)?;
        plugin.on_suspend()?;
        plugin.on_resume()?;
        plugin.on_theme_changed()?;
        plugin.on_tick()?;
        plugin.on_config_changed(&ConfigChange::new("k", None, Some("v".into())))?;
        Ok(())
    }

    /// guest 次要钩子陷阱按插件错误归类，供注册表汇总为 HookFailure。
    #[test]
    fn secondary_hook_trap_is_classified_as_plugin_error() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (func $activate (export "activate"))
                (func $deactivate (export "deactivate"))
                (func $on_suspend (export "on_suspend")
                    unreachable)
                (func $on_theme_changed (export "on_theme_changed")
                    unreachable)
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;
        let mut plugin =
            runtime.load(Manifest::new("trap", "陷阱", "1.0.0", "icon.png"), &bytes)?;

        let result = plugin.on_suspend();
        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "挂起钩子陷阱必须归类为插件错误: {result:?}"
        );
        let theme = plugin.on_theme_changed();
        assert!(
            matches!(theme, Err(CoreError::Plugin(_))),
            "主题切换钩子陷阱必须归类为插件错误: {theme:?}"
        );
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

    /// 内存上限拒绝：最小线性内存超过装配限额的模块必须在加载阶段被限额器拒绝，不能爆内存。
    #[test]
    fn oversized_memory_module_is_rejected_at_load() -> wasmtime::Result<()> {
        // 限额压到 1 页（64 KiB）；模块声明 4 页（256 KiB），实例化创建内存即超限。
        let limits = RuntimeLimits {
            fuel_per_call: FUEL_BUDGET,
            max_memory_bytes: Some(64 * 1024),
            ..RuntimeLimits::default()
        };
        let runtime = WasmRuntime::with_limits(limits)?;
        let wat = r#"
            (module
                (memory (export "memory") 4)
                (func $activate (export "activate"))
                (func $deactivate (export "deactivate"))
            )"#;
        let bytes = wat::parse_str(wat)?;

        let result = runtime.load(
            Manifest::new("bigmem", "大内存", "1.0.0", "icon.png"),
            &bytes,
        );
        assert!(
            result.is_err(),
            "最小内存超出限额的模块必须在加载阶段被拒绝"
        );
        Ok(())
    }

    /// 跨实例内存隔离：两个独立 Store 实例的线性内存互不串扰，各自写入回读互不影响。
    #[test]
    fn linear_memory_isolated_between_instances() -> wasmtime::Result<()> {
        let write_a = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (i32.const 0)
                    (i32.const 122)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let write_b = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (i32.const 0)
                    (i32.const 85)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes_a = wat::parse_str(write_a)?;
        let bytes_b = wat::parse_str(write_b)?;
        let mut first = runtime.load(
            Manifest::new("mem-a", "内存 A", "1.0.0", "icon.png"),
            &bytes_a,
        )?;
        let mut second = runtime.load(
            Manifest::new("mem-b", "内存 B", "1.0.0", "icon.png"),
            &bytes_b,
        )?;
        let mut ctx = FakePluginContext::new();

        first.activate(&mut ctx)?;
        second.activate(&mut ctx)?;

        assert_eq!(
            first.read_memory_byte(0),
            122,
            "实例 A 内存应保留自己的写入"
        );
        assert_eq!(second.read_memory_byte(0), 85, "实例 B 内存不得被 A 串扰");
        Ok(())
    }

    /// 运行期 `memory.grow` 超限拒绝：未超限额的增长放行，超出内存上限的增长返回 -1 而非
    /// 爆内存或陷阱，实例在被拒增长后仍可正常运行并写回标记。
    #[test]
    fn memory_grow_rejected_when_exceeding_limit() -> wasmtime::Result<()> {
        // 上限 2 页（128 KiB）；最小内存 1 页。
        let limits = RuntimeLimits {
            fuel_per_call: FUEL_BUDGET,
            max_memory_bytes: Some(2 * 64 * 1024),
            ..RuntimeLimits::default()
        };
        let runtime = WasmRuntime::with_limits(limits)?;
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    ;; 增长 1 页：达到 2 页上限，放行，返回原页数 1（地址先入栈，grow 结果作为值）
                    (i32.const 0)
                    (i32.const 1)
                    (memory.grow)
                    (i32.store)
                    ;; 再增长 20 页：超出上限，被拒绝，返回 -1
                    (i32.const 4)
                    (i32.const 20)
                    (memory.grow)
                    (i32.store)
                    ;; 被拒后实例仍存活，写回存活标记
                    (i32.const 8)
                    (i32.const 122)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let bytes = wat::parse_str(wat)?;
        let mut plugin = runtime.load(
            Manifest::new("grow", "增长限额", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut ctx = FakePluginContext::new();

        plugin.activate(&mut ctx)?;

        assert_eq!(plugin.read_memory_i32(0), 1, "未超限增长应放行并返回原页数");
        assert_eq!(plugin.read_memory_i32(4), -1, "超限增长应被拒绝并返回 -1");
        assert_eq!(plugin.read_memory_byte(8), 122, "被拒增长后实例应仍存活");
        assert_eq!(plugin.memory_pages(), 2, "内存不得突破装配上限");
        Ok(())
    }

    /// 越界内存访问故障注入：guest 读写线性内存之外的地址触发陷阱，归类为插件故障。
    ///
    /// 这代表 guest 主动 abort / 越界类故障（WAT 无独立 abort 指令，崩溃 guest 经引擎 trap
    /// 上抛）；宿主不被拖垮，陷阱在调用边界统一归类。
    #[test]
    fn out_of_bounds_access_traps_as_plugin_error() -> wasmtime::Result<()> {
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (i32.const 1000000)
                    (i32.const 7)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(wat)?;
        let mut plugin = runtime.load(
            Manifest::new("oob", "越界访问", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut ctx = FakePluginContext::new();

        let result = plugin.activate(&mut ctx);
        assert!(
            matches!(result, Err(CoreError::Plugin(_))),
            "越界内存访问应归类为插件故障: {result:?}"
        );
        Ok(())
    }

    /// 爆内存防护：guest 在有界循环内反复增长内存直到被限额拒绝，宿主进程不崩溃，
    /// 实例内存停在上限以内，实例在循环结束后仍可写回标记。
    #[test]
    fn bounded_growth_is_capped_and_host_survives() -> wasmtime::Result<()> {
        // 上限 2 页；循环 8 次各增长 1 页，后 6 次均应被限额拒绝。
        let limits = RuntimeLimits {
            fuel_per_call: FUEL_BUDGET,
            max_memory_bytes: Some(2 * 64 * 1024),
            ..RuntimeLimits::default()
        };
        let runtime = WasmRuntime::with_limits(limits)?;
        let wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (local $i i32)
                    (local.set $i (i32.const 0))
                    (loop $l
                        (i32.const 1)
                        (memory.grow)
                        drop
                        (local.get $i)
                        (i32.const 1)
                        (i32.add)
                        (local.set $i)
                        (local.get $i)
                        (i32.const 8)
                        (i32.lt_u)
                        (br_if $l))
                    (i32.const 0)
                    (i32.const 122)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let bytes = wat::parse_str(wat)?;
        let mut plugin = runtime.load(
            Manifest::new("flood", "爆内存", "1.0.0", "icon.png"),
            &bytes,
        )?;
        let mut ctx = FakePluginContext::new();

        plugin.activate(&mut ctx)?;

        assert_eq!(plugin.read_memory_byte(0), 122, "循环结束后实例应仍存活");
        assert!(
            plugin.memory_pages() <= 2,
            "内存必须被限制在上限以内: {}",
            plugin.memory_pages()
        );
        Ok(())
    }

    /// 多实例互不影响：一个实例激活即陷阱，不影响同一运行时下另一个健康实例的激活与内存读写。
    #[test]
    fn faulty_instance_does_not_affect_healthy_instance() -> wasmtime::Result<()> {
        let faulty_wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate") unreachable)
                (func $deactivate (export "deactivate"))
            )"#;
        let healthy_wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (i32.const 0)
                    (i32.const 85)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = WasmRuntime::new()?;
        let faulty_bytes = wat::parse_str(faulty_wat)?;
        let healthy_bytes = wat::parse_str(healthy_wat)?;
        let mut faulty = runtime.load(
            Manifest::new("faulty", "故障实例", "1.0.0", "icon.png"),
            &faulty_bytes,
        )?;
        let mut healthy = runtime.load(
            Manifest::new("healthy", "健康实例", "1.0.0", "icon.png"),
            &healthy_bytes,
        )?;
        let mut ctx = FakePluginContext::new();

        let faulty_result = faulty.activate(&mut ctx);
        assert!(
            matches!(faulty_result, Err(CoreError::Plugin(_))),
            "故障实例应归类为插件故障: {faulty_result:?}"
        );

        healthy.activate(&mut ctx)?;
        assert_eq!(
            healthy.read_memory_byte(0),
            85,
            "故障实例不应影响健康实例的内存读写"
        );
        Ok(())
    }

    /// 多插件并发崩溃隔离（core-module 适配器路径）：共享同一 [`WasmRuntime`] 配额端口，
    /// 每实例经 `load` 装配独立引擎 / 链接器 / [`Store`]；scoped 线程内并发拉起多个健康 guest
    /// 与 1 个故障 guest，故障 `activate` 收敛为插件故障，健康实例装配 / 激活不 trap，
    /// 线程错误不传染主线程。独立 Store 隔离在并发负载下成立。
    #[test]
    fn concurrent_faulty_guest_does_not_pollute_healthy_instances() -> wasmtime::Result<()> {
        let faulty_wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate") unreachable)
                (func $deactivate (export "deactivate"))
            )"#;
        let healthy_wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (i32.const 0)
                    (i32.const 85)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = &WasmRuntime::new()?;
        let faulty_bytes = wat::parse_str(faulty_wat)?;
        let healthy_bytes = wat::parse_str(healthy_wat)?;

        const HEALTHY_COUNT: usize = 3;
        let (healthy_results, faulty_result) = std::thread::scope(|scope| {
            let mut healthy_handles = Vec::with_capacity(HEALTHY_COUNT);
            for _ in 0..HEALTHY_COUNT {
                let healthy_bytes = &healthy_bytes;
                let handle = scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                    let mut plugin = runtime.load(
                        Manifest::new("healthy", "健康实例", "1.0.0", "icon.png"),
                        healthy_bytes,
                    )?;
                    let mut ctx = FakePluginContext::new();
                    Ok(plugin.activate(&mut ctx))
                });
                healthy_handles.push(handle);
            }

            let faulty_handle =
                scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                    let mut plugin = runtime.load(
                        Manifest::new("faulty", "故障实例", "1.0.0", "icon.png"),
                        &faulty_bytes,
                    )?;
                    let mut ctx = FakePluginContext::new();
                    Ok(plugin.activate(&mut ctx))
                });

            let healthy: Vec<wasmtime::Result<deskmat_core::Result<()>>> = healthy_handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(wasmtime::Error::msg("健康实例线程 join 失败")))
                })
                .collect();
            let faulty = faulty_handle
                .join()
                .unwrap_or_else(|_| Err(wasmtime::Error::msg("故障实例线程 join 失败")));
            (healthy, faulty)
        });

        // 故障实例：并发下仍收敛为插件故障，错误不传染主线程或健康实例。
        let faulty_is_plugin = matches!(faulty_result, Ok(Err(CoreError::Plugin(_))));
        assert!(
            faulty_is_plugin,
            "并发故障 guest 必须收敛为插件故障: {faulty_result:?}"
        );

        // 健康实例：装配与激活均成功，独立 Store 未被故障实例污染。
        assert_eq!(healthy_results.len(), HEALTHY_COUNT);
        for result in &healthy_results {
            let ok = matches!(result, Ok(inner) if inner.is_ok());
            assert!(ok, "并发下健康实例装配 / 激活不应失败: {result:?}");
        }
        Ok(())
    }

    /// 超时（卡死）实例与健康实例并发：死循环 guest 燃料耗尽归类为 [`CoreError::Timeout`]，
    /// 且不影响同一运行时健康实例的装配 / 激活；独立 Store 隔离在 Timeout 场景下成立。
    #[test]
    fn concurrent_timeout_guest_does_not_pollute_healthy_instances() -> wasmtime::Result<()> {
        let loop_wat = r#"
            (module
                (func $activate (export "activate")
                    (loop $l
                        (i32.const 0)
                        (drop)
                        (br $l))
                )
                (func $deactivate (export "deactivate"))
            )"#;
        let healthy_wat = r#"
            (module
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (i32.const 0)
                    (i32.const 85)
                    (i32.store8))
                (func $deactivate (export "deactivate"))
            )"#;
        let runtime = &WasmRuntime::new()?;
        let loop_bytes = wat::parse_str(loop_wat)?;
        let healthy_bytes = wat::parse_str(healthy_wat)?;

        const HEALTHY_COUNT: usize = 3;
        let (healthy_results, loop_result) = std::thread::scope(|scope| {
            let mut healthy_handles = Vec::with_capacity(HEALTHY_COUNT);
            for _ in 0..HEALTHY_COUNT {
                let healthy_bytes = &healthy_bytes;
                let handle = scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                    let mut plugin = runtime.load(
                        Manifest::new("healthy", "健康实例", "1.0.0", "icon.png"),
                        healthy_bytes,
                    )?;
                    let mut ctx = FakePluginContext::new();
                    Ok(plugin.activate(&mut ctx))
                });
                healthy_handles.push(handle);
            }

            let loop_handle = scope.spawn(move || -> wasmtime::Result<deskmat_core::Result<()>> {
                let mut plugin = runtime.load(
                    Manifest::new("loop", "死循环实例", "1.0.0", "icon.png"),
                    &loop_bytes,
                )?;
                let mut ctx = FakePluginContext::new();
                Ok(plugin.activate(&mut ctx))
            });

            let healthy: Vec<wasmtime::Result<deskmat_core::Result<()>>> = healthy_handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err(wasmtime::Error::msg("健康实例线程 join 失败")))
                })
                .collect();
            let timed_out = loop_handle
                .join()
                .unwrap_or_else(|_| Err(wasmtime::Error::msg("超时实例线程 join 失败")));
            (healthy, timed_out)
        });

        // 死循环实例：并发下收敛为超时，错误不传染主线程或健康实例。
        let loop_is_timeout = matches!(loop_result, Ok(Err(CoreError::Timeout(_))));
        assert!(
            loop_is_timeout,
            "并发死循环 guest 必须收敛为超时: {loop_result:?}"
        );

        // 健康实例：装配与激活均成功，未被超时实例拖垮。
        assert_eq!(healthy_results.len(), HEALTHY_COUNT);
        for result in &healthy_results {
            let ok = matches!(result, Ok(inner) if inner.is_ok());
            assert!(ok, "并发下健康实例装配 / 激活不应失败: {result:?}");
        }
        Ok(())
    }

    /// epoch 中断通路：后台线程推进 epoch 打断死循环实例，中断归类为超时而非插件故障。
    ///
    /// 燃料预算放到极大，避免 `OutOfFuel` 抢先；这里验证外部主动终止（epoch 中断）这条
    /// 互补路径，被打断的实例在检查点收到 `Trap::Interrupt` 并归类为 [`CoreError::Timeout`]。
    #[test]
    fn epoch_interrupt_classified_as_timeout() -> wasmtime::Result<()> {
        let limits = RuntimeLimits {
            fuel_per_call: u64::MAX,
            max_memory_bytes: Some(64 * 1024),
            ..RuntimeLimits::default()
        };
        let runtime = WasmRuntime::with_limits(limits)?;
        let wat = r#"
            (module
                (import "env" "bump_host_call" (func $bump (result i32)))
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (loop $l
                        (call $bump)
                        (drop)
                        (br $l))
                )
                (func $deactivate (export "deactivate"))
            )"#;
        let bytes = wat::parse_str(wat)?;
        let plugin = Arc::new(Mutex::new(
            runtime.load(Manifest::new("hang", "卡死", "1.0.0", "icon.png"), &bytes)?,
        ));

        let interruptor = {
            let plugin = Arc::clone(&plugin);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(20));
                plugin
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .interrupt();
            })
        };

        let mut ctx = FakePluginContext::new();
        let result = plugin
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .activate(&mut ctx);
        assert!(
            matches!(result, Err(CoreError::Timeout(_))),
            "epoch 中断必须归类为超时: {result:?}"
        );
        let _ = interruptor.join();
        Ok(())
    }

    /// 看门狗墙钟通路：钩子卡在死循环、燃料预算放到极大避免 `OutOfFuel` 抢先，看门狗按
    /// `hook_timeout` 到期自动推进 epoch，把实例中断为 [`Trap::Interrupt`] 并归类超时。
    ///
    /// 与上一条手动中断用例互补：本条验证运行时内自动看门狗（C3.2）这条
    /// 墙钟预算路径，不再由测试 / 编排手动派生中断线程。
    #[test]
    fn watchdog_times_out_hung_hook() -> wasmtime::Result<()> {
        let limits = RuntimeLimits {
            fuel_per_call: u64::MAX,
            max_memory_bytes: Some(64 * 1024),
            hook_timeout: Duration::from_millis(60),
        };
        let runtime = WasmRuntime::with_limits(limits)?;
        let wat = r#"
            (module
                (import "env" "bump_host_call" (func $bump (result i32)))
                (memory (export "memory") 1)
                (func $activate (export "activate")
                    (loop $l
                        (call $bump)
                        (drop)
                        (br $l))
                )
                (func $deactivate (export "deactivate"))
            )"#;
        let bytes = wat::parse_str(wat)?;
        let mut plugin = runtime.load(
            Manifest::new("hang-wd", "看门狗卡死", "1.0.0", "icon.png"),
            &bytes,
        )?;

        let mut ctx = FakePluginContext::new();
        let result = plugin.activate(&mut ctx);
        assert!(
            matches!(result, Err(CoreError::Timeout(_))),
            "看门狗到期中断应归类为超时: {result:?}"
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

    /// 通知入参非法 UTF-8：标题为 `FF FE` 字节序列，严格解码拒绝投递（返回 0）。
    const NOTIFY_INVALID_UTF8_WAT: &str = r#"
        (module
            (import "env" "notify" (func $notify (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "\FF\FE")
            (data (i32.const 16) "World")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (i32.const 2)
                (i32.const 16)
                (i32.const 5)
                (call $notify)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn notify_rejects_invalid_utf8_title() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(NOTIFY_INVALID_UTF8_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("notify-utf8", "非法 UTF-8", "1.0.0", "icon.png"),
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
        assert!(
            guard.notifications.is_empty(),
            "非法 UTF-8 标题不应投递通知"
        );
        assert_eq!(recorder.read_memory_byte(32), 0, "解码失败应回写 0");
        Ok(())
    }

    /// 通知入参负长度：长度为负时按越界拒绝，不投递（返回 0）。
    const NOTIFY_NEGATIVE_LEN_WAT: &str = r#"
        (module
            (import "env" "notify" (func $notify (param i32 i32 i32 i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 16) "World")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (i32.const -1)
                (i32.const 16)
                (i32.const 5)
                (call $notify)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn notify_rejects_negative_length() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(NOTIFY_NEGATIVE_LEN_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("notify-len", "负长度", "1.0.0", "icon.png"),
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
        assert!(guard.notifications.is_empty(), "负长度不应投递通知");
        assert_eq!(recorder.read_memory_byte(32), 0, "解码失败应回写 0");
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

    /// 预览按钮向量：内存按 `count: u32 LE` + `len: u32 LE + UTF-8` 记录编码；调用
    /// `env.set_preview_actions(ptr)`，结果回写到偏移 32。
    const ACTIONS_WAT: &str = r#"
        (module
            (import "env" "set_preview_actions" (func $actions (param i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "\01\00\00\00\03\00\00\00Run")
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

    /// 按钮向量两条记录：`count: u32 LE` 前缀 + 两条 `len: u32 LE + UTF-8` 记录，
    /// 校验计数前缀与记录帧连续解析。
    const ACTIONS_MULTI_WAT: &str = r#"
        (module
            (import "env" "set_preview_actions" (func $actions (param i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "\02\00\00\00\03\00\00\00Run\04\00\00\00Save")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (call $actions)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn preview_actions_decodes_multiple_records() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(ACTIONS_MULTI_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("actions-multi", "多记录", "1.0.0", "icon.png"),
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
            &["Run".to_owned(), "Save".to_owned()],
            "计数前缀后的每条记录都必须按长度帧解析"
        );
        assert_eq!(recorder.read_memory_byte(32), 1, "转发成功应回写 1");
        Ok(())
    }

    /// 按钮向量记录含非法 UTF-8：整批不转发（返回 0），动作列表保持为空。
    const ACTIONS_INVALID_UTF8_WAT: &str = r#"
        (module
            (import "env" "set_preview_actions" (func $actions (param i32) (result i32)))
            (memory (export "memory") 1)
            (data (i32.const 0) "\01\00\00\00\02\00\00\00\FF\FE")
            (func $activate (export "activate")
                (i32.const 32)
                (i32.const 0)
                (call $actions)
                (i32.store8))
            (func $deactivate (export "deactivate"))
        )"#;

    #[test]
    fn preview_actions_rejects_invalid_utf8_record() -> wasmtime::Result<()> {
        let runtime = WasmRuntime::new()?;
        let bytes = wat::parse_str(ACTIONS_INVALID_UTF8_WAT)?;

        let state = Arc::new(Mutex::new(RecordingState::default()));
        let mut recorder = runtime.load(
            Manifest::new("actions-utf8", "非法 UTF-8", "1.0.0", "icon.png"),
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
        assert!(guard.actions.is_empty(), "非法 UTF-8 记录不应进入动作列表");
        assert_eq!(recorder.read_memory_byte(32), 0, "解码失败应回写 0");
        Ok(())
    }

    /// 私有存储写入：内存偏移 0 为键名、16 为值；调用 `env.storage_set(key, key_len,
    /// value, value_len)`，结果回写到偏移 32。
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
