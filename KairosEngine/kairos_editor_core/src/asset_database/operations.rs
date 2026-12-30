use super::Workspace;
use crate::project::{
    CreateKind, FileName, FsOp, FsOpId, FsOpKind, MovePlan, MoveRefusal, Node, RelPath, plan_move,
};
use crate::{Effect, ProjectEffect};
#[derive(Debug, Default)]
pub struct FileOperations {
    pub next_fs_op: FsOpId,
}

/// Turn a validated operation into host work.
fn push_fs(
    project: &mut Workspace,
    operations: &mut FileOperations,
    kind: FsOpKind,
) -> Vec<Effect> {
    let id = operations.next_fs_op;
    operations.next_fs_op = id.next();
    vec![Effect::Project(ProjectEffect::Fs(FsOp {
        id,
        root: project.root.to_owned(),
        companions: project.file_types.companion_extensions().collect(),
        kind,
    }))]
}

/// The label the error messages use for a directory: the project name for the
/// root, the relative path otherwise.
fn directory_label(project: &Workspace, directory: &RelPath) -> String {
    if directory.is_root() {
        project.name.to_owned()
    } else {
        directory.to_string()
    }
}

pub(crate) fn create_requested(
    project: &mut Workspace,
    operations: &mut FileOperations,
    parent: RelPath,
    name: &str,
    kind: CreateKind,
) -> Vec<Effect> {
    // Stale UI input (the panel's active directory vanished) is dropped, not
    // reported: it is not intent the user can act on.
    if !project.tree.get(&parent).is_some_and(Node::is_folder) {
        return Vec::new();
    }
    let name = match FileName::for_create(name, kind) {
        Ok(name) => name,
        Err(error) => return project.fail(error.message()),
    };
    if project.tree.has_sister(&parent, name.as_str(), None) {
        return project.fail(format!(
            "\"{name}\" already exists in {}",
            directory_label(project, &parent)
        ));
    }
    push_fs(project, operations, FsOpKind::Create { parent, name, kind })
}

pub(crate) fn rename_requested(
    project: &mut Workspace,
    operations: &mut FileOperations,
    path: RelPath,
    name: &str,
) -> Vec<Effect> {
    let Some(node) = project.tree.get(&path) else {
        return Vec::new();
    };
    // The root is the window, not a row: it has no sister set and no row to
    // edit, so a rename of it is stale input rather than intent.
    if path.is_root() {
        return Vec::new();
    }
    let name = match FileName::parse(name) {
        Ok(name) => name,
        Err(error) => return project.fail(error.message()),
    };
    if name.as_str() == node.name() {
        // Renaming to the name it already has is a no-op, not an error: the
        // inline editor is pre-filled, so Enter on an untouched name lands here.
        return Vec::new();
    }
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    // Case-only renames are allowed: `Node::name` is excluded from the sister
    // set, so `READ.png` -> `read.png` is not a collision with itself.
    if project
        .tree
        .has_sister(&parent, name.as_str(), Some(node.name()))
    {
        return project.fail(format!(
            "\"{name}\" already exists in {}",
            directory_label(project, &parent)
        ));
    }
    push_fs(project, operations, FsOpKind::Rename { from: path, name })
}

pub(crate) fn move_requested(
    project: &mut Workspace,
    operations: &mut FileOperations,
    paths: &[RelPath],
    target: RelPath,
) -> Vec<Effect> {
    match plan_move(project.tree, paths, &target) {
        MovePlan::Ready(plan) => push_fs(project, operations, FsOpKind::Move(plan)),
        MovePlan::NoChange => Vec::new(),
        MovePlan::Refused(MoveRefusal::IntoItself(path)) => {
            project.fail(format!("\"{}\" cannot be moved into itself", path.name()))
        }
        MovePlan::Refused(MoveRefusal::NameTaken(path)) => project.fail(format!(
            "\"{}\" already exists in {}",
            path.name(),
            directory_label(project, &target)
        )),
    }
}

/// Ask the host to move the selection to the recycle bin.
///
/// Capture the identities before dispatch. The host checks every entry
/// again before moving any part of the batch to the platform trash.
pub(crate) fn delete_requested(
    records: &super::Records,
    project: &mut Workspace,
    operations: &mut FileOperations,
    paths: &[RelPath],
) -> Vec<Effect> {
    // The root is the project itself: deleting it would leave the panel with no
    // project to show. It is not a row, so this is stale input rather than
    // intent, and is dropped like a path the tree no longer has.
    let paths: Vec<RelPath> = paths
        .iter()
        .filter(|path| !path.is_root())
        .cloned()
        .collect();
    let selected = project.tree.top_level_paths(&paths);
    if selected.is_empty() {
        return Vec::new();
    }
    let mut targets = Vec::with_capacity(selected.len());
    for path in selected {
        if !records.ready() {
            return project.fail("Wait for the project index before deleting.");
        }
        if project.tree.get(&path).is_some_and(Node::is_folder) {
            targets.push(super::DeleteTarget::Folder(path));
        } else {
            let Some(facts) = records.facts(&path) else {
                return project.fail(format!("{path}: missing file record"));
            };
            if facts.metadata_unavailable() {
                return project.fail(format!("{path}: cannot verify file identity"));
            }
            targets.push(super::DeleteTarget::File(path, facts.asset.clone()));
        }
    }
    push_fs(project, operations, FsOpKind::TrashProject { targets })
}
