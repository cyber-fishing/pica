//! Pure planning of drag-and-drop moves inside the workspace.

use pica_workspace::WorkspacePath;

use super::names::join_name;

/// Why a move target is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MoveRefusal {
    /// The entry was dropped onto itself.
    Itself,
    /// The target is the entry's current parent: nothing would change.
    SameParent,
    /// The target lies inside the entry being moved.
    Descendant,
}

/// The workspace-relative path `from` would have after moving into `target`
/// (`None` is the workspace root), keeping its file name.
pub(super) fn plan_move(
    from: &WorkspacePath,
    target: Option<&WorkspacePath>,
) -> Result<String, MoveRefusal> {
    if let Some(target) = target {
        if target == from {
            return Err(MoveRefusal::Itself);
        }
        if target.rebase(from, from).is_some() {
            return Err(MoveRefusal::Descendant);
        }
    }
    if from.parent().as_ref() == target {
        return Err(MoveRefusal::SameParent);
    }
    Ok(join_name(target, from.file_name()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pica_workspace::{WorkspaceConfig, WorkspaceSession};

    fn paths(names: &[&str]) -> (tempfile::TempDir, Vec<WorkspacePath>) {
        let dir = tempfile::tempdir().expect("temp dir");
        let session =
            WorkspaceSession::open(dir.path(), WorkspaceConfig::default()).expect("workspace");
        let paths = names
            .iter()
            .map(|name| session.resolve(name).expect("path"))
            .collect();
        (dir, paths)
    }

    #[test]
    fn a_move_keeps_the_file_name_under_the_new_parent() {
        let (_dir, p) = paths(&["笔记 本/报告 🙂.md", "资料 box", "资料 box/子/x"]);
        assert_eq!(
            plan_move(&p[0], Some(&p[1])).as_deref(),
            Ok("资料 box/报告 🙂.md")
        );
        assert_eq!(plan_move(&p[0], None).as_deref(), Ok("报告 🙂.md"));
        assert_eq!(plan_move(&p[1], Some(&p[2])), Err(MoveRefusal::Descendant));
    }

    #[test]
    fn moves_onto_itself_the_current_parent_or_a_descendant_are_refused() {
        let (_dir, p) = paths(&["a b", "a b/c.md", "a b/sub", "a b/sub/deep", "top.md"]);
        assert_eq!(plan_move(&p[0], Some(&p[0])), Err(MoveRefusal::Itself));
        assert_eq!(plan_move(&p[0], Some(&p[3])), Err(MoveRefusal::Descendant));
        assert_eq!(plan_move(&p[1], Some(&p[0])), Err(MoveRefusal::SameParent));
        assert_eq!(plan_move(&p[4], None), Err(MoveRefusal::SameParent));
        assert!(plan_move(&p[1], None).is_ok());
    }

    #[test]
    fn a_sibling_whose_name_shares_a_prefix_is_not_a_descendant() {
        let (_dir, p) = paths(&["notes", "notes-old"]);
        assert_eq!(
            plan_move(&p[0], Some(&p[1])).as_deref(),
            Ok("notes-old/notes")
        );
    }
}
