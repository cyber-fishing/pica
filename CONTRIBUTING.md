# 参与 Pica 开发

欢迎协作。请先做小而有边界的修改，并在 PR 中说明实际验证范围。解析、序列化、选择、撤销和 GPUI 布局之间存在跨模块不变量，不建议无回归测试地整体替换。

## 1. 文档入口

- [技术设计索引](docs/README.md)
- [原生 Markdown 编辑器目标架构](docs/architecture.zh-CN.md)
- [Markdown 统一语法前端技术设计](docs/markdown-frontend.zh-CN.md)

前两份描述最终目标，不是当前功能清单。修改解析、保存、source mapping、选择或撤销时，三份都应阅读；纯 UI/主题修改至少需要理解块呈现和事件边界。实现现状和已知失败以本指南及实际代码为准。

## 2. 环境

- Rust 1.92 或更新版本；
- 目标平台所需的 GPUI 原生依赖；
- PDF 导出需要本地 Chrome/Chromium/Edge，可用 `CHROME` 指定；
- 额外格式后端需要本地 Pandoc，可用 `PANDOC` 指定；该后端目前尚未接入导出菜单。

```bash
git clone https://github.com/shihuaidexianyu/pica.git
cd pica
cargo build --locked
cargo run -- path/to/file.md
```

这是私有仓库，协作者需要先获得 GitHub 访问权限。不要提交个人配置、账号 token、私有文档或与本项目无关的本地文件。

## 3. 分支与提交

1. 从最新 `main` 创建小分支：`feat/...`、`fix/...`、`docs/...` 或 `refactor/...`。
2. 每个提交只处理一个逻辑主题，避免把机械重命名与行为修改混在一起。
3. 提交信息使用简洁前缀，例如 `fix: invalidate grouped row strides`。
4. 不提交 `target/`、`dist/`、个人配置、凭据或未经同意的私有 fixture。
5. 通过 PR 说明动机、实现边界、测试和剩余风险；解析/编辑改动应由另一位协作者审查。

## 4. 常规验证

```bash
cargo fmt --all -- --check
cargo check --locked
cargo clippy --all-targets --all-features --locked
```

当前完整测试需要先排除一个已知的独立 Cut/Undo SIGSEGV 用例：

```bash
cargo test --locked -- \
  --skip cross_block_cut_writes_markdown_deletes_range_and_undo_restores
```

最近核对结果为 **890 passed、2 ignored、1 filtered out**。该数字只是 2026-11-24 的基线，提交时必须以本地实际输出为准。被排除用例没有通过，也不得在 PR 中写成完整测试全绿。

定向测试使用完整名称的子串：

```bash
cargo test updater --locked
cargo test commonmark --locked
cargo test diagnostic --locked -- --nocapture
cargo test projection_changes_refresh_diagnostic --locked -- --nocapture
```

### 当前未通过的构建门禁

`cargo check --no-default-features --locked` 目前在 `src/components/markdown/code_highlight.rs` 失败：可选 Tree-sitter 类型和语言 crate 的条件编译保护不完整。不要宣称 reduced-feature 构建通过；修复该问题时，应把无默认特性检查加入实际验证。

### 其他已知限制

- Cut/Undo SIGSEGV 尚未修复。
- Native Adapter 尚未接管生产导入。
- 私有仓库的匿名自动更新 manifest/release 分发方式尚未确定。
- 自动化测试不能替代真实应用中的焦点、IME、滚动和跨窗口交互验收。

## 5. 改动检查矩阵

| 修改范围 | 必须额外检查 |
| --- | --- |
| block kind、导入或序列化 | canonical round trip、Raw fallback、source mapping、模式切换、undo |
| inline fragment 或 delimiter | clean/projected 映射、UTF-8 边界、selection、IME、诊断 range |
| `DocumentTree` 结构 | DFS 快照、parent/content UUID、list ordinal、grouped-row cache |
| block 高度、字体、主题或宽度 | 离屏估算、挂载实测、scrollbar、focused island、表格和媒体宽度 |
| 焦点或 disclosure | `PresentationChanged`、布局失效、dirty 状态不变、undo 不增加内容快照 |
| table cell | cell entity 与 `TableData` 同步、 owning table 行缓存、键盘导航 |
| 图片/link/footnote registry | tree blocks 与 table cells 的共享上下文、序列化和导出 |
| source highlighting | 原文不变、token span、IME range、编辑/source 呈现策略 |
| HTML/PDF/Pandoc 导出 | 保存用 Markdown、资源路径、外部进程错误；不要只测 live renderer |
| i18n/theme | 内置中英文、部分语言包继承、规范化 JSON、无硬编码 UI token |

## 6. 测试要求

- 新行为至少增加一个能失败于旧实现的回归测试。
- bug fix 应先能描述触发输入、错误结果和修复后的不变量。
- 坐标测试使用 UTF-8 byte offset，并包含非 ASCII、组合字符或 emoji 的适当案例。
- GPUI 测试优先复用现有 `#[gpui::test]` 和 `TestAppContext` 模式。
- 不用注释掉失败测试、扩大 Raw fallback 或降低断言来制造通过。
- 无法运行的测试必须在 PR 中列出原因，不能省略。

## 7. UI、隐私与外部服务

- 不绕过 macOS accessibility、screenshot 或系统权限拒绝。
- 私有本地文档、截图和个人信息不得在未获明确同意时上传或发送到外部服务。
- 外部链接、图片和更新测试使用 fake HTTP client 或示例域名，避免泄露真实文档。
- UI 文本进入 i18n，视觉值进入 theme；不要在 block 逻辑里散落硬编码颜色和文案。
- hover 不应引发布局尺寸抖动；控件空间需要稳定预留。

## 8. PR 内容

建议包含：

1. 问题与目标；
2. 实现方案及涉及模块；
3. 对 canonical source、Raw fallback、坐标和 dirty/undo 的影响；
4. 实际执行的命令与结果；
5. 未覆盖场景和已知风险；
6. UI 改动在获得同意且不含隐私内容时附截图或录屏。

如果改动了生产导入、架构所有权、坐标体系或迁移状态，必须在同一 PR 更新 `docs/`。不要把“计划做”写成“已验证”。
