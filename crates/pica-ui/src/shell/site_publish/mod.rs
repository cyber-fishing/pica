//! Publishing from the workbench: the entry points (Files menu, command
//! palette, Git panel and the Publish panel) all open the same wizard.

mod form;
mod plugin;
pub(crate) use plugin::{PLUGIN, SiteSession};
mod review;
mod task;
mod view;
mod wizard;

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

use gpui::{Context, Entity, SharedString, Window};
use pica_export::ExportEnvironment;
use pica_git::{GitConfig, PushCommand, Timeouts};
use pica_publish::{
    ConfigValues, CredentialStore, GIT_REMOTE_KIND, GITHUB_PAGES_KIND, MemoryCredentials,
    PublishContext, PublishService, Registry, StateError, StateStore, TargetId,
};
use pica_workspace::WorkspaceConfig;

use super::WorkbenchView;
use crate::components;
use crate::github::links::is_site_link;
use crate::i18n;
use crate::sidebar::PublishPanelEvent;
use wizard::{Hooks, Launch};

gpui::actions!(pica_site, [PublishSite]);

impl WorkbenchView {
    /// "Publish website…": the wizard at the Git remote settings, filled with
    /// what the last publish used.
    pub(super) fn publish_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        let Some(service) = self.publish_service(cx) else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        if components::has_dialog(window, cx) {
            return;
        }
        let root = service.context().root.clone();
        let session = self.site_session.clone();
        cx.spawn_in(window, async move |this, cx| {
            let read_root = root.clone();
            let values = cx
                .background_executor()
                .spawn(async move { last_publication(&read_root).map(|last| last.values) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if !session.active()
                    || components::has_dialog(window, cx)
                    || this
                        .model()
                        .is_none_or(|model| model.read(cx).session().root() != root)
                {
                    return;
                }
                let launch = Launch {
                    kind: Some(GIT_REMOTE_KIND.to_owned()),
                    values,
                    preview_now: false,
                };
                this.open_publish_wizard(service, launch, window, cx);
            });
        })
        .detach();
    }

    pub(super) fn on_publish_panel_event(
        &mut self,
        event: &PublishPanelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        if matches!(event, PublishPanelEvent::Removed) {
            // The Git panel shows the last publish, which may be the one removed.
            if let Some(git) = self.git() {
                git.update(cx, |git, cx| git.refresh(cx));
            }
            return;
        }
        let Some(service) = self.publish_service(cx) else {
            return;
        };
        if components::has_dialog(window, cx) {
            return;
        }
        let launch = match event {
            PublishPanelEvent::Removed => return,
            PublishPanelEvent::New => Launch {
                kind: None,
                values: None,
                preview_now: false,
            },
            PublishPanelEvent::Publish { kind, values } => Launch {
                kind: Some(kind.clone()),
                values: Some(values.clone()),
                preview_now: false,
            },
            PublishPanelEvent::Preview { kind, values } => Launch {
                kind: Some(kind.clone()),
                values: Some(values.clone()),
                preview_now: true,
            },
        };
        self.open_publish_wizard(service, launch, window, cx);
    }

    fn open_publish_wizard(
        &mut self,
        service: PublishService,
        launch: Launch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !PLUGIN.enabled(cx) {
            return;
        }
        let hooks = self.wizard_hooks(cx);
        let guided = launch.kind.as_deref().filter(|kind| {
            service
                .registry()
                .get(kind)
                .is_some_and(|target| target.capabilities().guided_flow)
        });
        if let Some(kind) = guided {
            (hooks.guided)(kind, window, cx);
            return;
        }
        let wizard = wizard::entity_of(service, launch, hooks, window, cx);
        let weak = wizard.downgrade();
        let retire = weak.clone();
        components::open_guarded_content_dialog(
            window,
            cx,
            i18n::tr("site_publish.title"),
            wizard.into(),
            None,
            None,
            move |_, cx| {
                weak.update(cx, |wizard, _| !wizard.is_busy())
                    .unwrap_or(true)
            },
        );
        self.site_session.track_dialog(window, cx, move |cx| {
            let _ = retire.update(cx, |wizard, cx| {
                wizard.cancel();
                wizard.set_step(wizard::Step::Target);
                cx.notify();
            });
        });
    }

    /// Guided targets start their own flow; a publish refreshes the Git and
    /// Publish panels.
    fn wizard_hooks(&self, cx: &gpui::App) -> Hooks {
        let git = self.git().map(Entity::downgrade);
        let panel = self.open.as_ref().map(|open| open.publish.downgrade());
        Hooks {
            session: self.site_session.clone(),
            tasks: self
                .open
                .as_ref()
                .map(|open| open.status.read(cx).tasks().downgrade()),
            guided: Rc::new(|kind, window, cx| {
                if kind == GITHUB_PAGES_KIND {
                    window.dispatch_action(Box::new(crate::github::PublishDocsSite), cx);
                }
            }),
            published: Rc::new(move |cx| {
                if let Some(git) = &git {
                    let _ = git.update(cx, |git, cx| git.refresh(cx));
                }
                if let Some(panel) = &panel {
                    let _ = panel.update(cx, |panel, cx| panel.refresh(cx));
                }
            }),
        }
    }

    /// The publish service of the open workspace.
    fn publish_service(&self, cx: &mut Context<Self>) -> Option<PublishService> {
        let model = self.model()?;
        let session = model.read(cx).session();
        let push = match self.settings_manager().read(cx).settings().git.push_command {
            pica_settings::PushCommand::Push => PushCommand::Push,
            pica_settings::PushCommand::SendPack => PushCommand::SendPack,
        };
        let git = GitConfig::system()
            .with_push(push)
            .with_timeouts(Timeouts::site_publish());
        Some(service(
            session.root().to_path_buf(),
            *session.config(),
            self.export.environment(),
            git,
        ))
    }
}

/// The targets Pica ships, shared by the Publish panel and every publish.
pub(crate) fn registry() -> Arc<Registry> {
    static REGISTRY: OnceLock<Arc<Registry>> = OnceLock::new();
    Arc::clone(REGISTRY.get_or_init(|| Arc::new(Registry::builtin())))
}

/// Secrets entered while the app runs. There is no system keychain store yet,
/// so they stay in memory and are gone when the app quits (ADR 0010).
fn credentials() -> Arc<dyn CredentialStore> {
    static CREDENTIALS: OnceLock<Arc<MemoryCredentials>> = OnceLock::new();
    let store = CREDENTIALS.get_or_init(|| Arc::new(MemoryCredentials::new()));
    Arc::clone(store) as Arc<dyn CredentialStore>
}

/// The publish service of the workspace at `root`.
pub(crate) fn service(
    root: PathBuf,
    config: WorkspaceConfig,
    environment: Arc<dyn ExportEnvironment>,
    git: GitConfig,
) -> PublishService {
    let context = PublishContext {
        root,
        config,
        environment,
        git,
        credentials: credentials(),
    };
    PublishService::new(registry(), context)
}

/// The last successful Git remote publish of a workspace, as the Git panel,
/// the settings page and "Publish website…" show and reuse it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Publication {
    /// The target in the publish state.
    pub id: TargetId,
    /// Where it went, described from the checked settings.
    pub title: String,
    /// The site's address, when it is a web link.
    pub url: Option<String>,
    /// When, in Unix seconds.
    pub at: u64,
    /// The settings, restored for a new run.
    pub values: ConfigValues,
}

/// The last Git remote publish remembered in the workspace's publish state,
/// when its settings are still valid.
pub(crate) fn last_publication(root: &Path) -> Option<Publication> {
    let state = StateStore::new(root, WorkspaceConfig::default())
        .load()
        .ok()?;
    let record = state.latest(GIT_REMOTE_KIND)?;
    let last = record.last.as_ref()?;
    let restored = registry().restore(&record.kind, &record.values).ok()?;
    Some(Publication {
        id: record.id.clone(),
        title: restored.title,
        url: last.url.clone().filter(|url| is_site_link(url)),
        at: last.at,
        values: restored.values,
    })
}

/// Forgets a remembered publish target, and the record of earlier versions,
/// so that nothing is filled in from it again.
pub(crate) fn forget_publication(root: &Path, id: &TargetId) -> Result<(), StateError> {
    StateStore::new(root, WorkspaceConfig::default()).remove(id)
}

pub(crate) fn publication_age(publication: &Publication) -> SharedString {
    age_text(publication.at)
}

/// "5 minutes ago" for a time in Unix seconds.
pub(crate) fn age_text(at: u64) -> SharedString {
    let age = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .saturating_sub(at);
    let (key, amount) = if age >= 86_400 {
        ("site_publish.days_ago", age / 86_400)
    } else if age >= 3_600 {
        ("site_publish.hours_ago", age / 3_600)
    } else if age >= 60 {
        ("site_publish.minutes_ago", age / 60)
    } else {
        return i18n::tr("site_publish.just_now");
    };
    i18n::text(key, &[("count".to_owned(), amount.to_string())], "")
}

#[cfg(test)]
mod tests;
