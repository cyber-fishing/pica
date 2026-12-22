# Pica 自动化 UI 审计规范（UI Audit Specification）

本文档定义 Pica 桌面端（`pica-ui` + `Rune` 排版引擎）的自动化 UI 审计体系：规则编号、不变量定义、验证层级、反例自证（Planted-Bug）以及新增页面/弹窗时的强制接入清单。

> **核心原则**：不靠人工肉眼“看着差不多”，而是直接对真实 `rune::Runtime<WorkbenchState>` 渲染帧（Taffy 布局盒、Parley 文本度量、`visible` 裁剪盒、`FlexInfo`、`PaintKeep`、`live_only`、AccessKit 无障碍树、`element_at_with` 实时命中、`FrameDamage` 与 `MemoVerifyMode`）执行代码级不变量断言，并用**注入故障（Mutation / Planted-Bug）**反向证明每条规则真的会拦截缺陷。

---

## 1. 五大运行时审计支柱（`audit_runtime`）

所有规则在每次调用 `layout_audit::audit_runtime(&rt)` 时自动执行，入口位于 [`crates/pica-ui/src/layout_audit/mod.rs`](../crates/pica-ui/src/layout_audit/mod.rs)。

### 1.1 几何与边界不变量（`G1–G12`，[`checks.rs`](../crates/pica-ui/src/layout_audit/checks.rs)）

| 编号 | 规则名 | 强制不变量 | 拦截的典型缺陷 |
| :--- | :--- | :--- | :--- |
| **G1** | `audit_finite_and_non_degenerate` | 所有可见元素坐标/宽高有限且非负（无 `NaN`/`Inf`/负尺寸） | 除零、非法 flex 尺寸导致的黑屏/崩溃 |
| **G2** | `audit_chrome_partition` | 标题栏、侧边栏、文档视口、检查器、状态栏严格在窗口内且两两不相交 | 窄窗口下侧栏压住正文或把检查器挤出屏外 |
| **G3** | `audit_single_source_of_truth` | 不允许重复挂载两份主工作区/文档编辑器 | 切页后残留幽灵编辑器 |
| **G4** | `audit_tab_strip` | 标签栏内所有标签互不重叠且不溢出标签栏 | 多标签挤压重叠 |
| **G5** | `audit_split_panes` | 分屏面板两两不相交且无折叠坍塌 | 分屏拖窄后重叠或消失 |
| **G6** | `audit_document_blocks_and_leaves` | 文档块与行盒自上而下单调排布、无重叠、无失控溢出 | 虚拟化行高漂移、块重叠、换行抖动 |
| **G7** | `audit_tables` | 表格行列结构对齐，单元格不相互压盖或越界 | 长公式/长链接撑破表格单元格 |
| **G8** | `audit_table_math_live_previews` | 表格内公式实时预览框严格在视口内 | 浮层越界 |
| **G9** | `audit_math_boxes` | 块级/行内公式光栅盒非零尺寸、不过度裁剪 | 公式白屏、零高度坍塌 |
| **G10** | `audit_outline_rows` | 大纲条目互不重叠且严格在大纲容器内 | 长标题压住相邻大纲项 |
| **G11** | `audit_settings_studio` | 设置页与语法工作室的卡片/预设/规则行两两不相交 | 设置控件挤压重叠 |
| **G12** | `audit_card_and_text_containment` + `audit_universal_text_box_containment` | **全局所有非横向滚动文本**：Parley 实际绘字宽 `text_size[0] <= inner_w`、不越窗口宽、不越任何外层有背景/边框/裁剪的视觉盒 | 长路径/URL/小图骨架标签冲出卡片、Toast、弹窗边界 |

---

### 1.2 通用滚动视口与弹窗完整性（`S1–S5`，[`scroll_and_dialog.rs`](../crates/pica-ui/src/layout_audit/scroll_and_dialog.rs)）

这一组规则**不绑定特定组件名**，自动扫描全应用每一个 `scroll_axes[0] || scroll_axes[1]` 视口和每一个 `role == "dialog" | "alertdialog"`。

| 编号 | 报错代码（`check`） | 强制不变量 | 拦截的典型缺陷 |
| :--- | :--- | :--- | :--- |
| **S1** | `scroll_viewport_unclipped` / `scroll_viewport_bleed` | 每个滚动视口必须启用裁剪（`clips == true`），且所有非 `raised` 后代的可见绘制区 `desc.visible` 必须严格落在滚动视口 `rect` 内（容差 `2pt`） | 滚动区内容溢出并渗漏到下方区域 |
| **S2a** | `scroll_vertical_center_unsafe` | 纵向滚动列（`scroll_axes[1]` + `FlexDirection::Column`）**禁止**使用沿主轴居中（`FlexJustify::Center` / `SpaceAround` / `SpaceEvenly`，即 `.center()` / `.justify_center()`） | 高内容溢出时顶部被推到 `scroll_y = 0` 以上、永久滚不到顶（如 `v1.0.8` 浮窗长公式顶部被裁） |
| **S2b** | `scroll_top_cut_at_origin` | 纵向滚动视口处于顶部原点（`desc.scrolled[1] - sv.scrolled[1] == 0`）时，任何直接视觉内容顶部不得 `< scroll.y - 2pt` | 负边距或异常定位导致首屏内容被顶部截断 |
| **S3** | `overflowing_scroll_missing_scrollbar` | 尺寸 `>= 72×72pt` 的纵向滚动视口，一旦内容高度超过视口高度 `> 12pt`，其滚动区域内必须挂载 Rune Kit 滚动条（`"scroll-bar"` / `role == "scrollbar"`，兼容 macOS 静息 `opacity == 0` 的 overlay 滚动条） | 写了裸 `.scroll(...)` 却忘了 `.scroll_bar(&kit)`，导致用户无法拖动/不知可滚动 |
| **S4** | `dialog_out_of_viewport` / `dialog_descendant_bleed` / `dialog_pane_overlap` / `dialog_pane_descendant_bleed` | 每个 `dialog` / `alertdialog` 必须完整落在窗口视口内；所有可见后代不得冲出弹窗边界；弹窗结构子区（头/预览/编辑/底栏）两两不相交，且任意子区的可见后代不得渗漏进兄弟子区 | 弹窗预览区向下渗漏覆盖代码编辑器，或未滚动 body 冲破弹窗底栏（曾真实抓出 `plugin-approval-decision-card` 渗漏缺陷） |
| **S5** | `scroll_pane_sibling_bleed` | 全应用任意滚动视口（含非 dialog 面板）的可见后代，不得渗漏到同级不相交的兄弟面板区域内 | 任意分栏/上下堆叠面板忘记裁剪导致的跨区渗漏 |

---

### 1.3 视觉比例、设计红线与富对象契约（`E1–E5`，[`ergonomics.rs`](../crates/pica-ui/src/layout_audit/ergonomics.rs)）

| 编号 | 规则函数 / 报错代码 | 强制不变量 |
| :--- | :--- | :--- |
| **E1** | `document_column_squeezed` / `document_margin_waste` | 编辑器阅读列不被装饰留白挤扁（宽 `>= 460pt` 时可用正文宽不低于下限，窄屏自动收缩页边距） |
| **E2** | `rich_editor_cramped` / `rich_editor_header_overlap` / `rich_editor_preview_source_overlap` / `rich_editor_dead_bottom_void` / `rich_editor_missing_line_numbers` / `rich_editor_missing_scrollbar` | Z 轴悬浮富块编辑器（`rich-editor-dialog`）全项质量契约：合理最小尺寸、头/预览/源码区互不压盖、源码区紧贴弹窗底边（死区 `<= 8pt`）、Math/Mermaid/Code 源码区必须渲染同步行号（含 `"1"`）并挂载滚动条 |
| **E3** | `code_block_squeezed` / `active_code_silently_clipped` | 文档内代码块保持可用编辑宽度，不静默腰斩常规长度代码行 |
| **E4** | `backdrop_blur_prohibited` / `heading_badge_bordered` / `location_gallery_bordered` / `fake_audio_waveform_mounted` / `cleaned_chip_or_row_bordered` | `#583` 视觉禁令自动化巡检：零毛玻璃模糊、零标题胶囊边框、零虚假音频波形、零回归四边卡片框 |
| **E5** | `live_image_missing_toolbar_action` / `live_image_raw_markdown_leak` | Live 模式下每个图片对象工具栏（`rich-obj-bar-*image-*`）必须同时挂载 **复制图片**（`rich-obj-copy-img-*`）、**复制源码**（`rich-obj-copy-*`）与 **导出**（`rich-obj-export-*`）；且图片处于渲染态时同一卡片内不得泄漏原始 `![...](...)` Markdown 源码 |

---

### 1.4 界面层级、排他性、交互栏与无障碍（`H1–H6`，[`hierarchy.rs`](../crates/pica-ui/src/layout_audit/hierarchy.rs)）

| 编号 | 报错代码（`check`） | 强制不变量 |
| :--- | :--- | :--- |
| **H1** | `hierarchy_multiple_primary_stages` / `hierarchy_stage_coexistence` / `hierarchy_dock_stage_overlap` | 全窗独占舞台（`welcome-screen` / `settings-panel` / `syntax-studio-root`）绝不并存，也不与文档 dock 共存；分屏 dock 面板两两不相交 |
| **H2** | `hierarchy_dual_modals` / `hierarchy_dual_popovers` / `hierarchy_popover_under_modal` / `hierarchy_overlay_out_of_viewport` | 单一仲裁（对齐 `ui_layers.rs` 的全部 19 种 `ActiveModalLayer`，含 `rich-editor-dialog` 与全部文件弹窗）：同时最多 1 个阻塞弹窗、最多 1 个浮层菜单、弹窗激活时浮层数必须为 0、所有浮层在视口内 |
| **H3** | `hierarchy_bar_control_offscreen` / `hierarchy_bar_control_clipped` / `hierarchy_bar_control_overlap` | 所有顶栏/底栏/审阅栏/悬浮编辑器顶栏（`rich-editor-header`）/富对象图标栏（`rich-obj-bar-*`）内控件互不重叠、不越界（滚动文档内按钮按水平越界与栏内边界校验） |
| **H4** | `hierarchy_duplicate_interactive_key` | 同一父节点下不允许两个存活交互控件共享同一 `key` |
| **H5** | `assert_escape_peels_to_base` | 连续按 `Escape` 在有限步数内单调剥离所有弹窗与浮层回到 `BaseSurface`，无焦点死锁 |
| **H6** | `hierarchy_unlabeled_control` / `hierarchy_collapsed_control` | 每个屏幕内可见交互控件（`button` / `tab` / `menuitem` / `checkbox` / `switch` / `radio`）必须有非空无障碍名称且点击热区 `>= 12×12pt` |

---

### 1.5 Rune 引擎自检、指针可达性与静态治理守卫（`R1–R7` + 静态门禁）

| 编号 | 规则 / 报错代码 | 强制不变量 | 拦截的典型缺陷 |
| :--- | :--- | :--- | :--- |
| **R1** | `paint_keep` | `rt.paint_keep_mismatches() == 0` | 缓存绘制与全量重绘像素语义不一致 |
| **R2** | `live_only` | `rt.live_only_warnings().is_empty()` | 错标 `live_only` 导致视图陈旧不刷新 |
| **R3** | `panic_report` | `rt.panic_report().is_none()` | 渲染/事件回调被捕获吞掉的隐性 panic |
| **R4** | `duplicate_keys` / `portal_warnings` | `rt.duplicate_keys().is_empty()` 且 `rt.portal_warnings().is_empty()` | 同层重复 key 冲突或孤立 portal 警告 |
| **R5** | `key_warnings` | `rt.key_warnings()` 零 `"unkeyed sibling shift"` / `"duplicate key"`（`boot_strict` 自动开启 `set_strict_keys(true)` 与 `enable_key_warnings()`） | 动态条件插入未命名兄弟节点导致的状态/动画/焦点错位 |
| **R6** | `overflow_warning` / `a11y_audit` | `rt.overflow_warnings()` 零非预期水平溢出 + `rt.a11y_audit_with(&A11yAuditOptions::new().min_target_size(12.0))` 零无名控件/无名图片/焦点角色错配/可见文本与无障碍名冲突（`LabelInNameMismatch`） | 窄栏内容冲破父盒（曾真实抓出 Syntax Studio `studio-library` 64.6pt 溢出）、缺失无障碍名称或不可聚焦复选框/列表项 |
| **R7** | `pointer_occlusion` / `modal_background_leak`（[`actionability.rs`](../crates/pica-ui/src/layout_audit/actionability.rs)） | 使用 `rt.element_at_with(cx, cy, Pick::new().interactive(true))` 执行 Playwright 级实时命中验证：顶层弹窗内控件不被遮挡、`.modal(true)` 弹窗开启时背景顶栏/底栏不可穿透点击、静息态顶栏/状态栏按钮不被隐形层或兄弟元素遮挡 | 隐形透明层偷取点击、顶栏按钮互相覆盖（曾真实抓出 `open-command-palette` 压住 `tab-overflow-btn`）、模态框穿透点击 |

- **静态 CI 门禁**（毫秒级，在编译前执行）：
  - [`scripts/check-ui-invariants.py`](../scripts/check-ui-invariants.py)：零裸 `"document-scroll"` 跨分屏误滚、零缺 `Phase::Up`/`.cancelled()` 的 `on_drag`、零忽略返回值的 `spawn`、零 `.backdrop_blur`、零 `SystemMaterial::Popover`、零装饰 `SPARKLE` 图标。
  - [`scripts/check-file-budget.py`](../scripts/check-file-budget.py)：新生产文件 `<= 700` 行、零模块级 `allow(dead_code)`、内联测试 `<= 200` 行。
  - [`scripts/check-architecture-purity.py`](../scripts/check-architecture-purity.py)：依赖边界与架构纯度。

---

## 2. 五层验证体系（[`ui_full_audit_tests.rs`](../crates/pica-ui/src/ui_full_audit_tests.rs) + [`ui_behavioral_invariants_tests.rs`](../crates/pica-ui/src/ui_behavioral_invariants_tests.rs)）

1. **确定性矩阵（`full_ui_action_matrix_across_breakpoints_themes_and_locales`）**
   覆盖 4 组视口 × 主题 × 语言组合（`640×720` 浅色 EN、`960×740` 深色 ZH、`1360×840` 深色 EN、`1360×840` 浅色 ZH），依次执行所有主视图、侧栏、检查器、弹窗、浮层、高多行公式/Mermaid/多行代码/图片悬浮编辑器、独立与段内图片点击锁定、Agent 审阅与分屏。
2. **浮层冲突与焦点陷阱矩阵（`full_ui_overlay_collision_matrix_enforces_single_layer` + `modal_focus_trap_and_exact_focus_return_across_single_and_split_panes`）**
   验证 `Popover -> Modal`（含 `RichBlockEditor`）、`Modal -> Modal` 链式切换时的单层排他性；开启 `set_tab_visits_controls(true)` 验证 `Tab`/`Shift+Tab` 严格锁死在 `rich-editor-dialog` 内部不泄露到背景，且从分屏右栏（`pane-2-editor`）、搜索框（`workspace-search-field`）、批注输入框（`comments-composer-input`）打开并关闭弹窗后焦点 100% 精确归还。
3. **模型驱动状态探索器 + 自动最小化复现（`model_based_stateful_ui_explorer_pr_gate` / `nightly`）**
   在 47 个真实 UI 动作空间内（优先通过真实指针点击与快捷键驱动）执行多随机种子状态机游走，每步同时断言 `audit_runtime`（全量 `G1–G12` / `S1–S5` / `E1–E5` / `H1–H6` / `R1–R7`）、影子模型一致性与周期性 `H5` Escape 剥离；一旦触发任何违规，自动调用 `shrink_minimal` 压缩出最小复现序列。
4. **行为不变量套件（[`ui_behavioral_invariants_tests.rs`](../crates/pica-ui/src/ui_behavioral_invariants_tests.rs)）**
   - **代数 Undo/Redo 可逆性**（`algebraic_undo_redo_invertibility_across_rich_blocks_and_prose`）：覆盖 Math/Mermaid/Code/Image 浮窗应用、`Cmd+S` 保存、原子块边界删除、首/尾原子块逃逸、行内格式与表格插行，断言 `Undo(Op(S0)) == S0` 且 `Redo(Undo(Op(S0))) == S1`。
   - **权威滚动锚点稳定**（`scroll_anchor_stability_under_inline_reveal_typing_undo_and_rich_editor`）：在常规文档与 200 块虚拟化长文档深滚动态（`scroll_y >= 600pt`）下通过 `rt.scroll_offset_f64` 断言点击段内语法展开、键入、撤销/重做及富块浮窗开/关/应用全程 `|Δscroll_y| <= 1.0pt`。
   - **增量重建隔离**（`frame_damage_and_memo_verify_isolation_on_single_character_typing`）：在 200 块虚拟化文档中开启 `rt.verify_memos(MemoVerifyMode::WARN)`，单字符输入后断言零 `stale_memo_reuses`、零 `verify_retained_regions` 告警，且 `frame_damage().rebuilt` 不包含 `workspace-titlebar`、`navigation-column` 及远处未触及的 `mblk-*` 块。
   - **正交控件状态矩阵、WCAG AA 对比度与逐帧过渡校验**（`component_state_matrix_wcag_contrast_and_frame_by_frame_transition_settle`）：验证 `Rest -> Hover -> Press -> Release -> Leave`、禁用按钮点击无副作用、`Tab` 键盘焦点可见、深浅双主题全量 `A11yAuditOptions::all()`（含 `LowTextContrast` 对比度），以及 `rich-editor-dialog` / `command-palette` 开关逐帧动画（`1/60s`）无 NaN/闪烁/诊断告警。
5. **注入缺陷反证套件（12 个 `planted_bug_*` 测试）**
   人为构造损坏布局树或遮挡层验证审计器确实报出预期错误码，防止“规则失效但测试全绿”的假阳性：
   - `planted_bug_dual_primary_stages_detected`（`H1`）
   - `planted_bug_dual_modals_detected` / `planted_bug_popover_under_modal_detected` / `planted_bug_rich_editor_dual_modal_detected`（`H2`）
   - `planted_bug_clipped_and_overlapping_bar_controls_detected`（`H3`）
   - `planted_bug_unlabeled_and_collapsed_controls_detected`（`H6`）
   - `planted_bug_scroll_viewport_bleed_and_top_cut_detected`（`S1` + `S2a` + `S2b`）
   - `planted_bug_overflowing_scroll_missing_scrollbar_detected`（`S3`，含 overlay 透明态正例）
   - `planted_bug_dialog_bleed_and_pane_overlap_detected`（`S4b` + `S4c`）
   - `planted_bug_rich_editor_missing_line_numbers_scrollbar_and_dead_void_detected`（`E2b` + `E2c` + `E2d`）
   - `planted_bug_live_image_missing_copy_image_and_raw_markdown_leak_detected`（`E5`）
   - `planted_bug_pointer_occlusion_detected`（`R7` 透明遮挡层偷取按钮点击）

---

## 3. 新增 UI 组件时的接入清单（防盲区铁律）

新增任何界面元素前，必须满足以下清单，否则视为审计接入未完成：

1. **新增阻塞弹窗（Modal / Dialog / Sheet）**
   - 在 [`crates/pica-ui/src/ui_layers.rs`](../crates/pica-ui/src/ui_layers.rs) 的 `ActiveModalLayer` 注册优先级与关闭逻辑；
   - 同步把根节点 `key` 加入 [`crates/pica-ui/src/layout_audit/hierarchy.rs`](../crates/pica-ui/src/layout_audit/hierarchy.rs) 的 `MODAL_ROOT_KEYS`；
   - 给根容器标 `.role("dialog")` 与 `.label(...)`（自动纳入 `S4` + `H2`）；
   - 加入 `ui_full_audit_tests.rs` 的 `UiAuditOp`、确定性矩阵与冲突矩阵。
2. **新增可滚动容器（`.scroll(...)`）**
   - 纵向可滚动容器**严禁**链 `.center()` 或 `.justify_center()`（用顶部流式排布 + `.items_center()` 仅做水平居中）；
   - 必须挂 `.scroll_bar(&kit)` / `.scroll_bar_styled(...)` 或 `rune_kit::scroll_bar(...)`；
   - 在固定高度父容器或上下分栏内，父容器必须显式加 `.clip_rounded(...)` + `.min_h(0.0)`，避免内容向兄弟区渗漏。
3. **新增富对象或操作栏**
   - 操作栏命名遵循 `rich-obj-bar-<kind>-*`，所有图标按钮 `>= 22×22pt` 且有 `label` + `help`；
   - 如新增可被用户交互触发的新状态或视觉契约，必须在 `ui_full_audit_tests.rs` 同步补一条对应的 `planted_bug_*` 反证测试。

---

## 4. 本地与 CI 运行命令

```bash
# 1. 静态治理门禁（< 1s）
python3 scripts/check-file-budget.py
python3 scripts/check-ui-invariants.py
python3 scripts/check-architecture-purity.py

# 2. 全量 UI 审计套件 + 行为不变量 + 12 项注入缺陷自证（PR 门禁）
cargo test --locked -p pica-ui --lib -- ui_full_audit_tests ui_behavioral_invariants_tests

# 3. 全量布局/工作台/编辑器测试（~950 用例）
cargo test --locked -p pica-workbench -p pica-ui

# 4. 夜间深度状态探索（16 种子 × 100 步，可通过环境变量调节）
PICA_UI_AUDIT_SEEDS=16 PICA_UI_AUDIT_STEPS=100 \
  cargo test --locked -p pica-ui --lib model_based_stateful_ui_explorer_nightly -- --ignored
```
