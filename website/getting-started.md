# 安装、更新与快速开始

Pica 为 **macOS（Apple Silicon / Intel）**、**Windows x64** 与 **Linux x86_64** 提供原生安装包，均自带桌面程序 `pica-desktop`、`pica` 命令行工具以及离线导出运行时（Pandoc、Typst 与配套字体）。

---

## macOS（零成本一键安装与原地更新）

Pica 的 macOS 发布包当前使用本地 ad-hoc 签名（未购买 Apple Developer 年费公证）。如果你直接用浏览器下载 `.dmg`，macOS 会给文件打上 `com.apple.quarantine` 标记并弹出「已损坏 / 无法验证开发者」提示。

**方式一：Homebrew Cask（推荐，自动同步安装桌面应用与 `pica` CLI）**

```bash
# 安装（首次自动添加 cyber-fishing/homebrew-tap，校验双架构 SHA-256 并自动清理 quarantine）
brew install --cask cyber-fishing/tap/pica

# 后续原地升级
brew upgrade --cask pica
```

**方式二：零依赖终端一键安装脚本（安装与后续升级共用同一条命令）**

```bash
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

脚本源码完全公开于仓库 [scripts/install-macos.sh](https://github.com/cyber-fishing/pica/blob/main/scripts/install-macos.sh)，执行流程严格透明：

1. 自动识别本机是 `arm64`（Apple 芯片）还是 `x86_64`（Intel）；
2. 仅通过 HTTPS 请求官方 `cyber-fishing/pica` GitHub Releases 最新稳定版（跳过 draft 与 prerelease），校验下载地址前缀；
3. 自动检测已安装的 `/Applications/Pica.app` 版本，已是最新则直接跳过；
4. 下载 `.dmg` 与 `.sha256` 校验文件，**严格比对 SHA-256 摘要与 GitHub API digest**，任一不符立即中止；
5. 检查 Pica 是否正在运行（避免覆盖未保存文档），只读挂载镜像并校验 `codesign --verify --deep --strict`，随后原子替换 `Pica.app`（失败自动回滚旧版）；
6. 自动将 `Pica.app/Contents/MacOS/pica` 软链到 `/usr/local/bin/pica`（不可写时回退 `~/.local/bin/pica`）。

### 常用参数

```bash
# 先预演，只看将要下载的版本、URL 和目标路径，不写磁盘
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --dry-run

# 安装指定稳定版本
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --version v1.0.11

# 强制重装当前版本
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --force

# 卸载 Pica.app 与 CLI 软链（绝不删除你的笔记与设置）
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --uninstall
```

### 如果你更习惯手动下载 DMG

1. 前往 [GitHub Releases](https://github.com/cyber-fishing/pica/releases/latest) 下载对应架构的 `.dmg` 与 `.dmg.sha256`；
2. 在终端校验哈希：`shasum -a 256 -c Pica-*-arm64.dmg.sha256`；
3. 将 `Pica.app` 拖入「应用程序」后，若首次打开被 Gatekeeper 拦截，在确认哈希匹配的前提下执行：
   ```bash
   xattr -dr com.apple.quarantine /Applications/Pica.app
   ```

::: info 应用内检查更新
在桌面端打开 **设置 → 关于 → 检查更新**，有新版本时可直接点击 **复制终端更新命令**，退出 Pica（`⌘Q`）后粘贴到终端即可原地升级；也可直接在应用内下载经 SHA-256 校验的 DMG（应用内下载不再附加浏览器 quarantine 标记）。
:::

---

## Windows x64

前往 [GitHub Releases](https://github.com/cyber-fishing/pica/releases/latest) 下载以下任一包：

- **MSI 安装包（推荐）**：`Pica-<version>-windows-x86_64.msi`，按当前用户安装，支持直接覆盖升级与系统「已安装的应用」干净卸载，自动注册开始菜单入口和 `.md` 的「打开方式」。
- **便携 ZIP 包**：`Pica-<version>-windows-x86_64.zip`，解压后直接运行 `pica-desktop.exe`；如需注册开始菜单和 `.md` 打开方式，可在解压目录运行 `./Install-Pica.ps1`（卸载运行 `./Uninstall-Pica.ps1`）。

校验 SHA-256（PowerShell）：

```powershell
Get-FileHash .\Pica-1.0.11-windows-x86_64.msi -Algorithm SHA256
```

---

## Linux x86_64

前往 [GitHub Releases](https://github.com/cyber-fishing/pica/releases/latest) 下载：

- **Debian / Ubuntu（`.deb`）**：
  ```bash
  sha256sum -c Pica-1.0.11-linux-amd64.deb.sha256
  sudo apt install ./Pica-1.0.11-linux-amd64.deb
  ```
- **通用发行版（`.tar.gz`）**：
  ```bash
  sha256sum -c Pica-1.0.11-linux-x86_64.tar.gz.sha256
  tar -xzf Pica-1.0.11-linux-x86_64.tar.gz
  cd Pica-1.0.11-linux-x86_64
  ./install.sh          # 默认安装到 ~/.local，无需 root；卸载执行 ./uninstall.sh
  ```

---

## 从源码构建

需要 Rust **1.99.1** 或更新版本（Linux 需安装 Fontconfig / Freetype / X11 / Wayland / D-Bus 开发包）。

```bash
git clone https://github.com/cyber-fishing/pica.git
cd pica
cargo build --locked --release -p pica-desktop -p pica-cli
```

---

## 首次启动与三种窗口模式

Pica 区分三种轻量工作模式，彼此窗口几何独立、互不覆盖：

| 启动方式 | 模式 | 适用场景 |
|---|---|---|
| 直接打开图标 / 无参启动 | **键盘优先启动器**（`560×500`） | 实时搜索过滤，支持 `↑/↓`、`Enter`、`⌘1–9` 快捷进入随手记或最近工作区 |
| `pica-desktop /path/to/notes` | **完整工作区模式** | 左侧文件树、画廊/列表、多标签、最多 4 窗格分屏、全量知识库与批注 |
| `pica-desktop /path/to/note.md` | **单文件模式**（`900×640`） | 像轻量编辑器一样临时打开任意单个 `.md` 文件，不创建工作区文件 |
| 启动器第 0 项 / 托盘菜单 | **随手记（Quick Note）** | 带收件箱侧栏的独立速记窗口，随时通过「移入工作区」安全归档（含媒体随行） |

---

## 常用快捷键速查

所有快捷键均可在 **设置 → 快捷键** 中检索、重绑与冲突检测。

| 操作 | macOS | Windows / Linux |
|---|---|---|
| 快速打开文件 / 跳转标题 | `⌘P` | `Ctrl+P` |
| 命令面板 | `⌘⇧P` | `Ctrl+Shift+P` |
| 文内查找 / 替换 | `⌘F` / `⌥⌘F` | `Ctrl+F` / `Ctrl+H` |
| 全局工作区搜索 | `⌘⇧F` | `Ctrl+Shift+F` |
| 切换侧边栏 | `⌘B` | `Ctrl+B` |
| 格式化当前文档（无损 CST） | `⌥⇧F` | `Alt+Shift+F` |
| 添加零侵入批注 | `⌘⇧M` | `Ctrl+Shift+M` |
| 撤销 / 重做 | `⌘Z` / `⌘⇧Z` | `Ctrl+Z` / `Ctrl+Shift+Z` |
| 打开设置 | `⌘,` | `Ctrl+,` |
