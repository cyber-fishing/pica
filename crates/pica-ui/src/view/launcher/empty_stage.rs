//! Empty-document fallback and direct-start Workspace Empty Stage views.

use rune::{El, ScrollSpec, col, el, row, text};

use crate::state::{WinKey, WindowView, WorkbenchState};
use crate::theme::WorkbenchTheme;

pub(crate) fn empty_state(theme: WorkbenchTheme) -> El {
    col()
        .key("empty-state")
        .w_full()
        .min_w(0.0)
        .grow(1.0)
        .min_h(0.0)
        .items_start()
        .px(24.0)
        .py(32.0)
        .gap(10.0)
        .child(
            text(crate::i18n::tr("welcome.empty_doc_title"))
                .key("empty-title")
                .font(theme.title)
                .color(theme.ink)
                .wrap_anywhere(),
        )
        .child(
            text(crate::i18n::tr("welcome.empty_doc_subtitle"))
                .key("empty-message")
                .font(theme.ui)
                .color(theme.muted)
                .wrap_anywhere(),
        )
}

/// JetBrains/Craft-style direct-start writing stage displayed inside an open
/// Workspace when zero tabs are open. Offers one-click blank note creation,
/// Quick Open (`⌘P`), and up to 5 recently edited Markdown notes.
pub(crate) fn workspace_empty_stage_view(
    _state: &WorkbenchState,
    window_view: &WindowView<'_>,
    window_key: &str,
    theme: WorkbenchTheme,
) -> El {
    let kit = theme.kit();
    let wk = WinKey::new(window_key);
    let recent_notes = &window_view.window.sub.empty_stage_recent_notes;
    let compact_pane = window_view.window.sub.dock.pane_count() > 1
        || window_view.window.sub.viewport_width < 760.0;
    let pad_x = if compact_pane { 12.0 } else { 48.0 };
    let pad_y = if compact_pane { 24.0 } else { 48.0 };

    let mut stage = col()
        .w_full()
        .min_w(0.0)
        .max_w(520.0)
        .gap(18.0)
        .child(
            col()
                .w_full()
                .min_w(0.0)
                .gap(5.0)
                .child(
                    text(crate::i18n::tr("welcome.empty_doc_title"))
                        .key("empty-title")
                        .font(theme.title)
                        .color(theme.ink)
                        .wrap_anywhere(),
                )
                .child(
                    text(crate::i18n::tr("welcome.empty_doc_subtitle"))
                        .key("empty-message")
                        .font(theme.detail)
                        .color(theme.muted)
                        .wrap_anywhere(),
                ),
        )
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .flex_wrap()
                .gap(8.0)
                .child(
                    rune_kit::Button::new(crate::i18n::tr("welcome.new_blank_note"))
                        .variant(rune_kit::ButtonVariant::Submit)
                        .on_press(
                            wk.on_tx(crate::workbench_host::create_quick_blank_note_in_workspace),
                        )
                        .build(&kit)
                        .min_w(0.0)
                        .cursor(rune::Cursor::Pointer)
                        .key("empty-stage-new-note"),
                )
                .child(
                    rune_kit::Button::new(format!(
                        "{}  {}",
                        crate::i18n::tr("welcome.quick_open_hint"),
                        if cfg!(target_os = "macos") {
                            "⌘P"
                        } else {
                            "Ctrl+P"
                        }
                    ))
                    .variant(rune_kit::ButtonVariant::Outline)
                    .on_press(wk.on_tx(|s, k, tx| {
                        crate::workbench_host::dispatch_command_effect(
                            s,
                            k,
                            crate::commands::CommandEffect::QuickOpen,
                            tx,
                        );
                    }))
                    .build(&kit)
                    .min_w(0.0)
                    .cursor(rune::Cursor::Pointer)
                    .key("empty-stage-quick-open"),
                )
                .child({
                    let guide_label = crate::i18n::tr("welcome.open_starter_guide");
                    let btn = if let Some(spec) =
                        pica_workbench::ui_mirror::lookup_control_by_key("open-starter-guide-btn")
                    {
                        crate::ui_kit::action_button(spec, guide_label.clone(), theme)
                    } else {
                        crate::ui_kit::button_base(
                            "open-starter-guide-btn",
                            guide_label.clone(),
                            theme,
                        )
                    };
                    btn.h(32.0)
                        .min_w(0.0)
                        .shrink()
                        .px(12.0)
                        .center()
                        .radius(6.0)
                        .fill(theme.sunken)
                        .on_press(wk.on_tx(|s, k, tx| {
                            crate::workbench_host::dispatch_command_effect(
                                s,
                                k,
                                crate::commands::CommandEffect::OpenStarterGuide,
                                tx,
                            );
                        }))
                        .child(
                            text(guide_label)
                                .font(theme.label_sm)
                                .color(theme.ink)
                                .min_w(0.0)
                                .truncate()
                                .a11y_hidden(),
                        )
                }),
        );

    if !recent_notes.is_empty() {
        let mut list = col()
            .key("empty-stage-recent-list")
            .w_full()
            .min_w(0.0)
            .gap(4.0);
        list = list.child(
            text(crate::i18n::tr("welcome.recent_in_workspace"))
                .font(theme.label_sm)
                .color(theme.muted)
                .w_full()
                .min_w(0.0)
                .truncate(),
        );
        for (idx, note) in recent_notes.iter().enumerate() {
            let rel = note.rel_path.clone();
            list = list.child(
                crate::ui_kit::button_base(
                    format!("empty-stage-recent-{idx}"),
                    note.title.clone(),
                    theme,
                )
                .w_full()
                .min_w(0.0)
                .px(8.0)
                .py(7.0)
                .gap(8.0)
                .items_center()
                .radius(5.0)
                .on_press(wk.on_tx(move |s, k, tx| {
                    let _ = crate::workbench_host::open_workspace_path_interactive(
                        s, k, &rel, false, tx,
                    );
                }))
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .gap(1.0)
                        .child(
                            text(&note.title)
                                .font(theme.detail)
                                .color(theme.ink)
                                .truncate(),
                        )
                        .child(
                            text(&note.rel_path)
                                .font(theme.caption)
                                .color(theme.muted)
                                .truncate()
                                .a11y_hidden(),
                        ),
                ),
            );
        }
        stage = stage
            .child(el().w_full().h(1.0).fill(theme.rule.alpha(0.5)))
            .child(list);
    }

    rune_kit::ScrollBar::scroll_bar(
        col()
            .key("empty-state")
            .w_full()
            .min_w(0.0)
            .grow(1.0)
            .min_h(0.0)
            .items_start()
            .px(pad_x)
            .py(pad_y)
            .scroll(ScrollSpec::default())
            .child(stage),
        &theme.kit(),
    )
}
