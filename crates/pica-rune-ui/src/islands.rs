//! Rune-native document islands: 2D GFM tables and standalone local images.
//!
//! An island is a derived, read-only view of a part of the document that the
//! text projection cannot express as plain leaves. Every model here is built
//! from the existing `pica-editor` presentation of the one `pica-markdown`
//! concrete syntax tree (`present_block`, `TableView`, projected `Run`s); this
//! module never parses Markdown, never stores an editable model and never
//! links a second Markdown parser (invariant 3, ADR 0012).
//!
//! # Tables
//!
//! [`document_islands`] turns every `Table` leaf into a [`TableIsland`]:
//! the header and body cell text read from the projected runs with inline
//! markup syntax hidden (the same rule the GPUI grid applies), the GFM column
//! alignments, and the number of display columns (the widest row, so a ragged
//! row keeps its extra cells reachable instead of hiding text that is still
//! in the CST). [`table_element`] paints it as an accessible `table` with
//! `row` / `columnheader` / `cell` roles, row and column counts and indices,
//! separators and per-column text alignment. Tables are modelled for both
//! projections; the host decides whether to paint the grid or the lossless
//! source.
//!
//! # Images
//!
//! A paragraph whose projected runs are exactly one image (plus whitespace)
//! becomes an [`ImageEmbed`]. [`IslandStore`] resolves the destination through
//! the workspace sandbox (`MediaFiles::resolve`: listed file, canonical path,
//! never a link out of the workspace), reads a bounded number of encoded
//! bytes off the UI thread with `rune::task::spawn`, and hands the bytes to
//! Rune's `ImageCache`, which decodes and scales them on its own worker with
//! explicit [`ImageLimits`]. Nothing blocks a paint, and no destination ever
//! causes a network request: remote, scheme or absolute destinations fail
//! with a message instead of being fetched.
//!
//! Every request is tagged with the document revision that asked for it and a
//! monotonic generation. A result that lands after its embed disappeared from
//! the current revision is discarded, an older generation can never replace a
//! newer request, and [`ImageSlot::revision`] tells the host which revision a
//! slot answers. Decoded memory across slots is bounded by
//! [`MAX_DECODED_BYTES`]; slots no current revision wants are evicted first.
//!
//! Images are islands in Live projection only: Raw Source shows the syntax,
//! and an image whose delimiters are revealed by the caret or IME is being
//! edited and stays source. Because the model reads the projected runs, a
//! paragraph holding only an image with empty alt text has no visible run to
//! describe it and is not offered as an island.
//!
//! # Not implemented here
//!
//! Math and Mermaid are reported by [`capabilities`] as
//! [`IslandSupport::Unavailable`]. The pinned `rune` revision exposes no math
//! or Mermaid renderer: their crates are reachable only through `rune-kit`,
//! which this crate does not link. This module therefore never fakes a math
//! or diagram placeholder; the host keeps painting those leaves through the
//! ordinary Markdown projection.

// The public surface awaits host wiring (`mod islands;` in `lib.rs` plus a
// view that consumes `document_islands`); until then some items are only
// reached from this file's tests.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, hash_map::DefaultHasher};
use std::fmt;
use std::fs::File;
use std::hash::{Hash as _, Hasher as _};
use std::io::Read as _;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use pica_buffer::{BufferOffset, Revision, Rope, TextSource};
use pica_editor::{
    ColumnAlignment, DocumentSession, Leaf, LeafKind, PaneState, ProjectionPolicy, Run, RunStyle,
    TableView, ViewportProjection, present_block,
};
use pica_workspace::MediaFiles;
use rune::{
    Align, El, Image, ImageCache, ImageLimits, Pixels, TextStyle, Waker, col, el, row, task, text,
};

use crate::theme::WorkbenchTheme;

/// Largest encoded image file an island will read from disk.
pub(crate) const MAX_ENCODED_BYTES: u64 = 16 * 1024 * 1024;

/// Largest decoded RGBA memory all image slots may retain together. Slots that
/// no current revision wants are evicted before this is exceeded.
pub(crate) const MAX_DECODED_BYTES: usize = 128 * 1024 * 1024;

/// The box, in points, a ready image is fitted into without ever being
/// upscaled beyond one source pixel per point.
pub(crate) const IMAGE_BOX_POINTS: f32 = 560.0;

/// Per-side and total pixel ceiling for preview decodes; the encoded bytes are
/// additionally capped by [`MAX_ENCODED_BYTES`].
const PREVIEW_MAX_SIDE: u32 = 2048;
const PREVIEW_MAX_PIXELS: u64 = 2048 * 2048;
const PREVIEW_MAX_ALLOC: u64 = 64 * 1024 * 1024;

const REMOTE_MESSAGE: &str = "remote, scheme or absolute image destinations are not fetched";
const UNLISTED_MESSAGE: &str = "image is not a listed local file in this workspace";

/// Whether one island kind can be rendered with the pinned Rune public API.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IslandSupport {
    /// The island is implemented by this module.
    Supported,
    /// Rendering cannot fit the pinned Rune public API, with the reason to
    /// report instead of a placeholder.
    Unavailable {
        /// A human-readable explanation, suitable for a status line.
        reason: &'static str,
    },
}

/// What this module can render, including the honest gaps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IslandCapabilities {
    /// 2D GFM tables.
    pub tables: IslandSupport,
    /// Standalone local images.
    pub local_images: IslandSupport,
    /// Typeset math (`$…$`, `$$…$$`).
    pub math: IslandSupport,
    /// Mermaid diagrams.
    pub mermaid: IslandSupport,
}

/// The reason math and Mermaid cannot be rendered at the pinned revision.
pub(crate) const RENDERER_UNAVAILABLE: &str = "the pinned rune revision (7e77045) exports no math or \
     Mermaid renderer; their crates are only reachable through rune-kit, which pica-rune-ui does \
     not link (ADR 0012), so this island is unavailable instead of a placeholder";

/// Reports what is implemented and why math/Mermaid are not.
#[must_use]
pub(crate) fn capabilities() -> IslandCapabilities {
    IslandCapabilities {
        tables: IslandSupport::Supported,
        local_images: IslandSupport::Supported,
        math: IslandSupport::Unavailable {
            reason: RENDERER_UNAVAILABLE,
        },
        mermaid: IslandSupport::Unavailable {
            reason: RENDERER_UNAVAILABLE,
        },
    }
}

/// A 2D view of one `Table` node at one document revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TableIsland {
    /// The session revision this model was read from.
    pub revision: Revision,
    /// The exact source range of the whole table.
    pub range: Range<BufferOffset>,
    /// Header cells, padded to [`Self::columns`].
    pub header: Vec<String>,
    /// Body cells, row by row, each row padded to [`Self::columns`].
    pub body: Vec<Vec<String>>,
    /// Per-column alignment, read from the delimiter row.
    pub alignments: Vec<ColumnAlignment>,
    /// The number of displayed columns: the widest row, never below the
    /// header's cell count.
    pub columns: usize,
}

impl TableIsland {
    /// The number of rendered rows, the header included.
    #[must_use]
    pub(crate) fn rows(&self) -> usize {
        1 + self.body.len()
    }

    /// The alignment of `column`, left-aligned when the delimiter row has no
    /// cell for it.
    #[must_use]
    pub(crate) fn alignment(&self, column: usize) -> ColumnAlignment {
        self.alignments.get(column).copied().unwrap_or_default()
    }
}

/// One standalone image paragraph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImageEmbed {
    /// The session revision that produced this embed.
    pub revision: Revision,
    /// The resolved destination exactly as the CST reports it.
    pub destination: String,
    /// The visible alt text, without folded delimiters.
    pub alt: String,
    /// The source range of the image's paragraph leaf.
    pub range: Range<BufferOffset>,
}

/// The islands of one document at one revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DocumentIslands {
    /// The session revision the models were read from.
    pub revision: Revision,
    /// The projection the runs were read through.
    pub policy: ProjectionPolicy,
    /// Every table in source order.
    pub tables: Vec<TableIsland>,
    /// Every standalone local image in source order.
    pub images: Vec<ImageEmbed>,
}

impl DocumentIslands {
    /// Whether the document has no tables and no image islands.
    #[must_use]
    pub(crate) fn is_empty(&self) -> bool {
        self.tables.is_empty() && self.images.is_empty()
    }
}

/// Builds the table and image islands of `document` through `pane`'s
/// projection, selections and IME marked range.
///
/// Selections and the marked range reveal source exactly as they do in the
/// established editor, so an island the caret has opened reports as source
/// (an image) or keeps its source range reachable (a table).
#[must_use]
pub(crate) fn document_islands(document: &DocumentSession, pane: &PaneState) -> DocumentIslands {
    let policy = pane.projection();
    let revision = document.revision();
    let mut reveal: Vec<Range<BufferOffset>> = pane
        .selections()
        .iter()
        .map(|selection| selection.range())
        .collect();
    reveal.extend(pane.marked_range());
    let projection =
        ViewportProjection::new(document.text(), document.syntax(), policy, &reveal, None);

    let mut tables = Vec::new();
    let mut images = Vec::new();
    for index in 0..document.syntax().top_level_count() {
        let Some(block) = present_block(document.text(), document.syntax(), &projection, index)
        else {
            continue;
        };
        for leaf in &block.leaves {
            match leaf.kind {
                LeafKind::Table => {
                    if let Some(table) = TableView::at(document.syntax(), leaf.content_range.start)
                    {
                        tables.push(table_island(document.text(), &table, leaf, revision));
                    }
                }
                LeafKind::Paragraph => {
                    if let Some((destination, alt)) =
                        standalone_image(document.text(), leaf, policy)
                    {
                        images.push(ImageEmbed {
                            revision,
                            destination,
                            alt,
                            range: leaf.range.clone(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    DocumentIslands {
        revision,
        policy,
        tables,
        images,
    }
}

/// Clips the projected runs of a table leaf to `content` and returns the source
/// text the user would read there, with inline markup syntax hidden: the same
/// rule the GPUI grid applies (hide `SYNTAX` runs, then slice), so `**b**`
/// reads `b`, an escaped pipe loses its backslash, and an image shows its alt
/// text. The runs already encode every fold the projection applies; no
/// Markdown is re-read.
fn projected_text(rope: &Rope, runs: &[Run], content: &Range<BufferOffset>) -> String {
    let mut out = String::new();
    for run in runs {
        if run.style.contains(RunStyle::SYNTAX) {
            continue;
        }
        let start = run.range.start.max(content.start);
        let end = run.range.end.min(content.end);
        if start < end {
            out.push_str(&rope.slice(start..end));
        }
    }
    out
}

fn table_island(rope: &Rope, table: &TableView, leaf: &Leaf, revision: Revision) -> TableIsland {
    let columns = table.display_column_count();
    let cell = |row: usize, column: usize| {
        table
            .cell_range(row, column)
            .map_or_else(String::new, |content| {
                projected_text(rope, &leaf.runs, &content)
            })
    };
    let header = (0..columns).map(|column| cell(0, column)).collect();
    let body = (1..=table.body_row_count())
        .map(|row| (0..columns).map(|column| cell(row, column)).collect())
        .collect();
    TableIsland {
        revision,
        range: table.range(),
        header,
        body,
        alignments: table.alignments().to_vec(),
        columns,
    }
}

/// Detects a paragraph that shows exactly one image and returns its destination
/// and alt text. Runs with revealed syntax mean the image is being edited and
/// must stay source; Raw Source keeps the syntax for every image.
fn standalone_image(
    rope: &Rope,
    leaf: &Leaf,
    policy: ProjectionPolicy,
) -> Option<(String, String)> {
    if policy != ProjectionPolicy::LiveWysiwyg {
        return None;
    }
    let mut destination: Option<String> = None;
    let mut alt = String::new();
    let mut image_runs = 0_usize;
    for run in &leaf.runs {
        let text = rope.slice(run.range.clone());
        if text.trim().is_empty() {
            continue;
        }
        if run.style.contains(RunStyle::SYNTAX) || !run.style.contains(RunStyle::IMAGE) {
            return None;
        }
        let link = run.link.as_ref()?;
        match &destination {
            None => destination = Some(link.destination.clone()),
            Some(seen) if seen != &link.destination => return None,
            Some(_) => {}
        }
        alt.push_str(&text);
        image_runs += 1;
    }
    let destination = destination?;
    (image_runs > 0 && !destination.is_empty()).then_some((destination, alt))
}

/// One scheduled image resolution and decode request.
struct Job {
    key: ImageKey,
    media: MediaFiles,
    generation: u64,
    store: IslandStore,
}

/// Why an image could not be loaded, as a message safe to show.
type Landed = Result<Arc<[u8]>, String>;

/// The async, revision-aware cache of local image previews.
///
/// Clone it freely: every clone shares one state, one Rune `ImageCache` and one
/// waker. The host builds one with the waker it received from
/// `AppSpec::setup`, calls [`Self::sync_images`] while building a document
/// view, and calls [`Self::poll`] once per frame (for example from `poll`),
/// invalidating when it returns `true`.
#[derive(Clone)]
pub(crate) struct IslandStore {
    shared: Arc<Shared>,
}

struct Shared {
    inner: Mutex<Inner>,
    cache: ImageCache,
    waker: Waker,
}

struct Inner {
    slots: BTreeMap<ImageKey, Entry>,
    wanted: BTreeMap<String, Wanted>,
    revisions: BTreeMap<String, Revision>,
    generation: u64,
    clock: u64,
}

struct Wanted {
    revision: Revision,
    keys: BTreeSet<ImageKey>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ImageKey {
    document: String,
    destination: String,
}

struct Entry {
    generation: u64,
    requested_at: Revision,
    alt: String,
    size_pt: f32,
    state: EntryState,
    last_used: u64,
}

enum EntryState {
    Pending,
    Fetched {
        bytes: Arc<[u8]>,
    },
    Decoding {
        image: Image,
    },
    Ready {
        pixels: Pixels,
        size: [u32; 2],
        cost: usize,
    },
    Failed {
        message: String,
    },
}

/// What a view can read about one image at the moment it builds elements.
///
/// `Pixels` is neither `Debug` nor `PartialEq`, so this type implements
/// `Debug` by hand and is compared by its variants' fields, never by value.
#[derive(Clone)]
pub(crate) enum ImageSlot {
    /// Resolution, reading or decoding is still in flight.
    Pending {
        /// The revision that requested it.
        revision: Revision,
    },
    /// Decoded and ready to paint.
    Ready {
        /// The decoded image.
        pixels: Pixels,
        /// Decoded pixel dimensions.
        size: [u32; 2],
        /// The revision that requested it.
        revision: Revision,
    },
    /// Resolution, reading or decoding failed.
    Failed {
        /// A message safe to show.
        message: String,
        /// The revision that requested it.
        revision: Revision,
    },
}

impl fmt::Debug for ImageSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Pending { revision } => f
                .debug_struct("Pending")
                .field("revision", revision)
                .finish(),
            Self::Ready { size, revision, .. } => f
                .debug_struct("Ready")
                .field("size", size)
                .field("revision", revision)
                .finish(),
            Self::Failed { message, revision } => f
                .debug_struct("Failed")
                .field("message", message)
                .field("revision", revision)
                .finish(),
        }
    }
}

impl ImageSlot {
    /// The revision this slot answers.
    #[must_use]
    pub(crate) fn revision(&self) -> Revision {
        match self {
            Self::Pending { revision }
            | Self::Ready { revision, .. }
            | Self::Failed { revision, .. } => *revision,
        }
    }
}

impl IslandStore {
    /// Creates a store whose background results wake the app through `waker`,
    /// the waker `AppSpec::setup` provides.
    #[must_use]
    pub(crate) fn new(waker: Waker) -> Self {
        Self {
            shared: Arc::new(Shared {
                inner: Mutex::new(Inner {
                    slots: BTreeMap::new(),
                    wanted: BTreeMap::new(),
                    revisions: BTreeMap::new(),
                    generation: 0,
                    clock: 0,
                }),
                cache: ImageCache::new(waker.clone()),
                waker,
            }),
        }
    }

    /// Declares the image embeds of `document` at `revision`, starting a
    /// background request for every new destination and dropping slots whose
    /// embed no longer exists at this revision.
    ///
    /// `embeds` must come from [`document_islands`] for the same revision;
    /// entries tagged with another revision are ignored. Failed destinations
    /// are retried once per new revision. Returns `true` when the visible
    /// state changed.
    pub(crate) fn sync_images(
        &self,
        document: &str,
        revision: Revision,
        media: &MediaFiles,
        embeds: &[ImageEmbed],
        size_pt: f32,
    ) -> bool {
        let mut jobs = Vec::new();
        let mut changed = false;
        {
            let mut inner = lock(&self.shared.inner);
            inner.clock = inner.clock.saturating_add(1);
            let clock = inner.clock;
            let revised = inner.revisions.insert(document.to_owned(), revision) != Some(revision);

            let mut alts: BTreeMap<ImageKey, String> = BTreeMap::new();
            for embed in embeds.iter().filter(|embed| embed.revision == revision) {
                let key = ImageKey {
                    document: document.to_owned(),
                    destination: embed.destination.clone(),
                };
                alts.insert(key, embed.alt.clone());
            }
            let keys: BTreeSet<ImageKey> = alts.keys().cloned().collect();

            let before = inner.slots.len();
            inner
                .slots
                .retain(|key, _| key.document != document || keys.contains(key));
            changed |= inner.slots.len() != before;
            inner.wanted.insert(
                document.to_owned(),
                Wanted {
                    revision,
                    keys: keys.clone(),
                },
            );

            for key in keys {
                let alt = alts.remove(&key).unwrap_or_default();
                let retry = revised
                    && matches!(
                        inner.slots.get(&key).map(|entry| &entry.state),
                        Some(EntryState::Failed { .. })
                    );
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.last_used = clock;
                    if !retry {
                        if !alt.is_empty() {
                            entry.alt = alt;
                        }
                        continue;
                    }
                }
                inner.generation = inner.generation.saturating_add(1);
                let generation = inner.generation;
                inner.slots.insert(
                    key.clone(),
                    Entry {
                        generation,
                        requested_at: revision,
                        alt,
                        size_pt,
                        state: EntryState::Pending,
                        last_used: clock,
                    },
                );
                jobs.push(Job {
                    key,
                    media: media.clone(),
                    generation,
                    store: self.clone(),
                });
            }
        }
        for job in jobs {
            changed = true;
            self.spawn(job);
        }
        changed
    }

    fn spawn(&self, job: Job) {
        let on_error = job.store.clone();
        let key = job.key.clone();
        let generation = job.generation;
        let work = move || {
            let outcome = fetch(&job);
            job.store.land(&job.key, job.generation, outcome);
        };
        if task::spawn("pica-island-image".to_owned(), work).is_err() {
            on_error.land(
                &key,
                generation,
                Err("the background image task could not start".to_owned()),
            );
        }
    }

    /// Moves fetched bytes into Rune's bounded decoder and promotes finished
    /// decodes to [`ImageSlot::Ready`]. Call once per frame; returns `true`
    /// when a slot changed.
    pub(crate) fn poll(&self, scale: f32) -> bool {
        let mut changed = false;
        let mut promotions: Vec<(ImageKey, EntryState)> = Vec::new();
        let mut ready: Vec<(u64, ImageKey, usize)> = Vec::new();
        let mut total = 0_usize;
        {
            let mut inner = lock(&self.shared.inner);
            for (key, entry) in &inner.slots {
                match &entry.state {
                    EntryState::Fetched { bytes } => {
                        let image = self.shared.cache.load_scaled_with_limits(
                            bytes.clone(),
                            entry.size_pt,
                            scale,
                            decode_limits(),
                        );
                        promotions.push((key.clone(), EntryState::Decoding { image }));
                    }
                    EntryState::Decoding { image } => {
                        if !image.is_ready() {
                            continue;
                        }
                        if let Some(error) = image.error() {
                            promotions.push((
                                key.clone(),
                                EntryState::Failed {
                                    message: format!("cannot decode image: {error}"),
                                },
                            ));
                        } else if let Some(size) = image.size() {
                            promotions.push((
                                key.clone(),
                                EntryState::Ready {
                                    pixels: image.pixels().clone(),
                                    size,
                                    cost: image.decoded_bytes(),
                                },
                            ));
                        }
                    }
                    EntryState::Ready { cost, .. } => {
                        total = total.saturating_add(*cost);
                        ready.push((entry.last_used, key.clone(), *cost));
                    }
                    EntryState::Pending | EntryState::Failed { .. } => {}
                }
            }
            for (key, state) in promotions {
                if let Some(entry) = inner.slots.get_mut(&key) {
                    entry.state = state;
                }
                changed = true;
            }
            if total > MAX_DECODED_BYTES {
                let wanted: BTreeSet<ImageKey> = inner
                    .wanted
                    .values()
                    .flat_map(|entry| entry.keys.iter().cloned())
                    .collect();
                ready.sort_by_key(|(used, _, _)| *used);
                for (_, key, cost) in ready {
                    if total <= MAX_DECODED_BYTES {
                        break;
                    }
                    if wanted.contains(&key) {
                        continue;
                    }
                    if inner.slots.remove(&key).is_some() {
                        total = total.saturating_sub(cost);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            (self.shared.waker)();
        }
        changed
    }

    /// Returns the slot of one embed, if it exists at the last synced revision.
    #[must_use]
    pub(crate) fn snapshot(&self, document: &str, destination: &str) -> Option<ImageSlot> {
        let key = ImageKey {
            document: document.to_owned(),
            destination: destination.to_owned(),
        };
        let inner = lock(&self.shared.inner);
        let entry = inner.slots.get(&key)?;
        Some(match &entry.state {
            EntryState::Pending | EntryState::Fetched { .. } | EntryState::Decoding { .. } => {
                ImageSlot::Pending {
                    revision: entry.requested_at,
                }
            }
            EntryState::Ready { pixels, size, .. } => ImageSlot::Ready {
                pixels: pixels.clone(),
                size: *size,
                revision: entry.requested_at,
            },
            EntryState::Failed { message } => ImageSlot::Failed {
                message: message.clone(),
                revision: entry.requested_at,
            },
        })
    }

    /// The last revision synced for `document`.
    #[must_use]
    pub(crate) fn revision(&self, document: &str) -> Option<Revision> {
        lock(&self.shared.inner).revisions.get(document).copied()
    }

    /// Whether every slot is ready or failed, so no wake is outstanding. A
    /// document with no images is settled.
    #[must_use]
    pub(crate) fn is_settled(&self) -> bool {
        lock(&self.shared.inner).slots.values().all(|entry| {
            matches!(
                entry.state,
                EntryState::Ready { .. } | EntryState::Failed { .. }
            )
        })
    }

    /// Stores one background outcome. Ignored when the generation is stale or
    /// the embed was dropped at the current revision.
    fn land(&self, key: &ImageKey, generation: u64, outcome: Landed) {
        let mut inner = lock(&self.shared.inner);
        if !inner
            .slots
            .get(key)
            .is_some_and(|entry| entry.generation == generation)
        {
            return;
        }
        let wanted = inner
            .wanted
            .get(&key.document)
            .is_some_and(|wanted| wanted.keys.contains(key));
        if !wanted {
            inner.slots.remove(key);
            drop(inner);
            (self.shared.waker)();
            return;
        }
        let state = match outcome {
            Ok(bytes) => EntryState::Fetched { bytes },
            Err(message) => EntryState::Failed { message },
        };
        if let Some(entry) = inner.slots.get_mut(key) {
            entry.state = state;
        }
        drop(inner);
        (self.shared.waker)();
    }

    #[cfg(test)]
    fn insert_pending_for_test(&self, key: ImageKey, generation: u64) {
        let mut inner = lock(&self.shared.inner);
        let clock = inner.clock;
        inner
            .wanted
            .entry(key.document.clone())
            .or_insert_with(|| Wanted {
                revision: Revision::new(0),
                keys: BTreeSet::new(),
            })
            .keys
            .insert(key.clone());
        inner.slots.insert(
            key,
            Entry {
                generation,
                requested_at: Revision::new(0),
                alt: String::new(),
                size_pt: IMAGE_BOX_POINTS,
                state: EntryState::Pending,
                last_used: clock,
            },
        );
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The image limits every island decode uses: preview-sized, first animation
/// frame only, clamped by Rune to its own 8192 px / 256 MiB ceiling.
fn decode_limits() -> ImageLimits {
    ImageLimits::new()
        .with_max_side(PREVIEW_MAX_SIDE)
        .with_max_pixels(PREVIEW_MAX_PIXELS)
        .with_max_alloc(PREVIEW_MAX_ALLOC)
        .with_first_frame_only(true)
}

/// Resolves and reads the image bytes off the UI thread.
fn fetch(job: &Job) -> Landed {
    let Some(relative) = local_destination(&job.key.destination) else {
        return Err(REMOTE_MESSAGE.to_owned());
    };
    let Some(path) = job.media.resolve(relative) else {
        return Err(UNLISTED_MESSAGE.to_owned());
    };
    read_bounded(&path)
}

/// Rejects destinations that must not become file reads: URLs, schemes,
/// absolute paths, backslashes and NUL bytes. Query and fragment are URL
/// concerns, not part of the file name.
fn local_destination(destination: &str) -> Option<&str> {
    let path = destination.split(['#', '?']).next().unwrap_or(destination);
    if path.is_empty() || path.starts_with('/') || destination.contains(['\\', '\0']) {
        return None;
    }
    let head = path.split('/').next().unwrap_or(path);
    if head.contains(':') {
        return None;
    }
    Some(path)
}

fn read_bounded(path: &Path) -> Landed {
    let file = File::open(path).map_err(|error| format!("cannot open image: {error}"))?;
    let metadata = file
        .metadata()
        .map_err(|error| format!("cannot read image metadata: {error}"))?;
    if !metadata.is_file() {
        return Err("image is not a regular file".to_owned());
    }
    if metadata.len() > MAX_ENCODED_BYTES {
        return Err(format!(
            "image exceeds the {MAX_ENCODED_BYTES}-byte encoded limit"
        ));
    }
    let mut bytes = Vec::with_capacity(metadata.len().min(MAX_ENCODED_BYTES) as usize);
    file.take(MAX_ENCODED_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| format!("cannot read image: {error}"))?;
    if bytes.len() as u64 > MAX_ENCODED_BYTES {
        return Err(format!(
            "image exceeds the {MAX_ENCODED_BYTES}-byte encoded limit"
        ));
    }
    Ok(bytes.into())
}

/// A stable element key for one table at one revision.
#[must_use]
pub(crate) fn table_key(island: &TableIsland) -> String {
    format!(
        "island-table-r{}-{}",
        island.revision.get(),
        island.range.start.get()
    )
}

/// A stable element key for one image embed of `document`.
#[must_use]
pub(crate) fn image_key(document: &str, destination: &str) -> String {
    let mut hasher = DefaultHasher::new();
    document.hash(&mut hasher);
    destination.hash(&mut hasher);
    format!("island-image-{:016x}", hasher.finish())
}

/// Paints one [`TableIsland`] as an accessible 2D table.
///
/// The table exposes `row_count` / `column_count`; every row carries its
/// 1-based `row_index`; header cells are `columnheader`s and body cells are
/// `cell`s with their column index and a label holding the cell text. Column
/// alignment follows the GFM delimiter row. Cells wrap; the columns share the
/// available width equally.
#[must_use]
pub(crate) fn table_element(island: &TableIsland, theme: WorkbenchTheme) -> El {
    let columns = island.columns.max(1);
    let rows = island.rows();
    let key = table_key(island);
    let mut table = col()
        .key(key.clone())
        .role("table")
        .label(format!("Table: {rows} rows, {columns} columns"))
        .row_count(rows)
        .column_count(columns)
        .w_full()
        .border(1.0, theme.rule)
        .radius(4.0);

    let header_font = TextStyle::new(13.0, 620.0).lh(19.0).mono();
    let body_font = TextStyle::new(13.0, 450.0).lh(19.0).mono();
    let header = (0..columns).fold(
        row()
            .key(format!("{key}-row-0"))
            .role("row")
            .row_index(1)
            .w_full()
            .equal_columns(columns)
            .fill(theme.hover)
            .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule),
        |row, column| {
            row.child(cell_element(
                column,
                true,
                island.header.get(column).map_or("", String::as_str),
                align_of(island.alignment(column)),
                header_font,
                theme,
            ))
        },
    );
    table = table.child(header);
    for (index, cells) in island.body.iter().enumerate() {
        let body_row = (0..columns).fold(
            row()
                .key(format!("{key}-row-{}", index + 1))
                .role("row")
                .row_index(index + 2)
                .w_full()
                .equal_columns(columns)
                .border_sides([0.0, 0.0, 1.0, 0.0], theme.rule),
            |row, column| {
                row.child(cell_element(
                    column,
                    false,
                    cells.get(column).map_or("", String::as_str),
                    align_of(island.alignment(column)),
                    body_font,
                    theme,
                ))
            },
        );
        table = table.child(body_row);
    }
    table
}

fn align_of(alignment: ColumnAlignment) -> Align {
    match alignment {
        ColumnAlignment::None | ColumnAlignment::Left => Align::Start,
        ColumnAlignment::Center => Align::Center,
        ColumnAlignment::Right => Align::End,
    }
}

fn cell_element(
    column: usize,
    header: bool,
    value: &str,
    align: Align,
    font: TextStyle,
    theme: WorkbenchTheme,
) -> El {
    let label = if value.is_empty() {
        format!("Empty cell, column {}", column + 1)
    } else {
        value.to_owned()
    };
    let mut cell = col()
        .role(if header { "columnheader" } else { "cell" })
        .column_index(column + 1)
        .label(label)
        .min_w(0.0)
        .min_h(19.0)
        .px(8.0)
        .py(5.0);
    if !value.is_empty() {
        cell = cell.child(
            text(value)
                .font(font)
                .color(theme.ink)
                .align(align)
                .wrap()
                .a11y_hidden(),
        );
    }
    cell
}

/// Paints one image embed from its current slot.
///
/// A ready image is fitted into [`IMAGE_BOX_POINTS`] at its intrinsic aspect
/// ratio, one source pixel per point, never upscaled. Pending and failed slots
/// paint a labelled, non-interactive frame instead of a fake image. The
/// destination is available as help text; nothing is fetched.
#[must_use]
pub(crate) fn image_element(
    document: &str,
    embed: &ImageEmbed,
    slot: Option<&ImageSlot>,
    theme: WorkbenchTheme,
) -> El {
    let key = image_key(document, &embed.destination);
    let name = if embed.alt.is_empty() {
        embed.destination.clone()
    } else {
        embed.alt.clone()
    };
    match slot {
        Some(ImageSlot::Ready { pixels, size, .. }) => {
            let (width, height) = display_size(*size);
            row().w_full().justify_center().child(
                el().key(key)
                    .role("img")
                    .label(format!("Image: {name}"))
                    .help(embed.destination.clone())
                    .w(width)
                    .h(height)
                    .radius(4.0)
                    .pixels(pixels),
            )
        }
        Some(ImageSlot::Failed { message, .. }) => col()
            .key(key)
            .role("img")
            .label(format!("Image unavailable: {name}"))
            .help(message.clone())
            .w_full()
            .min_h(48.0)
            .px(10.0)
            .py(8.0)
            .gap(2.0)
            .fill(theme.hover)
            .radius(4.0)
            .child(
                text(format!("Image unavailable: {name}"))
                    .font(theme.detail)
                    .color(theme.error)
                    .a11y_hidden(),
            )
            .child(
                text(message.clone())
                    .font(theme.detail)
                    .color(theme.muted)
                    .wrap()
                    .a11y_hidden(),
            ),
        _ => col()
            .key(key)
            .role("img")
            .label(format!("Loading image: {name}"))
            .busy(true)
            .w_full()
            .min_h(48.0)
            .center()
            .fill(theme.hover)
            .radius(4.0)
            .child(
                text(format!("Loading {name}…"))
                    .font(theme.detail)
                    .color(theme.muted)
                    .a11y_hidden(),
            ),
    }
}

/// Fits `size` into the image box at its aspect ratio without upscaling.
fn display_size(size: [u32; 2]) -> (f32, f32) {
    let width = size[0] as f32;
    let height = size[1] as f32;
    if width <= 0.0 || height <= 0.0 {
        return (IMAGE_BOX_POINTS, IMAGE_BOX_POINTS * 0.5625);
    }
    let scale = (IMAGE_BOX_POINTS / width)
        .min(IMAGE_BOX_POINTS / height)
        .min(1.0);
    (width * scale, height * scale)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use std::fs;
    use std::thread;
    use std::time::{Duration, Instant};

    use pica_buffer::BufferMetadata;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};
    use rune::{Cx, Env, Runtime};
    use tempfile::TempDir;

    use super::*;

    /// A valid 1×1 transparent PNG.
    const PNG_1X1: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0x63, 0xfc,
        0xcf, 0xc0, 0x50, 0x0f, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xa9, 0x8c, 0x21, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];

    fn session(source: &str) -> (DocumentSession, pica_editor::PaneId) {
        let mut document = DocumentSession::new(
            Rope::from(source),
            BufferMetadata::default(),
            WorkspaceConfig::default().dialect,
        );
        let pane = document.attach_pane();
        (document, pane)
    }

    /// A session whose caret sits at the document end, so no fold is
    /// revealed by the initial caret at offset 0.
    fn session_at_end(source: &str) -> (DocumentSession, pica_editor::PaneId) {
        let (mut document, pane) = session(source);
        document
            .pane_mut(pane)
            .unwrap()
            .set_selections(pica_buffer::SelectionSet::single(
                pica_buffer::Selection::caret(BufferOffset::new(source.len())),
            ));
        (document, pane)
    }

    fn islands_of(document: &DocumentSession, pane: pica_editor::PaneId) -> DocumentIslands {
        document_islands(document, document.pane(pane).expect("attached pane"))
    }

    fn workspace(images: &[(&str, &[u8])]) -> (TempDir, WorkspaceSession, MediaFiles) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("workspace");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("note.md"), "# note\n").unwrap();
        for (name, bytes) in images {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        let session = WorkspaceSession::open(&root, WorkspaceConfig::default()).unwrap();
        let note = session.resolve("note.md").unwrap();
        let media = session.media_files(&note);
        (temp, session, media)
    }

    fn waker() -> Waker {
        Arc::new(|| {})
    }

    fn settle(store: &IslandStore) {
        let start = Instant::now();
        while !store.is_settled() {
            store.poll(1.0);
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "image decode did not settle"
            );
            thread::sleep(Duration::from_millis(5));
        }
        store.poll(1.0);
    }

    #[test]
    fn table_model_reads_exact_cells_alignment_and_ragged_rows() {
        let source =
            "| 名称 🙂 | 价格 |\r\n| :--- | ---: |\r\n| 苹果 | 3 |\r\n| 香蕉 `x\\|y` | 5 | 6 |\r\n";
        let (document, pane) = session_at_end(source);
        let islands = islands_of(&document, pane);

        assert_eq!(islands.revision, document.revision());
        assert_eq!(islands.tables.len(), 1);
        assert!(islands.images.is_empty());
        let table = &islands.tables[0];
        assert_eq!(table.revision, document.revision());
        assert_eq!(
            table.range,
            BufferOffset::new(0)..BufferOffset::new(source.len())
        );
        assert_eq!(table.columns, 3, "the widest row decides the shown columns");
        assert_eq!(table.header, ["名称 🙂", "价格", ""]);
        assert_eq!(table.body.len(), 2);
        assert_eq!(table.body[0][0], "苹果");
        assert_eq!(table.body[0][1], "3");
        assert_eq!(table.body[0][2], "");
        // Inside a code span the backslash is literal (GFM: no escapes in
        // code spans), but the pipe still stayed in the cell.
        assert_eq!(table.body[1][0], "香蕉 x\\|y");
        assert_eq!(table.body[1][1], "5");
        assert_eq!(table.body[1][2], "6");
        assert_eq!(
            table.alignments,
            [ColumnAlignment::Left, ColumnAlignment::Right]
        );
        assert_eq!(table.alignment(0), ColumnAlignment::Left);
        assert_eq!(table.alignment(2), ColumnAlignment::None);
        assert_eq!(table.rows(), 3);
    }

    #[test]
    fn a_plain_escaped_pipe_loses_its_backslash_and_inline_markup_is_hidden() {
        let source = "| a\\|b | **粗** | *it* |\n|---|---|---|\n| [l](u) | ![alt](p.png) | `c` |\n";
        let (document, pane) = session_at_end(source);
        let islands = islands_of(&document, pane);
        let table = &islands.tables[0];
        // The escape backslash is folded; the pipe itself is content.
        assert_eq!(table.header, ["a|b", "粗", "it"]);
        // Links show their text, images their alt text, code spans their code.
        assert_eq!(table.body[0], ["l", "alt", "c"]);
    }

    #[test]
    fn table_inside_a_quote_keeps_its_cells_and_source_ranges() {
        let source = "> | q | r |\n> | --- | --- |\n> | 1 | 2 |\n";
        let (document, pane) = session_at_end(source);
        let islands = islands_of(&document, pane);

        assert_eq!(islands.tables.len(), 1);
        let table = &islands.tables[0];
        assert_eq!(table.header, ["q", "r"]);
        assert_eq!(table.body, vec![vec!["1".to_owned(), "2".to_owned()]]);
        assert_eq!(table.range.end, BufferOffset::new(source.len()));
        assert!(
            table.range.start > BufferOffset::ZERO,
            "the table starts after the quote marker"
        );
    }

    #[test]
    fn raw_source_keeps_tables_but_never_turns_images_into_islands() {
        let source = "![猫 🙂](images/cat.png)\n";
        let (mut document, pane) = session_at_end(source);
        document
            .pane_mut(pane)
            .unwrap()
            .set_projection(ProjectionPolicy::RawSource);
        let islands = islands_of(&document, pane);
        assert_eq!(islands.policy, ProjectionPolicy::RawSource);
        assert!(islands.images.is_empty());
    }

    #[test]
    fn standalone_image_is_detected_with_alt_text_and_source_ranges() {
        let source = "![猫 🙂](images/cat.png)\r\n";
        let (document, pane) = session_at_end(source);
        let islands = islands_of(&document, pane);

        assert_eq!(islands.images.len(), 1);
        let embed = &islands.images[0];
        assert_eq!(embed.revision, document.revision());
        assert_eq!(embed.destination, "images/cat.png");
        assert_eq!(embed.alt, "猫 🙂");
        assert_eq!(
            embed.range,
            BufferOffset::new(0)..BufferOffset::new(source.len())
        );
    }

    #[test]
    fn inline_images_and_revealed_images_stay_source() {
        let source = "before ![猫](images/cat.png) after\n\n![犬](images/dog.png)\n";
        let (mut document, pane) = session_at_end(source);
        let plain = islands_of(&document, pane);
        assert_eq!(plain.images.len(), 1);
        assert_eq!(plain.images[0].alt, "犬");

        let inside = BufferOffset::new(source.find("犬").unwrap());
        document
            .pane_mut(pane)
            .unwrap()
            .set_selections(pica_buffer::SelectionSet::single(
                pica_buffer::Selection::caret(inside),
            ));
        let revealed = islands_of(&document, pane);
        assert!(
            revealed.images.is_empty(),
            "a revealed image must keep its source projection"
        );
    }

    #[test]
    fn image_slot_decodes_a_bounded_local_preview_off_the_ui_thread() {
        let (_temp, _session, media) = workspace(&[("images/cat.png", PNG_1X1)]);
        let (document, pane) = session_at_end("![猫 🙂](images/cat.png)\n");
        let islands = islands_of(&document, pane);
        assert_eq!(islands.images.len(), 1);

        let store = IslandStore::new(waker());
        assert!(store.sync_images(
            "note.md",
            islands.revision,
            &media,
            &islands.images,
            IMAGE_BOX_POINTS
        ));
        settle(&store);

        let slot = store
            .snapshot("note.md", "images/cat.png")
            .expect("slot after settling");
        match slot {
            ImageSlot::Ready { size, revision, .. } => {
                assert_eq!(size, [1, 1]);
                assert_eq!(revision, islands.revision);
            }
            other => panic!("expected a ready image, got {other:?}"),
        }
        assert_eq!(store.revision("note.md"), Some(islands.revision));
        assert!(store.snapshot("other.md", "images/cat.png").is_none());
    }

    #[test]
    fn remote_absolute_and_missing_images_fail_without_network_access() {
        let (_temp, _session, media) = workspace(&[]);
        let source = "![远程](https://example.com/cat.png)\n\n![绝对](/cat.png)\n\n![缺失](images/missing.png)\n";
        let (document, pane) = session_at_end(source);
        let islands = islands_of(&document, pane);
        assert_eq!(islands.images.len(), 3);

        let store = IslandStore::new(waker());
        store.sync_images(
            "note.md",
            islands.revision,
            &media,
            &islands.images,
            IMAGE_BOX_POINTS,
        );
        settle(&store);

        let remote = store.snapshot("note.md", "https://example.com/cat.png");
        assert!(matches!(
            remote,
            Some(ImageSlot::Failed { ref message, .. }) if message == REMOTE_MESSAGE
        ));
        let absolute = store.snapshot("note.md", "/cat.png");
        assert!(matches!(
            absolute,
            Some(ImageSlot::Failed { ref message, .. }) if message == REMOTE_MESSAGE
        ));
        let missing = store.snapshot("note.md", "images/missing.png");
        assert!(matches!(
            missing,
            Some(ImageSlot::Failed { ref message, .. }) if message == UNLISTED_MESSAGE
        ));
    }

    #[test]
    fn a_stale_generation_or_a_removed_embed_never_resurrects_a_late_result() {
        let (_temp, _session, media) = workspace(&[]);
        let store = IslandStore::new(waker());
        assert!(!store.sync_images("note.md", Revision::new(1), &media, &[], IMAGE_BOX_POINTS,));
        let key = ImageKey {
            document: "note.md".to_owned(),
            destination: "images/x.png".to_owned(),
        };
        store.insert_pending_for_test(key.clone(), 7);

        store.land(&key, 6, Err("stale generation".to_owned()));
        assert!(matches!(
            store.snapshot("note.md", "images/x.png"),
            Some(ImageSlot::Pending { .. })
        ));

        store.land(&key, 7, Ok(Arc::from(PNG_1X1)));
        assert!(
            matches!(
                store.snapshot("note.md", "images/x.png"),
                Some(ImageSlot::Pending { .. })
            ),
            "landing schedules decoding; it is not ready before poll"
        );

        store.sync_images("note.md", Revision::new(2), &media, &[], IMAGE_BOX_POINTS);
        assert!(store.snapshot("note.md", "images/x.png").is_none());
        store.land(&key, 7, Err("late result".to_owned()));
        assert!(
            store.snapshot("note.md", "images/x.png").is_none(),
            "a result for a removed embed must not come back"
        );
    }

    #[test]
    fn capabilities_report_math_and_mermaid_as_unavailable() {
        let capabilities = capabilities();
        assert_eq!(capabilities.tables, IslandSupport::Supported);
        assert_eq!(capabilities.local_images, IslandSupport::Supported);
        for unsupported in [capabilities.math, capabilities.mermaid] {
            match unsupported {
                IslandSupport::Unavailable { reason } => {
                    assert!(reason.contains("rune"), "reason names the pin: {reason}");
                    assert!(
                        reason.contains("unavailable"),
                        "reason says the island is unavailable: {reason}"
                    );
                }
                IslandSupport::Supported => panic!("math and Mermaid are not implemented here"),
            }
        }
    }

    fn table_view(state: &TableIsland, _cx: &mut Cx<TableIsland>) -> El {
        table_element(state, WorkbenchTheme::new(false))
    }

    #[test]
    fn table_element_exposes_an_accessible_2d_table() {
        let source = "| 名称 | 价格 |\n| :---: | ---: |\n| 苹果 | 3 |\n| 香蕉 | 5 |\n";
        let (document, pane) = session_at_end(source);
        let islands = islands_of(&document, pane);
        let island = islands.tables[0].clone();

        let mut runtime = Runtime::new(island, table_view, (900.0, 600.0), Env::new(false, 1.0));
        runtime.frame(0.0);
        let elements = runtime.elements();

        let table = elements
            .iter()
            .find(|element| element.role == "table")
            .expect("a table element");
        assert_eq!(
            table.label.as_deref(),
            Some("Table: 3 rows, 2 columns"),
            "row and column counts are announced"
        );
        assert_eq!(
            elements
                .iter()
                .filter(|element| element.role == "row")
                .count(),
            3
        );
        assert_eq!(
            elements
                .iter()
                .filter(|element| element.role == "columnheader")
                .count(),
            2
        );
        assert_eq!(
            elements
                .iter()
                .filter(|element| element.role == "cell")
                .count(),
            4
        );
        for label in ["名称", "价格", "苹果", "3", "香蕉", "5"] {
            assert!(
                elements
                    .iter()
                    .any(|element| element.label.as_deref() == Some(label)),
                "cell {label:?} must be an accessible label"
            );
        }
    }

    struct ImageState {
        embed: ImageEmbed,
        slot: Option<ImageSlot>,
    }

    fn image_view(state: &ImageState, _cx: &mut Cx<ImageState>) -> El {
        image_element(
            "note.md",
            &state.embed,
            state.slot.as_ref(),
            WorkbenchTheme::new(false),
        )
    }

    fn embed(destination: &str, alt: &str) -> ImageEmbed {
        ImageEmbed {
            revision: Revision::new(1),
            destination: destination.to_owned(),
            alt: alt.to_owned(),
            range: BufferOffset::new(0)..BufferOffset::new(1),
        }
    }

    #[test]
    fn pending_and_failed_images_are_labelled_frames_not_fake_images() {
        for (slot, expected) in [
            (None, "Loading image: 猫"),
            (
                Some(ImageSlot::Failed {
                    message: "gone".to_owned(),
                    revision: Revision::new(1),
                }),
                "Image unavailable: 猫",
            ),
        ] {
            let state = ImageState {
                embed: embed("images/cat.png", "猫"),
                slot,
            };
            let mut runtime = Runtime::new(state, image_view, (600.0, 400.0), Env::new(false, 1.0));
            runtime.frame(0.0);
            let elements = runtime.elements();
            let image = elements
                .iter()
                .find(|element| element.role == "img")
                .expect("an image element");
            assert_eq!(image.label.as_deref(), Some(expected));
        }
    }

    #[test]
    fn display_size_never_upscales_and_preserves_the_aspect_ratio() {
        let close =
            |(a, b): (f32, f32), (x, y): (f32, f32)| (a - x).abs() < 0.01 && (b - y).abs() < 0.01;
        assert!(close(display_size([1, 1]), (1.0, 1.0)));
        assert!(close(
            display_size([4000, 2000]),
            (IMAGE_BOX_POINTS, IMAGE_BOX_POINTS / 2.0)
        ));
        assert!(close(
            display_size([100, 800]),
            (IMAGE_BOX_POINTS / 8.0, IMAGE_BOX_POINTS)
        ));
        assert!(close(
            display_size([0, 0]),
            (IMAGE_BOX_POINTS, IMAGE_BOX_POINTS * 0.5625)
        ));
    }

    #[test]
    fn local_destinations_strip_query_fragments_and_reject_remote_or_absolute() {
        assert_eq!(
            local_destination("images/cat.png#top"),
            Some("images/cat.png")
        );
        assert_eq!(
            local_destination("images/cat.png?raw=1"),
            Some("images/cat.png")
        );
        assert_eq!(local_destination("https://example.com/a.png"), None);
        assert_eq!(local_destination("data:image/png;base64,xx"), None);
        assert_eq!(local_destination("/abs.png"), None);
        assert_eq!(local_destination("../outside.png"), Some("../outside.png"));
        assert_eq!(local_destination("a\\b.png"), None);
        assert_eq!(local_destination(""), None);
    }
}
