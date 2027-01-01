# 命令行按钮验收（设置面板 · 控制台按需显示 / 隐藏）

对应需求：*项目增加 CLI 打开按钮，用于需要时显示，不需要时隐藏。*

口径：按钮常驻在设置面板（保存按钮右侧）；「显示 / 隐藏」指的是**控制台窗口本身**，按钮不自我隐藏；
命令行程序与参数由配置键 `console.program` / `console.args` 指定，默认 `powershell.exe -NoLogo -NoExit`。
「隐藏」只是 `ShowWindow(SW_HIDE)`，进程与会话现场（历史、目录、正在跑的命令）保留。

---

## 一、手动三项核对（约 1 分钟）

| # | 操作 | 期望 |
|---|---|---|
| 1 | 托盘左键（或主栏右键）打开设置面板 → 点「打开命令行」 | 弹出独立控制台窗口；按钮文字变为「隐藏命令行」 |
| 2 | 再点一次 | 控制台窗口消失，任务管理器里该程序进程**仍在**；按钮文字回到「打开命令行」 |
| 3 | 第三次点击 | 控制台窗口原样回来（历史与当前目录都还在） |

补充核对：

- 面板关闭再打开，按钮文字应与控制台的真实可见性一致（打开面板时会同步一次）。
- 把配置里的 `console.program` 改成 `cmd.exe`、`console.args` 改成 `/k cd /d C:\Work`，重启实例后点击应打开 cmd 并停在指定目录。
- `console.args` 留空应回退默认 `-NoLogo -NoExit`；`console.program` 留空回退 `powershell.exe`。

## 二、窗口归属算法（已在本机实测）
`Win32Console` 起进程后需要反查它的控制台窗口句柄：

1. 先按**子进程 pid** 命中 `ConsoleWindowClass`（conhost 托管）；
2. 系统「默认终端应用程序」为 Windows 终端时，控制台会话被交接给 `WindowsTerminal.exe`
   （窗口类 `CASCADIA_HOSTING_WINDOW_CLASS`，pid 不是子进程），改为**启动前后差分**：
   记录启动前可见窗口集合，取启动后新出现的那个。

本机（Windows 11，默认终端 = Windows 终端）实测：

| 步骤 | 结果 |
|---|---|
| 启动 `cmd.exe /k echo probe` | 新出现 `CASCADIA_HOSTING_WINDOW_CLASS` 窗口 |
| `ShowWindow(SW_HIDE)` | `IsWindowVisible = false` |
| `ShowWindow(SW_SHOW)` | `IsWindowVisible = true` |
| 隐藏期间子进程 | 仍存活 |

两种映射都不成立（例如 Windows 终端把新会话并进已有窗口的新标签页）时，`apply` 返回
`Error::Platform` 并落结构化告警，面板显示「命令行打开失败：…」，不会静默假装成功。

## 三、脚本自动验收（`scripts/run-console-check.ps1`）

脚本全程用真实进程 + 真实窗口，不改任何配置：起 `deskmat.exe` → 右键主栏打开设置面板 →
按**控件文字**在面板里找到按钮，向面板投递与点击等价的 `WM_COMMAND` → 逐项核对。
冷启动在 debug 下可达 20 秒以上（首次装载 wasm 插件），脚本对主栏出现的等待预算为 120 秒。

本机（Windows 11 · 150% · debug 构建 · 默认终端 = Windows 终端）实测 10 项全 PASS：

| 检查项 | 结果 | 详情 |
|---|---|---|
| 主栏出现 | PASS | pid=31832 |
| 设置面板可见 | PASS | 右键主栏已弹出面板 |
| 面板含「打开命令行」按钮 | PASS | 控件 id 1002 |
| 第一次点击拉起控制台 | PASS | 新窗口 `CASCADIA_HOSTING_WINDOW_CLASS` |
| 命令行进程已启动 | PASS | DeskMat 的子进程（powershell） |
| 按钮文字切换为「隐藏命令行」 | PASS | 已切换到隐藏态文案 |
| 第二次点击隐藏控制台窗口 | PASS | 窗口 `IsWindowVisible=false` |
| 隐藏后命令行进程仍存活 | PASS | 子进程未退出 |
| 按钮文字回到「打开命令行」 | PASS | 已回到打开态文案 |
| 第三次点击唤回同一控制台 | PASS | 同一 hwnd 重新可见 |

退出码即结论；`-KeepRunning` 保留实例供人工目视，`-Exe` 指定产物路径。

## 四、已知限制

- 默认终端为 Windows 终端时，隐藏的是**该终端窗口**；同一窗口里还有其它标签页会被一并收起。
  需要严格「只藏自己这一份」时，把系统的默认终端改回 conhost。
- 隐藏的是窗口而不是进程：DeskMat 退出时不会结束控制台进程（避免销毁用户现场），
  需要收尾时在控制台里 `exit`。
- 参数按空白切分，不支持带空格的引号分组；需要空格路径时请把逻辑写进程序侧（如 `cmd /k cd /d ...`）。
