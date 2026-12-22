# Pica 官方插件与第三方插件体系设计

> 基线：2026-12-11（`main` 的 `a2e5b4e`）。第三方插件架构演进跟踪于 [#422](https://github.com/cyber-fishing/pica/issues/422)。

---

## 第一部分：当前已落地的 17 个官方内置插件

### 1. 注册位置与默认策略
所有官方插件在无 UI 依赖的 `crates/pica-workbench/src/plugins.rs`（`OFFICIAL_PLUGINS`）集中声明，配置持久化在 `settings.toml` 的 `[plugins]` 下：

- **默认开启（3 个）**：`backup_sync`（嵌入式本地/S3/WebDAV 内容寻址去重备份，直接呈现在「设置 → 备份与同步」）、`github`（账号入口）与 `github_manager`（GitHub 管理中心，依赖账号入口）。用户已明确开关过的插件保持原选择。
- **默认关闭（14 个）**：由用户在「设置 → 官方插件」按需一键启停，停用时 `PluginTransition`（`crates/pica-ui/src/plugins.rs`）立即回收对应缓存、关闭专属页面并停止媒体播放器，无需重启软件。

### 2. 17 个官方插件分组清单

| 分组 | 插件 ID | 职责 |
| --- | --- | --- |
| **写作增强** | `formatter` | 基于同一 CST 的无损文档格式化（`Shift+Alt+F`） |
| | `code_highlighting` | 围栏代码块后台语法高亮 |
| | `mermaid` | 原生 GPU 矢量 Mermaid 流程图渲染与缩放 |
| | `math_preview` | RaTeX 行内/块级数学公式渲染、自动编号与实时悬浮预览 |
| | `table_operations` | 2D GFM 表格行列增删与对齐操作菜单 |
| | `markdown_checks` | 工作区 Markdown 诊断波浪线、问题页与 QuickFix |
| **浏览与资源** | `pdf_reader` | 纯 Rust `hayro` 只读 PDF 分屏阅读与 `#page=N` 跳转 |
| | `media_preview` | 独立图片缩放与音视频播放标签页 |
| | `note_media` | 笔记内插图/音视频、媒体库收纳与孤立清理工具 |
| | `workspace_tools` | 跨文件全文搜索、大纲面板与工作区维护工具 |
| **导出与发布** | `document_export` | 桌面多格式单篇导出面板（含随包 Pandoc/Typst 与便携 Markdown） |
| | `site_publishing` | 静态站点构建、本地预览、发布范围隐藏与内部 Git / GitHub 文档站发布 |
| **备份与外部连接** | `backup_sync` *(默认开启)* | `pica-sync` 内容寻址本地/S3/WebDAV 备份与定时快照 |
| | `github` *(默认开启)* | GitHub 设备码登录、仓库创建与发布凭据桥 |
| | `github_manager` *(默认开启)* | GitHub 管理中心：备份笔记、仓库文件与已发布站点 |
| | `feishu` | 飞书原生 `.md` 与在线 Docx 双向三方合并同步 |
| **Agent 协作** | `agent_review` | Agent 审阅中心与提案队列界面 |

### 3. 待还清的内部插件债务（归入 `#422`）
- 当前 `pica-ui` 部分视图仍直接持有插件状态并手写 `if plugin_enabled(...)` 分支，后续应收口到统一的能力注册插槽；
- 当前 `pica-cli` 尚未统一读取 `[plugins]` 开关，后续应使 CLI 与桌面行为保持一致。

---

## 第二部分：下一代第三方插件体系设计（[#422](https://github.com/cyber-fishing/pica/issues/422)）

> 完整选型对比、WIT/原生 UI 协议规范、实测微基准与三层架构实现细节请见 [plugin-architecture-design.zh-CN.md](./plugin-architecture-design.zh-CN.md)。

调研 VS Code、Obsidian、Zed、Lapce、Typora 2.0 与 `opencode-rune` 的实践后，Pica 第三方插件体系明确以**「可量化、低内存、绝不卡死主线程、绝不引入 WebView」**为核心红线。

### 1. 插件的 4 项公开衡量指标
每个已安装插件由 Pica 运行时自动采集并在「设置 → 插件」中向用户展示：
1. **启动/加载耗时（ms）**：常规插件目标 `< 20 ms`；
2. **单次调用耗时（P95 / Max）**：超过 `100 ms` 标黄警告，超过 `1000 ms` 强制超时中断；
3. **当前内存占用（MB）**：独立实例计费并受硬上限约束；
4. **失败与超时次数**：连续超时或崩溃 3 次自动暂停插件并提示用户，绝不拖垮主程序。

### 2. 防止阻塞主线程的隔离机制
- **主线程零第三方代码**：主线程只做输入响应、排版与 Rune GPU 绘制；
- **后台隔离工作池**：所有插件运行在独立后台线程池（或按需子进程），通过有界异步消息队列与主线程通信；
- **只读快照 + 原子事务提案**：插件无法持有文档锁，仅读取特定 revision 的只读文本/CST 快照，写操作提交 `TransactionOrigin::Plugin` 提案经主线程校验版本后应用；
- **执行限流与超时熔断**：通过 WASM Fuel（指令计数）或时间看门狗，在规定毫秒内强行终止死循环插件。

### 3. 三层分级技术选型与协议
| 层级 | 形式 | 适用场景 | 内存与性能特征 |
| --- | --- | --- | --- |
| **第 0 层：纯配置包** | TOML / JSON（零代码） | 配色主题、自定义语法样式、快捷片段、文档模板、快捷键、导出预设 | 运行时额外内存几乎为 **0**，加载 `< 1 ms` |
| **第 1 层：沙箱逻辑与视图插件** | **WebAssembly Component / WASI**（WIT 宿主接口；选型原型阶段同步对比嵌入式 Luau） | 自定义围栏块渲染、侧边栏统计/工具面板、自定义 Lint、AI/工作流扩展 | 单实例内存硬上限 `16–32 MB`、空闲可卸载、支持多语言编写；**界面仅返回声明式原生结构描述（卡片/列表/表单/SVG），由 Pica 原生 Rune 渲染，绝不使用 WebView** |
| **第 2 层：外部命令行适配器** | 受控子进程（参数数组 + 权限白名单 + 超时） | 对接已有外部工具（转换器、同步 CLI 等） | 按需启动、用完即退、零常驻内存 |
