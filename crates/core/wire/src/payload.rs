//! Byte arrays that travel beside a message.
//!
//! In a message written with [`Payloads`] in its context, an array of at
//! least `PAYLOAD_MIN` bytes is not written into the message: it is moved to
//! the payloads, and the message refers to it by index. Reading the message
//! with its payloads in the context gives them back to the arrays that refer
//! to them, as they are. Fields opt in with `#[wire(with = "...")]`: `bytes`
//! for a `Vec<u8>`, `shared_bytes` for an `Arc<Vec<u8>>` and `pod` for a
//! `Vec` of plain values (vertices, indices). Without payloads in the
//! context the arrays are written in the message.
//!
//! An `Arc<Vec<u8>>` travels as itself (`Payload::Shared`), which an
//! instance on another thread of this process reads without a copy. On wasm
//! the payloads go to another instance, so each array is copied out of wasm
//! memory once, into the JS array the host transfers (`Payload::Host`); the
//! other instance reads them as the JS arrays they arrived in. Each field
//! copies its array into wasm memory, but for `pod::read_payload` and
//! `raw::read`, whose callers can keep it in JS. A decoded image can travel
//! as an `ImageBitmap` (`bitmap`), which only payloads carry.

use std::sync::Arc;

#[cfg(all(target_family = "wasm", feature = "js"))]
use crate::host_bitmap::HostBitmap;
#[cfg(all(target_family = "wasm", feature = "js"))]
use crate::host_bytes::HostBytes;

/// A payload as a message is read with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Payload {
    Bytes(Vec<u8>),
    /// Bytes that the writer shares.
    Shared(Arc<Vec<u8>>),
    /// A JS array, outside wasm memory.
    #[cfg(all(target_family = "wasm", feature = "js"))]
    Host(HostBytes),
    /// A decoded image, outside wasm memory.
    #[cfg(all(target_family = "wasm", feature = "js"))]
    Bitmap(HostBitmap),
}

impl Payload {
    /// The number of bytes: for a bitmap, of its RGBA8 texels.
    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Payload::Bytes(bytes) => bytes.len(),
            Payload::Shared(bytes) => bytes.len(),
            #[cfg(all(target_family = "wasm", feature = "js"))]
            Payload::Host(bytes) => bytes.len(),
            #[cfg(all(target_family = "wasm", feature = "js"))]
            Payload::Bitmap(bitmap) => 4 * bitmap.width() as usize * bitmap.height() as usize,
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bytes in wasm memory: a JS array's, copied, and shared bytes,
    /// copied unless this held the last reference. A bitmap has none.
    #[must_use]
    pub fn into_vec(self) -> Vec<u8> {
        match self {
            Payload::Bytes(bytes) => bytes,
            Payload::Shared(bytes) => Arc::unwrap_or_clone(bytes),
            #[cfg(all(target_family = "wasm", feature = "js"))]
            Payload::Host(bytes) => bytes.to_vec(),
            #[cfg(all(target_family = "wasm", feature = "js"))]
            Payload::Bitmap(_) => Vec::new(),
        }
    }

    /// The bytes in wasm memory, shared: a JS array's, copied. A bitmap has
    /// none.
    #[must_use]
    pub fn into_shared(self) -> Arc<Vec<u8>> {
        match self {
            Payload::Shared(bytes) => bytes,
            Payload::Bytes(bytes) => Arc::new(bytes),
            #[cfg(all(target_family = "wasm", feature = "js"))]
            payload @ (Payload::Host(_) | Payload::Bitmap(_)) => Arc::new(payload.into_vec()),
        }
    }
}

impl From<Vec<u8>> for Payload {
    fn from(bytes: Vec<u8>) -> Self {
        Payload::Bytes(bytes)
    }
}

/// The smallest array that travels as a payload.
pub(crate) const PAYLOAD_MIN: usize = 4096;

/// The payloads of one message, as a part of the context it is written or
/// read in: those written so far, or those not read yet.
#[derive(Debug, Default)]
pub struct Payloads(Vec<Option<Payload>>);

impl Payloads {
    /// The payloads of a message to write.
    #[must_use]
    pub fn new() -> Self {
        Payloads::default()
    }

    /// The payloads written.
    #[must_use]
    pub fn into_vec(self) -> Vec<Payload> {
        self.0.into_iter().flatten().collect()
    }
}

/// The payloads of a message to read.
impl From<Vec<Payload>> for Payloads {
    fn from(payloads: Vec<Payload>) -> Self {
        Payloads(payloads.into_iter().map(Some).collect())
    }
}

impl crate::Context for Payloads {
    fn provide<'a>(&'a mut self, request: &mut crate::Request<'a>) {
        request.give_mut(self);
    }
}

/// Moves the payload that `make` makes to the payloads in `w`'s context and
/// writes 1 and its index, or returns false without payloads in the context.
fn write_index(w: &mut crate::Writer<'_>, make: impl FnOnce() -> Payload) -> bool {
    let index = w.context_mut::<Payloads>().map(|Payloads(payloads)| {
        payloads.push(Some(make()));
        payloads.len() - 1
    });
    let Some(index) = index else {
        return false;
    };
    w.push(1);
    crate::write_varint(w, index as u64);
    true
}

/// Writes 0 and `bytes` in the message.
fn write_inline(bytes: &[u8], w: &mut crate::Writer<'_>) {
    w.push(0);
    crate::write_varint(w, bytes.len() as u64);
    w.extend_from_slice(bytes);
}

/// The payload of a copy of `bytes`.
#[cfg(not(all(target_family = "wasm", feature = "js")))]
fn copied(bytes: &[u8]) -> Payload {
    Payload::Bytes(bytes.to_vec())
}

/// The payload of a copy of `bytes`, in the JS array that the host
/// transfers.
#[cfg(all(target_family = "wasm", feature = "js"))]
fn copied(bytes: &[u8]) -> Payload {
    Payload::Host(HostBytes::from_slice(bytes))
}

/// Writes an array: 0 and the bytes in the message, or 1 and the index of
/// the payload it moved to.
fn write(bytes: &[u8], w: &mut crate::Writer<'_>) {
    if bytes.len() < PAYLOAD_MIN || !write_index(w, || copied(bytes)) {
        write_inline(bytes, w);
    }
}

/// Writes a shared array as `write` does, sharing it with the payload
/// rather than copying it, but on wasm with `js`.
fn write_shared(bytes: &Arc<Vec<u8>>, w: &mut crate::Writer<'_>) {
    #[cfg(all(target_family = "wasm", feature = "js"))]
    let payload = || copied(bytes);
    #[cfg(not(all(target_family = "wasm", feature = "js")))]
    let payload = || Payload::Shared(Arc::clone(bytes));
    if bytes.len() < PAYLOAD_MIN || !write_index(w, payload) {
        write_inline(bytes, w);
    }
}

/// Reads what `write` wrote.
fn read_payload(r: &mut crate::Reader<'_>) -> Option<Payload> {
    match r.byte()? {
        0 => {
            let len = r.length()?;
            Some(Payload::Bytes(r.take(len)?.to_vec()))
        }
        1 => {
            let index = r.varint()?;
            let payload =
                usize::try_from(index).ok().and_then(|index| r.context_mut::<Payloads>()?.0.get_mut(index)?.take());
            payload.or_else(|| r.fail("a payload the message doesn't have"))
        }
        _ => r.fail_tag(),
    }
}

/// Reads an array's bytes: not a bitmap.
fn read_bytes(r: &mut crate::Reader<'_>) -> Option<Payload> {
    match read_payload(r)? {
        #[cfg(all(target_family = "wasm", feature = "js"))]
        Payload::Bitmap(_) => r.fail("an image where bytes belong"),
        payload => Some(payload),
    }
}

fn read(r: &mut crate::Reader<'_>) -> Option<Vec<u8>> {
    read_bytes(r).map(Payload::into_vec)
}

/// A `Vec<u8>`.
pub mod bytes {
    pub fn write(bytes: &[u8], w: &mut crate::Writer<'_>) {
        super::write(bytes, w);
    }

    pub fn read(r: &mut crate::Reader<'_>) -> Option<Vec<u8>> {
        super::read(r)
    }
}

/// An `Arc<Vec<u8>>` (encoded tile data and images).
pub mod shared_bytes {
    use std::sync::Arc;

    pub fn write(bytes: &Arc<Vec<u8>>, w: &mut crate::Writer<'_>) {
        super::write_shared(bytes, w);
    }

    pub fn read(r: &mut crate::Reader<'_>) -> Option<Arc<Vec<u8>>> {
        super::read_bytes(r).map(super::Payload::into_shared)
    }

    /// An `Option<Arc<Vec<u8>>>`.
    pub mod option {
        use std::sync::Arc;

        #[expect(clippy::ref_option, reason = "`#[wire(with)]` passes the field by reference")]
        pub fn write(bytes: &Option<Arc<Vec<u8>>>, w: &mut crate::Writer<'_>) {
            match bytes {
                None => w.push(0),
                Some(bytes) => {
                    w.push(1);
                    super::write(bytes, w);
                }
            }
        }

        #[expect(clippy::option_option, reason = "a read that can fail, of an `Option`")]
        pub fn read(r: &mut crate::Reader<'_>) -> Option<Option<Arc<Vec<u8>>>> {
            match r.byte()? {
                0 => Some(None),
                1 => super::read(r).map(Some),
                _ => r.fail("invalid option"),
            }
        }
    }
}

/// An array as the payload it travels as, which its reader may keep in JS
/// on wasm (`Payload::Host`).
pub mod raw {
    use super::Payload;

    /// Writes `payload`'s bytes as `shared_bytes` writes them; a JS array
    /// travels as another reference to it.
    pub fn write(payload: &Payload, w: &mut crate::Writer<'_>) {
        match payload {
            Payload::Bytes(bytes) => super::write(bytes, w),
            Payload::Shared(bytes) => super::write_shared(bytes, w),
            #[cfg(all(target_family = "wasm", feature = "js"))]
            Payload::Host(bytes) => {
                if bytes.len() < super::PAYLOAD_MIN || !super::write_index(w, || Payload::Host(bytes.clone())) {
                    super::write_inline(&bytes.to_vec(), w);
                }
            }
            #[cfg(all(target_family = "wasm", feature = "js"))]
            Payload::Bitmap(_) => w.fail("an image where bytes belong".to_owned()),
        }
    }

    pub fn read(r: &mut crate::Reader<'_>) -> Option<Payload> {
        super::read_bytes(r)
    }
}

/// A decoded image in an `ImageBitmap`, which only travels as a payload:
/// without payloads in the context, it can't be written.
#[cfg(all(target_family = "wasm", feature = "js"))]
pub mod bitmap {
    use super::{HostBitmap, Payload};

    pub fn write(bitmap: &HostBitmap, w: &mut crate::Writer<'_>) {
        if !super::write_index(w, || Payload::Bitmap(bitmap.clone())) {
            w.fail("an image bitmap without payloads to travel in".to_owned());
        }
    }

    pub fn read(r: &mut crate::Reader<'_>) -> Option<HostBitmap> {
        match super::read_payload(r)? {
            Payload::Bitmap(bitmap) => Some(bitmap),
            _ => r.fail("bytes where an image bitmap belongs"),
        }
    }
}

/// A `Vec` of plain values, as their bytes.
pub mod pod {
    use super::Payload;

    pub fn write<T: bytemuck::Pod>(values: &[T], w: &mut crate::Writer<'_>) {
        super::write(bytemuck::cast_slice(values), w);
    }

    pub fn read<T: bytemuck::Pod>(r: &mut crate::Reader<'_>) -> Option<Vec<T>> {
        Some(match read_payload::<T>(r)? {
            #[cfg(all(target_family = "wasm", feature = "js"))]
            Payload::Host(bytes) => bytes.to_pod_vec(),
            bytes => bytemuck::pod_collect_to_vec(&bytes.into_vec()),
        })
    }

    /// The values' bytes as they arrived, a whole number of `T`s.
    pub fn read_payload<T: bytemuck::Pod>(r: &mut crate::Reader<'_>) -> Option<Payload> {
        let bytes = super::read_bytes(r)?;
        if !bytes.len().is_multiple_of(size_of::<T>()) {
            return r.fail("bytes that are not a whole number of values");
        }
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, crate::Wire)]
    struct Message {
        #[wire(with = "bytes")]
        small: Vec<u8>,
        #[wire(with = "bytes")]
        large: Vec<u8>,
        #[wire(with = "pod")]
        values: Vec<[u16; 2]>,
    }

    fn message() -> Message {
        Message { small: vec![1, 2, 3], large: vec![7; PAYLOAD_MIN], values: vec![[1, 2]; PAYLOAD_MIN] }
    }

    /// With payloads in the context, the large arrays travel beside the
    /// message; without, everything is in it.
    #[test]
    fn large_arrays_travel_beside_the_message() {
        let mut payloads = Payloads::new();
        let bytes = crate::to_vec_in(&message(), &mut payloads).unwrap();
        let payloads = payloads.into_vec();
        assert_eq!(payloads.len(), 2);
        assert!(bytes.len() < 32);
        let decoded: Message = crate::from_slice_in(&bytes, Payloads::from(payloads)).unwrap();
        assert_eq!(decoded, message());

        let inline = crate::to_vec(&message()).unwrap();
        assert!(inline.len() > 5 * PAYLOAD_MIN);
        assert_eq!(crate::from_slice::<Message>(&inline).unwrap(), message());
    }

    /// A message that refers to a payload it doesn't have is malformed.
    #[test]
    fn missing_payloads_are_errors() {
        let bytes = crate::to_vec_in(&message(), Payloads::new()).unwrap();
        assert!(crate::from_slice_in::<Message>(&bytes, Payloads::new()).is_err());
    }
}
