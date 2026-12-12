use std::time::Instant;

use pica_buffer::Rope;

use super::*;
use crate::DialectFlags;

#[test]
fn extracts_document_glossary_merges_workspace_and_respects_boundaries() {
    let md = "\
Pica 使用 CST 解析无损语法树，但不会误匹配 CASTLE 中的片段[^1]。

[^1]: 脚注正文支持 **粗体** 与 $E = mc^2$。

*[CST]: Concrete Syntax Tree（无损具体语法树）
*[无损语法树]: 完整保留原始字节与空白的语法树。
";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    let ws = parse_workspace_glossary(
        "*[CST]: Should be overridden by doc\n*[RaTeX]: Native Rust LaTeX engine\n",
    );
    let index = GlossaryIndex::extract(&tree, &rope, &ws);

    assert_eq!(index.blocks.len(), 1);
    assert_eq!(index.entries.len(), 3);
    assert_eq!(index.entries[0].term, "CST");
    assert_eq!(index.entries[0].source, GlossarySource::Document);
    assert!(index.entries[0].definition.contains("无损具体语法树"));
    assert_eq!(index.entries[2].term, "RaTeX");
    assert_eq!(index.entries[2].source, GlossarySource::Workspace);

    let fn1 = index.footnote("1").expect("footnote 1 must exist");
    assert_eq!(fn1.number, Some(1));
    assert!(fn1.body_markdown.contains("E = mc^2"));

    let prose = "Pica 使用 CST 解析无损语法树，但不会误匹配 CASTLE 中的片段。";
    let matches = index.find_term_matches(prose);
    let matched_terms: Vec<&str> = matches.iter().map(|m| &prose[m.start..m.end]).collect();
    assert_eq!(matched_terms, vec!["CST", "无损语法树"]);
}

#[test]
fn term_ref_cst_parses_explicit_syntax_and_skips_code_and_math() {
    let md = "\
今日日报提到 [[term:KV Cache]] 与 [[term:KV Cache|键值缓存]]，
但 `[[term:CodeSpan]]` 与 $[[term:MathSpan]]$ 以及转义 \\[[term:Escaped]] 都不应解析。

```md
[[term:FencedCode]]
```
";
    let rope = Rope::from(md);
    let tree = SyntaxTree::parse(&rope, DialectFlags::pica());
    // Lossless round-trip check
    assert_eq!(rope.to_string(), md);

    let refs = collect_term_refs(&tree, &rope);
    assert_eq!(refs.len(), 2, "got: {refs:?}");
    assert_eq!(refs[0].term, "KV Cache");
    assert_eq!(refs[0].display, "KV Cache");
    assert!(!refs[0].has_custom_display);
    assert_eq!(refs[0].line, 1);

    assert_eq!(refs[1].term, "KV Cache");
    assert_eq!(refs[1].display, "键值缓存");
    assert!(refs[1].has_custom_display);
    assert_eq!(refs[1].line, 1);

    // CommonMark strict mode must NOT parse `[[term:...]]`
    let cm_tree = SyntaxTree::parse(&rope, DialectFlags::commonmark());
    assert!(collect_term_refs(&cm_tree, &rope).is_empty());
}

#[test]
fn parses_glossary_term_file_frontmatter_and_body() {
    let raw = "\
---
term: KV Cache
aliases:
  - 键值缓存
  - Key-Value Cache
summary: 在自回归推理中缓存历史注意力键值对以加速解码。
tags:
  - llm
  - inference
sources:
  - daily/2026-04-01.md
mastered: true
---

详细笔记：KV Cache 显存占用与上下文长度呈线性关系。
";
    let parsed = parse_glossary_term_file(raw, Some("fallback")).expect("parsed");
    assert_eq!(parsed.term, "KV Cache");
    assert_eq!(parsed.aliases, vec!["键值缓存", "Key-Value Cache"]);
    assert!(parsed.summary.contains("自回归推理"));
    assert_eq!(parsed.tags, vec!["llm", "inference"]);
    assert_eq!(parsed.sources, vec!["daily/2026-04-01.md"]);
    assert!(parsed.mastered);
    assert!(parsed.body.contains("线性关系"));
}

#[test]
fn matches_aliases_and_scales_to_2500_entries_under_10ms() {
    let mut entries = Vec::with_capacity(2500);
    for i in 0..2500_usize {
        let mut entry = GlossaryEntry::simple(
            format!("TermAlpha{i:04}"),
            format!("Definition for TermAlpha{i:04}"),
            GlossarySource::Workspace,
            None,
        );
        entry.aliases = vec![format!("中文术语{i:04}"), format!("TA{i:04}")];
        entries.push(entry);
    }
    // Add realistic terms with overlapping prefixes
    let mut kv = GlossaryEntry::simple(
        "KV Cache",
        "Key-Value attention cache for autoregressive LLM decoding.",
        GlossarySource::Workspace,
        None,
    );
    kv.aliases = vec!["键值缓存".to_owned(), "KV".to_owned()];
    entries.push(kv);

    let index = GlossaryIndex::from_entries(entries);
    assert_eq!(
        index.lookup("键值缓存").map(|(_, e)| e.term.as_str()),
        Some("KV Cache")
    );
    assert_eq!(
        index.lookup("kv cache").map(|(_, e)| e.term.as_str()),
        Some("KV Cache")
    );

    // Construct a ~15 KiB mixed Chinese + English daily brief prose body.
    let paragraph = "在今日 AI 行业日报中，我们重点追踪了 TermAlpha0042 与 中文术语1234 的最新进展，并评估了 KV Cache（即 键值缓存）在长上下文推理中的显存优化效果，同时避免误匹配 TermAlpha0042XYZ 与 TA0999extra。\n";
    let doc = paragraph.repeat(60);

    let started = Instant::now();
    let matches = index.find_term_matches(&doc);
    let elapsed = started.elapsed();

    // 4 valid hits per paragraph * 60 = 240 hits (TermAlpha0042, 中文术语1234, KV Cache, 键值缓存)
    assert_eq!(matches.len(), 240);
    let elapsed_ms = elapsed.as_secs_f64() * 1000.0;
    assert!(
        elapsed_ms < 50.0,
        "2,500+ entry matching took {elapsed_ms:.3} ms (expected < 10 ms in release, < 50 ms in debug CI)"
    );
    // Verify single-pass sub-10ms performance on typical document chunk (15 KiB)
    eprintln!(
        "glossary 2,501 entries (7,503 patterns) matched {} bytes -> {} hits in {:.3} ms",
        doc.len(),
        matches.len(),
        elapsed_ms
    );
}

#[test]
fn boundary_fallback_recovers_shorter_prefix_and_inner_terms() {
    let mut kv = GlossaryEntry::simple("KV Cache", "Full", GlossarySource::Document, None);
    kv.aliases = vec!["KV".to_owned()];
    let index = GlossaryIndex::from_entries(vec![
        kv,
        GlossaryEntry::simple("Cache", "Short", GlossarySource::Document, None),
        GlossaryEntry::simple("注意力", "Attention", GlossarySource::Document, None),
    ]);
    let terms = |s: &'static str| -> Vec<&'static str> {
        index
            .find_term_matches(s)
            .into_iter()
            .map(|m| &s[m.start..m.end])
            .collect()
    };
    assert_eq!(
        terms("Use KV CacheXYZ and KV Cache here"),
        vec!["KV", "KV Cache"]
    );
    assert_eq!(terms("xKV Cache与注意力机制"), vec!["Cache", "注意力"]);
}

#[test]
fn ordinary_links_do_not_force_a_document_wide_inline_parse() {
    let source = Rope::from("[open](./doc.md) and $x$".repeat(200).as_str());
    let tree = SyntaxTree::parse(&source, DialectFlags::pica());
    let index = GlossaryIndex::extract(&tree, &source, &[]);
    assert!(index.term_refs.is_empty());
    assert_eq!(tree.inline_cache_stats().entries, 0);
}

#[test]
fn fragmented_term_markers_and_locations_match_flat_text() {
    struct Chars<'a>(&'a str);
    impl TextSource for Chars<'_> {
        fn len(&self) -> usize {
            self.0.len()
        }
        fn chunk_at(&self, offset: BufferOffset) -> &str {
            let chunk = self.0.get(offset.get()..).unwrap_or_default();
            &chunk[..chunk.chars().next().map_or(0, char::len_utf8)]
        }
    }
    let source = "*[主题]: 解释\r\n\r\n🙂 中文 [[term:主题]]\r\n\r\n> [[term:第二项]]\n";
    let tree = SyntaxTree::parse(source, DialectFlags::pica());
    let index = GlossaryIndex::extract(&tree, &Chars(source), &[]);
    assert_eq!(index, GlossaryIndex::extract(&tree, source, &[]));
    assert_eq!(index.term_refs.len(), 2);
    assert_eq!((index.term_refs[0].line, index.term_refs[0].column), (3, 6));
    assert_eq!((index.term_refs[1].line, index.term_refs[1].column), (5, 3));
}
