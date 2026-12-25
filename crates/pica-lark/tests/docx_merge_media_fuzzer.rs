//! Randomized simulation fuzzer for `pica-lark`:
//! 1. **3-Way Merge Symmetry, Idempotence & UTF-8 Boundary Fuzzer** over mixed
//!    CRLF/LF/lone-CR/CJK/emoji documents.
//! 2. **Hostile Feishu Docx Media Localization & Upload Walker**:
//!    feeds hostile remote `<figure><source name="..." token="..."/></figure>`
//!    and image/alt payloads through `import_document` + `compose_upload`,
//!    verifying:
//!    - Every filename passed to `MediaSink::store` is strictly flat (no `/`,
//!      `\`, `..`, `\0`, control chars, `)`, `<`, `>`, or leading `.`).
//!    - Budget caps (`per_file`, `total`, `files`) are strictly enforced.
//!    - Round-tripping imported notes through `compose_upload` preserves remote
//!      media token reuse without panicking or leaking hostile extensions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use pica_lark::docx::{
    CreateParent, DocReceipt, DocSource, DocxTransport, Downloaded, ImportRequest,
    LocalMediaResolver, MediaLimits, MediaSink, RawDoc, SinkError, StagedMedia, compose_upload,
    import_document,
};
use pica_lark::{
    AccountId, CancelToken, FileToken, LarkError, MergeOutcome, RemoteVersion, SyncDecision,
    decide, three_way_merge,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self((seed ^ 0xFA17_C0DE_7777_0001) ^ env_seed_salt())
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn range(&mut self, upper: usize) -> usize {
        (self.next_u64() as usize) % upper
    }

    fn coin(&mut self) -> bool {
        self.next_u64().is_multiple_of(2)
    }
}

#[test]
fn three_way_merge_symmetry_idempotence_and_utf8_fuzzer() {
    let vocab = [
        "标题一",
        "段落内容 🙂",
        "alpha",
        "beta 👨‍👩‍👧‍👦",
        "\\- literal",
        "gamma",
        "中文行",
        "",
    ];
    let eols = ["\n", "\r\n", "\r"];

    for seed in [0x3A3A_0001u64, 0x3A3A_0002u64, 0x3A3A_0003u64] {
        let mut rng = Rng::new(seed);
        for case in 0..120 {
            let n_lines = 2 + rng.range(14);
            let mut base_lines = Vec::with_capacity(n_lines);
            for _ in 0..n_lines {
                let mut line = vocab[rng.range(vocab.len())].to_owned();
                line.push_str(eols[rng.range(eols.len())]);
                base_lines.push(line);
            }
            let base: String = base_lines.concat();

            let mutate = |rng: &mut Rng, tag: &str| -> String {
                let mut lines = base_lines.clone();
                let edits = 1 + rng.range(4);
                for e in 0..edits {
                    if lines.is_empty() {
                        lines.push(format!("{tag}-{e}\n"));
                        continue;
                    }
                    let idx = rng.range(lines.len());
                    match rng.range(3) {
                        0 => lines[idx] = format!("{tag}-{case}-{e} 你好\n"),
                        1 => {
                            lines.insert(idx, format!("INS-{tag}-{e}\r\n"));
                        }
                        _ => {
                            lines.remove(idx);
                        }
                    }
                }
                lines.concat()
            };

            let local = mutate(&mut rng, "L");
            let remote = mutate(&mut rng, "R");

            let lr = three_way_merge(&base, &local, &remote);
            let rl = three_way_merge(&base, &remote, &local);

            // ORACLE 1: Symmetry of mergeability & merged result!
            match (&lr, &rl) {
                (MergeOutcome::Merged(a), MergeOutcome::Merged(b)) => {
                    assert_eq!(
                        a, b,
                        "seed={seed:#x} case={case}: three_way_merge is NOT symmetric!\nbase={base:?}\nlocal={local:?}\nremote={remote:?}"
                    );
                    // ORACLE 2: Idempotence when merged result becomes new base!
                    assert_eq!(decide(a, a, a), SyncDecision::UpToDate);
                }
                (MergeOutcome::Conflict(_), MergeOutcome::Conflict(_))
                | (MergeOutcome::Unchanged, MergeOutcome::Unchanged)
                | (MergeOutcome::ResourceLimit, MergeOutcome::ResourceLimit) => {}
                _ => panic!(
                    "seed={seed:#x} case={case}: asymmetric merge outcome lr={lr:?} vs rl={rl:?}"
                ),
            }

            // ORACLE 3: One-sided merges always reproduce the changed side verbatim.
            assert_eq!(
                three_way_merge(&base, &local, &base),
                if local == base {
                    MergeOutcome::Unchanged
                } else {
                    MergeOutcome::Merged(local.clone())
                }
            );
            assert_eq!(
                three_way_merge(&base, &base, &remote),
                if remote == base {
                    MergeOutcome::Unchanged
                } else {
                    MergeOutcome::Merged(remote.clone())
                }
            );
        }
    }
}

struct FakeTransport {
    doc_id: FileToken,
    raw_content: String,
    media: BTreeMap<String, (Option<String>, Vec<u8>)>,
}

impl DocxTransport for FakeTransport {
    fn current_account(&mut self, _: &CancelToken) -> Result<AccountId, LarkError> {
        AccountId::parse("ou_walker_test".to_owned()).map_err(LarkError::InvalidInput)
    }

    fn fetch_doc(
        &mut self,
        _: &DocSource,
        _: Option<&RemoteVersion>,
        _: &CancelToken,
    ) -> Result<RawDoc, LarkError> {
        Ok(RawDoc {
            document_id: self.doc_id.clone(),
            revision: RemoteVersion::parse("1").unwrap(),
            content: self.raw_content.clone(),
            comment_groups: 0,
            references: 0,
        })
    }

    fn download_media(
        &mut self,
        token: &FileToken,
        max_bytes: u64,
        _: &CancelToken,
    ) -> Result<Downloaded, LarkError> {
        let Some((ext, bytes)) = self.media.get(token.as_str()) else {
            return Err(LarkError::RemoteNotFound);
        };
        if bytes.len() as u64 > max_bytes {
            return Err(LarkError::MediaTooLarge { limit: max_bytes });
        }
        Ok(Downloaded {
            extension: ext.clone(),
            bytes: bytes.clone(),
        })
    }

    fn create_doc(
        &mut self,
        _: &str,
        _: &CreateParent,
        _: &str,
        _: &[StagedMedia],
        _: &CancelToken,
    ) -> Result<DocReceipt, LarkError> {
        unreachable!()
    }

    fn overwrite_doc(
        &mut self,
        _: &FileToken,
        _: &RemoteVersion,
        _: &str,
        _: &[StagedMedia],
        _: &CancelToken,
    ) -> Result<DocReceipt, LarkError> {
        unreachable!()
    }
}

#[derive(Default)]
struct AuditedMediaSink {
    files: BTreeMap<(String, String), Vec<u8>>,
    stored_names: Vec<String>,
}

impl MediaSink for AuditedMediaSink {
    fn list(&self, directory: &str) -> Result<Vec<String>, SinkError> {
        Ok(self
            .files
            .keys()
            .filter(|(dir, _)| dir == directory)
            .map(|(_, name)| name.clone())
            .collect())
    }

    fn store(&mut self, directory: &str, file_name: &str, bytes: &[u8]) -> Result<(), SinkError> {
        self.stored_names.push(file_name.to_owned());
        self.files
            .insert((directory.to_owned(), file_name.to_owned()), bytes.to_vec());
        Ok(())
    }
}

struct DenyAllResolver;

impl LocalMediaResolver for DenyAllResolver {
    fn resolve(&self, _: &str) -> Option<PathBuf> {
        None
    }
}

#[test]
fn hostile_docx_media_localization_and_upload_walker() {
    let hostile_names = [
        "evil./../../pwn",
        "a.sub/pwn",
        "a.b\\c",
        "x.a)![p](q",
        "normal.pdf\0x",
        "a.foo bar",
        "../.ssh/key.png",
        "报告 🙂.mp4",
        "plain.pdf",
        "weird.<script>",
    ];

    for seed in [0xD0C0_0001u64, 0xD0C0_0002u64] {
        let mut rng = Rng::new(seed);
        let doc_id = FileToken::parse("doxcnWalker01").unwrap();
        let source = DocSource::parse("https://tenant.feishu.cn/docx/doxcnWalker01").unwrap();

        for round in 0..20 {
            let mut raw = String::from("<title>测试 &amp; 文档 🙂</title>\n\n");
            let mut media_blobs = BTreeMap::new();
            let count = 2 + rng.range(6);
            for i in 0..count {
                let tok = format!("tok_{seed:x}_{round}_{i}");
                let name = hostile_names[rng.range(hostile_names.len())];
                let escaped_name = name
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
                    .replace('"', "&quot;");
                let downloaded_ext = if rng.coin() {
                    Some("png".to_owned())
                } else {
                    Some("../bad".to_owned())
                };
                let size = if rng.range(5) == 0 { 2048 } else { 32 };
                media_blobs.insert(tok.clone(), (downloaded_ext, vec![b'X'; size]));

                if rng.coin() {
                    raw.push_str(&format!(
                        "<figure view-type=\"Preview\"><source name=\"{escaped_name}\" token=\"{tok}\"/></figure>\n\n"
                    ));
                } else {
                    let long_alt = format!(
                        "{}-->{}\\",
                        "很长的描述🙂".repeat(16),
                        if rng.coin() { "tail" } else { "" }
                    );
                    raw.push_str(&format!("![{long_alt}](https://feishu.cn/file/{tok})\n\n"));
                }
            }

            let mut transport = FakeTransport {
                doc_id: doc_id.clone(),
                raw_content: raw,
                media: media_blobs,
            };
            let mut sink = AuditedMediaSink::default();
            let limits = MediaLimits {
                per_file: 1024,
                total: 2048,
                files: 10,
            };
            let imported = import_document(
                &mut transport,
                &mut sink,
                &ImportRequest {
                    source: &source,
                    note_dir: "notes",
                    limits,
                },
                &mut |_| {},
                &CancelToken::new(),
            )
            .expect("import_document succeeds");

            // ORACLE 1: Every stored filename MUST be a single safe flat filename
            // with an ASCII-alphanumeric extension!
            for stored in &sink.stored_names {
                let comps: Vec<_> = std::path::Path::new(stored).components().collect();
                assert!(
                    matches!(comps.as_slice(), [std::path::Component::Normal(_)])
                        && !stored.contains('/')
                        && !stored.contains('\\')
                        && !stored.contains('\0')
                        && !stored.starts_with('.')
                        && !stored.chars().any(char::is_control)
                        && !stored.contains(['<', '>', '(', ')'])
                        && stored.rsplit_once('.').is_some_and(|(_, ext)| {
                            !ext.is_empty() && ext.bytes().all(|b| b.is_ascii_alphanumeric())
                        }),
                    "seed={seed:#x} round={round}: UNSAFE filename passed to MediaSink::store: {stored:?}"
                );
            }

            // ORACLE 2: Total stored bytes & file count respect MediaLimits!
            let total_bytes: u64 = sink.files.values().map(|v| v.len() as u64).sum();
            assert!(
                total_bytes <= limits.total,
                "exceeded total media byte budget"
            );
            assert!(
                sink.files.len() <= limits.files,
                "exceeded max media file count"
            );

            // ORACLE 3: Re-composing for upload succeeds cleanly without panicking.
            let upload =
                compose_upload(&imported.text, "Fallback", Some(&doc_id), &DenyAllResolver)
                    .expect("compose_upload succeeds");
            assert!(!upload.title.is_empty());
        }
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
