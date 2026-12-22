//! A compact horizontal slider (the Project content pane's icon-size zoom).
//!
//! Contract and behaviour are specified in
//! `docs/plan/project-panel/content-toolbar.md` (§3.2). The widget is a plain
//! normalised `f32` in `0..=1`: the panel maps that onto the icon size and owns
//! what the ends mean, so no domain type reaches this module.
//!
//! # Geometry
//!
//! The caller lays out the slot (`rect`); the style's `hit_height` is the
//! centred band inside it that actually senses the pointer. A status bar row
//! can be taller than the comfortable grab band. The track spans the full
//! width and is `track_height` high, centred vertically; the round handle
//! (`handle_radius`) is centred on the track and travels between
//! `rect.left() + handle_radius` and `rect.right() - handle_radius`, so it
//! stays fully inside the slot at both ends. Pixels to the left of that travel
//! clamp to exactly `0.0` and pixels to the right to exactly `1.0`, which is
//! what makes the left end — the Project list mode — exact rather than
//! "nearly zero". The track segment left of the handle's centre uses
//! `track_active`; the rest uses `track`.
//!
//! # Values and gestures
//!
//! The bound value is normalised to `0..=1` on every pass (NaN becomes `0.0`);
//! normalising an out-of-range or NaN input writes the value back and counts as
//! a change, so callers never keep a value the widget has already clamped.
//! [`SliderOutput::changed`] is true only when the stored value actually differs
//! from its value at the start of the pass — a press on the current position, a
//! key at the end stop, or a drag past an end changes nothing.
//!
//! - A primary press anywhere on the track jumps the handle there immediately
//!   (a click is just a press and release at one point), and holding the button
//!   moves the value continuously, even after the pointer leaves the slot.
//! - While focused, Left/Right step by `0.05` and Home/End jump to `0.0`/`1.0`.
//!   Pressing or clicking the slider makes it the keyboard focus unit; the
//!   arrow keys are locked to the slider so they do not walk egui's focus.
//! - Hovering, pressing or dragging paints the handle with `handle_hover`.
//! - A double click is only reported ([`SliderOutput::double_clicked`]); the
//!   widget never resets its value. Whatever the first click's press did is a
//!   normal click-to-jump; the second press lands on the same position and
//!   therefore changes nothing. The panel decides to restore its default.
//!
//! `drag_started`/`drag_stopped` are egui's primary-button drag flags: they
//! fire once the pointer has moved past the click threshold (so a click is not
//! a drag) and when the drag ends — on the primary release, or when egui aborts
//! the drag (Escape). A `drag_stopped` frame therefore always carries the final
//! value, even if the button is still down after an abandoned drag.

use egui::{
    Color32, CornerRadius, EventFilter, Id, Key, PointerButton, Rect, Response, Sense, Ui, pos2,
    vec2,
};

/// Visual tokens for a [`Slider`].
#[derive(Clone, Debug, PartialEq)]
pub struct SliderStyle {
    /// Track fill to the right of the handle.
    pub track: Color32,
    /// Track fill from the left end to the handle's centre.
    pub track_active: Color32,
    /// Handle fill when idle.
    pub handle: Color32,
    /// Handle fill while hovered or dragged.
    pub handle_hover: Color32,
    /// Painted track thickness.
    pub track_height: f32,
    /// Radius of the round handle (and the travel inset at both ends).
    pub handle_radius: f32,
    /// Height of the centred interactive band inside the caller's rect.
    /// A value `<= 0.0` falls back to the full rect height.
    pub hit_height: f32,
}

/// A normalized horizontal slider over a borrowed `0..=1` value.
pub struct Slider<'a> {
    id: Id,
    value: &'a mut f32,
    style: &'a SliderStyle,
}

impl<'a> Slider<'a> {
    /// A slider identified by `id`, editing `value` in place.
    pub fn new(id: Id, value: &'a mut f32, style: &'a SliderStyle) -> Self {
        Self { id, value, style }
    }

    /// Paint and run the slider inside `rect`.
    pub fn show(self, ui: &mut Ui, rect: Rect) -> SliderOutput {
        let Self { id, value, style } = self;
        let before = *value;

        // The interactive band is the centred `hit_height` slice of the slot;
        // the painted track and handle share its centre line.
        let hit_height = if style.hit_height > 0.0 {
            style.hit_height.min(rect.height().max(0.0))
        } else {
            rect.height().max(0.0)
        };
        let hit = Rect::from_center_size(rect.center(), vec2(rect.width(), hit_height));
        let mut response = ui.interact(hit, id, Sense::click_and_drag());

        let mut current = normalized(*value);

        let primary_down = ui.input(|input| input.pointer.button_down(PointerButton::Primary));
        let dragging = response.dragged_by(PointerButton::Primary);
        let press_on = response.is_pointer_button_down_on() && primary_down;
        let click = response.clicked();
        // egui also ends a drag when Escape aborts it (the button is still down):
        // treat that as a completion so the panel can commit the value the drag
        // already showed instead of leaving it uncommitted until release.
        let drag_end = response.drag_stopped();

        // Any point on the track is a jump target: a press moves the handle at
        // once, the following passes follow the pointer, and a press-release
        // that egui resolves within one pass (a click) lands on `clicked`.
        if press_on || dragging || click || drag_end {
            if let Some(pos) = response.interact_pointer_pos() {
                current = value_at(pos.x, hit, style);
            }
            // Pressing the track makes the slider the keyboard focus unit, the
            // way a click on a button does. (`Ui::interact` alone does not.)
            ui.memory_mut(|memory| memory.request_focus(id));
        }

        let focused = ui.memory(|memory| memory.has_focus(id));
        if focused {
            // Left/Right step the slider; without the lock egui's focus walk
            // would move keyboard focus to a neighbouring widget on an arrow.
            ui.memory_mut(|memory| memory.set_focus_lock_filter(id, KEY_FILTER));
            let (left, right, home, end) = ui.input(|input| {
                (
                    input.num_presses(Key::ArrowLeft),
                    input.num_presses(Key::ArrowRight),
                    input.key_pressed(Key::Home),
                    input.key_pressed(Key::End),
                )
            });
            if home {
                current = 0.0;
            }
            if end {
                current = 1.0;
            }
            let steps = right as i32 - left as i32;
            if steps != 0 {
                current = (current + steps as f32 * STEP).clamp(0.0, 1.0);
            }
        }

        // The focus-lock filter only takes effect from the next frame, so an
        // arrow on the first focused pass would otherwise walk focus to a
        // neighbour before the slider can see the next key. The slider owns its
        // Left/Right keys while focused; cancel that stale walk after the pass.
        if focused
            && ui.input(|input| {
                !input.modifiers.any()
                    && (input.key_pressed(Key::ArrowLeft) || input.key_pressed(Key::ArrowRight))
            })
        {
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        }

        let changed = current != before;
        *value = current;
        if changed {
            response.mark_changed();
        }

        let active = response.hovered() || press_on || dragging || drag_end;
        paint(ui, hit, style, current, active);

        SliderOutput {
            drag_started: response.drag_started_by(PointerButton::Primary),
            drag_stopped: response.drag_stopped(),
            double_clicked: response.double_clicked(),
            changed,
            focused: ui.memory(|memory| memory.has_focus(id)),
            response,
        }
    }
}

/// What the slider did during one pass.
#[derive(Clone, Debug)]
pub struct SliderOutput {
    /// The slider's interaction response (its rect is the interactive band).
    pub response: Response,
    /// The value differs from its value at the start of the pass.
    pub changed: bool,
    /// A primary-button drag started this pass (after egui's click threshold).
    pub drag_started: bool,
    /// The primary-button drag ended this pass.
    pub drag_stopped: bool,
    /// The slider was double-clicked this pass. The widget never changes the
    /// value in response; the panel decides whether to restore a default.
    pub double_clicked: bool,
    /// The slider owns keyboard focus at the end of the pass.
    pub focused: bool,
}

/// Keyboard step for Left/Right while focused.
const STEP: f32 = 0.05;

/// Arrow keys belong to the slider while it is focused.
const KEY_FILTER: EventFilter = EventFilter {
    tab: false,
    horizontal_arrows: true,
    vertical_arrows: false,
    escape: false,
};

/// Normalise to the slider's `0..=1` range; NaN becomes `0.0`.
fn normalized(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// The value under a pointer at horizontal position `x`.
///
/// The travel is inset by the handle radius so the handle stays inside the
/// slot at both ends; anything left of the travel is exactly `0.0` and
/// anything right of it exactly `1.0`.
fn value_at(x: f32, hit: Rect, style: &SliderStyle) -> f32 {
    let inset = style.handle_radius.max(0.0).min(hit.width() * 0.5);
    let left = hit.left() + inset;
    let right = hit.right() - inset;
    let travel = right - left;
    if travel <= 0.0 {
        return 0.0;
    }
    ((x - left) / travel).clamp(0.0, 1.0)
}

/// Paint the track, the active segment and the round handle centred on `hit`.
fn paint(ui: &Ui, hit: Rect, style: &SliderStyle, value: f32, active: bool) {
    let track_height = style.track_height.max(0.0).min(hit.height());
    let track = Rect::from_center_size(hit.center(), vec2(hit.width(), track_height));
    let radius = CornerRadius::same((track_height * 0.5).round().clamp(0.0, 255.0) as u8);
    ui.painter().rect_filled(track, radius, style.track);

    let handle_radius = style.handle_radius.max(0.0);
    let inset = handle_radius.min(hit.width() * 0.5);
    let handle_x = hit.left() + inset + value.clamp(0.0, 1.0) * (hit.width() - 2.0 * inset);
    let handle_center = pos2(handle_x, hit.center().y);

    let active_right = handle_x.clamp(track.left(), track.right());
    if active_right > track.left() {
        ui.painter().rect_filled(
            Rect::from_min_max(track.min, pos2(active_right, track.bottom())),
            radius,
            style.track_active,
        );
    }

    let color = if active {
        style.handle_hover
    } else {
        style.handle
    };
    ui.painter()
        .circle_filled(handle_center, handle_radius, color);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput};

    const TRACK: Color32 = Color32::from_rgb(0x48, 0x48, 0x48);
    const TRACK_ACTIVE: Color32 = Color32::from_rgb(0x7A, 0x7A, 0x7A);
    const HANDLE: Color32 = Color32::from_rgb(0xB1, 0xB1, 0xB1);
    const HANDLE_HOVER: Color32 = Color32::from_rgb(0xE0, 0xE0, 0xE0);
    const HANDLE_RADIUS: f32 = 5.0;

    fn style() -> SliderStyle {
        SliderStyle {
            track: TRACK,
            track_active: TRACK_ACTIVE,
            handle: HANDLE,
            handle_hover: HANDLE_HOVER,
            track_height: 3.0,
            handle_radius: HANDLE_RADIUS,
            hit_height: 16.0,
        }
    }

    /// A 120 x 16 slot; the handle centre travels from 25 to 135 (110 wide).
    fn slider_rect() -> Rect {
        Rect::from_min_size(pos2(20.0, 8.0), vec2(120.0, 16.0))
    }

    fn input(events: Vec<Event>) -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 60.0))),
            events,
            ..Default::default()
        }
    }

    fn button(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn hover(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerMoved(pos)]
    }

    fn press(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerMoved(pos), button(pos, true)]
    }

    fn move_to(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerMoved(pos)]
    }

    fn release(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerMoved(pos), button(pos, false)]
    }

    fn click(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            button(pos, true),
            button(pos, false),
        ]
    }

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    /// A point on the track's centre line at horizontal position `x`.
    fn at(x: f32) -> Pos2 {
        pos2(x, slider_rect().center().y)
    }

    /// The pointer x that maps to `value` on the 120 x 16 test slot.
    fn x_for(value: f32) -> f32 {
        25.0 + value * 110.0
    }

    /// One slider kept across passes, like the panel keeps its zoom value.
    struct Harness {
        ctx: Context,
        id: Id,
        value: f32,
        style: SliderStyle,
        time: f64,
    }

    impl Harness {
        fn new(value: f32) -> Self {
            Self {
                ctx: Context::default(),
                id: Id::unique("kairos-slider"),
                value,
                style: style(),
                time: 0.0,
            }
        }

        fn frame(&mut self, events: Vec<Event>) -> (FullOutput, SliderOutput) {
            self.time += 0.1;
            let mut raw = input(events);
            raw.time = Some(self.time);
            let mut output = None;
            let full = crate::test_util::run_ui(&self.ctx, raw, |ui| {
                output = Some(
                    Slider::new(self.id, &mut self.value, &self.style).show(ui, slider_rect()),
                );
            });
            (full, output.expect("the slider runs once per pass"))
        }

        fn idle(&mut self) -> (FullOutput, SliderOutput) {
            self.frame(Vec::new())
        }
    }

    /// Every filled rect the pass painted, as `(rect, fill)`.
    fn fills(output: &FullOutput) -> Vec<(Rect, Color32)> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.fill.a() > 0 => Some((shape.rect, shape.fill)),
                _ => None,
            })
            .collect()
    }

    /// The handle circle: `(centre, radius, fill)`.
    fn handle(output: &FullOutput) -> (Pos2, f32, Color32) {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Circle(circle) => Some((circle.center, circle.radius, circle.fill)),
                _ => None,
            })
            .expect("the slider paints its round handle")
    }

    /// An idle slider paints the full-width track, the active segment up to
    /// the handle and the handle at its value position.
    #[test]
    fn idle_slider_paints_track_active_segment_and_handle() {
        let mut h = Harness::new(0.5);
        let (out, first) = h.idle();

        assert_eq!(
            first.response.rect,
            slider_rect(),
            "hit_height matches the slot"
        );
        assert!(!first.changed);
        assert!(!first.drag_started && !first.drag_stopped);
        assert!(!first.double_clicked);
        assert!(!first.focused);
        assert_eq!(h.value, 0.5);

        let painted = fills(&out);
        let track = Rect::from_min_max(pos2(20.0, 14.5), pos2(140.0, 17.5));
        assert!(
            painted.contains(&(track, TRACK)),
            "full-width track: {painted:?}"
        );
        let active = Rect::from_min_max(pos2(20.0, 14.5), pos2(80.0, 17.5));
        assert!(
            painted.contains(&(active, TRACK_ACTIVE)),
            "active segment ends at the handle centre: {painted:?}"
        );
        let (center, radius, fill) = handle(&out);
        assert_eq!(center, pos2(80.0, 16.0));
        assert_eq!(radius, HANDLE_RADIUS);
        assert_eq!(fill, HANDLE);
    }

    /// Clicking anywhere on the track jumps the value there immediately.
    #[test]
    fn clicking_the_track_jumps_to_the_pointer() {
        let mut h = Harness::new(0.0);
        h.idle();

        let (out, clicked) = h.frame(click(at(x_for(0.5))));
        assert!((h.value - 0.5).abs() < 1e-6);
        assert!(clicked.changed);
        assert!(
            clicked.focused,
            "pressing the track makes the slider the focus unit"
        );
        assert!(!clicked.drag_started, "a click is not a drag");
        assert!(!clicked.drag_stopped);
        assert_eq!(handle(&out).0, pos2(80.0, 16.0));
        assert!(fills(&out).contains(&(
            Rect::from_min_max(pos2(20.0, 14.5), pos2(80.0, 17.5)),
            TRACK_ACTIVE
        )));

        // Clicking where the handle already is changes nothing.
        let (_, again) = h.frame(click(at(x_for(0.5))));
        assert!(!again.changed);
        assert!((h.value - 0.5).abs() < 1e-6);
        assert!(again.focused);
    }

    /// The two ends are exact: the far left is `0.0` (list mode), the far right `1.0`.
    #[test]
    fn the_ends_are_exactly_zero_and_one() {
        let mut h = Harness::new(0.5);
        h.idle();

        // The left edge of the slot, left of the handle's travel, clamps to 0.
        let (out, left) = h.frame(click(at(slider_rect().left())));
        assert_eq!(h.value, 0.0, "the far left is exactly zero (list mode)");
        assert!(left.changed);
        let (center, _, _) = handle(&out);
        assert_eq!(center.x, 25.0, "the handle stays fully inside the slot");
        assert!(
            fills(&out).contains(&(
                Rect::from_min_max(pos2(20.0, 14.5), pos2(25.0, 17.5)),
                TRACK_ACTIVE
            )),
            "the active segment still starts at the track's left end"
        );

        // The right edge of the slot clamps to exactly 1.
        let (out, right) = h.frame(click(at(slider_rect().right())));
        assert_eq!(h.value, 1.0, "the far right is exactly one");
        assert!(right.changed);
        let (center, _, _) = handle(&out);
        assert_eq!(center.x, 135.0, "the handle stays fully inside the slot");

        // Clicking exactly on the travel start is already exactly zero.
        h.frame(click(at(x_for(0.75))));
        let (_, zero) = h.frame(click(at(25.0)));
        assert_eq!(h.value, 0.0);
        assert!(zero.changed);
    }

    /// Pressing jumps, holding drags continuously (even past the ends), and the
    /// release ends the drag with the last pointer position as the value.
    #[test]
    fn press_and_drag_update_the_value_continuously() {
        let mut h = Harness::new(0.25);
        h.idle();

        let (_, pressed) = h.frame(press(at(x_for(0.5))));
        assert!((h.value - 0.5).abs() < 1e-6, "the press jumps at once");
        assert!(pressed.changed);
        assert!(pressed.focused);
        assert!(!pressed.drag_started, "a press alone is not a drag yet");
        assert!(!pressed.drag_stopped);

        let (_, moved) = h.frame(move_to(at(x_for(0.75))));
        assert!((h.value - 0.75).abs() < 1e-6);
        assert!(moved.changed);
        assert!(
            moved.drag_started,
            "moving past the click threshold starts a drag"
        );
        assert!(!moved.drag_stopped);

        // Past the right end: clamped to 1, still dragging.
        let (_, outside) = h.frame(move_to(at(220.0)));
        assert_eq!(h.value, 1.0);
        assert!(outside.changed);
        assert!(!outside.drag_started);
        assert!(!outside.drag_stopped);
        let (_, held) = h.frame(move_to(at(260.0)));
        assert_eq!(h.value, 1.0);
        assert!(!held.changed, "the value no longer changes at the end stop");

        // Back left to 0.25, then release on the far left: the release position
        // is the final value and is exactly zero.
        let (_, back) = h.frame(move_to(at(x_for(0.25))));
        assert!((h.value - 0.25).abs() < 1e-6);
        assert!(back.changed);
        let (_, released) = h.frame(release(at(slider_rect().left())));
        assert_eq!(h.value, 0.0);
        assert!(released.changed);
        assert!(released.drag_stopped);
        assert!(!released.drag_started);

        let (_, idle) = h.idle();
        assert!(!idle.drag_started && !idle.drag_stopped);
        assert!(idle.focused, "the slider keeps focus after the drag");
    }

    /// An out-of-range or NaN value is normalised; the rewrite is reported once.
    #[test]
    fn out_of_range_values_are_normalized() {
        let mut h = Harness::new(1.5);
        let (_, high) = h.idle();
        assert_eq!(h.value, 1.0);
        assert!(high.changed, "normalising the value counts as a change");
        let (_, again) = h.idle();
        assert_eq!(h.value, 1.0);
        assert!(!again.changed);

        h.value = -0.25;
        let (_, low) = h.idle();
        assert_eq!(h.value, 0.0);
        assert!(low.changed);

        h.value = f32::NAN;
        let (_, nan) = h.idle();
        assert_eq!(h.value, 0.0);
        assert!(nan.changed);
        let (_, nan_again) = h.idle();
        assert!(!nan_again.changed);
    }

    /// Hovering or dragging paints the hover handle; leaving returns to idle.
    #[test]
    fn hover_and_drag_highlight_the_handle() {
        let mut h = Harness::new(0.5);
        h.idle();

        let (out, _) = h.frame(hover(at(80.0)));
        assert_eq!(handle(&out).2, HANDLE_HOVER, "hover highlights the handle");
        let (out, _) = h.idle();
        assert_eq!(
            handle(&out).2,
            HANDLE_HOVER,
            "the highlight follows the pointer"
        );

        let (out, _) = h.frame(press(at(80.0)));
        assert_eq!(handle(&out).2, HANDLE_HOVER, "pressing keeps the highlight");
        let (out, _) = h.frame(move_to(at(220.0)));
        assert_eq!(
            handle(&out).2,
            HANDLE_HOVER,
            "dragging keeps the highlight even off the track"
        );
        let (out, _) = h.frame(release(at(220.0)));
        assert_eq!(handle(&out).2, HANDLE_HOVER);

        // Move the pointer off the widget: back to the idle handle.
        let (_, _) = h.frame(hover(pos2(220.0, 40.0)));
        let (out, _) = h.idle();
        assert_eq!(handle(&out).2, HANDLE);
    }

    /// While focused, Left/Right step by 0.05 and Home/End jump to the ends.
    #[test]
    fn keyboard_arrows_and_home_end_when_focused() {
        let mut h = Harness::new(0.5);
        h.idle();

        // Click the handle's own position: focus without changing the value.
        let (_, clicked) = h.frame(click(at(80.0)));
        assert!(clicked.focused);
        assert!(!clicked.changed);

        let (_, right) = h.frame(key(Key::ArrowRight));
        assert!((h.value - 0.55).abs() < 1e-6, "ArrowRight steps +0.05");
        assert!(right.changed && right.focused);

        let (_, left) = h.frame(key(Key::ArrowLeft));
        assert!((h.value - 0.50).abs() < 1e-6, "ArrowLeft steps -0.05");
        assert!(left.changed && left.focused);

        let (_, home) = h.frame(key(Key::Home));
        assert_eq!(h.value, 0.0);
        assert!(home.changed);

        let (_, at_zero) = h.frame(key(Key::ArrowLeft));
        assert_eq!(h.value, 0.0);
        assert!(
            !at_zero.changed,
            "an arrow at the left stop changes nothing"
        );
        assert!(
            at_zero.focused,
            "arrows must not move focus away from the slider"
        );

        let (_, end) = h.frame(key(Key::End));
        assert_eq!(h.value, 1.0);
        assert!(end.changed);

        let (_, at_one) = h.frame(key(Key::ArrowRight));
        assert_eq!(h.value, 1.0);
        assert!(
            !at_one.changed,
            "an arrow at the right stop changes nothing"
        );
        assert!(at_one.focused);

        // Still focused on the next idle pass.
        let (_, idle) = h.idle();
        assert!(idle.focused);
    }

    /// Keyboard stepping is ignored unless the slider owns focus.
    #[test]
    fn keyboard_needs_focus() {
        let mut h = Harness::new(0.5);
        h.idle();

        let (_, out) = h.frame(key(Key::ArrowRight));
        assert_eq!(h.value, 0.5);
        assert!(!out.changed);
        assert!(!out.focused);
        let (_, out) = h.frame(key(Key::Home));
        assert_eq!(h.value, 0.5);
        assert!(!out.changed);
    }

    /// A focused slider can also be driven through `request_focus(id)`.
    #[test]
    fn external_request_focus_enables_keyboard() {
        let mut h = Harness::new(0.5);
        h.idle();

        h.ctx.memory_mut(|memory| memory.request_focus(h.id));
        let (_, right) = h.frame(key(Key::ArrowRight));
        assert!((h.value - 0.55).abs() < 1e-6);
        assert!(right.changed);
        assert!(right.focused);
    }

    /// A double click is reported only: the widget never resets its own value.
    #[test]
    fn double_click_is_only_reported() {
        let mut h = Harness::new(0.25);
        h.idle();

        // Click twice on the handle's own position.
        let (_, first) = h.frame(click(at(x_for(0.25))));
        assert!(!first.double_clicked);
        assert!(
            !first.changed,
            "clicking the current position changes nothing"
        );
        let (_, second) = h.frame(click(at(x_for(0.25))));
        assert!(second.double_clicked, "the second click is reported");
        assert!(!second.changed);
        assert_eq!(
            h.value, 0.25,
            "the widget does not restore a default itself"
        );

        // Same on a fresh value: the first click jumps (normal click-to-jump),
        // the second click is the reported double click and changes nothing.
        let mut h = Harness::new(0.0);
        h.idle();
        let (_, first) = h.frame(click(at(x_for(0.5))));
        assert!((h.value - 0.5).abs() < 1e-6);
        assert!(!first.double_clicked);
        let (_, second) = h.frame(click(at(x_for(0.5))));
        assert!(second.double_clicked);
        assert!(!second.changed);
        assert!((h.value - 0.5).abs() < 1e-6);
        let (_, idle) = h.idle();
        assert!(!idle.double_clicked, "double_clicked is a one-pass event");
    }

    /// Only the centred `hit_height` band is interactive; the painted track is
    /// still centred on the same line. `hit_height <= 0` falls back to the slot.
    #[test]
    fn hit_height_is_the_centred_interactive_band() {
        let mut h = Harness::new(0.25);
        h.style.hit_height = 8.0;
        let (_, first) = h.idle();
        assert_eq!(
            first.response.rect,
            Rect::from_min_max(pos2(20.0, 12.0), pos2(140.0, 20.0)),
            "an 8 px band centred in the 16 px slot"
        );
        assert_eq!(
            handle(&h.idle().0).0,
            pos2(x_for(0.25), 16.0),
            "the handle is painted on the band's centre line"
        );

        // A press well above the band (outside egui's 5 px interact radius)
        // misses the slider.
        let (_, missed) = h.frame(click(at(80.0) - vec2(0.0, 10.0)));
        assert_eq!(h.value, 0.25, "a press outside the hit band does nothing");
        assert!(!missed.changed);
        assert!(!missed.focused);

        // A press inside the band hits it.
        let (_, hit) = h.frame(click(at(80.0)));
        assert!((h.value - 0.5).abs() < 1e-6);
        assert!(hit.changed);
        assert!(hit.focused);

        // Zero means "use the whole slot".
        let mut full = Harness::new(0.5);
        full.style.hit_height = 0.0;
        let (_, out) = full.idle();
        assert_eq!(out.response.rect, slider_rect());
    }

    /// egui aborts a pointer drag on Escape (the button can still be down); the
    /// slider must report that as a completed drag so the panel commits the
    /// value the drag already showed instead of waiting for a release that may
    /// never come.
    #[test]
    fn escape_aborts_a_drag_and_reports_it_stopped() {
        let mut h = Harness::new(0.25);
        h.idle();
        let (_, pressed) = h.frame(press(at(x_for(0.5))));
        assert!(!pressed.drag_started);
        let (_, moved) = h.frame(move_to(at(x_for(0.75))));
        assert!(moved.drag_started);
        assert!((h.value - 0.75).abs() < 1e-6);

        let (_, aborted) = h.frame(key(Key::Escape));
        assert!(
            aborted.drag_stopped,
            "Escape ends egui's drag; report it as stopped"
        );
        assert!((h.value - 0.75).abs() < 1e-6, "the shown value is kept");

        let (_, idle) = h.idle();
        assert!(!idle.drag_stopped, "the abort ends the drag exactly once");
    }
}
