//! Feishu online documents in a real workbench window, against a scripted fake
//! `lark-cli`: import, sync (pull, push, conflict), unlink, the command palette
//! and the Files context menu. No test reaches a real Feishu service.

#![cfg(unix)]
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_lark::SyncStore;
use pica_lark::testing::FakeLark;
use pica_settings::SettingsStore;
use pica_ui::action_registry::{
    ActionSurface, ActionTarget, FEISHU_CREATE_ID, FEISHU_DIFF_ID, FEISHU_IMPORT_ID,
    FEISHU_LINK_ID, FEISHU_SYNC_ID, FEISHU_UNLINK_ID, registry,
};
use pica_ui::keybindings::{Chord, KeybindingsManager};
use pica_ui::keymap::CURRENT_PLATFORM;
use pica_ui::settings::SettingsSection;
use pica_ui::{
    ImportFromFeishu, SettingsManager, SyncWithFeishu, Theme, UnlinkFromFeishu, WorkbenchView,
    components, i18n,
};

/// The interface language is process-wide.
static LOCALE_LOCK: Mutex<()> = Mutex::new(());

const NOTE: &str = "项目 进度 🙂.md";

/// Synthetic document shaped like a real fetch (see issue #325).
fn remote(extra: &str) -> String {
    let alt = "这是一段由 AI 自动生成的非常长的图片描述，".repeat(4);
    format!(
        "<title>项目 进度 🙂</title>\n\n**阶段目标**\n\n\\- 完成导入{extra}\n\\- 完成推送\n\n![{alt}](https://feishu.cn/file/img_tok1)\n\n<table><tr><td><figure view-type=\"Preview\"><source name=\"演示 录屏 🙂.mp4\" mime=\"video/mp4\" size=\"5\" token=\"vid_tok1\"/></figure></td></tr></table>\n"
    )
}

struct Fixture {
    _dirs: Vec<tempfile::TempDir>,
    _locale: MutexGuard<'static, ()>,
    fake: FakeLark,
    root: PathBuf,
    private: PathBuf,
    view: Entity<WorkbenchView>,
}

fn fixture(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let locale = LOCALE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let fake = FakeLark::new().unwrap();
    fake.set_doc("doc1", 1, &remote(""), 0).unwrap();
    fake.set_media("img_tok1", "png", b"PNG..").unwrap();
    fake.set_media("vid_tok1", "mp4", b"VIDEO").unwrap();
    let config = tempfile::tempdir().unwrap();
    let settings = config.path().join("settings.toml");
    std::fs::write(
        &settings,
        format!("[feishu]\ncli_path = {:?}\n", fake.program()),
    )
    .unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(workspace.path())
        .unwrap()
        .join("工作区 🙂");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("a.md"), "# Alpha\n").unwrap();
    let private = config.path().join("feishu");
    cx.update(|cx| {
        Theme::light().install(cx);
        components::init(cx);
        pica_ui::keymap::install(cx);
        i18n::assume_system_languages(&["en"], cx);
        SettingsManager::install(SettingsStore::load(&settings), cx);
        i18n::set_locale("en", cx);
    });
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().unwrap();
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let folder = root.clone();
    let store = private.clone();
    view.update_in(visual, |view, window, cx| {
        view.set_feishu_store_root(&store, cx);
        view.open_folder(&folder, window, cx).unwrap();
    });
    visual.update(|window, _| window.activate_window());
    settle(visual);
    (
        Fixture {
            _dirs: vec![config, workspace],
            _locale: locale,
            fake,
            root,
            private,
            view,
        },
        visual,
    )
}

fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| window.click(id, cx));
    settle(cx);
}

fn has_dialog(cx: &mut VisualTestContext) -> bool {
    cx.update(components::has_dialog)
}

fn toasts(cx: &mut VisualTestContext) -> usize {
    cx.update(components::toast_count)
}

fn import(fx: &Fixture, cx: &mut VisualTestContext, url: &str) {
    cx.update(|window, cx| window.dispatch_action(Box::new(ImportFromFeishu), cx));
    settle(cx);
    assert!(has_dialog(cx), "the import dialog opens");
    cx.simulate_input(url);
    click(cx, "feishu-import-start");
    let _ = fx;
}

fn records(fx: &Fixture) -> Vec<pica_lark::SyncRecord> {
    SyncStore::new(&fx.private).unwrap().list().unwrap()
}

fn active_text(fx: &Fixture, cx: &mut VisualTestContext) -> String {
    fx.view.read_with(cx, |view, cx| {
        let doc = view.active_document().expect("an open note");
        view.model()
            .unwrap()
            .read(cx)
            .document(doc)
            .unwrap()
            .text()
            .to_string()
    })
}

fn edit_active(fx: &Fixture, cx: &mut VisualTestContext, from: &str, to: &str) {
    let text = active_text(fx, cx);
    let start = text.find(from).expect("text to edit");
    fx.view.update(cx, |view, cx| {
        let doc = view.active_document().unwrap();
        let edit = TextEdit::replace(
            BufferOffset::new(start)..BufferOffset::new(start + from.len()),
            to,
        );
        view.model().unwrap().clone().update(cx, |model, cx| {
            model
                .update_document(doc, cx, |session| {
                    session.commit(
                        None,
                        &Transaction::new(vec![edit]),
                        None,
                        Timestamp::from_millis(1),
                    )
                })
                .unwrap()
                .unwrap();
        });
    });
}

fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::Button)
            .iter()
            .any(|item| item.label() == Some(label))
    })
}

fn open_alpha(fx: &Fixture, cx: &mut VisualTestContext) {
    fx.view.update_in(cx, |view, window, cx| {
        let path = view
            .model()
            .unwrap()
            .read(cx)
            .session()
            .resolve("a.md")
            .unwrap();
        view.open_file(&path, None, window, cx).unwrap();
    });
    settle(cx);
}

fn dispatch(cx: &mut VisualTestContext, action: impl gpui::Action) {
    cx.update(|window, cx| window.dispatch_action(Box::new(action), cx));
    settle(cx);
}

fn imported(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let (fx, cx) = fixture(cx);
    import(&fx, cx, "https://team.feishu.cn/wiki/doc1");
    assert!(root_has(&fx, NOTE), "the import wrote the note");
    (fx, cx)
}

fn root_has(fx: &Fixture, name: &str) -> bool {
    fx.root.join(name).is_file()
}

/// Media files stored for the document `doc1`.
fn stored_media(fx: &Fixture) -> usize {
    std::fs::read_dir(fx.root.join("assets/feishu/doc1")).map_or(0, Iterator::count)
}

#[gpui::test]
fn importing_a_wiki_link_writes_a_linked_note_and_its_media(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    import(&fx, cx, "https://team.feishu.cn/wiki/doc1");
    assert!(
        !has_dialog(cx),
        "the dialog closes and the task runs on its own"
    );
    let text = std::fs::read_to_string(fx.root.join(NOTE)).unwrap();
    assert!(
        text.starts_with(
            "---\ntitle: 项目 进度 🙂\n---\n\n**阶段目标**\n\n\\- 完成导入\n\\- 完成推送\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("](assets/feishu/doc1/img_tok1.png) <!-- feishu-alt: "),
        "{text}"
    );
    assert!(
        text.contains(
            "<a href=\"assets/feishu/doc1/演示 录屏 🙂.vid_tok1.mp4\">演示 录屏 🙂.mp4</a>"
        ),
        "{text}"
    );
    assert_eq!(
        std::fs::read(fx.root.join("assets/feishu/doc1/img_tok1.png")).unwrap(),
        b"PNG.."
    );
    assert_eq!(
        std::fs::read(fx.root.join("assets/feishu/doc1/演示 录屏 🙂.vid_tok1.mp4")).unwrap(),
        b"VIDEO"
    );
    let records = records(&fx);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].base.remote_version.as_str(), "1");
    assert_eq!(
        records[0].base.content, text,
        "Base is exactly the note as written"
    );
    assert!(
        fx.view
            .read_with(cx, |view, _| view.active_document().is_some()),
        "the note opens"
    );
    assert_eq!(toasts(cx), 1, "one success toast");
    assert!(fx.fake.log().contains(
        "docs +fetch --doc https://team.feishu.cn/wiki/doc1 --doc-format markdown --as user"
    ));
}

#[gpui::test]
fn a_link_that_is_not_a_feishu_document_stays_in_the_dialog(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    import(&fx, cx, "https://example.com/docx/x");
    assert!(has_dialog(cx), "the dialog stays open");
    assert!(
        cx.debug_bounds("feishu-import-error").is_some(),
        "the problem is explained"
    );
    assert!(!fx.fake.log().contains("+fetch"), "nothing is fetched");
    assert!(records(&fx).is_empty());
}

#[gpui::test]
fn a_missing_cli_or_document_is_explained_and_writes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    import(&fx, cx, "https://team.feishu.cn/docx/nosuchdoc");
    assert!(!root_has(&fx, "nosuchdoc.md"));
    assert!(records(&fx).is_empty());
    assert_eq!(toasts(cx), 1, "the failure is announced once");
    assert!(!fx.root.join("assets").exists());
}

#[gpui::test]
fn a_remote_edit_is_pulled_after_confirmation_as_one_undoable_change(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    fx.fake.set_doc("doc1", 2, &remote(" 并同步"), 0).unwrap();
    cx.update(|window, cx| window.dispatch_action(Box::new(SyncWithFeishu), cx));
    settle(cx);
    assert!(has_dialog(cx), "the review dialog asks first");
    assert!(
        cx.debug_bounds("feishu-diff-change").is_some(),
        "the review shows how the note changes"
    );
    assert!(
        !active_text(&fx, cx).contains("并同步"),
        "nothing changed yet"
    );
    click(cx, "feishu-apply");
    assert!(!has_dialog(cx));
    assert!(active_text(&fx, cx).contains("\\- 完成导入 并同步\n"));
    assert_eq!(records(&fx)[0].base.remote_version.as_str(), "2");
    let on_disk = std::fs::read_to_string(fx.root.join(NOTE)).unwrap();
    assert!(
        !on_disk.contains("并同步"),
        "the file is only saved by the usual save"
    );
}

#[gpui::test]
fn a_synced_note_reports_up_to_date_without_a_dialog(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    let before = toasts(cx);
    cx.update(|window, cx| window.dispatch_action(Box::new(SyncWithFeishu), cx));
    settle(cx);
    assert!(!has_dialog(cx));
    assert_eq!(toasts(cx), before + 1);
    assert_eq!(fx.fake.recorded("update.args"), "");
}

#[gpui::test]
fn a_local_edit_is_pushed_only_after_acknowledging_what_may_be_lost(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    edit_active(&fx, cx, "完成推送", "完成推送 ✅");
    fx.fake.set_update_reply(2).unwrap();
    fx.fake
        .set_doc_after_update("doc1", 2, "<title>项目 进度 🙂</title>\n")
        .unwrap();
    cx.update(|window, cx| window.dispatch_action(Box::new(SyncWithFeishu), cx));
    settle(cx);
    assert!(has_dialog(cx), "the overwrite review opens");
    assert!(
        cx.debug_bounds("feishu-loss").is_some(),
        "the at-risk content is listed"
    );
    click(cx, "feishu-push-confirm");
    assert!(
        has_dialog(cx),
        "Overwrite is disabled until the risk is acknowledged"
    );
    assert_eq!(fx.fake.recorded("update.args"), "", "nothing was written");
    click(cx, "feishu-acknowledge");
    click(cx, "feishu-push-confirm");
    assert!(
        has_dialog(cx),
        "Feishu's rendering differs from the note, so updating the note is offered"
    );
    click(cx, "feishu-review-cancel");
    assert!(
        active_text(&fx, cx).contains("完成推送 ✅"),
        "declining keeps the note"
    );
    let args = fx.fake.recorded("update.args");
    assert!(
        args.contains("--command overwrite") && args.contains("--revision-id 1"),
        "{args}"
    );
    assert!(fx.fake.recorded("update.stdin").contains("完成推送 ✅"));
    assert_eq!(records(&fx)[0].base.remote_version.as_str(), "2");
}

#[gpui::test]
fn cancelling_the_overwrite_review_writes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    edit_active(&fx, cx, "完成推送", "完成推送 ✅");
    cx.update(|window, cx| window.dispatch_action(Box::new(SyncWithFeishu), cx));
    settle(cx);
    click(cx, "feishu-review-cancel");
    assert!(!has_dialog(cx));
    assert_eq!(fx.fake.recorded("update.args"), "");
    assert_eq!(records(&fx)[0].base.remote_version.as_str(), "1");
}

#[gpui::test]
fn overlapping_edits_can_keep_the_note_in_every_region(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    edit_active(&fx, cx, "完成导入", "本地改了");
    fx.fake
        .set_doc("doc1", 2, &remote("").replace("完成导入", "远端改了"), 0)
        .unwrap();
    cx.update(|window, cx| window.dispatch_action(Box::new(SyncWithFeishu), cx));
    settle(cx);
    cx.update(|window, _| {
        window.find_by_label("Keep my note");
        window.find_by_label("Use Feishu's version");
    });
    click(cx, "feishu-keep-local");
    assert!(active_text(&fx, cx).contains("本地改了"));
    let record = &records(&fx)[0];
    assert_eq!(record.base.remote_version.as_str(), "2");
    assert!(
        record.base.content.contains("远端改了"),
        "the next sync offers to push the note"
    );
}

#[gpui::test]
fn unlinking_asks_first_and_deletes_neither_side(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    cx.update(|window, cx| window.dispatch_action(Box::new(UnlinkFromFeishu), cx));
    settle(cx);
    assert!(has_dialog(cx));
    assert_eq!(records(&fx).len(), 1, "still linked until confirmed");
    click(cx, "feishu-unlink-confirm");
    assert!(records(&fx).is_empty());
    assert!(root_has(&fx, NOTE) && fx.root.join("assets/feishu/doc1/img_tok1.png").is_file());
}

#[gpui::test]
fn syncing_a_note_that_is_not_linked_says_so(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.view.update_in(cx, |view, window, cx| {
        let path = view
            .model()
            .unwrap()
            .read(cx)
            .session()
            .resolve("a.md")
            .unwrap();
        view.open_file(&path, None, window, cx).unwrap();
    });
    settle(cx);
    cx.update(|window, cx| window.dispatch_action(Box::new(SyncWithFeishu), cx));
    settle(cx);
    assert!(!has_dialog(cx));
    assert_eq!(toasts(cx), 1);
    assert!(!fx.fake.log().contains("+fetch"));
}

#[gpui::test]
fn the_commands_are_in_the_palette_and_the_file_tree_menu(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    let target = ActionTarget::WorkspaceMarkdown(fx.view.read_with(cx, |view, cx| {
        view.model()
            .unwrap()
            .read(cx)
            .session()
            .resolve(NOTE)
            .unwrap()
    }));
    for id in [
        FEISHU_IMPORT_ID,
        FEISHU_SYNC_ID,
        FEISHU_UNLINK_ID,
        FEISHU_LINK_ID,
        FEISHU_DIFF_ID,
        FEISHU_CREATE_ID,
    ] {
        let action = registry()
            .resolve(id, ActionSurface::CommandPalette, &target)
            .expect("registered");
        assert!(action.visible() && action.enabled(), "{id}");
    }
    let index = fx.view.read_with(cx, |view, cx| {
        view.files()
            .unwrap()
            .read(cx)
            .rows()
            .iter()
            .position(|row| row.entry.name == NOTE)
            .unwrap()
    });
    cx.update(|window, cx| window.right_click(("file-row", index), cx));
    settle(cx);
    let labels: Vec<String> = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::MenuItem)
            .iter()
            .filter_map(|item| item.label().map(str::to_owned))
            .collect()
    });
    for wanted in [
        "Import from Feishu…",
        "Sync with Feishu",
        "View Difference with Feishu",
        "Link to Feishu Document…",
        "Create Feishu Document from Note…",
        "Unlink from Feishu",
    ] {
        assert!(
            labels.iter().any(|label| label == wanted),
            "{wanted} in {labels:?}"
        );
    }
    let point = cx.update(|window, _| window.find_by_label("Sync with Feishu").bounds().center());
    cx.simulate_click(point, Modifiers::default());
    settle(cx);
    assert!(!has_dialog(cx), "an unchanged note only gets a toast");
}

#[gpui::test]
fn the_status_bar_shows_synced_local_changes_and_remote_updates(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    assert!(has_label(cx, "Feishu: Synced"));
    edit_active(&fx, cx, "完成推送", "完成推送 ✅");
    settle(cx);
    assert!(has_label(cx, "Feishu: Local changes"));
    fx.fake.set_doc("doc1", 2, &remote(" 并同步"), 0).unwrap();
    dispatch(cx, SyncWithFeishu);
    click(cx, "feishu-review-cancel");
    assert!(
        has_label(cx, "Feishu: Remote updated"),
        "the check is remembered"
    );
    dispatch(cx, SyncWithFeishu);
    click(cx, "feishu-apply");
    assert!(
        has_label(cx, "Feishu: Local changes"),
        "the merge still has to be pushed"
    );
}

#[gpui::test]
fn disabling_feishu_hides_its_commands_and_preserves_note_links(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    assert!(has_label(cx, "Feishu: Synced"));
    let before = fx.fake.log();
    let manager = fx
        .view
        .read_with(cx, |view, _| view.settings_manager().clone());
    cx.update(|_, cx| {
        let shortcut = Chord::parse("alt-shift-x", CURRENT_PLATFORM).expect("shortcut");
        let command = registry().descriptor(FEISHU_SYNC_ID).expect("sync command");
        KeybindingsManager::assign(command, &shortcut, false, cx).expect("assign shortcut");
    });
    let has_sync_shortcut = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            cx.key_bindings()
                .borrow()
                .bindings_for_action(&SyncWithFeishu)
                .next()
                .is_some()
        })
    };
    assert!(has_sync_shortcut(cx));

    // A confirmation opened before disabling may still be clicked afterwards.
    dispatch(cx, UnlinkFromFeishu);
    assert!(has_dialog(cx));
    manager.update(cx, |manager, cx| {
        let mut settings = manager.settings().clone();
        settings.plugins.set_enabled("feishu", false);
        manager.save(settings, cx).expect("save disabled plugin");
    });
    settle(cx);
    assert!(!has_sync_shortcut(cx));
    click(cx, "feishu-unlink-confirm");
    assert_eq!(records(&fx).len(), 1);
    assert!(!has_label(cx, "Feishu: Synced"));
    dispatch(cx, ImportFromFeishu);
    dispatch(cx, SyncWithFeishu);
    assert!(!has_dialog(cx));
    assert_eq!(fx.fake.log(), before);

    dispatch(cx, pica_ui::keymap::ShowCommandPalette);
    let listed = fx.view.read_with(cx, |view, cx| {
        view.command_palette().unwrap().read(cx).listed()
    });
    assert!(!listed.iter().any(|id| id.starts_with("feishu.")));
    dispatch(cx, pica_ui::keymap::ShowCommandPalette);
    fx.view
        .update_in(cx, |view, window, cx| view.open_settings(window, cx));
    let settings_panel = fx.view.read_with(cx, |view, _| view.settings().clone());
    settings_panel.update(cx, |panel, cx| {
        panel.set_query("Feishu Sync".to_owned(), cx);
        panel.select_section(SettingsSection::Plugins, cx);
    });
    settle(cx);
    let toggle = cx.update(|window, _| {
        let toggle = window.find_by_label("Feishu Sync");
        assert!(toggle.visible());
        toggle.bounds().center()
    });
    cx.simulate_click(toggle, Modifiers::default());
    settle(cx);
    assert!(settings_panel.read_with(cx, |panel, _| panel.draft().plugins.enabled("feishu")));
    assert!(
        !has_sync_shortcut(cx),
        "changing the draft does not enable the plugin"
    );
    click(cx, "settings-save");
    assert!(has_sync_shortcut(cx));
    fx.view
        .update_in(cx, |view, window, cx| view.close_settings(window, cx));
    settle(cx);
    assert!(has_label(cx, "Feishu: Synced"));
    dispatch(cx, pica_ui::keymap::ShowCommandPalette);
    let listed = fx.view.read_with(cx, |view, cx| {
        view.command_palette().unwrap().read(cx).listed()
    });
    assert!(listed.contains(&FEISHU_SYNC_ID));
}

#[gpui::test]
fn a_conflict_is_decided_per_region_and_keeps_edits_only_the_note_made(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    edit_active(&fx, cx, "完成导入", "本地改了");
    edit_active(&fx, cx, "**阶段目标**", "**阶段目标 🙂**");
    fx.fake
        .set_doc("doc1", 2, &remote("").replace("完成导入", "远端改了"), 0)
        .unwrap();
    dispatch(cx, SyncWithFeishu);
    assert!(has_label(cx, "Feishu: Conflict"));
    assert!(cx.debug_bounds("feishu-conflict-block").is_some());
    cx.update(|window, cx| window.click(components::SegmentedControl::option_id(1), cx));
    settle(cx);
    click(cx, "feishu-conflict-apply");
    let text = active_text(&fx, cx);
    assert!(
        text.contains("远端改了") && !text.contains("本地改了"),
        "{text}"
    );
    assert!(
        text.contains("**阶段目标 🙂**"),
        "the other local edit survives: {text}"
    );
    let record = &records(&fx)[0];
    let kept = SyncStore::new(&fx.private)
        .unwrap()
        .recoveries(&record.id)
        .unwrap();
    assert!(
        kept[0].attempted_content.contains("本地改了"),
        "a recovery copy is kept"
    );
}

#[gpui::test]
fn viewing_the_difference_changes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    let extra = " 并同步\n\n![新 图 🙂](https://feishu.cn/file/img_new)\n";
    fx.fake.set_doc("doc1", 2, &remote(extra), 0).unwrap();
    fx.fake.set_media("img_new", "png", b"PNG..").unwrap();
    let (before, media) = (active_text(&fx, cx), stored_media(&fx));
    assert_eq!(media, 2, "the import stored its media");
    cx.update(|window, cx| window.dispatch_action(Box::new(pica_ui::ShowFeishuDiff), cx));
    settle(cx);
    assert!(has_dialog(cx));
    assert!(
        cx.debug_bounds("feishu-diff-change").is_some(),
        "the change is shown"
    );
    click(cx, "feishu-diff-close");
    assert_eq!(active_text(&fx, cx), before);
    assert_eq!(
        stored_media(&fx),
        media,
        "viewing downloads nothing into the workspace"
    );
    assert_eq!(records(&fx)[0].base.remote_version.as_str(), "1");
    assert_eq!(fx.fake.recorded("update.args"), "");
}

fn link_alpha(fx: &Fixture, cx: &mut VisualTestContext) {
    open_alpha(fx, cx);
    dispatch(cx, pica_ui::LinkToFeishu);
    assert!(has_dialog(cx), "the link dialog asks for the document");
    cx.simulate_input("https://team.feishu.cn/docx/doc1");
    click(cx, "feishu-import-start");
    assert!(has_dialog(cx), "the first link asks which side to keep");
    assert!(cx.debug_bounds("feishu-diff-change").is_some());
}

#[gpui::test]
fn linking_an_existing_note_and_keeping_it_writes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    link_alpha(&fx, cx);
    assert_eq!(
        stored_media(&fx),
        0,
        "showing Feishu's version stores nothing"
    );
    click(cx, "feishu-link-local");
    assert_eq!(stored_media(&fx), 0);
    assert_eq!(active_text(&fx, cx), "# Alpha\n");
    let records = records(&fx);
    assert_eq!(records.len(), 1);
    assert!(records[0].local_path.ends_with("a.md"));
    assert!(
        records[0].base.content.contains("\\- 完成导入"),
        "Base is the document"
    );
    assert!(has_label(cx, "Feishu: Local changes"));
    assert_eq!(fx.fake.recorded("update.args"), "");
}

#[gpui::test]
fn linking_and_keeping_feishu_replaces_the_note_undoably(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    link_alpha(&fx, cx);
    click(cx, "feishu-link-remote");
    assert_eq!(stored_media(&fx), 2, "choosing Feishu stores its media");
    let text = active_text(&fx, cx);
    assert!(text.starts_with("---\ntitle: 项目 进度 🙂\n"), "{text}");
    assert!(has_label(cx, "Feishu: Synced"));
    let record = &records(&fx)[0];
    let kept = SyncStore::new(&fx.private)
        .unwrap()
        .recoveries(&record.id)
        .unwrap();
    assert_eq!(kept[0].attempted_content, "# Alpha\n");
}

#[gpui::test]
fn creating_a_document_from_a_note_asks_where_and_lists_uploads(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.fake.set_create_reply("newdoc", 1).unwrap();
    fx.fake
        .set_doc("newdoc", 1, "<title>a</title>\n\n# Alpha\n", 0)
        .unwrap();
    open_alpha(&fx, cx);
    dispatch(cx, pica_ui::CreateFeishuDocument);
    assert!(has_dialog(cx));
    cx.update(|window, cx| window.click(components::SegmentedControl::option_id(2), cx));
    settle(cx);
    click(cx, "feishu-create-next");
    assert!(
        cx.debug_bounds("feishu-create-error").is_some(),
        "a folder needs a link"
    );
    cx.update(|window, cx| window.click(components::SegmentedControl::option_id(1), cx));
    settle(cx);
    click(cx, "feishu-create-next");
    assert_eq!(
        fx.fake.recorded("create.args"),
        "",
        "nothing is created before confirming"
    );
    click(cx, "feishu-create-confirm");
    let args = fx.fake.recorded("create.args");
    assert!(
        args.contains("--title a --content - --parent-position my_library"),
        "{args}"
    );
    let records = records(&fx);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].file_token.as_str(), "newdoc");
}

#[gpui::test]
fn a_first_link_whose_apply_fails_keeps_no_link(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    link_alpha(&fx, cx);
    edit_active(&fx, cx, "Alpha", "Alpha 改 🙂");
    click(cx, "feishu-link-remote");
    assert_eq!(active_text(&fx, cx), "# Alpha 改 🙂\n", "the note is kept");
    assert!(
        records(&fx).is_empty(),
        "no link is left to overwrite Feishu with the note"
    );
}

#[gpui::test]
fn local_tags_survive_a_push_and_adopting_feishus_rendering(cx: &mut TestAppContext) {
    let (fx, cx) = imported(cx);
    edit_active(
        &fx,
        cx,
        "title: 项目 进度 🙂\n",
        "title: 项目 进度 🙂\ntags: [周报, 进度]\n",
    );
    edit_active(&fx, cx, "完成推送", "完成推送 ✅");
    fx.fake.set_update_reply(2).unwrap();
    fx.fake
        .set_doc_after_update("doc1", 2, "<title>项目 进度 🙂</title>\n\n飞书 正文\n")
        .unwrap();
    dispatch(cx, SyncWithFeishu);
    click(cx, "feishu-acknowledge");
    click(cx, "feishu-push-confirm");
    assert!(has_dialog(cx), "adopting Feishu's rendering is offered");
    assert!(
        cx.debug_bounds("feishu-diff-change").is_some(),
        "the offer shows what changes"
    );
    click(cx, "feishu-apply");
    let text = active_text(&fx, cx);
    assert!(text.contains("tags: [周报, 进度]\n"), "{text}");
    assert!(text.ends_with("飞书 正文\n"), "{text}");
    assert!(has_label(cx, "Feishu: Synced"));
}

#[gpui::test]
fn a_note_edited_while_creating_is_not_sent_as_it_was(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx);
    fx.fake.set_create_reply("newdoc", 1).unwrap();
    fx.fake
        .set_doc("newdoc", 1, "<title>a</title>\n\n# Alpha 改\n", 0)
        .unwrap();
    open_alpha(&fx, cx);
    dispatch(cx, pica_ui::CreateFeishuDocument);
    click(cx, "feishu-create-next");
    assert!(
        cx.debug_bounds("feishu-create-target").is_some(),
        "the confirmation names the destination"
    );
    edit_active(&fx, cx, "Alpha", "Alpha 改");
    click(cx, "feishu-create-confirm");
    assert!(has_dialog(cx));
    assert!(cx.debug_bounds("feishu-create-error").is_some());
    assert_eq!(fx.fake.recorded("create.args"), "", "nothing was sent");
    assert!(records(&fx).is_empty());
    click(cx, "feishu-create-next");
    click(cx, "feishu-create-confirm");
    assert!(fx.fake.recorded("create.stdin").contains("# Alpha 改"));
    assert_eq!(records(&fx).len(), 1);
}
