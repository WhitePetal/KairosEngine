//! Layout slice reducer: open/close/focus intent.
//!
//! Everything here is pure state. Making the dock and the panel host follow is
//! the app's job (`PanelHost::sync` + the dock tab reconcile); this reducer only
//! decides *what* the layout should be.

use crate::{EditorState, Effect, LayoutAction, LayoutEffect};

pub(super) fn reduce(state: &mut EditorState, action: LayoutAction) -> Vec<Effect> {
    let layout = &mut state.layout;
    let effect = match action {
        LayoutAction::TogglePanel { panel } if !layout.is_open(panel) => LayoutEffect::FocusPanel {
            id: layout.open(panel),
        },
        LayoutAction::FocusPanel { panel } => LayoutEffect::FocusPanel {
            id: layout.open(panel),
        },
        LayoutAction::ShowPanel { panel } => LayoutEffect::ShowPanel {
            id: layout.open(panel),
        },
        LayoutAction::NewInspector => LayoutEffect::ShowPanel {
            id: layout.create(crate::PanelId::INSPECTOR),
        },
        LayoutAction::FocusInstance { id } if layout.contains(id) => {
            LayoutEffect::FocusPanel { id }
        }
        LayoutAction::FocusInstance { .. } => return vec![],
        LayoutAction::CloseInstance { id } => {
            layout.close_instance(id);
            return vec![];
        }
        LayoutAction::ClosePanel { panel } | LayoutAction::TogglePanel { panel } => {
            layout.close(panel);
            return vec![];
        }
    };
    vec![Effect::Layout(effect)]
}
