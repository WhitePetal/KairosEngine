//! Shared search lifecycle and post-search locate/reveal for both browsers.
//!
//! The Project panel and the embedded Library Browser present the same search
//! contract over a [`ProjectState`]. This module owns the mutable search state
//! so neither surface can bypass the transition that matters: when the user
//! dismisses a non-empty search, the selected result is located through a
//! [`LocateSink`] and queued for a two-pane reveal. Explicit navigation goes
//! through [`SearchSession::close_for_navigation`] instead and never locates
//! the old selection.

use egui::{Id, Key, Rect, Ui};
use kairos_editor_core::project::search::{SearchQuery, SearchScope};
use kairos_editor_core::project::{NodeId, ProjectState, RelPath};
use kairos_editor_widgets::search::SearchFieldStyle;

use super::browser_reveal::{BrowserReveal, RevealTargets};

/// Where a search dismissal or Frame Selected sends its locate intent.
///
/// The Project panel's adapter emits `ProjectAction::Locate`; the Library
/// Browser's adapter applies `ProjectState::locate` to its local projected
/// state. The session computes the target while reading [`Self::project`],
/// then calls [`Self::locate`] itself, so callers cannot forget the handoff.
pub(crate) trait LocateSink {
    fn project(&self) -> &ProjectState;
    fn locate(&mut self, path: &RelPath);
}

/// UI facts from the search-field phase of one pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SearchFrameOutcome {
    /// The search field owns keyboard focus after this pass.
    pub(crate) field_focused: bool,
    /// Escape was consumed by the search field or by the panel's dismissal.
    pub(crate) escape_handled: bool,
}

#[derive(Default)]
struct SearchState {
    text: String,
    query: SearchQuery,
    scope: SearchScope,
    parsed_for: String,
}

impl SearchState {
    fn new(scope: SearchScope) -> Self {
        Self {
            scope,
            ..Self::default()
        }
    }

    fn is_active(&self) -> bool {
        !self.text.trim().is_empty()
    }

    fn sync(&mut self) {
        if self.parsed_for != self.text {
            self.query = SearchQuery::parse(&self.text);
            self.parsed_for.clone_from(&self.text);
        }
    }

    fn clear(&mut self) {
        self.text.clear();
        self.query = SearchQuery::parse("");
        self.parsed_for.clear();
    }
}

/// Transient state captured before the toolbar draws and consumed once after
/// the toolbar command has run.
#[derive(Default)]
struct FrameState {
    started: bool,
    active_before: bool,
    focused_before: bool,
    escape_pressed: bool,
    ctrl_f: bool,
    dismissed_by_field: bool,
    field_id: Option<Id>,
}

/// Search view state shared by the Project panel and Library Browser.
#[derive(Default)]
pub(crate) struct SearchSession {
    state: SearchState,
    frame: FrameState,
    reveal: BrowserReveal,
}

impl SearchSession {
    pub(crate) fn new(scope: SearchScope) -> Self {
        Self {
            state: SearchState::new(scope),
            frame: FrameState::default(),
            reveal: BrowserReveal::default(),
        }
    }

    pub(crate) fn is_active(&self) -> bool {
        self.state.is_active()
    }

    pub(crate) fn query(&self) -> &SearchQuery {
        &self.state.query
    }

    pub(crate) fn scope(&self) -> SearchScope {
        self.state.scope
    }

    pub(crate) fn set_scope(&mut self, scope: SearchScope) {
        self.state.scope = scope;
    }

    /// Drop all search and reveal state, e.g. when the browser switches to
    /// another library.
    pub(crate) fn reset(&mut self, scope: SearchScope) {
        self.state = SearchState::new(scope);
        self.frame = FrameState::default();
        self.reveal.reset();
    }

    /// Capture per-pass keyboard/focus flags before the toolbar is drawn.
    pub(crate) fn begin_frame(&mut self, ui: &mut Ui, id: Id, modal_owner: bool) {
        self.reveal.begin_frame();
        let ctrl_f = !modal_owner
            && ui.input(|input| {
                (input.modifiers.command || input.modifiers.ctrl) && input.key_pressed(Key::F)
            });
        if ctrl_f {
            ui.memory_mut(|memory| memory.request_focus(id));
        }
        self.frame = FrameState {
            started: true,
            active_before: self.state.is_active(),
            focused_before: ui.memory(|memory| memory.has_focus(id)),
            escape_pressed: ui.input(|input| input.key_pressed(Key::Escape)),
            ctrl_f,
            dismissed_by_field: false,
            field_id: Some(id),
        };
    }

    /// Draw the toolbar search field at `rect`.
    pub(crate) fn show_field(&mut self, ui: &mut Ui, id: Id, style: &SearchFieldStyle, rect: Rect) {
        let _ = kairos_editor_widgets::search::SearchField::new(id, &mut self.state.text, style)
            .placeholder("Search")
            .show(ui, rect);
        self.state.sync();
        if self.frame.ctrl_f {
            // Stored after the field drew: the TextEdit's focus-gain path
            // would otherwise overwrite the cursor range set before the pass.
            super::select_all_search_text(ui, id, self.state.text.chars().count());
        }
        if self.frame.started && self.frame.active_before && !self.state.is_active() {
            // The field's Escape, clear button or deleting the query emptied
            // the filter. This is a user dismissal, not a navigation.
            self.frame.dismissed_by_field = true;
        }
    }

    /// Clear the filter because the surface is navigating somewhere new
    /// (double-click folder, breadcrumb, create, or a tree selection outside
    /// `Selected folder`). Does not locate the old selection.
    pub(crate) fn close_for_navigation(&mut self) {
        self.state.clear();
    }

    /// Finish the pass after the toolbar command has run, handling the panel's
    /// Escape policy and, on a user dismissal, locating the selected result.
    pub(crate) fn finish_frame(
        &mut self,
        ui: &Ui,
        locator: &mut impl LocateSink,
        modal_owner: bool,
        drag_cancelled: bool,
    ) -> SearchFrameOutcome {
        debug_assert!(self.frame.started, "begin_frame must precede finish_frame");
        let field_focused = self
            .frame
            .field_id
            .is_some_and(|id| ui.memory(|memory| memory.has_focus(id)));
        let field_has_focus = self.frame.focused_before || field_focused;
        let mut dismissed = self.frame.dismissed_by_field;
        if self.frame.escape_pressed
            && !modal_owner
            && !drag_cancelled
            && self.is_active()
            && !field_has_focus
        {
            self.state.clear();
            dismissed = true;
        }
        let escape_handled = self.frame.escape_pressed
            && !modal_owner
            && (field_has_focus || self.frame.active_before || drag_cancelled);
        if dismissed {
            self.locate_selection(locator);
        }
        self.frame = FrameState::default();
        SearchFrameOutcome {
            field_focused,
            escape_handled,
        }
    }

    /// Unity's `F = Frame selected`: clear the filter and locate the current
    /// selection in its containing folder.
    pub(crate) fn frame_selection(&mut self, locator: &mut impl LocateSink) -> bool {
        let Some(path) = locator.project().locate_target() else {
            return false;
        };
        self.close_for_navigation();
        locator.locate(&path);
        self.reveal.request_after_actions(path);
        true
    }

    fn locate_selection(&mut self, locator: &mut impl LocateSink) -> bool {
        let Some(path) = locator.project().locate_target() else {
            return false;
        };
        locator.locate(&path);
        self.reveal.request_after_actions(path);
        true
    }

    /// Reveal a path from current browser state in this same pass.
    pub(crate) fn reveal_now(&mut self, path: RelPath) {
        self.reveal.request_now(path);
    }

    pub(crate) fn has_pending_reveal(&self) -> bool {
        self.reveal.has_pending()
    }

    /// Resolve a queued search-exit reveal once the action/state it requested
    /// has landed. Both panes are addressed from the same path.
    pub(crate) fn take_reveal(
        &mut self,
        project: &ProjectState,
        content_items: &[NodeId],
    ) -> RevealTargets {
        self.reveal.take(project, content_items)
    }

    #[cfg(test)]
    pub(crate) fn set_text(&mut self, text: &str) {
        self.state.text = text.to_owned();
        self.state.sync();
    }
}
