//! Raw-text harness for the Format Document tests. The command notation of
//! `commands_support` reserves `|` for the caret, which tables need.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{BufferMetadata, LineEnding, Rope};
use pica_editor::format::format_document;
use pica_editor::{DocumentSession, PaneId};
use pica_markdown::DialectFlags;

/// A session over `text` with one pane.
pub fn session(text: &str) -> (DocumentSession, PaneId) {
    let line_ending = if text.contains("\r\n") {
        LineEnding::Crlf
    } else {
        LineEnding::Lf
    };
    let mut session = DocumentSession::new(
        Rope::from(text),
        BufferMetadata {
            has_bom: false,
            line_ending,
        },
        DialectFlags::pica(),
    );
    let pane = session.attach_pane();
    (session, pane)
}

/// The document text after one Format Document pass (the input when it
/// changes nothing), plus whether a transaction was produced.
pub fn formatted(text: &str) -> (String, bool) {
    let (mut session, pane) = session(text);
    let Some(transaction) = format_document(&session, session.pane(pane).unwrap()) else {
        return (text.to_owned(), false);
    };
    session
        .commit(
            Some(pane),
            &transaction,
            None,
            pica_buffer::Timestamp::from_millis(1),
        )
        .unwrap();
    (session.text().to_string(), true)
}

/// Asserts that `input` formats to `expected` in LF and CRLF, and that the
/// result is a fixed point.
pub fn check(input: &str, expected: &str) {
    for crlf in [false, true] {
        let to = |s: &str| {
            if crlf {
                s.replace('\n', "\r\n")
            } else {
                s.to_owned()
            }
        };
        let (got, _) = formatted(&to(input));
        assert_eq!(got, to(expected), "input {input:?} (crlf: {crlf})");
        let (again, changed) = formatted(&got);
        assert_eq!(again, got, "not idempotent: {input:?}");
        assert!(!changed, "second pass produced a transaction: {input:?}");
    }
}

/// Asserts that `input` is already formatted.
pub fn check_same(input: &str) {
    check(input, input);
}
