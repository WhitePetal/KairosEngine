//! Move planning: whether a selection can move to a folder, and what the
//! gesture means after normalization.
//!
//! The panel has to answer before it asks the reducer: is this hovered folder a
//! legal drop target, does releasing need the blocking dialog, and which sources
//! survive the gesture's normalization? The reducer has to ask again against
//! its current tree because drag state may be one scan old. Those are the same
//! questions; [`plan_move`] is their one answer.
//!
//! A plan is relative to the [`ProjectTree`] passed in, not a standing promise:
//! after a rescan the reducer plans again rather than trusting the panel's
//! snapshot.

use super::{Node, ProjectTree, RelPath};

/// A move whose sources were normalized and checked against one tree snapshot.
///
/// Only [`plan_move`] constructs one; the fields are private. It proves the
/// checked conditions for that snapshot, not that a later scan leaves them
/// true.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Move {
    from: Vec<RelPath>,
    to: RelPath,
}

impl Move {
    /// The entries the host will move, in request order.
    pub fn from(&self) -> &[RelPath] {
        &self.from
    }

    /// The directory that receives them.
    pub fn to(&self) -> &RelPath {
        &self.to
    }

    /// The normalized source list and destination, consuming the plan.
    pub fn into_parts(self) -> (Vec<RelPath>, RelPath) {
        (self.from, self.to)
    }
}

/// Why a proposed move cannot become host work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MoveRefusal {
    /// The target is the entry itself or inside it.
    IntoItself(RelPath),
    /// This source's name is already used directly inside the target.
    NameTaken(RelPath),
}

/// What should happen with one proposed move against the current tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MovePlan {
    /// Normalized sources and destination, ready to ask the host.
    Ready(Move),
    /// Nothing to do: the destination is not a folder, no source survives
    /// normalization, or every source already sits directly inside the target.
    NoChange,
    /// The move is blocked until the condition named by the refusal changes.
    Refused(MoveRefusal),
}

/// Whether a hovered folder should be drawn as an accepted drop target.
///
/// `sources` is the drag's normalized list (the caller got it from
/// [`ProjectTree::top_level_paths`] for the same snapshot), so this avoids the
/// full planning work and allocation of [`plan_move`]. A name collision still
/// highlights: the blocking dialog belongs to the release. Self-nesting and a
/// selection already in the target do not.
pub fn accepts_drop(tree: &ProjectTree, sources: &[RelPath], target: &RelPath) -> bool {
    if !tree.get(target).is_some_and(Node::is_folder) {
        return false;
    }
    if sources.is_empty() || self_nesting(sources, target).is_some() {
        return false;
    }
    sources.iter().any(|source| !already_inside(source, target))
}

/// The first source whose subtree contains the target, if any.
fn self_nesting<'a>(sources: &'a [RelPath], target: &RelPath) -> Option<&'a RelPath> {
    sources.iter().find(|source| target.is_under(source))
}

/// Whether `path` already sits directly inside `target`.
fn already_inside(path: &RelPath, target: &RelPath) -> bool {
    path.parent().as_ref() == Some(target)
}

/// Plan one move of `paths` into the directory `target`.
///
/// Paths the tree no longer has and entries contained by another selected
/// entry are dropped. Entries already directly inside the target are no-ops
/// and are dropped before collision checks, so they cannot block the rest of a
/// mixed selection. The checks are intentionally in this order: self-nesting
/// first, then the no-op filter, then same-name collisions.
pub fn plan_move(tree: &ProjectTree, paths: &[RelPath], target: &RelPath) -> MovePlan {
    if !tree.get(target).is_some_and(Node::is_folder) {
        return MovePlan::NoChange;
    }
    let selected = tree.top_level_paths(paths);
    if selected.is_empty() {
        return MovePlan::NoChange;
    }
    // Moving a folder into its own subtree would destroy it: the OS reports
    // either an error or (on some platforms) succeeds halfway, and either way
    // the result is not what the user can have meant.
    if let Some(path) = self_nesting(&selected, target) {
        return MovePlan::Refused(MoveRefusal::IntoItself(path.clone()));
    }
    // Entries already directly inside the target are no-ops in a mixed
    // selection (search results can select a target child and an entry from
    // elsewhere together). Drop them before the collision checks so a target
    // child does not collide with itself and block the real moves; an entirely
    // in-place selection then has nothing left to do.
    let selected: Vec<RelPath> = selected
        .into_iter()
        .filter(|path| !already_inside(path, target))
        .collect();
    if selected.is_empty() {
        return MovePlan::NoChange;
    }
    for path in &selected {
        if tree.has_sister(target, path.name(), None) {
            return MovePlan::Refused(MoveRefusal::NameTaken(path.clone()));
        }
    }
    MovePlan::Ready(Move {
        from: selected,
        to: target.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{NodeKind, ScanEntry};

    fn rel(path: &str) -> RelPath {
        RelPath::parse(path).expect("test path is canonical")
    }

    fn tree() -> ProjectTree {
        let entries = [
            ("res", NodeKind::Folder),
            ("res/a.png", NodeKind::File),
            ("res/b.png", NodeKind::File),
            ("res/models", NodeKind::Folder),
            ("res/models/a.png", NodeKind::File),
            ("Library", NodeKind::Folder),
        ];
        let entries: Vec<ScanEntry> = entries
            .into_iter()
            .map(|(path, kind)| ScanEntry {
                path: rel(path),
                kind,
            })
            .collect();
        let mut tree = ProjectTree::default();
        tree.assemble(&entries, &[], false);
        tree
    }

    fn ready(plan: MovePlan) -> Move {
        match plan {
            MovePlan::Ready(move_plan) => move_plan,
            other => panic!("expected a ready move, got {other:?}"),
        }
    }

    #[test]
    fn ready_normalizes_nested_and_in_place_sources() {
        let tree = tree();
        let move_plan = ready(plan_move(
            &tree,
            &[
                rel("res/models"),
                rel("res/models/a.png"),
                rel("Library"),
                rel("gone"),
            ],
            &rel("res"),
        ));
        assert_eq!(move_plan.from(), &[rel("Library")]);
        assert_eq!(move_plan.to(), &rel("res"));

        let move_plan = ready(plan_move(
            &tree,
            &[rel("res/a.png"), rel("res/models"), rel("res/models/a.png")],
            &rel("Library"),
        ));
        assert_eq!(move_plan.from(), &[rel("res/a.png"), rel("res/models")]);
        assert_eq!(move_plan.to(), &rel("Library"));
    }

    #[test]
    fn refuses_a_target_inside_a_source() {
        let tree = tree();
        assert_eq!(
            plan_move(&tree, &[rel("res")], &rel("res/models")),
            MovePlan::Refused(MoveRefusal::IntoItself(rel("res")))
        );
        assert_eq!(
            plan_move(&tree, &[rel("res/models")], &rel("res/models")),
            MovePlan::Refused(MoveRefusal::IntoItself(rel("res/models")))
        );
    }

    #[test]
    fn refuses_a_name_taken_in_the_target() {
        let tree = tree();
        assert_eq!(
            plan_move(&tree, &[rel("res/a.png")], &rel("res/models")),
            MovePlan::Refused(MoveRefusal::NameTaken(rel("res/a.png")))
        );
    }

    #[test]
    fn no_change_covers_missing_and_in_place_sources() {
        let tree = tree();
        assert_eq!(plan_move(&tree, &[], &rel("Library")), MovePlan::NoChange);
        assert_eq!(
            plan_move(&tree, &[rel("res/a.png")], &rel("res")),
            MovePlan::NoChange,
            "a source already directly inside the target is a no-op"
        );
        assert_eq!(
            plan_move(&tree, &[rel("gone")], &rel("Library")),
            MovePlan::NoChange
        );
        assert_eq!(
            plan_move(&tree, &[rel("res/a.png")], &rel("res/b.png")),
            MovePlan::NoChange,
            "a file cannot be a destination"
        );
        assert_eq!(
            plan_move(&tree, &[rel("res/a.png")], &rel("missing")),
            MovePlan::NoChange
        );
    }

    #[test]
    fn hover_accepts_ready_and_colliding_targets_but_not_noops_or_nesting() {
        let tree = tree();
        assert!(accepts_drop(&tree, &[rel("res/a.png")], &rel("Library")));
        assert!(
            accepts_drop(&tree, &[rel("res/a.png")], &rel("res/models")),
            "a collision highlights and opens its dialog only on release"
        );
        assert!(!accepts_drop(&tree, &[rel("res")], &rel("res/models")));
        assert!(!accepts_drop(&tree, &[rel("res/a.png")], &rel("res")));
        assert!(!accepts_drop(&tree, &[rel("res/a.png")], &rel("res/b.png")));
        assert!(!accepts_drop(&tree, &[], &rel("Library")));
    }
}
