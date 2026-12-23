# Install, Update & Quick Start

Pica ships native packages for **macOS (Apple Silicon / Intel)**, **Windows x64**, and **Linux x86_64**. Every package bundles `pica-desktop`, the `pica` CLI, and the offline export runtime (Pandoc, Typst, and fonts).

---

## macOS (Zero-Cost Install & In-Place Update)

Pica's macOS builds currently use ad-hoc signing (not Apple notarized). Downloading a `.dmg` through a web browser causes macOS to attach a `com.apple.quarantine` attribute, making Gatekeeper warn that the app is "damaged" or cannot be verified.

**Option 1 — Homebrew Cask (recommended; installs both `Pica.app` and the `pica` CLI)**

```bash
# Install (verifies dual-arch SHA-256 and clears quarantine in postflight)
brew install --cask cyber-fishing/tap/pica

# Upgrade in place later
brew upgrade --cask pica
```

**Option 2 — Dependency-free one-line terminal installer & updater (same command for fresh installs and upgrades)**

```bash
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

The script source is auditable in [scripts/install-macos.sh](https://github.com/cyber-fishing/pica/blob/main/scripts/install-macos.sh) and performs these exact steps:

1. Detects `arm64` (Apple Silicon) vs. `x86_64` (Intel) automatically.
2. Queries official `cyber-fishing/pica` GitHub Releases over HTTPS only (rejecting drafts, prereleases, and non-matching URLs).
3. Checks the currently installed `/Applications/Pica.app` version and exits cleanly if already up to date.
4. Downloads the `.dmg` and `.sha256` sidecar and **strictly verifies SHA-256 against both the sidecar and GitHub API digest**.
5. Refuses to overwrite a running `pica-desktop` process (protecting unsaved work), mounts the DMG read-only, runs `codesign --verify --deep --strict`, and atomically swaps `Pica.app` with automatic rollback on failure.
6. Symlinks `Pica.app/Contents/MacOS/pica` into `/usr/local/bin/pica` (or `~/.local/bin/pica` when `/usr/local/bin` is not writable).

### Useful Flags

```bash
# Dry run — inspect resolved version, URLs, and paths without writing anything
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --dry-run

# Pin a specific release tag
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --version v1.0.10

# Reinstall even if versions match
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --force

# Uninstall Pica.app and the managed CLI symlink (never touches notes or settings)
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash -s -- --uninstall
```

### Manual DMG Download

1. Download the matching `.dmg` and `.dmg.sha256` from [GitHub Releases](https://github.com/cyber-fishing/pica/releases/latest).
2. Verify the checksum: `shasum -a 256 -c Pica-*-arm64.dmg.sha256`.
3. Drag `Pica.app` to Applications. If Gatekeeper blocks first launch after you verified the checksum, run:
   ```bash
   xattr -dr com.apple.quarantine /Applications/Pica.app
   ```

::: info In-App Update Checks
Open **Settings → About → Check for updates**. On macOS, you can click **Copy terminal update** to copy the verified updater command in one click, or download the SHA-256-verified DMG directly from Settings (in-app downloads no longer stamp browser quarantine attributes).
:::

---

## Windows x64

Download from [GitHub Releases](https://github.com/cyber-fishing/pica/releases/latest):

- **MSI Installer (recommended)**: `Pica-<version>-windows-x86_64.msi` — per-user install, clean upgrades and uninstall via Windows Installed Apps, adds Start Menu shortcut and `.md` Open With registration.
- **Portable ZIP**: `Pica-<version>-windows-x86_64.zip` — extract and run `pica-desktop.exe` directly, or optionally run `./Install-Pica.ps1` / `./Uninstall-Pica.ps1`.

Verify checksum (PowerShell):

```powershell
Get-FileHash .\Pica-1.0.10-windows-x86_64.msi -Algorithm SHA256
```

---

## Linux x86_64

Download from [GitHub Releases](https://github.com/cyber-fishing/pica/releases/latest):

- **Debian / Ubuntu (`.deb`)**:
  ```bash
  sha256sum -c Pica-1.0.10-linux-amd64.deb.sha256
  sudo apt install ./Pica-1.0.10-linux-amd64.deb
  ```
- **Portable tarball (`.tar.gz`)**:
  ```bash
  sha256sum -c Pica-1.0.10-linux-x86_64.tar.gz.sha256
  tar -xzf Pica-1.0.10-linux-x86_64.tar.gz
  cd Pica-1.0.10-linux-x86_64
  ./install.sh          # Installs to ~/.local without root; ./uninstall.sh removes it
  ```

---

## Build from Source

Requires Rust **1.99.1+** (Linux needs Fontconfig, Freetype, X11, Wayland, and D-Bus dev headers).

```bash
git clone https://github.com/cyber-fishing/pica.git
cd pica
cargo build --locked --release -p pica-desktop -p pica-cli
```

---

## Three Window Modes

Each mode maintains independent window geometry:

| Launch Method | Mode | Purpose |
|---|---|---|
| Open app / no args | **Keyboard-First Launcher** (`560×500`) | Live filter, `↑/↓`, `Enter`, `⌘1–9` to jump into Quick Note or recent workspaces |
| `pica-desktop /path/to/notes` | **Full Workspace** | File tree, Gallery/List browser, tabs, up to 4 split panes, full search & comments |
| `pica-desktop /path/to/note.md` | **Single-File Mode** (`900×640`) | Edit any standalone `.md` file cleanly without creating workspace metadata |
| Launcher item 0 / Tray menu | **Quick Note** | Lightweight capture window with Inbox sidebar and safe "Move to Workspace" pipeline |

---

## Essential Shortcuts

All bindings are searchable and customizable in **Settings → Keybindings**.

| Action | macOS | Windows / Linux |
|---|---|---|
| Quick Open file / heading | `⌘P` | `Ctrl+P` |
| Command Palette | `⌘⇧P` | `Ctrl+Shift+P` |
| Find / Replace in note | `⌘F` / `⌥⌘F` | `Ctrl+F` / `Ctrl+H` |
| Workspace Search | `⌘⇧F` | `Ctrl+Shift+F` |
| Toggle Sidebar | `⌘B` | `Ctrl+B` |
| Format Document (lossless CST) | `⌥⇧F` | `Alt+Shift+F` |
| Add Non-Intrusive Comment | `⌘⇧M` | `Ctrl+Shift+M` |
| Undo / Redo | `⌘Z` / `⌘⇧Z` | `Ctrl+Z` / `Ctrl+Shift+Z` |
| Open Settings | `⌘,` | `Ctrl+,` |
