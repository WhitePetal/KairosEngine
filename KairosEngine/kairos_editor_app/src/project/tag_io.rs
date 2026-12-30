//! Reading and editing the Tag list in a file's `.meta` sidecar.
//!
//! This is the only Project-side code that parses a complete `.meta` for a
//! Tag edit. It deliberately keeps `project`, `processed_info` and `asset` as
//! raw RON values: replacing the Tag list must not drop a loader's typed
//! settings or turn a processed asset into another action. A file without a
//! sidecar gets a metadata-only one (`asset` absent); the asset server treats
//! that exactly like a missing sidecar and uses its default loader.

use std::fs;
use std::path::{Path, PathBuf};

use kairos_editor_core::project::{FileTags, RelPath, TagPath, references::AssetKey};
use kairos_engine::asset::meta::{AssetMetaMinimal, META_FORMAT_VERSION};
use ron::value::RawValue;
use serde::{Deserialize, Serialize};

/// A minimal, lossless view of the top-level `.meta` fields around the Tag
/// list. The three raw fields are written back exactly as they were parsed.
#[derive(Deserialize, Serialize)]
struct TaggedMeta {
    #[serde(default = "default_meta_format_version")]
    meta_format_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    processed_info: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<Box<RawValue>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tags: Vec<String>,
    // In an ordinary sidecar `asset` is a bare action (`Load(...)`), not
    // `Some(Load(...))`. The custom pair accepts that direct value while
    // still allowing the field to be absent in a tag-only sidecar.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_direct_raw",
        serialize_with = "serialize_direct_raw"
    )]
    asset: Option<Box<RawValue>>,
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
        Some(raw) => raw.serialize(serializer),
        None => serializer.serialize_none(),
    }
}

fn default_meta_format_version() -> String {
    META_FORMAT_VERSION.to_string()
}

fn meta_path(root: &Path, file: &RelPath) -> PathBuf {
    let mut path = root.join(file.as_str()).into_os_string();
    path.push(".meta");
    PathBuf::from(path)
}

fn parse_document(bytes: &[u8], file: &RelPath) -> Result<TaggedMeta, String> {
    ron::de::from_bytes::<TaggedMeta>(bytes)
        .map_err(|error| format!("{file}.meta: invalid `.meta`: {error}"))
}

fn valid_paths(tags: &[String]) -> Vec<TagPath> {
    let mut seen = std::collections::BTreeSet::new();
    tags.iter()
        .filter_map(|tag| TagPath::parse(tag).ok())
        .filter(|tag| seen.insert(tag.key()))
        .collect()
}

/// Read the Tag lists for `files`, mapping a missing/unreadable `.meta` to an
/// empty list. Per-file failures are returned separately so the reducer can
/// leave the previously indexed value pending and still apply the good files.
pub(crate) fn read_tags(root: &Path, files: &[RelPath]) -> (Vec<FileTags>, Vec<String>) {
    let mut updates = Vec::new();
    let mut errors = Vec::new();
    for file in files {
        let path = meta_path(root, file);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                updates.push(FileTags {
                    path: file.clone(),
                    tags: Vec::new(),
                });
                continue;
            }
            Err(error) => {
                errors.push(format!("{file}.meta: cannot read: {error}"));
                continue;
            }
        };
        match AssetMetaMinimal::deserialize(&bytes) {
            Ok(meta) => updates.push(FileTags {
                path: file.clone(),
                tags: valid_paths(&meta.tags),
            }),
            Err(error) => errors.push(format!("{file}.meta: invalid `.meta`: {error}")),
        }
    }
    (updates, errors)
}

/// Apply one attach/detach to every file's `.meta`.
///
/// The returned updates describe what is now on disk. On the first failure the
/// batch stops; the updates already made are returned with the error so the
/// reducer never claims a write that did not happen.
pub(crate) fn write_tags(
    root: &Path,
    files: &[RelPath],
    tag: &TagPath,
    attach: bool,
) -> (Vec<FileTags>, Option<String>) {
    write_checked(root, files, tag, attach, &ExpectedAssets::new())
}

pub(super) type ExpectedAssets = std::collections::BTreeMap<RelPath, Option<AssetKey>>;

/// Re-check identity in the exact document we are about to merge. Do not
/// recreate the sidecar of a deleted asset or tag the replacement at its path.
pub(super) fn write_checked(
    root: &Path,
    files: &[RelPath],
    tag: &TagPath,
    attach: bool,
    expected: &ExpectedAssets,
) -> (Vec<FileTags>, Option<String>) {
    let mut updates = Vec::new();
    for file in files {
        let path = meta_path(root, file);
        let old = fs::read(&path);
        if let Some(key) = expected.get(file) {
            let identity = match &old {
                Ok(bytes) => AssetMetaMinimal::deserialize(bytes)
                    .map(|meta| {
                        meta.project.and_then(|r| r.asset).map(|asset| AssetKey {
                            guid: asset.guid,
                            kind: asset.asset_type.as_str().into(),
                        })
                    })
                    .ok(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
                Err(_) => None,
            };
            if identity.as_ref() != Some(key)
                || !root.join(file.as_str()).is_file()
                || path.is_symlink()
            {
                return (
                    updates,
                    Some(format!(
                        "{file}: asset changed, refresh before editing tags"
                    )),
                );
            }
        }
        let (mut document, existed) = match old {
            Ok(bytes) => match parse_document(&bytes, file) {
                Ok(document) => (document, true),
                Err(error) => return (updates, Some(error)),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (
                TaggedMeta {
                    meta_format_version: default_meta_format_version(),
                    processed_info: None,
                    project: None,
                    tags: Vec::new(),
                    asset: None,
                },
                false,
            ),
            Err(error) => {
                return (updates, Some(format!("{file}.meta: cannot read: {error}")));
            }
        };

        let key = tag.key();
        let already = document
            .tags
            .iter()
            .any(|existing| TagPath::parse(existing).is_ok_and(|existing| existing.key() == key));
        if attach {
            if !already {
                document.tags.push(tag.to_string());
            }
        } else {
            document.tags.retain(|existing| {
                TagPath::parse(existing)
                    .map(|existing| existing.key() != key)
                    .unwrap_or(true)
            });
        }
        document.tags.sort_by_key(|tag| tag.to_lowercase());
        document.tags.dedup_by_key(|tag| tag.to_lowercase());

        let tagless_sidecar = document.project.is_none()
            && document.processed_info.is_none()
            && document.asset.is_none();
        if document.tags.is_empty() && tagless_sidecar {
            if existed {
                if let Err(error) = fs::remove_file(&path) {
                    return (
                        updates,
                        Some(format!("{file}.meta: cannot remove empty sidecar: {error}")),
                    );
                }
            }
            updates.push(FileTags {
                path: file.clone(),
                tags: Vec::new(),
            });
            continue;
        }

        let text = match ron::ser::to_string_pretty(
            &document,
            ron::ser::PrettyConfig::default().new_line("\n"),
        ) {
            Ok(mut text) => {
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                text.into_bytes()
            }
            Err(error) => {
                return (
                    updates,
                    Some(format!("{file}.meta: cannot serialize: {error}")),
                );
            }
        };
        if let Err(error) = AssetMetaMinimal::deserialize(&text) {
            return (
                updates,
                Some(format!("{file}.meta: produced invalid `.meta`: {error}")),
            );
        }
        if let Err(error) = fs::write(&path, &text) {
            return (updates, Some(format!("{file}.meta: cannot write: {error}")));
        }
        updates.push(FileTags {
            path: file.clone(),
            tags: valid_paths(&document.tags),
        });
    }
    (updates, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_path_buf();
        (dir, root)
    }

    fn file(path: &str) -> RelPath {
        RelPath::parse(path).unwrap()
    }

    fn tag(path: &str) -> TagPath {
        TagPath::parse(path).unwrap()
    }

    #[test]
    fn a_missing_sidecar_becomes_metadata_only_and_a_last_removal_cleans_it_up() {
        let (_dir, root) = temp();
        fs::write(root.join("combat_system.rs"), "fn tick() {}\n").unwrap();
        let target = file("combat_system.rs");

        let (updates, error) = write_tags(
            &root,
            std::slice::from_ref(&target),
            &tag("CombatSystem/Buffer"),
            true,
        );
        assert_eq!(error, None);
        assert_eq!(updates[0].tags, vec![tag("CombatSystem/Buffer")]);
        let bytes = fs::read(root.join("combat_system.rs.meta")).unwrap();
        let minimal = AssetMetaMinimal::deserialize(&bytes).unwrap();
        assert!(
            minimal.asset.is_none(),
            "tag-only metadata must not mean Ignore"
        );

        let (updates, error) = write_tags(&root, &[target], &tag("CombatSystem/Buffer"), false);
        assert_eq!(error, None);
        assert!(updates[0].tags.is_empty());
        assert!(!root.join("combat_system.rs.meta").exists());
    }

    #[test]
    fn an_existing_loader_settings_are_preserved_verbatim() {
        let (_dir, root) = temp();
        let meta = "(meta_format_version: \"1.0\", project: Some((format_version: 1, asset: Some((guid: \"00000000-0000-0000-0000-000000000001\", asset_type: \"material\")))), asset: Load(loader: \"x::Loader\", settings: (roughness: 0.42, name: \"keep me\")),)";
        fs::write(root.join("thing.mat.meta"), meta).unwrap();

        let (updates, error) = write_tags(
            &root,
            &[file("thing.mat")],
            &tag("CombatSystem/Buffer"),
            true,
        );
        assert_eq!(error, None);
        assert_eq!(updates[0].tags, vec![tag("CombatSystem/Buffer")]);
        let written = fs::read_to_string(root.join("thing.mat.meta")).unwrap();
        assert!(written.contains("roughness: 0.42"), "{written}");
        assert!(written.contains("name: \"keep me\""), "{written}");
        assert!(
            written.contains("guid: \"00000000-0000-0000-0000-000000000001\""),
            "{written}"
        );
        assert_eq!(
            AssetMetaMinimal::deserialize(written.as_bytes())
                .unwrap()
                .tags,
            vec!["CombatSystem/Buffer".to_string()]
        );
    }

    #[test]
    fn reading_a_missing_sidecar_clears_old_tags() {
        let (_dir, root) = temp();
        fs::write(root.join("a.rs.meta"), "(tags: [\"A\"])").unwrap();
        let (updates, errors) = read_tags(&root, &[file("a.rs"), file("b.rs")]);
        assert!(errors.is_empty());
        assert_eq!(updates[0].tags, vec![tag("A")]);
        assert!(updates[1].tags.is_empty());
    }
}
