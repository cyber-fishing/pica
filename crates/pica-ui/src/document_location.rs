//! Document Location header bar shown above each pane's editor/PDF/resource.
//!
//! Features:
//! - Smart Return button (back to origin tab, search results, folder browser, or history)
//! - Clickable workspace ancestor breadcrumbs opening the Folder Browser at that folder
//! - Inline save indicator (`Saved` / `Unsaved` / `Saving…` / `Failed` with Retry /
//!   `Conflict` with Compare Versions)
//! - Responsive compact mode when pane width `< 440px`

use rune::{El, Tx, el, icon, row, text};

use crate::bookmarks::view::bookmarks_trigger_button;
use crate::dock::ReturnOrigin;
use crate::files_panel::ICON_GALLERY_GRID;
use crate::i18n::{tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, button_base, status_badge};

/// Width threshold below which the location bar switches to compact layout.
pub(crate) const COMPACT_WIDTH: f32 = 440.0;

/// Save status displayed in the Document Location bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DocumentSaveState {
    /// Clean and synchronized with disk (quiet resting state).
    Saved,
    /// Local edits pending save.
    Unsaved,
    /// Non-blocking atomic save in flight.
    Saving,
    /// Last save attempt failed; offers one-click Retry.
    Failed(String),
    /// Disk changed externally while document has unsaved edits; offers Compare.
    Conflict,
}

/// Window session mode rendered in the Document Location bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum LocationBarMode {
    /// Standard Workspace mode showing ancestor folder breadcrumbs.
    #[default]
    Workspace,
    /// Standalone Single-File mode (offers 1-click promote-to-workspace & move).
    SingleFile,
    /// Lightweight Quick Note mode (offers 1-click move-to-workspace).
    QuickNote,
}

/// Interaction emitted by the Document Location bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LocationAction {
    /// Invoke Smart Return (origin tab / search / folder / history back).
    ReturnBack,
    /// Step forward in navigation history (`Go -> Forward`).
    GoForward,
    /// Open the Folder Browser at the clicked ancestor directory (`""` = root) restoring its remembered view.
    OpenFolder(String),
    /// Explicitly open the Folder Browser in Gallery mode at `folder` (`""` = root),
    /// optionally prioritizing selecting `select` (e.g. the active document, #543/#544).
    OpenFolderGallery {
        folder: String,
        select: Option<String>,
    },
    /// Toggle the frosted sibling-switcher dropdown anchored to a folder path (`""` = root).
    ToggleSiblings {
        /// Target workspace-relative directory (`""` = root).
        dir: String,
        /// Rune element key of the clicked breadcrumb trigger.
        anchor_key: String,
    },
    /// Toggle the anchored per-document Line Bookmarks popover.
    ToggleBookmarks {
        /// Rune element key of the bookmarks trigger button.
        anchor_key: String,
    },
    /// Retry saving the active document.
    RetrySave,
    /// Open the read-only Disk Conflict comparison dialog.
    CompareConflict,
    /// Promote the active Single-File window's parent folder into a full Workspace.
    PromoteToWorkspace,
    ToggleFileMenu,
    /// Open the Move-to-Workspace migration modal for the active Quick Note / Single File.
    MoveToWorkspace,
}

/// Read-only view data for one pane's Document Location header bar.
#[derive(Clone, Debug)]
pub(crate) struct LocationBarProps {
    /// Name of the workspace root folder.
    pub workspace_name: String,
    /// Workspace-relative `/`-separated path of the active resource.
    pub relative_path: String,
    /// Optional return origin or history availability.
    pub return_origin: Option<ReturnOrigin>,
    /// Whether history back is available if no explicit origin is set.
    pub can_go_back: bool,
    /// Whether the immediate previous history entry is a folder view.
    pub previous_is_folder: bool,
    /// Whether history forward is available.
    pub can_go_forward: bool,
    /// Optional key prefix for non-active split panes so keys stay unique.
    pub key_prefix: String,
    /// Current save state (only shown for editable documents).
    pub save_state: Option<DocumentSaveState>,
    /// Whether the active tab is a preview tab (italic badge).
    pub is_preview: bool,
    /// Current pane width for compact layout adaptation.
    pub pane_width: f32,
    /// Current window session mode (`Workspace`, `SingleFile`, or `QuickNote`).
    pub mode: LocationBarMode,
    /// Whether to display the document Line Bookmarks trigger button.
    pub show_bookmarks_trigger: bool,
    /// Number of bookmarks in the active document.
    pub bookmark_count: usize,
    /// Whether the active caret line is currently bookmarked.
    pub current_line_bookmarked: bool,
}

/// Renders one pane's Document Location header bar with an optional inline
/// `Source | Live preview` segmented control tucked neatly on the right.
pub(crate) fn view_with_projection<S: 'static>(
    props: &LocationBarProps,
    projection_slot: Option<El>,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, LocationAction, &mut Tx) + Clone + 'static,
) -> El {
    let compact = props.pane_width < COMPACT_WIDTH;
    let pfx = &props.key_prefix;
    let mut left = row()
        .items_center()
        .gap(6.0)
        .min_w(0.0)
        .grow(1.0)
        .shrink()
        .clip_rounded(0.0);

    if let Some(label) = return_label(props) {
        let cb = on_action.clone();
        let text_label = if compact {
            "←".to_owned()
        } else {
            format!("← {label}")
        };
        left = left.child(
            action_chip_tx(
                format!("{pfx}location-return"),
                text_label,
                Tone::Neutral,
                false,
                false,
                theme,
                move |s: &mut S, tx| cb(s, LocationAction::ReturnBack, tx),
            )
            .h(26.0)
            .radius(6.0),
        );
    }
    if props.can_go_forward {
        let cb = on_action.clone();
        left = left.child(
            action_chip_tx(
                format!("{pfx}location-forward"),
                "→",
                Tone::Neutral,
                false,
                false,
                theme,
                move |s: &mut S, tx| cb(s, LocationAction::GoForward, tx),
            )
            .h(26.0)
            .radius(6.0)
            .label(tr("menu.go_forward")),
        );
    }

    let parts: Vec<&str> = props.relative_path.split('/').collect();
    let (dirs, filename) = if parts.len() > 1 {
        (&parts[..parts.len() - 1], parts[parts.len() - 1])
    } else {
        (&[][..], props.relative_path.as_str())
    };

    match props.mode {
        LocationBarMode::Workspace => {
            if !compact {
                let cb = on_action.clone();
                let slash_color = theme.muted;
                left = left.child(
                    button_base(
                        format!("{pfx}location-crumb-root"),
                        props.workspace_name.clone(),
                        theme,
                    )
                    .px(5.0)
                    .py(2.0)
                    .radius(4.0)
                    .min_w(0.0)
                    .shrink()
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cb(s, LocationAction::OpenFolder(String::new()), tx);
                    })
                    .child(
                        text(&props.workspace_name)
                            .font(theme.detail)
                            .color(theme.muted)
                            .min_w(0.0)
                            .truncate()
                            .a11y_hidden(),
                    ),
                );
                let mut accum = String::new();
                for (idx, segment) in dirs.iter().enumerate() {
                    if !accum.is_empty() {
                        accum.push('/');
                    }
                    accum.push_str(segment);
                    let folder_path = accum.clone();
                    let crumb_key = format!("{pfx}location-crumb-{idx}");
                    let cb = on_action.clone();
                    left = left
                        .child(
                            text("/")
                                .font(theme.detail)
                                .color(slash_color)
                                .shrink_by(0.0)
                                .a11y_hidden(),
                        )
                        .child(
                            button_base(crumb_key, *segment, theme)
                                .px(5.0)
                                .py(2.0)
                                .radius(4.0)
                                .min_w(0.0)
                                .shrink()
                                .on_press(move |s: &mut S, tx: &mut Tx| {
                                    cb(s, LocationAction::OpenFolder(folder_path.clone()), tx);
                                })
                                .child(
                                    text(*segment)
                                        .font(theme.detail)
                                        .color(theme.muted)
                                        .min_w(0.0)
                                        .truncate()
                                        .a11y_hidden(),
                                ),
                        );
                }
                left = left.child(
                    text("/")
                        .font(theme.detail)
                        .color(slash_color)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                );
            }
        }
        LocationBarMode::SingleFile => {
            let cb = on_action.clone();
            left = left.child(action_chip_tx(
                format!("{pfx}location-mode-single-file"),
                format!("{}  ▾", tr("shell.single_file_badge")),
                Tone::Subtle,
                false,
                false,
                theme,
                move |s: &mut S, tx| cb(s, LocationAction::ToggleFileMenu, tx),
            ));
        }
        LocationBarMode::QuickNote => {
            left = left.child(
                status_badge(tr("shell.quick_note_badge"), Tone::Accent, theme)
                    .key(format!("{pfx}location-mode-quick-note")),
            );
        }
    }

    let doc_title = text(filename)
        .key(format!("{pfx}document-title"))
        .font(theme.ui_strong)
        .color(theme.ink)
        .truncate()
        .min_w(0.0)
        .shrink();

    if props.mode == LocationBarMode::Workspace {
        let parent_dir = dirs.join("/");
        let gallery_dir = parent_dir.clone();
        let gallery_target_name = dirs
            .last()
            .copied()
            .unwrap_or(&props.workspace_name)
            .to_owned();
        let gallery_a11y = tr_fmt!("files.open_folder_gallery_target", name => gallery_target_name);
        let active_rel = props.relative_path.clone();
        let trig_key = format!("{pfx}location-siblings-trigger");
        let trig_anchor = trig_key.clone();
        let cb_sib = on_action.clone();
        let cb_gallery = on_action.clone();
        left = left
            .child(
                button_base(trig_key, filename, theme)
                    .items_center()
                    .gap(4.0)
                    .px(5.0)
                    .py(2.0)
                    .radius(4.0)
                    .min_w(0.0)
                    .shrink()
                    .on_press(move |s: &mut S, tx: &mut Tx| {
                        cb_sib(
                            s,
                            LocationAction::ToggleSiblings {
                                dir: parent_dir.clone(),
                                anchor_key: trig_anchor.clone(),
                            },
                            tx,
                        );
                    })
                    .child(doc_title)
                    .child(
                        text("▾")
                            .font(theme.micro)
                            .color(theme.muted.alpha(0.75))
                            .shrink_by(0.0)
                            .a11y_hidden(),
                    ),
            )
            .child({
                let mut btn = button_base(
                    format!("{pfx}location-open-gallery"),
                    gallery_a11y.clone(),
                    theme,
                )
                .help(gallery_a11y)
                .h(26.0)
                .px(if compact { 6.0 } else { 8.0 })
                .gap(4.0)
                .shrink_by(0.0)
                .items_center()
                .radius(6.0)
                .fill(rune::Color::TRANSPARENT)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    cb_gallery(
                        s,
                        LocationAction::OpenFolderGallery {
                            folder: gallery_dir.clone(),
                            select: Some(active_rel.clone()),
                        },
                        tx,
                    );
                })
                .child(
                    icon(&ICON_GALLERY_GRID, 11.5)
                        .color(theme.muted)
                        .shrink_by(0.0)
                        .a11y_hidden(),
                );
                if !compact {
                    btn = btn.child(
                        text(tr("folders.gallery"))
                            .font(theme.caption_strong)
                            .color(theme.ink)
                            .shrink_by(0.0)
                            .a11y_hidden(),
                    );
                }
                btn
            });
    } else if props.mode != LocationBarMode::QuickNote {
        left = left.child(doc_title);
    }

    if props.is_preview {
        left = left.child(
            text(tr("tabs.preview"))
                .font(theme.detail.italic())
                .color(theme.muted)
                .shrink_by(0.0),
        );
    }

    let mut right = row()
        .items_center()
        .shrink_by(0.0)
        .gap(if compact { 6.0 } else { 8.0 });

    match props.mode {
        LocationBarMode::SingleFile => {}
        LocationBarMode::QuickNote => {
            let cb_move = on_action.clone();
            right = right.child(action_chip_tx(
                format!("{pfx}location-move-workspace"),
                tr("shell.move_to_workspace"),
                Tone::Accent,
                true,
                false,
                theme,
                move |s: &mut S, tx| cb_move(s, LocationAction::MoveToWorkspace, tx),
            ));
        }
        LocationBarMode::Workspace => {}
    }

    if let Some(save_state) = &props.save_state
        && matches!(
            save_state,
            DocumentSaveState::Failed(_) | DocumentSaveState::Conflict
        )
    {
        right = right.child(save_indicator_view(
            pfx,
            save_state,
            compact,
            theme,
            on_action.clone(),
        ));
    }

    if props.show_bookmarks_trigger {
        let bm_key = format!("{pfx}location-bookmarks-btn");
        let bm_anchor = bm_key.clone();
        let cb_bm = on_action;
        right = right.child(bookmarks_trigger_button(
            bm_key,
            props.bookmark_count,
            props.current_line_bookmarked,
            theme,
            move |s: &mut S, tx: &mut Tx| {
                cb_bm(
                    s,
                    LocationAction::ToggleBookmarks {
                        anchor_key: bm_anchor.clone(),
                    },
                    tx,
                );
            },
        ));
    }

    if let Some(projection_el) = projection_slot {
        right = right.child(projection_el);
    }

    row()
        .key(format!("{pfx}document-location-bar"))
        .w_full()
        .min_w(0.0)
        .h(38.0)
        .px(if compact { 10.0 } else { 16.0 })
        .items_center()
        .justify_between()
        .gap(if compact { 6.0 } else { 12.0 })
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.kit().c.border_muted)
        .clip_rounded(0.0)
        .child(left)
        .child(right)
}

fn return_label(props: &LocationBarProps) -> Option<String> {
    if props.can_go_back {
        return Some(if props.previous_is_folder {
            tr("folders.title")
        } else {
            tr("menu.go_back")
        });
    }
    match &props.return_origin {
        Some(ReturnOrigin::Tab(_)) => Some(tr("menu.go_back")),
        Some(ReturnOrigin::Folder { .. }) => Some(tr("folders.title")),
        None => None,
    }
}

fn save_indicator_view<S: 'static>(
    pfx: &str,
    state: &DocumentSaveState,
    compact: bool,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, LocationAction, &mut Tx) + Clone + 'static,
) -> El {
    match state {
        DocumentSaveState::Saved | DocumentSaveState::Unsaved | DocumentSaveState::Saving => el(),
        DocumentSaveState::Failed(reason) => row()
            .key(format!("{pfx}location-save-failed"))
            .min_w(0.0)
            .items_center()
            .gap(6.0)
            .child(
                text(reason.as_str())
                    .font(theme.detail)
                    .color(theme.error)
                    .max_w(if compact { 120.0 } else { 220.0 })
                    .min_w(0.0)
                    .truncate()
                    .help(reason.clone()),
            )
            .child(
                action_chip_tx(
                    format!("{pfx}location-retry-save"),
                    tr("save_state.retry_save"),
                    Tone::Danger,
                    false,
                    false,
                    theme,
                    move |s: &mut S, tx| on_action(s, LocationAction::RetrySave, tx),
                )
                .shrink_by(0.0),
            ),
        DocumentSaveState::Conflict => row()
            .key(format!("{pfx}location-save-conflict"))
            .items_center()
            .gap(6.0)
            .child(action_chip_tx(
                format!("{pfx}location-compare-conflict"),
                tr("save_state.compare_versions"),
                Tone::Warning,
                false,
                false,
                theme,
                move |s: &mut S, tx| on_action(s, LocationAction::CompareConflict, tx),
            )),
    }
}
