# Pica 托管资源、统一链接与优雅降级设计提案

> **状态：Proposed / 待验证，未成为实施契约。**
>
> 本文纳入一套候选方案，供后续原型、兼容性测试和安全评审验证。合入本文不代表相关能力已经实现，也不表示本文中的格式、URI、模块名或远端服务设计已经冻结。在提案转为 Accepted 前，现有架构文档中的不变量与模块边界保持不变；如验证结果要求修改这些契约，必须先更新对应架构文档。

> **落地说明（2026-11-26，Issue #102）**：本文中**工作区范围**的一部分已按各自的架构文档实现，不改变本文其余部分的 Proposed 状态：图片/音频/视频统一导入（`pica-workspace::AssetStore`，内容寻址 `pica-<hash>.<ext>`、流式哈希复制、按类型预算、原子写入）与“便携目录”导出（`pica-export::OutputLayout::PortableDirectory`，在 Pandoc JSON AST 上物化并改写 URL）。全局 CAS、`pica://asset`、Remote Provider、PicaPack 仍未实现，也不默认接受。

- **涉及里程碑**：M3（统一导出、Headless MCP）、M4（异步资源渲染）、M5（协作、审阅与产品化）。
- **涉及能力**：本地内容寻址资源库、图床/远端 Provider、`pica://asset`、图片与音视频、可交互代码的静态降级、Git 发布、Pandoc 导出、可选自包含交换包。
- **不在本文中决定**：具体 CRDT 实现、远端图床服务商、账户与计费体系、代码执行引擎、私有归档格式的最终二进制布局。

## 1. 背景与目标

Pica 文档需要引用图片，并希望进一步支持音频、视频和简单的交互代码。若所有二进制内容都作为普通文件放入 Git 工作区，会带来仓库膨胀、跨设备同步成本和协作历史膨胀；若只记录第三方图床 URL，又会让本地离线可用性、资源寿命和隐私依赖外部服务。

本提案将**资源身份、资源位置和资源展示方式**分离：

1. Markdown 原文保存稳定、与本地绝对路径无关的资源标识；
2. 图片、音频、视频及其他附件的真实字节由 Pica 管理，而非默认写入用户文档目录；
3. 本地渲染优先读取 Pica 资源库，远端上传是显式、可选的发布或同步行为；
4. Git 继续承担文本历史、检查点和异步审阅，不承担实时协作，也不再被假定为完整的媒体备份；
5. 实时协作协议只引用资源身份，资源字节独立去重同步；
6. 导出时不修改原始 Markdown，而是在既有 CST → Pandoc JSON AST 管线中完成资源物化、链接规范化和目标格式降级；
7. 对不使用 Pica 的读者，至少保证文档正文可读；需要外部直接看图时，必须提供公网 HTTPS 镜像或发布期链接改写。

### 1.1 非目标

- 不自研 Git 的替代品作为版本仓库；
- 不在本提案中自研 CRDT、压缩、加密或归档算法；
- 不引入第二套 Markdown 解析器，也不使用正则预处理资源链接；
- 不要求普通图片进入 Git LFS，也不排斥已有工作区继续使用相对路径、Git LFS 或第三方图床；
- 不允许文档打开时自动执行交互代码；
- 不承诺自定义 URI 在非 Pica 阅读器中一定显示为可点击链接或图片。

## 2. 核心模型

```text
本地用户 / 远端协作者 / AI Agent
                │
                ▼
       Markdown Transaction / ChangeSet
          仅携带 AssetId 或资源 URL
                │
        ┌───────┴────────┐
        ▼                ▼
  DocumentSession     AssetResolver
  Rope + CST          ├─ LocalAssetStore
        │             ├─ Peer Provider
        │             ├─ Remote Asset Provider
        │             └─ Portable Package Provider
        ▼                │
 本地 / 远端渲染 ◀───────┘
        │
        ▼
 CST → Pandoc JSON AST
 资源物化 + URL 规范化 + 目标格式降级
```

核心职责划分：

- **`AssetId`**：由资源字节内容决定的全局身份；
- **`AssetStore`**：负责本地内容寻址存储、校验、元数据、暂存与回收；
- **`AssetResolver`**：按本地、协作者、远端 Provider、交换包的顺序解析同一资源身份；
- **`AssetProvider`**：可选的远端图床、Pica 服务、CDN 或 peer 传输实现；
- **Git**：保存 Markdown、文本检查点与审阅历史；不隐式保存 Pica 全局资源库；
- **协作层**：文本操作与资源字节分平面同步，允许文本先到、资源后到；
- **导出层**：将 Pica 资源引用转换为目标格式可消费的标准 AST 节点和本地资源路径。

## 3. 模块边界（候选）

建议后续原型以独立的纯 Rust `pica-assets` crate 承载资源协议与本地存储，保持零 GPUI 依赖：

```text
pica-assets
├─ AssetId / AssetDescriptor
├─ LocalAssetStore（原子写入、校验、元数据）
├─ AssetResolver / AssetProvider
├─ Ingest / Quarantine / Garbage Collection
└─ Publish / Export 所需的资源物化接口
```

依赖与边界要求：

- `pica-markdown` 仍只负责无损 CST 与语义节点，**不执行文件 I/O 或网络请求**；
- `pica-editor` 只提交普通事务或协作操作，不直接复制媒体文件；
- `pica-workspace` 负责工作区授权边界与资源引用索引，不假定全局 CAS 位于工作区内部；
- `pica-export` 通过 `AssetResolver` 获取资源，禁止用正则扫描或替换 Markdown；
- `pica-ui` 只消费异步资源状态，不在 `prepaint` / `paint` 中做网络、哈希或解码；
- `pica-mcp` 如需资源导入或发布工具，必须复用同一权限、审阅和来源标记模型；
- 具体 crate 名称及依赖方向需在原型阶段复核，合入提案不代表立即新增 crate。

## 4. 资源身份与 URL

### 4.1 内容身份

候选规范形式：

```text
AssetId = sha256:<64 位小写十六进制内容哈希>
```

`AssetDescriptor` 至少包含：

```text
id: AssetId
byte_len: u64
mime: 经内容检测与解码器验证后的 MIME
media_kind: image | audio | video | binary
original_name: 可选，仅用于展示
pixel_size / duration: 可选，按媒体类型安全解析
```

约束：

- 哈希覆盖完整原始字节，而不是文件名、路径或压缩后的展示副本；
- 文件名、MIME、宽高和时长都不是资源身份；
- 不从 Markdown 中的查询参数信任 MIME 或权限信息；
- 本提案先固定候选 SHA-256 语义以简化验证；是否支持可扩展哈希算法留待格式版本评审；
- 展示缩略图、转码视频等派生物必须指向原资源 `AssetId`，不能悄悄替换原字节身份。

### 4.2 私有规范链接

候选形式：

```text
pica://asset/sha256/<64 位小写十六进制哈希>
```

示例：

```markdown
![封面](pica://asset/sha256/9c76...)
[会议录音](pica://asset/sha256/18af...)
[产品演示](pica://asset/sha256/a10e...)
```

其中 authority 固定为 `asset`，与 MCP 已规划的 `pica://workspace/...`、`pica://doc/...` 命名空间分离。

URL 中不得包含：

- 本地绝对路径；
- 账户令牌、签名参数或隐私元数据；
- 必须联网才能获得的资源身份；
- 会随工作区移动而失效的路径。

### 4.3 公网镜像链接

需要非 Pica 阅读器直接渲染时，可使用由受信任 Provider 配置识别的内容寻址 HTTPS URL：

```markdown
![封面](https://assets.pica.example/sha256/9c76...)
```

Pica 从**已配置且受信任的 Provider** 中建立 HTTPS URL ↔ `AssetId` 映射：

- 本地已有资源时直接读取 CAS，不发起网络请求；
- 本地缺失时才按隐私策略决定是否下载；
- 不得把任意形似 Pica 资源路径的第三方 URL 自动当成可信本地映射；
- 私有资源的访问凭据存放在 Provider 会话或系统凭据存储中，不写入 Markdown。

### 4.4 两种外部降级等级

| 等级 | `pica://asset` | 公网内容寻址 HTTPS |
| --- | --- | --- |
| Markdown 语法保持可解析 | 是 | 是 |
| 正文、alt 或链接文本仍可读 | 目标保证，需兼容性测试 | 是 |
| 非 Pica 工具直接显示媒体 | 不保证，通常失败或被过滤 | 资源已发布且可访问时可以 |
| Pica 离线本地解析 | 本地 blob 存在时可以 | 本地 blob 存在时可以 |
| 隐私与公开传播风险 | 较低，但协作仍需显式同步 | 需要显式发布与访问控制 |

**“可读降级”不得被验收为“可见降级”。** 自定义 scheme 只承诺原文合法与内容可读；若产品要求 GitHub 等外部平台直接看图，必须使用公网镜像或发布期转换。

## 5. Markdown 表达与交互 Island

### 5.1 图片、音频和视频

> **状态说明（2026-11-26）**：本节的音频/视频表达已被 [ADR 0004](adr/0004-media-embeds.zh-CN.md) 取代并冻结为：`![说明](路径)` 是 embed，种类由内容探测决定，`[说明](路径)` 保持普通链接；不再使用下文“`[名称](url)` 渲染播放器”的候选方案，也不依赖 `media_kind`。`pica://asset` 等托管资源仍是提案。以下为原候选文本，保留作背景。


基础表达尽量复用标准 Markdown：

- 图片使用 `![alt](url)`，Pica 渲染图片 Island；
- 音频、视频使用 `[名称](url)`，Pica 根据经过验证的 `media_kind` 和上下文渲染播放器；
- 非 Pica 工具至少保留 alt、标题或链接文本；
- 若 URL 宣称的展示角色与资源真实 MIME 冲突，Pica 降级为普通链接并产生非级联诊断，不尝试强制解码。

后续若确需控制播放、轨道、封面等能力，应通过独立语法提案扩展 CST，并同时定义普通 Markdown 阅读器中的静态表现；不得把无法降级的私有 HTML 字符串直接塞进正文。

### 5.2 可交互代码

候选形式复用 fenced code block 的 info string：

````markdown
```python pica-interactive
print("hello")
```
````

- `python` 仍是主要语言标识，`pica-interactive` 是 Pica 识别 Capability；
- 非 Pica 工具显示静态代码块；
- Pica 只有在工作区受信任且用户显式运行后，才创建沙箱执行任务；
- 导出使用静态 `CodeBlock`，可附带用户明确选择保存的输出快照；
- 网络、文件系统、进程数、内存、CPU 时间和执行时长默认全部受限；
- 代码执行引擎、权限模型和输出格式需要独立安全设计，本文不冻结其实现。

## 6. 拖入、粘贴与事务集成

```text
拖入 / 粘贴资源
  → 后台计算哈希并验证大小、MIME、解码限制
  → 写入暂存区
  → 原子移入 LocalAssetStore
  → 通过 Transaction / ChangeSet 插入资源链接
  → 本地立即可解析
  → 按显式策略上传或提供给协作者
```

编辑一致性要求：

1. 拖放开始时记录目标 `Anchor`，异步准备完成后按当前文本重新定位，不使用过期裸 `BufferOffset` 盲写；
2. 链接插入必须走现有统一写入口，保留 Undo、来源标记、多窗格同步和后续协作归因；
3. Agent 导入资源与插入链接必须属于同一待审 `ChangeSet` / `PendingAgentProposal` 的语义单元；
4. 文本事务失败时，已写入但未被引用的 blob 进入可回收暂存态，不能重试插入重复内容；
5. UI 主线程不被大文件读取、哈希、上传或转码阻塞。

## 7. 本地存储与解析

候选目录模型：

```text
<platform-app-data>/pica/assets/
├─ blobs/sha256/<前两位>/<完整哈希>
├─ incoming/                 # 原子导入前的暂存文件
├─ quarantine/              # 未验证或未通过安全检查的内容
└─ metadata.sqlite          # 元数据、Provider、引用与回收状态
```

`AssetResolver` 返回显式状态，而不是把缺失资源伪装成空图片：

```text
ReadyLocal
ReadyRemote
Pending
Missing
RejectedUnsafe
Corrupt
```

解析与渲染要求：

- 本地优先、按 `AssetId` 去重在途请求；
- 下载后重新计算哈希并校验字节数，不匹配则拒绝入库；
- 不信任扩展名或远端 `Content-Type`；
- 图片体积、像素数、帧数与解码内存必须有上限；
- SVG、HTML 等主动内容沿用白名单与净化策略；
- 异步资源到达只失效对应块，并通过 `ScrollAnchor` 补偿高度；
- `pica://` 只能进入内部 `AssetResolver`，不得交给 OS 打开或 shell 执行；
- 未配置 Provider、离线或权限不足时必须显示可操作的缺失状态。

## 8. Git、协作与备份

### 8.1 Git 的角色

Git 保存：

- 含 Pica 资源 URL 的 Markdown 原文；
- 文本检查点、差异与历史；
- Agent 或人际异步审阅分支/提交；
- 可选的轻量发布配置。

Git 不再被假定为：

- 实时协作协议；
- Pica 全局资源库的事务日志；
- 媒体内容的完整备份；
- 自定义 scheme 的外部渲染器。

### 8.2 实时协作与异步审阅

未来协作协议应遵循：

- 文本操作只携带 `AssetId`，媒体 blob 独立传输；
- 同一操作或 blob 重复到达必须幂等；
- 文本先到而 blob 未到时显示稳定占位，资源到达后仅局部更新；
- 多 Provider 可以提供同一 `AssetId`，接收端只认内容哈希；
- Agent 待审资源保留在审阅引用根中，拒绝后按回收策略清理；
- 若协作者需要长期独立访问，发送方本地在线不能是资源唯一可用来源，必须提供可持久 Provider 或自包含交换包。

本文不选择 CRDT 算法；实时协作与 Git 检查点之间的具体历史映射需要独立设计验证。

### 8.3 备份语义变化

采用托管资源后，**Git clone 成功不等于笔记完整恢复**。产品必须提供：

- 工作区级资源同步/缺失报告；
- 资源库独立备份或远端持久化状态；
- 可选自包含导出；
- 历史版本所需资源是否仍可用的明确提示。

## 9. 发布与优雅降级

发布是源文档到外部视图的转换，不反向污染源 Markdown。

候选发布策略：

1. **Source**：保留 `pica://asset`，只承诺合法 Markdown 与可读降级；
2. **Public HTTPS**：把已明确发布的资源改写为受信任的内容寻址 HTTPS URL；
3. **Relative Files**：复制资源到发布目录，并把链接改写为标准相对路径；
4. **Self-contained**：按目标能力嵌入资源，或生成同时包含正文字节和资源 blob 的交换包。

约束：

- 上传和公开发布必须由用户显式触发，并清晰展示资源范围；
- 默认不得因为执行 Git commit/push 就自动上传全部资源；
- 不将访问令牌写进发布后的 URL；
- 发布转换基于 CST/AST，不使用正则替换；
- 同一资源多次引用只复制或上传一次；
- 若要求保留源文件中的 Pica 链接，应生成独立发布视图，而不是覆盖工作区原稿。

## 10. Pandoc 导出

导出复用既有单一管线：

```text
原始 Markdown（保持 pica:// 不变）
  → pica-markdown CST + ReferenceIndex
  → pica-export 构建 Pandoc JSON AST
  → AssetResolver 解析并物化资源
  → Image / Link / CodeBlock 等节点规范化
  → pandoc --from=json --to=<target>
```

资源物化要求：

- 在受控临时导出目录中写入经过 hash 校验的资源；
- 使用参数数组向 Pandoc 传递 `--resource-path`，禁止 shell 拼接；
- 默认只使用本地已有资源；任何远程下载必须由导出配置明确允许并遵守 SSRF/隐私策略；
- 缺失或 unsafe 资源不得静默导出为空，应生成可见占位/普通链接与结构化警告；
- 临时目录在成功、失败和取消路径上均清理。

目标格式降级矩阵：

| 目标 | 图片 | 音频 / 视频 | 可交互代码 |
| --- | --- | --- | --- |
| HTML / EPUB | 标准 `Image`，相对路径或显式嵌入 | 安全媒体节点或普通下载链接 | 静态 `CodeBlock` + 可选输出快照 |
| PDF | 本地物化图片 | 封面/说明/普通链接，不假装可播放 | 静态代码 + 可选输出快照 |
| DOCX / ODT | 本地物化图片 | 附件说明或普通链接，按实际能力验证 | 静态代码 + 可选输出快照 |
| Markdown | 相对路径并复制资源 | 标准链接 | 普通 fenced code block |
| 其他 Pandoc 目标 | 使用标准 AST 能力 | 可读链接与说明 | 静态代码 |

所有格式都必须经过真实 Pandoc 版本与输出文件验收，不能仅凭 AST 构造成功宣称支持。

## 11. 可选自包含交换包

为离线迁移、完整备份和不依赖远端 Provider 的分享保留 `PicaPack` 能力，但**本提案不冻结其容器布局**。

概念内容：

```text
manifest                  # 格式版本、文档身份、资源描述与完整性信息
documents/                # 当前 Markdown 物化视图
assets/                   # 按 AssetId 去重的真实字节
collab/                   # 可选，协作快照与操作段
changesets/               # 可选，明确选择包含的审阅记录
```

至少区分：

- `portable`：当前正文 + 资源，默认不包含协作历史；
- `sync`：正文、协作快照与必要资源描述，用于后续协议验证；
- `archive`：显式选择的保留历史与资源。

安全要求包括路径穿越防护、符号链接拒绝、总大小与压缩比限制、hash 校验、MIME 验证和默认不包含隐私历史。具体使用 ZIP64、其他标准容器或分层格式，应由后续独立 RFC 与原型决定。

## 12. 生命周期与垃圾回收

删除正文中的链接不能立即删除全局 blob。回收根至少包括：

- 所有受管工作区的当前 CST 资源引用；
- 需要保留的 Git 历史中的资源引用；
- 协作快照、保留操作日志与待同步操作；
- 待审或已保留的 Agent ChangeSet；
- 用户固定（pin）的资源；
- 正在执行的导入、发布与导出任务。

候选策略为**保守 mark-and-sweep + 回收站宽限期**：

1. 默认只自动清理未引用的暂存导入和过期 incomplete 下载；
2. 对仍被任意历史或其他工作区引用的资源不得回收；
3. 全局 CAS 跨工作区时，不能仅扫描当前工作区就删除；
4. 无法证明无引用时保留并报告，不以静默丢图换取空间；
5. 真正清理历史资源需要独立、明确且有备份提示的用户操作。

## 13. 安全与隐私清单

- `pica://`、HTTP(S)、相对路径和其他 scheme 使用统一白名单与路由，但权限语义分别定义；
- 本地资源解析不得泄露其他工作区的授权路径或私人元数据；
- 远端请求遵守下载体积、重定向、内网地址与本地地址限制，防 SSRF；
- Provider 返回的字节必须通过 `AssetId` 完整性校验；
- 图片/音视频解码使用有界资源与超时/取消机制；
- SVG、HTML、脚本和事件属性默认不可信；
- 交互代码必须显式授权、沙箱运行、可取消，并有输出大小限制；
- 导出、分享与 MCP 工具不得隐式上传文档或资源；
- 默认 `portable` 分享不包含协作者身份、审阅记录、访问令牌或本地绝对路径。

## 14. 后续验证矩阵

只有以下原型与测试达到约定结果后，才可将本提案的对应部分转为 Accepted。

### V1：URI 与语法兼容性

- `pica://asset` 在 CommonMark/GFM/Pica 模式下保持 CST 无损；
- CJK、Emoji、空格、极长 alt、标题和嵌套链接边界不破坏正文；
- 图片、普通链接和代码 info string 均使用同一 `pica-markdown` CST；
- 在选定外部 Markdown 阅读器上分别记录“可读降级”和“可见降级”，不以单一平台结果推断全部平台；
- 验证 `pica://asset` 与 MCP `pica://workspace` / `pica://doc` 路由无歧义。

### V2：LocalAssetStore 正确性

- 同字节不同文件名去重，不同字节绝不合并；
- 并发导入、重复导入、崩溃中断与部分写入不产生损坏正式 blob；
- 导入后重新 hash，篡改、截断和错误 MIME 被拒绝；
- 大文件流式处理，无全文一次性读入内存；
- 全局多工作区引用、pin、历史引用和回收站语义有测试；
- 所有单元测试无 GPUI，可在 headless 环境运行。

### V3：编辑器与异步渲染

- 拖入资源后继续编辑，插入点由 `Anchor` 正确重定位；
- 插入事务可 Undo/Redo，多窗格选区和来源归因正确；
- 资源到达不阻塞 paint，不触发全文档 shaping；
- 图片/媒体异步变高通过 `ScrollAnchor` 保持视口稳定；
- missing、offline、corrupt、unsafe 均有明确且可恢复的非级联状态。

### V4：协作与 Agent 审阅

- 文本操作与 blob 乱序、重复、延迟到达最终一致且幂等；
- 对等端只下载缺少的 hash，损坏 Provider 响应不会污染 CAS；
- ChangeSet Accept / Reject / AutoApply 对资源引用根的操作一致；
- 用户审阅期间继续编辑，不以旧 offset 或旧文本覆盖新编辑；
- 资源仅存在于离线发送方时，接收方得到可诊断的 Pending/Missing，而非永久空白。

### V5：Pandoc 导出

- 原始 Markdown 字节在导出前后不变；
- CST → Pandoc JSON AST 中资源节点与目标路径正确，无正则预处理；
- 本地离线导出可读取 CAS；未允许联网时绝不访问 Provider；
- HTML、PDF、DOCX、EPUB、Markdown 至少各覆盖图片和缺失资源用例；
- 音频、视频和交互代码按目标矩阵降级为真实可打开的输出；
- 成功、失败、取消均清理临时资源，无 shell 插值和路径逃逸。

### V6：Git 发布与交换包

- Source 发布保留 Pica URL，且外部可读性结果有明确记录；
- Public HTTPS / Relative Files 发布只转换发布视图，不覆盖原稿；
- Git push 本身不触发隐式上传；
- 自包含包在无网络、无原 CAS 的全新环境中恢复正文与资源；
- 路径穿越、ZIP bomb、伪造 hash、恶意 SVG 和历史隐私泄露有负向测试；
- Git clone 与资源恢复状态分别展示，不宣称 Git 单独完成媒体备份。

### V7：安全与性能基线

- 网络、哈希、上传、转码和解码均不在 UI paint 线程；
- 大文件、重复资源、慢 Provider、离线 Provider 和并发取消有压力测试；
- 远程资源默认隐私策略经过评审；
- 交互代码在独立安全设计验收前仅保留静态降级，不进入自动执行实现。

## 15. 待决策问题

1. 私有源文档是否统一以 `pica://asset` 为规范形式，公开源文档是否允许规范形式直接为内容寻址 HTTPS？
2. 全局 CAS 的容量、配额、跨工作区可见性和默认备份策略是什么？
3. 首个 Remote Provider 是 Pica 自营服务、通用 S3 兼容存储，还是仅先做接口与本地 FakeProvider？
4. 资源公开访问、私有共享和协作者授权分别采用什么模型？
5. `PicaPack` 是否有足够独立价值进入首个资源原型，还是先以标准相对文件/ZIP 导出验证？
6. 音视频是否需要额外 Markdown 属性语法，其静态降级语义如何保持统一？
7. 交互代码的首个运行时、权限模型和输出快照格式是什么？
8. 实时协作采用何种 CRDT 与持久日志，Git checkpoint 如何与其因果版本对应？

## 16. 建议的验证顺序

1. 先实现纯 Rust、无网络的 `AssetId` + 本地 CAS + Resolver 原型；
2. 验证标准 Markdown 图片/链接与 `pica://asset` 的无损 CST；
3. 接入一个后台图片渲染原型和 Pandoc HTML/Markdown 导出；
4. 用本地 FakeProvider 验证 HTTPS 映射、断线、重复下载和 hash 校验；
5. 验证 Agent ChangeSet 与文本/blob 乱序协作；
6. 最后再决定远端服务、自包含包细节、音视频扩展和交互代码执行。

在 V1–V5 的核心语义通过前，不冻结公开文件格式，不承诺跨版本兼容，也不把提案中的候选 API 扩散到所有 crate。
