# Rune 原生能力接入矩阵（Pin `21b8b99`）

本文档记录 Pica 桌面工作台对锁定版本 Rune 框架（`rev = 21b8b993dd96148fcda3d74081eb30c9cf01a5e6`）原生能力的逐项调研、接入位置、架构边界与验证结果（对应 Issue #421 / #501）。

> [!IMPORTANT]
> **架构红线不变**：所有接入严格遵守 `scripts/check-boundaries.sh`（仅 `pica-desktop` 与 `pica-ui` 链接 Rune；`rune` 启用 `default-features = false` 且零 MPL-2.0 传递依赖；`rune-kit` 直接指向 `rune-kit-core` 并保持 `default-features = false`；`[patch.crates-io]` 精简为 4 项 `wgpu-hal`/`naga`/`winit`/`parley_engine`；文档真相唯一保存在 `pica-buffer::Rope` + `pica-markdown` 无损 CST + `pica-editor::DocumentSession`，绝不引入第二套 Markdown 解析器或 `rune::TextEdit` 正文镜像）。

## 接入总览

| 批次 | Rune `21b8b99` 能力 / API | 状态 | 接入位置 | 说明与边界 |
| :--- | :--- | :--- | :--- | :--- |
| Batch 1 | `rune::set_gpu_memory_policy(GpuMemoryPolicy::MemoryUsage)` + `rune::prewarm_gpu()` | **已接入** | `apps/pica-desktop/src/main.rs`, `crates/pica-ui/src/lib.rs` | `main()` 启动即配置 `4–16 MiB` 子分配策略并在 AppKit / 工作区扫描前并发预热 Metal / 渲染管线 |
| Batch 1 | `App::on_ready` | **已接入** | `crates/pica-ui/src/window.rs` | 首帧提交后记录 `first_frame_ready` 与启动就绪耗时（`rune::process_age()`），与现有 `on_app_ready` 延迟恢复流程协同 |
| Batch 1 | `rune::register_thread_rest_hook` | **已接入** | `crates/pica-ui/src/rich_islands/mod.rs`（及 `math.rs`, `mermaid.rs`, `highlight.rs`） | 窗口空闲休眠时自动收缩富媒体 Island 队列与缓存表的冗余堆容量，不驱逐当前可见内容 |
| Batch 1 | `rune::region_with` 局部刷新隔离 | **已接入** | `crates/pica-ui/src/view/mod.rs`, `view/chrome_tabs.rs`, `workbench_chrome/mod.rs` | 独立隔离顶部标签栏（`workbench-tabs-region`）、活动栏导航组（`activity-bar-top`）、右侧大纲（`outline-section-memo`）与底部状态栏（`workbench-status-bar-region`），并在 Debug 下通过 `rune::memo::region_warnings()` 校验零脏区域告警 |
| Batch 1 | `rune::FrameGate` + `App::on_frame_observation_when` 性能监视器 | **已接入** | `crates/pica-ui/src/perf_monitor.rs`, `window.rs`, `commands.rs` | 默认零开销（单次 relaxed atomic 检查）；支持 `PICA_PERF_MONITOR=1|log` 环境变量及命令面板「切换性能监视器」实时显示更新/编码耗时与 `memo` / `paint_keep` 命中率 HUD |
| Batch 2 | `rune::positioned_text` + `PositionedText::view_box` + `El::selection_group` | **已接入** | `crates/pica-ui/src/pdf_viewer.rs` | 直接将 `pica-pdf` 提取的每页字符几何封装为不可变 `PositionedText`（按 PDF 点坐标挂载 `view_box`），缩放零重建，原生支持单页/跨页拖选、`Cmd/Ctrl+C` 复制及 AccessKit `Role::TextRun` 无障碍朗读 |
| Batch 2 | `rune-highlights` 纯 Rust 语法高亮（80+ 语言 / 211+ 别名） | **已接入** | `Cargo.toml`, `crates/pica-ui/Cargo.toml`, `crates/pica-ui/src/rich_islands/highlight.rs` | 以 Rune 内置纯 Rust（`#![forbid(unsafe_code)]`）的 `rune-highlights` 彻底替代 5 个 C 版 `tree-sitter-*` 依赖与 2,508 行手写 `lex_highlight.rs`，映射标准 Zed capture 名称并补齐 SQL/Shell/XML/Lisp/ASM/WASM/Starlark/INI 别名；仅通过 `pica-ui` 可选特性 `syntax-highlighting = ["dep:rune-highlights"]` 链接，保持 `--no-default-features` 零开销编译与全测通过 |
| Batch 2 | `El::sticky_top` + `El::stuck_shadow` | **已接入** | `crates/pica-ui/src/view/leaves.rs`, `crates/pica-ui/src/rich_islands/table.rs` | 对长代码块（≥10 行）的语言/复制顶栏与长 GFM 表格（≥6 行数据）的表头行启用粘性吸顶与滚动阴影，自动跳过横向 `scroll_x()` 并附着到文档纵向视口 |
| Batch 2 | `Tx::capture_subtree` 导出 PNG | **已接入** | `crates/pica-ui/src/native_export.rs`, `view/blocks.rs`, `rich_islands/mermaid.rs` | 块级 LaTeX 公式卡片与 Mermaid 图表卡片均提供独立子树 `PNG` 导出按钮，按物理 DPI 捕获透明背景光栅并通过原生保存对话框输出 PNG |
| Batch 2 | `rune::print`（`PrintJob::pdf` / `PrintJob::html`） | **已接入** | `crates/pica-ui/src/native_export.rs`, `commands.rs`, `menus.rs`, `workbench_host/commands_nav.rs` | 在 File 菜单与命令面板提供「打印…」，PDF 标签直传原始 PDF 字节，Markdown/文本标签基于 CST 投影生成自包含 HTML 调用系统打印对话框，headless 环境优雅降级为 `PrintOutcome::Unsupported` |
| Batch 3 | `El::system_material(SystemMaterial::Popover)` | **已接入** | `crates/pica-ui/src/theme.rs`（`frosted_surface`） | 命令面板、Quick Open 与浮动弹层在 `backdrop_blur` 基础上启用原生系统半透明材质，无支持平台或减弱透明度模式自动回退到半透明填充 |
| Batch 3 | `El::spellcheck` | **按边界接入** | `crates/pica-ui/src/find.rs`（替换栏，非正则模式开启） | 正文编辑器基于 `pica-buffer::Rope`（非 `rune::TextEdit`），不能直接挂 `El::spellcheck`；仅对自然语言文本输入控件开启，正文拼写检查后续可接入 `rune::spell` 作为 CST 诊断提供者 |
| Batch 3 | `App::overlay`（独立快速笔记浮层） | **评估延后** | — | Pica 已通过 `App::global_shortcut_named("alt+shift+n", "pica.quick_note", ...)` + 主窗口单实例 Quick Note 模式与系统托盘提供全局快速记笔记；`App::overlay` 的跨空间/非抢焦浮层需要独立于 `WorkbenchState` 多窗口路由的精简状态与独立保存管线，留待后续专项 PR 实现 |
| Batch 4 (#501) | `rune` `default-features = false` + `rune-kit-core` + 精简 4 项 Patch | **已接入** | `Cargo.toml`, `crates/pica-ui/Cargo.toml`, `scripts/check-workspace-dependencies.py` | 显式启用 `accessibility`/`dbus`/`embedded-fonts`/`macos-media`/`media`/`metal-backend`/`native-file-dialog`/`segmenter-dictionaries`/`svg`/`x11`，彻底剥离 MPL-2.0（`hunspell`/`spellbook`、`ogg-audio`/`audio-decode`/`symphonia`/`opuscule`）与未用 `studio`/`wayland-csd-frame`；上游已内化 4 个 `accesskit_*` 路径 crate，`[patch.crates-io]` 精简为 4 项（零 unused-patch 告警），并由 `check-workspace-dependencies.py` 强制守卫零 MPL-2.0 依赖 |
| Batch 4 (#501) | Metal `WideColorDepth::Compact` + `[profile.dev]` 分层优化 | **已接入** | `crates/pica-ui/src/window.rs`, `Cargo.toml` | 主窗口与共享多窗口均启用 `WideColorDepth::Compact`（不透明 Metal 窗口 4 Bpp `BGR10_XR`）；`[profile.dev]` 开启 `debug = "line-tables-only"`、依赖 `-O2`（禁用触发 rustc aarch64 `PartialEq` bug 的 `-O1`）以及 `rune`/`rune-paint`/`rune-text`/`rune-image`/`parley_engine` 的 `-O3` |
| Batch 4 (#501) | macOS `MallocLargeCache=0` 堆页回收 | **已接入** | `apps/pica-desktop/macos/Info.plist`, `apps/pica-desktop/src/main.rs`, `scripts/check_macos_info_plist.py` | `.app` 通过 `Info.plist` `LSEnvironment.MallocLargeCache = "0"` 注入；裸二进制启动在 macOS 缺失该变量时通过安全零 `unsafe` 的 `CommandExt::exec` 单次自重入（带 `PICA_MALLOC_REEXEC=1` 防循环哨兵与 `--help` 跳过） |

## 验证方式

- `cargo fmt --all -- --check`
- `cargo clippy --locked -p pica-ui -p pica-desktop --all-targets -- -D warnings`
- `cargo clippy --locked -p pica-ui --no-default-features --all-targets -- -D warnings`
- `cargo test --locked -p pica-ui --lib -- pdf_viewer rich_islands::highlight rich_islands::math rich_islands::mermaid layout_audit perf_tests perf_monitor native_export --test-threads=1`
- `scripts/check-boundaries.sh`
