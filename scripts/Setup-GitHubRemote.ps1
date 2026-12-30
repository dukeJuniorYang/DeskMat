# 远端 GitHub 台账与保护配置（幂等，可重复执行）。
# 前置：gh auth login 或 GH_TOKEN 已配置；Classic token 需含 scope：
#   repo（仓库读写）、workflow（推送 .github/workflows）、project（建/写 Projects v2 看板）。
# 本脚本只做远端配置，不写令牌；凭据走 gh 登录态或 GH_TOKEN 环境变量。
# 已落地口径：main 分支保护、S1~S5 里程碑、模块/优先级/类型标签；Issue 由 roadmap 切片创建。

$ErrorActionPreference = 'Stop'
$Repo = 'dukeJuniorYang/DeskMat'
$DefaultBranch = 'main'

# 1) 确认仓库存在且为公开（匿名限流时以 gh 认证态回读为准）
gh repo view $Repo --json name,visibility,defaultBranchRef

# 2) main 分支保护：必过静态门禁 strict、禁强推 / 禁删分支、评审 stale 清除、会话解决。
#    检查项名称对齐 .github/workflows/ci.yml 的 job id（gates）。
#    单人过渡阶段 required_approving_review_count=1；协作者到位后改为真实 reviewer 组。
gh api repos/$Repo/branches/$DefaultBranch/protection --method PUT --input - @'
{
  "required_status_checks": {
    "strict": true,
    "contexts": ["gates"]
  },
  "enforce_admins": false,
  "required_pull_request_reviews": {
    "dismiss_stale_reviews_on_push": true,
    "require_code_owner_reviews": false,
    "required_approving_review_count": 1
  },
  "restrictions": null,
  "required_linear_history": false,
  "allow_force_pushes": false,
  "allow_deletions": false,
  "block_creations": false,
  "required_conversation_resolution": true
}
'@

# 3) 里程碑（对齐 roadmap S1~S5）。已存在时 gh api 报 422，可忽略。
$milestones = @(
  @{ title = 'v0.1 · S1 纯决策与接缝'; description = 'core 纯决策补全、shell 接缝对齐、工程化基线骨架、文档台账校正（不依赖运行时/UI/CI 实机）' },
  @{ title = 'v0.1 · S2 R1 运行时接线'; description = '权限执行链路、周期任务真实调度、钩子超时观测、私有存储双插件复测、组件模型剩余与分层挂载' },
  @{ title = 'v0.1 · S3 R2 UI 收口'; description = '国际化资源化、AppBar 无障碍、交互委托、主题动画收尾、真机并排目视验收（非遮挡环境）' },
  @{ title = 'v0.1 · S4 R3 流水线工程化'; description = '覆盖率门禁、性能/体积基线、崩溃符号化 PDB、打包 dist/installer/sign、自托管 agent 实跑' },
  @{ title = 'v0.1 · S5 端到端残留'; description = 'AppBar 注册→显示→注销集成测试、强杀无边缘残留、损坏回退/离线/Win11 兼容实测' }
)
foreach ($m in $milestones) {
  gh api repos/$Repo/milestones --method POST -f title=$m.title -f description=$m.description
}

# 4) 标签：模块 / 优先级 / 类型。已存在时报 422，可忽略。
$labels = @(
  @{ n = 'core';     c = '0E8A16'; d = '领域层：trait/纯数据/纯决策，零平台依赖' },
  @{ n = 'shell';    c = '5319E7'; d = '组装层：唯一知道所有具体实现' },
  @{ n = 'platform'; c = '1D76DB'; d = 'Win32 平台适配器' },
  @{ n = 'wasm';     c = '7057FF'; d = 'WASM / 组件模型引擎' },
  @{ n = 'ci';       c = 'B4B4B4'; d = '流水线 / 工程化 / 门禁' },
  @{ n = 'docs';     c = '0075CA'; d = '文档 / 台账 / ADR' },
  @{ n = 'P0';       c = 'FF0000'; d = '阻塞发布，不可豁免' },
  @{ n = 'P1';       c = 'D93F0B'; d = '主链路关键项' },
  @{ n = 'P2';       c = 'FBCA04'; d = '收口阶段项' },
  @{ n = 'P3';       c = '0E8A16'; d = '体验完善项' },
  @{ n = 'P4';       c = '8B949E'; d = '低优先 / 技术债' },
  @{ n = 'feat';     c = 'A2EEBF'; d = '新能力' },
  @{ n = 'fix';      c = 'FB8571'; d = '缺陷修复' },
  @{ n = 'security'; c = 'EE4E4E'; d = '安全 / 隔离 / 合规' }
)
foreach ($l in $labels) {
  gh api repos/$Repo/labels --method POST -f name=$l.n -f color=$l.c -f description=$l.d
}

# 5) Projects v2 看板（Backlog / In Progress / Review / Done）。
#    REST 无 v2 建板端点，需 GraphQL createProjectV2，token 必须带 project scope。
#    若 scope 缺失，可在仓库网页 → Projects → New project 手动建板，Status 字段用以上四列。
Write-Output '看板列：Backlog / In Progress / Review / Done（建板需 project scope；缺 scope 时网页手动建）'
