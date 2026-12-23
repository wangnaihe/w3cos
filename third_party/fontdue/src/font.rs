use crate::layout::GlyphRasterConfig;
use crate::math::{Geometry, Line};
use crate::platform::{as_i32, ceil, floor, fract, is_negative};
use crate::raster::Raster;
use crate::table::TableKern;
use crate::unicode;
use crate::FontResult;
use crate::HashMap;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::*;
use core::hash::{Hash, Hasher};
use core::num::NonZeroU16;
use core::ops::Deref;
use core::sync::atomic::{AtomicU16, Ordering};
use std::sync::OnceLock;
use ttf_parser::{Face, FaceParsingError, GlyphId, Tag};

/// Immutable face bytes a [`Font`] can share with its caller.
pub type FontBytes = std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>;

/// Defines the bounds for a glyph's outline in subpixels. A glyph's outline is always contained in
/// its bitmap.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct OutlineBounds {
    /// Subpixel offset of the left-most edge of the glyph's outline.
    pub xmin: f32,
    /// Subpixel offset of the bottom-most edge of the glyph's outline.
    pub ymin: f32,
    /// The width of the outline in subpixels.
    pub width: f32,
    /// The height of the outline in subpixels.
    pub height: f32,
}

impl Default for OutlineBounds {
    fn default() -> Self {
        Self {
            xmin: 0.0,
            ymin: 0.0,
            width: 0.0,
            height: 0.0,
        }
    }
}

impl OutlineBounds {
    /// Scales the bounding box by the given factor.
    #[inline(always)]
    pub fn scale(&self, scale: f32) -> OutlineBounds {
        OutlineBounds {
            xmin: self.xmin * scale,
            ymin: self.ymin * scale,
            width: self.width * scale,
            height: self.height * scale,
        }
    }
}

/// Encapsulates all layout information associated with a glyph for a fixed scale.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Metrics {
    /// Whole pixel offset of the left-most edge of the bitmap. This may be negative to reflect the
    /// glyph is positioned to the left of the origin.
    pub xmin: i32,
    /// Whole pixel offset of the bottom-most edge of the bitmap. This may be negative to reflect
    /// the glyph is positioned below the baseline.
    pub ymin: i32,
    /// The width of the bitmap in whole pixels.
    pub width: usize,
    /// The height of the bitmap in whole pixels.
    pub height: usize,
    /// Advance width of the glyph in subpixels. Used in horizontal fonts.
    pub advance_width: f32,
    /// Advance height of the glyph in subpixels. Used in vertical fonts.
    pub advance_height: f32,
    /// The bounding box that contains the glyph's outline at the offsets specified by the font.
    /// This is always a smaller box than the bitmap bounds.
    pub bounds: OutlineBounds,
}

impl Default for Metrics {
    fn default() -> Self {
        Metrics {
            xmin: 0,
            ymin: 0,
            width: 0,
            height: 0,
            advance_width: 0.0,
            advance_height: 0.0,
            bounds: OutlineBounds::default(),
        }
    }
}

/// Metrics associated with line positioning.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct LineMetrics {
    /// The highest point that any glyph in the font extends to above the baseline. Typically
    /// positive.
    pub ascent: f32,
    /// The lowest point that any glyph in the font extends to below the baseline. Typically
    /// negative.
    pub descent: f32,
    /// The gap to leave between the descent of one line and the ascent of the next. This is of
    /// course only a guideline given by the font's designers.
    pub line_gap: f32,
    /// A precalculated value for the height or width of the line depending on if the font is laid
    /// out horizontally or vertically. It's calculated by: ascent - descent + line_gap.
    pub new_line_size: f32,
}

impl LineMetrics {
    /// Creates a new line metrics struct and computes the new line size.
    fn new(ascent: i16, descent: i16, line_gap: i16) -> LineMetrics {
        // Operations between this values can exceed i16, so we extend to i32 here.
        let (ascent, descent, line_gap) = (ascent as i32, descent as i32, line_gap as i32);
        LineMetrics {
            ascent: ascent as f32,
            descent: descent as f32,
            line_gap: line_gap as f32,
            new_line_size: (ascent - descent + line_gap) as f32,
        }
    }

    /// Scales the line metrics by the given factor.
    #[inline(always)]
    fn scale(&self, scale: f32) -> LineMetrics {
        LineMetrics {
            ascent: self.ascent * scale,
            descent: self.descent * scale,
            line_gap: self.line_gap * scale,
            new_line_size: self.new_line_size * scale,
        }
    }
}

/// Stores compiled geometry and metric information.
#[derive(Clone)]
pub(crate) struct Glyph {
    pub v_lines: Vec<Line>,
    pub m_lines: Vec<Line>,
    advance_width: f32,
    advance_height: f32,
    pub bounds: OutlineBounds,
}

impl Default for Glyph {
    fn default() -> Self {
        Glyph {
            v_lines: Vec::new(),
            m_lines: Vec::new(),
            advance_width: 0.0,
            advance_height: 0.0,
            bounds: OutlineBounds::default(),
        }
    }
}

/// Settings for controlling specific font and layout behavior.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct FontSettings {
    /// The default is 0. The index of the font to use if parsing a font collection.
    pub collection_index: u32,
    /// The default is 40. The scale in px the font geometry is optimized for. Fonts rendered at
    /// the scale defined here will be the most optimal in terms of looks and performance. Glyphs
    /// rendered smaller than this scale will look the same but perform slightly worse, while
    /// glyphs rendered larger than this will looks worse but perform slightly better. The units of
    /// the scale are pixels per Em unit.
    pub scale: f32,
    /// The default is true. If enabled, will load glyphs for substitutions (liagtures, etc.) from
    /// the gsub table on compatible fonts. Only makes a difference when using indexed operations,
    /// i.e. `Font::raserize_indexed`, as singular characters do not have enough context to be
    /// substituted.
    pub load_substitutions: bool,
}

impl Default for FontSettings {
    fn default() -> FontSettings {
        FontSettings {
            collection_index: 0,
            scale: 40.0,
            load_substitutions: true,
        }
    }
}

/// Glyph slots indexed by glyph id, allocated one 256-slot page at a time.
///
/// A flat `Vec<OnceLock<Glyph>>` reserves a slot for every glyph of the face,
/// which for a CJK font is tens of thousands of slots although text uses a
/// small fraction of them. Pages are created on first use of any glyph in
/// their 256-id range and never move or disappear afterwards, so a reference
/// returned by a slot stays valid for the life of the font. Reads of an
/// already created page take no lock.
struct SparseGlyphs {
    pages: Box<[OnceLock<Box<[OnceLock<Glyph>]>>]>,
    len: u16,
}

const GLYPH_PAGE: usize = 256;

impl SparseGlyphs {
    fn new(len: u16) -> Self {
        let page_count = (len as usize).div_ceil(GLYPH_PAGE);
        let pages = (0..page_count).map(|_| OnceLock::new()).collect();
        Self { pages, len }
    }

    /// The slot of glyph `index`. Panics when `index >= len`, like indexing
    /// a flat table of `len` slots.
    #[inline]
    fn slot(&self, index: u16) -> &OnceLock<Glyph> {
        let index = index as usize;
        assert!(index < self.len as usize, "glyph index out of bounds");
        let page = self.pages[index / GLYPH_PAGE].get_or_init(|| {
            let start = index / GLYPH_PAGE * GLYPH_PAGE;
            let count = GLYPH_PAGE.min(self.len as usize - start);
            (0..count).map(|_| OnceLock::new()).collect()
        });
        &page[index % GLYPH_PAGE]
    }
}

impl Clone for SparseGlyphs {
    fn clone(&self) -> Self {
        let pages = self
            .pages
            .iter()
            .map(|page| {
                let next = OnceLock::new();
                if let Some(page) = page.get() {
                    let copy: Box<[OnceLock<Glyph>]> = page
                        .iter()
                        .map(|slot| {
                            let slot_copy = OnceLock::new();
                            if let Some(glyph) = slot.get() {
                                let _ = slot_copy.set(glyph.clone());
                            }
                            slot_copy
                        })
                        .collect();
                    let _ = next.set(copy);
                }
                next
            })
            .collect();
        Self {
            pages,
            len: self.len,
        }
    }
}

/// Represents a font. Outline geometry is compiled on first use of each glyph
/// from the owned font bytes, using the same builder as an eager load.
pub struct Font {
    name: Option<String>,
    units_per_em: f32,
    /// Original face bytes, shared with the caller when built through
    /// [`Font::from_shared`]. Glyph outlines are rebuilt from these on demand.
    bytes: FontBytes,
    glyphs: SparseGlyphs,
    /// Byte range of the `cmap` table inside [`Font::bytes`], if the face has
    /// one. Character lookups read the subtables directly instead of building
    /// a map of every codepoint when the font loads.
    cmap: Option<(u32, u32)>,
    /// ASCII glyph indexes plus one, filled on first lookup (0 = not looked
    /// up yet). Relaxed atomics only ever store the same value for a slot.
    ascii_glyphs: [AtomicU16; 128],
    horizontal_line_metrics: Option<LineMetrics>,
    horizontal_kern: Option<HashMap<u32, i16>>,
    vertical_line_metrics: Option<LineMetrics>,
    settings: FontSettings,
    hash: usize,
}

impl Clone for Font {
    fn clone(&self) -> Self {
        let glyphs = self.glyphs.clone();
        Self {
            name: self.name.clone(),
            units_per_em: self.units_per_em,
            bytes: self.bytes.clone(),
            glyphs,
            cmap: self.cmap,
            ascii_glyphs: core::array::from_fn(|i| {
                AtomicU16::new(self.ascii_glyphs[i].load(Ordering::Relaxed))
            }),
            horizontal_line_metrics: self.horizontal_line_metrics,
            horizontal_kern: self.horizontal_kern.clone(),
            vertical_line_metrics: self.vertical_line_metrics,
            settings: self.settings,
            hash: self.hash,
        }
    }
}

impl Hash for Font {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.hash.hash(state);
    }
}

impl core::fmt::Debug for Font {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Font")
            .field("name", &self.name)
            .field("settings", &self.settings)
            .field("units_per_em", &self.units_per_em)
            .field("hash", &self.hash)
            .finish()
    }
}

/// Converts a ttf-parser FaceParsingError into a string.
fn convert_error(error: FaceParsingError) -> &'static str {
    use FaceParsingError::*;
    match error {
        MalformedFont => "An attempt to read out of bounds detected.",
        UnknownMagic => {
            "Face data must start with 0x00010000, 0x74727565, 0x4F54544F or 0x74746366."
        }
        FaceIndexOutOfBounds => "The face index is larger than the number of faces in the font.",
        NoHeadTable => "The head table is missing or malformed.",
        NoHheaTable => "The hhea table is missing or malformed.",
        NoMaxpTable => "The maxp table is missing or malformed.",
    }
}

fn build_glyph(
    face: &Face,
    index: u16,
    scale: f32,
    units_per_em: f32,
) -> Result<Glyph, &'static str> {
    if index >= face.number_of_glyphs() {
        return Err("Attempted to map a codepoint out of bounds.");
    }
    let mut glyph = Glyph::default();
    let glyph_id = GlyphId(index);
    if let Some(advance_width) = face.glyph_hor_advance(glyph_id) {
        glyph.advance_width = advance_width as f32;
    }
    if let Some(advance_height) = face.glyph_ver_advance(glyph_id) {
        glyph.advance_height = advance_height as f32;
    }
    let mut geometry = Geometry::new(scale, units_per_em);
    face.outline_glyph(glyph_id, &mut geometry);
    geometry.finalize(&mut glyph);
    Ok(glyph)
}

fn convert_name(face: &Face) -> Option<String> {
    for name in face.names() {
        if name.name_id == 4 && name.is_unicode() {
            return Some(unicode::decode_utf16(name.name));
        }
    }
    None
}

impl Font {
    /// Constructs a font from an array of bytes. The bytes are copied; use
    /// [`Font::from_shared`] to keep one copy of a large face.
    pub fn from_bytes<Data: Deref<Target = [u8]>>(
        data: Data,
        settings: FontSettings,
    ) -> FontResult<Font> {
        let bytes: Box<[u8]> = data.to_vec().into_boxed_slice();
        Self::from_shared(std::sync::Arc::new(bytes), settings)
    }

    /// Constructs a font that keeps `bytes` (heap, `mmap`, or static data)
    /// instead of copying them.
    pub fn from_shared(bytes: FontBytes, settings: FontSettings) -> FontResult<Font> {
        let data: &[u8] = (*bytes).as_ref();
        let hash = crate::hash::hash(&data);

        let face = match Face::parse(&data, settings.collection_index) {
            Ok(f) => f,
            Err(e) => return Err(convert_error(e)),
        };
        let name = convert_name(&face);

        // Optionally get kerning values for the font. This should be a try block in the future.
        let horizontal_kern: Option<HashMap<u32, i16>> = (|| {
            let table: &[u8] = face.raw_face().table(Tag::from_bytes(&b"kern"))?;
            let table: TableKern = TableKern::new(table)?;
            Some(table.horizontal_mappings)
        })();

        // Remember where the cmap table lives. Outlines stay unbuilt until a
        // glyph is measured or rasterized; substitution glyphs compile the
        // same way when an indexed call asks for them. Codepoint mappings are
        // resolved from the cmap on lookup (see `lookup_glyph_index`).
        let glyph_count = face.number_of_glyphs();
        let cmap = face
            .raw_face()
            .table(Tag::from_bytes(b"cmap"))
            .and_then(|table| {
                let start = (table.as_ptr() as usize).checked_sub(data.as_ptr() as usize)?;
                let end = start.checked_add(table.len())?;
                if end > data.len() {
                    return None;
                }
                if start > u32::MAX as usize || table.len() > u32::MAX as usize {
                    return None;
                }
                Some((start as u32, table.len() as u32))
            });
        let _ = settings.load_substitutions;

        let units_per_em = face.units_per_em() as f32;
        let glyphs = SparseGlyphs::new(glyph_count);
        // New line metrics.
        let horizontal_line_metrics = Some(LineMetrics::new(
            face.ascender(),
            face.descender(),
            face.line_gap(),
        ));
        let vertical_line_metrics = if let Some(ascender) = face.vertical_ascender() {
            Some(LineMetrics::new(
                ascender,
                face.vertical_descender().unwrap_or(0),
                face.vertical_line_gap().unwrap_or(0),
            ))
        } else {
            None
        };

        Ok(Font {
            name,
            bytes,
            glyphs,
            cmap,
            ascii_glyphs: [const { AtomicU16::new(0) }; 128],
            units_per_em,
            horizontal_line_metrics,
            horizontal_kern,
            vertical_line_metrics,
            settings,
            hash,
        })
    }

    /// The face bytes this font parses glyphs from.
    pub fn bytes(&self) -> &[u8] {
        (*self.bytes).as_ref()
    }

    /// Compile one glyph with the same outline builder an eager load used.
    fn glyph(&self, index: u16) -> &Glyph {
        self.glyphs.slot(index).get_or_init(|| {
            let face = Face::parse((*self.bytes).as_ref(), self.settings.collection_index)
                .expect("font bytes already parsed");
            build_glyph(&face, index, self.settings.scale, self.units_per_em)
                .expect("glyph index is inside the face")
        })
    }

    /// Returns the font's face name if it has one. It is from `Name ID 4` (Full Name) in the name table.
    /// See https://learn.microsoft.com/en-us/typography/opentype/spec/name#name-ids for more info.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Returns all valid unicode codepoints that have mappings to glyph geometry in the font, along
    /// with their associated index. This does not include grapheme cluster mappings. The mapped
    /// NonZeroU16 index can be used in the _indexed font functions.
    pub fn chars(&self) -> CharMap<'_> {
        CharMap { font: self }
    }

    /// Returns the immutable parsing and geometry settings used for this font.
    ///
    /// Metric caches must distinguish collection faces and geometry scales even
    /// when their backing font file has the same hash.
    pub fn settings(&self) -> FontSettings {
        self.settings
    }

    /// Returns a precomputed hash for the font file.
    pub fn file_hash(&self) -> usize {
        self.hash
    }

    /// New line metrics for fonts that append characters to lines horizontally, and append new
    /// lines vertically (above or below the current line). Only populated for fonts with the
    /// appropriate metrics, none if it's missing.
    /// # Arguments
    ///
    /// * `px` - The size to scale the line metrics by. The units of the scale are pixels per Em
    /// unit.
    pub fn horizontal_line_metrics(&self, px: f32) -> Option<LineMetrics> {
        let metrics = self.horizontal_line_metrics?;
        Some(metrics.scale(self.scale_factor(px)))
    }

    /// New line metrics for fonts that append characters to lines vertically, and append new
    /// lines horizontally (left or right of the current line). Only populated for fonts with the
    /// appropriate metrics, none if it's missing.
    /// # Arguments
    ///
    /// * `px` - The size to scale the line metrics by. The units of the scale are pixels per Em
    /// unit.
    pub fn vertical_line_metrics(&self, px: f32) -> Option<LineMetrics> {
        let metrics = self.vertical_line_metrics?;
        Some(metrics.scale(self.scale_factor(px)))
    }

    /// Gets the font's units per em.
    #[inline(always)]
    pub fn units_per_em(&self) -> f32 {
        self.units_per_em
    }

    /// Calculates the glyph's outline scale factor for a given px size. The units of the scale are
    /// pixels per Em unit.
    #[inline(always)]
    pub fn scale_factor(&self, px: f32) -> f32 {
        px / self.units_per_em
    }

    /// Retrieves the horizontal scaled kerning value for two adjacent characters.
    /// # Arguments
    ///
    /// * `left` - The character on the left hand side of the pairing.
    /// * `right` - The character on the right hand side of the pairing.
    /// * `px` - The size to scale the kerning value for. The units of the scale are pixels per Em
    /// unit.
    /// # Returns
    ///
    /// * `Option<f32>` - The horizontal scaled kerning value if one is present in the font for the
    /// given left and right pair, None otherwise.
    #[inline(always)]
    pub fn horizontal_kern(&self, left: char, right: char, px: f32) -> Option<f32> {
        self.horizontal_kern_indexed(
            self.lookup_glyph_index(left),
            self.lookup_glyph_index(right),
            px,
        )
    }

    /// Retrieves the horizontal scaled kerning value for two adjacent glyph indicies.
    /// # Arguments
    ///
    /// * `left` - The glyph index on the left hand side of the pairing.
    /// * `right` - The glyph index on the right hand side of the pairing.
    /// * `px` - The size to scale the kerning value for. The units of the scale are pixels per Em
    /// unit.
    /// # Returns
    ///
    /// * `Option<f32>` - The horizontal scaled kerning value if one is present in the font for the
    /// given left and right pair, None otherwise.
    #[inline(always)]
    pub fn horizontal_kern_indexed(&self, left: u16, right: u16, px: f32) -> Option<f32> {
        let scale = self.scale_factor(px);
        let map = self.horizontal_kern.as_ref()?;
        let key = u32::from(left) << 16 | u32::from(right);
        let value = map.get(&key)?;
        Some((*value as f32) * scale)
    }

    /// Retrieves the layout metrics for the given character. If the character isn't present in the
    /// font, then the layout for the font's default character is returned instead.
    /// # Arguments
    ///
    /// * `index` - The character in the font to to generate the layout metrics for.
    /// * `px` - The size to generate the layout metrics for the character at. Cannot be negative.
    /// The units of the scale are pixels per Em unit.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the glyph.
    #[inline]
    pub fn metrics(&self, character: char, px: f32) -> Metrics {
        self.metrics_indexed(self.lookup_glyph_index(character), px)
    }

    /// Retrieves the layout metrics at the given index. You normally want to be using
    /// metrics(char, f32) instead, unless your glyphs are pre-indexed.
    /// # Arguments
    ///
    /// * `index` - The glyph index in the font to to generate the layout metrics for.
    /// * `px` - The size to generate the layout metrics for the glyph at. Cannot be negative. The
    /// units of the scale are pixels per Em unit.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the glyph.
    pub fn metrics_indexed(&self, index: u16, px: f32) -> Metrics {
        let glyph = self.glyph(index);
        let scale = self.scale_factor(px);
        let (metrics, _, _) = self.metrics_raw(scale, glyph, 0.0);
        metrics
    }

    /// Internal function to generate the metrics, offset_x, and offset_y of the glyph.
    fn metrics_raw(&self, scale: f32, glyph: &Glyph, offset: f32) -> (Metrics, f32, f32) {
        let bounds = glyph.bounds.scale(scale);
        let mut offset_x = fract(bounds.xmin + offset);
        let mut offset_y = fract(1.0 - fract(bounds.height) - fract(bounds.ymin));
        if is_negative(offset_x) {
            offset_x += 1.0;
        }
        if is_negative(offset_y) {
            offset_y += 1.0;
        }
        let metrics = Metrics {
            xmin: as_i32(floor(bounds.xmin)),
            ymin: as_i32(floor(bounds.ymin)),
            width: as_i32(ceil(bounds.width + offset_x)) as usize,
            height: as_i32(ceil(bounds.height + offset_y)) as usize,
            advance_width: scale * glyph.advance_width,
            advance_height: scale * glyph.advance_height,
            bounds,
        };
        (metrics, offset_x, offset_y)
    }

    /// Retrieves the layout rasterized bitmap for the given raster config. If the raster config's
    /// character isn't present in the font, then the layout and bitmap for the font's default
    /// character's raster is returned instead.
    /// # Arguments
    ///
    /// * `config` - The settings to render the character at.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the rasterized glyph.
    /// * `Vec<u8>` - Coverage vector for the glyph. Coverage is a linear scale where 0 represents
    /// 0% coverage of that pixel by the glyph and 255 represents 100% coverage. The vec starts at
    /// the top left corner of the glyph.
    #[inline]
    pub fn rasterize_config(&self, config: GlyphRasterConfig) -> (Metrics, Vec<u8>) {
        self.rasterize_indexed(config.glyph_index, config.px)
    }

    /// Retrieves the layout metrics and rasterized bitmap for the given character. If the
    /// character isn't present in the font, then the layout and bitmap for the font's default
    /// character is returned instead.
    /// # Arguments
    ///
    /// * `character` - The character to rasterize.
    /// * `px` - The size to render the character at. Cannot be negative. The units of the scale
    /// are pixels per Em unit.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the rasterized glyph.
    /// * `Vec<u8>` - Coverage vector for the glyph. Coverage is a linear scale where 0 represents
    /// 0% coverage of that pixel by the glyph and 255 represents 100% coverage. The vec starts at
    /// the top left corner of the glyph.
    #[inline]
    pub fn rasterize(&self, character: char, px: f32) -> (Metrics, Vec<u8>) {
        self.rasterize_indexed(self.lookup_glyph_index(character), px)
    }

    /// Retrieves the layout rasterized bitmap for the given raster config. If the raster config's
    /// character isn't present in the font, then the layout and bitmap for the font's default
    /// character's raster is returned instead.
    ///
    /// This will perform the operation with the width multiplied by 3, as to simulate subpixels.
    /// Taking these as RGB values will perform subpixel anti aliasing.
    /// # Arguments
    ///
    /// * `config` - The settings to render the character at.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the rasterized glyph.
    /// * `Vec<u8>` - Swizzled RGB coverage vector for the glyph. Coverage is a linear scale where 0
    /// represents 0% coverage of that subpixel by the glyph and 255 represents 100% coverage. The
    /// vec starts at the top left corner of the glyph.
    #[inline]
    pub fn rasterize_config_subpixel(&self, config: GlyphRasterConfig) -> (Metrics, Vec<u8>) {
        self.rasterize_indexed_subpixel(config.glyph_index, config.px)
    }

    /// Retrieves the layout metrics and rasterized bitmap for the given character. If the
    /// character isn't present in the font, then the layout and bitmap for the font's default
    /// character is returned instead.
    ///
    /// This will perform the operation with the width multiplied by 3, as to simulate subpixels.
    /// Taking these as RGB values will perform subpixel anti aliasing.
    /// # Arguments
    ///
    /// * `character` - The character to rasterize.
    /// * `px` - The size to render the character at. Cannot be negative. The units of the scale
    /// are pixels per Em unit.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the rasterized glyph.
    /// * `Vec<u8>` - Swizzled RGB coverage vector for the glyph. Coverage is a linear scale where 0
    /// represents 0% coverage of that subpixel by the glyph and 255 represents 100% coverage. The
    /// vec starts at the top left corner of the glyph.
    #[inline]
    pub fn rasterize_subpixel(&self, character: char, px: f32) -> (Metrics, Vec<u8>) {
        self.rasterize_indexed_subpixel(self.lookup_glyph_index(character), px)
    }

    /// Retrieves the layout metrics and rasterized bitmap at the given index. You normally want to
    /// be using rasterize(char, f32) instead, unless your glyphs are pre-indexed.
    /// # Arguments
    ///
    /// * `index` - The glyph index in the font to rasterize.
    /// * `px` - The size to render the character at. Cannot be negative. The units of the scale
    /// are pixels per Em unit.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the rasterized glyph.
    /// * `Vec<u8>` - Coverage vector for the glyph. Coverage is a linear scale where 0 represents
    /// 0% coverage of that pixel by the glyph and 255 represents 100% coverage. The vec starts at
    /// the top left corner of the glyph.
    pub fn rasterize_indexed(&self, index: u16, px: f32) -> (Metrics, Vec<u8>) {
        if px <= 0.0 {
            return (Metrics::default(), Vec::new());
        }
        let glyph = self.glyph(index);
        let scale = self.scale_factor(px);
        let (metrics, offset_x, offset_y) = self.metrics_raw(scale, glyph, 0.0);
        let mut canvas = Raster::new(metrics.width, metrics.height);
        canvas.draw(&glyph, scale, scale, offset_x, offset_y);
        (metrics, canvas.get_bitmap())
    }

    /// Retrieves the layout metrics and rasterized bitmap at the given index. You normally want to
    /// be using rasterize(char, f32) instead, unless your glyphs are pre-indexed.
    ///
    /// This will perform the operation with the width multiplied by 3, as to simulate subpixels.
    /// Taking these as RGB values will perform subpixel anti aliasing.
    /// # Arguments
    ///
    /// * `index` - The glyph index in the font to rasterize.
    /// * `px` - The size to render the character at. Cannot be negative. The units of the scale
    /// are pixels per Em unit.
    /// # Returns
    ///
    /// * `Metrics` - Sizing and positioning metadata for the rasterized glyph.
    /// * `Vec<u8>` - Swizzled RGB coverage vector for the glyph. Coverage is a linear scale where 0
    /// represents 0% coverage of that subpixel by the glyph and 255 represents 100% coverage. The
    /// vec starts at the top left corner of the glyph.
    pub fn rasterize_indexed_subpixel(&self, index: u16, px: f32) -> (Metrics, Vec<u8>) {
        if px <= 0.0 {
            return (Metrics::default(), Vec::new());
        }
        let glyph = self.glyph(index);
        let scale = self.scale_factor(px);
        let (metrics, offset_x, offset_y) = self.metrics_raw(scale, glyph, 0.0);
        let mut canvas = Raster::new(metrics.width * 3, metrics.height);
        canvas.draw(&glyph, scale * 3.0, scale, offset_x, offset_y);
        (metrics, canvas.get_bitmap())
    }

    /// Checks if the font has a glyph for the given character.
    #[inline]
    pub fn has_glyph(&self, character: char) -> bool {
        self.lookup_glyph_index(character) != 0
    }

    /// Finds the internal glyph index for the given character. If the character is not present in
    /// the font then 0 is returned.
    #[inline]
    pub fn lookup_glyph_index(&self, character: char) -> u16 {
        let codepoint = character as u32;
        if codepoint < 128 {
            let cached = self.ascii_glyphs[codepoint as usize].load(Ordering::Relaxed);
            if cached != 0 {
                return cached - 1;
            }
            let glyph = self.lookup_glyph_index_uncached(character);
            if let Some(tag) = glyph.checked_add(1) {
                self.ascii_glyphs[codepoint as usize].store(tag, Ordering::Relaxed);
            }
            return glyph;
        }
        let font = self as *const Font as usize;
        let hash = self.hash;
        let slot = lookup_cache_slot(font, codepoint);
        let hit = LOOKUP_CACHE.with(|cache| {
            let entry = cache.borrow()[slot];
            (entry.font == font && entry.hash == hash && entry.codepoint == codepoint)
                .then_some(entry.glyph)
        });
        if let Some(glyph) = hit {
            return glyph;
        }
        let glyph = self.lookup_glyph_index_uncached(character);
        LOOKUP_CACHE.with(|cache| {
            cache.borrow_mut()[slot] = LookupCacheEntry {
                font,
                hash,
                codepoint,
                glyph,
            };
        });
        glyph
    }

    fn lookup_glyph_index_uncached(&self, character: char) -> u16 {
        // Every cmap subtable is consulted in table order, and the last subtable
        // that maps the character to a non-zero glyph wins, matching the map that
        // earlier versions built eagerly while loading the font.
        let Some((start, len)) = self.cmap else {
            return 0;
        };
        let data = self.bytes();
        let start = start as usize;
        let Some(table) = start
            .checked_add(len as usize)
            .and_then(|end| data.get(start..end))
        else {
            return 0;
        };
        let Some(cmap) = ttf_parser::cmap::Table::parse(table) else {
            return 0;
        };
        let codepoint = character as u32;
        let mut found = 0;
        for subtable in cmap.subtables {
            if let Some(glyph) = subtable.glyph_index(codepoint) {
                if glyph.0 != 0 {
                    found = glyph.0;
                }
            }
        }
        found
    }
}

/// View over the characters a [`Font`] maps to a non-zero glyph.
///
/// Returned by [`Font::chars`]. Membership is resolved from the font's cmap on
/// each query, so no per-font map is allocated.
#[derive(Clone, Copy, Debug)]
pub struct CharMap<'a> {
    font: &'a Font,
}

impl CharMap<'_> {
    /// Returns `true` when the font maps `character` to a non-zero glyph.
    #[inline]
    pub fn contains_key(&self, character: &char) -> bool {
        self.font.has_glyph(*character)
    }

    /// Returns the glyph index mapped to `character`, if the font maps it to a
    /// non-zero glyph.
    #[inline]
    pub fn get(&self, character: &char) -> Option<NonZeroU16> {
        NonZeroU16::new(self.font.lookup_glyph_index(*character))
    }
}

impl Font {
    /// Gets the total glyphs in the font.
    pub fn glyph_count(&self) -> u16 {
        self.glyphs.len
    }
}

#[cfg(test)]
mod cmap_lookup_tests {
    use super::*;
    use crate::HashMap;

    /// The eager map earlier versions built while loading the font.
    fn eager_map(bytes: &[u8], collection_index: u32) -> HashMap<char, NonZeroU16> {
        let face = Face::parse(bytes, collection_index).unwrap();
        let mut map = HashMap::new();
        if let Some(cmap) = face.tables().cmap {
            for subtable in cmap.subtables {
                subtable.codepoints(|codepoint| {
                    if let Some(mapping) = subtable.glyph_index(codepoint) {
                        if let Some(mapping) = NonZeroU16::new(mapping.0) {
                            if let Some(c) = char::from_u32(codepoint) {
                                map.insert(c, mapping);
                            }
                        }
                    }
                })
            }
        }
        map
    }

    fn check_font(path: &str, collection_index: u32) -> (usize, Vec<u16>) {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(_) => panic!("cannot read test font {}", path),
        };
        let settings = FontSettings {
            collection_index,
            ..FontSettings::default()
        };
        let font = Font::from_bytes(&bytes[..], settings).unwrap();
        let eager = eager_map(&bytes, collection_index);
        let mut formats = Vec::new();
        let face = Face::parse(&bytes, collection_index).unwrap();
        if let Some(cmap) = face.tables().cmap {
            for subtable in cmap.subtables {
                formats.push(match subtable.format {
                    ttf_parser::cmap::Format::ByteEncodingTable(_) => 0,
                    ttf_parser::cmap::Format::HighByteMappingThroughTable(_) => 2,
                    ttf_parser::cmap::Format::SegmentMappingToDeltaValues(_) => 4,
                    ttf_parser::cmap::Format::TrimmedTableMapping(_) => 6,
                    ttf_parser::cmap::Format::TrimmedArray(_) => 10,
                    ttf_parser::cmap::Format::SegmentedCoverage(_) => 12,
                    ttf_parser::cmap::Format::ManyToOneRangeMappings(_) => 13,
                    ttf_parser::cmap::Format::UnicodeVariationSequences(_) => 14,
                    ttf_parser::cmap::Format::MixedCoverage => 8,
                });
            }
        }
        let mut probes: Vec<u32> = (0..=0x3000).collect();
        probes.extend(0x3000..=0xA000);
        probes.extend([
            0xA000, 0xFDFF, 0xFE0E, 0xFE0F, 0xFEFF, 0xFFFD, 0xFFFF, 0x10000, 0x1F600, 0x1F601,
            0x1F680, 0x1F9FF, 0x20000, 0x2A6DF, 0xE0001, 0xE0100, 0x10FFFF,
        ]);
        probes.extend((0xF900..=0xFFFF).step_by(1));
        probes.extend((0x10000..0x11000).step_by(1));
        probes.extend((0x1F000..0x20000).step_by(1));
        probes.extend(eager.keys().map(|c| *c as u32));
        // Every mapped char must agree, and sampled unmapped ones too.
        for (c, g) in eager.iter() {
            assert_eq!(
                font.lookup_glyph_index(*c),
                g.get(),
                "{path}: U+{:04X}",
                *c as u32
            );
            assert!(font.chars().contains_key(c), "{path}: U+{:04X}", *c as u32);
        }
        for cp in probes {
            let Some(c) = char::from_u32(cp) else {
                continue;
            };
            let expected = eager.get(&c).map(|g| g.get()).unwrap_or(0);
            assert_eq!(font.lookup_glyph_index(c), expected, "{path}: U+{cp:04X}");
            assert_eq!(
                font.chars().contains_key(&c),
                eager.contains_key(&c),
                "{path}: U+{cp:04X}"
            );
            assert_eq!(
                font.has_glyph(c),
                eager.contains_key(&c),
                "{path}: U+{cp:04X}"
            );
            assert_eq!(
                font.chars().get(&c).map(|g| g.get()).unwrap_or(0),
                expected,
                "{path}: U+{cp:04X}"
            );
        }
        (eager.len(), formats)
    }

    #[test]
    fn direct_cmap_lookup_matches_eager_map() {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let root = format!("{manifest}/../../");
        let mut fonts: Vec<(String, u32)> = [
            "crates/w3cos-runtime/assets/Inter-Regular.ttf",
            "crates/w3cos-runtime/assets/CJK-Subset.ttf",
            "crates/w3cos-runtime/assets/test-fonts/Arimo-Regular.ttf",
            "crates/w3cos-runtime/assets/test-fonts/NotoSans-Regular.ttf",
            "crates/w3cos-runtime/assets/test-fonts/NotoSerif-BoldItalic.ttf",
            "crates/w3cos-runtime/assets/test-fonts/Tinos-Italic.ttf",
            "crates/w3cos-runtime/assets/test-fonts/Cousine-Bold.ttf",
            "crates/w3cos-runtime/src/layout_ng/testdata/Ahem.ttf",
            "system/rootfs_overlay/usr/share/fonts/truetype/w3cos/DroidSansFallback.ttf",
        ]
        .iter()
        .map(|p| (format!("{root}{p}"), 0))
        .collect();
        if let Ok(extra) = std::env::var("FONTDUE_CMAP_TEST_FONTS") {
            for p in extra.split(':').filter(|p| !p.is_empty()) {
                fonts.push((p.to_string(), 0));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut checked = 0;
        for (path, index) in fonts {
            let (mapped, formats) = check_font(&path, index);
            eprintln!("{path}: {mapped} mapped, cmap formats {formats:?}");
            seen.extend(formats);
            checked += 1;
        }
        assert!(checked >= 9, "too few fonts checked");
        assert!(
            seen.contains(&4),
            "no format 4 font checked: {:?} was seen",
            seen
        );
        assert!(
            seen.contains(&12),
            "no format 12 font checked: {:?} was seen",
            seen
        );
    }
}

/// Direct-mapped per-thread cache of recent non-ASCII glyph lookups.
#[derive(Clone, Copy)]
struct LookupCacheEntry {
    font: usize,
    hash: usize,
    codepoint: u32,
    glyph: u16,
}

const LOOKUP_CACHE_SLOTS: usize = 1024;

std::thread_local! {
    static LOOKUP_CACHE: core::cell::RefCell<[LookupCacheEntry; LOOKUP_CACHE_SLOTS]> =
        const {
            core::cell::RefCell::new(
                [LookupCacheEntry {
                    font: 0,
                    hash: 0,
                    codepoint: 0,
                    glyph: 0,
                }; LOOKUP_CACHE_SLOTS],
            )
        };
}

#[inline]
fn lookup_cache_slot(font: usize, codepoint: u32) -> usize {
    let mixed = (font >> 4) as u32 ^ codepoint.wrapping_mul(0x9E37_79B1);
    (mixed as usize) & (LOOKUP_CACHE_SLOTS - 1)
}
