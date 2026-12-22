//! The frozen, versioned digests used by Asset Libraries.
//!
//! # EntryDigest v1
//!
//! `EntryDigest` is the update-comparison summary of one library entry. It
//! covers the entry's *content* and its *definition* (the parsed loader or
//! processor action), never its path, mtime, source-import ledger or cache
//! data. Two entries with the same type and the same EntryDigest have the same
//! content and the same load semantics; a rename or a reserialised `.meta`
//! does not look like an edit.
//!
//! The v1 preimage is BLAKE3 over, in order:
//!
//! 1. the literal ASCII version string `kairos.entry-digest.v1`;
//! 2. the `AssetTypeId` text, framed as `u64` little-endian length + bytes;
//! 3. the content section: one tag byte (`0` = semantic value fingerprint,
//!    `1` = exact file bytes) followed by the 32 digest bytes;
//! 4. the definition section: the canonical definition bytes, framed as `u64`
//!    little-endian length + bytes.
//!
//! The canonical definition is produced by the asset-type contract
//! ([`crate::contracts::AssetTypeContract::definition`]) from the *parsed*
//! action: comments, whitespace and struct-field order in the `.meta` text do
//! not matter. `ImportRecord` and `processed_info` are not part of it; the
//! optional source family has its own digest.
//!
//! A digest carries its algorithm version. Two versions are never compared:
//! [`crate::decisions::classify_update`] reports that the entry needs a
//! re-import instead of misreading an old digest as a difference.
//!
//! # SourceFamilyDigest v1
//!
//! `SourceFamilyDigest` covers the source file bytes, its import ledger and the
//! produced asset *shape* — the optional block that travels with an entry when
//! "include source family" is selected. Its v1 preimage is BLAKE3 over:
//!
//! 1. the literal ASCII version string `kairos.source-family-digest.v1`;
//! 2. the source file's byte digest (see [`FileDigest`]);
//! 3. the record's `source_fingerprint` (semantic digest of the source value);
//! 4. the number of entries (`u64` LE), then each entry in sorted order:
//!    GUID bytes, kind text, locator text, base fingerprint, `source_lost`
//!    byte. Text fields are length-framed. `name` is a display hint and is
//!    deliberately not covered.

use std::fmt;
use std::str::FromStr;

use kairos_asset::import::{AssetKind, ImportRecord};
use kairos_asset::project::AssetTypeId;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

const ENTRY_DIGEST_DOMAIN: &str = "kairos.entry-digest";
const SOURCE_FAMILY_DIGEST_DOMAIN: &str = "kairos.source-family-digest";

/// The algorithm version of the EntryDigest defined in this module.
pub const ENTRY_DIGEST_V1: u16 = 1;
/// The algorithm version of the SourceFamilyDigest defined in this module.
pub const SOURCE_FAMILY_DIGEST_V1: u16 = 1;

/// A digest of one file's exact bytes (the library's file table uses this).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileDigest([u8; 32]);

impl FileDigest {
    /// Hashes exact file bytes.
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// Wraps a digest computed elsewhere (for example by streaming a file).
    pub const fn from_digest(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The raw 32 bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for FileDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_hex(f, &self.0)
    }
}

impl Serialize for FileDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for FileDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let bytes = decode_hex(&text, 32).map_err(D::Error::custom)?;
        Ok(Self(bytes))
    }
}

/// The content half of an EntryDigest.
///
/// The kind tag is part of the digest preimage, so a semantic-value
/// fingerprint and an exact-bytes hash can never compare equal even when their
/// bytes happen to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ContentDigest {
    /// The asset type's declared semantic fingerprint of its canonical value.
    Semantic([u8; 32]),
    /// Exact file bytes (the fallback when the type declares no semantic
    /// fingerprint).
    Bytes([u8; 32]),
}

impl ContentDigest {
    fn tag(self) -> u8 {
        match self {
            Self::Semantic(_) => 0,
            Self::Bytes(_) => 1,
        }
    }

    fn bytes(self) -> [u8; 32] {
        match self {
            Self::Semantic(bytes) | Self::Bytes(bytes) => bytes,
        }
    }
}

/// A versioned, comparable summary of a library entry's content + definition.
///
/// Its text form is `kairos.entry-digest.v1:<64 lowercase hex>`. Both the
/// version and the bytes travel together in the type: a v1 digest is never
/// compared for equality with a future v2 digest by accident.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryDigest {
    version: u16,
    bytes: [u8; 32],
}

impl EntryDigest {
    /// Computes the frozen v1 entry digest.
    ///
    /// `definition` is the canonical bytes produced by the asset-type
    /// contract. This function does not know what an asset type is; it only
    /// frames the three fields in the documented order.
    pub fn v1(asset_type: &AssetTypeId, content: ContentDigest, definition: &[u8]) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher.update(format!("{ENTRY_DIGEST_DOMAIN}.v{ENTRY_DIGEST_V1}").as_bytes());
        write_field(&mut hasher, asset_type.as_str().as_bytes());
        hasher.update(&[content.tag()]);
        hasher.update(&content.bytes());
        write_field(&mut hasher, definition);
        Self {
            version: ENTRY_DIGEST_V1,
            bytes: *hasher.finalize().as_bytes(),
        }
    }

    /// The algorithm version carried by this digest.
    pub const fn version(&self) -> u16 {
        self.version
    }

    /// The raw digest bytes (meaningful only together with [`Self::version`]).
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }
}

impl fmt::Display for EntryDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_digest_text(f, ENTRY_DIGEST_DOMAIN, self.version, &self.bytes)
    }
}

impl Serialize for EntryDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for EntryDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(D::Error::custom)
    }
}

impl FromStr for EntryDigest {
    type Err = DigestParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (version, bytes) = parse_digest_text(text, ENTRY_DIGEST_DOMAIN)?;
        Ok(Self { version, bytes })
    }
}

/// A versioned digest of the optional source-family block.
///
/// Text form: `kairos.source-family-digest.v1:<64 lowercase hex>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceFamilyDigest {
    version: u16,
    bytes: [u8; 32],
}

impl SourceFamilyDigest {
    /// Computes the frozen v1 source-family digest for a source file's byte
    /// digest and its [`ImportRecord`].
    pub fn v1(source_file_digest: &FileDigest, record: &ImportRecord) -> Self {
        let mut hasher = blake3::Hasher::new();
        hasher
            .update(format!("{SOURCE_FAMILY_DIGEST_DOMAIN}.v{SOURCE_FAMILY_DIGEST_V1}").as_bytes());
        hasher.update(source_file_digest.as_bytes());
        hasher.update(record.source_fingerprint.as_bytes());

        let mut entries = record.entries.iter().collect::<Vec<_>>();
        entries.sort_by(|left, right| {
            (
                left.guid,
                kind_key(left.kind),
                left.locator.as_str(),
                left.base,
                left.source_lost,
            )
                .cmp(&(
                    right.guid,
                    kind_key(right.kind),
                    right.locator.as_str(),
                    right.base,
                    right.source_lost,
                ))
        });
        hasher.update(&(entries.len() as u64).to_le_bytes());
        for entry in entries {
            hasher.update(entry.guid.as_uuid().as_bytes());
            write_field(&mut hasher, entry.kind.as_str().as_bytes());
            write_field(&mut hasher, entry.locator.as_str().as_bytes());
            hasher.update(entry.base.as_bytes());
            hasher.update(&[u8::from(entry.source_lost)]);
        }
        Self {
            version: SOURCE_FAMILY_DIGEST_V1,
            bytes: *hasher.finalize().as_bytes(),
        }
    }

    /// The algorithm version carried by this digest.
    pub const fn version(&self) -> u16 {
        self.version
    }

    /// The raw digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.bytes
    }
}

impl fmt::Display for SourceFamilyDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_digest_text(f, SOURCE_FAMILY_DIGEST_DOMAIN, self.version, &self.bytes)
    }
}

impl Serialize for SourceFamilyDigest {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for SourceFamilyDigest {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(D::Error::custom)
    }
}

impl FromStr for SourceFamilyDigest {
    type Err = DigestParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (version, bytes) = parse_digest_text(text, SOURCE_FAMILY_DIGEST_DOMAIN)?;
        Ok(Self { version, bytes })
    }
}

/// A digest string was not written by a known algorithm.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum DigestParseError {
    /// The text does not consist of `<domain>.<version>:<hex>`.
    #[error("a digest is `<domain>.v<N>:<hex>`, not {0:?}")]
    Shape(String),
    /// A digest for a different kind of value (entry vs source family).
    #[error("digest domain {found:?} does not match the expected {expected:?}")]
    WrongDomain {
        /// Domain text found in the string.
        found: String,
        /// Domain this parser expects.
        expected: String,
    },
    /// The algorithm version is not a positive integer.
    #[error("digest algorithm version {0:?} is not a number")]
    BadVersion(String),
    /// The digest body is not exactly 32 bytes of lowercase hex.
    #[error("a digest body is 64 lowercase hex characters, not {0:?}")]
    BadHex(String),
}

fn write_field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn kind_key(kind: AssetKind) -> &'static str {
    kind.as_str()
}

fn write_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8; 32]) -> fmt::Result {
    for byte in bytes {
        write!(f, "{byte:02x}")?;
    }
    Ok(())
}

fn write_digest_text(
    f: &mut fmt::Formatter<'_>,
    domain: &str,
    version: u16,
    bytes: &[u8; 32],
) -> fmt::Result {
    write!(f, "{domain}.v{version}:")?;
    write_hex(f, bytes)
}

fn parse_digest_text(text: &str, expected: &str) -> Result<(u16, [u8; 32]), DigestParseError> {
    let (left, hex) = text
        .rsplit_once(':')
        .ok_or_else(|| DigestParseError::Shape(text.to_owned()))?;
    let (domain, version) = left
        .rsplit_once('.')
        .ok_or_else(|| DigestParseError::Shape(text.to_owned()))?;
    if domain != expected {
        return Err(DigestParseError::WrongDomain {
            found: domain.to_owned(),
            expected: expected.to_owned(),
        });
    }
    let version = version
        .strip_prefix('v')
        .ok_or_else(|| DigestParseError::BadVersion(version.to_owned()))?
        .parse::<u16>()
        .map_err(|_| DigestParseError::BadVersion(version.to_owned()))?;
    let bytes = decode_hex(hex, 32)?;
    Ok((version, bytes))
}

fn decode_hex(text: &str, expected_bytes: usize) -> Result<[u8; 32], DigestParseError> {
    if expected_bytes != 32
        || text.len() != 64
        || !text.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(DigestParseError::BadHex(text.to_owned()));
    }
    let mut bytes = [0u8; 32];
    for (index, slot) in bytes.iter_mut().enumerate() {
        let pair = &text[index * 2..index * 2 + 2];
        *slot =
            u8::from_str_radix(pair, 16).map_err(|_| DigestParseError::BadHex(text.to_owned()))?;
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_asset::import::AssetGuid;
    use kairos_asset::import::{Fingerprint, ImportEntry, SourceLocator};

    fn asset_type(name: &str) -> AssetTypeId {
        AssetTypeId::new(name)
    }

    #[test]
    fn entry_digest_v1_golden() {
        // Frozen values: changing any byte of this preimage, its framing or the
        // domain string is a breaking change that needs a new digest version.
        let type_id = asset_type("material");
        let bytes_digest = ContentDigest::Bytes([7u8; 32]);
        let semantic_digest = ContentDigest::Semantic([7u8; 32]);
        let definition = b"Load(loader: \"material\", settings: ())";

        let bytes = EntryDigest::v1(&type_id, bytes_digest, definition);
        let semantic = EntryDigest::v1(&type_id, semantic_digest, definition);

        assert_eq!(
            bytes.to_string(),
            "kairos.entry-digest.v1:362fd6758c975122ce734e79a1cc2b022a9c9bb313bfdaf3d478ae1e85c175b3"
        );
        assert_eq!(
            semantic.to_string(),
            "kairos.entry-digest.v1:e0481e7bd8d1de2d92ac49e08bb82bdc264a4fa985129ed2494865a2f7299363"
        );
        assert_ne!(
            bytes, semantic,
            "the content kind tag is part of the digest"
        );
        assert_eq!(bytes.version(), ENTRY_DIGEST_V1);
    }

    #[test]
    fn entry_digest_changes_with_type_content_and_definition() {
        let definition = b"def";
        let base = EntryDigest::v1(
            &asset_type("material"),
            ContentDigest::Bytes([1; 32]),
            definition,
        );
        let other_type = EntryDigest::v1(
            &asset_type("texture"),
            ContentDigest::Bytes([1; 32]),
            definition,
        );
        let other_content = EntryDigest::v1(
            &asset_type("material"),
            ContentDigest::Bytes([2; 32]),
            definition,
        );
        let other_definition = EntryDigest::v1(
            &asset_type("material"),
            ContentDigest::Bytes([1; 32]),
            b"def2",
        );

        assert_ne!(base, other_type);
        assert_ne!(base, other_content);
        assert_ne!(base, other_definition);
        assert_eq!(
            base,
            EntryDigest::v1(
                &asset_type("material"),
                ContentDigest::Bytes([1; 32]),
                definition
            )
        );
    }

    #[test]
    fn entry_digest_round_trips_its_versioned_text() {
        let digest = EntryDigest::v1(
            &asset_type("texture"),
            ContentDigest::Semantic([9; 32]),
            b"definition",
        );
        let text = digest.to_string();
        assert_eq!(text.parse::<EntryDigest>().unwrap(), digest);
        let ron = ron::to_string(&digest).unwrap();
        let back: EntryDigest = ron::from_str(&ron).unwrap();
        assert_eq!(back, digest);
    }

    #[test]
    fn digest_versions_are_not_silently_compared_as_other_kinds() {
        let text = "kairos.entry-digest.v2:".to_owned() + &"ab".repeat(32);
        let parsed: EntryDigest = text.parse().unwrap();
        assert_eq!(parsed.version(), 2);
        // A v1 digest never deserializes from a v2 string with the v1 value.
        assert_ne!(parsed.version(), ENTRY_DIGEST_V1);
        assert!(matches!(
            "kairos.source-family-digest.v1:"
                .to_owned()
                .as_str()
                .parse::<EntryDigest>(),
            Err(DigestParseError::WrongDomain { .. })
        ));
        assert!(matches!(
            "kairos.entry-digest.v1:abc".parse::<EntryDigest>(),
            Err(DigestParseError::BadHex(_))
        ));
    }

    fn record() -> ImportRecord {
        let guid = AssetGuid::from_uuid(uuid::Uuid::from_u128(0x1111));
        let mut record = ImportRecord::new(Fingerprint::new(b"source-value"));
        record.entries.push(ImportEntry {
            guid,
            kind: AssetKind::Mesh,
            name: "Lantern".to_owned(),
            locator: SourceLocator::new("mesh/0"),
            base: Fingerprint::new(b"mesh-value"),
            source_lost: false,
        });
        record
    }

    #[test]
    fn source_family_digest_covers_shape_but_not_display_name() {
        let source = FileDigest::from_bytes(b"glb bytes");
        let original = record();
        let digest = SourceFamilyDigest::v1(&source, &original);
        let mut renamed = original.clone();
        renamed.entries[0].name = "Renamed Lantern".to_owned();
        assert_eq!(SourceFamilyDigest::v1(&source, &renamed), digest);

        let mut changed_base = original.clone();
        changed_base.entries[0].base = Fingerprint::new(b"changed");
        assert_ne!(SourceFamilyDigest::v1(&source, &changed_base), digest);
        assert_ne!(
            SourceFamilyDigest::v1(&FileDigest::from_bytes(b"other"), &original),
            digest
        );
    }

    #[test]
    fn source_family_digest_is_order_independent() {
        let source = FileDigest::from_bytes(b"glb bytes");
        let original = record();
        let reversed = ImportRecord {
            source_fingerprint: original.source_fingerprint,
            entries: original.entries.clone().into_iter().rev().collect(),
        };
        assert_eq!(
            SourceFamilyDigest::v1(&source, &original),
            SourceFamilyDigest::v1(&source, &reversed)
        );
    }
}
