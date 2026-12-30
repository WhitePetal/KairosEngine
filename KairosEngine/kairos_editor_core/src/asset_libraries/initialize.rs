//! Existing-directory initialization has a separate read-only preview and
//! consumes exactly the reviewed snapshot on confirmation.
use super::*;
use kairos_editor_asset_library::{DiagnosticKind, LibraryManifest, LibraryPath};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitializationPlan {
    pub directory: PathBuf,
    pub snapshot: LibrarySnapshot,
}

impl InitializationPlan {
    /// Retain the scanner's tolerant handling of unsupported entries. Never
    /// create an ambiguous identity map or silently index an incomplete walk.
    pub fn can_install(&self) -> bool {
        !self.snapshot.diagnostics.iter().any(|d| {
            matches!(
                d.kind,
                DiagnosticKind::DuplicateGuid
                    | DiagnosticKind::SourceFamilyConflict
                    | DiagnosticKind::IoError
                    | DiagnosticKind::Symlink
                    | DiagnosticKind::InvalidPath
                    | DiagnosticKind::MalformedMeta
                    | DiagnosticKind::InvalidRecord
                    | DiagnosticKind::InvalidIndex
                    | DiagnosticKind::IndexStale
            )
        })
    }
}

#[derive(Debug)]
pub struct InitializationDialog {
    pub directory: PathBuf,
    pub name: String,
    pub content_root: String,
    pub id: LibraryId,
    pub phase: DialogPhase,
    pub preview: Option<InitializationPlan>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InitializeAction {
    Choose,
    Open {
        directory: PathBuf,
    },
    Edit {
        name: String,
        content_root: String,
    },
    Preview,
    Reviewed {
        request: u64,
        result: Result<InitializationPlan, String>,
    },
    Confirm,
    Completed {
        request: u64,
        result: Result<(LibraryBinding, LibrarySnapshot), String>,
    },
    Cancel,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InitializeEffect {
    Choose,
    Preview {
        request: u64,
        root: PathBuf,
        directory: PathBuf,
        manifest: LibraryManifest,
    },
    Install {
        request: u64,
        root: PathBuf,
        plan: InitializationPlan,
    },
}

pub(super) fn reduce(
    state: &mut AssetLibrariesState,
    root: &std::path::Path,
    action: InitializeAction,
) -> Vec<Effect> {
    use InitializeAction as A;
    let send = |job| {
        vec![Effect::AssetLibraries(AssetLibrariesEffect::Initialize(
            job,
        ))]
    };
    match action {
        A::Choose if state.initialization.is_none() => return send(InitializeEffect::Choose),
        A::Open { directory } if state.initialization.is_none() => {
            state.notice = None;
            let name = directory
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            state.initialization = Some(InitializationDialog {
                directory,
                name,
                content_root: "res".into(),
                id: LibraryId::new(),
                phase: DialogPhase::Ready(0),
                preview: None,
                error: None,
            });
            return Vec::new();
        }
        _ => {}
    }
    let Some(dialog) = state.initialization.as_mut() else {
        return Vec::new();
    };
    match action {
        A::Edit { name, content_root } if !dialog.phase.busy() => {
            dialog.name = name;
            dialog.content_root = content_root;
            dialog.preview = None;
            dialog.error = None;
        }
        A::Preview if !dialog.phase.busy() => {
            dialog.preview = None;
            let path = dialog.content_root.trim();
            let Ok(content_root) = LibraryPath::parse(path) else {
                dialog.error = Some("Use a relative content folder such as res or assets.".into());
                return Vec::new();
            };
            let manifest = LibraryManifest {
                format_version: 1,
                id: dialog.id,
                name: dialog.name.trim().into(),
                icon: None,
                description: None,
                content_root,
                authors: Vec::new(),
                license: None,
            };
            if let Err(e) = manifest.validate() {
                dialog.error = Some(e.to_string());
                return Vec::new();
            }
            state.next_generation += 1;
            let request = state.next_generation;
            dialog.error = None;
            dialog.phase = DialogPhase::Planning(request);
            return send(InitializeEffect::Preview {
                root: root.into(),
                request,
                directory: dialog.directory.clone(),
                manifest,
            });
        }
        A::Reviewed { request, result } if dialog.phase.finish_preview(request) => match result {
            Ok(plan)
                if plan.snapshot.manifest.id == dialog.id
                    && plan.snapshot.manifest.name == dialog.name.trim()
                    && plan.snapshot.manifest.content_root.as_str()
                        == dialog.content_root.trim() =>
            {
                dialog.preview = Some(plan)
            }
            Ok(_) => {
                dialog.error = Some("The initialization request changed. Preview again.".into())
            }
            Err(error) => dialog.error = Some(error),
        },
        A::Confirm if !dialog.phase.busy() => {
            let Some(plan) = dialog
                .preview
                .as_ref()
                .filter(|plan| plan.can_install())
                .cloned()
            else {
                return Vec::new();
            };
            state.next_generation += 1;
            let request = state.next_generation;
            dialog.phase = DialogPhase::Executing(request);
            return send(InitializeEffect::Install {
                root: root.into(),
                request,
                plan,
            });
        }
        A::Completed { request, result } if dialog.phase.finish_execution(request) => {
            match result {
                Ok((binding, snapshot))
                    if binding.id == dialog.id && snapshot.manifest.id == dialog.id =>
                {
                    state.initialization = None;
                    bindings::create_local_library_completed(state, binding, snapshot);
                }
                result => {
                    dialog.error = Some(result.err().unwrap_or_else(|| {
                        "The initialization result names a different library.".into()
                    }));
                    dialog.preview = None;
                }
            }
        }
        A::Cancel if dialog.phase.can_cancel() => state.initialization = None,
        _ => {}
    }
    Vec::new()
}
