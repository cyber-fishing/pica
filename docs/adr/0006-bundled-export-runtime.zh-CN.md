# ADR 0006：随包锁定的导出运行时（Pandoc + Typst + 字体）

- 状态：已接受（#200，取代 #109 的“用户 Pandoc 路径与系统发现”方向）
- 日期：2026-11-28

## 背景

#103/#109 让导出依赖用户自行安装的 Pandoc，并按设置路径 → `PANDOC` → `PATH` → 用户目录的顺序查找，PDF 另探测 Typst / XeLaTeX / LuaLaTeX / WeasyPrint。结果是同一份文档在不同机器上由不同版本、不同模板、不同字体产生不同输出，且 `PATH`、用户模板、filters、packages 都可能改变导出。

## 决策

导出只使用**随 Pica 安装包分发**的固定版本 Pandoc、Typst、模板与字体。不允许用户覆盖，不允许系统版本，不独立更新，运行时不下载。

### 唯一的位置

只相对于正在运行的可执行文件解析，先到先得：

1. macOS 应用包：`<exe 目录>/../Resources/export-runtime/`
2. 所有平台：`<exe 目录>/export-runtime/`

没有环境变量、设置项、`PATH` 搜索或用户目录。测试通过 `ExportRuntime::at(root)`（`#[doc(hidden)]`）显式传入根目录，产品代码不暴露该入口；真实产物测试读取仅存在于测试代码中的 `PICA_TEST_EXPORT_RUNTIME`，并默认 `#[ignore]`。

### 校验与状态（fail closed）

`pica-export` 构建时从仓库的 `export-runtime/manifest.toml` 读取 `PANDOC_VERSION` 和 `TYPST_VERSION`。`pica-export::runtime` 校验安装目录的 `runtime.toml`（schema 1），要求目标平台和两个固定版本精确匹配、清单路径只含普通相对分量、可执行文件位于 `bin/`、每个列出文件为普通文件（拒绝符号链接）、`bin/` 下可执行、SHA-256 相符、运行时目录中没有未列出的文件（`licenses/` 除外），最后在私有环境中运行 `--version` 并要求第二个词等于固定版本。摘要每进程只算一次并缓存（后台线程），“重试”重新校验。

| 状态 | 含义 |
| --- | --- |
| `Ready` | 校验全部通过 |
| `Missing` | 运行时、清单或所列文件缺失 |
| `Corrupt` | 摘要不符、非普通文件、不可执行、未列出文件、清单损坏、工具无法启动 |
| `Incompatible` | schema、平台或版本与本版 Pica 固定值不一致 |
| `ExportFailed` | 实际转换失败（`ExportError::Failed { tool, .. }`，含 `RuntimeUnavailable`：校验后工具消失） |

`UnsupportedExport`：随包 Pandoc 的 11 个写出器均在能力矩阵内（真实产物验收见 `docs/export-runtime.zh-CN.md`），目前没有被排除的格式，因此没有独立错误分支；若日后排除某格式，应在此新增状态而非静默失败。

SHA-256 用于固定依赖与检测损坏，不是对抗能同时替换二进制与清单的本机管理员的安全边界；平台签名另行验证（打包脚本在签名后重封印清单）。

### 管线

```text
Rope → pica-markdown CST → Pandoc JSON AST
  → 随包 pandoc --from=json --data-dir=<runtime>/pandoc-data --to=<writer>        （HTML/DOCX/EPUB/…）
  → 随包 pandoc … --to=typst → pica-document.typ（私有暂存根）
      → 随包 typst compile --root <暂存根> --font-path <runtime>/fonts --ignore-system-fonts → PDF
```

- 两个子进程都用参数数组、`env_clear` 加最小白名单（私有 `HOME`/`XDG_*`/`TMPDIR`、仅含 `bin/` 的 `PATH`），工作目录是空的私有目录，用户模板、字体、filters、packages 无从读取。
- `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` 对**每个**子进程（Pandoc 与 Typst）都指向无人监听的 `127.0.0.1:9`：Pandoc 在 `--embed-resources` 下会下载远程图片，空目录也挡不住 Typst 的 `@preview` 下载。Typst 另设 `TYPST_PACKAGE_PATH` / `TYPST_PACKAGE_CACHE_PATH`（空目录）与 `--package-path` / `--package-cache-path`。
- 发给 Pandoc 的 AST 若含格式为 `typst` 的 `RawBlock` / `RawInline` 则拒绝 PDF 导出（Pica 的 AST 从不产生它们）；不再扫描 `.typ` 文本，所以笔记里以代码块展示 `#import "@preview/…"` 可以正常导出。
- 经净化的原始 HTML 仍可带 `<img src>`；Pandoc 嵌入资源时会据此下载或内联任意可读文件。因此 `prepare_export`（及便携导出）对原始 HTML 的每个 `<img src>` 走与 Markdown 图片相同的工作区沙箱与暂存拷贝（`pica_markdown::rewrite_html_images`）：解析不到沙箱内常规文件的（远程、绝对路径、`..`、`file:`）整个标签换成 `alt` 文本，`srcset` 一律删除。源码类输出（Markdown/LaTeX/Typst/纯文本）保持原样，因为无人读取。实时编辑器的 HTML 安全策略不变。
- 暂存根即 `prepare_export` 的私有资源目录（经既有 workspace 沙箱复制的图片与 Mermaid PNG），Typst 只能读其中的文件。
- 两阶段共享同一个整体截止时间与取消令牌（#128），输出先写同目录临时文件再原子发布。
- 随包字体只有 Noto Sans SC；Typst 自带 DejaVu Sans Mono 与 New Computer Modern Math。**没有 emoji 字体**：emoji 在 PDF 中显示为空框且 Typst 不报警，因此导出面板在选择 PDF 且文档含 emoji 时显示警告。

### 设置与界面

- `export.pandoc_path` 随设置 schema v7 移除：旧文件仍可加载，该键被丢弃（其余字段无损），旧路径不会进入任何 argv；`[export]` 表不再存在，Settings 的 Export 分类连同搜索与 guidance 一并删除。
- 导出面板只读显示随包 Pandoc/Typst 版本与健康状态，只有“重新检查”，不可用时提示“重新安装 Pica”；没有选择路径、更新或下载入口。
- `pica export` 使用同一解析器（相对于 `pica` 可执行文件），`--pandoc` 与 `--pdf-engine` 已删除；转换格式与桌面、MCP 共用 `prepare_export`，因此 `--allow-remote-images` 只对 `--to json` 有效。MCP 的 `doc_export` 同样使用随包运行时。

## 后果

- Linux / Windows 尚无安装包（#90），其运行时布局与解析逻辑有单元测试但没有包级验收。
- 升级 Pandoc / Typst / 字体只能改 `export-runtime/manifest.toml` 与代码内固定版本，并重跑兼容性矩阵。
