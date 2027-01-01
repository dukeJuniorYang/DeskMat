# 托盘 / 无控制台 / 不进任务栏 · 验收表

对应需求三条（并列）：

1. 运行时不弹出 CLI 控制台界面；
2. 程序不在系统任务栏出现图标（不占任务栏按钮）；
3. 运行时在系统托盘（通知区域）显示图标。

落地口径见 `docs/architecture.md` §四「可选模块」：core 定义 `TrayHost` 端口 → platform 用
`Shell_NotifyIconW` 实现 → shell `app.rs` 持有 `Box<dyn TrayHost>`。

## 自动项（`scripts/run-tray-check.ps1`）

| 编号 | 检查项 | 判定方式 | 本机（Windows 会话 1 / 150% / 单显示器） |
| --- | --- | --- | --- |
| T1 | 不弹控制台 | 进程顶层窗口里不存在 `ConsoleWindowClass` / `CASCADIA_HOSTING_WINDOW_CLASS` / `PseudoConsoleWindow` | PASS：7 个顶层窗口、无控制台类 |
| T2 | 不进任务栏 | 所有可见顶层窗口都带 `WS_EX_TOOLWINDOW` | PASS：唯一可见窗口 `DeskMatBarWindow` |
| T3 | 托盘图标存在 | 通知区域（可见区或「隐藏的图标」溢出区）能查到名称以 `DeskMat` 开头的元素 | PASS：`DeskMat · 0/1 个插件运行中`（溢出区） |
| T4 | 悬停提示带计数 | 元素名称里能匹配 `n/m` 或 `n of m` | PASS |
| T5 | 设置面板是工具窗口 | 面板 ex-style 含 `WS_EX_TOOLWINDOW`、不含 `WS_EX_NOACTIVATE` | PASS：`exStyle=0x180` |
| T6 | 退出后无保留区残留 | 退出前后 `SPI_GETWORKAREA` 一致 | PASS：2256×1432 → 2256×1432 |
| T7 | 图标点击打开设置面板 | UIA 调用图标默认动作，10s 内面板可见 | WARN（软检查）：Shell 的托盘按钮 `Invoke` 实现差异大，自动驱动不稳定，改人工点一次 |

两条脚本前提（都踩过）：

- 图标注册到通知区域后，Shell 建出 UIA 元素有延迟，脚本轮询 30s；
- Win11 默认把**新注册**的托盘图标收进「隐藏的图标」溢出区，脚本会按 `InvokePattern` 展开
  `TopLevelWindowForOverflowXamlIsland` 再查，查完收起。想让它常驻任务栏可见区，需要用户手动
  把图标从溢出区拖出来（系统行为，非本程序可控）。

## 人工项

- [ ] 托盘图标外观：品牌蓝圆角方块 + 2×2 白色插件格，16/20/24 边长下不糊（按 `SM_CXSMICON` 绘制）
- [ ] 悬停提示随启停变化：启用一个插件后提示变为 `DeskMat · 1/1 个插件运行中`
- [ ] 左键单击图标 → 设置面板弹出并拿到键盘焦点（Tab / Enter / Esc 可用）
- [ ] 右键图标 → 菜单两项（打开设置 / 退出 DeskMat），点外部能收起（`SetForegroundWindow` + 补 `WM_NULL`）
- [ ] 菜单「退出 DeskMat」→ 进程退出且 AppBar 保留区撤销（最大化窗口铺满）
- [ ] 资源管理器重启（任务管理器「重新启动 Windows 资源管理器」）→ 图标自动回来（`TaskbarCreated`）
- [ ] 多显示器 / 100% / 200% 缩放下图标仍清晰、菜单位置跟随光标

## 已知边界

- 托盘图标是**运行时绘制**的，exe 本身还没有 `.ico` 资源（R3 打包阶段再补 `winres` / `embed-resource`）；
- 菜单只有两项（打开设置 / 退出），「显示/隐藏主栏」「暂停全部插件」等留待后续按需增加；
- `windows_subsystem = "windows"` 后 debug 下 `println!` / panic 文本没有控制台可看，排障走
  `%LOCALAPPDATA%\DeskMat\logs\` 与崩溃转储；
- dependabot 的 `windows 0.58 → 0.101` PR 仍红，本轮 `tray` 模块继续用 0.58 句柄口径，升级时一并迁移。
