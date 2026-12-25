# Pica 桌面版安装、更新与发布

从 [GitHub Releases](https://github.com/cyber-fishing/pica/releases/latest) 下载与你的系统匹配的安装包。[最新版 v1.1.1 说明](releases/v1.1.1.md) · [首版下载表](releases/v1.0.0.md) 列出了各系统的文件和安装步骤。每个包都包含桌面程序、`pica` 命令行工具和离线导出运行时。

## 构建与发布

Cargo 工作区版本是发布版本的来源。`pica --version`、`pica-desktop --version`、安装程序与 Git 标签的版本要一致。分别在对应的原生系统上构建。

| 系统 | 构建命令 | 产物 |
| --- | --- | --- |
| macOS | `bash scripts/package-macos.sh`（可选 `--arch arm64` / `--arch x86_64`） | Apple 芯片和 Intel 分开构建 DMG（支持在 Intel macOS 上交叉构建 arm64） |
| Windows x64 | `./scripts/package-windows.ps1 -Installer` | MSI 和便携 ZIP，构建 MSI 需要 WiX 3 |
| Linux x86_64 | `bash scripts/package-linux.sh --deb` | DEB 和便携 tar.gz，构建 DEB 需要 dpkg-dev |

Windows 省略 `-Installer`、Linux 省略 `--deb` 时只构建便携包。每个文件都配有独立的 `.sha256`。手动下载后，可以在同一文件夹中用 `shasum -a 256 -c 文件名.sha256`（macOS）、`sha256sum -c 文件名.sha256`（Linux）或 `Get-FileHash 文件名 -Algorithm SHA256`（Windows，手动比对）验证。

### 维护者发布步骤

1. 运行 `python3 -I scripts/bump-version.py X.Y.Z` 一键同步版本号（`Cargo.toml`、`Cargo.lock`、`apps/pica-desktop/macos/Info.plist`、`README.md` 徽标、`website/package.json`、`website/package-lock.json` 根版本、`website/{,en/}agents/index.md`、`website/{,en/}getting-started.md`、`docs/desktop-release.zh-CN.md` 与重新生成的 `skills/pica/SKILL.md`），并完善其生成的 `docs/releases/vX.Y.Z.md`。随后运行 `python3 -I scripts/check_skill_version.py --cargo-check-cli`、`python3 -I scripts/check_docs_parity.py`、`bash scripts/check.sh` 和 `python3 -I -m unittest discover -s scripts -p 'test_*.py'`；发布流水线在构建三端产物前同样强制运行版本与文档一致性门禁，任一漂移立即阻断发布。
2. 在主分支运行 `gh workflow run desktop-release.yml --ref main`。手动运行只上传构建产物。检查原生测试、安装验证和六个包的校验结果。
3. 对验收过的提交推送与工作区版本匹配的 `vX.Y.Z` 标签。工作流优先派发 Apple 芯片（`macos-15`）构建 `arm64` DMG，若排队超时则自动取消并回退至 `macos-15-intel` 交叉编译 `arm64`（详见 `.github/workflows/macos-arm-worker.yml` 与 `scripts/macos_arm_dispatch.py`），与 Linux、Windows、macOS Intel 并行校验完整清单后创建草稿。发布前再次比对所有上传文件的 SHA-256 和字节数。公开后检查下载地址。已有版本或草稿不会被覆盖。
4. 发布后核对 GitHub 的 latest 接口和实际下载。若草稿校验失败，保留草稿供检查。已经公开的包需要修订时递增补丁版本。

## 导出运行时与安装边界

各平台脚本调用现有的 `scripts/fetch-export-runtime.py`，根据固定 manifest 下载并校验 Pandoc、Typst、字体和许可证。构建机不是可信输入来源：运行时校验失败、产物已存在或目录不安全时必须停止，不覆盖用户文件。

Linux 安装脚本只复制到用户明确选择的绝对路径前缀（默认 `$HOME/.local`），不要求 root；桌面文件使用 `Exec=<prefix>/bin/pica-desktop %F`，不经过 shell 拼接工作区路径。Windows 便携包本身不修改系统；用户显式运行 `Install-Pica.ps1` 后，才在当前用户范围创建开始菜单入口、`.md` 的“打开方式”项及 `Pica.ico` 图标引用。`Uninstall-Pica.ps1` 仅移除指向当前便携目录的入口，不删除笔记、设置或便携目录。

## 签名与公证

- macOS 默认 ad-hoc 签名。设置 `PICA_CODESIGN_IDENTITY` 后可使用 Developer ID；公证还需 hardened runtime、安全 timestamp 和 `xcrun notarytool`，凭据只从 CI secret 或本机钥匙串读取。
- Windows 设置 `PICA_WINDOWS_CERTIFICATE_SHA1` 且 `signtool.exe` 在 PATH 时，打包脚本会用 SHA-256 和 DigiCert timestamp 对两个 Pica 可执行文件签名；证书来自受保护的 CI secret / 硬件令牌，thumbprint 或私钥不写入仓库。未设置时生成未签名 zip，SmartScreen 提示不能描述成签名验证成功。
- Linux 包可用维护者 GPG 对 SHA-256 清单做分离签名；密钥不得写入仓库。
- 所有签名、公证和更新凭据禁止进入 Git、工作区、 fixture 或日志。

## 更新检查

打开 **设置 → 关于 → 检查更新**，也可以从 macOS 的 Pica 菜单或其他系统的文件菜单进入。开启“启动时检查更新”后，Pica 在首帧显示后异步检查。该选项默认关闭，启动检查最多每 24 小时尝试一次，失败也会退避。用户数据目录中的 `last-update-check` 空文件只用修改时间记录尝试。手动检查不受该间隔限制。

- 只向 [本仓库的稳定版接口](https://api.github.com/repos/cyber-fishing/pica/releases/latest) 请求公开信息，不携带登录令牌、Cookie、笔记或文件路径。请求使用 Pica 版本作为 User-Agent，5 秒超时，不跟随重定向，响应最多 256 KiB。
- 按 SemVer 优先级比较，忽略构建元数据，拒绝草稿、预发布和不匹配的仓库地址。自动检查只有在发现新版本时才提示。
- 按本机程序的架构和安装方式选择唯一的包。MSI 和 DEB 会在程序旁安装 `pica-installed` 标识，便携版沿用 ZIP 或 tar.gz。缺少匹配包、准确的文件大小或 GitHub 提供的 SHA-256 摘要时只提供版本说明。
- 用户点击下载并选择文件夹后才开始传输。只接受本仓库确切的下载地址及其一次指向 `release-assets.githubusercontent.com` 的 HTTPS 跳转。单个文件最多 512 MiB，边下载边计算摘要，校验通过才保存到最终文件名。可以取消下载。遇到同名文件会先校验，内容不同则要求改选目录。
- 下载期间可以切回正文。完成后点提示中的“查看更新”返回关于页，也可从设置再次进入。DMG、MSI 和 DEB 在点击“打开安装包”后会重新校验，通过后交给系统打开。便携包通过“在文件夹中显示”定位。保存文档并退出 Pica 后再安装。程序不会静默替换二进制文件或自动运行安装脚本。SHA-256 校验验证文件与 GitHub 元数据一致，不能代替作者签名或平台公证。

### 命令行检查

`pica --version` 只读取本地版本。`pica update --json` 匿名查询最新稳定版，返回当前版本、最新版本、是否有更新、发布页和适用包的名称与大小。显式传入已有文件夹 `pica update --download <DIR> --json` 才会保存新版。成功后 `verified_download` 是经过校验的路径。当前已是最新版时不会写文件。检查或下载失败时会给出错误码，并返回非零退出状态。

## 安装、卸载与首次运行

### Linux

在 Debian 或 Ubuntu 上用系统软件包管理器安装 DEB，也可执行 `sudo apt install ./Pica-1.1.1-linux-amd64.deb`。以相同方式安装新版本。卸载使用 `sudo apt remove pica-desktop`。

其他发行版或用户级安装可使用压缩包。安装脚本先在目标目录准备全部文件，替换失败时回滚此前的文件。升级时使用与原安装相同的路径。

```bash
tar -xzf Pica-<version>-linux-<arch>.tar.gz
cd Pica-<version>-linux-<arch>
./install.sh                 # 安装到 $HOME/.local
./install.sh /opt/pica       # 或显式选择绝对路径前缀
./uninstall.sh               # 只移除已安装入口，不删除笔记或设置
```

也可不解包安装，直接运行包内 `bin/pica-desktop`；此时相对布局仍能找到 `share/pica/export-runtime`。首次运行选择一个笔记文件夹。`.desktop` 文件和 SVG 图标由安装脚本复制到所选前缀；需要由桌面环境索引时，使用用户级前缀并重新登录或运行该环境的图标缓存更新命令。

### Windows

双击 MSI 按当前用户安装。后续版本可以直接升级旧安装。通过 Windows 的“已安装的应用”卸载。MSI 会添加开始菜单快捷方式及 Markdown 的“打开方式”，保留默认应用。

解压 zip 后直接运行 `pica-desktop.exe` 即可。可选地在 PowerShell 中运行 `./Install-Pica.ps1`，创建开始菜单和当前用户的 `.md` 打开方式；加 `-SetDefault` 才把 Pica 设为默认 Markdown 程序。运行 `./Uninstall-Pica.ps1` 只移除这些入口。请保持便携目录位置不变，否则快捷方式会指向旧路径；移动后重新运行安装脚本。`pica.exe` 与桌面程序相邻，可在该目录中从终端调用。

### macOS

**方式一：Homebrew Cask（推荐，免 Gatekeeper 弹窗，同步安装 `pica` CLI）**：

```bash
brew install --cask cyber-fishing/tap/pica
# 后续升级
brew upgrade --cask pica
```

Cask 定义托管在 `cyber-fishing/homebrew-tap`（`Casks/pica.rb`），发版流水线支持在配置 `HOMEBREW_TAP_TOKEN` 后通过 `scripts/render_homebrew_cask.py` 自动同步双架构 SHA-256。

**方式二：零依赖终端一键安装与原地更新（安装与升级共用同一条命令）**：

```bash
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

该脚本（源码见 [scripts/install-macos.sh](../scripts/install-macos.sh)）自动识别 Apple 芯片 / Intel，通过 HTTPS 拉取官方 GitHub Releases 最新稳定版 DMG 并核验 `.sha256` 与 GitHub API digest，校验 `codesign` 完整性后原子替换 `/Applications/Pica.app`（支持 `--dry-run`、`--version vX.Y.Z`、`--uninstall`），并自动将 `pica` CLI 链接至 PATH；由于不经浏览器下载，不会写入 `com.apple.quarantine` 属性，因此无需购买 Apple Developer 证书即可直接打开与升级。

若手动从浏览器下载 DMG：打开 DMG，将 `Pica.app` 拖入 Applications。未公证的 ad-hoc 签名构建首次可能被 Gatekeeper 阻止；确认 `.sha256` 校验通过后，可执行 `xattr -dr com.apple.quarantine /Applications/Pica.app` 或按系统提示显式打开，不应绕过来源不明的包。桌面端「设置 → 关于」内下载的更新包已通过应用内 SHA-256 校验，亦提供一键复制终端更新命令。CLI 在 `Pica.app/Contents/MacOS/pica`。

维护者还可通过 `python3 -I scripts/render_homebrew_cask.py vX.Y.Z release-assets/` 从发布产物生成自托管 Homebrew Tap 的 `Casks/pica.rb`。

bundle 以 `Alternate` 声明 Markdown、普通文本、音频、视频和普通文件夹：`.md` / `.markdown` 使用 `net.daringfireball.markdown`，普通文本仅使用 `public.plain-text` / `public.utf8-plain-text`（不注册过宽的 `public.text`），音频/视频分别使用 `public.audio` / `public.movie`，目录使用独立 `public.folder`。文本和目录角色为 `Editor`，音视频为 `Viewer`。Finder 的“打开方式 → Pica”对文件按单文件模式（工作区外）或活动标签（工作区内）经统一资源路由打开，对目录直接打开该工作区；冷启动事件先排队，已运行实例复用同一窗口和未保存修改确认。关联声明不会自行执行“全部更改”，也不会改变 Finder 默认打开目录的方式；是否把 Pica 设为默认编辑器或播放器完全由用户在 Finder 中选择。独立顶层“用 Pica 打开”Finder Sync / Quick Action 尚未交付，不能把“打开方式”子菜单宣称为该能力。

当前 DMG 仍是非 App Sandbox 应用。Desktop、Documents、Downloads、可移动卷和网络卷用途说明明确告知会打开父目录、监听变化并保存编辑；拒绝目录授权会沿用工作区错误提示，不要求 Full Disk Access。打包脚本对实际 `Info.plist` 执行 `plutil` 和关联声明校验，CI 对挂载后的 DMG 再校验一次。

真机验收仍需逐项执行：`.md` / `.markdown` / 普通目录的“打开方式”候选、手动“全部更改”后的冷启动、已运行实例、多选顺序、中文/空格/emoji/NFC/NFD 路径、跨工作区未保存确认，以及 Desktop/Documents/Downloads/可移动卷/网络卷的允许与拒绝授权。Linux 测试和 plist 静态检查不能替代这些 Finder/TCC 验收。

## 验证范围

发布工作流检查原生桌面和 CLI 版本，并用含中文、公式、表格和图片的文档验证导出。macOS 挂载两种 DMG 分别校验应用签名和版本。Windows 验证 MSI 安装、跨版本升级、卸载和便携入口。Linux 验证 DEB、用户级安装、重复安装及故障回滚。对特定桌面环境的首次启动、权限对话框和系统默认应用选择，仍需在相应设备上确认。
