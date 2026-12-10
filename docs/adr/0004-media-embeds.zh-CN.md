# ADR 0004：音视频嵌入与本地播放器 Island

- **状态**：已接受（2026-11-26；2026-12-11 同步更新至 Rune 跨平台播放与全仓库零 `unsafe`）
- **关联**：Issue #101；遵循 ADR 0002、ADR 0011、ADR 0012；统一媒体库与便携导出见 [统一媒体库与嵌入式备份设计](../managed-assets.zh-CN.md)
- **影响范围**：无 UI 依赖的 `pica-media`（内容探测、纯播放逻辑与测试假后端）、`pica-workspace` 的沙箱化 `MediaProber` 与 `VMD203` 诊断、`pica-export` 媒体 lowering、`pica-ui` 的 `rich_islands/media.rs` 与 `resource_viewer.rs`。原仅 macOS 的 `pica-media-avf` 已随 Rune 迁移移除，全仓库强制 `unsafe_code = "forbid"`。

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

### 2.4 后端：无 `unsafe` 探测 + Rune 原生跨平台播放器

- `pica-media`（零 UI 依赖、零 `unsafe`）提供容器魔数探测、`MediaBackend` / `MediaPlayer` 抽象、纯播放控制数学与测试用 `FakeBackend`。
- 早期 GPUI 阶段的平台 FFI crate `pica-media-avf` 已删除；在当前 Rune 宿主（`crates/pica-ui/src/rich_islands/media.rs` 与 `resource_viewer.rs`）中，图片由 `rune::ImageCache` 解码，音视频统一由 Rune 跨平台 `rune::Player` 与 `rune::AudioClipPlayer` 承载，Pica 自身全仓库保持 `unsafe_code = "forbid"`。
- 文件读取、魔数探测与解码全部在后台线程执行；播放轮询由 `poll_all` 按 30 Hz（失焦 15 Hz）节流，`MediaIslandStore::poll()` 严禁同步调用 `Waker`（详见 [#417](https://github.com/shihuaidexianyu/pica/issues/417)）。
- 远程 URL 从不被自动探测或抓取，保持普通 Markdown 投影。

### 2.5 播放交互与生命周期

- 默认不自动播放；支持播放/暂停、进度拖动/步进、音量与静音调节；图片支持 `![alt|width]` 与 `<img width>` 无损调宽。
- 播放状态托管在 `MediaIslandStore`（不进入 `Rope`、Undo 栈或 `DocumentSession`），按文档与目标路径引用计数；关闭文档、关闭窗口或停用媒体插件时立即停止播放器并释放解码内存。
- 键盘支持：`F6` / `Shift+F6` 在可见播放器间循环聚焦，`Space` 播放/暂停，`←/→` 步进，`↑/↓` 调音量，`M` 静音，`Esc` 返回正文。
- 稳定状态占位：`Loading`、`Missing`、`Unsafe`、`Unsupported`、`Corrupt`、`Unrecognised`，不在绘制期反复重试，仅在文件变化或用户点击「重试」时重新加载。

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

- `pica-media` 登记在 `scripts/check-boundaries.sh` 的无 UI 叶子 crate 列表中，不得依赖 Rune、GPUI 或 Markdown 解析器。
- 全仓库保持 `unsafe_code = "forbid"`，不再维护单独的 `unsafe` 平台播放 crate。
- 单元测试覆盖魔数探测、伪装扩展名、路径逃逸、符号链接、CJK/emoji 路径、冲突诊断 `VMD203`、`poll()` 零同步自唤醒与 30Hz 节流、图片宽度解析重写及导出降级矩阵。
