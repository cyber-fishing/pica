# FAQ & Troubleshooting

## macOS says “Pica is damaged and can’t be opened” or “cannot verify developer”?

Pica is an independent open-source project. macOS release builds currently use local ad-hoc signing rather than a paid Apple Developer ID notarization certificate. When a `.dmg` is downloaded through a browser, macOS attaches a `com.apple.quarantine` attribute that triggers Gatekeeper.

**Zero-cost fix**: Install via Homebrew Cask or the one-line terminal installer (both verify SHA-256 and avoid browser quarantine):

```bash
brew install --cask cyber-fishing/tap/pica
# Or via the dependency-free script:
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

If you already dragged `Pica.app` into `/Applications` manually after verifying its `.sha256` from GitHub Releases, clear quarantine once in Terminal:

```bash
xattr -dr com.apple.quarantine /Applications/Pica.app
```

---

## How do I update Pica on macOS later? Will I lose notes or settings?

**You will never lose notes or settings.** Run the exact same command again to perform an in-place upgrade:

```bash
curl -fsSL https://cyber-fishing.github.io/pica/install-macos.sh | bash
```

- Save your work and quit Pica (`⌘Q`) before upgrading.
- The script replaces only `/Applications/Pica.app` and refreshes the `pica` CLI symlink—it never touches your workspaces, `.pica-*` metadata, or user settings.
- You can also copy the update command in one click or download a SHA-256-verified installer directly from **Settings → About → Check for Updates**.

::: info Note on macOS folder permissions
Because builds currently use ad-hoc signing, each version has a fresh binary signature hash, so macOS may prompt once after an upgrade to re-allow access to Desktop / Documents / Downloads. Once Apple Developer ID notarization is added in the future, folder grants persist across upgrades automatically.
:::

---

## What are the `.pica-*` directories in my workspace? Should I commit them to Git?

Pica **never pollutes your `.md` source files**. All companion metadata lives cleanly inside hidden directories by responsibility:

| Path | Purpose | Commit to Git? |
|---|---|---|
| `.pica-assets/` | Normalized images, audio, video, and `ledger.json` deduplication index | **Recommended** (or back up via Git LFS / `pica-sync`) |
| `.pica-comments/` | Non-invasive W3C annotations and discussion threads | **Recommended** if collaborating or syncing comments across devices |
| `.pica-glossary/` | Workspace-scoped terminology glossary | **Recommended** |
| `.pica-syntax.toml` | Workspace custom syntax and typography rules | **Recommended** |
| `.pica-site.toml` | Static site publishing and visibility rules | **Recommended** |
| `.pica-meta/` | Table column widths, fold states, and local layout preferences | Optional (typically ignored in shared repos) |
| `.pica-cache/` | Static site HTML render cache | **Do not commit** (regenerated automatically) |

---

## `pica` CLI is not found in Terminal?

- **macOS**: The one-line installer automatically links `/usr/local/bin/pica` or `~/.local/bin/pica`. If Terminal still reports `command not found`, ensure `~/.local/bin` is on your `PATH`, or link it manually:
  ```bash
  ln -sf /Applications/Pica.app/Contents/MacOS/pica ~/.local/bin/pica
  ```
- **Windows**: The MSI installer places `pica.exe` alongside the desktop executable; add that folder to your user `PATH`.
- **Linux**: The `.deb` installs `/usr/bin/pica` directly; the `.tar.gz` bundle's `./install.sh` links `~/.local/bin/pica` by default.

---

## How do I report a layout bug, flicker, or crash?

Please open an issue at [cyber-fishing/pica Issues](https://github.com/cyber-fishing/pica/issues) and include:

1. `pica --version` plus your OS and CPU architecture (e.g., macOS arm64, Windows x64, Ubuntu 24.04).
2. Trigger conditions (window width, font size, light/dark mode, split preview) and a minimal Markdown snippet that reproduces it.
3. For visual or layout glitches, attach a screenshot—we typically add a regression check in `layout_audit` alongside the fix so the issue stays fixed permanently.
