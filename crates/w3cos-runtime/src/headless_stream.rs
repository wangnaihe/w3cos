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

/// `W3COS_STREAM_DAMAGE_RELAX` (`=0|1|verify`, default `1`): local damage
/// relax on top of stream retained reuse.
/// - When a scroll shift would fail for a nonuniform backdrop behind the
///   scroller, keep pixels outside the scroller clip untouched and repaint
///   the full scroller clip without shifting (safe when the backdrop is not
///   guaranteed uniform). Prefer [`stream_interior_shift_mode`] when an
///   interior shift is acceptable.
/// - When a journaled box's container style or parent changed locally inside
///   the scroller, expand the damage band with old+new ranges instead of
///   falling back to a full raster.
/// `=verify` keeps the pixel compare path of retained reuse.
pub(super) fn stream_damage_relax_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = DAMAGE_RELAX_OVERRIDE.with(Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_STREAM_DAMAGE_RELAX").as_deref() {
            Ok("0" | "false" | "no") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

#[cfg(test)]
thread_local! {
    static DAMAGE_RELAX_OVERRIDE: Cell<Option<u8>> = const { Cell::new(None) };
}

/// `W3COS_STREAM_INTERIOR_SHIFT` (`=0|1|verify`, default `1`): when a scroll
/// shift would fail only because a solid full-cover backdrop or static overlay
/// overlaps the scroller clip, still shift pixels **inside** the scroller clip,
/// repaint the damage / newly exposed band, and locally repaint each static
/// overlay (plus its shifted ghost) and any cross-zero glyph strip. Pixels
/// outside the clip stay untouched. Does **not** zero `shift_delta` or expand
/// to a full-clip repaint the way [`stream_damage_relax_mode`] soft-nonuniform
/// does.
///
/// Default on: see-through imaged/rounded/text backdrops still fall back, and
/// static overlays + cross-zero glyphs are repainted locally for 0-diff parity.
/// `=0`/`false`/`no` disables; `=verify` records a hit and runs the full-frame
/// pixel compare.
pub(super) fn stream_interior_shift_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = INTERIOR_SHIFT_OVERRIDE.with(Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_STREAM_INTERIOR_SHIFT").as_deref() {
            Ok("0" | "false" | "no") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

#[cfg(test)]
thread_local! {
    static INTERIOR_SHIFT_OVERRIDE: Cell<Option<u8>> = const { Cell::new(None) };
}

pub(super) fn prepared_list_reuse_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = PREPARED_LIST_MODE_OVERRIDE.with(Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_STREAM_PREPARED_LIST_REUSE").as_deref() {
            Ok("0" | "false" | "no") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

#[cfg(test)]
thread_local! {
    static PREPARED_LIST_MODE_OVERRIDE: Cell<Option<u8>> = const { Cell::new(None) };
    /// Frames painted by the early damage-band prepared-list path, and verify
    /// mismatches among them.
    static PREPARED_LIST_STATS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

#[cfg(test)]
pub(super) fn prepared_list_stats() -> (u64, u64) {
    PREPARED_LIST_STATS.with(Cell::get)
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

struct ScanCache {
    generation: u64,
    len: usize,
    width: u32,
    height: u32,
    scroller: usize,
    host: u32,
    offset: (f32, f32),
    clip: LayoutRect,
    window_scroll: (f32, f32),
    clip_only: u64,
    on_screen: Vec<usize>,
}

thread_local! {
    static STATE: Cell<Option<State>> = const { Cell::new(None) };
    static SCRATCH: RefCell<Option<tiny_skia::Pixmap>> = const { RefCell::new(None) };
    static SCAN_CACHE: RefCell<Option<ScanCache>> = const { RefCell::new(None) };
}

pub(super) fn clear() {
    STATE.with(|s| s.set(None));
    SCAN_CACHE.with(|c| *c.borrow_mut() = None);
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
        let (sx, sy) = flat
            .get(*index)
            .and_then(|node| match node.on_click {
                w3cos_std::EventAction::NativeHost { id, .. } => u32::try_from(*id).ok(),
                _ => None,
            })
            .map(crate::dom::get_scroll_offset)
            .unwrap_or((0.0, 0.0));
        for bits in [
            *index as u64,
            u64::from(rect.x.to_bits()),
            u64::from(rect.y.to_bits()),
            u64::from(rect.width.to_bits()),
            u64::from(rect.height.to_bits()),
            u64::from(sx.to_bits()),
            u64::from(sy.to_bits()),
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

fn has_background_image(style: &Style) -> bool {
    style.background_image().as_deref().is_some_and(|raw| {
        let trimmed = raw.trim();
        !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("none")
    })
}

/// Returns Ok(true) if idx is inside scroller (directly or through
/// intermediate nested scrollers whose offsets are tracked in
/// layout_results.clip_only_nodes), Ok(false) if not inside scroller, or
/// Err if an intermediate nested scroller is not tracked.
fn scrolled_by(
    layout_results: &layout::LayoutResults,
    idx: usize,
    scroller: usize,
) -> std::result::Result<bool, &'static str> {
    let mut cur = layout_results.scroll_ancestor.get(idx).copied().flatten();
    let mut intermediates = [0usize; 64];
    let mut n_mid = 0usize;
    while let Some(anc) = cur {
        if anc == scroller {
            for &mid in &intermediates[..n_mid] {
                if !layout_results
                    .clip_only_nodes
                    .iter()
                    .any(|(i, _)| *i == mid)
                {
                    return Err("untracked nested scroller");
                }
            }
            return Ok(true);
        }
        if n_mid >= intermediates.len() {
            return Err("nested scroller cycle");
        }
        intermediates[n_mid] = anc;
        n_mid += 1;
        cur = layout_results.scroll_ancestor.get(anc).copied().flatten();
    }
    Ok(false)
}

fn padding(style: &Style) -> f32 {
    style.font_size.max(16.0) * 2.0 + 16.0 + style.border_width().max(0.0)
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
    let mut at = if current { None } else { Some(index) };
    let mut inside = if current {
        scrolled_by(layout_results, index, state.scroller).ok()?
    } else {
        false
    };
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

fn node_visual_bounds(
    idx: usize,
    rect: LayoutRect,
    style: &Style,
    state: State,
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    artifact: &PaintArtifact,
) -> (LayoutRect, LayoutRect, f32, f32, bool) {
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
        let y1 =
            (expanded.y + expanded.height).max(visual.y + (piece.y - rect.y) + piece.height + pad);
        expanded.y = y0;
        expanded.height = y1 - y0;
    }
    let y0 = expanded.y.max(clip.y);
    let y1 = (expanded.y + expanded.height).min(clip.y + clip.height);
    let on_screen = y0 < y1 && y1 > 0.0 && y0 < state.height as f32;
    (visual, expanded, y0, y1, on_screen)
}

#[allow(clippy::too_many_arguments)]
fn check_scroll_overlay_or_bg(
    kind: &ComponentKind,
    style: &Style,
    visual: LayoutRect,
    after_scroller: bool,
    scroller_opaque: bool,
    c: LayoutRect,
) -> std::result::Result<(), &'static str> {
    if after_scroller {
        // A transparent empty box paints nothing.
        let invisible = !matches!(kind, ComponentKind::Text { .. })
            && style.background.a == 0
            && style.border_width() <= 0.0
            && style.border_top_width().unwrap_or(0.0) <= 0.0
            && style.border_right_width().unwrap_or(0.0) <= 0.0
            && style.border_bottom_width().unwrap_or(0.0) <= 0.0
            && style.border_left_width().unwrap_or(0.0) <= 0.0
            && !has_background_image(style);
        if !invisible {
            return Err("overlay over scrolled content");
        }
    } else if !scroller_opaque
        && (matches!(kind, ComponentKind::Text { .. })
            || has_background_image(style)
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
    Ok(())
}

fn check_decorated_scroller(
    state: State,
    artifact: &PaintArtifact,
) -> std::result::Result<(), &'static str> {
    let Some(scroller) = artifact.nodes.get(state.scroller) else {
        return Err("missing scroller");
    };
    let s = scroller.style.as_style();
    if !simple(s)
        || s.border_width() > 0.0
        || s.border_radius() > 0.0
        || has_background_image(s)
        || s.opacity < 0.999
    {
        return Err("decorated scroller");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn compute_damage_band(
    previous: State,
    state: State,
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    artifact: &PaintArtifact,
    layout_results: &layout::LayoutResults,
    changes: Option<&crate::incremental_layout::PaintChanges>,
) -> std::result::Result<(usize, usize, f32), &'static str> {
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
                    // Plan B: a local container change inside the scroller
                    // expands the damage band (old+new ranges below) instead
                    // of forcing a full raster. Transparent / overlay /
                    // outside-scroller cases still fall back.
                    let relax = stream_damage_relax_mode() != 0;
                    let inside = |idx: usize| {
                        scrolled_by(layout_results, idx, state.scroller).unwrap_or(false)
                            || idx == state.scroller
                    };
                    let local = inside(i)
                        && a.parent.is_none_or(|p| inside(p) || p == state.scroller)
                        && b.parent.is_none_or(|p| inside(p) || p == state.scroller);
                    if !(relax && local) {
                        return Err("container style or parent changed");
                    }
                    if stream_damage_relax_mode() == 2 {
                        w3cos_dom::verify_hit!("W3COS_STREAM_DAMAGE_RELAX");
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

    let (top, bottom) = band
        .map(|(a, b)| (a as usize, b as usize))
        .unwrap_or((0, 0));
    if bottom - top > (state.height as usize) * 3 / 4 {
        return Err("damage covers most of the frame");
    }
    Ok((top, bottom, delta))
}

fn rasterize_stream_damage(
    state: State,
    selected: &[Node<'_>],
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    top: usize,
    bottom: usize,
    delta: f32,
    patches: &[(usize, usize, usize, usize)],
    patch_nodes: &[Node<'_>],
) -> std::result::Result<(usize, usize), &'static str> {
    let c = state.clip;
    CPU_PIXMAP.with(|slot| {
        let mut slot = slot.borrow_mut();
        let pixmap = slot.as_mut().ok_or("no previous pixmap")?;
        if pixmap.width() != state.width || pixmap.height() != state.height {
            return Err("pixmap size changed");
        }
        SCRATCH.with(|scratch| {
            let mut scratch = scratch.borrow_mut();
            if (top < bottom || !patches.is_empty())
                && !scratch
                    .as_ref()
                    .is_some_and(|p| p.width() == state.width && p.height() == state.height)
            {
                *scratch = Some(
                    tiny_skia::Pixmap::new(state.width, state.height)
                        .ok_or("scratch allocation")?,
                );
            }
            crate::render_cpu::render_stream_damage(
                pixmap,
                scratch.as_mut(),
                selected,
                layout::layout_font(),
                scroll_info,
                (top, bottom),
                (delta != 0.0).then_some((c, delta)),
                patches,
                patch_nodes,
            );
            Ok::<(), &'static str>(())
        })?;
        let mut dirty_rows = if delta != 0.0 {
            let clip_top = (c.y.floor().max(0.0) as usize).min(state.height as usize);
            let clip_bottom =
                ((c.y + c.height).ceil().max(0.0) as usize).min(state.height as usize);
            if top < bottom {
                (top.min(clip_top), bottom.max(clip_bottom))
            } else {
                (clip_top, clip_bottom)
            }
        } else {
            (top, bottom)
        };
        for &(_, py0, _, py1) in patches {
            if py0 < py1 {
                if dirty_rows.0 >= dirty_rows.1 {
                    dirty_rows = (py0, py1);
                } else {
                    dirty_rows = (dirty_rows.0.min(py0), dirty_rows.1.max(py1));
                }
            }
        }
        LAST_FRAME_CHECKSUM.with(|cell| {
            cell.set(compute_cpu_pixmap_checksum_rows(
                state.width,
                state.height,
                pixmap.data(),
                dirty_rows,
            ))
        });
        LAST_FRAME_CHECKSUM_FRESH.with(|cell| cell.set(true));
        Ok((top, bottom))
    })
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
) -> std::result::Result<(usize, usize), &'static str> {
    let (top, bottom, delta) = compute_damage_band(
        previous,
        state,
        scroll_info,
        artifact,
        layout_results,
        changes,
    )?;
    let c = state.clip;

    // Cull nodes that cannot touch the damaged rows. Also reject effects that
    // read neighbouring pixels and, when shifting, overlays over the scroller.
    let mut selected = Vec::new();
    let mut after_scroller = false;
    let scroller_opaque = artifact
        .nodes
        .get(state.scroller)
        .is_some_and(|n| n.style.as_style().background.a == 255);
    for &node in nodes {
        let (idx, rect, kind, style) = node;
        if !plain(kind) {
            return Err("dynamic or replaced paint content");
        }
        let (visual, expanded, y0, y1, on_screen) =
            node_visual_bounds(idx, rect, style, state, scroll_info, artifact);

        if idx == state.scroller {
            after_scroller = true;
        }
        if on_screen && !simple(style) {
            return Err("visible paint effect");
        }
        if delta != 0.0 && idx != state.scroller {
            let inside = scrolled_by(layout_results, idx, state.scroller)?;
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
                if let Err(reason) = check_scroll_overlay_or_bg(
                    kind,
                    style,
                    visual,
                    after_scroller,
                    scroller_opaque,
                    c,
                ) {
                    // Interior shift: allow nonuniform backdrop and keep delta.
                    // Soft full-clip DAMAGE_RELAX lives in try_render_early_inner.
                    if reason == "nonuniform background behind scroller"
                        && stream_interior_shift_mode() != 0
                    {
                        if stream_interior_shift_mode() == 2 {
                            w3cos_dom::verify_hit!("W3COS_STREAM_INTERIOR_SHIFT");
                        }
                    } else {
                        return Err(reason);
                    }
                }
            }
        }
        if top < bottom && y0 < bottom as f32 && y1 > top as f32 && on_screen {
            selected.push(node);
        }
    }
    if delta != 0.0 {
        check_decorated_scroller(state, artifact)?;
    }

    rasterize_stream_damage(state, &selected, scroll_info, top, bottom, delta, &[], &[])
}

#[allow(clippy::too_many_arguments)]
fn try_render_early_inner(
    previous: State,
    state: State,
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    artifact: &PaintArtifact,
    layout_results: &layout::LayoutResults,
    changes: Option<&crate::incremental_layout::PaintChanges>,
) -> std::result::Result<(usize, usize), &'static str> {
    let (mut top, mut bottom, mut delta) = compute_damage_band(
        previous,
        state,
        scroll_info,
        artifact,
        layout_results,
        changes,
    )?;
    if delta != 0.0 {
        check_decorated_scroller(state, artifact)?;
    }
    let c = state.clip;
    let scroller_opaque = artifact
        .nodes
        .get(state.scroller)
        .is_some_and(|n| n.style.as_style().background.a == 255);
    let mut shift_delta = delta;
    let mut soft_nonuniform = false;
    let mut interior_shift_nonuniform = false;
    let mut interior_overlays: Vec<LayoutRect> = Vec::new();
    let mut glyph_patches: Vec<LayoutRect> = Vec::new();
    let scroller_key = (shift_delta != 0.0).then(|| artifact.paint_order_key(state.scroller));

    let mut band_candidates: Vec<Node<'_>> = Vec::new();
    let mut touched_tables: Vec<usize> = Vec::new();
    let mut next_on_screen: Vec<usize> = Vec::new();
    // Fast path for steady no-scroll frames: reuse the previous frame's
    // on-screen node index list and only re-check journaled dirty/moved/tail
    // nodes plus the ~50-200 on-screen nodes instead of scanning all ~24k.
    let cached_on_screen = if shift_delta == 0.0 {
        changes.and_then(|ch| {
            SCAN_CACHE.with(|slot| {
                let borrow = slot.borrow();
                let cache = borrow.as_ref()?;
                (cache.generation == previous.generation
                    && cache.len == ch.base_len
                    && cache.width == state.width
                    && cache.height == state.height
                    && cache.scroller == state.scroller
                    && cache.host == state.host
                    && cache.offset == state.offset
                    && cache.clip == state.clip
                    && cache.window_scroll == state.window_scroll
                    && cache.clip_only == state.clip_only)
                    .then(|| cache.on_screen.clone())
            })
        })
    } else {
        None
    };
    if let (Some(mut cached), Some(ch)) = (cached_on_screen, changes) {
        let len = artifact.nodes.len();
        cached.retain(|&i| i < len);
        let mut dirty_indices: Vec<usize> = ch
            .changed
            .iter()
            .chain(&ch.moved)
            .flat_map(|&(a, b)| a as usize..(b as usize).min(len))
            .collect();
        if len > ch.base_len {
            dirty_indices.extend(ch.base_len..len);
        }
        dirty_indices.sort_unstable();
        dirty_indices.dedup();
        // Check dirty nodes for plain/simple and update on_screen membership.
        let mut dirty_on_screen: Vec<usize> = Vec::new();
        for &idx in &dirty_indices {
            let Some(rect) = artifact.rect_by_index.get(idx).copied().flatten() else {
                continue;
            };
            let Some(node) = artifact.nodes.get(idx) else {
                continue;
            };
            let kind = &node.kind;
            let style = node.style.as_style();
            if !plain(kind) {
                return Err("dynamic or replaced paint content");
            }
            let (_visual, _expanded, _y0, _y1, on_screen) =
                node_visual_bounds(idx, rect, style, state, scroll_info, artifact);
            if on_screen {
                if !simple(style) {
                    return Err("visible paint effect");
                }
                dirty_on_screen.push(idx);
            }
        }
        // Merge unchanged cached on_screen indices with newly on_screen dirty indices.
        next_on_screen.reserve(cached.len() + dirty_on_screen.len());
        for &idx in &cached {
            if dirty_indices.binary_search(&idx).is_err() {
                next_on_screen.push(idx);
            }
        }
        for &idx in &dirty_on_screen {
            next_on_screen.push(idx);
        }
        next_on_screen.sort_unstable();
        next_on_screen.dedup();
        for &idx in &next_on_screen {
            let Some(rect) = artifact.rect_by_index.get(idx).copied().flatten() else {
                continue;
            };
            let Some(node) = artifact.nodes.get(idx) else {
                continue;
            };
            let kind = &node.kind;
            let style = node.style.as_style();
            let (_visual, _expanded, y0, y1, on_screen) =
                node_visual_bounds(idx, rect, style, state, scroll_info, artifact);
            if top < bottom && y0 < bottom as f32 && y1 > top as f32 && on_screen {
                band_candidates.push((idx, rect, kind, style));
                if style.border_collapse() {
                    if let Some(owner) = crate::table_paint::owner(artifact, idx, style) {
                        if !touched_tables.contains(&owner) {
                            touched_tables.push(owner);
                        }
                    }
                }
            }
        }
    } else {
        // Soft nonuniform (DAMAGE_RELAX): keep pixels outside the scroller clip and
        // repaint the whole clip without a shift.
        // Interior shift (INTERIOR_SHIFT): keep the scroll shift inside the clip
        // and only repaint the damage / exposed band.
        let mut pass = 0;
        loop {
            band_candidates.clear();
            touched_tables.clear();
            next_on_screen.clear();
            soft_nonuniform = false;
            interior_shift_nonuniform = false;
            interior_overlays.clear();
            glyph_patches.clear();
            for (idx, rect) in artifact.rect_by_index.iter().enumerate() {
                let Some(rect) = *rect else {
                    continue;
                };
                let Some(node) = artifact.nodes.get(idx) else {
                    continue;
                };
                let kind = &node.kind;
                let style = node.style.as_style();
                if !plain(kind) {
                    return Err("dynamic or replaced paint content");
                }
                let (visual, expanded, y0, y1, on_screen) =
                    node_visual_bounds(idx, rect, style, state, scroll_info, artifact);
                if on_screen {
                    if !simple(style) {
                        return Err("visible paint effect");
                    }
                    next_on_screen.push(idx);
                }
                if shift_delta != 0.0 && idx != state.scroller {
                    let inside = scrolled_by(layout_results, idx, state.scroller)?;
                    if inside
                        && (matches!(style.position, Position::Fixed | Position::Sticky)
                            || style.opacity < 0.999)
                    {
                        return Err("fixed, sticky or translucent scrolled content");
                    }
                    // Cross-zero glyph rounding: fontdue rounds halves away from zero,
                    // so a glyph whose origin crosses y=0 when shifted by integer delta
                    // can differ by 1px from a full raster. Repaint that small strip.
                    if inside && on_screen && matches!(kind, ComponentKind::Text { .. }) {
                        let band_h = (style.font_size * 1.5).max(16.0);
                        let (gy0, gy1) = if shift_delta > 0.0 {
                            (0.0f32, band_h)
                        } else {
                            (-shift_delta, -shift_delta + band_h)
                        };
                        let vy0 = visual.y;
                        let vy1 = visual.y + visual.height.max(style.font_size);
                        if vy0 < gy1 && vy1 > gy0 && vy0 < gy0 + style.font_size {
                            let rx0 = (visual.x - 2.0).max(c.x);
                            let rx1 = (visual.x + visual.width + 2.0).min(c.x + c.width);
                            let ry0 = (vy0 - 2.0).max(gy0).max(c.y);
                            let ry1 = (vy1 + 2.0).min(gy1).min(c.y + c.height);
                            if rx0 < rx1 && ry0 < ry1 {
                                glyph_patches.push(LayoutRect {
                                    x: rx0,
                                    y: ry0,
                                    width: rx1 - rx0,
                                    height: ry1 - ry0,
                                });
                            }
                        }
                    }
                    if !inside && on_screen && intersects(expanded, c) {
                        if style.border_collapse()
                            && crate::table_paint::owner(artifact, idx, style).is_some()
                        {
                            return Err("collapsed table outside scroller");
                        }
                        let key = artifact.paint_order_key(idx);
                        let scroller_key = scroller_key.unwrap_or(&[]);
                        let after_scroller =
                            key > scroller_key || (key == scroller_key && idx > state.scroller);
                        if let Err(reason) = check_scroll_overlay_or_bg(
                            kind,
                            style,
                            visual,
                            after_scroller,
                            scroller_opaque,
                            c,
                        ) {
                            let mut handled = false;
                            if pass == 0 && stream_interior_shift_mode() != 0 {
                                if reason == "nonuniform background behind scroller" {
                                    // Only ignore a solid full-cover backdrop. A
                                    // background-image / text / rounded fill behind a
                                    // transparent scroller is not shift-invariant.
                                    let cover = visual.x <= c.x
                                        && visual.y <= c.y
                                        && visual.x + visual.width >= c.x + c.width
                                        && visual.y + visual.height >= c.y + c.height;
                                    let solid = !matches!(kind, ComponentKind::Text { .. })
                                        && !has_background_image(style)
                                        && style.border_radius() <= 0.0
                                        && style.background.a == 255
                                        && cover;
                                    if solid {
                                        interior_shift_nonuniform = true;
                                        handled = true;
                                    }
                                } else if reason == "overlay over scrolled content" {
                                    // Keep shifting under static overlays; repaint the
                                    // overlay rect and its shifted ghost locally.
                                    interior_shift_nonuniform = true;
                                    interior_overlays.push(visual);
                                    handled = true;
                                }
                            }
                            if !handled {
                                if reason == "nonuniform background behind scroller"
                                    && stream_damage_relax_mode() != 0
                                    && pass == 0
                                {
                                    soft_nonuniform = true;
                                    break;
                                }
                                return Err(reason);
                            }
                        }
                    }
                }
                if top < bottom && y0 < bottom as f32 && y1 > top as f32 && on_screen {
                    band_candidates.push((idx, rect, kind, style));
                    if style.border_collapse() {
                        if let Some(owner) = crate::table_paint::owner(artifact, idx, style) {
                            if !touched_tables.contains(&owner) {
                                touched_tables.push(owner);
                            }
                        }
                    }
                }
            }
            if soft_nonuniform {
                shift_delta = 0.0;
                delta = 0.0;
                let clip_top = (c.y.floor().max(0.0) as usize).min(state.height as usize);
                let clip_bottom =
                    ((c.y + c.height).ceil().max(0.0) as usize).min(state.height as usize);
                top = clip_top;
                bottom = clip_bottom;
                if stream_damage_relax_mode() == 2 {
                    w3cos_dom::verify_hit!("W3COS_STREAM_DAMAGE_RELAX");
                }
                pass = 1;
                continue;
            }
            if interior_shift_nonuniform {
                if stream_interior_shift_mode() == 2 {
                    w3cos_dom::verify_hit!("W3COS_STREAM_INTERIOR_SHIFT");
                }
            }
            break;
        }
    }
    SCAN_CACHE.with(|slot| {
        *slot.borrow_mut() = Some(ScanCache {
            generation: state.generation,
            len: artifact.nodes.len(),
            width: state.width,
            height: state.height,
            scroller: state.scroller,
            host: state.host,
            offset: state.offset,
            clip: state.clip,
            window_scroll: state.window_scroll,
            clip_only: state.clip_only,
            on_screen: next_on_screen,
        });
    });

    // Build local patch rects for static overlays (overlay rect + shifted ghost)
    // and cross-zero glyph-rounding text strips.
    let mut patch_rects: Vec<(usize, usize, usize, usize)> = Vec::new();
    let push_patch = |rects: &mut Vec<(usize, usize, usize, usize)>, r: LayoutRect, pad: f32| {
        let w = state.width as i32;
        let h = state.height as i32;
        let x0 = ((r.x - pad).floor() as i32).clamp(0, w) as usize;
        let x1 = ((r.x + r.width + pad).ceil() as i32).clamp(0, w) as usize;
        let y0 = ((r.y - pad).floor() as i32).clamp(0, h) as usize;
        let y1 = ((r.y + r.height + pad).ceil() as i32).clamp(0, h) as usize;
        if x0 < x1 && y0 < y1 && !(top < bottom && y0 >= top && y1 <= bottom) {
            rects.push((x0, y0, x1, y1));
        }
    };
    if delta != 0.0 {
        for &ov in &interior_overlays {
            push_patch(&mut patch_rects, ov, 2.0);
            let gx0 = ov.x.max(c.x);
            let gx1 = (ov.x + ov.width).min(c.x + c.width);
            let gy0 = (ov.y - delta).max(c.y);
            let gy1 = (ov.y - delta + ov.height).min(c.y + c.height);
            if gx0 < gx1 && gy0 < gy1 {
                push_patch(
                    &mut patch_rects,
                    LayoutRect {
                        x: gx0,
                        y: gy0,
                        width: gx1 - gx0,
                        height: gy1 - gy0,
                    },
                    2.0,
                );
            }
        }
        if let Some(first) = glyph_patches.first().copied() {
            let mut gx0 = first.x;
            let mut gy0 = first.y;
            let mut gx1 = first.x + first.width;
            let mut gy1 = first.y + first.height;
            for gr in glyph_patches.iter().skip(1) {
                gx0 = gx0.min(gr.x);
                gy0 = gy0.min(gr.y);
                gx1 = gx1.max(gr.x + gr.width);
                gy1 = gy1.max(gr.y + gr.height);
            }
            push_patch(
                &mut patch_rects,
                LayoutRect {
                    x: gx0,
                    y: gy0,
                    width: gx1 - gx0,
                    height: gy1 - gy0,
                },
                2.0,
            );
        }
    }
    // Coalesce overlapping or nearby (within 24px) patch rects so render_stream_damage
    // runs only 1-2 tiny local repaints instead of dozens.
    let mut merged_patches: Vec<(usize, usize, usize, usize)> = Vec::new();
    for rect in patch_rects {
        let mut cur = rect;
        let mut i = 0;
        while i < merged_patches.len() {
            let m = merged_patches[i];
            if cur.0 <= m.2 + 24 && m.0 <= cur.2 + 24 && cur.1 <= m.3 + 24 && m.1 <= cur.3 + 24 {
                cur = (
                    cur.0.min(m.0),
                    cur.1.min(m.1),
                    cur.2.max(m.2),
                    cur.3.max(m.3),
                );
                merged_patches.swap_remove(i);
            } else {
                i += 1;
            }
        }
        merged_patches.push(cur);
    }
    let patch_rects = merged_patches;

    let mut patch_candidates: Vec<Node<'_>> = Vec::new();
    let mut patch_touched_tables: Vec<usize> = Vec::new();
    if !patch_rects.is_empty() {
        let min_py = patch_rects.iter().map(|r| r.1).min().unwrap_or(0) as f32;
        let max_py = patch_rects.iter().map(|r| r.3).max().unwrap_or(0) as f32;
        for (idx, rect) in artifact.rect_by_index.iter().enumerate() {
            let Some(rect) = *rect else {
                continue;
            };
            let sy = scroll_info
                .get(idx)
                .copied()
                .flatten()
                .map_or(0.0, |(_, sy, _)| sy);
            let quick_y0 = rect.y - sy;
            let quick_y1 = quick_y0 + rect.height;
            // Fast AABB reject on Y before touching style/text_fragments.
            if (quick_y1 + 96.0 < min_py || quick_y0 - 96.0 > max_py)
                && artifact.text_fragments_of(idx).is_empty()
            {
                continue;
            }
            let Some(node) = artifact.nodes.get(idx) else {
                continue;
            };
            let style = node.style.as_style();
            let (_, expanded, _, _, on_screen) =
                node_visual_bounds(idx, rect, style, state, scroll_info, artifact);
            if !on_screen {
                continue;
            }
            let hits_patch = patch_rects.iter().any(|&(px0, py0, px1, py1)| {
                expanded.x < px1 as f32
                    && (px0 as f32) < expanded.x + expanded.width
                    && expanded.y < py1 as f32
                    && (py0 as f32) < expanded.y + expanded.height
            });
            if hits_patch {
                patch_candidates.push((idx, rect, &node.kind, style));
                if style.border_collapse() {
                    if let Some(owner) = crate::table_paint::owner(artifact, idx, style) {
                        if !patch_touched_tables.contains(&owner) {
                            patch_touched_tables.push(owner);
                        }
                    }
                }
            }
        }
        if !patch_touched_tables.is_empty() {
            for (idx, rect) in artifact.rect_by_index.iter().enumerate() {
                let Some(rect) = *rect else {
                    continue;
                };
                let Some(node) = artifact.nodes.get(idx) else {
                    continue;
                };
                let style = node.style.as_style();
                if !style.border_collapse() {
                    continue;
                }
                if crate::table_paint::owner(artifact, idx, style)
                    .is_some_and(|owner| patch_touched_tables.contains(&owner))
                {
                    patch_candidates.push((idx, rect, &node.kind, style));
                }
            }
            patch_candidates.sort_unstable_by_key(|node| node.0);
            patch_candidates.dedup_by_key(|node| node.0);
        }
        patch_candidates.sort_by(|left, right| {
            artifact
                .paint_order_key(left.0)
                .cmp(artifact.paint_order_key(right.0))
        });
    }

    let patch_table_replay;
    let patch_bidi_replay;
    let patch_selected: Vec<Node<'_>> = if patch_candidates.is_empty() {
        Vec::new()
    } else if !patch_touched_tables.is_empty() {
        patch_table_replay = crate::table_paint::replay(&patch_candidates, artifact);
        let after_table: Vec<Node<'_>> = patch_table_replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect();
        patch_bidi_replay = crate::bidi_paint::replay(&after_table, artifact);
        patch_bidi_replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect()
    } else {
        patch_bidi_replay = crate::bidi_paint::replay(&patch_candidates, artifact);
        patch_bidi_replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect()
    };

    if top >= bottom || band_candidates.is_empty() {
        return rasterize_stream_damage(
            state,
            &[],
            scroll_info,
            top,
            bottom,
            delta,
            &patch_rects,
            &patch_selected,
        );
    }

    // If any collapsed table intersects the damage band, include all members of
    // those touched tables so table_paint::replay emits identical background,
    // border, and cell-content passes in exact paint order.
    if !touched_tables.is_empty() {
        for (idx, rect) in artifact.rect_by_index.iter().enumerate() {
            let Some(rect) = *rect else {
                continue;
            };
            let Some(node) = artifact.nodes.get(idx) else {
                continue;
            };
            let style = node.style.as_style();
            if !style.border_collapse() {
                continue;
            }
            if crate::table_paint::owner(artifact, idx, style)
                .is_some_and(|owner| touched_tables.contains(&owner))
            {
                band_candidates.push((idx, rect, &node.kind, style));
            }
        }
        band_candidates.sort_unstable_by_key(|node| node.0);
        band_candidates.dedup_by_key(|node| node.0);
    }

    // Stable sort by paint_order_key matches sort_by_paint_order on the full
    // artifact without ranking all nodes.
    band_candidates.sort_by(|left, right| {
        artifact
            .paint_order_key(left.0)
            .cmp(artifact.paint_order_key(right.0))
    });

    if !touched_tables.is_empty() {
        let table_replay = crate::table_paint::replay(&band_candidates, artifact);
        let after_table: Vec<Node<'_>> = table_replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect();
        let bidi_replay = crate::bidi_paint::replay(&after_table, artifact);
        let selected: Vec<Node<'_>> = bidi_replay
            .iter()
            .filter_map(|node| {
                let item = (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                );
                let (_, _, y0, y1, on_screen) =
                    node_visual_bounds(item.0, item.1, item.3, state, scroll_info, artifact);
                (y0 < bottom as f32 && y1 > top as f32 && on_screen).then_some(item)
            })
            .collect();
        rasterize_stream_damage(
            state,
            &selected,
            scroll_info,
            top,
            bottom,
            delta,
            &patch_rects,
            &patch_selected,
        )
    } else {
        let bidi_replay = crate::bidi_paint::replay(&band_candidates, artifact);
        let selected: Vec<Node<'_>> = bidi_replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect();
        rasterize_stream_damage(
            state,
            &selected,
            scroll_info,
            top,
            bottom,
            delta,
            &patch_rects,
            &patch_selected,
        )
    }
}

pub(super) enum EarlyRender {
    Rendered(Vec<u8>),
    Verify {
        partial: Vec<u8>,
        top: usize,
        bottom: usize,
        previous: State,
        state: State,
    },
    Fallback(Option<State>),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_render_early(
    width: u32,
    height: u32,
    force_cpu: bool,
    flat: &[layout::FlatNodeInfo<'_>],
    layout_results: &layout::LayoutResults,
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    artifact: &PaintArtifact,
    changes: Option<&crate::incremental_layout::PaintChanges>,
) -> Result<EarlyRender> {
    let _canvas_clear = crate::render_cpu::CanvasClearGuard::enter(artifact.canvas_background);
    let previous = take();
    let cpu_raster = force_cpu || cfg!(not(feature = "skia"));
    let state = if cpu_raster {
        current_state(width, height, flat, layout_results, scroll_info)
    } else {
        None
    };
    let verify = mode() == 2
        || prepared_list_reuse_mode() == 2
        || stream_damage_relax_mode() == 2
        || stream_interior_shift_mode() == 2;
    if let (Some(previous), Some(state)) = (previous, state) {
        match try_render_early_inner(
            previous,
            state,
            scroll_info,
            artifact,
            layout_results,
            changes,
        ) {
            Ok((top, bottom)) => {
                #[cfg(test)]
                {
                    REUSE_STATS.with(|stats| {
                        let (hits, mismatches) = stats.get();
                        stats.set((hits + 1, mismatches));
                    });
                    PREPARED_LIST_STATS.with(|stats| {
                        let (hits, mismatches) = stats.get();
                        stats.set((hits + 1, mismatches));
                    });
                }
                if verify {
                    let partial = CPU_PIXMAP
                        .with(|p| p.borrow().as_ref().expect("cpu pixmap").data().to_vec());
                    return Ok(EarlyRender::Verify {
                        partial,
                        top,
                        bottom,
                        previous,
                        state,
                    });
                }
                restore(Some(state));
                let rgba = if CHECKSUM_ONLY.with(Cell::get) {
                    Vec::new()
                } else {
                    CPU_PIXMAP.with(|p| p.borrow().as_ref().expect("cpu pixmap").data().to_vec())
                };
                return Ok(EarlyRender::Rendered(rgba));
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
    Ok(EarlyRender::Fallback(state))
}

pub(super) fn finish_early_verify(
    partial: Vec<u8>,
    top: usize,
    bottom: usize,
    previous: State,
    state: State,
) {
    let differing = CPU_PIXMAP.with(|p| {
        let p = p.borrow();
        let full = p.as_ref().expect("cpu pixmap").data();
        partial
            .chunks_exact(4)
            .zip(full.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count()
    });
    if mode() == 2 {
        w3cos_dom::verify_hit!("W3COS_MD_STREAM_RETAINED_REUSE");
    }
    if prepared_list_reuse_mode() == 2 {
        w3cos_dom::verify_hit!("W3COS_STREAM_PREPARED_LIST_REUSE");
    }
    if differing != 0 {
        #[cfg(test)]
        {
            REUSE_STATS.with(|stats| {
                let (hits, mismatches) = stats.get();
                stats.set((hits, mismatches + 1));
            });
            PREPARED_LIST_STATS.with(|stats| {
                let (hits, mismatches) = stats.get();
                stats.set((hits, mismatches + 1));
            });
        }
        eprintln!(
            "[stream-prepared-list-reuse-verify] mismatch: early partial raster differs from full render ({differing} pixels)"
        );
    }
    eprintln!(
        "[md-stream-reuse] hit rows={top}..{bottom} scroll={} differing_pixels={differing}",
        state.offset.1 - previous.offset.1
    );
    restore(Some(state));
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
    let _canvas_clear = crate::render_cpu::CanvasClearGuard::enter(artifact.canvas_background);
    let previous = take();
    // Headless checksum frames call render_document_rgba (force_cpu=false);
    // without Skia they still rasterize with the CPU pixmap.
    let cpu_raster = force_cpu || cfg!(not(feature = "skia"));
    let state = if cpu_raster {
        current_state(width, height, flat, layout_results, scroll_info)
    } else {
        None
    };
    let verify = mode() == 2;
    if let (Some(previous), Some(state)) = (previous, state) {
        match try_render(
            previous,
            state,
            nodes,
            scroll_info,
            artifact,
            layout_results,
            changes,
        ) {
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
            PREPARED_LIST_MODE_OVERRIDE.with(|value| value.set(None));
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

    fn make_table(rows: usize, bg: &str, border: &str) -> u32 {
        let table = crate::dom::create_element("table");
        crate::dom::set_style_property(table, "border-collapse", "collapse");
        crate::dom::set_style_property(table, "width", "260px");
        crate::dom::set_style_property(table, "background", bg);
        for r in 0..rows {
            let tr = crate::dom::create_element("tr");
            for c in 0..2 {
                let td = crate::dom::create_element("td");
                crate::dom::set_style_property(td, "border", border);
                crate::dom::set_style_property(td, "padding", "4px");
                crate::dom::set_style_property(
                    td,
                    "background",
                    if (r + c) % 2 == 0 {
                        "#f7f9ff"
                    } else {
                        "#e6eeff"
                    },
                );
                crate::dom::append_child(
                    td,
                    crate::dom::create_text_node(&format!("cell {r}-{c}")),
                );
                crate::dom::append_child(tr, td);
            }
            crate::dom::append_child(table, tr);
        }
        table
    }

    #[test]
    fn prepared_list_reuse_hits_and_matches_full_and_verify() {
        let _reset = OverrideReset;
        let edits = [
            Edit::AppendText(1),
            Edit::AppendText(2),
            Edit::Append(1),
            Edit::AppendText(3),
            Edit::ScrollBottom,
            Edit::AppendText(4),
            Edit::Append(1),
            Edit::ScrollBottom,
        ];
        PREPARED_LIST_MODE_OVERRIDE.with(|v| v.set(Some(0)));
        let (legacy, legacy_hits) = sequence(1, false, false, true, &edits);

        PREPARED_LIST_STATS.with(|s| s.set((0, 0)));
        PREPARED_LIST_MODE_OVERRIDE.with(|v| v.set(Some(1)));
        let (early, early_hits) = sequence(1, false, false, true, &edits);
        let (pl_hits, pl_mism) = prepared_list_stats();

        PREPARED_LIST_STATS.with(|s| s.set((0, 0)));
        PREPARED_LIST_MODE_OVERRIDE.with(|v| v.set(Some(2)));
        let (verify, _) = sequence(1, false, false, true, &edits);
        let (verify_hits, verify_mism) = prepared_list_stats();

        assert!(legacy_hits > 0 && early_hits > 0 && pl_hits > 0 && verify_hits > 0);
        assert_eq!(pl_mism, 0);
        assert_eq!(verify_mism, 0);
        assert_eq!(legacy.len(), early.len());
        for (i, ((a, b), c)) in legacy.iter().zip(&early).zip(&verify).enumerate() {
            assert!(
                a == b,
                "frame {i} differs between legacy and early prepared list"
            );
            assert!(a == c, "frame {i} differs in prepared-list verify mode");
        }
    }

    #[test]
    fn prepared_list_reuse_collapsed_table_parity() {
        let _reset = OverrideReset;
        let run = |pl_mode: u8| -> (Vec<Vec<u8>>, (u64, u64)) {
            MODE_OVERRIDE.with(|v| v.set(Some(1)));
            PREPARED_LIST_MODE_OVERRIDE.with(|v| v.set(Some(pl_mode)));
            reset();
            let body = crate::dom::body_id();
            crate::dom::set_style_property(body, "margin", "0");
            let scroller = crate::dom::create_element("div");
            crate::dom::set_style_property(scroller, "width", "300px");
            crate::dom::set_style_property(scroller, "height", "200px");
            crate::dom::set_style_property(scroller, "overflow", "auto");
            crate::dom::set_style_property(scroller, "background", "#ffffff");
            crate::dom::set_style_property(scroller, "padding-bottom", "2px");
            // Off-band collapsed table above the viewport.
            crate::dom::append_child(scroller, make_table(6, "#eef2ff", "2px solid #334477"));
            for i in 0..10 {
                crate::dom::append_child(scroller, row(&format!("mid {i}"), "#f0f0f0"));
            }
            // Collapsed table at the bottom (visible in damage band).
            let bottom_table = make_table(3, "#fff6e6", "2px solid #aa5500");
            crate::dom::append_child(scroller, bottom_table);
            let tail_row = row("after table 0", "#ddeeff");
            crate::dom::append_child(scroller, tail_row);
            crate::dom::append_child(body, scroller);
            // Fixed scroll offset near bottom so tail edits keep delta == 0 while
            // the damage band overlaps bottom_table.
            crate::dom::set_scroll_offset(scroller, None, Some(300.0));

            let mut frames = vec![frame()];
            PREPARED_LIST_STATS.with(|s| s.set((0, 0)));

            // Edit text in the row immediately below bottom_table (damage band overlaps table).
            let tail_text = crate::dom::children(tail_row)[0];
            crate::dom::set_text_content(tail_text, "after table 0 token1");
            frames.push(frame());

            // Append a row right below the collapsed table.
            crate::dom::append_child(scroller, row("after table 1", "#ddeeff"));
            frames.push(frame());

            // Edit text inside the collapsed table itself.
            let trs = crate::dom::children(bottom_table);
            let tds = crate::dom::children(*trs.last().expect("tr"));
            let cell_text = crate::dom::children(tds[0])[0];
            crate::dom::set_text_content(cell_text, "cell updated");
            frames.push(frame());

            // Append another row after table edit to verify recovery.
            crate::dom::append_child(scroller, row("after table 2", "#ffeedd"));
            frames.push(frame());

            (frames, prepared_list_stats())
        };

        let (legacy, _) = run(0);
        let (early, (early_hits, early_mism)) = run(1);
        let (verify, (verify_hits, verify_mism)) = run(2);
        assert!(
            early_hits > 0,
            "collapsed table sequence must hit early reuse"
        );
        assert!(verify_hits > 0, "verify must exercise early reuse");
        assert_eq!(early_mism, 0);
        assert_eq!(verify_mism, 0);
        for (i, ((a, b), c)) in legacy.iter().zip(&early).zip(&verify).enumerate() {
            assert!(a == b, "table frame {i} differs between legacy and early");
            assert!(a == c, "table frame {i} differs in verify mode");
        }
    }

    #[test]
    fn prepared_list_reuse_fallback_on_index_shift_and_style_change() {
        let _reset = OverrideReset;
        let run = |pl_mode: u8| -> (Vec<Vec<u8>>, (u64, u64)) {
            MODE_OVERRIDE.with(|v| v.set(Some(1)));
            PREPARED_LIST_MODE_OVERRIDE.with(|v| v.set(Some(pl_mode)));
            let scroller = build(false, false);
            // Concrete scroll offset so tail appends keep delta == 0.
            crate::dom::set_scroll_offset(scroller, None, Some(580.0));
            let mut frames = vec![frame()];
            PREPARED_LIST_STATS.with(|s| s.set((0, 0)));

            // Hit frame: tail append.
            crate::dom::append_child(scroller, row("tail 1", "#ffe0e0"));
            frames.push(frame());

            // Fallback: index shift via insert_before at index 0.
            let first = crate::dom::children(scroller)[0];
            let inserted = row("prepended", "#ccffcc");
            crate::dom::insert_before(scroller, inserted, first);
            frames.push(frame());

            // Fallback: container style change on an existing row.
            let last = *crate::dom::children(scroller).last().expect("last");
            crate::dom::set_style_property(last, "background", "#ff9999");
            frames.push(frame());

            // Recover and hit again on subsequent tail append.
            crate::dom::append_child(scroller, row("tail 2", "#e0e0ff"));
            frames.push(frame());

            (frames, prepared_list_stats())
        };

        let (legacy, _) = run(0);
        let (early, (early_hits, early_mism)) = run(1);
        let (verify, (verify_hits, verify_mism)) = run(2);
        assert!(
            early_hits >= 2,
            "expected hits before and after fallbacks, got {early_hits}"
        );
        assert!(verify_hits >= 2);
        assert_eq!(early_mism, 0);
        assert_eq!(verify_mism, 0);
        for (i, ((a, b), c)) in legacy.iter().zip(&early).zip(&verify).enumerate() {
            assert!(
                a == b,
                "fallback frame {i} differs between legacy and early"
            );
            assert!(a == c, "fallback frame {i} differs in verify mode");
        }
    }

    #[test]
    fn has_background_image_treats_none_and_empty_as_absent() {
        let mut style = Style::default();
        assert!(!has_background_image(&style));
        style.set_background_image(Some(String::new()));
        assert!(!has_background_image(&style));
        style.set_background_image(Some("   ".to_string()));
        assert!(!has_background_image(&style));
        style.set_background_image(Some("none".to_string()));
        assert!(!has_background_image(&style));
        style.set_background_image(Some(" NONE ".to_string()));
        assert!(!has_background_image(&style));
        style.set_background_image(Some("url(bg.png)".to_string()));
        assert!(has_background_image(&style));
        style.set_background_image(Some("linear-gradient(#fff, #000)".to_string()));
        assert!(has_background_image(&style));
    }

    #[test]
    fn scrolled_by_walks_nested_scrollers_and_requires_tracking() {
        let mut lr = layout::LayoutResults::empty();
        // 0: root, 1: body, 2: outer scroller, 3: nested <pre>, 4: code text, 5: static overlay
        lr.scroll_ancestor = vec![None, None, None, Some(2), Some(3), None];
        let zero = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        // Direct child of outer scroller (2): Ok(true)
        assert_eq!(scrolled_by(&lr, 3, 2), Ok(true));
        // Outside outer scroller: Ok(false)
        assert_eq!(scrolled_by(&lr, 5, 2), Ok(false));
        // Nested node (4 -> 3 -> 2) with intermediate 3 NOT in clip_only_nodes: Err
        assert!(scrolled_by(&lr, 4, 2).is_err());
        // Once intermediate 3 is tracked in clip_only_nodes: Ok(true)
        lr.clip_only_nodes.push((3, zero));
        assert_eq!(scrolled_by(&lr, 4, 2), Ok(true));
        // Cycle protection
        lr.scroll_ancestor[2] = Some(3);
        assert!(scrolled_by(&lr, 4, 99).is_err());
    }
}
