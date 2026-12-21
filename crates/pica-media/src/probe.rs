//! Content probing for embedded media (see `docs/architecture.zh-CN.md` §6).
//!
//! What a `![alt](path)` embed becomes is decided by the bytes of the target,
//! never by its extension or a declared MIME type. Probing reads only a bounded
//! prefix of the file (plus box headers of an ISO BMFF container) and never
//! decodes anything: it is container sniffing, so "recognised" does not mean
//! "playable" — that is the playback backend's call.

use std::io::{self, Read, Seek, SeekFrom};

/// The most bytes read from the start of a file when sniffing.
const HEAD_BYTES: usize = 64 * 1024;
/// The largest `moov` box that is read to find the tracks of an ISO BMFF file.
const MAX_MOOV_BYTES: u64 = 4 * 1024 * 1024;
/// How many top-level boxes are walked before giving up on finding `moov`.
const MAX_TOP_LEVEL_BOXES: usize = 64;
/// How deep nested boxes are followed inside `moov`.
const MAX_BOX_DEPTH: usize = 8;

/// What kind of embed a file's content makes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MediaKind {
    /// A still image.
    Image,
    /// Audio only.
    Audio,
    /// Video, possibly with audio.
    Video,
}

/// The container format recognised from a file's bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Container {
    /// PNG.
    Png,
    /// JPEG.
    Jpeg,
    /// GIF.
    Gif,
    /// WebP.
    WebP,
    /// Windows bitmap.
    Bmp,
    /// SVG text.
    Svg,
    /// RIFF WAVE.
    Wav,
    /// MPEG audio (MP3 and its siblings).
    MpegAudio,
    /// ADTS AAC.
    Aac,
    /// FLAC.
    Flac,
    /// AIFF / AIFC.
    Aiff,
    /// Core Audio Format.
    Caf,
    /// Ogg.
    Ogg,
    /// ISO BMFF: MP4, M4A, M4V and QuickTime.
    IsoBmff,
    /// Matroska and WebM.
    Matroska,
}

/// What probing found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaProbe {
    /// Image, audio or video.
    pub kind: MediaKind,
    /// The recognised container.
    pub container: Container,
    /// Codec hints read from the container (sample-entry fourccs, Ogg stream
    /// names, the Matroska doctype); empty when the container has none.
    pub codecs: Vec<String>,
    /// Pixel dimensions of a still raster when present in the bounded header.
    /// Animation and unknown dimensions use the original decoder.
    pub raster_size: Option<[u32; 2]>,
}

impl MediaProbe {
    fn new(kind: MediaKind, container: Container) -> Self {
        Self {
            kind,
            container,
            codecs: Vec::new(),
            raster_size: None,
        }
    }

    fn with_codec(mut self, codec: &str) -> Self {
        self.codecs.push(codec.to_owned());
        self
    }
}

/// Probes the start of a file. `None` means the content is not a recognised
/// image, audio or video container.
///
/// # Errors
///
/// Returns the I/O error of the reader.
pub fn probe_reader<R: Read + Seek>(reader: &mut R) -> io::Result<Option<MediaProbe>> {
    let mut head = Vec::new();
    reader
        .by_ref()
        .take(HEAD_BYTES as u64)
        .read_to_end(&mut head)?;
    match sniff_head(&head) {
        Sniff::Found(mut probe) => {
            if matches!(
                probe.container,
                Container::Png
                    | Container::Jpeg
                    | Container::Bmp
                    | Container::Gif
                    | Container::WebP
            ) && let Ok(size) = imagesize::blob_size(&head)
                && let (Ok(w), Ok(h)) = (u32::try_from(size.width), u32::try_from(size.height))
                && w > 0
                && h > 0
            {
                probe.raster_size = Some([w, h]);
            } else if probe.container == Container::Svg {
                probe.raster_size = parse_svg_dimensions(&head);
            }
            Ok(Some(probe))
        }
        Sniff::IsoBmff => probe_iso_bmff(reader),
        Sniff::Unknown => Ok(None),
    }
}

/// Reads only the bounded file header (`<= 64 KiB`) of `path` to discover natural
/// pixel dimensions `[width, height]` without decoding full image pixels.
#[must_use]
pub fn probe_image_dimensions_file(path: &std::path::Path) -> Option<[u32; 2]> {
    let mut file = std::fs::File::open(path).ok()?;
    let probe = probe_reader(&mut file).ok()??;
    (probe.kind == MediaKind::Image)
        .then_some(probe.raster_size)
        .flatten()
}

/// [`probe_reader`] over bytes already in memory.
#[must_use]
pub fn probe_bytes(bytes: &[u8]) -> Option<MediaProbe> {
    // A cursor over memory cannot fail.
    probe_reader(&mut io::Cursor::new(bytes)).ok().flatten()
}

enum Sniff {
    Found(MediaProbe),
    IsoBmff,
    Unknown,
}

fn sniff_head(head: &[u8]) -> Sniff {
    use Container as C;
    use MediaKind::{Audio, Image, Video};
    let found = |kind, container| Sniff::Found(MediaProbe::new(kind, container));
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return found(Image, C::Png);
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return found(Image, C::Jpeg);
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return found(Image, C::Gif);
    }
    if head.starts_with(b"RIFF") && head.len() >= 12 {
        match &head[8..12] {
            b"WEBP" => return found(Image, C::WebP),
            b"WAVE" => return found(Audio, C::Wav),
            _ => {}
        }
    }
    if is_bmp(head) {
        return found(Image, C::Bmp);
    }
    if head.starts_with(b"fLaC") {
        return found(Audio, C::Flac);
    }
    if head.starts_with(b"FORM") && matches!(head.get(8..12), Some(b"AIFF" | b"AIFC")) {
        return found(Audio, C::Aiff);
    }
    if head.starts_with(b"caff") {
        return found(Audio, C::Caf);
    }
    if head.starts_with(b"OggS") {
        return sniff_ogg(head);
    }
    if head.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        let doctype = if contains(&head[..head.len().min(64)], b"webm") {
            "webm"
        } else {
            "matroska"
        };
        return Sniff::Found(MediaProbe::new(Video, C::Matroska).with_codec(doctype));
    }
    if head.get(4..8) == Some(b"ftyp") {
        return Sniff::IsoBmff;
    }
    if is_adts(head) {
        return found(Audio, C::Aac);
    }
    if is_mpeg_audio(head) {
        return found(Audio, C::MpegAudio);
    }
    if is_svg(head) {
        return found(Image, C::Svg);
    }
    Sniff::Unknown
}

fn is_bmp(head: &[u8]) -> bool {
    head.starts_with(b"BM")
        && head.get(6..10) == Some(&[0, 0, 0, 0])
        && head
            .get(14..18)
            .is_some_and(|size| matches!(size, [12 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0]))
}

fn is_adts(head: &[u8]) -> bool {
    matches!(head, [0xFF, second, ..] if second & 0xF6 == 0xF0)
}

fn is_mpeg_audio(head: &[u8]) -> bool {
    if head.starts_with(b"ID3") {
        // Version 2.2 to 2.4 with a syncsafe size.
        return matches!(head.get(3), Some(2..=4))
            && head
                .get(6..10)
                .is_some_and(|size| size.iter().all(|b| b & 0x80 == 0));
    }
    match head {
        [0xFF, second, third, ..] => {
            second & 0xE0 == 0xE0
                && (second >> 3) & 3 != 1
                && (second >> 1) & 3 != 0
                && third >> 4 != 0xF
                && (third >> 2) & 3 != 3
        }
        _ => false,
    }
}

fn is_svg(head: &[u8]) -> bool {
    let text = String::from_utf8_lossy(head);
    let trimmed = text.trim_start_matches('\u{feff}').trim_start();
    (trimmed.starts_with("<svg") || trimmed.starts_with("<?xml") || trimmed.starts_with("<!--"))
        && trimmed.contains("<svg")
}

fn parse_svg_len(raw: &str) -> Option<f32> {
    let t = raw.trim();
    if t.is_empty() || t.ends_with('%') {
        return None;
    }
    let num = t
        .strip_suffix("px")
        .or_else(|| t.strip_suffix("pt"))
        .unwrap_or(t)
        .trim();
    num.parse::<f32>()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)
}

fn parse_svg_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = name.as_bytes();
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle && (i == 0 || bytes[i - 1].is_ascii_whitespace()) {
            let mut j = i + needle.len();
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if bytes.get(j) == Some(&b'=') {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if let Some(&q @ (b'"' | b'\'')) = bytes.get(j) {
                    let start = j + 1;
                    if let Some(rel_end) = bytes[start..].iter().position(|&b| b == q) {
                        return tag.get(start..start + rel_end);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn parse_svg_dimensions(head: &[u8]) -> Option<[u32; 2]> {
    let text = String::from_utf8_lossy(head);
    let start = text.find("<svg")?;
    let end = text[start..].find('>')?;
    let tag = &text[start..start + end];
    if let (Some(w), Some(h)) = (
        parse_svg_attr(tag, "width").and_then(parse_svg_len),
        parse_svg_attr(tag, "height").and_then(parse_svg_len),
    ) {
        return Some([
            w.round().clamp(1.0, 16_384.0) as u32,
            h.round().clamp(1.0, 16_384.0) as u32,
        ]);
    }
    let vb = parse_svg_attr(tag, "viewbox")?;
    let nums: Vec<f32> = vb
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        return Some([
            nums[2].round().clamp(1.0, 16_384.0) as u32,
            nums[3].round().clamp(1.0, 16_384.0) as u32,
        ]);
    }
    None
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// The first packet of the first Ogg page names the stream.
fn sniff_ogg(head: &[u8]) -> Sniff {
    let Some(&segments) = head.get(26) else {
        return Sniff::Unknown;
    };
    let packet = head.get(27 + usize::from(segments)..).unwrap_or_default();
    let found =
        |kind, name: &str| Sniff::Found(MediaProbe::new(kind, Container::Ogg).with_codec(name));
    if packet.starts_with(b"\x01vorbis") {
        found(MediaKind::Audio, "vorbis")
    } else if packet.starts_with(b"OpusHead") {
        found(MediaKind::Audio, "opus")
    } else if packet.starts_with(b"\x7fFLAC") {
        found(MediaKind::Audio, "flac")
    } else if packet.starts_with(b"\x80theora") {
        found(MediaKind::Video, "theora")
    } else {
        Sniff::Unknown
    }
}

/// Walks top-level box headers to `moov` and reads the track handlers.
fn probe_iso_bmff<R: Read + Seek>(reader: &mut R) -> io::Result<Option<MediaProbe>> {
    let length = reader.seek(SeekFrom::End(0))?;
    let mut at = 0_u64;
    for _ in 0..MAX_TOP_LEVEL_BOXES {
        if at.checked_add(8).is_none_or(|end| end > length) {
            break;
        }
        reader.seek(SeekFrom::Start(at))?;
        let mut header = [0_u8; 8];
        reader.read_exact(&mut header)?;
        let mut size = u64::from(u32::from_be_bytes([
            header[0], header[1], header[2], header[3],
        ]));
        let mut header_len = 8_u64;
        if size == 1 {
            if at.checked_add(16).is_none_or(|end| end > length) {
                return Ok(None);
            }
            let mut wide = [0_u8; 8];
            reader.read_exact(&mut wide)?;
            size = u64::from_be_bytes(wide);
            header_len = 16;
        } else if size == 0 {
            size = length - at;
        }
        if size < header_len {
            return Ok(None);
        }
        if &header[4..8] == b"moov" {
            let payload = size - header_len;
            if payload > MAX_MOOV_BYTES || at.checked_add(size).is_none_or(|end| end > length) {
                return Ok(None);
            }
            let mut body = vec![0_u8; payload as usize];
            reader.read_exact(&mut body)?;
            return Ok(tracks_probe(&body));
        }
        let Some(next) = at.checked_add(size) else {
            return Ok(None);
        };
        at = next;
    }
    Ok(None)
}

/// Video wins over audio: a file with any video track is a video embed.
fn tracks_probe(moov: &[u8]) -> Option<MediaProbe> {
    let mut tracks = Vec::new();
    for_each_box(moov, &mut |path, kind, body| {
        if path == [*b"trak", *b"mdia"] && kind == *b"hdlr" {
            tracks.push((body.get(8..12).map(<[u8]>::to_vec), None::<String>));
        }
        if path == [*b"trak", *b"mdia", *b"minf", *b"stbl"] && kind == *b"stsd" {
            let codec = body
                .get(12..16)
                .map(|fourcc| String::from_utf8_lossy(fourcc).into_owned());
            if let Some(last) = tracks.last_mut() {
                last.1 = codec;
            }
        }
    });
    let kind_of = |handler: &[u8]| match handler {
        b"vide" => Some(MediaKind::Video),
        b"soun" => Some(MediaKind::Audio),
        _ => None,
    };
    let kind = if tracks
        .iter()
        .any(|(handler, _)| handler.as_deref().and_then(kind_of) == Some(MediaKind::Video))
    {
        MediaKind::Video
    } else if tracks
        .iter()
        .any(|(handler, _)| handler.as_deref().and_then(kind_of) == Some(MediaKind::Audio))
    {
        MediaKind::Audio
    } else {
        return None;
    };
    let mut probe = MediaProbe::new(kind, Container::IsoBmff);
    probe.codecs = tracks
        .into_iter()
        .filter_map(|(handler, codec)| handler.as_deref().and_then(kind_of).and(codec))
        .collect();
    Some(probe)
}

/// Calls `visit(path, type, body)` for every box below `moov`, where `path`
/// holds the ancestor types excluding `moov`.
fn for_each_box(data: &[u8], visit: &mut impl FnMut(&[[u8; 4]], [u8; 4], &[u8])) {
    fn walk(
        data: &[u8],
        path: &mut Vec<[u8; 4]>,
        visit: &mut impl FnMut(&[[u8; 4]], [u8; 4], &[u8]),
    ) {
        let mut at = 0;
        while at + 8 <= data.len() {
            let size =
                u32::from_be_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as usize;
            let kind = [data[at + 4], data[at + 5], data[at + 6], data[at + 7]];
            if size < 8 || at.checked_add(size).is_none_or(|end| end > data.len()) {
                return;
            }
            let body = &data[at + 8..at + size];
            visit(path, kind, body);
            if path.len() < MAX_BOX_DEPTH && matches!(&kind, b"trak" | b"mdia" | b"minf" | b"stbl")
            {
                path.push(kind);
                walk(body, path, visit);
                path.pop();
            }
            at += size;
        }
    }
    walk(data, &mut Vec::new(), visit);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crafted_box_sizes_do_not_overflow() {
        // A 64-bit box size near `u64::MAX` after a real `ftyp`.
        let mut bytes = vec![0, 0, 0, 12];
        bytes.extend(b"ftypisom");
        bytes.extend(1_u32.to_be_bytes());
        bytes.extend(b"free");
        bytes.extend((u64::MAX - 4).to_be_bytes());
        bytes.extend([0_u8; 16]);
        assert_eq!(probe_bytes(&bytes), None);
        // And as the `moov` itself.
        let mut moov = vec![0, 0, 0, 12];
        moov.extend(b"ftypisom");
        moov.extend(1_u32.to_be_bytes());
        moov.extend(b"moov");
        moov.extend(u64::MAX.to_be_bytes());
        assert_eq!(probe_bytes(&moov), None);
    }
}
