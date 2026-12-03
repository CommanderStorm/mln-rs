//! Resource ids that only the map that made them takes.

use std::marker::PhantomData;
use std::sync::atomic::{AtomicU32, Ordering};

use slotmap::{DefaultKey, Key as _, KeyData};

use super::GpuError;

/// What an id is made of: its slot and the slot's version, and a tag of the
/// [`SlotMap`] that made it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct IdData {
    slot: KeyData,
    map: u32,
}

/// An id that a [`SlotMap`] hands out.
pub trait Id: Copy {
    /// The resource kind name used in [`GpuError::UnknownId`] and
    /// [`GpuError::InUse`].
    const KIND: &'static str;

    fn from_data(data: IdData) -> Self;
    fn data(self) -> IdData;
}

macro_rules! ids {
    ($($(#[$attribute:meta])* $name:ident => $kind:literal;)*) => {$(
        $(#[$attribute])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(IdData);

        impl Id for $name {
            const KIND: &'static str = $kind;

            fn from_data(data: IdData) -> $name {
                $name(data)
            }

            fn data(self) -> IdData {
                self.0
            }
        }
    )*};
}

ids! {
    /// A buffer a [`Gpu`](super::Gpu) owns.
    BufferId => "buffer";
    /// A texture a [`Gpu`](super::Gpu) owns.
    TextureId => "texture";
    /// A sampler a [`Gpu`](super::Gpu) owns.
    SamplerId => "sampler";
    /// A compiled program a [`Gpu`](super::Gpu) owns.
    ShaderId => "shader";
    /// A render pipeline a [`Gpu`](super::Gpu) owns.
    PipelineId => "pipeline";
    /// The buffers and textures a shader's draws bind, which a [`Gpu`](super::Gpu) owns.
    BindingsId => "bindings";
    /// The vertex and index buffers draws read, which a [`Gpu`](super::Gpu) owns.
    GeometryId => "geometry";
    /// A copy of a texture's texels out of a [`Gpu`](super::Gpu), which [`take_readback`](super::Gpu::take_readback) reads.
    ReadbackId => "readback";
}

/// Any id, which [`Gpu::destroy`](super::Gpu::destroy) takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResourceId {
    Buffer(BufferId),
    Texture(TextureId),
    Sampler(SamplerId),
    Shader(ShaderId),
    Pipeline(PipelineId),
    Bindings(BindingsId),
    Geometry(GeometryId),
    Readback(ReadbackId),
}

impl ResourceId {
    /// The resource kind name used in [`GpuError::UnknownId`] and
    /// [`GpuError::InUse`].
    #[must_use]
    pub const fn kind(self) -> &'static str {
        match self {
            ResourceId::Buffer(_) => BufferId::KIND,
            ResourceId::Texture(_) => TextureId::KIND,
            ResourceId::Sampler(_) => SamplerId::KIND,
            ResourceId::Shader(_) => ShaderId::KIND,
            ResourceId::Pipeline(_) => PipelineId::KIND,
            ResourceId::Bindings(_) => BindingsId::KIND,
            ResourceId::Geometry(_) => GeometryId::KIND,
            ResourceId::Readback(_) => ReadbackId::KIND,
        }
    }
}

macro_rules! resource_ids {
    ($($name:ident($id:ident),)*) => {$(
        impl From<$id> for ResourceId {
            fn from(id: $id) -> ResourceId {
                ResourceId::$name(id)
            }
        }
    )*};
}

resource_ids! {
    Buffer(BufferId),
    Texture(TextureId),
    Sampler(SamplerId),
    Shader(ShaderId),
    Pipeline(PipelineId),
    Bindings(BindingsId),
    Geometry(GeometryId),
    Readback(ReadbackId),
}

/// A [`slotmap::SlotMap`] wrapper that tags keys with a per-map identifier.
///
/// Lookups using a key from a different `SlotMap` instance return `None`, behaving the same as removed keys.
/// [`Gpu`](super::Gpu) stores each resource type in its own `SlotMap` so that passing an ID from another backend fails with [`GpuError::UnknownId`](super::GpuError::UnknownId).
pub struct SlotMap<K, V> {
    map: slotmap::SlotMap<DefaultKey, V>,
    tag: u32,
    key: PhantomData<fn(K) -> K>,
}

impl<K: Id, V> SlotMap<K, V> {
    /// An empty map, with a tag of its own.
    #[must_use]
    pub fn with_key() -> SlotMap<K, V> {
        static NEXT_MAP: AtomicU32 = AtomicU32::new(0);

        let map = slotmap::SlotMap::with_key();
        let tag = NEXT_MAP.fetch_add(1, Ordering::Relaxed);
        SlotMap { map, tag, key: PhantomData }
    }

    /// The slot of `key`, if this map made it.
    fn slot(&self, key: K) -> Option<DefaultKey> {
        let data = key.data();
        (data.map == self.tag).then(|| data.slot.into())
    }

    pub fn insert(&mut self, value: V) -> K {
        let slot = self.map.insert(value);
        K::from_data(IdData { slot: slot.data(), map: self.tag })
    }

    pub fn get(&self, key: K) -> Option<&V> {
        self.map.get(self.slot(key)?)
    }

    pub fn get_mut(&mut self, key: K) -> Option<&mut V> {
        let slot = self.slot(key)?;
        self.map.get_mut(slot)
    }

    /// The entry for `key`, or [`GpuError::UnknownId`] naming `K::KIND`.
    pub fn require(&self, key: K) -> Result<&V, GpuError> {
        self.get(key).ok_or(GpuError::UnknownId(K::KIND))
    }

    /// The mutable entry for `key`, or [`GpuError::UnknownId`] naming `K::KIND`.
    pub fn require_mut(&mut self, key: K) -> Result<&mut V, GpuError> {
        self.get_mut(key).ok_or(GpuError::UnknownId(K::KIND))
    }

    /// Fails with [`GpuError::UnknownId`] if `key` isn't in this map.
    pub fn check(&self, key: K) -> Result<(), GpuError> {
        if self.contains_key(key) { Ok(()) } else { Err(GpuError::UnknownId(K::KIND)) }
    }

    pub fn contains_key(&self, key: K) -> bool {
        self.get(key).is_some()
    }

    pub fn remove(&mut self, key: K) -> Option<V> {
        let slot = self.slot(key)?;
        self.map.remove(slot)
    }

    /// Removes and returns the entry for `key`, or [`GpuError::UnknownId`]
    /// naming `K::KIND`.
    pub fn take(&mut self, key: K) -> Result<V, GpuError> {
        self.remove(key).ok_or(GpuError::UnknownId(K::KIND))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }

    /// Removes every entry, and returns them.
    pub fn drain(&mut self) -> impl Iterator<Item = (K, V)> + '_ {
        let tag = self.tag;
        self.map.drain().map(move |(slot, value)| (K::from_data(IdData { slot: slot.data(), map: tag }), value))
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.map.values()
    }
}

impl<K: Id, V> Default for SlotMap<K, V> {
    fn default() -> SlotMap<K, V> {
        SlotMap::with_key()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_finds_only_its_own_ids() {
        let mut first: SlotMap<BufferId, &str> = SlotMap::with_key();
        let mut second: SlotMap<BufferId, &str> = SlotMap::with_key();
        let a = first.insert("a");
        let b = second.insert("b");
        assert_eq!(first.get(a), Some(&"a"));
        assert_eq!(first.get(b), None, "the first slot of another map");
        assert_eq!(second.remove(a), None);
        assert_eq!(second.get(b), Some(&"b"));
        assert_eq!(first.get(BufferId::default()), None);
        assert_eq!(first.remove(a), Some("a"));
        assert_eq!(first.get(a), None);
    }
}
