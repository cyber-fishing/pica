# Pica 架构治理记录

> 基线：2026-12-11（`main` 的 `a2e5b4e`，20 个 Workspace Crate，纯 Rune 桌面宿主）。

本文记录 **Pica 代码库的模块所有权、改动入口速查表与编译期/自动化治理机制**，确保团队与 AI 协作时「每份状态只有一个主人、每类改动只落在一个正确的位置」。

---

## 1. 核心状态所有权

| 状态域 | 唯一所有者 | 关键约束 |
| --- | --- | --- |
| 文本内容、坐标、事务、Undo/Redo、脏态 | `pica-buffer`（`Rope`、`Transaction`、`UndoHistory`） | 不可变 CoW 文本真相；`dirty` 仅由 `saved_revision` 推导 |
| Markdown 语法树、引用、词条、诊断、QuickFix | `pica-markdown`（`SyntaxTree`、`ReferenceIndex`、`GlossaryIndex`） | 纯内存无 IO；全产品唯一 Markdown 解析器 |
| 文档会话、多窗格状态、投影、编辑命令、格式化 | `pica-editor`（`DocumentSession`、`PaneState`、`ViewportProjection`） | 事务提交向所有 `PaneState` 广播 `Vec<TextEdit>` |
| 工作区会话、单实例注册表、文件树、搜索、`.pica-assets` 媒体库、空目录清理 | `pica-workspace`（`WorkspaceSession`、`DocumentRegistry`） | 强制规范路径沙箱；统一维护媒体去重与孤立清理 |
| 本地 / S3 / WebDAV 备份与同步 | `pica-sync` | 内容寻址去重快照；取代旧面向用户 Git 面板 |
| 持久化设置、自定义语法样式 `[styles.*]` | `pica-settings`（`Settings` v15、`SettingsStore`） | 原子写盘；`SettingsSession` 维护单调 `revision` 供 UI O(1) 缓存 |
| 无 UI 应用状态、16 官方插件门控、动作元数据、任务与 `TaskActor`、双语词表 | `pica-workbench`（`TabStrip`、`Registry`、`ActionRegistry`、`locales/ui.yml`） | 零 UI 框架依赖；UI 宿主消费而非复制其规则 |
| 语义读写引擎与审阅提案队列 | `pica-mcp`（`McpServer`、`ReviewQueue`） | 乐观锁 `expected_revision`、四级写权限（默认 `inline-review`） |
| 命令行入口与本机 IPC 协议 | `pica-cli` + `pica-ipc` | Live-first Unix Socket 直连桌面，离线自动回退无头 CST |
| Rune 桌面宿主、启动器、壳层、样式工坊、异步 Islands、通知 | `pica-ui` + `apps/pica-desktop` | 唯一链接 Rune；严禁 `rune::TextEdit` 正文镜像与 `poll()` 同步自唤醒 |

---

## 2. 改动入口速查表（Where to Change What）

| 要改什么 | 正确入口 | 禁止误改位置 |
| --- | --- | --- |
| Markdown 语法规则、方言开关、诊断码 | `crates/pica-markdown/src/` | 严禁在 `pica-ui` 或 `pica-export` 写正则预处理 |
| 编辑命令、自动配对、2D 表格结构编辑、无损格式化 | `crates/pica-editor/src/{commands,format,table}.rs` | 不在 UI 事件处理器里直接拼字符串修改文本 |
| 媒体收纳、孤立清理、空目录清理、工作区搜索/重命名 | `crates/pica-workspace/src/` | 不在 UI 线程直接做大目录同步遍历 IO |
| 本地/S3/WebDAV 备份逻辑 | `crates/pica-sync/src/` + `crates/pica-ui/src/sync_panel.rs` | 不再恢复面向用户的 Git 侧边栏 |
| 新增界面文案或诊断提示 | `crates/pica-workbench/locales/ui.yml`（中英同步） | 禁止在核心 crate 硬编码中文，须过 `i18n_keys` 测试 |
| 新增官方插件开关或菜单/快捷键动作 | `crates/pica-workbench/src/{plugins,actions}.rs` | 不绕过 `ActionRegistry` 零散写死菜单与热键 |
| 任务执行方来源、三层通知分流 | `crates/pica-workbench/src/tasks.rs` + `crates/pica-ui/src/status_chrome.rs` | 瞬时完成提示不得堆入右下角 |
| 排版防重叠、字号间距、样式工坊 | `crates/pica-ui/src/{layout_engine,style_customizer}.rs` | 不在单个组件里硬编码与 `DocumentStyleSheet` 脱节的尺寸 |
| 启动器、窗口尺寸策略、收件箱列表、单文件/随手记切换与移入 | `crates/pica-ui/src/{window.rs,persistence.rs,inbox_panel.rs,view/launcher.rs,workbench_host/mode_dock.rs}` + `crates/pica-workspace/src/inbox/` | 启动器紧凑尺寸与随手记/单文件独立笔记窗口尺寸均不得覆盖持久化的完整工作台 `AppState.window` 几何；不得在 UI 线程同步扫描大收件箱目录 |
| CLI 子命令与 Agent Skill 同步 | `crates/pica-cli/src/` + `skills/pica/SKILL.md` | 改完 CLI 必须同步更新 `skills/pica/SKILL.md` |

---

## 3. 自动化治理防线

1. **依赖图红线**：`scripts/check-boundaries.sh`（调用 `scripts/check-workspace-dependencies.py`）对 20 个 Crate 的完整 Cargo 解析图做检查——零 GPUI、零外部 Markdown 解析器、零 MPL-2.0 传递依赖、仅 `{pica-desktop, pica-ui}` 链接 Rune、新增 Crate 必须在白名单显式登记。
2. **语言安全与静态检查**：除单一隔离的零依赖叶子 Crate `pica-input-source`（`unsafe_code = "deny"`）外，其余 19 个 Crate 保持 `unsafe_code = "forbid"`；全仓启用 `missing_docs`、`clippy -D warnings`（生产代码禁止 `unwrap` / `expect` / `panic` / `todo` / `dbg!`），并强制通过 `pica-ui --no-default-features`。
3. **代码预算与卫生机械守卫（`scripts/check-file-budget.py` + `scripts/file-budget-ratchet.json`，已接入 `scripts/check.sh`）**：
   - **禁止模块级 `allow(dead_code)`**：扫描 `crates/*/src/**/*.rs` 与 `apps/*/src/**/*.rs`（不含独立测试文件），严禁 `#![allow(dead_code)]` 或挂在 `mod` 声明上的 `#[allow(dead_code)]` / `#[cfg_attr(..., allow(dead_code))]`；对零星局部项级 `allow(dead_code)` 通过 `max_item_allow_dead_code` 实行单调下降棘轮。
   - **生产文件行数棘轮（700 行预算）**：新建生产 `.rs` 文件不得超过 **700 行**（排除 `*_tests.rs` / `tests.rs` / `tests/**` / `layout_audit/**` / `test_support.rs` 等测试文件及 `plugin_contract_gen.rs`、`entities_table.rs` 自动生成表）；存量超标文件在 `scripts/file-budget-ratchet.json` 登记精确上限，只允许下降收敛，禁止膨胀（`--update-ratchet` 默认仅收紧与清理，不放宽）。
   - **内联 `#[cfg(test)]` 体积红线（≤ 200 行）**：任意生产 `.rs` 文件中的内联 `#[cfg(test)] mod ... { ... }` 总行数不得超过 **200 行**，超出必须外置为同级 `#[cfg(test)] #[path = "..._tests.rs"] mod tests;` 或目录内 `tests.rs`。
   - **脚本 Cargo target 有效性校验**：自动解析 `scripts/` 下 `.sh` / `.py` / `.ps1` 中的 `cargo (test|run|build|bench)` 调用，对照 `cargo metadata --locked --no-deps --format-version 1` 核验所有 `-p/--package` 与 `--test` / `--example` / `--bin` / `--bench` 均真实存在，杜绝失效僵尸脚本。
4. **插件契约漂移守卫**：`python3 -I scripts/check-plugin-contract.py --check`（已接入 `scripts/check.sh`）校验 `plugin-contract.json` 与生成产物（`pica.d.ts`、`plugin_contract_gen.rs`）零漂移及高风险权限约束。
5. **布局零重叠与性能守卫**：`crates/pica-ui/src/layout_audit/`（几何零重叠/零越界/对比度）+ `crates/pica-ui/src/perf_tests.rs`（大文档虚拟化节点上限与 `live_only` 零重建）+ `scripts/pica-visual-check.py`（12 场景桌面截图、像素极性、交通灯零重叠与零空闲重绘）。
6. **规范与双向多语言棘轮**：CommonMark 652/652 规范测试（`crates/pica-markdown/tests/spec_html.rs`）与双向 i18n 守卫（`crates/pica-ui/tests/i18n_keys.rs`，同时校验生产代码引用的所有键在 `en` / `zh-CN` 中完整存在，且反向禁止 `crates/pica-workbench/locales/ui.yml` 中残留未被生产代码引用的孤儿键）。
7. **强连通状态节点图与零漂移守卫**（[#563](https://github.com/isitlive/pica/issues/563)）：`crates/pica-workbench/src/state_graph/` 对 `G1`–`G6` 与第三方插件 `[state_graph]` 强制执行 Tarjan 强连通分量（`scc_count == 1`）与 `S1`–`S8` 数据权限校验，并在单测中逐字守护 `docs/state-graph-design.zh-CN.md` 的自动生成 Mermaid 图零漂移。

---

## 4. 当前治理议题池

开放中的结构性治理工作与 GitHub Issue 一一对应：
- **缓存与内存总预算治理**（[#419](https://github.com/isitlive/pica/issues/419)）：移除新 UI 未使用的 `HeightSumTree`、共享公式系统字体、建立全进程缓存上限、将 Mermaid 移出主线程。
- **跨平台常驻服务与 IPC 治理**（[#420](https://github.com/isitlive/pica/issues/420)）：拆分独立 `pica daemon`、补齐 Windows IPC。
- **Rune 局部刷新与原生能力治理**（[#421](https://github.com/isitlive/pica/issues/421)）：用 `Tracked`/`region` 消除整窗重建、用 `rune-highlights` 替代少量 C 版 tree-sitter 绑定。
- **插件接缝解耦**（[#422](https://github.com/isitlive/pica/issues/422)）：把 `pica-ui` 中散落的官方插件条件分支收口到统一注册插槽，并让 CLI 感知 `[plugins]`。
