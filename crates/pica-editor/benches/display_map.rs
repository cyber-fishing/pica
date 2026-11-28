//! A keystroke's whole cost on a large document: `DocumentSession::commit`
//! plus the pane's next `DisplayMap`, for N, 2N and 4N top-level blocks. The
//! time must not grow with the block count; the untouched-block sharing ratio
//! is printed so a full rebuild cannot pass as an incremental one.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use pica_buffer::{BufferMetadata, BufferOffset, Rope, TextEdit, Timestamp, Transaction};
use pica_editor::{DisplayMap, DocumentSession, ProjectionPolicy};
use pica_markdown::DialectFlags;

const BASE_SECTIONS: usize = 1_000;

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

fn build(session: &DocumentSession, at: usize, previous: Option<&DisplayMap>) -> DisplayMap {
    let caret = BufferOffset::new(at + 1);
    DisplayMap::build(
        session.text(),
        session.syntax(),
        ProjectionPolicy::LiveWysiwyg,
        &[caret..caret],
        previous,
    )
}

fn display_map(c: &mut Criterion) {
    let mut group = c.benchmark_group("commit_and_display_map");
    group.sample_size(20);
    for factor in [1, 2, 4] {
        let sections = BASE_SECTIONS * factor;
        let mut session = session(sections);
        let at = {
            let text = session.text().to_string();
            text.find(&format!("粗体{}", sections / 2)).unwrap() + "粗体".len()
        };
        let mut map = build(&session, at, None);
        let blocks = session.syntax().top_level_count();
        keystroke(&mut session, at, 1);
        let next = build(&session, at, Some(&map));
        eprintln!(
            "{blocks} blocks: {} shared with the previous map",
            next.shared_block_count(&map)
        );
        map = next;
        let mut clock = 2;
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
                map = build(&session, at, Some(&map));
            });
        });
    }
    group.finish();
}

criterion_group!(benches, display_map);
criterion_main!(benches);
