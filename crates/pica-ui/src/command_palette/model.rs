//! Pure command ranking: localized titles are presentation, while stable
//! action IDs own identity and recent-command history.

use std::collections::HashSet;

use pica_workspace::fuzzy_match;

pub(super) const ROW_LIMIT: usize = 50;

/// The registry-derived fields ranking needs; no workspace files enter here.
pub(super) struct Candidate {
    pub(super) id: &'static str,
    pub(super) title: String,
}

/// One visible command and the matched character positions in its title.
pub(super) struct Row {
    pub(super) action: usize,
    pub(super) positions: Vec<usize>,
}

/// Ranks fuzzy title matches, or puts recent stable IDs first for an empty
/// query. Equal scores retain ActionRegistry registration order.
pub(super) fn rows_for(
    query: &str,
    candidates: &[Candidate],
    recent: &[&'static str],
    limit: usize,
) -> Vec<Row> {
    if query.chars().any(|c| !c.is_whitespace()) {
        let mut ranked: Vec<(usize, i64)> = candidates
            .iter()
            .enumerate()
            .filter_map(|(index, candidate)| {
                Some((index, fuzzy_match(query, &candidate.title)?.score))
            })
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        return ranked
            .into_iter()
            .take(limit)
            .filter_map(|(index, _)| {
                Some(Row {
                    action: index,
                    positions: fuzzy_match(query, &candidates[index].title)?.positions,
                })
            })
            .collect();
    }

    let mut seen = HashSet::new();
    recent
        .iter()
        .filter_map(|id| candidates.iter().position(|candidate| candidate.id == *id))
        .chain(0..candidates.len())
        .filter(|index| seen.insert(candidates[*index].id))
        .take(limit)
        .map(|action| Row {
            action,
            positions: Vec::new(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidates() -> Vec<Candidate> {
        [
            ("export", "导出…"),
            ("settings", "设置…"),
            ("media", "插入图片或音视频…"),
        ]
        .into_iter()
        .map(|(id, title)| Candidate {
            id,
            title: title.to_owned(),
        })
        .collect()
    }

    fn ids(rows: &[Row], candidates: &[Candidate]) -> Vec<&'static str> {
        rows.iter().map(|row| candidates[row.action].id).collect()
    }

    #[test]
    fn recent_ids_come_first_without_duplicates_and_unknown_ids_are_dropped() {
        let candidates = candidates();
        let rows = rows_for("", &candidates, &["settings", "gone", "export"], 10);
        assert_eq!(ids(&rows, &candidates), ["settings", "export", "media"]);
        assert_eq!(
            ids(&rows_for(" ", &candidates, &["media"], 2), &candidates)[..2],
            ["media", "export"]
        );
    }

    #[test]
    fn fuzzy_search_matches_cjk_characters() {
        let candidates = candidates();
        let rows = rows_for("图片", &candidates, &[], 10);
        assert_eq!(ids(&rows, &candidates), ["media"]);
        assert_eq!(rows[0].positions, [2, 3]);
        assert!(rows_for("不存在", &candidates, &[], 10).is_empty());
    }
}
