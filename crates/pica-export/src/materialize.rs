//! Rewriting the `Image` nodes of a Pandoc AST to files a writer can use.
//!
//! `![alt](target)` is an `Image` node; what its target really is (image,
//! audio, video, missing, outside the allowed root) is decided here, during
//! resource materialisation. Two stores put the files somewhere:
//!
//! - [`Store::Temporary`]: task-private copies that disappear with the task,
//!   for single-file output;
//! - [`Store::Portable`]: content-named files in the output's `assets/`
//!   directory, for the portable directory strategy (see [`crate::portable`]).
//!
//! Nothing here parses Markdown: only the AST is rewritten.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pica_markdown::rewrite_html_images;
use pica_media::{Container, MAX_IMAGE_BYTES, MediaKind, decode_raster, probe_bytes};
use pica_workspace::uri::decode_link_component_lossy;
use serde_json::{Map, Value, json};

use crate::budget::Budget;
use crate::error::ExportError;
use crate::media;
use crate::portable::PortableStore;

pub(crate) const GENERATED_PREFIX: &str = ".pica-generated/";

/// Says whether a workspace-relative path (`/`-separated, from the real file)
/// must never be copied, such as a file the site's list hides.
pub(crate) type Deny = std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// What the target writer does with local files.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Embedding {
    /// Source-oriented output: images keep their original paths and nothing is
    /// copied; audio and video become links.
    LinksOnly,
    /// Compiled output without media elements: images are copied into the
    /// task directory; audio and video become links.
    Copies,
    /// HTML-family output: images are copied, audio and video are copied and
    /// referenced from `<audio>` / `<video>` elements.
    Elements,
}

enum Store {
    Temporary {
        asset_root: PathBuf,
        next: usize,
        copied: HashMap<PathBuf, String>,
    },
    Portable(PortableStore),
}

pub(crate) struct Materializer {
    /// The document's directory, canonical: relative targets start here.
    base: PathBuf,
    /// Targets must resolve inside this directory, canonical.
    root: PathBuf,
    /// The directory holding generated (Mermaid) files.
    generated: Option<PathBuf>,
    planned_generated: HashMap<String, Option<String>>,
    store: Store,
    embedding: Embedding,
    /// Local targets that could not be exported, as written.
    skipped: Vec<String>,
    /// Targets that exist but are never copied, as written.
    withheld: Vec<String>,
    /// Paths that are never copied.
    deny: Option<Deny>,
    /// Optional workspace tree allow-list (blocks `.gitignore`d files in site export).
    listed: Option<Arc<HashSet<String>>>,
    /// Polled before every image.
    budget: Budget,
}

pub(crate) fn canonical_workspace_dirs(
    document_dir: &Path,
    resource_root: &Path,
) -> Result<(PathBuf, PathBuf), ExportError> {
    let base = canonical_directory(document_dir, "document directory")?;
    let root = canonical_directory(resource_root, "workspace root")?;
    if !base.starts_with(&root) {
        return Err(ExportError::invalid_argument(
            "the document is not inside the workspace root",
        ));
    }
    Ok((base, root))
}

/// Whether `real` is a dot-file or lies below a dot-directory (such as `.env`,
/// `.git/`, `.pica-cache/`, `.pica-publish/`, `.pica-site.toml`), excluding
/// managed media payload files inside `.pica-assets/` (while still blocking
/// `.pica-assets/ledger.json` and nested dot-files).
pub(crate) fn is_hidden_dot_path(root: &Path, real: &Path) -> bool {
    real.strip_prefix(root).is_ok_and(|relative| {
        let mut parts = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy());
        let Some(first) = parts.next() else {
            return false;
        };
        if first.eq_ignore_ascii_case(pica_workspace::MANAGED_MEDIA_DIR) {
            let rest: Vec<_> = parts.collect();
            return rest.is_empty()
                || (rest.len() == 1 && rest[0].eq_ignore_ascii_case("ledger.json"))
                || rest.iter().any(|part| part.starts_with('.'));
        }
        first.starts_with('.') || parts.any(|part| part.starts_with('.'))
    })
}

fn canonical_directory(path: &Path, what: &str) -> Result<PathBuf, ExportError> {
    let real = path
        .canonicalize()
        .map_err(|error| ExportError::io(format!("resolving the {what}"), error))?;
    if !real.is_dir() {
        return Err(ExportError::invalid_argument(format!(
            "the {what} is not a directory"
        )));
    }
    Ok(real)
}

impl Materializer {
    /// Task-private copies under `asset_root`; targets stay inside
    /// `document_dir`.
    pub(crate) fn temporary(
        document_dir: &Path,
        asset_root: &Path,
        embedding: Embedding,
        budget: Budget,
    ) -> Result<Self, ExportError> {
        Self::temporary_in_workspace(document_dir, document_dir, asset_root, embedding, budget)
    }

    /// Task-private copies under `asset_root`; relative targets start at
    /// `document_dir` and must resolve inside `resource_root`.
    pub(crate) fn temporary_in_workspace(
        document_dir: &Path,
        resource_root: &Path,
        asset_root: &Path,
        embedding: Embedding,
        budget: Budget,
    ) -> Result<Self, ExportError> {
        let (base, root) = canonical_workspace_dirs(document_dir, resource_root)?;
        Ok(Self {
            base,
            root,
            generated: Some(asset_root.to_path_buf()),
            planned_generated: HashMap::new(),
            store: Store::Temporary {
                asset_root: asset_root.to_path_buf(),
                next: 0,
                copied: HashMap::new(),
            },
            embedding,
            skipped: Vec::new(),
            withheld: Vec::new(),
            deny: None,
            listed: None,
            budget,
        })
    }

    /// Content-named files in `store`; targets stay inside `root`, which must
    /// contain `document_dir`. Audio and video become elements when
    /// `elements`, links otherwise.
    pub(crate) fn portable(
        document_dir: &Path,
        root: &Path,
        generated: Option<&Path>,
        store: PortableStore,
        elements: bool,
        budget: Budget,
    ) -> Result<Self, ExportError> {
        let (base, root) = canonical_workspace_dirs(document_dir, root)?;
        Ok(Self {
            base,
            root,
            generated: generated.map(Path::to_path_buf),
            planned_generated: HashMap::new(),
            store: Store::Portable(store),
            embedding: if elements {
                Embedding::Elements
            } else {
                Embedding::Copies
            },
            skipped: Vec::new(),
            withheld: Vec::new(),
            deny: None,
            listed: None,
            budget,
        })
    }

    /// Never copies a file for which `deny` says so; such targets are
    /// reported by [`Materializer::withheld`], not as missing.
    pub(crate) fn deny(mut self, deny: Option<Deny>) -> Self {
        self.deny = deny;
        self
    }

    /// Restricts copied local files (outside managed `.pica-assets/`) to the
    /// workspace's listed tree, preventing `.gitignore`d files from leaking.
    pub(crate) fn listed(mut self, listed: Option<Arc<HashSet<String>>>) -> Self {
        self.listed = listed;
        self
    }

    /// Local targets that were left out, as written in the document.
    pub(crate) fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Existing local targets that were refused because the site hides them,
    /// as written in the document.
    pub(crate) fn withheld(&self) -> &[String] {
        &self.withheld
    }

    /// How many distinct files the portable store wrote.
    pub(crate) fn assets_written(&self) -> usize {
        match &self.store {
            Store::Portable(store) => store.written(),
            Store::Temporary { copied, .. } => copied.len(),
        }
    }

    /// The distinct names already read or planned in the portable store.
    pub(crate) fn asset_names(&self) -> impl Iterator<Item = &str> {
        match &self.store {
            Store::Portable(store) => Some(store.names()),
            Store::Temporary { .. } => None,
        }
        .into_iter()
        .flatten()
    }

    pub(crate) fn plan_generated(&mut self, filename: &str, name: Option<String>) {
        self.planned_generated
            .insert(format!("{GENERATED_PREFIX}{filename}"), name);
    }

    fn generated_url(&mut self, url: &str) -> Result<Option<Option<String>>, ExportError> {
        let Some(file_name) = url.strip_prefix(GENERATED_PREFIX) else {
            return Ok(None);
        };
        // Generated diagram names are strictly flat filenames inside `.pica-generated/`.
        // Reject path separators, traversal segments, and empty names before touching disk.
        if file_name.is_empty()
            || file_name.contains(['/', '\\', '\0'])
            || file_name == "."
            || file_name == ".."
        {
            return Ok(None);
        }
        if let Some(planned) = self.planned_generated.get(url)
            && let Store::Portable(store) = &mut self.store
        {
            return Ok(Some(planned.clone().map(|name| store.record_name(name))));
        }
        let Some(root) = self.generated.as_ref() else {
            return Ok(None);
        };
        let Ok(canonical_root) = root
            .join(GENERATED_PREFIX.trim_end_matches('/'))
            .canonicalize()
        else {
            return Ok(None);
        };
        let Ok(generated) = canonical_root.join(file_name).canonicalize() else {
            return Ok(None);
        };
        if !(generated.starts_with(&canonical_root) && generated.is_file()) {
            return Ok(None);
        }
        if !self.is_portable() {
            return Ok(Some(Some(url.to_owned())));
        }
        Ok(Some(self.place(
            generated,
            Some(MediaKind::Image),
            "mermaid",
        )?))
    }

    /// The canonical file a destination names, when it is a regular, visible
    /// file inside the root.
    fn resolve(&mut self, url: &str) -> Option<PathBuf> {
        let raw_path = url.split(['?', '#']).next().unwrap_or_default();
        if raw_path.is_empty() {
            return None;
        }
        let real = self
            .base
            .join(decode_link_component_lossy(raw_path))
            .canonicalize()
            .ok()?;
        if !(real.starts_with(&self.root) && real.is_file()) {
            return None;
        }
        if is_hidden_dot_path(&self.root, &real) {
            return None;
        }
        if self.denies(&real) {
            self.withheld.push(url.to_owned());
            return None;
        }
        if let Some(listed) = &self.listed
            && let Some(rel) = self.relative_slash(&real)
            && !pica_workspace::is_managed_media_rel(&rel)
            && !listed.contains(&rel)
        {
            return None;
        }
        Some(real)
    }

    fn relative_slash(&self, real: &Path) -> Option<String> {
        let relative = real.strip_prefix(&self.root).ok()?;
        let parts: Vec<String> = relative
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect();
        Some(parts.join("/"))
    }

    /// Whether the deny rule covers `real`, judged by the real file's place in
    /// the workspace, so a link spelled differently cannot get around it.
    fn denies(&self, real: &Path) -> bool {
        let Some(deny) = &self.deny else {
            return false;
        };
        let Some(rel) = self.relative_slash(real) else {
            return false;
        };
        deny(&rel)
    }

    /// Puts `real` where the writer can reach it and returns the path to
    /// write into the output, or `None` when it exceeds its budget.
    fn place(
        &mut self,
        real: PathBuf,
        kind: Option<MediaKind>,
        stem: &str,
    ) -> Result<Option<String>, ExportError> {
        match &mut self.store {
            Store::Portable(store) => store.place(&real, kind),
            Store::Temporary {
                asset_root,
                next,
                copied,
            } => {
                if let Some(existing) = copied.get(&real) {
                    return Ok(Some(existing.clone()));
                }
                let metadata = std::fs::metadata(&real)
                    .map_err(|error| ExportError::io("inspecting a local image", error))?;
                if metadata.len() > MAX_IMAGE_BYTES {
                    return Ok(None);
                }
                let bytes = std::fs::read(&real)
                    .map_err(|error| ExportError::io("reading a local image", error))?;
                if bytes.len() as u64 > MAX_IMAGE_BYTES {
                    return Ok(None);
                }
                let (payload, ext) = if probe_bytes(&bytes)
                    .is_some_and(|probe| probe.container == Container::Bmp)
                    && let Some(png) = transcode_bmp_to_png(&bytes)
                {
                    (png, "png".to_owned())
                } else {
                    (bytes, crate::portable::safe_extension(&real))
                };
                let name = format!("{GENERATED_PREFIX}{stem}-{next}.{ext}");
                *next += 1;
                std::fs::write(asset_root.join(&name), payload)
                    .map_err(|error| ExportError::io("materializing a local image", error))?;
                copied.insert(real, name.clone());
                Ok(Some(name))
            }
        }
    }

    /// Places a generated file that is not an `Image` target (a stylesheet).
    pub(crate) fn place_css(&mut self, css: &str) -> Result<PathBuf, ExportError> {
        let Store::Portable(store) = &mut self.store else {
            return Err(ExportError::invalid_argument(
                "expected a portable asset store",
            ));
        };
        store.place_css("pica-theme.css", css)
    }

    /// Copies the visible file a link points at (a PDF, an archive) into the
    /// store and returns its URL. `None` when the target is missing, outside
    /// the root, hidden (a dot-file or a file below a dot-directory), too
    /// large, or this is not a portable export; the caller reports it.
    pub(crate) fn place_linked_file(&mut self, url: &str) -> Result<Option<String>, ExportError> {
        self.budget.check()?;
        let Some(real) = self.resolve(url) else {
            return Ok(None);
        };
        let hidden = real.strip_prefix(&self.root).is_ok_and(|relative| {
            let rel_str = relative
                .components()
                .map(|part| part.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            !pica_workspace::is_managed_media_rel(&rel_str)
                && relative
                    .components()
                    .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
        });
        if hidden || !self.is_portable() {
            return Ok(None);
        }
        self.place(real, None, "file")
    }

    /// The staged path of the image an HTML `src` names, or `None` when it is
    /// not a regular, non-audio/video file inside the root.
    fn stage_html_image(&mut self, url: &str) -> Result<Option<String>, ExportError> {
        self.budget.check()?;
        let Some(real) = self.resolve(url.trim()) else {
            return Ok(None);
        };
        let kind = media::probe_file(&real);
        if matches!(kind, Some(MediaKind::Audio | MediaKind::Video)) {
            return Ok(None);
        }
        let placed = self.place(real, kind, "image")?;
        if placed.is_none() && self.embedding != Embedding::LinksOnly {
            self.skipped.push(url.to_owned());
        }
        Ok(placed)
    }

    fn is_portable(&self) -> bool {
        matches!(self.store, Store::Portable(_))
    }
}

pub(crate) fn rewrite_images(
    value: &mut Value,
    images: &mut Materializer,
) -> Result<(), ExportError> {
    match value {
        Value::Object(map) => {
            match map.get("t").and_then(Value::as_str) {
                Some("Image") => {
                    *value = lower_image(map, images)?;
                    return Ok(());
                }
                Some("RawBlock" | "RawInline") => {
                    return lower_raw_html(&mut map["c"], images);
                }
                _ => {}
            }
            for child in map.values_mut() {
                rewrite_images(child, images)?;
            }
        }
        Value::Array(items) => {
            for child in items {
                rewrite_images(child, images)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Re-points the `<img>` elements of a raw HTML node at staged copies.
///
/// Sanitised raw HTML may still name a remote URL or any readable path, and an
/// embedding writer would fetch or inline it. Each `src` goes through the same
/// containment and copy as a Markdown image; one that does not resolve to a
/// regular image file inside the root (remote, absolute, `..`, `file:`,
/// missing, oversize) becomes its `alt` text, and `srcset` is dropped. Source
/// output keeps the HTML as written: nothing reads it there.
fn lower_raw_html(content: &mut Value, images: &mut Materializer) -> Result<(), ExportError> {
    if images.embedding == Embedding::LinksOnly || content[0].as_str() != Some("html") {
        return Ok(());
    }
    let Some(html) = content[1].as_str() else {
        return Ok(());
    };
    let mut failure = None;
    let rewritten = rewrite_html_images(html, |url| match images.stage_html_image(url) {
        Ok(staged) => staged,
        Err(error) => {
            failure.get_or_insert(error);
            None
        }
    });
    if let Some(error) = failure {
        return Err(error);
    }
    content[1] = Value::String(rewritten);
    Ok(())
}

/// The node one `Image` becomes, by what its target really contains.
fn lower_image(
    map: &mut Map<String, Value>,
    images: &mut Materializer,
) -> Result<Value, ExportError> {
    images.budget.check()?;
    let content = map.get("c").cloned().unwrap_or(Value::Null);
    let url = content[2][0].as_str().unwrap_or_default().to_owned();
    let title = content[2][1].as_str().unwrap_or_default().to_owned();
    let unchanged = || json!({"t": "Image", "c": content});
    let alt = content[1].clone();
    let span = || json!({"t": "Span", "c": [["", [], []], alt]});
    if url.starts_with(&format!("{GENERATED_PREFIX}mermaid-"))
        && let Some(generated) = images.generated_url(&url)?
    {
        return Ok(match generated {
            Some(placed) => relinked(content, placed),
            None => span(),
        });
    }
    let real = images.resolve(&url);
    let kind = real.as_deref().and_then(media::probe_file);
    if let (Some(real), Some(kind @ (MediaKind::Audio | MediaKind::Video))) = (&real, kind) {
        let copy = images.embedding == Embedding::Elements || images.is_portable();
        let placed = if copy {
            images.place(real.clone(), Some(kind), "media")?
        } else {
            None
        };
        if images.is_portable() && placed.is_none() {
            images.skipped.push(url);
            return Ok(span());
        }
        let target = placed.as_deref().filter(|_| images.is_portable());
        let embedded = placed
            .as_deref()
            .filter(|_| images.embedding == Embedding::Elements);
        return Ok(media::lower(
            kind,
            &alt,
            target.unwrap_or(&url),
            &title,
            embedded,
        ));
    }
    if images.embedding == Embedding::LinksOnly {
        return Ok(unchanged());
    }
    // Everything that is not audio or video is copied as it was before: the
    // sniffer knows few image formats (TIFF, AVIF, HEIC, ICO, ... are not among
    // them) and pandoc decides what it can place.
    let Some(real) = real else {
        images.skipped.push(url);
        return Ok(span());
    };
    match images.place(real, kind, "image")? {
        Some(placed) => Ok(relinked(content, placed)),
        None => {
            images.skipped.push(url);
            Ok(span())
        }
    }
}

/// Decodes a Windows BMP raster into a standard PNG so Typst, EPUB, and Office
/// writers that reject raw `.bmp` files can embed the image cleanly.
fn transcode_bmp_to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let rgba = decode_raster(bytes).ok()?.into_rgba8();
    let (w, h) = rgba.dimensions();
    let size = resvg::tiny_skia::IntSize::from_wh(w, h)?;
    let raw = rgba.into_raw();
    let mut premul = Vec::with_capacity(raw.len());
    for px in raw.as_chunks::<4>().0 {
        let a = u16::from(px[3]);
        let r = ((u16::from(px[0]) * a + 127) / 255) as u8;
        let g = ((u16::from(px[1]) * a + 127) / 255) as u8;
        let b = ((u16::from(px[2]) * a + 127) / 255) as u8;
        premul.extend_from_slice(&[r, g, b, px[3]]);
    }
    let pixmap = resvg::tiny_skia::Pixmap::from_vec(premul, size)?;
    pixmap.encode_png().ok()
}

/// The image `content` pointing at `target`.
fn relinked(mut content: Value, target: String) -> Value {
    content[2][0] = Value::String(target);
    json!({"t": "Image", "c": content})
}
