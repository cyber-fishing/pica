//! Image preview and structured property editor inside the Z-axis floating sheet.

use rune::{El, ScrollSpec, col, el, row, text};
use rune_kit::{ScrollBar as _, TextInput};

use crate::i18n::tr;
use crate::rich_islands::ImageSizeSpec;
use crate::state::{WinKey, WorkbenchState};
use crate::theme::WorkbenchTheme;

use super::{RichBlockDraft, RichDraftKind, effective_image_size};

#[allow(clippy::too_many_arguments)]
pub(super) fn build_image_body(
    state: &WorkbenchState,
    alt: &rune::TextEdit,
    destination: &rune::TextEdit,
    size_spec: Option<ImageSizeSpec>,
    custom_px: &rune::TextEdit,
    doc_rel: &str,
    wk: &WinKey,
    sheet_w: f32,
    body_max_h: f32,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let dest = destination.text.trim();
    let eff_size = effective_image_size(size_spec, custom_px.text.as_str());
    let slot = state.app.islands.media.snapshot(doc_rel, dest);
    let preview_box_w = (sheet_w - 64.0).clamp(200.0, 720.0);
    let preview_box_h = (body_max_h * 0.45).clamp(130.0, 280.0).floor();
    let (preview_content, dims_label) = match slot {
        Some(crate::rich_islands::MediaSlot::ImageReady { pixels, size, .. }) => {
            let (mut w, mut h) = crate::rich_islands::resolve_image_layout_box(
                Some(size),
                eff_size,
                preview_box_w,
                None,
            );
            if h > preview_box_h {
                let s = preview_box_h / h;
                w *= s;
                h *= s;
            }
            let img_label = if alt.text.trim().is_empty() {
                tr("editor.rich_editor_image")
            } else {
                alt.text.trim().to_owned()
            };
            (
                el().key("rich-editor-img-preview")
                    .label(img_label)
                    .w(w)
                    .h(h)
                    .radius(6.0)
                    .clip_rounded(6.0)
                    .pixels(&pixels),
                Some(format!("{} × {} px", size[0], size[1])),
            )
        }
        _ => (
            text(if dest.is_empty() { "—" } else { dest })
                .font(theme.mono_sm)
                .color(theme.muted)
                .truncate(),
            None,
        ),
    };
    let preview_pane = el()
        .w_full()
        .h(preview_box_h + 40.0)
        .min_w(0.0)
        .shrink_by(0.0)
        .clip_rounded(0.0)
        .fill(theme.canvas.alpha(0.35))
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.45))
        .child(
            col()
                .key("rich-editor-preview")
                .w_full()
                .h_full()
                .min_h(0.0)
                .px(20.0)
                .py(14.0)
                .gap(6.0)
                .items_center()
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(preview_content)
                .children(dims_label.map(|dims| {
                    text(dims)
                        .font(theme.mono_xs)
                        .color(theme.muted)
                        .single_line()
                }))
                .scroll_bar(&kit),
        );

    let wk_alt = wk.clone();
    let wk_dest = wk.clone();
    let wk_dest_chg = wk.clone();
    let wk_px = wk.clone();

    let mut presets = row().items_center().flex_wrap().gap(6.0);
    for pct in [0_u8, 25, 50, 75, 100] {
        let target_spec = (pct != 0).then_some(ImageSizeSpec::Percent(f32::from(pct)));
        let active = eff_size == target_spec;
        let label = if pct == 0 {
            tr("inspector.natural")
        } else {
            format!("{pct}%")
        };
        let wk_p = wk.clone();
        presets = presets.child(
            crate::ui_kit::action_chip_tx(
                format!("rich-editor-img-size-{pct}"),
                label,
                if active {
                    crate::ui_kit::Tone::Accent
                } else {
                    crate::ui_kit::Tone::Subtle
                },
                active,
                false,
                theme,
                wk_p.on_tx(move |s, k, _tx| {
                    if let Some(w) = s.windows.get_mut(k)
                        && let Some(RichBlockDraft {
                            kind: RichDraftKind::Image(img),
                            ..
                        }) = w.sub.rich_editor.active.as_mut()
                    {
                        img.size_spec = target_spec;
                        img.custom_px = rune::TextEdit::default();
                    }
                }),
            )
            .h(24.0),
        );
    }
    presets = presets.child(
        TextInput::new(custom_px)
            .label("px")
            .placeholder("px")
            .width(Some(72.0))
            .on_edit(move |s: &mut WorkbenchState| {
                let Some(w) = s.windows.get_mut(wk_px.as_str()) else {
                    unreachable!("window missing");
                };
                let Some(RichBlockDraft {
                    kind: RichDraftKind::Image(img),
                    ..
                }) = w.sub.rich_editor.active.as_mut()
                else {
                    unreachable!("image draft missing");
                };
                &mut img.custom_px
            })
            .build(&kit)
            .key("rich-editor-img-px"),
    );

    let form = col()
        .w_full()
        .min_w(0.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .child(
                    text(tr("editor.rich_editor_alt"))
                        .w(108.0)
                        .shrink_by(0.0)
                        .font(theme.caption)
                        .color(theme.muted),
                )
                .child(
                    TextInput::new(alt)
                        .label(tr("editor.rich_editor_alt"))
                        .width(None)
                        .on_edit(move |s: &mut WorkbenchState| {
                            let Some(w) = s.windows.get_mut(wk_alt.as_str()) else {
                                unreachable!("window missing");
                            };
                            let Some(RichBlockDraft {
                                kind: RichDraftKind::Image(img),
                                ..
                            }) = w.sub.rich_editor.active.as_mut()
                            else {
                                unreachable!("image draft missing");
                            };
                            &mut img.alt
                        })
                        .build(&kit)
                        .key("rich-editor-img-alt")
                        .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .child(
                    text(tr("editor.rich_editor_dest"))
                        .w(108.0)
                        .shrink_by(0.0)
                        .font(theme.caption)
                        .color(theme.muted),
                )
                .child(
                    TextInput::new(destination)
                        .label(tr("editor.rich_editor_dest"))
                        .width(None)
                        .on_edit(move |s: &mut WorkbenchState| {
                            let Some(w) = s.windows.get_mut(wk_dest.as_str()) else {
                                unreachable!("window missing");
                            };
                            let Some(RichBlockDraft {
                                kind: RichDraftKind::Image(img),
                                ..
                            }) = w.sub.rich_editor.active.as_mut()
                            else {
                                unreachable!("image draft missing");
                            };
                            &mut img.destination
                        })
                        .on_change(move |s: &mut WorkbenchState, _tx: &mut rune::Tx| {
                            let Some((doc_id, base_rev, doc_rel, dest)) = s
                                .windows
                                .get(wk_dest_chg.as_str())
                                .and_then(|w| w.sub.rich_editor.active.as_ref())
                                .and_then(|d| match &d.kind {
                                    RichDraftKind::Image(img) => Some((
                                        d.doc_id,
                                        d.base_revision,
                                        img.doc_rel.clone(),
                                        img.destination.text.trim().to_owned(),
                                    )),
                                    _ => None,
                                })
                            else {
                                return;
                            };
                            if !dest.is_empty()
                                && s.app.islands.media.snapshot(&doc_rel, &dest).is_none()
                                && let Some(dp) = s.workspace.document_path(doc_id).cloned()
                            {
                                let media = s.workspace.media_files(&dp);
                                let _ = s
                                    .app
                                    .islands
                                    .media
                                    .retry(&doc_rel, &dest, base_rev, &media, 480.0);
                            }
                        })
                        .build(&kit)
                        .key("rich-editor-img-dest")
                        .grow(1.0),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .items_center()
                .gap(10.0)
                .child(
                    text(tr("editor.rich_editor_width"))
                        .w(108.0)
                        .shrink_by(0.0)
                        .font(theme.caption)
                        .color(theme.muted),
                )
                .child(presets),
        );
    let form_scroll = form
        .max_h((body_max_h - preview_box_h - 40.0).max(140.0))
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .scroll_bar(&kit);
    col()
        .key("rich-editor-body-image")
        .w_full()
        .min_w(0.0)
        .child(preview_pane)
        .child(form_scroll)
}
