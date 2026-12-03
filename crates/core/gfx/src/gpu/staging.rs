//! Staging memory that the copies of buffer and texture writes read: pages
//! that a batch's writes take room in, reused once the batch finishes.

/// The size of a page. A larger write takes memory of its own, which goes
/// once its batch finishes.
const STAGING_PAGE: u64 = 2 << 20;

/// The finished pages kept for later batches. The rest go, so a burst of
/// writes doesn't keep its memory.
const KEPT: usize = 2;

struct Page<M> {
    memory: M,
    size: u64,
    /// The bytes taken by the batch that `serial` names.
    taken: u64,
    /// The last batch whose writes took room in the page.
    serial: u64,
}

/// A backend's staging memory `M`, by the serial of the batch of GPU work
/// that reads it. Batches finish in the order of their serials.
pub struct StagingPages<M> {
    /// The pages, the last the one the latest write took room in.
    pages: Vec<Page<M>>,
}

impl<M> Default for StagingPages<M> {
    fn default() -> Self {
        StagingPages { pages: Vec::new() }
    }
}

impl<M> StagingPages<M> {
    /// Room for `size` bytes, at a multiple of `alignment`, for the batch
    /// `serial`, once the batches up to `completed` have finished: memory
    /// and the offset in it. `new` makes memory of the size it's given.
    ///
    /// # Errors
    ///
    /// As `new` fails.
    pub fn take<E>(
        &mut self,
        serial: u64,
        completed: u64,
        size: u64,
        alignment: u64,
        new: impl FnOnce(u64) -> Result<M, E>,
    ) -> Result<(&mut M, u64), E> {
        let fits = |page: &Page<M>| page.taken.next_multiple_of(alignment) + size <= page.size;
        if !self.pages.last().is_some_and(|page| page.serial == serial && fits(page)) {
            // Only standard pages, so that later batches don't keep a larger
            // write's memory from `trim`.
            let reusable = self
                .pages
                .iter()
                .position(|page| page.serial <= completed && page.size == STAGING_PAGE && size <= STAGING_PAGE);
            let page = if let Some(index) = reusable {
                Page { taken: 0, serial, ..self.pages.swap_remove(index) }
            } else {
                let size = size.max(STAGING_PAGE);
                Page { memory: new(size)?, size, taken: 0, serial }
            };
            self.pages.push(page);
        }
        let last = self.pages.len() - 1;
        let page = &mut self.pages[last];
        let offset = page.taken.next_multiple_of(alignment);
        page.taken = offset + size;
        Ok((&mut page.memory, offset))
    }

    /// Gives `free` the memory of the batches up to `completed` past what
    /// later batches reuse.
    pub fn trim(&mut self, completed: u64, mut free: impl FnMut(M)) {
        let mut kept = 0;
        let finished = self.pages.extract_if(.., |page| {
            if page.serial > completed {
                return false;
            }
            let keep = page.size == STAGING_PAGE && kept < KEPT;
            kept += usize::from(keep);
            !keep
        });
        finished.for_each(|page| free(page.memory));
    }

    /// Gives `free` every page, once no batch reads them.
    pub fn free(&mut self, free: impl FnMut(M)) {
        self.pages.drain(..).map(|page| page.memory).for_each(free);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Memory named by the order it was made in.
    fn take(pages: &mut StagingPages<usize>, made: &mut usize, serial: u64, completed: u64, size: u64) -> (usize, u64) {
        let (memory, offset) = pages
            .take(serial, completed, size, 16, |_| {
                *made += 1;
                Ok::<_, ()>(*made)
            })
            .unwrap();
        (*memory, offset)
    }

    #[test]
    fn writes_share_a_page_within_a_batch_and_reuse_it_after() {
        let mut pages = StagingPages::default();
        let mut made = 0;
        assert_eq!(take(&mut pages, &mut made, 1, 0, 10), (1, 0));
        assert_eq!(take(&mut pages, &mut made, 1, 0, 10), (1, 16), "after the first, aligned");
        assert_eq!(take(&mut pages, &mut made, 1, 0, STAGING_PAGE), (2, 0), "past the room left");
        assert_eq!(take(&mut pages, &mut made, 2, 0, 10), (3, 0), "batch 1's pages are in flight");
        assert_eq!(take(&mut pages, &mut made, 3, 1, 10), (1, 0), "batch 1 finished");
        assert_eq!(take(&mut pages, &mut made, 4, 3, STAGING_PAGE + 1), (4, 0), "its own memory");
        assert_ne!(take(&mut pages, &mut made, 5, 4, 10).0, 4, "not the larger write's memory");
    }

    #[test]
    fn trim_keeps_only_unfinished_pages_and_a_few_finished_ones() {
        let mut pages = StagingPages::default();
        let mut made = 0;
        for _ in 0..4 {
            take(&mut pages, &mut made, 1, 0, STAGING_PAGE);
        }
        take(&mut pages, &mut made, 1, 0, STAGING_PAGE + 1);
        take(&mut pages, &mut made, 2, 0, 10);
        let mut freed = Vec::new();
        pages.trim(1, |memory| freed.push(memory));
        assert_eq!(freed, [3, 4, 5], "past the kept pages, and the larger one");
        assert_eq!(take(&mut pages, &mut made, 2, 1, 10), (6, 16), "the latest page stays current");
        pages.free(|memory| freed.push(memory));
        assert_eq!(freed, [3, 4, 5, 1, 2, 6]);
    }
}
