# ADR 0001：外围 UI 组件层采用 gpui-component 0.11（历史决策）

- **状态**：**已由 [ADR 0012](0012-rune-experimental-host.zh-CN.md) 接替**（2026-12-10 全面迁移至 Rune 桌面宿主并彻底移除 GPUI，旧版归档于分支 `archive/main-gpui`）
- **延续原则**：本文确定的「外围组件库仅用于窗口壳，严禁替代 Pica 文档正文与单一 Markdown 解析器」原则在 Rune + `rune-kit`（`default-features = false`）下继续有效。以下正文作为早期 GPUI 阶段决策记录保留。
- **原关联**：Issue #32（组件层），后续迁移 #33–#36

## 1. 背景

`pica-ui` 的窗口壳（侧边栏、标签栏、状态栏、查找栏、设置页、内联输入框）此前全部手写：按钮、输入框、开关、选择器、弹层各自用 `div` 拼装，没有对话框、右键菜单、Tooltip、Toast，也没有焦点陷阱、键盘导航与无障碍标签。结果是：

- 新建文件/文件夹、重命名等需要确认或输入的操作只能用内联输入框，交互不一致（#33、#34）；
- 设置页控件观感和行为都不统一（#35）；
- 颜色、间距、圆角、字号在各处硬编码，难以统一（#36）。

继续手写一套完整组件（对话框焦点陷阱与恢复、菜单定位与键盘导航、可访问性、IME 友好的单行输入）成本高且容易出错。

## 2. 决策

### 2.1 依赖

- 工作区依赖 `gpui-kit = "=0.11.0"`（打包 `gpui-component` 0.11、`gpui-base` 0.11 与 Lucide 图标资源），并把 `gpui` 固定为它精确锁定的 `gpui-pre = "=0.3.14"`。两者只能**同步升级**。
- 只有 `pica-ui` 依赖 `gpui-kit`；核心 crate 仍不得依赖任何 GPUI 家族 crate（见 §3）。

### 2.2 门面（facade）：`pica_ui::components`

`crates/pica-ui/src/components/` 是**唯一**允许出现 `gpui_kit` / `gpui_component` / `gpui_base` 的源码目录。业务代码（`shell`、`sidebar`、`settings`、`findbar`）、示例和桌面应用只使用它导出的 Pica 类型：

| 组件 | Pica 类型 |
| --- | --- |
| 按钮 / 图标按钮 | `Button`（`ButtonKind::{Secondary, Primary, Danger, Ghost}`、`ControlSize`）、`icon_button` |
| 图标 | `Icon`（Lucide 子集枚举，含额外嵌入的 `FilePlus` / `FolderPlus` / `Pencil` / `Trash` / `ListTree`）、`Assets` |
| 对话框 | `ConfirmDialog`（含危险操作样式）、`PromptDialog`（单行输入、初始选区、校验错误留在框内）、`close_dialog`、`has_dialog` |
| 右键菜单 | `Menu` + `ContextMenuExt::with_context_menu` |
| Tooltip | `tooltip(text)`，以及 `Button::tooltip` |
| 输入 | `TextInput`（标签、占位、错误、焦点环）、`NumberInput`（范围校验） |
| 开关 / 分段 / 选择 | `Switch`、`SegmentedControl`、`Select` |
| Toast | `toast(window, cx, ToastKind, message)`；错误类 Toast 不自动消失 |
| 分栏 | `h_resizable` / `v_resizable` / `resizable_panel` / `ResizableState`；门面只补充手柄双击复位，拖拽、最小尺寸与指针高亮仍由组件库负责 |

第三方类型唯一的对外暴露是类型别名 `components::WindowRoot`（即 `gpui_kit::base::Root`）：组件库通过 `window.root::<Root>()` 找到对话框、菜单与 Toast 的绘制层，因此**每个窗口的根视图都必须是它**。应用和示例统一用 `components::open_window`，测试窗口用 `components::window_root` 包裹。`open_window` 返回 `(AnyWindowHandle, Entity<V>)` 而不是类型化的 `WindowHandle<V>`（窗口根是 `Root`），因此需要在窗口前台上下文里操作工作台的代码（文件对账、Single-Instance IPC）使用 `shell::WorkbenchWindow`（窗口句柄加 `Entity<WorkbenchView>`），不要对窗口根做 `downcast::<WorkbenchView>()`。

### 2.3 主题单向派生

```text
Palette（亮/暗原色） → Theme（编辑器 + 外围） → ShellTheme（外围 token） → 组件库主题
```

- `ShellTheme` 新增外围设计 token：间距 `space_xs..space_xl`、UI 字号（正文/小/标题/继承）、圆角 `radius_sm/md/lg`、阴影与 `elevation()`、焦点环、`danger/warning/success/info` 语义色、`on_accent`、对话框宽度；`Theme` 新增独立的 `ui_font`，等宽字体按平台回退（macOS Menlo、Windows Consolas、其他 DejaVu Sans Mono）。
- `Theme::install` 调用 `components::sync_theme`，把 token 写成组件库的主题文件（JSON `ThemeConfig`）并 `apply_config`。方向严格单向：组件不回写颜色，Pica 代码不读取组件库主题。
- 组件库控件文字是其基准字号的 0.875 倍（`text_sm`），基准设为 `ui_font_size / 0.875`，使控件文字正好落在外围 UI 字号上。组件库的 `Root` 每帧把 `rem_size` 设为该基准（约 14.86px，GPUI 默认为 16px）。`EditorCanvasElement` 与设了字号的外围文字使用显式像素，不受影响；未设字号的外围文字（如设置页的标签与单位提示）继承 `WorkbenchView` 根节点固定的 `ShellTheme::ui_font_size_inherited`（16px，即迁移前在 GPUI 默认 rem 下的字号），不随 rem 变化，`tests/settings.rs` 有回归测试。Pica 外围代码不得使用依赖 rem 的长度（`rems(..)`、`text_sm()`、`p_2()` 等）。例外：未保存提示仍用 `window.prompt`，Linux 上 GPUI 的回退提示框按 rem 排版，会随之缩小约 7%，后续换成 `ConfirmDialog` 即可消除。

### 2.4 文案

组件默认文案（确定、取消、删除、必填、数字范围等）集中在全局 `UiStrings`，由 `components::init` 安装当前界面语言的版本；译文来自语言包 `locales/ui.yml` 的 `components.*`，切换语言时由 `i18n::set_locale` 重新安装（见 ADR 0002）。

### 2.5 只做外围，不碰正文

组件层**只用于窗口壳**。文档正文仍由单一 `EditorView` + `EditorCanvasElement` 直绘，并由 `pica-markdown` 唯一解析。以下组件库能力在 Pica 中**禁止使用**：

- 富文本视图与 Markdown/HTML 渲染：`TextView`、`text::markdown` / `text::html`、`MarkdownNode`、`markdown_ast`；
- 语法高亮：`highlighter::SyntaxHighlighter`；
- 多行/代码编辑输入：`input::Editor` / `EditorState`、`input::Textarea` / `TextareaState`，以及 `.multi_line(` / `.code_editor(` / `.auto_grow(`。

外围输入框（重命名、查找、设置）只用单行 `TextInput` / `NumberInput`，它们各自拥有焦点与输入处理，不影响 `EditorView` 的单 `FocusHandle` / 单 `EntityInputHandler` 契约。

## 3. 机械护栏

| 护栏 | 作用 |
| --- | --- |
| `clippy.toml` `disallowed-types` / `disallowed-methods` | 禁止 §2.5 所列的具体类型与函数（包括经 `gpui_kit` 再导出的路径），`cargo clippy -- -D warnings` 下即为错误 |
| `crates/pica-ui/tests/component_boundary.rs` | 源码扫描：`src/components/` 以外（集成测试除外）不得出现 `gpui_kit` / `gpui_component` / `gpui_base`；全 crate 与 `apps/` 不得出现 clippy 看不穿的类型别名（`EditorState`、`TextareaState` 等）与多行/代码编辑构造调用 |
| `scripts/check-boundaries.sh` | 在所有 crate 校验第三方 Markdown 解析器的引入边，在无头 crate 禁止 GPUI 家族依赖。桌面传递依赖的例外见 ADR 0009 |

## 4. 备选方案

1. **自研组件库**：完全可控，但对话框焦点陷阱/恢复、菜单定位与键盘导航、无障碍、IME 友好输入都要从零实现与测试，成本远高于收益。
2. **直接依赖 git 上的 gpui-component + Zed 的 gpui**：版本矩阵不稳定，与 crates.io 发布的 GPUI 难以对齐。
3. **gpui-kit 0.11（采用）**：crates.io 发布、与 `gpui-pre` 精确锁定、自带无头测试工具（`gpui_kit::test`：按元素 ID 点击、右键、键入、等待），组件覆盖本期全部需求。

## 5. 后果

**收益**

- 对话框、菜单、Tooltip、Toast、开关、选择器开箱可用，带焦点陷阱与焦点恢复、Esc/Enter、无障碍标签；
- 外围 token 统一，亮/暗主题切换一次同步到所有组件；
- 组件交互有无头 GPUI 测试（`crates/pica-ui/tests/components.rs`）。

**代价与风险**

- `gpui-base` **无条件**依赖 `markdown`（markdown-rs）与 `html5ever`，二者会被链接进 `pica-ui` 与桌面应用，无法通过 feature 关闭。Pica 代码不能调用它们（§3 护栏），但二进制体积与编译时间会增加；铁律 3 的“单一解析器”在**调用层面**由护栏保证，而非依赖树层面。
- `gpui-pre` 与 `gpui-kit` 精确锁定，GPUI 升级必须等待并同步升级组件库。
- 组件库 `Root` 在其键位上下文绑定 `tab` / `shift-tab` 焦点导航与复制（macOS `cmd-c`，其他平台 `ctrl-c`）；`EditorView` 等更深层上下文的绑定优先，正文行为不变，但新增外围键位时需留意冲突。
- 无显示环境下只能做无头测试；IME（Linux X11/Wayland、Windows、macOS）下对话框输入与 Esc 行为需要人工验收。

## 6. 迁移

现有手写外围控件在后续 issue 中逐步换成门面组件：#33（新建对话框与右键菜单）、#34（重命名对话框）、#35（设置页）、#36（其余外围视觉统一）。组件效果可用 `cargo run -p pica-ui --example components` 查看（含亮/暗切换）。
