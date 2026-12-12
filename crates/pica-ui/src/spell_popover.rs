//! Anchored Spell & Grammar QuickFix popover UI built with `ui_kit` and
//! `frosted_surface` (`SystemMaterial::Popover`, zero `.backdrop_blur(...)`).

use pica_workbench::SpellDiagKind;
use rune::{El, Spring, SpringPair, Transition, Tx, col, el, row, text};

use crate::i18n::tr;
use crate::spell_host::SpellQuickFixPopover;
use crate::theme::{WorkbenchTheme, frosted_surface};
use crate::ui_kit::{button_base, icon_button_tx};

/// Builds the anchored Spell/Grammar QuickFix popover offering one-click
/// replacement suggestions, "Ignore once", and "Add to dictionary".
pub(crate) fn spell_quickfix_popover_view<S: 'static>(
    popover: &SpellQuickFixPopover,
    read_only: bool,
    theme: WorkbenchTheme,
    on_replace: impl Fn(&mut S, String, &mut Tx) + Clone + 'static,
    on_ignore: impl Fn(&mut S, String, &mut Tx) + Clone + 'static,
    on_add_dict: impl Fn(&mut S, String, &mut Tx) + Clone + 'static,
    on_close: impl Fn(&mut S, &mut Tx) + Clone + 'static,
) -> El {
    let diag = &popover.diagnostic;
    let (badge_label, badge_color) = match diag.kind {
        SpellDiagKind::Spelling => (tr("spell.kind_spelling"), theme.error),
        SpellDiagKind::Grammar => (tr("spell.kind_grammar"), theme.info),
    };

    let mut card = col()
        .key("spell-quickfix-popover-card")
        .w(320.0)
        .px(12.0)
        .py(10.0)
        .gap(6.0);

    card = card.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .child(
                text(format!("{badge_label} · {}", diag.matched_text))
                    .font(theme.detail)
                    .color(badge_color)
                    .truncate()
                    .min_w(0.0)
                    .shrink(),
            )
            .child(icon_button_tx(
                "spell-quickfix-close",
                "×",
                tr("components.close"),
                20.0,
                theme,
                move |s: &mut S, tx| on_close(s, tx),
            )),
    );

    card = card.child(
        text(diag.message.clone())
            .font(theme.ui)
            .color(theme.ink)
            .wrap_anywhere(),
    );

    card = card.child(el().w_full().h(1.0).fill(theme.rule));

    if read_only {
        card = card.child(
            row()
                .key("spell-quickfix-readonly")
                .w_full()
                .px(8.0)
                .py(5.0)
                .radius(5.0)
                .child(
                    text(tr("problems.quickfix_read_only"))
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        );
    } else if diag.suggestions.is_empty() {
        card = card.child(
            text(tr("spell.no_suggestions"))
                .font(theme.detail)
                .color(theme.muted),
        );
    } else {
        for (idx, suggestion) in diag.suggestions.iter().take(5).enumerate() {
            let cb = on_replace.clone();
            let rep = suggestion.clone();
            card = card.child(
                button_base(
                    format!("spell-quickfix-suggestion-{idx}"),
                    suggestion.clone(),
                    theme,
                )
                .preserve_focus_on_press(true)
                .w_full()
                .px(8.0)
                .py(5.0)
                .radius(5.0)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S, tx: &mut Tx| cb(s, rep.clone(), tx))
                .child(
                    text(suggestion.clone())
                        .font(theme.ui)
                        .color(theme.accent)
                        .a11y_hidden(),
                ),
            );
        }
    }

    card = card.child(el().w_full().h(1.0).fill(theme.rule));

    let ignore_word = diag.matched_text.clone();
    let ignore_label = tr("spell.ignore_once");
    let mut footer = row().w_full().items_center().gap(6.0).child(
        button_base("spell-quickfix-ignore", ignore_label.clone(), theme)
            .preserve_focus_on_press(true)
            .px(8.0)
            .py(4.0)
            .radius(5.0)
            .hover_fill(theme.hover)
            .on_press(move |s: &mut S, tx: &mut Tx| on_ignore(s, ignore_word.clone(), tx))
            .child(
                text(ignore_label)
                    .font(theme.caption)
                    .color(theme.muted)
                    .a11y_hidden(),
            ),
    );

    if diag.kind == SpellDiagKind::Spelling {
        let dict_word = diag.matched_text.clone();
        let dict_label = tr("spell.add_to_dictionary");
        footer = footer.child(
            button_base("spell-quickfix-add-dict", dict_label.clone(), theme)
                .preserve_focus_on_press(true)
                .px(8.0)
                .py(4.0)
                .radius(5.0)
                .hover_fill(theme.hover)
                .on_press(move |s: &mut S, tx: &mut Tx| on_add_dict(s, dict_word.clone(), tx))
                .child(
                    text(dict_label)
                        .font(theme.caption)
                        .color(theme.ink)
                        .a11y_hidden(),
                ),
        );
    }
    card = card.child(footer);

    let transition = Transition::scale(0.96)
        .combined(Transition::opacity())
        .springs(SpringPair::new(Spring::SNAPPY, Spring::SMOOTH));

    frosted_surface(card, theme, 8.0)
        .transition(transition)
        .anchored_fit(
            &popover.anchor_key,
            rune::Side::Bottom,
            rune::Align::Start,
            4.0,
        )
}
