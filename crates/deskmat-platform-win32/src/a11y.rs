//! 主栏图标列的逐项 MSAA 可访问对象。
//!
//! 图标列是单窗口自绘的多个单元，Windows 默认给窗口的可访问对象没有子元素，讲述人 /
//! NVDA 只能读到"一整个窗口"。这里实现一个最小 `IAccessible`：把当前页的每个单元
//! 暴露成**简单子元素**（simple child，child id = 槽位 + 1），提供名称、角色、状态、
//! 屏幕矩形、命中测试、导航与默认动作；默认动作不会直接改窗口状态，而是往命令队列里
//! 投一条指令，由窗口过程在 UI 线程上执行（激活插件 / 翻页 / 落焦点）。

use std::sync::{Arc, Mutex};

use windows::core::{implement, w, Interface, Result as WinResult, BSTR, GUID, PCWSTR, VARIANT};
use windows::Win32::Foundation::{E_INVALIDARG, E_NOTIMPL, HWND, LPARAM, RECT, S_FALSE, WPARAM};
use windows::Win32::System::Com::{
    IDispatch, IDispatch_Impl, ITypeInfo, DISPATCH_FLAGS, DISPPARAMS, EXCEPINFO,
};
use windows::Win32::System::Ole::LoadTypeLib;
use windows::Win32::UI::Accessibility::{IAccessible, IAccessible_Impl, ROLE_SYSTEM_PUSHBUTTON};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

// MSAA 状态位（oleacc.h 的状态常量在本版本的 `windows` 绑定里只导出了少数几个，
// 其余按官方取值在本地定义，避免依赖缺失的符号）。
/// 工具栏角色（oleacc.h：ROLE_SYSTEM_TOOLBAR = 0x16）。windows 绑定未导出的那两个按官方取值本地定义。
const ROLE_SYSTEM_TOOLBAR: u32 = 0x0000_0016;

const STATE_SYSTEM_UNAVAILABLE: u32 = 0x0000_0001;
const STATE_SYSTEM_FOCUSED: u32 = 0x0000_0004;
const STATE_SYSTEM_PRESSED: u32 = 0x0000_0008;
const STATE_SYSTEM_FOCUSABLE: u32 = 0x0010_0000;
const STATE_SYSTEM_SELECTABLE: u32 = 0x0020_0000;

/// 变体类型 `VT_DISPATCH`（`Win32_System_Variant` feature 未开启，按官方取值本地定义）。
const VT_DISPATCH: u16 = 9;

/// 自动化分派错误码（`Disp*` 系列在绑定里未导出，按官方取值本地定义）。
const DISP_E_MEMBERNOTFOUND: windows::core::HRESULT = windows::core::HRESULT(0x8002_0003u32 as i32);
const DISP_E_UNKNOWNNAME: windows::core::HRESULT = windows::core::HRESULT(0x8002_0006u32 as i32);

/// 图标列的一个可访问子元素（对应当前页的一个槽位）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct A11yChild {
    /// 子元素名称（插件名 + 状态文案，或「更多」格的语言化名称）。
    pub name: String,
    /// 屏幕坐标矩形（物理像素）。
    pub rect: RECT,
    /// 是否处于键盘焦点。
    pub focused: bool,
    /// 是否可交互（加载失败的插件为假）。
    pub enabled: bool,
    /// 插件是否正在运行（决定 `STATE_SYSTEM_PRESSED`）。
    pub running: bool,
}

/// 图标列的可访问快照：由窗口过程在绘制后写入，供可访问对象读取。
#[derive(Debug, Default)]
pub(crate) struct A11ySnapshot {
    pub children: Vec<A11yChild>,
}

impl A11ySnapshot {
    /// 取子元素：`child` 是 1 起的简单子元素编号，越界返回 `None`。
    pub fn child(&self, child: usize) -> Option<&A11yChild> {
        child
            .checked_sub(1)
            .and_then(|index| self.children.get(index))
    }

    /// 命中的子元素编号（1 起）：给定屏幕点落在哪个槽位里。
    pub fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.children
            .iter()
            .position(|child| {
                x >= child.rect.left
                    && x < child.rect.right
                    && y >= child.rect.top
                    && y < child.rect.bottom
            })
            .map(|index| index + 1)
    }
}

/// 可访问对象请求窗口执行的动作；由窗口过程在 UI 线程上消费。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum A11yCommand {
    /// 激活 / 翻页指定的页内槽位。
    Activate(usize),
    /// 把键盘焦点落到指定页内槽位。
    Focus(usize),
}

/// 可访问对象与命令队列的共享句柄。
#[derive(Clone)]
pub(crate) struct A11yShared {
    snapshot: Arc<Mutex<A11ySnapshot>>,
    commands: Arc<Mutex<Vec<A11yCommand>>>,
}

impl A11yShared {
    pub fn new() -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(A11ySnapshot::default())),
            commands: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// 整体替换快照（绘制后调用）。
    pub fn publish(&self, snapshot: A11ySnapshot) {
        *self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = snapshot;
    }

    fn child_name(&self, child: usize) -> Option<String> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .child(child)
            .map(|child| child.name.clone())
    }

    fn child_state(&self, child: usize) -> Option<(bool, bool, bool)> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .child(child)
            .map(|child| (child.focused, child.enabled, child.running))
    }

    fn child_count(&self) -> usize {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .children
            .len()
    }

    fn child_rect(&self, child: usize) -> Option<RECT> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .child(child)
            .map(|child| child.rect)
    }

    /// 当前焦点子元素编号（1 起）；无焦点返回 `None`。
    pub fn focused(&self) -> Option<usize> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .children
            .iter()
            .position(|child| child.focused)
            .map(|index| index + 1)
    }

    fn hit(&self, x: i32, y: i32) -> Option<usize> {
        self.snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .hit(x, y)
    }

    /// 投递一条命令（可访问对象侧调用，任意线程安全）。
    fn push(&self, command: A11yCommand) {
        self.commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(command);
    }

    /// 取走全部待执行命令（窗口过程在 UI 线程调用）。
    pub fn drain(&self) -> Vec<A11yCommand> {
        let mut queue = self
            .commands
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        std::mem::take(&mut *queue)
    }
}

impl Default for A11yShared {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
impl A11yShared {
    /// 测试用：拷出当前快照（生产代码只由可访问对象逐项读取）。
    pub fn snapshot_for_test(&self) -> A11ySnapshot {
        let snapshot = self
            .snapshot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        A11ySnapshot {
            children: snapshot.children.clone(),
        }
    }
}

/// 从 `VARIANT` 取简单子元素编号：`VT_EMPTY` / `VT_I4 = 0` 表示对象自身。
///
/// 客户端可能用 `VT_I4`（简单子元素）或 `VT_DISPATCH`（复杂子元素，本实现不提供）传参，
/// 后者按对象自身处理，避免把子对象编号误判成某个槽位。
#[allow(unsafe_code)]
fn child_id(varchild: &VARIANT) -> usize {
    // SAFETY: 先看 `vt` 再按该类型读对应成员，两者由 COM 契约保证一致。
    unsafe {
        let raw = varchild.as_raw();
        match raw.Anonymous.Anonymous.vt {
            3 => raw.Anonymous.Anonymous.Anonymous.lVal.max(0) as usize,
            2 => i32::from(raw.Anonymous.Anonymous.Anonymous.iVal).max(0) as usize,
            _ => 0,
        }
    }
}

fn variant_i32(value: i32) -> VARIANT {
    VARIANT::from(value)
}

/// 图标列的 MSAA 对象：只读快照 + 命令队列，不直接改窗口状态。
///
/// 同一个类型有两种角色：`child == 0` 时是**容器对象**（窗口级，暴露整页槽位），
/// `child >= 1` 时是某个槽位的**子对象**。子对象必须是真正的 COM 对象（复杂子元素），
/// 因为 UI Automation 的 MSAA 桥接只会为 `VT_DISPATCH` 子元素建树；只回简单编号
/// （`VT_I4`）时 UIA 树里看不到任何逐项元素，讲述人只能读到整条主栏。
#[implement(IAccessible)]
pub(crate) struct BarAccessible {
    shared: A11yShared,
    hwnd: HWND,
    /// 命令入队后向窗口过程投递的自定义消息（`WM_APP + n`）。
    notify_message: u32,
    /// 槽位编号（1 起）；0 表示容器对象自身。
    child: usize,
}

impl BarAccessible {
    /// 建立容器对象；命令入队后向 `hwnd` 投递 `notify_message`。
    pub fn new(shared: A11yShared, hwnd: HWND, notify_message: u32) -> Self {
        Self {
            shared,
            hwnd,
            notify_message,
            child: 0,
        }
    }

    /// 建立某个槽位的子对象。
    fn child_object(&self, child: usize) -> IAccessible {
        BarAccessible {
            shared: self.shared.clone(),
            hwnd: self.hwnd,
            notify_message: self.notify_message,
            child,
        }
        .into()
    }

    /// 子对象把「自身」当作一个槽位：`varChild = 0` 落到 `self.child`。
    fn target(&self, varchild: &VARIANT) -> usize {
        if self.child == 0 {
            child_id(varchild)
        } else {
            self.child
        }
    }

    /// 取自动化实参里的子元素编号：子对象忽略实参，直接指自身。
    ///
    /// # Safety
    /// `params` 必须是自动化代理给的 `DISPPARAMS`（可为空指针）。
    #[allow(unsafe_code)]
    unsafe fn arg_child(&self, params: *const DISPPARAMS) -> usize {
        if self.child == 0 {
            param_i32(param(params, 0)) as usize
        } else {
            self.child
        }
    }

    /// 角色：容器对象是工具栏，各槽位是按钮。
    fn role_of(&self, child: usize) -> u32 {
        if child == 0 {
            ROLE_SYSTEM_TOOLBAR
        } else {
            ROLE_SYSTEM_PUSHBUTTON
        }
    }

    /// 焦点结果：容器对象回子元素编号，子对象自身被聚焦时回 `CHILDID_SELF`。
    fn focus_value(&self) -> VARIANT {
        match (self.child, self.shared.focused()) {
            (0, Some(child)) => variant_i32(child as i32),
            (child, Some(focused)) if child == focused => variant_i32(0),
            _ => VARIANT::default(),
        }
    }

    /// 命中测试结果：容器对象回子元素编号，子对象命中时回 `CHILDID_SELF`。
    fn hit_value(&self, x: i32, y: i32) -> VARIANT {
        match (self.child, self.shared.hit(x, y)) {
            (0, Some(child)) => variant_i32(child as i32),
            (child, Some(hit)) if child == hit => variant_i32(0),
            _ => VARIANT::default(),
        }
    }

    /// 命令入队并唤醒窗口过程执行。
    #[allow(unsafe_code)]
    fn dispatch(&self, command: A11yCommand) {
        self.shared.push(command);
        // SAFETY: hwnd 是本进程内的主栏窗口；只投递消息，不跨进程。
        unsafe {
            let _ = PostMessageW(self.hwnd, self.notify_message, WPARAM(0), LPARAM(0));
        }
    }

    /// 校验子元素编号：返回 `true` 表示是当前页上的有效槽位。
    fn valid_child(&self, child: usize) -> bool {
        child > 0 && self.shared.child_name(child).is_some()
    }

    /// 子元素状态位：焦点 / 运行中 / 可用性折算成 MSAA 状态位。
    fn state_of(&self, child: usize) -> WinResult<u32> {
        if child == 0 {
            return Ok(STATE_SYSTEM_FOCUSABLE);
        }
        let Some((focused, enabled, running)) = self.shared.child_state(child) else {
            return Err(E_INVALIDARG.into());
        };
        let mut state = STATE_SYSTEM_FOCUSABLE | STATE_SYSTEM_SELECTABLE;
        if focused {
            state |= STATE_SYSTEM_FOCUSED;
        }
        if running {
            state |= STATE_SYSTEM_PRESSED;
        }
        if !enabled {
            state |= STATE_SYSTEM_UNAVAILABLE;
        }
        Ok(state)
    }

    /// 按导航方向取目标子元素编号（1 起）。
    fn navigate(&self, navdir: i32, start: i32) -> Option<i32> {
        const NAVDIR_NEXT: i32 = 5;
        const NAVDIR_PREVIOUS: i32 = 6;
        const NAVDIR_FIRSTCHILD: i32 = 7;
        const NAVDIR_LASTCHILD: i32 = 8;
        let count = self.shared.child_count() as i32;
        let target = match navdir {
            NAVDIR_FIRSTCHILD => Some(1),
            NAVDIR_LASTCHILD if count > 0 => Some(count),
            NAVDIR_NEXT if start > 0 && start < count => Some(start + 1),
            NAVDIR_PREVIOUS if start > 1 => Some(start - 1),
            _ => None,
        };
        target.filter(|child| self.valid_child(*child as usize))
    }
}

/// `IAccessible` 的自动化分派编号（oleacc 类型库口径）：跨进程客户端经自动化代理
/// 调用的就是这些 dispid，而不是直接走 vtable。
const DISPID_ACC_PARENT: i32 = -5000;
const DISPID_ACC_CHILD_COUNT: i32 = -5001;
const DISPID_ACC_CHILD: i32 = -5002;
const DISPID_ACC_NAME: i32 = -5003;
const DISPID_ACC_VALUE: i32 = -5004;
const DISPID_ACC_DESCRIPTION: i32 = -5005;
const DISPID_ACC_ROLE: i32 = -5006;
const DISPID_ACC_STATE: i32 = -5007;
const DISPID_ACC_HELP: i32 = -5008;
const DISPID_ACC_HELP_TOPIC: i32 = -5009;
const DISPID_ACC_KEYBOARD_SHORTCUT: i32 = -5010;
const DISPID_ACC_FOCUS: i32 = -5011;
const DISPID_ACC_SELECTION: i32 = -5012;
const DISPID_ACC_DEFAULT_ACTION: i32 = -5013;
const DISPID_ACC_SELECT: i32 = -5014;
const DISPID_ACC_LOCATION: i32 = -5015;
const DISPID_ACC_NAVIGATE: i32 = -5016;
const DISPID_ACC_HIT_TEST: i32 = -5017;
const DISPID_ACC_DO_DEFAULT_ACTION: i32 = -5018;
const DISPID_PUT_ACC_NAME: i32 = -5019;
const DISPID_PUT_ACC_VALUE: i32 = -5020;

/// 名称 → 分派编号表（供 `GetIDsOfNames` 使用）。
const DISPATCH_NAMES: [(&str, i32); 21] = [
    ("accParent", DISPID_ACC_PARENT),
    ("accChildCount", DISPID_ACC_CHILD_COUNT),
    ("accChild", DISPID_ACC_CHILD),
    ("accName", DISPID_ACC_NAME),
    ("accValue", DISPID_ACC_VALUE),
    ("accDescription", DISPID_ACC_DESCRIPTION),
    ("accRole", DISPID_ACC_ROLE),
    ("accState", DISPID_ACC_STATE),
    ("accHelp", DISPID_ACC_HELP),
    ("accHelpTopic", DISPID_ACC_HELP_TOPIC),
    ("accKeyboardShortcut", DISPID_ACC_KEYBOARD_SHORTCUT),
    ("accFocus", DISPID_ACC_FOCUS),
    ("accSelection", DISPID_ACC_SELECTION),
    ("accDefaultAction", DISPID_ACC_DEFAULT_ACTION),
    ("accSelect", DISPID_ACC_SELECT),
    ("accLocation", DISPID_ACC_LOCATION),
    ("accNavigate", DISPID_ACC_NAVIGATE),
    ("accHitTest", DISPID_ACC_HIT_TEST),
    ("accDoDefaultAction", DISPID_ACC_DO_DEFAULT_ACTION),
    ("put_accName", DISPID_PUT_ACC_NAME),
    ("put_accValue", DISPID_PUT_ACC_VALUE),
];

/// 取 `DISPPARAMS` 里的第 `index` 个实参（自动化按逆序存放：末位参数在 `rgvarg[0]`）。
#[allow(unsafe_code)]
unsafe fn param(params: *const DISPPARAMS, index: usize) -> Option<*const VARIANT> {
    if params.is_null() {
        return None;
    }
    let params = &*params;
    if params.rgvarg.is_null() || (index as u32) >= params.cArgs {
        return None;
    }
    Some(params.rgvarg.add(index))
}

/// 从实参取出「子元素编号 / 数值」：兼容按值（`VT_I4` / `VT_I2`）与按引用两种传法。
#[allow(unsafe_code)]
unsafe fn param_i32(var: Option<*const VARIANT>) -> i32 {
    let Some(var) = var else {
        return 0;
    };
    let raw = (*var).as_raw();
    match raw.Anonymous.Anonymous.vt {
        2 => i32::from(raw.Anonymous.Anonymous.Anonymous.iVal),
        3 => raw.Anonymous.Anonymous.Anonymous.lVal,
        0x4002 => {
            let p = raw.Anonymous.Anonymous.Anonymous.piVal;
            if p.is_null() {
                0
            } else {
                i32::from(*p)
            }
        }
        0x4003 => {
            let p = raw.Anonymous.Anonymous.Anonymous.plVal;
            if p.is_null() {
                0
            } else {
                *p
            }
        }
        _ => 0,
    }
}

/// 把结果写回调用方给的 `VARIANT` 缓冲区。
#[allow(unsafe_code)]
unsafe fn set_result(result: *mut VARIANT, value: VARIANT) {
    if !result.is_null() {
        result.write(value);
    }
}

/// 写「按引用传递的出参」（自动化代理把 `long*` 出参表示成 `VT_BYREF | VT_I4`）。
#[allow(unsafe_code)]
unsafe fn write_byref_i32(var: Option<*const VARIANT>, value: i32) {
    let Some(var) = var else {
        return;
    };
    let raw = (*var).as_raw();
    if raw.Anonymous.Anonymous.vt != 0x4003 {
        return;
    }
    let p = raw.Anonymous.Anonymous.Anonymous.plVal;
    if !p.is_null() {
        *p = value;
    }
}

fn name_variant(name: String) -> VARIANT {
    VARIANT::from(BSTR::from(name))
}

/// 把子对象包成 `VT_DISPATCH` 变体（自动化代理据此把槽位当复杂子元素交给客户端）。
///
/// # Safety
/// 变体持有一次 `AddRef`，交给调用方后由其 `VariantClear` 释放。
#[allow(unsafe_code)]
unsafe fn dispatch_variant(dispatch: &IDispatch) -> WinResult<VARIANT> {
    let unknown: windows::core::IUnknown = dispatch.cast()?;
    let borrowed = VARIANT::from(unknown); // vt = VT_UNKNOWN，内部已 AddRef
    let mut raw = *borrowed.as_raw();
    // 指针所有权已转移到 `raw`，别让 `borrowed` 再释放一次。
    std::mem::forget(borrowed);
    raw.Anonymous.Anonymous.vt = VT_DISPATCH;
    Ok(VARIANT::from_raw(raw))
}

#[allow(unsafe_code)]
impl IDispatch_Impl for BarAccessible_Impl {
    fn GetTypeInfoCount(&self) -> WinResult<u32> {
        // 跨进程客户端（讲述人 / NVDA / Inspect）经自动化代理调用本对象，
        // 代理要先拿到类型信息才能编组，因此这里必须报「有一套类型信息」。
        Ok(1)
    }

    fn GetTypeInfo(&self, itinfo: u32, _lcid: u32) -> WinResult<ITypeInfo> {
        if itinfo != 0 {
            return Err(E_INVALIDARG.into());
        }
        // SAFETY: 只读加载 oleacc 自带的类型库，不触碰本对象状态。
        unsafe {
            let lib = LoadTypeLib(w!("oleacc.dll"))?;
            lib.GetTypeInfoOfGuid(&IAccessible::IID)
        }
    }

    fn GetIDsOfNames(
        &self,
        _riid: *const GUID,
        rgsznames: *const PCWSTR,
        cnames: u32,
        _lcid: u32,
        rgdispid: *mut i32,
    ) -> WinResult<()> {
        if rgsznames.is_null() || rgdispid.is_null() {
            return Err(E_INVALIDARG.into());
        }
        for index in 0..cnames as usize {
            // SAFETY: 调用方按 `cnames` 提供名称数组，逐个读指针即可。
            let name = unsafe { (*rgsznames.add(index)).to_string() }.unwrap_or_default();
            let dispid = DISPATCH_NAMES
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, dispid)| *dispid)
                .ok_or_else(|| windows::core::Error::from_hresult(DISP_E_UNKNOWNNAME))?;
            // SAFETY: 同上，`rgdispid` 至少 `cnames` 项。
            unsafe {
                rgdispid.add(index).write(dispid);
            }
        }
        Ok(())
    }

    fn Invoke(
        &self,
        dispidmember: i32,
        _riid: *const GUID,
        _lcid: u32,
        _wflags: DISPATCH_FLAGS,
        pdispparams: *const DISPPARAMS,
        pvarresult: *mut VARIANT,
        _pexcepinfo: *mut EXCEPINFO,
        _puargerr: *mut u32,
    ) -> WinResult<()> {
        // SAFETY: 所有实参指针由自动化代理按类型库签名提供；越界访问由 `param` 兜住。
        unsafe {
            match dispidmember {
                DISPID_ACC_CHILD_COUNT => set_result(
                    pvarresult,
                    VARIANT::from(if self.child == 0 {
                        self.shared.child_count() as i32
                    } else {
                        0
                    }),
                ),
                // 复杂子元素：容器把槽位对象包成 `VT_DISPATCH` 交出去，UIA 才会建树。
                DISPID_ACC_CHILD => {
                    let child = self.arg_child(pdispparams);
                    if self.child != 0 || !self.valid_child(child) {
                        return Err(windows::core::Error::from_hresult(S_FALSE));
                    }
                    let dispatch: IDispatch = self.child_object(child).cast()?;
                    set_result(pvarresult, dispatch_variant(&dispatch)?);
                }
                DISPID_ACC_NAME => {
                    let child = self.arg_child(pdispparams);
                    let name = self.shared.child_name(child).unwrap_or_default();
                    set_result(pvarresult, name_variant(name));
                }
                DISPID_ACC_VALUE
                | DISPID_ACC_DESCRIPTION
                | DISPID_ACC_HELP
                | DISPID_ACC_KEYBOARD_SHORTCUT
                | DISPID_ACC_DEFAULT_ACTION => {
                    set_result(pvarresult, name_variant(String::new()));
                }
                DISPID_ACC_HELP_TOPIC => set_result(pvarresult, VARIANT::from(0i32)),
                DISPID_ACC_ROLE => {
                    let child = self.arg_child(pdispparams);
                    if child != 0 && !self.valid_child(child) {
                        return Err(E_INVALIDARG.into());
                    }
                    set_result(pvarresult, VARIANT::from(self.role_of(child) as i32));
                }
                DISPID_ACC_STATE => {
                    let child = self.arg_child(pdispparams);
                    let state = self.state_of(child)?;
                    set_result(pvarresult, VARIANT::from(state as i32));
                }
                DISPID_ACC_FOCUS | DISPID_ACC_SELECTION => {
                    set_result(pvarresult, self.focus_value());
                }
                // accLocation(pxLeft, pyTop, pcxWidth, pcyHeight, varChild)：出参按引用。
                DISPID_ACC_LOCATION => {
                    let child = self.arg_child(pdispparams);
                    let Some(rect) = self.shared.child_rect(child) else {
                        return Err(E_INVALIDARG.into());
                    };
                    write_byref_i32(param(pdispparams, 4), rect.left);
                    write_byref_i32(param(pdispparams, 3), rect.top);
                    write_byref_i32(param(pdispparams, 2), rect.right - rect.left);
                    write_byref_i32(param(pdispparams, 1), rect.bottom - rect.top);
                }
                // accHitTest(xLeft, yTop)：实参逆序，`rgvarg[0]` 是 yTop。
                DISPID_ACC_HIT_TEST => {
                    let y = param_i32(param(pdispparams, 0));
                    let x = param_i32(param(pdispparams, 1));
                    set_result(pvarresult, self.hit_value(x, y));
                }
                // accNavigate(navDir, varStart)：实参逆序，`rgvarg[0]` 是 varStart。
                DISPID_ACC_NAVIGATE => {
                    let start = param_i32(param(pdispparams, 0));
                    let navdir = param_i32(param(pdispparams, 1));
                    match (self.child, self.navigate(navdir, start)) {
                        (0, Some(child)) => set_result(pvarresult, VARIANT::from(child)),
                        _ => set_result(pvarresult, VARIANT::default()),
                    }
                }
                DISPID_ACC_SELECT => {
                    let child = self.arg_child(pdispparams);
                    if !self.valid_child(child) {
                        return Err(E_INVALIDARG.into());
                    }
                    self.dispatch(A11yCommand::Focus(child - 1));
                }
                DISPID_ACC_DO_DEFAULT_ACTION => {
                    let child = self.arg_child(pdispparams);
                    if !self.valid_child(child) {
                        return Err(E_INVALIDARG.into());
                    }
                    self.dispatch(A11yCommand::Activate(child - 1));
                }
                // 父级交给客户端按 hwnd / 结构处理。
                DISPID_ACC_PARENT => {
                    return Err(windows::core::Error::from_hresult(S_FALSE));
                }
                DISPID_PUT_ACC_NAME | DISPID_PUT_ACC_VALUE => {
                    return Err(E_NOTIMPL.into());
                }
                _ => {
                    return Err(windows::core::Error::from_hresult(DISP_E_MEMBERNOTFOUND));
                }
            }
        }
        Ok(())
    }
}

#[allow(unsafe_code)]
impl IAccessible_Impl for BarAccessible_Impl {
    fn accParent(&self) -> WinResult<IDispatch> {
        Err(E_NOTIMPL.into())
    }

    fn accChildCount(&self) -> WinResult<i32> {
        // 子对象是叶子，自身不再有子元素。
        if self.child == 0 {
            Ok(self.shared.child_count() as i32)
        } else {
            Ok(0)
        }
    }

    fn get_accChild(&self, varchild: &VARIANT) -> WinResult<IDispatch> {
        if self.child != 0 {
            return Err(E_INVALIDARG.into());
        }
        let child = child_id(varchild);
        if !self.valid_child(child) {
            return Err(E_INVALIDARG.into());
        }
        self.child_object(child).cast::<IDispatch>()
    }

    fn get_accName(&self, varchild: &VARIANT) -> WinResult<BSTR> {
        let child = self.target(varchild);
        match self.shared.child_name(child) {
            Some(name) => Ok(BSTR::from(name)),
            None => Ok(BSTR::new()),
        }
    }

    fn get_accValue(&self, _varchild: &VARIANT) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }

    fn get_accDescription(&self, _varchild: &VARIANT) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }

    fn get_accRole(&self, varchild: &VARIANT) -> WinResult<VARIANT> {
        let child = self.target(varchild);
        if child != 0 && !self.valid_child(child) {
            return Err(E_NOTIMPL.into());
        }
        Ok(variant_i32(self.role_of(child) as i32))
    }

    fn get_accState(&self, varchild: &VARIANT) -> WinResult<VARIANT> {
        Ok(variant_i32(self.state_of(self.target(varchild))? as i32))
    }

    fn get_accHelp(&self, _varchild: &VARIANT) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }

    fn get_accHelpTopic(&self, _pszhelpfile: *mut BSTR, _varchild: &VARIANT) -> WinResult<i32> {
        Ok(0)
    }

    fn get_accKeyboardShortcut(&self, _varchild: &VARIANT) -> WinResult<BSTR> {
        Ok(BSTR::new())
    }

    fn accFocus(&self) -> WinResult<VARIANT> {
        Ok(self.focus_value())
    }

    fn accSelection(&self) -> WinResult<VARIANT> {
        Ok(self.focus_value())
    }

    fn get_accDefaultAction(&self, varchild: &VARIANT) -> WinResult<BSTR> {
        if !self.valid_child(self.target(varchild)) {
            return Err(E_NOTIMPL.into());
        }
        // 默认动作文案由读屏按角色 + 名称播报，平台层不注入语言相关字符串。
        Ok(BSTR::new())
    }

    fn accSelect(&self, flagsselect: i32, varchild: &VARIANT) -> WinResult<()> {
        const SELFLAG_TAKEFOCUS: i32 = 0x1;
        if flagsselect & SELFLAG_TAKEFOCUS == 0 {
            return Err(E_NOTIMPL.into());
        }
        let child = self.target(varchild);
        if !self.valid_child(child) {
            return Err(E_NOTIMPL.into());
        }
        self.dispatch(A11yCommand::Focus(child - 1));
        Ok(())
    }

    fn accLocation(
        &self,
        pxleft: *mut i32,
        pytop: *mut i32,
        pcxwidth: *mut i32,
        pcyheight: *mut i32,
        varchild: &VARIANT,
    ) -> WinResult<()> {
        let Some(rect) = self.shared.child_rect(self.target(varchild)) else {
            return Err(E_NOTIMPL.into());
        };
        // SAFETY: MSAA 客户端保证这四个出参指针可写；契约要求全部非空。
        unsafe {
            *pxleft = rect.left;
            *pytop = rect.top;
            *pcxwidth = rect.right - rect.left;
            *pcyheight = rect.bottom - rect.top;
        }
        Ok(())
    }

    fn accNavigate(&self, navdir: i32, varstart: &VARIANT) -> WinResult<VARIANT> {
        // 叶子对象不做兄弟/子级导航，统一交给容器对象。
        if self.child != 0 {
            return Ok(VARIANT::default());
        }
        let start = child_id(varstart) as i32;
        match self.navigate(navdir, start) {
            Some(child) => Ok(variant_i32(child)),
            None => Ok(VARIANT::default()),
        }
    }

    fn accHitTest(&self, xleft: i32, ytop: i32) -> WinResult<VARIANT> {
        Ok(self.hit_value(xleft, ytop))
    }

    fn accDoDefaultAction(&self, varchild: &VARIANT) -> WinResult<()> {
        let child = self.target(varchild);
        if !self.valid_child(child) {
            return Err(E_NOTIMPL.into());
        }
        self.dispatch(A11yCommand::Activate(child - 1));
        Ok(())
    }

    fn put_accName(&self, _varchild: &VARIANT, _szname: &BSTR) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn put_accValue(&self, _varchild: &VARIANT, _szvalue: &BSTR) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }
}

#[cfg(test)]
mod tests {
    use super::{variant_i32, A11yChild, A11yCommand, A11yShared, A11ySnapshot, BarAccessible};
    use windows::core::{Interface, BSTR};
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::Accessibility::IAccessible;

    fn child(name: &str, top: i32) -> A11yChild {
        A11yChild {
            name: name.to_owned(),
            rect: RECT {
                left: 4,
                top,
                right: 44,
                bottom: top + 28,
            },
            focused: false,
            enabled: true,
            running: false,
        }
    }

    /// 子元素编号是 MSAA 口径的 1 起：第 0 号留给"对象自身"，否则读屏会把首项当容器。
    #[test]
    fn child_lookup_and_hit_use_one_based_ids() {
        let snapshot = A11ySnapshot {
            children: vec![child("时钟", 48), child("便签", 80)],
        };
        assert_eq!(snapshot.child(1).map(|c| c.name.as_str()), Some("时钟"));
        assert_eq!(snapshot.child(2).map(|c| c.name.as_str()), Some("便签"));
        assert!(snapshot.child(0).is_none());
        assert!(snapshot.child(3).is_none());
        assert_eq!(snapshot.hit(24, 60), Some(1));
        assert_eq!(snapshot.hit(24, 90), Some(2));
        // 边界：右/下边不算命中（半开区间），栏外空白点也不命中。
        assert_eq!(snapshot.hit(44, 60), None);
        assert_eq!(snapshot.hit(24, 76), None);
        assert_eq!(snapshot.hit(0, 0), None);
    }

    /// 每个槽位都必须作为**复杂子元素**（`VT_DISPATCH`）暴露：UI Automation 的 MSAA
    /// 桥接只为复杂子元素建树，只回简单编号时讲述人 / NVDA 在 UIA 里看不到任何逐项。
    #[test]
    #[allow(unsafe_code)]
    fn slots_are_exposed_as_complex_children() {
        // 取角色数值（读屏看的就是这个：43 按钮 / 0x16 工具栏）。
        fn role(accessible: &IAccessible, child: i32) -> Option<i32> {
            // SAFETY: 只调用本进程内自己的实现。
            unsafe {
                accessible
                    .get_accRole(&variant_i32(child))
                    .ok()
                    .and_then(|value| i32::try_from(&value).ok())
            }
        }

        // SAFETY: 只调用本进程内自己的 COM 实现，不涉及任何外部指针。
        unsafe {
            let shared = A11yShared::new();
            shared.publish(A11ySnapshot {
                children: vec![child("时钟", 48), child("便签", 80)],
            });
            let container: IAccessible =
                BarAccessible::new(shared.clone(), HWND(std::ptr::null_mut()), 0).into();

            assert_eq!(container.accChildCount().ok(), Some(2));
            // 容器自身是工具栏，槽位是按钮（UIA 分别映射成 ToolBar / Button）。
            assert_eq!(role(&container, 0), Some(0x16));

            // 逐项是真正的 COM 对象，而不是一个简单编号。
            let slot = container
                .get_accChild(&variant_i32(1))
                .ok()
                .and_then(|dispatch| dispatch.cast::<IAccessible>().ok());
            assert!(slot.is_some(), "槽位 1 没有返回可访问对象，UIA 桥接会丢项");
            let Some(slot) = slot else { return };
            assert_eq!(
                slot.accChildCount().ok(),
                Some(0),
                "槽位是叶子，不应再挂子元素"
            );
            assert_eq!(
                slot.get_accName(&variant_i32(0)).ok(),
                Some(BSTR::from("时钟"))
            );
            assert_eq!(role(&slot, 0), Some(43));

            // 子元素上的默认动作同样只入队，由窗口过程在 UI 线程执行。
            assert!(slot.accDoDefaultAction(&variant_i32(0)).is_ok());
            assert_eq!(shared.drain(), vec![A11yCommand::Activate(0)]);
            // 越界编号不回对象，读屏不会拿到幽灵槽位。
            assert!(container.get_accChild(&variant_i32(3)).is_err());
        }
    }
}
