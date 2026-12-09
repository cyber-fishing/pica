//! Document Location header bar shown above each pane's editor/PDF/resource.
//!
//! Features:
//! - Smart Return button (back to origin tab, search results, folder browser, or history)
//! - Clickable workspace ancestor breadcrumbs opening the Folder Browser at that folder
//! - Inline save indicator (`Saved` / `Unsaved` / `Saving…` / `Failed` with Retry /
//!   `Conflict` with Compare Versions)
//! - Responsive compact mode when pane width `< 440px`

use rune::{El, Tx, el, row, text};

use crate::dock::ReturnOrigin;
use crate::i18n::tr;
use crate::theme::WorkbenchTheme;

/// Width threshold below which the location bar switches to compact layout.
pub(crate) const COMPACT_WIDTH: f32 = 440.0;

/// Save status displayed in the Document Location bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DocumentSaveState {
    /// Clean and synchronized with disk.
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

/// Interaction emitted by the Document Location bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum LocationAction {
    /// Invoke Smart Return (origin tab / search / folder / history back).
    ReturnBack,
    /// Step forward in navigation history (`Go -> Forward`).
    GoForward,
    /// Open the Folder Browser at the clicked ancestor directory (`""` = root).
    OpenFolder(String),
    /// Retry saving the active document.
    RetrySave,
    /// Open the read-only Disk Conflict comparison dialog.
    CompareConflict,
    /// Format the active Markdown document (`formatter` plugin).
    FormatDocument,
    /// Open Export panel for the active Markdown document (`document_export` plugin).
    ExportDocument,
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
    /// Whether Format Document quick button should appear (`formatter` plugin + Markdown).
    pub show_format: bool,
    /// Whether Export quick button should appear (`document_export` plugin + Markdown).
    pub show_export: bool,
    /// Current pane width for compact layout adaptation.
    pub pane_width: f32,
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
    let mut left = row().items_center().gap(6.0).min_w(0.0).grow(1.0);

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

    // Breadcrumb segments: Workspace Root / dir1 / dir2 / filename
    let parts: Vec<&str> = props.relative_path.split('/').collect();
    let (dirs, filename) = if parts.len() > 1 {
        (&parts[..parts.len() - 1], parts[parts.len() - 1])
    } else {
        (&[][..], props.relative_path.as_str())
    };

    if !compact {
        let cb = on_action.clone();
        left = left.child(
            el().key(format!("{pfx}location-crumb-root"))
                .role("button")
                .px(5.0)
                .py(2.0)
                .radius(4.0)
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
            let cb = on_action.clone();
            left = left
                .child(text("/").font(theme.detail).color(theme.muted))
                .child(
                    el().key(format!("{pfx}location-crumb-{idx}"))
                        .role("button")
                        .px(5.0)
                        .py(2.0)
                        .radius(4.0)
                        .hover_fill(theme.hover)
                        .on_press_tx(move |state: &mut S, tx| {
                            cb(state, LocationAction::OpenFolder(folder_path.clone()), tx);
                        })
                        .child(text(*segment).font(theme.detail).color(theme.muted)),
                );
        }
        left = left.child(text("/").font(theme.detail).color(theme.muted));
    }

    left = left.child(
        text(filename)
            .key(format!("{pfx}document-title"))
            .font(theme.ui)
            .color(theme.ink)
            .truncate(),
    );

    if props.is_preview {
        left = left.child(
            text(tr("tabs.preview"))
                .font(theme.detail)
                .color(theme.muted),
        );
    }

    let mut right = row().items_center().gap(6.0);

    if let Some(save_state) = &props.save_state {
        right = right.child(save_indicator_view(
            pfx,
            save_state,
            theme,
            on_action.clone(),
        ));
    }

    if let Some(projection_el) = projection_slot {
        right = right
            .child(el().w(1.0).h(14.0).fill(theme.rule))
            .child(projection_el);
    }

    if props.show_format || props.show_export {
        right = right.child(el().w(1.0).h(14.0).fill(theme.rule));
    }

    if props.show_format {
        let cb = on_action.clone();
        right = right.child(
            el().key(format!("{pfx}location-format-btn"))
                .role("button")
                .px(8.0)
                .py(3.0)
                .radius(5.0)
                .hover_fill(theme.hover)
                .on_press_tx(move |state: &mut S, tx| {
                    cb(state, LocationAction::FormatDocument, tx);
                })
                .child(
                    text(tr("menu.format_document"))
                        .font(theme.detail)
                        .color(theme.muted),
                ),
        );
    }

    if props.show_export {
        let cb = on_action;
        right = right.child(
            el().key(format!("{pfx}location-export-btn"))
                .role("button")
                .px(8.0)
                .py(3.0)
                .radius(5.0)
                .hover_fill(theme.hover)
                .on_press_tx(move |state: &mut S, tx| {
                    cb(state, LocationAction::ExportDocument, tx);
                })
                .child(
                    text(tr("menu.export"))
                        .font(theme.detail)
                        .color(theme.accent),
                ),
        );
    }

    row()
        .key(format!("{pfx}document-location-bar"))
        .w_full()
        .min_h(36.0)
        .px(16.0)
        .py(4.0)
        .items_center()
        .justify_between()
        .gap(8.0)
        .fill(theme.canvas)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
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
        DocumentSaveState::Saved => text(tr("save_state.saved"))
            .font(theme.detail)
            .color(theme.saved),
        DocumentSaveState::Unsaved => text(tr("save_state.unsaved"))
            .font(theme.detail)
            .color(theme.warning),
        DocumentSaveState::Saving => text(tr("save_state.saving"))
            .font(theme.detail)
            .color(theme.muted),
        DocumentSaveState::Failed(reason) => row()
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
        DocumentSaveState::Conflict => row().items_center().gap(6.0).child(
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
