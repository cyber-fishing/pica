# ADR 0005：统一产品 ActionRegistry 与渐进迁移

- 状态：已接受（#137 建立注册表并迁移 Export；#138 接入命令面板并迁移四个产品命令）
- 日期：2026-11-28

## 背景

现有产品动作分散在 `keymap.rs` 的 GPUI action 与默认键位、系统菜单、`app_actions.rs` 的应用级分发、pane/tab/file-tree 菜单和直接图标中。Editor、PDF、Files、Quick Open、Export Panel 又各自拥有深层 key context。#110 已证明多个入口若分别写标题、可见性和目标解析，容易误导出活动标签而不是被点击标签；#125、#138、#139 还需要非 macOS 菜单、命令面板和用户改键复用同一事实。

## 决策

`pica-ui` 持有封闭的产品 `ActionRegistry`。每个已注册动作至少声明：

- 稳定 `action_id`、中英文标题 key、可访问名称 key 与 `components::Icon`；
- 可选默认快捷键、平台差异及 key context；
- 所需目标种类与 revision 捕获策略；
- 是否允许出现在系统菜单、命令面板及是否允许用户改键；
- 一个既有 GPUI `Action` 类型，菜单、命令面板和两种快捷键构造路径均由该类型生成动作。

注册表只包含编译进产品的描述符，不接收 shell 字符串、脚本路径、任意工作区命令或外部可执行文件。描述符不复制业务逻辑；文档打开、保存、导出和媒体导入仍由既有 `WorkbenchView` / `EditorView` / workspace 路径实现。

### 目标与可用状态

`ActionTarget` 明确区分已打开 Markdown（`DocumentId` + 当前 `Revision`）、文件树 Markdown 路径、PDF、Settings 与无文档。`DocumentKind::Any` 用于 Settings 等有无文档都可执行的命令；只有目标不匹配时才生成 unavailable reason，不能把当前 tab 的 Export 解释误标到可用命令上。文件树未打开文件先走既有 workspace/document 打开路径，再解析为已打开文档目标。目标型入口先激活准确 pane/tab，不能退回另一个活动文档。

`RevisionPolicy` 区分不消费快照的立即命令与后台任务。Export 不在打开面板时冻结正文，仍在“开始导出”时捕获文本、CST 和 revision；注册表保存并暴露这一契约，不能据此引入磁盘旁路。命令面板只在展示时保存目标身份，执行前恢复原焦点并重新 resolve 当前目标；若文档型命令的原 `DocumentId` 已不再是当前目标则拒绝执行，且绝不把面板打开时的 revision 当作执行授权。

持有目标的菜单、工具栏、右键菜单与命令面板通过同一 resolver 获取标题、图标、visible/enabled、不可用原因和目标。应用菜单在构建时只读取描述符上的标题和动作，由 GPUI 菜单与当前焦点的动作处理器负责分发。应用菜单可跨窗口和标签复用，目标限制仍在分发时生效。

### 默认键位与冲突

注册表生成其拥有动作的默认 `KeyBinding`，未迁移动作暂时保留原表。相同 chord 在两个全局动作之间、全局与深层 context 之间、或相同深层 context 内均为冲突；两个互不嵌套的非全局 context 可复用同一 chord。机械验证同时覆盖注册表内部重复 ID/键位和包含旧表的完整键位集合。`Cmd/Ctrl+E` 继续属于 Editor 行内代码，Export 使用 `Cmd/Ctrl+Shift+E`；文件 Quick Open 保留 `Cmd/Ctrl+P`，命令面板使用 `Cmd/Ctrl+Shift+P`。

### 命令面板

`CommandPalette` 与文件 `QuickOpen` 是不同 view 和数据源：前者只枚举 `ActionSurface::CommandPalette` 的 registry resolver 结果，后者只列工作区文件。空查询按稳定 action ID 记录 session-local 最近命令，搜索匹配当前语言的标题；locale 切换不会把本地化标题当作持久身份。每行复用 descriptor 的 icon、可访问名称和当前默认键位，禁用行保留原因且 Enter/鼠标均不执行。

上下键、Ctrl-N/Ctrl-P、Enter、Escape、backdrop、鼠标与 focus loss 复用 Quick Open 的交互语义；执行或取消后恢复原焦点。IME marked range 激活时，TextInput 在 action capture 阶段拦截 Enter，Escape 只结束组合，不能确认命令或关闭面板。用户改键仍属于 #139，面板中的“当前快捷键”在本里程碑是注册默认键位。

两个面板共用组件层的结果选中状态、滚动与匹配高亮。固定的 Ctrl-N/Ctrl-P 由键位层为各自的输入上下文生成，文件列表与命令列表各自负责排名和执行。

## 兼容迁移顺序

1. #137：迁移 `document.export` 的默认键位、File 菜单、pane 直接图标与溢出菜单、tab/file-tree 右键和统一分发；命令面板只消费 resolver 元数据，不提前实现 #138 UI。
2. #125：系统菜单构建器读取注册元数据；非 macOS 的 `WindowRoot` 通过组件 facade 的 Root 插件渲染同一 GPUI 菜单数据，Recents/语言切换同步刷新并恢复原焦点。Insert Media 继续使用既有 `InsertImage` action 与 `PicaEditor` 深层键位，待 #138 再登记更多动作。
3. #138：命令面板枚举同一 registry；登记 `document.export`、`editor.insert_media`、`workbench.open_settings`、`editor.toggle_projection` 与仅负责打开面板的 `workbench.show_command_palette`，迁移其默认键位并删除旧表重复项。Save、Go To File 等后续命令仍按需要逐项登记，面板 UI 不再逐条增加。
4. #139（已实装）：用户改键只覆盖允许改键的注册项，运行冲突检查和持久化，不改变 IME 或深层 context 规则。覆盖保存在用户配置目录的 `keybindings.toml`（稳定 ID → GPUI chord，空串为解除绑定），由 `pica_ui::keybindings` 解析为“有效 chord”：冲突检测同时覆盖其他注册动作与未迁移的固定绑定（上下文重叠即冲突，多键序列按前缀比较），对注册动作的冲突须显式替换。keymap 由 `keymap::apply_keymap` 整体重建（保留其他库注册的绑定），所有入口通过 `ResolvedAction::current_shortcut` 读取同一结果；注册新动作无需改动该机制，只需 `rebindable: true`。

未迁移的 Editor/PDF/Quick Open/Media 动作由各自的模块定义。`keymap::fixed_bindings_for` 为启动安装、改键冲突检测与全键位契约测试提供同一套固定键位，按 Workbench、Editor、PDF、文件树、文件 Quick Open、命令面板、Export 的顺序安装。

## 验证

- 同一 Export 在持有目标的菜单、工具栏和命令面板 resolver 中标题、enabled、目标和执行 action 一致。应用菜单测试覆盖四个原有条目的名称、位置和焦点分发。
- 复用 #110 的非活动分屏、非活动标签、已打开/未打开文件和 revision 集成测试；命令面板 Export 另外验证打开后发生编辑时仍捕获后台开始时的 revision。
- 文件/命令快捷键无 context 冲突；模糊搜索、CJK、最近 ID、键盘/鼠标、禁用原因、焦点恢复、真实 IME、真实媒体导入及分屏目标有集成测试。
- English/zh-CN × Light/Dark 与 520px 窄窗口经过真实离屏渲染；检查快捷键和不可用原因区域、可访问名称及窗口边界。
- 重复 ID、重复默认 chord、全局/context 冲突有单元测试；完整 `shell_wiring` 冲突测试继续通过。
- 默认与 `--no-default-features` 的 Clippy、测试及组件边界门禁全部通过。

## 后果

新增 action 需要同时登记稳定元数据并迁移至少一个入口，不能再为同一产品动作创建名称相近但执行路径不同的 GPUI action。渐进迁移期间旧表与 registry 并存，但测试必须把它们作为一个完整键位空间检查。
