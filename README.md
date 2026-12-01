<div align="center">
  <img src="docs/assets/pica.svg" alt="Pica 图标" width="120" height="120">

  # Pica

  **写 Markdown，也给 AI Agent 一个可靠的编辑接口。**

  Rust · GPUI · 本地文件 · 内置 MCP Server
</div>

Pica 是一个原生、轻量的 Markdown 笔记工作台。编辑核心不使用 Electron、Tauri 或 WebView；你的笔记始终是工作区里的普通文本文件，可以直接用 Git 管理，也能被其他工具读取。

无论输入来自你还是 AI Agent，Pica 都让编辑、预览、诊断、搜索和导出共享同一份文档与同一条语法管线。

## 为长期写作而设计

- **原生编辑体验**：Rust + GPUI 直绘画布，支持 Live / 源码模式、多标签页、分屏、IME、CJK 与 Grapheme 边界。
- **忠实于 Markdown**：统一增量 Green/Red CST 支持 CommonMark、GFM、Frontmatter 与 Pica 扩展，保留原始文本、空白和换行。
- **不只是正文**：表格、Callout、LaTeX 公式、Mermaid、代码高亮、本地图片、查找替换、诊断与 QuickFix 都进入同一条渲染管线。
- **工作区就在文件夹里**：文件树、跨文件搜索、大纲与链接索引围绕普通 `.md` 文件工作，不需要导入私有数据库。
- **设置随你调整**：浅色、深色或跟随系统，正文排版即时预览；界面支持 English 和简体中文。
- **为意外留好后路**：原子保存、外部修改冲突提示与本地崩溃恢复，避免一次异常毁掉未保存的工作。

## AI 可以读，也必须按规则写

Pica 内置 MCP Server，可独立以 Headless 模式运行，也可 Live-Attached 到正在运行的桌面工作台。Agent 能读取大纲、章节、诊断和表格，并通过结构化工具提出或提交编辑。

写操作不是无约束地覆盖文件：工作区路径沙箱限制访问范围，`expected_revision` 防止基于旧内容误写，`read_only`、`review_required` 和 `auto_apply` 则让自动化程度保持可控。

```bash
# 连接当前桌面实例；未运行桌面时独立打开工作区
cargo run -p pica-cli -- mcp --workspace /path/to/notes

# 只读访问，或要求所有 Headless 写入先经过审阅
cargo run -p pica-cli -- mcp --workspace /path/to/notes --mode read-only
cargo run -p pica-cli -- mcp --workspace /path/to/notes --headless --mode review-required
```

## 快速开始

最低支持 Rust 版本（MSRV）是 1.92（见 `Cargo.toml` 的 `rust-version`）。`rust-toolchain.toml` 只指定 `stable` 通道并附带 `rustfmt` 与 `clippy`，并不固定具体编译器版本；低于 1.92 的编译器无法构建本项目。

```bash
git clone https://github.com/shihuaidexianyu/pica.git
cd pica

# 打开一个笔记文件夹，或某个 Markdown 文件所在的工作区
cargo run -p pica-desktop -- /path/to/notes
```

### 命令行工具

```bash
# 检查整个工作区
cargo run -p pica-cli -- check --workspace /path/to/notes

# 检查单篇笔记并输出 JSON，供 Agent 或 CI 读取
pica check --workspace /path/to/notes --format json note.md

# 预览、检查差异，或显式写回格式化结果
pica format --workspace /path/to/notes note.md
pica format --workspace /path/to/notes --check note.md
pica format --workspace /path/to/notes --write note.md

# 搜索纯文本或正则表达式
cargo run -p pica-cli -- search "待办" --workspace /path/to/notes
cargo run -p pica-cli -- search "^# " --workspace /path/to/notes --regex

# 导出；除 JSON AST 外需要安装 Pandoc
cargo run -p pica-cli -- export note.md --to html --output note.html
cargo run -p pica-cli -- export note.md --to docx --output note.docx
```

HTML、DOCX、EPUB、ODT、RTF、LaTeX、Typst、PPTX、Plain、Markdown 与 PDF 均由同一份 CST 转换为 Pandoc JSON AST 后导出。PDF 还需要本机安装受支持的排版引擎。

## 一份文档，一条数据流

```text
                   ┌─ GPUI EditorView：编辑与实时预览
Rope ─ Transaction ├─ pica-markdown CST：诊断、QuickFix 与结构命令
                   ├─ Workspace：搜索、大纲与链接索引
                   ├─ Export：Pandoc JSON AST → 多种格式
                   └─ MCP：Agent 上下文与受控编辑
```

不可变 Copy-on-Write `Rope` 是唯一的文本真相，`pica-markdown` 是唯一的 Markdown 语法前端。核心逻辑保持无 GPUI 依赖，可独立进行单元测试、属性测试和无头调用。

## 项目状态

Pica 仍处于早期开发阶段，接口、配置格式和交互可能继续调整。目前提供 macOS 打包脚本；安装包签名、公证和自动更新尚未完成。远程图片默认加载与磁盘缓存仍在设计中，本地图片预览已经可用。

## 许可

Pica 目前闭源，版权所有，保留一切权利。仓库不附带开源许可证，未经授权不得复制、分发或用于其他产品。

## 文档与贡献

- [技术设计索引](docs/README.md)：系统图、架构约束与文档阅读顺序。
- [编辑器架构](docs/architecture.zh-CN.md)：Buffer、CST、DisplayMap、直绘画布与持久化。
- [Markdown 前端](docs/markdown-frontend.zh-CN.md)：无损增量语法树与诊断规范。
- [工作区与 MCP Server](docs/mcp-server.zh-CN.md)：资源共享、Agent 工具与安全边界。
- [协作与开发指南](CONTRIBUTING.md)：模块边界、测试要求与提交流程。

提交代码前运行完整门禁：

```bash
./scripts/check.sh
```

也可以启动外围组件陈列，检查浅色与深色主题：

```bash
cargo run -p pica-ui --example components
```
