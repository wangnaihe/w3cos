use crate::color::Color;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, OnceLock};

#[path = "style_groups.rs"]
mod style_groups;
pub use style_groups::{StyleBox, StyleFlexGrid, StyleInherited, StyleRare, StyleSurround};

pub use crate::custom_properties::CustomProperties;
pub type CustomPropertyMap = crate::fxhash::FxHashMap<String, String>;
pub use crate::safe_area::{SafeAreaEdge, SafeAreaInsets};

/// Per-thread renderer adapter for the final font's zero-glyph advance.
pub type ChAdvanceProvider = fn(&Style) -> Option<f32>;
thread_local! {
    static CH_ADVANCE_PROVIDER: std::cell::Cell<Option<ChAdvanceProvider>> = const {
        std::cell::Cell::new(None)
    };
}

pub fn set_ch_advance_provider(provider: Option<ChAdvanceProvider>) {
    CH_ADVANCE_PROVIDER.with(|slot| slot.set(provider));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ColumnFill {
    Auto,
    #[default]
    Balance,
    BalanceAll,
}

/// Authored line style retained independently from the used border width.
/// In collapsed tables, hidden suppresses competitors while none does not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BorderLineStyle {
    None,
    Hidden,
    Dotted,
    Dashed,
    Solid,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl BorderLineStyle {
    pub fn is_visible(self) -> bool {
        !matches!(self, Self::None | Self::Hidden)
    }
}

/// Resolve CSS absolute lengths to canonical CSS pixels (96 px per inch).
/// Unitless values remain accepted for the runtime's existing native-style
/// compatibility; CSS declaration validation decides where only zero is legal.
pub fn parse_absolute_length_px(value: &str) -> Option<f32> {
    let value = value.trim();
    for (suffix, pixels_per_unit) in [
        ("px", 1.0_f64),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("q", 96.0 / 101.6),
        ("in", 96.0),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
    ] {
        if let Some(number) = value.strip_suffix(suffix)
            && let Ok(number) = number.trim().parse::<f64>()
        {
            // CSS numeric literals and canonical-unit factors are doubles.
            // Round once at the used f32 boundary, not before conversion:
            // e.g. 10pt otherwise gains one ULP and changes host glyph masks.
            return Some((number * pixels_per_unit) as f32);
        }
    }
    value.parse().ok()
}

/// Parse a CSS `<integer>` into the runtime's supported range.
///
/// CSS integers are not restricted to the host integer width. Keeping an
/// out-of-range value valid and clamping it preserves its ordering relative
/// to every representable value instead of dropping the declaration.
pub fn parse_css_integer_clamped(value: &str) -> Option<i32> {
    let value = value.trim();
    if let Ok(parsed) = value.parse::<i128>() {
        return Some(parsed.clamp(i32::MIN as i128, i32::MAX as i128) as i32);
    }

    let (negative, digits) = if let Some(digits) = value.strip_prefix('-') {
        (true, digits)
    } else if let Some(digits) = value.strip_prefix('+') {
        (false, digits)
    } else {
        (false, value)
    };
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(if negative { i32::MIN } else { i32::MAX })
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CssClipRect {
    pub top: Option<Dimension>,
    pub right: Option<Dimension>,
    pub bottom: Option<Dimension>,
    pub left: Option<Dimension>,
}

/// LayoutNG-only grid cascade. Kept off `Style` until a grid property is
/// set, so recursive tree walks do not copy unused strings on the stack.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GridNg {
    /// `grid-template-rows`. Legacy track sizing does not read this.
    #[serde(default)]
    pub grid_template_rows: Option<String>,
    /// `grid-row`. Legacy placement does not read this.
    #[serde(default)]
    pub grid_row: Option<String>,
    /// Raw `grid-template` shorthand, after the cascade.
    #[serde(default)]
    pub grid_template: Option<String>,
    /// Raw `grid` shorthand, after the cascade.
    #[serde(default)]
    pub grid_shorthand: Option<String>,
    #[serde(default)]
    pub grid_auto_flow: Option<String>,
    #[serde(default)]
    pub grid_auto_rows: Option<String>,
    #[serde(default)]
    pub grid_auto_columns: Option<String>,
    #[serde(default)]
    pub grid_template_areas: Option<String>,
    /// Raw `grid-area`. Not copied into `grid_column`, which Taffy reads.
    #[serde(default)]
    pub grid_area: Option<String>,
    /// Cascaded column template for LayoutNG. `None` with
    /// `grid_columns_cascaded` is an explicit `none` or a shorthand that
    /// reset the columns. Legacy keeps reading `grid_template_columns`.
    #[serde(default)]
    pub grid_columns_used: Option<String>,
    #[serde(default)]
    pub grid_columns_cascaded: bool,
    /// Cascaded `grid-column` / `grid-row` for LayoutNG, including
    /// `grid-area`. Absent until one of those properties is set.
    #[serde(default)]
    pub grid_column_used: Option<String>,
    #[serde(default)]
    pub grid_row_used: Option<String>,
    #[serde(default)]
    pub grid_placement_cascaded: bool,
}

fn intern_group<T: PartialEq>(current: &mut Arc<T>, parent: Option<&Arc<T>>, default: &Arc<T>) {
    if Arc::ptr_eq(current, default) {
        return;
    }
    if **current == **default {
        *current = Arc::clone(default);
        return;
    }
    if let Some(parent) = parent {
        if Arc::ptr_eq(current, parent) {
            return;
        }
        if **current == **parent {
            *current = Arc::clone(parent);
        }
    }
}

fn default_inherited() -> &'static Arc<StyleInherited> {
    static DEFAULT: OnceLock<Arc<StyleInherited>> = OnceLock::new();
    DEFAULT.get_or_init(|| Arc::new(StyleInherited::default()))
}

fn default_box() -> &'static Arc<StyleBox> {
    static DEFAULT: OnceLock<Arc<StyleBox>> = OnceLock::new();
    DEFAULT.get_or_init(|| Arc::new(StyleBox::default()))
}

fn default_surround() -> &'static Arc<StyleSurround> {
    static DEFAULT: OnceLock<Arc<StyleSurround>> = OnceLock::new();
    DEFAULT.get_or_init(|| Arc::new(StyleSurround::default()))
}

fn default_flex_grid() -> &'static Arc<StyleFlexGrid> {
    static DEFAULT: OnceLock<Arc<StyleFlexGrid>> = OnceLock::new();
    DEFAULT.get_or_init(|| Arc::new(StyleFlexGrid::default()))
}

fn default_rare() -> &'static Arc<StyleRare> {
    static DEFAULT: OnceLock<Arc<StyleRare>> = OnceLock::new();
    DEFAULT.get_or_init(|| Arc::new(StyleRare::default()))
}

/// CSS Modern Subset — Flexbox, Grid, Block, Inline, and positioning.
///
/// Hot layout and font fields stay inline. Remaining properties live in
/// copy-on-write `Arc` subgroups that share interned defaults, so two
/// elements that differ by one property do not clone the whole style.
#[derive(Debug, Clone)]
pub struct Style {
    pub display: Display,
    pub position: Position,
    pub float: Float,
    pub clear: Clear,
    pub width: Dimension,
    pub height: Dimension,
    pub padding: Edges,
    pub margin: Edges,
    pub background: Color,
    pub color: Color,
    pub font_size: f32,
    pub font_weight: u16,
    pub font_family: Option<String>,
    pub font_style: FontStyle,
    pub font_kerning: bool,
    pub font_feature_kern: Option<bool>,
    pub line_height: f32,
    pub opacity: f32,
    pub inherited: Arc<StyleInherited>,
    pub box_data: Arc<StyleBox>,
    pub surround: Arc<StyleSurround>,
    pub flex_grid: Arc<StyleFlexGrid>,
    pub rare: Arc<StyleRare>,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            display: Display::Flex,
            position: Position::Static,
            float: Float::None,
            clear: Clear::None,
            width: Dimension::Auto,
            height: Dimension::Auto,
            padding: Edges::ZERO,
            margin: Edges::ZERO,
            background: Color::TRANSPARENT,
            color: Color::WHITE,
            font_size: 16.0,
            font_weight: 400,
            font_family: None,
            font_style: FontStyle::Normal,
            font_kerning: true,
            font_feature_kern: None,
            line_height: 1.2,
            opacity: 1.0,
            inherited: Arc::clone(default_inherited()),
            box_data: Arc::clone(default_box()),
            surround: Arc::clone(default_surround()),
            flex_grid: Arc::clone(default_flex_grid()),
            rare: Arc::clone(default_rare()),
        }
    }
}

impl PartialEq for Style {
    fn eq(&self, other: &Self) -> bool {
        if std::ptr::eq(self, other) {
            return true;
        }
        if self.display != other.display {
            return false;
        }
        if self.position != other.position {
            return false;
        }
        if self.float != other.float {
            return false;
        }
        if self.clear != other.clear {
            return false;
        }
        if self.width != other.width {
            return false;
        }
        if self.height != other.height {
            return false;
        }
        if self.padding != other.padding {
            return false;
        }
        if self.margin != other.margin {
            return false;
        }
        if self.background != other.background {
            return false;
        }
        if self.color != other.color {
            return false;
        }
        if self.font_size != other.font_size {
            return false;
        }
        if self.font_weight != other.font_weight {
            return false;
        }
        if self.font_family != other.font_family {
            return false;
        }
        if self.font_style != other.font_style {
            return false;
        }
        if self.font_kerning != other.font_kerning {
            return false;
        }
        if self.font_feature_kern != other.font_feature_kern {
            return false;
        }
        if self.line_height != other.line_height {
            return false;
        }
        if self.opacity != other.opacity {
            return false;
        }
        if !(Arc::ptr_eq(&self.inherited, &other.inherited) || self.inherited == other.inherited) {
            return false;
        }
        if !(Arc::ptr_eq(&self.box_data, &other.box_data) || self.box_data == other.box_data) {
            return false;
        }
        if !(Arc::ptr_eq(&self.surround, &other.surround) || self.surround == other.surround) {
            return false;
        }
        if !(Arc::ptr_eq(&self.flex_grid, &other.flex_grid) || self.flex_grid == other.flex_grid) {
            return false;
        }
        if !(Arc::ptr_eq(&self.rare, &other.rare) || self.rare == other.rare) {
            return false;
        }
        true
    }
}

#[derive(Serialize, Deserialize)]
struct StyleWire {
    display: Display,
    position: Position,
    #[serde(default)]
    float: Float,
    #[serde(default)]
    clear: Clear,
    flex_direction: FlexDirection,
    justify_content: JustifyContent,
    align_items: AlignItems,
    flex_wrap: FlexWrap,
    flex_grow: f32,
    flex_shrink: f32,
    top: Dimension,
    right: Dimension,
    bottom: Dimension,
    left: Dimension,
    z_index: i32,
    gap: f32,
    #[serde(default)]
    row_gap: Option<f32>,
    #[serde(default)]
    column_gap: Option<f32>,
    #[serde(default)]
    column_width: Dimension,
    #[serde(default)]
    column_count: Option<u32>,
    #[serde(default)]
    column_fill: ColumnFill,
    #[serde(default)]
    border_spacing_x: f32,
    #[serde(default)]
    border_spacing_y: f32,
    #[serde(default)]
    border_collapse: bool,
    #[serde(default)]
    table_layout_fixed: bool,
    #[serde(default)]
    empty_cells_hide: bool,
    #[serde(default)]
    caption_side_bottom: bool,
    padding: Edges,
    margin: Edges,
    #[serde(default)]
    box_sizing: BoxSizing,
    width: Dimension,
    height: Dimension,
    min_width: Dimension,
    min_height: Dimension,
    max_width: Dimension,
    max_height: Dimension,
    overflow: Overflow,
    #[serde(default)]
    clip: Option<CssClipRect>,
    #[serde(default)]
    overflow_x: Option<Overflow>,
    #[serde(default)]
    overflow_y: Option<Overflow>,
    #[serde(default)]
    overflow_clip_x: bool,
    #[serde(default)]
    overflow_clip_y: bool,
    #[serde(default)]
    overflow_clip_margin: (u8, f32),
    #[serde(default)]
    overscroll_behavior: OverscrollBehavior,
    #[serde(default)]
    scroll_initial_target: ScrollInitialTarget,
    #[serde(default)]
    scroll_marker_group: ScrollMarkerGroup,
    #[serde(default = "default_overflow_anchor")]
    overflow_anchor: bool,
    background: Color,
    #[serde(default)]
    background_image: Option<String>,
    #[serde(default)]
    background_size: Option<String>,
    #[serde(default)]
    background_position: Option<String>,
    #[serde(default)]
    background_repeat: Option<String>,
    #[serde(default)]
    background_origin: Option<String>,
    #[serde(default)]
    background_clip: Option<String>,
    #[serde(default)]
    background_attachment: Option<String>,
    #[serde(default)]
    background_blend_mode: Option<String>,
    color: Color,
    #[serde(default)]
    color_rgba: Option<[f32; 4]>,
    font_size: f32,
    font_weight: u16,
    border_radius: f32,
    #[serde(default)]
    border_top_left_radius: Option<f32>,
    #[serde(default)]
    border_top_right_radius: Option<f32>,
    #[serde(default)]
    border_bottom_right_radius: Option<f32>,
    #[serde(default)]
    border_bottom_left_radius: Option<f32>,
    border_width: f32,
    border_color: Color,
    #[serde(default)]
    border_current_color: Option<[bool; 4]>,
    #[serde(default)]
    border_styles: [Option<BorderLineStyle>; 4],
    #[serde(default)]
    computed_border_widths: [Option<f32>; 4],
    #[serde(default)]
    border_top_width: Option<f32>,
    #[serde(default)]
    border_right_width: Option<f32>,
    #[serde(default)]
    border_bottom_width: Option<f32>,
    #[serde(default)]
    border_left_width: Option<f32>,
    #[serde(default)]
    border_top_color: Option<Color>,
    #[serde(default)]
    border_right_color: Option<Color>,
    #[serde(default)]
    border_bottom_color: Option<Color>,
    #[serde(default)]
    border_left_color: Option<Color>,
    opacity: f32,
    text_align: TextAlign,
    white_space: WhiteSpace,
    #[serde(default)]
    break_spaces: bool,
    line_height: f32,
    #[serde(default)]
    line_height_is_normal: bool,
    #[serde(default)]
    line_height_computed_px: Option<f32>,
    #[serde(default = "default_text_indent")]
    text_indent: Dimension,
    #[serde(default)]
    text_transform: TextTransform,
    letter_spacing: f32,
    #[serde(default)]
    word_spacing: f32,
    text_decoration: TextDecoration,
    text_overflow: TextOverflow,
    font_family: Option<String>,
    font_style: FontStyle,
    #[serde(default)]
    font_variant: FontVariant,
    #[serde(default = "default_font_kerning")]
    font_kerning: bool,
    #[serde(default)]
    font_feature_kern: Option<bool>,
    word_break: WordBreak,
    #[serde(default)]
    line_break: LineBreak,
    #[serde(default)]
    hanging_punctuation_last: bool,
    #[serde(default)]
    direction: TextDirection,
    #[serde(default)]
    writing_mode: WritingMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    logical_overrides: Option<Box<LogicalOverrides>>,
    #[serde(default)]
    unicode_bidi: UnicodeBidi,
    custom_properties: Option<CustomProperties>,
    contain: Contain,
    will_change: WillChange,
    filter: Option<String>,
    box_shadow: Option<BoxShadow>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    box_shadows: Vec<BoxShadow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backdrop_blur: Option<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    text_shadows: Vec<TextShadow>,
    transform: Transform2D,
    transition: Option<Transition>,
    animation: Option<Animation>,
    flex_basis: Dimension,
    order: i32,
    align_self: AlignSelf,
    align_content: AlignContent,
    #[serde(default)]
    justify_self: AlignSelf,
    #[serde(default)]
    justify_items: AlignItems,
    #[serde(default)]
    grid_template_columns: Option<String>,
    #[serde(default)]
    grid_column: Option<String>,
    #[serde(default)]
    grid_ng: Option<Box<GridNg>>,
    cursor: Cursor,
    pointer_events: PointerEvents,
    user_select: UserSelect,
    visibility: Visibility,
    outline_width: f32,
    outline_color: Color,
    outline_style: OutlineStyle,
}

impl From<&Style> for StyleWire {
    fn from(style: &Style) -> Self {
        Self {
            display: style.display,
            position: style.position,
            float: style.float,
            clear: style.clear,
            flex_direction: style.flex_direction(),
            justify_content: style.justify_content(),
            align_items: style.align_items(),
            flex_wrap: style.flex_wrap(),
            flex_grow: style.flex_grow(),
            flex_shrink: style.flex_shrink(),
            top: style.top(),
            right: style.right(),
            bottom: style.bottom(),
            left: style.left(),
            z_index: style.z_index(),
            gap: style.gap(),
            row_gap: style.row_gap(),
            column_gap: style.column_gap(),
            column_width: style.column_width(),
            column_count: style.column_count(),
            column_fill: style.column_fill(),
            border_spacing_x: style.border_spacing_x(),
            border_spacing_y: style.border_spacing_y(),
            border_collapse: style.border_collapse(),
            table_layout_fixed: style.table_layout_fixed(),
            empty_cells_hide: style.empty_cells_hide(),
            caption_side_bottom: style.caption_side_bottom(),
            padding: style.padding,
            margin: style.margin,
            box_sizing: style.box_sizing(),
            width: style.width,
            height: style.height,
            min_width: style.min_width(),
            min_height: style.min_height(),
            max_width: style.max_width(),
            max_height: style.max_height(),
            overflow: style.overflow(),
            clip: style.clip(),
            overflow_x: style.overflow_x(),
            overflow_y: style.overflow_y(),
            overflow_clip_x: style.overflow_clip_x(),
            overflow_clip_y: style.overflow_clip_y(),
            overflow_clip_margin: style.overflow_clip_margin(),
            overscroll_behavior: style.overscroll_behavior(),
            scroll_initial_target: style.scroll_initial_target(),
            scroll_marker_group: style.scroll_marker_group(),
            overflow_anchor: style.overflow_anchor(),
            background: style.background,
            background_image: style.background_image().clone(),
            background_size: style.background_size().clone(),
            background_position: style.background_position().clone(),
            background_repeat: style.background_repeat().clone(),
            background_origin: style.background_origin().clone(),
            background_clip: style.background_clip().clone(),
            background_attachment: style.background_attachment().clone(),
            background_blend_mode: style.background_blend_mode().clone(),
            color: style.color,
            color_rgba: style.color_rgba(),
            font_size: style.font_size,
            font_weight: style.font_weight,
            border_radius: style.border_radius(),
            border_top_left_radius: style.border_top_left_radius(),
            border_top_right_radius: style.border_top_right_radius(),
            border_bottom_right_radius: style.border_bottom_right_radius(),
            border_bottom_left_radius: style.border_bottom_left_radius(),
            border_width: style.border_width(),
            border_color: style.border_color(),
            border_current_color: style.border_current_color(),
            border_styles: style.border_styles(),
            computed_border_widths: style.computed_border_widths(),
            border_top_width: style.border_top_width(),
            border_right_width: style.border_right_width(),
            border_bottom_width: style.border_bottom_width(),
            border_left_width: style.border_left_width(),
            border_top_color: style.border_top_color(),
            border_right_color: style.border_right_color(),
            border_bottom_color: style.border_bottom_color(),
            border_left_color: style.border_left_color(),
            opacity: style.opacity,
            text_align: style.text_align(),
            white_space: style.white_space(),
            break_spaces: style.break_spaces(),
            line_height: style.line_height,
            line_height_is_normal: style.line_height_is_normal(),
            line_height_computed_px: style.line_height_computed_px(),
            text_indent: style.text_indent(),
            text_transform: style.text_transform(),
            letter_spacing: style.letter_spacing(),
            word_spacing: style.word_spacing(),
            text_decoration: style.text_decoration(),
            text_overflow: style.text_overflow(),
            font_family: style.font_family.clone(),
            font_style: style.font_style,
            font_variant: style.font_variant(),
            font_kerning: style.font_kerning,
            font_feature_kern: style.font_feature_kern,
            word_break: style.word_break(),
            line_break: style.line_break(),
            hanging_punctuation_last: style.hanging_punctuation_last(),
            direction: style.direction(),
            writing_mode: style.writing_mode(),
            logical_overrides: style.logical_overrides().clone(),
            unicode_bidi: style.unicode_bidi(),
            custom_properties: style.custom_properties().clone(),
            contain: style.contain(),
            will_change: style.will_change(),
            filter: style.filter().clone(),
            box_shadow: style.box_shadow(),
            box_shadows: style.box_shadows().clone(),
            backdrop_blur: style.backdrop_blur(),
            text_shadows: style.text_shadows().clone(),
            transform: style.transform(),
            transition: style.transition().clone(),
            animation: style.animation().clone(),
            flex_basis: style.flex_basis(),
            order: style.order(),
            align_self: style.align_self(),
            align_content: style.align_content(),
            justify_self: style.justify_self(),
            justify_items: style.justify_items(),
            grid_template_columns: style.grid_template_columns().clone(),
            grid_column: style.grid_column().clone(),
            grid_ng: style.grid_ng().clone(),
            cursor: style.cursor(),
            pointer_events: style.pointer_events(),
            user_select: style.user_select(),
            visibility: style.visibility(),
            outline_width: style.outline_width(),
            outline_color: style.outline_color(),
            outline_style: style.outline_style(),
        }
    }
}

impl From<StyleWire> for Style {
    fn from(wire: StyleWire) -> Self {
        let mut style = Self {
            display: wire.display,
            position: wire.position,
            float: wire.float,
            clear: wire.clear,
            width: wire.width,
            height: wire.height,
            padding: wire.padding,
            margin: wire.margin,
            background: wire.background,
            color: wire.color,
            font_size: wire.font_size,
            font_weight: wire.font_weight,
            font_family: wire.font_family,
            font_style: wire.font_style,
            font_kerning: wire.font_kerning,
            font_feature_kern: wire.font_feature_kern,
            line_height: wire.line_height,
            opacity: wire.opacity,
            inherited: Arc::clone(default_inherited()),
            box_data: Arc::clone(default_box()),
            surround: Arc::clone(default_surround()),
            flex_grid: Arc::clone(default_flex_grid()),
            rare: Arc::clone(default_rare()),
        };
        {
            let group = style.inherited_mut();
            group.color_rgba = wire.color_rgba;
            group.text_align = wire.text_align;
            group.white_space = wire.white_space;
            group.break_spaces = wire.break_spaces;
            group.line_height_is_normal = wire.line_height_is_normal;
            group.line_height_computed_px = wire.line_height_computed_px;
            group.text_indent = wire.text_indent;
            group.text_transform = wire.text_transform;
            group.letter_spacing = wire.letter_spacing;
            group.word_spacing = wire.word_spacing;
            group.text_decoration = wire.text_decoration;
            group.text_overflow = wire.text_overflow;
            group.font_variant = wire.font_variant;
            group.word_break = wire.word_break;
            group.line_break = wire.line_break;
            group.hanging_punctuation_last = wire.hanging_punctuation_last;
            group.direction = wire.direction;
            group.writing_mode = wire.writing_mode;
            group.unicode_bidi = wire.unicode_bidi;
            group.visibility = wire.visibility;
            group.cursor = wire.cursor;
            group.custom_properties = wire.custom_properties;
        }
        {
            let group = style.box_data_mut();
            group.box_sizing = wire.box_sizing;
            group.min_width = wire.min_width;
            group.min_height = wire.min_height;
            group.max_width = wire.max_width;
            group.max_height = wire.max_height;
            group.top = wire.top;
            group.right = wire.right;
            group.bottom = wire.bottom;
            group.left = wire.left;
            group.z_index = wire.z_index;
            group.gap = wire.gap;
            group.overflow = wire.overflow;
            group.clip = wire.clip;
            group.overflow_x = wire.overflow_x;
            group.overflow_y = wire.overflow_y;
            group.overflow_clip_x = wire.overflow_clip_x;
            group.overflow_clip_y = wire.overflow_clip_y;
            group.overflow_clip_margin = wire.overflow_clip_margin;
            group.overscroll_behavior = wire.overscroll_behavior;
            group.scroll_initial_target = wire.scroll_initial_target;
            group.scroll_marker_group = wire.scroll_marker_group;
            group.overflow_anchor = wire.overflow_anchor;
        }
        {
            let group = style.surround_mut();
            group.background_image = wire.background_image;
            group.background_size = wire.background_size;
            group.background_position = wire.background_position;
            group.background_repeat = wire.background_repeat;
            group.background_origin = wire.background_origin;
            group.background_clip = wire.background_clip;
            group.background_attachment = wire.background_attachment;
            group.background_blend_mode = wire.background_blend_mode;
            group.border_radius = wire.border_radius;
            group.border_top_left_radius = wire.border_top_left_radius;
            group.border_top_right_radius = wire.border_top_right_radius;
            group.border_bottom_right_radius = wire.border_bottom_right_radius;
            group.border_bottom_left_radius = wire.border_bottom_left_radius;
            group.border_width = wire.border_width;
            group.border_color = wire.border_color;
            group.border_current_color = wire.border_current_color;
            group.border_styles = wire.border_styles;
            group.computed_border_widths = wire.computed_border_widths;
            group.border_top_width = wire.border_top_width;
            group.border_right_width = wire.border_right_width;
            group.border_bottom_width = wire.border_bottom_width;
            group.border_left_width = wire.border_left_width;
            group.border_top_color = wire.border_top_color;
            group.border_right_color = wire.border_right_color;
            group.border_bottom_color = wire.border_bottom_color;
            group.border_left_color = wire.border_left_color;
            group.outline_width = wire.outline_width;
            group.outline_color = wire.outline_color;
            group.outline_style = wire.outline_style;
        }
        {
            let group = style.flex_grid_mut();
            group.flex_direction = wire.flex_direction;
            group.justify_content = wire.justify_content;
            group.align_items = wire.align_items;
            group.flex_wrap = wire.flex_wrap;
            group.flex_grow = wire.flex_grow;
            group.flex_shrink = wire.flex_shrink;
            group.flex_basis = wire.flex_basis;
            group.order = wire.order;
            group.align_self = wire.align_self;
            group.align_content = wire.align_content;
            group.justify_self = wire.justify_self;
            group.justify_items = wire.justify_items;
            group.row_gap = wire.row_gap;
            group.column_gap = wire.column_gap;
            group.column_width = wire.column_width;
            group.column_count = wire.column_count;
            group.column_fill = wire.column_fill;
            group.grid_template_columns = wire.grid_template_columns;
            group.grid_column = wire.grid_column;
            group.grid_ng = wire.grid_ng;
        }
        {
            let group = style.rare_mut();
            group.contain = wire.contain;
            group.will_change = wire.will_change;
            group.filter = wire.filter;
            group.box_shadow = wire.box_shadow;
            group.box_shadows = wire.box_shadows;
            group.backdrop_blur = wire.backdrop_blur;
            group.text_shadows = wire.text_shadows;
            group.transform = wire.transform;
            group.transition = wire.transition;
            group.animation = wire.animation;
            group.pointer_events = wire.pointer_events;
            group.user_select = wire.user_select;
            group.logical_overrides = wire.logical_overrides;
            group.border_spacing_x = wire.border_spacing_x;
            group.border_spacing_y = wire.border_spacing_y;
            group.border_collapse = wire.border_collapse;
            group.table_layout_fixed = wire.table_layout_fixed;
            group.empty_cells_hide = wire.empty_cells_hide;
            group.caption_side_bottom = wire.caption_side_bottom;
        }
        style.share_equivalent_groups(None);
        style
    }
}

impl Serialize for Style {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        StyleWire::from(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Style {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        StyleWire::deserialize(deserializer).map(Style::from)
    }
}

impl Style {
    #[inline]
    pub fn color_rgba(&self) -> Option<[f32; 4]> {
        self.inherited.color_rgba
    }
    #[inline]
    pub fn color_rgba_mut(&mut self) -> &mut Option<[f32; 4]> {
        &mut Arc::make_mut(&mut self.inherited).color_rgba
    }
    #[inline]
    pub fn set_color_rgba(&mut self, value: Option<[f32; 4]>) {
        Arc::make_mut(&mut self.inherited).color_rgba = value;
    }

    #[inline]
    pub fn text_align(&self) -> TextAlign {
        self.inherited.text_align
    }
    #[inline]
    pub fn text_align_mut(&mut self) -> &mut TextAlign {
        &mut Arc::make_mut(&mut self.inherited).text_align
    }
    #[inline]
    pub fn set_text_align(&mut self, value: TextAlign) {
        Arc::make_mut(&mut self.inherited).text_align = value;
    }

    #[inline]
    pub fn white_space(&self) -> WhiteSpace {
        self.inherited.white_space
    }
    #[inline]
    pub fn white_space_mut(&mut self) -> &mut WhiteSpace {
        &mut Arc::make_mut(&mut self.inherited).white_space
    }
    #[inline]
    pub fn set_white_space(&mut self, value: WhiteSpace) {
        Arc::make_mut(&mut self.inherited).white_space = value;
    }

    #[inline]
    pub fn break_spaces(&self) -> bool {
        self.inherited.break_spaces
    }
    #[inline]
    pub fn break_spaces_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.inherited).break_spaces
    }
    #[inline]
    pub fn set_break_spaces(&mut self, value: bool) {
        Arc::make_mut(&mut self.inherited).break_spaces = value;
    }

    #[inline]
    pub fn line_height_is_normal(&self) -> bool {
        self.inherited.line_height_is_normal
    }
    #[inline]
    pub fn line_height_is_normal_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.inherited).line_height_is_normal
    }
    #[inline]
    pub fn set_line_height_is_normal(&mut self, value: bool) {
        Arc::make_mut(&mut self.inherited).line_height_is_normal = value;
    }

    #[inline]
    pub fn line_height_computed_px(&self) -> Option<f32> {
        self.inherited.line_height_computed_px
    }
    #[inline]
    pub fn line_height_computed_px_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.inherited).line_height_computed_px
    }
    #[inline]
    pub fn set_line_height_computed_px(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.inherited).line_height_computed_px = value;
    }

    #[inline]
    pub fn text_indent(&self) -> Dimension {
        self.inherited.text_indent
    }
    #[inline]
    pub fn text_indent_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.inherited).text_indent
    }
    #[inline]
    pub fn set_text_indent(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.inherited).text_indent = value;
    }

    #[inline]
    pub fn text_transform(&self) -> TextTransform {
        self.inherited.text_transform
    }
    #[inline]
    pub fn text_transform_mut(&mut self) -> &mut TextTransform {
        &mut Arc::make_mut(&mut self.inherited).text_transform
    }
    #[inline]
    pub fn set_text_transform(&mut self, value: TextTransform) {
        Arc::make_mut(&mut self.inherited).text_transform = value;
    }

    #[inline]
    pub fn letter_spacing(&self) -> f32 {
        self.inherited.letter_spacing
    }
    #[inline]
    pub fn letter_spacing_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.inherited).letter_spacing
    }
    #[inline]
    pub fn set_letter_spacing(&mut self, value: f32) {
        Arc::make_mut(&mut self.inherited).letter_spacing = value;
    }

    #[inline]
    pub fn word_spacing(&self) -> f32 {
        self.inherited.word_spacing
    }
    #[inline]
    pub fn word_spacing_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.inherited).word_spacing
    }
    #[inline]
    pub fn set_word_spacing(&mut self, value: f32) {
        Arc::make_mut(&mut self.inherited).word_spacing = value;
    }

    #[inline]
    pub fn text_decoration(&self) -> TextDecoration {
        self.inherited.text_decoration
    }
    #[inline]
    pub fn text_decoration_mut(&mut self) -> &mut TextDecoration {
        &mut Arc::make_mut(&mut self.inherited).text_decoration
    }
    #[inline]
    pub fn set_text_decoration(&mut self, value: TextDecoration) {
        Arc::make_mut(&mut self.inherited).text_decoration = value;
    }

    #[inline]
    pub fn text_overflow(&self) -> TextOverflow {
        self.inherited.text_overflow
    }
    #[inline]
    pub fn text_overflow_mut(&mut self) -> &mut TextOverflow {
        &mut Arc::make_mut(&mut self.inherited).text_overflow
    }
    #[inline]
    pub fn set_text_overflow(&mut self, value: TextOverflow) {
        Arc::make_mut(&mut self.inherited).text_overflow = value;
    }

    #[inline]
    pub fn font_variant(&self) -> FontVariant {
        self.inherited.font_variant
    }
    #[inline]
    pub fn font_variant_mut(&mut self) -> &mut FontVariant {
        &mut Arc::make_mut(&mut self.inherited).font_variant
    }
    #[inline]
    pub fn set_font_variant(&mut self, value: FontVariant) {
        Arc::make_mut(&mut self.inherited).font_variant = value;
    }

    #[inline]
    pub fn word_break(&self) -> WordBreak {
        self.inherited.word_break
    }
    #[inline]
    pub fn word_break_mut(&mut self) -> &mut WordBreak {
        &mut Arc::make_mut(&mut self.inherited).word_break
    }
    #[inline]
    pub fn set_word_break(&mut self, value: WordBreak) {
        Arc::make_mut(&mut self.inherited).word_break = value;
    }

    #[inline]
    pub fn line_break(&self) -> LineBreak {
        self.inherited.line_break
    }
    #[inline]
    pub fn line_break_mut(&mut self) -> &mut LineBreak {
        &mut Arc::make_mut(&mut self.inherited).line_break
    }
    #[inline]
    pub fn set_line_break(&mut self, value: LineBreak) {
        Arc::make_mut(&mut self.inherited).line_break = value;
    }

    #[inline]
    pub fn hanging_punctuation_last(&self) -> bool {
        self.inherited.hanging_punctuation_last
    }
    #[inline]
    pub fn hanging_punctuation_last_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.inherited).hanging_punctuation_last
    }
    #[inline]
    pub fn set_hanging_punctuation_last(&mut self, value: bool) {
        Arc::make_mut(&mut self.inherited).hanging_punctuation_last = value;
    }

    #[inline]
    pub fn direction(&self) -> TextDirection {
        self.inherited.direction
    }
    #[inline]
    pub fn direction_mut(&mut self) -> &mut TextDirection {
        &mut Arc::make_mut(&mut self.inherited).direction
    }
    #[inline]
    pub fn set_direction(&mut self, value: TextDirection) {
        Arc::make_mut(&mut self.inherited).direction = value;
    }

    #[inline]
    pub fn writing_mode(&self) -> WritingMode {
        self.inherited.writing_mode
    }
    #[inline]
    pub fn writing_mode_mut(&mut self) -> &mut WritingMode {
        &mut Arc::make_mut(&mut self.inherited).writing_mode
    }
    #[inline]
    pub fn set_writing_mode(&mut self, value: WritingMode) {
        Arc::make_mut(&mut self.inherited).writing_mode = value;
    }

    #[inline]
    pub fn unicode_bidi(&self) -> UnicodeBidi {
        self.inherited.unicode_bidi
    }
    #[inline]
    pub fn unicode_bidi_mut(&mut self) -> &mut UnicodeBidi {
        &mut Arc::make_mut(&mut self.inherited).unicode_bidi
    }
    #[inline]
    pub fn set_unicode_bidi(&mut self, value: UnicodeBidi) {
        Arc::make_mut(&mut self.inherited).unicode_bidi = value;
    }

    #[inline]
    pub fn visibility(&self) -> Visibility {
        self.inherited.visibility
    }
    #[inline]
    pub fn visibility_mut(&mut self) -> &mut Visibility {
        &mut Arc::make_mut(&mut self.inherited).visibility
    }
    #[inline]
    pub fn set_visibility(&mut self, value: Visibility) {
        Arc::make_mut(&mut self.inherited).visibility = value;
    }

    #[inline]
    pub fn cursor(&self) -> Cursor {
        self.inherited.cursor
    }
    #[inline]
    pub fn cursor_mut(&mut self) -> &mut Cursor {
        &mut Arc::make_mut(&mut self.inherited).cursor
    }
    #[inline]
    pub fn set_cursor(&mut self, value: Cursor) {
        Arc::make_mut(&mut self.inherited).cursor = value;
    }

    #[inline]
    pub fn custom_properties(&self) -> &Option<CustomProperties> {
        &self.inherited.custom_properties
    }
    #[inline]
    pub fn custom_properties_mut(&mut self) -> &mut Option<CustomProperties> {
        &mut Arc::make_mut(&mut self.inherited).custom_properties
    }
    #[inline]
    pub fn set_custom_properties(&mut self, value: Option<CustomProperties>) {
        Arc::make_mut(&mut self.inherited).custom_properties = value;
    }

    #[inline]
    pub fn box_sizing(&self) -> BoxSizing {
        self.box_data.box_sizing
    }
    #[inline]
    pub fn box_sizing_mut(&mut self) -> &mut BoxSizing {
        &mut Arc::make_mut(&mut self.box_data).box_sizing
    }
    #[inline]
    pub fn set_box_sizing(&mut self, value: BoxSizing) {
        Arc::make_mut(&mut self.box_data).box_sizing = value;
    }

    #[inline]
    pub fn min_width(&self) -> Dimension {
        self.box_data.min_width
    }
    #[inline]
    pub fn min_width_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).min_width
    }
    #[inline]
    pub fn set_min_width(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).min_width = value;
    }

    #[inline]
    pub fn min_height(&self) -> Dimension {
        self.box_data.min_height
    }
    #[inline]
    pub fn min_height_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).min_height
    }
    #[inline]
    pub fn set_min_height(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).min_height = value;
    }

    #[inline]
    pub fn max_width(&self) -> Dimension {
        self.box_data.max_width
    }
    #[inline]
    pub fn max_width_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).max_width
    }
    #[inline]
    pub fn set_max_width(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).max_width = value;
    }

    #[inline]
    pub fn max_height(&self) -> Dimension {
        self.box_data.max_height
    }
    #[inline]
    pub fn max_height_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).max_height
    }
    #[inline]
    pub fn set_max_height(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).max_height = value;
    }

    #[inline]
    pub fn top(&self) -> Dimension {
        self.box_data.top
    }
    #[inline]
    pub fn top_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).top
    }
    #[inline]
    pub fn set_top(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).top = value;
    }

    #[inline]
    pub fn right(&self) -> Dimension {
        self.box_data.right
    }
    #[inline]
    pub fn right_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).right
    }
    #[inline]
    pub fn set_right(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).right = value;
    }

    #[inline]
    pub fn bottom(&self) -> Dimension {
        self.box_data.bottom
    }
    #[inline]
    pub fn bottom_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).bottom
    }
    #[inline]
    pub fn set_bottom(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).bottom = value;
    }

    #[inline]
    pub fn left(&self) -> Dimension {
        self.box_data.left
    }
    #[inline]
    pub fn left_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.box_data).left
    }
    #[inline]
    pub fn set_left(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.box_data).left = value;
    }

    #[inline]
    pub fn z_index(&self) -> i32 {
        self.box_data.z_index
    }
    #[inline]
    pub fn z_index_mut(&mut self) -> &mut i32 {
        &mut Arc::make_mut(&mut self.box_data).z_index
    }
    #[inline]
    pub fn set_z_index(&mut self, value: i32) {
        Arc::make_mut(&mut self.box_data).z_index = value;
    }

    #[inline]
    pub fn gap(&self) -> f32 {
        self.box_data.gap
    }
    #[inline]
    pub fn gap_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.box_data).gap
    }
    #[inline]
    pub fn set_gap(&mut self, value: f32) {
        Arc::make_mut(&mut self.box_data).gap = value;
    }

    #[inline]
    pub fn overflow(&self) -> Overflow {
        self.box_data.overflow
    }
    #[inline]
    pub fn overflow_mut(&mut self) -> &mut Overflow {
        &mut Arc::make_mut(&mut self.box_data).overflow
    }
    #[inline]
    pub fn set_overflow(&mut self, value: Overflow) {
        Arc::make_mut(&mut self.box_data).overflow = value;
    }

    #[inline]
    pub fn clip(&self) -> Option<CssClipRect> {
        self.box_data.clip
    }
    #[inline]
    pub fn clip_mut(&mut self) -> &mut Option<CssClipRect> {
        &mut Arc::make_mut(&mut self.box_data).clip
    }
    #[inline]
    pub fn set_clip(&mut self, value: Option<CssClipRect>) {
        Arc::make_mut(&mut self.box_data).clip = value;
    }

    #[inline]
    pub fn overflow_x(&self) -> Option<Overflow> {
        self.box_data.overflow_x
    }
    #[inline]
    pub fn overflow_x_mut(&mut self) -> &mut Option<Overflow> {
        &mut Arc::make_mut(&mut self.box_data).overflow_x
    }
    #[inline]
    pub fn set_overflow_x(&mut self, value: Option<Overflow>) {
        Arc::make_mut(&mut self.box_data).overflow_x = value;
    }

    #[inline]
    pub fn overflow_y(&self) -> Option<Overflow> {
        self.box_data.overflow_y
    }
    #[inline]
    pub fn overflow_y_mut(&mut self) -> &mut Option<Overflow> {
        &mut Arc::make_mut(&mut self.box_data).overflow_y
    }
    #[inline]
    pub fn set_overflow_y(&mut self, value: Option<Overflow>) {
        Arc::make_mut(&mut self.box_data).overflow_y = value;
    }

    #[inline]
    pub fn overflow_clip_x(&self) -> bool {
        self.box_data.overflow_clip_x
    }
    #[inline]
    pub fn overflow_clip_x_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.box_data).overflow_clip_x
    }
    #[inline]
    pub fn set_overflow_clip_x(&mut self, value: bool) {
        Arc::make_mut(&mut self.box_data).overflow_clip_x = value;
    }

    #[inline]
    pub fn overflow_clip_y(&self) -> bool {
        self.box_data.overflow_clip_y
    }
    #[inline]
    pub fn overflow_clip_y_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.box_data).overflow_clip_y
    }
    #[inline]
    pub fn set_overflow_clip_y(&mut self, value: bool) {
        Arc::make_mut(&mut self.box_data).overflow_clip_y = value;
    }

    #[inline]
    pub fn overflow_clip_margin(&self) -> (u8, f32) {
        self.box_data.overflow_clip_margin
    }
    #[inline]
    pub fn overflow_clip_margin_mut(&mut self) -> &mut (u8, f32) {
        &mut Arc::make_mut(&mut self.box_data).overflow_clip_margin
    }
    #[inline]
    pub fn set_overflow_clip_margin(&mut self, value: (u8, f32)) {
        if self.box_data.overflow_clip_margin == value {
            return;
        }
        Arc::make_mut(&mut self.box_data).overflow_clip_margin = value;
    }

    #[inline]
    pub fn overscroll_behavior(&self) -> OverscrollBehavior {
        self.box_data.overscroll_behavior
    }
    #[inline]
    pub fn overscroll_behavior_mut(&mut self) -> &mut OverscrollBehavior {
        &mut Arc::make_mut(&mut self.box_data).overscroll_behavior
    }
    #[inline]
    pub fn set_overscroll_behavior(&mut self, value: OverscrollBehavior) {
        Arc::make_mut(&mut self.box_data).overscroll_behavior = value;
    }

    #[inline]
    pub fn scroll_initial_target(&self) -> ScrollInitialTarget {
        self.box_data.scroll_initial_target
    }
    #[inline]
    pub fn scroll_initial_target_mut(&mut self) -> &mut ScrollInitialTarget {
        &mut Arc::make_mut(&mut self.box_data).scroll_initial_target
    }
    #[inline]
    pub fn set_scroll_initial_target(&mut self, value: ScrollInitialTarget) {
        Arc::make_mut(&mut self.box_data).scroll_initial_target = value;
    }

    #[inline]
    pub fn scroll_marker_group(&self) -> ScrollMarkerGroup {
        self.box_data.scroll_marker_group
    }
    #[inline]
    pub fn scroll_marker_group_mut(&mut self) -> &mut ScrollMarkerGroup {
        &mut Arc::make_mut(&mut self.box_data).scroll_marker_group
    }
    #[inline]
    pub fn set_scroll_marker_group(&mut self, value: ScrollMarkerGroup) {
        Arc::make_mut(&mut self.box_data).scroll_marker_group = value;
    }

    #[inline]
    pub fn overflow_anchor(&self) -> bool {
        self.box_data.overflow_anchor
    }
    #[inline]
    pub fn overflow_anchor_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.box_data).overflow_anchor
    }
    #[inline]
    pub fn set_overflow_anchor(&mut self, value: bool) {
        Arc::make_mut(&mut self.box_data).overflow_anchor = value;
    }

    #[inline]
    pub fn background_image(&self) -> &Option<String> {
        &self.surround.background_image
    }
    #[inline]
    pub fn background_image_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_image
    }
    #[inline]
    pub fn set_background_image(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_image = value;
    }

    #[inline]
    pub fn background_size(&self) -> &Option<String> {
        &self.surround.background_size
    }
    #[inline]
    pub fn background_size_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_size
    }
    #[inline]
    pub fn set_background_size(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_size = value;
    }

    #[inline]
    pub fn background_position(&self) -> &Option<String> {
        &self.surround.background_position
    }
    #[inline]
    pub fn background_position_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_position
    }
    #[inline]
    pub fn set_background_position(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_position = value;
    }

    #[inline]
    pub fn background_repeat(&self) -> &Option<String> {
        &self.surround.background_repeat
    }
    #[inline]
    pub fn background_repeat_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_repeat
    }
    #[inline]
    pub fn set_background_repeat(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_repeat = value;
    }

    #[inline]
    pub fn background_origin(&self) -> &Option<String> {
        &self.surround.background_origin
    }
    #[inline]
    pub fn background_origin_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_origin
    }
    #[inline]
    pub fn set_background_origin(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_origin = value;
    }

    #[inline]
    pub fn background_clip(&self) -> &Option<String> {
        &self.surround.background_clip
    }
    #[inline]
    pub fn background_clip_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_clip
    }
    #[inline]
    pub fn set_background_clip(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_clip = value;
    }

    #[inline]
    pub fn background_attachment(&self) -> &Option<String> {
        &self.surround.background_attachment
    }
    #[inline]
    pub fn background_attachment_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_attachment
    }
    #[inline]
    pub fn set_background_attachment(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_attachment = value;
    }

    #[inline]
    pub fn background_blend_mode(&self) -> &Option<String> {
        &self.surround.background_blend_mode
    }
    #[inline]
    pub fn background_blend_mode_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.surround).background_blend_mode
    }
    #[inline]
    pub fn set_background_blend_mode(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.surround).background_blend_mode = value;
    }

    #[inline]
    pub fn border_radius(&self) -> f32 {
        self.surround.border_radius
    }
    #[inline]
    pub fn border_radius_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.surround).border_radius
    }
    #[inline]
    pub fn set_border_radius(&mut self, value: f32) {
        Arc::make_mut(&mut self.surround).border_radius = value;
    }

    #[inline]
    pub fn border_top_left_radius(&self) -> Option<f32> {
        self.surround.border_top_left_radius
    }
    #[inline]
    pub fn border_top_left_radius_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_top_left_radius
    }
    #[inline]
    pub fn set_border_top_left_radius(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_top_left_radius = value;
    }

    #[inline]
    pub fn border_top_right_radius(&self) -> Option<f32> {
        self.surround.border_top_right_radius
    }
    #[inline]
    pub fn border_top_right_radius_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_top_right_radius
    }
    #[inline]
    pub fn set_border_top_right_radius(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_top_right_radius = value;
    }

    #[inline]
    pub fn border_bottom_right_radius(&self) -> Option<f32> {
        self.surround.border_bottom_right_radius
    }
    #[inline]
    pub fn border_bottom_right_radius_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_bottom_right_radius
    }
    #[inline]
    pub fn set_border_bottom_right_radius(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_bottom_right_radius = value;
    }

    #[inline]
    pub fn border_bottom_left_radius(&self) -> Option<f32> {
        self.surround.border_bottom_left_radius
    }
    #[inline]
    pub fn border_bottom_left_radius_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_bottom_left_radius
    }
    #[inline]
    pub fn set_border_bottom_left_radius(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_bottom_left_radius = value;
    }

    #[inline]
    pub fn border_width(&self) -> f32 {
        self.surround.border_width
    }
    #[inline]
    pub fn border_width_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.surround).border_width
    }
    #[inline]
    pub fn set_border_width(&mut self, value: f32) {
        Arc::make_mut(&mut self.surround).border_width = value;
    }

    #[inline]
    pub fn border_color(&self) -> Color {
        self.surround.border_color
    }
    #[inline]
    pub fn border_color_mut(&mut self) -> &mut Color {
        &mut Arc::make_mut(&mut self.surround).border_color
    }
    #[inline]
    pub fn set_border_color(&mut self, value: Color) {
        Arc::make_mut(&mut self.surround).border_color = value;
    }

    #[inline]
    pub fn border_current_color(&self) -> Option<[bool; 4]> {
        self.surround.border_current_color
    }
    #[inline]
    pub fn border_current_color_mut(&mut self) -> &mut Option<[bool; 4]> {
        &mut Arc::make_mut(&mut self.surround).border_current_color
    }
    #[inline]
    pub fn set_border_current_color(&mut self, value: Option<[bool; 4]>) {
        Arc::make_mut(&mut self.surround).border_current_color = value;
    }

    #[inline]
    pub fn border_styles(&self) -> [Option<BorderLineStyle>; 4] {
        self.surround.border_styles
    }
    #[inline]
    pub fn border_styles_mut(&mut self) -> &mut [Option<BorderLineStyle>; 4] {
        &mut Arc::make_mut(&mut self.surround).border_styles
    }
    #[inline]
    pub fn set_border_styles(&mut self, value: [Option<BorderLineStyle>; 4]) {
        Arc::make_mut(&mut self.surround).border_styles = value;
    }

    #[inline]
    pub fn computed_border_widths(&self) -> [Option<f32>; 4] {
        self.surround.computed_border_widths
    }
    #[inline]
    pub fn computed_border_widths_mut(&mut self) -> &mut [Option<f32>; 4] {
        &mut Arc::make_mut(&mut self.surround).computed_border_widths
    }
    #[inline]
    pub fn set_computed_border_widths(&mut self, value: [Option<f32>; 4]) {
        Arc::make_mut(&mut self.surround).computed_border_widths = value;
    }

    #[inline]
    pub fn border_top_width(&self) -> Option<f32> {
        self.surround.border_top_width
    }
    #[inline]
    pub fn border_top_width_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_top_width
    }
    #[inline]
    pub fn set_border_top_width(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_top_width = value;
    }

    #[inline]
    pub fn border_right_width(&self) -> Option<f32> {
        self.surround.border_right_width
    }
    #[inline]
    pub fn border_right_width_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_right_width
    }
    #[inline]
    pub fn set_border_right_width(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_right_width = value;
    }

    #[inline]
    pub fn border_bottom_width(&self) -> Option<f32> {
        self.surround.border_bottom_width
    }
    #[inline]
    pub fn border_bottom_width_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_bottom_width
    }
    #[inline]
    pub fn set_border_bottom_width(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_bottom_width = value;
    }

    #[inline]
    pub fn border_left_width(&self) -> Option<f32> {
        self.surround.border_left_width
    }
    #[inline]
    pub fn border_left_width_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.surround).border_left_width
    }
    #[inline]
    pub fn set_border_left_width(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.surround).border_left_width = value;
    }

    #[inline]
    pub fn border_top_color(&self) -> Option<Color> {
        self.surround.border_top_color
    }
    #[inline]
    pub fn border_top_color_mut(&mut self) -> &mut Option<Color> {
        &mut Arc::make_mut(&mut self.surround).border_top_color
    }
    #[inline]
    pub fn set_border_top_color(&mut self, value: Option<Color>) {
        Arc::make_mut(&mut self.surround).border_top_color = value;
    }

    #[inline]
    pub fn border_right_color(&self) -> Option<Color> {
        self.surround.border_right_color
    }
    #[inline]
    pub fn border_right_color_mut(&mut self) -> &mut Option<Color> {
        &mut Arc::make_mut(&mut self.surround).border_right_color
    }
    #[inline]
    pub fn set_border_right_color(&mut self, value: Option<Color>) {
        Arc::make_mut(&mut self.surround).border_right_color = value;
    }

    #[inline]
    pub fn border_bottom_color(&self) -> Option<Color> {
        self.surround.border_bottom_color
    }
    #[inline]
    pub fn border_bottom_color_mut(&mut self) -> &mut Option<Color> {
        &mut Arc::make_mut(&mut self.surround).border_bottom_color
    }
    #[inline]
    pub fn set_border_bottom_color(&mut self, value: Option<Color>) {
        Arc::make_mut(&mut self.surround).border_bottom_color = value;
    }

    #[inline]
    pub fn border_left_color(&self) -> Option<Color> {
        self.surround.border_left_color
    }
    #[inline]
    pub fn border_left_color_mut(&mut self) -> &mut Option<Color> {
        &mut Arc::make_mut(&mut self.surround).border_left_color
    }
    #[inline]
    pub fn set_border_left_color(&mut self, value: Option<Color>) {
        Arc::make_mut(&mut self.surround).border_left_color = value;
    }

    #[inline]
    pub fn outline_width(&self) -> f32 {
        self.surround.outline_width
    }
    #[inline]
    pub fn outline_width_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.surround).outline_width
    }
    #[inline]
    pub fn set_outline_width(&mut self, value: f32) {
        Arc::make_mut(&mut self.surround).outline_width = value;
    }

    #[inline]
    pub fn outline_color(&self) -> Color {
        self.surround.outline_color
    }
    #[inline]
    pub fn outline_color_mut(&mut self) -> &mut Color {
        &mut Arc::make_mut(&mut self.surround).outline_color
    }
    #[inline]
    pub fn set_outline_color(&mut self, value: Color) {
        Arc::make_mut(&mut self.surround).outline_color = value;
    }

    #[inline]
    pub fn outline_style(&self) -> OutlineStyle {
        self.surround.outline_style
    }
    #[inline]
    pub fn outline_style_mut(&mut self) -> &mut OutlineStyle {
        &mut Arc::make_mut(&mut self.surround).outline_style
    }
    #[inline]
    pub fn set_outline_style(&mut self, value: OutlineStyle) {
        Arc::make_mut(&mut self.surround).outline_style = value;
    }

    #[inline]
    pub fn flex_direction(&self) -> FlexDirection {
        self.flex_grid.flex_direction
    }
    #[inline]
    pub fn flex_direction_mut(&mut self) -> &mut FlexDirection {
        &mut Arc::make_mut(&mut self.flex_grid).flex_direction
    }
    #[inline]
    pub fn set_flex_direction(&mut self, value: FlexDirection) {
        Arc::make_mut(&mut self.flex_grid).flex_direction = value;
    }

    #[inline]
    pub fn justify_content(&self) -> JustifyContent {
        self.flex_grid.justify_content
    }
    #[inline]
    pub fn justify_content_mut(&mut self) -> &mut JustifyContent {
        &mut Arc::make_mut(&mut self.flex_grid).justify_content
    }
    #[inline]
    pub fn set_justify_content(&mut self, value: JustifyContent) {
        Arc::make_mut(&mut self.flex_grid).justify_content = value;
    }

    #[inline]
    pub fn align_items(&self) -> AlignItems {
        self.flex_grid.align_items
    }
    #[inline]
    pub fn align_items_mut(&mut self) -> &mut AlignItems {
        &mut Arc::make_mut(&mut self.flex_grid).align_items
    }
    #[inline]
    pub fn set_align_items(&mut self, value: AlignItems) {
        Arc::make_mut(&mut self.flex_grid).align_items = value;
    }

    #[inline]
    pub fn flex_wrap(&self) -> FlexWrap {
        self.flex_grid.flex_wrap
    }
    #[inline]
    pub fn flex_wrap_mut(&mut self) -> &mut FlexWrap {
        &mut Arc::make_mut(&mut self.flex_grid).flex_wrap
    }
    #[inline]
    pub fn set_flex_wrap(&mut self, value: FlexWrap) {
        Arc::make_mut(&mut self.flex_grid).flex_wrap = value;
    }

    #[inline]
    pub fn flex_grow(&self) -> f32 {
        self.flex_grid.flex_grow
    }
    #[inline]
    pub fn flex_grow_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.flex_grid).flex_grow
    }
    #[inline]
    pub fn set_flex_grow(&mut self, value: f32) {
        Arc::make_mut(&mut self.flex_grid).flex_grow = value;
    }

    #[inline]
    pub fn flex_shrink(&self) -> f32 {
        self.flex_grid.flex_shrink
    }
    #[inline]
    pub fn flex_shrink_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.flex_grid).flex_shrink
    }
    #[inline]
    pub fn set_flex_shrink(&mut self, value: f32) {
        Arc::make_mut(&mut self.flex_grid).flex_shrink = value;
    }

    #[inline]
    pub fn flex_basis(&self) -> Dimension {
        self.flex_grid.flex_basis
    }
    #[inline]
    pub fn flex_basis_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.flex_grid).flex_basis
    }
    #[inline]
    pub fn set_flex_basis(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.flex_grid).flex_basis = value;
    }

    #[inline]
    pub fn order(&self) -> i32 {
        self.flex_grid.order
    }
    #[inline]
    pub fn order_mut(&mut self) -> &mut i32 {
        &mut Arc::make_mut(&mut self.flex_grid).order
    }
    #[inline]
    pub fn set_order(&mut self, value: i32) {
        Arc::make_mut(&mut self.flex_grid).order = value;
    }

    #[inline]
    pub fn align_self(&self) -> AlignSelf {
        self.flex_grid.align_self
    }
    #[inline]
    pub fn align_self_mut(&mut self) -> &mut AlignSelf {
        &mut Arc::make_mut(&mut self.flex_grid).align_self
    }
    #[inline]
    pub fn set_align_self(&mut self, value: AlignSelf) {
        Arc::make_mut(&mut self.flex_grid).align_self = value;
    }

    #[inline]
    pub fn align_content(&self) -> AlignContent {
        self.flex_grid.align_content
    }
    #[inline]
    pub fn align_content_mut(&mut self) -> &mut AlignContent {
        &mut Arc::make_mut(&mut self.flex_grid).align_content
    }
    #[inline]
    pub fn set_align_content(&mut self, value: AlignContent) {
        Arc::make_mut(&mut self.flex_grid).align_content = value;
    }

    #[inline]
    pub fn justify_self(&self) -> AlignSelf {
        self.flex_grid.justify_self
    }
    #[inline]
    pub fn justify_self_mut(&mut self) -> &mut AlignSelf {
        &mut Arc::make_mut(&mut self.flex_grid).justify_self
    }
    #[inline]
    pub fn set_justify_self(&mut self, value: AlignSelf) {
        Arc::make_mut(&mut self.flex_grid).justify_self = value;
    }

    #[inline]
    pub fn justify_items(&self) -> AlignItems {
        self.flex_grid.justify_items
    }
    #[inline]
    pub fn justify_items_mut(&mut self) -> &mut AlignItems {
        &mut Arc::make_mut(&mut self.flex_grid).justify_items
    }
    #[inline]
    pub fn set_justify_items(&mut self, value: AlignItems) {
        Arc::make_mut(&mut self.flex_grid).justify_items = value;
    }

    #[inline]
    pub fn row_gap(&self) -> Option<f32> {
        self.flex_grid.row_gap
    }
    #[inline]
    pub fn row_gap_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.flex_grid).row_gap
    }
    #[inline]
    pub fn set_row_gap(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.flex_grid).row_gap = value;
    }

    #[inline]
    pub fn column_gap(&self) -> Option<f32> {
        self.flex_grid.column_gap
    }
    #[inline]
    pub fn column_gap_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.flex_grid).column_gap
    }
    #[inline]
    pub fn set_column_gap(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.flex_grid).column_gap = value;
    }

    #[inline]
    pub fn column_width(&self) -> Dimension {
        self.flex_grid.column_width
    }
    #[inline]
    pub fn column_width_mut(&mut self) -> &mut Dimension {
        &mut Arc::make_mut(&mut self.flex_grid).column_width
    }
    #[inline]
    pub fn set_column_width(&mut self, value: Dimension) {
        Arc::make_mut(&mut self.flex_grid).column_width = value;
    }

    #[inline]
    pub fn column_count(&self) -> Option<u32> {
        self.flex_grid.column_count
    }
    #[inline]
    pub fn column_count_mut(&mut self) -> &mut Option<u32> {
        &mut Arc::make_mut(&mut self.flex_grid).column_count
    }
    #[inline]
    pub fn set_column_count(&mut self, value: Option<u32>) {
        Arc::make_mut(&mut self.flex_grid).column_count = value;
    }

    #[inline]
    pub fn column_fill(&self) -> ColumnFill {
        self.flex_grid.column_fill
    }
    #[inline]
    pub fn column_fill_mut(&mut self) -> &mut ColumnFill {
        &mut Arc::make_mut(&mut self.flex_grid).column_fill
    }
    #[inline]
    pub fn set_column_fill(&mut self, value: ColumnFill) {
        Arc::make_mut(&mut self.flex_grid).column_fill = value;
    }

    #[inline]
    pub fn grid_template_columns(&self) -> &Option<String> {
        &self.flex_grid.grid_template_columns
    }
    #[inline]
    pub fn grid_template_columns_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.flex_grid).grid_template_columns
    }
    #[inline]
    pub fn set_grid_template_columns(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.flex_grid).grid_template_columns = value;
    }

    #[inline]
    pub fn grid_column(&self) -> &Option<String> {
        &self.flex_grid.grid_column
    }
    #[inline]
    pub fn grid_column_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.flex_grid).grid_column
    }
    #[inline]
    pub fn set_grid_column(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.flex_grid).grid_column = value;
    }

    #[inline]
    pub fn grid_ng(&self) -> &Option<Box<GridNg>> {
        &self.flex_grid.grid_ng
    }
    #[inline]
    pub fn grid_ng_slot_mut(&mut self) -> &mut Option<Box<GridNg>> {
        &mut Arc::make_mut(&mut self.flex_grid).grid_ng
    }
    #[inline]
    pub fn set_grid_ng(&mut self, value: Option<Box<GridNg>>) {
        Arc::make_mut(&mut self.flex_grid).grid_ng = value;
    }

    #[inline]
    pub fn contain(&self) -> Contain {
        self.rare.contain
    }
    #[inline]
    pub fn contain_mut(&mut self) -> &mut Contain {
        &mut Arc::make_mut(&mut self.rare).contain
    }
    #[inline]
    pub fn set_contain(&mut self, value: Contain) {
        Arc::make_mut(&mut self.rare).contain = value;
    }

    #[inline]
    pub fn will_change(&self) -> WillChange {
        self.rare.will_change
    }
    #[inline]
    pub fn will_change_mut(&mut self) -> &mut WillChange {
        &mut Arc::make_mut(&mut self.rare).will_change
    }
    #[inline]
    pub fn set_will_change(&mut self, value: WillChange) {
        Arc::make_mut(&mut self.rare).will_change = value;
    }

    #[inline]
    pub fn filter(&self) -> &Option<String> {
        &self.rare.filter
    }
    #[inline]
    pub fn filter_mut(&mut self) -> &mut Option<String> {
        &mut Arc::make_mut(&mut self.rare).filter
    }
    #[inline]
    pub fn set_filter(&mut self, value: Option<String>) {
        Arc::make_mut(&mut self.rare).filter = value;
    }

    #[inline]
    pub fn box_shadow(&self) -> Option<BoxShadow> {
        self.rare.box_shadow
    }
    #[inline]
    pub fn box_shadow_mut(&mut self) -> &mut Option<BoxShadow> {
        &mut Arc::make_mut(&mut self.rare).box_shadow
    }
    #[inline]
    pub fn set_box_shadow(&mut self, value: Option<BoxShadow>) {
        Arc::make_mut(&mut self.rare).box_shadow = value;
    }

    #[inline]
    pub fn box_shadows(&self) -> &Vec<BoxShadow> {
        &self.rare.box_shadows
    }
    #[inline]
    pub fn box_shadows_mut(&mut self) -> &mut Vec<BoxShadow> {
        &mut Arc::make_mut(&mut self.rare).box_shadows
    }
    #[inline]
    pub fn set_box_shadows(&mut self, value: Vec<BoxShadow>) {
        Arc::make_mut(&mut self.rare).box_shadows = value;
    }

    #[inline]
    pub fn backdrop_blur(&self) -> Option<f32> {
        self.rare.backdrop_blur
    }
    #[inline]
    pub fn backdrop_blur_mut(&mut self) -> &mut Option<f32> {
        &mut Arc::make_mut(&mut self.rare).backdrop_blur
    }
    #[inline]
    pub fn set_backdrop_blur(&mut self, value: Option<f32>) {
        Arc::make_mut(&mut self.rare).backdrop_blur = value;
    }

    #[inline]
    pub fn text_shadows(&self) -> &Vec<TextShadow> {
        &self.rare.text_shadows
    }
    #[inline]
    pub fn text_shadows_mut(&mut self) -> &mut Vec<TextShadow> {
        &mut Arc::make_mut(&mut self.rare).text_shadows
    }
    #[inline]
    pub fn set_text_shadows(&mut self, value: Vec<TextShadow>) {
        Arc::make_mut(&mut self.rare).text_shadows = value;
    }

    #[inline]
    pub fn transform(&self) -> Transform2D {
        self.rare.transform
    }
    #[inline]
    pub fn transform_mut(&mut self) -> &mut Transform2D {
        &mut Arc::make_mut(&mut self.rare).transform
    }
    #[inline]
    pub fn set_transform(&mut self, value: Transform2D) {
        Arc::make_mut(&mut self.rare).transform = value;
    }

    #[inline]
    pub fn transition(&self) -> &Option<Transition> {
        &self.rare.transition
    }
    #[inline]
    pub fn transition_mut(&mut self) -> &mut Option<Transition> {
        &mut Arc::make_mut(&mut self.rare).transition
    }
    #[inline]
    pub fn set_transition(&mut self, value: Option<Transition>) {
        Arc::make_mut(&mut self.rare).transition = value;
    }

    #[inline]
    pub fn animation(&self) -> &Option<Animation> {
        &self.rare.animation
    }
    #[inline]
    pub fn animation_mut(&mut self) -> &mut Option<Animation> {
        &mut Arc::make_mut(&mut self.rare).animation
    }
    #[inline]
    pub fn set_animation(&mut self, value: Option<Animation>) {
        Arc::make_mut(&mut self.rare).animation = value;
    }

    #[inline]
    pub fn pointer_events(&self) -> PointerEvents {
        self.rare.pointer_events
    }
    #[inline]
    pub fn pointer_events_mut(&mut self) -> &mut PointerEvents {
        &mut Arc::make_mut(&mut self.rare).pointer_events
    }
    #[inline]
    pub fn set_pointer_events(&mut self, value: PointerEvents) {
        Arc::make_mut(&mut self.rare).pointer_events = value;
    }

    #[inline]
    pub fn user_select(&self) -> UserSelect {
        self.rare.user_select
    }
    #[inline]
    pub fn user_select_mut(&mut self) -> &mut UserSelect {
        &mut Arc::make_mut(&mut self.rare).user_select
    }
    #[inline]
    pub fn set_user_select(&mut self, value: UserSelect) {
        Arc::make_mut(&mut self.rare).user_select = value;
    }

    #[inline]
    pub fn logical_overrides(&self) -> &Option<Box<LogicalOverrides>> {
        &self.rare.logical_overrides
    }
    #[inline]
    pub fn logical_overrides_mut(&mut self) -> &mut Option<Box<LogicalOverrides>> {
        &mut Arc::make_mut(&mut self.rare).logical_overrides
    }
    #[inline]
    pub fn set_logical_overrides(&mut self, value: Option<Box<LogicalOverrides>>) {
        Arc::make_mut(&mut self.rare).logical_overrides = value;
    }

    #[inline]
    pub fn border_spacing_x(&self) -> f32 {
        self.rare.border_spacing_x
    }
    #[inline]
    pub fn border_spacing_x_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.rare).border_spacing_x
    }
    #[inline]
    pub fn set_border_spacing_x(&mut self, value: f32) {
        Arc::make_mut(&mut self.rare).border_spacing_x = value;
    }

    #[inline]
    pub fn border_spacing_y(&self) -> f32 {
        self.rare.border_spacing_y
    }
    #[inline]
    pub fn border_spacing_y_mut(&mut self) -> &mut f32 {
        &mut Arc::make_mut(&mut self.rare).border_spacing_y
    }
    #[inline]
    pub fn set_border_spacing_y(&mut self, value: f32) {
        Arc::make_mut(&mut self.rare).border_spacing_y = value;
    }

    #[inline]
    pub fn border_collapse(&self) -> bool {
        self.rare.border_collapse
    }
    #[inline]
    pub fn border_collapse_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.rare).border_collapse
    }
    #[inline]
    pub fn set_border_collapse(&mut self, value: bool) {
        Arc::make_mut(&mut self.rare).border_collapse = value;
    }

    #[inline]
    pub fn table_layout_fixed(&self) -> bool {
        self.rare.table_layout_fixed
    }
    #[inline]
    pub fn table_layout_fixed_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.rare).table_layout_fixed
    }
    #[inline]
    pub fn set_table_layout_fixed(&mut self, value: bool) {
        Arc::make_mut(&mut self.rare).table_layout_fixed = value;
    }

    #[inline]
    pub fn empty_cells_hide(&self) -> bool {
        self.rare.empty_cells_hide
    }
    #[inline]
    pub fn empty_cells_hide_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.rare).empty_cells_hide
    }
    #[inline]
    pub fn set_empty_cells_hide(&mut self, value: bool) {
        Arc::make_mut(&mut self.rare).empty_cells_hide = value;
    }

    #[inline]
    pub fn caption_side_bottom(&self) -> bool {
        self.rare.caption_side_bottom
    }
    #[inline]
    pub fn caption_side_bottom_mut(&mut self) -> &mut bool {
        &mut Arc::make_mut(&mut self.rare).caption_side_bottom
    }
    #[inline]
    pub fn set_caption_side_bottom(&mut self, value: bool) {
        Arc::make_mut(&mut self.rare).caption_side_bottom = value;
    }

    #[inline]
    pub fn inherited(&self) -> &StyleInherited {
        &self.inherited
    }
    #[inline]
    pub fn inherited_mut(&mut self) -> &mut StyleInherited {
        Arc::make_mut(&mut self.inherited)
    }

    #[inline]
    pub fn box_data(&self) -> &StyleBox {
        &self.box_data
    }
    #[inline]
    pub fn box_data_mut(&mut self) -> &mut StyleBox {
        Arc::make_mut(&mut self.box_data)
    }

    #[inline]
    pub fn surround(&self) -> &StyleSurround {
        &self.surround
    }
    #[inline]
    pub fn surround_mut(&mut self) -> &mut StyleSurround {
        Arc::make_mut(&mut self.surround)
    }

    #[inline]
    pub fn flex_grid(&self) -> &StyleFlexGrid {
        &self.flex_grid
    }
    #[inline]
    pub fn flex_grid_mut(&mut self) -> &mut StyleFlexGrid {
        Arc::make_mut(&mut self.flex_grid)
    }

    #[inline]
    pub fn rare(&self) -> &StyleRare {
        &self.rare
    }
    #[inline]
    pub fn rare_mut(&mut self) -> &mut StyleRare {
        Arc::make_mut(&mut self.rare)
    }

    /// Re-share subgroups whose contents match the interned default or `parent`.
    pub fn share_equivalent_groups(&mut self, parent: Option<&Style>) {
        intern_group(
            &mut self.inherited,
            parent.map(|style| &style.inherited),
            default_inherited(),
        );
        intern_group(
            &mut self.box_data,
            parent.map(|style| &style.box_data),
            default_box(),
        );
        intern_group(
            &mut self.surround,
            parent.map(|style| &style.surround),
            default_surround(),
        );
        intern_group(
            &mut self.flex_grid,
            parent.map(|style| &style.flex_grid),
            default_flex_grid(),
        );
        intern_group(
            &mut self.rare,
            parent.map(|style| &style.rare),
            default_rare(),
        );
    }
}

impl Style {
    /// Equality that ignores `display`.
    pub fn eq_except_display(&self, other: &Self) -> bool {
        if std::ptr::eq(self, other) {
            return true;
        }
        if self.display == other.display {
            return self == other;
        }
        if self.position != other.position {
            return false;
        }
        if self.float != other.float {
            return false;
        }
        if self.clear != other.clear {
            return false;
        }
        if self.width != other.width {
            return false;
        }
        if self.height != other.height {
            return false;
        }
        if self.padding != other.padding {
            return false;
        }
        if self.margin != other.margin {
            return false;
        }
        if self.background != other.background {
            return false;
        }
        if self.color != other.color {
            return false;
        }
        if self.font_size != other.font_size {
            return false;
        }
        if self.font_weight != other.font_weight {
            return false;
        }
        if self.font_family != other.font_family {
            return false;
        }
        if self.font_style != other.font_style {
            return false;
        }
        if self.font_kerning != other.font_kerning {
            return false;
        }
        if self.font_feature_kern != other.font_feature_kern {
            return false;
        }
        if self.line_height != other.line_height {
            return false;
        }
        if self.opacity != other.opacity {
            return false;
        }
        if !(Arc::ptr_eq(&self.inherited, &other.inherited) || self.inherited == other.inherited) {
            return false;
        }
        if !(Arc::ptr_eq(&self.box_data, &other.box_data) || self.box_data == other.box_data) {
            return false;
        }
        if !(Arc::ptr_eq(&self.surround, &other.surround) || self.surround == other.surround) {
            return false;
        }
        if !(Arc::ptr_eq(&self.flex_grid, &other.flex_grid) || self.flex_grid == other.flex_grid) {
            return false;
        }
        if !(Arc::ptr_eq(&self.rare, &other.rare) || self.rare == other.rare) {
            return false;
        }
        true
    }
}

const fn default_overflow_anchor() -> bool {
    true
}

const fn default_font_kerning() -> bool {
    true
}

const fn default_text_indent() -> Dimension {
    Dimension::Px(0.0)
}

impl Style {
    pub fn has_box_shadow(&self) -> bool {
        self.box_shadow().is_some() || !self.box_shadows().is_empty()
    }

    /// First declared shadow, then the rest. Painters that need CSS order
    /// (first on top) reverse this after splitting inset from outer.
    pub fn box_shadow_layers(&self) -> impl Iterator<Item = &BoxShadow> {
        self.rare
            .box_shadow
            .iter()
            .chain(self.rare.box_shadows.iter())
    }

    /// Whether `resolve_used_border_widths` would change anything, so a
    /// shared style is copied only when a used width actually differs.
    pub fn needs_used_border_widths(&self) -> bool {
        let hidden =
            |style: &Option<_>| style.is_some_and(|style: BorderLineStyle| !style.is_visible());
        self.border_styles()
            .iter()
            .zip([
                self.border_top_width(),
                self.border_right_width(),
                self.border_bottom_width(),
                self.border_left_width(),
            ])
            .any(|(line_style, width)| {
                hidden(line_style) && width.map(f32::to_bits) != Some(0f32.to_bits())
            })
            || (self.border_width().to_bits() != 0f32.to_bits()
                && self.border_styles().iter().all(hidden))
    }

    /// Resolve only an owned layout/paint snapshot. The source computed style
    /// must retain its lengths so explicit inheritance can copy them.
    pub fn resolve_used_border_widths(&mut self) {
        let styles = self.border_styles();
        let hide = |index: usize| styles[index].is_some_and(|style| !style.is_visible());
        if hide(0) {
            self.set_border_top_width(Some(0.0));
        }
        if hide(1) {
            self.set_border_right_width(Some(0.0));
        }
        if hide(2) {
            self.set_border_bottom_width(Some(0.0));
        }
        if hide(3) {
            self.set_border_left_width(Some(0.0));
        }
        if styles
            .iter()
            .all(|style| style.is_some_and(|style| !style.is_visible()))
        {
            self.set_border_width(0.0);
        }
    }

    /// The NG grid cascade, created on the first write.
    pub fn grid_ng_mut(&mut self) -> &mut GridNg {
        self.grid_ng_slot_mut()
            .get_or_insert_with(|| Box::new(GridNg::default()))
    }

    fn ng(&self) -> Option<&GridNg> {
        self.grid_ng().as_deref()
    }

    pub fn grid_rows(&self) -> Option<&str> {
        self.ng()
            .and_then(|grid| grid.grid_template_rows.as_deref())
    }

    pub fn grid_flow(&self) -> Option<&str> {
        self.ng().and_then(|grid| grid.grid_auto_flow.as_deref())
    }

    pub fn grid_auto_row_spec(&self) -> Option<&str> {
        self.ng().and_then(|grid| grid.grid_auto_rows.as_deref())
    }

    pub fn grid_auto_column_spec(&self) -> Option<&str> {
        self.ng().and_then(|grid| grid.grid_auto_columns.as_deref())
    }

    pub fn grid_areas(&self) -> Option<&str> {
        self.ng()
            .and_then(|grid| grid.grid_template_areas.as_deref())
    }

    pub fn grid_columns_cascaded(&self) -> bool {
        self.ng().is_some_and(|grid| grid.grid_columns_cascaded)
    }

    pub fn grid_columns_used(&self) -> Option<&str> {
        self.ng().and_then(|grid| grid.grid_columns_used.as_deref())
    }

    pub fn grid_placement_cascaded(&self) -> bool {
        self.ng().is_some_and(|grid| grid.grid_placement_cascaded)
    }

    pub fn grid_row_used(&self) -> Option<&str> {
        self.ng().and_then(|grid| grid.grid_row_used.as_deref())
    }

    pub fn grid_column_used(&self) -> Option<&str> {
        self.ng().and_then(|grid| grid.grid_column_used.as_deref())
    }

    pub fn grid_row_spec(&self) -> Option<&str> {
        self.ng().and_then(|grid| grid.grid_row.as_deref())
    }

    /// Resolve `text-indent` against the containing block and viewport.
    pub fn resolved_text_indent(
        &self,
        containing_width: f32,
        viewport_width: f32,
        viewport_height: f32,
    ) -> f32 {
        match self.text_indent() {
            Dimension::Px(value) => value,
            Dimension::Percent(value) => containing_width * value / 100.0,
            Dimension::Rem(value) => value * 16.0,
            Dimension::Em(value) => value * self.font_size,
            Dimension::Ch(value) => value * self.ch_advance(),
            Dimension::Vw(value) => viewport_width * value / 100.0,
            Dimension::Vh(value) => viewport_height * value / 100.0,
            Dimension::Lh(value) => value * self.used_line_height_px(),
            Dimension::Calc(calc) => calc.resolve(
                containing_width,
                self.font_size,
                viewport_width,
                viewport_height,
            ),
            Dimension::Auto => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Display {
    Block,
    FlowRoot,
    #[default]
    Flex,
    Grid,
    Inline,
    InlineBlock,
    InlineFlex,
    Table,
    InlineTable,
    TableRowGroup,
    TableHeaderGroup,
    TableFooterGroup,
    TableRow,
    TableColumnGroup,
    TableColumn,
    TableCell,
    TableCaption,
    ListItem,
    Contents,
    None,
}

impl Display {
    /// CSS 2.1 overflow applies to block containers, not inline boxes or
    /// non-cell internal table boxes.
    pub fn establishes_overflow_clip(self) -> bool {
        !matches!(
            self,
            Self::Inline
                | Self::TableRow
                | Self::TableRowGroup
                | Self::TableHeaderGroup
                | Self::TableFooterGroup
                | Self::TableColumn
                | Self::TableColumnGroup
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Float {
    #[default]
    None,
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Clear {
    #[default]
    None,
    Left,
    Right,
    Both,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Overflow {
    #[default]
    Visible,
    Hidden,
    Scroll,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum BoxSizing {
    #[default]
    ContentBox,
    BorderBox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OverscrollBehavior {
    #[default]
    Auto,
    Contain,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ScrollInitialTarget {
    #[default]
    None,
    Nearest,
}

/// CSS Overflow 5 `scroll-marker-group`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScrollMarkerGroup {
    #[default]
    None,
    Before,
    After,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum FlexDirection {
    Row,
    #[default]
    Column,
    RowReverse,
    ColumnReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum JustifyContent {
    #[default]
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum AlignItems {
    FlexStart,
    FlexEnd,
    Center,
    #[default]
    Stretch,
    Baseline,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum FlexWrap {
    #[default]
    NoWrap,
    Wrap,
    WrapReverse,
}

///
/// Every term is linear, so `+`, `-`, `* <number>` and `/ <number>` fold the
/// expression into five coefficients at parse time and resolution needs only
/// the containing block, font size and viewport.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct CalcLength {
    pub px: f32,
    /// Percentage points (`50` means `50%`).
    pub percent: f32,
    pub em: f32,
    pub vw: f32,
    pub vh: f32,
}

impl CalcLength {
    pub fn is_absolute(&self) -> bool {
        self.percent == 0.0
    }

    pub fn add(self, other: Self) -> Self {
        Self {
            px: self.px + other.px,
            percent: self.percent + other.percent,
            em: self.em + other.em,
            vw: self.vw + other.vw,
            vh: self.vh + other.vh,
        }
    }

    pub fn scale(self, factor: f32) -> Self {
        Self {
            px: self.px * factor,
            percent: self.percent * factor,
            em: self.em * factor,
            vw: self.vw * factor,
            vh: self.vh * factor,
        }
    }

    /// Resolve against a percentage basis, font size and viewport.
    pub fn resolve(&self, basis: f32, font_size: f32, viewport_w: f32, viewport_h: f32) -> f32 {
        self.px
            + basis * self.percent / 100.0
            + font_size * self.em
            + viewport_w * self.vw / 100.0
            + viewport_h * self.vh / 100.0
    }
}

/// Interned handle to a [`CalcLength`].
///
/// `Dimension` appears many times in every `Style` and the layout code recurses
/// deeply, so `Dimension` must stay 8 bytes. Five `f32` coefficients would
/// double it, hence calc values are interned once and referenced by index.
/// The handle dereferences to the `CalcLength` and serializes as its value.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct CalcId(u32);

struct CalcTable {
    values: Vec<&'static CalcLength>,
    index: std::collections::HashMap<[u32; 5], u32>,
}

fn calc_table() -> &'static std::sync::RwLock<CalcTable> {
    static TABLE: std::sync::OnceLock<std::sync::RwLock<CalcTable>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        std::sync::RwLock::new(CalcTable {
            values: Vec::new(),
            index: std::collections::HashMap::new(),
        })
    })
}

impl CalcId {
    pub fn new(length: CalcLength) -> Self {
        let key = [
            length.px.to_bits(),
            length.percent.to_bits(),
            length.em.to_bits(),
            length.vw.to_bits(),
            length.vh.to_bits(),
        ];
        if let Some(id) = calc_table().read().unwrap().index.get(&key) {
            return Self(*id);
        }
        let mut table = calc_table().write().unwrap();
        if let Some(id) = table.index.get(&key) {
            return Self(*id);
        }
        let id = table.values.len() as u32;
        table.values.push(Box::leak(Box::new(length)));
        table.index.insert(key, id);
        Self(id)
    }

    pub fn get(self) -> CalcLength {
        *self
    }
}

impl std::ops::Deref for CalcId {
    type Target = CalcLength;

    fn deref(&self) -> &CalcLength {
        calc_table().read().unwrap().values[self.0 as usize]
    }
}

impl std::fmt::Debug for CalcId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("CalcId").field(&**self).finish()
    }
}

impl Serialize for CalcId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for CalcId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        CalcLength::deserialize(deserializer).map(Self::new)
    }
}

impl Dimension {
    /// A `calc()` dimension with the given linear terms.
    pub fn calc(length: CalcLength) -> Self {
        Dimension::Calc(CalcId::new(length))
    }

    /// A mixed `calc()` of a percentage and a px length (`calc(10% + 5px)`).
    pub fn calc_percent_px(percent: f32, px: f32) -> Self {
        Self::calc(CalcLength {
            percent,
            px,
            ..CalcLength::default()
        })
    }

    /// The value refers to its percentage basis: a percentage, or a
    /// `calc()` with a percentage term.
    pub fn has_percentage(&self) -> bool {
        match self {
            Dimension::Percent(_) => true,
            Dimension::Calc(calc) => calc.percent != 0.0,
            _ => false,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub enum Dimension {
    #[default]
    Auto,
    Px(f32),
    Percent(f32),
    Rem(f32),
    Em(f32),
    Ch(f32),
    Vw(f32),
    Vh(f32),
    /// Used line-height of the element (`lh`, CSS Values 4).
    Lh(f32),
    /// `calc()` of a percentage and a px length: `percent`% of the basis
    /// plus `px`. Only LayoutNG resolves it; legacy layout treats it as
    /// `auto`, as it did when the declaration was dropped.
    Calc(CalcId),
}

/// CSS length for padding/margin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Spacing {
    Px(f32),
    Percent(f32),
    Rem(f32),
    Em(f32),
    Ch(f32),
    Vw(f32),
    Vh(f32),
    Auto,
    SafeAreaInset(SafeAreaEdge),
    /// `max(Npx, env(safe-area-inset-*))` — CSS safe-area fallback semantics.
    Maximum {
        px: f32,
        safe_area: SafeAreaEdge,
    },
    /// `calc(P% + Xpx)`, a margin that mixes a percentage and a length.
    /// Only LayoutNG resolves it; legacy layout reads it as zero.
    Calc {
        percent: f32,
        px: f32,
    },
    /// `calc(P% + Xpx)` on a padding side: the same sum, floored at zero
    /// (padding cannot be negative). Only LayoutNG resolves it; legacy
    /// layout reads it as zero, as it did when the declaration was dropped.
    PaddingCalc {
        percent: f32,
        px: f32,
    },
    /// `env(keyboard-inset-height)` — virtual keyboard occlusion (logical px).
    KeyboardInsetHeight,
    /// `calc(Npx + env(...))` — one optional `safe-area` and/or `keyboard-inset` term.
    Composite {
        px: f32,
        #[serde(default)]
        safe_area: Option<SafeAreaEdge>,
        #[serde(default)]
        keyboard_inset: bool,
    },
}

impl Spacing {
    pub fn resolve(&self, insets: &SafeAreaInsets) -> f32 {
        self.resolve_env(insets, crate::keyboard_inset::bottom())
    }

    pub fn resolve_env(&self, insets: &SafeAreaInsets, keyboard_bottom: f32) -> f32 {
        match self {
            Spacing::Px(v) => *v,
            Spacing::Percent(_)
            | Spacing::Calc { .. }
            | Spacing::PaddingCalc { .. }
            | Spacing::Auto => 0.0,
            Spacing::Rem(v) => *v * 16.0,
            Spacing::Em(v) => *v * 16.0,
            Spacing::Ch(v) => *v * 8.0,
            Spacing::Vw(_) | Spacing::Vh(_) => 0.0,
            Spacing::SafeAreaInset(edge) => insets.value(*edge),
            Spacing::Maximum { px, safe_area } => px.max(insets.value(*safe_area)),
            Spacing::KeyboardInsetHeight => keyboard_bottom,
            Spacing::Composite {
                px,
                safe_area,
                keyboard_inset,
            } => {
                *px + safe_area.map(|e| insets.value(e)).unwrap_or(0.0)
                    + if *keyboard_inset {
                        keyboard_bottom
                    } else {
                        0.0
                    }
            }
        }
    }
}

impl From<f32> for Spacing {
    fn from(v: f32) -> Self {
        Spacing::Px(v)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EdgeLengths {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Edges {
    pub top: Spacing,
    pub right: Spacing,
    pub bottom: Spacing,
    pub left: Spacing,
}

/// Quantize a resolved margin/padding length at the used box-value boundary.
/// Computed CSS lengths and glyph/letter-spacing advances stay unmodified.
pub fn used_box_spacing(value: f32) -> f32 {
    if value.is_finite() {
        (value * 64.0).trunc() / 64.0
    } else {
        value
    }
}

impl Edges {
    pub const ZERO: Self = Self {
        top: Spacing::Px(0.0),
        right: Spacing::Px(0.0),
        bottom: Spacing::Px(0.0),
        left: Spacing::Px(0.0),
    };

    pub const fn all(v: f32) -> Self {
        Self {
            top: Spacing::Px(v),
            right: Spacing::Px(v),
            bottom: Spacing::Px(v),
            left: Spacing::Px(v),
        }
    }

    pub const fn xy(x: f32, y: f32) -> Self {
        Self {
            top: Spacing::Px(y),
            right: Spacing::Px(x),
            bottom: Spacing::Px(y),
            left: Spacing::Px(x),
        }
    }

    pub fn resolve_lengths(&self, insets: &SafeAreaInsets) -> EdgeLengths {
        EdgeLengths {
            top: self.top.resolve(insets),
            right: self.right.resolve(insets),
            bottom: self.bottom.resolve(insets),
            left: self.left.resolve(insets),
        }
    }

    /// Every side a plain px length: no safe-area or keyboard inset can
    /// apply, so layout's per-item edge reads skip those lookups.
    fn px_lengths(&self) -> Option<EdgeLengths> {
        match (self.top, self.right, self.bottom, self.left) {
            (Spacing::Px(top), Spacing::Px(right), Spacing::Px(bottom), Spacing::Px(left)) => {
                Some(EdgeLengths {
                    top: used_box_spacing(top),
                    right: used_box_spacing(right),
                    bottom: used_box_spacing(bottom),
                    left: used_box_spacing(left),
                })
            }
            _ => None,
        }
    }

    fn resolve_lengths_with_style(&self, insets: &SafeAreaInsets, style: &Style) -> EdgeLengths {
        let resolve = |value: Spacing| {
            used_box_spacing(match value {
                Spacing::Px(value) => value,
                Spacing::Em(value) => value * style.font_size,
                Spacing::Ch(value) => value * style.ch_advance(),
                // A calc() with a zero percentage does not depend on the
                // percentage basis (inline-intrinsic-size-calc).
                Spacing::Calc { percent, px } if percent == 0.0 => px,
                Spacing::PaddingCalc { percent, px } if percent == 0.0 => px.max(0.0),
                other => other.resolve(insets),
            })
        };
        EdgeLengths {
            top: resolve(self.top),
            right: resolve(self.right),
            bottom: resolve(self.bottom),
            left: resolve(self.left),
        }
    }
}

impl Style {
    /// Resolve against the current font, never cached pixels from an ancestor.
    pub fn ch_advance(&self) -> f32 {
        CH_ADVANCE_PROVIDER
            .with(|slot| slot.get())
            .and_then(|provider| provider(self))
            .filter(|advance| advance.is_finite() && *advance >= 0.0)
            .unwrap_or(self.font_size * 0.5)
    }

    /// CSS corner radii in top-left, top-right, bottom-right, bottom-left order.
    pub fn border_corner_radii(&self) -> [f32; 4] {
        [
            self.border_top_left_radius()
                .unwrap_or(self.border_radius()),
            self.border_top_right_radius()
                .unwrap_or(self.border_radius()),
            self.border_bottom_right_radius()
                .unwrap_or(self.border_radius()),
            self.border_bottom_left_radius()
                .unwrap_or(self.border_radius()),
        ]
    }

    /// Used line-height in px (`lh`). `line-height: normal` is the
    /// computed ratio times `font-size`; a specified length uses that px.
    pub fn used_line_height_px(&self) -> f32 {
        if self.line_height_is_normal() {
            return self.font_size * self.line_height;
        }
        if let Some(length) = self.line_height_computed_px() {
            return (length * 64.0).round() / 64.0;
        }
        let font_size = (self.font_size * 64.0).round() / 64.0;
        let units = font_size * self.line_height * 64.0;
        if !units.is_finite() {
            return self.font_size * self.line_height;
        }
        let nearest = units.round();
        let units = if (units - nearest).abs() <= f32::EPSILON * units.abs() {
            nearest
        } else {
            units
        };
        units.trunc() / 64.0
    }

    pub fn padding_lengths(&self) -> EdgeLengths {
        self.padding.px_lengths().unwrap_or_else(|| {
            self.padding
                .resolve_lengths_with_style(&crate::safe_area::current(), self)
        })
    }

    /// `padding_lengths().left` without resolving the other three edges.
    pub fn padding_left_length(&self) -> f32 {
        match self.padding.left {
            Spacing::Px(left) => used_box_spacing(left),
            _ => self.padding_lengths().left,
        }
    }

    pub fn margin_lengths(&self) -> EdgeLengths {
        self.margin.px_lengths().unwrap_or_else(|| {
            self.margin
                .resolve_lengths_with_style(&crate::safe_area::current(), self)
        })
    }

    pub fn resolved_overflow_x(&self) -> Overflow {
        self.table_overflow(self.overflow_x().unwrap_or(self.overflow()))
    }

    pub fn resolved_overflow_y(&self) -> Overflow {
        self.table_overflow(self.overflow_y().unwrap_or(self.overflow()))
    }

    fn table_overflow(&self, overflow: Overflow) -> Overflow {
        if matches!(self.display, Display::Table | Display::InlineTable)
            && matches!(overflow, Overflow::Auto | Overflow::Scroll)
        {
            Overflow::Visible
        } else {
            overflow
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CustomProperties, Display, Edges, Overflow, Spacing, Style};

    #[test]
    fn needs_used_border_widths_matches_resolve() {
        use super::BorderLineStyle as L;
        let lines = [None, Some(L::None), Some(L::Hidden), Some(L::Solid)];
        let widths = [None, Some(0.0), Some(-0.0), Some(3.0)];
        for (case, &line) in lines.iter().enumerate() {
            for &width in &widths {
                for all in [false, true] {
                    for border_width in [0.0, -0.0, 2.0] {
                        let mut style = Style::default();
                        style.set_border_width(border_width);
                        style.set_border_styles(if all {
                            [line; 4]
                        } else {
                            [line, None, None, None]
                        });
                        style.set_border_top_width(width);
                        let needs = style.needs_used_border_widths();
                        let mut resolved = style.clone();
                        resolved.resolve_used_border_widths();
                        let changed = resolved.border_width().to_bits()
                            != style.border_width().to_bits()
                            || resolved.border_top_width().map(f32::to_bits)
                                != style.border_top_width().map(f32::to_bits)
                            || resolved != style;
                        assert_eq!(needs, changed, "case {case} {width:?} {all} {border_width}");
                    }
                }
            }
        }
    }

    #[test]
    fn filtered_lookups_match_the_map() {
        let mut props = CustomProperties::new();
        let keys: Vec<String> = (0..64).map(|i| format!("--k{i}")).collect();
        for (i, key) in keys.iter().enumerate() {
            if i % 3 == 0 {
                props.insert(key.clone(), i.to_string());
            }
        }
        props.remove("--k3");
        for key in keys
            .iter()
            .map(String::as_str)
            .chain(["--w3cos-internal-x", ""])
        {
            let unfiltered = props.iter().find(|(k, _)| *k == key).map(|(_, v)| v);
            assert_eq!(props.contains_key(key), unfiltered.is_some(), "{key}");
            assert_eq!(props.get(key), unfiltered, "{key}");
        }
    }

    #[test]
    fn style_stays_compact_after_arc_subgroups() {
        // aot-port's Arc subgroup layout (plus the interned `Calc` handle)
        // measures 208 bytes; main's own layout is 216.
        assert_eq!(std::mem::size_of::<Style>(), 208);
    }

    #[test]
    fn memo_flags_follow_every_mutation() {
        let has_url = |props: &CustomProperties| {
            props.memo_flag(1, |map| map.values().any(|value| value.contains("url(")))
        };
        let mut props = CustomProperties::new();
        assert!(!has_url(&props));
        props.insert("--bg".into(), "url(a.png)".into());
        assert!(has_url(&props));
        // A shared map keeps its answer; the unshared copy recomputes it.
        let shared = props.clone();
        props.remove("--bg");
        assert!(has_url(&shared));
        assert!(!has_url(&props));
        props.insert("--through-insert".into(), "url(b)".into());
        assert!(has_url(&props));
        props.retain(|_, value| !value.contains("url("));
        assert!(!has_url(&props));
        // Slots are independent.
        props.insert("--x".into(), "1".into());
        assert!(props.memo_flag(0, |map| map.contains_key("--x")));
        assert!(!has_url(&props));
    }

    #[test]
    fn custom_property_filter_follows_every_mutation() {
        let mut props = CustomProperties::new();
        assert!(!props.may_contain("--a"));
        props.insert("--w3cos-internal-stretch".into(), "1".into());
        assert!(props.may_contain("--w3cos-internal-stretch"));
        // A shared map keeps its filter; the unshared copy recomputes it.
        let shared = props.clone();
        props.remove("--w3cos-internal-stretch");
        assert!(shared.may_contain("--w3cos-internal-stretch"));
        assert!(props.get("--w3cos-internal-stretch").is_none());
        props.insert("--b".into(), "2".into());
        assert!(props.may_contain("--b"));
        props.insert("--through-insert".into(), "3".into());
        assert!(props.may_contain("--through-insert"));
        props.retain(|key, _| key != "--b");
        // Every present key always passes the filter.
        for key in ["--through-insert", "--w3cos-internal-stretch"] {
            assert_eq!(
                props.get(key).is_some(),
                props.get(key).is_some() && props.may_contain(key)
            );
        }
        assert!(props.may_contain("--through-insert"));
        // A write onto a shared large map is an overlay; its filter covers
        // the base and the overlay's own entries, and the base keeps its own.
        let theme: CustomProperties = (0..200)
            .map(|i| (format!("--theme-{i}"), i.to_string()))
            .collect();
        assert!(theme.may_contain("--theme-7") && !theme.contains_key("--marker"));
        let mut stamped = theme.clone();
        stamped.insert("--marker".into(), "1".into());
        assert!(stamped.contains_key("--marker") && stamped.contains_key("--theme-199"));
        assert!(!theme.contains_key("--marker"));
        stamped.remove("--theme-7");
        assert!(stamped.get("--theme-7").is_none() && theme.get("--theme-7") == Some("7"));
    }

    #[test]
    fn absolute_length_conversion_rounds_only_the_final_pixel_value() {
        for (unit, scale) in [
            ("pt", 96.0_f64 / 72.0),
            ("cm", 96.0 / 2.54),
            ("mm", 96.0 / 25.4),
            ("q", 96.0 / 101.6),
            ("in", 96.0),
            ("pc", 16.0),
            ("px", 1.0),
        ] {
            for number in ["10", "1.1", "-1.2345678901", "0.000017", "123.456789"] {
                let expected = (number.parse::<f64>().unwrap() * scale) as f32;
                let actual = super::parse_absolute_length_px(&format!("{number}{unit}")).unwrap();
                assert_eq!(actual.to_bits(), expected.to_bits(), "{number}{unit}");
            }
        }
        assert_eq!(super::parse_absolute_length_px(" 12 "), Some(12.0));
        assert_eq!(super::parse_absolute_length_px("invalid"), None);
    }

    #[test]
    fn grouped_style_is_smaller_than_the_flat_layout() {
        assert!(std::mem::size_of::<Style>() < 256);
        assert!(std::mem::size_of::<Style>() < 1152);
        let left = Style::default();
        let mut right = left.clone();
        assert!(std::sync::Arc::ptr_eq(&left.rare, &right.rare));
        right.set_box_shadow(Some(crate::style::BoxShadow::new(
            0.0,
            1.0,
            2.0,
            0.0,
            crate::Color::BLACK,
        )));
        assert!(!std::sync::Arc::ptr_eq(&left.rare, &right.rare));
        right.share_equivalent_groups(Some(&left));
        assert_ne!(left, right);
    }

    #[test]
    fn table_auto_and_scroll_overflow_are_visible() {
        for display in [Display::Table, Display::InlineTable] {
            for overflow in [Overflow::Auto, Overflow::Scroll] {
                let style = {
                    let mut style = Style::default();
                    style.display = display;
                    style.set_overflow(overflow);
                    style
                };
                assert_eq!(style.resolved_overflow_x(), Overflow::Visible);
                assert_eq!(style.resolved_overflow_y(), Overflow::Visible);
            }
        }
        let block = {
            let mut style = Style::default();
            style.display = Display::Block;
            style.set_overflow(Overflow::Auto);
            style
        };
        assert_eq!(block.resolved_overflow_x(), Overflow::Auto);
    }

    #[test]
    fn normal_line_height_is_not_compatible_with_the_same_numeric_ratio() {
        let numeric = Style::default();
        let normal = {
            let mut style = numeric.clone();
            style.set_line_height_is_normal(true);
            style
        };
        assert!(!numeric.eq_except_display(&normal));
        assert_ne!(numeric, normal);
    }

    #[test]
    fn style_edge_lengths_resolve_em_against_local_font_size() {
        let style = Style {
            font_size: 28.0,
            padding: Edges {
                top: Spacing::Em(1.0),
                right: Spacing::Em(0.5),
                bottom: Spacing::Em(2.0),
                left: Spacing::Px(3.0),
            },
            margin: Edges {
                top: Spacing::Em(1.0),
                right: Spacing::Px(0.0),
                bottom: Spacing::Px(0.0),
                left: Spacing::Em(0.5),
            },
            ..Style::default()
        };

        let padding = style.padding_lengths();
        assert_eq!(padding.top, 28.0);
        assert_eq!(padding.right, 14.0);
        assert_eq!(padding.bottom, 56.0);
        assert_eq!(padding.left, 3.0);

        let margin = style.margin_lengths();
        assert_eq!(margin.top, 28.0);
        assert_eq!(margin.left, 14.0);
    }
}

impl Default for Edges {
    fn default() -> Self {
        Self::ZERO
    }
}

// --- CSS Containment ---

/// CSS `contain` property — creates layout isolation boundaries.
/// Enables incremental layout: changes inside a contained subtree
/// cannot affect layout outside it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Contain {
    #[default]
    None,
    /// Layout isolation: child layout cannot affect parent.
    Layout,
    /// Size isolation: element has intrinsic size, children don't affect it.
    Size,
    /// Both layout and paint containment.
    Content,
    /// Layout + size + paint + style containment (strongest).
    Strict,
}

/// CSS `will-change` — hints the UA to promote a compositor layer early.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct WillChange {
    pub transform: bool,
    pub opacity: bool,
    pub filter: bool,
    pub scroll_position: bool,
}

impl WillChange {
    pub fn from_css(value: &str) -> Self {
        let v = value.trim().to_lowercase();
        if v.is_empty() || v == "auto" {
            return Self::default();
        }
        let mut wc = Self::default();
        for part in v.split(',') {
            match part.trim() {
                "transform" => wc.transform = true,
                "opacity" => wc.opacity = true,
                "filter" => wc.filter = true,
                "scroll-position" => wc.scroll_position = true,
                _ => {}
            }
        }
        wc
    }

    pub fn promotes_layer(&self) -> bool {
        self.transform || self.opacity || self.filter
    }
}

impl Contain {
    pub fn from_css(value: &str) -> Self {
        let v = value.trim().to_lowercase();
        if v.contains("strict") {
            Self::Strict
        } else if v.contains("content") {
            Self::Content
        } else if v.contains("layout") && v.contains("size") {
            Self::Strict
        } else if v.contains("layout") {
            Self::Layout
        } else if v.contains("size") {
            Self::Size
        } else if v.contains("paint") {
            Self::Content
        } else {
            Self::None
        }
    }

    pub fn has_paint_containment(&self) -> bool {
        matches!(self, Self::Content | Self::Strict)
    }
}

// --- CSS Text (#31) ---

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum TextAlign {
    #[default]
    Start,
    End,
    Left,
    Center,
    Right,
    Justify,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum WhiteSpace {
    #[default]
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum TextDecoration {
    #[default]
    None,
    Underline,
    LineThrough,
    Overline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TextTransform {
    #[default]
    None,
    Capitalize,
    Uppercase,
    Lowercase,
}

pub fn transformed_text<'a>(
    text: &'a str,
    transform: TextTransform,
    language: Option<&str>,
    continues_word: bool,
) -> std::borrow::Cow<'a, str> {
    let turkic = language.is_some_and(|language| {
        language == "tr"
            || language.starts_with("tr-")
            || language == "az"
            || language.starts_with("az-")
    });
    match transform {
        TextTransform::None => std::borrow::Cow::Borrowed(text),
        TextTransform::Uppercase => {
            let mut output = String::with_capacity(text.len());
            for character in text.chars() {
                if turkic && character == 'i' {
                    output.push('\u{0130}');
                } else if turkic && character == '\u{0131}' {
                    output.push('I');
                } else {
                    push_css_uppercase(&mut output, character);
                }
            }
            std::borrow::Cow::Owned(output)
        }
        TextTransform::Lowercase => {
            let mut output = String::with_capacity(text.len());
            for character in text.chars() {
                if turkic && character == 'I' {
                    output.push('\u{0131}');
                } else if turkic && character == '\u{0130}' {
                    output.push('i');
                } else {
                    output.extend(character.to_lowercase());
                }
            }
            std::borrow::Cow::Owned(output)
        }
        TextTransform::Capitalize => {
            let mut output = String::with_capacity(text.len());
            let mut at_word_start = !continues_word;
            for character in text.chars() {
                if character.is_alphanumeric() {
                    if at_word_start {
                        push_css_titlecase(&mut output, character);
                    } else {
                        output.push(character);
                    }
                    at_word_start = false;
                } else {
                    output.push(character);
                    at_word_start = true;
                }
            }
            std::borrow::Cow::Owned(output)
        }
    }
}

fn push_css_uppercase(output: &mut String, character: char) {
    let codepoint = character as u32;
    if (0x10d0..=0x10ff).contains(&codepoint) {
        // CSS 2.1's bicameral mapping baseline treats Georgian Mkhedruli as
        // unicase; do not apply the newer Unicode Mtavruli case mapping.
        output.push(character);
        return;
    }
    output.extend(character.to_uppercase());
}

fn push_css_titlecase(output: &mut String, character: char) {
    // Greek titlecase keeps ypogegrammeni, while full uppercase expands it
    // to a separate capital iota. Do not use an old reftest's simple casing
    // baseline as the uppercase rendering rule.
    let codepoint = character as u32;
    let greek_titlecase = match codepoint {
        0x1f80..=0x1f87 | 0x1f90..=0x1f97 | 0x1fa0..=0x1fa7 => char::from_u32(codepoint + 8),
        0x1fb3 => Some('\u{1fbc}'),
        0x1fc3 => Some('\u{1fcc}'),
        0x1ff3 => Some('\u{1ffc}'),
        _ => None,
    };
    if let Some(character) = greek_titlecase {
        output.push(character);
    } else {
        push_css_uppercase(output, character);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum TextOverflow {
    #[default]
    Clip,
    Ellipsis,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    Oblique,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum FontVariant {
    #[default]
    Normal,
    SmallCaps,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum WordBreak {
    #[default]
    Normal,
    BreakAll,
    BreakWord,
    KeepAll,
}

/// CSS Text 3 `line-break`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum LineBreak {
    #[default]
    Auto,
    Loose,
    Normal,
    Strict,
    Anywhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TextDirection {
    #[default]
    Ltr,
    Rtl,
}

/// CSS `writing-mode` (CSS Writing Modes 4). The sideways values are the
/// vertical modes whose lines run top to bottom with rotated glyphs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WritingMode {
    #[default]
    HorizontalTb,
    VerticalRl,
    VerticalLr,
    SidewaysRl,
    SidewaysLr,
}

impl WritingMode {
    /// Block flow is top to bottom and lines are horizontal: the inline size
    /// is the physical width.
    pub fn is_horizontal(self) -> bool {
        self == WritingMode::HorizontalTb
    }

    /// Parse a computed `writing-mode` keyword, including the SVG 1.1 names
    /// Blink still accepts (`lr`, `lr-tb`, `rl`, `rl-tb` are horizontal-tb;
    /// `tb` and `tb-rl` are vertical-rl). `None` for anything else.
    pub fn from_keyword(value: &str) -> Option<WritingMode> {
        Some(match value.trim().to_ascii_lowercase().as_str() {
            "horizontal-tb" | "lr" | "lr-tb" | "rl" | "rl-tb" => WritingMode::HorizontalTb,
            "vertical-rl" | "tb" | "tb-rl" => WritingMode::VerticalRl,
            "vertical-lr" => WritingMode::VerticalLr,
            "sideways-rl" => WritingMode::SidewaysRl,
            "sideways-lr" => WritingMode::SidewaysLr,
            _ => return None,
        })
    }
}

/// The physical values an element's logical properties resolve to, kept
/// beside the declared style. The declared fields stay what the engine that
/// ignores logical properties reads, so a reftest whose test and reference
/// both relied on that keeps rendering the same; the engine that models them
/// applies these on top (`apply`) and falls back, with both sides of a
/// reftest, for the features it does not lay out.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct LogicalOverrides {
    pub width: Option<Dimension>,
    pub height: Option<Dimension>,
    pub min_width: Option<Dimension>,
    pub min_height: Option<Dimension>,
    pub max_width: Option<Dimension>,
    pub max_height: Option<Dimension>,
    /// Top, right, bottom, left.
    pub margin: [Option<Spacing>; 4],
    pub padding: [Option<Spacing>; 4],
    /// Internal marker properties that differ: `None` removes the marker.
    pub markers: Vec<(String, Option<String>)>,
}

impl LogicalOverrides {
    /// The style as the engine that models logical properties reads it.
    pub fn apply(&self, style: &mut Style) {
        style.set_logical_overrides(None);
        if let Some(v) = self.width {
            style.width = v;
        }
        if let Some(v) = self.height {
            style.height = v;
        }
        if let Some(v) = self.min_width {
            style.set_min_width(v);
        }
        if let Some(v) = self.min_height {
            style.set_min_height(v);
        }
        if let Some(v) = self.max_width {
            style.set_max_width(v);
        }
        if let Some(v) = self.max_height {
            style.set_max_height(v);
        }
        for (edge, value) in self.margin.iter().enumerate() {
            let Some(v) = *value else { continue };
            match edge {
                0 => style.margin.top = v,
                1 => style.margin.right = v,
                2 => style.margin.bottom = v,
                _ => style.margin.left = v,
            }
        }
        for (edge, value) in self.padding.iter().enumerate() {
            let Some(v) = *value else { continue };
            match edge {
                0 => style.padding.top = v,
                1 => style.padding.right = v,
                2 => style.padding.bottom = v,
                _ => style.padding.left = v,
            }
        }
        for (key, value) in &self.markers {
            match value {
                Some(value) => {
                    style
                        .custom_properties_mut()
                        .get_or_insert_with(Default::default)
                        .insert(key.clone(), value.clone());
                }
                None => {
                    if let Some(properties) = style.custom_properties_mut().as_mut() {
                        properties.remove(key);
                    }
                }
            }
        }
    }
}

/// The physical edge a logical block-start edge resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhysicalSide {
    Top,
    Right,
    Left,
}

impl WritingMode {
    /// Block-start edge (CSS Writing Modes): top in horizontal-tb, right in
    /// vertical-rl and sideways-rl, left in vertical-lr and sideways-lr. The
    /// block-end edge is the opposite one.
    pub fn block_start_side(self) -> PhysicalSide {
        match self {
            WritingMode::HorizontalTb => PhysicalSide::Top,
            WritingMode::VerticalRl | WritingMode::SidewaysRl => PhysicalSide::Right,
            WritingMode::VerticalLr | WritingMode::SidewaysLr => PhysicalSide::Left,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UnicodeBidi {
    #[default]
    Normal,
    Embed,
    BidiOverride,
    Isolate,
    IsolateOverride,
    Plaintext,
}

// --- CSS Animation (#11) ---

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Animation {
    pub name: String,
    pub duration_ms: u32,
    pub easing: Easing,
    /// Signed: a negative animation-delay starts part-way through.
    pub delay_ms: i32,
    pub iteration_count: AnimationIterationCount,
    pub direction: AnimationDirection,
    pub fill_mode: AnimationFillMode,
    /// `animation-play-state: paused`.
    #[serde(default)]
    pub paused: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum AnimationIterationCount {
    #[default]
    Once,
    Count(u32),
    Infinite,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum AnimationDirection {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum AnimationFillMode {
    #[default]
    None,
    Forwards,
    Backwards,
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Keyframe {
    pub offset: f32,
    pub style: KeyframeStyle,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KeyframeStyle {
    pub opacity: Option<f32>,
    pub background: Option<Color>,
    pub transform: Option<Transform2D>,
    pub color: Option<Color>,
}

// --- Box Shadow ---

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BoxShadow {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur_radius: f32,
    pub spread_radius: f32,
    pub color: Color,
    pub inset: bool,
}

impl BoxShadow {
    pub fn new(ox: f32, oy: f32, blur: f32, spread: f32, color: Color) -> Self {
        Self {
            offset_x: ox,
            offset_y: oy,
            blur_radius: blur,
            spread_radius: spread,
            color,
            inset: false,
        }
    }

    pub fn inset(ox: f32, oy: f32, blur: f32, spread: f32, color: Color) -> Self {
        Self {
            inset: true,
            ..Self::new(ox, oy, blur, spread, color)
        }
    }
}

/// CSS `text-shadow` (no spread, no inset).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TextShadow {
    pub offset_x: f32,
    pub offset_y: f32,
    pub blur_radius: f32,
    pub color: Color,
}

// --- Transform ---

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Transform2D {
    pub translate_x: f32,
    pub translate_y: f32,
    pub scale_x: f32,
    pub scale_y: f32,
    pub rotate_deg: f32,
}

impl Transform2D {
    pub const IDENTITY: Self = Self {
        translate_x: 0.0,
        translate_y: 0.0,
        scale_x: 1.0,
        scale_y: 1.0,
        rotate_deg: 0.0,
    };

    pub fn is_identity(&self) -> bool {
        self.translate_x == 0.0
            && self.translate_y == 0.0
            && self.scale_x == 1.0
            && self.scale_y == 1.0
            && self.rotate_deg == 0.0
    }
}

impl Default for Transform2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

// --- Transition ---

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transition {
    pub property: TransitionProperty,
    pub duration_ms: u32,
    pub easing: Easing,
    pub delay_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TransitionProperty {
    All,
    Opacity,
    Transform,
    Background,
    Color,
    Custom(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Easing {
    #[default]
    Ease,
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier(f32, f32, f32, f32),
    Steps(u32, StepPosition),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum StepPosition {
    JumpStart,
    #[default]
    JumpEnd,
    JumpNone,
    JumpBoth,
}

impl Easing {
    pub fn interpolate(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Easing::Linear => t,
            Easing::Ease => cubic_bezier(0.25, 0.1, 0.25, 1.0, t),
            Easing::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, t),
            Easing::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, t),
            Easing::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, t),
            Easing::CubicBezier(x1, y1, x2, y2) => cubic_bezier(*x1, *y1, *x2, *y2, t),
            Easing::Steps(steps, position) => {
                let steps = (*steps).max(1) as f32;
                match position {
                    StepPosition::JumpStart => ((t * steps).floor() + 1.0).min(steps) / steps,
                    StepPosition::JumpEnd => (t * steps).floor() / steps,
                    StepPosition::JumpNone => {
                        if steps <= 1.0 {
                            t
                        } else {
                            ((t * steps).floor()).min(steps - 1.0) / (steps - 1.0)
                        }
                    }
                    StepPosition::JumpBoth => {
                        ((t * steps).floor() + 1.0).min(steps + 1.0) / (steps + 1.0)
                    }
                }
            }
        }
    }
}

fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    fn sample(a1: f32, a2: f32, t: f32) -> f32 {
        ((1.0 - 3.0 * a2 + 3.0 * a1) * t + (3.0 * a2 - 6.0 * a1)) * t * t + 3.0 * a1 * t
    }

    fn slope(a1: f32, a2: f32, t: f32) -> f32 {
        3.0 * (1.0 - 3.0 * a2 + 3.0 * a1) * t * t + 2.0 * (3.0 * a2 - 6.0 * a1) * t + 3.0 * a1
    }

    // CSS timing functions map time through the curve's x axis; evaluating
    // y directly at `t` ignores both x control points. Follow browser engines:
    // Newton iteration for the common case, with bisection for flat slopes.
    let mut curve_t = x;
    for _ in 0..8 {
        let error = sample(x1, x2, curve_t) - x;
        if error.abs() < 1.0e-6 {
            return sample(y1, y2, curve_t);
        }
        let derivative = slope(x1, x2, curve_t);
        if derivative.abs() < 1.0e-6 {
            break;
        }
        curve_t = (curve_t - error / derivative).clamp(0.0, 1.0);
    }

    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..12 {
        curve_t = (low + high) * 0.5;
        if sample(x1, x2, curve_t) < x {
            low = curve_t;
        } else {
            high = curve_t;
        }
    }
    sample(y1, y2, curve_t)
}

#[cfg(test)]
mod easing_tests {
    use super::Easing;

    #[test]
    fn css_easing_solves_the_curve_x_axis() {
        let midpoint = Easing::Ease.interpolate(0.5);
        assert!((midpoint - 0.802).abs() < 0.002, "midpoint={midpoint}");
        assert_eq!(Easing::Ease.interpolate(0.0), 0.0);
        assert_eq!(Easing::Ease.interpolate(1.0), 1.0);
    }

    #[test]
    fn css_steps_jump_both_has_the_extra_midpoint_step() {
        assert_eq!(
            Easing::Steps(1, super::StepPosition::JumpBoth).interpolate(0.25),
            0.5
        );
    }
}

// --- New enums for Phase 3 ---

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum AlignSelf {
    #[default]
    Auto,
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum AlignContent {
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
    #[default]
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Cursor {
    #[default]
    Default,
    Pointer,
    Text,
    Move,
    Grab,
    Grabbing,
    NotAllowed,
    Crosshair,
    Help,
    Wait,
    Progress,
    ColResize,
    RowResize,
    NResize,
    EResize,
    SResize,
    WResize,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum PointerEvents {
    #[default]
    Auto,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum UserSelect {
    #[default]
    Auto,
    None,
    Text,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum Visibility {
    #[default]
    Visible,
    Hidden,
    Collapse,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub enum OutlineStyle {
    #[default]
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

// --- Dimension resolution ---

impl Dimension {
    pub fn resolve(
        &self,
        parent_size: f32,
        root_font_size: f32,
        local_font_size: f32,
        viewport_w: f32,
        viewport_h: f32,
    ) -> Option<f32> {
        match self {
            Dimension::Auto => None,
            Dimension::Px(v) => Some(*v),
            Dimension::Percent(v) => Some(parent_size * v / 100.0),
            Dimension::Rem(v) => Some(*v * root_font_size),
            Dimension::Em(v) => Some(*v * local_font_size),
            Dimension::Ch(v) => Some(*v * local_font_size * 0.5),
            Dimension::Vw(v) => Some(*v * viewport_w / 100.0),
            Dimension::Vh(v) => Some(*v * viewport_h / 100.0),
            // Used `lh` is resolved in LayoutNG (`resolve_dim`) where the
            // element's used line-height is known.
            Dimension::Lh(_) => None,
            Dimension::Calc(calc) => {
                Some(calc.resolve(parent_size, local_font_size, viewport_w, viewport_h))
            }
        }
    }
}

#[cfg(test)]
mod eq_except_display_tests {
    use super::*;

    #[test]
    fn ignores_display_and_does_not_require_equal_display() {
        let mut a = Style::default();
        let mut b = Style::default();
        a.display = Display::None;
        b.display = Display::Flex;
        assert!(a.eq_except_display(&b));
        b.font_size = 18.0;
        assert!(!a.eq_except_display(&b));
    }

    #[test]
    fn pointer_equal_styles_are_equal() {
        let a = Style::default();
        assert!(a.eq_except_display(&a));
    }

    #[test]
    fn corner_radii_participate_in_display_independent_equality() {
        let mut a = Style::default();
        let mut b = Style::default();
        a.display = Display::None;
        b.display = Display::Flex;
        b.set_border_top_left_radius(Some(4.0));
        assert!(!a.eq_except_display(&b));
    }
}
