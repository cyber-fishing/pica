//! Wave 5B randomized simulation walker & fuzzer for `pica-buffer`.
//!
//! Exercises:
//! 1. `EditSpan::compose_batches` and `EditSpan::invert_batch` exact algebraic
//!    properties across randomized multi-edit batches with touching insertions,
//!    deletions, clusters, and multi-byte UTF-8.
//! 2. `UndoHistory` + `BulkEditBuilder` (spanning >256 edits across multiple
//!    `BulkPositions` pages, forward & inverted!) + `SelectionSet` (multi-cursor,
//!    reversed, overlapping) + coalescing / `Ignore` / `mark_saved` / `mark_saved_at`.
//! 3. `Rope` coordinate conversions (`offset_to_point`, `point_to_offset`,
//!    `line_range`, `offset_to_utf16`, `utf16_to_offset`), UAX #29 grapheme &
//!    word stepping (ZWJ emoji, regional indicators, long ignorable runs, CRLF),
//!    and `BufferMetadata` byte-exact file round-trips.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::time::Duration;

use pica_buffer::{
    Bias, BufferMetadata, BufferOffset, BulkEditBuilder, EditSpan, HistoryConfig, OffsetUtf16,
    Point, Rope, Selection, SelectionSet, TextEdit, TextSource, Timestamp, Transaction,
    UndoHistory, UndoPolicy, transform_offset, transform_offset_spans,
};
use unicode_segmentation::UnicodeSegmentation;

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0xA076_1D64_78BD_642F) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn bool(&mut self) -> bool {
        (self.next_u64() & 1) == 1
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }
}

const TOKENS: [&str; 20] = [
    "",
    "a",
    "bc",
    " ",
    "\n",
    "\r\n",
    "\r",
    "中",
    "文测试",
    "é",
    "e\u{0301}",
    "👩\u{200d}🔬",
    "🇺🇸",
    "🇨🇳",
    "\u{1F1E6}",
    "\u{1F1E7}",
    "'",
    ".",
    ",",
    "12",
];

fn random_text(rng: &mut Rng, max_tokens: usize) -> String {
    let n = rng.usize(max_tokens);
    let mut s = String::new();
    for _ in 0..n {
        s.push_str(rng.pick(&TOKENS));
    }
    s
}

fn char_boundaries(s: &str) -> Vec<usize> {
    s.char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(s.len()))
        .collect()
}

fn random_valid_edits(rng: &mut Rng, text: &str, max_edits: usize) -> Vec<TextEdit> {
    let bounds = char_boundaries(text);
    let count = rng.usize(max_edits + 1);
    let mut cursor_idx = 0usize;
    let mut edits = Vec::with_capacity(count);
    for _ in 0..count {
        if cursor_idx >= bounds.len() {
            break;
        }
        let start_idx = cursor_idx + rng.usize(bounds.len() - cursor_idx);
        let end_idx = start_idx + rng.usize(bounds.len() - start_idx);
        let start = BufferOffset::new(bounds[start_idx]);
        let end = BufferOffset::new(bounds[end_idx]);
        let repl = random_text(rng, 3);
        edits.push(TextEdit::replace(start..end, repl));
        cursor_idx = end_idx;
    }
    edits
}

fn random_selection_set(rng: &mut Rng, text: &str) -> SelectionSet {
    let bounds = char_boundaries(text);
    let make_sel = |rng: &mut Rng| {
        let a = BufferOffset::new(*rng.pick(&bounds));
        let h = if rng.bool() {
            a
        } else {
            BufferOffset::new(*rng.pick(&bounds))
        };
        Selection::new(a, h)
    };
    let primary = make_sel(rng);
    let extra_count = rng.usize(4);
    let others: Vec<Selection> = (0..extra_count).map(|_| make_sel(rng)).collect();
    SelectionSet::new(primary, others)
}

fn assert_valid_span_batch(
    spans: &[EditSpan],
    source_len: usize,
    expected_target_len: usize,
    ctx: &str,
) {
    let mut prev_end = BufferOffset::ZERO;
    let mut removed = 0usize;
    let mut inserted = 0usize;
    for (idx, &span) in spans.iter().enumerate() {
        assert!(!span.is_noop(), "{ctx}: noop span at {idx}: {span:?}");
        assert!(
            span.start <= span.old_end,
            "{ctx}: inverted span at {idx}: {span:?}"
        );
        assert!(
            span.old_end.get() <= source_len,
            "{ctx}: span out of bounds ({} > {source_len}) at {idx}: {span:?}",
            span.old_end.get()
        );
        if idx > 0 {
            assert!(
                span.start >= prev_end,
                "{ctx}: unsorted/overlapping spans at {idx}: prev_end={prev_end:?}, span={span:?}"
            );
        }
        prev_end = span.old_end;
        removed += span.removed_len();
        inserted += span.inserted_len();
    }
    assert_eq!(
        source_len - removed + inserted,
        expected_target_len,
        "{ctx}: length delta mismatch (src={source_len}, -={removed}, +={inserted}, dst={expected_target_len})"
    );
}

#[test]
fn fuzz_edit_span_compose_and_invert_exact_equivalence() {
    for seed in 0..500u64 {
        let mut rng = Rng::new(0xE017_0001 ^ seed);
        let t0_str = random_text(&mut rng, 18);
        let mut r1 = Rope::from(t0_str.as_str());
        let batch1 = random_valid_edits(&mut rng, &t0_str, 5);
        r1.apply_edits(&batch1).expect("apply batch1");
        let t1_str = r1.to_string();

        let mut r2 = r1.clone();
        let batch2 = random_valid_edits(&mut rng, &t1_str, 5);
        r2.apply_edits(&batch2).expect("apply batch2");
        let t2_str = r2.to_string();

        let spans1 = EditSpan::from_batch(&batch1);
        let spans2 = EditSpan::from_batch(&batch2);
        let composed = EditSpan::compose_batches(&spans1, &spans2);
        let inverted = EditSpan::invert_batch(&composed);

        assert_valid_span_batch(
            &composed,
            t0_str.len(),
            t2_str.len(),
            &format!("seed={seed} composed"),
        );
        assert_valid_span_batch(
            &inverted,
            t2_str.len(),
            t0_str.len(),
            &format!("seed={seed} inverted"),
        );

        // Verify exact coordinate equivalence between `transform_offset` and `transform_offset_spans`.
        for off in 0..=t0_str.len() {
            let bo = BufferOffset::new(off);
            for bias in [Bias::Left, Bias::Right] {
                assert_eq!(
                    transform_offset(bo, bias, &batch1),
                    transform_offset_spans(bo, bias, &spans1),
                    "seed={seed}: batch1 span mismatch at {off} {bias:?}"
                );
                // Every offset mapped through `composed` must stay inside 0..=t2_str.len(),
                // and if `bo` is strictly untouched by both steps it must match two-step mapping!
                let two_step = transform_offset_spans(
                    transform_offset_spans(bo, bias, &spans1),
                    bias,
                    &spans2,
                );
                let one_step = transform_offset_spans(bo, bias, &composed);
                assert!(
                    one_step.get() <= t2_str.len(),
                    "seed={seed}: composed mapped {off} out of bounds: {one_step:?} > {}",
                    t2_str.len()
                );
                // Every strictly untouched coordinate (not on or inside any edit
                // boundary in batch1 or batch2) must map identically through
                // `composed` as through `spans1` followed by `spans2`.
                let touched_by_1 = spans1.iter().any(|s| bo >= s.start && bo <= s.old_end);
                let mid = transform_offset_spans(bo, bias, &spans1);
                let touched_by_2 = spans2.iter().any(|s| mid >= s.start && mid <= s.old_end);
                if !touched_by_1 && !touched_by_2 {
                    assert_eq!(
                        one_step, two_step,
                        "seed={seed}: compose_batches mismatch on untouched off={off} bias={bias:?}\n  spans1={spans1:?}\n  spans2={spans2:?}\n  composed={composed:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn fuzz_undo_history_bulk_and_selection_walker() {
    for seed in 0..80u64 {
        let mut rng = Rng::new(0xB01C_0002 ^ seed);
        let init_text = random_text(&mut rng, 20);
        let init_sel = random_selection_set(&mut rng, &init_text);
        let cfg = HistoryConfig {
            max_depth: 12 + rng.usize(16),
            coalesce_window: Duration::from_millis(500),
        };
        let mut history = UndoHistory::with_config(Rope::from(init_text.as_str()), init_sel, cfg);
        let mut now_ms = 1_000u64;

        let mut saved_rev = history.revision();
        assert!(!history.is_dirty());

        for step in 0..60usize {
            let current_str = history.text().to_string();
            let current_rev = history.revision();
            assert_eq!(history.is_dirty(), current_rev != saved_rev);
            history
                .current()
                .selection()
                .check(history.text())
                .expect("current selection valid");

            match rng.usize(9) {
                0..=3 => {
                    // Regular transaction with random policy & timestamp delta.
                    now_ms += u64::try_from(rng.usize(900)).unwrap_or(0);
                    let edits = random_valid_edits(&mut rng, &current_str, 4);
                    let policy = *rng.pick(&[
                        UndoPolicy::Boundary,
                        UndoPolicy::Coalesce,
                        UndoPolicy::Ignore,
                    ]);
                    let sel_before = random_selection_set(&mut rng, &current_str);
                    let mut expected_rope = Rope::from(current_str.as_str());
                    expected_rope.apply_edits(&edits).expect("expected apply");
                    let tx = Transaction::new(edits).with_undo_policy(policy);
                    let next_rev = history
                        .apply(&tx, &sel_before, Timestamp::from_millis(now_ms))
                        .expect("history apply");
                    assert_eq!(history.text().to_string(), expected_rope.to_string());
                    assert_eq!(history.revision(), next_rev);
                }
                4 => {
                    // Multi-page BulkEdit (occasionally >520 edits spanning 3 pages!).
                    let large = seed % 8 == 0 && step == 5;
                    let base_str = if large {
                        "a中b👩\u{200d}🔬c\r\n".repeat(160)
                    } else {
                        current_str.clone()
                    };
                    if large {
                        let sel_b = SelectionSet::caret(BufferOffset::ZERO);
                        let tx = Transaction::new(vec![TextEdit::replace(
                            BufferOffset::ZERO..history.text().end(),
                            base_str.clone(),
                        )]);
                        history
                            .apply(&tx, &sel_b, Timestamp::from_millis(now_ms))
                            .expect("seed large doc");
                    }
                    let base_rope = history.text().clone();
                    let base_text = base_rope.to_string();
                    let bounds = char_boundaries(&base_text);
                    let mut builder = BulkEditBuilder::new(&base_rope);
                    let mut ref_edits = Vec::new();
                    let mut idx = 0usize;
                    let max_hits = if large { 600 } else { 30 };
                    while idx < bounds.len() && ref_edits.len() < max_hits {
                        let start_idx = idx + rng.usize(if large { 2 } else { 4 });
                        if start_idx >= bounds.len() {
                            break;
                        }
                        let end_idx = (start_idx + rng.usize(3)).min(bounds.len() - 1);
                        let range = BufferOffset::new(bounds[start_idx])
                            ..BufferOffset::new(bounds[end_idx]);
                        let repl = *rng.pick(&["", "X", "汉", "🇺🇸"]);
                        builder.push(range.clone(), repl).expect("bulk push");
                        if !range.is_empty() || !repl.is_empty() {
                            ref_edits.push(TextEdit::replace(range, repl));
                        }
                        idx = end_idx;
                        if end_idx == start_idx {
                            idx += 1;
                        }
                    }
                    if let Some(bulk) = builder.finish().expect("bulk finish") {
                        let mut expected = base_rope.clone();
                        expected.apply_edits(&ref_edits).expect("ref bulk edits");
                        assert_eq!(bulk.text().to_string(), expected.to_string());

                        // Verify BulkPositions::transform matches transform_offset on sampled offsets!
                        let ref_spans = EditSpan::from_batch(&ref_edits);
                        let probe_step = (base_text.len() / 64).max(1);
                        for off in (0..=base_text.len()).step_by(probe_step) {
                            let bo = BufferOffset::new(off);
                            for bias in [Bias::Left, Bias::Right] {
                                assert_eq!(
                                    bulk.positions().transform(bo, bias),
                                    transform_offset_spans(bo, bias, &ref_spans),
                                    "seed={seed} step={step}: BulkPositions forward mismatch at {off} {bias:?}"
                                );
                            }
                        }

                        let sel_before = random_selection_set(&mut rng, &base_text);
                        history.apply_bulk(&bulk, &sel_before).expect("apply_bulk");
                        assert_eq!(history.text().to_string(), expected.to_string());
                    }
                }
                5 | 6 => {
                    // Undo and verify hull + bulk/span inverse invariants.
                    let before_str = history.text().to_string();
                    if let Some(change) = history.undo() {
                        let after_str = change.snapshot.text().to_string();
                        let hull = change.edit;
                        assert!(hull.start <= hull.old_end && hull.start <= hull.new_end);
                        assert!(hull.old_end.get() <= before_str.len());
                        assert!(hull.new_end.get() <= after_str.len());
                        assert_eq!(
                            &before_str.as_bytes()[..hull.start.get()],
                            &after_str.as_bytes()[..hull.start.get()],
                            "seed={seed} step={step}: undo hull prefix diverged"
                        );
                        assert_eq!(
                            &before_str.as_bytes()[hull.old_end.get()..],
                            &after_str.as_bytes()[hull.new_end.get()..],
                            "seed={seed} step={step}: undo hull suffix diverged"
                        );
                        if let Some(bulk_pos) = change.bulk {
                            // Ensure reversed BulkPositions maps endpoints inside new text bounds.
                            assert!(
                                bulk_pos
                                    .transform(BufferOffset::new(before_str.len()), Bias::Right)
                                    .get()
                                    <= after_str.len()
                            );
                        }
                    }
                }
                7 => {
                    // Redo and verify hull invariants.
                    let before_str = history.text().to_string();
                    if let Some(change) = history.redo() {
                        let after_str = change.snapshot.text().to_string();
                        let hull = change.edit;
                        assert_eq!(
                            &before_str.as_bytes()[..hull.start.get()],
                            &after_str.as_bytes()[..hull.start.get()],
                            "seed={seed} step={step}: redo hull prefix diverged"
                        );
                        assert_eq!(
                            &before_str.as_bytes()[hull.old_end.get()..],
                            &after_str.as_bytes()[hull.new_end.get()..],
                            "seed={seed} step={step}: redo hull suffix diverged"
                        );
                    }
                }
                _ => {
                    // Save markers / break_step.
                    if rng.bool() {
                        history.mark_saved();
                        saved_rev = history.revision();
                        assert!(!history.is_dirty());
                    } else {
                        history.break_step();
                    }
                }
            }
        }
    }
}

#[test]
fn fuzz_rope_conversions_graphemes_words_and_metadata() {
    for seed in 0..160u64 {
        let mut rng = Rng::new(0x809E_0003 ^ seed);
        let mut text = random_text(&mut rng, 40);
        // Inject a long run of combining/ZWJ ignorable chars occasionally to stress word window growth.
        if seed % 20 == 0 {
            text.push_str("alpha");
            for _ in 0..320 {
                text.push('\u{0301}');
            }
            text.push_str("beta");
        }
        let rope = Rope::from(text.as_str());
        assert_eq!(rope.len(), text.len());
        assert_eq!(rope.to_string(), text);

        // 1. Line range and offset <-> Point parity against naive scanner.
        let mut expected_lines: Vec<(usize, usize)> = Vec::new();
        let mut line_start = 0usize;
        for (idx, b) in text.bytes().enumerate() {
            if b == b'\n' {
                let end = if idx > line_start && text.as_bytes()[idx - 1] == b'\r' {
                    idx - 1
                } else {
                    idx
                };
                expected_lines.push((line_start, end));
                line_start = idx + 1;
            }
        }
        expected_lines.push((line_start, text.len()));
        assert_eq!(rope.line_count(), expected_lines.len());

        for (row, &(s, e)) in expected_lines.iter().enumerate() {
            let r = u32::try_from(row).expect("row");
            let range = rope.line_range(r).expect("line_range exists");
            assert_eq!((range.start.get(), range.end.get()), (s, e));
            assert_eq!(rope.point_to_offset(Point::new(r, 0)), BufferOffset::new(s));
            assert_eq!(
                rope.point_to_offset(Point::new(r, u32::MAX)),
                BufferOffset::new(e)
            );
        }

        // 2. UTF-16 conversion parity at every byte offset (including mid-char!).
        let mut utf16_at_byte = vec![0usize; text.len() + 1];
        let mut u16_acc = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            for k in 0..ch.len_utf8() {
                utf16_at_byte[byte_idx + k] = u16_acc;
            }
            u16_acc += ch.len_utf16();
        }
        utf16_at_byte[text.len()] = u16_acc;

        for (byte_idx, &expected_u16) in utf16_at_byte.iter().enumerate() {
            let off = BufferOffset::new(byte_idx);
            assert_eq!(
                rope.offset_to_utf16(off),
                OffsetUtf16::new(expected_u16),
                "seed={seed}: offset_to_utf16({byte_idx}) mismatch"
            );
            let pt = rope.offset_to_point(off);
            let round = rope.point_to_offset(pt);
            assert!(rope.is_char_boundary(round));
        }
        assert_eq!(
            rope.utf16_to_offset(OffsetUtf16::new(usize::MAX)),
            rope.end()
        );

        // 3. UAX #29 grapheme & word boundary invariants.
        let mut expected_graphemes: Vec<usize> =
            text.grapheme_indices(true).map(|(i, _)| i).collect();
        expected_graphemes.push(text.len());
        let mut cur = BufferOffset::ZERO;
        let mut walked = vec![0usize];
        while cur < rope.end() {
            let next = rope.next_grapheme_boundary(cur);
            assert!(
                next > cur,
                "seed={seed}: next_grapheme_boundary failed to advance at {cur:?}"
            );
            assert!(rope.is_grapheme_boundary(next));
            walked.push(next.get());
            cur = next;
        }
        assert_eq!(
            walked, expected_graphemes,
            "seed={seed}: forward grapheme mismatch"
        );

        let mut rev_walked = vec![rope.len()];
        let mut cur = rope.end();
        while cur > BufferOffset::ZERO {
            let prev = rope.prev_grapheme_boundary(cur);
            assert!(
                prev < cur,
                "seed={seed}: prev_grapheme_boundary failed to retreat at {cur:?}"
            );
            assert!(rope.is_grapheme_boundary(prev));
            rev_walked.push(prev.get());
            cur = prev;
        }
        rev_walked.reverse();
        assert_eq!(
            rev_walked, expected_graphemes,
            "seed={seed}: backward grapheme mismatch"
        );

        // Word stepping must always advance/retreat to valid grapheme boundaries and terminate.
        let mut wcur = BufferOffset::ZERO;
        let mut steps = 0usize;
        while wcur < rope.end() {
            let next = rope.next_word_boundary(wcur);
            assert!(
                next > wcur,
                "seed={seed}: next_word_boundary stalled at {wcur:?}"
            );
            assert!(
                rope.is_grapheme_boundary(next),
                "seed={seed}: next_word_boundary landed inside grapheme at {next:?}"
            );
            wcur = next;
            steps += 1;
            assert!(steps <= text.len() + 2);
        }
        let mut wcur = rope.end();
        let mut steps = 0usize;
        while wcur > BufferOffset::ZERO {
            let prev = rope.prev_word_boundary(wcur);
            assert!(
                prev < wcur,
                "seed={seed}: prev_word_boundary stalled at {wcur:?}"
            );
            assert!(
                rope.is_grapheme_boundary(prev),
                "seed={seed}: prev_word_boundary landed inside grapheme at {prev:?}"
            );
            wcur = prev;
            steps += 1;
            assert!(steps <= text.len() + 2);
        }

        // 4. Extreme clamping safety (usize::MAX).
        assert_eq!(
            rope.clip_offset(BufferOffset::new(usize::MAX), Bias::Left),
            rope.end()
        );
        assert_eq!(
            rope.next_word_boundary(BufferOffset::new(usize::MAX)),
            rope.end()
        );
        assert_eq!(
            rope.prev_word_boundary(BufferOffset::ZERO),
            BufferOffset::ZERO
        );

        // 5. BufferMetadata BOM + mixed line ending byte-exact decode/encode round-trip.
        let mut raw = Vec::new();
        if rng.bool() {
            raw.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
        }
        raw.extend_from_slice(text.as_bytes());
        let (decoded, meta) = BufferMetadata::decode(&raw).expect("valid UTF-8");
        let reencoded = meta.encode(&decoded);
        assert_eq!(
            reencoded, raw,
            "seed={seed}: BufferMetadata decode/encode did not round-trip byte-for-byte"
        );
    }
}

#[test]
fn fuzz_multichunk_rope_search_slice_and_graphemes() {
    // Integration tests compile `pica-buffer` with `MAX_CHUNK = 1024`, so build
    // 3..6 KiB documents that genuinely span multiple SumTree leaves and nodes.
    for seed in 0..40u64 {
        let mut rng = Rng::new(0x4017_0004 ^ seed);
        let mut doc = String::with_capacity(4096);
        while doc.len() < 3500 {
            if rng.usize(40) == 0 {
                // Inject an RI run preceded by `RI + Extend` so grapheme parity
                // and WB4/WB15 word parity can drift across the 64-byte window.
                doc.push('\u{1F1E6}');
                doc.push('\u{0301}');
                for k in 0..32 {
                    doc.push(if k % 2 == 0 { '\u{1F1E7}' } else { '\u{1F1E8}' });
                }
            }
            doc.push_str(rng.pick(&TOKENS));
        }
        let mut rope = Rope::from(doc.as_str());

        // Perform a few localized mid-document edits so chunks are re-cut unevenly
        // while keeping the rope genuinely multi-chunk (>= 3 leaves).
        for _ in 0..6 {
            let bounds = char_boundaries(&doc);
            let s_idx = rng.usize(bounds.len());
            let e_idx = (s_idx + rng.usize(16)).min(bounds.len() - 1);
            let s = bounds[s_idx];
            let e = bounds[e_idx];
            let repl = random_text(&mut rng, 12);
            rope.replace(BufferOffset::new(s)..BufferOffset::new(e), &repl)
                .expect("multichunk replace");
            doc.replace_range(s..e, &repl);
        }
        assert_eq!(rope.to_string(), doc);
        assert!(rope.chunks().count() >= 3, "expected multi-chunk rope");

        let reader = rope.reader();
        let bounds = char_boundaries(&doc);

        // Cross-check `find_literal` across chunk seams with mixed ASCII/CJK/emoji needles.
        for _ in 0..30 {
            let needle = if rng.bool() {
                let s_idx = rng.usize(bounds.len());
                let e_idx = (s_idx + rng.usize(8)).min(bounds.len() - 1);
                doc[bounds[s_idx]..bounds[e_idx]].to_owned()
            } else {
                random_text(&mut rng, 4)
            };
            let expected = doc.find(&needle).map(BufferOffset::new);
            assert_eq!(
                rope.find_literal(&needle),
                expected,
                "seed={seed}: Rope::find_literal mismatch for needle={needle:?}"
            );
            assert_eq!(
                reader.find_literal(&needle),
                expected,
                "seed={seed}: RopeReader::find_literal mismatch for needle={needle:?}"
            );
        }

        // Cross-check `slice`, `RopeReader::slice`, `sub_rope`, and mid-char clipping across chunks.
        for _ in 0..40 {
            let raw_a = rng.usize(doc.len() + 16);
            let raw_b = rng.usize(doc.len() + 16);
            let a = BufferOffset::new(raw_a);
            let b = BufferOffset::new(raw_b);
            let clipped_a = rope.clip_offset(a, Bias::Left);
            let clipped_b = rope.clip_offset(b.max(a), Bias::Left).max(clipped_a);
            let expected_slice = &doc[clipped_a.get()..clipped_b.get()];
            assert_eq!(
                rope.slice(a..b).as_ref(),
                expected_slice,
                "seed={seed}: Rope::slice({raw_a}..{raw_b}) mismatch"
            );
            assert_eq!(
                reader.slice(a..b).as_ref(),
                expected_slice,
                "seed={seed}: RopeReader::slice({raw_a}..{raw_b}) mismatch"
            );
            assert_eq!(rope.sub_rope(a..b).to_string(), expected_slice);
        }

        // Cross-check windowed `next_word_boundary` / `prev_word_boundary` across
        // chunk seams against whole-document `split_word_bound_indices()`.
        let full_word_bounds: Vec<usize> = doc
            .split_word_bound_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(doc.len()))
            .collect();
        let grapheme_ceil_ref = |pos: usize| -> usize {
            if pos >= doc.len() {
                return doc.len();
            }
            let bo = BufferOffset::new(pos);
            if rope.is_grapheme_boundary(bo) {
                pos
            } else {
                rope.next_grapheme_boundary(bo).get()
            }
        };
        let grapheme_floor_ref = |pos: usize| -> usize {
            let bo = BufferOffset::new(pos);
            if rope.is_grapheme_boundary(bo) {
                pos
            } else {
                rope.prev_grapheme_boundary(bo).get()
            }
        };
        for _ in 0..40 {
            let raw = rng.usize(doc.len() + 1);
            let off = BufferOffset::new(raw);
            let left_clipped = rope.clip_offset(off, Bias::Left).get();
            let expected_next = full_word_bounds
                .iter()
                .copied()
                .find(|&b| b > left_clipped)
                .map_or(doc.len(), grapheme_ceil_ref);
            assert_eq!(
                rope.next_word_boundary(off).get(),
                expected_next,
                "seed={seed}: next_word_boundary({raw}) diverged from full-doc UAX #29"
            );

            let right_clipped = rope.clip_offset(off, Bias::Right).get();
            let expected_prev = full_word_bounds
                .iter()
                .copied()
                .take_while(|&b| b < right_clipped)
                .last()
                .map_or(0, grapheme_floor_ref);
            assert_eq!(
                rope.prev_word_boundary(off).get(),
                expected_prev,
                "seed={seed}: prev_word_boundary({raw}) diverged from full-doc UAX #29"
            );
        }
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
