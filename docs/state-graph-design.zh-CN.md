# Pica 强连通状态节点图设计规范（G1–G6 与插件图契约）

> 关联议题：[#563](https://github.com/cyber-fishing/pica/issues/563)、[#565](https://github.com/cyber-fishing/pica/issues/565)  
> 权威实现：`crates/pica-workbench/src/state_graph/`（零 UI 依赖，Tarjan SCC 验证器 + `G1`–`G6` 运行时引擎 + Mermaid 自动导出 + `TransitionTrace` 轨迹环）

本文定义 Pica 桌面工作台与插件生态的**状态节点图架构契约**：把用户可见界面、允许操作、跳转路径与数据真源读写（`S1`–`S8`）收敛为**可编译校验、可自动出图、可在运行时强制放行并留痕**的单一真相，消除历史高频的组合态串扰、异步竞态死锁与插件旁路写风险。

---

## 1. 核心契约：节点四要素与强连通红线

### 1.1 每个节点（Node）必须声明四要素

1. **呈现状态（User-Visible State）**：当前展示给用户的精确界面与模式（如 `WorkspaceDocReadOnly`、`ExportDrawer`、`Saving`、`AwaitingApproval`）。
2. **白名单操作（Allowed Actions）**：默认全拒；只允许执行节点显式列出的操作，杜绝“漏写 `if !readonly` 或 `if !has_modal`”导致的越权输入（根治 `#548`、`#443`、`#438`、`#442`）。
3. **有向跳转与退出清理（Edges & On-Exit）**：每条边标注触发动作与守卫；离开节点时必须执行 `on_exit` 清理不变量（如清 `marked_range`、释指针捕获、恢复焦点栈，根治 `#550`、`#552`、`#553`）。
4. **数据真源操作（Store Effects）**：每条边必须显式声明对 `S1`–`S8` 的操作集合（`read` / `write` / `async` / `timer` / `delete`），与节点 `allowed_stores` / `forbidden_stores` 在测试期静态对齐。

### 1.2 强连通子图红线（Tarjan `SCC == 1`）

**所有活跃运行子图（`G1`–`G6` 及所有第三方插件声明的 `[state_graph]`）必须构成单一强连通分量（`compute_sccs(spec).len() == 1`）**：

- 任意状态节点 $u$ 必须存在合法操作路径到达任意其他节点 $v$（特别是回到静止态/主界面）；
- **数学上消灭以下四类历史高痛点缺陷**：
  1. 无出边死锁态（如 `#551` 副窗关闭锁死 `Saving`、`#479` Mermaid 永久卡 `Pending`）；
  2. 孤儿永驻态（如 `#556` 搜索任务永驻、飞书弹窗冻结、`#550` `dragging_tab` 残留）；
  3. 缺少超时退路的提醒态（如 `#535` 多 Agent 碰撞提醒 5 分钟不消失）；
  4. 不可达僵尸节点或悬空边。

### 1.3 8 个数据真源（`S1`–`S8`）权限矩阵

| 代号 | 数据真源 | 宿主所有者 | 第三方插件权限约束 |
| --- | --- | --- | --- |
| `S1` | 内存不可变 CoW `Rope` 与撤销栈 | `pica-buffer` / `pica-editor` | `read:S1` 需 `doc.read`/`workspace.read`；`write:S1` 需 `doc.write_tx`/`doc.propose_edit` 且**严禁绕过宿主 `G1`/`G2` 写门控** |
| `S2` | 磁盘文件（原子写盘） | `pica-workspace` / `SaveFlow` | `read:S2` 需 `workspace.read`/`fs.read_dir`；写操作需 `fs.write_dir`（高危哈希审批） |
| `S3` | 崩溃恢复草稿 | `RecoveryController` | **宿主独占，插件严禁读写** |
| `S4` | 本地历史快照与 `pica-sync` 备份 | `LocalHistoryStore` / `pica-sync` | **宿主独占，插件严禁写入** |
| `S5` | `.pica-assets` 媒体库、Sidecar 批注/折叠、词条 | `pica-workspace` / `SidecarHost` | 仅允许只读（`doc.read`/`workspace.read`） |
| `S6` | `Settings` v15、`SessionState`、窗口几何 | `pica-settings` / `SessionPersistence` | **宿主独占，插件严禁写入** |
| `S7` | 插件私有键值存储 | `TransactionBridge` / `kv` | 需声明 `storage.kv` 权限 |
| `S8` | 高危外部边界（代理 HTTPS、外部命令、密钥注入） | `PluginHttpTransport` / `SecretVault` | 需 `net.http`/`process.exec`/`secrets.proxy` 且**边或图拓扑必须经由 `DecisionCard` 高危审批门控** |

---

## 2. 六张正交强连通子图（自动生成，零漂移校验）

> 下方 `G1`–`G6` 的 Mermaid 图均由 `crates/pica-workbench/src/state_graph/catalog/` 直接渲染并受 `state_graph::tests::design_doc_mermaid_diagrams_have_zero_drift` 逐字门禁保护。改动图谱后执行 `PICA_UPDATE_STATE_GRAPH_DOC=1 cargo test --locked -p pica-workbench design_doc_mermaid_diagrams_have_zero_drift` 同步。

### 2.1 G1：窗口会话模式与主视图状态图（已落地运行时闭环）

负责顶层数据域边界（`Workspace` vs `SingleFile` vs `QuickNote`）与视图写能力边界（`Live`/`Raw` vs `ReadOnly`/非文档面）；运行时引擎位于 `g1_runtime.rs`，接入 `state/graph_bridge.rs` 与 `state/selection_ime.rs`。

<!-- BEGIN GENERATED: G1 -->
```mermaid
flowchart TD
    Launcher["Launcher (启动器)\n状态: 紧凑启动器 (560x500): 最近工作区/随手记/单文件\n数据: read:S6"]
    WorkspaceDocLive["WorkspaceDocLive (工作区-实时预览)\n状态: Markdown 实时预览编辑舞台\n数据: read:S1, write:S1, timer:S2, timer:S3, read:S5, write:S5, write:S6"]
    WorkspaceDocRaw["WorkspaceDocRaw (工作区-源码模式)\n状态: Markdown 纯源码编辑舞台\n数据: read:S1, write:S1, timer:S2, timer:S3, write:S6"]
    WorkspaceDocReadOnly["WorkspaceDocReadOnly (工作区-只读模式)\n状态: Markdown 只读阅读舞台 (禁止任何正文修改)\n数据: read:S1, read:S5"]
    WorkspaceFolderBrowser["WorkspaceFolderBrowser (文件夹画廊/列表)\n状态: 工作区目录画廊与卡片导航\n数据: read:S2, read:S5"]
    WorkspacePdf["WorkspacePdf (PDF 只读阅读器)\n状态: 按 (pane,path) 隔离的只读 PDF 视口\n数据: read:S2"]
    WorkspaceResource["WorkspaceResource (独立媒体查看器)\n状态: 图片/音视频/二进制只读查看器\n数据: read:S2, read:S5"]
    WorkspaceUtility["WorkspaceUtility (工作台工具页)\n状态: 问题/审阅中心/任务中心/Artifact 历史\n数据: read:S1, read:S4, read:S5"]
    WorkspaceSettings["WorkspaceSettings (设置页)\n状态: 单一分类设置视图 (草稿预览与保存)\n数据: read:S6, write:S6"]
    WorkspaceSyntaxStudio["WorkspaceSyntaxStudio (语法工坊)\n状态: 独立样式与自定义语法工坊\n数据: read:S5, write:S5, write:S6"]
    SingleFileDoc["SingleFileDoc (单文件独立窗)\n状态: 不扫描/不污染父目录的单文件编辑窗\n数据: read:S1, write:S1, timer:S2, timer:S3"]
    QuickNoteInbox["QuickNoteInbox (随手记收件箱)\n状态: 独立轻量记事本窗口 (Inbox)\n数据: read:S1, write:S1, timer:S2, timer:S3"]
    Launcher -->|"open_workspace / read:S6"| WorkspaceDocLive
    Launcher -->|"open_single_file"| SingleFileDoc
    Launcher -->|"open_quick_note"| QuickNoteInbox
    WorkspaceDocLive -->|"edit_doc [G2非阻塞] / write:S1, timer:S3, timer:S2"| WorkspaceDocLive
    WorkspaceDocLive -->|"to_raw"| WorkspaceDocRaw
    WorkspaceDocLive -->|"to_readonly"| WorkspaceDocReadOnly
    WorkspaceDocLive -->|"open_folder_browser"| WorkspaceFolderBrowser
    WorkspaceDocLive -->|"open_pdf"| WorkspacePdf
    WorkspaceDocLive -->|"open_resource"| WorkspaceResource
    WorkspaceDocLive -->|"open_utility"| WorkspaceUtility
    WorkspaceDocLive -->|"open_settings"| WorkspaceSettings
    WorkspaceDocLive -->|"open_syntax_studio"| WorkspaceSyntaxStudio
    WorkspaceDocLive -->|"return_launcher [已保存或放弃] / write:S6"| Launcher
    WorkspaceDocRaw -->|"edit_doc [G2非阻塞] / write:S1, timer:S3, timer:S2"| WorkspaceDocRaw
    WorkspaceDocRaw -->|"to_live"| WorkspaceDocLive
    WorkspaceDocRaw -->|"to_readonly"| WorkspaceDocReadOnly
    WorkspaceDocReadOnly -->|"to_live"| WorkspaceDocLive
    WorkspaceDocReadOnly -->|"to_raw"| WorkspaceDocRaw
    WorkspaceFolderBrowser -->|"open_doc / read:S2"| WorkspaceDocLive
    WorkspacePdf -->|"return_doc"| WorkspaceDocLive
    WorkspaceResource -->|"return_doc"| WorkspaceDocLive
    WorkspaceUtility -->|"return_doc"| WorkspaceDocLive
    WorkspaceSettings -->|"save_settings / write:S6"| WorkspaceDocLive
    WorkspaceSettings -->|"close_settings"| WorkspaceDocLive
    WorkspaceSyntaxStudio -->|"apply_syntax / write:S5, write:S6"| WorkspaceDocLive
    WorkspaceSyntaxStudio -->|"close_studio"| WorkspaceDocLive
    SingleFileDoc -->|"edit_single [G2非阻塞] / write:S1, timer:S3, timer:S2"| SingleFileDoc
    SingleFileDoc -->|"promote_workspace"| WorkspaceDocLive
    SingleFileDoc -->|"return_launcher"| Launcher
    QuickNoteInbox -->|"edit_inbox [G2非阻塞] / write:S1, timer:S3, timer:S2"| QuickNoteInbox
    QuickNoteInbox -->|"move_to_workspace"| WorkspaceDocLive
    QuickNoteInbox -->|"return_launcher"| Launcher
```
<!-- END GENERATED: G1 -->

### 2.2 G2：浮层栈与焦点路由仲裁图（已落地运行时闭环）

`G2` 是唯一权威的浮层 z-order 与输入屏蔽真相（实现位于 `crates/pica-workbench/src/state_graph/g2_runtime.rs`，生产接入 `crates/pica-ui/src/state/overlay_graph.rs` 与 `crates/pica-ui/src/window/shortcuts.rs`）：

- `OverlayKind::ALL_BY_Z_DESC` 统一定义全量 30 类浮层/弹窗/抽屉/菜单的逆向渲染优先级；
- `WindowState::has_blocking_overlay()` 与 `window::shortcuts::overlay_key()` 共用同一份 `ActiveOverlaySet`，彻底消除“渲染序、Esc 路由序、写拦截清单”三处手工维护的漂移（`#548`、`#553`）；
- 每次按键拦截或浮层切换均写入 `WindowState::graph_trace`。

<!-- BEGIN GENERATED: G2 -->
```mermaid
flowchart TD
    BaseSurface["BaseSurface (基础主界面)\n状态: 无激活浮层, 输入按 G1/G3 正常路由\n数据: read:S1, write:S1"]
    FindBar["FindBar (页内查找替换 (Rank 11))\n状态: 非阻塞页内查找栏 (不屏蔽正文热键)\n数据: read:S1, write:S1"]
    FileMenu["FileMenu (单文件菜单 (Rank 10))\n状态: 标题栏单文件定位下拉菜单\n数据: read:S6"]
    CommandPalette["CommandPalette (命令面板 (Rank 9))\n状态: Mod+K / Mod+Shift+P 模态命令面板\n数据: read:S1, read:S6"]
    QuickOpen["QuickOpen (快速打开 (Rank 9))\n状态: Mod+P 模糊文件切换面板\n数据: read:S2"]
    ExportDrawer["ExportDrawer (导出抽屉 (Rank 8))\n状态: 单文档导出抽屉 (内含格式下拉与覆盖确认)\n数据: read:S1, async:S2"]
    WorkspaceModal["WorkspaceModal (工作区业务弹窗 (Rank 7))\n状态: 发布向导/GitHub/飞书/冲突对比/站点导出/文件弹窗\n数据: read:S1, async:S2, read:S4"]
    NotificationCenter["NotificationCenter (通知中心浮层 (Rank 6))\n状态: 持久通知中心浮层\n数据: none"]
    EditorPopover["EditorPopover (正文锚定浮窗 (Rank 5))\n状态: 定义预览 / 拼写建议 / 诊断 QuickFix\n数据: read:S1"]
    SecondaryModal["SecondaryModal (全窗二级弹窗 (Rank 4))\n状态: 移入工作区 / 本地历史时间轴 / 词库浏览器\n数据: read:S4, read:S6"]
    UtilityPopover["UtilityPopover (工具锚定浮窗 (Rank 3))\n状态: 代码块语言选择 / 同级文档切换\n数据: read:S2"]
    ConfirmModal["ConfirmModal (最高优先级确认框 (Rank 2))\n状态: 插件审批 DecisionCard / 未保存提示 / 放弃恢复确认\n数据: async:S2, delete:S3, write:S6"]
    TabMenu["TabMenu (标签溢出/右键菜单 (Rank 1))\n状态: 最顶层标签菜单\n数据: none"]
    BaseSurface -->|"open_find"| FindBar
    FindBar -->|"esc_close [!text_focused]"| BaseSurface
    FindBar -->|"commit_replace [!read_only] / write:S1"| FindBar
    BaseSurface -->|"open_file_menu"| FileMenu
    FileMenu -->|"esc_close"| BaseSurface
    FileMenu -->|"select_item"| BaseSurface
    BaseSurface -->|"open_palette"| CommandPalette
    CommandPalette -->|"esc_or_toggle_close"| BaseSurface
    CommandPalette -->|"execute"| BaseSurface
    CommandPalette -->|"switch_quick_open"| QuickOpen
    BaseSurface -->|"open_quick_open"| QuickOpen
    QuickOpen -->|"esc_or_toggle_close"| BaseSurface
    QuickOpen -->|"open_target"| BaseSurface
    QuickOpen -->|"switch_palette"| CommandPalette
    BaseSurface -->|"open_export_drawer"| ExportDrawer
    ExportDrawer -->|"esc_close_nested_or_drawer"| BaseSurface
    ExportDrawer -->|"start_export / async:S2"| BaseSurface
    BaseSurface -->|"open_workspace_modal"| WorkspaceModal
    WorkspaceModal -->|"modal_resolve_or_cancel"| BaseSurface
    BaseSurface -->|"open_notification_center"| NotificationCenter
    NotificationCenter -->|"esc_close"| BaseSurface
    BaseSurface -->|"open_editor_popover"| EditorPopover
    EditorPopover -->|"esc_close"| BaseSurface
    EditorPopover -->|"apply_quickfix [返回Base后再由G1执行写门控]"| BaseSurface
    BaseSurface -->|"open_secondary_modal"| SecondaryModal
    SecondaryModal -->|"esc_close_or_subpicker"| BaseSurface
    BaseSurface -->|"open_utility_popover"| UtilityPopover
    UtilityPopover -->|"esc_close"| BaseSurface
    BaseSurface -->|"open_confirm_modal"| ConfirmModal
    ConfirmModal -->|"confirm_or_cancel [SettleGuard>=450ms] / write:S6"| BaseSurface
    BaseSurface -->|"open_tab_menu"| TabMenu
    TabMenu -->|"esc_close"| BaseSurface
```
<!-- END GENERATED: G2 -->

### 2.3 G3：编辑器微观交互生命周期图（已落地运行时闭环）

覆盖 IME 组合输入（含防僵尸提交的 `ImeCancelledDrain`）、指针拖选、越界自动滚动、标签拖拽与 Live 2D 表格编辑；任何跨界面切换或失焦都必须触发 `on_exit` 归回 `Idle`（对应 `#550`、`#552`、`#455`），运行时引擎位于 `g3_runtime.rs`，接入 `state/selection_ime.rs` 与 `state/types.rs`。

<!-- BEGIN GENERATED: G3 -->
```mermaid
flowchart TD
    Idle["Idle (静止编辑态)\n状态: 光标正常闪烁, 无进行中手势或 IME 组合\n数据: read:S1, write:S1"]
    ImeComposing["ImeComposing (IME 组合输入态)\n状态: 行内预编辑下划线, 冻结自动配对与自动保存\n数据: read:S1, write:S1, timer:S2, timer:S3"]
    ImeCancelledDrain["ImeCancelledDrain (IME 僵尸提交吞噬态)\n状态: 已内部取消组合, 等待吞噬平台滞后的 Ime::Commit\n数据: none"]
    PointerSelecting["PointerSelecting (指针拖选态)\n状态: 按住拖选正文, 冻结 Markdown 源码展开防抖动\n数据: read:S1"]
    DragAutoscrolling["DragAutoscrolling (拖选越界自动滚动)\n状态: 指针移出视口外, 定时驱动滚动并延续选区\n数据: read:S1"]
    TabDragging["TabDragging (标签拖拽态)\n状态: 拖拽标签跨窗格重排或分屏\n数据: none"]
    TableCellEditing["TableCellEditing (Live 2D 表格编辑态)\n状态: 仅 Live 模式生效的表格行列导航与结构编辑\n数据: read:S1, write:S1, timer:S2, timer:S3"]
    Idle -->|"ime_preedit [Live/Raw且非只读]"| ImeComposing
    ImeComposing -->|"ime_commit / write:S1, timer:S3, timer:S2"| Idle
    ImeComposing -->|"ime_cancel_or_blur [失焦/切屏/Esc/只读]"| ImeCancelledDrain
    ImeCancelledDrain -->|"consume_stale_commit"| Idle
    ImeCancelledDrain -->|"next_clean_input"| Idle
    Idle -->|"pointer_down"| PointerSelecting
    PointerSelecting -->|"enter_viewport_edge"| DragAutoscrolling
    PointerSelecting -->|"pointer_up_or_cancel"| Idle
    DragAutoscrolling -->|"return_inside_viewport"| PointerSelecting
    DragAutoscrolling -->|"pointer_up_or_cancel [Up/Cancel/Blur/Modal]"| Idle
    Idle -->|"tab_drag_start"| TabDragging
    TabDragging -->|"drop_or_cancel [Phase::Up或cancelled]"| Idle
    Idle -->|"enter_table_cell [Live模式]"| TableCellEditing
    TableCellEditing -->|"edit_cell / write:S1, timer:S3, timer:S2"| TableCellEditing
    TableCellEditing -->|"exit_table_or_to_raw"| Idle
```
<!-- END GENERATED: G3 -->

### 2.4 G4：文档持久化、恢复、冲突与分阶段打开图（已落地运行时闭环）

生命周期归属 **Workspace 级** 而非单个窗口：关闭辅助窗口（`close_aux_window`）不会中断或锁死 `Saving`；所有 `Write(S1)` 边强制派生 `timer:S3`（崩溃草稿）与 `timer:S2`（自动保存唤醒），消灭 `#551`、`#445`、`#472`。运行时引擎位于 `g4_runtime.rs`，接入 `AppSubsystems`、`state/host.rs` 与 `workbench_host/poll/saves_recovery.rs`。

<!-- BEGIN GENERATED: G4 -->
```mermaid
flowchart TD
    StagedLoading["StagedLoading (大文件分阶段加载中)\n状态: >=128KiB 后台构建 Rope/CST, 尚未 attach tab\n数据: read:S2, write:S1"]
    Clean["Clean (洁净已同步)\n状态: 内存 Rope 与磁盘版本一致, 无未保存标记\n数据: read:S1, write:S1, read:S2, timer:S2, timer:S3"]
    Dirty["Dirty (未保存 (已挂起恢复/保存定时器))\n状态: 标签显示未保存点, 已注册 tx.wake_at\n数据: read:S1, write:S1, async:S2, timer:S2, timer:S3, delete:S3"]
    Saving["Saving (后台原子写盘中 (Workspace 级))\n状态: 非阻塞原子写盘, 关闭副窗不中断也不锁死\n数据: read:S1, async:S2, timer:S2, timer:S3, delete:S3, async:S4"]
    DiskConflict["DiskConflict (外部磁盘冲突)\n状态: 暂停自动保存, 展示冲突条/三方对比弹窗\n数据: read:S2, async:S2, write:S1, delete:S3"]
    SaveFailed["SaveFailed (写盘失败)\n状态: 保留 S3 崩溃草稿并显示重试入口\n数据: async:S2, delete:S3"]
    Clean -->|"open_large_doc [>=128KiB] / read:S2"| StagedLoading
    StagedLoading -->|"attach_complete / write:S1"| Clean
    StagedLoading -->|"cancel_open [切走/关闭]"| Clean
    Clean -->|"mutate_doc [唯一变更入口] / write:S1, timer:S3, timer:S2"| Dirty
    Clean -->|"disk_reload / read:S2, write:S1"| Clean
    Dirty -->|"mutate_doc / write:S1, timer:S3, timer:S2"| Dirty
    Dirty -->|"begin_save [Manual或AutoTimer] / async:S2"| Saving
    Dirty -->|"discard_changes [用户放弃] / delete:S3"| Clean
    Saving -->|"close_aux_window [不释放主写盘]"| Saving
    Saving -->|"saved_exact [S1.rev==saved_rev] / delete:S3, async:S4"| Clean
    Saving -->|"saved_with_newer_edits [S1.rev>saved_rev] / timer:S3, timer:S2, async:S4"| Dirty
    Saving -->|"disk_changed"| DiskConflict
    Saving -->|"io_error"| SaveFailed
    DiskConflict -->|"force_overwrite [reviewed=true] / async:S2"| Saving
    DiskConflict -->|"reload_disk / read:S2, write:S1, delete:S3"| Clean
    SaveFailed -->|"retry_save / async:S2"| Saving
    SaveFailed -->|"discard_changes / delete:S3"| Clean
```
<!-- END GENERATED: G4 -->

### 2.5 G5：Agent 协作、行内审阅与碰撞超时图（已落地运行时闭环）

明确 `ReadOnlyLocked` 安全锁、`inline-review`、`review-required` 提案队列与多 Agent 碰撞提醒的 5 分钟自动过期边（对应 `#535`、`#505`）；运行时引擎位于 `g5_runtime.rs`，接入 `workbench_host/commands_nav.rs`、`workbench_host/ipc_save.rs` 与 `workbench_host/poll/mod.rs`。

<!-- BEGIN GENERATED: G5 -->
```mermaid
flowchart TD
    IdleWritable["IdleWritable (允许受控 Agent 写入)\n状态: 正常协作态 (遵循 expected_revision + 路径沙箱)\n数据: read:S1, write:S1, timer:S2, timer:S3, write:S5, write:S6"]
    ReadOnlyLocked["ReadOnlyLocked (Agent 只读安全锁)\n状态: 一键锁定所有 CLI/MCP 写入, 仅允许读取\n数据: read:S1, write:S6"]
    InlineReviewPending["InlineReviewPending (行内审阅待裁决)\n状态: 正文展示 Keep/Revert 行内控件 (工作区隔离)\n数据: read:S1, write:S1, timer:S2, timer:S3"]
    ReviewRequiredQueued["ReviewRequiredQueued (审阅中心提案队列)\n状态: 风险分级提案队列, 未落入正文等待批准\n数据: read:S1, write:S1, write:S5"]
    CollisionAlertActive["CollisionAlertActive (多 Agent 碰撞提醒中)\n状态: 顶部碰撞横幅, 绑定 5 分钟自动过期定时唤醒\n数据: read:S1"]
    IdleWritable -->|"engage_readonly_lock / write:S6"| ReadOnlyLocked
    ReadOnlyLocked -->|"release_readonly_lock / write:S6"| IdleWritable
    IdleWritable -->|"agent_inline_edit [expected_revision匹配] / write:S1, timer:S3, timer:S2"| InlineReviewPending
    IdleWritable -->|"agent_queue_proposal [review-required] / write:S5"| ReviewRequiredQueued
    IdleWritable -->|"agent_auto_apply [auto-apply] / write:S1, timer:S3, timer:S2"| IdleWritable
    InlineReviewPending -->|"keep_all"| IdleWritable
    InlineReviewPending -->|"revert_all / write:S1, timer:S3, timer:S2"| IdleWritable
    InlineReviewPending -->|"multi_agent_collision [不同Agent同文档]"| CollisionAlertActive
    CollisionAlertActive -->|"dismiss_or_expire_5m [手动关闭或5min定时]"| InlineReviewPending
    ReviewRequiredQueued -->|"approve_proposal [revision未过期] / write:S1, write:S5"| IdleWritable
    ReviewRequiredQueued -->|"reject_proposal / write:S5"| IdleWritable
```
<!-- END GENERATED: G5 -->

### 2.6 G6：插件生命周期、权限审批与熔断图（已落地运行时闭环）

约束所有外部 `rune-psychoscript` / `wasmi` 插件的宿主态迁移：冷启动严格 `Dormant (0 VM)`；高危权限必须经由 `AwaitingApproval`（`DecisionCard` + `450 ms SettleGuard` + SHA-256 哈希绑定）；连续 3 次失败/超时自动熔断至 `PausedCircuitBreaker` 并释放 VM 内存，且始终保留 `reset_breaker` / `disable_plugin` 退路。

<!-- BEGIN GENERATED: G6 -->
```mermaid
flowchart TD
    Disabled["Disabled (已禁用 (0 VM))\n状态: 插件关闭, 释放全部 VM 堆内存与休眠队列\n数据: write:S6"]
    Dormant["Dormant (休眠态 (0 VM))\n状态: 静态清单已通过 SCC 校验, 仅写入 <=64KiB 非响应队列\n数据: none"]
    AwaitingApproval["AwaitingApproval (高危权限审批 (DecisionCard))\n状态: SHA-256 哈希绑定 + 450ms SettleGuard 审批弹窗\n数据: write:S6"]
    AwakeIdle["AwakeIdle (唤醒待命 (受限 VM))\n状态: VM 驻留 (<=4MiB, 50ms 切片), 监听 300s 空闲回收\n数据: read:S1, read:S7"]
    Executing["Executing (事务沙箱执行中)\n状态: 在 TransactionBridge 隔离暂存, 异常全量回滚\n数据: read:S1, write:S1, read:S2, write:S2, read:S7, write:S7, async:S8"]
    HotReloading["HotReloading (开发热重载中)\n状态: 通过 saveHotState/loadHotState 无崩溃切换\n数据: read:S7, write:S7"]
    PausedCircuitBreaker["PausedCircuitBreaker (3-Strike 熔断暂停 (0 VM))\n状态: 连续 3 次失败/超时自动销毁 VM 并提示恢复\n数据: none"]
    Disabled -->|"enable_plugin [SCC+契约通过] / write:S6"| Dormant
    Dormant -->|"queue_event [<=64KiB]"| Dormant
    Dormant -->|"request_high_risk [未信任或哈希变化]"| AwaitingApproval
    Dormant -->|"wake_low_risk [已信任/低危]"| AwakeIdle
    Dormant -->|"disable_plugin"| Disabled
    AwaitingApproval -->|"approve_hash [SettleGuard>=450ms] / write:S6"| AwakeIdle
    AwaitingApproval -->|"deny_or_cancel"| Dormant
    AwakeIdle -->|"invoke_command [G1/G2写门控检查]"| Executing
    AwakeIdle -->|"start_hot_reload"| HotReloading
    AwakeIdle -->|"idle_reclaim_300s [释放VM]"| Dormant
    AwakeIdle -->|"disable_plugin [释放VM]"| Disabled
    Executing -->|"commit_tx [单步Plugin撤销事务] / write:S1, write:S7"| AwakeIdle
    Executing -->|"commit_high_risk_io [SHA256已审批] / async:S8"| AwakeIdle
    Executing -->|"fail_and_rollback [failures<3]"| AwakeIdle
    Executing -->|"trip_3_strike_breaker [failures>=3/释放VM]"| PausedCircuitBreaker
    HotReloading -->|"reload_ok / write:S7"| AwakeIdle
    HotReloading -->|"reload_failed_keep_last_good"| AwakeIdle
    PausedCircuitBreaker -->|"reset_breaker"| Dormant
    PausedCircuitBreaker -->|"disable_plugin"| Disabled
```
<!-- END GENERATED: G6 -->

---

## 3. 插件必须服从节点图契约（编写与排障规范）

为保证插件生态不会引入不可追踪的状态泄漏或越权写文档，所有外部插件（`plugin.toml`）均纳入同一套图校验与运行时留痕体系：

### 3.1 在 `plugin.toml` 中声明 `[state_graph]`

插件契约文件 `crates/pica-workbench/plugin-contract.json` 与生成产物 `crates/pica-workbench/pica.d.ts` 已正式收录 `state_graph: PicaPluginStateGraph` 字段。真实示例见 `examples/plugins/doc-insights-panel/plugin.toml` 与 `examples/plugins/heading-normalizer/plugin.toml`：

```toml
[state_graph]
initial = "dormant"

[[state_graph.nodes]]
id = "dormant"
label = "Dormant (0 VM)"
host_slot = "command.palette"
allowed_actions = ["invoke_command"]
stores = []
on_exit = "boot_vm_with_budget"

[[state_graph.nodes]]
id = "executing"
label = "Executing Transaction"
host_slot = "command.palette"
allowed_actions = ["commit_edits", "dry_run_preview", "rollback_error"]
stores = ["read:S1", "write:S1"]
on_exit = "drop_uncommitted_staging"

[[state_graph.edges]]
from = "dormant"
action = "invoke_command"
to = "executing"
guard = "host_doc_writable"
effects = []

[[state_graph.edges]]
from = "executing"
action = "commit_edits"
to = "dormant"
guard = "not_read_only"
effects = ["read:S1", "write:S1"]
```

### 3.2 发现期静态门禁（0 VM 启动前拦截 Bug）

`ExternalPluginRuntime::discover()` 静态扫描插件目录时，对每个插件调用 `validate_plugin_manifest_graph()`：

1. **Tarjan SCC 校验**：自定义 `[state_graph]` 必须构成单一强连通分量（`scc_count == 1`），节点上限 64、边上限 256；存在死状态、无退路 `Pending` 或孤岛立即拒载并记录至 `discovery_issues`。
2. **权限—存储一致性校验**：节点/边声明的 `read:S1` / `write:S1` / `write:S7` / `async:S8` 必须全部被 `manifest.permissions` 覆盖；声明写宿主独占存储（`S3`/`S4`/`S6`）直接拒载。
3. **UI 槽位一致性校验**：节点声明的 `host_slot` 必须既存在于 `plugin-contract.json` 又已列在 `manifest.slots` 中。
4. **高危审批门控校验**：任何触发 `S8` 外部网络/命令的边必须声明 `requires_approval = true` 或在图中存在审批门控节点。

### 3.3 运行时双层防护与故障排查轨迹（`TransitionTrace`）

- **宿主 `G1 + G2` 写门控共享**：`WorkbenchState::invoke_external_plugin_command()` 在提交插件事务前先过 `check_doc_write_allowed()`；若当前文档为 `ReadOnly` 或存在阻塞弹窗，插件不得提交 `Write(S1)`（只读命令与 `dry_run` 仍允许）。
- **结构化状态轨迹环**：`WindowState::graph_trace` 与 `ExternalPluginRuntime::graph_trace` 均维护有界 128 条 `TransitionTrace`，格式如下：

```text
#12 [G2] user | TabMenu --(dismiss(tab_overflow))--> ExportDrawer | OK | stores: -
#13 [G6] plugin:pica.example.heading-normalizer | Dormant --(wake_low_risk)--> AwakeIdle | OK | stores: -
#14 [G1] plugin:pica.example.heading-normalizer | WorkspaceDocReadOnly --(commit_tx)--> WorkspaceDocReadOnly | DENIED(document is in read-only mode) | stores: -
```

排查 Bug 时只需运行 `pica status --json` 或专用排障子命令 `pica state-graph live` 查看实时 `G1`–`G6` 活跃节点快照、`doc_write_allowed` 以及 `window_g1_g2_g3` / `workspace_g4_g5` / `plugin_g6` 最近轨迹，或在单测中调用 `graph_trace.format_diagnostics(N)`，即可立刻定位是哪个主体（用户 / 宿主 / Agent / 哪个插件）、在哪个节点、发出了什么动作、触发了哪条边或被哪个守卫拒绝。

## 4. 模型驱动测试与 CLI 排障工具链（`#567`）

- **全边覆盖与随机漫步属性测试**：
  - 纯 Rust 零 UI 模型测试（`crates/pica-workbench/src/state_graph/model_tests.rs`）：对 `G1`–`G6` 全部规范图验证 BFS 有界回源（无死锁陷阱），对 `G3`/`G4`/`G5` 穷举全 `(状态, 事件)` 矩阵实现 100% 目录边覆盖并执行 5,000 步确定性随机漫步，对 `G1 + G2` 30 层浮层栈执行 2,000 步随机 z-order `Escape` 逐层剥离与写门控校验。
  - 实时无头桌面漫步测试（`crates/pica-ui/src/window/shortcuts/graph_model_tests.rs`）：在真实 `WorkbenchState` + Rune 无头帧循环中交叉驱动投影/表面切换、浮层栈、IME、持久化保存与 Agent 只读锁，逐步校验状态快照一致性与写禁止不变量。
- **CLI 诊断命令（`pica state-graph`）**：
  - `pica state-graph verify [--json]`：离线对 `G1`–`G6` 执行 Tarjan `SCC == 1` 与 `S1`–`S8` 权限门禁校验。
  - `pica state-graph mermaid [--graph all|g1..g6] [--plugin <PATH>]`：直接从编译期真相或插件 manifest 导出零漂移 Mermaid `flowchart TD`。
  - `pica state-graph verify-plugin <PATH> [--json] [--mermaid]`：开发或安装第三方插件前离线校验 `plugin.toml` 的 `[state_graph]` 强连通性、权限边界、UI 槽位与审批门控（不通过返回退出码 1）。
  - `pica state-graph live [--tail N] [--json]`：连接运行中的 Pica 桌面端实时输出 `G1`–`G6` 当前节点、`doc_write_allowed` 与最近跃迁轨迹。

### 4.1 五层强连通状态图测试体系（`#573`）

在全边模型测试之上，Pica 建立了五层纵深验证体系（均已纳入 `./scripts/check.sh` 自动化门禁）：

| 层级 | 位置 | 验证目标与核心机制 |
| --- | --- | --- |
| **L1 静态图代数与契约门禁** | `pica state-graph verify`、`scripts/check-plugin-contract.py` | Tarjan `SCC == 1`、写门控权限边界、插件 `[state_graph]` 静态校验、Mermaid 零漂移 |
| **L2 纯 Sans-IO 耦合积图模型检验** | `crates/pica-workbench/src/state_graph/harness/`、`product_tests.rs` | 在 `G1 × G2 × G3 × G4 × G5 × G6` 耦合积图上执行 4 种子 × 5,000 步（20,000 步）覆盖率引导漫步 + 5 条跨图律 + 有界全局回源证明 + Delta-Debugging (`ddmin`) 最小复现收缩器 |
| **L3 锁步精化预言机 (`ShadowModel`)** | `crates/pica-ui/src/state_graph_monkey_tests.rs` | 向无头真实 `TestRuntime` / `WorkbenchState` + 真实磁盘 (`TempDir`) + 真实 PsychoScript 插件沙箱与锁步 `ShadowModel` 同步投喂 40 种封闭操作，逐步校验 `G1`–`G6`、`S1`–`S7` 守恒与 `OnExit` 清理一致性 |
| **L4 覆盖率引导有状态猴子 + 故障/崩溃注入** | `state_graph_monkey_tests.rs` (`scc_monkey_stress_from_env`) | 主动探索 5–6 维深层复合状态，交叉注入外部磁盘改写冲突、僵尸 IME 提交、边缘拖拽自动滚屏、Agent 只读越权、插件 3-Strike 熔断与全量冷重启 (`SessionState` + `RecoveryController`)；任意失败自动触发 `ddmin` 收缩并输出最小复现序列 |
| **L5 属性测试与 Rune 渲染/几何健康审计** | `assert_workbench_invariants`、核心 crate `proptest` | 漫步期间周期性校验 Rune 零 panic、retained region 完整、元素路径/Pica key 全局唯一、UTF-8 选区边界与有限滚动范围，配合 `pica-buffer` / `pica-markdown` / `pica-editor` / `pica-lark` 随机属性测试 |

按需执行长程压测（可指定任意种子与步数）：

```bash
PICA_MONKEY_SEED=573001 PICA_MONKEY_STEPS=600 \
  cargo test --locked -p pica-ui --lib state_graph_monkey_tests::scc_monkey_stress_from_env -- --ignored --nocapture
```
