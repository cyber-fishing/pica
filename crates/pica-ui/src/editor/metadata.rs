//! The Live frontmatter island. The canvas reserves an atomic, source-mapped
//! surface; this overlay paints its bounded fields and commits draft changes
//! through the shared document session.

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, px,
};
use pica_buffer::TextSource;
use pica_editor::{FrontmatterDraft, FrontmatterPublication, FrontmatterSummary};

use super::EditorView;
use crate::canvas::frontmatter_row_height;
use crate::components::{Icon, Switch, icon_button, test_target, tooltip};
use crate::i18n::{text, tr};
use crate::theme::Theme;

gpui::actions!(
    frontmatter,
    [
        /// Toggles the standard draft field of the active Markdown document.
        ToggleDraft,
    ]
);

impl EditorView {
    /// The structured card for a valid leading frontmatter block in view.
    /// Malformed or unclosed metadata never reaches this path and stays source.
    pub(crate) fn frontmatter_island(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.metadata_enabled {
            return None;
        }
        let frame = self.prepared.as_ref()?;
        let (block, leaf) = frame.blocks.iter().find_map(|block| {
            block
                .layout
                .leaves
                .iter()
                .find(|leaf| leaf.frontmatter.is_some())
                .map(|leaf| (block, leaf))
        })?;
        let frontmatter = leaf.frontmatter.as_ref()?;
        let summary = &frontmatter.summary;
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let left = frame.content_left + leaf.box_left;
        let top = frame.padding_top + block.top + leaf.top;
        let width = (frame.content_width - leaf.box_left).max(0.0);
        let row_height = frontmatter_row_height(&theme);
        let padding = theme.surface_padding;
        let owner = cx.weak_entity();

        let mut card = div()
            .id("frontmatter-card")
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(width))
            .h(px(leaf.height))
            .flex()
            .flex_col()
            .overflow_hidden()
            .p(px(padding))
            .rounded(px(shell.radius_md))
            .border_1()
            .border_color(shell.border)
            .font_family(theme.ui_font.clone())
            .text_size(px(shell.ui_font_size))
            .text_color(shell.text)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        let format = self
            .model
            .read(cx)
            .document(self.doc)
            .and_then(|document| {
                let text = document.text();
                let end = pica_buffer::BufferOffset::new(3).min(text.end());
                let prefix = text
                    .slice(pica_buffer::BufferOffset::ZERO..end)
                    .into_owned();
                (prefix == "+++").then_some(prefix)
            })
            .filter(|prefix| prefix == "+++")
            .map_or("YAML", |_| "TOML");
        let source_owner = owner.clone();
        let source = icon_button(
            "frontmatter-source",
            Icon::Pencil,
            tr("frontmatter.edit_source"),
        )
        .inline_icon()
        .on_click(move |_, _, cx| {
            let _ = source_owner.update(cx, |this, cx| {
                this.set_projection(pica_editor::ProjectionPolicy::RawSource, cx);
            });
        });
        let switch_owner = owner.clone();
        let draft = Switch::new("frontmatter-draft")
            .label(tr("frontmatter.draft"))
            .checked(summary.draft == FrontmatterDraft::Draft)
            .disabled(summary.draft == FrontmatterDraft::Unknown)
            .on_change(move |checked, _, cx| {
                let _ = switch_owner.update(cx, |this, cx| {
                    let _ = this.set_draft(checked, cx);
                });
            });
        card = card.child(
            div()
                .h(px(row_height))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(shell.gap))
                .child(
                    Icon::FileText
                        .element()
                        .size(shell.ui_font_size)
                        .color(shell.text_muted),
                )
                .child(
                    div()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .whitespace_nowrap()
                        .child(tr("frontmatter.title")),
                )
                .child(
                    div()
                        .text_size(px(shell.ui_font_size_small))
                        .text_color(shell.text_muted)
                        .child(format),
                )
                .child(div().flex_1())
                .child(draft)
                .child(source),
        );

        let (status, status_color) = publication_text(summary, &theme);
        card = card.child(test_target(
            div()
                .id("frontmatter-publication")
                .role(gpui::Role::Label)
                .aria_label(status.clone())
                .h(px(row_height))
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(shell.gap))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(shell.ui_font_size_small))
                .text_color(status_color)
                .tooltip(tooltip(tr("frontmatter.workspace_visibility_hint")))
                .child(status),
        ));

        let key_width = (width * 0.28).clamp(72.0, 144.0);
        for field in &summary.fields {
            card = card.child(metadata_row(
                field.key.clone(),
                field.value.clone(),
                key_width,
                row_height,
                cx,
            ));
        }
        if summary.omitted > 0 {
            card = card.child(
                div()
                    .h(px(row_height))
                    .flex_none()
                    .flex()
                    .items_center()
                    .text_size(px(shell.ui_font_size_small))
                    .text_color(shell.text_muted)
                    .child(text(
                        "frontmatter.more_fields",
                        &[("count".to_owned(), summary.omitted.to_string())],
                        &format!("{} more fields", summary.omitted),
                    )),
            );
        }
        Some(test_target(card).into_any_element())
    }
}

fn metadata_row(
    key: String,
    value: String,
    key_width: f32,
    row_height: f32,
    cx: &App,
) -> impl IntoElement {
    let shell = Theme::current(cx).shell;
    div()
        .h(px(row_height))
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(shell.gap))
        .overflow_hidden()
        .border_t_1()
        .border_color(shell.border)
        .child(
            div()
                .w(px(key_width))
                .flex_none()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .text_size(px(shell.ui_font_size_small))
                .text_color(shell.text_muted)
                .child(key),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(value),
        )
}

fn publication_text(summary: &FrontmatterSummary, theme: &Theme) -> (SharedString, gpui::Hsla) {
    match summary.publication {
        FrontmatterPublication::Published => {
            (tr("frontmatter.website_allowed"), theme.shell.text_muted)
        }
        FrontmatterPublication::Hidden if summary.draft == FrontmatterDraft::Draft => (
            tr("frontmatter.website_hidden_draft"),
            theme.callout_warning,
        ),
        FrontmatterPublication::Hidden => (tr("frontmatter.website_hidden"), theme.callout_warning),
        FrontmatterPublication::Unclear => {
            (tr("frontmatter.website_unclear"), theme.callout_warning)
        }
    }
}
