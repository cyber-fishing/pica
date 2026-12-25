//! Wave 5B randomized adversarial fuzzer for `pica-media`.
//!
//! Exercises:
//! 1. `probe_reader` / `probe_bytes` against mutated & truncated container
//!    headers (ISO BMFF including truncated 64-bit `size == 1` boxes, Ogg,
//!    Matroska, MP3/ID3, ADTS, PNG, JPEG, GIF, WebP, BMP, SVG).
//! 2. `control` pure arithmetic (`position_at`, `fraction_of`, `step_position`,
//!    `step_volume`, `fit_video`, `format_clock`) against `Duration::MAX`,
//!    `NaN`, `±Inf`, subnormals, and extreme `i32`/`u32` bounds.
//! 3. `decode_raster` against malformed, truncated, and oversized-dimension
//!    image payloads.
//! 4. `copy_hashed` against chunked short-reads, exact/exceeded byte budgets,
//!    cooperative cancellation, and SHA-256 parity.

#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::io::{self, Cursor, Read};
use std::time::Duration;

use pica_media::{
    CopyError, MAX_RASTER_DIMENSION, copy_hashed, decode_raster, fit_video, format_clock,
    fraction_of, key_command, position_at, probe_bytes, probe_reader, step_position, step_volume,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0x517C_C1B7_2722_0A95) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn byte(&mut self) -> u8 {
        (self.next_u64() & 0xFF) as u8
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[self.usize(slice.len())]
    }
}

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let total = u32::try_from(8 + body.len()).expect("box fits u32");
    let mut out = Vec::with_capacity(8 + body.len());
    out.extend_from_slice(&total.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn mp4_box_wide(kind: &[u8; 4], wide_size: u64, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + body.len());
    out.extend_from_slice(&1u32.to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(&wide_size.to_be_bytes());
    out.extend_from_slice(body);
    out
}

fn seed_containers() -> Vec<Vec<u8>> {
    // Minimal valid ISO BMFF with ftyp + moov -> trak -> mdia -> (hdlr + minf -> stbl -> stsd)
    let mut hdlr_body = vec![0u8; 16];
    hdlr_body[8..12].copy_from_slice(b"vide");
    let mut stsd_body = vec![0u8; 20];
    stsd_body[12..16].copy_from_slice(b"avc1");
    let stbl = mp4_box(b"stbl", &mp4_box(b"stsd", &stsd_body));
    let minf = mp4_box(b"minf", &stbl);
    let mut mdia_body = mp4_box(b"hdlr", &hdlr_body);
    mdia_body.extend_from_slice(&minf);
    let trak = mp4_box(b"trak", &mdia_body);
    let moov = mp4_box(b"moov", &trak);
    let mut valid_mp4 = mp4_box(b"ftyp", b"isom\0\0\x02\0isommp41");
    valid_mp4.extend_from_slice(&moov);

    // ISO BMFF with 64-bit extended-size (`size == 1`) free box followed by moov.
    let mut wide_mp4 = mp4_box(b"ftyp", b"isom\0\0\x02\0");
    wide_mp4.extend_from_slice(&mp4_box_wide(b"free", 24, &[0u8; 8]));
    wide_mp4.extend_from_slice(&moov);

    // ISO BMFF with truncated 64-bit box header right before EOF (only 10 bytes left, not 16).
    let mut trunc_wide_mp4 = mp4_box(b"ftyp", b"isom\0\0\x02\0");
    trunc_wide_mp4.extend_from_slice(&1u32.to_be_bytes());
    trunc_wide_mp4.extend_from_slice(b"moov");
    trunc_wide_mp4.extend_from_slice(&[0u8; 3]); // truncated 64-bit size!

    // Minimal Ogg Opus header.
    let mut ogg = Vec::new();
    ogg.extend_from_slice(b"OggS\0\x02");
    ogg.extend_from_slice(&[0u8; 20]);
    ogg.push(1); // 1 segment
    ogg.push(8); // 8 bytes
    ogg.extend_from_slice(b"OpusHead");

    // Minimal Matroska/WebM EBML header.
    let mut ebml = vec![0x1A, 0x45, 0xDF, 0xA3, 0x9F];
    ebml.extend_from_slice(b"webm");
    ebml.extend_from_slice(&[0u8; 32]);

    // Minimal PNG header + IHDR.
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.extend_from_slice(&13u32.to_be_bytes());
    png.extend_from_slice(b"IHDR");
    png.extend_from_slice(&16u32.to_be_bytes());
    png.extend_from_slice(&16u32.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);

    // Minimal SVG.
    let svg = b"<?xml version=\"1.0\"?><svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"></svg>".to_vec();

    // Minimal ID3 + MP3 frame.
    let mut mp3 = b"ID3\x03\0\0\0\0\0\0".to_vec();
    mp3.extend_from_slice(&[0xFF, 0xFB, 0x90, 0x00, 0x00, 0x00]);

    // Minimal RIFF WAV & WebP.
    let wav = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0".to_vec();
    let webp = b"RIFF\x20\0\0\0WEBPVP8 \x10\0\0\0".to_vec();

    vec![
        valid_mp4,
        wide_mp4,
        trunc_wide_mp4,
        ogg,
        ebml,
        png,
        svg,
        mp3,
        wav,
        webp,
    ]
}

#[test]
fn fuzz_probe_reader_truncated_and_mutated_containers() {
    let seeds = seed_containers();

    // Exhaustively test every prefix truncation of every seed container:
    // probing an in-memory buffer must NEVER panic and NEVER fail with UnexpectedEof.
    for (idx, base) in seeds.iter().enumerate() {
        for cut in 0..=base.len() {
            let slice = &base[..cut];
            let res = probe_reader(&mut Cursor::new(slice));
            assert!(
                res.is_ok(),
                "seed_container[{idx}] truncated at {cut}/{} returned I/O error instead of Ok(None/Some): {res:?}",
                base.len()
            );
            let _ = probe_bytes(slice);
        }
    }

    // 600 randomized mutation trials over container seeds + random garbage.
    for seed in 0..600u64 {
        let mut rng = Rng::new(0x980B_0001 ^ seed);
        let mut buf = if rng.usize(5) == 0 {
            let len = rng.usize(128);
            (0..len).map(|_| rng.byte()).collect()
        } else {
            rng.pick(&seeds).clone()
        };

        // Apply 1..=6 random mutations: byte flips, 64-bit box injection, size=0/u32::MAX, truncation.
        let ops = 1 + rng.usize(6);
        for _ in 0..ops {
            match rng.usize(5) {
                0 if !buf.is_empty() => {
                    let pos = rng.usize(buf.len());
                    buf[pos] ^= 1u8 << rng.usize(8);
                }
                1 if buf.len() >= 16 => {
                    // Inject a `size == 1` 64-bit box header near the end.
                    let at = buf.len() - rng.usize(15).max(1);
                    if at + 8 <= buf.len() {
                        buf[at..at + 4].copy_from_slice(&1u32.to_be_bytes());
                        buf[at + 4..at + 8].copy_from_slice(b"moov");
                    }
                }
                2 if !buf.is_empty() => {
                    let cut = rng.usize(buf.len());
                    buf.truncate(cut);
                }
                3 => {
                    let extra = rng.usize(24);
                    for _ in 0..extra {
                        buf.push(rng.byte());
                    }
                }
                _ if buf.len() >= 4 => {
                    let at = rng.usize(buf.len() - 3);
                    let extreme = *rng.pick(&[0u32, 1, 7, 8, 16, u32::MAX]);
                    buf[at..at + 4].copy_from_slice(&extreme.to_be_bytes());
                }
                _ => {}
            }
        }

        let res = probe_reader(&mut Cursor::new(&buf));
        assert!(
            res.is_ok(),
            "seed={seed}: probe_reader returned error on mutated buffer (len={}): {res:?}",
            buf.len()
        );
        let _ = probe_bytes(&buf);
    }
}

#[test]
fn fuzz_control_extreme_floats_and_durations() {
    let extreme_floats = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.0,
        0.0,
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        1e-40,
        -1e-40,
        0.5,
        1.0,
        -1.0,
        1.0 + f32::EPSILON,
        1.0 - f32::EPSILON,
        f32::MAX,
        f32::MIN,
        10_000.0,
        -10_000.0,
    ];
    let extreme_durations = [
        Duration::ZERO,
        Duration::from_nanos(1),
        Duration::from_millis(999),
        Duration::from_secs(60),
        Duration::from_secs(3600),
        Duration::from_secs(u64::MAX / 2),
        Duration::from_secs(u64::MAX),
        Duration::MAX,
    ];
    let extreme_seeks = [i32::MIN, -3600, -15, -5, -1, 0, 1, 5, 15, 3600, i32::MAX];
    let extreme_naturals = [
        None,
        Some((0, 0)),
        Some((0, 1080)),
        Some((1920, 0)),
        Some((1, 1)),
        Some((1920, 1080)),
        Some((u32::MAX, 1)),
        Some((1, u32::MAX)),
        Some((u32::MAX, u32::MAX)),
    ];

    for seed in 0..500u64 {
        let mut rng = Rng::new(0xC077_0002 ^ seed);
        let f = *rng.pick(&extreme_floats);
        let f2 = *rng.pick(&extreme_floats);
        let d = *rng.pick(&extreme_durations);
        let p = *rng.pick(&extreme_durations);
        let opt_d = if rng.usize(4) == 0 { None } else { Some(d) };

        // 1. position_at must NEVER panic (even for Duration::MAX + fraction=1.0!) and must be <= total.
        let pos = position_at(f, opt_d);
        if let Some(total) = opt_d {
            assert!(
                pos <= total,
                "seed={seed}: position_at({f}, Some({total:?})) = {pos:?} exceeded total"
            );
        } else {
            assert_eq!(pos, Duration::ZERO);
        }

        // 2. fraction_of must always be finite and within 0.0..=1.0.
        let frac = fraction_of(p, opt_d);
        assert!(
            frac.is_finite() && (0.0..=1.0).contains(&frac),
            "seed={seed}: fraction_of({p:?}, {opt_d:?}) = {frac}"
        );

        // 3. step_position must never panic (even for i32::MIN or Duration::MAX) and must respect total.
        let delta_secs = *rng.pick(&extreme_seeks);
        let stepped = step_position(p, delta_secs, opt_d);
        if let Some(total) = opt_d {
            assert!(
                stepped <= total,
                "seed={seed}: step_position({p:?}, {delta_secs}, Some({total:?})) = {stepped:?}"
            );
        }

        // 4. step_volume must ALWAYS return a finite value in 0.0..=1.0 (never NaN/Inf).
        let vol = step_volume(f, f2);
        assert!(
            vol.is_finite() && (0.0..=1.0).contains(&vol),
            "seed={seed}: step_volume({f}, {f2}) = {vol} (must be finite in 0.0..=1.0)"
        );

        // 5. fit_video must ALWAYS return finite positive (w, h) >= (1.0, 1.0) and never NaN/Inf.
        let natural = *rng.pick(&extreme_naturals);
        let (w, h) = fit_video(natural, f, f2);
        assert!(
            w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0,
            "seed={seed}: fit_video({natural:?}, {f}, {f2}) = ({w}, {h}) must be finite >= 1.0"
        );
        if f.is_finite() && f >= 1.0 && f2.is_finite() && f2 >= 1.0 {
            assert!(
                w <= f + 1e-2 && h <= f2 + 1e-2,
                "seed={seed}: fit_video({natural:?}, {f}, {f2}) = ({w}, {h}) exceeded bounds"
            );
        }

        // 6. format_clock and key_command sanity.
        let clock = format_clock(d);
        assert!(clock.contains(':'));
        let _ = key_command(
            rng.pick(&["space", " ", "left", "right", "up", "down", "m", "x"]),
            rng.usize(2) == 1,
            rng.usize(2) == 1,
        );
    }

    // Explicitly pin the exact Duration::MAX + 1.0 edge case that overflows Duration::mul_f32.
    assert_eq!(position_at(1.0, Some(Duration::MAX)), Duration::MAX);
    assert_eq!(
        position_at(f32::INFINITY, Some(Duration::MAX)),
        Duration::ZERO
    );
    let half_max = position_at(0.5, Some(Duration::MAX));
    assert!(half_max > Duration::ZERO && half_max <= Duration::MAX);
}

#[test]
fn fuzz_decode_raster_malformed_and_oversized_headers() {
    // Oversized PNG header claiming 50_000 x 50_000 must be rejected without OOM/panic.
    let mut huge_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    huge_png.extend_from_slice(&13u32.to_be_bytes());
    huge_png.extend_from_slice(b"IHDR");
    huge_png.extend_from_slice(&50_000u32.to_be_bytes());
    huge_png.extend_from_slice(&50_000u32.to_be_bytes());
    huge_png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
    assert!(decode_raster(&huge_png).is_err());

    // Oversized BMP header claiming 30_000 x 30_000.
    let mut huge_bmp = vec![b'B', b'M'];
    huge_bmp.extend_from_slice(&54u32.to_le_bytes());
    huge_bmp.extend_from_slice(&[0u8; 4]);
    huge_bmp.extend_from_slice(&54u32.to_le_bytes());
    huge_bmp.extend_from_slice(&40u32.to_le_bytes());
    huge_bmp.extend_from_slice(&30_000i32.to_le_bytes());
    huge_bmp.extend_from_slice(&30_000i32.to_le_bytes());
    huge_bmp.extend_from_slice(&1u16.to_le_bytes());
    huge_bmp.extend_from_slice(&24u16.to_le_bytes());
    huge_bmp.extend_from_slice(&[0u8; 24]);
    assert!(decode_raster(&huge_bmp).is_err());

    let magics: [&[u8]; 5] = [
        b"\x89PNG\r\n\x1a\n",
        b"\xFF\xD8\xFF\xE0",
        b"GIF89a",
        b"RIFF\x18\0\0\0WEBP",
        b"BM",
    ];
    for seed in 0..200u64 {
        let mut rng = Rng::new(0x8A57_0003 ^ seed);
        let mut payload = (*rng.pick(&magics)).to_vec();
        let tail = rng.usize(96);
        for _ in 0..tail {
            payload.push(rng.byte());
        }
        if let Ok(img) = decode_raster(&payload) {
            let (w, h) = img.dimensions();
            assert!(w >= 1 && h >= 1);
            assert!(w <= MAX_RASTER_DIMENSION && h <= MAX_RASTER_DIMENSION);
        }
    }
}

struct ChunkedReader<'a> {
    data: &'a [u8],
    pos: usize,
    rng: Rng,
}

impl Read for ChunkedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() {
            return Ok(0);
        }
        let max_step = 1 + self.rng.usize(257);
        let take = buf.len().min(self.data.len() - self.pos).min(max_step);
        buf[..take].copy_from_slice(&self.data[self.pos..self.pos + take]);
        self.pos += take;
        Ok(take)
    }
}

#[test]
fn fuzz_copy_hashed_chunked_budget_and_cancel() {
    for seed in 0..64u64 {
        let mut rng = Rng::new(0xC097_0004 ^ seed);
        let len = rng.usize(8192);
        let payload: Vec<u8> = (0..len).map(|_| rng.byte()).collect();

        // Exact-budget copy with randomized short reads must match single-pass hash.
        let mut chunked = ChunkedReader {
            data: &payload,
            pos: 0,
            rng: Rng::new(seed ^ 0x1234),
        };
        let mut out = Vec::new();
        let mut last_progress = 0u64;
        let copied = copy_hashed(
            &mut chunked,
            &mut out,
            u64::try_from(len).expect("len"),
            &|| false,
            &mut |n| {
                assert!(n >= last_progress, "progress must be monotonic");
                last_progress = n;
            },
        )
        .expect("exact budget succeeds");
        assert_eq!(out, payload);
        assert_eq!(copied.bytes, u64::try_from(len).expect("len"));

        let mut single = Cursor::new(&payload);
        let ref_copy = copy_hashed(
            &mut single,
            &mut io::sink(),
            u64::try_from(len).expect("len"),
            &|| false,
            &mut |_| {},
        )
        .expect("single-pass hash");
        assert_eq!(copied.digest, ref_copy.digest);

        // Tighter budget (len - 1) must fail with TooLarge when len > 0.
        if len > 0 {
            let limit = u64::try_from(len - 1).expect("limit");
            let mut reader = ChunkedReader {
                data: &payload,
                pos: 0,
                rng: Rng::new(seed ^ 0x5678),
            };
            let err = copy_hashed(&mut reader, &mut io::sink(), limit, &|| false, &mut |_| {})
                .expect_err("over budget must fail");
            assert!(matches!(err, CopyError::TooLarge(b) if b == limit));
        }

        // Immediate cancellation must fail with Cancelled without writing bytes.
        let mut reader = Cursor::new(&payload);
        let mut sink_buf = Vec::new();
        let err = copy_hashed(&mut reader, &mut sink_buf, u64::MAX, &|| true, &mut |_| {})
            .expect_err("cancelled copy must fail");
        assert!(matches!(err, CopyError::Cancelled));
        assert!(sink_buf.is_empty());
    }
}

fn env_seed_salt() -> u64 {
    std::env::var("PICA_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .and_then(|h| u64::from_str_radix(h, 16).ok())
                .or_else(|| t.parse::<u64>().ok())
        })
        .unwrap_or(0)
}
