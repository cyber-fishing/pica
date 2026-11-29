//! The Git panel against real temporary repositories: status, staging,
//! commit and pull through the workbench's save and external-change paths,
//! and a push that waits for confirmation (#141).

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "clippy's allow-*-in-tests covers `#[cfg(test)]` modules, not integration test crates"
)]

use std::path::{Path, PathBuf};
use std::process::Command;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext, px, size};
use pica_buffer::{BufferOffset, TextEdit, Timestamp, Transaction};
use pica_git::testing::push_shim;
use pica_git::{GitConfig, GitEnv, Resolution};
use pica_ui::git::Section;
use pica_ui::sidebar::SidebarPanel;
use pica_ui::{GitPanel, Theme, WorkbenchView, WorkspaceModel};
use pica_workspace::DocumentId;

const NOTES: &str = "笔记 本🙂.md";

struct Fixture {
    dir: tempfile::TempDir,
    work: PathBuf,
    view: Entity<WorkbenchView>,
}

impl Fixture {
    fn vars(&self) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        vec![
            ("PATH".into(), std::env::var_os("PATH").unwrap_or_default()),
            ("HOME".into(), self.dir.path().join("home").into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ]
    }

    /// Plain git, which never pushes: pushes go through [`Fixture::push`].
    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        assert_ne!(
            args.first(),
            Some(&"push"),
            "plain git never pushes; use Fixture::push"
        );
        self.run(cwd, Path::new("git"), args)
    }

    /// `git push` through the push shim, which runs `send-pack` in its place.
    fn push(&self, cwd: &Path, args: &[&str]) -> String {
        let mut all = vec!["push"];
        all.extend_from_slice(args);
        self.run(cwd, &push_shim(), &all)
    }

    fn run(&self, cwd: &Path, program: &Path, args: &[&str]) -> String {
        let output = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(self.vars())
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn remote(&self) -> PathBuf {
        self.dir.path().join("remote.git")
    }

    /// Another clone of the remote, where "someone else" works.
    fn other_clone(&self) -> PathBuf {
        let path = self.dir.path().join("other");
        self.git(
            self.dir.path(),
            &["clone", "-q", self.remote().to_str().unwrap(), "other"],
        );
        self.git(&path, &["config", "user.name", "Other"]);
        self.git(&path, &["config", "user.email", "other@example.invalid"]);
        path
    }
}

fn fixture(cx: &mut TestAppContext, with_repo: bool) -> (Fixture, &mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::create_dir(dir.path().join("home")).expect("home");
    let work = dir.path().join("work 目录");
    std::fs::create_dir(&work).expect("work");
    std::fs::write(work.join("a.md"), "# A\n").expect("a");
    std::fs::write(work.join(NOTES), "# 笔记\n").expect("notes");
    cx.update(|cx| {
        Theme::light().install(cx);
        pica_ui::components::init(cx);
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.files.auto_save = pica_settings::AutoSaveMode::Off;
            manager.save(settings, cx).expect("valid settings");
        });
        pica_ui::keymap::install(cx);
    });
    let slot: std::rc::Rc<std::cell::RefCell<Option<Entity<WorkbenchView>>>> =
        std::rc::Rc::default();
    let out = std::rc::Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        pica_ui::components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("workbench built");
    visual.simulate_resize(size(px(1000.0), px(700.0)));
    let fx = Fixture { dir, work, view };
    if with_repo {
        fx.git(
            fx.dir.path(),
            &["init", "-q", "--bare", "-b", "main", "remote.git"],
        );
        fx.git(&fx.work, &["init", "-q", "-b", "main"]);
        fx.git(&fx.work, &["config", "user.name", "Tester"]);
        fx.git(
            &fx.work,
            &["config", "user.email", "tester@example.invalid"],
        );
        fx.git(&fx.work, &["add", "--all"]);
        fx.git(&fx.work, &["commit", "-q", "-m", "seed"]);
        fx.git(
            &fx.work,
            &["remote", "add", "origin", fx.remote().to_str().unwrap()],
        );
        fx.push(&fx.work, &["-q", "-u", "origin", "main"]);
    }
    let root = fx.work.clone();
    fx.view.update_in(visual, |view, window, cx| {
        view.open_folder(&root, window, cx).expect("open folder");
    });
    visual.run_until_parked();
    let config = GitConfig::new(push_shim(), GitEnv::from_vars(fx.vars()));
    panel(&fx, visual).update(visual, |panel, _| panel.set_config(config));
    (fx, visual)
}

fn panel(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<GitPanel> {
    fx.view
        .read_with(cx, |view, _| view.git().cloned())
        .expect("git panel")
}

fn show_git(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<GitPanel> {
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Git, window, cx);
    });
    cx.run_until_parked();
    panel(fx, cx)
}

fn open(fx: &Fixture, cx: &mut VisualTestContext, name: &str) -> DocumentId {
    let files = fx
        .view
        .read_with(cx, |view, _| view.files().cloned())
        .expect("files");
    let index = files
        .read_with(cx, |files, _| {
            files.rows().iter().position(|row| row.entry.name == name)
        })
        .expect("row");
    files.update(cx, |files, cx| files.click_row(index, cx));
    cx.run_until_parked();
    fx.view
        .read_with(cx, |view, _| view.active_document())
        .expect("active document")
}

fn model(fx: &Fixture, cx: &mut VisualTestContext) -> Entity<WorkspaceModel> {
    fx.view
        .read_with(cx, |view, _| view.model().cloned())
        .expect("model")
}

fn type_at_end(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId, text: &str) {
    model(fx, cx).update(cx, |model, cx| {
        model.update_document(doc, cx, |document| {
            let end = BufferOffset::new(document.text().len());
            let transaction = Transaction::new(vec![TextEdit::replace(end..end, text)]);
            document
                .commit(None, &transaction, None, Timestamp::from_millis(1))
                .expect("commit");
        });
    });
}

fn buffer_text(fx: &Fixture, cx: &mut VisualTestContext, doc: DocumentId) -> String {
    model(fx, cx).read_with(cx, |model, _| {
        model.document(doc).expect("document").text().to_string()
    })
}

fn paths(panel: &Entity<GitPanel>, cx: &mut VisualTestContext, section: Section) -> Vec<String> {
    panel.read_with(cx, |panel, _| {
        panel
            .rows()
            .iter()
            .filter(|row| row.section == section)
            .map(|row| row.label())
            .collect()
    })
}

fn set_message(panel: &Entity<GitPanel>, cx: &mut VisualTestContext, text: &str) {
    let field = panel.read_with(cx, |panel, _| panel.message_field().clone());
    field.update_in(cx, |field, window, cx| field.set_text(text, window, cx));
}

#[gpui::test]
fn a_hidden_panel_reads_nothing_until_it_is_shown(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let git = panel(&fx, cx);
    assert_eq!(git.read_with(cx, |git, _| git.refreshes()), 0);
    assert!(SidebarPanel::ALL.contains(&SidebarPanel::Git));
    show_git(&fx, cx);
    assert_eq!(git.read_with(cx, |git, _| git.refreshes()), 1);
    assert!(git.read_with(cx, |git, _| git.status().is_some()));
}

#[gpui::test]
fn a_folder_that_is_not_a_repository_says_so(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, false);
    let git = show_git(&fx, cx);
    assert!(git.read_with(cx, |git, _| git.has_no_repository()));
}

#[gpui::test]
fn status_rows_and_staging_work_with_cjw_emoji_and_space_names(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    std::fs::write(fx.work.join(NOTES), "# 笔记\n新内容\n").unwrap();
    std::fs::write(fx.work.join("新 文件🙂.md"), "x\n").unwrap();
    std::fs::write(fx.work.join(".pica-session.json"), "{}").unwrap();
    let git = show_git(&fx, cx);

    assert_eq!(paths(&git, cx, Section::Changes), ["新 文件🙂.md", NOTES]);
    assert!(paths(&git, cx, Section::Staged).is_empty());

    git.update_in(cx, |git, window, cx| {
        git.stage(vec![PathBuf::from(NOTES)], window, cx);
    });
    cx.run_until_parked();
    assert_eq!(paths(&git, cx, Section::Staged), [NOTES]);
    assert_eq!(paths(&git, cx, Section::Changes), ["新 文件🙂.md"]);

    git.update_in(cx, |git, window, cx| {
        let all = git.section_paths(Section::Changes);
        git.stage(all, window, cx);
    });
    cx.run_until_parked();
    assert_eq!(paths(&git, cx, Section::Staged).len(), 2);

    git.update_in(cx, |git, window, cx| {
        git.unstage(vec![PathBuf::from(NOTES)], window, cx);
    });
    cx.run_until_parked();
    assert_eq!(paths(&git, cx, Section::Staged), ["新 文件🙂.md"]);
}

#[gpui::test]
fn selecting_a_row_shows_its_diff(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    std::fs::write(fx.work.join(NOTES), "# 笔记\n新内容 🙂\n").unwrap();
    let git = show_git(&fx, cx);
    git.update(cx, |git, cx| git.select_index(0, cx));
    cx.run_until_parked();
    let lines: Vec<String> = git.read_with(cx, |git, _| {
        git.diff()
            .expect("diff")
            .lines
            .iter()
            .map(|(_, text)| text.to_string())
            .collect()
    });
    assert!(lines.contains(&"+新内容 🙂".to_owned()), "{lines:?}");
}

#[gpui::test]
fn committing_saves_open_documents_first_and_commits_only_what_is_staged(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let doc = open(&fx, cx, "a.md");
    type_at_end(&fx, cx, doc, "unsaved line\n");
    assert!(std::fs::read_to_string(fx.work.join("a.md")).unwrap() == "# A\n");
    std::fs::write(fx.work.join("新 文件🙂.md"), "x\n").unwrap();
    let git = show_git(&fx, cx);
    git.update_in(cx, |git, window, cx| {
        git.stage(vec![PathBuf::from("新 文件🙂.md")], window, cx);
    });
    cx.run_until_parked();

    set_message(&git, cx, "加一个文件 🙂");
    git.update(cx, |git, cx| git.request_commit(cx));
    cx.run_until_parked();

    assert_eq!(
        std::fs::read_to_string(fx.work.join("a.md")).unwrap(),
        "# A\nunsaved line\n",
        "the open document was saved before committing"
    );
    assert_eq!(
        fx.git(&fx.work, &["log", "-1", "--format=%s"]),
        "加一个文件 🙂"
    );
    let committed = fx.git(
        &fx.work,
        &[
            "-c",
            "core.quotepath=false",
            "show",
            "--name-only",
            "--format=",
            "HEAD",
        ],
    );
    assert_eq!(
        committed, "新 文件🙂.md",
        "the saved but unstaged file is not committed"
    );
    assert_eq!(paths(&git, cx, Section::Changes), ["a.md"]);
    let (message, notice) = git.read_with(cx, |git, cx| {
        (
            git.message_field().read(cx).value(cx).to_string(),
            git.notice_text().map(str::to_owned),
        )
    });
    assert_eq!(message, "");
    assert!(notice.is_some_and(|text| text.contains("Committed") || text.contains("已提交")));
}

#[gpui::test]
fn a_failed_save_stops_the_commit(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let doc = open(&fx, cx, "a.md");
    type_at_end(&fx, cx, doc, "my edit\n");
    std::fs::write(fx.work.join("a.md"), "# changed elsewhere\n").unwrap();
    std::fs::write(fx.work.join("b.md"), "b\n").unwrap();
    let git = show_git(&fx, cx);
    git.update_in(cx, |git, window, cx| {
        git.stage(vec![PathBuf::from("b.md")], window, cx);
    });
    cx.run_until_parked();
    let before = fx.git(&fx.work, &["rev-parse", "HEAD"]);

    set_message(&git, cx, "should not happen");
    git.update(cx, |git, cx| git.request_commit(cx));
    cx.run_until_parked();

    assert_eq!(fx.git(&fx.work, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        std::fs::read_to_string(fx.work.join("a.md")).unwrap(),
        "# changed elsewhere\n",
        "the file changed on disk is never overwritten"
    );
    assert!(buffer_text(&fx, cx, doc).ends_with("my edit\n"));
    let notice = git.read_with(cx, |git, _| git.notice_text().map(str::to_owned));
    assert!(notice.is_some_and(|text| text.contains("saved") || text.contains("保存")));
}

#[gpui::test]
fn an_empty_message_is_refused_without_saving_anything(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let git = show_git(&fx, cx);
    git.update(cx, |git, cx| git.request_commit(cx));
    cx.run_until_parked();
    assert!(git.read_with(cx, |git, _| git.notice_text().is_some()));
}

#[gpui::test]
fn a_pull_reloads_clean_documents_and_never_overwrites_dirty_ones(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let other = fx.other_clone();
    std::fs::write(other.join("a.md"), "# A\nfrom remote\n").unwrap();
    std::fs::write(other.join("新 远端🙂.md"), "r\n").unwrap();
    fx.git(&other, &["add", "--all"]);
    fx.git(&other, &["commit", "-q", "-m", "remote"]);
    fx.push(&other, &["-q", "origin", "main"]);

    let clean = open(&fx, cx, "a.md");
    let dirty = open(&fx, cx, NOTES);
    type_at_end(&fx, cx, dirty, "本地编辑\n");
    let git = show_git(&fx, cx);

    git.update(cx, |git, cx| git.request_pull(cx));
    cx.run_until_parked();

    assert_eq!(
        buffer_text(&fx, cx, clean),
        "# A\nfrom remote\n",
        "clean document reloaded"
    );
    assert_eq!(buffer_text(&fx, cx, dirty), "# 笔记\n本地编辑\n");
    assert_eq!(
        std::fs::read_to_string(fx.work.join(NOTES)).unwrap(),
        "# 笔记\n本地编辑\n",
        "the edit was saved, not discarded"
    );
    assert!(fx.work.join("新 远端🙂.md").exists());
    let notice = git.read_with(cx, |git, _| git.notice_text().map(str::to_owned));
    assert!(
        notice.is_some_and(|text| text.contains('2')),
        "two files changed"
    );
}

#[gpui::test]
fn a_pull_that_cannot_fast_forward_explains_and_changes_nothing(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let other = fx.other_clone();
    std::fs::write(other.join("r.md"), "r\n").unwrap();
    fx.git(&other, &["add", "--all"]);
    fx.git(&other, &["commit", "-q", "-m", "remote"]);
    fx.push(&other, &["-q", "origin", "main"]);
    std::fs::write(fx.work.join("l.md"), "l\n").unwrap();
    fx.git(&fx.work, &["add", "--all"]);
    fx.git(&fx.work, &["commit", "-q", "-m", "local"]);
    let before = fx.git(&fx.work, &["rev-parse", "HEAD"]);
    let git = show_git(&fx, cx);

    git.update(cx, |git, cx| git.request_pull(cx));
    cx.run_until_parked();

    assert_eq!(fx.git(&fx.work, &["rev-parse", "HEAD"]), before);
    assert!(!fx.work.join("r.md").exists());
    let notice = git.read_with(cx, |git, _| git.notice_text().map(str::to_owned));
    assert!(notice.is_some_and(|text| text.contains("fast-forward") || text.contains("快进")));
}

#[gpui::test]
fn a_push_waits_for_confirmation_and_shows_its_target(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    std::fs::write(fx.work.join("l.md"), "l\n").unwrap();
    fx.git(&fx.work, &["add", "--all"]);
    fx.git(&fx.work, &["commit", "-q", "-m", "local"]);
    let local = fx.git(&fx.work, &["rev-parse", "HEAD"]);
    let remote_before = fx.git(&fx.remote(), &["rev-parse", "main"]);
    let git = show_git(&fx, cx);

    git.update_in(cx, |git, window, cx| git.request_push(window, cx));
    cx.run_until_parked();
    let plan = git
        .read_with(cx, |git, _| git.pending_push().cloned())
        .expect("a plan");
    assert_eq!(
        (
            plan.remote.as_str(),
            plan.local_branch.as_str(),
            plan.remote_branch.as_str()
        ),
        ("origin", "main", "main")
    );
    assert_eq!(plan.ahead, Some(1));
    assert_eq!(
        fx.git(&fx.remote(), &["rev-parse", "main"]),
        remote_before,
        "nothing pushed yet"
    );

    git.update(cx, |git, cx| git.cancel_push(cx));
    assert_eq!(fx.git(&fx.remote(), &["rev-parse", "main"]), remote_before);

    git.update_in(cx, |git, window, cx| git.request_push(window, cx));
    cx.run_until_parked();
    git.update_in(cx, |git, window, cx| git.confirm_push(window, cx));
    cx.run_until_parked();
    assert_eq!(fx.git(&fx.remote(), &["rev-parse", "main"]), local);
    assert!(git.read_with(cx, |git, _| git.pending_push().is_none()));
}

#[gpui::test]
fn conflicted_files_can_be_settled_from_the_panel(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let other = fx.other_clone();
    std::fs::write(other.join("a.md"), "remote\n").unwrap();
    fx.git(&other, &["commit", "-q", "-am", "remote"]);
    fx.push(&other, &["-q", "origin", "main"]);
    std::fs::write(fx.work.join("a.md"), "local\n").unwrap();
    fx.git(&fx.work, &["commit", "-q", "-am", "local"]);
    fx.git(&fx.work, &["fetch", "-q"]);
    let merge = Command::new("git")
        .args(["merge", "origin/main"])
        .current_dir(&fx.work)
        .env_clear()
        .envs(fx.vars())
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let doc = open(&fx, cx, "a.md");
    type_at_end(&fx, cx, doc, "my unsaved words 🙂\n");
    let git = show_git(&fx, cx);
    assert_eq!(paths(&git, cx, Section::Conflicts), ["a.md"]);
    assert!(git.read_with(cx, |git, _| git.can_pick_side()));

    // Asking changes nothing; only the confirmation replaces the file.
    git.update(cx, |git, cx| {
        git.request_resolve(PathBuf::from("a.md"), Resolution::TakeRemote, cx);
    });
    cx.run_until_parked();
    assert!(
        std::fs::read_to_string(fx.work.join("a.md"))
            .unwrap()
            .contains("<<<<<<<")
    );
    git.update(cx, |git, cx| git.cancel_resolve(cx));
    git.update(cx, |git, cx| git.confirm_resolve(cx));
    cx.run_until_parked();
    assert!(!git.read_with(cx, |git, _| git.is_running()));
    assert_eq!(paths(&git, cx, Section::Conflicts), ["a.md"]);

    git.update(cx, |git, cx| {
        git.request_resolve(PathBuf::from("a.md"), Resolution::TakeRemote, cx);
        git.confirm_resolve(cx);
    });
    cx.run_until_parked();
    assert!(paths(&git, cx, Section::Conflicts).is_empty());
    assert_eq!(
        std::fs::read_to_string(fx.work.join("a.md")).unwrap(),
        "remote\n"
    );
    // The unsaved words were saved first, so the backup holds them.
    let notice = git
        .read_with(cx, |git, _| git.notice_text().map(str::to_owned))
        .expect("a result toast");
    let id = notice
        .split_whitespace()
        .find(|word| word.len() >= 12 && word.chars().take(12).all(|c| c.is_ascii_hexdigit()))
        .expect("the backup id is shown");
    let id: String = id.chars().take(12).collect();
    assert!(
        fx.git(&fx.work, &["cat-file", "-p", &id])
            .contains("my unsaved words 🙂")
    );
}

#[gpui::test]
fn a_stash_pop_conflict_offers_no_side_to_take(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    std::fs::write(fx.work.join("a.md"), "stashed\n").unwrap();
    fx.git(&fx.work, &["stash", "push", "-q"]);
    std::fs::write(fx.work.join("a.md"), "committed\n").unwrap();
    fx.git(&fx.work, &["commit", "-q", "-am", "other"]);
    let pop = Command::new("git")
        .args(["stash", "pop", "-q"])
        .current_dir(&fx.work)
        .env_clear()
        .envs(fx.vars())
        .output()
        .unwrap();
    assert!(!pop.status.success());
    let git = show_git(&fx, cx);
    assert_eq!(paths(&git, cx, Section::Conflicts), ["a.md"]);
    assert!(!git.read_with(cx, |git, _| git.can_pick_side()));
    git.update(cx, |git, cx| {
        git.request_resolve(PathBuf::from("a.md"), Resolution::KeepLocal, cx);
    });
    assert!(git.read_with(cx, |git, _| git.pending_resolve().is_none()));
}

#[gpui::test]
fn a_burst_of_refreshes_reads_the_repository_at_most_twice(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let git = show_git(&fx, cx);
    let before = git.read_with(cx, |git, _| git.refreshes());
    git.update(cx, |git, cx| {
        for _ in 0..50 {
            git.refresh(cx);
        }
    });
    cx.run_until_parked();
    let reads = git.read_with(cx, |git, _| git.refreshes()) - before;
    assert!((1..=2).contains(&reads), "{reads} reads for one burst");
    assert!(git.read_with(cx, |git, _| git.status().is_some()));
}

#[gpui::test]
fn a_row_opens_its_file_in_the_editor(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    std::fs::write(fx.work.join(NOTES), "# 笔记\n改\n").unwrap();
    let git = show_git(&fx, cx);
    let row = git.read_with(cx, |git, _| git.rows()[0].clone());
    git.update(cx, |git, cx| git.open(&row, cx));
    cx.run_until_parked();
    let active = fx
        .view
        .read_with(cx, |view, _| view.active_document())
        .expect("opened");
    assert!(buffer_text(&fx, cx, active).contains('改'));
}

#[gpui::test]
fn push_follows_the_saved_send_pack_setting(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, true);
    let git = show_git(&fx, cx);
    std::fs::write(fx.work.join("a.md"), "# A\nsend-pack\n").unwrap();
    fx.git(&fx.work, &["add", "a.md"]);
    fx.git(&fx.work, &["commit", "-q", "-m", "via send-pack"]);

    cx.update(|_, cx| {
        let manager = pica_ui::SettingsManager::ensure(cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.git.push_command = pica_settings::PushCommand::SendPack;
            manager.save(settings, cx).expect("valid settings");
        });
    });

    // Local bare remote works directly with `git send-pack`.
    git.update_in(cx, |git, window, cx| git.request_push(window, cx));
    cx.run_until_parked();
    assert!(git.read_with(cx, |git, _| git.pending_push().is_some()));
    git.update_in(cx, |git, window, cx| git.confirm_push(window, cx));
    cx.run_until_parked();
    assert!(git.read_with(cx, |git, _| git.pending_push().is_none()));
    assert_eq!(
        fx.git(&fx.work, &["rev-parse", "HEAD"]),
        fx.git(&fx.remote(), &["rev-parse", "refs/heads/main"]),
    );

    // An unsupported remote scheme (e.g. ftp) is refused at plan time without
    // running any push.
    fx.git(
        &fx.work,
        &[
            "remote",
            "set-url",
            "origin",
            "ftp://example.invalid/o/r.git",
        ],
    );
    git.update_in(cx, |git, window, cx| git.request_push(window, cx));
    cx.run_until_parked();
    assert!(git.read_with(cx, |git, _| git.pending_push().is_none()));
    let notice = git
        .read_with(cx, |git, _| git.notice_text().map(str::to_owned))
        .expect("transport unsupported notice");
    assert!(notice.contains("git send-pack"), "{notice}");
    assert!(notice.contains("ftp"), "{notice}");
}

#[gpui::test]
fn init_repository_turns_a_plain_folder_into_a_git_repo(cx: &mut TestAppContext) {
    let (fx, cx) = fixture(cx, false);
    let git = show_git(&fx, cx);
    assert!(git.read_with(cx, |git, _| git.status().is_none()));
    git.update(cx, |git, cx| git.init_repository(cx));
    cx.run_until_parked();
    assert!(fx.work.join(".git").is_dir());
    let status = git
        .read_with(cx, |git, _| git.status().cloned())
        .expect("repository is now loaded");
    assert_eq!(status.branch.head.as_deref(), Some("main"));
}
