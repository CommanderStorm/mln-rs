//! CPU-mirrored multi-window ring for host-visible uniform and storage buffers.
//!
//! Backends that write uniform and storage buffers directly from the CPU into
//! mapped memory allocate one window per batch that may be in flight, so the
//! CPU updates the window of the batch being recorded while the GPU reads the
//! other windows. [`BufferWindows`] holds a buffer's CPU mirror and per-window
//! currency bitmask; [`WindowRing`] tracks the open batch window and the
//! buffers whose other windows still need to catch up.

use super::BufferId;

/// A uniform or storage buffer's CPU mirror and per-window currency mask.
pub struct BufferWindows {
    contents: Vec<u8>,
    /// The bytes from the start of one window to the next in GPU memory.
    stride: u64,
    /// Bit `i` is set when window `i` in GPU memory holds `contents`.
    current: u32,
}

impl BufferWindows {
    /// The bytes from the start of one window to the next in GPU memory.
    #[must_use]
    pub fn stride(&self) -> u64 {
        self.stride
    }

    /// Whether `contents` already holds `data` at `offset`.
    #[must_use]
    pub fn matches(&self, offset: usize, data: &[u8]) -> bool {
        self.contents[offset..offset + data.len()] == *data
    }
}

/// Coordinates a ring of `count` buffer windows across batches.
pub struct WindowRing {
    count: usize,
    /// The serial of the batch whose window is open, and its window index.
    open: (u64, usize),
    /// Buffers whose windows do not all hold their latest contents.
    stale: Vec<BufferId>,
}

/// Passed to the callback of [`WindowRing::activate`] for each stale buffer.
pub struct WindowSync {
    window: usize,
    all: u32,
    still_stale: bool,
}

impl WindowSync {
    /// Brings `windows`'s copy of the activated window up to date if stale,
    /// calling `write(gpu_byte_offset, bytes)` with the bytes to copy into
    /// host-visible memory.
    pub fn sync(&mut self, windows: &mut BufferWindows, write: impl FnOnce(usize, &[u8])) {
        let bit = 1u32 << self.window;
        if windows.current & bit == 0 {
            write(self.window * windows.stride as usize, &windows.contents);
            windows.current |= bit;
        }
        self.still_stale = windows.current != self.all;
    }
}

impl WindowRing {
    /// A ring of `count` windows (clamped to `1..=32`).
    #[must_use]
    pub fn new(count: usize) -> WindowRing {
        WindowRing { count: count.clamp(1, u32::BITS as usize), open: (0, 0), stale: Vec::new() }
    }

    /// The number of windows in the ring.
    #[must_use]
    pub fn count(&self) -> usize {
        self.count
    }

    /// The window index of the currently open batch.
    #[must_use]
    pub fn current_window(&self) -> usize {
        self.open.1
    }

    /// Creates a zero-initialized [`BufferWindows`] of `size` bytes whose
    /// per-window stride is rounded up to `alignment`. All windows start
    /// marked current (the caller zeroes the GPU allocation across all
    /// `stride * count` bytes).
    #[must_use]
    pub fn new_buffer(&self, size: u64, alignment: u64) -> BufferWindows {
        let stride = size.next_multiple_of(alignment.max(1));
        BufferWindows { contents: vec![0; size as usize], stride, current: self.all_mask() }
    }

    /// The window index if batch `serial` already has its window open.
    #[must_use]
    pub fn opened(&self, serial: u64) -> Option<usize> {
        (self.open.0 == serial).then_some(self.open.1)
    }

    /// The earlier batch serial that must finish before batch `serial` may
    /// overwrite its window, or `None` when the window has not been used yet.
    #[must_use]
    pub fn wait_serial(&self, serial: u64) -> Option<u64> {
        let count = self.count as u64;
        (serial > count).then(|| serial - count)
    }

    /// Activates the window for batch `serial` after the caller has waited for
    /// [`wait_serial`](Self::wait_serial). Visits every buffer with stale
    /// windows; buffers whose callback does not call [`WindowSync::sync`]
    /// (e.g. destroyed buffers) are pruned from the stale list.
    pub fn activate(&mut self, serial: u64, mut visit: impl FnMut(BufferId, &mut WindowSync)) -> usize {
        let window = (serial % self.count as u64) as usize;
        let all = self.all_mask();
        self.stale.retain(|&id| {
            let mut sync = WindowSync { window, all, still_stale: false };
            visit(id, &mut sync);
            sync.still_stale
        });
        self.open = (serial, window);
        window
    }

    /// Updates `windows` with `data` at `offset` for the open `window`,
    /// invoking `write(gpu_byte_offset, bytes)` with either the written range
    /// (when `window` already held the rest of `contents`) or the entire
    /// buffer (when `window` was stale), and records `id` as stale if other
    /// windows now lag behind.
    pub fn write(
        &mut self,
        id: BufferId,
        windows: &mut BufferWindows,
        window: usize,
        offset: usize,
        data: &[u8],
        write: impl FnOnce(usize, &[u8]),
    ) {
        let end = offset + data.len();
        windows.contents[offset..end].copy_from_slice(data);
        let bit = 1u32 << window;
        let (start, end) = if windows.current & bit != 0 { (offset, end) } else { (0, windows.contents.len()) };
        write(window * windows.stride as usize + start, &windows.contents[start..end]);
        if self.count > 1 && windows.current == self.all_mask() {
            self.stale.push(id);
        }
        windows.current = bit;
    }

    fn all_mask(&self) -> u32 {
        u32::MAX >> (u32::BITS - self.count as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::SlotMap;

    #[test]
    fn two_window_ring_catches_up_and_prunes_stale_buffers() {
        let mut ring = WindowRing::new(2);
        let mut buffers: SlotMap<BufferId, (Vec<u8>, BufferWindows)> = SlotMap::with_key();
        let make = |ring: &WindowRing, buffers: &mut SlotMap<BufferId, (Vec<u8>, BufferWindows)>| {
            let win = ring.new_buffer(16, 256);
            let gpu = vec![0u8; win.stride() as usize * ring.count()];
            buffers.insert((gpu, win))
        };
        let a = make(&ring, &mut buffers);
        let b = make(&ring, &mut buffers);

        assert_eq!(ring.wait_serial(1), None);
        assert_eq!(ring.wait_serial(2), None);
        assert_eq!(ring.wait_serial(3), Some(1));

        // Batch 1 opens window 1 and writes a[4..8].
        let w1 = ring.activate(1, |_, _| {});
        assert_eq!(w1, 1);
        assert_eq!(ring.opened(1), Some(1));
        {
            let (gpu, win) = buffers.get_mut(a).unwrap();
            assert!(!win.matches(4, &[1, 2, 3, 4]));
            let mut written = None;
            ring.write(a, win, w1, 4, &[1, 2, 3, 4], |at, bytes| {
                written = Some((at, bytes.to_vec()));
                gpu[at..at + bytes.len()].copy_from_slice(bytes);
            });
            assert_eq!(written, Some((256 + 4, vec![1, 2, 3, 4])), "current window writes only delta");
            assert!(win.matches(4, &[1, 2, 3, 4]));
        }
        // Write b in batch 1, then destroy b before batch 2.
        {
            let (gpu, win) = buffers.get_mut(b).unwrap();
            ring.write(b, win, w1, 0, &[9, 9, 9, 9], |at, bytes| gpu[at..at + bytes.len()].copy_from_slice(bytes));
        }
        buffers.remove(b);

        // Batch 2 opens window 0: copies all of `a` into window 0 and prunes `b`.
        let mut synced = Vec::new();
        let w2 = ring.activate(2, |id, sync| {
            if let Some((gpu, win)) = buffers.get_mut(id) {
                sync.sync(win, |at, bytes| {
                    synced.push((id, at, bytes.len()));
                    gpu[at..at + bytes.len()].copy_from_slice(bytes);
                });
            }
        });
        assert_eq!(w2, 0);
        assert_eq!(synced, [(a, 0, 16)]);
        let (gpu, _) = buffers.get(a).unwrap();
        assert_eq!(&gpu[0..16], &gpu[256..272]);

        // Batch 3 opens window 1: `a` is clean across all windows, nothing to sync.
        let mut synced_again = false;
        ring.activate(3, |_, _| synced_again = true);
        assert!(!synced_again);
    }

    #[test]
    fn writing_into_stale_window_uploads_full_mirror() {
        let mut ring = WindowRing::new(3);
        let mut buffers: SlotMap<BufferId, BufferWindows> = SlotMap::with_key();
        let id = buffers.insert(ring.new_buffer(12, 64));

        // Batch 1 writes window 1 -> windows 0 and 2 become stale.
        let w1 = ring.activate(1, |_, _| {});
        let win = buffers.get_mut(id).unwrap();
        ring.write(id, win, w1, 0, &[1, 2, 3, 4], |_, _| {});

        // Without activating window 2 (simulating a direct write into a stale window):
        let mut written = None;
        ring.write(id, win, 2, 8, &[5, 6, 7, 8], |at, bytes| written = Some((at, bytes.to_vec())));
        assert_eq!(written, Some((128, vec![1, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8])));
    }
}
