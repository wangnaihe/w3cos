//! Per-pass layout result and intrinsic-size caches.
//!
//! Blink keeps the last `NGLayoutResult` on each `LayoutBox` and reuses it
//! when the new `NGConstraintSpace` matches (`LayoutBox::CachedLayoutResult`),
//! and caches `MinMaxSizes` per box (`LayoutBox::IntrinsicLogicalWidths`).
//! Without them a flex item is laid out once to measure its content and
//! again at its flexed size, at every nesting level, which is exponential
//! in the depth of nested flex containers.
//!
//! This first cut keys entries on the box's index in one pass's flat tree
//! and the full constraint space, so a hit replays the exact same inputs.
//! Subtrees with grid containers are not cached: grid layout publishes
//! subgrid tracks through thread-local side channels a replay would skip.

use std::cell::RefCell;

use super::ConstraintSpace;
use super::LayoutResult;
use super::block::MinMax;
use crate::layout::FlatNodeInfo;

type Sized = Option<(f32, Option<f32>)>;

struct LayoutEntry {
    space: ConstraintSpace,
    force_bfc_root: bool,
    sized: Sized,
    result: LayoutResult,
}

struct MinMaxEntry {
    space: ConstraintSpace,
    block: Option<f32>,
    result: MinMax,
}

type EntryTables = (Vec<Vec<LayoutEntry>>, Vec<Vec<MinMaxEntry>>);

struct Pass {
    flat_ptr: usize,
    flat_len: usize,
    /// The box's subtree holds no grid container (cacheable).
    cacheable: Vec<bool>,
    /// Nothing in the subtree resolves a percentage against the
    /// containing block's block size (Blink's
    /// `DependsOnPercentageBlockSize`), so `percentage_block` and
    /// `fixed_block_indefinite` cannot change the result.
    block_free: Vec<bool>,
    /// `W3COS_TABLE_BLOCK_FREE=verify`: `block_free` without the table
    /// relaxation (empty otherwise).
    strict_block_free: Vec<bool>,
    /// `W3COS_VWORDS_SIZE_FREE=verify`: subtree bits without the
    /// virtual-words relaxation (`STRICT_BLOCK_FREE` | `STRICT_INLINE_FREE`;
    /// empty otherwise).
    strict_vwords: Vec<u8>,
    /// Nothing in the subtree resolves a percentage against the inline
    /// size, so min/max-content sizes do not depend on `available_inline`
    /// (Blink's `MinMaxSizes` cache ignores the available inline size).
    inline_free: Vec<bool>,
    layouts: Vec<Vec<LayoutEntry>>,
    min_max: Vec<Vec<MinMaxEntry>>,
    /// Per box, filled on first read: `MARKERS_READ` plus style-marker bits
    /// (styles do not change within a pass).
    markers: Vec<u8>,
    /// Box-tree mode: marker bits read this pass are also kept in the
    /// patch memo's flag slots (valid until the box is restyled).
    marker_memo: bool,
    /// Per box, filled on first read: `MARKERS_READ` plus the summary bits
    /// of the boxes it is the containing block for (`cb_child_bits`).
    cb_bits: Vec<u8>,
    /// The boxes holding `layouts` or `min_max` entries, each once (the
    /// rest of both tables is empty).
    touched: Vec<usize>,
    /// Cross-flush identity of each box's layout inputs (empty when the
    /// retained cache is off): see [`fingerprints`].
    fp: Vec<u64>,
}

/// Layout results kept across flushes (Blink keeps the last
/// `NGLayoutResult` on the `LayoutBox` until `NeedsLayout` is set). A box
/// is found again by the fingerprint of its subtree's inputs, so a box
/// that moved (a streamed message pushes later ones down) still hits.
#[derive(Default)]
struct Retained {
    layouts: w3cos_std::fxhash::FxHashMap<u64, (usize, Vec<LayoutEntry>)>,
    min_max: w3cos_std::fxhash::FxHashMap<u64, Vec<MinMaxEntry>>,
    /// Flat length of the pass that last replaced the kept results.
    tree_len: usize,
}

/// A small pass (a splice's subtree) adds its results to the kept ones when
/// it is small against the tree they came from, not against how many there
/// are (`W3COS_RETAIN_MERGE_BY_TREE=0` restores the count test).
fn retain_merge_by_tree() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        matches!(
            std::env::var("W3COS_RETAIN_MERGE_BY_TREE").ok().as_deref(),
            Some("1")
        )
    })
}

thread_local! {
    static PASSES: RefCell<Vec<Pass>> = const { RefCell::new(Vec::new()) };
    /// Emptied per-box entry tables of finished passes, reused by the next
    /// pass instead of allocating and dropping one slot per box.
    static TABLES: RefCell<Vec<EntryTables>> = const { RefCell::new(Vec::new()) };
    static RETAINED: RefCell<Retained> = RefCell::new(Retained::default());
}

/// Layout results are kept across flushes (Blink's CachedLayoutResult on
/// the box); `W3COS_LAYOUT_NG_RETAIN=0` turns retention off.
fn retain_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("W3COS_LAYOUT_NG_RETAIN").ok().as_deref(),
            Some("0") | Some("false")
        )
    })
}

fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        !matches!(
            std::env::var("W3COS_LAYOUT_NG_CACHE").ok().as_deref(),
            Some("0") | Some("false")
        )
    })
}

/// `W3COS_LAYOUT_NG_CACHE_STATS` prints boxes with many cache entries.
fn stats_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("W3COS_LAYOUT_NG_CACHE_STATS").is_some())
}

/// Caching is active while the returned guard lives.
pub(super) struct PassGuard(bool);

impl Drop for PassGuard {
    fn drop(&mut self) {
        if self.0 {
            PASSES.with(|passes| {
                let mut passes = passes.borrow_mut();
                let mut pass = passes.pop();
                let top_level = passes.is_empty();
                drop(passes);
                if top_level
                    && let Some(pass) = pass.as_mut()
                    && !pass.fp.is_empty()
                {
                    retain(pass);
                }
                if top_level && super::inline::lines_retain_enabled() {
                    super::inline::note_lines_pass_end();
                    PASS_SUBTREE.with(|slot| {
                        let mut slot = slot.borrow_mut();
                        slot.0 = 0;
                        slot.1 = 0;
                    });
                }
                if let Some(pass) = pass.as_ref()
                    && stats_enabled()
                {
                    for (i, (l, m)) in pass.layouts.iter().zip(pass.min_max.iter()).enumerate() {
                        if l.len() + m.len() > 4 {
                            eprintln!("[ng-cache] #{i} layouts {} minmax {}", l.len(), m.len());
                            for e in l.iter().take(6) {
                                eprintln!(
                                    "   L sized={:?} force={} {:?}",
                                    e.sized, e.force_bfc_root, e.space
                                );
                            }
                            for e in m.iter().take(6) {
                                eprintln!("   M block={:?} {:?}", e.block, e.space);
                            }
                        }
                    }
                }
                if let Some(pass) = pass {
                    recycle_tables(pass);
                }
            });
        }
    }
}

/// Empty `pass`'s entry tables (only its touched slots hold entries) and
/// keep them for the next pass.
fn recycle_tables(pass: Pass) {
    let Pass {
        mut layouts,
        mut min_max,
        touched,
        ..
    } = pass;
    for index in touched {
        layouts[index].clear();
        min_max[index].clear();
    }
    TABLES.with(|tables| {
        let mut tables = tables.borrow_mut();
        if tables.len() < 4 {
            tables.push((layouts, min_max));
        }
    });
}

fn entry_tables(len: usize) -> EntryTables {
    let (mut layouts, mut min_max) = TABLES
        .with(|tables| tables.borrow_mut().pop())
        .unwrap_or_default();
    layouts.truncate(len);
    layouts.resize_with(len, Vec::new);
    min_max.truncate(len);
    min_max.resize_with(len, Vec::new);
    (layouts, min_max)
}

pub(super) fn begin_pass(flat: &[FlatNodeInfo]) -> PassGuard {
    if !enabled() {
        return PassGuard(false);
    }
    let mut cacheable = vec![true; flat.len()];
    let mut block_free = vec![true; flat.len()];
    let mut inline_free = vec![true; flat.len()];
    // Subtree flags: a box is clean when it and every box below it is.
    // Flags of boxes not restyled since the last patch pass carry over.
    let hint = PATCH_HINT
        .with(|hint| hint.get())
        .filter(|h| h.flat_ptr == flat.as_ptr() as usize && h.flat_len == flat.len());
    let mut memo = hint.and_then(|h| {
        OWN_MEMO.with(|memo| {
            let mut memo = memo.borrow_mut();
            if memo
                .as_ref()
                .is_some_and(|m| m.epoch == h.epoch && m.flags.len() == flat.len())
            {
                memo.take()
            } else {
                None
            }
        })
    });
    // Box-tree mode: the subtree bits of the last pass over this tree hold
    // for every box but the reset ones and their ancestors.
    if let Some(m) = memo.as_mut()
        && m.sub.len() == flat.len()
    {
        let mut sub = std::mem::take(&mut m.sub);
        let mut chain = Vec::new();
        for index in std::mem::take(&mut m.flag_dirty) {
            let mut at = Some(index);
            while let Some(i) = at {
                chain.push(i);
                at = flat[i].parent;
            }
        }
        chain.sort_unstable_by(|a, b| b.cmp(a));
        chain.dedup();
        for index in chain {
            let flags = own_flags(flat, index, &mut m.flags[index]);
            let mut bits = (flags & 1 == 0) as u8 * SUB_CACHEABLE
                | (flags & 2 == 0) as u8 * SUB_BLOCK_FREE
                | (flags & 4 == 0) as u8 * SUB_INLINE_FREE;
            let end = flat[index].subtree_end.max(index + 1).min(flat.len());
            let mut child = index + 1;
            while child < end {
                bits &= sub[child];
                child = flat[child].subtree_end.max(child + 1);
            }
            sub[index] = bits;
        }
        for (index, bits) in sub.iter().enumerate() {
            cacheable[index] = bits & SUB_CACHEABLE != 0;
            block_free[index] = bits & SUB_BLOCK_FREE != 0;
            inline_free[index] = bits & SUB_INLINE_FREE != 0;
        }
        m.sub = sub;
    } else {
        begin_pass_flags(
            flat,
            memo.as_mut(),
            &mut cacheable,
            &mut block_free,
            &mut inline_free,
        );
    }
    // Box-tree mode: style-marker bits kept since the last pass over this
    // tree (reset with the box's flags when it is restyled).
    let marker_memo = memo.is_some() && box_tree_enabled();
    let markers = match memo.as_ref() {
        Some(m) if marker_memo => m
            .flags
            .iter()
            .map(|&f| {
                if f & MEMO_MARKERS_VALID != 0 {
                    MARKERS_READ | (f >> MEMO_MARKERS_SHIFT) & MEMO_MARKERS_MASK
                } else {
                    0
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    if let Some(memo) = memo {
        OWN_MEMO.with(|slot| *slot.borrow_mut() = Some(memo));
    }
    let nested = PASSES.with(|passes| !passes.borrow().is_empty());
    let fp = if retain_enabled() && !nested {
        take_fingerprints(flat)
            .or_else(|| fingerprints(flat))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let strict_block_free = if table_block_free_mode() == 2 {
        strict_block_free(flat)
    } else {
        Vec::new()
    };
    let strict_vwords = if vwords_size_free_mode() == 2 {
        strict_vwords(flat)
    } else {
        Vec::new()
    };
    let (layouts, min_max) = entry_tables(flat.len());
    PASSES.with(|passes| {
        passes.borrow_mut().push(Pass {
            flat_ptr: flat.as_ptr() as usize,
            flat_len: flat.len(),
            cacheable,
            block_free,
            strict_block_free,
            strict_vwords,
            inline_free,
            layouts,
            min_max,
            markers,
            marker_memo,
            cb_bits: Vec::new(),
            touched: Vec::new(),
            fp,
        })
    });
    PassGuard(true)
}

/// Subtree `block_free` without the `W3COS_TABLE_BLOCK_FREE` relaxation.
fn strict_block_free(flat: &[FlatNodeInfo]) -> Vec<bool> {
    let mut free = vec![true; flat.len()];
    for index in (0..flat.len()).rev() {
        let mut ok = !percent_dependence(&flat[index], false, vwords_size_free_mode() != 0).0;
        let end = flat[index].subtree_end.max(index + 1).min(flat.len());
        let mut child = index + 1;
        while child < end {
            ok &= free[child];
            child = flat[child].subtree_end.max(child + 1);
        }
        free[index] = ok;
    }
    free
}

const STRICT_BLOCK_FREE: u8 = 1;
const STRICT_INLINE_FREE: u8 = 2;

/// Subtree `block_free` / `inline_free` bits without the
/// `W3COS_VWORDS_SIZE_FREE` relaxation.
fn strict_vwords(flat: &[FlatNodeInfo]) -> Vec<u8> {
    let tables = table_block_free_mode() != 0;
    let mut free = vec![0u8; flat.len()];
    for index in (0..flat.len()).rev() {
        let (block, inline, _) = percent_dependence(&flat[index], tables, false);
        let mut bits = (!block as u8) * STRICT_BLOCK_FREE | (!inline as u8) * STRICT_INLINE_FREE;
        let end = flat[index].subtree_end.max(index + 1).min(flat.len());
        let mut child = index + 1;
        while child < end {
            bits &= free[child];
            child = flat[child].subtree_end.max(child + 1);
        }
        free[index] = bits;
    }
    free
}

/// `W3COS_VWORDS_SIZE_FREE=verify`: the subtree of `index` is block- or
/// inline-free in this pass only because virtual-word leaves count as
/// size-free, so a cache hit there is laid out again and compared.
fn vwords_relaxed(flat: &[FlatNodeInfo], index: usize) -> bool {
    vwords_size_free_mode() == 2
        && with_pass(flat, index, |pass| {
            let Some(&strict) = pass.strict_vwords.get(index) else {
                return false;
            };
            (pass.block_free[index] && strict & STRICT_BLOCK_FREE == 0)
                || (pass.inline_free[index] && strict & STRICT_INLINE_FREE == 0)
        })
        .unwrap_or(false)
}

/// `W3COS_VWORDS_SIZE_FREE=verify`: compare a kept result with a fresh one.
fn vwords_check<T: std::fmt::Debug>(index: usize, what: &str, kept: &T, fresh: &T) {
    VWORDS_SIZE_FREE_CHECKS.with(|n| n.set(n.get() + 1));
    if format!("{fresh:?}") != format!("{kept:?}") {
        VWORDS_SIZE_FREE_MISMATCHES.with(|n| n.set(n.get() + 1));
        eprintln!("[vwords-size-free-verify] mismatch at box #{index} ({what})");
    }
}

/// One box's own cache-dependence flags (`FLAGS_VALID` plus grid,
/// block-percent and inline-percent bits), kept in `slot` once read.
fn own_flags(flat: &[FlatNodeInfo], index: usize, slot: &mut u8) -> u8 {
    if *slot & FLAGS_VALID != 0 {
        return *slot & OWN_FLAG_BITS;
    }
    let (block_dep, inline_dep, grid) = percent_dependence(
        &flat[index],
        table_block_free_mode() != 0,
        vwords_size_free_mode() != 0,
    );
    let flags = FLAGS_VALID | grid as u8 | (block_dep as u8) << 1 | (inline_dep as u8) << 2;
    *slot = (*slot & !OWN_FLAG_BITS) | flags;
    flags
}

/// Subtree cacheability bits of every box, bottom up (also recorded in
/// the memo, when there is one, for the next pass over the same tree).
fn begin_pass_flags(
    flat: &[FlatNodeInfo],
    mut memo: Option<&mut OwnMemo>,
    cacheable: &mut [bool],
    block_free: &mut [bool],
    inline_free: &mut [bool],
) {
    let record = memo
        .as_ref()
        .is_some_and(|m| m.flags.len() == flat.len() && box_tree_enabled());
    let mut sub = if record {
        vec![0u8; flat.len()]
    } else {
        Vec::new()
    };
    for index in (0..flat.len()).rev() {
        let own = match memo.as_mut() {
            Some(m) if m.flags.len() == flat.len() => own_flags(flat, index, &mut m.flags[index]),
            _ => own_flags(flat, index, &mut 0),
        };
        let mut ok = (own & 1 == 0, own & 2 == 0, own & 4 == 0);
        let end = flat[index].subtree_end.max(index + 1).min(flat.len());
        let mut child = index + 1;
        while child < end {
            ok.0 &= cacheable[child];
            ok.1 &= block_free[child];
            ok.2 &= inline_free[child];
            child = flat[child].subtree_end.max(child + 1);
        }
        cacheable[index] = ok.0;
        block_free[index] = ok.1;
        inline_free[index] = ok.2;
        if record {
            sub[index] = ok.0 as u8 * SUB_CACHEABLE
                | ok.1 as u8 * SUB_BLOCK_FREE
                | ok.2 as u8 * SUB_INLINE_FREE;
        }
    }
    if let Some(m) = memo {
        m.sub = sub;
        m.flag_dirty.clear();
    }
}

const MARKERS_READ: u8 = 0x80;

thread_local! {
    /// `cb_child_bits` across passes by subtree fingerprint: the bits read
    /// only the subtree's styles, which the fingerprint names.
    static CB_BITS_BY_FP: std::cell::RefCell<w3cos_std::fxhash::FxHashMap<u64, u8>> =
        Default::default();
}

/// Summary bits of the boxes `index` is the containing block for (`read`
/// computes them from their styles, which do not change within a pass),
/// kept for the rest of the innermost pass over `flat`, and for later
/// passes under the box's subtree fingerprint.
pub(super) fn cb_child_bits(flat: &[FlatNodeInfo], index: usize, read: impl FnOnce() -> u8) -> u8 {
    let same = |p: &&mut Pass| p.flat_ptr == flat.as_ptr() as usize && p.flat_len == flat.len();
    let hit = PASSES.with(|passes| {
        let mut passes = passes.borrow_mut();
        let pass = passes.last_mut().filter(same)?;
        pass.cb_bits
            .get(index)
            .copied()
            .filter(|b| b & MARKERS_READ != 0)
    });
    if let Some(bits) = hit {
        return bits & !MARKERS_READ;
    }
    let fp = pass_fp(flat, index);
    let kept = fp.and_then(|fp| CB_BITS_BY_FP.with(|kept| kept.borrow().get(&fp).copied()));
    let bits = match kept {
        Some(bits) => bits,
        None => {
            let bits = read() & !MARKERS_READ;
            if let Some(fp) = fp {
                CB_BITS_BY_FP.with(|kept| {
                    let mut kept = kept.borrow_mut();
                    if kept.len() > 1 << 16 {
                        kept.clear();
                    }
                    kept.insert(fp, bits);
                });
            }
            bits
        }
    };
    PASSES.with(|passes| {
        let mut passes = passes.borrow_mut();
        if let Some(pass) = passes.last_mut().filter(same) {
            if pass.cb_bits.len() != flat.len() {
                pass.cb_bits = vec![0; flat.len()];
            }
            pass.cb_bits[index] = bits | MARKERS_READ;
        }
    });
    bits
}

/// Box `index`'s style-marker bits (`read` computes them), kept for the
/// rest of the innermost pass over `flat`.
pub(super) fn marker_bits(flat: &[FlatNodeInfo], index: usize, read: impl FnOnce() -> u8) -> u8 {
    PASSES.with(|passes| {
        let mut passes = passes.borrow_mut();
        let Some(pass) = passes
            .last_mut()
            .filter(|p| p.flat_ptr == flat.as_ptr() as usize && p.flat_len == flat.len())
        else {
            return read();
        };
        if pass.markers.len() != flat.len() {
            pass.markers = vec![0; flat.len()];
        }
        let bits = pass.markers[index];
        if bits & MARKERS_READ != 0 {
            return bits & !MARKERS_READ;
        }
        let bits = read() & !MARKERS_READ;
        pass.markers[index] = bits | MARKERS_READ;
        if pass.marker_memo && bits <= MEMO_MARKERS_MASK {
            OWN_MEMO.with(|memo| {
                if let Some(m) = memo.borrow_mut().as_mut()
                    && m.flags.len() == flat.len()
                {
                    m.flags[index] |= MEMO_MARKERS_VALID | bits << MEMO_MARKERS_SHIFT;
                }
            });
        }
        bits
    })
}

fn with_pass<R>(flat: &[FlatNodeInfo], index: usize, f: impl FnOnce(&mut Pass) -> R) -> Option<R> {
    PASSES.with(|passes| {
        let mut passes = passes.borrow_mut();
        let pass = passes.last_mut()?;
        if pass.flat_ptr != flat.as_ptr() as usize
            || pass.flat_len != flat.len()
            || !pass.cacheable.get(index).copied().unwrap_or(false)
        {
            return None;
        }
        Some(f(pass))
    })
}

#[cfg(test)]
thread_local! {
    /// Layout and min/max algorithm runs (cache misses included), so tests
    /// can pin how the work grows with the tree.
    pub(super) static COMPUTES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(super) fn layout(
    flat: &[FlatNodeInfo],
    index: usize,
    space: &ConstraintSpace,
    force_bfc_root: bool,
    sized: Sized,
    compute: impl FnOnce() -> Option<LayoutResult>,
) -> Option<LayoutResult> {
    #[cfg(test)]
    let compute = || {
        COMPUTES.with(|n| n.set(n.get() + 1));
        compute()
    };
    let mut key = *space;
    let hit = with_pass(flat, index, |pass| {
        key = normalize(pass, index, space, false);
        // A box laid out at a fixed inline size reads the available inline
        // size only through percentages of it (none in an inline-free
        // subtree) and its own auto inline margins (Blink
        // CalculateSizeBasedLayoutCacheStatus compares the resolved inline
        // size, not the available one).
        if sized.is_some() && pass.inline_free[index] && !auto_inline_margin(flat, index) {
            key.available_inline = 0.0;
        }
        let space = &key;
        pass.layouts[index]
            .iter()
            .find(|entry| {
                entry.force_bfc_root == force_bfc_root
                    && entry.sized == sized
                    && entry.space == *space
            })
            .map(|entry| entry.result.clone())
    });
    match hit {
        Some(Some(result)) => {
            // `W3COS_TABLE_BLOCK_FREE=verify`: a hit that only the table
            // relaxation allowed is laid out again and compared.
            let relaxed = table_block_free_mode() == 2
                && with_pass(flat, index, |pass| {
                    pass.block_free[index] && pass.strict_block_free.get(index) == Some(&false)
                })
                .unwrap_or(false);
            if !relaxed {
                if vwords_relaxed(flat, index) {
                    w3cos_dom::verify_hit!("W3COS_VWORDS_SIZE_FREE");
                    let fresh = compute()?;
                    vwords_check(index, "layout", &result, &fresh);
                    return Some(fresh);
                }
                return Some(result);
            }
            TABLE_BLOCK_FREE_CHECKS.with(|n| n.set(n.get() + 1));
            w3cos_dom::verify_hit!("W3COS_TABLE_BLOCK_FREE");
            let fresh = compute()?;
            if format!("{fresh:?}") != format!("{result:?}") {
                TABLE_BLOCK_FREE_MISMATCHES.with(|n| n.set(n.get() + 1));
                eprintln!("[table-block-free-verify] mismatch at box #{index} sized {sized:?}");
            }
            Some(fresh)
        }
        Some(None) => {
            let reused = stretch_reuse(flat, index, space, &key, force_bfc_root, sized);
            let result = match (reused, stretch_reuse_mode()) {
                (Some(reused), 2) => {
                    w3cos_dom::verify_hit!("W3COS_STRETCH_REUSE");
                    let fresh = compute()?;
                    if format!("{fresh:?}") != format!("{reused:?}") {
                        STRETCH_REUSE_MISMATCHES.with(|n| n.set(n.get() + 1));
                        eprintln!(
                            "[stretch-reuse-verify] mismatch at box #{index} sized {sized:?}"
                        );
                    }
                    fresh
                }
                (Some(reused), _) => reused,
                (None, _) => match retained_layout(flat, index, &key, force_bfc_root, sized) {
                    Some(result) if vwords_relaxed(flat, index) => {
                        w3cos_dom::verify_hit!("W3COS_VWORDS_SIZE_FREE");
                        let fresh = compute()?;
                        vwords_check(index, "retained layout", &result, &fresh);
                        fresh
                    }
                    Some(result) => result,
                    None => compute()?,
                },
            };
            with_pass(flat, index, |pass| {
                if pass.layouts[index].is_empty() && pass.min_max[index].is_empty() {
                    pass.touched.push(index);
                }
                pass.layouts[index].push(LayoutEntry {
                    space: key,
                    force_bfc_root,
                    sized,
                    result: result.clone(),
                })
            });
            Some(result)
        }
        None => compute(),
    }
}

/// `W3COS_STRETCH_REUSE=1|verify` (off by default): a block or flex box
/// laid out again at a definite content block size equal to the one its
/// auto-height layout in this pass produced (the flex stretch pass of an
/// item whose own content set the line's cross size) keeps that result
/// instead of laying the subtree out again. Blink's
/// `CalculateSizeBasedLayoutCacheStatus` reuses a cached result when the
/// border-box block size is unchanged and nothing below depends on the
/// percentage block size. Here also only when no margin collapses through
/// the box (a definite height stops collapse-through at the bottom edge).
/// `verify` lays the box out anyway and compares the results.
pub(super) fn stretch_reuse_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = STRETCH_REUSE_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("W3COS_STRETCH_REUSE").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

#[cfg(test)]
thread_local! {
    pub(super) static STRETCH_REUSE_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

thread_local! {
    pub(super) static STRETCH_REUSE_HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(super) static STRETCH_REUSE_MISMATCHES: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

/// See [`stretch_reuse_mode`]. `space` is the space as passed, `key` its
/// normalized cache key.
fn stretch_reuse(
    flat: &[FlatNodeInfo],
    index: usize,
    space: &ConstraintSpace,
    key: &ConstraintSpace,
    force_bfc_root: bool,
    sized: Sized,
) -> Option<LayoutResult> {
    use w3cos_std::style::Display;
    if stretch_reuse_mode() == 0 {
        return None;
    }
    let (width, Some(height)) = sized? else {
        return None;
    };
    let style = flat[index].style;
    if !matches!(
        style.display,
        Display::Block | Display::FlowRoot | Display::ListItem | Display::Flex
    ) || super::block::marker(style, "--w3cos-internal-aspect-ratio").is_some()
    {
        return None;
    }
    let cached = with_pass(flat, index, |pass| {
        if !pass.block_free[index] {
            return None;
        }
        pass.layouts[index]
            .iter()
            .find(|entry| {
                entry.force_bfc_root == force_bfc_root
                    && entry.sized == Some((width, None))
                    && entry.space == *key
            })
            .map(|entry| entry.result.clone())
    })??;
    let free = |strut: &super::MarginStrut| strut.positive == 0.0 && strut.negative == 0.0;
    if cached.self_collapsing || !free(&cached.start_strut) || !free(&cached.end_strut) {
        return None;
    }
    let metrics = super::block::resolve_inline(style, space);
    let edges = metrics.padding[0] + metrics.padding[2] + metrics.border[0] + metrics.border[2];
    let border_box = height + edges;
    if !border_box.is_finite() || (cached.fragment.height - border_box).abs() > 1e-3 {
        return None;
    }
    STRETCH_REUSE_HITS.with(|n| n.set(n.get() + 1));
    let mut result = cached;
    result.fragment.height = border_box;
    Some(result)
}

pub(super) fn min_max(
    flat: &[FlatNodeInfo],
    index: usize,
    space: &ConstraintSpace,
    block: Option<f32>,
    compute: impl FnOnce() -> Option<MinMax>,
) -> Option<MinMax> {
    #[cfg(test)]
    let compute = || {
        COMPUTES.with(|n| n.set(n.get() + 1));
        compute()
    };
    let mut key = *space;
    let hit = with_pass(flat, index, |pass| {
        key = normalize(pass, index, space, true);
        let space = &key;
        pass.min_max[index]
            .iter()
            .find(|entry| entry.block == block && entry.space == *space)
            .map(|entry| entry.result)
    });
    match hit {
        Some(Some(result)) if vwords_relaxed(flat, index) => {
            w3cos_dom::verify_hit!("W3COS_VWORDS_SIZE_FREE");
            let fresh = compute()?;
            vwords_check(index, "min/max", &result, &fresh);
            Some(fresh)
        }
        Some(Some(result)) => Some(result),
        Some(None) => {
            let result = match retained_min_max(flat, index, &key, block) {
                Some(result) if vwords_relaxed(flat, index) => {
                    w3cos_dom::verify_hit!("W3COS_VWORDS_SIZE_FREE");
                    let fresh = compute()?;
                    vwords_check(index, "retained min/max", &result, &fresh);
                    fresh
                }
                Some(result) => result,
                None => compute()?,
            };
            with_pass(flat, index, |pass| {
                if pass.layouts[index].is_empty() && pass.min_max[index].is_empty() {
                    pass.touched.push(index);
                }
                pass.min_max[index].push(MinMaxEntry {
                    space: key,
                    block,
                    result,
                })
            });
            Some(result)
        }
        None => compute(),
    }
}

/// The cache key: inputs the subtree provably ignores are reset, so
/// layouts that differ only there share one entry (Blink's
/// `CalculateSizeBasedLayoutCacheStatus`).
fn normalize(pass: &Pass, index: usize, space: &ConstraintSpace, min_max: bool) -> ConstraintSpace {
    let mut key = *space;
    if pass.block_free[index] {
        key.percentage_block = None;
        key.fixed_block_indefinite = false;
    }
    if min_max && pass.inline_free[index] {
        key.available_inline = 0.0;
    }
    key
}

fn auto_inline_margin(flat: &[FlatNodeInfo], index: usize) -> bool {
    use w3cos_std::style::Spacing;
    let margin = &flat[index].style.margin;
    matches!(margin.left, Spacing::Auto) || matches!(margin.right, Spacing::Auto)
}

/// See `percent_dependence` (`=verify` compares a hit that relied on it
/// with a fresh layout).
pub(super) fn table_block_free_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = TABLE_BLOCK_FREE_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_TABLE_BLOCK_FREE").as_deref() {
            Ok("1") => 1,
            Ok("verify") => 2,
            _ => 0,
        },
    )
}

#[cfg(test)]
thread_local! {
    pub(super) static TABLE_BLOCK_FREE_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

thread_local! {
    pub(super) static TABLE_BLOCK_FREE_CHECKS: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
    pub(super) static TABLE_BLOCK_FREE_MISMATCHES: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

/// `W3COS_VWORDS_SIZE_FREE` (on by default, `=0` off, `=verify`): a text leaf marked
/// [`w3cos_dom::document::VIRTUAL_WORDS`] (`W3COS_TEXT_OBJECTS`) counts as
/// size-free, like the word boxes lowering makes without text objects
/// (whose markers are all in `SIZE_FREE_MARKERS`). The marker only says
/// that inline layout makes the word and space items itself; a text leaf
/// resolves no percentage against its containing block. Without this every
/// box holding text loses `block_free` / `inline_free`, so its min/max
/// entry keeps `available_inline` and misses after any width change.
/// `verify` lays out again and compares every cache hit (per pass and
/// retained, layout and min/max) at a box only the relaxation freed.
pub(super) fn vwords_size_free_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = VWORDS_SIZE_FREE_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_VWORDS_SIZE_FREE").as_deref() {
            Ok("0") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

#[cfg(test)]
thread_local! {
    pub(super) static VWORDS_SIZE_FREE_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

thread_local! {
    pub(super) static VWORDS_SIZE_FREE_CHECKS: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
    pub(super) static VWORDS_SIZE_FREE_MISMATCHES: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

/// Internal markers that carry no size or percentage information.
const SIZE_FREE_MARKERS: &[&str] = &[
    "--w3cos-internal-font-size-origin",
    "--w3cos-internal-font-specified-size",
    "--w3cos-internal-list-style-image",
    "--w3cos-internal-list-item",
    "--w3cos-internal-text-fragment-ends",
    "--w3cos-internal-text-source-run",
    "--w3cos-internal-cssom-owner-ranges",
    "--w3cos-internal-inline-formatting-context",
];

/// (depends on the block-size percentage basis, depends on the inline-size
/// percentage basis, is an author grid) for one box. Conservative: anything
/// not known to be free counts as dependent. The grid and lanes markers are
/// not size-free, so with only size-free markers a grid is `display: grid`.
fn percent_dependence(info: &FlatNodeInfo, tables: bool, vwords: bool) -> (bool, bool, bool) {
    use w3cos_std::style::{Dimension, Display, Position, Spacing, WritingMode};
    let style = info.style;
    let pct = |d: Dimension| matches!(d, Dimension::Percent(_) | Dimension::Calc { .. });
    let spacing_ok = |s: Spacing| {
        matches!(
            s,
            Spacing::Px(_)
                | Spacing::Rem(_)
                | Spacing::Em(_)
                | Spacing::Ch(_)
                | Spacing::Vw(_)
                | Spacing::Vh(_)
                | Spacing::Auto
        )
    };
    let edges_ok = |e: &w3cos_std::style::Edges| {
        spacing_ok(e.top) && spacing_ok(e.right) && spacing_ok(e.bottom) && spacing_ok(e.left)
    };
    let markers_ok = style.custom_properties().as_ref().is_none_or(|props| {
        super::marker_scan::size_free_markers(props, vwords, false, || {
            props.keys().all(|key| {
                !key.starts_with("--w3cos-internal")
                    || SIZE_FREE_MARKERS.contains(&key)
                    || (vwords && key == w3cos_dom::document::VIRTUAL_WORDS)
            })
        })
    });
    let rest = !markers_ok
        || style.logical_overrides().is_some()
        || style.writing_mode() != WritingMode::HorizontalTb
        || matches!(
            style.position,
            Position::Absolute | Position::Fixed | Position::Sticky
        )
        || super::block::is_replaced(info.kind);
    let other_display = !matches!(
        style.display,
        Display::Block
            | Display::FlowRoot
            | Display::Flex
            | Display::Inline
            | Display::InlineBlock
            | Display::InlineFlex
            | Display::ListItem
            | Display::None
    );
    let common = rest || other_display;
    // `W3COS_TABLE_BLOCK_FREE`: a table part reads the percentage block
    // size only through its own height, min-height and max-height (cells
    // lay their contents out with none), like a block.
    let table_part = matches!(
        style.display,
        Display::Table
            | Display::TableRowGroup
            | Display::TableHeaderGroup
            | Display::TableFooterGroup
            | Display::TableRow
            | Display::TableCell
            | Display::TableCaption
            | Display::TableColumn
            | Display::TableColumnGroup
    );
    let table_free = table_part && tables;
    // The table markers carry no percentage block size either.
    let table_markers_ok = table_free
        && style.custom_properties().as_ref().is_none_or(|props| {
            super::marker_scan::size_free_markers(props, vwords, true, || {
                props.keys().all(|key| {
                    !key.starts_with("--w3cos-internal")
                        || SIZE_FREE_MARKERS.contains(&key)
                        || (vwords && key == w3cos_dom::document::VIRTUAL_WORDS)
                        || super::table::TABLE_MARKERS.contains(&key)
                })
            })
        });
    let rest_block = (!markers_ok && !table_markers_ok)
        || style.logical_overrides().is_some()
        || style.writing_mode() != WritingMode::HorizontalTb
        || matches!(
            style.position,
            Position::Absolute | Position::Fixed | Position::Sticky
        )
        || super::block::is_replaced(info.kind);
    let block_common = rest_block || (other_display && !table_free);
    let block = block_common
        || pct(style.height)
        || pct(style.min_height())
        || pct(style.max_height())
        || pct(style.flex_basis())
        || pct(style.top())
        || pct(style.bottom());
    let inline = common
        || pct(style.width)
        || pct(style.min_width())
        || pct(style.max_width())
        || pct(style.flex_basis())
        || pct(style.left())
        || pct(style.right())
        || pct(style.text_indent())
        || style.column_count().is_some()
        || !matches!(style.column_width(), Dimension::Auto)
        || !edges_ok(&style.padding)
        || !edges_ok(&style.margin);
    let grid = if markers_ok {
        style.display == Display::Grid
    } else {
        super::block::is_author_grid(style)
    };
    (block, inline, grid)
}

thread_local! {
    /// Subtree keys of the current pass's tree (without the parent's own
    /// input that the fingerprint mixes in), kept while the IFC line
    /// retention is on.
    static PASS_SUBTREE: std::cell::RefCell<(usize, usize, Vec<u64>)> =
        const { std::cell::RefCell::new((0, 0, Vec::new())) };
}

fn keep_pass_subtree(flat: &[FlatNodeInfo], subtree: &[u64], known_sub: &[bool]) {
    if !super::inline::lines_retain_enabled() || subtree.len() != flat.len() {
        return;
    }
    PASS_SUBTREE.with(|slot| {
        let mut slot = slot.borrow_mut();
        slot.0 = flat.as_ptr() as usize;
        slot.1 = flat.len();
        slot.2.clear();
        slot.2.extend(
            subtree
                .iter()
                .zip(known_sub)
                .map(|(&h, &ok)| if ok { h.max(1) } else { 0 }),
        );
    });
}

/// The subtree key of `index` (its own inputs and those below it, not its
/// parent's), if it is retainable. Unlike the fingerprint it does not
/// change when an ancestor is restyled (a container's width, say) while
/// nothing in the subtree changes.
pub(super) fn retained_subtree_key(flat: &[FlatNodeInfo], index: usize) -> Option<u64> {
    PASS_SUBTREE.with(|slot| {
        let slot = slot.borrow();
        if slot.0 != flat.as_ptr() as usize || slot.1 != flat.len() {
            return None;
        }
        slot.2.get(index).copied().filter(|&k| k != 0)
    })
}

/// The fingerprint of `index`'s subtree inputs in this top-level pass, if
/// it has one (for inputs kept across flushes outside this module).
pub(super) fn retained_fp(flat: &[FlatNodeInfo], index: usize) -> Option<u64> {
    pass_fp(flat, index)
}

/// The pass fingerprint of `index` (0 when the retained cache is off).
fn pass_fp(flat: &[FlatNodeInfo], index: usize) -> Option<u64> {
    with_pass(flat, index, |pass| pass.fp.get(index).copied())
        .flatten()
        .filter(|&fp| fp != 0)
}

/// Spaces equal for a retained replay. A result that never read the
/// parent's exclusion space (`bfc_dependent == false`) does not depend on
/// its BFC offset, so a box that only moved still matches.
fn retained_space_matches(entry: &LayoutEntry, space: &ConstraintSpace) -> bool {
    if entry.space == *space {
        return true;
    }
    if entry.result.bfc_dependent || entry.result.float_overlap {
        return false;
    }
    let mut moved = *space;
    moved.bfc_x = entry.space.bfc_x;
    moved.bfc_y = entry.space.bfc_y;
    entry.space == moved
}

fn retained_layout(
    flat: &[FlatNodeInfo],
    index: usize,
    space: &ConstraintSpace,
    force_bfc_root: bool,
    sized: Sized,
) -> Option<LayoutResult> {
    let fp = pass_fp(flat, index)?;
    RETAINED.with(|retained| {
        let retained = retained.borrow();
        let (base, entries) = retained.layouts.get(&fp)?;
        let entry = entries.iter().find(|entry| {
            entry.force_bfc_root == force_bfc_root
                && entry.sized == sized
                && retained_space_matches(entry, space)
        })?;
        let mut result = entry.result.clone();
        let delta = index as isize - *base as isize;
        if delta != 0 {
            shift_indices(&mut result, delta);
        }
        Some(result)
    })
}

fn retained_min_max(
    flat: &[FlatNodeInfo],
    index: usize,
    space: &ConstraintSpace,
    block: Option<f32>,
) -> Option<MinMax> {
    let fp = pass_fp(flat, index)?;
    RETAINED.with(|retained| {
        retained
            .borrow()
            .min_max
            .get(&fp)?
            .iter()
            .find(|entry| entry.block == block && entry.space == *space)
            .map(|entry| entry.result)
    })
}

/// Flat indices in a result taken from another flush's tree, where the box
/// sat `delta` slots away (its subtree is identical, so every index moves
/// by the same amount).
fn shift_indices(result: &mut LayoutResult, delta: isize) {
    fn shift(index: &mut usize, delta: isize) {
        *index = (*index as isize + delta) as usize;
    }
    fn walk(fragment: &mut super::BoxFragment, delta: isize) {
        shift(&mut fragment.index, delta);
        for (_, _, child) in &mut fragment.children {
            walk(child, delta);
        }
    }
    walk(&mut result.fragment, delta);
    for candidate in &mut result.oof {
        shift(&mut candidate.index, delta);
    }
}

/// Keep the results this top-level pass used for the next pass.
fn retain(pass: &mut Pass) {
    let mut layouts = w3cos_std::fxhash::FxHashMap::default();
    let mut min_max = w3cos_std::fxhash::FxHashMap::default();
    // In index order, as a scan of every box would insert them (a later
    // box with the same fingerprint replaces an earlier one).
    let mut touched = pass.touched.clone();
    touched.sort_unstable();
    for index in touched {
        let Some(&fp) = pass.fp.get(index) else {
            continue;
        };
        if fp == 0 {
            continue;
        }
        let entries = std::mem::take(&mut pass.layouts[index]);
        if !entries.is_empty() {
            layouts.insert(fp, (index, entries));
        }
        let entries = std::mem::take(&mut pass.min_max[index]);
        if !entries.is_empty() {
            min_max.insert(fp, entries);
        }
    }
    RETAINED.with(|retained| {
        let mut retained = retained.borrow_mut();
        // A pass over a small subtree (a streamed token's splice) adds its
        // results to the kept ones instead of replacing them, as
        // `retire_items` does for inline items: the rest of the document's
        // results stay valid, and dropping them freed the whole document's
        // fragments on the flush after each paint pass. A pass over the
        // whole tree used every result the next one can reuse, so it
        // replaces them. A fingerprint names its inputs, so a kept entry no
        // box has any more is only unused.
        let kept = retained.layouts.len() + retained.min_max.len();
        let fresh = layouts.len() + min_max.len();
        // Small against the tree the kept results came from: a pass keeps
        // results for only the few boxes it laid out (an entry per box
        // above the reused ones), so a 467-box splice next to 1,631 kept
        // entries of a 75,556-box document is still small.
        let small = if retain_merge_by_tree() {
            pass.flat_len * 4 < retained.tree_len
        } else {
            pass.flat_len * 4 < kept
        };
        if small && kept + fresh <= RETAINED_MERGE_MAX {
            retained.layouts.extend(layouts);
            retained.min_max.extend(min_max);
        } else {
            let tree_len = pass.flat_len;
            *retained = Retained {
                layouts,
                min_max,
                tree_len,
            };
        }
    });
    super::inline::retire_items();
}

/// Past this many retained entries a small pass replaces them instead of
/// adding to them (bounds what unused entries can hold on to).
const RETAINED_MERGE_MAX: usize = 1 << 18;

/// Test helper: drop the kept layout results only, so the next layout lays
/// its boxes out again while kept IFC line layouts stay.
#[cfg(test)]
pub(super) fn forget_retained_layouts_for_test() {
    RETAINED.with(|retained| retained.borrow_mut().layouts.clear());
}

/// Drop cross-flush retained layout results (e.g. on document reset),
/// freeing the old document's results before the next document builds. A
/// new document's fingerprints carry its serial, so the previous
/// document's entries can never match again.
pub(super) fn clear_retained_results() {
    RETAINED.with(|retained| *retained.borrow_mut() = Retained::default());
}

/// Test helper: how many fingerprints the retained layout results hold.
#[cfg(test)]
pub(super) fn retained_results_len_for_test() -> usize {
    RETAINED.with(|retained| {
        let retained = retained.borrow();
        retained.layouts.len() + retained.min_max.len()
    })
}

/// Drop every retained result.
#[allow(dead_code)]
pub(super) fn clear_retained() {
    RETAINED.with(|retained| *retained.borrow_mut() = Retained::default());
    super::inline::clear_items();
}

fn mix(h: u64, v: u64) -> u64 {
    (h ^ v)
        .wrapping_mul(0x100_0000_01b3)
        .rotate_left(29)
        .wrapping_add(0x9e37_79b9_7f4a_7c15)
}

fn hash_bytes(mut h: u64, bytes: &[u8]) -> u64 {
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        h = mix(h, u64::from_le_bytes(chunk.try_into().unwrap()));
    }
    let rest = chunks.remainder();
    if !rest.is_empty() {
        let mut word = [0u8; 8];
        word[..rest.len()].copy_from_slice(rest);
        h = mix(h, u64::from_le_bytes(word));
    }
    mix(h, bytes.len() as u64)
}

fn host_id(info: &FlatNodeInfo) -> Option<u32> {
    match info.on_click {
        w3cos_std::EventAction::NativeHost { id, .. } => u32::try_from(*id).ok(),
        _ => None,
    }
}

/// The flush that lays out a patched tree in place: its flat tree and the
/// structure generation it was lowered under. Only then do per-box inputs
/// carry over from the last pass (`OWN_MEMO`).
#[derive(Clone, Copy)]
struct PatchHint {
    key: (u64, u64),
    epoch: u64,
    flat_ptr: usize,
    flat_len: usize,
}

/// Per-box fingerprint inputs and percent/grid flags from the last pass
/// over a patched structure.
struct OwnMemo {
    key: (u64, u64),
    epoch: u64,
    salt: u64,
    host: Vec<Option<u32>>,
    owner: Vec<Option<u32>>,
    text: Vec<(usize, usize)>,
    own: Vec<u64>,
    known: Vec<bool>,
    /// `FLAGS_VALID` plus grid / block-percent / inline-percent bits.
    flags: Vec<u8>,
    /// Box-tree mode: subtree hashes, subtree retainability, fingerprints.
    subtree: Vec<u64>,
    known_sub: Vec<bool>,
    fp: Vec<u64>,
    /// Box-tree mode: per box, the subtree bits `begin_pass` derived from
    /// `flags` (`SUB_*`), and the boxes whose `flags` were reset since.
    sub: Vec<u8>,
    flag_dirty: Vec<usize>,
    /// Box-tree patch path: (DOM id, box) for every box whose `host` or
    /// `owner` is that id, sorted. Built on the second patch over this
    /// memo (a memo patched once is not worth a sort) and cleared when an
    /// owner changes; empty means scan every box.
    by_id: Vec<(u32, u32)>,
    patches: u32,
}

const FLAGS_VALID: u8 = 0x80;
/// The `own_flags` bits of a memo flag slot; the others keep the box's
/// style-marker bits (`marker_bits`) under `MEMO_MARKERS_VALID`.
const OWN_FLAG_BITS: u8 = FLAGS_VALID | 7;
const MEMO_MARKERS_VALID: u8 = 0x40;
const MEMO_MARKERS_SHIFT: u8 = 3;
const MEMO_MARKERS_MASK: u8 = 7;
const SUB_CACHEABLE: u8 = 1;
const SUB_BLOCK_FREE: u8 = 2;
const SUB_INLINE_FREE: u8 = 4;

thread_local! {
    static PATCH_HINT: std::cell::Cell<Option<PatchHint>> = const { std::cell::Cell::new(None) };
    static PATCH_EPOCH: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static OWN_MEMO: RefCell<Option<OwnMemo>> = const { RefCell::new(None) };
    /// Nodes restyled in place since the last pass recorded `OWN_MEMO`.
    static RESTYLED: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// A node's style changed in place (no re-lower).
pub(super) fn note_restyled(id: u32) {
    RESTYLED.with(|ids| {
        let mut ids = ids.borrow_mut();
        if ids.len() >= 4096 {
            ids.clear();
            OWN_MEMO.with(|memo| *memo.borrow_mut() = None);
        }
        ids.push(id);
    });
}

/// Forget carried-over per-box inputs (the tree changed some other way).
pub(super) fn forget_patch_memo() {
    OWN_MEMO.with(|memo| *memo.borrow_mut() = None);
}

/// The structure key of the patch flush over `flat`, if this is one.
pub(super) fn patch_key(flat: &[FlatNodeInfo]) -> Option<(u64, u64)> {
    PATCH_HINT
        .with(|hint| hint.get())
        .filter(|h| h.flat_ptr == flat.as_ptr() as usize && h.flat_len == flat.len())
        .map(|h| h.key)
}

/// Mark (or with `None` end) the patch flush over `flat`.
pub(super) fn set_patch_hint(flat: Option<(&[FlatNodeInfo], (u64, u64))>) {
    let hint = flat.map(|(flat, key)| {
        let epoch = PATCH_EPOCH.with(|epoch| {
            epoch.set(epoch.get() + 1);
            epoch.get()
        });
        PatchHint {
            key,
            epoch,
            flat_ptr: flat.as_ptr() as usize,
            flat_len: flat.len(),
        }
    });
    PATCH_HINT.with(|slot| slot.set(hint));
}

/// Per-box fingerprint of everything a box's layout reads besides its
/// constraint space (Blink's NeedsLayout bits, computed instead of
/// tracked): for every box of the subtree its DOM node and that node's
/// style revision, the style revision of the split inline it belongs to,
/// its kind and text, the subtree shape; plus its parent's node and style
/// revision (an item reads its container), the document, and the style
/// sheet generation. `None` when the document is borrowed mutably.
fn fingerprints(flat: &[FlatNodeInfo]) -> Option<Vec<u64>> {
    crate::dom::try_with_document(|document| {
        let salt = mix(
            mix(
                mix(0x5157_4e47, document.serial()),
                w3cos_dom::stylesheet::generation(),
            ),
            // Web fonts that finish loading change text metrics.
            crate::font_face::FontRegistry::global().revision(),
        );
        super::inline::note_lines_document(document.serial());
        let revision = |id: u32| document.style_revision(w3cos_dom::NodeId::from_u32(id));
        // A box with neither a DOM node nor a split-inline owner (and not a
        // text leaf, whose style is its parent's) has a style no revision
        // tracks: it and its ancestors are not retained.
        let hint = PATCH_HINT.with(|hint| hint.get());
        let hinted =
            hint.filter(|h| h.flat_ptr == flat.as_ptr() as usize && h.flat_len == flat.len());
        let mut memo = if hinted.is_some() {
            OWN_MEMO.with(|memo| memo.borrow_mut().take())
        } else {
            None
        }
        .filter(|memo| {
            Some(memo.key) == hinted.map(|h| h.key)
                && memo.salt == salt
                && memo.own.len() == flat.len()
        });
        if let (Some(m), Some(h)) = (memo.as_mut(), hinted)
            && box_tree_enabled()
            && m.fp.len() == flat.len()
        {
            let ids: Vec<u32> = RESTYLED.with(|ids| ids.borrow().clone());
            if ids.len() <= 8 {
                // Same structure key: the tree is the one the memo saw, with
                // only the restyled nodes' styles patched in place.
                let fp = patch_fingerprints(flat, m, &ids, salt, &revision);
                publish_subtree_keys(flat, &m.subtree, &m.known_sub);
                keep_pass_subtree(flat, &m.subtree, &m.known_sub);
                m.epoch = h.epoch;
                RESTYLED.with(|ids| ids.borrow_mut().clear());
                let memo = memo.take();
                OWN_MEMO.with(|slot| *slot.borrow_mut() = memo);
                return fp;
            }
        }
        let dirty: std::collections::HashSet<u32, w3cos_std::fxhash::FxBuildHasher> =
            if memo.is_some() {
                RESTYLED.with(|ids| ids.borrow().iter().copied().collect())
            } else {
                Default::default()
            };
        let text_key = |info: &FlatNodeInfo| match info.kind {
            w3cos_std::ComponentKind::Text { content } => {
                (content.as_ptr() as usize, content.len())
            }
            _ => (0, 0),
        };
        let mut known = vec![true; flat.len()];
        let mut own = vec![0u64; flat.len()];
        let mut next = OwnMemo {
            key: hinted.map_or((0, 0), |h| h.key),
            epoch: hinted.map_or(0, |h| h.epoch),
            salt,
            host: Vec::with_capacity(flat.len()),
            owner: Vec::with_capacity(flat.len()),
            text: Vec::with_capacity(flat.len()),
            own: Vec::new(),
            known: Vec::new(),
            flags: memo
                .as_mut()
                .map(|m| std::mem::take(&mut m.flags))
                .unwrap_or_else(|| vec![0; flat.len()]),
            subtree: Vec::new(),
            known_sub: Vec::new(),
            fp: Vec::new(),
            sub: Vec::new(),
            flag_dirty: Vec::new(),
            by_id: Vec::new(),
            patches: 0,
        };
        for (index, info) in flat.iter().enumerate() {
            let host = host_id(info);
            let text = text_key(info);
            // Blink's NeedsLayout, tracked instead of recomputed: a box
            // whose node was not restyled since the last pass over this
            // structure keeps its inputs.
            if let Some(m) = memo.as_ref()
                && m.host[index] == host
                && m.text[index] == text
                && host.is_none_or(|id| !dirty.contains(&id))
                && m.owner[index].is_none_or(|id| !dirty.contains(&id))
            {
                own[index] = m.own[index];
                known[index] = m.known[index];
                next.owner.push(m.owner[index]);
            } else {
                let (h, ok, owner) = own_input(flat, index, salt, &revision);
                own[index] = h;
                known[index] = ok;
                next.owner.push(owner);
                next.flags[index] = 0;
            }
            next.host.push(host);
            next.text.push(text);
        }
        let keep = hinted.is_some();
        if keep {
            next.own = own.clone();
            next.known = known.clone();
        }
        let (subtree, known_sub, fp) = subtree_fingerprints(flat, &own, known);
        publish_subtree_keys(flat, &subtree, &known_sub);
        keep_pass_subtree(flat, &subtree, &known_sub);
        if keep {
            RESTYLED.with(|ids| ids.borrow_mut().clear());
            if box_tree_enabled() {
                next.subtree = subtree;
                next.known_sub = known_sub;
                next.fp = fp.clone();
            }
            OWN_MEMO.with(|slot| *slot.borrow_mut() = Some(next));
        } else if hint.is_none() {
            RESTYLED.with(|ids| ids.borrow_mut().clear());
            OWN_MEMO.with(|slot| *slot.borrow_mut() = None);
        }
        fp
    })
}

/// Owned box tree (LayoutNG on; `W3COS_NG_BOX_TREE=0` opts out): per-box
/// derived data kept across patch flushes and updated only on restyled
/// boxes and their ancestors, as Blink keeps its LayoutObject tree.
pub(crate) fn box_tree_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        super::mode() == super::Mode::On
            && !matches!(
                std::env::var("W3COS_NG_BOX_TREE").ok().as_deref(),
                Some("0") | Some("false")
            )
    })
}

/// A box's own fingerprint input: (hash, retainable, the node other than
/// its own whose style revision it reads: a split-inline owner, or the
/// list item of an outside marker).
fn own_input(
    flat: &[FlatNodeInfo],
    index: usize,
    salt: u64,
    revision: &impl Fn(u32) -> u64,
) -> (u64, bool, Option<u32>) {
    let info = &flat[index];
    let mut h = salt;
    let mut ok = true;
    let properties = info.style.custom_properties().as_ref();
    let owner = properties
        .and_then(|p| p.get(w3cos_dom::document::SPLIT_INLINE_FRAGMENT_OWNER))
        .and_then(|v| v.parse::<u32>().ok())
        .or_else(|| {
            // An outside `::marker` box has no node of its own. Its style is
            // generated from its list item's computed style and the
            // `list-style` declarations the item's style revision tracks
            // (an ancestor's style edit invalidates the item's subtree).
            let kind = properties?.get("--w3cos-internal-outside-list-marker")?;
            if host_id(info).is_some()
                || !matches!(info.kind, w3cos_std::ComponentKind::Box)
                || kind == "image"
            {
                return None;
            }
            host_id(&flat[info.parent?])
        });
    // Replaced and form content reads state no style revision
    // tracks (an image's natural size arrives when it decodes).
    if !matches!(
        info.kind,
        w3cos_std::ComponentKind::Root
            | w3cos_std::ComponentKind::Column
            | w3cos_std::ComponentKind::Row
            | w3cos_std::ComponentKind::Box
            | w3cos_std::ComponentKind::Text { .. }
    ) {
        ok = false;
    }
    match host_id(info) {
        Some(id) => {
            h = mix(h, id as u64);
            h = mix(h, revision(id));
        }
        None => {
            h = mix(h, u64::MAX);
            ok &= owner.is_some() || matches!(info.kind, w3cos_std::ComponentKind::Text { .. });
        }
    }
    if let Some(owner) = owner {
        h = mix(h, owner as u64);
        h = mix(h, revision(owner));
    }
    let style = info.style;
    h = mix(h, style.display as u64);
    h = mix(h, style.position as u64);
    h = mix(h, style.float as u64);
    h = mix(h, {
        use std::hash::{Hash, Hasher};
        let mut kind = w3cos_std::fxhash::FxHasher::default();
        std::mem::discriminant(info.kind).hash(&mut kind);
        kind.finish()
    });
    if let w3cos_std::ComponentKind::Text { content } = info.kind {
        h = hash_bytes(h, content.as_bytes());
        // (A lowered text leaf carries its parent's style; a
        // leaf built with its own keeps the fields text
        // measure reads.)
        h = mix(h, style.font_size.to_bits() as u64);
        h = mix(h, style.line_height.to_bits() as u64);
        h = mix(h, style.line_height_is_normal() as u64);
        h = mix(h, style.writing_mode() as u64);
        h = mix(h, style.white_space() as u64);
        h = mix(h, style.direction() as u64);
        h = hash_bytes(h, style.font_family.as_deref().unwrap_or("").as_bytes());
    }
    (h, ok, owner)
}

/// One box's subtree hash and whether its whole subtree is retainable.
fn subtree_entry(
    flat: &[FlatNodeInfo],
    index: usize,
    own: &[u64],
    known: &[bool],
    subtree: &[u64],
    known_sub: &[bool],
) -> (u64, bool) {
    let end = flat[index].subtree_end.max(index + 1).min(flat.len());
    let mut h = mix(own[index], (end - index) as u64);
    let mut ok = known[index];
    let mut child = index + 1;
    while child < end {
        h = mix(h, subtree[child]);
        ok &= known_sub[child];
        child = flat[child].subtree_end.max(child + 1);
    }
    (h, ok)
}

fn fingerprint_entry(
    flat: &[FlatNodeInfo],
    index: usize,
    own: &[u64],
    subtree: &[u64],
    known_sub: &[bool],
) -> u64 {
    let parent = flat[index].parent.map_or(0, |p| own[p]);
    if known_sub[index] {
        mix(subtree[index], parent).max(1)
    } else {
        0
    }
}

/// Subtree hashes, subtree retainability, and fingerprints of every box.
fn subtree_fingerprints(
    flat: &[FlatNodeInfo],
    own: &[u64],
    known: Vec<bool>,
) -> (Vec<u64>, Vec<bool>, Vec<u64>) {
    let mut subtree = vec![0u64; flat.len()];
    let mut known_sub = known;
    for index in (0..flat.len()).rev() {
        let (h, ok) = subtree_entry(flat, index, own, &known_sub, &subtree, &known_sub);
        subtree[index] = h;
        known_sub[index] = ok;
    }
    let fp = (0..flat.len())
        .map(|index| fingerprint_entry(flat, index, own, &subtree, &known_sub))
        .collect();
    (subtree, known_sub, fp)
}

/// Fingerprints after restyling `ids` in place: recompute the own inputs of
/// their boxes, the subtree entries of those boxes' ancestors, and the
/// fingerprints that read either (Blink's containing-block chain marking).
fn patch_fingerprints(
    flat: &[FlatNodeInfo],
    m: &mut OwnMemo,
    ids: &[u32],
    salt: u64,
    revision: &impl Fn(u32) -> u64,
) -> Vec<u64> {
    let mut dirty = Vec::new();
    if !ids.is_empty() {
        if m.by_id.is_empty() && m.patches > 0 {
            m.by_id = by_id_index(&m.host, &m.owner);
        }
        m.patches = m.patches.saturating_add(1);
        if m.by_id.is_empty() {
            for index in 0..flat.len() {
                if m.host[index].is_some_and(|id| ids.contains(&id))
                    || m.owner[index].is_some_and(|id| ids.contains(&id))
                {
                    dirty.push(index);
                }
            }
        } else {
            for &id in ids {
                let start = m.by_id.partition_point(|&(key, _)| key < id);
                dirty.extend(
                    m.by_id[start..]
                        .iter()
                        .take_while(|&&(key, _)| key == id)
                        .map(|&(_, index)| index as usize),
                );
            }
            // The scan's order: ascending, each box once.
            dirty.sort_unstable();
            dirty.dedup();
            debug_assert_eq!(
                dirty,
                (0..flat.len())
                    .filter(|&i| {
                        m.host[i].is_some_and(|id| ids.contains(&id))
                            || m.owner[i].is_some_and(|id| ids.contains(&id))
                    })
                    .collect::<Vec<_>>()
            );
        }
    }
    let mut chain = Vec::new();
    let mut refresh = Vec::new();
    for &index in &dirty {
        let (h, ok, owner) = own_input(flat, index, salt, revision);
        if m.owner[index] != owner {
            m.by_id.clear();
        }
        m.owner[index] = owner;
        m.flags[index] = 0;
        m.flag_dirty.push(index);
        if m.own[index] == h && m.known[index] == ok {
            continue;
        }
        m.own[index] = h;
        m.known[index] = ok;
        let mut at = Some(index);
        while let Some(i) = at {
            chain.push(i);
            at = flat[i].parent;
        }
        // Children read their parent's own input.
        let end = flat[index].subtree_end.max(index + 1).min(flat.len());
        let mut child = index + 1;
        while child < end {
            refresh.push(child);
            child = flat[child].subtree_end.max(child + 1);
        }
    }
    chain.sort_unstable_by(|a, b| b.cmp(a));
    chain.dedup();
    for &index in &chain {
        let (h, ok) = subtree_entry(flat, index, &m.own, &m.known, &m.subtree, &m.known_sub);
        m.subtree[index] = h;
        m.known_sub[index] = ok;
    }
    for &index in chain.iter().chain(&refresh) {
        m.fp[index] = fingerprint_entry(flat, index, &m.own, &m.subtree, &m.known_sub);
    }
    m.fp.clone()
}

/// `OwnMemo::by_id` for these per-box ids.
fn by_id_index(host: &[Option<u32>], owner: &[Option<u32>]) -> Vec<(u32, u32)> {
    let mut by_id = Vec::with_capacity(host.len());
    for (index, (host, owner)) in host.iter().zip(owner).enumerate() {
        let index = index as u32;
        if let Some(id) = *host {
            by_id.push((id, index));
        }
        if let Some(id) = *owner
            && *owner != *host
        {
            by_id.push((id, index));
        }
    }
    by_id.sort_unstable();
    by_id
}

thread_local! {
    /// Fingerprints computed by the eligibility walk for the flat tree that
    /// `begin_pass` lays out next: (flat pointer, length, fingerprints).
    static LAST_FP: RefCell<Option<(usize, usize, Vec<u64>)>> = const { RefCell::new(None) };
    /// Fingerprints of block-level subtrees the last fully supported
    /// eligibility walk accepted.
    static SUPPORTED: RefCell<std::collections::HashSet<u64, w3cos_std::fxhash::FxBuildHasher>> =
        RefCell::new(Default::default());
}

/// Drop fingerprints a walk left for a pass that never began (a flat tree
/// kept across flushes would otherwise match them by address).
pub(super) fn forget_walk_fingerprints() {
    LAST_FP.with(|slot| *slot.borrow_mut() = None);
}

fn take_fingerprints(flat: &[FlatNodeInfo]) -> Option<Vec<u64>> {
    LAST_FP.with(|slot| {
        let (ptr, len, fp) = slot.borrow_mut().take()?;
        (ptr == flat.as_ptr() as usize && len == flat.len()).then_some(fp)
    })
}

/// The eligibility walk for the retained path: a block-level subtree whose
/// fingerprint the last fully supported walk accepted is skipped. `None`
/// when the retained cache is off (the caller walks every box).
pub(super) fn unsupported_tree_retained(
    flat: &[FlatNodeInfo],
    node_reason: impl Fn(usize) -> Option<&'static str>,
) -> Option<Option<&'static str>> {
    use w3cos_std::style::Display;
    if !enabled() || !retain_enabled() || PASSES.with(|p| !p.borrow().is_empty()) {
        return None;
    }
    let fp = fingerprints(flat)?;
    let _sub_keys = WalkSubtreeKeys::install(flat);
    let block_level = |index: usize| {
        flat[index].style.display != Display::Inline
            && !matches!(flat[index].kind, w3cos_std::ComponentKind::Text { .. })
    };
    let mut before = SUPPORTED.with(|set| std::mem::take(&mut *set.borrow_mut()));
    let mut reason = None;
    let mut index = 0;
    // Block-level boxes this walk checked itself (not skipped as accepted).
    let mut walked = Vec::new();
    let ifc_skip = if elig_ifc_memo_mode() != 0 {
        elig_ifc_skip_mode()
    } else {
        0
    };
    let mut ifc_pending: Vec<(usize, usize, u64)> = Vec::new();
    // `node_reason` reads subtree fingerprints through `walk_fingerprint`.
    let fp_slot = WalkFingerprints::install(flat, fp);
    let fp = &fp_slot;
    while index < flat.len() {
        let info = &flat[index];
        let end = info.subtree_end.max(index + 1);
        if info.style.display == Display::None {
            index = end;
            continue;
        }
        if fp[index] != 0 && block_level(index) && before.contains(&fp[index]) {
            index = end;
            continue;
        }
        reason = node_reason(index);
        if reason.is_some() {
            break;
        }
        if fp[index] != 0 && block_level(index) {
            walked.push(fp[index]);
        }
        // `W3COS_ELIG_IFC_SKIP`: an IFC container whose inline
        // descendants a walk found clean under the same subtree key (and
        // none of which is out of flow or floated, the only ones that read
        // boxes outside it) is not walked again.
        if ifc_skip != 0
            && end > index + 1
            && super::inline::is_inline_container(flat, index)
            && let Some(key) = walk_subtree_key(flat, index)
        {
            let key = mix(key, 0x1fc5_0b1d);
            if IFC_DESC_OK.with(|ok| ok.borrow().contains(&key)) {
                IFC_SKIP_HITS.with(|n| n.set(n.get() + 1));
                if ifc_skip == 2 {
                    w3cos_dom::verify_hit!("W3COS_ELIG_IFC_SKIP");
                    let now = descendants_reason(flat, index, end.min(flat.len()), &node_reason);
                    if now.is_some() {
                        IFC_SKIP_MISMATCHES.with(|n| n.set(n.get() + 1));
                        eprintln!(
                            "[elig-ifc-skip-verify] mismatch: box {index} descendant {now:?}"
                        );
                    }
                }
                index = end;
                continue;
            }
            if !holds_oof_or_float(flat, index, end.min(flat.len())) {
                ifc_pending.push((index, end.min(flat.len()), key));
            }
        }
        index += 1;
    }
    if reason.is_none() && !ifc_pending.is_empty() {
        IFC_DESC_OK.with(|ok| {
            let mut ok = ok.borrow_mut();
            if ok.len() > 4 * flat.len() + 4096 {
                ok.clear();
            }
            ok.extend(ifc_pending.iter().map(|&(_, _, key)| key));
        });
    }
    // A fingerprint names a subtree's inputs, so an accepted one stays
    // accepted: add what this walk checked instead of re-inserting every
    // box. Rebuild when stale entries outgrow the tree.
    // `W3COS_ELIG_KEEP`: bound stale entries by the largest tree seen, not
    // this one, so a small relayout tree does not drop the accepted set of
    // the document (whose next walk would then check every box again).
    let bound = if elig_keep_enabled() {
        let high = ELIG_HIGH_WATER.with(|high| {
            high.set(high.get().max(flat.len()));
            high.get()
        });
        2 * high
    } else {
        2 * flat.len()
    };
    if reason.is_none() && !before.is_empty() && before.len() + walked.len() <= bound {
        before.extend(walked);
        SUPPORTED.with(|set| *set.borrow_mut() = before);
    } else if reason.is_none() {
        let mut now = before;
        now.clear();
        let mut index = 0;
        while index < flat.len() {
            let info = &flat[index];
            if info.style.display == Display::None {
                index = info.subtree_end.max(index + 1);
                continue;
            }
            if fp[index] != 0 && block_level(index) {
                now.insert(fp[index]);
            }
            index += 1;
        }
        SUPPORTED.with(|set| *set.borrow_mut() = now);
    }
    let fp = fp_slot.take();
    LAST_FP.with(|slot| *slot.borrow_mut() = Some((flat.as_ptr() as usize, flat.len(), fp)));
    if elig_keep_verify() {
        let mut full = None;
        let mut index = 0;
        while index < flat.len() {
            let info = &flat[index];
            if info.style.display == Display::None {
                index = info.subtree_end.max(index + 1);
                continue;
            }
            full = node_reason(index);
            if full.is_some() {
                break;
            }
            index += 1;
        }
        if full != reason {
            eprintln!(
                "[elig-verify] mismatch: retained {reason:?} full {full:?} ({} boxes)",
                flat.len()
            );
        } else {
            eprintln!("[elig-verify] ok {} boxes", flat.len());
        }
    }
    Some(reason)
}

/// `W3COS_ELIG_IFC_SKIP=1|verify` (off by default; needs
/// `W3COS_ELIG_IFC_MEMO`): see `unsupported_tree_retained`. `verify` walks
/// the skipped descendants anyway and reports one that is not clean.
pub(super) fn elig_ifc_skip_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = IFC_SKIP_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("W3COS_ELIG_IFC_SKIP").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

#[cfg(test)]
thread_local! {
    pub(super) static IFC_SKIP_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

thread_local! {
    /// Subtree keys of IFC containers whose inline descendants were clean.
    static IFC_DESC_OK: RefCell<std::collections::HashSet<u64, w3cos_std::fxhash::FxBuildHasher>> =
        RefCell::new(Default::default());
    pub(super) static IFC_SKIP_HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(super) static IFC_SKIP_MISMATCHES: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

/// The first reason among the rendered boxes `index + 1..end`.
fn descendants_reason(
    flat: &[FlatNodeInfo],
    index: usize,
    end: usize,
    node_reason: &impl Fn(usize) -> Option<&'static str>,
) -> Option<&'static str> {
    let mut at = index + 1;
    while at < end {
        if flat[at].style.display == w3cos_std::style::Display::None {
            at = flat[at].subtree_end.max(at + 1);
            continue;
        }
        if let Some(reason) = node_reason(at) {
            return Some(reason);
        }
        at += 1;
    }
    None
}

/// Whether a box in `index + 1..end` is out of flow, floated or a float
/// group (their checks read boxes outside the subtree).
fn holds_oof_or_float(flat: &[FlatNodeInfo], index: usize, end: usize) -> bool {
    use w3cos_std::style::{Float, Position};
    flat[index + 1..end].iter().any(|info| {
        matches!(
            info.style.position,
            Position::Absolute | Position::Fixed | Position::Sticky
        ) || info.style.float != Float::None
            || super::block::is_float_group(info.style)
    })
}

thread_local! {
    /// The largest flat tree an eligibility walk has seen on this thread.
    static ELIG_HIGH_WATER: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Keep accepted eligibility fingerprints across walks of smaller trees.
/// On by default; `W3COS_ELIG_KEEP=0` restores the per-tree bound, `verify`
/// also runs the full walk and compares the verdict.
fn elig_keep_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("W3COS_ELIG_KEEP").map_or(true, |value| value != "0"))
}

fn elig_keep_verify() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("W3COS_ELIG_KEEP").is_ok_and(|value| value == "verify"))
}

thread_local! {
    /// The fingerprints of the flat tree an eligibility walk is checking.
    static WALK_FP: RefCell<Option<(usize, usize, std::rc::Rc<Vec<u64>>)>> =
        const { RefCell::new(None) };
    /// Subtree fingerprints known to hold no rendered float.
    static FLOAT_FREE: RefCell<std::collections::HashSet<u64, w3cos_std::fxhash::FxBuildHasher>> =
        RefCell::new(Default::default());
}

/// The walk's fingerprints, published to `walk_fingerprint` while it lives.
struct WalkFingerprints(std::rc::Rc<Vec<u64>>);

impl WalkFingerprints {
    fn install(flat: &[FlatNodeInfo], fp: Vec<u64>) -> Self {
        let fp = std::rc::Rc::new(fp);
        WALK_FP.with(|slot| {
            *slot.borrow_mut() = Some((flat.as_ptr() as usize, flat.len(), fp.clone()))
        });
        Self(fp)
    }

    fn take(self) -> Vec<u64> {
        WALK_FP.with(|slot| *slot.borrow_mut() = None);
        let mut this = self;
        let fp = std::mem::take(&mut this.0);
        std::rc::Rc::try_unwrap(fp).unwrap_or_else(|fp| (*fp).clone())
    }
}

impl std::ops::Deref for WalkFingerprints {
    type Target = [u64];
    fn deref(&self) -> &[u64] {
        &self.0
    }
}

impl Drop for WalkFingerprints {
    fn drop(&mut self) {
        WALK_FP.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                *slot = None;
            }
        });
    }
}

/// Box `index`'s subtree fingerprint during an eligibility walk over
/// `flat` (it names every input of the subtree, its floats included).
fn walk_fingerprint(flat: &[FlatNodeInfo], index: usize) -> Option<u64> {
    WALK_FP.with(|slot| {
        let slot = slot.borrow();
        let (ptr, len, fp) = slot.as_ref()?;
        (*ptr == flat.as_ptr() as usize && *len == flat.len())
            .then(|| fp.get(index).copied())
            .flatten()
            .filter(|fp| *fp != 0)
    })
}

thread_local! {
    /// Subtree keys `fingerprints` computed last (flat pointer, length,
    /// keys), picked up by the eligibility walk that follows it.
    static PENDING_SUB: RefCell<Option<(usize, usize, std::rc::Rc<Vec<u64>>)>> =
        const { RefCell::new(None) };
    /// The subtree keys of the flat tree an eligibility walk is checking.
    static WALK_SUB: RefCell<Option<(usize, usize, std::rc::Rc<Vec<u64>>)>> =
        const { RefCell::new(None) };
    /// IFC container verdicts by subtree key (`W3COS_ELIG_IFC_MEMO`).
    static IFC_REASON: RefCell<
        std::collections::HashMap<u64, Option<&'static str>, w3cos_std::fxhash::FxBuildHasher>,
    > = RefCell::new(Default::default());
    static IFC_MEMO_MISMATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static IFC_MEMO_HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
thread_local! {
    pub(super) static IFC_MEMO_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

/// `W3COS_ELIG_IFC_MEMO=1|verify` (off by default): the eligibility walk
/// keeps an IFC container's verdict (`inline::container_reason`) by the
/// hash of the container's own subtree, without its parent. The verdict
/// reads only the container, its inline descendants and the first box's
/// quirks marker, so a parent's restyle (a class toggle on the bubble
/// around paragraphs) does not re-collect the paragraphs' inlines; Blink
/// recomputes nothing below a box whose style did not change.
/// `verify` computes the verdict anyway and compares.
pub(super) fn elig_ifc_memo_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = IFC_MEMO_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("W3COS_ELIG_IFC_MEMO").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

/// (kept verdicts found, verify-mode verdicts that differed from the kept one).
pub(super) fn elig_ifc_memo_stats() -> (u64, u64) {
    (
        IFC_MEMO_HITS.with(std::cell::Cell::get),
        IFC_MEMO_MISMATCHES.with(std::cell::Cell::get),
    )
}

/// Keep the subtree keys of the tree `fingerprints` just hashed (a zero key:
/// a subtree some input of which no revision tracks).
fn publish_subtree_keys(flat: &[FlatNodeInfo], subtree: &[u64], known_sub: &[bool]) {
    if elig_ifc_memo_mode() == 0 || subtree.len() != flat.len() || known_sub.len() != flat.len() {
        return;
    }
    let keys: Vec<u64> = subtree
        .iter()
        .zip(known_sub)
        .map(|(&h, &ok)| if ok { mix(h, 0x1fc0_4d3e).max(1) } else { 0 })
        .collect();
    PENDING_SUB.with(|slot| {
        *slot.borrow_mut() = Some((flat.as_ptr() as usize, flat.len(), std::rc::Rc::new(keys)))
    });
}

/// The pending keys, published to `walk_subtree_key` while the walk lives.
struct WalkSubtreeKeys;

impl WalkSubtreeKeys {
    fn install(flat: &[FlatNodeInfo]) -> Self {
        let pending = PENDING_SUB.with(|slot| slot.borrow_mut().take());
        let keys =
            pending.filter(|(ptr, len, _)| *ptr == flat.as_ptr() as usize && *len == flat.len());
        WALK_SUB.with(|slot| *slot.borrow_mut() = keys);
        Self
    }
}

impl Drop for WalkSubtreeKeys {
    fn drop(&mut self) {
        WALK_SUB.with(|slot| {
            if let Ok(mut slot) = slot.try_borrow_mut() {
                *slot = None;
            }
        });
    }
}

fn walk_subtree_key(flat: &[FlatNodeInfo], index: usize) -> Option<u64> {
    WALK_SUB.with(|slot| {
        let slot = slot.borrow();
        let (ptr, len, keys) = slot.as_ref()?;
        (*ptr == flat.as_ptr() as usize && *len == flat.len())
            .then(|| keys.get(index).copied())
            .flatten()
            .filter(|key| *key != 0)
    })
}

/// `reason()` (the IFC container gate of box `index`), kept by the
/// container's subtree key during an eligibility walk. `quirks`: the first
/// box's quirks marker, the one input outside the subtree.
pub(super) fn ifc_container_reason(
    flat: &[FlatNodeInfo],
    index: usize,
    quirks: bool,
    reason: impl FnOnce() -> Option<&'static str>,
) -> Option<&'static str> {
    let mode = elig_ifc_memo_mode();
    let Some(key) = (mode != 0)
        .then(|| walk_subtree_key(flat, index))
        .flatten()
        .map(|key| mix(key, quirks as u64 + 7))
    else {
        return reason();
    };
    let kept = IFC_REASON.with(|memo| memo.borrow().get(&key).copied());
    if let Some(kept) = kept {
        IFC_MEMO_HITS.with(|n| n.set(n.get() + 1));
        if mode == 1 {
            return kept;
        }
        w3cos_dom::verify_hit!("W3COS_ELIG_IFC_MEMO");
        let now = reason();
        if now != kept {
            IFC_MEMO_MISMATCHES.with(|n| n.set(n.get() + 1));
            eprintln!("[elig-ifc-memo-verify] mismatch: kept {kept:?} now {now:?} (box {index})");
        }
        return now;
    }
    let now = reason();
    IFC_REASON.with(|memo| {
        let mut memo = memo.borrow_mut();
        if memo.len() > 2 * flat.len() + 1024 {
            memo.clear();
        }
        memo.insert(key, now);
    });
    now
}

/// `scan(flat, index)` (whether the subtree holds a rendered float),
/// remembered by subtree fingerprint across eligibility walks: a retained
/// walk re-checks an ancestor flex container whose items did not change.
pub(super) fn subtree_has_float(
    flat: &[FlatNodeInfo],
    index: usize,
    scan: impl FnOnce() -> bool,
) -> bool {
    let fp = walk_fingerprint(flat, index);
    if let Some(fp) = fp
        && FLOAT_FREE.with(|set| set.borrow().contains(&fp))
    {
        return false;
    }
    let has = scan();
    if !has && let Some(fp) = fp {
        FLOAT_FREE.with(|set| {
            let mut set = set.borrow_mut();
            if set.len() > 2 * flat.len() + 1024 {
                set.clear();
            }
            set.insert(fp);
        });
    }
    has
}
