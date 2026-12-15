use crate::dock::PaneTab;
use crate::state::MAIN_WINDOW_KEY;
use crate::test_support::{TestRuntime, TestWorkbench};
use crate::workbench_host::open_workspace_path;

fn open(rt: &mut TestRuntime, path: &str, preview: bool) {
    rt.with_tx(|s, tx| open_workspace_path(s, MAIN_WINDOW_KEY, path, preview, tx).unwrap());
    rt.settle_frames(2);
}

#[test]
fn cycling_previews_releases_documents_resources_and_snapshots() {
    let mut wb = TestWorkbench::new()
        .unwatched()
        .with_file("keep.md", "Keep")
        .open_markdown("keep.md")
        .live();
    let profile = std::env::var_os("PICA_PREVIEW_PROFILE").is_some();
    let text = "阅读笔记与实验记录，比较多次实验里的差异和随机因素对最终结果的影响。\n\n"
        .repeat(if profile { 1000 } else { 4 });
    let count = if profile { 48 } else { 12 };
    for i in 0..count {
        wb = wb
            .with_file(&format!("note-{i}.md"), &text)
            .with_file(&format!("data-{i}.bin"), [0, 1, 2]);
    }
    let mut rt = wb.boot_strict((1280., 760.), false);
    let kept = rt.active_doc();
    for i in 0..count {
        open(&mut rt, &format!("note-{i}.md"), true);
        assert_eq!(rt.active_text(), text);
    }
    if profile {
        eprintln!(
            "stats: bytes={} docs={} tabs={} panes={} snapshots={}",
            text.len(),
            rt.state.workspace.open_documents().count(),
            rt.main_win().pane.tabs().tabs().len(),
            rt.main_win().sub.dock.active().unwrap().editor_panes.len(),
            rt.main_win().snapshot_cache.borrow().len()
        );
    }
    let last = rt.active_doc();
    assert_ne!(last, kept);
    assert_eq!(rt.state.workspace.open_documents().count(), 2);
    assert_eq!(rt.main_win().pane.tabs().tabs().len(), 2);
    assert_eq!(
        rt.main_win().sub.dock.active().unwrap().editor_panes.len(),
        2
    );
    assert!(rt.main_win().snapshot_cache.borrow().len() <= 2);
    assert!(rt.main_win().sub.saved_doc_scroll_anchors.len() <= 2);
    for i in 0..count {
        open(&mut rt, &format!("data-{i}.bin"), true);
    }
    assert_eq!(rt.state.workspace.open_documents().count(), 1);
    assert_eq!(rt.main_win().sub.resource_tabs.len(), 1);
    assert!(rt.state.workspace.document(last).is_none());
    open(&mut rt, "note-0.md", true);
    assert!(rt.main_win().sub.resource_tabs.is_empty());
    assert!(rt.main_win().sub.dock.closed.is_empty());
    assert_eq!(rt.doc_text(kept), "Keep");
}

#[test]
fn preview_replacement_activates_the_requested_file_and_preserves_modified_tabs() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("keep.md", "Keep")
        .with_file("first.md", "First")
        .with_file("second.md", "Second")
        .with_file("third.md", "Third")
        .open_markdown("keep.md")
        .live()
        .boot_strict((1250., 720.), false);
    open(&mut rt, "first.md", true);
    open(&mut rt, "keep.md", false);
    open(&mut rt, "second.md", true);
    let second = rt.active_doc();
    assert_eq!(rt.active_text(), "Second");
    assert_eq!(
        rt.main_win().sub.dock.active_tab(),
        Some(&PaneTab::Document(second))
    );
    rt.press_key(rune::Key::Text("Edited ".into()));
    open(&mut rt, "third.md", true);
    let pane = rt.main_win().sub.dock.active().unwrap();
    assert!(pane.contains(&PaneTab::Document(second)));
    assert!(!pane.is_preview(&PaneTab::Document(second)));
    assert_eq!(rt.doc_text(second), "Edited Second");
    assert_eq!(rt.active_text(), "Third");
}

#[test]
fn switching_preview_preserves_unsent_comments_even_from_a_background_tab() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("first.md", "First")
        .with_file("second.md", "Second")
        .with_file("keep.md", "Keep")
        .open_markdown("keep.md")
        .live()
        .boot_strict((1250., 720.), false);
    open(&mut rt, "first.md", true);
    let first = rt.active_doc();
    rt.select_range(0..5);
    rt.click_settle("selection-comment");
    rt.press_key(rune::Key::Text("请再检查这里".into()));
    open(&mut rt, "keep.md", false);
    open(&mut rt, "second.md", true);
    let pane = rt.main_win().sub.dock.active().unwrap();
    assert!(pane.contains(&PaneTab::Document(first)));
    assert!(!pane.is_preview(&PaneTab::Document(first)));
    open(&mut rt, "first.md", false);
    let panel = &rt.main_win().sub.comments_panel;
    assert_eq!(panel.composer_body.text, "请再检查这里");
    assert_eq!(panel.composer_anchor.as_ref().unwrap().doc_id, first);
    assert_eq!(rt.active_text(), "First");
}

#[test]
fn replacement_detaches_only_the_preview_pane_even_when_it_owned_the_first_caret() {
    use crate::commands::CommandEffect;
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("first.md", "First")
        .with_file("second.md", "Second")
        .with_file("data.bin", [0, 1])
        .boot_strict((1250., 720.), false);
    open(&mut rt, "first.md", true);
    let first = rt.active_doc();
    rt.press_cmd('\\');
    rt.settle();
    rt.place_caret(4);
    let surviving = rt.main_win().active_pane_id(first).unwrap();
    rt.with_tx(|s, tx| {
        crate::workbench_host::dispatch_command_effect(
            s,
            MAIN_WINDOW_KEY,
            CommandEffect::FocusNextPane,
            tx,
        );
    });
    rt.settle();
    assert_ne!(rt.main_win().active_pane_id(first), Some(surviving));
    open(&mut rt, "data.bin", true);
    assert!(matches!(
        rt.main_win().sub.dock.active_tab(),
        Some(PaneTab::Resource(_))
    ));
    assert_eq!(rt.main_win().pane.pane(first), Some(surviving));
    assert_eq!(
        rt.state
            .workspace
            .document(first)
            .unwrap()
            .pane_ids()
            .count(),
        1
    );
    open(&mut rt, "second.md", true);
    assert!(rt.main_win().sub.resource_tabs.is_empty());
    assert!(rt.main_win().sub.dock.closed.is_empty());
    open(&mut rt, "first.md", false);
    assert_eq!(rt.caret_head(first), 4);
    assert_eq!(rt.active_text(), "First");
}

#[test]
fn opening_a_resource_activates_its_slot_when_the_previous_preview_was_inactive() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("keep.md", "Keep")
        .with_file("a.bin", [0, 1])
        .with_file("b.bin", [0, 2])
        .open_markdown("keep.md")
        .live()
        .boot_strict((1200., 720.), false);
    open(&mut rt, "a.bin", true);
    open(&mut rt, "keep.md", false);
    open(&mut rt, "b.bin", true);
    let pane = rt.main_win().sub.dock.active().unwrap();
    assert_eq!(pane.preview(), pane.active_tab());
    assert!(matches!(pane.active_tab(), Some(PaneTab::Resource(p)) if p.as_str() == "b.bin"));
    assert_eq!(rt.main_win().sub.resource_tabs.len(), 1);
}

#[test]
fn classifying_text_in_the_background_preserves_the_preview_handle_and_typing_target() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("keep.md", "Keep")
        .with_file("notes.txt", "# Plain text\n")
        .with_file("other.md", "Other")
        .open_markdown("keep.md")
        .live()
        .boot_strict((1250., 720.), false);
    let kept = rt.active_doc();
    let path = rt.state.workspace.resolve("notes.txt").unwrap();
    let mut handle = None;
    rt.with_tx(|s, tx| {
        open_workspace_path(s, MAIN_WINDOW_KEY, "notes.txt", true, tx).unwrap();
        handle = s.windows[MAIN_WINDOW_KEY]
            .sub
            .dock
            .active()
            .unwrap()
            .strip
            .active();
        open_workspace_path(s, MAIN_WINDOW_KEY, "keep.md", false, tx).unwrap();
    });
    rt.place_caret(3);
    assert!(rt.settle_until(5000, 1, |r| {
        r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .resource_tabs
            .is_empty()
    }));
    assert_eq!(rt.active_doc(), kept);
    assert_eq!(rt.selection(kept), (3, 3));
    let id = rt
        .state
        .workspace
        .open_documents()
        .find(|(_, p)| *p == &path)
        .unwrap()
        .0;
    let tab = PaneTab::Document(id);
    let pane = rt.main_win().sub.dock.active().unwrap();
    assert!(handle.is_some());
    assert_eq!(pane.handle_of(&tab), handle);
    assert!(pane.is_preview(&tab));
    assert_eq!(pane.tab_count(), 2);
    let source = rt.state.workspace.document(id).unwrap();
    assert_eq!(
        source.pane(pane.editor_panes[&id]).unwrap().projection(),
        pica_editor::ProjectionPolicy::RawSource
    );
    open(&mut rt, "other.md", true);
    assert!(rt.state.workspace.document(id).is_none());
    assert_eq!(rt.state.workspace.open_documents().count(), 2);
}

#[test]
fn source_reopen_reuses_the_editor_and_never_displaces_an_unrelated_preview() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("notes.txt", "# Source\n")
        .with_file("other.md", "Other")
        .live()
        .boot_strict((1250., 720.), false);
    open(&mut rt, "notes.txt", false);
    assert!(rt.settle_until(5000, 1, |r| {
        r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .resource_tabs
            .is_empty()
    }));
    let doc = rt.active_doc();
    rt.place_caret(1);
    rt.with_tx(|s, _| {
        assert!(s.insert_text("edited"));
    });
    open(&mut rt, "other.md", true);
    let other = rt.active_doc();
    open(&mut rt, "notes.txt", true);
    assert_eq!(rt.active_doc(), doc);
    assert_eq!(rt.active_text(), "#edited Source\n");
    let pane = rt.main_win().sub.dock.active().unwrap();
    assert_eq!(pane.preview(), Some(&PaneTab::Document(other)));
    assert_eq!(rt.state.workspace.open_documents().count(), 2);
    assert!(rt.main_win().sub.resource_tabs.is_empty());
}

#[test]
fn opening_and_reselecting_an_image_accepts_zoom_keys_without_a_first_click() {
    let mut rt = TestWorkbench::new()
        .unwatched()
        .with_file("keep.md", "Keep")
        .enable_all_plugins()
        .with_file("shape.svg", r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64"/></svg>"#)
        .open_markdown("keep.md")
        .live()
        .boot_strict((1050., 740.), false);
    let doc = rt.active_doc();
    let path = rt.state.workspace.resolve("shape.svg").unwrap();
    open(&mut rt, "shape.svg", false);
    let slot0 = rt.main_win().sub.dock.active_pane;
    assert!(rt.settle_until(3000, 5, |r| {
        !r.state.windows[MAIN_WINDOW_KEY]
            .sub
            .resource_tab(slot0, &path)
            .unwrap()
            .is_loading()
    }));
    let tab = rt.main_win().sub.resource_tab(slot0, &path).unwrap();
    assert!(tab.has_loaded_image(), "{:?}", tab.kind());
    for again in [false, true] {
        if again {
            open(&mut rt, "keep.md", false);
            let slot = rt.main_win().sub.dock.active_pane;
            rt.with_tx(|s, tx| {
                crate::workbench_host::activate_pane_tab(
                    s,
                    MAIN_WINDOW_KEY,
                    slot,
                    &PaneTab::Resource(path.clone()),
                    tx,
                )
            });
            rt.settle_frames(2);
        }
        assert!(
            rt.element(crate::resource_viewer::RESOURCE_VIEWER_KEY)
                .focused
        );
        rt.press_key(rune::Key::Text("=".into()));
        assert!(
            rt.main_win()
                .sub
                .resource_tab(slot0, &path)
                .unwrap()
                .is_image_zoomed()
        );
        rt.press_key(rune::Key::Text("0".into()));
        assert!(
            !rt.main_win()
                .sub
                .resource_tab(slot0, &path)
                .unwrap()
                .is_image_zoomed()
        );
        assert_eq!(rt.doc_text(doc), "Keep");
    }
}
