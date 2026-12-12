# 桌面发布、打包与更新检查

本文定义 #90 的实现边界。发布产物必须让桌面端与 `pica` CLI 保持固定的相对位置，并携带 #200 锁定的导出运行时；更新检查不能成为编辑器的启动或网络依赖。

## 产物与版本

- 版本只读取 Cargo workspace 的 `pica-desktop` package version，不维护第二份版本号。
- macOS 继续由 `scripts/package-macos.sh` 生成 DMG；CLI 位于 `Pica.app/Contents/MacOS/pica`。
- Linux 由 `scripts/package-linux.sh` 生成 `Pica-<version>-linux-<arch>.tar.gz`：`bin/pica-desktop` 与 `bin/pica` 相邻，`share/applications/pica.desktop` 和 `share/icons/hicolor/scalable/apps/pica.svg` 供安装入口使用，导出运行时位于 `share/pica/export-runtime`。
- Windows 由 `scripts/package-windows.ps1` 生成 `Pica-<version>-windows-<arch>.zip`：`pica-desktop.exe` 与 `pica.exe` 相邻，导出运行时位于 `export-runtime`。便携包附安装/卸载脚本，用于可选的开始菜单快捷方式和 `.md` 文件关联；不强制修改系统。
- 每个产物生成独立 SHA-256 文件。`.github/workflows/ci.yml` 在 `push main` 与全部 `pull_request` 上自动运行治理门禁、Linux 全量 `./scripts/check.sh` 与 macOS / Windows 跨平台校验；`.github/workflows/desktop-release.yml` 支持手动触发（仅上传 CI artifact，不发 Release）以及推送 `v*` 标签时自动构建 Linux / Windows / macOS（arm64 + x86_64）安装包并发布 GitHub Release。某平台未实际运行的包必须标为未验收，不能由交叉编译推断可运行。


## 运行 CI 与发布工作流

推送至 `main` 或提交 PR 会自动触发 **CI**；也可在 Actions 页面或通过 CLI 手动触发：

```sh
gh workflow run ci.yml --ref main
gh workflow run desktop-release.yml --ref main
```

推送版本标签（例如 `git tag v0.1.0 && git push origin v0.1.0`）会自动构建三端安装包与 SHA-256 校验和并发布 GitHub Release。日常改动可在本地运行 `scripts/check.sh`。

## 导出运行时与安装边界

各平台脚本调用现有的 `scripts/fetch-export-runtime.py`，根据固定 manifest 下载并校验 Pandoc、Typst、字体和许可证。构建机不是可信输入来源：运行时校验失败、产物已存在或目录不安全时必须停止，不覆盖用户文件。

Linux 安装脚本只复制到用户明确选择的绝对路径前缀（默认 `$HOME/.local`），不要求 root；桌面文件使用 `Exec=<prefix>/bin/pica-desktop %F`，不经过 shell 拼接工作区路径。Windows 便携包本身不修改系统；用户显式运行 `Install-Pica.ps1` 后，才在当前用户范围创建开始菜单入口、`.md` 的“打开方式”项及 `Pica.ico` 图标引用。`Uninstall-Pica.ps1` 仅移除指向当前便携目录的入口，不删除笔记、设置或便携目录。

## 签名与公证

- macOS 默认 ad-hoc 签名。设置 `PICA_CODESIGN_IDENTITY` 后可使用 Developer ID；公证还需 hardened runtime、安全 timestamp 和 `xcrun notarytool`，凭据只从 CI secret 或本机钥匙串读取。
- Windows 设置 `PICA_WINDOWS_CERTIFICATE_SHA1` 且 `signtool.exe` 在 PATH 时，打包脚本会用 SHA-256 和 DigiCert timestamp 对两个 Pica 可执行文件签名；证书来自受保护的 CI secret / 硬件令牌，thumbprint 或私钥不写入仓库。未设置时生成未签名 zip，SmartScreen 提示不能描述成签名验证成功。
- Linux 包可用维护者 GPG 对 SHA-256 清单做分离签名；密钥不得写入仓库。
- 所有签名、公证和更新凭据禁止进入 Git、工作区、 fixture 或日志。

## 更新检查

`pica-github::release` 是无 UI 框架依赖的纯 Rust 模块。About 页的“检查更新”由用户显式触发，在后台执行：

1. 仅访问固定的 `https://api.github.com/repos/cyber-fishing/pica/releases/latest`，使用 HTTPS、Pica User-Agent、5 秒超时、不跟随重定向、不携带 Cookie 或凭据。
2. 响应最多读取 64 KiB，解析 `tag_name` / `html_url` / `draft` / `prerelease`；草稿和预发布不进入 stable 更新通道。
3. 标签按 SemVer 比较，允许一个前导 `v`；仅 latest > current 时提示新版本。release URL 必须位于本仓库 GitHub Releases 的 HTTPS 路径，打开前仍经过编辑器的 URL 白名单。
4. 离线、超时、限流、损坏响应和不安全 URL 都返回结构化错误；UI 只显示非阻塞的“暂时无法检查”，不弹模态框、不改变文档、不重试风暴。
5. 检查只提供版本提示和“打开发布页”，不自动下载或执行更新，不验证或替换当前安装。

首版没有后台定时检查，也没有自动更新器。后续若增加定时检查，必须提供明确设置、退避和隐私说明；若增加包替换，必须先定义签名验证和原子安装协议。

## 安装、卸载与首次运行

### Linux

```bash
tar -xzf Pica-<version>-linux-<arch>.tar.gz
cd Pica-<version>-linux-<arch>
./install.sh                 # 安装到 $HOME/.local
./install.sh /opt/pica       # 或显式选择绝对路径前缀
./uninstall.sh               # 只移除已安装入口，不删除笔记或设置
```

也可不解包安装，直接运行包内 `bin/pica-desktop`；此时相对布局仍能找到 `share/pica/export-runtime`。首次运行选择一个笔记文件夹。`.desktop` 文件和 SVG 图标由安装脚本复制到所选前缀；需要由桌面环境索引时，使用用户级前缀并重新登录或运行该环境的图标缓存更新命令。

### Windows

解压 zip 后直接运行 `pica-desktop.exe` 即可。可选地在 PowerShell 中运行 `./Install-Pica.ps1`，创建开始菜单和当前用户的 `.md` 打开方式；加 `-SetDefault` 才把 Pica 设为默认 Markdown 程序。运行 `./Uninstall-Pica.ps1` 只移除这些入口。请保持便携目录位置不变，否则快捷方式会指向旧路径；移动后重新运行安装脚本。`pica.exe` 与桌面程序相邻，可在该目录中从终端调用。

### macOS

打开 DMG，将 `Pica.app` 拖入 Applications。未公证的 ad-hoc 签名构建首次可能被 Gatekeeper 阻止；只有确认 SHA-256 来自可信发布后才按系统提示显式打开，不应绕过来源不明的包。CLI 在 `Pica.app/Contents/MacOS/pica`，用户可另行创建指向它的 PATH 链接。macOS 的应用内更新检查同样只打开发布页，不替换应用。

bundle 以 `Alternate` 声明 Markdown、普通文本、音频、视频和普通文件夹：`.md` / `.markdown` 使用 `net.daringfireball.markdown`，普通文本仅使用 `public.plain-text` / `public.utf8-plain-text`（不注册过宽的 `public.text`），音频/视频分别使用 `public.audio` / `public.movie`，目录使用独立 `public.folder`。文本和目录角色为 `Editor`，音视频为 `Viewer`。Finder 的“打开方式 → Pica”对文件按单文件模式（工作区外）或活动标签（工作区内）经统一资源路由打开，对目录直接打开该工作区；冷启动事件先排队，已运行实例复用同一窗口和未保存修改确认。关联声明不会自行执行“全部更改”，也不会改变 Finder 默认打开目录的方式；是否把 Pica 设为默认编辑器或播放器完全由用户在 Finder 中选择。独立顶层“用 Pica 打开”Finder Sync / Quick Action 尚未交付，不能把“打开方式”子菜单宣称为该能力。

当前 DMG 仍是非 App Sandbox 应用。Desktop、Documents、Downloads、可移动卷和网络卷用途说明明确告知会打开父目录、监听变化并保存编辑；拒绝目录授权会沿用工作区错误提示，不要求 Full Disk Access。打包脚本对实际 `Info.plist` 执行 `plutil` 和关联声明校验，CI 对挂载后的 DMG 再校验一次。

真机验收仍需逐项执行：`.md` / `.markdown` / 普通目录的“打开方式”候选、手动“全部更改”后的冷启动、已运行实例、多选顺序、中文/空格/emoji/NFC/NFD 路径、跨工作区未保存确认，以及 Desktop/Documents/Downloads/可移动卷/网络卷的允许与拒绝授权。Linux 测试和 plist 静态检查不能替代这些 Finder/TCC 验收。

## 验证边界

纯 Rust 测试覆盖 SemVer、草稿/预发布、恶意 URL、损坏 JSON、大小上限和离线错误；脚本测试覆盖布局、版本命名、CLI 相对位置和校验和。CI 负责各平台构建，真实安装、文件关联、签名、公证和更新提示仍需在对应平台验收并记录。
