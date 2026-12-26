#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::Rope;
use pica_editor::{ProjectionPolicy, ViewportProjection, present_block};
use pica_markdown::{DialectFlags, SyntaxTree};

use super::*;

fn extract_code(markdown: &str, policy: ProjectionPolicy) -> Option<CodeSource> {
    let text = Rope::from(markdown);
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let node = tree.top_level_block(0)?;
    let body = code_body_range(&node)?;
    let map = ViewportProjection::new(&text, &tree, policy, &[], None);
    let block = present_block(&text, &tree, &map, 0)?;
    CodeSource::from_runs(&text, &body, &block.leaves.first()?.runs)
}

#[test]
fn live_and_source_projections_share_identical_extracted_code_and_map_cjk_crlf() {
    let md = "> ```rust\r\n> fn 名() { let s = \"😀\"; }\r\n> ```\r\n";
    let live = extract_code(md, ProjectionPolicy::LiveWysiwyg).expect("live code");
    let source = extract_code(md, ProjectionPolicy::RawSource).expect("raw code");
    assert_eq!(live.content, source.content);
    assert_eq!(live.content.as_ref(), "fn 名() { let s = \"😀\"; }");

    let pos = live.content.find("名").expect("CJK ident");
    let mapped = live.map_scope(&(pos..pos + "名".len()), CodeScope::Function);
    assert_eq!(mapped.len(), 1);
    let expected_start = md.find("名").unwrap();
    assert_eq!(mapped[0].range.start.get(), expected_start);
    assert_eq!(mapped[0].range.end.get(), expected_start + "名".len());
}

#[test]
fn oversized_bodies_and_long_lines_are_rejected_cleanly() {
    let long_line = "x".repeat(MAX_CODE_LINE_BYTES + 1);
    assert!(CodeSource::from_plain(&long_line, BufferOffset::ZERO).is_none());
    let huge = "a\n".repeat(MAX_CODE_BYTES / 2 + 1);
    assert!(CodeSource::from_plain(&huge, BufferOffset::ZERO).is_none());
}

#[test]
fn code_body_range_in_disambiguates_multiple_fences_in_one_container() {
    let md = "> ```rust\r\n> fn alpha() {}\r\n> ```\r\n>\r\n> ```python\r\n> def beta(): pass\r\n> ```\r\n";
    let text = Rope::from(md);
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let node = tree.top_level_block(0).expect("blockquote");
    let map = ViewportProjection::new(&text, &tree, ProjectionPolicy::LiveWysiwyg, &[], None);
    let block = present_block(&text, &tree, &map, 0).expect("presented block");
    let code_leaves: Vec<_> = block
        .leaves
        .iter()
        .filter(|l| {
            matches!(
                l.kind,
                pica_editor::LeafKind::CodeBlock { language: Some(_) }
            )
        })
        .collect();
    assert_eq!(code_leaves.len(), 2);

    let b0 = code_body_range_in(&node, &code_leaves[0].content_range).expect("body 0");
    let b1 = code_body_range_in(&node, &code_leaves[1].content_range).expect("body 1");
    let s0 = CodeSource::from_runs(&text, &b0, &code_leaves[0].runs).expect("src 0");
    let s1 = CodeSource::from_runs(&text, &b1, &code_leaves[1].runs).expect("src 1");
    assert_eq!(s0.content.as_ref(), "fn alpha() {}");
    assert_eq!(s1.content.as_ref(), "def beta(): pass");
}

#[test]
fn map_scope_binary_search_handles_many_quoted_segments() {
    let mut md = String::from("> ```rust\n");
    for i in 0..100 {
        md.push_str(&format!("> let v{i:02} = {i:02};\n"));
    }
    md.push_str("> ```\n");
    let src = extract_code(&md, ProjectionPolicy::LiveWysiwyg).expect("quoted code");
    assert!(src.segments.len() >= 100);

    // Start token.
    let start_pos = src.content.find("v00").expect("v00");
    let start_mapped = src.map_scope(&(start_pos..start_pos + 3), CodeScope::Variable);
    assert_eq!(start_mapped.len(), 1);
    assert_eq!(
        &md[start_mapped[0].range.start.get()..start_mapped[0].range.end.get()],
        "v00"
    );

    // Middle token spanning a line break across a `> ` container prefix.
    let mid_start = src.content.find("50;").expect("50;");
    let mid_end = mid_start + "50;\nlet v51".len();
    let mid_mapped = src.map_scope(&(mid_start..mid_end), CodeScope::Variable);
    assert_eq!(mid_mapped.len(), 2);
    assert_eq!(
        &md[mid_mapped[0].range.start.get()..mid_mapped[0].range.end.get()],
        "50;\n"
    );
    assert_eq!(
        &md[mid_mapped[1].range.start.get()..mid_mapped[1].range.end.get()],
        "let v51"
    );

    // End token.
    let end_pos = src.content.find("v99").expect("v99");
    let end_mapped = src.map_scope(&(end_pos..end_pos + 3), CodeScope::Variable);
    assert_eq!(end_mapped.len(), 1);
    assert_eq!(
        &md[end_mapped[0].range.start.get()..end_mapped[0].range.end.get()],
        "v99"
    );

    // Out-of-range and empty spans return empty results.
    let len = src.content.len();
    assert!(
        src.map_scope(&(len + 5..len + 10), CodeScope::Keyword)
            .is_empty()
    );
    assert!(src.map_scope(&(10..10), CodeScope::Keyword).is_empty());
}

#[cfg(feature = "syntax-highlighting")]
mod enabled_tests {
    use super::*;
    use crate::test_support::wait_until;

    fn settle(store: &HighlightStore) {
        wait_until(10, 2, "highlight store settle", || {
            store.poll();
            store.is_settled()
        });
        store.poll();
    }

    #[test]
    fn mainstream_languages_emit_valid_utf8_scopes() {
        let samples = [
            (
                "rust",
                "// 注释 😀\r\nfn main() { let x = 42; }\r\n",
                CodeScope::Comment,
            ),
            (
                "python",
                "# 注释\ndef greet(name):\n    return f\"{name}\"\n",
                CodeScope::Keyword,
            ),
            (
                "javascript",
                "const greet = (name) => `你好 ${name}`;\nexport default greet;",
                CodeScope::Keyword,
            ),
            (
                "jsx",
                "const App = () => <div className=\"hi\">你好</div>;",
                CodeScope::Keyword,
            ),
            (
                "typescript",
                "interface User { id: number; name: string; } // 中文\nconst u: User = { id: 1, name: \"😀\" };",
                CodeScope::Keyword,
            ),
            (
                "json",
                "{\"键\": \"值😀\", \"count\": 7}",
                CodeScope::Number,
            ),
            (
                "bash",
                "#!/usr/bin/env bash\nexport PATH=\"$HOME/bin\"\necho \"hi\"",
                CodeScope::String,
            ),
            (
                "sql",
                "-- query\nSELECT id, name FROM users WHERE active = TRUE;",
                CodeScope::Keyword,
            ),
            (
                "go",
                "package main\nfunc add(a int, b int) int { return a + b }",
                CodeScope::Keyword,
            ),
            (
                "c",
                "#include <stdio.h>\n/* 注释 */\nint main(void) { return 0; }",
                CodeScope::Keyword,
            ),
            (
                "cpp",
                "#include <vector>\n// 注释\nint main() { return 0; }",
                CodeScope::Comment,
            ),
            (
                "html",
                "<!-- hi --><div class=\"card\">你好</div>",
                CodeScope::Tag,
            ),
            (
                "css",
                "@media screen { .btn { color: #ff00aa; width: 12px; } }",
                CodeScope::Property,
            ),
            (
                "yaml",
                "name: pica # comment\nversion: 2\nenabled: true",
                CodeScope::Property,
            ),
            (
                "toml",
                "[package]\nname = \"pica\"\nversion = 1",
                CodeScope::String,
            ),
            (
                "markdown",
                "# Title\n> quote\nuse `code` here",
                CodeScope::Keyword,
            ),
            (
                "diff",
                "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new",
                CodeScope::String,
            ),
            (
                "dockerfile",
                "FROM rust:1.92\nWORKDIR /app\nRUN cargo build",
                CodeScope::Keyword,
            ),
            (
                "makefile",
                "# build\nall:\n\t$(CC) main.c",
                CodeScope::Comment,
            ),
            ("latex", "% eq\n\\frac{1}{2} + $x$", CodeScope::Comment),
            (
                "wgsl",
                "@vertex fn vs_main() -> vec4f { return vec4f(0.0); }",
                CodeScope::Keyword,
            ),
            (
                "kotlin",
                "data class Note(val title: String)",
                CodeScope::Keyword,
            ),
            (
                "swift",
                "struct Doc { let id: Int = 1 }",
                CodeScope::Keyword,
            ),
            (
                "zig",
                "pub fn main() void { const x: u32 = 42; }",
                CodeScope::Keyword,
            ),
            (
                "haskell",
                "-- fib\nfib :: Int -> Int\nfib n = n",
                CodeScope::Comment,
            ),
            (
                "lua",
                "-- greet\nlocal function hi() return \"ok\" end",
                CodeScope::Keyword,
            ),
            (
                "ruby",
                "def greet(name)\n  \"hi #{name}\"\nend",
                CodeScope::Keyword,
            ),
            (
                "php",
                "<?php $x = 1; function run() { return true; }",
                CodeScope::Keyword,
            ),
            (
                "hcl",
                "resource \"aws_s3_bucket\" \"b\" { acl = \"private\" }",
                CodeScope::String,
            ),
            (
                "graphql",
                "type Query { note(id: ID!): String }",
                CodeScope::Keyword,
            ),
            (
                "protobuf",
                "syntax = \"proto3\"; message Note { string id = 1; }",
                CodeScope::Keyword,
            ),
            (
                "solidity",
                "contract Vault { uint256 public balance; }",
                CodeScope::Keyword,
            ),
            (
                "elixir",
                "defmodule App do\n  def run, do: :ok\nend",
                CodeScope::Keyword,
            ),
            (
                "clojure",
                "; sum\n(defn add [a b] (+ a b))",
                CodeScope::Comment,
            ),
        ];
        for (lang, code, expected) in samples {
            let spans = highlight_sync(lang, code).expect("rune-highlights language highlights");
            assert!(!spans.is_empty(), "{lang} emitted no spans");
            assert!(
                spans.iter().any(|s| s.scope == expected),
                "{lang} missing expected {expected:?}: {spans:?}"
            );
            for span in &spans {
                assert!(span.range.start < span.range.end);
                assert!(span.range.end <= code.len());
                assert!(code.is_char_boundary(span.range.start));
                assert!(code.is_char_boundary(span.range.end));
            }
        }
        assert_eq!(canonical_language("unknown-lang"), None);
        assert_eq!(canonical_language("plain"), None);
        assert_eq!(canonical_language("text"), None);
        assert_eq!(canonical_language(""), None);
    }

    #[test]
    fn custom_aliases_and_rune_highlights_catalog_produce_non_empty_valid_spans() {
        let alias_samples = [
            (
                "postgres",
                "sql",
                "SELECT id FROM users WHERE active = TRUE;",
            ),
            ("mysql", "sql", "SELECT count(*) FROM notes;"),
            (
                "sqlite",
                "sql",
                "CREATE TABLE docs (id INTEGER PRIMARY KEY);",
            ),
            ("fish", "fish", "set -x PATH $HOME/bin\necho \"hello\""),
            ("ksh", "shellscript", "export FOO=\"bar\"\necho $FOO"),
            (
                "plist",
                "xml",
                "<?xml version=\"1.0\"?><plist><dict><key>K</key><string>V</string></dict></plist>",
            ),
            (
                "xaml",
                "xml",
                "<Grid xmlns=\"http://schemas.microsoft.com/winfx/2006/xaml\"><TextBlock Text=\"Hi\"/></Grid>",
            ),
            ("racket", "common-lisp", "; sum\n(define (add a b) (+ a b))"),
            (
                "elisp",
                "common-lisp",
                "; greet\n(defun pica-hi () \"hello\")",
            ),
            ("nasm", "asm", "; entry\nmov eax, 1\nret"),
            (
                "wast",
                "wasm",
                "(module (func (export \"add\") (result i32) (i32.const 42)))",
            ),
            (
                "bazel",
                "python",
                "def rule_fn(name):\n    return name + \"_bin\"",
            ),
            (
                "starlark",
                "python",
                "load(\"@rules//defs.bzl\", \"pkg\")\nx = 1",
            ),
            ("ini", "ini", "[core]\neditor = \"pica\"\ntabs = 4"),
            ("dotenv", "dotenv", "PICA_THEME = \"dark\"\nPORT = 8080"),
            ("properties", "ini", "app.name = \"pica\"\napp.port = 8080"),
        ];
        for (alias, expected_canonical, code) in alias_samples {
            assert_eq!(
                canonical_language(alias),
                Some(expected_canonical),
                "alias {alias} should map to {expected_canonical}"
            );
            let spans = highlight_sync(alias, code).expect("alias highlights");
            assert!(!spans.is_empty(), "alias {alias} emitted no spans");
            for span in &spans {
                assert!(span.range.start < span.range.end);
                assert!(span.range.end <= code.len());
                assert!(code.is_char_boundary(span.range.start));
                assert!(code.is_char_boundary(span.range.end));
            }
        }

        // Verify rune-highlights exposes at least 75 distinct canonical languages.
        let unique: std::collections::HashSet<&'static str> = rune_highlights::Lang::all()
            .filter_map(|lang| canonical_language(lang.name()))
            .collect();
        assert!(
            unique.len() >= 75,
            "expected at least 75 canonical languages, got {}",
            unique.len()
        );
    }

    #[test]
    fn async_store_caches_across_revisions_and_wakes_host() {
        let store = HighlightStore::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        store.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        let source =
            CodeSource::from_plain("fn hello() -> u32 { 7 }", BufferOffset::new(10)).unwrap();
        let (key, slot) = store
            .lookup(&source, "rs", Revision::new(1))
            .expect("Rust supported");
        assert_eq!(slot, HighlightSlot::Pending);

        settle(&store);
        assert!(wakes.load(Ordering::SeqCst) >= 1);
        assert_eq!(store.stats().ready, 1);

        let spans = store.spans_for_source(&source, "rust", Revision::new(99));
        assert!(!spans.is_empty());
        assert!(spans.iter().all(|s| s.range.start.get() >= 10));
        assert!(store.failure(&key).is_none());

        store.clear();
        assert_eq!(store.stats().ready, 0);
    }

    #[test]
    fn advance_revision_cancels_stale_pending_jobs() {
        let store = HighlightStore::new();
        let source = CodeSource::from_plain("fn old() {}", BufferOffset::ZERO).unwrap();
        let _ = store.lookup(&source, "rust", Revision::new(1));
        store.advance_revision(Revision::new(2));
        assert_eq!(store.stats().cancelled, 1);
        assert_eq!(store.stats().pending, 0);
        settle(&store);
        assert_eq!(
            store.stats().ready,
            0,
            "cancelled job must not populate cache when it lands"
        );
    }

    #[test]
    fn owner_scoped_revision_cancellation_preserves_siblings_reuses_ready_and_limits_wakes() {
        let store = HighlightStore::new();
        let wakes = Arc::new(AtomicUsize::new(0));
        store.install_waker({
            let wakes = Arc::clone(&wakes);
            Arc::new(move || {
                wakes.fetch_add(1, Ordering::SeqCst);
            })
        });

        let dir = tempfile::TempDir::new().unwrap();
        std::fs::write(dir.path().join("a.md"), "# A\n").unwrap();
        std::fs::write(dir.path().join("b.md"), "# B\n").unwrap();
        let mut ws = pica_workspace::WorkspaceSession::open(
            dir.path(),
            pica_workspace::WorkspaceConfig::default(),
        )
        .unwrap();
        let doc_a = ws.open_document(&ws.resolve("a.md").unwrap()).unwrap();
        let doc_b = ws.open_document(&ws.resolve("b.md").unwrap()).unwrap();

        // Pre-populate a content-addressed Ready entry that must survive revision advances.
        let reusable =
            CodeSource::from_plain("fn shared_ready() -> usize { 42 }", BufferOffset::ZERO)
                .unwrap();
        let _ = store.lookup_for_owner(doc_a, &reusable, "rust", Revision::new(1));
        settle(&store);
        assert_eq!(store.stats().ready, 1);
        wakes.store(0, Ordering::SeqCst);

        // Simulate a slow in-flight pending job for doc_a (exclusive), doc_b (exclusive),
        // and a shared pending job waited on by BOTH doc_a and doc_b.
        let large_body = format!(
            "// 中文注释 😀\r\n{}",
            "fn compute(x: usize) -> usize { x + 1 }\r\n".repeat(400)
        );
        let src_a = CodeSource::from_plain(&large_body, BufferOffset::ZERO).unwrap();
        let src_b = CodeSource::from_plain(
            "fn sibling_doc() -> &'static str { \"你好😀\" }\r\n",
            BufferOffset::ZERO,
        )
        .unwrap();
        let src_shared =
            CodeSource::from_plain("fn shared_pending() { let x = 9; }", BufferOffset::ZERO)
                .unwrap();

        let _ = store.lookup_for_owner(doc_a, &src_a, "rust", Revision::new(2));
        let _ = store.lookup_for_owner(doc_b, &src_b, "rust", Revision::new(1));
        let _ = store.lookup_for_owner(doc_a, &src_shared, "rust", Revision::new(2));
        let _ = store.lookup_for_owner(doc_b, &src_shared, "rust", Revision::new(1));

        // Advance ONLY doc_a to revision 3: doc_a's exclusive pending job cancels,
        // while doc_b's job and the shared pending job stay alive, and Ready cache stays intact.
        store.advance_owner_revision(doc_a, Revision::new(3));
        assert_eq!(store.stats().cancelled, 1);
        assert_eq!(store.stats().ready, 1);

        settle(&store);
        // doc_b's exclusive job + shared job landed; cancelled src_a must NOT be cached.
        let (_, slot_b) = store
            .lookup_for_owner(doc_b, &src_b, "rust", Revision::new(1))
            .expect("rust supported");
        assert!(matches!(slot_b, HighlightSlot::Ready(_)));
        let (_, slot_shared) = store
            .lookup_for_owner(doc_b, &src_shared, "rust", Revision::new(1))
            .expect("rust supported");
        assert!(matches!(slot_shared, HighlightSlot::Ready(_)));
        let (_, slot_reusable) = store
            .lookup_for_owner(doc_a, &reusable, "rust", Revision::new(99))
            .expect("rust supported");
        assert!(matches!(slot_reusable, HighlightSlot::Ready(_)));

        // Rapid typing in doc_a: each new revision cancels the previous revision's pending job.
        let wakes_before_typing = wakes.load(Ordering::SeqCst);
        let mut last_src = None;
        for step in 4_u64..18 {
            let code =
                format!("// 键入 {step} 😀\r\nfn step_{step}(v: u64) -> u64 {{ v + {step} }}\r\n");
            let src = CodeSource::from_plain(&code, BufferOffset::new(12)).unwrap();
            store.advance_owner_revision(doc_a, Revision::new(step));
            let _ = store.lookup_for_owner(doc_a, &src, "rust", Revision::new(step));
            assert!(
                store.stats().pending <= 1,
                "rapid typing must never accumulate unbounded pending jobs"
            );
            last_src = Some(src);
        }
        let cancelled_after_typing = store.stats().cancelled;
        assert!(cancelled_after_typing >= 2);
        settle(&store);
        let final_src = last_src.expect("final source");
        let (_, final_slot) = store
            .lookup_for_owner(doc_a, &final_src, "rust", Revision::new(17))
            .expect("rust supported");
        assert!(matches!(final_slot, HighlightSlot::Ready(_)));

        // Verify poll_deferred never synchronously calls waker.
        let wakes_before_poll = wakes.load(Ordering::SeqCst);
        assert!(!store.poll_deferred(true));
        assert_eq!(wakes.load(Ordering::SeqCst), wakes_before_poll);
        assert!(wakes_before_poll >= wakes_before_typing);

        // Closing doc_a cancels any exclusive pending job for doc_a while keeping Ready entries.
        let closing_src =
            CodeSource::from_plain("fn closing_only() -> i32 { 12345 }", BufferOffset::ZERO)
                .unwrap();
        let _ = store.lookup_for_owner(doc_a, &closing_src, "rust", Revision::new(18));
        let ready_before_close = store.stats().ready;
        store.cancel_owner(doc_a);
        assert_eq!(store.stats().pending, 0);
        assert_eq!(store.stats().ready, ready_before_close);
        settle(&store);
        assert_eq!(store.stats().ready, ready_before_close);
    }
}

#[cfg(not(feature = "syntax-highlighting"))]
#[test]
fn disabled_feature_returns_empty_spans_cleanly() {
    assert_eq!(canonical_language("rust"), None);
    assert_eq!(highlight_sync("rust", "fn main() {}").unwrap(), Vec::new());
    let store = HighlightStore::new();
    let source = CodeSource::from_plain("fn main() {}", BufferOffset::ZERO).unwrap();
    assert!(store.lookup(&source, "rust", Revision::new(1)).is_none());
    assert!(
        store
            .spans_for_source(&source, "rust", Revision::new(1))
            .is_empty()
    );
    assert!(!store.poll());
    assert!(store.is_settled());
}
