//! The GitHub account chrome in a real workbench window, driven through a
//! scripted account service: the activity-bar control, the sign-in dialog, the
//! account menu and the command-palette entries.

#![allow(
    clippy::expect_used,
    reason = "integration test crates do not inherit the lib test allowances"
)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gpui::{AppContext as _, Entity, Modifiers, Role, TestAppContext, VisualTestContext, px, size};
use gpui_kit::test::{TestQueryExt as _, TestWindowExt as _};
use pica_git::{CancelToken, GitConfig, Repo};
use pica_github::testing::{Canned, Server};
use pica_github::{Client, GitHubError, MemoryStore, Session, TokenStore};
use pica_settings::SettingsStore;
use pica_ui::action_registry::{
    ActionSurface, ActionTarget, GITHUB_CREATE_REPOSITORY_ID, GITHUB_SIGN_IN_ID,
    GITHUB_SIGN_OUT_ID, SITE_PUBLISH_GITHUB_DOCS_ID, registry,
};
use pica_ui::components;
use pica_ui::github::{
    self, AccountError, AccountInfo, AccountPhase, AccountService, CreatedRepository,
    FakeAccountService, LiveGitHub, NewRepository, RepositoryService, SignIn, SignInCode, SignOut,
};
use pica_ui::sidebar::SidebarPanel;
use pica_ui::{GitAction, SettingsManager, Theme, WorkbenchView, i18n};

/// The interface language is process-wide, and the Chinese tests change it, so
/// each test that reads it holds this lock until its thread exits.
static LOCALE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    static LOCALE_GUARD: RefCell<Option<std::sync::MutexGuard<'static, ()>>> =
        const { RefCell::new(None) };
}

fn hold_locale() {
    LOCALE_GUARD.with(|guard| {
        let mut guard = guard.borrow_mut();
        if guard.is_none() {
            *guard = Some(
                LOCALE_LOCK
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            );
        }
    });
}

/// A workbench over an open folder, with `service` installed, in English. The
/// activity bar, which holds the account control, is part of that layout.
/// The workspace folder: CJK, emoji and a space, so that the names derived from
/// it are tested with characters that need care.
const WORKSPACE_FOLDER: &str = "notes 笔记 🙂";

struct Fixture {
    _workspace: tempfile::TempDir,
    _config: tempfile::TempDir,
    root: std::path::PathBuf,
    view: Entity<WorkbenchView>,
}

/// Installs the theme, the settings and the account backend, without a window.
/// The returned folder holds the settings and must outlive the test.
fn install_services<T: AccountService + RepositoryService>(
    cx: &mut TestAppContext,
    service: Arc<T>,
) -> tempfile::TempDir {
    hold_locale();
    let config = tempfile::tempdir().expect("config");
    let settings_path = config.path().join("settings.toml");
    cx.update(|cx| {
        Theme::light().install(cx);
        components::init(cx);
        pica_ui::keymap::install(cx);
        // Labels below are English: "follow the system" must not depend on
        // this machine's language.
        i18n::assume_system_languages(&["en"], cx);
        let manager = SettingsManager::install(SettingsStore::load(&settings_path), cx);
        manager.update(cx, |manager, cx| {
            let mut settings = manager.settings().clone();
            settings.plugins.set_enabled("git", true);
            settings.plugins.set_enabled("github", true);
            manager.save(settings, cx).expect("enable Git and GitHub");
        });
        pica_ui::shell::install_app_actions(cx);
        i18n::set_locale("en", cx);
        github::install(service.clone(), service, cx);
    });
    config
}

fn app<T: AccountService + RepositoryService>(
    cx: &mut TestAppContext,
    service: Arc<T>,
) -> (Fixture, &mut VisualTestContext) {
    let config = install_services(cx, service);
    let (fixture, visual) = open_workbench(cx, config);
    frame(visual);
    (fixture, visual)
}

/// Opens the workbench over a new workspace folder, in a window. Opening the
/// window runs the background work queued so far, as the test scheduler does.
fn open_workbench(
    cx: &mut TestAppContext,
    config: tempfile::TempDir,
) -> (Fixture, &mut VisualTestContext) {
    let workspace = tempfile::tempdir().expect("workspace");
    let root = workspace.path().join(WORKSPACE_FOLDER);
    std::fs::create_dir(&root).expect("workspace folder");
    std::fs::write(root.join("a.md"), "# Alpha\n").expect("write a");
    let slot: Rc<RefCell<Option<Entity<WorkbenchView>>>> = Rc::default();
    let out = Rc::clone(&slot);
    let (_, visual) = cx.add_window_view(move |window, cx| {
        let view = cx.new(|cx| WorkbenchView::new(window, cx));
        *out.borrow_mut() = Some(view.clone());
        components::window_root(view, window, cx)
    });
    let view = slot.borrow_mut().take().expect("the workbench was built");
    visual.simulate_resize(size(px(900.0), px(650.0)));
    let folder = root.clone();
    view.update_in(visual, |view, window, cx| {
        view.open_folder(&folder, window, cx).expect("open folder");
    });
    // Global actions reach the active window, so the test window must be it.
    visual.update(|window, _| window.activate_window());
    (
        Fixture {
            root,
            view: view.clone(),
            _workspace: workspace,
            _config: config,
        },
        visual,
    )
}

fn frame(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    draw(cx);
}

/// Draws the window without running queued background work, so that a
/// sign-in stays exactly where the test stopped it.
fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.render_frame(cx));
}

fn phase(cx: &mut VisualTestContext) -> Option<AccountPhase> {
    cx.update(|_, cx| github::phase(cx))
}

fn has_dialog(cx: &mut VisualTestContext) -> bool {
    cx.update(components::has_dialog)
}

fn toasts(cx: &mut VisualTestContext) -> usize {
    cx.update(components::toast_count)
}

fn code(uri: &str) -> SignInCode {
    SignInCode {
        user_code: "ABCD-1234".to_owned(),
        verification_uri: uri.to_owned(),
        expires_in: Duration::from_secs(900),
    }
}

fn octocat() -> AccountInfo {
    AccountInfo {
        login: "octocat".to_owned(),
        name: Some("The Octocat".to_owned()),
    }
}

/// Clicks the account control, which opens the sign-in dialog when signed out.
/// Only the click and a draw happen, so queued sign-in work does not run yet.
fn click_account(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.click("github-account", cx));
    draw(cx);
}

/// Runs queued work one task at a time until a code waits for the user. The
/// authorisation itself stays queued, so the test can act while it waits.
fn run_until_waiting(cx: &mut VisualTestContext) {
    for _ in 0..200 {
        if matches!(phase(cx), Some(AccountPhase::WaitingForUser { .. })) {
            break;
        }
        if !cx.executor().tick() {
            break;
        }
    }
    assert!(
        matches!(phase(cx), Some(AccountPhase::WaitingForUser { .. })),
        "the sign-in never asked the user for a code"
    );
    draw(cx);
}

fn menu_labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        window
            .within("popup-menu")
            .find_all_by_role(Role::MenuItem)
            .iter()
            .filter_map(|item| item.label().map(str::to_owned))
            .collect()
    })
}

#[gpui::test]
fn signing_in_shows_the_code_copies_it_and_completes(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Ok(code("https://github.com/login/device")));
    fake.queue_finish(Ok(octocat()));
    let (_fx, cx) = app(cx, fake.clone());
    cx.update(|window, _| {
        window.find_by_label("Sign in with GitHub");
    });

    click_account(cx);
    assert!(has_dialog(cx), "the sign-in dialog opens");
    run_until_waiting(cx);
    assert!(
        cx.debug_bounds("github-user-code").is_some(),
        "the code is shown"
    );

    cx.update(|window, cx| window.click("github-copy-code", cx));
    let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("ABCD-1234"));

    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedIn(octocat())));
    assert!(!has_dialog(cx), "success closes the dialog");
    assert_eq!(toasts(cx), 1, "success shows one toast");
    assert_eq!((fake.start_calls(), fake.finish_calls()), (1, 1));
}

#[gpui::test]
fn cancelling_a_wait_sets_the_flag_and_returns_to_signed_out(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Ok(code("https://github.com/login/device")));
    fake.queue_finish(Err(AccountError::Cancelled));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    run_until_waiting(cx);
    cx.update(|window, cx| window.click("github-cancel", cx));
    draw(cx);
    assert!(!has_dialog(cx), "Cancel closes the dialog");

    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedOut));
    assert_eq!(toasts(cx), 0, "a cancelled sign-in is not announced");
    assert_eq!(fake.finish_calls(), 1, "the wait had started");
    assert_eq!(
        fake.last_cancel_flag(),
        Some(true),
        "the service saw the cancel flag set"
    );
}

#[gpui::test]
fn escape_cancels_a_wait(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Ok(code("https://github.com/login/device")));
    fake.queue_finish(Err(AccountError::Cancelled));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    run_until_waiting(cx);
    cx.update(|window, cx| window.press("escape", cx));
    draw(cx);
    assert!(!has_dialog(cx), "Escape closes the dialog");

    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedOut));
    assert_eq!(fake.last_cancel_flag(), Some(true));
}

#[gpui::test]
fn enter_does_not_confirm_the_dialog(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Ok(code("https://github.com/login/device")));
    fake.queue_finish(Err(AccountError::Expired));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    run_until_waiting(cx);
    cx.update(|window, cx| window.press("enter", cx));
    draw(cx);
    assert!(has_dialog(cx), "the wait stays on screen");
    assert!(matches!(
        phase(cx),
        Some(AccountPhase::WaitingForUser { .. })
    ));
}

#[gpui::test]
fn open_github_refuses_a_plain_http_link(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Ok(code("http://github.com/login/device")));
    fake.queue_finish(Err(AccountError::Expired));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    run_until_waiting(cx);
    cx.update(|window, cx| window.click("github-open-verification", cx));
    draw(cx);
    assert_eq!(toasts(cx), 1, "the refusal is explained in a toast");
    assert!(matches!(
        phase(cx),
        Some(AccountPhase::WaitingForUser { .. })
    ));
}

/// Each failure shows its explanation and Retry; Retry then completes sign-in.
fn failure_offers_retry(cx: &mut TestAppContext, error: AccountError) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Ok(code("https://github.com/login/device")));
    fake.queue_finish(Err(error.clone()));
    fake.queue_start(Ok(code("https://github.com/login/device")));
    fake.queue_finish(Ok(octocat()));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    cx.run_until_parked();
    frame(cx);
    assert_eq!(phase(cx), Some(AccountPhase::Failed(error)));
    assert!(
        cx.debug_bounds("github-error").is_some(),
        "the explanation is shown"
    );
    assert!(has_dialog(cx), "the dialog stays open to offer Retry");

    cx.update(|window, cx| window.click("github-retry", cx));
    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedIn(octocat())));
    assert_eq!(fake.start_calls(), 2, "Retry asks for a new code");
}

#[gpui::test]
fn a_denied_sign_in_offers_retry(cx: &mut TestAppContext) {
    failure_offers_retry(cx, AccountError::Denied);
}

#[gpui::test]
fn an_expired_code_offers_retry(cx: &mut TestAppContext) {
    failure_offers_retry(cx, AccountError::Expired);
}

#[gpui::test]
fn a_network_failure_offers_retry(cx: &mut TestAppContext) {
    failure_offers_retry(cx, AccountError::Network);
}

#[gpui::test]
fn a_store_failure_offers_retry(cx: &mut TestAppContext) {
    failure_offers_retry(cx, AccountError::Store);
}

#[gpui::test]
fn a_service_message_is_shown_as_it_is(cx: &mut TestAppContext) {
    failure_offers_retry(cx, AccountError::Other("服务暂不可用 / busy".to_owned()));
}

#[gpui::test]
fn the_restart_note_is_absent_when_sign_in_persists(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Err(AccountError::Network));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    cx.run_until_parked();
    frame(cx);
    assert!(has_dialog(cx));
    assert!(cx.debug_bounds("github-persistent-note").is_none());
}

#[gpui::test]
fn the_restart_note_appears_when_sign_in_is_memory_only(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().memory_only());
    fake.queue_start(Err(AccountError::Network));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    cx.run_until_parked();
    frame(cx);
    assert!(cx.debug_bounds("github-persistent-note").is_some());
}

#[gpui::test]
fn the_restart_note_waits_until_the_store_has_been_opened(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().unopened_store());
    fake.queue_start(Err(AccountError::Network));
    fake.queue_start(Err(AccountError::Network));
    let (_fx, cx) = app(cx, fake.clone());

    click_account(cx);
    cx.run_until_parked();
    frame(cx);
    assert_eq!(phase(cx), Some(AccountPhase::Failed(AccountError::Network)));
    assert!(
        cx.debug_bounds("github-persistent-note").is_none(),
        "the store is not open yet, so the dialog claims nothing"
    );

    fake.open_store(false);
    cx.update(|window, cx| window.click("github-retry", cx));
    cx.run_until_parked();
    frame(cx);
    assert!(
        cx.debug_bounds("github-persistent-note").is_some(),
        "once the store is open and keeps nothing, the reminder shows"
    );
}

#[gpui::test]
fn a_saved_sign_in_is_read_after_the_window_is_built(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_restore(Ok(Some(octocat())));
    let _config = install_services(cx, Arc::clone(&fake));
    assert_eq!(
        cx.update(|cx| github::phase(cx)),
        Some(AccountPhase::SignedOut),
        "nothing waits for the store while the window is built"
    );
    assert_eq!(fake.restore_calls(), 0, "the store is not read yet");

    cx.run_until_parked();
    assert_eq!(
        cx.update(|cx| github::phase(cx)),
        Some(AccountPhase::SignedIn(octocat()))
    );
    assert_eq!(fake.restore_calls(), 1);
}

/// A credential store that keeps the session in memory, which the test can read.
struct Keep(Arc<MemoryStore>);

impl TokenStore for Keep {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        self.0.load()
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        self.0.save(session)
    }

    fn clear(&self) -> Result<(), GitHubError> {
        self.0.clear()
    }
}

/// A credential store whose startup read waits until the test releases it. A
/// read reports itself on `started` before it waits.
struct Gated {
    keep: Keep,
    started: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl TokenStore for Gated {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        Err(GitHubError::Store {
            detail: "startup must use the noninteractive read".into(),
        })
    }

    fn load_on_startup(&self) -> Result<Option<Session>, GitHubError> {
        self.started.send(()).ok();
        if let Ok(release) = self.release.lock() {
            // Bounded, so that a read on the window's thread fails the test rather than hangs it.
            release.recv_timeout(Duration::from_secs(5)).ok();
        }
        self.keep.load()
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        self.keep.save(session)
    }

    fn clear(&self) -> Result<(), GitHubError> {
        self.keep.clear()
    }
}

/// An existing credential that needs the user's approval before it can be read.
struct Locked(Keep);

impl TokenStore for Locked {
    fn load(&self) -> Result<Option<Session>, GitHubError> {
        self.0.load()
    }

    fn load_on_startup(&self) -> Result<Option<Session>, GitHubError> {
        Err(GitHubError::Store {
            detail: "user interaction is required".into(),
        })
    }

    fn save(&self, session: &Session) -> Result<(), GitHubError> {
        self.0.save(session)
    }

    fn clear(&self) -> Result<(), GitHubError> {
        self.0.clear()
    }
}

/// The store after a sign-in against a loopback fake of GitHub, as `octocat`.
fn saved_sign_in() -> Arc<MemoryStore> {
    let server = Server::start(vec![
        Canned::json(
            200,
            r#"{"device_code":"dev_canary","user_code":"ABCD-1234","verification_uri":"https://github.com/login/device","expires_in":900,"interval":5}"#,
        ),
        Canned::json(
            200,
            r#"{"access_token":"gho_canary_access","refresh_token":"ghr_canary_refresh","expires_in":28800,"refresh_token_expires_in":15811200}"#,
        ),
        Canned::json(200, r#"{"id":1,"login":"octocat","name":"The Octocat"}"#),
    ])
    .expect("a loopback server");
    let memory = Arc::new(MemoryStore::default());
    let signing = LiveGitHub::with_parts(
        Client::new(server.endpoints()),
        Box::new(Keep(Arc::clone(&memory))),
        true,
        None,
    );
    signing.start_sign_in().expect("a code");
    signing
        .finish_sign_in(Arc::new(AtomicBool::new(false)))
        .expect("signed in");
    memory
}

#[gpui::test]
fn installing_the_account_reads_the_saved_sign_in_only_in_the_background(cx: &mut TestAppContext) {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let gated = Arc::new(Gated {
        keep: Keep(saved_sign_in()),
        started: started_tx,
        release: Mutex::new(release_rx),
    });
    let server = Server::start(Vec::new()).expect("a loopback server");
    let reading = Arc::clone(&gated);
    let github = Arc::new(LiveGitHub::with_opener(
        Client::new(server.endpoints()),
        Box::new(move || {
            let store: Arc<dyn TokenStore> = reading.clone();
            (store, true)
        }),
        None,
    ));

    let config = install_services(cx, github);
    assert_eq!(
        cx.update(|cx| github::phase(cx)),
        Some(AccountPhase::SignedOut),
        "installing the account does not wait for the store"
    );
    assert!(
        started_rx.try_recv().is_err(),
        "installing the account read nothing from the store"
    );

    // The read is released before the window opens, which runs the queued read.
    release_tx.send(()).expect("released");
    let (_fx, visual) = open_workbench(cx, config);
    frame(visual);
    assert_eq!(phase(visual), Some(AccountPhase::SignedIn(octocat())));
}

#[gpui::test]
fn an_unreadable_saved_sign_in_offers_a_retry_and_a_new_sign_in(cx: &mut TestAppContext) {
    let server = Server::start(Vec::new()).expect("a loopback server");
    let github = Arc::new(LiveGitHub::with_parts(
        Client::new(server.endpoints()),
        Box::new(Locked(Keep(saved_sign_in()))),
        true,
        None,
    ));
    let (_fx, cx) = app(cx, github);
    assert_eq!(phase(cx), Some(AccountPhase::Unreadable));

    click_account(cx);
    assert_eq!(
        menu_labels(cx),
        [
            "Could not read your saved GitHub sign-in",
            "Restore saved sign-in…",
            "Sign in again"
        ]
    );
    let point = cx.update(|window, _| {
        window
            .find_by_label("Restore saved sign-in…")
            .bounds()
            .center()
    });
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedIn(octocat())));
    assert!(server.seen().is_empty());
}

#[gpui::test]
fn the_account_menu_lists_the_account_and_signs_out(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    fake.queue_sign_out(Ok(()));
    let (_fx, cx) = app(cx, fake.clone());
    assert_eq!(phase(cx), Some(AccountPhase::SignedIn(octocat())));
    cx.update(|window, _| {
        window.find_by_label("GitHub: octocat");
    });

    click_account(cx);
    assert_eq!(
        menu_labels(cx),
        [
            "The Octocat (@octocat)",
            "Create repository on GitHub…",
            "Sign out",
            "Manage access on GitHub…"
        ]
    );

    let point = cx.update(|window, _| window.find_by_label("Sign out").bounds().center());
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedOut));
    assert_eq!(fake.sign_out_calls(), 1);
    assert_eq!(toasts(cx), 1, "signing out is announced");
}

#[gpui::test]
fn the_command_palette_runs_sign_in_and_sign_out(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new());
    fake.queue_start(Ok(code("https://github.com/login/device")));
    fake.queue_finish(Ok(octocat()));
    fake.queue_sign_out(Ok(()));
    let (_fx, cx) = app(cx, fake.clone());

    cx.dispatch_action(SignIn);
    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedIn(octocat())));

    cx.dispatch_action(SignOut);
    cx.run_until_parked();
    assert_eq!(phase(cx), Some(AccountPhase::SignedOut));
}

#[test]
fn both_commands_are_offered_by_the_command_palette() {
    let offered: Vec<&str> = registry()
        .visible_actions(ActionSurface::CommandPalette, &ActionTarget::NoDocument)
        .iter()
        .map(|action| action.descriptor().id())
        .collect();
    assert!(offered.contains(&GITHUB_SIGN_IN_ID));
    assert!(offered.contains(&GITHUB_SIGN_OUT_ID));
    assert!(offered.contains(&GITHUB_CREATE_REPOSITORY_ID));
    assert!(offered.contains(&SITE_PUBLISH_GITHUB_DOCS_ID));
}

#[gpui::test]
fn the_control_sits_below_settings_at_the_activity_bar_foot(cx: &mut TestAppContext) {
    let (_fx, cx) = app(cx, Arc::new(FakeAccountService::new()));
    let settings = cx.update(|window, _| {
        window
            .find_by_label(&pica_ui::i18n::tr("shell.settings_tooltip"))
            .bounds()
    });
    let account = cx.update(|window, _| window.find_by_label("Sign in with GitHub").bounds());
    let hit = Theme::light().shell.activity_hit_target;
    assert!(
        account.origin.y > settings.origin.y,
        "the control is below Settings"
    );
    assert_eq!(
        account.origin.x, settings.origin.x,
        "it shares the bar's column"
    );
    assert_eq!(
        account.size,
        size(px(hit), px(hit)),
        "it matches the other items"
    );
}

#[gpui::test]
fn the_control_is_labelled_in_chinese(cx: &mut TestAppContext) {
    let (_fx, cx) = app(cx, Arc::new(FakeAccountService::new()));
    cx.update(|_, cx| i18n::set_locale("zh-CN", cx));
    frame(cx);
    cx.update(|window, _| {
        window.find_by_label("用 GitHub 登录");
    });
    cx.update(|_, cx| i18n::set_locale("en", cx));
}

#[gpui::test]
fn the_signed_in_control_is_labelled_in_chinese(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    let (_fx, cx) = app(cx, fake);
    cx.update(|_, cx| i18n::set_locale("zh-CN", cx));
    frame(cx);
    cx.update(|window, _| {
        window.find_by_label("GitHub：octocat");
    });
    cx.update(|_, cx| i18n::set_locale("en", cx));
}

fn created_repository() -> CreatedRepository {
    CreatedRepository {
        owner: "octo-cat".to_owned(),
        name: "notes".to_owned(),
        clone_url: "https://github.com/octo-cat/notes.git".to_owned(),
        html_url: "https://github.com/octo-cat/notes".to_owned(),
    }
}

/// Opens the create dialog from the Git panel's own entry point.
fn open_create_dialog(fx: &Fixture, cx: &mut VisualTestContext) {
    let git = cx.update(|_, cx| fx.view.read(cx).git().cloned().expect("a Git panel"));
    git.update_in(cx, |panel, window, cx| panel.create_repository(window, cx));
    frame(cx);
}

/// The address of `origin` in the workspace's repository, if it has one.
fn origin_of(root: &std::path::Path) -> Option<String> {
    let cancel = CancelToken::new();
    let repo = Repo::discover(&GitConfig::system(), root, &cancel).expect("discover")?;
    let status = repo.status(&cancel).expect("status");
    status
        .remotes
        .into_iter()
        .find(|remote| remote.name == "origin")
        .map(|remote| remote.url)
}

#[gpui::test]
fn creating_a_repository_names_it_after_the_folder_and_links_origin(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    fake.queue_create(Ok(created_repository()));
    let (fx, cx) = app(cx, fake.clone());

    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Git, window, cx);
    });
    cx.run_until_parked();
    let git = cx.update(|_, cx| fx.view.read(cx).git().cloned().expect("a Git panel"));
    let reads_before = git.read_with(cx, |panel, _| panel.refreshes());
    open_create_dialog(&fx, cx);
    assert!(has_dialog(cx), "the create dialog opens");
    assert!(
        cx.debug_bounds("github-public-note").is_some(),
        "repositories are created public, and the dialog says so"
    );
    assert_eq!(origin_of(&fx.root), None, "nothing is linked yet");

    cx.update(|window, cx| window.click("github-create-confirm", cx));
    cx.run_until_parked();
    frame(cx);
    assert!(!has_dialog(cx), "success closes the dialog");
    assert_eq!(toasts(cx), 1, "success shows one toast");
    assert_eq!(
        fake.create_requests(),
        [NewRepository {
            name: "notes".to_owned(),
            description: None,
            private: false,
        }],
        "the folder's ASCII name is the default, and the rest is dropped"
    );
    assert!(
        fx.root.join(".git").is_dir(),
        "the folder became a repository"
    );
    assert_eq!(
        origin_of(&fx.root).as_deref(),
        Some("https://github.com/octo-cat/notes.git")
    );
    assert!(
        git.read_with(cx, |panel, _| panel.refreshes()) > reads_before,
        "the Git panel reads the repository again"
    );
}

#[gpui::test]
fn a_sign_in_the_store_refused_is_announced_once(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    fake.queue_create(Ok(created_repository()));
    fake.refuse_to_keep_the_sign_in();
    let (fx, cx) = app(cx, fake.clone());

    open_create_dialog(&fx, cx);
    cx.update(|window, cx| window.click("github-create-confirm", cx));
    cx.run_until_parked();
    frame(cx);
    assert_eq!(toasts(cx), 2, "the success and the warning are both shown");
    assert!(
        !fake.take_persist_warning(),
        "the warning was consumed once"
    );
}

#[gpui::test]
fn an_expired_sign_in_signs_the_account_out_and_offers_a_new_one(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    fake.queue_create(Err(AccountError::NeedsSignIn));
    let (fx, cx) = app(cx, fake.clone());

    open_create_dialog(&fx, cx);
    cx.update(|window, cx| window.click("github-create-confirm", cx));
    cx.run_until_parked();
    frame(cx);
    assert_eq!(
        phase(cx),
        Some(AccountPhase::SignedOut),
        "the control is signed out"
    );
    assert_eq!(
        toasts(cx),
        1,
        "the expiry is announced once, with a way back in"
    );
}

#[gpui::test]
fn a_refused_name_keeps_the_dialog_open_with_the_reason(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    fake.queue_create(Err(AccountError::Other("name already taken".to_owned())));
    let (fx, cx) = app(cx, fake.clone());

    open_create_dialog(&fx, cx);
    cx.update(|window, cx| window.click("github-create-confirm", cx));
    cx.run_until_parked();
    frame(cx);
    assert!(has_dialog(cx), "the dialog stays open to try another name");
    assert!(
        cx.debug_bounds("github-create-error").is_some(),
        "the reason is shown"
    );
    assert_eq!(toasts(cx), 0, "a failure is not announced as success");
    assert_eq!(origin_of(&fx.root), None, "no origin was linked");
}

#[gpui::test]
fn cancel_closes_the_dialog_without_asking_github(cx: &mut TestAppContext) {
    let fake = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    let (fx, cx) = app(cx, fake.clone());

    open_create_dialog(&fx, cx);
    cx.update(|window, cx| window.click("github-create-cancel", cx));
    draw(cx);
    assert!(!has_dialog(cx), "Cancel closes the dialog");
    assert!(fake.create_requests().is_empty(), "GitHub was not asked");
}

/// Runs git in `root` with the global and system configuration ignored, so the
/// test's commits do not depend on the machine's settings.
fn git(root: &std::path::Path, args: &[&str]) {
    let output = std::process::Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// A repository with one commit whose `main` tracks `remote`, so that a pull
/// has an upstream to fetch from.
fn tracking_repository(root: &std::path::Path, remote: &str) {
    git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(root.join("a.md"), "# Alpha\n").expect("write a");
    git(root, &["add", "a.md"]);
    git(
        root,
        &[
            "-c",
            "user.name=Pica Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-q",
            "-m",
            "first",
        ],
    );
    git(root, &["remote", "add", "origin", remote]);
    git(root, &["update-ref", "refs/remotes/origin/main", "HEAD"]);
    git(root, &["config", "branch.main.remote", "origin"]);
    git(root, &["config", "branch.main.merge", "refs/heads/main"]);
}

/// A pull from a server that asks for credentials, as a private remote does.
fn pull_from_a_remote_that_wants_a_login(
    cx: &mut TestAppContext,
    service: Arc<FakeAccountService>,
) -> (Fixture, &mut VisualTestContext) {
    let refusals = (0..8)
        .map(|_| {
            Canned::json(401, r#"{"message":"Requires authentication"}"#)
                .with_header("WWW-Authenticate", "Basic realm=\"pica\"")
        })
        .collect();
    let server = Server::start(refusals).expect("a loopback server");
    let (fx, cx) = app(cx, service);
    tracking_repository(&fx.root, &format!("{}/notes.git", server.base()));
    fx.view.update_in(cx, |view, window, cx| {
        view.show_panel(SidebarPanel::Git, window, cx);
    });
    cx.run_until_parked();
    let git_panel = cx.update(|_, cx| fx.view.read(cx).git().cloned().expect("a Git panel"));
    git_panel.update_in(cx, |panel, window, cx| {
        panel.proceed(GitAction::Pull, window, cx);
    });
    cx.run_until_parked();
    frame(cx);
    (fx, cx)
}

#[gpui::test]
fn a_login_prompt_on_pull_offers_sign_in_while_signed_out(cx: &mut TestAppContext) {
    let (_fx, cx) = pull_from_a_remote_that_wants_a_login(cx, Arc::new(FakeAccountService::new()));
    assert!(
        cx.debug_bounds("git-sign-in-offer").is_some(),
        "the Git panel offers the GitHub sign-in"
    );
}

#[gpui::test]
fn a_login_prompt_on_pull_offers_no_sign_in_while_signed_in(cx: &mut TestAppContext) {
    let service = Arc::new(FakeAccountService::new().signed_in_as(octocat()));
    let (_fx, cx) = pull_from_a_remote_that_wants_a_login(cx, service);
    assert!(
        cx.debug_bounds("git-sign-in-offer").is_none(),
        "a signed-in account needs no offer"
    );
}
