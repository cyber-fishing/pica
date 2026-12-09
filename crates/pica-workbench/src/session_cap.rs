//! Tab restore cap across panes when reopening a large saved session.

use std::collections::BTreeSet;

/// Maximum number of tabs restored across all panes in one window.
pub const MAX_RESTORED_TABS: usize = 30;

/// Chooses tab indices to restore per pane without starving any pane.
///
/// Each non-empty pane keeps its active tab (or first tab when none is active),
/// then remaining budget is distributed round-robin outward from each anchor.
#[must_use]
pub fn tabs_to_restore(panes: &[(usize, Option<usize>)], limit: usize) -> Vec<Vec<usize>> {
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
    fn preserves_active_tabs_and_neighbours_within_budget() {
        assert_eq!(
            tabs_to_restore(&[(50, Some(0)), (50, Some(49))], 6),
            vec![vec![0, 1, 2], vec![47, 48, 49]]
        );
        assert_eq!(
            tabs_to_restore(&[(0, None), (4, Some(2))], MAX_RESTORED_TABS),
            vec![vec![], vec![0, 1, 2, 3]]
        );
    }
}
