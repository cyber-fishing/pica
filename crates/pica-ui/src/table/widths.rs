//! Column widths of a rendered table.

/// The widths of the text columns of a table.
///
/// `naturals` are the widths of the widest cell of each column, `budget` is
/// the width all columns together may take (cell padding already deducted) and
/// `min` is the narrowest a column is wrapped to. When the natural widths fit
/// they are returned as they are. Otherwise every column shrinks by the same
/// factor, except that none goes below `min` (or below its own natural width,
/// when that is smaller): the room such a column keeps is taken from the
/// others. When even the minimums exceed the budget the minimums are returned
/// and the table is wider than `budget`.
#[must_use]
pub fn column_widths(naturals: &[f32], budget: f32, min: f32) -> Vec<f32> {
    let naturals: Vec<f32> = naturals
        .iter()
        .map(|width| {
            if width.is_finite() {
                width.max(0.0)
            } else {
                0.0
            }
        })
        .collect();
    if naturals.iter().sum::<f32>() <= budget {
        return naturals;
    }
    let floors: Vec<f32> = naturals.iter().map(|natural| natural.min(min)).collect();
    let mut pinned = vec![false; naturals.len()];
    loop {
        let (mut free_natural, mut kept) = (0.0, 0.0);
        for (at, natural) in naturals.iter().enumerate() {
            if pinned.get(at).copied().unwrap_or(false) {
                kept += floors.get(at).copied().unwrap_or(0.0);
            } else {
                free_natural += natural;
            }
        }
        let factor = if free_natural > 0.0 {
            ((budget - kept) / free_natural).max(0.0)
        } else {
            0.0
        };
        let mut changed = false;
        for (at, natural) in naturals.iter().enumerate() {
            let floor = floors.get(at).copied().unwrap_or(0.0);
            if let Some(slot) = pinned.get_mut(at)
                && !*slot
                && natural * factor < floor
            {
                *slot = true;
                changed = true;
            }
        }
        if !changed {
            return naturals
                .iter()
                .zip(&floors)
                .zip(&pinned)
                .map(|((natural, floor), pinned)| if *pinned { *floor } else { natural * factor })
                .collect();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn total(widths: &[f32]) -> f32 {
        widths.iter().sum()
    }

    #[test]
    fn natural_widths_are_kept_when_they_fit() {
        assert_eq!(
            column_widths(&[40.0, 100.0, 60.0], 300.0, 48.0),
            [40.0, 100.0, 60.0]
        );
        assert_eq!(column_widths(&[40.0, 60.0], 100.0, 48.0), [40.0, 60.0]);
    }

    #[test]
    fn a_wide_table_shrinks_proportionally() {
        let widths = column_widths(&[200.0, 100.0, 300.0], 300.0, 10.0);
        assert!((total(&widths) - 300.0).abs() < 0.01);
        assert!((widths[0] - 100.0).abs() < 0.01);
        assert!((widths[1] - 50.0).abs() < 0.01);
        assert!((widths[2] - 150.0).abs() < 0.01);
    }

    #[test]
    fn no_column_shrinks_below_the_minimum_and_the_others_pay() {
        // Proportional would give the small column 15; it keeps 48 instead.
        let widths = column_widths(&[50.0, 500.0, 500.0], 400.0, 48.0);
        assert!((widths[0] - 48.0).abs() < 0.01, "{widths:?}");
        assert!((total(&widths) - 400.0).abs() < 0.01, "{widths:?}");
        assert!((widths[1] - widths[2]).abs() < 0.01);
    }

    #[test]
    fn a_column_narrower_than_the_minimum_keeps_its_natural_width() {
        let widths = column_widths(&[10.0, 800.0], 300.0, 48.0);
        assert!((widths[0] - 10.0).abs() < 0.01, "{widths:?}");
        assert!((widths[1] - 290.0).abs() < 0.01, "{widths:?}");
    }

    #[test]
    fn one_huge_cell_takes_all_the_room_the_others_leave() {
        let widths = column_widths(&[60.0, 60.0, 5000.0], 600.0, 48.0);
        assert!((widths[0] - 48.0).abs() < 0.01 || widths[0] > 48.0);
        assert!(widths[2] > 400.0, "{widths:?}");
        assert!(total(&widths) <= 600.01, "{widths:?}");
    }

    #[test]
    fn minimums_win_when_the_budget_is_too_small() {
        let widths = column_widths(&[100.0; 50], 200.0, 48.0);
        assert_eq!(widths, vec![48.0; 50]);
    }

    #[test]
    fn fifty_columns_that_fit_stay_natural() {
        let naturals = vec![12.0; 50];
        assert_eq!(column_widths(&naturals, 700.0, 48.0), naturals);
    }

    #[test]
    fn fifty_columns_that_do_not_fit_shrink_to_the_minimum() {
        let widths = column_widths(&[60.0; 50], 1000.0, 48.0);
        assert!(
            widths.iter().all(|w| (*w - 48.0).abs() < 0.01),
            "{widths:?}"
        );
    }

    #[test]
    fn one_column_takes_the_whole_budget_at_most() {
        assert_eq!(column_widths(&[90.0], 500.0, 48.0), [90.0]);
        let widths = column_widths(&[900.0], 500.0, 48.0);
        assert!((widths[0] - 500.0).abs() < 0.01);
    }

    #[test]
    fn empty_columns_and_empty_tables() {
        assert!(column_widths(&[], 100.0, 48.0).is_empty());
        assert_eq!(column_widths(&[0.0, 0.0], 100.0, 48.0), [0.0, 0.0]);
        let widths = column_widths(&[0.0, 900.0], 300.0, 48.0);
        assert!((widths[0]).abs() < 0.01 && (widths[1] - 300.0).abs() < 0.01);
    }

    #[test]
    fn nonsense_input_cannot_panic_or_grow() {
        let widths = column_widths(&[f32::NAN, -5.0, f32::INFINITY], 100.0, 48.0);
        assert!(widths.iter().all(|w| w.is_finite() && *w >= 0.0));
        assert!(
            column_widths(&[100.0, 100.0], -10.0, 48.0)
                .iter()
                .all(|w| *w >= 0.0)
        );
    }
}
