//! The set of known targets.

use std::sync::Arc;

use crate::adapters::{GitRemoteTarget, GithubPagesTarget};
use crate::error::PublishError;
use crate::target::PublishTarget;
use crate::values::ConfigValues;

/// Registering a kind twice.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a publish target of kind {0} is already registered")]
pub struct DuplicateKind(pub String);

/// A configured target's settings as read back from the publish state, checked
/// against its schema, and the name worked out from them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Restored {
    /// What the settings form starts with; see [`ConfigSchema::restore`](crate::ConfigSchema::restore).
    pub values: ConfigValues,
    /// [`PublishTarget::describe`] of `values`. The name stored in the file is
    /// never shown: it could name another destination than the settings do.
    pub title: String,
}

/// The targets a host can publish to, in the order they were added.
#[derive(Default)]
pub struct Registry {
    targets: Vec<Arc<dyn PublishTarget>>,
}

impl Registry {
    /// A registry with no targets.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The targets Pica ships: a Git remote and the GitHub docs site.
    #[must_use]
    pub fn builtin() -> Self {
        Self {
            targets: vec![Arc::new(GitRemoteTarget), Arc::new(GithubPagesTarget)],
        }
    }

    /// Adds a target.
    ///
    /// # Errors
    ///
    /// [`DuplicateKind`] when its kind is already registered; the registry is
    /// unchanged.
    pub fn register(&mut self, target: Arc<dyn PublishTarget>) -> Result<(), DuplicateKind> {
        if self.get(target.kind()).is_some() {
            return Err(DuplicateKind(target.kind().to_owned()));
        }
        self.targets.push(target);
        Ok(())
    }

    /// The target of this kind.
    #[must_use]
    pub fn get(&self, kind: &str) -> Option<&Arc<dyn PublishTarget>> {
        self.targets.iter().find(|target| target.kind() == kind)
    }

    /// Every target, in registration order.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<dyn PublishTarget>> {
        self.targets.iter()
    }

    /// The settings `stored` for a target of `kind`, made safe to start a form
    /// with, and the title they describe.
    ///
    /// # Errors
    ///
    /// [`PublishError::UnknownTarget`] and [`PublishError::Config`] when the
    /// stored settings do not fit the target's schema.
    pub fn restore(&self, kind: &str, stored: &ConfigValues) -> Result<Restored, PublishError> {
        let target = self
            .get(kind)
            .ok_or_else(|| PublishError::UnknownTarget(kind.to_owned()))?;
        let values = target.schema().restore(stored)?;
        Ok(Restored {
            title: target.describe(&values),
            values,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_registry_holds_the_two_first_adapters() {
        let registry = Registry::builtin();
        let kinds: Vec<_> = registry.iter().map(|target| target.kind()).collect();
        assert_eq!(kinds, ["git-remote", "github-pages"]);
        assert!(registry.get("git-remote").is_some());
        assert!(registry.get("hugo").is_none());
    }

    #[test]
    fn a_forged_git_remote_is_titled_by_where_it_really_goes() {
        let registry = Registry::builtin();
        let mut stored = ConfigValues::new();
        stored.set_text("remote", "/srv/别处 🙂/site.git");
        stored.set_text("branch", "gh-pages");
        stored.set_flag("force", true);
        let restored = registry.restore("git-remote", &stored).expect("valid");
        assert_eq!(restored.title, "/srv/别处 🙂/site.git:gh-pages");
        assert!(!restored.values.flag("force"));
        assert!(matches!(
            registry.restore("hugo", &stored),
            Err(PublishError::UnknownTarget(_))
        ));
        stored.set_text("theme", "neon");
        assert!(matches!(
            registry.restore("git-remote", &stored),
            Err(PublishError::Config(_))
        ));
    }

    #[test]
    fn a_kind_cannot_be_registered_twice() {
        let mut registry = Registry::builtin();
        let error = registry
            .register(Arc::new(GitRemoteTarget))
            .expect_err("duplicate");
        assert_eq!(error, DuplicateKind("git-remote".to_owned()));
        assert_eq!(registry.iter().count(), 2);
    }
}
