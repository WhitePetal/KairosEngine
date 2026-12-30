//! Imported paths form a sparse projection. Preserve library entries outside the scan.
use super::Records;
use crate::project::RelPath;
use std::collections::BTreeSet;

#[derive(Debug, Default)]
pub(super) struct Origins {
    pub paths: BTreeSet<RelPath>,
    pub removed: BTreeSet<RelPath>,
}
impl Records {
    /// Update only scanned paths. Library imports outside the Project view
    /// still belong to the library service. Avoid bumping the origin revision
    /// when the source mapping is identical.
    pub(crate) fn merge_origins<'a>(
        &mut self,
        previous: &[crate::ImportedAssetLocation],
        current_name: impl Fn(kairos_editor_asset_library::LibraryId) -> Option<&'a str>,
    ) -> Option<Vec<crate::ImportedAssetLocation>> {
        if !self.ready() {
            return None;
        }
        let mut rows = previous.to_vec();
        rows.retain(|row| {
            RelPath::parse(&row.path).is_ok_and(|p| {
                !self.files.contains_key(&p)
                    && (self.incomplete_scan || !self.origins.removed.contains(&p))
            })
        });
        rows.extend(
            self.origins
                .paths
                .iter()
                .filter_map(|p| self.files[p].origin.as_deref().cloned()),
        );
        for row in &mut rows {
            if let Some(name) = current_name(row.library) {
                row.library_name = name.to_owned();
            }
        }
        rows.sort_by_key(|row| (row.library, row.entry));
        rows.dedup_by_key(|row| (row.library, row.entry));

        if !self.incomplete_scan {
            self.origins.removed.clear();
        }
        (rows.as_slice() != previous).then_some(rows)
    }
}
