//! Shared two-pane reveal queue for both browsers.
//!
//! A reveal is one path, never a tree-only or content-only scroll request: the
//! queue resolves it to both visible rows once the state it targets has landed.
//! Requests made from current state are consumed in the same pass; requests
//! waiting for an emitted action/reducer update are consumed on the next pass.

use kairos_editor_core::project::{NodeId, ProjectState, RelPath};

/// The tree and content rows a pending reveal resolves to for this pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RevealTargets {
    pub(crate) tree: Option<NodeId>,
    pub(crate) content: Option<NodeId>,
}

struct PendingReveal {
    ready_after: u64,
    path: RelPath,
}

/// Per-browser reveal state.
#[derive(Default)]
pub(crate) struct BrowserReveal {
    serial: u64,
    pending: Option<PendingReveal>,
}

impl BrowserReveal {
    /// Start a new browser pass (increments the pass counter).
    pub(crate) fn begin_frame(&mut self) {
        self.serial = self.serial.wrapping_add(1);
    }

    /// Reveal a path whose row/cell is already reflected by the current model.
    pub(crate) fn request_now(&mut self, path: RelPath) {
        self.pending = Some(PendingReveal {
            ready_after: self.serial,
            path,
        });
    }

    /// Reveal a path after an emitted action has been applied between passes.
    pub(crate) fn request_after_actions(&mut self, path: RelPath) {
        self.pending = Some(PendingReveal {
            ready_after: self.serial.wrapping_add(1),
            path,
        });
    }

    pub(crate) fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn reset(&mut self) {
        self.pending = None;
    }

    /// Resolve the ready reveal to both panes. A vanished path is dropped; a
    /// path absent from the current content list reveals only its tree row.
    pub(crate) fn take(
        &mut self,
        project: &ProjectState,
        content_items: &[NodeId],
    ) -> RevealTargets {
        let Some(pending) = self.pending.as_ref() else {
            return RevealTargets::default();
        };
        if pending.ready_after > self.serial {
            return RevealTargets::default();
        }
        let Some(PendingReveal { path, .. }) = self.pending.take() else {
            return RevealTargets::default();
        };
        let Some(tree) = project.tree.find(&path) else {
            return RevealTargets::default();
        };
        let content = content_items
            .iter()
            .copied()
            .find(|id| project.tree.node(*id).is_some_and(|node| node.path == path));
        RevealTargets {
            tree: Some(tree),
            content,
        }
    }
}
