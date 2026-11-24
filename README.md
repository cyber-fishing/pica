# Pica

Pica 是一个使用 Rust 2024 与 GPUI 构建的原生 Markdown 桌面编辑器，支持块级渲染编辑、Markdown 源码编辑，以及 HTML / PDF 导出。

## 文档与协作

- [技术设计索引](docs/README.md)：最终目标架构及文档维护规则。
- [原生 Markdown 编辑器目标架构](docs/architecture.zh-CN.md)：统一语法信息、Native Document、Block 投影、测量、坐标和诊断。
- [Markdown 统一语法前端技术设计](docs/markdown-frontend.zh-CN.md)：lossless lexer、分层 Parser、CST、Native Adapter 与 Raw fallback。
- [协作与开发指南](CONTRIBUTING.md)：环境、分支、当前测试、已知失败和 PR 要求。

生产 Markdown 导入目前仍使用 `src/editor/document.rs`；CommonMark Native Adapter 尚未接管生产路径。

## 构建与运行

需要 Rust 1.92 或更新版本，以及目标平台上 GPUI 所需的原生依赖。

```bash
cargo build --locked
cargo run -- path/to/file.md
cargo run -- --help
```

发布构建：

```bash
cargo build --release --locked
```

生成的可执行文件为 `pica`，位于 `target/release/`。

## 主要能力

- 块级所见即所得编辑与源码模式
- 大文档视口渲染和宽度感知的高度估算
- 标题、列表、引用、表格、代码、公式、Mermaid、图片与脚注
- 主题和中英文语言包
- HTML 导出与本地 Chromium 驱动的 PDF 导出
- macOS、Windows、Linux 打包资源

## 开发检查

```bash
cargo fmt --all -- --check
cargo check --locked
cargo clippy --all-targets --all-features --locked
cargo test --locked -- \
  --skip cross_block_cut_writes_markdown_deletes_range_and_undo_restores
```

被排除的 Cut/Undo 用例仍有已知 SIGSEGV，不代表测试通过。`cargo check --no-default-features --locked` 目前也会因 `code_highlight.rs` 的条件编译问题失败。详细状态和定向测试见[协作与开发指南](CONTRIBUTING.md)。

自定义配置示例位于 `assets/`。macOS 本地打包脚本位于 `scripts/`。
