//! The set of known targets.

use std::sync::Arc;

use crate::adapters::{GitRemoteTarget, GithubPagesTarget};
use crate::target::PublishTarget;

/// Registering a kind twice.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a publish target of kind {0} is already registered")]
pub struct DuplicateKind(pub String);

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
    fn a_kind_cannot_be_registered_twice() {
        let mut registry = Registry::builtin();
        let error = registry
            .register(Arc::new(GitRemoteTarget))
            .expect_err("duplicate");
        assert_eq!(error, DuplicateKind("git-remote".to_owned()));
        assert_eq!(registry.iter().count(), 2);
    }
}
