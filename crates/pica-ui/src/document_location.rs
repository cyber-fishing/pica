//! Document Location header bar shown above each pane's editor/PDF/resource.
//!
//! Features:
//! - Smart Return button (back to origin tab, search results, folder browser, or history)
//! - Clickable workspace ancestor breadcrumbs opening the Folder Browser at that folder
//! - Inline save indicator (`Saved` / `Unsaved` / `Saving…` / `Failed` with Retry /
//!   `Conflict` with Compare Versions)
//! - Responsive compact mode when pane width `< 440px`

use rune::{Cursor, El, TextStyle, Tx, el, row, text};

use crate::dock::ReturnOrigin;
use crate::i18n::tr;
use crate::theme::WorkbenchTheme;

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
    /// Open the Folder Browser at the clicked ancestor directory (`""` = root).
    OpenFolder(String),
    /// Toggle the frosted sibling-switcher dropdown anchored to a folder path (`""` = root).
    ToggleSiblings {
        /// Target workspace-relative directory (`""` = root).
        dir: String,
        /// Rune element key of the clicked breadcrumb trigger.
        anchor_key: String,
    },
    /// Retry saving the active document.
    RetrySave,
    /// Open the read-only Disk Conflict comparison dialog.
    CompareConflict,
    /// Promote the active Single-File window's parent folder into a full Workspace.
    PromoteToWorkspace,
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
    let mut left = row().items_center().gap(6.0).min_w(0.0).grow(1.0).shrink();

    if let Some(label) = return_label(props) {
        let cb = on_action.clone();
        left = left.child(
            el().key(format!("{pfx}location-return"))
                .role("button")
                .px(8.0)
                .py(3.0)
                .radius(5.0)
                .fill(theme.hover)
                .hover_fill(theme.active_tab)
                .on_press_tx(move |state: &mut S, tx| cb(state, LocationAction::ReturnBack, tx))
                .child(
                    text(if compact {
                        "←".to_owned()
                    } else {
                        format!("← {label}")
                    })
                    .font(theme.detail)
                    .color(theme.ink),
                ),
        );
    }
    if props.can_go_forward {
        let cb = on_action.clone();
        left = left.child(
            el().key(format!("{pfx}location-forward"))
                .role("button")
                .label(tr("menu.go_forward"))
                .px(7.0)
                .py(3.0)
                .radius(5.0)
                .fill(theme.hover)
                .hover_fill(theme.active_tab)
                .on_press_tx(move |state: &mut S, tx| cb(state, LocationAction::GoForward, tx))
                .child(text("→").font(theme.detail).color(theme.ink)),
        );
    }

    // Breadcrumb segments in Workspace mode, or subtle mode pill in Single-File / Quick Note mode.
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
                let slash_color = theme.muted.alpha(0.5);
                left = left.child(
                    el().key(format!("{pfx}location-crumb-root"))
                        .role("button")
                        .px(5.0)
                        .py(2.0)
                        .radius(4.0)
                        .cursor(Cursor::Pointer)
                        .hover_fill(theme.hover)
                        .on_press_tx(move |state: &mut S, tx| {
                            cb(state, LocationAction::OpenFolder(String::new()), tx);
                        })
                        .child(
                            text(&props.workspace_name)
                                .font(theme.detail)
                                .color(theme.muted),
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
                    let crumb_anchor = crumb_key.clone();
                    let cb = on_action.clone();
                    left = left
                        .child(text("/").font(theme.detail).color(slash_color))
                        .child(
                            el().key(crumb_key)
                                .role("button")
                                .px(5.0)
                                .py(2.0)
                                .radius(4.0)
                                .cursor(Cursor::Pointer)
                                .hover_fill(theme.hover)
                                .on_press_tx(move |state: &mut S, tx| {
                                    cb(
                                        state,
                                        LocationAction::ToggleSiblings {
                                            dir: folder_path.clone(),
                                            anchor_key: crumb_anchor.clone(),
                                        },
                                        tx,
                                    );
                                })
                                .child(text(*segment).font(theme.detail).color(theme.muted)),
                        );
                }
                left = left.child(text("/").font(theme.detail).color(slash_color));
            }
        }
        LocationBarMode::SingleFile => {
            left = left.child(
                row()
                    .key(format!("{pfx}location-mode-single-file"))
                    .px(7.0)
                    .py(2.0)
                    .radius(4.0)
                    .shrink_by(0.0)
                    .fill(theme.hover)
                    .child(
                        text(tr("shell.single_file_badge"))
                            .font(TextStyle::new(11.0, 520.0).lh(14.0))
                            .color(theme.muted),
                    ),
            );
        }
        LocationBarMode::QuickNote => {
            left = left.child(
                row()
                    .key(format!("{pfx}location-mode-quick-note"))
                    .px(7.0)
                    .py(2.0)
                    .radius(4.0)
                    .shrink_by(0.0)
                    .fill(theme.accent.alpha(0.14))
                    .child(
                        text(tr("shell.quick_note_badge"))
                            .font(TextStyle::new(11.0, 560.0).lh(14.0))
                            .color(theme.accent),
                    ),
            );
        }
    }

    if props.mode == LocationBarMode::Workspace {
        let parent_dir = dirs.join("/");
        let trig_key = format!("{pfx}location-siblings-trigger");
        let trig_anchor = trig_key.clone();
        let cb_sib = on_action.clone();
        left = left.child(
            row()
                .key(trig_key)
                .role("button")
                .label(filename.to_owned())
                .items_center()
                .gap(4.0)
                .px(5.0)
                .py(2.0)
                .radius(4.0)
                .min_w(0.0)
                .shrink()
                .cursor(Cursor::Pointer)
                .hover_fill(theme.hover)
                .on_press_tx(move |state: &mut S, tx| {
                    cb_sib(
                        state,
                        LocationAction::ToggleSiblings {
                            dir: parent_dir.clone(),
                            anchor_key: trig_anchor.clone(),
                        },
                        tx,
                    );
                })
                .child(
                    text(filename)
                        .key(format!("{pfx}document-title"))
                        .font(TextStyle::new(13.0, 540.0).lh(18.0))
                        .color(theme.ink)
                        .truncate()
                        .min_w(0.0)
                        .shrink(),
                )
                .child(
                    text("▾")
                        .font(TextStyle::new(10.0, 500.0).lh(12.0))
                        .color(theme.muted.alpha(0.75))
                        .shrink_by(0.0)
                        .a11y_hidden(),
                ),
        );
    } else {
        left = left.child(
            text(filename)
                .key(format!("{pfx}document-title"))
                .font(TextStyle::new(13.0, 540.0).lh(18.0))
                .color(theme.ink)
                .truncate()
                .min_w(0.0)
                .shrink(),
        );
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
        LocationBarMode::SingleFile => {
            if !compact {
                let cb_promote = on_action.clone();
                right = right.child(
                    row()
                        .key(format!("{pfx}location-promote-workspace"))
                        .role("button")
                        .label(tr("shell.open_folder_as_workspace"))
                        .focusable(true)
                        .px(8.0)
                        .py(3.0)
                        .radius(5.0)
                        .cursor(Cursor::Pointer)
                        .fill(theme.hover)
                        .hover_fill(theme.active_tab)
                        .on_press_tx(move |s: &mut S, tx| {
                            cb_promote(s, LocationAction::PromoteToWorkspace, tx);
                        })
                        .child(
                            text(tr("shell.open_folder_as_workspace"))
                                .font(theme.detail)
                                .color(theme.ink)
                                .a11y_hidden(),
                        ),
                );
            }
            let cb_move = on_action.clone();
            right = right.child(
                row()
                    .key(format!("{pfx}location-move-workspace"))
                    .role("button")
                    .label(tr("shell.move_to_workspace"))
                    .focusable(true)
                    .px(8.0)
                    .py(3.0)
                    .radius(5.0)
                    .cursor(Cursor::Pointer)
                    .fill(theme.accent.alpha(0.14))
                    .hover_fill(theme.accent.alpha(0.22))
                    .on_press_tx(move |s: &mut S, tx| {
                        cb_move(s, LocationAction::MoveToWorkspace, tx);
                    })
                    .child(
                        text(tr("shell.move_to_workspace"))
                            .font(theme.detail)
                            .color(theme.accent)
                            .a11y_hidden(),
                    ),
            );
        }
        LocationBarMode::QuickNote => {
            let cb_move = on_action.clone();
            right = right.child(
                row()
                    .key(format!("{pfx}location-move-workspace"))
                    .role("button")
                    .label(tr("shell.move_to_workspace"))
                    .focusable(true)
                    .px(9.0)
                    .py(3.0)
                    .radius(5.0)
                    .cursor(Cursor::Pointer)
                    .fill(theme.accent.alpha(0.16))
                    .hover_fill(theme.accent.alpha(0.24))
                    .on_press_tx(move |s: &mut S, tx| {
                        cb_move(s, LocationAction::MoveToWorkspace, tx);
                    })
                    .child(
                        text(tr("shell.move_to_workspace"))
                            .font(TextStyle::new(12.0, 560.0).lh(16.0))
                            .color(theme.accent)
                            .a11y_hidden(),
                    ),
            );
        }
        LocationBarMode::Workspace => {}
    }

    if let Some(save_state) = &props.save_state {
        right = right.child(save_indicator_view(pfx, save_state, theme, on_action));
    }

    if let Some(projection_el) = projection_slot {
        right = right.child(projection_el);
    }

    row()
        .key(format!("{pfx}document-location-bar"))
        .w_full()
        .min_w(0.0)
        .h(36.0)
        .px(if compact { 10.0 } else { 16.0 })
        .items_center()
        .justify_between()
        .gap(if compact { 6.0 } else { 12.0 })
        .fill(theme.paper)
        .clip_rounded(0.0)
        .child(left)
        .child(right)
}

fn return_label(props: &LocationBarProps) -> Option<String> {
    match &props.return_origin {
        Some(ReturnOrigin::Tab(_)) => Some(tr("menu.go_back")),
        Some(ReturnOrigin::Search) => Some(tr("panels.search")),
        Some(ReturnOrigin::Folder { .. }) => Some(tr("panels.files")),
        None if props.can_go_back => Some(tr("menu.go_back")),
        None => None,
    }
}

fn save_indicator_view<S: 'static>(
    pfx: &str,
    state: &DocumentSaveState,
    theme: WorkbenchTheme,
    on_action: impl Fn(&mut S, LocationAction, &mut Tx) + Clone + 'static,
) -> El {
    match state {
        // Quiet default: Saved is normal resting state (transient confirmation
        // floats above the document canvas), and Unsaved is uniquely signaled
        // by the active tab's dirty indicator.
        DocumentSaveState::Saved | DocumentSaveState::Unsaved => {
            el().key(format!("{pfx}location-save-idle"))
        }
        DocumentSaveState::Saving => text(tr("save_state.saving"))
            .key(format!("{pfx}location-saving"))
            .font(theme.detail)
            .color(theme.muted),
        DocumentSaveState::Failed(reason) => row()
            .key(format!("{pfx}location-save-failed"))
            .items_center()
            .gap(6.0)
            .child(
                text(reason.as_str())
                    .font(theme.detail)
                    .color(theme.error)
                    .truncate(),
            )
            .child(
                el().key(format!("{pfx}location-retry-save"))
                    .role("button")
                    .px(7.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(theme.error.alpha(0.16))
                    .on_press_tx(move |s: &mut S, tx| {
                        on_action(s, LocationAction::RetrySave, tx);
                    })
                    .child(
                        text(tr("save_state.retry_save"))
                            .font(theme.detail)
                            .color(theme.error),
                    ),
            ),
        DocumentSaveState::Conflict => row()
            .key(format!("{pfx}location-save-conflict"))
            .items_center()
            .gap(6.0)
            .child(
                el().key(format!("{pfx}location-compare-conflict"))
                    .role("button")
                    .px(8.0)
                    .py(2.0)
                    .radius(4.0)
                    .fill(theme.warning.alpha(0.18))
                    .on_press_tx(move |s: &mut S, tx| {
                        on_action(s, LocationAction::CompareConflict, tx);
                    })
                    .child(
                        text(tr("save_state.compare_versions"))
                            .font(theme.detail)
                            .color(theme.warning),
                    ),
            ),
    }
}
