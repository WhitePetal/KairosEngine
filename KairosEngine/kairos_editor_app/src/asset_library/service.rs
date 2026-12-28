//! The background service behind [`AssetLibrariesEffect`].
//!
//! Scans can hash a whole large library's content, so they never run on the UI
//! thread: the service starts one worker per request and the completion comes
//! back through a channel, exactly like the project scan. `RemoveBinding` only
//! rewrites a small TOML file and answers synchronously. `ChooseLocalFolder`
//! shows the native folder picker; a successful Add validates and scans the
//! directory *before* it writes the binding, so a failed add leaves no half
//! binding behind.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

use std::collections::BTreeMap;

use kairos_editor_asset_library::{
    AssetTypeRegistry, DiagnosticKind, IndexState, LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE,
    LibraryBinding, LibraryId, LibraryManifest, LibraryPath, LibrarySnapshot, LibrarySource,
    PublishPlan, UpdateChoice, UpdatePlan, validate_git_reference, validate_git_url,
};
use kairos_editor_core::project::FsOpKind;
use kairos_editor_core::{
    Action, AssetLibrariesAction, AssetLibrariesEffect, ImportFailure, LibraryFileOperation,
    LibraryScanFailure, ProjectAction, PublishFailure, UpdateFailure,
};

use super::bindings;
use super::contracts::builtin_contracts;
use super::git::{self, GitCli, GitSnapshotError};
use super::imports;
use super::publish;
use super::scan;
use super::update;

/// File name of the icon copied into every newly created local library. The
/// icon is library-owned content, so moving or copying the library carries its
/// avatar with it; the manifest points at this file relative to the library
/// root.
const DEFAULT_LIBRARY_ICON_FILE: &str = "icon.png";

/// The engine icon that seeds a new library, embedded so creation does not
/// depend on where the editor was launched from (and so tests get the same
/// bytes). The user may replace the copied `icon.png` later.
const ENGINE_ICON_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../Preferences/Textures/engine_icon.png"
));

/// Host side of the Asset Libraries slice.
pub(crate) struct AssetLibrariesService {
    contracts: AssetTypeRegistry,
    /// `None` when Git is not installed. Local libraries still work; a Git
    /// add/refresh reports this reason instead of failing to start the editor.
    git: Option<GitCli>,
    jobs: Vec<Job>,
}

struct Job {
    // Workers never send the whole editor `Action`: its skin variants are not
    // `Send`. They send this slice's action and the main thread wraps it.
    result: Receiver<AssetLibrariesAction>,
    // What the worker was doing, so a dropped channel can become the right
    // completion. A bare `Failed` would leave the reducer's `scanning` flag
    // set forever and the now-guarded library could never be refreshed.
    kind: JobKind,
}

#[derive(Clone)]
enum JobKind {
    AddLocal,
    AddGit { request: u64 },
    FetchGitBranches { url: String },
    CreateLocal,
    Scan { library: LibraryId, generation: u64 },
    FileOperation { library: LibraryId, generation: u64 },
    PlanImport { request: u64 },
    ExecuteImport { request: u64 },
    PlanUpdate { request: u64 },
    ExecuteUpdate { request: u64 },
    PlanPublish { request: u64 },
    ExecutePublish { request: u64 },
}

impl JobKind {
    fn disconnected_action(&self) -> AssetLibrariesAction {
        match self {
            Self::AddLocal => AssetLibrariesAction::Failed {
                message: String::from(
                    "an Asset Library add worker stopped without a result; try again",
                ),
            },
            Self::AddGit { request } => AssetLibrariesAction::AddGitFailed {
                request: *request,
                message: String::from(
                    "an Asset Library Git add worker stopped without a result; try again",
                ),
            },
            Self::FetchGitBranches { url } => AssetLibrariesAction::GitBranchesFailed {
                url: url.clone(),
                message: String::from(
                    "the Git branch lookup worker stopped without a result; try again",
                ),
            },
            Self::CreateLocal => AssetLibrariesAction::Failed {
                message: String::from(
                    "an Asset Library create worker stopped without a result; try again",
                ),
            },
            Self::Scan {
                library,
                generation,
            } => AssetLibrariesAction::Scanned {
                library: *library,
                generation: *generation,
                result: Err(LibraryScanFailure::Unavailable(String::from(
                    "the Asset Library scan worker stopped without a result; refresh to retry",
                ))),
            },
            Self::FileOperation {
                library,
                generation,
            } => AssetLibrariesAction::FileOperationFailed {
                library: *library,
                generation: *generation,
                message: String::from(
                    "Asset Library file operation: the worker stopped without a result; refresh to retry",
                ),
            },
            Self::PlanImport { request } => AssetLibrariesAction::ImportPlanLoaded {
                request: *request,
                result: Err(String::from(
                    "the import planning worker stopped without a result; try again",
                )),
            },
            Self::ExecuteImport { request } => AssetLibrariesAction::ImportCompleted {
                request: *request,
                result: Err(ImportFailure::Failed(String::from(
                    "the import worker stopped without a result; review the plan and try again",
                ))),
            },
            Self::PlanUpdate { request } => AssetLibrariesAction::UpdatePlanLoaded {
                request: *request,
                result: Err(String::from(
                    "the update planning worker stopped without a result; try again",
                )),
            },
            Self::ExecuteUpdate { request } => AssetLibrariesAction::UpdateCompleted {
                request: *request,
                result: Err(UpdateFailure::Failed(String::from(
                    "the update worker stopped without a result; review the plan and try again",
                ))),
            },
            Self::PlanPublish { request } => AssetLibrariesAction::PublishPlanLoaded {
                request: *request,
                result: Err(String::from(
                    "the publish planning worker stopped without a result; try again",
                )),
            },
            Self::ExecutePublish { request } => AssetLibrariesAction::PublishCompleted {
                request: *request,
                result: Err(PublishFailure::Failed(String::from(
                    "the publish worker stopped without a result; review the plan and try again",
                ))),
            },
        }
    }
}

impl AssetLibrariesService {
    /// Builds the service and returns the action that installs the bindings
    /// read from both binding files. The reducer turns that action into one
    /// scan per local binding.
    pub(crate) fn boot(root: PathBuf) -> (Self, Vec<Action>) {
        let loaded = bindings::load_binding_files(&root);
        let action = AssetLibrariesAction::Loaded {
            bindings: loaded.bindings,
            problems: loaded.problems,
        };
        let contracts = builtin_contracts();
        let imported = imports::load_imported_locations(&root);
        let git = match GitCli::discover() {
            Ok(git) => Some(git),
            Err(error) => {
                kairos_log::warn!(target: "kairos_editor", "asset libraries: {error}");
                None
            }
        };
        (
            Self {
                contracts,
                git,
                jobs: Vec::new(),
            },
            vec![
                Action::AssetLibraries(action),
                Action::AssetLibraries(AssetLibrariesAction::ImportLocationsLoaded {
                    imports: imported,
                }),
            ],
        )
    }

    /// Completions from background workers since the last frame.
    pub(crate) fn poll(&mut self) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut still_running = Vec::with_capacity(self.jobs.len());
        for job in self.jobs.drain(..) {
            if matches!(job.kind, JobKind::ExecuteImport { .. }) {
                let mut keep = true;
                loop {
                    match job.result.try_recv() {
                        Ok(action) => {
                            let terminal =
                                matches!(action, AssetLibrariesAction::ImportCompleted { .. });
                            actions.push(Action::AssetLibraries(action));
                            if terminal {
                                keep = false;
                                break;
                            }
                        }
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            actions.push(Action::AssetLibraries(job.kind.disconnected_action()));
                            keep = false;
                            break;
                        }
                    }
                }
                if keep {
                    still_running.push(job);
                }
                continue;
            }
            match job.result.try_recv() {
                Ok(action) => actions.push(Action::AssetLibraries(action)),
                Err(TryRecvError::Empty) => still_running.push(job),
                Err(TryRecvError::Disconnected) => {
                    actions.push(Action::AssetLibraries(job.kind.disconnected_action()))
                }
            }
        }
        self.jobs = still_running;
        actions
    }

    /// Runs one effect.
    pub(crate) fn execute(&mut self, effect: AssetLibrariesEffect) -> Vec<Action> {
        match effect {
            AssetLibrariesEffect::ChooseLocalFolder { root } => {
                if let Some(path) = pick_folder() {
                    self.spawn_add_local(root, path);
                }
                Vec::new()
            }
            AssetLibrariesEffect::FetchGitBranches { url } => {
                self.spawn_fetch_git_branches(url);
                Vec::new()
            }
            AssetLibrariesEffect::AddGitRepository {
                request,
                root,
                url,
                reference,
            } => {
                self.spawn_add_git(request, root, url, reference);
                Vec::new()
            }
            AssetLibrariesEffect::CreateLocalLibrary { root, name } => {
                if let Some(path) = pick_create_folder() {
                    self.spawn_create_local(root, path, name);
                }
                Vec::new()
            }
            AssetLibrariesEffect::Scan {
                root,
                binding,
                generation,
            } => {
                self.spawn_scan(root, binding, generation);
                Vec::new()
            }
            AssetLibrariesEffect::RepairIndex {
                root,
                binding,
                generation,
            } => {
                self.spawn_repair_index(root, binding, generation);
                Vec::new()
            }
            AssetLibrariesEffect::RemoveBinding {
                root,
                library,
                scope,
            } => {
                let action = match bindings::remove_binding(&root, scope, library) {
                    Ok(removed) => {
                        if removed {
                            git::remove_cache(&root, library);
                        }
                        AssetLibrariesAction::Removed { library }
                    }
                    Err(message) => AssetLibrariesAction::Failed {
                        message: format!("Remove Asset Library: {message}"),
                    },
                };
                vec![Action::AssetLibraries(action)]
            }
            AssetLibrariesEffect::ApplyFileOperation {
                root,
                binding,
                generation,
                content_root,
                operation,
                companions,
            } => {
                self.spawn_file_operation(
                    root,
                    binding,
                    generation,
                    content_root,
                    operation,
                    companions,
                );
                Vec::new()
            }
            AssetLibrariesEffect::PlanImport {
                request,
                root,
                binding,
                snapshot,
                guids,
                destination,
                include_source_families,
            } => {
                self.spawn_plan_import(
                    request,
                    root,
                    binding,
                    snapshot,
                    guids,
                    destination,
                    include_source_families,
                );
                Vec::new()
            }
            AssetLibrariesEffect::ExecuteImport {
                request,
                root,
                binding,
                snapshot,
                plan,
            } => {
                self.spawn_execute_import(request, root, binding, snapshot, plan);
                Vec::new()
            }
            AssetLibrariesEffect::PlanUpdate {
                request,
                root,
                binding,
                snapshot,
            } => {
                self.spawn_plan_update(request, root, binding, snapshot);
                Vec::new()
            }
            AssetLibrariesEffect::ExecuteUpdate {
                request,
                root,
                binding,
                snapshot,
                plan,
                choices,
            } => {
                self.spawn_execute_update(request, root, binding, snapshot, plan, choices);
                Vec::new()
            }
            AssetLibrariesEffect::PlanPublish {
                request,
                root,
                binding,
                snapshot,
                paths,
                destination,
            } => {
                self.spawn_plan_publish(request, root, binding, snapshot, paths, destination);
                Vec::new()
            }
            AssetLibrariesEffect::ExecutePublish {
                request,
                root,
                binding,
                snapshot,
                plan,
                message,
            } => {
                self.spawn_execute_publish(request, root, binding, snapshot, plan, message);
                Vec::new()
            }
            AssetLibrariesEffect::ChooseImportDestination {
                request,
                root,
                default_directory,
            } => {
                let result = pick_import_destination(&root, &default_directory);
                vec![Action::AssetLibraries(
                    AssetLibrariesAction::ImportDestinationChosen { request, result },
                )]
            }
            AssetLibrariesEffect::Open {
                content_root,
                path,
                target,
                intent,
            } => {
                let absolute = content_root.join(path.as_str());
                crate::external_launchers::launch::open(&absolute, &target, intent)
                    .into_iter()
                    .map(|action| match action {
                        Action::Project(ProjectAction::Failed { message }) => {
                            Action::AssetLibraries(AssetLibrariesAction::Failed { message })
                        }
                        other => other,
                    })
                    .collect()
            }
            AssetLibrariesEffect::Reveal { content_root, path } => {
                let absolute = content_root.join(path.as_str());
                match kairos_editor_platform::shell::reveal_in_file_manager(&absolute) {
                    Ok(()) => Vec::new(),
                    Err(error) => vec![Action::AssetLibraries(AssetLibrariesAction::Failed {
                        message: format!("cannot reveal {}: {error}", absolute.display()),
                    })],
                }
            }
            // The app's EffectExecutor owns the window handle and intercepts
            // drag-out before it reaches the service.
            AssetLibrariesEffect::DragOut { .. } => {
                unreachable!("drag-out is executed by the app executor")
            }
        }
    }

    fn spawn_scan(&mut self, root: PathBuf, binding: LibraryBinding, generation: u64) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let library = binding.id;
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-scan"))
            .spawn(move || {
                let result = scan_binding(&root, &binding, &contracts, git.as_ref());
                let _ = sender.send(AssetLibrariesAction::Scanned {
                    library,
                    generation,
                    result,
                });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::Scan {
                    library,
                    generation,
                },
            }),
            Err(error) => {
                // No sender exists: put the failure directly in the inbox via
                // the next poll slot. Store a disconnect-free channel result.
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::Scanned {
                    library,
                    generation,
                    result: Err(LibraryScanFailure::Unavailable(format!(
                        "cannot start the Asset Library scan thread: {error}"
                    ))),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::Scan {
                        library,
                        generation,
                    },
                });
            }
        }
    }

    fn spawn_repair_index(&mut self, root: PathBuf, binding: LibraryBinding, generation: u64) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let library = binding.id;
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-index-repair"))
            .spawn(move || {
                let result = repair_library_index(&root, &binding, &contracts, git.as_ref());
                let _ = sender.send(AssetLibrariesAction::Scanned {
                    library,
                    generation,
                    result,
                });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::Scan {
                    library,
                    generation,
                },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::Scanned {
                    library,
                    generation,
                    result: Err(LibraryScanFailure::Unavailable(format!(
                        "cannot start the Asset Library index-repair thread: {error}"
                    ))),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::Scan {
                        library,
                        generation,
                    },
                });
            }
        }
    }

    fn spawn_add_local(&mut self, root: PathBuf, path: PathBuf) {
        let contracts = self.contracts.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-add"))
            .spawn(move || {
                let action = add_local_folder(&root, &path, &contracts);
                let _ = sender.send(action);
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::AddLocal,
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::Failed {
                    message: format!("cannot start the Asset Library add worker: {error}"),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::AddLocal,
                });
            }
        }
    }

    fn spawn_fetch_git_branches(&mut self, url: String) {
        let git = self.git.clone();
        let worker_url = url.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-git-branches"))
            .spawn(move || {
                let action = fetch_git_branches_action(&worker_url, git.as_ref());
                let _ = sender.send(action);
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::FetchGitBranches { url },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::GitBranchesFailed {
                    url: url.clone(),
                    message: format!("cannot start the Git branch lookup worker: {error}"),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::FetchGitBranches { url },
                });
            }
        }
    }

    fn spawn_add_git(
        &mut self,
        request: u64,
        root: PathBuf,
        url: String,
        reference: Option<String>,
    ) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-git-add"))
            .spawn(move || {
                let action = add_git_repository(
                    request,
                    &root,
                    &url,
                    reference.as_deref(),
                    &contracts,
                    git.as_ref(),
                );
                let _ = sender.send(action);
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::AddGit { request },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::AddGitFailed {
                    request,
                    message: format!("cannot start the Git Asset Library add worker: {error}"),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::AddGit { request },
                });
            }
        }
    }

    fn spawn_create_local(&mut self, root: PathBuf, directory: PathBuf, name: String) {
        let contracts = self.contracts.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-create"))
            .spawn(move || {
                let action = create_local_library(&root, &directory, &name, &contracts);
                let _ = sender.send(action);
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::CreateLocal,
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::Failed {
                    message: format!("cannot start the Asset Library create worker: {error}"),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::CreateLocal,
                });
            }
        }
    }

    fn spawn_file_operation(
        &mut self,
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
        content_root: LibraryPath,
        operation: LibraryFileOperation,
        companions: Vec<&'static str>,
    ) {
        let contracts = self.contracts.clone();
        let library = binding.id;
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-edit"))
            .spawn(move || {
                let action = file_operation_action(
                    &root,
                    &binding,
                    generation,
                    &content_root,
                    &operation,
                    &companions,
                    &contracts,
                );
                let _ = sender.send(action);
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::FileOperation {
                    library,
                    generation,
                },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::FileOperationFailed {
                    library,
                    generation,
                    message: format!(
                        "Asset Library file operation: cannot start the worker: {error}"
                    ),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::FileOperation {
                        library,
                        generation,
                    },
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_plan_import(
        &mut self,
        request: u64,
        root: PathBuf,
        _binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        guids: Vec<kairos_editor_asset_library::AssetGuid>,
        destination: kairos_editor_asset_library::ImportDestination,
        include_source_families: bool,
    ) {
        let contracts = self.contracts.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-import-plan"))
            .spawn(move || {
                let result = imports::plan_import_for_project(
                    &root,
                    &snapshot,
                    &guids,
                    &destination,
                    include_source_families,
                    &contracts,
                );
                let _ = sender.send(AssetLibrariesAction::ImportPlanLoaded { request, result });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::PlanImport { request },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::ImportPlanLoaded {
                    request,
                    result: Err(format!("cannot start the import planning worker: {error}")),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::PlanImport { request },
                });
            }
        }
    }

    fn spawn_execute_import(
        &mut self,
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: kairos_editor_asset_library::ImportPlan,
    ) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let (sender, receiver) = mpsc::channel();
        let progress_sender = sender.clone();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-import-execute"))
            .spawn(move || {
                let result = imports::execute_import_reporting(
                    &root,
                    &binding,
                    &snapshot,
                    &plan,
                    &contracts,
                    git.as_ref(),
                    &mut |completed, total| {
                        let _ = progress_sender.send(AssetLibrariesAction::ImportProgress {
                            request,
                            completed,
                            total,
                        });
                    },
                );
                let _ = sender.send(AssetLibrariesAction::ImportCompleted { request, result });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::ExecuteImport { request },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::ImportCompleted {
                    request,
                    result: Err(ImportFailure::Failed(format!(
                        "cannot start the import worker: {error}"
                    ))),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::ExecuteImport { request },
                });
            }
        }
    }

    fn spawn_plan_update(
        &mut self,
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    ) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-update-plan"))
            .spawn(move || {
                let result = update::plan_update_for_project(
                    &root,
                    &binding,
                    &snapshot,
                    &contracts,
                    git.as_ref(),
                );
                let _ = sender.send(AssetLibrariesAction::UpdatePlanLoaded { request, result });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::PlanUpdate { request },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::UpdatePlanLoaded {
                    request,
                    result: Err(format!("cannot start the update planning worker: {error}")),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::PlanUpdate { request },
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_execute_update(
        &mut self,
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: UpdatePlan,
        choices: Vec<(kairos_editor_asset_library::AssetGuid, UpdateChoice)>,
    ) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-update-execute"))
            .spawn(move || {
                let choices: BTreeMap<_, _> = choices.into_iter().collect();
                let result = update::execute_update(
                    &root,
                    &binding,
                    &snapshot,
                    &plan,
                    &choices,
                    &contracts,
                    git.as_ref(),
                );
                let _ = sender.send(AssetLibrariesAction::UpdateCompleted { request, result });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::ExecuteUpdate { request },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::UpdateCompleted {
                    request,
                    result: Err(UpdateFailure::Failed(format!(
                        "cannot start the update worker: {error}"
                    ))),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::ExecuteUpdate { request },
                });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_plan_publish(
        &mut self,
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        paths: Vec<kairos_editor_core::project::RelPath>,
        destination: kairos_editor_asset_library::ImportDestination,
    ) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-publish-plan"))
            .spawn(move || {
                let result = publish::writable_git_branch(&binding, git.as_ref()).and_then(|_| {
                    publish::plan_publish_for_paths(
                        &root,
                        &snapshot,
                        &paths,
                        &destination,
                        &contracts,
                    )
                });
                let _ = sender.send(AssetLibrariesAction::PublishPlanLoaded { request, result });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::PlanPublish { request },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::PublishPlanLoaded {
                    request,
                    result: Err(format!("cannot start the publish planning worker: {error}")),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::PlanPublish { request },
                });
            }
        }
    }

    fn spawn_execute_publish(
        &mut self,
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: PublishPlan,
        message: String,
    ) {
        let contracts = self.contracts.clone();
        let git = self.git.clone();
        let (sender, receiver) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name(String::from("asset-library-publish-execute"))
            .spawn(move || {
                let result = publish::execute_publish(
                    &root,
                    &binding,
                    &snapshot,
                    &plan,
                    &contracts,
                    &message,
                    git.as_ref(),
                );
                let _ = sender.send(AssetLibrariesAction::PublishCompleted { request, result });
            });
        match spawned {
            Ok(_) => self.jobs.push(Job {
                result: receiver,
                kind: JobKind::ExecutePublish { request },
            }),
            Err(error) => {
                let (sender, receiver) = mpsc::channel();
                let _ = sender.send(AssetLibrariesAction::PublishCompleted {
                    request,
                    result: Err(PublishFailure::Failed(format!(
                        "cannot start the publish worker: {error}"
                    ))),
                });
                self.jobs.push(Job {
                    result: receiver,
                    kind: JobKind::ExecutePublish { request },
                });
            }
        }
    }
}

#[cfg(not(test))]
fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Add Local Asset Library")
        .pick_folder()
}

#[cfg(test)]
fn pick_folder() -> Option<PathBuf> {
    None
}

#[cfg(not(test))]
fn pick_create_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Create Local Asset Library: Choose Where to Put It")
        .pick_folder()
}

#[cfg(test)]
fn pick_create_folder() -> Option<PathBuf> {
    None
}

#[cfg(not(test))]
fn pick_import_destination(root: &Path, default_directory: &str) -> Result<Option<String>, String> {
    let default = if default_directory.is_empty() {
        root.to_path_buf()
    } else {
        root.join(default_directory)
    };
    let start = if default.is_dir() {
        default
    } else {
        root.to_path_buf()
    };
    let Some(selected) = rfd::FileDialog::new()
        .set_title("Import Asset Library: Choose Destination Folder")
        .set_directory(&start)
        .pick_folder()
    else {
        return Ok(None);
    };
    relative_import_destination(root, &selected).map(Some)
}

#[cfg(test)]
fn pick_import_destination(
    _root: &Path,
    _default_directory: &str,
) -> Result<Option<String>, String> {
    // A headless test cannot drive the native folder picker. Accept the
    // default directory so the full Import -> picker -> execute flow is tested
    // with the same path the UI would start on.
    Ok(Some(_default_directory.to_owned()))
}

fn relative_import_destination(root: &Path, selected: &Path) -> Result<String, String> {
    let root = fs::canonicalize(root).map_err(|error| {
        format!(
            "cannot resolve the project root {}: {error}",
            root.display()
        )
    })?;
    let selected = fs::canonicalize(selected).map_err(|error| {
        format!(
            "cannot resolve the chosen folder {}: {error}",
            selected.display()
        )
    })?;
    if !selected.starts_with(&root) {
        return Err(format!(
            "{} is outside the current project; choose a folder inside {}",
            selected.display(),
            root.display()
        ));
    }
    let relative = selected.strip_prefix(&root).unwrap_or(Path::new(""));
    let mut text = String::new();
    for component in relative.components() {
        let std::path::Component::Normal(segment) = component else {
            return Err(format!(
                "{} is not a simple project-relative folder",
                selected.display()
            ));
        };
        let segment = segment.to_str().ok_or_else(|| {
            format!(
                "the chosen folder {} is not valid UTF-8",
                selected.display()
            )
        })?;
        if !text.is_empty() {
            text.push('/');
        }
        text.push_str(segment);
    }
    kairos_editor_asset_library::ImportDestination::parse(&text)
        .map(|destination| destination.as_str().to_owned())
        .map_err(|error| format!("cannot import into {}: {error}", selected.display()))
}

fn scan_binding(
    root: &Path,
    binding: &LibraryBinding,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<LibrarySnapshot, LibraryScanFailure> {
    match &binding.source {
        LibrarySource::Local { path } => {
            let library_root = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            // Check the identity before the scan so a manifest that now names a
            // different library is an IdentityMismatch (drop the old snapshot),
            // not a transient "not updated".
            let manifest =
                scan::read_manifest(&library_root).map_err(LibraryScanFailure::Unavailable)?;
            if manifest.id != binding.id {
                return Err(LibraryScanFailure::IdentityMismatch(format!(
                    "library id mismatch: the binding expects {}, but the manifest names {}",
                    binding.id, manifest.id
                )));
            }
            scan::scan_local_library(root, &library_root, Some(binding.id), contracts).map_err(
                |message| {
                    if message.starts_with("library id mismatch") {
                        LibraryScanFailure::IdentityMismatch(message)
                    } else {
                        LibraryScanFailure::Unavailable(message)
                    }
                },
            )
        }
        LibrarySource::Git { url, reference } => {
            let Some(git) = git else {
                return Err(LibraryScanFailure::Unavailable(String::from(
                    "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git \
                     executable",
                )));
            };
            let cache = git::cache_dir(root, binding.id);
            match git::fetch_snapshot_at(
                &cache,
                Some(binding.id),
                url,
                reference.as_deref(),
                contracts,
                git,
            ) {
                Ok(snapshot) => Ok(snapshot),
                Err(GitSnapshotError::IdentityMismatch(message)) => {
                    // The same cache directory must not keep serving the old
                    // library under this LibraryId.
                    git::remove_cache(root, binding.id);
                    Err(LibraryScanFailure::IdentityMismatch(message))
                }
                Err(GitSnapshotError::Unavailable(message)) => {
                    // A fetch failure keeps the last successful metadata
                    // snapshot, including across an editor restart. The row
                    // shows it as "not updated" with the fetch reason.
                    if let Some(snapshot) = git::load_cached_snapshot(&cache, binding.id, contracts)
                    {
                        Err(LibraryScanFailure::UnavailableWithSnapshot {
                            message,
                            snapshot: Box::new(snapshot),
                        })
                    } else {
                        Err(LibraryScanFailure::Unavailable(message))
                    }
                }
            }
        }
    }
}

/// Rebuild the checked-in index from the content actually on disk, then scan
/// once more so the answered snapshot proves the new index is `Fresh`.
///
/// The stale/invalid index diagnostics describe the *old* index. They are not
/// content and must not be written into its replacement; every other diagnostic
/// is part of the snapshot and travels into the new index unchanged.
fn repair_library_index(
    root: &Path,
    binding: &LibraryBinding,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<LibrarySnapshot, LibraryScanFailure> {
    let snapshot = scan_binding(root, binding, contracts, git)?;
    if !snapshot.is_stale() {
        return Ok(snapshot);
    }
    let LibrarySource::Local { path } = &binding.source else {
        return Err(LibraryScanFailure::Unavailable(String::from(
            "only local Asset Libraries can rebuild their checked-in index",
        )));
    };
    let library_root = if path.is_absolute() {
        path.clone()
    } else {
        root.join(path)
    };
    let canonical_library = fs::canonicalize(&library_root).map_err(|error| {
        LibraryScanFailure::Unavailable(format!(
            "cannot resolve the Asset Library root {}: {error}",
            library_root.display()
        ))
    })?;
    let mut replacement = snapshot;
    replacement.diagnostics.retain(|diagnostic| {
        !matches!(
            diagnostic.kind,
            DiagnosticKind::IndexStale | DiagnosticKind::InvalidIndex
        )
    });
    replacement.index_state = IndexState::Fresh;
    let index_path = canonical_library.join(LIBRARY_INDEX_FILE);
    fs::write(&index_path, replacement.to_index().serialize()).map_err(|error| {
        LibraryScanFailure::Unavailable(format!("cannot write {}: {error}", index_path.display()))
    })?;
    scan_binding(root, binding, contracts, git)
}

/// Apply one browser-originated file operation, then rebuild and persist the
/// library index before answering with a fresh snapshot.
///
/// The operation is the same code the Project panel uses, with the library's
/// content root as its root: `.meta` companions travel with a rename/delete,
/// and a delete can only go to the OS recycle bin. A successful operation MUST
/// leave `kairos.library.index` matching the changed content; otherwise the
/// next scan would immediately mark the library stale and disable imports.
fn file_operation_action(
    root: &Path,
    binding: &LibraryBinding,
    generation: u64,
    content_root: &LibraryPath,
    operation: &LibraryFileOperation,
    companions: &[&str],
    contracts: &AssetTypeRegistry,
) -> AssetLibrariesAction {
    let library = binding.id;
    match try_file_operation(
        root,
        binding,
        content_root,
        operation,
        companions,
        contracts,
    ) {
        Ok(snapshot) => AssetLibrariesAction::Scanned {
            library,
            generation,
            result: Ok(snapshot),
        },
        Err(message) => AssetLibrariesAction::FileOperationFailed {
            library,
            generation,
            message: format!("Asset Library file operation: {message}"),
        },
    }
}

fn try_file_operation(
    root: &Path,
    binding: &LibraryBinding,
    content_root: &LibraryPath,
    operation: &LibraryFileOperation,
    companions: &[&str],
    contracts: &AssetTypeRegistry,
) -> Result<LibrarySnapshot, String> {
    let LibrarySource::Local { path } = &binding.source else {
        return Err(String::from("only local libraries can be edited"));
    };
    let library_root = if path.is_absolute() {
        path.clone()
    } else {
        root.join(path)
    };
    let manifest = scan::read_manifest(&library_root)?;
    if manifest.id != binding.id {
        return Err(format!(
            "library id mismatch: the binding expects {}, but the manifest names {}",
            binding.id, manifest.id
        ));
    }
    if manifest.content_root != *content_root {
        return Err(String::from(
            "the manifest's content_root changed; refresh the library before editing",
        ));
    }
    scan::validate_library_directory(root, &library_root)?;
    let canonical_library = fs::canonicalize(&library_root)
        .map_err(|error| format!("cannot resolve {}: {error}", library_root.display()))?;
    let content = canonical_library.join(manifest.content_root.as_path());
    let canonical_content = fs::canonicalize(&content).map_err(|error| {
        format!(
            "cannot resolve the content root {}: {error}",
            content.display()
        )
    })?;
    if !canonical_content.starts_with(&canonical_library) {
        return Err(format!(
            "content_root {} resolves outside the library root {}",
            manifest.content_root,
            canonical_library.display()
        ));
    }

    if let LibraryFileOperation::SetTag { paths, tag, attach } = operation {
        let (_, error) =
            crate::project::tag_io::write_tags(&canonical_content, paths, tag, *attach);
        if let Some(error) = error {
            return Err(error);
        }
        return scan_after_edit(root, &canonical_library, binding.id, contracts);
    }

    let kind = match operation {
        LibraryFileOperation::Create { parent, name, kind } => FsOpKind::Create {
            parent: parent.clone(),
            name: name.clone(),
            kind: *kind,
        },
        LibraryFileOperation::Rename { path, name } => FsOpKind::Rename {
            from: path.clone(),
            name: name.clone(),
        },
        LibraryFileOperation::Delete { paths } => FsOpKind::Trash {
            paths: paths.clone(),
        },
        LibraryFileOperation::Move(plan) => FsOpKind::Move(plan.clone()),
        LibraryFileOperation::SetTag { .. } => unreachable!("handled above"),
    };
    crate::project::fs::execute(&canonical_content, companions, &kind)?;
    scan_after_edit(root, &canonical_library, binding.id, contracts)
}

/// Rebuild the checked-in index after an edit, then scan again so the returned
/// snapshot's `IndexState` is `Fresh` and any stale-index diagnostic is gone.
fn scan_after_edit(
    root: &Path,
    library_root: &Path,
    library: kairos_editor_asset_library::LibraryId,
    contracts: &AssetTypeRegistry,
) -> Result<LibrarySnapshot, String> {
    let mut snapshot = scan::scan_local_library(root, library_root, Some(library), contracts)?;
    // A stale/invalid index adds a diagnostic about the OLD index. That
    // diagnostic is not content: writing it into the replacement index would
    // make the very next scan stale again.
    snapshot.diagnostics.retain(|diagnostic| {
        !matches!(
            diagnostic.kind,
            DiagnosticKind::IndexStale | DiagnosticKind::InvalidIndex
        )
    });
    snapshot.index_state = IndexState::Fresh;
    let index_path = library_root.join(LIBRARY_INDEX_FILE);
    fs::write(&index_path, snapshot.to_index().serialize())
        .map_err(|error| format!("cannot write {}: {error}", index_path.display()))?;
    scan::scan_local_library(root, library_root, Some(library), contracts)
}

/// The whole Add Local Folder transaction, off the UI thread: validate the
/// directory, read its manifest, scan it, and only if everything succeeded upsert
/// the machine-local declaration. A failure before the write leaves no binding.
pub(crate) fn add_local_folder(
    root: &Path,
    directory: &Path,
    contracts: &AssetTypeRegistry,
) -> AssetLibrariesAction {
    match try_add_local_folder(root, directory, contracts) {
        Ok((binding, snapshot)) => AssetLibrariesAction::AddLocalCompleted { binding, snapshot },
        Err(message) => AssetLibrariesAction::Failed {
            message: format!("Add Local Folder: {message}"),
        },
    }
}

fn try_add_local_folder(
    root: &Path,
    directory: &Path,
    contracts: &AssetTypeRegistry,
) -> Result<(LibraryBinding, LibrarySnapshot), String> {
    crate::asset_library::scan::validate_library_directory(root, directory)?;
    let canonical = fs::canonicalize(directory)
        .map_err(|error| format!("cannot resolve {}: {error}", directory.display()))?;
    let manifest = scan::read_manifest(&canonical)?;
    let loaded = bindings::load_binding_files(root);
    if loaded
        .bindings
        .iter()
        .any(|(_, bound)| bound.id == manifest.id)
    {
        return Err(format!(
            "LibraryId {} is already bound; remove that binding first",
            manifest.id
        ));
    }
    let snapshot = scan::scan_local_library(root, &canonical, None, contracts)?;
    let binding = LibraryBinding {
        id: snapshot.manifest.id,
        source: LibrarySource::Local {
            path: canonical.clone(),
        },
    };
    bindings::add_local_binding(root, binding.clone())?;
    Ok((binding, snapshot))
}

/// Lists the branches advertised by `url` off the UI thread and answers the
/// Add Git dialog's URL step. This does not fetch objects or write bindings.
pub(crate) fn fetch_git_branches_action(url: &str, git: Option<&GitCli>) -> AssetLibrariesAction {
    let Some(git) = git else {
        return AssetLibrariesAction::GitBranchesFailed {
            url: url.to_owned(),
            message: String::from(
                "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git \
                 executable",
            ),
        };
    };
    match git::list_branches(git, url) {
        Ok(remote) => AssetLibrariesAction::GitBranchesLoaded {
            url: url.to_owned(),
            branches: remote.branches,
            default_branch: remote.default_branch,
        },
        Err(message) => AssetLibrariesAction::GitBranchesFailed {
            url: url.to_owned(),
            message,
        },
    }
}

/// The whole Add Git Repository transaction, off the UI thread.
///
/// The initial fetch uses a staging cache so a failed add, a wrong manifest
/// identity or a duplicate LibraryId leaves the project's binding files and any
/// existing library cache untouched. Only after the metadata is valid and the
/// shared binding has been written is the staging cache moved into its final
/// per-library slot. Content bytes are never downloaded here.
pub(crate) fn add_git_repository(
    request: u64,
    root: &Path,
    url: &str,
    reference: Option<&str>,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> AssetLibrariesAction {
    match try_add_git_repository(root, url, reference, contracts, git) {
        Ok((binding, snapshot)) => AssetLibrariesAction::AddGitCompleted {
            request,
            binding,
            snapshot,
        },
        Err(message) => AssetLibrariesAction::AddGitFailed {
            request,
            message: format!("Add Git Repository: {message}"),
        },
    }
}

fn try_add_git_repository(
    root: &Path,
    url: &str,
    reference: Option<&str>,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<(LibraryBinding, LibrarySnapshot), String> {
    let url = url.trim();
    validate_git_url(url)?;
    let reference = reference
        .map(str::trim)
        .filter(|reference| !reference.is_empty());
    if let Some(reference) = reference {
        validate_git_reference(reference)?;
    }
    let git = git.ok_or_else(|| {
        String::from(
            "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git \
             executable",
        )
    })?;

    let base = git::cache_base(root);
    fs::create_dir_all(&base)
        .map_err(|error| format!("cannot create {}: {error}", base.display()))?;
    let staging = tempfile::Builder::new()
        .prefix("add-")
        .tempdir_in(&base)
        .map_err(|error| {
            format!(
                "cannot create a staging cache in {}: {error}",
                base.display()
            )
        })?;
    let snapshot = git::fetch_snapshot_at(staging.path(), None, url, reference, contracts, git)
        .map_err(|error| error.message().to_owned())?;

    let loaded = bindings::load_binding_files(root);
    if loaded
        .bindings
        .iter()
        .any(|(_, bound)| bound.id == snapshot.manifest.id)
    {
        return Err(format!(
            "LibraryId {} is already bound; remove that binding first",
            snapshot.manifest.id
        ));
    }

    let binding = LibraryBinding {
        id: snapshot.manifest.id,
        source: LibrarySource::Git {
            url: url.to_owned(),
            reference: reference.map(str::to_owned),
        },
    };
    bindings::add_shared_binding(root, binding.clone())?;
    if let Err(error) = git::persist_cache(root, binding.id, staging.path()) {
        // The binding and snapshot are valid; the cache is disposable and the
        // next Refresh can rebuild it. Report the failure in the log, not as a
        // failed add that actually wrote the declaration.
        kairos_log::warn!(
            target: "kairos_editor",
            "asset libraries: {error}"
        );
    }
    Ok((binding, snapshot))
}

/// Creates a new local Asset Library as `<parent>/<name>/` and binds it to the
/// project.
///
/// The new folder holds the library manifest, a fresh (empty) index, the `res`
/// content root, a `scripts` folder and a copy of the engine icon as its
/// default `icon.png`. The manifest is written first, then the ordinary add
/// transaction validates, scans and writes the machine-local binding. Any
/// failure removes only the `<parent>/<name>/` folder this call created; the
/// chosen parent directory is never touched.
fn create_local_library(
    root: &Path,
    parent: &Path,
    name: &str,
    contracts: &AssetTypeRegistry,
) -> AssetLibrariesAction {
    match try_create_local_library(root, parent, name, contracts) {
        Ok((binding, snapshot)) => {
            AssetLibrariesAction::CreateLocalLibraryCompleted { binding, snapshot }
        }
        Err(message) => AssetLibrariesAction::Failed {
            message: format!("Create Local Library: {message}"),
        },
    }
}

fn try_create_local_library(
    root: &Path,
    parent: &Path,
    name: &str,
    contracts: &AssetTypeRegistry,
) -> Result<(LibraryBinding, LibrarySnapshot), String> {
    let name = name.trim();
    // The directory and the manifest display name are the same text, so the
    // editor's one file-name rule table applies (separators, reserved names,
    // trailing dots and so on).
    let folder =
        kairos_editor_core::project::FileName::parse(name).map_err(|error| error.message())?;

    let parent = fs::canonicalize(parent)
        .map_err(|error| format!("cannot resolve {}: {error}", parent.display()))?;
    if !parent.is_dir() {
        return Err(format!("{} is not a directory", parent.display()));
    }
    let project = fs::canonicalize(root)
        .map_err(|error| format!("cannot resolve {}: {error}", root.display()))?;
    if parent.starts_with(&project) {
        return Err(format!(
            "the new library would be inside the current project root ({})",
            parent.display()
        ));
    }

    let directory = parent.join(folder.as_str());
    match fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(format!(
                "{} already exists; choose another folder or name",
                directory.display()
            ));
        }
        Err(error) => {
            return Err(format!("cannot create {}: {error}", directory.display()));
        }
    }

    let manifest = LibraryManifest {
        format_version: 1,
        id: kairos_editor_asset_library::LibraryId::new(),
        name: name.to_owned(),
        icon: Some(
            LibraryPath::parse(DEFAULT_LIBRARY_ICON_FILE)
                .expect("the default icon file name is a valid library path"),
        ),
        description: None,
        content_root: LibraryPath::parse("res").expect("res is a valid content root"),
        authors: Vec::new(),
        license: None,
    };
    let manifest_path = directory.join(LIBRARY_MANIFEST_FILE);
    let index_path = directory.join(LIBRARY_INDEX_FILE);

    let result = (|| -> Result<(LibraryBinding, LibrarySnapshot), String> {
        for folder in ["res", "scripts"] {
            let path = directory.join(folder);
            fs::create_dir(&path)
                .map_err(|error| format!("cannot create {}: {error}", path.display()))?;
        }
        let icon_path = directory.join(DEFAULT_LIBRARY_ICON_FILE);
        fs::write(&icon_path, ENGINE_ICON_PNG)
            .map_err(|error| format!("cannot write {}: {error}", icon_path.display()))?;
        fs::write(&manifest_path, manifest.to_toml())
            .map_err(|error| format!("cannot write {}: {error}", manifest_path.display()))?;
        let snapshot = scan::scan_local_library(root, &directory, None, contracts)?;
        fs::write(&index_path, snapshot.to_index().serialize())
            .map_err(|error| format!("cannot write {}: {error}", index_path.display()))?;
        try_add_local_folder(root, &directory, contracts)
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&directory);
    }
    result
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use kairos_editor_asset_library::LibraryId;
    use kairos_editor_core::project::{
        CreateKind, FileName, MovePlan, NodeKind, OpenIntent, ProjectTree, RelPath, ScanEntry,
        TagPath, plan_move,
    };
    use kairos_editor_core::{ExternalLaunchersAction, ResolvedTarget};
    use kairos_engine::asset::import::AssetGuid;

    #[test]
    fn a_dropped_worker_is_answered_as_its_own_scan_or_edit_completion() {
        let project = tempfile::tempdir().unwrap();
        let (mut service, _) = AssetLibrariesService::boot(project.path().to_path_buf());
        let id = LibraryId::new();

        let (sender, result) = mpsc::channel::<AssetLibrariesAction>();
        drop(sender);
        service.jobs.push(Job {
            result,
            kind: JobKind::Scan {
                library: id,
                generation: 7,
            },
        });
        let actions = service.poll();
        let Action::AssetLibraries(AssetLibrariesAction::Scanned {
            library,
            generation,
            result: Err(LibraryScanFailure::Unavailable(message)),
        }) = &actions[0]
        else {
            panic!("a dropped scan must fail that scan: {actions:?}");
        };
        assert_eq!(*library, id);
        assert_eq!(*generation, 7);
        assert!(message.contains("worker stopped"), "{message}");

        // A disconnected edit must release the same `scanning` flag through
        // FileOperationFailed; a generic Failed leaves it set forever now that
        // the core refuses refresh/edit while scanning.
        let (sender, result) = mpsc::channel::<AssetLibrariesAction>();
        drop(sender);
        service.jobs.push(Job {
            result,
            kind: JobKind::FileOperation {
                library: id,
                generation: 9,
            },
        });
        let actions = service.poll();
        let Action::AssetLibraries(AssetLibrariesAction::FileOperationFailed {
            library,
            generation,
            message,
        }) = &actions[0]
        else {
            panic!("a dropped edit must fail that edit: {actions:?}");
        };
        assert_eq!(*library, id);
        assert_eq!(*generation, 9);
        assert!(message.contains("worker stopped"), "{message}");
    }

    #[test]
    fn an_execute_import_job_streams_progress_until_completion() {
        let project = tempfile::tempdir().unwrap();
        let (mut service, _) = AssetLibrariesService::boot(project.path().to_path_buf());
        let (sender, result) = mpsc::channel::<AssetLibrariesAction>();
        let request = 42;
        sender
            .send(AssetLibrariesAction::ImportProgress {
                request,
                completed: 1,
                total: 3,
            })
            .unwrap();
        sender
            .send(AssetLibrariesAction::ImportProgress {
                request,
                completed: 2,
                total: 3,
            })
            .unwrap();
        service.jobs.push(Job {
            result,
            kind: JobKind::ExecuteImport { request },
        });
        let actions = service.poll();
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::ImportProgress {
                    completed: 1,
                    total: 3,
                    ..
                })
            )),
            "{actions:?}"
        );
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::ImportProgress {
                    completed: 2,
                    total: 3,
                    ..
                })
            )),
            "both progress reports are drained before the worker is polled again: {actions:?}"
        );
        assert_eq!(service.jobs.len(), 1, "the import is still running");

        sender
            .send(AssetLibrariesAction::ImportCompleted {
                request,
                result: Err(ImportFailure::Failed(String::from("test failure"))),
            })
            .unwrap();
        let actions = service.poll();
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::ImportCompleted { .. })
            )),
            "{actions:?}"
        );
        assert!(service.jobs.is_empty(), "completion retires the job");
    }

    /// A launch failure for a library file must land in the library panel's
    /// notice (as well as the launcher error line), not only in the Project
    /// panel's status bar. `Ask` is rejected by the launcher planner without
    /// starting any process, which makes the failure path testable.
    #[test]
    fn a_library_open_failure_is_reported_to_the_library_notice() {
        let project = tempfile::tempdir().unwrap();
        let (mut service, _) = AssetLibrariesService::boot(project.path().to_path_buf());
        let actions = service.execute(AssetLibrariesEffect::Open {
            content_root: project.path().join("res"),
            path: RelPath::parse("notes.xyz").unwrap(),
            target: ResolvedTarget::Ask,
            intent: OpenIntent::Open,
        });
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::Failed { message })
                    if message.contains("chooser must resolve")
            )),
            "the library panel carries the failure: {actions:?}"
        );
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::ExternalLaunchers(ExternalLaunchersAction::LaunchFailed { .. })
            )),
            "the launcher panel error line is kept: {actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Project(ProjectAction::Failed { .. }))),
            "no project status error is produced for a library file: {actions:?}"
        );
    }

    /// A small complete local library: one material with a shader dependency,
    /// plus a manifest. Returns the library root.
    pub(crate) fn write_mini_library(root: &Path) -> LibraryId {
        let id = LibraryId::new();
        let assets = root.join("assets");
        fs::create_dir_all(assets.join("materials")).unwrap();
        fs::create_dir_all(assets.join("shaders")).unwrap();
        let manifest = format!(
            "format_version = 1\nid = \"{id}\"\nname = \"Mini\"\ncontent_root = \"assets\"\n"
        );
        fs::write(root.join("kairos.library.toml"), manifest).unwrap();

        let shader_guid = AssetGuid::new();
        let material_guid = AssetGuid::new();
        fs::write(assets.join("shaders/light.wgsl"), "// light shader").unwrap();
        for (path, guid, ty, loader) in [
            (
                "shaders/light.wgsl.meta",
                shader_guid,
                "shader",
                "kairos_graphics::shader::ShaderLoader",
            ),
            (
                "materials/brick.mat.meta",
                material_guid,
                "material",
                "kairos_graphics::material::MaterialLoader",
            ),
        ] {
            let meta = format!(
                "(\n    meta_format_version: \"1.0\",\n    project: Some((\n        format_version: 1,\n        asset: Some((\n            guid: \"{guid}\",\n            asset_type: \"{ty}\",\n        )),\n    )),\n    asset: Load(\n        loader: \"{loader}\",\n        settings: (),\n    ),\n)\n"
            );
            fs::write(assets.join(path), meta).unwrap();
        }
        fs::write(
            assets.join("materials/brick.mat"),
            format!(
                "shader = \"{shader_guid}\"\n\n[render_state]\ndepth_test = \"LessEqual\"\ndepth_write = true\ncull_mod = \"Back\"\ntopology = \"TriangleList\"\n"
            ),
        )
        .unwrap();
        id
    }

    fn git_output(git: &GitCli, cwd: &Path, args: &[&str]) -> std::process::Output {
        std::process::Command::new(git.program())
            .current_dir(cwd)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run Git for a test fixture")
    }

    fn git_ok(git: &GitCli, cwd: &Path, args: &[&str]) {
        let output = git_output(git, cwd, args);
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    pub(crate) fn init_git_mini_library(project: &Path, remote: &Path, git: &GitCli) -> LibraryId {
        let id = write_mini_library(remote);
        let contracts = builtin_contracts();
        let snapshot = scan::scan_local_library(project, remote, Some(id), &contracts).unwrap();
        fs::write(
            remote.join(LIBRARY_INDEX_FILE),
            snapshot.to_index().serialize(),
        )
        .unwrap();
        git_ok(git, remote, &["init", "-q", "-b", "main"]);
        git_ok(git, remote, &["config", "user.name", "Kairos Test"]);
        git_ok(
            git,
            remote,
            &["config", "user.email", "kairos@example.invalid"],
        );
        git_ok(git, remote, &["config", "uploadpack.allowFilter", "true"]);
        git_ok(
            git,
            remote,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        git_ok(git, remote, &["add", "-A"]);
        git_ok(git, remote, &["commit", "-q", "-m", "initial"]);
        id
    }

    #[test]
    fn add_local_folder_scans_then_writes_a_local_binding() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let action = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        let AssetLibrariesAction::AddLocalCompleted { binding, snapshot } = action else {
            panic!("add should complete: {action:?}");
        };
        assert_eq!(binding.id, id);
        assert_eq!(snapshot.manifest.id, id);
        assert_eq!(snapshot.entries.len(), 2);
        assert_eq!(snapshot.importable_count(), 2);
        let loaded = bindings::load_binding_files(project.path());
        assert_eq!(loaded.bindings.len(), 1);
        assert_eq!(
            loaded.bindings[0].0,
            kairos_editor_asset_library::BindingScope::Local
        );
    }

    #[test]
    fn add_local_folder_refuses_a_directory_without_a_manifest_and_writes_nothing() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let action = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(matches!(action, AssetLibrariesAction::Failed { .. }));
        assert!(!project.path().join("Library/asset_libraries.toml").exists());
    }

    #[test]
    fn add_local_folder_refuses_a_directory_inside_the_project() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir_in(project.path()).unwrap();
        write_mini_library(library_dir.path());
        let action = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(
            matches!(action, AssetLibrariesAction::Failed { message } if message.contains("inside the current project root"))
        );
        assert!(!project.path().join("Library/asset_libraries.toml").exists());
    }

    #[test]
    fn a_second_add_of_the_same_id_is_refused() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        write_mini_library(library_dir.path());
        let first = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(matches!(
            first,
            AssetLibrariesAction::AddLocalCompleted { .. }
        ));
        let second = add_local_folder(project.path(), library_dir.path(), &builtin_contracts());
        assert!(
            matches!(second, AssetLibrariesAction::Failed { message } if message.contains("already bound"))
        );
    }

    #[test]
    fn fetch_git_branches_lists_remote_heads_with_the_default_first() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        init_git_mini_library(project.path(), remote.path(), &git);
        git_ok(&git, remote.path(), &["branch", "dev"]);
        let url = remote.path().to_string_lossy().into_owned();

        let action = fetch_git_branches_action(&url, Some(&git));
        let AssetLibrariesAction::GitBranchesLoaded {
            url: listed_url,
            branches,
            default_branch,
        } = action
        else {
            panic!("listing branches should complete: {action:?}");
        };
        assert_eq!(listed_url, url);
        assert_eq!(branches, vec!["main", "dev"]);
        assert_eq!(default_branch.as_deref(), Some("main"));

        let failed = fetch_git_branches_action("--upload-pack=evil", Some(&git));
        assert!(matches!(
            failed,
            AssetLibrariesAction::GitBranchesFailed { .. }
        ));
        let no_git = fetch_git_branches_action(&url, None);
        assert!(
            matches!(no_git, AssetLibrariesAction::GitBranchesFailed { message, .. } if message.contains("Git was not found"))
        );
    }

    #[test]
    fn add_git_repository_fetches_metadata_writes_a_shared_binding_and_persists_its_cache() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        let id = init_git_mini_library(project.path(), remote.path(), &git);
        let url = remote.path().to_string_lossy().into_owned();

        let action = add_git_repository(
            7,
            project.path(),
            &url,
            Some("main"),
            &builtin_contracts(),
            Some(&git),
        );
        let AssetLibrariesAction::AddGitCompleted {
            request,
            binding,
            snapshot,
        } = action
        else {
            panic!("Git add should complete: {action:?}");
        };
        assert_eq!(request, 7);
        assert_eq!(binding.id, id);
        assert_eq!(
            binding.source,
            LibrarySource::Git {
                url: url.clone(),
                reference: Some(String::from("main")),
            }
        );
        assert_eq!(snapshot.manifest.id, id);
        assert_eq!(snapshot.entries.len(), 2);
        assert!(snapshot.entries.iter().all(|entry| entry.importable));
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );

        let shared = fs::read_to_string(project.path().join("kairos.libraries.toml"))
            .expect("Git bindings are project-shared");
        assert!(shared.contains("type = \"git\""), "{shared}");
        assert!(shared.contains("reference = \"main\""), "{shared}");
        assert!(
            !project.path().join("Library/asset_libraries.toml").exists(),
            "a Git add must not write a machine-local binding"
        );
        let loaded = bindings::load_binding_files(project.path());
        assert_eq!(loaded.bindings.len(), 1);
        assert_eq!(
            loaded.bindings[0].0,
            kairos_editor_asset_library::BindingScope::Shared
        );
        assert!(
            git::cache_dir(project.path(), id).join("repo.git").is_dir(),
            "the successful add persists its reusable bare cache"
        );
        let entries: Vec<_> = fs::read_dir(git::cache_base(project.path()))
            .unwrap()
            .flatten()
            .collect();
        assert_eq!(
            entries.len(),
            1,
            "the staging cache was moved, not copied or left behind"
        );
    }

    #[test]
    fn a_duplicate_git_add_leaves_the_binding_cache_and_working_metadata_untouched() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        init_git_mini_library(project.path(), remote.path(), &git);
        let url = remote.path().to_string_lossy().into_owned();
        let first = add_git_repository(
            1,
            project.path(),
            &url,
            None,
            &builtin_contracts(),
            Some(&git),
        );
        assert!(matches!(
            &first,
            AssetLibrariesAction::AddGitCompleted { .. }
        ));
        let binding_path = project.path().join("kairos.libraries.toml");
        let binding_before = fs::read(&binding_path).unwrap();
        let cache_before = {
            let cache = git::cache_dir(
                project.path(),
                match &first {
                    AssetLibrariesAction::AddGitCompleted { binding, .. } => binding.id,
                    _ => unreachable!(),
                },
            );
            fs::read(cache.join("snapshot.ron")).unwrap()
        };

        let second = add_git_repository(
            2,
            project.path(),
            &url,
            Some("main"),
            &builtin_contracts(),
            Some(&git),
        );
        assert!(
            matches!(&second, AssetLibrariesAction::AddGitFailed { message, .. } if message.contains("already bound")),
            "{second:?}"
        );
        assert_eq!(fs::read(&binding_path).unwrap(), binding_before);
        let AssetLibrariesAction::AddGitCompleted { binding, .. } = first else {
            unreachable!();
        };
        assert_eq!(
            fs::read(git::cache_dir(project.path(), binding.id).join("snapshot.ron")).unwrap(),
            cache_before,
            "a refused duplicate add must not replace the existing library's cache"
        );
    }

    #[test]
    fn an_offline_git_refresh_keeps_the_last_successful_metadata_snapshot() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        let url = remote.path().to_string_lossy().into_owned();
        init_git_mini_library(project.path(), remote.path(), &git);
        let action = add_git_repository(
            3,
            project.path(),
            &url,
            Some("main"),
            &builtin_contracts(),
            Some(&git),
        );
        let AssetLibrariesAction::AddGitCompleted {
            binding, snapshot, ..
        } = action
        else {
            panic!("add should complete: {action:?}");
        };

        // Simulate the remote going away, including across an editor restart:
        // the next scan only has the persisted cache to answer with.
        let moved = project.path().join("remote-moved");
        fs::rename(remote.path(), &moved).unwrap();
        let result = scan_binding(project.path(), &binding, &builtin_contracts(), Some(&git));
        let Err(LibraryScanFailure::UnavailableWithSnapshot {
            message,
            snapshot: cached,
        }) = result
        else {
            panic!("offline refresh should fall back to the cached snapshot: {result:?}");
        };
        assert!(!message.is_empty());
        assert_eq!(cached.manifest.id, binding.id);
        assert_eq!(*cached, snapshot);
    }

    #[test]
    fn add_git_validates_the_source_before_spawning_any_work_or_writing_files() {
        let project = tempfile::tempdir().unwrap();
        let failed = add_git_repository(1, project.path(), "   ", None, &builtin_contracts(), None);
        assert!(matches!(failed, AssetLibrariesAction::AddGitFailed { .. }));
        let failed = add_git_repository(
            2,
            project.path(),
            "https://example.com/kit.git",
            Some("bad ref"),
            &builtin_contracts(),
            None,
        );
        assert!(matches!(failed, AssetLibrariesAction::AddGitFailed { .. }));
        assert!(!project.path().join("kairos.libraries.toml").exists());
        assert!(!project.path().join("Library/asset_libraries").exists());
    }

    #[test]
    #[ignore = "requires network access to the public GitHub Harbor Kit sample"]
    fn the_github_harbor_kit_sample_binds_as_a_real_remote_library() {
        let git = GitCli::discover().expect("Git is required");
        let project = tempfile::tempdir().unwrap();
        let local =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../asset-libraries/harbor-kit");
        let local_action = add_local_folder(project.path(), &local, &builtin_contracts());
        let AssetLibrariesAction::AddLocalCompleted {
            binding: local_binding,
            ..
        } = local_action
        else {
            panic!("the local Harbor Kit should bind first: {local_action:?}");
        };
        let listed = fetch_git_branches_action(
            "https://github.com/WhitePetal/Kairos-Harbor-Kit.git",
            Some(&git),
        );
        let AssetLibrariesAction::GitBranchesLoaded {
            branches: branch_names,
            default_branch,
            ..
        } = listed
        else {
            panic!("the real remote should list its branches: {listed:?}");
        };
        assert_eq!(branch_names, vec!["main"]);
        assert_eq!(default_branch.as_deref(), Some("main"));
        let action = add_git_repository(
            11,
            project.path(),
            "https://github.com/WhitePetal/Kairos-Harbor-Kit.git",
            Some("main"),
            &builtin_contracts(),
            Some(&git),
        );
        let AssetLibrariesAction::AddGitCompleted {
            request,
            binding,
            snapshot,
        } = action
        else {
            panic!("the real GitHub library should bind: {action:?}");
        };
        assert_eq!(request, 11);
        assert_eq!(
            binding.id.to_string(),
            "927a771d-16a1-4d7b-a1e7-6094bfe0bf04"
        );
        assert_ne!(
            local_binding.id, binding.id,
            "the remote sample can coexist with the local Harbor Kit binding"
        );
        let loaded = bindings::load_binding_files(project.path());
        assert_eq!(loaded.bindings.len(), 2);
        assert_eq!(loaded.problems, Vec::<String>::new());
        assert!(matches!(binding.source, LibrarySource::Git { .. }));
        assert_eq!(snapshot.manifest.name, "Harbor Kit Remote");
        assert_eq!(snapshot.entries.len(), 11);
        assert_eq!(snapshot.importable_count(), 11);
        assert_eq!(snapshot.source_families.len(), 1);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert_eq!(snapshot.revision.as_str().len(), 40);
        assert!(project.path().join("kairos.libraries.toml").is_file());

        let material = snapshot
            .files
            .iter()
            .find(|file| file.path.as_str() == "materials/brick.mat")
            .expect("Harbor Kit lists materials/brick.mat");
        let bytes = git::fetch_file(
            project.path(),
            binding.id,
            &snapshot.revision,
            &snapshot.manifest.content_root,
            material,
            &git,
        )
        .expect("one content blob is fetched on demand from GitHub");
        assert_eq!(
            kairos_editor_asset_library::FileDigest::from_bytes(&bytes),
            material.digest
        );
    }

    #[test]
    fn create_local_library_writes_the_named_folder_manifest_index_and_binding() {
        let project = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        // The chosen parent is an ordinary folder; its existing files are not
        // touched. The new library is a child named after the library.
        fs::write(parent.path().join("notes.txt"), "hello").unwrap();
        let action = create_local_library(
            project.path(),
            parent.path(),
            "  Harbor Kit  ",
            &builtin_contracts(),
        );
        let AssetLibrariesAction::CreateLocalLibraryCompleted { binding, snapshot } = action else {
            panic!("create should complete: {action:?}");
        };
        let directory = parent.path().join("Harbor Kit");
        assert_eq!(snapshot.manifest.name, "Harbor Kit");
        assert_eq!(snapshot.manifest.id, binding.id);
        assert_eq!(snapshot.manifest.content_root.as_str(), "res");
        assert_eq!(
            snapshot.manifest.icon.as_ref().map(|icon| icon.as_str()),
            Some("icon.png"),
            "a new library gets the engine icon by default"
        );
        assert_eq!(
            snapshot.index_state,
            kairos_editor_asset_library::IndexState::Fresh,
            "a new library has a generated index that matches its empty content"
        );
        assert!(snapshot.entries.is_empty());
        assert!(directory.join("kairos.library.toml").is_file());
        assert!(directory.join("kairos.library.index").is_file());
        assert!(directory.join("res").is_dir());
        assert!(directory.join("scripts").is_dir());
        assert_eq!(
            fs::read(directory.join(DEFAULT_LIBRARY_ICON_FILE)).unwrap(),
            ENGINE_ICON_PNG,
            "the default icon is a library-owned copy, not a reference to the editor install"
        );
        assert_eq!(
            fs::read_to_string(parent.path().join("notes.txt")).unwrap(),
            "hello",
            "the chosen parent's existing content is untouched"
        );
        let loaded = bindings::load_binding_files(project.path());
        assert_eq!(loaded.bindings.len(), 1);
        assert_eq!(loaded.bindings[0].1.id, binding.id);
    }

    #[test]
    #[ignore = "requires access to the private GitLab Kairos-Harbor-Kit sample"]
    fn the_gitlab_harbor_kit_sample_binds_as_a_private_remote_library() {
        let git = GitCli::discover().expect("Git is required");
        let project = tempfile::tempdir().unwrap();
        let url = "git@git.17zjh.com:baiaoxiang/Kairos-Harbor-Kit.git";
        let action = add_git_repository(
            17,
            project.path(),
            url,
            Some("main"),
            &builtin_contracts(),
            Some(&git),
        );
        let AssetLibrariesAction::AddGitCompleted {
            request,
            binding,
            snapshot,
        } = action
        else {
            panic!("the GitLab sample should bind: {action:?}");
        };
        assert_eq!(request, 17);
        assert_eq!(
            binding.id.to_string(),
            "655fd670-62d9-4bc9-b380-0aa7b9684d61"
        );
        assert_eq!(snapshot.manifest.name, "Harbor Kit (GitLab)");
        assert_eq!(snapshot.entries.len(), 11);
        assert_eq!(snapshot.importable_count(), 11);
        assert_eq!(snapshot.source_families.len(), 1);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        let material = snapshot
            .files
            .iter()
            .find(|file| file.path.as_str() == "materials/brick.mat")
            .expect("the GitLab sample lists materials/brick.mat");
        let bytes = git::fetch_file(
            project.path(),
            binding.id,
            &snapshot.revision,
            &snapshot.manifest.content_root,
            material,
            &git,
        )
        .expect("one content blob is fetched on demand from GitLab");
        assert_eq!(
            kairos_editor_asset_library::FileDigest::from_bytes(&bytes),
            material.digest
        );
        let binding_state = bindings::load_binding_files(project.path());
        assert_eq!(binding_state.bindings.len(), 1);
        assert!(matches!(binding.source, LibrarySource::Git { .. }));
        assert_eq!(
            crate::asset_library::access::writable_git_branch(&binding, Some(&git)).unwrap(),
            Some(String::from("main")),
            "the GitLab sample's main branch is the writable publish target"
        );
    }

    #[test]
    fn create_local_library_refuses_an_existing_name_and_a_parent_inside_the_project() {
        let project = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let first = create_local_library(
            project.path(),
            parent.path(),
            "Harbor Kit",
            &builtin_contracts(),
        );
        assert!(matches!(
            first,
            AssetLibrariesAction::CreateLocalLibraryCompleted { .. }
        ));
        let manifest = fs::read_to_string(parent.path().join("Harbor Kit/kairos.library.toml"))
            .expect("the first manifest");
        let second = create_local_library(
            project.path(),
            parent.path(),
            "Harbor Kit",
            &builtin_contracts(),
        );
        assert!(
            matches!(second, AssetLibrariesAction::Failed { message } if message.contains("already exists"))
        );
        assert_eq!(
            fs::read_to_string(parent.path().join("Harbor Kit/kairos.library.toml")).unwrap(),
            manifest,
            "refusing an existing name leaves the existing library untouched"
        );

        let inside = tempfile::tempdir_in(project.path()).unwrap();
        let action = create_local_library(
            project.path(),
            inside.path(),
            "Inside",
            &builtin_contracts(),
        );
        assert!(
            matches!(action, AssetLibrariesAction::Failed { message } if message.contains("inside the current project root"))
        );
        assert!(!inside.path().join("Inside").exists());
    }

    #[test]
    fn create_local_library_rejects_an_empty_or_unsafe_name_without_touching_the_parent() {
        let project = tempfile::tempdir().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let empty =
            create_local_library(project.path(), parent.path(), "   ", &builtin_contracts());
        assert!(
            matches!(empty, AssetLibrariesAction::Failed { message } if message.contains("cannot be empty"))
        );
        let unsafe_name = create_local_library(
            project.path(),
            parent.path(),
            "../Outside",
            &builtin_contracts(),
        );
        assert!(
            matches!(unsafe_name, AssetLibrariesAction::Failed { message } if message.contains("cannot contain"))
        );
        assert!(fs::read_dir(parent.path()).unwrap().next().is_none());
        assert!(!project.path().join("Library/asset_libraries.toml").exists());
    }

    #[test]
    fn a_library_create_rescans_and_keeps_the_checked_in_index_fresh() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let binding = LibraryBinding::local(id, library_dir.path());

        let action = file_operation_action(
            project.path(),
            &binding,
            42,
            &LibraryPath::parse("assets").unwrap(),
            &LibraryFileOperation::Create {
                parent: RelPath::parse("materials").unwrap(),
                name: FileName::parse("concepts").unwrap(),
                kind: CreateKind::Folder,
            },
            &["meta"],
            &builtin_contracts(),
        );

        let AssetLibrariesAction::Scanned {
            library,
            generation,
            result,
        } = action
        else {
            panic!("create should finish with a scan: {action:?}");
        };
        assert_eq!(library, id);
        assert_eq!(generation, 42);
        let snapshot = result.expect("the create should succeed");
        assert_eq!(snapshot.index_state, IndexState::Fresh);
        assert!(
            snapshot.diagnostics.is_empty(),
            "{:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot
                .directories
                .contains(&LibraryPath::parse("materials/concepts").unwrap())
        );
        assert!(
            library_dir
                .path()
                .join("assets/materials/concepts")
                .is_dir()
        );
        let indexed = scan::scan_local_library(
            project.path(),
            library_dir.path(),
            Some(id),
            &builtin_contracts(),
        )
        .unwrap();
        assert_eq!(indexed.index_state, IndexState::Fresh);
        assert!(indexed.diagnostics.is_empty(), "{:?}", indexed.diagnostics);
    }

    #[test]
    fn a_repair_rebuilds_a_stale_or_invalid_index_without_touching_the_content() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let binding = LibraryBinding::local(id, library_dir.path());
        let contracts = builtin_contracts();
        let index_path = library_dir.path().join(LIBRARY_INDEX_FILE);
        let baseline =
            scan::scan_local_library(project.path(), library_dir.path(), Some(id), &contracts)
                .unwrap();
        fs::write(&index_path, baseline.to_index().serialize()).unwrap();

        let shader = library_dir.path().join("assets/shaders/light.wgsl");
        let edited = b"// edited outside the editor";
        fs::write(&shader, edited).unwrap();
        let stale =
            scan::scan_local_library(project.path(), library_dir.path(), Some(id), &contracts)
                .unwrap();
        assert_eq!(stale.index_state, IndexState::Stale);
        let old_index = fs::read(&index_path).unwrap();

        let repaired = repair_library_index(project.path(), &binding, &contracts, None).unwrap();
        assert_eq!(repaired.index_state, IndexState::Fresh);
        assert!(
            repaired.diagnostics.iter().all(|diagnostic| !matches!(
                diagnostic.kind,
                DiagnosticKind::IndexStale | DiagnosticKind::InvalidIndex
            )),
            "the old index's diagnosis is not content: {:?}",
            repaired.diagnostics
        );
        assert_ne!(fs::read(&index_path).unwrap(), old_index);
        assert_eq!(
            fs::read(&shader).unwrap(),
            edited,
            "repair only writes the checked-in index, never the content"
        );
        assert_eq!(
            scan::scan_local_library(project.path(), library_dir.path(), Some(id), &contracts)
                .unwrap()
                .index_state,
            IndexState::Fresh,
            "a normal scan accepts the repaired index"
        );

        // An unreadable index is stale too: repair replaces it as well.
        fs::write(&index_path, b"not an index").unwrap();
        let repaired = repair_library_index(project.path(), &binding, &contracts, None).unwrap();
        assert_eq!(repaired.index_state, IndexState::Fresh);
        assert!(
            repaired
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.kind != DiagnosticKind::InvalidIndex),
            "{:?}",
            repaired.diagnostics
        );
    }

    #[test]
    fn a_library_move_moves_entries_and_sidecars_and_keeps_the_index_fresh() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let binding = LibraryBinding::local(id, library_dir.path());
        let mut tree = ProjectTree::default();
        tree.assemble(
            &[
                ScanEntry {
                    path: RelPath::parse("materials").unwrap(),
                    kind: NodeKind::Folder,
                },
                ScanEntry {
                    path: RelPath::parse("shaders").unwrap(),
                    kind: NodeKind::Folder,
                },
                ScanEntry {
                    path: RelPath::parse("materials/brick.mat").unwrap(),
                    kind: NodeKind::File,
                },
            ],
            &[],
            false,
        );
        let MovePlan::Ready(plan) = plan_move(
            &tree,
            &[RelPath::parse("materials/brick.mat").unwrap()],
            &RelPath::parse("shaders").unwrap(),
        ) else {
            panic!("the move should plan");
        };

        let action = file_operation_action(
            project.path(),
            &binding,
            43,
            &LibraryPath::parse("assets").unwrap(),
            &LibraryFileOperation::Move(plan),
            &["meta"],
            &builtin_contracts(),
        );
        let AssetLibrariesAction::Scanned {
            result: Ok(snapshot),
            ..
        } = action
        else {
            panic!("move should succeed: {action:?}");
        };
        assert_eq!(snapshot.index_state, IndexState::Fresh);
        assert!(
            snapshot
                .files
                .iter()
                .any(|file| file.path.as_str() == "shaders/brick.mat")
        );
        assert!(
            snapshot
                .files
                .iter()
                .any(|file| file.path.as_str() == "shaders/brick.mat.meta")
        );
        assert!(
            !snapshot
                .files
                .iter()
                .any(|file| file.path.as_str() == "materials/brick.mat")
        );
        assert!(
            library_dir
                .path()
                .join("assets/shaders/brick.mat")
                .is_file()
        );
        assert!(
            library_dir
                .path()
                .join("assets/shaders/brick.mat.meta")
                .is_file()
        );
        assert!(
            !library_dir
                .path()
                .join("assets/materials/brick.mat")
                .exists()
        );
    }

    #[test]
    fn a_library_tag_edit_preserves_loader_settings_and_returns_a_fresh_tagged_snapshot() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let binding = LibraryBinding::local(id, library_dir.path());
        fs::create_dir_all(library_dir.path().join("assets/scripts")).unwrap();
        fs::write(
            library_dir.path().join("assets/scripts/combat.rs"),
            b"fn tick() {}",
        )
        .unwrap();

        let action = file_operation_action(
            project.path(),
            &binding,
            42,
            &LibraryPath::parse("assets").unwrap(),
            &LibraryFileOperation::SetTag {
                paths: vec![RelPath::parse("scripts/combat.rs").unwrap()],
                tag: TagPath::parse("CombatSystem/Buffer").unwrap(),
                attach: true,
            },
            &["meta"],
            &builtin_contracts(),
        );
        let AssetLibrariesAction::Scanned {
            result: Ok(snapshot),
            ..
        } = action
        else {
            panic!("tagging a source file should succeed: {action:?}");
        };
        assert_eq!(snapshot.index_state, IndexState::Fresh);
        let file = snapshot
            .file(&LibraryPath::parse("scripts/combat.rs").unwrap())
            .unwrap();
        assert_eq!(file.tags, vec!["CombatSystem/Buffer".to_string()]);
        assert!(
            snapshot
                .entries
                .iter()
                .all(|entry| entry.path.as_str() != "scripts/combat.rs")
        );
        let meta =
            fs::read_to_string(library_dir.path().join("assets/scripts/combat.rs.meta")).unwrap();
        assert!(meta.contains("CombatSystem/Buffer"));

        let meta_path = library_dir.path().join("assets/materials/brick.mat.meta");
        let before = fs::read_to_string(&meta_path).unwrap();
        let action = file_operation_action(
            project.path(),
            &binding,
            43,
            &LibraryPath::parse("assets").unwrap(),
            &LibraryFileOperation::SetTag {
                paths: vec![RelPath::parse("materials/brick.mat").unwrap()],
                tag: TagPath::parse("CombatSystem/Buffer").unwrap(),
                attach: true,
            },
            &["meta"],
            &builtin_contracts(),
        );
        assert!(matches!(
            action,
            AssetLibrariesAction::Scanned { result: Ok(_), .. }
        ));
        let after = fs::read_to_string(&meta_path).unwrap();
        assert!(
            before.contains("kairos_graphics::material::MaterialLoader"),
            "{before}"
        );
        assert!(
            after.contains("kairos_graphics::material::MaterialLoader"),
            "the loader settings must survive a Tag edit: {after}"
        );
        assert!(after.contains("CombatSystem/Buffer"));
    }

    #[test]
    fn a_library_rename_carries_the_meta_file_and_clears_an_old_stale_diagnostic() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let binding = LibraryBinding::local(id, library_dir.path());
        // Make the checked-in index stale before the edit: the replacement
        // index must not preserve the old IndexStale diagnostic.
        let before = scan::scan_local_library(
            project.path(),
            library_dir.path(),
            Some(id),
            &builtin_contracts(),
        )
        .unwrap();
        fs::write(
            library_dir.path().join(LIBRARY_INDEX_FILE),
            before.to_index().serialize(),
        )
        .unwrap();
        let shader = library_dir.path().join("assets/shaders/light.wgsl");
        fs::write(&shader, "// edited outside the editor").unwrap();
        assert_eq!(
            scan::scan_local_library(
                project.path(),
                library_dir.path(),
                Some(id),
                &builtin_contracts(),
            )
            .unwrap()
            .index_state,
            IndexState::Stale
        );

        let action = file_operation_action(
            project.path(),
            &binding,
            43,
            &LibraryPath::parse("assets").unwrap(),
            &LibraryFileOperation::Rename {
                path: RelPath::parse("materials/brick.mat").unwrap(),
                name: FileName::parse("brick-renamed.mat").unwrap(),
            },
            &["meta"],
            &builtin_contracts(),
        );
        let AssetLibrariesAction::Scanned {
            result: Ok(snapshot),
            ..
        } = action
        else {
            panic!("rename should succeed: {action:?}");
        };
        assert_eq!(snapshot.index_state, IndexState::Fresh);
        assert!(
            snapshot.diagnostics.is_empty(),
            "the old index diagnostic must not be written back: {:?}",
            snapshot.diagnostics
        );
        assert!(
            snapshot
                .files
                .iter()
                .any(|file| file.path.as_str() == "materials/brick-renamed.mat.meta")
        );
        assert!(
            !library_dir
                .path()
                .join("assets/materials/brick.mat.meta")
                .exists(),
            "the sidecar travels with the file"
        );
    }

    #[test]
    fn a_library_delete_goes_through_trash_and_still_returns_a_fresh_snapshot_when_supported() {
        let project = tempfile::tempdir().unwrap();
        let library_dir = tempfile::tempdir().unwrap();
        let id = write_mini_library(library_dir.path());
        let binding = LibraryBinding::local(id, library_dir.path());
        let path = RelPath::parse("materials/brick.mat").unwrap();

        let action = file_operation_action(
            project.path(),
            &binding,
            44,
            &LibraryPath::parse("assets").unwrap(),
            &LibraryFileOperation::Delete {
                paths: vec![path.clone()],
            },
            &["meta"],
            &builtin_contracts(),
        );
        match action {
            AssetLibrariesAction::Scanned {
                result: Ok(snapshot),
                ..
            } => {
                assert_eq!(snapshot.index_state, IndexState::Fresh);
                assert!(
                    snapshot.diagnostics.is_empty(),
                    "{:?}",
                    snapshot.diagnostics
                );
                assert!(
                    !library_dir
                        .path()
                        .join("assets")
                        .join(path.as_str())
                        .exists()
                );
                assert!(
                    !library_dir
                        .path()
                        .join(format!("assets/{}.meta", path.as_str()))
                        .exists(),
                    "the sidecar travelled to the trash"
                );
            }
            AssetLibrariesAction::FileOperationFailed { message, .. } => {
                // A headless container may have no working recycle bin. D5
                // forbids a permanent-delete fallback, so the files stay.
                assert!(message.contains("recycle bin"), "{message}");
                assert!(
                    library_dir
                        .path()
                        .join("assets")
                        .join(path.as_str())
                        .is_file()
                );
            }
            other => panic!("unexpected delete result: {other:?}"),
        }
    }

    #[test]
    fn the_import_destination_picker_maps_folders_to_project_relative_paths() {
        let project = tempfile::tempdir().unwrap();
        fs::create_dir_all(project.path().join("res/env")).unwrap();
        fs::create_dir_all(project.path().join("res/materials")).unwrap();
        assert_eq!(
            relative_import_destination(project.path(), &project.path().join("res/env")).unwrap(),
            "res/env"
        );
        assert_eq!(
            relative_import_destination(project.path(), project.path()).unwrap(),
            ""
        );
        let outside = tempfile::tempdir().unwrap();
        let error = relative_import_destination(project.path(), outside.path()).unwrap_err();
        assert!(error.contains("outside the current project"), "{error}");
    }
}
