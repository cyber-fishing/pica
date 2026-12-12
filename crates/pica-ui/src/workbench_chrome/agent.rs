//! Explicit clipboard handoff. The app never chooses an external agent for the user.
use super::*;
use crate::ui_kit::{Tone, action_chip_tx};
use rune::{ScrollSpec, TextEdit};

#[derive(Debug)]
pub(crate) struct Draft {
    id: DocumentId,
    revision: pica_buffer::Revision,
    selection: pica_buffer::Selection,
    pub(crate) excerpt: String,
    instruction: TextEdit,
}

// Large selections are materialized once, when the user opens the preview.
#[derive(Clone)]
pub(crate) enum Excerpt {
    Alt(String),
    Range(std::ops::Range<pica_buffer::BufferOffset>),
}

pub(crate) fn prepare(
    wk: &WinKey,
    id: DocumentId,
    revision: pica_buffer::Revision,
    selection: pica_buffer::Selection,
    source: Excerpt,
    t: WorkbenchTheme,
) -> El {
    super::actions::item("agent-prepare", tr("desk.prepare"), &glyphs::COPY, "", t)
        .help(tr("desk.handoff"))
        .child(icon(&glyphs::CHEVRON_RIGHT, 12.).color(t.muted))
        .on_press(wk.on_tx(move |s, k, tx| {
            let Some(v) = s.view(Some(k)) else {
                return;
            };
            let Some((doc, pane)) = v.document_and_pane(id) else {
                return;
            };
            if v.active_document() != Some(id)
                || doc.revision() != revision
                || pane.selections().primary() != selection
            {
                return;
            }
            let excerpt = match &source {
                Excerpt::Alt(alt) => alt.clone(),
                Excerpt::Range(range) => doc.text().slice(range.clone()).into_owned(),
            };
            let draft = Draft {
                id,
                revision,
                selection,
                excerpt,
                instruction: TextEdit::default(),
            };
            s.with_window_mut(k, |w| w.agent_draft = Some(draft));
            tx.focus_when_shown("agent-instruction", false);
        }))
}

pub(super) fn view(v: &WindowView<'_>, wk: &WinKey, t: WorkbenchTheme) -> Option<El> {
    let draft = v.window.agent_draft.as_ref()?;
    let id = v.active_document()?;
    let (doc, pane) = v.document_and_pane(id)?;
    if id != draft.id
        || doc.revision() != draft.revision
        || draft.selection != pane.selections().primary()
    {
        return None;
    }
    let input = rune::text_input(&draft.instruction, t.ui)
        .key("agent-instruction")
        .role("textbox")
        .label(tr("desk.instruction"))
        .placeholder(tr("desk.instruction"), t.muted)
        .w_full()
        .min_w(0.)
        .h(92.)
        .padding(10.)
        .radius(8.)
        .fill(t.paper)
        .color(t.ink)
        .caret(t.accent, t.selection)
        .scroll(ScrollSpec::default())
        .on_edit(wk.lens(|w| {
            &mut w
                .agent_draft
                .as_mut()
                .unwrap_or_else(|| unreachable!("mounted agent draft"))
                .instruction
        }));
    let back = wk.on_win_tx(|w, tx| {
        w.agent_draft = None;
        tx.focus(crate::view::EDITOR_KEY, false);
    });
    Some(
        col()
            .key("agent-draft")
            .w_full()
            .min_w(0.)
            .h_full()
            .min_h(0.)
            .padding(14.)
            .gap(12.)
            .on_escape(back.clone())
            .child(action_chip_tx(
                "agent-back",
                tr("desk.return_actions"),
                Tone::Subtle,
                false,
                false,
                t,
                back,
            ))
            .child(
                text(tr("desk.excerpt_title"))
                    .font(t.heading_sm)
                    .color(t.ink),
            )
            .child(
                text(tr("desk.handoff"))
                    .font(t.detail)
                    .color(t.muted)
                    .wrap_anywhere(),
            )
            .child(input)
            .child(
                text(tr("desk.excerpt"))
                    .font(t.caption_strong)
                    .color(t.muted),
            )
            .child(
                col()
                    .w_full()
                    .min_w(0.)
                    .min_h(0.)
                    .grow(1.)
                    .scroll(ScrollSpec::default())
                    .child(
                        text(draft.excerpt.clone())
                            .key("agent-excerpt")
                            .font(t.ui)
                            .color(t.ink)
                            .wrap_anywhere(),
                    ),
            )
            .child(action_chip_tx(
                "agent-copy",
                tr("desk.copy_prompt"),
                Tone::Primary,
                false,
                draft.instruction.text.trim().is_empty(),
                t,
                wk.on_win_tx(|w, tx| {
                    if let Some(draft) = w.agent_draft.take() {
                        tx.copy(format!(
                            "{}\n\n{}\n{}",
                            draft.instruction.text.trim(),
                            tr("desk.excerpt"),
                            draft.excerpt
                        ));
                        tx.focus(crate::view::EDITOR_KEY, false);
                    }
                }),
            )),
    )
}
