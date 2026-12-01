//! Native LaunchServices file-open events, queued before GPUI starts running.

use std::path::PathBuf;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use gpui::App;

use super::{ShellError, WorkbenchWindow};

/// The sender is registered with GPUI before `Application::run`; the receiver
/// stays alive until the workbench can consume every queued batch.
pub(super) type OpenUrlSender = UnboundedSender<Vec<String>>;
pub(super) type OpenUrlReceiver = UnboundedReceiver<Vec<String>>;

/// Converts one native URL without ever treating its serialized form as a
/// filesystem path. Only local file URLs are accepted.
pub(super) fn file_url_to_path(raw: &str) -> Result<PathBuf, ShellError> {
    let bad = |reason: &str| ShellError::OpenUrl {
        url: raw.to_owned(),
        reason: reason.to_owned(),
    };
    let url = url::Url::parse(raw).map_err(|_| bad("it is not a valid absolute URL"))?;
    if url.scheme() != "file" {
        return Err(bad("only file:// URLs can be opened as local places"));
    }
    if url
        .host_str()
        .is_some_and(|host| !host.is_empty() && !host.eq_ignore_ascii_case("localhost"))
    {
        return Err(bad("the file URL host is not local"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("file URLs with user information are not supported"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(bad(
            "file URLs with queries or fragments are not filesystem paths",
        ));
    }
    let encoded_path = url.path().as_bytes();
    for (index, byte) in encoded_path.iter().enumerate() {
        if *byte == b'%'
            && (index + 2 >= encoded_path.len()
                || !encoded_path[index + 1].is_ascii_hexdigit()
                || !encoded_path[index + 2].is_ascii_hexdigit())
        {
            return Err(bad("the file URL contains an invalid percent escape"));
        }
    }
    let path = url
        .to_file_path()
        .map_err(|_| bad("it cannot be represented as a local filesystem path"))?;
    if path.to_str().is_none() {
        return Err(bad("the decoded filesystem path is not valid UTF-8"));
    }
    Ok(path)
}

/// Takes every batch that arrived before the workbench was ready.
pub(super) fn drain_pending(receiver: &mut OpenUrlReceiver) -> Vec<String> {
    let mut pending = Vec::new();
    while let Ok(batch) = receiver.try_recv() {
        pending.extend(batch);
    }
    pending
}

/// Applies a batch in native event order. A batch can contain both files and
/// folders; each item uses the normal workspace and dirty-guard semantics.
pub(super) fn open_batch(
    window: &WorkbenchWindow,
    urls: &[String],
    cx: &mut impl gpui::AppContext,
) -> bool {
    if urls.is_empty() {
        return true;
    }
    window
        .update(cx, |view, window, cx| {
            view.open_file_urls(urls, window, cx);
        })
        .is_ok()
}

/// Routes warm-start events to the existing workbench until either endpoint
/// closes. Waiting on the channel avoids a polling timer on the UI thread.
pub(super) fn serve(mut receiver: OpenUrlReceiver, window: WorkbenchWindow, cx: &mut App) {
    cx.spawn(async move |cx| {
        while let Some(urls) = receiver.next().await {
            let Some(target) = cx.update(|cx| window.route(None, cx)) else {
                break;
            };
            if !open_batch(&target, &urls, cx) {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn file_url(path: &Path) -> String {
        url::Url::from_file_path(path)
            .expect("absolute test path")
            .to_string()
    }

    #[test]
    fn local_file_urls_decode_unicode_spaces_emoji_and_percent_signs() {
        for path in [
            "/tmp/笔记/会议 记录.markdown",
            "/tmp/笔记/发布 🙂.md",
            "/tmp/笔记/100% 完成.md",
            "/tmp/cafe\u{301}/e\u{301}.md",
        ] {
            let url = file_url(Path::new(path));
            assert!(url.contains('%'), "the fixture exercises escaping: {url}");
            assert_eq!(
                file_url_to_path(&url).expect("valid file URL"),
                PathBuf::from(path)
            );
        }
        assert_eq!(
            file_url_to_path("file://localhost/tmp/%E7%AC%94%E8%AE%B0%20%F0%9F%99%82%25.md")
                .expect("localhost file URL"),
            PathBuf::from("/tmp/笔记 🙂%.md")
        );
    }

    #[test]
    fn non_file_remote_and_malformed_urls_are_rejected() {
        for raw in [
            "https://example.com/note.md",
            "pica://open?path=/tmp/note.md",
            "file://example.com/tmp/note.md",
            "file://user@localhost/tmp/note.md",
            "file:///tmp/note.md?ignored=true",
            "file:///tmp/note.md#section",
            "file:///tmp/bad%escape.md",
            "file:///tmp/bad%2.md",
            "file:///tmp/invalid%FF.md",
            "not a URL",
            "/tmp/note.md",
        ] {
            assert!(file_url_to_path(raw).is_err(), "accepted {raw}");
        }
    }

    #[test]
    fn prelaunch_batches_are_drained_without_losing_order() {
        let (sender, mut receiver) = futures::channel::mpsc::unbounded();
        sender
            .unbounded_send(vec!["file:///tmp/一.md".to_owned()])
            .expect("queue first batch");
        sender
            .unbounded_send(vec![
                "file:///tmp/二.md".to_owned(),
                "file:///tmp/三.md".to_owned(),
            ])
            .expect("queue second batch");
        assert_eq!(
            drain_pending(&mut receiver),
            [
                "file:///tmp/一.md".to_owned(),
                "file:///tmp/二.md".to_owned(),
                "file:///tmp/三.md".to_owned(),
            ]
        );
        assert!(drain_pending(&mut receiver).is_empty());
    }

    /// APFS/HFS+ present the same file through NFC and NFD spellings. The
    /// normal `resolve_target` canonicalization must collapse those spellings
    /// before workspace or tab identity is computed.
    #[cfg(target_os = "macos")]
    #[test]
    fn canonicalization_deduplicates_nfc_and_nfd_paths() {
        let directory = tempfile::tempdir().expect("temp dir");
        let nfc = directory.path().join("caf\u{e9}.md");
        let nfd = directory.path().join("cafe\u{301}.md");
        std::fs::write(&nfc, "# Unicode\n").expect("write");
        let from_nfc = super::super::resolve_target(Some(&nfc))
            .expect("NFC resolves")
            .expect("target");
        let from_nfd = super::super::resolve_target(Some(&nfd))
            .expect("NFD resolves")
            .expect("target");
        assert_eq!(from_nfc, from_nfd);
    }
}
