# 独立媒体与资源查看器设计

> 基线：2026-12-11（`main` 的 `a2e5b4e`，纯 Rune 桌面宿主 `crates/pica-ui/src/resource_viewer.rs` 与 `crates/pica-ui/src/rich_islands/media.rs`）。

---

## 1. 统一打开路由

点击文件树、文件夹页、Quick Open、Markdown 本地链接或外部打开文件时，由 `workbench_host::commands_nav::open_workspace_path_inner` 按真实文件类型统一分流（遵循工作区规范路径沙箱）：

| 文件类型 | 处理方式 | 是否进入 `Rope` |
| --- | --- | :---: |
| 目录 | 打开「文件夹浏览页」（画廊 / 列表视图） | 否 |
| Markdown（`.md` / `.markdown` 等） | 在主编辑器中打开（单实例 `DocumentSession`），支持 `源码 / 实时预览 / 只读` | 是 |
| 其他合法 UTF-8 纯文本（`.toml` / `.json` / `.txt` / 代码等） | 复用 `DocumentSession` 与 `Rope`，强制源码视图（禁用 Markdown 结构动作），支持查找、保存与另存为 | 是 |
| PDF（启用 `pdf_reader` 插件时） | 在 `PdfTabState`（`pica-pdf` + `hayro`）只读分屏打开，支持 `#page=N` 跳转 | 否 |
| 图片 / SVG / 音频 / 视频（启用 `media_preview` 插件时） | 在 `ResourceTabState`（`resource_viewer.rs`）中打开只读查看/播放标签 | 否 |
| 不支持的二进制文件或插件停用 | 展示稳定的只读资源信息页（大小、类型、在系统文件管理器中打开），绝不把二进制塞进 `Rope` | 否 |

> 已打开的非 Markdown / PDF / 资源标签在左侧文件树再次点击时，会直接跳转激活其已打开的标签或分屏窗格，不会重复创建。

---

## 2. 内容探测与大小上限（`pica-media`）

所有嵌入媒体（`![alt](path)` / `<img|audio|video>`）与独立资源页均使用纯 Rust `pica-media::probe` 基于文件头魔数判定真实种类，而不轻信扩展名：

- 种类冲突（例如后缀写 `.png` 实际不是图片，或引用路径缺失）在 Markdown 正文中降级为普通链接并发出 `VMD203` 诊断；
- 安全上限：单张图片 ≤ 64 MiB、音频 ≤ 512 MiB、视频 ≤ 4 GiB；
- 独立图片查看器使用 `rune::ImageCache` + `rune_kit::ImageZoom`（支持缩放、平移、适应窗口），大文件在后台线程经 `rune::Latest` 探测，不阻塞主线程。

---

## 3. 内嵌与独立音视频播放

- **零 `unsafe` 跨平台承载**：旧版仅 macOS 的 `pica-media-avf` 已彻底删除，整个 Workspace 强制 `unsafe_code = "forbid"`。当前由 Rune 原生 `rune::Player`（视频/流式音频）与 `rune::AudioClipPlayer`（短音频）承载。
- **交互与防卡死约束**：
  - 键盘支持 `F6` / `Shift+F6` 聚焦可见播放器、`Space` 播放/暂停、方向键调进度/音量、`M` 静音、`Esc` 返回正文；
  - 播放状态轮询由 `poll_all` 按 30 Hz（失焦 15 Hz）节流推进，**`MediaIslandStore::poll()` 严禁同步调用 `Waker`**（详见 [#417](https://github.com/cyber-fishing/pica/issues/417) 回归测试）；
  - 关闭文档、关闭标签或停用媒体插件时立即停止播放器并释放解码内存。
- **图片显示尺寸自定义**：支持 `![说明|480](path)`、`![说明|50%](path)` 与 HTML `<img width="...">`。在实时预览中点击图片，在右栏选择 25%、50%、75%、100% 或自适应，也可直接拖动右侧边缘。仅修改当前图片的引用，支持 `Mod+Z` 撤销。调整简写引用式图片时会补全原引用键，确保链接仍指向原资源。
