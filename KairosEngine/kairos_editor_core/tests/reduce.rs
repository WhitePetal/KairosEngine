//! Layout slice: actions are the only way the layout changes.

// Link the crates whose file-family declarations the builtin view collects.
use kairos_engine as _;

use kairos_editor_core::{
    Action, EditorState, Effect, LayoutAction, LayoutEffect, PanelId, PanelInstanceId, reduce,
};

const SCENE: PanelId = PanelId("scene");
const CONSOLE: PanelId = PanelId("console");

fn show(panel: PanelId) -> Action {
    Action::Layout(LayoutAction::ShowPanel { panel })
}

fn close(panel: PanelId) -> Action {
    Action::Layout(LayoutAction::ClosePanel { panel })
}

fn toggle(panel: PanelId) -> Action {
    Action::Layout(LayoutAction::TogglePanel { panel })
}

#[test]
fn show_and_close_are_idempotent() {
    let mut state = EditorState::new();

    reduce(&mut state, show(SCENE));
    reduce(&mut state, show(SCENE));
    assert!(state.layout.is_open(SCENE));

    reduce(&mut state, close(SCENE));
    reduce(&mut state, close(SCENE));
    assert!(!state.layout.is_open(SCENE));
}

#[test]
fn toggle_flips_the_open_flag_and_focuses_when_opening() {
    let mut state = EditorState::new();

    assert_eq!(
        reduce(&mut state, toggle(CONSOLE)),
        vec![Effect::Layout(LayoutEffect::FocusPanel {
            id: PanelInstanceId::new(CONSOLE, 0)
        })]
    );
    assert!(state.layout.is_open(CONSOLE));

    assert!(reduce(&mut state, toggle(CONSOLE)).is_empty());
    assert!(!state.layout.is_open(CONSOLE));
}

#[test]
fn show_and_focus_return_host_placement_effects() {
    let mut state = EditorState::new();

    assert_eq!(
        reduce(&mut state, show(SCENE)),
        vec![Effect::Layout(LayoutEffect::ShowPanel {
            id: PanelInstanceId::new(SCENE, 0)
        })]
    );

    assert_eq!(
        reduce(
            &mut state,
            Action::Layout(LayoutAction::FocusPanel { panel: CONSOLE })
        ),
        vec![Effect::Layout(LayoutEffect::FocusPanel {
            id: PanelInstanceId::new(CONSOLE, 1)
        })]
    );
    assert!(state.layout.is_open(CONSOLE));
}

#[test]
fn focus_ensures_the_panel_is_open() {
    let mut state = EditorState::new();

    reduce(
        &mut state,
        Action::Layout(LayoutAction::FocusPanel { panel: SCENE }),
    );

    assert!(state.layout.is_open(SCENE));
}

#[test]
fn closing_the_focused_panel_clears_focus() {
    let mut state = EditorState::new();
    reduce(&mut state, show(SCENE));
    state
        .layout
        .set_focus(Some(state.layout.preferred(SCENE).unwrap()));

    reduce(&mut state, close(SCENE));

    assert_eq!(state.layout.focus(), None);
}

#[test]
fn inspector_restore_and_recent_focus_are_instance_scoped() {
    let mut state = EditorState::new();
    let first = PanelInstanceId::new(PanelId::INSPECTOR, 47);
    assert!(state.layout.restore_instance(first));
    let scene = state.layout.open(SCENE);
    assert!(
        !state
            .layout
            .restore_instance(PanelInstanceId::new(SCENE, 65))
    );
    let Some(Effect::Layout(LayoutEffect::ShowPanel { id: second })) =
        reduce(&mut state, Action::Layout(LayoutAction::NewInspector)).pop()
    else {
        panic!()
    };
    assert_ne!(second, first);
    state.layout.set_focus(Some(second));
    state.layout.set_focus(Some(scene));
    assert_eq!(
        reduce(&mut state, show(PanelId::INSPECTOR)),
        vec![Effect::Layout(LayoutEffect::ShowPanel { id: second })]
    );
    reduce(&mut state, close(PanelId::INSPECTOR));
    assert_eq!(state.layout.preferred(PanelId::INSPECTOR), Some(first));
    assert!(
        reduce(
            &mut state,
            Action::Layout(LayoutAction::FocusInstance { id: second })
        )
        .is_empty()
    );
}
