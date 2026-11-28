//! Finding the `pica` command-line binary that answers git's HTTPS prompts. It
//! sits beside the running application: `Contents/MacOS/pica` in the macOS
//! bundle, `target/<profile>/pica` in a development build. Without it no
//! credentials are handed to git, and an HTTPS push asks the user to sign in
//! with git instead.

use std::path::{Path, PathBuf};

/// The helper's file name, without the platform's executable suffix.
const HELPER: &str = "pica";

/// The helper beside the running executable, when it is there.
#[must_use]
pub(crate) fn askpass_program() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    askpass_in(executable.parent()?)
}

/// The helper inside `directory`, when it exists as a file.
#[must_use]
pub(crate) fn askpass_in(directory: &Path) -> Option<PathBuf> {
    let program = directory.join(format!("{HELPER}{}", std::env::consts::EXE_SUFFIX));
    program.is_file().then_some(program)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_helper_is_found_beside_the_executable_with_any_name() {
        let dir = tempfile::tempdir().expect("temp dir");
        let folder = dir.path().join("程序 目录 🙂");
        std::fs::create_dir(&folder).expect("folder");
        assert_eq!(askpass_in(&folder), None, "no helper yet");
        let helper = folder.join(format!("pica{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&helper, "#!/bin/sh\n").expect("helper");
        assert_eq!(askpass_in(&folder), Some(helper));
    }

    #[test]
    fn a_folder_named_like_the_helper_is_not_the_helper() {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(dir.path().join("pica")).expect("folder named pica");
        assert_eq!(askpass_in(dir.path()), None);
    }
}
