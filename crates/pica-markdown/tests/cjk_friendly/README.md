# CJK-friendly emphasis fixtures

`fixtures.json` holds the test cases of the CommonMark CJK-friendly amendments
(<https://github.com/tats-u/markdown-cjk-friendly>, CommonMark issue #650):
the Markdown input of each `testcases/*.md` file and the HTML that the
reference implementation produces for it.

| Case | Input | Expected HTML from |
| --- | --- | --- |
| `strong` | `testcases/strong.md` | `markdown-it-cjk-friendly` snapshot |
| `korean` | `testcases/korean.md` | `markdown-it-cjk-friendly` snapshot |
| `pseudo-emoji` | `testcases/pseudo-emoji.md` | `markdown-it-cjk-friendly` snapshot |
| `non-bmp` | `testcases/non-bmp.md` | `markdown-it-cjk-friendly` snapshot |
| `underscore-cjk-punct` | `testcases/underscore-cjk-punct.md` | `markdown-it-cjk-friendly` snapshot |
| `readme` | the ` ```md ` block of the project `README.md` | `markdown-it-cjk-friendly` snapshot |
| `gfm-strikethrough` | `testcases/gfm-strikethrough.md` | `micromark-extension-cjk-friendly-gfm-strikethrough` snapshot |

The expected HTML is the committed Vitest snapshot of each package, decoded
from its template literal; the inputs are unmodified. The `readme` input is
the example block of the project README, which the snapshot test renders
through the same code path.

`testcases/gfm-non-cjk.md` is not a case here: it asserts that the amendments
change nothing for non-CJK GFM, which `cjk_friendly.rs` checks directly against
the strict dialect instead of against recorded HTML.

Copyright (c) 2024 Tatsunori Uchino, and authors and contributors of original
packages. The test cases and snapshots are redistributed under the MIT licence
of that project (<https://github.com/tats-u/markdown-cjk-friendly/blob/main/LICENSE>).
The amendment specification itself is licensed CC BY-SA 4.0
(<https://github.com/tats-u/markdown-cjk-friendly/blob/main/LICENSE-spec>).
