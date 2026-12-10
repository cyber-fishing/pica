//! Compact YAML/TOML frontmatter card island built over `pica-editor`'s CST metadata API.
//!
//! Malformed, unclosed, or non-map frontmatter blocks are never folded into a card
//! and stay editable as raw Markdown source. Draft toggle updates go directly through
//! [`pica_editor::frontmatter_set_draft`] as lossless, format-preserving transactions.

use pica_buffer::{BufferOffset, TextSource, UndoPolicy};
use pica_editor::{
    DocumentSession, FRONTMATTER_SUMMARY_LIMIT, FrontmatterDraft, FrontmatterError,
    FrontmatterPublication, FrontmatterSummary, PaneId, SessionError, frontmatter_draft,
    frontmatter_metadata, frontmatter_set_draft, frontmatter_summary, has_frontmatter,
};
use rune::{El, TextStyle, Tx, col, row, spacer, text};
use rune_kit::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize};

use crate::i18n::{text as i18n_text, tr};
use crate::theme::WorkbenchTheme;

/// Leading frontmatter fence syntax detected from the document buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrontmatterFormatKind {
    /// `--- ... ---` YAML frontmatter.
    Yaml,
    /// `+++ ... +++` TOML frontmatter.
    Toml,
}

impl FrontmatterFormatKind {
    /// Short uppercase format label shown in the card header.
    #[must_use]
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
        }
    }
}

/// Compact, bounded metadata model ready for [`frontmatter_card_view`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrontmatterCard {
    /// YAML or TOML syntax kind.
    pub format: FrontmatterFormatKind,
    /// Up to 5 ordinary fields + omitted count + draft/publication state.
    pub summary: FrontmatterSummary,
    /// Explicit draft state computed via [`pica_editor::frontmatter_draft`].
    pub draft: FrontmatterDraft,
}

/// Why toggling the frontmatter `draft` flag failed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub(crate) enum FrontmatterToggleError {
    /// Frontmatter is malformed, ambiguous, or cannot be edited losslessly.
    #[error(transparent)]
    Frontmatter(#[from] FrontmatterError),
    /// The document session rejected the transaction.
    #[error(transparent)]
    Session(#[from] SessionError),
}

impl FrontmatterToggleError {
    /// Localized user-facing explanation suitable for a notice or toast.
    #[must_use]
    pub(crate) fn user_message(&self) -> String {
        match self {
            Self::Frontmatter(FrontmatterError::InvalidDraft) => tr("frontmatter.invalid_draft"),
            Self::Frontmatter(_) => tr("frontmatter.invalid_metadata"),
            Self::Session(err) => err.to_string(),
        }
    }
}

/// Inspects the leading frontmatter block of `document` via `pica-editor`.
///
/// Returns `None` when the document has no leading frontmatter or when the block
/// is unclosed, malformed, or not a YAML/TOML key-value map.
#[must_use]
pub(crate) fn inspect_frontmatter(document: &DocumentSession) -> Option<FrontmatterCard> {
    if !has_frontmatter(document.syntax()) {
        return None;
    }
    let metadata = frontmatter_metadata(document.syntax(), document.text())?;
    let draft = frontmatter_draft(&metadata);
    let summary = frontmatter_summary(&metadata);
    let prefix_end = BufferOffset::new(3).min(document.text().end());
    let prefix = document
        .text()
        .slice(BufferOffset::ZERO..prefix_end)
        .into_owned();
    let format = if prefix == "+++" {
        FrontmatterFormatKind::Toml
    } else {
        FrontmatterFormatKind::Yaml
    };
    Some(FrontmatterCard {
        format,
        summary,
        draft,
    })
}

/// Applies a lossless `draft` toggle to `document` via [`pica_editor::frontmatter_set_draft`].
///
/// Returns `Ok(true)` when a transaction was committed, `Ok(false)` when `draft`
/// already had the requested value, or `Err` when the existing metadata/draft field
/// cannot be updated safely.
pub(crate) fn set_frontmatter_draft(
    document: &mut DocumentSession,
    pane: Option<PaneId>,
    draft: bool,
) -> Result<bool, FrontmatterToggleError> {
    let Some(tx) = frontmatter_set_draft(document.syntax(), document.text(), draft)? else {
        return Ok(false);
    };
    let tx = tx.with_undo_policy(UndoPolicy::Boundary);
    let revision = document.revision();
    let _ = document.commit(
        pane,
        &tx,
        Some(revision),
        crate::state::monotonic_now_timestamp(),
    )?;
    document.break_undo_step();
    Ok(true)
}

/// Renders a compact frontmatter card when `document` begins with valid closed YAML/TOML metadata.
#[must_use]
pub(crate) fn frontmatter_island_view<S: 'static>(
    document: &DocumentSession,
    theme: WorkbenchTheme,
    on_toggle_draft: impl Fn(&mut S, bool, &mut Tx) + 'static,
    on_edit_source: impl Fn(&mut S, &mut Tx) + 'static,
) -> Option<El> {
    let card = inspect_frontmatter(document)?;
    Some(frontmatter_card_view(
        &card,
        theme,
        on_toggle_draft,
        on_edit_source,
    ))
}

/// Renders the compact YAML/TOML metadata card with a `Draft` switch, publication
/// status badge, "Edit Source" button, up to 5 key/value fields, and a "+N more" footer.
#[must_use]
pub(crate) fn frontmatter_card_view<S: 'static>(
    card: &FrontmatterCard,
    theme: WorkbenchTheme,
    on_toggle_draft: impl Fn(&mut S, bool, &mut Tx) + 'static,
    on_edit_source: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let kit = theme.kit();
    let is_draft = card.draft == FrontmatterDraft::Draft;
    let is_unknown = card.draft == FrontmatterDraft::Unknown;
    let next_draft = !is_draft;

    let (badge_label, badge_variant, status_detail, status_color) =
        publication_presentation(&card.summary, card.draft, theme);

    let format_badge = Badge::new(card.format.label())
        .variant(BadgeVariant::Subtle)
        .mono()
        .build(&kit);

    let status_badge = Badge::new(badge_label).variant(badge_variant).build(&kit);

    let draft_switch = crate::theme::pica_switch_tx(
        is_draft,
        tr("frontmatter.draft"),
        true,
        is_unknown,
        theme,
        move |s: &mut S, tx: &mut Tx| {
            on_toggle_draft(s, next_draft, tx);
        },
    );

    let edit_source_btn = Button::new(tr("frontmatter.edit_source"))
        .variant(ButtonVariant::GhostMuted)
        .control_size(ControlSize::Small)
        .on_press_tx(on_edit_source)
        .build(&kit);

    let header = row()
        .key("frontmatter-header")
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            text(tr("frontmatter.title"))
                .font(TextStyle::new(theme.ui.size, 620.0).lh(theme.ui.line_height))
                .color(theme.ink),
        )
        .child(format_badge)
        .child(status_badge)
        .child(spacer())
        .child(draft_switch)
        .child(edit_source_btn);

    let status_line = row()
        .key("frontmatter-publication")
        .role("status")
        .label(status_detail.clone())
        .help(tr("frontmatter.workspace_visibility_hint"))
        .w_full()
        .items_center()
        .child(
            text(status_detail)
                .font(theme.detail)
                .color(status_color)
                .truncate()
                .shrink()
                .a11y_hidden(),
        );

    let mut root = col()
        .key("frontmatter-card")
        .role("region")
        .label(tr("frontmatter.title"))
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(6.0)
        .fill(theme.raised)
        .border(1.0, theme.rule)
        .radius(8.0)
        .child(header)
        .child(status_line);

    for (idx, field) in card
        .summary
        .fields
        .iter()
        .take(FRONTMATTER_SUMMARY_LIMIT)
        .enumerate()
    {
        root = root.child(
            row()
                .key(format!("frontmatter-field-{idx}"))
                .w_full()
                .pt(6.0)
                .gap(12.0)
                .items_center()
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
                .child(
                    text(field.key.clone())
                        .w(128.0)
                        .font(theme.detail)
                        .color(theme.muted)
                        .truncate(),
                )
                .child(
                    text(field.value.clone())
                        .grow(1.0)
                        .min_w(0.0)
                        .font(theme.ui)
                        .color(theme.ink)
                        .truncate(),
                ),
        );
    }

    if card.summary.omitted > 0 {
        let more_label = i18n_text(
            "frontmatter.more_fields",
            &[("count".to_owned(), card.summary.omitted.to_string())],
            &format!("+{} more", card.summary.omitted),
        );
        root = root.child(
            row()
                .key("frontmatter-more")
                .w_full()
                .pt(6.0)
                .border_sides([1.0, 0.0, 0.0, 0.0], theme.rule)
                .child(text(more_label).font(theme.detail).color(theme.muted)),
        );
    }

    root
}

fn publication_presentation(
    summary: &FrontmatterSummary,
    draft: FrontmatterDraft,
    theme: WorkbenchTheme,
) -> (String, BadgeVariant, String, rune::Color) {
    match summary.publication {
        FrontmatterPublication::Published => (
            tr("frontmatter.status_published"),
            BadgeVariant::Success,
            tr("frontmatter.website_allowed"),
            theme.muted,
        ),
        FrontmatterPublication::Hidden if draft == FrontmatterDraft::Draft => (
            tr("frontmatter.draft"),
            BadgeVariant::Warning,
            tr("frontmatter.website_hidden_draft"),
            theme.warning,
        ),
        FrontmatterPublication::Hidden => (
            tr("frontmatter.status_hidden"),
            BadgeVariant::Warning,
            tr("frontmatter.website_hidden"),
            theme.warning,
        ),
        FrontmatterPublication::Unclear => (
            tr("frontmatter.status_unclear"),
            BadgeVariant::Danger,
            tr("frontmatter.website_unclear"),
            theme.error,
        ),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use pica_buffer::{BufferMetadata, Rope};
    use pica_markdown::DialectFlags;
    use rune::{Cx, Env, Runtime};

    use super::*;

    fn session(source: &str) -> (DocumentSession, PaneId) {
        let mut doc = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            DialectFlags::pica(),
        );
        let pane = doc.attach_pane();
        (doc, pane)
    }

    #[test]
    fn inspects_yaml_and_toml_caps_at_five_fields_and_rejects_malformed() {
        let yaml = "---\ntitle: 笔记 🙂\nauthor: Ada\ndate: 2026-01-01\ntags: [a, b]\ncategory: tech\nextra1: x\nextra2: y\ndraft: true\n---\n\n# Body\n";
        let (doc, _) = session(yaml);
        let card = inspect_frontmatter(&doc).expect("valid YAML frontmatter");
        assert_eq!(card.format, FrontmatterFormatKind::Yaml);
        assert_eq!(card.draft, FrontmatterDraft::Draft);
        assert_eq!(card.summary.publication, FrontmatterPublication::Hidden);
        assert_eq!(card.summary.fields.len(), FRONTMATTER_SUMMARY_LIMIT);
        assert_eq!(card.summary.omitted, 2);

        let toml = "+++\ntitle = \"TOML Note\"\ndraft = false\n+++\n\nHello\n";
        let (toml_doc, _) = session(toml);
        let toml_card = inspect_frontmatter(&toml_doc).expect("valid TOML frontmatter");
        assert_eq!(toml_card.format, FrontmatterFormatKind::Toml);
        assert_eq!(toml_card.draft, FrontmatterDraft::Ready);
        assert_eq!(
            toml_card.summary.publication,
            FrontmatterPublication::Published
        );

        // Unclosed frontmatter stays raw source.
        let (broken, _) = session("---\ntitle: broken\n# Body\n");
        assert!(inspect_frontmatter(&broken).is_none());
    }

    #[test]
    fn set_frontmatter_draft_toggles_losslessly_and_rejects_ambiguous_values() {
        let yaml =
            "---\ntitle: Keep Comment\n# keep me\ndraft: false\n---\n\nBody stays untouched.\n";
        let (mut doc, pane) = session(yaml);
        assert!(set_frontmatter_draft(&mut doc, Some(pane), true).unwrap());
        assert_eq!(
            inspect_frontmatter(&doc).unwrap().draft,
            FrontmatterDraft::Draft
        );
        assert!(doc.text().to_string().contains("# keep me"));
        assert!(doc.text().to_string().contains("Body stays untouched."));
        // Idempotent when already true.
        assert!(!set_frontmatter_draft(&mut doc, Some(pane), true).unwrap());
        // Toggle back to false.
        assert!(set_frontmatter_draft(&mut doc, Some(pane), false).unwrap());
        assert_eq!(
            inspect_frontmatter(&doc).unwrap().draft,
            FrontmatterDraft::Ready
        );

        let (mut unclear, unclear_pane) = session("---\ndraft: maybe\n---\n\nBody\n");
        let err = set_frontmatter_draft(&mut unclear, Some(unclear_pane), true).unwrap_err();
        assert!(matches!(
            err,
            FrontmatterToggleError::Frontmatter(FrontmatterError::InvalidDraft)
        ));
        assert!(!err.user_message().is_empty());
    }

    #[test]
    fn frontmatter_card_view_mounts_switch_badges_and_edit_source_in_runtime() {
        let yaml = "---\ntitle: Hello 世界\nauthor: Lin\ndraft: true\n---\n\n# Hi\n";
        let (doc, _) = session(yaml);
        let card = inspect_frontmatter(&doc).expect("card");

        struct App {
            card: FrontmatterCard,
            toggled_to: Option<bool>,
            edit_source_clicks: usize,
        }
        fn view(s: &App, _cx: &mut Cx<App>) -> El {
            frontmatter_card_view(
                &s.card,
                WorkbenchTheme::new(false),
                |app: &mut App, next, _| app.toggled_to = Some(next),
                |app: &mut App, _| app.edit_source_clicks += 1,
            )
        }

        let mut rt = Runtime::new(
            App {
                card,
                toggled_to: None,
                edit_source_clicks: 0,
            },
            view,
            (720.0, 260.0),
            Env::new(false, 1.0),
        );
        rt.frame(0.0);
        let elements = rt.elements();
        assert!(elements.iter().any(|e| e.role == "switch"));
        assert!(
            elements
                .iter()
                .any(|e| e.role == "status" && e.label.as_deref() == Some("Draft"))
        );
        assert!(
            elements
                .iter()
                .any(|e| e.role == "button" && e.label.as_deref().is_some())
        );
    }
}
