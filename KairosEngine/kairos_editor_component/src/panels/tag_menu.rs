//! The shared Tag picker used by the Project panel and the Library Browser.
//!
//! The picker is a submenu rather than a chain of per-level menus: its whole
//! hierarchy lives in one scrollable panel, with `Create Tag…` and a filter
//! field pinned at the top. It shows *all* tags in `all_tags`; the selected
//! files' index only decides each checkbox's state (none/all/mixed).
//!
//! A click returns a [`TagMenuAction`] but does not close the picker: one Tag
//! edit is immediately followed by another often enough that closing after
//! every checkbox would be hostile. The owning panel decides when its context
//! menu closes.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Checkbox, Response, RichText, Sense, Ui};
use kairos_editor_core::project::{RelPath, TagIndex, TagPath};

/// All Tags that the Project panel's picker can offer.
///
/// The project's own index and every bound Library's snapshot are merged:
/// searching with `Asset Libraries` enabled covers them together, so a tag
/// used only by a Library is still a real, selectable existing Tag here.
/// Selecting it merely writes the same path to the project file's `.meta`; it
/// never edits the Library. The Library Browser uses its own single-library
/// index instead.
pub(super) fn project_tag_choices(
    index: &TagIndex,
    libraries: &kairos_editor_core::AssetLibrariesState,
) -> Vec<TagPath> {
    let mut tags = index.all_tags();
    for library in &libraries.libraries {
        let Some(snapshot) = library.snapshot.as_ref() else {
            continue;
        };
        for file in &snapshot.files {
            for raw in &file.tags {
                if let Ok(tag) = TagPath::parse(raw) {
                    tags.push(tag);
                }
            }
        }
    }
    merge_tags(tags.iter())
}

/// Horizontal step per hierarchy level in the Tag tree.
const TAG_INDENT: f32 = 16.0;
/// Column reserved for the disclosure chevron; leaves keep the same empty
/// column so checkboxes line up across siblings.
const TAG_EXPANDER_SLOT: f32 = 16.0;
/// Narrowest and widest the content-measured Tag submenu may become. Below the
/// floor the filter field gets cramped; above the ceiling a single very deep
/// Tag path would push the menu across the editor.
const TAG_MENU_MIN_WIDTH: f32 = 160.0;
const TAG_MENU_MAX_WIDTH: f32 = 320.0;
/// Breathing room between the widest row and the menu edge, enough for the
/// floating scroll bar to appear without covering the last character.
const TAG_LIST_RIGHT_GAP: f32 = 14.0;

/// Panel-local view state for one open Tag submenu.
#[derive(Default)]
pub(crate) struct TagMenuState {
    filter: String,
    create_open: bool,
    create_text: String,
    create_error: Option<String>,
    focus_create: bool,
    collapsed: BTreeSet<String>,
}

impl TagMenuState {
    /// Drop all transient input when the owning context menu closes.
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// What one picker interaction asks its owner to do.
pub(crate) enum TagMenuAction {
    /// Set (or clear) one Tag on the whole current file selection.
    Set { tag: TagPath, attach: bool },
}

/// The Tag checkbox state for the current selection, keyed by the
/// case-insensitive Tag key.
pub(crate) fn selected_counts<'a>(
    index: &TagIndex,
    selected: impl IntoIterator<Item = &'a RelPath>,
) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for path in selected {
        for tag in index.tags_for(path) {
            *counts.entry(tag.key()).or_insert(0) += 1;
        }
    }
    counts
}

/// Merge Tag lists from several scopes (project + bound Libraries) into one
/// case-insensitive, sorted list. The first spelling in `tags` wins.
pub(crate) fn merge_tags<'a>(tags: impl IntoIterator<Item = &'a TagPath>) -> Vec<TagPath> {
    let mut by_key = BTreeMap::<String, TagPath>::new();
    for tag in tags {
        by_key.entry(tag.key()).or_insert_with(|| tag.clone());
    }
    by_key.into_values().collect()
}

/// The `detail` tooltip text for one file, or `None` when it has no Tags.
///
/// The content grid prepends the file's full name in grid mode. List rows and
/// tree rows only add this section when it exists, so untagged items keep
/// their old tooltip behaviour.
pub(crate) fn tooltip_detail(index: &TagIndex, path: &RelPath) -> Option<String> {
    let tags = index
        .tags_for(path)
        .map(|tag| tag.as_str().to_owned())
        .collect::<Vec<_>>();
    tooltip_detail_from_tags(&tags)
}

/// The same `Tags` tooltip section for a Library hit, whose Tag paths come
/// straight from the snapshot instead of the project's `TagIndex`.
pub(crate) fn tooltip_detail_from_tags(tags: &[String]) -> Option<String> {
    let tags = tags
        .iter()
        .map(|tag| tag.split('/').collect::<Vec<_>>().join(" / "))
        .collect::<Vec<_>>();
    if tags.is_empty() {
        return None;
    }
    Some(format!("Tags\n{}", tags.join("\n")))
}

/// Draw the Tag submenu contents and return the one action the user just
/// requested.
///
/// `ready` is false while the initial index is still loading; the picker then
/// says so instead of pretending the empty list means no Tags exist. `busy`
/// disables edits while a write is in flight in either owning panel.
pub(crate) fn contents(
    ui: &mut Ui,
    state: &mut TagMenuState,
    all_tags: &[TagPath],
    counts: &BTreeMap<String, usize>,
    file_count: usize,
    ready: bool,
    busy: bool,
) -> Option<TagMenuAction> {
    let mut action = None;

    if !ready {
        ui.set_width(TAG_MENU_MIN_WIDTH);
        ui.label(RichText::new("Loading tags…").weak());
        ui.label(
            RichText::new("Tag search and editing become available when the index is ready.")
                .small()
                .weak(),
        );
        return action;
    }

    // Width follows the content: the widest Tag row and the widest control
    // (the Create form's action row) decide it, clamped to a comfortable range.
    // Measure the full tree, not the filtered one, so typing a filter or
    // collapsing a group does not make the submenu jump around.
    let mut tree = build_tag_tree(all_tags);
    ui.set_width(desired_menu_width(ui, &tree));

    if busy {
        ui.label(RichText::new("Updating tags…").weak());
    }

    if !state.create_open {
        let create = ui.add_enabled(!busy, egui::Button::new("Create Tag…"));
        if create.clicked() {
            state.create_open = true;
            state.create_text.clear();
            state.create_error = None;
            state.focus_create = true;
        }
    } else {
        action = create_form(ui, state, all_tags, busy);
        if action.is_some() {
            state.create_open = false;
            state.create_text.clear();
            state.create_error = None;
            state.focus_create = false;
        }
    }

    ui.add(
        egui::TextEdit::singleline(&mut state.filter)
            .hint_text("Filter tags…")
            .desired_width(ui.available_width()),
    );
    ui.separator();

    let filter = state.filter.trim().to_lowercase();
    if !filter.is_empty() {
        retain_matching(&mut tree, &filter);
    }
    if tree.is_empty() {
        ui.label(
            RichText::new(if all_tags.is_empty() {
                "No tags yet"
            } else {
                "No matching tags"
            })
            .weak(),
        );
        return action;
    }

    egui::ScrollArea::vertical()
        .id_salt("project-tag-menu-scroll")
        .max_height(260.0)
        // The list fills the menu's width even when its rows are short. Left at
        // egui's default (shrink to content), the floating scroll bar appeared
        // directly beside the labels with a broad blank strip to its right as
        // soon as a hover made it visible.
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for node in &tree {
                let node_action = draw_node(ui, node, state, counts, file_count, &filter, busy, 0);
                if action.is_none() {
                    action = node_action;
                }
            }
        });
    action
}

/// Width of one text run in the menu's effective font.
fn menu_text_width(ui: &Ui, text: &str) -> f32 {
    let style = ui.style();
    let font_id = style
        .override_font_id
        .clone()
        .unwrap_or_else(|| egui::TextStyle::Body.resolve(style));
    ui.painter()
        .layout_no_wrap(text.to_owned(), font_id, egui::Color32::WHITE)
        .size()
        .x
}

/// Pick the Tag submenu width from its widest Tag row and its form controls.
fn desired_menu_width(ui: &Ui, tree: &[TagTreeNode]) -> f32 {
    let spacing = ui.spacing();
    let gap = spacing.item_spacing.x;
    let button_pad = spacing.button_padding.x;
    // `Checkbox::without_text` is at least one `interact_size.y` square (the
    // icon itself is `icon_width`), and its frame adds no horizontal margin.
    let checkbox = spacing.interact_size.y.max(spacing.icon_width);

    let list = widest_row_width(ui, tree, 0, checkbox, gap) + TAG_LIST_RIGHT_GAP;
    let button = |label: &str| menu_text_width(ui, label) + 2.0 * button_pad;
    let controls = button("Create Tag…")
        .max(menu_text_width(ui, "Filter tags…") + 2.0 * button_pad)
        .max(menu_text_width(ui, "CombatSystem/Buffer") + 2.0 * button_pad)
        .max(button("Create and add") + gap + button("Cancel"))
        .max(menu_text_width(ui, "CombatSystem › Buffer"));
    let floor = TAG_MENU_MIN_WIDTH.max(controls);
    floor.max(list).min(TAG_MENU_MAX_WIDTH.max(floor))
}

/// Widest row in the Tag tree, including every level's indent and columns.
fn widest_row_width(ui: &Ui, nodes: &[TagTreeNode], depth: usize, checkbox: f32, gap: f32) -> f32 {
    let mut widest: f32 = 0.0;
    for node in nodes {
        let mut width = depth as f32 * TAG_INDENT + TAG_EXPANDER_SLOT + gap;
        if node.tag.is_some() {
            width += checkbox + gap;
        }
        width += menu_text_width(ui, &node.name);
        widest = widest.max(width);
        if !node.children.is_empty() {
            widest = widest.max(widest_row_width(
                ui,
                &node.children,
                depth + 1,
                checkbox,
                gap,
            ));
        }
    }
    widest
}

fn create_form(
    ui: &mut Ui,
    state: &mut TagMenuState,
    all_tags: &[TagPath],
    busy: bool,
) -> Option<TagMenuAction> {
    let id = ui.make_persistent_id("project-tag-create-input");
    let response = ui.add(
        egui::TextEdit::singleline(&mut state.create_text)
            .id(id)
            .hint_text("CombatSystem/Buffer")
            .desired_width(ui.available_width()),
    );
    if state.focus_create {
        response.request_focus();
        state.focus_create = false;
    }
    if response.changed() {
        state.create_error = None;
    }
    if let Ok(tag) = TagPath::parse(&state.create_text) {
        ui.label(
            RichText::new(tag.segments().collect::<Vec<_>>().join(" › "))
                .small()
                .weak(),
        );
    }
    if let Some(error) = state.create_error.as_deref() {
        ui.label(
            RichText::new(error)
                .small()
                .color(ui.visuals().error_fg_color),
        );
    }
    // A single-line TextEdit gives up focus on Enter, so the submission frame
    // sees `lost_focus()` rather than `has_focus()`.
    let enter = (response.has_focus() || response.lost_focus())
        && ui.input(|input| input.key_pressed(egui::Key::Enter));
    let mut submit = ui
        .horizontal(|ui| {
            let submit = ui
                .add_enabled(!busy, egui::Button::new("Create and add"))
                .clicked();
            let cancel = ui.button("Cancel").clicked();
            if cancel {
                state.create_open = false;
                state.create_text.clear();
                state.create_error = None;
                state.focus_create = false;
            }
            submit
        })
        .inner;
    submit |= enter;
    if !submit {
        return None;
    }

    match TagPath::parse(&state.create_text) {
        Err(error) => {
            state.create_error = Some(error.to_string());
            None
        }
        Ok(tag) => {
            let key = tag.key();
            let tag = all_tags
                .iter()
                .find(|existing| existing.key() == key)
                .cloned()
                .unwrap_or(tag);
            Some(TagMenuAction::Set { tag, attach: true })
        }
    }
}

fn draw_node(
    ui: &mut Ui,
    node: &TagTreeNode,
    state: &mut TagMenuState,
    counts: &BTreeMap<String, usize>,
    file_count: usize,
    filter: &str,
    busy: bool,
    depth: usize,
) -> Option<TagMenuAction> {
    let expanded = !filter.is_empty() || !state.collapsed.contains(&node.path);
    let is_group = !node.children.is_empty();
    let mut action = None;
    let mut expander_center = None;
    let row = ui.horizontal(|ui| {
        ui.add_space(depth as f32 * TAG_INDENT);
        if is_group {
            let expander = expander_button(ui, expanded);
            expander_center = Some(expander.rect.center());
            if expander
                .on_hover_text(if expanded { "Collapse" } else { "Expand" })
                .clicked()
                && filter.is_empty()
            {
                if expanded {
                    state.collapsed.insert(node.path.clone());
                } else {
                    state.collapsed.remove(&node.path);
                }
            }
        } else {
            ui.add_space(TAG_EXPANDER_SLOT);
        }
        if let Some(tag) = &node.tag {
            let count = counts.get(&tag.key()).copied().unwrap_or(0);
            let all = file_count > 0 && count == file_count;
            let mixed = count > 0 && count < file_count;
            let mut checked = all;
            let response = ui.add_enabled(
                !busy,
                Checkbox::without_text(&mut checked).indeterminate(mixed),
            );
            if response.changed() {
                action = Some(TagMenuAction::Set {
                    tag: tag.clone(),
                    attach: !all,
                });
            }
            // A parent that is itself a Tag is still a group header: it shares
            // the group's bold label and child guide with pure-prefix groups,
            // and differs only by keeping its checkbox and click target.
            let label_text = if is_group {
                RichText::new(node.name.as_str()).strong()
            } else {
                RichText::new(node.name.as_str())
            };
            // Long paths truncate at the menu's width cap; the hover tooltip
            // still gives the full path without widening the submenu.
            let label =
                ui.add_enabled(!busy, egui::Button::new(label_text).frame(false).truncate());
            if label.clicked() {
                action = Some(TagMenuAction::Set {
                    tag: tag.clone(),
                    attach: !all,
                });
            }
            let _ = label.on_hover_text(node.path.as_str());
        } else {
            let _ = ui
                .add(egui::Label::new(RichText::new(node.name.as_str()).strong()).truncate())
                .on_hover_text(node.path.as_str());
        }
    });
    if !expanded || !is_group {
        return action;
    }
    for child in &node.children {
        let child_action = draw_node(
            ui,
            child,
            state,
            counts,
            file_count,
            filter,
            busy,
            depth + 1,
        );
        if action.is_none() {
            action = child_action;
        }
    }
    // The guide hangs from the group's chevron column through every descendant,
    // ending at the last child row. Painting it after the children own their
    // guides means each depth keeps its own gutter without overlapping rows.
    if let Some(center) = expander_center {
        let end = ui.cursor().top() - ui.spacing().item_spacing.y;
        let color = ui.visuals().widgets.noninteractive.bg_stroke.color;
        ui.painter().vline(
            center.x,
            row.response.rect.bottom()..=end,
            egui::Stroke::new(1.0, color),
        );
    }
    action
}

/// The tree's disclosure chevron as a clickable menu row control. Painting goes
/// through the shared vector glyph, never a font character: the UI fonts do not
/// necessarily carry `▸`/`▾`.
fn expander_button(ui: &mut Ui, expanded: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), Sense::click());
    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&response);
        if response.hovered() || response.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(rect, visuals.corner_radius, visuals.weak_bg_fill);
        }
        kairos_editor_widgets::paint::chevron(
            ui.painter(),
            rect.center(),
            expanded,
            visuals.fg_stroke.color,
        );
    }
    kairos_editor_widgets::paint::labelled_widget_info(
        &response,
        egui::Role::Button,
        if expanded { "Collapse" } else { "Expand" },
        None,
    );
    response
}

#[derive(Debug, PartialEq, Eq)]
struct TagTreeNode {
    name: String,
    /// The full path of the grouping node; stable as the collapse key.
    path: String,
    /// Present only when this prefix is itself a Tag assigned by a file.
    tag: Option<TagPath>,
    children: Vec<TagTreeNode>,
}

fn build_tag_tree(tags: &[TagPath]) -> Vec<TagTreeNode> {
    let mut roots = Vec::new();
    for tag in tags {
        insert_tag(
            &mut roots,
            tag.segments().collect::<Vec<_>>().as_slice(),
            tag,
            "",
        );
    }
    sort_tree(&mut roots);
    roots
}

fn insert_tag(nodes: &mut Vec<TagTreeNode>, segments: &[&str], tag: &TagPath, prefix: &str) {
    let Some((name, rest)) = segments.split_first() else {
        return;
    };
    let path = if prefix.is_empty() {
        (*name).to_owned()
    } else {
        format!("{prefix}/{name}")
    };
    let position = match nodes.iter().position(|node| node.path == path) {
        Some(position) => position,
        None => {
            nodes.push(TagTreeNode {
                name: (*name).to_owned(),
                path: path.clone(),
                tag: None,
                children: Vec::new(),
            });
            nodes.len() - 1
        }
    };
    if rest.is_empty() {
        nodes[position].tag = Some(tag.clone());
    } else {
        insert_tag(&mut nodes[position].children, rest, tag, &path);
    }
}

fn sort_tree(nodes: &mut [TagTreeNode]) {
    nodes.sort_by(|left, right| {
        left.name
            .to_lowercase()
            .cmp(&right.name.to_lowercase())
            .then_with(|| left.name.cmp(&right.name))
    });
    for node in nodes {
        sort_tree(&mut node.children);
    }
}

/// Keep a node when its own Tag matches or any descendant survived; a
/// matching parent makes its whole subtree visible through the usual path
/// substring rule.
fn retain_matching(nodes: &mut Vec<TagTreeNode>, needle: &str) -> bool {
    nodes.retain_mut(|node| {
        let children = retain_matching(&mut node.children, needle);
        let itself = node
            .tag
            .as_ref()
            .is_some_and(|tag| tag.as_str().to_lowercase().contains(needle));
        itself || children
    });
    !nodes.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Rect;

    fn tag(path: &str) -> TagPath {
        TagPath::parse(path).unwrap()
    }

    #[test]
    fn the_tree_marks_only_actual_tags_and_groups_by_prefix() {
        let tree = build_tag_tree(&[tag("CombatSystem/Buffer"), tag("Enemy")]);
        assert_eq!(tree.len(), 2);
        assert_eq!(tree[0].name, "CombatSystem");
        assert!(tree[0].tag.is_none(), "a prefix alone is not a tag");
        assert_eq!(tree[0].children[0].name, "Buffer");
        assert!(tree[0].children[0].tag.is_some());
        assert_eq!(tree[1].name, "Enemy");
        assert!(tree[1].tag.is_some());

        let both = build_tag_tree(&[tag("CombatSystem"), tag("CombatSystem/Buffer")]);
        assert!(both[0].tag.is_some(), "a parent can itself be a tag");
        assert_eq!(both[0].children.len(), 1);
    }

    #[test]
    fn filtering_keeps_the_ancestors_of_matching_leaves() {
        let mut tree = build_tag_tree(&[tag("CombatSystem/Buffer"), tag("Enemy/Boss")]);
        assert!(retain_matching(&mut tree, "buffer"));
        assert_eq!(tree.len(), 1);
        assert_eq!(tree[0].name, "CombatSystem");
        assert_eq!(tree[0].children[0].name, "Buffer");
    }

    #[test]
    fn merging_scopes_is_case_insensitive_and_keeps_the_first_spelling() {
        let first = tag("CombatSystem/Buffer");
        let second = tag("combatsystem/buffer");
        let tags = merge_tags([&first, &second]);
        assert_eq!(tags, vec![tag("CombatSystem/Buffer")]);
    }

    #[test]
    fn selected_counts_show_all_mixed_and_none_for_a_multi_selection() {
        let index = TagIndex::from_records(
            [
                (
                    RelPath::parse("a.rs").unwrap(),
                    vec![tag("CombatSystem").to_string()],
                ),
                (
                    RelPath::parse("b.rs").unwrap(),
                    vec![tag("CombatSystem/Buffer").to_string()],
                ),
            ],
            1,
        );
        let counts = selected_counts(
            &index,
            &[
                RelPath::parse("a.rs").unwrap(),
                RelPath::parse("b.rs").unwrap(),
            ],
        );
        assert_eq!(counts.get("combatsystem"), Some(&1));
        assert_eq!(counts.get("combatsystem/buffer"), Some(&1));
        assert_eq!(counts.get("missing"), None);
    }

    fn rects_in(shape: &egui::Shape, out: &mut Vec<Rect>) {
        match shape {
            egui::Shape::Rect(rect) => out.push(rect.rect),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| rects_in(shape, out)),
            _ => {}
        }
    }

    fn text_rect(output: &egui::FullOutput, label: &str) -> Option<Rect> {
        fn walk(shape: &egui::Shape, label: &str, out: &mut Option<Rect>) {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    *out = Some(Rect::from_min_size(text.pos, text.galley.size()));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, label, out)),
                _ => {}
            }
        }
        let mut out = None;
        for clipped in &output.shapes {
            walk(&clipped.shape, label, &mut out);
        }
        out
    }

    fn text_rects(output: &egui::FullOutput) -> Vec<(String, Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(text) => out.push((
                    text.galley.text().to_owned(),
                    Rect::from_min_size(text.pos, text.galley.size()),
                )),
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| walk(shape, out));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// Vertical guide segments: `(x, top, bottom)`.
    fn vertical_guides(output: &egui::FullOutput) -> Vec<(f32, f32, f32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(f32, f32, f32)>) {
            match shape {
                egui::Shape::LineSegment { points, .. }
                    if (points[0].x - points[1].x).abs() < 0.01
                        && (points[0].y - points[1].y).abs() > 8.0 =>
                {
                    out.push((
                        points[0].x,
                        points[0].y.min(points[1].y),
                        points[0].y.max(points[1].y),
                    ));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// Filled triangle polygons: `(rect, center)`.
    fn triangles(output: &egui::FullOutput) -> Vec<(Rect, egui::Pos2)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(Rect, egui::Pos2)>) {
            match shape {
                egui::Shape::Path(path) if path.points.len() >= 3 => {
                    let count = path.points.len() as f32;
                    let sum = path
                        .points
                        .iter()
                        .fold(egui::Vec2::ZERO, |sum, point| sum + point.to_vec2());
                    out.push((
                        Rect::from_points(&path.points),
                        egui::pos2(sum.x / count, sum.y / count),
                    ));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn group_guides_and_indent_show_parent_child_relationships() {
        use egui::{Pos2, RawInput, UiBuilder, vec2};

        let ctx = egui::Context::default();
        let mut state = TagMenuState::default();
        let tags = [
            tag("CombatSystem"),
            tag("CombatSystem/Buffer"),
            tag("CombatSystem/Leaf"),
            tag("GroupOnly/Child"),
            tag("Standalone"),
        ];
        let counts = tags
            .iter()
            .map(|tag| (tag.key(), 1))
            .collect::<BTreeMap<_, _>>();
        let menu = Rect::from_min_size(Pos2::new(20.0, 20.0), vec2(270.0, 500.0));
        let mut input = RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 600.0)));
        input.time = Some(1.0);
        let output = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
            kairos_editor_widgets::menu::MenuStyle::default().apply(ui.style_mut());
            ui.scope_builder(UiBuilder::new().max_rect(menu), |ui| {
                ui.set_clip_rect(menu);
                let _ = contents(ui, &mut state, &tags, &counts, 1, true, false);
            });
        });

        let texts = text_rects(&output)
            .into_iter()
            .collect::<BTreeMap<String, Rect>>();
        let rect = |label: &str| {
            *texts
                .get(label)
                .unwrap_or_else(|| panic!("{label:?} is painted: {texts:?}"))
        };
        let parent = rect("CombatSystem");
        let buffer = rect("Buffer");
        let leaf = rect("Leaf");
        let pure_group = rect("GroupOnly");
        let pure_child = rect("Child");
        assert!(
            (buffer.left() - parent.left() - TAG_INDENT).abs() < 0.5,
            "a child Tag starts one indent and checkbox column after its parent: \
             parent {parent:?}, child {buffer:?}"
        );
        assert!(
            pure_child.left() > pure_group.left() + TAG_INDENT,
            "a pure-prefix group indents its children too: \
             group {pure_group:?}, child {pure_child:?}"
        );
        assert!(
            (buffer.left() - leaf.left()).abs() < 0.5,
            "sibling rows share one checkbox/label column: {buffer:?} vs {leaf:?}"
        );

        let guides = vertical_guides(&output);
        let chevrons = triangles(&output);
        for (group, child) in [("CombatSystem", "Buffer"), ("GroupOnly", "Child")] {
            let group_rect = rect(group);
            let child_rect = rect(child);
            let chevron = chevrons
                .iter()
                .find(|(rect, _)| {
                    (rect.center().y - group_rect.center().y).abs() < 6.0
                        && rect.right() <= group_rect.left()
                        && (rect.width() - 8.0).abs() < 0.5
                        && (rect.height() - 4.0).abs() < 0.5
                })
                .unwrap_or_else(|| panic!("{group} paints its expanded chevron: {chevrons:?}"));
            let center = chevron.1;
            let guide = guides
                .iter()
                .find(|(x, top, _)| {
                    (x - center.x).abs() < 0.6
                        && *top >= group_rect.bottom() - 1.0
                        && *top <= group_rect.bottom() + 8.0
                })
                .unwrap_or_else(|| panic!("{group} hangs a guide below its chevron: {guides:?}"));
            assert!(
                guide.1 >= group_rect.bottom() - 1.0,
                "the guide starts below the group row, not through its label: \
                 guide {guide:?}, group {group_rect:?}"
            );
            assert!(
                guide.2 >= child_rect.bottom(),
                "the guide reaches past the last child row: \
                 guide {guide:?}, child {child_rect:?}"
            );
        }
        assert_eq!(
            guides.len(),
            2,
            "only expanded groups with children paint guides: {guides:?}"
        );
    }

    #[test]
    fn the_hovered_tag_list_scroll_bar_hugs_the_menu_edge() {
        use egui::{Event, Pos2, RawInput, UiBuilder, vec2};

        let ctx = egui::Context::default();
        let mut state = TagMenuState::default();
        // Two rows per Tag: enough to overflow the 260 px list viewport.
        let tags: Vec<TagPath> = (0..14)
            .map(|index| tag(&format!("Group{index:02}/Child{index:02}")))
            .collect();
        let counts = tags
            .iter()
            .map(|tag| (tag.key(), 1))
            .collect::<BTreeMap<_, _>>();
        let menu = Rect::from_min_size(Pos2::new(20.0, 20.0), vec2(270.0, 600.0));
        let mut menu_width = 0.0;

        let mut time = 0.0;
        let mut run = |events: Vec<Event>, time: &mut f64| -> egui::FullOutput {
            *time += 0.05;
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(500.0, 700.0)));
            input.time = Some(*time);
            input.events = events;
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
                ui.scope_builder(UiBuilder::new().max_rect(menu), |ui| {
                    ui.set_clip_rect(menu);
                    let _ = contents(ui, &mut state, &tags, &counts, 1, true, false);
                    menu_width = ui.min_rect().width();
                });
            })
        };

        let output = run(Vec::new(), &mut time);
        let label = text_rect(&output, "Child01").expect("the overflowing list lays out Child01");
        // The floating scroll bar only becomes visible while the list is hovered,
        // which is exactly the state a click leaves the pointer in.
        let mut output = run(vec![Event::PointerMoved(label.center())], &mut time);
        for _ in 0..10 {
            output = run(Vec::new(), &mut time);
        }

        let mut rects = Vec::new();
        for clipped in &output.shapes {
            rects_in(&clipped.shape, &mut rects);
        }
        let bars: Vec<Rect> = rects
            .into_iter()
            .filter(|rect| {
                rect.height() > 40.0
                    && rect.width() < 12.0
                    && rect.min.y >= menu.top()
                    && rect.max.x <= menu.left() + menu_width + 1.0
            })
            .collect();
        assert!(
            !bars.is_empty(),
            "hovering an overflowing tag list paints its scroll bar"
        );
        for bar in bars {
            assert!(
                bar.left() >= menu.left() + menu_width - 12.0,
                "the scroll bar must sit at the menu's right edge, not beside the labels: \
                 bar {bar:?}, menu {menu:?}, width {menu_width}"
            );
        }
    }

    fn measured_menu_width(tags: &[TagPath]) -> f32 {
        use egui::{Pos2, RawInput, UiBuilder, vec2};

        let ctx = egui::Context::default();
        let mut state = TagMenuState::default();
        let counts = tags
            .iter()
            .map(|tag| (tag.key(), 1))
            .collect::<BTreeMap<_, _>>();
        let wide_popup = Rect::from_min_size(Pos2::new(20.0, 20.0), vec2(900.0, 500.0));
        let mut input = RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0)));
        input.time = Some(1.0);
        let mut width = 0.0;
        let _ = kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
            kairos_editor_widgets::menu::MenuStyle::default().apply(ui.style_mut());
            width = ui
                .scope_builder(UiBuilder::new().max_rect(wide_popup), |ui| {
                    ui.set_clip_rect(wide_popup);
                    let _ = contents(ui, &mut state, tags, &counts, 1, true, false);
                    ui.min_rect().width()
                })
                .inner;
        });
        width
    }

    #[test]
    fn the_tag_menu_width_follows_its_content_and_stays_bounded() {
        let short = [tag("Art/UI"), tag("CombatSystem/Buffer")];
        let long = [tag("Gameplay/CombatSystem/Projectiles/CooldownTimeline")];
        let huge = [tag(
            "Gameplay/CombatSystem/Projectiles/Cooldown/StatusEffects/Stun/\
             ExtendedDescriptionThatIsVeryLongIndeed",
        )];
        let short_width = measured_menu_width(&short);
        let long_width = measured_menu_width(&long);
        let huge_width = measured_menu_width(&huge);
        assert!(
            short_width >= TAG_MENU_MIN_WIDTH - 0.5 && short_width < 200.0,
            "short Tags get a narrower menu than the old fixed 270: {short_width}"
        );
        assert!(
            long_width > short_width && long_width <= TAG_MENU_MAX_WIDTH + 0.5,
            "a longer Tag widens the menu within the cap: short {short_width}, long {long_width}"
        );
        assert!(
            (huge_width - TAG_MENU_MAX_WIDTH).abs() < 0.5,
            "a very deep Tag path stops at the maximum width: {huge_width}"
        );
    }
}
