//! Names and themes of published sites: what the user is choosing, and
//! applying it to the pages already on the branch.
//!
//! The choice lives in one file on the branch, so it is the same on every
//! computer. A preview is the staged branch itself, opened before anything is
//! pushed.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pica_export::{
    CUSTOM_CSS_MAX_BYTES, CUSTOM_THEMES_MAX, CustomTheme, DocsAppearance, DocsSite, ExportError,
    SITE_THEMES, SiteLook, is_hex_color,
};
use pica_git::{CancelToken, GitError, PublishPlan, Publisher, PushCommand};
use pica_publish::{branch_appearance, change_appearance, dress_page};
use rune::TextEdit;

use crate::i18n;

use super::super::docs_site::TempStagingDir;
use super::super::repo_link::{describe_git_error, explain_account_error};
use super::super::service::{AccountError, GitHubService};
use super::ops::git_config;
use super::{GitHubManagerState, ManagerBanner, ManagerEvent, OverviewBuilder};

/// What the right side of the Sites tab shows for a site.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::github_panel) enum SitePanel {
    #[default]
    Look,
    Files,
}

/// The fields of the custom theme being edited; without an id, none is.
#[derive(Default)]
pub(in crate::github_panel) struct ThemeEditor {
    pub id: String,
    pub base: String,
    pub name: TextEdit,
    pub background: TextEdit,
    pub accent: TextEdit,
    pub css: TextEdit,
}

impl ThemeEditor {
    fn of(theme: &CustomTheme) -> Self {
        Self {
            id: theme.id.clone(),
            base: theme.base.clone(),
            name: TextEdit::new(&theme.name),
            background: TextEdit::new(&theme.background),
            accent: TextEdit::new(&theme.accent),
            css: TextEdit::new(&theme.css),
        }
    }

    pub(super) fn theme(&self) -> CustomTheme {
        CustomTheme {
            id: self.id.clone(),
            name: self.name.text.trim().to_owned(),
            base: self.base.clone(),
            background: self.background.text.trim().to_owned(),
            accent: self.accent.text.trim().to_owned(),
            css: self.css.text.to_string(),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        !self.id.is_empty()
    }

    /// Why the theme cannot be used yet.
    pub(super) fn problem(&self) -> Option<String> {
        let theme = self.theme();
        let bad = |color: &str| !color.is_empty() && !is_hex_color(color);
        if bad(&theme.background) || bad(&theme.accent) {
            Some(i18n::tr("github_manager.look_bad_color"))
        } else if !theme.background_fits() {
            Some(i18n::tr("github_manager.look_bad_background"))
        } else if theme.css.len() > CUSTOM_CSS_MAX_BYTES {
            Some(i18n::tr("github_manager.look_css_too_long"))
        } else {
            None
        }
    }
}

/// The looks on the branch and the user's unsaved changes to them.
#[derive(Default)]
pub(in crate::github_panel) struct LookState {
    saved: DocsAppearance,
    draft: DocsAppearance,
    /// Why the looks cannot be changed: the file on the branch is unusable.
    pub(super) blocked: Option<String>,
    /// The docs home is selected instead of a site.
    pub(super) home: bool,
    pub(super) panel: SitePanel,
    pub(in crate::github_panel) title: TextEdit,
    pub(in crate::github_panel) editor: ThemeEditor,
    /// The page of a finished preview.
    pub(super) preview: Option<String>,
}

/// How applying looks ended.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::github_panel) enum LookOutcome {
    /// Someone changed the looks since they were loaded; nothing was done.
    ChangedElsewhere(Box<DocsAppearance>),
    Applied {
        /// Sites that must be published again before a theme shows.
        outdated: Vec<String>,
        /// The staged branch, when only a preview was asked for.
        staged: PathBuf,
    },
}

impl GitHubManagerState {
    /// Whether the branch has a docs home, rather than one site at its root.
    pub(super) fn has_home_entry(&self) -> bool {
        !self.sites.is_empty() && self.sites.iter().all(|site| site.folder.is_some())
    }

    /// What the look panel is about: a site folder, or `None` for the root.
    pub(super) fn look_folder(&self) -> Option<&str> {
        if self.look.home {
            return None;
        }
        self.selected_site
            .and_then(|idx| self.sites.get(idx))
            .and_then(|site| site.folder.as_deref())
    }

    fn look_of<'a>(&self, looks: &'a mut DocsAppearance) -> &'a mut SiteLook {
        match self.look_folder() {
            Some(folder) => looks.sites.entry(folder.to_owned()).or_default(),
            None => &mut looks.home,
        }
    }

    /// The looks as they would be saved now, with every open field.
    pub(in crate::github_panel) fn look_draft(&self) -> DocsAppearance {
        let mut draft = self.look.draft.clone();
        self.look_of(&mut draft).title = self.look.title.text.trim().to_owned();
        let editor = &self.look.editor;
        if let Some(theme) = draft.themes.iter_mut().find(|t| t.id == editor.id) {
            *theme = editor.theme();
        }
        draft.normalize();
        draft
    }

    pub(in crate::github_panel) fn look_dirty(&self) -> bool {
        self.look_draft() != self.look.saved
    }

    /// Selects a site, or the docs home, keeping what was typed so far.
    pub(in crate::github_panel) fn show_site(&mut self, site: Option<usize>) {
        if self.look.editor.problem().is_some() {
            return;
        }
        self.look.draft = self.look_draft();
        self.look.editor = ThemeEditor::default();
        self.look.preview = None;
        self.look.home = site.is_none();
        if site.is_some() {
            self.selected_site = site;
        }
        self.confirm = None;
        self.load_title();
    }

    fn load_title(&mut self) {
        let mut draft = self.look.draft.clone();
        self.look.title = TextEdit::new(&self.look_of(&mut draft).title);
    }

    /// The theme chosen for the selected page; empty when a site follows the
    /// docs home.
    pub(super) fn chosen_theme(&self) -> String {
        let mut draft = self.look.draft.clone();
        let chosen = self.look_of(&mut draft).theme.clone();
        let folder = self.look_folder();
        if chosen.is_empty() && folder.is_some() {
            return chosen;
        }
        draft.theme_of(folder).to_owned()
    }

    pub(super) fn custom_themes(&self) -> &[CustomTheme] {
        &self.look.draft.themes
    }

    pub(in crate::github_panel) fn pick_theme(&mut self, id: &str) {
        if self.look.editor.is_open() && self.look.editor.id == id {
            return;
        }
        if self.look.editor.problem().is_some() {
            return;
        }
        let mut draft = self.look_draft();
        self.look_of(&mut draft).theme = id.to_owned();
        self.look.editor = draft
            .themes
            .iter()
            .find(|theme| theme.id == id)
            .map(ThemeEditor::of)
            .unwrap_or_default();
        self.look.draft = draft;
        self.look.preview = None;
    }

    /// Adds a theme based on the one in use and starts editing it.
    pub(in crate::github_panel) fn new_theme(&mut self) {
        let mut draft = self.look_draft();
        if draft.themes.len() >= CUSTOM_THEMES_MAX {
            return;
        }
        let current = draft.theme_of(self.look_folder()).to_owned();
        let base = SITE_THEMES
            .iter()
            .find(|theme| theme.id == current)
            .map_or_else(|| "classic".to_owned(), |theme| theme.id.to_owned());
        let number = (1..)
            .find(|n| draft.themes.iter().all(|t| t.id != format!("custom-{n}")))
            .unwrap_or(1);
        let id = format!("custom-{number}");
        draft.themes.push(CustomTheme {
            id: id.clone(),
            name: i18n::tr_fmt!("github_manager.look_custom_name", number => number),
            base,
            ..CustomTheme::default()
        });
        self.look.draft = draft;
        self.pick_theme(&id);
    }

    /// Removes the theme being edited; pages using it follow the home again.
    pub(in crate::github_panel) fn delete_theme(&mut self) {
        let editor = std::mem::take(&mut self.look.editor);
        if !editor.is_open() {
            return;
        }
        let mut draft = self.look_draft();
        draft.themes.retain(|theme| theme.id != editor.id);
        for look in std::iter::once(&mut draft.home).chain(draft.sites.values_mut()) {
            if look.theme == editor.id {
                look.theme.clear();
            }
        }
        self.look.draft = draft;
        self.look.preview = None;
    }

    pub(in crate::github_panel) fn revert_look(&mut self) {
        self.look.draft = self.look.saved.clone();
        self.look.editor = ThemeEditor::default();
        self.look.preview = None;
        self.load_title();
    }

    /// Takes the looks just read from the branch. Unsaved changes are kept.
    pub(super) fn look_loaded(&mut self, looks: Result<DocsAppearance, String>) {
        if !self.has_home_entry() {
            self.look.home = false;
        }
        match looks {
            Ok(looks) => {
                self.look.blocked = None;
                if self.look.draft == self.look.saved && !self.look.editor.is_open() {
                    self.look.saved = looks;
                    self.revert_look();
                }
            }
            Err(reason) => {
                self.look.saved = DocsAppearance::default();
                self.look.blocked = Some(reason);
                self.revert_look();
            }
        }
    }

    /// Applies the chosen looks to the branch, or only stages a preview.
    pub(in crate::github_panel) fn apply_look(
        &mut self,
        service: Arc<dyn GitHubService>,
        push: bool,
    ) {
        let Some(summary) = self.sites_pages.clone() else {
            return;
        };
        let invalid = self.look.editor.problem().is_some();
        if self.busy || invalid || self.look.blocked.is_some() {
            return;
        }
        self.busy = true;
        self.banner = None;
        self.look.preview = None;
        let generation = self.generation;
        let before = self.look.saved.clone();
        let after = self.look_draft();
        let folder = self.look_folder().map(str::to_owned);
        let cache_dir = self.cache_dir();
        let push_command = self.push_command();
        let overview = self.overview_builder();
        let cancel = self.cancel.clone();
        let _ = self.events.spawn_send("gh-mgr-look", move || {
            let (result, auth_error) = restyle(
                service.as_ref(),
                &Restyle {
                    cache_dir: &cache_dir,
                    repo_url: &summary.clone_url,
                    owner: &summary.owner,
                    branch: &summary.branch,
                    before: &before,
                    after: &after,
                    push,
                    push_command,
                    overview: &overview,
                },
                &cancel,
            );
            ManagerEvent::LookApplied {
                generation,
                pushed: push,
                folder,
                looks: Box::new(after),
                result,
                auth_error,
            }
        });
    }

    pub(super) fn look_applied(
        &mut self,
        pushed: bool,
        folder: Option<String>,
        looks: DocsAppearance,
        outcome: LookOutcome,
        service: &Arc<dyn GitHubService>,
    ) {
        match outcome {
            LookOutcome::ChangedElsewhere(current) => {
                self.look.saved = *current;
                self.revert_look();
                self.banner = Some(ManagerBanner::Warning(i18n::tr(
                    "github_manager.look_changed_elsewhere",
                )));
            }
            LookOutcome::Applied { outdated, staged } => {
                if pushed {
                    // Whatever was typed meanwhile stays an unsaved change.
                    self.look.saved = looks;
                    self.refresh_sites(Arc::clone(service));
                } else {
                    let page = folder
                        .map_or_else(|| staged.clone(), |folder| staged.join(folder))
                        .join("index.html");
                    self.look.preview = url::Url::from_file_path(page).ok().map(String::from);
                }
                self.banner = if !outdated.is_empty() {
                    let names: Vec<String> = outdated
                        .into_iter()
                        .map(|folder| {
                            if folder.is_empty() {
                                i18n::tr("github_manager.sites_root_site")
                            } else {
                                folder
                            }
                        })
                        .collect();
                    Some(ManagerBanner::Warning(i18n::tr_fmt!(
                        "github_manager.look_outdated",
                        sites => names.join("、")
                    )))
                } else {
                    pushed.then(|| ManagerBanner::Success(i18n::tr("github_manager.look_applied")))
                };
            }
        }
    }
}

struct Restyle<'a> {
    cache_dir: &'a Path,
    repo_url: &'a str,
    owner: &'a str,
    branch: &'a str,
    before: &'a DocsAppearance,
    after: &'a DocsAppearance,
    push: bool,
    push_command: PushCommand,
    overview: &'a OverviewBuilder,
}

fn restyle(
    service: &dyn GitHubService,
    request: &Restyle<'_>,
    cancel: &CancelToken,
) -> (Result<LookOutcome, String>, Option<AccountError>) {
    let auth = match service.git_auth() {
        Ok(auth) => auth,
        Err(err) => return (Err(explain_account_error(&err)), Some(err)),
    };
    let publisher = Publisher::new(git_config(request.push_command));
    let run = || -> Result<LookOutcome, HomeError> {
        let mut plan = publisher.plan_edit(
            request.cache_dir,
            request.repo_url,
            request.branch,
            auth.as_ref(),
            cancel,
        )?;
        match branch_appearance(&publisher, &plan)? {
            Ok(current) if current == *request.before => {}
            Ok(current) => return Ok(LookOutcome::ChangedElsewhere(Box::new(current))),
            Err(error) => return Err(HomeError::Appearance(error.to_string())),
        }
        let outdated =
            change_appearance(&publisher, &mut plan, request.before, request.after, cancel)?;
        if publisher.has_overview(&plan)? {
            refresh_home(
                &publisher,
                &mut plan,
                request.after,
                request.owner,
                request.overview,
                cancel,
            )?;
        }
        if request.push {
            publisher.push(&plan, cancel, auth.as_ref())?;
        }
        Ok(LookOutcome::Applied {
            outdated,
            staged: plan.staged_dir().to_path_buf(),
        })
    };
    (run().map_err(|err| err.describe()), None)
}

/// Why the docs home could not be rendered again.
pub(super) enum HomeError {
    Git(GitError),
    Export(ExportError),
    Appearance(String),
}

impl From<GitError> for HomeError {
    fn from(error: GitError) -> Self {
        Self::Git(error)
    }
}

impl HomeError {
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Git(err) => describe_git_error(err),
            Self::Export(err) => err.to_string(),
            Self::Appearance(reason) => reason.clone(),
        }
    }
}

/// Renders the docs home for the sites now in `plan`, with its chosen look.
pub(super) fn refresh_home(
    publisher: &Publisher,
    plan: &mut PublishPlan,
    looks: &DocsAppearance,
    owner: &str,
    overview: &OverviewBuilder,
    cancel: &CancelToken,
) -> Result<(), HomeError> {
    let sites = publisher
        .sites_in_plan(plan)?
        .into_iter()
        .map(|site| DocsSite {
            folder: site.folder,
            summary: site.summary,
        })
        .collect();
    let work = TempStagingDir::create("pica-docs-overview").map_err(GitError::from)?;
    let default_title = i18n::tr_fmt!("github.docs_index_title", login => owner);
    let title = looks.home_title().unwrap_or(&default_title);
    overview
        .build(work.path(), title, sites)
        .map_err(HomeError::Export)?;
    dress_page(work.path(), &looks.stylesheet(None)).map_err(GitError::from)?;
    publisher.refresh_overview(plan, work.path(), cancel)?;
    Ok(())
}

#[cfg(test)]
impl GitHubManagerState {
    /// Shows two published sites without a remote.
    pub(in crate::github_panel) fn seed_sites(&mut self) {
        self.tab = super::ManagerTab::Sites;
        self.sites = ["nav", "文档 😀"]
            .map(|folder| pica_git::RemotePublishedSite {
                folder: Some(folder.to_owned()),
                title: Some(folder.to_owned()),
                pages_count: Some(1),
                files: vec!["index.html".to_owned()],
                has_site_json: true,
            })
            .to_vec();
        self.selected_site = Some(0);
        self.look_loaded(Ok(DocsAppearance::default()));
    }
}

#[cfg(test)]
#[path = "look_tests.rs"]
mod tests;
