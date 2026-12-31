//! Runtime representations share a logical asset id, never a project identity.
//! A handle follows replacements. An owned snapshot pins one published value.

use std::{
    ops::Deref,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

use kairos_collections::FixedHashMap as HashMap;
use kairos_ecs::{
    message::MessageReader,
    resource::Resource,
    system::{Res, ResMut},
};

use crate::{Asset, AssetEvent, AssetId, Assets, Handle, StrongHandle, UntypedHandle};

/// What to do with a published representation after its last consumer leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ResidencyPolicy {
    /// Keep it until the source disappears or it is replaced.
    Retain,
    /// Discard it during maintenance. The producer must be able to rebuild it.
    ReleaseWhenUnused,
}

/// A handle target. An asset is its own source. Other representations implement
/// this trait directly and need neither a file family nor an id allocator.
pub trait AssetView: Send + Sync + 'static {
    type Source: Asset;
    const RESIDENCY: ResidencyPolicy = ResidencyPolicy::Retain;

    /// The source may override the default (e.g. a CPU-readable height map).
    /// This is only consulted when no strong handle still needs the view.
    fn residency(_source: &Self::Source) -> ResidencyPolicy {
        Self::RESIDENCY
    }
}

impl<A: Asset> AssetView for A {
    type Source = A;
}

/// Identity of accepted content, independent of its slot generation and of
/// how many times a representation of that content has been prepared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AssetRevision(u64);

impl AssetRevision {
    pub(crate) fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The value and its source revision travel together, even across frame boundaries.
pub struct AssetVersion<T> {
    pub(crate) revision: AssetRevision,
    pub(crate) value: T,
}

impl<T> AssetVersion<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            revision: AssetRevision::fresh(),
            value,
        }
    }

    pub fn revision(&self) -> AssetRevision {
        self.revision
    }
}

impl<T> Deref for AssetVersion<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

/// Work for a particular source revision. Dropping this without publishing
/// leaves the last successful publication intact.
pub struct ViewRequest<V: AssetView> {
    id: AssetId<V::Source>,
    revision: AssetRevision,
    attempt: Arc<()>,
}

struct Slot<V> {
    latest: Weak<()>,
    published: Option<Arc<AssetVersion<V>>>,
}

impl<V> Default for Slot<V> {
    fn default() -> Self {
        Self {
            latest: Weak::new(),
            published: None,
        }
    }
}

/// A sparse store indexed by the complete id of the source. Only consumers
/// hold strong handles. The store owns the data, never its own demand.
#[derive(Resource)]
pub struct AssetViews<V: AssetView> {
    slots: HashMap<AssetId<V::Source>, Slot<V>>,
    // Acquiring a handle requires only shared world access. Reads of already
    // published values never take this lock.
    demand: Mutex<HashMap<AssetId<V::Source>, Weak<StrongHandle>>>,
}

impl<V: AssetView> Default for AssetViews<V> {
    fn default() -> Self {
        Self {
            slots: HashMap::default(),
            demand: Mutex::default(),
        }
    }
}

impl<V: AssetView> AssetViews<V> {
    /// Keep this representation and its source alive, even while loading.
    /// A weak UUID alone cannot confer ownership.
    pub fn get_handle(&self, source: &Handle<V::Source>) -> Option<Handle<V>> {
        let Handle::Strong(owner) = source else {
            return None;
        };
        let mut demand = self.demand.lock().unwrap_or_else(|e| e.into_inner());
        let weak = demand.entry(source.id()).or_default();
        let handle = weak.upgrade().unwrap_or_else(|| {
            let handle = StrongHandle::view::<V>(owner.inner().clone());
            *weak = Arc::downgrade(&handle);
            handle
        });
        Some(UntypedHandle::Strong(handle).typed())
    }

    /// The live consumers a producer can prepare missing representations for.
    pub fn demanded_ids(&self) -> Vec<AssetId<V::Source>> {
        let demand = self.demand.lock().unwrap_or_else(|e| e.into_inner());
        demand
            .iter()
            .filter_map(|(&id, weak)| (weak.strong_count() != 0).then_some(id))
            .collect()
    }

    /// The accepted source content represented by the current publication.
    pub fn revision(&self, id: impl Into<AssetId<V::Source>>) -> Option<AssetRevision> {
        Some(self.slots.get(&id.into())?.published.as_ref()?.revision)
    }

    /// Borrow the last publication, including while a replacement is pending.
    pub fn get(&self, id: impl Into<AssetId<V::Source>>) -> Option<&V> {
        Some(&self.slots.get(&id.into())?.published.as_ref()?.value)
    }

    /// Keep this particular publication valid after replacement or eviction.
    pub fn snapshot(&self, id: impl Into<AssetId<V::Source>>) -> Option<Arc<AssetVersion<V>>> {
        self.slots.get(&id.into())?.published.clone()
    }

    /// Capture the source revision before dispatching work.
    pub fn begin(
        &mut self,
        sources: &Assets<V::Source>,
        id: AssetId<V::Source>,
    ) -> Option<ViewRequest<V>> {
        let revision = sources.revision(id)?;
        // Identity is per attempt, including retries within one revision.
        let attempt = Arc::new(());
        self.slots.entry(id).or_default().latest = Arc::downgrade(&attempt);
        Some(ViewRequest {
            id,
            revision,
            attempt,
        })
    }

    /// Publish only for the same, still-live source revision.
    pub fn publish(
        &mut self,
        sources: &Assets<V::Source>,
        request: ViewRequest<V>,
        value: V,
    ) -> Result<(), StaleView> {
        let slot = self.slots.get_mut(&request.id).ok_or(StaleView)?;
        if !slot.latest.ptr_eq(&Arc::downgrade(&request.attempt))
            || sources.revision(request.id) != Some(request.revision)
        {
            return Err(StaleView);
        }
        slot.latest = Weak::new();
        slot.published = Some(Arc::new(AssetVersion {
            revision: request.revision,
            value,
        }));
        Ok(())
    }

    /// Discard publications and outstanding attempts after their backing
    /// environment (e.g. a GPU device) has been replaced. Demand survives.
    pub fn invalidate_all(&mut self) {
        self.slots.clear();
    }

    /// An explicit removal can happen after tracking and before rendering.
    /// Retire old publications and attempts before producers consume the same
    /// event batch. Existing snapshots and demand survive a same-id reinsertion.
    pub(crate) fn retire_removed(
        mut views: ResMut<Self>,
        sources: Res<Assets<V::Source>>,
        mut events: MessageReader<AssetEvent<V::Source>>,
    ) {
        for event in events.read() {
            let AssetEvent::Removed { id } = event else {
                continue;
            };
            let Some(current) = sources.revision(*id) else {
                views.slots.remove(id);
                continue;
            };
            // The id was reinserted before the flush. Keep any new work:
            // publish already rejects attempts from the removed revision.
            if let Some(slot) = views.slots.get_mut(id)
                && slot
                    .published
                    .as_ref()
                    .is_some_and(|v| v.revision() != current)
            {
                slot.published = None;
            }
        }
    }

    pub(crate) fn track(mut views: ResMut<Self>, sources: Res<Assets<V::Source>>) {
        let Self { slots, demand } = &mut *views;
        // Re-check the current weak handle. A final drop may already have
        // been followed by a new acquisition before this stage.
        let demand = demand.get_mut().unwrap_or_else(|e| e.into_inner());
        demand.retain(|_, weak| weak.strong_count() != 0);
        slots.retain(|id, slot| {
            let Some(source) = sources.get(*id) else {
                return false;
            };
            if !demand.contains_key(id)
                && V::residency(source) == ResidencyPolicy::ReleaseWhenUnused
            {
                slot.published = None;
            }
            slot.published.is_some() || slot.latest.strong_count() != 0
        });
    }
}

/// The source disappeared, changed, or the work was superseded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the asset view request is stale")]
pub struct StaleView;
