# Pica 独立媒体资源打开与播放技术设计

> 文档性质：独立资源打开的架构契约与验收记录。

独立图片预览通过相同的资源路由和笔记图片加载器处理。在后台核对路径及解码，当前窗格隐藏、关闭或切换资源时释放预览。重新显示时按需解码。媒体预览保留现有 Markdown 嵌入和编辑事务。
> 关联基础：[音视频嵌入与本地播放器 Island](adr/0004-media-embeds.zh-CN.md)、[PDF 只读资源](adr/0003-pdf-notes.zh-CN.md)。
> 本文定义直接打开普通文本、音频、视频及安全回退的目标架构。路由和 FakeBackend 宿主状态机已在 `feat/media-resource-opening` 工作分支实现；真实后端、性能、体积和 macOS 系统集成验收仍以本文记录为准，不能由 Linux 测试推断通过。

## 从文件树和笔记使用媒体

- 文件树可直接打开 PNG、JPEG、GIF、WebP 和 BMP。图片与同目录其他受支持图片按文件树顺序排列，用「上一张」「下一张」或左右方向键在当前预览标签切换，首尾停止。
- 音视频正常打开时保持暂停。要直接播放，在文件树点击右键并选择「打开并播放」。切离播放标签时暂停，重新切回保持暂停。
- 在笔记中继续使用 `![说明](相对路径)`。Live 模式可直接显示图片和播放受支持的音视频。预览切换不会改写图片引用。

## 文件树预览和触控板

- 默认单击在当前窗格预览，双击或按 Enter 保留文件。可在「设置 → 文件」改为单击选中或打开。右键菜单提供分屏和新窗口入口。
- 图片预览可以用左右方向键或按钮切换目录图片。触控板横向滑动可在适应窗口时切图，捏合以指针为中心缩放，放大后可以平移。
- GPUI 合成事件测试覆盖斜滑、捏合、放大后平移和惯性不连续切图。内置与外置触控板的手感须在 macOS 实机确认。

## 当前实现与验收边界（2026-11-30）

- 非 Markdown、合法 UTF-8 文本复用同一 `DocumentSession` / `Rope` / 原子保存管线，强制 `RawSource`；主要 Markdown 结构命令、格式化、媒体插入、列表 Enter/Tab 与拖入转 Markdown 均受文档种类保护。普通文本支持 Find、Save 和 Save As。
- 文件树、Quick Open、普通 Markdown 链接、IPC/Finder、拖放、split、Back/Forward、Reopen Closed 和 session restore 共用资源路由器。session schema 已升至 v2，并保留 v1 文本/PDF 迁移。
- 音频/视频使用 pane-local `ResourceView`，复用既有 `PlayerStore`、播放命令、绘制、scrub 和 synthetic accessibility。图片使用只读预览。非法 UTF-8、NUL、超大文本和其他二进制使用只读反馈页。媒体加载失败会显示错误。
- 分类前的 canonical sandbox、listed、regular-file 检查，64 KiB 普通头 / 4 MiB `moov` / 64 MiB 文本上限，发布前 fingerprint 复核、最多一次重试、64 个 pending 请求和 30 秒 deadline 均已实现。timeout 只阻止结果发布，不取消已经开始的底层文件系统 I/O。
- 外部媒体/图片/二进制变文本，以及干净普通文本变媒体/二进制，都经重新分类处理；后者在所有 pane 一起替换，分类期间出现 dirty 或保存中状态时保留文本和冲突保护。只有长度与 mtime 都不变的覆盖仍是 fingerprint 已知限制。
- `resource_shell` 集成测试覆盖 RawSource、Save/Save As/Find、无媒体 DocumentSession、默认暂停、隐藏暂停、独立 split、位置历史、最近关闭、session v2、显式 Retry、重复 pending、队列上限、确定性 timeout 清理、rename/delete/recreate、连续 refresh、旧 workspace/pane 隔离和双向外部类型变化。FakeBackend 不证明真实 decode。
- **结构偏差**：当前独立视图直接持有一个只装单资源的 `PlayerStore`，复用播放内核，但尚未完成 §10 所描述的正式 `PlayerController` 类型提取。不得把这一复用描述成 P0 命名与边界已全部完成。
- macOS `Info.plist` 将纯文本注册为 Editor，并将 PNG、JPEG、GIF、WebP、BMP、音频和视频注册为 Viewer。所有这些关联使用 `Alternate`。应用内由资源路由探测实际内容。静态声明有跨平台测试，Finder 打开、TCC、AVFoundation 和原生读屏仍须在 macOS 验收。
- Linux/Windows 的音视频仍只有 `NullBackend`。远程媒体、字幕、音轨和倍速不在当前范围内，性能目标与 release 体积仍待测量。

## 打开入口核对与格式支持（2026-12-02，#240）

### 入口一致性

每个接收外部路径的入口（笔记链接、Finder 拖放、`open_named` 及其背后的 Finder「打开方式」/命令行/IPC）都做 explicit-open 检查（`WorkspaceSession::is_explicit_open_target`）。Git 忽略只影响发现范围，显式入口可打开被 Git 忽略的工作区文件。隐藏路径、工作区内部保护目录和路径沙箱仍执行现有校验。图片、音视频和其他非 Markdown/PDF 文件由同一个 `open_resource_request` 在后台分类时检查（任何入口都经过它）；Markdown 与 PDF 不经过资源路由、同步打开，由入口自己检查（链接在 `links.rs`，Finder 拖放与 `open_named` 共用 `require_explicit_open`）。文件树与 Quick Open 只提供已列出的文件；会话恢复、重新打开已关闭标签和导航历史只重开先前经上述入口打开过的路径，不再单独检查 Markdown/PDF。资源路由统一提供后台内容分类、同 pane 内按路径复用标签以及 `resource.open_failed` / `media.*` / `resource.image_failed` 稳定反馈。

标签复用只在同一 pane 内：同一文件在同一 pane 再次打开只激活原标签，不再创建播放器；在另一个 pane（分屏）打开会按设计得到第二个标签和第二个播放器，两者各自释放。

| 入口 | 行为 | 与目标的差异 |
| --- | --- | --- |
| 文件树单击/双击（遵循打开偏好） | 临时预览使用 `OpenSource::TreePreview`，保留打开使用 `FileTree`，「打开并播放」使用 `PlayMedia` | 一致 |
| Quick Open | 列出全部 listed 文件，`QuickOpen` 进路由 | 一致 |
| 文件树拖到 pane 正文/标签栏 | `DragDrop` 进路由，可选分屏 | 一致 |
| 笔记内链接 `[x](clip.wav)` | 先校验路径并提示缺失或受保护的目标，其余 `MarkdownLink` 进路由 | 缺失文件的提示文字与其他入口不同，但都是 notice，不回退源码 |
| 系统 Finder 拖入 Markdown 编辑器 | 媒体按资产导入并插入 `![]()`，其他文件插入链接 | 这是插入语义，不是打开，保持不变 |
| 系统 Finder 拖入资源/PDF/RawSource/空 pane | 此前被静默忽略；现在工作区内通过 explicit-open 检查的文件按拖入顺序逐个打开（前一个资源分类完成后才打开下一个）；hidden/`.git`/`.pica-*` 报 `documents.cannot_open`，文件夹报 `editor_drop.folder`，工作区外的文件报 `editor_drop.skipped` | 本轮修复 |
| macOS Finder「打开方式」、Dock、`open -a` | `open_file_urls` → `open_place` → `open_named`；Markdown/PDF 先过 `require_explicit_open`，其余进路由 | 一致 |
| `pica-desktop PATH` / 二次启动 IPC | `resolve_target` → `open_named`，同上 | 一致 |
| 恢复会话、重新打开已关闭标签、导航历史 | 重新分类后进路由，位置保留但不自动播放 | 一致 |

### 支持格式与平台回退

- 图片（内容探测，扩展名仅作提示）：PNG、JPEG、GIF、WebP、BMP，使用笔记同一解码器。SVG 不作为独立查看器格式。
- 音频/视频容器由 `pica-media` 探测；是否可播放由平台后端决定。macOS 使用 AVFoundation；Linux/Windows 使用 `NullBackend`，显示 `media.platform` 占位而不是源码。codec 不支持显示 `media.unsupported`，损坏显示 `media.corrupt` 并可重试。
- macOS `Info.plist`：Markdown 为 Editor，PNG/JPEG/GIF/WebP/BMP 为 Viewer（`public.png`、`public.jpeg`、`com.compuserve.gif`、`org.webmproject.webp`、`com.microsoft.bmp`），`public.audio` 与 `public.movie` 为 Viewer，均为 `Alternate`，不抢系统默认打开方式。`scripts/check_macos_info_plist.py` 在打包时校验。

### 资源释放契约

关闭标签、重复打开同一文件和多个窗口都不会累积解码器：每个 `ResourceView` 独占一个播放器并随实体释放；图片解码完成（`Slot::Ready`）后，关闭标签经 `drop_image` 释放像素；窗口之间不共享，关闭整个窗口同样释放其播放器。回归见 `crates/pica-ui/tests/resource_release.rs`：使用 `FakeBackend::live_players()`、实体弱引用和解码图像的弱引用，测试现场用 `image` crate 生成真实的 1×1 PNG 与合成 WAV。Finder 拖放的顺序、隐藏路径与文件夹提示见 `crates/pica-ui/tests/external_drop.rs`。

### macOS 手动验收清单

1. 打包后在 Finder 右键一个 `.png`，「打开方式」中应出现 Pica（不应成为默认）；选择后在 Pica 中以图片标签打开；对 `.mp3`/`.mp4` 同样应得到暂停的播放器。
2. 再次对同一文件「打开方式」→ Pica：只激活原标签。
3. 把一个 `.wav` 从 Finder 拖到 Pica 正在显示图片或 PDF 的 pane：打开音频标签；拖入工作区外的文件：出现「不是工作区内的文件」提示。
4. 打开一个损坏的 `.mp4` 与改名为 `.wav` 的文本文件：应显示稳定错误页，不显示乱码源码。
5. 反复打开、关闭同一个视频 20 次，用活动监视器确认内存不持续增长；在两个窗口分别打开后逐个关闭。

---

## 1. 背景

Pica 已能在 Markdown Live 投影中通过 `![说明](路径)` 展示音频和视频 Island，并已有：

- 按内容识别容器与 codec 提示的 `pica-media` 探测；
- `pica-workspace::MediaProber` 的沙箱与文件树可见性检查；
- `MediaBackend` / `MediaPlayer` 抽象；
- macOS AVFoundation 后端、其他平台的 `NullBackend`；
- 播放、暂停、seek、音量、视频帧和 FakeBackend；
- 后台探测、异步打开、帧轮询、稳定错误状态和资源释放。

但工作区打开路由当前主要区分 PDF 与其他文档：普通 `.mp3`、`.mp4` 文件不能天然获得与 PDF 相同的独立只读标签页。若直接落入 `open_file`，还可能把二进制媒体错误地送入 UTF-8 文本缓冲。

本设计增加**独立媒体资源打开能力**：用户从文件树、Quick Open、普通 Markdown 链接、IPC 或拖放打开媒体文件时，在独立 pane 中看到原生播放器，而不是插入一段 Markdown，也不是由插件提供该能力。

## 2. 目标

1. 音频和视频作为工作区一等只读资源，在独立标签页中打开。
2. 所有打开入口共享同一个 Resource Open Router，不在文件树中写孤立特判。
3. 复用现有媒体探测、沙箱、播放后端、控制逻辑和错误模型，不实现第二套播放器。
4. 媒体字节不进入 `Rope`、`DocumentRegistry`、`DocumentSession`、Undo 或 Markdown CST。
5. 资源种类由内容探测决定；扩展名和声明 MIME 不能证明文件可播放。
6. 文本回退与媒体渲染失败分离：只有真正合法且满足大小限制的文本才能按源码打开。
7. 文件探测、全文文本校验和 decode 不阻塞主线程；视频 paint 只消费后端已经交付的最新帧。
8. 标签关闭、分屏、切换、重命名、外部变更、session restore 和最近关闭都有明确生命周期。
9. 默认继续使用系统媒体能力，不因独立媒体页捆绑 FFmpeg、GStreamer 或其他大型 codec 运行时。
10. 核心媒体逻辑保持无 GPUI，可用 FakeBackend 完成绝大多数故障和交互验收。

## 3. 首版非目标

- 不修改 `![alt](path)` 的 Markdown 语义或 embed Island 行为。
- 不为音频/视频引入新的 Markdown 语法、私有属性或 HTML。
- 不自动播放，不自动抓取远程 URL，不支持流媒体、DRM、转码或代理播放。
- 不顺带实现字幕、轨道选择、封面提取、倍速、全局音量或播放列表。
- 不顺带实现独立图片查看器；图片不能被误路由为音频/视频。
- 不为任意二进制提供 hex 编辑、反编译或文本猜测性转码。
- 不为独立媒体增加 Markdown 导出、保存、Save As、诊断或 backlink 语义。
- 不为 Linux/Windows 宣称实际播放能力；其真实后端分别实现并验收。
- 不捆绑 FFmpeg；Linux GStreamer 的安装与分发策略另行设计。

## 4. 核心契约

1. **文本与二进制分流**：源码回退由完整 UTF-8 校验和文本打开限制决定，而不是由“是否存在专用 renderer”决定。
2. **媒体失败不等于文本**：已识别的音频/视频即使在当前平台或 codec 上不可播放，也继续显示 `MediaView` 的稳定错误状态，绝不回退成源码乱码。
3. **内容决定媒体类型**：`.mp4` 中装的是 PNG 就识别为图片；`.bin` 中装的是 MP3 也可以识别为音频。扩展名只用于已有文档类型的路由提示和错误展示。
4. **只读资源独立于世**：媒体没有 dirty、Undo、Save、Markdown 导出、Live/Source 或 Document revision。
5. **单一打开路径**：所有入口使用相同的 path gate、分类、目标 pane、竞争处理和错误语义。
6. **身份与内容种类分离**：同一个打开资源使用稳定 `ResourceId`，异步探测和文件变化不能让标签身份失效或重复。
7. **后端能力诚实**：容器嗅探成功不宣传为可播放；最终状态以 `MediaBackend` / `MediaPlayer` 为准。
8. **资源有界**：探测读取、打开请求、播放器、帧缓冲、日志和 session 元数据都有上限。
9. **无绘制线程 I/O**：文件、探测、decode 初始化和重试不能在 prepaint/paint 中执行。
10. **体积默认不膨胀**：独立打开功能不得要求新增默认 codec 包；具体 release 体积变化用 A/B 构建测量。

## 5. 用户可见行为矩阵

| 文件或状态 | 打开结果 | 是否进入 Rope | 说明 |
| --- | --- | --- | --- |
| `.md` / `.markdown` 合法文本 | 既有 Markdown `EditorView` | 是 | Live / Source、Undo 和保存行为不变 |
| 其他合法 UTF-8 文本 | Source 文本视图 | 是 | 首版复用 RawSource，不增加第二套语言 parser |
| PDF | 既有 `PdfView` | 否 | 本次不重写 PDF |
| 识别为 Audio 且后端可打开 | 独立音频 `MediaView` | 否 | 默认暂停，显示播放控制 |
| 识别为 Video 且后端可打开 | 独立视频 `MediaView` | 否 | aspect-fit 视频面和播放控制 |
| 已识别媒体，平台无后端 | `MediaView::PlatformNotSupported` | 否 | 显示明确平台原因，不回退源码 |
| 已识别媒体，codec 不支持 | `MediaView::Unsupported` | 否 | 显示容器/codec 提示，不伪装成文本 |
| 媒体损坏或后端打开失败 | `MediaView::Corrupt` | 否 | 稳定错误与显式重试 |
| 未识别、合法且大小允许的文本 | Source 文本视图 | 是 | 必须经过完整解码，不只检查文件头 |
| 未识别二进制 | 只读 `BinaryResourceView` | 否 | 文件名、大小和“不支持二进制源码”原因 |
| 超出文本打开限制 | 只读资源错误页 | 否 | 报告大小原因，不分配整篇文本 |
| 图片 | 独立只读预览 | 否 | 使用已有本地图片解码器 |
| 缺失、越界、hidden/ignored、非普通文件 | 稳定错误状态 | 否 | 不泄露沙箱外信息，不调用系统 shell |
| 远程 HTTP(S) | 既有外部链接策略 | 否 | 不自动下载或交给播放器 |

“其他文本是否可编辑”沿用工作区既有文本文件策略；本设计不借媒体打开引入另一套源码编辑器。无论是否可编辑，都必须使用唯一 `DocumentSession` 路径和原子保存，不能为 Source fallback 直接写磁盘。

## 6. 总体结构

```text
文件树 / Quick Open / Markdown 普通链接 / IPC / 拖放
最近关闭 / Session Restore / 导航历史
                         │
                         ▼
                Resource Open Router
        ├─ OpenRequest / pane identity / slot / generation
        ├─ WorkspacePath + listed + canonical sandbox
        ├─ 既有 Markdown / PDF 快速路径
        └─ 后台 Resource Classification
                         │
          ┌──────────────┼───────────────┐
          ▼              ▼               ▼
      Text Source     MediaView      BinaryResourceView
      DocumentSession  一个资源一个     只读元数据与原因
                       PlayerController
                         │
          ┌──────────────┴───────────────┐
          ▼                              ▼
  pica-workspace 沙箱               pica-media 后端
  MediaProber / fingerprint        AVFoundation / Null / 未来后端
```

Markdown embed 继续使用现有路径：

```text
Markdown Image CST node
        │
        ▼
EditorView::PlayerStore
        │
        └─ 多个共享 PlayerController，每个 embed 一个
```

独立媒体与 embed 共享单文件播放控制，但不共享 `EditorView`、CST 对账或块布局状态。

## 7. 统一 Resource Open Router

### 7.1 打开请求

逻辑请求至少包含：

```rust
struct OpenRequest {
    id: OpenRequestId,
    workspace_generation: u64,
    pane_id: PaneId,
    path: WorkspacePath,
    slot: TabSlot,
    source: OpenSource,
    requested_position: Option<MediaPosition>,
}

enum OpenSource {
    FileTree,
    QuickOpen,
    MarkdownLink,
    Ipc,
    DragDrop,
    SessionRestore,
    ReopenClosed,
    Navigation,
}
```

`OpenSource` 用于可观测性和测试，不允许不同来源绕过相同安全检查。`slot` 只在目标 pane 仍存在时应用；`SessionRestore` 不抢焦点，其他来源是否激活沿用现有入口规则。

### 7.2 必须复用的入口

路由改造至少覆盖：

- `open_or_report` / `open_named`；
- 文件树与 Quick Open；
- Markdown 普通链接；
- 次实例 IPC 与命令行文件关联；
- 文件和标签拖放、`open_in_pane`；
- split-right 与其他 pane 打开；
- session restore；
- Reopen Closed Tab；
- Back / Forward 和位置历史。

不能在某个入口继续调用“PDF 以外都 `open_file`”的旧分支，否则同一个 `.mp3` 会因入口不同而获得不同语义。

### 7.3 路由顺序

1. 验证工作区、pane、`WorkspacePath` 和 use-time 文件状态。
2. 既有 Markdown 和 PDF 类型走现有路径；非法内容按各自错误模型处理。
3. 其他文件进入后台分类，不在前台读取文件头。
4. 分类为 Audio / Video 时，打开或激活稳定资源标签并创建 `MediaView`。
5. 分类为 Text 时，经唯一文本打开管线完整解码并创建 Source 视图。
6. 分类为 Binary 或不满足文本限制时，创建只读 `BinaryResourceView` / 错误页。
7. 图片不被当成音视频；首版使用既有策略或不支持资源页。
8. 完成后按原请求更新目标 pane、导航和最近打开记录；过期请求不改变当前工作台。

### 7.4 异步竞争与去重

- 每次请求携带 workspace generation、稳定 pane ID 和 request ID。
- 工作区关闭或替换后，旧请求完成不得重新打开标签。
- pane 已关闭时丢弃结果，不把文件意外开到别的 pane。
- 相同路径的媒体探测可以 single-flight 或复用有界 probe cache，但打开位置、激活和恢复位置仍属于各请求。
- 文件在分类期间变化时，结果必须绑定旧 fingerprint；发布前重新对账，不匹配则以最新版本重新分类一次或报告变化，不能无限重试。
- 重复点击同一资源不产生重复标签、重复播放器或无限探测任务。
- pending 请求有数量和 deadline 上限；状态可取消，不在状态栏积累无界“正在打开”项。

## 8. 资源分类

### 8.1 分类结果

```rust
enum ResourceClass {
    Audio(MediaProbe),
    Video(MediaProbe),
    Image(MediaProbe),
    Text,
    Binary(BinaryReason),
}
```

路径沙箱、I/O、缺失和非普通文件错误不属于 `Binary`，必须保留独立错误类型。

### 8.2 分类规则

- 媒体分类复用 `pica-media::probe_reader` 的容器探测，不新增扩展名到播放能力的白名单。
- `MediaProber` 的 canonical 沙箱、`is_listed`、普通文件和 fingerprint 语义必须保留。
- `MediaProbeError::Unrecognised` 只表示“不是已识别的图片/音频/视频容器”，不能直接等价为 Binary，因为普通文本同样无法被媒体探测器识别。
- 为支持文本分流，可以在同一个受控 sandbox/classification 适配层返回有界头部、metadata 和 fingerprint，或组合现有 probe 与文本打开管线；不得为分类读取整篇媒体文件。
- Text 的初步判断可以使用有界样本，但最终打开必须对实际读入字节执行完整 UTF-8 / BOM 处理；初步样本不是安全或正确性证明。
- 空文件可作为文本处理；含 NUL、非法 UTF-8 或其他二进制特征不能仅靠扩展名强制作为文本。
- 文本大小和分配必须受既有编辑器打开预算限制；超限文件显示原因，不进行试探性全量分配。
- 容器识别成功但缺少 `moov`、截断或 decode 失败时，按现有 Corrupt / Unrecognised 规则处理，不能循环改变标签类型。

### 8.3 已知文档类型与伪装扩展名

Markdown 和 PDF 是用户显式选择的既有文档语义，可以保留快速路径。非法 UTF-8 的 `.md` 仍报告文本打开失败，不自动把它变成另一篇文档的播放器。

对于其他文件，最终媒体种类来自内容。若需要支持“这个伪装成 `.md` 的文件其实是媒体”，应提供显式“选择打开方式 / 重新探测”动作，而不是在正常 Markdown 打开失败时隐式改变文件语义。

## 9. 工作台身份与视图模型

### 9.1 稳定资源身份

逻辑模型使用：

```rust
ResourceId          // 工作台内稳定、不复用
ResourceKind        // Media | Binary | Unsupported
ResourceView        // 只读资源的 pane 内容
MediaView           // ResourceView 的音频/视频分支
BinaryResourceView  // 无源码表示时的只读分支
```

现有 `PaneTab::Document` / `Pdf` / `Settings` 保持语义。实现可以增加 `PaneTab::Resource(ResourceId)`，让 Media 与 Binary 共用稳定身份；不必为了本次功能重写既有 `PdfId`。

如果实现选择最小的 `PaneTab::Media(MediaId)`，仍必须为 Binary 使用独立只读资源身份，不能将二进制伪装成 `DocumentId`，也不能在文本与媒体之间复用冲突的 ID 空间。

### 9.2 所有权

- 工作台按规范化 `WorkspacePath` 注册 `ResourceId`，同一 pane 不重复打开同一路径。
- 每个 pane 拥有自己的 `ResourceView` / `MediaView` 和 `PlayerController`。
- 同一文件在两个 pane 中打开时共享资源身份和探测结果，但播放状态、进度、音量、焦点和帧交付独立。
- `ResourceId` 不进入 `DocumentRegistry`，不参与 `DocumentId` 计数，不出现在 MCP `doc_*` 参数中。
- 标签页标题使用实际文件名，不显示 dirty 标记；图标和可访问名称区分音频、视频和不支持资源。

## 10. 共享 PlayerController

### 10.1 提取目标

将现有 embed 播放器中“一个文件”的职责提取为共享控制层：

```text
PlayerController
├─ MediaKey / WorkspacePath / canonical source
├─ MediaProbe / MediaKind
├─ Box<dyn MediaPlayer>
├─ PlayerSnapshot / latest VideoFrame
├─ fingerprint / generation
├─ play / pause / seek / seek_exact / volume / mute
├─ open / retry / reload / release
└─ busy / hidden / failed 状态
```

两种消费者：

| 消费者 | 数量与布局 | 生命周期依据 |
| --- | --- | --- |
| `EditorView::PlayerStore` | 每编辑器多个，嵌入块内布局 | CST embed、视口、编辑器关闭和既有 LRU |
| 独立 `MediaView` | 每 pane 一个，占满资源内容区 | 标签可见性、pane、标签关闭和文件版本 |

共享后必须保持既有 embed 测试全部通过；不能借独立媒体页改变分屏、滚动、主题切换或编辑邻近文本时的播放状态。

### 10.2 不应共享的状态

- `EditorView` 的 CST reconcile、BlockLayoutCache、DirtyFlags 和 ScrollAnchor；
- embed 的最多 8 个播放器 LRU；
- F6 在可见 Island 间循环的编辑器焦点状态；
- 独立标签的导航、session 和窗口标题；
- 一个 pane 的视频尺寸变化不应触发另一 pane 的文档块重排。

共享的是播放内核和单文件控制，不是把两种 UI 强塞进同一个 view。

### 10.3 绘制和输入复用

现有进度、音量、播放按钮、键盘步进、时钟格式、aspect-fit、错误占位和 accessible metadata 应尽可能复用为纯逻辑或共享 media UI 模块。

独立 `MediaView` 不是 Markdown 正文，因此可以拥有自己的 `FocusHandle` 和正常 pane 级键盘路由；不需要复制 `EditorView` 的 synthetic island focus 机制。外围按钮和控件若使用组件库，必须经过 `pica_ui::components` facade。

## 11. MediaView 状态与交互

### 11.1 状态机

```text
Probing
   │ 识别为 Audio / Video
   ▼
Opening ──────────────▶ PlatformNotSupported / Unsupported / Corrupt
   │
   ▼
BackendLoading
   │
   ▼
Ready(Paused) ⇄ Playing ⇄ Paused
   │               │
   │               └─▶ Ended
   │
   ├─ fingerprint changed → Reloading
   ├─ file missing/unsafe → Missing / Unsafe
   └─ tab/workspace closed → Released
```

- `Opening` 只做后端要求的初始化；真实 readiness、duration 和失败仍由 `PlayerSnapshot` 到达。
- Failed 状态稳定，不在 paint 中重试；只有 fingerprint 变化或用户显式 Retry 才重新打开。
- `Released` 不允许后续 timer、probe 或 frame callback 再更新已关闭视图。
- 后端异步回调带 view generation，旧 generation 的帧和错误不得覆盖重载后的状态。

### 11.2 音频

- 默认暂停；显示文件名、播放/暂停、进度、当前时间/总时长、音量与静音。
- 首版不提取封面、不显示波形、不构建播放列表。
- 时长未知时使用既有 `--:--` 和不可过度拖动的状态，不能伪造百分比。

### 11.3 视频

- 视频按可用区域 aspect-fit，未知尺寸使用稳定占位，ready 后只更新本资源视图。
- 使用后端支持的原生 surface / frame 路径；paint 不执行 `copyPixelBuffer`、decode 或文件 I/O。
- 新帧尚未到达时保留最新帧，不因 resize 清空成黑屏。
- 首版无字幕、轨道选择、倍速或全屏转场；普通 pane resize 必须保持比例。

### 11.4 键盘与无障碍

与 embed 保持一致的播放语义：

- Space：播放/暂停；
- Left / Right：后退/前进 5 秒；
- Shift + Left / Right：15 秒；
- Up / Down：音量；
- M：静音；
- Escape：返回工作台或既有焦点位置。

所有控件具有本地化名称、角色、状态、数值和可见焦点； slider 的键盘与辅助技术动作和 pointer 操作调用同一 `PlayerController` 命令，不建立第二套业务逻辑。

### 11.5 可见性与播放

首版采用可预测策略：

- 默认不自动播放；
- 切出可见媒体标签时暂停播放并停止忙碌轮询，切回不自动恢复；
- 同一工作区其他可见 pane 的媒体不被无关标签操作重建；
- 分屏新视图可以从当前位置以 Paused 开始，之后独立控制；
- 移动标签到新 pane 时优先迁移视图；必须重建时保留进度但保持 Paused；
- 关闭标签、关闭 pane、切换工作区和退出应用必须释放后端资源。

如果未来允许音频后台连续播放，应作为独立产品能力和用户设置设计，不能由 timer 是否碰巧继续运行而隐式决定。

## 12. 文件变化、重命名与删除

### 12.1 Fingerprint 与刷新

- 沿用现有文件 fingerprint / watcher / 窗口激活对账，不另建一套监视器。
- 文件变化后先停止并释放旧 player，再重新执行沙箱和内容探测。
- 旧版本视频帧、duration、错误和回调不得发布到新版本。
- 恢复位置只允许作为用户体验优化；必须 clamp 到新 duration，无法确认时从 0 开始，保持 Paused。
- 文件变为 Missing、Unsafe 或非普通文件时显示对应稳定状态，不继续播放旧句柄。
- 只有长度和 mtime 不变的覆盖仍是现有 fingerprint 的已知限制；文档和测试不得宣称它能识别所有同长度同时间戳重写。

### 12.2 重命名与移动

- 打开标签跟随现有工作区文件重命名/移动路径更新。
- `ResourceId` 保持稳定，`WorkspacePath` 和 canonical source 重新校验。
- 若后端持有旧 URL，按文件版本流程重新打开，不继续依赖旧路径。
- 媒体重命名不触发 Markdown 引用更新以外的额外文本编辑，也不产生媒体 Undo。

### 12.3 删除

- 删除后的已打开媒体进入 Missing，不自动永久删除其他引用或修改 Markdown。
- 文件树删除的安全策略与现有资源规则一致；不能因媒体已打开而绕过废纸篓或沙箱约束。
- 重新创建同名文件后必须按新 fingerprint 和新内容分类，不能复用旧 player。

## 13. 导航、最近关闭与 Session Restore

### 13.1 导航历史

- 文件级打开、显式媒体链接和 pane 位置可以进入现有导航历史。
- 播放 tick、帧到达、音量变化和拖动进度不得持续创建 Back / Forward 项。
- 离开媒体资源时捕获一次当前进度，作为返回或重开时的可选位置。
- 返回媒体默认 Paused，不因历史导航自动播放。

### 13.2 最近关闭

`ClosedTab` 需要能表示媒体资源及其进度，而不是只能表示 `Spot::Caret` 或 `Spot::Page`。Reopen Closed Tab 必须重新经过 Resource Open Router，不信任关闭时的媒体类型；文件内容变化后按当前内容打开。

### 13.3 Session 持久化

session 至少保存：

```text
WorkspacePath
资源视图种类（仅作恢复提示）
可选播放位置
```

约束：

- 恢复时重新进行路径和内容分类，保存的 kind 不是安全凭证。
- 恢复媒体标签但不自动播放。
- 进度、时长和音量字段必须做有限值、范围和大小校验；首版可不持久化音量。
- 扩展 `pica-settings::ViewPosition` / session schema 时必须提升版本并测试旧版本迁移、损坏数据和未来版本保护。
- 遵守现有 pane/tab 恢复上限；媒体恢复不得一次性创建无界后端实例，可按可见性懒打开。
- 缺失文件按现有 best-effort 规则跳过或显示稳定状态，不让整个工作区恢复失败。
- session 文件只存路径和视图状态，不存媒体字节、帧或敏感 codec 日志。

## 14. 动作、状态栏与其他子系统

### 14.1 动作可用性

| 动作 | Markdown | PDF | Media / Binary |
| --- | --- | --- | --- |
| Close / Next / Previous / Reopen | 是 | 是 | 是 |
| Split Right / Focus Pane | 是 | 是 | 是 |
| Save / Save As | 是 | 否 | 否 |
| Export Document | 是 | 否 | 否 |
| Toggle Live / Source | 是 | 否 | 否 |
| Markdown Find | 是 | PDF 自己的 Find | 否 |
| Insert PDF Page Link | 按现有规则 | 是 | 否 |
| Rename / Move（文件树） | 是 | 是 | 是 |

动作目标必须包含准确资源种类。Media 标签激活时，Export 或 Save 不得退回并操作另一 pane 中“最近一个 Markdown 文档”。产品 ActionRegistry 的 target、enabled 和不可用原因需要覆盖新资源种类。

### 14.2 状态栏与窗口标题

- 窗口标题显示媒体文件名和工作区，不显示 dirty。
- 状态栏可显示 Audio / Video、当前时间/总时长和播放状态；不显示 Markdown 行列或 PDF 页码。
- Binary 页显示只读不支持状态，不假装是纯文本光标位置。
- 播放进度刷新不得触发全工作台高频重排；只更新所属视图和必要状态摘要。

### 14.3 搜索、索引与导出

- 全局文本搜索、Markdown outline、backlinks 和 frontmatter 索引不读取媒体正文。
- 文件名和标题搜索可继续列出已可见媒体资源。
- MCP `doc_*` 工具对媒体路径继续返回 INVALID_PATH / NOT_FOUND 等既有闸门结果，不能把媒体当 Markdown。
- `editor_get_context` 在媒体激活时不得伪造 Markdown 文档上下文；扩展资源上下文需另行版本化。
- Markdown embed 的导出 lowering 完全复用现有逻辑，独立媒体标签不直接产生导出任务。

## 15. 安全与隐私

- 所有本地媒体在使用时重新执行 canonical workspace 沙箱、普通文件和文件树可见性检查。
- 符号链接逃逸、站外绝对路径、设备和目录不得交给系统播放器。
- 不在后台自动请求 HTTP(S)、`file:`、`pica:` 或其他远程/自定义 scheme。
- 不通过 shell 拼接路径，不因打开失败自动调用系统外部应用。
- “使用系统应用打开”若未来提供，必须是用户显式动作，并重新检查路径和平台安全策略。
- 媒体文件名、container 和 codec 字符串在 UI、日志和 session 中均有长度限制；错误详情不泄露沙箱外真实路径。
- 使用系统解码器减少捆绑攻击面，但不宣称媒体文件天然安全；后端异常必须转化为稳定错误，不拖垮工作台。
- 本地媒体内容和播放状态不上传远端，性能与 size 观测也不包含正文。

## 16. 性能与资源预算

### 16.1 打开与探测

沿用现有有界探测预算：

- 普通文件头最多 64 KiB；
- ISO BMFF `moov` 本体最多 4 MiB；
- 顶层 box 数量和嵌套深度有上限；
- 分类和读取在后台 executor；
- 不为播放把音频或视频完整读入内存；
- 不为文本回退绕过完整 UTF-8、大小和超长行限制。

### 16.2 播放与绘制

- 后端只启动系统加载，主线程不等待 decode 完成。
- 视频帧轮询只在 loading / playing 等 busy 状态运行，Paused、Ended、Failed 和隐藏视图不保持高频轮询。
- paint 只读取最新 `PlayerSnapshot` 和 `VideoFrame`；无新帧不重复复制旧像素。
- 优先使用 GPUI 原生 surface，避免每帧 CPU 像素拷贝。
- 帧、CVPixelBuffer、播放器实例和打开请求均有界；关闭和隐藏状态及时释放不再需要的资源。
- 多个可见 pane 的播放器数量受现有 pane 上限约束，session restore 不得一次性启动所有隐藏视频。
- 媒体播放不得导致 Markdown caret、输入、滚动或其他 pane 的 DirtyFlags 全量失效。

### 16.3 验收测量

性能报告至少包含：

- 打开请求的排队、分类、后端打开到 ready 的分阶段耗时；
- 播放中主线程帧耗时和其他编辑器输入延迟；
- 打开/关闭后的 player 和 frame 资源计数；
- Paused、hidden 和 Failed 状态下的轮询停止情况；
- 大文件打开时的实际读取字节，证明没有全文件读入；
- 多 pane、resize、session restore 和外部替换下的资源上限。

这些指标用于本地可观测性，不上传播放路径或内容。

## 17. 依赖与安装包体积

### 17.1 默认方案

独立媒体打开只增加路由、视图和共享控制层，不要求新增默认第三方媒体依赖：

- `pica-media` 已是工作区、导出和 UI 的现有依赖；
- macOS 已使用 `pica-media-avf` 和系统 AVFoundation；
- AVFoundation 与系统 codec 不复制进 Pica 安装包；
- 其他平台继续使用 `NullBackend`，直到各自后端单独实装；
- 测试中使用 FFmpeg 生成样本不代表产品链接或捆绑 FFmpeg。

因此，本次功能的预期体积增量主要是本地 Rust 代码，而不是媒体运行时。具体数字必须在实现后实测，不能预先宣称一个未验证的 KB/MB 值。

### 17.2 未来平台后端

- Windows 优先评估 Media Foundation 等系统能力。
- Linux 优先评估动态使用系统 GStreamer，明确运行时依赖和缺失降级。
- 捆绑 GStreamer、FFmpeg 或其他 codec 集合必须单独评审安装包、许可证、安全更新和平台分发，不作为默认依赖悄悄引入。
- 可选后端需要保持 `MediaBackend` 边界，不能污染核心文本和工作区 crate。

### 17.3 体积验收

在相同 target、feature、release profile、strip/LTO 和打包配置下比较基线与实现：

- 最终可执行文件大小；
- 实际 `.app` / 安装包或对应平台产物大小；
- `cargo tree --locked` 的新增依赖；
- 是否出现 FFmpeg/GStreamer 等静态或随包运行库；
- 必要时使用 release 二进制分析工具定位本地代码增长。

不得用 debug 与 release、不同 target 或不同 strip 配置的数字互相比较。体积变化如实记录，不以删除媒体功能测试或隐藏依赖换取“无增长”。

## 18. 建议实施阶段

### P0：共享控制层提取（部分完成）

- 独立媒体已复用 embed 的 `PlayerStore`、probe、fingerprint、backend、命令、poll 和 release；现有 embed 测试必须全部保持通过。
- **尚未完成**：把单文件职责正式提取为独立 `PlayerController` 类型。当前是一个 `ResourceView` 持有一个单资源 `PlayerStore`，不是声称该抽象已经完成。
- 此阶段没有新增媒体运行时依赖。

### P1：Resource Router 与 FakeBackend 垂直切片（工作分支已实现）

- 建立统一 OpenRequest、后台分类和稳定 ResourceId。
- 实现独立音频/视频 `MediaView` 和 Binary 不支持页。
- 先接通文件树、Quick Open、普通链接和目标 pane。
- 使用 FakeBackend 验证播放、进度、音量、错误、关闭和分屏，不伪造真实解码通过。

### P2：所有入口与生命周期（工作分支已实现，原生无障碍待验收）

- 接通 IPC、拖放、split、导航、最近关闭和 session restore。
- 完成 rename、外部变化、missing、unsafe 和 stale generation 防护。
- 接入 ActionRegistry 目标、状态栏、窗口标题、i18n 和无障碍。

### P3：真实后端与性能/体积验收（未完成）

- macOS 通过既有显式环境变量门控的 AVFoundation harness 验证独立 MediaView。
- 复用真实媒体支持矩阵，不把容器探测成功写成播放成功。
- 测量主线程响应、资源释放、读取上限和 release 包体积。
- Linux / Windows 真实后端分别作为后续实现，不在同一 PR 中未测宣称支持。

## 19. 验证矩阵

### 19.1 分类与回退

- MP3、M4A、WAV、MP4、Ogg、Matroska/WebM 按内容进入正确媒体分支。
- 扩展名伪装：`.mp4` 内容为 PNG、`.png` 内容为 MP4、`.bin` 内容为 MP3。
- 未识别合法 UTF-8、空文件、BOM、CJK、Emoji、组合字符按文本规则打开。
- 非法 UTF-8、随机字节、NUL 二进制进入 Binary 页，不进入 Rope。
- 已识别媒体在 NullBackend、Unsupported codec、Corrupt 下保持 MediaView，不回退源码。
- 超大文本、超长行、缺失 `moov`、截断文件和超限读取都有明确结果。
- 图片不会被误报为音频或视频，也不因本期工作宣称有独立图片查看器。

### 19.2 路径与入口

- 文件树、Quick Open、Markdown 普通链接、IPC、拖放和最近关闭得到同一媒体视图。
- `![alt](media)` 仍为 embed，`[alt](media)` 才直接打开资源。
- CJK、Emoji、空格、百分号和深层相对路径正确。
- symlink 逃逸、hidden、`.gitignore`、`.git`、站外路径、目录和设备文件均被拒绝。
- 同一 pane 重复打开不重复，多个 pane 的状态独立。
- 旧 workspace/pane/request 的异步完成不能污染新工作台。

### 19.3 播放和生命周期

- 默认 Paused；Space、seek、精确 seek、音量、Mute、Ended 和 Retry 使用同一控制命令。
- 切换标签暂停并停止忙碌轮询，切回不自动播放。
- 分屏从当前位置 Paused 开始，之后互不影响。
- 关闭标签、关闭 pane、切换工作区和退出释放 player、timer 与 frame。
- 外部替换、rename、删除和重建不会交付旧帧或旧错误。
- session restore 和 Reopen Closed 重新分类、恢复位置但不自动播放。
- 播放进度不会制造导航历史、Undo、dirty 或高频全工作台重排。

### 19.4 工作台回归

- Markdown Live/Source、IME、Undo、保存和 embed 播放行为不回归。
- PDF 页码、缩放、链接、分屏和 session restore 不回归。
- Media 激活时 Save / Export / Find / Toggle Projection 不可误作用于其他 Markdown。
- 标签拖动、窗口标题、状态栏、命令面板元数据和不可用原因一致。
- 深浅主题、窄 pane、DPI、键盘和辅助技术名称均有覆盖。

### 19.5 真实后端与性能

- FakeBackend 只证明宿主状态机和控制逻辑，不证明媒体 decode。
- AVFoundation 真实验收仅在 macOS 且显式 `PICA_AVF_TEST=1` 环境执行并如实报告。
- 不支持平台验证稳定占位，不写成真实播放通过。
- 播放时其他编辑器输入、caret 和滚动满足既有预算；现有未达性能项不得借本功能宣称通过。
- 打开大媒体没有全文分配；Paused、hidden、Failed 和 Released 后无线程/timer 泄漏。
- release 依赖树和安装包体积按 §17 实测并记录。

## 20. 后续独立工作

以下事项不阻塞首版独立媒体打开，但必须分别设计和验收：

- 独立图片查看器及 SVG 安全策略；
- 音频后台播放、全局音量、播放列表和封面；
- 字幕、音轨、倍速和全屏；
- Windows Media Foundation 后端；
- Linux GStreamer 后端及系统依赖/打包策略；
- 可选 FFmpeg 后端的 codec 裁剪、许可证和安全更新；
- 远程媒体、流媒体和隐私授权；
- MCP / 插件对只读媒体资源的受控上下文与打开命令。

这些扩展不得通过悄悄修改 Resource Router 的安全或文本回退契约来实现。
