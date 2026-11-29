# 参与 Pica 开发

欢迎协作。请先阅读架构设计文档，并严格按照 Cargo Workspace 边界进行小步、可验证的提交。

## 1. 文档入口

开发前请先通读：

1. [技术设计索引](docs/README.md)
2. [原生 Markdown 编辑器目标架构](docs/architecture.zh-CN.md)
3. [Markdown 统一增量语法前端技术设计](docs/markdown-frontend.zh-CN.md)
4. [工作区与内置 MCP Server（AI-Native）技术设计](docs/mcp-server.zh-CN.md)

任何涉及数据流、模块边界、坐标系、增量失效或诊断契约的改动，必须先更新 `docs/` 再写代码。

## 2. 分支与提交规范

1. 从最新 `main` 切出小分支：`feat/...`、`fix/...`、`docs/...`、`refactor/...`。
2. 每个提交只聚焦一个清晰主题，不混杂无关格式化或重命名。
3. 提交信息使用简洁前缀，例如 `feat(markdown): implement incremental block reuse`。
4. 不提交 `target/`、`dist/`、个人配置、凭据或未经同意的私有文档 fixture。

## 3. Workspace 边界红线

代码落地进入 Cargo Workspace 后，必须严格遵守以下依赖规则：

- `pica-buffer`、`pica-markdown`、`pica-editor`、`pica-workspace`、`pica-export`、`pica-git`、`pica-lark`、`pica-mcp`、`pica-settings`、`pica-pdf`、`pica-release`、`pica-cli` **不得引入任何 GPUI 家族依赖**（`gpui-pre`、`gpui-kit`、`gpui-component`、`gpui-base`）；
- `pica-ui` 的外围控件只能经 `pica_ui::components` 门面使用组件库，且不得使用其富文本/Markdown 视图、语法高亮或多行/代码编辑输入（[ADR 0001](docs/adr/0001-ui-component-layer.zh-CN.md)）；
- `pica-markdown` 不得执行文件 IO 或网络请求；
- 不得引入第二套 Markdown 解析器或基于正则的 Markdown 字符串预处理；
- 不得跨层传递裸 `usize` 坐标，必须显式区分 `BufferOffset` 与 `DisplayOffset`；
- 可选语法高亮 feature 必须保持 `--no-default-features` 可干净编译。

## 4. 改动检查矩阵

| 修改范围 | 必须验证 |
| --- | --- |
| `pica-buffer`（`Rope` / `BufferMetadata` / `Transaction` / Undo） | UTF-8/UTF-16/行号摘要一致性、BOM/CRLF/Emoji/Grapheme 边界、CoW Undo/Redo 与 `saved_revision` |
| `pica-markdown`（Lexer / CST / Slug / 引用） | 叶子无损拼接还原、CommonMark 652/652、GFM/Pica/Frontmatter 开关隔离、GFM §4.10 表格转义、Heading Slug、增量 vs 全量同构 Fuzz |
| 诊断与 QuickFix | 块级隔离无级联、未闭合围栏/公式/Frontmatter 的自动配对与三种 QuickFix、正常文本（如 `$100`）零误报、i18n 结构化参数 |
| `pica-editor`（`DocumentSession` / `PaneState` / `DisplayMap` / 命令 / 查找） | `BufferOffset ↔ DisplayPoint` 双向映射、IME 组合态冻结、多窗格选区偏移同步、嵌套容器与表格命令、跨折叠查找与原子批量替换 |
| `pica-workspace`（工作区 / 文件树 / 全局搜索 / 双链） | `DocumentRegistry` 规范化路径去重、`.gitignore` 过滤、全局搜索内存优先、重命名更新相对链接 |
| `pica-mcp`（内置 MCP Server） | Live-Attached 与 Headless 双模式、`expected_revision` 冲突拒绝、工作区路径沙箱（含防符号链接逃逸）、三级权限与审阅流 |
| `pica-export`（统一 Pandoc 导出） | CST → Pandoc JSON AST 语义保真、安全 HTML 净化、Mermaid 临时资产与清理、随包运行时校验与两阶段 PDF、参数数组无 shell 插值 |
| `pica-git`（工作区 Git） | 临时裸仓库端到端（提交/推送/快进拉取/拒绝非快进/冲突）、CJK/emoji/空格与子目录路径、无仓库/无远端/认证不可用、环境白名单与凭据不落盘、超时/取消/单写者、仓库配置无法执行程序、`send-pack` 推送模式（地址改写、HTTP(S)/remote helper 在计划阶段被拒、跟踪分支） |
| `pica-lark`（飞书原生 Markdown 同步） | fake CLI argv/stdin/私有 cwd/环境白名单、结构化 envelope、超时/取消/有界输出、版本快照与分页竞态、Base/Local/Remote 三方合并、CJK/emoji/CRLF/LF、私有原子 Base/恢复存储、expected revision 单事务与多 Pane/Undo/dirty；真实账户测试独立 opt-in |
| `pica-pdf`（PDF 只读资源 / 页面几何 / 光栅化） | 多页与旋转页几何、损坏/加密输入、文件与像素上限、无 GPUI 依赖 |
| `pica-release` / 桌面包 | 本地 fake transport、stable SemVer、恶意 URL、超时/大小上限、无 GPUI；tar/zip 单根布局、CLI 相对位置、SHA-256 不覆盖、各平台实际解包与 CLI 冒烟 |
| `pica-ui`（`EditorCanvasElement` / `DirtyFlags` / Islands / 文件 I/O） | 渲染/源码 0ms 切换、光标闪烁零 shaping、`ScrollAnchor` 防跳屏、超长单行不卡顿、Tree-sitter 超时熔断、安全图片管线、PDF 连续滚动与页码链接、URI 白名单、双格式剪贴板、原子保存与外部变更冲突 |

## 5. 测试与质量要求

- 代码提交前必须保证 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets` 与相关 `cargo test --workspace` 全绿（在对应 crate 建立后启用）。
- 默认测试不执行真实 `git push`：`pica-git` 的 `workflow`、`publish`、`safety` 与 `pica-ui` 的 `git_panel` 通过 `pica_git::testing::push_shim()`（`crates/pica-git/tests/support/git-push-shim.sh`）运行 git。shim 把 `push` 改写为 `git send-pack`（只接受本地路径与 `file://`，其他远端直接退出 2），`send-pack`（设置页 Git 选择它时 Pica 直接运行）受同一条限制，其余命令原样交给真实 git。只有 `pica-git` 的 `real_push`（真实 `git push` 下的 pre-push 钩子与一次发布推送）放在 `push-tests` feature 之后，原因是有些机器的安全监控会拦截或告警任何 `git push`。改动推送路径时，请在允许推送的环境里运行 `scripts/check-git-push-tests.sh`。
- 核心引擎（`pica-buffer` / `pica-markdown` / `pica-editor`）优先编写无头纯 Rust 单元测试与随机属性测试（Property Fuzzing）。
- 绝不通过注释测试、降低断言或放宽黑盒回退来制造“通过”。

## 6. 隐私与安全

- 不得绕过系统权限控制；
- 私有文档、截图与个人配置不得在未获明确授权时上传或写入仓库；
- 外部网络与导出测试一律使用本地假数据或示例域名；
- 外部可执行程序（随包 Pandoc 与 Typst）一律以参数数组调用，禁止 shell 拼接。

## 7. PR 要求

PR 描述应包含：

1. 改动背景与对应里程碑（M1–M5）；
2. 涉及 crate 与模块边界说明；
3. 对增量同构、坐标映射、无损保存或诊断策略的影响；
4. 实际执行的验证命令与完整结果；
5. 尚未覆盖的边界与后续风险。
6. 若改变了用户可见能力（新增、部分实装、移除），同步更新 [能力状态页](docs/feature-status.zh-CN.md) 并把核对基线写成“PR 编号 + 该 PR 基于的 `main` commit”（合并前无法得知合并 commit，不要预填）；合并后若基线落后，由下一个触及本页的 PR 顺带刷新。
