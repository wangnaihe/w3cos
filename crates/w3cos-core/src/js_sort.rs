//! Stable, panic-free sorting shared by the JavaScript sort built-ins.
//!
//! `slice::sort_by` panics when the comparison does not define a total order,
//! but a JavaScript comparator may return anything, so `Array.prototype.sort`
//! and `%TypedArray%.prototype.sort` must tolerate inconsistent results.
//! Every distinct closure and element type given to `slice::sort_by` also
//! compiles its own copy of the standard library's stable sort. The bottom-up
//! merge sort here compares element positions through a `dyn` comparison, so
//! it never panics and is compiled once for all call sites.

use std::cmp::Ordering;

use crate::Value;

/// `items.sort_by(compare)` with the same stable result when `compare` is a
/// total order, and some permutation (never a panic) otherwise.
pub(crate) fn sort_by<T>(items: &mut [T], mut compare: impl FnMut(&T, &T) -> Ordering) {
    let order = merge_order(items.len(), &mut |left, right| {
        compare(&items[left], &items[right])
    });
    apply_order(items, order);
}

/// `sort_by` for a JavaScript `comparefn`: its result is converted with
/// `ToNumber`, and `NaN`, `+0` and `-0` all mean "equal".
pub(crate) fn sort_with_comparefn(items: &mut [Value], comparefn: &Value) {
    sort_by(items, |left, right| {
        let result = comparefn
            .call(Value::Undefined, vec![left.clone(), right.clone()])
            .to_number();
        if result.is_nan() || result == 0.0 {
            Ordering::Equal
        } else if result < 0.0 {
            Ordering::Less
        } else {
            Ordering::Greater
        }
    });
}

/// `ToString(left) < ToString(right)` in UTF-16 code unit order, as the default
/// `Array.prototype.sort` comparator requires.
pub(crate) fn compare_utf16(left: &str, right: &str) -> Ordering {
    crate::js_string_utf16_units(left).cmp(&crate::js_string_utf16_units(right))
}

/// The positions `0..len` in sorted order.
fn merge_order(len: usize, compare: &mut dyn FnMut(usize, usize) -> Ordering) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    if len < 2 {
        return order;
    }
    let mut buffer = vec![0; len];
    let mut width = 1;
    while width < len {
        let mut start = 0;
        while start < len {
            let middle = (start + width).min(len);
            let end = (start + 2 * width).min(len);
            let (mut left, mut right) = (start, middle);
            for slot in &mut buffer[start..end] {
                // Take the right run's head only when it is strictly smaller,
                // so equal elements keep their order.
                let take_right = left < middle
                    && right < end
                    && compare(order[right], order[left]) == Ordering::Less;
                if right < end && (left == middle || take_right) {
                    *slot = order[right];
                    right += 1;
                } else {
                    *slot = order[left];
                    left += 1;
                }
            }
            start = end;
        }
        std::mem::swap(&mut order, &mut buffer);
        width *= 2;
    }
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
        let mut seed = 0x2545_f491_4f6c_dd1d_u64;
        for len in (0..70).chain([129, 500, 5000]) {
            for keys in [1, 2, 7, 1 << 40] {
                let items: Vec<(u64, usize)> = (0..len)
                    .map(|source| {
                        seed ^= seed << 13;
                        seed ^= seed >> 7;
                        seed ^= seed << 17;
                        (seed % keys, source)
                    })
                    .collect();
                let mut expected = items.clone();
                expected.sort_by_key(|item| item.0);
                let mut actual = items.clone();
                sort_by(&mut actual, |left, right| left.0.cmp(&right.0));
                assert_eq!(actual, expected, "len {len} keys {keys}");
            }
        }
    }

    #[test]
    fn inconsistent_comparison_never_panics_and_keeps_every_element() {
        let mut seed = 7_u64;
        for len in [2, 10, 33, 100, 1000] {
            let mut items: Vec<usize> = (0..len).collect();
            sort_by(&mut items, |_, _| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                match seed % 3 {
                    0 => Ordering::Less,
                    1 => Ordering::Equal,
                    _ => Ordering::Greater,
                }
            });
            items.sort_unstable();
            assert_eq!(items, (0..len).collect::<Vec<_>>());
        }
    }

    #[test]
    fn utf16_order_differs_from_code_point_order() {
        assert_eq!(compare_utf16("\u{10000}", "\u{F900}"), Ordering::Less);
        assert_eq!(compare_utf16("a", "b"), Ordering::Less);
        assert_eq!(compare_utf16("ab", "abc"), Ordering::Less);
    }
}
