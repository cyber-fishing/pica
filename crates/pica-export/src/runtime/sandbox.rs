//! The private world an export's child processes live in.
//!
//! Neither Pandoc nor Typst may see the user's home, config, data or cache
//! directories (templates, fonts, filters, packages), the user's `PATH` or any
//! other inherited variable. Every child starts with an empty environment plus
//! the allow-list built here, inside a directory that is removed afterwards.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use crate::error::ExportError;

/// Variables every child gets, pointing into the private directory.
const HOME_VARIABLES: [&str; 3] = ["HOME", "USERPROFILE", "APPDATA"];
const CONFIG_VARIABLES: [&str; 1] = ["XDG_CONFIG_HOME"];
const DATA_VARIABLES: [&str; 2] = ["XDG_DATA_HOME", "LOCALAPPDATA"];
const CACHE_VARIABLES: [&str; 1] = ["XDG_CACHE_HOME"];
const TEMP_VARIABLES: [&str; 3] = ["TMPDIR", "TEMP", "TMP"];

/// A proxy nothing listens on: every network attempt of a child fails at once.
const DEAD_PROXY: &str = "http://127.0.0.1:9";

/// A throw-away home for the children of one export.
#[derive(Debug)]
pub(crate) struct PrivateWorld {
    dir: TempDir,
}

impl PrivateWorld {
    pub(crate) fn new() -> Result<Self, ExportError> {
        let dir = tempfile::Builder::new()
            .prefix(".pica-export-env-")
            .tempdir()
            .map_err(|error| ExportError::io("creating the private export directory", error))?;
        let world = Self { dir };
        for name in [
            "home",
            "config",
            "data",
            "cache",
            "tmp",
            "work",
            "root",
            "packages",
            "pkg-cache",
        ] {
            std::fs::create_dir(world.path(name))
                .map_err(|error| ExportError::io("creating the private export directory", error))?;
        }
        Ok(world)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The empty working directory of every child.
    pub(crate) fn work_dir(&self) -> PathBuf {
        self.path("work")
    }

    /// An empty directory to compile in when the export brings no resources.
    pub(crate) fn empty_root(&self) -> PathBuf {
        self.path("root")
    }

    /// An empty directory Typst may treat as its local package store.
    pub(crate) fn package_dir(&self) -> PathBuf {
        self.path("packages")
    }

    /// An empty directory Typst may treat as its package download cache.
    pub(crate) fn package_cache_dir(&self) -> PathBuf {
        self.path("pkg-cache")
    }

    /// The complete environment of a child whose only `PATH` entry is
    /// `tool_dir`. When `typst` is set the Typst package variables are added
    /// and point at empty directories, so an `@preview` import cannot resolve.
    pub(crate) fn environment(&self, tool_dir: &Path, typst: bool) -> Vec<(OsString, OsString)> {
        let mut vars: Vec<(OsString, OsString)> = Vec::new();
        let mut point = |names: &[&str], dir: PathBuf| {
            for name in names {
                vars.push(((*name).into(), dir.clone().into_os_string()));
            }
        };
        point(&HOME_VARIABLES, self.path("home"));
        point(&CONFIG_VARIABLES, self.path("config"));
        point(&DATA_VARIABLES, self.path("data"));
        point(&CACHE_VARIABLES, self.path("cache"));
        point(&TEMP_VARIABLES, self.path("tmp"));
        if typst {
            point(&["TYPST_PACKAGE_PATH"], self.package_dir());
            point(&["TYPST_PACKAGE_CACHE_PATH"], self.package_cache_dir());
        }
        // Empty package directories alone do not stop Typst from downloading
        // `@preview` packages, and Pandoc fetches remote resources it is
        // handed; a dead proxy stops every child from reaching the network.
        for name in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
            vars.push((name.into(), DEAD_PROXY.into()));
        }
        vars.push(("PATH".into(), tool_dir.as_os_str().to_owned()));
        vars.push(("LANG".into(), "en_US.UTF-8".into()));
        // Windows cannot load its system libraries without this one.
        if cfg!(windows)
            && let Some(root) = std::env::var_os("SystemRoot")
        {
            vars.push(("SystemRoot".into(), root));
        }
        vars
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_environment_is_private_and_free_of_inherited_variables() {
        let world = PrivateWorld::new().unwrap();
        let vars = world.environment(Path::new("/runtime/bin"), true);
        let get = |name: &str| {
            vars.iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| PathBuf::from(value))
        };
        let private = world.dir.path();
        for name in [
            "HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_CACHE_HOME",
            "TMPDIR",
            "TYPST_PACKAGE_PATH",
            "TYPST_PACKAGE_CACHE_PATH",
        ] {
            let value = get(name).unwrap();
            assert!(value.starts_with(private), "{name} = {value:?}");
            assert_eq!(std::fs::read_dir(&value).unwrap().count(), 0);
        }
        for name in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
            assert_eq!(get(name).unwrap(), Path::new(DEAD_PROXY));
        }
        assert_eq!(get("PATH").unwrap(), Path::new("/runtime/bin"));
        for inherited in ["PANDOC", "TYPST_FONT_PATHS", "TYPST_ROOT"] {
            assert!(get(inherited).is_none());
        }
        let plain = world.environment(Path::new("/b"), false);
        assert!(plain.iter().all(|(key, _)| key != "TYPST_PACKAGE_PATH"));
        for name in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"] {
            assert!(
                plain
                    .iter()
                    .any(|(key, value)| key == name && value == DEAD_PROXY),
                "{name} missing for a non-Typst child"
            );
        }
    }
}
