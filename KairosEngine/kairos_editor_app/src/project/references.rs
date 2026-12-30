//! One cancellable read per accepted scan. No texture decoding, GPU work or
//! asset server handles are needed to inspect saved dependencies.
use super::*;
use crate::asset_library::contracts::builtin_contracts;
use kairos_editor_asset_library::{AssetTypeRegistry, DependencySpec};
use kairos_editor_core::project::references::{AssetKey, FileFacts};
use kairos_engine::asset::meta::AssetMetaMinimal;

type Updates = Vec<(RelPath, FileFacts)>;
pub(super) struct Job {
    generation: u64,
    cancel: Arc<AtomicBool>,
    receiver: Receiver<Updates>,
}

fn completion(generation: u64, result: Result<Updates, String>) -> Action {
    Action::Project(ProjectAction::RecordsLoaded { generation, result })
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Job {
    pub(super) fn start(
        root: PathBuf,
        generation: u64,
        paths: Vec<(RelPath, bool)>,
    ) -> Result<Self, Action> {
        let (tx, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("project-references".into())
            .spawn(move || {
                let updates = read(&root, paths, &stop);
                let _ = tx.send(updates);
            })
            .map_err(|e| completion(generation, Err(e.to_string())))?;
        Ok(Self {
            generation,
            cancel,
            receiver,
        })
    }
    pub(super) fn poll(self) -> Result<Action, Self> {
        match self.receiver.try_recv() {
            Ok(updates) => Ok(completion(self.generation, Ok(updates))),
            Err(TryRecvError::Empty) => Err(self),
            Err(TryRecvError::Disconnected) => Ok(completion(
                self.generation,
                Err("Project index worker stopped".into()),
            )),
        }
    }
}

#[cfg(test)]
pub(super) fn inline(root: &Path, generation: u64, paths: Vec<(RelPath, bool)>) -> Action {
    completion(generation, Ok(read(root, paths, &AtomicBool::new(false))))
}

fn read(root: &Path, paths: Vec<(RelPath, bool)>, cancel: &AtomicBool) -> Updates {
    let registry = builtin_contracts();
    paths
        .into_iter()
        .take_while(|_| !cancel.load(Ordering::Relaxed))
        .map(|(path, inspect)| {
            let mut facts = FileFacts::default();
            if let Err(error) = read_file(root, &path, inspect, &registry, &mut facts) {
                facts.error = Some(error);
            }
            (path, facts)
        })
        .collect()
}

fn read_file(
    root: &Path,
    path: &RelPath,
    inspect: bool,
    registry: &AssetTypeRegistry,
    facts: &mut FileFacts,
) -> Result<(), String> {
    use std::fs;
    let file = root.join(path.as_str());
    let metadata = fs::symlink_metadata(&file).map_err(|e| e.to_string())?;
    facts.modified = metadata.modified().ok();
    if !metadata.is_file() {
        return Ok(());
    }
    facts.bytes = Some(metadata.len());
    if !inspect {
        return Ok(());
    }
    let sidecar = root.join(format!("{path}.meta"));
    match fs::symlink_metadata(&sidecar) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
        Ok(info) if !info.is_file() => return Err("Not a regular sidecar".into()),
        _ => {}
    }
    let bytes = fs::read(sidecar).map_err(|e| e.to_string())?;
    let meta = AssetMetaMinimal::deserialize(&bytes).map_err(|e| format!("Invalid .meta: {e}"))?;
    let Some(record) = meta.project else {
        return Ok(());
    };
    record.validate().map_err(|e| e.to_string())?;
    let Some(identity) = record.asset else {
        return Ok(());
    };
    facts.asset = Some(AssetKey {
        guid: identity.guid,
        kind: identity.asset_type.as_str().into(),
    });
    if let Some(origin) = record.library.as_ref()
        && let Ok(path) = kairos_editor_asset_library::LibraryPath::parse(path.as_str())
    {
        facts.origin =
            crate::asset_library::imports::imported_location(&path, origin).map(Box::new);
    }
    let contract = registry
        .get(&identity.asset_type)
        .ok_or_else(|| format!("Unknown asset type: {}", identity.asset_type))?;
    contract.definition(&bytes).map_err(|e| e.to_string())?;
    let value = if contract.needs_dependency_value() {
        fs::read(file).map_err(|e| e.to_string())?
    } else {
        vec![]
    };
    for edge in contract
        .dependencies(&value, &bytes)
        .map_err(|e| e.to_string())?
    {
        let DependencySpec::Asset {
            guid,
            expected_type,
        } = edge
        else {
            return Err("Unsupported dependency".into());
        };
        facts.dependencies.insert(AssetKey {
            guid,
            kind: expected_type.as_str().into(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests;
