#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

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

#[cfg(feature = "syntax-highlighting")]
mod enabled_tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    fn settle(store: &HighlightStore) {
        let start = Instant::now();
        while !store.is_settled() {
            store.poll();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "highlight store did not settle"
            );
            thread::sleep(Duration::from_millis(2));
        }
        store.poll();
    }

    #[test]
    fn all_four_bundled_grammars_emit_valid_utf8_scopes() {
        for (lang, code, expected) in [
            (
                "rs",
                "// 注释 😀\r\nfn main() { let x = 42; }\r\n",
                CodeScope::Comment,
            ),
            (
                "jsx",
                "const App = () => <div className=\"hi\">你好</div>;",
                CodeScope::Keyword,
            ),
            (
                "py",
                "# 注释\ndef greet(name):\n    return f\"{name}\"\n",
                CodeScope::Keyword,
            ),
            (
                "json",
                "{\"键\": \"值😀\", \"count\": 7}",
                CodeScope::Number,
            ),
        ] {
            let spans = highlight_sync(lang, code).expect("grammar highlights");
            assert!(!spans.is_empty(), "{lang} emitted no spans");
            assert!(
                spans.iter().any(|s| s.scope == expected),
                "{lang}: {spans:?}"
            );
            for span in &spans {
                assert!(span.range.start < span.range.end);
                assert!(span.range.end <= code.len());
                assert!(code.is_char_boundary(span.range.start));
                assert!(code.is_char_boundary(span.range.end));
            }
        }
        assert_eq!(canonical_language("unknown-lang"), None);
    }

    #[test]
    fn pure_rust_lexical_highlighter_covers_fifty_plus_languages_with_valid_utf8_spans() {
        let samples = [
            (
                "ts",
                "interface User { id: number; name: string; } // 中文\nconst u: User = { id: 1, name: \"😀\" };",
                CodeScope::Keyword,
            ),
            (
                "go",
                "package main\nfunc add(a int, b int) int { return a + b }",
                CodeScope::Keyword,
            ),
            (
                "cpp",
                "#include <vector>\n// 注释\nint main() { return 0; }",
                CodeScope::Attribute,
            ),
            (
                "sql",
                "-- query\nSELECT id, name FROM users WHERE active = TRUE;",
                CodeScope::Keyword,
            ),
            (
                "bash",
                "#!/usr/bin/env bash\nexport PATH=\"$HOME/bin\"\necho \"hi\"",
                CodeScope::Variable,
            ),
            (
                "yaml",
                "name: pica # comment\nversion: 2\nenabled: true",
                CodeScope::Property,
            ),
            (
                "toml",
                "[package]\nname = \"pica\"\nversion = 1",
                CodeScope::Tag,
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
                "diff",
                "--- a/file.rs\n+++ b/file.rs\n@@ -1,2 +1,2 @@\n-old\n+new",
                CodeScope::Attribute,
            ),
            (
                "dockerfile",
                "FROM rust:1.92\nWORKDIR /app\nRUN cargo build",
                CodeScope::Keyword,
            ),
            (
                "makefile",
                "# build\nall:\n\t$(CC) main.c",
                CodeScope::Function,
            ),
            ("latex", "% eq\n\\frac{1}{2} + $x$", CodeScope::Keyword),
            (
                "wgsl",
                "@vertex fn vs_main() -> vec4f { return vec4f(0.0); }",
                CodeScope::Attribute,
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
                CodeScope::Variable,
            ),
            (
                "hcl",
                "resource \"aws_s3_bucket\" \"b\" { acl = \"private\" }",
                CodeScope::Keyword,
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
            (
                "markdown",
                "# Title\n> quote\nuse `code` here",
                CodeScope::Keyword,
            ),
        ];
        for (lang, code, expected) in samples {
            let spans = highlight_sync(lang, code).expect("lex language highlights");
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
        // Verify >= 55 distinct canonical languages are recognized.
        let probes = [
            "rust",
            "js",
            "py",
            "json",
            "ts",
            "tsx",
            "c",
            "cpp",
            "cs",
            "objc",
            "go",
            "java",
            "kt",
            "swift",
            "zig",
            "odin",
            "v",
            "d",
            "nim",
            "dart",
            "scala",
            "groovy",
            "rb",
            "php",
            "lua",
            "pl",
            "r",
            "jl",
            "ex",
            "erl",
            "hs",
            "ml",
            "fs",
            "clj",
            "lisp",
            "gleam",
            "f90",
            "bash",
            "fish",
            "ps1",
            "bat",
            "sql",
            "html",
            "xml",
            "css",
            "scss",
            "yaml",
            "toml",
            "ini",
            "dockerfile",
            "makefile",
            "cmake",
            "nix",
            "hcl",
            "graphql",
            "proto",
            "prisma",
            "cue",
            "starlark",
            "md",
            "tex",
            "diff",
            "wgsl",
            "glsl",
            "hlsl",
            "sol",
            "asm",
            "wat",
        ];
        let unique: std::collections::HashSet<&'static str> = probes
            .iter()
            .filter_map(|p| canonical_language(p))
            .collect();
        assert!(
            unique.len() >= 55,
            "expected at least 55 canonical languages, got {}",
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
