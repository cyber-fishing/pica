use pica_markdown::{CodeAction, Diagnostic, DiagnosticSeverity};
use rune::{El, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Kit};

use crate::i18n::{diagnostic_message, fix_title, tr, tr_fmt};
use crate::theme::WorkbenchTheme;
use crate::ui_kit::button_base;

use super::types::{DisplayRow, DisplayRowKind, ProblemsCommand};

pub(super) fn render_display_row<S: 'static>(
    display_row: &DisplayRow,
    scanning: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    match &display_row.kind {
        DisplayRowKind::FileHeader {
            file_index,
            path,
            visible_count,
            total_count,
            has_safe_fixes,
            safe_edit_count,
        } => {
            let file_index = *file_index;
            let count_label = if visible_count == total_count {
                visible_count.to_string()
            } else {
                format!("{visible_count}/{total_count}")
            };
            let mut header = row()
                .w_full()
                .px(20.0)
                .py(8.0)
                .items_center()
                .gap(8.0)
                .fill(theme.raised)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
                .child(
                    text(path.as_str().to_owned())
                        .font(theme.ui_strong)
                        .color(theme.ink)
                        .truncate()
                        .shrink(),
                )
                .child(
                    Badge::new(count_label)
                        .variant(BadgeVariant::Neutral)
                        .mono()
                        .build(kit),
                )
                .child(spacer());
            if *has_safe_fixes {
                let label = if *safe_edit_count > 1 {
                    format!("{} ({safe_edit_count})", tr("problems.fix_safe_file"))
                } else {
                    tr("problems.fix_safe_file")
                };
                header = header.child(
                    Button::new(label)
                        .variant(ButtonVariant::Ghost)
                        .control_size(ControlSize::Small)
                        .disabled(scanning)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            on_command(s, ProblemsCommand::ApplyFileSafeFixes { file_index }, tx)
                        })
                        .build(kit)
                        .key(format!("workspace-fix-file-{file_index}")),
                );
            }
            header
        }
        DisplayRowKind::Diagnostic {
            file_index,
            diagnostic_index,
            diagnostic,
            expanded,
        } => render_diagnostic_row(
            *file_index,
            *diagnostic_index,
            diagnostic,
            *expanded,
            scanning,
            theme,
            kit,
            on_command,
        ),
        DisplayRowKind::SkippedHeader { count } => row()
            .w_full()
            .px(20.0)
            .py(10.0)
            .items_center()
            .gap(8.0)
            .fill(theme.warning.alpha(if theme.dark { 0.12 } else { 0.08 }))
            .border_sides([1.0, 0.0, 1.0, 0.0], theme.rule)
            .child(
                text(tr("problems.skipped_title"))
                    .font(theme.detail)
                    .color(theme.warning)
                    .wrap_anywhere()
                    .shrink(),
            )
            .child(
                Badge::new(count.to_string())
                    .variant(BadgeVariant::Warning)
                    .mono()
                    .build(kit),
            ),
        DisplayRowKind::SkippedFile { path } => row()
            .w_full()
            .px(28.0)
            .py(6.0)
            .fill(theme.paper)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
            .child(
                text(path.as_str().to_owned())
                    .font(theme.detail)
                    .color(theme.muted)
                    .truncate(),
            ),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_diagnostic_row<S: 'static>(
    file_index: usize,
    diagnostic_index: usize,
    diagnostic: &Diagnostic,
    expanded: bool,
    scanning: bool,
    theme: WorkbenchTheme,
    kit: &Kit,
    on_command: impl Fn(&mut S, ProblemsCommand, &mut Tx) + Clone + 'static,
) -> El {
    let (sev_label, sev_variant) = severity_badge(diagnostic.severity);
    let message = diagnostic_message(diagnostic);
    let (toggle_cmd, reveal_cmd) = (on_command.clone(), on_command.clone());

    let disclosure = button_base(
        format!("problem-expand-{file_index}-{diagnostic_index}"),
        tr(if expanded {
            "problems.collapse_details"
        } else {
            "problems.expand_details"
        }),
        theme,
    )
    .size(22.0, 22.0)
    .center()
    .radius(4.0)
    .hover_fill(theme.hover)
    .on_press(move |s: &mut S, tx: &mut Tx| {
        toggle_cmd(
            s,
            ProblemsCommand::ToggleExpanded {
                file_index,
                diagnostic_index,
            },
            tx,
        )
    })
    .child(
        text(if expanded { "▾" } else { "▸" })
            .font(theme.detail)
            .color(theme.muted),
    );

    let jump_area = button_base(
        format!("problem-jump-{file_index}-{diagnostic_index}"),
        message.clone(),
        theme,
    )
    .grow(1.0)
    .min_w(0.0)
    .items_center()
    .gap(8.0)
    .py(4.0)
    .px(4.0)
    .radius(4.0)
    .hover_fill(theme.hover)
    .on_press(move |s: &mut S, tx: &mut Tx| {
        reveal_cmd(
            s,
            ProblemsCommand::Reveal {
                file_index,
                diagnostic_index,
            },
            tx,
        )
    })
    .child(
        Badge::new(sev_label.clone())
            .variant(sev_variant)
            .build(kit),
    )
    .child(
        text(message.clone())
            .font(theme.ui)
            .color(theme.ink)
            .truncate()
            .shrink(),
    )
    .child(
        Badge::new(diagnostic.code.as_str())
            .variant(BadgeVariant::Subtle)
            .mono()
            .build(kit),
    );

    let mut summary_row = row()
        .w_full()
        .px(16.0)
        .py(5.0)
        .items_center()
        .gap(6.0)
        .child(disclosure)
        .child(jump_area);
    if !expanded && let Some((action_index, action)) = inline_quickfix(diagnostic) {
        let fix_cmd = on_command.clone();
        summary_row = summary_row.child(
            Button::new(fix_title(diagnostic, action))
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .disabled(scanning)
                .on_press(move |s: &mut S, tx: &mut Tx| {
                    fix_cmd(
                        s,
                        ProblemsCommand::ApplyQuickFix {
                            file_index,
                            diagnostic_index,
                            action_index,
                        },
                        tx,
                    )
                })
                .build(kit)
                .key(format!(
                    "problem-inline-fix-{file_index}-{diagnostic_index}"
                )),
        );
    }

    let mut container = col()
        .w_full()
        .fill(theme.paper)
        .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule)
        .child(summary_row);
    if expanded {
        let rule_line = tr_fmt!("problems.rule", code => diagnostic.code.as_str(), severity => sev_label, start => diagnostic.span.start.get(), end => diagnostic.span.end.get());
        let mut details = col()
            .key(format!("problem-details-{file_index}-{diagnostic_index}"))
            .w_full()
            .pl(44.0)
            .pr(20.0)
            .pb(12.0)
            .gap(6.0)
            .child(
                text(message)
                    .font(theme.detail)
                    .color(theme.ink)
                    .wrap_anywhere(),
            )
            .child(text(rule_line).font(theme.detail).color(theme.muted));
        for (i, (name, value)) in diagnostic.args.iter().enumerate() {
            details = details.child(
                text(format!("{name}: {value}"))
                    .key(format!("arg-{i}"))
                    .font(theme.detail)
                    .color(theme.muted),
            );
        }
        if !diagnostic.fixes.is_empty() {
            let mut fix_row = row().flex_wrap().items_center().gap(6.0);
            for (action_index, action) in diagnostic.fixes.iter().enumerate() {
                let cmd = on_command.clone();
                fix_row = fix_row.child(
                    Button::new(fix_title(diagnostic, action))
                        .variant(if action.is_preferred {
                            ButtonVariant::Neutral
                        } else {
                            ButtonVariant::Ghost
                        })
                        .control_size(ControlSize::Small)
                        .disabled(scanning)
                        .on_press(move |s: &mut S, tx: &mut Tx| {
                            cmd(
                                s,
                                ProblemsCommand::ApplyQuickFix {
                                    file_index,
                                    diagnostic_index,
                                    action_index,
                                },
                                tx,
                            )
                        })
                        .build(kit)
                        .key(format!(
                            "workspace-quickfix-{file_index}-{diagnostic_index}-{action_index}"
                        )),
                );
            }
            details = details.child(fix_row);
        }
        container = container.child(details);
    }
    container
}

fn inline_quickfix(diagnostic: &Diagnostic) -> Option<(usize, &CodeAction)> {
    diagnostic
        .fixes
        .iter()
        .enumerate()
        .find(|(_, a)| a.is_preferred)
        .or_else(|| diagnostic.fixes.first().map(|a| (0, a)))
}

fn severity_badge(severity: DiagnosticSeverity) -> (String, BadgeVariant) {
    match severity {
        DiagnosticSeverity::Error => (tr("problems.severity_error"), BadgeVariant::Danger),
        DiagnosticSeverity::Warning => (tr("problems.severity_warning"), BadgeVariant::Warning),
        DiagnosticSeverity::Info => (tr("problems.severity_info"), BadgeVariant::Subtle),
    }
}
