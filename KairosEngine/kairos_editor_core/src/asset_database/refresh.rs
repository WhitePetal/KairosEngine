//! Retain invalidations across superseding scans. Publish only a complete response.
use super::{Records, Updates};
use crate::project::{ProjectTree, RelPath, TagState};
use std::collections::BTreeSet;
#[derive(Debug, Default)]
pub(crate) struct Refresh {
    dirty: BTreeSet<RelPath>,
    full: bool,
    // A write may finish after a worker read the previous sidecar.
    written: super::TagTargets,
}
impl Refresh {
    pub(crate) fn written(&mut self, path: &RelPath, identity: Option<super::AssetIdentity>) {
        self.written.insert(path.clone(), identity);
    }
    fn invalidate_sidecar(&mut self, path: &RelPath) {
        if let Some(base) = path
            .as_str()
            .strip_suffix(".meta")
            .and_then(|base| RelPath::parse(base).ok())
        {
            self.dirty.insert(base);
        }
    }
    pub(crate) fn invalidate(&mut self, changed: Vec<RelPath>) {
        self.full |= changed.is_empty();
        for path in changed {
            self.invalidate_sidecar(&path);
            self.dirty.insert(path);
        }
    }

    pub(crate) fn begin_scan(&mut self, records: &mut Records, full: bool) {
        self.written.clear();
        records.loading = true;
        self.full |=
            full || records.revision == 0 || records.error.is_some() || self.dirty.is_empty();
        records.error = None;
    }

    /// Keep pending paths until publication. A superseding scan must read
    /// these too, even when the second event mentions a different file.
    pub(crate) fn plan(
        &mut self,
        records: &mut Records,
        tree: &ProjectTree,
        partial: bool,
    ) -> Vec<super::RecordRead> {
        if records.incomplete_scan && !partial {
            records.confirm_absences(tree);
        }
        records.incomplete_scan = partial;
        let removed: Vec<_> = records
            .files
            .keys()
            .filter(|p| tree.find(p).is_none())
            .cloned()
            .collect();
        for path in removed {
            self.invalidate_sidecar(&path);
            if records.origins.paths.contains(&path) {
                records.origins.removed.insert(path.clone());
            }
            records.omit(&path);
        }
        for path in tree.paths().filter(|path| !path.is_root()) {
            if self.full || !records.files.contains_key(path) {
                self.invalidate_sidecar(path);
                self.dirty.insert(path.clone());
            }
        }
        self.dirty
            .retain(|p| tree.find(p).is_some() && !p.is_root());
        self.full = false;
        self.dirty
            .iter()
            .map(|path| {
                let inspect = !tree.is_under_system(path)
                    && !path.name().ends_with(".meta")
                    && tree.get(path).is_some_and(|n| !n.is_folder());
                super::RecordRead {
                    path: path.clone(),
                    inspect_sidecar: inspect,
                }
            })
            .collect()
    }

    pub(crate) fn publish(
        &mut self,
        records: &mut Records,
        tags: &mut TagState,
        generation: u64,
        result: Result<Updates, String>,
    ) {
        if !records.loading {
            return;
        }
        records.loading = false;
        let updates = match result {
            Err(error) => {
                records.error = Some(error);
                return;
            }
            Ok(updates) => updates,
        };
        if updates.len() != self.dirty.len()
            || !updates.iter().map(|(p, _)| p).eq(self.dirty.iter())
        {
            records.error = Some("Incomplete project index response".into());
            return;
        }
        for (path, update) in updates {
            if !update.facts.metadata_unavailable()
                && self.written.get(&path) != Some(&update.facts.asset)
            {
                tags.index.set_file_tags(path.clone(), update.tags);
            }
            records.replace(path, update.facts);
        }
        self.dirty.clear();
        records.revision = generation;
    }
}
