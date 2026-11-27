//! Which saved tabs one restore reopens when a session holds a great many.

use std::collections::BTreeSet;

/// The most tabs one restore reopens, over all panes together.
pub(super) const MAX_RESTORED_TABS: usize = 30;

/// The tab indexes to reopen in each pane, in order. `panes` gives each
/// pane's saved tab count and active tab. Every pane keeps its active tab
/// (its first when none is active); the rest of the budget goes to the
/// nearest neighbours of those tabs, one step outward at a time over all
/// panes, so no pane starves another. No more than `limit` tabs are kept.
pub(super) fn tabs_to_restore(panes: &[(usize, Option<usize>)], limit: usize) -> Vec<Vec<usize>> {
    let mut kept: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); panes.len()];
    let mut total = 0;
    let anchors: Vec<Option<usize>> = panes
        .iter()
        .map(|&(count, active)| (count > 0).then(|| active.unwrap_or(0).min(count - 1)))
        .collect();
    for (set, anchor) in kept.iter_mut().zip(&anchors) {
        if let Some(anchor) = anchor
            && total < limit
        {
            set.insert(*anchor);
            total += 1;
        }
    }
    let widest = panes.iter().map(|&(count, _)| count).max().unwrap_or(0);
    for distance in 1..widest {
        for ((set, anchor), &(count, _)) in kept.iter_mut().zip(&anchors).zip(panes) {
            let Some(anchor) = *anchor else { continue };
            let neighbours = [
                Some(anchor + distance).filter(|&index| index < count),
                anchor.checked_sub(distance),
            ];
            for index in neighbours.into_iter().flatten() {
                if total < limit {
                    set.insert(index);
                    total += 1;
                }
            }
        }
    }
    kept.into_iter()
        .map(|set| set.into_iter().collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_is_kept_under_the_limit() {
        let kept = tabs_to_restore(&[(3, Some(1)), (2, None)], 30);
        assert_eq!(kept, vec![vec![0, 1, 2], vec![0, 1]]);
    }

    #[test]
    fn the_active_tab_and_its_neighbours_survive_the_cap() {
        let kept = tabs_to_restore(&[(100, Some(60))], 5);
        assert_eq!(kept, vec![vec![58, 59, 60, 61, 62]]);
    }

    #[test]
    fn panes_share_the_budget_and_keep_their_active_tab() {
        let kept = tabs_to_restore(&[(50, Some(0)), (50, Some(49))], 6);
        assert_eq!(kept, vec![vec![0, 1, 2], vec![47, 48, 49]]);
    }

    #[test]
    fn an_empty_pane_keeps_nothing_and_a_tiny_limit_still_works() {
        assert_eq!(
            tabs_to_restore(&[(0, None), (4, Some(2))], 30),
            vec![vec![], vec![0, 1, 2, 3]]
        );
        assert_eq!(
            tabs_to_restore(&[(4, Some(2)), (4, Some(1))], 1),
            vec![vec![2], vec![]]
        );
    }
}
