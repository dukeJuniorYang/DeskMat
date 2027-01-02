# 主栏（AppBar）真机验收表

本表把主栏相关 checklist 条目（I2.1 / I2.2 / I2.3 / I5.1 / I5.2 / 溢出分页）落成可在真机上勾选的验收项，
并记录 `scripts/run-appbar-acceptance.ps1`（几何 / 截图 / 生命周期）与 `scripts/run-appbar-a11y.ps1`（读屏双通路）的自动化覆盖范围与已实测结论。

- 脚本：`scripts/run-appbar-acceptance.ps1`（几何与截图）、`scripts/run-appbar-a11y.ps1`（读屏）
- 证据目录：`docs/acceptance/`（本地证据，`.gitignore` 已排除，不入库）
- 运行：`pwsh scripts/run-appbar-acceptance.ps1 -Capture`（默认部署 32 个 `acceptNN` 场景插件）
- 读屏：`pwsh scripts/run-appbar-a11y.ps1 -Plugins 6`（溢出「更多」格用 `-Plugins 32`）

## 一、脚本自动覆盖（无需人工）

| 项 | 判据 | 对应条目 |
| --- | --- | --- |
| 栏厚与缩放 | 窗口宽 = 48 × 系统 DPI / 96 | I5.2 |
| 窗口 DPI | `GetDpiForWindow` = 系统 DPI | I5.2 |
| 贴边 | 窗口右缘 = 屏幕右缘 | 布局 |
| 让位 | 窗口左缘 = 缩后工作区右缘（AppBar 保留区生效） | 布局 |
| 纵向铺满 | 窗口顶/高 = 工作区顶/高 | 布局 |
| 截图可读 | 主栏条带近黑占比 < 98%（否则“桌面没在渲染，截图不能当证据”） | 目视前置条件 |
| 优雅关闭 | `WM_CLOSE` 后进程退出且 AppBar 保留区撤销（gap 回 0） | 生命周期 |

脚本还会自动判别二进制新旧：源码比 `target/{release,debug}/deskmat.exe` 新时先重编，避免拿过期产物验收。

## 一之二、读屏自动覆盖（`scripts/run-appbar-a11y.ps1`，无需人工）

脚本从**另一个进程**按两条真实读屏通路读主栏，C# 类 `Win32.Reader.Read(hwnd, timeoutMs)` 里先轮询 MSAA 逐项出现、再在同一个托管方法里取 UIA 树（UIA 首次 `FromHandle` 就定死该 HWND 的 provider 并缓存，早查会把「当时还没有」缓存成「永远没有」）。

| 项 | 判据 | 对应条目 |
| --- | --- | --- |
| MSAA 逐项（NVDA 通路） | `AccessibleObjectFromWindow` + `AccessibleChildren` 的子元素数 = 当前页槽位数 | I2.1 |
| UIA 逐项（讲述人通路） | `AutomationElement.FromHandle(...).FindAll(Children)` 元素数 = 当前页槽位数 | I2.1 |
| 名称非空 | 每个子元素名称含插件显示名，运行态带语言化状态文案 | I2.1 |
| 几何合理 | 每个子元素横向落在栏厚内、纵向落在工作区内 | I2.1 |
| 「更多」格名称 | 溢出场景下列末槽位名称为 `更多 {n} 项` / `More ({n})` | I2.1 / 溢出分页 |

## 一之三、保留区稳定性（`scripts/run-reserve-check.ps1`，无需人工）

自动隐藏开启后反复贴边，**保留区厚度必须恒定**：早先在收起时把保留区压成细条，每次贴边都让工作区宽度摆动一次，系统随即广播位置变化，桌面上的最大化窗口跟着重排——这正是「调试主栏时其他窗口被挤乱」的根因。

| 项 | 判据 | 对应条目 |
| --- | --- | --- |
| 保留区宽度等于屏宽减栏厚 | 工作区宽 = `SM_CXSCREEN` − 栏厚 | P1 / P2 |
| 显示态栏体贴住屏幕右缘 | 贴边唤出后窗口右缘 = 屏幕右缘（栏厚 72@150%，左缘 2184） | P1 |
| 收起时栏体滑出屏幕 | 离开后窗口左缘 = 屏幕右缘 − 边条（150% 下 2253），右缘越过屏幕 | P2 |
| 贴边 10 轮工作区不变 | 每轮贴边/离开后工作区恒为同一矩形（`0,0,2184,1432`@150%） | P2 |
| 强杀后工作区自动恢复 | `Stop-Process -Force` 后 1.5s 内工作区回到无 DeskMat 时的基线（不留僵尸保留区） | P5 |
| 预览模式不占用桌面 | `--no-appbar` 启动后主栏可见、工作区仍等于基线 | P4 |
| 预览模式栏体仍贴屏幕右缘 | 预览下窗口右缘 = 屏幕右缘（不注册保留区也要贴边） | P4 |

占满边缘的注册失败路径由独立测试二进制覆盖（进程在建窗口前声明 per-monitor v2，避免 DPI 虚拟化把坐标系搅乱）：`cargo test -p deskmat-platform-win32 --test appbar_reserve`，两个用例分别是「注册扣栏厚、撤销复原」与「同边缘已占满 → 明确错误且无残留」。

## 一之三之二、悬停浮层（`scripts/run-flyout-check.ps1`，无需人工）

停在插件格上超过 350ms 要弹一枚「名称 / 状态 / 动作提示」小窗，移开即收；它不能抢焦点、不能盖住主栏、同一次会话只用一个窗口。

| 项 | 判据 | 对应条目 |
| --- | --- | --- |
| 悬停插件格弹出浮层 | 指针停在插件格上出现可见的 `DeskMatFlyoutWindow` | U1 |
| 落在栏体内侧且不重叠 | 浮层右缘 = 栏体左缘（150% 下 `2184,653–2184,779`） | U1 |
| 宽度与高度符合文本口径 | 宽 60–500、高 40–200 物理像素（`max_width 280` 逻辑按 DPI 放大） | U1 |
| 不抢焦点 | 扩展样式含 `WS_EX_NOACTIVATE`（0x08000000） | U1 |
| 同一时刻只有一个浮层 | 可见浮层窗口数 = 1 | U1 |
| 移动后复用同一窗口 | 格内再挪 24px，句柄不变（不新开窗） | U1 |
| 指针移开后收起 | 移开 3s 内不可见 | U1 |

探测口径：主栏整列**垂直居中**，脚本从栏体中点向两侧按 8px 扩散试探（只有 1 个插件时命中点在 y≈683 而非栏顶），第一次弹出即认定命中；本机只有 1 个插件，所以「换格复用」按格内 24px 位移验证并在详情里写明实际位移。浮层内容与落点由 core `flyout` 6 条单测 + platform `flyout_window` 3 条单测覆盖，交互链路另有 `cargo test -p deskmat-platform-win32 --test flyout_hover` 两条（真实 `SetCursorPos`，不能用 `PostMessage(WM_MOUSEMOVE)` 伪造——`TME_LEAVE` 会立刻判定指针不在窗口内并撤掉定时器）。

## 一之三之三、徽标与进度（U3，像素回归覆盖，无需人工）

插件经 `PluginContext::set_badge` / `set_progress` 自报状态后，角标数字要压在图标右上角、进度条贴在格底；未授予能力时一律不画。

| 项 | 判据 | 对应条目 |
| --- | --- | --- |
| 徽标落色 | 徽标矩形底部 1/4 处取像素 = 强调色（文字居中画不到那里） | U3 |
| 徽标位置 | 徽标 `y` < 图标 `y`（向上顶出图标外沿） | U3 |
| 确定态进度 | 进度左 1/4 = 强调色、右 3/4 = 轨道色（`Progress::permille(500)` 填一半） | U3 |
| 不确定态进度 | 两端 = 轨道色、中点 = 强调色（居中短条，不落动画） | U3 |
| 无徽标项不误画 | 该格上沿像素 = 栏体底色 | U3 |
| 未授予能力不落状态 | 未 `grant` 时 `bar_items()` 的 `badge`/`progress` 仍为 `None`，`ui_revision()` 不动 | U3 |
| 授予后回传 | `set_badge(Some(7))`/`set_progress(Some(0.5))` 后 `bar_items()` 读得到、修订号 +1 | U3 |

覆盖方式：像素回归 `painted_bar_draws_badge_and_progress`（`cargo test -p deskmat-platform-win32 --lib painted_bar_draws_badge_and_progress`，带 `DESKMAT_BAR_PREVIEW=<path>.bmp` 可导出渲染图人工比对）+ shell 端到端 `bar_items_carry_badge_and_progress_written_through_owned_context`（`cargo test -p deskmat-shell bar_items_carry`）。**本机真机无法覆盖**：唯一插件 `hello` 的 wasm 挂载失败（`loaded:1 failed:1`），插件跑不起来就没人调 `set_badge`。

## 一之三之四、项集刷新保页与读屏去重播（U3 副作用收口，真窗口回归）

插件自报角标 / 进度会触发主栏重建项集；重建**不得**移动用户当前所在的溢出页，也**不得**反复重播读屏。

| 项 | 判据 | 对应条目 |
| --- | --- | --- |
| 同序列刷新保页 | 40 项、点「更多」翻到第 1 页后只改角标，`bar_page()` 仍为 1 | U3 |
| 只改角标不重播 | 同上操作后 `a11y_announces()` 不变（角标不进名称签名） | U3 |
| 名称变化必须重播 | 改 `label` 后计数 +1，且页码仍为 1 | U3 |
| 换序列回零页 | 40 项整体换成另一组 `key`（等价装/卸/换位），`bar_page()` 回 0 | U3 |
| 连续进度不重播 | 单插件连续 5 次 `set_progress`，播报计数不动 | U3 |

覆盖方式：`cargo test -p deskmat-platform-win32 --test bar_items_update`（2 条真窗口用例，进程在建窗口前声明 per-monitor v2）；判页逻辑本身另有 core 单测 `same_sequence_ignores_state_but_tracks_keys`、`retained_page_keeps_page_when_only_state_changed`、`name_signature_tracks_only_announced_fields`。

## 一之三之五、插件通知（U3b，`scripts/run-notify-check.ps1`，无需人工）

插件 `notify` 的内容必须先过 core 校验再落到托盘气泡，未授予能力时**不许静默**。

| 项 | 判据 | 对应条目 |
| --- | --- | --- |
| 授予后真弹气泡 | `--notify-probe "标题\|正文"` 启动后日志出现「通知自检：气泡已弹出」，等价 `Shell_NotifyIconW(NIF_INFO)` 返回成功 | U3b |
| 不出现失败记录 | 同次运行不得出现「通知自检：气泡弹出失败」 | U3b |
| 主栏正常起来 | 预览模式（`--no-appbar`）下 `DeskMatBarWindow` 存在，不注册保留区 | U3b |
| 未授予明确失败 | shell 单测 `notify_is_rejected_without_capability_then_queued_after_grant`：返回 `PermissionDenied`、队列空、被拒计数 +1 | U3b |
| 内容非法拒绝 | 同一用例：标题清洗后为空返回 `InvalidArgument`，不占队列 | U3b |
| 队列封顶 | `notify_queue_drops_oldest_when_full`：连发 `NOTIFY_PENDING_MAX + 2` 条只留 8 条、丢最旧 2 条并计数，派发时仍只弹一条 | U3b |
| 同插件积压合并 | `notify_from_same_plugin_coalesces_into_one_popup`：3 条合成「名称：3 条新通知」，正文取最新一条，合并后不留残条 | U3b |
| 字段组装正确 | platform 单测 `balloon_data_carries_title_body_and_info_flags` + `fill_field_truncates_and_keeps_terminator` | U3b |

覆盖方式：`pwsh scripts/run-notify-check.ps1`（4 项，已并入 `run-desktop-acceptance.ps1` 的 `notify` 阶段）；单测侧 core 9 条（`notify::tests`，含 3 条合并口径）+ platform 2 条 + shell 4 条。气泡样式由系统决定（Win11 会把 `NIF_INFO` 气泡转成通知中心提示），脚本只断言「系统接受了这次弹窗请求」。

## 二、人工目视（本机 1 显示器 150%）

在脚本部署场景后（`-NoLaunch` 可只铺场景，不启动），看主栏图标列：

- [ ] **I5.1 多分辨率图标**：奇数号 `acceptNN`（多尺寸 `.ico`）与偶数号（64×64 `.png`）图标都清晰，150% 下无锯齿/无糊边
- [ ] **I5.1 占位降级**：不提供图标（或格式不支持）的项显示确定性配色的首字母占位块，不出现空洞
- [ ] **溢出分页**：32 项 > 单列容量（150% 下 26 格），列末出现「更多」格（三小方块），点击 / Enter 翻页，末页再翻回到第 0 页，翻页时不会误激活插件
- [ ] **I2.3 运行指示**：运行中的项图标下有指示条；停用后指示条消失（在设置面板或右键菜单停用任一已挂载插件观察）
- [x] **I2.4 禁用态灰化（U2）**：停用 / 加载失败的插件图标降饱和并按 40% 混回栏体底色，占位块两层同口径，禁用格不画悬停胶囊；已由像素回归 `painted_bar_greys_out_disabled_item_and_skips_hover` 自动覆盖（`DESKMAT_BAR_PREVIEW=<path>.bmp` 可导出渲染图人工比对，同一目录另存 `bar-idle.bmp`）
- [x] **U3 徽标 / 进度**：徽标数字（`1..=99` 直显、`>99` 收成 `99+`、`0` 不画）压图标右上角，进度条在格底，不确定态为居中短条；已由像素回归 `painted_bar_draws_badge_and_progress` 与 shell 端到端 `bar_items_carry_badge_and_progress_written_through_owned_context` 自动覆盖（导出图见 `%TEMP%\deskmat-badge-preview.png`）
- [x] **U3b 插件通知**：授予 `notify` 后插件调用弹出托盘气泡（Win11 表现为通知中心提示），未授予时调用方拿到 `PermissionDenied` 且日志有 warn；真机由 `scripts/run-notify-check.ps1` 4 项全 PASS 覆盖（`cargo xtask desktop -Only notify` 可单跑）
- [ ] **I2.1 读屏播报**（需讲述人 / NVDA，脚本已覆盖树结构，此项只听声音）：Tab 逐项移动时读出「显示名 + 语言化状态」，语言切到 en 后状态文案随之变化；翻到「更多」格时读出「更多 N 项」
- [ ] **I2.2 键盘**：Tab / Shift+Tab 在图标间循环，Enter / 空格激活，Esc 收起焦点

## 三、本机无法覆盖，需另找环境

- [ ] **I5.2 100% 与 200% 缩放**：本机固定 150%（DPI 144），另需 96 / 192 缩放的机器或虚拟机
- [ ] **I5.2 多显示器（含负坐标副屏）**：本机单显示器；脚本侧已就绪——`scripts/run-edge-matrix.ps1` 会自动探测各屏矩形与任务栏边并按实测环境断言，本机因只有 1 块屏把该项如实标 `SKIP`；需接一块摆在主屏左侧（负坐标）的副屏后复跑，验证 `WM_DPICHANGED` 建议矩形与话栏不越界
- [ ] **左 / 上 / 下任务栏**：同上脚本，`-ExpectTaskbarEdge bottom|left|right` 声明期望边、与实测不符即 FAIL；本机任务栏在底部，其余两种形态需改系统任务栏位置后复跑（任务栏到右边时「同侧两条栏叠加」口径含混，脚本会标 `SKIP` 并提示换边）
- [ ] **I2.1 真实讲述人 / NVDA 播报**：脚本已能从另一进程证明 MSAA 与 UIA 双通路的逐项对象、名称、几何都成立（含「更多」格名称），但「声音是否可听、语序是否自然」仍需人耳听测

## 四、执行记录

### 2027-01-02 · 插件通知（同机 150%，唯一插件 `hello`）

- 命令：`pwsh -NoProfile -File scripts/run-notify-check.ps1` → **4/4 PASS**（`Shell_NotifyIconW` 返回成功，日志新增 1 条「气泡已弹出」）
- 单测：core `notify::tests` 6 条（空标题拒绝 / 只有标题 / 控制字符折叠 / 超长按字符截断 / 恰好上限不截 / 常量对齐 63·255）+ core `tray::tests::default_show_notification_reports_unsupported`；platform `balloon_data_carries_title_body_and_info_flags` + `fill_field_truncates_and_keeps_terminator`；shell `notify_is_rejected_without_capability_then_queued_after_grant` + `notify_queue_drops_oldest_when_full` + `notify_probe_args_parses_spec_and_ignores_absence`
- 走宿主自检而非插件自报的原因：本机唯一插件 `hello` 的 wasm 挂载失败（`loaded:1 failed:1`），没人能调 `notify`；故加 `--notify-probe "标题|正文"`，让宿主在装好托盘后自己弹一条，验的是同一条通路（core 校验 → `NotificationSink` → `App` 派发 → `TrayHost::show_notification`）
- 口径确认：`PluginContext::notify` 保留原签名（WASM guest 拿不到返回值），真实失败回报走新增的 `notify_result -> Result<()>`；未授予返回 `PermissionDenied` 并计 `rejected`，不是静默丢弃
- 冒烟：`deskmat.exe --no-appbar --notify-probe "同步完成|3 项已更新"` 起进程 → 日志「通知自检：气泡已弹出」→ WM_CLOSE 优雅退出，无残留

### 2027-01-02 · 项集刷新保页与读屏去重播（同机 150%）

- 命令：`cargo test -p deskmat-platform-win32 --test bar_items_update` → **2 passed**（3.83s）
- 用例 1 事实：窗口 72×1400、40 项（每页 20 项 + 「更多」格 = 2 页）；从 y=1392 向上扫，点到「更多」格翻到第 1 页；只改角标后 `bar_page()` 仍 1、`a11y_announces()` 不变；改 `label` 后计数 +1 且页码仍 1；换成另一组 key 后回 0
- 用例 2 事实：单插件连续 5 次 `set_progress`（100‰→500‰），播报计数完全不动
- 定位过程：先在 `set_bar_items_inner` 里看到 `bar.page = 0` 与无条件的 `publish_bar_a11y`——这两行在「只有主题/语言切换才刷新」时无害，但 U3 让插件状态变化也走同一条路，于是每次角标刷新都会把分页打回第一页并重播读屏。修法是把判断下沉成 core 纯函数（`same_sequence` / `retained_page` / `name_signature`），平台层只调用，并加 `bar_page()` / `a11y_announces()` 两个探针让回归可断言

### 2027-01-02 · 徽标与进度（同机 150%，唯一插件 `hello`）

- 命令：`cargo test -p deskmat-platform-win32 --lib painted_bar_draws_badge_and_progress` → **1 passed**（50 filtered）；`cargo test -p deskmat-shell bar_items_carry` → **1 passed**（123 filtered）
- 渲染图：72×300 栏体，项 0 带徽标 5 + 50% 进度（蓝底白字角标在图标右上、格底进度左蓝右灰），项 1 只带不确定态进度（两端轨道色、中点蓝色短条），导出 `%TEMP%\deskmat-badge-preview.png`（3× 放大，216×900）
- 真机链路未覆盖的原因：本机唯一插件 `hello` 的 `plugin.wasm` 挂载失败，插件不运行就没人调 `set_badge`；因此状态回传改由 shell 端到端用例证明（`HostPluginContext` → 共享槽 → `RegistryEntry::bar_items` → `BarItem.badge/progress` → `ui_revision`）
- 口径确认：`App` 在 `dispatch_pending_events()` 之后比一次 `registry.ui_revision()`，只有变化才 `refresh_bar()`；同值重复写入不推进修订号，避免消息循环空转时反复重载图标
- 冒烟：`deskmat.exe --no-appbar` 起 8s 存活、日志无 WARN/ERROR、退出后无残留进程

### 2027-01-02 · 悬停浮层（同机 150%，唯一插件 `hello`）

- 命令：`pwsh -NoProfile -File scripts/run-flyout-check.ps1` → **7/7 PASS**
- 事实：栏体 `2184,0–2256,1432`（宽 72）；命中指针 `(2220,716)`；浮层 `2016,653–2184,779` = 168×126 物理像素，右缘 2184 与栏体左缘重合、不重叠；扩展样式含 `WS_EX_NOACTIVATE`；可见浮层数 1；格内再挪 24px 后句柄不变（`2232128`）；移开 3s 内不可见
- 浮层内容看板：`Hello Demo` / `已停止` / `点击打开插件`（`%TEMP%\deskmat-flyout.png` 3× 放大留存）
- 定位过程：首轮 FAIL 时 trace 显示 `WM_MOUSEMOVE` 全覆盖但 `hovered=None`，加一条项集 trace 后确认 `set_bar_items items=1 thickness=72 length=1432 dpi=144 icon=36`——**栏上有 1 项，只是整列垂直居中在 y≈683**，而脚本从栏顶 12 往下扫，根本没扫到格子。修的是脚本探测口径（中点向两侧扩散），不是产品代码
- 另一处写进测试注释的坑：`PostMessageW(WM_MOUSEMOVE)` 不能用来测悬停——`TrackMouseEvent(TME_LEAVE)` 会立刻判定指针不在窗口内，`WM_MOUSELEAVE` 当场撤掉刚设的定时器，必须 `SetCursorPos` 真移指针

### 2027-01-01 · 单显示器 150%（DPI 144，2256×1504，工作区 2256×1432）

- 场景：32 个 `acceptNN` 插件（16 个多尺寸 `.ico` + 16 个 64×64 `.png`）+ 内置 hello 示例，共 33 项
- 几何 5 项全部 PASS：窗口 `(2184,0) 72×1432 DPI=144`、栏厚 72 = 48×1.5、窗口右缘 2256 贴屏幕右缘、窗口左缘 2184 = 缩后工作区右缘、纵向铺满 1432
- 截图：`docs/acceptance/appbar-20270101-010801.png`（栏厚+16 条带，近黑占比 13.9%，可见 25 个彩色图标 + 列末「更多」格）
- 优雅关闭 PASS：`WM_CLOSE` 后进程退出，AppBar 保留区撤销

### 2027-01-01 · 读屏双通路（同机 150%）

- 场景 A（6 个插件）：`pwsh scripts/run-appbar-a11y.ps1 -Plugins 6` → 五项全 PASS（MSAA 7 个、UIA 7 个 = 容器 1 + 槽位 6）
- 场景 B（33 项溢出）：`-Plugins 32` → 主栏 `(2184,0) 72×1432`，当前页 **26 个槽位**（25 项 + 列末「更多 8 项」），MSAA 26 / UIA 26、空名称 0 个、横向越界 0 个、「更多」格名称 = `更多 8 项`，五项全 PASS
- 结论：MSAA（NVDA 通路）与 UIA（讲述人通路）都能从**另一个进程**逐项读到——根为 `ToolBar`、项为 `Button`、名称带语言化状态；「更多」格不再是读屏死角
- 环境提示：debug 产物下 32 个 wasm 插件启动极慢（本例约 9 分钟才出主栏窗口，CPU 单核持续打满）——每个实例各自建 wasmtime `Engine`、debug 未优化编译 guest；脚本默认 `-WaitSeconds 240` 对溢出场景不够，需放宽或改用 release 产物

### 本次验收抓到的问题（已在同一批次修复）

1. **图标列画到窗口外（真机从未显示过图标）**：`BarLayout` 把「栏厚（横向）」与「栏长（纵向）」混为一个 `thickness` 参数，
   平台层传入客户区高度（1432），于是 `BarMetrics::width` 被算成 1420，绘制时 `x = rect.x + (rect.w - icon)/2 ≈ 695`，
   图标全部落在 72px 宽的窗口之外；栏体底色/分隔线正常，所以只表现为「空条带」。
   修复：`BarLayout::new(count, thickness, length, dpi)` 拆成两轴——`thickness` 只决定图标边长与可点击宽度，
   `length` 决定容量与纵向居中；平台层分别传客户区宽/高。新增回归测试 `tile_rect_is_horizontal_centered_inside_thickness`
   （72 厚 1432 长、150% 下断言格宽 60、`x = 6`、格子在栏宽内）。core 单测 174→175，API 1206→1208。
2. **验收脚本优先用 release 产物，而 release 可能过期**：旧 `target/release/deskmat.exe`（2026-12-29 构建）不含后续切片，
   跑出来的条带「有底色无图标」曾被误判为绘制 bug。修复：脚本在 release/debug 里挑最新，并在源码更新时先重编。
3. **条带截图曾拍到整屏 / 全黑**：改为只截「栏厚+16」的条带并做近黑判定，避免把桌面未渲染的截图当证据。

## 五、复跑方式与门禁位置

九套真机脚本已经由一个入口串起来（`icon / geometry / edges / a11y / autohide / reserve / flyout / tray / console`），本地提交前跑一次即可：

```powershell
cargo xtask desktop
```

只跑其中几套（几何最慢：debug 下 32 个 wasm 插件约 9 分钟）：

```powershell
cargo xtask desktop -Only autohide,tray
```

静态门禁与真机验收一起跑（`--desktop` 是显式开关，不加就仍是纯静态门禁）：

```powershell
cargo xtask gate --desktop
```

`gate` 默认**不**包含真机验收：CI runner 是无人会话，起不了 GUI。`cargo xtask desktop` 与 `scripts/run-desktop-acceptance.ps1` 都会先判环境，检测到 `CI`、非交互会话或 `Services*` 会话时打印一行说明并跳过（退出码 0），不会把「跑不了」误报成「不通过」。

单跑某一套时：

```powershell
pwsh scripts/run-appbar-acceptance.ps1 -Capture
```

只铺场景不启动：加上 `-NoLaunch`；验完清理场景插件：加上 `-Clean`（只清 `accept*` 目录）。
若中途强杀 DeskMat、工作区右侧少了栏厚那么多，说明残留了陈旧 AppBar 保留区：重跑并让它优雅关闭，或重启桌面会话。

## 六、外观对齐系统任务栏（2027-01-01）

目标：同壁纸背景下，主栏与 Win11 任务栏在**颜色、图标尺寸、图标位置、运行指示、自动隐藏**上一致。

### 对照基线（本机 1 显示器 150%，DPI 144，屏幕 2256×1504）

| 观察项 | Win11 任务栏实测 | DeskMat 主栏目标值 | 令牌/实现位置 |
| --- | --- | --- | --- |
| 栏厚 | 72 物理 = 48 逻辑 | 72 物理（`BAR_THICKNESS=48` × 1.5） | `core/autohide` + shell `scale()` |
| 按钮格 | 66×72 物理，pitch 无空隙 | 66×72（`BarMetrics::slot` = 72，格宽 = 栏厚） | `core/bar.rs` |
| 图标 | 36 物理 = 24 逻辑，双向居中 | 36×36，`x=18`、格内垂直居中 | `core/bar.rs::icon_rect` |
| 背景 | 壁纸模糊 + 主题压色（采样 `#D0E5F4` 一类） | `BitBlt` 快照 → 盒式模糊 → 压色（浅 `#F3F3F3`/0xCC） | `platform/backdrop.rs`、`core/backdrop.rs`、`core/skin.rs` |
| 悬停 | 半透明胶囊（内缩、圆角） | `hover_rect` 内缩、圆角 4，`hover_solid()` 预混实色 | `core/skin.rs::hover_solid` |
| 运行指示 | 贴图标靠屏幕内侧的竖向细胶囊 | 16×3（150% 得 24×5），中性 `#5C5C5C`；前台项取强调色 | `core/bar.rs::indicator_rect`、`core/skin.rs::indicator_for` |
| 焦点环 | 仅键盘操作时出现 | 仅 `WM_KEYDOWN` 后绘制，鼠标点击不画 | `platform/window.rs::focus_visible` |
| 自动隐藏 | 默认关闭；开启后指针贴边唤出、延迟 400ms 收起 | 同口径，`bar.auto_hide` 配置开关，隐藏后保留区收成 2 逻辑像素贴边条 | `core/autohide.rs`、shell `apply_auto_hide_reserve` |

### 无人工自动覆盖

- **像素级绘制断言**（platform 单测 `painted_bar_draws_hover_pill_and_accent_indicator_like_taskbar`）：把图标列画进内存 DIB 后逐像素核对——悬停胶囊色 = `tokens.hover`、前台项指示条 = 强调色、后台项 = 中性灰、未运行项该位置仍是栏体基色。设 `DESKMAT_BAR_PREVIEW=<路径>.bmp` 时还会落一张渲染图（含无悬停的静止态）供人工比对，正常测试不产生文件。
- **几何与配色单测**：`core/bar.rs`（图标/格距/胶囊位置/内缩）、`core/skin.rs`（三套皮肤、实色混叠、指示条取色）、`core/backdrop.rs`（模糊与压色）、`core/autohide.rs`（状态机与延迟）。
- **对照图**：`artifacts/bar-vs-taskbar.png`（同壁纸任务栏 1:1 条带 + 主栏渲染图并排），另 `artifacts/bar-physical.png` 为真机整栏截图（含背景快照底色）。

- **自动隐藏脚本**（`scripts/run-autohide-check.ps1`，2027-01-01 起）：脚本临时把 `bar.auto_hide` 打开、启动实例，按「隐藏态几何 → 保留区 → 贴边唤出 → 完整占位 → 400ms 内不收起 → 自动收起」八项核对，结束时还原配置并优雅关闭。八项判据见下节实测记录。
- **exe 资源脚本**（`scripts/run-icon-check.ps1`，2027-01-01 起）：3 项——`assets/deskmat.ico` 含多尺寸条目、从 `deskmat.exe` 里提取 32×32 图标中心像素为品牌蓝 `rgb(0,120,212)`、`FileVersionInfo` 读回 `ProductName` 与 `FileVersion`。本机 3/3 PASS；引用 `build.rs` 找不到 `rc.exe` 时只告警跳过，这几项就会 FAIL，用来把「真带图标」锁住。
- **任务栏 / 多屏矩阵脚本**（`scripts/run-edge-matrix.ps1`，2027-01-01 起）：先探测（`ABM_GETTASKBARPOS` / `EnumDisplayMonitors` / `SPI_GETWORKAREA`），再断言「工作区只在任务栏那条边扣减」「工作区落在主显示器内」「DeskMat 运行后只多扣一个栏厚且贴屏幕右缘」「负坐标屏矩形互不重叠且负坐标原样保留」。环境不满足的项标 `SKIP` 并写明复跑条件，不算 PASS。

## 一之四、exe 图标资源（`scripts/run-icon-check.ps1`，无需人工）

| 检查项 | 判据 |
| --- | --- |
| ico 多尺寸 | `assets/deskmat.ico` 目录 6 条：16 / 24 / 32 / 48 / 64 / 256 |
| exe 真带图标 | 从 exe 提取 32×32 位图，中心像素为品牌蓝 `rgb(0,120,212)` |
| 版本信息 | `FileVersionInfo` 读回 `ProductName=DeskMat`、`FileVersion=0.1.0`（数字 ID `1 VERSIONINFO`，字符串资源名会让属性面板全空） |

### 仍需真机目视 / 特定条件

- [ ] **悬停胶囊与运行指示条的真机像素**：本机唯一插件 `hello` 扫描结果为 `loaded:1 failed:1`（wasm 未挂载），项 `enabled=false` 时按设计不画悬停、点击不激活，因此指示条只在像素单测里验过；需一个能真正挂载的插件观察真机效果
- [ ] **壁纸更换后的底色**：背景快照在窗口显示前抓取，换壁纸后需重启进程才重抓（同主题切换只重压色、不重抓屏）
- [x] **自动隐藏动态过程**：已由 `scripts/run-autohide-check.ps1` 八项全 PASS 覆盖（见下节）

### 2027-01-01 · 自动隐藏实测（同机 150%，栏厚 72，边条 3）

| 检查项 | 实测 |
| --- | --- |
| 主栏出现 | `DeskMatBarWindow` 可见 |
| 隐藏后只剩边条 | `bar left=2253`（屏幕右缘 2256 − 边条 3） |
| 隐藏时保留区收窄 | 工作区右缘 2253（= 边条贴屏幕右缘） |
| 贴边立刻开始滑出 | 指针移到 2255 后 400ms 内已开始滑动（实测 50ms 内即动） |
| 滑出后完整占位 | `left=2184`（= 2256 − 72） |
| 展开时保留区恢复 | 工作区右缘 2184 |
| 400ms 内不收起 | 指针移开 250ms 时仍 `left=2184` |
| 延迟后自动收起 | 指针移开后自动回到 `left=2253` |

滑动轨迹抽样（每 50ms 一次）：`2253 → 2245 → 2237 → 2221 → 2189 → 2184`，约 250ms 走完整个栏厚，与任务栏自动隐藏的节奏一致。

本批验收抓到并修掉的两个问题：

1. **开启自动隐藏后不会自己收起**：收起依赖 `WM_MOUSELEAVE`（指针先划过栏体一次才有离开跟踪），启动时指针从未进入栏体，于是永远保持展开。修复：`set_auto_hide` 在启用时立刻排一次收起定时器，与「任务栏一开就收」一致。
2. **保留区贴错边，屏幕边缘留下死区**：`apply_auto_hide_reserve` 原先以**工作区**右缘为基准，而工作区此时已扣掉栏体自己的 72 物理像素占位，于是收窄后的边条被放到 2181（离屏幕右缘还有 69px 空档），展开时又退回 2109。修复：新增 `platform-win32::screen_area()`（`SM_CXSCREEN`/`SM_CYSCREEN`），改用 `right_edge_bounds(thickness, 屏幕右缘, …)` 钉住屏幕右缘；`WM_DPICHANGED` 的重排路径同样改用它，避免同源错位。



### 2027-01-02 · 界面布局口径（L-1 / L-2 / L-3）

用户实测反馈两条现象后定案的三条口径，全部由 `scripts/run-panel-check.ps1` 断言（已并入 `cargo xtask desktop` 的 `panel` 阶段，十一阶段）：

| 口径 | 断言 | 本机实测（预览模式，屏宽 1504，150%） |
| --- | --- | --- |
| L-1 主栏只在屏幕右侧 | 栏体右缘 = 屏幕右缘（容差 2px） | 栏体 `(1456,0) 48x955`，右缘 1504 = 屏宽 |
| L-2 其它界面不影响别人 | 打开面板前后工作区矩形不变 | `0,0 1504x955` → `0,0 1504x955` |
| L-2 其它界面不影响别人 | 打开面板前后别人的窗口矩形不变 | 探针窗口 `(-8,-8) 1520x971` → 同值 |
| L-3 每个界面独立 | 面板 `GWLP_HWNDPARENT` 为空 | `0`（不再是主栏的 owned 窗口） |
| L-3 每个界面独立 | 面板是普通应用窗口 | `WS_EX_APPWINDOW=True`、`WS_EX_TOOLWINDOW=False`、`ex=0x40100` |
| L-2 普通界面位置 | 面板居中于工作区（偏差 ≤2px） | 面板 `(532,252) 440x450`，中心 `(752,477)` / 工作区中心 `(752,478)` |

改造前的实测（同一台机器，改前代码）：工作区与他人窗口矩形同样不变，但面板 `974,100 440x450` 贴右缘、`owner=0x350496`（主栏）——即「不是重排，是遮挡 + owner 粘连」。改造后 owner 归零、`WS_EX_TOOLWINDOW` 换成 `WS_EX_APPWINDOW`、落点由 `SM_CXSCREEN − 440 − 90` 的写死坐标改为 `core::panel::centered` 居中于 `SPI_GETWORKAREA`。

- [x] **L-1/L-2/L-3 布局口径**：`scripts/run-panel-check.ps1` 七项全 PASS（见上表）

## 相关修复记录

- 2027-01-02：`scripts/run-panel-check.ps1` 初版枚举窗口类名只拿到首字符（`GetClassNameW` 的 P/Invoke 未声明 `CharSet.Unicode`，按 ANSI 编组只写入首字符 `D`/`C`/`M`），导致「主栏窗口没起来」「面板没出现」的假失败；`CreateWindowExW` 同样要加 `CharSet.Unicode`。另外主栏窗口刚建出来是初始 `48×67`，要等 `set_bounds` 之后才有真尺寸，断言前必须先等约 1.2s 布局。

关闭语义（配套决策 D-1，单测覆盖、无法脚本化）：`WM_CLOSE` 与 Esc 都清空三处一次性槽位（未提交编辑 / 待撤销 / 待命令行开关）再 `SW_HIDE`；窗口复用，下次打开由 shell 重新灌入持久值。平台单测 `closing_panel_discards_unsubmitted_edits` 锁住这条语义。

### 2027-01-02 · 托盘右键菜单五项（U5）与诊断导出入口（A1）

菜单内容由 core 纯函数 `tray::menu_items(&TrayMenu)` 决定，平台层只按索引映射 id（`id = 序号 + 1`），因此下面这份顺序是**契约**，改动必须同步 core 单测：

| 序号 | 菜单项 | 状态 |
| --- | --- | --- |
| 1 | 打开设置 | 左键单击图标同语义 |
| 2 | 打开命令行 / 隐藏命令行 | 分隔线不在其前；控制台可见时显示「隐藏命令行」并带勾选记号 |
| — | （分隔线） | 位于「诊断快照」之前 |
| 3 | 导出诊断快照 | → `%LOCALAPPDATA%\DeskMat\diag\diagnostic-<毫秒>.zip`，成功弹框给出绝对路径 |
| 4 | 关于 DeskMat | 弹框：版本号 `0.1.0` + 项目主页 |
| — | （分隔线） | 位于「退出」之前 |
| 5 | 退出 DeskMat | 走 `WM_CLOSE` 优雅关闭（撤销保留区） |

自动化覆盖与边界：

- 菜单顺序、「命令行」勾选态与文案切换、空文案退化、双语非空 —— core 4 条 + shell 4 条单测，不依赖真机。
- 命令派发（开关命令行、退出、菜单状态回推） —— shell 2 条单测用内存托盘替身 `FakeTray` 断言，不弹真窗。
- 真机上右键与「关于」「导出诊断」弹框属**人工目视项**：Win32 托盘的右键菜单无法用 UIA 稳定驱动（`TrackPopupMenu` 是模态循环，自动化点击不可靠），`scripts/run-tray-check.ps1` 只保留「图标元素存在 / 悬停提示带计数 / exStyle 口径」等可机检项，菜单项本身不脚本化。
- `scripts/run-tray-check.ps1` 的窗口样式断言已按 L-3 改写：原来断言「设置面板是工具窗口（`WS_EX_TOOLWINDOW` 在）」与面板改成普通应用窗口直接冲突，现在拆成两条——主栏必须带 `WS_EX_TOOLWINDOW`，面板必须带 `WS_EX_APPWINDOW` 且不带 `WS_EX_TOOLWINDOW`。
- 仍未接：`--export-snapshot` CLI 入口。第二实例启动会把意图转发给已在运行的主实例，命令行触发导出要做成「转发给主实例执行」还是「主实例不在时自行导出」尚未定。

### 2027-01-02 · 主栏右键改为弹菜单（D-4）

用户定案「与任务栏一致」：主栏右键不再是直接打开设置，而是弹菜单，且与托盘**同一份**：

| 入口 | 动作 | 落到哪个命令 |
| --- | --- | --- |
| 主栏右键 | 弹菜单（五项，第一项「打开设置」） | 选中项 → `WindowEvent::MenuCommand` |
| 托盘左键单击 | 直接打开设置面板 | `TrayCommand::OpenSettings` |
| 托盘右键 | 弹同一份菜单 | 选中项 → 托盘命令队列 |

两处最终都进 `App::handle_menu_command()`，语义不可能漂：菜单顺序仍是 core `tray::menu_items` 那份契约（设置 / 命令行 / — / 诊断快照 / 关于 / — / 退出）。

验收方式的连带变化（重要）：

- **脚本不能再模拟主栏右键**。`TrackPopupMenu` 是模态循环，`PostMessage(WM_RBUTTONUP)` 之后脚本与被测进程一起卡住。为此新增 `--open-panel` 启动自检参数（与 `--notify-probe` 同款），`scripts/run-panel-check.ps1` 改为 `--no-appbar --open-panel` 启动，本机 7/7 PASS 与改造前一致（工作区 `0,0 1504x955` 前后不变、探针窗口 `(-8,-8) 1520x971` 不变、面板 `(532,252) 440x450` 居中、`owner=0`、`ex=0x40100`）。
- **单测不触发 `WM_RBUTTONUP`**：平台层只断言「菜单状态注入后可原样读回，并按同一契约产出五项 / 两处分隔线 / 勾选态」；右键真弹菜单属人工目视项。
- `WindowEvent::SettingsRequested` 已删除（无生产方），改用 `WindowEvent::MenuCommand(TrayCommand)`；仓内引用全部更新，未留死变体。



### 2027-01-02 · 悬停胶囊与面板弹出动画（U4，同机 150%）

口径（`docs/roadmap-2027-01-01.md` §1.1 决策 D-5）：时长与曲线统一在 `core::animation`，
平台层只负责「喂真实帧间隔」和「把进度落成像素或整窗不透明度」。

| 动效 | 时长 | 驱动 | 落地方式 |
| --- | --- | --- | --- |
| 悬停胶囊 | `HOVER_FADE_MS` 120ms | `TIMER_HOVER`（16ms，仅过渡中挂表） | 客户区自绘：胶囊色按 `blend_onto(surface, hover, alpha)` 折成实色；相邻格**交叉过渡**（旧格淡出 + 新格淡入） |
| 面板弹出 | `PANEL_POPUP_MS` 150ms | `TIMER_PANEL_POPUP`（16ms） | `WS_EX_LAYERED` + 逐帧 `SetLayeredWindowAttributes`（整窗 alpha 0→255），到终点落定 255 |

三条实现约定，后续改这块别踩：

1. **只在过渡进行中挂定时器**，走完立刻 `KillTimer`。静止的主栏与面板不产生任何定时器唤醒（否则 16ms 一次的 `WM_TIMER` 会让空闲 CPU 常驻）。
2. **帧间隔取真实时间差**（`GetTickCount64` 差值），不是固定 16ms。系统合并定时器时动画总时长不变；首帧基准为 0 时按一帧标称时长补，避免把过渡一步跳完。
3. **系统关掉「显示动画」时时长传 0**（`SPI_GETCLIENTAREAANIMATION`）：`Fade` 立即到位，连定时器都不挂。这是无障碍口径，不是可选优化。

验收：

- 单测：core 9 条（缓动曲线、进度端点与单调、时长 0 立即到位、`Fade` 8 帧走完 120ms、胶囊进场/离场/相邻格交叉/同格不重启、`lerp` 夹紧）；platform 2 条——`painted_bar_fades_hover_pill_in_from_bare_surface`（像素级三段：首帧=栏体本色 → 中段半色 → 终点=胶囊实色）、`panel_pops_in_with_frame_by_frame_alpha`（`GetLayeredWindowAttributes` 逐帧读 alpha，断言单调升到 255）。
- 真机：`pwsh -NoProfile -File scripts\run-panel-check.ps1` **8/8 PASS**（较上一版新增「U4 面板弹出淡入落定后完全不透明」）。本机数据：面板 `(532,252) 440x450`、`ex=0xC0100`（APPWINDOW + **LAYERED**）、淡入结束后 `alpha=255`、工作区 `0,0 1504x955` 前后不变。
- 改动波及的旧断言：`painted_bar_draws_hover_pill_*` 与 `painted_bar_greys_out_disabled_item_and_skips_hover` 原来直接断言「悬停即画满」，现在悬停首帧是全透明的，故改为显式落定胶囊状态再断言像素——这两条测的是**最终观感**，淡入过程由新测试单独覆盖。
- 撤掉平台层那两个 `#[allow(dead_code)]` 时长常量：令牌只有一份，在 `core::animation`。

### 2027-01-02 · 设置面板数值字段改成滑块 + 数字框（U7，同机 150%）

口径（`docs/roadmap-2027-01-01.md` §1.1 决策 D-6）：滑轨 100 格、步长按区间派生；键入文本在
**回车 / 失焦 / 松手**才落定（夹区间 + 落格位 + 回填规范文本），**落定不等于写盘**；解析失败回退到
滑轨承载的上一个有效值。

| 字段 | 控件 | 区间与步长 | 落定行为 |
| --- | --- | --- | --- |
| `opacity`（不透明度） | `msctls_trackbar32` + 右对齐 `EDIT` | 0–1，步长 0.01（100 格） | 拖滑轨 → 数字框实时跟随；数字框键入 `7` → 夹到 `1`；键入 `abc` → 回退滑轨值并在状态栏报错 |
| 其它 Free 文本（`console.program` / `console.args`） | 仍是 `EDIT` | — | 任何输入都合法，schema 兜底 |
| 枚举 / 布尔 | 下拉框 / 复选框 | — | 不变 |

三条实现约定，后续改这块别踩：

1. **字段层不写盘**。保存仍由「保存」按钮或 Enter 统一触发，走 `ConfigSchema` 整批校验后落盘；数值控件只保证「交出去的永远是规范文本」，不替配置层做决定。
2. **拖动中只改草稿**。`WM_HSCROLL` 只把滑轨位置同步成数字框文本，一次拖动不会产生一批磁盘写入，Esc 丢弃仍然有效。
3. **`f64` 进不了 `Eq`**。`SettingsFieldKind` / `SettingsField` 的 `Eq` 已去掉，别再给它们加回去。

验收：

- 单测：core 11 条（区间派生拒绝退化区间与 NaN/inf、浮点 100 格往返、整数步长 ≥1 与细区间、空白/符号/单位后缀、空串与 `nan`/`inf` 拒绝、整数接受 `5.0` 拒绝 `5.5`、夹取与落格、整数取整、`commit` 幂等与越界夹取、非法步长忽略、`range_parts` 格式）；platform 1 条（`number_field_slider_and_edit_stay_in_sync`：初始 `0.8` → 第 80 格且文本 `0.8`；滑轨到 25 + `WM_HSCROLL` → `0.25`；键入 `7` 失焦 → `1`；滑轨 40 + 键入 `abc` 失焦 → 回退 `0.4` 且状态栏错误色；提交值是规范文本）；shell 1 条（`opacity` 映射成 `Number` 且 `min/max/step`、格数正确，文本 / 布尔 / 枚举不变）。
- 真机：`pwsh -NoProfile -File scripts\run-panel-check.ps1` **8/8 PASS**，面板几何 **440x450 不变**（数值行复用 `ROW_HEIGHT`，滑轨与数字框同排），`ex=0xC0100`、工作区 `0,0 1504x955` 前后不变。
- 改动波及的旧断言：shell 端到端 `settings_panel_save_writes_store_and_reaches_plugin_hook` 原以 `opacity=1.5` 验证「整批拒绝并回滚」，而数值控件已把越界夹到 `1`——改为断言「夹取后照常落盘」，整批拒绝能力仍由 `ConfigSchema::validate` 的 core 单测覆盖。

