//! One cancellable read per accepted scan. No texture decoding, GPU work or
//! asset server handles are needed to inspect saved dependencies.
pub(crate) mod types;
use kairos_editor_core::asset_database::{AssetAction, RecordRead, RecordUpdate, Updates};
use kairos_editor_core::{Action, project::RelPath};
use kairos_engine::asset::meta::AssetMetaMinimal;
use kairos_engine::asset::project::project_record_path;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};

pub(crate) struct Job {
    generation: u64,
    cancel: Arc<AtomicBool>,
    receiver: Receiver<Updates>,
}

pub(crate) fn completion(generation: u64, result: Result<Updates, String>) -> Action {
    Action::Assets(AssetAction::RecordsLoaded { generation, result })
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl Job {
    pub(crate) fn start(
        root: PathBuf,
        generation: u64,
        paths: Vec<RecordRead>,
    ) -> std::io::Result<Self> {
        let (tx, receiver) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("editor-asset-records".into())
            .spawn(move || {
                let updates = read(&root, paths, &stop);
                let _ = tx.send(updates);
            })?;
        Ok(Self {
            generation,
            cancel,
            receiver,
        })
    }
    pub(crate) fn poll(self) -> Result<Action, Self> {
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
pub(crate) fn inline(root: &Path, generation: u64, paths: Vec<RecordRead>) -> Action {
    completion(generation, Ok(read(root, paths, &AtomicBool::new(false))))
}

fn read(root: &Path, paths: Vec<RecordRead>, cancel: &AtomicBool) -> Updates {
    paths
        .into_iter()
        .take_while(|_| !cancel.load(Ordering::Relaxed))
        .map(|request| {
            let path = request.path;
            let inspect = request.inspect_sidecar;
            let mut update = RecordUpdate::default();
            if let Err(error) = read_file(root, &path, inspect, &mut update) {
                update.facts.error = Some(error);
            }
            (path, update)
        })
        .collect()
}

fn read_file(
    root: &Path,
    path: &RelPath,
    inspect: bool,
    update: &mut RecordUpdate,
) -> Result<(), String> {
    use std::fs;
    let facts = &mut update.facts;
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
    let sidecar = project_record_path(&file);
    match fs::symlink_metadata(&sidecar) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.to_string()),
        Ok(info) if !info.is_file() => return Err("Not a regular sidecar".into()),
        _ => {}
    }
    let bytes = fs::read(sidecar).map_err(|e| e.to_string())?;
    let meta = AssetMetaMinimal::deserialize(&bytes).map_err(|e| format!("Invalid .meta: {e}"))?;
    update.tags = meta
        .tags
        .iter()
        .filter_map(|raw| kairos_editor_core::project::TagPath::parse(raw).ok())
        .collect();
    let Some(record) = meta.project else {
        return Ok(());
    };
    record.validate().map_err(|e| e.to_string())?;
    let Some(identity) = record.asset else {
        return Ok(());
    };
    let ty = types::lookup(identity.asset_type.as_str())
        .ok_or_else(|| format!("Unknown asset type: {}", identity.asset_type));
    facts.asset = Some(identity);
    if let Some(origin) = record.library.as_ref() {
        facts.origin = imported_location(path.as_str(), origin).map(Box::new);
    }
    let ty = ty?;
    (ty.validate)(&bytes)?;
    if let Some(edges) = ty.edges {
        let value = fs::read(file).map_err(|e| e.to_string())?;
        facts.dependencies.extend(edges(&value)?);
    }
    Ok(())
}

pub(crate) fn imported_location(
    path: &str,
    origin: &kairos_engine::asset::project::LibraryProvenance,
) -> Option<kairos_editor_core::ImportedAssetLocation> {
    Some(kairos_editor_core::ImportedAssetLocation {
        library: origin.library.parse().ok()?,
        library_name: origin.library_name.clone(),
        entry: origin.entry,
        path: path.to_owned(),
    })
}

/// Compare the identity in the exact bytes about to be edited or discarded.
/// A missing sidecar is a known ordinary file, a failed read is never a match.
pub(crate) fn matches_identity(
    bytes: &std::io::Result<Vec<u8>>,
    expected: Option<&kairos_editor_core::asset_database::AssetIdentity>,
) -> bool {
    match bytes {
        Ok(bytes) => AssetMetaMinimal::deserialize(bytes)
            .is_ok_and(|meta| meta.project.and_then(|record| record.asset).as_ref() == expected),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound && expected.is_none(),
    }
}

#[cfg(test)]
mod tests;
