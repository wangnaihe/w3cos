//! `W3COS_TEXT_RUNS` (off by default, `=1` on, `=verify`): work shared by
//! the word fragments of one text run (Blink NGInlineNode keeps one
//! NGInlineItem per text run and checks and measures its style once; this
//! engine still keeps one flat box per word, so the run is derived here).
//!
//! A run is a maximal sequence of adjacent childless Text siblings of one
//! parent that borrow the same `Style` object in one flat tree. Membership
//! is a property of that flat slice (both styles are alive while it is), so
//! no address is kept across trees or passes.
//!
//! Only results that are functions of the style object, the parent and,
//! where noted, a content class are shared; `verify` computes every shared
//! result again and reports any disagreement.

use crate::layout::FlatNodeInfo;
use w3cos_std::ComponentKind;

pub(super) fn mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = TEXT_RUNS_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("W3COS_TEXT_RUNS").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

thread_local! {
    #[cfg(test)]
    pub(crate) static TEXT_RUNS_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
    pub(crate) static TEXT_RUNS_MISMATCHES: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
    pub(crate) static TEXT_RUNS_SHARED: std::cell::Cell<u64> =
        const { std::cell::Cell::new(0) };
}

fn run_leaf(info: &FlatNodeInfo, index: usize) -> bool {
    matches!(info.kind, ComponentKind::Text { .. }) && info.subtree_end <= index + 1
}

/// Box `index` continues the run of box `index - 1`.
pub(super) fn continues(flat: &[FlatNodeInfo], index: usize) -> bool {
    if index == 0 || index >= flat.len() {
        return false;
    }
    let (prev, this) = (&flat[index - 1], &flat[index]);
    run_leaf(this, index)
        && run_leaf(prev, index - 1)
        && this.parent == prev.parent
        && std::ptr::eq(this.style, prev.style)
}

/// Content classes whose content-dependent gate predicates are constant:
/// 1: non-empty printable ASCII without spaces (U+0021..U+007E), 2: one
/// U+0020. 0: anything else (never shared on content).
pub(super) fn class(content: &str) -> u8 {
    if content == " " {
        2
    } else if !content.is_empty() && content.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        1
    } else {
        0
    }
}

/// A shared result was used (verify: about to be compared).
pub(super) fn shared(mode: u8) {
    if mode == 2 {
        w3cos_dom::verify_hit!("W3COS_TEXT_RUNS");
        TEXT_RUNS_SHARED.with(|n| n.set(n.get() + 1));
    }
}

#[cold]
pub(super) fn mismatch(site: &str, detail: std::fmt::Arguments) {
    TEXT_RUNS_MISMATCHES.with(|n| n.set(n.get() + 1));
    eprintln!("[text-runs-verify] mismatch: {site} {detail}");
}
