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

// ---------------------------------------------------------------------------
// Deterministic FakeGitHubService for unit & integration tests (zero network)
// ---------------------------------------------------------------------------

pub(crate) mod fake {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use pica_git::HttpsAuth;
    use pica_github::{NewRepo, Repo, User};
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
    }
}
