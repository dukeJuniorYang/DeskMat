# 更新日志

本项目遵循 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/) 与
[语义化版本](https://semver.org/lang/zh-CN/)。变更条目分类见 `docs/governance.md`。

## 未发布

### 工程化

- 补齐仓库元文件：`LICENSE`（源码可见、保留所有权利的专有许可）、`CONTRIBUTING.md` 贡献指南（含贡献者授权条款）、`.github/SECURITY.md` 安全策略、`.github/dependabot.yml`（cargo 与 github-actions 每周依赖更新）。
- README 显式列出 GitHub 主远端与 Gitee 镜像双端地址；CODEOWNERS owner 统一为 GitHub 可解析账号。
- 补齐 `NOTICE.md`：由 Cargo.lock 生成第三方组件许可证归属清单，README 许可段指向该文件。

### 新增

- **core / shell / plugin-wasm（插件周期任务通路 · F6.1/F6.2）**：Manifest 新增 `poll_interval: Option<Duration>` 静态间隔声明，清单 `pollInterval`（毫秒）解析，零间隔拒绝；core 新增 `AppEvent::PluginTicked` 定向事件、`PluginHook::OnTick` 与 `Plugin::on_tick` 默认空实现。shell 激活后按清单间隔经 `Scheduler` 注册周期任务，闭包只经总线定向发布 `PluginTicked`（调度线程不触碰 WASM 实例 / 注册表，复用既有总线投递链路），条目归集 `TaskId`，停用 / 退出批量取消；注册表 `dispatch_event` 定向派发 `on_tick` 并归集失败。wasm core-module 可选导出与组件 WIT `on-tick` 两路转发到 guest，6 个 l1 guest fixture 同步重建。
- **core / shell（分层路由接缝 · S2.6）**：core `PluginLayer` 补纯决策分层判定 `is_code_adapter`（L1 WASM）/ `is_declarative`（L0 纯数据）/ `is_reserved_ipc`（L2/L3 进程 IPC），四层互斥单测覆盖。shell 启动装配按层分流：L1 WASM 经工厂实例化挂载，L0 声明式清单与 L2/L3 预留层不构造适配器、清单合法不计失败；`WasmAdapterFactory` 在运行时识别前对非代码层返回 `Unsupported`。L0 宿主渲染口径、L2 命名管道 + JSON-RPC 2.0 / WebView2 面板、L3 外部进程接入后置，见 ADR-0001 §5/§11。
- **shell（双插件私有存储隔离复测 · D5.1）**：经注册表装配链路复核双插件私有存储物理隔离——`from_report` 双清单各自为命名空间目录落盘真实 `FilePluginStorage`，上下文随 `attach_context` 交给适配器；端到端用例让 clock / weather 两插件写同名键 `city`、不同值，断言上下文级、注册表诊断存储、磁盘专属目录三级互不可见（跨目录不出现对方内容）。既有命名空间 API 隔离、目录落位、穿越键拒绝、配额拒绝（D5.2）与卸载清理（D5.3）单测保持不变；runtime 实例级状态隔离由既有 host_calls 隔离测试与 storage 转发单测覆盖。
- **plugin-wasm（钩子墙钟看门狗）**：每次 guest 钩子调用旁派生短期看门狗线程，按 `RuntimeLimits.hook_timeout`（对齐 core `HOOK_TIMEOUT` 5s）墙钟预算等待；到期自动推进引擎 epoch，把卡死实例在下一个检查点中断为 `Trap::Interrupt`，由 `classify_call` 归类超时。core-module 与组件模型两条运行时路径均已接入；看门狗 RAII guard 在钩子返回后取消线程并 join。补看门狗取消不触发 / 超时触发组件单测，以及死循环 guest 被看门狗自动中断归类超时的端到端用例。当前注册表串行派发，同引擎同时仅一个实例在跑；并发派发（F3）需改每实例独立引擎或按 Store 中断通路。
- **shell（周期任务调度器）**：落地 core `Scheduler` 端口的真实实现 `ThreadScheduler`——单一定时器线程 + mpsc 命令通道，register/cancel 经命令投递，到点串行触发；接入 App 生命周期（build 构造、Drop 关闭线程），预留 `scheduler_mut()` 供插件激活注册 / 停用取消接线。覆盖 core `scheduler_contract`，并补周期重复触发、取消后停止、多任务独立计数、零间隔拒绝单测。调度闭包在调度线程执行，落界面须经 `UiDispatcher` 回投 UI 线程；插件侧激活/停用联动随适配器接线。
- **core（后台回收决策下沉）**：`BackgroundCloseReport` 补纯构造函数 `from_records(records)`，由记录中 `Abandoned` 结果统一推导 `abandoned` 清单与 `succeeded` 标志；`BackgroundState` 补 `is_terminal()` 终态判定（`Joined`/`Abandoned`）。shell 真实注册表与 core 替身复用同一推导口径，不再各自实现；补空记录 / Completed/Cancelled / 仅 Abandoned / 终态判定 4 组纯函数断言。线程派生与超时强制中断仍归平台层 / F3，core 不引入线程、句柄或强断。core 155 项单测与全量 gate 通过，core API 基线 1092 符号。
- **plugin-wasm（类型桥接真实 guest 探针）**：新增独立 fixture `tests/fixtures/guest-bridge`（独立 workspace、独立世界 `deskmat:bridge-spike`，不污染生产 `deskmat:l1` 契约）。`bridge` 为 guest 导入（宿主回传录制），`probe` 为 guest 导出（宿主触发）；真实 Rust guest 经 cargo-component / wit-bindgen 覆盖 `string` / `list<string>` / record / variant / `option<string>` / enum / flags / `result<string,string>` 八类正常往返。宿主测试态经独立 `bindgen!` 指向本 fixture 的 `wit/`，装配后调用各 `probe-*`，对照宿主录制值与返回值无损；产物缺失时测试跳过。手写 WAT 正常往返探针待后续移除，仅保留非法输入 / 越界判别值 / 陷阱探针。
- **core / shell（主题偏好覆盖）**：core 新增 `ThemePreference`（`auto`/`light`/`dark`，含 `parse` / `as_str` / `apply_to` 纯决策与单测）；`auto` 保留系统 mode，手动 `light`/`dark` 仅覆盖 mode，accent 与高对比标记沿用系统。shell schema `theme` 枚举扩为 `auto/light/dark`（默认 `auto`）；App 装配叠加偏好得到有效主题，主题刷新按有效主题快照比对，配置 `theme` 变更后更新偏好并重刷主栏与面板。运行中系统主题变更仅在 `auto` 下回刷，手动覆盖后不跟随系统。
- **shell（语言回退链）**：`Locale::resolve(Option<&str>)` 落地回退链 配置 `locale` → `DESKMAT_LOCALE` 环境变量 → 系统区域 → zh-CN；旧 `detect()` 委托 `resolve(None)`。schema 新增 `locale` 枚举（`auto`/`zh-CN`/`en-US`，默认 `auto`）；main 配置加载后按 `locale` 重建 Messages，中英文资源补齐 `config.locale.*` 与 `config.theme.option.auto` 文案。
- **platform / shell（运行中语言重注）**：平台层 `SettingsPanel::apply_strings` 端口重注窗口标题、保存按钮/复选框文字、字段标签、下拉选项（保留原选中值）、Tooltip 与 MSAA 读屏注记；shell `apply_locale` 在 `locale` 配置变更后重建 Messages 与字段定义并调用该端口，`self.messages` 同步更新，后续状态提示随新语言输出；平台单测覆盖重注后文案更新与选中值保留。剩余真机多语言并排目视。
- **plugin-wasm（组件模型 record 往返）**：真实 Rust guest `guest-hello` 接收 `PluginEvent`（name/body）与 `ConfigChange`（key + 两个 `option<string>`）后经私有存储回显；宿主直连链路断言 record 字段跨边界无损，`option` 为 `none` 时以哨兵 `__none__` 与空串区分。host 接口 8 函数已与 core `PluginContext`/`PluginStorage` 逐一核对全覆盖。剩余：移除手写 WAT 正常往返探针，仅保留非法输入 / 陷阱探针。
- **plugin-wasm（组件模型编解码容错补齐）**：新增 option 越界 tag 探针（判别值 2 超出 0/1，canonical 层拒绝）、list 元素计数越界探针（ptr=0、len=100000，内存访问陷阱收敛）；实测确认 flags 未定义位按 canonical 规范掩码忽略为空集（不 trap、不污染已定义位），据此固化断言。至此 variant/enum/option/result 非法判别值、string/list 长度越界、非法 UTF-8 边界容错探针齐备。
- **决策（ADR-0007）：L1 跨边界错误契约**：拍板 host 导入保持 best-effort，WIT 不定义 `result<_, E>` 与错误枚举；能力授权走 `bool`、存储未命中走 `option` `none`，其余失败在宿主侧日志归集。core `PluginContext`/`PluginStorage` 维持无 `Result`；完整错误码表与 core `Error` → WIT 变体映射推迟 L2/L3 跨进程 IPC，预留对照见 ADR-0007 §4。
- **core（领域层）**：`Plugin::attach_context(Box<dyn PluginContext>)` 附加式默认接缝，供装配层把按插件持有的 owned 上下文转发器装入适配器；`Plugin::on_app_event(&AppEvent)` 类型化事件入口，对齐 A3.1 事件目录。
- **shell（组装层）**：注册表条目按插件装配 `HostPluginContext`（命名空间私有存储 + 权限检查点），挂载适配器时经 `attach_context` 接缝交付；`PluginRegistry::dispatch_event` 按广播 / 定向单目标派发事件，单条失败归集为 `OnEvent` 钩子记录且不中断其余条目；App 持有总线订阅队列，在 UI 线程消息循环内设事件泵调用点排空到注册表（后台泵线程与跨线程投递随 F3 调度模型接线）。
- **plugin-wasm（插件引擎）**：事件跨边界骨架转发——`AppEvent` 映射为事件名 / 负载字符串，写入 guest 线性内存固定槽位后调用 guest 可选导出 `on_event(name_ptr, name_len, payload_ptr, payload_len)`；模块未提供处理函数时按空操作处理，无负载 / 定向 / 自定义事件均有 WAT 单测覆盖。
- **plugin-wasm（插件引擎）**：次要生命周期钩子跨边界骨架转发——`WasmPlugin` 缓存 guest 可选导出 `on_suspend()` / `on_resume()` / `on_config_changed(key_ptr, key_len, old_ptr, old_len, new_ptr, new_len, presence)` / `on_theme_changed()`，缺导出时按空操作处理；配置变更把 key / 旧值 / 新值依次写入 guest 线性内存，`presence` 低两位区分 `None` 与空字符串；guest 陷阱按 `Error::Plugin` 归类。WAT 单测覆盖四类钩子转发、缺导出空操作与陷阱归类；shell 端到端测试覆盖生产 WASM 适配器工厂 → 注册表 → App 生命周期转换 / 配置排空 / 主题钩子失败归集。
- **shell（组装层）**：补 L1 插件资产字节读取（`plugin.wasm` 定位与读取、缺失/不可读归集为问题明细）；新增字节→适配器工厂端口 `PluginAdapterFactory` 与注册表 `attach_adapter_from_bytes` 挂载接缝，配套生产 WASM 适配器工厂（壳层持有复用 `WasmRuntime`）。启动期 `run()` 已接通 L1 装配管线：逐条目读字节 → 工厂实例化 → 挂载，读取 / 实例化失败归集 `LoadFailure` 且不中断批次。生命周期编排接线：启动时批量激活已挂载适配器，退出（`App` Drop）时反向批量停用，激活 / 停用失败归集 `HookFailure` 并落告警，不中断其余条目。L0/L2/L3 分层适配器挂载待各自 ABI 接线。
- **shell（组装层）**：次要生命周期钩子批量派发与 App 调度接线——注册表补 `dispatch_suspend` / `dispatch_resume` / `dispatch_config_changed` / `dispatch_theme_changed`，按登记顺序广播到已挂载适配器并归集对应 `HookFailure`，不中断其余条目；总线 `ThemeChanged` 事件在通用事件派发后联动触发 `on_theme_changed`。App 持有生命周期状态机与配置订阅队列：启动进入 Running，监听 `WM_POWERBROADCAST` 在 Running↔Suspended 合法转换时派发 `dispatch_suspend` / `dispatch_resume`，失败落告警；WASM 侧四类次要钩子已转发到 guest 可选导出，端到端失败归集有 shell 单测。
- **shell（组装层）**：生产后台任务注册表 `ThreadBackgroundRegistry` 落地——实现 core `BackgroundRegistry` 的真实线程 `spawn` / `cancel` / `cancel_all` / `collect(budget)`，按全局预算轮询 join，预算内未退出的任务标记 `BackgroundOutcome::Abandoned` 并记录告警后放弃等待；`shutdown` 统一执行取消 + 回收并输出任务记录，覆盖响应取消、超时放弃、自然完成与 core 契约单测。
- **shell（组装层）**：配置变更后台订阅泵接入通用注册表——`ConfigPump` 逻辑改为通过 `spawn_config_pump` 登记到 `ThreadBackgroundRegistry`，按 10ms 轮询 `ConfigChangeSubscriber` 写入共享 `ConfigInbox` 并经 `UiDispatcher::post` 唤醒消息循环，UI 线程每轮排空收件箱派发 `dispatch_config_changed`；App Drop 用注册表 `shutdown(BACKGROUND_COLLECT_BUDGET)` 统一取消与超时回收；单测覆盖真实 Win32 窗口下配置写入到插件钩子延迟观测（实测 ≤1ms）、256 条高频变更按序 1 秒 SLA 压测（实测约 11ms）、停止 join 时效与注册表回收。
- **platform-win32 / shell（R2 最小设置面板）**：新增原生设置面板 `SettingsPanel`（按配置 schema 自动生成枚举下拉、Bool 复选框、文本输入框与保存按钮，带状态提示，不直接触碰 `ConfigStore`），边栏窗口新增右键事件 `WindowEvent::SettingsRequested` 与事件队列 `WindowEvents`；`App` 持有 schema、窗口事件队列与面板，右键打开时同步当前配置值，提交时先按 schema 整批校验再逐条经 `ValidatingConfigStore` 写入，复用后台 `ConfigPump` → UI 收件箱 → 插件 `on_config_changed` 派发链路，非法输入整批拒绝并保留原值。单测覆盖右键事件、面板控件往返、端到端落盘与插件钩子、非法输入拒绝；真实 `deskmat.exe` 进程冒烟经右键打开面板，修改 `enabled=false` / `opacity=0.5` / `theme=light` 保存后配置文件落盘、日志依次记录写入→泵投递→派发（`waited_ms=1`、`plugins=1`），冒烟插件私有存储落盘 `ok`，正常退出回收 `config-pump`。
- **platform-win32 / shell（设置面板键盘/主题/DPI 打磨）**：设置面板支持 Tab / Shift+Tab 按字段顺序与保存按钮循环切换焦点（打开时自动聚焦首个字段）、Enter 提交保存、Esc 隐藏关闭（下拉列表展开时不抢占 Esc/Enter）；保存成功或失败后自动把控件值回刷为配置存储实际值并刷新状态提示（成功显示“已保存 N 项，已通知插件”）；配色与间距改为从 `Theme` 与窗口 DPI 派生的 `PanelTokens`（深浅主题背景/表面/文字/强调色，所有布局尺寸与字体按 DPI 缩放），处理 `WM_DPICHANGED` 重建字体并重排控件。单测覆盖主题令牌与 DPI 缩放、Tab 顺序循环、Esc 隐藏与 Enter 提交、非法输入后控件回刷；真实 `deskmat.exe` 进程冒烟验证 96 DPI 下面板尺寸 `440x238` 符合令牌缩放、Tab 焦点依次为启用→不透明度→界面主题→保存→回绕启用、Esc 关闭并可再次右键打开、Enter 保存后状态文本刷新且配置/插件存储落盘。
- **platform-win32 / shell（设置面板无障碍与国际化）**：设置面板新增用户文案注入结构 `SettingsPanelStrings`，平台层不再硬编码界面语言；每个字段控件与保存按钮经 MSAA 动态注记（`IAccPropServices::SetHwndPropStr`）设置读屏名称、说明与键盘快捷键提示，并挂接原生 Tooltip 显示 Tab / Enter / Esc 操作提示；`PanelTokens` 增加成功色与错误色，底部状态按 `PanelStatusKind::{Neutral,Success,Error}` 区分颜色。shell 新增 `i18n` 模块与内嵌 `resources/i18n/zh-CN.json` / `en-US.json` 资源，提供 `DESKMAT_LOCALE` 优先、系统区域语言兜底的语言检测和 `{name}` 占位符格式化；配置 schema 标签与枚举显示文案、面板标题/按钮/状态、保存成功/失败提示及启动弹窗/错误统一走资源取词（枚举原始配置值保持不变）。单测覆盖 MSAA 读屏名称、Tooltip 快捷键提示、成功/错误色可区分、中英文资源 key 一致与占位符格式化、英文资源下字段与枚举显示文案；真实 `deskmat.exe` 以 `DESKMAT_LOCALE=en-US` 启动并右键打开设置面板，窗口标题为 `DeskMat Settings`，可见控件文案均为英文（`Interface theme` / `Opacity` / `Enable switch` / `Enabled` / `Save`），正常关闭退出。
- **shell / core / platform-win32**：手动冒烟观测通路——单实例 `AppIntent` 支持 `--set-config <key>=<value>`，第二实例经共享内存负载转发给主实例，由 UI 线程经 `ValidatingConfigStore` 写入文件配置；配置泵、UI 派发与后台任务关闭回收输出结构化日志（`key` / `old_value` / `new_value` / `waited_ms` / `plugins` / `close_ms`）。真实 `deskmat.exe` 进程冒烟：第二实例写入 `theme=light` 后，配置文件落盘、日志依次记录写入成功→泵投递→派发到插件钩子（`waited_ms=1`、`plugins=1`），WASM 冒烟插件 `on_config_changed` 落盘私有存储标记 `theme=ok`，正常退出回收 `config-pump`。
- **plugin-wasm（插件引擎）**：隔离配额与 epoch 中断端口——新增 `RuntimeLimits`（`fuel_per_call` / `max_memory_bytes`）与 `with_limits` 构造器，`StoreLimits` 限额器挂到实例 Store；`WasmRuntime::interrupt_all` 经 `Engine::increment_epoch` 外部主动终止卡死实例，配合 `epoch_deadline_trap`（与燃料预算互补：燃料是确定性步数上限，epoch 是外部可打断通路）。WAT 单测覆盖：最小内存超限模块在加载阶段被限额器拒绝、两个实例线性内存写入回读互不串扰、后台线程推进 epoch 打断死循环实例并归类为 `Timeout`；运行期 `memory.grow` 未超限放行 / 超限返回 -1 且实例仍存活、越界内存访问 trap 归 `Plugin`、有界循环增长到上限被截住宿主不崩溃、单实例故障不影响同运行时健康实例。真实 Rust guest abort / 栈溢出与多插件并发崩溃共享资源隔离待后续。
- **plugin-wasm（插件引擎）**：跨边界编码骨架收口——入参字符串改走严格 UTF-8 解码（非法字节序列 / 越界 / 负长度直接拒绝，不做 U+FFFD 有损替换），集中边界 / 所有权守卫辅助；预览按钮向量编码由“长度前缀 + `u32::MAX` 哨兵”改为 `count: u32 LE` 前缀 + `len: u32 LE + UTF-8` 记录帧；出参写回明确 guest 缓冲区所有权（宿主按容量写入结果字节与 `u32 LE` 长度，不增长不释放）。WAT 单测覆盖非法 UTF-8 标题拒绝、按钮向量多记录帧解析、非法 UTF-8 记录整批拒绝、负长度拒绝。组件模型记录类型桥接与完整编解码容错随后续 WIT 接线。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：开启 wasmtime `component-model` 特性，独立组件 `Linker` / `Store`（与核心模块运行时隔离，不复用 core ABI 指针 / 缓冲区编解码，字符串编解码由 canonical ABI 完成）。打通 `string` 与 `list<string>` 双向桥接：guest 静态字符串 / 字符串列表经 `canon lower` 交给宿主探测函数记录，再由导出函数经 `canon lift` 回传；组件 WAT 单测覆盖多字节 UTF-8 字符串与字符串列表入参记录 / 出参 lift。记录类型（`bindgen!` 生成记录结构）、完整 WIT 接口初稿与真实 Rust 组件 guest 工具链待后续增量。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：记录（record）双向桥接落地——宿主侧普通 Rust struct 派生 `ComponentType` / `Lift` / `Lower`（`#[component(record)]`，字段名与顺序对齐 WIT）；记录在 canonical ABI 按字段平铺为核心参数（两个字符串字段各占 `(ptr, len)` 对）。入参：guest 经 `canon lower` 把记录交给宿主探测函数，宿主侧 lift 为派生记录结构并记录；出参：组件导出 func 把记录类型经 `alias export` 带出导入实例，结果区按字段连续排布，宿主侧 `canon lift` 回传派生记录结构。组件 WAT 往返单测同时覆盖两字符串字段的中文 + ASCII 入参记录与出参 lift。variant/option 等其余复合类型与完整编解码容错随完整 WIT 接口初稿铺开。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：variant 与 option 双向桥接落地——variant 为 Rust enum 派生 `ComponentType` / `Lift` / `Lower`（`#[component(variant)]`，含无载荷 case 与字符串载荷 case）；option 直接映射 `Option<String>`。二者与 variant 同构，canonical ABI 下按 `tag` 平铺，字符串载荷 case 再带 `(ptr, len)` 对，core 签名为 `(param i32 i32 i32)`。组件 WAT 往返单测覆盖 some/文本载荷 case 的入参 lowering 与出参 lift；enum / flags / result 等其余复合类型随后续增量。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：enum 与 flags 双向桥接落地——enum 为 C 风格无载荷 Rust 枚举派生 `ComponentType` / `Lift` / `Lower`（`#[component(enum)]` + `#[repr(u8)]`）；flags 经 `flags!` 宏生成位集类型。二者在 canonical ABI 下降为单个 `i32`（enum 序号 / flags 位集），标量结果直接经 `i32` 回传，不经过结果区。组件 WAT 往返单测覆盖 enum 序号与 flags 位集的入参 lowering 与出参 lift；`result<T, E>` 随后续增量。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：`result<T, E>` 双向桥接落地——宿主侧直接以内建 `Result<String, String>` 映射 WIT `result<string, (error string)>`，tag 0 = Ok、1 = Err，与两-case variant 同构；字符串载荷 case 带 `(ptr, len)` 对，core 签名 `(param i32 i32 i32)`。组件 WAT 往返单测分别覆盖 Ok 态与 Err 态的入参 lowering 与出参 lift。至此 string/list/record/variant/option/enum/flags/result 基础复合类型集收口，剩余为完整 WIT 接口初稿与真实 Rust guest 工具链。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：完整 WIT 接口初稿落地——`wit/` 目录定义包 `deskmat:l1` 与世界 `deskmat`：`host` 接口（宿主能力：能力查询 / 通知 / 徽标 / 进度 / 预览动作 / 私有存储，对齐 core `PluginContext` / `PluginStorage`），`plugin` 接口（插件钩子：激活 / 停用 / 事件 / 挂起 / 恢复 / 配置变更 / 主题切换，含 `plugin-event`、`config-change` record）。`src/bindings.rs` 经 `wasmtime::component::bindgen!` 按 WIT 生成类型契约，附编译期 record 字段 / 路径解析测试；当前运行时仍走 core-module ABI，Host trait 实现与 Linker 注册随真实 Rust guest 工具链接入。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：真实 Rust guest 工具链样例跑通——独立 fixture `tests/fixtures/guest-hello`（剥离主 workspace）按 `deskmat:l1` world 实现 `plugin` 接口空钩子，经 cargo-component 编译为 wasm32-wasip2 组件；宿主侧 `Component::new` 解析通过（产物缺失时测试跳过）。剩余：fixture 构建纳入 xtask/CI、宿主组件 Linker 装配 host import 并回调导出钩子、guest↔host 能力往返验证。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：真实 Rust guest 宿主装配打通——`bindgen!` 生成的 `host::Host` trait 由装配录制状态实现（能力查询 deny-by-default，通知 / 徽标录制），经世界级 `Deskmat::add_to_linker` 注册 host import；为链入 Rust std 启动的 wasm32-wasip2 guest，dev 链路引入 `wasmtime-wasi` 52（preview2 同步实现，`add_to_linker_sync` 挂载 WASI 上下文与资源表，仅 dev 构建、不进生产二进制）。测试实例化真实 guest 组件并回调 `activate` / `on-event` / `on-theme-changed` 钩子，均不 trap。剩余：guest 侧主动回调 host 能力（notify / 私有存储等）真实往返、fixture 构建纳入 xtask/CI。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：guest↔host 能力往返打通——fixture 在 `activate` 内主动回调 `notify` / `set-badge` / `storage-set` / `storage-get`，宿主装配状态以真实 `HashMap` 私有存储承接读写；测试断言通知到达（标题 / 正文）、徽标值 `Some(3)`、存储键往返命中，以及 `storage-get` 返回的 `option<string>` 经边界 lift 后回 guest 再通知。剩余：fixture 构建纳入 xtask/CI。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：真实 Rust guest 故障隔离首片——新增独立 fixture `tests/fixtures/guest-faulty`（`activate` 内 `panic!`，经 Rust panic runtime 走 `abort`），宿主测试 `faulty_real_guest_panic_is_isolated_from_healthy` 在同一引擎 / 链接器下为故障与健康 guest 各开独立 `Store`：故障 `activate` 收敛为可 `downcast` 的 `wasmtime::Trap`（带 wasm backtrace），健康 guest-hello 的通知 / 徽标 / 存储往返不受影响。剩余：无界递归栈溢出、循环分配爆内存（需组件侧装配内存限额）。
- **plugin-wasm（插件引擎 · 组件模型 spike）**：多插件并发崩溃隔离——宿主测试 `concurrent_faulty_guest_does_not_pollute_healthy_instances` 在 `std::thread::scope` 内并发拉起 3 个健康 guest 实例与 1 个故障 guest 实例，共享同一引擎 / 组件 / 链接器、各开独立 `Store`；故障实例 `activate` 收敛为 `wasmtime::Trap`，健康实例各自的通知 / 徽标 / 私有存储（`HashMap`）往返均到达且互不串扰，线程错误不传染到主线程。剩余：真实 Rust guest 栈溢出、爆内存（需组件侧装配内存限额）故障注入。
- **plugin-wasm（插件引擎 · 组件模型适配器）**：组件模型 `Plugin` 适配器骨架落地——新增 `ComponentRuntime` / `ComponentPlugin`，实现 core `Plugin` trait，把 bindgen `host` 接口回调经按插件持有的 `PluginContext` 转发器落到权限 / 通知 / 徽标 / 进度 / 预览动作 / 私有存储（ADR-0006 方案 A）；事件 / 挂起 / 恢复 / 配置变更 / 主题钩子转发到组件 guest 导出，调用错误归类为 `Plugin`。未装配上下文时能力查询 deny-by-default、宿主回调空操作（单测覆盖兜底）。剩余：WASI preview2 上下文 / 资源表挂载（`wasmtime-wasi` 现为 dev 依赖）、燃料 / 内存限额 / epoch 中断与超时归类、真实 guest 转发录制集成断言、工厂并列路由接入。
- **plugin-wasm（插件引擎 · 组件模型适配器）**：测试链路 WASI preview2 装配与真实 guest 转发断言——`component_plugin.rs` 测试态内嵌 `WasiCtx` / `ResourceTable` 并实现 `WasiView`，经 `add_to_linker_sync` 挂入 Linker；真实 Rust guest（guest-hello）在 WASI 装配下实例化，`activate` 回调经 core `FakePluginContext` 上下文替身落地，断言通知（activated / 回读 ok）、徽标 `Some(3)`、私有存储 `roundtrip=ok` 往返命中。`wasmtime-wasi` 保持 dev 依赖、不进生产二进制；生产运行时的 WASI 装配与依赖层级（是否提升为正式依赖）连同配额 / epoch 随生产接线片评审落地。
- **plugin-wasm（插件引擎 · 组件模型适配器）**：组件侧配额与隔离接线——`ComponentRuntime` 复用 `RuntimeLimits` 端口，引擎开启 `consume_fuel` + `epoch_interruption`，实例 Store 挂 `StoreLimits` 内存限额器、epoch 截止陷阱并在实例化前注入燃料；`ComponentPlugin` 缓存单次调用预算，各钩子调用前重置燃料。错误归类复用 core ABI `classify_call`：`OutOfFuel` / `Interrupt` → `Timeout`，其余 Trap → `Plugin`，并提供 `interrupt_all` epoch 打断入口。剩余：组件侧死循环 / 爆内存故障注入 WAT 断言（#28）、生产 WASI 装配与工厂路由接入。
- **plugin-wasm（插件引擎 · 组件模型适配器）**：生产 WASI preview2 装配落地——`wasmtime-wasi` 由 dev 依赖提升为正式依赖；生产 `ComponentHostState` 内嵌 `WasiCtx` / `ResourceTable` 并实现 `WasiView`，Linker 经 `add_to_linker_sync` 挂载整套 WASI 实现，链入 Rust std 的真实 guest 可在生产 `ComponentRuntime::load` 路径实例化。默认内存上限由 1 MiB 抬到 16 MiB（容纳 Rust std guest 最小内存与堆 / 栈增长，超限 `memory.grow` 仍由限额器拒绝）；新增经生产运行时实例化的真实 guest 生命周期往返单测。许可证 / 封禁 / 来源 / 依赖数量门禁已通过（wasm crate 第三方直接依赖 2/6，API 基线不变）。剩余：组件侧故障注入 WAT 断言、工厂并列路由接入。
- **shell / plugin-wasm（组装层工厂并列路由）**：`WasmAdapterFactory` 并列持有 core-module `WasmRuntime` 与组件模型 `ComponentRuntime`；`ComponentRuntime::recognizes` 按字节做组件格式识别（`Component::new` 解析，不实例化），工厂 `build` 先判别组件产物、命中走组件运行时，否则回退 core-module 运行时。注册表装配接缝与失败归集不变；新增组件 / core-module 字节识别判别单测，shell 现有 core-module WAT 装配测试与 71 项 shell 单测保持通过。剩余：组件侧故障注入断言、真实 guest 端到端经工厂装配观测。
- **plugin-wasm（组件适配器隔离故障断言）**：经生产 `ComponentRuntime` 运行时补三类隔离边界断言——故障 guest（`activate` panic/abort）陷阱归类为 `Plugin`；死循环 guest（`loop {}`）燃料耗尽归类为 `Timeout`、不卡死宿主线程；最小内存超限的组件在加载阶段被限额器拒绝。新增独立 fixture `tests/fixtures/guest-loop`（`loop {}` 死循环探针，独立 workspace、`target/` 不入库）。复用既有 `guest-faulty` / `guest-hello` 产物；越界原生访问、运行期爆内存 grow 与栈溢出断言留后续片。
- **shell（组件 guest 工厂端到端链路）**：补真实组件 guest 经生产 `WasmAdapterFactory` → 注册表 `attach_from_bytes_or_record` → 生命周期 `Running` 激活的端到端用例；工厂按字节分流到组件运行时，装配与激活不 trap、无失败归集。组件 host 回调落盘往返仍由 wasm crate 直连替身测试覆盖。剩余：运行期爆内存 grow、原生越界访问、无界递归栈溢出断言。
- **plugin-wasm（组件适配器深度故障探针）**：经生产 `ComponentRuntime` 补两类真实 Rust guest 故障归类断言——原生内存越界读取（`read_volatile` 越址）归 `Plugin`；无界递归耗尽调用栈（放开单次燃料预算让栈先耗尽）归 `Plugin`。新增独立 fixture `guest-oob`（越界访问）、`guest-recursive`（栈溢出），均独立 workspace、`target/` 不入库。结论：满足 `deskmat:l1` world 的手写组件 WAT 路径成本高、语法脆弱，故障探针统一走 Rust fixture。剩余：循环分配触发 `memory.grow` 超限拒绝的爆内存 grow 断言。
- **plugin-wasm（组件适配器爆内存 grow 断言）**：经生产 `ComponentRuntime` 补循环分配耗尽线性内存的归类断言——`activate` 按 64 KiB 块持续 `extend_from_slice`，限额高于 guest 最小内存（约 18 页）但低于持续分配目标，放开单次燃料预算让内存限额先于燃料耗尽生效；`memory.grow` 被限额器拒绝后收敛为 `CoreError::Plugin`，宿主进程不崩溃。新增独立 fixture `guest-bigmem`（爆内存探针，独立 workspace、`target/` 不入库）。至此 panic/abort、死循环超时、越界访问、栈溢出、爆内存 grow 五类真实 guest 故障在组件适配器边界内均有归类断言；剩余：多插件并发崩溃在组件路径复测、fixture 构建纳入 xtask/CI。
- **plugin-wasm（组件适配器并发崩溃隔离复测）**：生产 `ComponentRuntime` 路径补多插件并发崩溃隔离断言——scoped 线程内共享同一引擎 / 链接器 / 限额，并发拉起 3 个健康 guest-hello 实例与 1 个故障 guest-faulty 实例，各经 `load` 装配独立 `Store` / 实例；故障 `activate` 收敛为 `CoreError::Plugin`，健康实例装配与激活均成功、独立 Store 未被污染，线程 join 错误不传染主线程。至此组件路径并发崩溃隔离与五类单实例故障断言齐备；剩余：fixture 构建纳入 xtask/CI、跨边界类型编解码容错。
- **xtask（工程化工门禁）**：L1 guest fixture 构建纳入统一门禁——新增 `cargo xtask fixtures` 子命令，遍历 `tests/fixtures/*` 独立 workspace，在各自目录跑 `cargo component build --target wasm32-wasip2` 并校验 `target/wasm32-wasip2/debug/<pkg>.wasm` 产物落位；`gate` 前置先构建 fixture，确保后续 wasm 测试加载真实产物而非走产物缺失跳过兜底。未检测到 `cargo-component` 工具链时告警放行（Linux core 范围 CI 不构建 fixture）；`gate-core` 不接入。CI 流水线实跑随 #39 Windows 自托管 agent 启用。
- **shell（组装层观测埋点）**：注册表派发层为每次适配器钩子调用计时——activate / deactivate / 事件 / 挂起 / 恢复 / 配置变更 / 主题切换钩子均记录执行耗时 `elapsed_ms` 到结构化日志（`debug` 级，带 `plugin` / `hook` / `elapsed_ms`，失败附带 `error`）；耗时仅作观测字段，不进纯决策 `HookFailure` 结构，失败上层告警仍由 app 编排层输出，不重复告警文案。现有 72 项 shell 单测保持通过；加载→激活全链路耗时（含实例化）已随下一条目落地。
- **plugin-wasm（组件模型编解码容错首片）**：补越界判别值边界收敛探针——手写组件 WAT 传入超出合法范围的 enum / result / variant 序号（enum 0/1/2 之外取 3；result Ok/Err 0/1 之外取 2；variant none/text 0/1 之外取 2），canonical 层以 `unexpected discriminant` 收敛为错误，不以未定义枚举值进入宿主；该非燃料/中断解码错误经 `classify_call` 同样归 `CoreError::Plugin`。剩余：越界字符串/列表长度载荷的容错探针。
- **plugin-wasm（组件模型编解码容错 · 长度载荷片）**：补字符串越界长度载荷探针——手写组件 WAT 传 `ptr=0`、`len=100000`（超出单页线性内存范围），canonical 解码以 `string pointer/length out of bounds of memory` 内存访问陷阱收敛，不以越界指针读取进入宿主；该非燃料/中断陷阱经 `classify_call` 归 `CoreError::Plugin`。列表元素数越界复用同一 canonical 内存边界校验，未单独补探针。
- **shell（组装层观测埋点 · 加载全链路）**：注册表在挂载（工厂构造 / 实例化）起点记录 `loaded_at`，激活完成后据此核算加载→激活全链路耗时，以 `hook=load-to-activate` 的 `debug` 日志输出 `elapsed_ms`（失败附 `error`），与单次钩子 `activate` 执行耗时分列；条目无挂载起点时跳过。耗时仅作观测字段，不进纯决策结构；现有 72 项 shell 单测保持通过。
- **工程化（本地 demo）**：新增 `scripts/run-demo.ps1` 一键脚本，自动把 `guest-hello` 组件产物部署到用户插件目录并启动 release/debug 二进制；README 补充本地 demo 步骤、日志与私有存储路径。release 冒烟：演示插件清单通过、activate/事件/主题钩子派发、私有存储读写往返落盘均正常。
- **platform-win32 / shell（AppBar DPI 与工作区对齐）**：修复高缩放下 AppBar 注册保留区与实际窗口错位、右侧出现不可用死区的问题。进程在创建任何窗口前声明 Per-Monitor V2 DPI 感知（消除位图虚拟化导致的坐标口径不一致）；占位矩形改按工作区（`SPI_GETWORKAREA`）纵向裁剪、不再压任务栏；窗口定位采用 `ABM_SETPOS` 系统返回的调整后矩形，而非自算整屏坐标；栏厚以 96 DPI 基准 48px 按当前 DPI 缩放。冒烟（150% 缩放）：进程感知等级为 Per-Monitor V2，工作区右边界与窗口左边界贴合、保留区宽 = 窗口宽，高度按工作区裁剪，插件装配与私有存储往返正常。剩余：主栏 `WM_DPICHANGED` 跨屏/缩放变化时的重定位、多显示器负坐标处理。
- **platform-win32 / shell（主栏主题皮肤令牌）**：主栏背景由原硬编码深灰改为按 `Theme` 派生的封闭令牌集 `BarTokens`，配色对齐 Win11 浅色任务栏——浅色模式背景 `#F3F3F3` / 前景 `#202020`（与设置面板文字令牌同口径）/ 悬停 `#E5E5E5` / 分隔 `#DADADA`，深色模式背景 `#202020` / 前景 `#F0F0F0` / 悬停 `#2D2D2D` / 分隔 `#3A3A3A`；appbar 与任务栏同读注册表 `SystemUsesLightTheme`，浅色任务栏时主栏自然为浅色。窗口构造新增 `theme` 参数，初始主题随系统，`WM_PAINT` 从窗口过程状态读取令牌背景填充。预留前景 / 悬停令牌供后续图标列使用；另留 `apply_theme(&Theme)` 通道供运行中切换回刷主栏。单测覆盖深浅色令牌取值；平台 17 + 契约 3、shell 72 项单测与全量 gate 通过，core API 基线 1061 符号不变。剩余：运行中主题切换经 `dyn Surface` 回刷主栏的端口扩展、亚克力模糊透壁纸、高对比度令牌、图标悬停与分隔控件；本轮真实栏体被宿主全屏窗口遮挡，未能目视采样到自绘背景，颜色以单测令牌断言为准。
- **platform-win32（主栏交界侧轮廓线）**：浅色背景 `#F3F3F3` 在纯白 / 浅色壁纸前亮度差很小（与 `#FFFFFF` 差 12/255），竖条主体轮廓偏弱；启用分隔令牌在栏体与桌面交界的左侧边缘绘制 1px 轮廓线（浅色 `#DADADA` / 深色 `#3A3A3A`），`WM_PAINT` 先填背景再描边，`apply_theme` 同步刷新分隔色。单测覆盖深浅分隔令牌取值；真实 `deskmat.exe` 启动装配正常（mode light、插件 1 加载、无崩溃），宿主遮挡下未做像素目视断言。剩余：轮廓线宽随 DPI 缩放、右侧贴屏边是否补边、图标列与悬停态落地。
- **platform-win32 / shell（运行中主题变更回刷主栏）**：打通不经重启的主题刷新通路。core `Surface` 契约新增 `apply_theme(&Theme)` 端口；`Win32Window` 实现重算 `BarTokens` 并重排队重绘（不重建窗口），core 假表面记录最近应用主题。shell 消息循环监听 `WM_SETTINGCHANGE`，比对当前主题与已应用快照，有变化才回刷主栏令牌并重发 `ThemeChanged`（顺带派发插件 `on_theme_changed`），相同主题重复进入不重复回刷。单测覆盖主栏令牌随主题重算、快照仅在变化时更新；平台 19 + 契约 3、shell 73 项单测与全量 gate 通过，core API 基线 1062 符号。剩余：高对比度令牌、间距/圆角/字号/动效令牌、最终并排目视验收。
- **platform-win32 / shell（设置面板跟随主题重绘）**：`SettingsPanel` 补 `apply_theme(&Theme)`，运行中主题变更时保留当前 DPI 与字体，重算背景/文字/强调/成功/错误令牌，重建背景画刷（新画刷就绪后再释放旧画刷），并失效面板与各标签/控件/按钮/状态条触发 `WM_CTLCOLOR*` 重绘；shell 主题回刷链路在主栏之后同步刷新面板，与主栏同源。单测覆盖面板深浅令牌随主题切换；平台 19 + 契约 3、shell 73 项单测与全量 gate 通过。剩余：高对比度令牌、间距/圆角/字号/动效令牌、最终并排目视验收。
- **platform-win32 / core（高对比度独立令牌集）**：`Theme` 新增 `high_contrast` 标记与 `with_contrast` 全参构造（`new` 保持默认关闭 HC）；平台经 `SystemParametersInfoW(SPI_GETHIGHCONTRAST)` 与系统辅助功能开关同源采样。主栏 `BarTokens` 与面板 `PanelTokens` 在 HC 下切独立令牌：纯黑底、纯白文字、高饱和强调（亮黄 `#FFD900` / 亮绿 `#7CFF7C` / 亮红 `#FF5C5C`），编辑/下拉框与面板同底色；HC 下关闭亚克力合成层、强制纯色兜底，运行中主题回刷链路一并覆盖 HC 标记。单测覆盖主栏/面板 HC 令牌取值与 HC 状态随 `apply_theme` 更新；core 146、平台 21 + 契约 3、shell 73 项单测与全量 gate 通过，core API 基线 1064 符号。剩余：间距/圆角/字号/动效令牌、高对比真机并排目视验收。
- **platform-win32（设置面板圆角：非最大化圆角、全屏直角）**：设置面板浮窗新增圆角半径令牌（96 DPI 基准 8px，随 DPI 缩放）；普通浮动尺寸用 `CreateRoundRectRgn` 生成圆角矩形区域经 `SetWindowRgn` 裁剪，最大化 / 全屏（`IsZoomed`）时复位空区域恢复直角。创建、`WM_SIZE`、DPI 重排时重算区域；`SetWindowRgn` 取得区域所有权，不重复释放。单测覆盖圆角半径 DPI 缩放与非最大化区域挂接；core API 基线 1064 不变。剩余：动效时长令牌待动画消费点落地。
- **platform-win32 / shell（间距/字号令牌收敛）**：设置面板的间距、位置、尺寸、字号与 tooltip 最大宽度整理为分组命名令牌（按 96 DPI 基准经 `PanelTokens::scale` 缩放），主栏分隔线宽度与窗口创建占位高度提为命名常量，消除零散魔法数字。圆角令牌当前控件为直角、动效时长令牌当前无悬停/弹出/切换动画消费点，待对应控件落地后再定义，本轮不提前造空常量。core API 基线 1064 不变；core 146、平台 21 + 契约 3、shell 73 项单测与全量 gate 通过。
- **platform-win32（设置面板保存按钮悬停态背景）**：`PanelTokens` 补 hover 背景令牌（浅色 `#E5E5E5` / 深色 `#2D2D2D` / 高对比 `#1A1A1A`），保存按钮经经典子类化跟踪 `WM_MOUSEHOVER` / `WM_MOUSELEAVE`，`WM_CTLCOLORBTN` 按悬停态切换 hover 画刷；另沉淀过渡时长令牌 `HOVER_FADE_MS`（120ms）/ `PANEL_POPUP_MS`（150ms），当前悬停 / 面板弹出为即时切换，待帧循环接入后按令牌播放淡入 / 弹出渐变。悬停跟踪按 Win32 官方规则在 `WM_MOUSEMOVE` 时机重注册 `TrackMouseEvent`（跟踪状态位避免高频移动反复重置悬停计时）；已实测 LEAVE 处理器内立即重注册、PostMessage 私有消息延迟到空闲迭代重注册两类做法都会让跟踪消息充斥、进程忙等，已弃用。单测覆盖深浅 / 高对比 hover 令牌可区分，并固化三态精确色值断言（浅 `#E5E5E5` / 深 `#2D2D2D` / HC `#1A1A1A`），作为受限环境下替代像素目视比对的代码层证据。core API 基线 1064 不变。剩余：真机目视验证离开后再次进入的悬停刷新、悬停 / 弹出渐变帧动画、真机并排目视验收；当前桌面 GCU 清单不含自编译 deskmat、规则禁止 shell 拉起程序，hover 像素与再次进入时序需在非遮挡人工环境完成。
- **platform-win32（主栏对齐任务栏：系统同源 + 桌面亚克力）**：主栏深浅模式改回跟随系统 `SystemUsesLightTheme`，与 Win11 任务栏同源——任务栏本身按系统浅色/深色模式变色、不按壁纸明暗变色，因此不再以壁纸亮度覆盖系统模式（撤回上一轮壁纸采样方案，移除 `image` 解码依赖与 `wallpaper` 模块，platform 第三方直接依赖回到 2/6）。栏体材质接入 DWM `DWMWA_SYSTEMBACKDROP_TYPE = DWMSBT_TRANSIENTWINDOW`（Desktop Acrylic 桌面亚克力），透出壁纸并做毛玻璃模糊；亚克力启用失败时回退现有浅灰/深灰纯色兜底填充，`WM_PAINT` 在合成成功时不铺不透明整栏底色、仅绘制交界侧分隔线。core `Theme` / `ThemeMode` 契约不变；平台 17 + 契约 3、shell 72 项单测与全量 gate 通过，core API 基线 1061 符号不变。剩余：运行中主题/壁纸切换经 `apply_theme` 回刷主栏、亚克力在窄条 popup 上的真机目视核验、高对比度令牌、间距/圆角/字号/动效令牌、图标悬停与分隔控件。

### 变更

- **工程化追溯对齐**：README / roadmap 台账单测计数与 API 基线同步实测值（core 155 · platform 25 + 契约 3 · wasm 60 · shell 81，API 1092）；framework-checklist F3.3 落地描述补回收报告决策下沉口径。无代码行为变更。
- **CI（GitHub Actions 兜底 workflow 对齐全量 gate 并实跑通过）**：`.github/workflows/ci.yml`（`windows-latest`）补齐缺失的 `cargo xtask boundary` 步骤，步骤顺序与本地 `cargo xtask gate` 及 Gitee 兜底分步一致（fixtures / fmt / clippy / test / doc / deny / deps / boundary / api / features），头部注释由“六项门禁”更正为全量清单。已接入远端 `github.com/dukeJuniorYang/DeskMat`，首次实跑发现 nightly 步骤覆盖默认 toolchain 导致 rustfmt 缺失，修复为 `rustup default stable` 恢复默认、fmt/clippy/test/doc 显式 `+stable`；二次 run 全量门禁在 `windows-latest` 实跑通过。本地全量 gate 复核全绿（core 151 · platform 25 + 契约 3 · wasm 60 · shell 81，API 1084）。作为 Gitee 流水线受阻时的 Windows 全量门禁兜底。
- **CI（Gitee 自托管 agent 接入，#28）**：本机注册 Gitee Go 自托管 runner（1.2.5，主机组 `deskmat-windows`，后台进程），`.gitee/workflows/ci.yml` 的 `windows-full-build` 阶段由注释改为启用，占位 `windows-self-hosted` 替换为 `deskmat-windows`，阶段内统一跑 `cargo xtask gate`；Linux `core-gate` 仍走公共 runner。agent 开机自启 / 服务化注册待补，待首次流水线实跑确认调度到本机与全量步骤执行。
- **xtask（指标基线骨架）**：新增 `checks/limits.rs` 固化覆盖率 / 性能 / 体积阈值常量（core 行覆盖 ≥80%、冷启动 P90 ≤500ms、空闲常驻 ≤80MiB、release 体积 +10% 告警，口径对应 G2.1/G6.1/G6.2/H6.1）；`coverage` / `perf` / `size` 子命令由通用占位升级为独立预留检查，本地可跑退出成功，`size` 只读统计现有 release 产物大小。llvm-cov 采集、真实进程采样与体积基线快照待 R3/发布阶段接入判定，当前不阻断门禁。
- **工程化追溯对齐**：README 公开 API 基线数更正为 1084 符号，Gitee Linux 门禁清单补齐依赖白名单 / 分层边界口径；`.gitee/workflows/ci.yml` 注释的 Windows 全量兜底命令补 `cargo xtask boundary`，与 `gate` 实际步骤对齐；台账 / roadmap / sdlc 单测计数与 API 基线同步实测值（core 151 · platform 25 + 契约 3 · wasm 60 · shell 81，API 1084）。无代码行为变更。
- **plugin-wasm / shell（未授权复测与存储目录隔离补强）**：组件路径测试态装配状态补拒绝模式，复刻装配层 `HostPluginContext` 对外能力门语义；真实 Rust guest-hello 在拒绝模式激活复测：通知 / 徽标等对外能力不落地、不 trap，私有存储豁免能力门仍可往返。shell `FilePluginStorage` 补文件系统级目录落位断言：写入数据只落本插件专属目录，跨命名空间目录不出现该文件。plugin-wasm 60、shell 81 项单测与全量 gate 通过，core API 基线 1084 不变。
- **plugin-wasm（生产 WIT 契约核对与 record 校验补强）**：三方核对 core `PluginContext`/`PluginStorage` 方法 ↔ WIT `host` 函数 ↔ 组件适配器 `Host` 实现，8 个 host 导入一一对应、无未覆盖方法；`plugin-event` / `config-change` record 字段映射（`old_value`→`old`、`new_value`→`new`）核对一致。错误类型按 ADR-0007 方案 A 显式不定义 `result<_, E>` 与 WIT 错误枚举（非缺漏）。`bindings.rs` 编译期契约测试补强：两类 record 的 `Clone` 派生可用、`ConfigChange` 两个 `option<string>` 覆盖旧值存在/新值清除与旧值缺失/新值写入对称形态，按字段逐值比对（bindgen 生成 record 不派生 `PartialEq`）。WIT 注释固化 core↔WIT 覆盖对照与错误契约口径。
- **core / shell（钩子失败归类观测字段）**：core 新增 `HookFailureCategory` 枚举（`Timeout` / `Plugin` / `InvalidState` / `PermissionDenied` / `InvalidArgument` / `Other`），由 `HookFailureCategory::from_error(&Error)` 按 core 错误变体归类；`HookFailure` 增 `category` 字段与 `from_error(plugin_id, hook, &Error)` 构造入口，旧 `new` 入口保留、类别默认 `Other` 向后兼容。shell 注册表归集点（激活 / 停用 / 事件 / 次要钩子）改用 `from_error`，钩子失败 `debug` 耗时日志与 App 编排层告警遍历均补 `category` 结构化字段；类别为宿主侧观测字段，只存在于 core/shell，不进 WIT 边界。工厂接缝注释固化分层归属：`PluginAdapterFactory` 端口当前仅服务 L1 WASM，L0 声明式无代码由宿主直接渲染，L2/L3 预留各自 ABI。core 151、plugin-wasm 58、shell 75 项单测与全量 gate 通过，core API 基线 1084 符号。
- **plugin-wasm / shell（钩子超时预算与中断归类）**：`RuntimeLimits` 补 `hook_timeout` 墙钟预算端口（对齐 core `HOOK_TIMEOUT` 5s）；燃料步数闸每次钩子调用前重置，epoch 外部中断通路开启（`set_epoch_deadline`/`epoch_deadline_trap`/`interrupt_all`），`OutOfFuel`/`Interrupt` 归类为 `Timeout`、其余陷阱归 `Plugin`。shell 派发计时起点覆盖 activate/deactivate/事件/次要钩子全链路，`record_hook_timing` 补 `timed_out` 墙钟预算对照观测标记。组件路径补 Timeout 场景并发隔离断言：死循环 guest 归 `Timeout`，同引擎健康实例装配 / 激活不受影响。剩余：按墙钟预算主动触发看门狗中断随 F3 调度模型接线。plugin-wasm 59、shell 80 项单测与全量 gate 通过，core API 基线 1084 不变。
- **shell（权限执行链路接线）**：`HostPluginContext` 四个对外能力转发点（`notify` / `set_badge` / `set_progress` / `set_preview_actions`）接入 authorizer 集中判定，未授予即按 best-effort 空操作处理，不向 guest 回错误（ADR-0007）；能力名常量固化（`notify` / `badge` / `progress` / `preview.actions`），未装配检查点 deny-by-default。补 `grant` / `deny` / `revoke` 委托入口（授权弹窗随 R2 UI 接入，当前 `allow(dead_code)`）；私有存储走命名空间隔离、不挂对外能力门。能力名表与判定语义落 `docs/plugin-spec.md`。shell 80 项单测（+5：未装配兜底、授予→放行→拒绝→撤销流转、未声明拒绝、四能力名映射、存储读写不挂门），全量 gate 通过，core API 基线 1084 不变。
- **许可证白名单**：`deny.toml` 新增放行 `BSD-3-Clause`，唯一来源为组件模型 canonical ABI latin1↔UTF-8 转换内建依赖 `encoding_rs`（`(Apache-2.0 OR MIT) AND BSD-3-Clause`，无法经子特性剔除）；纯宽松三条款、无 GPL/MPL 传染，对应 ADR-0004 §4.3。

### 废弃

### 移除

- **plugin-wasm（手写 WAT 正常往返探针清理）**：移除 `component.rs` 测试模块内 string/list/record/variant/option/enum/flags/result 九组手写 WAT 正常往返夹具与对应 round-trip 单测，连带清理仅服务 record 正常通路的 `Note` 派生类型、`record-note` 宿主闭包与 `probe_note` 方法；正常往返由真实 Rust guest fixture `guest-bridge` 承接。模块内 WAT 仅保留非法输入 / 越界判别值 / 陷阱容错探针（string/list 越界长度、variant/option/enum/result 非法判别值、flags 未定义位掩码）。移除项均在 `#[cfg(test)]` 测试态，公开 API 基线不变。

### 修复

- **platform-win32（单实例意图唤醒）**：第二实例写入共享负载并置位事件后，额外向主实例窗口类 `DeskMatBarWindow` 投递 `WM_NULL` 唤醒阻塞在 `GetMessageW` 的消息循环，避免转发意图（`--open` / `--set-config`）滞留到下一次偶然的窗口消息才被 `poll_intent` 读取；真实桌面进程冒烟已验证 `--set-config` 立即生效。

### 安全

### 破坏性变更

- **core `Plugin` 适配器 trait（内部接口，非第三方稳定 ABI）**：原松散字符串入口 `on_event(&str, &str)` 移除，替换为类型化 `on_app_event(&AppEvent)`。迁移：适配器实现者改为实现类型化入口，事件名与负载编码交由各层跨边界适配器负责；测试替身与契约断言已同步。pre-1.0 阶段不保留旧名兼容。

## [0.1.0] - 2026-12-27

首个公开骨架版本。当前处于 **pre-1.0**，公开 API 尚未稳定，阶段推进过程中可能调整。

### 新增

- **core（领域层）**：领域 trait、值对象与纯决策模型，含事件目录 / 负载 schema、请求-响应信封、
  配置存储端口与内存实现、配置 schema 校验与非法值拒绝、配置版本迁移链、事件总线（FIFO 顺序 +
  有界队列背压）、周期任务端口、声明式启动计划模型、诊断快照 core 模型与脱敏规则；core 零平台依赖。
- **platform-win32（平台适配器）**：Win32 实现，所有 `unsafe` 收口在本 crate。
- **shell（组装层）**：组装根、消息循环与跨层接线；日志落盘与轮转、文件型配置存储、崩溃记录与
  安全模式、托盘 / 自动更新 / 遥测特征开关骨架。
- **plugin-wasm（插件引擎）**：L1 wasmtime 运行时骨架（ADR-0004）。
- **xtask（统一任务入口）**：格式、clippy、测试、文档、许可证、依赖白名单与数量、公开 API 基线、
  特性组合、分层边界等门禁，统一经 `cargo xtask` 编排。
- **工程化**：钉定 MSRV 1.98；依赖白名单与每 crate 第三方直接依赖上限；公开 API 基线 `api.txt`；
  ADR-0001～0004 记录插件 ABI、快照归档、异步运行时选型、WASM 引擎归属。

### 破坏性变更

- pre-1.0 阶段不承诺公开 API 稳定；后续阶段对 trait、类型与字段的调整可能不另行保留兼容旧名。
- 插件 ABI 以 ADR-0001 决策为准；WIT 绑定、host function 与故障隔离尚未接线，运行时契约后续可能修订。

### 废弃

- 暂无。

### 移除

- 暂无。

### 修复

- 暂无。

### 安全

- 暂无。

[0.1.0]: https://gitee.com/futbyte/DeskMat
