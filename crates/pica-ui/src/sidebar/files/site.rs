//! The Files panel's view of which documents the website shows (#231): the
//! hidden marker on rows, and hiding or showing one entry through
//! `.pica-site.toml`. The document itself is never touched.

use std::collections::HashMap;

use gpui::{App, Context, SharedString, Window};
use pica_workspace::{
    EntryKind, SiteVisibility, WorkspacePath, WorkspaceSession, page_hidden_by_front_matter,
};

use super::FilesPanel;
use crate::components::{self, ToastKind};
use crate::i18n;
use crate::shell::site_export::args;
use crate::site_visibility::Reason;

/// What the panel knows about the website's list.
#[derive(Debug, Default)]
pub(super) struct SiteMarks {
    list: SiteVisibility,
    /// Whether the front matter of a document on disk hides it, until the
    /// next refresh.
    front_matter: HashMap<WorkspacePath, bool>,
    /// Why the list could not be read; while it is set the panel cannot say
    /// what is hidden and shows this instead of pretending nothing is.
    error: Option<String>,
}

impl SiteMarks {
    /// Reads `.pica-site.toml`. A corrupt file is kept as an error state; the
    /// export and publish refuse it too.
    pub(super) fn load(session: &WorkspaceSession) -> Self {
        let (list, error) = match session.site_visibility() {
            Ok(list) => (list, None),
            Err(error) => (SiteVisibility::default(), Some(error.to_string())),
        };
        Self {
            list,
            front_matter: HashMap::new(),
            error,
        }
    }
}

impl FilesPanel {
    /// Reads `.pica-site.toml` again and forgets the cached front matter.
    pub(super) fn reload_site_marks(&mut self, cx: &App) {
        self.site = if crate::shell::site_publish::PLUGIN.enabled(cx) {
            SiteMarks::load(self.model.read(cx).session())
        } else {
            SiteMarks::default()
        };
    }

    pub(crate) fn refresh_site_marks(&mut self, cx: &mut Context<Self>) {
        self.reload_site_marks(cx);
        cx.notify();
    }

    /// The banner text while `.pica-site.toml` cannot be read.
    #[must_use]
    pub fn site_config_error(&self) -> Option<SharedString> {
        let message = self.site.error.clone()?;
        Some(i18n::text(
            "site_visibility.config_error",
            &args(&[("message", message)]),
            ".pica-site.toml cannot be read.",
        ))
    }

    /// Whether the website leaves out the entry at `path`, by its front
    /// matter, by `.pica-site.toml` or through a folder above it.
    pub fn hidden_on_website(&mut self, path: &WorkspacePath, kind: EntryKind, cx: &App) -> bool {
        self.site_reason(path, kind, cx).is_some()
    }

    /// Why the website leaves out the entry at `path`, `None` when it shows it.
    pub(super) fn site_reason(
        &mut self,
        path: &WorkspacePath,
        kind: EntryKind,
        cx: &App,
    ) -> Option<Reason> {
        if !crate::shell::site_publish::PLUGIN.enabled(cx) {
            return None;
        }
        let front_matter = kind == EntryKind::Markdown && self.front_matter_hides(path, cx);
        Reason::of(&self.site.list, path.as_str(), front_matter)
    }

    /// Open documents are judged by their text in the editor, others by the
    /// start of the file on disk.
    fn front_matter_hides(&mut self, path: &WorkspacePath, cx: &App) -> bool {
        let model = self.model.read(cx);
        let open = model
            .session()
            .find_open(path)
            .and_then(|id| model.document(id));
        if let Some(document) = open {
            return page_hidden_by_front_matter(document.syntax(), document.text());
        }
        let session = model.session();
        *self
            .site
            .front_matter
            .entry(path.clone())
            .or_insert_with(|| session.front_matter_hides(path))
    }

    /// Hides the entry from the website, or shows it again, as its state says.
    /// An entry hidden by its front matter or by a folder above it is
    /// explained instead, because `.pica-site.toml` cannot show it.
    pub fn toggle_site_visibility(
        &mut self,
        path: &WorkspacePath,
        kind: EntryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !crate::shell::site_publish::PLUGIN.enabled(cx)
            || !matches!(kind, EntryKind::Markdown | EntryKind::Directory)
        {
            return;
        }
        let reason = self.site_reason(path, kind, cx);
        if let Some(blocker) = reason.as_ref().and_then(Reason::blocker) {
            components::toast(window, cx, ToastKind::Info, blocker);
            return;
        }
        let hide = reason.is_none();
        let written =
            self.model
                .read(cx)
                .session()
                .set_site_hidden(path, kind == EntryKind::Directory, hide);
        match written {
            Ok(list) => {
                self.site.list = list;
                self.error = None;
            }
            Err(error) => {
                let message = i18n::text(
                    "site_visibility.write_failed",
                    &args(&[("message", error.to_string())]),
                    "The website list could not be saved.",
                );
                components::toast(window, cx, ToastKind::Error, message.clone());
                self.error = Some(message);
            }
        }
        cx.notify();
    }
}
