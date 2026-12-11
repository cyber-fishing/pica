//! A keystroke's whole cost on a large document: `DocumentSession::commit`
//! plus the pane's next `ViewportProjection` and querying a visible window of
//! blocks around the caret, for N, 2N and 4N top-level blocks. The time must
//! not grow with the block count.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use pica_buffer::{BufferMetadata, BufferOffset, Rope, TextEdit, Timestamp, Transaction};
use pica_editor::{DocumentSession, FoldSource, ProjectionPolicy, ViewportProjection};
use pica_markdown::DialectFlags;

const BASE_SECTIONS: usize = 1_000;
const VISIBLE_BLOCKS: usize = 32;

fn session(sections: usize) -> DocumentSession {
    let text: String = (0..sections)
        .map(|i| format!("## 标题 {i}\n\n段落 **粗体{i}** [链接](u{i}) 🙂\n\n"))
        .collect();
    DocumentSession::new(
        Rope::from(text),
        BufferMetadata::default(),
        DialectFlags::pica(),
    )
}

fn keystroke(session: &mut DocumentSession, at: usize, millis: u64) {
    let edit = TextEdit::insert(BufferOffset::new(at), "x");
    session
        .commit(
            None,
            &Transaction::new(vec![edit]),
            None,
            Timestamp::from_millis(millis),
        )
        .unwrap();
}

fn project_window(
    session: &DocumentSession,
    at: usize,
    previous: Option<&ViewportProjection>,
) -> ViewportProjection {
    let caret = BufferOffset::new(at + 1);
    let projection = ViewportProjection::new(
        session.text(),
        session.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[caret..caret],
        previous,
    );
    let total = session.syntax().top_level_count();
    let center = session.syntax().top_level_index_at(caret).unwrap_or(0);
    let start = center.saturating_sub(VISIBLE_BLOCKS / 2);
    let end = (start + VISIBLE_BLOCKS).min(total);
    for index in start..end {
        if let Some(range) = session.syntax().top_level_range(index) {
            std::hint::black_box(projection.folds_in(&range).count());
        }
    }
    projection
}

fn display_map(c: &mut Criterion) {
    let mut group = c.benchmark_group("commit_and_viewport_projection");
    group.sample_size(20);
    for factor in [1, 2, 4] {
        let sections = BASE_SECTIONS * factor;
        let mut session = session(sections);
        let at = {
            let text = session.text().to_string();
            text.find(&format!("粗体{}", sections / 2)).unwrap() + "粗体".len()
        };
        let mut projection = project_window(&session, at, None);
        let blocks = session.syntax().top_level_count();
        let mut clock = 1;
        let mut commit_only = self::session(sections);
        group.bench_with_input(BenchmarkId::new("commit_only", blocks), &blocks, |b, _| {
            b.iter(|| {
                clock += 1;
                keystroke(&mut commit_only, at, clock);
            });
        });
        group.bench_with_input(BenchmarkId::from_parameter(blocks), &blocks, |b, _| {
            b.iter(|| {
                clock += 1;
                keystroke(&mut session, at, clock);
                projection = project_window(&session, at, Some(&projection));
            });
        });
    }
    group.finish();
}

criterion_group!(benches, display_map);
criterion_main!(benches);
