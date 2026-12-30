//! Losslessly adding Asset Library provenance to a project `.meta` sidecar.
//!
//! A project record owns identity, source-import state and library provenance;
//! the loader action beside it may use settings types this module cannot know.
//! The edit therefore keeps `project` typed (the provenance lives in it) while
//! keeping `asset` and `processed_info` as raw RON. The loader settings
//! are never re-serialized or dropped.

use kairos_engine::asset::import::AssetGuid;
use kairos_engine::asset::meta::{AssetMetaMinimal, META_FORMAT_VERSION};
use kairos_engine::asset::project::{LibraryProvenance, ProjectRecord};
use ron::value::RawValue;
use serde::{Deserialize, Serialize};

/// A minimal, lossless view of a `.meta` sidecar around the project record.
#[derive(Deserialize, Serialize)]
struct MetaDocument {
    #[serde(default = "default_meta_format_version")]
    meta_format_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    processed_info: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<ProjectRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_direct_raw",
        serialize_with = "serialize_direct_raw"
    )]
    asset: Option<Box<RawValue>>,
}

fn default_meta_format_version() -> String {
    META_FORMAT_VERSION.to_string()
}

fn deserialize_direct_raw<'de, D>(deserializer: D) -> Result<Option<Box<RawValue>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Box::<RawValue>::deserialize(deserializer).map(Some)
}

fn serialize_direct_raw<S>(value: &Option<Box<RawValue>>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        // RawValue retains the separator after the colon. PrettyConfig adds
        // it back on every write. Remove only that space, keeping comments
        // and the loader's settings verbatim.
        Some(raw) => match raw.get_ron().strip_prefix(' ') {
            Some(value) => RawValue::from_ron(value)
                .map_err(serde::ser::Error::custom)?
                .serialize(serializer),
            None => raw.serialize(serializer),
        },
        None => serializer.serialize_none(),
    }
}

/// Returns a `.meta` with `provenance` attached to its project record.
///
/// Every other field keeps its meaning and loader settings remain byte-for-byte
/// what `RawValue` parsed. A sidecar without a project record is an error: an
/// imported library asset always has one, and guessing an identity is worse than
/// stopping the import.
pub(crate) fn with_library_provenance(
    meta_bytes: &[u8],
    provenance: &LibraryProvenance,
) -> Result<Vec<u8>, String> {
    let mut document: MetaDocument =
        ron::de::from_bytes(meta_bytes).map_err(|error| format!("invalid `.meta`: {error}"))?;
    let project = document.project.as_mut().ok_or_else(|| {
        String::from("the `.meta` has no project record to attach a Library origin to")
    })?;
    project.library = Some(provenance.clone());
    serialize_meta(&document)
}

/// Replace only the reviewed library definition and baseline. Project tags
/// (including an empty list), identity and source ledger remain local.
/// Cached processor output describes the old bytes and is no longer valid.
pub(crate) fn take_library_definition(
    local: &[u8],
    incoming: &[u8],
    provenance: &LibraryProvenance,
) -> Result<Vec<u8>, String> {
    let mut document: MetaDocument =
        ron::de::from_bytes(local).map_err(|error| format!("invalid project `.meta`: {error}"))?;
    let library: MetaDocument = ron::de::from_bytes(incoming)
        .map_err(|error| format!("invalid library `.meta`: {error}"))?;
    let project = document
        .project
        .as_mut()
        .ok_or_else(|| String::from("missing project record during update"))?;
    let identity = project
        .asset
        .as_ref()
        .ok_or_else(|| String::from("missing project asset during update"))?;
    if library
        .project
        .as_ref()
        .and_then(|record| record.asset.as_ref())
        != Some(identity)
    {
        return Err(String::from("project identity changed during update"));
    }
    project.library = Some(provenance.clone());
    document.asset = library.asset;
    document.processed_info = None;
    serialize_meta(&document)
}

/// Keep project tags on a re-imported source. Its new ledger and importer
/// settings belong to the incoming source bytes.
pub(crate) fn take_source_ledger(local: &[u8], incoming: &[u8]) -> Result<Vec<u8>, String> {
    let old: MetaDocument =
        ron::de::from_bytes(local).map_err(|e| format!("invalid source sidecar: {e}"))?;
    let mut next: MetaDocument =
        ron::de::from_bytes(incoming).map_err(|e| format!("invalid library source: {e}"))?;
    next.tags = old.tags;
    next.processed_info = None;
    serialize_meta(&next)
}

/// Returns a `.meta` with its Library provenance removed. A sidecar without a
/// project record or without provenance is returned byte-for-byte unchanged.
///
/// This is what publish copies into a library: provenance belongs to the
/// project copy, never to the shared library content.
pub(crate) fn without_library_provenance(meta_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut document: MetaDocument =
        ron::de::from_bytes(meta_bytes).map_err(|error| format!("invalid `.meta`: {error}"))?;
    let Some(project) = document.project.as_mut() else {
        return Ok(meta_bytes.to_vec());
    };
    if project.library.take().is_none() {
        return Ok(meta_bytes.to_vec());
    }
    serialize_meta(&document)
}

/// Rewrites the asset identity of a copied `.meta` to `guid` and clears the
/// Library provenance. Loader settings, Tags and the rest of the project record
/// are preserved losslessly (the same raw sections as provenance writing).
pub(crate) fn local_copy_with_new_guid(
    meta_bytes: &[u8],
    guid: AssetGuid,
) -> Result<Vec<u8>, String> {
    let mut document: MetaDocument =
        ron::de::from_bytes(meta_bytes).map_err(|error| format!("invalid `.meta`: {error}"))?;
    let project = document.project.as_mut().ok_or_else(|| {
        String::from("the `.meta` has no project record to give the local copy an identity")
    })?;
    let asset = project.asset.as_mut().ok_or_else(|| {
        String::from("the `.meta` is not an asset record; a local copy needs a new asset identity")
    })?;
    asset.guid = guid;
    project.library = None;
    serialize_meta(&document)
}

fn serialize_meta(document: &MetaDocument) -> Result<Vec<u8>, String> {
    let mut text =
        ron::ser::to_string_pretty(document, ron::ser::PrettyConfig::default().new_line("\n"))
            .map_err(|error| format!("cannot serialize `.meta`: {error}"))?;
    if !text.ends_with('\n') {
        text.push('\n');
    }
    AssetMetaMinimal::deserialize(text.as_bytes())
        .map_err(|error| format!("produced invalid `.meta`: {error}"))?;
    Ok(text.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_engine::asset::import::AssetGuid;
    use kairos_engine::asset::project::ProjectRecord;

    fn provenance() -> LibraryProvenance {
        LibraryProvenance {
            library: String::from("927a771d-16a1-4d7b-a1e7-6094bfe0bf04"),
            library_name: String::from("Harbor Kit"),
            entry: AssetGuid::new(),
            base: String::from("kairos.entry-digest.v1:0123456789abcdef"),
            revision: String::from("rev-1"),
            source_base: None,
        }
    }

    #[test]
    fn provenance_is_added_without_touching_loader_settings_or_tags() {
        let meta = "(meta_format_version: \"1.0\", project: Some((format_version: 1, asset: Some((guid: \"00000000-0000-0000-0000-000000000001\", asset_type: \"material\")))), tags: [\"CombatSystem/Buffer\"], asset: Load(loader: \"x::Loader\", settings: (roughness: 0.42, name: \"keep me\")),)";
        let origin = provenance();
        let updated = with_library_provenance(meta.as_bytes(), &origin).unwrap();
        assert_eq!(with_library_provenance(&updated, &origin).unwrap(), updated);
        let text = String::from_utf8(updated.clone()).unwrap();
        assert!(text.contains("library: Some(("), "{text}");
        assert!(text.contains("library_name: \"Harbor Kit\""), "{text}");
        assert!(text.contains("roughness: 0.42"), "{text}");
        assert!(text.contains("name: \"keep me\""), "{text}");
        assert!(text.contains("CombatSystem/Buffer"), "{text}");
        let parsed = kairos_engine::asset::meta::AssetMetaMinimal::deserialize(&updated).unwrap();
        let project: ProjectRecord = parsed.project.unwrap();
        assert_eq!(project.library.as_ref(), Some(&origin));
    }

    #[test]
    fn a_meta_without_a_project_record_is_rejected() {
        let meta = "(meta_format_version: \"1.0\", asset: Ignore,)";
        let error = with_library_provenance(meta.as_bytes(), &provenance()).unwrap_err();
        assert!(error.contains("no project record"), "{error}");
    }
}
