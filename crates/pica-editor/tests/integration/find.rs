//! `FindState` matching, navigation and replacement.

// Tests assert with unwrap and expect on purpose; a failure is the point.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use pica_buffer::{
    BufferOffset, Revision, Rope, SelectionSet, TextSource, Timestamp, UndoHistory, UndoPolicy,
};
use pica_editor::{FindError, FindOptions, FindState};

const TEXT: &str = "Cat cat CAT\r\n猫 cat 🐈cat\nconcat cat_ cat.\n";

fn opts(case_sensitive: bool, whole_word: bool, regex: bool) -> FindOptions {
    FindOptions {
        case_sensitive,
        whole_word,
        regex,
    }
}

fn found(text: &str, query: &str, options: FindOptions) -> Vec<(usize, String)> {
    let rope = Rope::from(text);
    let mut state = FindState::new();
    state.set_query(query, options).unwrap();
    state.search(&rope, Revision::new(3));
    assert_eq!(state.searched_revision(), Some(Revision::new(3)));
    state
        .matches()
        .iter()
        .map(|range| {
            assert!(text.is_char_boundary(range.start.get()));
            assert!(text.is_char_boundary(range.end.get()));
            (range.start.get(), rope.slice(range.clone()).into_owned())
        })
        .collect()
}

#[test]
fn plain_search_is_case_insensitive_by_default() {
    let hits = found(TEXT, "cat", opts(false, false, false));
    let starts: Vec<usize> = hits.iter().map(|hit| hit.0).collect();
    assert_eq!(starts, [0, 4, 8, 17, 25, 32, 36, 41]);
    assert_eq!(hits[0].1, "Cat");
    assert_eq!(hits[2].1, "CAT");
}

#[test]
fn case_sensitive_search_keeps_only_exact_matches() {
    let hits = found(TEXT, "cat", opts(true, false, false));
    assert!(hits.iter().all(|hit| hit.1 == "cat"));
    assert_eq!(hits.len(), 6);
}

#[test]
fn whole_word_skips_embedded_matches() {
    let hits = found(TEXT, "cat", opts(false, true, false));
    let starts: Vec<usize> = hits.iter().map(|hit| hit.0).collect();
    // "concat" and "cat_" are not whole words; the emoji is not a word
    // character, so "🐈cat" is one.
    assert_eq!(starts, [0, 4, 8, 17, 25, 41]);
}

#[test]
fn whole_word_is_only_applied_next_to_word_characters() {
    let hits = found("a, b,c ,", ",", opts(false, true, false));
    assert_eq!(hits.len(), 3);
    let hits = found("x.y .y", ".y", opts(false, true, false));
    assert_eq!(hits.iter().map(|hit| hit.0).collect::<Vec<_>>(), [1, 4]);
}

#[test]
fn regex_search_handles_cjk_emoji_and_crlf() {
    let hits = found(
        TEXT,
        r"\p{Han}|\p{Emoji_Presentation}",
        opts(true, false, true),
    );
    assert_eq!(
        hits.iter().map(|hit| hit.1.as_str()).collect::<Vec<_>>(),
        ["猫", "🐈"]
    );
    let hits = found("ab\r\ncd\r\n", r"b$|^c", opts(true, false, true));
    assert_eq!(hits.iter().map(|hit| hit.0).collect::<Vec<_>>(), [1, 4]);
}

#[test]
fn matches_never_span_a_line_break() {
    assert!(found("a\r\nb\nc", r"a\r?\nb", opts(true, false, true)).is_empty());
    assert!(found("a\nb", ".+\nb", opts(true, false, true)).is_empty());
}

#[test]
fn empty_matches_are_skipped_and_terminate() {
    let hits = found("aab\n\nb", "a*", opts(true, false, true));
    assert_eq!(hits, [(0, "aa".to_owned())]);
    assert!(found("abc", "x*", opts(true, false, true)).is_empty());
    assert!(found("abc", "", opts(true, false, false)).is_empty());
}

#[test]
fn invalid_regex_reports_an_error_and_keeps_state() {
    let mut state = FindState::new();
    state.set_query("ok", opts(false, false, false)).unwrap();
    let error = state.set_query("(", opts(false, false, true)).unwrap_err();
    assert!(matches!(error, FindError::InvalidPattern(_)));
    assert_eq!(state.query(), "ok");
    assert!(!state.options().regex);
}

#[test]
fn set_query_discards_stale_matches_and_empty_clears() {
    let rope = Rope::from("cat cat");
    let mut state = FindState::new();
    state.set_query("cat", FindOptions::default()).unwrap();
    state.search(&rope, Revision::new(0));
    state.select_next(BufferOffset::ZERO);
    assert_eq!(state.matches().len(), 2);
    state.set_query("", FindOptions::default()).unwrap();
    assert!(state.matches().is_empty());
    assert_eq!(state.active(), None);
}

#[test]
fn next_and_previous_wrap_around() {
    let rope = Rope::from("cat cat cat");
    let mut state = FindState::new();
    state.set_query("cat", FindOptions::default()).unwrap();
    state.search(&rope, Revision::new(0));
    let at = BufferOffset::new;

    assert_eq!(state.select_next(at(0)), Some(at(0)..at(3)));
    assert_eq!(state.select_next(at(1)), Some(at(4)..at(7)));
    assert_eq!(state.active(), Some(1));
    assert_eq!(state.select_next(at(9)), Some(at(0)..at(3)));
    assert_eq!(state.active(), Some(0));

    assert_eq!(state.select_previous(at(11)), Some(at(8)..at(11)));
    assert_eq!(state.select_previous(at(10)), Some(at(4)..at(7)));
    assert_eq!(state.select_previous(at(3)), Some(at(0)..at(3)));
    assert_eq!(state.select_previous(at(2)), Some(at(8)..at(11)));
    assert_eq!(state.active(), Some(2));

    let mut empty = FindState::new();
    assert_eq!(empty.select_next(at(0)), None);
    assert_eq!(empty.select_previous(at(0)), None);
}

#[test]
fn replace_active_replaces_only_that_match() {
    let rope = Rope::from("猫 cat 猫 cat");
    let mut state = FindState::new();
    state.set_query("cat", FindOptions::default()).unwrap();
    state.search(&rope, Revision::new(0));
    assert!(state.replace_active(&rope, "dog").is_none());
    state.select_next(BufferOffset::new(8));
    let transaction = state.replace_active(&rope, "🐕").unwrap();
    let (replaced, _) = transaction
        .apply(&rope, &SelectionSet::caret(BufferOffset::ZERO))
        .unwrap();
    assert_eq!(replaced.to_string(), "猫 cat 猫 🐕");
}

#[test]
fn replace_all_is_one_atomic_undo_step() {
    let original = TEXT;
    let rope = Rope::from(original);
    let mut state = FindState::new();
    state.set_query("cat", FindOptions::default()).unwrap();
    state.search(&rope, Revision::new(0));
    assert!(state.matches().len() > 3);
    let transaction = state.replace_all(&rope, "狗🐕").unwrap();
    assert_eq!(transaction.undo_policy, UndoPolicy::Boundary);

    let mut history = UndoHistory::new(rope, SelectionSet::caret(BufferOffset::ZERO));
    history
        .apply(
            &transaction,
            &SelectionSet::caret(BufferOffset::ZERO),
            Timestamp::from_millis(0),
        )
        .unwrap();
    assert_eq!(
        history.text().to_string(),
        original.replace_ci("cat", "狗🐕")
    );
    assert!(history.text().to_string().contains("\r\n"));
    assert!(history.undo().is_some());
    assert_eq!(history.text().to_string(), original);
    assert_eq!(history.undo_depth(), 0);
}

trait ReplaceCi {
    fn replace_ci(&self, from: &str, to: &str) -> String;
}

impl ReplaceCi for str {
    /// ASCII case-insensitive replace, the oracle for the search results.
    fn replace_ci(&self, from: &str, to: &str) -> String {
        let lower = self.to_ascii_lowercase();
        let mut out = String::new();
        let mut last = 0;
        for (index, _) in lower.match_indices(from) {
            out.push_str(&self[last..index]);
            out.push_str(to);
            last = index + from.len();
        }
        out.push_str(&self[last..]);
        out
    }
}

#[test]
fn replace_all_without_matches_is_none() {
    let rope = Rope::from("dog");
    let mut state = FindState::new();
    state.set_query("cat", FindOptions::default()).unwrap();
    state.search(&rope, Revision::new(0));
    assert!(state.replace_all(&rope, "x").is_none());
}

#[test]
fn regex_replacement_expands_captures_and_plain_is_literal() {
    let rope = Rope::from("key=值 a=b\r\nz=猫\n");
    let mut state = FindState::new();
    state
        .set_query(r"(\w+)=(\S+)", opts(true, false, true))
        .unwrap();
    state.search(&rope, Revision::new(0));
    let transaction = state.replace_all(&rope, "$2=${1}!").unwrap();
    let (replaced, _) = transaction
        .apply(&rope, &SelectionSet::caret(BufferOffset::ZERO))
        .unwrap();
    assert_eq!(replaced.to_string(), "值=key! b=a!\r\n猫=z!\n");

    let mut plain = FindState::new();
    plain.set_query("a=b", FindOptions::default()).unwrap();
    plain.search(&rope, Revision::new(0));
    plain.select_next(BufferOffset::ZERO);
    let transaction = plain.replace_active(&rope, "$1").unwrap();
    let (replaced, _) = transaction
        .apply(&rope, &SelectionSet::caret(BufferOffset::ZERO))
        .unwrap();
    assert_eq!(replaced.to_string(), "key=值 $1\r\nz=猫\n");
}

#[test]
fn regex_whole_word_uses_boundaries_on_both_sides() {
    let hits = found("cat concat cat", "cat|dog", opts(true, true, true));
    assert_eq!(hits.iter().map(|hit| hit.0).collect::<Vec<_>>(), [0, 11]);
}

fn search_state(text: &str, query: &str, options: FindOptions) -> FindState {
    let mut state = FindState::new();
    state.set_query(query, options).unwrap();
    state.search(&Rope::from(text), Revision::new(0));
    state
}

fn insert_at(text: &Rope, offset: usize, inserted: &str) -> Rope {
    let edit = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::insert(
        BufferOffset::new(offset),
        inserted,
    )]);
    edit.apply(text, &SelectionSet::caret(BufferOffset::ZERO))
        .unwrap()
        .0
}

fn apply(text: &Rope, transaction: &pica_buffer::Transaction) -> String {
    transaction
        .apply(text, &SelectionSet::caret(BufferOffset::ZERO))
        .unwrap()
        .0
        .to_string()
}

#[test]
fn stale_matches_are_never_replaced_in_any_mode() {
    let modes = [
        ("foo", opts(true, false, false)),
        ("foo", opts(false, false, false)),
        ("foo", opts(false, true, false)),
        (r"fo+", opts(true, false, true)),
    ];
    for (query, options) in modes {
        let state = search_state("foo bar foo\n", query, options);
        assert_eq!(state.matches().len(), 2, "{options:?}");
        let changed = insert_at(&Rope::from("foo bar foo\n"), 0, "XX");
        assert!(state.replace_all(&changed, "Q").is_none(), "{options:?}");

        let mut active = state.clone();
        active.select_next(BufferOffset::ZERO);
        assert!(
            active.replace_active(&changed, "Q").is_none(),
            "{options:?}"
        );
    }
}

#[test]
fn only_still_valid_matches_are_replaced() {
    let original = Rope::from("foo bar foo\n");
    for (query, options) in [
        ("foo", opts(true, false, false)),
        (r"fo+", opts(true, false, true)),
    ] {
        let state = search_state("foo bar foo\n", query, options);
        // The edit sits after the first match, so only the second is stale.
        let changed = insert_at(&original, 4, "XX");
        assert_eq!(changed.to_string(), "foo XXbar foo\n");
        let transaction = state.replace_all(&changed, "Q").unwrap();
        assert_eq!(apply(&changed, &transaction), "Q XXbar foo\n");
    }
}

#[test]
fn a_match_whose_text_changed_in_place_is_skipped() {
    let state = search_state("foo foo\n", "foo", opts(true, false, false));
    let changed = Rope::from("fox foo\n");
    let transaction = state.replace_all(&changed, "Q").unwrap();
    assert_eq!(apply(&changed, &transaction), "fox Q\n");
}

#[test]
fn stale_multibyte_ranges_do_not_corrupt_the_text() {
    let original = Rope::from("é foo\n");
    let state = search_state("é foo\n", "foo", opts(true, false, false));
    // "é" (two bytes) becomes "e" (one byte): the stored range now points past
    // the real match.
    let shrink = pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::replace(
        BufferOffset::ZERO..BufferOffset::new(2),
        "e",
    )]);
    let changed = Rope::from(apply(&original, &shrink).as_str());
    assert_eq!(changed.to_string(), "e foo\n");
    let result = state
        .replace_all(&changed, "Q")
        .map_or_else(|| changed.to_string(), |t| apply(&changed, &t));
    assert_eq!(result, "e foo\n");
    assert!(result.ends_with('\n'));

    // A stored range that splits a character is rejected, not applied.
    let wide = Rope::from("日本 foo\n");
    let split = search_state("日本 foo\n", "foo", opts(true, false, false));
    let narrow = Rope::from("日 foo\n");
    assert!(split.replace_all(&narrow, "Q").is_none());
    assert_eq!(wide.to_string(), "日本 foo\n");
}

#[test]
fn replace_all_on_one_long_line_is_linear() {
    let line = "ab ".repeat(100_000);
    let text = format!("{line}\n");
    let rope = Rope::from(text.as_str());
    let state = search_state(&text, "ab", opts(true, false, false));
    assert_eq!(state.matches().len(), 100_000);
    let started = std::time::Instant::now();
    let transaction = state.replace_all(&rope, "x").unwrap();
    assert_eq!(transaction.edits.len(), 100_000);
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}

#[test]
fn a_background_job_keeps_the_old_matches_until_published() {
    let mut state = search_state("cat dog\n", "cat", opts(false, false, false));
    let old = state.matches().to_vec();
    let job = state.begin_query("dog", opts(false, false, false)).unwrap();
    assert_eq!(state.matches(), old, "old matches stay while searching");
    assert_eq!(state.searched_revision(), None, "and are not current");

    let rope = Rope::from("cat dog\n");
    let fresh = job.scan(&rope, || false).unwrap();
    state.publish(fresh, Revision::new(5));
    assert_eq!(state.searched_revision(), Some(Revision::new(5)));
    assert_eq!(
        state.matches(),
        [BufferOffset::new(4)..BufferOffset::new(7)]
    );
}

#[test]
fn a_cancelled_scan_publishes_nothing() {
    let mut state = FindState::new();
    let job = state.begin_query("猫", opts(false, false, false)).unwrap();
    let rope = Rope::from("猫\r\n🐈 猫\n");
    assert_eq!(job.scan(&rope, || true), None);
    assert_eq!(job.scan(&rope, || false).unwrap().len(), 2);
}

#[test]
fn a_failed_begin_keeps_the_previous_query_and_matches() {
    let mut state = search_state("cat\n", "cat", opts(false, false, false));
    let error = state
        .begin_query("(", opts(false, false, true))
        .unwrap_err();
    assert!(matches!(error, FindError::InvalidPattern(_)));
    assert_eq!(state.query(), "cat");
    assert_eq!(state.matches().len(), 1);
    assert_eq!(state.searched_revision(), Some(Revision::new(0)));
}

#[test]
fn an_empty_query_clears_at_once() {
    let mut state = search_state("cat\n", "cat", opts(false, false, false));
    let job = state.begin_query("", opts(false, false, false)).unwrap();
    assert!(state.matches().is_empty());
    assert_eq!(job.scan(&Rope::from("cat\n"), || false), Some(Vec::new()));
}

#[test]
fn stale_matches_are_never_replaced_after_a_slow_publish() {
    let text = Rope::from("cat cat\n");
    let mut state = FindState::new();
    let job = state.begin_query("cat", opts(false, false, false)).unwrap();
    let matches = job.scan(&text, || false).unwrap();
    // The document changed before the result was installed.
    let edited = insert_at(&text, 0, "xx");
    state.publish(matches, Revision::new(1));
    assert!(state.replace_all(&edited, "dog").is_none());
    assert!(state.replace_active(&edited, "dog").is_none());
}

#[test]
fn streaming_matches_preserve_offsets_across_all_utf8_and_crlf_splits() {
    let text = "α行\r\n\n🙂café 猫\r句\r\nabc\r";
    let job = FindState::new()
        .begin_query(r"^.+$", opts(true, false, true))
        .unwrap();
    for split in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
        let (a, b) = text.split_at(split);
        let mut seen = Vec::new();
        assert!(job.visit_line_matches(
            [a, "", b],
            || false,
            |hit| {
                let range = hit.range();
                assert_eq!(&text[range.start.get()..range.end.get()], hit.line());
                assert_eq!(hit.local_range(), 0..hit.line().len());
                seen.push((hit.row, hit.line().to_owned()));
                true
            }
        ));
        assert_eq!(
            seen,
            [
                (0, "α行".into()),
                (2, "🙂café 猫\r句".into()),
                (3, "abc\r".into())
            ]
        );
    }
}

#[test]
fn long_fragmented_lines_can_be_cancelled_before_they_are_joined() {
    use std::cell::Cell;
    let reads = Cell::new(0);
    let chunks = std::iter::repeat_n("abc", 10000).inspect(|_| reads.set(reads.get() + 1));
    let job = FindState::new()
        .begin_query("abc", FindOptions::default())
        .unwrap();
    assert!(!job.visit_line_matches(chunks, || reads.get() > 4, |_| panic!("no complete row")));
    assert!(reads.get() < 10);
}

#[test]
fn paint_uses_only_the_visible_current_matches_and_an_immutable_active_index() {
    let mut state = FindState::new();
    let rev = Revision::new(7);
    let span = |start, end| BufferOffset::new(start)..BufferOffset::new(end);
    state.publish((0..80_000).map(|i| span(i * 4, i * 4 + 3)).collect(), rev);
    let tail = span(319990, 319996);
    state.select_next(BufferOffset::new(319992));
    let before = state.highlights(rev);
    assert_eq!(
        before
            .overlapping(&tail)
            .map(|(r, a)| (r.start.get(), a))
            .collect::<Vec<_>>(),
        vec![(319988, false), (319992, true)]
    );
    state.select_next(BufferOffset::new(0));
    assert!(state.highlights(rev).overlapping(&tail).all(|(_, a)| !a));
    assert!(before.overlapping(&tail).any(|(_, a)| a));
    assert_eq!(before.overlapping(&span(1, 1)).count(), 0);
    assert_eq!(before.overlapping(&span(3, 4)).count(), 0);
    assert_eq!(
        state
            .highlights(Revision::new(8))
            .overlapping(&tail)
            .count(),
        0
    );
    state.begin_query("other", FindOptions::default()).unwrap();
    assert_eq!(state.highlights(rev).overlapping(&tail).count(), 0);
    assert_eq!(before.overlapping(&tail).count(), 2);
}
