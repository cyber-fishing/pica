//! Media of a rendering that is only shown. A diff, or a first link the user
//! may still cancel, never writes into the workspace: new downloads are held
//! in memory (within the download budgets) and stored only when the user
//! applies the rendering.

use std::fmt;
use std::sync::Arc;

use super::localize::{MediaSink, SinkError};
use crate::error::LarkError;

/// One downloaded file that is not stored yet.
struct HeldFile {
    directory: String,
    name: String,
    bytes: Vec<u8>,
}

/// Media downloaded for a rendering and not yet stored in the workspace.
#[derive(Clone, Default)]
pub(super) struct PendingMedia(Arc<Vec<HeldFile>>);

impl fmt::Debug for PendingMedia {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PendingMedia")
            .field("files", &self.0.len())
            .finish()
    }
}

impl PendingMedia {
    /// Stores every held file in `sink`; a name the workspace already holds
    /// is left as it is.
    pub(super) fn store(&self, sink: &mut dyn MediaSink) -> Result<(), LarkError> {
        for file in self.0.iter() {
            let present = sink.list(&file.directory).map_err(LarkError::MediaStore)?;
            if !present.contains(&file.name) {
                sink.store(&file.directory, &file.name, &file.bytes)
                    .map_err(LarkError::MediaStore)?;
            }
        }
        Ok(())
    }
}

/// Reads what the workspace already holds; keeps new files in memory.
pub(super) struct HoldingSink<'a> {
    workspace: &'a dyn MediaSink,
    held: Vec<HeldFile>,
}

impl<'a> HoldingSink<'a> {
    pub(super) fn new(workspace: &'a dyn MediaSink) -> Self {
        Self {
            workspace,
            held: Vec::new(),
        }
    }

    pub(super) fn into_pending(self) -> PendingMedia {
        PendingMedia(Arc::new(self.held))
    }
}

impl MediaSink for HoldingSink<'_> {
    fn list(&self, directory: &str) -> Result<Vec<String>, SinkError> {
        let mut names = self.workspace.list(directory)?;
        let held = self.held.iter().filter(|file| file.directory == directory);
        names.extend(held.map(|file| file.name.clone()));
        Ok(names)
    }

    fn store(&mut self, directory: &str, file_name: &str, bytes: &[u8]) -> Result<(), SinkError> {
        if self.list(directory)?.iter().any(|name| name == file_name) {
            return Err("media file already exists".into());
        }
        self.held.push(HeldFile {
            directory: directory.to_owned(),
            name: file_name.to_owned(),
            bytes: bytes.to_vec(),
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct MemorySink(HashMap<String, Vec<String>>);

    impl MediaSink for MemorySink {
        fn list(&self, directory: &str) -> Result<Vec<String>, SinkError> {
            Ok(self.0.get(directory).cloned().unwrap_or_default())
        }

        fn store(&mut self, directory: &str, name: &str, _: &[u8]) -> Result<(), SinkError> {
            self.0
                .entry(directory.to_owned())
                .or_default()
                .push(name.to_owned());
            Ok(())
        }
    }

    struct FailingSink;

    impl MediaSink for FailingSink {
        fn list(&self, _: &str) -> Result<Vec<String>, SinkError> {
            Err("unavailable".into())
        }

        fn store(&mut self, _: &str, _: &str, _: &[u8]) -> Result<(), SinkError> {
            Err("unavailable".into())
        }
    }

    #[test]
    fn held_files_reach_the_workspace_only_when_stored() {
        let mut workspace = MemorySink::default();
        workspace
            .store("资源 🙂", "old.png", b"")
            .expect("seed the workspace");
        let mut holding = HoldingSink::new(&workspace);
        holding.store("资源 🙂", "新 图.png", b"PNG").expect("held");
        assert!(holding.store("资源 🙂", "old.png", b"").is_err());
        assert!(holding.store("资源 🙂", "新 图.png", b"").is_err());
        assert_eq!(
            holding.list("资源 🙂").expect("list"),
            ["old.png", "新 图.png"]
        );
        let pending = holding.into_pending();
        assert_eq!(workspace.list("资源 🙂").expect("list"), ["old.png"]);
        pending.store(&mut workspace).expect("store");
        pending
            .store(&mut workspace)
            .expect("already present is kept");
        assert_eq!(
            workspace.list("资源 🙂").expect("list"),
            ["old.png", "新 图.png"]
        );
        assert_eq!(format!("{pending:?}"), "PendingMedia { files: 1 }");
    }

    #[test]
    fn a_failing_workspace_is_reported() {
        let mut holding = HoldingSink::new(&FailingSink);
        assert!(holding.store("d", "n", b"").is_err());
        let mut workspace = MemorySink::default();
        let mut holding = HoldingSink::new(&workspace);
        holding.store("d", "n", b"x").expect("held");
        let pending = holding.into_pending();
        assert!(matches!(
            pending.store(&mut FailingSink),
            Err(LarkError::MediaStore(_))
        ));
        assert!(PendingMedia::default().store(&mut workspace).is_ok());
    }
}
