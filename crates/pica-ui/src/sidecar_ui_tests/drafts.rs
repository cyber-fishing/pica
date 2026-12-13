//! Replies and drafts stay reachable while the filter or backing file changes.

use super::*;

fn reply_draft() -> (TestRuntime, SidecarStore, String) {
    let wb = TestWorkbench::new()
        .with_file("note.md", SAMPLE_DOC)
        .enable_all_plugins()
        .open_markdown("note.md")
        .live();
    let mut store = SidecarStore::open(wb.root(), "second-device").unwrap();
    let comment = store
        .add_comment(
            "note.md",
            NewCommentInput {
                id: None,
                selector: TextQuoteSelector::from_range(
                    SAMPLE_DOC,
                    0..SAMPLE_DOC.find('\n').unwrap(),
                    Some("h[0]".into()),
                )
                .unwrap(),
                author: "编辑".to_owned(),
                agent: None,
                body: "请核对这张表。".to_owned(),
            },
        )
        .unwrap();
    let mut rt = wb.boot_strict((1280., 820.), true);
    dispatch_effect(&mut rt, CommandEffect::ToggleComments);
    poll_workbench(&mut rt);
    rt.click_settle(&format!("comment-reply-btn-{}", comment.id));
    type_into_focused(&mut rt, "还有一项要核实。");
    assert_eq!(
        rt.main_win().sub.comments_panel.reply_body.text,
        "还有一项要核实。"
    );
    (rt, store, comment.id)
}

#[test]
fn filtering_and_external_resolution_keep_typed_reply_in_reach() {
    let (mut rt, store, id) = reply_draft();
    rt.click_settle(COMMENTS_FILTER_RESOLVED_KEY);
    assert!(rt.has_key("comments-reply-input"));
    assert!(!rt.has_text("h[0]"));
    rt.click_settle("comments-reply-submit");
    assert!(rt.has_key(&format!("comment-thread-{id}")));
    assert_eq!(
        store.list_comments("note.md").unwrap()[0].replies[0].body,
        "还有一项要核实。"
    );
    assert!(!rt.has_key("comments-reply-input"));
    assert_eq!(rt.active_text(), SAMPLE_DOC);

    let (mut rt, mut store, id) = reply_draft();
    store
        .set_comment_status("note.md", &id, CommentStatus::Resolved)
        .unwrap();
    rt.main_win_mut().sub.sidecar.mark_disk_dirty();
    poll_workbench(&mut rt);
    assert!(rt.has_key("comments-reply-input"));
    rt.click_settle("comments-reply-submit");
    assert!(rt.has_key(&format!("comment-thread-{id}")));
    let threads = store.list_comments("note.md").unwrap();
    assert_eq!(threads[0].status, CommentStatus::Resolved);
    assert_eq!(threads[0].replies.len(), 1);
}

#[test]
fn another_device_deleting_last_thread_never_traps_the_reply_draft() {
    let (mut rt, mut store, id) = reply_draft();
    store.delete_comment("note.md", &id).unwrap();
    rt.main_win_mut().sub.sidecar.mark_disk_dirty();
    poll_workbench(&mut rt);
    assert!(!rt.has_key("comments-reply-submit"));
    assert!(rt.has_key("comments-reply-input"));
    assert!(rt.has_key("comments-reply-copy"));
    rt.click_settle("comments-reply-copy");
    assert_eq!(
        rt.main_win().sub.comments_panel.reply_body.text,
        "还有一项要核实。"
    );
    rt.click_settle("comments-reply-cancel");
    assert!(rt.has_key(COMMENTS_NEW_BTN_KEY));
    rt.click_settle(COMMENTS_NEW_BTN_KEY);
    assert!(rt.has_key(COMMENTS_COMPOSER_INPUT_KEY));
    assert!(store.list_comments("note.md").unwrap().is_empty());
}

#[test]
fn broken_comment_file_is_distinct_from_empty_and_recovers_without_losing_draft() {
    let (mut rt, store, _) = reply_draft();
    let root = rt.state.workspace.root();
    let path = root.join(".pica-comments/second-device").join(format!(
        "{}.json",
        pica_workspace::document_comments_hash("note.md")
    ));
    let original = fs::read(&path).unwrap();
    fs::write(&path, "{").unwrap();
    rt.main_win_mut().sub.sidecar.mark_disk_dirty();
    poll_workbench(&mut rt);
    assert!(rt.has_key("comments-load-error"));
    assert!(rt.has_key("comments-reply-input"));
    assert!(!rt.has_key("comments-reply-submit"));
    assert!(rt.has_key("comments-refresh-btn"));
    fs::write(&path, &original).unwrap();
    rt.click_settle("comments-refresh-btn");
    assert!(!rt.has_key("comments-load-error"));
    rt.click_settle("comments-reply-submit");
    let comments = store.list_comments("note.md").unwrap();
    assert_eq!(comments[0].replies.len(), 1);
    assert_eq!(comments[0].replies[0].body, "还有一项要核实。");
    assert_eq!(rt.active_text(), SAMPLE_DOC);
}

#[test]
fn every_comment_control_stays_inside_the_resized_rail() {
    let (mut rt, _, id) = reply_draft();
    rt.click_settle("comments-reply-cancel");
    for lang in [Language::SimplifiedChinese, Language::English] {
        let _locale = crate::i18n::with_test_locale(crate::i18n::resolve(lang, &[]));
        set_language(&mut rt, lang);
        for width in [176., 220., 251., 252., 260., 288., 368.] {
            rt.main_win_mut().outline_inspector_width = width;
            rt.main_win_mut().outline_width_live.set(width);
            rt.settle();
            let [left, _, w, _] = rt.element_rect(COMMENTS_PANEL_KEY);
            assert!(
                (w + 6. - width).abs() < 1.0,
                "expected {width}, actual body {w}"
            );
            let mut tab_y = vec![];
            for key in [
                "inspector-tab-actions",
                "desk-outline",
                COMMENTS_TOGGLE_KEY,
                "desk-tasks",
            ] {
                let [x, y, b, _] = rt.element_rect(key);
                assert!(
                    x >= left - 1. && x + b <= left + w + 1.,
                    "{key} outside {lang:?} {width}"
                );
                tab_y.push(y);
            }
            assert_eq!(tab_y[0], tab_y[1], "first row {lang:?} {width}");
            assert_eq!(tab_y[2], tab_y[3], "last row {lang:?} {width}");
            if width >= 288. {
                assert_eq!(tab_y[0], tab_y[3], "default rail {lang:?}");
            }
            audit_runtime(&rt).assert_clean(&format!("sidecar-resized-{lang:?}-{width}"));
            let mut controls = vec![];
            for key in [
                "comments-filter-open",
                COMMENTS_FILTER_RESOLVED_KEY,
                COMMENTS_FILTER_ALL_KEY,
                COMMENTS_NEW_BTN_KEY,
                "comments-refresh-btn",
                &format!("comment-reply-btn-{id}"),
                &format!("comment-resolve-btn-{id}"),
                &format!("comment-delete-btn-{id}"),
            ] {
                let [x, y, b, h] = rt.element_rect(key);
                assert!(
                    x >= left - 1. && x + b <= left + w + 1. && b >= 22. && h >= 24.,
                    "{lang:?} {width} {key} {x}+{b} in {left}+{w}"
                );
                assert!(
                    controls.iter().all(|&(px, py, pw, ph)| x + b <= px + 1.
                        || x + 1. >= px + pw
                        || y + h <= py + 1.
                        || y + 1. >= py + ph),
                    "overlap at {key} {width} {lang:?}"
                );
                controls.push((x, y, b, h));
            }
        }
    }
}

#[test]
fn pages_limit_mounted_threads_and_show_a_new_comment_even_from_the_last_page() {
    let (mut rt, mut store, first) = reply_draft();
    rt.click_settle("comments-reply-cancel");
    for i in 1..=crate::comments_panel::PAGE_SIZE {
        store
            .add_comment(
                "note.md",
                NewCommentInput {
                    id: Some(format!("page-{i}")),
                    selector: TextQuoteSelector::from_range(SAMPLE_DOC, 0..2, None).unwrap(),
                    author: "A".into(),
                    agent: None,
                    body: format!("Note {i}"),
                },
            )
            .unwrap();
    }
    rt.main_win_mut().sub.sidecar.mark_disk_dirty();
    poll_workbench(&mut rt);
    assert!(!rt.has_key(&format!("comment-thread-{first}")));
    rt.click_settle("comments-next");
    assert!(rt.has_key(&format!("comment-thread-{first}")));
    assert!(!rt.has_key("comment-thread-page-1"));
    rt.click_settle(COMMENTS_NEW_BTN_KEY);
    type_into_focused(&mut rt, "New item from page 2.");
    rt.click_settle(COMMENTS_COMPOSER_SUBMIT_KEY);
    assert!(rt.has_text("New item from page 2."));
    assert!(!rt.has_key("comments-prev"));
    assert_eq!(rt.main_win().sub.comments_panel.page, 0);
}

#[test]
fn a_broken_table_settings_file_cannot_duplicate_or_hide_a_successful_reply() {
    let (mut rt, store, _) = reply_draft();
    let dir = rt.state.workspace.root().join(".pica-meta/second-device");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(pica_workspace::shard_file_name("note.md"));
    fs::write(&path, "{").unwrap();
    rt.click_settle("comments-reply-submit");
    poll_workbench(&mut rt);
    let current = rt.main_win().sub.sidecar.active().unwrap();
    assert!(current.presentation_error.is_some());
    assert!(current.comments_error.is_none());
    assert_eq!(current.resolved.comments[0].thread.replies.len(), 1);
    assert!(!rt.has_key("comments-reply-input"));
    assert!(!rt.has_key("comments-load-error"));
    let comments = store.list_comments("note.md").unwrap();
    assert_eq!(comments[0].replies.len(), 1);
    assert_eq!(rt.active_text(), SAMPLE_DOC);
    assert_eq!(fs::read_to_string(path).unwrap(), "{");
}
