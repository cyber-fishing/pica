//! The "Manage…" dialog: a tree of checkboxes over the workspace's Markdown
//! documents. Saving rewrites `.pica-site.toml` through `pica-workspace`; the
//! caller then refreshes whatever preview it showed.

use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, div, px, uniform_list,
};
use pica_workspace::{SiteConfigSnapshot, WorkspaceConfig, WorkspaceError, WorkspaceSession};

use super::model::{Check, Lock, ManageTree};
use crate::components::{self, Button, Checkbox, ToastKind};
use crate::i18n;
use crate::shell::site_export::args;
use crate::shell::site_publish::SiteSession;
use crate::theme::Theme;

/// The height of the scrolling tree.
const LIST_HEIGHT: f32 = 320.0;
/// The indentation of one folder level.
const INDENT: f32 = 16.0;

/// What runs after the list was saved.
type AfterSave = Rc<dyn Fn(&mut Window, &mut App)>;

/// Opens the dialog for the workspace at `root`; `on_saved` runs once the
/// choices are written. A workspace that cannot be read, or a corrupt
/// `.pica-site.toml`, is reported in a toast instead.
pub(crate) fn open(
    window: &mut Window,
    cx: &mut App,
    root: &Path,
    config: WorkspaceConfig,
    site: SiteSession,
    on_saved: impl Fn(&mut Window, &mut App) + 'static,
) {
    if !site.active() || components::has_dialog(window, cx) {
        return;
    }
    let (session, snapshot, tree) = match load(root, config) {
        Ok(loaded) => loaded,
        Err(error) => {
            let message = i18n::text(
                "site_visibility.manage_failed",
                &args(&[("message", error.to_string())]),
                "The website list could not be read.",
            );
            components::toast(window, cx, ToastKind::Error, message);
            return;
        }
    };
    let on_saved: AfterSave = Rc::new(on_saved);
    let view = cx.new(|_| ManageView {
        session,
        snapshot,
        tree,
        error: None,
        on_saved,
        site: site.clone(),
    });
    components::open_content_dialog(
        window,
        cx,
        i18n::tr("site_visibility.manage_title"),
        view.into(),
        |_, _| {},
    );
    site.track_dialog(window, cx, |_| {});
}

/// The workspace's documents, its list and the documents its front matter
/// hides.
fn load(
    root: &Path,
    config: WorkspaceConfig,
) -> Result<(WorkspaceSession, SiteConfigSnapshot, ManageTree), WorkspaceError> {
    let session = WorkspaceSession::open(root, config)?;
    let snapshot = session.site_config()?;
    let paths = session.markdown_files()?;
    let front: HashSet<String> = paths
        .iter()
        .filter(|path| session.front_matter_hides(path))
        .map(|path| path.as_str().to_owned())
        .collect();
    let files: Vec<String> = paths.iter().map(|path| path.as_str().to_owned()).collect();
    let tree = ManageTree::new(&files, snapshot.visibility.clone(), front);
    Ok((session, snapshot, tree))
}

struct ManageView {
    session: WorkspaceSession,
    /// The list as it was when the dialog opened: saving refuses to overwrite a
    /// file that changed since.
    snapshot: SiteConfigSnapshot,
    tree: ManageTree,
    error: Option<SharedString>,
    on_saved: AfterSave,
    site: SiteSession,
}

impl ManageView {
    fn toggle(&mut self, index: usize, cx: &mut Context<Self>) {
        self.tree.toggle(index);
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.site.active() {
            return;
        }
        match self
            .session
            .save_site_visibility(&self.snapshot, self.tree.visibility())
        {
            Ok(()) => {
                components::close_dialog(window, cx);
                let after = Rc::clone(&self.on_saved);
                after(window, cx);
            }
            Err(error) => {
                self.error = Some(i18n::text(
                    "site_visibility.write_failed",
                    &args(&[("message", error.to_string())]),
                    "The website list could not be saved.",
                ));
                cx.notify();
            }
        }
    }

    fn row(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let row = &self.tree.rows()[index];
        let check = self.tree.check(index);
        let lock = self.tree.lock(index);
        let name = if row.folder {
            format!("{}/", row.name)
        } else {
            row.name.clone()
        };
        let view = cx.entity();
        let mut checkbox = Checkbox::new(("site-manage-row", index))
            .checked(check == Check::Shown)
            .mixed(check == Check::Mixed)
            .disabled(lock.is_some())
            .label(name)
            .on_change(move |_, _, cx| view.update(cx, |this, cx| this.toggle(index, cx)));
        if let Some(lock) = lock {
            checkbox = checkbox.tooltip(lock_text(&lock));
        }
        div()
            .h(px(Theme::current(cx).shell.row_height))
            .pl(px(row.depth as f32 * INDENT))
            .flex()
            .items_center()
            .child(checkbox)
            .into_any_element()
    }
}

/// Why a checkbox is greyed out.
fn lock_text(lock: &Lock) -> SharedString {
    match lock {
        Lock::FrontMatter => i18n::tr("site_visibility.locked_front_matter"),
        Lock::Folder(folder) => i18n::text(
            "site_visibility.locked_folder",
            &args(&[("folder", folder.clone())]),
            "A folder above it is hidden.",
        ),
    }
}

impl Render for ManageView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let summary = i18n::text(
            "site_visibility.summary",
            &args(&[("count", self.tree.hidden_count().to_string())]),
            "Some documents are not published.",
        );
        let list = uniform_list(
            "site-manage-rows",
            self.tree.rows().len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                range.map(|index| this.row(index, cx)).collect::<Vec<_>>()
            }),
        )
        .h(px(LIST_HEIGHT));
        let footer = div()
            .flex()
            .justify_end()
            .gap(px(shell.space_sm))
            .child(
                Button::new("site-manage-cancel")
                    .label(i18n::tr("site_visibility.cancel"))
                    .on_click(|_, window, cx| components::close_dialog(window, cx)),
            )
            .child(
                Button::new("site-manage-save")
                    .label(i18n::tr("site_visibility.save"))
                    .primary()
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            );
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(shell.space_md))
            .min_w_0()
            .child(
                div()
                    .text_size(px(shell.ui_font_size))
                    .text_color(shell.text_muted)
                    .child(summary),
            )
            .child(list);
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .text_size(px(shell.ui_font_size))
                    .text_color(shell.danger)
                    .child(error.clone()),
            );
        }
        body.child(footer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site_visibility::model::Check;

    #[test]
    fn the_dialog_reads_the_list_and_the_front_matter_and_saving_writes_the_list() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::create_dir_all(dir.path().join("笔记 本")).expect("folder");
        std::fs::write(
            dir.path().join("笔记 本/草稿 🙂.md"),
            "---\ndraft: true\n---\nx\n",
        )
        .expect("draft");
        std::fs::write(dir.path().join("笔记 本/正文.md"), "# 正文\n").expect("page");
        std::fs::write(
            dir.path().join(".pica-site.toml"),
            "hidden = [\"top.md\"]\n",
        )
        .expect("list");
        std::fs::write(dir.path().join("top.md"), "# top\n").expect("top");
        let (session, snapshot, mut tree) =
            load(dir.path(), WorkspaceConfig::default()).expect("load");
        assert_eq!(tree.hidden_count(), 2);
        let folder = tree
            .rows()
            .iter()
            .position(|row| row.path == "笔记 本")
            .expect("row");
        assert_eq!(
            tree.check(folder),
            Check::Shown,
            "the draft is not the folder's to decide"
        );
        tree.toggle(folder);
        session
            .save_site_visibility(&snapshot, tree.visibility())
            .expect("write");
        let text = std::fs::read_to_string(dir.path().join(".pica-site.toml")).expect("file");
        let saved = pica_workspace::SiteVisibility::parse(&text).expect("valid");
        assert_eq!(saved.entries().collect::<Vec<_>>(), ["top.md", "笔记 本/"]);
        std::fs::write(
            dir.path().join(".pica-site.toml"),
            "hidden = [\"other.md\"]\n",
        )
        .expect("changed elsewhere");
        assert!(matches!(
            session.save_site_visibility(&snapshot, tree.visibility()),
            Err(WorkspaceError::SiteConfigChanged { .. })
        ));
    }

    #[test]
    fn a_corrupt_list_is_refused_when_the_dialog_loads() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join(".pica-site.toml"), "hidden = [").expect("list");
        assert!(matches!(
            load(dir.path(), WorkspaceConfig::default()),
            Err(WorkspaceError::InvalidSiteConfig { .. })
        ));
    }
}
