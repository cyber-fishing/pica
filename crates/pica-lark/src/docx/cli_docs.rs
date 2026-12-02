//! The official CLI as a [`DocxTransport`]: argument arrays, `--as user`,
//! private working directories, bounded output.

use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path};
use std::sync::Arc;

use serde::Deserialize;
use serde::de::IgnoredAny;

use super::download::{DOWNLOAD_STEM, guarded, read_download};
use super::transport::{
    CreateParent, DocReceipt, DocSource, DocxTransport, Downloaded, RawDoc, StagedMedia,
};
use crate::cli::{FeishuMarkdownCli, STDOUT_LIMIT};
use crate::error::LarkError;
use crate::process::{self, CancelToken};
use crate::remote::LarkTransport;
use crate::types::{AccountId, FileToken, MAX_CONTENT_BYTES, RemoteVersion};

const MAX_SIDECAR_ENTRIES: usize = 1_000_000;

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
        let (comment_groups, references) = sidecar_counts(&body.reference_map);
        Ok(RawDoc {
            document_id: FileToken::parse(&body.document_id).map_err(LarkError::InvalidOutput)?,
            revision: body.revision_id.parse()?,
            content: body.content,
            comment_groups,
            references,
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
        // `--token=` keeps a token that starts with `-` from reading as a flag.
        let token_arg = format!("--token={}", token.as_str());
        let args = strings([
            "docs",
            "+media-download",
            &token_arg,
            "--output",
            &output,
            "--as",
            "user",
        ]);
        let _: IgnoredAny = guarded(directory.path(), max_bytes, cancel, |inner| {
            self.run_in(
                directory.path(),
                args,
                None,
                self.timeouts().write,
                STDOUT_LIMIT,
                inner,
            )
        })?;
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

/// Comments (the `comments` group without its truncation `tips` entry) and
/// the entries of every other reference group.
fn sidecar_counts(reference_map: &serde_json::Value) -> (usize, usize) {
    let Some(groups) = reference_map.as_object() else {
        return (0, 0);
    };
    let entries = |group: &serde_json::Value| {
        group
            .as_object()
            .map_or(1, |refs| refs.keys().filter(|key| *key != "tips").count())
    };
    let comments = groups.get("comments").map_or(0, entries);
    let references: usize = groups
        .iter()
        .filter(|(name, _)| !matches!(name.as_str(), "comments" | "tips"))
        .map(|(_, group)| entries(group))
        .sum();
    (
        comments.min(MAX_SIDECAR_ENTRIES),
        references.min(MAX_SIDECAR_ENTRIES),
    )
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

#[cfg(test)]
mod tests;
