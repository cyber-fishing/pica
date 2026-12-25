# 排版引擎、自定义语法与插件

Pica 的可定制能力建立在「**不破坏排版安全、不拖慢启动、不引入浏览器内核**」三条约束之上。

<PicaShot
  light="/images/studio-light.png"
  dark="/images/studio-dark.png"
  alt="Syntax Studio 浅色界面"
  alt-dark="Syntax Studio 深色界面"
/>

---

## 统一排版引擎（`DocumentStyleSheet`）

所有字号、行高、字距、段间距、标题缩放、代码块盒模型与页边距都由单一排版求解器 `DocumentStyleSheet` 统一计算：

- **防重叠安全边界**：无论把某级标题或行内标签倍率调到多大，引擎都会自动重算最小安全行高与左右边距余量，由 `layout_audit` 永久守卫零重叠。
- **响应式阅读列**：设置中的「最大行宽」与「页边距」在大屏下提供舒适阅读留白；当窗口变窄或打开右侧分屏预览时，页边距自动收拢让渡给正文，避免文字被挤成窄条。
- **两套字体上限**：在 **设置 → 排版** 中可分别指定正文无衬线字体栈与代码等宽字体栈，并内置 CJK 全角标点保护，避免中英混排时标点退回西文字体。

---

## Syntax Studio 与自定义语法（`.pica-syntax.toml`）

通过 **设置 → 自定义语法 → 打开语法工作台**，可使用模块化四组积木表单（排版 / 容器 / 交互与布局 / 触发与语法）进行单元素实时预览微调，并通过顶部「打开配置文件」快捷入口直接编辑 `settings.toml` 或工作区 `.pica-syntax.toml`：

- **内置语法微调**（全局 `settings.toml`）：针对内置 Markdown 元素（H1–H6、正文、引用、Callout、代码块、表格、公式、加粗、高亮等）与内置 `:::fold` / `:::proof` 规则微调字号倍率、行高、字重、边距与配色，并支持一键恢复默认及对照真实样本文档实时预览。
- **自定义行内规则、`.pica-lang.toml` 编译器与 `TypesetDocument` IR**：支持在全局或工作区 `.pica-syntax.toml` / `.pica-lang.toml` 中声明行内标记与围栏块，内置六项编译期静态检查、受控 `override_core` 覆写与冲突检测；统一平台无关 `TypesetDocument` IR 支持安全降级至 Pandoc JSON AST 与 Typst。
- **CLI 同步**：支持 `pica style` 读取、导出与热重载样式配置。

---

## 6 个官方内置插件

核心写作与阅读能力（格式化、代码高亮、Mermaid、公式、表格、Markdown 检查、PDF 阅读、媒体预览、笔记媒体、工作区工具、单篇导出、统一行内审阅）均已内建常开。打开 **设置 → 插件**，可按需热启停以下 6 个可选/外部集成插件，并查看 `plugin_doctor` 健康体检（命令行：`pica plugins doctor --json`）：

- `backup_sync`（本地备份与同步）、`github`（账号）与 `github_manager`（GitHub 管理中心）默认开启；
- `site_publishing`（静态站点发布）、`feishu`（飞书同步）与 `ai_prompts`（AI 发布模板与提示词）默认关闭，可随时一键开关。

---

## 第三方扩展：零浏览器沙箱插件体系

Pica 的外部扩展分为两层，均基于单一契约 `plugin-contract.json` 生成：

| 层级 | 格式 | 运行方式 | 典型用途 |
|---|---|---|---|
| **Layer 0 声明式包** | `pica-pack.toml` / `action.toml` | 零脚本执行，纯数据加载 | 片段模板、AI 提示词模板、导出预设 |
| **Layer 1 沙箱脚本插件** | JS / TS（纯 Rust `rune-psychoscript` 引擎） | **休眠优先**：冷启动 0 VM，空闲自动回收 | 自定义面板（`@rune/ui` 原生渲染）、自动化编辑与外部服务集成 |

安全与稳定性红线：
- **单事务原子撤销**：插件脚本通过 `__pica` 原语写入文档时包在单一事务内，异常自动全量回滚，成功后用户可一键 `⌘Z` 撤销。
- **三态高危权限 SHA-256 审批**：涉及网络、目录、命令、密钥或 `diagnostics.register` 的高危能力必须通过带内容哈希与 `450ms` 冷静期的审批弹窗（`DecisionCard` + `SettleGuard`），提供 **拒绝 / 允许一次 / 始终允许** 三种选择；插件文件变动后需重新审批。
- **零明文密钥代理**：密钥通过 <code v-pre>{{secret:name}}</code> 占位注入，脚本无法读取明文。
- **3-Strike 熔断**：单次调用超限或连续三次超时/失败自动暂停该插件并在设置页显式提示，可随时检查指标并恢复。
