//! The Problems panel: structured diagnostics, details, navigation and guarded
//! QuickFix transactions for the active document.

use std::collections::HashSet;
use std::ops::Range;

use gpui::{
    Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use pica_buffer::{BufferOffset, Revision, Timestamp, Transaction};
use pica_editor::{DocumentSession, SessionError};
use pica_markdown::{
    Diagnostic, DiagnosticCode, DiagnosticSeverity, LintConfig, LintFixError,
    diagnostics_with_lints, preferred_lint_edits,
};
use pica_workspace::DocumentId;

use crate::components::{
    BadgeTone, Button, CountBadge, EmptyState, Icon, ListRow, SectionHeader, icon_button,
};
use crate::model::{ModelEvent, WorkspaceModel};
use crate::sidebar::visibility::PanelGate;
use crate::theme::Theme;

/// One diagnostic and the revision from which it was computed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProblemRow {
    /// The structured diagnostic; the panel never reparses display text.
    pub diagnostic: Diagnostic,
    /// The document revision that produced `diagnostic`.
    pub revision: Revision,
}

/// What the Problems panel asks the workbench to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProblemsEvent {
    /// Select and reveal this exact buffer range in the active editor.
    Reveal(Range<BufferOffset>),
}

/// Why a QuickFix was not applied.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum QuickFixError {
    /// There is no focused document.
    #[error("no document is focused")]
    NoDocument,
    /// The list was computed from an older document revision.
    #[error("the diagnostic is stale (revision {expected:?}, current {current:?})")]
    Stale {
        /// The revision held by the visible row.
        expected: Revision,
        /// The revision in the document now.
        current: Revision,
    },
    /// The current CST no longer has this diagnostic/action.
    #[error("the diagnostic or QuickFix is no longer available")]
    ActionUnavailable,
    /// The lint fixes cannot form one non-overlapping transaction.
    #[error(transparent)]
    Lint(#[from] LintFixError),
    /// The document session rejected the transaction.
    #[error(transparent)]
    Session(#[from] SessionError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct ProblemKey {
    code: DiagnosticCode,
    start: BufferOffset,
    end: BufferOffset,
}

impl ProblemKey {
    fn of(diagnostic: &Diagnostic) -> Self {
        Self {
            code: diagnostic.code,
            start: diagnostic.span.start,
            end: diagnostic.span.end,
        }
    }
}

struct PreparedFix {
    transaction: Transaction,
    revision: Revision,
    target: BufferOffset,
}

/// Resolves a visible row against the current CST. Edits are always taken from
/// the fresh diagnostic, never copied from a potentially stale row.
fn prepare_quickfix(
    document: &DocumentSession,
    config: &LintConfig,
    row: &ProblemRow,
    action_index: usize,
) -> Result<PreparedFix, QuickFixError> {
    let current = document.revision();
    if current != row.revision {
        return Err(QuickFixError::Stale {
            expected: row.revision,
            current,
        });
    }
    let Some(requested_action) = row.diagnostic.fixes.get(action_index) else {
        return Err(QuickFixError::ActionUnavailable);
    };
    let current_diagnostics = diagnostics_with_lints(document.syntax(), document.text(), config);
    let Some(current_diagnostic) = current_diagnostics
        .iter()
        .find(|candidate| **candidate == row.diagnostic)
    else {
        return Err(QuickFixError::ActionUnavailable);
    };
    let Some(action) = current_diagnostic
        .fixes
        .iter()
        .find(|action| action.kind == requested_action.kind)
    else {
        return Err(QuickFixError::ActionUnavailable);
    };
    Ok(PreparedFix {
        transaction: Transaction::new(action.edits.clone()),
        revision: current,
        target: current_diagnostic.span.start,
    })
}

struct PreparedLintFixes {
    transaction: Transaction,
    revision: Revision,
}

/// Recomputes all preferred lint fixes at the revision shown by the panel.
fn prepare_lint_fixes(
    document: &DocumentSession,
    config: &LintConfig,
    expected: Revision,
) -> Result<PreparedLintFixes, QuickFixError> {
    let current = document.revision();
    if current != expected {
        return Err(QuickFixError::Stale { expected, current });
    }
    let set = diagnostics_with_lints(document.syntax(), document.text(), config);
    let edits = preferred_lint_edits(&set)?;
    if edits.is_empty() {
        return Err(QuickFixError::ActionUnavailable);
    }
    Ok(PreparedLintFixes {
        transaction: Transaction::new(edits),
        revision: current,
    })
}

/// The Problems panel view.
pub struct ProblemsPanel {
    model: Entity<WorkspaceModel>,
    doc: Option<DocumentId>,
    revision: Option<Revision>,
    rows: Vec<ProblemRow>,
    expanded: HashSet<ProblemKey>,
    error: Option<SharedString>,
    gate: PanelGate,
    hidden_count: Option<usize>,
    _model_events: Subscription,
}

impl EventEmitter<ProblemsEvent> for ProblemsPanel {}

impl ProblemsPanel {
    /// Creates an empty panel; the workbench points it at the active document.
    pub fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&model, |this, _, event: &ModelEvent, cx| {
            let (ModelEvent::DocumentChanged(id) | ModelEvent::DiagnosticsChanged(id)) = event
            else {
                return;
            };
            if this.doc == Some(*id) {
                this.document_changed(cx);
            }
        });
        Self {
            model,
            doc: None,
            revision: None,
            rows: Vec::new(),
            expanded: HashSet::new(),
            error: None,
            gate: PanelGate::new(),
            hidden_count: None,
            _model_events: events,
        }
    }

    /// Shows diagnostics for `doc`, or a clear empty state when there is none.
    pub fn set_document(&mut self, doc: Option<DocumentId>, cx: &mut Context<Self>) {
        if self.doc == doc {
            return;
        }
        self.doc = doc;
        self.revision = None;
        self.expanded.clear();
        self.error = None;
        self.document_changed(cx);
    }

    /// Tells the panel whether it is on screen. A hidden panel keeps its last
    /// rows and catches up once when shown again.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.gate.set_visible(visible).is_some() {
            self.recompute(cx);
        }
    }

    /// How many times the rows were rebuilt (collected, sorted and compared).
    #[must_use]
    pub fn rebuilds(&self) -> usize {
        self.gate.runs()
    }

    /// The number the activity bar badge shows. A visible panel reports its
    /// rows; a hidden one only counts the model's cached diagnostics, without
    /// sorting or building rows, and remembers the count until the next change.
    pub fn badge_count(&mut self, cx: &mut Context<Self>) -> usize {
        if self.gate.is_visible() {
            return self.rows.len();
        }
        if let Some(count) = self.hidden_count {
            return count;
        }
        let doc = self.doc;
        let count = doc
            .and_then(|doc| {
                self.model
                    .update(cx, |model, cx| model.diagnostics(doc, cx))
            })
            .map_or(0, |set| set.as_slice().len());
        self.hidden_count = Some(count);
        count
    }

    fn document_changed(&mut self, cx: &mut Context<Self>) {
        let revision = self
            .doc
            .and_then(|doc| self.model.read(cx).document(doc))
            .map(|document| document.revision());
        if self.gate.admit(self.doc, revision) {
            self.recompute(cx);
        } else {
            self.hidden_count = None;
        }
    }

    /// The current rows, ordered by severity, code and exact buffer range.
    #[must_use]
    pub fn rows(&self) -> &[ProblemRow] {
        &self.rows
    }

    /// The revision represented by the current rows.
    #[must_use]
    pub fn revision(&self) -> Option<Revision> {
        self.revision
    }

    /// Whether the diagnostic's full details are expanded.
    #[must_use]
    pub fn is_expanded(&self, index: usize) -> bool {
        self.rows
            .get(index)
            .is_some_and(|row| self.expanded.contains(&ProblemKey::of(&row.diagnostic)))
    }

    /// A QuickFix rejection shown by the panel.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_ref().map(SharedString::as_ref)
    }

    /// Recomputes only when the focused document's revision changed.
    pub fn recompute(&mut self, cx: &mut Context<Self>) {
        self.gate.ran();
        self.hidden_count = None;
        let current = self.doc.and_then(|doc| {
            self.model.update(cx, |model, cx| {
                let revision = model.document(doc)?.revision();
                let set = model.diagnostics(doc, cx)?;
                let mut diagnostics = set.as_slice().to_vec();
                diagnostics.sort_by(|a, b| {
                    (a.severity, a.code, a.span.start, a.span.end).cmp(&(
                        b.severity,
                        b.code,
                        b.span.start,
                        b.span.end,
                    ))
                });
                Some((revision, diagnostics))
            })
        });
        let Some((revision, diagnostics)) = current else {
            if self.revision.take().is_some() || !self.rows.is_empty() {
                self.rows.clear();
                self.expanded.clear();
                cx.notify();
            }
            return;
        };
        if self.revision == Some(revision)
            && self
                .rows
                .iter()
                .map(|row| &row.diagnostic)
                .eq(diagnostics.iter())
        {
            return;
        }
        self.rows = diagnostics
            .into_iter()
            .map(|diagnostic| ProblemRow {
                diagnostic,
                revision,
            })
            .collect();
        self.expanded.retain(|key| {
            self.rows
                .iter()
                .any(|row| ProblemKey::of(&row.diagnostic) == *key)
        });
        self.revision = Some(revision);
        self.error = None;
        cx.notify();
    }

    /// Selects and reveals the diagnostic's exact source range.
    pub fn click_row(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(index) {
            cx.emit(ProblemsEvent::Reveal(row.diagnostic.span.clone()));
        }
    }

    /// Expands or collapses full details and CodeActions.
    pub fn toggle_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let key = ProblemKey::of(&row.diagnostic);
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        cx.notify();
    }

    /// Applies one fresh CodeAction as an atomic, undoable transaction guarded
    /// by the row's revision. The editor reveals the resulting source position.
    pub fn apply_quickfix(
        &mut self,
        index: usize,
        action_index: usize,
        cx: &mut Context<Self>,
    ) -> Result<Revision, QuickFixError> {
        let result = self.apply_quickfix_inner(index, action_index, cx);
        if let Err(error) = &result {
            self.recompute(cx);
            self.error = Some(error.to_string().into());
            cx.notify();
        }
        result
    }

    fn apply_quickfix_inner(
        &mut self,
        index: usize,
        action_index: usize,
        cx: &mut Context<Self>,
    ) -> Result<Revision, QuickFixError> {
        let doc = self.doc.ok_or(QuickFixError::NoDocument)?;
        let row = self
            .rows
            .get(index)
            .cloned()
            .ok_or(QuickFixError::ActionUnavailable)?;
        let prepared = {
            let model = self.model.read(cx);
            let document = model.document(doc).ok_or(QuickFixError::NoDocument)?;
            prepare_quickfix(document, model.session().lint_config(), &row, action_index)?
        };
        let committed = self
            .model
            .update(cx, |model, cx| {
                model.update_document(doc, cx, |document| {
                    document.commit(
                        None,
                        &prepared.transaction,
                        Some(prepared.revision),
                        Timestamp::from_millis(0),
                    )
                })
            })
            .ok_or(QuickFixError::NoDocument)??;
        let target = self
            .model
            .read(cx)
            .document(doc)
            .map_or(prepared.target, |document| {
                prepared.target.min(document.text().end())
            });
        self.error = None;
        self.recompute(cx);
        cx.emit(ProblemsEvent::Reveal(target..target));
        Ok(committed.revision)
    }

    /// Applies every preferred lint fix as one explicit, undoable transaction.
    /// Structural diagnostics and files other than the focused document are not touched.
    pub fn apply_lint_fixes(&mut self, cx: &mut Context<Self>) -> Result<Revision, QuickFixError> {
        let result = self.apply_lint_fixes_inner(cx);
        if let Err(error) = &result {
            self.recompute(cx);
            self.error = Some(error.to_string().into());
            cx.notify();
        }
        result
    }

    fn apply_lint_fixes_inner(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<Revision, QuickFixError> {
        let doc = self.doc.ok_or(QuickFixError::NoDocument)?;
        let expected = self.revision.ok_or(QuickFixError::ActionUnavailable)?;
        let prepared = {
            let model = self.model.read(cx);
            let document = model.document(doc).ok_or(QuickFixError::NoDocument)?;
            prepare_lint_fixes(document, model.session().lint_config(), expected)?
        };
        let committed = self
            .model
            .update(cx, |model, cx| {
                model.update_document(doc, cx, |document| {
                    document.commit(
                        None,
                        &prepared.transaction,
                        Some(prepared.revision),
                        Timestamp::from_millis(0),
                    )
                })
            })
            .ok_or(QuickFixError::NoDocument)??;
        self.error = None;
        self.recompute(cx);
        Ok(committed.revision)
    }
}

fn severity_label(severity: DiagnosticSeverity) -> gpui::SharedString {
    match severity {
        DiagnosticSeverity::Error => crate::i18n::tr("problems.severity_error"),
        DiagnosticSeverity::Warning => crate::i18n::tr("problems.severity_warning"),
        DiagnosticSeverity::Info => crate::i18n::tr("problems.severity_info"),
    }
}

impl Render for ProblemsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let tone = if self
            .rows
            .iter()
            .any(|row| row.diagnostic.severity == DiagnosticSeverity::Error)
        {
            BadgeTone::Danger
        } else if self
            .rows
            .iter()
            .any(|row| row.diagnostic.severity == DiagnosticSeverity::Warning)
        {
            BadgeTone::Warning
        } else {
            BadgeTone::Neutral
        };
        let empty = match (&self.doc, self.rows.is_empty()) {
            (None, true) => Some(
                EmptyState::new(Icon::FileText, crate::i18n::tr("problems.no_document"))
                    .description(crate::i18n::tr("problems.no_document_description")),
            ),
            (Some(_), true) => Some(
                EmptyState::new(Icon::Success, crate::i18n::tr("problems.none"))
                    .description(crate::i18n::tr("problems.none_description")),
            ),
            _ => None,
        };
        let has_lint_fixes = self
            .rows
            .iter()
            .any(|row| row.diagnostic.code.is_lint() && !row.diagnostic.fixes.is_empty());
        let rows = self.rows.iter().enumerate().map(|(index, row)| {
            let diagnostic = &row.diagnostic;
            let expanded = self.is_expanded(index);
            let severity_color = match diagnostic.severity {
                DiagnosticSeverity::Error => theme.math_error,
                DiagnosticSeverity::Warning => theme.callout_warning,
                DiagnosticSeverity::Info => theme.link,
            };
            let severity_icon = match diagnostic.severity {
                DiagnosticSeverity::Error => Icon::Error,
                DiagnosticSeverity::Warning => Icon::Warning,
                DiagnosticSeverity::Info => Icon::Info,
            };
            let jump = ListRow::new(
                ("problem-jump", index),
                crate::i18n::diagnostic_message(diagnostic),
            )
            .icon(severity_icon)
            .icon_color(severity_color)
            .detail(diagnostic.code.as_str())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.click_row(index, cx);
            }));
            let disclosure = icon_button(
                ("problem-expand", index),
                if expanded {
                    Icon::ChevronDown
                } else {
                    Icon::ChevronRight
                },
                if expanded {
                    crate::i18n::tr("problems.collapse_details")
                } else {
                    crate::i18n::tr("problems.expand_details")
                },
            )
            .inline_icon()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_row(index, cx);
            }));
            let mut item = div()
                .flex()
                .flex_col()
                .border_b_1()
                .border_color(shell.border)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(disclosure)
                        .child(div().flex_1().min_w_0().child(jump)),
                );
            if expanded {
                let args = diagnostic
                    .args
                    .iter()
                    .map(|(name, value)| div().child(format!("{name}: {value}")));
                item = item.child(
                    div()
                        .px(px(shell.panel_padding + shell.indent_step))
                        .pb(px(shell.panel_padding))
                        .flex()
                        .flex_col()
                        .gap(px(shell.gap))
                        .text_color(theme.text_muted)
                        .child(crate::i18n::diagnostic_message(diagnostic))
                        .child(crate::i18n::text(
                            "problems.rule",
                            &[
                                ("code".to_owned(), diagnostic.code.as_str().to_owned()),
                                (
                                    "severity".to_owned(),
                                    severity_label(diagnostic.severity).to_string(),
                                ),
                                ("start".to_owned(), diagnostic.span.start.get().to_string()),
                                ("end".to_owned(), diagnostic.span.end.get().to_string()),
                            ],
                            &format!(
                                "Rule: {} · {} · bytes {}..{}",
                                diagnostic.code.as_str(),
                                severity_label(diagnostic.severity),
                                diagnostic.span.start.get(),
                                diagnostic.span.end.get()
                            ),
                        ))
                        .children(args)
                        .children(diagnostic.fixes.iter().enumerate().map(
                            |(action_index, action)| {
                                let id = gpui::ElementId::from(("quickfix", index));
                                Button::new((id, action_index.to_string()))
                                    .label(crate::i18n::fix_title(diagnostic, action))
                                    .ghost()
                                    .small()
                                    .selected(action.is_preferred)
                                    .toggled(action.is_preferred)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.apply_quickfix(index, action_index, cx);
                                    }))
                            },
                        )),
                );
            }
            item
        });
        let mut header = SectionHeader::new(crate::i18n::tr("panels.problems"))
            .count(CountBadge::new(self.rows.len()).tone(tone));
        if has_lint_fixes {
            header = header.action(
                Button::new("fix-all-lints")
                    .label(crate::i18n::tr("problems.fix_all_lints"))
                    .ghost()
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let _ = this.apply_lint_fixes(cx);
                    })),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .children(self.error.clone().map(|error| {
                div()
                    .flex_none()
                    .px(px(shell.panel_padding))
                    .pb(px(shell.gap))
                    .text_color(theme.math_error)
                    .child(error)
            }))
            .child(
                div()
                    .id("problems-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(empty)
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_markdown::{DialectFlags, diagnostics};

    fn document(source: &str) -> DocumentSession {
        DocumentSession::from_bytes(source.as_bytes(), DialectFlags::pica()).expect("document")
    }

    fn row(document: &DocumentSession, code: DiagnosticCode) -> ProblemRow {
        let diagnostic = diagnostics(document.syntax(), document.text())
            .iter()
            .find(|diagnostic| diagnostic.code == code)
            .expect("diagnostic")
            .clone();
        ProblemRow {
            diagnostic,
            revision: document.revision(),
        }
    }

    #[test]
    fn unclosed_code_and_math_have_guarded_multi_strategy_fixes() {
        for (source, code) in [
            (
                "# 中文 🙂\r\n\r\n```rust\r\nfn main() {}\r\n",
                DiagnosticCode::Vmd001,
            ),
            ("# 中文 🙂\r\n\r\n$$\r\n\\alpha\r\n", DiagnosticCode::Vmd002),
        ] {
            let mut document = document(source);
            let row = row(&document, code);
            assert!(row.diagnostic.fixes.len() >= 2);
            let prepared =
                prepare_quickfix(&document, &LintConfig::default(), &row, 0).expect("fresh fix");
            document
                .commit(
                    None,
                    &prepared.transaction,
                    Some(prepared.revision),
                    Timestamp::from_millis(0),
                )
                .expect("apply");
            assert!(
                !diagnostics(document.syntax(), document.text())
                    .iter()
                    .any(|d| d.code == code)
            );
            assert!(matches!(
                prepare_quickfix(&document, &LintConfig::default(), &row, 0),
                Err(QuickFixError::Stale { .. })
            ));
        }
    }

    #[test]
    fn table_quickfix_preserves_cjk_emoji_and_crlf() {
        let source = "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 |\r\n";
        let mut document = document(source);
        let row = row(&document, DiagnosticCode::Vmd104);
        let prepared = prepare_quickfix(&document, &LintConfig::default(), &row, 0).expect("fix");
        document
            .commit(
                None,
                &prepared.transaction,
                Some(prepared.revision),
                Timestamp::from_millis(0),
            )
            .expect("apply");
        assert_eq!(
            document.text().to_string(),
            "| 名 🙂 | B |\r\n| --- | --- |\r\n| 值 | |\r\n"
        );
        assert!(
            !diagnostics(document.syntax(), document.text())
                .iter()
                .any(|d| d.code == DiagnosticCode::Vmd104)
        );
    }

    #[test]
    fn an_unknown_action_never_creates_a_transaction() {
        let document = document("```\nbody\n");
        let row = row(&document, DiagnosticCode::Vmd001);
        assert!(matches!(
            prepare_quickfix(&document, &LintConfig::default(), &row, usize::MAX),
            Err(QuickFixError::ActionUnavailable)
        ));
    }
}
