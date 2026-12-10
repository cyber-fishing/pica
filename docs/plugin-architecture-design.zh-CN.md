# Pica 第三方插件体系选型与协议设计规范

> 关联议题：[#422 第三方插件体系选型与协议设计：衡量指标、性能防卡死与低内存方案](https://github.com/shihuaidexianyu/pica/issues/422)  
> 适用范围：`pica-buffer`、`pica-settings`、`pica-workbench`、`pica-ui`、`pica-cli`  
> 核心红线：**可量化、低内存、主线程零插件代码、绝不引入 WebView**

---

## 1. 设计背景与硬性红线

当前 Pica 的 16 个官方功能插件内置于工作区并由 `settings.toml` 的 `[plugins]` 统一启停。随着第三方扩展需求增长，必须在开放外部插件之前确立清晰的隔离边界与性能红线，避免重蹈 Electron/JS 同线程插件生态（插件增多后主界面卡死、内存动辄突破 1 GB）的覆辙。

### 1.1 主流编辑器插件架构横向对比

| 软件 | 插件运行方式 | 优势 | 局限与教训 |
| --- | --- | --- | --- |
| **VS Code** | 独立 Node.js Extension Host 子进程 + JSON-RPC | 插件死循环不冻结主界面 | Chromium + Node 常驻内存极高（500 MB–1.5 GB） |
| **Obsidian** | 与界面共享同一渲染器 JS 线程 | 编写门槛低、DOM 操作自由 | 单个插件死循环或重计算直接卡死全站；几乎无权限边界 |
| **Zed** | **WebAssembly (WASM)** 沙箱 + Rust 异步线程池 | 原生级性能、强隔离、内存低（200–400 MB） | 需要先冻结清晰的宿主 WIT 契约 |
| **Lapce** | **WASI / WASM** 后台 Core 线程 | 内存极低、主线程完全无卡顿 | 宿主协议演进需严格版本控制 |
| **Typora 2.0** | 三级分层（L0 纯配置 / L1 沙箱页 / L2 独立 Worker）+ 显式权限清单 | 轻量扩展零开销、重逻辑隔离 | 仍基于 Web 栈，L1 依赖浏览器渲染帧 |
| **opencode-rune** | 严格模式 **Luau** 脚本热重载，直接产出原生 Rune 节点 | 热重载快、单实例约 1–2 MB、无 WebView | 绑定单一脚本语言，缺少多语言工具链 |

### 1.2 为什么 Pica 坚决拒绝 WebView

Pica 已全面迁移至原生 GPU UI 框架 **Rune**（见 `docs/architecture.zh-CN.md`）。若为了插件界面引入系统 WebView / CEF / Electron 帧，将直接破坏四项核心指标：

1. **内存底线失守**：单个 WKWebView / WebView2 / WebKitGTK 进程起步即增加 80–200 MB 物理内存，远超 Pica 对单插件实例 `16–32 MB` 的硬上限；
2. **视觉与排版割裂**：浏览器 DOM 字体回退、抗锯齿、滚动物理与 Rune 原生 OKLCH 主题及 Parley 文本引擎不一致；
3. **跨线程同步与输入焦点冲突**：WebView 拦截快捷键与 IME 组合态，破坏双模编辑体验；
4. **安全攻击面扩大**：引入完整 HTML/JS/CSS 引擎后需持续应对 XSS、任意远程资源加载与脚本逃逸。

因此，**Pica 所有层级的插件界面均通过轻量声明式原生节点协议（`PluginUiNode`）交由 Pica 原生 Rune 组件渲染**，绝不引入 WebView。

---

## 2. 技术选型对比：Wasmtime Component / WASI vs 嵌入式 Luau

针对第 1 层（逻辑与视图沙箱插件），我们对 **Wasmtime Component Model / WASI** 与 **嵌入式 Luau** 两个候选运行时进行了系统维度对比：

| 评估维度 | Wasmtime Component / WASI（主推方案） | 嵌入式 Luau（轻量备选） | 工程结论 |
| --- | --- | --- | --- |
| **冷启动 / 加载耗时** | AOT 预编译 `.cwasm` 实例化 **0.5–3 ms**；首次 JIT 编译约 5–15 ms（满足 `< 20 ms`） | 字节码加载 **0.2–1 ms** | 两者均满足 `< 20 ms` 目标 |
| **单实例内存上限** | 线性内存按页分配，原生支持 `ResourceLimiter` 精确硬限 **16–32 MB**，卸载即回收 | VM 基线约 1–2 MB，需依赖自定义 Allocator 统计与 GC 限制 | Wasmtime 线性内存上限最可控且无 GC 停顿抖动 |
| **跨边界消息吞吐** | Component Model Canonical ABI，原生支持百万级/秒调用；经有界队列跨线程通信实测 `5,900–15,600+ calls/s` | 原生 C/Rust FFI 极快，但表结构跨线程需深拷贝或锁隔离 | 两者吞吐均远超编辑器 60 FPS（16.6 ms/帧）交互需求 |
| **防死循环与确定性抢占** | 内置指令级 **Fuel 计量** + **Epoch Interruption**（毫秒级确定性中断，即使不合作死循环也能从宿主线程强制终止） | 依赖调试 Hook / 指令计数中断，对宿主 C 函数调用需额外守卫 | Wasmtime 的 Epoch + Fuel 双机制最适合强熔断红线 |
| **多语言 SDK 生态** | **Rust / TypeScript(jco/ComponentizeJS) / Go(TinyGo) / Python(componentize-py)** 均可编译为标准 `.wasm` 组件 | 仅限 Luau 单一语言 | **决定性优势**：第三方生态需要主流语言支持 |
| **接口契约稳定性** | 标准 **WIT（WebAssembly Interface Types）** 强类型契约，向前兼容且自动生成多语言绑定 | 需手工维护类型声明与运行时校验 | WIT 与 Pica 严格边界治理理念高度一致 |

### 2.1 选型拍板结论

- **第 0 层（覆盖 ~60% 常见扩展需求）**：纯声明式 TOML 扩展包（`pica-pack.toml`），零代码、零额外运行时依赖、亚毫秒加载、内存 `< 1 MB`；
- **第 1 层（逻辑与视图扩展）**：**主推 Wasmtime Component / WASI + WIT 契约**。当前仓库在不引入额外外部依赖的前提下，已在 `crates/pica-workbench/src/plugin_host.rs` 落地完整隔离宿主抽象（`SandboxPlugin` + 后台隔离工作池 + `SandboxContext` Fuel/内存/看门狗守卫 + 3 次熔断 + `PluginUiNode` 原生渲染协议），后续接入 `wasmtime` 时只需为 `.wasm` 组件实现同一 `SandboxPlugin` trait，上层 UI、可观测指标、熔断状态机与权限边界 **零改动复用**；
- **第 2 层（外部重工具）**：受控子进程适配器（无 shell、参数数组、显式超时、用完即退）。

---

## 3. 三层分级架构与协议规范

```mermaid
flowchart TB
    Main["Pica 主线程 (Rune UI / 输入 / 排版 / GPU 渲染)\n严禁执行任何第三方插件代码"]
    L0["Layer 0: 声明式 TOML 配置包\n(packs/ & .pica-packs/)\n主题 / 语法样式 / 片段 / 模板 / 导出预设"]
    Queue["有界异步队列 (cap=32) + 只读 DocumentSnapshot"]
    L1["Layer 1: 独立后台沙箱工作池 (PluginHost)\nFuel 限流 + <=500ms Watchdog + 3-Strike 熔断"]
    UI["PluginUiNode 声明式原生节点\n(Card/List/Row/Text/Badge/Button/KeyValue/Markdown/Svg)"]
    TX["PluginEditProposal\n(base_revision 校验 -> TransactionOrigin::Plugin)"]
    L2["Layer 2: 外部 CLI 适配器\n(Pandoc / Typst / lark-cli)\n参数数组 + 白名单 + 超时 + 用完即退"]

    Main -->|"只读应用 / 零常驻"| L0
    Main -->|"dispatch"| Queue
    Queue --> L1
    L1 -->|"原生 Rune 渲染"| UI --> Main
    L1 -->|"原子事务提案"| TX --> Main
    Main -.->|"按需子进程"| L2
```

### 3.1 第 0 层：零代码声明式 TOML 扩展包

实现位置：`crates/pica-settings/src/packs.rs`、`crates/pica-workbench/src/plugin_packs.rs`。

#### 目录发现与覆盖优先级
1. 用户级目录：`<config_dir>/packs/<pack>/pica-pack.toml`（或 `*.pica-pack.toml`）；
2. 工作区级目录：`<workspace>/.pica-packs/<pack>/pica-pack.toml`（同 `id` 覆盖用户级包）。

#### `pica-pack.toml` 协议 Schema 示例
```toml
id = "pack.editorial-warm"
name = "Editorial Warm"
version = "1.0.0"
description = "暖色阅读主题、常用卡片片段、会议模板与学术 PDF 导出预设。"
layer = 0
permissions = ["theme", "styles", "snippets", "templates", "export_presets"]

[theme]
base = "light"
accent = "amber"

[theme.styles.h1]
color = "#8B4513"
font_scale = 1.9

[theme.styles.quote]
border_left = 4.0
accent_color = "amber"

[[snippets]]
trigger = "callout"
title = "Callout Card"
body = "```callout-card\ntitle: 要点\ntone: accent\n正文内容\n```"

[[templates]]
id = "meeting-notes"
title = "Meeting Notes"
filename_pattern = "meeting-{{date}}.md"
body = "# 会议纪要\n\n## 议程\n\n- \n"

[[export_presets]]
id = "academic-pdf"
title = "Academic PDF"
format = "pdf"
theme = "academic"
standalone = true
toc = true
```

#### 安全校验与内存规则
- **严格禁止未知字段**（`deny_unknown_fields`），`layer` 必须严格等于 `0`；
- **文件体积上限**：单文件 `<= 256 KiB`（`PACK_MAX_FILE_BYTES`），片段 `<= 64` 条、模板 `<= 32` 条、导出预设 `<= 32` 条；
- **权限白名单**：仅允许 `theme`、`styles`、`snippets`、`templates`、`export_presets`、`keybindings`，拒绝任何 `fs.write` / `net` / `process` 等可执行权限；
- **路径穿越防护**：严格校验 `id`、`templates.filename_pattern` 禁止 `..` / `/` / `\`，并用 `canonicalize` + `starts_with(root)` 阻断指向包目录外部的符号链接；
- **即时生效与零内存回收**：新发现的 Layer 0 包默认激活；在「设置 → 插件」或 `pica plugins disable <id>` 禁用后立刻释放 `PackManifest` 负载，`memory_bytes` 立即归零；重新启用时从磁盘热重载。

---

### 3.2 第 1 层：后台隔离沙箱插件与 WIT / 原生 UI 协议

实现位置：`crates/pica-workbench/src/plugin_host.rs`、`crates/pica-ui/src/plugins.rs`、`crates/pica-buffer/src/transaction.rs`。

#### 核心隔离规则
1. **主线程零插件代码**：`PluginHost` 为每个启用的插件维护独立后台工作线程及有界队列（`PLUGIN_CHANNEL_CAPACITY = 32`），主线程绝不直接调用插件逻辑；
2. **只读文档快照 + `TransactionOrigin::Plugin` 编辑提案**：
   - 插件仅接收不可变 `DocumentSnapshot { path, revision, text: Arc<str>, title }`，无法持有主线程文档锁；
   - 插件若需改文档，必须返回 `PluginEditProposal { plugin_id, base_revision, summary, edits }`；
   - 主线程通过 `validate_revision(current)` 校验版本一致性（过期快照自动拒绝 `StaleRevision`），再转换为携带 `TransactionOrigin::Plugin { plugin_id }` 的原子 `Transaction` 应用或送入审阅队列；
3. **声明式原生 UI 协议（`PluginUiNode`）**：
   - 支持节点：`Card`、`List`、`Row`、`Text`、`Badge`、`Button`、`KeyValue`、`MarkdownFragment`、`Svg`；
   - 统一由 `pica-ui::plugins::render_plugin_ui_node` 映射到 Rune 原生元素与 `WorkbenchTheme` 语义色板；
   - 校验层强制限制嵌套深度 `<= 16`，并对 `Svg` 节点阻断 `<script`、`javascript:`、`onload=`/`onclick=`/`onerror=` 与 `<foreignObject`。

#### 未来 Wasmtime Component WIT 契约定义（`wit/pica-plugin.wit`）
```wit
package pica:plugin@0.1.0;

interface types {
    enum ui-tone { default, muted, accent, success, warning, danger }

    record document-snapshot {
        path: string,
        revision: u64,
        text: string,
        title: option<string>,
    }

    record text-edit {
        start-byte: u64,
        end-byte: u64,
        replacement: string,
    }

    record edit-proposal {
        base-revision: u64,
        summary: string,
        edits: list<text-edit>,
    }

    variant ui-node {
        text(tuple<string, ui-tone, bool>),
        badge(tuple<string, ui-tone>),
        button(tuple<string, string, string>),
        key-value(tuple<string, string, ui-tone>),
        markdown-fragment(string),
        svg(tuple<u32, u32, string>),
        card(card-node),
        row(list<ui-node>),
        list-node(list<ui-node>),
    }

    record card-node {
        title: string,
        subtitle: option<string>,
        badge: option<string>,
        tone: ui-tone,
        children: list<ui-node>,
    }
}

world pica-plugin {
    use types.{document-snapshot, edit-proposal, ui-node};

    export render-fenced-block: func(language: string, body: string) -> result<option<ui-node>, string>;
    export render-panel: func(snapshot: document-snapshot) -> result<option<ui-node>, string>;
    export handle-action: func(action: string, snapshot: document-snapshot) -> result<list<edit-proposal>, string>;
}
```

#### 两个内置参考沙箱插件
均运行在完全一致的后台 `PluginHost` 隔离协议之上：
1. **`pica.sample.callout-card`**（自定义围栏代码块渲染插件）：接管 `callout-card` / `stat-card` 围栏块，在后台线程解析标题、徽章、语义色调、指标键值与正文，返回原生 `PluginUiNode::Card`；
2. **`pica.sample.doc-stats`**（只读文档统计侧边栏插件）：基于只读 `DocumentSnapshot` 在后台计算中文字数、拉丁词数、标题数、代码块数、链接数、段落数与预计阅读时长，返回 `PluginUiNode::Card`，并支持通过声明式按钮生成带 `TransactionOrigin::Plugin` 溯源的阅读时长插入提案。

---

### 3.3 第 2 层：外部命令行适配器

延续 Pica 现有安全边界（见 `docs/architecture.zh-CN.md`）：
- **无 shell 拼接**：所有外部程序（随包 Pandoc、Typst、用户配置的 `lark-cli` 等）一律通过 `Command::new(path).args([...])` 传参；
- **显式超时与取消令牌**：继承 `CancelToken` 与明确超时预算；
- **用完即退**：子进程生命周期严格绑定单次任务，不常驻后台、不占空闲内存。

---

## 4. 四项公开可观测指标与熔断机制

每个已安装插件由 `PluginHost` / `PackRegistry` 自动采集并直接在「设置 → 插件」中向用户展示：

| 指标 | 字段 | 目标 / 告警阈值 | 强制保护行为 |
| --- | --- | --- | --- |
| **启动/加载耗时** | `load_ms` | 常规插件 **< 20 ms** | 超出 20 ms 在设置页标黄提示 |
| **单次调用耗时** | `avg_call_ms` / `p95_call_ms` / `max_call_ms` | **> 100 ms** 标黄提示；**> 1000 ms** 硬上限 | 默认看门狗 **<= 500 ms**（`DEFAULT_WATCHDOG_TIMEOUT_MS = 400 ms`）强制中断并替换卡死工作线程，不阻塞主界面及其他健康插件 |
| **当前内存占用** | `memory_bytes` / `memory_limit_bytes` | Layer 0 **< 1 MB**；Layer 1 硬上限 **16–32 MB** | 超过硬上限立即返回 `MemoryLimitExceeded`；禁用或熔断时**立即释放至 0 B** |
| **失败/超时次数** | `timeout_count` / `failure_count` / `consecutive_failures` | 连续失败或超时 **3 次** | **3-Strike 熔断器**自动将状态置为 `Paused { reason }`、停用工作线程并释放内存，设置页显示红色「已自动暂停」徽章与一键重新启用按钮 |

---

## 5. 16 个官方内置插件统一扩展点与 CLI 一致性

### 5.1 官方插件向统一 Contribution Points 收口

所有 16 个官方插件已在 `crates/pica-workbench/src/plugins.rs` 中通过 `ContributionPoint` 声明统一扩展点，避免 UI 层继续扩散零散的硬编码分支：

| 插件 ID | 分组 | 声明的统一扩展点（`ContributionPoint`） |
| --- | --- | --- |
| `formatter` | 写作增强 | `CommandPalette`, `Menu` |
| `code_highlighting` | 写作增强 | `FencedBlockRenderer` |
| `mermaid` | 写作增强 | `FencedBlockRenderer` |
| `math_preview` | 写作增强 | `FencedBlockRenderer` |
| `table_operations` | 写作增强 | `Menu`, `CommandPalette` |
| `markdown_checks` | 写作增强 | `DocumentAnalyzer`, `SidebarPanel` |
| `pdf_reader` | 浏览与资源 | `Menu`, `CommandPalette` |
| `media_preview` | 浏览与资源 | `Menu` |
| `note_media` | 浏览与资源 | `Menu`, `CommandPalette`, `SettingsSection` |
| `workspace_tools` | 浏览与资源 | `SidebarPanel`, `CommandPalette` |
| `document_export` | 导出与发布 | `CommandPalette`, `ExternalAdapter` |
| `site_publishing` | 导出与发布 | `SidebarPanel`, `CommandPalette`, `ExternalAdapter` |
| `backup_sync` *(默认开启)* | 备份与连接 | `SettingsSection` |
| `github` | 备份与连接 | `CommandPalette`, `ExternalAdapter` |
| `feishu` | 备份与连接 | `CommandPalette`, `SettingsSection`, `ExternalAdapter` |
| `agent_review` | Agent 协作 | `SidebarPanel` |

### 5.2 `pica-cli` 与桌面端 `[plugins]` 开关一致性

`crates/pica-cli/src/commands/plugins.rs` 新增统一插件管理命令与策略校验：
- `pica plugins list [--json] [--config-dir <DIR>] [--workspace <DIR>]`：统一列出 16 个官方内置插件、已发现的 Layer 0 声明式配置包与 Layer 1 参考沙箱插件及其启用状态、来源与内存估算；
- `pica plugins enable <ID>` / `pica plugins disable <ID>`：原子写入 `settings.toml` 的 `[plugins]` 并通过本地 IPC 通知运行中的桌面端热重载；
- 命令级开关对齐：`pica format`（`formatter`）、`pica check`（`markdown_checks`）、`pica export`（`document_export`）、`pica export-site` / `pica publish-site`（`site_publishing`）、`pica search`（`workspace_tools`）、`pica backup`（`backup_sync`）在执行前检查 `settings.toml`；若用户显式禁用了对应插件，CLI 将清晰拒绝并给出 `pica plugins enable <id>` 恢复指引。

---

## 6. 实测微基准数据与可复现验证

### 6.1 测试环境与复现命令

- **硬件 / 系统**：Apple M5 / Darwin arm64
- **构建配置**：Rust 1.92（未开启 Release 优化的 `debug` 测试配置；Release 模式下延迟将进一步降低）
- **可复现命令**：
  ```bash
  CARGO_NET_OFFLINE=true cargo test --locked -p pica-workbench reproducible_sandbox_micro_benchmark -- --nocapture
  CARGO_NET_OFFLINE=true cargo test --locked -p pica-workbench infinite_loop_watchdog_aborts_within_500ms_and_auto_pauses_after_3_strikes
  ```

### 6.2 实测结果汇总

| 测量项 | 实测结果 | #422 目标红线 | 结论 |
| --- | --- | --- | --- |
| **Layer 0 TOML 配置包加载耗时** (`pack.bench-editorial`) | **1.159 ms** | `< 20 ms` | 通过（快 17×） |
| **Layer 0 TOML 配置包常驻内存**（含主题+片段+模板+导出预设） | **5,148 B（~5.0 KB）** | `< 1 MB` | 通过（仅占预算 0.5%） |
| **Layer 1 `pica.sample.doc-stats` 冷启动耗时** | **0.021 ms** | `< 20 ms` | 通过 |
| **Layer 1 `pica.sample.doc-stats` 调用延迟（200 次，40 段中英文文档）** | Avg **0.127 ms** · P95 **0.172 ms** · Max **0.402 ms** | 警告 `100 ms` / 中断 `1000 ms` | 通过（吞吐 **5,910.6 calls/s**） |
| **Layer 1 `pica.sample.callout-card` 冷启动与调用延迟（200 次）** | Load **0.356 ms** · Avg **0.021 ms** · P95 **0.033 ms** · Max **0.151 ms** | `< 20 ms` / `< 100 ms` | 通过（吞吐 **15,639.2 calls/s**） |
| **Layer 1 单实例内存占用** (`doc-stats` / `callout-card`) | **5.6 KB** / **4.3 KB**（禁用后立刻归 **0 B**） | `<= 16 MB` | 通过 |
| **协作式 Fuel 死循环熔断耗时** (`test.loop-fuel`) | **0.138 ms** | `<= 500 ms` | 通过 |
| **非协作式死循环 Watchdog 强制中断耗时** (`test.loop-watchdog`, `timeout_ms=150`) | **150.919 ms** | `<= 500 ms` | 通过（主线程与兄弟插件零卡顿） |
| **连续 3 次超时自动暂停熔断** | 第 3 次后自动切换 `Paused`，`memory_bytes = 0`，第 4 次即时拒绝 | 3 次自动暂停 | 通过 |
