//! Z-axis in-app floating sheet UI for editing Math, Mermaid, Code, and Image blocks.
//!
//! Follows `#583` UI prohibitions: single calm sheet surface, crisp 1px hairlines,
//! zero nested decorative cards, zero glow/glassmorphism noise, and draft-only
//! commits (`Apply` / `⌘↵`) with low-frequency debounced previews.

use rune::{Color, El, Key, KeyEvent, ScrollSpec, col, el, icon, row, spacer, text, text_input};
use rune_kit::{Button, ButtonVariant, ControlSize, TextInput, glyphs};

use crate::i18n::tr;
use crate::rich_islands::math::block_math_preview_immediate;
use crate::state::{WinKey, WindowView, WorkbenchState};
use crate::theme::{WorkbenchTheme, focus_color};
use crate::view::blocks::object_toolbar::{ICON_EDIT_PEN, ICON_EXPORT_FILE, rich_icon_button};

use super::image_view::build_image_body;
use super::{
    RichBlockDraft, RichDraftKind, apply_rich_editor_draft, copy_rich_editor_draft,
    dismiss_rich_editor, export_rich_editor_draft,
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
    let sheet_w = (vp_w - 72.0).clamp(420.0, 920.0).floor();
    let sheet_max_h = (vp_h - 68.0).clamp(320.0, 740.0).floor();
    let scale = window_view.window.display_scale.max(1.0);
    let dirty = draft.is_dirty();
    let pending_preview = draft.is_preview_pending();

    let header = build_header(draft, wk, dirty, pending_preview, theme);
    let body = build_body(
        state,
        window_view,
        draft,
        wk,
        sheet_w,
        sheet_max_h,
        theme,
        scale,
    );

    let wk_key = wk.clone();
    let wk_esc = wk.clone();
    let dialog = col()
        .key("rich-editor-dialog")
        .role("dialog")
        .label(draft.title())
        .w(sheet_w)
        .max_w(sheet_w)
        .max_h(sheet_max_h)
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
        .on_key(
            move |s: &mut WorkbenchState, ev: &KeyEvent, tx: &mut rune::Tx| {
                let primary = if cfg!(any(target_os = "macos", target_os = "ios")) {
                    ev.mods.cmd
                } else {
                    ev.mods.ctrl
                };
                if primary && matches!(ev.key, Key::Enter) {
                    apply_rich_editor_draft(s, wk_key.as_str(), tx);
                    return true;
                }
                false
            },
        )
        .child(header)
        .child(body);

    let wk_bg = wk.clone();
    overlays.push(
        col()
            .key("rich-editor-backdrop")
            .label(tr("components.close"))
            .pin(Some(0.0), Some(0.0), Some(0.0), Some(0.0))
            .center()
            .fill(Color::BLACK.alpha(if theme.dark { 0.44 } else { 0.22 }))
            .on_press(wk_bg.on_tx(dismiss_rich_editor))
            .child(dialog),
    );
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

    let mut right = row()
        .items_center()
        .gap(6.0)
        .shrink_by(0.0)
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
        .min_w(0.0)
        .px(16.0)
        .py(10.0)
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
    let body_max_h = (sheet_max_h - 54.0).max(240.0);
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
            let preview_inner = block_math_preview_immediate(
                &state.app.islands.math,
                preview_source,
                theme,
                &sheet,
                scale,
                eq_label.as_deref(),
                Some((sheet_w - 48.0).max(240.0)),
            )
            .key("rich-editor-preview-capture");
            let preview_pane = col()
                .key("rich-editor-preview")
                .w_full()
                .min_w(0.0)
                .min_h(88.0)
                .max_h((body_max_h * 0.44).clamp(110.0, 260.0))
                .px(20.0)
                .py(14.0)
                .center()
                .scroll(ScrollSpec::default())
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
                .child(preview_inner);
            let wk_edit = wk.clone();
            let editor = text_input(source, theme.mono_sm)
                .key("rich-editor-source")
                .role("textbox")
                .label(tr("editor.rich_editor_math"))
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .w_full()
                .h((body_max_h * 0.46).clamp(130.0, 280.0))
                .px(16.0)
                .py(12.0)
                .fill(theme.canvas)
                .focus_ring(1.5, 0.0, focus_color(theme))
                .scroll(ScrollSpec::default())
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
                });
            col().w_full().min_w(0.0).child(preview_pane).child(editor)
        }
        RichDraftKind::Mermaid {
            source,
            preview_source,
            ..
        } => {
            let wide = sheet_w >= 700.0;
            let preview_w = if wide {
                (sheet_w * 0.54 - 24.0).max(260.0)
            } else {
                (sheet_w - 32.0).max(240.0)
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
            let editor_h = if wide {
                (body_max_h - 16.0).clamp(240.0, 520.0)
            } else {
                (body_max_h * 0.44).clamp(140.0, 260.0)
            };
            let editor = text_input(source, theme.mono_sm)
                .key("rich-editor-source")
                .role("textbox")
                .label(tr("editor.rich_editor_mermaid"))
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .w_full()
                .h(editor_h)
                .px(14.0)
                .py(12.0)
                .fill(theme.canvas)
                .focus_ring(1.5, 0.0, focus_color(theme))
                .scroll(ScrollSpec::default())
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
                });
            let preview_pane = col()
                .key("rich-editor-preview")
                .min_w(0.0)
                .min_h(160.0)
                .max_h(if wide {
                    editor_h
                } else {
                    (body_max_h * 0.48).clamp(160.0, 300.0)
                })
                .padding(12.0)
                .center()
                .scroll(ScrollSpec::default())
                .child(diagram);
            if wide {
                row()
                    .w_full()
                    .min_w(0.0)
                    .items_stretch()
                    .child(
                        col()
                            .w((sheet_w * 0.46).floor())
                            .min_w(240.0)
                            .border_sides([0.0, 1.0, 0.0, 0.0], theme.rule.alpha(0.45))
                            .child(editor),
                    )
                    .child(preview_pane.grow(1.0))
            } else {
                col()
                    .w_full()
                    .min_w(0.0)
                    .child(
                        preview_pane
                            .w_full()
                            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45)),
                    )
                    .child(editor)
            }
        }
        RichDraftKind::Code {
            language, source, ..
        } => {
            let kit = theme.kit();
            let wk_lang = wk.clone();
            let wk_code = wk.clone();
            let line_count = source.text.lines().count().max(1);
            let lang_bar = row()
                .w_full()
                .min_w(0.0)
                .px(16.0)
                .py(8.0)
                .items_center()
                .gap(10.0)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.4))
                .child(
                    text(tr("editor.rich_editor_lang"))
                        .font(theme.caption)
                        .color(theme.muted),
                )
                .child(
                    TextInput::new(language)
                        .label(tr("editor.rich_editor_lang"))
                        .placeholder("rust / python / ts ...")
                        .width(Some(180.0))
                        .on_edit(move |s: &mut WorkbenchState| {
                            let Some(w) = s.windows.get_mut(wk_lang.as_str()) else {
                                unreachable!("window missing");
                            };
                            let Some(RichBlockDraft {
                                kind: RichDraftKind::Code { language, .. },
                                ..
                            }) = w.sub.rich_editor.active.as_mut()
                            else {
                                unreachable!("code draft missing");
                            };
                            language
                        })
                        .build(&kit)
                        .key("rich-editor-code-lang"),
                )
                .child(spacer())
                .child(
                    text(format!("{line_count} L"))
                        .font(theme.mono_xs)
                        .color(theme.muted),
                );
            let editor = text_input(source, theme.mono_sm)
                .key("rich-editor-source")
                .role("textbox")
                .label(tr("editor.rich_editor_code"))
                .color(theme.ink)
                .caret(theme.accent, theme.selection)
                .w_full()
                .h((body_max_h - 56.0).clamp(200.0, 520.0))
                .px(16.0)
                .py(12.0)
                .fill(theme.canvas)
                .focus_ring(1.5, 0.0, focus_color(theme))
                .scroll(ScrollSpec::default())
                .on_edit(move |s: &mut WorkbenchState| {
                    let Some(w) = s.windows.get_mut(wk_code.as_str()) else {
                        unreachable!("window missing");
                    };
                    let Some(RichBlockDraft {
                        kind: RichDraftKind::Code { source, .. },
                        ..
                    }) = w.sub.rich_editor.active.as_mut()
                    else {
                        unreachable!("code draft missing");
                    };
                    source
                });
            col().w_full().min_w(0.0).child(lang_bar).child(editor)
        }
        RichDraftKind::Image(img) => build_image_body(
            state,
            &img.alt,
            &img.destination,
            img.size_spec,
            &img.custom_px,
            &img.doc_rel,
            wk,
            sheet_w,
            body_max_h,
            theme,
        ),
    }
}
