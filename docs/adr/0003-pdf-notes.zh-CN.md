# ADR 0003：PDF 作为工作区只读资源，与 Markdown 分屏并使用标准页码链接

- **状态**：已接受（2026-11-25）
- **关联**：Issue #83；遵循 ADR 0001（chrome 组件门面）与 ADR 0002（界面文案）
- **影响范围**：新增 `pica-pdf`；`pica-ui` 的窗格、标签页、链接与状态栏；不改变 `Rope`、`DocumentSession` 或 `pica-markdown` 的契约

## 1. 背景

阅读课件时需要同时看到 PDF 与 Markdown 笔记，并能从笔记跳到课件的指定页。现有窗格只容纳 `EditorView`，文件树把 PDF 归为不可打开的 `Other`，链接也只接受 Markdown。PDF 不是 Markdown 文本：把它塞进 `DocumentRegistry` 或 `Rope` 会制造第二套文本与 dirty 语义，也会破坏统一 parser 的边界。

## 2. 决策

### 2.1 PDF 是只读资源，不是文档

- PDF 标签页与 Markdown 标签页共用窗格和 Split Right，可形成左 PDF、右笔记。每个窗格持有独立的 PDF 滚动状态；同一 PDF 在两个窗格打开时互不抢滚动位置。
- PDF 没有选区、revision、dirty、保存、崩溃草稿或 MCP 写权限，不进入 `DocumentRegistry`。活动标签为 PDF 时，查找、保存、投影切换等 Markdown 命令不执行。
- 路径沿用工作区沙箱：词法解析后重新 canonicalize，拒绝站外链接、隐藏或被忽略的文件；后台读取前再次检查真实路径。PDF 页面上的嵌入脚本、附件和远程链接不由本功能执行。

### 2.2 新增无 GPUI 的 `pica-pdf`

- `pica-pdf` 负责有界读取、解析、页面几何和 CPU 光栅化，输出带白色不透明背景的 RGBA8 位图。它不依赖 GPUI、组件库、`pica-markdown` 或另一套 Markdown parser，可完全无头测试。
- 使用 hayro 0.9：纯 Rust、`forbid(unsafe_code)`、MIT/Apache-2.0，避免随应用分发 Pdfium C++ 二进制，也不引入 MuPDF 的 AGPL 许可。该版本及其渲染依赖要求 Rust 1.92，因此 workspace 的 `rust-version` 从 1.85 升至 1.92；`rust-toolchain.toml` 的 stable 会解析到满足此要求的工具链。
- 单文件编码字节、单页像素和单页边长均有上限；损坏文件或需要密码的加密文件返回结构化错误，不允许 panic。hayro 可自动读取空密码加密的文件，本期不提供密码输入界面。解析后的文档可跨线程共享，具体页的光栅化只在后台 executor 上执行。
- `pica-ui` 只把 RGBA8 转为 GPUI 需要的 premultiplied BGRA，并管理位图缓存。缓存按解码字节数和页数双向限制，旧文件版本、旧宽度或旧缩放倍率的完成结果不得覆盖新请求。

### 2.3 连续滚动与稳定锚点

- 页面按 PDF 顺序纵向排列，页宽适应窗格内容宽度（保留页间间隙与左右边距），保持每页自己的宽高比和旋转后的几何。滚轮、PgUp/PgDn 与 Home/End 都只控制获得焦点的 PDF 窗格。
- 布局是由页面尺寸、内容宽度、滚动偏移计算页偏移和可见范围的纯函数。只有可见页及前后各一页请求光栅化；其余页只保留固定尺寸占位，因此长文档不创建长文档位图。
- 宽度或缩放倍率变化时记录当前页及页内相对偏移，按新布局恢复，避免跳屏。等待新位图时可暂时缩放旧位图，不显示无限空白。
- 当前页取与视口中心相交的页面；状态栏显示“第 N / M 页”。

### 2.4 页码链接是标准 Markdown 链接

- 形式为 `[第 3 页](slides/lec3.pdf#page=3)`。`page=N` 来自 PDF Open Parameters；不增加 Markdown 语法、不写 UI regex 预处理、不改 CST，因此导出和其他 Markdown 工具仍看到普通链接。
- fragment 先 percent-decode，再按 `&` 拆分；只识别唯一的、十进制且从 1 开始的 `page=N`，忽略 `zoom` 等其他参数。重复 `page`、`page=0`、非数字或溢出值拒绝并给出理由。N 超过总页数时钳制到最后一页。
- 点击链接时，已有该 PDF 的窗格优先复用；否则使用另一窗格。单窗格时自动分屏，PDF 放在左侧、原笔记移到右侧，避免替换正在阅读的笔记。目标页滚到视口顶部（接近文件末尾时受最大滚动偏移约束）。
- “插入当前页链接”在活动的 Markdown 编辑器中插入指向另一窗格 PDF 当前页的相对路径链接，路径按 URL 规则 percent-encode，链接文字使用 PDF 文件名与页码。插入仍经统一 `Transaction(origin: User)`。

### 2.5 外围组件与文案

- 标签页、菜单和状态栏继续使用 `ShellTheme` 与 `pica_ui::components`；PDF 页面本身不是 gpui-component 的富文本视图。
- 所有新文案加入 `crates/pica-ui/locales/ui.yml` 的 `en` 与 `zh-CN`，由 ADR 0002 的扫描测试守护。底层 I/O 与 hayro 的错误细节保持英文，外层说明翻译。

## 3. 明确不做

- 笔记光标与 PDF 页码的双向自动跟随；先验证显式链接和跳转。
- PDF 文本选择、全文搜索、批注、目录和表单。
- 直接解析 `.pptx`；课件先导出为 PDF。
- 分栏拖拽属于 Issue #62，本 ADR 不顺带引入新的面板尺寸系统。

## 4. 后果与验收

- 新增核心 crate 必须加入 `scripts/check-boundaries.sh` 和架构 crate 清单；`pica-pdf` 的依赖树不得出现 GPUI 或 Markdown parser。
- `pica-pdf` 测试使用代码生成的最小 PDF，覆盖多页、异尺寸、旋转、位图内容、损坏/加密输入和资源上限。
- 链接测试覆盖中文与空格路径、percent-encoding、页码错误、额外参数、隐藏文件和站外路径；布局测试覆盖可见范围、页码钳制和宽度变化锚点。
- GPUI 集成测试覆盖文件树打开、分屏复用、点击跳页、插入链接、PDF 关闭不触发 dirty 问题；另以 Xvfb 验证浅色和深色实际渲染。
