//! The Project toolbar's search field: a framed, single-line text input with a
//! leading magnifier, a placeholder and a clear button.
//!
//! Contract and behaviour are specified in
//! `docs/plan/project-panel/content-toolbar.md` (§3.1). The widget is a plain
//! text field: it knows strings, colours and sizes, never a query type or a
//! project action. The panel owns the text, parses it, and reacts to the
//! flags in [`SearchFieldOutput`].
//!
//! # Layout
//!
//! [`SearchField::show`] paints inside the caller's `rect`; the caller owns the
//! placement (the toolbar measures it). The style's `padding_left` is the space
//! reserved for the magnifier plus the text start: the magnifier is centred in
//! that leading strip and the text begins at its right edge. `padding_right` is
//! the width of the trailing strip reserved for the clear button; while the
//! text is non-empty that strip is the "×" button's hit area. The embedded
//! [`egui::TextEdit`] spans the whole rect and uses the paddings as its inner
//! margins, so a click anywhere on the field lands in the editor (the clear
//! button, added after it, wins the pointer over its own strip).
//!
//! # Focus and keys
//!
//! The `id` passed to [`SearchField::new`] is the text editor's id: the panel
//! focuses the field for Ctrl/Cmd+F with
//! `ui.memory_mut(|memory| memory.request_focus(id))`, and the field never
//! requests focus on its own at startup. Clicking the field focuses the editor
//! through egui's normal text-edit interaction.
//!
//! The field locks Escape to itself while focused (see [`egui::EventFilter`]).
//! That is what lets it implement Unity's two-step behaviour: Escape with text
//! clears the text and *keeps* focus (so the user can type a new query right
//! away); Escape on an empty field releases focus. If egui's focus layer
//! consumed Escape first — on the first pass after a click, before the lock
//! filter has been installed — the field still sees that it owned focus at the
//! start of the pass and behaves the same way.
//!
//! Enter only reports [`SearchFieldOutput::submitted`]. Search is live, so
//! Enter neither clears the field nor blurs it: the single-line editor's
//! default "Enter ends input" is undone by re-requesting focus.
//!
//! The clear "×" (shown while the text is non-empty) empties the text and
//! keeps focus, matching Escape with text. Both paths reset the cursor to the
//! start, so the next keystroke starts a fresh query instead of landing at a
//! stale character index.
//!
//! # Painting
//!
//! Focus swaps the fill to `focused_background` and the outline to
//! `focused_border`. Hover (without focus) only lifts the outline to
//! `focused_border`: the style has one focused fill, and keeping the idle fill
//! under a hovered-but-unfocused field reads as "ready", not "typing". The
//! magnifier and the clear "×" are vector shapes (no image assets) sized by
//! `icon_size`; the placeholder is the editor's own hint text, coloured with
//! `placeholder` through the child UI's weak-text colour.

use egui::{
    Align2, Color32, CornerRadius, CursorIcon, EventFilter, FontId, Frame, Id, Key, Layout, Margin,
    Rect, Response, Sense, Stroke, StrokeKind, TextEdit, Ui, UiBuilder, pos2, vec2,
};

/// Visual tokens for a [`SearchField`].
///
/// A component builds one from its serialisable panel style; the widget reads
/// nothing from egui's `Visuals`, so a skin and its search field cannot
/// disagree. `padding_left` and `padding_right` are the leading icon/text
/// reserve and the trailing clear-button reserve, in points.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchFieldStyle {
    /// Fill when the field is idle.
    pub background: Color32,
    /// Fill while the field owns keyboard focus.
    pub focused_background: Color32,
    /// Outline when idle.
    pub border: Color32,
    /// Outline while focused or hovered.
    pub focused_border: Color32,
    /// Outline thickness; `0.0` paints no outline.
    pub border_width: f32,
    /// Corner radius of the fill and outline.
    pub corner_radius: u8,
    /// Colour of the query text and its selection glyphs.
    pub text: Color32,
    /// Colour of the placeholder hint (empty text only).
    pub placeholder: Color32,
    /// Colour of the magnifier and the idle clear "×".
    pub icon: Color32,
    /// Font size of the query and placeholder.
    pub text_size: f32,
    /// Box size of the magnifier and the "×" glyph.
    pub icon_size: f32,
    /// Leading strip: magnifier centred in it, text starts at its right edge.
    pub padding_left: f32,
    /// Trailing strip: the clear button's hit area while the text is non-empty.
    pub padding_right: f32,
}

/// A single-line search field over a borrowed string.
///
/// Construct one per frame and call [`show`](Self::show); the string is edited
/// in place. The field keeps its cursor and selection in egui's memory under
/// `id`, so a panel can hold just the `String` and the `Id` across frames.
pub struct SearchField<'a> {
    id: Id,
    text: &'a mut String,
    style: &'a SearchFieldStyle,
    placeholder: &'a str,
}

impl<'a> SearchField<'a> {
    /// A search field editing `text` in place, focused/identified by `id`.
    ///
    /// `id` is the id the panel calls `request_focus(id)` on (Ctrl/Cmd+F).
    pub fn new(id: Id, text: &'a mut String, style: &'a SearchFieldStyle) -> Self {
        Self {
            id,
            text,
            style,
            placeholder: "",
        }
    }

    /// Placeholder shown while the text is empty (the toolbar passes "Search").
    pub fn placeholder(mut self, placeholder: &'a str) -> Self {
        self.placeholder = placeholder;
        self
    }

    /// Paint and run the field inside `rect`.
    pub fn show(self, ui: &mut Ui, rect: Rect) -> SearchFieldOutput {
        let Self {
            id,
            text,
            style,
            placeholder,
        } = self;
        let before = text.clone();

        let hovered = ui.rect_contains_pointer(rect);
        let focused_before = ui.memory(|memory| memory.has_focus(id));
        let had_focus_last_frame = ui.memory(|memory| memory.had_focus_last_frame(id));
        // The TextEdit takes focus during this pass when the pointer presses
        // inside the field. Anticipate that for the fill so the focused look
        // lands on the press pass instead of flashing idle for one frame.
        let press_inside = hovered && ui.input(|input| input.pointer.primary_pressed());
        let focused_for_paint = focused_before || press_inside;

        let fill = if focused_for_paint {
            style.focused_background
        } else {
            style.background
        };
        let outline = if focused_for_paint || hovered {
            style.focused_border
        } else {
            style.border
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(style.corner_radius), fill);
        paint_outline(ui, rect, style, outline);
        paint_magnifier(ui, rect, style);

        // The editor fills the whole rect; the style's paddings are its inner
        // margins, so the icon never overlaps the text and the clear strip is
        // never covered by the text (which clips to the inner rect).
        let font = FontId::proportional(style.text_size);
        // Only the horizontal paddings are inner margins: `Align2::LEFT_CENTER`
        // centres the text inside the field's exact height, so there is no
        // vertical margin to add (which would grow the editor past the rect,
        // especially with a hint atom in the layout).
        let margin = Margin {
            left: style.padding_left.max(0.0).round().min(127.0) as i8,
            right: style.padding_right.max(0.0).round().min(127.0) as i8,
            top: 0,
            bottom: 0,
        };

        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::left_to_right(egui::Align::Center)),
        );
        // The default theme floors a TextEdit at `interact_size.y` (20 px). A
        // toolbar search field can be shorter (the Project style's is 16 px),
        // and a widget given an explicit rect must not grow past it.
        child.spacing_mut().interact_size.y = rect.height().max(0.0);
        // The TextEdit renders its hint text in the weak text colour; that is
        // our placeholder colour. Selection glyphs use the text colour so a
        // selection is never invisible against the fill (same fix as the inline
        // field editor).
        child.visuals_mut().weak_text_color = Some(style.placeholder);
        child.visuals_mut().selection.stroke = Stroke::new(1.0, style.text);

        let mut response = TextEdit::singleline(&mut *text)
            .id(id)
            .font(font)
            .text_color(style.text)
            .frame(Frame::NONE.inner_margin(margin))
            .align(Align2::LEFT_CENTER)
            .min_size(rect.size())
            .desired_width(rect.width())
            .hint_text(placeholder.to_owned())
            .event_filter(KEY_FILTER)
            .show(&mut child)
            .response
            .response;

        let focused_now = ui.memory(|memory| memory.has_focus(id));
        // `focused_before` covers an already-focused field and a focus request
        // made before this pass; `had_focus_last_frame` covers Escape already
        // consumed by egui's focus layer at the start of this pass; and
        // `focused_now` covers a click that took focus mid-pass.
        let was_focused = focused_before || had_focus_last_frame || focused_now;
        let escape_pressed = ui.input(|input| input.key_pressed(Key::Escape));
        let enter_pressed = ui.input(|input| input.key_pressed(Key::Enter));

        let mut escaped = false;
        let mut cleared = false;
        let mut submitted = false;

        if escape_pressed && was_focused {
            escaped = true;
            if text.is_empty() {
                // Nothing to clear: the second Escape releases the field.
                ui.memory_mut(|memory| memory.surrender_focus(id));
            } else {
                clear_text(ui, id, text);
                cleared = true;
                ui.memory_mut(|memory| memory.request_focus(id));
            }
        } else if enter_pressed && was_focused {
            submitted = true;
            // A single-line TextEdit surrenders focus on Enter. Search is live
            // and Enter only reports, so keep the caret where it was.
            ui.memory_mut(|memory| memory.request_focus(id));
        }

        // Registered after the TextEdit (so it wins the pointer) and only while
        // there is text (after Escape so the button disappears with the text).
        if !text.is_empty() {
            let hit = clear_hit_rect(rect, style);
            if hit.width() > 0.0 {
                // Not focusable: the clear affordance is a mouse target, not a
                // Tab stop. Otherwise Tab out of the field would land here and
                // Enter/Space would silently wipe the query.
                let clear = ui
                    .interact(hit, id.with("clear"), Sense::CLICK)
                    .on_hover_cursor(CursorIcon::PointingHand);
                let color = if clear.hovered() {
                    style.text
                } else {
                    style.icon
                };
                paint_clear(ui, hit, style, color);
                if clear.clicked() {
                    clear_text(ui, id, text);
                    cleared = true;
                    ui.memory_mut(|memory| memory.request_focus(id));
                }
            }
        }

        let changed = *text != before;
        if changed {
            response.mark_changed();
        }

        let focused = ui.memory(|memory| memory.has_focus(id));
        // egui installs a freshly focused widget's event filter only on the
        // following frame, so an arrow pressed on the first focused pass would
        // still walk focus to a neighbouring widget. The field owns its arrow
        // keys while focused; cancel that stale walk after this pass.
        if focused
            && ui.input(|input| {
                !input.modifiers.any()
                    && (input.key_pressed(Key::ArrowLeft)
                        || input.key_pressed(Key::ArrowRight)
                        || input.key_pressed(Key::ArrowUp)
                        || input.key_pressed(Key::ArrowDown))
            })
        {
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
        }
        if focused != focused_for_paint {
            // Focus changed mid-pass (a press elsewhere, or the clear button).
            // The outline sits on the border, clear of the text, so it can be
            // repainted in place; the fill catches up next pass.
            let outline = if focused || hovered {
                style.focused_border
            } else {
                style.border
            };
            paint_outline(ui, rect, style, outline);
        }

        SearchFieldOutput {
            response,
            changed,
            submitted,
            escaped,
            cleared,
            focused,
        }
    }
}

/// What the search field did during one pass.
///
/// The flags describe this pass only. The panel reacts to `changed` (re-parse
/// and re-run the search), `submitted` (Enter), `escaped` (Escape — the field
/// already cleared or blurred itself) and `cleared` (the widget emptied the
/// text, by Escape-with-text or by the "×" button), and reads `focused` to
/// decide whether the field owns the keyboard.
#[derive(Clone, Debug)]
pub struct SearchFieldOutput {
    /// The embedded text editor's response (its id is the field id and its rect
    /// is the field rect).
    pub response: Response,
    /// The text differs from what it was at the start of the pass.
    pub changed: bool,
    /// Enter was pressed while the field was focused.
    pub submitted: bool,
    /// Escape was pressed while the field was focused.
    pub escaped: bool,
    /// The widget emptied the text this pass (Escape with text, or "×").
    pub cleared: bool,
    /// The field owns keyboard focus at the end of the pass.
    pub focused: bool,
}

/// Escape belongs to the field while it is focused.
///
/// With the default filter egui's focus layer clears the focused widget at the
/// start of the pass, before the field can tell whether it was Escape-with-text
/// (clear and stay) or Escape-on-empty (blur). Locking Escape to the field lets
/// it implement both branches itself. Arrows stay with the text cursor; Tab is
/// left to egui so the field can be tabbed out of.
const KEY_FILTER: EventFilter = EventFilter {
    tab: false,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

/// Empty the text and put the editor cursor back at the start.
///
/// The cursor lives in egui's [`egui::TextEditState`], not in the `String`, so
/// clearing the string alone could leave a char index past the new end.
fn clear_text(ui: &Ui, id: Id, text: &mut String) {
    text.clear();
    let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::one(
            egui::text::CCursor::new(0),
        )));
    state.store(ui.ctx(), id);
}

/// The clear button's hit area: the trailing `padding_right` strip.
fn clear_hit_rect(rect: Rect, style: &SearchFieldStyle) -> Rect {
    let width = style.padding_right.max(0.0).min(rect.width());
    Rect::from_min_max(
        pos2(rect.right() - width, rect.top()),
        pos2(rect.right(), rect.bottom()),
    )
}

fn paint_outline(ui: &Ui, rect: Rect, style: &SearchFieldStyle, color: Color32) {
    if style.border_width <= 0.0 {
        return;
    }
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(style.corner_radius),
        Stroke::new(style.border_width, color),
        StrokeKind::Inside,
    );
}

/// The vector magnifier, centred in the leading padding strip and scaled to
/// `icon_size`.
fn paint_magnifier(ui: &Ui, rect: Rect, style: &SearchFieldStyle) {
    let size = style.icon_size.max(0.0);
    if size <= 0.0 {
        return;
    }
    let center = pos2(
        rect.left() + style.padding_left.max(0.0) * 0.5,
        rect.center().y,
    );
    let lens = center + vec2(-size * 0.10, -size * 0.10);
    let radius = size * 0.32;
    let stroke = Stroke::new((size * 0.11).clamp(1.0, 2.0), style.icon);
    ui.painter().circle_stroke(lens, radius, stroke);
    let diagonal = vec2(0.707_106_77, 0.707_106_77);
    ui.painter().line_segment(
        [
            lens + diagonal * radius * 0.8,
            lens + diagonal * radius * 1.9,
        ],
        stroke,
    );
}

/// The vector clear "×", centred in its hit strip.
fn paint_clear(ui: &Ui, hit: Rect, style: &SearchFieldStyle, color: Color32) {
    let half = (style.icon_size.max(0.0) * 0.28).clamp(2.5, 8.0);
    let stroke = Stroke::new((style.icon_size.max(0.0) * 0.10).clamp(1.0, 2.0), color);
    let center = hit.center();
    ui.painter().line_segment(
        [center + vec2(-half, -half), center + vec2(half, half)],
        stroke,
    );
    ui.painter().line_segment(
        [center + vec2(-half, half), center + vec2(half, -half)],
        stroke,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput};

    const BG: Color32 = Color32::from_rgb(0x2B, 0x2B, 0x2B);
    const FOCUSED_BG: Color32 = Color32::from_rgb(0x30, 0x30, 0x30);
    const BORDER: Color32 = Color32::from_rgb(0x1F, 0x1F, 0x1F);
    const FOCUSED_BORDER: Color32 = Color32::from_rgb(0x5A, 0x9B, 0xE0);
    const TEXT: Color32 = Color32::from_rgb(0xD8, 0xD8, 0xD8);
    const PLACEHOLDER: Color32 = Color32::from_rgb(0x7E, 0x7E, 0x7E);
    const ICON: Color32 = Color32::from_rgb(0x9A, 0x9A, 0x9A);

    const PADDING_LEFT: f32 = 22.0;
    const PADDING_RIGHT: f32 = 22.0;

    fn style() -> SearchFieldStyle {
        SearchFieldStyle {
            background: BG,
            focused_background: FOCUSED_BG,
            border: BORDER,
            focused_border: FOCUSED_BORDER,
            border_width: 1.0,
            corner_radius: 3,
            text: TEXT,
            placeholder: PLACEHOLDER,
            icon: ICON,
            text_size: 12.0,
            icon_size: 12.0,
            padding_left: PADDING_LEFT,
            padding_right: PADDING_RIGHT,
        }
    }

    /// The toolbar field's rect: 220 x 16, the Project style's `search_height`.
    fn field_rect() -> Rect {
        Rect::from_min_size(pos2(20.0, 10.0), vec2(220.0, 16.0))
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

    fn typed(text: &str) -> Vec<Event> {
        vec![Event::Text(text.to_owned())]
    }

    /// A point inside the editable text region.
    fn text_area() -> Pos2 {
        pos2(
            field_rect().left() + PADDING_LEFT + 20.0,
            field_rect().center().y,
        )
    }

    /// The centre of the trailing strip: the clear button's hit area.
    fn clear_button() -> Pos2 {
        pos2(
            field_rect().right() - PADDING_RIGHT * 0.5,
            field_rect().center().y,
        )
    }

    /// One field kept across passes, like the panel keeps its search state.
    struct Field {
        ctx: Context,
        id: Id,
        text: String,
        style: SearchFieldStyle,
        placeholder: &'static str,
        time: f64,
    }

    impl Field {
        fn new(text: &str) -> Self {
            Self {
                ctx: Context::default(),
                id: Id::unique("kairos-search-field"),
                text: text.to_owned(),
                style: style(),
                placeholder: "Search",
                time: 0.0,
            }
        }

        /// Run one pass with `events`, returning the painted frame and output.
        fn frame(&mut self, events: Vec<Event>) -> (FullOutput, SearchFieldOutput) {
            self.time += 0.1;
            let mut raw = input(events);
            raw.time = Some(self.time);
            let mut output = None;
            let full = crate::test_util::run_ui(&self.ctx, raw, |ui| {
                output = Some(
                    SearchField::new(self.id, &mut self.text, &self.style)
                        .placeholder(self.placeholder)
                        .show(ui, field_rect()),
                );
            });
            (full, output.expect("the search field runs once per pass"))
        }

        fn idle(&mut self) -> (FullOutput, SearchFieldOutput) {
            self.frame(Vec::new())
        }

        fn click_at(&mut self, pos: Pos2) -> (FullOutput, SearchFieldOutput) {
            self.frame(click(pos))
        }

        /// Click the text region and type `text`, the usual way to start a query.
        fn focus_and_type(&mut self, text: &str) {
            self.idle();
            let (_, focused) = self.click_at(text_area());
            assert!(focused.focused, "clicking the field focuses it");
            let (_, changed) = self.frame(typed(text));
            assert!(changed.changed);
        }
    }

    fn rect_shapes(output: &FullOutput) -> Vec<(Rect, Color32)> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) => Some((shape.rect, shape.fill)),
                _ => None,
            })
            .collect()
    }

    fn has_fill(output: &FullOutput, rect: Rect, fill: Color32) -> bool {
        rect_shapes(output).contains(&(rect, fill))
    }

    fn border_color(output: &FullOutput, rect: Rect) -> Option<Color32> {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.rect == rect && shape.stroke.width > 0.0 => {
                    Some(shape.stroke.color)
                }
                _ => None,
            })
    }

    /// Every painted text run with the colour of its first section.
    fn painted_text(output: &FullOutput) -> Vec<(String, Color32)> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) => {
                    let color = text
                        .galley
                        .job
                        .sections
                        .first()
                        .map_or(text.fallback_color, |section| section.format.color);
                    Some((text.galley.text().to_owned(), color))
                }
                _ => None,
            })
            .collect()
    }

    /// The magnifier's circle stroke: centred in the leading strip.
    fn magnifier_painted(output: &FullOutput) -> bool {
        let expected = field_rect().left() + PADDING_LEFT * 0.5 - 12.0 * 0.10;
        output.shapes.iter().any(|clipped| match &clipped.shape {
            egui::Shape::Circle(circle) => {
                circle.stroke.color == ICON
                    && circle.stroke.width > 0.0
                    && (circle.center.x - expected).abs() < 0.01
            }
            _ => false,
        })
    }

    /// How many strokes of the clear "×" are painted in the trailing strip.
    fn clear_strokes(output: &FullOutput) -> usize {
        let center = clear_button();
        output
            .shapes
            .iter()
            .filter(|clipped| match &clipped.shape {
                egui::Shape::LineSegment { points, stroke } => {
                    let mid = points[0] + (points[1] - points[0]) * 0.5;
                    stroke.color == ICON && mid.distance(center) < 0.01
                }
                _ => false,
            })
            .count()
    }

    /// An idle field paints the frame, the vector magnifier and the hint.
    #[test]
    fn idle_field_paints_frame_magnifier_and_placeholder() {
        let mut field = Field::new("");
        let (out, first) = field.idle();

        assert_eq!(
            first.response.rect,
            field_rect(),
            "the editor fills the field rect"
        );
        assert!(!first.changed);
        assert!(!first.submitted);
        assert!(!first.escaped);
        assert!(!first.cleared);
        assert!(!first.focused);

        assert!(has_fill(&out, field_rect(), BG), "idle fill");
        assert_eq!(border_color(&out, field_rect()), Some(BORDER));
        assert!(magnifier_painted(&out), "the vector magnifier is painted");
        assert!(
            painted_text(&out)
                .iter()
                .any(|(text, color)| text == "Search" && *color == PLACEHOLDER),
            "the placeholder is painted in the placeholder colour: {:?}",
            painted_text(&out)
        );
    }

    /// Hovering an unfocused field lifts its outline but keeps the idle fill.
    #[test]
    fn hovering_lifts_the_outline_to_the_focused_border() {
        let mut field = Field::new("");
        field.idle();

        let (out, hovered) = field.frame(vec![Event::PointerMoved(text_area())]);
        assert!(!hovered.focused);
        assert!(
            has_fill(&out, field_rect(), BG),
            "hover keeps the idle fill"
        );
        assert_eq!(border_color(&out, field_rect()), Some(FOCUSED_BORDER));

        // Moving off the field restores the idle outline.
        field.frame(vec![Event::PointerMoved(pos2(290.0, 55.0))]);
        let (out, idle) = field.idle();
        assert!(!idle.focused);
        assert_eq!(border_color(&out, field_rect()), Some(BORDER));
    }

    /// A click focuses the field; typing edits the string and reports changes.
    #[test]
    fn click_focuses_and_typing_updates_the_text() {
        let mut field = Field::new("");
        field.idle();

        let (out, clicked) = field.click_at(text_area());
        assert!(clicked.focused, "a click gives the field keyboard focus");
        assert!(!clicked.changed);
        assert!(has_fill(&out, field_rect(), FOCUSED_BG), "focused fill");
        assert_eq!(border_color(&out, field_rect()), Some(FOCUSED_BORDER));

        let (_, edit) = field.frame(typed("Suzanne"));
        assert_eq!(field.text, "Suzanne");
        assert!(edit.changed);
        assert!(edit.focused);
        assert!(!edit.submitted && !edit.escaped && !edit.cleared);

        // The next idle pass reports no change even though the query is there.
        let (out, idle) = field.idle();
        assert!(!idle.changed);
        assert!(idle.focused);
        let texts = painted_text(&out);
        assert!(
            texts
                .iter()
                .any(|(text, color)| text == "Suzanne" && *color == TEXT),
            "the query is painted in the text colour: {texts:?}"
        );
        assert!(
            !texts.iter().any(|(text, _)| text == "Search"),
            "the placeholder disappears once there is text: {texts:?}"
        );
    }

    /// Typing at a field that does not own the keyboard does nothing.
    #[test]
    fn typing_without_focus_is_ignored() {
        let mut field = Field::new("");
        field.idle();

        let (_, out) = field.frame(typed("x"));
        assert_eq!(field.text, "");
        assert!(!out.changed);
        assert!(!out.focused);
    }

    /// The panel's Ctrl/Cmd+F path: `request_focus(id)` focuses the editor.
    #[test]
    fn external_request_focus_focuses_the_field() {
        let mut field = Field::new("");
        field.idle();

        field
            .ctx
            .memory_mut(|memory| memory.request_focus(field.id));
        let (out, focused) = field.idle();
        assert!(focused.focused);
        assert!(has_fill(&out, field_rect(), FOCUSED_BG));
        assert_eq!(border_color(&out, field_rect()), Some(FOCUSED_BORDER));

        let (_, edit) = field.frame(typed("mat"));
        assert_eq!(field.text, "mat");
        assert!(edit.changed && edit.focused);

        // A request made inside the same pass (before the field is drawn) works
        // too, as a panel handling Ctrl/Cmd+F before its toolbar does.
        let ctx = Context::default();
        let id = Id::unique("kairos-search-field-same-pass");
        let mut text = String::new();
        let style = style();
        let mut out = None;
        let _ = crate::test_util::run_ui(&ctx, input(Vec::new()), |ui| {
            ui.memory_mut(|memory| memory.request_focus(id));
            out = Some(SearchField::new(id, &mut text, &style).show(ui, field_rect()));
        });
        assert!(out.expect("field ran").focused);
    }

    /// The "×" appears only with text; clicking it clears and keeps focus.
    #[test]
    fn clear_button_clears_the_text_and_keeps_focus() {
        let mut field = Field::new("");
        field.idle();
        let (empty_frame, _) = field.idle();
        assert_eq!(clear_strokes(&empty_frame), 0, "no × while empty");

        field.focus_and_type("res");
        let (with_text, _) = field.idle();
        assert_eq!(clear_strokes(&with_text), 2, "the × is two vector strokes");

        let (out, cleared) = field.click_at(clear_button());
        assert_eq!(field.text, "");
        assert!(cleared.changed);
        assert!(cleared.cleared);
        assert!(cleared.focused, "the clear button keeps focus in the field");
        assert!(!cleared.escaped && !cleared.submitted);
        assert!(has_fill(&out, field_rect(), FOCUSED_BG));

        // Next pass: focused, placeholder back, × gone, no repeated change.
        let (after, idle) = field.idle();
        assert!(idle.focused);
        assert!(!idle.changed);
        assert_eq!(clear_strokes(&after), 0);
        assert!(
            painted_text(&after)
                .iter()
                .any(|(text, color)| text == "Search" && *color == PLACEHOLDER)
        );

        // The cursor was reset to the start, so the next query is fresh.
        let (_, next) = field.frame(typed("a"));
        assert_eq!(field.text, "a");
        assert!(next.changed);
    }

    /// With no text the trailing strip is not a button; a click there just focuses.
    #[test]
    fn clicking_the_empty_clear_strip_only_focuses() {
        let mut field = Field::new("");
        field.idle();

        let (_, out) = field.click_at(clear_button());
        assert_eq!(field.text, "");
        assert!(out.focused);
        assert!(!out.cleared);
        assert!(!out.changed);
    }

    /// Escape with text clears and keeps focus; Escape on an empty field blurs.
    #[test]
    fn escape_clears_and_keeps_focus_then_blurs_when_empty() {
        let mut field = Field::new("");
        field.focus_and_type("res");

        let (_, first) = field.frame(key(Key::Escape));
        assert_eq!(field.text, "");
        assert!(first.escaped);
        assert!(first.cleared, "clearing counts as cleared");
        assert!(first.changed);
        assert!(
            first.focused,
            "clearing with Escape keeps the field focused"
        );
        assert!(!first.submitted);

        let (_, second) = field.frame(key(Key::Escape));
        assert!(second.escaped);
        assert!(!second.cleared);
        assert!(!second.changed);
        assert!(!second.focused, "Escape on an empty field releases focus");

        // Move the pointer off the field: hover alone lifts the outline.
        field.frame(vec![Event::PointerMoved(pos2(290.0, 55.0))]);
        let (out, idle) = field.idle();
        assert!(!idle.focused);
        assert!(has_fill(&out, field_rect(), BG));
        assert_eq!(border_color(&out, field_rect()), Some(BORDER));
    }

    /// Escape does nothing when the field does not own the keyboard.
    #[test]
    fn escape_without_focus_is_ignored() {
        let mut field = Field::new("res");
        field.idle();

        let (_, out) = field.frame(key(Key::Escape));
        assert!(!out.escaped);
        assert!(!out.cleared);
        assert!(!out.changed);
        assert_eq!(field.text, "res");
    }

    /// Escape works on the very first pass after a click, before the focus
    /// lock filter has had a frame to install itself.
    #[test]
    fn escape_on_the_first_focused_pass_still_works() {
        let mut field = Field::new("res");
        field.idle();
        // Focus with a click in one pass, then press Escape in the very next.
        field.click_at(text_area());
        let (_, first) = field.frame(key(Key::Escape));
        assert_eq!(field.text, "");
        assert!(first.escaped && first.cleared && first.changed);
        assert!(first.focused, "focus is restored after the cleared Escape");
        let (_, idle) = field.idle();
        assert!(idle.focused);
    }

    /// Enter reports `submitted`, changes nothing, and keeps the field focused.
    #[test]
    fn enter_reports_submitted_and_keeps_focus() {
        let mut field = Field::new("");
        field.focus_and_type("mat");

        let (_, submitted) = field.frame(key(Key::Enter));
        assert!(submitted.submitted);
        assert!(!submitted.changed);
        assert!(!submitted.escaped && !submitted.cleared);
        assert!(
            submitted.focused,
            "Enter only reports; the search stays live"
        );
        assert_eq!(field.text, "mat");

        // The field is still focused, so typing continues the query.
        let (_, idle) = field.idle();
        assert!(idle.focused);
        let (_, edit) = field.frame(typed("x"));
        assert_eq!(field.text, "matx");
        assert!(edit.changed && edit.focused);

        // Enter with no focus is not reported.
        let mut unfocused = Field::new("mat");
        unfocused.idle();
        let (_, out) = unfocused.frame(key(Key::Enter));
        assert!(!out.submitted);
        assert!(!out.focused);
    }

    /// The embedded TextEdit really is a text editor: paste, cursor movement
    /// and insertion at the caret all work through it.
    #[test]
    fn paste_and_cursor_movement_work() {
        let mut field = Field::new("");
        field.idle();
        field.click_at(text_area());

        let (_, pasted) = field.frame(vec![Event::Paste("Suzanne".to_owned())]);
        assert_eq!(field.text, "Suzanne");
        assert!(pasted.changed);

        // ArrowLeft moves the caret one char left; typing inserts there.
        field.frame(key(Key::ArrowLeft));
        let (_, edit) = field.frame(typed("!"));
        assert_eq!(field.text, "Suzann!e");
        assert!(edit.changed);

        // The caret is still in the editor; Home jumps to the start.
        field.frame(key(Key::Home));
        let (_, inserted) = field.frame(typed(">"));
        assert!(inserted.changed);
        assert_eq!(field.text, ">Suzann!e");
    }

    /// IME composition commits and Shift+arrow selections work through the
    /// embedded editor (not just plain typing and paste).
    #[test]
    fn ime_commit_and_selection_work() {
        let mut field = Field::new("");
        field.focus_and_type("mat");

        let (_, committed) =
            field.frame(vec![Event::Ime(egui::ImeEvent::Commit("材质".to_owned()))]);
        assert_eq!(field.text, "mat材质");
        assert!(committed.changed && committed.focused);

        // Shift+ArrowLeft selects the last character; typing replaces it.
        field.frame(vec![Event::Key {
            key: Key::ArrowLeft,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::SHIFT,
        }]);
        let (_, replaced) = field.frame(typed("X"));
        assert_eq!(field.text, "mat材X");
        assert!(replaced.changed);

        // Cmd/Ctrl+A selects the whole query; typing replaces the selection.
        field.frame(vec![Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }]);
        let (_, replaced_all) = field.frame(typed("new"));
        assert_eq!(field.text, "new");
        assert!(replaced_all.changed);
    }

    /// Drawing the field must not take focus away from another focused widget.
    #[test]
    fn showing_the_field_does_not_steal_focus() {
        let ctx = Context::default();
        let style = style();
        let id_a = Id::unique("kairos-search-a");
        let id_b = Id::unique("kairos-search-b");
        let rect_a = field_rect();
        let rect_b = field_rect().translate(vec2(0.0, 26.0));
        let mut text_a = String::new();
        let mut text_b = String::new();
        let raw = || RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 80.0))),
            ..Default::default()
        };

        let mut a = None;
        let mut b = None;
        let _ = crate::test_util::run_ui(&ctx, raw(), |ui| {
            ui.memory_mut(|memory| memory.request_focus(id_b));
            a = Some(
                SearchField::new(id_a, &mut text_a, &style)
                    .placeholder("A")
                    .show(ui, rect_a),
            );
            b = Some(
                SearchField::new(id_b, &mut text_b, &style)
                    .placeholder("B")
                    .show(ui, rect_b),
            );
        });
        assert!(!a.expect("field A ran").focused, "A must not steal focus");
        assert!(
            b.expect("field B ran").focused,
            "B keeps the focus it was given"
        );

        let mut a = None;
        let mut b = None;
        let _ = crate::test_util::run_ui(&ctx, raw(), |ui| {
            a = Some(
                SearchField::new(id_a, &mut text_a, &style)
                    .placeholder("A")
                    .show(ui, rect_a),
            );
            b = Some(
                SearchField::new(id_b, &mut text_b, &style)
                    .placeholder("B")
                    .show(ui, rect_b),
            );
        });
        assert!(!a.expect("field A ran").focused);
        assert!(b.expect("field B ran").focused);
    }

    /// The clear "×" is a mouse target, not a Tab stop. Tab leaves the field;
    /// Enter afterwards must not activate a hidden clear button and wipe the
    /// query.
    #[test]
    fn tab_leaves_the_field_without_focusing_the_clear_button() {
        let mut field = Field::new("");
        field.focus_and_type("mat");

        let (_, after_tab) = field.frame(key(Key::Tab));
        assert!(!after_tab.focused, "Tab leaves the field");
        let (_, entered) = field.frame(key(Key::Enter));
        assert_eq!(
            field.text, "mat",
            "Enter after Tab must not clear the query"
        );
        assert!(!entered.cleared);
        assert!(!entered.changed);
    }
}
