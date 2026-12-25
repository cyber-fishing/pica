//! Unit and randomized invariant tests for clipboard rich HTML / verbatim Markdown paste.

use pica_buffer::{BufferMetadata, BufferOffset, Rope, Selection, SelectionSet};
use pica_workspace::WorkspaceConfig;

use super::*;

fn session(source: &str) -> (DocumentSession, pica_editor::PaneId) {
    let mut doc = DocumentSession::new(
        Rope::from(source),
        BufferMetadata::default(),
        WorkspaceConfig::default().dialect,
    );
    let pane = doc.attach_pane();
    (doc, pane)
}

#[test]
fn renders_html_through_pica_markdown_and_resolves_live_html_paste() {
    let (mut doc, pane_id) = session("hello ");
    doc.pane_mut(pane_id)
        .expect("pane")
        .set_selections(SelectionSet::single(Selection::caret(BufferOffset::new(6))));
    let html = render_selection_html(&doc, "**世界 🙂**");
    assert!(html.contains("<strong>世界 🙂</strong>"));

    let clip = ClipboardContent::new("世界 🙂").with_html(html);
    let pane = doc.pane(pane_id).expect("pane");
    match resolve_paste(&doc, pane, ProjectionPolicy::LiveWysiwyg, true, true, &clip) {
        PasteOutcome::Transaction {
            transaction,
            warning,
        } => {
            assert!(warning.is_none());
            assert!(
                transaction
                    .edits
                    .iter()
                    .any(|e| e.replacement.contains("**世界 🙂**"))
            );
        }
        other => panic!("expected HTML transaction, got {other:?}"),
    }
}

#[test]
fn raw_source_prefers_plain_text_over_html() {
    let (doc, pane_id) = session("");
    let pane = doc.pane(pane_id).expect("pane");
    let clip = ClipboardContent::new("plain").with_html("<strong>bold</strong>");
    match resolve_paste(&doc, pane, ProjectionPolicy::RawSource, true, true, &clip) {
        PasteOutcome::Transaction { transaction, .. } => {
            assert_eq!(transaction.edits[0].replacement, "plain");
        }
        other => panic!("expected plain transaction, got {other:?}"),
    }
}

#[test]
fn plain_paste_bypasses_html_and_latex_normalization() {
    let (doc, pane_id) = session("");
    let pane = doc.pane(pane_id).expect("pane");
    let clip = ClipboardContent::new("\\(x_1\\)").with_html("<strong>bold</strong>");
    match resolve_plain_paste(&doc, pane, &clip) {
        PasteOutcome::Transaction { transaction, .. } => {
            assert_eq!(transaction.edits[0].replacement, "\\(x_1\\)");
        }
        other => panic!("expected raw plain transaction, got {other:?}"),
    }
}

#[test]
fn pasting_url_onto_selected_text_wraps_as_markdown_link() {
    let (mut doc, pane_id) = session("查看 排版文档 🙂 详情\n");
    let start = "查看 ".len();
    let end = start + "排版文档 🙂".len();
    doc.pane_mut(pane_id)
        .expect("pane")
        .set_selections(SelectionSet::single(Selection::new(
            BufferOffset::new(start),
            BufferOffset::new(end),
        )));
    let clip = ClipboardContent::new("https://example.com/docs");
    let pane = doc.pane(pane_id).expect("pane");
    match resolve_paste(&doc, pane, ProjectionPolicy::LiveWysiwyg, true, true, &clip) {
        PasteOutcome::Transaction { transaction, .. } => {
            doc.commit(
                Some(pane_id),
                &transaction,
                None,
                pica_buffer::Timestamp::from_millis(0),
            )
            .expect("commit");
            assert_eq!(
                doc.text().to_string(),
                "查看 [排版文档 🙂](https://example.com/docs) 详情\n"
            );
        }
        other => panic!("expected URL-wrap link transaction, got {other:?}"),
    }
}

#[test]
fn internal_pica_copy_round_trips_verbatim_in_live_mode() {
    let source = concat!(
        "---\n",
        "title: Demo\n",
        "---\n\n",
        "> [!WARNING] Title\n",
        "> quoted body\n\n",
        "text[^1] H<sub>2</sub>O <kbd>Ctrl</kbd> <!-- note --> H~2~O 10^6^ [[Other Note]]\n\n",
        ":::fold Title\n",
        "inside\n",
        ":::\n\n",
        "[^1]: the note\n",
    );
    let (mut doc, pane_id) = session(source);
    doc.pane_mut(pane_id)
        .expect("pane")
        .set_selections(SelectionSet::single(Selection::new(
            BufferOffset::ZERO,
            BufferOffset::new(source.len()),
        )));
    let html = render_selection_html(&doc, source);
    let clip =
        ClipboardContent::new(source).with_html(format!("{PICA_CLIPBOARD_HTML_MARKER}{html}"));
    let pane = doc.pane(pane_id).expect("pane");
    match resolve_paste(&doc, pane, ProjectionPolicy::LiveWysiwyg, true, true, &clip) {
        PasteOutcome::Transaction {
            transaction,
            warning,
        } => {
            assert!(warning.is_none());
            doc.commit(
                Some(pane_id),
                &transaction,
                None,
                pica_buffer::Timestamp::from_millis(0),
            )
            .expect("commit");
            assert_eq!(doc.text().to_string(), source);
        }
        other => panic!("expected verbatim internal paste, got {other:?}"),
    }
}

#[test]
fn prop_internal_copy_paste_preserves_rendered_html_with_env_seed() {
    let seed_salt = std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0);
    let fragments = [
        "---\ntitle: Note\n---\n\n",
        "> [!NOTE] Heads up\n> **bold** and `code`\n\n",
        "Claim[^a] with $x^2$ and H~2~O and 10^6^.\n\n",
        ":::fold More\ninner line\n:::\n\n",
        "[^a]: Footnote body\n\n",
    ];
    let mut x = 0x6180_2026_u64 ^ seed_salt;
    for _ in 0..16 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let mut src = String::new();
        let count = 2 + (x as usize % 4);
        for k in 0..count {
            let idx = (x.rotate_left((k * 7) as u32) as usize) % fragments.len();
            src.push_str(fragments[idx]);
        }
        let (mut dst, pane_id) = session("");
        let html = render_selection_html(&dst, &src);
        let clip =
            ClipboardContent::new(&src).with_html(format!("{PICA_CLIPBOARD_HTML_MARKER}{html}"));
        let pane = dst.pane(pane_id).expect("pane");
        match resolve_paste(&dst, pane, ProjectionPolicy::LiveWysiwyg, true, true, &clip) {
            PasteOutcome::Transaction { transaction, .. } => {
                dst.commit(
                    Some(pane_id),
                    &transaction,
                    None,
                    pica_buffer::Timestamp::from_millis(0),
                )
                .expect("commit");
                let got = dst.text().to_string();
                assert_eq!(
                    render_selection_html(&dst, &got),
                    html,
                    "seed_salt={seed_salt:#x} src={src:?} got={got:?}"
                );
            }
            other => panic!("expected verbatim paste, got {other:?}"),
        }
    }
}
