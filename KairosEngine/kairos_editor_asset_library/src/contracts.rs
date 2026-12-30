//! The editor-side contract a library-safe `AssetTypeId` registers.
//!
//! A type's library safety comes from an explicit declaration, never from its
//! suffix or from trying to load it. For a type the editor knows, an
//! [`AssetTypeContract`] answers three offline questions from the bytes of the
//! asset file and its `.meta` sidecar:
//!
//! * which durable `AssetRef` edges (and their expected types) its canonical
//!   value names — [`AssetTypeContract::dependencies`];
//! * what the canonical **definition** bytes of the parsed loader/processor
//!   action are — [`AssetTypeContract::definition`]. They feed EntryDigest v1.
//!   Raw `.meta` text is not a definition: comments, whitespace and field
//!   order must not change the digest;
//! * optionally, a **semantic** content fingerprint of the canonical value.
//!   `None` falls back to the exact file bytes (the honest default for types
//!   without a stable value fingerprint).
//!
//! A type that is not registered is `not_library_safe`: its entry is still
//! visible in a snapshot, but it can never be imported or published. A
//! dependency kind this build does not know decodes to
//! [`DependencySpec::Unsupported`] and blocks the entry the same way — it is
//! never silently dropped.
//!
//! The interface is deliberately data-shaped around kinds: future provider or
//! script edges become new [`DependencySpec`] variants without changing the
//! snapshot or planner shapes.

use std::collections::BTreeMap;
use std::sync::Arc;

use kairos_asset::import::AssetGuid;
use kairos_asset::project::AssetTypeId;
use serde::{Deserialize, Serialize};

/// One declared dependency edge of a library entry.
///
/// v1 knows only hard asset references: an `AssetRef` plus the type it expects
/// to find at the other end. Future kinds (for example a script provider) add
/// variants here and in the planner's match; the snapshot already stores the
/// edge in this typed form.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DependencySpec {
    /// A hard `AssetRef` edge. The closure must include `guid`, and the entry
    /// it resolves to must have `expected_type`.
    Asset {
        /// The referenced project asset identity.
        guid: AssetGuid,
        /// The type the referencing asset expects at the other end.
        expected_type: AssetTypeId,
    },
    /// A dependency kind written by a newer producer than this reader knows.
    ///
    /// It decodes instead of failing the whole index so the rest of a large
    /// library stays browsable; the entry that carries it is marked
    /// not-importable and gets a diagnostic. It must never be treated as "no
    /// dependency".
    #[serde(other)]
    Unsupported,
}

/// A type contract could not read the asset or its meta sidecar.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct ContractError(pub String);

impl ContractError {
    /// Builds a contract error from display text.
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// The editor-side declaration for one library-safe asset type.
///
/// Implementations are pure (bytes in, bytes/edges out) and registered in an
/// [`AssetTypeRegistry`]. They parse the type's own canonical value and its
/// loader/processor settings; they never load the asset or touch the world.
pub trait AssetTypeContract: Send + Sync {
    /// The stable type this declaration is for.
    fn asset_type(&self) -> &AssetTypeId;

    /// Canonical bytes of the **parsed** loader/processor action (name +
    /// settings) from the `.meta` sidecar. The EntryDigest v1 definition
    /// section is these bytes.
    fn definition(&self, meta_bytes: &[u8]) -> Result<Vec<u8>, ContractError>;

    /// The loader/processor action kind named by the `.meta` (for example
    /// `Load(loader: "...")`), independent of its settings.
    ///
    /// Update planning compares this kind separately from the settings-bearing
    /// definition digest: a changed loader kind is a structural change and is
    /// never applied as an in-place content update. The default implementation
    /// cannot tell the kind, so callers treat it as "unchanged/unknown".
    fn loader_kind(&self, _meta_bytes: &[u8]) -> Result<Option<String>, ContractError> {
        Ok(None)
    }

    /// Can a reference-only scan skip reading the asset value? Unknown
    /// contracts conservatively receive the complete value.
    fn needs_dependency_value(&self) -> bool {
        true
    }

    /// Hard edges named by the canonical asset value. `meta_bytes` is supplied
    /// for declarations whose edges depend on sidecar facts too; the v1 asset
    /// edge contract only reads `value_bytes`.
    fn dependencies(
        &self,
        value_bytes: &[u8],
        meta_bytes: &[u8],
    ) -> Result<Vec<DependencySpec>, ContractError>;

    /// A semantic fingerprint of the canonical value, or `None` (the default)
    /// to use the exact file-bytes digest.
    fn semantic_content_digest(
        &self,
        _value_bytes: &[u8],
    ) -> Result<Option<[u8; 32]>, ContractError> {
        Ok(None)
    }
}

/// The set of asset types this editor can include in a library closure.
///
/// Registration is explicit and keyed by the stable `AssetTypeId`; the set is
/// open (it is not a hard-coded enum), so a new asset type joins the same
/// snapshot/plan/publish path by registering its contract.
#[derive(Clone, Default)]
pub struct AssetTypeRegistry {
    by_type: BTreeMap<AssetTypeId, Arc<dyn AssetTypeContract>>,
}

impl AssetTypeRegistry {
    /// An empty registry: every type is `not_library_safe`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers (or replaces) one type's contract.
    pub fn register(&mut self, contract: impl AssetTypeContract + 'static) {
        let asset_type = contract.asset_type().clone();
        self.by_type.insert(asset_type, Arc::new(contract));
    }

    /// The contract for `asset_type`, if this editor declares one.
    pub fn get(&self, asset_type: &AssetTypeId) -> Option<&Arc<dyn AssetTypeContract>> {
        self.by_type.get(asset_type)
    }

    /// Whether a type is declared library-safe.
    pub fn contains(&self, asset_type: &AssetTypeId) -> bool {
        self.by_type.contains_key(asset_type)
    }

    /// All registered type ids, in stable order.
    pub fn asset_types(&self) -> impl Iterator<Item = &AssetTypeId> {
        self.by_type.keys()
    }
}

impl std::fmt::Debug for AssetTypeRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AssetTypeRegistry")
            .field("asset_types", &self.by_type.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_asset::import::AssetGuid;
    use uuid::Uuid;

    #[test]
    fn dependency_spec_asset_kind_round_trips_through_ron() {
        let spec = DependencySpec::Asset {
            guid: AssetGuid::from_uuid(Uuid::from_u128(0x1234)),
            expected_type: AssetTypeId::new("shader"),
        };
        let text = ron::to_string(&spec).unwrap();
        assert_eq!(ron::from_str::<DependencySpec>(&text).unwrap(), spec);
        assert!(text.contains("kind"), "{text}");
        assert!(text.contains("asset"), "{text}");
    }

    #[test]
    fn unknown_dependency_kind_fails_closed_instead_of_being_dropped() {
        // Hand-written in this crate's forward-compatible wire shape (an
        // internally tagged enum). A newer producer may write a "script" edge.
        let text = r#"(kind: "script", module: "some-id", version: 3)"#;
        let spec: DependencySpec =
            ron::from_str(text).expect("unknown kind decodes as Unsupported");
        assert_eq!(spec, DependencySpec::Unsupported);
    }

    struct Fake {
        asset_type: AssetTypeId,
    }

    impl AssetTypeContract for Fake {
        fn asset_type(&self) -> &AssetTypeId {
            &self.asset_type
        }
        fn definition(&self, meta: &[u8]) -> Result<Vec<u8>, ContractError> {
            Ok(meta.to_vec())
        }
        fn dependencies(
            &self,
            _value: &[u8],
            _meta: &[u8],
        ) -> Result<Vec<DependencySpec>, ContractError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn registry_is_keyed_by_asset_type_and_open() {
        let mut registry = AssetTypeRegistry::new();
        assert!(registry.get(&AssetTypeId::new("material")).is_none());
        registry.register(Fake {
            asset_type: AssetTypeId::new("material"),
        });
        assert!(registry.contains(&AssetTypeId::new("material")));
        assert_eq!(
            registry
                .asset_types()
                .map(AssetTypeId::as_str)
                .collect::<Vec<_>>(),
            vec!["material"]
        );
    }
}
