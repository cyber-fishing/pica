//! Structured unified-diff line parser for `#425` Artifact revision comparisons.
//!
//! Parses standard unified diff output from [`pica_workspace::compute_artifact_diff`]
//! into indexed rows suitable for virtualized desktop rendering (`El::virtual_rows`).

use pica_workspace::{ArtifactDiff, compute_artifact_diff};

/// Kind of one parsed unified-diff row for virtualized UI rendering (`El::virtual_rows`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArtifactDiffLineKind {
    /// Unified diff file header (`---` / `+++`) or no-newline marker.
    Header,
    /// Hunk range header (`@@ -a,b +c,d @@`).
    HunkHeader,
    /// Unchanged context line.
    Context,
    /// Inserted line (`+`).
    Added,
    /// Deleted line (`-`).
    Removed,
}

/// One parsed line row inside [`ArtifactDiffReport`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactDiffLine {
    /// Visual/semantic row category.
    pub kind: ArtifactDiffLineKind,
    /// 1-based line number in the baseline (`from_version`) document, if applicable.
    pub old_line: Option<usize>,
    /// 1-based line number in the target (`to_version`) document, if applicable.
    pub new_line: Option<usize>,
    /// Line text with leading unified-diff prefix (` `, `+`, `-`) stripped for body lines.
    pub text: String,
}

/// Structured line-level diff report built over [`pica_workspace::ArtifactDiff`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArtifactDiffReport {
    /// Exact [`ArtifactDiff`] computed by `pica_workspace::compute_artifact_diff`.
    pub diff: ArtifactDiff,
    /// Count of unified diff hunks (`@@ ... @@`).
    pub hunk_count: usize,
    /// Parsed diff rows ready for background-computed `El::virtual_rows` display.
    pub lines: Vec<ArtifactDiffLine>,
}

/// Computes a unified diff via [`compute_artifact_diff`] and parses its line rows.
#[must_use]
pub(crate) fn diff_text(
    id: &str,
    path: &str,
    from_version: u32,
    to_version: u32,
    old_text: &str,
    new_text: &str,
) -> ArtifactDiffReport {
    build_diff_report(compute_artifact_diff(
        id,
        path,
        from_version,
        to_version,
        old_text,
        new_text,
    ))
}

/// Builds a parsed [`ArtifactDiffReport`] from an [`ArtifactDiff`].
#[must_use]
pub(crate) fn build_diff_report(diff: ArtifactDiff) -> ArtifactDiffReport {
    let mut lines = Vec::new();
    let mut hunk_count = 0_usize;
    let mut cur_old: Option<usize> = None;
    let mut cur_new: Option<usize> = None;

    for raw_line in diff.unified_diff.lines() {
        if raw_line.starts_with("--- ")
            || raw_line.starts_with("+++ ")
            || raw_line.starts_with('\\')
        {
            lines.push(ArtifactDiffLine {
                kind: ArtifactDiffLineKind::Header,
                old_line: None,
                new_line: None,
                text: raw_line.to_owned(),
            });
            continue;
        }
        if let Some((old_start, new_start)) = parse_hunk_header(raw_line) {
            hunk_count += 1;
            cur_old = Some(old_start);
            cur_new = Some(new_start);
            lines.push(ArtifactDiffLine {
                kind: ArtifactDiffLineKind::HunkHeader,
                old_line: Some(old_start),
                new_line: Some(new_start),
                text: raw_line.to_owned(),
            });
            continue;
        }
        if let Some(rest) = raw_line.strip_prefix('+') {
            let new_no = cur_new;
            if let Some(n) = cur_new.as_mut() {
                *n += 1;
            }
            lines.push(ArtifactDiffLine {
                kind: ArtifactDiffLineKind::Added,
                old_line: None,
                new_line: new_no,
                text: rest.to_owned(),
            });
        } else if let Some(rest) = raw_line.strip_prefix('-') {
            let old_no = cur_old;
            if let Some(n) = cur_old.as_mut() {
                *n += 1;
            }
            lines.push(ArtifactDiffLine {
                kind: ArtifactDiffLineKind::Removed,
                old_line: old_no,
                new_line: None,
                text: rest.to_owned(),
            });
        } else if let Some(rest) = raw_line.strip_prefix(' ') {
            let old_no = cur_old;
            let new_no = cur_new;
            if let Some(n) = cur_old.as_mut() {
                *n += 1;
            }
            if let Some(n) = cur_new.as_mut() {
                *n += 1;
            }
            lines.push(ArtifactDiffLine {
                kind: ArtifactDiffLineKind::Context,
                old_line: old_no,
                new_line: new_no,
                text: rest.to_owned(),
            });
        }
    }

    ArtifactDiffReport {
        diff,
        hunk_count,
        lines,
    }
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    let body = line.strip_prefix("@@ ")?.split(" @@").next()?;
    let mut parts = body.split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse::<usize>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<usize>().ok()?;
    Some((old_start, new_start))
}
