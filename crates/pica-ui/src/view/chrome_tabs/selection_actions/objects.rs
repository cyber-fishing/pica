use std::ops::Range;
use std::rc::Rc;

use pica_buffer::{BufferOffset, Revision};
use pica_editor::{PaneId, TableOp, TableView};
use pica_workspace::DocumentId;
use rune::{El, col, row, text};
use rune_kit::Menu;

use super::{chip, tools};
use crate::i18n::{tr, tr_fmt};
use crate::rich_islands::media::{ExtractedCstEmbed, ImageSizeSpec};
use crate::rich_islands::table::table_element_key_with_stable;
use crate::state::{WinKey, WindowHost, WindowView, WorkbenchRead, WorkbenchState};
use crate::theme::WorkbenchTheme;
use crate::view::{commit_image_width_resize, document::make_table_callbacks};

/// Revision and pane are both significant even when two embeds have the same URL.
#[derive(Clone, Copy)]
pub(super) struct Target {
    pub id: DocumentId,
    pub pane: PaneId,
    pub revision: Revision,
    pub selection: pica_buffer::Selection,
}

impl Target {
    pub(super) fn current(self, host: &WorkbenchState, key: &str) -> bool {
        host.active_doc_id(key) == Some(self.id)
            && host
                .windows
                .get(key)
                .and_then(|w| w.active_pane_id(self.id))
                == Some(self.pane)
            && host.workspace.document(self.id).is_some_and(|doc| {
                doc.revision() == self.revision
                    && doc.pane(self.pane).is_some_and(|p| {
                        p.projection() == pica_editor::ProjectionPolicy::LiveWysiwyg
                            && p.selections().primary() == self.selection
                            && p.marked_range().is_none()
                    })
            })
    }

    fn resize(
        self,
        host: &mut WorkbenchState,
        key: &str,
        range: Range<BufferOffset>,
        spec: Option<ImageSizeSpec>,
        tx: &mut rune::Tx,
    ) {
        if !self.current(host, key) {
            host.toast_warning(key, tr("inspector.failed"), tx);
            return;
        }
        let Some(before) = host
            .workspace
            .document(self.id)
            .map(|doc| doc.text().end().get())
        else {
            return;
        };
        if commit_image_width_resize(host, key, self.id, self.pane, range.clone(), spec)
            && let Some(doc) = host.workspace.document(self.id)
        {
            // Only this node changed. Keep the same figure selected even when
            // adding/removing the suffix changes all later byte offsets.
            let tail = before - range.end.get();
            let end = BufferOffset::new(doc.text().end().get() - tail);
            host.route(key, |w| {
                w.select_buffer_range(range.start..end, false);
            });
        }
        tx.focus(host.active_editor_key(key), false);
    }
}

pub(super) fn image(
    target: Target,
    wk: &WinKey,
    img: &ExtractedCstEmbed,
    theme: WorkbenchTheme,
) -> El {
    let mut presets = tools();
    for pct in [0_u8, 25, 50, 75, 100] {
        let spec = (pct != 0).then_some(ImageSizeSpec::Percent(f32::from(pct)));
        let label = if pct == 0 {
            tr("inspector.natural")
        } else {
            format!("{pct}%")
        };
        let range = img.node_range.clone();
        let active = spec == img.size_spec;
        presets = presets.child(
            chip(format!("inspector-image-preset-{pct}"), label, theme)
                .checked(active)
                .fill(if active {
                    theme.accent.alpha(0.14)
                } else {
                    rune::Color::TRANSPARENT
                })
                .on_press(wk.on_tx(move |s, k, tx| target.resize(s, k, range.clone(), spec, tx))),
        );
    }
    // Place the caret inside the marker, including for inline images.
    // Both Markdown and HTML image markers begin with one ASCII character.
    let start = BufferOffset::new(img.node_range.start.get() + 1);
    let title = tr("inspector.image");
    let status = match img.size_spec {
        Some(ImageSizeSpec::Pixels(px)) => format!("{title} · {px:.0} px"),
        Some(ImageSizeSpec::Percent(p)) => format!("{title} · {p}%"),
        None => title,
    };
    col()
        .key("inspector-image")
        .w_full()
        .min_w(0.0)
        .gap(4.0)
        .child(
            text(status)
                .font(theme.caption_strong)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(presets)
        .child(
            chip("inspector-image-source", tr("editor.edit_object"), theme).on_press(wk.on_tx(
                move |s, k, tx| {
                    if target.current(s, k) {
                        let block_idx = s
                            .workspace
                            .document(target.id)
                            .and_then(|doc| doc.syntax().top_level_index_at(start));
                        let opened = block_idx.is_some_and(|bi| {
                            crate::rich_editor::open_rich_editor_at(s, k, bi, start, tx)
                        });
                        if !opened {
                            s.route(k, |w| {
                                w.select_buffer_range(start..start, false);
                            });
                            tx.focus(s.active_editor_key(k), false);
                        }
                    }
                },
            )),
        )
}

pub(super) fn table(
    target: Target,
    state: &WindowView<'_>,
    wk: &WinKey,
    at: BufferOffset,
    theme: WorkbenchTheme,
) -> Option<El> {
    let (doc, _) = state.document_and_pane(target.id)?;
    let table = TableView::at(doc.syntax(), at)?;
    let (r, c) = table.cell_at(at)?;
    let range = table.range();
    let callbacks = make_table_callbacks(wk, target.id, target.pane, target.revision);
    let mut actions = tools();
    for (key, label, op) in [
        (
            "inspector-add-row",
            "inspector.row_after",
            TableOp::InsertRow { at: r + 1 },
        ),
        (
            "inspector-add-column",
            "inspector.col_after",
            TableOp::InsertColumn { at: c + 1 },
        ),
    ] {
        if matches!(op, TableOp::InsertColumn { .. }) && c >= table.column_count() {
            continue;
        }
        let apply = Rc::clone(&callbacks.on_apply_op);
        let range = range.clone();
        actions = actions.child(
            chip(key, tr(label), theme).on_press(wk.on_tx(move |s, k, tx| {
                if target.current(s, k) {
                    apply(s, range.clone(), op.clone(), tx);
                    tx.focus(s.active_editor_key(k), false);
                }
            })),
        );
    }
    let block_idx = doc.syntax().top_level_index_at(range.start).unwrap_or(0);
    let stable_id = state
        .window
        .virtual_height_table
        .borrow()
        .stable_id(target.id, block_idx);
    let menu_key = format!(
        "{}-actions",
        table_element_key_with_stable(doc.syntax(), range.start, Some(stable_id))
    );
    let open = state.window.sub.table_menu.is_open_for(&range);
    let toggle = callbacks.on_toggle_menu;
    let trigger = chip(format!("{menu_key}-button"), tr("inspector.more"), theme)
        .help(tr("table.actions"))
        .expanded(open)
        .on_press(wk.on_tx(move |s, k, tx| {
            if target.current(s, k) {
                toggle(s, range.clone(), (r, c), tx);
            }
        }));
    let menu = Menu::new(&menu_key)
        .trigger(trigger)
        .open(open)
        .build_trigger(&theme.kit());
    Some(
        col()
            .key("inspector-table")
            .w_full()
            .min_w(0.0)
            .gap(3.0)
            .child(
                row().w_full().child(
                    text(tr_fmt!("inspector.table", row => r+1, col => c+1))
                        .font(theme.caption_strong)
                        .color(theme.ink)
                        .truncate(),
                ),
            )
            .child(actions.child(menu)),
    )
}
