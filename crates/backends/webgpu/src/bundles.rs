//! Steady-state `wgpu::RenderBundle` caching for contiguous draw runs.
//!
//! Consecutive draws within one render pass that share WebGPU dynamic state
//! (`viewport` depth range, `scissor`, `stencil_reference`, `blend_constant`)
//! form a draw run. After a run of at least [`MIN_BUNDLE_DRAWS`] draws repeats
//! once (2-hit promotion hysteresis), it is recorded into a `wgpu::RenderBundle`
//! and replayed with a single `execute_bundles` call on subsequent frames.
//!
//! Cached bundles track reverse dependencies on every `PipelineId`,
//! `BindingsId`, and `GeometryId` they reference so `WebGpu::destroy` evicts
//! invalidated bundles immediately rather than retaining GPU resources.

use std::collections::VecDeque;
use std::hash::{BuildHasher, Hash, Hasher};

use mln_gfx::gpu::{BindingsId, Draw, GeometryId, PipelineId, ResourceId};
use mln_gfx::util_hash::{HashMap, HashSet, RandomState};

/// Minimum draws in a constant-dynamic-state run before bundling pays off.
/// WebGPU is primarily targeted at browsers, where JS/IPC encoding overhead
/// makes even 2-draw runs worthwhile once steady-state.
pub(crate) const MIN_BUNDLE_DRAWS: usize = 2;

/// Maximum cached `wgpu::RenderBundle` entries before LRU eviction.
const MAX_CACHED_BUNDLES: usize = 256;

/// Maximum run hashes remembered for 2-hit promotion hysteresis.
const MAX_SEEN_HASHES: usize = 512;

/// Attachment formats a `wgpu::RenderBundle` is compatible with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BundleFormats {
    pub(crate) color: Option<wgpu::TextureFormat>,
    pub(crate) depth_stencil: Option<wgpu::TextureFormat>,
}

/// The non-dynamic state of a single draw call inside a bundle run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct BundleDraw {
    pub(crate) pipeline: PipelineId,
    pub(crate) bindings: BindingsId,
    pub(crate) geometry: GeometryId,
    pub(crate) first_index: u32,
    pub(crate) index_count: u32,
    pub(crate) base_vertex: i32,
    pub(crate) first_instance: u32,
    pub(crate) instance_count: u32,
    pub(crate) global_index: u32,
}

impl From<&Draw> for BundleDraw {
    fn from(draw: &Draw) -> Self {
        BundleDraw {
            pipeline: draw.pipeline,
            bindings: draw.bindings,
            geometry: draw.geometry,
            first_index: draw.first_index,
            index_count: draw.index_count,
            base_vertex: draw.base_vertex,
            first_instance: draw.first_instance,
            instance_count: draw.instance_count,
            global_index: draw.global_index,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum BundleDep {
    Pipeline(PipelineId),
    Bindings(BindingsId),
    Geometry(GeometryId),
}

impl BundleDep {
    fn from_resource(resource: ResourceId) -> Option<Self> {
        match resource {
            ResourceId::Pipeline(id) => Some(Self::Pipeline(id)),
            ResourceId::Bindings(id) => Some(Self::Bindings(id)),
            ResourceId::Geometry(id) => Some(Self::Geometry(id)),
            _ => None,
        }
    }
}

struct CachedBundle {
    hash: u64,
    formats: BundleFormats,
    draws: Vec<BundleDraw>,
    bundle: wgpu::RenderBundle,
    last_used: u64,
    deps: Vec<BundleDep>,
}

/// Result of looking up a draw run in [`BundleCache`].
pub(crate) enum Lookup<'a> {
    /// Cached bundle ready for `execute_bundles`.
    Hit(&'a wgpu::RenderBundle),
    /// First time this run was seen; draw directly without recording a bundle.
    FirstSight,
    /// Run has repeated; caller should record a `wgpu::RenderBundle` and pass
    /// it to [`BundleCache::insert`].
    Promote { hash: u64 },
}

/// Bounded LRU cache of `wgpu::RenderBundle`s with 2-hit promotion hysteresis
/// and reverse-dependency eviction on resource destruction.
#[derive(Default)]
pub(crate) struct BundleCache {
    hasher: RandomState,
    tick: u64,
    live: usize,
    entries: Vec<Option<CachedBundle>>,
    free: Vec<usize>,
    buckets: HashMap<u64, Vec<usize>>,
    dependents: HashMap<BundleDep, Vec<usize>>,
    seen: HashSet<u64>,
    seen_order: VecDeque<u64>,
    disabled: bool,
    #[cfg(test)]
    pub(crate) hits: usize,
    #[cfg(test)]
    pub(crate) promotions: usize,
}

impl BundleCache {
    fn hash_run(&self, formats: BundleFormats, draws: &[BundleDraw]) -> u64 {
        let mut state = self.hasher.build_hasher();
        formats.hash(&mut state);
        draws.hash(&mut state);
        state.finish()
    }

    /// Disables further bundle caching for this `WebGpu` instance and drops
    /// cached bundles, used after a native `wgpu` bundle recording panic so
    /// repeated runs do not retry promotion and leak registry entries.
    pub(crate) fn disable(&mut self) {
        self.disabled = true;
        self.clear();
    }

    /// Looks up `(formats, draws)` without heap allocation on a cache hit.
    pub(crate) fn lookup(&mut self, formats: BundleFormats, draws: &[BundleDraw]) -> Lookup<'_> {
        if self.disabled {
            return Lookup::FirstSight;
        }
        let hash = self.hash_run(formats, draws);
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        let hit_slot = self.buckets.get(&hash).and_then(|slots| {
            slots.iter().copied().find(|&slot| {
                self.entries
                    .get(slot)
                    .and_then(Option::as_ref)
                    .is_some_and(|entry| entry.formats == formats && entry.draws.as_slice() == draws)
            })
        });
        if let Some(slot) = hit_slot {
            if let Some(Some(entry)) = self.entries.get_mut(slot) {
                entry.last_used = tick;
                #[cfg(test)]
                {
                    self.hits += 1;
                }
                return Lookup::Hit(&entry.bundle);
            }
            Lookup::FirstSight
        } else if self.seen.contains(&hash) {
            Lookup::Promote { hash }
        } else {
            self.remember_seen(hash);
            Lookup::FirstSight
        }
    }

    /// Stores a newly recorded bundle for `(formats, draws)` under `hash` and
    /// returns a reference to it for immediate `execute_bundles`.
    pub(crate) fn insert(
        &mut self,
        hash: u64,
        formats: BundleFormats,
        draws: &[BundleDraw],
        bundle: wgpu::RenderBundle,
    ) -> &wgpu::RenderBundle {
        if self.live >= MAX_CACHED_BUNDLES {
            self.evict_lru();
        }
        let mut deps = Vec::new();
        let mut seen_deps = HashSet::default();
        for draw in draws {
            for dep in [
                BundleDep::Pipeline(draw.pipeline),
                BundleDep::Bindings(draw.bindings),
                BundleDep::Geometry(draw.geometry),
            ] {
                if seen_deps.insert(dep) {
                    deps.push(dep);
                }
            }
        }
        let slot = if let Some(slot) = self.free.pop() {
            slot
        } else {
            self.entries.push(None);
            self.entries.len() - 1
        };
        for &dep in &deps {
            self.dependents.entry(dep).or_default().push(slot);
        }
        self.buckets.entry(hash).or_default().push(slot);
        self.live += 1;
        #[cfg(test)]
        {
            self.promotions += 1;
        }
        let entry = CachedBundle { hash, formats, draws: draws.to_vec(), bundle, last_used: self.tick, deps };
        &self.entries[slot].insert(entry).bundle
    }

    /// Evicts every cached bundle that references `resource`.
    pub(crate) fn evict_resource(&mut self, resource: ResourceId) {
        let Some(dep) = BundleDep::from_resource(resource) else {
            return;
        };
        let Some(slots) = self.dependents.remove(&dep) else {
            return;
        };
        for slot in slots {
            self.remove_slot(slot, Some(dep));
        }
    }

    /// Drops every cached bundle (e.g. when the global index table buffer grows).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.free.clear();
        self.buckets.clear();
        self.dependents.clear();
        self.seen.clear();
        self.seen_order.clear();
        self.live = 0;
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.live
    }

    fn remember_seen(&mut self, hash: u64) {
        if self.seen.insert(hash) {
            self.seen_order.push_back(hash);
            if self.seen_order.len() > MAX_SEEN_HASHES
                && let Some(oldest) = self.seen_order.pop_front()
            {
                self.seen.remove(&oldest);
            }
        }
    }

    fn evict_lru(&mut self) {
        let oldest = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(slot, entry)| entry.as_ref().map(|entry| (slot, entry.last_used)))
            .min_by_key(|&(_, last_used)| last_used)
            .map(|(slot, _)| slot);
        if let Some(slot) = oldest {
            self.remove_slot(slot, None);
        }
    }

    fn remove_slot(&mut self, slot: usize, skip_dep: Option<BundleDep>) {
        let Some(entry) = self.entries.get_mut(slot).and_then(Option::take) else {
            return;
        };
        self.live = self.live.saturating_sub(1);
        self.free.push(slot);
        if let Some(slots) = self.buckets.get_mut(&entry.hash) {
            slots.retain(|&s| s != slot);
            if slots.is_empty() {
                self.buckets.remove(&entry.hash);
            }
        }
        for dep in entry.deps {
            if Some(dep) == skip_dep {
                continue;
            }
            if let Some(slots) = self.dependents.get_mut(&dep) {
                slots.retain(|&s| s != slot);
                if slots.is_empty() {
                    self.dependents.remove(&dep);
                }
            }
        }
    }
}
