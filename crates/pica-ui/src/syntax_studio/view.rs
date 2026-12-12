//! Top-level independent Syntax Studio shell: header bar, explicit Global /
//! Workspace scope switcher, Visual / File mode switcher, unsaved-changes guard,
//! and responsive 3-column wide / tabbed narrow layout.

use std::rc::Rc;

use pica_settings::TypographySettings;
use rune::{Color, Cursor};
use rune::{El, Key, Tx, col, row, text};

use super::draft::SyntaxStudioState;
use super::inspector::inspector_column;
use super::library::library_column;
use super::model::{PendingStudioGuard, StudioNarrowTab, StudioScope, StudioViewMode};
use super::preview::preview_column;
use super::{
    STUDIO_CANCEL_KEY, STUDIO_CLOSE_KEY, STUDIO_GUARD_CANCEL_KEY, STUDIO_GUARD_DISCARD_KEY,
    STUDIO_GUARD_KEY, STUDIO_GUARD_SAVE_KEY, STUDIO_INSPECTOR_COL_KEY, STUDIO_LIBRARY_COL_KEY,
    STUDIO_MODE_KEY, STUDIO_NARROW_TABS_KEY, STUDIO_PREVIEW_COL_KEY, STUDIO_ROOT_KEY,
    STUDIO_SAVE_KEY, STUDIO_SCOPE_KEY, STUDIO_STATUS_KEY, STUDIO_WORKSPACE_DISABLED_KEY,
    WIDE_STUDIO_MIN_WIDTH,
};
use crate::i18n::tr;
use crate::rich_islands::MathStore;
use crate::theme::WorkbenchTheme;
use crate::ui_kit::{Tone, action_chip_tx, notice_banner, status_badge};

/// Lens projecting a mutable [`SyntaxStudioState`] out of any host `S`.
pub(crate) type StudioLens<S> = Rc<dyn Fn(&mut S) -> &mut SyntaxStudioState>;

/// Host-level side effects emitted by Syntax Studio interactions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StudioHostAction {
    /// Active draft changed; synchronize live preview without writing to disk.
    PreviewChanged,
    /// Validate and persist ONLY the active scope (`settings.toml` or `.pica-syntax.toml`).
    Save,
    /// Discard edits in the active scope and revert live preview.
    Cancel,
    /// Request closing Syntax Studio (arms unsaved guard if dirty).
    Close,
    /// Save active scope and then complete [`PendingStudioGuard`].
    GuardSaveAndContinue,
    /// Discard active scope and then complete [`PendingStudioGuard`].
    GuardDiscardAndContinue,
    /// Copy active scope TOML text to system clipboard.
    CopyActiveToml,
}

/// Callback dispatching [`StudioHostAction`] back to the workbench host.
pub(crate) type StudioDispatch<S> = Rc<dyn Fn(&mut S, StudioHostAction, Option<&mut Tx>)>;

/// Read-only presentation context passed into [`view`].
#[derive(Clone, Copy)]
pub(crate) struct StudioViewConfig<'a> {
    pub theme: WorkbenchTheme,
    pub paper_theme: WorkbenchTheme,
    pub base_typography: &'a TypographySettings,
    pub has_workspace: bool,
    pub has_active_note: bool,
    pub math_store: Option<&'a MathStore>,
    pub scale: f32,
    pub avail_width: f32,
}

/// Renders the complete independent Syntax Studio surface.
pub(crate) fn view<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    active_note_preview: Option<El>,
    lens: StudioLens<S>,
    dispatch: StudioDispatch<S>,
) -> El {
    let theme = cfg.theme;
    let is_narrow = cfg.avail_width
        < if studio.focused_style {
            680.0
        } else {
            WIDE_STUDIO_MIN_WIDTH
        };

    let header = header_bar(studio, cfg, &lens, &dispatch);

    let mut root = col()
        .key(STUDIO_ROOT_KEY)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .fill(theme.canvas)
        .on_key_preview({
            let l = Rc::clone(&lens);
            let d = Rc::clone(&dispatch);
            move |host: &mut S, e, tx| {
                if e.key == Key::Escape {
                    let st = l(host);
                    if st.pending_guard.is_some() {
                        st.pending_guard = None;
                    } else {
                        d(host, StudioHostAction::Close, Some(tx));
                    }
                    true
                } else {
                    false
                }
            }
        })
        .child(header);
    if let Some(guard) = studio.pending_guard {
        root = root.child(unsaved_guard_banner(
            guard,
            studio.scope,
            theme,
            &lens,
            &dispatch,
        ));
    }

    if let Some(err) = &studio.error_message {
        root = root.child(
            col()
                .w_full()
                .min_w(0.0)
                .px(14.0)
                .py(6.0)
                .fill(theme.raised)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.65))
                .child(
                    notice_banner(STUDIO_STATUS_KEY, err.clone(), Tone::Danger, theme)
                        .role("alert"),
                ),
        );
    } else if let Some(msg) = &studio.status_message {
        root = root.child(
            col()
                .w_full()
                .min_w(0.0)
                .px(14.0)
                .py(6.0)
                .fill(theme.raised)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.65))
                .child(notice_banner(
                    STUDIO_STATUS_KEY,
                    msg.clone(),
                    Tone::Success,
                    theme,
                )),
        );
    }

    let body = if is_narrow {
        narrow_body(studio, cfg, active_note_preview, &lens, &dispatch)
    } else {
        wide_body(studio, cfg, active_note_preview, &lens, &dispatch)
    };

    root.child(body)
}

#[allow(clippy::too_many_lines)]
fn header_bar<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let theme = cfg.theme;

    let dirty = studio.is_dirty();
    let save_invalid = dirty
        && studio
            .validate_active_scope_for_save(cfg.has_workspace)
            .is_err();

    let scope_labels = [
        tr("syntax_studio.scope_global"),
        tr("syntax_studio.scope_workspace"),
    ];
    let scope_idx = match studio.scope {
        StudioScope::Global => 0,
        StudioScope::Workspace => 1,
    };
    let has_ws = cfg.has_workspace;
    let l_scope = Rc::clone(lens);
    let scope_seg = choices(
        STUDIO_SCOPE_KEY,
        tr("syntax_studio.scope_label"),
        &scope_labels,
        scope_idx,
        !has_ws,
        theme,
        move |host: &mut S, idx, _tx| {
            let target = if idx == 1 {
                StudioScope::Workspace
            } else {
                StudioScope::Global
            };
            l_scope(host).request_scope_switch(target, has_ws);
        },
    );
    let mode_labels = [
        tr("syntax_studio.mode_visual"),
        tr("syntax_studio.mode_file"),
    ];
    let mode_idx = match studio.view_mode {
        StudioViewMode::Visual => 0,
        StudioViewMode::File => 1,
    };
    let l_mode = Rc::clone(lens);
    let mode_seg = choices(
        STUDIO_MODE_KEY,
        tr("syntax_studio.mode_label"),
        &mode_labels,
        mode_idx,
        false,
        theme,
        move |host: &mut S, idx, _tx| {
            let next = if idx == 1 {
                StudioViewMode::File
            } else {
                StudioViewMode::Visual
            };
            l_mode(host).set_view_mode(next);
        },
    );

    let mut left = row().min_w(0.0).flex_wrap().items_center().gap(10.0).child(
        text(tr(if studio.focused_style {
            "inspector.style"
        } else {
            "syntax_studio.title"
        }))
        .font(theme.label_sm)
        .color(theme.ink)
        .shrink_by(0.0),
    );
    if !studio.focused_style {
        left = left.child(scope_seg).child(mode_seg);
    } else {
        let show = Rc::clone(lens);
        left = left
            .child(
                text(tr("inspector.global_hint"))
                    .font(theme.caption)
                    .color(theme.muted)
                    .wrap_anywhere(),
            )
            .child(action_chip_tx(
                "inspector-all-styles",
                tr("inspector.all_styles"),
                Tone::Subtle,
                false,
                false,
                theme,
                move |host: &mut S, _| {
                    let st = show(host);
                    st.focused_style = false;
                    st.narrow_tab = StudioNarrowTab::Library;
                },
            ));
    }

    if !studio.focused_style && !cfg.has_workspace {
        left = left.child(
            row()
                .key(STUDIO_WORKSPACE_DISABLED_KEY)
                .min_w(0.0)
                .shrink_by(1.0)
                .px(8.0)
                .py(2.0)
                .radius(999.0)
                .fill(theme.sunken)
                .child(
                    text(tr("syntax_studio.workspace_disabled_reason"))
                        .font(theme.micro)
                        .color(theme.muted)
                        .truncate()
                        .min_w(0.0),
                ),
        );
    }

    let d_cancel = Rc::clone(dispatch);
    let d_save = Rc::clone(dispatch);
    let d_close = Rc::clone(dispatch);

    let mut right = row().min_w(0.0).flex_wrap().items_center().gap(6.0);
    if studio.scope == StudioScope::Global
        && studio.draft_global.styles != studio.baseline_global.styles
    {
        let l = Rc::clone(lens);
        right = right.child(action_chip_tx(
            "studio-compare",
            tr(if studio.comparing {
                "syntax_studio.draft"
            } else {
                "syntax_studio.saved"
            }),
            Tone::Subtle,
            studio.comparing,
            false,
            theme,
            move |host: &mut S, _| {
                let st = l(host);
                st.comparing = !st.comparing;
            },
        ));
    }
    if dirty {
        right = right.child(status_badge(
            tr("syntax_studio.dirty_badge"),
            Tone::Warning,
            theme,
        ));
    }
    right = right
        .child(action_chip_tx(
            STUDIO_CANCEL_KEY,
            tr("syntax_studio.cancel"),
            Tone::Subtle,
            false,
            !dirty,
            theme,
            move |host: &mut S, tx| {
                d_cancel(host, StudioHostAction::Cancel, Some(tx));
            },
        ))
        .child(action_chip_tx(
            STUDIO_SAVE_KEY,
            tr("syntax_studio.save"),
            if save_invalid {
                Tone::Danger
            } else {
                Tone::Primary
            },
            false,
            !dirty,
            theme,
            move |host: &mut S, tx| {
                d_save(host, StudioHostAction::Save, Some(tx));
            },
        ))
        .child(action_chip_tx(
            STUDIO_CLOSE_KEY,
            tr("syntax_studio.close"),
            Tone::Neutral,
            false,
            false,
            theme,
            move |host: &mut S, tx| {
                d_close(host, StudioHostAction::Close, Some(tx));
            },
        ));

    row()
        .key("syntax-studio-header")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(10.0)
        .px(14.0)
        .py(9.0)
        .child(left)
        .child(right)
}

fn unsaved_guard_banner<S: 'static>(
    guard: PendingStudioGuard,
    current_scope: StudioScope,
    theme: WorkbenchTheme,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let prompt = match guard {
        PendingStudioGuard::SwitchScope(StudioScope::Workspace) => {
            tr("syntax_studio.guard_switch_to_workspace")
        }
        PendingStudioGuard::SwitchScope(StudioScope::Global) => {
            tr("syntax_studio.guard_switch_to_global")
        }
        PendingStudioGuard::CloseStudio => match current_scope {
            StudioScope::Global => tr("syntax_studio.guard_close_global"),
            StudioScope::Workspace => tr("syntax_studio.guard_close_workspace"),
        },
    };
    let d_save = Rc::clone(dispatch);
    let d_discard = Rc::clone(dispatch);
    let l_cancel = Rc::clone(lens);

    row()
        .key(STUDIO_GUARD_KEY)
        .role("alert")
        .w_full()
        .min_w(0.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(14.0)
        .py(8.0)
        .fill(theme.warning.alpha(if theme.dark { 0.16 } else { 0.12 }))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.warning.alpha(0.45))
        .child(
            text(prompt)
                .font(theme.detail)
                .color(theme.ink)
                .grow(1.0)
                .min_w(180.0)
                .wrap_anywhere(),
        )
        .child(
            row()
                .shrink_by(0.0)
                .flex_wrap()
                .items_center()
                .gap(6.0)
                .child(action_chip_tx(
                    STUDIO_GUARD_SAVE_KEY,
                    tr("syntax_studio.guard_save_continue"),
                    Tone::Primary,
                    false,
                    false,
                    theme,
                    move |host: &mut S, tx| {
                        d_save(host, StudioHostAction::GuardSaveAndContinue, Some(tx));
                    },
                ))
                .child(action_chip_tx(
                    STUDIO_GUARD_DISCARD_KEY,
                    tr("syntax_studio.guard_discard_continue"),
                    Tone::Danger,
                    false,
                    false,
                    theme,
                    move |host: &mut S, tx| {
                        d_discard(host, StudioHostAction::GuardDiscardAndContinue, Some(tx));
                    },
                ))
                .child(action_chip_tx(
                    STUDIO_GUARD_CANCEL_KEY,
                    tr("syntax_studio.guard_stay"),
                    Tone::Subtle,
                    false,
                    false,
                    theme,
                    move |host: &mut S, _tx| {
                        l_cancel(host).pending_guard = None;
                    },
                )),
        )
}

fn column_widths(width: f32) -> (f32, f32) {
    if width >= 1180. {
        (198., 332.)
    } else {
        (184., 306.)
    }
}

pub(crate) fn preview_width(width: f32, focused: bool) -> f32 {
    let (library, inspector) = column_widths(width);
    let paper = if width < if focused { 680. } else { WIDE_STUDIO_MIN_WIDTH } {
        width
    } else {
        width - 22. - inspector - if focused { 0. } else { library + 6. }
    };
    (paper.min(720.) - 56.).max(160.)
}

fn wide_body<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    active_note_preview: Option<El>,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let theme = cfg.theme;
    let (lib_w, insp_w) = column_widths(cfg.avail_width);
    let preview = preview_column(studio, cfg, active_note_preview, lens);
    let library =
        (!studio.focused_style).then(|| library_column(studio, theme, false, lens, dispatch));
    let inspector = inspector_column(studio, theme, cfg.has_workspace, lens, dispatch);

    row()
        .key("syntax-studio-wide-layout")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .px(8.)
        .pb(10.)
        .gap(6.)
        .children(library.map(|library| {
            col()
                .key(STUDIO_LIBRARY_COL_KEY)
                .w(lib_w)
                .shrink_by(0.0)
                .h_full()
                .min_h(0.0)
                .child(library)
        }))
        .child(
            col()
                .key(STUDIO_PREVIEW_COL_KEY)
                .grow(1.0)
                .min_w(300.0)
                .h_full()
                .min_h(0.0)
                .clip_rounded(10.)
                .child(preview),
        )
        .child(
            col()
                .key(STUDIO_INSPECTOR_COL_KEY)
                .w(insp_w)
                .shrink_by(0.0)
                .h_full()
                .min_h(0.0)
                .child(inspector),
        )
}

pub(super) fn choices<S: 'static>(
    key: &'static str,
    label: String,
    labels: &[String],
    selected: usize,
    disable_second: bool,
    t: WorkbenchTheme,
    pick: impl Fn(&mut S, usize, &mut Tx) + 'static,
) -> El {
    let pick = Rc::new(pick);
    let mut group = row()
        .key(key)
        .role("radiogroup")
        .label(label)
        .gap(2.)
        .items_center()
        .flex_wrap()
        .min_w(0.);
    for (idx, name) in labels.iter().enumerate() {
        let active = idx == selected;
        let disabled = idx == 1 && disable_second;
        let cb = Rc::clone(&pick);
        let mut option = row()
            .key(format!("{key}-{idx}"))
            .role("radio")
            .label(name.clone())
            .checked(active)
            .disabled(disabled)
            .h(26.)
            .px(9.)
            .radius(6.)
            .center()
            .shrink_by(0.)
            .fill(if active {
                t.accent.alpha(0.12)
            } else {
                Color::TRANSPARENT
            })
            .child(text(name.clone()).font(t.label_sm).color(if disabled {
                t.muted.alpha(0.55)
            } else if active {
                t.accent
            } else {
                t.muted
            }));
        if !disabled {
            option = option
                .focusable(true)
                .focus_ring(1., 1., crate::theme::focus_color(t))
                .hover(t.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |host: &mut S, tx: &mut Tx| cb(host, idx, tx));
        }
        group = group.child(option);
    }
    group
}

fn narrow_body<S: 'static>(
    studio: &SyntaxStudioState,
    cfg: &StudioViewConfig<'_>,
    active_note_preview: Option<El>,
    lens: &StudioLens<S>,
    dispatch: &StudioDispatch<S>,
) -> El {
    let theme = cfg.theme;

    let tab_labels = [
        tr("syntax_studio.tab_preview"),
        tr("syntax_studio.tab_library"),
        tr("syntax_studio.tab_inspector"),
    ];
    let selected_idx = match studio.narrow_tab {
        StudioNarrowTab::Preview => 0,
        StudioNarrowTab::Library => 1,
        StudioNarrowTab::Inspector => 2,
    };
    let l_tab = Rc::clone(lens);
    let tab_bar = choices(
        STUDIO_NARROW_TABS_KEY,
        tr("syntax_studio.narrow_tabs_label"),
        &tab_labels,
        selected_idx,
        false,
        theme,
        move |host: &mut S, idx, _tx| {
            let st = l_tab(host);
            if idx == 1 {
                st.focused_style = false;
            }
            st.narrow_tab = match idx {
                1 => StudioNarrowTab::Library,
                2 => StudioNarrowTab::Inspector,
                _ => StudioNarrowTab::Preview,
            };
        },
    );
    let panel = match studio.narrow_tab {
        StudioNarrowTab::Preview => col()
            .key(STUDIO_PREVIEW_COL_KEY)
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(preview_column(studio, cfg, active_note_preview, lens)),
        StudioNarrowTab::Library => col()
            .key(STUDIO_LIBRARY_COL_KEY)
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(library_column(studio, theme, true, lens, dispatch)),
        StudioNarrowTab::Inspector => col()
            .key(STUDIO_INSPECTOR_COL_KEY)
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(inspector_column(
                studio,
                theme,
                cfg.has_workspace,
                lens,
                dispatch,
            )),
    };

    col()
        .key("syntax-studio-narrow-layout")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(8.0)
                .fill(theme.raised)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.75))
                .child(tab_bar),
        )
        .child(panel)
}
