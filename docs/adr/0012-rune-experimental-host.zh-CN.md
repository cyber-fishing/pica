# ADR 0012 · Rune 正式桌面宿主与上游依赖固定策略

- **状态**：已接受并转正为唯一桌面宿主（2026-12-10 完成主干切换，原试验 crate `pica-rune-ui` 已更名为 `pica-ui`，旧 GPUI 宿主已彻底删除并归档于 `archive/main-gpui` / `archive-gpui-main`；接替 ADR 0001）

## 背景

ADR 0011 将无 UI 应用状态抽离至 `pica-workbench` 后，我们验证了 Rune 原生 GPU 框架在声明式界面、无头自动化截图/节点审查、跨平台渲染和开发效率上的显著优势，决定彻底抛弃 GPUI 并以 Rune 作为 Pica 唯一的正式桌面宿主。

## 决策

1. **唯一桌面宿主**：`crates/pica-ui` 与 `apps/pica-desktop` 是 Pica 唯一的桌面界面宿主，整个 Workspace **零 GPUI 依赖**。
2. **整组同步固定上游修订**：`rune`、`rune-kit`（强制 `default-features = false, features = ["serde"]`）、`rune-mermaid` 以及根 `Cargo.toml` 中的 9 项 `[patch.crates-io]` 上游补丁必须全部固定在同一 git revision（当前 `7e77045e680dd6c162f1b4a7fcfe9df3d7e66be1`）。升级时整组同步升级并完整通过 `./scripts/check.sh` 与 `scripts/pica-visual-check.py`。
3. **严格隔离边界**：只有 `{pica-desktop, pica-ui}` 允许链接 Rune；严禁开启 `rune-kit` 的 `markdown` / `mermaid` / `math` 等引入 `pulldown-cmark` 的特性，由 `scripts/check-boundaries.sh` 机械强制。
4. **正文绝不外包给通用输入框**：`rune::TextEdit` / `rune-kit` 仅用于短文本外围控件（启动器搜索框、查找栏、重命名、设置项、对话框、菜单、Dock 布局与 Diff 展示）；Markdown 文档正文必须直接从 `DocumentSession` 与 `pica-markdown` CST run 投影为带稳定 key 的 Rune 元素树（大文档使用 `El::virtual_rows`），严禁维护第二份正文 `String` 副本或第二套 Markdown 解析器。
5. **精确交互与无自旋约束**：
   - 指针命中与光标定位基于真实布局 run 并关闭跨行弹簧拖尾（`Spring::NONE` + `tx.instant()`）；
   - 侧栏调宽、光标闪烁与阅读进度优先使用 `Live<T>` + `tx.live_only()` 避免重建 `view()`；
   - 异步 Islands 在滚动期间合并提交，且**严禁任何 `poll()` 在主线程同步触发 `Waker`**，避免窗口被遮挡（`covered_frame`）时引发 0 ms 自唤醒卡死（[#417](https://github.com/shihuaidexianyu/pica/issues/417)）；
   - 原生退出与窗口关闭均须经过全工作区未保存确认保护（`dirty guard`）。
6. **自动化视觉与布局门禁**：充分利用 Rune 无头运行与离屏 GPU 截图能力，通过 `layout_audit`、`perf_tests` 与 `scripts/pica-visual-check.py`（8 场景实拍检查、零空闲重绘、macOS 交通灯零重叠）持续回归。

## 后果与演进

- 彻底消除了双 UI 宿主维护负担与 GPUI 传递依赖例外；
- 下一阶段将进一步启用 Rune 已提供但尚未用足的能力（`Tracked`/`region` 局部刷新、`prewarm_gpu`/`on_ready`、PDF `positioned_text`、`rune-highlights`、原生材质/打印/浮窗等），详见 [#421](https://github.com/shihuaidexianyu/pica/issues/421)。

