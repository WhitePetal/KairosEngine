//! The Inspector shell owns only this tab's view. Its target is always
//! resolved from the committed binding, including the footer and library.
mod information;
mod library;

use super::{
    project::style::ProjectStyle,
    tag_menu::{self, project_tag_choices},
};
use crate::frame::{Frame, UiOut};
use crate::panel::Panel;
use egui::{Color32, Context, Rect, Ui, vec2};
use kairos_editor_core::inspector::{Binding, InspectorAction};
use kairos_editor_core::project::RelPath;
use kairos_editor_core::{Action, LayoutAction, ProjectState};
use kairos_editor_widgets::{
    button::Button,
    form::{FormStyle, humanize},
};
use kairos_editor_widgets::{style::Style, ui_image};

const TAB_ICON: &str = "Preferences/Textures/tab_icons/inspector.png";

const COPY: &str = "Preferences/Textures/inspector/copy.png";
const FOOTER: f32 = 28.;

struct Icons {
    locked: &'static str,
    unlocked: &'static str,
    tag: &'static str,
}

const DARK: Icons = Icons {
    locked: "Preferences/Textures/inspector/locked.png",
    unlocked: "Preferences/Textures/inspector/unlocked.png",
    tag: "Preferences/Textures/inspector/tag.png",
};
const LIGHT: Icons = Icons {
    locked: "Preferences/Textures/inspector/light/locked.png",
    unlocked: "Preferences/Textures/inspector/light/unlocked.png",
    tag: "Preferences/Textures/inspector/light/tag.png",
};

fn icons(ui: &Ui) -> &'static Icons {
    if ui.visuals().dark_mode {
        &DARK
    } else {
        &LIGHT
    }
}

#[derive(Default)]
pub(crate) struct InspectorPanel {
    picker: tag_menu::TagMenuState,
    previous: Option<egui::Id>,
    follow_validity: Option<(Binding, u64, bool)>,
}

impl InspectorPanel {
    /// The tab and body share validation even across repeated egui passes.
    fn follow_valid(&mut self, frame: &Frame, binding: Binding) -> bool {
        let records = &frame.state.assets.records;
        if !records.ready() {
            self.follow_validity = None;
            return false;
        }
        if let Some((cached, revision, valid)) = self.follow_validity
            && cached == binding
            && revision == records.revision
        {
            return valid;
        }
        let valid = frame
            .state
            .selection
            .all_resolved(&frame.state.project.tree, records);
        self.follow_validity = Some((binding, records.revision, valid));
        valid
    }
}

#[crate::panel(INSPECTOR = "inspector")]
impl Panel for InspectorPanel {
    fn icon(&self) -> Option<&str> {
        Some(TAB_ICON)
    }
    fn init(&mut self, ctx: &Context) {
        ui_image::preload(ctx, TAB_ICON);
        ui_image::preload(ctx, COPY);
        for skin in [DARK, LIGHT] {
            for icon in [skin.locked, skin.unlocked, skin.tag] {
                ui_image::preload(ctx, icon);
            }
        }
    }
    fn scroll_bars(&self) -> [bool; 2] {
        [false, false]
    }
    fn title(&self, _frame: &Frame) -> egui::WidgetText {
        "Inspector".into()
    }
    fn bar_width(&self) -> f32 {
        24.
    }
    fn bar_ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let Some(id) = frame.instance else {
            return;
        };
        let binding = frame.state.inspector.binding(id, frame.state);
        let bg = ui.visuals().panel_fill;
        let strip = if bg.intensity() < 0.5 { &DARK } else { &LIGHT };
        let (icon, tip) = if binding.locked {
            (
                strip.locked,
                "Unlock Inspector and follow the current selection",
            )
        } else {
            (strip.unlocked, "Lock Inspector to this selection")
        };
        let mut style = frame.toolbar_style().button_style();
        let contrast = if bg.intensity() < 0.5 {
            Color32::WHITE
        } else {
            Color32::BLACK
        };
        style.hover_fill = bg.lerp_to_gamma(contrast, 0.10);
        style.active_fill = bg.lerp_to_gamma(contrast, 0.16);
        let button = Button::icon_only(icon, 16., &style)
            .id(egui::Id::unique(("inspector-lock", id)))
            .width(self.bar_width())
            .height(20.)
            .selected(binding.locked)
            .tooltip(tip);
        if ui
            .add_enabled(binding.locked || self.follow_valid(frame, binding), button)
            .on_disabled_hover_text("Select a valid target and wait for indexing")
            .clicked()
        {
            out.push(Action::Inspector(InspectorAction::ToggleLock(binding)));
        }
    }
    fn context_menu(&mut self, ui: &mut Ui, _frame: &Frame, out: &mut UiOut) {
        if ui.button("New Inspector").clicked() {
            out.push(Action::Layout(LayoutAction::NewInspector));
            ui.close();
        }
    }
    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let Some(id) = frame.instance else {
            return;
        };
        let project = &frame.state.project;
        let inspector = &frame.state.inspector;
        let binding = inspector.binding(id, frame.state);
        let targets = inspector.paths(id, frame.state);
        let paths: Vec<_> = targets
            .iter()
            .filter_map(|p| p.as_ref().ok().copied())
            .collect();
        let index = &frame.state.assets.records;
        let valid = if binding.locked {
            // Locked targets have already been resolved by InspectorState::paths.
            index.ready()
                && paths.len() == targets.len()
                && paths
                    .iter()
                    .all(|p| index.facts(p).is_some_and(|facts| facts.error.is_none()))
        } else {
            self.follow_valid(frame, binding)
        };
        let scope = egui::Id::unique(("inspector", id, &paths));
        if self.previous != Some(scope) {
            self.picker.reset();
            self.previous = Some(scope);
        }
        ui.scope_builder(egui::UiBuilder::new().scope_id(scope), |ui| {
            let form = frame.form_style().tokens();
            ui.painter()
                .rect_filled(ui.available_rect_before_wrap(), 0, form.row_odd);
            ui.set_width(ui.available_width());
            if index.loading && !binding.locked {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.weak("Indexing…");
                });
            }
            let files: Vec<_> = paths
                .iter()
                .copied()
                .filter(|path| {
                    kairos_editor_core::asset_database::taggable(
                        &project.tree,
                        project.file_types,
                        path,
                    )
                })
                .collect();
            ui.spacing_mut().item_spacing.y = 0.;
            let footer = if files.is_empty() { 0. } else { FOOTER };
            let height = (ui.available_height() - footer).max(0.);
            egui::ScrollArea::vertical()
                .id_salt("properties")
                .auto_shrink([false, false])
                .max_height(height)
                .show(ui, |ui| {
                    if let Some(error) = &index.error {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    if targets.is_empty() {
                        ui.add_space(24.);
                        ui.vertical_centered(|ui| {
                            ui.add(
                                ui_image::get_image(TAB_ICON)
                                    .fit_to_exact_size(egui::Vec2::splat(24.))
                                    .tint(Color32::from_white_alpha(150)),
                            );
                            ui.add_space(6.);
                            ui.weak("Select a file or folder in Project.");
                        });
                        return;
                    }
                    if binding.locked && index.loading {
                        ui.spinner();
                        ui.weak("Resolving locked selection…");
                        return;
                    }
                    for error in targets.iter().filter_map(|target| target.as_ref().err()) {
                        ui.colored_label(ui.visuals().error_fg_color, error);
                    }
                    if paths.is_empty() {
                        return;
                    }
                    header(ui, frame.state, &paths, targets.len(), &form);
                    section(ui, &form, "Asset Information", |ui| {
                        information::show(ui, frame, &paths)
                    });
                    if let [path] = paths.as_slice()
                        && targets.len() == 1
                    {
                        if let Some(facts) = index.facts(path) {
                            if let Some(error) = &facts.error {
                                ui.colored_label(ui.visuals().error_fg_color, error);
                            }
                            if let Some(asset) = &facts.asset {
                                if index.ready()
                                    && let Err(reason) = index.resolve(asset)
                                {
                                    ui.colored_label(ui.visuals().error_fg_color, reason);
                                }
                                section(ui, &form, "References", |ui| {
                                    information::references(ui, frame, binding, path, out)
                                });
                            }
                        }
                        if frame
                            .state
                            .asset_libraries
                            .provenance_for_path(path.as_str())
                            .is_some()
                        {
                            section(ui, &form, "Asset Library", |ui| {
                                ui.add_enabled_ui(valid, |ui| {
                                    library::show(ui, frame, out, path, binding)
                                });
                            });
                        }
                    }
                    if let Some(error) = &project.error {
                        ui.colored_label(ui.visuals().error_fg_color, &error.message);
                    }
                });
            if !files.is_empty() {
                ui.add_enabled_ui(valid, |ui| self.tags(ui, frame, out, binding, &files));
            }
        });
    }
}

impl InspectorPanel {
    fn tags(
        &mut self,
        ui: &mut Ui,
        frame: &Frame,
        out: &mut UiOut,
        binding: Binding,
        files: &[&RelPath],
    ) {
        let tags = &frame.state.assets.tags;
        let counts = tag_menu::selected_counts(&tags.index, files.iter().copied());
        let summary = if !tags.ready || tags.loading {
            "Loading…".into()
        } else if tags.writing() {
            "Updating…".into()
        } else if counts.values().any(|count| *count != files.len()) {
            "Mixed".into()
        } else if counts.is_empty() {
            "No tags".into()
        } else {
            tags.index
                .tags_for(files[0])
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let form = frame.form_style().tokens();
        let field = frame.field_style();
        let (rect, button) =
            ui.allocate_exact_size(vec2(ui.available_width(), FOOTER), egui::Sense::click());
        let button = button
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!("Edit tags for this selection\n{summary}"));
        button.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), "Edit tags")
        });
        let painter = ui.painter_at(rect);
        painter.rect_filled(
            rect,
            0,
            if button.hovered() {
                form.group_hover
            } else {
                form.group_fill
            },
        );
        painter.hline(rect.x_range(), rect.top(), (1., field.edge));
        let left = rect.left_center() + vec2(form.row_inset, 0.);
        ui_image::paint(
            ui,
            Rect::from_center_size(left + vec2(10., 0.), vec2(20., 15.)),
            icons(ui).tag,
            Color32::WHITE,
        );
        let title = form.group_text.layout(ui, "Tags");
        let start = left.x + 26.;
        let value = start + title.size().x + 12.;
        painter.galley(
            egui::pos2(start, left.y - title.size().y * 0.5),
            title,
            field.label,
        );
        let end = rect.right() - form.row_inset - 6.;
        if end > value {
            kairos_editor_widgets::paint::caret(&painter, egui::pos2(end, left.y), field.label);
            let mut area = rect;
            area.min.x = value;
            area.max.x = (end - 10.).max(value);
            let text = if counts.is_empty() {
                field.text.color(secondary(form.row_odd, field.label))
            } else {
                field.text
            };
            painter.with_clip_rect(area).text(
                area.left_center(),
                egui::Align2::LEFT_CENTER,
                summary,
                text.font_id(ui.style()),
                text.text_color(),
            );
        }
        if egui::Popup::from_toggle_button_response(&button)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let choices = project_tag_choices(&tags.index, &frame.state.asset_libraries);
                if let Some(tag_menu::TagMenuAction::Set { tag, attach }) = tag_menu::contents(
                    ui,
                    &mut self.picker,
                    &choices,
                    &counts,
                    files.len(),
                    tags.ready && !tags.loading,
                    tags.writing(),
                ) {
                    out.push(Action::Inspector(InspectorAction::SetTag {
                        binding,
                        tag,
                        attach,
                    }));
                }
            })
            .is_none()
        {
            self.picker.reset();
        }
    }
}

fn kind<'a>(state: &'a kairos_editor_core::EditorState, path: &RelPath) -> &'a str {
    let project = &state.project;
    if project.tree.get(path).is_some_and(|n| n.is_folder()) {
        return "Folder";
    }
    if let Some(asset) = state
        .assets
        .records
        .facts(path)
        .and_then(|f| f.asset.as_ref())
    {
        return asset.asset_type.as_str();
    }
    project
        .file_types
        .lookup(path.name())
        .map_or("File", |f| f.id)
}

fn section(ui: &mut Ui, form: &FormStyle, title: &str, contents: impl FnOnce(&mut Ui)) {
    let id = ui.make_persistent_id(title);
    let mut state =
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true);
    let response = form.foldout(ui, id, ui.available_width(), 0, title, !state.is_open());
    ui.painter().hline(
        response.rect.x_range(),
        response.rect.top(),
        (1., ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
    if response.clicked() {
        state.toggle(ui);
        state.store(ui.ctx());
    }
    if state.is_open() {
        ui.push_id(title, contents);
    }
}

fn file_icon(ui: &Ui, project: &ProjectState, path: &RelPath) -> String {
    use std::sync::LazyLock;
    static PROJECT_DARK: LazyLock<ProjectStyle> = LazyLock::new(ProjectStyle::dark);
    static PROJECT_LIGHT: LazyLock<ProjectStyle> = LazyLock::new(ProjectStyle::light);
    let style = if ui.visuals().dark_mode {
        &PROJECT_DARK
    } else {
        &PROJECT_LIGHT
    };
    if project.tree.get(path).is_some_and(|n| n.is_folder()) {
        style.icons.folder.clone()
    } else if let Some(name) = project.file_types.icon(path.name()) {
        format!("{}/{name}", style.type_icon_root)
    } else {
        style.icons.file.clone()
    }
}

fn secondary(bg: Color32, text: Color32) -> Color32 {
    bg.lerp_to_gamma(text, 0.78)
}

fn header(
    ui: &mut Ui,
    state: &kairos_editor_core::EditorState,
    paths: &[&RelPath],
    count: usize,
    form: &FormStyle,
) {
    let project = &state.project;
    let (title, detail) = if count == 1 {
        (paths[0].name().to_owned(), humanize(kind(state, paths[0])))
    } else {
        let mut counts = std::collections::BTreeMap::new();
        for path in paths {
            *counts.entry(kind(state, path)).or_insert(0) += 1;
        }
        let summary = counts
            .iter()
            .map(|(kind, n)| format!("{} × {n}", humanize(kind)))
            .collect::<Vec<_>>()
            .join("   ");
        (format!("{count} selected"), summary)
    };
    egui::Frame::new()
        .inner_margin(egui::Margin::symmetric(form.row_inset as i8, 8))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let icon = file_icon(ui, project, paths[0]);
                let (rect, _) =
                    ui.allocate_exact_size(egui::Vec2::splat(34.), egui::Sense::hover());
                if count > 1 {
                    if let Some(other) = paths.get(1) {
                        ui_image::paint(
                            ui,
                            Rect::from_min_size(rect.min, vec2(26., 26.)),
                            &file_icon(ui, project, other),
                            Color32::WHITE,
                        );
                    }
                    ui_image::paint(
                        ui,
                        Rect::from_min_size(rect.min + vec2(8., 8.), vec2(26., 26.)),
                        &icon,
                        Color32::WHITE,
                    );
                } else {
                    ui_image::paint(ui, rect, &icon, Color32::WHITE);
                }
                ui.vertical(|ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(&title).size(14.).strong()).truncate(),
                    )
                    .on_hover_text(if count == 1 {
                        paths[0].as_str()
                    } else {
                        &title
                    });
                    ui.add_space(2.);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&detail)
                                .size(12.)
                                .color(secondary(form.row_odd, form.group_text.text_color())),
                        )
                        .truncate(),
                    )
                    .on_hover_text(detail);
                });
            });
        });
}
