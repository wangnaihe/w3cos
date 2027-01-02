//! Scroll-shift CPU rasterization for retained headless scroll frames.
//!
//! When only a single scroll container's vertical offset changes by an integer
//! device-pixel delta strictly smaller than its clip height, shift the previous
//! CPU pixmap inside the scroller's clip rect and repaint only the newly
//! exposed strip (including page background and ancestors behind the scroller),
//! leaving pixels outside the scroller untouched.
//!
//! Controlled by `W3COS_HEADLESS_SCROLL_SHIFT=0|1|verify` (default `1`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::OnceLock;

use anyhow::Result;
use w3cos_std::component::ComponentKind;
use w3cos_std::style::{Position, Style};

use crate::layout::{self, LayoutRect};
use crate::paint_artifact::PaintArtifact;
use crate::render_cpu::{
    self, ClipMaskCache, exposed_scroll_strip, paint_escapes_clip, paint_influence_bounds,
    rects_intersect, render_frame, render_headless_scroll_shift,
};

use super::{
    CHECKSUM_ONLY, CPU_PIXMAP, LAST_FRAME_CHECKSUM, LAST_FRAME_CHECKSUM_FRESH, frame_byte_checksum,
};

#[cfg(test)]
thread_local! {
    static MODE_OVERRIDE: Cell<Option<u8>> = const { Cell::new(None) };
}

/// `W3COS_HEADLESS_SCROLL_SHIFT=0|1|verify` (default `1`).
pub(super) fn mode() -> u8 {
    #[cfg(test)]
    if let Some(m) = MODE_OVERRIDE.with(Cell::get) {
        return m;
    }
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_HEADLESS_SCROLL_SHIFT").ok().as_deref() {
            Some("0" | "false") => 0,
            Some("verify") => 2,
            _ => 1,
        },
    )
}

#[derive(Clone)]
struct ScrollShiftSnapshot {
    width: u32,
    height: u32,
    structure: u64,
    artifact_id: u64,
    viewport_scroll: (f32, f32),
    scroller_offsets: Vec<(usize, f32, f32)>,
    cached_eligible: Option<(usize, usize, Result<LayoutRect, &'static str>)>,
}

pub(super) struct ScrollShiftContext {
    pub(super) structure: u64,
    pub(super) artifact_id: u64,
    pub(super) viewport_scroll: (f32, f32),
    pub(super) scroll_only: bool,
    pub(super) cull_refreshed: bool,
}

thread_local! {
    static SNAPSHOT: RefCell<Option<ScrollShiftSnapshot>> = const { RefCell::new(None) };
    static CLIP_MASKS: RefCell<ClipMaskCache> = RefCell::new(ClipMaskCache::default());
    static SHIFT_STATS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
    static VERIFY_STATS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

thread_local! {
    static NEXT_ARTIFACT_ID: Cell<u64> = const { Cell::new(1) };
}

pub(super) fn next_artifact_id() -> u64 {
    NEXT_ARTIFACT_ID.with(|id| {
        let cur = id.get();
        id.set(cur.wrapping_add(1));
        cur
    })
}

#[cfg(test)]
thread_local! {
    static CHECKSUM_MODE_OVERRIDE: Cell<Option<u8>> = const { Cell::new(None) };
}

/// `W3COS_SCROLL_REGION_CHECKSUM=0|1|verify` (default `1`).
pub(super) fn checksum_mode() -> u8 {
    #[cfg(test)]
    if let Some(m) = CHECKSUM_MODE_OVERRIDE.with(Cell::get) {
        return m;
    }
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        match std::env::var("W3COS_SCROLL_REGION_CHECKSUM")
            .ok()
            .as_deref()
        {
            Some("0" | "false") => 0,
            Some("verify") => 2,
            _ => 1,
        }
    })
}

/// Weighted byte sum over `rgba[start..end]` using absolute byte-index weights
/// `(i % 251) + 1`, matching `frame_byte_checksum`.
fn weighted_byte_sum(rgba: &[u8], start: usize, end: usize) -> u64 {
    let mut sum = 0u64;
    let mut index = start;
    while index < end {
        let factor0 = (index % 251) + 1;
        let run = (252 - factor0).min(end - index);
        let slice = &rgba[index..index + run];
        let mut factor = factor0 as u64;
        let mut offset = 0usize;
        while offset + 4 <= slice.len() {
            let factor1 = factor + 1;
            let factor2 = factor + 2;
            let factor3 = factor + 3;
            sum = sum
                .wrapping_add(u64::from(slice[offset]).wrapping_mul(factor))
                .wrapping_add(u64::from(slice[offset + 1]).wrapping_mul(factor1))
                .wrapping_add(u64::from(slice[offset + 2]).wrapping_mul(factor2))
                .wrapping_add(u64::from(slice[offset + 3]).wrapping_mul(factor3));
            factor += 4;
            offset += 4;
        }
        while offset < slice.len() {
            sum = sum.wrapping_add(u64::from(slice[offset]).wrapping_mul(factor));
            factor += 1;
            offset += 1;
        }
        index += run;
    }
    sum
}

struct ScrollRegionChecksumCache {
    width: usize,
    height: usize,
    b0: usize,
    b1: usize,
    mid_sums: Vec<u64>,
    total: u64,
}

impl ScrollRegionChecksumCache {
    fn build(rgba: &[u8], width: usize, height: usize, x0: usize, x1: usize) -> Self {
        let row_bytes = width * 4;
        let b0 = x0 * 4;
        let b1 = x1 * 4;
        let mut total = rgba.len() as u64;
        let mut mid_sums = vec![0u64; height];
        for (y, mid_slot) in mid_sums.iter_mut().enumerate() {
            let row_start = y * row_bytes;
            let left = weighted_byte_sum(rgba, row_start, row_start + b0);
            let mid = weighted_byte_sum(rgba, row_start + b0, row_start + b1);
            let right = weighted_byte_sum(rgba, row_start + b1, row_start + row_bytes);
            *mid_slot = mid;
            total = total
                .wrapping_add(left)
                .wrapping_add(mid)
                .wrapping_add(right);
        }
        Self {
            width,
            height,
            b0,
            b1,
            mid_sums,
            total,
        }
    }

    fn update_region(&mut self, rgba: &[u8], y0: usize, y1: usize) -> u64 {
        let row_bytes = self.width * 4;
        let b0 = self.b0;
        let b1 = self.b1;
        for y in y0..y1 {
            let row_start = y * row_bytes;
            let new_mid = weighted_byte_sum(rgba, row_start + b0, row_start + b1);
            let old_mid = self.mid_sums[y];
            self.total = self.total.wrapping_sub(old_mid).wrapping_add(new_mid);
            self.mid_sums[y] = new_mid;
        }
        self.total
    }
}

thread_local! {
    static REGION_CHECKSUM: RefCell<Option<ScrollRegionChecksumCache>> = const { RefCell::new(None) };
    static CHECKSUM_VERIFY_STATS: Cell<(u64, u64)> = const { Cell::new((0, 0)) };
}

pub(super) fn clear_checksum_cache() {
    REGION_CHECKSUM.with(|slot| *slot.borrow_mut() = None);
}

fn compute_scroll_region_checksum(
    rgba: &[u8],
    width: usize,
    height: usize,
    region: (usize, usize, usize, usize),
) -> u64 {
    let ck_mode = checksum_mode();
    if ck_mode == 0 {
        clear_checksum_cache();
        return frame_byte_checksum(rgba);
    }
    let (x0, y0, x1, y1) = region;
    let b0 = x0 * 4;
    let b1 = x1 * 4;
    let cached = REGION_CHECKSUM.with(|slot| {
        let mut slot = slot.borrow_mut();
        match slot.as_mut() {
            Some(cache)
                if cache.width == width
                    && cache.height == height
                    && cache.b0 == b0
                    && cache.b1 == b1 =>
            {
                cache.update_region(rgba, y0, y1)
            }
            _ => {
                let cache = ScrollRegionChecksumCache::build(rgba, width, height, x0, x1);
                let total = cache.total;
                *slot = Some(cache);
                total
            }
        }
    });
    if ck_mode == 2 {
        let full = frame_byte_checksum(rgba);
        let mismatch = u64::from(cached != full);
        CHECKSUM_VERIFY_STATS.with(|s| {
            let (checked, mismatches) = s.get();
            s.set((checked + 1, mismatches + mismatch));
        });
        eprintln!(
            "[scroll-region-checksum-verify] region=({x0},{y0},{x1},{y1}) mismatch={mismatch}"
        );
        return full;
    }
    cached
}

pub(super) fn clear() {
    SNAPSHOT.with(|slot| *slot.borrow_mut() = None);
    clear_checksum_cache();
}

pub(super) fn record_snapshot(
    width: u32,
    height: u32,
    structure: u64,
    artifact_id: u64,
    viewport_scroll: (f32, f32),
    scroller_offsets: Vec<(usize, f32, f32)>,
) {
    clear_checksum_cache();
    SNAPSHOT.with(|slot| {
        *slot.borrow_mut() = Some(ScrollShiftSnapshot {
            width,
            height,
            structure,
            artifact_id,
            viewport_scroll,
            scroller_offsets,
            cached_eligible: None,
        });
    });
}

fn is_integer_px(v: f32) -> bool {
    v.is_finite() && (v - v.round()).abs() <= 1e-4
}

fn has_any_border(style: &Style) -> bool {
    style.border_width() > 0.001
        || style.border_top_width().is_some_and(|w| w > 0.001)
        || style.border_right_width().is_some_and(|w| w > 0.001)
        || style.border_bottom_width().is_some_and(|w| w > 0.001)
        || style.border_left_width().is_some_and(|w| w > 0.001)
}

fn has_background_image(style: &Style) -> bool {
    style
        .background_image()
        .as_deref()
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("none"))
}

fn has_css_filter(style: &Style) -> bool {
    style
        .filter()
        .as_deref()
        .is_some_and(|v| !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("none"))
}

fn style_has_visual_effects(style: &Style) -> bool {
    style.opacity < 0.999
        || style.backdrop_blur().is_some()
        || has_css_filter(style)
        || !style.transform().is_identity()
}

fn scroller_style_safe(style: &Style) -> bool {
    !style_has_visual_effects(style)
        && !has_any_border(style)
        && style.border_radius() <= 0.001
        && style.outline_width() <= 0.001
        && !style.has_box_shadow()
        && !has_background_image(style)
        && !matches!(style.position, Position::Fixed | Position::Sticky)
}

fn rect_contains(outer: LayoutRect, inner: LayoutRect) -> bool {
    outer.x <= inner.x + 1e-4
        && outer.y <= inner.y + 1e-4
        && outer.x + outer.width >= inner.x + inner.width - 1e-4
        && outer.y + outer.height >= inner.y + inner.height - 1e-4
}

fn is_visually_empty(kind: &ComponentKind, style: &Style) -> bool {
    matches!(
        kind,
        ComponentKind::Root | ComponentKind::Box | ComponentKind::Column | ComponentKind::Row
    ) && style.background.a == 0
        && !has_background_image(style)
        && !has_any_border(style)
        && style.outline_width() <= 0.001
        && !style.has_box_shadow()
        && style.backdrop_blur().is_none()
        && !has_css_filter(style)
}

fn is_uniform_background_covering(
    rect: LayoutRect,
    kind: &ComponentKind,
    style: &Style,
    clip_rect: LayoutRect,
) -> bool {
    matches!(
        kind,
        ComponentKind::Root | ComponentKind::Box | ComponentKind::Column | ComponentKind::Row
    ) && rect_contains(rect, clip_rect)
        && !style_has_visual_effects(style)
        && !has_any_border(style)
        && style.border_radius() <= 0.001
        && style.outline_width() <= 0.001
        && !style.has_box_shadow()
        && !has_background_image(style)
}

fn is_descendant_of(mut idx: usize, ancestor: usize, scroll_ancestor: &[Option<usize>]) -> bool {
    while let Some(parent) = scroll_ancestor.get(idx).copied().flatten() {
        if parent == ancestor {
            return true;
        }
        idx = parent;
    }
    false
}

fn check_static_eligibility(
    scroll_idx: usize,
    clip_rect: LayoutRect,
    width: u32,
    height: u32,
    nodes: &[(usize, LayoutRect, &ComponentKind, &Style)],
    layout_results: &layout::LayoutResults,
    artifact: &PaintArtifact,
) -> Result<LayoutRect, &'static str> {
    if !is_integer_px(clip_rect.x)
        || !is_integer_px(clip_rect.y)
        || !is_integer_px(clip_rect.width)
        || !is_integer_px(clip_rect.height)
    {
        return Err("non-integer clip rect");
    }
    if clip_rect.width <= 0.0
        || clip_rect.height <= 0.0
        || clip_rect.x < 0.0
        || clip_rect.y < 0.0
        || clip_rect.x + clip_rect.width > width as f32 + 1e-4
        || clip_rect.y + clip_rect.height > height as f32 + 1e-4
    {
        return Err("clip rect outside viewport");
    }

    if layout_results
        .scroll_ancestor
        .get(scroll_idx)
        .copied()
        .flatten()
        .is_some()
    {
        return Err("nested scroller (has scroll ancestor)");
    }
    for &(other_idx, _, _) in &layout_results.scrollable_nodes {
        if other_idx != scroll_idx
            && is_descendant_of(other_idx, scroll_idx, &layout_results.scroll_ancestor)
        {
            return Err("nested scrollable descendant");
        }
    }
    for &(other_idx, _) in &layout_results.clip_only_nodes {
        if other_idx != scroll_idx
            && is_descendant_of(other_idx, scroll_idx, &layout_results.scroll_ancestor)
        {
            return Err("nested clip-only descendant");
        }
    }

    if artifact.sticky_owner.iter().any(Option::is_some) {
        return Err("sticky element present");
    }

    let mut scroller_pos: Option<usize> = None;
    let mut scroller_opaque = false;
    for (pos, &(idx, _, _, style)) in nodes.iter().enumerate() {
        if idx == scroll_idx {
            if !scroller_style_safe(style) {
                return Err("unsafe scroller style");
            }
            scroller_opaque = style.background.a == 255;
            scroller_pos = Some(pos);
            break;
        }
    }
    let Some(scroller_pos) = scroller_pos else {
        return Err("scroller not in paint list");
    };

    for (pos, &(idx, rect, kind, style)) in nodes.iter().enumerate() {
        if idx == scroll_idx {
            continue;
        }
        let desc = is_descendant_of(idx, scroll_idx, &layout_results.scroll_ancestor);
        if desc {
            if matches!(style.position, Position::Fixed | Position::Sticky) {
                return Err("fixed/sticky descendant");
            }
            if matches!(kind, ComponentKind::TextInput { .. }) {
                return Err("text input inside scroller");
            }
            if style_has_visual_effects(style) || paint_escapes_clip(style) {
                return Err("descendant has transform/opacity/filter");
            }
        } else if pos < scroller_pos {
            if matches!(style.position, Position::Fixed | Position::Sticky) {
                let bounds = paint_influence_bounds(rect, style);
                if rects_intersect(bounds, clip_rect) || paint_escapes_clip(style) {
                    return Err("fixed/sticky behind scroller");
                }
            }
            if !scroller_opaque {
                let bounds = paint_influence_bounds(rect, style);
                if (rects_intersect(bounds, clip_rect) || paint_escapes_clip(style))
                    && !is_visually_empty(kind, style)
                    && !is_uniform_background_covering(rect, kind, style, clip_rect)
                {
                    return Err("non-uniform background behind scroller");
                }
            }
        } else {
            if paint_escapes_clip(style) {
                return Err("post-scroller node escapes clip");
            }
            let bounds = paint_influence_bounds(rect, style);
            if rects_intersect(bounds, clip_rect) && !is_visually_empty(kind, style) {
                return Err("overlapping node painted after scroller");
            }
        }
    }

    Ok(clip_rect)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_render(
    width: u32,
    height: u32,
    ctx: &ScrollShiftContext,
    nodes: &[(usize, LayoutRect, &ComponentKind, &Style)],
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    scroller_offsets: &[(usize, f32, f32)],
    layout_results: &layout::LayoutResults,
    artifact: &PaintArtifact,
) -> Result<Option<Vec<u8>>> {
    let _canvas_clear = crate::render_cpu::CanvasClearGuard::enter(artifact.canvas_background);
    let run_mode = mode();
    if run_mode == 0 || !ctx.scroll_only {
        return Ok(None);
    }

    let candidate = SNAPSHOT.with(|slot| -> Result<(usize, f32, LayoutRect), &'static str> {
        let mut slot = slot.borrow_mut();
        let Some(snap) = slot.as_mut() else {
            return Err("no previous snapshot");
        };
        if snap.width != width || snap.height != height {
            return Err("viewport size changed");
        }
        if snap.structure != ctx.structure {
            return Err("dom structure changed");
        }
        if snap.artifact_id != ctx.artifact_id {
            return Err("retained artifact changed");
        }
        if snap.viewport_scroll != ctx.viewport_scroll {
            return Err("viewport scroll changed");
        }
        if snap.scroller_offsets.len() != scroller_offsets.len() {
            return Err("scroller count changed");
        }
        let mut changed: Option<(usize, f32)> = None;
        for (&(old_idx, old_x, old_y), &(new_idx, new_x, new_y)) in
            snap.scroller_offsets.iter().zip(scroller_offsets.iter())
        {
            if old_idx != new_idx {
                return Err("scroller index changed");
            }
            let dx = new_x - old_x;
            let dy = new_y - old_y;
            if dx.abs() > 1e-4 {
                return Err("horizontal scroll changed");
            }
            if dy.abs() > 1e-4 {
                if changed.is_some() {
                    return Err("multiple scrollers changed");
                }
                if !is_integer_px(dy) {
                    return Err("fractional scroll delta");
                }
                changed = Some((new_idx, dy.round()));
            }
        }
        let Some((scroll_idx, delta_y)) = changed else {
            return Err("zero scroll delta");
        };

        let Some(clip_rect) = layout_results
            .scrollable_nodes
            .iter()
            .find(|(idx, _, _)| *idx == scroll_idx)
            .map(|(_, rect, _)| *rect)
        else {
            return Err("scroller not in scrollable_nodes");
        };

        if exposed_scroll_strip(clip_rect, delta_y).is_none() {
            return Err("delta >= clip height");
        }

        if ctx.cull_refreshed {
            snap.cached_eligible = None;
        }
        let eligible = match &snap.cached_eligible {
            Some((cached_idx, cached_len, res))
                if *cached_idx == scroll_idx && *cached_len == nodes.len() =>
            {
                *res
            }
            _ => {
                let res = check_static_eligibility(
                    scroll_idx,
                    clip_rect,
                    width,
                    height,
                    nodes,
                    layout_results,
                    artifact,
                );
                snap.cached_eligible = Some((scroll_idx, nodes.len(), res));
                res
            }
        };
        let valid_clip = eligible?;
        Ok((scroll_idx, delta_y, valid_clip))
    });

    let (scroll_idx, delta_y, clip_rect) = match candidate {
        Ok(c) => c,
        Err(reason) => {
            if run_mode == 2 {
                eprintln!("[headless-scroll-shift-verify] fallback reason={reason}");
            }
            SHIFT_STATS.with(|s| {
                let (hits, fallbacks) = s.get();
                s.set((hits, fallbacks + 1));
            });
            return Ok(None);
        }
    };

    let has_valid_pixmap = CPU_PIXMAP.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|p| p.width() == width && p.height() == height)
    });
    if !has_valid_pixmap {
        SHIFT_STATS.with(|s| {
            let (hits, fallbacks) = s.get();
            s.set((hits, fallbacks + 1));
        });
        return Ok(None);
    }

    // Glyph origins are round()ed with halves away from zero, so an integer
    // pixel shift and a repaint at the new offset can disagree by one pixel
    // when a glyph origin of k + 0.5 is carried across zero. Repaint fully.
    if render_cpu::scroll_shift_glyph_rounding_unstable(
        nodes,
        layout::layout_font(),
        scroll_info,
        &layout_results.scroll_ancestor,
        scroll_idx,
        delta_y,
    ) {
        if run_mode == 2 {
            eprintln!(
                "[headless-scroll-shift-verify] fallback reason=glyph rounding not shift-invariant"
            );
        }
        SHIFT_STATS.with(|s| {
            let (hits, fallbacks) = s.get();
            s.set((hits, fallbacks + 1));
        });
        return Ok(None);
    }

    if super::headless_stream::mode() != 0 {
        super::headless_stream::clear();
    }

    let shifted_region = CPU_PIXMAP.with(|slot| -> Option<(usize, usize, usize, usize)> {
        let mut slot = slot.borrow_mut();
        let pixmap = slot.as_mut()?;
        CLIP_MASKS.with(|masks| {
            let mut masks = masks.borrow_mut();
            render_headless_scroll_shift(
                pixmap,
                nodes,
                layout::layout_font(),
                scroll_info,
                clip_rect,
                delta_y,
                &mut masks,
            )
        })
    });

    let Some(region) = shifted_region else {
        SHIFT_STATS.with(|s| {
            let (hits, fallbacks) = s.get();
            s.set((hits, fallbacks + 1));
        });
        return Ok(None);
    };

    if run_mode == 2 {
        let shifted_bytes =
            CPU_PIXMAP.with(|slot| slot.borrow().as_ref().expect("cpu pixmap").data().to_vec());
        CPU_PIXMAP.with(|slot| {
            let mut slot = slot.borrow_mut();
            let pixmap = slot.as_mut().expect("cpu pixmap");
            let mut clips = ClipMaskCache::default();
            render_frame(
                pixmap,
                nodes,
                layout::layout_font(),
                scroll_info,
                &HashMap::new(),
                None,
                &mut clips,
            );
            let full = pixmap.data();
            let differing_pixels = shifted_bytes
                .chunks_exact(4)
                .zip(full.chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            VERIFY_STATS.with(|s| {
                let (checked, mismatches) = s.get();
                s.set((checked + 1, mismatches + u64::from(differing_pixels > 0)));
            });
            eprintln!(
                "[headless-scroll-shift-verify] delta_y={delta_y} clip=({},{},{},{}) differing_pixels={differing_pixels}",
                clip_rect.x, clip_rect.y, clip_rect.width, clip_rect.height
            );
            clear_checksum_cache();
            LAST_FRAME_CHECKSUM.with(|cell| cell.set(frame_byte_checksum(full)));
            LAST_FRAME_CHECKSUM_FRESH.with(|cell| cell.set(true));
        });
    } else {
        CPU_PIXMAP.with(|slot| {
            let slot = slot.borrow();
            let pixmap = slot.as_ref().expect("cpu pixmap");
            let checksum = compute_scroll_region_checksum(
                pixmap.data(),
                width as usize,
                height as usize,
                region,
            );
            LAST_FRAME_CHECKSUM.with(|cell| cell.set(checksum));
            LAST_FRAME_CHECKSUM_FRESH.with(|cell| cell.set(true));
        });
    }

    SHIFT_STATS.with(|s| {
        let (hits, fallbacks) = s.get();
        s.set((hits + 1, fallbacks));
    });

    SNAPSHOT.with(|slot| {
        if let Some(snap) = slot.borrow_mut().as_mut() {
            snap.scroller_offsets.clear();
            snap.scroller_offsets.extend_from_slice(scroller_offsets);
        }
    });

    if CHECKSUM_ONLY.with(Cell::get) {
        return Ok(Some(Vec::new()));
    }
    let bytes = CPU_PIXMAP.with(|slot| slot.borrow().as_ref().expect("cpu pixmap").data().to_vec());
    Ok(Some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use w3cos_std::color::Color;
    use w3cos_std::style::Overflow;

    fn make_row_style(bg: Color) -> Style {
        let mut style = Style::default();
        style.background = bg;
        style.font_size = 14.0;
        style.line_height = 24.0 / 14.0;
        style
    }

    fn make_scroller_style(bg: Color) -> Style {
        let mut style = Style::default();
        style.background = bg;
        *style.overflow_y_mut() = Some(Overflow::Auto);
        style
    }

    #[test]
    fn shift_raster_matches_full_render_pixel_for_pixel() {
        let width = 512u32;
        let height = 400u32;
        let clip_rect = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 420.0,
            height: 360.0,
        };
        let font = layout::layout_font();
        let root_style = Style::default();
        let scroller_style = make_scroller_style(Color::TRANSPARENT);
        let row_style = make_row_style(Color {
            r: 0xee,
            g: 0xf3,
            b: 0xff,
            a: 255,
        });
        let text_style = Style {
            font_size: 14.0,
            line_height: 24.0 / 14.0,
            color: Color {
                r: 16,
                g: 24,
                b: 40,
                a: 255,
            },
            ..Style::default()
        };

        let row_count = 60usize;
        let mut kinds: Vec<ComponentKind> = Vec::with_capacity(2 + row_count * 2);
        let mut rects: Vec<LayoutRect> = Vec::with_capacity(2 + row_count * 2);
        kinds.push(ComponentKind::Box);
        rects.push(LayoutRect {
            x: 0.0,
            y: 0.0,
            width: width as f32,
            height: 360.0,
        });
        kinds.push(ComponentKind::Box);
        rects.push(clip_rect);
        for i in 0..row_count {
            let y = (i as f32) * 26.0;
            kinds.push(ComponentKind::Box);
            rects.push(LayoutRect {
                x: 0.0,
                y,
                width: 420.0,
                height: 24.0,
            });
            kinds.push(ComponentKind::Text {
                content: format!("styled {}", i % 50),
            });
            rects.push(LayoutRect {
                x: 0.0,
                y,
                width: 420.0,
                height: 24.0,
            });
        }

        let nodes: Vec<(usize, LayoutRect, &ComponentKind, &Style)> = (0..kinds.len())
            .map(|idx| {
                let style = if idx == 0 {
                    &root_style
                } else if idx == 1 {
                    &scroller_style
                } else if idx % 2 == 0 {
                    &row_style
                } else {
                    &text_style
                };
                (idx, rects[idx], &kinds[idx], style)
            })
            .collect();

        let make_scroll_info = |sy: f32| -> Vec<Option<(f32, f32, LayoutRect)>> {
            let mut info = vec![None; kinds.len()];
            for slot in info.iter_mut().skip(2) {
                *slot = Some((0.0, sy, clip_rect));
            }
            info
        };

        let mut shifted = tiny_skia::Pixmap::new(width, height).unwrap();
        let mut reference = tiny_skia::Pixmap::new(width, height).unwrap();
        let mut shift_clips = ClipMaskCache::default();
        let mut ref_clips = ClipMaskCache::default();

        let si0 = make_scroll_info(0.0);
        render_frame(
            &mut shifted,
            &nodes,
            font,
            &si0,
            &HashMap::new(),
            None,
            &mut shift_clips,
        );

        // Rows are descendants of the scroller (index 1).
        let mut scroll_ancestor = vec![None; kinds.len()];
        for slot in scroll_ancestor.iter_mut().skip(2) {
            *slot = Some(1);
        }
        let mut shifted_steps = 0;

        for &(new_sy, dy) in &[
            (120.0f32, 120.0f32),
            (240.0, 120.0),
            (120.0, -120.0),
            (146.0, 26.0),
            (120.0, -26.0),
            (124.0, 4.0),
            (120.0, -4.0),
            (121.0, 1.0),
        ] {
            let si = make_scroll_info(new_sy);
            if render_cpu::scroll_shift_glyph_rounding_unstable(
                &nodes,
                font,
                &si,
                &scroll_ancestor,
                1,
                dy,
            ) {
                // try_render falls back to a full raster on this frame because
                // glyph rounding is not shift-invariant here.
                render_frame(
                    &mut shifted,
                    &nodes,
                    font,
                    &si,
                    &HashMap::new(),
                    None,
                    &mut shift_clips,
                );
                continue;
            }
            shifted_steps += 1;
            let region = render_headless_scroll_shift(
                &mut shifted,
                &nodes,
                font,
                &si,
                clip_rect,
                dy,
                &mut shift_clips,
            )
            .expect("shift should succeed");
            assert_eq!(region, (0, 0, 420, 360));

            render_frame(
                &mut reference,
                &nodes,
                font,
                &si,
                &HashMap::new(),
                None,
                &mut ref_clips,
            );
            let diff_px = shifted
                .data()
                .chunks_exact(4)
                .zip(reference.data().chunks_exact(4))
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(
                diff_px, 0,
                "shifted raster must match full render_frame at scrollTop={new_sy} (dy={dy})"
            );
        }
        // Frames the shift path handles must still be exercised.
        assert!(shifted_steps > 0, "no step took the shift path");
    }

    #[test]
    fn eligibility_rejects_fallbacks() {
        let clip = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 200.0,
        };
        let scroller_style = make_scroller_style(Color::TRANSPARENT);
        let normal_style = Style::default();
        let artifact = PaintArtifact::default();

        let mut overlay_style = Style::default();
        overlay_style.background = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let box_kind = ComponentKind::Box;
        let nodes = vec![
            (0usize, clip, &box_kind, &scroller_style),
            (
                1usize,
                LayoutRect {
                    x: 10.0,
                    y: 10.0,
                    width: 50.0,
                    height: 50.0,
                },
                &box_kind,
                &overlay_style,
            ),
        ];
        let mut lr = layout::LayoutResults::empty();
        lr.scroll_ancestor = vec![None, None];
        lr.scrollable_nodes = vec![(
            0,
            clip,
            layout::ScrollExtent {
                max_x: 0.0,
                max_y: 1000.0,
            },
        )];
        assert!(check_static_eligibility(0, clip, 400, 400, &nodes, &lr, &artifact).is_err());

        let input_kind = ComponentKind::TextInput {
            value: String::new(),
            placeholder: String::new(),
            secure: false,
        };
        let nodes_input = vec![
            (0usize, clip, &box_kind, &scroller_style),
            (
                1usize,
                LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 24.0,
                },
                &input_kind,
                &normal_style,
            ),
        ];
        lr.scroll_ancestor = vec![None, Some(0)];
        assert!(check_static_eligibility(0, clip, 400, 400, &nodes_input, &lr, &artifact).is_err());

        let mut transformed_style = Style::default();
        transformed_style.transform_mut().translate_x = 5.0;
        let nodes_tf = vec![
            (0usize, clip, &box_kind, &scroller_style),
            (
                1usize,
                LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 24.0,
                },
                &box_kind,
                &transformed_style,
            ),
        ];
        assert!(check_static_eligibility(0, clip, 400, 400, &nodes_tf, &lr, &artifact).is_err());

        let nodes_ok = vec![
            (0usize, clip, &box_kind, &scroller_style),
            (
                1usize,
                LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 24.0,
                },
                &box_kind,
                &normal_style,
            ),
        ];
        assert_eq!(
            check_static_eligibility(0, clip, 400, 400, &nodes_ok, &lr, &artifact),
            Ok(clip)
        );
    }

    #[test]
    fn eligibility_rejects_nested_sticky_and_non_uniform_bg() {
        let clip = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 200.0,
            height: 200.0,
        };
        let scroller_style = make_scroller_style(Color::TRANSPARENT);
        let box_kind = ComponentKind::Box;

        // Nested scroller (scroll_idx has a scroll ancestor) -> rejected.
        let nodes = vec![(1usize, clip, &box_kind, &scroller_style)];
        let mut lr = layout::LayoutResults::empty();
        lr.scroll_ancestor = vec![None, Some(0)];
        lr.scrollable_nodes = vec![
            (
                0,
                clip,
                layout::ScrollExtent {
                    max_x: 0.0,
                    max_y: 500.0,
                },
            ),
            (
                1,
                clip,
                layout::ScrollExtent {
                    max_x: 0.0,
                    max_y: 500.0,
                },
            ),
        ];
        let artifact = PaintArtifact::default();
        assert!(check_static_eligibility(1, clip, 400, 400, &nodes, &lr, &artifact).is_err());

        // Sticky owner present -> rejected.
        let mut sticky_artifact = PaintArtifact::default();
        sticky_artifact.sticky_owner = vec![Some(0)];
        lr.scroll_ancestor = vec![None];
        lr.scrollable_nodes = vec![(
            0,
            clip,
            layout::ScrollExtent {
                max_x: 0.0,
                max_y: 500.0,
            },
        )];
        let nodes0 = vec![(0usize, clip, &box_kind, &scroller_style)];
        assert!(
            check_static_eligibility(0, clip, 400, 400, &nodes0, &lr, &sticky_artifact).is_err()
        );

        // Non-uniform partial background behind transparent scroller -> rejected.
        let mut partial_bg = Style::default();
        partial_bg.background = Color {
            r: 10,
            g: 20,
            b: 30,
            a: 255,
        };
        let nodes_bg = vec![
            (
                0usize,
                LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 100.0,
                    height: 100.0,
                },
                &box_kind,
                &partial_bg,
            ),
            (1usize, clip, &box_kind, &scroller_style),
        ];
        lr.scroll_ancestor = vec![None, None];
        lr.scrollable_nodes = vec![(
            1,
            clip,
            layout::ScrollExtent {
                max_x: 0.0,
                max_y: 500.0,
            },
        )];
        assert!(check_static_eligibility(1, clip, 400, 400, &nodes_bg, &lr, &artifact).is_err());

        // Delta >= clip height -> exposed_scroll_strip returns None.
        assert!(exposed_scroll_strip(clip, 200.0).is_none());
        assert!(exposed_scroll_strip(clip, -250.0).is_none());
        assert!(exposed_scroll_strip(clip, 0.0).is_none());
        // Non-integer delta rejected by is_integer_px.
        assert!(!is_integer_px(12.5));
        assert!(is_integer_px(120.0));
    }

    #[test]
    fn region_checksum_matches_full_frame_checksum_across_updates() {
        let width = 1024usize;
        let height = 768usize;
        let mut rgba = vec![0u8; width * height * 4];
        for (i, b) in rgba.iter_mut().enumerate() {
            *b = ((i.wrapping_mul(31) ^ (i >> 5)) & 0xff) as u8;
        }
        let region = (0usize, 0usize, 420usize, 360usize);
        let mut cache = ScrollRegionChecksumCache::build(&rgba, width, height, region.0, region.2);
        assert_eq!(cache.total, frame_byte_checksum(&rgba));

        for step in 1u8..=5 {
            for y in region.1..region.3 {
                let row_start = y * width * 4;
                for x in region.0..region.2 {
                    let off = row_start + x * 4;
                    rgba[off] = rgba[off].wrapping_add(step.wrapping_mul(7));
                    rgba[off + 1] = rgba[off + 1].wrapping_add(step.wrapping_mul(13));
                    rgba[off + 2] = rgba[off + 2].wrapping_add(step.wrapping_mul(19));
                    rgba[off + 3] = 255;
                }
            }
            let inc = cache.update_region(&rgba, region.1, region.3);
            let full = frame_byte_checksum(&rgba);
            assert_eq!(
                inc, full,
                "step {step} incremental checksum must equal full checksum"
            );
        }

        let region2 = (64usize, 40usize, 300usize, 220usize);
        let mut cache2 =
            ScrollRegionChecksumCache::build(&rgba, width, height, region2.0, region2.2);
        assert_eq!(cache2.total, frame_byte_checksum(&rgba));
        for y in region2.1..region2.3 {
            let row_start = y * width * 4;
            for x in region2.0..region2.2 {
                let off = row_start + x * 4;
                rgba[off] ^= 0x5a;
                rgba[off + 2] ^= 0xa5;
            }
        }
        assert_eq!(
            cache2.update_region(&rgba, region2.1, region2.3),
            frame_byte_checksum(&rgba)
        );
    }
}
