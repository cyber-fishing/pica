//! Code block draft editor body with quick-pick language chips.

use rune::{El, TextEdit, col, row, spacer, text};
use rune_kit::{CodeEditor, TextInput};

use crate::i18n::tr;
use crate::state::{WinKey, WorkbenchState};
use crate::theme::WorkbenchTheme;

use super::{RichBlockDraft, RichDraftKind};

pub(super) fn build_code_body(
    language: &TextEdit,
    source: &TextEdit,
    wk: &WinKey,
    sheet_w: f32,
    body_h: f32,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let wk_lang = wk.clone();
    let wk_code = wk.clone();
    let line_count = source.text.lines().count().max(1);
    let lang_bar_h = 42.0_f32;
    let editor_h = (body_h - lang_bar_h).max(160.0).floor();
    let lang_trimmed = language.text.trim();
    let mut lang_chips = row().items_center().gap(4.0).shrink();
    for preset in ["rust", "python", "ts", "js", "bash", "json", "go", "sql"] {
        let active = lang_trimmed.eq_ignore_ascii_case(preset);
        let wk_p = wk.clone();
        lang_chips = lang_chips.child(
            crate::ui_kit::action_chip_tx(
                format!("rich-editor-lang-{preset}"),
                preset,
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
                            kind: RichDraftKind::Code { language, .. },
                            ..
                        }) = w.sub.rich_editor.active.as_mut()
                    {
                        language.text = preset.to_owned();
                    }
                }),
            )
            .h(22.0),
        );
    }
    let lang_bar = row()
        .w_full()
        .h(lang_bar_h)
        .min_w(0.0)
        .shrink_by(0.0)
        .px(16.0)
        .items_center()
        .gap(8.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule.alpha(0.4))
        .child(
            text(tr("editor.rich_editor_lang"))
                .font(theme.caption)
                .color(theme.muted)
                .shrink_by(0.0),
        )
        .child(
            TextInput::new(language)
                .label(tr("editor.rich_editor_lang"))
                .placeholder("rust / python / ts ...")
                .width(Some(140.0))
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
        .children((sheet_w >= 680.0).then_some(lang_chips))
        .child(spacer())
        .child(
            text(format!("{line_count} L"))
                .font(theme.mono_xs)
                .color(theme.muted)
                .shrink_by(0.0),
        );
    let mut code_ed = CodeEditor::new(source)
        .key("rich-editor-source")
        .label(tr("editor.rich_editor_code"))
        .style(theme.mono_sm)
        .line_numbers(true)
        .scroll_bar(true)
        .highlight_active_line(true)
        .highlight_matching_brackets(true)
        .plain()
        .height(editor_h)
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
    if !lang_trimmed.is_empty() {
        code_ed = code_ed.language(lang_trimmed);
    }
    let editor_pane = col()
        .w_full()
        .h(editor_h)
        .min_w(0.0)
        .min_h(0.0)
        .clip_rounded(0.0)
        .fill(theme.canvas)
        .child(code_ed.build(&kit));
    col()
        .key("rich-editor-body-code")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .child(lang_bar)
        .child(editor_pane)
}
