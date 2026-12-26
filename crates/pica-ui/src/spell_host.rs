//! Desktop spellcheck & offline grammar host (`SpellHost`), Layer 1 `rune::spell`
//! integration over CST `checkable_spans`, and anchored QuickFix popover UI.
//!
//! - Layer 1 (`SpellCheckLevel::SystemOnly` / `SystemAndGrammar`): queries
//!   Rune `21b8b99`'s `rune::spell` (`NSSpellChecker` on macOS, `ISpellChecker`
//!   on Windows, zero-cost no-op stub on Linux with zero MPL-2.0 crates) strictly
//!   over `#503-PR1`'s CST-extracted `checkable_spans`.
//! - Layer 2 (`SpellCheckLevel::SystemAndGrammar`): runs `pica-workbench`'s
//!   pure-Rust offline English spelling & grammar worker on a background thread
//!   with 300 ms edit debounce, `(doc_id, revision)` fencing, and
//!   visible-block-first `SpellCheckPlan` scheduling.
//! - IME isolation: freezes scheduling and live squiggle refreshes completely
//!   while IME composition (`composition_text().is_some()`) is active.
//! - Zero overhead when `SpellCheckLevel::Off`: shuts down any worker thread,
//!   clears all diagnostics, and never initializes the embedded English lexicon.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash as _, Hasher as _};
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use pica_buffer::{BufferOffset, Revision, TextSource as _, Timestamp};
use pica_editor::commands::replace_spell_range_with_options;
use pica_editor::{
    DEFAULT_SPELL_MAX_BLOCKS, DocumentSession, PaneId, SpellCheckPlan, SpellCheckWindow,
};
use pica_markdown::{SpellRangeOptions, is_code_like_identifier, is_ignorable_token};
use pica_settings::{SettingsError, SpellCheckLevel};
use pica_workbench::{
    DEFAULT_SPELL_DEBOUNCE, SpellDiagKind, SpellDiagSource, SpellDiagnostic, SpellWorker,
    UserDictionary, build_request_from_plan,
};
use pica_workspace::DocumentId;
#[cfg(test)]
use rune::El;
use rune::Waker;

pub(crate) use crate::spell_popover::spell_quickfix_popover_view;

/// Active anchored QuickFix popover for a spell or grammar diagnostic.
#[derive(Clone, Debug)]
pub(crate) struct SpellQuickFixPopover {
    /// Element key of the leaf or anchor widget opening this popover.
    pub anchor_key: String,
    /// Target document owning the diagnostic when the popover was opened.
    pub doc_id: DocumentId,
    /// Target pane from which the popover was opened.
    pub pane_id: PaneId,
    /// Document revision captured when the popover was opened (revision fence).
    pub revision: Revision,
    /// Snapshot of the clicked diagnostic.
    pub diagnostic: SpellDiagnostic,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScheduleKey {
    doc_id: DocumentId,
    revision: Revision,
    level: SpellCheckLevel,
    visible: Range<usize>,
    dict_epoch: u64,
}

/// Per-window spellcheck & offline grammar coordinator.
pub(crate) struct SpellHost {
    worker: Option<SpellWorker>,
    user_dict: UserDictionary,
    session_ignored: BTreeSet<String>,
    active_doc_id: Option<DocumentId>,
    active_revision: Option<Revision>,
    system_diags: Vec<SpellDiagnostic>,
    offline_diags: Vec<SpellDiagnostic>,
    diagnostics: Vec<SpellDiagnostic>,
    per_block_sig: BTreeMap<usize, u64>,
    dict_epoch: u64,
    last_schedule: Option<ScheduleKey>,
    popover: Option<SpellQuickFixPopover>,
    debounce: Duration,
    isolated: bool,
}

impl SpellHost {
    /// Creates a new spellcheck host without spawning any background worker.
    /// Isolated / test sessions keep an in-memory user dictionary so tests
    /// never touch real user configuration files.
    #[must_use]
    pub(crate) fn new(isolated: bool) -> Self {
        let user_dict = if isolated || cfg!(test) {
            UserDictionary::in_memory()
        } else {
            UserDictionary::load_default()
        };
        Self::with_user_dictionary(user_dict, isolated)
    }

    /// Creates a spellcheck host backed by an explicit [`UserDictionary`].
    #[must_use]
    pub(crate) fn with_user_dictionary(user_dict: UserDictionary, isolated: bool) -> Self {
        Self {
            worker: None,
            user_dict,
            session_ignored: BTreeSet::new(),
            active_doc_id: None,
            active_revision: None,
            system_diags: Vec::new(),
            offline_diags: Vec::new(),
            diagnostics: Vec::new(),
            per_block_sig: BTreeMap::new(),
            dict_epoch: 1,
            last_schedule: None,
            popover: None,
            debounce: DEFAULT_SPELL_DEBOUNCE,
            isolated,
        }
    }

    /// Overrides edit debounce duration (used by deterministic headless tests).
    #[cfg(test)]
    pub(crate) fn set_debounce_override(&mut self, debounce: Duration) {
        self.debounce = debounce;
    }

    /// Read-only view of the persistent user dictionary.
    #[must_use]
    pub(crate) fn user_dictionary(&self) -> &UserDictionary {
        &self.user_dict
    }

    /// Currently open spell/grammar QuickFix popover, if any.
    #[must_use]
    pub(crate) fn popover(&self) -> Option<&SpellQuickFixPopover> {
        self.popover.as_ref()
    }

    /// Returns `true` when the offline background worker thread is active.
    #[must_use]
    #[cfg(test)]
    pub(crate) fn is_worker_running(&self) -> bool {
        self.worker.as_ref().is_some_and(SpellWorker::is_running)
    }

    /// Adds `word` to the persistent user dictionary (and notifies `rune::spell::learn`
    /// in non-isolated builds), immediately clearing matching squiggles.
    pub(crate) fn add_user_word(&mut self, word: &str) -> Result<bool, SettingsError> {
        let added = self.user_dict.add_word(word)?;
        if added {
            if !self.isolated && !cfg!(test) {
                rune::spell::learn(word);
            }
            self.dict_epoch = self.dict_epoch.wrapping_add(1);
            self.last_schedule = None;
            self.filter_cached_ignored();
            if self
                .popover
                .as_ref()
                .is_some_and(|p| self.user_dict.contains(&p.diagnostic.matched_text))
            {
                self.popover = None;
            }
        }
        Ok(added)
    }

    /// Removes `word` from the persistent user dictionary and triggers re-checking.
    pub(crate) fn remove_user_word(&mut self, word: &str) -> Result<bool, SettingsError> {
        let removed = self.user_dict.remove_word(word)?;
        if removed {
            self.dict_epoch = self.dict_epoch.wrapping_add(1);
            self.last_schedule = None;
        }
        Ok(removed)
    }

    /// Ignores `word` for the remainder of the current session ("Ignore once"),
    /// immediately clearing matching squiggles without modifying disk.
    pub(crate) fn ignore_once(&mut self, word: &str) -> bool {
        let Some(norm) = UserDictionary::normalize_word(word) else {
            return false;
        };
        let inserted = self.session_ignored.insert(norm);
        if inserted {
            self.dict_epoch = self.dict_epoch.wrapping_add(1);
            self.last_schedule = None;
            self.filter_cached_ignored();
            if self
                .popover
                .as_ref()
                .is_some_and(|p| self.is_word_ignored(&p.diagnostic.matched_text))
            {
                self.popover = None;
            }
        }
        inserted
    }

    /// Revision-fenced diagnostics for `(doc_id, rev)`. Returns `&[]` whenever
    /// the document or revision does not match the current cached result.
    #[must_use]
    pub(crate) fn diagnostics_for_doc(
        &self,
        doc_id: DocumentId,
        rev: Revision,
    ) -> &[SpellDiagnostic] {
        if self.active_doc_id == Some(doc_id) && self.active_revision == Some(rev) {
            &self.diagnostics
        } else {
            &[]
        }
    }

    /// Returns `true` once the Layer 2 offline worker has delivered non-empty
    /// diagnostics for `(doc_id, rev)` (avoiding premature reads when Layer 1
    /// OS spellcheck returns synchronous partial results on macOS/Windows).
    #[must_use]
    #[cfg(test)]
    pub(crate) fn has_offline_diagnostics_for_doc(
        &self,
        doc_id: DocumentId,
        rev: Revision,
    ) -> bool {
        self.active_doc_id == Some(doc_id)
            && self.active_revision == Some(rev)
            && !self.offline_diags.is_empty()
    }

    /// Per-block diagnostic signature for `memoized_block_row`. Returns `0` for
    /// blocks without active spell/grammar squiggles so untouched blocks remain
    /// 100% cache-hit.
    #[must_use]
    pub(crate) fn block_signature(
        &self,
        doc_id: DocumentId,
        rev: Revision,
        block_index: usize,
    ) -> u64 {
        if self.active_doc_id == Some(doc_id) && self.active_revision == Some(rev) {
            self.per_block_sig.get(&block_index).copied().unwrap_or(0)
        } else {
            0
        }
    }

    /// Finds the active diagnostic covering `offset` in `(doc_id, rev)`.
    #[must_use]
    pub(crate) fn diagnostic_at(
        &self,
        doc_id: DocumentId,
        rev: Revision,
        offset: BufferOffset,
    ) -> Option<&SpellDiagnostic> {
        let pos = offset.get();
        self.diagnostics_for_doc(doc_id, rev)
            .iter()
            .find(|d| d.range.start <= pos && pos <= d.range.end)
    }

    /// Opens the anchored QuickFix popover when `offset` hits a live diagnostic;
    /// closes any open popover when `offset` misses.
    pub(crate) fn open_popover_at(
        &mut self,
        doc_id: DocumentId,
        pane_id: PaneId,
        rev: Revision,
        offset: BufferOffset,
        anchor_key: String,
    ) -> bool {
        if let Some(diag) = self.diagnostic_at(doc_id, rev, offset).cloned() {
            self.popover = Some(SpellQuickFixPopover {
                anchor_key,
                doc_id,
                pane_id,
                revision: rev,
                diagnostic: diag,
            });
            true
        } else {
            self.popover = None;
            false
        }
    }

    /// Dismisses any open QuickFix popover.
    pub(crate) fn close_popover(&mut self) -> bool {
        self.popover.take().is_some()
    }

    /// Shuts down any background worker and clears all cached diagnostics and
    /// popovers (invoked when switching to `SpellCheckLevel::Off`).
    pub(crate) fn disable_and_clear(&mut self) -> bool {
        let had_visual = !self.diagnostics.is_empty() || self.popover.is_some();
        if let Some(mut worker) = self.worker.take() {
            worker.shutdown();
        }
        self.active_doc_id = None;
        self.active_revision = None;
        self.system_diags.clear();
        self.offline_diags.clear();
        self.diagnostics.clear();
        self.per_block_sig.clear();
        self.last_schedule = None;
        self.popover = None;
        had_visual
    }

    /// Polls Layer 1 (`rune::spell`) and Layer 2 (`SpellWorker`) for the active
    /// document, respecting `SpellCheckLevel`, IME composition freeze, visible
    /// block priority, and `(doc_id, revision)` fencing.
    ///
    /// Never invokes `waker` synchronously inside `poll()` (Invariant C-9): the
    /// waker is only handed to the background worker thread to notify the UI
    /// loop asynchronously when results arrive.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn poll_document(
        &mut self,
        level: SpellCheckLevel,
        doc_id: Option<DocumentId>,
        session: Option<&DocumentSession>,
        visible_blocks: Option<Range<usize>>,
        ime_composing: bool,
        options: &SpellRangeOptions<'_>,
        waker: Option<Waker>,
    ) -> bool {
        if !level.is_enabled() {
            return self.disable_and_clear();
        }
        if ime_composing {
            // Freeze checks and squiggle refreshes while IME preedit is active.
            return self.popover.take().is_some();
        }
        let (Some(doc_id), Some(session)) = (doc_id, session) else {
            let had_visual = !self.diagnostics.is_empty() || self.popover.is_some();
            if let Some(worker) = self.worker.as_mut() {
                worker.cancel();
            }
            self.active_doc_id = None;
            self.active_revision = None;
            self.system_diags.clear();
            self.offline_diags.clear();
            self.diagnostics.clear();
            self.per_block_sig.clear();
            self.last_schedule = None;
            self.popover = None;
            return had_visual;
        };

        let rev = session.revision();
        let mut changed = false;
        if self
            .popover
            .as_ref()
            .is_some_and(|p| p.doc_id != doc_id || p.revision != rev)
        {
            self.popover = None;
            changed = true;
        }

        let total_blocks = session.syntax().top_level_count();
        let visible = match visible_blocks {
            Some(r) => {
                let start = r.start.min(total_blocks);
                let end = r.end.clamp(start, total_blocks);
                start..end
            }
            None => 0..total_blocks.min(DEFAULT_SPELL_MAX_BLOCKS),
        };
        let key = ScheduleKey {
            doc_id,
            revision: rev,
            level,
            visible: visible.clone(),
            dict_epoch: self.dict_epoch,
        };

        if self.last_schedule.as_ref() != Some(&key) {
            let doc_or_rev_changed =
                self.active_doc_id != Some(doc_id) || self.active_revision != Some(rev);
            if doc_or_rev_changed {
                self.system_diags.clear();
                self.offline_diags.clear();
            }
            self.active_doc_id = Some(doc_id);
            self.active_revision = Some(rev);
            self.last_schedule = Some(key);

            let window = SpellCheckWindow::new(visible);
            let plan = SpellCheckPlan::build(session, &window, options);

            // Layer 1: OS native spellcheck via `rune::spell` on macOS/Windows
            // (zero-cost no-op stub on Linux without MPL-2.0 Hunspell).
            if level.uses_system_spell() {
                self.system_diags =
                    run_system_spell_plan(session, &plan, &self.user_dict, &self.session_ignored);
            } else {
                self.system_diags.clear();
            }

            // Layer 2: Pure-Rust offline English spelling & grammar worker.
            if level.uses_offline_grammar() {
                let mut extra_words = self.session_ignored.clone();
                if let Some(glossary) = options.glossary {
                    for entry in &glossary.entries {
                        if let Some(norm) = UserDictionary::normalize_word(&entry.term) {
                            extra_words.insert(norm);
                        }
                    }
                }
                let req = build_request_from_plan(
                    doc_id_raw(doc_id),
                    session,
                    &plan,
                    self.user_dict.snapshot(),
                    extra_words,
                    true,
                    self.debounce,
                );
                let worker = self.worker.get_or_insert_with(SpellWorker::new);
                if let Some(w) = waker {
                    worker.set_wake(Some(Arc::new(move || w())));
                }
                worker.schedule(req);
            } else {
                if let Some(mut worker) = self.worker.take() {
                    worker.shutdown();
                }
                self.offline_diags.clear();
            }

            changed |= self.rebuild_merged_diagnostics();
        }

        // Drain any completed Layer 2 worker results strictly fenced by `(doc_id, rev)`.
        if let Some(worker) = self.worker.as_mut()
            && let Some(result) = worker.drain_for(doc_id_raw(doc_id), rev.get())
        {
            self.offline_diags = result
                .diagnostics
                .into_iter()
                .filter(|d| !self.is_diag_ignored(d))
                .collect();
            changed |= self.rebuild_merged_diagnostics();
        }

        changed
    }

    fn is_word_ignored(&self, word: &str) -> bool {
        self.user_dict.contains(word)
            || UserDictionary::normalize_word(word)
                .is_some_and(|w| self.session_ignored.contains(&w))
    }

    fn is_diag_ignored(&self, diag: &SpellDiagnostic) -> bool {
        diag.kind == SpellDiagKind::Spelling && self.is_word_ignored(&diag.matched_text)
    }

    fn filter_cached_ignored(&mut self) {
        let user_dict = &self.user_dict;
        let session_ignored = &self.session_ignored;
        let ignored = |d: &SpellDiagnostic| {
            d.kind == SpellDiagKind::Spelling
                && (user_dict.contains(&d.matched_text)
                    || UserDictionary::normalize_word(&d.matched_text)
                        .is_some_and(|w| session_ignored.contains(&w)))
        };
        self.system_diags.retain(|d| !ignored(d));
        self.offline_diags.retain(|d| !ignored(d));
        let _ = self.rebuild_merged_diagnostics();
    }

    fn rebuild_merged_diagnostics(&mut self) -> bool {
        let mut merged: Vec<SpellDiagnostic> =
            Vec::with_capacity(self.offline_diags.len() + self.system_diags.len());
        merged.extend(self.offline_diags.iter().cloned());
        for sys in &self.system_diags {
            let overlaps_offline = merged
                .iter()
                .any(|o| o.range.start < sys.range.end && sys.range.start < o.range.end);
            if !overlaps_offline {
                merged.push(sys.clone());
            }
        }
        merged.sort_by_key(|d| (d.range.start, d.range.end));

        if merged == self.diagnostics {
            return false;
        }
        self.per_block_sig.clear();
        for diag in &merged {
            let entry = self
                .per_block_sig
                .entry(diag.block_index)
                .or_insert(0xcbf2_9ce4_8422_2325);
            *entry ^= (diag.range.start as u64).wrapping_shl(16) ^ (diag.range.end as u64);
            *entry = entry.wrapping_mul(0x0100_0000_01b3);
            *entry ^= u64::from(matches!(diag.kind, SpellDiagKind::Grammar));
            *entry = entry.wrapping_mul(0x0100_0000_01b3);
        }
        self.diagnostics = merged;
        true
    }
}

/// Applies Rune `21b8b99`'s `El::spellcheck` + `El::spellcheck_skip` to an
/// interactive `text_input` element (compiles cleanly with zero MPL-2.0
/// `hunspell` feature).
#[cfg(test)]
#[must_use]
pub(crate) fn apply_input_spellcheck_skip(
    element: El,
    level: SpellCheckLevel,
    skip_ranges: impl IntoIterator<Item = Range<usize>>,
) -> El {
    let enabled = level.uses_system_spell();
    let el = element.spellcheck(enabled);
    if enabled {
        el.spellcheck_skip(skip_ranges)
    } else {
        el
    }
}

/// Layer 1: queries Rune's OS-native spellchecker (`NSSpellChecker` on macOS,
/// `ISpellChecker` on Windows; zero-cost no-op on Linux) strictly over
/// `#503-PR1`'s CST-extracted `checkable_spans`.
fn run_system_spell_plan(
    session: &DocumentSession,
    plan: &SpellCheckPlan,
    user_dict: &UserDictionary,
    session_ignored: &BTreeSet<String>,
) -> Vec<SpellDiagnostic> {
    let text = session.text();
    let mut out = Vec::new();
    for block in &plan.blocks {
        for span in &block.ranges.checkable_spans {
            let buf_range = BufferOffset::new(span.start)..BufferOffset::new(span.end);
            let slice = text.slice(buf_range);
            let misses = rune::spell::misspelled(slice.as_ref(), None);
            for &(rel_start, rel_end) in misses.iter() {
                let Some(word) = slice.get(rel_start..rel_end) else {
                    continue;
                };
                if word.len() < 2
                    || is_ignorable_token(word)
                    || is_code_like_identifier(word)
                    || user_dict.contains(word)
                    || UserDictionary::normalize_word(word)
                        .is_some_and(|w| session_ignored.contains(&w))
                {
                    continue;
                }
                let suggestions = rune::spell::suggest(word);
                let message = match suggestions.first() {
                    Some(best) => {
                        format!("Possible spelling error: \"{word}\". Did you mean \"{best}\"?")
                    }
                    None => format!("Unknown word \"{word}\"."),
                };
                out.push(SpellDiagnostic {
                    block_index: block.ranges.block_index,
                    range: (span.start + rel_start)..(span.start + rel_end),
                    matched_text: word.to_owned(),
                    kind: SpellDiagKind::Spelling,
                    source: SpellDiagSource::System,
                    rule_id: "system_spelling",
                    message,
                    suggestions,
                });
            }
        }
    }
    out
}

/// Applies a spell/grammar QuickFix replacement strictly through `#503-PR1`'s
/// revision-fenced `replace_spell_range_with_options`, producing a
/// `TransactionOrigin::User` + `UndoPolicy::Boundary` edit so `Mod+Z` restores
/// both text and cursor cleanly.
#[allow(clippy::too_many_arguments)]
pub(crate) fn apply_spell_quickfix_replacement(
    session: &mut DocumentSession,
    pane_id: PaneId,
    expected_revision: Revision,
    range: Range<usize>,
    expected_slice: &str,
    replacement: &str,
    options: &SpellRangeOptions<'_>,
    timestamp: Timestamp,
) -> bool {
    let Some(pane) = session.pane(pane_id) else {
        return false;
    };
    if pane.projection().is_read_only() {
        return false;
    }
    let Some(tx) = replace_spell_range_with_options(
        session,
        pane,
        expected_revision,
        range,
        expected_slice,
        replacement,
        options,
    ) else {
        return false;
    };
    session
        .commit(Some(pane_id), &tx, Some(expected_revision), timestamp)
        .is_ok()
}

fn doc_id_raw(id: DocumentId) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut h);
    h.finish()
}
