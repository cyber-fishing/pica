//! Host-side LaTeX and Mermaid diagnostics over the shared CST.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_markdown::{DiagnosticCode, DiagnosticSeverity};
use pica_workspace::{WorkspaceConfig, WorkspaceSession};

fn diagnostics(source: &str) -> (String, pica_markdown::DiagnosticSet) {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("note.md"), source).unwrap();
    let mut workspace = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    let id = workspace
        .open_document(&workspace.resolve("note.md").unwrap())
        .unwrap();
    let set = workspace.diagnostics_with_resources(id);
    (source.to_owned(), set)
}

#[test]
fn latex_errors_map_to_utf8_body_offsets() {
    let source = "Before $\\text{中文🙂} + \\frac{1}$ and after\n";
    let (source, set) = diagnostics(source);
    let found: Vec<_> = set
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::Vmd201)
        .collect();
    assert_eq!(found.len(), 1, "{set:?}");
    assert_eq!(found[0].severity, DiagnosticSeverity::Error);
    assert!(found[0].span.start >= found[0].owning_block.start);
    assert!(found[0].span.end <= found[0].owning_block.end);
    assert!(source.is_char_boundary(found[0].span.start.get()));
    assert!(source.is_char_boundary(found[0].span.end.get()));

    for valid in [
        "$\\frac{1}{2} + \\alpha$\n",
        "$$\n\\begin{aligned}\na &= 1\\\\\nb &= 2\n\\end{aligned}\n$$\n",
        "$100 and $200\n",
    ] {
        let (_, set) = diagnostics(valid);
        assert!(
            !set.iter().any(|d| d.code == DiagnosticCode::Vmd201),
            "{valid:?}: {set:?}"
        );
    }
}

#[test]
fn parenthesized_inline_math_is_checked_inside_a_quote() {
    let (_, set) = diagnostics("> 中文开头\r\n> 继续 \\(\\frac{1}\\) 并结束\r\n");
    assert_eq!(
        set.iter()
            .filter(|d| d.code == DiagnosticCode::Vmd201)
            .count(),
        1
    );
}

#[test]
fn mermaid_errors_map_to_the_source_line_after_crlf_and_cjk() {
    let source =
        "Intro\r\n\r\n```mermaid\r\nflowchart TD\r\n  甲[开始] --> 乙[结束]\r\n  -->\r\n```\r\n";
    let (source, set) = diagnostics(source);
    let found: Vec<_> = set
        .iter()
        .filter(|diagnostic| diagnostic.code == DiagnosticCode::Vmd202)
        .collect();
    assert_eq!(found.len(), 1, "{set:?}");
    let line = found[0]
        .args
        .iter()
        .find(|(key, _)| key == "line")
        .map(|(_, value)| value.as_str());
    assert_eq!(line, Some("3"));
    let at = found[0].span.start.get();
    assert!(source.is_char_boundary(at));
    assert_eq!(&source[..at].matches('\n').count(), &5);

    for valid in [
        "```mermaid\nflowchart LR\n  A[中文🙂] --> B[Done]\n```\n",
        "```mermaid\nsequenceDiagram\n  Alice->>Bob: Hello\n```\n",
        "```rust\nfn main() { println!(\"not mermaid\"); }\n```\n",
    ] {
        let (_, set) = diagnostics(valid);
        assert!(
            !set.iter().any(|d| d.code == DiagnosticCode::Vmd202),
            "{valid:?}: {set:?}"
        );
    }
}
