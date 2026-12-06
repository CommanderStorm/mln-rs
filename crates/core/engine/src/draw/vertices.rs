//! The vertices that draws bind from the context's store: a bucket's, which
//! a tile's draws share, and those a layer makes for its draws. Draws hold
//! them as [`VertexBuffer`]s. Dynamic vertices keep their bytes' storage
//! across uploads for the updates that replace them. Only the store makes
//! a handle, of the entries it adds, so its count is its entry's. An update
//! of dynamic vertices compares them with what their buffer holds, and the
//! upload after it writes only the bounding span that changed.

use std::ops::Range;
use std::rc::Rc;

use mln_gfx::gpu::{BufferId, BufferUsage, Gpu, GpuError};
#[cfg(target_family = "wasm")]
use mln_wire::host_bytes::HostBytes;

use crate::draw::buffer::Buffer;
use crate::draw::owned::Held;
use crate::draw::release::ReleaseQueue;
use crate::draw::resources::Device;
use crate::draw::store::{Shared, Store, VerticesKey};

/// Where the vertices' bytes are: in the vector of the alignment of their
/// type, which a vector of vertices moves into without a copy, or of
/// dynamic vertices in bytes.
enum VertexData {
    Bytes(Vec<u8>),
    Halves(Vec<u16>),
    Words(Vec<u32>),
    Doubles(Vec<u64>),
    /// Dynamic vertices' bytes, which the next upload writes: all of them
    /// to make their buffer, or once it is made, their `dirty` span.
    Dynamic(Vec<u8>),
    /// Dynamic vertices' bytes that the last upload wrote, whose storage the
    /// next update fills.
    Written(Vec<u8>),
    /// The bytes in the JS array they arrived in, which the upload writes
    /// from there.
    #[cfg(target_family = "wasm")]
    Host(HostBytes),
    /// Freed once in a buffer.
    Freed,
}

/// Vertices of the context's store: their bytes until an upload writes them
/// to a buffer, which frees them, and that buffer. Dynamic vertices take
/// updates, each new bytes of as many vertices, which the next upload
/// writes over the buffer's; their uploads keep their bytes' storage for
/// the next update to fill.
pub(crate) struct Vertices {
    /// The bytes the next upload writes; once it wrote them, `Freed`, or
    /// `Written` for dynamic vertices.
    data: VertexData,
    count: usize,
    vertex_size: usize,
    buffer: Option<Buffer>,
    /// The bounding byte span where dynamic vertices' bytes differ from their
    /// buffer's, which the next upload writes in one buffer write.
    dirty: Option<Range<usize>>,
}

/// The bytes of dynamic vertices that an update compares at once. A multiple
/// of 4, as buffer writes take.
const DIRTY_RUN: usize = 64;

/// Copies the changed bounding span of `from` into `to`, which is as long, and
/// widens `dirty` to cover it. Unchanged updates touch neither `to` nor `dirty`.
fn copy_changes(to: &mut [u8], from: &[u8], dirty: &mut Option<Range<usize>>) {
    let mut chunks = to.chunks(DIRTY_RUN).zip(from.chunks(DIRTY_RUN)).enumerate();
    let Some((first_idx, (first_to, _))) = chunks.find(|(_, (a, b))| a != b) else {
        return;
    };
    let start = first_idx * DIRTY_RUN;
    let end = match chunks.rev().find(|(_, (a, b))| a != b) {
        Some((last_idx, (last_to, _))) => last_idx * DIRTY_RUN + last_to.len(),
        None => start + first_to.len(),
    };
    to[start..end].copy_from_slice(&from[start..end]);
    *dirty = Some(match dirty.take() {
        Some(existing) => existing.start.min(start)..existing.end.max(end),
        None => start..end,
    });
}

impl VertexData {
    /// The data of `vertices`, moved.
    fn of<V: bytemuck::Pod>(vertices: Vec<V>) -> VertexData {
        use bytemuck::allocation::try_cast_vec;
        let moved = match align_of::<V>() {
            1 => try_cast_vec(vertices).map(VertexData::Bytes),
            2 => try_cast_vec(vertices).map(VertexData::Halves),
            4 => try_cast_vec(vertices).map(VertexData::Words),
            8 => try_cast_vec(vertices).map(VertexData::Doubles),
            _ => Err((bytemuck::PodCastError::AlignmentMismatch, vertices)),
        };
        moved.unwrap_or_else(|(_, vertices)| VertexData::Bytes(bytemuck::cast_slice(&vertices).to_vec()))
    }

    /// The bytes, while they are in wasm memory, to change.
    fn bytes_mut(&mut self) -> Option<&mut [u8]> {
        match self {
            VertexData::Bytes(bytes) => Some(bytes),
            VertexData::Halves(data) => Some(bytemuck::cast_slice_mut(data)),
            VertexData::Words(data) => Some(bytemuck::cast_slice_mut(data)),
            VertexData::Doubles(data) => Some(bytemuck::cast_slice_mut(data)),
            VertexData::Dynamic(bytes) => Some(bytes),
            #[cfg(target_family = "wasm")]
            VertexData::Host(_) => None,
            VertexData::Written(_) | VertexData::Freed => None,
        }
    }

    /// The bytes, while they are in wasm memory.
    fn bytes(&self) -> Option<&[u8]> {
        match self {
            VertexData::Bytes(bytes) => Some(bytes),
            VertexData::Halves(data) => Some(bytemuck::cast_slice(data)),
            VertexData::Words(data) => Some(bytemuck::cast_slice(data)),
            VertexData::Doubles(data) => Some(bytemuck::cast_slice(data)),
            VertexData::Dynamic(bytes) => Some(bytes),
            #[cfg(target_family = "wasm")]
            VertexData::Host(_) => None,
            VertexData::Written(_) | VertexData::Freed => None,
        }
    }
}

impl Vertices {
    /// `vertices`, moved.
    fn new<V: bytemuck::Pod>(vertices: Vec<V>) -> Vertices {
        let count = vertices.len();
        let data = VertexData::of(vertices);
        Vertices { data, count, vertex_size: size_of::<V>(), buffer: None, dirty: None }
    }

    /// Dynamic vertices of a copy of `vertices`.
    fn dynamic<V: bytemuck::Pod>(vertices: &[V]) -> Vertices {
        let data = VertexData::Dynamic(bytemuck::cast_slice(vertices).to_vec());
        Vertices { data, count: vertices.len(), vertex_size: size_of::<V>(), buffer: None, dirty: None }
    }

    /// The vertices of `vertex_size` bytes each in a JS array.
    #[cfg(target_family = "wasm")]
    fn from_host(bytes: HostBytes, vertex_size: usize) -> Vertices {
        debug_assert!(bytes.len().is_multiple_of(vertex_size.max(1)));
        let count = bytes.len() / vertex_size.max(1);
        Vertices { data: VertexData::Host(bytes), count, vertex_size, buffer: None, dirty: None }
    }

    /// The number of vertices, which stays once the upload freed them.
    #[must_use]
    pub(crate) fn count(&self) -> usize {
        self.count
    }

    /// The bytes a vertex takes.
    #[must_use]
    pub(crate) fn vertex_size(&self) -> usize {
        self.vertex_size
    }

    /// The bytes the vertices take.
    fn size(&self) -> usize {
        self.count() * self.vertex_size()
    }

    /// Whether the next upload writes the vertices: they are new, or
    /// updated since the last upload, which wrote their bytes. A draw bound
    /// before then binds them again, and its other attributes with them.
    #[must_use]
    pub(crate) fn needs_upload(&self) -> bool {
        !matches!(self.data, VertexData::Written(_) | VertexData::Freed)
    }

    /// The bytes of the vertices while they are in wasm memory.
    #[must_use]
    pub(crate) fn bytes(&self) -> &[u8] {
        self.data.bytes().unwrap_or_default()
    }

    /// Replaces the bytes of dynamic vertices with `bytes`, of as many
    /// vertices, which the next upload writes where they changed: vertices
    /// that the update leaves as their buffer holds them need no upload.
    /// Returns false, leaving the vertices be, for another number of bytes.
    fn update(&mut self, bytes: &[u8]) -> bool {
        if bytes.len() != self.size() {
            return false;
        }
        match &mut self.data {
            // What the buffer holds.
            VertexData::Written(storage) => {
                copy_changes(storage, bytes, &mut self.dirty);
                if self.dirty.is_some() {
                    self.data = VertexData::Dynamic(std::mem::take(storage));
                }
            }
            // What the buffer holds but in the dirty span.
            VertexData::Dynamic(pending) if self.buffer.is_some() => copy_changes(pending, bytes, &mut self.dirty),
            data => match data.bytes_mut() {
                Some(data) => data.copy_from_slice(bytes),
                None => self.data = VertexData::Bytes(bytes.to_vec()),
            },
        }
        true
    }

    /// Makes the next upload write all of dynamic vertices' bytes over their
    /// buffer, whose writes so far the GPU may not have taken.
    fn write_all_again(&mut self) {
        if self.buffer.is_some() {
            match &mut self.data {
                VertexData::Written(bytes) => {
                    let len = bytes.len();
                    self.dirty = (len > 0).then_some(0..len);
                    self.data = VertexData::Dynamic(std::mem::take(bytes));
                }
                VertexData::Dynamic(bytes) => {
                    let len = bytes.len();
                    self.dirty = (len > 0).then_some(0..len);
                }
                _ => {}
            }
        }
    }

    /// Frees the bytes, which the upload wrote, or keeps those of dynamic
    /// vertices for the next update.
    fn written(&mut self) {
        self.dirty = None;
        self.data = match std::mem::replace(&mut self.data, VertexData::Freed) {
            VertexData::Dynamic(bytes) | VertexData::Written(bytes) => VertexData::Written(bytes),
            _ => VertexData::Freed,
        };
    }

    /// The buffer of the vertices of `gpu` through `device`: made of them
    /// by the first upload, and written over by the upload after an update,
    /// each of which frees their bytes, or keeps dynamic vertices' for the
    /// next update; `None` where there are none.
    fn upload(&mut self, gpu: &mut dyn Gpu, device: &mut Device) -> Result<Option<BufferId>, GpuError> {
        if let Some(buffer) = &self.buffer {
            let id = buffer.id();
            if let VertexData::Dynamic(bytes) = &self.data {
                if let Some(range) = self.dirty.clone() {
                    let changed =
                        bytes.get(range.clone()).ok_or(GpuError::Invalid("a dirty range out of bounds".to_owned()))?;
                    device.write_at(gpu, buffer, range.start, changed)?;
                }
                self.written();
            } else if let Some(bytes) = self.data.bytes() {
                device.write(gpu, buffer, bytes)?;
                self.written();
            }
            return Ok(Some(id));
        }
        let size = self.size();
        if size == 0 {
            self.written();
            return Ok(None);
        }
        let buffer = match &self.data {
            #[cfg(target_family = "wasm")]
            VertexData::Host(bytes) => device.buffer_from_host(gpu, BufferUsage::Vertex, bytes)?,
            data => {
                let Some(bytes) = data.bytes() else {
                    debug_assert!(false, "vertices without data or a buffer");
                    return Err(GpuError::Invalid("vertices without data or a buffer".to_owned()));
                };
                device.buffer(gpu, BufferUsage::Vertex, &bytes[..size])?
            }
        };
        let id = buffer.id();
        self.buffer = Some(buffer);
        self.written();
        Ok(Some(id))
    }
}

/// The context's store of the vertices that draws bind, which their
/// handles keep while they last.
#[derive(Default)]
pub(crate) struct VertexStore(Store<VerticesKey, Vertices>);

impl VertexStore {
    /// Keeps `vertices` while a clone of the returned handle lasts, whose
    /// key goes to `queue` once the last clone drops.
    pub(crate) fn add<V: bytemuck::Pod>(&mut self, vertices: Vec<V>, queue: &Rc<ReleaseQueue>) -> VertexBuffer {
        self.insert(Vertices::new(vertices), queue)
    }

    /// Keeps a copy of `vertices` as dynamic vertices, which the holder of
    /// the returned handle updates ([`update`](Self::update)), as
    /// [`add`](Self::add) does.
    pub(crate) fn add_dynamic<V: bytemuck::Pod>(&mut self, vertices: &[V], queue: &Rc<ReleaseQueue>) -> VertexBuffer {
        self.insert(Vertices::dynamic(vertices), queue)
    }

    /// Keeps the vertices of the type `V` in the JS array `bytes`, as
    /// [`add`](Self::add) does.
    #[cfg(target_family = "wasm")]
    pub(crate) fn add_host<V: bytemuck::Pod>(&mut self, bytes: HostBytes, queue: &Rc<ReleaseQueue>) -> VertexBuffer {
        self.insert(Vertices::from_host(bytes, size_of::<V>()), queue)
    }

    fn insert(&mut self, vertices: Vertices, queue: &Rc<ReleaseQueue>) -> VertexBuffer {
        let count = vertices.count();
        VertexBuffer { handle: self.0.add(vertices, queue), count }
    }

    /// The vertices of `shared`.
    pub(crate) fn get(&self, shared: &VertexBuffer) -> Option<&Vertices> {
        self.0.get(&shared.handle)
    }

    /// Whether the store has the vertices `key`.
    #[cfg(test)]
    pub(crate) fn contains(&self, key: VerticesKey) -> bool {
        self.0.contains(key)
    }

    /// Replaces the vertices of `buffer` with a copy of `data`, as many,
    /// as [`Vertices::update`] does.
    pub(crate) fn update<V: bytemuck::Pod>(&mut self, buffer: &VertexBuffer, data: &[V]) -> bool {
        let Some(entry) = self.0.get_mut(&buffer.handle) else {
            return false;
        };
        debug_assert_eq!(entry.vertex_size(), size_of::<V>());
        entry.update(bytemuck::cast_slice(data))
    }

    /// The buffer of the vertices of `shared`, as [`Vertices::upload`]
    /// makes it.
    pub(crate) fn upload(
        &mut self,
        gpu: &mut dyn Gpu,
        device: &mut Device,
        shared: &VertexBuffer,
    ) -> Result<Option<BufferId>, GpuError> {
        self.0.get_mut(&shared.handle).ok_or(GpuError::UnknownId("vertices"))?.upload(gpu, device)
    }

    /// Makes the next uploads of the dynamic vertices write all their bytes
    /// over their buffers, after a submission that failed, which may have
    /// dropped the writes before it: an update compares with what the
    /// buffers held.
    pub(crate) fn write_dynamic_again(&mut self) {
        self.0.values_mut().for_each(Vertices::write_all_again);
    }

    /// Takes out the vertices `key`, whose last handle dropped.
    pub(crate) fn remove(&mut self, key: VerticesKey) -> Option<Vertices> {
        self.0.remove(key)
    }

    /// Drops every entry.
    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

/// A buffer of vertices that meshes read ([`VertexBinding`]), with their
/// count. It stays while a clone does; clones are the same buffer, and
/// handles are equal where they are.
///
/// [`VertexBinding`]: crate::draw::VertexBinding
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexBuffer {
    handle: Shared<VerticesKey>,
    count: usize,
}

impl VertexBuffer {
    /// What geometry made of the vertices holds.
    pub(crate) fn held(&self) -> Held {
        Held::Vertices(self.handle.clone())
    }

    /// The entry's key in the store.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn key(&self) -> VerticesKey {
        self.handle.key()
    }

    /// The number of vertices.
    #[must_use]
    pub fn count(&self) -> usize {
        self.count
    }
}
