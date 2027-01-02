//! 插件契约与宿主上下文。
//!
//! 这是插件生态的对外契约，改动需要遵守语义化版本。
//!
//! > **分层 ABI 见 ADR-0001**：本模块的 Rust trait 是**宿主侧内部适配器**，不是
//! > 第三方编译对接的稳定 ABI。跨边界契约按分层确定：L1 走 WASM WIT + WASI Preview 2，
//! > L2/L3 走命名管道 + JSON-RPC 2.0。本层不做动态库（`.dll`）加载。
//!
//! 约定：
//! - 插件只通过 [`PluginContext`] 与宿主交互，不直接持有任何平台句柄。
//! - 宿主通过 [`Plugin`] 适配器按层分发生命周期。

use crate::bus::AppEvent;
use crate::config::ConfigChange;
use crate::error::{Error, Result};
use std::any::Any;
use std::time::Duration;

/// 插件独立 API 版本（语义化 `MAJOR.MINOR.PATCH`），与宿主版本解耦。
///
/// 插件清单声明其所需 API 版本；宿主在不兼容时拒绝加载并给出可读提示（A1.4）。
/// 未来抽出独立 `deskmat-plugin-api` crate 时，本常量迁移到该 crate 并由其版本号承载。
pub const PLUGIN_API_VERSION: &str = "0.1.0";

/// 清单 JSON schema 的当前版本（C1.1）。
///
/// 未知 schema 版本的清单在加载时被拒绝；字段演进时递增本常量。
pub const MANIFEST_SCHEMA_VERSION: &str = "1";

/// 语义化版本（`MAJOR.MINOR.PATCH`，纯数值，不支持范围区间语法）。
///
/// core 只做最小版本解析与兼容性判断；真实插件清单里的区间串（如 `>=0.1.0`）
/// 由 shell DTO 层解析后落到 [`SemVer`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SemVer {
    /// 主版本号。
    pub major: u64,
    /// 次版本号。
    pub minor: u64,
    /// 补丁号。
    pub patch: u64,
}

impl SemVer {
    /// 解析 `MAJOR.MINOR.PATCH` 形式的版本串；含非数值或多余段时返回错误。
    pub fn parse(raw: &str) -> Result<Self> {
        let mut parts = raw.trim().split('.');
        let major = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .ok_or_else(|| Error::InvalidArgument(format!("非法语义化版本: {raw}")))?;
        let minor = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .ok_or_else(|| Error::InvalidArgument(format!("非法语义化版本: {raw}")))?;
        let patch = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .ok_or_else(|| Error::InvalidArgument(format!("非法语义化版本: {raw}")))?;
        if parts.next().is_some() {
            return Err(Error::InvalidArgument(format!("非法语义化版本: {raw}")));
        }
        Ok(Self {
            major,
            minor,
            patch,
        })
    }

    /// `self` 是要求的最低版本，判断 `host` 是否满足该要求。
    ///
    /// - `major >= 1`：主版本必须相等，且宿主版本不低于要求版本。
    /// - `major = 0`：视为 0.x 阶段，主版本均为 0，次版本不低于要求次版本。
    pub fn satisfied_by(&self, host: &SemVer) -> bool {
        if self.major == 0 {
            host.major == 0 && (host.minor, host.patch) >= (self.minor, self.patch)
        } else {
            host.major == self.major && host >= self
        }
    }
}

impl std::fmt::Display for SemVer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// 插件清单声明的宿主引擎要求（C1.3）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRequirement {
    /// 所需宿主（deskmat）版本，语义化版本下界。
    pub deskmat: String,
}

impl EngineRequirement {
    /// 用所需宿主版本串构造要求。
    pub fn new(deskmat: impl Into<String>) -> Self {
        Self {
            deskmat: deskmat.into(),
        }
    }
}

/// 插件分层形态（对应 ADR-0001 方案 D：L0~L3 混合分层）。
///
/// 不同层使用不同 ABI；宿主按 [`PluginLayer`] 路由生命周期、权限与隔离策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PluginLayer {
    /// L0 声明式：仅清单数据、无代码，宿主直接渲染（快捷方式 / 开关 / 链接）。
    Declarative,
    /// L1 逻辑插件：WASM 模块，WIT + WASI Preview 2 接口，宿主 host function 交换数据。
    Wasm,
    /// L2 面板插件：WebView2 承载 HTML/JS，进程内 JSON-RPC 通信。
    Panel,
    /// L3 原生应用：独立可执行文件，命名管道 + JSON-RPC 2.0 通信，可拥有自有窗口。
    NativeProcess,
}

impl PluginLayer {
    /// 当前宿主经适配器工厂装配代码实例的层：仅 L1 WASM。
    ///
    /// 其余层不由本工厂构造：L0 为纯数据、L2/L3 预留各自进程 IPC ABI。
    pub fn is_code_adapter(self) -> bool {
        matches!(self, PluginLayer::Wasm)
    }

    /// 纯数据层：无代码、不由适配器装配，由宿主直接渲染清单（快捷方式 / 开关 / 链接）。
    pub fn is_declarative(self) -> bool {
        matches!(self, PluginLayer::Declarative)
    }

    /// 预留进程 IPC 层：L2 面板 / L3 原生应用，待各自 ABI（命名管道 + JSON-RPC 2.0）接线。
    pub fn is_reserved_ipc(self) -> bool {
        matches!(self, PluginLayer::Panel | PluginLayer::NativeProcess)
    }
}

/// 插件清单中声明的图标预览方式。
///
/// 标记 `#[non_exhaustive]`：预览形态还会扩展（例如富媒体卡片）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PreviewKind {
    /// 无预览。
    None,
    /// 宿主渲染的按钮组。
    Buttons,
    /// 实时窗口缩略图。
    Live,
}

/// 插件清单。**图标存在与否完全由清单决定，插件代码未激活时图标也应可见。**
///
/// 标记 `#[non_exhaustive]`：后续字段还会随 schema 演进补充。
/// 插件作者用 [`Manifest::new`] 加链式方法构造，不要写字面量。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Manifest {
    /// 插件唯一标识。
    pub id: String,
    /// 显示名称。
    pub display_name: String,
    /// 版本号。
    pub version: String,
    /// 图标资源路径（相对于插件根目录）。
    pub icon: String,
    /// 悬停预览方式。
    pub preview: PreviewKind,
    /// 声明的能力（权限）。
    pub capabilities: Vec<String>,
    /// 插件分层形态（L0~L3），决定其 ABI 与隔离策略。
    pub kind: PluginLayer,
    /// 清单 schema 版本（C1.1），未知版本被拒绝。
    pub manifest_version: String,
    /// 宿主引擎版本要求（C1.3）。
    pub engines: EngineRequirement,
    /// 周期任务间隔；`None` 表示不注册周期任务。宿主在激活后据此向调度器注册，
    /// 到点定向触发 [`Plugin::on_tick`]，停用即取消。
    pub poll_interval: Option<Duration>,
}

impl Manifest {
    /// 构造清单，分层默认 [`PluginLayer::Wasm`]（L1），预览方式默认
    /// [`PreviewKind::None`]、能力列表为空。
    pub fn new(
        id: impl Into<String>,
        display_name: impl Into<String>,
        version: impl Into<String>,
        icon: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            display_name: display_name.into(),
            version: version.into(),
            icon: icon.into(),
            preview: PreviewKind::None,
            capabilities: Vec::new(),
            kind: PluginLayer::Wasm,
            manifest_version: MANIFEST_SCHEMA_VERSION.to_string(),
            engines: EngineRequirement::new(PLUGIN_API_VERSION),
            poll_interval: None,
        }
    }

    /// 设置清单 schema 版本（C1.1）。
    pub fn with_manifest_version(mut self, version: impl Into<String>) -> Self {
        self.manifest_version = version.into();
        self
    }

    /// 设置宿主引擎版本要求（C1.3）。
    pub fn with_engines(mut self, engines: EngineRequirement) -> Self {
        self.engines = engines;
        self
    }

    /// 设置周期任务间隔；传 `None` 表示不注册周期任务。
    pub fn with_poll_interval(mut self, interval: Option<Duration>) -> Self {
        self.poll_interval = interval;
        self
    }

    /// 设置悬停预览方式。
    pub fn with_preview(mut self, preview: PreviewKind) -> Self {
        self.preview = preview;
        self
    }

    /// 设置声明的能力列表。
    pub fn with_capabilities(mut self, capabilities: Vec<String>) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// 设置插件分层形态（L0~L3）。
    pub fn with_kind(mut self, kind: PluginLayer) -> Self {
        self.kind = kind;
        self
    }

    /// 按当前宿主版本校验清单（C1.1 / C1.2 / C1.3）。
    ///
    /// 纯决策：不接触 IO 与序列化。`host` 为当前宿主版本；返回的 [`ManifestCheck`]
    /// 汇总全部问题，调用方据此决定是否拒绝加载，并把 `issues` 透出给安装方。
    pub fn validate(&self, host: &SemVer) -> ManifestCheck {
        let mut issues = Vec::new();

        if self.id.trim().is_empty() {
            issues.push("缺少必填字段: id".to_string());
        }
        if self.display_name.trim().is_empty() {
            issues.push("缺少必填字段: display_name".to_string());
        }
        if SemVer::parse(&self.version).is_err() {
            issues.push(format!("字段 version 非法语义化版本: {}", self.version));
        }
        if self.manifest_version != MANIFEST_SCHEMA_VERSION {
            issues.push(format!(
                "未知清单 schema 版本: {}（当前支持 {MANIFEST_SCHEMA_VERSION}）",
                self.manifest_version
            ));
        }

        match SemVer::parse(&self.engines.deskmat) {
            Ok(requirement) => {
                if !requirement.satisfied_by(host) {
                    issues.push(format!(
                        "宿主版本 {host} 不满足 engines.deskmat 要求 {}",
                        self.engines.deskmat
                    ));
                }
            }
            Err(e) => issues.push(format!("engines.deskmat 非法: {e}")),
        }

        ManifestCheck {
            accepted: issues.is_empty(),
            issues,
        }
    }
}

/// 清单校验结果（纯决策，不接触 IO / 序列化）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestCheck {
    /// 是否可被接受加载。
    pub accepted: bool,
    /// 全部问题（缺失字段 / 非法版本 / 未知 schema / 版本不兼容），按检查顺序。
    pub issues: Vec<String>,
}

/// 插件与宿主的兼容状态（C7.2）。
///
/// 展示层据此决定入口是正常可点击还是降级为禁用态；core 只产出状态与原因，不渲染界面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CompatibilityStatus {
    /// 清单合法且宿主满足版本要求，可正常加载显示。
    Compatible,
    /// 宿主版本低于插件 `engines.deskmat` 要求，降级为禁用态。
    HostTooOld,
    /// 清单非法（缺字段 / 版本非法 / schema 未知等），降级为禁用态。
    ManifestInvalid,
}

impl CompatibilityStatus {
    /// 稳定小写名称（用于日志与状态记录）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Compatible => "compatible",
            Self::HostTooOld => "host_too_old",
            Self::ManifestInvalid => "manifest_invalid",
        }
    }

    /// 是否可正常启用；`false` 时入口应降级为禁用态，而非消失。
    pub fn usable(self) -> bool {
        matches!(self, Self::Compatible)
    }

    /// 面向用户的简短原因说明（可读文案；具体问题明细见 [`ManifestCheck::issues`]）。
    pub fn reason(self) -> &'static str {
        match self {
            Self::Compatible => "兼容",
            Self::HostTooOld => "宿主版本过低，建议升级宿主",
            Self::ManifestInvalid => "清单非法或不兼容",
        }
    }
}

/// 判定清单与当前宿主的兼容状态（C7.2）。
///
/// 纯决策：不接触 IO 与序列化。`host` 为当前宿主 API 版本；清单完全通过校验为
/// [`CompatibilityStatus::Compatible`]；版本不满足要求判为
/// [`CompatibilityStatus::HostTooOld`]；其余清单问题判为 [`CompatibilityStatus::ManifestInvalid`]。
pub fn compatibility(host: &SemVer, manifest: &Manifest) -> CompatibilityStatus {
    let check = manifest.validate(host);
    if check.accepted {
        return CompatibilityStatus::Compatible;
    }
    match SemVer::parse(&manifest.engines.deskmat) {
        Ok(requirement) if !requirement.satisfied_by(host) => CompatibilityStatus::HostTooOld,
        _ => CompatibilityStatus::ManifestInvalid,
    }
}

/// 单个插件来源的定位标识（清单尚未解析时也能指出是哪个目录 / 文件）。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct PluginSource {
    /// 来源标识：扫描时确定的相对目录名或文件名。
    pub label: String,
}

impl PluginSource {
    /// 用来源标识构造。
    pub fn new(label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
        }
    }
}

/// 单插件加载失败记录（C6.2）。
///
/// 纯决策定位字段：来源、可解析出的插件 id（清单非法或缺 id 时为 `None`）、问题明细。
/// 隔离执行（单个失败不拖垮其余插件）由运行时接线；本结构不接触 IO 与序列化。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LoadFailure {
    /// 失败来源（目录名 / 文件名）。
    pub source: String,
    /// 清单解析出的插件 id；清单缺 id 时为 `None`。
    pub plugin_id: Option<String>,
    /// 问题明细（字段 + 原因），来自清单校验或加载错误。
    pub issues: Vec<String>,
}

impl LoadFailure {
    /// 构造一条加载失败记录。
    pub fn new(source: impl Into<String>, plugin_id: Option<String>, issues: Vec<String>) -> Self {
        Self {
            source: source.into(),
            plugin_id,
            issues,
        }
    }
}

/// 单插件加载结果（C6.1 批量隔离决策）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LoadOutcome {
    /// 加载成功，携带清单。
    Loaded(Manifest),
    /// 加载失败，携带定位记录。
    Failed(LoadFailure),
}

/// 一批插件加载结果汇总（C6.1）：成功与失败分开归集，单个失败不中断批次。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct LoadReport {
    /// 加载成功的插件清单。
    pub loaded: Vec<Manifest>,
    /// 加载失败的定位记录。
    pub failed: Vec<LoadFailure>,
}

impl LoadReport {
    /// 空汇总。
    pub fn new() -> Self {
        Self::default()
    }

    /// 追加一条结果：失败计入 `failed`，成功计入 `loaded`，不中断批次。
    pub fn push(&mut self, outcome: LoadOutcome) {
        match outcome {
            LoadOutcome::Loaded(manifest) => self.loaded.push(manifest),
            LoadOutcome::Failed(failure) => self.failed.push(failure),
        }
    }

    /// 成功条目数。
    pub fn loaded_count(&self) -> usize {
        self.loaded.len()
    }

    /// 失败条目数。
    pub fn failed_count(&self) -> usize {
        self.failed.len()
    }

    /// 本批次是否存在失败；存在失败也允许其余插件进入运行（C6.1）。
    pub fn has_failures(&self) -> bool {
        !self.failed.is_empty()
    }
}

/// 宿主提供给插件的上下文。
///
/// 插件想影响任务栏图标状态，只能通过这里的方法，不能自己画。
pub trait PluginContext: Send {
    /// 设置图标徽标数字；传 `None` 清除。
    fn set_badge(&mut self, count: Option<u32>);

    /// 设置图标进度；传 `None` 清除，传 `Some(-1.0)` 表示不确定态。
    fn set_progress(&mut self, progress: Option<f32>);

    /// 设置悬停预览的按钮组。
    fn set_preview_actions(&mut self, actions: Vec<String>);

    /// 发送一条系统通知。
    ///
    /// 兼容口径：本方法没有失败回报（WASM guest 侧也无法拿到返回值），一律委托给
    /// [`Self::notify_result`] 并丢弃结果；需要知道「到底弹没弹出去、是不是被拒了」的
    /// 调用方（Rust 侧插件、编排层夹具）直接用 `notify_result`。
    fn notify(&mut self, title: &str, body: &str) {
        let _ = self.notify_result(title, body);
    }

    /// 发送一条系统通知并回报失败原因。
    ///
    /// 失败口径（按优先级）：
    /// - 未授予 `notify` 能力 → [`Error::PermissionDenied`]；
    /// - 内容非法（标题清洗后为空）→ [`Error::InvalidArgument`]；
    /// - 平台不支持 / 托盘未就绪 → [`Error::Unsupported`] / [`Error::InvalidState`]。
    ///
    /// 默认实现按「本上下文未接入通知」返回 `Unsupported`，不会静默成功。
    fn notify_result(&mut self, title: &str, body: &str) -> Result<()> {
        let _ = (title, body);
        Err(Error::Unsupported("插件上下文未接入系统通知".into()))
    }

    /// 请求一项能力，返回是否已授予。
    fn request_capability(&mut self, name: &str) -> bool;

    /// 读写插件私有数据。
    fn storage(&mut self) -> &mut dyn PluginStorage;
}

/// 插件私有存储。
pub trait PluginStorage: Send {
    /// 读取字符串。
    fn get(&self, key: &str) -> Option<String>;

    /// 写入字符串。
    fn set(&mut self, key: &str, value: &str);

    /// 删除。
    fn remove(&mut self, key: &str);
}

/// 单插件存储配额上限（D5.2）：50 MiB。
///
/// 物理目录隔离由 shell/IO 层保证；core 只固定配额数值与写入判定。
pub const STORAGE_QUOTA_BYTES: u64 = 50 * 1024 * 1024;

/// 存储写入决策（D5.2，纯决策）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StorageWriteDecision {
    /// 在配额内，允许写入。
    Allowed,
    /// 超出配额，写入应被拒绝并提示。
    QuotaExceeded,
}

impl StorageWriteDecision {
    /// 是否允许本次写入。
    pub fn allowed(self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// 按当前已用字节与待写入字节判定是否在配额内（纯决策，不接触 IO）。
///
/// `current` 为当前已用字节，`incoming` 为本次新增字节，`quota` 为配额上限；
/// 加法溢出或总量超过配额均判为 [`StorageWriteDecision::QuotaExceeded`]。
pub fn check_storage_quota(current: u64, incoming: u64, quota: u64) -> StorageWriteDecision {
    match current.checked_add(incoming) {
        Some(total) if total <= quota => StorageWriteDecision::Allowed,
        _ => StorageWriteDecision::QuotaExceeded,
    }
}

/// 插件私有存储的命名空间（D5.1 决策层）。
///
/// 同一插件的键都归在自己的命名空间下；跨插件键名在命名层不相交。物理目录隔离与
/// 读取限制由 shell/IO 层强制，core 只给出命名隔离规则；键内的路径穿越字符（如 `..`）
/// 由 IO 层在落盘前过滤。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct StorageNamespace {
    /// 归属插件的唯一标识（清单 `id`）。
    pub plugin_id: String,
}

impl StorageNamespace {
    /// 用插件标识构造命名空间。
    pub fn new(plugin_id: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
        }
    }

    /// 把私有键加上插件命名空间前缀，形成存储层的完整键。
    pub fn scoped_key(&self, key: &str) -> String {
        format!("{}/{}", self.plugin_id, key)
    }

    /// 判断另一命名空间是否与本命名空间不同（跨插件隔离的命名层前提）。
    pub fn is_distinct(&self, other: &StorageNamespace) -> bool {
        self.plugin_id != other.plugin_id
    }
}

/// 生命周期钩子名（C3.1）。
///
/// 执行层用 [`PluginHook::as_str`] 在日志 / 失败记录中标注当前回调的是哪一个钩子；
/// core 只固定枚举与命名，钩子的调度与超时中断由运行时执行层接线。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PluginHook {
    /// 激活。
    Activate,
    /// 停用。
    Deactivate,
    /// 进入后台 / 挂起。
    OnSuspend,
    /// 从后台 / 挂起恢复。
    OnResume,
    /// 配置项变更。
    OnConfigChanged,
    /// 主题切换。
    OnThemeChanged,
    /// 周期任务到点。
    OnTick,
    /// 收到事件。
    OnEvent,
}

impl PluginHook {
    /// 钩子的稳定小写名称（用于日志与失败记录，不随展示文案改动）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Activate => "activate",
            Self::Deactivate => "deactivate",
            Self::OnSuspend => "on_suspend",
            Self::OnResume => "on_resume",
            Self::OnConfigChanged => "on_config_changed",
            Self::OnThemeChanged => "on_theme_changed",
            Self::OnTick => "on_tick",
            Self::OnEvent => "on_event",
        }
    }
}

/// 单个生命周期钩子的执行超时上限（C3.2）。
///
/// 决策值：5 秒。计时、中断与超时后的兜底由运行时执行层实现；core 不派生线程、不做等待。
pub const HOOK_TIMEOUT: Duration = Duration::from_secs(5);

/// 钩子失败的归类（C3.3 观测维度）。
///
/// 把 core 统一 [`Error`] 变体收敛为有限稳定类别，供日志 / 告警按类别聚合；纯决策枚举，
/// 不携带 wasmtime 等引擎类型。归类口径对齐 ADR-0007：方向① guest 故障归 [`Self::Plugin`]，
/// 卡死 / 中断归 [`Self::Timeout`]。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum HookFailureCategory {
    /// 超时：燃料耗尽 / epoch 中断，对端线程或实例卡死。
    Timeout,
    /// 插件自身故障：guest 陷阱 / 未捕获异常 / 越界访问。
    Plugin,
    /// 状态非法：上下文未装配 / 实例处于错误状态。
    InvalidState,
    /// 权限不足：未声明能力或被用户拒绝。
    PermissionDenied,
    /// 入参非法。
    InvalidArgument,
    /// 其余未能细分的错误类别。
    Other,
}

impl HookFailureCategory {
    /// 把 core 统一错误变体映射为失败类别；未单列的变体归入 [`Self::Other`]。
    pub fn from_error(err: &Error) -> Self {
        match err {
            Error::Timeout(_) => Self::Timeout,
            Error::Plugin(_) => Self::Plugin,
            Error::InvalidState(_) => Self::InvalidState,
            Error::PermissionDenied(_) => Self::PermissionDenied,
            Error::InvalidArgument(_) => Self::InvalidArgument,
            _ => Self::Other,
        }
    }

    /// 类别的稳定小写名称（日志 / 告警字段用，不随展示文案改动）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Plugin => "plugin",
            Self::InvalidState => "invalid_state",
            Self::PermissionDenied => "permission_denied",
            Self::InvalidArgument => "invalid_argument",
            Self::Other => "other",
        }
    }
}

/// 钩子失败记录（C3.3）。
///
/// 纯决策：只携带定位所需字段——插件 id、钩子名、失败类别、错误内容。执行层把本记录
/// 落到结构化日志；本结构不接触 IO 与序列化。耗时观测走日志埋点，不进本结构（既有决策）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct HookFailure {
    /// 出错插件的唯一标识（对应清单 `id`）。
    pub plugin_id: String,
    /// 出错的生命周期钩子。
    pub hook: PluginHook,
    /// 失败归类（由 core [`Error`] 变体映射，便于日志 / 告警按类别聚合）。
    pub category: HookFailureCategory,
    /// 错误内容（已转成可读字符串）。
    pub error: String,
}

impl HookFailure {
    /// 构造一条钩子失败记录；类别默认为 [`HookFailureCategory::Other`]（向后兼容入口）。
    pub fn new(plugin_id: impl Into<String>, hook: PluginHook, error: impl Into<String>) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            hook,
            category: HookFailureCategory::Other,
            error: error.into(),
        }
    }

    /// 由 core 统一错误构造失败记录：类别按 [`HookFailureCategory::from_error`] 映射，
    /// 同时保留可读错误串。注册表归集点优先使用本入口以携带失败类别。
    pub fn from_error(plugin_id: impl Into<String>, hook: PluginHook, err: &Error) -> Self {
        Self {
            plugin_id: plugin_id.into(),
            hook,
            category: HookFailureCategory::from_error(err),
            error: err.to_string(),
        }
    }
}

/// 宿主侧插件适配器（内部生命周期接口，非第三方稳定 ABI）。
///
/// 宿主按清单 [`Manifest::kind`] 把生命周期分发到对应层的运行时适配器：L1 转发到
/// WASM 实例，L2/L3 转发到 IPC 客户端。第三方不直接实现本 trait 对接宿主，跨层契约
/// 见 ADR-0001。
pub trait Plugin: Send {
    /// 返回清单。
    fn manifest(&self) -> &Manifest;

    /// 激活。宿主保证在调用前已授予清单中声明的能力。
    fn activate(&mut self, ctx: &mut dyn PluginContext) -> Result<()>;

    /// 停用。宿主保证之后不再调用 [`Plugin::activate`] 以外的任何方法。
    fn deactivate(&mut self) -> Result<()>;

    /// 装配层把按插件持有的 owned 上下文转发器装入适配器（ADR-0006 挂载接缝）。
    ///
    /// 默认空实现：非 WASM 层适配器暂不经此接缝；WASM 适配器覆盖以把转发器装入实例 Store。
    /// 该接缝与 [`Plugin::activate`] 的借用参数并存——trait 签名收敛（去掉借用参数，或让转发器
    /// 与借用参数指向同一实例）待装配层 owned 上下文就位后再决策，见 ADR-0006 §5。
    fn attach_context(&mut self, _context: Box<dyn PluginContext>) {}

    /// 收到来自宿主或其他插件的类型化事件（A3.1 事件目录）。
    ///
    /// 默认空实现；适配器按 [`AppEvent`] 变体分发。跨边界（WASM / L2 / L3）的事件名与
    /// 负载编码由各适配器负责，core 只在内部边界传纯 Rust 数据模型（A3.2）。
    fn on_app_event(&mut self, _event: &AppEvent) -> Result<()> {
        Ok(())
    }

    /// 进入后台 / 挂起（宿主窗口被隐藏或失焦前调用）。默认空实现。
    fn on_suspend(&mut self) -> Result<()> {
        Ok(())
    }

    /// 从后台 / 挂起恢复。默认空实现。
    fn on_resume(&mut self) -> Result<()> {
        Ok(())
    }

    /// 配置项发生变更。默认空实现。
    fn on_config_changed(&mut self, _change: &ConfigChange) -> Result<()> {
        Ok(())
    }

    /// 主题发生切换。默认空实现。
    fn on_theme_changed(&mut self) -> Result<()> {
        Ok(())
    }

    /// 周期任务到点触发；宿主按清单 [`Manifest::poll_interval`] 定向调用。默认空实现。
    fn on_tick(&mut self) -> Result<()> {
        Ok(())
    }

    /// 供宿主向下转型获取具体类型（可选能力）。
    fn as_any(&mut self) -> &mut dyn Any;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_defaults_to_wasm_layer() {
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png");
        assert_eq!(manifest.kind, PluginLayer::Wasm);
    }

    #[test]
    fn with_kind_overrides_layer() {
        let manifest = Manifest::new("browser", "浏览器", "1.0.0", "icon.png")
            .with_kind(PluginLayer::NativeProcess);
        assert_eq!(manifest.kind, PluginLayer::NativeProcess);
    }

    #[test]
    fn layer_mount_classification_is_mutually_exclusive() {
        assert!(PluginLayer::Wasm.is_code_adapter());
        assert!(!PluginLayer::Wasm.is_declarative());
        assert!(!PluginLayer::Wasm.is_reserved_ipc());

        assert!(PluginLayer::Declarative.is_declarative());
        assert!(!PluginLayer::Declarative.is_code_adapter());
        assert!(!PluginLayer::Declarative.is_reserved_ipc());

        for layer in [PluginLayer::Panel, PluginLayer::NativeProcess] {
            assert!(layer.is_reserved_ipc());
            assert!(!layer.is_code_adapter());
            assert!(!layer.is_declarative());
        }
    }

    #[test]
    fn plugin_api_version_is_semver() {
        let parts: Vec<&str> = PLUGIN_API_VERSION.split('.').collect();
        assert_eq!(parts.len(), 3, "API 版本应为 MAJOR.MINOR.PATCH");
        assert!(parts.iter().all(|p| p.chars().all(|c| c.is_ascii_digit())));
    }

    fn host_0_1_0() -> SemVer {
        match SemVer::parse("0.1.0") {
            Ok(v) => v,
            Err(_) => SemVer {
                major: 0,
                minor: 1,
                patch: 0,
            },
        }
    }

    #[test]
    fn valid_manifest_is_accepted() {
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png");
        let check = manifest.validate(&host_0_1_0());
        assert!(check.accepted, "清单应被接受: {:?}", check.issues);
        assert!(check.issues.is_empty());
    }

    #[test]
    fn missing_required_fields_are_reported() {
        let manifest = Manifest::new("   ", "  ", "1.0.0", "icon.png");
        let check = manifest.validate(&host_0_1_0());
        assert!(!check.accepted);
        assert!(check.issues.iter().any(|i| i.contains("id")));
        assert!(check.issues.iter().any(|i| i.contains("display_name")));
    }

    #[test]
    fn unknown_schema_version_is_rejected() {
        let manifest = Manifest::new("c", "C", "1.0.0", "icon.png").with_manifest_version("99");
        let check = manifest.validate(&host_0_1_0());
        assert!(!check.accepted);
        assert!(
            check.issues.iter().any(|i| i.contains("schema 版本")),
            "问题应指明未知 schema 版本: {:?}",
            check.issues
        );
    }

    #[test]
    fn incompatible_engine_is_rejected_with_both_versions() {
        let manifest = Manifest::new("c", "C", "1.0.0", "icon.png")
            .with_engines(EngineRequirement::new("0.2.0"));
        let check = manifest.validate(&host_0_1_0());
        assert!(!check.accepted);
        let message = check.issues.join("; ");
        assert!(message.contains("0.1.0"), "错误应包含宿主版本: {message}");
        assert!(message.contains("0.2.0"), "错误应包含要求版本: {message}");
    }

    #[test]
    fn semver_order_and_compatibility() {
        let required = SemVer {
            major: 1,
            minor: 2,
            patch: 0,
        };
        let newer = match SemVer::parse("1.3.0") {
            Ok(v) => v,
            Err(_) => return,
        };
        let older = match SemVer::parse("1.1.9") {
            Ok(v) => v,
            Err(_) => return,
        };
        assert!(required.satisfied_by(&newer));
        assert!(!required.satisfied_by(&older));
        assert!(SemVer::parse("1.2").is_err(), "缺少补丁号应为非法");
    }

    #[test]
    fn semver_parse_rejects_invalid_inputs() {
        let invalid = ["", "1.2.x", "1.x.0", "x.2.0", "1.2.3.4", "1.2.", ".."];
        for raw in invalid {
            assert!(SemVer::parse(raw).is_err(), "版本串 {raw:?} 应为非法");
        }

        let parsed = SemVer::parse("2.10.3");
        let version = match parsed {
            Ok(v) => v,
            Err(_) => return,
        };
        assert_eq!((version.major, version.minor, version.patch), (2, 10, 3));
    }

    #[test]
    fn semver_zero_major_requires_minor_patch_order() {
        // 0.x 阶段：主版本必须同为 0，次版本/补丁不低于要求。
        let required = SemVer {
            major: 0,
            minor: 2,
            patch: 0,
        };
        let same = SemVer {
            major: 0,
            minor: 2,
            patch: 1,
        };
        let older_minor = SemVer {
            major: 0,
            minor: 1,
            patch: 9,
        };
        let other_major = SemVer {
            major: 1,
            minor: 0,
            patch: 0,
        };

        assert!(required.satisfied_by(&same));
        assert!(!required.satisfied_by(&older_minor));
        assert!(!required.satisfied_by(&other_major));
    }

    #[test]
    fn hook_names_are_stable_strings() {
        assert_eq!(PluginHook::Activate.as_str(), "activate");
        assert_eq!(PluginHook::OnSuspend.as_str(), "on_suspend");
        assert_eq!(PluginHook::OnResume.as_str(), "on_resume");
        assert_eq!(PluginHook::OnConfigChanged.as_str(), "on_config_changed");
        assert_eq!(PluginHook::OnThemeChanged.as_str(), "on_theme_changed");
    }

    #[test]
    fn hook_timeout_is_five_seconds() {
        assert_eq!(HOOK_TIMEOUT, Duration::from_secs(5));
    }

    #[test]
    fn hook_failure_carries_locator_fields() {
        let failure = HookFailure::new("clock", PluginHook::OnResume, "deadlock");
        assert_eq!(failure.plugin_id, "clock");
        assert_eq!(failure.hook, PluginHook::OnResume);
        assert_eq!(failure.error, "deadlock");
    }

    #[test]
    fn hook_failure_category_maps_error_variants() {
        let cases = [
            (Error::Timeout("t".into()), HookFailureCategory::Timeout),
            (Error::Plugin("p".into()), HookFailureCategory::Plugin),
            (
                Error::InvalidState("s".into()),
                HookFailureCategory::InvalidState,
            ),
            (
                Error::PermissionDenied("d".into()),
                HookFailureCategory::PermissionDenied,
            ),
            (
                Error::InvalidArgument("a".into()),
                HookFailureCategory::InvalidArgument,
            ),
            (Error::Config("c".into()), HookFailureCategory::Other),
        ];
        for (err, expected) in cases {
            assert_eq!(HookFailureCategory::from_error(&err), expected);
        }
    }

    #[test]
    fn hook_failure_from_error_carries_category_and_message() {
        let failure =
            HookFailure::from_error("clock", PluginHook::OnEvent, &Error::Plugin("trap".into()));
        assert_eq!(failure.plugin_id, "clock");
        assert_eq!(failure.hook, PluginHook::OnEvent);
        assert_eq!(failure.category, HookFailureCategory::Plugin);
        assert!(failure.error.contains("trap"));

        // 向后兼容入口默认 Other 类别。
        let legacy = HookFailure::new("clock", PluginHook::OnResume, "deadlock");
        assert_eq!(legacy.category, HookFailureCategory::Other);
    }

    #[test]
    fn compatible_manifest_is_usable() {
        let host = host_0_1_0();
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png");
        let status = compatibility(&host, &manifest);
        assert_eq!(status, CompatibilityStatus::Compatible);
        assert!(status.usable());
    }

    #[test]
    fn too_old_host_is_degraded_not_hidden() {
        let host = host_0_1_0();
        let manifest = Manifest::new("clock", "时钟", "1.0.0", "icon.png")
            .with_engines(EngineRequirement::new("0.2.0"));
        let status = compatibility(&host, &manifest);
        assert_eq!(status, CompatibilityStatus::HostTooOld);
        assert!(!status.usable());
        assert!(!status.reason().is_empty());
    }

    #[test]
    fn invalid_manifest_is_degraded_not_hidden() {
        let host = host_0_1_0();
        let manifest = Manifest::new("   ", "  ", "1.0.0", "icon.png");
        let status = compatibility(&host, &manifest);
        assert_eq!(status, CompatibilityStatus::ManifestInvalid);
        assert!(!status.usable());
    }

    #[test]
    fn quota_allows_when_within_limit() {
        let decision = check_storage_quota(40 * 1024 * 1024, 5 * 1024 * 1024, STORAGE_QUOTA_BYTES);
        assert_eq!(decision, StorageWriteDecision::Allowed);
        assert!(decision.allowed());
    }

    #[test]
    fn quota_rejects_when_over_limit() {
        let decision = check_storage_quota(49 * 1024 * 1024, 2 * 1024 * 1024, STORAGE_QUOTA_BYTES);
        assert_eq!(decision, StorageWriteDecision::QuotaExceeded);
        assert!(!decision.allowed());
    }

    #[test]
    fn quota_rejects_on_overflow() {
        let decision = check_storage_quota(u64::MAX, 1, STORAGE_QUOTA_BYTES);
        assert_eq!(decision, StorageWriteDecision::QuotaExceeded);
    }

    #[test]
    fn namespace_scopes_keys_per_plugin() {
        let clock = StorageNamespace::new("clock");
        let weather = StorageNamespace::new("weather");
        assert_eq!(clock.scoped_key("city"), "clock/city");
        assert!(clock.is_distinct(&weather));
        assert!(!clock.is_distinct(&clock));
        assert_ne!(clock.scoped_key("data"), weather.scoped_key("data"));
    }

    #[test]
    fn load_report_separates_success_and_failure_without_abort() {
        let ok = Manifest::new("clock", "时钟", "1.0.0", "icon.png");
        let failure = LoadFailure::new("weather-dir", None, vec!["缺少必填字段: id".to_string()]);
        let mut report = LoadReport::new();
        report.push(LoadOutcome::Loaded(ok));
        report.push(LoadOutcome::Failed(failure));

        assert_eq!(report.loaded_count(), 1);
        assert_eq!(report.failed_count(), 1);
        assert!(report.has_failures());
        assert_eq!(report.failed[0].source, "weather-dir");
        assert_eq!(report.failed[0].plugin_id, None);
        assert!(report.failed[0].issues.iter().any(|i| i.contains("id")));
    }

    #[test]
    fn empty_report_has_no_failures() {
        let report = LoadReport::new();
        assert!(!report.has_failures());
        assert_eq!(report.loaded_count(), 0);
        assert_eq!(report.failed_count(), 0);
    }
}
