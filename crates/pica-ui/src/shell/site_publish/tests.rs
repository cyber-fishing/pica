use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gpui::{AppContext as _, Entity, TestAppContext, VisualTestContext};
use pica_export::{ExportError, ExportRequest, ReadyRuntime, RuntimeStatus};
use pica_publish::PublishError;

use super::wizard::{Hooks, Launch, PublishWizard, Step};
use super::*;
use crate::Theme;

struct FakeExport;

impl ExportEnvironment for FakeExport {
    fn status(&self) -> RuntimeStatus {
        RuntimeStatus::Ready(ReadyRuntime::for_tests("/opt/pica-test-runtime"))
    }

    fn recheck(&self) -> RuntimeStatus {
        self.status()
    }

    fn run(&self, _: &ReadyRuntime, request: &ExportRequest<'_>) -> Result<(), ExportError> {
        std::fs::write(request.output, request.document.to_json()).expect("render test page");
        Ok(())
    }
}

fn test_service(root: &Path) -> PublishService {
    let git = GitConfig::system().with_push(PushCommand::SendPack);
    service(
        root.to_path_buf(),
        WorkspaceConfig::default(),
        Arc::new(FakeExport),
        git,
    )
}

fn remote_values(remote: &str) -> ConfigValues {
    let mut values = ConfigValues::new();
    values.set_text("remote", remote);
    values.set_text("branch", "gh-pages");
    values.set_text("folder", "站点 🌱 docs");
    values.set_text("url", "https://example.org/notes/");
    values.set_text("title", "Field Notes");
    values.set_text("theme", "dark");
    values.set_flag("force", true);
    values
}

/// A wizard in a test window, and the kinds whose guided flow it started.
fn open<'a>(
    root: &Path,
    launch: Launch,
    cx: &'a mut TestAppContext,
) -> (
    Entity<PublishWizard>,
    &'a mut VisualTestContext,
    Rc<RefCell<Vec<String>>>,
) {
    cx.update(|cx| {
        Theme::light().install(cx);
        crate::components::init(cx);
    });
    let started = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&started);
    let hooks = Hooks {
        guided: Rc::new(move |kind, _, _| seen.borrow_mut().push(kind.to_owned())),
        published: Rc::new(|_| {}),
    };
    let service = test_service(root);
    let built = Rc::new(RefCell::new(None));
    let slot = Rc::clone(&built);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let wizard = cx.new(|cx| PublishWizard::new(service, launch, hooks, window, cx));
        *slot.borrow_mut() = Some(wizard.clone());
        crate::components::window_root(wizard, window, cx)
    });
    let wizard = built.borrow_mut().take().expect("the wizard was built");
    (wizard, visual, started)
}

#[gpui::test]
fn remembered_settings_fill_the_form_and_one_shot_choices_can_be_cleared(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    let launch = Launch {
        kind: Some(GIT_REMOTE_KIND.to_owned()),
        values: Some(remote_values("/srv/远端 🙂/site.git")),
        preview_now: false,
    };
    let (wizard, visual, started) = open(root.path(), launch, cx);
    visual.update(|_, cx| {
        wizard.update(cx, |wizard, cx| {
            assert!(matches!(wizard.step, Step::Settings));
            let values = wizard.current_values(cx);
            assert_eq!(values.text("remote"), "/srv/远端 🙂/site.git");
            assert_eq!(values.text("folder"), "站点 🌱 docs");
            assert_eq!(values.text("theme"), "dark");
            assert!(values.flag("force"));
            let form = wizard.form.as_mut().expect("form");
            assert!(form.has_advanced());
            form.clear_one_shots();
            assert!(!wizard.current_values(cx).flag("force"));
        });
    });
    assert!(started.borrow().is_empty());
}

#[gpui::test]
fn the_offline_preview_reads_the_workspace_in_the_background(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    std::fs::write(root.path().join("index.md"), "# 首页 🙂\r\n").expect("homepage");
    let launch = Launch {
        kind: Some(GIT_REMOTE_KIND.to_owned()),
        values: Some(remote_values("/srv/unreachable remote.git")),
        preview_now: true,
    };
    let (wizard, visual, _) = open(root.path(), launch, cx);
    visual.run_until_parked();
    visual.update(|_, cx| {
        let wizard = wizard.read(cx);
        assert!(!wizard.is_busy());
        let Step::Preview(preview) = &wizard.step else {
            panic!("the preview step, error {:?}", wizard.error);
        };
        assert_eq!(preview.pages, 1);
        assert!(preview.values.flag("force"), "kept for this run");
    });
}

#[gpui::test]
fn an_invalid_site_address_stays_on_the_settings_step(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    let mut values = remote_values("/srv/site.git");
    values.set_text("url", "https://example.org/?token=example-secret");
    let launch = Launch {
        kind: Some(GIT_REMOTE_KIND.to_owned()),
        values: Some(values),
        preview_now: true,
    };
    let (wizard, visual, _) = open(root.path(), launch, cx);
    visual.run_until_parked();
    visual.update(|_, cx| {
        let wizard = wizard.read(cx);
        assert!(matches!(wizard.step, Step::Settings));
        assert!(matches!(wizard.error, Some(PublishError::Config(_))));
    });
}

#[gpui::test]
fn choosing_the_docs_site_starts_its_guided_flow(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().expect("workspace");
    let launch = Launch {
        kind: None,
        values: None,
        preview_now: false,
    };
    let (wizard, visual, started) = open(root.path(), launch, cx);
    visual.update(|window, cx| {
        wizard.update(cx, |wizard, cx| {
            assert!(matches!(wizard.step, Step::Target));
            wizard.choose(GITHUB_PAGES_KIND, None, window, cx);
            assert!(wizard.kind.is_none(), "no generic form for a guided target");
            wizard.choose(GIT_REMOTE_KIND, None, window, cx);
            let values = wizard.current_values(cx);
            assert_eq!(values.text("branch"), "gh-pages");
            assert!(!values.flag("force"));
        });
    });
    assert_eq!(*started.borrow(), [GITHUB_PAGES_KIND.to_owned()]);
}

#[test]
fn only_a_valid_remembered_destination_fills_the_form() {
    let root = tempfile::tempdir().expect("workspace");
    assert!(remembered_git_values(root.path()).is_none());
    let record = |remote: &str| pica_settings::SitePublishRecord {
        remote: remote.to_owned(),
        branch: "gh-pages".to_owned(),
        folder: Some("站点 🌱 docs".to_owned()),
        url: None,
        title: "笔记 🙂".to_owned(),
        dark: true,
        strict: false,
        published_at: 1,
    };
    record("/srv/site.git").save(root.path()).expect("save");
    let values = remembered_git_values(root.path()).expect("remembered");
    assert_eq!(values.text("theme"), "dark");
    assert!(
        !values.flag("force"),
        "replacing history is never remembered"
    );
    record("https://example.org/site.git?token=x")
        .save(root.path())
        .expect("save");
    assert!(remembered_git_values(root.path()).is_none());
    assert!(last_publication(root.path()).is_none());
}

#[test]
fn ages_are_counted_in_the_largest_whole_unit() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("after the epoch")
        .as_secs();
    let count = |key: &str, n: &str| i18n::text(key, &[("count".to_owned(), n.to_owned())], "");
    assert_eq!(age_text(now), i18n::tr("site_publish.just_now"));
    assert_eq!(
        age_text(now - 2 * 86_400 - 5),
        count("site_publish.days_ago", "2")
    );
    assert_eq!(age_text(now - 3_600), count("site_publish.hours_ago", "1"));
    assert_eq!(age_text(now - 125), count("site_publish.minutes_ago", "2"));
}
