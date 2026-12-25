//! The shared Tag picker used by the Project panel and the Library Browser.
//!
//! The picker is a submenu rather than a chain of per-level menus: its whole
//! hierarchy lives in one scrollable panel, with a filter field and
//! `Create Tag…` pinned at the top. It shows *all* tags in `all_tags`; the
//! selected files' index only decides each checkbox's state (none/all/mixed).
//!
//! A click returns a [`TagMenuAction`] but does not close the picker: one Tag
//! edit is immediately followed by another often enough that closing after
//! every checkbox would be hostile. The owning panel decides when its context
//! menu closes.

use std::collections::{BTreeMap, BTreeSet};

use egui::{Checkbox, RichText, Ui};
use kairos_editor_core::project::{RelPath, TagIndex, TagPath};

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
pub(crate) fn selected_counts(index: &TagIndex, selected: &[RelPath]) -> BTreeMap<String, usize> {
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
        .map(|tag| tag.segments().collect::<Vec<_>>().join(" / "))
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
    ui.set_min_width(270.0);

    if !ready {
        ui.label(RichText::new("Loading tags…").weak());
        ui.label(
            RichText::new("Tag search and editing become available when the index is ready.")
                .small()
                .weak(),
        );
        return action;
    }
    if busy {
        ui.label(RichText::new("Updating tags…").weak());
    }

    ui.label(
        RichText::new(match file_count {
            1 => String::from("1 file"),
            count => format!("{count} files"),
        })
        .small()
        .weak(),
    );
    ui.add(
        egui::TextEdit::singleline(&mut state.filter)
            .hint_text("Filter tags…")
            .desired_width(250.0),
    );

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
    ui.separator();

    let filter = state.filter.trim().to_lowercase();
    let mut tree = build_tag_tree(all_tags);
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
        .show(ui, |ui| {
            for node in &tree {
                if action.is_some() {
                    break;
                }
                action = draw_node(ui, node, state, counts, file_count, &filter, busy, 0);
            }
        });
    action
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
            .desired_width(250.0),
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
    let mut action = None;
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 12.0);
        if node.children.is_empty() {
            ui.add_space(16.0);
        } else {
            let arrow = if expanded { "▾" } else { "▸" };
            if ui
                .add(egui::Button::new(arrow).frame(false))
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
            let label = ui.add_enabled(!busy, egui::Button::new(node.name.as_str()).frame(false));
            if label.clicked() {
                action = Some(TagMenuAction::Set {
                    tag: tag.clone(),
                    attach: !all,
                });
            }
        } else {
            ui.label(RichText::new(node.name.as_str()).strong());
        }
    });
    if action.is_some() || !expanded {
        return action;
    }
    for child in &node.children {
        action = draw_node(
            ui,
            child,
            state,
            counts,
            file_count,
            filter,
            busy,
            depth + 1,
        );
        if action.is_some() {
            break;
        }
    }
    action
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
}
