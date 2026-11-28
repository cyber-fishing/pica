# Pandoc: licence and corresponding source

Pica's export runtime ships the unmodified official Pandoc 3.14 binary
(`bin/pandoc`) from <https://github.com/jgm/pandoc/releases/tag/3.14>.
Pandoc is Copyright (C) 2006-2025 John MacFarlane and contributors and is
licensed under the GNU General Public License, version 2 or (at your option)
any later version (`pandoc-COPYING.md`, next to this file).

Pica runs Pandoc only as a separate child process with an argument array; Pica
itself does not link Pandoc. Pica adds no changes to Pandoc.

## Corresponding source

The complete corresponding source of the shipped binary is the upstream tag:

- <https://github.com/jgm/pandoc/archive/refs/tags/3.14.tar.gz>
- <https://github.com/jgm/pandoc/tree/3.14>

Pandoc's Haskell dependencies are pinned in that tree and are available from
<https://hackage.haskell.org/>. If you received Pica and want the source on
physical media or cannot reach those URLs, open an issue at
<https://github.com/shihuaidexianyu/pica/issues> asking for the Pandoc 3.14
source and it will be provided for at least three years after the release that
ships this binary.

## Files Pica adds around Pandoc

`pandoc-data/templates/template.typst` is Pica's Typst template (derived from
Pandoc's stock `template.typst` partial, which is GPL-2.0-or-later; the
derivative is distributed under the same terms and is human-readable in the
installed `pandoc-data/` directory).
