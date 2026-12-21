//! Compact YAML/TOML frontmatter card island built over `pica-editor`'s CST metadata API.
//!
//! Malformed, unclosed, or non-map frontmatter blocks are never folded into a card
//! and stay editable as raw Markdown source. Draft toggle updates go directly through
//! [`pica_editor::frontmatter_set_draft`] as lossless, format-preserving transactions.

use pica_buffer::UndoPolicy;
use pica_editor::{
    DocumentSession, FRONTMATTER_SUMMARY_LIMIT, FrontmatterDraft, FrontmatterError,
    FrontmatterPublication, FrontmatterSummary, PaneId, SessionError, frontmatter_set_draft,
    frontmatter_summary, has_frontmatter,
};
use rune::{El, Tx, col, icon, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, glyphs};

use crate::i18n::{tr, tr_fmt};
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

/// The first insertion point after a *closed* file header. Do not land
/// inside the closing fence when a metadata-only file lacks its final newline.
/// Checking the CST marker avoids parsing or copying a large metadata map.
pub(crate) fn body_start(document: &DocumentSession) -> Option<pica_buffer::BufferOffset> {
    if !has_frontmatter(document.syntax()) {
        return None;
    }
    let block = document.syntax().top_level_block(0)?;
    pica_markdown::cst::child_of_kind(&block, pica_markdown::SyntaxKind::CloseFence)?;
    let end = block.range().end;
    (end < document.text().end() || crate::document::ends_with_line_ending(document.text()))
        .then_some(end)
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
    let block = document.syntax().top_level_block(0)?;
    let header = pica_markdown::frontmatter::Frontmatter::read(document.text(), &block)?;
    let format = match header.format {
        pica_markdown::frontmatter::FrontmatterFormat::Toml => FrontmatterFormatKind::Toml,
        pica_markdown::frontmatter::FrontmatterFormat::Yaml => FrontmatterFormatKind::Yaml,
    };
    let summary = frontmatter_summary(&header.metadata()?);
    let draft = summary.draft;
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

/// The document and its split panes each own a separate disclosure.
pub(crate) struct CardState<'a> {
    pub key_prefix: &'a str,
    pub expanded: bool,
    pub editable: bool,
}

/// Keep publication controls out of the reading flow. The single header
/// exposes the format and any visibility restriction before expanding.
#[must_use]
pub(crate) fn frontmatter_card_view<S: 'static>(
    card: &FrontmatterCard,
    theme: WorkbenchTheme,
    state: CardState<'_>,
    on_disclosure: impl Fn(&mut S, &mut Tx) + 'static,
    on_toggle_draft: impl Fn(&mut S, bool, &mut Tx) + 'static,
    on_edit_source: impl Fn(&mut S, &mut Tx) + 'static,
) -> El {
    let CardState {
        key_prefix,
        expanded,
        editable,
    } = state;
    let key = |suffix: &str| format!("{key_prefix}frontmatter-{suffix}");
    let title = tr("frontmatter.title");
    let format = card.format.label();
    let (status, detail, status_color) = publication_presentation(&card.summary, card.draft, theme);
    let restricted = card.summary.publication != FrontmatterPublication::Published;
    let label = if restricted {
        format!("{title} · {format} · {status}")
    } else {
        format!("{title} · {format}")
    };
    let header = crate::ui_kit::button_base(key("header"), label, theme)
        .expanded(expanded)
        .preserve_focus_on_press(true)
        .w_full()
        .min_w(0.)
        .h(32.)
        .px(8.)
        .gap(8.)
        .items_center()
        .radius(7.)
        .hover(theme.hover)
        .on_press(on_disclosure)
        .child(
            icon(
                if expanded {
                    &glyphs::CHEVRON_DOWN
                } else {
                    &glyphs::CHEVRON_RIGHT
                },
                14.,
            )
            .color(theme.muted),
        )
        .child(
            text(title)
                .font(theme.caption_strong)
                .color(theme.ink)
                .truncate()
                .shrink()
                .a11y_hidden(),
        )
        .child(
            text(format)
                .font(theme.detail)
                .color(theme.muted)
                .a11y_hidden(),
        )
        .children((restricted && !expanded).then(|| {
            text(status.clone())
                .font(theme.detail)
                .color(status_color)
                .truncate()
                .shrink()
                .a11y_hidden()
        }));
    let root = col()
        .key(key("card"))
        .w_full()
        .min_w(0.)
        .border_sides([0., 0., 1., 0.], theme.rule.alpha(0.55))
        .child(header);
    if !expanded {
        return root;
    }
    let mut fields = col()
        .key(key("fields"))
        .w_full()
        .min_w(0.)
        .px(14.)
        .pt(4.)
        .pb(10.)
        .gap(6.);
    for (idx, field) in card
        .summary
        .fields
        .iter()
        .take(FRONTMATTER_SUMMARY_LIMIT)
        .enumerate()
    {
        fields = fields.child(
            row()
                .key(key(&format!("field-{idx}")))
                .w_full()
                .min_w(0.)
                .gap(10.)
                .items_center()
                .child(
                    text(field.key.clone())
                        .w(106.)
                        .min_w(0.)
                        .shrink()
                        .font(theme.detail)
                        .color(theme.muted)
                        .help(field.key.clone())
                        .truncate(),
                )
                .child(
                    text(field.value.clone())
                        .grow(1.)
                        .min_w(0.)
                        .font(theme.ui)
                        .color(theme.ink)
                        .help(field.value.clone())
                        .truncate(),
                ),
        );
    }

    if card.summary.omitted > 0 {
        fields = fields.child(
            text(tr_fmt!("frontmatter.more_fields", count => card.summary.omitted))
                .key(key("more"))
                .font(theme.detail)
                .color(theme.muted),
        );
    }

    fields = fields.child(
        text(detail.clone())
            .key(key("publication"))
            .role("status")
            .label(status)
            .help(format!(
                "{detail}\n{}",
                tr("frontmatter.workspace_visibility_hint")
            ))
            .font(theme.detail)
            .color(status_color)
            .w_full()
            .min_w(0.)
            .wrap_anywhere(),
    );
    if editable {
        let is_draft = card.draft == FrontmatterDraft::Draft;
        let unknown = card.draft == FrontmatterDraft::Unknown;
        let mut draft_switch = crate::theme::pica_switch_tx(
            is_draft,
            tr("frontmatter.draft"),
            true,
            unknown,
            theme,
            move |s, tx| on_toggle_draft(s, !is_draft, tx),
        )
        .key(key("toggle-draft"));
        if unknown {
            draft_switch = draft_switch.help(tr("frontmatter.invalid_draft"));
        }
        let edit = Button::new(tr("frontmatter.edit_source"))
            .variant(ButtonVariant::GhostMuted)
            .control_size(ControlSize::Small)
            .on_press(on_edit_source)
            .build(&theme.kit())
            .key(key("edit-source"));
        fields = fields.child(
            row()
                .key(key("controls"))
                .w_full()
                .min_w(0.)
                .gap(12.)
                .pt(3.)
                .flex_wrap()
                .items_center()
                .child(draft_switch)
                .child(edit),
        );
    }
    root.child(fields)
}

fn publication_presentation(
    summary: &FrontmatterSummary,
    draft: FrontmatterDraft,
    theme: WorkbenchTheme,
) -> (String, String, rune::Color) {
    match summary.publication {
        FrontmatterPublication::Published => (
            tr("frontmatter.status_published"),
            tr("frontmatter.website_allowed"),
            theme.muted,
        ),
        FrontmatterPublication::Hidden if draft == FrontmatterDraft::Draft => (
            tr("frontmatter.draft"),
            tr("frontmatter.website_hidden_draft"),
            theme.warning,
        ),
        FrontmatterPublication::Hidden => (
            tr("frontmatter.status_hidden"),
            tr("frontmatter.website_hidden"),
            theme.warning,
        ),
        FrontmatterPublication::Unclear => (
            tr("frontmatter.status_unclear"),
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
                CardState {
                    key_prefix: "",
                    expanded: true,
                    editable: true,
                },
                |_: &mut App, _| {},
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
