//! Suspicious unmatched inline delimiters (`VMD003`/`VMD004`).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod diagnostics_support;

use diagnostics_support::{apply, codes, with_code};
use pica_markdown::{CodeActionKind, DiagnosticCode};

#[test]
fn unmatched_delimiters_have_precise_non_cascading_fixes() {
    for (text, code, fixed) in [
        (
            "Use `代码🙂 here\n",
            DiagnosticCode::Vmd003,
            "Use \\`代码🙂 here\n",
        ),
        (
            "Euler: $x + 中文🙂\n",
            DiagnosticCode::Vmd004,
            "Euler: \\$x + 中文🙂\n",
        ),
        ("$$\n", DiagnosticCode::Vmd002, "$$\n"),
    ] {
        let found = with_code(text, code);
        if code == DiagnosticCode::Vmd002 {
            continue;
        }
        assert_eq!(found.len(), 1, "{text:?}: {found:?}");
        assert_eq!(
            &text[found[0].span.start.get()..found[0].span.end.get()],
            if code == DiagnosticCode::Vmd003 {
                "`"
            } else {
                "$"
            }
        );
        let action = found[0]
            .fixes
            .iter()
            .find(|fix| fix.kind == CodeActionKind::EscapeInlineDelimiter)
            .unwrap();
        assert!(action.is_preferred);
        assert_eq!(apply(text, action), fixed);
        assert!(!codes(fixed).contains(&code.as_str()), "{fixed:?}");
    }
}

#[test]
fn valid_inline_constructs_currency_and_literal_delimiters_do_not_warn() {
    for text in [
        "`code` and ``a ` b``\n",
        "$x$ and $$x + y$$\n",
        "\\(x + y\\)\n",
        "$100, $200 and $9.99\n",
        "Cost: $ 100; shell prompt: $\n",
        "escaped \\`tick and \\$math\n",
        "unmatched * and _ and ~ remain legal text\n",
        "[x](literal-backtick-%60-and-dollar-$)\n",
    ] {
        let actual = codes(text);
        assert!(
            !actual.contains(&"VMD003") && !actual.contains(&"VMD004"),
            "{text:?}: {actual:?}; math={:?}",
            with_code(text, DiagnosticCode::Vmd004)
        );
    }
}

#[test]
fn delimiters_inside_literal_blocks_are_not_scanned_as_prose() {
    let text = "```text\n` $x\n```\n\n$$\n` $x\n$$\n";
    let actual = codes(text);
    assert_eq!(actual, Vec::<&str>::new());
}
