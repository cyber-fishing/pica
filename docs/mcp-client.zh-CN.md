# MCP 客户端配置指南

本文面向使用 Claude Code、Codex 或通用 MCP stdio 客户端的用户。Pica 不主动改写第三方客户端配置；在 **设置 → 官方插件 → Live MCP** 中选择权限并复制配置即可。

## 1. Live 与 Headless 的区别

| 能力 | Live-Attached | Headless |
| --- | --- | --- |
| 启动参数 | `pica mcp --workspace <绝对目录> --live` | `pica mcp --workspace <绝对目录> --headless --mode <模式>` |
| 文本来源 | 桌面当前 `DocumentSession` / `Rope`，包含未保存编辑 | 独立的磁盘工作区会话 |
| 写入后桌面刷新 | 同一原子事务立即同步到所有 Pane | 不承诺实时同步；桌面仍按外部文件变更/冲突规则处理 |
| 活跃编辑器上下文与 `editor_reveal` | 有，Reviewer 只读取 | 无 |
| 传输 | 客户端 stdio → 当前用户本地 IPC → 桌面 | 客户端 stdio → 独立进程 |
| 权限来源 | 设置页的写入模式、Reviewer 开关和已登记角色 | 该进程的 `--mode` |
| 多角色审批 | 在需审阅模式下可选启用 | 当前进程内的提案反馈 |
| 平台 | 当前仅 Unix 当前用户 socket | 桌面 CLI 支持的平台 |

“实时”是一笔 MCP 写事务被接受或自动应用后立即刷新，不是逐 token 写入。Pica 目前不提供持续的 Agent 光标、选区或 presence，也不会把用户自己的光标冒充为 Agent 光标。

## 2. 从零连接 Live

1. 在 Pica 中打开笔记文件夹，进入 **设置 → 官方插件 → Live MCP**。
2. 在「设置 → 官方插件」打开 Live MCP。需要在 Pica 中审阅修改时，同时打开 Agent 审阅。默认权限为“需审阅”；只在明确接受 Agent 不经人工确认直接修改并保存时选择“自动应用”。
3. 确认页面显示当前工作区、Live 可用和 `pica` CLI 的绝对路径。若 CLI 缺失，请保持桌面程序与随包 `pica` 的相对位置，或重新安装完整包。
4. 点击“复制 Live 配置”，把 JSON 填入支持通用 stdio `command + args` 的 MCP 客户端。不要删除 `--live`；连接失败时 Pica 不会静默降级为 Headless。
5. 启动客户端并先发起只读查询，例如读取工作区信息或文档大纲。Live 不可用时检查桌面是否打开同一工作区、设置开关是否开启，以及平台是否支持当前用户 Unix socket。
6. 在“需审阅”模式下发起一次修改，到 Pica 的 Agent 审阅面板检查完整分页 Diff，再由人 Accept 或 Reject。

在 Claude Code 中，可以在笔记工作区运行以下命令。将两个绝对路径换成 Pica 设置页显示的 CLI 路径和工作区路径。

```sh
claude mcp add --scope local --transport stdio pica -- \
  '/absolute/path/to/pica' mcp --workspace '/absolute/path/to/notes' --live
claude mcp list
```

Pica 桌面打开该工作区时，`claude mcp list` 应显示 `Connected`。然后可让 Claude 调用 `workspace_list` 确认它看到预期的笔记，再让它对一份测试笔记提出修改。

### 安装 Pica Agent skill

从本仓库复制 [`skills/pica-notes`](../skills/pica-notes/) 整个文件夹到客户端的 skills 目录。Claude Code 的个人安装路径是 `~/.claude/skills/pica-notes/SKILL.md`。也可以放到当前项目的 `.claude/skills/pica-notes/SKILL.md`。配置 MCP 后，在客户端输入 `/pica-notes` 并告诉它要查看或修改哪份笔记。目录位置和作用域见 [Claude Code 的 Skills 指南](https://code.claude.com/docs/en/skills)。

可以先用一份测试笔记确认闭环。请 Agent 查找这份笔记、读取相关章节，并提出一处修改。它应返回待审提案 ID。到 Pica 的 Agent 审阅页确认内容，回到同一客户端连接请它查询结果。

保存启停或权限设置后立即影响当前桌面。关闭 Live 后，新请求及已有连接上的后续请求均被拒绝；待审提案不会删除，桌面二次启动/打开文件的 IPC 仍正常。重新开启后可继续使用 Live。此开关不管理独立 Headless 进程。

### 连接与编辑反馈

- 设置页显示已初始化的 Live 客户端数、待审提案数、最近一次实际应用的 Agent 修改，以及最近记录的 Live 连接/调度错误。独立 Headless 进程不会计入桌面连接数。
- 自动应用、人工或 Reviewer 接受的文档事务提交后，桌面以客户端名和路径提示结果，并在每个已打开该文档的编辑 Pane 中短暂标出实际插入范围；删除只在对应位置留下短暂位置标记。后续用户编辑、Agent 编辑、Undo/Redo 会按 UTF-8 `BufferOffset` 同步移动这些标记。
- 标记过期或 Live 客户端断开时只会清除临时标记，不删除待审提案或撤销历史。普通用户编辑不会产生 Agent 活动。提交成功但原子保存失败时，提示会明确给出保存错误；内存中的修改仍保留且可撤销。
- “需审阅”模式下，仍为 Ready 的 Diff hunk 可点击：Pica 打开提案路径对应的文档，选中并短暂标出原范围，标记保留提案的客户端名。提案已 Stale 时拒绝把历史偏移当成当前文档位置导航。
- Author 可用 `proposal_get` 按 `proposal_id` 查询状态。已登记的 Author 重连后继续按同一 principal 查询。若 `freshness` 为 `stale`，请基于当前版本重新发起修改。接受后，编辑结果包含新 revision 和保存状态。断开连接后，Pica 仍保留提案供用户审阅。

这些反馈只对应已完成的事务，不是逐 token 预览，也不是持续 Agent 光标或 presence。

## 3. 权限模式

| 模式 | 文档写入 | 已有非 Markdown 导出目标覆盖 |
| --- | --- | --- |
| `read_only` | 拒绝 | 拒绝 |
| `review_required` | 创建待审提案，审批后进入 Rope | 创建覆盖提案 |
| `auto_apply` | 经 `expected_revision`、路径沙箱等检查后立即提交并保存 | 必须提供目标精确 SHA-256 指纹 |

新建非 Markdown 导出产物在三种模式下都可直接执行，详见 `mcp-server.zh-CN.md` §5.3。所有文档写入仍需 optimistic revision 和路径沙箱；权限模式不会绕过它们。已登记的 Reviewer 使用单独的角色权限，不能调用文档写入或导出工具。

## 4. 让两个 Agent 分别写作和审阅

1. 打开一份测试笔记所在的工作区。在 Pica 的 **设置 → 官方插件 → Live MCP** 选择“需审阅”，开启“允许已登记的 Reviewer 审批”，然后保存设置。
2. 为写作客户端 A 点击“登记 Author 并复制凭证”，将复制的凭证交给该客户端的 `PICA_MCP_CREDENTIAL` 环境配置。为审阅客户端 B 单独点击“登记 Reviewer 并复制凭证”，把新凭证只配置给 B。以设置中显示的指纹区分两条记录。
3. 两个客户端都用“复制已登记客户端模板”获取同一工作区的 stdio 配置。将模板中的 `<credential>` 替换为对应凭证。凭证放在客户端的环境字段或秘密管理器中。启动后，`initialize` 的 `capabilities.experimental.picaReview.role` 应分别为 `author` 和 `reviewer`。
4. 让 A 读取测试笔记，再用读取返回的 revision 提交修改。A 收到 `pending_review` 和 `proposal_id`。在 Pica 的 Review Center 可以看到相同的提案。
5. 让 B 调用 `proposal_list` 或按提案 ID 调用 `proposal_read`，按 `next_cursor` 读到末页。B 接受时传回 `proposal_id`、`expected_plan_hash` 和 `expected_base_revisions`。后两项分别取自读取结果的 `plan_hash` 和 `base_revisions`。拒绝时传计划哈希和原因。
6. 让 A 用 `proposal_get` 查询同一 ID。结果包括当前状态、决策者、保存状态或拒绝原因。Review Center 也记录结果。接受后的正文改动可在编辑器中一步撤销。

### 排查审批失败

| 返回值 | 处理方式 |
| --- | --- |
| `invalid_credential` | 检查客户端的 Live 工作区是否与桌面一致，确认环境变量使用当前凭证，然后重新连接。 |
| `REVIEWER_REQUIRED` | 确认在 B 的 Live 配置中使用已登记 Reviewer 的凭证。吊销后需使用重新签发的凭证。 |
| `AGENT_REVIEW_DISABLED` | 回到设置确认“需审阅”和审批开关已经保存。用户可以在 Review Center 接管待审提案。 |
| `SELF_REVIEW_FORBIDDEN` | 由不同 principal 的 Reviewer 审阅；改客户端显示名或切换同一 principal 的角色也会保留原作者身份。 |
| `AUTHOR_IDENTITY_REQUIRED` | 兼容连接发起的提案由用户审批。为客户端 A 登记 Author 凭证后，再从该连接提交新的提案。 |
| `REVIEW_INCOMPLETE` | 从第一页顺序读到 `next_cursor` 为 null。重连后需要重新读取。 |
| `REVISION_CONFLICT` | 旧提案继续留在待审队列。可以拒绝，再由 A 读取当前版本重新提交。 |
| `ALREADY_RESOLVED` | 使用返回的 `proposal` 中已有结果。 |

待审提案和近期结果随桌面运行保留。重启前可记录需要继续的工作，重启后请重新读取笔记并创建新的提案。写入协议、审批状态和凭证信任边界见 [多角色审批协议](mcp-reviewer-protocol.zh-CN.md)。

维护者可在 Linux 上用临时凭证和合成笔记验证实际桌面 IPC。用同一构建目录中的两个可执行文件运行下列命令。测试同时提交两个 Reviewer 的决定，核对只有一个 revision 被保存。

```sh
cargo build --locked -p pica-desktop -p pica-cli --bins
xvfb-run -a python3 scripts/check-live-review.py target/debug
```


## 5. 通用 stdio JSON

设置页生成的是以下结构，所有路径由 JSON 序列化正确转义：

```json
{
  "command": "/absolute/path/to/pica",
  "args": ["mcp", "--workspace", "/absolute/path/to/notes", "--live"]
}
```

Headless 示例使用当前页面选择的权限模式，但它是独立进程的配置：

```json
{
  "command": "/absolute/path/to/pica",
  "args": ["mcp", "--workspace", "/absolute/path/to/notes", "--headless", "--mode", "review-required"]
}
```

CLI 的模式参数使用连字符（`read-only` / `review-required` / `auto-apply`）；设置文件与 MCP 工作区信息使用下划线（`read_only` / `review_required` / `auto_apply`）。不要把两种拼写混用。

不同客户端容纳 `command + args` 的外层字段并不相同，请以该客户端当前版本的官方文档为准。Pica 生成并复制内部 stdio 配置，不声称已在每个第三方客户端版本上验收，也不会向客户端写入 token 或文档正文。
