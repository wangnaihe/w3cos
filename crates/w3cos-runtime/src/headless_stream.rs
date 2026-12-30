//! Opt-in damage-limited CPU raster for content appended to one scroll container.
use super::*;
use w3cos_std::component::ComponentKind;
use w3cos_std::style::{Position, Style};

type Node<'a> = (usize, LayoutRect, &'a ComponentKind, &'a Style);

pub(super) fn mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = MODE_OVERRIDE.with(Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_MD_STREAM_RETAINED_REUSE").as_deref() {
            Ok("0" | "false" | "no") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

/// `W3COS_MD_STREAM_FALLBACK_REUSE` (default off): also reuse the retained
/// raster on frames the base guards reject for reasons that are still
/// pixel-exact to repaint partially (see `try_render` and `unchanged_frame`).
/// `verify` additionally compares every reused frame with a full raster.
pub(super) fn fallback_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = FALLBACK_OVERRIDE.with(Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_MD_STREAM_FALLBACK_REUSE").as_deref() {
            Ok("1" | "true" | "yes") => 1,
            Ok("verify") => 2,
            _ => 0,
        },
    )
}

#[cfg(test)]
thread_local! {
    static FALLBACK_OVERRIDE: Cell<Option<u8>> = const { Cell::new(None) };
}

#[cfg(test)]
thread_local! {
    static MODE_OVERRIDE: Cell<Option<u8>> = const { Cell::new(None) };
    /// Frames painted by the damage-limited path, and verify frames among
    /// them whose pixels differed from a full raster.
    static REUSE_STATS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

#[cfg(test)]
pub(super) fn reuse_stats() -> (u64, u64) {
    REUSE_STATS.with(Cell::get)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct State {
    generation: u64,
    width: u32,
    height: u32,
    scroller: usize,
    host: u32,
    offset: (f32, f32),
    clip: LayoutRect,
    window_scroll: (f32, f32),
    versions: (u64, u64, u64),
    /// Hash of `clip_only_nodes`; overflow clips feed `scroll_info`.
    clip_only: u64,
}

thread_local! {
    static STATE: Cell<Option<State>> = const { Cell::new(None) };
    static SCRATCH: RefCell<Option<tiny_skia::Pixmap>> = const { RefCell::new(None) };
}

pub(super) fn clear() {
    STATE.with(|s| s.set(None));
}

pub(super) fn restore(state: Option<State>) {
    STATE.with(|s| s.set(state));
}

pub(super) fn take() -> Option<State> {
    STATE.with(Cell::take)
}

fn integral(v: f32) -> bool {
    v.is_finite() && v.fract() == 0.0
}

pub(super) fn current_state(
    width: u32,
    height: u32,
    flat: &[layout::FlatNodeInfo<'_>],
    layout_results: &layout::LayoutResults,
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
) -> Option<State> {
    if layout_results.scrollable_nodes.len() != 1 {
        return None;
    }
    let (scroller, _, extent) = layout_results.scrollable_nodes[0];
    let w3cos_std::EventAction::NativeHost { id, .. } = flat.get(scroller)?.on_click else {
        return None;
    };
    let host = u32::try_from(*id).ok()?;
    let (x, y) = crate::dom::get_scroll_offset(host);
    let offset = clamp_scroll_offset_ng(x, y, &extent);
    let mut clip = None;
    for i in (scroller + 1)..flat.len() {
        if layout_results.scroll_ancestor.get(i).copied().flatten() == Some(scroller) {
            clip = scroll_info.get(i).copied().flatten().map(|(_, _, c)| c);
            break;
        }
    }
    let clip = clip?;
    let cascade = crate::dom::with_document(|d| d.cascade_generation());
    let mut clip_only = 0xcbf2_9ce4_8422_2325u64;
    for (index, rect) in &layout_results.clip_only_nodes {
        for bits in [
            *index as u64,
            u64::from(rect.x.to_bits()),
            u64::from(rect.y.to_bits()),
            u64::from(rect.width.to_bits()),
            u64::from(rect.height.to_bits()),
        ] {
            clip_only = (clip_only ^ bits).wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    Some(State {
        generation: crate::incremental_layout::paint_layout_generation(),
        width,
        height,
        scroller,
        host,
        offset,
        clip,
        window_scroll: crate::jsdom::window_scroll_offset(),
        versions: (
            cascade,
            w3cos_dom::stylesheet::generation(),
            crate::font_face::FontRegistry::global().revision(),
        ),
        clip_only,
    })
}

/// Whether `style` paints a background image or gradient. `background:
/// <color>` stores `background-image: none`, which paints nothing.
fn has_background_image(style: &Style) -> bool {
    style.background_image().as_deref().is_some_and(|value| {
        value.split(',').any(|layer| {
            let layer = layer.trim();
            !layer.is_empty() && !layer.eq_ignore_ascii_case("none")
        })
    })
}

/// Whether box `i` of `artifact` has any child.
fn has_children(artifact: &PaintArtifact, i: usize) -> bool {
    artifact
        .nodes
        .iter()
        .skip(i + 1)
        .any(|node| node.parent == Some(i))
}

/// Whether box `i` is `ancestor` or lies in its subtree.
fn in_subtree(artifact: &PaintArtifact, mut i: usize, ancestor: usize) -> bool {
    loop {
        if i == ancestor {
            return true;
        }
        match artifact.nodes.get(i).and_then(|node| node.parent) {
            Some(parent) if parent < i => i = parent,
            _ => return false,
        }
    }
}

/// A journaled box whose kind, parent or container style changed between
/// the retained and the current artifact (the markdown stream replacing its
/// open text block by rendered blocks at a line break). Reusing the retained
/// raster is still exact when the change cannot reach pixels outside the
/// damaged rows:
/// - the old box is a leaf, so no old descendant keeps its index and its
///   old pixels lie inside the old box (damaged through `add_node`);
/// - every box of the new subtree is new (index >= the previous length), so
///   it is in the appended tail, which the journal loop checks and damages.
/// `add_node` still requires both boxes (and every tail box) to be plain,
/// simple and inside the scroll container.
fn confined_replacement(prev: &PaintArtifact, cur: &PaintArtifact, i: usize) -> bool {
    let base_len = prev.nodes.len();
    if prev.nodes.get(i).is_none() || cur.nodes.get(i).is_none() || has_children(prev, i) {
        return false;
    }
    !(i + 1..cur.nodes.len()).any(|j| j < base_len && in_subtree(cur, j, i))
}

/// A frame without a change journal: the paint layout was reused or rebuilt
/// without replaying a splice. When the retained artifact shows the previous
/// layout, the view state and every style generation are unchanged and every
/// paint input of the current artifact equals the retained one, the retained
/// pixmap already holds this frame's pixels.
fn unchanged_frame(
    previous: State,
    state: State,
    artifact: &PaintArtifact,
) -> std::result::Result<(), &'static str> {
    if previous.generation + 1 != state.generation {
        return Err("nonconsecutive frame");
    }
    if previous.width != state.width
        || previous.height != state.height
        || previous.scroller != state.scroller
        || previous.host != state.host
        || previous.clip != state.clip
        || previous.window_scroll != state.window_scroll
        || previous.offset != state.offset
        || previous.versions != state.versions
        || previous.clip_only != state.clip_only
    {
        return Err("viewport, scroller or global style changed");
    }
    RETAINED_PAINT.with(|slot| {
        let slot = slot.borrow();
        let retained = slot.as_ref().ok_or("no retained artifact")?;
        let prev = &retained.artifact;
        if retained.layout_generation != previous.generation {
            return Err("retained artifact mismatch");
        }
        if prev.nodes.len() != artifact.nodes.len()
            || prev.rect_by_index != artifact.rect_by_index
            || prev.canvas_background != artifact.canvas_background
            || prev.canvas_background_style != artifact.canvas_background_style
            || prev.canvas_background_source != artifact.canvas_background_source
            || prev.canvas_background_positioning_rect != artifact.canvas_background_positioning_rect
            || prev.body_index != artifact.body_index
            || prev.viewport_scroll != artifact.viewport_scroll
            // Nested scroll offsets move descendants without changing their
            // layout rects; the artifact records them for paint culling.
            || prev.cull_scroller_y != artifact.cull_scroller_y
            || prev.cull_shift_y != artifact.cull_shift_y
            || prev.vertical_text != artifact.vertical_text
        {
            return Err("artifact changed without journal");
        }
        if !(0..artifact.nodes.len()).all(|i| same_node(prev, artifact, i)) {
            return Err("artifact changed without journal");
        }
        Ok(())
    })
}

fn simple(style: &Style) -> bool {
    style.transform().is_identity()
        && style.filter().is_none()
        && style.backdrop_blur().is_none()
        && !style.has_box_shadow()
        && style.text_shadows().is_empty()
        && style.outline_width() <= 0.0
}

fn plain(kind: &ComponentKind) -> bool {
    matches!(
        kind,
        ComponentKind::Root
            | ComponentKind::Column
            | ComponentKind::Row
            | ComponentKind::Box
            | ComponentKind::Text { .. }
    )
}

fn padding(style: &Style) -> f32 {
    style.font_size.max(16.0) * 2.0 + 16.0 + style.border_width().max(0.0)
}

/// Tight ink padding for a `simple(style)` non-text box (no shadow, outline,
/// filter, or transform): only borders and 2 px of subpixel antialiasing.
fn box_padding(style: &Style) -> f32 {
    let bw = style
        .border_width()
        .max(0.0)
        .max(style.border_top_width().unwrap_or(0.0))
        .max(style.border_bottom_width().unwrap_or(0.0));
    bw + 2.0
}

fn merge_bands(bands: &mut Vec<(usize, usize)>) {
    bands.retain(|&(a, b)| a < b);
    if bands.len() <= 1 {
        return;
    }
    bands.sort_unstable();
    let mut write = 0usize;
    for read in 1..bands.len() {
        let (a, b) = bands[read];
        if a <= bands[write].1 + 2 {
            bands[write].1 = bands[write].1.max(b);
        } else {
            write += 1;
            bands[write] = (a, b);
        }
    }
    bands.truncate(write + 1);
}

fn add_band(band: &mut Option<(f32, f32)>, top: f32, bottom: f32, height: u32) {
    let top = top.floor().clamp(0.0, height as f32);
    let bottom = bottom.ceil().clamp(0.0, height as f32);
    if top >= bottom {
        return;
    }
    *band = Some(match *band {
        Some((a, b)) => (a.min(top), b.max(bottom)),
        None => (top, bottom),
    });
}

#[allow(clippy::too_many_arguments)]
fn add_node(
    band: &mut Option<(f32, f32)>,
    artifact: &PaintArtifact,
    index: usize,
    state: &State,
    layout_results: &layout::LayoutResults,
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    current: bool,
) -> Option<()> {
    let Some(node) = artifact.nodes.get(index) else {
        return Some(());
    };
    let style = node.style.as_style();
    if !plain(&node.kind) || !simple(style) {
        return None;
    }
    let Some(Some(rect)) = artifact.rect_by_index.get(index).copied() else {
        return Some(());
    };
    // Only changes confined to the scrolling container are handled here.
    let ancestor = if current {
        layout_results.scroll_ancestor.get(index).copied().flatten()
    } else {
        // Previous removed nodes: check through the saved parent chain below.
        None
    };
    let mut at = if current { None } else { Some(index) };
    let mut inside = ancestor == Some(state.scroller);
    if !current {
        while let Some(i) = at {
            if i == state.scroller {
                inside = true;
                break;
            }
            at = artifact.nodes.get(i).and_then(|n| n.parent);
        }
    }
    if !inside {
        return None;
    }
    if current {
        let Some(Some((sx, sy, clip))) = scroll_info.get(index).copied() else {
            return None;
        };
        if sx != state.offset.0 || sy != state.offset.1 {
            return None;
        }
        let _ = clip;
    }
    let pad = padding(style);
    let clip = state.clip;
    let top = rect.y - state.offset.1 - pad;
    let bottom = rect.y - state.offset.1 + rect.height + pad;
    add_band(
        band,
        top.max(clip.y.floor()),
        bottom.min(clip.y + clip.height),
        state.height,
    );
    for (piece, _) in artifact.text_fragments_of(index) {
        add_band(
            band,
            (piece.y - state.offset.1 - pad).max(clip.y.floor()),
            (piece.y - state.offset.1 + piece.height + pad).min(clip.y + clip.height),
            state.height,
        );
    }
    Some(())
}

fn same_node(prev: &PaintArtifact, cur: &PaintArtifact, i: usize) -> bool {
    let (Some(a), Some(b)) = (prev.nodes.get(i), cur.nodes.get(i)) else {
        return false;
    };
    prev.rect_by_index.get(i) == cur.rect_by_index.get(i)
        && a.parent == b.parent
        && (a.style.ptr_eq(&b.style) || a.style.as_style() == b.style.as_style())
        && a.kind == b.kind
        && a.source_run == b.source_run
        && a.sticky_counter_signal == b.sticky_counter_signal
        && prev.text_fragments_of(i) == cur.text_fragments_of(i)
}

fn intersects(a: LayoutRect, b: LayoutRect) -> bool {
    a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height
}

#[allow(clippy::too_many_arguments)]
fn try_render(
    previous: State,
    state: State,
    nodes: &[Node<'_>],
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    artifact: &PaintArtifact,
    layout_results: &layout::LayoutResults,
    changes: Option<&crate::incremental_layout::PaintChanges>,
    fallback_reuse: bool,
) -> std::result::Result<(usize, usize), &'static str> {
    let changes = changes.ok_or("no change journal")?;
    let c = state.clip;
    if previous.generation + 1 != state.generation
        || changes.generation != state.generation
        || changes.len != artifact.nodes.len()
    {
        return Err("nonconsecutive change journal");
    }
    // versions = (cascade, stylesheet, font registry). The cascade counter
    // also advances on every structural edit (note_structure_change), so a
    // streamed token always bumps it; style changes still surface as changed
    // nodes in the journal, which are compared below.
    if previous.width != state.width
        || previous.height != state.height
        || previous.scroller != state.scroller
        || previous.host != state.host
        || previous.clip != c
        || previous.window_scroll != state.window_scroll
        || previous.versions.1 != state.versions.1
        || previous.versions.2 != state.versions.2
        || previous.offset.0 != state.offset.0
    {
        return Err("viewport, scroller or global style changed");
    }
    if !(changes.segments.is_empty() || changes.segments.as_slice() == [(0, 0)])
        || previous.clip_only != state.clip_only
    {
        return Err("index shift or clip-only nodes changed");
    }
    let delta = state.offset.1 - previous.offset.1;
    if !integral(delta) {
        return Err("fractional scroll");
    }

    let mut band: Option<(f32, f32)> = None;
    RETAINED_PAINT.with(|slot| {
        let slot = slot.borrow();
        let retained = slot.as_ref().ok_or("no retained artifact")?;
        let prev = &retained.artifact;
        if retained.layout_generation != previous.generation
            || prev.nodes.len() != changes.base_len
            || prev.canvas_background != artifact.canvas_background
            || prev.body_index != artifact.body_index
        {
            return Err("retained artifact mismatch");
        }
        let count: usize = changes
            .changed
            .iter()
            .chain(&changes.moved)
            .map(|&(a, b)| b.saturating_sub(a) as usize)
            .sum();
        if count > 1024 {
            return Err("large change journal");
        }
        let mut indices: Vec<usize> = changes
            .changed
            .iter()
            .chain(&changes.moved)
            .flat_map(|&(a, b)| a as usize..b as usize)
            .collect();
        let common = prev.nodes.len().min(artifact.nodes.len());
        let end = prev.nodes.len().max(artifact.nodes.len());
        if end - common > 1024 {
            return Err("large inserted or removed tail");
        }
        indices.extend(common..end);
        indices.sort_unstable();
        indices.dedup();
        for i in indices {
            if same_node(prev, artifact, i) {
                continue;
            }
            if let (Some(a), Some(b)) = (prev.nodes.get(i), artifact.nodes.get(i)) {
                let same_style =
                    a.style.ptr_eq(&b.style) || a.style.as_style() == b.style.as_style();
                if a.parent != b.parent
                    || (!same_style && !matches!(b.kind, ComponentKind::Text { .. }))
                {
                    if !(fallback_reuse && confined_replacement(prev, artifact, i)) {
                        return Err("container style or parent changed");
                    }
                }
            }
            // Root, html/body and the scroller itself are often journaled as
            // the splice path. They only need to be unchanged, as above.
            add_node(
                &mut band,
                prev,
                i,
                &state,
                layout_results,
                scroll_info,
                false,
            )
            .ok_or("unsupported previous node")?;
            add_node(
                &mut band,
                artifact,
                i,
                &state,
                layout_results,
                scroll_info,
                true,
            )
            .ok_or("unsupported current node")?;
        }
        Ok(())
    })?;

    if delta != 0.0 {
        if !integral(c.x)
            || !integral(c.y)
            || !integral(c.width)
            || !integral(c.height)
            || c.x < 0.0
            || c.y < 0.0
            || c.x + c.width > state.width as f32
            || c.y + c.height > state.height as f32
            || delta.abs() >= c.height
        {
            return Err("scrollport cannot be shifted");
        }
        if delta > 0.0 {
            add_band(
                &mut band,
                c.y + c.height - delta,
                c.y + c.height,
                state.height,
            );
        } else {
            add_band(&mut band, c.y, c.y - delta, state.height);
        }
    }

    let band_rows = |band: Option<(f32, f32)>| {
        band.map(|(a, b)| (a as usize, b as usize))
            .unwrap_or((0, 0))
    };
    let (top, bottom) = band_rows(band);
    if bottom - top > (state.height as usize) * 3 / 4 {
        return Err("damage covers most of the frame");
    }

    // Cull nodes that cannot touch the damaged rows. Also reject effects that
    // read neighbouring pixels and, when shifting, overlays over the scroller.
    let mut selected = Vec::new();
    let mut after_scroller = false;
    // Disjoint row bands for scrolled boxes painted without a scroll offset
    // (outside list markers) and downward-scroll top-edge glyphs.
    let mut extra_bands: Vec<(usize, usize)> = Vec::new();
    let check_top_edge = fallback_reuse && delta > 0.0 && c.y <= 0.0;
    let mut edge_bottom: Option<f32> = None;
    let scroller_opaque = artifact
        .nodes
        .get(state.scroller)
        .is_some_and(|n| n.style.as_style().background.a == 255);
    for &node in nodes {
        let (idx, rect, kind, style) = node;
        if !plain(kind) {
            return Err("dynamic or replaced paint content");
        }
        let mut visual = rect;
        let mut clip = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: state.width as f32,
            height: state.height as f32,
        };
        if let Some(Some((sx, sy, c))) = scroll_info.get(idx).copied() {
            visual.x -= sx;
            visual.y -= sy;
            clip = c;
        }
        let pad = padding(style);
        let mut expanded = LayoutRect {
            x: visual.x - pad,
            y: visual.y - pad,
            width: visual.width + 2.0 * pad,
            height: visual.height + 2.0 * pad,
        };
        for (piece, _) in artifact.text_fragments_of(idx) {
            let y0 = expanded.y.min(visual.y + (piece.y - rect.y) - pad);
            let y1 = (expanded.y + expanded.height)
                .max(visual.y + (piece.y - rect.y) + piece.height + pad);
            expanded.y = y0;
            expanded.height = y1 - y0;
        }
        let y0 = expanded.y.max(clip.y);
        let y1 = (expanded.y + expanded.height).min(clip.y + clip.height);
        let on_screen = y0 < y1 && y1 > 0.0 && y0 < state.height as f32;

        if idx == state.scroller {
            after_scroller = true;
        }
        if on_screen && !simple(style) {
            return Err("visible paint effect");
        }
        let mut stays = false;
        if delta != 0.0 && idx != state.scroller {
            let mut inside =
                layout_results.scroll_ancestor.get(idx).copied().flatten() == Some(state.scroller);
            // Content of a nested scroll container (a code block with
            // `overflow: auto`) names the nested container as its scroll
            // ancestor. It still scrolls with the stream scroller when it
            // lies in the scroller's subtree and its scroll offset is the
            // scroller's (the nested container is not scrolled), so shifting
            // the retained raster moves it exactly like direct content.
            inside |= fallback_reuse
                && !inside
                && idx > state.scroller
                && in_subtree(artifact, idx, state.scroller)
                && scroll_info
                    .get(idx)
                    .copied()
                    .flatten()
                    .is_some_and(|(sx, sy, _)| (sx, sy) == state.offset);
            // A box in the scroller's subtree that is painted without any
            // scroll offset (outside list markers) keeps its place on screen
            // while the shift moves its retained pixels. It is not an overlay
            // as long as it did not change; its rows are repainted below.
            if fallback_reuse
                && !inside
                && after_scroller
                && idx > state.scroller
                && scroll_info.get(idx).copied().flatten().is_none()
                && in_subtree(artifact, idx, state.scroller)
            {
                let unchanged = RETAINED_PAINT.with(|slot| {
                    slot.borrow()
                        .as_ref()
                        .is_some_and(|retained| same_node(&retained.artifact, artifact, idx))
                });
                if !unchanged {
                    return Err("unscrolled box in scroller changed");
                }
                stays = true;
                inside = true;
            }
            // Sticky, fixed and translucent scrolled content does not move
            // with the scrolled pixels (or blends with a background that does
            // not), so shifting the retained raster would move it wrongly.
            // Check it even when the box is off screen now: it may have been
            // visible in the retained frame and left pixels inside the
            // scrollport that the shift would carry along.
            if inside
                && (matches!(style.position, Position::Fixed | Position::Sticky)
                    || style.opacity < 0.999)
            {
                return Err("fixed, sticky or translucent scrolled content");
            }
            if !inside && on_screen && intersects(expanded, c) {
                if after_scroller {
                    // A transparent empty box paints nothing.
                    let invisible = !matches!(kind, ComponentKind::Text { .. })
                        && style.background.a == 0
                        && style.border_width() <= 0.0
                        && style.border_top_width().unwrap_or(0.0) <= 0.0
                        && style.border_right_width().unwrap_or(0.0) <= 0.0
                        && style.border_bottom_width().unwrap_or(0.0) <= 0.0
                        && style.border_left_width().unwrap_or(0.0) <= 0.0
                        && style.background_image().is_none();
                    if !invisible {
                        return Err("overlay over scrolled content");
                    }
                } else if !scroller_opaque
                    && (matches!(kind, ComponentKind::Text { .. })
                        || if fallback_reuse {
                            has_background_image(style)
                        } else {
                            style.background_image().is_some()
                        }
                        || style.border_radius() > 0.0
                        || style.border_width() > 0.0
                        || style.border_top_width().unwrap_or(0.0) > 0.0
                        || style.border_right_width().unwrap_or(0.0) > 0.0
                        || style.border_bottom_width().unwrap_or(0.0) > 0.0
                        || style.border_left_width().unwrap_or(0.0) > 0.0
                        || (style.background.a > 0
                            && !(visual.x <= c.x
                                && visual.y <= c.y
                                && visual.x + visual.width >= c.x + c.width
                                && visual.y + visual.height >= c.y + c.height)))
                {
                    return Err("nonuniform background behind scroller");
                }
            }
        }
        if stays {
            // Only boxes the scrollport shows (before or after the shift)
            // leave or receive moved pixels. Non-text simple boxes have no
            // shadow/outline/filter/transform, so their ink stays within
            // borders + 2 px AA.
            let stays_pad = if matches!(kind, ComponentKind::Text { .. }) {
                pad
            } else {
                box_padding(style)
            };
            let by0 = visual.y - stays_pad;
            let by1 = visual.y + visual.height + stays_pad;
            let inside_port = |a: f32, b: f32| b > c.y && a < c.y + c.height;
            if inside_port(by0, by1) || inside_port(by0 - delta, by1 - delta) {
                let lo = by0
                    .min(by0 - delta)
                    .max(c.y.floor())
                    .floor()
                    .clamp(0.0, state.height as f32) as usize;
                let hi = by1
                    .max(by1 - delta)
                    .min(c.y + c.height)
                    .ceil()
                    .clamp(0.0, state.height as f32) as usize;
                if lo < hi {
                    extra_bands.push((lo, hi));
                }
            }
        }
        // Glyph origins are rounded half away from zero. When a downward scroll
        // carries a glyph origin from a non-negative half-pixel position to a
        // negative one, the full raster places that glyph one pixel higher than
        // the shifted retained pixels. Only origins that cross the pixmap top
        // (y = 0) can change this way.
        if check_top_edge
            && matches!(kind, ComponentKind::Text { .. })
            && y0 < y1
            && expanded.y < 0.0
            && (expanded.y + expanded.height) > 0.0
            && y1 > 0.0
        {
            // Keep tight bottom bound: actual glyph box + 4 px AA instead of
            // 48 px of font padding below the line.
            let mut tight_y1 = visual.y + visual.height + 4.0;
            for (piece, _) in artifact.text_fragments_of(idx) {
                tight_y1 = tight_y1.max(visual.y + (piece.y - rect.y) + piece.height + 4.0);
            }
            let tight_y1 = tight_y1.min(clip.y + clip.height);
            if tight_y1 > 0.0 {
                edge_bottom = Some(edge_bottom.map_or(tight_y1, |b: f32| b.max(tight_y1)));
            }
        }
        if top < bottom && y0 < bottom as f32 && y1 > top as f32 && on_screen {
            selected.push(node);
        }
    }
    if let Some(bottom_edge) = edge_bottom {
        let hi = bottom_edge
            .min(c.y + c.height)
            .ceil()
            .clamp(0.0, state.height as f32) as usize;
        if hi > 0 {
            extra_bands.push((0, hi));
        }
    }
    let (top, bottom) = band_rows(band);
    let mut all_bands: Vec<(usize, usize)> = Vec::new();
    let mut per_band_nodes: Vec<Vec<Node<'_>>> = Vec::new();
    if !extra_bands.is_empty() {
        if top < bottom {
            extra_bands.push((top, bottom));
        }
        merge_bands(&mut extra_bands);
        all_bands = extra_bands;
        let total_rows: usize = all_bands.iter().map(|&(a, b)| b - a).sum();
        if total_rows > (state.height as usize) * 3 / 4 {
            return Err("damage covers most of the frame");
        }
        per_band_nodes.resize_with(all_bands.len(), Vec::new);
        let min_top = all_bands.first().map_or(0, |&(a, _)| a) as f32;
        let max_bottom = all_bands.last().map_or(0, |&(_, b)| b) as f32;
        for &node in nodes {
            let (idx, rect, _, style) = node;
            let mut visual = rect;
            let mut clip = LayoutRect {
                x: 0.0,
                y: 0.0,
                width: state.width as f32,
                height: state.height as f32,
            };
            if let Some(Some((sx, sy, clip_rect))) = scroll_info.get(idx).copied() {
                visual.x -= sx;
                visual.y -= sy;
                clip = clip_rect;
            }
            let pad = padding(style);
            let mut ey0 = visual.y - pad;
            let mut ey1 = visual.y + visual.height + pad;
            for (piece, _) in artifact.text_fragments_of(idx) {
                ey0 = ey0.min(visual.y + (piece.y - rect.y) - pad);
                ey1 = ey1.max(visual.y + (piece.y - rect.y) + piece.height + pad);
            }
            let ny0 = ey0.max(clip.y);
            let ny1 = ey1.min(clip.y + clip.height);
            if !(ny0 < ny1 && ny1 > min_top && ny0 < max_bottom) {
                continue;
            }
            for (bi, &(a, b)) in all_bands.iter().enumerate() {
                if ny0 < b as f32 && ny1 > a as f32 {
                    per_band_nodes[bi].push(node);
                }
            }
        }
    } else if top < bottom {
        all_bands.push((top, bottom));
    }
    if delta != 0.0 {
        let Some(scroller) = artifact.nodes.get(state.scroller) else {
            return Err("missing scroller");
        };
        let s = scroller.style.as_style();
        if !simple(s)
            || s.border_width() > 0.0
            || s.border_radius() > 0.0
            || s.background_image().is_some()
            || s.opacity < 0.999
        {
            return Err("decorated scroller");
        }
    }

    CPU_PIXMAP.with(|slot| {
        let mut slot = slot.borrow_mut();
        let pixmap = slot.as_mut().ok_or("no previous pixmap")?;
        if pixmap.width() != state.width || pixmap.height() != state.height {
            return Err("pixmap size changed");
        }
        SCRATCH.with(|scratch| {
            let mut scratch = scratch.borrow_mut();
            if !all_bands.is_empty()
                && !scratch
                    .as_ref()
                    .is_some_and(|p| p.width() == state.width && p.height() == state.height)
            {
                *scratch = Some(
                    tiny_skia::Pixmap::new(state.width, state.height)
                        .ok_or("scratch allocation")?,
                );
            }
            if fallback_reuse {
                let mut band_slices: Vec<((usize, usize), &[Node<'_>])> =
                    Vec::with_capacity(all_bands.len());
                if per_band_nodes.is_empty() {
                    if let Some(&rows) = all_bands.first() {
                        band_slices.push((rows, &selected));
                    }
                } else {
                    for (&rows, bnodes) in all_bands.iter().zip(per_band_nodes.iter()) {
                        band_slices.push((rows, bnodes.as_slice()));
                    }
                }
                crate::render_cpu::render_stream_damage_bands(
                    pixmap,
                    scratch.as_mut(),
                    &band_slices,
                    layout::layout_font(),
                    scroll_info,
                    (delta != 0.0).then_some((c, delta)),
                );
            } else {
                crate::render_cpu::render_stream_damage(
                    pixmap,
                    scratch.as_mut(),
                    &selected,
                    layout::layout_font(),
                    scroll_info,
                    (top, bottom),
                    (delta != 0.0).then_some((c, delta)),
                );
            }
            Ok::<(), &'static str>(())
        })?;
        LAST_FRAME_CHECKSUM.with(|cell| cell.set(frame_byte_checksum(pixmap.data())));
        LAST_FRAME_CHECKSUM_FRESH.with(|cell| cell.set(true));
        Ok((top, bottom))
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render(
    width: u32,
    height: u32,
    force_cpu: bool,
    flat: &[layout::FlatNodeInfo<'_>],
    layout_results: &layout::LayoutResults,
    nodes: &[Node<'_>],
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    artifact: &PaintArtifact,
    changes: Option<&crate::incremental_layout::PaintChanges>,
) -> Result<Vec<u8>> {
    let previous = take();
    // Headless checksum frames call render_document_rgba (force_cpu=false);
    // without Skia they still rasterize with the CPU pixmap.
    let cpu_raster = force_cpu || cfg!(not(feature = "skia"));
    let state = if cpu_raster {
        current_state(width, height, flat, layout_results, scroll_info)
    } else {
        None
    };
    let fallback = fallback_mode();
    let verify = mode() == 2 || fallback == 2;
    if let (Some(previous), Some(state)) = (previous, state) {
        let mut attempt = try_render(
            previous,
            state,
            nodes,
            scroll_info,
            artifact,
            layout_results,
            changes,
            fallback != 0,
        );
        if fallback != 0 && changes.is_none() && matches!(attempt, Err("no change journal")) {
            attempt = unchanged_frame(previous, state, artifact).map(|()| (0, 0));
        }
        match attempt {
            Ok((top, bottom)) => {
                #[cfg(test)]
                REUSE_STATS.with(|stats| {
                    let (hits, mismatches) = stats.get();
                    stats.set((hits + 1, mismatches));
                });
                if verify {
                    let partial = CPU_PIXMAP
                        .with(|p| p.borrow().as_ref().expect("cpu pixmap").data().to_vec());
                    let full = rasterize_prepared_frame(
                        width,
                        height,
                        nodes,
                        scroll_info,
                        artifact,
                        force_cpu,
                    )?;
                    let differing = CPU_PIXMAP.with(|p| {
                        let p = p.borrow();
                        let full = p.as_ref().expect("cpu pixmap").data();
                        partial
                            .chunks_exact(4)
                            .zip(full.chunks_exact(4))
                            .filter(|(a, b)| a != b)
                            .count()
                    });
                    w3cos_dom::verify_hit!("W3COS_MD_STREAM_RETAINED_REUSE");
                    if differing != 0 {
                        #[cfg(test)]
                        REUSE_STATS.with(|stats| {
                            let (hits, mismatches) = stats.get();
                            stats.set((hits, mismatches + 1));
                        });
                        eprintln!(
                            "[md-stream-reuse-verify] mismatch: partial raster differs from full render ({differing} pixels)"
                        );
                    }
                    eprintln!(
                        "[md-stream-reuse] hit rows={top}..{bottom} scroll={} differing_pixels={differing}",
                        state.offset.1 - previous.offset.1
                    );
                    restore(Some(state));
                    return Ok(full);
                }
                restore(Some(state));
                if CHECKSUM_ONLY.with(Cell::get) {
                    return Ok(Vec::new());
                }
                return CPU_PIXMAP
                    .with(|p| Ok(p.borrow().as_ref().expect("cpu pixmap").data().to_vec()));
            }
            Err(reason) => {
                if verify {
                    eprintln!("[md-stream-reuse] full reason={reason}");
                }
            }
        }
    } else if verify {
        eprintln!("[md-stream-reuse] full reason=no previous eligible frame");
    }
    let full = rasterize_prepared_frame(width, height, nodes, scroll_info, artifact, force_cpu)?;
    restore(state);
    Ok(full)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OverrideReset;
    impl Drop for OverrideReset {
        fn drop(&mut self) {
            MODE_OVERRIDE.with(|value| value.set(None));
            FALLBACK_OVERRIDE.with(|value| value.set(None));
            crate::incremental_layout::force_paint_splice(None);
            crate::paint_artifact::ARTIFACT_SPLICE_OVERRIDE.with(|value| value.set(None));
            crate::paint_artifact::PAINT_TOUCHED_OVERRIDE.with(|value| value.set(None));
            crate::incremental_layout::WARM_REBUILD_OVERRIDE.with(|value| value.set(None));
            crate::headless::OFFSCREEN_PAINT_SKIP_OVERRIDE.with(|value| value.set(None));
        }
    }

    fn reset() {
        w3cos_dom::stylesheet::clear_rules();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::incremental_layout::invalidate();
        crate::headless::invalidate_retained_frame();
        clear();
        crate::incremental_layout::force_paint_splice(Some(true));
        crate::paint_artifact::ARTIFACT_SPLICE_OVERRIDE.with(|value| value.set(Some(true)));
        crate::paint_artifact::PAINT_TOUCHED_OVERRIDE.with(|value| value.set(Some(1)));
        crate::incremental_layout::WARM_REBUILD_OVERRIDE.with(|value| value.set(Some(true)));
        // Off-screen appends would otherwise skip the raster entirely.
        crate::headless::OFFSCREEN_PAINT_SKIP_OVERRIDE.with(|value| value.set(Some(0)));
        crate::jsdom::set_viewport(320.0, 240.0);
    }

    fn row(text: &str, background: &str) -> u32 {
        let row = crate::dom::create_element("div");
        crate::dom::set_style_property(row, "height", "20px");
        crate::dom::set_style_property(row, "background", background);
        crate::dom::append_child(row, crate::dom::create_text_node(text));
        row
    }

    /// A 300x200 scroller with 40 rows, optionally with a sticky header row.
    fn build(sticky: bool, translucent: bool) -> u32 {
        reset();
        let body = crate::dom::body_id();
        crate::dom::set_style_property(body, "margin", "0");
        let scroller = crate::dom::create_element("div");
        crate::dom::set_style_property(scroller, "width", "300px");
        crate::dom::set_style_property(scroller, "height", "200px");
        crate::dom::set_style_property(scroller, "overflow", "auto");
        crate::dom::set_style_property(scroller, "background", "#ffffff");
        // A closed bottom edge lets an appended row splice as a tail.
        crate::dom::set_style_property(scroller, "padding-bottom", "2px");
        for index in 0..40 {
            let item = row(
                &format!("row {index}"),
                if index % 2 == 0 { "#eef3ff" } else { "#d0dcff" },
            );
            if sticky && index == 0 {
                crate::dom::set_style_property(item, "position", "sticky");
                crate::dom::set_style_property(item, "top", "0");
                crate::dom::set_style_property(item, "background", "#ffcc00");
            }
            if translucent && index == 3 {
                crate::dom::set_style_property(item, "opacity", "0.5");
            }
            crate::dom::append_child(scroller, item);
        }
        crate::dom::append_child(body, scroller);
        scroller
    }

    fn frame() -> Vec<u8> {
        crate::headless::render_document_rgba_cpu(320, 240)
            .expect("cpu frame")
            .rgba
    }

    /// Render the same edit sequence with the reuse mode forced, returning
    /// the frames and the reuse hits recorded during the sequence.
    fn sequence(
        mode: u8,
        sticky: bool,
        translucent: bool,
        scroll_first: bool,
        edits: &[Edit],
    ) -> (Vec<Vec<u8>>, u64) {
        MODE_OVERRIDE.with(|value| value.set(Some(mode)));
        let scroller = build(sticky, translucent);
        if scroll_first {
            crate::dom::set_scroll_offset(scroller, None, Some(100000.0));
        }
        let mut frames = vec![frame()];
        REUSE_STATS.with(|stats| stats.set((0, 0)));
        for edit in edits {
            match *edit {
                Edit::AppendText(k) => {
                    let children = crate::dom::children(scroller);
                    let last = *children.last().expect("row");
                    let text = crate::dom::children(last)[0];
                    let old = crate::dom::get_text_content(text).unwrap_or_default();
                    crate::dom::set_text_content(text, &format!("{old} token{k}"));
                }
                Edit::Append(n) => {
                    for k in 0..n {
                        crate::dom::append_child(
                            scroller,
                            row(&format!("appended {k}"), "#ffe0e0"),
                        );
                    }
                }
                Edit::ScrollBottom => {
                    crate::dom::set_scroll_offset(scroller, None, Some(100000.0));
                }
                Edit::Scroll(y) => {
                    crate::dom::set_scroll_offset(scroller, None, Some(y));
                }
                Edit::Restyle => {
                    let style = crate::dom::create_element("style");
                    crate::dom::append_child(
                        style,
                        crate::dom::create_text_node("#nope{} div{color:#aa0000}"),
                    );
                    crate::dom::append_child(crate::dom::body_id(), style);
                }
                Edit::Resize => {}
                Edit::RemoveLast => {
                    let children = crate::dom::children(scroller);
                    if let Some(&last) = children.last() {
                        crate::dom::remove_child(scroller, last);
                    }
                }
            }
            let before = crate::incremental_layout::paint_splice_stats();
            if matches!(edit, Edit::Resize) {
                frames.push(
                    crate::headless::render_document_rgba_cpu(300, 220)
                        .expect("resized frame")
                        .rgba,
                );
            } else {
                frames.push(frame());
            }
            let after = crate::incremental_layout::paint_splice_stats();
        }
        let (hits, mism) = reuse_stats();
        (frames, hits)
    }

    #[derive(Clone, Copy)]
    enum Edit {
        Append(usize),
        ScrollBottom,
        Scroll(f32),
        Restyle,
        Resize,
        RemoveLast,
        AppendText(usize),
    }

    fn compare(
        name: &str,
        sticky: bool,
        translucent: bool,
        edits: &[Edit],
        scroll_first: bool,
    ) -> u64 {
        let _reset = OverrideReset;
        let (off, _) = sequence(0, sticky, translucent, scroll_first, edits);
        let (on, hits) = sequence(1, sticky, translucent, scroll_first, edits);
        let (verify, _) = sequence(2, sticky, translucent, scroll_first, edits);
        assert_eq!(off.len(), on.len());
        for (i, ((a, b), c)) in off.iter().zip(&on).zip(&verify).enumerate() {
            assert!(a == b, "{name}: frame {i} differs with reuse on");
            assert!(a == c, "{name}: frame {i} differs in verify mode");
        }
        hits
    }

    #[test]
    fn md_stream_reuse_append_matches_full_raster() {
        let hits = compare(
            "append",
            false,
            false,
            &[
                Edit::AppendText(1),
                Edit::AppendText(2),
                Edit::Append(1),
                Edit::AppendText(3),
                Edit::Append(2),
                Edit::Append(1),
                Edit::RemoveLast,
                Edit::Append(1),
            ],
            false,
        );
        let visible_hits = compare(
            "append-visible",
            false,
            false,
            &[
                Edit::AppendText(1),
                Edit::AppendText(2),
                Edit::Append(1),
                Edit::AppendText(3),
                Edit::ScrollBottom,
                Edit::AppendText(4),
                Edit::Append(1),
                Edit::ScrollBottom,
            ],
            true,
        );
        assert!(
            visible_hits > 0,
            "visible append sequence must exercise retained reuse"
        );
        assert!(hits > 0, "append sequence must exercise retained reuse");
    }

    #[test]
    fn md_stream_reuse_scroll_to_bottom_matches_full_raster() {
        let hits = compare(
            "scroll",
            false,
            false,
            &[
                Edit::Append(1),
                Edit::ScrollBottom,
                Edit::Append(3),
                Edit::ScrollBottom,
                Edit::Scroll(40.0),
                Edit::Append(1),
                Edit::Scroll(0.0),
            ],
            false,
        );
        let _ = hits;
    }

    #[test]
    fn md_stream_reuse_stylesheet_and_resize_match_full_raster() {
        compare(
            "stylesheet",
            false,
            false,
            &[
                Edit::Append(1),
                Edit::Append(1),
                Edit::Restyle,
                Edit::Append(1),
                Edit::Resize,
                Edit::Append(1),
            ],
            true,
        );
    }

    #[test]
    fn md_stream_reuse_sticky_and_translucent_scroll_match_full_raster() {
        compare(
            "sticky",
            true,
            false,
            &[
                Edit::Scroll(30.0),
                Edit::Append(1),
                Edit::Scroll(90.0),
                Edit::ScrollBottom,
                Edit::Append(2),
                Edit::ScrollBottom,
            ],
            true,
        );
        compare(
            "translucent",
            false,
            true,
            &[
                Edit::Scroll(30.0),
                Edit::Append(1),
                Edit::Scroll(90.0),
                Edit::ScrollBottom,
                Edit::Append(2),
            ],
            true,
        );
    }

    /// Render `edits` with retained reuse on and the fallback path forced to
    /// `fallback`, returning frames, hits and verify mismatches.
    fn fallback_sequence(
        fallback: u8,
        setup: fn() -> u32,
        edits: &[Edit],
    ) -> (Vec<Vec<u8>>, u64, u64) {
        MODE_OVERRIDE.with(|value| value.set(Some(1)));
        FALLBACK_OVERRIDE.with(|value| value.set(Some(fallback)));
        let scroller = setup();
        let mut frames = vec![frame()];
        REUSE_STATS.with(|stats| stats.set((0, 0)));
        for edit in edits {
            match *edit {
                Edit::AppendText(k) => {
                    let children = crate::dom::children(scroller);
                    let last = *children.last().expect("row");
                    let text = crate::dom::children(last)[0];
                    let old = crate::dom::get_text_content(text).unwrap_or_default();
                    crate::dom::set_text_content(text, &format!("{old} token{k}"));
                }
                Edit::Append(n) => {
                    for k in 0..n {
                        crate::dom::append_child(
                            scroller,
                            row(&format!("appended {k}"), "#ffe0e0"),
                        );
                    }
                }
                Edit::ScrollBottom => {
                    crate::dom::set_scroll_offset(scroller, None, Some(100000.0));
                }
                Edit::Scroll(y) => {
                    crate::dom::set_scroll_offset(scroller, None, Some(y));
                }
                Edit::Restyle => {
                    let children = crate::dom::children(scroller);
                    crate::dom::set_style_property(children[2], "background", "#224466");
                }
                Edit::Resize => {}
                Edit::RemoveLast => {
                    let children = crate::dom::children(scroller);
                    if let Some(&last) = children.last() {
                        crate::dom::remove_child(scroller, last);
                    }
                }
            }
            frames.push(frame());
        }
        let (hits, mism) = reuse_stats();
        (frames, hits, mism)
    }

    fn fallback_compare(name: &str, setup: fn() -> u32, edits: &[Edit]) -> (u64, u64) {
        let _reset = OverrideReset;
        let (off, _, _) = fallback_sequence(0, setup, edits);
        let (on, hits, _) = fallback_sequence(1, setup, edits);
        let (verify, _, mism) = fallback_sequence(2, setup, edits);
        for (i, ((a, b), c)) in off.iter().zip(&on).zip(&verify).enumerate() {
            assert!(a == b, "{name}: frame {i} differs with fallback reuse on");
            assert!(a == c, "{name}: frame {i} differs in fallback verify mode");
        }
        assert_eq!(mism, 0, "{name}: fallback verify mismatches");
        (hits, mism)
    }

    fn build_plain() -> u32 {
        build(false, false)
    }

    /// Transparent scroller over a gradient painted by the body.
    fn build_gradient_behind() -> u32 {
        let scroller = build(false, false);
        crate::dom::set_style_property(scroller, "background", "transparent");
        crate::dom::set_style_property(
            crate::dom::body_id(),
            "background",
            "linear-gradient(#ff0000, #0000ff)",
        );
        scroller
    }

    /// Opaque overlay fixed over the scrolled content.
    fn build_overlay() -> u32 {
        let scroller = build(false, false);
        let overlay = crate::dom::create_element("div");
        crate::dom::set_style_property(overlay, "position", "absolute");
        crate::dom::set_style_property(overlay, "left", "20px");
        crate::dom::set_style_property(overlay, "top", "30px");
        crate::dom::set_style_property(overlay, "width", "40px");
        crate::dom::set_style_property(overlay, "height", "24px");
        crate::dom::set_style_property(overlay, "background", "#00aa00");
        crate::dom::append_child(scroller, overlay);
        scroller
    }

    #[test]
    fn fallback_background_image_detects_layers_and_gradients() {
        let mut style = Style::default();
        assert!(!has_background_image(&style));
        *style.background_image_mut() = Some("none".into());
        assert!(!has_background_image(&style));
        *style.background_image_mut() = Some("none, none".into());
        assert!(!has_background_image(&style));
        *style.background_image_mut() = Some("NONE".into());
        assert!(!has_background_image(&style));
        *style.background_image_mut() = Some("linear-gradient(red, blue)".into());
        assert!(has_background_image(&style));
        *style.background_image_mut() = Some("none, url(a.png)".into());
        assert!(has_background_image(&style));
        *style.background_image_mut() = Some("url(a,b.png)".into());
        assert!(has_background_image(&style));
    }

    #[test]
    fn fallback_gradient_behind_scroller_matches_full_raster() {
        fallback_compare(
            "gradient-behind",
            build_gradient_behind,
            &[
                Edit::Scroll(20.0),
                Edit::Scroll(44.0),
                Edit::Append(1),
                Edit::ScrollBottom,
                Edit::Scroll(10.0),
            ],
        );
    }

    #[test]
    fn fallback_container_style_change_matches_full_raster() {
        fallback_compare(
            "container-restyle",
            build_plain,
            &[
                Edit::Append(1),
                Edit::Restyle,
                Edit::AppendText(1),
                Edit::Scroll(30.0),
                Edit::Restyle,
            ],
        );
    }

    #[test]
    fn fallback_overlay_during_scroll_matches_full_raster() {
        fallback_compare(
            "overlay",
            build_overlay,
            &[
                Edit::Scroll(20.0),
                Edit::Scroll(37.0),
                Edit::Append(1),
                Edit::Scroll(12.0),
                Edit::Scroll(60.0),
            ],
        );
    }

    #[test]
    fn fallback_scroll_change_matches_full_raster() {
        fallback_compare(
            "scroll-change",
            build_plain,
            &[
                Edit::Scroll(15.0),
                Edit::Scroll(15.0),
                Edit::Scroll(31.0),
                Edit::Scroll(0.0),
                Edit::ScrollBottom,
                Edit::Scroll(7.0),
            ],
        );
    }

    #[test]
    fn fallback_top_edge_glyph_scroll_matches_full_raster() {
        let (hits, _) = fallback_compare(
            "top-edge",
            build_plain,
            &[
                Edit::Scroll(3.0),
                Edit::Scroll(9.0),
                Edit::Scroll(17.0),
                Edit::Scroll(26.0),
                Edit::Scroll(41.0),
            ],
        );
        let _ = hits;
    }

    #[test]
    fn merge_bands_and_box_padding_boundaries() {
        let mut bands = vec![(100, 120), (0, 8), (121, 140), (145, 160), (50, 50)];
        merge_bands(&mut bands);
        assert_eq!(bands, vec![(0, 8), (100, 140), (145, 160)]);

        let plain_style = Style::default();
        assert_eq!(box_padding(&plain_style), 2.0);
        let mut bordered = Style::default();
        bordered.set_border_top_width(Some(3.0));
        bordered.set_border_bottom_width(Some(5.0));
        assert_eq!(box_padding(&bordered), 7.0);
    }

    #[test]
    fn fallback_multiband_overlay_and_top_edge_matches_full_raster() {
        let (hits, _) = fallback_compare(
            "multiband-overlay-top-edge",
            build_overlay,
            &[
                Edit::Scroll(7.0),
                Edit::Scroll(27.0),
                Edit::Append(1),
                Edit::Scroll(51.0),
                Edit::AppendText(1),
            ],
        );
        let _ = hits;
    }
}
