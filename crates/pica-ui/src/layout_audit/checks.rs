//! Pure geometric invariant checks over laid-out Rune `ElementInfo` snapshots.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use rune::ElementInfo;

use super::{
    AuditRect, GEO_TOL, LayoutAuditReport, is_descendant_of, key_of, parent_path, rect_fmt,
};
use crate::status_chrome::{STATUS_BAR_KEY, STATUS_PROBLEMS_KEY, STATUS_REVIEW_KEY};

/// 1. Every live element must have finite, non-negative dimensions.
pub(super) fn audit_finite_and_non_degenerate(
    live: &[&ElementInfo],
    report: &mut LayoutAuditReport,
) {
    for el in live {
        let r = AuditRect::from_raw(el.rect);
        if !r.is_finite_non_negative() {
            report.push(
                "finite_rect",
                format!(
                    "non-finite or negative rect {:?} on path '{}' (key='{}', role='{}')",
                    el.rect,
                    el.path,
                    key_of(el),
                    el.role
                ),
            );
        }
    }
}

/// 2. Top-level workbench chrome regions must form a strictly disjoint partition inside the viewport.
pub(super) fn audit_chrome_partition(
    live: &[&ElementInfo],
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    const CHROME_KEYS: &[&str] = &[
        "workspace-titlebar",
        "workbench-menubar-bar",
        "activity-bar",
        "navigation-column",
        "document-stage-card",
        "outline-inspector",
        STATUS_BAR_KEY,
    ];

    let mut found: Vec<(&str, AuditRect)> = Vec::new();
    for &key in CHROME_KEYS {
        let matches: Vec<&ElementInfo> =
            live.iter().copied().filter(|e| key_of(e) == key).collect();
        if matches.len() > 1 {
            report.push(
                "duplicate_chrome_region",
                format!("chrome region '{key}' mounted {} times", matches.len()),
            );
        }
        if let Some(el) = matches.first() {
            let r = AuditRect::from_raw(el.rect);
            report.checked_chrome_regions += 1;
            if r.w < 1.0 || r.h < 1.0 {
                report.push(
                    "degenerate_chrome_region",
                    format!("chrome region '{key}' has degenerate rect {}", rect_fmt(r)),
                );
            }
            if !vp_rect.contains(r, GEO_TOL) {
                report.push(
                    "chrome_out_of_viewport",
                    format!(
                        "chrome region '{key}' {} overflows viewport {}",
                        rect_fmt(r),
                        rect_fmt(vp_rect)
                    ),
                );
            }
            found.push((key, r));
        }
    }

    for i in 0..found.len() {
        for j in (i + 1)..found.len() {
            let (ka, ra) = found[i];
            let (kb, rb) = found[j];
            if ra.overlaps(rb, GEO_TOL) {
                let (ox, oy) = ra.overlap_dims(rb);
                report.push(
                    "chrome_overlap",
                    format!(
                        "chrome regions '{ka}' {} and '{kb}' {} overlap by {:.1}x{:.1}px",
                        rect_fmt(ra),
                        rect_fmt(rb),
                        ox,
                        oy
                    ),
                );
            }
        }
    }

    // Check left-to-right monotonic order of body columns when present.
    let rect_of = |name: &str| found.iter().find(|(k, _)| *k == name).map(|(_, r)| *r);
    let body_chain = [
        "activity-bar",
        "navigation-column",
        "document-stage-card",
        "outline-inspector",
    ];
    let present_body: Vec<(&str, AuditRect)> = body_chain
        .iter()
        .filter_map(|&k| rect_of(k).map(|r| (k, r)))
        .collect();
    for pair in present_body.windows(2) {
        let (ka, ra) = pair[0];
        let (kb, rb) = pair[1];
        if ra.right() > rb.x + GEO_TOL {
            report.push(
                "chrome_column_order",
                format!(
                    "left-to-right chrome order violated: '{ka}'.right ({:.1}) > '{kb}'.left ({:.1})",
                    ra.right(),
                    rb.x
                ),
            );
        }
    }
}

/// 3. Single Source of Truth chrome uniqueness invariants.
pub(super) fn audit_single_source_of_truth(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    for unique_key in [STATUS_PROBLEMS_KEY, STATUS_REVIEW_KEY, "outline-inspector"] {
        let count = live.iter().filter(|e| key_of(e) == unique_key).count();
        if count > 1 {
            report.push(
                "single_source_of_truth",
                format!("key '{unique_key}' appeared {count} times (must be <= 1)"),
            );
        }
    }
    // Outline list must never be mounted twice simultaneously (left sidebar + right inspector).
    let outline_lists = live
        .iter()
        .filter(|e| key_of(e) == crate::workspace_search::OUTLINE_LIST_KEY)
        .count();
    if outline_lists > 1 {
        report.push(
            "single_source_of_truth",
            format!("outline list mounted {outline_lists} times simultaneously"),
        );
    }
}

/// 4. Titlebar tab items must never overlap and each tab's close button must sit on its left.
pub(super) fn audit_tab_strip(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let Some(strip) = live.iter().copied().find(|e| key_of(e) == "document-tabs") else {
        return;
    };
    let strip_rect = AuditRect::from_raw(strip.rect);

    let mut tabs: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| {
            is_descendant_of(&e.path, &strip.path)
                && (key_of(e).starts_with("tab-item-") || key_of(e).starts_with("surface-tab-"))
        })
        .collect();
    tabs.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));

    for tab in &tabs {
        let r = AuditRect::from_raw(tab.rect);
        report.checked_tabs += 1;
        if r.w < 24.0 || r.h < 18.0 {
            report.push(
                "tab_degenerate",
                format!("tab '{}' has degenerate rect {}", key_of(tab), rect_fmt(r)),
            );
        }
        // Vertically contained in the tab strip.
        if r.y < strip_rect.y - 2.0 || r.bottom() > strip_rect.bottom() + 2.0 {
            report.push(
                "tab_vertical_overflow",
                format!(
                    "tab '{}' {} overflows tab strip {}",
                    key_of(tab),
                    rect_fmt(r),
                    rect_fmt(strip_rect)
                ),
            );
        }
        // Verify Chrome-style left close button lies strictly to the left of the tab label.
        let close_btn = live
            .iter()
            .copied()
            .find(|e| is_descendant_of(&e.path, &tab.path) && e.role == "button");
        let tab_label = live
            .iter()
            .copied()
            .find(|e| is_descendant_of(&e.path, &tab.path) && e.role == "tab");
        if let (Some(close), Some(lbl)) = (close_btn, tab_label) {
            let cr = AuditRect::from_raw(close.rect);
            let lr = AuditRect::from_raw(lbl.rect);
            if cr.right() > lr.x + GEO_TOL {
                report.push(
                    "tab_close_overlap",
                    format!(
                        "tab '{}' close button {} overlaps or sits right of label {}",
                        key_of(tab),
                        rect_fmt(cr),
                        rect_fmt(lr)
                    ),
                );
            }
            if !r.contains(cr, GEO_TOL) || !r.contains(lr, GEO_TOL) {
                report.push(
                    "tab_child_overflow",
                    format!(
                        "tab '{}' children close={} label={} escape tab box {}",
                        key_of(tab),
                        rect_fmt(cr),
                        rect_fmt(lr),
                        rect_fmt(r)
                    ),
                );
            }
        }
    }

    for pair in tabs.windows(2) {
        let ra = AuditRect::from_raw(pair[0].rect);
        let rb = AuditRect::from_raw(pair[1].rect);
        if ra.right() > rb.x + GEO_TOL {
            report.push(
                "tab_overlap",
                format!(
                    "tabs '{}' {} and '{}' {} overlap by {:.1}px",
                    key_of(pair[0]),
                    rect_fmt(ra),
                    key_of(pair[1]),
                    rect_fmt(rb),
                    ra.right() - rb.x
                ),
            );
        }
    }
}

/// 5. In split-pane dock mode, all mounted document scroll viewports must be pairwise disjoint
///    and stay inside `document-stage-card`.
pub(super) fn audit_split_panes(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let scrolls: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| key_of(e) == "document-scroll" || key_of(e).ends_with("-document-scroll"))
        .collect();
    if let Some(stage) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == "document-stage-card")
    {
        let stage_r = AuditRect::from_raw(stage.rect);
        for sc in &scrolls {
            let r = AuditRect::from_raw(sc.rect);
            if !stage_r.contains(r, 1.5) {
                report.push(
                    "pane_out_of_stage",
                    format!(
                        "document scroll '{}' {} escapes stage card {}",
                        key_of(sc),
                        rect_fmt(r),
                        rect_fmt(stage_r)
                    ),
                );
            }
        }
    }
    for i in 0..scrolls.len() {
        for j in (i + 1)..scrolls.len() {
            let ra = AuditRect::from_raw(scrolls[i].rect);
            let rb = AuditRect::from_raw(scrolls[j].rect);
            if ra.overlaps(rb, GEO_TOL) {
                let (ox, oy) = ra.overlap_dims(rb);
                report.push(
                    "split_pane_overlap",
                    format!(
                        "split panes '{}' {} and '{}' {} overlap by {:.1}x{:.1}px",
                        key_of(scrolls[i]),
                        rect_fmt(ra),
                        key_of(scrolls[j]),
                        rect_fmt(rb),
                        ox,
                        oy
                    ),
                );
            }
        }
    }
}

pub(super) fn parse_block_index(key: &str) -> Option<usize> {
    // Keys have shape `[pane-N-]block-DocumentId(0)-s12` (stable monotonic ID)
    // or legacy `[pane-N-]block-DocumentId(0)-12`.
    let idx = key.find("block-")?;
    let suffix = &key[idx..];
    let tail = suffix.rsplit_once('-')?.1;
    let digits = tail.strip_prefix('s').unwrap_or(tail);
    digits.parse::<usize>().ok()
}

fn parse_vrow_tag(key: &str) -> Option<usize> {
    let pos = key.find("vrow-")?;
    let tail = key[pos..].rsplit_once('-')?.1;
    if tail == "trailing" {
        return Some(usize::MAX);
    }
    let digits = tail.strip_prefix('s').unwrap_or(tail);
    digits.parse::<usize>().ok()
}

/// 6. Document blocks must stack strictly top-to-bottom without overlap and fit horizontally
///    inside their `document-scroll` container; leaves inside each block must never overlap
///    and must stay inside their parent block & card/border containers.
pub(super) fn audit_document_blocks_and_leaves(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let scrolls: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| key_of(e) == "document-scroll" || key_of(e).ends_with("-document-scroll"))
        .collect();

    for scroll in scrolls {
        let scroll_r = AuditRect::from_raw(scroll.rect);
        let mut blocks: Vec<(usize, &ElementInfo)> = live
            .iter()
            .copied()
            .filter(|e| is_descendant_of(&e.path, &scroll.path))
            .filter_map(|e| parse_block_index(key_of(e)).map(|idx| (idx, e)))
            .collect();
        // Stable block IDs are monotonic by allocation order, not visual order after top
        // insertions; sort sibling blocks by visual Y so overlap checks remain exact (#599).
        blocks.sort_by(|(_, a), (_, b)| {
            a.rect[1]
                .total_cmp(&b.rect[1])
                .then_with(|| a.rect[0].total_cmp(&b.rect[0]))
        });

        // Also check top-level `vrow-*` containers if virtualized.
        let mut vrows: Vec<(usize, &ElementInfo)> = live
            .iter()
            .copied()
            .filter(|e| is_descendant_of(&e.path, &scroll.path))
            .filter_map(|e| parse_vrow_tag(key_of(e)).map(|tag| (tag, e)))
            .collect();
        vrows.sort_by(|(_, a), (_, b)| {
            a.rect[1]
                .total_cmp(&b.rect[1])
                .then_with(|| a.rect[0].total_cmp(&b.rect[0]))
        });
        for pair in vrows.windows(2) {
            let (ia, ea) = pair[0];
            let (ib, eb) = pair[1];
            let ra = AuditRect::from_raw(ea.rect);
            let rb = AuditRect::from_raw(eb.rect);
            if ra.bottom() > rb.y + GEO_TOL {
                report.push(
                    "virtual_row_overlap",
                    format!(
                        "virtual rows #{ia} '{}' {} and #{ib} '{}' {} overlap by {:.1}px",
                        key_of(ea),
                        rect_fmt(ra),
                        key_of(eb),
                        rect_fmt(rb),
                        ra.bottom() - rb.y
                    ),
                );
            }
        }

        // Check block-to-block non-overlap & horizontal containment.
        for (idx, blk) in &blocks {
            let br = AuditRect::from_raw(blk.rect);
            report.checked_blocks += 1;
            if !scroll_r.contains_horizontally(br, 1.5) {
                report.push(
                    "block_horizontal_overflow",
                    format!(
                        "block #{idx} '{}' {} overflows document-scroll {} horizontally",
                        key_of(blk),
                        rect_fmt(br),
                        rect_fmt(scroll_r)
                    ),
                );
            }
            // Also check parent card/quote/callout wrapper (when immediate parent is inside scroll).
            if let Some(pp) = parent_path(&blk.path)
                && let Some(parent_el) = by_path.get(pp)
                && is_descendant_of(parent_el.path.as_str(), &scroll.path)
            {
                let pr = AuditRect::from_raw(parent_el.rect);
                if pr.w > 0.0 && pr.h > 0.0 && !pr.contains(br, 1.0) {
                    report.push(
                        "block_escapes_card",
                        format!(
                            "block #{idx} '{}' {} escapes its wrapper container {}",
                            key_of(blk),
                            rect_fmt(br),
                            rect_fmt(pr)
                        ),
                    );
                }
            }

            // Audit all leaves inside this block.
            let mut leaves: Vec<&ElementInfo> = live
                .iter()
                .copied()
                .filter(|e| {
                    let k = key_of(e);
                    is_descendant_of(&e.path, &blk.path)
                        && !k.starts_with("code-scroll-x-")
                        && !k.starts_with("source-scroll-x-")
                        && (k.starts_with("leaf-") || k.contains("-leaf-"))
                })
                .collect();
            leaves.sort_by(|a, b| {
                a.rect[1]
                    .total_cmp(&b.rect[1])
                    .then_with(|| a.rect[0].total_cmp(&b.rect[0]))
            });

            for leaf in &leaves {
                let lr = AuditRect::from_raw(leaf.rect);
                report.checked_leaves += 1;
                if lr.w < 0.5 || lr.h < 1.0 {
                    report.push(
                        "leaf_degenerate",
                        format!(
                            "leaf '{}' in block #{idx} has degenerate rect {}",
                            key_of(leaf),
                            rect_fmt(lr)
                        ),
                    );
                }
                let parent_is_scroll_x = parent_path(&leaf.path)
                    .and_then(|pp| by_path.get(pp))
                    .is_some_and(|p| {
                        let pk = key_of(p);
                        pk.starts_with("code-scroll-x-") || pk.starts_with("source-scroll-x-")
                    });
                let in_table_scroll_x = {
                    let mut cur = parent_path(&leaf.path);
                    let mut found = false;
                    while let Some(pp) = cur {
                        if let Some(anc) = by_path.get(pp)
                            && key_of(anc).contains("rich-table-")
                            && (key_of(anc).ends_with("-scroll")
                                || (key_of(anc).ends_with("-grid-frame") && anc.scroll_axes[0]))
                        {
                            found = true;
                            break;
                        }
                        cur = parent_path(pp);
                    }
                    found
                };
                if parent_is_scroll_x {
                    // Horizontally scrollable code block: the scroll-x viewport itself must
                    // stay strictly inside `block`, and the inner code leaf must stay inside
                    // vertically and never escape leftward.
                    if lr.x < br.x - 1.5 || lr.y < br.y - 1.5 || lr.bottom() > br.bottom() + 1.5 {
                        report.push(
                            "leaf_escapes_block",
                            format!(
                                "scroll-x code leaf '{}' {} escapes enclosing block '{}' {}",
                                key_of(leaf),
                                rect_fmt(lr),
                                key_of(blk),
                                rect_fmt(br)
                            ),
                        );
                    }
                    if let Some(pp) = parent_path(&leaf.path)
                        && let Some(parent_el) = by_path.get(pp)
                    {
                        let pr = AuditRect::from_raw(parent_el.rect);
                        if !br.contains(pr, 1.5) {
                            report.push(
                                "scroll_viewport_escapes_block",
                                format!(
                                    "scroll-x container '{}' {} escapes enclosing block '{}' {}",
                                    key_of(parent_el),
                                    rect_fmt(pr),
                                    key_of(blk),
                                    rect_fmt(br)
                                ),
                            );
                        }
                        if lr.x < pr.x - 1.5 || lr.y < pr.y - 1.5 || lr.bottom() > pr.bottom() + 1.5
                        {
                            report.push(
                                "leaf_escapes_parent_box",
                                format!(
                                    "scroll-x code leaf '{}' {} escapes vertical/left bounds of {}",
                                    key_of(leaf),
                                    rect_fmt(lr),
                                    rect_fmt(pr)
                                ),
                            );
                        }
                    }
                } else if in_table_scroll_x {
                    // Active cell inside a horizontally scrollable wide table: the leaf must
                    // stay vertically inside the block and fully inside its own cell container.
                    if lr.y < br.y - 1.5 || lr.bottom() > br.bottom() + 1.5 {
                        report.push(
                            "leaf_escapes_block",
                            format!(
                                "scroll-x table cell leaf '{}' {} escapes vertical bounds of block '{}' {}",
                                key_of(leaf),
                                rect_fmt(lr),
                                key_of(blk),
                                rect_fmt(br)
                            ),
                        );
                    }
                    if let Some(pp) = parent_path(&leaf.path)
                        && let Some(parent_el) = by_path.get(pp)
                    {
                        let pr = AuditRect::from_raw(parent_el.rect);
                        if !pr.contains(lr, 2.0) {
                            report.push(
                                "leaf_escapes_parent_box",
                                format!(
                                    "table cell leaf '{}' {} escapes cell '{}' {}",
                                    key_of(leaf),
                                    rect_fmt(lr),
                                    key_of(parent_el),
                                    rect_fmt(pr)
                                ),
                            );
                        }
                    }
                } else {
                    if !br.contains(lr, 1.5) {
                        report.push(
                            "leaf_escapes_block",
                            format!(
                                "leaf '{}' {} escapes enclosing block '{}' {}",
                                key_of(leaf),
                                rect_fmt(lr),
                                key_of(blk),
                                rect_fmt(br)
                            ),
                        );
                    }
                    if let Some(pp) = parent_path(&leaf.path)
                        && let Some(parent_el) = by_path.get(pp)
                        && is_descendant_of(parent_el.path.as_str(), &scroll.path)
                    {
                        let pr = AuditRect::from_raw(parent_el.rect);
                        if pr.w > 0.0 && pr.h > 0.0 && !pr.contains(lr, 1.5) {
                            report.push(
                                "leaf_escapes_parent_box",
                                format!(
                                    "leaf '{}' {} escapes immediate parent box {} (path='{}')",
                                    key_of(leaf),
                                    rect_fmt(lr),
                                    rect_fmt(pr),
                                    parent_el.path
                                ),
                            );
                        }
                    }
                }
            }

            for pair in leaves.windows(2) {
                let ra = AuditRect::from_raw(pair[0].rect);
                let rb = AuditRect::from_raw(pair[1].rect);
                if ra.overlaps(rb, GEO_TOL) {
                    let (ox, oy) = ra.overlap_dims(rb);
                    report.push(
                        "leaf_overlap",
                        format!(
                            "leaves '{}' {} and '{}' {} in block #{idx} overlap by {:.1}x{:.1}px",
                            key_of(pair[0]),
                            rect_fmt(ra),
                            key_of(pair[1]),
                            rect_fmt(rb),
                            ox,
                            oy
                        ),
                    );
                }
            }
        }

        // Filter out zero-height collapsed blocks (hidden frontmatter / single blank
        // separators) BEFORE pairwise checking so consecutive visible blocks are always
        // verified against each other.
        let visible_blocks: Vec<(usize, &ElementInfo)> = blocks
            .iter()
            .copied()
            .filter(|(_, b)| AuditRect::from_raw(b.rect).h >= 0.5)
            .collect();
        for pair in visible_blocks.windows(2) {
            let (ia, ba) = pair[0];
            let (ib, bb) = pair[1];
            let ra = AuditRect::from_raw(ba.rect);
            let rb = AuditRect::from_raw(bb.rect);
            if ra.bottom() > rb.y + GEO_TOL {
                report.push(
                    "block_overlap",
                    format!(
                        "blocks #{ia} '{}' {} and #{ib} '{}' {} overlap vertically by {:.1}px",
                        key_of(ba),
                        rect_fmt(ra),
                        key_of(bb),
                        rect_fmt(rb),
                        ra.bottom() - rb.y
                    ),
                );
            }
        }
    }
}

/// 7. 2D GFM table grid invariants: stacked rows, left-to-right non-overlapping cells,
///    and every text/math element inside a cell strictly contained within its cell box.
pub(super) fn audit_tables(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let tables: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| e.role == "table" && key_of(e).starts_with("rich-table-"))
        .collect();

    for table in tables {
        let tr = AuditRect::from_raw(table.rect);
        report.checked_tables += 1;
        if tr.w < 20.0 || tr.h < 20.0 {
            report.push(
                "table_degenerate",
                format!(
                    "table '{}' has degenerate rect {}",
                    key_of(table),
                    rect_fmt(tr)
                ),
            );
        }

        let mut rows: Vec<&ElementInfo> = live
            .iter()
            .copied()
            .filter(|e| is_descendant_of(&e.path, &table.path) && e.role == "row")
            .collect();
        rows.sort_by(|a, b| a.rect[1].total_cmp(&b.rect[1]));

        for pair in rows.windows(2) {
            let ra = AuditRect::from_raw(pair[0].rect);
            let rb = AuditRect::from_raw(pair[1].rect);
            if ra.bottom() > rb.y + GEO_TOL {
                report.push(
                    "table_row_overlap",
                    format!(
                        "table '{}' rows '{}' {} and '{}' {} overlap vertically by {:.1}px",
                        key_of(table),
                        key_of(pair[0]),
                        rect_fmt(ra),
                        key_of(pair[1]),
                        rect_fmt(rb),
                        ra.bottom() - rb.y
                    ),
                );
            }
        }

        for row_el in rows {
            let rr = AuditRect::from_raw(row_el.rect);
            report.checked_table_rows += 1;
            if rr.y < tr.y - 1.5 || rr.bottom() > tr.bottom() + 1.5 {
                report.push(
                    "table_row_overflow",
                    format!(
                        "table row '{}' {} escapes table vertical bounds {}",
                        key_of(row_el),
                        rect_fmt(rr),
                        rect_fmt(tr)
                    ),
                );
            }

            let mut cells: Vec<&ElementInfo> = live
                .iter()
                .copied()
                .filter(|e| {
                    is_descendant_of(&e.path, &row_el.path)
                        && (e.role == "columnheader" || e.role == "cell")
                })
                .collect();
            cells.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));

            for pair in cells.windows(2) {
                let ca = AuditRect::from_raw(pair[0].rect);
                let cb = AuditRect::from_raw(pair[1].rect);
                if ca.right() > cb.x + GEO_TOL {
                    report.push(
                        "table_cell_overlap",
                        format!(
                            "table cells '{}' {} and '{}' {} overlap horizontally by {:.1}px",
                            key_of(pair[0]),
                            rect_fmt(ca),
                            key_of(pair[1]),
                            rect_fmt(cb),
                            ca.right() - cb.x
                        ),
                    );
                }
            }

            for cell in cells {
                let cr = AuditRect::from_raw(cell.rect);
                report.checked_table_cells += 1;
                if cr.w < 10.0 || cr.h < 16.0 {
                    report.push(
                        "table_cell_degenerate",
                        format!(
                            "table cell '{}' has degenerate rect {}",
                            key_of(cell),
                            rect_fmt(cr)
                        ),
                    );
                }
                if cr.y < rr.y - 1.5 || cr.bottom() > rr.bottom() + 1.5 {
                    report.push(
                        "table_cell_vertical_overflow",
                        format!(
                            "table cell '{}' {} escapes its row {}",
                            key_of(cell),
                            rect_fmt(cr),
                            rect_fmt(rr)
                        ),
                    );
                }
                // Check every text / inline math img descendant stays within the cell box.
                for child in live
                    .iter()
                    .copied()
                    .filter(|e| is_descendant_of(&e.path, &cell.path))
                {
                    if child.role == "img" || child.text.is_some() {
                        let xr = AuditRect::from_raw(child.rect);
                        if xr.w > 0.0 && xr.h > 0.0 && !cr.contains(xr, 2.0) {
                            report.push(
                                "table_cell_content_overflow",
                                format!(
                                    "table cell '{}' {} content (role='{}', label={:?}) {} escapes cell",
                                    key_of(cell),
                                    rect_fmt(cr),
                                    child.role,
                                    child.label,
                                    rect_fmt(xr)
                                ),
                            );
                        }
                    }
                }
            }
        }
    }
}

/// 7b. Table cell inline LaTeX live preview cards (`math-live-preview-table-*`) must
///     stay horizontally contained inside `document-scroll`, never occlude any table
///     cell/row/header/control when space permits above or below the table, and never
///     occlude the active cell even on oversized scrolled tables (#536).
pub(super) fn audit_table_math_live_previews(
    live: &[&ElementInfo],
    report: &mut LayoutAuditReport,
) {
    let previews: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|el| key_of(el).starts_with("math-live-preview-table-"))
        .collect();
    if previews.is_empty() {
        return;
    }
    let scroll_vp = live
        .iter()
        .copied()
        .find(|el| key_of(el) == "document-scroll")
        .map(|el| AuditRect::from_raw(el.rect));
    let tables: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|el| el.role == "table" && key_of(el).starts_with("rich-table-"))
        .collect();

    for preview in previews {
        let pr = AuditRect::from_raw(preview.rect);
        if pr.w < 4.0 || pr.h < 4.0 {
            report.push(
                "table_math_preview_degenerate",
                format!(
                    "table math preview '{}' has degenerate rect {}",
                    key_of(preview),
                    rect_fmt(pr)
                ),
            );
            continue;
        }
        if let Some(vp) = scroll_vp
            && !vp.contains_horizontally(pr, 2.0)
        {
            report.push(
                "table_math_preview_overflow",
                format!(
                    "table math preview '{}' {} overflows document-scroll {}",
                    key_of(preview),
                    rect_fmt(pr),
                    rect_fmt(vp)
                ),
            );
        }
        for table in &tables {
            let tr = AuditRect::from_raw(table.rect);
            let fits_outside = scroll_vp.is_none_or(|vp| {
                let space_below = vp.bottom() - tr.bottom();
                let space_above = tr.y - vp.y;
                space_below >= pr.h + 14.0 || space_above >= pr.h + 14.0
            });
            if fits_outside && pr.overlaps(tr, 1.0) {
                report.push(
                    "table_math_preview_occludes_table",
                    format!(
                        "table math preview '{}' {} overlaps table '{}' {}",
                        key_of(preview),
                        rect_fmt(pr),
                        key_of(table),
                        rect_fmt(tr)
                    ),
                );
            }
        }
    }
}

/// 8. Inline & display math `role == "img"` elements must have positive dimensions,
///    stay inside their host container, and never collide with sibling inline math boxes.
pub(super) fn audit_math_boxes(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let mut by_parent: HashMap<&str, Vec<&ElementInfo>> = HashMap::new();
    for el in live.iter().copied().filter(|e| e.role == "img") {
        // Focus on math rasters (either display "Math formula: ..." or inline math inside
        // document-scroll or outline-inspector).
        let is_display_math = el
            .label
            .as_deref()
            .is_some_and(|l| l.starts_with("Math formula") || l.starts_with("Typesetting math"));
        let in_doc_or_outline = el.path.contains("document-scroll")
            || el.path.contains("outline-inspector")
            || el.path.contains("document-outline-list");
        if !is_display_math && !in_doc_or_outline {
            continue;
        }
        let r = AuditRect::from_raw(el.rect);
        report.checked_math_imgs += 1;
        if r.w < 3.0 || r.h < 6.0 {
            report.push(
                "math_box_degenerate",
                format!(
                    "math img {:?} at '{}' has degenerate rect {}",
                    el.label,
                    el.path,
                    rect_fmt(r)
                ),
            );
        }
        if let Some(pp) = parent_path(&el.path) {
            if let Some(parent) = by_path.get(pp) {
                let pr = AuditRect::from_raw(parent.rect);
                let vis = AuditRect::from_raw(el.visible);
                // Allow slight 2.5px vertical baseline overhang for tall inline integrals/fractions;
                // scrollable preview hosts intentionally clip taller/wider formulas along their scroll axis.
                let horiz_ok = parent.scroll_axes[0] || pr.contains_horizontally(r, 2.5);
                let vert_ok =
                    parent.scroll_axes[1] || (r.y >= pr.y - 2.5 && r.bottom() <= pr.bottom() + 2.5);
                let clipped_ok = vis.w <= 0.5 || vis.h <= 0.5 || pr.contains(vis, 2.5);
                if pr.w > 0.0 && pr.h > 0.0 && !(horiz_ok && vert_ok && clipped_ok) {
                    report.push(
                        "math_box_escapes_host",
                        format!(
                            "math img {:?} {} escapes parent '{}' {}",
                            el.label,
                            rect_fmt(r),
                            parent.path,
                            rect_fmt(pr)
                        ),
                    );
                }
            }
            by_parent.entry(pp).or_default().push(el);
        }
    }

    for (pp, imgs) in by_parent {
        for i in 0..imgs.len() {
            for j in (i + 1)..imgs.len() {
                let ra = AuditRect::from_raw(imgs[i].rect);
                let rb = AuditRect::from_raw(imgs[j].rect);
                if ra.overlaps(rb, GEO_TOL) {
                    let (ox, oy) = ra.overlap_dims(rb);
                    report.push(
                        "math_sibling_overlap",
                        format!(
                            "sibling math imgs {:?} {} and {:?} {} under '{}' overlap by {:.1}x{:.1}px",
                            imgs[i].label,
                            rect_fmt(ra),
                            imgs[j].label,
                            rect_fmt(rb),
                            pp,
                            ox,
                            oy
                        ),
                    );
                }
            }
        }
    }
}

/// 9. Outline rows inside `outline-inspector` must stack strictly without overlap
///    and stay horizontally inside the inspector rail.
pub(super) fn audit_outline_rows(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let Some(inspector) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == "outline-inspector")
    else {
        return;
    };
    let ir = AuditRect::from_raw(inspector.rect);
    let mut rows: Vec<&ElementInfo> = live
        .iter()
        .copied()
        .filter(|e| is_descendant_of(&e.path, &inspector.path) && e.role == "option")
        .collect();
    rows.sort_by(|a, b| a.rect[1].total_cmp(&b.rect[1]));

    for row_el in &rows {
        let rr = AuditRect::from_raw(row_el.rect);
        report.checked_outline_rows += 1;
        if rr.w < 20.0 || rr.h < 14.0 {
            report.push(
                "outline_row_degenerate",
                format!(
                    "outline row {:?} has degenerate rect {}",
                    row_el.label,
                    rect_fmt(rr)
                ),
            );
        }
        if !ir.contains_horizontally(rr, 1.5) {
            report.push(
                "outline_row_overflow",
                format!(
                    "outline row {:?} {} overflows outline-inspector {}",
                    row_el.label,
                    rect_fmt(rr),
                    rect_fmt(ir)
                ),
            );
        }
    }

    for pair in rows.windows(2) {
        let ra = AuditRect::from_raw(pair[0].rect);
        let rb = AuditRect::from_raw(pair[1].rect);
        if ra.bottom() > rb.y + GEO_TOL {
            report.push(
                "outline_row_overlap",
                format!(
                    "outline rows {:?} {} and {:?} {} overlap vertically by {:.1}px",
                    pair[0].label,
                    rect_fmt(ra),
                    pair[1].label,
                    rect_fmt(rb),
                    ra.bottom() - rb.y
                ),
            );
        }
    }
}

/// 10. Settings Appearance swatches and Syntax Studio library controls must never
///     overlap and must remain horizontally contained inside their surface root.
pub(super) fn audit_settings_studio(live: &[&ElementInfo], report: &mut LayoutAuditReport) {
    let check_disjoint_group =
        |root: &ElementInfo, prefix: &str, kind: &'static str, report: &mut LayoutAuditReport| {
            let pr = AuditRect::from_raw(root.rect);
            let group: Vec<&ElementInfo> = live
                .iter()
                .copied()
                .filter(|e| is_descendant_of(&e.path, &root.path) && key_of(e).starts_with(prefix))
                .collect();
            for el in &group {
                let r = AuditRect::from_raw(el.rect);
                report.checked_settings_controls += 1;
                if r.w < 16.0 || r.h < 16.0 {
                    report.push(
                        kind,
                        format!(
                            "settings control '{}' has degenerate rect {}",
                            key_of(el),
                            rect_fmt(r)
                        ),
                    );
                }
                if !pr.contains_horizontally(r, 1.5) {
                    report.push(
                        kind,
                        format!(
                            "settings control '{}' {} overflows {} {}",
                            key_of(el),
                            rect_fmt(r),
                            key_of(root),
                            rect_fmt(pr)
                        ),
                    );
                }
            }
            for i in 0..group.len() {
                for j in (i + 1)..group.len() {
                    let ra = AuditRect::from_raw(group[i].rect);
                    let rb = AuditRect::from_raw(group[j].rect);
                    if ra.overlaps(rb, GEO_TOL) {
                        let (ox, oy) = ra.overlap_dims(rb);
                        report.push(
                            kind,
                            format!(
                                "settings controls '{}' {} and '{}' {} overlap by {:.1}x{:.1}px",
                                key_of(group[i]),
                                rect_fmt(ra),
                                key_of(group[j]),
                                rect_fmt(rb),
                                ox,
                                oy
                            ),
                        );
                    }
                }
            }
        };

    if let Some(panel) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == crate::settings::PANEL_KEY)
    {
        check_disjoint_group(panel, "settings-accent-", "settings_accent_overlap", report);
        check_disjoint_group(
            panel,
            "settings-font-sans-",
            "settings_font_chip_overlap",
            report,
        );
        check_disjoint_group(
            panel,
            "settings-font-mono-",
            "settings_font_chip_overlap",
            report,
        );
    }
    if let Some(studio) = live
        .iter()
        .copied()
        .find(|e| key_of(e) == crate::syntax_studio::STUDIO_ROOT_KEY)
    {
        check_disjoint_group(
            studio,
            "settings-style-target-",
            "syntax_studio_target_overlap",
            report,
        );
        check_disjoint_group(
            studio,
            "settings-style-preset-",
            "syntax_studio_preset_overlap",
            report,
        );
        check_disjoint_group(
            studio,
            "syntax-studio-rule-card-",
            "syntax_studio_rule_overlap",
            report,
        );
    }
}

/// 11. Descendants of non-scrollable cards, settings sections, diff cards, and
///     document blocks must NEVER overflow past their container's horizontal
///     (and for self-sizing cards, vertical) bounds.
///
/// Specifically prevents CSS/Taffy flex-row unwrapped-text escapes (e.g., placing
/// `.wrap()` text inside `el()` without `col()` / `.min_w(0.0)`), where text
/// bleeds past a card's right border.
pub(super) fn audit_card_and_text_containment(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    report: &mut LayoutAuditReport,
) {
    let is_scroll_x_or_overlay = |el: &ElementInfo| -> bool {
        let k = key_of(el);
        k.starts_with("code-scroll-x-")
            || k.starts_with("rich-table-")
            || k.starts_with("math-block-")
            || k.starts_with("math-live-preview-")
            || k.starts_with("tab-strip")
            || k == crate::view::EDITOR_CARET
            || k == crate::view::EDITOR_CARET_MODALITY
            || k == "editor-caret-slot"
            || el.path.contains("/editor-caret-slot/")
            || k.contains("scroll-x")
            || k.contains("-popover")
            || k.contains("-menu")
            || k.contains("-tooltip")
            || k.contains("-dialog")
            || k.contains("-modal")
            || k.starts_with("command-palette")
            || k.starts_with("quick-open")
    };

    let card_kind = |k: &str| -> Option<(&'static str, bool)> {
        if k == "settings-syntax-live-preview" {
            Some(("settings_preview_overflow", true))
        } else if k.starts_with("settings-card-") || k == "settings-syntax-styles" {
            Some(("settings_card_overflow", true))
        } else if k.starts_with("agent-hunk-card-") || k == "agent-inline-review-bar" {
            Some(("inline_review_overflow", true))
        } else if k.starts_with("glossary-card-") {
            Some(("glossary_card_overflow", true))
        } else if k.starts_with("block-") {
            Some(("block_child_overflow", false))
        } else {
            None
        }
    };

    for el in live {
        if is_scroll_x_or_overlay(el) {
            continue;
        }
        let r = AuditRect::from_raw(el.rect);
        if r.w <= 0.0 || r.h <= 0.0 {
            continue;
        }
        // Only check leaf-like visual items (text, img, buttons, cards) and direct boxes
        // so error messages stay crisp and actionable.
        let is_visual = el.text.is_some()
            || el.role == "img"
            || el.role == "button"
            || el.role == "textbox"
            || el.key.is_some();
        if !is_visual {
            continue;
        }

        // Walk ancestors up to root; stop if we cross a horizontal scroll area or overlay.
        let mut cur = parent_path(&el.path);
        let mut crossed_scroll_y = false;
        while let Some(ap) = cur {
            let Some(anc) = by_path.get(ap).copied() else {
                cur = parent_path(ap);
                continue;
            };
            if anc.scroll_axes[0] || is_scroll_x_or_overlay(anc) {
                break;
            }
            if anc.scroll_axes[1] {
                crossed_scroll_y = true;
            }
            let ak = key_of(anc);
            if let Some((check_name, check_vertical)) = card_kind(ak) {
                let ar = AuditRect::from_raw(anc.rect);
                if ar.w > 1.0 && ar.h > 1.0 {
                    report.checked_contained_nodes += 1;
                    let horiz_ok = ar.contains_horizontally(r, 2.0);
                    let vert_ok = !check_vertical
                        || crossed_scroll_y
                        || (r.y >= ar.y - 2.0 && r.bottom() <= ar.bottom() + 2.0);
                    if !horiz_ok || !vert_ok {
                        let snippet: String =
                            el.text.as_deref().unwrap_or("").chars().take(36).collect();
                        report.push(
                            check_name,
                            format!(
                                "descendant (key='{}', role='{}', text={:?}) {} overflows container '{}' {}",
                                key_of(el),
                                el.role,
                                snippet,
                                rect_fmt(r),
                                ak,
                                rect_fmt(ar),
                            ),
                        );
                        break;
                    }
                }
            }
            cur = parent_path(ap);
        }
    }
}

/// 12. Universal box-text containment: EVERY visible non-scrollable text node
///     across the entire application (toasts, popovers, dialogs, pills, cards,
///     sidebars, banners, headers, rows, diff cards, editor blocks) MUST stay
///     strictly inside both its own laid-out box (`text_size[0] <= inner_w`)
///     and every enclosing non-scroll-x visual box (and the window viewport).
///
/// Directly catches unbreakable long paths/URLs/tokens escaping fixed-width
/// cards, toasts, popovers, dialogs, and flex rows.
pub(super) fn audit_universal_text_box_containment(
    live: &[&ElementInfo],
    by_path: &HashMap<&str, &ElementInfo>,
    vp_rect: AuditRect,
    report: &mut LayoutAuditReport,
) {
    const TOL: f32 = 2.0;

    let is_scroll_x_ancestor = |el: &ElementInfo| -> bool {
        let k = key_of(el);
        el.scroll_axes[0]
            || k.starts_with("code-scroll-x-")
            || k.starts_with("math-block-")
            || k.starts_with("math-live-preview-")
            || k.starts_with("tab-strip")
            || k.contains("scroll-x")
            || ((k.starts_with("mermaid-") || k.starts_with("rich-editor-mermaid"))
                && k.ends_with("-canvas"))
    };

    let is_overlay_root = |el: &ElementInfo| -> bool {
        let k = key_of(el);
        matches!(el.role, "dialog" | "alertdialog" | "menu" | "tooltip")
            || k.starts_with("toast-")
            || k.starts_with("live-task-")
            || k == crate::export_panel::EXPORT_PANEL_KEY
            || k == crate::status_chrome::NOTICE_POPOVER_KEY
            || k.contains("-popover")
            || k.contains("-dialog")
            || k.contains("-modal")
            || k.starts_with("glossary-card-")
            || k.starts_with("command-palette")
            || k.starts_with("quick-open")
    };

    for el in live {
        if el.visible[2] < 0.5 || el.visible[3] < 0.5 || el.text.is_none() || el.role == "textbox" {
            continue;
        }
        let r = AuditRect::from_raw(el.rect);
        if r.w < 1.0 || r.h < 1.0 {
            continue;
        }
        let k = key_of(el);
        if k == crate::view::EDITOR_CARET
            || k == crate::view::EDITOR_CARET_MODALITY
            || k == "editor-caret-slot"
            || el.path.contains("/editor-caret-slot/")
            || el.path.contains("/diagram/fit/")
        {
            continue;
        }

        // Skip text living inside an intentional horizontal scroll viewport.
        let mut in_scroll_x = is_scroll_x_ancestor(el);
        if !in_scroll_x {
            let mut cur = parent_path(&el.path);
            while let Some(ap) = cur {
                if let Some(anc) = by_path.get(ap).copied()
                    && is_scroll_x_ancestor(anc)
                {
                    in_scroll_x = true;
                    break;
                }
                cur = parent_path(ap);
            }
        }
        if in_scroll_x {
            continue;
        }

        let snippet: String = el.text.as_deref().unwrap_or("").chars().take(48).collect();
        // Use the settled Taffy target box width when a keyed text label is mid-spring
        // (e.g., cursor readout transitioning from "Ln 1, Col 1" to "Ln 3, Col 6").
        let box_w = if el.moving { el.target[2] } else { r.w };
        let inner_w = (box_w - el.inset[0] - el.inset[2]).max(0.0);

        // 12a. Actual painted Parley text width must fit inside its own element box
        // (unless Rune truncates/elides it cleanly to the box width).
        if let Some([tw, _th]) = el.text_size
            && !el.truncate
            && tw > inner_w + TOL
        {
            report.push(
                "text_glyph_overflow",
                format!(
                    "text (path='{}', key='{}', wrap={}, text={:?}) painted width {:.1}px exceeds own box inner width {:.1}px {}",
                    el.path, k, el.wrap, snippet, tw, inner_w, rect_fmt(r),
                ),
            );
            continue;
        }

        // 12b. Visible text (and its painted glyphs) must stay inside the window viewport.
        let painted_right = match el.text_size {
            Some([tw, _]) if !el.truncate && !el.moving => r.right().max(r.x + el.inset[0] + tw),
            _ => r.right(),
        };
        if r.x < -TOL || painted_right > vp_rect.w + TOL {
            report.push(
                "text_viewport_overflow",
                format!(
                    "text (path='{}', key='{}', text={:?}) {} (painted_right={:.1}) overflows viewport width {:.1}",
                    el.path, k, snippet, rect_fmt(r), painted_right, vp_rect.w,
                ),
            );
            continue;
        }

        // 12c. Text must stay horizontally inside every enclosing visual box
        // (fill / border / rounded clip), stopping once we exit a floating overlay root.
        let mut cur = parent_path(&el.path);
        while let Some(ap) = cur {
            let Some(anc) = by_path.get(ap).copied() else {
                cur = parent_path(ap);
                continue;
            };
            let ar = AuditRect::from_raw(anc.rect);
            let is_visual_box = anc.fill.a > 0.01
                || anc.border_color.is_some()
                || anc.clips
                || is_overlay_root(anc);
            if is_visual_box && ar.w > 1.0 && ar.h > 1.0 {
                report.checked_contained_nodes += 1;
                if r.x < ar.x - TOL || painted_right > ar.right() + TOL {
                    report.push(
                        "box_text_containment",
                        format!(
                            "text (path='{}', key='{}', text={:?}) {} (painted_right={:.1}) overflows box '{}' {}",
                            el.path,
                            k,
                            snippet,
                            rect_fmt(r),
                            painted_right,
                            key_of(anc),
                            rect_fmt(ar),
                        ),
                    );
                    break;
                }
            }
            if is_overlay_root(anc) {
                break;
            }
            cur = parent_path(ap);
        }
    }
}
