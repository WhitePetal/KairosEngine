//! The two pure decisions that keep Asset Library imports honest.
//!
//! * [`classify_import`] is the GUID-collision matrix of §5.2. A UUID is not a
//!   promise that two copies are the same asset: the existing local asset is
//!   classified by type, EntryDigest and LibraryOrigin before any byte is
//!   copied. In particular, "same GUID, different digest, no base" is *not* an
//!   update.
//! * [`classify_update`] is the three-way comparison of §6.2 (base = last
//!   synced EntryDigest, local = the current local digest, current = the
//!   library's current EntryDigest), after a structural comparison.
//!
//! Both are pure functions over the facts a plan computes. They never read the
//! file system, never guess identities and never pick a side in a conflict.

use kairos_asset::project::AssetTypeId;

use crate::digest::EntryDigest;
use crate::manifest::LibraryId;

/// The facts the project catalog knows about an asset with the incoming GUID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalAssetFacts {
    /// The existing local asset's stable type.
    pub asset_type: AssetTypeId,
    /// The existing local asset's computed EntryDigest.
    pub digest: EntryDigest,
    /// The library named by its editor-side LibraryOrigin ledger record, if it
    /// has one. A record always carries a base digest (see §6.1).
    pub origin: Option<LibraryId>,
}

/// The result of checking an incoming library entry's GUID against the
/// project. Every variant is an explicit branch from the matrix in §5.2 — no
/// variant means "just copy".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportCollision {
    /// No local asset holds this GUID.
    New,
    /// Same type, same digest, no origin: already satisfied. Do not copy and
    /// do not write a LibraryOrigin implicitly; attaching is an explicit act.
    AlreadySatisfied,
    /// Same type, same digest, origin is this library: already satisfied; the
    /// base may be advanced to the current digest.
    AlreadySatisfiedFromLibrary,
    /// Same type, same digest, origin is another library: a conflict between
    /// two provenances; keep the original, explicitly re-attach, or cancel.
    SameDigestOtherLibrary,
    /// Same type, different digest, origin is this library: this is an update
    /// (or a Re-import when the structure changed), never a plain import.
    UpdateOrReimport,
    /// Same type, different digest, with no origin or another library's
    /// origin: there is no base, so this cannot be called an update. Replacing
    /// needs an explicit confirmation (and a backup/另存) or the user cancels.
    ReplaceNeedsConfirmation,
    /// Different AssetTypeId: an identity conflict and a blocker. v1 never
    /// auto-allocates a new GUID.
    TypeConflict,
}

/// Classifies the GUID collision for one incoming library entry.
///
/// `library` is the library the entry comes from; `incoming_asset_type` and
/// `incoming_digest` are the entry's snapshot facts. The existing asset is
/// passed only when the catalog already has that GUID.
pub fn classify_import(
    existing: Option<&LocalAssetFacts>,
    library: LibraryId,
    incoming_asset_type: &AssetTypeId,
    incoming_digest: &EntryDigest,
) -> ImportCollision {
    let Some(existing) = existing else {
        return ImportCollision::New;
    };
    if &existing.asset_type != incoming_asset_type {
        return ImportCollision::TypeConflict;
    }
    if &existing.digest == incoming_digest {
        return match existing.origin {
            None => ImportCollision::AlreadySatisfied,
            Some(origin) if origin == library => ImportCollision::AlreadySatisfiedFromLibrary,
            Some(_) => ImportCollision::SameDigestOtherLibrary,
        };
    }
    match existing.origin {
        Some(origin) if origin == library => ImportCollision::UpdateOrReimport,
        _ => ImportCollision::ReplaceNeedsConfirmation,
    }
}

/// The outcome of the three-way comparison for one asset with a LibraryOrigin.
///
/// "可快进" is [`Self::FastForward`]; neither [`Self::Conflict`] nor
/// [`Self::NeedsReimport`] is ever applied automatically.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateVerdict {
    /// local == base and current == base.
    UpToDate,
    /// local == base, current != base: the safe fast-forward.
    FastForward,
    /// local != base, current == base: only the project changed.
    LocalOnly,
    /// local != base, current != base, local == current: both made the same
    /// change; treat as synced and advance the base.
    Converged,
    /// local != base, current != base, local != current: the user must pick.
    Conflict,
    /// The library no longer offers this GUID; keep the local file, offer to
    /// clear the origin.
    LibraryMissing,
    /// Multiple library entries claim this identity. Keep the origin until
    /// the duplicates are resolved in the library.
    LibraryAmbiguous,
    /// The local file is missing, so there is nothing to compare; it can be
    /// imported again from the library.
    LocalMissing,
    /// One of the three digests uses another algorithm version. They are never
    /// compared: this is "re-import needed", not "an update exists".
    IncomparableDigestVersion,
    /// A structural fact changed (source-family membership, dependency edges,
    /// AssetTypeId or loader/file kind). v1 update does not guess new paths or
    /// rewrite references; this goes to the explicit Re-import entry.
    NeedsReimport,
}

/// Classifies one origin-backed asset's update state.
///
/// The structure check runs first: `structure_changed` covers dependency-edge
/// set, source-family membership, `AssetTypeId` and loader/file kind. Paths
/// and names are NOT structure — identity follows the GUID. Pass `false` when
/// the structural comparison found no change.
///
/// Missing local/library facts take precedence over the digest comparison;
/// there is nothing meaningful to compare in those rows.
pub fn classify_update(
    base: &EntryDigest,
    local: Option<&EntryDigest>,
    current: Option<&EntryDigest>,
    structure_changed: bool,
) -> UpdateVerdict {
    let Some(local) = local else {
        return UpdateVerdict::LocalMissing;
    };
    let Some(current) = current else {
        return UpdateVerdict::LibraryMissing;
    };
    if structure_changed {
        return UpdateVerdict::NeedsReimport;
    }
    if base.version() != local.version()
        || base.version() != current.version()
        || local.version() != current.version()
    {
        return UpdateVerdict::IncomparableDigestVersion;
    }
    match (local == base, current == base, local == current) {
        (true, true, _) => UpdateVerdict::UpToDate,
        (true, false, _) => UpdateVerdict::FastForward,
        (false, true, _) => UpdateVerdict::LocalOnly,
        (false, false, true) => UpdateVerdict::Converged,
        (false, false, false) => UpdateVerdict::Conflict,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::ContentDigest;

    fn digest(seed: u8) -> EntryDigest {
        EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([seed; 32]),
            b"definition",
        )
    }

    fn local(seed: u8, origin: Option<LibraryId>) -> LocalAssetFacts {
        LocalAssetFacts {
            asset_type: AssetTypeId::new("material"),
            digest: digest(seed),
            origin,
        }
    }

    const TYPE: &str = "material";

    #[test]
    fn import_collision_matrix_has_every_row() {
        let library = LibraryId::new();
        let other = LibraryId::new();
        let incoming_type = AssetTypeId::new(TYPE);
        let incoming = digest(2);

        assert_eq!(
            classify_import(None, library, &incoming_type, &incoming),
            ImportCollision::New
        );
        assert_eq!(
            classify_import(Some(&local(2, None)), library, &incoming_type, &incoming),
            ImportCollision::AlreadySatisfied
        );
        assert_eq!(
            classify_import(
                Some(&local(2, Some(library))),
                library,
                &incoming_type,
                &incoming
            ),
            ImportCollision::AlreadySatisfiedFromLibrary
        );
        assert_eq!(
            classify_import(
                Some(&local(2, Some(other))),
                library,
                &incoming_type,
                &incoming
            ),
            ImportCollision::SameDigestOtherLibrary
        );
        assert_eq!(
            classify_import(
                Some(&local(3, Some(library))),
                library,
                &incoming_type,
                &incoming
            ),
            ImportCollision::UpdateOrReimport
        );
        assert_eq!(
            classify_import(Some(&local(3, None)), library, &incoming_type, &incoming),
            ImportCollision::ReplaceNeedsConfirmation
        );
        assert_eq!(
            classify_import(
                Some(&local(3, Some(other))),
                library,
                &incoming_type,
                &incoming
            ),
            ImportCollision::ReplaceNeedsConfirmation
        );
        let mut different_type = local(2, None);
        different_type.asset_type = AssetTypeId::new("texture");
        assert_eq!(
            classify_import(Some(&different_type), library, &incoming_type, &incoming),
            ImportCollision::TypeConflict
        );
    }

    #[test]
    fn same_guid_different_digest_without_an_origin_is_never_an_update() {
        let collision = classify_import(
            Some(&local(3, None)),
            LibraryId::new(),
            &AssetTypeId::new(TYPE),
            &digest(2),
        );
        assert_eq!(collision, ImportCollision::ReplaceNeedsConfirmation);
        assert_ne!(collision, ImportCollision::UpdateOrReimport);
    }

    #[test]
    fn update_state_machine_covers_the_three_way_matrix() {
        let base = digest(1);
        let changed = digest(2);

        assert_eq!(
            classify_update(&base, Some(&base), Some(&base), false),
            UpdateVerdict::UpToDate
        );
        assert_eq!(
            classify_update(&base, Some(&base), Some(&changed), false),
            UpdateVerdict::FastForward
        );
        assert_eq!(
            classify_update(&base, Some(&changed), Some(&base), false),
            UpdateVerdict::LocalOnly
        );
        assert_eq!(
            classify_update(&base, Some(&changed), Some(&changed), false),
            UpdateVerdict::Converged
        );
        assert_eq!(
            classify_update(&base, Some(&changed), Some(&digest(3)), false),
            UpdateVerdict::Conflict
        );
    }

    #[test]
    fn update_state_machine_handles_missing_facts() {
        let base = digest(1);
        assert_eq!(
            classify_update(&base, None, Some(&base), false),
            UpdateVerdict::LocalMissing
        );
        assert_eq!(
            classify_update(&base, Some(&base), None, false),
            UpdateVerdict::LibraryMissing
        );
    }

    #[test]
    fn structural_change_is_reimport_even_when_the_digest_matches() {
        let base = digest(1);
        assert_eq!(
            classify_update(&base, Some(&base), Some(&base), true),
            UpdateVerdict::NeedsReimport
        );
    }

    #[test]
    fn a_foreign_digest_version_is_incomparable_not_an_update() {
        let text = format!("kairos.entry-digest.v2:{}", "ab".repeat(32));
        let v2: EntryDigest = text.parse().unwrap();
        assert_eq!(
            classify_update(&digest(1), Some(&digest(1)), Some(&v2), false),
            UpdateVerdict::IncomparableDigestVersion
        );
    }
}
