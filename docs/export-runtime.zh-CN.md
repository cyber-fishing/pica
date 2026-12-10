# 随包导出运行时：获取、固定、打包与验收

> 对应 #200。运行时边界与两阶段导出管线见 [系统架构设计](architecture.zh-CN.md) §6（本文覆盖“如何把运行时装进安装包”）。

Pica 只使用随安装包分发的 Pandoc、Typst、字体与模板。仓库里只有一份小型清单，大型二进制从不入库，下载只发生在打包阶段，应用运行和导出阶段没有任何下载通道。

## 1. 文件与职责

| 路径 | 作用 |
| --- | --- |
| `export-runtime/manifest.toml` | 安装脚本与 `pica-export` 构建时共用的版本来源。记录各目标的官方发行资产 URL、压缩包 SHA-256 与大小、抽取成员和落盘 SHA-256、许可证及验证状态 |
| `export-runtime/templates/pandoc-data/templates/template.typst` | Pica 的 Typst 页面与字体设置，作为 Pandoc `template.typst` partial 随包安装到 `pandoc-data/`；只引用随包字体，不含 `@preview` |
| `export-runtime/licenses/` | Pandoc GPL-2.0-or-later 全文与对应源码声明、Typst Apache-2.0 + NOTICE、Noto Sans SC OFL-1.1、第三方清单 |
| `export-runtime/acceptance/` | 验收夹具（CJK、emoji、公式、表格、代码、脚注、图片、CRLF） |
| `scripts/fetch-export-runtime.py` | 下载 → 校验 → 只抽取清单列出的成员 → 按布局安装 → 生成 `runtime.toml` |
| `scripts/package-macos.sh` | 把运行时装入 `Pica.app/Contents/Resources/export-runtime/`，由内向外签名，重新封印 `runtime.toml`，生成 DMG |
| `scripts/accept-export-runtime.sh` | 对已安装的运行时做真实产物验收 |
| `scripts/inspect-pdf.py` | 页数、内嵌字体、可抽取文本检查（macOS，仅标准库） |
| `scripts/test_fetch_export_runtime.py` | 获取脚本与清单的离线测试 |

## 2. 固定的版本（以 `manifest.toml` 为准）

| 组件 | 版本 | 许可证 | 来源 |
| --- | --- | --- | --- |
| Pandoc | 3.14 | GPL-2.0-or-later | github.com/jgm/pandoc 发行页 |
| Typst | 0.15.1 | Apache-2.0 | github.com/typst/typst 发行页 |
| Noto Sans SC（Regular + Bold） | Sans2.004 | OFL-1.1 | github.com/notofonts/noto-cjk 发行页 |

目标：`aarch64-apple-darwin`、`x86_64-apple-darwin`、`x86_64`/`aarch64-unknown-linux-gnu`（Typst 使用官方 musl 静态构建）、`x86_64-pc-windows-msvc`（Pandoc 与 Typst 官方均无 Windows ARM 资产）。五个目标的压缩包 SHA-256 均已实际下载并与 GitHub 发布的摘要核对，五个目标都已用 `fetch-export-runtime.py` 实际安装一遍；**只有 `aarch64-apple-darwin` 的二进制被实际运行并通过验收，其余标 `unverified`**（Linux/Windows 的安装包级验收依赖 #90，Linux 官方 Pandoc 的动态库依赖未在目标发行版上检查）。

升级任何一项只能改 `manifest.toml`（独立 PR），并重跑本文第 6 节验收。

## 3. 获取与安装

```text
scripts/fetch-export-runtime.py <target> <dest>   # 安装到任意目录
scripts/fetch-export-runtime.py --dev             # 宿主目标，装入 target/{release,debug}/export-runtime
scripts/fetch-export-runtime.py --seal <target> <dir>   # 签名后按磁盘文件重写 runtime.toml
```

- 只接受 `github.com/jgm/pandoc`、`github.com/typst/typst`、`github.com/notofonts` 发行页 URL；下载使用 `curl`（`--proto =https`），压缩包缓存在 `target/export-runtime-cache/`，按摘要命名。
- 压缩包 SHA-256 或大小不符、成员缺失、成员落盘摘要与清单不符、路径含 `..` 或为绝对路径：全部拒绝，且不留下半成品；先装入同级临时目录，成功后才替换目标目录，旧安装保持原样。
- 生成的 `runtime.toml` 遵循 schema 1：`[pandoc]`、`[typst]` 记录版本/相对路径/SHA-256，其余文件（字体、模板、许可证）以 `[[file]]` 记录。
- **签名会改变可执行文件的字节**，所以 `package-macos.sh` 在签名之后执行 `--seal`，保证 `runtime.toml` 描述的是实际随包文件而不是上游文件。SHA-256 用于损坏检测与依赖固定，不是对抗本机管理员的安全边界。

## 4. 字体决策

- `--ignore-system-fonts` **不会**屏蔽 Typst 内嵌字体：实测 `typst fonts --ignore-system-fonts` 仍列出 DejaVu Sans Mono、Libertinus Serif、New Computer Modern、New Computer Modern Math。因此等宽字体与数学字体使用 Typst 内嵌的 DejaVu Sans Mono 与 New Computer Modern Math；不在包里重复分发（这两者的许可证随 Typst 二进制，见 `licenses/THIRD-PARTY.md`）。
- 随包字体仅 Noto Sans SC Regular + Bold（共约 16 MB），覆盖拉丁与简体中文正文、粗体；斜体由 Typst 合成。CJK 代码字符回落到 Noto Sans SC。不含繁体/日文/韩文专用字形集（Noto Sans SC 对常用汉字仍可回落显示）。
- **Emoji：不随包。** notofonts 官方仓库没有可用的 emoji 字体发行，而依赖不在允许来源内的字体会破坏“只用官方发行页”的约束，因此 PDF 中的 emoji 显示为缺字方框（验收夹具中的 😀🚀 即如此；✅ 这类 BMP 符号可被 Noto Sans SC 覆盖）。Typst 对缺字只静默回落，不报错，因此由桌面导出面板在导出含 emoji 文档为 PDF 时给出明确可见提示。
- 模板的字体链固定为 `Noto Sans SC` / `DejaVu Sans Mono` + `Noto Sans SC` / `New Computer Modern Math` + `Noto Sans SC`，A4、2.5 cm 页边距。

## 5. Typst 的联网行为（重要发现）

**`TYPST_PACKAGE_PATH` / `TYPST_PACKAGE_CACHE_PATH` 指向空目录并不能让 `@preview` 失败**：Typst 0.15.1 会照常联网下载 `@preview/...` 包到缓存目录。把目录设成只读也只是“先下载、写入时失败”。Typst 没有离线开关。实测有效的做法是同时：

1. 子进程环境设 `HTTPS_PROXY=http://127.0.0.1:9`、`ALL_PROXY=http://127.0.0.1:9`（Typst 遵循代理环境变量，连接被拒，错误为 `failed to download package ... Connection refused`）；
2. 包路径与缓存路径指向私有空目录；
3. 导出前静态拒绝暂存的 `.typ` 中的 `@preview`/远端包导入（Markdown 原始 `{=typst}` 块可以注入此类内容）。

`scripts/accept-export-runtime.sh` 的最后一步验证了第 1、2 条的组合。

## 6. 打包与体积（aarch64-apple-darwin，实测）

`scripts/package-macos.sh` 在 DMG 之前对 `export-runtime/bin/*`、`pica`、`pica-desktop` 与 `Pica.app` 由内向外签名（默认 ad-hoc，可用 `PICA_CODESIGN_IDENTITY` 指定 Developer ID）。上游 Pandoc 带有作者的 Developer ID 签名，重新 ad-hoc 签名会替换它；公证需要 Developer ID、hardened runtime 与安全时间戳，并未验证嵌套 Haskell/Rust 二进制在 hardened runtime 下的表现。

| 项 | 不含运行时 | 含运行时 | 增量 |
| --- | --- | --- | --- |
| `Pica.app` 安装后 | 约 69 MB | 316 MB | +247 MB（`bin` 231 MB：Pandoc 197 MB + Typst 45 MB；`fonts` 16 MB；模板与许可证 < 0.1 MB） |
| DMG（UDZO，原格式） | 28.5 MB | 113 MB | +84.5 MB |
| DMG（ULMO / LZMA，现用；macOS 10.15+ 可读，最低系统为 12） | — | 83.4 MB（`Pica-0.1.0-arm64.dmg`） | +54.9 MB（相对原格式不含运行时的 28.5 MB） |

官方压缩资产：Pandoc 43.7 MB（zip）、Typst 14.4 MB（tar.xz）、Noto Sans SC 整包 50.1 MB（仅抽取其中 16.9 MB 的两个字重）。Pandoc 解压后单个可执行文件即 197 MB，是体积的主要来源。

## 7. 验收

```text
scripts/accept-export-runtime.sh <export-runtime 目录>
```

在空环境（无 `PATH`/`PANDOC`，私有 `HOME`，死代理）下只运行随包二进制：核对 `--version` 与 `runtime.toml`；对夹具导出 HTML（内嵌图片）、DOCX、EPUB、PDF；检查 PDF 页数、内嵌字体数不少于字体数、可抽取文本含中文、粗体、脚注与代码；最后确认 `@preview` 导入被拒绝。其中 AST 由 Pandoc 的 Markdown 读取器充当 `pica-markdown` JSON AST 的替身，两阶段 PDF 的 argv 与应用一致；管线并入后应改用 `pica export` 重跑，并在安装到临时位置的 DMG 内容上执行。
