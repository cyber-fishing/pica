# ADR：可共享配置的 Markdown linter

- 状态：Accepted（Issue #13 首版）
- 配置：工作区根目录 `.pica-lint.toml`
- 决策：lint 是现有 `pica-markdown` CST 上的独立纯分析层；工作区配置由 `pica-workspace` 加载，UI、CLI 与 MCP 共享同一结果。

## 目标与边界

- 没有配置文件时使用同一套默认规则，不读取个人全局设置。
- 配置可提交到 Git；克隆同一工作区后得到相同规则、级别和参数。
- 默认只产生诊断，不在打开、保存、导出或普通编辑时自动改写文档。
- 不引入第二个 Markdown parser、正则预处理或对显示文本的猜测。
- 首版不自动规范围栏、表格或整篇格式；这些候选需要单独证明语义和 diff 安全性。

## 配置契约

```toml
version = 1

[rules]
trailing_whitespace = "warn"       # off | warn | error
mixed_list_markers = "warn"       # off | warn | error
consecutive_blank_lines = "warn"  # off | warn | error

[options]
max_consecutive_blank_lines = 1   # 1..=16
```

缺少文件时全部使用上述默认值。配置文件中的 `version` 必填；`rules`、`options` 及单个规则可省略并取默认值。未知字段、未知规则、未知级别、非整数/越界参数和不支持的版本都是明确错误，不得静默换用另一套配置。

## 默认规则与误报边界

### `VML001` — 非 hard-break 行尾空白

- 报告普通 CST 分支中紧邻换行或文档末尾的 `Whitespace` token。
- `HardBreak` 整体排除：CommonMark 的两个或更多尾随空格及反斜杠换行不受影响。
- `FencedCodeBlock`、`IndentedCodeBlock`、`CodeSpan`、`MathBlock`、`InlineMath`、`Frontmatter` 和 HTML 节点属于 literal/raw 内容，不检查其内部空白。
- QuickFix 只删除该 whitespace token，不删除换行；CRLF 保持为 CRLF。

### `VML002` — 相邻无序列表混用 marker

- CommonMark 会把不同的 `-`、`*`、`+` marker 分成不同 `List` 节点。本规则把同一父节点下、没有被空行或其他块分隔的相邻无序 `List` 视为一个视觉列表。
- 以首个 marker 为准，逐项报告不同的 marker；有序列表不参与，嵌套列表按各自父节点独立判断。
- QuickFix 只把 marker 字节替换为首个 marker。 blank line 会结束一组，因此不会跨段落或跨块统一格式。

### `VML003` — 超过上限的连续空行

- 直接读取 `BlankLines` 节点并按其中的 `LineEnding` 和最后一个无换行行划分源行，不重新扫描猜测块语义。
- 默认允许 1 个连续空行；可配置为 1–16。
- 诊断覆盖超限的尾部整行，QuickFix 仅删除这些行，保留前面的允许行、容器前缀和原有行尾。

不同规则可以指向相关源范围。批量修复优先采用完整的整行折叠，并去掉被该删除完全包含的 whitespace 删除，避免重叠 edit；其他冲突必须报错而不是生成无效事务。

## 统一消费与修复安全

- `pica-markdown::diagnostics` 保持既有结构/语义诊断；`diagnostics_with_lints` 在同一排序后的 `DiagnosticSet` 中追加配置化 lint。
- `WorkspaceSession` 打开时读取并校验 `.pica-lint.toml`，之后向 UI、CLI、MCP 提供同一配置。固定路径也经过工作区 sandbox，符号链接不能逃逸。
- Problems 主页面（当前文档与工作区扫描）、`pica check`、`doc_diagnostics`、`workspace_diagnostics` 和 QuickFix 工具均使用该配置。lint code、severity、UTF-8 byte range、message 与 CodeAction 的表示和既有诊断一致。
- 单项修复在应用前按当前 revision 重算并匹配 code/span/action。批量 lint 修复只选择每条 lint 的首选 action，合成排序、互不重叠的 `TextEdit` 列表，并以一次 `Transaction` 提交。
- UI 的批量按钮是显式操作并可通过一次 Undo 撤回；CLI / 语义批量工具要求 `expected_revision`，继续走 `read_only` / `inline_review` / `review_required` / `auto_apply` 和 `TransactionOrigin::Agent`。
- 工作区扫描通过不可变 `WorkspaceSnapshot` 组合打开文档的内存 Rope/CST 与未打开文档的磁盘源。GUI 与 `workspace_apply_safe_fixes` 共用 `safe_workspace_fix_edits` 稳定白名单，逐文件重算诊断、校验 revision/source 并独立提交；语义性 `DisableOpeningFence` 等 action 不进入批量白名单，剩余问题交给 Agent 的精确结构编辑工具。
- 所有修复测试必须比较增量与全量 CST/ReferenceIndex/诊断结果，并覆盖 LF、CRLF、CJK、emoji、hard break、literal 内容、配置错误及过期 revision。
