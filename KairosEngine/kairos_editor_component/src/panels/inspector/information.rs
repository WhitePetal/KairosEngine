use super::*;
use kairos_editor_core::asset_database::AssetIdentity;
use kairos_editor_widgets::{
    button::ButtonStyle,
    field::{FieldLabel, FieldStyle, ReferenceField, ReferenceIndicator},
};
use time::OffsetDateTime;

/// Compact label column, shared by file facts, references and library provenance.
pub(super) struct Rows {
    form: FormStyle,
    field: FieldStyle,
    button: ButtonStyle,
    row: usize,
}

fn line_text(ui: &mut Ui, rect: Rect, text: egui::RichText) -> egui::Response {
    let mut line = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    line.shrink_clip_rect(rect);
    line.add(egui::Label::new(text).truncate())
}

impl Rows {
    pub(super) fn new(frame: &Frame) -> Self {
        Self {
            form: frame.form_style().tokens(),
            field: frame.field_style(),
            button: frame.toolbar_style().button_style(),
            row: 0,
        }
    }

    fn band(&mut self, ui: &mut Ui) -> (egui::Id, Rect) {
        let height = self.form.row_height.max(self.field.height + 4.);
        let (id, rect) = ui.allocate_space(vec2(ui.available_width(), height));
        ui.painter()
            .rect_filled(rect, 0, self.form.row_fill(self.row));
        self.row += 1;
        (
            id,
            rect.shrink2(vec2(self.form.row_inset.min(rect.width() * 0.1), 0.)),
        )
    }

    fn line(&mut self, ui: &mut Ui, name: &str) -> Rect {
        let (id, mut area) = self.band(ui);
        let mut label = area;
        label.max.x = label.left() + (area.width() * 0.36).min(94.);
        if !name.is_empty() {
            FieldLabel::new(id.with("label"), name, &self.field).paint(ui, label, false);
            ui.interact(label, id.with("hint"), egui::Sense::hover())
                .on_hover_text(name);
        }
        area.min.x = (label.right() + self.form.label_gap).min(area.right());
        area
    }

    pub(super) fn value(&mut self, ui: &mut Ui, name: &str, value: &str, copy: bool) {
        let mut rect = self.line(ui, name);
        if copy && rect.width() >= 22. {
            let mut action = rect;
            action.min.x = rect.right() - 20.;
            rect.max.x = action.left() - 2.;
            let tip = format!("Copy {name}");
            let button = Button::icon_only(COPY, 14., &self.button)
                .height(18.)
                .width(20.)
                .icon_tint(self.field.text.text_color())
                .tooltip(&tip);
            if ui.place(action, button).clicked() {
                ui.ctx().copy_text(value.to_owned());
            }
        }
        if rect.width() > 0. {
            line_text(ui, rect, self.field.text.rich(value)).on_hover_text(value);
        }
    }
}

pub(super) fn show(ui: &mut Ui, frame: &Frame, paths: &[&RelPath]) {
    let project = &frame.state.project;
    let index = &frame.state.assets.records;
    let mut rows = Rows::new(frame);
    if let [path] = paths {
        rows.value(ui, "Path", path.as_str(), true);
        rows.value(ui, "Type", &humanize(kind(frame.state, path)), false);
        if !index.ready() {
            return;
        }
        if let Some(facts) = index.facts(path) {
            if let Some(asset) = &facts.asset {
                rows.value(ui, "GUID", &asset.guid.to_string(), true);
            }
            if let Some(size) = facts.bytes {
                rows.value(ui, "Size", &size_text(size), false);
            }
            if let Some(modified) = facts.modified {
                let t = OffsetDateTime::from(modified);
                rows.value(
                    ui,
                    "Modified",
                    &format!(
                        "{} {:02}:{:02}:{:02} UTC",
                        t.date(),
                        t.hour(),
                        t.minute(),
                        t.second()
                    ),
                    false,
                );
            }
        }
    } else {
        if index.ready() {
            let bytes = paths
                .iter()
                .filter_map(|path| index.facts(path)?.bytes)
                .sum();
            rows.value(ui, "Total size", &size_text(bytes), false);
        }
        egui::ScrollArea::vertical()
            .id_salt("files")
            .max_height(144.)
            .show_rows(ui, rows.form.row_height, paths.len(), |ui, range| {
                for i in range {
                    let path = paths[i];
                    let (rect, _) = ui.allocate_exact_size(
                        vec2(ui.available_width(), rows.form.row_height),
                        egui::Sense::hover(),
                    );
                    ui.painter()
                        .rect_filled(rect, 0, rows.form.row_fill(i + rows.row));
                    let mut area = rect.shrink2(vec2(rows.form.row_inset, 0.));
                    if area.width() < 24. {
                        continue;
                    }
                    ui_image::paint(
                        ui,
                        Rect::from_center_size(area.left_center() + vec2(8., 0.), vec2(16., 16.)),
                        &file_icon(ui, project, path),
                        Color32::WHITE,
                    );
                    area.min.x += 22.;
                    let error = index.facts(path).and_then(|f| f.error.as_deref());
                    let text = if let Some(reason) = error {
                        format!("{path} · {reason}")
                    } else {
                        path.to_string()
                    };
                    let mut label = rows.field.text.rich(&text);
                    if error.is_some() {
                        label = label.color(ui.visuals().warn_fg_color);
                    }
                    line_text(ui, area, label).on_hover_text(text);
                }
            });
    }
}

fn size_text(size: u64) -> String {
    if size < 1000 {
        return format!("{size} bytes");
    }
    format!("{}  ({size} bytes)", crate::panels::format_bytes(size))
}

pub(super) fn references(
    ui: &mut Ui,
    frame: &Frame,
    binding: Binding,
    path: &RelPath,
    out: &mut UiOut,
) {
    let project = &frame.state.project;
    let index = &frame.state.assets.records;
    if !index.ready() {
        ui.weak("Waiting for the project index…");
        return;
    }
    let Some(facts) = index.facts(path) else {
        return;
    };
    let Some(asset) = &facts.asset else { return };
    if index.resolve(asset).is_err() {
        ui.weak("Cannot resolve a unique asset.");
        return;
    }
    let mut rows = Rows::new(frame);
    let incomplete = index.incomplete_scan || index.diagnostics > 0;
    if facts.dependencies.is_empty() {
        rows.value(
            ui,
            "Dependencies",
            if facts.error.is_some() {
                "Unavailable"
            } else {
                "None"
            },
            false,
        );
    }
    // Let the name occupy the full width when the type would be squeezed out.
    let stack = ui.available_width() < 280.;
    let mut reference =
        |ui: &mut Ui, title: &str, first: bool, key: &AssetIdentity, source: Option<&RelPath>| {
            let area = if stack {
                if first {
                    let (id, label) = rows.band(ui);
                    FieldLabel::new(id, title, &rows.field).paint(ui, label, false);
                }
                rows.band(ui).1
            } else {
                rows.line(ui, if first { title } else { "" })
            };
            let rect = Rect::from_center_size(area.center(), vec2(area.width(), rows.field.height));
            if !ui.is_rect_visible(rect) {
                return;
            }
            let (label, icon, indicator, tip) = match index.resolve(key) {
                Ok(target) => {
                    let name = crate::panels::project::rows::display_name(target.name(), false);
                    (
                        format!("{name} ({})", humanize(key.asset_type.as_str())),
                        Some(file_icon(ui, project, target)),
                        ReferenceIndicator::Locked(icons(ui).locked),
                        format!(
                            "Read-only · Click to locate in Project\n{target} ({})\n{}",
                            humanize(key.asset_type.as_str()),
                            key.guid
                        ),
                    )
                }
                Err(reason) => (
                    format!("{reason} ({})", humanize(key.asset_type.as_str())),
                    None,
                    ReferenceIndicator::Unavailable,
                    format!("{reason}\n{} · {}", key.asset_type, key.guid),
                ),
            };
            let id = ui.make_persistent_id((title, key.guid, &key.asset_type, source));
            let response = ReferenceField {
                label: &label,
                icon: icon.as_deref(),
                indicator,
                style: &rows.field,
            }
            .show(ui, id, rect)
            .on_hover_text(tip);
            if response.clicked() {
                out.push(Action::Inspector(InspectorAction::Locate {
                    binding,
                    target: key.clone(),
                }));
            }
        };
    for (i, key) in facts.dependencies.iter().enumerate() {
        reference(ui, "Dependencies", i == 0, key, None);
    }
    let mut first = true;
    for path in index.referenced_by(asset.guid) {
        let Some(source) = index.facts(path) else {
            continue;
        };
        let Some(key) = &source.asset else {
            continue;
        };
        reference(ui, "Referenced By", first, key, Some(path));
        first = false;
        for edge in &source.dependencies {
            if edge.guid == asset.guid && edge.asset_type != asset.asset_type {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("Expected {}, found {}", edge.asset_type, asset.asset_type),
                );
            }
        }
    }
    if first {
        rows.value(
            ui,
            "Referenced By",
            if incomplete { "Unknown" } else { "None" },
            false,
        );
    }
    if incomplete {
        ui.weak(format!(
            "Partial results · {} file errors",
            index.diagnostics
        ));
    }
}
