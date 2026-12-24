//! Media playback, retry, image resize, and local preview callbacks for rendered blocks.

use std::ops::Range;
use std::rc::Rc;

use pica_buffer::BufferOffset;

use super::super::render_ctx::BlockRenderCtx;
use super::callout_image::commit_image_width_resize;
use crate::rich_islands::media::{MediaCallbacks, handle_media_key};
use crate::state::{WindowHost as _, WorkbenchState};

pub(in crate::view) fn make_media_callbacks(
    ctx: &BlockRenderCtx<'_>,
) -> MediaCallbacks<WorkbenchState> {
    let doc_id = ctx.id;
    let pane_id = ctx.pane_id;
    let doc_rev = ctx.document.revision();
    let retry_path = ctx.doc_path.cloned();
    let editable = !ctx.policy.is_read_only();
    let wk_resize = ctx.wk.clone();
    MediaCallbacks::<WorkbenchState> {
        on_toggle_play: Rc::new(|s, doc, dest, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.toggle_play();
            }
        }),
        on_seek: Rc::new(|s, doc, dest, frac, done, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.seek_fraction(frac, !done);
            }
        }),
        on_toggle_mute: Rc::new(|s, doc, dest, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.toggle_mute();
            }
        }),
        on_volume: Rc::new(|s, doc, dest, vol, _| {
            if let Some(player) = s.app.islands.media.player(&doc, &dest) {
                player.set_volume(vol);
            }
        }),
        on_retry: Rc::new(move |s, doc, dest, _| {
            if let Some(path) = &retry_path {
                let decode_box = s
                    .windows
                    .values()
                    .next()
                    .map(|w| {
                        w.settings_panel
                            .applied_settings()
                            .typography
                            .max_line_width
                    })
                    .map_or(
                        crate::rich_islands::decode_box_for_column(
                            pica_settings::MAX_LINE_WIDTH_DEFAULT,
                        ),
                        crate::rich_islands::decode_box_for_column,
                    );
                s.app.islands.media.retry(
                    &doc,
                    &dest,
                    doc_rev,
                    &s.workspace.media_files(path),
                    decode_box,
                );
            }
        }),
        on_key: Rc::new(|s, doc, dest, ev, tx| {
            let Some(player) = s.app.islands.media.player(&doc, &dest) else {
                return false;
            };
            match handle_media_key(&player, ev) {
                crate::rich_islands::media::MediaKeyOutcome::Handled => true,
                crate::rich_islands::media::MediaKeyOutcome::Dismissed => {
                    let k = WorkbenchState::event_key(tx).to_owned();
                    if let Some(w) = s.windows.get_mut(&k) {
                        w.media_player_focus_index = None;
                    }
                    tx.focus(s.active_editor_key(&k), false);
                    true
                }
                crate::rich_islands::media::MediaKeyOutcome::Ignored => false,
            }
        }),
        on_resize_image: editable.then(|| {
            let cb: crate::rich_islands::media::MediaResizeCb<WorkbenchState> = Rc::new(
                move |s: &mut WorkbenchState,
                      node_range: Range<BufferOffset>,
                      spec: Option<crate::rich_islands::ImageSizeSpec>,
                      live_px: Option<f32>,
                      _tx: &mut rune::Tx| {
                    if let Some(px) = live_px {
                        s.with_window_mut(&wk_resize, |w| {
                            w.image_resize_preview = (px > 0.0).then_some((doc_id, node_range, px));
                        });
                        return;
                    }
                    s.with_window_mut(&wk_resize, |w| w.image_resize_preview = None);
                    let _ =
                        commit_image_width_resize(s, &wk_resize, doc_id, pane_id, node_range, spec);
                },
            );
            cb
        }),
        on_select_image: editable.then(|| {
            let cb: crate::rich_islands::media::MediaSelectImageCb<WorkbenchState> = Rc::new(
                ctx.wk
                    .on_action_tx(move |s, k, range: Range<BufferOffset>, tx| {
                        s.route(k, |w| {
                            if w.active_document() == Some(doc_id)
                                && w.window.active_pane_id(doc_id) == Some(pane_id)
                                && w.workspace
                                    .document(doc_id)
                                    .is_some_and(|doc| doc.revision() == doc_rev)
                            {
                                w.select_buffer_range(range, false);
                            }
                        });
                        tx.focus(s.active_editor_key(k), false);
                    }),
            );
            cb
        }),
        on_open_original: ctx.doc_path.cloned().map(|open_doc_path| {
            let wk_open = ctx.wk.clone();
            Rc::new(
                move |s: &mut WorkbenchState, _doc: String, dest: String, tx: &mut rune::Tx| {
                    let Some(rel) = crate::rich_islands::local_destination(&dest) else {
                        return;
                    };
                    let Some(abs) = s
                        .workspace
                        .media_files(&open_doc_path)
                        .resolve_local_preview(rel)
                    else {
                        return;
                    };
                    if let Ok(ws_rel) = abs.strip_prefix(s.workspace.root()) {
                        let rel_str = ws_rel.to_string_lossy().replace('\\', "/");
                        let _ = crate::workbench_host::open_workspace_path(
                            s,
                            wk_open.as_str(),
                            &rel_str,
                            false,
                            tx,
                        );
                    }
                },
            ) as _
        }),
    }
}
