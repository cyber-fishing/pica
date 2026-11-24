# 参与 Pica 开发

欢迎协作。Pica 正在按全新架构从零构建，请先阅读目标设计文档，再按 Cargo Workspace 边界做小步、可验证的提交。

## 1. 文档入口

开发前请先通读：

1. [技术设计索引](docs/README.md)
2. [原生 Markdown 编辑器目标架构](docs/architecture.zh-CN.md)
3. [Markdown 统一增量语法前端技术设计](docs/markdown-frontend.zh-CN.md)

任何涉及数据流、模块边界、坐标系、增量失效或诊断契约的改动，必须先更新 `docs/` 再写代码。

## 2. 分支与提交规范

1. 从最新 `main` 切出小分支：`feat/...`、`fix/...`、`docs/...`、`refactor/...`。
2. 每个提交只聚焦一个清晰主题，不混杂无关格式化或重命名。
3. 提交信息使用简洁前缀，例如 `feat(markdown): implement incremental block reuse`。
4. 不提交 `target/`、`dist/`、个人配置、凭据或未经同意的私有文档 fixture。

## 3. Workspace 边界红线

代码落地进入 Cargo Workspace 后，必须严格遵守以下依赖规则：

- `pica-buffer`、`pica-markdown`、`pica-editor`、`pica-export` **不得引入 `gpui` 依赖**；
- `pica-markdown` 不得执行文件 IO 或网络请求；
- 不得引入第二套 Markdown 解析器（如 `pulldown-cmark`）或基于正则的 Markdown 字符串预处理；
- 不得跨层传递裸 `usize` 坐标，必须显式区分 `BufferOffset` 与 `DisplayOffset`。

## 4. 改动检查矩阵

| 修改范围 | 必须验证 |
| --- | --- |
| `pica-buffer`（`Rope` / `Transaction` / Undo） | UTF-8/UTF-16/行号摘要一致性、CRLF/Emoji/多字节边界、CoW Undo/Redo 往返 |
| `pica-markdown`（Lexer / CST / 引用） | 叶子无损拼接还原、CommonMark 652/652、GFM/Pica 开关隔离、增量 vs 全量同构 Fuzz |
| 诊断与 QuickFix | 块级隔离无级联、未闭合围栏/公式的自动配对与三种 QuickFix、正常文本（如 `$100`）零误报 |
| `pica-editor`（`DisplayMap` / 命令） | `BufferOffset ↔ DisplayPoint` 双向映射、嵌套容器 Enter/Backspace/Tab、表格单元格转义与导航 |
| `pica-export`（HTML / PDF / Pandoc） | 与编辑器 CST 语义一致、安全 HTML 过滤、资源路径解析、外部进程无 shell 插值 |
| `pica-ui`（单 `EditorView` / Islands） | 渲染/源码 0ms 切换、大文档视口虚拟化、`ShapedLine` 缓存命中、跨块选区与中文 IME |

## 5. 测试与质量要求

- 代码提交前必须保证 `cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets` 与相关 `cargo test --workspace` 全绿（在对应 crate 建立后启用）。
- 核心引擎（`pica-buffer` / `pica-markdown` / `pica-editor`）优先编写无头纯 Rust 单元测试与随机属性测试（Property Fuzzing）。
- 绝不通过注释测试、降低断言或放宽黑盒回退来制造“通过”。

## 6. 隐私与安全

- 不得绕过系统权限控制；
- 私有文档、截图与个人配置不得在未获明确授权时上传或写入仓库；
- 外部网络与导出测试一律使用本地假数据或示例域名；
- 外部可执行程序（如 Pandoc、可选 Chromium）一律以参数数组调用，禁止 shell 拼接。

## 7. PR 要求

PR 描述应包含：
1. 改动背景与对应里程碑（M1–M5）；
2. 涉及 crate 与模块边界说明；
3. 对增量同构、坐标映射、无损保存或诊断策略的影响；
4. 实际执行的验证命令与完整结果；
5. 尚未覆盖的边界与后续风险。
