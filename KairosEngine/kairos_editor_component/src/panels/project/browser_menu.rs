//! Context-menu model shared by the Project panel and the embedded Library
//! Browser.
//!
//! Both surfaces browse the same two-pane tree/content layout and must offer
//! the same commands with the same eligibility rules. This module owns the
//! command vocabulary and the standard item order; the panels only adapt the
//! resulting command to their own action outbox or local state. Tag stays a
//! caller-drawn submenu because its choices come from different indexes (the
//! Project panel merges project + Library tags, the Library Browser uses only
//! its selected Library snapshot).

use egui::Ui;
use kairos_editor_core::external_launchers::ask_candidates;
use kairos_editor_core::project::{CreateKind, Node, ProjectState, RelPath};
use kairos_editor_core::{DetectedAppKind, ExternalLaunchersState, ResolvedTarget};
use kairos_editor_widgets::menu::{self, MenuStyle};
use strum::IntoEnumIterator;

use super::selection::selection_targets;
use super::toolbar;

/// What a context-menu item asked its panel to do.
///
/// The popup callback records one command instead of mutating panel state
/// mid-popup; the panel applies it once the menu has closed. Both panels match
/// this enum exhaustively, so a new command cannot be implemented on only one
/// surface.
#[derive(Clone, Debug)]
pub(crate) enum BrowserMenuCommand {
    /// The selection this menu should open: files, or one folder to enter.
    Open {
        targets: Vec<RelPath>,
    },
    /// Import the selected library entry into the project.
    Import {
        paths: Vec<RelPath>,
    },
    /// Publish the selected project assets back into a local Asset Library.
    Publish {
        paths: Vec<RelPath>,
    },
    /// One chosen application for one file, this time only.
    OpenWith {
        path: RelPath,
        target: ResolvedTarget,
    },
    /// The native picker behind `Open With -> Choose program…`.
    OpenWithBrowse {
        path: RelPath,
    },
    Create {
        parent: RelPath,
        name: &'static str,
        kind: CreateKind,
    },
    Rename {
        path: RelPath,
    },
    CopyPath {
        path: RelPath,
    },
    Reveal {
        path: RelPath,
    },
    Delete {
        paths: Vec<RelPath>,
    },
}

/// Resolved eligibility and target sets for one open context menu.
#[derive(Clone, Debug)]
pub(crate) struct BrowserMenuTargets {
    /// The clicked row, or the active folder for a background menu.
    pub(crate) path: RelPath,
    /// Where Create lands: the clicked folder, the clicked file's parent, or
    /// the active folder for a background menu.
    pub(crate) directory: RelPath,
    pub(crate) is_root: bool,
    /// Selection-scoped Open targets; empty for a background menu.
    pub(crate) open_targets: Vec<RelPath>,
    /// Set only when exactly one file is being opened.
    pub(crate) single_file: Option<RelPath>,
    pub(crate) can_open: bool,
    /// Files among the selection the Tag submenu applies to.
    pub(crate) tag_targets: Vec<RelPath>,
    /// Selection-scoped Delete targets (the clicked row when it is not part of
    /// the selection).
    pub(crate) delete_targets: Vec<RelPath>,
}

/// Which browser commands a surface may offer.
///
/// The Project panel and local Asset Libraries are fully editable. A remote Git
/// library is browsed from its metadata snapshot only: folders can still be
/// opened for navigation and their library-relative path copied, but nothing
/// can be created, renamed, deleted, tagged, revealed or opened from local disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BrowserMenuCapabilities {
    /// Create, Rename, Delete and the caller's Tag submenu are offered.
    pub(crate) edits: bool,
    /// Files can be opened, opened with an application, or revealed locally.
    pub(crate) opens_content: bool,
    /// Library entries offer `Import to Project…`.
    pub(crate) imports: bool,
    /// Project selections offer `Publish to Asset Library…`.
    pub(crate) publishes: bool,
}

impl BrowserMenuCapabilities {
    /// A local Project panel or local library: every command is available.
    pub(crate) const EDITABLE: Self = Self {
        edits: true,
        opens_content: true,
        imports: false,
        publishes: true,
    };
    /// A local library browser: editable library files plus import.
    pub(crate) const LIBRARY_EDITABLE: Self = Self {
        edits: true,
        opens_content: true,
        imports: true,
        publishes: false,
    };
    /// A remote Git library: navigation and Copy Path only.
    pub(crate) const REMOTE_READ_ONLY: Self = Self {
        edits: false,
        opens_content: false,
        imports: true,
        publishes: false,
    };
}

impl BrowserMenuTargets {
    /// Resolve menu targets against the visible tree. Returns `None` when the
    /// row vanished under an open menu (for example after a watcher rescan).
    pub(crate) fn resolve(project: &ProjectState, path: RelPath, background: bool) -> Option<Self> {
        let node = project.tree.get(&path)?;
        let directory = if node.is_folder() {
            path.clone()
        } else {
            path.parent().unwrap_or_default()
        };
        let is_root = path.is_root();
        let open_targets = if background {
            Vec::new()
        } else {
            selection_targets(project, &path)
        };
        let single_file = (open_targets.len() == 1
            && project
                .tree
                .get(&open_targets[0])
                .is_some_and(|node| !node.is_folder()))
        .then(|| open_targets[0].clone());
        let single_folder = open_targets.len() == 1
            && !is_root
            && project
                .tree
                .get(&open_targets[0])
                .is_some_and(Node::is_folder);
        let can_open = single_file.is_some()
            || single_folder
            || open_targets.iter().any(|target| {
                project
                    .tree
                    .get(target)
                    .is_some_and(|node| !node.is_folder())
            });
        let tag_targets = if background {
            Vec::new()
        } else {
            open_targets
                .iter()
                .filter(|target| {
                    project
                        .tree
                        .get(target)
                        .is_some_and(|node| !node.is_folder())
                })
                .cloned()
                .collect()
        };
        let delete_targets = selection_targets(project, &path);
        Some(Self {
            path,
            directory,
            is_root,
            open_targets,
            single_file,
            can_open,
            tag_targets,
            delete_targets,
        })
    }
}

/// Draw the standard context-menu items and return the picked command.
///
/// Item order is Unity's: Open / Open With, separator, Create, the caller's
/// Tag submenu, separator, Rename / Copy Path / Reveal, separator, Delete.
pub(crate) fn items(
    ui: &mut Ui,
    project: &ProjectState,
    external: &ExternalLaunchersState,
    targets: &BrowserMenuTargets,
    capabilities: BrowserMenuCapabilities,
    tag: impl FnOnce(&mut Ui),
) -> Option<BrowserMenuCommand> {
    let mut command = None;
    let single_folder = targets.open_targets.len() == 1
        && !targets.is_root
        && project
            .tree
            .get(&targets.open_targets[0])
            .is_some_and(Node::is_folder);
    // A read-only remote library can still enter a folder; files have no local
    // bytes to open.
    let show_open = if capabilities.opens_content {
        targets.can_open
    } else {
        single_folder
    };
    if show_open && menu::menu_item(ui, "Open").clicked() {
        command = Some(BrowserMenuCommand::Open {
            targets: targets.open_targets.clone(),
        });
    }
    if capabilities.imports
        && let Some(file) = &targets.single_file
        && menu::menu_item(ui, "Import to Project…").clicked()
    {
        command = Some(BrowserMenuCommand::Import {
            paths: vec![file.clone()],
        });
    }
    if capabilities.publishes
        && !targets.open_targets.is_empty()
        && menu::menu_item(ui, "Publish to Asset Library…").clicked()
    {
        command = Some(BrowserMenuCommand::Publish {
            paths: targets.open_targets.clone(),
        });
    }
    if capabilities.opens_content
        && let Some(file) = &targets.single_file
    {
        let mut chosen = None;
        let mut browse = false;
        let _ = menu::submenu(ui, "Open With", |ui| {
            open_with_menu(ui, external, &mut chosen, &mut browse);
        });
        if let Some(target) = chosen {
            command = Some(BrowserMenuCommand::OpenWith {
                path: file.clone(),
                target,
            });
        } else if browse {
            command = Some(BrowserMenuCommand::OpenWithBrowse { path: file.clone() });
        }
    }
    if show_open {
        menu::menu_separator(ui);
    }
    if capabilities.edits {
        let mut create_choice = None;
        menu::submenu(ui, "Create", |ui| {
            toolbar::create_menu(
                ui,
                project.file_types.create_entries(),
                &[],
                &targets.directory,
                &mut create_choice,
            );
        });
        if let Some(choice) = create_choice {
            command = Some(BrowserMenuCommand::Create {
                parent: choice.parent,
                name: choice.name,
                kind: choice.kind,
            });
        }
        tag(ui);
        menu::menu_separator(ui);
    }
    if capabilities.edits && menu::menu_item_enabled(ui, "Rename", !targets.is_root).clicked() {
        command = Some(BrowserMenuCommand::Rename {
            path: targets.path.clone(),
        });
    }
    if menu::menu_item_enabled(ui, "Copy Path", !targets.is_root).clicked() {
        command = Some(BrowserMenuCommand::CopyPath {
            path: targets.path.clone(),
        });
    }
    if capabilities.opens_content && menu::menu_item(ui, "Reveal").clicked() {
        command = Some(BrowserMenuCommand::Reveal {
            path: targets.path.clone(),
        });
    }
    if capabilities.edits {
        menu::menu_separator(ui);
        if menu::menu_item_enabled(ui, "Delete", !targets.is_root).clicked() {
            command = Some(BrowserMenuCommand::Delete {
                paths: targets.delete_targets.clone(),
            });
        }
    }
    command
}

/// The menu skin for a context popup. Callers pair this with the shared
/// `items`; exported so both panels use the same popup style.
pub(crate) fn menu_style() -> MenuStyle {
    MenuStyle::default()
}

/// One file's `Open With` submenu: the same candidate set as the Ask chooser,
/// with the detected editors grouped the way External Launchers groups them.
///
/// `System default`, every detected app, every configured program not already
/// in that list, and `Choose program…`. These are the Ask chooser's candidates
/// exactly (`ask_candidates`), so the one-time menu offers no fewer choices;
/// `Ask every time` and `Follow default` are settings, not one-open choices.
fn open_with_menu(
    ui: &mut Ui,
    state: &ExternalLaunchersState,
    chosen: &mut Option<ResolvedTarget>,
    browse: &mut bool,
) {
    let candidates = ask_candidates(state);

    if let Some(system) = candidates
        .iter()
        .find(|candidate| matches!(&candidate.target, ResolvedTarget::SystemDefault))
        && menu::menu_item(ui, &system.label).clicked()
    {
        *chosen = Some(system.target.clone());
    }

    for kind in DetectedAppKind::iter() {
        let group: Vec<&kairos_editor_core::AskCandidate> = candidates
            .iter()
            .filter(|candidate| candidate.kind == Some(kind))
            .collect();
        if group.is_empty() {
            continue;
        }
        let label = kind.to_string();
        let _ = menu::submenu(ui, &label, |ui| {
            for candidate in group {
                if menu::menu_item(ui, &candidate.label).clicked() {
                    *chosen = Some(candidate.target.clone());
                }
            }
        });
    }

    for candidate in candidates.iter().filter(|candidate| {
        candidate.kind.is_none() && !matches!(&candidate.target, ResolvedTarget::SystemDefault)
    }) {
        if menu::menu_item(ui, &candidate.label).clicked() {
            *chosen = Some(candidate.target.clone());
        }
    }

    menu::menu_separator(ui);
    if menu::menu_item(ui, "Choose program…").clicked() {
        *browse = true;
    }
}
