# RFC：MCP 多角色审批协议（Author / Reviewer / Human Confirm）

状态：草案（#79）。本文扩展 `docs/mcp-server.zh-CN.md` §6，不改变其中任何已发布语义：`review_required` 仍然只有本地人类 API 能 Accept，MCP 上没有任何 accept/reject 方法。

## 1. 目标与非目标

目标：让多个 Agent 协作时，"写提案"、"独立评审"、"人类最终确认"成为三个可区分、可审计的角色，且人类始终是唯一能让写入落地的最终权威。

非目标：Reviewer 的判断不替代人类确认；不引入远程网络传输；不改变 `expected_revision` 乐观锁与路径沙箱。

## 2. 角色与身份

| 角色 | 能力 | 不能做 |
| --- | --- | --- |
| Author Agent | 通过既有写工具提交提案；用 `proposal_get` 读取**自己**提案的状态 | 读取他人提案、Accept、Reject |
| Reviewer Agent | 读取待审提案的 manifest 与分页预览；提交 `approve` / `request_changes` 意见（绑定 plan hash） | 修改提案、Accept、评审自己提交的提案 |
| Human Confirm | 本地审阅 API：`review_manifests` / `review_preview_page` / `accept_proposal` / `reject_proposal` | 无（唯一终局角色） |

身份：每条 MCP 连接在 `initialize` 时得到服务器端的 `client` 标识，目前来自客户端自报的 `clientInfo.name`，**不可信，仅用于归属展示**。因此 `proposal_get` 只按 `client` 字符串过滤，是防误用而非防恶意。Reviewer 凭据必须由用户在本地设置中显式签发（每角色一枚随机、可撤销的会话令牌，随 stdio 启动参数或本地 IPC 握手传入），服务器据此而不是自报名称授予 Reviewer 能力。Author 与 Reviewer 必须是不同凭据，同一凭据不得评审自己的提案。

## 3. 威胁模型

- **提示注入驱动的写入**：文档内容诱导 Author 提交恶意提案。缓解：提案只是待审数据，落地需人类 Accept。
- **自我背书**：Author 伪装 Reviewer 批准自己。缓解：凭据分离，评审者凭据 != 提案作者凭据；自报 `client` 不参与授权。
- **审后篡改（TOCTOU）**：评审通过后提案内容被替换。缓解：所有评审意见与 Accept 都绑定 §4 的 plan hash；hash 不符一律拒绝。
- **评审洪泛 / 拒绝服务**：缓解：待审队列与历史均有上限（现为 256 / 1024），超限时拒绝新提案而不是丢弃待审项。
- **信息泄露**：Author 读取他人提案内容。缓解：`proposal_get` 只返回元数据（无 diff、无文本），且仅限提案所有者。
- **范围外**：恶意的本机同用户进程、被攻陷的宿主。

## 4. 动作摘要（Action Digest）

复用既有 `plan_hash`（见 mcp-server §6.2）：64 位小写十六进制 SHA-256，确定性覆盖操作类别、路径、并发基线、全部 edits、精确 before 范围与 replacement，不依赖 proposal id、当前 revision 或分页位置。评审意见与人类 Accept 都必须回传同一个 digest；digest 是三个角色之间唯一的"我们谈论的是同一件事"的凭证。不新增第二套哈希。

## 5. 状态机

```
            submit
   (none) ─────────▶ Pending ──reject──────▶ Rejected
                       │  ▲
          reviewer     │  │ request_changes
          approve      ▼  │ (Author 以新提案重提，旧提案保持 Pending 直至被拒绝)
                    Approved ──accept(hash)──▶ Accepted
                       │                          │ 部分失败
                       └─reject────▶ Rejected     └──▶ PartiallyApplied（失败项以新 Pending 重排队，见 #127）
```

- 现已实现：`Pending`、`Accepted`、`PartiallyApplied`、`Rejected`，由有界历史记录（作者、基线 revision、plan hash、状态、创建/结束时间）保存。
- 规划中：`Approved`（Reviewer 意见）。`Approved` 是**建议**状态：`review_required` 的 Accept 仍只能由人类触发，且可以不经 `Approved` 直接 Accept（策略可配置为"必须先有 Reviewer 通过"）。
- 失败的 Accept（如 `REVISION_CONFLICT`）不改变状态，提案保持 `Pending`。

## 6. 实现顺序

1. 已完成：有界提案历史 + 只读 `proposal_get`（本 RFC 的第一步）。
2. Reviewer 凭据：设置中签发/撤销、传输层握手、`client` 与凭据分离（需 `pica-settings`）。
3. `proposal_review` 工具（Reviewer 专用）：回传 plan hash 的 `approve` / `request_changes` 与评语；`Approved` 状态与历史字段。
4. 策略：可选 "Accept 需至少一个 Reviewer approve"；仍保留人类最终 Accept。
5. 设置 UI：角色、凭据、策略开关与审阅意见展示（需 `pica-ui`）。
6. 审计：评审与确认事件进入可导出的本地日志。

## 7. 尚未实现（明确剩余）

- Reviewer 凭据与角色授权；
- 面向 Agent 的评审提交（`proposal_review`），**以及永远不会提供的** Agent `proposal_accept`；
- `Approved` 状态与"需评审"策略；
- 设置 UI 与审阅意见展示；
- 历史持久化（当前仅内存，进程退出即丢失）。
