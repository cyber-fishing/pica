use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pica_mcp::{McpServer, ServerConfig};
use pica_settings::McpSettings;
use pica_workspace::{WorkspaceConfig, WorkspaceError, WorkspaceSession};

use super::map_write_mode;

/// Canonical identity for one open workspace root.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct WorkspaceRootKey(PathBuf);

impl WorkspaceRootKey {
    fn canonical(path: &Path) -> Result<Self, String> {
        let canonical =
            std::fs::canonicalize(path).map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(Self(canonical))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RootOpenError {
    OverlappingWorkspace {
        existing: PathBuf,
        candidate: PathBuf,
    },
    Workspace(String),
}

impl std::fmt::Display for RootOpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OverlappingWorkspace {
                existing,
                candidate,
            } => write!(
                f,
                "Cannot open {} because it overlaps open workspace {}",
                candidate.display(),
                existing.display()
            ),
            Self::Workspace(message) => f.write_str(message),
        }
    }
}

fn roots_overlap(a: &Path, b: &Path) -> bool {
    if a == b {
        return false;
    }
    a.starts_with(b) || b.starts_with(a)
}

struct SharedWorkspaceHost {
    root: WorkspaceRootKey,
    mcp: McpServer,
    refcount: usize,
}

impl SharedWorkspaceHost {
    fn open(root: &Path, mcp_settings: &McpSettings) -> Result<Self, WorkspaceError> {
        let key =
            WorkspaceRootKey(std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf()));
        let session = WorkspaceSession::open(key.path(), WorkspaceConfig::default())?;
        let config = ServerConfig {
            mode: map_write_mode(mcp_settings.write_mode),
            ..ServerConfig::default()
        };
        let mut mcp = McpServer::new(session, config);
        mcp.enable_live();
        mcp.set_agent_review(mcp_settings.allow_agent_review);
        Ok(Self {
            root: key,
            mcp,
            refcount: 1,
        })
    }
}

#[derive(Default)]
struct WorkspacePool {
    hosts: BTreeMap<WorkspaceRootKey, SharedWorkspaceHost>,
}

impl WorkspacePool {
    fn attach(
        &mut self,
        path: &Path,
        mcp_settings: &McpSettings,
    ) -> Result<WorkspaceRootKey, RootOpenError> {
        let key = WorkspaceRootKey::canonical(path).map_err(RootOpenError::Workspace)?;
        if let Some(existing) = self.hosts.get_mut(&key) {
            existing.refcount = existing.refcount.saturating_add(1);
            return Ok(key);
        }
        for existing_key in self.hosts.keys() {
            if roots_overlap(existing_key.path(), key.path()) {
                return Err(RootOpenError::OverlappingWorkspace {
                    existing: existing_key.path().to_path_buf(),
                    candidate: key.path().to_path_buf(),
                });
            }
        }
        let host = SharedWorkspaceHost::open(key.path(), mcp_settings)
            .map_err(|err| RootOpenError::Workspace(err.to_string()))?;
        self.hosts.insert(key.clone(), host);
        Ok(key)
    }

    fn detach(&mut self, key: &WorkspaceRootKey) {
        let remove = if let Some(host) = self.hosts.get_mut(key) {
            host.refcount = host.refcount.saturating_sub(1);
            host.refcount == 0
        } else {
            false
        };
        if remove {
            self.hosts.remove(key);
        }
    }

    fn get(&self, key: &WorkspaceRootKey) -> Option<&SharedWorkspaceHost> {
        self.hosts.get(key)
    }
}

#[test]
fn workspace_pool_shares_same_root_allows_disjoint_and_rejects_overlap() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = dir.path().join("alpha");
    let child = a.join("nested");
    let b = dir.path().join("beta");
    std::fs::create_dir_all(&child).expect("mkdir");
    std::fs::create_dir_all(&b).expect("mkdir");

    let mut pool = WorkspacePool::default();
    let mcp = McpSettings::default();
    let ka = pool.attach(&a, &mcp).expect("open alpha");
    let host = pool.get(&ka).expect("host");
    assert_eq!(host.refcount, 1);
    assert_eq!(host.root, ka);
    assert_eq!(host.mcp.workspace().root(), ka.path());
    let ka2 = pool.attach(&a, &mcp).expect("reattach alpha");
    assert_eq!(ka, ka2);
    assert_eq!(pool.get(&ka).expect("host").refcount, 2);
    let overlap = pool.attach(&child, &mcp);
    assert!(matches!(
        overlap,
        Err(RootOpenError::OverlappingWorkspace { .. })
    ));
    let kb = pool.attach(&b, &mcp).expect("open beta");
    assert_ne!(ka, kb);
    pool.detach(&ka);
    assert!(pool.get(&ka).is_some());
    pool.detach(&ka);
    assert!(pool.get(&ka).is_none());
}
