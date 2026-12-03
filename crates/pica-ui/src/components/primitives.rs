//! The shared building blocks of the workbench chrome: list rows, count
//! badges, section headers, empty states and the activity bar.
//!
//! Each one is the library's own element (`ListItem`, `Tag`, `Empty`) sized
//! and coloured from [`ShellTheme`](crate::ShellTheme) tokens in logical
//! pixels, so feature code never hand-rolls chrome out of `div`s and never
//! inherits the library's `rem`-based sizes.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _, px, relative,
};
use gpui_kit::base::{Progress, ProgressIndicator, ProgressTrack, TestSupportExt as _};
use gpui_kit::component::StyledExt as _;
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader, EmptyMedia, EmptyTitle};
use gpui_kit::component::list::ListItem;
use gpui_kit::component::tag::Tag;

use super::{Icon, tooltip};
use crate::theme::{ShellTheme, Theme};

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type SelectHandler = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// Registers a feature-owned `div` for UI queries in tests; a no-op otherwise.
/// Keeping this here preserves the component dependency boundary.
pub(crate) fn test_target(element: gpui::Stateful<gpui::Div>) -> impl IntoElement {
    element.test_support()
}

/// Registers a feature-owned focusable `div` and observes that exact focus
/// binding in UI tests. Observation must wrap the element before `track_focus`.
pub(crate) fn focused_test_target(
    element: gpui::Stateful<gpui::Div>,
    focus: &gpui::FocusHandle,
) -> gpui::AnyElement {
    element.test_support().track_focus(focus).into_any_element()
}

/// Draws a determinate progress indicator without scheduling animation frames.
pub(crate) fn progress_bar(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    percent: u8,
    shell: ShellTheme,
) -> impl IntoElement {
    let value = f32::from(percent.min(100));
    Progress::new(id)
        .accessibility_label(label)
        .value(value)
        .w_full()
        .relative()
        .h(px(shell.space_xs))
        .child(
            ProgressTrack::new()
                .absolute()
                .size_full()
                .rounded_full()
                .bg(shell.accent.opacity(0.18)),
        )
        .child(
            ProgressIndicator::new()
                .absolute()
                .top_0()
                .left_0()
                .h_full()
                .w(relative(value / 100.0))
                .rounded_full()
                .bg(shell.accent),
        )
}

/// The tone of a [`CountBadge`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BadgeTone {
    /// A neutral count, such as search hits.
    #[default]
    Neutral,
    /// Something that wants attention, such as pending reviews.
    Accent,
    /// Warnings.
    Warning,
    /// Errors.
    Danger,
}

/// A small pill with a number. A count of zero draws nothing.
#[derive(IntoElement)]
pub struct CountBadge {
    count: usize,
    tone: BadgeTone,
}

impl CountBadge {
    /// The largest count drawn as a number; larger ones read `99+`.
    pub const MAX: usize = 99;

    /// A neutral badge.
    #[must_use]
    pub fn new(count: usize) -> Self {
        Self {
            count,
            tone: BadgeTone::Neutral,
        }
    }

    /// Sets the tone.
    #[must_use]
    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }

    /// The text drawn for `count`, or `None` when nothing is drawn.
    #[must_use]
    pub fn text(count: usize) -> Option<SharedString> {
        match count {
            0 => None,
            count if count > Self::MAX => Some(format!("{}+", Self::MAX).into()),
            count => Some(count.to_string().into()),
        }
    }
}

impl RenderOnce for CountBadge {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(text) = Self::text(self.count) else {
            return div().into_any_element();
        };
        let shell = Theme::current(cx).shell;
        let (fill, ink) = match self.tone {
            BadgeTone::Neutral => (shell.control_background, shell.text_muted),
            BadgeTone::Accent => (shell.accent, shell.on_accent),
            BadgeTone::Warning => (shell.warning.opacity(0.18), shell.warning),
            BadgeTone::Danger => (shell.danger.opacity(0.18), shell.danger),
        };
        Tag::custom(fill, ink, fill)
            .flex_none()
            .justify_center()
            .min_w(px(shell.badge_height))
            .h(px(shell.badge_height))
            .px(px(shell.space_xs + 1.0))
            .py(px(0.0))
            .rounded(px(shell.badge_height / 2.0))
            .text_size(px(shell.ui_font_size_small - 1.0))
            .line_height(px(shell.badge_height))
            .child(text)
            .into_any_element()
    }
}

/// One row of a sidebar list or tree: optional indent, leading icon, label,
/// trailing detail. Hover and the active tint come from the theme.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    label: SharedString,
    icon: Option<Icon>,
    icon_color: Option<gpui::Hsla>,
    leading: Option<AnyElement>,
    content: Option<AnyElement>,
    detail: Option<AnyElement>,
    file_tree_row: bool,
    depth: usize,
    indent_guides: bool,
    active: bool,
    focused: bool,
    muted: bool,
    disabled: bool,
    tooltip: Option<SharedString>,
    on_click: Option<ClickHandler>,
}

impl ListRow {
    /// A row showing `label`.
    #[must_use]
    pub fn new(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            icon: None,
            icon_color: None,
            leading: None,
            content: None,
            detail: None,
            file_tree_row: false,
            depth: 0,
            indent_guides: false,
            active: false,
            focused: false,
            muted: false,
            disabled: false,
            tooltip: None,
            on_click: None,
        }
    }

    /// Sets the leading icon, drawn in the muted text colour.
    #[must_use]
    pub fn icon(mut self, icon: Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    /// Sets an element before the leading icon, such as a tree disclosure.
    #[must_use]
    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// Draws the leading icon in `color` instead.
    #[must_use]
    pub fn icon_color(mut self, color: gpui::Hsla) -> Self {
        self.icon_color = Some(color);
        self
    }

    /// Replaces the plain label with rich inline content. The original label
    /// remains the row's accessible name.
    #[must_use]
    pub fn rich_content(mut self, content: impl IntoElement) -> Self {
        self.content = Some(content.into_any_element());
        self
    }

    /// Sets the element at the trailing edge: a badge, a line number, a dot.
    #[must_use]
    pub fn detail(mut self, detail: impl IntoElement) -> Self {
        self.detail = Some(detail.into_any_element());
        self
    }

    /// Uses the higher row and more rounded highlight of the workspace file tree.
    #[must_use]
    pub fn file_tree_row(mut self) -> Self {
        self.file_tree_row = true;
        self
    }

    /// Indents the row by `depth` tree levels.
    #[must_use]
    pub fn depth(mut self, depth: usize) -> Self {
        self.depth = depth;
        self
    }

    /// Draws vertical guides for every ancestor of a tree row.
    #[must_use]
    pub fn indent_guides(mut self, indent_guides: bool) -> Self {
        self.indent_guides = indent_guides;
        self
    }

    /// Draws the row as the selected one.
    #[must_use]
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Outlines the row that will receive the next keyboard action. This can
    /// coexist with a selection highlight on the same or another row.
    #[must_use]
    pub fn focus_indicator(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// Draws the label in the muted text colour.
    #[must_use]
    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    /// Prevents selection and click dispatch while retaining the row and its
    /// accessible name, used for commands unavailable in the current context.
    #[must_use]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Shows `text` on hover, such as the full path of a truncated label.
    #[must_use]
    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// Runs `handler` on click.
    #[must_use]
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ListRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = Theme::current(cx);
        let shell = theme.shell;
        let (height, radius) = if self.file_tree_row {
            (shell.file_row_height, shell.file_row_radius)
        } else {
            (shell.row_height, shell.radius_sm)
        };
        #[allow(
            clippy::cast_precision_loss,
            reason = "tree depths are small; the indent only needs pixel precision"
        )]
        let indent = shell.indent_step * self.depth as f32;
        let label_color = if self.muted {
            shell.text_muted
        } else {
            shell.text
        };
        #[allow(
            clippy::cast_precision_loss,
            reason = "tree depths are small; guide offsets only need pixel precision"
        )]
        let guides: Vec<AnyElement> = if self.indent_guides {
            (0..self.depth)
                .map(|level| {
                    let x = shell.panel_padding
                        + shell.indent_step * level as f32
                        + shell.inline_icon_size / 2.0;
                    div()
                        .debug_selector(move || format!("list-indent-guide:{level}"))
                        .absolute()
                        .left(px(x))
                        .top(px(0.0))
                        .bottom(px(0.0))
                        .w(px(1.0))
                        .bg(shell.border)
                        .into_any_element()
                })
                .collect()
        } else {
            Vec::new()
        };
        let content = self.content.unwrap_or_else(|| {
            div()
                .truncate()
                .child(self.label.clone())
                .into_any_element()
        });
        let mut row = ListItem::new(self.id)
            .selected(self.active)
            .disabled(self.disabled)
            .accessibility_label(self.label.clone())
            .h(px(height))
            .py(px(0.0))
            .pl(px(shell.panel_padding + indent - shell.focus_ring_width))
            .pr(px(shell.panel_padding - shell.focus_ring_width))
            .rounded(px(radius))
            .border(px(shell.focus_ring_width))
            .border_color(if self.focused && !self.disabled {
                shell.focus_ring
            } else {
                gpui::transparent_black()
            })
            .text_size(px(shell.ui_font_size))
            .text_color(label_color)
            .children(guides)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(shell.gap))
                    .min_w_0()
                    .when_some(self.leading, |this, leading| this.child(leading))
                    .when_some(self.icon, |this, icon| {
                        this.child(
                            icon.element()
                                .size(shell.inline_icon_size)
                                .color(self.icon_color.unwrap_or(shell.text_muted)),
                        )
                    })
                    .child(div().flex_1().min_w_0().child(content))
                    .when_some(self.detail, |this, detail| {
                        this.child(div().flex_none().child(detail))
                    }),
            );
        if let Some(text) = self.tooltip {
            row = row.tooltip(tooltip(text));
        }
        if let Some(handler) = self.on_click {
            row = row.on_click(move |event, window, cx| handler(event, window, cx));
        }
        row
    }
}

/// The uppercase caption above a group of rows, with an optional count and
/// trailing actions (icon buttons).
#[derive(IntoElement)]
pub struct SectionHeader {
    title: SharedString,
    count: Option<CountBadge>,
    actions: Vec<AnyElement>,
}

impl SectionHeader {
    /// A header reading `title`.
    #[must_use]
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            count: None,
            actions: Vec::new(),
        }
    }

    /// Shows `badge` after the title.
    #[must_use]
    pub fn count(mut self, badge: CountBadge) -> Self {
        self.count = Some(badge);
        self
    }

    /// Appends a trailing action, usually an [`icon_button`](super::icon_button).
    #[must_use]
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl RenderOnce for SectionHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(shell.space_xs))
            .h(px(shell.tab_height))
            .pl(px(shell.panel_padding + shell.space_xs))
            .pr(px(shell.space_xs))
            .text_size(px(shell.ui_font_size_small - 1.0))
            .font_semibold()
            .text_color(shell.text_muted)
            .child(div().min_w_0().truncate().child(self.title.to_uppercase()))
            .children(self.count)
            .child(div().flex_1())
            .children(self.actions)
    }
}

/// What a panel shows when it has nothing to list: an icon, a title, an
/// explanation and optionally the action that fills it.
#[derive(IntoElement)]
pub struct EmptyState {
    icon: Icon,
    title: SharedString,
    description: Option<SharedString>,
    action: Option<AnyElement>,
}

impl EmptyState {
    /// An empty state with `icon` and `title`.
    #[must_use]
    pub fn new(icon: Icon, title: impl Into<SharedString>) -> Self {
        Self {
            icon,
            title: title.into(),
            description: None,
            action: None,
        }
    }

    /// Sets the explanation under the title.
    #[must_use]
    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Sets the action under the explanation, usually a [`Button`](super::Button).
    #[must_use]
    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let media_size = shell.inline_icon_size * 2.5;
        let mut header = EmptyHeader::new()
            .max_w(px(shell.sidebar_width))
            .gap(px(shell.space_sm))
            .media(
                EmptyMedia::new()
                    .size(px(media_size))
                    .mb(px(shell.space_xs))
                    .rounded(px(shell.radius_md))
                    .bg(shell.control_background)
                    .child(
                        self.icon
                            .element()
                            .size(shell.inline_icon_size * 1.25)
                            .color(shell.text_muted),
                    ),
            )
            .title(
                EmptyTitle::new()
                    .text_size(px(shell.ui_font_size))
                    .text_color(shell.text)
                    .child(self.title),
            );
        if let Some(description) = self.description {
            header = header.description(
                EmptyDescription::new()
                    .text_size(px(shell.ui_font_size_small))
                    .line_height(px(shell.ui_font_size_small * 1.5))
                    .text_color(shell.text_muted)
                    .child(description),
            );
        }
        Empty::new()
            .header(header)
            .size_full()
            .gap(px(shell.space_md))
            .p(px(shell.space_xl))
            .border_0()
            .children(self.action)
    }
}

struct ActivityItem {
    icon: Icon,
    label: SharedString,
    badge: Option<CountBadge>,
}

/// The narrow vertical strip of icons at the window's left edge that picks
/// the sidebar panel. Items are addressed by index; the owner keeps which
/// one is active and switches on [`ActivityBar::on_select`].
#[derive(IntoElement)]
pub struct ActivityBar {
    id: ElementId,
    items: Vec<ActivityItem>,
    footer: Vec<ActivityItem>,
    controls: Vec<AnyElement>,
    active: Option<usize>,
    on_select: Option<SelectHandler>,
}

impl ActivityBar {
    /// An empty bar.
    #[must_use]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            items: Vec::new(),
            footer: Vec::new(),
            controls: Vec::new(),
            active: None,
            on_select: None,
        }
    }

    /// The element id of the item at `index`; footer items follow the
    /// top items.
    #[must_use]
    pub fn item_id(index: usize) -> ElementId {
        ElementId::NamedInteger("activity".into(), index as u64)
    }

    /// Appends an item at the top. `label` is its tooltip and accessible name.
    #[must_use]
    pub fn item(mut self, icon: Icon, label: impl Into<SharedString>) -> Self {
        self.items.push(ActivityItem {
            icon,
            label: label.into(),
            badge: None,
        });
        self
    }

    /// Appends an item at the top with a count badge.
    #[must_use]
    pub fn item_with_badge(
        mut self,
        icon: Icon,
        label: impl Into<SharedString>,
        badge: CountBadge,
    ) -> Self {
        self.items.push(ActivityItem {
            icon,
            label: label.into(),
            badge: Some(badge),
        });
        self
    }

    /// Appends an item pinned to the bottom, such as Settings.
    #[must_use]
    pub fn footer_item(mut self, icon: Icon, label: impl Into<SharedString>) -> Self {
        self.footer.push(ActivityItem {
            icon,
            label: label.into(),
            badge: None,
        });
        self
    }

    /// Appends custom controls below the footer items, such as the account
    /// button. Each one takes an activity slot and handles its own clicks.
    #[must_use]
    pub fn footer_controls(mut self, controls: impl IntoIterator<Item = AnyElement>) -> Self {
        self.controls.extend(controls);
        self
    }

    /// Draws the item at `index` as the active one.
    #[must_use]
    pub fn active(mut self, index: Option<usize>) -> Self {
        self.active = index;
        self
    }

    /// Runs `handler` with the index of the clicked item.
    #[must_use]
    pub fn on_select(mut self, handler: impl Fn(usize, &mut Window, &mut App) + 'static) -> Self {
        self.on_select = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ActivityBar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let shell = Theme::current(cx).shell;
        let top_count = self.items.len();
        let button = |index: usize, item: ActivityItem| {
            let active = self.active == Some(index);
            let handler = self.on_select.clone();
            let control = super::icon_button(Self::item_id(index), item.icon, item.label)
                .activity_icon()
                .selected(active)
                .toggled(active);
            let control = if let Some(handler) = handler {
                control.on_click(move |_, window, cx| handler(index, window, cx))
            } else {
                control
            };
            activity_slot(&shell)
                .child(control)
                .when(active, |this| {
                    this.child(
                        div()
                            .absolute()
                            .left(px(-(shell.space_xs)))
                            .top(px(shell.space_sm))
                            .bottom(px(shell.space_sm))
                            .w(px(2.0))
                            .rounded(px(1.0))
                            .bg(shell.accent),
                    )
                })
                .when_some(item.badge, |this, badge| {
                    this.child(div().absolute().top(px(1.0)).right(px(1.0)).child(badge))
                })
        };
        let mut top = Vec::with_capacity(self.items.len());
        for (index, item) in self.items.into_iter().enumerate() {
            top.push(button(index, item));
        }
        let mut bottom = Vec::with_capacity(self.footer.len());
        for (offset, item) in self.footer.into_iter().enumerate() {
            bottom.push(button(top_count + offset, item));
        }
        let controls: Vec<_> = self
            .controls
            .into_iter()
            .map(|control| activity_slot(&shell).child(control))
            .collect();
        div()
            .id(self.id)
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap(px(shell.space_xs))
            .w(px(shell.activity_bar_width))
            .h_full()
            .py(px(shell.space_xs))
            .bg(shell.sidebar_background)
            .border_r_1()
            .border_color(shell.border)
            .children(top)
            .child(div().flex_1())
            .children(bottom)
            .children(controls)
    }
}

/// One activity-bar hit target: a square slot that centres its control.
fn activity_slot(shell: &ShellTheme) -> Div {
    div()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .size(px(shell.activity_hit_target))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_saturate_and_zero_draws_nothing() {
        assert_eq!(CountBadge::text(0), None);
        assert_eq!(CountBadge::text(7).as_deref(), Some("7"));
        assert_eq!(CountBadge::text(99).as_deref(), Some("99"));
        assert_eq!(CountBadge::text(100).as_deref(), Some("99+"));
        assert_eq!(CountBadge::text(usize::MAX).as_deref(), Some("99+"));
    }

    #[test]
    fn activity_items_have_distinct_ids() {
        assert_ne!(ActivityBar::item_id(0), ActivityBar::item_id(1));
    }
}
