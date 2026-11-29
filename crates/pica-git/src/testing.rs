//! Test support for crates that run Pica's Git code: the stand-in program that
//! pushes through `send-pack`. Compiled only with the `test-support` feature (or
//! for this crate's own tests), never into a product build.

use std::path::PathBuf;

/// The push shim, `tests/support/git-push-shim.sh` (see its header). Pass it to
/// [`GitConfig::new`](crate::GitConfig::new) as the program: every git command
/// then runs as the system `git` would, except that a push runs `send-pack`.
/// A `send-pack` the code under test asks for itself (the `send-pack` push
/// command) runs as asked, but only against a local remote.
#[must_use]
pub fn push_shim() -> PathBuf {
    PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/support/git-push-shim.sh"
    ))
}
