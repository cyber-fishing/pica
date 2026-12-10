# Agent 审阅与多角色审批协议

> 基线：2026-12-11（`main` 的 `a2e5b4e`）。日常 CLI 审阅流程见 [`skills/pica/SKILL.md`](../skills/pica/SKILL.md)。

---

## 1. 两套互补的审阅工作流

Pica 针对「高频连续写作」与「高风险审批」两种场景提供不同的默认审阅流：

### 1.1 行内即时审阅（`inline-review`，桌面端默认）
- **解决什么痛点**：传统提案队列在 Agent 连续改 20 处时，每次都卡版本号、出现 20 张狭小卡片，既难看又容易全线过期。
- **工作方式**：
  1. 常规文本/章节/表格/Frontmatter 编辑在通过 `--revision` 校验后，直接以 `TransactionOrigin::Agent { client }` 进入在线内存 `Rope`，但**绝不自动落盘**；
  2. 编辑区顶部出现紧凑的「行内审阅条」，修改段落旁提供逐块「保留 / 撤销」按钮，同时支持底部状态栏「全部保留 / 全部撤销」或通过 `pica ui changes|keep|revert` 操作；
  3. 任务中心记录一条执行方为 `Agent · <client>` 的已完成条目（附带「打开审阅」快捷操作），屏幕中上方弹出轻量微提示；
  4. 破坏性操作（如 `doc rename`、覆盖导出）即便在 `inline-review` 模式下仍需明确确认。

### 1.2 队列式提案审批（`review-required`）
- 适用于要求「修改进入内存前必须先审 Diff」的严格模式：
  - 写入请求生成带唯一 `proposal_id` 与完整行/词级 Diff 的提案进入「审阅中心」；
  - 可在桌面审阅页居中定位查看改动，或经 CLI 执行 `pica proposal list|show|accept|reject`；
  - 审批通过时再次核对 `expected_revision`，期间人类若已编辑同一文档则明确标记过期并拒绝覆盖。

---

## 2. 嵌入式多角色审批内核（`pica-mcp`）

`crates/pica-mcp` 内部保留有界提案历史与多角色审批数据结构（`Author` / `Reviewer` 角色、禁止自审、凭证指纹校验与决策记录）：
- 所有审阅提案均为工作区作用域内的结构化对象，不脱离 `DocumentSession` 乐观锁；
- 当人类在桌面端接受或拒绝任一提案时，人类决策始终具有最高优先级；
- 后续扩展多角色审批 CLI 子命令与持久化审计日志将统一经 `pica` CLI 与本地 IPC 暴露（不再依赖独立的 `pica mcp` stdio 入口）。
