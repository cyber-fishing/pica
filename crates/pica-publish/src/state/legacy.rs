//! The record earlier versions kept in `.pica-publish.toml`. It is moved into
//! the publish state once, so that the state is the only memory of where a
//! workspace was published: clearing or removing a target there is final.

use pica_settings::SitePublishRecord;

use super::model::{LastResult, PublishState};
use crate::adapters::{GIT_REMOTE_KIND, GitRemoteTarget};
use crate::target::PublishTarget;

/// Adds the destination of `record` to `state` as a Git remote target, unless
/// the record no longer passes the target's checks. Adding the same record
/// again changes nothing, so an interrupted move can simply be repeated.
pub(super) fn adopt(record: &SitePublishRecord, state: &mut PublishState) {
    let Some(values) = GitRemoteTarget::values_from_record(record) else {
        return;
    };
    let target = GitRemoteTarget;
    let values = target.schema().remembered(&values);
    let id = state.upsert(GIT_REMOTE_KIND, &target.describe(&values), &values);
    if state.get(&id).is_some_and(|known| known.last.is_none()) {
        let last = LastResult {
            at: record.published_at,
            ok: true,
            url: record.url.clone(),
            message: String::new(),
        };
        state.record_result(&id, last, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(remote: &str, url: Option<&str>) -> SitePublishRecord {
        SitePublishRecord {
            remote: remote.to_owned(),
            branch: "gh-pages".to_owned(),
            folder: Some("站点 🌱 docs".to_owned()),
            url: url.map(str::to_owned),
            title: "笔记 🙂".to_owned(),
            dark: true,
            strict: true,
            published_at: 42,
        }
    }

    #[test]
    fn a_valid_record_becomes_one_target_with_its_last_publish() {
        let mut state = PublishState::default();
        let legacy = record("/srv/远端 🙂/site.git", Some("https://example.org/notes/"));
        adopt(&legacy, &mut state);
        adopt(&legacy, &mut state);
        assert_eq!(state.targets().len(), 1, "adopting twice changes nothing");
        let target = &state.targets()[0];
        assert_eq!(target.kind, GIT_REMOTE_KIND);
        assert_eq!(target.values.text("folder"), "站点 🌱 docs");
        assert_eq!(target.values.text("theme"), "dark");
        assert_eq!(target.values.get("force"), None);
        assert_eq!(target.values.get("strict"), None, "advanced is not kept");
        let last = target.last.as_ref().expect("last publish");
        assert_eq!((last.at, last.ok), (42, true));
        assert_eq!(last.url.as_deref(), Some("https://example.org/notes/"));
    }

    #[test]
    fn a_record_with_credentials_or_a_bad_address_is_dropped() {
        let mut state = PublishState::default();
        adopt(&record("https://e.org/r?token=abc", None), &mut state);
        adopt(&record("/tmp/remote.git", Some("ftp://e.org/")), &mut state);
        assert!(state.targets().is_empty());
    }
}
