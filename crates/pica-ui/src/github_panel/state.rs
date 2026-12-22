use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use pica_git::CancelToken;
use pica_github::{NewRepo, Repo, User, suggest_repo_name};
use rune::{TextEdit, Waker};
use rune_kit::CopyButtonState;

use crate::async_slot::EventChannel;
use crate::i18n;

use super::docs_publish::{DocsPushFailure, DocsRunError};
use super::docs_site::{
    DocsCancel, DocsPublishContext, DocsSitePreview, PagesCheckpoint, StagedDocsSession,
};
use super::manager::{GitHubManagerState, ManagerLaunchContext};
use super::repo_link::{CreateRepoError, create_and_link, link_folder};
use super::service::{AccountError, GitHubService, LiveGitHubService, SavedSignIn, SignInCode};

// ---------------------------------------------------------------------------
// Host state machine & events
// ---------------------------------------------------------------------------

/// High-level GitHub account state displayed in the Activity Bar and menus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AccountState {
    SignedOut,
    Restoring,
    SignedIn(User),
    /// Signed in, but credentials live only in memory and will not survive restart.
    MemoryOnlyWarning(User),
    /// Saved credentials could not be read from the keychain.
    Unreadable,
}

impl AccountState {
    #[must_use]
    pub(crate) fn user(&self) -> Option<&User> {
        match self {
            Self::SignedIn(user) | Self::MemoryOnlyWarning(user) => Some(user),
            Self::SignedOut | Self::Restoring | Self::Unreadable => None,
        }
    }

    #[must_use]
    pub(crate) fn is_signed_in(&self) -> bool {
        self.user().is_some()
    }
}

/// Continuation invoked automatically once Device Flow sign-in finishes.
#[derive(Clone)]
pub(crate) enum SignInContinuation {
    CreateRepo { root: PathBuf, folder: String },
    PublishDocsSite(Box<DocsPublishContext>),
}

/// Visual severity for toasts emitted by [`GitHubHostState`].
pub(crate) type GitHubNoticeKind = crate::status_chrome::ToastSeverity;

/// Optional call-to-action attached to a [`GitHubNotice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitHubNoticeAction {
    SignInAgain,
    OpenUrl(String),
}

/// Toast notification queued for the host workbench.
pub(crate) type GitHubNotice = crate::ui_kit::PanelNotice<GitHubNoticeAction>;

/// Side-effect actions requested from the enclosing workbench.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GitHubHostAction {
    OpenCreateRepoRequested,
    OpenPublishDocsRequested,
    OpenManagerRequested,
    OpenWorkspaceFile(PathBuf),
    RepositoryCreated(Repo),
    DocsSitePublished { url: String, repository: String },
    ManageSiteVisibility,
}

#[derive(Clone, Debug)]
pub(super) enum SignInDialogPhase {
    RequestingCode,
    WaitingForUser { code: SignInCode, deadline: Instant },
    Failed(AccountError),
}

pub(super) struct SignInDialogState {
    pub(super) attempt: u64,
    pub(super) phase: SignInDialogPhase,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) continuation: Option<SignInContinuation>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CreateRepoPending {
    Idle,
    ReplaceOrigin,
    Link { created: Repo, replace_origin: bool },
}

pub(super) struct CreateRepoDialogState {
    pub(super) root: PathBuf,
    pub(super) private: bool,
    pub(super) busy: bool,
    pub(super) cancel: Option<CancelToken>,
    pub(super) error: Option<String>,
    pub(super) pending: CreateRepoPending,
}

pub(super) struct DocsReviewState {
    pub(super) preview: DocsSitePreview,
    pub(super) staged: StagedDocsSession,
    pub(super) local_preview_url: Option<String>,
    pub(super) error: Option<String>,
}

pub(super) enum DocsSiteStage {
    Preparing {
        detail: String,
        progress: Option<f32>,
    },
    Review(Box<DocsReviewState>),
    Publishing {
        detail: String,
        progress: Option<f32>,
    },
    PagesRecovery {
        checkpoint: Box<PagesCheckpoint>,
        error: String,
        busy: bool,
    },
    Completed {
        url: String,
        repository: String,
    },
    Failed {
        message: String,
        context: Box<DocsPublishContext>,
    },
}

pub(super) struct DocsSiteDialogState {
    pub(super) run_id: u64,
    pub(super) stage: DocsSiteStage,
    pub(super) cancel: DocsCancel,
}

pub(super) enum GitHubEvent {
    Restored {
        startup: bool,
        result: Result<Option<User>, AccountError>,
    },
    DeviceCodeReady {
        attempt: u64,
        result: Result<SignInCode, AccountError>,
    },
    DeviceFlowFinished {
        attempt: u64,
        result: Result<SavedSignIn, AccountError>,
    },
    SignedOut(Result<(), AccountError>),
    CreateRepoFinished {
        replace_origin: bool,
        result: Result<Repo, CreateRepoError>,
    },
    DocsProgress {
        run_id: u64,
        detail: String,
        progress: Option<f32>,
    },
    DocsPrepared {
        run_id: u64,
        context: Box<DocsPublishContext>,
        result: Result<Box<(DocsSitePreview, StagedDocsSession)>, DocsRunError>,
    },
    DocsPushed {
        run_id: u64,
        context: Box<DocsPublishContext>,
        result: Result<(String, Repo), DocsPushFailure>,
    },
    DocsPagesRetried {
        run_id: u64,
        checkpoint: Box<PagesCheckpoint>,
        result: Result<String, AccountError>,
    },
}

/// Complete Rune host state for the `github` plugin.
pub(crate) struct GitHubHostState {
    pub(super) service: Arc<dyn GitHubService>,
    pub(super) account: AccountState,
    pub(super) menu_open: bool,
    pub(super) owner_window: Option<String>,
    pub(super) site_publishing_enabled: bool,
    pub(super) github_manager_enabled: bool,
    /// Boxed: several pickers and editors make it large, and the host state is
    /// moved by value through deep call stacks.
    pub(super) manager: Box<GitHubManagerState>,
    pub(super) sign_in_attempt: u64,
    pub(super) sign_in_dialog: Option<SignInDialogState>,
    pub(super) create_repo_dialog: Option<CreateRepoDialogState>,
    pub(super) create_repo_name: TextEdit,
    pub(super) create_repo_desc: TextEdit,
    pub(super) docs_run_id: u64,
    pub(super) docs_dialog: Option<DocsSiteDialogState>,
    pub(super) code_copy_btn: CopyButtonState,
    pub(super) docs_url_copy_btn: CopyButtonState,
    pub(super) events: EventChannel<GitHubEvent>,
    pub(super) notices: Vec<GitHubNotice>,
    pub(super) actions: Vec<GitHubHostAction>,
    #[cfg(test)]
    pub(super) test_docs_hooks: Option<(
        Arc<dyn super::docs_site::DocsSiteBuilder>,
        Arc<dyn super::docs_site::DocsSitePublisher>,
    )>,
}

impl GitHubHostState {
    /// Creates a production host state using [`LiveGitHubService::production`].
    #[must_use]
    pub(crate) fn production() -> Self {
        Self::new(Arc::new(LiveGitHubService::production()))
    }

    /// Creates a host state backed by `service`.
    #[must_use]
    pub(crate) fn new(service: Arc<dyn GitHubService>) -> Self {
        let initial = match service.current() {
            Some(user) => Self::signed_in_variant(service.as_ref(), user),
            None => AccountState::SignedOut,
        };
        Self {
            service,
            account: initial,
            menu_open: false,
            owner_window: None,
            site_publishing_enabled: true,
            github_manager_enabled: false,
            manager: Box::new(GitHubManagerState::new()),
            sign_in_attempt: 0,
            sign_in_dialog: None,
            create_repo_dialog: None,
            create_repo_name: TextEdit::default(),
            create_repo_desc: TextEdit::default(),
            docs_run_id: 0,
            docs_dialog: None,
            code_copy_btn: CopyButtonState::new(),
            docs_url_copy_btn: CopyButtonState::new(),
            events: EventChannel::new(),
            notices: Vec::new(),
            actions: Vec::new(),
            #[cfg(test)]
            test_docs_hooks: None,
        }
    }

    pub(super) fn signed_in_variant(service: &dyn GitHubService, user: User) -> AccountState {
        if service.persistent() == Some(false) {
            AccountState::MemoryOnlyWarning(user)
        } else {
            AccountState::SignedIn(user)
        }
    }

    /// Registers a Rune window waker so background completions repaint promptly.
    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.events.install_waker(waker.clone());
        self.manager.set_waker(waker);
    }

    /// Records the window key that initiated the active GitHub menu or modal dialog (#556).
    pub(crate) fn set_owner_window(&mut self, window_key: impl Into<String>) {
        self.owner_window = Some(window_key.into());
    }

    /// Returns whether `window_key` currently owns GitHub dialogs, menus, and notices (#556).
    #[must_use]
    pub(crate) fn owns_window(&self, window_key: &str, exists: impl Fn(&str) -> bool) -> bool {
        match self.owner_window.as_deref() {
            Some(owner) if exists(owner) => owner == window_key,
            _ => window_key == crate::state::MAIN_WINDOW_KEY,
        }
    }

    pub(crate) fn has_dialog(&self) -> bool {
        self.sign_in_dialog.is_some()
            || self.create_repo_dialog.is_some()
            || self.docs_dialog.is_some()
            || self.manager.is_open()
    }

    /// Controls whether "Publish GitHub docs site…" appears in the account menu.
    pub(crate) fn set_site_publishing_enabled(&mut self, enabled: bool) {
        self.site_publishing_enabled = enabled;
    }

    /// Controls whether the `github_manager` plugin is enabled; auto-closes the manager when disabled.
    pub(crate) fn set_github_manager_enabled(&mut self, enabled: bool) {
        self.github_manager_enabled = enabled;
        if !enabled {
            self.manager.close();
        }
    }

    /// Opens the unified GitHub Manager dialog when the plugin is enabled.
    pub(crate) fn open_manager(&mut self, context: ManagerLaunchContext) {
        self.menu_open = false;
        if !self.github_manager_enabled {
            self.notices.push(GitHubNotice {
                kind: GitHubNoticeKind::Warning,
                message: i18n::tr("github_manager.plugin_disabled"),
                action: None,
            });
            return;
        }
        let login = self.account.user().map(|u| u.login.clone());
        self.manager
            .open(context, Arc::clone(&self.service), login.as_deref());
    }

    /// Closes the GitHub Manager dialog and cancels any in-flight manager tasks.
    pub(crate) fn close_manager(&mut self) {
        self.manager.close();
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn account(&self) -> &AccountState {
        &self.account
    }

    #[must_use]
    pub(crate) fn is_signed_in(&self) -> bool {
        self.account.is_signed_in()
    }

    /// Drains queued user notices (toasts).
    pub(crate) fn take_notices(&mut self) -> Vec<GitHubNotice> {
        std::mem::take(&mut self.notices)
    }

    /// Drains queued host actions (visibility manager, refresh Git/Publish panels, etc.).
    pub(crate) fn take_actions(&mut self) -> Vec<GitHubHostAction> {
        std::mem::take(&mut self.actions)
    }

    /// Provides Git HTTPS askpass credentials when signed in (may refresh an expiring token).
    #[cfg(test)]
    pub(crate) fn https_auth(&mut self) -> Result<Option<pica_git::HttpsAuth>, AccountError> {
        let result = self.service.git_auth();
        if let Err(ref err) = result {
            self.handle_auth_error(err);
        } else {
            self.check_persist_warning();
        }
        result
    }

    /// Handles an [`AccountError`] returned from any GitHub or Git HTTPS call.
    pub(crate) fn handle_auth_error(&mut self, error: &AccountError) {
        if *error == AccountError::NeedsSignIn {
            self.account = AccountState::SignedOut;
            self.menu_open = false;
            self.notices.push(GitHubNotice {
                kind: GitHubNoticeKind::Warning,
                message: i18n::tr("github.sign_in_expired"),
                action: Some(GitHubNoticeAction::SignInAgain),
            });
        }
        self.check_persist_warning();
    }

    pub(super) fn check_persist_warning(&mut self) {
        if self.service.take_persist_warning() {
            if let Some(user) = self.account.user().cloned() {
                self.account = AccountState::MemoryOnlyWarning(user);
            }
            self.notices.push(GitHubNotice {
                kind: GitHubNoticeKind::Warning,
                message: i18n::tr("github.persist_warning"),
                action: None,
            });
        }
    }

    /// Restores any saved sign-in in the background (`startup == true` avoids keychain prompts).
    pub(crate) fn restore_saved(&mut self, startup: bool) {
        if self.account.is_signed_in() {
            return;
        }
        self.account = AccountState::Restoring;
        let service = Arc::clone(&self.service);
        let _ = self.events.spawn_send("github-restore", move || {
            let result = if startup {
                service.restore_on_startup()
            } else {
                service.restore()
            };
            GitHubEvent::Restored { startup, result }
        });
    }

    /// Starts the OAuth Device Flow sign-in dialog, optionally chaining a continuation.
    pub(crate) fn start_sign_in(&mut self, continuation: Option<SignInContinuation>) {
        self.menu_open = false;
        if let Some(user) = self.account.user().cloned() {
            if let Some(next) = continuation {
                self.run_continuation(next);
            } else {
                self.notices.push(GitHubNotice {
                    kind: GitHubNoticeKind::Info,
                    message: i18n::tr_fmt!("github.already_signed_in", login => &user.login),
                    action: None,
                });
            }
            return;
        }
        if let Some(prev) = self.sign_in_dialog.take() {
            prev.cancel.store(true, Ordering::SeqCst);
        }
        self.sign_in_attempt = self.sign_in_attempt.saturating_add(1);
        let attempt = self.sign_in_attempt;
        let cancel = Arc::new(AtomicBool::new(false));
        self.sign_in_dialog = Some(SignInDialogState {
            attempt,
            phase: SignInDialogPhase::RequestingCode,
            cancel,
            continuation,
        });
        let service = Arc::clone(&self.service);
        let _ = self.events.spawn_send("github-device-code", move || {
            let result = service.start_device_flow();
            GitHubEvent::DeviceCodeReady { attempt, result }
        });
    }

    /// Cancels and closes any in-progress Device Flow sign-in.
    pub(crate) fn cancel_sign_in(&mut self) {
        if let Some(dialog) = self.sign_in_dialog.take() {
            dialog.cancel.store(true, Ordering::SeqCst);
            self.sign_in_attempt = self.sign_in_attempt.saturating_add(1);
        }
    }

    /// Signs out of GitHub in the background.
    pub(crate) fn sign_out(&mut self) {
        self.menu_open = false;
        let service = Arc::clone(&self.service);
        let _ = self.events.spawn_send("github-sign-out", move || {
            GitHubEvent::SignedOut(service.sign_out())
        });
    }

    /// Opens "Create repository on GitHub…", chaining sign-in first if signed out.
    pub(crate) fn open_create_repo(&mut self, root: PathBuf, folder: String) {
        self.menu_open = false;
        if !self.is_signed_in() {
            self.start_sign_in(Some(SignInContinuation::CreateRepo { root, folder }));
            return;
        }
        let suggested = suggest_repo_name(&folder);
        self.create_repo_name = TextEdit::new(&suggested);
        self.create_repo_desc = TextEdit::default();
        self.create_repo_dialog = Some(CreateRepoDialogState {
            root,
            private: false,
            busy: false,
            cancel: None,
            error: None,
            pending: CreateRepoPending::Idle,
        });
    }

    /// Submits the Create Repository dialog (create, replace origin, or retry link).
    pub(crate) fn submit_create_repo(&mut self) {
        let Some(dialog) = self.create_repo_dialog.as_mut() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let name = self.create_repo_name.text.trim().to_owned();
        let desc = self.create_repo_desc.text.trim().to_owned();
        let private = dialog.private;
        let pending = dialog.pending.clone();
        let root = dialog.root.clone();

        let (replace_origin, link_only) = match pending {
            CreateRepoPending::Idle => {
                if name.is_empty() {
                    dialog.error = Some(i18n::tr("github.name_required"));
                    return;
                }
                (false, None)
            }
            CreateRepoPending::ReplaceOrigin => {
                if name.is_empty() {
                    dialog.error = Some(i18n::tr("github.name_required"));
                    return;
                }
                (true, None)
            }
            CreateRepoPending::Link {
                created,
                replace_origin,
            } => (replace_origin, Some(created)),
        };

        let cancel = CancelToken::new();
        dialog.busy = true;
        dialog.error = None;
        dialog.cancel = Some(cancel.clone());

        let service = Arc::clone(&self.service);
        let request = NewRepo {
            name,
            description: (!desc.is_empty()).then_some(desc),
            private,
        };
        let _ = self.events.spawn_send("github-create-repo", move || {
            let result = match link_only {
                Some(created) => link_folder(&root, &created.clone_url, replace_origin, &cancel)
                    .map(|()| created),
                None => create_and_link(service.as_ref(), &root, &request, replace_origin, &cancel),
            };
            GitHubEvent::CreateRepoFinished {
                replace_origin,
                result,
            }
        });
    }

    /// Cancels and closes the Create Repository dialog.
    pub(crate) fn close_create_repo(&mut self) {
        if let Some(dialog) = self.create_repo_dialog.take()
            && let Some(cancel) = dialog.cancel
        {
            cancel.cancel();
        }
    }
}
