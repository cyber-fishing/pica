use super::*;

#[test]
fn late_titles_and_unsaved_sections_outrank_filename_prefixes_across_large_workspaces() {
    let dir = tempfile::tempdir().expect("tempdir");
    for n in 0..1502 {
        std::fs::write(dir.path().join(format!("{n:04}.md")), "# 课件").expect("write");
    }
    for n in 0..60 {
        std::fs::write(dir.path().join(format!("强化学习-{n}.md")), "# 无关").expect("write");
    }
    std::fs::write(dir.path().join("课程.md"), "# 强化学习\n").expect("write");
    std::fs::write(dir.path().join("项目.md"), "# 实验\n").expect("write");
    let mut session = WorkspaceSession::open(dir.path(), Default::default()).expect("open");
    let id = session
        .open_document(&ws(&session, "项目.md"))
        .expect("open note");
    let doc = session.document_mut(id).expect("doc");
    doc.commit(
        None,
        &pica_buffer::Transaction::new(vec![pica_buffer::TextEdit::insert(
            doc.text().end(),
            "\n## 强化学习\n\n未保存".to_owned(),
        )]),
        None,
        crate::state::monotonic_now_timestamp(),
    )
    .expect("edit");
    let files = session.markdown_files().expect("files");
    let index = NoteIndex::new(&session);
    let query = |needle: &str| {
        Query {
            files: &files,
            recents: &[],
            starred: &[],
            index: Some(&index),
            query: needle,
            cancel: &ScanCancel::new(),
        }
        .run(|_| {})
    };
    let cold = query("强化学习");
    assert_eq!(cold.rows.len(), ROW_LIMIT);
    assert_eq!(
        cold.rows[0].action(),
        QuickOpenAction::OpenPath("课程.md".to_owned())
    );
    assert_eq!(
        cold.rows[1].action(),
        QuickOpenAction::OpenHeading {
            path: "项目.md".to_owned(),
            heading: "强化学习".to_owned(),
        }
    );
    assert!(cold.meta["项目.md"].preview.contains("未保存"));
    assert_eq!(query("强化学习").rows, cold.rows);
    assert_eq!(
        query("项目").rows[0].action(),
        QuickOpenAction::OpenPath("项目.md".to_owned())
    );
}

fn ws(root: &WorkspaceSession, rel: &str) -> WorkspacePath {
    root.resolve(rel).expect("valid path")
}

#[test]
fn empty_query_orders_recents_first_and_fuzzy_ranks_matches() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("alpha.md"), "# A").expect("write");
    std::fs::create_dir_all(dir.path().join("docs")).expect("mkdir");
    std::fs::write(dir.path().join("docs/guide.pdf"), b"%PDF-1.4").expect("write");
    std::fs::create_dir_all(dir.path().join("notes")).expect("mkdir");
    std::fs::write(dir.path().join("notes/周报.md"), "# 周报").expect("write");
    let session = WorkspaceSession::open(dir.path(), pica_workspace::WorkspaceConfig::default())
        .expect("open");

    let files = vec![
        ws(&session, "alpha.md"),
        ws(&session, "docs/guide.pdf"),
        ws(&session, "notes/周报.md"),
    ];
    let recents = vec![ws(&session, "notes/周报.md")];
    let empty = rows_for(&files, &recents, "");
    assert_eq!(empty[0].path, "notes/周报.md");
    assert!(empty[0].is_recent);
    assert!(empty.iter().any(|r| r.path == "docs/guide.pdf" && r.is_pdf));

    let filtered = rows_for(&files, &recents, "周报");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].path, "notes/周报.md");
}

#[test]
fn pending_query_never_opens_the_previous_result_or_survives_dismissal() {
    let dir = tempfile::tempdir().unwrap();
    let session =
        WorkspaceSession::open(dir.path(), pica_workspace::WorkspaceConfig::default()).unwrap();
    let file = ws(&session, "old.md");
    let mut panel = QuickOpen::new();
    panel.open = true;
    panel.all_files = Arc::new(vec![file; 2001]);
    panel.rows = rows_for(&panel.all_files, &[], "");
    assert!(panel.confirm(true).is_some());
    panel.query = TextEdit::new("a.different.query");
    panel.schedule_rank();
    assert!(panel.rows.is_empty());
    assert!(panel.submit(true).is_none());
    assert!(panel.take_ready_action().is_none());
    panel.close();
    assert!(panel.take_ready_action().is_none());
    assert!(panel.all_files.is_empty());
    panel.open = true;
    panel.loading = true;
    assert!(panel.submit(true).is_none());
    panel.loading = false;
    assert_eq!(
        panel.take_ready_action(),
        Some(QuickOpenAction::SearchWorkspace("a.different.query".into()))
    );
    assert!(panel.take_ready_action().is_none());
}

#[test]
fn zero_match_falls_back_to_workspace_search() {
    let mut qo = QuickOpen::new();
    qo.set_query("needle");
    assert_eq!(
        qo.confirm(true),
        Some(QuickOpenAction::SearchWorkspace("needle".to_owned()))
    );
    assert_eq!(qo.confirm(false), None);
}

#[test]
fn quick_open_ranks_starred_first_and_matches_h1_title_and_headings() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        dir.path().join("01-raw.md"),
        "# 体系结构导论\n\n## 寄存器约定\n\n这里是正文第一段。\n",
    )
    .expect("write");
    std::fs::write(dir.path().join("02-other.md"), "# 笔记二\n").expect("write");
    let session = WorkspaceSession::open(dir.path(), pica_workspace::WorkspaceConfig::default())
        .expect("open");
    let files = vec![ws(&session, "01-raw.md"), ws(&session, "02-other.md")];
    let index = NoteIndex::new(&session);
    let query = |q: &str, starred: &[String]| {
        Query {
            files: &files,
            recents: &[],
            starred,
            index: Some(&index),
            query: q,
            cancel: &ScanCancel::new(),
        }
        .run(|_| {})
    };
    let meta = query("", &[]).meta;
    assert_eq!(meta["01-raw.md"].title.as_deref(), Some("体系结构导论"));
    assert!(meta["01-raw.md"].headings.iter().any(|h| h == "寄存器约定"));
    assert!(meta["01-raw.md"].preview.contains("这里是正文第一段"));

    // Empty query puts starred notes ahead of everything else.
    let empty = query("", &["02-other.md".to_owned()]).rows;
    assert_eq!(empty[0].path, "02-other.md");
    assert!(empty[0].is_starred);

    // Searching by H1 title finds `01-raw.md` even though filename has no Chinese.
    let by_title = query("体系结构", &[]).rows;
    assert_eq!(by_title.len(), 1);
    assert_eq!(by_title[0].path, "01-raw.md");

    // Searching by ## section heading finds `01-raw.md` with matched_heading populated.
    let by_heading = query("寄存器", &[]).rows;
    assert_eq!(by_heading.len(), 1);
    assert_eq!(by_heading[0].path, "01-raw.md");
    assert_eq!(by_heading[0].matched_heading.as_deref(), Some("寄存器约定"));
}

#[test]
fn fulltext_scan_skips_non_markdown_assets_ahead_of_notes() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("assets")).expect("mkdir assets");
    for i in 0..500 {
        std::fs::write(dir.path().join(format!("assets/img-{i:03}.png")), b"png")
            .expect("write png");
    }
    std::fs::create_dir_all(dir.path().join("notes")).expect("mkdir notes");
    std::fs::write(
        dir.path().join("notes/needle.md"),
        "# Note\n\nBody contains xylophone42 token.\n",
    )
    .expect("write note");
    let session = WorkspaceSession::open(dir.path(), pica_workspace::WorkspaceConfig::default())
        .expect("open");
    let mut files: Vec<WorkspacePath> = (0..500)
        .map(|i| ws(&session, &format!("assets/img-{i:03}.png")))
        .collect();
    files.push(ws(&session, "notes/needle.md"));
    let index = NoteIndex::new(&session);
    let matches = Query {
        files: &files,
        recents: &[],
        starred: &[],
        index: Some(&index),
        query: "xylophone42",
        cancel: &ScanCancel::new(),
    }
    .run(|_| {});
    assert!(
        matches.rows.iter().any(|r| r.path == "notes/needle.md"),
        "expected notes/needle.md in fulltext hits, got {:?}",
        matches.rows.iter().map(|r| &r.path).collect::<Vec<_>>()
    );
}
