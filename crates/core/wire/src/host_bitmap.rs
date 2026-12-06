//! Decoded images that stay in a JS `ImageBitmap`, outside wasm memory.
//!
//! The browser decodes a raster tile into an `ImageBitmap`, which a tile
//! worker transfers to the map's instance as a payload
//! ([`payload`](crate::payload)), and a texture uploads from there
//! (`GPUQueue.copyExternalImageToTexture`, or `texSubImage2D` in WebGL2)
//! without its texels ever entering wasm memory.
//!
//! Like [`HostBytes`](crate::host_bytes::HostBytes), a `HostBitmap` is a key
//! into a table of its thread, so that the tiles that hold it can be `Send`
//! and `Sync`. Its clones share the bitmap, which the last of them closes,
//! freeing its texels at once rather than when the garbage collector finds
//! it.

use std::cell::Cell;
use std::sync::Arc;

use crate::hash::HashMap;

thread_local! {
    #[expect(clippy::disallowed_types, reason = "thread-local !Send JS ImageBitmap table on single-threaded wasm32")]
    static BITMAPS: std::cell::RefCell<HashMap<u64, web_sys::ImageBitmap>> = std::cell::RefCell::default();
    static NEXT_KEY: Cell<u64> = const { Cell::new(0) };
}

/// A decoded image in an `ImageBitmap`, which lives as long as one of the
/// clones of this does, or until it is [transferred](Self::take).
#[derive(Clone)]
pub struct HostBitmap(Arc<Key>);

struct Key {
    key: u64,
    width: u32,
    height: u32,
}

impl HostBitmap {
    #[must_use]
    pub fn new(bitmap: web_sys::ImageBitmap) -> Self {
        let key = NEXT_KEY.with(|next| next.replace(next.get() + 1));
        let (width, height) = (bitmap.width(), bitmap.height());
        BITMAPS.with(|bitmaps| bitmaps.borrow_mut().insert(key, bitmap));
        HostBitmap(Arc::new(Key { key, width, height }))
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.0.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.0.height
    }

    /// The bitmap, or `None` on a thread other than the one that made it, or
    /// once it was taken.
    #[must_use]
    pub fn bitmap(&self) -> Option<web_sys::ImageBitmap> {
        BITMAPS.with(|bitmaps| bitmaps.borrow().get(&self.0.key).cloned())
    }

    /// Takes the bitmap out, to transfer it to another instance: every clone
    /// then has none, and none closes it.
    #[must_use]
    pub fn take(self) -> Option<web_sys::ImageBitmap> {
        BITMAPS.with(|bitmaps| bitmaps.borrow_mut().remove(&self.0.key))
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        // The table can be gone already when this drops as a thread exits.
        let bitmap = BITMAPS.try_with(|bitmaps| bitmaps.borrow_mut().remove(&self.key)).ok().flatten();
        if let Some(bitmap) = bitmap {
            bitmap.close();
        }
    }
}

impl PartialEq for HostBitmap {
    /// Whether both are clones of one bitmap.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for HostBitmap {}

impl std::fmt::Debug for HostBitmap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostBitmap").field("width", &self.0.width).field("height", &self.0.height).finish()
    }
}
