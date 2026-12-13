//! Unit tests that reach inside the sanitiser.

// Tests may unwrap and panic freely.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use proptest::prelude::*;

use super::{analyse, apply_fixes, sanitize_html};

const PIECES: &[&str] = &[
    "<",
    ">",
    "/",
    "=",
    "\"",
    "'",
    " ",
    "\n",
    "\0",
    "x",
    "a ",
    "img ",
    "td ",
    "script",
    "style",
    "textarea",
    "href=",
    "src=",
    "srcset=",
    "cite=",
    "background=",
    "onclick=",
    "style=",
    "color:red",
    "javascript:",
    "&colon;",
    "&#44;",
    "&",
    "<!--",
    "-->",
    "--!>",
    "<!-->",
    "<![CDATA[",
    "<?",
    "<!",
    "</",
    "中",
];

fn html_ish() -> impl Strategy<Value = String> {
    prop::collection::vec(0..PIECES.len(), 0..40)
        .prop_map(|picks| picks.into_iter().map(|i| PIECES[i]).collect())
}

#[test]
fn removing_an_attribute_keeps_the_next_one_separate() {
    for input in [
        "</a =href=''style>",
        "<a onclick=''title='ok'>",
        "<a id onclick=''title='ok'>",
    ] {
        let fixed = apply_fixes(input, &analyse(input));
        assert!(analyse(&fixed).is_empty(), "{input:?} -> {fixed:?}");
        assert!(fixed.starts_with("</a ") || fixed.starts_with("<a "));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    /// The fallback of `sanitize_html` must never be needed: the fixes
    /// alone always produce a fragment that scans clean.
    #[test]
    fn the_fixes_alone_always_scan_clean(fragment in html_ish()) {
        let findings = analyse(&fragment);
        let fixed = apply_fixes(&fragment, &findings);
        prop_assert!(analyse(&fixed).is_empty(), "{:?} -> {:?}", fragment, fixed);
        let sanitised = sanitize_html(&fragment);
        prop_assert_eq!(sanitised.as_ref(), fixed.as_str());
    }
}
