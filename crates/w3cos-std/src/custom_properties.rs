//! Shared, copy-on-write storage for CSS custom properties.
//!
//! Workbench themes define hundreds of `--vscode-*` variables on the root
//! and every element inherits them. Holding the map behind an `Arc` makes
//! the per-element `Style` clone and the inherited-style equality check
//! O(1) when the map is shared, instead of copying and comparing every
//! entry; mutation clones the map only while it is still shared.
//!
//! Keys and values are `Arc<str>`: a map unshared to stamp one per-element
//! marker onto an inherited theme copies only its table, and every theme
//! string stays shared with the map it came from. (A Code-OSS boot holds a
//! few hundred such copies of a ~1000-entry theme; with owned `String`s each
//! copy also duplicated every key and value.)
//!
//! Unsharing a large map does not copy its table either: the writer gets a
//! small overlay (its own entries and removals) on top of the shared flat
//! map, so stamping a per-element marker onto an inherited ~1000-entry theme
//! costs a few entries instead of a full table. Overlays never nest (an
//! overlay's base is always flat) and fold back into a flat map once their
//! own entries grow past a small limit.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

/// The hasher every custom-property map is built with. `RandomState` is
/// seeded per instance, so two maps with identical entries iterate in
/// different orders and an equality test has to hash and look up every key of
/// one in the other. Sharing one process-wide state (still randomly keyed, so
/// still resistant to crafted collisions) makes equal maps that were built or
/// cloned the same way lay out identically, and [`CustomProperties`] equality
/// can then compare them entry by entry in iteration order without hashing.
/// `W3COS_CUSTOM_PROPS_FXHASH`: custom-property maps hash their `&str` keys
/// with `RandomState` (SipHash). With this switch on they use the crate's
/// `FxHasher` instead (Blink keys its caches with WTF's StringHasher rather
/// than a DoS-resistant hash). One process-wide hasher is still shared, so
/// maps built or cloned alike keep identical layouts and equality keeps its
/// ordered fast path. On by default (unset or unparsed); `0` / `false`
/// selects the SipHash baseline; `1` / `true` enables FxHash;
/// `verify` uses FxHash and checks every lookup against a scan of the map
/// entries (`[custom-props-fxhash-verify]`).
fn custom_props_fxhash_mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_CUSTOM_PROPS_FXHASH").ok().as_deref() {
            Some("0" | "false") => 0,
            Some("verify") => 2,
            _ => 1,
        },
    )
}

thread_local! {
    static CPFX_MISMATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// `[verify-hit] W3COS_CUSTOM_PROPS_FXHASH`, once per process, in verify mode.
#[cold]
fn w3cos_dom_verify_hit() {
    static SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SEEN.load(std::sync::atomic::Ordering::Relaxed)
        && !SEEN.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        eprintln!("[verify-hit] W3COS_CUSTOM_PROPS_FXHASH");
    }
}

#[inline]
fn fxhash_on() -> bool {
    custom_props_fxhash_mode() != 0
}

/// The hasher of every custom-property map. In SipHash mode the Fx state is
/// never touched; the layout check in `with_shared_state` compares the hash
/// of `"--"`, which differs between the two hashers.
#[derive(Clone)]
struct CpBuildHasher {
    std: RandomState,
    fx: crate::fxhash::FxBuildHasher,
}

#[derive(Clone)]
enum CpHasher {
    Std(<RandomState as BuildHasher>::Hasher),
    Fx(crate::fxhash::FxHasher),
}

impl BuildHasher for CpBuildHasher {
    type Hasher = CpHasher;
    #[inline]
    fn build_hasher(&self) -> CpHasher {
        if fxhash_on() {
            CpHasher::Fx(self.fx.build_hasher())
        } else {
            CpHasher::Std(self.std.build_hasher())
        }
    }
}

macro_rules! cp_hash_delegate {
    ($($name:ident: $t:ty),*) => {$(#[inline]
        fn $name(&mut self, value: $t) {
            match self {
                CpHasher::Std(h) => h.$name(value),
                CpHasher::Fx(h) => h.$name(value),
            }
        })*};
}

impl Hasher for CpHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        match self {
            CpHasher::Std(h) => h.write(bytes),
            CpHasher::Fx(h) => h.write(bytes),
        }
    }
    cp_hash_delegate!(write_u8: u8, write_u16: u16, write_u32: u32, write_u64: u64, write_u128: u128, write_usize: usize);
    #[inline]
    fn finish(&self) -> u64 {
        match self {
            CpHasher::Std(h) => h.finish(),
            CpHasher::Fx(h) => h.finish(),
        }
    }
}

fn shared_state() -> CpBuildHasher {
    static STATE: OnceLock<RandomState> = OnceLock::new();
    CpBuildHasher {
        std: STATE.get_or_init(RandomState::new).clone(),
        fx: crate::fxhash::FxBuildHasher::default(),
    }
}

type Text = Arc<str>;
type Map = HashMap<Text, Text, CpBuildHasher>;

fn with_shared_state(map: Map) -> Map {
    use std::hash::BuildHasher;
    let shared = shared_state();
    if map.hasher().hash_one("--") == shared.hash_one("--") {
        return map;
    }
    let mut rebuilt = HashMap::with_capacity_and_hasher(map.len(), shared);
    rebuilt.extend(map);
    rebuilt
}

/// Smallest shared map that a write overlays instead of copying.
const OVERLAY_MIN_BASE: usize = 128;
/// Overlay entries (including removals) past which it folds back into a
/// flat map, keeping lookups at most two probes and iteration cheap.
const OVERLAY_MAX_LOCAL: usize = 64;

/// A writer's own entries on top of a shared flat map: `Some` adds or
/// overrides a property, `None` removes one the base holds.
#[derive(Clone)]
struct Overlay {
    base: Arc<Inner>,
    local: HashMap<Text, Option<Text>, CpBuildHasher>,
    len: usize,
}

/// The shared map plus a lazily computed content fingerprint. Any mutation
/// resets the fingerprint, so it always describes the current entries.
/// `map` holds every entry of a flat map and is empty when `overlay` is set.
struct Inner {
    map: Map,
    overlay: Option<Box<Overlay>>,
    fingerprint: OnceLock<u64>,
    /// Key signature filter for `may_contain`: 0 when not computed,
    /// otherwise `FILTER_READY` | a conservative superset of the keys' bits.
    /// Maintained incrementally across inserts and overlays so mutations do
    /// not force a full-table rescan.
    filter: AtomicU64,
    /// Per-map answers of `memo_flag`: two bits per slot (known, value),
    /// reset by every write like `filter`.
    flags: AtomicU8,
}

const FILTER_READY: u64 = 1 << 63;

/// One of 63 bits from a key's length and two of its bytes. `const` and
/// inlined so a literal key's bit folds to a constant at the call site.
#[inline]
const fn key_bit(key: &str) -> u64 {
    let bytes = key.as_bytes();
    let n = bytes.len();
    let (last, mid) = if n == 0 {
        (0, 0)
    } else {
        (bytes[n - 1] as u64, bytes[n / 2] as u64)
    };
    1 << (((n as u64) * 31 + last * 7 + mid) % 63)
}

impl Default for Inner {
    fn default() -> Self {
        Self::from_map(HashMap::with_hasher(shared_state()))
    }
}

impl Clone for Inner {
    fn clone(&self) -> Self {
        // A clone holds the same entries, so a computed fingerprint stays
        // valid and later writes adjust it instead of rehashing every entry.
        MAP_CLONES.with(|count| count.set(count.get() + 1));
        Self {
            map: self.map.clone(),
            overlay: self.overlay.clone(),
            fingerprint: self.known_fingerprint(),
            filter: AtomicU64::new(self.filter.load(Relaxed)),
            flags: AtomicU8::new(self.flags.load(Relaxed)),
        }
    }
}

thread_local! {
    static MAP_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EQ_ORDERED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EQ_LOOKUP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static FILTER_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Content comparisons of distinct maps with equal fingerprints on this
/// thread: `(settled by walking both maps in order, needed per-key lookups)`.
#[doc(hidden)]
pub fn eq_path_counts() -> (usize, usize) {
    (
        EQ_ORDERED.with(std::cell::Cell::get),
        EQ_LOOKUP.with(std::cell::Cell::get),
    )
}

/// Times a shared map was unshared for a write on this thread (a full copy,
/// or an overlay on a large map). Lets tests prove a cascade path kept the
/// map shared instead of unsharing it.
#[doc(hidden)]
pub fn map_clone_count() -> usize {
    MAP_CLONES.with(std::cell::Cell::get)
}

fn entry_hash(key: &str, value: &str) -> u64 {
    fn bytes(seed: u64, text: &str) -> u64 {
        let mut hash = seed ^ 0xcbf2_9ce4_8422_2325;
        for byte in text.as_bytes() {
            hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }
    let mut value = bytes(bytes(1, key), value);
    value ^= value >> 30;
    value = value.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value ^= value >> 27;
    value = value.wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

impl Inner {
    fn from_map(map: Map) -> Self {
        let filter = if map.is_empty() { FILTER_READY } else { 0 };
        Self::from_map_with_filter(map, filter)
    }

    fn from_map_with_filter(map: Map, filter: u64) -> Self {
        Self {
            map: with_shared_state(map),
            overlay: None,
            fingerprint: OnceLock::new(),
            filter: AtomicU64::new(filter),
            flags: AtomicU8::new(0),
        }
    }

    #[inline]
    fn filter(&self) -> u64 {
        let filter = self.filter.load(Relaxed);
        if filter != 0 {
            return filter;
        }
        self.compute_filter()
    }

    #[cold]
    fn compute_filter(&self) -> u64 {
        #[cfg(test)]
        FILTER_SCANS.with(|count| count.set(count.get() + 1));
        let filter = match &self.overlay {
            None => self
                .map
                .keys()
                .fold(FILTER_READY, |bits, key| bits | key_bit(key)),
            Some(overlay) => {
                // Reuse the shared base's filter (computed once and cached on
                // the base) and fold only the overlay's own present entries.
                // Tombstones in `overlay.local` may leave their base bit set,
                // which is sound because `may_contain` is a conservative filter.
                overlay
                    .local
                    .iter()
                    .filter(|(_, value)| value.is_some())
                    .fold(overlay.base.filter(), |bits, (key, _)| bits | key_bit(key))
            }
        };
        self.filter.store(filter, Relaxed);
        filter
    }

    fn known_fingerprint(&self) -> OnceLock<u64> {
        let fingerprint = OnceLock::new();
        if let Some(known) = self.fingerprint.get() {
            let _ = fingerprint.set(*known);
        }
        fingerprint
    }

    fn len(&self) -> usize {
        match &self.overlay {
            Some(overlay) => overlay.len,
            None => self.map.len(),
        }
    }

    fn get_entry(&self, property: &str) -> Option<(&Text, &Text)> {
        let found = self.get_entry_hashed(property);
        if custom_props_fxhash_mode() == 2 {
            self.verify_get_entry(property, found);
        }
        found
    }

    #[cold]
    #[inline(never)]
    fn verify_get_entry(&self, property: &str, found: Option<(&Text, &Text)>) {
        w3cos_dom_verify_hit();
        let scanned = self
            .iter()
            .find(|(key, _)| *key == property)
            .map(|(_, value)| value);
        let hashed = found.map(|(_, value)| &**value);
        if scanned != hashed {
            CPFX_MISMATCHES.with(|n| n.set(n.get() + 1));
            eprintln!(
                "[custom-props-fxhash-verify] mismatch: {property:?} hashed {hashed:?} scanned {scanned:?}"
            );
        }
    }

    #[inline]
    fn get_entry_hashed(&self, property: &str) -> Option<(&Text, &Text)> {
        match &self.overlay {
            None => self.map.get_key_value(property),
            Some(overlay) => match overlay.local.get_key_value(property) {
                Some((key, Some(value))) => Some((key, value)),
                Some((_, None)) => None,
                None => overlay.base.map.get_key_value(property),
            },
        }
    }

    fn iter(&self) -> Iter<'_> {
        match &self.overlay {
            None => Iter {
                state: IterState::Flat(self.map.iter()),
            },
            Some(overlay) => Iter {
                state: IterState::Base(overlay.base.map.iter(), &overlay.local),
            },
        }
    }

    /// Exact entry comparison for maps of equal length. Equal maps that share
    /// a layout (same hasher, built or cloned alike) are confirmed by one
    /// pairwise walk with no hashing; any divergence in order falls back to
    /// per-key lookups, so the answer never depends on layout.
    fn entries_equal(&self, other: &Inner) -> bool {
        if let Some(equal) = self.shared_base_equal(other) {
            EQ_ORDERED.with(|count| count.set(count.get() + 1));
            return equal;
        }
        if self
            .iter()
            .zip(other.iter())
            .all(|(left, right)| left == right)
        {
            EQ_ORDERED.with(|count| count.set(count.get() + 1));
            return true;
        }
        EQ_LOOKUP.with(|count| count.set(count.get() + 1));
        self.iter().all(|(key, value)| {
            other
                .get_entry(key)
                .is_some_and(|(_, other_value)| &**other_value == value)
        })
    }

    /// Order-independent hash of every entry. Two maps with different
    /// fingerprints are different; equal fingerprints still need a compare.
    fn fingerprint(&self) -> u64 {
        *self.fingerprint.get_or_init(|| match &self.overlay {
            // The fingerprint is a wrapping sum, so an overlay's value is its
            // base's (computed once and kept on the shared base) adjusted by
            // the overlay's own entries: the same number a full walk gives.
            Some(overlay) => {
                let base = &overlay.base.map;
                let mut sum = overlay
                    .base
                    .fingerprint()
                    .wrapping_sub(base.len() as u64)
                    .wrapping_add(overlay.len as u64);
                for (key, value) in &overlay.local {
                    if let Some(old) = base.get(key) {
                        sum = sum.wrapping_sub(entry_hash(key, old));
                    }
                    if let Some(value) = value {
                        sum = sum.wrapping_add(entry_hash(key, value));
                    }
                }
                sum
            }
            None => self.iter().fold(self.len() as u64, |acc, (k, v)| {
                acc.wrapping_add(entry_hash(k, v))
            }),
        })
    }

    /// Value of `key` in this map (its own entry first, then its base's).
    fn effective<'a>(&'a self, key: &str) -> Option<&'a Text> {
        match &self.overlay {
            Some(overlay) => match overlay.local.get(key) {
                Some(local) => local.as_ref(),
                None => overlay.base.map.get(key),
            },
            None => self.map.get(key),
        }
    }

    /// Exact comparison of two maps that sit on the same shared flat map
    /// (two overlays of one base, or an overlay and its base). Only the
    /// overlays' own keys can differ, so the answer needs no walk of the
    /// shared entries. `None` when the maps do not share a base.
    fn shared_base_equal(&self, other: &Inner) -> Option<bool> {
        self.shared_base_equal_ignoring(other, &[])
    }

    /// [Self::shared_base_equal] with "ignored" keys left out of both maps.
    fn shared_base_equal_ignoring(&self, other: &Inner, ignored: &[&str]) -> Option<bool> {
        let base_of = |inner: &Inner| -> *const Inner {
            match &inner.overlay {
                Some(overlay) => Arc::as_ptr(&overlay.base),
                None => inner as *const Inner,
            }
        };
        if self.overlay.is_none() && other.overlay.is_none() {
            return None;
        }
        if base_of(self) != base_of(other) {
            return None;
        }
        let differs = |left: &Inner, right: &Inner| {
            left.overlay.as_ref().is_some_and(|overlay| {
                overlay
                    .local
                    .keys()
                    .filter(|key| !ignored.contains(&&***key))
                    .any(|key| left.effective(key) != right.effective(key))
            })
        };
        Some(!differs(self, other) && !differs(other, self))
    }

    /// Fold an overlay into a flat map holding the same entries (and the
    /// same shared key/value text).
    fn flatten(&mut self) {
        if let Some(overlay) = self.overlay.take() {
            let mut map = HashMap::with_capacity_and_hasher(overlay.len, shared_state());
            for (key, value) in overlay.base.map.iter() {
                if !overlay.local.contains_key(key) {
                    map.insert(key.clone(), value.clone());
                }
            }
            for (key, value) in overlay.local.iter() {
                if let Some(value) = value {
                    map.insert(key.clone(), value.clone());
                }
            }
            self.map = map;
        }
    }

    /// Set `key` to `value`; `old` is the entry's current value.
    fn put(&mut self, key: Text, value: Text, old: Option<&Text>) {
        match &mut self.overlay {
            None => {
                self.map.insert(key, value);
            }
            Some(overlay) => {
                if old.is_none() {
                    overlay.len += 1;
                }
                overlay.local.insert(key, Some(value));
            }
        }
        self.fold_large_overlay();
    }

    /// Remove the present entry `key`.
    fn take(&mut self, key: &Text) {
        match &mut self.overlay {
            None => {
                self.map.remove(key);
            }
            Some(overlay) => {
                overlay.len -= 1;
                if overlay.base.map.contains_key(key) {
                    overlay.local.insert(key.clone(), None);
                } else {
                    overlay.local.remove(key);
                }
            }
        }
        self.fold_large_overlay();
    }

    fn fold_large_overlay(&mut self) {
        if self
            .overlay
            .as_ref()
            .is_some_and(|overlay| overlay.local.len() > OVERLAY_MAX_LOCAL)
        {
            self.flatten();
        }
    }
}

/// Borrowing iterator over `(property, value)` pairs. An overlay yields the
/// base entries it keeps, then its own entries.
pub struct Iter<'a> {
    state: IterState<'a>,
}

enum IterState<'a> {
    Flat(std::collections::hash_map::Iter<'a, Text, Text>),
    Base(
        std::collections::hash_map::Iter<'a, Text, Text>,
        &'a HashMap<Text, Option<Text>, CpBuildHasher>,
    ),
    Local(std::collections::hash_map::Iter<'a, Text, Option<Text>>),
}

impl<'a> Iterator for Iter<'a> {
    type Item = (&'a str, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match &mut self.state {
                IterState::Flat(entries) => {
                    return entries.next().map(|(key, value)| (&**key, &**value));
                }
                IterState::Base(entries, local) => match entries.next() {
                    Some((key, value)) => {
                        if local.is_empty() || !local.contains_key(key) {
                            return Some((&**key, &**value));
                        }
                    }
                    None => self.state = IterState::Local(local.iter()),
                },
                IterState::Local(entries) => match entries.next() {
                    Some((key, Some(value))) => return Some((&**key, &**value)),
                    Some((_, None)) => {}
                    None => return None,
                },
            }
        }
    }
}

#[derive(Clone, Default)]
pub struct CustomProperties(Arc<Inner>);

impl CustomProperties {
    /// Unique access for a write, keeping an already computed fingerprint
    /// (the caller adjusts it). A shared large flat map gets an empty overlay
    /// on top of it instead of a copy; anything else shared is copied (an
    /// overlay copies only its own entries).
    fn writable(&mut self) -> &mut Inner {
        if Arc::get_mut(&mut self.0).is_none()
            && self.0.overlay.is_none()
            && self.0.map.len() >= OVERLAY_MIN_BASE
        {
            MAP_CLONES.with(|count| count.set(count.get() + 1));
            let base = self.0.clone();
            let base_filter = base.filter.load(Relaxed);
            self.0 = Arc::new(Inner {
                map: HashMap::with_hasher(shared_state()),
                overlay: Some(Box::new(Overlay {
                    len: base.map.len(),
                    local: HashMap::with_hasher(shared_state()),
                    base: base.clone(),
                })),
                fingerprint: base.known_fingerprint(),
                filter: AtomicU64::new(base_filter),
                flags: AtomicU8::new(0),
            });
        }
        Arc::make_mut(&mut self.0)
    }

    /// Run `write` on unique access, keeping a computed fingerprint current
    /// from the `(added, removed, len change)` the write reports.
    fn write_tracked<R>(
        &mut self,
        write: impl FnOnce(&mut Inner, &mut FingerprintDelta) -> R,
    ) -> R {
        let inner = self.writable();
        *inner.flags.get_mut() = 0;
        let known = inner.fingerprint.take();
        let mut delta = FingerprintDelta::default();
        let result = write(inner, &mut delta);
        if let Some(known) = known {
            let _ = inner.fingerprint.set(
                known
                    .wrapping_add(delta.added)
                    .wrapping_sub(delta.removed)
                    .wrapping_add(delta.len_added as u64),
            );
        }
        result
    }
}

#[derive(Default)]
struct FingerprintDelta {
    added: u64,
    removed: u64,
    len_added: i64,
}

impl CustomProperties {
    pub fn new() -> Self {
        Self::default()
    }
    /// Apply `edit` (a pure function of the map, `tag` and `arg`) and share
    /// the outcome with every later caller that starts from the same
    /// allocation and asks for the same edit. A cascade that stamps the same
    /// marker onto thousands of elements inheriting one big map would
    /// otherwise clone that map for each of them; here the first caller pays
    /// and the rest get the same `Arc` back (which also makes their later
    /// equality checks pointer compares). Remembers the last few edits per
    /// thread.
    pub fn edit_shared(&mut self, tag: &'static str, arg: &str, edit: impl FnOnce(&mut Self)) {
        const SLOTS: usize = 32;
        if self.is_empty() {
            // A fresh empty map is never the base of a later call.
            edit(self);
            return;
        }
        if Arc::strong_count(&self.0) == 1 {
            // Nobody else holds this map, so no later caller can start from
            // it: edit in place. Remembering it would first take a second
            // reference, and that alone makes the edit clone the whole map.
            edit(self);
            return;
        }
        struct Memo {
            base: CustomProperties,
            tag: &'static str,
            arg: String,
            result: CustomProperties,
        }
        thread_local! {
            static MEMOS: std::cell::RefCell<(Vec<Memo>, usize)> =
                const { std::cell::RefCell::new((Vec::new(), 0)) };
        }
        let hit = MEMOS.with(|memos| {
            memos
                .borrow()
                .0
                .iter()
                .find(|memo| memo.base.ptr_eq(self) && memo.tag == tag && memo.arg == arg)
                .map(|memo| memo.result.clone())
        });
        if let Some(result) = hit {
            *self = result;
            return;
        }
        let base = self.clone();
        edit(self);
        let memo = Memo {
            base,
            tag,
            arg: arg.to_string(),
            result: self.clone(),
        };
        MEMOS.with(|memos| {
            let (slots, next) = &mut *memos.borrow_mut();
            if slots.len() < SLOTS {
                slots.push(memo);
            } else {
                slots[*next] = memo;
                *next = (*next + 1) % SLOTS;
            }
        });
    }

    /// `insert` for a marker stamped onto many elements that start from one
    /// inherited map: equal edits of equal bases share one result through
    /// [`Self::edit_shared`] instead of each unsharing (cloning) the map.
    pub fn insert_shared(&mut self, property: &'static str, value: &str) {
        if self.get(property) == Some(value) {
            return;
        }
        self.edit_shared(property, value, |properties| {
            properties.insert(property.to_string(), value.to_string());
        });
    }

    /// `remove` with the sharing of [`Self::insert_shared`].
    pub fn remove_shared(&mut self, property: &'static str) {
        if !self.contains_key(property) {
            return;
        }
        // No inserted value contains NUL, so this arg never names an insert.
        self.edit_shared(property, "\u{0}remove", |properties| {
            properties.remove(property);
        });
    }

    /// The shared map's address: equal while both are alive means the same
    /// map (see `ptr_eq`), for per-pass memos keyed by map.
    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// False only when `key` is certainly absent (no hashing or probing):
    /// layout probes absent `--w3cos-internal-*` markers on most boxes.
    #[inline]
    pub fn may_contain(&self, key: &str) -> bool {
        let bit = key_bit(key);
        let filter = self.0.filter.load(Relaxed);
        if filter != 0 {
            return filter & bit != 0;
        }
        self.may_contain_slow(bit)
    }

    #[cold]
    fn may_contain_slow(&self, bit: u64) -> bool {
        self.0.compute_filter() & bit != 0
    }

    /// A predicate over the whole map, computed once per shared map and
    /// kept until it changes: callers that ask the same question of every
    /// box sharing a map (Blink caches such bits on ComputedStyle) pay for
    /// it once. `slot` (0..4) names the question; each caller owns one.
    #[inline]
    pub fn memo_flag(&self, slot: u32, compute: impl FnOnce(&Self) -> bool) -> bool {
        debug_assert!(slot < 4);
        let known = 1u8 << (2 * slot);
        let flags = self.0.flags.load(Relaxed);
        if flags & known != 0 {
            return flags & (known << 1) != 0;
        }
        let value = compute(self);
        self.0
            .flags
            .fetch_or(known | if value { known << 1 } else { 0 }, Relaxed);
        value
    }

    /// Whether both values share one map allocation.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Address of the shared map allocation, for memory accounting (two
    /// values with the same address share one map).
    pub fn allocation_addr(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    /// Estimated heap bytes owned by this allocation: the `Inner`
    /// allocation, its hash table slots, and its share of every key/value
    /// string buffer. Counted once per allocation, however many styles share
    /// it. An overlay is charged for its own entries; its base is charged to
    /// the styles that hold the base itself.
    pub fn estimated_heap_bytes(&self) -> usize {
        // Key and value text is shared by every map cloned from this one, so
        // each map is charged its share (the allocation over its holders):
        // summing over all maps counts every string once.
        fn share(text: &Text) -> usize {
            (2 * std::mem::size_of::<usize>() + text.len()) / Arc::strong_count(text)
        }
        let inner = &*self.0;
        let bytes = std::mem::size_of::<Inner>();
        match &inner.overlay {
            None => {
                let slot = std::mem::size_of::<(Text, Text)>() + 1;
                inner.map.iter().fold(
                    bytes + inner.map.capacity() * slot,
                    |bytes, (key, value)| bytes + share(key) + share(value),
                )
            }
            Some(overlay) => {
                let slot = std::mem::size_of::<(Text, Option<Text>)>() + 1;
                overlay.local.iter().fold(
                    bytes + std::mem::size_of::<Overlay>() + overlay.local.capacity() * slot,
                    |bytes, (key, value)| bytes + share(key) + value.as_ref().map_or(0, share),
                )
            }
        }
    }

    /// Insert unless the map already holds this exact value, so a no-op
    /// write keeps the allocation shared.
    pub fn insert(&mut self, property: String, value: String) -> Option<Text> {
        let (property, value) = (property.as_str(), value.as_str());
        // Reuse the stored key when overwriting, so its text stays shared.
        let (key, old) = if !self.may_contain(property) {
            (Text::from(property), None)
        } else {
            match self.0.get_entry(property) {
                Some((_, existing)) if &**existing == value => return Some(existing.clone()),
                Some((key, existing)) => (key.clone(), Some(existing.clone())),
                None => (Text::from(property), None),
            }
        };
        self.write_tracked(|inner, delta| {
            delta.added = delta.added.wrapping_add(entry_hash(property, value));
            match &old {
                Some(old) => delta.removed = delta.removed.wrapping_add(entry_hash(property, old)),
                None => delta.len_added += 1,
            }
            inner.put(key, Text::from(value), old.as_ref());
            let filter = inner.filter.get_mut();
            if *filter != 0 {
                *filter |= key_bit(property);
            }
            old
        })
    }

    /// Remove a property, unsharing the map only when it is present.
    pub fn remove(&mut self, property: &str) -> Option<Text> {
        if !self.may_contain(property) {
            return None;
        }
        let (key, value) = self
            .0
            .get_entry(property)
            .map(|(key, value)| (key.clone(), value.clone()))?;
        self.write_tracked(|inner, delta| {
            delta.removed = delta.removed.wrapping_add(entry_hash(&key, &value));
            delta.len_added -= 1;
            inner.take(&key);
            if inner.len() == 0 {
                *inner.filter.get_mut() = FILTER_READY;
            }
            Some(value)
        })
    }

    /// Whether both maps hold the same entries once `ignored` keys are left
    /// out of each. Never clones a map: the content fingerprint (minus the
    /// ignored entries' hashes) rejects different maps in O(#ignored), and a
    /// fingerprint match is verified by lookups without allocating.
    pub fn eq_ignoring(&self, other: &Self, ignored: &[&str]) -> bool {
        if self.ptr_eq(other) {
            return true;
        }
        if let Some(equal) = self.0.shared_base_equal_ignoring(&other.0, ignored) {
            return equal;
        }
        fn adjusted(inner: &Inner, ignored: &[&str]) -> (usize, u64) {
            let mut len = inner.len();
            let mut fingerprint = inner.fingerprint();
            for key in ignored {
                if let Some((key, value)) = inner.get_entry(key) {
                    len -= 1;
                    // The fingerprint folds `len` in once and one hash per entry.
                    fingerprint = fingerprint
                        .wrapping_sub(entry_hash(key, value))
                        .wrapping_sub(1);
                }
            }
            (len, fingerprint)
        }
        let (left_len, left_fingerprint) = adjusted(&self.0, ignored);
        let (right_len, right_fingerprint) = adjusted(&other.0, ignored);
        left_len == right_len
            && left_fingerprint == right_fingerprint
            && self
                .iter()
                .filter(|(key, _)| !ignored.contains(key))
                .all(|(key, value)| other.get(key) == Some(value))
    }

    /// Retain matching properties, unsharing the map only when one goes.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &str) -> bool) {
        let dropped: Vec<(Text, Text)> = match &self.0.overlay {
            None => self
                .0
                .map
                .iter()
                .filter(|(property, value)| !keep(property, value))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
            Some(_) => self
                .iter()
                .filter(|(property, value)| !keep(property, value))
                .filter_map(|(property, _)| self.0.get_entry(property))
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect(),
        };
        if dropped.is_empty() {
            return;
        }
        self.write_tracked(|inner, delta| {
            for (key, value) in &dropped {
                delta.removed = delta.removed.wrapping_add(entry_hash(key, value));
                delta.len_added -= 1;
                inner.take(key);
            }
            *inner.filter.get_mut() = if inner.len() == 0 { FILTER_READY } else { 0 };
        });
    }

    /// The owned map, cloning it only when it is shared.
    pub fn into_inner(self) -> HashMap<String, String> {
        self.iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect()
    }

    #[inline]
    pub fn get(&self, property: &str) -> Option<&str> {
        if !self.may_contain(property) {
            return None;
        }
        self.0.get_entry(property).map(|(_, value)| &**value)
    }

    pub fn get_key_value(&self, property: &str) -> Option<(&str, &str)> {
        self.0
            .get_entry(property)
            .map(|(key, value)| (&**key, &**value))
    }

    #[inline]
    pub fn contains_key(&self, property: &str) -> bool {
        self.may_contain(property) && self.0.get_entry(property).is_some()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.len() == 0
    }

    pub fn iter(&self) -> Iter<'_> {
        self.0.iter()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> + '_ {
        self.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &str> + '_ {
        self.iter().map(|(_, value)| value)
    }

    /// Drop every property (a no-op that keeps sharing when already empty).
    pub fn clear(&mut self) {
        if !self.is_empty() {
            *self = Self::default();
        }
    }
}

impl PartialEq for CustomProperties {
    fn eq(&self, other: &Self) -> bool {
        if self.ptr_eq(other) {
            return true;
        }
        // Differing maps are the common case for a per-element marker; the
        // fingerprint rejects them without hashing every entry again.
        self.0.len() == other.0.len()
            && self.0.fingerprint() == other.0.fingerprint()
            && self.0.entries_equal(&other.0)
    }
}

impl Eq for CustomProperties {}

impl std::fmt::Debug for CustomProperties {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_map().entries(self.iter()).finish()
    }
}

impl From<crate::fxhash::FxHashMap<String, String>> for CustomProperties {
    fn from(map: crate::fxhash::FxHashMap<String, String>) -> Self {
        map.into_iter().collect()
    }
}

impl From<HashMap<String, String>> for CustomProperties {
    fn from(map: HashMap<String, String>) -> Self {
        map.into_iter().collect()
    }
}

impl From<CustomProperties> for HashMap<String, String> {
    fn from(map: CustomProperties) -> Self {
        map.into_inner()
    }
}

impl FromIterator<(String, String)> for CustomProperties {
    fn from_iter<I: IntoIterator<Item = (String, String)>>(iter: I) -> Self {
        let mut map = HashMap::with_hasher(shared_state());
        let mut filter = FILTER_READY;
        for (key, value) in iter {
            filter |= key_bit(&key);
            map.insert(Text::from(key), Text::from(value));
        }
        Self(Arc::new(Inner::from_map_with_filter(map, filter)))
    }
}

impl Extend<(String, String)> for CustomProperties {
    fn extend<I: IntoIterator<Item = (String, String)>>(&mut self, iter: I) {
        for (property, value) in iter {
            self.insert(property, value);
        }
    }
}

impl<'a> IntoIterator for &'a CustomProperties {
    type Item = (&'a str, &'a str);
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl IntoIterator for CustomProperties {
    type Item = (String, String);
    type IntoIter = std::collections::hash_map::IntoIter<String, String>;

    fn into_iter(self) -> Self::IntoIter {
        self.into_inner().into_iter()
    }
}

impl Serialize for CustomProperties {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

impl<'de> Deserialize<'de> for CustomProperties {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        HashMap::<String, String>::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn edit_shared_edits_an_unshared_map_in_place() {
        let mut map = CustomProperties::from_iter([("--a".to_string(), "1".to_string())]);
        let before = map_clone_count();
        map.edit_shared("unique-edit", "", |p| {
            p.insert("--b".into(), "2".into());
        });
        assert_eq!(
            map_clone_count(),
            before,
            "a map nobody shares needs no clone"
        );
        assert_eq!(map.get("--b"), Some("2"));
    }

    #[test]
    fn insert_shared_and_remove_shared_share_equal_edits_of_one_base() {
        let base =
            CustomProperties::from_iter((0..32).map(|i| (format!("--theme-{i}"), i.to_string())));
        let before = map_clone_count();
        let inserted: Vec<_> = (0..12)
            .map(|_| {
                let mut map = base.clone();
                map.insert_shared("--w3cos-internal-test-marker", "1");
                map
            })
            .collect();
        assert_eq!(map_clone_count() - before, 1);
        assert!(inserted.iter().all(|m| m.ptr_eq(&inserted[0])));
        assert_eq!(inserted[0].get("--w3cos-internal-test-marker"), Some("1"));
        let before = map_clone_count();
        let removed: Vec<_> = (0..12)
            .map(|_| {
                let mut map = inserted[0].clone();
                map.remove_shared("--w3cos-internal-test-marker");
                map.remove_shared("--absent");
                map
            })
            .collect();
        assert_eq!(map_clone_count() - before, 1);
        assert!(removed.iter().all(|m| m.ptr_eq(&removed[0]) && *m == base));
        // A different value is a different edit.
        let mut other = base.clone();
        other.insert_shared("--w3cos-internal-test-marker", "2");
        assert_eq!(other.get("--w3cos-internal-test-marker"), Some("2"));
    }

    #[test]
    fn edit_shared_clones_once_per_base_and_edit() {
        let base: CustomProperties = (0..300)
            .map(|n| (format!("--v{n}"), n.to_string()))
            .collect();
        let stamp = |props: &mut CustomProperties, value: &str| {
            props.edit_shared("stamp", value, |p| {
                p.insert("--marker".into(), value.into());
            });
        };
        let before = map_clone_count();
        let mut first = base.clone();
        stamp(&mut first, "1");
        let mut second = base.clone();
        stamp(&mut second, "1");
        assert_eq!(
            map_clone_count(),
            before + 1,
            "second stamp reuses the first"
        );
        assert!(first.ptr_eq(&second));
        assert_eq!(first.get("--marker"), Some("1"));
        assert!(base.get("--marker").is_none());
        // Another value or another base is its own edit.
        let mut other_value = base.clone();
        stamp(&mut other_value, "2");
        assert!(!other_value.ptr_eq(&first));
        assert_eq!(other_value.get("--marker"), Some("2"));
        let mut other_base = base.clone();
        other_base.insert("--extra".into(), "x".into());
        stamp(&mut other_base, "1");
        assert!(!other_base.ptr_eq(&first));
        assert_eq!(other_base.get("--extra"), Some("x"));
        // Writing to a shared result unshares it and leaves the memo intact.
        first.insert("--marker".into(), "changed".into());
        let mut third = base.clone();
        stamp(&mut third, "1");
        assert_eq!(third.get("--marker"), Some("1"));
        assert!(third.ptr_eq(&second));
    }

    #[test]

    fn equal_maps_built_or_cloned_alike_compare_without_lookups() {
        let build = || -> CustomProperties {
            (0..400)
                .map(|n| (format!("--v{n}"), n.to_string()))
                .collect()
        };
        let (a, b) = (build(), build());
        assert!(!a.ptr_eq(&b));
        let before = eq_path_counts();
        assert_eq!(a, b);
        let mut c = a.clone();
        c.insert("--extra".into(), "1".into());
        c.remove("--extra");
        assert!(!a.ptr_eq(&c));
        assert_eq!(a, c);
        let after = eq_path_counts();
        assert_eq!(after.1, before.1, "shared layout needs no per-key lookups");
        assert_eq!(after.0, before.0 + 2);
        // A foreign map is rehashed onto the shared state when wrapped; its
        // insertion order differs, so the compare may need lookups but is exact.
        let foreign: HashMap<String, String> = (0..400)
            .map(|n| (format!("--v{n}"), n.to_string()))
            .collect();
        assert_eq!(CustomProperties::from(foreign), a);
    }

    #[test]
    fn different_insertion_order_still_compares_equal() {
        let forward: CustomProperties = (0..300)
            .map(|n| (format!("--v{n}"), n.to_string()))
            .collect();
        let backward: CustomProperties = (0..300)
            .rev()
            .map(|n| (format!("--v{n}"), n.to_string()))
            .collect();
        assert_eq!(forward, backward);
        let mut changed = backward.clone();
        changed.insert("--v3".into(), "other".into());
        assert_ne!(forward, changed);
    }

    #[test]
    fn eq_ignoring_skips_listed_keys_without_cloning() {
        let base: HashMap<String, String> = (0..200)
            .map(|i| (format!("--v{i}"), format!("{i}")))
            .collect();
        let mut left = CustomProperties::from(base.clone());
        let mut right = CustomProperties::from(base);
        left.insert("--run".into(), "1".into());
        right.insert("--run".into(), "2".into());
        right.insert("--ends".into(), "3,4".into());
        assert!(left != right);
        let before = map_clone_count();
        assert!(left.eq_ignoring(&right, &["--run", "--ends"]));
        assert!(right.eq_ignoring(&left, &["--run", "--ends"]));
        // A real difference is still seen, including one hidden by a same-size swap.
        right.insert("--v7".into(), "x".into());
        assert!(!left.eq_ignoring(&right, &["--run", "--ends"]));
        let mut other = CustomProperties::from(
            (0..200)
                .map(|i| (format!("--w{i}"), format!("{i}")))
                .collect::<HashMap<_, _>>(),
        );
        other.insert("--run".into(), "1".into());
        assert!(!left.eq_ignoring(&other, &["--run"]));
        assert!(CustomProperties::default().eq_ignoring(&left_only("--run"), &["--run"]));
        assert!(!CustomProperties::default().eq_ignoring(&left_only("--x"), &["--run"]));
        assert_eq!(map_clone_count(), before, "comparison must not clone a map");
    }

    fn left_only(key: &str) -> CustomProperties {
        let mut map = CustomProperties::default();
        map.insert(key.into(), "1".into());
        map
    }

    use super::*;

    #[test]
    fn clones_share_until_written() {
        let mut a: CustomProperties = [("--a".to_string(), "1".to_string())].into_iter().collect();
        let b = a.clone();
        assert!(a.ptr_eq(&b));
        assert_eq!(a, b);
        a.insert("--b".into(), "2".into());
        assert!(!a.ptr_eq(&b));
        assert_eq!(b.len(), 1);
        assert_eq!(a.len(), 2);
        assert_ne!(a, b);
    }

    #[test]
    fn no_op_writes_keep_the_map_shared() {
        let mut a: CustomProperties = [("--a".to_string(), "1".to_string())].into_iter().collect();
        let b = a.clone();
        a.insert("--a".into(), "1".into());
        a.remove("--missing");
        a.retain(|property, _| property.starts_with("--"));
        a.extend([("--a".to_string(), "1".to_string())]);
        assert!(a.ptr_eq(&b));
        a.retain(|_, _| false);
        assert!(a.is_empty());
        assert_eq!(b.len(), 1);
    }

    #[test]
    fn equal_contents_compare_equal_without_sharing() {
        let a: CustomProperties = [("--a".to_string(), "1".to_string())].into_iter().collect();
        let b: CustomProperties = [("--a".to_string(), "1".to_string())].into_iter().collect();
        assert!(!a.ptr_eq(&b));
        assert_eq!(a, b);
    }

    #[test]
    fn same_length_maps_with_one_different_value_are_unequal() {
        let entries = |last: &str| -> CustomProperties {
            (0..300)
                .map(|n| (format!("--v{n}"), n.to_string()))
                .chain([("--marker".to_string(), last.to_string())])
                .collect()
        };
        let a = entries("12");
        let b = entries("13");
        assert_eq!(a.len(), b.len());
        assert_ne!(a, b);
        assert_eq!(a, entries("12"));
    }

    #[test]
    fn fingerprint_follows_every_kind_of_mutation() {
        let base: CustomProperties = (0..20)
            .map(|n| (format!("--v{n}"), n.to_string()))
            .collect();
        // Force the fingerprint before each write, then compare to a fresh map.
        let mut a = base.clone();
        let mut b = base.clone();
        assert_eq!(a, b);
        a.insert("--v3".into(), "changed".into());
        assert_ne!(a, b);
        b.insert("--v3".into(), "changed".into());
        assert_eq!(a, b);
        a.remove("--v4");
        assert_ne!(a, b);
        b.remove("--v4");
        assert_eq!(a, b);
        a.retain(|property, _| property != "--v5");
        assert_ne!(a, b);
        b.retain(|property, _| property != "--v5");
        assert_eq!(a, b);
        // Mutation of a map that is no longer shared.
        a.insert("--v6".into(), "direct".into());
        assert_ne!(a, b);
        b.insert("--v6".into(), "direct".into());
        assert_eq!(a, b);
        // Unshared in-place write after the fingerprint was cached.
        let mut c = a.clone();
        assert_eq!(c, a);
        drop(a);
        c.insert("--v7".into(), "late".into());
        assert_ne!(c, b);
    }

    fn fresh_fingerprint(properties: &CustomProperties) -> u64 {
        Inner::from_map(properties.0.map.clone()).fingerprint()
    }

    #[test]
    fn incremental_fingerprint_matches_a_full_rehash_after_every_write() {
        let mut a: CustomProperties = (0..50)
            .map(|n| (format!("--v{n}"), n.to_string()))
            .collect();
        // Prime the cached fingerprint, then write through a shared clone.
        assert_eq!(a.0.fingerprint(), fresh_fingerprint(&a));
        let shared = a.clone();
        a.insert("--v1".into(), "other".into());
        assert_eq!(a.0.fingerprint(), fresh_fingerprint(&a));
        a.insert("--new".into(), "x".into());
        assert_eq!(a.0.fingerprint(), fresh_fingerprint(&a));
        a.remove("--v2");
        assert_eq!(a.0.fingerprint(), fresh_fingerprint(&a));
        a.retain(|property, _| !property.starts_with("--v3"));
        assert_eq!(a.0.fingerprint(), fresh_fingerprint(&a));
        a.extend([("--e1".to_string(), "1".to_string())]);
        assert_eq!(a.0.fingerprint(), fresh_fingerprint(&a));
        // The shared source is untouched.
        assert_eq!(shared.0.fingerprint(), fresh_fingerprint(&shared));
        assert_ne!(shared, a);
        // A write that never primed the fingerprint still hashes correctly.
        let mut b = shared.clone();
        b.insert("--late".into(), "1".into());
        assert_eq!(b.0.fingerprint(), fresh_fingerprint(&b));
        // Equal contents reached through different write orders agree.
        let mut c = shared.clone();
        c.insert("--late".into(), "1".into());
        assert_eq!(b, c);
    }

    #[test]
    fn heap_estimate_counts_shared_map_once_and_grows_with_entries() {
        let mut map = CustomProperties::new();
        let empty = map.estimated_heap_bytes();
        map.insert("--long-name".to_string(), "x".repeat(1000));
        let shared = map.clone();
        assert_eq!(map.allocation_addr(), shared.allocation_addr());
        assert!(map.estimated_heap_bytes() >= empty + 1000 + "--long-name".len());
        let mut edited = shared.clone();
        edited.insert("--other".to_string(), "y".to_string());
        assert_ne!(edited.allocation_addr(), map.allocation_addr());
    }

    #[test]
    fn unsharing_a_map_copies_its_table_but_not_its_text() {
        let base = CustomProperties::from_iter(
            (0..64).map(|i| (format!("--theme-color-{i}"), format!("#{i:06x}"))),
        );
        let mut marked = base.clone();
        marked.insert("--w3cos-internal-marker".into(), "1".into());
        assert!(!marked.ptr_eq(&base));
        for (key, value) in base.iter() {
            let (marked_key, marked_value) = marked.get_key_value(key).unwrap();
            assert_eq!(marked_key.as_ptr(), key.as_ptr());
            assert_eq!(marked_value.as_ptr(), value.as_ptr());
        }
        // Overwriting a value keeps the stored key's text.
        let key_text = marked.get_key_value("--theme-color-3").unwrap().0.as_ptr();
        marked.insert("--theme-color-3".into(), "red".into());
        assert_eq!(
            marked.get_key_value("--theme-color-3").unwrap().0.as_ptr(),
            key_text
        );
        assert_eq!(marked.get("--theme-color-3"), Some("red"));
        assert_eq!(base.get("--theme-color-3"), Some("#000003"));
        // The shared text is charged once across both maps.
        let text: usize = base.iter().map(|(k, v)| k.len() + v.len()).sum();
        let alone = CustomProperties::from_iter(
            (0..64).map(|i| (format!("--theme-color-{i}"), format!("#{i:06x}"))),
        );
        assert!(
            base.estimated_heap_bytes() + marked.estimated_heap_bytes()
                < 2 * alone.estimated_heap_bytes()
        );
        assert!(alone.estimated_heap_bytes() > text);
    }

    fn theme(n: usize) -> CustomProperties {
        (0..n)
            .map(|i| (format!("--theme-{i}"), format!("#{i:06x}")))
            .collect()
    }

    fn flat_copy(properties: &CustomProperties) -> CustomProperties {
        properties
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn full_rehash(properties: &CustomProperties) -> u64 {
        properties
            .iter()
            .fold(properties.len() as u64, |acc, (k, v)| {
                acc.wrapping_add(entry_hash(k, v))
            })
    }

    #[test]
    fn unsharing_a_large_map_overlays_it_instead_of_copying_the_table() {
        let base = theme(1000);
        let mut marked = base.clone();
        marked.insert("--w3cos-internal-marker".into(), "1".into());
        assert!(!marked.ptr_eq(&base));
        assert!(marked.0.overlay.is_some());
        assert!(marked.0.map.is_empty());
        assert!(marked.estimated_heap_bytes() * 20 < base.estimated_heap_bytes());
        assert_eq!(marked.len(), 1001);
        assert_eq!(marked.get("--w3cos-internal-marker"), Some("1"));
        assert_eq!(marked.get("--theme-7"), Some("#000007"));
        assert_eq!(base.get("--w3cos-internal-marker"), None);
        // Overlay text is the base's text, not a copy.
        let (key, value) = marked.get_key_value("--theme-7").unwrap();
        let (base_key, base_value) = base.get_key_value("--theme-7").unwrap();
        assert_eq!(
            (key.as_ptr(), value.as_ptr()),
            (base_key.as_ptr(), base_value.as_ptr())
        );
        assert_eq!(marked, flat_copy(&marked));
        assert_eq!(marked.iter().count(), 1001);
    }

    #[test]
    fn overlay_overrides_and_removals_read_through_correctly() {
        let base = theme(300);
        let mut a = base.clone();
        a.insert("--theme-1".into(), "red".into());
        a.remove("--theme-2");
        a.insert("--extra".into(), "x".into());
        assert_eq!(a.get("--theme-1"), Some("red"));
        assert_eq!(a.get("--theme-2"), None);
        assert!(!a.contains_key("--theme-2"));
        assert_eq!(a.len(), 300);
        assert_eq!(a.iter().count(), 300);
        assert_eq!(a.keys().filter(|k| *k == "--theme-1").count(), 1);
        // Re-adding a removed base key and removing an overlay-only key.
        a.insert("--theme-2".into(), "back".into());
        a.remove("--extra");
        assert_eq!(a.get("--theme-2"), Some("back"));
        assert_eq!(a.len(), 300);
        assert_eq!(a, flat_copy(&a));
        assert_eq!(base.get("--theme-1"), Some("#000001"));
        assert_eq!(base.len(), 300);
        // Restoring the base value makes it equal to the base again.
        a.insert("--theme-1".into(), "#000001".into());
        a.insert("--theme-2".into(), "#000002".into());
        assert_eq!(a, base);
    }

    #[test]
    fn overlay_fingerprint_matches_a_full_rehash_after_every_write() {
        let base = theme(200);
        assert_eq!(base.0.fingerprint(), full_rehash(&base));
        let mut a = base.clone();
        a.insert("--theme-3".into(), "z".into());
        assert_eq!(a.0.fingerprint(), full_rehash(&a));
        a.remove("--theme-4");
        assert_eq!(a.0.fingerprint(), full_rehash(&a));
        a.retain(|property, _| property != "--theme-5");
        assert_eq!(a.0.fingerprint(), full_rehash(&a));
        // A shared overlay unshares by copying only its own entries.
        let b = a.clone();
        let mut c = a.clone();
        c.insert("--late".into(), "1".into());
        assert!(c.0.overlay.is_some());
        assert_eq!(c.0.fingerprint(), full_rehash(&c));
        assert_eq!(b, a);
        assert_ne!(c, a);
        // An overlay built without a primed base fingerprint hashes correctly.
        let fresh = theme(200);
        let mut d = fresh.clone();
        d.insert("--late".into(), "1".into());
        assert_eq!(d.0.fingerprint(), full_rehash(&d));
    }

    #[test]
    fn retain_on_an_overlay_drops_base_and_own_entries() {
        let mut base = theme(150);
        base.insert("--w3cos-internal-a".into(), "1".into());
        let mut child = base.clone();
        child.insert("--w3cos-internal-b".into(), "2".into());
        child.retain(|property, _| !property.starts_with("--w3cos-internal-"));
        assert!(child.0.overlay.is_some());
        assert_eq!(child.len(), 150);
        assert!(!child.contains_key("--w3cos-internal-a"));
        assert!(!child.contains_key("--w3cos-internal-b"));
        assert_eq!(child, theme(150));
        assert_eq!(base.get("--w3cos-internal-a"), Some("1"));
    }

    #[test]
    fn large_overlays_fold_back_into_a_flat_map() {
        let base = theme(500);
        let mut a = base.clone();
        for i in 0..=OVERLAY_MAX_LOCAL {
            a.insert(format!("--own-{i}"), i.to_string());
        }
        assert!(a.0.overlay.is_none());
        assert_eq!(a.len(), 500 + OVERLAY_MAX_LOCAL + 1);
        assert_eq!(a.0.fingerprint(), full_rehash(&a));
        assert_eq!(a, flat_copy(&a));
        assert_eq!(base.len(), 500);
    }

    #[test]
    fn small_maps_still_unshare_by_copying() {
        let base = theme(OVERLAY_MIN_BASE - 1);
        let mut a = base.clone();
        a.insert("--x".into(), "1".into());
        assert!(a.0.overlay.is_none());
        assert_eq!(a.len(), OVERLAY_MIN_BASE);
    }

    #[test]
    fn shared_base_compare_and_fingerprint_match_full_walk() {
        fn sorted(map: &CustomProperties) -> Vec<(String, String)> {
            let mut entries: Vec<_> = map
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            entries.sort();
            entries
        }
        fn walked_fingerprint(map: &CustomProperties) -> u64 {
            map.iter().fold(map.len() as u64, |acc, (k, v)| {
                acc.wrapping_add(entry_hash(k, v))
            })
        }
        let base: CustomProperties = (0..200)
            .map(|n| (format!("--v{n}"), n.to_string()))
            .collect();
        let _ = base.0.fingerprint();
        type Edit = fn(&mut CustomProperties);
        let edits: Vec<Edit> = vec![
            |_| {},
            |m| {
                m.insert("--v3".into(), "3".into());
            },
            |m| {
                m.insert("--v3".into(), "x".into());
            },
            |m| {
                m.insert("--new".into(), "1".into());
            },
            |m| {
                m.insert("--new".into(), "2".into());
            },
            |m| {
                m.remove("--v7");
            },
            |m| {
                m.remove("--v8");
            },
            |m| {
                m.remove("--v7");
                m.insert("--v7".into(), "7".into());
            },
            |m| {
                m.insert("--new".into(), "1".into());
                m.remove("--new");
            },
            |m| {
                m.remove("--v7");
                m.insert("--new".into(), "1".into());
            },
            |m| {
                m.insert("--new".into(), "1".into());
                m.remove("--v7");
            },
        ];
        let maps: Vec<CustomProperties> = edits
            .iter()
            .map(|edit| {
                let mut map = base.clone();
                edit(&mut map);
                map
            })
            .collect();
        let mut all = maps.clone();
        all.push(base.clone());
        for left in &all {
            assert_eq!(left.0.fingerprint(), walked_fingerprint(left));
            for right in &all {
                assert_eq!(left == right, sorted(left) == sorted(right));
                for ignored in [&["--v3"][..], &["--new", "--v7"][..], &[][..]] {
                    let strip = |map: &CustomProperties| {
                        let mut entries = sorted(map);
                        entries.retain(|(key, _)| !ignored.contains(&key.as_str()));
                        entries
                    };
                    assert_eq!(
                        left.eq_ignoring(right, ignored),
                        strip(left) == strip(right)
                    );
                }
            }
        }
        // A fresh overlay (no inherited fingerprint) derives the same value.
        let mut fresh = base.clone();
        fresh.insert("--z".into(), "1".into());
        let rebuilt = CustomProperties(Arc::new(Inner {
            map: HashMap::with_hasher(shared_state()),
            overlay: fresh.0.overlay.clone(),
            fingerprint: OnceLock::new(),
            filter: AtomicU64::new(0),
            flags: AtomicU8::new(0),
        }));
        assert_eq!(rebuilt.0.fingerprint(), walked_fingerprint(&fresh));
        assert_eq!(rebuilt, fresh);
    }

    /// `get` / `contains_key` answer exactly what a scan of the entries
    /// answers, for internal `--w3cos-internal-*` markers and ordinary
    /// properties alike, across every mutation path (flat maps, overlays on
    /// large shared maps, shared-edit memoization, clones, serde).
    #[test]
    fn lookups_match_a_scan_after_every_kind_of_mutation() {
        const KEYS: [&str; 8] = [
            "--w3cos-internal-vertical-align-keyword",
            "--w3cos-internal-vertical-align-length",
            "--w3cos-internal-inline-formatting-context",
            "--w3cos-internal-stretch",
            "--theme-3",
            "--theme-150",
            "--marker",
            "--missing",
        ];
        fn check(map: &CustomProperties, model: &HashMap<String, String>) {
            assert_eq!(map.len(), model.len());
            assert_eq!(map.is_empty(), model.is_empty());
            for key in KEYS.iter().copied().chain(model.keys().map(String::as_str)) {
                let expected = model.get(key).map(String::as_str);
                assert_eq!(map.get(key), expected, "get {key}");
                assert_eq!(
                    map.contains_key(key),
                    expected.is_some(),
                    "contains_key {key}"
                );
            }
        }
        fn model_of(map: &CustomProperties) -> HashMap<String, String> {
            map.iter()
                .map(|(key, value)| (key.to_string(), value.to_string()))
                .collect()
        }
        // Empty map.
        let mut map = CustomProperties::new();
        let mut model = HashMap::new();
        check(&map, &model);
        // Ordinary custom properties only, then internal markers stamped,
        // overwritten, removed and cleared.
        for i in 0..6 {
            let (k, v) = (format!("--theme-{i}"), i.to_string());
            map.insert(k.clone(), v.clone());
            model.insert(k, v);
        }
        check(&map, &model);
        for (k, v) in [
            ("--w3cos-internal-vertical-align-keyword", "middle"),
            ("--w3cos-internal-vertical-align-length", "4px"),
            ("--w3cos-internal-vertical-align-keyword", "top"),
        ] {
            map.insert(k.into(), v.into());
            model.insert(k.into(), v.into());
            check(&map, &model);
        }
        let snapshot = map.clone();
        let snapshot_model = model.clone();
        map.remove("--w3cos-internal-vertical-align-length");
        model.remove("--w3cos-internal-vertical-align-length");
        check(&map, &model);
        map.retain(|key, _| !key.starts_with("--w3cos-internal-"));
        model.retain(|key, _| !key.starts_with("--w3cos-internal-"));
        check(&map, &model);
        // The clone kept its own entries.
        check(&snapshot, &snapshot_model);
        map.extend([("--w3cos-internal-stretch".to_string(), "1".to_string())]);
        model.insert("--w3cos-internal-stretch".into(), "1".into());
        check(&map, &model);
        let json = serde_json::to_string(&map).unwrap();
        let decoded: CustomProperties = serde_json::from_str(&json).unwrap();
        check(&decoded, &model);
        map.clear();
        model.clear();
        check(&map, &model);
        check(&snapshot, &snapshot_model);

        // A large shared theme: writes overlay it, and `insert_shared` /
        // `remove_shared` go through the shared-edit memo.
        let theme: CustomProperties = (0..200)
            .map(|i| (format!("--theme-{i}"), i.to_string()))
            .collect();
        let theme_model = model_of(&theme);
        check(&theme, &theme_model);
        for _ in 0..2 {
            let mut stamped = theme.clone();
            stamped.insert_shared("--w3cos-internal-inline-formatting-context", "1");
            let mut stamped_model = theme_model.clone();
            stamped_model.insert(
                "--w3cos-internal-inline-formatting-context".into(),
                "1".into(),
            );
            check(&stamped, &stamped_model);
            stamped.insert(
                "--w3cos-internal-vertical-align-keyword".into(),
                "sub".into(),
            );
            stamped_model.insert(
                "--w3cos-internal-vertical-align-keyword".into(),
                "sub".into(),
            );
            check(&stamped, &stamped_model);
            let merged = stamped.clone();
            stamped.remove_shared("--w3cos-internal-inline-formatting-context");
            stamped_model.remove("--w3cos-internal-inline-formatting-context");
            check(&stamped, &stamped_model);
            stamped.remove("--w3cos-internal-vertical-align-keyword");
            stamped_model.remove("--w3cos-internal-vertical-align-keyword");
            check(&stamped, &stamped_model);
            check(&merged, &{
                let mut m = stamped_model.clone();
                m.insert(
                    "--w3cos-internal-inline-formatting-context".into(),
                    "1".into(),
                );
                m.insert(
                    "--w3cos-internal-vertical-align-keyword".into(),
                    "sub".into(),
                );
                m
            });
            check(&theme, &theme_model);
        }
    }

    fn filter_scan_count() -> usize {
        FILTER_SCANS.with(std::cell::Cell::get)
    }

    #[test]
    fn key_filter_maintained_incrementally_across_inserts_overlays_and_removes() {
        let before = filter_scan_count();

        // Empty map starts ready: no scan on queries or inserts.
        let mut map = CustomProperties::new();
        assert!(!map.may_contain("--absent"));
        map.insert("--alpha".into(), "1".into());
        map.insert("--beta".into(), "2".into());
        map.insert("--alpha".into(), "1b".into()); // overwrite
        assert!(map.may_contain("--alpha"));
        assert!(map.may_contain("--beta"));
        assert_eq!(map.get("--alpha"), Some("1b"));
        assert_eq!(map.get("--missing"), None);
        assert_eq!(filter_scan_count(), before);

        // Removing down to empty restores an exact empty filter with zero scans.
        assert_eq!(map.remove("--alpha").as_deref(), Some("1b"));
        assert_eq!(map.remove("--alpha"), None);
        assert_eq!(map.remove("--beta").as_deref(), Some("2"));
        assert!(!map.may_contain("--alpha"));
        assert!(!map.may_contain("--beta"));
        assert_eq!(filter_scan_count(), before);

        // Large map built via FromIterator starts with a warm filter; overlays
        // inherit it and maintain it across insert, insert_shared, remove,
        // remove_shared, and fold_large_overlay without any full rescan.
        let theme: CustomProperties = (0..300)
            .map(|i| (format!("--theme-{i}"), i.to_string()))
            .collect();
        assert!(theme.may_contain("--theme-0"));
        assert!(theme.may_contain("--theme-299"));
        assert_eq!(filter_scan_count(), before);

        let mut ov = theme.clone();
        ov.insert("--w3cos-internal-marker-a".into(), "1".into());
        ov.insert_shared("--w3cos-internal-marker-b", "2");
        assert!(ov.0.overlay.is_some());
        assert_eq!(ov.get("--w3cos-internal-marker-a"), Some("1"));
        assert_eq!(ov.get("--w3cos-internal-marker-b"), Some("2"));
        assert_eq!(ov.get("--theme-150"), Some("150"));
        assert_eq!(ov.get("--not-present-anywhere"), None);
        assert_eq!(filter_scan_count(), before);

        // Removing from overlay does not trigger a rescan and never causes a
        // false negative for remaining keys.
        ov.remove_shared("--w3cos-internal-marker-b");
        assert_eq!(ov.get("--w3cos-internal-marker-b"), None);
        assert_eq!(ov.remove("--theme-7").as_deref(), Some("7"));
        assert_eq!(ov.get("--theme-7"), None);
        assert_eq!(theme.get("--theme-7"), Some("7"));
        assert_eq!(filter_scan_count(), before);

        // Folding a large overlay into a flat map keeps the filter warm.
        for i in 0..=OVERLAY_MAX_LOCAL {
            ov.insert(format!("--extra-{i}"), i.to_string());
        }
        assert!(ov.0.overlay.is_none());
        for i in 0..=OVERLAY_MAX_LOCAL {
            let k = format!("--extra-{i}");
            assert!(ov.may_contain(&k));
            assert_eq!(ov.get(&k), Some(i.to_string().as_str()));
        }
        for i in 0..300 {
            if i == 7 {
                continue;
            }
            let k = format!("--theme-{i}");
            assert!(ov.may_contain(&k));
            assert_eq!(ov.get(&k), Some(i.to_string().as_str()));
        }
        assert_eq!(filter_scan_count(), before);

        // Clear resets to an exact empty filter with zero scans.
        ov.clear();
        assert!(!ov.may_contain("--theme-0"));
        assert_eq!(filter_scan_count(), before);
    }

    #[test]
    fn overlay_compute_filter_reuses_and_caches_cold_base_filter() {
        // Construct a cold base (filter == 0) via Inner::from_map directly.
        let mut raw = HashMap::with_hasher(shared_state());
        for i in 0..200 {
            raw.insert(Text::from(format!("--cold-{i}")), Text::from(i.to_string()));
        }
        let base = CustomProperties(Arc::new(Inner::from_map(raw)));
        assert_eq!(base.0.filter.load(Relaxed), 0);

        let mut ov1 = base.clone();
        ov1.insert("--ov1-key".into(), "a".into());
        // Insert called may_contain on the cold base -> computed base filter once.
        let after_first = base.0.filter.load(Relaxed);
        assert_ne!(after_first, 0);
        assert!(ov1.may_contain("--ov1-key"));
        assert!(ov1.may_contain("--cold-42"));

        // Now force a cold overlay on top of a cold base to exercise
        // Inner::compute_filter's Some(overlay) branch directly.
        base.0.filter.store(0, Relaxed);
        ov1.0.filter.store(0, Relaxed);
        let before = filter_scan_count();
        assert!(ov1.may_contain("--ov1-key"));
        assert!(ov1.may_contain("--cold-199"));
        // 1 scan for overlay (local fold) + 1 scan for base (cached on base).
        assert_eq!(filter_scan_count() - before, 2);
        assert_ne!(base.0.filter.load(Relaxed), 0);

        // A second overlay on the same base inherits the cached base filter:
        // zero additional scans!
        let before2 = filter_scan_count();
        let mut ov2 = base.clone();
        ov2.insert("--ov2-key".into(), "b".into());
        assert!(ov2.may_contain("--ov2-key"));
        assert!(ov2.may_contain("--cold-0"));
        assert_eq!(filter_scan_count(), before2);
    }

    #[test]
    fn key_filter_handles_bit_collisions_and_retain() {
        // Two distinct keys with the same length, mid byte, and last byte
        // necessarily share the exact same key_bit.
        let k1 = "--collision-a";
        let k2 = "--cXllision-a".to_string();
        assert_eq!(key_bit(k1), key_bit(&k2));

        let mut map = CustomProperties::new();
        map.insert(k1.into(), "v1".into());
        map.insert(k2.clone(), "v2".into());
        assert_eq!(map.remove(k1).as_deref(), Some("v1"));
        assert_eq!(map.get(k1), None);
        assert!(map.may_contain(&k2));
        assert_eq!(map.get(&k2), Some("v2"));

        // Retain dropping all entries sets FILTER_READY (no scan needed).
        let before = filter_scan_count();
        map.retain(|_, _| false);
        assert!(!map.may_contain(&k2));
        assert_eq!(filter_scan_count(), before);

        // Partial retain recomputes filter cleanly on next query.
        map.insert("--keep".into(), "1".into());
        map.insert("--drop".into(), "2".into());
        map.retain(|k, _| k == "--keep");
        assert!(map.may_contain("--keep"));
        assert_eq!(map.get("--keep"), Some("1"));
        assert_eq!(map.get("--drop"), None);
    }
}
