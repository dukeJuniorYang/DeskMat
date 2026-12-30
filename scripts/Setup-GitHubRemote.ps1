# 远端 GitHub 落地脚本（认证就绪后执行）。
# 前置：gh auth login 完成；token 需含 repo + workflow scope（推送 .github/workflows 必需）。
# 本脚本只做远端配置：分支保护、里程碑、看板列；Issue 拆分为半自动，见文末命令。
# 不在脚本内写任何令牌；凭据走 gh 登录态或 GH_TOKEN 环境变量。

$ErrorActionPreference = 'Stop'
$Repo = 'dukeJuniorYang/DeskMat'
$DefaultBranch = 'main'

# 1) 确认仓库存在且为公开（匿名限流时以 gh 认证态回读为准）
gh repo view $Repo --json name,visibility,defaultBranchRef

# 2) main 分支保护：必过静态门禁检查、禁止强推 / 删除、评审 stale 清除。
#    检查项名称对齐 .github/workflows/ci.yml 的 job id（gates）。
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

# 3) 里程碑（对齐路线图阶段 S1~S6）。已存在时 gh api 会报 422，可忽略。
$milestones = @(
  @{ title = 'v0.1 · S1 纯决策与接缝'; description = 'core 纯决策补全、shell 接缝对齐、工程化基线骨架、文档台账校正' },
  @{ title = 'v0.1 · S2 R1 运行时接线'; description = '权限执行链路、周期任务调度、钩子超时观测、私有存储验证、组件模型剩余、分层挂载' },
  @{ title = 'v0.1 · S3 R2 UI 收口'; description = '国际化、AppBar 无障碍、交互委托、主题收尾、真机目视验收' },
  @{ title = 'v0.1 · S4 R3 流水线工程化'; description = '覆盖率门禁、性能/体积基线、崩溃符号化、打包链路' },
  @{ title = 'v0.1 · S5 端到端残留'; description = 'appbar 注册/注销集成测试、强杀无残留、异常与兼容实测' }
)
foreach ($m in $milestones) {
  gh api repos/$Repo/milestones --method POST -f title=$m.title -f description=$m.description
}

# 4) Projects 看板列（经典 Projects v2 需在网页或 GraphQL 建板后，按列名添加；
#    此处列出建议列：Backlog / In Progress / Review / Done。
#    v2 看板建议在仓库网页 → Projects 新建板，字段 Status 用以上四列。）
Write-Output '看板列建议：Backlog / In Progress / Review / Done'
