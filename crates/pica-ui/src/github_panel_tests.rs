use std::sync::Condvar;
use std::thread;

use pica_export::BundledEnvironment;
use rune::{App, AppSpec, Env};
use secrecy::SecretString;

use self::fake::{FakeGitHubService, PollScript};
use super::*;

fn wait_until(host: &mut GitHubHostState, pred: impl Fn(&GitHubHostState) -> bool) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(3) {
        let _ = host.poll(0.0, None);
        if pred(host) {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for GitHubHostState condition");
}

struct FakeBuilder {
    digest: Mutex<String>,
}

impl FakeBuilder {
    fn new(digest: &str) -> Self {
        Self {
            digest: Mutex::new(digest.to_owned()),
        }
    }
    fn set_digest(&self, digest: &str) {
        *lock_or_recover(&self.digest) = digest.to_owned();
    }
}

impl DocsSiteBuilder for FakeBuilder {
    fn build(
        &self,
        output: &Path,
        _base_url: &str,
        _cancel: &ExportCancel,
        progress: &mut dyn FnMut(SiteBuildProgress),
    ) -> Result<BuiltSiteSummary, ExportError> {
        std::fs::create_dir_all(output).unwrap();
        std::fs::write(output.join("index.html"), "<html>ok</html>").unwrap();
        progress(SiteBuildProgress::Finishing);
        Ok(BuiltSiteSummary {
            pages: 3,
            hidden: 1,
            unmatched: vec!["missing.md".to_owned()],
            visibility_digest: Some(lock_or_recover(&self.digest).clone()),
            assets: 2,
            issues: vec![SiteIssue {
                page: "notes/a.md".to_owned(),
                kind: SiteIssueKind::BrokenLink,
                target: "nope.md".to_owned(),
            }],
        })
    }

    fn visibility_digest(&self) -> Option<Result<String, ExportError>> {
        Some(Ok(lock_or_recover(&self.digest).clone()))
    }

    fn build_index(
        &self,
        output: &Path,
        _title: &str,
        _sites: Vec<DocsSite>,
        _cancel: &ExportCancel,
    ) -> Result<Vec<String>, ExportError> {
        std::fs::create_dir_all(output).unwrap();
        std::fs::write(output.join("index.html"), "<html>root</html>").unwrap();
        Ok(vec!["index.html".to_owned(), ".nojekyll".to_owned()])
    }
}

struct FakePublisher {
    pushes: Mutex<usize>,
}

impl FakePublisher {
    fn new() -> Self {
        Self {
            pushes: Mutex::new(0),
        }
    }
    fn push_count(&self) -> usize {
        *lock_or_recover(&self.pushes)
    }
}

impl DocsSitePublisher for FakePublisher {
    fn check_target(
        &self,
        _target: &DocsPublishTarget,
        _cancel: &CancelToken,
    ) -> Result<(), GitError> {
        Ok(())
    }

    fn plan(
        &self,
        _target: &DocsPublishTarget,
        _auth: Option<&HttpsAuth>,
        _cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError> {
        Ok(DocsPlanSummary {
            added: 4,
            modified: 1,
            removed: 0,
        })
    }

    fn sites(&self) -> Result<Vec<PlannedSite>, GitError> {
        Ok(Vec::new())
    }

    fn add_root_files(
        &self,
        _dir: &Path,
        _cancel: &CancelToken,
    ) -> Result<DocsPlanSummary, GitError> {
        Ok(DocsPlanSummary {
            added: 6,
            modified: 1,
            removed: 0,
        })
    }

    fn push(&self, _auth: Option<&HttpsAuth>, _cancel: &CancelToken) -> Result<(), GitError> {
        *lock_or_recover(&self.pushes) += 1;
        Ok(())
    }
}

#[test]
fn suggest_repo_name_handles_cjk_emoji_and_fallbacks() {
    assert_eq!(suggest_repo_name("我的笔记"), "pica-notes");
    assert_eq!(suggest_repo_name("📝🎉"), "pica-notes");
    assert_eq!(suggest_repo_name("我的 notes 笔记"), "notes");
    assert_eq!(suggest_repo_name("pica.git"), "pica");
    assert_eq!(suggest_repo_name("hello world"), "hello-world");
}

#[test]
fn initials_menu_header_and_link_policies_match_gpui() {
    assert_eq!(initials("octo-cat"), "OC");
    assert_eq!(initials("张三"), "张三");
    assert_eq!(initials("🙂🙃🙂"), "🙂🙃");

    let user = User {
        id: 1,
        login: "octocat".to_owned(),
        name: Some("  ".to_owned()),
    };
    assert_eq!(menu_header(&user), "octocat (@octocat)");
    let named = User {
        id: 2,
        login: "zhangsan".to_owned(),
        name: Some("张三".to_owned()),
    };
    assert_eq!(menu_header(&named), "张三 (@zhangsan)");

    assert!(is_https_link(MANAGE_ACCESS_URL));
    assert!(!is_https_link("http://github.com/login/device"));
    assert!(!is_https_link("javascript:alert(1)"));
    assert!(is_site_link("http://example.org/docs/"));
    assert!(!is_site_link("file:///etc/passwd"));
    assert_eq!(
        docs_site_address("https://octo.github.io/docs/", "笔记"),
        "https://octo.github.io/docs/%E7%AC%94%E8%AE%B0/"
    );
}

#[test]
fn device_code_sign_in_and_sign_out_round_trip() {
    let fake = Arc::new(FakeGitHubService::new());
    let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    assert_eq!(host.account(), &AccountState::SignedOut);

    host.start_sign_in(None);
    wait_until(&mut host, |h| h.is_signed_in());
    assert_eq!(
        host.account().user().map(|u| u.login.as_str()),
        Some("octo-cat")
    );
    assert!(host.sign_in_dialog.is_none());
    let notices = host.take_notices();
    assert!(notices.iter().any(|n| n.kind == GitHubNoticeKind::Success));

    host.sign_out();
    wait_until(&mut host, |h| !h.is_signed_in());
    assert_eq!(host.account(), &AccountState::SignedOut);
}

#[test]
fn memory_only_store_sets_memory_only_warning_account_state() {
    let fake = Arc::new(FakeGitHubService::new().with_persistent(Some(false)));
    let mut host = GitHubHostState::new(fake);
    host.start_sign_in(None);
    wait_until(&mut host, |h| h.is_signed_in());
    assert!(matches!(host.account(), AccountState::MemoryOnlyWarning(_)));
}

#[test]
fn cancelled_device_flow_never_signs_in_and_undoes_stale_completion() {
    let gate = Arc::new((Mutex::new(None), Condvar::new()));
    let fake = Arc::new(
        FakeGitHubService::new().with_poll_script(PollScript::WaitUntilReleased(Arc::clone(&gate))),
    );
    let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    host.start_sign_in(None);
    wait_until(&mut host, |h| {
        matches!(
            h.sign_in_dialog.as_ref().map(|d| &d.phase),
            Some(SignInDialogPhase::WaitingForUser { .. })
        )
    });
    host.cancel_sign_in();
    assert!(host.sign_in_dialog.is_none());

    // Release the gate with a late Ok; host must stay signed out and undo if saved.
    {
        let (lock, cv) = &*gate;
        *lock_or_recover(lock) = Some(Ok(User {
            id: 9,
            login: "late".to_owned(),
            name: None,
        }));
        cv.notify_all();
    }
    thread::sleep(Duration::from_millis(50));
    let _ = host.poll(0.0, None);
    assert_eq!(host.account(), &AccountState::SignedOut);
}

#[test]
fn device_flow_expired_and_denied_errors_surface_in_dialog() {
    for err in [
        AccountError::Expired,
        AccountError::Denied,
        AccountError::Network,
    ] {
        let fake = Arc::new(
            FakeGitHubService::new().with_poll_script(PollScript::Immediate(Err(err.clone()))),
        );
        let mut host = GitHubHostState::new(fake);
        host.start_sign_in(None);
        wait_until(&mut host, |h| {
            matches!(
                h.sign_in_dialog.as_ref().map(|d| &d.phase),
                Some(SignInDialogPhase::Failed(_))
            )
        });
        assert!(!host.is_signed_in());
    }
}

#[test]
fn expired_session_emits_toast_with_sign_in_again_action() {
    let fake = Arc::new(
        FakeGitHubService::new()
            .signed_in_as(User {
                id: 7,
                login: "alice".to_owned(),
                name: None,
            })
            .with_git_auth_result(Err(AccountError::NeedsSignIn)),
    );
    let mut host = GitHubHostState::new(fake);
    assert!(host.is_signed_in());
    let err = host.https_auth().unwrap_err();
    assert_eq!(err, AccountError::NeedsSignIn);
    assert_eq!(host.account(), &AccountState::SignedOut);
    let notices = host.take_notices();
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].action, Some(GitHubNoticeAction::SignInAgain));
}

#[test]
fn https_auth_returns_credentials_when_signed_in() {
    let dir = tempfile::tempdir().unwrap();
    let helper = dir
        .path()
        .join(format!("pica{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&helper, "#!/bin/sh\n").unwrap();
    assert_eq!(askpass_in(dir.path()), Some(helper.clone()));

    let fake = Arc::new(
        FakeGitHubService::new()
            .signed_in_as(User {
                id: 7,
                login: "alice".to_owned(),
                name: None,
            })
            .with_git_auth_result(Ok(Some(HttpsAuth::github_token(
                SecretString::from("gho_test_token".to_owned()),
                helper,
            )))),
    );
    let mut host = GitHubHostState::new(fake);
    assert!(host.https_auth().unwrap().is_some());
}

#[test]
fn sign_in_continuation_opens_create_repo_and_initializes_main_without_committing() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("我的笔记");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("hello.md"), "# Hi\n").unwrap();

    let fake = Arc::new(FakeGitHubService::new());
    let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    // Signed out -> chains sign-in -> opens Create Repo automatically with CJK fallback name.
    host.open_create_repo(folder.clone(), "我的笔记".to_owned());
    wait_until(&mut host, |h| h.create_repo_dialog.is_some());
    assert_eq!(host.create_repo_name.text, "pica-notes");

    host.submit_create_repo();
    wait_until(&mut host, |h| h.create_repo_dialog.is_none());

    let created = fake.created_repos();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].name, "pica-notes");
    assert!(!created[0].private);

    // Verify git init -b main + origin set, and NO commit created.
    let repo = GitRepo::discover(&GitConfig::system(), &folder, &CancelToken::new())
        .unwrap()
        .expect("git repo initialized");
    assert_eq!(
        repo.origin_url(&CancelToken::new()).unwrap().as_deref(),
        Some("https://github.com/octo-cat/pica-notes.git")
    );
    let head = std::fs::read_to_string(folder.join(".git/HEAD")).unwrap();
    assert!(
        head.contains("refs/heads/main"),
        "expected main branch: {head}"
    );
    assert!(
        !folder.join(".git/refs/heads/main").exists(),
        "must never auto-commit"
    );
}

#[test]
fn create_repo_refuses_existing_origin_before_calling_github_then_allows_replace() {
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("notes");
    std::fs::create_dir(&folder).unwrap();
    let repo = GitRepo::init(&folder, &CancelToken::new()).unwrap();
    repo.add_origin("https://example.invalid/old.git", &CancelToken::new())
        .unwrap();

    let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
        id: 1,
        login: "octo-cat".to_owned(),
        name: None,
    }));
    let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    host.open_create_repo(folder.clone(), "notes".to_owned());
    host.submit_create_repo();
    wait_until(&mut host, |h| {
        h.create_repo_dialog
            .as_ref()
            .is_some_and(|d| !d.busy && d.pending == CreateRepoPending::ReplaceOrigin)
    });
    assert!(
        fake.created_repos().is_empty(),
        "must not create repo before user agrees to replace origin"
    );

    // Confirm replacing origin.
    host.submit_create_repo();
    wait_until(&mut host, |h| h.create_repo_dialog.is_none());
    assert_eq!(fake.created_repos().len(), 1);
    assert_eq!(
        repo.origin_url(&CancelToken::new()).unwrap().as_deref(),
        Some("https://github.com/octo-cat/notes.git")
    );
}

#[test]
fn docs_site_guided_flow_previews_requires_confirm_pushes_and_recovers_pages() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("笔记");
    std::fs::create_dir(&root).unwrap();

    let fake = Arc::new(
        FakeGitHubService::new()
            .signed_in_as(User {
                id: 5,
                login: "octo-cat".to_owned(),
                name: None,
            })
            .with_ensure_pages_result(Err(AccountError::Network)),
    );
    let builder = Arc::new(FakeBuilder::new("digest-v1"));
    let publisher = Arc::new(FakePublisher::new());

    let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    host.test_docs_hooks = Some((
        Arc::clone(&builder) as Arc<dyn DocsSiteBuilder>,
        Arc::clone(&publisher) as Arc<dyn DocsSitePublisher>,
    ));

    let ctx = DocsPublishContext {
        root: root.clone(),
        config: WorkspaceConfig::default(),
        environment: Arc::new(BundledEnvironment::installed()) as Arc<dyn ExportEnvironment>,
        push_command: PushCommand::Push,
        cache_dir: temp.path().join("cache"),
        note_css: String::new(),
        custom_syntax: Default::default(),
    };
    host.start_publish_docs_site(ctx);
    wait_until(&mut host, |h| {
        matches!(
            h.docs_dialog.as_ref().map(|d| &d.stage),
            Some(DocsSiteStage::Review(_))
        )
    });
    assert_eq!(publisher.push_count(), 0, "preview must not push");

    // Confirm publish -> push succeeds, Pages fails -> PagesRecovery.
    host.confirm_docs_publish();
    wait_until(&mut host, |h| {
        matches!(
            h.docs_dialog.as_ref().map(|d| &d.stage),
            Some(DocsSiteStage::PagesRecovery { .. })
        )
    });
    assert_eq!(publisher.push_count(), 1);

    // Retry Pages without pushing again.
    fake.set_ensure_pages_result(Ok("https://octo-cat.github.io/docs/".to_owned()));
    host.retry_docs_pages();
    wait_until(&mut host, |h| {
        matches!(
            h.docs_dialog.as_ref().map(|d| &d.stage),
            Some(DocsSiteStage::Completed { .. })
        )
    });
    assert_eq!(publisher.push_count(), 1, "Pages retry must not push again");
    assert_eq!(fake.ensure_pages_calls(), 2);
}

#[test]
fn docs_site_refuses_push_when_visibility_changes_during_review() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("notes");
    std::fs::create_dir(&root).unwrap();

    let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
        id: 5,
        login: "octo-cat".to_owned(),
        name: None,
    }));
    let builder = Arc::new(FakeBuilder::new("v1"));
    let publisher = Arc::new(FakePublisher::new());

    let mut host = GitHubHostState::new(fake);
    host.test_docs_hooks = Some((
        Arc::clone(&builder) as Arc<dyn DocsSiteBuilder>,
        Arc::clone(&publisher) as Arc<dyn DocsSitePublisher>,
    ));
    let ctx = DocsPublishContext {
        root,
        config: WorkspaceConfig::default(),
        environment: Arc::new(BundledEnvironment::installed()) as Arc<dyn ExportEnvironment>,
        push_command: PushCommand::Push,
        cache_dir: temp.path().join("cache"),
        note_css: String::new(),
        custom_syntax: Default::default(),
    };
    host.start_publish_docs_site(ctx);
    wait_until(&mut host, |h| {
        matches!(
            h.docs_dialog.as_ref().map(|d| &d.stage),
            Some(DocsSiteStage::Review(_))
        )
    });

    // Visibility changed before user clicked confirm -> must NOT push, restarts build!
    builder.set_digest("v2");
    host.confirm_docs_publish();
    wait_until(&mut host, |h| {
        matches!(
            h.docs_dialog.as_ref().map(|d| &d.stage),
            Some(DocsSiteStage::Review(_))
        ) && h
            .notices
            .iter()
            .any(|n| n.kind == GitHubNoticeKind::Warning)
    });
    assert_eq!(publisher.push_count(), 0);
}

#[test]
fn headless_rune_runtime_renders_account_menu_and_dialogs() {
    struct Harness {
        github: GitHubHostState,
    }
    let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
        id: 1,
        login: "octo-cat".to_owned(),
        name: Some("Octo 猫".to_owned()),
    }));
    let mut github = GitHubHostState::new(fake);
    github.menu_open = true;
    let temp = tempfile::tempdir().unwrap();
    github.open_create_repo(temp.path().to_path_buf(), "测试文件夹".to_owned());

    let mut runtime = App::new(AppSpec::new(
        "github-panel-smoke",
        (960.0, 640.0),
        || unreachable!(),
        |state: &Harness, _cx| {
            let theme = WorkbenchTheme::new(true);
            let mut overlays = Vec::new();
            let btn = state
                .github
                .activity_button_view(theme, &mut overlays, |s: &mut Harness| &mut s.github);
            state
                .github
                .overlays_view(theme, &mut overlays, |s: &mut Harness| &mut s.github);
            let mut root = col().w_full().h_full().child(btn);
            for overlay in overlays {
                root = root.child(overlay);
            }
            root
        },
    ))
    .init(move || Harness { github })
    .args(Vec::<String>::new())
    .headless_runtime((960.0, 640.0), Env::new(true, 1.0));
    runtime.frame(0.0);
    assert!(runtime.state.github.create_repo_dialog.is_some());
}

#[test]
fn create_repo_dialog_supports_private_visibility_toggle() {
    let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
        id: 1,
        login: "octo-cat".to_owned(),
        name: Some("Octo".to_owned()),
    }));
    let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    let temp = tempfile::tempdir().unwrap();
    host.open_create_repo(temp.path().to_path_buf(), "secret-notes".to_owned());
    let dialog = host.create_repo_dialog.as_mut().unwrap();
    assert!(!dialog.private, "visibility defaults to public");
    dialog.private = true;

    // Headless render with Private selected must succeed cleanly.
    struct Harness {
        github: GitHubHostState,
    }
    let mut runtime = App::new(AppSpec::new(
        "create-repo-private-smoke",
        (800.0, 600.0),
        || unreachable!(),
        |state: &Harness, _cx| {
            let theme = WorkbenchTheme::new(false);
            let mut overlays = Vec::new();
            state
                .github
                .overlays_view(theme, &mut overlays, |s: &mut Harness| &mut s.github);
            let mut root = col().w_full().h_full();
            for overlay in overlays {
                root = root.child(overlay);
            }
            root
        },
    ))
    .init(move || Harness { github: host })
    .args(Vec::<String>::new())
    .headless_runtime((800.0, 600.0), Env::new(false, 1.0));
    runtime.frame(0.0);

    runtime.state.github.submit_create_repo();
    wait_until(&mut runtime.state.github, |h| {
        h.create_repo_dialog.is_none()
    });
    let created = fake.created_repos();
    assert_eq!(created.len(), 1);
    assert_eq!(created[0].name, "secret-notes");
    assert!(created[0].private, "NewRepo must carry private=true");
}

#[test]
fn github_manager_plugin_toggle_gates_menu_and_auto_closes_dialog() {
    struct Harness {
        github: GitHubHostState,
    }
    let fake = Arc::new(FakeGitHubService::new().signed_in_as(User {
        id: 7,
        login: "octo-cat".to_owned(),
        name: None,
    }));
    let mut github = GitHubHostState::new(fake);
    github.menu_open = true;
    let temp = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();

    // Disabled by default: opening manager emits warning and refuses to open.
    github.open_manager(ManagerLaunchContext::for_test(
        temp.path().to_path_buf(),
        cache.path().to_path_buf(),
    ));
    assert!(!github.has_dialog());
    assert!(
        github
            .take_notices()
            .iter()
            .any(|n| n.kind == GitHubNoticeKind::Warning)
    );

    // Render account menu while disabled vs enabled.
    github.menu_open = true;
    let mut runtime = App::new(AppSpec::new(
        "gh-mgr-gate",
        (960.0, 640.0),
        || unreachable!(),
        |state: &Harness, _cx| {
            let theme = WorkbenchTheme::new(true);
            let mut overlays = Vec::new();
            let btn = state
                .github
                .activity_button_view(theme, &mut overlays, |s: &mut Harness| &mut s.github);
            state
                .github
                .overlays_view(theme, &mut overlays, |s: &mut Harness| &mut s.github);
            let mut root = col().w_full().h_full().child(btn);
            for overlay in overlays {
                root = root.child(overlay);
            }
            root
        },
    ))
    .init(move || Harness { github })
    .args(Vec::<String>::new())
    .headless_runtime((960.0, 640.0), Env::new(true, 1.0));

    runtime.frame(0.0);
    runtime.frame(1.0 / 60.0);
    assert!(
        !crate::test_support::has_live_key(&runtime, "github-menu-open-manager"),
        "menu item must be hidden when github_manager plugin is disabled"
    );
    assert!(
        crate::test_support::has_live_key(&runtime, "github-menu-create-repo"),
        "account menu itself must be open"
    );

    runtime.state.github.set_github_manager_enabled(true);
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);
    assert!(
        crate::test_support::has_live_key(&runtime, "github-menu-open-manager"),
        "menu item must appear when github_manager plugin is enabled"
    );

    // Open manager, verify has_dialog(), then disable plugin -> must auto-close.
    runtime
        .state
        .github
        .open_manager(ManagerLaunchContext::for_test(
            temp.path().to_path_buf(),
            cache.path().to_path_buf(),
        ));
    assert!(runtime.state.github.has_dialog());
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);
    assert!(crate::test_support::has_live_key(&runtime, "gh-mgr-tabs"));
    assert!(crate::test_support::has_live_key(&runtime, "gh-mgr-close"));

    runtime.state.github.set_github_manager_enabled(false);
    assert!(
        !runtime.state.github.has_dialog(),
        "disabling github_manager plugin must auto-close open manager dialog"
    );
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);
    assert!(!crate::test_support::has_live_key(&runtime, "gh-mgr-tabs"));
}

#[test]
fn github_manager_renders_every_tab_and_sync_panel_across_workspaces() {
    use pica_github::{
        BranchSummary, FileContent, Pages, PagesSource, RepoTree, TreeEntry, TreeEntryKind,
    };

    let ws_a = tempfile::tempdir().unwrap();
    let ws_b = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();

    // Initialize ws_a as a real local Git repo with an initial commit.
    let cancel = CancelToken::new();
    let repo_a = GitRepo::init(ws_a.path(), &cancel).unwrap();
    std::fs::write(ws_a.path().join("README.md"), "# Workspace A\n").unwrap();
    repo_a
        .stage_and_commit(None, "Initial commit", &cancel)
        .unwrap();

    let fake = Arc::new(
        FakeGitHubService::new()
            .signed_in_as(User {
                id: 1,
                login: "octo-cat".to_owned(),
                name: Some("Octo".to_owned()),
            })
            .with_repos(vec![
                Repo {
                    owner: "octo-cat".to_owned(),
                    name: "docs".to_owned(),
                    clone_url: "https://github.com/octo-cat/docs.git".to_owned(),
                    html_url: "https://github.com/octo-cat/docs".to_owned(),
                    default_branch: Some("main".to_owned()),
                    private: false,
                },
                Repo {
                    owner: "octo-cat".to_owned(),
                    name: "private-vault".to_owned(),
                    clone_url: "https://github.com/octo-cat/private-vault.git".to_owned(),
                    html_url: "https://github.com/octo-cat/private-vault".to_owned(),
                    default_branch: Some("main".to_owned()),
                    private: true,
                },
            ])
            .with_repo_pages(Some(Pages {
                html_url: "https://octo-cat.github.io/docs/".to_owned(),
                source: PagesSource {
                    branch: "gh-pages".to_owned(),
                    path: "/".to_owned(),
                },
            }))
            .with_branches(vec![BranchSummary {
                name: "main".to_owned(),
                commit_sha: "abc1234".to_owned(),
                protected: false,
            }])
            .with_tree(RepoTree {
                sha: "tree123".to_owned(),
                truncated: false,
                entries: vec![TreeEntry {
                    path: "notes/hello.md".to_owned(),
                    kind: TreeEntryKind::Blob,
                    sha: "blob111".to_owned(),
                    size: Some(12),
                }],
            })
            .with_file_content(FileContent {
                path: "notes/hello.md".to_owned(),
                sha: "blob111".to_owned(),
                size: 12,
                bytes: b"# Hello\n".to_vec(),
            }),
    );

    let mut github = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    github.set_github_manager_enabled(true);
    github.open_manager(ManagerLaunchContext {
        active_workspace: Some(ws_a.path().to_path_buf()),
        known_workspaces: vec![ws_a.path().to_path_buf(), ws_b.path().to_path_buf()],
        push_command: PushCommand::Push,
        site_publishing_enabled: true,
        cache_dir: cache.path().to_path_buf(),
        overview: OverviewBuilder::new(|_, _, _| Ok(Vec::new())),
    });

    wait_until(&mut github, |h| {
        h.manager.repos_loaded && h.manager.is_git_repo == Some(true)
    });
    assert_eq!(github.manager.repos.len(), 2);
    assert!(github.manager.git_status.is_some());
    assert!(!github.manager.git_log.is_empty());

    // Open a remote file, edit & save it, and download it to ws_a.
    github.manager.open_remote_file(
        "notes/hello.md".to_owned(),
        Arc::clone(&fake) as Arc<dyn GitHubService>,
    );
    wait_until(&mut github, |h| h.manager.loaded_file.is_some());
    github.manager.file_editor = rune::TextEdit::new("# Updated\n");
    github
        .manager
        .save_remote_file(Arc::clone(&fake) as Arc<dyn GitHubService>);
    wait_until(&mut github, |h| {
        !h.manager.busy && fake.upserts_count() == 1
    });

    github.manager.download_loaded_file();
    wait_until(&mut github, |h| !h.manager.busy);
    assert!(ws_a.path().join("notes/hello.md").is_file());

    // Switch local target to ws_b (not a Git repo) to verify multi-workspace switching.
    github
        .manager
        .select_local_target(ws_b.path().to_path_buf());
    wait_until(&mut github, |h| h.manager.is_git_repo == Some(false));

    // Switch back to ws_a and render every tab headlessly without panicking.
    github
        .manager
        .select_local_target(ws_a.path().to_path_buf());
    wait_until(&mut github, |h| h.manager.is_git_repo == Some(true));

    struct Harness {
        github: GitHubHostState,
    }
    let mut runtime = App::new(AppSpec::new(
        "gh-mgr-all-tabs",
        (1080.0, 760.0),
        || unreachable!(),
        |state: &Harness, _cx| {
            let theme = WorkbenchTheme::new(true);
            let mut overlays = Vec::new();
            state
                .github
                .overlays_view(theme, &mut overlays, |s: &mut Harness| &mut s.github);
            let mut root = col().w_full().h_full();
            for overlay in overlays {
                root = root.child(overlay);
            }
            root
        },
    ))
    .init(move || Harness { github })
    .args(Vec::<String>::new())
    .headless_runtime((1080.0, 760.0), Env::new(true, 1.0));

    for (tab, expected_key) in [
        (ManagerTab::Sites, "gh-mgr-sites-republish"),
        (ManagerTab::Files, "gh-mgr-file-search"),
        (ManagerTab::Sync, "gh-mgr-sync-more-button"),
    ] {
        let svc = Arc::clone(&runtime.state.github.service);
        runtime.state.github.manager.select_tab(tab, svc);
        assert_eq!(runtime.state.github.manager.tab(), tab);
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        assert!(
            crate::test_support::has_live_key(&runtime, "gh-mgr-tabs"),
            "dialog shell must remain mounted on tab {tab:?}"
        );
        assert!(
            crate::test_support::has_live_key(&runtime, expected_key),
            "expected key {expected_key} on tab {tab:?}"
        );
    }

    // Rare actions stay out of the way until their panel is opened.
    for (panel, expected_key) in [
        (SyncPanel::Branches, "gh-mgr-new-branch-input"),
        (SyncPanel::History, "gh-mgr-history"),
        (SyncPanel::Overwrite, "gh-mgr-overwrite-pending"),
    ] {
        assert!(!crate::test_support::has_live_key(&runtime, expected_key));
        runtime.state.github.manager.sync_panel = panel;
        runtime.invalidate();
        runtime.frame(1.0 / 60.0);
        assert!(
            crate::test_support::has_live_key(&runtime, expected_key),
            "expected key {expected_key} on panel {panel:?}"
        );
    }
}

fn manager_with_repo(files: &[(&str, &str)]) -> (tempfile::TempDir, GitHubHostState) {
    let ws = tempfile::tempdir().unwrap();
    let cancel = CancelToken::new();
    let repo = GitRepo::init(ws.path(), &cancel).unwrap();
    std::fs::write(ws.path().join("起点.md"), "# 起点\n").unwrap();
    repo.stage_and_commit(None, "Initial commit", &cancel)
        .unwrap();
    for (path, body) in files {
        std::fs::write(ws.path().join(path), body).unwrap();
    }
    let mut github = GitHubHostState::new(Arc::new(FakeGitHubService::new()));
    github.set_github_manager_enabled(true);
    github.open_manager(ManagerLaunchContext::for_test(
        ws.path().to_path_buf(),
        ws.path().join(".git/cache"),
    ));
    wait_until(&mut github, |h| h.manager.git_status.is_some());
    (ws, github)
}

#[test]
fn sync_commits_only_checked_files_with_a_default_message() {
    let (_ws, mut github) = manager_with_repo(&[("甲.md", "a\r\n"), ("乙😀.md", "b\n")]);
    assert_eq!(github.manager.tab(), ManagerTab::Sync);
    assert_eq!(
        github.manager.sync_primary(),
        SyncPrimary::Commit { push: false },
        "without a remote there is nothing to push to"
    );
    github.manager.toggle_included("乙😀.md");
    let svc = Arc::clone(&github.service);
    github.manager.run_sync_primary(svc);
    wait_until(&mut github, |h| {
        !h.manager.busy && h.manager.git_log.len() == 2
    });
    let left: Vec<_> = github
        .manager
        .git_status
        .iter()
        .flat_map(|s| s.files.iter().map(|f| f.path.clone()))
        .collect();
    assert_eq!(left, ["乙😀.md"]);
    assert!(github.manager.git_log[0].summary.contains('1'));
    assert_eq!(
        github.manager.sync_primary(),
        SyncPrimary::NoRemote,
        "an unchecked file is not offered for commit"
    );
}

#[test]
fn sync_names_the_repository_and_hides_files_that_are_no_notes() {
    let (ws, mut github) = manager_with_repo(&[("甲 😀.md", "a\r\n"), (".DS_Store", "x")]);
    std::fs::create_dir_all(ws.path().join(".pica-publish")).unwrap();
    std::fs::write(ws.path().join(".pica-publish/state.json"), "{}").unwrap();
    let cancel = CancelToken::new();
    let repo = GitRepo::discover(&pica_git::GitConfig::system(), ws.path(), &cancel)
        .unwrap()
        .unwrap();
    repo.add_origin("https://github.com/octo-cat/notes.git", &cancel)
        .unwrap();
    std::fs::remove_file(ws.path().join("起点.md")).unwrap();

    let plain = tempfile::tempdir().unwrap();
    let mut context =
        ManagerLaunchContext::for_test(ws.path().to_path_buf(), ws.path().join(".git/cache"));
    context.known_workspaces.push(plain.path().to_path_buf());
    github.open_manager(context);
    wait_until(&mut github, |h| {
        h.manager.folder_repos.len() == 2
            && h.manager
                .git_status
                .as_ref()
                .is_some_and(|s| s.remote_name.is_some())
    });
    let mgr = &github.manager;
    let repo_of = |path: &std::path::Path| mgr.folder_repos[path].as_deref();
    assert_eq!(repo_of(ws.path()), Some("octo-cat/notes"));
    assert_eq!(repo_of(plain.path()), None);
    let mut listed: Vec<_> = mgr
        .git_status
        .iter()
        .flat_map(|s| s.files.iter().map(|f| f.path.as_str()))
        .collect();
    listed.sort_unstable();
    let mut expected = ["甲 😀.md", "起点.md"];
    expected.sort_unstable();
    assert_eq!(listed, expected);
}

#[test]
fn buttons_beside_text_fields_stay_inside_the_dialog() {
    struct Harness {
        github: GitHubHostState,
    }
    let (_ws, github) = manager_with_repo(&[(
        "很长的名字很长的名字很长的名字很长的名字很长的名字.md",
        "a\n",
    )]);
    let mut runtime = App::new(AppSpec::new(
        "gh-mgr-bounds",
        (1080.0, 760.0),
        || unreachable!(),
        |state: &Harness, _cx| {
            let mut overlays = Vec::new();
            state.github.overlays_view(
                WorkbenchTheme::new(false),
                &mut overlays,
                |s: &mut Harness| &mut s.github,
            );
            overlays
                .into_iter()
                .fold(col().w_full().h_full(), |root, overlay| root.child(overlay))
        },
    ))
    .init(move || Harness { github })
    .args(Vec::<String>::new())
    .headless_runtime((1080.0, 760.0), Env::new(false, 1.0));
    runtime.state.github.account = AccountState::SignedIn(pica_github::User {
        id: 1,
        login: "octo-cat".to_owned(),
        name: None,
    });
    for (panel, key) in [
        (Some(SyncPanel::Changes), "gh-mgr-sync-primary"),
        (Some(SyncPanel::Branches), "gh-mgr-create-branch-btn"),
        (None, "gh-mgr-look-apply"),
    ] {
        let mgr = &mut runtime.state.github.manager;
        match panel {
            Some(panel) => mgr.sync_panel = panel,
            None => {
                mgr.seed_sites();
                mgr.new_theme();
            }
        }
        runtime.invalidate();
        for _ in 0..60 {
            runtime.frame(1.0 / 60.0);
        }
        let button = crate::test_support::live_element(&runtime, key).rect;
        let close = crate::test_support::live_element(&runtime, "gh-mgr-close").rect;
        assert!(
            button[2] > 20.0 && button[0] + button[2] <= close[0] + close[2] + 1.0,
            "{key} {button:?} must end within the dialog content, like {close:?}"
        );
    }

    // A long repository name gives way; the controls after it stay reachable.
    let svc = Arc::clone(&runtime.state.github.service);
    {
        let mgr = &mut runtime.state.github.manager;
        mgr.select_tab(ManagerTab::Sync, Arc::clone(&svc));
        mgr.sync_panel = SyncPanel::Changes;
        let branch = mgr.git_branches[0].clone();
        mgr.git_branches.push(pica_git::BranchInfo {
            name: "草稿".to_owned(),
            is_current: false,
            ..branch
        });
        mgr.git_status.as_mut().unwrap().remote_url = Some(format!(
            "https://github.com/octo-cat/{}.git",
            "long-name-".repeat(9)
        ));
    }
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);
    let rect = |key: &str| crate::test_support::live_element(&runtime, key).rect;
    let (repo, more) = (
        rect("gh-mgr-sync-destination"),
        rect("gh-mgr-sync-more-button"),
    );
    let close = rect("gh-mgr-close");
    assert!(
        repo[2] > 80.0 && repo[0] + repo[2] <= more[0],
        "{repo:?} {more:?}"
    );
    assert!(
        more[0] + more[2] <= close[0] + close[2] + 1.0,
        "{more:?} {close:?}"
    );
    let mgr = &mut runtime.state.github.manager;
    mgr.select_tab(ManagerTab::Sites, svc);

    // A preview is a file on this computer, which `Tx::open_url` refuses.
    let page = std::path::PathBuf::from("/tmp/预览 😀/index.html");
    runtime.state.github.manager.look.preview = Some(page);
    runtime.invalidate();
    runtime.frame(1.0 / 60.0);
    runtime.click("gh-mgr-look-open-preview");
    runtime.frame(1.0 / 60.0);
    let requests = runtime.take_path_requests();
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(format!("{requests:?}").contains("index.html"));
    assert!(runtime.state.github.take_notices().is_empty());
}

#[test]
fn sync_offers_one_next_step_for_each_status() {
    use pica_git::{BranchInfo, FileChange, FileChangeKind};

    let (_ws, mut github) = manager_with_repo(&[]);
    let mgr = &mut github.manager;
    assert_eq!(mgr.sync_primary(), SyncPrimary::NoRemote);

    let branch = |name: &str, is_remote: bool, commit: &str| BranchInfo {
        name: name.to_owned(),
        is_current: !is_remote,
        is_remote,
        upstream: None,
        commit_short: commit.to_owned(),
    };
    fn status(mgr: &mut GitHubManagerState) -> &mut pica_git::WorkspaceGitStatus {
        mgr.git_status.as_mut().unwrap()
    }
    status(mgr).branch = Some("main".to_owned());
    status(mgr).remote_name = Some("origin".to_owned());
    // No upstream: compare with the remote-tracking branch instead.
    mgr.git_branches = vec![branch("main", false, "aaa")];
    assert_eq!(mgr.sync_primary(), SyncPrimary::Push);
    mgr.git_branches.push(branch("origin/main", true, "aaa"));
    assert_eq!(mgr.sync_primary(), SyncPrimary::UpToDate);

    status(mgr).upstream = Some("origin/main".to_owned());
    status(mgr).ahead = 1;
    assert_eq!(mgr.sync_primary(), SyncPrimary::Push);
    status(mgr).behind = 2;
    assert_eq!(mgr.sync_primary(), SyncPrimary::Pull);
    status(mgr).files = vec![FileChange {
        path: "a.md".to_owned(),
        orig_path: None,
        staged: None,
        unstaged: Some(FileChangeKind::Modified),
        conflicted: false,
    }];
    assert_eq!(mgr.sync_primary(), SyncPrimary::Commit { push: false });
    status(mgr).behind = 0;
    assert_eq!(mgr.sync_primary(), SyncPrimary::Commit { push: true });
    // Committing now would save conflict markers into the notes.
    status(mgr).has_conflicts = true;
    assert_eq!(mgr.sync_primary(), SyncPrimary::ResolveConflicts);
    status(mgr).has_conflicts = false;
    status(mgr).branch = None;
    assert_eq!(mgr.sync_primary(), SyncPrimary::NoBranch);
}

#[test]
fn unsaved_remote_draft_survives_navigation_until_discarded() {
    use pica_github::{BranchSummary, FileContent};

    let repo = |name: &str| Repo {
        owner: "octo-cat".to_owned(),
        name: name.to_owned(),
        clone_url: format!("https://github.com/octo-cat/{name}.git"),
        html_url: format!("https://github.com/octo-cat/{name}"),
        default_branch: Some("main".to_owned()),
        private: false,
    };
    let fake: Arc<dyn GitHubService> = Arc::new(
        FakeGitHubService::new()
            .signed_in_as(User {
                id: 1,
                login: "octo-cat".to_owned(),
                name: None,
            })
            .with_repos(vec![repo("one"), repo("two")])
            .with_branches(vec![BranchSummary {
                name: "main".to_owned(),
                commit_sha: "abc1234".to_owned(),
                protected: false,
            }])
            .with_file_content(FileContent {
                path: "a.md".to_owned(),
                sha: "blob".to_owned(),
                size: 4,
                bytes: b"a\r\n".to_vec(),
            }),
    );
    let ws = tempfile::tempdir().unwrap();
    let mut github = GitHubHostState::new(Arc::clone(&fake));
    github.set_github_manager_enabled(true);
    github.open_manager(ManagerLaunchContext::for_test(
        ws.path().to_path_buf(),
        ws.path().join("cache"),
    ));
    wait_until(&mut github, |h| h.manager.repos_loaded);
    github
        .manager
        .open_remote_file("a.md".to_owned(), Arc::clone(&fake));
    wait_until(&mut github, |h| h.manager.loaded_file.is_some());
    assert!(!github.manager.draft_dirty(), "loading is not an edit");

    github.manager.file_editor = rune::TextEdit::new("草稿 😀");
    assert!(github.manager.draft_dirty());
    github.manager.select_repo(1, Arc::clone(&fake));
    assert_eq!(github.manager.selected_repo, Some(0));
    assert_eq!(github.manager.file_editor.text.to_string(), "草稿 😀");
    assert!(matches!(
        github.manager.confirm,
        Some(manager::PendingConfirm::DiscardDraft(_))
    ));

    // Escape answers "no": the draft and the manager both stay.
    github.manager.dismiss();
    assert!(github.manager.confirm.is_none() && github.manager.is_open());
    assert!(github.manager.draft_dirty());

    // A re-ordered repository list must not redirect the draft to another one.
    github.manager.repos.swap(0, 1);
    github.manager.selected_repo = Some(1);
    github.manager.on_repository_created(Arc::clone(&fake));
    wait_until(&mut github, |h| {
        h.manager.repos.first().is_some_and(|r| r.name == "one")
    });
    assert_eq!(github.manager.selected_repo, Some(0));

    github.manager.select_repo(1, Arc::clone(&fake));
    github.manager.confirm_pending(Arc::clone(&fake));
    assert_eq!(github.manager.selected_repo, Some(1));
    assert!(!github.manager.draft_dirty());
}

#[test]
fn download_asks_before_replacing_a_local_file() {
    let (ws, mut github) = manager_with_repo(&[]);
    github.manager.loaded_file = Some(pica_github::FileContent {
        path: "起点.md".to_owned(),
        sha: "blob".to_owned(),
        size: 6,
        bytes: "远端".into(),
    });
    let local = ws.path().join("起点.md");
    github.manager.request_download();
    assert!(!github.manager.busy);
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "# 起点\n");
    let svc = Arc::clone(&github.service);
    github.manager.confirm_pending(svc);
    wait_until(&mut github, |h| !h.manager.busy);
    assert_eq!(std::fs::read_to_string(&local).unwrap(), "远端");
}

#[test]
fn github_manager_overwrite_guards_enforce_artifact_refusal_and_branch_confirmation() {
    use pica_git::{OverwriteDirection, OverwritePreview};

    let fake = Arc::new(FakeGitHubService::new());
    let mut host = GitHubHostState::new(Arc::clone(&fake) as Arc<dyn GitHubService>);
    host.set_github_manager_enabled(true);

    // 1. RemoteToLocal on an artifact branch MUST be refused.
    host.manager.overwrite_preview = Some(OverwritePreview {
        direction: OverwriteDirection::RemoteToLocal,
        remote: "origin".to_owned(),
        branch: "gh-pages".to_owned(),
        local_sha: Some("1111111".to_owned()),
        remote_sha: Some("2222222".to_owned()),
        affected_files: vec!["index.html".to_owned()],
        discarded_commits: Vec::new(),
        is_artifact_branch: true,
    });
    assert!(
        !host.manager.can_execute_overwrite(),
        "artifact branch overwrite must be disabled"
    );
    host.manager
        .execute_overwrite(Arc::clone(&fake) as Arc<dyn GitHubService>);
    assert!(
        !host.manager.busy,
        "artifact branch overwrite must not start background task"
    );
    assert!(matches!(
        host.manager.banner,
        Some(manager::ManagerBanner::Error(_))
    ));
    assert!(host.poll(1.0, None));
    assert!(host.manager.banner.is_none());
    let notices = host.take_notices();
    assert!(
        notices
            .iter()
            .any(|n| n.kind == crate::status_chrome::ToastSeverity::Error),
        "expected ManagerBanner::Error drained into Error toast, got {notices:?}"
    );

    // 2. RemoteToLocal on a normal branch is allowed.
    host.manager.overwrite_preview = Some(OverwritePreview {
        direction: OverwriteDirection::RemoteToLocal,
        remote: "origin".to_owned(),
        branch: "main".to_owned(),
        local_sha: Some("1111111".to_owned()),
        remote_sha: Some("2222222".to_owned()),
        affected_files: vec!["note.md".to_owned()],
        discarded_commits: Vec::new(),
        is_artifact_branch: false,
    });
    assert!(host.manager.can_execute_overwrite());

    // 3. LocalToRemote requires typing the exact target branch name.
    host.manager.overwrite_preview = Some(OverwritePreview {
        direction: OverwriteDirection::LocalToRemote,
        remote: "origin".to_owned(),
        branch: "release".to_owned(),
        local_sha: Some("1111111".to_owned()),
        remote_sha: Some("2222222".to_owned()),
        affected_files: vec!["note.md".to_owned()],
        discarded_commits: Vec::new(),
        is_artifact_branch: false,
    });
    assert!(!host.manager.can_execute_overwrite());
    host.manager.overwrite_confirm_branch = rune::TextEdit::new("main");
    assert!(!host.manager.can_execute_overwrite());
    host.manager.overwrite_confirm_branch = rune::TextEdit::new("release");
    assert!(host.manager.can_execute_overwrite());
}

// ---------------------------------------------------------------------------
// Deterministic FakeGitHubService for unit & integration tests (zero network)
// ---------------------------------------------------------------------------

pub(crate) mod fake {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use pica_git::HttpsAuth;
    use pica_github::{
        BranchSummary, FileCommitResult, FileContent, NewRepo, Pages, PagesSource, Repo, RepoTree,
        User,
    };
    use pica_workspace::ScanCancel;

    use super::{
        AccountError, DocsRepository, GitHubService, SavedSignIn, SignInCode, lock_or_recover,
    };

    /// Synchronisation gate used by [`PollScript::WaitUntilReleased`].
    pub(crate) type PollGate = Arc<(Mutex<Option<Result<User, AccountError>>>, Condvar)>;

    /// Controls when [`FakeGitHubService::poll_device_flow`] completes.
    #[derive(Clone)]
    pub(crate) enum PollScript {
        Immediate(Result<User, AccountError>),
        WaitUntilReleased(PollGate),
    }

    /// Deterministic in-memory GitHub fake — performs zero network I/O.
    pub(crate) struct FakeGitHubService {
        state: Mutex<FakeState>,
        gen_seq: AtomicU64,
        persist_warning: AtomicBool,
    }

    struct FakeState {
        current: Option<User>,
        persistent: Option<bool>,
        restore_result: Option<Result<Option<User>, AccountError>>,
        start_result: Result<SignInCode, AccountError>,
        poll_script: PollScript,
        sign_out_result: Result<(), AccountError>,
        create_repo_result: Option<Result<Repo, AccountError>>,
        docs_repo: Result<DocsRepository, AccountError>,
        create_docs_result: Option<Result<Repo, AccountError>>,
        pages_address: Result<Option<String>, AccountError>,
        ensure_pages_result: Result<String, AccountError>,
        git_auth_result: Result<Option<HttpsAuth>, AccountError>,
        created_repos: Vec<NewRepo>,
        ensure_pages_calls: usize,
        repos: Vec<Repo>,
        repo_pages: Option<Pages>,
        branches: Vec<BranchSummary>,
        tree: Option<RepoTree>,
        file_content: Option<FileContent>,
        upserts_count: usize,
    }

    impl Default for FakeGitHubService {
        fn default() -> Self {
            Self::new()
        }
    }

    impl FakeGitHubService {
        #[must_use]
        pub(crate) fn new() -> Self {
            Self {
                state: Mutex::new(FakeState {
                    current: None,
                    persistent: Some(true),
                    restore_result: None,
                    start_result: Ok(SignInCode {
                        user_code: "WDJB-MJHT".to_owned(),
                        verification_uri: "https://github.com/login/device".to_owned(),
                        expires_in: Duration::from_secs(900),
                    }),
                    poll_script: PollScript::Immediate(Ok(User {
                        id: 42,
                        login: "octo-cat".to_owned(),
                        name: Some("Octo 猫".to_owned()),
                    })),
                    sign_out_result: Ok(()),
                    create_repo_result: None,
                    docs_repo: Ok(DocsRepository::Absent {
                        owner: "octo-cat".to_owned(),
                    }),
                    create_docs_result: None,
                    pages_address: Ok(None),
                    ensure_pages_result: Ok("https://octo-cat.github.io/docs/".to_owned()),
                    git_auth_result: Ok(None),
                    created_repos: Vec::new(),
                    ensure_pages_calls: 0,
                    repos: Vec::new(),
                    repo_pages: None,
                    branches: Vec::new(),
                    tree: None,
                    file_content: None,
                    upserts_count: 0,
                }),
                gen_seq: AtomicU64::new(1),
                persist_warning: AtomicBool::new(false),
            }
        }

        #[must_use]
        pub(crate) fn signed_in_as(self, user: User) -> Self {
            lock_or_recover(&self.state).current = Some(user);
            self
        }

        #[must_use]
        pub(crate) fn with_persistent(self, persistent: Option<bool>) -> Self {
            lock_or_recover(&self.state).persistent = persistent;
            self
        }

        #[must_use]
        pub(crate) fn with_poll_script(self, script: PollScript) -> Self {
            lock_or_recover(&self.state).poll_script = script;
            self
        }

        #[must_use]
        pub(crate) fn with_ensure_pages_result(self, res: Result<String, AccountError>) -> Self {
            lock_or_recover(&self.state).ensure_pages_result = res;
            self
        }

        #[must_use]
        pub(crate) fn with_git_auth_result(
            self,
            res: Result<Option<HttpsAuth>, AccountError>,
        ) -> Self {
            lock_or_recover(&self.state).git_auth_result = res;
            self
        }

        pub(crate) fn set_ensure_pages_result(&self, res: Result<String, AccountError>) {
            lock_or_recover(&self.state).ensure_pages_result = res;
        }

        #[must_use]
        pub(crate) fn created_repos(&self) -> Vec<NewRepo> {
            lock_or_recover(&self.state).created_repos.clone()
        }

        #[must_use]
        pub(crate) fn ensure_pages_calls(&self) -> usize {
            lock_or_recover(&self.state).ensure_pages_calls
        }

        #[must_use]
        pub(crate) fn with_repos(self, repos: Vec<Repo>) -> Self {
            lock_or_recover(&self.state).repos = repos;
            self
        }

        #[must_use]
        pub(crate) fn with_repo_pages(self, pages: Option<Pages>) -> Self {
            lock_or_recover(&self.state).repo_pages = pages;
            self
        }

        #[must_use]
        pub(crate) fn with_branches(self, branches: Vec<BranchSummary>) -> Self {
            lock_or_recover(&self.state).branches = branches;
            self
        }

        #[must_use]
        pub(crate) fn with_tree(self, tree: RepoTree) -> Self {
            lock_or_recover(&self.state).tree = Some(tree);
            self
        }

        #[must_use]
        pub(crate) fn with_file_content(self, file: FileContent) -> Self {
            lock_or_recover(&self.state).file_content = Some(file);
            self
        }

        #[must_use]
        pub(crate) fn upserts_count(&self) -> usize {
            lock_or_recover(&self.state).upserts_count
        }
    }

    impl GitHubService for FakeGitHubService {
        fn current(&self) -> Option<User> {
            lock_or_recover(&self.state).current.clone()
        }

        fn restore(&self) -> Result<Option<User>, AccountError> {
            let st = lock_or_recover(&self.state);
            match &st.restore_result {
                Some(res) => res.clone(),
                None => Ok(st.current.clone()),
            }
        }

        fn start_device_flow(&self) -> Result<SignInCode, AccountError> {
            lock_or_recover(&self.state).start_result.clone()
        }

        fn poll_device_flow(&self, cancel: Arc<AtomicBool>) -> Result<SavedSignIn, AccountError> {
            let script = lock_or_recover(&self.state).poll_script.clone();
            let outcome = match script {
                PollScript::Immediate(res) => {
                    if cancel.load(Ordering::SeqCst) {
                        Err(AccountError::Cancelled)
                    } else {
                        res
                    }
                }
                PollScript::WaitUntilReleased(gate) => {
                    let (lock, cv) = &*gate;
                    let mut guard = lock_or_recover(lock);
                    while guard.is_none() {
                        if cancel.load(Ordering::SeqCst) {
                            return Err(AccountError::Cancelled);
                        }
                        let (next, _) = cv
                            .wait_timeout(guard, Duration::from_millis(10))
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        guard = next;
                    }
                    guard.clone().unwrap_or(Err(AccountError::Cancelled))
                }
            };
            let user = outcome?;
            let generation = self.gen_seq.fetch_add(1, Ordering::SeqCst);
            lock_or_recover(&self.state).current = Some(user.clone());
            Ok(SavedSignIn { user, generation })
        }

        fn undo_sign_in(&self, _saved: &SavedSignIn) -> Result<(), AccountError> {
            let mut st = lock_or_recover(&self.state);
            st.current = None;
            Ok(())
        }

        fn sign_out(&self) -> Result<(), AccountError> {
            let mut st = lock_or_recover(&self.state);
            let res = st.sign_out_result.clone();
            if res.is_ok() {
                st.current = None;
            }
            res
        }

        fn persistent(&self) -> Option<bool> {
            lock_or_recover(&self.state).persistent
        }

        fn take_persist_warning(&self) -> bool {
            self.persist_warning.swap(false, Ordering::SeqCst)
        }

        fn create_repo(&self, request: &NewRepo) -> Result<Repo, AccountError> {
            let mut st = lock_or_recover(&self.state);
            st.created_repos.push(request.clone());
            if let Some(res) = &st.create_repo_result {
                return res.clone();
            }
            let owner = st
                .current
                .as_ref()
                .map_or_else(|| "octo-cat".to_owned(), |u| u.login.clone());
            Ok(Repo {
                owner: owner.clone(),
                name: request.name.clone(),
                clone_url: format!("https://github.com/{owner}/{}.git", request.name),
                html_url: format!("https://github.com/{owner}/{}", request.name),
                default_branch: None,
                private: request.private,
            })
        }

        fn find_docs_repo(&self) -> Result<DocsRepository, AccountError> {
            lock_or_recover(&self.state).docs_repo.clone()
        }

        fn create_docs_repo(&self) -> Result<Repo, AccountError> {
            let mut st = lock_or_recover(&self.state);
            if let Some(res) = &st.create_docs_result {
                return res.clone();
            }
            let owner = st
                .current
                .as_ref()
                .map_or_else(|| "octo-cat".to_owned(), |u| u.login.clone());
            let repo = Repo {
                owner: owner.clone(),
                name: "docs".to_owned(),
                clone_url: format!("https://github.com/{owner}/docs.git"),
                html_url: format!("https://github.com/{owner}/docs"),
                default_branch: None,
                private: false,
            };
            st.docs_repo = Ok(DocsRepository::Present(repo.clone()));
            Ok(repo)
        }

        fn pages_address(&self, _repo: &Repo) -> Result<Option<String>, AccountError> {
            lock_or_recover(&self.state).pages_address.clone()
        }

        fn ensure_pages(&self, _repo: &Repo, cancel: &ScanCancel) -> Result<String, AccountError> {
            if cancel.is_cancelled() {
                return Err(AccountError::Cancelled);
            }
            let mut st = lock_or_recover(&self.state);
            st.ensure_pages_calls += 1;
            st.ensure_pages_result.clone()
        }

        fn git_auth(&self) -> Result<Option<HttpsAuth>, AccountError> {
            let st = lock_or_recover(&self.state);
            match &st.git_auth_result {
                Ok(Some(auth)) => Ok(Some(HttpsAuth {
                    username: auth.username.clone(),
                    password: auth.password.clone(),
                    askpass: auth.askpass.clone(),
                })),
                Ok(None) => Ok(None),
                Err(err) => Err(err.clone()),
            }
        }

        fn list_repos(&self) -> Result<Vec<Repo>, AccountError> {
            Ok(lock_or_recover(&self.state).repos.clone())
        }

        fn repo_pages(&self, _owner: &str, _name: &str) -> Result<Option<Pages>, AccountError> {
            Ok(lock_or_recover(&self.state).repo_pages.clone())
        }

        fn enable_repo_pages(
            &self,
            owner: &str,
            name: &str,
            source: &PagesSource,
        ) -> Result<Pages, AccountError> {
            let pages = Pages {
                html_url: format!("https://{owner}.github.io/{name}/"),
                source: source.clone(),
            };
            lock_or_recover(&self.state).repo_pages = Some(pages.clone());
            Ok(pages)
        }

        fn disable_pages(&self, _owner: &str, _name: &str) -> Result<(), AccountError> {
            lock_or_recover(&self.state).repo_pages = None;
            Ok(())
        }

        fn list_branches(
            &self,
            _owner: &str,
            _name: &str,
        ) -> Result<Vec<BranchSummary>, AccountError> {
            Ok(lock_or_recover(&self.state).branches.clone())
        }

        fn list_tree(
            &self,
            _owner: &str,
            _name: &str,
            _git_ref: &str,
        ) -> Result<RepoTree, AccountError> {
            Ok(lock_or_recover(&self.state)
                .tree
                .clone()
                .unwrap_or(RepoTree {
                    sha: String::new(),
                    truncated: false,
                    entries: Vec::new(),
                }))
        }

        fn get_file_content(
            &self,
            _owner: &str,
            _name: &str,
            _path: &str,
            _git_ref: Option<&str>,
        ) -> Result<FileContent, AccountError> {
            lock_or_recover(&self.state)
                .file_content
                .clone()
                .ok_or_else(|| AccountError::Other("not found".to_owned()))
        }

        fn upsert_file(
            &self,
            _owner: &str,
            _name: &str,
            path: &str,
            _branch: &str,
            content: &[u8],
            _message: &str,
            _expected_sha: Option<&str>,
        ) -> Result<FileCommitResult, AccountError> {
            let mut st = lock_or_recover(&self.state);
            st.upserts_count += 1;
            let new_sha = format!("sha-{}", st.upserts_count);
            st.file_content = Some(FileContent {
                path: path.to_owned(),
                sha: new_sha.clone(),
                size: content.len() as u64,
                bytes: content.to_vec(),
            });
            Ok(FileCommitResult {
                path: path.to_owned(),
                content_sha: Some(new_sha),
                commit_sha: "commit-1".to_owned(),
            })
        }

        fn delete_file(
            &self,
            _owner: &str,
            _name: &str,
            path: &str,
            _branch: &str,
            _message: &str,
            _expected_sha: &str,
        ) -> Result<FileCommitResult, AccountError> {
            let mut st = lock_or_recover(&self.state);
            st.file_content = None;
            Ok(FileCommitResult {
                path: path.to_owned(),
                content_sha: None,
                commit_sha: "commit-del".to_owned(),
            })
        }
    }
}
