//! The per-asset information the server tracks: path-addressed handles, the
//! handle providers that allocate them, each asset's load state, and the
//! dependency bookkeeping that lets a load wait for the assets it needs.
//!
//! An asset's load state lives here rather than as a world component: the store
//! ([`Assets<A>`](crate::Assets)) owns the values, the server owns what is
//! known about loads. This mirrors `bevy_asset`'s `server/info.rs`, with the
//! asset identity represented by [`UntypedAssetId`] instead of a dedicated
//! erased-index type.

use core::any::TypeId;
use core::task::Waker;
use std::sync::{Arc, Weak};

use hashbrown::hash_map::Entry;
use kairos_collections::{FixedHashMap as HashMap, FixedHashSet as HashSet};
use kairos_ecs::world::World;
use kairos_tasks::Task;

use crate::asset::Asset;
use crate::handle::{AssetHandleProvider, Handle, SlotOwner, StrongHandle, UntypedHandle};
use crate::id::UntypedAssetId;
use crate::index::AssetIndexAllocator;
use crate::loader::ErasedLoadedAsset;
use crate::meta::{AssetHash, MetaTransform};
use crate::path::AssetPath;

use super::{AssetLoadError, LoadRequestId, PathRebaseError};

/// What the server knows about one asset.
#[derive(Debug)]
pub(crate) struct AssetInfo {
    /// A non-owning reference to the asset's current strong handle, used to tell
    /// whether any live handle still wants the asset.
    pub(crate) weak_handle: Weak<StrongHandle>,
    /// The path the asset was requested from, if it was loaded by path rather
    /// than added directly.
    pub(crate) path: Option<AssetPath<'static>>,
    /// How far the asset's own load has got.
    pub(crate) load_state: LoadState,
    /// How far its direct dependencies' loads have got.
    pub(crate) dep_load_state: DependencyLoadState,
    /// How far its recursive dependencies' loads have got.
    pub(crate) rec_dep_load_state: RecursiveDependencyLoadState,
    /// The newest load request this asset has started, used to reject a
    /// request, or the result of a request, that a later one has superseded.
    latest_request: Option<LoadRequestId>,
    /// Direct dependencies whose own load is not finished yet.
    loading_dependencies: HashSet<UntypedAssetId>,
    /// Recursive dependencies whose load is not finished yet.
    loading_rec_dependencies: HashSet<UntypedAssetId>,
    /// Recursive dependencies that failed to load.
    failed_rec_dependencies: HashSet<UntypedAssetId>,
    /// Assets waiting for this asset's own load to finish.
    dependents_waiting_on_load: HashSet<UntypedAssetId>,
    /// Assets waiting for this asset's recursive dependencies to finish.
    dependents_waiting_on_recursive_dep_load: HashSet<UntypedAssetId>,
    /// The paths whose values the loader read while loading this asset, recorded
    /// as processing inputs rather than as loaded-handle edges. Only populated
    /// when watching for changes, to save memory.
    loader_dependencies: HashMap<AssetPath<'static>, AssetHash>,
    /// Tasks waiting for this asset's load to settle, woken when it does.
    pub(crate) waiting_tasks: Vec<Waker>,
}

impl AssetInfo {
    fn new(weak_handle: Weak<StrongHandle>, path: Option<AssetPath<'static>>) -> Self {
        Self {
            weak_handle,
            path,
            latest_request: None,
            load_state: LoadState::NotLoaded,
            dep_load_state: DependencyLoadState::NotLoaded,
            rec_dep_load_state: RecursiveDependencyLoadState::NotLoaded,
            loading_dependencies: HashSet::default(),
            loading_rec_dependencies: HashSet::default(),
            failed_rec_dependencies: HashSet::default(),
            dependents_waiting_on_load: HashSet::default(),
            dependents_waiting_on_recursive_dep_load: HashSet::default(),
            loader_dependencies: HashMap::default(),
            waiting_tasks: Vec::new(),
        }
    }

    /// Starting a load reserves its result and changes its state together.
    /// A delayed untyped lookup may find a newer request already in flight.
    fn begin_load(&mut self, mode: HandleLoadingMode) -> bool {
        let request = match mode {
            HandleLoadingMode::NotLoading => return false,
            HandleLoadingMode::Request(_)
                if matches!(self.load_state, LoadState::Loading | LoadState::Loaded) =>
            {
                return false;
            }
            HandleLoadingMode::Request(request) | HandleLoadingMode::Reload(request) => request,
        };
        if !self.record_request(request) {
            return false;
        }
        // Keep an accepted value usable throughout a reload.
        if self.load_state.is_loaded() {
            return true;
        }
        self.load_state = LoadState::Loading;
        self.dep_load_state = DependencyLoadState::Loading;
        self.rec_dep_load_state = RecursiveDependencyLoadState::Loading;
        true
    }

    fn record_request(&mut self, request: LoadRequestId) -> bool {
        if self.latest_request.is_some_and(|latest| latest > request) {
            return false;
        }
        self.latest_request = Some(request);
        true
    }

    /// Wakes every task parked on this asset, clearing the list.
    ///
    /// Called once an asset's load has settled — successfully or not — or when
    /// a failure reaches it through its dependency tree, so a
    /// `wait_for_asset*` caller can observe the new state.
    pub(crate) fn wake_waiting_tasks(&mut self) {
        for waker in self.waiting_tasks.drain(..) {
            waker.wake();
        }
    }
}

/// Writes a typed load-failure event for an asset of one type, carrying the
/// path that was attempted and the error that failed it.
///
/// A `fn` pointer rather than a closure: it is stored per asset type and must be
/// callable without a captured environment.
pub(crate) type FailedEventSender =
    fn(&mut World, UntypedAssetId, AssetPath<'static>, AssetLoadError);

/// The server's per-asset bookkeeping: path-addressed handles, the handle
/// providers that allocate them, and the load state of every known asset.
///
/// This is an internal type; callers reach it through
/// [`AssetServer`](super::AssetServer) or its public state accessors.
#[derive(Default)]
pub(crate) struct AssetInfos {
    /// Which id each `(path, asset type)` pair resolves to, so repeated
    /// requests for the same address reuse one handle.
    path_to_index: HashMap<AssetPath<'static>, HashMap<TypeId, UntypedAssetId>>,
    /// Every known asset's information, keyed by id.
    infos: HashMap<UntypedAssetId, AssetInfo>,
    /// Reopening a server handle transfers one reservation to a new Arc.
    /// Superseded drops belong to that reservation, even when a discarded
    /// load has already removed the path and its AssetInfo.
    superseded_drops: HashMap<UntypedAssetId, usize>,
    /// The handle provider for each asset type. A type must have a provider
    /// before any handle for it can be allocated.
    pub(crate) handle_providers: HashMap<TypeId, AssetHandleProvider>,
    /// Whether to track data needed for hot-reloading. Set once at startup.
    pub(crate) watching_for_changes: bool,
    /// Reverse index of [`AssetInfo::loader_dependencies`]: for each path read
    /// while loading, the asset paths that depend on it. Only maintained when
    /// watching for changes.
    pub(crate) loader_dependents: HashMap<AssetPath<'static>, HashSet<AssetPath<'static>>>,
    /// For each base asset path, the labels of its labeled sub-assets that are
    /// still alive. Only maintained when watching for changes.
    pub(crate) living_labeled_assets: HashMap<AssetPath<'static>, HashSet<Box<str>>>,
    /// Writes a typed [`AssetEvent::LoadedWithDependencies`] for an asset of
    /// each registered type.
    pub(crate) dependency_loaded_event_sender: HashMap<TypeId, fn(&mut World, UntypedAssetId)>,
    /// Writes a typed [`AssetLoadFailedEvent`] for an asset of each registered
    /// type.
    pub(crate) dependency_failed_event_sender: HashMap<TypeId, FailedEventSender>,
    /// The in-flight load tasks, kept alive so they are not cancelled.
    pub(crate) pending_tasks: HashMap<UntypedAssetId, Task<()>>,
}

impl core::fmt::Debug for AssetInfos {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AssetInfos")
            .field("path_to_index", &self.path_to_index)
            .field("infos", &self.infos)
            .finish_non_exhaustive()
    }
}

impl AssetInfos {
    /// Re-points every path-addressed entry whose base is `old` to the same
    /// relative address below `new`. See [`super::AssetServer::rebase_path`].
    pub(crate) fn rebase_path(
        &mut self,
        old: &AssetPath<'static>,
        new: &AssetPath<'static>,
    ) -> Result<(), PathRebaseError> {
        let moved_keys: Vec<AssetPath<'static>> = self
            .path_to_index
            .keys()
            .filter(|path| path.without_label() == *old)
            .cloned()
            .collect();
        if moved_keys.is_empty() {
            return Err(PathRebaseError::SourceNotFound(old.clone_owned()));
        }
        if moved_keys.iter().any(|path| path.without_label() == *new) {
            return Err(PathRebaseError::TargetInUse(new.clone_owned()));
        }

        let mut planned = Vec::with_capacity(moved_keys.len());
        for key in &moved_keys {
            let mut target = new.clone_owned();
            if let Some(label) = key.label() {
                target = target.with_label(label.to_owned());
            }
            if self.path_to_index.contains_key(&target) {
                return Err(PathRebaseError::TargetInUse(target));
            }
            let ids: Vec<_> = self.path_to_index[key].values().copied().collect();
            if ids.iter().any(|id| self.pending_tasks.contains_key(id)) {
                return Err(PathRebaseError::Loading(old.clone_owned()));
            }
            planned.push((key.clone(), target, ids));
        }

        for (key, target, ids) in planned {
            let by_type = self
                .path_to_index
                .remove(&key)
                .expect("the key was enumerated from path_to_index");
            for id in ids {
                if let Some(info) = self.infos.get_mut(&id) {
                    info.path = Some(target.clone());
                }
            }
            self.path_to_index.insert(target, by_type);
        }

        // Keep the watcher's reverse indexes on the same moved paths. A path
        // can occur as both a dependency key and a dependent value.
        for info in self.infos.values_mut() {
            if info.loader_dependencies.is_empty() {
                continue;
            }
            let dependencies = core::mem::take(&mut info.loader_dependencies);
            for (path, hash) in dependencies {
                let path = if path.without_label() == *old {
                    rebase_with_same_label(&path, new)
                } else {
                    path
                };
                info.loader_dependencies.insert(path, hash);
            }
        }
        if self.watching_for_changes {
            let dependents = core::mem::take(&mut self.loader_dependents);
            for (dependency, paths) in dependents {
                let dependency = if dependency.without_label() == *old {
                    rebase_with_same_label(&dependency, new)
                } else {
                    dependency
                };
                let paths: HashSet<AssetPath<'static>> = paths
                    .into_iter()
                    .map(|path| {
                        if path.without_label() == *old {
                            rebase_with_same_label(&path, new)
                        } else {
                            path
                        }
                    })
                    .collect();
                self.loader_dependents
                    .entry(dependency)
                    .or_default()
                    .extend(paths);
            }
            if let Some(labels) = self.living_labeled_assets.remove(old) {
                self.living_labeled_assets.insert(new.clone_owned(), labels);
            }
        }

        Ok(())
    }

    /// Registers a fresh handle provider for `A`, so handles for that type can
    /// be allocated. Does nothing if one is already registered.
    #[allow(dead_code)] // used by tests and the `Assets`-less processor path
    pub(crate) fn register_handle_provider<A: Asset>(&mut self) {
        self.handle_providers
            .entry(TypeId::of::<A>())
            .or_insert_with(|| {
                AssetHandleProvider::new(
                    TypeId::of::<A>(),
                    Arc::new(AssetIndexAllocator::default()),
                )
            });
    }

    /// Registers `provider`, replacing any earlier one for its asset type.
    ///
    /// [`AssetServer::register_asset`](super::AssetServer::register_asset) calls
    /// this with the provider owned by the asset's [`Assets<A>`] store, so the
    /// server allocates slots from the same allocator the store inserts into.
    ///
    /// [`Assets<A>`]: crate::Assets
    pub(crate) fn register_handle_provider_erased(&mut self, provider: AssetHandleProvider) {
        let type_id = provider.type_id();
        self.handle_providers.insert(type_id, provider);
    }

    /// Returns the handle for `path` and `A`, creating one — and recording a
    /// fresh [`AssetInfo`] — if no live handle for that pair exists yet.
    ///
    /// This never starts a load; see
    /// [`AssetServer::get_or_create_path_handle`](super::AssetServer::get_or_create_path_handle).
    pub(crate) fn get_or_create_path_handle<A: Asset>(
        &mut self,
        path: AssetPath<'static>,
        meta_transform: Option<MetaTransform>,
    ) -> (Handle<A>, bool) {
        let (handle, created) = self.get_or_create_path_handle_erased(
            path,
            TypeId::of::<A>(),
            Some(core::any::type_name::<A>()),
            HandleLoadingMode::NotLoading,
            meta_transform,
        );
        (handle.typed(), created)
    }

    /// The type-erased counterpart of [`AssetInfos::get_or_create_path_handle`].
    ///
    /// The returned `bool` is `true` when the load should be kicked off: either
    /// the handle was freshly created in a loading mode, or an existing handle
    /// was moved back into [`LoadState::Loading`].
    ///
    /// # Panics
    ///
    /// Panics if no handle provider has been registered for `type_id`.
    pub(crate) fn get_or_create_path_handle_erased(
        &mut self,
        path: AssetPath<'static>,
        type_id: TypeId,
        type_name: Option<&str>,
        loading_mode: HandleLoadingMode,
        meta_transform: Option<MetaTransform>,
    ) -> (UntypedHandle, bool) {
        let handles = self.path_to_index.entry(path.clone()).or_default();

        match handles.entry(type_id) {
            Entry::Occupied(entry) => {
                let id = *entry.get();
                let provider = self
                    .handle_providers
                    .get(&type_id)
                    .cloned()
                    .unwrap_or_else(|| missing_provider(type_id, type_name));
                // `path_to_index` and `infos` are kept in lockstep.
                let info = self
                    .infos
                    .get_mut(&id)
                    .expect("a path-registered id always has an AssetInfo");

                let should_load = info.begin_load(loading_mode);
                if let Some(strong) = info.weak_handle.upgrade() {
                    (UntypedHandle::Strong(strong), should_load)
                } else {
                    // Every live handle was dropped while the info lingered, and
                    // the tracking system has not processed those drops yet.
                    // Re-open the slot for the caller asking for it again, and
                    // skip one pending drop so it does not release the asset we
                    // are about to hand back.
                    let UntypedAssetId::Index { index, .. } = id else {
                        unreachable!("path-registered ids are always strong")
                    };
                    *self.superseded_drops.entry(id).or_default() += 1;
                    let handle =
                        provider.get_handle(index, SlotOwner::Server, Some(path), meta_transform);
                    info.weak_handle = Arc::downgrade(&handle);
                    (UntypedHandle::Strong(handle), should_load)
                }
            }
            Entry::Vacant(entry) => {
                let (handle, should_load) = Self::create_handle_internal(
                    &mut self.infos,
                    &self.handle_providers,
                    &mut self.living_labeled_assets,
                    self.watching_for_changes,
                    type_id,
                    Some(path),
                    meta_transform,
                    loading_mode,
                    type_name,
                );
                entry.insert(handle.id());
                (handle, should_load)
            }
        }
    }

    /// Creates a strong handle for an asset with no path (one [`add`]ed
    /// directly), and records it as loading.
    ///
    /// [`add`]: super::AssetServer::add
    pub(crate) fn create_loading_handle_untyped(
        &mut self,
        type_id: TypeId,
        type_name: &'static str,
        request: LoadRequestId,
    ) -> UntypedHandle {
        Self::create_handle_internal(
            &mut self.infos,
            &self.handle_providers,
            &mut self.living_labeled_assets,
            self.watching_for_changes,
            type_id,
            None,
            None,
            HandleLoadingMode::Request(request),
            Some(type_name),
        )
        .0
    }

    /// Reserves a strong handle and records its [`AssetInfo`].
    #[allow(clippy::too_many_arguments)]
    fn create_handle_internal(
        infos: &mut HashMap<UntypedAssetId, AssetInfo>,
        handle_providers: &HashMap<TypeId, AssetHandleProvider>,
        living_labeled_assets: &mut HashMap<AssetPath<'static>, HashSet<Box<str>>>,
        watching_for_changes: bool,
        type_id: TypeId,
        path: Option<AssetPath<'static>>,
        meta_transform: Option<MetaTransform>,
        loading_mode: HandleLoadingMode,
        type_name: Option<&str>,
    ) -> (UntypedHandle, bool) {
        let provider = handle_providers
            .get(&type_id)
            .unwrap_or_else(|| missing_provider(type_id, type_name));

        // While watching, remember every label that is alive so a reload can
        // tell that a base asset still has labeled sub-assets in use.
        if watching_for_changes && let Some(path) = &path {
            let mut without_label = path.to_owned();
            if let Some(label) = without_label.take_label() {
                living_labeled_assets
                    .entry(without_label)
                    .or_default()
                    .insert(label.as_ref().into());
            }
        }

        let handle =
            provider.reserve_handle_internal(SlotOwner::Server, path.clone(), meta_transform);
        let weak_handle = match &handle {
            UntypedHandle::Strong(strong) => Arc::downgrade(strong),
            UntypedHandle::Uuid(_) => unreachable!("reserve_handle returns a strong handle"),
        };

        let mut info = AssetInfo::new(weak_handle, path);
        let should_load = info.begin_load(loading_mode);
        infos.insert(handle.id(), info);
        (handle, should_load)
    }

    /// The strong handles currently registered for `path`, across every type.
    pub(crate) fn get_handles_untyped(&self, path: &AssetPath<'_>) -> Vec<UntypedHandle> {
        let Some(by_type) = self.path_to_index.get(&path.clone_owned()) else {
            return Vec::new();
        };
        by_type
            .values()
            .filter_map(|id| self.get_index_handle(*id))
            .collect()
    }

    /// The ids currently registered for `path`, across every type.
    pub(crate) fn get_path_ids(&self, path: &AssetPath<'_>) -> Vec<UntypedAssetId> {
        let Some(by_type) = self.path_to_index.get(&path.clone_owned()) else {
            return Vec::new();
        };
        by_type.values().copied().collect()
    }

    /// The handle for `path` and `type_id`, if one is registered and alive.
    pub(crate) fn get_path_and_type_id_handle(
        &self,
        path: &AssetPath<'_>,
        type_id: TypeId,
    ) -> Option<UntypedHandle> {
        let id = *self.path_to_index.get(&path.clone_owned())?.get(&type_id)?;
        self.get_index_handle(id)
    }

    /// Upgrades `id`'s weak handle into a strong one, if the asset is alive.
    pub(crate) fn get_index_handle(&self, id: UntypedAssetId) -> Option<UntypedHandle> {
        let info = self.infos.get(&id)?;
        Some(UntypedHandle::Strong(info.weak_handle.upgrade()?))
    }

    /// The information recorded for `id`, if any.
    pub(crate) fn get(&self, id: impl Into<UntypedAssetId>) -> Option<&AssetInfo> {
        self.infos.get(&id.into())
    }

    /// The information recorded for `id`, mutably.
    pub(crate) fn get_mut(&mut self, id: impl Into<UntypedAssetId>) -> Option<&mut AssetInfo> {
        self.infos.get_mut(&id.into())
    }

    /// Whether `id` names an asset managed by this server.
    pub(crate) fn contains_key(&self, id: impl Into<UntypedAssetId>) -> bool {
        self.infos.contains_key(&id.into())
    }

    /// The load state of `id`, or [`None`] if the asset is unknown.
    pub(crate) fn load_state(&self, id: impl Into<UntypedAssetId>) -> Option<LoadState> {
        self.get(id).map(|info| info.load_state.clone())
    }

    /// The dependency load state of `id`, or [`None`] if the asset is unknown.
    pub(crate) fn dependency_load_state(
        &self,
        id: impl Into<UntypedAssetId>,
    ) -> Option<DependencyLoadState> {
        self.get(id).map(|info| info.dep_load_state.clone())
    }

    /// The recursive dependency load state of `id`, or [`None`] if the asset is
    /// unknown.
    pub(crate) fn recursive_dependency_load_state(
        &self,
        id: impl Into<UntypedAssetId>,
    ) -> Option<RecursiveDependencyLoadState> {
        self.get(id).map(|info| info.rec_dep_load_state.clone())
    }

    /// Whether `id` has finished loading.
    #[allow(dead_code)] // the server exposes the same check over its public API
    pub(crate) fn is_loaded(&self, id: impl Into<UntypedAssetId>) -> bool {
        matches!(self.load_state(id), Some(LoadState::Loaded))
    }

    /// Whether `id`, its direct dependencies, and its recursive dependencies
    /// have all finished loading.
    pub(crate) fn is_loaded_with_dependencies(&self, id: impl Into<UntypedAssetId>) -> bool {
        match self.get(id) {
            Some(info) => {
                info.load_state.is_loaded()
                    && info.dep_load_state.is_loaded()
                    && info.rec_dep_load_state.is_loaded()
            }
            None => false,
        }
    }

    /// Overrides the load state recorded for `id`.
    ///
    /// Used by tests to put an asset into a state the loading pipeline produces.
    #[allow(dead_code)] // used by tests
    pub(crate) fn set_load_state(&mut self, id: impl Into<UntypedAssetId>, state: LoadState) {
        if let Some(info) = self.infos.get_mut(&id.into()) {
            info.load_state = state;
        }
    }

    /// Whether any live strong handle still names `path`.
    pub(crate) fn is_path_alive(&self, path: &AssetPath<'_>) -> bool {
        let Some(by_type) = self.path_to_index.get(&path.clone_owned()) else {
            return false;
        };
        by_type.values().any(|id| {
            self.infos
                .get(id)
                .is_some_and(|info| info.weak_handle.strong_count() > 0)
        })
    }

    /// Whether the asset at `path` should be reloaded: a strong handle for it is
    /// still alive, or one of its labeled sub-assets is still alive.
    pub(crate) fn should_reload(&self, path: &AssetPath<'_>) -> bool {
        if self.is_path_alive(path) {
            return true;
        }
        self.living_labeled_assets
            .get(&path.clone_owned())
            .is_some_and(|labels| !labels.is_empty())
    }

    fn remove_label(
        path: &AssetPath<'static>,
        living_labeled_assets: &mut HashMap<AssetPath<'static>, HashSet<Box<str>>>,
    ) {
        let Some(label) = path.label() else {
            return;
        };

        let mut without_label = path.to_owned();
        without_label.remove_label();

        let Entry::Occupied(mut entry) = living_labeled_assets.entry(without_label) else {
            return;
        };

        entry.get_mut().remove(label);
        if entry.get().is_empty() {
            entry.remove();
        }
    }

    /// A wait edge belongs to the accepted version of the parent. Remove the
    /// old reverse edges before registering the dependencies of its replacement.
    fn detach_dependencies(&mut self, id: UntypedAssetId) {
        let Some(info) = self.infos.get_mut(&id) else {
            return;
        };
        let direct = std::mem::take(&mut info.loading_dependencies);
        let recursive = std::mem::take(&mut info.loading_rec_dependencies);
        if let Some(path) = &info.path {
            for input in info.loader_dependencies.keys() {
                if let Some(dependents) = self.loader_dependents.get_mut(input) {
                    dependents.remove(path);
                }
            }
        }
        for dep in direct {
            if let Some(info) = self.infos.get_mut(&dep) {
                info.dependents_waiting_on_load.remove(&id);
            }
        }
        for dep in recursive {
            if let Some(info) = self.infos.get_mut(&dep) {
                info.dependents_waiting_on_recursive_dep_load.remove(&id);
            }
        }
    }

    /// Removes an asset's bookkeeping, keeping `path_to_index` in lockstep.
    fn remove_info(&mut self, id: UntypedAssetId) {
        self.detach_dependencies(id);
        if let Some(info) = self.infos.remove(&id)
            && let Some(path) = info.path.clone()
        {
            if self.watching_for_changes {
                Self::remove_label(&path, &mut self.living_labeled_assets);
            }
            let path_is_empty = match self.path_to_index.get_mut(&path) {
                Some(by_type) => {
                    by_type.remove(&id.type_id());
                    by_type.is_empty()
                }
                None => false,
            };
            if path_is_empty {
                self.path_to_index.remove(&path);
            }
        }
        self.pending_tasks.remove(&id);
    }

    /// Only called for a server-managed drop. A replacement handle consumes
    /// one pending drop. If the loader has already discarded the bookkeeping
    /// because nobody wanted the result, the store still owns the reservation.
    pub(crate) fn process_handle_drop(&mut self, id: UntypedAssetId) -> bool {
        if let Entry::Occupied(mut pending) = self.superseded_drops.entry(id) {
            *pending.get_mut() -= 1;
            if *pending.get() == 0 {
                pending.remove();
            }
            return false;
        }
        self.remove_info(id);
        true
    }

    /// Consumes every pending handle-drop event, updating the bookkeeping here but
    /// leaving any [`Assets`](crate::Assets) store untouched.
    ///
    /// For the normal case prefer
    /// [`Assets::track_assets`](crate::Assets::track_assets), which also releases
    /// the stored values. A server with no store — the runtime
    /// [`AssetProcessor`](crate::processor::AssetProcessor)'s internal server —
    /// uses this instead, so its bookkeeping does not grow without bound.
    pub(crate) fn consume_handle_drop_events(&mut self) {
        // Clone the receivers first: walking `handle_providers` immutably cannot
        // overlap the mutable borrow `process_handle_drop` needs.
        let receivers: Vec<_> = self
            .handle_providers
            .values()
            .map(|provider| provider.drop_receiver())
            .collect();
        for receiver in receivers {
            while let Ok(drop_event) = receiver.try_recv() {
                match drop_event.owner {
                    SlotOwner::Server => {
                        self.process_handle_drop(drop_event.id());
                    }
                    SlotOwner::Store => {}
                }
            }
        }
    }

    /// The id and request order are checked under the same lock that starts
    /// the reload, including when the prior attempt failed.
    pub(crate) fn begin_reload(&mut self, id: UntypedAssetId, request: LoadRequestId) -> bool {
        self.infos
            .get_mut(&id)
            .is_some_and(|info| info.begin_load(HandleLoadingMode::Reload(request)))
    }

    /// Records that an asset finished loading, inserting its value into its
    /// store and updating dependency state across the tree.
    pub(crate) fn process_asset_load(
        &mut self,
        request: LoadRequestId,
        loaded_id: UntypedAssetId,
        loaded_asset: ErasedLoadedAsset,
        world: &mut World,
        ready: &mut HashSet<UntypedAssetId>,
    ) {
        // A dropped root may still have live labels. A superseded root must
        // not publish any part of the obsolete load, including labels.
        if let Some(info) = self.infos.get_mut(&loaded_id)
            && !info.record_request(request)
        {
            return;
        }
        let ErasedLoadedAsset {
            value,
            dependencies,
            loader_dependencies,
            labeled_assets,
            ..
        } = loaded_asset;

        // Labeled assets are processed first so they are not skipped when the
        // root's handle has already been dropped.
        for labeled in labeled_assets {
            let id = labeled.handle.id();
            self.process_asset_load(request, id, labeled.asset, world, ready);
        }

        let UntypedAssetId::Index { index, .. } = loaded_id else {
            // UUID assets are never managed by the loading pipeline.
            return;
        };
        if !self.infos.contains_key(&loaded_id) {
            // The load was cancelled (its handle was dropped and processed).
            return;
        }
        let alive = self
            .infos
            .get(&loaded_id)
            .is_some_and(|info| info.weak_handle.strong_count() > 0);
        if !alive {
            // Every strong handle was dropped before the load completed: the
            // value is unwanted, so drop it and forget the asset.
            self.remove_info(loaded_id);
            return;
        }

        // A ready notification still pending in this drain belongs to the
        // previous content. Only this replacement can make the id ready again.
        ready.remove(&loaded_id);
        value.insert(index, world);
        self.detach_dependencies(loaded_id);

        let mut loading_deps = dependencies;
        let mut failed_deps: HashSet<UntypedAssetId> = HashSet::default();
        let mut dep_error: Option<Arc<AssetLoadError>> = None;
        let mut loading_rec_deps = loading_deps.clone();
        let mut failed_rec_deps = HashSet::default();
        let mut rec_dep_error: Option<Arc<AssetLoadError>> = None;

        loading_deps.retain(|dep_id| {
            let Some(dep_info) = self.get_mut(*dep_id) else {
                // An unknown dependency can never finish loading; wait forever
                // rather than silently reporting the asset ready.
                return true;
            };

            match dep_info.rec_dep_load_state {
                RecursiveDependencyLoadState::Loading | RecursiveDependencyLoadState::NotLoaded => {
                    dep_info
                        .dependents_waiting_on_recursive_dep_load
                        .insert(loaded_id);
                }
                RecursiveDependencyLoadState::Loaded => {
                    loading_rec_deps.remove(dep_id);
                }
                RecursiveDependencyLoadState::Failed(ref error) => {
                    if rec_dep_error.is_none() {
                        rec_dep_error = Some(error.clone());
                    }
                    failed_rec_deps.insert(*dep_id);
                    loading_rec_deps.remove(dep_id);
                }
            }

            match dep_info.load_state {
                LoadState::NotLoaded | LoadState::Loading => {
                    dep_info.dependents_waiting_on_load.insert(loaded_id);
                    true
                }
                LoadState::Loaded => false,
                LoadState::Failed(ref error) => {
                    if dep_error.is_none() {
                        dep_error = Some(error.clone());
                    }
                    failed_deps.insert(*dep_id);
                    false
                }
            }
        });

        let dep_load_state = match (loading_deps.len(), failed_deps.len()) {
            (0, 0) => DependencyLoadState::Loaded,
            (_, 0) => DependencyLoadState::Loading,
            (_, _) => DependencyLoadState::Failed(
                dep_error.expect("a failed dependency always carries an error"),
            ),
        };

        let rec_dep_load_state = match (loading_rec_deps.len(), failed_rec_deps.len()) {
            (0, 0) => {
                ready.insert(loaded_id);
                RecursiveDependencyLoadState::Loaded
            }
            (_, 0) => RecursiveDependencyLoadState::Loading,
            (_, _) => RecursiveDependencyLoadState::Failed(
                rec_dep_error.expect("a failed recursive dependency always carries an error"),
            ),
        };

        let (dependents_waiting_on_load, dependents_waiting_on_rec_load) = {
            // While watching, index each path the loader read as an input of this
            // asset, so a change to that input reloads this asset.
            if self.watching_for_changes
                && let Some(asset_path) = self
                    .infos
                    .get(&loaded_id)
                    .and_then(|info| info.path.clone())
            {
                for loader_dependency in loader_dependencies.keys() {
                    self.loader_dependents
                        .entry(loader_dependency.clone())
                        .or_default()
                        .insert(asset_path.clone());
                }
            }

            let info = self
                .infos
                .get_mut(&loaded_id)
                .expect("the asset's info was just checked");
            info.loading_dependencies = loading_deps;
            info.loading_rec_dependencies = loading_rec_deps;
            info.failed_rec_dependencies = failed_rec_deps;
            info.load_state = LoadState::Loaded;
            info.dep_load_state = dep_load_state;
            info.rec_dep_load_state = rec_dep_load_state.clone();
            if self.watching_for_changes {
                info.loader_dependencies = loader_dependencies;
            }
            // An asset whose dependency tree already failed settles straight to
            // `Failed` here, with no `LoadedWithDependencies` event to carry the
            // wake-up. Wake anyone parked on it directly.
            if rec_dep_load_state.is_failed() {
                info.wake_waiting_tasks();
            }

            let rec_waiting = if rec_dep_load_state.is_loaded() || rec_dep_load_state.is_failed() {
                Some(std::mem::take(
                    &mut info.dependents_waiting_on_recursive_dep_load,
                ))
            } else {
                None
            };
            (
                std::mem::take(&mut info.dependents_waiting_on_load),
                rec_waiting,
            )
        };

        for waiting_id in dependents_waiting_on_load {
            if let Some(info) = self.get_mut(waiting_id) {
                info.loading_dependencies.remove(&loaded_id);
                if info.loading_dependencies.is_empty() && !info.dep_load_state.is_failed() {
                    info.dep_load_state = DependencyLoadState::Loaded;
                }
            }
        }

        if let Some(dependents_waiting_on_rec_load) = dependents_waiting_on_rec_load {
            match rec_dep_load_state {
                RecursiveDependencyLoadState::Loaded => {
                    for waiting_id in dependents_waiting_on_rec_load {
                        Self::propagate_loaded_state(self, loaded_id, waiting_id, ready);
                    }
                }
                RecursiveDependencyLoadState::Failed(ref error) => {
                    for waiting_id in dependents_waiting_on_rec_load {
                        Self::propagate_failed_state(self, loaded_id, waiting_id, error);
                    }
                }
                RecursiveDependencyLoadState::Loading | RecursiveDependencyLoadState::NotLoaded => {
                    unreachable!("only a settled recursive state is propagated")
                }
            }
        }
    }

    /// Walks `loaded_id`'s completion up the tree to `waiting_id`.
    fn propagate_loaded_state(
        infos: &mut AssetInfos,
        loaded_id: UntypedAssetId,
        waiting_id: UntypedAssetId,
        ready: &mut HashSet<UntypedAssetId>,
    ) {
        let dependents_waiting_on_rec_load = if let Some(info) = infos.get_mut(waiting_id) {
            info.loading_rec_dependencies.remove(&loaded_id);
            if info.loading_rec_dependencies.is_empty() && info.failed_rec_dependencies.is_empty() {
                info.rec_dep_load_state = RecursiveDependencyLoadState::Loaded;
                if info.load_state.is_loaded() {
                    ready.insert(waiting_id);
                }
                Some(std::mem::take(
                    &mut info.dependents_waiting_on_recursive_dep_load,
                ))
            } else {
                None
            }
        } else {
            None
        };

        if let Some(dependents) = dependents_waiting_on_rec_load {
            for dep_id in dependents {
                Self::propagate_loaded_state(infos, waiting_id, dep_id, ready);
            }
        }
    }

    /// Walks a failure up the tree from `failed_id` to `waiting_id`.
    ///
    /// Also wakes anyone parked on `waiting_id`: its recursive dependency state
    /// has just settled (to a failure), which is something a
    /// [`wait_for_asset`](super::AssetServer::wait_for_asset) caller must
    /// observe. bevy leaves this to the failed asset's own wakers, which cannot
    /// wake a task waiting on a *dependent*.
    fn propagate_failed_state(
        infos: &mut AssetInfos,
        failed_id: UntypedAssetId,
        waiting_id: UntypedAssetId,
        error: &Arc<AssetLoadError>,
    ) {
        let dependents_waiting_on_rec_load = if let Some(info) = infos.get_mut(waiting_id) {
            info.loading_rec_dependencies.remove(&failed_id);
            info.failed_rec_dependencies.insert(failed_id);
            info.rec_dep_load_state = RecursiveDependencyLoadState::Failed(error.clone());
            info.wake_waiting_tasks();
            Some(std::mem::take(
                &mut info.dependents_waiting_on_recursive_dep_load,
            ))
        } else {
            None
        };

        if let Some(dependents) = dependents_waiting_on_rec_load {
            for dep_id in dependents {
                Self::propagate_failed_state(infos, waiting_id, dep_id, error);
            }
        }
    }

    /// Records that an asset failed to load, propagating the failure to its
    /// dependents. Only accepted failures should produce public messages.
    #[must_use]
    pub(crate) fn process_asset_fail(
        &mut self,
        request: LoadRequestId,
        failed_id: UntypedAssetId,
        error: Arc<AssetLoadError>,
    ) -> bool {
        let (dependents_waiting_on_load, dependents_waiting_on_rec_load) = {
            let Some(info) = self.infos.get_mut(&failed_id) else {
                return false;
            };
            if !info.record_request(request) {
                return false;
            }
            info.load_state = LoadState::Failed(error.clone());
            info.dep_load_state = DependencyLoadState::Failed(error.clone());
            info.rec_dep_load_state = RecursiveDependencyLoadState::Failed(error.clone());
            info.wake_waiting_tasks();
            (
                std::mem::take(&mut info.dependents_waiting_on_load),
                std::mem::take(&mut info.dependents_waiting_on_recursive_dep_load),
            )
        };

        for waiting_id in dependents_waiting_on_load {
            if let Some(info) = self.get_mut(waiting_id) {
                info.loading_dependencies.remove(&failed_id);
                // Keep the first error a dependent saw.
                if !info.dep_load_state.is_failed() {
                    info.dep_load_state = DependencyLoadState::Failed(error.clone());
                }
            }
        }

        for waiting_id in dependents_waiting_on_rec_load {
            Self::propagate_failed_state(self, failed_id, waiting_id, &error);
        }
        true
    }
}

fn rebase_with_same_label(
    path: &AssetPath<'static>,
    new_base: &AssetPath<'static>,
) -> AssetPath<'static> {
    match path.label() {
        Some(label) => new_base.clone_owned().with_label(label.to_owned()),
        None => new_base.clone_owned(),
    }
}

/// Panics with the same guidance bevy gives when a handle is requested for an
/// asset type that was never registered.
fn missing_provider(type_id: TypeId, type_name: Option<&str>) -> ! {
    match type_name {
        Some(name) => panic!(
            "no handle provider registered for the asset type '{name}'; register the asset type \
             before loading it"
        ),
        None => panic!(
            "no handle provider registered for the asset type '{type_id:?}'; register the asset \
             type before loading it"
        ),
    }
}

/// How a handle should be initialized when it is requested.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) enum HandleLoadingMode {
    /// The handle is for an asset that is not to be loaded yet.
    NotLoading,
    /// Start a load unless one is already running or finished. A failed
    /// previous load counts as unfinished, so requesting it retries.
    Request(LoadRequestId),
    /// Replace the current content without hiding it during the reload.
    Reload(LoadRequestId),
}

/// The load state of an asset.
#[derive(Default, Clone, Debug)]
pub enum LoadState {
    /// The asset has not started loading yet.
    #[default]
    NotLoaded,
    /// The asset is in the process of loading.
    Loading,
    /// The asset has been loaded and can be inserted into its store.
    Loaded,
    /// The asset failed to load.
    ///
    /// The underlying [`AssetLoadError`] is shared by [`Arc`] clones with the
    /// related [`DependencyLoadState`]s and [`RecursiveDependencyLoadState`]s
    /// in the asset's dependency tree.
    Failed(Arc<AssetLoadError>),
}

impl LoadState {
    /// Whether this is [`LoadState::Loading`].
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    /// Whether this is [`LoadState::Loaded`].
    pub fn is_loaded(&self) -> bool {
        matches!(self, Self::Loaded)
    }

    /// Whether this is [`LoadState::Failed`].
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

/// The load state of an asset's direct dependencies.
#[derive(Default, Clone, Debug)]
pub enum DependencyLoadState {
    /// The asset's dependencies have not started loading yet.
    #[default]
    NotLoaded,
    /// The asset's dependencies are still loading.
    Loading,
    /// All of the asset's dependencies have loaded.
    Loaded,
    /// One or more of the asset's dependencies failed to load.
    Failed(Arc<AssetLoadError>),
}

impl DependencyLoadState {
    /// Whether this is [`DependencyLoadState::Loading`].
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    /// Whether this is [`DependencyLoadState::Loaded`].
    pub fn is_loaded(&self) -> bool {
        matches!(self, Self::Loaded)
    }

    /// Whether this is [`DependencyLoadState::Failed`].
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}

/// The load state of an asset's recursive dependencies.
#[derive(Default, Clone, Debug)]
pub enum RecursiveDependencyLoadState {
    /// The asset's dependency tree has not started loading yet.
    #[default]
    NotLoaded,
    /// The asset's dependency tree is still loading.
    Loading,
    /// Every asset in the asset's dependency tree has loaded.
    Loaded,
    /// One or more assets in the asset's dependency tree failed to load.
    Failed(Arc<AssetLoadError>),
}

impl RecursiveDependencyLoadState {
    /// Whether this is [`RecursiveDependencyLoadState::Loading`].
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading)
    }

    /// Whether this is [`RecursiveDependencyLoadState::Loaded`].
    pub fn is_loaded(&self) -> bool {
        matches!(self, Self::Loaded)
    }

    /// Whether this is [`RecursiveDependencyLoadState::Failed`].
    pub fn is_failed(&self) -> bool {
        matches!(self, Self::Failed(_))
    }
}
