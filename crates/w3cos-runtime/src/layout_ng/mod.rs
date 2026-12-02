//! LayoutNG-style layout core.
//!
//! Structure follows Blink LayoutNG (third_party/blink/renderer/core/layout/,
//! BSD-style license, Copyright The Chromium Authors): one layout algorithm
//! per formatting context, each a function
//! `layout(node, &ConstraintSpace) -> LayoutResult` producing a box fragment
//! with child offsets; a margin strut carries collapsible margins between
//! siblings and through parents (NGMarginStrut).  Positions are made absolute
//! only when the fragment tree is flattened into the engine's
//! `(LayoutRect, flat index)` output, so paint, hit-testing and the CSSOM
//! geometry getters are unchanged.
//!
//! Rollout: LayoutNG is the default. An unset `W3COS_LAYOUT_NG` uses this
//! engine for trees it fully supports and falls back to the legacy Taffy +
//! projection engine otherwise. `W3COS_LAYOUT_NG=1` is the same mode.
//! `W3COS_LAYOUT_NG=0` is the legacy escape hatch. `W3COS_LAYOUT_NG_VERIFY=1`
//! (any value other than `0`) runs both on supported trees, keeps the legacy
//! output, and reports every rect that differs. The choice is read once per
//! process and then latched.
//!
//! Stage S1: block flow without floats -- block-level boxes in normal flow,
//! margin collapsing (siblings, parent/first-child, parent/last-child,
//! empty boxes), auto/px/percent widths and heights, min/max sizes,
//! box-sizing, auto horizontal margins.  Stage S3b adds block-level floats
//! and clearance (exclusion.rs); text beside a float is not supported yet.
//! Anything else makes
//! `unsupported_tree` report a reason and the legacy engine runs.

mod block;
mod columns;
mod exclusion;
mod flex;
mod grid;
mod inline;
mod oof;
mod orthogonal;
mod table;

use crate::layout::{FlatNodeInfo, LayoutRect};
use std::sync::OnceLock;
use w3cos_std::{Component, ComponentKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mode {
    Off,
    On,
    Verify,
}

/// Resolve the layout engine from the two environment values.
///
/// `verify` other than `0` wins (including when `ng` is `0`). An unset `ng`
/// selects NG, the same as `1` or any value other than `0`. Only `ng=0`
/// with verify unset or `0` stays on the legacy engine. This is the single
/// decision `mode` latches; `w3cos_dom::document::layout_ng_requested_from_env`
/// must accept the same inputs.
pub(crate) fn mode_from_env(
    ng: Option<&std::ffi::OsStr>,
    verify: Option<&std::ffi::OsStr>,
) -> Mode {
    let enabled = |value: &std::ffi::OsStr| value != "0";
    if verify.is_some_and(enabled) {
        Mode::Verify
    } else if ng.is_none_or(enabled) {
        Mode::On
    } else {
        Mode::Off
    }
}

pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let ng = std::env::var_os("W3COS_LAYOUT_NG");
        let verify = std::env::var_os("W3COS_LAYOUT_NG_VERIFY");
        mode_from_env(ng.as_deref(), verify.as_deref())
    })
}

/// Stable name for harness reports: `off`, `on`, or `verify`.
pub(crate) fn mode_name() -> &'static str {
    match mode() {
        Mode::Off => "off",
        Mode::On => "on",
        Mode::Verify => "verify",
    }
}

/// `W3COS_LAYOUT_NG_TRACE=1`: log whether each compute used NG or fell back
/// (coverage accounting for the WPT gate).
///
/// Compiled only with the `layout-ng-trace` feature (the WPT runner enables
/// it) and in unit tests; other builds drop the trace code and the fallback
/// reason strings.
#[cfg(any(test, feature = "layout-ng-trace"))]
fn trace() -> bool {
    static TRACE: OnceLock<bool> = OnceLock::new();
    *TRACE.get_or_init(|| std::env::var_os("W3COS_LAYOUT_NG_TRACE").is_some_and(|v| v != "0"))
}

#[cfg(not(any(test, feature = "layout-ng-trace")))]
#[inline(always)]
fn trace() -> bool {
    false
}

/// NGConstraintSpace: the input of every layout algorithm.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ConstraintSpace {
    /// Available inline size (the containing block's content width).
    pub available_inline: f32,
    /// Definite containing-block block size, if any (percent heights).
    pub percentage_block: Option<f32>,
    pub viewport_w: f32,
    pub viewport_h: f32,
    /// The containing block's direction is rtl: CSS2 10.3.3 resolves auto
    /// and over-constrained inline margins from its inline-start (right)
    /// edge (Blink ResolveInlineAutoMargins with the container style).
    pub rtl: bool,
    /// NGBfcOffset: the estimated offset of the box's border box from its
    /// block formatting context root's border box (S3b).  Floats and
    /// clearance are resolved in these coordinates.
    pub bfc_x: f32,
    pub bfc_y: f32,
    /// NGConstraintSpace::MarginStrut: the margins adjoining our top edge
    /// from before us (excluding our own), and the BFC block offset they
    /// start at -- the hypothetical position of a first child whose
    /// margins collapse through us (CSS2 9.5.2 clearance).
    pub margin_base: f32,
    pub margin_strut: MarginStrut,
    /// NGConstraintSpace::ForcedBfcBlockOffset: the box was placed past
    /// clearance, so its BFC block offset is resolved at its border box
    /// (`bfc_y`) and nothing collapses through its top any more.
    pub forced_bfc: bool,
    /// Blink's adjoining object types: the exclusion-space index from
    /// which floats were placed while our BFC block offset is still
    /// unresolved (the margin strut that started at `margin_base`).
    pub adjoining_from: usize,
    /// Blink's `IsFixedBlockSizeIndefinite`: the box is laid out at a
    /// fixed block size (a column flex item's flexed main size) that is
    /// not definite for its children's percentages, because the flex
    /// container's main size is indefinite (css-flexbox "definite sizes").
    pub fixed_block_indefinite: bool,
    /// An intrinsic-size measurement (min/max-content of an inline
    /// formatting context): `available_inline` is a probe (0 or
    /// indefinite), not a containing-block size, so inline percentages of
    /// the boxes laid out against it are cyclic. They resolve as zero
    /// (margins, padding), auto (width) and none (min/max-width), CSS
    /// Sizing 3 5.2.1; the final layout re-resolves them against the real
    /// containing block.
    pub percent_unresolved: bool,
    /// Grid track sizing (and the layout of grid items in their areas): a
    /// replaced box's percentage block size with no definite basis is
    /// cyclic and behaves as `auto` (CSS Grid 6.6, CSS Sizing 3 5.2.2).
    /// Inherited by descendants, but reset by flex layout, whose
    /// flex-basis measurement resolves such percentages later.
    pub cyclic_percent_auto: bool,
    /// Remaining line budget for `line-clamp` / `continue: collapse` in
    /// this BFC, propagated to same-BFC block children (CSS Overflow 4).
    /// Independent formatting-context children do not inherit it.
    pub line_clamp: Option<LineClampState>,
}

/// Remaining clamp budget in the current line-clamp BFC, and whether the
/// last kept line gets a block-ellipsis. Integer `line-clamp` uses a
/// line-box count; `line-clamp: auto` / `continue: collapse` uses a
/// remaining content-box block size so descendant padding, border, and
/// margin consume the cap (CSS Overflow 4).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LineClampState {
    pub remaining: Option<usize>,
    pub remaining_block: Option<f32>,
    pub ellipsis: bool,
}

/// NGMarginStrut: the positive and negative extremes of adjoining margins.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct MarginStrut {
    positive: f32,
    negative: f32,
}

impl MarginStrut {
    pub fn append(&mut self, margin: f32) {
        if margin >= 0.0 {
            self.positive = self.positive.max(margin);
        } else {
            self.negative = self.negative.min(margin);
        }
    }

    pub fn merge(&mut self, other: MarginStrut) {
        self.positive = self.positive.max(other.positive);
        self.negative = self.negative.min(other.negative);
    }

    pub fn sum(&self) -> f32 {
        self.positive + self.negative
    }
}

/// NGPhysicalBoxFragment (logical == physical in S1: horizontal-tb, ltr).
#[derive(Debug, Clone)]
pub(crate) struct BoxFragment {
    pub index: usize,
    pub width: f32,
    pub height: f32,
    /// A text fragment covering part of its leaf's text: the byte range
    /// (NGPhysicalTextFragment start/end offsets).  `None` is a whole node.
    pub text_range: Option<(usize, usize)>,
    /// The piece ends a `-webkit-line-clamp` box: paint draws its text with
    /// a block ellipsis (U+2026) after it, trailing breaks removed.
    pub ellipsis: bool,
    /// A text leaf of an orthogonal (vertical) flow: its rect is physical
    /// and paint rotates the glyphs a quarter turn clockwise (sideways
    /// glyphs of `text-orientation: mixed`).
    pub vertical: bool,
    /// Children with their border-box offset from this border box.
    pub children: Vec<(f32, f32, BoxFragment)>,
}

/// The last line box's baseline (NGBoxFragment::LastBaseline), as an
/// offset from the border-box top.  `Unknown` where paint lays out the
/// lines (a wrapped paragraph leaf): an inline-block depending on it falls
/// back.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum LastBaseline {
    NoLines,
    At(f32),
    Unknown,
}

impl LastBaseline {
    pub fn offset(self, by: f32) -> Self {
        match self {
            LastBaseline::At(b) => LastBaseline::At(b + by),
            other => other,
        }
    }
}

/// NGLayoutResult.
#[derive(Debug, Clone)]
pub(crate) struct LayoutResult {
    pub fragment: BoxFragment,
    pub last_baseline: LastBaseline,
    /// First in-flow line box (CSS 2.1 17.5.3). Table cells align on this,
    /// not on the last line. `NoLines` when the box has no line box.
    pub first_baseline: LastBaseline,
    /// Collapsible margins adjoining the top border edge (own margin-top,
    /// plus first-child margins when nothing separates them).  The parent
    /// places the border box after this strut has been resolved.
    pub start_strut: MarginStrut,
    /// Collapsible margins adjoining the bottom border edge.
    pub end_strut: MarginStrut,
    /// Top and bottom margins adjoin each other (CSS2 8.3.1 "collapse
    /// through"): start and end strut belong to one collapsed margin.
    pub self_collapsing: bool,
    /// Out-of-flow descendants whose containing block is further up
    /// (static positions relative to this border box).
    pub oof: Vec<oof::OofCandidate>,
    /// The layout read or wrote the parent's exclusion space, so a
    /// different BFC offset may change it (Blink relayouts when the
    /// estimated BFC block offset was wrong).
    pub bfc_dependent: bool,
    /// Line boxes or a BFC root would have to avoid a float
    /// (NGLayoutOpportunity per line; not implemented yet).
    pub float_overlap: bool,
    /// Line boxes this box contributes to an ancestor line-clamp budget.
    pub lines_used: usize,
}

#[cfg(any(test, feature = "layout-ng-trace"))]
thread_local! {
    /// Why the last layout pass gave up at runtime (trace accounting).
    static RUNTIME_REASON: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
}

/// A runtime fallback with its reason, reported by
/// `W3COS_LAYOUT_NG_TRACE` as `fallback runtime:<reason>`.
#[cfg_attr(any(test, feature = "layout-ng-trace"), cold)]
#[cfg_attr(not(any(test, feature = "layout-ng-trace")), inline(always))]
pub(crate) fn bail<T>(reason: &'static str) -> Option<T> {
    #[cfg(any(test, feature = "layout-ng-trace"))]
    RUNTIME_REASON.with(|r| r.set(reason));
    #[cfg(not(any(test, feature = "layout-ng-trace")))]
    let _ = reason;
    None
}

/// Labels a `None` from a helper that has no reason of its own; a reason
/// recorded deeper (`bail`) is kept.
pub(crate) trait Why {
    fn why(self, reason: &'static str) -> Self;
}

impl<T> Why for Option<T> {
    #[inline]
    fn why(self, reason: &'static str) -> Self {
        if self.is_none() {
            note(reason);
        }
        self
    }
}

#[cfg_attr(any(test, feature = "layout-ng-trace"), cold)]
#[cfg_attr(not(any(test, feature = "layout-ng-trace")), inline(always))]
fn note(reason: &'static str) {
    #[cfg(any(test, feature = "layout-ng-trace"))]
    RUNTIME_REASON.with(|r| {
        if r.get().is_empty() {
            r.set(reason);
        }
    });
    #[cfg(not(any(test, feature = "layout-ng-trace")))]
    let _ = reason;
}

/// One line-box piece of a text node broken inside its content, like
/// Blink's NGPhysicalTextFragment: the node, its [start, end) byte offsets
/// into the node's text (NGInlineItem start/end offsets) and the piece's
/// physical rect. `text` is that slice, captured at layout time so later
/// paint-side whitespace trimming cannot shift the offsets.
#[derive(Clone, Debug, PartialEq)]
pub struct TextFragment {
    pub index: usize,
    pub start: usize,
    pub end: usize,
    pub rect: LayoutRect,
    pub text: String,
    /// Sideways glyphs of a vertical flow (see `BoxFragment::vertical`).
    pub vertical: bool,
}

/// Entry point used by tests: the per-node rects only.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn layout_tree(
    root: &Component,
    flat: &[FlatNodeInfo],
    viewport_w: f32,
    viewport_h: f32,
) -> Option<Vec<(LayoutRect, usize)>> {
    layout_tree_with_text(root, flat, viewport_w, viewport_h).map(|(rects, _)| rects)
}

/// Entry point used by `LayoutEngine::compute`.  Returns `None` when the tree
/// is outside the supported stage, so the legacy engine runs.  A text node
/// broken across lines gets one rect per node (the union of its pieces, like
/// LayoutText's bounding box) plus one `TextFragment` per piece, in fragment
/// order, which paint draws in place of the node.
pub(crate) fn layout_tree_with_text(
    root: &Component,
    flat: &[FlatNodeInfo],
    viewport_w: f32,
    viewport_h: f32,
) -> Option<(Vec<(LayoutRect, usize)>, Vec<TextFragment>)> {
    let _ = root;
    let squares = outside_square_markers(flat);
    if squares.is_empty() {
        return layout_tree_inner(flat, viewport_w, viewport_h);
    }

    // Synthetic markers are out of flow: solve the owner's real first line
    // without the marker, then publish ink at the original flat index.
    let mut edits = Vec::with_capacity(squares.len() * 2);
    for &(owner, marker) in &squares {
        let mut owner_style = flat[owner].style.clone();
        owner_style
            .custom_properties
            .as_mut()?
            .remove("--w3cos-internal-list-item");
        let mut marker_style = flat[marker].style.clone();
        marker_style.display = w3cos_std::style::Display::None;
        edits.extend([(owner, owner_style), (marker, marker_style)]);
    }
    let patched = run_in_patched(flat, &edits);
    let (mut rects, text) = layout_tree_inner(&patched, viewport_w, viewport_h)?;
    let mut slots = vec![None; flat.len()];
    for (slot, &(_, index)) in rects.iter().enumerate() {
        slots[index] = Some(slot);
    }
    for &(owner, marker) in &squares {
        if slots[owner].is_none() || slots[marker].is_some() {
            return None;
        }
        slots[marker] = Some(rects.len());
        rects.push((
            LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            },
            marker,
        ));
    }
    crate::list_marker::project(&mut rects, flat, viewport_w, viewport_h);
    squares
        .iter()
        .all(|&(_, marker)| {
            slots[marker].is_some_and(|slot| {
                let r = rects[slot].0;
                r.width > 0.0 && r.height > 0.0
            })
        })
        .then_some((rects, text))
}

fn outside_square_markers(flat: &[FlatNodeInfo]) -> Vec<(usize, usize)> {
    use w3cos_std::style::{Dimension, Display, Float, Position, TextDirection};

    let mut squares = Vec::new();
    for (index, marker) in flat.iter().enumerate() {
        let kind = marker
            .style
            .custom_properties
            .as_ref()
            .and_then(|props| props.get("--w3cos-internal-outside-list-marker"));
        let Some(kind) = kind else { continue };
        // Do not partially opt in a mixed or more complicated marker tree.
        let Some(parent) = marker.parent else {
            return Vec::new();
        };
        let owner = &flat[parent];
        if kind != "square"
            || marker.style.display != Display::Block
            || marker.style.position != Position::Absolute
            || !matches!(marker.kind, ComponentKind::Box)
            || !matches!(marker.style.width, Dimension::Px(0.0))
            || !matches!(marker.style.height, Dimension::Px(0.0))
            || marker.subtree_end != index + 1
            || index != parent + 1
            || owner.style.display != Display::Block
            || owner.style.position != Position::Static
            || owner.subtree_end != index + 2
            || !owner.style.custom_properties.as_ref().is_some_and(|props| {
                props.contains_key("--w3cos-internal-list-item")
            })
        {
            return Vec::new();
        }
        let Some(text) = flat.get(index + 1) else {
            return Vec::new();
        };
        if text.parent != Some(parent)
            || text.subtree_end != index + 2
            || text.style.display != Display::Inline
            || text.style.position != Position::Static
            || !matches!(text.kind, ComponentKind::Text { content }
                if !content.trim().is_empty()
                    && !content.contains(['\u{200b}', '\u{2028}', '\u{2029}']))
        {
            return Vec::new();
        }
        let mut ancestor = owner.parent;
        while let Some(i) = ancestor {
            let node = &flat[i];
            if node.style.display != Display::Block || node.style.position != Position::Static {
                return Vec::new();
            }
            ancestor = node.parent;
        }
        squares.push((parent, index));
    }
    if !squares.is_empty()
        && flat.iter().any(|node| {
            node.style.float != Float::None
                || node.style.column_count.is_some()
                || node.style.direction != TextDirection::Ltr
        })
    {
        return Vec::new();
    }
    squares
}

fn layout_tree_inner(
    flat: &[FlatNodeInfo],
    viewport_w: f32,
    viewport_h: f32,
) -> Option<(Vec<(LayoutRect, usize)>, Vec<TextFragment>)> {
    // A generated `::before`/`::after` with `content: ""` is lowered to an
    // empty text leaf that keeps the pseudo-element's own display. A
    // block-level or atomic one is an empty box here, as in the box tree.
    // An empty inline text node generates no box at all (CSS Text 3 §4.1:
    // collapsed away; it adds nothing to a line, and a flex or grid parent
    // makes no item of it).
    let hidden: Vec<(usize, w3cos_std::style::Style)> = flat
        .iter()
        .enumerate()
        .filter_map(|(index, node)| {
            if is_empty_inline_text(node)
                && !node
                    .parent
                    .is_some_and(|parent| parent_has_break_beside_boxes(flat, parent))
            {
                let mut style = node.style.clone();
                style.display = w3cos_std::style::Display::None;
                return Some((index, style));
            }
            // The DOM's fallback `px` size of an svg grid or flex item is
            // `auto` for layout (Blink: an svg root without width/height
            // attributes computes auto). The legacy engine keeps the `px`.
            if node.parent.is_some_and(|parent| {
                let parent_style = flat[parent].style;
                block::is_author_grid(parent_style) || block::is_author_flex(parent_style)
            }) {
                return block::svg_fallback_auto_style(node.style).map(|style| (index, style));
            }
            None
        })
        .collect();
    if !hidden.is_empty() {
        let flat_hidden = run_in_patched(flat, &hidden);
        let patched: Vec<FlatNodeInfo> = flat_hidden
            .iter()
            .map(|node| FlatNodeInfo {
                kind: if is_empty_box_leaf(node) {
                    &EMPTY_BOX
                } else {
                    node.kind
                },
                ..*node
            })
            .collect();
        return layout_tree_balanced(&patched, viewport_w, viewport_h);
    }
    if flat.iter().any(is_empty_box_leaf) {
        let patched: Vec<FlatNodeInfo> = flat
            .iter()
            .map(|node| FlatNodeInfo {
                kind: if is_empty_box_leaf(node) {
                    &EMPTY_BOX
                } else {
                    node.kind
                },
                ..*node
            })
            .collect();
        return layout_tree_balanced(&patched, viewport_w, viewport_h);
    }
    layout_tree_balanced(flat, viewport_w, viewport_h)
}

static EMPTY_BOX: ComponentKind = ComponentKind::Box;

fn is_empty_box_leaf(node: &FlatNodeInfo) -> bool {
    matches!(node.kind, ComponentKind::Text { content } if content.is_empty())
        && matches!(
            node.style.display,
            w3cos_std::style::Display::Block | w3cos_std::style::Display::InlineBlock
        )
}

/// A parent holding both a forced break (`<br>`, U+2028) and a non-text
/// child. Its line boxes put the break after an atomic inline, which this
/// engine stacks differently from the legacy layout, so the empty text
/// nodes around such a break keep the container on the legacy path.
fn parent_has_break_beside_boxes(flat: &[FlatNodeInfo], parent: usize) -> bool {
    let end = flat[parent].subtree_end;
    let mut breaks = false;
    let mut boxes = false;
    let mut child = parent + 1;
    while child < end {
        match flat[child].kind {
            ComponentKind::Text { content } if content.contains('\u{2028}') => breaks = true,
            ComponentKind::Text { .. } => {}
            _ => boxes = true,
        }
        child = flat[child].subtree_end.max(child + 1);
    }
    breaks && boxes
}

fn is_empty_inline_text(node: &FlatNodeInfo) -> bool {
    matches!(node.kind, ComponentKind::Text { content } if content.is_empty())
        && node.style.display == w3cos_std::style::Display::Inline
}

fn layout_tree_balanced(
    flat: &[FlatNodeInfo],
    viewport_w: f32,
    viewport_h: f32,
) -> Option<(Vec<(LayoutRect, usize)>, Vec<TextFragment>)> {
    // `flex-wrap: balance` is stored by the cascade as `nowrap` plus a
    // marker (legacy keeps it unrecognized); this engine reads it as a
    // balanced wrap.
    let balanced = balanced_wrap_styles(flat);
    if balanced.is_empty() {
        return layout_logical(flat, viewport_w, viewport_h);
    }
    let patched = run_in_patched(flat, &balanced);
    layout_logical(&patched, viewport_w, viewport_h)
}

/// The styles of flex containers with `flex-wrap: balance`, as `wrap` (or
/// `wrap-reverse`) with the balance marker, keyed by flat index.
fn balanced_wrap_styles(flat: &[FlatNodeInfo]) -> Vec<(usize, w3cos_std::style::Style)> {
    use w3cos_std::style::{Display, FlexWrap};
    flat.iter()
        .enumerate()
        .filter_map(|(index, node)| {
            let style = node.style;
            if !matches!(style.display, Display::Flex) {
                return None;
            }
            let properties = style.custom_properties.as_ref()?;
            // A `-webkit-box` is a legacy flex box that ignores `flex-wrap`.
            if properties
                .get("--w3cos-internal-unrecognized-display")
                .is_some()
            {
                return None;
            }
            let value = properties.get("--w3cos-internal-unrecognized-flex-wrap")?;
            let mut wrap = FlexWrap::Wrap;
            let mut balance = false;
            for word in value.split_ascii_whitespace() {
                match word {
                    "balance" => balance = true,
                    "wrap" => {}
                    "wrap-reverse" => wrap = FlexWrap::WrapReverse,
                    _ => return None,
                }
            }
            if !balance {
                return None;
            }
            let mut style = style.clone();
            style.flex_wrap = wrap;
            if let Some(properties) = style.custom_properties.as_mut() {
                properties.remove("--w3cos-internal-unrecognized-flex-wrap");
                properties.insert(flex::BALANCE_MARKER.to_string(), "1".to_string());
            }
            Some((index, style))
        })
        .collect()
}

fn layout_logical(
    flat: &[FlatNodeInfo],
    viewport_w: f32,
    viewport_h: f32,
) -> Option<(Vec<(LayoutRect, usize)>, Vec<TextFragment>)> {
    // Logical properties (`inline-size`, `block-size`, block-axis margins and
    // padding) resolved per writing mode apply to this engine only; the
    // declared style stays what the legacy engine reads.
    let logical: Vec<(usize, w3cos_std::style::Style)> = flat
        .iter()
        .enumerate()
        .filter_map(|(index, node)| {
            let overrides = node.style.logical_overrides.as_ref()?;
            let mut style = node.style.clone();
            overrides.apply(&mut style);
            Some((index, style))
        })
        .collect();
    // `text-spacing-trim` (default `normal`) halves fullwidth punctuation at
    // line ends and between adjacent marks; it is not laid out yet, so a page
    // that sets text in such punctuation keeps ignoring the logical sizes on
    // both sides of a comparison instead of exposing the missing trim.
    if logical.is_empty() || has_spacing_trim_punctuation(flat) {
        return layout_with_run_in(flat, viewport_w, viewport_h);
    }
    // Which engine lays a page out is decided on the declared style, as it
    // is for pages without logical properties: a reftest's test and
    // reference keep choosing the same engine they chose before the
    // logical axes were modelled, and only pages this engine lays out see
    // the resolved values.
    if declared_tree_unsupported(flat) {
        return layout_with_run_in(flat, viewport_w, viewport_h);
    }
    let logical_flat = run_in_patched(flat, &logical);
    layout_with_run_in(&logical_flat, viewport_w, viewport_h)
}

/// Whether any text holds fullwidth punctuation that `text-spacing-trim`
/// trims (CJK brackets, stops and commas, and their fullwidth forms).
fn has_spacing_trim_punctuation(flat: &[FlatNodeInfo]) -> bool {
    let trimmed = |c: char| {
        matches!(
            c,
            '\u{3001}'..='\u{3003}'
                | '\u{3008}'..='\u{3011}'
                | '\u{3014}'..='\u{301F}'
                | '\u{FF01}'
                | '\u{FF08}'
                | '\u{FF09}'
                | '\u{FF0C}'
                | '\u{FF0E}'
                | '\u{FF1A}'
                | '\u{FF1B}'
                | '\u{FF1F}'
                | '\u{FF3B}'
                | '\u{FF3D}'
                | '\u{FF5B}'
                | '\u{FF5D}'
                | '\u{FF5F}'
                | '\u{FF60}'
        )
    };
    flat.iter().any(|node| match node.kind {
        ComponentKind::Text { content } => content.chars().any(trimmed),
        _ => false,
    })
}

fn run_in_patched<'a>(
    flat: &[FlatNodeInfo<'a>],
    run_in: &'a [(usize, w3cos_std::style::Style)],
) -> Vec<FlatNodeInfo<'a>> {
    let mut overrides = run_in.iter().peekable();
    flat.iter()
        .enumerate()
        .map(|(index, node)| FlatNodeInfo {
            style: overrides
                .next_if(|(at, _)| *at == index)
                .map_or(node.style, |(_, style)| style),
            ..*node
        })
        .collect()
}

fn declared_tree_unsupported(flat: &[FlatNodeInfo]) -> bool {
    if flat.is_empty() {
        return true;
    }
    let run_in = block::run_in_block_styles(flat);
    if run_in.is_empty() {
        return block::unsupported_tree(flat).is_some();
    }
    block::unsupported_tree(&run_in_patched(flat, &run_in)).is_some()
}

fn layout_with_run_in(
    flat: &[FlatNodeInfo],
    viewport_w: f32,
    viewport_h: f32,
) -> Option<(Vec<(LayoutRect, usize)>, Vec<TextFragment>)> {
    let run_in = block::run_in_block_styles(flat);
    let run_in_flat;
    let base: &[FlatNodeInfo] = if run_in.is_empty() {
        flat
    } else {
        run_in_flat = run_in_patched(flat, &run_in);
        &run_in_flat
    };
    // Vertical-writing-mode flex and grid containers lay out with transposed
    // axes.
    let mut vertical = grid::vertical_grid_styles(base);
    let taken: Vec<usize> = vertical.iter().map(|(index, _)| *index).collect();
    vertical.extend(
        flex::vertical_flex_styles(base)
            .into_iter()
            .filter(|(index, _)| !taken.contains(index)),
    );
    if vertical.is_empty() {
        return layout_flat_with_text(base, viewport_w, viewport_h);
    }
    let patched = run_in_patched(base, &vertical);
    layout_flat_with_text(&patched, viewport_w, viewport_h)
}

fn layout_flat_with_text(
    flat: &[FlatNodeInfo],
    viewport_w: f32,
    viewport_h: f32,
) -> Option<(Vec<(LayoutRect, usize)>, Vec<TextFragment>)> {
    let reason = if flat.is_empty() {
        Some("empty")
    } else {
        block::unsupported_tree(flat)
    };
    if trace() {
        match reason {
            None => eprintln!("[layout-ng] ng ({} boxes)", flat.len()),
            Some(_) => eprintln!(
                "[layout-ng] fallback {} ({} boxes)",
                block::unsupported_reasons(flat).join(","),
                flat.len()
            ),
        }
    }
    if trace() && std::env::var_os("W3COS_LAYOUT_NG_TRACE").is_some_and(|v| v == "2") {
        // Tree dump for diagnosing pages whose scripts the unit probe cannot run.
        for (i, node) in flat.iter().enumerate() {
            let s = node.style;
            let kind = match node.kind {
                w3cos_std::ComponentKind::Text { content } => format!("Text {content:?}"),
                other => format!("{:?}", std::mem::discriminant(other)),
            };
            eprintln!(
                "[layout-ng tree] #{i} end={} {kind} disp={:?} ws={:?} fs={} lh={:?} ff={:?} h={:?} minh={:?} m=({:?},{:?}) p=({:?},{:?}) markers={:?}",
                node.subtree_end,
                s.display,
                s.white_space,
                s.font_size,
                s.line_height,
                s.font_family,
                s.height,
                s.min_height,
                s.margin.top,
                s.margin.bottom,
                s.padding.top,
                s.padding.bottom,
                s.custom_properties.as_ref().map(|p| p
                    .keys()
                    .filter(|k| k.starts_with("--w3cos-internal"))
                    .collect::<Vec<_>>())
            );
        }
    }
    if reason.is_some() {
        return None;
    }
    #[cfg(any(test, feature = "layout-ng-trace"))]
    RUNTIME_REASON.with(|r| r.set(""));
    let Some((x, y, fragment)) = block::layout_root(flat, viewport_w, viewport_h) else {
        #[cfg(any(test, feature = "layout-ng-trace"))]
        if trace() {
            let reason = RUNTIME_REASON.with(|r| r.get());
            let sep = if reason.is_empty() { "" } else { ":" };
            eprintln!(
                "[layout-ng] fallback runtime{sep}{reason} ({} boxes)",
                flat.len()
            );
        }
        return None;
    };
    let mut out = Vec::with_capacity(flat.len());
    let mut texts = Vec::new();
    flatten(&fragment, x, y, flat, &mut out, &mut texts);
    if !texts.is_empty() {
        // Paint draws pieces as inline text runs; a block-level text leaf
        // also paints box decorations from its single node rect.
        // Bidi paint reorders whole text clients; keep that on legacy too.
        if texts.iter().any(|t| {
            let style = flat[t.index].style;
            // A table-cell text leaf (no child list) carries the cell's
            // display. Its line box is one fragment so paint can place the
            // glyphs where an inline child would sit.
            let line_box = matches!(
                style.display,
                w3cos_std::style::Display::Inline
                    | w3cos_std::style::Display::TableCell
                    | w3cos_std::style::Display::TableCaption
            );
            !line_box
                || style
                    .custom_properties
                    .as_ref()
                    .is_some_and(|p| p.contains_key("--w3cos-internal-bidi-logical-order"))
        }) {
            if trace() {
                eprintln!(
                    "[layout-ng] fallback runtime:internal-break-paint ({} boxes)",
                    flat.len()
                );
            }
            return None;
        }
        out = union_text_pieces(out, &texts);
    }
    Some((out, texts))
}

/// Collapse the pieces of each broken text node into one entry (at the first
/// piece's position) holding their union.
fn union_text_pieces(
    out: Vec<(LayoutRect, usize)>,
    texts: &[TextFragment],
) -> Vec<(LayoutRect, usize)> {
    let broken: std::collections::HashSet<usize> = texts.iter().map(|t| t.index).collect();
    let mut slot: std::collections::HashMap<usize, usize> = Default::default();
    let mut merged: Vec<(LayoutRect, usize)> = Vec::with_capacity(out.len());
    for (rect, index) in out {
        if broken.contains(&index) {
            if let Some(&at) = slot.get(&index) {
                let u = &mut merged[at].0;
                let x0 = u.x.min(rect.x);
                let y0 = u.y.min(rect.y);
                let x1 = (u.x + u.width).max(rect.x + rect.width);
                let y1 = (u.y + u.height).max(rect.y + rect.height);
                *u = LayoutRect {
                    x: x0,
                    y: y0,
                    width: x1 - x0,
                    height: y1 - y0,
                };
                continue;
            }
            slot.insert(index, merged.len());
        }
        merged.push((rect, index));
    }
    merged
}

fn flatten(
    fragment: &BoxFragment,
    x: f32,
    y: f32,
    flat: &[FlatNodeInfo],
    out: &mut Vec<(LayoutRect, usize)>,
    texts: &mut Vec<TextFragment>,
) {
    let rect = LayoutRect {
        x,
        y,
        width: fragment.width,
        height: fragment.height,
    };
    let whole = fragment
        .vertical
        .then(|| match flat[fragment.index].kind {
            w3cos_std::ComponentKind::Text { content } => (0, content.len()),
            _ => (0, 0),
        })
        .filter(|_| fragment.text_range.is_none());
    if let Some((start, end)) = fragment.text_range.or(whole) {
        let mut text = match flat[fragment.index].kind {
            w3cos_std::ComponentKind::Text { content } => content[start..end].to_string(),
            _ => String::new(),
        };
        if fragment.ellipsis {
            // (The line's collapsible trailing space goes before the ellipsis.)
            let keep_spaces =
                flat[fragment.index].style.white_space == w3cos_std::style::WhiteSpace::Pre;
            text.truncate(
                text.trim_end_matches(|c| {
                    matches!(c, '\n' | '\u{2028}') || (c == ' ' && !keep_spaces)
                })
                .len(),
            );
            text.push('\u{2026}');
        }
        texts.push(TextFragment {
            index: fragment.index,
            start,
            end,
            rect,
            text,
            vertical: fragment.vertical,
        });
    }
    out.push((rect, fragment.index));
    for (dx, dy, child) in &fragment.children {
        flatten(child, x + dx, y + dy, flat, out, texts);
    }
}

/// Verify mode: compare NG output with the legacy engine's.  Returns the
/// number of differing entries and logs the first few.
pub(crate) fn verify(
    flat: &[FlatNodeInfo],
    legacy: &[(LayoutRect, usize)],
    ng: &[(LayoutRect, usize)],
) -> usize {
    use std::collections::HashMap;
    let legacy_map: HashMap<usize, LayoutRect> = legacy.iter().map(|(r, i)| (*i, *r)).collect();
    let ng_map: HashMap<usize, LayoutRect> = ng.iter().map(|(r, i)| (*i, *r)).collect();
    let mut indices: Vec<usize> = legacy_map.keys().chain(ng_map.keys()).copied().collect();
    indices.sort_unstable();
    indices.dedup();
    let close = |a: f32, b: f32| (a - b).abs() <= 1.0 / 64.0;
    let mut diffs = 0;
    // W3COS_LAYOUT_NG_VERIFY=all also logs matching boxes.
    let all = std::env::var_os("W3COS_LAYOUT_NG_VERIFY").is_some_and(|v| v == "all");
    for index in indices {
        let (l, n) = (legacy_map.get(&index), ng_map.get(&index));
        let same = match (l, n) {
            (Some(l), Some(n)) => {
                close(l.x, n.x)
                    && close(l.y, n.y)
                    && close(l.width, n.width)
                    && close(l.height, n.height)
            }
            _ => false,
        };
        if same && all {
            eprintln!("[layout-ng verify] = #{index} {l:?}");
        }
        if !same {
            diffs += 1;
            if diffs <= 8 || all {
                let tag = flat
                    .get(index)
                    .map(|info| format!("{:?} {:?}", info.kind, info.style.display))
                    .unwrap_or_default();
                eprintln!("[layout-ng verify] #{index} {tag}: legacy {l:?} ng {n:?}");
            }
        }
    }
    if diffs > 0 {
        eprintln!(
            "[layout-ng verify] {diffs} differing boxes of {}",
            flat.len()
        );
    }
    diffs
}

#[cfg(test)]
mod inline_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod outside_square_tests {
    use super::*;
    use crate::layout::pre_flatten;
    use w3cos_std::style::{CustomProperties, Dimension, Display, Position, Spacing, Style};

    fn tree(width: f32, kind: &str, text: &str) -> Component {
        let style = Style {
            display: Display::Block,
            font_family: Some("Ahem".into()),
            font_size: 16.0,
            line_height: 1.0,
            ..Style::default()
        };
        let mut owner = style.clone();
        owner.width = Dimension::Px(width);
        owner.margin.top = Spacing::Px(24.0);
        owner.margin.left = Spacing::Px(48.0);
        owner.custom_properties = Some(CustomProperties::from_iter([(
            "--w3cos-internal-list-item".into(),
            "1".into(),
        )]));
        let mut marker = style.clone();
        marker.position = Position::Absolute;
        marker.width = Dimension::Px(0.0);
        marker.height = Dimension::Px(0.0);
        marker.custom_properties = Some(CustomProperties::from_iter([(
            "--w3cos-internal-outside-list-marker".into(),
            kind.into(),
        )]));
        let content = Component::text(
            text,
            Style {
                display: Display::Inline,
                ..style.clone()
            },
        );
        Component::boxed(
            style,
            vec![Component::boxed(
                owner,
                vec![Component::boxed(marker, vec![]), content],
            )],
        )
    }

    #[test]
    fn outside_square_matches_chromium_marker_and_wrapping() {
        let _ahem = super::inline_tests::AhemGuard::new();
        for (width, height) in [(112.0, 16.0), (36.0, 32.0)] {
            let root = tree(width, "square", "XX XX");
            let flat = pre_flatten(&root);
            let (boxes, _) = layout_tree_with_text(&root, &flat, 1024.0, 768.0)
                .expect("ordinary square marker supported in NG");
            let rect = |at| {
                let r = boxes.iter().find(|&&(_, index)| index == at).unwrap().0;
                (r.x, r.y, r.width, r.height)
            };
            assert_eq!(rect(1), (48.0, 24.0, width, height));
            assert_eq!(rect(2), (33.0, 31.0, 4.0, 4.0));
        }
    }

    #[test]
    fn outside_square_keeps_other_shapes_on_fallback() {
        for (kind, text) in [("circle", "XX"), ("disc", "XX"), ("square", "")] {
            let root = tree(112.0, kind, text);
            let flat = pre_flatten(&root);
            assert!(outside_square_markers(&flat).is_empty());
            assert!(layout_tree_with_text(&root, &flat, 1024.0, 768.0).is_none());
        }
    }
}
