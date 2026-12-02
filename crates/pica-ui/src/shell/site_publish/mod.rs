//! Publishing from the workbench: the entry points (Files menu, command
//! palette, Git panel and the Publish panel) all open the same wizard.

mod form;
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
    ConfigValues, CredentialStore, GIT_REMOTE_KIND, GITHUB_PAGES_KIND, GitRemoteTarget,
    MemoryCredentials, PublishContext, PublishService, Registry,
};
use pica_workspace::WorkspaceConfig;

use super::WorkbenchView;
use crate::components;
use crate::i18n;
use crate::sidebar::PublishPanelEvent;
use wizard::{Hooks, Launch};

gpui::actions!(pica_site, [PublishSite]);

impl WorkbenchView {
    /// "Publish website…": the wizard at the Git remote settings, filled with
    /// what the last publish used.
    pub(super) fn publish_site(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(service) = self.publish_service(cx) else {
            self.report(i18n::tr("site_export.no_workspace"), cx);
            return;
        };
        if components::has_dialog(window, cx) {
            return;
        }
        let root = service.context().root.clone();
        cx.spawn_in(window, async move |this, cx| {
            let read_root = root.clone();
            let values = cx
                .background_executor()
                .spawn(async move { remembered_git_values(&read_root) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if components::has_dialog(window, cx)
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
        let Some(service) = self.publish_service(cx) else {
            return;
        };
        if components::has_dialog(window, cx) {
            return;
        }
        let launch = match event {
            PublishPanelEvent::New => Launch {
                kind: None,
                values: None,
                preview_now: false,
            },
            PublishPanelEvent::Publish(target) | PublishPanelEvent::Preview(target) => Launch {
                kind: Some(target.kind.clone()),
                values: Some(target.values.clone()),
                preview_now: matches!(event, PublishPanelEvent::Preview(_)),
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
        let hooks = self.wizard_hooks();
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
    }

    /// Guided targets start their own flow; a publish refreshes the Git and
    /// Publish panels.
    fn wizard_hooks(&self) -> Hooks {
        let git = self.git().map(Entity::downgrade);
        let panel = self.open.as_ref().map(|open| open.publish.downgrade());
        Hooks {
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

/// The settings of the last Git remote publish, as remembered for the Git
/// panel and the settings page (which can clear them), when still valid.
fn remembered_git_values(root: &Path) -> Option<ConfigValues> {
    pica_settings::SitePublishRecord::load(root)
        .and_then(|record| GitRemoteTarget::values_from_record(&record))
}

pub(crate) fn last_publication(root: &Path) -> Option<pica_settings::SitePublishRecord> {
    pica_settings::SitePublishRecord::load(root)
        .filter(|record| GitRemoteTarget::values_from_record(record).is_some())
}

pub(crate) fn publication_age(record: &pica_settings::SitePublishRecord) -> SharedString {
    age_text(record.published_at)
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
