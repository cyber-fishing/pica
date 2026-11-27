# M3 统一导出与 Headless MCP 验收记录

> 范围：对应架构 §14 的 M3 收尾。本文记录 Frontmatter、Backlinks、AST、引用重命名和真实 Pandoc 导出的实现边界。性能结论不替代 M1/M2 已记录的预算与基准。

## 1. 统一 CST 元数据与 AST 接口

`pica-editor::frontmatter_metadata` 和 `frontmatter_rewrite` 只消费 `pica-markdown` 已定位的 leading `Frontmatter` CST 块。YAML/TOML 库仅解释该块 body，不扫描 Markdown、不建立第二套语法树。

- 读取仅接受闭合、合法且顶层为 map 的 YAML/TOML；缺失、未闭合或非法块返回 `None`，不产生看似可用的部分元数据。
- 更新支持递归 merge 与顶层删除；已有 TOML 保持 TOML，新块使用 YAML。已有非法块拒绝覆盖，避免丢失无法理解的元数据。
- 每次更新产生一个 whole-block replacement 或 offset-0 insertion，正文位于 edit range 外；保留正文原始 UTF-8 字节、CJK/Emoji、BOM 与 CRLF/LF。空 patch 且无删除不制造空事务。
- MCP `doc_frontmatter` / `pica://doc/{path}/frontmatter` 共用读取函数；`doc_update_frontmatter` 强制 `expected_revision`，经同一文档闸门、`TransactionOrigin::Agent` 和 review/auto-apply 策略提交，可一步撤销。

`doc_ast` 与 `pica://doc/{path}/ast` 返回 `{ path, revision, ast }`。`ast` 是 `pica-export` 的完整 Pandoc JSON AST，含 `pandoc-api-version: [1,23,1]`，不是另一份摘要 AST。默认 HTML 净化和 `ImagePolicy::LocalOnly` 与高层导出一致。

## 2. Backlinks 与多文件重命名审阅

`doc_backlinks` 和 `pica://doc/{path}/backlinks` 来自同一 `WorkspaceIndex`，返回入链、出链和 skipped 文档；链接包含 source/destination、原始文本、精确 UTF-8 byte span、目标与 `valid` / `missing` / `invalid` 状态。外部 URI 与纯锚点不成为跨文件边，其他文档的内部 `Revision` 不出现在响应中。

`doc_rename(update_links=true)`（默认值）把移动文档的出链及所有入链更新固定在一个 `RenameReferences` 计划中：

- `ProposalAction::Rename` 显式保存所有路径、精确 edits、打开文档 revision 与磁盘原始字节指纹；`update_links=false` 保留只移动文件的行为。
- 接受审阅或 auto-apply 时，源文档与所有已打开引用文档再次经过文档闸门和 revision 对账；冲突只暴露服务器级不透明 revision token，绝不泄露从 0 开始的会话内部计数。
- 计划时 disk-only、接受时已打开的文档会触发冲突，不绕过共享 `DocumentSession` 直接写盘。
- 打开文档以 `TransactionOrigin::Agent` 提交一次可撤销事务并返回新 token；disk-only 文档保留原编码/换行并原子写入，其 `revision` 为 `null`。
- 多文件应用仍**不是可回滚的跨文件事务**。预检后的晚阶段 I/O 失败会如实报告，已完成修改不会自动回滚。

## 3. 导出资源、格式与安全边界

`prepare_export` 是统一的高层准备入口：同一 CST 先转 Pandoc AST，再为一次任务创建私有临时目录。

- Mermaid 纯 AST 默认仍为 `CodeBlock`；只有 `prepare_export` 对编译/容器格式显式启用 Image 投影。HTML/EPUB 使用 SVG，DOCX/ODT/RTF/PPTX/PDF 使用 2× PNG。LaTeX/Typst/Plain/Markdown 源码产物保留 Mermaid 代码和原始安全相对图片路径，不引用任务结束后删除的临时文件。渲染失败返回带 diagram index 的结构化错误，不静默切换另一套渲染器。
- PNG 在分配前限制非有限/非正尺寸、8192 单边上限和 16 Mi 像素总量；实现使用锁定的 `resvg 0.45.1`，不引入要求 Rust 1.87 的 `resvg 0.47`。
- 本地图片经 AST 词法策略过滤后，再次 percent-decode、canonicalize，并确认真实目标位于 canonical document dir 内且为 regular file。符号链接逃逸、远程 URL、绝对路径和路径逃逸均降级为 alt Span；可读文件上限 64 MiB。
- 允许的图片复制为任务内 `.pica-generated/image-N.ext`，Pandoc 不直接读取源目录图片。Mermaid 和本地图片复用相同临时资源路径，`PreparedExport` Drop 后清理。
- light/dark 主题生成确定性 CSS；HTML 使用 `standalone`、`--css` 和 `--embed-resources`，所以临时 CSS/SVG/PNG 清理后产物仍自包含。MCP 不接受远程资源开关或任意外部 CSS/模板路径。
- `ExportFormat` 与 CLI/MCP 统一覆盖 HTML、PDF、DOCX、EPUB、ODT、RTF、LaTeX、Typst、PPTX、Plain、Markdown。Pandoc 始终只收到 `--from=json` 的 stdin AST。

CLI 既有 `--allow-remote-images` 仍是显式的低层 `AllowRemote` 选项；它不自动获得 MCP 的资源物化与 SSRF 防线。不得把 CLI 的该选项描述为已经实现下载体积、像素、DNS/IP 和 SSRF 防护。

## 4. MCP `doc_export`

### 4.1 既有 M3 实现（issue #114 前）

`doc_export` 从文档闸门读取当前内存 `Rope` 和 CST，输出路径必须在工作区真实路径沙箱内，扩展名必须与格式匹配，不得覆盖源文档或任何已有 Markdown 文档。`standalone=false` 当前明确拒绝，因为生成主题和 Mermaid 资源必须随产物保留。

工具使用真实 Pandoc 探测（10 秒上限）和导出（60 秒上限）；PDF 按既定顺序探测引擎。成功响应包含路径、当前不透明 revision、输出路径、格式、主题、Pandoc 版本和字节数。它不改写源 Markdown，因此旧实现将其作为只读文档能力，但会按请求创建或替换非 Markdown 导出产物。此段及 §5 的测试记录不代表 issue #114 契约已经实现或通过验收。

### 4.2 issue #114 产物写权限与覆盖保护

除下列写入语义外，既有格式、资源和 `standalone` 边界保持不变；完整规范见 `docs/mcp-server.zh-CN.md` §5.3。当前实现与回归范围包括：

- `doc_export` 改为独立的 `ArtifactWrite`，`readOnlyHint=false`，不按普通 Read 或文档 Write 处理；新增 `overwrite=false` 与可选 `expected_output_fingerprint`，既有新建产物调用无需迁移。
- 新建非 Markdown 产物在 `read_only`、`review_required`、`auto_apply` 下都立即导出。已有目标必须传 `overwrite=true`，否则返回带 `current_output_fingerprint` 的 `ALREADY_EXISTS`；Markdown 目标永不通过 `doc_export` 覆盖。
- 对已有非 Markdown 目标的覆盖：`read_only` 返回 `WRITE_FORBIDDEN`；`review_required` 创建绑定源 revision 和当前输出指纹的本地人工提案；`auto_apply` 要求 `expected_output_fingerprint`，缺失返回 `INVALID_ARGUMENT`。
- 输出指纹是已有目标精确字节的 SHA-256，以 64 个小写十六进制字符表示；提案创建或直接应用对账时不匹配返回 `DISK_CONFLICT`。即使 Agent 使用 `ALREADY_EXISTS` 返回的指纹重试，初始提案创建或直接应用仍须重新对账。
- 导出写入同级临时文件；新建采用原子 no-clobber 发布。覆盖在发布前一刻重新验证沙箱、源/输出非别名、目标类型及精确指纹；目标在导出期间变化或消失则失败，不得覆盖。接受审阅时再次检查源 revision。
- 输出必须位于工作区内，词法或真实路径中的 `.git` 组件始终禁止；其他隐藏或 gitignored 输出目录为 build/dist 工作流有意保留，但仍受沙箱与覆盖规则约束。已有 Markdown 按请求路径与真实路径共同识别，不能借 symlink 别名覆盖。源文档继续通过既有 listed-document 闸门。
- 本地审阅 manifest 将导出表示为文件操作，不伪造文本 diff；Accept 继续绑定 `expected_plan_hash`，只经本地人类审阅 API，不提供 Agent 可调用的 accept RPC。

上述写权限、指纹对账、临时产物与发布边界已经代码实现；§4.2 的确定性回归使用本地 synthetic Pandoc，不依赖网络或私人文件。2026-11-28 已在新构建配置下执行并通过完整 `scripts/check.sh`，包含默认与 `no-default-features` 测试、Clippy、格式、doctests 和组件边界。

## 5. 真实 Pandoc 验收

环境：Linux，Pandoc 3.1.3，本机存在 XeLaTeX/LuaLaTeX。显式运行：

```bash
cargo test -p pica-export --test real_pandoc --locked -- \
  --ignored --test-threads=1
cargo test -p pica-mcp --test export --locked -- \
  --include-ignored --test-threads=1
```

覆盖并通过的语义包括：

- Pandoc 3.1.3 接受 `[1,23,1]` AST，标题、表格、强调和结构化 inline math 正确进入 HTML；
- 全部十种非 PDF 格式及真实 PDF 引擎成功产出非空文件，DOCX/EPUB/ODT/PPTX 为 ZIP，PDF 具有 `%PDF-` 文件头；
- 自包含 dark HTML 内嵌主题 CSS、Mermaid SVG、本地 PNG，净化 `<script>` / 事件属性，剔除回环远程图片，不遗留 `.pica-generated` URL；
- MCP 从当前内存导出并保留源文档，词法 `..` 与 symlink 输出逃逸均返回 `OUTSIDE_WORKSPACE`，错误输出在启动 Pandoc 前被拒绝。

常规 CI 中这些测试继续以 `ignored` 保护，只有显式命令才要求本机安装 Pandoc；普通测试不会伪造外部进程成功。

## 6. 回归范围与既有边界

回归覆盖 YAML/TOML、CJK/Emoji、CRLF、Frontmatter revision 冲突与撤销、AST/Backlinks Resource 和 Tool 一致性、review 中引用文档并发编辑、重命名后一步撤销、Mermaid 顺序与资源清理、远程/绝对/逃逸/符号链接资源剔除，以及 Pandoc 参数的精确数组和超时/取消行为。

M1 已记录的富 Markdown Green CST 内存预算未达项不因 M3 完成而消失。M3 没有实现 OS 文件监听、持久化工作区索引或跨文件事务回滚，也不把这些留待后续里程碑的能力算作本次验收通过。

2026-11-25 最终代码已执行并通过：`cargo fmt --all -- --check`、`git diff --check`、`cargo clippy --workspace --all-targets --locked -- -D warnings`、`cargo clippy -p pica-ui --no-default-features --all-targets --locked -- -D warnings`、`cargo test --workspace --locked -- --test-threads=1` 和 `cargo test -p pica-ui --lib --no-default-features --locked -- --test-threads=1`（181/181）。真实 Pandoc export 为 5/5，MCP export 含 ignored 验收为 2/2。既有 `proc-macro-error2` future-incompatibility 提示未在本 issue 修改。
