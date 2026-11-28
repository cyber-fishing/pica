# ADR 0004：音视频嵌入与本地播放器 Island

- **状态**：已接受（2026-11-26）
- **关联**：Issue #101；遵循 ADR 0001（chrome 组件门面）、ADR 0002（界面文案）；资源导入与目录导出（Issue #102）不在本 ADR 内
- **影响范围**：新增无 GPUI 的 `pica-media`（内容探测、后端 trait、纯播放逻辑、测试用 fake）与仅含平台 FFI 的 `pica-media-avf`（macOS）；`pica-workspace` 的沙箱化 `MediaProber` 与冲突诊断；`pica-export` 的媒体 lowering；`pica-ui` 的 `media/` 与 Live 投影。不改变 `Rope`、`DocumentSession` 与 `pica-markdown` 的语法规则

## 1. 背景

`pica-markdown` 只有标准 `Image` / `Link`；`pica-ui/src/media/` 只渲染独立段落里的本地图片。`docs/managed-assets.zh-CN.md` §5.1 的音视频表达仍是候选提案。本 ADR 冻结首版语法、探测、降级、导出与后端边界。

## 2. 决策

### 2.1 语法：`![说明](路径)` 是 embed，`[说明](路径)` 仍是普通链接

```markdown
![讲座录音](录音/第 3 讲.m4a)
![演示视频](videos/demo%20clip.mp4)
[演示视频（链接）](videos/demo%20clip.mp4)
```

- 不新增任何私有语法、扩展属性或原始 HTML；CST 不变，所有结构识别仍来自同一棵 `pica-markdown` CST（`Image` 节点）。
- **island 种类来自目标文件的内容探测，不来自扩展名或声明的 MIME。** 同一个 `![]()` 节点按目标内容成为图片、音频或视频 island；`.mp4` 里装的是 PNG 就是图片，`.png` 里装的是 MP4 就是视频。
- 与图片 island 一致：仅当段落中只有这一个 embed（可有空白）时才替换为 island；夹在文字中的 embed 保持普通 Markdown 投影。位于列表项、引用、Callout 内的独立段落同样适用。
- Source 模式始终显示原始 Markdown；Live 模式下选区触及 embed 时也显示源码（与图片 island 相同的揭示规则）。

**静态降级（诚实说明）**：其他 Markdown 工具把 `![说明](x.mp4)` 当作图片，因此通常显示为裂图或 alt 文本，**不会**出现播放器；说明文字仍可读，链接形式 `[说明](x.mp4)` 则作为普通下载链接工作。本期不实现第二套语法。若作者需要在其他工具中也有可点击的降级，可手写 `[说明](x.mp4)` 紧跟在 embed 后面；Pica 不为此做任何特殊处理。

### 2.2 内容探测（`pica-media::probe`，沙箱检查在 `pica-workspace::MediaProber`）

- 目标必须是经词法解析 + canonicalize + 沙箱（真实路径在工作区内）+ `is_listed`（隐藏/被忽略的文件不可见）检查的**普通文件**；符号链接逃逸、目录、设备文件、站外路径一律拒绝。远程 URL、`pica://`、绝对路径、`file:` 等不会被探测，也不会交给 shell 或 OS 打开。
- 探测只读取文件头部（上限 64 KiB），ISO BMFF 额外沿顶层 box 头跳读以找到 `moov`（`moov` 本体上限 4 MiB）。结果为 `MediaProbe { kind, container, codecs }`，`kind ∈ {Image, Audio, Video}`，无法识别返回 `None`。
- 识别的容器：PNG / JPEG / GIF / WebP / BMP / SVG（图片）；WAV、MP3（ID3 或帧同步）、FLAC、AIFF/AIFC、CAF、ADTS AAC、Ogg（按首个包区分 Vorbis/Opus/FLAC 音频与 Theora 视频）；ISO BMFF（MP4/M4A/M4V/MOV，按 `moov` 里 `hdlr` 的 `vide`/`soun` 判定视频或音频，并取各 track 的 sample entry 作为 codec 提示）；Matroska/WebM（EBML 头；不解析 track，一律按 Video 归类，见 §2.6）。
- 这是**容器嗅探**，不是解码保证：“能否真正播放”由后端在打开时决定（§2.4）。扩展名只用于错误文案，不参与分类。

### 2.3 冲突降级：普通链接 + 一条非级联诊断

- embed 目标存在但探测为“不是图片/音频/视频”（文本、随机字节、被伪装的扩展名、空文件）时，Live 投影保持普通 Markdown 投影（alt 文本/链接），不创建 island。
- 该情形产生**一个** `VMD203` 诊断，`issue = media_mismatch`，范围为该 embed 的 `Destination`；它由 `pica-workspace` 的后台资源分析（`AnalysisSnapshot::check`）依赖文件内容计算，与缺失/越界目标互斥（一个目标最多一条诊断），不进入 `pica-markdown`，也没有 QuickFix（改写用户路径没有可靠通用做法）。不修改任何语法规则（不变量 3、5 的精神）。
- 魔数合法但内容损坏（例如截断的 PNG、`moov` 缺失的 MP4 判为无法识别除外）不算冲突：island 显示“已损坏/不受支持”占位，不产生诊断。

### 2.4 后端：`MediaBackend` trait，macOS 首发 AVFoundation

- 探测放在 `pica-media` 而不是 `pica-workspace`，是因为 `pica-export` 与 `pica-workspace` 都需要它且彼此不依赖。`pica-media`（无 GPUI、无 unsafe）还定义 `MediaBackend::open(&MediaSource) -> Box<dyn MediaPlayer>` 与 `MediaPlayer`（`play/pause/seek/seek_exact/set_volume/set_muted/snapshot/take_frame`），以及纯函数：进度比例↔时间、键盘步进、aspect-fit、占位状态机。另带 `FakeBackend`（脚本化时钟、控制命令与视频尺寸，不伪造解码像素帧），供 `pica-ui` 与单元测试使用。
- `pica-media-avf`（仅 macOS，包含全部 FFI/unsafe，独立 `Cargo.toml` lint 配置，不继承 workspace 的 `unsafe_code = "forbid"`）：`AVPlayer` + `AVPlayerItem`；视频经 `AVPlayerItemVideoOutput` 以 `420YpCbCr8BiPlanarFullRange` `CVPixelBuffer` 取帧（GPUI 的 Metal 渲染器只接受这一种 surface 格式，其他格式会让整个窗口帧被跳过），交给 GPUI `surface(...)`（`gpui-pre 0.3.14` 的 `elements/surface.rs`）。音频走同一个 `AVPlayer`。FFI 代码只在该 crate 内，任何 `unsafe` 块都带不变量注释。
- 非 macOS：`NullBackend` 对每个文件报告 `Unsupported(PlatformNotSupported)`，island 显示稳定占位“此平台暂不支持播放”并附文件链接。Windows（Media Foundation）与 Linux（GStreamer）以后只需实现同一 trait。
- 播放器在 Live 投影首次需要某个 embed 时创建，不在 paint 中创建；文件系统读取与探测在后台 executor；AVFoundation 自身的解码线程与 `copyPixelBuffer` 轮询不在 prepaint/paint 中执行（轮询是前台定时任务，paint 只读取已存的最新帧）。

#### 支持矩阵（AVFoundation 后端）

权威判定是运行时 `AVPlayerItem` 的状态（`AVAsset` 可播放性）；不可播放时 island 显示“不受支持”或“已损坏”而不是空白。下表中“实测”来自 `crates/pica-media-avf/tests/playback.rs` 在 macOS 26（Darwin 25.6，Apple Silicon）上用 `ffmpeg` 生成 1 秒样本的结果。该文件是需要主线程 run loop 的自定义 `main` harness（不是 libtest 的 `#[ignore]` 测试），只在 macOS 且设置 `PICA_AVF_TEST=1` 时执行真实验收，其他平台不据此报告通过；“预期”是未实测的文档说法。其他 macOS 版本可能不同。

| 容器 / 编码 | 状态 |
| --- | --- |
| MP4：H.264 + AAC | 实测可播放，视频尺寸与 420YpCbCr8BiPlanarFullRange 帧均正确交付 |
| M4A：AAC | 实测可播放 |
| MP3 | 实测可播放 |
| WAV（PCM） | 实测可播放；截断的 WAV 被系统视为可打开（只报告可用部分） |
| FLAC | 实测可播放（取决于系统版本） |
| Ogg Vorbis | 实测可播放（取决于系统版本，旧版本预期不可播放） |
| WebM：VP9 | 实测不受支持（`Cannot Open`） |
| HEVC、ProRes、ALAC、AIFF、CAF、QuickTime MOV | 预期可播放，未实测（HEVC 取决于硬件） |
| Opus、AV1、Matroska、AVI、WMV、FLV | 预期不受支持或取决于系统版本，未实测 |

“扩展名受支持”从不被宣传为“所有编码可播放”；DRM 保护的文件不受支持。远程 URL 从不被探测或抓取，保持普通 Markdown 投影（因此没有“离线”占位）。

### 2.5 播放交互与生命周期

- 默认不自动播放；播放/暂停、进度（可拖动/点击/方向键）、音量（含静音）；视频按容器宽度 aspect-fit（宽高比未知时先用 16:9 占位，得知后只让对应块变高）。
- 播放状态属于 `EditorView` 的 `PlayerStore`（每个窗格一份：分屏后的新窗格有自己的播放器，已有窗格不受影响），以 `(canonical 路径, 文件 fingerprint)` 为键，**不进入 Rope、撤销或 DocumentSession**。切换主题、编辑邻近文本（包括上方的编辑，只要同一 embed 仍在文档中）、分屏、滚动都不重建播放器；embed 离开视口只暂停绘制，不销毁。
- 关闭标签（`EditorView` 被丢弃）、切换/关闭工作区、该文件的 fingerprint 变化，或文档中不再有指向该文件的 `![]()`（编辑后按 CST 对账）时，对应播放器被丢弃并释放（停止、释放 `AVPlayer`/输出缓冲）。同一视图最多保留 8 个已打开的播放器，超出时释放最久未显示且未在播放的那个。
- 高度变化（占位 → 实际宽高比）只使该块的布局失效，由 `ScrollAnchor` 补偿，视口不跳。
- 键盘：编辑器获得焦点时，F6 / Shift+F6 在可见播放器间正向/反向循环聚焦（不抢占正文 Tab 缩进）；island 获得焦点后 Space 播放/暂停，←/→ 后退/前进 5 秒（Shift 为 15 秒），↑/↓ 调音量，M 静音，Escape 返回正文。正文不改为组件树：单一 `EditorCanvasElement` 通过 GPUI synthetic accessibility nodes 暴露播放器名称、状态以及 Play/Pause、Mute、Progress、Volume 的本地化名称、角色、数值与辅助技术动作；真实键盘焦点仍属于编辑器，播放器焦点只是其 active island 状态。
- 状态占位：`Loading`、`Missing`（文件不存在）、`Unsafe`（沙箱/不可见）、`Unsupported`（容器已识别但后端无法解码）、`PlatformNotSupported`、`Corrupt`（打开失败）、`Unrecognised`（内容不是图片/音频/视频）。占位是稳定尺寸的状态，不在 paint 中重试；仅当文件 fingerprint 变化或用户点击“重试”时才再次打开。

### 2.6 已知限制

- Matroska/WebM 不解析 track，纯音频 WebM 会被归为视频 island（macOS 上会显示“不受支持”）。
- 本期无字幕、轨道选择、封面、倍速、流媒体/远程播放、转码；无全局音量设置；多个播放器可同时播放（不做互斥）。
- 触摸/触控板手势不在本期。

### 2.7 导出语义

导出前（`prepare_export` 的资源物化阶段，已有 I/O）用同一套探测判定每个本地 `Image` 节点的种类：

- 图片：行为不变。
- 音频/视频：HTML/EPUB 写出器收到 `RawInline html` 的 `<audio controls src=…>` / `<video controls src=…>`（文件按现有规则复制进临时资源目录，`src` 指向该副本，alt 文本作为后备内容）；其他格式（PDF、DOCX、LaTeX、Typst、Markdown、纯文本…）降级为指向原路径的 `Link`，链接文字为 alt（为空时用文件名）。
- 其余一切（包括探测器不认识的图片格式，如 TIFF、AVIF、HEIC、ICO）按原有图片路径复制，由 pandoc 决定能否放置；导出不据探测结果丢弃图片。
- 纯 AST（`to_pandoc`）仍不做 I/O，音视频语义只在 `prepare_export` 之后出现；资源导入与便携导出见 Issue #102。

#### 2.7.1 各格式的实际降级矩阵（真实 Pandoc 3.14.0，2026-11-27，macOS）

由 `crates/pica-export/tests/real_pandoc.rs::mixed_media_degradation_matrix_through_real_pandoc`（`#[ignore]`，需 `PICA_TEST_EXPORT_RUNTIME=…`，见 ADR 0006）对同一份“图片 + 音频（WAV）+ 视频（MP4）”文档实测；音视频是最小合法样本，因此只证明导出结构，不证明播放。

| 格式（单文件） | 图片 | 音频 / 视频 |
| --- | --- | --- |
| HTML（嵌入资源） | 内嵌 | `<audio controls>` / `<video controls>`，数据已内嵌为 `data:` URI |
| Markdown | 保留原相对路径 | 降级为指向原路径的链接 `[说明](路径)` |
| DOCX | 内嵌（`word/media/`） | 外部超链接（`TargetMode="External"`，指向原路径），文件未打包，不可播放 |
| EPUB | 打包（`EPUB/media/`） | 文件被 Pandoc 打包（WAV 为 `.wav`，MP4 被改名为 `.mpg4`），正文是 `<audio>` / `<video>` 元素；阅读器是否播放取决于阅读器，未验证 |
| PDF | 未验证：本机没有 PDF 引擎（Typst / XeLaTeX 等均未安装），`real_pdf_engine_accepts_ast_and_mermaid_png` 因此失败 | 按设计降级为链接，未实测 |

便携目录（HTML / Markdown，同一份文档，移动到无原工作区的目录后检查）：HTML 得到 `assets/pica-<hash>.png|wav|mp4` 与带相对 `src` 的 `<audio>` / `<video>`；Markdown 得到指向 `assets/…` 的图片和普通链接；三个资源在移动后的目录里全部可解析，正文不含 `..`。

## 3. 后果

- 新增两个 crate 需写入 `scripts/check-boundaries.sh` 与架构 crate 清单：`pica-media` 不得依赖 GPUI；`pica-media-avf` 仅在 macOS 目标下编译，不得依赖 GPUI 或 Markdown 解析器。
- 验收见 Issue #101：探测、伪装扩展名、路径逃逸与符号链接、CJK/emoji/空格/百分号/CRLF 名称、列表与引用中的媒体、冲突诊断、编辑上方文本/Live↔Source/主题/滚动后的播放状态保持、分屏独立播放器、关闭标签释放播放器、F6+Space 纯键盘操作与无障碍节点（fake 后端）；真实 AVFoundation 仅在上述显式环境变量门控的 macOS harness 中验收。
