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
    ActionSurface, ActionTarget, FEISHU_IMPORT_ID, FEISHU_SYNC_ID, FEISHU_UNLINK_ID, registry,
};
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
        view.set_feishu_store_root(&store);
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

fn imported(cx: &mut TestAppContext) -> (Fixture, &mut VisualTestContext) {
    let (fx, cx) = fixture(cx);
    import(&fx, cx, "https://team.feishu.cn/wiki/doc1");
    assert!(root_has(&fx, NOTE), "the import wrote the note");
    (fx, cx)
}

fn root_has(fx: &Fixture, name: &str) -> bool {
    fx.root.join(name).is_file()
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
            "---\ntitle: \"项目 进度 🙂\"\n---\n\n**阶段目标**\n\n- 完成导入\n- 完成推送\n"
        ),
        "{text}"
    );
    assert!(
        text.contains("](assets/feishu/doc1/img_tok1.png) <!-- feishu-alt: "),
        "{text}"
    );
    assert!(
        text.contains("![演示 录屏 🙂.mp4](<assets/feishu/doc1/演示 录屏 🙂.vid_tok1.mp4>)"),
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
        !active_text(&fx, cx).contains("并同步"),
        "nothing changed yet"
    );
    click(cx, "feishu-apply");
    assert!(!has_dialog(cx));
    assert!(active_text(&fx, cx).contains("- 完成导入 并同步\n"));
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
    assert!(!has_dialog(cx));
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
fn overlapping_edits_offer_two_whole_choices_and_keep_the_note_on_request(cx: &mut TestAppContext) {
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
    for id in [FEISHU_IMPORT_ID, FEISHU_SYNC_ID, FEISHU_UNLINK_ID] {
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
