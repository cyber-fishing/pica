# Third-party components of the export runtime

| Component | Version | Licence | Files |
| --- | --- | --- | --- |
| Pandoc | 3.14 | GPL-2.0-or-later | `licenses/pandoc-COPYING.md`, `licenses/pandoc-SOURCE-OFFER.md` |
| Typst | 0.15.1 | Apache-2.0 (+ third-party notices) | `licenses/typst-LICENSE`, `licenses/typst-NOTICE` |
| Noto Sans SC | 2.004 (`Sans2.004` release) | SIL OFL 1.1 | `licenses/noto-sans-sc-OFL.txt` |

Typst also embeds DejaVu Sans Mono, New Computer Modern, New Computer Modern
Math and Libertinus Serif inside its own binary; Pica's template uses DejaVu
Sans Mono and New Computer Modern Math from there. Their licences (Bitstream
Vera / public-domain DejaVu changes, GUST Font License, SIL OFL 1.1) are those
of the upstream `typst-assets` crate bundled in Typst 0.15.1; the
`typst-NOTICE` file lists Typst's own third-party code.

Exact upstream archives, URLs and SHA-256 digests are recorded in
`export-runtime/manifest.toml`.
