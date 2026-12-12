#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::*;

#[test]
fn context_can_pin_an_overlapping_occurrence() {
    for (doc, unit) in [("aaaa", "a"), ("界界界界", "界"), ("⚓⚓⚓⚓", "⚓")] {
        let range = unit.len()..3 * unit.len();
        let selector = TextQuoteSelector::from_range(doc, range.clone(), None).unwrap();
        assert_eq!(
            relocate_selector(doc, &selector),
            AnchorMatch::Exact { range }
        );
    }
}

#[test]
fn selector_caps_cjk_and_emoji_context_at_32_chars() {
    let before = "这是一段非常非常长的前导上下文内容用来验证三十二字符截断边界🙂🚀";
    let quote = "核心批注目标";
    let after = "后续说明文字同样超过三十二个Unicode字符以确保不会切坏UTF8边界✨🎉";
    let doc = format!("{before}{quote}{after}");
    let start = before.len();
    let end = start + quote.len();

    let sel = TextQuoteSelector::from_range(&doc, start..end, Some("p[0]".into())).unwrap();
    assert_eq!(sel.exact, quote);
    assert_eq!(sel.prefix.chars().count(), SELECTOR_CONTEXT_CHARS);
    assert_eq!(sel.suffix.chars().count(), SELECTOR_CONTEXT_CHARS);
    assert_eq!(
        relocate_selector(&doc, &sel),
        AnchorMatch::Exact { range: start..end }
    );
}

#[test]
fn disambiguates_repeated_exact_matches_using_prefix_and_suffix() {
    let doc = "Alpha TODO first item.\nBeta TODO second item.\nGamma TODO third item.\n";
    let second_start = doc.find("Beta TODO").unwrap() + "Beta ".len();
    let second_end = second_start + "TODO".len();
    let sel = TextQuoteSelector::from_range(doc, second_start..second_end, None).unwrap();

    let shifted = format!("# Inserted header\n\n{doc}");
    let expected_start = shifted.find("Beta TODO").unwrap() + "Beta ".len();
    assert_eq!(
        relocate_selector(&shifted, &sel),
        AnchorMatch::Exact {
            range: expected_start..expected_start + "TODO".len()
        }
    );
}

#[test]
fn relocates_minor_edits_fuzzily_and_marks_deleted_quotes_orphaned() {
    let orig = "Intro text before the target sentence. The quick brown fox jumps over the lazy dog. Trailing context here.";
    let start = orig.find("The quick brown fox").unwrap();
    let end = start + "The quick brown fox".len();
    let sel = TextQuoteSelector::from_range(orig, start..end, None).unwrap();

    let edited = "Intro text before the target sentence. The quick red fox jumps over the lazy dog. Trailing context here.";
    match relocate_selector(edited, &sel) {
        AnchorMatch::Fuzzy { range, score } => {
            assert_eq!(&edited[range], "The quick red fox");
            assert!(score >= MIN_FUZZY_SCORE);
        }
        other => panic!("expected Fuzzy match, got {other:?}"),
    }

    let rewritten = "Completely unrelated document about Rust compilers and syntax trees.";
    assert_eq!(relocate_selector(rewritten, &sel), AnchorMatch::Orphaned);
}

#[test]
fn rope_selection_matches_flat_text_and_rejects_split_scalars() {
    let prefix = "节🙂e\u{301}\r\n".repeat(1200);
    let quote = "section 😀 需要跟进\n".repeat(310);
    let text = format!("{prefix}{quote}{prefix}");
    let mut rope = Rope::from(text.as_str());
    let start = BufferOffset::new(prefix.len());
    let end = start + quote.len();
    let saved = TextQuoteSelector::from_rope(&rope, start..end, None).unwrap();
    assert_eq!(
        saved,
        TextQuoteSelector::from_range(&text, start.get()..end.get(), None).unwrap()
    );
    assert!(still_matches(&rope, &saved, start.get()));
    assert_eq!(
        contextual_match(&rope, &saved),
        Some(start.get()..end.get())
    );
    assert!(TextQuoteSelector::from_rope(&rope, start..start, None).is_none());
    assert!(TextQuoteSelector::from_rope(&rope, start..end + 1, None).is_none());
    assert!(TextQuoteSelector::from_rope(&rope, start..rope.end() + 1, None).is_none());
    rope.replace(start..start, "另").unwrap();
    assert!(!still_matches(&rope, &saved, start.get()));
    assert_eq!(
        relocate_selector(&rope.to_string(), &saved).range(),
        Some(start.get() + 3..end.get() + 3)
    );
}

#[test]
fn bit_parallel_prefix_scores_match_full_lcs_across_carries_and_unicode() {
    let mut seed = 11_u32;
    let mut random = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        ['a', 'b', '🙂', 'c', '界', '\n', '山', ' '][(seed >> 29) as usize]
    };
    for len in [1, 7, 16, 31, 32, 63, 64, 65, 127, 128, 129, 256, 511, 512] {
        let left: Vec<_> = (0..len).map(|_| random()).collect();
        let right: Vec<_> = (0..len + 50).map(|_| random()).collect();
        let pattern = QuotePattern::new(left.iter().copied());
        let mut prev = vec![0; len + 1];
        let mut row = prev.clone();
        for (i, (c, score)) in right
            .iter()
            .zip(pattern.scores(right.iter().copied()))
            .enumerate()
        {
            for (k, ch) in left.iter().enumerate() {
                row[k + 1] = if c == ch {
                    prev[k] + 1
                } else {
                    prev[k + 1].max(row[k])
                };
            }
            let expected = 2.0 * row[len] as f32 / (len + i + 1) as f32;
            assert!(
                (expected - score).abs() < f32::EPSILON,
                "{len}, {i}, {score} vs {expected}"
            );
            std::mem::swap(&mut row, &mut prev);
        }
    }
}

#[test]
fn a_changed_chapter_uses_bounded_evidence_and_unrelated_text_is_not_reanchored() {
    let quote = format!("{}原文{}", "山🙂\n".repeat(32000), "测量报告".repeat(5000));
    let selector = TextQuoteSelector::from_range(&quote, 0..quote.len(), None).unwrap();
    let edited = quote.replace("原文", "修订后的说明");
    let anchor = relocate_selector(&edited, &selector);
    assert!(matches!(anchor, AnchorMatch::Fuzzy { .. }));
    assert_eq!(anchor.range(), Some(0..edited.len()));
    assert_eq!(
        relocate_selector(&"unrelated prose".repeat(4000), &selector),
        AnchorMatch::Orphaned
    );
}
