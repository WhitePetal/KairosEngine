//! Tests for the loader face: [`AssetLoader`], [`LoadContext`], dependencies,
//! labeled sub-assets, and load state.

use std::{path::Path, sync::Arc};

use futures_lite::future::block_on;
use kairos_tasks::ConditionalSendFuture;
use serde::{Deserialize, Serialize};

use crate::io::{Reader, VecReader};
use crate::path::AssetPath;
use crate::{
    AssetLoadError, AssetLoader, AssetServer, DependencyLoadState, ErasedAssetLoader,
    ErasedLoadedAsset, Handle, LoadContext, LoadDirectError, LoadState, LoadedAsset,
    LoadedUntypedAsset, RecursiveDependencyLoadState, UntypedAssetId, VisitAssetDependencies,
};

/// An asset whose value is the bytes it was loaded from.
#[derive(Debug, PartialEq, Eq)]
struct ByteAsset(Vec<u8>);

#[kairos_file_family::file_family(internal)]
impl crate::Asset for ByteAsset {}
impl VisitAssetDependencies for ByteAsset {}

/// A different asset type, used to prove labeled assets may differ from the
/// root.
#[derive(Debug, PartialEq, Eq)]
struct OtherAsset(u32);

#[kairos_file_family::file_family(internal)]
impl crate::Asset for OtherAsset {}
impl VisitAssetDependencies for OtherAsset {}

/// A value that embeds a dependency its loader never declared.
struct EmbeddingAsset {
    inner: Handle<ByteAsset>,
}

#[kairos_file_family::file_family(internal)]
impl crate::Asset for EmbeddingAsset {}
impl VisitAssetDependencies for EmbeddingAsset {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        self.inner.visit_dependencies(visit);
    }
}

/// A loader that returns the reader's bytes.
struct ByteLoader;

impl AssetLoader for ByteLoader {
    type Asset = ByteAsset;
    type Settings = ();
    type Error = std::io::Error;

    fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        _load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<ByteAsset, std::io::Error>> {
        async move {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            Ok(ByteAsset(bytes))
        }
    }

    fn extensions(&self) -> &[&str] {
        &["bytes"]
    }
}

/// A loader that declares a dependency through its context before returning.
struct DeclaringLoader;

impl AssetLoader for DeclaringLoader {
    type Asset = ByteAsset;
    type Settings = ();
    type Error = std::io::Error;

    fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<ByteAsset, std::io::Error>> {
        let _dependency: Handle<ByteAsset> = load_context.load(AssetPath::parse("dep.bytes"));
        async move {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            Ok(ByteAsset(bytes))
        }
    }
}

fn server() -> AssetServer {
    let server = AssetServer::new();
    let mut infos = server.write_infos();
    infos.register_handle_provider::<ByteAsset>();
    infos.register_handle_provider::<OtherAsset>();
    drop(infos);
    server
}

fn context<'a>(server: &'a AssetServer, path: &'static str) -> LoadContext<'a> {
    LoadContext::new(server, AssetPath::parse(path), true, false)
}

fn load_bytes(
    loader: &dyn ErasedAssetLoader,
    server: &AssetServer,
    bytes: &[u8],
) -> ErasedLoadedAsset {
    let mut reader = VecReader::new(bytes.to_vec());
    let settings = ();
    let context = context(server, "asset.bytes");
    block_on(loader.load(&mut reader, &settings, context)).expect("the load succeeds")
}

#[test]
fn loader_produces_its_asset() {
    let server = server();
    let loaded = load_bytes(&ByteLoader, &server, b"hello");
    assert_eq!(
        loaded.take::<ByteAsset>(),
        Some(ByteAsset(b"hello".to_vec()))
    );
}

#[test]
fn loader_extensions_and_erased_type_metadata() {
    let loader = ByteLoader;
    let erased: &dyn ErasedAssetLoader = &loader;
    assert_eq!(erased.extensions(), &["bytes"]);
    assert_eq!(erased.type_name(), core::any::type_name::<ByteLoader>());
    assert_eq!(erased.type_id(), core::any::TypeId::of::<ByteLoader>());
    assert_eq!(
        erased.asset_type_name(),
        core::any::type_name::<ByteAsset>()
    );
    assert_eq!(erased.asset_type_id(), core::any::TypeId::of::<ByteAsset>());
}

#[test]
fn declared_dependency_is_recorded() {
    let server = server();
    let loaded = load_bytes(&DeclaringLoader, &server, b"body");

    // Asking for the same path/type again resolves to the same handle.
    let declared: Handle<ByteAsset> =
        server.get_or_create_path_handle(AssetPath::parse("dep.bytes"));
    assert_eq!(loaded.dependencies.len(), 1);
    assert!(loaded.dependencies.contains(&declared.id().untyped()));
}

#[test]
fn finish_fills_in_embedded_but_undeclared_dependencies() {
    let server = server();
    let embedded: Handle<ByteAsset> =
        server.get_or_create_path_handle(AssetPath::parse("embedded.bytes"));

    // The loader never called `load`; the handle is only embedded in the value.
    let loaded = context(&server, "root.bytes").finish(EmbeddingAsset {
        inner: embedded.clone(),
    });

    assert_eq!(loaded.dependencies.len(), 1);
    assert!(loaded.dependencies.contains(&embedded.id().untyped()));
}

#[test]
fn finish_merges_declared_and_embedded_dependencies() {
    let server = server();
    let embedded: Handle<ByteAsset> =
        server.get_or_create_path_handle(AssetPath::parse("embedded.bytes"));

    let mut context = context(&server, "root.bytes");
    let declared: Handle<ByteAsset> = context.load(AssetPath::parse("declared.bytes"));
    let loaded = context.finish(EmbeddingAsset {
        inner: embedded.clone(),
    });

    assert_eq!(loaded.dependencies.len(), 2);
    assert!(loaded.dependencies.contains(&declared.id().untyped()));
    assert!(loaded.dependencies.contains(&embedded.id().untyped()));
}

#[test]
fn labeled_assets_get_independent_path_handles() {
    let server = server();
    let mut context = context(&server, "root.bytes");

    let sub = context.add_labeled_asset("sub", OtherAsset(7));

    // The same label always resolves to the same handle.
    let sub_again: Handle<OtherAsset> = context.get_label_handle("sub");
    assert_eq!(sub.id(), sub_again.id());
    assert!(context.has_labeled_asset("sub"));

    // A labeled asset of a different type is a distinct handle.
    let sub_bytes: Handle<ByteAsset> = context.get_label_handle("sub");
    assert_ne!(sub_bytes.id().untyped(), sub.id().untyped());

    let loaded = context.finish(ByteAsset(vec![1]));

    // The labeled asset hangs off the root path as `root.bytes#sub`.
    let info_guard = server.read_infos();
    let info = info_guard.get(sub.id().untyped()).expect("labeled info");
    let path = info.path.as_ref().expect("labeled path");
    assert_eq!(path.path(), Path::new("root.bytes"));
    assert_eq!(path.label(), Some("sub"));
    drop(info_guard);

    // The labeled assets are reachable from the loaded asset by label and id.
    assert_eq!(loaded.iter_labels().collect::<Vec<_>>(), vec!["sub"]);
    assert_eq!(
        loaded
            .get_labeled("sub")
            .and_then(|a| a.get::<OtherAsset>()),
        Some(&OtherAsset(7))
    );
    assert_eq!(
        loaded
            .get_labeled_by_id(sub.id())
            .and_then(|a| a.get::<OtherAsset>()),
        Some(&OtherAsset(7))
    );

    // `get_label_handle` records the label as a dependency of the root.
    assert!(loaded.dependencies.contains(&sub.id().untyped()));
}

#[test]
fn each_label_is_independent() {
    let server = server();
    let mut context = context(&server, "root.bytes");

    let a = context.add_labeled_asset("a", OtherAsset(1));
    let b = context.add_labeled_asset("b", OtherAsset(2));
    assert_ne!(a.id(), b.id());

    let loaded = context.finish(ByteAsset(vec![]));
    let mut labels: Vec<_> = loaded.iter_labels().collect();
    labels.sort_unstable();
    assert_eq!(labels, vec!["a", "b"]);
}

#[test]
fn load_state_tracks_the_three_states_and_failure() {
    let server = server();
    let handle: Handle<ByteAsset> = server.get_or_create_path_handle(AssetPath::parse("a.bytes"));
    let id = handle.id().untyped();

    assert!(matches!(
        server.read_infos().load_state(id),
        Some(LoadState::NotLoaded)
    ));
    assert!(!server.read_infos().is_loaded(id));

    server.write_infos().set_load_state(id, LoadState::Loading);
    assert!(server.read_infos().load_state(id).unwrap().is_loading());

    server.write_infos().set_load_state(id, LoadState::Loaded);
    assert!(server.read_infos().is_loaded(id));
    // The dependency states are still `NotLoaded`.
    assert!(!server.read_infos().is_loaded_with_dependencies(id));

    server.write_infos().set_load_state(
        id,
        LoadState::Failed(Arc::new(AssetLoadError::AssetMetaReadError)),
    );
    let state = server.read_infos().load_state(id).unwrap();
    assert!(state.is_failed());
    assert!(!state.is_loaded());
    assert!(!server.read_infos().is_loaded(id));
    assert!(!server.read_infos().is_loaded_with_dependencies(id));
}

#[test]
fn dependency_load_states_report_themselves() {
    assert!(DependencyLoadState::Loading.is_loading());
    assert!(DependencyLoadState::Loaded.is_loaded());
    assert!(!DependencyLoadState::NotLoaded.is_loaded());
    assert!(DependencyLoadState::Failed(Arc::new(AssetLoadError::AssetMetaReadError)).is_failed());

    assert!(RecursiveDependencyLoadState::Loading.is_loading());
    assert!(RecursiveDependencyLoadState::Loaded.is_loaded());
    assert!(
        RecursiveDependencyLoadState::Failed(Arc::new(AssetLoadError::AssetMetaReadError))
            .is_failed()
    );
}

#[test]
fn same_path_reuses_a_handle_per_asset_type() {
    let server = server();

    let a: Handle<ByteAsset> = server.get_or_create_path_handle(AssetPath::parse("a.bytes"));
    let b: Handle<ByteAsset> = server.get_or_create_path_handle(AssetPath::parse("a.bytes"));
    assert_eq!(a.id(), b.id());

    let other: Handle<OtherAsset> = server.get_or_create_path_handle(AssetPath::parse("a.bytes"));
    assert_ne!(a.id().untyped(), other.id().untyped());

    assert_eq!(
        server
            .read_infos()
            .get_handles_untyped(&AssetPath::parse("a.bytes"))
            .len(),
        2
    );
}

#[test]
fn erased_loaded_asset_round_trips_its_type() {
    let loaded: ErasedLoadedAsset = LoadedAsset::new_with_dependencies(ByteAsset(vec![3])).into();

    assert_eq!(loaded.asset_type_id(), core::any::TypeId::of::<ByteAsset>());
    assert_eq!(
        loaded.asset_type_name(),
        core::any::type_name::<ByteAsset>()
    );
    assert_eq!(loaded.get::<OtherAsset>(), None);
    assert_eq!(loaded.get::<ByteAsset>(), Some(&ByteAsset(vec![3])));

    // A failed downcast hands the value back unchanged.
    let loaded = match loaded.downcast::<OtherAsset>() {
        Ok(_) => panic!("downcasting to the wrong type should fail"),
        Err(loaded) => loaded,
    };

    let loaded = loaded.downcast::<ByteAsset>().expect("the right type");
    assert_eq!(loaded.take(), ByteAsset(vec![3]));
}

#[test]
fn empty_path_returns_the_default_handle() {
    let server = server();
    let mut context = context(&server, "root.bytes");
    let handle: Handle<ByteAsset> = context.load(AssetPath::parse(""));
    assert!(handle.is_uuid());
    assert_eq!(handle.id(), crate::AssetId::default());
}

#[test]
fn direct_load_records_a_loader_dependency_without_a_handle_dependency() {
    let server = server();
    let loader = ByteLoader;
    let mut reader = VecReader::new(b"body".to_vec());
    let mut context = context(&server, "root.bytes");

    let loaded = block_on(context.load_direct_internal(
        AssetPath::parse("inner.bytes"),
        &(),
        &loader,
        &mut reader,
        None,
    ))
    .expect("the direct load succeeds");

    // The nested value is returned immediately.
    assert_eq!(
        loaded.get::<ByteAsset>(),
        Some(&ByteAsset(b"body".to_vec()))
    );

    // It is recorded as a loader dependency (a processed-info input) but adds no
    // handle dependency.
    let finished = context.finish(ByteAsset(vec![]));
    assert!(finished.dependencies.is_empty());
    assert_eq!(
        finished
            .loader_dependencies
            .get(&AssetPath::parse("inner.bytes")),
        Some(&[0u8; 32]),
        "without processed info the dependency records the zero hash"
    );
}

#[test]
fn async_queries_resolve_registered_loaders() {
    let server = server();
    server.register_loader(ByteLoader);

    let by_extension =
        block_on(server.get_asset_loader_with_extension("bytes")).expect("extension resolves");
    assert_eq!(
        by_extension.type_name(),
        core::any::type_name::<ByteLoader>()
    );

    let by_name =
        block_on(server.get_asset_loader_with_type_name(core::any::type_name::<ByteLoader>()))
            .expect("name resolves");
    assert_eq!(
        by_name.asset_type_id(),
        core::any::TypeId::of::<ByteAsset>()
    );

    let by_type_id =
        block_on(server.get_asset_loader_with_asset_type_id(core::any::TypeId::of::<ByteAsset>()))
            .expect("asset type id resolves");
    assert_eq!(by_type_id.extensions(), &["bytes"]);

    let by_type = block_on(server.get_asset_loader_with_asset_type::<ByteAsset>())
        .expect("asset type resolves");
    assert_eq!(by_type.extensions(), &["bytes"]);

    let by_path = block_on(server.get_path_asset_loader(AssetPath::parse("some.bytes")))
        .expect("path resolves");
    assert_eq!(by_path.extensions(), &["bytes"]);
}

#[test]
fn unknown_loaders_report_the_matching_error() {
    let server = server();

    match block_on(server.get_asset_loader_with_extension("nope")) {
        Ok(_) => panic!("an unknown extension should not resolve a loader"),
        Err(error) => assert_eq!(
            error.to_string(),
            "no `AssetLoader` found for the following extension: nope"
        ),
    }

    match block_on(server.get_asset_loader_with_type_name("nope")) {
        Ok(_) => panic!("an unknown loader name should not resolve a loader"),
        Err(error) => assert_eq!(error.type_name, "nope"),
    }

    match block_on(server.get_asset_loader_with_asset_type::<OtherAsset>()) {
        Ok(_) => panic!("an unregistered asset type should not resolve a loader"),
        Err(error) => assert_eq!(error.type_id, core::any::TypeId::of::<OtherAsset>()),
    }

    match block_on(server.get_path_asset_loader(AssetPath::parse("no_extension"))) {
        Ok(_) => panic!("a path with no extension should not resolve a loader"),
        Err(error) => assert_eq!(
            error.to_string(),
            "no `AssetLoader` found for file with no extension"
        ),
    }
}

#[test]
fn a_preregistered_loader_resolves_after_registration() {
    let server = server();

    // The placeholder covers `ByteLoader`'s name, type, and extension, so a load
    // of `*.bytes` would block here rather than fail; registering fills the slot.
    server.preregister_loader::<ByteLoader>(&["bytes"]);
    server.register_loader(ByteLoader);

    let loader = block_on(server.get_asset_loader_with_extension("bytes"))
        .expect("the preregistered loader resolves once registered");
    assert_eq!(loader.type_name(), core::any::type_name::<ByteLoader>());
}

#[test]
fn a_pending_query_blocks_until_the_loader_is_registered() {
    use std::sync::mpsc;
    use std::time::Duration;

    let server = server();
    server.preregister_loader::<ByteLoader>(&["bytes"]);

    // Query from another thread so the await is driven while the main thread
    // registers the loader underneath it.
    let (sender, receiver) = mpsc::channel();
    let query_server = server.clone();
    let query = std::thread::spawn(move || {
        let resolved = block_on(query_server.get_asset_loader_with_extension("bytes"))
            .map(|loader| loader.type_name());
        let _ = sender.send(resolved);
    });

    // Only the placeholder exists, so the query is still pending: nothing has
    // come back yet.
    assert!(
        receiver.recv_timeout(Duration::from_millis(100)).is_err(),
        "the query should block until the loader is registered"
    );

    server.register_loader(ByteLoader);

    let resolved = receiver
        .recv_timeout(Duration::from_secs(5))
        .expect("registering the loader wakes the pending query")
        .expect("the pending query resolves");
    assert_eq!(resolved, core::any::type_name::<ByteLoader>());

    query.join().expect("the query thread finishes");
}

/// A loader whose settings drive the produced value.
struct CountLoader;

#[derive(Default, Serialize, Deserialize)]
struct CountSettings {
    count: u32,
}

#[derive(Debug, PartialEq, Eq)]
struct CountAsset(u32);

#[kairos_file_family::file_family(internal)]
impl crate::Asset for CountAsset {}
impl VisitAssetDependencies for CountAsset {}

impl AssetLoader for CountLoader {
    type Asset = CountAsset;
    type Settings = CountSettings;
    type Error = std::io::Error;

    fn load(
        &self,
        _reader: &mut dyn Reader,
        settings: &CountSettings,
        _load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<CountAsset, std::io::Error>> {
        let count = settings.count;
        async move { Ok(CountAsset(count)) }
    }

    fn extensions(&self) -> &[&str] {
        &["count"]
    }
}

#[test]
fn builder_load_value_from_reader_returns_the_value() {
    let server = server();
    server.register_loader(ByteLoader);
    let mut reader = VecReader::new(b"body".to_vec());
    let mut context = context(&server, "root.bytes");

    let loaded = block_on(
        context
            .load_builder()
            .load_value_from_reader::<ByteAsset>(AssetPath::parse("inner.bytes"), &mut reader),
    )
    .expect("the immediate load succeeds");

    assert_eq!(loaded.get(), &ByteAsset(b"body".to_vec()));

    // The value is recorded as a loader dependency, never a handle dependency.
    let finished = context.finish(ByteAsset(vec![]));
    assert!(finished.dependencies.is_empty());
    assert!(
        finished
            .loader_dependencies
            .contains_key(&AssetPath::parse("inner.bytes")),
        "the direct load records a loader dependency"
    );
}

#[test]
fn builder_load_untyped_value_from_reader_resolves_the_loader_by_path() {
    let server = server();
    server.register_loader(ByteLoader);
    let mut reader = VecReader::new(b"body".to_vec());
    let mut context = context(&server, "root.bytes");

    let loaded = block_on(
        context
            .load_builder()
            .load_untyped_value_from_reader(AssetPath::parse("inner.bytes"), &mut reader),
    )
    .expect("the immediate load succeeds");

    assert_eq!(
        loaded.get::<ByteAsset>(),
        Some(&ByteAsset(b"body".to_vec()))
    );
}

#[test]
fn builder_load_value_rejects_empty_and_labeled_paths() {
    let server = server();
    server.register_loader(ByteLoader);
    let mut context = context(&server, "root.bytes");

    let error = block_on(
        context
            .load_builder()
            .load_value::<ByteAsset>(AssetPath::parse("")),
    )
    .err()
    .expect("an empty path is rejected");
    assert!(matches!(error, LoadDirectError::EmptyPath(_)));

    let error = block_on(
        context
            .load_builder()
            .load_value::<ByteAsset>(AssetPath::parse("inner.bytes#sub")),
    )
    .err()
    .expect("a labeled path is rejected");
    assert!(matches!(error, LoadDirectError::RequestedSubasset(_)));

    // The erased/untyped variants share the same guard.
    let error = block_on(
        context
            .load_builder()
            .load_untyped_value(AssetPath::parse("")),
    )
    .err()
    .expect("an empty path is rejected");
    assert!(matches!(error, LoadDirectError::EmptyPath(_)));
}

#[test]
fn builder_load_defers_and_records_a_handle_dependency() {
    let server = server();
    let mut context = context(&server, "root.bytes");

    let handle: Handle<ByteAsset> = context.load_builder().load(AssetPath::parse("dep.bytes"));

    let loaded = context.finish(ByteAsset(vec![]));
    assert_eq!(loaded.dependencies.len(), 1);
    assert!(loaded.dependencies.contains(&handle.id().untyped()));
    assert!(loaded.loader_dependencies.is_empty());
}

#[test]
fn builder_load_untyped_defers_and_records_a_handle_dependency() {
    let server = server();
    server
        .write_infos()
        .register_handle_provider::<LoadedUntypedAsset>();
    let mut context = context(&server, "root.bytes");

    let handle: Handle<LoadedUntypedAsset> = context
        .load_builder()
        .load_untyped(AssetPath::parse("thing.bytes"));

    let loaded = context.finish(ByteAsset(vec![]));
    assert!(loaded.dependencies.contains(&handle.id().untyped()));
}

#[test]
fn builder_with_settings_overrides_the_loader_settings() {
    let server = server();
    server.register_loader(CountLoader);
    server
        .write_infos()
        .register_handle_provider::<CountAsset>();
    let mut reader = VecReader::new(Vec::new());
    let mut context = context(&server, "root.bytes");

    let loaded = block_on(
        context
            .load_builder()
            .with_settings::<CountSettings>(|settings| settings.count = 7)
            .load_value_from_reader::<CountAsset>(AssetPath::parse("inner.count"), &mut reader),
    )
    .expect("the immediate load succeeds");

    assert_eq!(loaded.get(), &CountAsset(7));
}
