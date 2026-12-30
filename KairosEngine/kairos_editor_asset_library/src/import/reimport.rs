//! Re-import only authorizes replacements in one reviewed source family.
//! Dependency traversal and target collision checks stay in the import planner.

use super::*;

/// The only existing paths the planner may replace. Each one is accompanied
/// by the exact fingerprints the host must check again when installing it.
#[derive(Default)]
pub(super) struct Replacements {
    pub entries: BTreeSet<AssetGuid>,
    pub source: Option<(SourceFamilyDigest, LibraryPath)>,
}

pub(super) fn review(
    snapshot: &LibrarySnapshot,
    facts: &ProjectImportFacts,
    local: &BTreeMap<AssetGuid, &ProjectAssetFacts>,
    plan: &mut ImportPlan,
) -> Replacements {
    let ImportMode::Reimport(origin) = &plan.mode else {
        return Replacements::default();
    };
    let origin = origin.as_ref();
    match authorize(snapshot, facts, local, origin, &mut plan.overwrites) {
        Ok(replacements) => replacements,
        Err(reason) => {
            plan.overwrites.clear();
            plan.blockers.push(ImportBlocker::ReimportConflict {
                guid: origin.asset,
                reason,
            });
            Replacements::default()
        }
    }
}

fn authorize(
    snapshot: &LibrarySnapshot,
    facts: &ProjectImportFacts,
    local: &BTreeMap<AssetGuid, &ProjectAssetFacts>,
    origin: &LibraryOrigin,
    overwrites: &mut BTreeMap<LibraryPath, FileDigest>,
) -> Result<Replacements, String> {
    if origin.library != snapshot.manifest.id
        || origin.source != origin.asset
        || local
            .get(&origin.asset)
            .and_then(|asset| asset.origin.as_ref())
            != Some(origin)
    {
        return Err(
            "the selected project's origin or baseline changed. Check for updates again".into(),
        );
    }
    let primary = snapshot
        .entry(origin.source)
        .ok_or("the selected library entry is unavailable")?;
    let family = primary
        .source_family
        .map(|id| {
            snapshot
                .source_families
                .iter()
                .find(|f| f.digest == id && f.members.contains(&primary.guid))
                .ok_or("the selected entry has no matching source ledger")
        })
        .transpose()?;
    let members = family.map_or(std::slice::from_ref(&origin.asset), |f| {
        f.members.as_slice()
    });
    let mut replacements = Replacements::default();
    let mut source_base = None;
    for guid in members {
        let Some(asset) = local.get(guid) else {
            continue;
        };
        let entry = snapshot
            .entry(*guid)
            .ok_or_else(|| format!("cannot resolve family member {guid}"))?;
        if entry.source_family != primary.source_family || asset.asset_type != entry.asset_type {
            return Err(format!(
                "{} has a conflicting type or source family",
                asset.path
            ));
        }
        let prior = asset
            .origin
            .as_ref()
            .filter(|o| o.asset == *guid && o.source == *guid && o.library == origin.library)
            .ok_or_else(|| format!("{} has no matching library origin", asset.path))?;
        let digest = asset
            .digest
            .ok_or_else(|| format!("cannot read {}", asset.path))?;
        if digest != prior.base && Some(digest) != entry.digest {
            return Err(format!(
                "{} has local changes. Resolve them before re-importing",
                asset.path
            ));
        }
        if let Some(base) = prior.source_base
            && source_base.replace(base).is_some_and(|old| old != base)
        {
            return Err("the existing members belong to different source families".into());
        }
        protect_pair(&asset.path, facts, overwrites)?;
        replacements.entries.insert(*guid);
    }

    // Locate a moved source by its ledger and members, never by guessing its
    // old path from the current library layout. Do not merge two ledgers.
    let mut sources = facts
        .source_families
        .iter()
        .filter(|f| f.members.iter().any(|guid| members.contains(guid)));
    let existing = sources.next();
    if sources.next().is_some() {
        return Err("more than one project source ledger owns these members".into());
    }
    match (source_base, existing) {
        (None, None) => {}
        (Some(base), Some(old)) if base == old.digest => {
            for guid in &old.members {
                let asset = local
                    .get(guid)
                    .ok_or_else(|| format!("missing project source member {guid}"))?;
                let prior = asset
                    .origin
                    .as_ref()
                    .filter(|o| {
                        o.library == origin.library
                            && o.asset == *guid
                            && o.source == *guid
                            && o.source_base == Some(base)
                    })
                    .ok_or_else(|| format!("{} has a conflicting source baseline", asset.path))?;
                if !replacements.entries.contains(guid) && asset.digest != Some(prior.base) {
                    return Err(format!("{} has local changes", asset.path));
                }
            }
            if let Some(family) = family {
                protect_pair(&old.source, facts, overwrites)?;
                replacements.source = Some((family.digest, old.source.clone()));
            }
        }
        _ => {
            let reason = "the project source file or its member ledger is missing, changed or owned by another import";
            return Err(reason.into());
        }
    }
    Ok(replacements)
}
