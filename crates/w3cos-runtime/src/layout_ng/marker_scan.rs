//! Per-map memo of the custom-property key scans that layout eligibility
//! (`block::unsupported_marker`) and cache dependence
//! (`cache::percent_dependence`) repeat for every box. Many boxes share one
//! inherited custom-property map (and one map is scanned again on every
//! pass), so each distinct map is scanned once and later boxes read the
//! answer.
//!
//! Validity: an entry keeps its own clone of the map. While that clone
//! lives the `Inner` allocation cannot be freed and its address reused,
//! and any write to a map that shares it must unshare (copy or overlay)
//! first, which gives the written map a new `Inner` address. So an entry
//! whose `identity` equals the queried map's always describes the same
//! entries. A map written while it is unique keeps its address, but then
//! no entry holds a clone of it (the entry would have kept it shared), so
//! it cannot match an entry computed before the write.

use std::cell::RefCell;
use w3cos_std::custom_properties::CustomProperties;

const SLOTS: usize = 256;
/// Offending keys kept inline per map; more sets `overflow` and the
/// caller scans the map itself.
const MAX_KEYS: usize = 6;

#[derive(Default)]
struct Entry {
    /// Keeps the scanned map alive (see the module comment).
    held: Option<CustomProperties>,
    id: usize,
    /// `unsupported_marker` candidates: `--w3cos-internal*` keys that are
    /// neither value carriers nor globally exempt.
    keys: Vec<Box<str>>,
    keys_known: bool,
    overflow: bool,
    /// `percent_dependence` marker verdicts, indexed by `vwords as usize`:
    /// 0 unknown, 1 ok, 2 not ok.
    size_free: [u8; 2],
    table_free: [u8; 2],
}

impl Entry {
    fn bind(&mut self, props: &CustomProperties, id: usize) {
        if self.id != id || self.held.is_none() {
            *self = Entry {
                held: Some(props.clone()),
                id,
                ..Entry::default()
            };
        }
    }
}

thread_local! {
    static MEMO: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

fn with_entry<R>(props: &CustomProperties, f: impl FnOnce(&mut Entry) -> R) -> R {
    let id = props.identity();
    MEMO.with(|memo| {
        let mut memo = memo.borrow_mut();
        if memo.is_empty() {
            memo.resize_with(SLOTS, Entry::default);
        }
        let slot = (id >> 4) % SLOTS;
        let entry = &mut memo[slot];
        entry.bind(props, id);
        f(entry)
    })
}

/// Whether `props` has a key that makes `block::unsupported_marker` reject
/// a box whose stage allows `allowed`. `candidate` tells such keys apart.
/// `None` when the map has more candidates than the memo keeps.
pub(super) fn unsupported_marker_hit(
    props: &CustomProperties,
    allowed: &[&str],
    candidate: impl Fn(&str) -> bool,
) -> Option<bool> {
    with_entry(props, |entry| {
        if !entry.keys_known {
            entry.keys_known = true;
            for key in props.keys() {
                if candidate(key) {
                    if entry.keys.len() == MAX_KEYS {
                        entry.overflow = true;
                        break;
                    }
                    entry.keys.push(Box::from(key));
                }
            }
        }
        if entry.overflow {
            return None;
        }
        Some(
            entry
                .keys
                .iter()
                .any(|key| !allowed.contains(&key.as_ref())),
        )
    })
}

/// `percent_dependence`'s marker verdict for `props`: `table` selects the
/// variant that also accepts the table markers. `compute` scans the map.
pub(super) fn size_free_markers(
    props: &CustomProperties,
    vwords: bool,
    table: bool,
    compute: impl FnOnce() -> bool,
) -> bool {
    with_entry(props, |entry| {
        let cell = if table {
            &mut entry.table_free[vwords as usize]
        } else {
            &mut entry.size_free[vwords as usize]
        };
        if *cell == 0 {
            *cell = 1 + !compute() as u8;
        }
        *cell == 1
    })
}

#[cfg(test)]
pub(super) fn clear_for_test() {
    MEMO.with(|memo| memo.borrow_mut().clear());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(keys: &[&str]) -> CustomProperties {
        keys.iter()
            .map(|key| (key.to_string(), "1".to_string()))
            .collect()
    }

    fn candidate(key: &str) -> bool {
        key.starts_with("--w3cos-internal") && key != "--w3cos-internal-stretch"
    }

    fn scan(props: &CustomProperties, allowed: &[&str]) -> bool {
        props
            .keys()
            .any(|key| candidate(key) && !allowed.contains(&key))
    }

    #[test]
    fn memo_matches_scan_for_shared_maps_and_allowed_sets() {
        clear_for_test();
        let a = props(&["--x", "--w3cos-internal-stretch", "--w3cos-internal-foo"]);
        let shared = a.clone();
        let b = props(&["--y"]);
        for allowed in [&[][..], &["--w3cos-internal-foo"][..]] {
            for map in [&a, &shared, &b, &a] {
                assert_eq!(
                    unsupported_marker_hit(map, allowed, candidate),
                    Some(scan(map, allowed))
                );
            }
        }
    }

    #[test]
    fn writes_after_memoization_are_seen() {
        clear_for_test();
        // Unique map written in place.
        let mut unique = props(&["--x"]);
        assert_eq!(unsupported_marker_hit(&unique, &[], candidate), Some(false));
        unique.insert("--w3cos-internal-foo".into(), "1".into());
        assert_eq!(unsupported_marker_hit(&unique, &[], candidate), Some(true));
        unique.remove("--w3cos-internal-foo");
        assert_eq!(unsupported_marker_hit(&unique, &[], candidate), Some(false));
        assert!(size_free_markers(&unique, false, false, || true));
        unique.insert("--w3cos-internal-bar".into(), "1".into());
        assert!(!size_free_markers(&unique, false, false, || false));

        // Shared map: the write unshares, the other holder keeps the old answer.
        let mut shared = props(&["--x"]);
        let other = shared.clone();
        assert_eq!(unsupported_marker_hit(&shared, &[], candidate), Some(false));
        assert_eq!(unsupported_marker_hit(&other, &[], candidate), Some(false));
        shared.insert("--w3cos-internal-foo".into(), "1".into());
        assert_eq!(unsupported_marker_hit(&shared, &[], candidate), Some(true));
        assert_eq!(unsupported_marker_hit(&other, &[], candidate), Some(false));
    }

    #[test]
    fn many_candidates_fall_back_to_the_scan() {
        clear_for_test();
        let keys: Vec<String> = (0..MAX_KEYS + 2)
            .map(|i| format!("--w3cos-internal-k{i}"))
            .collect();
        let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
        let map = props(&refs);
        assert_eq!(unsupported_marker_hit(&map, &[], candidate), None);
        assert_eq!(unsupported_marker_hit(&map, &[], candidate), None);
        let all: Vec<&str> = refs.clone();
        assert_eq!(unsupported_marker_hit(&map, &all, candidate), None);
    }

    #[test]
    fn size_free_verdicts_are_kept_per_mode() {
        clear_for_test();
        let map = props(&["--w3cos-internal-foo"]);
        assert!(!size_free_markers(&map, false, false, || false));
        assert!(size_free_markers(&map, true, false, || true));
        assert!(size_free_markers(&map, false, true, || true));
        // Memoized: the closure is not consulted again.
        assert!(!size_free_markers(&map, false, false, || true));
        assert!(size_free_markers(&map, true, false, || false));
    }
}
