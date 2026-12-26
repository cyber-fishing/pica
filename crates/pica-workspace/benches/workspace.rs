//! Synthetic M2 workspace index/search/rename benchmarks.

#![allow(clippy::unwrap_used, missing_docs)]

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use pica_editor::FindOptions;
use pica_workspace::{SearchQuery, WorkspaceConfig, WorkspaceSession};

const DOCUMENTS: usize = 256;

struct Fixture {
    _root: tempfile::TempDir,
    session: WorkspaceSession,
}

fn fixture() -> Fixture {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("target.md"), "# Target\n\nneedle target\n").unwrap();
    for index in 0..DOCUMENTS {
        std::fs::write(
            root.path().join(format!("note-{index:03}.md")),
            format!(
                "---\ntitle: Note {index}\ntags: [benchmark, 中文]\n---\n# Heading {index} 🙂\n\nneedle body {index}\n[target](target.md#target)\n[missing](missing-{index}.png)\n"
            ),
        )
        .unwrap();
    }
    let session = WorkspaceSession::open(root.path(), WorkspaceConfig::default()).unwrap();
    Fixture {
        _root: root,
        session,
    }
}

fn workspace(c: &mut Criterion) {
    let fixture = fixture();
    let mut group = c.benchmark_group("workspace_257_documents");
    group.sample_size(10);
    group.bench_function("index_outlines_metadata_links", |b| {
        b.iter_batched(
            || fixture.session.snapshot(),
            |snapshot| snapshot.index(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("index_outlines_metadata_links_cold", |b| {
        b.iter_batched(
            || {
                let fresh = tempfile::tempdir().unwrap();
                std::fs::write(fresh.path().join("target.md"), "# Target\n\nneedle target\n")
                    .unwrap();
                for index in 0..DOCUMENTS {
                    std::fs::write(
                        fresh.path().join(format!("note-{index:03}.md")),
                        format!(
                            "---\ntitle: Note {index}\ntags: [benchmark, 中文]\n---\n# Heading {index} 🙂\n\nneedle body {index}\n[target](target.md#target)\n[missing](missing-{index}.png)\n"
                        ),
                    )
                    .unwrap();
                }
                let session =
                    WorkspaceSession::open(fresh.path(), WorkspaceConfig::default()).unwrap();
                (fresh, session.snapshot())
            },
            |(_fresh, snapshot)| snapshot.index(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("search_all_needle_hits", |b| {
        b.iter_batched(
            || {
                (
                    fixture.session.snapshot(),
                    SearchQuery {
                        pattern: "needle".into(),
                        options: FindOptions::default(),
                        limit: usize::MAX,
                    },
                )
            },
            |(snapshot, query)| snapshot.search(&query).unwrap(),
            BatchSize::LargeInput,
        );
    });
    group.bench_function("rename_reference_plan", |b| {
        let from = fixture.session.resolve("target.md").unwrap();
        let to = fixture.session.resolve("renamed target🙂.md").unwrap();
        b.iter(|| fixture.session.plan_rename_references(&from, &to).unwrap());
    });
    group.finish();
}

fn presentation(c: &mut Criterion) {
    use pica_buffer::{BufferOffset, InputEdit, Rope};
    use pica_markdown::{DialectFlags, SyntaxTree};
    use pica_workspace::{
        DocumentPresentationRecord, PresentationIndex, compute_document_fingerprints_from_tree,
        resolve_presentation,
    };

    let unit = "中文段落 🙂\n\n| Name | Value |\n| --- | ---: |\n| 中文 | 42 |\n\n~~~rust\nfn main() {}\n~~~\n\n";
    let mut text = Rope::from(unit.repeat(8192).as_str());
    let tree = SyntaxTree::parse(&text, DialectFlags::pica());
    let mut initial = PresentationIndex::default();
    initial.update(&tree, &text.reader());
    text.replace(BufferOffset::ZERO..BufferOffset::ZERO, "改")
        .unwrap();
    let edited = tree.reparse(
        &text,
        InputEdit {
            start: BufferOffset::ZERO,
            old_end: BufferOffset::ZERO,
            new_end: BufferOffset::new("改".len()),
        },
    );
    let record = DocumentPresentationRecord::default();
    let mut group = c.benchmark_group("presentation_8192_repetitions");
    group.sample_size(10);
    group.bench_function("full_fingerprints", |b| {
        b.iter(|| {
            let fps = compute_document_fingerprints_from_tree(&edited, &text.to_string());
            let presentation = resolve_presentation(&record, &fps);
            (fps, presentation)
        });
    });
    group.bench_function("initial_index", |b| {
        b.iter(|| {
            let mut index = PresentationIndex::default();
            index.update(&edited, &text.reader());
            (index.resolve(&record), index)
        });
    });
    group.bench_function("paragraph_edit", |b| {
        b.iter_batched_ref(
            || initial.clone(),
            |index| {
                index.update(&edited, &text.reader());
                std::hint::black_box(&*index);
                index.resolve(&record)
            },
            BatchSize::LargeInput,
        );
    });
    group.finish();
}

fn comment_anchors(c: &mut Criterion) {
    use pica_workspace::{TextQuoteSelector, relocate_selector};

    let text = (0..16384)
        .map(|i| format!("section {i:08} TODO fix one value 第{i} 段内容。\n"))
        .collect::<String>();
    let start = text.rfind("TODO").unwrap();
    let selector = TextQuoteSelector::from_range(&text, start..start + 4, None).unwrap();
    let changed = text.replace("value 第", "value 改");
    let mut group = c.benchmark_group("comment_anchor");
    group.bench_function("repeated_quote", |b| {
        b.iter(|| relocate_selector(&text, &selector))
    });
    group.bench_function("changed_context", |b| {
        b.iter(|| relocate_selector(&changed, &selector))
    });
    let flank = "界".repeat(32);
    let original = format!("{flank}{}{flank}", "天".repeat(256));
    let edited = original.replacen(&"天".repeat(131), &format!("{}海", "天".repeat(130)), 1);
    let selector =
        TextQuoteSelector::from_range(&original, flank.len()..original.len() - flank.len(), None)
            .unwrap();
    group.bench_function("edited_quote", |b| {
        b.iter(|| relocate_selector(&edited, &selector))
    });
    group.finish();
}

fn diagnostics_3000_documents(c: &mut Criterion) {
    use pica_workspace::{WorkspaceDiagnosticsCache, WorkspaceDiagnosticsCancel};

    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("assets")).unwrap();
    std::fs::write(root.path().join("assets/shared.png"), b"\x89PNG\r\n\x1a\n").unwrap();
    for index in 0..3_000 {
        let body = if index % 10 == 0 {
            format!(
                "# Note {index}\n\n![shared](assets/shared.png)\n\n| A | B |\n| - | - |\n| 中文 | {index} |\n"
            )
        } else {
            format!(
                "# Note {index}\n\nParagraph {index} with $x + y$ and `code`.\n\n```rust\nlet v = {index};\n```\n"
            )
        };
        std::fs::write(root.path().join(format!("note-{index:04}.md")), body).unwrap();
    }
    let session =
        WorkspaceSession::open_unwatched(root.path(), WorkspaceConfig::default()).unwrap();
    let cancel = WorkspaceDiagnosticsCancel::new();

    let mut group = c.benchmark_group("diagnostics_3000_documents");
    group.sample_size(10);
    group.bench_function("cold_parallel_scan", |b| {
        b.iter_batched(
            || {
                session
                    .diagnostics_snapshot()
                    .with_cache(WorkspaceDiagnosticsCache::new())
            },
            |snapshot| snapshot.scan(&cancel),
            BatchSize::LargeInput,
        );
    });
    // Prime the session's shared cache once for warm/incremental measurements.
    let _ = session.diagnostics_snapshot().scan(&cancel);
    group.bench_function("warm_cached_scan", |b| {
        b.iter(|| session.diagnostics_snapshot().scan(&cancel));
    });
    let mut toggle = 0usize;
    group.bench_function("incremental_single_file_edit", |b| {
        b.iter(|| {
            toggle += 1;
            std::fs::write(
                root.path().join("note-0001.md"),
                format!("# Note 1\n\nEdited revision {toggle}.\n"),
            )
            .unwrap();
            session.diagnostics_snapshot().scan(&cancel)
        });
    });
    group.bench_function("asset_delete_vmd203_invalidation", |b| {
        b.iter(|| {
            let asset = root.path().join("assets/shared.png");
            std::fs::remove_file(&asset).unwrap();
            let missing_report = session.diagnostics_snapshot().scan(&cancel);
            std::fs::write(&asset, b"\x89PNG\r\n\x1a\n").unwrap();
            let restored_report = session.diagnostics_snapshot().scan(&cancel);
            (
                missing_report.problem_count(),
                restored_report.problem_count(),
            )
        });
    });
    group.finish();
}

fn media_probe_5000_images(c: &mut Criterion) {
    // Minimal valid 1x1 RGBA PNG.
    const TINY_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, b'I',
        b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    let root = tempfile::tempdir().unwrap();
    let assets = root.path().join("assets");
    std::fs::create_dir_all(&assets).unwrap();
    for i in 0..5_000 {
        std::fs::write(assets.join(format!("img-{i:04}.png")), TINY_PNG).unwrap();
    }
    let session =
        WorkspaceSession::open_unwatched(root.path(), WorkspaceConfig::default()).unwrap();
    let prober = session.media_prober();
    let mid = session.resolve("assets/img-2500.png").unwrap();
    let sample_paths: Vec<_> = (0..200)
        .map(|i| {
            session
                .resolve(&format!("assets/img-{:04}.png", i * 25))
                .unwrap()
        })
        .collect();

    let mut group = c.benchmark_group("media_probe_5000_images");
    group.sample_size(10);
    group.bench_function("adjacent_images_mid", |b| {
        b.iter(|| prober.adjacent_images(&mid));
    });
    group.bench_function("probe_200_distinct_images", |b| {
        b.iter(|| {
            let mut ok = 0usize;
            for p in &sample_paths {
                if prober.probe(p).is_ok() {
                    ok += 1;
                }
            }
            ok
        });
    });
    group.finish();
}

fn media_audit_500_notes(c: &mut Criterion) {
    const TINY_PNG: &[u8] = &[
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D',
        b'R', 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, b'I', b'D', b'A', b'T', 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, b'I',
        b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82,
    ];
    let root = tempfile::tempdir().unwrap();
    let vault = root.path().join(".pica-assets/images");
    let scattered = root.path().join("assets");
    std::fs::create_dir_all(&vault).unwrap();
    std::fs::create_dir_all(&scattered).unwrap();
    std::fs::write(vault.join("managed.png"), TINY_PNG).unwrap();
    std::fs::write(scattered.join("scattered.png"), TINY_PNG).unwrap();
    for i in 0..500 {
        std::fs::write(
            root.path().join(format!("note-{i:03}.md")),
            format!(
                "# Note {i}\n\nParagraph {i}.\n\n![m](.pica-assets/images/managed.png)\n![s](assets/scattered.png)\n"
            ),
        )
        .unwrap();
    }
    let cfg = WorkspaceConfig::default();
    let mut group = c.benchmark_group("media_audit_500_notes");
    group.sample_size(10);
    group.bench_function("scan_media_vault", |b| {
        b.iter(|| {
            pica_workspace::scan_media_vault(root.path(), &cfg, ".pica-assets", &[]).unwrap()
        });
    });
    group.bench_function("plan_media_collection", |b| {
        b.iter(|| {
            pica_workspace::plan_media_collection(root.path(), &cfg, ".pica-assets", &[]).unwrap()
        });
    });
    group.finish();
}

criterion_group!(
    benches,
    workspace,
    presentation,
    comment_anchors,
    diagnostics_3000_documents,
    media_probe_5000_images,
    media_audit_500_notes
);
criterion_main!(benches);
