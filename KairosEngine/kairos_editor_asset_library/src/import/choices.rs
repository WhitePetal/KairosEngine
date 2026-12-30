//! Explicit project-side decisions for ordinary import collisions.

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportChoice {
    Attach,
    Keep,
    Switch,
    Replace,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportConflict {
    pub local: ProjectAssetFacts,
    pub kind: ImportCollision,
    library: LibraryId,
    incoming: EntryDigest,
}

impl ImportConflict {
    pub fn choices(&self) -> &'static [ImportChoice] {
        use ImportChoice::*;
        match self.kind {
            ImportCollision::AlreadySatisfied => &[Attach],
            ImportCollision::SameDigestOtherLibrary => &[Keep, Switch],
            ImportCollision::ReplaceNeedsConfirmation => &[Replace],
            _ => &[],
        }
    }
}

/// A decision stays bound to both sides of the comparison, even while
/// changing the destination or waiting for the project to be rescanned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportApproval {
    reviewed: ImportConflict,
    choice: ImportChoice,
}

impl ImportPlan {
    pub fn choice(&self, guid: AssetGuid) -> Option<ImportChoice> {
        let ImportMode::Resolve(approvals) = &self.mode else {
            return None;
        };
        let approval = approvals.get(&guid)?;
        (self.conflicts.get(&guid) == Some(&approval.reviewed)).then_some(approval.choice)
    }

    /// Return a new planning request. No choice authorizes an immediate write.
    pub fn choose(&self, guid: AssetGuid, choice: Option<ImportChoice>) -> Option<ImportMode> {
        let mut approvals = match &self.mode {
            ImportMode::Reimport(_) => return None,
            ImportMode::Import => BTreeMap::new(),
            ImportMode::Resolve(previous) => previous.clone(),
        };
        if let Some(choice) = choice {
            let reviewed = self.conflicts.get(&guid)?;
            if !reviewed.choices().contains(&choice) {
                return None;
            }
            approvals.insert(
                guid,
                ImportApproval {
                    reviewed: reviewed.clone(),
                    choice,
                },
            );
        } else {
            approvals.remove(&guid)?;
        }
        Some(if approvals.is_empty() {
            ImportMode::Import
        } else {
            ImportMode::Resolve(approvals)
        })
    }

    pub(super) fn resolve_collision(
        &mut self,
        local: &ProjectAssetFacts,
        kind: ImportCollision,
        incoming: EntryDigest,
        facts: &ProjectImportFacts,
    ) -> Option<ImportDisposition> {
        if matches!(self.mode, ImportMode::Reimport(_)) {
            return None;
        }
        let conflict = ImportConflict {
            local: local.clone(),
            kind,
            library: self.library,
            incoming,
        };
        if conflict.choices().is_empty() {
            return None;
        }
        self.conflicts.insert(local.guid, conflict);
        match self.choice(local.guid)? {
            ImportChoice::Keep => Some(ImportDisposition::AlreadyPresent),
            ImportChoice::Attach | ImportChoice::Switch => Some(ImportDisposition::SetOrigin),
            ImportChoice::Replace => {
                if let Err(reason) = protect_pair(&local.path, facts, &mut self.overwrites) {
                    self.blockers.push(ImportBlocker::ResolutionConflict {
                        guid: local.guid,
                        reason,
                    });
                }
                Some(ImportDisposition::Replace)
            }
        }
    }

    pub(super) fn check_choices(&mut self, facts: &ProjectImportFacts) {
        let ImportMode::Resolve(approvals) = &self.mode else {
            return;
        };
        for guid in approvals.keys() {
            if self.choice(*guid).is_none() {
                self.blockers.push(ImportBlocker::ResolutionConflict {
                    guid: *guid,
                    reason: "the reviewed collision changed. Reset choices and review again".into(),
                });
            }
        }
        if !self
            .entries
            .iter()
            .any(|e| e.disposition == ImportDisposition::Replace)
        {
            return;
        }
        let mut occupied: BTreeSet<_> = facts
            .existing_paths
            .iter()
            .chain(self.files.iter().map(|file| &file.target))
            .map(|path| path.as_str().to_lowercase())
            .collect();
        for entry in self
            .entries
            .iter()
            .filter(|e| e.disposition == ImportDisposition::Replace)
        {
            match local_copy_path(&entry.target_path, |path| {
                occupied.contains(&path.as_str().to_lowercase())
            }) {
                Ok(path) => {
                    occupied.insert(path.as_str().to_lowercase());
                    occupied.insert(path.with_suffix(".meta").as_str().to_lowercase());
                    self.local_copies.insert(entry.guid, path);
                }
                Err(reason) => self.blockers.push(ImportBlocker::ResolutionConflict {
                    guid: entry.guid,
                    reason,
                }),
            }
        }
    }
}

/// Allocate a side-by-side path for the original, including its sidecar.
pub fn local_copy_path(
    path: &LibraryPath,
    mut occupied: impl FnMut(&LibraryPath) -> bool,
) -> Result<LibraryPath, String> {
    let text = path.as_str();
    let (directory, name) = match text.rsplit_once('/') {
        Some((directory, name)) => (Some(directory), name),
        None => (None, text),
    };
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    for counter in 0usize..10_000 {
        let suffix = if counter == 0 {
            String::from(" (Local Copy)")
        } else {
            format!(" (Local Copy {})", counter + 1)
        };
        let file_name = match extension {
            Some(extension) => format!("{stem}{suffix}.{extension}"),
            None => format!("{stem}{suffix}"),
        };
        let candidate = match directory {
            Some(directory) => format!("{directory}/{file_name}"),
            None => file_name,
        };
        let candidate = LibraryPath::parse(&candidate)
            .map_err(|error| format!("invalid local copy path: {error}"))?;
        if occupied(&candidate) || occupied(&candidate.with_suffix(".meta")) {
            continue;
        }
        return Ok(candidate);
    }
    Err(format!(
        "cannot find a free file name for a local copy of {path}"
    ))
}
