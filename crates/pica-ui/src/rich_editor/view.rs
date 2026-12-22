//! Z-axis in-app floating sheet UI for editing Math, Mermaid, Code, and Image blocks.
//!
//! Follows `#583` UI prohibitions: single calm sheet surface, crisp 1px hairlines,
//! zero nested decorative cards, zero glow/glassmorphism noise, and draft-only
//! commits (`Apply` / `⌘↵`) with low-frequency debounced previews.

use rune::{Color, El, Key, KeyEvent, ScrollSpec, col, el, icon, row, text};
use rune_kit::{Button, ButtonVariant, CodeEditor, ControlSize, ScrollBar as _, glyphs};

use crate::i18n::tr;
use crate::rich_islands::math::block_math_preview_immediate;
use crate::state::{WinKey, WindowView, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::view::blocks::object_toolbar::{
    ICON_COPY_IMAGE, ICON_EDIT_PEN, ICON_EXPORT_FILE, rich_icon_button,
};

use super::code_view::build_code_body;
use super::image_view::build_image_body;
use super::{
    RichBlockDraft, RichDraftKind, apply_and_save_rich_editor, apply_rich_editor_draft,
    copy_rich_editor_draft, copy_rich_editor_image, dismiss_rich_editor, export_rich_editor_draft,
    force_discard_rich_editor, keep_editing_rich_editor, request_dismiss_rich_editor,
};

/// Mounts the centered Z-axis floating editor dialog onto root `overlays`
/// without altering the underlying document viewport layout or scroll offset.
pub(crate) fn mount_rich_block_editor_overlay(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    wk: &WinKey,
    theme: WorkbenchTheme,
    overlays: &mut Vec<El>,
) {
    let Some(draft) = window_view.window.sub.rich_editor.active.as_ref() else {
        return;
    };
    let vp_w = window_view.window.sub.viewport_width.max(640.0);
    let vp_h = window_view.window.sub.viewport_height.max(420.0);
    let sheet_w = (vp_w - 72.0).clamp(420.0, 960.0).floor();
    let sheet_max_h = (vp_h - 68.0).clamp(320.0, 760.0).floor();
    let scale = window_view.window.display_scale.max(1.0);
    let dirty = draft.is_dirty();
    let confirming_discard = dirty && window_view.window.sub.rich_editor.confirming_discard;
    let pending_preview = draft.is_preview_pending();
    let fixed_sheet_h = !matches!(draft.kind, RichDraftKind::Image(_));

    let header = build_header(draft, wk, dirty, pending_preview, theme);
    let discard_bar = confirming_discard.then(|| build_discard_confirm_bar(wk, theme));
    let body_sheet_h = if confirming_discard {
        (sheet_max_h - 40.0).max(280.0)
    } else {
        sheet_max_h
    };
    let body = build_body(
        state,
        window_view,
        draft,
        wk,
        sheet_w,
        body_sheet_h,
        theme,
        scale,
    );

    let wk_key = wk.clone();
    let wk_esc = wk.clone();
    let mut dialog = col()
        .key("rich-editor-dialog")
        .role("dialog")
        .label(draft.title())
        .w(sheet_w)
        .max_w(sheet_w)
        .max_h(sheet_max_h);
    if fixed_sheet_h {
        dialog = dialog.h(sheet_max_h);
    }
    let dialog = dialog
        .radius(10.0)
        .clip_rounded(10.0)
        .fill(theme.paper)
        .border(1.0, theme.rule)
        .shadow(
            14.0,
            36.0,
            Color::BLACK.alpha(if theme.dark { 0.45 } else { 0.16 }),
        )
        .on_press(|_s: &mut WorkbenchState, tx: &mut rune::Tx| tx.live_only())
        .on_escape(wk_esc.on_tx(dismiss_rich_editor))
        .on_key_preview(
            move |s: &mut WorkbenchState, ev: &KeyEvent, tx: &mut rune::Tx| {
                let primary = if cfg!(any(target_os = "macos", target_os = "ios")) {
                    ev.mods.cmd
                } else {
                    ev.mods.ctrl
                };
                if primary && !ev.mods.alt && !ev.mods.shift && matches!(ev.key, Key::Enter) {
                    apply_rich_editor_draft(s, wk_key.as_str(), tx);
                    return true;
                }
                let is_save_key = matches!(&ev.key, Key::Command('s' | 'S'))
                    || matches!(&ev.key, Key::Text(t) if t.eq_ignore_ascii_case("s"));
                if primary && !ev.mods.alt && !ev.mods.shift && is_save_key {
                    apply_and_save_rich_editor(s, wk_key.as_str(), tx);
                    return true;
                }
                false
            },
        )
        .child(header)
        .children(discard_bar)
        .child(body);

    let wk_bg = wk.clone();
    overlays.push(
        col()
            .key("rich-editor-backdrop")
            .role("presentation")
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .fill(Color::BLACK.alpha(if theme.dark { 0.44 } else { 0.22 }))
            .modal(true, |_: &mut WorkbenchState| {})
            .on_press(wk_bg.on_tx(|s, k, tx| request_dismiss_rich_editor(s, k, false, tx)))
            .child(dialog),
    );
}

fn build_discard_confirm_bar(wk: &WinKey, theme: WorkbenchTheme) -> El {
    let kit = theme.kit();
    let wk_keep = wk.clone();
    let wk_discard = wk.clone();
    let (_, warn_bg) = theme.callout_colors(crate::theme::CalloutFamily::Warning);
    row()
        .key("rich-editor-discard-banner")
        .w_full()
        .h(40.0)
        .min_w(0.0)
        .shrink_by(0.0)
        .px(16.0)
        .items_center()
        .justify_between()
        .gap(10.0)
        .fill(warn_bg)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .child(
            text(tr("editor.rich_editor_discard_prompt"))
                .font(theme.detail)
                .color(theme.ink)
                .truncate()
                .grow(1.0)
                .min_w(0.0),
        )
        .child(
            row()
                .items_center()
                .gap(6.0)
                .shrink_by(0.0)
                .child(
                    Button::new(tr("editor.rich_editor_keep_editing"))
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Small)
                        .on_press(wk_keep.on_tx(keep_editing_rich_editor))
                        .build(&kit)
                        .key("rich-editor-keep-editing"),
                )
                .child(
                    Button::new(tr("editor.rich_editor_discard_confirm"))
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Small)
                        .on_press(wk_discard.on_tx(force_discard_rich_editor))
                        .build(&kit)
                        .key("rich-editor-confirm-discard"),
                ),
        )
}

fn build_header(
    draft: &RichBlockDraft,
    wk: &WinKey,
    dirty: bool,
    pending_preview: bool,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let mut left = row()
        .items_center()
        .gap(8.0)
        .min_w(0.0)
        .shrink()
        .child(
            icon(&ICON_EDIT_PEN, 14.0)
                .color(if dirty { theme.accent } else { theme.muted })
                .a11y_hidden(),
        )
        .child(
            text(draft.title())
                .font(theme.label_sm)
                .color(theme.ink)
                .truncate(),
        );
    if dirty {
        left = left.child(
            el().key("rich-editor-dirty-dot")
                .label(tr("editor.rich_editor_modified"))
                .help(tr("editor.rich_editor_modified"))
                .size(6.0, 6.0)
                .radius(3.0)
                .fill(theme.accent),
        );
    }
    if pending_preview {
        left = left.child(
            text(tr("editor.rich_editor_updating"))
                .key("rich-editor-updating")
                .font(theme.micro)
                .color(theme.muted),
        );
    }

    let export_tip = match &draft.kind {
        RichDraftKind::Math { .. } | RichDraftKind::Mermaid { .. } => tr("editor.export_svg"),
        RichDraftKind::Image(_) => tr("editor.export_image"),
        RichDraftKind::Code { .. } => tr("editor.export_file"),
    };
    let copy_tip = match &draft.kind {
        RichDraftKind::Image(_) => tr("editor.copy_image_link"),
        _ => tr("editor.copy_source"),
    };

    let wk_copy = wk.clone();
    let wk_export = wk.clone();
    let wk_cancel = wk.clone();
    let wk_apply = wk.clone();

    let mut right = row().items_center().gap(6.0).shrink_by(0.0);
    if matches!(draft.kind, RichDraftKind::Image(_)) {
        let wk_copy_img = wk.clone();
        right = right.child(rich_icon_button(
            "rich-editor-copy-image".to_owned(),
            &ICON_COPY_IMAGE,
            tr("editor.copy_image"),
            false,
            theme,
            wk_copy_img.on_tx(copy_rich_editor_image),
        ));
    }
    right = right
        .child(rich_icon_button(
            "rich-editor-copy".to_owned(),
            &glyphs::COPY,
            copy_tip,
            false,
            theme,
            wk_copy.on_tx(copy_rich_editor_draft),
        ))
        .child(rich_icon_button(
            "rich-editor-export".to_owned(),
            &ICON_EXPORT_FILE,
            export_tip,
            false,
            theme,
            wk_export.on_tx(move |s, k, tx| export_rich_editor_draft(s, k, theme, tx)),
        ));

    if matches!(
        draft.kind,
        RichDraftKind::Math { .. } | RichDraftKind::Mermaid { .. }
    ) {
        let wk_png = wk.clone();
        let png_name = match draft.kind {
            RichDraftKind::Math { .. } => format!("formula-{}.png", draft.block_index + 1),
            _ => format!("diagram-{}.png", draft.block_index + 1),
        };
        right = right.child(
            Button::new("PNG")
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(wk_png.on_tx(move |_s, k, tx| {
                    crate::native_export::export_subtree_as_png(
                        "rich-editor-preview-capture".to_owned(),
                        png_name.clone(),
                        k.to_owned(),
                        tx,
                    );
                }))
                .build(&kit)
                .key("rich-editor-export-png")
                .help(tr("editor.export_png")),
        );
    }

    right = right
        .child(
            Button::new(tr("editor.rich_editor_cancel"))
                .variant(ButtonVariant::GhostMuted)
                .control_size(ControlSize::Small)
                .on_press(wk_cancel.on_tx(dismiss_rich_editor))
                .build(&kit)
                .key("rich-editor-cancel"),
        )
        .child(
            Button::new(tr("editor.rich_editor_apply"))
                .variant(ButtonVariant::Submit)
                .control_size(ControlSize::Small)
                .disabled(!dirty)
                .on_press(wk_apply.on_tx(|s, k, tx| {
                    let _ = apply_rich_editor_draft(s, k, tx);
                }))
                .build(&kit)
                .key("rich-editor-apply"),
        );

    row()
        .key("rich-editor-header")
        .w_full()
        .h(44.0)
        .min_w(0.0)
        .shrink_by(0.0)
        .px(16.0)
        .items_center()
        .justify_between()
        .gap(12.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.55))
        .child(left)
        .child(right)
}

#[allow(clippy::too_many_arguments)]
fn build_body(
    state: &WorkbenchState,
    window_view: &WindowView<'_>,
    draft: &RichBlockDraft,
    wk: &WinKey,
    sheet_w: f32,
    sheet_max_h: f32,
    theme: WorkbenchTheme,
    scale: f32,
) -> El {
    let kit = theme.kit();
    let body_h = (sheet_max_h - 46.0).max(240.0).floor();
    match &draft.kind {
        RichDraftKind::Math {
            source,
            eq_label,
            preview_source,
            ..
        } => {
            let applied = window_view.window.settings_panel.applied_settings();
            let sheet = crate::layout_engine::DocumentStyleSheet::resolve(
                theme,
                &applied.typography,
                &applied.styles,
            );
            let preview_h = (body_h * 0.44).clamp(120.0, 290.0).floor();
            let editor_h = (body_h - preview_h).max(130.0).floor();
            let preview_inner = block_math_preview_immediate(
                &state.app.islands.math,
                preview_source,
                theme,
                &sheet,
                scale,
                eq_label.as_deref(),
                Some((sheet_w - 64.0).max(220.0)),
            )
            .key("rich-editor-preview-capture");
            let preview_scroll = col()
                .key("rich-editor-preview")
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .px(24.0)
                .py(16.0)
                .items_center()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(preview_inner)
                .scroll_bar(&kit);
            let preview_pane = el()
                .w_full()
                .h(preview_h)
                .min_w(0.0)
                .shrink_by(0.0)
                .clip_rounded(0.0)
                .fill(theme.paper)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.50))
                .child(preview_scroll);
            let wk_edit = wk.clone();
            let editor = CodeEditor::new(source)
                .key("rich-editor-source")
                .label(tr("editor.rich_editor_math"))
                .style(theme.mono_sm)
                .line_numbers(true)
                .scroll_bar(true)
                .highlight_active_line(true)
                .highlight_matching_brackets(true)
                .plain()
                .height(editor_h)
                .on_edit(move |s: &mut WorkbenchState| {
                    let Some(w) = s.windows.get_mut(wk_edit.as_str()) else {
                        unreachable!("window missing during rich editor edit");
                    };
                    let Some(RichBlockDraft {
                        kind: RichDraftKind::Math { source, .. },
                        ..
                    }) = w.sub.rich_editor.active.as_mut()
                    else {
                        unreachable!("math draft missing during edit");
                    };
                    source
                })
                .build(&kit);
            let editor_pane = col()
                .w_full()
                .h(editor_h)
                .min_w(0.0)
                .min_h(0.0)
                .clip_rounded(0.0)
                .fill(theme.canvas)
                .child(editor);
            col()
                .key("rich-editor-body-math")
                .w_full()
                .grow(1.0)
                .min_w(0.0)
                .min_h(0.0)
                .child(preview_pane)
                .child(editor_pane)
        }
        RichDraftKind::Mermaid {
            source,
            preview_source,
            ..
        } => {
            let wide = sheet_w >= 700.0;
            let preview_w = if wide {
                (sheet_w * 0.54 - 36.0).max(240.0)
            } else {
                (sheet_w - 48.0).max(220.0)
            };
            let zoom_lens = wk.lens(|w| &mut w.sub.rich_editor.mermaid_zoom);
            let diagram = state
                .app
                .islands
                .mermaid
                .render_zoomable_card::<WorkbenchState>(
                    "rich-editor-mermaid-slot",
                    preview_source,
                    theme,
                    preview_w,
                    Some(&window_view.window.sub.rich_editor.mermaid_zoom),
                    zoom_lens,
                    None::<fn(&mut WorkbenchState, &mut rune::Tx)>,
                    None::<fn(&mut WorkbenchState, &mut rune::Tx)>,
                )
                .key("rich-editor-preview-capture");
            let wk_edit = wk.clone();
            let preview_h = if wide {
                body_h
            } else {
                (body_h * 0.46).clamp(140.0, 300.0).floor()
            };
            let editor_h = if wide {
                body_h
            } else {
                (body_h - preview_h).max(130.0).floor()
            };
            let editor = CodeEditor::new(source)
                .key("rich-editor-source")
                .label(tr("editor.rich_editor_mermaid"))
                .style(theme.mono_sm)
                .line_numbers(true)
                .scroll_bar(true)
                .highlight_active_line(true)
                .highlight_matching_brackets(true)
                .plain()
                .height(editor_h)
                .on_edit(move |s: &mut WorkbenchState| {
                    let Some(w) = s.windows.get_mut(wk_edit.as_str()) else {
                        unreachable!("window missing during rich editor edit");
                    };
                    let Some(RichBlockDraft {
                        kind: RichDraftKind::Mermaid { source, .. },
                        ..
                    }) = w.sub.rich_editor.active.as_mut()
                    else {
                        unreachable!("mermaid draft missing during edit");
                    };
                    source
                })
                .build(&kit);
            let preview_scroll = col()
                .key("rich-editor-preview")
                .w_full()
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .padding(14.0)
                .items_center()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(diagram)
                .scroll_bar(&kit);
            if wide {
                let left_w = (sheet_w * 0.46).floor().max(260.0);
                row()
                    .key("rich-editor-body-mermaid-wide")
                    .w_full()
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(0.0)
                    .items_stretch()
                    .child(
                        col()
                            .w(left_w)
                            .h(body_h)
                            .min_w(240.0)
                            .clip_rounded(0.0)
                            .fill(theme.canvas)
                            .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule.alpha(0.45))
                            .child(editor),
                    )
                    .child(
                        el().grow(1.0)
                            .h(body_h)
                            .min_w(0.0)
                            .clip_rounded(0.0)
                            .fill(theme.paper)
                            .child(preview_scroll),
                    )
            } else {
                col()
                    .key("rich-editor-body-mermaid-stacked")
                    .w_full()
                    .grow(1.0)
                    .min_w(0.0)
                    .min_h(0.0)
                    .child(
                        el().w_full()
                            .h(preview_h)
                            .min_w(0.0)
                            .shrink_by(0.0)
                            .clip_rounded(0.0)
                            .fill(theme.paper)
                            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
                            .child(preview_scroll),
                    )
                    .child(
                        col()
                            .w_full()
                            .h(editor_h)
                            .min_w(0.0)
                            .min_h(0.0)
                            .clip_rounded(0.0)
                            .fill(theme.canvas)
                            .child(editor),
                    )
            }
        }
        RichDraftKind::Code {
            language, source, ..
        } => build_code_body(language, source, wk, sheet_w, body_h, theme),
        RichDraftKind::Image(img) => build_image_body(
            state,
            &img.alt,
            &img.destination,
            img.size_spec,
            &img.custom_px,
            &img.doc_rel,
            wk,
            sheet_w,
            body_h,
            theme,
        ),
    }
}
