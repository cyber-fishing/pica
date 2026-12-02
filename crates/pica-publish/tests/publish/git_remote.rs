//! The Git remote adapter against local bare repositories and the fake export
//! runtime. Nothing here touches the network.

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use pica_publish::{
    ConfigError, ConfigValues, GitRemoteTarget, MemoryCredentials, NoProgress, Notice, Outcome,
    PublishError, PublishPlan, PublishService, PublishTarget, SiteRequest,
};
use pica_settings::SitePublishRecord;

use super::common::{FakeBlog, cancellation, context, service};

fn with_data_dir<T>(test: impl FnOnce() -> T) -> T {
    let data = tempfile::tempdir().expect("data dir");
    temp_env::with_var("PICA_DATA_DIR", Some(data.path()), test)
}

fn git_ok(directory: &Path, args: &[&str]) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .output()
        .expect("test runs the system Git")
        .status
        .success()
}

fn bare_remote() -> tempfile::TempDir {
    let remote = tempfile::tempdir().expect("remote");
    assert!(git_ok(remote.path(), &["init", "--bare", "-q"]));
    remote
}

fn services(root: &Path) -> PublishService {
    let (blog, _) = FakeBlog::new();
    service(root, blog, Arc::new(MemoryCredentials::new()))
}

fn values(remote: &Path) -> ConfigValues {
    let mut values = ConfigValues::new();
    values.set_text("remote", remote.to_str().expect("UTF-8 remote"));
    values.set_text("branch", "gh-pages");
    values.set_text("folder", "站点 🌱 docs");
    values.set_text("url", "https://example.org/notes/");
    values.set_text("title", "Field Notes");
    values.set_text("theme", "dark");
    values
}

fn plan(service: &PublishService, values: &ConfigValues) -> PublishPlan {
    service
        .plan("git-remote", values, &cancellation(), &NoProgress)
        .expect("plan")
}

fn workspace() -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("workspace");
    std::fs::write(root.path().join("index.md"), "# Home\r\n").expect("homepage");
    std::fs::write(root.path().join("笔记 📝 one.md"), "# Note\r\n").expect("note");
    root
}

#[test]
fn the_offline_preview_needs_no_remote_and_reads_the_same_site_model() {
    with_data_dir(|| {
        let root = tempfile::tempdir().expect("workspace");
        std::fs::write(
            root.path().join("index.md"),
            "# Home\n\n[Missing](missing.md)\n",
        )
        .expect("homepage");
        let service = services(root.path());
        let values = values(&root.path().join("unavailable-remote"));
        let preview = service
            .preview("git-remote", &values, &cancellation(), &NoProgress)
            .expect("offline preview");
        let export = SiteRequest {
            root: root.path().to_owned(),
            config: pica_workspace::WorkspaceConfig::default(),
            output: root.path().join("not-written"),
            title: "Field Notes".to_owned(),
            environment: Arc::new(super::common::FakeExport),
            base_url: Some("https://example.org/notes/".to_owned()),
            theme: pica_export::ExportTheme::Dark,
            strict: false,
        }
        .preview_content(cancellation().export())
        .expect("same read-only export preview");
        assert_eq!(preview.pages, export.pages);
        assert_eq!(preview.assets, export.assets);
        assert_eq!(
            preview.notices,
            export
                .issues
                .into_iter()
                .map(Notice::Issue)
                .collect::<Vec<_>>()
        );
        assert_eq!(preview.pages, 1);
        assert!(!root.path().join("not-written").exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    });
}

#[test]
fn a_blank_remote_without_a_git_origin_is_reported_and_a_blank_address_is_filled_in() {
    with_data_dir(|| {
        let root = workspace();
        let service = services(root.path());
        let mut blank = values(Path::new("x"));
        blank.set_text("remote", "");
        let error = service
            .preview("git-remote", &blank, &cancellation(), &NoProgress)
            .expect_err("no origin");
        assert!(matches!(error, PublishError::NoOrigin));

        let mut github = values(Path::new("x"));
        github.set_text("remote", "https://github.com/Owner/Repo.git");
        github.remove("url");
        let preview = service
            .preview("git-remote", &github, &cancellation(), &NoProgress)
            .expect("preview");
        assert_eq!(preview.values.text("url"), "https://owner.github.io/Repo/");
    });
}

#[test]
fn credentials_in_an_address_are_refused_without_echoing_them() {
    with_data_dir(|| {
        let root = workspace();
        let service = services(root.path());
        let mut bad = values(Path::new("x"));
        bad.set_text("remote", "https://example.org/site?private=example-token");
        let error = service
            .preview("git-remote", &bad, &cancellation(), &NoProgress)
            .expect_err("refused");
        assert!(matches!(
            error,
            PublishError::Git(pica_git::GitError::CredentialsInUrl)
        ));
        assert!(!error.to_string().contains("example-token"));
        let mut bad_site = values(Path::new("x"));
        bad_site.set_text("url", "https://user:pw@example.org/");
        let error = service
            .plan("git-remote", &bad_site, &cancellation(), &NoProgress)
            .err()
            .expect("refused");
        assert!(matches!(
            error,
            PublishError::Config(ConfigError::InvalidUrl { .. })
        ));
    });
}

#[test]
fn only_a_confirmed_publish_creates_the_branch_and_it_is_remembered_without_the_force_flag() {
    with_data_dir(|| {
        let root = workspace();
        let remote = bare_remote();
        let service = services(root.path());
        let mut settings = values(remote.path());
        settings.set_flag("force", false);
        let planned = plan(&service, &settings);
        assert!(
            planned
                .changes
                .added
                .contains(&"站点 🌱 docs/index.html".to_owned())
                || planned.changes.added.contains(&"index.html".to_owned())
        );
        let branch = "refs/heads/gh-pages";
        assert!(!git_ok(remote.path(), &["show-ref", "--verify", branch]));
        drop(planned);
        assert!(!git_ok(remote.path(), &["show-ref", "--verify", branch]));

        let planned = plan(&service, &settings);
        let receipt = service
            .publish(&planned, &cancellation(), &NoProgress)
            .expect("publish");
        assert_eq!(receipt.outcome, Outcome::Published);
        assert_eq!(receipt.url.as_deref(), Some("https://example.org/notes/"));
        assert!(receipt.notes.is_empty());
        assert!(git_ok(remote.path(), &["show-ref", "--verify", branch]));

        let record = SitePublishRecord::load(root.path()).expect("the destination is remembered");
        assert_eq!(record.folder.as_deref(), Some("站点 🌱 docs"));
        let again = GitRemoteTarget::values_from_record(&record).expect("valid record");
        assert_eq!(again.text("folder"), "站点 🌱 docs");
        let state = service.state().expect("state");
        let target = &state.targets()[0];
        assert_eq!(target.kind, "git-remote");
        assert!(target.last.as_ref().is_some_and(|last| last.ok));
        assert_eq!(
            target.values.get("force"),
            None,
            "replace-history is never remembered"
        );

        let nothing = plan(&service, &settings);
        let receipt = service
            .publish(&nothing, &cancellation(), &NoProgress)
            .expect("again");
        assert_eq!(receipt.outcome, Outcome::NothingToPublish);
    });
}

#[test]
fn a_moved_remote_rejects_both_older_plans() {
    with_data_dir(|| {
        let root = tempfile::tempdir().expect("workspace");
        let home = root.path().join("index.md");
        let remote = bare_remote();
        let service = services(root.path());
        let normal = values(remote.path());
        let write_and_plan = |settings: &ConfigValues, text: &str| {
            std::fs::write(&home, text).expect("homepage");
            plan(&service, settings)
        };
        let publish =
            |planned: &PublishPlan| service.publish(planned, &cancellation(), &NoProgress);
        let initial = write_and_plan(&normal, "# Initial\n");
        assert!(matches!(publish(&initial), Ok(receipt) if receipt.outcome == Outcome::Published));
        let stale = write_and_plan(&normal, "# Older normal plan\n");
        let mut force = normal.clone();
        force.set_flag("force", true);
        let stale_force = write_and_plan(&force, "# Older replacement plan\n");
        assert!(stale_force.replaces_history);
        let newer = write_and_plan(&normal, "# Newer\n");
        assert!(publish(&newer).is_ok());
        for old in [stale, stale_force] {
            assert!(matches!(
                publish(&old),
                Err(PublishError::Git(pica_git::GitError::PushRejected { .. }))
            ));
        }
        assert!(
            plan(&service, &normal).changes.is_empty(),
            "the newer publication stays in place"
        );
    });
}

#[test]
fn what_the_site_shows_changing_after_the_plan_stops_the_publish() {
    with_data_dir(|| {
        let root = workspace();
        let remote = bare_remote();
        let service = services(root.path());
        let settings = values(remote.path());
        let planned = plan(&service, &settings);
        std::fs::write(
            root.path().join(pica_workspace::SITE_CONFIG_FILE),
            "hidden = [\"笔记 📝 one.md\"]\n",
        )
        .expect("hide a page");
        let error = service
            .publish(&planned, &cancellation(), &NoProgress)
            .expect_err("stale");
        assert!(matches!(error, PublishError::VisibilityChanged));
        assert!(!git_ok(
            remote.path(),
            &["show-ref", "--verify", "refs/heads/gh-pages"]
        ));
    });
}

#[test]
fn a_plan_from_another_target_is_not_published_by_the_git_remote() {
    with_data_dir(|| {
        let root = workspace();
        let remote = bare_remote();
        let service = services(root.path());
        let mut planned = plan(&service, &values(remote.path()));
        planned.kind = "fake-blog";
        let target = GitRemoteTarget;
        let context = context(root.path(), Arc::new(MemoryCredentials::new()));
        let cancel = cancellation();
        let run = pica_publish::Run {
            context: &context,
            cancel: &cancel,
            progress: &NoProgress,
            notes: &pica_publish::NoteMap::new(),
        };
        assert!(matches!(
            target.publish(&run, &planned),
            Err(PublishError::ForeignPlan)
        ));
    });
}

#[test]
fn a_record_with_credentials_or_a_bad_address_is_not_reused() {
    let record = |remote: &str, url: Option<&str>| SitePublishRecord {
        remote: remote.to_owned(),
        branch: "gh-pages".to_owned(),
        folder: None,
        url: url.map(str::to_owned),
        title: "t".to_owned(),
        dark: false,
        strict: false,
        published_at: 1,
    };
    assert!(GitRemoteTarget::values_from_record(&record("/tmp/remote.git", None)).is_some());
    assert!(
        GitRemoteTarget::values_from_record(&record("https://e.org/r?token=abc", None)).is_none()
    );
    assert!(
        GitRemoteTarget::values_from_record(&record("/tmp/remote.git", Some("ftp://e.org/")))
            .is_none()
    );
}
