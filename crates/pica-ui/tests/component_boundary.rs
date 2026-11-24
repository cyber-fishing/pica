//! Mechanical guard for the chrome component layer
//! (`docs/adr/0001-ui-component-layer.zh-CN.md`).
//!
//! 1. Only `src/components/` names the third-party component stack
//!    (`gpui_kit`, `gpui_component`, `gpui_base`). Feature code, examples and
//!    the desktop app use the Pica types it re-exports, so the library can be
//!    upgraded or replaced behind one boundary. Integration tests may use
//!    `gpui_kit::test` helpers to drive windows.
//! 2. Nowhere in the crate or the app may code reach the library's rich-text
//!    views, Markdown/HTML renderers, syntax highlighter or multi-line and
//!    code-editor inputs: pica-markdown is the only Markdown parser
//!    (invariant 3) and `EditorView` the only document editor (invariant 6).
//!    `clippy.toml` bans the concrete items; this scan also catches the type
//!    aliases (`EditorState`, `TextareaState`) clippy cannot see through.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::path::{Path, PathBuf};

/// Crate paths only the component layer may name.
const COMPONENT_CRATES: &[&str] = &["gpui_kit", "gpui_component", "gpui_base"];

/// Library items that would add a second Markdown parser or document editor.
const FORBIDDEN_WORDS: &[&str] = &[
    "TextView",
    "TextViewState",
    "MarkdownNode",
    "markdown_ast",
    "SyntaxHighlighter",
    "EditorState",
    "EditorMode",
    "TextareaState",
    "TextareaMode",
    "Textarea",
];

/// Builder calls that turn a chrome field into a document editor.
const FORBIDDEN_CALLS: &[&str] = &[".multi_line(", ".code_editor(", ".auto_grow("];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries {
        let path = entry.expect("readable directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// Every Rust file of pica-ui and the desktop app, with whether it lives in
/// the component layer and whether it is an integration test.
fn scanned_files() -> Vec<(PathBuf, bool, bool)> {
    let crate_dir = manifest_dir();
    let components = crate_dir.join("src").join("components");
    let tests = crate_dir.join("tests");
    let mut files = Vec::new();
    for dir in ["src", "examples", "tests", "benches"] {
        rust_files(&crate_dir.join(dir), &mut files);
    }
    rust_files(&crate_dir.join("../../apps"), &mut files);
    files
        .into_iter()
        .filter(|path| !path.ends_with("component_boundary.rs"))
        .map(|path| {
            let in_components = path.starts_with(&components);
            let is_test = path.starts_with(&tests);
            (path, in_components, is_test)
        })
        .collect()
}

/// Whether `word` occurs in `line` as a whole identifier.
fn has_word(line: &str, word: &str) -> bool {
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    line.match_indices(word).any(|(at, _)| {
        let before = line[..at].chars().next_back();
        let after = line[at + word.len()..].chars().next();
        !before.is_some_and(is_ident) && !after.is_some_and(is_ident)
    })
}

/// The code part of a line: everything before a `//` comment.
fn code(line: &str) -> &str {
    line.find("//").map_or(line, |at| &line[..at])
}

#[test]
fn the_scan_sees_the_component_layer_and_the_feature_code() {
    let files = scanned_files();
    assert!(
        files.iter().any(|(_, in_components, _)| *in_components),
        "no component files found; the scan roots are stale"
    );
    assert!(
        files
            .iter()
            .any(|(path, in_components, is_test)| !in_components
                && !is_test
                && path.ends_with("shell/launch.rs")),
        "the shell was not scanned; the scan roots are stale"
    );
    assert!(has_word("let x: Entity<EditorState>;", "EditorState"));
    assert!(!has_word("let x: EditorStateful;", "EditorState"));
    assert_eq!(code("use x; // gpui_kit"), "use x; ");
}

#[test]
fn only_the_component_layer_names_the_component_library() {
    let mut violations = Vec::new();
    for (path, in_components, is_test) in scanned_files() {
        if in_components || is_test {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("readable source");
        for (number, line) in text.lines().enumerate() {
            for name in COMPONENT_CRATES {
                if has_word(code(line), name) {
                    violations.push(format!("{}:{}: {name}", path.display(), number + 1));
                }
            }
        }
    }
    assert!(
        violations.is_empty(),
        "use `pica_ui::components` instead of the library directly:\n{}",
        violations.join("\n")
    );
}

#[test]
fn no_code_reaches_the_library_text_views_or_editors() {
    let mut violations = Vec::new();
    for (path, _, _) in scanned_files() {
        let text = std::fs::read_to_string(&path).expect("readable source");
        for (number, line) in text.lines().enumerate() {
            let line = code(line);
            let words = FORBIDDEN_WORDS.iter().filter(|word| has_word(line, word));
            let calls = FORBIDDEN_CALLS.iter().filter(|call| line.contains(**call));
            for item in words.chain(calls) {
                violations.push(format!("{}:{}: {item}", path.display(), number + 1));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "documents are parsed only by pica-markdown and edited only by EditorView \
         (invariants 3 and 6):\n{}",
        violations.join("\n")
    );
}
