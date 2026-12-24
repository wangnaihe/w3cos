//! Shared glyph positions for compatible word fragments on one resolved line.
use crate::{layout::LayoutRect, paint_artifact::PaintArtifact, render_skia, skia_text_run};
use skia_safe::{Canvas, GlyphId, Point, Typeface};
use std::collections::{HashMap, HashSet};
use w3cos_std::fxhash::{FxBuildHasher, FxHashMap};

/// Paint client sets: membership only (FxHash, like Blink's integer-keyed
/// HashSet; std's SipHash dominated these per-frame sets).
type ClientSet = HashSet<usize, FxBuildHasher>;
use std::sync::Arc;
use w3cos_std::style::{Display, TextDirection};
use w3cos_std::{ComponentKind, Style};

#[derive(Clone)]
struct GlyphSlice {
    origin_x: f32,
    face: Typeface,
    glyphs: Vec<GlyphId>,
    positions: Vec<Point>,
    glyph_font_sizes: Vec<f32>,
    /// Origin-relative geometric ink for the last font this slice painted
    /// with: the whole slice (clip culling) and each same-size glyph range.
    /// Pure in (face, size, scale, skew, embolden), the key of the per-glyph
    /// outline cache, so a fragment kept across frames does not look up
    /// every glyph's outline again.
    ink: std::cell::RefCell<Option<SliceInk>>,
}

#[derive(Clone)]
struct SliceInk {
    font: (u32, u32, u32, u32, bool),
    whole: Option<skia_safe::Rect>,
    ranges: Vec<Option<skia_safe::Rect>>,
}

fn ink_font_key(font: &skia_safe::Font) -> (u32, u32, u32, u32, bool) {
    (
        font.typeface().unique_id(),
        font.size().to_bits(),
        font.scale_x().to_bits(),
        font.skew_x().to_bits(),
        font.is_embolden(),
    )
}

impl GlyphSlice {
    fn slice_ink(&self, font: &skia_safe::Font) -> std::cell::Ref<'_, SliceInk> {
        let key = ink_font_key(font);
        if self.ink.borrow().as_ref().is_none_or(|ink| ink.font != key) {
            let mut ranges = Vec::new();
            skia_text_run::visit_glyph_fonts(
                font,
                &self.glyph_font_sizes,
                self.glyphs.len(),
                |font, range| {
                    ranges.push(skia_text_run::geometric_ink_bounds(
                        font,
                        &self.glyphs[range.clone()],
                        &self.positions[range],
                    ));
                },
            );
            // Same fold as `geometric_ink_bounds_with_sizes`.
            let mut whole = skia_safe::Rect::default();
            let mut known = true;
            for bounds in &ranges {
                match bounds {
                    Some(bounds) => whole.join(bounds),
                    None => known = false,
                }
            }
            let whole = known.then_some(whole);
            *self.ink.borrow_mut() = Some(SliceInk {
                font: key,
                whole,
                ranges,
            });
        }
        std::cell::Ref::map(self.ink.borrow(), |ink| ink.as_ref().expect("slice ink"))
    }
}

struct SourceDecoration {
    x: f32,
    width: f32,
    runs: Vec<GlyphSlice>,
}

pub(crate) fn remove_generated_border_edges(style: &mut Style, has_source_run: bool) {
    if has_source_run
        || style
            .custom_properties()
            .as_ref()
            .is_some_and(|properties| properties.contains_key(w3cos_std::inline_text::SOURCE_RUN))
    {
        // Logical slice edges affect fitting and painting, not font shaping.
        style.set_border_width(0.0);
        style.set_border_top_width(Some(0.0));
        style.set_border_right_width(Some(0.0));
        style.set_border_bottom_width(Some(0.0));
        style.set_border_left_width(Some(0.0));
    }
}

pub(crate) struct Fragment {
    source_x: f32,
    ascent: f32,
    runs: Vec<GlyphSlice>,
    decoration: Option<(Arc<SourceDecoration>, bool, bool)>,
}

/// Recover authored text nodes from their generated word/space pieces. Only
/// whitespace-delimited, cluster-safe boundaries may be shaped independently.
pub(crate) fn authored_word_groups(
    texts: &[&str],
    style: &Style,
) -> Option<Vec<(std::ops::Range<usize>, Vec<f32>)>> {
    let text = texts.concat();
    let ends = w3cos_std::inline_text::fragment_ends(&text, style)?;
    render_skia::measure_skia_inline_fragment_advances(texts, style)?;
    let mut boundaries = vec![0];
    for part in texts {
        boundaries.push(boundaries.last()? + part.len());
    }
    let mut start = 0;
    let mut groups = Vec::with_capacity(ends.len());
    for end in ends {
        if end < text.len()
            && !text[..end].chars().last().is_some_and(char::is_whitespace)
            && !text[end..].chars().next().is_some_and(char::is_whitespace)
        {
            return None;
        }
        let stop = boundaries.binary_search(&end).ok()?;
        if stop <= start {
            return None;
        }
        let mut advances =
            render_skia::measure_skia_inline_fragment_advances(&texts[start..stop], style)?;
        let advance: f32 = advances.iter().sum();
        *advances.last_mut()? += crate::text_layout::inline_layout_advance(advance) - advance;
        groups.push((start..stop, advances));
        start = stop;
    }
    Some(groups)
}

/// Keep source endpoints that fall inside a generated word. Both partitions
/// must be cluster-safe in the same complete shaping context; only used layout
/// advances gain the source's fractional remainder, never the glyph positions.
pub(crate) fn authored_fragment_word_advances(texts: &[&str], style: &Style) -> Option<Vec<f32>> {
    let text = texts.concat();
    let ends = w3cos_std::inline_text::fragment_ends(&text, style)?;
    let mut advances = render_skia::measure_skia_inline_fragment_advances(texts, style)?;
    let mut start = 0;
    let sources = ends
        .iter()
        .map(|end| {
            let source = &text[start..*end];
            start = *end;
            source
        })
        .collect::<Vec<_>>();
    let source_advances = render_skia::measure_skia_inline_fragment_advances(&sources, style)?;
    let mut word_ends = Vec::with_capacity(texts.len());
    let mut offset = 0;
    for word in texts {
        offset += word.len();
        word_ends.push(offset);
    }
    for (end, advance) in ends.into_iter().zip(source_advances) {
        let word = word_ends.partition_point(|word_end| *word_end < end);
        *advances.get_mut(word)? += crate::text_layout::inline_layout_advance(advance) - advance;
    }
    Some(advances)
}

impl Fragment {
    pub(crate) fn decoration_span(
        &self,
        rect: LayoutRect,
        kind: w3cos_std::style::TextDecoration,
    ) -> (f32, f32) {
        self.decoration
            .as_ref()
            .map_or((rect.x, rect.width), |(source, first, last)| {
                let leader = if kind == w3cos_std::style::TextDecoration::LineThrough {
                    *last
                } else {
                    *first
                };
                (
                    rect.x - self.source_x + source.x,
                    if leader { source.width } else { 0.0 },
                )
            })
    }

    pub(crate) fn baseline(&self, rect: LayoutRect) -> f32 {
        rect.y + self.ascent
    }

    pub(crate) fn ink_intercepts(
        &self,
        rect: LayoutRect,
        style: &Style,
        upper: f32,
        lower: f32,
    ) -> Vec<f32> {
        let mut intervals = Vec::new();
        let runs = self
            .decoration
            .as_ref()
            .map_or(&self.runs, |(source, _, _)| &source.runs);
        for run in runs {
            let origin = rect.x - self.source_x + run.origin_x;
            let font = skia_text_run::css_font_for_style(&run.face, style.font_size, style);
            skia_text_run::visit_glyph_fonts(
                &font,
                &run.glyph_font_sizes,
                run.glyphs.len(),
                |font, range| {
                    intervals.extend(
                        font.get_intercepts(
                            &run.glyphs[range.clone()],
                            &run.positions[range],
                            (upper, lower),
                            None,
                        )
                        .into_iter()
                        .map(|position| origin + position),
                    )
                },
            );
        }
        intervals
    }

    pub(crate) fn paint(&self, canvas: &Canvas, rect: LayoutRect, style: &Style) {
        let paint = render_skia::text_color_paint(style, style.opacity);
        static TRACE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let trace = *TRACE.get_or_init(|| std::env::var_os("W3COS_DUMP_HEADLESS_LAYOUT").is_some());
        for run in &self.runs {
            let font = skia_text_run::css_font_for_style(&run.face, style.font_size, style);
            let x = rect.x - self.source_x + run.origin_x;
            let baseline = rect.y + self.ascent;
            let visible = render_skia::glyph_ink_intersects_clip(canvas, x, baseline, || {
                run.slice_ink(&font).whole
            });
            if trace {
                eprintln!(
                    "W3COS_HEADLESS_GLYPH rect={rect:?} source_x={} origin={} baseline={baseline} face={:?} glyphs={} first={:?} visible={visible} clip={:?}",
                    self.source_x,
                    x,
                    run.face.family_name(),
                    run.glyphs.len(),
                    run.positions.first(),
                    canvas.local_clip_bounds()
                );
            }
            if !visible {
                continue;
            }
            let slice_ink = run.slice_ink(&font);
            let mut range_index = 0;
            skia_text_run::visit_glyph_fonts(
                &font,
                &run.glyph_font_sizes,
                run.glyphs.len(),
                |font, range| {
                    let ink = slice_ink.ranges[range_index]
                        .map(|bounds| bounds.with_offset((x, baseline)));
                    range_index += 1;
                    render_skia::draw_fractional_text(
                        canvas,
                        style,
                        &paint,
                        ink,
                        |target, paint| {
                            target.draw_glyphs_at(
                                &run.glyphs[range.clone()],
                                &run.positions[range.clone()],
                                (x, baseline),
                                font,
                                paint,
                            )
                        },
                    );
                },
            );
        }
    }
}

/// The artifact-wide inputs of [`build`]: they read every node, so a frame
/// that records several layers computes them once, not once per layer.
/// With `W3COS_SHAPING_INDEX_LAZY` they are found per queried owner instead.
pub(crate) struct ShapingIndex {
    eager: Option<EagerShapingIndex>,
    lazy: Option<std::cell::RefCell<LazyShapingIndex>>,
}

struct EagerShapingIndex {
    quote_words: HashSet<usize, w3cos_std::fxhash::FxBuildHasher>,
    /// Per inline owner, its children in tree order: one list of children
    /// grouped by owner, and each owner's range in it (built per frame from
    /// every node, so no per-node hashing or per-owner allocation).
    owner_children: Vec<usize>,
    owner_ranges: Vec<(u32, u32)>,
}

/// Per-frame memo of what a query has scanned.
#[derive(Default)]
struct LazyShapingIndex {
    quote_words: HashMap<usize, bool, w3cos_std::fxhash::FxBuildHasher>,
    children: HashMap<usize, std::rc::Rc<[usize]>, w3cos_std::fxhash::FxBuildHasher>,
    /// Start of the paint-only nodes appended after the source nodes.
    paint_only_start: Option<usize>,
}

/// An owner's children (see [`ShapingIndex::children_of`]).
pub(crate) enum OwnerChildren<'a> {
    Borrowed(&'a [usize]),
    Shared(std::rc::Rc<[usize]>),
}

impl std::ops::Deref for OwnerChildren<'_> {
    type Target = [usize];
    fn deref(&self) -> &[usize] {
        match self {
            OwnerChildren::Borrowed(children) => children,
            OwnerChildren::Shared(children) => children,
        }
    }
}

thread_local! {
    static SHAPING_INDEX_LAZY_MISMATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `W3COS_SHAPING_INDEX_LAZY` (default on; `=0` off): instead of indexing every
/// node's inline owner each frame, scan only the subtrees of the owners the
/// recorded layers ask about (preorder: an owner's subtree is the run after
/// it whose parents are at or after it, plus the paint-only tail).
/// `=verify` builds both and compares every answer. Same-session idle
/// wall A/B (16 rounds, with the style-adjust memo): on-screen message
/// frame -6.6% (13/16), last message -5.2% (13/16).
fn shaping_index_lazy_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_SHAPING_INDEX_LAZY").as_deref() {
            Ok("0") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

const GENERATED_QUOTE: &str = "--w3cos-internal-generated-quote";
const UNBROKEN_WORD: &str = "--w3cos-internal-unbroken-inline-word";

fn has_property(artifact: &PaintArtifact, index: usize, key: &str) -> bool {
    artifact.nodes[index]
        .style
        .custom_properties()
        .as_ref()
        .is_some_and(|p| p.contains_key(key))
}

impl LazyShapingIndex {
    fn paint_only_start(&mut self, artifact: &PaintArtifact) -> usize {
        *self.paint_only_start.get_or_insert_with(|| {
            let mut start = artifact.nodes.len();
            while start > 0 && artifact.nodes[start - 1].is_paint_only() {
                start -= 1;
            }
            start
        })
    }

    /// The nodes after `owner` in its preorder subtree, then the
    /// paint-only tail (whose parents may sit anywhere).
    fn subtree(&mut self, artifact: &PaintArtifact, owner: usize) -> (usize, usize, usize) {
        let tail = self.paint_only_start(artifact);
        let mut end = owner + 1;
        while end < tail
            && artifact.nodes[end]
                .parent
                .is_some_and(|parent| parent >= owner)
        {
            end += 1;
        }
        (end, tail, artifact.nodes.len())
    }

    fn is_quote_word(&mut self, artifact: &PaintArtifact, index: usize) -> bool {
        if index >= artifact.nodes.len() || !has_property(artifact, index, UNBROKEN_WORD) {
            return false;
        }
        if let Some(&known) = self.quote_words.get(&index) {
            return known;
        }
        let (end, tail, len) = self.subtree(artifact, index);
        let found = (index + 1..end).chain(tail.max(end)..len).any(|child| {
            artifact.nodes[child].parent == Some(index)
                && has_property(artifact, child, GENERATED_QUOTE)
        });
        self.quote_words.insert(index, found);
        found
    }

    fn inline_owner(&mut self, artifact: &PaintArtifact, mut parent: usize) -> Option<usize> {
        while self.is_quote_word(artifact, parent) {
            parent = artifact.nodes[parent].parent?;
        }
        Some(parent)
    }

    fn children_of(&mut self, artifact: &PaintArtifact, owner: usize) -> std::rc::Rc<[usize]> {
        if let Some(children) = self.children.get(&owner) {
            return children.clone();
        }
        let (end, tail, len) = self.subtree(artifact, owner);
        let mut children = Vec::new();
        for index in (owner + 1..end).chain(tail.max(end)..len) {
            if self.is_quote_word(artifact, index) {
                continue;
            }
            let Some(parent) = artifact.nodes[index].parent else {
                continue;
            };
            if self.inline_owner(artifact, parent) == Some(owner) {
                children.push(index);
            }
        }
        let children: std::rc::Rc<[usize]> = children.into();
        self.children.insert(owner, children.clone());
        children
    }
}

impl ShapingIndex {
    pub(crate) fn is_quote_word(&self, artifact: &PaintArtifact, index: usize) -> bool {
        let eager = self
            .eager
            .as_ref()
            .map(|eager| eager.quote_words.contains(&index));
        let Some(lazy) = &self.lazy else {
            return eager.unwrap_or(false);
        };
        let found = lazy.borrow_mut().is_quote_word(artifact, index);
        if let Some(eager) = eager
            && eager != found
        {
            eprintln!("[shaping-index-lazy] mismatch: quote word {index}");
            SHAPING_INDEX_LAZY_MISMATCHES.with(|count| count.set(count.get() + 1));
            return eager;
        }
        found
    }

    pub(crate) fn children_of(
        &self,
        artifact: &PaintArtifact,
        owner: usize,
    ) -> Option<OwnerChildren<'_>> {
        let eager = self.eager.as_ref().map(|eager| {
            eager.owner_ranges.get(owner).and_then(|&(start, len)| {
                (len > 0).then(|| &eager.owner_children[start as usize..(start + len) as usize])
            })
        });
        let Some(lazy) = &self.lazy else {
            return eager.flatten().map(OwnerChildren::Borrowed);
        };
        if owner >= artifact.nodes.len() {
            return None;
        }
        let found = lazy.borrow_mut().children_of(artifact, owner);
        if let Some(eager) = eager {
            w3cos_dom::verify_hit!("W3COS_SHAPING_INDEX_LAZY");
            if eager.unwrap_or(&[]) != &found[..] {
                eprintln!("[shaping-index-lazy] mismatch: children of {owner}");
                SHAPING_INDEX_LAZY_MISMATCHES.with(|count| count.set(count.get() + 1));
            }
            return eager.map(OwnerChildren::Borrowed);
        }
        (!found.is_empty()).then_some(OwnerChildren::Shared(found))
    }
}

pub(crate) fn index(artifact: &PaintArtifact) -> ShapingIndex {
    let mode = shaping_index_lazy_mode();
    ShapingIndex {
        eager: (mode != 1).then(|| eager_index(artifact)),
        lazy: (mode != 0).then(Default::default),
    }
}

fn eager_index(artifact: &PaintArtifact) -> EagerShapingIndex {
    // No-break quote words constrain line fitting, not the shaping extent
    // of the adjacent authored text. Recover the transparent word's inline
    // owner so its text can share glyph slices with later spaces/words.
    // Keep quote operators themselves as distinct source/style barriers.
    let quote_words = artifact
        .nodes
        .iter()
        .filter_map(|node| {
            if !node
                .style
                .custom_properties()
                .as_ref()
                .is_some_and(|p| p.contains_key("--w3cos-internal-generated-quote"))
            {
                return None;
            }
            let parent = node.parent?;
            artifact.nodes[parent]
                .style
                .custom_properties()
                .as_ref()
                .is_some_and(|p| p.contains_key("--w3cos-internal-unbroken-inline-word"))
                .then_some(parent)
        })
        .collect::<HashSet<_, w3cos_std::fxhash::FxBuildHasher>>();
    let inline_owner = |mut parent: usize| -> Option<usize> {
        while quote_words.contains(&parent) {
            parent = artifact.nodes[parent].parent?;
        }
        Some(parent)
    };
    let owners = artifact
        .nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            if quote_words.contains(&index) {
                None
            } else {
                node.parent.and_then(inline_owner)
            }
        })
        .collect::<Vec<_>>();
    // Counting sort by owner; children keep tree order within an owner.
    let mut owner_ranges = vec![(0u32, 0u32); artifact.nodes.len()];
    for owner in owners.iter().flatten() {
        if let Some(range) = owner_ranges.get_mut(*owner) {
            range.1 += 1;
        }
    }
    let mut next = 0u32;
    for range in &mut owner_ranges {
        range.0 = next;
        next += range.1;
    }
    let mut owner_children = vec![0usize; next as usize];
    let mut fill = owner_ranges.iter().map(|range| range.0).collect::<Vec<_>>();
    for (index, owner) in owners.iter().enumerate() {
        if let Some(owner) = *owner
            && let Some(slot) = fill.get_mut(owner)
        {
            owner_children[*slot as usize] = index;
            *slot += 1;
        }
    }
    EagerShapingIndex {
        quote_words,
        owner_children,
        owner_ranges,
    }
}

/// Shared glyph fragments per client box, and (TEXT_OBJECTS) per virtual
/// word piece of a text leaf.
#[derive(Default)]
pub(crate) struct Shaped {
    nodes: FxHashMap<usize, std::rc::Rc<Fragment>>,
    pub(crate) pieces: FxHashMap<(usize, u32), std::rc::Rc<Fragment>>,
}

impl std::ops::Deref for Shaped {
    type Target = FxHashMap<usize, std::rc::Rc<Fragment>>;
    fn deref(&self) -> &Self::Target {
        &self.nodes
    }
}

pub(crate) fn build(
    artifact: &PaintArtifact,
    clients: impl Iterator<Item = usize>,
    face: &Typeface,
) -> Shaped {
    build_with_index(artifact, clients, face, &index(artifact))
}

pub(crate) fn build_with_index(
    artifact: &PaintArtifact,
    clients: impl Iterator<Item = usize>,
    face: &Typeface,
    shaping_index: &ShapingIndex,
) -> Shaped {
    let clients = clients.collect::<ClientSet>();
    let mut pieces = FxHashMap::default();
    let is_quote_word = |index: usize| shaping_index.is_quote_word(artifact, index);
    let inline_owner = |mut parent: usize| -> Option<usize> {
        while is_quote_word(parent) {
            parent = artifact.nodes[parent].parent?;
        }
        Some(parent)
    };
    let same_source_style = |first: usize, current: usize| {
        let a = &artifact.nodes[first];
        let b = &artifact.nodes[current];
        if a.style == b.style && a.text_source_run() == b.text_source_run() {
            return true;
        }
        let mut edge_free_a = a.style.as_style().clone();
        let mut edge_free_b = b.style.as_style().clone();
        remove_generated_border_edges(&mut edge_free_a, a.text_source_run().is_some());
        remove_generated_border_edges(&mut edge_free_b, b.text_source_run().is_some());
        if edge_free_a == edge_free_b && a.text_source_run() == b.text_source_run() {
            return true;
        }
        if ![a.parent, b.parent]
            .into_iter()
            .flatten()
            .any(|parent| is_quote_word(parent))
        {
            return false;
        }
        // The no-break wrapper assigns flex-shrink:0 to its children for
        // fitting only. This must not become an authored shaping boundary.
        let mut a = a.style.clone();
        let mut b = b.style.clone();
        a.set_flex_shrink(1.0);
        b.set_flex_shrink(1.0);
        a == b
    };
    let parents = clients
        .iter()
        .filter_map(|index| inline_owner(artifact.nodes.get(*index)?.parent?))
        .collect::<ClientSet>();
    // Only an LTR inline formatting context shapes across its children:
    // test that before looking its children up.
    let shapes_children = |parent: usize| {
        let style = &artifact.nodes[parent].style;
        matches!(
            style.display,
            Display::Block | Display::Flex | Display::Inline
        ) && style.direction() == TextDirection::Ltr
            && style
                .custom_properties()
                .as_ref()
                .is_some_and(|properties| {
                    properties.contains_key("--w3cos-internal-inline-formatting-context")
                })
    };
    let siblings = parents
        .iter()
        .filter(|parent| shapes_children(**parent))
        .filter_map(|parent| {
            shaping_index
                .children_of(artifact, *parent)
                .map(|children| (*parent, children))
        });
    let cache_mode = owner_shape_cache_mode();
    let cache_frame = (cache_mode != 0).then(|| OwnerShapeFrame {
        face_id: face.unique_id(),
        revision: crate::font_face::FontRegistry::global().revision(),
    });
    let mut result = FxHashMap::default();
    let text_objects = crate::layout_ng::text_objects();
    for (parent, children) in siblings {
        if text_objects
            && children.iter().any(|&child| {
                crate::paint_artifact::is_virtual_words(&artifact.nodes[child].style)
                    && !artifact.text_fragments_of(child).is_empty()
            })
        {
            shape_owner_units(
                artifact,
                &children,
                &clients,
                face,
                &is_quote_word,
                &mut result,
                &mut pieces,
            );
            continue;
        }
        let cached = cache_frame
            .as_ref()
            .and_then(|frame| owner_shape_cache_get(artifact, parent, &children, &clients, frame));
        if cache_mode == 1 && cached.is_some() {
            result.extend(
                cached
                    .unwrap()
                    .into_iter()
                    .map(|(offset, fragment)| (parent + offset as usize, fragment)),
            );
            continue;
        }
        let mut owner_fragments: Vec<(usize, std::rc::Rc<Fragment>)> = Vec::new();
        let mut group_firsts = Vec::new();
        let eligible = |index: usize| {
            artifact.rect_by_index[index].is_some_and(|rect| {
                rect.width > 0.0 && {
                    let node = &artifact.nodes[index];
                    let mut style = node.style.clone();
                    if node.text_source_run().is_some() {
                        // Decoration is paint-only for generated pieces of
                        // one source. Do not relax the layout classifier.
                        style.set_text_decoration(w3cos_std::style::TextDecoration::None);
                        remove_generated_border_edges(&mut style, true);
                    }
                    // A forced break terminates layout, but contributes no
                    // glyph to the preceding word's shaping context.
                    let paint_kind = match &node.kind {
                        ComponentKind::Text { content } if content.ends_with('\u{2028}') => {
                            std::borrow::Cow::Owned(ComponentKind::Text {
                                content: content.strip_suffix('\u{2028}').unwrap().into(),
                            })
                        }
                        // No copy of the text for the common case.
                        kind => std::borrow::Cow::Borrowed(kind),
                    };
                    crate::layout::is_plain_inline_word_fragment(&paint_kind, &style)
                }
            })
        };
        let mut start = 0;
        while start < children.len() {
            let first = children[start];
            if !eligible(first) {
                start += 1;
                continue;
            }
            let mut end = start + 1;
            while end < children.len() {
                if matches!(&artifact.nodes[children[end - 1]].kind,
                    ComponentKind::Text { content } if content.ends_with('\u{2028}'))
                {
                    break;
                }
                let previous = artifact.rect_by_index[children[end - 1]].unwrap();
                let current = children[end];
                if !eligible(current) || !same_source_style(first, current) {
                    break;
                }
                let rect = artifact.rect_by_index[current].unwrap();
                if (rect.y - previous.y).abs() > 0.01
                    || (rect.x - previous.x - previous.width).abs() > 0.01
                {
                    break;
                }
                end += 1;
            }
            if let Some(mut fragments) = shape_group(&children[start..end], artifact, face) {
                share_source_decoration(&mut fragments, artifact, &clients);
                group_firsts.push(children[start]);
                owner_fragments.extend(
                    fragments
                        .into_iter()
                        .map(|(index, fragment)| (index, std::rc::Rc::new(fragment))),
                );
            }
            start = end;
        }
        if let Some(frame) = &cache_frame {
            if let Some(cached) = cached {
                w3cos_dom::verify_hit!("W3COS_OWNER_SHAPE_CACHE");
                // verify: the reused fragments must be the ones just shaped.
                let same = cached.len() == owner_fragments.len()
                    && cached
                        .iter()
                        .zip(&owner_fragments)
                        .all(|((offset, a), (index, b))| {
                            parent + *offset as usize == *index && same_fragment(a, b)
                        });
                if !same {
                    eprintln!("[owner-shape-cache] mismatch: owner {parent}");
                    OWNER_SHAPE_CACHE_MISMATCHES.with(|count| count.set(count.get() + 1));
                }
            }
            owner_shape_cache_put(
                artifact,
                parent,
                &children,
                &clients,
                frame,
                &owner_fragments,
                &group_firsts,
            );
        }
        result.extend(owner_fragments);
    }
    Shaped {
        nodes: result,
        pieces,
    }
}

/// TEXT_OBJECTS: one shaping unit, a client box or a virtual word piece.
struct Unit<'a> {
    index: usize,
    piece: Option<u32>,
    text: &'a str,
    rect: LayoutRect,
    style: &'a Style,
    client: bool,
}

/// [`build_with_index`]'s grouping for an owner with virtual word leaves:
/// each piece takes the place of the word box lowering used to make, so the
/// groups, glyph slices and shared decorations are those of the word boxes.
fn shape_owner_units(
    artifact: &PaintArtifact,
    children: &[usize],
    clients: &ClientSet,
    face: &Typeface,
    is_quote_word: &dyn Fn(usize) -> bool,
    result: &mut FxHashMap<usize, std::rc::Rc<Fragment>>,
    pieces: &mut FxHashMap<(usize, u32), std::rc::Rc<Fragment>>,
) {
    let band = artifact
        .cull_band
        .filter(|_| crate::headless::skip_culled_paint_nodes_on());
    let unmarked = children
        .iter()
        .filter(|&&child| crate::paint_artifact::is_virtual_words(&artifact.nodes[child].style))
        .map(|&child| {
            let mut style = artifact.nodes[child].style.as_style().clone();
            if let Some(properties) = style.custom_properties_mut().as_mut() {
                properties.remove(w3cos_dom::document::VIRTUAL_WORDS);
            }
            (child, style)
        })
        .collect::<FxHashMap<_, _>>();
    let mut units = Vec::with_capacity(children.len() * 4);
    for &child in children {
        let node = &artifact.nodes[child];
        let fragments = artifact.text_fragments_of(child);
        if let Some(style) = unmarked.get(&child)
            && !fragments.is_empty()
        {
            for (number, (rect, text)) in fragments.iter().enumerate() {
                let culled =
                    band.is_some_and(|(top, bottom)| rect.y + rect.height < top || rect.y > bottom);
                units.push(Unit {
                    index: child,
                    piece: Some(number as u32),
                    text,
                    rect: *rect,
                    style,
                    client: clients.contains(&child) && !culled,
                });
            }
            continue;
        }
        let ComponentKind::Text { content } = &node.kind else {
            units.push(Unit {
                index: child,
                piece: None,
                text: "",
                rect: artifact.rect_by_index[child].unwrap_or(LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                }),
                style: node.style.as_style(),
                client: clients.contains(&child),
            });
            continue;
        };
        units.push(Unit {
            index: child,
            piece: None,
            text: content,
            rect: artifact.rect_by_index[child].unwrap_or(LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            }),
            style: node.style.as_style(),
            client: clients.contains(&child),
        });
    }
    let has_rect =
        |unit: &Unit| unit.piece.is_some() || artifact.rect_by_index[unit.index].is_some();
    let eligible = |unit: &Unit| {
        has_rect(unit)
            && unit.rect.width > 0.0
            && matches!(artifact.nodes[unit.index].kind, ComponentKind::Text { .. })
            && {
                let mut style = unit.style.clone();
                if artifact.nodes[unit.index].text_source_run().is_some() {
                    style.set_text_decoration(w3cos_std::style::TextDecoration::None);
                    remove_generated_border_edges(&mut style, true);
                }
                let kind = ComponentKind::Text {
                    content: unit
                        .text
                        .strip_suffix('\u{2028}')
                        .unwrap_or(unit.text)
                        .into(),
                };
                crate::layout::is_plain_inline_word_fragment(&kind, &style)
            }
    };
    let same_source_style = |first: &Unit, current: &Unit| {
        let a = &artifact.nodes[first.index];
        let b = &artifact.nodes[current.index];
        if first.style == current.style && a.text_source_run() == b.text_source_run() {
            return true;
        }
        let mut edge_free_a = first.style.clone();
        let mut edge_free_b = current.style.clone();
        remove_generated_border_edges(&mut edge_free_a, a.text_source_run().is_some());
        remove_generated_border_edges(&mut edge_free_b, b.text_source_run().is_some());
        if edge_free_a == edge_free_b && a.text_source_run() == b.text_source_run() {
            return true;
        }
        if ![
            artifact.nodes[first.index].parent,
            artifact.nodes[current.index].parent,
        ]
        .into_iter()
        .flatten()
        .any(is_quote_word)
        {
            return false;
        }
        let mut a = first.style.clone();
        let mut b = current.style.clone();
        a.set_flex_shrink(1.0);
        b.set_flex_shrink(1.0);
        a == b
    };
    let mut start = 0;
    while start < units.len() {
        if !eligible(&units[start]) {
            start += 1;
            continue;
        }
        let mut end = start + 1;
        while end < units.len() {
            if units[end - 1].text.ends_with('\u{2028}') {
                break;
            }
            let previous = units[end - 1].rect;
            let current = &units[end];
            if !eligible(current) || !same_source_style(&units[start], current) {
                break;
            }
            let rect = current.rect;
            if (rect.y - previous.y).abs() > 0.01
                || (rect.x - previous.x - previous.width).abs() > 0.01
            {
                break;
            }
            end += 1;
        }
        let group = &units[start..end];
        if let Some(mut fragments) = shape_unit_group(group, face) {
            share_unit_decoration(group, &mut fragments, artifact);
            for (unit, fragment) in group.iter().zip(fragments) {
                let fragment = std::rc::Rc::new(fragment);
                match unit.piece {
                    Some(number) => {
                        pieces.insert((unit.index, number), fragment);
                    }
                    None => {
                        result.insert(unit.index, fragment);
                    }
                }
            }
        }
        start = end;
    }
}

/// [`share_source_decoration`] over shaping units.
fn share_unit_decoration(group: &[Unit], fragments: &mut [Fragment], artifact: &PaintArtifact) {
    let Some(first_unit) = group.first() else {
        return;
    };
    let style = first_unit.style;
    if artifact.nodes[first_unit.index].text_source_run().is_none()
        || (style.text_decoration() == w3cos_std::style::TextDecoration::None
            && artifact
                .ancestor_text_decorations(first_unit.index)
                .is_empty())
    {
        return;
    }
    let Some(first) = group.iter().position(|unit| unit.client) else {
        return;
    };
    let last = group.iter().rposition(|unit| unit.client).unwrap();
    let start = render_skia::text_content_box(first_unit.rect, style);
    let last_unit = group.last().unwrap();
    let end = render_skia::text_content_box(last_unit.rect, last_unit.style);
    let source = Arc::new(SourceDecoration {
        x: start.x,
        width: end.x + end.width - start.x,
        runs: fragments
            .iter()
            .flat_map(|fragment| fragment.runs.iter().cloned())
            .collect(),
    });
    for (position, fragment) in fragments.iter_mut().enumerate() {
        fragment.decoration = Some((source.clone(), position == first, position == last));
    }
}

/// `W3COS_CLUSTER_ORIGINS_VEC` (default on; `0` / `false` off; `verify` as
/// described below): `shape_group`
/// and `shape_unit_group` map each shaped cluster to the logical cursor
/// before it. They built a SipHash `HashMap<usize, f64>` per font run for
/// that. With this switch on they keep the (cluster, origin) pairs in a Vec
/// in shaping order instead and look a cluster up by binary search when the
/// clusters ascend strictly (the usual LTR case), else by a reverse scan
/// that, like the map, returns the last pair with that cluster. `verify`
/// uses the Vec and checks every lookup against the map
/// (`[cluster-origins-vec-verify]`).
fn cluster_origins_vec_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_CLUSTER_ORIGINS_VEC").ok().as_deref() {
            Some("0" | "false") => 0,
            Some("verify") => 2,
            _ => 1,
        },
    )
}

thread_local! {
    static CLUSTER_ORIGINS_VEC_MISMATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Cluster byte offset -> logical cursor before that cluster, in shaping order.
struct ClusterOrigins {
    entries: Vec<(usize, f64)>,
    ascending: bool,
}

impl ClusterOrigins {
    fn new(clusters: &[(usize, f32)]) -> Self {
        let mut cursor = 0.0_f64;
        let mut ascending = true;
        let mut entries = Vec::with_capacity(clusters.len());
        for &(cluster, advance) in clusters {
            if entries
                .last()
                .is_some_and(|&(previous, _): &(usize, f64)| previous >= cluster)
            {
                ascending = false;
            }
            entries.push((cluster, cursor));
            cursor += f64::from(advance);
        }
        Self { entries, ascending }
    }

    fn get(&self, cluster: &usize) -> Option<&f64> {
        if self.ascending {
            let index = self
                .entries
                .binary_search_by_key(cluster, |&(entry, _)| entry)
                .ok()?;
            Some(&self.entries[index].1)
        } else {
            self.entries
                .iter()
                .rev()
                .find(|&&(entry, _)| entry == *cluster)
                .map(|(_, origin)| origin)
        }
    }
}

enum RunClusterOrigins {
    Map(HashMap<usize, f64>),
    Vec(ClusterOrigins),
}

impl RunClusterOrigins {
    fn new(clusters: &[(usize, f32)]) -> Self {
        let mode = cluster_origins_vec_mode();
        if mode == 0 {
            let mut cursor = 0.0_f64;
            return Self::Map(
                clusters
                    .iter()
                    .map(|&(cluster, advance)| {
                        let entry = (cluster, cursor);
                        cursor += f64::from(advance);
                        entry
                    })
                    .collect(),
            );
        }
        let origins = ClusterOrigins::new(clusters);
        if mode == 2 {
            w3cos_dom::verify_hit!("W3COS_CLUSTER_ORIGINS_VEC");
        }
        Self::Vec(origins)
    }

    fn get(&self, cluster: &usize) -> Option<&f64> {
        match self {
            Self::Map(map) => map.get(cluster),
            Self::Vec(origins) => {
                let found = origins.get(cluster);
                if cluster_origins_vec_mode() == 2 {
                    Self::verify(origins, cluster, found);
                }
                found
            }
        }
    }

    #[cold]
    #[inline(never)]
    fn verify(origins: &ClusterOrigins, cluster: &usize, found: Option<&f64>) {
        let map = origins
            .entries
            .iter()
            .copied()
            .collect::<HashMap<usize, f64>>();
        let expected = map.get(cluster);
        if expected.map(|value| value.to_bits()) != found.map(|value| value.to_bits()) {
            CLUSTER_ORIGINS_VEC_MISMATCHES.with(|count| count.set(count.get() + 1));
            eprintln!(
                "[cluster-origins-vec-verify] mismatch: cluster {cluster} vec {found:?} map {expected:?}"
            );
        }
    }
}

/// [`shape_group`] over shaping units.
fn shape_unit_group(group: &[Unit], face: &Typeface) -> Option<Vec<Fragment>> {
    let style = group.first()?.style;
    let texts = group
        .iter()
        .map(|unit| unit.text.strip_suffix('\u{2028}').unwrap_or(unit.text))
        .collect::<Vec<_>>();
    if texts.len() < 3 || !texts.contains(&" ") {
        return None;
    }
    render_skia::measure_skia_inline_fragment_advances(&texts, style)?;
    let text = texts.concat();
    let mut boundaries = vec![0];
    for part in &texts {
        boundaries.push(boundaries.last()? + part.len());
    }
    let ascent = render_skia::text_baseline(0.0, style.font_size, face, style, &text);
    let origin = render_skia::text_content_box(group[0].rect, style).x;
    let mut fragments = group
        .iter()
        .map(|unit| Fragment {
            source_x: render_skia::text_content_box(unit.rect, unit.style).x,
            ascent,
            runs: Vec::new(),
            decoration: None,
        })
        .collect::<Vec<_>>();
    let mut byte_offset = 0;
    let mut run_origin = origin;
    let authored_groups = authored_word_groups(&texts, style);
    let mut source_cursor_bases = HashMap::<usize, f64>::new();
    for run in render_skia::css_font_runs(&text, face, style) {
        let shaped = skia_text_run::shape_visual_run_with_clusters(run.text, &run.typeface, style)?;
        let cluster_origins = RunClusterOrigins::new(&shaped.clusters);
        let mut slices = group
            .iter()
            .map(|_| GlyphSlice {
                origin_x: run_origin,
                face: run.typeface.clone(),
                glyphs: Vec::new(),
                positions: Vec::new(),
                glyph_font_sizes: Vec::new(),
                ink: Default::default(),
            })
            .collect::<Vec<_>>();
        for (glyph_index, ((glyph, position), cluster)) in shaped
            .glyphs
            .iter()
            .zip(&shaped.positions)
            .zip(&shaped.glyph_clusters)
            .enumerate()
        {
            let fragment = boundaries
                .partition_point(|boundary| *boundary <= byte_offset + cluster)
                .checked_sub(1)?;
            let slice = slices.get_mut(fragment)?;
            slice.glyphs.push(*glyph);
            if let Some(size) = shaped.glyph_font_sizes.get(glyph_index) {
                slice.glyph_font_sizes.push(*size);
            }
            if let Some((range, _)) = authored_groups
                .as_ref()
                .and_then(|groups| groups.iter().find(|(range, _)| range.contains(&fragment)))
            {
                let run_delta = f64::from(run_origin) - f64::from(origin);
                let base = *source_cursor_bases
                    .entry(range.start)
                    .or_insert(run_delta + cluster_origins.get(&cluster)?);
                let unit = &group[range.start];
                slice.origin_x = render_skia::text_content_box(unit.rect, unit.style).x;
                slice.positions.push(Point::new(
                    (run_delta + f64::from(position.x) - base) as f32,
                    position.y,
                ));
            } else {
                slice.positions.push(*position);
            }
        }
        for (fragment, slice) in fragments.iter_mut().zip(slices) {
            if !slice.glyphs.is_empty() {
                fragment.runs.push(slice);
            }
        }
        byte_offset += run.text.len();
        run_origin += shaped.advance;
    }
    Some(fragments)
}

/// `W3COS_OWNER_SHAPE_CACHE` (on by default; `=0` turns it off): keep each inline formatting
/// context's shaped glyph fragments across frames, like Blink keeps an
/// NGInlineNode's ShapeResult and a cached drawing for an unchanged client.
/// A re-recorded layer reuses an owner's fragments when everything they are
/// derived from is unchanged: the owner's style, its children (relative
/// offsets, kind, shared style, their parents' styles, x, width and the
/// vertical offset from the first child), which children are clients of
/// this recording, the face and the font registry revision, and the
/// ancestor-decoration test of each shared source decoration. Fragments
/// carry no y, so a box that only moves vertically keeps its glyphs.
/// `=verify` shapes anyway and compares. Idle 16-round A/B (07:28–07:31
/// CST Nov 21, same binary): on screen 48.08 -> 46.04 ms (-4.2%, faster in
/// 13/16 rounds), last message 44.36 -> 41.88 ms (-5.6%, 15/16).
fn owner_shape_cache_mode() -> u8 {
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_OWNER_SHAPE_CACHE").as_deref() {
            Ok("0" | "false") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

struct OwnerShapeFrame {
    face_id: skia_safe::typeface::TypefaceId,
    revision: u64,
}

struct OwnerShapeChild {
    offset: u32,
    parent_offset: Option<u32>,
    /// The parent's style when it is not the owner (a transparent quote
    /// word between them).
    parent_style: Option<w3cos_std::component::ComponentStyle>,
    style: w3cos_std::component::ComponentStyle,
    kind: ComponentKind,
    /// x, width, y - first child's y.
    rect: Option<(f32, f32, f32)>,
    client: bool,
}

struct OwnerShapeEntry {
    owner_style: w3cos_std::component::ComponentStyle,
    face_id: skia_safe::typeface::TypefaceId,
    revision: u64,
    children: Vec<OwnerShapeChild>,
    /// Per shared source decoration: its first fragment and whether its
    /// ancestors applied no text decoration.
    decorated_firsts: Vec<(u32, bool)>,
    fragments: Vec<(u32, std::rc::Rc<Fragment>)>,
}

thread_local! {
    static OWNER_SHAPE_CACHE: std::cell::RefCell<HashMap<u64, OwnerShapeEntry, w3cos_std::fxhash::FxBuildHasher>> = Default::default();
    static OWNER_SHAPE_CACHE_MISMATCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn owner_shape_key(artifact: &PaintArtifact, owner: usize, children: &[usize]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = w3cos_std::fxhash::FxHasher::default();
    (artifact.nodes[owner].style.as_style() as *const Style as usize).hash(&mut hasher);
    children.len().hash(&mut hasher);
    for &child in children.iter().take(2) {
        (child - owner).hash(&mut hasher);
        if let ComponentKind::Text { content } = &artifact.nodes[child].kind {
            content.hash(&mut hasher);
        }
    }
    hasher.finish()
}

fn owner_shape_child_rect(
    artifact: &PaintArtifact,
    index: usize,
    base_y: f32,
) -> Option<(f32, f32, f32)> {
    artifact.rect_by_index[index].map(|rect| (rect.x, rect.width, rect.y - base_y))
}

fn owner_shape_base_y(artifact: &PaintArtifact, children: &[usize]) -> f32 {
    children
        .first()
        .and_then(|&first| artifact.rect_by_index[first])
        .map_or(0.0, |rect| rect.y)
}

fn owner_shape_cache_get(
    artifact: &PaintArtifact,
    owner: usize,
    children: &[usize],
    clients: &ClientSet,
    frame: &OwnerShapeFrame,
) -> Option<Vec<(u32, std::rc::Rc<Fragment>)>> {
    let key = owner_shape_key(artifact, owner, children);
    OWNER_SHAPE_CACHE.with(|cache| {
        let cache = cache.borrow();
        let entry = cache.get(&key)?;
        if entry.face_id != frame.face_id
            || entry.revision != frame.revision
            || !entry.owner_style.ptr_eq(&artifact.nodes[owner].style)
            || entry.children.len() != children.len()
        {
            return None;
        }
        let base_y = owner_shape_base_y(artifact, children);
        for (known, &child) in entry.children.iter().zip(children) {
            let node = &artifact.nodes[child];
            let parent_offset = node.parent.map(|parent| parent.wrapping_sub(owner) as u32);
            if known.offset as usize != child - owner
                || known.parent_offset != parent_offset
                || !known.style.ptr_eq(&node.style)
                || known.client != clients.contains(&child)
                || known.rect != owner_shape_child_rect(artifact, child, base_y)
                || known.kind != node.kind
            {
                return None;
            }
            match (&known.parent_style, node.parent) {
                (None, Some(parent)) if parent == owner => {}
                (Some(style), Some(parent)) if parent != owner => {
                    if !style.ptr_eq(&artifact.nodes[parent].style) {
                        return None;
                    }
                }
                (None, None) => {}
                _ => return None,
            }
        }
        for &(first, undecorated) in &entry.decorated_firsts {
            if artifact
                .ancestor_text_decorations(owner + first as usize)
                .is_empty()
                != undecorated
            {
                return None;
            }
        }
        Some(entry.fragments.clone())
    })
}

fn owner_shape_cache_put(
    artifact: &PaintArtifact,
    owner: usize,
    children: &[usize],
    clients: &ClientSet,
    frame: &OwnerShapeFrame,
    fragments: &[(usize, std::rc::Rc<Fragment>)],
    group_firsts: &[usize],
) {
    let base_y = owner_shape_base_y(artifact, children);
    let children_keys = children
        .iter()
        .map(|&child| {
            let node = &artifact.nodes[child];
            OwnerShapeChild {
                offset: (child - owner) as u32,
                parent_offset: node.parent.map(|parent| parent.wrapping_sub(owner) as u32),
                parent_style: node
                    .parent
                    .filter(|parent| *parent != owner)
                    .map(|parent| artifact.nodes[parent].style.clone()),
                style: node.style.clone(),
                kind: node.kind.clone(),
                rect: owner_shape_child_rect(artifact, child, base_y),
                client: clients.contains(&child),
            }
        })
        .collect();
    // share_source_decoration reads a group's ancestor decorations only
    // for an undecorated source-run piece at its start.
    let decorated_firsts = group_firsts
        .iter()
        .filter(|&&first| {
            let style = &artifact.nodes[first].style;
            style.text_decoration() == w3cos_std::style::TextDecoration::None
                && style
                    .custom_properties()
                    .as_ref()
                    .is_some_and(|properties| {
                        properties.contains_key(w3cos_std::inline_text::SOURCE_RUN)
                    })
        })
        .map(|&first| {
            (
                (first - owner) as u32,
                artifact.ancestor_text_decorations(first).is_empty(),
            )
        })
        .collect();
    let entry = OwnerShapeEntry {
        owner_style: artifact.nodes[owner].style.clone(),
        face_id: frame.face_id,
        revision: frame.revision,
        children: children_keys,
        decorated_firsts,
        fragments: fragments
            .iter()
            .map(|(index, fragment)| ((*index - owner) as u32, fragment.clone()))
            .collect(),
    };
    let key = owner_shape_key(artifact, owner, children);
    OWNER_SHAPE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() >= 1 << 15 {
            cache.clear();
        }
        cache.insert(key, entry);
    });
}

fn same_slice(a: &GlyphSlice, b: &GlyphSlice) -> bool {
    a.origin_x.to_bits() == b.origin_x.to_bits()
        && a.face.unique_id() == b.face.unique_id()
        && a.glyphs == b.glyphs
        && a.positions == b.positions
        && a.glyph_font_sizes == b.glyph_font_sizes
}

pub(crate) fn same_fragment(a: &Fragment, b: &Fragment) -> bool {
    a.source_x.to_bits() == b.source_x.to_bits()
        && a.ascent.to_bits() == b.ascent.to_bits()
        && a.runs.len() == b.runs.len()
        && a.runs.iter().zip(&b.runs).all(|(a, b)| same_slice(a, b))
        && match (&a.decoration, &b.decoration) {
            (None, None) => true,
            (Some((a, a_first, a_last)), Some((b, b_first, b_last))) => {
                a_first == b_first
                    && a_last == b_last
                    && a.x.to_bits() == b.x.to_bits()
                    && a.width.to_bits() == b.width.to_bits()
                    && a.runs.len() == b.runs.len()
                    && a.runs.iter().zip(&b.runs).all(|(a, b)| same_slice(a, b))
            }
            _ => false,
        }
}

fn share_source_decoration(
    fragments: &mut [(usize, Fragment)],
    artifact: &PaintArtifact,
    clients: &ClientSet,
) {
    let Some((first_index, _)) = fragments.first() else {
        return;
    };
    let style = &artifact.nodes[*first_index].style;
    if !style
        .custom_properties()
        .as_ref()
        .is_some_and(|properties| properties.contains_key(w3cos_std::inline_text::SOURCE_RUN))
        || (style.text_decoration() == w3cos_std::style::TextDecoration::None
            && artifact.ancestor_text_decorations(*first_index).is_empty())
    {
        return;
    }
    let Some(first) = fragments
        .iter()
        .position(|(index, _)| clients.contains(index))
    else {
        return;
    };
    let last = fragments
        .iter()
        .rposition(|(index, _)| clients.contains(index))
        .unwrap();
    let start = render_skia::text_content_box(artifact.rect_by_index[*first_index].unwrap(), style);
    let last_index = fragments.last().unwrap().0;
    let end = render_skia::text_content_box(
        artifact.rect_by_index[last_index].unwrap(),
        &artifact.nodes[last_index].style,
    );
    let source = Arc::new(SourceDecoration {
        x: start.x,
        width: end.x + end.width - start.x,
        runs: fragments
            .iter()
            .flat_map(|(_, fragment)| fragment.runs.iter().cloned())
            .collect(),
    });
    for (position, (_, fragment)) in fragments.iter_mut().enumerate() {
        fragment.decoration = Some((source.clone(), position == first, position == last));
    }
}

fn shape_group(
    group: &[usize],
    artifact: &PaintArtifact,
    face: &Typeface,
) -> Option<Vec<(usize, Fragment)>> {
    let style = &artifact.nodes[*group.first()?].style;
    let texts = group
        .iter()
        .map(|index| {
            let ComponentKind::Text { content } = &artifact.nodes[*index].kind else {
                unreachable!()
            };
            content.strip_suffix('\u{2028}').unwrap_or(content.as_str())
        })
        .collect::<Vec<_>>();
    if texts.len() < 3 || !texts.contains(&" ") {
        return None;
    }
    // The same validation as line fitting rejects cluster cuts, reordering,
    // transforms and the deterministic Ahem/monospace compatibility paths.
    render_skia::measure_skia_inline_fragment_advances(&texts, style)?;
    let text = texts.concat();
    let mut boundaries = vec![0];
    for part in &texts {
        boundaries.push(boundaries.last()? + part.len());
    }
    let ascent = render_skia::text_baseline(0.0, style.font_size, face, style, &text);
    let origin = render_skia::text_content_box(artifact.rect_by_index[group[0]]?, style).x;
    let mut fragments = group
        .iter()
        .map(|index| {
            Some((
                *index,
                Fragment {
                    source_x: render_skia::text_content_box(
                        artifact.rect_by_index[*index]?,
                        &artifact.nodes[*index].style,
                    )
                    .x,
                    ascent,
                    runs: Vec::new(),
                    decoration: None,
                },
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    let mut byte_offset = 0;
    let mut run_origin = origin;
    let authored_groups = authored_word_groups(&texts, style);
    let mut source_cursor_bases = HashMap::<usize, f64>::new();
    for run in render_skia::css_font_runs(&text, face, style) {
        let shaped = skia_text_run::shape_visual_run_with_clusters(run.text, &run.typeface, style)?;
        let cluster_origins = RunClusterOrigins::new(&shaped.clusters);
        let mut slices = group
            .iter()
            .map(|_| GlyphSlice {
                origin_x: run_origin,
                face: run.typeface.clone(),
                glyphs: Vec::new(),
                positions: Vec::new(),
                glyph_font_sizes: Vec::new(),
                ink: Default::default(),
            })
            .collect::<Vec<_>>();
        for (glyph_index, ((glyph, position), cluster)) in shaped
            .glyphs
            .iter()
            .zip(&shaped.positions)
            .zip(&shaped.glyph_clusters)
            .enumerate()
        {
            let fragment = boundaries
                .partition_point(|boundary| *boundary <= byte_offset + cluster)
                .checked_sub(1)?;
            let slice = slices.get_mut(fragment)?;
            slice.glyphs.push(*glyph);
            if let Some(size) = shaped.glyph_font_sizes.get(glyph_index) {
                slice.glyph_font_sizes.push(*size);
            }
            if let Some((range, _)) = authored_groups
                .as_ref()
                .and_then(|groups| groups.iter().find(|(range, _)| range.contains(&fragment)))
            {
                // Like a ShapeResultView, retain the full shaping context but
                // start this authored slice at its used layout origin. Subtract
                // the logical cursor, not the first glyph's offset (marks may
                // have non-zero offsets). Generated words are not new slices.
                let run_delta = f64::from(run_origin) - f64::from(origin);
                let base = *source_cursor_bases
                    .entry(range.start)
                    .or_insert(run_delta + cluster_origins.get(&cluster)?);
                slice.origin_x = render_skia::text_content_box(
                    artifact.rect_by_index[group[range.start]]?,
                    &artifact.nodes[group[range.start]].style,
                )
                .x;
                slice.positions.push(Point::new(
                    (run_delta + f64::from(position.x) - base) as f32,
                    position.y,
                ));
            } else {
                // Without validated authored boundaries, keep full-run points
                // intact; rebasing each generated word loses subpixel context.
                slice.positions.push(*position);
            }
        }
        for ((_, fragment), slice) in fragments.iter_mut().zip(slices) {
            if !slice.glyphs.is_empty() {
                fragment.runs.push(slice);
            }
        }
        byte_offset += run.text.len();
        run_origin += shaped.advance;
    }
    Some(fragments)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::paint_artifact::PaintNode;
    use skia_safe::{AlphaType, Color, ColorType, FontMgr, FontStyle, ImageInfo, Surface};

    #[test]
    fn trailing_forced_break_keeps_the_last_word_in_shared_shaping() {
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Arial", FontStyle::normal())
            .unwrap();
        let style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.font_family = Some("sans-serif".into());
            __style.font_size = 16.0;
            __style
        };
        let parent = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-inline-formatting-context".into(),
                "1".into(),
            )])));
            __style
        };
        let words = ["Filler", " ", "Text"];
        let advances = render_skia::measure_skia_inline_fragment_advances(&words, &style).unwrap();
        let mut nodes = vec![PaintNode {
            kind: ComponentKind::Row,
            style: parent.into(),
            parent: None,
            sticky_counter_signal: None,
            source_run: None,
        }];
        let mut layouts = vec![(
            LayoutRect {
                x: 8.0,
                y: 8.0,
                width: 200.0,
                height: 22.0,
            },
            0,
        )];
        let mut x = 8.0;
        for (position, (word, width)) in words.iter().zip(advances).enumerate() {
            let content = if position == 2 {
                format!("{word}\u{2028}")
            } else {
                (*word).into()
            };
            nodes.push(PaintNode {
                kind: ComponentKind::Text { content },
                style: style.clone().into(),
                parent: Some(0),
                sticky_counter_signal: None,
                source_run: None,
            });
            layouts.push((
                LayoutRect {
                    x,
                    y: 8.0,
                    width,
                    height: 22.0,
                },
                position + 1,
            ));
            x += width;
        }
        let artifact = PaintArtifact::build(nodes, &layouts, 1);
        let slices = build(&artifact, [1, 2, 3].into_iter(), &face);
        assert_eq!(
            slices.len(),
            3,
            "a final forced line break must not split glyph shaping"
        );
        assert_eq!(slices[&3].runs[0].origin_x, 8.0);
    }

    #[test]
    fn generated_border_pieces_share_glyph_positions_without_losing_edges() {
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Arial", FontStyle::normal())
            .unwrap();
        let style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.font_family = Some("sans-serif".into());
            __style.font_size = 16.0;
            __style.set_border_width(3.0);
            __style.color = w3cos_std::Color::rgb(0, 128, 0);
            __style.set_border_color(w3cos_std::Color::rgb(0, 128, 0));
            __style.set_border_styles([Some(w3cos_std::style::BorderLineStyle::Solid); 4]);
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                w3cos_std::inline_text::SOURCE_RUN.into(),
                "text:1".into(),
            )])));
            __style
        };
        let parent = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-inline-formatting-context".into(),
                "1".into(),
            )])));
            __style
        };
        let mut nodes = vec![PaintNode {
            kind: ComponentKind::Row,
            style: parent.into(),
            parent: None,
            sticky_counter_signal: None,
            source_run: None,
        }];
        let mut layouts = vec![(
            LayoutRect {
                x: 8.0,
                y: 8.0,
                width: 400.0,
                height: 22.0,
            },
            0,
        )];
        let words = ["green", " ", "border"];
        let advances = render_skia::measure_skia_inline_fragment_advances(&words, &style).unwrap();
        let mut x = 8.0;
        for (position, (word, advance)) in words.iter().zip(advances).enumerate() {
            let mut piece = style.clone();
            piece.set_border_left_width(Some(if position == 0 { 3.0 } else { 0.0 }));
            piece.set_border_right_width(Some(if position == 2 { 3.0 } else { 0.0 }));
            let width =
                advance + piece.border_left_width().unwrap() + piece.border_right_width().unwrap();
            let index = nodes.len();
            nodes.push(PaintNode {
                kind: ComponentKind::Text {
                    content: (*word).into(),
                },
                style: piece.into(),
                parent: Some(0),
                sticky_counter_signal: None,
                source_run: None,
            });
            layouts.push((
                LayoutRect {
                    x,
                    y: 5.0,
                    width,
                    height: 28.0,
                },
                index,
            ));
            x += width;
        }
        let artifact = PaintArtifact::build(nodes, &layouts, 1);
        assert_eq!(
            build(&artifact, [1, 2, 3].into_iter(), &face).len(),
            3,
            "generated paint edges must not split one authored glyph run"
        );
        let input = layouts[1..]
            .iter()
            .map(|(rect, index)| {
                (
                    *index,
                    *rect,
                    &artifact.nodes[*index].kind,
                    artifact.nodes[*index].style.as_style(),
                )
            })
            .collect::<Vec<_>>();
        let mut renderer = render_skia::SkiaRasterizer::new_host().unwrap();
        let pixels = renderer
            .render_frame(
                420,
                60,
                &input,
                crate::layout::layout_font(),
                &[],
                &HashMap::new(),
                None,
                w3cos_std::Color::WHITE,
                Some(&artifact),
                None,
                1.0,
            )
            .unwrap();
        assert_ne!(
            &pixels[(5 * 420 + 20) * 4..(5 * 420 + 20) * 4 + 4],
            &[255; 4],
            "shared glyphs must retain the top border"
        );
        assert_ne!(
            &pixels[(15 * 420 + 8) * 4..(15 * 420 + 8) * 4 + 4],
            &[255; 4],
            "shared glyphs must retain the start border"
        );
        let mut decorated_nodes = artifact.nodes.clone();
        for node in &mut decorated_nodes[1..] {
            node.style
                .set_text_decoration(w3cos_std::style::TextDecoration::Underline);
        }
        let decorated = PaintArtifact::build(decorated_nodes, &layouts, 2);
        let slices = build(&decorated, [1, 2, 3].into_iter(), &face);
        let first = render_skia::text_content_box(layouts[1].0, &decorated.nodes[1].style);
        let last = render_skia::text_content_box(layouts[3].0, &decorated.nodes[3].style);
        let (start, width) =
            slices[&1].decoration_span(first, w3cos_std::style::TextDecoration::Underline);
        assert!(
            (start - first.x).abs() < 0.001
                && (width - (last.x + last.width - first.x)).abs() < 0.001,
            "text decoration excludes the logical border edges: start={start}, width={width}"
        );
    }

    #[test]
    fn quote_word_wrapper_keeps_the_adjacent_text_source_shaped_together() {
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Times", FontStyle::normal())
            .unwrap();
        let text_style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.font_family = Some("serif".into());
            __style.font_size = 16.0;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                w3cos_std::inline_text::SOURCE_RUN.into(),
                "pseudo:1:before:2".into(),
            )])));
            __style
        };
        let mut quote_style = text_style.clone();
        quote_style
            .custom_properties_mut()
            .as_mut()
            .unwrap()
            .insert("--w3cos-internal-generated-quote".into(), "1".into());
        let parent = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-inline-formatting-context".into(),
                "1".into(),
            )])));
            __style
        };
        let word = {
            let mut __style = Style::default();
            __style.display = Display::InlineFlex;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-unbroken-inline-word".into(),
                "1".into(),
            )])));
            __style
        };
        let nodes = vec![
            PaintNode {
                kind: ComponentKind::Row,
                style: parent.into(),
                parent: None,
                sticky_counter_signal: None,
                source_run: None,
            },
            PaintNode {
                kind: ComponentKind::Row,
                style: word.into(),
                parent: Some(0),
                sticky_counter_signal: None,
                source_run: None,
            },
            PaintNode {
                kind: ComponentKind::Text {
                    content: "\"".into(),
                },
                style: quote_style.into(),
                parent: Some(1),
                sticky_counter_signal: None,
                source_run: None,
            },
            PaintNode {
                kind: ComponentKind::Text {
                    content: "Before".into(),
                },
                style: ({
                    let mut __style = text_style.clone();
                    __style.set_flex_shrink(0.0);
                    __style
                })
                .into(),
                parent: Some(1),
                sticky_counter_signal: None,
                source_run: None,
            },
            PaintNode {
                kind: ComponentKind::Text {
                    content: " ".into(),
                },
                style: text_style.clone().into(),
                parent: Some(0),
                sticky_counter_signal: None,
                source_run: None,
            },
            PaintNode {
                kind: ComponentKind::Text {
                    content: "block".into(),
                },
                style: text_style.clone().into(),
                parent: Some(0),
                sticky_counter_signal: None,
                source_run: None,
            },
        ];
        let advances = render_skia::measure_skia_inline_fragment_advances(
            &["Before", " ", "block"],
            &text_style,
        )
        .unwrap();
        let mut layouts = vec![
            (
                LayoutRect {
                    x: 20.0,
                    y: 20.0,
                    width: 300.0,
                    height: 22.0,
                },
                0,
            ),
            (
                LayoutRect {
                    x: 20.0,
                    y: 20.0,
                    width: 6.0 + advances[0],
                    height: 22.0,
                },
                1,
            ),
            (
                LayoutRect {
                    x: 20.0,
                    y: 20.0,
                    width: 6.0,
                    height: 22.0,
                },
                2,
            ),
        ];
        let mut x = 26.0;
        for (index, width) in advances.into_iter().enumerate() {
            layouts.push((
                LayoutRect {
                    x,
                    y: 20.0,
                    width,
                    height: 22.0,
                },
                index + 3,
            ));
            x += width;
        }
        let artifact = PaintArtifact::build(nodes, &layouts, 1);
        let slices = build(&artifact, [2, 3, 4, 5].into_iter(), &face);
        assert!(
            [3, 4, 5].iter().all(|index| slices.contains_key(index)),
            "a no-break quote wrapper must not split the adjacent text's shared glyph slices"
        );
    }

    #[test]
    fn merged_bidi_replay_does_not_reuse_the_first_word_glyph_slice() {
        let style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.font_family = Some("serif".into());
            __style.font_size = 16.0;
            __style.color = w3cos_std::Color::BLACK;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-bidi-logical-order".into(),
                "0".into(),
            )])));
            __style
        };
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Times", FontStyle::normal())
            .unwrap();
        let parent = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-inline-formatting-context".into(),
                "1".into(),
            )])));
            __style
        };
        let mut nodes = vec![PaintNode {
            kind: ComponentKind::Row,
            style: parent.into(),
            parent: None,
            sticky_counter_signal: None,
            source_run: None,
        }];
        let mut layouts = vec![(
            LayoutRect {
                x: 20.0,
                y: 20.0,
                width: 360.0,
                height: 22.0,
            },
            0,
        )];
        let mut x = 20.0;
        for text in ["This", " ", "is", " ", "text"] {
            let width = skia_text_run::css_font_for_style(&face, style.font_size, &style)
                .measure_str(text, None)
                .0;
            let index = nodes.len();
            nodes.push(PaintNode {
                kind: ComponentKind::Text {
                    content: text.into(),
                },
                style: style.clone().into(),
                parent: Some(0),
                sticky_counter_signal: None,
                source_run: None,
            });
            layouts.push((
                LayoutRect {
                    x,
                    y: 20.0,
                    width,
                    height: 22.0,
                },
                index,
            ));
            x += width;
        }
        let artifact = PaintArtifact::build(nodes, &layouts, 1);
        let input = layouts[1..]
            .iter()
            .map(|(rect, index)| {
                (
                    *index,
                    *rect,
                    &artifact.nodes[*index].kind,
                    artifact.nodes[*index].style.as_style(),
                )
            })
            .collect::<Vec<_>>();
        let replay = crate::bidi_paint::replay(&input, &artifact);
        let merged = replay
            .iter()
            .find(|node| {
                matches!(node.kind.as_ref(),
            ComponentKind::Text { content } if content == "This is text")
            })
            .unwrap();
        let actual_nodes = replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect::<Vec<_>>();
        let expected_rect = LayoutRect {
            width: 360.0,
            ..merged.rect
        };
        let expected_nodes = [(
            merged.index,
            expected_rect,
            merged.kind.as_ref(),
            merged.style.as_ref(),
        )];
        let paint = |nodes: &[(usize, LayoutRect, &ComponentKind, &Style)], artifact| {
            // Independent captures cannot inherit retained recordings from
            // the other side of the comparison under the same client IDs.
            let mut renderer = render_skia::SkiaRasterizer::new_host().unwrap();
            renderer
                .render_frame(
                    400,
                    80,
                    nodes,
                    crate::layout::layout_font(),
                    &[],
                    &HashMap::new(),
                    None,
                    w3cos_std::Color::WHITE,
                    artifact,
                    None,
                    1.0,
                )
                .unwrap()
                .to_vec()
        };
        let expected = paint(&expected_nodes, None);
        let actual = paint(&actual_nodes, Some(&artifact));
        let different = actual
            .chunks_exact(4)
            .zip(expected.chunks_exact(4))
            .filter(|(actual, expected)| actual != expected)
            .count();
        assert_eq!(
            different, 0,
            "a merged replay Text must paint all its glyphs, not its original ID's first-word slice"
        );
    }

    #[test]
    fn authored_glyph_view_starts_at_its_used_inline_origin() {
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Times", FontStyle::normal())
            .unwrap();
        let texts = [
            "This", " ", "line", " ", "is", " ", "all", " ", "in", " ", "one", " ", "font", " ",
            "size", " ",
        ];
        let text = texts.concat();
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.font_family = Some("serif".into());
            __style.font_size = 19.2;
            __style
        };
        w3cos_std::inline_text::set_fragment_ends(&mut style, &text, &[17, 28, text.len()]);
        let groups = authored_word_groups(&texts, &style).unwrap();
        let starts = groups
            .iter()
            .map(|(range, _)| range.start + 1)
            .collect::<Vec<_>>();
        let widths = groups
            .into_iter()
            .flat_map(|(_, widths)| widths)
            .collect::<Vec<_>>();
        let parent = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-inline-formatting-context".into(),
                "1".into(),
            )])));
            __style
        };
        let mut nodes = vec![PaintNode {
            kind: ComponentKind::Row,
            style: parent.into(),
            parent: None,
            sticky_counter_signal: None,
            source_run: None,
        }];
        let mut layouts = vec![(
            LayoutRect {
                x: 11.0,
                y: 20.0,
                width: 300.0,
                height: 24.0,
            },
            0,
        )];
        let mut x = 11.0;
        for (text, width) in texts.iter().zip(widths) {
            nodes.push(PaintNode {
                kind: ComponentKind::Text {
                    content: (*text).into(),
                },
                style: style.clone().into(),
                parent: Some(0),
                sticky_counter_signal: None,
                source_run: None,
            });
            layouts.push((
                LayoutRect {
                    x,
                    y: 20.0,
                    width,
                    height: 24.0,
                },
                nodes.len() - 1,
            ));
            x += width;
        }
        let count = nodes.len();
        let artifact = PaintArtifact::build(nodes, &layouts, 1);
        let fragments = build(&artifact, 1..count, &face);
        assert_eq!(artifact.rect_by_index[starts[1]].unwrap().x, 125.125);
        for index in starts {
            let run = &fragments[&index].runs[0];
            assert_eq!(
                run.origin_x + run.positions[0].x,
                artifact.rect_by_index[index].unwrap().x,
                "an authored glyph view must start at its used inline origin"
            );
        }
    }

    #[test]
    fn lowered_link_words_keep_their_shared_decoration() {
        w3cos_dom::stylesheet::clear_rules();
        let mut document = w3cos_dom::Document::new();
        let p = document.create_element("p");
        let before =
            document.create_text_node("PREREQUISITE: Operating system needs to have the '");
        let link = document.create_element("a");
        link.set_attribute(&mut document, "href", "support/AHEM_whitespace.ttf");
        let text = document.create_text_node("White Space");
        link.append_child(&mut document, text);
        p.append_child(&mut document, before);
        p.append_child(&mut document, link);
        let after = document.create_text_node("' font installed.");
        p.append_child(&mut document, after);
        document.body().append_child(&mut document, p);
        let root = document.to_component_tree();
        let flat = crate::layout::pre_flatten(&root);
        let nodes = flat
            .iter()
            .map(|node| PaintNode {
                kind: node.kind.clone(),
                style: node.style.clone().into(),
                parent: node.parent,
                sticky_counter_signal: None,
                source_run: node.text_source_run().map(std::sync::Arc::<str>::from),
            })
            .collect::<Vec<_>>();
        let layouts = crate::layout::compute(&root, 800.0, 600.0).unwrap();
        let artifact = PaintArtifact::build(nodes, &layouts, 1);
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Times", FontStyle::normal())
            .unwrap();
        let fragments = build(&artifact, 0..artifact.nodes.len(), &face);
        let words = artifact.nodes.iter().enumerate().filter(|(_,node)|
            matches!(&node.kind, ComponentKind::Text { content } if content == "White" || content == "Space"))
            .collect::<Vec<_>>();
        assert_eq!(
            words.len(),
            2,
            "actual DOM must lower to the original split words"
        );
        for (index, node) in words {
            assert!(
                fragments
                    .get(&index)
                    .is_some_and(|fragment| fragment.decoration.is_some()),
                "lowered decorated source needs shared coverage: index={index}, style={:?}, parent={:?}",
                node.style,
                node.parent.map(|parent| &artifact.nodes[parent].style)
            );
        }
        w3cos_dom::stylesheet::clear_rules();
    }

    #[test]
    fn first_line_background_words_keep_the_authored_glyph_run() {
        w3cos_dom::stylesheet::clear_rules();
        w3cos_dom::stylesheet::register_rule("div::first-line", &[("background", "orange")]);
        let mut document = w3cos_dom::Document::new();
        let block = document.create_element("div");
        for (index, text) in [
            "First line in 2nd block box.",
            "Second line.",
            "First line after block-in-inline is not ::first-line.",
            "Second line.",
        ]
        .iter()
        .enumerate()
        {
            if index > 0 {
                let br = document.create_element("br");
                block.append_child(&mut document, br);
            }
            let text = document.create_text_node(text);
            block.append_child(&mut document, text);
        }
        document.body().append_child(&mut document, block);
        let root = document.to_component_tree();
        let flat = crate::layout::pre_flatten(&root);
        let nodes = flat
            .iter()
            .map(|node| PaintNode {
                kind: node.kind.clone(),
                style: node.style.clone().into(),
                parent: node.parent,
                sticky_counter_signal: None,
                source_run: node.text_source_run().map(std::sync::Arc::<str>::from),
            })
            .collect::<Vec<_>>();
        let layouts = crate::layout::compute(&root, 800.0, 600.0).unwrap();
        let artifact = PaintArtifact::build(nodes, &layouts, 1);
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Times", FontStyle::normal())
            .unwrap();
        let fragments = build(&artifact, 0..artifact.nodes.len(), &face);
        let (index, node) = artifact.nodes.iter().enumerate().find(|(_, node)|
            matches!(&node.kind, ComponentKind::Text { content } if content == "in")).unwrap();
        assert!(
            fragments.contains_key(&index),
            "first-line paint must not discard authored shaping: index={index}, style={:?}",
            node.style
        );
        assert_eq!(node.style.background_image().as_deref(), Some("none"));
        let mut image_style = node.style.clone();
        image_style.set_background_image(Some("url(background.png)".into()));
        assert!(
            !crate::layout::is_plain_inline_word_fragment(&node.kind, &image_style),
            "an actual background image remains a fragment barrier"
        );
        w3cos_dom::stylesheet::clear_rules();
    }

    #[test]
    fn internal_float_markers_preserve_authored_glyph_spacing() {
        for spacing in [0.0, 2.0] {
            let plain = {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.font_family = Some("serif".into());
                __style.font_size = 16.0;
                __style.set_word_spacing(spacing);
                __style
            };
            let expected = render_skia::measure_skia_text_intrinsic_size("Filler Text", &plain).0;
            for marker in [
                "--w3cos-internal-float-text",
                "--w3cos-internal-float-line-bands",
            ] {
                let mut marked = plain.clone();
                marked.clear = w3cos_std::style::Clear::Left;
                marked.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter(
                    [(marker.into(), "1".into())],
                )));
                let actual =
                    render_skia::measure_skia_text_intrinsic_size("Filler Text", &marked).0;
                assert_eq!(actual, expected, "marker={marker}, word-spacing={spacing}");
            }
        }
    }

    #[test]
    fn shared_glyph_slices_match_the_whole_fallback_font_run() {
        let face = crate::font_face::pinned_font_mgr()
            .match_family_style("Times", FontStyle::normal())
            .unwrap();
        for kerning in [true, false] {
            for origin in [8.0, 400.3] {
                for background in [
                    w3cos_std::Color::TRANSPARENT,
                    w3cos_std::Color::rgb(0, 0, 255),
                ] {
                    for parent_display in [Display::Flex, Display::Inline] {
                        let style = {
                            let mut __style = Style::default();
                            __style.display = Display::Inline;
                            __style.font_family = Some("serif".into());
                            __style.font_size = 16.0;
                            __style.line_height = 1.125;
                            __style.font_kerning = kerning;
                            __style.color = w3cos_std::Color::BLACK;
                            __style.background = background;
                            __style
                        };
                        let parent = {
                            let mut __style = Style::default();
                            __style.display = parent_display;
                            __style.set_custom_properties(Some(
                                w3cos_std::style::CustomProperties::from_iter([(
                                    "--w3cos-internal-inline-formatting-context".into(),
                                    "1".into(),
                                )]),
                            ));
                            __style
                        };
                        let lines = [["⇦", " ", "There"], ["There", " ", "should"]];
                        let mut nodes = vec![PaintNode {
                            kind: ComponentKind::Row,
                            style: parent.into(),
                            parent: None,
                            sticky_counter_signal: None,
                            source_run: None,
                        }];
                        let mut layouts = vec![(
                            LayoutRect {
                                x: origin,
                                y: 8.0,
                                width: 112.0,
                                height: 36.0,
                            },
                            0,
                        )];
                        for (row, texts) in lines.iter().enumerate() {
                            let mut x = origin;
                            let widths =
                                render_skia::measure_skia_inline_fragment_advances(texts, &style)
                                    .unwrap();
                            for (text, width) in texts.iter().zip(widths) {
                                nodes.push(PaintNode {
                                    kind: ComponentKind::Text {
                                        content: (*text).into(),
                                    },
                                    style: style.clone().into(),
                                    parent: Some(0),
                                    sticky_counter_signal: None,
                                    source_run: None,
                                });
                                layouts.push((
                                    LayoutRect {
                                        x,
                                        y: 8.0 + row as f32 * 18.0,
                                        width,
                                        height: 18.0,
                                    },
                                    nodes.len() - 1,
                                ));
                                x += width;
                            }
                        }
                        let count = nodes.len();
                        let artifact = PaintArtifact::build(nodes, &layouts, 1);
                        let fragments = build(&artifact, (1..count).into_iter(), &face);
                        assert_eq!(fragments.len(), 6);
                        let pixels = |split: bool| {
                            let mut surface = Surface::new_raster_n32_premul((800, 48)).unwrap();
                            surface.canvas().clear(Color::WHITE);
                            if split {
                                for index in 1..count {
                                    fragments[&index].paint(
                                        surface.canvas(),
                                        artifact.rect_by_index[index].unwrap(),
                                        &style,
                                    );
                                }
                            } else {
                                for (row, line) in lines.iter().enumerate() {
                                    render_skia::draw_text_line(
                                        surface.canvas(),
                                        origin,
                                        8.0 + row as f32 * 18.0,
                                        &line.concat(),
                                        16.0,
                                        style.color,
                                        style.opacity,
                                        &face,
                                        &style,
                                    );
                                }
                            }
                            let info = ImageInfo::new(
                                (800, 48),
                                ColorType::RGBA8888,
                                AlphaType::Premul,
                                None,
                            );
                            let mut pixels = vec![0; 800 * 48 * 4];
                            assert!(surface.read_pixels(&info, &mut pixels, 800 * 4, (0, 0)));
                            pixels
                        };
                        let whole = pixels(false);
                        assert!(whole.chunks_exact(4).any(|pixel| pixel[0] < 200));
                        assert_eq!(pixels(true), whole, "kerning={kerning}, origin={origin}");
                    }
                }
            }
        }
    }
}
