//! Files that a dynamic layer type loads and decodes on tile workers.
//!
//! A tile's bucket names the files its features draw with
//! ([`DrawResourceRef`]), and once the tile is on the render thread it holds a
//! [`LayerResource`] for each: one decoded value per layer type, plugin-defined
//! `kind`, and URL, which every tile that names the file shares.
//!
//! The tile store fetches each URL once through the map's `FileSource` and
//! decodes it once on `TileWorkers` (`Job::Resource`), which runs on worker
//! threads natively and on Web Workers in the browser. A decoder produces
//! wire-native output ([`DecodedResource`]): optional small layout bytes,
//! transferable byte buffers, and host-decoded RGBA8 images (using
//! `createImageBitmap` on Web Workers in the browser).
//!
//! A resource lives while a tile (or layer) holds it, so its decoded value
//! drops with the last holder.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mln_style::error::Error;
use parking_lot::Mutex;

use crate::layer::dynamic::DynamicLayerType;
use crate::storage::constants::{ASSET_PROTOCOL, FILE_PROTOCOL, MBTILES_PROTOCOL, PMTILES_PROTOCOL};
use crate::worker::worker_codec::fields::SharedLayoutResource;

/// Whether `url` names a local file or bundled asset.
pub(crate) fn reads_local_files(url: &str) -> bool {
    [ASSET_PROTOCOL, FILE_PROTOCOL, MBTILES_PROTOCOL, PMTILES_PROTOCOL]
        .iter()
        .any(|scheme| url.get(..scheme.len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case(scheme)))
}

/// One transferable binary buffer produced by a resource decoder.
#[derive(Clone, Debug, Default, PartialEq, Eq, mln_wire::Wire)]
pub struct DecodedBuffer {
    #[wire(with = "mln_wire::payload::bytes")]
    pub bytes: Vec<u8>,
}

/// One host-decoded RGBA8 image produced by a resource decoder.
#[derive(Clone, Debug, Default, PartialEq, Eq, mln_wire::Wire)]
pub struct DecodedImage {
    pub width: u32,
    pub height: u32,
    /// `true` for premultiplied alpha, `false` for straight alpha.
    pub premultiplied: bool,
    #[wire(with = "mln_wire::payload::bytes")]
    pub pixels: Vec<u8>,
}

/// Wire-native decoded output of a plugin resource, produced once on a worker.
#[derive(Clone, Debug, Default, PartialEq, Eq, mln_wire::Wire)]
pub struct DecodedResource {
    /// Optional small layout-only bytes read by tile layouts on workers.
    #[wire(with = "mln_wire::payload::bytes")]
    pub layout: Vec<u8>,
    /// Transferable draw buffers (e.g. vertex, index, or custom binary blobs).
    pub buffers: Vec<DecodedBuffer>,
    /// Host-decoded RGBA8 images (e.g. textures decoded via `createImageBitmap` on web).
    pub images: Vec<DecodedImage>,
}

/// One encoded image queued by a resource decoder for the host's image decoder.
#[derive(Clone, Debug)]
pub(crate) struct PendingImage {
    pub(crate) bytes: Vec<u8>,
    pub(crate) premultiplied: bool,
}

/// Builder filled by [`DynamicLayerHandler::decode_resource`](crate::layer::dynamic::DynamicLayerHandler::decode_resource)
/// on a worker.
#[derive(Debug, Default)]
pub struct ResourceDecodeBuilder {
    layout: Vec<u8>,
    buffers: Vec<DecodedBuffer>,
    pending_images: Vec<PendingImage>,
}

impl ResourceDecodeBuilder {
    /// Sets the small layout-only bytes delivered to tile layout workers.
    pub fn set_layout(&mut self, bytes: &[u8]) {
        self.layout.clear();
        self.layout.extend_from_slice(bytes);
    }

    /// Appends a transferable draw buffer and returns its 0-based index.
    pub fn add_buffer(&mut self, bytes: &[u8]) -> usize {
        let index = self.buffers.len();
        self.buffers.push(DecodedBuffer { bytes: bytes.to_vec() });
        index
    }

    /// Queues an encoded PNG, JPEG, or WebP image for host decoding (using
    /// `createImageBitmap` on Web Workers in the browser) and returns its
    /// 0-based image index.
    pub fn add_encoded_image(&mut self, bytes: &[u8], premultiplied: bool) -> usize {
        let index = self.pending_images.len();
        self.pending_images.push(PendingImage { bytes: bytes.to_vec(), premultiplied });
        index
    }

    pub(crate) fn into_parts(self) -> (DecodedResource, Vec<PendingImage>) {
        let decoded = DecodedResource { layout: self.layout, buffers: self.buffers, images: Vec::new() };
        (decoded, self.pending_images)
    }
}

/// One decoded resource of one layer type and format `kind`, shared by every
/// tile (or layer) that uses it.
pub struct LayerResource {
    layer_type: &'static DynamicLayerType,
    kind: u32,
    url: String,
    state: Mutex<ResourceState>,
    /// The store's revision at the resource's last change, which tells a
    /// tile's draws to remake what they made of it.
    revision: AtomicU64,
    /// The latest still-image request epoch that already received this
    /// resource's permanent failure event.
    reported_still: AtomicU64,
}

/// Compact wire-native layout data of a decoded plugin resource, shared
/// across tile layouts and sent once per worker instance.
#[derive(Clone, Debug, Default, PartialEq, Eq, mln_wire::Wire)]
pub struct LayoutResource {
    pub id: u64,
    pub bytes: Vec<u8>,
}

/// Identifies one layout resource dependency: a layer type name, format `kind`,
/// URL, and whether tile data named a local file (which is refused). Remote
/// URLs always have `refused = false` so style-authored and tile-derived
/// remote references share one key and one lookup.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, mln_wire::Wire)]
pub struct LayoutResourceKey {
    pub layer_type: String,
    pub kind: u32,
    pub url: String,
    pub refused: bool,
}

impl LayoutResourceKey {
    #[must_use]
    pub fn new(layer_type: impl Into<String>, kind: u32, url: impl Into<String>, from_tile_data: bool) -> Self {
        let url = url.into();
        let refused = from_tile_data && reads_local_files(&url);
        LayoutResourceKey { layer_type: layer_type.into(), kind, url, refused }
    }
}

/// Wire codec for `Resolved::layer_resources`: sends each `Arc<LayoutResource>`
/// once per worker instance via [`SharedLayoutResource`].
pub(crate) mod resolved_wire {
    use std::sync::Arc;

    use mln_style::collections::VecMap;
    use mln_wire::{Reader, Wire, Writer, shared};

    use super::{LayoutResource, LayoutResourceKey, SharedLayoutResource};

    pub(crate) fn write(map: &VecMap<LayoutResourceKey, Option<Arc<LayoutResource>>>, w: &mut Writer<'_>) {
        map.len().write(w);
        for (key, value) in map {
            key.write(w);
            match value {
                Some(resource) => {
                    true.write(w);
                    shared::write::<SharedLayoutResource>(resource, w);
                }
                None => false.write(w),
            }
        }
    }

    pub(crate) fn read(r: &mut Reader<'_>) -> Option<VecMap<LayoutResourceKey, Option<Arc<LayoutResource>>>> {
        let len = usize::read(r)?;
        let mut map = VecMap::new();
        for _ in 0..len {
            let key = LayoutResourceKey::read(r)?;
            let value = if bool::read(r)? { Some(shared::read::<SharedLayoutResource>(r)?) } else { None };
            map.insert(key, value);
        }
        Some(map)
    }
}

/// Where a [`LayerResource`] stands.
#[derive(Clone)]
pub enum ResourceState {
    Loading,
    /// Loaded and decoded. `id` names this load: a file loaded again after a
    /// failure gets a new one.
    Loaded {
        id: u64,
        value: Arc<DecodedResource>,
        layout: Arc<LayoutResource>,
    },
    /// The file failed to load or decode. `retry` is set when loading it
    /// again may work, as after a connection error.
    Failed {
        retry: bool,
        error: Error,
    },
}

impl std::fmt::Debug for LayerResource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LayerResource").field("kind", &self.kind).field("url", &self.url).finish_non_exhaustive()
    }
}

impl LayerResource {
    pub(crate) fn new(layer_type: &'static DynamicLayerType, kind: u32, url: String) -> Self {
        LayerResource {
            layer_type,
            kind,
            url,
            state: Mutex::new(ResourceState::Loading),
            revision: AtomicU64::new(0),
            reported_still: AtomicU64::new(0),
        }
    }

    pub(crate) fn layer_type(&self) -> &'static DynamicLayerType {
        self.layer_type
    }

    #[must_use]
    pub fn kind(&self) -> u32 {
        self.kind
    }

    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    #[must_use]
    pub fn state(&self) -> ResourceState {
        self.state.lock().clone()
    }

    /// The load's id and decoded value, once the file has loaded.
    #[must_use]
    pub fn loaded(&self) -> Option<(u64, Arc<DecodedResource>)> {
        match &*self.state.lock() {
            ResourceState::Loaded { id, value, .. } => Some((*id, Arc::clone(value))),
            ResourceState::Loading | ResourceState::Failed { .. } => None,
        }
    }

    /// The compact layout data, once the file has loaded.
    #[must_use]
    pub fn layout_resource(&self) -> Option<Arc<LayoutResource>> {
        match &*self.state.lock() {
            ResourceState::Loaded { layout, .. } => Some(Arc::clone(layout)),
            ResourceState::Loading | ResourceState::Failed { .. } => None,
        }
    }

    /// Whether the resource has loaded or failed.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        !matches!(*self.state.lock(), ResourceState::Loading)
    }

    pub(crate) fn revision(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    pub(crate) fn reported_still(&self) -> u64 {
        self.reported_still.load(Ordering::Relaxed)
    }

    pub(crate) fn set_reported_still(&self, epoch: u64) {
        self.reported_still.store(epoch, Ordering::Relaxed);
    }

    pub(crate) fn set_state(&self, state: ResourceState, revision: u64) {
        *self.state.lock() = state;
        self.revision.store(revision, Ordering::Relaxed);
    }
}

/// A file that a bucket's features draw with.
#[derive(Clone, Debug, Default, PartialEq, Eq, mln_wire::Wire)]
pub struct DrawResourceRef {
    pub kind: u32,
    pub url: String,
    /// Whether the URL can originate from untrusted tile feature data rather
    /// than style-authored literals.
    pub from_tile_data: bool,
}

/// The resources of a bucket's [`draw_resources`](crate::layer::dynamic::DynamicBucket::draw_resources),
/// at the same indexes, once its tile is on the render thread.
#[derive(Clone, Debug, Default)]
pub struct HeldResources(pub(crate) Vec<Arc<LayerResource>>);

impl HeldResources {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The resource at `index` of the bucket's draw resources.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&Arc<LayerResource>> {
        self.0.get(index)
    }

    /// Whether every resource has loaded or failed.
    #[must_use]
    pub fn are_settled(&self) -> bool {
        self.0.iter().all(|resource| resource.is_settled())
    }

    /// The latest revision of any of the resources: it changes whenever one
    /// of them loads or fails.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.0.iter().map(|resource| resource.revision()).max().unwrap_or(0)
    }
}

/// The paint resources held by a render layer for its declarative paint
/// resource properties (keyed by paint slot).
#[derive(Debug, Default)]
pub struct PaintResources {
    /// The paint slots that name a file, at the indexes of their refs and
    /// resources.
    slots: Vec<u32>,
    paint_refs: Vec<DrawResourceRef>,
    paint_held: HeldResources,
    /// Counts the changes of the files the layer holds.
    changes: u64,
}

impl PaintResources {
    /// The resource of the file that the paint property at `slot` names.
    #[must_use]
    pub fn get(&self, slot: u32) -> Option<&Arc<LayerResource>> {
        self.paint_held.get(self.slots.iter().position(|&held| held == slot)?)
    }

    /// Holds the files `wanted` names, by paint slot, through `hold`, unless
    /// they are those it holds already (and `retry` is false).
    pub(crate) fn update_paint(
        &mut self,
        wanted: Vec<(u32, DrawResourceRef)>,
        retry: bool,
        hold: impl FnOnce(&[DrawResourceRef]) -> HeldResources,
    ) {
        let (slots, refs): (Vec<u32>, Vec<DrawResourceRef>) = wanted.into_iter().unzip();
        let same = slots == self.slots && refs == self.paint_refs;
        if same && !retry {
            return;
        }
        self.paint_held = if refs.is_empty() { HeldResources::default() } else { hold(&refs) };
        if !same {
            self.slots = slots;
            self.paint_refs = refs;
            self.changes += 1;
        }
    }

    /// Releases every paint resource held for a hidden layer.
    pub(crate) fn clear(&mut self) {
        if self.slots.is_empty() {
            return;
        }
        self.slots.clear();
        self.paint_refs.clear();
        self.paint_held = HeldResources::default();
        self.changes += 1;
    }

    /// Whether every declarative paint resource property has loaded or failed.
    #[must_use]
    pub fn paint_settled(&self) -> bool {
        self.paint_held.are_settled()
    }

    /// Changes whenever the files change, or one of them loads or fails.
    #[must_use]
    pub fn revision(&self) -> (u64, u64) {
        (self.changes, self.paint_held.revision())
    }
}
