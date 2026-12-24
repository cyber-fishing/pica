# Pica 交互控件与语义动作总表（UI Action Matrix）

> **自动生成 · 单一事实源**：本表直接由 `crates/pica-workbench/src/ui_mirror/catalog.rs` 确定性生成，并由 CI 零漂移校验守护（详见 [#598](https://github.com/cyber-fishing/pica/issues/598)）。

总计登记 **34** 个核心交互控件，覆盖全部 **8** 个固定区域（`SurfaceRegion`）。

## 1. Titlebar（顶部标题栏）（常驻预算上限 ≤ 8，当前 6 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `titlebar-toggle-sidebar` | `workbench.toggle_sidebar` | `left_sidebar` | `open_and_navigate` | 0 | `IntentionalAlias` (VS Code convention with active ActivityBar icon) | Workspace / SingleFile / QuickNote | 折叠/展开左侧边栏 |
| `titlebar-open-launcher` | `workbench.open_launcher` | `window` | `open_and_navigate` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | 打开启动器/切换工作区 |
| `new-workspace-window` | `workbench.new_window` | `window` | `open_and_navigate` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | 新建窗口 |
| `open-command-palette` | `workbench.show_command_palette` | `active_overlay` | `unified_search` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | 打开命令面板 |
| `toggle-outline-inspector` | `inspector.toggle` | `right_inspector` | `open_and_navigate` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | 开关右侧检视栏 |
| `toggle-comments-inspector` | `inspector.comments` | `right_inspector` | `review_agent_changes` | 0 | `Forbidden` | Document Active | 开关批注面板 |

## 2. TabStrip（标签栏）（常驻预算上限 ≤ 6，当前 2 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `close-surface-tab-` | `tab.close` | `active_tab` | `open_and_navigate` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | 关闭标签页（唯一关闭入口） |
| `projection-control` | `editor.switch_projection` | `active_document` | `write_and_format` | 0 | `Forbidden` | Document Active | 切换视图模式（实时预览 / 源码 / 阅读） |

## 3. ActivityBar（左侧活动轨）（常驻预算上限 ≤ 7，当前 6 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `activity-files` | `sidebar.files` | `left_sidebar` | `open_and_navigate` | 0 | `Forbidden` | Workspace | 文件树 |
| `activity-search` | `sidebar.search` | `left_sidebar` | `unified_search` | 0 | `Forbidden` | Workspace | 工作区全文搜索 |
| `activity-publish` | `sidebar.publish` | `left_sidebar` | `export_and_publish` | 0 | `Forbidden` | Workspace | 站点发布 |
| `activity-artifacts` | `workbench.open_artifacts` | `window` | `review_agent_changes` | 0 | `Forbidden` | Workspace | 产物历史 |
| `activity-style-studio` | `workbench.open_syntax_studio` | `window` | `customize_syntax` | 0 | `IntentionalAlias` (Context link also exists inside RightInspector & Settings) | Workspace / SingleFile / QuickNote | 语法与样式工坊 |
| `activity-settings` | `workbench.open_settings` | `window` | `customize_syntax` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | 偏好设置 |

## 4. LeftSidebar（左侧边栏）（常驻预算上限 ≤ 6，当前 3 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `files-new-note` | `files.new_note` | `left_sidebar` | `write_and_format` | 1 | `Forbidden` | Workspace | 新建笔记 |
| `knowledge-compare` | `search.compare_alongside` | `left_sidebar` | `unified_search` | 1 | `Forbidden` | Workspace | 分屏对照阅读命中结果 |
| `knowledge-end` | `search.end_comparison` | `left_sidebar` | `unified_search` | 1 | `IntentionalAlias` (Also closable from split-pane header) | Workspace | 结束并排对比 |

## 5. MainCanvas（主舞台画布）（常驻预算上限 ≤ 10，当前 5 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `editor` | `editor.focus` | `active_document` | `write_and_format` | 0 | `Forbidden` | Document Active | 正文编辑画布 |
| `heading-fold-` | `editor.toggle_heading_fold` | `active_document` | `fold_and_bookmark` | 0 | `IntentionalAlias` (One toggle per foldable heading; collapsed pill shares expand target) | Document Active | 折叠/展开标题小节 |
| `live-line-rail-` | `editor.copy_line_ref` | `active_document` | `fold_and_bookmark` | 0 | `IntentionalAlias` (One read-only line anchor per visible block) | Document Active | 点击左侧源行号复制 file:line |
| `agent-inline-review-bar` | `review.inline_bar` | `review_flow` | `review_agent_changes` | 0 | `Forbidden` | Document Active | 统一 Agent 文档审阅条 |
| `open-starter-guide-btn` | `workbench.open_starter_guide` | `window` | `open_and_navigate` | 1 | `Forbidden` | Workspace / SingleFile / QuickNote | 打开交互式功能上手活文档 |

## 6. RightInspector（右侧检视栏）（常驻预算上限 ≤ 6，当前 5 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `inspector-tab-actions` | `inspector.tab_actions` | `right_inspector` | `write_and_format` | 1 | `Forbidden` | Workspace / SingleFile / QuickNote | 右侧「操作」标签 |
| `inspector-tab-outline` | `inspector.tab_outline` | `right_inspector` | `fold_and_bookmark` | 1 | `Forbidden` | Workspace / SingleFile / QuickNote | 右侧「大纲」标签 |
| `inspector-tab-comments` | `inspector.tab_comments` | `right_inspector` | `review_agent_changes` | 1 | `Forbidden` | Workspace | 右侧「批注」标签 |
| `format-doc-btn` | `editor.format_document` | `active_document` | `write_and_format` | 1 | `Forbidden` | Document Active | 格式化当前文档 |
| `history-open-btn` | `editor.local_history` | `active_document` | `write_and_format` | 1 | `Forbidden` | Document Active | 本地历史快照 |

## 7. StatusBar（底部状态栏）（常驻预算上限 ≤ 8，当前 4 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `status-document-label` | `document.save_or_compare` | `active_document` | `write_and_format` | 0 | `Forbidden` | Document Active | 文档保存状态 / 冲突对比入口 |
| `status-problems` | `workbench.open_problems` | `problems_panel` | `manage_tasks_and_health` | 0 | `Forbidden` | Workspace | 问题与诊断 |
| `status-review` | `workbench.open_review` | `review_flow` | `review_agent_changes` | 0 | `IntentionalAlias` (Also linked from RightInspector Agent section) | Workspace | Agent 审阅总览 |
| `status-tasks` | `workbench.open_tasks` | `task_center` | `manage_tasks_and_health` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | 任务中心（唯一主入口） |

## 8. ActiveOverlay（浮层与弹窗）（常驻预算上限 ≤ 6，当前 3 项）

| Key | Action ID | 作用域 | 业务路径 | 点击深度 | 重复策略 | 适用模式 | 说明 |
| --- | --- | --- | --- | :---: | --- | --- | --- |
| `quick-open-query` | `search.quick_open` | `active_overlay` | `unified_search` | 1 | `Forbidden` | Workspace | 统一快速打开与实时全文搜索（⌘P） |
| `quick-open-tab-content` | `search.quick_open_fulltext` | `active_overlay` | `unified_search` | 1 | `Forbidden` | Workspace | 切换至「全文内容」筛选 |
| `copilot-spotlight-overlay` | `ui.spotlight` | `active_overlay` | `review_agent_changes` | 0 | `Forbidden` | Workspace / SingleFile / QuickNote | Agent 可视化引导聚光环 |

