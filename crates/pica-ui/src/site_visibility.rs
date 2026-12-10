//! Static-site visibility manager (`site_publishing` plugin) for `pica-ui`.
//!
//! Wraps [`pica_workbench::site_visibility::ManageTree`] inside a frosted
//! [`rune_kit::Dialog`] with a virtualized [`rune::El::virtual_rows`] tree of
//! indented folders and Markdown files, tri-state checkboxes
//! ([`Check::Shown`], [`Check::Hidden`], [`Check::Mixed`]), locked frontmatter
//! and hidden-ancestor badges with tooltips, hidden document counter, and
//! atomic optimistic-concurrency `.pica-site.toml` persistence.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::rc::Rc;

use pica_workbench::site_visibility::{Check, Lock, ManageRow, ManageTree};
use pica_workspace::{SiteConfigSnapshot, WorkspaceConfig, WorkspaceError, WorkspaceSession};
use rune::{El, GrowthSpec, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, Checkbox, ControlSize, Dialog, Kit};

use crate::i18n;
use crate::theme::WorkbenchTheme;

/// Element key of the Site Visibility modal dialog.
pub(crate) const SITE_VISIBILITY_DIALOG_KEY: &str = "site-visibility-dialog";
/// Element key of the virtualized scroll viewport.
pub(crate) const SITE_VISIBILITY_SCROLL_KEY: &str = "site-visibility-scroll";
/// Element key of the virtualized rows container.
pub(crate) const SITE_VISIBILITY_ROWS_KEY: &str = "site-visibility-rows";
/// Element key of the Save button.
pub(crate) const SITE_VISIBILITY_SAVE_KEY: &str = "site-visibility-save";
/// Element key of the Cancel button.
pub(crate) const SITE_VISIBILITY_CANCEL_KEY: &str = "site-visibility-cancel";

/// Height of the virtualized scrolling tree in logical points.
const LIST_HEIGHT: f32 = 320.0;
/// Estimated and fixed height of each tree row in logical points.
const ROW_HEIGHT: f32 = 32.0;
/// Horizontal indentation per folder nesting level in logical points.
const INDENT: f32 = 16.0;
/// Width of the Site Visibility dialog in logical points.
const DIALOG_WIDTH: f32 = 520.0;

/// Loads the workspace's Markdown files, `.pica-site.toml` snapshot, and
/// frontmatter-hidden paths into a [`ManageTree`].
///
/// # Errors
///
/// Returns [`WorkspaceError`] if the workspace cannot be opened or listed, or
/// if `.pica-site.toml` is malformed (`WorkspaceError::InvalidSiteConfig`).
pub(crate) fn load_manage_tree(
    root: &Path,
    config: WorkspaceConfig,
) -> Result<(WorkspaceSession, SiteConfigSnapshot, ManageTree), WorkspaceError> {
    let session = WorkspaceSession::open_unwatched(root, config)?;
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

type SiteVisibilityLoadResult = Result<(WorkspaceSession, SiteConfigSnapshot, ManageTree), String>;

/// Interactive state for the Site Visibility checkbox tree dialog.
pub(crate) struct SiteVisibilityDialog {
    open: bool,
    session: Option<WorkspaceSession>,
    /// Snapshot captured when the dialog opened; saving refuses to overwrite
    /// `.pica-site.toml` if another process or editor changed it in the meantime.
    snapshot: Option<SiteConfigSnapshot>,
    tree: Option<ManageTree>,
    error: Option<String>,
    /// Bumped whenever a fresh tree is loaded (used as `virtual_rows_version`).
    tree_generation: u64,
    /// Bumped on every load or toggle.
    revision: u64,
    waker: Option<rune::Waker>,
    load_rx: Option<std::sync::mpsc::Receiver<SiteVisibilityLoadResult>>,
}

impl Default for SiteVisibilityDialog {
    fn default() -> Self {
        Self::new()
    }
}

impl SiteVisibilityDialog {
    /// Creates a closed Site Visibility dialog.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            open: false,
            session: None,
            snapshot: None,
            tree: None,
            error: None,
            tree_generation: 0,
            revision: 0,
            waker: None,
            load_rx: None,
        }
    }

    /// Installs the Rune waker for off-thread loading in live desktop windows.
    pub(crate) fn install_waker(&mut self, waker: rune::Waker) {
        self.waker = Some(waker);
    }

    /// Whether the dialog is currently open.
    #[must_use]
    pub(crate) fn is_open(&self) -> bool {
        self.open
    }

    /// Loads the workspace at `root` and opens the dialog.
    ///
    /// # Errors
    ///
    /// Returns a localized error sentence (`site_visibility.manage_failed`) if
    /// the workspace cannot be read or `.pica-site.toml` is invalid; the dialog
    /// stays closed so the caller can display a toast.
    pub(crate) fn open(&mut self, root: &Path, config: WorkspaceConfig) -> Result<(), String> {
        let (session, snapshot, tree) = load_manage_tree(root, config).map_err(|error| {
            i18n::text(
                "site_visibility.manage_failed",
                &[("message".to_owned(), error.to_string())],
                "The website list could not be read.",
            )
        })?;
        self.session = Some(session);
        self.snapshot = Some(snapshot);
        self.tree = Some(tree);
        self.error = None;
        self.open = true;
        self.tree_generation = self.tree_generation.saturating_add(1);
        self.revision = self.revision.saturating_add(1);
        self.load_rx = None;
        Ok(())
    }

    /// Loads the workspace off-thread in live desktop windows (or synchronously in tests /
    /// headless snapshots) without blocking the UI thread.
    pub(crate) fn open_async(
        &mut self,
        root: std::path::PathBuf,
        config: WorkspaceConfig,
    ) -> Result<(), String> {
        if self.waker.is_none() || cfg!(test) || rune::is_headless() {
            return self.open(&root, config);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.load_rx = Some(rx);
        let waker = self.waker.clone();
        let _ = rune::task::spawn("pica-site-visibility-load", move || {
            let res = load_manage_tree(&root, config).map_err(|error| {
                i18n::text(
                    "site_visibility.manage_failed",
                    &[("message".to_owned(), error.to_string())],
                    "The website list could not be read.",
                )
            });
            let _ = tx.send(res);
            if let Some(w) = waker {
                w();
            }
        });
        Ok(())
    }

    /// Drains any completed off-thread load, returning `(changed, error_toast)`.
    pub(crate) fn poll(&mut self) -> (bool, Option<String>) {
        let Some(rx) = &self.load_rx else {
            return (false, None);
        };
        let Ok(result) = rx.try_recv() else {
            return (false, None);
        };
        self.load_rx = None;
        match result {
            Ok((session, snapshot, tree)) => {
                self.session = Some(session);
                self.snapshot = Some(snapshot);
                self.tree = Some(tree);
                self.error = None;
                self.open = true;
                self.tree_generation = self.tree_generation.saturating_add(1);
                self.revision = self.revision.saturating_add(1);
                (true, None)
            }
            Err(err) => (false, Some(err)),
        }
    }

    /// Closes the dialog and discards unsaved edits.
    pub(crate) fn close(&mut self) {
        self.open = false;
        self.session = None;
        self.snapshot = None;
        self.tree = None;
        self.error = None;
        self.load_rx = None;
    }

    /// Active [`ManageTree`] while open.
    #[must_use]
    pub(crate) fn tree(&self) -> Option<&ManageTree> {
        self.tree.as_ref()
    }

    /// Number of flattened rows currently in the tree.
    #[must_use]
    pub(crate) fn row_count(&self) -> usize {
        self.tree.as_ref().map_or(0, |tree| tree.rows().len())
    }

    /// Number of documents currently excluded from the website.
    #[must_use]
    pub(crate) fn hidden_count(&self) -> usize {
        self.tree.as_ref().map_or(0, ManageTree::hidden_count)
    }

    /// Inline save error message, if the last save attempt failed.
    #[must_use]
    pub(crate) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Toggles row `index` if open and unlocked; returns `true` if toggled.
    pub(crate) fn toggle(&mut self, index: usize) -> bool {
        let Some(tree) = &mut self.tree else {
            return false;
        };
        if index >= tree.rows().len() || tree.lock(index).is_some() {
            return false;
        }
        tree.toggle(index);
        self.error = None;
        self.revision = self.revision.saturating_add(1);
        true
    }

    /// Toggles the row matching workspace-relative `path` if unlocked.
    ///
    /// Virtualized row handlers address items by path rather than index so
    /// handler closures remain safe across remounts.
    pub(crate) fn toggle_path(&mut self, path: &str) -> bool {
        let index = self
            .tree
            .as_ref()
            .and_then(|tree| tree.rows().iter().position(|row| row.path == path));
        match index {
            Some(index) => self.toggle(index),
            None => false,
        }
    }

    /// Atomically writes the edited visibility rules back to `.pica-site.toml`.
    ///
    /// Closes the dialog on success. On failure (including external file
    /// modification), keeps the dialog open and records the localized error in
    /// [`Self::error`].
    ///
    /// # Errors
    ///
    /// Returns the localized save failure sentence (`site_visibility.write_failed`).
    pub(crate) fn save(&mut self) -> Result<(), String> {
        let (Some(session), Some(snapshot), Some(tree)) =
            (&self.session, &self.snapshot, &self.tree)
        else {
            return Ok(());
        };
        match session.save_site_visibility(snapshot, tree.visibility()) {
            Ok(()) => {
                self.close();
                Ok(())
            }
            Err(error) => {
                let message = i18n::text(
                    "site_visibility.write_failed",
                    &[("message".to_owned(), error.to_string())],
                    "The website list could not be saved.",
                );
                self.error = Some(message.clone());
                Err(message)
            }
        }
    }
}

/// Localized summary showing how many documents are excluded from the website.
#[must_use]
pub(crate) fn summary_text(hidden_count: usize) -> String {
    i18n::text(
        "site_visibility.summary",
        &[("count".to_owned(), hidden_count.to_string())],
        "Some documents are not published.",
    )
}

/// Localized tooltip explaining why a row's checkbox is locked.
#[must_use]
pub(crate) fn lock_explanation(lock: &Lock) -> String {
    match lock {
        Lock::FrontMatter => i18n::tr("site_visibility.locked_front_matter"),
        Lock::Folder(folder) => i18n::text(
            "site_visibility.locked_folder",
            &[("folder".to_owned(), folder.clone())],
            "A folder above it is hidden.",
        ),
    }
}

/// Compact badge text identifying the source of a row lock.
#[must_use]
pub(crate) fn lock_badge_label(lock: &Lock) -> String {
    match lock {
        Lock::FrontMatter => i18n::tr("frontmatter.title"),
        Lock::Folder(_) => i18n::tr("files.folder"),
    }
}

/// Deterministic, slash-free key segment for a workspace-relative path.
#[must_use]
pub(crate) fn checkbox_key_for_path(path: &str) -> String {
    format!("site-vis-check-{}", encode_key_segment(path))
}

fn row_key_for_path(path: &str) -> String {
    format!("site-vis-row-{}", encode_key_segment(path))
}

fn encode_key_segment(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '/' => out.push_str("%2F"),
            other => out.push(other),
        }
    }
    out
}

type SiteVisibilitySavedCb<S> = Rc<dyn Fn(&mut S, &mut Tx)>;

/// Host callbacks wired into [`view`].
pub(crate) struct SiteVisibilityActions<S: 'static> {
    /// Invoked after `.pica-site.toml` was saved successfully (e.g. to refresh
    /// an active static-site preview).
    pub on_saved: SiteVisibilitySavedCb<S>,
    /// Invoked when the dialog is dismissed without saving.
    pub on_cancelled: Rc<dyn Fn(&mut S)>,
}

impl<S: 'static> Clone for SiteVisibilityActions<S> {
    fn clone(&self) -> Self {
        Self {
            on_saved: Rc::clone(&self.on_saved),
            on_cancelled: Rc::clone(&self.on_cancelled),
        }
    }
}

/// Mounts the frosted Site Visibility [`Dialog`] into `layer` when open.
///
/// Uses [`El::virtual_rows`] so large workspaces render only visible rows plus
/// overscan while keeping folder indentation, tri-state checkboxes, and lock
/// badges responsive.
pub(crate) fn view<S: 'static>(
    dialog: &SiteVisibilityDialog,
    theme: WorkbenchTheme,
    read: impl for<'a> Fn(&'a S) -> &'a SiteVisibilityDialog + Clone + 'static,
    write: impl for<'a> Fn(&'a mut S) -> &'a mut SiteVisibilityDialog + Clone + 'static,
    actions: SiteVisibilityActions<S>,
    layer: &mut Vec<El>,
) {
    if !dialog.is_open() {
        return;
    }

    let kit = frosted_dialog_kit(theme);
    let hidden = dialog.hidden_count();
    let row_count = dialog.row_count();
    let version = dialog.tree_generation;

    let read_key = read.clone();
    let read_build = read;
    let write_toggle = write.clone();
    let row_kit = kit.clone();

    let virtual_list = col()
        .key(SITE_VISIBILITY_SCROLL_KEY)
        .w_full()
        .h(LIST_HEIGHT)
        .shrink()
        .min_h(120.0)
        .radius(8.0)
        .fill(theme.sunken)
        .border(1.0, theme.rule)
        .px(6.0)
        .py(4.0)
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key(SITE_VISIBILITY_ROWS_KEY)
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows_version(version)
                .virtual_rows(
                    row_count,
                    ROW_HEIGHT,
                    move |state: &S, index: usize| -> Cow<'_, str> {
                        match read_key(state).tree().and_then(|t| t.rows().get(index)) {
                            Some(row_data) => Cow::Owned(row_key_for_path(&row_data.path)),
                            None => Cow::Owned(format!("site-vis-empty-{index}")),
                        }
                    },
                    move |state: &S, index: usize| -> El {
                        let Some(tree) = read_build(state).tree() else {
                            return el().h(ROW_HEIGHT);
                        };
                        let Some(row_data) = tree.rows().get(index) else {
                            return el().h(ROW_HEIGHT);
                        };
                        build_tree_row(
                            row_data,
                            tree.check(index),
                            tree.lock(index),
                            theme,
                            &row_kit,
                            write_toggle.clone(),
                        )
                    },
                ),
        );

    let summary_row = row()
        .key("site-visibility-summary")
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(
            text(summary_text(hidden))
                .font(theme.detail)
                .color(theme.muted)
                .wrap_anywhere()
                .grow(1.0)
                .shrink(),
        )
        .child(
            Badge::new(hidden.to_string())
                .variant(if hidden > 0 {
                    BadgeVariant::Warning
                } else {
                    BadgeVariant::Subtle
                })
                .mono()
                .build(&kit)
                .key("site-visibility-hidden-count"),
        );

    let mut body = col()
        .w_full()
        .gap(12.0)
        .backdrop_blur(14.0)
        .child(summary_row)
        .child(virtual_list);

    if let Some(error) = dialog.error() {
        body = body.child(
            col()
                .key("site-visibility-error")
                .w_full()
                .px(10.0)
                .py(8.0)
                .radius(6.0)
                .fill(theme.error.alpha(if theme.dark { 0.16 } else { 0.09 }))
                .border(1.0, theme.error.alpha(0.4))
                .child(
                    text(error)
                        .font(theme.detail)
                        .color(theme.error)
                        .wrap_anywhere()
                        .w_full(),
                ),
        );
    }

    let close_write = write.clone();
    let close_cancel = Rc::clone(&actions.on_cancelled);
    let cancel_handler = move |state: &mut S| {
        close_write(state).close();
        close_cancel(state);
    };
    let cancel_button_handler = cancel_handler.clone();

    let save_write = write;
    let save_done = Rc::clone(&actions.on_saved);
    let footer = row()
        .gap(8.0)
        .items_center()
        .child(
            Button::new(i18n::tr("site_visibility.cancel"))
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(cancel_button_handler)
                .build(&kit)
                .key(SITE_VISIBILITY_CANCEL_KEY),
        )
        .child(
            Button::new(i18n::tr("site_visibility.save"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Regular)
                .on_press_tx(move |state: &mut S, tx: &mut Tx| {
                    if save_write(state).save().is_ok() {
                        save_done(state, tx);
                    }
                })
                .build(&kit)
                .key(SITE_VISIBILITY_SAVE_KEY),
        );

    Dialog::new(
        SITE_VISIBILITY_DIALOG_KEY,
        i18n::tr("site_visibility.manage_title"),
    )
    .open(true)
    .width(DIALOG_WIDTH)
    .fit()
    .body_padded(true)
    .close_label(i18n::tr("site_visibility.cancel"))
    .on_close(cancel_handler)
    .child(body)
    .footer(footer)
    .build(&kit, layer);
}

fn build_tree_row<S: 'static>(
    row_data: &ManageRow,
    check: Check,
    lock: Option<Lock>,
    theme: WorkbenchTheme,
    kit: &Kit,
    write: impl for<'a> Fn(&'a mut S) -> &'a mut SiteVisibilityDialog + 'static,
) -> El {
    let display_name = if row_data.folder {
        format!("{}/", row_data.name)
    } else {
        row_data.name.clone()
    };
    let toggle_path = row_data.path.clone();
    let locked = lock.is_some();
    let mut checkbox = Checkbox::new(check == Check::Shown)
        .indeterminate(check == Check::Mixed)
        .disabled(locked)
        .label(display_name)
        .on_toggle(move |state: &mut S| {
            write(state).toggle_path(&toggle_path);
        })
        .build(kit)
        .key(checkbox_key_for_path(&row_data.path));

    let tooltip = lock.as_ref().map(lock_explanation);
    if let Some(help) = &tooltip {
        checkbox = checkbox.help(help.clone());
    }

    let mut line = row()
        .w_full()
        .h(ROW_HEIGHT)
        .pl(row_data.depth as f32 * INDENT + 6.0)
        .pr(6.0)
        .radius(6.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .hover_fill(theme.hover)
        .child(
            row()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .items_center()
                .child(checkbox),
        );

    if let Some(lock_reason) = &lock {
        let variant = match lock_reason {
            Lock::FrontMatter => BadgeVariant::Warning,
            Lock::Folder(_) => BadgeVariant::Subtle,
        };
        let help = tooltip.unwrap_or_else(|| lock_explanation(lock_reason));
        let badge = Badge::new(lock_badge_label(lock_reason))
            .variant(variant)
            .build(kit)
            .help(help.clone());
        line = line.help(help).child(badge);
    }

    line
}

fn frosted_dialog_kit(theme: WorkbenchTheme) -> Kit {
    let mut kit = theme.kit();
    kit.c.layer_01 = theme.raised.alpha(if theme.dark { 0.88 } else { 0.92 });
    kit
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use pica_workspace::SiteVisibility;
    use rune::{Cx, Env, Runtime};

    use super::*;

    #[test]
    fn loads_toggles_and_atomically_saves_with_conflict_detection() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("笔记 本")).unwrap();
        std::fs::write(
            dir.path().join("笔记 本/草稿 🙂.md"),
            "---\ndraft: true\n---\nbody\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("笔记 本/正文.md"), "# 正文\n").unwrap();
        std::fs::write(dir.path().join("top.md"), "# Top\n").unwrap();
        std::fs::write(
            dir.path().join(".pica-site.toml"),
            "hidden = [\"top.md\"]\n",
        )
        .unwrap();

        let mut dialog = SiteVisibilityDialog::new();
        assert!(!dialog.is_open());
        dialog
            .open(dir.path(), WorkspaceConfig::default())
            .expect("open visibility dialog");
        assert!(dialog.is_open());
        assert_eq!(dialog.hidden_count(), 2);

        // Frontmatter-locked draft cannot be toggled.
        assert!(!dialog.toggle_path("笔记 本/草稿 🙂.md"));
        assert_eq!(dialog.hidden_count(), 2);

        // Hiding the folder hides its non-draft child and locks that child under Lock::Folder.
        assert!(dialog.toggle_path("笔记 本"));
        assert_eq!(dialog.hidden_count(), 3);
        let child_idx = dialog
            .tree()
            .unwrap()
            .rows()
            .iter()
            .position(|row| row.path == "笔记 本/正文.md")
            .unwrap();
        assert_eq!(
            dialog.tree().unwrap().lock(child_idx),
            Some(Lock::Folder("笔记 本".to_owned()))
        );
        assert!(!dialog.toggle_path("笔记 本/正文.md"));

        // Saving writes `.pica-site.toml` atomically and closes the dialog.
        dialog.save().expect("save");
        assert!(!dialog.is_open());
        let written = std::fs::read_to_string(dir.path().join(".pica-site.toml")).unwrap();
        let parsed = SiteVisibility::parse(&written).unwrap();
        assert_eq!(parsed.entries().collect::<Vec<_>>(), ["top.md", "笔记 本/"]);

        // Re-open, modify `.pica-site.toml` externally, and verify save refuses to clobber it.
        dialog.open(dir.path(), WorkspaceConfig::default()).unwrap();
        assert!(dialog.toggle_path("top.md"));
        std::fs::write(
            dir.path().join(".pica-site.toml"),
            "hidden = [\"other.md\"]\n",
        )
        .unwrap();
        let err = dialog.save().expect_err("external edit must be refused");
        assert!(!err.is_empty());
        assert!(dialog.is_open());
        assert_eq!(dialog.error(), Some(err.as_str()));
    }

    #[test]
    fn corrupt_site_config_refuses_to_open_dialog() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".pica-site.toml"), "hidden = [").unwrap();

        let mut dialog = SiteVisibilityDialog::new();
        let err = dialog
            .open(dir.path(), WorkspaceConfig::default())
            .expect_err("corrupt toml fails");
        assert!(!err.is_empty());
        assert!(!dialog.is_open());
    }

    #[test]
    fn headless_virtual_rows_dialog_toggles_and_saves() {
        struct Harness {
            dialog: SiteVisibilityDialog,
            saved_calls: usize,
            cancelled_calls: usize,
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("guide")).unwrap();
        std::fs::write(dir.path().join("guide/intro.md"), "# Intro\n").unwrap();
        std::fs::write(dir.path().join("guide/secret.md"), "# Secret\n").unwrap();
        std::fs::write(
            dir.path().join("draft.md"),
            "---\npublish: false\n---\nDraft\n",
        )
        .unwrap();

        let mut dialog = SiteVisibilityDialog::new();
        dialog.open(dir.path(), WorkspaceConfig::default()).unwrap();
        assert_eq!(dialog.hidden_count(), 1);

        fn harness_view(state: &Harness, _: &mut Cx<Harness>) -> El {
            let theme = WorkbenchTheme::new(true);
            let mut layer = Vec::new();
            let actions = SiteVisibilityActions {
                on_saved: Rc::new(|s: &mut Harness, _| s.saved_calls += 1),
                on_cancelled: Rc::new(|s: &mut Harness| s.cancelled_calls += 1),
            };
            view(
                &state.dialog,
                theme,
                |s: &Harness| &s.dialog,
                |s: &mut Harness| &mut s.dialog,
                actions,
                &mut layer,
            );
            rune_kit::root(col().w_full().h_full(), layer)
        }

        let mut rt = Runtime::new(
            Harness {
                dialog,
                saved_calls: 0,
                cancelled_calls: 0,
            },
            harness_view,
            (800.0, 640.0),
            Env::new(true, 1.0),
        );
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);

        // Toggle `guide/secret.md` via its virtualized checkbox, turning `guide` into Mixed.
        rt.click(&checkbox_key_for_path("guide/secret.md"));
        rt.frame(0.016);
        assert_eq!(rt.state.dialog.hidden_count(), 2);
        let folder_idx = rt
            .state
            .dialog
            .tree()
            .unwrap()
            .rows()
            .iter()
            .position(|row| row.path == "guide")
            .unwrap();
        assert_eq!(
            rt.state.dialog.tree().unwrap().check(folder_idx),
            Check::Mixed
        );

        // Locked frontmatter checkbox ignores clicks.
        rt.click(&checkbox_key_for_path("draft.md"));
        rt.frame(0.016);
        assert_eq!(rt.state.dialog.hidden_count(), 2);

        // Save persists `.pica-site.toml`, closes dialog, and triggers `on_saved`.
        rt.click(SITE_VISIBILITY_SAVE_KEY);
        rt.frame(0.016);
        assert_eq!(rt.state.saved_calls, 1);
        assert_eq!(rt.state.cancelled_calls, 0);
        assert!(!rt.state.dialog.is_open());

        let saved = std::fs::read_to_string(dir.path().join(".pica-site.toml")).unwrap();
        let parsed = SiteVisibility::parse(&saved).unwrap();
        assert_eq!(parsed.entries().collect::<Vec<_>>(), ["guide/secret.md"]);
    }
}
