//! Local-only document word counts, workspace corpus & media insights, and
//! persistent Pica usage duration / open-frequency analytics.
//!
//! - **Zero main-thread I/O**: workspace scanning runs on a background thread
//!   (`rune::task::spawn`) and wakes Rune via its installed [`rune::Waker`].
//! - **Zero idle redraw spin**: active usage duration is accrued lazily from
//!   wall-clock deltas on user/poll ticks (clamping idle gaps > 2 minutes) and
//!   persisted atomically at most once per minute (and on drop), strictly
//!   in-memory whenever `isolated` is true.
//! - **Accurate CJK + Latin counting**: every CJK ideograph / kana / hangul
//!   counts as 1 editorial word, and every contiguous non-CJK alphanumeric run
//!   counts as 1 word (matching Typora / iA Writer / Bear conventions).

mod dashboard;
mod dir_chart;
mod host;
mod media_vault;
mod text_stats;

#[cfg(test)]
mod tests;
#[cfg(test)]
use text_stats::{count_rope_stats, count_text_stats};

use rune::Icon;

/// Clean 16×16 bar-chart stroke icon for the Statistics section & status trigger.
pub(crate) static ICON_STATS: Icon = Icon {
    name: "pica-stats-chart",
    view: 16.0,
    body: r#"<path d="M3 13V8.5M8 13V4M13 13V6.5M2 13.5H14" stroke="currentColor" stroke-width="1.35" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

#[allow(unused_imports)]
pub(crate) use dashboard::{statistics_section_view, status_word_count_chip};
#[allow(unused_imports)]
pub(crate) use host::{
    AppUsageTracker, DailyChartBar, DailyUsage, MediaGcOutcome, UsageInsightsSnapshot,
    WorkspaceHighwater, WorkspaceStatsHost,
};
#[allow(unused_imports)]
pub(crate) use media_vault::{collect_progress_bar, format_collect_progress};
#[allow(unused_imports)]
pub(crate) use text_stats::{
    ActiveDocWordCount, DirectoryNoteStats, DocWordStatsCache, DocumentTextStats, MediaBucket,
    WORDS_PER_MINUTE, WorkspaceStats, format_bytes, format_compact_lines, format_duration_human,
    format_grouped, format_status_word_count, format_word_volume, reading_seconds_for_words,
    scan_workspace_stats,
};
