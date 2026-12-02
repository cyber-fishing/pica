//! The state as data, with the rules for changing it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::target::RemoteItem;
use crate::values::ConfigValues;

/// The format version written to the file.
pub const STATE_VERSION: u32 = 1;

/// The id of a configured target, unique in its workspace.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TargetId(String);

impl TargetId {
    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for TargetId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What a target knows about one published note.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRef {
    /// The target's id for the note.
    pub remote_id: String,
    /// The note's address there.
    pub url: Option<String>,
}

/// Workspace path of a note to what it became on the target.
pub type NoteMap = BTreeMap<String, RemoteRef>;

/// How the last publish to a target ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastResult {
    /// When, in seconds since the Unix epoch.
    pub at: u64,
    /// Whether it succeeded.
    pub ok: bool,
    /// Where the result can be seen.
    pub url: Option<String>,
    /// A short, secret-free description (the error text on failure).
    pub message: String,
}

/// One configured target.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetRecord {
    /// Its id.
    pub id: TargetId,
    /// The kind of target, as [`PublishTarget::kind`](crate::PublishTarget::kind).
    pub kind: String,
    /// The name shown in lists.
    pub name: String,
    /// The settings that are kept between runs.
    pub values: ConfigValues,
    /// How the last publish ended.
    pub last: Option<LastResult>,
    /// The notes published through it.
    #[serde(default)]
    pub notes: NoteMap,
}

/// Every configured target of a workspace.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishState {
    version: u32,
    targets: Vec<TargetRecord>,
}

impl Default for PublishState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            targets: Vec::new(),
        }
    }
}

impl PublishState {
    /// The format version the state was read with.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The configured targets, in the order they were added.
    #[must_use]
    pub fn targets(&self) -> &[TargetRecord] {
        &self.targets
    }

    /// The target with this id.
    #[must_use]
    pub fn get(&self, id: &TargetId) -> Option<&TargetRecord> {
        self.targets.iter().find(|target| &target.id == id)
    }

    /// The target of this kind with exactly these settings.
    #[must_use]
    pub fn find(&self, kind: &str, values: &ConfigValues) -> Option<&TargetRecord> {
        self.targets
            .iter()
            .find(|target| target.kind == kind && &target.values == values)
    }

    /// The target of `kind` whose last publish succeeded most recently.
    #[must_use]
    pub fn latest(&self, kind: &str) -> Option<&TargetRecord> {
        self.targets
            .iter()
            .filter(|target| target.kind == kind)
            .filter_map(|target| Some((target.last.as_ref().filter(|last| last.ok)?.at, target)))
            .max_by_key(|(at, _)| *at)
            .map(|(_, target)| target)
    }

    /// The id of the target with these settings, adding the target when there
    /// is none. The name of an existing target is refreshed.
    pub fn upsert(&mut self, kind: &str, name: &str, values: &ConfigValues) -> TargetId {
        if let Some(target) = self
            .targets
            .iter_mut()
            .find(|target| target.kind == kind && &target.values == values)
        {
            name.clone_into(&mut target.name);
            return target.id.clone();
        }
        let id = self.next_id(kind);
        self.targets.push(TargetRecord {
            id: id.clone(),
            kind: kind.to_owned(),
            name: name.to_owned(),
            values: values.clone(),
            last: None,
            notes: NoteMap::new(),
        });
        id
    }

    /// Records how a publish to `id` ended and the notes it created or updated.
    /// Returns `false` when there is no such target.
    pub fn record_result(&mut self, id: &TargetId, last: LastResult, items: &[RemoteItem]) -> bool {
        let Some(target) = self.targets.iter_mut().find(|target| &target.id == id) else {
            return false;
        };
        target.last = Some(last);
        for item in items {
            if let Some(note) = &item.note {
                target.notes.insert(
                    note.clone(),
                    RemoteRef {
                        remote_id: item.remote_id.clone(),
                        url: item.url.clone(),
                    },
                );
            }
        }
        true
    }

    /// Follows a rename or move: a note, or every note under a folder, keeps
    /// its remote id under the new path. Returns how many notes moved.
    pub fn rename_note(&mut self, from: &str, to: &str) -> usize {
        let folder = format!("{}/", from.trim_end_matches('/'));
        let mut moved = 0;
        for target in &mut self.targets {
            let renamed: Vec<(String, String)> = target
                .notes
                .keys()
                .filter_map(|path| {
                    if path == from {
                        Some((path.clone(), to.to_owned()))
                    } else {
                        path.strip_prefix(&folder).map(|rest| {
                            (path.clone(), format!("{}/{rest}", to.trim_end_matches('/')))
                        })
                    }
                })
                .collect();
            for (old, new) in renamed {
                if let Some(remote) = target.notes.remove(&old) {
                    target.notes.insert(new, remote);
                    moved += 1;
                }
            }
        }
        moved
    }

    /// Removes a target and what is remembered about it. The destination is
    /// not touched.
    pub fn remove(&mut self, id: &TargetId) {
        self.targets.retain(|target| &target.id != id);
    }

    fn next_id(&self, kind: &str) -> TargetId {
        let id = (1..)
            .map(|number| format!("{kind}-{number}"))
            .find(|candidate| self.targets.iter().all(|target| target.id.0 != *candidate));
        TargetId(id.unwrap_or_else(|| kind.to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn values(site: &str) -> ConfigValues {
        let mut values = ConfigValues::new();
        values.set_text("site", site);
        values
    }

    fn ok(at: u64) -> LastResult {
        LastResult {
            at,
            ok: true,
            url: None,
            message: String::new(),
        }
    }

    fn item(note: &str, id: &str) -> RemoteItem {
        RemoteItem {
            note: Some(note.to_owned()),
            remote_id: id.to_owned(),
            url: None,
        }
    }

    #[test]
    fn the_same_kind_and_settings_are_one_target_with_a_fresh_name() {
        let mut state = PublishState::default();
        let first = state.upsert("fake", "第一", &values("a"));
        let again = state.upsert("fake", "改名 🙂", &values("a"));
        let other = state.upsert("fake", "二", &values("b"));
        assert_eq!(first, again);
        assert_ne!(first, other);
        assert_eq!(first.as_str(), "fake-1");
        assert_eq!(other.as_str(), "fake-2");
        assert_eq!(state.targets().len(), 2);
        assert_eq!(state.get(&first).map(|t| t.name.as_str()), Some("改名 🙂"));
        assert!(state.find("fake", &values("b")).is_some());
        assert!(state.find("other", &values("b")).is_none());
    }

    #[test]
    fn results_and_notes_are_recorded_on_the_target() {
        let mut state = PublishState::default();
        let id = state.upsert("fake", "t", &values("a"));
        assert!(state.record_result(
            &id,
            ok(7),
            &[
                item("笔记/周报 🙂.md", "r1"),
                RemoteItem {
                    note: None,
                    remote_id: "site".to_owned(),
                    url: None,
                }
            ]
        ));
        let target = state.get(&id).expect("target");
        assert_eq!(target.last, Some(ok(7)));
        assert_eq!(target.notes.len(), 1, "a whole-site item has no note");
        assert!(!state.record_result(&TargetId("missing".to_owned()), ok(1), &[]));
    }

    #[test]
    fn a_renamed_note_or_folder_keeps_its_remote_id() {
        let mut state = PublishState::default();
        let id = state.upsert("fake", "t", &values("a"));
        state.record_result(
            &id,
            ok(1),
            &[
                item("笔记/周报.md", "r1"),
                item("笔记/子 🙂/深.md", "r2"),
                item("其他.md", "r3"),
            ],
        );
        assert_eq!(state.rename_note("笔记/周报.md", "归档/周报.md"), 1);
        assert_eq!(state.rename_note("笔记", "新 笔记"), 1);
        let notes = &state.get(&id).expect("target").notes;
        assert_eq!(notes["归档/周报.md"].remote_id, "r1");
        assert_eq!(notes["新 笔记/子 🙂/深.md"].remote_id, "r2");
        assert_eq!(notes["其他.md"].remote_id, "r3");
        assert_eq!(notes.len(), 3);
        assert_eq!(state.rename_note("没有", "x"), 0);
    }

    #[test]
    fn the_latest_target_is_the_last_successful_publish_of_that_kind() {
        let mut state = PublishState::default();
        assert!(state.latest("fake").is_none());
        let older = state.upsert("fake", "旧 🙂", &values("a"));
        let newer = state.upsert("fake", "新", &values("b"));
        let failed = state.upsert("fake", "失败", &values("c"));
        let other = state.upsert("other", "x", &values("d"));
        state.record_result(&older, ok(5), &[]);
        state.record_result(&newer, ok(9), &[]);
        state.record_result(&other, ok(20), &[]);
        let mut failure = ok(30);
        failure.ok = false;
        state.record_result(&failed, failure, &[]);
        assert_eq!(state.latest("fake").map(|t| &t.id), Some(&newer));
        assert_eq!(state.latest("other").map(|t| &t.id), Some(&other));
    }

    #[test]
    fn removing_a_target_frees_its_id_for_the_next_one() {
        let mut state = PublishState::default();
        let first = state.upsert("fake", "t", &values("a"));
        state.remove(&first);
        assert!(state.targets().is_empty());
        assert_eq!(state.upsert("fake", "t", &values("b")).as_str(), "fake-1");
    }
}
