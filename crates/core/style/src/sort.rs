//! Stable sorts that share one compiled sort algorithm.
//!
//! Each `[T]::sort_by` with its own element type or closure compiles its own
//! copy of the standard library's sort, several KiB of Wasm each. These sort
//! a list of indices through one copy, comparing through a `dyn` closure,
//! and then move the elements into place. That costs an indirect call per
//! comparison, so they are for sorts off the hot path, such as of a query's
//! results, a style's images or a frame's few tiles, not of a tile's
//! vertices. Sorts of up to 128 elements allocate nothing.

use std::cmp::Ordering;

use smallvec::SmallVec;

/// The most elements whose indices a sort keeps on the stack (module docs).
const INLINE: usize = 128;

/// Sorts `v` by `compare`, keeping equal elements in their order, as
/// `[T]::sort_by` does (module docs).
pub fn sort_by<T>(v: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    if v.len() < 2 {
        return;
    }
    let mut order: SmallVec<[usize; INLINE]> = (0..v.len()).collect();
    sort_indices_by(&mut order, |a, b| compare(&v[a], &v[b]));
    permute(v, &mut order);
}

/// Sorts `v` by the key `f` gives each element, keeping equal elements in
/// their order, as `[T]::sort_by_key` does (module docs).
pub fn sort_by_key<T, K: Ord>(v: &mut [T], mut f: impl FnMut(&T) -> K) {
    sort_by(v, |a, b| f(a).cmp(&f(b)));
}

/// Sorts `indices` by `compare` of the indices, keeping equal ones in their
/// order (module docs).
pub fn sort_indices_by(indices: &mut [usize], mut compare: impl FnMut(usize, usize) -> Ordering) {
    sort_indices_dyn(indices, &mut compare);
}

/// [`sort_indices_by`]'s one instance of the sort.
fn sort_indices_dyn(indices: &mut [usize], compare: &mut dyn FnMut(usize, usize) -> Ordering) {
    indices.sort_by(|&a, &b| compare(a, b));
}

/// Moves the element at `order[i]` of `v` to `i`, for each `i`, following
/// each cycle of the permutation once. `order` is left as `0..v.len()`.
fn permute<T>(v: &mut [T], order: &mut [usize]) {
    for start in 0..v.len() {
        // `v[place]` holds the element first at `start`, until the cycle
        // comes back to it.
        let mut place = start;
        loop {
            let from = order[place];
            order[place] = place;
            if from == start {
                break;
            }
            v.swap(place, from);
            place = from;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_by_matches_the_standard_stable_sort() {
        // Lengths on both sides of `INLINE`, with many equal keys.
        for len in [0, 1, 2, 7, INLINE, INLINE + 1, 200] {
            let v: Vec<(u32, usize)> = (0..len).map(|i| ((i as u32 * 7919) % 5, i)).collect();
            let mut expected = v.clone();
            expected.sort_by_key(|e| e.0);
            let mut sorted = v.clone();
            sort_by_key(&mut sorted, |e| e.0);
            assert_eq!(sorted, expected, "len {len}");

            let mut indices: Vec<usize> = (0..len).rev().collect();
            sort_indices_by(&mut indices, |a, b| v[a].0.cmp(&v[b].0));
            let mut expected: Vec<usize> = (0..len).rev().collect();
            expected.sort_by_key(|&i| v[i].0);
            assert_eq!(indices, expected, "len {len}");
        }
    }
}
