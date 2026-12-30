//! The editor's state tree: which panels are open, which one has focus, and the
//! concrete editor data panels draw from.
//!
//! This is plain data. The dock tree (split fractions, tab order, floating
//! windows) lives in the app's `DockState`; the panel objects live in
//! `kairos_editor_component`'s `PanelHost`. `LayoutState` only records the
//! user's open/focus *intent*, and the app reconciles it with the dock every
//! frame.
//!
//! The only writer is [`crate::reduce`]. The UI reads a read-only frame built by
//! `kairos_editor_component` and pushes actions; host-owned resources (console
//! log, future viewport textures) are not state and do not live here.

use std::collections::BTreeSet;

use crate::asset_libraries::AssetLibrariesState;
use crate::external_launchers::ExternalLaunchersState;
use crate::game::GameState;
use crate::panel::{PanelId, PanelInstanceId};
use crate::project::ProjectState;
use crate::source_sync::SourceSyncState;

/// Which panels are open and which panel instance has keyboard/focus.
///
/// This is ordinary app state, not a headless architecture: the dock layout
/// lives in the app/dock crate, while the open/focus intent lives here. The app
/// reconciles the two every frame, so closing a panel or restoring a layout
/// converges without special-case code in the UI.
#[derive(Debug, Default)]
pub struct LayoutState {
    open: BTreeSet<PanelInstanceId>,
    focus: Option<PanelInstanceId>,
    recent: Vec<PanelInstanceId>,
    next_serial: u32,
}

impl LayoutState {
    pub fn contains(&self, id: PanelInstanceId) -> bool {
        self.open.contains(&id)
    }

    pub fn instances(&self) -> impl Iterator<Item = PanelInstanceId> + '_ {
        self.open.iter().copied()
    }

    pub fn preferred(&self, kind: PanelId) -> Option<PanelInstanceId> {
        self.recent
            .iter()
            .rev()
            .copied()
            .find(|id| id.kind == kind)
            .or_else(|| self.instances().find(|id| id.kind == kind))
    }

    pub fn is_open(&self, kind: PanelId) -> bool {
        self.preferred(kind).is_some()
    }

    /// Restore validated layout identities before the host creates panels.
    pub fn restore_instance(&mut self, id: PanelInstanceId) -> bool {
        if !id.kind.allows_multiple() && self.is_open(id.kind) {
            return false;
        }
        self.next_serial = self.next_serial.max(id.serial.saturating_add(1));
        self.open.insert(id)
    }

    pub fn open(&mut self, kind: PanelId) -> PanelInstanceId {
        self.preferred(kind).unwrap_or_else(|| self.create(kind))
    }

    pub(crate) fn create(&mut self, kind: PanelId) -> PanelInstanceId {
        if !kind.allows_multiple()
            && let Some(id) = self.preferred(kind)
        {
            return id;
        }
        loop {
            let id = PanelInstanceId::new(kind, self.next_serial);
            self.next_serial = self.next_serial.wrapping_add(1);
            if self.open.insert(id) {
                return id;
            }
        }
    }

    pub fn close_instance(&mut self, id: PanelInstanceId) {
        self.open.remove(&id);
        self.recent.retain(|other| *other != id);
        if self.focus == Some(id) {
            self.focus = None;
        }
    }

    pub fn close(&mut self, kind: PanelId) {
        if let Some(id) = self.preferred(kind) {
            self.close_instance(id);
        }
    }

    pub fn toggle(&mut self, kind: PanelId) {
        if self.is_open(kind) {
            self.close(kind);
        } else {
            self.open(kind);
        }
    }

    pub fn focus(&self) -> Option<PanelInstanceId> {
        self.focus
    }

    pub fn set_focus(&mut self, focus: Option<PanelInstanceId>) {
        self.focus = focus.filter(|id| self.open.contains(id));
        if let Some(id) = self.focus
            && self.recent.last() != Some(&id)
        {
            self.recent.retain(|other| *other != id);
            self.recent.push(id);
        }
    }
}

/// Concrete editor state: the single tree the UI reads and the reducers write.
///
/// The editor-state slices grow by domain, one field per slice: `layout` records
/// open/focus intent, `project` owns the asset workspace (root, tree, view
/// intent, scan progress). A slice's actions and effects live next to its state
/// in the same crate; the panel UI only ever reads this tree.
#[derive(Debug, Default)]
pub struct EditorState {
    pub layout: LayoutState,
    pub assets: crate::asset_database::AssetDatabase,
    pub selection: crate::selection::SelectionState,
    pub inspector: crate::inspector::InspectorState,
    pub project: ProjectState,
    /// Machine-level opening policy: which program opens each file family, plus
    /// the sniffed applications and a pending chooser choice.
    pub external_launchers: ExternalLaunchersState,
    /// Play-mode intent and the Game panel's render-target size.
    pub game: GameState,
    /// A source-asset conflict question, when the host found one.
    pub source_sync: SourceSyncState,
    /// Asset Libraries the project is bound to and their metadata snapshots.
    /// Editor-only discovery state: never a runtime asset source.
    pub asset_libraries: AssetLibrariesState,
}

impl EditorState {
    pub fn new() -> Self {
        Self::default()
    }
}
