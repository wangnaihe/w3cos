//! Copy-on-write `Style` subgroups shared through interned default `Arc`s.
//!
//! Blink splits `ComputedStyle` into inherited, surround, box, background and
//! rare data so a single property change clones one group. These structs are
//! the equivalent split for this engine: layout-hot fields stay on [`super::Style`],
//! and each group is mutated through `Arc::make_mut`.

use super::*;
use crate::color::Color;

/// Shared copy-on-write `StyleInherited` subgroup. Default instances are interned.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleInherited {
    pub color_rgba: Option<[f32; 4]>,
    pub text_align: TextAlign,
    pub white_space: WhiteSpace,
    pub break_spaces: bool,
    pub line_height_is_normal: bool,
    pub line_height_computed_px: Option<f32>,
    pub text_indent: Dimension,
    pub text_transform: TextTransform,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub text_decoration: TextDecoration,
    pub text_overflow: TextOverflow,
    pub font_variant: FontVariant,
    pub word_break: WordBreak,
    pub line_break: LineBreak,
    pub hanging_punctuation_last: bool,
    pub direction: TextDirection,
    pub writing_mode: WritingMode,
    pub unicode_bidi: UnicodeBidi,
    pub visibility: Visibility,
    pub cursor: Cursor,
    pub custom_properties: Option<CustomProperties>,
}

impl Default for StyleInherited {
    fn default() -> Self {
        Self {
            color_rgba: None,
            text_align: TextAlign::Start,
            white_space: WhiteSpace::Normal,
            break_spaces: false,
            line_height_is_normal: false,
            line_height_computed_px: None,
            text_indent: Dimension::Px(0.0),
            text_transform: TextTransform::None,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            text_decoration: TextDecoration::None,
            text_overflow: TextOverflow::Clip,
            font_variant: FontVariant::Normal,
            word_break: WordBreak::Normal,
            line_break: LineBreak::Auto,
            hanging_punctuation_last: false,
            direction: TextDirection::Ltr,
            writing_mode: WritingMode::HorizontalTb,
            unicode_bidi: UnicodeBidi::Normal,
            visibility: Visibility::Visible,
            cursor: Cursor::Default,
            custom_properties: None,
        }
    }
}
/// Shared copy-on-write `StyleBox` subgroup. Default instances are interned.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleBox {
    pub box_sizing: BoxSizing,
    pub min_width: Dimension,
    pub min_height: Dimension,
    pub max_width: Dimension,
    pub max_height: Dimension,
    pub top: Dimension,
    pub right: Dimension,
    pub bottom: Dimension,
    pub left: Dimension,
    pub z_index: i32,
    pub gap: f32,
    pub overflow: Overflow,
    pub clip: Option<CssClipRect>,
    pub overflow_x: Option<Overflow>,
    pub overflow_y: Option<Overflow>,
    pub overflow_clip_x: bool,
    pub overflow_clip_y: bool,
    pub overflow_clip_margin: (u8, f32),
    pub overscroll_behavior: OverscrollBehavior,
    pub scroll_initial_target: ScrollInitialTarget,
    pub scroll_marker_group: ScrollMarkerGroup,
    pub overflow_anchor: bool,
}

impl Default for StyleBox {
    fn default() -> Self {
        Self {
            box_sizing: BoxSizing::ContentBox,
            min_width: Dimension::Auto,
            min_height: Dimension::Auto,
            max_width: Dimension::Auto,
            max_height: Dimension::Auto,
            top: Dimension::Auto,
            right: Dimension::Auto,
            bottom: Dimension::Auto,
            left: Dimension::Auto,
            z_index: 0,
            gap: 0.0,
            overflow: Overflow::Visible,
            clip: None,
            overflow_x: None,
            overflow_y: None,
            overflow_clip_x: false,
            overflow_clip_y: false,
            overflow_clip_margin: (0, 0.0),
            overscroll_behavior: OverscrollBehavior::Auto,
            scroll_initial_target: ScrollInitialTarget::None,
            scroll_marker_group: ScrollMarkerGroup::None,
            overflow_anchor: true,
        }
    }
}
/// Shared copy-on-write `StyleSurround` subgroup. Default instances are interned.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleSurround {
    pub background_image: Option<String>,
    pub background_size: Option<String>,
    pub background_position: Option<String>,
    pub background_repeat: Option<String>,
    pub background_origin: Option<String>,
    pub background_clip: Option<String>,
    pub background_attachment: Option<String>,
    pub background_blend_mode: Option<String>,
    pub border_radius: f32,
    pub border_top_left_radius: Option<f32>,
    pub border_top_right_radius: Option<f32>,
    pub border_bottom_right_radius: Option<f32>,
    pub border_bottom_left_radius: Option<f32>,
    pub border_width: f32,
    pub border_color: Color,
    pub border_current_color: Option<[bool; 4]>,
    pub border_styles: [Option<BorderLineStyle>; 4],
    pub computed_border_widths: [Option<f32>; 4],
    pub border_top_width: Option<f32>,
    pub border_right_width: Option<f32>,
    pub border_bottom_width: Option<f32>,
    pub border_left_width: Option<f32>,
    pub border_top_color: Option<Color>,
    pub border_right_color: Option<Color>,
    pub border_bottom_color: Option<Color>,
    pub border_left_color: Option<Color>,
    pub outline_width: f32,
    pub outline_color: Color,
    pub outline_style: OutlineStyle,
}

impl Default for StyleSurround {
    fn default() -> Self {
        Self {
            background_image: None,
            background_size: None,
            background_position: None,
            background_repeat: None,
            background_origin: None,
            background_clip: None,
            background_attachment: None,
            background_blend_mode: None,
            border_radius: 0.0,
            border_top_left_radius: None,
            border_top_right_radius: None,
            border_bottom_right_radius: None,
            border_bottom_left_radius: None,
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
            border_current_color: None,
            border_styles: [None; 4],
            computed_border_widths: [None; 4],
            border_top_width: None,
            border_right_width: None,
            border_bottom_width: None,
            border_left_width: None,
            border_top_color: None,
            border_right_color: None,
            border_bottom_color: None,
            border_left_color: None,
            outline_width: 0.0,
            outline_color: Color::TRANSPARENT,
            outline_style: OutlineStyle::None,
        }
    }
}
/// Shared copy-on-write `StyleFlexGrid` subgroup. Default instances are interned.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleFlexGrid {
    pub flex_direction: FlexDirection,
    pub justify_content: JustifyContent,
    pub align_items: AlignItems,
    pub flex_wrap: FlexWrap,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Dimension,
    pub order: i32,
    pub align_self: AlignSelf,
    pub align_content: AlignContent,
    pub justify_self: AlignSelf,
    pub justify_items: AlignItems,
    pub row_gap: Option<f32>,
    pub column_gap: Option<f32>,
    pub column_width: Dimension,
    pub column_count: Option<u32>,
    pub column_fill: ColumnFill,
    pub grid_template_columns: Option<String>,
    pub grid_column: Option<String>,
    pub grid_ng: Option<Box<GridNg>>,
}

impl Default for StyleFlexGrid {
    fn default() -> Self {
        Self {
            flex_direction: FlexDirection::Column,
            justify_content: JustifyContent::FlexStart,
            align_items: AlignItems::Stretch,
            flex_wrap: FlexWrap::NoWrap,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Dimension::Auto,
            order: 0,
            align_self: AlignSelf::Auto,
            align_content: AlignContent::Stretch,
            justify_self: AlignSelf::Auto,
            justify_items: AlignItems::Stretch,
            row_gap: None,
            column_gap: None,
            column_width: Dimension::Auto,
            column_count: None,
            column_fill: ColumnFill::Balance,
            grid_template_columns: None,
            grid_column: None,
            grid_ng: None,
        }
    }
}
/// Shared copy-on-write `StyleRare` subgroup. Default instances are interned.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleRare {
    pub contain: Contain,
    pub will_change: WillChange,
    pub filter: Option<String>,
    pub box_shadow: Option<BoxShadow>,
    pub box_shadows: Vec<BoxShadow>,
    pub backdrop_blur: Option<f32>,
    pub text_shadows: Vec<TextShadow>,
    pub transform: Transform2D,
    pub transition: Option<Transition>,
    pub animation: Option<Animation>,
    pub pointer_events: PointerEvents,
    pub user_select: UserSelect,
    pub logical_overrides: Option<Box<LogicalOverrides>>,
    pub border_spacing_x: f32,
    pub border_spacing_y: f32,
    pub border_collapse: bool,
    pub table_layout_fixed: bool,
    pub empty_cells_hide: bool,
    pub caption_side_bottom: bool,
}

impl Default for StyleRare {
    fn default() -> Self {
        Self {
            contain: Contain::None,
            will_change: WillChange::default(),
            filter: None,
            box_shadow: None,
            box_shadows: Vec::new(),
            backdrop_blur: None,
            text_shadows: Vec::new(),
            transform: Transform2D::IDENTITY,
            transition: None,
            animation: None,
            pointer_events: PointerEvents::Auto,
            user_select: UserSelect::Auto,
            logical_overrides: None,
            border_spacing_x: 0.0,
            border_spacing_y: 0.0,
            border_collapse: false,
            table_layout_fixed: false,
            empty_cells_hide: false,
            caption_side_bottom: false,
        }
    }
}
