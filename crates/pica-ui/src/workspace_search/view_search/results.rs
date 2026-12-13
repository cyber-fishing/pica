//! Search keeps a single heading, its matching excerpts, and an optional
//! disclosure in keyboard order. Only build visible rows for long lists.
use super::*;
use crate::workspace_search::search::Item;
use std::sync::Arc;

pub(super) fn view<S: 'static>(
    search: &WorkspaceSearch,
    palette: SearchPalette,
    lens: SearchLens<S>,
    open: OpenAny<S>,
    report: ReportAny<S>,
) -> El {
    let display = Arc::clone(&search.display);
    let count = display.items.len();
    let version = (search.search_generation(), display.version);
    let selected = search.selected_hit;
    let keys = Arc::clone(&display);
    let estimates = Arc::clone(&display);
    let build = move |index: usize| {
        let Some(&item) = display.items.get(index) else {
            return col().w_full();
        };
        let mut group = col().w_full().min_w(0.).radius(8.);
        let SearchRow::File { path, count } = &display.rows[item.file] else {
            return group;
        };
        if selected.is_some_and(|s| item.file < s && s <= item.file + count) {
            group = group.fill(palette.accent.alpha(0.09));
        }
        let content = if let Some(expanded) = item.disclosure {
            disclosure(path, *count, expanded, palette, Rc::clone(&lens))
        } else {
            if item.file == item.source {
                group = group.pt(3.);
            }
            let result = result_row(
                &display.rows[item.source],
                item.ordinal,
                display.count,
                palette,
                Rc::clone(&open),
                Rc::clone(&report),
            );
            if selected == Some(item.source) {
                result.a11y_selected(true).fill(palette.accent.alpha(0.07))
            } else {
                result
            }
        };
        let mut outer = col().w_full().min_w(0.);
        if item.last {
            group = group.pb(3.);
            outer = outer.pb(6.);
        }
        outer.child(group.child(content))
    };
    let mut body = col().key("workspace-search-list").w_full().min_w(0.);
    if count <= 48 {
        for (index, item) in keys.items.iter().enumerate() {
            body = body.child(build(index).key(item.key()));
        }
        return body;
    }
    body.growth(rune::GrowthSpec::default())
        .virtual_rows_version(version)
        .virtual_row_estimates_version(version)
        .virtual_row_estimates(move |_: &S, index| {
            estimates.items.get(index).copied().map(Item::estimate)
        })
        .virtual_rows(
            count,
            44.,
            move |_: &S, index| std::borrow::Cow::Owned(keys.items[index].key()),
            move |_: &S, index| build(index),
        )
}

fn disclosure<S: 'static>(
    path: &WorkspacePath,
    count: usize,
    expanded: bool,
    palette: SearchPalette,
    lens: SearchLens<S>,
) -> El {
    let target = path.clone();
    let title = if expanded {
        crate::i18n::tr("search.collapse_hits")
    } else {
        crate::i18n::tr_fmt!("search.more_hits", count => count - 1)
    };
    row()
        .key(format!("search-more-{}", path.as_str()))
        .role("button")
        .label(title.clone())
        .focusable(true)
        .preserve_focus_on_press(true)
        .min_h(26.0)
        .px(10.0)
        .items_center()
        .radius(5.0)
        .hover(palette.hover)
        .focus_ring(1.5, 1.0, palette.accent)
        .on_press(move |s: &mut S| lens(s).toggle_group(&target))
        .child(
            text(title)
                .font(palette.detail)
                .color(palette.accent)
                .a11y_hidden(),
        )
}
