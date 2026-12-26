//! Stable sorting for call sites where code size matters more than the last
//! nanosecond.
//!
//! Every distinct closure or element type given to `slice::sort_by` compiles
//! its own copy of the standard library's sort, 3-5 KB of machine code each.
//! The functions here share one copy: it sorts element positions through a
//! `dyn` comparison, so a call site only adds the comparison itself. Sorts
//! that run per node or per frame should keep using the slice methods.

use std::cmp::Ordering;

/// `items.sort_by(compare)` with the same (stable) result.
///
/// Input that is already in order is only compared, never moved, and needs no
/// allocation. If `compare` panics, `items` keeps its original order.
pub fn sort_by<T>(items: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    let order = stable_order(items.len(), &mut |left, right| {
        compare(&items[left], &items[right])
    });
    apply_order(items, order);
}

/// `items.sort_by_key(key)` with the same (stable) result.
pub fn sort_by_key<T, K: Ord>(items: &mut [T], mut key: impl FnMut(&T) -> K) {
    sort_by(items, |left, right| key(left).cmp(&key(right)));
}

/// The positions `0..len` in sorted order, or empty when they already are.
fn stable_order(len: usize, compare: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    if (1..len).all(|right| compare(right - 1, right).is_le()) {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|&left, &right| compare(left, right));
    order
}

/// Move the element at `order[slot]` to `slot`, for every slot.
fn apply_order<T>(items: &mut [T], mut order: Vec<usize>) {
    for start in 0..order.len() {
        // Follow the cycle through `start`, marking each slot done by pointing
        // it at itself.
        let mut slot = start;
        loop {
            let source = std::mem::replace(&mut order[slot], slot);
            if source == start {
                break;
            }
            items.swap(slot, source);
            slot = source;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_standard_stable_sort() {
        // Lengths on both sides of the standard library's small-sort and
        // stack-buffer limits; few distinct keys, so most elements tie.
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        for len in (0..70).chain([500, 5000]) {
            for keys in [1, 2, 7, 1 << 40] {
                let items: Vec<(u64, String)> = (0..len)
                    .map(|source| {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        (seed % keys, source.to_string())
                    })
                    .collect();
                let mut expected = items.clone();
                expected.sort_by_key(|item| item.0);
                let mut by_key = items.clone();
                sort_by_key(&mut by_key, |item| item.0);
                assert_eq!(by_key, expected);

                expected.sort_by_key(|item| std::cmp::Reverse(item.0));
                sort_by(&mut by_key, |left, right| right.0.cmp(&left.0));
                assert_eq!(by_key, expected);
            }
        }
    }

    #[test]
    fn sorted_input_is_compared_once_per_neighbour() {
        let mut items = [1, 2, 2, 3, 9];
        let mut compared = 0;
        sort_by(&mut items, |left, right| {
            compared += 1;
            left.cmp(right)
        });
        assert_eq!((items, compared), ([1, 2, 2, 3, 9], 4));
    }

    #[test]
    fn a_panicking_comparison_leaves_the_items_alone() {
        let mut items = vec!["c".to_string(), "a".into(), "b".into()];
        let mut compared = 0;
        let sorted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sort_by(&mut items, |left, right| {
                compared += 1;
                assert!(compared < 3);
                left.cmp(right)
            });
        }));
        assert!(sorted.is_err());
        assert_eq!(items, ["c", "a", "b"]);
    }
}
