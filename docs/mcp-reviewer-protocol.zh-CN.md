# Live MCP 多角色审阅协议

本页记录 [#79](https://github.com/shihuaidexianyu/pica/issues/79) 的协议设计。当前上线行为见 [MCP Server](mcp-server.zh-CN.md#62-完整精确且可分页的本地审阅协议)。

## 身份与权限

| Live 连接 | 身份 | 能力 |
| --- | --- | --- |
| 未携带凭证 | 宿主分配本次连接身份，兼容旧客户端 | 只读、按工作区写策略提交提案、查询本连接的提案，待审提案由用户处理 |
| 已登记 Author | 宿主验证凭证后绑定稳定 principal 和本次 session | Author 能力，并可重连查询同一 principal 的历史 |
| 已登记 Reviewer | 宿主验证凭证后绑定稳定 principal 和本次 session | 读取工作区和审批他人提案，无文档写入、导出产物或修改提案能力 |
| Local Human | 桌面前台按钮经同一审批入口 | 无论 Reviewer 开关均可接受或拒绝待审提案。撤销继续走文档的 Undo |

`AgentPrincipalId` 与 `AgentSessionId` 由宿主产生，与客户端自己填的 `clientInfo.name` 无关。凭证携带角色由宿主配置决定，进程不能通过请求参数声明角色。同一 principal 只拥有一种当前角色。轮换凭证、重新连接、修改显示名和角色变更均保留 principal。角色变更注销旧凭证及其活跃连接权限，所以同一 principal 无法换角色后审核自己之前提交的提案。

凭证由桌面以操作系统随机源生成。每份凭证至少含 32 字节随机秘密，设置只持久化稳定 principal、当前角色、凭证 ID 与 SHA-256 验证摘要。使用分隔用途的摘要输入，验证时比较定长摘要。秘密只在签发时显示，CLI 从环境读取后经有版本的 Live IPC 握手提交。握手错误、日志及客户端配置复制均排除秘密。凭证校验失败的连接拒绝初始化。旧握手兼容为无凭证 Author。钥匙串或客户端凭证管理交由配置方持有。

部署时，无凭证连接继续使用 IPC v1。CLI 在 `PICA_MCP_CREDENTIAL` 存在时使用 IPC v2，并要求连接 Live 工作区。宿主在回应 Ready 之前，在前台校验当前已提交的 MCP 设置和工作区。socket 线程只负责限长帧和传输，签发和摘要验证属于 `pica-settings`。每次调用前，前台依据当前已提交设置复核绑定，已吊销连接不会降级成可写的匿名 Author。`pica-mcp` 消费宿主提供的身份和角色，不读取凭证或设置文件。

该凭证用于区分已配置的 Agent 和减少误授权。当前 IPC 仍依赖同用户 socket 权限，任意可以读取同一操作系统用户进程、环境或配置的本机程序超出此边界。

## 策略与状态

| 写策略 | `allow_agent_review` | 行为 |
| --- | --- | --- |
| `read_only` | 任意 | 文档写入返回 `WRITE_FORBIDDEN`，Reviewer 审批关闭 |
| `review_required` | `false`（默认） | Author 写入创建待审提案，Human 处理 |
| `review_required` | `true` | 注册 Reviewer 可审批其他 principal 的提案，Human 随时可介入 |
| `auto_apply` | 任意 | 普通 Author 沿现有写策略直接应用，Reviewer 审批关闭 |

审批工具只在可用时列出。每次调用也重新校验当前策略、凭证有效性和权限。关闭开关或吊销凭证不应用旧提案。不允许以 Reviewer 角色执行写工具，包括在 `read_only` 下允许 Author 执行的产物新建。

提案保留冻结的 action、base、`plan_hash`、workspace、作者 principal/session/显示名、创建序号和结果。`plan_hash` 复用已实现的 64 个十六进制字符的 SHA-256 表示，覆盖精确 action 和全部基线。`pending` 的 `ready`/`stale` 按当前文档状态派生。已提交状态沿用 `accepted`、`partially_applied`、`rejected`；保存失败通过 `outcome` 提供，已提交的事务仍可撤销。跨文件 rename 保留逐文件结果。拒绝原因与审批 actor 作为结果记录，文本事务仍归因于 Author。

## 方法

| 方法 | 参数 | 结果及权限 |
| --- | --- | --- |
| `proposal_get` | `proposal_id` | Author 读自己的提案。已验证 Reviewer 读其可审阅的提案，包含终态或最后一次阻止审批的错误。无权查询返回 `NOT_FOUND` |
| `proposal_list` | `path?`, `author_principal?`, `status?`, `cursor?` | Reviewer 列轻量清单，用 workspace、过滤参数和创建序号限定游标；每页最多 50 个。无匹配结果返回空页 |
| `proposal_read` | `proposal_id`, `cursor?` | Reviewer 读取基线版本、manifest、同本地审阅分页的精确 before/after 及 `plan_hash`。每页最多 64 个 hunk 及合计 8 KiB 文本，使用现有 UTF-8 continuation |
| `proposal_accept` | `proposal_id`, `expected_plan_hash`, `expected_base_revisions` | Reviewer 比较精确提案和各文档的提交时版本，前台再次通过 `policy::apply` 的 revision 与磁盘对账。对产物路径及只在磁盘上的基线，使用 `plan_hash` 所覆盖的指纹 |
| `proposal_reject` | `proposal_id`, `expected_plan_hash`, `reason` | Reviewer 拒绝精确提案，允许拒绝 stale。原因以 UTF-8 计最多 1 KiB，供人和同一提案的授权查询者读取 |

Author 直接调用审批返回 `REVIEWER_REQUIRED`，已验证 Reviewer 在审批关闭时返回 `AGENT_REVIEW_DISABLED`，已吊销返回 `REVIEWER_REQUIRED` 并且不再暴露工具。授权后检查同 principal 返回 `SELF_REVIEW_FORBIDDEN`。匿名连接无法与某个已登记 principal 建立稳定关联，其提案由 Human 处理。Reviewer 直接审批此类提案返回 `AUTHOR_IDENTITY_REQUIRED`。已结束且调用者有权审批的提案返回 `ALREADY_RESOLVED` 与当前终态。计划摘要和基线不匹配沿用计划哈希、revision 与冲突错误。找不到提案或已从历史淘汰返回 `NOT_FOUND`。游标无效沿用分页错误。 Accept 还要求同一连接从第一页顺序读取到该提案的末页，未读完返回 `REVIEW_INCOMPLETE`。重连后从第一页重新读取。决策成功和重复调用的响应包含可轮询的审计记录。

## 顺序与反馈

```text
Author                 Pica 前台／WorkspaceSession        Reviewer / Human
  | write(expected rev)       |                                  |
  | ------------------------> | 冻结基线与 action                  |
  | <---------- proposal_id  |                                  |
  |                           | <--------------------- list/read |
  |                           | ---------- manifest + diff ----> |
  |                           | <---------------- Accept/Reject |
  |                           | 验权限、身份、digest、当前基线       |
  |                           | 单前台入口提交、保存或记录拒绝        |
  |                           | --------------------- outcome -->|
  | proposal_get(id) -------->|                                  |
  | <---------------- outcome |                                  |
```

同一连接顺序执行，跨连接由桌面前台调度形成实际全序。两个审批者处理同一提案只产生一次终态。检查失败保留 pending 和 `last_error`，另一个基于同 revision 的提案随内容变化变 stale。结合 CoW 快照阅读原始 diff 时，当前文本变化不改变分页内容。共享 `DocumentSession`、`Rope`、CST 及 Undo，编辑窗格的光标、选区和视图独立。

首版使用 `proposal_get` 轮询反馈，客户端即使不支持扩展通知也可用。 Live 初始化通过 `capabilities.experimental.picaReview` 返回协议版本、当前角色和 `feedback: "poll"`。Reviewer 的列表包含历史状态，完整 Diff 保留至提案结束。读取端把 `proposal_read.base_revisions` 原样用于后续 Accept，数值是宿主签发的 MCP revision。文件层面的身份和磁盘字节由 plan hash 固定。已验证的 Author 重连后可查询同一 principal 的待审与有界历史，兼容 Author 只在原连接查询。待审提案断连后保留，桌面重启后失效，历史记录只存在当前运行内存，遵循现有 1024 条上限。Headless 保持每进程一份提案存储和现有工具，Reviewer 协议只面向 Live。

## 分步实现与验收

| 阶段 | 验收 |
| --- | --- |
| 提案记录与本地审阅 | 同 revision 两份提案、重复操作、保存失败、跨文件部分写入；完整 diff 分页覆盖 CJK、emoji、CRLF、64 项或 8 KiB 以上的数据 |
| 凭证和角色 | 同名客户端互不继承权限，旧握手只获 Author 权限，重连绑定同一已登记 principal；关闭开关及吊销立即生效 |
| 只读工具 | Reviewer 按游标读取完整记录，Author 无法读取其他身份，Headless 保持当前能力 |
| 审批执行 | Reviewer 可接受或拒绝其他 principal 的提案，自己没有文档写入权限；并发 Accept 只提交一次；stale 保留 pending；人工始终可以处理 |
| 设置、活动和文档 | 注册、指纹、轮换和吊销；一致的保存反馈与一步 Undo；双客户端 Live 测试和多窗格编辑验证 |
