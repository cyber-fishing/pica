# Rune 重写：全功能对等状态与后续真机验收清单

## 检查点与范围

- 工作树：`/home/hw/pica`，分支 `feat/rune-ui-full-parity`（基于 `feat/rune-ui-rewrite` `23abf2b` 并整合 `fix/user-acceptance-followups` 修复，与现有 `pica-ui` / `pica-desktop` 共存）。
- 原则不变：正文真相唯一留在 `pica-buffer::Rope` + `pica-markdown` 无损 CST + `pica-editor::DocumentSession` / `DisplayMap`；不引入 `rune::TextEdit` 正文镜像，不启用 `rune-kit/markdown` 或 `pulldown-cmark`；`pica-ui` 与 `pica-desktop` 保持可编译、可测试。

## 已完成并集成的模块（全部启用并接入 `WorkbenchState`）

1. **核心编辑器与大文档虚拟化**（`view.rs`, `input.rs`, `pointer.rs`, `visual_motion.rs`, `editor_decorations.rs`, `rich_islands.rs`）
   - 精确 pointer hit-testing、visual-row 移动、跨块拖选、IME preedit/Commit、Undo/Redo、查找高亮、5 秒 Agent 编辑高亮、诊断波浪线 + QuickFix 浮层。
   - Live 模式支持 YAML Frontmatter 卡片、Callout 卡片、引用竖线、单事务可点击任务列表复选框、RaTeX 块级/行内数学公式、原生 GPU 矢量 `rune-mermaid` + `ZoomPan`、Tree-sitter 围栏代码高亮、交互式 2D GFM 表格（含 `El::anchored_fit` 上下文菜单）与本地媒体嵌入。
   - 大文档（`> 64` 顶层块）自动启用 `El::virtual_rows` 虚拟化渲染（外层 `.scroll(...)` + 内层 `.growth(GrowthSpec::default()).virtual_rows(...)`）。
2. **工作台壳层、多工作区与持久化**（`workbench_host.rs`, `workbench_chrome.rs`, `menus.rs`, `status_chrome.rs`, `document_location.rs`, `window_dock.rs`, `persistence.rs`, `media_import.rs`, `quick_open.rs`, `commands.rs`, `keybindings.rs`, `i18n.rs`, `theme.rs`）
   - 跨平台菜单栏（macOS 原生 `App::menu_item`，Linux/Windows 窗口内菜单栏）、左侧 44px Activity Bar、可折叠侧边栏、底部状态栏（任务中心 + 通知中心毛玻璃浮层）、`< 720px` 紧凑视口自适应。
   - 多工作区 `WorkspacePool`、`SingleInstanceHost` 单实例启动转发、`WindowDock`（分屏/历史/最近文件/已关闭标签恢复）、非阻塞 `SaveFlow`、自动保存、崩溃恢复快照、会话恢复、文件变更监听、拖放/剪贴板 PNG 媒体导入、macOS 2 秒双击 `Cmd+Q` 退出确认、可配置快捷键（`KeybindingsHost` + `rune_kit::ShortcutRecorder`）、完整中英文 i18n 键校验（`tests/i18n_keys.rs`）。
3. **文件树、搜索与多模态查看器**（`files_panel.rs`, `workspace_search.rs`, `search_host.rs`, `folder_browser.rs`, `pdf_viewer.rs`, `resource_viewer.rs`）
   - 完整文件树操作（新建/重命名/删除/揭示/飞书/发布右键菜单）、全局搜索与文档大纲、基于 `El::virtual_grid` 的文件夹浏览器、基于 `pica-pdf` + `rune::Latest` 的 PDF 查看器、基于 `rune::Player` / `AudioClipPlayer` / `ZoomPan` 的图片与音视频资源查看器。
4. **审阅、诊断、导出、Git/GitHub/发布与飞书**（`problems_panel.rs`, `review_panel.rs`, `comparison.rs`, `export_panel.rs`, `site_visibility.rs`, `site_export.rs`, `git_panel.rs`, `github_host.rs`, `publish_panel.rs`, `feishu_panel.rs`, `settings.rs`, `settings_host.rs`）
   - 全部 17 个官方插件运行时门控与即时拆卸；设置页支持主题/排版即时预览、官方插件分组管理与快捷键录制。
   - 问题诊断面板与批量修复、Live MCP + Agent 审阅会话（`rune_kit::diff::DiffView`）、磁盘冲突对比弹窗、文档导出抽屉、静态站点可见性树与导出流、Git 状态/暂存/提交/推送/历史/diff、GitHub 账号与连接对话框、静态站/文档站发布侧边栏与向导、飞书导入/链接/冲突审阅/推送模态框。

## 自动化验证与未覆盖的真机验收项

- **已通过自动化门禁**（不含外部网络与真实账号）：
  - `pica-rune-ui` 全量单元与 headless `rune::Runtime` 端到端对等测试（含 `full_parity_tests` 与 `tests/i18n_keys`）
  - 全 workspace 测试 + `pica-ui` / `pica-rune-ui` 各自 `--no-default-features` 测试
  - `cargo fmt --all -- --check`、全 workspace 及 `--no-default-features` 严格 Clippy `-D warnings`、`scripts/check-boundaries.sh`
- **仍待人工真机验收**（不可由 headless 测试替代）：
  - macOS / Windows / Linux 真实图形窗口下的视觉排版、毛玻璃模糊、滚动惯性与三平台系统 IME（中文/日文/死键）
  - 真实外部 Pandoc / Typst 导出二进制、真实系统 Git 远端推送、真实 GitHub OAuth/Pages 与真实飞书账号读写流程
  - 大文档（100k 行 / 10 MiB）实机帧率、内存占用与打包分发（DMG / tar.gz / zip）验收
