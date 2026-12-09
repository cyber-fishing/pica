# Rune 桌面工作台：架构现状与真机验收清单

## 当前定位与边界

- **唯一桌面宿主**：Pica 桌面端（`apps/pica-desktop` → `crates/pica-rune-ui`）已完成向纯 **Rune** 架构的切换，整个 workspace 零 GPUI 依赖（由 `scripts/check-boundaries.sh` 强制校验）。
- **核心架构不变**：文档真相唯一保留在 `pica-buffer::Rope` + `pica-markdown` 无损增量 Green/Red CST + `pica-editor::DocumentSession`；应用状态与插件门控保留在无 UI 依赖的 `pica-workbench`；严禁使用 `rune::TextEdit` 正文镜像、禁用 `rune-kit/markdown` 与任何第二套 Markdown 解析器。
- **CLI-First 控制面**：桌面端运行本地当前用户 Unix Socket（`pica-ipc`），`pica` CLI 与 [`skills/pica/SKILL.md`](../skills/pica/SKILL.md) 优先直连桌面实时工作区并在离线时自动回退至同一套 CST 的无头模式。

## 已完成并集成的核心模块

1. **核心编辑器、精确光标定位与大文档虚拟化**（`view.rs`, `input.rs`, `pointer.rs`, `visual_motion.rs`, `editor_decorations.rs`, `rich_islands/`）
   - **精确 `BufferOffset` 渲染与命中**：`leaf_display` 与 `pointer::resolve` 直接以每个 block 投影后的 `run.range: Range<BufferOffset>` 对齐光标、选区、查找高亮、5 秒 Agent 编辑高亮与诊断波浪线，彻底消除多 run 行内样式、列表/引用容器前缀及行内公式导致的光标偏移；关闭光标跨行/跨节点弹簧动画（`Spring::NONE` + `tx.instant()`），点击即落点。
   - **完整输入与协作体验**：跨块拖选、visual-row 移动、IME preedit/Commit（启用 `segmenter-dictionaries` 消除 CJK 分词警告）、Undo/Redo、诊断波浪线 + QuickFix 浮层、多窗格分屏同步。
   - **Live 富媒体 Islands**：YAML Frontmatter 卡片、Callout 卡片、引用竖线、单事务可点击任务列表复选框、RaTeX 行内/块级数学公式、原生 GPU 矢量 `rune-mermaid` + `ZoomPan`、Tree-sitter 围栏代码高亮、交互式 2D GFM 表格（含 `El::anchored_fit` 上下文菜单）。
   - **完整本地媒体加载管线**（`rich_islands/media.rs` + `pica-workspace::MediaFiles::resolve_local_preview`）：基于 `pica-markdown` CST 提取并加载空 alt `![](...)`、常规与引用图片、Retina/4K 大图（源图尺寸上限对齐 `MAX_RASTER_DIMENSION = 8192`）、本地 SVG（原生光栅化）、工作区根路径 `/assets/...`（严格沙箱在工作区内）、独立与段内 HTML `<img src="...">` 以及图文混排段落中的图片。
   - **大文档与滚动期性能优化**：超过 64 个顶层块自动启用 `El::virtual_rows` 虚拟化；所有异步子渲染（公式/高亮/媒体）在滚动窗口（140ms）内合并提交，消除滚动期间多余的 `poll` 视图重绘与空闲帧自旋；初始文件打开推迟至 `on_app_ready`。

2. **OpenCode 风格三层壳层与人体工程学布局**（`window.rs`, `workbench_chrome.rs`, `document_location.rs`, `status_chrome.rs`, `theme.rs`, `menus.rs`）
   - **三层视觉层级**：OKLCH 令牌区分窗口壳层底面（`canvas`）、圆角浮起文档舞台卡片（`paper` + `1px` 细边框）、控件与沉槽（`raised` / `sunken`），兼顾浅色与深色模式的可读性与层次感。
   - **去重且克制的顶部与底部工具区**：统一标题栏集成 macOS 交通灯避让、图标化侧边栏开关、命令面板入口（`⌘K`/`Ctrl+K`）、新建窗口与右侧大纲开关；标签栏内保留唯一的 `源码 | 实时预览` 分段切换；文档位置栏回归纯净面包屑与保存状态指示，不再堆放格式化与导出按钮；底部状态栏紧凑呈现行列位置、任务中心与通知中心。
   - **独立全高侧边栏与可拖拽右侧大纲**：左侧分组 Activity Bar（导航组与工具组以细线区隔）+ 100% 全高文件树；右侧提供独立可折叠、可拖拽调宽（`176–380px`，双击复位）的大纲面板，在窄屏、分屏或左侧已切至大纲标签时自动让位。
   - **多工作区、持久化与跨平台集成**（`workbench_host.rs`, `window_dock.rs`, `persistence.rs`, `media_import.rs`, `quick_open.rs`, `commands.rs`, `keybindings.rs`, `i18n.rs`）：多工作区 `WorkspacePool`、`SingleInstanceHost`、原生系统文件对话框（`native-file-dialog`）、非阻塞原子保存、自动保存、崩溃恢复、外部变更监听与冲突对比、拖放/剪贴板 PNG 导入、可录制快捷键与完整中英文 i18n（`tests/i18n_keys.rs`）。

3. **文件树、搜索、多模态查看器与扩展面板**（`files_panel.rs`, `workspace_search.rs`, `search_host.rs`, `folder_browser.rs`, `pdf_viewer.rs`, `resource_viewer.rs`, `problems_panel.rs`, `review_panel.rs`, `comparison.rs`, `export_panel.rs`, `site_visibility.rs`, `site_export.rs`, `git_panel.rs`, `github_host.rs`, `publish_panel.rs`, `feishu_panel.rs`, `settings.rs`, `settings_host.rs`）
   - 完整文件树操作、全文搜索、基于 `El::virtual_grid` 的文件夹浏览器、基于 `pica-pdf` + `rune::Latest` 的 PDF 查看器、基于 `rune::Player` / `AudioClipPlayer` / `ZoomPan` 的图片与音视频资源查看器。
   - 全部 17 个官方插件运行时热启停；问题诊断与批量修复、Agent 审阅中心（`rune_kit::diff::DiffView`）、导出与静态站点发布、Git 面板、GitHub 账号绑定与飞书双向同步。

## 自动化验证与真机验收项

- **已接入自动化门禁**（不含外部网络与真实账号）：
  - `./scripts/check.sh`：`cargo fmt --all -- --check`、全 workspace 与 `pica-rune-ui --no-default-features` 严格 Clippy `-D warnings`、全 workspace 与 `pica-rune-ui --no-default-features` 单元测试/headless `rune::Runtime` 端到端测试（含指针命中、多 run 光标定位、本地图片/SVG/HTML `<img>` 加载、`i18n_keys`）与 `scripts/check-boundaries.sh`。
  - `python3 scripts/rune-visual-check.py --build`：headless 快照回归，自动校验深浅双主题、中英文界面、命令面板、设置插件页与分屏场景下的非空 PNG、macOS 交通灯 `0 overlapping elements`、空闲帧 `the window draws none` 及零 `unkeyed sibling shift` 警告。
- **仍需人工真机验收**（不可由 headless 替代）：
  - macOS / Windows / Linux 真实图形窗口下的视觉质感、滚动惯性与系统 IME（中文/日文/死键）组合输入体验。
  - 真实随包 Pandoc / Typst 导出、真实系统 Git 远端推送、GitHub OAuth/Pages 与真实飞书账号读写流程。
  - 超大文档（100k 行 / 10 MiB）实机帧率、内存占用与三平台打包分发（DMG / tar.gz / zip）验收。
