# Pica

Pica 是一个使用 Rust 2024 与 GPUI 构建的原生 Markdown 桌面编辑器，支持块级渲染编辑、Markdown 源码编辑，以及 HTML / PDF 导出。

## 构建与运行

需要 Rust 1.92 或更新版本，以及目标平台上 GPUI 所需的原生依赖。

```bash
cargo build --locked
cargo run -- path/to/file.md
cargo test --locked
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
cargo clippy --all-targets --all-features
cargo test --locked
```

自定义配置示例位于 `assets/`。macOS 本地打包脚本位于 `scripts/`。
