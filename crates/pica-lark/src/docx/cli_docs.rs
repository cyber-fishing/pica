//! The official CLI as a [`DocxTransport`]: argument arrays, `--as user`,
//! private working directories, bounded output.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path};
use std::sync::Arc;

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::transport::{
    CreateParent, DocReceipt, DocSource, DocxTransport, Downloaded, RawDoc, StagedMedia,
};
use crate::cli::{FeishuMarkdownCli, STDOUT_LIMIT};
use crate::error::LarkError;
use crate::process::{self, CancelToken};
use crate::remote::LarkTransport;
use crate::types::{AccountId, FileToken, MAX_CONTENT_BYTES, RemoteVersion};

const MAX_COMMENT_GROUPS: usize = 1_000_000;
const DOWNLOAD_STEM: &str = "download";

#[derive(Deserialize)]
struct FetchData {
    document: FetchBody,
}

#[derive(Deserialize)]
struct FetchBody {
    content: String,
    document_id: String,
    revision_id: Revision,
    #[serde(default)]
    reference_map: serde_json::Value,
}

#[derive(Deserialize)]
struct WriteData {
    document: WriteBody,
    #[serde(default)]
    result: Option<String>,
}

#[derive(Deserialize)]
struct WriteBody {
    #[serde(default)]
    document_id: Option<String>,
    revision_id: Revision,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Revision {
    Number(u64),
    Text(String),
}

impl Revision {
    fn parse(self) -> Result<RemoteVersion, LarkError> {
        let text = match self {
            Self::Number(number) => number.to_string(),
            Self::Text(text) => text,
        };
        RemoteVersion::parse(text).map_err(LarkError::InvalidOutput)
    }
}

impl DocxTransport for FeishuMarkdownCli {
    fn current_account(&mut self, cancel: &CancelToken) -> Result<AccountId, LarkError> {
        LarkTransport::current_account(self, cancel)
    }

    fn fetch_doc(
        &mut self,
        source: &DocSource,
        revision: Option<&RemoteVersion>,
        cancel: &CancelToken,
    ) -> Result<RawDoc, LarkError> {
        self.ensure_checked(cancel)?;
        let mut args = strings(["docs", "+fetch", "--doc", source.as_str()]);
        args.extend(strings(["--doc-format", "markdown"]));
        if let Some(revision) = revision {
            args.extend(strings(["--revision-id", revision.as_str()]));
        }
        args.extend(strings(["--as", "user"]));
        let data: FetchData = self.run(args, None, self.timeouts().read, STDOUT_LIMIT, cancel)?;
        let body = data.document;
        if body.content.len() > MAX_CONTENT_BYTES {
            return Err(LarkError::InvalidOutput("document exceeds the size limit"));
        }
        let groups = body
            .reference_map
            .get("comments")
            .and_then(|value| value.as_object());
        Ok(RawDoc {
            document_id: FileToken::parse(&body.document_id).map_err(LarkError::InvalidOutput)?,
            revision: body.revision_id.parse()?,
            content: body.content,
            comment_groups: groups.map_or(0, |groups| groups.len().min(MAX_COMMENT_GROUPS)),
        })
    }

    fn download_media(
        &mut self,
        token: &FileToken,
        max_bytes: u64,
        cancel: &CancelToken,
    ) -> Result<Downloaded, LarkError> {
        self.ensure_checked(cancel)?;
        let directory = process::private_dir()?;
        let output = format!("./{DOWNLOAD_STEM}");
        let args = strings([
            "docs",
            "+media-download",
            "--token",
            token.as_str(),
            "--output",
            &output,
            "--as",
            "user",
        ]);
        let _: IgnoredAny = self.run_in(
            directory.path(),
            args,
            None,
            self.timeouts().write,
            STDOUT_LIMIT,
            cancel,
        )?;
        read_download(directory.path(), max_bytes)
    }

    fn create_doc(
        &mut self,
        title: &str,
        parent: &CreateParent,
        markdown: &str,
        staged: &[StagedMedia],
        cancel: &CancelToken,
    ) -> Result<DocReceipt, LarkError> {
        self.ensure_checked(cancel)?;
        let mut args = strings([
            "docs",
            "+create",
            "--doc-format",
            "markdown",
            "--title",
            title,
            "--content",
            "-",
        ]);
        match parent {
            CreateParent::Root => {}
            CreateParent::Token(token) => args.extend(strings(["--parent-token", token.as_str()])),
            CreateParent::Position(position) => {
                args.extend(strings(["--parent-position", position]))
            }
        }
        args.extend(strings(["--as", "user"]));
        let data = self.write(args, markdown, staged, cancel)?;
        let id = data
            .document
            .document_id
            .clone()
            .ok_or(LarkError::InvalidOutput("create returned no document id"))?;
        receipt(data, &id)
    }

    fn overwrite_doc(
        &mut self,
        document: &FileToken,
        base_revision: &RemoteVersion,
        markdown: &str,
        staged: &[StagedMedia],
        cancel: &CancelToken,
    ) -> Result<DocReceipt, LarkError> {
        self.ensure_checked(cancel)?;
        let mut args = strings([
            "docs",
            "+update",
            "--doc",
            document.as_str(),
            "--command",
            "overwrite",
        ]);
        args.extend(strings(["--doc-format", "markdown", "--content", "-"]));
        args.extend(strings([
            "--revision-id",
            base_revision.as_str(),
            "--as",
            "user",
        ]));
        let data = self.write(args, markdown, staged, cancel)?;
        receipt(data, document.as_str())
    }
}

impl FeishuMarkdownCli {
    fn write(
        &self,
        args: Vec<OsString>,
        markdown: &str,
        staged: &[StagedMedia],
        cancel: &CancelToken,
    ) -> Result<WriteData, LarkError> {
        if markdown.len() > MAX_CONTENT_BYTES {
            return Err(LarkError::InvalidInput("local body exceeds the size limit"));
        }
        let directory = process::private_dir()?;
        for media in staged {
            stage(directory.path(), media)?;
        }
        let body = markdown.to_owned();
        let feed: Arc<process::Feed> =
            Arc::new(move |out: &mut (dyn std::io::Write + '_)| out.write_all(body.as_bytes()));
        self.run_in(
            directory.path(),
            args,
            Some(feed),
            self.timeouts().write,
            STDOUT_LIMIT,
            cancel,
        )
    }
}

fn receipt(data: WriteData, document: &str) -> Result<DocReceipt, LarkError> {
    if data
        .result
        .as_deref()
        .is_some_and(|result| result != "success")
    {
        return Err(LarkError::InvalidOutput("the write was not fully applied"));
    }
    if data
        .document
        .document_id
        .as_deref()
        .is_some_and(|id| id != document)
    {
        return Err(LarkError::InvalidOutput(
            "the write reports another document",
        ));
    }
    Ok(DocReceipt {
        document_id: FileToken::parse(document).map_err(LarkError::InvalidOutput)?,
        revision: data.document.revision_id.parse()?,
        url: data.document.url,
    })
}

fn strings<const N: usize>(parts: [&str; N]) -> Vec<OsString> {
    parts.into_iter().map(OsString::from).collect()
}

fn stage(directory: &Path, media: &StagedMedia) -> Result<(), LarkError> {
    let relative = Path::new(&media.stage_path);
    if relative
        .components()
        .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(LarkError::InvalidInput(
            "staged media path must be relative",
        ));
    }
    let target = directory.join(relative);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|error| LarkError::io("staging media", error))?;
    }
    let metadata = fs::symlink_metadata(&media.source)
        .map_err(|error| LarkError::io("reading media to upload", error))?;
    if !metadata.is_file() {
        return Err(LarkError::InvalidInput(
            "media to upload must be a regular file",
        ));
    }
    fs::copy(&media.source, &target).map_err(|error| LarkError::io("staging media", error))?;
    Ok(())
}

fn read_download(directory: &Path, max_bytes: u64) -> Result<Downloaded, LarkError> {
    let entries =
        fs::read_dir(directory).map_err(|error| LarkError::io("reading the download", error))?;
    let mut found = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|name| name.starts_with(DOWNLOAD_STEM)) else {
            continue;
        };
        if found.replace((entry.path(), name.to_owned())).is_some() {
            return Err(LarkError::InvalidOutput("download produced several files"));
        }
    }
    let (path, name) = found.ok_or(LarkError::InvalidOutput("download produced no file"))?;
    let metadata = fs::symlink_metadata(&path)
        .map_err(|error| LarkError::io("reading the download", error))?;
    if !metadata.is_file() {
        return Err(LarkError::InvalidOutput("download is not a regular file"));
    }
    if metadata.len() > max_bytes {
        return Err(LarkError::MediaTooLarge { limit: max_bytes });
    }
    let bytes = fs::read(&path).map_err(|error| LarkError::io("reading the download", error))?;
    let extension = name
        .strip_prefix(DOWNLOAD_STEM)
        .and_then(|rest| rest.strip_prefix('.'))
        .filter(|extension| !extension.is_empty() && extension.len() <= 12)
        .map(str::to_ascii_lowercase);
    Ok(Downloaded { extension, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_paths_must_stay_inside_the_private_directory() {
        let directory = tempfile::tempdir().expect("dir");
        let source = directory.path().join("src.png");
        fs::write(&source, b"png").expect("source");
        for bad in ["../x.png", "/abs.png", "a/../../x.png"] {
            let media = StagedMedia {
                stage_path: bad.to_owned(),
                source: source.clone(),
            };
            assert!(
                matches!(
                    stage(directory.path(), &media),
                    Err(LarkError::InvalidInput(_))
                ),
                "{bad}"
            );
        }
        let media = StagedMedia {
            stage_path: "media/0.png".to_owned(),
            source: directory.path().to_path_buf(),
        };
        assert!(
            stage(directory.path(), &media).is_err(),
            "a directory is not uploadable"
        );
        let media = StagedMedia {
            stage_path: "media/0.png".to_owned(),
            source,
        };
        stage(directory.path(), &media).expect("stage");
        assert_eq!(
            fs::read(directory.path().join("media/0.png")).expect("copy"),
            b"png"
        );
    }

    #[test]
    fn downloads_report_detected_extension_and_enforce_the_limit() {
        let directory = tempfile::tempdir().expect("dir");
        assert!(read_download(directory.path(), 10).is_err(), "no file");
        fs::write(directory.path().join("download.PNG"), b"12345").expect("file");
        let ok = read_download(directory.path(), 5).expect("download");
        assert_eq!((ok.extension.as_deref(), ok.bytes.len()), (Some("png"), 5));
        assert!(matches!(
            read_download(directory.path(), 4),
            Err(LarkError::MediaTooLarge { limit: 4 })
        ));
        fs::write(directory.path().join("download.jpg"), b"x").expect("second");
        assert!(
            read_download(directory.path(), 100).is_err(),
            "ambiguous output"
        );
    }

    #[test]
    fn revisions_parse_numbers_and_strings_and_reject_junk() {
        assert_eq!(Revision::Number(12).parse().expect("n").as_str(), "12");
        assert_eq!(
            Revision::Text("7".to_owned()).parse().expect("s").as_str(),
            "7"
        );
        assert!(Revision::Text("x".to_owned()).parse().is_err());
    }

    #[test]
    fn partial_or_foreign_writes_are_not_receipts() {
        let data = |result: Option<&str>, id: Option<&str>| WriteData {
            document: WriteBody {
                document_id: id.map(str::to_owned),
                revision_id: Revision::Number(3),
                url: None,
            },
            result: result.map(str::to_owned),
        };
        assert_eq!(
            receipt(data(Some("success"), Some("d1")), "d1")
                .expect("ok")
                .revision
                .as_str(),
            "3"
        );
        assert!(receipt(data(Some("partial_success"), None), "d1").is_err());
        assert!(receipt(data(None, Some("other")), "d1").is_err());
    }
}
