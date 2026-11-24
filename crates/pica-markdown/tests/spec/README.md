# CommonMark spec corpus

`spec.json` is the official example list of the CommonMark specification,
version **0.31.2**, downloaded unmodified from
<https://spec.commonmark.org/0.31.2/spec.json>.

It contains all 652 examples (section, Markdown input and expected HTML).
The `pica-markdown` tests use the Markdown inputs as a corpus for the
lossless, block-structure and incremental-equivalence checks.

The CommonMark specification and its examples are © John MacFarlane and
licensed under the Creative Commons Attribution-ShareAlike 4.0 International
licence (CC BY-SA 4.0, <https://creativecommons.org/licenses/by-sa/4.0/>).

`known_failures.txt` is the ratchet of `tests/spec_html.rs`: the numbers of
the examples whose HTML output differs from the expected `html`, one per line.
The test fails when the set of failing examples differs from the file in
either direction, so a regression and an unrecorded fix are both caught. The
file is empty: all 652 examples pass.
