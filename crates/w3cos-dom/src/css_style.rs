use std::borrow::Cow;
use w3cos_std::color::Color;
use w3cos_std::safe_area::SafeAreaEdge;
use w3cos_std::style::{
    AlignItems, BoxSizing, Clear, ColumnFill, Contain, CssClipRect, Dimension, Display, Edges,
    FlexDirection, FlexWrap, Float, JustifyContent, Overflow, PhysicalSide, Position,
    ScrollMarkerGroup, Spacing, Style, TextDirection, UnicodeBidi, WillChange, WritingMode,
    parse_css_integer_clamped,
};

/// The one switch for resolving logical properties to physical ones by the
/// element's `writing-mode` (`inline-size`/`block-size` and their min/max,
/// `margin-block-start/end`, `padding-block-start/end`).
///
/// The declared style (`Style::width`, `margin`, ...) always keeps the
/// logical properties as the legacy layout engine reads them (the sizes are
/// markers, the block longhands are ignored), so the reftests whose test and
/// reference both relied on that keep rendering the same there. While this
/// switch is on, the cascade also resolves them per writing mode into
/// `Style::logical_overrides`, which only the engine that lays the logical
/// axes out applies. That engine falls back, with both sides of a reftest,
/// for the features it does not lay out.
pub const NG_LOGICAL_PROPERTIES: bool = true;

/// Whether the resolution also covers the block axis (`block-size`, its
/// min/max, `margin-block-start/end`, `padding-block-start/end`) or only the
/// inline axis. Reftests rely on block-axis spacers to place features the
/// layout engine does not lay out yet (`text-box-trim`, `text-spacing-trim`,
/// grid-lanes `flow-tolerance`, text-group-align, grid baseline
/// `align-content`); resolving the spacers exposes those features, so the
/// block axis follows once they are laid out.
pub const NG_BLOCK_AXIS_LOGICAL_PROPERTIES: bool = false;

pub(crate) const LIST_IMAGE_PROPERTY: &str = "--w3cos-internal-list-style-image";
pub(crate) const BREAK_BEFORE_PROPERTY: &str = "--w3cos-internal-break-before";
pub const RESIZE_PROPERTY: &str = "--w3cos-internal-css-resize";
/// Computed `tab-size` (CSS Text 3 4.2, inherited): `<number>` spaces as a
/// bare number, a `<length>` resolved at the declaring element as `Npx`.
pub const TAB_SIZE_PROPERTY: &str = "--w3cos-internal-tab-size";
/// `contain` with a real `size` (or `strict`) token: size containment
/// (CSS Contain 2 3.1; `inline-size` alone is not). `Contain` folds tokens.
pub const SIZE_CONTAINMENT_PROPERTY: &str = "--w3cos-internal-size-containment";
/// CSS Overflow 5 `scroll-target-group: auto` (not inherited).
pub const SCROLL_TARGET_GROUP_PROPERTY: &str = "--w3cos-internal-scroll-target-group";
/// `contain-intrinsic-size`: "<width> <height>" in px, `none` per axis.
pub const CONTAIN_INTRINSIC_SIZE_PROPERTY: &str = "--w3cos-internal-contain-intrinsic-size";
/// `width: max-content | min-content | fit-content` (width stays auto).
pub const WIDTH_KEYWORD_PROPERTY: &str = "--w3cos-internal-width-keyword";
/// `height` / `min-height` / `max-height` intrinsic keyword. The dimension
/// is left untouched so legacy layout keeps the value it already stored.
pub const HEIGHT_KEYWORD_PROPERTY: &str = "--w3cos-internal-height-keyword";
/// `min-width: min-content | max-content | fit-content`; `min_width` stays
/// auto and layouts that do not resolve the keyword ignore it.
pub const MIN_WIDTH_KEYWORD_PROPERTY: &str = "--w3cos-internal-min-width-keyword";
/// `max-width: min-content | max-content | fit-content`; `max_width` stays
/// none and layouts that do not resolve the keyword ignore it. All three
/// width markers also carry `fit-content(<length-percentage>)`, serialized
/// with its argument in a canonical unit (`fit-content(100px)`).
pub const MAX_WIDTH_KEYWORD_PROPERTY: &str = "--w3cos-internal-max-width-keyword";
/// `min-height: min-content | max-content | fit-content`; `min_height`
/// stays `Auto`. In a block container's block axis all of them are its
/// content height (css-sizing-3); NG block layout reads the marker.
pub const MIN_HEIGHT_KEYWORD_PROPERTY: &str = "--w3cos-internal-min-height-keyword";
/// `max-height: min-content | max-content | fit-content`; `max_height`
/// stays `Auto` (none).
pub const MAX_HEIGHT_KEYWORD_PROPERTY: &str = "--w3cos-internal-max-height-keyword";
/// `flex-basis: content` (alone or as the third `flex` token). The
/// dimension stays `Auto`; layouts that care read the marker.
pub const FLEX_BASIS_CONTENT_PROPERTY: &str = "--w3cos-internal-flex-basis-content";
/// A `safe` / `unsafe` overflow-position keyword in a self-alignment
/// declaration. The legacy fields drop it; grid-lanes reads the marker to
/// stay off the real lanes pass (which would ignore the keyword).
pub const OVERFLOW_ALIGNMENT_PROPERTY: &str = "--w3cos-internal-overflow-alignment";
/// `width | height | min-/max-` set to `stretch` (or `-webkit-fill-available`):
/// a comma list of the axes that carry it (`w`, `h`, `minw`, `minh`, `maxw`,
/// `maxh`). The dimension stays auto / none; LayoutNG resolves the keyword
/// against the containing block (CSS Sizing 4 stretch-fit sizing) and
/// layouts that do not leave it as the initial value.
pub const STRETCH_PROPERTY: &str = "--w3cos-internal-stretch";
/// Authored `justify-content` keyword. The enum folds `stretch`, `normal`,
/// `left`, and `right` into `flex-start`; grid needs the keyword.
pub const JUSTIFY_CONTENT_PROPERTY: &str = "--w3cos-internal-justify-content";
/// Authored `align-self` / `align-items` keyword (lower-cased). The enums
/// fold `start`, `self-end`, `normal`, `last baseline`, ... into other
/// values; LayoutNG reads the keyword for the static position of an
/// abspos flex child.
pub const ALIGN_SELF_KEYWORD_PROPERTY: &str = "--w3cos-internal-align-self";
pub const ALIGN_ITEMS_KEYWORD_PROPERTY: &str = "--w3cos-internal-align-items";
/// Authored `justify-self` keyword (lower-cased); same folding as
/// [`ALIGN_SELF_KEYWORD_PROPERTY`]. LayoutNG reads it for the static
/// position of an abspos grid child in a vertical writing mode.
pub const JUSTIFY_SELF_KEYWORD_PROPERTY: &str = "--w3cos-internal-justify-self";
/// Authored `align-items` / `justify-items: stretch`. The enum folds
/// `normal` into `stretch`, but a replaced grid item behaves as `start`
/// for `normal` and stretches only for the explicit keyword. Present only
/// when the keyword is exactly `stretch`.
/// `last baseline` alignment of the named property (`align-items`,
/// `justify-items`, `align-self`, `justify-self`). The typed enums keep
/// their old fallback value; the layout engines that implement the keyword
/// read this marker.
pub const LAST_BASELINE_PREFIX: &str = "--w3cos-internal-last-baseline-";
pub const ALIGN_ITEMS_STRETCH_PROPERTY: &str = "--w3cos-internal-align-items-stretch";
pub const JUSTIFY_ITEMS_STRETCH_PROPERTY: &str = "--w3cos-internal-justify-items-stretch";
/// A display keyword this engine does not model (`inline-grid`,
/// `-webkit-box`, …). The used display falls through to `flex`; LayoutNG
/// must not treat that box as an author flex container.
pub const UNRECOGNIZED_DISPLAY_PROPERTY: &str = "--w3cos-internal-unrecognized-display";
/// `display: grid-lanes`. Legacy keeps `flex` (the same box NG-off lays
/// out). LayoutNG treats the marker as a grid when the subset matches an
/// ordinary grid reference.
pub const GRID_LANES_PROPERTY: &str = "--w3cos-internal-grid-lanes";
/// `flow-tolerance`, `grid-lanes-direction` and `grid-lanes-pack`: read only
/// by LayoutNG's grid-lanes placement (legacy lays the box out as flex and
/// ignores them). The value is the lower-cased declaration, `initial` and the
/// other CSS-wide keywords removing the marker.
pub const FLOW_TOLERANCE_PROPERTY: &str = "--w3cos-internal-flow-tolerance";
pub const GRID_LANES_DIRECTION_PROPERTY: &str = "--w3cos-internal-grid-lanes-direction";
pub const GRID_LANES_PACK_PROPERTY: &str = "--w3cos-internal-grid-lanes-pack";
/// `display: run-in` over an earlier `block`. Chrome rejects `run-in` as an
/// invalid declaration, so the earlier value applies. Legacy keeps the
/// unrecognized `flex`; LayoutNG reads this and lays the box out as a block.
pub const RUN_IN_BLOCK_PROPERTY: &str = "--w3cos-internal-run-in-block";
/// `gap` / `row-gap` / `column-gap` contains a percentage. The used gap
/// stays unset (legacy ignores it). Value is `row`, `column`, or `both`.
pub const PERCENT_GAP_PROPERTY: &str = "--w3cos-internal-percent-gap";
/// A percentage `row-gap` / `column-gap` as `<percent> <px>`: the gap is
/// `percent`% of the content box plus `px` (`10%`, or `calc(10% + 25px)`).
/// LayoutNG grid resolves it; other layouts keep the marker above only.
pub const ROW_GAP_PERCENT_PROPERTY: &str = "--w3cos-internal-row-gap-percent";
pub const COLUMN_GAP_PERCENT_PROPERTY: &str = "--w3cos-internal-column-gap-percent";
/// `text-box-trim` (CSS Inline 3): `none` | `trim-start` | `trim-end` |
/// `trim-both`. LayoutNG trims half-leading at the first/last formatted
/// line; legacy ignores it.
pub const TEXT_BOX_TRIM_PROPERTY: &str = "--w3cos-internal-text-box-trim";
/// `text-box-edge` (CSS Inline 3). Only `text` / `auto` are consulted for
/// trim amounts so far (em-box over/under edges).
pub const TEXT_BOX_EDGE_PROPERTY: &str = "--w3cos-internal-text-box-edge";
/// `flex-wrap` keyword this engine does not model (`balance`, …). The used
/// value falls through to `nowrap`.
pub const UNRECOGNIZED_FLEX_WRAP_PROPERTY: &str = "--w3cos-internal-unrecognized-flex-wrap";
/// `flex-line-count`: the minimum flex line count of a balancing flex
/// container (a positive integer). Neither layout reads it for other
/// boxes; LayoutNG's balancing step does.
pub const FLEX_LINE_COUNT_PROPERTY: &str = "--w3cos-internal-flex-line-count";
/// `aspect-ratio` as a width/height number. The dimension fields stay
/// untouched, so legacy layout never consults it. LayoutNG reads it only
/// as a column flex container's definite block size.
pub const ASPECT_RATIO_PROPERTY: &str = "--w3cos-internal-aspect-ratio";
/// Present when `aspect-ratio` is `auto && <ratio>`: a non-replaced box
/// then applies the ratio to its content box whatever `box-sizing` says
/// (css-sizing-4 aspect-ratio).
pub const ASPECT_RATIO_AUTO_PROPERTY: &str = "--w3cos-internal-aspect-ratio-auto";
/// `word-break: auto-phrase` (CSS Text 4). The used `word_break` stays
/// `normal`; the marker only suppresses hyphenation (soft hyphens).
pub const WORD_BREAK_AUTO_PHRASE_PROPERTY: &str = "--w3cos-internal-word-break-auto-phrase";
/// Prefix of the markers left by logical sizing properties the cascade does
/// not resolve (`inline-size`, `block-size` and their min/max forms). The
/// suffix is the property name; NG layout bails `sizing:logical` on them.
pub const LOGICAL_SIZE_PROPERTY_PREFIX: &str = "--w3cos-internal-logical-size-";

/// `N%`, or `calc()` of one percentage plus or minus one px length.
fn parse_percent_gap(value: &str) -> Option<String> {
    let value = value.trim();
    let percent = |token: &str| token.strip_suffix('%')?.trim().parse::<f32>().ok();
    if let Some(p) = percent(value) {
        return (p >= 0.0).then(|| format!("{p} 0"));
    }
    let lower = value.to_ascii_lowercase();
    let inner = lower.strip_prefix("calc(")?.strip_suffix(')')?;
    let tokens: Vec<&str> = inner.split_whitespace().collect();
    let [first, op, second] = tokens.as_slice() else {
        return None;
    };
    let sign = match *op {
        "+" => 1.0,
        "-" => -1.0,
        _ => return None,
    };
    let (p, px) = if let Some(p) = percent(first) {
        (p, sign * parse_px(second)?)
    } else if sign > 0.0 {
        (percent(second)?, parse_px(first)?)
    } else {
        return None;
    };
    Some(format!("{p} {px}"))
}

fn update_percent_gap_values(style: &mut Style, row: Option<&str>, column: Option<&str>) {
    if let Some(row) = row {
        set_marker(style, ROW_GAP_PERCENT_PROPERTY, parse_percent_gap(row));
    }
    if let Some(column) = column {
        set_marker(
            style,
            COLUMN_GAP_PERCENT_PROPERTY,
            parse_percent_gap(column),
        );
    }
}
/// `-webkit-box-orient`: `vertical` (`block-axis`) or `horizontal`
/// (`inline-axis`). Legacy keeps the `-webkit-box` row it already lays out;
/// LayoutNG reads this for a block-flow `-webkit-box`.
pub const WEBKIT_BOX_ORIENT_PROPERTY: &str = "--w3cos-internal-webkit-box-orient";
/// `transform: translate*(<percentage>)` as `"x,y"` percentages of the
/// border box. Set when LayoutNG is on (the default; `W3COS_LAYOUT_NG=0`
/// leaves it unset). The paint tree resolves it
/// against the laid-out box (the pixel part stays in `Style::transform`).
pub const TRANSLATE_PERCENT_PROPERTY: &str = "--w3cos-internal-translate-percent";
/// `-webkit-line-clamp` / `line-clamp`: the shared `max-lines` count.
/// Legacy ignores these markers.
pub const WEBKIT_LINE_CLAMP_PROPERTY: &str = "--w3cos-internal-webkit-line-clamp";
/// Standard `line-clamp` / `-webkit-line-clamp` `max-lines` (same count as
/// `WEBKIT_LINE_CLAMP_PROPERTY`). Not inherited.
pub const LINE_CLAMP_PROPERTY: &str = "--w3cos-internal-line-clamp";
/// CSS Overflow 4 `continue`: `collapse` (standard `line-clamp`) or
/// `webkit-legacy` (`-webkit-line-clamp`). Absent is `auto` (no clamp).
pub const CONTINUE_PROPERTY: &str = "--w3cos-internal-continue";

fn update_percent_gap(style: &mut Style, row: Option<bool>, column: Option<bool>) {
    let current = style
        .custom_properties()
        .as_ref()
        .and_then(|props| props.get(PERCENT_GAP_PROPERTY))
        .unwrap_or("");
    let mut has_row = current == "row" || current == "both";
    let mut has_column = current == "column" || current == "both";
    if let Some(row) = row {
        has_row = row;
    }
    if let Some(column) = column {
        has_column = column;
    }
    let value = match (has_row, has_column) {
        (true, true) => Some("both".to_string()),
        (true, false) => Some("row".to_string()),
        (false, true) => Some("column".to_string()),
        (false, false) => None,
    };
    set_marker(style, PERCENT_GAP_PROPERTY, value);
}

/// `None` drops an invalid declaration. `Some(None)` is `auto` (no ratio).
/// `Some(Some(w/h))` is a positive ratio. `0` and a zero denominator are
/// invalid. `auto && <ratio>` is the ratio.
fn parse_aspect_ratio(value: &str) -> Option<Option<(f32, bool)>> {
    let value = value.trim().to_ascii_lowercase();
    if value.is_empty() {
        return None;
    }
    if matches!(
        value.as_str(),
        "auto" | "initial" | "unset" | "revert" | "inherit"
    ) {
        return Some(None);
    }
    // `auto && <ratio>`: the keyword may come first or last.
    let (value, auto) = if let Some(rest) = value.strip_prefix("auto") {
        (rest.trim(), true)
    } else if let Some(rest) = value.strip_suffix("auto") {
        (rest.trim(), true)
    } else {
        (value.as_str(), false)
    };
    if value.is_empty() {
        return if auto { Some(None) } else { None };
    }
    let ratio = if let Some((width, height)) = value.split_once('/') {
        let width = width.trim().parse::<f32>().ok()?;
        let height = height.trim().parse::<f32>().ok()?;
        if height == 0.0 {
            return None;
        }
        width / height
    } else {
        value.parse::<f32>().ok()?
    };
    (ratio.is_finite() && ratio > 0.0).then_some(Some((ratio, auto)))
}

/// `stretch` token of the size property a keyword marker belongs to.
fn stretch_token_of(key: &str) -> Option<&'static str> {
    Some(match key {
        WIDTH_KEYWORD_PROPERTY => "w",
        HEIGHT_KEYWORD_PROPERTY => "h",
        MIN_WIDTH_KEYWORD_PROPERTY => "minw",
        MIN_HEIGHT_KEYWORD_PROPERTY => "minh",
        MAX_WIDTH_KEYWORD_PROPERTY => "maxw",
        MAX_HEIGHT_KEYWORD_PROPERTY => "maxh",
        _ => return None,
    })
}

fn is_stretch_keyword(value: &str) -> bool {
    let value = value.trim();
    value.eq_ignore_ascii_case("stretch") || value.eq_ignore_ascii_case("-webkit-fill-available")
}

/// Adds or removes one axis of the `stretch` marker.
fn set_stretch(style: &mut Style, token: &str, on: bool) {
    let current = style
        .custom_properties()
        .as_ref()
        .and_then(|props| props.get(STRETCH_PROPERTY))
        .map(str::to_string)
        .unwrap_or_default();
    let mut tokens: Vec<&str> = current
        .split(',')
        .filter(|t| !t.is_empty() && *t != token)
        .collect();
    if on {
        tokens.push(token);
    }
    let joined = tokens.join(",");
    match style.custom_properties_mut().as_mut() {
        Some(props) if joined.is_empty() => {
            props.remove(STRETCH_PROPERTY);
        }
        _ if joined.is_empty() => {}
        _ => {
            style
                .custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert(STRETCH_PROPERTY.to_string(), joined);
        }
    }
}

fn set_last_baseline(style: &mut Style, property: &str, value: &str) {
    let last = value
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>()
        == ["last", "baseline"];
    set_marker(
        style,
        &format!("{LAST_BASELINE_PREFIX}{property}"),
        last.then(|| "1".to_string()),
    );
}

/// `inherit` for a box-alignment longhand (`align-items`, `justify-items`,
/// `align-content`, `justify-content`, also reached through the `place-*`
/// shorthands): the computed value is the parent's, which here is the typed
/// field plus the markers that carry what the enum folds away (the authored
/// keyword, `stretch`, `last baseline`, `safe`).
pub fn inherit_box_alignment(style: &mut Style, parent: &Style, longhand: &str) {
    let keys: Vec<String> = match longhand {
        "align-items" => {
            style.set_align_items(parent.align_items());
            vec![
                ALIGN_ITEMS_KEYWORD_PROPERTY.to_string(),
                ALIGN_ITEMS_STRETCH_PROPERTY.to_string(),
                format!("{LAST_BASELINE_PREFIX}align-items"),
            ]
        }
        "justify-items" => {
            style.set_justify_items(parent.justify_items());
            vec![
                JUSTIFY_ITEMS_STRETCH_PROPERTY.to_string(),
                format!("{LAST_BASELINE_PREFIX}justify-items"),
            ]
        }
        "align-content" => {
            style.set_align_content(parent.align_content());
            vec!["--w3cos-internal-safe-align-content".to_string()]
        }
        "justify-content" => {
            style.set_justify_content(parent.justify_content());
            vec![JUSTIFY_CONTENT_PROPERTY.to_string()]
        }
        _ => return,
    };
    for key in keys {
        let value = parent
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get(&key))
            .map(|value| value.to_string());
        set_marker(style, &key, value);
    }
}

/// `inherit` for `gap` / `row-gap` / `column-gap` (CSS Box Alignment): copy
/// the parent's used gaps and percentage-gap markers. `normal` is stored as
/// `None` (multicol resolves it to 1em; flex/grid/lanes to 0).
pub fn inherit_gap(style: &mut Style, parent: &Style, longhand: &str) {
    let copy_marker = |style: &mut Style, key: &str| {
        let value = parent
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get(key))
            .map(|value| value.to_string());
        set_marker(style, key, value);
    };
    match longhand {
        "gap" => {
            style.set_gap(parent.gap());
            style.set_row_gap(parent.row_gap());
            style.set_column_gap(parent.column_gap());
            copy_marker(style, PERCENT_GAP_PROPERTY);
            copy_marker(style, ROW_GAP_PERCENT_PROPERTY);
            copy_marker(style, COLUMN_GAP_PERCENT_PROPERTY);
        }
        "row-gap" => {
            style.set_row_gap(parent.row_gap());
            copy_marker(style, ROW_GAP_PERCENT_PROPERTY);
            let parent_has_row = parent
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(PERCENT_GAP_PROPERTY))
                .is_some_and(|value| value == "row" || value == "both");
            update_percent_gap(style, Some(parent_has_row), None);
        }
        "column-gap" => {
            style.set_column_gap(parent.column_gap());
            copy_marker(style, COLUMN_GAP_PERCENT_PROPERTY);
            let parent_has_column = parent
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(PERCENT_GAP_PROPERTY))
                .is_some_and(|value| value == "column" || value == "both");
            update_percent_gap(style, None, Some(parent_has_column));
        }
        _ => {}
    }
}

/// Shared longhands of `line-clamp` and `-webkit-line-clamp` (CSS Overflow 4).
/// `lines` is the `max-lines` count; `continue_mode` is `collapse` or
/// `webkit-legacy`. `None` clears all three (the `none` / initial shorthand).
fn set_line_clamp_longhands(style: &mut Style, lines: Option<String>, continue_mode: Option<&str>) {
    set_marker(style, LINE_CLAMP_PROPERTY, lines.clone());
    set_marker(style, WEBKIT_LINE_CLAMP_PROPERTY, lines);
    set_marker(style, CONTINUE_PROPERTY, continue_mode.map(str::to_string));
}

fn set_marker(style: &mut Style, key: &str, value: Option<String>) {
    // A later size declaration of the same property replaces `stretch`.
    if let Some(token) = stretch_token_of(key) {
        set_stretch(style, token, false);
    }
    match value {
        Some(value) => {
            style
                .custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert(key.to_string(), value);
        }
        None => {
            if let Some(properties) = style.custom_properties_mut().as_mut() {
                properties.remove(key);
            }
        }
    }
}

/// Sets one axis (0 = width, 1 = height) of the `contain-intrinsic-size`
/// marker from a longhand value; an invalid value is dropped.
fn set_contain_intrinsic_axis(style: &mut Style, axis: usize, value: &str) {
    let Some(parsed) = contain_intrinsic_axis(value) else {
        return;
    };
    let mut axes: Vec<String> = style
        .custom_properties()
        .as_ref()
        .and_then(|props| props.get(CONTAIN_INTRINSIC_SIZE_PROPERTY))
        .map(|v| v.split_ascii_whitespace().map(str::to_string).collect())
        .unwrap_or_default();
    axes.resize(2, "none".to_string());
    axes[axis] = parsed;
    let both_none = axes.iter().all(|a| a == "none");
    set_marker(
        style,
        CONTAIN_INTRINSIC_SIZE_PROPERTY,
        (!both_none).then(|| axes.join(" ")),
    );
}

/// One `contain-intrinsic-*` axis value: `none`, `<length>` or
/// `auto <length>` (no remembered sizes here, so the length is used).
fn contain_intrinsic_axis(value: &str) -> Option<String> {
    let v = value.trim().to_ascii_lowercase();
    let v = v.strip_prefix("auto").map(str::trim).unwrap_or(&v);
    if v == "none" {
        return Some("none".into());
    }
    parse_px(v).filter(|px| *px >= 0.0).map(|px| px.to_string())
}
pub const TEXT_DECORATION_COLOR_PROPERTY: &str = w3cos_std::inline_text::DECORATION_COLOR;

/// CSSStyleDeclaration — the `element.style` property.
/// Mutable handle that writes directly to the node's Style.
#[derive(Debug, Clone)]
pub struct CSSStyleDeclaration {
    pub inner: Style,
    /// Raw `(property, value)` pairs applied through `set_property`, in order.
    /// Document merges these with stylesheet rules using importance and
    /// inline precedence; raw values retain their priority markers.
    pub inline_declarations: Vec<(String, String)>,
    /// Resolve logical properties to physical ones in `inner` (the shadow of
    /// a cascade declaration does; the declared style does not).
    pub map_logical: bool,
    /// With `map_logical`: also resolve the block axis.
    pub map_block_axis: bool,
    /// The cascade's declaration keeps a shadow of itself that maps logical
    /// properties, created at the first logical declaration.
    pub shadow_logical: bool,
    pub(crate) shadow: Option<Box<CSSStyleDeclaration>>,
}

/// The CSS spelling of a camelCase CSSOM name (`flexGrow` → `flex-grow`), so
/// the property tables list each property once. Kebab-case names and custom
/// properties are returned as they are.
fn css_property_name(name: &str) -> Cow<'_, str> {
    if name == "cssFloat" {
        return Cow::Borrowed("float");
    }
    if name.contains('-') || !name.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Cow::Borrowed(name);
    }
    let mut css = String::with_capacity(name.len() + 4);
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            css.push('-');
        }
        css.push(c.to_ascii_lowercase());
    }
    Cow::Owned(css)
}

/// CSSOM ignores a declaration whose value is not valid for the property.
/// CSS-wide keywords stay valid so `inherit` / `unset` can still reset.
fn invalid_cssom_declaration(name: &str, value: &str) -> bool {
    let keyword = value.trim().to_ascii_lowercase();
    if matches!(
        keyword.as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) {
        return false;
    }
    match name {
        "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style" => {
            parse_border_line_style(value).is_none()
        }
        "text-decoration-color" => keyword != "currentcolor" && Color::from_css(value).is_none(),
        "list-style" => list_style_properties(value).is_none(),
        // A bare number is only a valid `flex-basis` when it is zero, so
        // `flex: 0 0 4` matches no branch of the grammar and is dropped
        // (flexbox_flex-*-unitless-basis WPT).
        "flex" => {
            let parts: Vec<&str> = value.split_whitespace().collect();
            parts.len() == 3 && parts[2].parse::<f32>().is_ok_and(|number| number != 0.0)
        }
        _ => false,
    }
}

impl CSSStyleDeclaration {
    pub fn new() -> Self {
        Self {
            inner: {
                let mut __style = Style::default();
                __style.set_line_height_is_normal(true);
                __style.set_border_styles([Some(w3cos_std::style::BorderLineStyle::None); 4]);
                __style
            },
            inline_declarations: Vec::new(),
            map_logical: false,
            map_block_axis: false,
            shadow_logical: false,
            shadow: None,
        }
    }

    pub fn from_style(mut style: Style) -> Self {
        // Empty HTML defaults use CSS's initial none line style. Preserve
        // legacy native builders that explicitly supplied numeric borders.
        if style.border_styles() == [None; 4]
            && style.border_width() == 0.0
            && [
                style.border_top_width(),
                style.border_right_width(),
                style.border_bottom_width(),
                style.border_left_width(),
            ]
            .into_iter()
            .all(|width| width.is_none_or(|width| width == 0.0))
        {
            style.set_border_styles([Some(w3cos_std::style::BorderLineStyle::None); 4]);
        }
        Self {
            inner: style,
            inline_declarations: Vec::new(),
            map_logical: false,
            map_block_axis: false,
            shadow_logical: false,
            shadow: None,
        }
    }

    /// Replace an existing `top`/`right`/`bottom`/`left` px declaration without
    /// scanning shorthand validity. The first write still takes the full parser.
    /// A value that is not a finite px length, or a duplicate name, falls through.
    fn replace_existing_inset(&mut self, name: &str, value: &str) -> bool {
        if value.contains('!') || !matches!(name, "top" | "right" | "bottom" | "left") {
            return false;
        }
        let mut found = None;
        for (index, (existing, _)) in self.inline_declarations.iter().enumerate() {
            if existing != name {
                continue;
            }
            if found.is_some() {
                return false;
            }
            found = Some(index);
        }
        let Some(index) = found else {
            return false;
        };
        let Some(Dimension::Px(px)) = parse_dimension_checked(value) else {
            return false;
        };
        if !px.is_finite() {
            return false;
        }
        self.inline_declarations[index].1.clear();
        self.inline_declarations[index].1.push_str(value);
        match name {
            "top" => self.inner.set_top(Dimension::Px(px)),
            "right" => self.inner.set_right(Dimension::Px(px)),
            "bottom" => self.inner.set_bottom(Dimension::Px(px)),
            "left" => self.inner.set_left(Dimension::Px(px)),
            _ => return false,
        }
        true
    }

    /// Whether the property is one `map_logical` resolves per writing mode.
    fn is_mapped_logical_property(name: &str) -> bool {
        matches!(
            name,
            "inline-size"
                | "inlineSize"
                | "min-inline-size"
                | "minInlineSize"
                | "max-inline-size"
                | "maxInlineSize"
                | "block-size"
                | "blockSize"
                | "min-block-size"
                | "minBlockSize"
                | "max-block-size"
                | "maxBlockSize"
                | "margin-block-start"
                | "marginBlockStart"
                | "margin-block-end"
                | "marginBlockEnd"
                | "padding-block-start"
                | "paddingBlockStart"
                | "padding-block-end"
                | "paddingBlockEnd"
        )
    }

    pub fn set_property(&mut self, name: &str, value: &str) {
        if NG_LOGICAL_PROPERTIES
            && self.shadow_logical
            && self.shadow.is_none()
            && Self::is_mapped_logical_property(name)
        {
            let mut shadow = self.clone();
            shadow.map_logical = true;
            shadow.map_block_axis = NG_BLOCK_AXIS_LOGICAL_PROPERTIES;
            shadow.shadow_logical = false;
            self.shadow = Some(Box::new(shadow));
        }
        if let Some(shadow) = self.shadow.as_mut() {
            shadow.set_property_unshadowed(name, value);
        }
        self.set_property_unshadowed(name, value);
    }

    /// The physical values the logical properties resolve to, where they
    /// differ from the declared style (see `Style::logical_overrides`).
    pub fn logical_overrides(&self) -> Option<w3cos_std::style::LogicalOverrides> {
        let shadow = self.shadow.as_ref()?;
        let (a, b) = (&self.inner, &shadow.inner);
        let diff = |declared: Dimension, mapped: Dimension| (declared != mapped).then_some(mapped);
        let edge = |declared: Spacing, mapped: Spacing| (declared != mapped).then_some(mapped);
        let mut overrides = w3cos_std::style::LogicalOverrides {
            width: diff(a.width, b.width),
            height: diff(a.height, b.height),
            min_width: diff(a.min_width(), b.min_width()),
            min_height: diff(a.min_height(), b.min_height()),
            max_width: diff(a.max_width(), b.max_width()),
            max_height: diff(a.max_height(), b.max_height()),
            margin: [
                edge(a.margin.top, b.margin.top),
                edge(a.margin.right, b.margin.right),
                edge(a.margin.bottom, b.margin.bottom),
                edge(a.margin.left, b.margin.left),
            ],
            padding: [
                edge(a.padding.top, b.padding.top),
                edge(a.padding.right, b.padding.right),
                edge(a.padding.bottom, b.padding.bottom),
                edge(a.padding.left, b.padding.left),
            ],
            markers: Vec::new(),
        };
        let marker = |properties: &Option<w3cos_std::style::CustomProperties>, key: &str| {
            properties
                .as_ref()
                .and_then(|p| p.get(key))
                .map(str::to_string)
        };
        let mut keys: Vec<&str> = Vec::new();
        for properties in [a.custom_properties(), b.custom_properties()]
            .into_iter()
            .flatten()
        {
            keys.extend(
                properties
                    .keys()
                    .filter(|key| key.starts_with("--w3cos-internal-")),
            );
        }
        keys.sort();
        keys.dedup();
        for key in keys {
            let (declared, mapped) = (
                marker(&a.custom_properties(), key),
                marker(&b.custom_properties(), key),
            );
            if declared != mapped {
                overrides.markers.push((key.to_string(), mapped));
            }
        }
        (overrides != w3cos_std::style::LogicalOverrides::default()).then_some(overrides)
    }

    fn set_property_unshadowed(&mut self, declared_name: &str, value: &str) {
        let name = css_property_name(declared_name);
        let name = name.as_ref();
        if matches!(
            name,
            "align-items"
                | "align-self"
                | "justify-items"
                | "justify-self"
                | "place-items"
                | "place-self"
        ) && value
            .split_whitespace()
            .any(|token| matches!(token.to_ascii_lowercase().as_str(), "safe" | "unsafe"))
        {
            set_marker(
                &mut self.inner,
                OVERFLOW_ALIGNMENT_PROPERTY,
                Some("1".to_string()),
            );
        }
        if self.replace_existing_inset(name, value) {
            return;
        }
        let raw_value = value;
        let (parsed_value, important) = crate::stylesheet::declaration_value_and_importance(value);
        let value = if important { parsed_value } else { value };
        if matches!(
            name,
            "border"
                | "border-top"
                | "border-right"
                | "border-bottom"
                | "border-left"
                | "border-block"
                | "border-inline"
                | "border-inline-start"
                | "border-inline-end"
                | "border-block-start"
                | "border-block-end"
        ) && !valid_border_shorthand_source(value)
        {
            return;
        }
        if name == "line-height" && !is_valid_line_height_value(value) {
            return;
        }
        if !valid_multicol_declaration(name, value) {
            return;
        }
        if name == "tab-size" && !valid_tab_size_declaration(value) {
            return;
        }
        if name == "resize"
            && !matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "none"
                    | "both"
                    | "horizontal"
                    | "vertical"
                    | "block"
                    | "inline"
                    | "initial"
                    | "unset"
            )
        {
            return;
        }
        // An invalid longhand or shorthand is dropped at parse time. Replacing
        // the previous declaration would let a later cascade scan fall through
        // to an older shorthand and undo a winning physical edge or color.
        if invalid_cssom_declaration(name, value) {
            return;
        }
        // An empty custom property write is CSSOM removal: drop the inline
        // declaration so the inherited / author value shows through again.
        if name.starts_with("--") && value.is_empty() {
            self.inline_declarations
                .retain(|(existing, _)| existing != name);
            if let Some(properties) = self.inner.custom_properties_mut().as_mut() {
                properties.remove(name);
            }
            return;
        }
        // CSSOM setProperty replaces an existing declaration of the same name.
        // Appending every write makes animated properties grow without bound
        // and forces later cascade scans to walk the discarded values.
        if let Some(index) = self
            .inline_declarations
            .iter()
            .position(|(existing, _)| existing == declared_name)
        {
            self.inline_declarations[index].1 = raw_value.to_string();
            let mut kept = false;
            self.inline_declarations.retain(|(existing, _)| {
                if existing != declared_name {
                    return true;
                }
                if kept {
                    return false;
                }
                kept = true;
                true
            });
        } else {
            self.inline_declarations
                .push((declared_name.to_string(), raw_value.to_string()));
        }
        if name.starts_with("--") {
            self.inner
                .custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert(name.to_string(), value.to_string());
            return;
        }
        match name {
            "list-style-image" => {
                let value = value.trim();
                if w3cos_std::background::split_top_level(value, ',').len() == 1
                    && w3cos_std::background::is_valid_image_list(value)
                {
                    self.inner
                        .custom_properties_mut()
                        .get_or_insert_with(Default::default)
                        .insert(
                            LIST_IMAGE_PROPERTY.into(),
                            if value.eq_ignore_ascii_case("none") {
                                "none".into()
                            } else {
                                value.into()
                            },
                        );
                }
            }
            "list-style" => {
                if let Some((_, _, image)) = list_style_properties(value) {
                    self.inner
                        .custom_properties_mut()
                        .get_or_insert_with(Default::default)
                        .insert(LIST_IMAGE_PROPERTY.into(), image);
                }
            }
            "display" => {
                let keyword = value.trim().to_ascii_lowercase();
                let custom = self.inner.custom_properties().as_ref();
                let run_in_block = keyword == "run-in"
                    && (custom.is_some_and(|props| props.contains_key(RUN_IN_BLOCK_PROPERTY))
                        || self.inner.display == Display::Block
                            && custom.is_none_or(|props| {
                                !props.contains_key(UNRECOGNIZED_DISPLAY_PROPERTY)
                            }));
                set_marker(
                    &mut self.inner,
                    RUN_IN_BLOCK_PROPERTY,
                    run_in_block.then(|| "1".to_string()),
                );
                self.inner.display = parse_display(value);
                // `inline grid-lanes` is the atomic-inline form of the same
                // container (css-grid-3). It keeps its unrecognized-display
                // marker (legacy keeps `flex`) and also carries the lanes
                // marker, so LayoutNG lays it out as a lane container on a
                // line; the boxes it cannot place there stay on the legacy
                // path through the unrecognized-display gate.
                let keyword = if keyword.split_whitespace().eq(["inline", "grid-lanes"]) {
                    "inline grid-lanes".to_string()
                } else {
                    keyword
                };
                let grid_lanes = keyword == "grid-lanes" || keyword == "inline grid-lanes";
                set_marker(
                    &mut self.inner,
                    UNRECOGNIZED_DISPLAY_PROPERTY,
                    (!css_wide_keyword(&keyword) && !is_known_display(&keyword)).then_some(keyword),
                );
                set_marker(
                    &mut self.inner,
                    GRID_LANES_PROPERTY,
                    grid_lanes.then_some("1".to_string()),
                );
            }
            "flow-tolerance" | "grid-lanes-direction" | "grid-lanes-pack" => {
                let key = match name {
                    "flow-tolerance" => FLOW_TOLERANCE_PROPERTY,
                    "grid-lanes-direction" => GRID_LANES_DIRECTION_PROPERTY,
                    _ => GRID_LANES_PACK_PROPERTY,
                };
                let keyword = value.trim().to_ascii_lowercase();
                set_marker(
                    &mut self.inner,
                    key,
                    (!keyword.is_empty() && !css_wide_keyword(&keyword)).then_some(keyword),
                );
            }
            "position" => self.inner.position = parse_position(value),
            "float" => self.inner.float = parse_float(value),
            "clear" => self.inner.clear = parse_clear(value),

            "flex-direction" => self.inner.set_flex_direction(parse_flex_direction(value)),
            "justify-content" => {
                self.inner.set_justify_content(parse_justify_content(value));
                let keyword = value.trim().to_ascii_lowercase();
                set_marker(
                    &mut self.inner,
                    JUSTIFY_CONTENT_PROPERTY,
                    (!css_wide_keyword(&keyword)).then_some(keyword),
                );
            }
            "align-items" => {
                self.inner.set_align_items(parse_align_items(value));
                let keyword = value.trim().to_ascii_lowercase();
                set_marker(
                    &mut self.inner,
                    ALIGN_ITEMS_KEYWORD_PROPERTY,
                    (!css_wide_keyword(&keyword)).then_some(keyword),
                );
                set_last_baseline(&mut self.inner, "align-items", value);
                set_marker(
                    &mut self.inner,
                    ALIGN_ITEMS_STRETCH_PROPERTY,
                    (value.trim() == "stretch").then(|| "stretch".to_string()),
                );
            }
            "flex-wrap" => {
                // An invalid value is dropped at parse time.
                if let Some(keyword) = normalize_flex_wrap(value) {
                    self.inner.set_flex_wrap(parse_flex_wrap(&keyword));
                    set_marker(
                        &mut self.inner,
                        UNRECOGNIZED_FLEX_WRAP_PROPERTY,
                        (!css_wide_keyword(&keyword) && !is_known_flex_wrap(&keyword))
                            .then_some(keyword),
                    );
                }
            }
            "flex-line-count" => {
                let keyword = value.trim().to_ascii_lowercase();
                if css_wide_keyword(&keyword) {
                    set_marker(&mut self.inner, FLEX_LINE_COUNT_PROPERTY, None);
                } else if let Some(count) = parse_flex_line_count(&keyword) {
                    set_marker(
                        &mut self.inner,
                        FLEX_LINE_COUNT_PROPERTY,
                        Some(count.to_string()),
                    );
                }
            }
            "flex-flow" => {
                // `<'flex-direction'> || <'flex-wrap'>`; an omitted
                // longhand resets to its initial value (row, nowrap).
                if let Some((direction, wrap)) = parse_flex_flow(value) {
                    self.inner.set_flex_direction(direction);
                    self.inner.set_flex_wrap(wrap);
                    set_marker(&mut self.inner, UNRECOGNIZED_FLEX_WRAP_PROPERTY, None);
                }
            }
            "-webkit-box-orient" | "webkit-box-orient" => {
                let keyword = value.trim().to_ascii_lowercase();
                match keyword.as_str() {
                    "vertical" | "block-axis" => set_marker(
                        &mut self.inner,
                        WEBKIT_BOX_ORIENT_PROPERTY,
                        Some("vertical".into()),
                    ),
                    "horizontal" | "inline-axis" => set_marker(
                        &mut self.inner,
                        WEBKIT_BOX_ORIENT_PROPERTY,
                        Some("horizontal".into()),
                    ),
                    _ if css_wide_keyword(&keyword) => {
                        set_marker(&mut self.inner, WEBKIT_BOX_ORIENT_PROPERTY, None)
                    }
                    _ => {}
                }
            }
            "-webkit-line-clamp" | "webkit-line-clamp" => {
                // CSS Overflow 4: `-webkit-line-clamp` is a shorthand for
                // `max-lines`, `block-ellipsis`, and `continue: -webkit-legacy`
                // (clamps only on a vertical `-webkit-box`).
                let keyword = value.trim().to_ascii_lowercase();
                let marker = match keyword.parse::<u32>() {
                    Ok(lines) if lines > 0 => Some(Some(lines.to_string())),
                    _ if keyword == "none" || css_wide_keyword(&keyword) => Some(None),
                    _ => None,
                };
                if let Some(marker) = marker {
                    let continue_mode = marker.as_ref().map(|_| "webkit-legacy");
                    set_line_clamp_longhands(&mut self.inner, marker, continue_mode);
                }
            }
            "continue" => {
                // CSS Overflow 4 `continue` longhand. `collapse` hides
                // content after a definite block-size cap; invalid values
                // keep the previous declaration. `auto` (initial) clears.
                let keyword = value.trim().to_ascii_lowercase();
                if keyword == "collapse" {
                    set_marker(&mut self.inner, CONTINUE_PROPERTY, Some("collapse".into()));
                } else if keyword == "auto" || css_wide_keyword(&keyword) {
                    set_marker(&mut self.inner, CONTINUE_PROPERTY, None);
                }
            }
            "line-clamp" => {
                // CSS Overflow 4: `line-clamp: <integer> | auto` is a
                // shorthand for `max-lines`, `block-ellipsis: auto`, and
                // `continue: collapse` (clamps any block container).
                // `auto` clamps to a definite `max-height` / `height`.
                // Invalid values keep the previous declaration.
                let keyword = value.trim().to_ascii_lowercase();
                let marker = match keyword.parse::<u32>() {
                    Ok(lines) if lines > 0 => Some(Some(lines.to_string())),
                    _ if keyword == "auto" => Some(Some("auto".to_string())),
                    _ if keyword == "none" || css_wide_keyword(&keyword) => Some(None),
                    _ => None,
                };
                if let Some(marker) = marker {
                    let continue_mode = marker.as_ref().map(|_| "collapse");
                    set_line_clamp_longhands(&mut self.inner, marker, continue_mode);
                }
            }
            "flex-grow" => {
                if let Ok(v) = value.parse() {
                    self.inner.set_flex_grow(v)
                }
            }
            "flex-shrink" => {
                if let Ok(v) = value.parse() {
                    self.inner.set_flex_shrink(v)
                }
            }
            "flex" => {
                apply_flex_shorthand(&mut self.inner, value);
                let content = value.split_whitespace().count() > 1
                    && value.split_whitespace().last() == Some("content");
                set_marker(
                    &mut self.inner,
                    FLEX_BASIS_CONTENT_PROPERTY,
                    content.then(|| "1".to_string()),
                );
            }

            // `grid-gap`, `grid-row-gap`, and `grid-column-gap` are the legacy
            // aliases (CSS Box Alignment) that Chrome still parses.
            // `normal` / `initial` / `unset` clear to the initial `normal`
            // (stored as `None`). `inherit` is resolved against the parent in
            // document.rs (`inherit_gap`).
            "gap" | "grid-gap" => {
                let lower = value.trim().to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "normal" | "initial" | "unset" | "revert" | "revert-layer"
                ) {
                    self.inner.set_row_gap(None);
                    self.inner.set_column_gap(None);
                    self.inner.set_gap(0.0);
                    update_percent_gap(&mut self.inner, Some(false), Some(false));
                    set_marker(&mut self.inner, ROW_GAP_PERCENT_PROPERTY, None);
                    set_marker(&mut self.inner, COLUMN_GAP_PERCENT_PROPERTY, None);
                } else if lower == "inherit" {
                    // Parent copy happens in `inherit_gap`.
                } else {
                    let parts = split_css_whitespace(value);
                    let row_pct = parts.first().is_some_and(|part| part.contains('%'));
                    let column_pct = parts
                        .get(1)
                        .map(|part| part.contains('%'))
                        .unwrap_or(row_pct);
                    update_percent_gap(&mut self.inner, Some(row_pct), Some(column_pct));
                    if let Some(row) = parts.first() {
                        let column = parts.get(1).unwrap_or(row);
                        update_percent_gap_values(&mut self.inner, Some(row), Some(column));
                    }
                    if let Some(v) = parts.first().and_then(|part| parse_px(part)) {
                        self.inner.set_row_gap(Some(v));
                        self.inner.set_column_gap(Some(
                            parts.get(1).and_then(|part| parse_px(part)).unwrap_or(v),
                        ));
                        self.inner.set_gap(v);
                    }
                }
            }
            "row-gap" | "grid-row-gap" => {
                let lower = value.trim().to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "normal" | "initial" | "unset" | "revert" | "revert-layer"
                ) {
                    self.inner.set_row_gap(None);
                    update_percent_gap(&mut self.inner, Some(false), None);
                    set_marker(&mut self.inner, ROW_GAP_PERCENT_PROPERTY, None);
                } else if lower != "inherit" {
                    update_percent_gap(&mut self.inner, Some(value.contains('%')), None);
                    update_percent_gap_values(&mut self.inner, Some(value), None);
                    self.inner.set_row_gap(parse_px(value));
                }
            }
            "column-gap" | "grid-column-gap" => {
                let lower = value.trim().to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "normal" | "initial" | "unset" | "revert" | "revert-layer"
                ) {
                    self.inner.set_column_gap(None);
                    update_percent_gap(&mut self.inner, None, Some(false));
                    set_marker(&mut self.inner, COLUMN_GAP_PERCENT_PROPERTY, None);
                } else if lower != "inherit" {
                    update_percent_gap(&mut self.inner, None, Some(value.contains('%')));
                    update_percent_gap_values(&mut self.inner, None, Some(value));
                    self.inner.set_column_gap(parse_px(value));
                }
            }
            "column-width" => {
                if let Some(width) = parse_column_width(value) {
                    self.inner.set_column_width(width);
                }
            }
            "column-count" => {
                if let Some(count) = parse_column_count(value) {
                    self.inner.set_column_count(count);
                }
            }
            "column-fill" => {
                if let Some(fill) = parse_column_fill(value) {
                    self.inner.set_column_fill(fill);
                }
            }
            "break-before" | "page-break-before" => {
                if let Some(keyword) = parse_break_before(value) {
                    set_marker(&mut self.inner, BREAK_BEFORE_PROPERTY, Some(keyword));
                }
            }
            "scroll-target-group" => match value.trim().to_ascii_lowercase().as_str() {
                "auto" => set_marker(
                    &mut self.inner,
                    SCROLL_TARGET_GROUP_PROPERTY,
                    Some("auto".into()),
                ),
                "none" | "initial" | "unset" => {
                    set_marker(&mut self.inner, SCROLL_TARGET_GROUP_PROPERTY, None)
                }
                _ => {}
            },
            "scroll-marker-group" => {
                if let Some(group) = parse_scroll_marker_group(value) {
                    self.inner.set_scroll_marker_group(group);
                }
            }
            "columns" => {
                if let Some((width, count)) = parse_columns(value) {
                    self.inner.set_column_width(width);
                    self.inner.set_column_count(count);
                    // A later shorthand resets its longhands. Updating the
                    // shorthand in its original slot would leave an earlier
                    // `column-count` winning when the cascade is replayed.
                    self.promote_shorthand(
                        declared_name,
                        &["column-width", "columnWidth", "column-count", "columnCount"],
                    );
                }
            }
            "border-spacing" => {
                self.inner
                    .custom_properties_mut()
                    .get_or_insert_with(Default::default)
                    .insert(
                        "--w3cos-internal-border-spacing-source".to_string(),
                        value.trim().to_string(),
                    );
                let values: Vec<f32> = split_css_whitespace(value)
                    .into_iter()
                    .filter_map(|part| parse_px(&part))
                    .filter(|value| *value >= 0.0)
                    .collect();
                if value.trim().eq_ignore_ascii_case("initial") {
                    self.inner.set_border_spacing_x(0.0);
                    self.inner.set_border_spacing_y(0.0);
                } else if let Some(x) = values.first().copied() {
                    self.inner.set_border_spacing_x(x);
                    self.inner
                        .set_border_spacing_y(values.get(1).copied().unwrap_or(x));
                }
            }
            "border-collapse" => {
                self.inner
                    .set_border_collapse(value.trim().eq_ignore_ascii_case("collapse"));
            }
            "table-layout" => {
                self.inner
                    .set_table_layout_fixed(value.trim().eq_ignore_ascii_case("fixed"));
            }
            "empty-cells" => {
                self.inner
                    .set_empty_cells_hide(value.trim().eq_ignore_ascii_case("hide"));
            }
            "caption-side" => {
                self.inner
                    .set_caption_side_bottom(value.trim().eq_ignore_ascii_case("bottom"));
            }
            "padding" => {
                if let Some(edges) = parse_padding_shorthand(value) {
                    self.inner.padding = edges
                }
            }
            "padding-top" => {
                if let Some(v) = parse_padding_spacing(value) {
                    self.inner.padding.top = v
                }
            }
            "padding-right" => {
                if let Some(v) = parse_padding_spacing(value) {
                    self.inner.padding.right = v
                }
            }
            "padding-bottom" => {
                if let Some(v) = parse_padding_spacing(value) {
                    self.inner.padding.bottom = v
                }
            }
            "padding-left" => {
                if let Some(v) = parse_padding_spacing(value) {
                    self.inner.padding.left = v
                }
            }
            "padding-inline" => {
                let values = split_css_whitespace(value);
                if let Some(start) = values
                    .first()
                    .and_then(|value| parse_padding_spacing(value))
                {
                    let end = values
                        .get(1)
                        .and_then(|value| parse_padding_spacing(value))
                        .unwrap_or(start);
                    self.inner.padding.left = start;
                    self.inner.padding.right = end;
                }
            }
            "padding-inline-start" => {
                if let Some(v) = parse_padding_spacing(value) {
                    self.inner.padding.left = v
                }
            }
            "padding-inline-end" => {
                if let Some(v) = parse_padding_spacing(value) {
                    self.inner.padding.right = v
                }
            }
            "padding-block" => {
                let values = split_css_whitespace(value);
                if let Some(start) = values
                    .first()
                    .and_then(|value| parse_padding_spacing(value))
                {
                    let end = values
                        .get(1)
                        .and_then(|value| parse_padding_spacing(value))
                        .unwrap_or(start);
                    self.inner.padding.top = start;
                    self.inner.padding.bottom = end;
                }
            }
            "margin" => {
                if let Some(edges) = parse_margin_shorthand(value) {
                    self.inner.margin = edges
                }
            }
            "margin-top" => {
                if let Some(v) = parse_margin_spacing(value) {
                    self.inner.margin.top = v
                }
            }
            "margin-right" => {
                if let Some(v) = parse_margin_spacing(value) {
                    self.inner.margin.right = v
                }
            }
            "margin-bottom" => {
                if let Some(v) = parse_margin_spacing(value) {
                    self.inner.margin.bottom = v
                }
            }
            "margin-left" => {
                if let Some(v) = parse_margin_spacing(value) {
                    self.inner.margin.left = v
                }
            }
            "margin-inline" => {
                let values = split_css_whitespace(value);
                if let Some(start) = values.first().and_then(|value| parse_margin_spacing(value)) {
                    let end = values
                        .get(1)
                        .and_then(|value| parse_margin_spacing(value))
                        .unwrap_or(start);
                    self.inner.margin.left = start;
                    self.inner.margin.right = end;
                }
            }
            "margin-inline-start" => {
                if let Some(v) = parse_margin_spacing(value) {
                    self.inner.margin.left = v
                }
            }
            "margin-inline-end" => {
                if let Some(v) = parse_margin_spacing(value) {
                    self.inner.margin.right = v
                }
            }
            // The block axis follows the writing mode (CSS Writing Modes):
            // block-start is the top edge in horizontal-tb, the right edge in
            // vertical-rl / sideways-rl and the left edge in vertical-lr /
            // sideways-lr. Layout only models the horizontal box, but the
            // edge sizes themselves are the same in every mode.
            "margin-block-start" if self.map_logical && self.map_block_axis => {
                if let Some(v) = parse_margin_spacing(value) {
                    match self.inner.writing_mode().block_start_side() {
                        PhysicalSide::Top => self.inner.margin.top = v,
                        PhysicalSide::Right => self.inner.margin.right = v,
                        PhysicalSide::Left => self.inner.margin.left = v,
                    }
                }
            }
            "margin-block-end" if self.map_logical && self.map_block_axis => {
                if let Some(v) = parse_margin_spacing(value) {
                    match self.inner.writing_mode().block_start_side() {
                        PhysicalSide::Top => self.inner.margin.bottom = v,
                        PhysicalSide::Right => self.inner.margin.left = v,
                        PhysicalSide::Left => self.inner.margin.right = v,
                    }
                }
            }
            "padding-block-start" if self.map_logical && self.map_block_axis => {
                if let Some(v) = parse_padding_spacing(value) {
                    match self.inner.writing_mode().block_start_side() {
                        PhysicalSide::Top => self.inner.padding.top = v,
                        PhysicalSide::Right => self.inner.padding.right = v,
                        PhysicalSide::Left => self.inner.padding.left = v,
                    }
                }
            }
            "padding-block-end" if self.map_logical && self.map_block_axis => {
                if let Some(v) = parse_padding_spacing(value) {
                    match self.inner.writing_mode().block_start_side() {
                        PhysicalSide::Top => self.inner.padding.bottom = v,
                        PhysicalSide::Right => self.inner.padding.left = v,
                        PhysicalSide::Left => self.inner.padding.right = v,
                    }
                }
            }
            "margin-block" => {
                let values = split_css_whitespace(value);
                if let Some(start) = values.first().and_then(|value| parse_margin_spacing(value)) {
                    let end = values
                        .get(1)
                        .and_then(|value| parse_margin_spacing(value))
                        .unwrap_or(start);
                    self.inner.margin.top = start;
                    self.inner.margin.bottom = end;
                }
            }

            "box-sizing" => self.inner.set_box_sizing(if value.trim() == "border-box" {
                BoxSizing::BorderBox
            } else {
                BoxSizing::ContentBox
            }),
            "inline-size" | "min-inline-size" | "max-inline-size" | "block-size"
            | "min-block-size" | "max-block-size" => {
                // In horizontal-tb the logical axes are the physical ones
                // (inline-size is width, block-size is height) and the
                // property takes the physical value grammar, keywords
                // included. Other writing modes are not modelled by layout:
                // the size is only recorded so layout can tell the box is
                // sized by something it ignores.
                let horizontal = self.map_logical
                    && self.inner.writing_mode().is_horizontal()
                    && (self.map_block_axis || !name.contains("block"));
                if horizontal {
                    let physical = name
                        .replace("inline-size", "width")
                        .replace("block-size", "height");
                    // The CSSOM declaration list keeps the logical name only:
                    // an extra physical entry would be replayed by the
                    // cascade even where the element turns out to be vertical.
                    let declarations = self.inline_declarations.clone();
                    self.set_property(&physical, raw_value);
                    self.inline_declarations = declarations;
                    return;
                }
                let keyword = value.trim().to_ascii_lowercase();
                // An intrinsic keyword on an inline size is the same keyword
                // on the physical width in horizontal-tb, which the width
                // keyword path already resolves.
                let intrinsic = is_intrinsic_size_keyword(&keyword);
                let physical = name
                    .strip_suffix("inline-size")
                    .filter(|_| intrinsic)
                    .map(|prefix| format!("{prefix}width"));
                // In the block axis the intrinsic keywords behave as the
                // property's initial value for non-replaced boxes, which is
                // what the unresolved block size already means here.
                let initial =
                    matches!(keyword.as_str(), "" | "auto" | "none" | "initial" | "unset")
                        || (intrinsic && name.ends_with("block-size"));
                set_marker(
                    &mut self.inner,
                    &format!("{LOGICAL_SIZE_PROPERTY_PREFIX}{name}"),
                    (!initial && physical.is_none()).then(|| keyword.clone()),
                );
                if let Some(physical) = physical {
                    self.set_property(&physical, raw_value);
                }
            }
            "width" => {
                if is_stretch_keyword(value) {
                    self.inner.width = Dimension::Auto;
                    set_marker(&mut self.inner, WIDTH_KEYWORD_PROPERTY, None);
                    set_stretch(&mut self.inner, "w", true);
                } else if let Some(keyword) = inline_size_keyword(value) {
                    self.inner.width = Dimension::Auto;
                    set_marker(&mut self.inner, WIDTH_KEYWORD_PROPERTY, Some(keyword));
                } else if is_intrinsic_size_keyword(&value.trim().to_ascii_lowercase()) {
                    // An invalid fit-content() argument drops the declaration.
                } else if let Some((width, max_width)) = parse_min_percent_and_fixed(value) {
                    self.inner.width = width;
                    self.inner.set_max_width(max_width);
                    set_marker(&mut self.inner, WIDTH_KEYWORD_PROPERTY, None);
                } else if let Some(width) = parse_size_calc(value).or_else(|| {
                    parse_dimension_checked(value).filter(dimension_is_non_negative_or_auto)
                }) {
                    self.inner.width = width;
                    set_marker(&mut self.inner, WIDTH_KEYWORD_PROPERTY, None);
                }
            }
            "height" => {
                let keyword = value.trim().to_ascii_lowercase();
                if is_stretch_keyword(value) {
                    self.inner.height = Dimension::Auto;
                    set_marker(&mut self.inner, HEIGHT_KEYWORD_PROPERTY, None);
                    set_stretch(&mut self.inner, "h", true);
                } else if is_intrinsic_size_keyword(&keyword) {
                    // Block-axis intrinsic keywords behave as `auto`; an
                    // earlier fixed height does not survive them.
                    self.inner.height = Dimension::Auto;
                    set_marker(&mut self.inner, HEIGHT_KEYWORD_PROPERTY, Some(keyword));
                } else if let Some((height, max_height)) = parse_min_percent_and_fixed(value) {
                    self.inner.height = height;
                    self.inner.set_max_height(max_height);
                    set_marker(&mut self.inner, HEIGHT_KEYWORD_PROPERTY, None);
                } else if let Some(height) = parse_size_calc(value).or_else(|| {
                    parse_dimension_checked(value).filter(dimension_is_non_negative_or_auto)
                }) {
                    self.inner.height = height;
                    set_marker(&mut self.inner, HEIGHT_KEYWORD_PROPERTY, None);
                }
            }
            "min-width" => {
                if is_stretch_keyword(value) {
                    self.inner.set_min_width(Dimension::Auto);
                    set_marker(&mut self.inner, MIN_WIDTH_KEYWORD_PROPERTY, None);
                    set_stretch(&mut self.inner, "minw", true);
                } else if let Some(keyword) = inline_size_keyword(value) {
                    self.inner.set_min_width(Dimension::Auto);
                    set_marker(&mut self.inner, MIN_WIDTH_KEYWORD_PROPERTY, Some(keyword));
                } else if is_intrinsic_size_keyword(&value.trim().to_ascii_lowercase()) {
                } else if let Some(value) = parse_size_calc(value).or_else(|| {
                    parse_dimension_checked(value).filter(dimension_is_non_negative_or_auto)
                }) {
                    self.inner.set_min_width(value);
                    set_marker(&mut self.inner, MIN_WIDTH_KEYWORD_PROPERTY, None);
                }
            }
            "min-height" => {
                let keyword = value.trim().to_ascii_lowercase();
                if is_stretch_keyword(value) {
                    self.inner.set_min_height(Dimension::Auto);
                    set_marker(&mut self.inner, MIN_HEIGHT_KEYWORD_PROPERTY, None);
                    set_stretch(&mut self.inner, "minh", true);
                } else if is_intrinsic_size_keyword(&keyword) {
                    self.inner.set_min_height(Dimension::Auto);
                    set_marker(&mut self.inner, MIN_HEIGHT_KEYWORD_PROPERTY, Some(keyword));
                } else if let Some(value) = parse_size_calc(value).or_else(|| {
                    parse_dimension_checked(value).filter(dimension_is_non_negative_or_auto)
                }) {
                    self.inner.set_min_height(value);
                    set_marker(&mut self.inner, MIN_HEIGHT_KEYWORD_PROPERTY, None);
                }
            }
            "max-width" => {
                if is_stretch_keyword(value) {
                    self.inner.set_max_width(Dimension::Auto);
                    set_marker(&mut self.inner, MAX_WIDTH_KEYWORD_PROPERTY, None);
                    set_stretch(&mut self.inner, "maxw", true);
                } else if let Some(keyword) = inline_size_keyword(value) {
                    self.inner.set_max_width(Dimension::Auto);
                    set_marker(&mut self.inner, MAX_WIDTH_KEYWORD_PROPERTY, Some(keyword));
                } else if value.trim().eq_ignore_ascii_case("none") {
                    self.inner.set_max_width(Dimension::Auto);
                    set_marker(&mut self.inner, MAX_WIDTH_KEYWORD_PROPERTY, None);
                } else if let Some(value) = parse_size_calc(value).or_else(|| {
                    parse_dimension_checked(value).filter(dimension_is_non_negative_or_auto)
                }) {
                    self.inner.set_max_width(value);
                    set_marker(&mut self.inner, MAX_WIDTH_KEYWORD_PROPERTY, None);
                }
            }
            "max-height" => {
                let keyword = value.trim().to_ascii_lowercase();
                if is_stretch_keyword(value) {
                    self.inner.set_max_height(Dimension::Auto);
                    set_marker(&mut self.inner, MAX_HEIGHT_KEYWORD_PROPERTY, None);
                    set_stretch(&mut self.inner, "maxh", true);
                } else if is_intrinsic_size_keyword(&keyword) {
                    self.inner.set_max_height(Dimension::Auto);
                    set_marker(&mut self.inner, MAX_HEIGHT_KEYWORD_PROPERTY, Some(keyword));
                } else if value.trim().eq_ignore_ascii_case("none") {
                    self.inner.set_max_height(Dimension::Auto);
                    set_marker(&mut self.inner, MAX_HEIGHT_KEYWORD_PROPERTY, None);
                } else if let Some(value) = parse_size_calc(value).or_else(|| {
                    parse_dimension_checked(value).filter(dimension_is_non_negative_or_auto)
                }) {
                    self.inner.set_max_height(value);
                    set_marker(&mut self.inner, MAX_HEIGHT_KEYWORD_PROPERTY, None);
                }
            }
            "object-fit" => {
                // Not painted yet; the marker lets layout keep the natural
                // box of a fitted image instead of stretching it.
                let keyword = value.trim().to_ascii_lowercase();
                let fitted = !matches!(keyword.as_str(), "" | "fill" | "initial");
                set_marker(
                    &mut self.inner,
                    "--w3cos-internal-object-fit",
                    fitted.then_some(keyword),
                );
            }
            "aspect-ratio" => {
                if let Some(ratio) = parse_aspect_ratio(value) {
                    set_marker(
                        &mut self.inner,
                        ASPECT_RATIO_PROPERTY,
                        ratio.map(|(ratio, _)| ratio.to_string()),
                    );
                    set_marker(
                        &mut self.inner,
                        ASPECT_RATIO_AUTO_PROPERTY,
                        ratio.and_then(|(_, auto)| auto.then(|| "1".to_string())),
                    );
                }
            }

            "top" => self.inner.set_top(parse_dimension(value)),
            "right" => self.inner.set_right(parse_dimension(value)),
            "bottom" => self.inner.set_bottom(parse_dimension(value)),
            "left" => self.inner.set_left(parse_dimension(value)),
            "inset" => {
                let values: Vec<Dimension> =
                    value.split_whitespace().map(parse_dimension).collect();
                if let Some((top, right, bottom, left)) = match values.as_slice() {
                    [all] => Some((*all, *all, *all, *all)),
                    [vertical, horizontal] => {
                        Some((*vertical, *horizontal, *vertical, *horizontal))
                    }
                    [top, horizontal, bottom] => Some((*top, *horizontal, *bottom, *horizontal)),
                    [top, right, bottom, left] => Some((*top, *right, *bottom, *left)),
                    _ => None,
                } {
                    self.inner.set_top(top);
                    self.inner.set_right(right);
                    self.inner.set_bottom(bottom);
                    self.inner.set_left(left);
                }
            }
            "z-index" => {
                if value.trim().eq_ignore_ascii_case("auto") {
                    self.inner.set_z_index(0);
                    if let Some(properties) = self.inner.custom_properties_mut().as_mut() {
                        properties.remove("--w3cos-internal-z-index-specified");
                    }
                } else if let Some(v) = parse_css_integer_clamped(value) {
                    self.inner.set_z_index(v);
                    self.inner
                        .custom_properties_mut()
                        .get_or_insert_with(Default::default)
                        .insert(
                            "--w3cos-internal-z-index-specified".to_string(),
                            "true".to_string(),
                        );
                }
            }

            "overflow" => {
                let tokens: Vec<&str> = value.split_whitespace().collect();
                if tokens.len() == 2 && tokens.iter().all(|token| is_overflow_keyword(token)) {
                    let (x, clip_x) = parse_overflow_axis(tokens[0]);
                    let (y, clip_y) = parse_overflow_axis(tokens[1]);
                    self.inner.set_overflow(x);
                    self.inner.set_overflow_x(Some(x));
                    self.inner.set_overflow_y(Some(y));
                    self.inner.set_overflow_clip_x(clip_x);
                    self.inner.set_overflow_clip_y(clip_y);
                } else if tokens.len() <= 1 {
                    let (overflow, clip) = parse_overflow_axis(value);
                    self.inner.set_overflow(overflow);
                    if clip || self.inner.overflow_clip_x() || self.inner.overflow_clip_y() {
                        self.inner.set_overflow_x(None);
                        self.inner.set_overflow_y(None);
                    }
                    self.inner.set_overflow_clip_x(clip);
                    self.inner.set_overflow_clip_y(clip);
                }
            }
            "overflow-clip-margin" => {
                if let Some(margin) = parse_overflow_clip_margin(value) {
                    self.inner.set_overflow_clip_margin(margin);
                }
            }
            "resize" => {
                let value = value.trim().to_ascii_lowercase();
                self.inner
                    .custom_properties_mut()
                    .get_or_insert_with(Default::default)
                    .insert(
                        RESIZE_PROPERTY.into(),
                        if matches!(value.as_str(), "initial" | "unset") {
                            "none".into()
                        } else {
                            value
                        },
                    );
            }
            "clip" => {
                if let Some(clip) = parse_clip(value) {
                    self.inner.set_clip(clip);
                }
            }
            "overflow-x" => {
                let (overflow, clip) = parse_overflow_axis(value);
                self.inner.set_overflow_x(Some(overflow));
                self.inner.set_overflow_clip_x(clip);
            }
            "overflow-y" => {
                let (overflow, clip) = parse_overflow_axis(value);
                self.inner.set_overflow_y(Some(overflow));
                self.inner.set_overflow_clip_y(clip);
            }
            "overflow-anchor" => self
                .inner
                .set_overflow_anchor(!value.trim().eq_ignore_ascii_case("none")),

            "background-color" => {
                if let Some(color) = Color::from_css(value) {
                    self.inner.background = color;
                }
            }
            "background-image" => {
                if value.trim().eq_ignore_ascii_case("none") {
                    self.inner.set_background_image(None);
                } else if w3cos_std::background::is_valid_image_list(value) {
                    self.inner
                        .set_background_image(Some(value.trim().to_string()));
                }
            }
            "background-size" => self
                .inner
                .set_background_size(css_background_value(value, "auto")),
            "background-position" => self
                .inner
                .set_background_position(css_background_value(value, "0% 0%")),
            "background-repeat" => self
                .inner
                .set_background_repeat(css_background_value(value, "repeat")),
            "background-origin" => self
                .inner
                .set_background_origin(css_background_value(value, "padding-box")),
            "background-clip" => self
                .inner
                .set_background_clip(css_background_value(value, "border-box")),
            "background-attachment" => self
                .inner
                .set_background_attachment(css_background_value(value, "scroll")),
            "background-blend-mode" => self
                .inner
                .set_background_blend_mode(css_background_value(value, "normal")),
            "background" => {
                apply_background_shorthand(&mut self.inner, value);
            }
            "color" => {
                if let Some(color) = Color::from_css(value) {
                    self.inner.color = color;
                    self.inner.set_color_rgba(Color::fractional_css_rgba(value));
                }
            }
            "font-size" => {
                // A negative size is invalid, so it is dropped and the previous
                // declaration in the same rule survives (`font-size-123`).
                if !is_negative_font_size_value(value)
                    && let Some(v) =
                        absolute_font_size_keyword_px(value, self.inner.font_family.as_deref())
                            .or_else(|| parse_px(value))
                {
                    self.inner.font_size = v
                }
            }
            "font" => apply_font_shorthand(&mut self.inner, value),
            "font-weight" => {
                // An out-of-range weight is invalid, so the declaration is
                // dropped and the element inherits instead
                // (`font-matching-rule-009`). `bolder` and `lighter` are
                // relative to the parent, which `set_property` cannot see, so
                // the cascade resolves them after the parent is known.
                if is_valid_font_weight_value(value) {
                    match value.trim().to_ascii_lowercase().as_str() {
                        "normal" => self.inner.font_weight = 400,
                        "bold" => self.inner.font_weight = 700,
                        "bolder" | "lighter" => {}
                        _ => {
                            if let Ok(v) = value.trim().parse::<f32>()
                                && v.is_finite()
                                && (1.0..=1000.0).contains(&v)
                            {
                                self.inner.font_weight = v.round() as u16;
                            }
                        }
                    }
                }
            }
            "border-radius" => {
                let values = split_css_whitespace(value)
                    .iter()
                    .filter_map(|part| parse_px(part))
                    .collect::<Vec<_>>();
                if let Some([top_left, top_right, bottom_right, bottom_left]) =
                    expand_border_radius(&values)
                {
                    self.inner.set_border_radius(top_left);
                    self.inner.set_border_top_left_radius(Some(top_left));
                    self.inner.set_border_top_right_radius(Some(top_right));
                    self.inner
                        .set_border_bottom_right_radius(Some(bottom_right));
                    self.inner.set_border_bottom_left_radius(Some(bottom_left));
                }
            }
            "border-width" => {
                if let Some([top, right, bottom, left]) = parse_border_width_edges(value) {
                    self.inner.set_border_width(top);
                    self.inner.set_border_top_width(Some(top));
                    self.inner.set_border_right_width(Some(right));
                    self.inner.set_border_bottom_width(Some(bottom));
                    self.inner.set_border_left_width(Some(left));
                }
            }
            "border-top-width" => {
                if let Some(width) = parse_border_width(value) {
                    self.inner.set_border_top_width(Some(width));
                }
            }
            "border-right-width" => {
                if let Some(width) = parse_border_width(value) {
                    self.inner.set_border_right_width(Some(width));
                }
            }
            "border-bottom-width" => {
                if let Some(width) = parse_border_width(value) {
                    self.inner.set_border_bottom_width(Some(width));
                }
            }
            "border-left-width" => {
                if let Some(width) = parse_border_width(value) {
                    self.inner.set_border_left_width(Some(width));
                }
            }
            "border-top-style"
            | "border-right-style"
            | "border-bottom-style"
            | "border-left-style" => {
                if let Some(visible) = parse_border_style_visibility(value) {
                    let edge = if name.contains("top") {
                        0
                    } else if name.contains("right") {
                        1
                    } else if name.contains("bottom") {
                        2
                    } else {
                        3
                    };
                    let widths = [
                        self.inner.border_top_width(),
                        self.inner.border_right_width(),
                        self.inner.border_bottom_width(),
                        self.inner.border_left_width(),
                    ];
                    let width = if visible {
                        self.declared_side_border_width(edge)
                            .or(widths[edge].filter(|width| *width > 0.0))
                            .unwrap_or(3.0)
                    } else {
                        0.0
                    };
                    match edge {
                        0 => self.inner.set_border_top_width(Some(width)),
                        1 => self.inner.set_border_right_width(Some(width)),
                        2 => self.inner.set_border_bottom_width(Some(width)),
                        _ => self.inner.set_border_left_width(Some(width)),
                    }
                }
            }
            "border-style" => {
                if let Some(edges) = parse_border_style_edges(value) {
                    let widths: [f32; 4] = std::array::from_fn(|side| {
                        self.declared_side_border_width(side).unwrap_or(3.0)
                    });
                    self.inner
                        .set_border_width(if edges.into_iter().any(|visible| visible) {
                            widths[0]
                        } else {
                            0.0
                        });
                    self.inner
                        .set_border_top_width(Some(if edges[0] { widths[0] } else { 0.0 }));
                    self.inner
                        .set_border_right_width(Some(if edges[1] { widths[1] } else { 0.0 }));
                    self.inner.set_border_bottom_width(Some(if edges[2] {
                        widths[2]
                    } else {
                        0.0
                    }));
                    self.inner
                        .set_border_left_width(Some(if edges[3] { widths[3] } else { 0.0 }));
                }
            }
            "border-inline-width" => {
                let values = split_css_whitespace(value);
                if let Some(start) = values.first().and_then(|value| parse_border_width(value)) {
                    self.inner.set_border_left_width(Some(start));
                    self.inner.set_border_right_width(Some(
                        values
                            .get(1)
                            .and_then(|value| parse_border_width(value))
                            .unwrap_or(start),
                    ));
                }
            }
            "border-color" => {
                if let Some([top, right, bottom, left]) = parse_border_color_edges(value) {
                    self.inner.set_border_color(top);
                    self.inner.set_border_top_color(Some(top));
                    self.inner.set_border_right_color(Some(right));
                    self.inner.set_border_bottom_color(Some(bottom));
                    self.inner.set_border_left_color(Some(left));
                }
            }
            "border-top-color" => self.inner.set_border_top_color(Color::from_css(value)),
            "border-right-color" => self.inner.set_border_right_color(Color::from_css(value)),
            "border-bottom-color" => self.inner.set_border_bottom_color(Color::from_css(value)),
            "border-left-color" => self.inner.set_border_left_color(Color::from_css(value)),
            "border" => apply_border_shorthand(&mut self.inner, value),
            "border-top" => apply_border_side_shorthand(&mut self.inner, value, BorderSide::Top),
            "border-right" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Right)
            }
            "border-bottom" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Bottom)
            }
            "border-left" => apply_border_side_shorthand(&mut self.inner, value, BorderSide::Left),
            // The two-sided logical shorthands set both edges of the axis
            // (horizontal-tb mapping, like the -start/-end longhands).
            "border-block" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Top);
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Bottom);
            }
            "border-inline" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Left);
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Right);
            }
            "border-inline-start" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Left)
            }
            "border-inline-end" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Right)
            }
            "border-block-start" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Top)
            }
            "border-block-end" => {
                apply_border_side_shorthand(&mut self.inner, value, BorderSide::Bottom)
            }
            "opacity" => {
                if let Ok(v) = value.parse() {
                    self.inner.opacity = v
                }
            }

            // Box shadow: "offsetX offsetY blur spread color", comma-separated.
            "box-shadow" => {
                let shadows = parse_box_shadow_list(value);
                self.inner.set_box_shadow(shadows.first().copied());
                self.inner
                    .set_box_shadows(shadows.get(1..).unwrap_or(&[]).to_vec());
            }
            "backdrop-filter" => {
                self.inner.set_backdrop_blur(parse_backdrop_blur(value));
            }
            "text-shadow" => {
                self.inner.set_text_shadows(parse_text_shadow_list(value));
            }

            // Transform
            "transform" => {
                self.inner.set_transform(parse_transform(value));
                // LayoutNG only: percentages resolve against the border box,
                // known after layout (paint reads the marker).
                let percent = crate::document::layout_ng_requested()
                    .then(|| parse_translate_percent(value))
                    .flatten();
                set_marker(&mut self.inner, TRANSLATE_PERCENT_PROPERTY, percent);
            }

            // Compositor hints (standard CSS — UA picks GPU/CPU internally)
            "will-change" => {
                self.inner.set_will_change(WillChange::from_css(value));
            }
            "contain" => {
                self.inner.set_contain(Contain::from_css(value));
                let size = value
                    .split_ascii_whitespace()
                    .any(|token| matches!(token.to_ascii_lowercase().as_str(), "size" | "strict"));
                set_marker(
                    &mut self.inner,
                    SIZE_CONTAINMENT_PROPERTY,
                    size.then(|| "1".to_string()),
                );
            }
            "contain-intrinsic-size" => {
                let v = value.trim().to_ascii_lowercase();
                // Split "[auto] <a> [auto] <b>" into per-axis values.
                let mut axes = Vec::new();
                let mut auto = false;
                for token in v.split_ascii_whitespace() {
                    if token == "auto" {
                        auto = true;
                        continue;
                    }
                    axes.push(if auto {
                        format!("auto {token}")
                    } else {
                        token.to_string()
                    });
                    auto = false;
                }
                let parsed: Option<Vec<String>> = axes
                    .iter()
                    .map(|axis| contain_intrinsic_axis(axis))
                    .collect();
                match parsed.as_deref() {
                    Some([both]) => set_marker(
                        &mut self.inner,
                        CONTAIN_INTRINSIC_SIZE_PROPERTY,
                        (both != "none").then(|| format!("{both} {both}")),
                    ),
                    Some([w, h]) => set_marker(
                        &mut self.inner,
                        CONTAIN_INTRINSIC_SIZE_PROPERTY,
                        Some(format!("{w} {h}")),
                    ),
                    _ => {}
                }
            }
            // The longhands. Logical names map to the physical axes of
            // horizontal-tb, the only writing mode the cascade models.
            "contain-intrinsic-width" | "contain-intrinsic-inline-size" => {
                set_contain_intrinsic_axis(&mut self.inner, 0, value);
            }
            "contain-intrinsic-height" | "contain-intrinsic-block-size" => {
                set_contain_intrinsic_axis(&mut self.inner, 1, value);
            }
            "filter" => {
                let v = value.trim();
                if v.is_empty() || v.eq_ignore_ascii_case("none") {
                    self.inner.set_filter(None);
                } else {
                    self.inner.set_filter(Some(v.to_string()));
                }
            }

            // Transition: "property duration easing"
            "transition" => {
                self.inner.set_transition(parse_transition(value));
            }

            "transition-delay" => {
                if let Some(transition) = self.inner.transition_mut().as_mut()
                    && let Some(delay_ms) = parse_time_ms(value)
                {
                    transition.delay_ms = delay_ms;
                }
            }

            // Animation shorthand and the longhand used by browser pages.
            "animation" => self.inner.set_animation(parse_animation(value)),
            // Longhands (CSS Animations 1 §4). A longhand without a prior
            // shorthand creates the animation with initial values; with a
            // name of `none` it stays inert.
            "animation-delay" => {
                if let Some(delay_ms) = parse_signed_time_ms(value) {
                    animation_longhand(&mut self.inner.animation_mut()).delay_ms = delay_ms;
                }
            }
            "animation-name" => {
                let name = value.trim();
                if !name.is_empty() {
                    animation_longhand(&mut self.inner.animation_mut()).name = name.to_string();
                }
            }
            "animation-duration" => {
                if let Some(duration_ms) = parse_time_ms(value) {
                    animation_longhand(&mut self.inner.animation_mut()).duration_ms = duration_ms;
                }
            }
            "animation-timing-function" => {
                if let Some(easing) = parse_easing(value.trim()) {
                    animation_longhand(&mut self.inner.animation_mut()).easing = easing;
                }
            }
            "animation-play-state" => match value.trim().to_ascii_lowercase().as_str() {
                "paused" => animation_longhand(&mut self.inner.animation_mut()).paused = true,
                "running" => animation_longhand(&mut self.inner.animation_mut()).paused = false,
                _ => {}
            },
            "animation-fill-mode" => {
                use w3cos_std::style::AnimationFillMode;
                let fill = match value.trim().to_ascii_lowercase().as_str() {
                    "none" => Some(AnimationFillMode::None),
                    "forwards" => Some(AnimationFillMode::Forwards),
                    "backwards" => Some(AnimationFillMode::Backwards),
                    "both" => Some(AnimationFillMode::Both),
                    _ => None,
                };
                if let Some(fill) = fill {
                    animation_longhand(&mut self.inner.animation_mut()).fill_mode = fill;
                }
            }
            "animation-direction" => {
                use w3cos_std::style::AnimationDirection;
                let direction = match value.trim().to_ascii_lowercase().as_str() {
                    "normal" => Some(AnimationDirection::Normal),
                    "reverse" => Some(AnimationDirection::Reverse),
                    "alternate" => Some(AnimationDirection::Alternate),
                    "alternate-reverse" => Some(AnimationDirection::AlternateReverse),
                    _ => None,
                };
                if let Some(direction) = direction {
                    animation_longhand(&mut self.inner.animation_mut()).direction = direction;
                }
            }
            "animation-iteration-count" => {
                use w3cos_std::style::AnimationIterationCount;
                let value = value.trim();
                let count = if value.eq_ignore_ascii_case("infinite") {
                    Some(AnimationIterationCount::Infinite)
                } else {
                    value
                        .parse::<f32>()
                        .ok()
                        .filter(|count| *count >= 0.0)
                        .map(|count| {
                            if count == 1.0 {
                                AnimationIterationCount::Once
                            } else {
                                AnimationIterationCount::Count(count as u32)
                            }
                        })
                };
                if let Some(count) = count {
                    animation_longhand(&mut self.inner.animation_mut()).iteration_count = count;
                }
            }

            // Text properties
            "text-align" => self.inner.set_text_align(parse_text_align(value)),
            "text-align-last" => {
                self.inner
                    .custom_properties_mut()
                    .get_or_insert_with(Default::default)
                    .insert(
                        "--w3cos-internal-text-align-last".to_string(),
                        value.trim().to_ascii_lowercase(),
                    );
            }
            "text-box-trim" => {
                let keyword = value.trim().to_ascii_lowercase();
                let keep = matches!(
                    keyword.as_str(),
                    "none" | "trim-start" | "trim-end" | "trim-both"
                );
                set_marker(
                    &mut self.inner,
                    TEXT_BOX_TRIM_PROPERTY,
                    keep.then_some(keyword),
                );
            }
            "text-box-edge" => {
                let keyword = value.trim().to_ascii_lowercase();
                // Store the first token (`text`, `auto`, `cap`, …). Two-value
                // forms (`text alphabetic`) keep the over edge for now.
                let over = keyword.split_whitespace().next().unwrap_or("").to_string();
                let keep = matches!(
                    over.as_str(),
                    "auto"
                        | "text"
                        | "cap"
                        | "ex"
                        | "alphabetic"
                        | "ideographic"
                        | "ideographic-ink"
                );
                set_marker(
                    &mut self.inner,
                    TEXT_BOX_EDGE_PROPERTY,
                    keep.then_some(over),
                );
            }
            "text-justify" => {
                self.inner
                    .custom_properties_mut()
                    .get_or_insert_with(Default::default)
                    .insert(
                        "--w3cos-internal-text-justify".to_string(),
                        value.trim().to_ascii_lowercase(),
                    );
            }
            "tab-size" => {
                let keyword = value.trim().to_ascii_lowercase();
                let font_size = self.inner.font_size;
                let properties = self
                    .inner
                    .custom_properties_mut()
                    .get_or_insert_with(Default::default);
                if matches!(keyword.as_str(), "inherit" | "unset") {
                    properties.remove(TAB_SIZE_PROPERTY);
                } else if let Some(computed) = computed_tab_size(value, font_size) {
                    properties.insert(TAB_SIZE_PROPERTY.to_string(), computed);
                }
            }
            "white-space" => {
                if value.trim().eq_ignore_ascii_case("break-spaces") {
                    // break-spaces preserves spaces and newlines and wraps
                    // like pre-wrap, with a break opportunity after every
                    // preserved space and no hanging (CSS Text 3 4.1.1).
                    self.inner
                        .set_white_space(w3cos_std::style::WhiteSpace::PreWrap);
                    self.inner.set_break_spaces(true);
                } else if let Some(white_space) = parse_white_space(value) {
                    self.inner.set_white_space(white_space);
                    self.inner.set_break_spaces(false);
                }
            }
            "line-height" => {
                if let Some(line_height) = parse_font_line_height(value, self.inner.font_size) {
                    self.inner.line_height = line_height;
                    self.inner
                        .set_line_height_is_normal(value.trim().eq_ignore_ascii_case("normal"));
                    self.inner
                        .set_line_height_computed_px(computed_line_height_length(
                            value,
                            self.inner.font_size,
                            line_height,
                        ));
                }
            }
            "text-indent" => {
                let indent = value
                    .trim()
                    .strip_suffix("ex")
                    .and_then(|number| number.trim().parse::<f32>().ok())
                    .map(|number| Dimension::Em(number * 0.5))
                    .or_else(|| parse_dimension_checked(value));
                if let Some(indent) = indent
                    && !matches!(indent, Dimension::Auto)
                {
                    self.inner.set_text_indent(indent);
                }
            }
            "text-transform" => {
                if let Some(transform) = parse_text_transform(value) {
                    self.inner.set_text_transform(transform);
                }
            }
            "letter-spacing" => {
                let value = value.trim();
                let spacing = if value.eq_ignore_ascii_case("normal") {
                    Some(0.0)
                } else if let Some(number) = value.strip_suffix('%') {
                    number
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .filter(|number| number.is_finite())
                        .map(|number| number * self.inner.font_size / 100.0)
                } else if let Some(number) = value.strip_suffix("rem") {
                    number
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|number| number * 16.0)
                } else if let Some(number) = value.strip_suffix("em") {
                    number
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|number| number * self.inner.font_size)
                } else if let Some(number) = value.strip_suffix("ex") {
                    number
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|number| number * self.inner.font_size * 0.5)
                } else {
                    parse_px(value)
                };
                if let Some(spacing) = spacing {
                    self.inner.set_letter_spacing(spacing);
                }
            }
            "word-spacing" => {
                let value = value.trim();
                let spacing = if value.eq_ignore_ascii_case("normal") {
                    Some(0.0)
                } else if let Some(number) = value.strip_suffix("rem") {
                    number
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|number| number * 16.0)
                } else if let Some(number) = value.strip_suffix("em") {
                    number
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|number| number * self.inner.font_size)
                } else if let Some(number) = value.strip_suffix("ex") {
                    number
                        .trim()
                        .parse::<f32>()
                        .ok()
                        .map(|number| number * self.inner.font_size * 0.5)
                } else {
                    parse_px(value)
                };
                if let Some(spacing) = spacing {
                    self.inner.set_word_spacing(spacing);
                }
            }
            "text-decoration" => {
                self.inner.set_text_decoration(parse_text_decoration(value));
                if matches!(
                    value.trim(),
                    "none" | "underline" | "overline" | "line-through"
                ) {
                    self.inner
                        .custom_properties_mut()
                        .get_or_insert_with(Default::default)
                        .insert(TEXT_DECORATION_COLOR_PROPERTY.into(), "currentcolor".into());
                }
            }
            "text-decoration-color" => {
                let value = value.trim();
                let lower = value.to_ascii_lowercase();
                if matches!(
                    lower.as_str(),
                    "currentcolor" | "inherit" | "initial" | "unset"
                ) || Color::from_css(value).is_some()
                {
                    self.inner
                        .custom_properties_mut()
                        .get_or_insert_with(Default::default)
                        .insert(
                            TEXT_DECORATION_COLOR_PROPERTY.into(),
                            if matches!(lower.as_str(), "initial" | "unset") {
                                "currentcolor".into()
                            } else if matches!(lower.as_str(), "currentcolor" | "inherit") {
                                lower
                            } else {
                                value.into()
                            },
                        );
                }
            }
            "text-overflow" => self.inner.set_text_overflow(parse_text_overflow(value)),
            "font-family" => {
                // An invalid family list invalidates the whole declaration, so
                // the previous (inherited or less specific) value survives.
                if is_valid_font_family_value(value) {
                    self.inner.font_family = Some(normalize_font_family_value(value));
                }
            }
            "font-style" => self.inner.font_style = parse_font_style(value),
            "font-variant" => {
                if let Some(variant) = parse_font_variant(value) {
                    self.inner.set_font_variant(variant);
                }
            }
            "font-kerning" => match value.trim().to_ascii_lowercase().as_str() {
                "none" => self.inner.font_kerning = false,
                "auto" | "normal" => self.inner.font_kerning = true,
                _ => {}
            },
            "font-feature-settings" => {
                self.inner.font_feature_kern = parse_kern_feature_override(value);
            }
            "word-break" => {
                self.inner.set_word_break(parse_word_break(value));
                let auto_phrase = value.trim().eq_ignore_ascii_case("auto-phrase");
                set_marker(
                    &mut self.inner,
                    WORD_BREAK_AUTO_PHRASE_PROPERTY,
                    auto_phrase.then(|| "1".to_string()),
                );
            }
            "hanging-punctuation" => {
                self.inner.set_hanging_punctuation_last(
                    value
                        .split_ascii_whitespace()
                        .any(|token| token.eq_ignore_ascii_case("last")),
                );
            }
            "line-break" => {
                use w3cos_std::style::LineBreak;
                self.inner
                    .set_line_break(match value.trim().to_ascii_lowercase().as_str() {
                        "loose" => LineBreak::Loose,
                        "normal" => LineBreak::Normal,
                        "strict" => LineBreak::Strict,
                        "anywhere" => LineBreak::Anywhere,
                        _ => LineBreak::Auto,
                    });
            }
            "writing-mode" => {
                // `inherit` and `unset` are resolved against the parent by
                // the cascade before the declarations are applied.
                let value = value.trim().to_ascii_lowercase();
                if value == "initial" {
                    self.inner.set_writing_mode(WritingMode::HorizontalTb);
                } else if let Some(mode) = WritingMode::from_keyword(&value) {
                    self.inner.set_writing_mode(mode);
                }
            }
            "direction" => {
                self.inner
                    .set_direction(if value.trim().eq_ignore_ascii_case("rtl") {
                        TextDirection::Rtl
                    } else {
                        TextDirection::Ltr
                    });
            }
            "unicode-bidi" => {
                self.inner
                    .set_unicode_bidi(match value.trim().to_ascii_lowercase().as_str() {
                        "embed" => UnicodeBidi::Embed,
                        "bidi-override" => UnicodeBidi::BidiOverride,
                        "isolate" => UnicodeBidi::Isolate,
                        "isolate-override" => UnicodeBidi::IsolateOverride,
                        "plaintext" => UnicodeBidi::Plaintext,
                        _ => UnicodeBidi::Normal,
                    });
            }
            "overflow-wrap" | "word-wrap" => {
                // overflow-wrap and word-break share one field: `normal` must
                // not undo `word-break: break-word / break-all / keep-all`.
                let wrap = parse_overflow_wrap(value);
                if wrap == w3cos_std::style::WordBreak::BreakWord
                    && self.inner.word_break() == w3cos_std::style::WordBreak::Normal
                {
                    self.inner.set_word_break(wrap);
                }
            }

            // Interaction
            "cursor" => self.inner.set_cursor(parse_cursor(value)),
            "pointer-events" => self.inner.set_pointer_events(parse_pointer_events(value)),
            "user-select" => self.inner.set_user_select(parse_user_select(value)),

            // Visibility
            "visibility" => self.inner.set_visibility(parse_visibility(value)),

            // Flex extras
            "flex-basis" => {
                self.inner.set_flex_basis(parse_dimension(value));
                set_marker(
                    &mut self.inner,
                    FLEX_BASIS_CONTENT_PROPERTY,
                    (value.trim() == "content").then(|| "1".to_string()),
                );
            }
            "order" => {
                if let Ok(v) = value.parse() {
                    self.inner.set_order(v)
                }
            }
            "align-self" => {
                self.inner.set_align_self(parse_align_self(value));
                let keyword = value.trim().to_ascii_lowercase();
                set_marker(
                    &mut self.inner,
                    ALIGN_SELF_KEYWORD_PROPERTY,
                    (!css_wide_keyword(&keyword)).then_some(keyword),
                );
                set_last_baseline(&mut self.inner, "align-self", value);
            }
            "vertical-align" => {
                let value = value.trim();
                const KEYWORD_MARKER: &str = "--w3cos-internal-vertical-align-keyword";
                if let Some(properties) = self.inner.custom_properties_mut().as_mut() {
                    properties.remove(KEYWORD_MARKER);
                }
                if let Some(offset) = parse_vertical_align_length(value, &self.inner) {
                    self.inner
                        .set_align_self(w3cos_std::style::AlignSelf::Baseline);
                    let baseline_descent = self.inner.font_size * 0.2;
                    let line_extension = (offset.abs() - baseline_descent).max(0.0);
                    if !matches!(
                        self.inner.display,
                        w3cos_std::style::Display::InlineBlock
                            | w3cos_std::style::Display::InlineFlex
                            | w3cos_std::style::Display::InlineTable
                    ) {
                        if offset >= 0.0 {
                            self.inner.margin.bottom = Spacing::Px(line_extension);
                        } else {
                            self.inner.margin.top = Spacing::Px(line_extension);
                        }
                    }
                    self.inner
                        .custom_properties_mut()
                        .get_or_insert_with(Default::default)
                        .insert(
                            "--w3cos-internal-vertical-align-length".to_string(),
                            format!("{offset} {line_extension}"),
                        );
                } else {
                    self.inner.set_align_self(match value {
                        "top" | "text-top" => w3cos_std::style::AlignSelf::FlexStart,
                        "bottom" | "text-bottom" => w3cos_std::style::AlignSelf::FlexEnd,
                        "middle" => w3cos_std::style::AlignSelf::Center,
                        _ => w3cos_std::style::AlignSelf::Baseline,
                    });
                    if matches!(value, "top" | "text-top" | "bottom" | "text-bottom") {
                        self.inner
                            .custom_properties_mut()
                            .get_or_insert_with(Default::default)
                            .insert(KEYWORD_MARKER.to_string(), value.to_string());
                    }
                }
            }
            "align-content" => {
                self.inner.set_align_content(parse_align_content(value));
                // `safe` changes overflow alignment (CSS Align §4.4). The
                // used keyword stays the legacy parse; NG reads the marker.
                let safe = value
                    .split_whitespace()
                    .any(|token| token.eq_ignore_ascii_case("safe"));
                set_marker(
                    &mut self.inner,
                    "--w3cos-internal-safe-align-content",
                    safe.then(|| "1".to_string()),
                );
            }
            "place-self" => {
                // `<'align-self'> <'justify-self'>?`: one value sets both. A
                // position or baseline prefix belongs to the keyword after it.
                let mut groups: Vec<String> = Vec::new();
                let mut prefix: Option<&str> = None;
                for token in value.split_whitespace() {
                    let lower = token.to_ascii_lowercase();
                    if prefix.is_none()
                        && matches!(lower.as_str(), "safe" | "unsafe" | "first" | "last")
                    {
                        prefix = Some(token);
                        continue;
                    }
                    groups.push(match prefix.take() {
                        Some(p) => format!("{p} {token}"),
                        None => token.to_string(),
                    });
                }
                if let Some(p) = prefix {
                    groups.push(p.to_string());
                }
                if let Some(align) = groups.first().cloned() {
                    let justify = groups.get(1).cloned().unwrap_or_else(|| align.clone());
                    self.set_property("align-self", &align);
                    self.set_property("justify-self", &justify);
                }
            }
            "justify-self" => {
                self.inner.set_justify_self(parse_align_self(value));
                let keyword = value.trim().to_ascii_lowercase();
                set_marker(
                    &mut self.inner,
                    JUSTIFY_SELF_KEYWORD_PROPERTY,
                    (!css_wide_keyword(&keyword)).then_some(keyword),
                );
                set_last_baseline(&mut self.inner, "justify-self", value);
            }
            "justify-items" => {
                self.inner.set_justify_items(parse_align_items(value));
                set_last_baseline(&mut self.inner, "justify-items", value);
                set_marker(
                    &mut self.inner,
                    JUSTIFY_ITEMS_STRETCH_PROPERTY,
                    (value.trim() == "stretch").then(|| "stretch".to_string()),
                );
            }
            "place-content" => {
                // `<'align-content'> <'justify-content'>?` (CSS Box Alignment).
                // An overflow-position or baseline-position prefix belongs to
                // the keyword after it. With one value, justify-content takes
                // the same value, except a baseline value, which gives start.
                let mut groups: Vec<String> = Vec::new();
                let mut prefix: Option<&str> = None;
                for token in value.split_whitespace() {
                    let lower = token.to_ascii_lowercase();
                    if prefix.is_none()
                        && matches!(lower.as_str(), "safe" | "unsafe" | "first" | "last")
                    {
                        prefix = Some(token);
                        continue;
                    }
                    groups.push(match prefix.take() {
                        Some(p) => format!("{p} {token}"),
                        None => token.to_string(),
                    });
                }
                if let Some(p) = prefix {
                    groups.push(p.to_string());
                }
                if let Some(align) = groups.first().cloned() {
                    let justify = match groups.get(1) {
                        Some(justify) => justify.clone(),
                        None if align.to_ascii_lowercase().ends_with("baseline") => {
                            "start".to_string()
                        }
                        None => align.clone(),
                    };
                    self.set_property("align-content", &align);
                    self.set_property("justify-content", &justify);
                }
            }
            "place-items" => {
                let mut values = value.split_whitespace();
                if let Some(align) = values.next() {
                    self.inner.set_align_items(parse_align_items(align));
                    self.inner
                        .set_justify_items(parse_align_items(values.next().unwrap_or(align)));
                }
            }
            "grid-template-columns" => {
                let value = value.trim().to_string();
                self.inner.set_grid_template_columns(Some(value.clone()));
                let ng = self.inner.grid_ng_mut();
                ng.grid_columns_used = Some(value);
                ng.grid_columns_cascaded = true;
            }
            "grid-template-rows" => {
                self.inner.grid_ng_mut().grid_template_rows = Some(value.trim().to_string());
            }
            "grid-column" => {
                remember_grid_placement(&mut self.inner);
                let value = value.trim().to_string();
                self.inner.set_grid_column(Some(value.clone()));
                self.inner.grid_ng_mut().grid_column_used = Some(value);
            }
            "grid-row" => {
                remember_grid_placement(&mut self.inner);
                let value = value.trim().to_string();
                let ng = self.inner.grid_ng_mut();
                ng.grid_row = Some(value.clone());
                ng.grid_row_used = Some(value);
            }
            "grid-template" => apply_grid_template(&mut self.inner, value),
            "grid" => apply_grid_shorthand(&mut self.inner, value),
            "grid-auto-flow" => {
                self.inner.grid_ng_mut().grid_auto_flow = Some(value.trim().to_string());
            }
            "grid-auto-rows" => {
                self.inner.grid_ng_mut().grid_auto_rows = Some(value.trim().to_string());
            }
            "grid-auto-columns" => {
                self.inner.grid_ng_mut().grid_auto_columns = Some(value.trim().to_string());
            }
            "grid-template-areas" => {
                self.inner.grid_ng_mut().grid_template_areas = Some(value.trim().to_string());
            }
            "grid-area" => apply_grid_area(&mut self.inner, value),
            "grid-column-start" => apply_grid_line(&mut self.inner, false, false, value),
            "grid-column-end" => apply_grid_line(&mut self.inner, false, true, value),
            "grid-row-start" => apply_grid_line(&mut self.inner, true, false, value),
            "grid-row-end" => apply_grid_line(&mut self.inner, true, true, value),

            // Outline
            "outline" => {
                let (mut width, mut line_style, mut color) = (None, None, None);
                for part in split_css_whitespace(value) {
                    if let Some(parsed) = parse_border_width(&part) {
                        if width.replace(parsed).is_some() {
                            return;
                        }
                    } else if matches!(
                        part.as_str(),
                        "none"
                            | "solid"
                            | "dashed"
                            | "dotted"
                            | "double"
                            | "groove"
                            | "ridge"
                            | "inset"
                            | "outset"
                    ) {
                        if line_style.replace(parse_outline_style(&part)).is_some() {
                            return;
                        }
                    } else if let Some(parsed) = Color::from_css(&part) {
                        if color.replace(parsed).is_some() {
                            return;
                        }
                    } else {
                        return;
                    }
                }
                self.inner.set_outline_width(width.unwrap_or(3.0));
                self.inner.set_outline_style(line_style.unwrap_or_default());
                self.inner
                    .set_outline_color(color.unwrap_or(self.inner.color));
            }
            "outline-width" => {
                if let Some(v) = parse_border_width(value) {
                    self.inner.set_outline_width(v)
                }
            }
            "outline-color" => {
                if let Some(color) = Color::from_css(value) {
                    self.inner.set_outline_color(color)
                }
            }
            "outline-style" => self.inner.set_outline_style(parse_outline_style(value)),

            _ => {}
        }
    }

    /// Store a parsed custom-property declaration. Unlike CSSOM
    /// `setProperty(name, "")`, an empty value in declaration text is a valid
    /// empty token stream and must not remove the declaration.
    pub fn set_parsed_empty_custom_property(&mut self, name: &str) {
        debug_assert!(name.starts_with("--"));
        self.inline_declarations
            .retain(|(existing, _)| existing != name);
        self.inline_declarations
            .push((name.to_string(), String::new()));
        self.inner
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(name.to_string(), String::new());
    }

    /// Move a shorthand to the end of the declaration list and drop the
    /// longhands it resets, so a replay applies the shorthand last.
    fn promote_shorthand(&mut self, name: &str, longhands: &[&str]) {
        let Some(value) = self
            .inline_declarations
            .iter()
            .rev()
            .find(|(existing, _)| existing == name)
            .map(|(_, value)| value.clone())
        else {
            return;
        };
        self.inline_declarations.retain(|(existing, _)| {
            existing != name && !longhands.iter().any(|longhand| existing == longhand)
        });
        self.inline_declarations.push((name.to_string(), value));
    }

    fn overflow_axis_keyword(&self, y: bool) -> String {
        let clip = if y {
            self.inner.overflow_clip_y()
        } else {
            self.inner.overflow_clip_x()
        };
        if clip {
            return "clip".to_string();
        }
        let overflow = if y {
            self.inner.resolved_overflow_y()
        } else {
            self.inner.resolved_overflow_x()
        };
        format!("{overflow:?}").to_lowercase()
    }

    pub fn get_property(&self, name: &str) -> String {
        match css_property_name(name).as_ref() {
            "text-decoration-color" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(TEXT_DECORATION_COLOR_PROPERTY))
                .map(str::to_string)
                .unwrap_or_else(|| "currentcolor".into()),
            "column-width" => dimension_to_css(&self.inner.column_width()),
            "column-count" => self
                .inner
                .column_count()
                .map_or_else(|| "auto".into(), |count| count.to_string()),
            "column-fill" => match self.inner.column_fill() {
                ColumnFill::Auto => "auto",
                ColumnFill::Balance => "balance",
                ColumnFill::BalanceAll => "balance-all",
            }
            .into(),
            "break-before" | "page-break-before" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(BREAK_BEFORE_PROPERTY))
                .map(str::to_string)
                .unwrap_or_else(|| "auto".to_string()),
            "scroll-marker-group" => match self.inner.scroll_marker_group() {
                ScrollMarkerGroup::None => "none",
                ScrollMarkerGroup::Before => "before",
                ScrollMarkerGroup::After => "after",
            }
            .into(),
            "columns" => format!(
                "{} {}",
                self.get_property("column-width"),
                self.get_property("column-count")
            ),
            "display" => match self.inner.display {
                Display::Block => "block".to_string(),
                Display::FlowRoot => "flow-root".to_string(),
                Display::Flex => "flex".to_string(),
                Display::Grid => "grid".to_string(),
                Display::Inline => "inline".to_string(),
                Display::InlineBlock => "inline-block".to_string(),
                Display::InlineFlex => "inline-flex".to_string(),
                Display::Table => "table".to_string(),
                Display::InlineTable => "inline-table".to_string(),
                Display::TableRowGroup => "table-row-group".to_string(),
                Display::TableHeaderGroup => "table-header-group".to_string(),
                Display::TableFooterGroup => "table-footer-group".to_string(),
                Display::TableRow => "table-row".to_string(),
                Display::TableColumnGroup => "table-column-group".to_string(),
                Display::TableColumn => "table-column".to_string(),
                Display::TableCell => "table-cell".to_string(),
                Display::TableCaption => "table-caption".to_string(),
                Display::ListItem => "list-item".to_string(),
                Display::Contents => "contents".to_string(),
                Display::None => "none".to_string(),
            },
            "position" => format!("{:?}", self.inner.position).to_lowercase(),
            "border-spacing" => format!(
                "{}px {}px",
                self.inner.border_spacing_x(),
                self.inner.border_spacing_y()
            ),
            "border-collapse" => {
                if self.inner.border_collapse() {
                    "collapse".to_string()
                } else {
                    "separate".to_string()
                }
            }
            "table-layout" => {
                if self.inner.table_layout_fixed() {
                    "fixed".to_string()
                } else {
                    "auto".to_string()
                }
            }
            "empty-cells" => {
                if self.inner.empty_cells_hide() {
                    "hide".to_string()
                } else {
                    "show".to_string()
                }
            }
            "caption-side" => {
                if self.inner.caption_side_bottom() {
                    "bottom".to_string()
                } else {
                    "top".to_string()
                }
            }
            "float" => match self.inner.float {
                Float::None => "none".to_string(),
                Float::Left => "left".to_string(),
                Float::Right => "right".to_string(),
            },
            "clear" => match self.inner.clear {
                Clear::None => "none".to_string(),
                Clear::Left => "left".to_string(),
                Clear::Right => "right".to_string(),
                Clear::Both => "both".to_string(),
            },
            "vertical-align" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get("--w3cos-internal-vertical-align-keyword"))
                .map(str::to_string)
                .unwrap_or_else(|| match self.inner.align_self() {
                    w3cos_std::style::AlignSelf::FlexStart => "top".to_string(),
                    w3cos_std::style::AlignSelf::FlexEnd => "bottom".to_string(),
                    w3cos_std::style::AlignSelf::Center => "middle".to_string(),
                    _ => "baseline".to_string(),
                }),
            "font-size" => format!("{}px", self.inner.font_size),
            "font-variant" => match self.inner.font_variant() {
                w3cos_std::style::FontVariant::Normal => "normal".to_string(),
                w3cos_std::style::FontVariant::SmallCaps => "small-caps".to_string(),
            },
            "font-kerning" => {
                if self.inner.font_kerning {
                    "auto".to_string()
                } else {
                    "none".to_string()
                }
            }
            "font-feature-settings" => match self.inner.font_feature_kern {
                Some(true) => "\"kern\" on".to_string(),
                Some(false) => "\"kern\" off".to_string(),
                None => "normal".to_string(),
            },
            "color" => format!(
                "#{:02x}{:02x}{:02x}",
                self.inner.color.r, self.inner.color.g, self.inner.color.b
            ),
            "background-color" => format!(
                "#{:02x}{:02x}{:02x}",
                self.inner.background.r, self.inner.background.g, self.inner.background.b
            ),
            "background-image" => self
                .inner
                .background_image()
                .clone()
                .unwrap_or_else(|| "none".to_string()),
            "list-style-image" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(LIST_IMAGE_PROPERTY))
                .map(str::to_string)
                .unwrap_or_else(|| "none".into()),
            "background-size" => self
                .inner
                .background_size()
                .clone()
                .unwrap_or_else(|| "auto".to_string()),
            "background-position" => self
                .inner
                .background_position()
                .clone()
                .unwrap_or_else(|| "0% 0%".to_string()),
            "background-repeat" => self
                .inner
                .background_repeat()
                .clone()
                .unwrap_or_else(|| "repeat".to_string()),
            "background-origin" => self
                .inner
                .background_origin()
                .clone()
                .unwrap_or_else(|| "padding-box".to_string()),
            "background-clip" => self
                .inner
                .background_clip()
                .clone()
                .unwrap_or_else(|| "border-box".to_string()),
            "background-attachment" => self
                .inner
                .background_attachment()
                .clone()
                .unwrap_or_else(|| "scroll".to_string()),
            "background-blend-mode" => self
                .inner
                .background_blend_mode()
                .clone()
                .unwrap_or_else(|| "normal".to_string()),
            "opacity" => format!("{}", self.inner.opacity),
            "top" => dimension_to_css(&self.inner.top()),
            "right" => dimension_to_css(&self.inner.right()),
            "bottom" => dimension_to_css(&self.inner.bottom()),
            "left" => dimension_to_css(&self.inner.left()),
            "transform" => transform_to_css(self.inner.transform()),
            "transition" => self
                .inner
                .transition()
                .as_ref()
                .map(transition_to_css)
                .unwrap_or_else(|| "none".to_string()),
            "animation" => self
                .inner
                .animation()
                .as_ref()
                .map(animation_to_css)
                .unwrap_or_else(|| "none".to_string()),
            "width" => dimension_to_css(&self.inner.width),
            "height" => dimension_to_css(&self.inner.height),
            "min-width" => dimension_to_css(&self.inner.min_width()),
            "min-height" => dimension_to_css(&self.inner.min_height()),
            "max-width" => dimension_to_css(&self.inner.max_width()),
            "max-height" => dimension_to_css(&self.inner.max_height()),
            "text-indent" => dimension_to_css(&self.inner.text_indent()),
            "text-transform" => match self.inner.text_transform() {
                w3cos_std::style::TextTransform::None => "none",
                w3cos_std::style::TextTransform::Capitalize => "capitalize",
                w3cos_std::style::TextTransform::Uppercase => "uppercase",
                w3cos_std::style::TextTransform::Lowercase => "lowercase",
            }
            .to_string(),
            "flex-grow" => format!("{}", self.inner.flex_grow()),
            "flex-shrink" => format!("{}", self.inner.flex_shrink()),
            "flex-direction" => format!("{:?}", self.inner.flex_direction()).to_lowercase(),
            "flex-wrap" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(UNRECOGNIZED_FLEX_WRAP_PROPERTY))
                .map(str::to_string)
                .unwrap_or_else(|| {
                    match self.inner.flex_wrap() {
                        FlexWrap::NoWrap => "nowrap",
                        FlexWrap::Wrap => "wrap",
                        FlexWrap::WrapReverse => "wrap-reverse",
                    }
                    .to_string()
                }),
            "flex-line-count" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(FLEX_LINE_COUNT_PROPERTY))
                .map(str::to_string)
                .unwrap_or_else(|| "1".into()),
            "justify-content" => format!("{:?}", self.inner.justify_content()).to_lowercase(),
            "align-items" => format!("{:?}", self.inner.align_items()).to_lowercase(),
            "overflow"
                if self.inner.overflow_clip_x()
                    || self.inner.overflow_clip_y()
                    || self.inner.overflow_x().is_some()
                    || self.inner.overflow_y().is_some() =>
            {
                let x = self.overflow_axis_keyword(false);
                let y = self.overflow_axis_keyword(true);
                if x == y { x } else { format!("{x} {y}") }
            }
            "overflow" => format!("{:?}", self.inner.overflow()).to_lowercase(),
            "resize" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(RESIZE_PROPERTY))
                .map(str::to_string)
                .unwrap_or_else(|| "none".into()),
            // Computed tab-size: a number, or an absolute length in px.
            "tab-size" => self
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(TAB_SIZE_PROPERTY))
                .map(str::to_string)
                .unwrap_or_else(|| "8".into()),
            "clip" => self.inner.clip().map_or_else(
                || "auto".to_string(),
                |clip| {
                    let side = |value: Option<Dimension>| {
                        value.map_or_else(|| "auto".to_string(), |value| dimension_to_css(&value))
                    };
                    format!(
                        "rect({}, {}, {}, {})",
                        side(clip.top),
                        side(clip.right),
                        side(clip.bottom),
                        side(clip.left)
                    )
                },
            ),
            "overflow-x" => self.overflow_axis_keyword(false),
            "overflow-y" => self.overflow_axis_keyword(true),
            "box-sizing" => match self.inner.box_sizing() {
                BoxSizing::ContentBox => "content-box".to_string(),
                BoxSizing::BorderBox => "border-box".to_string(),
            },
            "will-change" => will_change_to_css(&self.inner.will_change()),
            "contain" => contain_to_css(self.inner.contain()),
            "filter" => self
                .inner
                .filter()
                .clone()
                .unwrap_or_else(|| "none".to_string()),
            _ => self.box_and_text_property(name).unwrap_or_default(),
        }
    }

    fn box_and_text_property(&self, name: &str) -> Option<String> {
        let style = &self.inner;
        if let Some(custom) = name.strip_prefix("--") {
            let _ = custom;
            return Some(
                style
                    .custom_properties()
                    .as_ref()
                    .and_then(|properties| properties.get(name))
                    .map(str::to_string)
                    .unwrap_or_default(),
            );
        }
        let kebab = camel_to_kebab_name(name);
        let name = kebab.as_str();
        let side = |prefix: &str| -> Option<usize> {
            match name.strip_prefix(prefix)? {
                "top" => Some(0),
                "right" => Some(1),
                "bottom" => Some(2),
                "left" => Some(3),
                _ => None,
            }
        };
        let edge = |edges: &Edges, index: usize| match index {
            0 => edges.top.clone(),
            1 => edges.right.clone(),
            2 => edges.bottom.clone(),
            _ => edges.left.clone(),
        };
        if let Some(index) = side("padding-") {
            return Some(self.spacing_to_computed_css(&edge(&style.padding, index), false));
        }
        if let Some(index) = side("margin-") {
            return Some(self.spacing_to_computed_css(&edge(&style.margin, index), true));
        }
        if let Some(rest) = name.strip_prefix("border-") {
            let (side_name, part) = rest.split_once('-')?;
            let index = match side_name {
                "top" => 0,
                "right" => 1,
                "bottom" => 2,
                "left" => 3,
                _ => return None,
            };
            let line = style.border_styles()[index];
            return match part {
                "width" => {
                    let drawn = !matches!(
                        line,
                        None | Some(w3cos_std::style::BorderLineStyle::None)
                            | Some(w3cos_std::style::BorderLineStyle::Hidden)
                    );
                    let width = [
                        style.border_top_width(),
                        style.border_right_width(),
                        style.border_bottom_width(),
                        style.border_left_width(),
                    ][index]
                        .unwrap_or(style.border_width());
                    Some(format!("{}px", if drawn { width } else { 0.0 }))
                }
                "style" => Some(line.map_or_else(
                    || "none".to_string(),
                    |line| debug_kebab(&format!("{line:?}")),
                )),
                "color" => {
                    let current = style
                        .border_current_color()
                        .is_some_and(|sides| sides[index]);
                    let color = if current {
                        style.color
                    } else {
                        [
                            style.border_top_color(),
                            style.border_right_color(),
                            style.border_bottom_color(),
                            style.border_left_color(),
                        ][index]
                            .unwrap_or(style.border_color())
                    };
                    Some(color_to_hex(color))
                }
                _ => None,
            };
        }
        Some(match name {
            "font-weight" => style.font_weight.to_string(),
            "font-style" => debug_kebab(&format!("{:?}", style.font_style)),
            "font-family" => style.font_family.clone().unwrap_or_default(),
            "line-height" => {
                if style.line_height_is_normal() {
                    "normal".to_string()
                } else {
                    format!(
                        "{}px",
                        style
                            .line_height_computed_px()
                            .unwrap_or(style.line_height * style.font_size)
                    )
                }
            }
            "letter-spacing" => {
                if style.letter_spacing() == 0.0 {
                    "normal".to_string()
                } else {
                    format!("{}px", style.letter_spacing())
                }
            }
            "white-space" => debug_kebab(&format!("{:?}", style.white_space())),
            "text-align" => debug_kebab(&format!("{:?}", style.text_align())),
            "text-overflow" => debug_kebab(&format!("{:?}", style.text_overflow())),
            "word-break" => debug_kebab(&format!("{:?}", style.word_break())),
            "visibility" => debug_kebab(&format!("{:?}", style.visibility())),
            "cursor" => debug_kebab(&format!("{:?}", style.cursor())),
            "pointer-events" => debug_kebab(&format!("{:?}", style.pointer_events())),
            "user-select" => debug_kebab(&format!("{:?}", style.user_select())),
            "align-self" => debug_kebab(&format!("{:?}", style.align_self())),
            "order" => style.order().to_string(),
            "flex-basis" => dimension_to_css(&style.flex_basis()),
            "z-index" => {
                if matches!(style.position, Position::Static) && style.z_index() == 0 {
                    "auto".to_string()
                } else {
                    style.z_index().to_string()
                }
            }
            "row-gap" => gap_to_css(style.row_gap().unwrap_or(style.gap())),
            "column-gap" => gap_to_css(style.column_gap().unwrap_or(style.gap())),
            "outline-width" => format!(
                "{}px",
                if matches!(style.outline_style(), w3cos_std::style::OutlineStyle::None) {
                    0.0
                } else {
                    style.outline_width()
                }
            ),
            "outline-style" => debug_kebab(&format!("{:?}", style.outline_style())),
            "outline-color" => color_to_hex(style.outline_color()),
            _ => return None,
        })
    }

    fn spacing_to_computed_css(&self, spacing: &Spacing, margin: bool) -> String {
        match spacing {
            Spacing::Px(value) => format!("{value}px"),
            Spacing::Percent(value) => format!("{value}%"),
            Spacing::Rem(value) => format!("{}px", value * 16.0),
            Spacing::Em(value) => format!("{}px", value * self.inner.font_size),
            Spacing::Ch(value) => format!("{}px", value * self.inner.ch_advance()),
            Spacing::Auto if margin => "0px".to_string(),
            _ => "0px".to_string(),
        }
    }

    pub fn to_style(&self) -> Style {
        let mut style = self.inner.clone();
        // Most cascaded elements have no inline declarations. Side-width
        // lookup and the loops below only re-read those declarations, then
        // apply already-computed border styles, so an empty list can finish
        // without scanning.
        if self.inline_declarations.is_empty() {
            style.set_computed_border_widths([None; 4]);
            for edge in 0..4 {
                if style.border_styles()[edge].is_some_and(|line_style| !line_style.is_visible()) {
                    match edge {
                        0 => style.set_border_top_width(Some(0.0)),
                        1 => style.set_border_right_width(Some(0.0)),
                        2 => style.set_border_bottom_width(Some(0.0)),
                        _ => style.set_border_left_width(Some(0.0)),
                    }
                }
            }
            return style;
        }
        style.set_computed_border_widths(std::array::from_fn(|edge| {
            self.declared_side_border_width(edge)
        }));
        // Width and style cascade independently. A later width declaration
        // cannot make an explicitly none/hidden edge visible.
        for (edge, physical, alias, shorthand) in [
            (0, "border-top-style", "borderTopStyle", "border-top"),
            (1, "border-right-style", "borderRightStyle", "border-right"),
            (
                2,
                "border-bottom-style",
                "borderBottomStyle",
                "border-bottom",
            ),
            (3, "border-left-style", "borderLeftStyle", "border-left"),
        ] {
            let line_style = self
                .inline_declarations
                .iter()
                .rev()
                .find_map(|(name, value)| {
                    let (value, _) = crate::stylesheet::declaration_value_and_importance(value);
                    if name == physical || name == alias {
                        parse_border_line_style(value)
                    } else if matches!(name.as_str(), "border-style" | "borderStyle") {
                        parse_border_line_style_edges(value).map(|edges| edges[edge])
                    } else if name == "border"
                        || name == shorthand
                        || border_axis_shorthand(name, edge)
                    {
                        let parts = split_css_whitespace(value);
                        if parts.iter().all(|part| {
                            parse_border_width(part).is_some()
                                || Color::from_css(part).is_some()
                                || parse_border_style_visibility(part).is_some()
                        }) {
                            parts
                                .iter()
                                .find_map(|part| parse_border_line_style(part))
                                .or(Some(w3cos_std::style::BorderLineStyle::None))
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                })
                .or(style.border_styles()[edge]);
            if let Some(line_style) = line_style {
                style.border_styles_mut()[edge] = Some(line_style);
            }
            if line_style.is_some_and(|line_style| !line_style.is_visible()) {
                match edge {
                    0 => style.set_border_top_width(Some(0.0)),
                    1 => style.set_border_right_width(Some(0.0)),
                    2 => style.set_border_bottom_width(Some(0.0)),
                    _ => style.set_border_left_width(Some(0.0)),
                }
            }
        }
        for (edge, physical, alias, shorthand, shorthand_alias) in [
            (
                0,
                "border-top-color",
                "borderTopColor",
                "border-top",
                "borderTop",
            ),
            (
                1,
                "border-right-color",
                "borderRightColor",
                "border-right",
                "borderRight",
            ),
            (
                2,
                "border-bottom-color",
                "borderBottomColor",
                "border-bottom",
                "borderBottom",
            ),
            (
                3,
                "border-left-color",
                "borderLeftColor",
                "border-left",
                "borderLeft",
            ),
        ] {
            let color = self
                .inline_declarations
                .iter()
                .rev()
                .find_map(|(name, value)| {
                    let (value, _) = crate::stylesheet::declaration_value_and_importance(value);
                    if name == physical || name == alias {
                        if value.eq_ignore_ascii_case("currentcolor") {
                            Some(style.color)
                        } else {
                            Color::from_css(value)
                        }
                    } else if matches!(name.as_str(), "border-color" | "borderColor") {
                        if value.eq_ignore_ascii_case("currentcolor") {
                            Some(style.color)
                        } else {
                            parse_border_color_edges(value).map(|edges| edges[edge])
                        }
                    } else if name == "border"
                        || name == shorthand
                        || name == shorthand_alias
                        || border_axis_shorthand(name, edge)
                    {
                        border_shorthand_color(value, style.color, parse_border_width)
                    } else {
                        None
                    }
                });
            if let Some(color) = color {
                match edge {
                    0 => style.set_border_top_color(Some(color)),
                    1 => style.set_border_right_color(Some(color)),
                    2 => style.set_border_bottom_color(Some(color)),
                    _ => style.set_border_left_color(Some(color)),
                }
            }
        }
        if let Some(color) = self
            .inline_declarations
            .iter()
            .rev()
            .find_map(|(name, value)| {
                let (value, _) = crate::stylesheet::declaration_value_and_importance(value);
                if name == "border" {
                    border_shorthand_color(value, style.color, parse_border_width)
                } else if matches!(name.as_str(), "border-color" | "borderColor") {
                    if value.eq_ignore_ascii_case("currentcolor") {
                        Some(style.color)
                    } else {
                        parse_border_color_edges(value).map(|edges| edges[0])
                    }
                } else {
                    None
                }
            })
        {
            style.set_border_color(color);
        }
        style
    }

    fn declared_side_border_width(&self, edge: usize) -> Option<f32> {
        let (physical, alias, shorthand) = [
            ("border-top-width", "borderTopWidth", "border-top"),
            ("border-right-width", "borderRightWidth", "border-right"),
            ("border-bottom-width", "borderBottomWidth", "border-bottom"),
            ("border-left-width", "borderLeftWidth", "border-left"),
        ][edge];
        self.inline_declarations
            .iter()
            .rev()
            .find_map(|(name, raw)| {
                let (value, _) = crate::stylesheet::declaration_value_and_importance(raw);
                if name == physical || name == alias {
                    parse_border_width(value)
                } else if matches!(name.as_str(), "border-width" | "borderWidth") {
                    parse_border_width_edges(value).map(|widths| widths[edge])
                } else if name == "border" || name == shorthand || border_axis_shorthand(name, edge)
                {
                    let parts = split_css_whitespace(value);
                    if !parts.is_empty()
                        && parts.iter().all(|part| {
                            parse_border_width(part).is_some()
                                || Color::from_css(part).is_some()
                                || parse_border_style_visibility(part).is_some()
                        })
                    {
                        Some(
                            parts
                                .iter()
                                .find_map(|part| parse_border_width(part))
                                .unwrap_or(3.0),
                        )
                    } else {
                        None
                    }
                } else {
                    None
                }
            })
    }
}

/// The two-sided logical border shorthand that covers the physical `edge`
/// (0 top, 1 right, 2 bottom, 3 left) in horizontal-tb: `border-block`
/// sets top and bottom, `border-inline` left and right.
fn border_axis_shorthand(name: &str, edge: usize) -> bool {
    if edge % 2 == 0 {
        matches!(name, "border-block" | "borderBlock")
    } else {
        matches!(name, "border-inline" | "borderInline")
    }
}

fn css_background_value(value: &str, initial: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case(initial) {
        None
    } else {
        Some(value.to_string())
    }
}

fn apply_background_shorthand(style: &mut Style, value: &str) {
    let parsed = w3cos_std::background::parse_shorthand(value);
    if !parsed.valid {
        return;
    }
    style.background = parsed.color.unwrap_or(Color::TRANSPARENT);
    style.set_background_image(Some(parsed.images.join(", ")));
    style.set_background_size(css_background_value(&parsed.sizes.join(", "), "auto"));
    style.set_background_position(css_background_value(&parsed.positions.join(", "), "0% 0%"));
    style.set_background_repeat(css_background_value(&parsed.repeats.join(", "), "repeat"));
    style.set_background_origin(css_background_value(
        &parsed.origins.join(", "),
        "padding-box",
    ));
    style.set_background_clip(css_background_value(&parsed.clips.join(", "), "border-box"));
    style.set_background_attachment(css_background_value(
        &parsed.attachments.join(", "),
        "scroll",
    ));
    // `background` resets every longhand, including the separately parsed blend mode.
    style.set_background_blend_mode(None);
}

fn parse_padding_spacing(value: &str) -> Option<Spacing> {
    let value = value.trim();
    if let Some(calc) = parse_padding_calc(value) {
        return Some(calc);
    }
    let environments = [
        ("env(safe-area-inset-top)", SafeAreaEdge::Top),
        ("env(safe-area-inset-right)", SafeAreaEdge::Right),
        ("env(safe-area-inset-bottom)", SafeAreaEdge::Bottom),
        ("env(safe-area-inset-left)", SafeAreaEdge::Left),
    ];
    if let Some((_, edge)) = environments
        .iter()
        .find(|(environment, _)| value == *environment)
    {
        return Some(Spacing::SafeAreaInset(*edge));
    }
    if let Some(inner) = value
        .strip_prefix("max(")
        .and_then(|value| value.strip_suffix(')'))
        && let Some((first, second)) = split_top_level_once(inner, ',')
    {
        for (length, environment) in [(first.trim(), second.trim()), (second.trim(), first.trim())]
        {
            if let Some(px) = parse_px(length)
                && let Some((_, edge)) = environments
                    .iter()
                    .find(|(candidate, _)| environment == *candidate)
            {
                return Some(Spacing::Maximum {
                    px,
                    safe_area: *edge,
                });
            }
        }
    }
    if let Some(inner) = value
        .strip_prefix("calc(")
        .and_then(|value| value.strip_suffix(')'))
    {
        for (environment, edge) in environments {
            if inner.contains(environment)
                && let Some(px) = inner
                    .replace(environment, "")
                    .replace('+', "")
                    .trim()
                    .strip_suffix("px")
                    .and_then(|value| value.trim().parse().ok())
            {
                return Some(Spacing::Composite {
                    px,
                    safe_area: Some(edge),
                    keyboard_inset: false,
                });
            }
        }
    }
    let spacing = parse_spacing(value)?;
    match spacing {
        Spacing::Px(value)
        | Spacing::Percent(value)
        | Spacing::Rem(value)
        | Spacing::Em(value)
        | Spacing::Ch(value)
        | Spacing::Vw(value)
        | Spacing::Vh(value)
            if value < 0.0 =>
        {
            None
        }
        Spacing::Auto => None,
        _ => Some(spacing),
    }
}

fn split_top_level_once(value: &str, separator: char) -> Option<(&str, &str)> {
    let mut depth = 0_u32;
    for (index, character) in value.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if character == separator && depth == 0 => {
                return Some((&value[..index], &value[index + character.len_utf8()..]));
            }
            _ => {}
        }
    }
    None
}

fn parse_padding_shorthand(value: &str) -> Option<Edges> {
    let parts: Vec<Spacing> = split_css_whitespace(value)
        .iter()
        .map(|part| parse_padding_spacing(part))
        .collect::<Option<_>>()?;
    expand_edge_spacing(&parts)
}

fn parse_margin_shorthand(value: &str) -> Option<Edges> {
    let parts: Vec<Spacing> = split_css_whitespace(value)
        .iter()
        .map(|part| parse_margin_spacing(part))
        .collect::<Option<_>>()?;
    expand_edge_spacing(&parts)
}

fn expand_edge_spacing(parts: &[Spacing]) -> Option<Edges> {
    let (top, right, bottom, left) = match parts {
        [all] => (*all, *all, *all, *all),
        [vertical, horizontal] => (*vertical, *horizontal, *vertical, *horizontal),
        [top, horizontal, bottom] => (*top, *horizontal, *bottom, *horizontal),
        [top, right, bottom, left] => (*top, *right, *bottom, *left),
        _ => return None,
    };
    Some(Edges {
        top,
        right,
        bottom,
        left,
    })
}

fn parse_spacing(value: &str) -> Option<Spacing> {
    let value = value.trim();
    if value == "auto" {
        return Some(Spacing::Auto);
    }
    if let Some(number) = value.strip_suffix("ex")
        && let Ok(number) = number.trim().parse::<f32>()
    {
        // The portable style currently has no font-metric-relative Ex unit.
        // Ahem and the deterministic bundled faces use the CSS fallback
        // x-height of 0.5em, so retain the value as an equivalent Em length.
        return Some(Spacing::Em(number * 0.5));
    }
    for (suffix, constructor) in [
        ("rem", Spacing::Rem as fn(f32) -> Spacing),
        ("ch", Spacing::Ch),
        ("em", Spacing::Em),
        ("vw", Spacing::Vw),
        ("dvh", Spacing::Vh),
        ("svh", Spacing::Vh),
        ("lvh", Spacing::Vh),
        ("vh", Spacing::Vh),
        ("%", Spacing::Percent),
    ] {
        if let Some(number) = value.strip_suffix(suffix)
            && let Ok(number) = number.trim().parse()
        {
            return Some(constructor(number));
        }
    }
    if let Some(calc) = crate::css_calc::parse_calc_length(value) {
        return match crate::css_calc::calc_to_dimension(calc) {
            Dimension::Px(v) => Some(Spacing::Px(v)),
            Dimension::Percent(v) => Some(Spacing::Percent(v)),
            Dimension::Em(v) => Some(Spacing::Em(v)),
            Dimension::Vw(v) => Some(Spacing::Vw(v)),
            Dimension::Vh(v) => Some(Spacing::Vh(v)),
            _ => None,
        };
    }
    parse_px(value).map(Spacing::Px)
}

fn apply_flex_shorthand(style: &mut Style, value: &str) {
    let value = value.trim();
    match value {
        "none" => {
            style.set_flex_grow(0.0);
            style.set_flex_shrink(0.0);
            style.set_flex_basis(Dimension::Auto);
            return;
        }
        "auto" => {
            style.set_flex_grow(1.0);
            style.set_flex_shrink(1.0);
            style.set_flex_basis(Dimension::Auto);
            return;
        }
        "initial" => {
            style.set_flex_grow(0.0);
            style.set_flex_shrink(1.0);
            style.set_flex_basis(Dimension::Auto);
            return;
        }
        _ => {}
    }

    let parts: Vec<&str> = value.split_whitespace().collect();
    if let [grow] = parts.as_slice()
        && let Ok(grow) = grow.parse::<f32>()
    {
        style.set_flex_grow(grow);
        style.set_flex_shrink(1.0);
        style.set_flex_basis(Dimension::Percent(0.0));
        return;
    }
    if let [grow, second] = parts.as_slice()
        && let Ok(grow) = grow.parse::<f32>()
    {
        style.set_flex_grow(grow);
        if let Ok(shrink) = second.parse::<f32>() {
            style.set_flex_shrink(shrink);
            style.set_flex_basis(Dimension::Percent(0.0));
        } else {
            style.set_flex_shrink(1.0);
            style.set_flex_basis(parse_dimension(second));
        }
        return;
    }
    if let [grow, shrink, basis] = parts.as_slice()
        && let (Ok(grow), Ok(shrink)) = (grow.parse::<f32>(), shrink.parse::<f32>())
    {
        style.set_flex_grow(grow);
        style.set_flex_shrink(shrink);
        style.set_flex_basis(parse_dimension(basis));
    }
}

impl Default for CSSStyleDeclaration {
    fn default() -> Self {
        Self::new()
    }
}

pub fn dimension_to_css(dim: &w3cos_std::style::Dimension) -> String {
    match dim {
        w3cos_std::style::Dimension::Px(v) => format!("{v}px"),
        w3cos_std::style::Dimension::Percent(v) => format!("{v}%"),
        w3cos_std::style::Dimension::Rem(v) => format!("{v}rem"),
        w3cos_std::style::Dimension::Em(v) => format!("{v}em"),
        w3cos_std::style::Dimension::Ch(v) => format!("{v}ch"),
        w3cos_std::style::Dimension::Vw(v) => format!("{v}vw"),
        w3cos_std::style::Dimension::Vh(v) => format!("{v}vh"),
        w3cos_std::style::Dimension::Lh(v) => format!("{v}lh"),
        w3cos_std::style::Dimension::Auto => "auto".to_string(),
        w3cos_std::style::Dimension::Calc(calc) => {
            let mut terms = Vec::new();
            for (value, unit) in [
                (calc.percent, "%"),
                (calc.px, "px"),
                (calc.em, "em"),
                (calc.vw, "vw"),
                (calc.vh, "vh"),
            ] {
                if value != 0.0 {
                    terms.push(format!("{value}{unit}"));
                }
            }
            let mut out = String::from("calc(");
            for (index, term) in terms.iter().enumerate() {
                match (index, term.strip_prefix('-')) {
                    (0, _) => out.push_str(term),
                    (_, Some(negative)) => {
                        out.push_str(" - ");
                        out.push_str(negative);
                    }
                    _ => {
                        out.push_str(" + ");
                        out.push_str(term);
                    }
                }
            }
            if terms.is_empty() {
                out.push_str("0px");
            }
            out.push(')');
            out
        }
    }
}

fn parse_px(value: &str) -> Option<f32> {
    w3cos_std::style::parse_absolute_length_px(value)
}

pub(crate) fn parse_border_width(value: &str) -> Option<f32> {
    // Relative zero lengths are context-free, including signed zero. Keep
    // them distinct from unresolved non-zero font/viewport-relative lengths.
    let normalized = value.trim().to_ascii_lowercase();
    for unit in [
        "rem", "em", "ex", "ch", "rlh", "lh", "dvw", "dvh", "svw", "svh", "lvw", "lvh", "vmin",
        "vmax", "vw", "vh",
    ] {
        if normalized
            .strip_suffix(unit)
            .and_then(|v| v.parse::<f32>().ok())
            == Some(0.0)
        {
            return Some(0.0);
        }
    }
    match value.trim().to_ascii_lowercase().as_str() {
        "thin" => Some(1.0),
        "medium" => Some(3.0),
        "thick" => Some(5.0),
        _ => parse_px(value).filter(|width| width.is_finite() && *width >= 0.0),
    }
}

fn will_change_to_css(wc: &WillChange) -> String {
    let mut parts = Vec::new();
    if wc.transform {
        parts.push("transform");
    }
    if wc.opacity {
        parts.push("opacity");
    }
    if wc.filter {
        parts.push("filter");
    }
    if wc.scroll_position {
        parts.push("scroll-position");
    }
    if parts.is_empty() {
        "auto".to_string()
    } else {
        parts.join(", ")
    }
}

fn contain_to_css(c: Contain) -> String {
    match c {
        Contain::None => "none".to_string(),
        Contain::Layout => "layout".to_string(),
        Contain::Size => "size".to_string(),
        Contain::Content => "content".to_string(),
        Contain::Strict => "strict".to_string(),
    }
}

fn css_wide_keyword(value: &str) -> bool {
    matches!(
        value,
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    )
}

fn is_known_display(value: &str) -> bool {
    matches!(
        value,
        "flex"
            | "grid"
            | "grid-lanes"
            | "block"
            | "inline"
            | "inline-block"
            | "inline-flex"
            | "flow-root"
            | "table"
            | "inline-table"
            | "table-row-group"
            | "table-header-group"
            | "table-footer-group"
            | "table-row"
            | "table-column-group"
            | "table-column"
            | "table-cell"
            | "table-caption"
            | "list-item"
            | "contents"
            | "none"
    )
}

/// `<integer [1,∞]>`: an integer literal of at least one, or a math
/// function resolving to a number, which rounds to an integer and clamps
/// to one (`calc(NaN)` computes to 1).
pub fn parse_flex_line_count(value: &str) -> Option<u32> {
    let value = value.trim().to_ascii_lowercase();
    let digits = value.strip_prefix('+').unwrap_or(&value);
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        return digits.parse::<u32>().ok().filter(|count| *count >= 1);
    }
    if !(value.starts_with("calc(") || value.starts_with("round(")) {
        return None;
    }
    let mut parser = MathNumber {
        text: value.as_bytes(),
        pos: 0,
    };
    let result = parser.sum()?;
    parser.skip_space();
    if parser.pos != parser.text.len() {
        return None;
    }
    if result.is_nan() {
        return Some(1);
    }
    Some(result.round().clamp(1.0, f64::from(u32::MAX)) as u32)
}

/// A unitless `calc()` / `round()` expression (CSS Values 4 §10).
struct MathNumber<'a> {
    text: &'a [u8],
    pos: usize,
}

impl MathNumber<'_> {
    fn skip_space(&mut self) {
        while self.text.get(self.pos).is_some_and(u8::is_ascii_whitespace) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.skip_space();
        if self.text.get(self.pos) == Some(&byte) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn word(&mut self, word: &str) -> bool {
        self.skip_space();
        if self.text[self.pos..].starts_with(word.as_bytes()) {
            self.pos += word.len();
            true
        } else {
            false
        }
    }

    fn sum(&mut self) -> Option<f64> {
        let mut total = self.product()?;
        loop {
            self.skip_space();
            if self.eat(b'+') {
                total += self.product()?;
            } else if self.eat(b'-') {
                total -= self.product()?;
            } else {
                return Some(total);
            }
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut total = self.factor()?;
        loop {
            if self.eat(b'*') {
                total *= self.factor()?;
            } else if self.eat(b'/') {
                total /= self.factor()?;
            } else {
                return Some(total);
            }
        }
    }

    fn factor(&mut self) -> Option<f64> {
        self.skip_space();
        if self.word("calc(") {
            let value = self.sum()?;
            return self.eat(b')').then_some(value);
        }
        if self.eat(b'(') {
            let value = self.sum()?;
            return self.eat(b')').then_some(value);
        }
        if self.word("round(") {
            let strategy = ["nearest", "up", "down", "to-zero"]
                .into_iter()
                .find(|name| self.word(name));
            if strategy.is_some() && !self.eat(b',') {
                return None;
            }
            let value = self.sum()?;
            let step = if self.eat(b',') { self.sum()? } else { 1.0 };
            if !self.eat(b')') {
                return None;
            }
            let quotient = value / step;
            let rounded = match strategy.unwrap_or("nearest") {
                "up" => quotient.ceil(),
                "down" => quotient.floor(),
                "to-zero" => quotient.trunc(),
                _ => quotient.round(),
            };
            return Some(rounded * step);
        }
        if self.word("nan") {
            return Some(f64::NAN);
        }
        if self.word("infinity") {
            return Some(f64::INFINITY);
        }
        if self.word("-infinity") {
            return Some(f64::NEG_INFINITY);
        }
        let start = self.pos;
        if matches!(self.text.get(self.pos), Some(b'+' | b'-')) {
            self.pos += 1;
        }
        while self
            .text
            .get(self.pos)
            .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
        {
            self.pos += 1;
        }
        std::str::from_utf8(&self.text[start..self.pos])
            .ok()?
            .parse::<f64>()
            .ok()
    }
}

/// `flex-wrap: <'flex-wrap'>` after CSS Flexbox 2: `nowrap | wrap |
/// wrap-reverse | balance | [wrap | wrap-reverse] && balance`, serialized
/// as `balance` or `wrap-reverse balance` for the combined forms. CSS-wide
/// keywords pass through. `None` for an invalid value.
pub fn normalize_flex_wrap(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    if css_wide_keyword(&value) {
        return Some(value);
    }
    let words: Vec<&str> = value.split_ascii_whitespace().collect();
    match words.as_slice() {
        ["nowrap" | "wrap" | "wrap-reverse" | "balance"] => Some(value),
        [a, b] => {
            let (wrap, balance) = match (*a, *b) {
                ("balance", wrap) | (wrap, "balance") => (wrap, true),
                (wrap, _) => (wrap, false),
            };
            (balance && matches!(wrap, "wrap" | "wrap-reverse")).then(|| {
                if wrap == "wrap-reverse" {
                    "wrap-reverse balance".to_string()
                } else {
                    "balance".to_string()
                }
            })
        }
        _ => None,
    }
}

fn is_known_flex_wrap(value: &str) -> bool {
    matches!(value, "nowrap" | "wrap" | "wrap-reverse")
}

fn parse_display(value: &str) -> Display {
    match value.trim() {
        "flex" => Display::Flex,
        // The same formatting context as `grid` for the pages whose
        // reference is an ordinary grid. `inline-grid` stays unrecognized
        // so both sides of those reftests keep falling back together.
        "grid" => Display::Grid,
        // Legacy stays `flex`, matching NG-off. The grid-lanes marker tells
        // LayoutNG to lay the box out as a grid when that matches the
        // reference. `inline-grid`, `run-in`, and `-webkit-box` stay
        // unrecognized flex boxes. NG blockifies `inline-grid` as a flex
        // or grid item, and also lays a definite top-level `inline-grid`
        // out on a line, including an auto-sized box whose tracks are
        // definite px lengths. A definite `run-in` is that flex box.
        // `-webkit-box` and `-webkit-inline-box` use that flex box when
        // the flex line accepts the tree. A text item keeps the marker
        // so a line-clamp reference does not switch engines alone.
        // `-webkit-box-orient` is not stored.
        "grid-lanes" => Display::Flex,
        "block" => Display::Block,
        "inline" => Display::Inline,
        "inline-block" => Display::InlineBlock,
        "inline-flex" => Display::InlineFlex,
        "flow-root" => Display::FlowRoot,
        "table" => Display::Table,
        "inline-table" => Display::InlineTable,
        "table-row-group" => Display::TableRowGroup,
        "table-header-group" => Display::TableHeaderGroup,
        "table-footer-group" => Display::TableFooterGroup,
        "table-row" => Display::TableRow,
        "table-column-group" => Display::TableColumnGroup,
        "table-column" => Display::TableColumn,
        "table-cell" => Display::TableCell,
        "table-caption" => Display::TableCaption,
        "list-item" => Display::ListItem,
        "contents" => Display::Contents,
        "none" => Display::None,
        _ => Display::Flex,
    }
}

fn parse_position(value: &str) -> Position {
    match value.trim() {
        "static" => Position::Static,
        "relative" => Position::Relative,
        "absolute" => Position::Absolute,
        "fixed" => Position::Fixed,
        "sticky" => Position::Sticky,
        _ => Position::Static,
    }
}

fn parse_float(value: &str) -> Float {
    match value.trim() {
        "left" => Float::Left,
        "right" => Float::Right,
        _ => Float::None,
    }
}

fn parse_clear(value: &str) -> Clear {
    match value.trim() {
        "left" => Clear::Left,
        "right" => Clear::Right,
        "both" => Clear::Both,
        _ => Clear::None,
    }
}

fn parse_flex_direction(value: &str) -> FlexDirection {
    match value.trim() {
        "row" => FlexDirection::Row,
        "column" => FlexDirection::Column,
        "row-reverse" => FlexDirection::RowReverse,
        "column-reverse" => FlexDirection::ColumnReverse,
        _ => FlexDirection::Column,
    }
}

/// `min-content | max-content | fit-content | fit-content(<length-percentage>)`
/// on a width property, as the marker value layout reads. A negative or
/// unparsable argument makes the declaration invalid (`None`).
fn inline_size_keyword(value: &str) -> Option<String> {
    let keyword = value.trim().to_ascii_lowercase();
    if matches!(
        keyword.as_str(),
        "max-content" | "min-content" | "fit-content"
    ) {
        return Some(keyword);
    }
    let argument = keyword
        .strip_prefix("fit-content(")?
        .strip_suffix(')')?
        .trim();
    let argument = match parse_dimension_checked(argument)? {
        Dimension::Px(n) => format!("{n}px"),
        Dimension::Percent(n) => format!("{n}%"),
        Dimension::Em(n) => format!("{n}em"),
        Dimension::Rem(n) => format!("{n}rem"),
        Dimension::Vw(n) => format!("{n}vw"),
        Dimension::Vh(n) => format!("{n}vh"),
        Dimension::Lh(n) => format!("{n}lh"),
        Dimension::Ch(n) => format!("{n}ch"),
        _ => return None,
    };
    if argument.starts_with('-') {
        return None;
    }
    Some(format!("fit-content({argument})"))
}

fn is_intrinsic_size_keyword(value: &str) -> bool {
    matches!(value, "max-content" | "min-content" | "fit-content")
        || value.starts_with("fit-content(")
}

fn remember_grid_placement(style: &mut Style) {
    if style.grid_placement_cascaded() {
        return;
    }
    let column = style.grid_column().clone();
    let row = style.grid_row_spec().map(str::to_string);
    let ng = style.grid_ng_mut();
    ng.grid_column_used = column;
    ng.grid_row_used = row;
    ng.grid_placement_cascaded = true;
}

fn split_grid_slash(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut rest = value;
    while let Some((head, tail)) = split_top_level_once(rest, '/') {
        parts.push(head.trim());
        rest = tail;
    }
    parts.push(rest.trim());
    parts
}

/// `grid-template` expands into the NG column/row fields. The legacy
/// `grid_template_columns` string stays the longhand, so Taffy does not
/// see a shorthand it used to drop.
fn apply_grid_template(style: &mut Style, value: &str) {
    let value = value.trim();
    let ng = style.grid_ng_mut();
    ng.grid_template = Some(value.to_string());
    ng.grid_columns_cascaded = true;
    if value.eq_ignore_ascii_case("none") {
        ng.grid_template_rows = None;
        ng.grid_columns_used = None;
        ng.grid_template_areas = None;
        return;
    }
    if value.contains('"') || value.contains('\'') {
        ng.grid_template_areas = Some(value.to_string());
        return;
    }
    ng.grid_template_areas = None;
    let parts = split_grid_slash(value);
    match parts.as_slice() {
        [rows, cols] => {
            ng.grid_template_rows = Some((*rows).to_string());
            ng.grid_columns_used = Some((*cols).to_string());
        }
        _ => {
            ng.grid_template_rows = Some(value.to_string());
            ng.grid_columns_used = None;
        }
    }
}

struct AutoFlowSide {
    dense: bool,
    tracks: Option<String>,
}

fn auto_flow_side(value: &str) -> Option<AutoFlowSide> {
    let tokens = split_css_whitespace(value);
    let mut dense = false;
    let mut saw_flow = false;
    let mut tracks = Vec::new();
    for token in &tokens {
        if token.eq_ignore_ascii_case("auto-flow") {
            saw_flow = true;
        } else if token.eq_ignore_ascii_case("dense") {
            dense = true;
        } else {
            tracks.push(token.as_str());
        }
    }
    if !saw_flow {
        return None;
    }
    Some(AutoFlowSide {
        dense,
        tracks: if tracks.is_empty() {
            None
        } else {
            Some(tracks.join(" "))
        },
    })
}

fn flow_keyword(column: bool, dense: bool) -> String {
    match (column, dense) {
        (false, false) => "row".to_string(),
        (false, true) => "row dense".to_string(),
        (true, false) => "column".to_string(),
        (true, true) => "column dense".to_string(),
    }
}

/// `grid` resets the template and the auto tracks. Column text is stored
/// for LayoutNG only.
fn apply_grid_shorthand(style: &mut Style, value: &str) {
    let value = value.trim();
    let ng = style.grid_ng_mut();
    ng.grid_shorthand = Some(value.to_string());
    ng.grid_template = None;
    ng.grid_template_areas = None;
    ng.grid_template_rows = None;
    ng.grid_columns_used = None;
    ng.grid_columns_cascaded = true;
    ng.grid_auto_flow = None;
    ng.grid_auto_rows = None;
    ng.grid_auto_columns = None;
    if value.eq_ignore_ascii_case("none") || value.contains('"') || value.contains('\'') {
        if value.contains('"') || value.contains('\'') {
            ng.grid_template_areas = Some(value.to_string());
        }
        return;
    }
    let parts = split_grid_slash(value);
    if parts.len() != 2 {
        ng.grid_template_rows = Some(value.to_string());
        return;
    }
    let [left, right] = [parts[0], parts[1]];
    if let Some(flow) = auto_flow_side(left) {
        ng.grid_auto_flow = Some(flow_keyword(false, flow.dense));
        ng.grid_auto_rows = flow.tracks;
        ng.grid_columns_used = Some(right.to_string());
    } else if let Some(flow) = auto_flow_side(right) {
        ng.grid_template_rows = Some(left.to_string());
        ng.grid_auto_flow = Some(flow_keyword(true, flow.dense));
        ng.grid_auto_columns = flow.tracks;
    } else {
        ng.grid_template_rows = Some(left.to_string());
        ng.grid_columns_used = Some(right.to_string());
    }
}

/// A `grid-{row,column}-{start,end}` longhand. LayoutNG reads the cascaded
/// `start / end` pair, so the longhand rewrites one side of it. A lone
/// custom ident in the shorthand also names the end line (CSS Grid 8.4).
fn apply_grid_line(style: &mut Style, row: bool, end: bool, value: &str) {
    let value = value.trim();
    let value = if css_wide_keyword(&value.to_ascii_lowercase()) || value.is_empty() {
        "auto"
    } else {
        value
    };
    remember_grid_placement(style);
    let ng = style.grid_ng_mut();
    let current = if row {
        ng.grid_row_used.as_deref()
    } else {
        ng.grid_column_used.as_deref()
    };
    let (mut start_line, mut end_line) = match current.map(split_grid_slash).as_deref() {
        Some([start, end]) => ((*start).to_string(), (*end).to_string()),
        Some([only]) if is_grid_custom_ident(only) => ((*only).to_string(), (*only).to_string()),
        Some([only]) if !only.is_empty() => ((*only).to_string(), "auto".to_string()),
        _ => ("auto".to_string(), "auto".to_string()),
    };
    if end {
        end_line = value.to_string();
    } else {
        start_line = value.to_string();
    }
    let pair = Some(format!("{start_line} / {end_line}"));
    if row {
        ng.grid_row_used = pair;
    } else {
        ng.grid_column_used = pair;
    }
}

fn is_grid_custom_ident(value: &str) -> bool {
    let mut tokens = value.split_whitespace();
    let (Some(token), None) = (tokens.next(), tokens.next()) else {
        return false;
    };
    let lower = token.to_ascii_lowercase();
    !matches!(lower.as_str(), "auto" | "span")
        && !css_wide_keyword(&lower)
        && token.parse::<i64>().is_err()
}

fn apply_grid_area(style: &mut Style, value: &str) {
    let value = value.trim();
    style.grid_ng_mut().grid_area = Some(value.to_string());
    remember_grid_placement(style);
    let parts = split_grid_slash(value);
    let (row, column) = match parts.as_slice() {
        [only] => (
            (*only).to_string(),
            if is_grid_custom_ident(only) {
                (*only).to_string()
            } else {
                "auto".to_string()
            },
        ),
        [row_start, column_start] => ((*row_start).to_string(), (*column_start).to_string()),
        [row_start, column_start, row_end] => (
            format!("{row_start} / {row_end}"),
            (*column_start).to_string(),
        ),
        [row_start, column_start, row_end, column_end] => (
            format!("{row_start} / {row_end}"),
            format!("{column_start} / {column_end}"),
        ),
        _ => {
            let ng = style.grid_ng_mut();
            ng.grid_row_used = Some(value.to_string());
            ng.grid_column_used = None;
            return;
        }
    };
    let ng = style.grid_ng_mut();
    ng.grid_row_used = Some(row);
    ng.grid_column_used = Some(column);
}

fn parse_justify_content(value: &str) -> JustifyContent {
    match value.trim() {
        "flex-start" | "start" => JustifyContent::FlexStart,
        "flex-end" | "end" => JustifyContent::FlexEnd,
        "center" => JustifyContent::Center,
        "space-between" => JustifyContent::SpaceBetween,
        "space-around" => JustifyContent::SpaceAround,
        "space-evenly" => JustifyContent::SpaceEvenly,
        _ => JustifyContent::FlexStart,
    }
}

fn parse_align_items(value: &str) -> AlignItems {
    match value.trim() {
        "flex-start" | "start" => AlignItems::FlexStart,
        "flex-end" | "end" => AlignItems::FlexEnd,
        "center" => AlignItems::Center,
        "stretch" => AlignItems::Stretch,
        "baseline" => AlignItems::Baseline,
        _ => AlignItems::Stretch,
    }
}

/// `flex-flow: <'flex-direction'> || <'flex-wrap'>`, or `initial` /
/// `unset` / `revert` for both initial values. `None` drops the
/// declaration (an unknown or repeated component, or `inherit`, which
/// this declaration cannot resolve).
fn parse_flex_flow(value: &str) -> Option<(FlexDirection, FlexWrap)> {
    let lower = value.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "initial" | "unset" | "revert" | "revert-layer"
    ) {
        return Some((FlexDirection::Row, FlexWrap::NoWrap));
    }
    let (mut direction, mut wrap) = (None, None);
    let mut any = false;
    for token in lower.split_ascii_whitespace() {
        any = true;
        match token {
            "row" | "column" | "row-reverse" | "column-reverse" if direction.is_none() => {
                direction = Some(parse_flex_direction(token));
            }
            "nowrap" | "wrap" | "wrap-reverse" if wrap.is_none() => {
                wrap = Some(parse_flex_wrap(token));
            }
            _ => return None,
        }
    }
    any.then(|| {
        (
            direction.unwrap_or(FlexDirection::Row),
            wrap.unwrap_or(FlexWrap::NoWrap),
        )
    })
}

fn parse_flex_wrap(value: &str) -> FlexWrap {
    match value.trim() {
        "nowrap" => FlexWrap::NoWrap,
        "wrap" => FlexWrap::Wrap,
        "wrap-reverse" => FlexWrap::WrapReverse,
        _ => FlexWrap::NoWrap,
    }
}

/// `overflow-clip-margin: [<visual-box> || <length [0,∞)>]`; `None` when
/// the value is invalid.
fn parse_overflow_clip_margin(value: &str) -> Option<(u8, f32)> {
    let mut visual_box = None;
    let mut length = None;
    for token in value.split_whitespace() {
        let token = token.to_ascii_lowercase();
        let parsed_box = match token.as_str() {
            "padding-box" => Some(0),
            "content-box" => Some(1),
            "border-box" => Some(2),
            _ => None,
        };
        if let Some(parsed_box) = parsed_box {
            visual_box.replace(parsed_box).is_none().then_some(())?;
        } else {
            let px = match token.strip_suffix("px") {
                Some(number) => number.parse::<f32>().ok()?,
                None => {
                    let zero = token.parse::<f32>().ok()?;
                    (zero == 0.0).then_some(zero)?
                }
            };
            if px < 0.0 || !px.is_finite() {
                return None;
            }
            length.replace(px).is_none().then_some(())?;
        }
    }
    if visual_box.is_none() && length.is_none() {
        return None;
    }
    Some((visual_box.unwrap_or(0), length.unwrap_or(0.0)))
}

fn is_overflow_keyword(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "visible" | "hidden" | "scroll" | "auto" | "clip"
    )
}

/// Parses one overflow axis. `clip` keeps the `Visible` layout value and
/// reports the paint-only clip flag separately.
fn parse_overflow_axis(value: &str) -> (Overflow, bool) {
    if value.trim().eq_ignore_ascii_case("clip") {
        (Overflow::Visible, true)
    } else {
        (parse_overflow(value), false)
    }
}

fn parse_overflow(value: &str) -> Overflow {
    match value.trim() {
        "visible" => Overflow::Visible,
        "hidden" => Overflow::Hidden,
        "scroll" => Overflow::Scroll,
        "auto" => Overflow::Auto,
        _ => Overflow::Visible,
    }
}

fn parse_clip(value: &str) -> Option<Option<CssClipRect>> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("auto") {
        return Some(None);
    }
    let inner = value
        .strip_prefix("rect(")
        .and_then(|value| value.strip_suffix(')'))?;
    let parts = inner
        .split(|character: char| character == ',' || character.is_ascii_whitespace())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if parts.len() != 4 {
        return None;
    }
    let side = |part: &str| {
        if part.eq_ignore_ascii_case("auto") {
            Some(None)
        } else if let Some(number) = part.strip_suffix("ex") {
            number
                .trim()
                .parse::<f32>()
                .ok()
                .map(|number| Some(Dimension::Em(number * 0.5)))
        } else {
            parse_dimension_checked(part).and_then(|dimension| match dimension {
                Dimension::Auto | Dimension::Percent(_) => None,
                dimension => Some(Some(dimension)),
            })
        }
    };
    Some(Some(CssClipRect {
        top: side(parts[0])?,
        right: side(parts[1])?,
        bottom: side(parts[2])?,
        left: side(parts[3])?,
    }))
}

/// Shared by dynamic CSSOM and the static CSS compiler.
pub fn parse_column_width(value: &str) -> Option<Dimension> {
    let value = value.trim().to_ascii_lowercase();
    if matches!(value.as_str(), "auto" | "initial" | "unset") {
        return Some(Dimension::Auto);
    }
    // A nonzero unitless number is a count, never a column length.
    if value.parse::<f32>().is_ok_and(|number| number != 0.0) {
        return None;
    }
    match parse_dimension_checked(&value)? {
        Dimension::Auto | Dimension::Percent(_) => None,
        width => {
            let number = match width {
                Dimension::Px(n)
                | Dimension::Rem(n)
                | Dimension::Em(n)
                | Dimension::Ch(n)
                | Dimension::Vw(n)
                | Dimension::Vh(n)
                | Dimension::Lh(n) => n,
                _ => return None,
            };
            (number.is_finite() && number >= 0.0).then_some(width)
        }
    }
}

pub fn parse_column_count(value: &str) -> Option<Option<u32>> {
    let value = value.trim().to_ascii_lowercase();
    if matches!(value.as_str(), "auto" | "initial" | "unset") {
        return Some(None);
    }
    let count = parse_css_integer_clamped(&value)?;
    (count > 0).then_some(Some(count as u32))
}

pub fn parse_break_before(value: &str) -> Option<String> {
    let keyword = value.trim().to_ascii_lowercase();
    matches!(
        keyword.as_str(),
        "auto"
            | "avoid"
            | "avoid-page"
            | "avoid-column"
            | "always"
            | "all"
            | "page"
            | "left"
            | "right"
            | "recto"
            | "verso"
            | "column"
    )
    .then_some(keyword)
}

pub fn parse_column_fill(value: &str) -> Option<ColumnFill> {
    match value.trim().to_ascii_lowercase().as_str() {
        "auto" => Some(ColumnFill::Auto),
        "balance" | "initial" | "unset" => Some(ColumnFill::Balance),
        "balance-all" => Some(ColumnFill::BalanceAll),
        _ => None,
    }
}

pub fn parse_scroll_marker_group(value: &str) -> Option<ScrollMarkerGroup> {
    match value.trim().to_ascii_lowercase().as_str() {
        "none" | "initial" | "unset" => Some(ScrollMarkerGroup::None),
        "before" => Some(ScrollMarkerGroup::Before),
        "after" => Some(ScrollMarkerGroup::After),
        _ => None,
    }
}

pub fn parse_columns(value: &str) -> Option<(Dimension, Option<u32>)> {
    let value = value.trim().to_ascii_lowercase();
    if matches!(value.as_str(), "initial" | "unset") {
        return Some((Dimension::Auto, None));
    }
    let parts = split_css_whitespace(&value);
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let mut width = None;
    let mut count = None;
    for part in parts {
        if part == "auto" {
            continue;
        }
        if let Some(Some(number)) = parse_column_count(&part) {
            if count.replace(number).is_some() {
                return None;
            }
        } else {
            if matches!(part.as_str(), "initial" | "unset") {
                return None;
            }
            let length = parse_column_width(&part)?;
            if width.replace(length).is_some() {
                return None;
            }
        }
    }
    Some((width.unwrap_or(Dimension::Auto), count))
}

pub fn valid_multicol_declaration(name: &str, value: &str) -> bool {
    let Some(name) = multicol_property_name(name) else {
        return true;
    };
    if matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) {
        return true;
    }
    match name {
        "column-width" => parse_column_width(value).is_some(),
        "column-count" => parse_column_count(value).is_some(),
        "column-fill" => parse_column_fill(value).is_some(),
        "columns" => parse_columns(value).is_some(),
        "scroll-marker-group" => parse_scroll_marker_group(value).is_some(),
        _ => true,
    }
}

/// Canonicalize only this property family without allocating for ordinary
/// declarations. CSSOM camel-case aliases share the same grammar.
pub fn multicol_property_name(name: &str) -> Option<&'static str> {
    let prefix = name.get(..6)?;
    if !prefix.eq_ignore_ascii_case("column") {
        return None;
    }
    let suffix = &name[6..];
    if suffix.eq_ignore_ascii_case("s") {
        return Some("columns");
    }
    let suffix = suffix.strip_prefix('-').unwrap_or(suffix);
    if suffix.eq_ignore_ascii_case("width") {
        Some("column-width")
    } else if suffix.eq_ignore_ascii_case("count") {
        Some("column-count")
    } else if suffix.eq_ignore_ascii_case("fill") {
        Some("column-fill")
    } else {
        None
    }
}

fn parse_dimension(value: &str) -> Dimension {
    parse_dimension_checked(value).unwrap_or(Dimension::Auto)
}

fn parse_dimension_checked(value: &str) -> Option<Dimension> {
    let v = value.trim();
    if v == "auto" {
        return Some(Dimension::Auto);
    }
    if let Some(n) = v.strip_suffix("rem")
        && let Ok(n) = n.trim().parse()
    {
        return Some(Dimension::Rem(n));
    }
    // `rlh` is the root used line-height; not stored in this slice.
    if let Some(n) = v.strip_suffix("lh")
        && !v.to_ascii_lowercase().ends_with("rlh")
        && let Ok(n) = n.trim().parse()
    {
        return Some(Dimension::Lh(n));
    }
    if let Some(n) = v.strip_suffix("ch")
        && let Ok(n) = n.trim().parse()
    {
        return Some(Dimension::Ch(n));
    }
    if let Some(n) = v.strip_suffix("em")
        && let Ok(n) = n.trim().parse()
    {
        return Some(Dimension::Em(n));
    }
    if let Some(n) = v.strip_suffix("vw")
        && let Ok(n) = n.trim().parse()
    {
        return Some(Dimension::Vw(n));
    }
    if let Some(n) = v
        .strip_suffix("dvh")
        .or_else(|| v.strip_suffix("svh"))
        .or_else(|| v.strip_suffix("lvh"))
        .or_else(|| v.strip_suffix("vh"))
        && let Ok(n) = n.trim().parse()
    {
        return Some(Dimension::Vh(n));
    }
    if let Some(n) = v.strip_suffix('%')
        && let Ok(n) = n.trim().parse()
    {
        return Some(Dimension::Percent(n));
    }
    if let Some(px) = parse_px(v) {
        return Some(Dimension::Px(px));
    }
    if let Some(calc) = crate::css_calc::parse_calc_length(v) {
        return Some(crate::css_calc::calc_to_dimension(calc));
    }
    None
}

/// A `calc()` value of a sizing property that is a linear sum of
/// percentages and absolute lengths (`calc(10% + 50px)`,
/// `calc((100% - 20px) / 2)`). Without a percentage it is a px length;
/// with only percentages, a percentage; otherwise `Dimension::Calc`.
/// Relative units and anything else return `None` (the declaration is
/// dropped, as before).
fn parse_calc_length(value: &str) -> Option<(f32, f32, bool, bool)> {
    let lower = value.trim().to_ascii_lowercase();
    if !lower.starts_with("calc(") {
        return None;
    }
    let tokens = calc_tokens(&lower)?;
    let mut pos = 0;
    let result = calc_sum(&tokens, &mut pos)?;
    if pos != tokens.len() {
        return None;
    }
    let CalcValue::Length {
        percent,
        px,
        has_percent,
        has_px,
    } = result
    else {
        return None;
    };
    (percent.is_finite() && px.is_finite()).then_some((percent, px, has_percent, has_px))
}

fn parse_size_calc(value: &str) -> Option<Dimension> {
    let (percent, px, has_percent, has_px) = parse_calc_length(value)?;
    Some(match (has_percent, has_px) {
        (false, _) => Dimension::Px(px.max(0.0)),
        (true, false) => Dimension::Percent(percent.max(0.0)),
        (true, true) => Dimension::calc_percent_px(percent, px),
    })
}

/// A margin `calc()` of absolute lengths and one percentage. Margins may
/// be negative, so nothing is clamped here.
fn parse_margin_calc(value: &str) -> Option<Spacing> {
    let (percent, px, has_percent, has_px) = parse_calc_length(value)?;
    Some(match (has_percent, has_px) {
        (false, _) => Spacing::Px(px),
        (true, false) => Spacing::Percent(percent),
        (true, true) => Spacing::Calc { percent, px },
    })
}

/// A padding `calc()` of absolute lengths and one percentage. Padding
/// cannot be negative, so a pure length or percentage is floored at zero
/// here and a mix keeps its sum for LayoutNG to floor once the basis is known.
fn parse_padding_calc(value: &str) -> Option<Spacing> {
    let (percent, px, has_percent, has_px) = parse_calc_length(value)?;
    Some(match (has_percent, has_px) {
        (false, _) => Spacing::Px(px.max(0.0)),
        (true, false) => Spacing::Percent(percent.max(0.0)),
        (true, true) => Spacing::PaddingCalc { percent, px },
    })
}

fn parse_margin_spacing(value: &str) -> Option<Spacing> {
    parse_margin_calc(value).or_else(|| parse_spacing(value))
}

#[derive(Debug, Clone, PartialEq)]
enum CalcToken {
    Open,
    Close,
    Op(char),
    Value(CalcValue),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum CalcValue {
    Number(f32),
    Length {
        percent: f32,
        px: f32,
        has_percent: bool,
        has_px: bool,
    },
}

fn calc_tokens(input: &str) -> Option<Vec<CalcToken>> {
    let bytes = input.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if input[i..].starts_with("calc(") {
            tokens.push(CalcToken::Open);
            i += 5;
            continue;
        }
        let operand_expected = matches!(
            tokens.last(),
            None | Some(CalcToken::Open) | Some(CalcToken::Op(_))
        );
        match c {
            b'(' => {
                tokens.push(CalcToken::Open);
                i += 1;
            }
            b')' => {
                tokens.push(CalcToken::Close);
                i += 1;
            }
            b'*' | b'/' => {
                tokens.push(CalcToken::Op(c as char));
                i += 1;
            }
            b'+' | b'-' if !operand_expected => {
                // `+` and `-` need whitespace on both sides (css-values).
                let spaced = i > 0
                    && bytes[i - 1].is_ascii_whitespace()
                    && bytes.get(i + 1).is_some_and(|b| b.is_ascii_whitespace());
                if !spaced {
                    return None;
                }
                tokens.push(CalcToken::Op(c as char));
                i += 1;
            }
            _ => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'(' | b')' | b'*' | b'/')
                {
                    i += 1;
                }
                tokens.push(CalcToken::Value(calc_operand(&input[start..i])?));
            }
        }
    }
    Some(tokens)
}

fn calc_operand(token: &str) -> Option<CalcValue> {
    if let Ok(number) = token.parse::<f32>() {
        return Some(CalcValue::Number(number));
    }
    if let Some(percent) = token.strip_suffix('%') {
        return Some(CalcValue::Length {
            percent: percent.parse().ok()?,
            px: 0.0,
            has_percent: true,
            has_px: false,
        });
    }
    if !token.ends_with(|c: char| c.is_ascii_alphabetic()) {
        return None;
    }
    Some(CalcValue::Length {
        percent: 0.0,
        px: parse_px(token)?,
        has_percent: false,
        has_px: true,
    })
}

fn calc_sum(tokens: &[CalcToken], pos: &mut usize) -> Option<CalcValue> {
    let mut acc = calc_product(tokens, pos)?;
    while let Some(CalcToken::Op(op @ ('+' | '-'))) = tokens.get(*pos) {
        let sign = if *op == '-' { -1.0 } else { 1.0 };
        *pos += 1;
        let rhs = calc_product(tokens, pos)?;
        acc = match (acc, rhs) {
            (CalcValue::Number(a), CalcValue::Number(b)) => CalcValue::Number(a + sign * b),
            (
                CalcValue::Length {
                    percent: ap,
                    px: ax,
                    has_percent: ah,
                    has_px: axh,
                },
                CalcValue::Length {
                    percent: bp,
                    px: bx,
                    has_percent: bh,
                    has_px: bxh,
                },
            ) => CalcValue::Length {
                percent: ap + sign * bp,
                px: ax + sign * bx,
                has_percent: ah || bh,
                has_px: axh || bxh,
            },
            _ => return None,
        };
    }
    Some(acc)
}

fn calc_product(tokens: &[CalcToken], pos: &mut usize) -> Option<CalcValue> {
    let mut acc = calc_primary(tokens, pos)?;
    while let Some(CalcToken::Op(op @ ('*' | '/'))) = tokens.get(*pos) {
        let divide = *op == '/';
        *pos += 1;
        let rhs = calc_primary(tokens, pos)?;
        acc = match (acc, rhs, divide) {
            (CalcValue::Number(a), CalcValue::Number(b), false) => CalcValue::Number(a * b),
            (CalcValue::Number(a), CalcValue::Number(b), true) if b != 0.0 => {
                CalcValue::Number(a / b)
            }
            (CalcValue::Length { .. }, CalcValue::Number(b), true) if b != 0.0 => {
                calc_scale(acc, 1.0 / b)
            }
            (CalcValue::Length { .. }, CalcValue::Number(b), false) => calc_scale(acc, b),
            (CalcValue::Number(a), CalcValue::Length { .. }, false) => calc_scale(rhs, a),
            _ => return None,
        };
    }
    Some(acc)
}

fn calc_scale(value: CalcValue, factor: f32) -> CalcValue {
    match value {
        CalcValue::Number(n) => CalcValue::Number(n * factor),
        CalcValue::Length {
            percent,
            px,
            has_percent,
            has_px,
        } => CalcValue::Length {
            percent: percent * factor,
            px: px * factor,
            has_percent,
            has_px,
        },
    }
}

fn calc_primary(tokens: &[CalcToken], pos: &mut usize) -> Option<CalcValue> {
    match tokens.get(*pos)? {
        CalcToken::Open => {
            *pos += 1;
            let value = calc_sum(tokens, pos)?;
            if tokens.get(*pos) != Some(&CalcToken::Close) {
                return None;
            }
            *pos += 1;
            Some(value)
        }
        CalcToken::Value(value) => {
            *pos += 1;
            Some(*value)
        }
        _ => None,
    }
}

fn dimension_is_non_negative_or_auto(value: &Dimension) -> bool {
    match *value {
        Dimension::Auto => true,
        Dimension::Px(value)
        | Dimension::Percent(value)
        | Dimension::Rem(value)
        | Dimension::Em(value)
        | Dimension::Ch(value)
        | Dimension::Vw(value)
        | Dimension::Vh(value)
        | Dimension::Lh(value) => value >= 0.0,
        // A negative used size clamps to zero, so a calc that may go
        // negative is still a valid declaration.
        Dimension::Calc(_) => true,
    }
}

/// Resolve the common responsive `min(100%, <fixed-length>)` shape into the
/// equivalent layout constraints understood by Taffy: `size: 100%` plus a
/// fixed maximum. CSS permits either argument order.
fn parse_min_percent_and_fixed(value: &str) -> Option<(Dimension, Dimension)> {
    let inner = value.trim().strip_prefix("min(")?.strip_suffix(')')?;
    let mut parts = inner.split(',').map(str::trim);
    let first = parse_dimension(parts.next()?);
    let second = parse_dimension(parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    match (first, second) {
        (Dimension::Percent(percent), fixed) | (fixed, Dimension::Percent(percent))
            if !matches!(fixed, Dimension::Auto | Dimension::Percent(_)) =>
        {
            Some((Dimension::Percent(percent), fixed))
        }
        _ => None,
    }
}

fn parse_box_shadow(value: &str) -> Option<w3cos_std::style::BoxShadow> {
    parse_box_shadow_list(value).into_iter().next()
}

fn parse_box_shadow_list(value: &str) -> Vec<w3cos_std::style::BoxShadow> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    split_top_level_commas(value)
        .into_iter()
        .filter_map(|layer| parse_one_box_shadow(layer))
        .collect()
}

fn parse_one_box_shadow(value: &str) -> Option<w3cos_std::style::BoxShadow> {
    // CSS allows the spread radius to be omitted: `x y blur color`.
    // `inset` may sit at either end.
    let mut parts = split_css_whitespace(value);
    let mut inset = false;
    parts.retain(|part| {
        if part.eq_ignore_ascii_case("inset") {
            inset = true;
            false
        } else {
            true
        }
    });
    if parts.len() < 2 {
        return None;
    }
    let ox = parse_px(&parts[0])?;
    let oy = parse_px(&parts[1])?;
    let blur = parts.get(2).and_then(|part| parse_px(part)).unwrap_or(0.0);
    let (spread, color_index) = if parts.get(2).is_some_and(|part| parse_px(part).is_some()) {
        parts
            .get(3)
            .and_then(|part| parse_px(part))
            .map_or((0.0, 3), |spread| (spread, 4))
    } else {
        (0.0, 2)
    };
    let color = parts
        .get(color_index)
        .and_then(|color| Color::from_css(color))
        .unwrap_or(Color::rgba(0, 0, 0, 80));
    let mut shadow = w3cos_std::style::BoxShadow::new(ox, oy, blur, spread, color);
    shadow.inset = inset;
    Some(shadow)
}

fn parse_backdrop_blur(value: &str) -> Option<f32> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        return None;
    }
    let lower = value.to_ascii_lowercase();
    let start = lower.find("blur(")?;
    let rest = &value[start + 5..];
    let end = rest.find(')')?;
    let argument = rest[..end].trim();
    let px = parse_px(argument).or_else(|| argument.parse().ok())?;
    (px > 0.0).then_some(px)
}

fn parse_text_shadow_list(value: &str) -> Vec<w3cos_std::style::TextShadow> {
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    split_top_level_commas(value)
        .into_iter()
        .filter_map(|layer| parse_one_text_shadow(layer))
        .collect()
}

fn parse_one_text_shadow(value: &str) -> Option<w3cos_std::style::TextShadow> {
    let parts = split_css_whitespace(value);
    if parts.len() < 2 {
        return None;
    }
    let ox = parse_px(&parts[0])?;
    let oy = parse_px(&parts[1])?;
    let blur = parts.get(2).and_then(|part| parse_px(part)).unwrap_or(0.0);
    let color_index = if parts.get(2).is_some_and(|part| parse_px(part).is_some()) {
        3
    } else {
        2
    };
    let color = parts
        .get(color_index)
        .and_then(|color| Color::from_css(color))
        .unwrap_or(Color::rgba(0, 0, 0, 80));
    Some(w3cos_std::style::TextShadow {
        offset_x: ox,
        offset_y: oy,
        blur_radius: blur,
        color,
    })
}

fn split_top_level_commas(value: &str) -> Vec<&str> {
    let mut layers = Vec::new();
    let mut start = 0;
    let mut depth = 0_i32;
    for (index, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                let layer = value[start..index].trim();
                if !layer.is_empty() {
                    layers.push(layer);
                }
                start = index + 1;
            }
            _ => {}
        }
    }
    let tail = value[start..].trim();
    if !tail.is_empty() {
        layers.push(tail);
    }
    layers
}

pub(crate) fn list_style_marker_properties(value: &str) -> Option<(String, String)> {
    list_style_properties(value).map(|(marker_type, position, _)| (marker_type, position))
}

fn list_style_properties(value: &str) -> Option<(String, String, String)> {
    let (value, _) = crate::stylesheet::declaration_value_and_importance(value);
    let tokens = split_css_whitespace(value);
    if tokens.is_empty() {
        return None;
    }
    let mut marker_type = None;
    let mut position = None;
    let mut image = None;
    let mut none_count = 0usize;
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "none" => none_count += 1,
            "inside" | "outside" => {
                if position.replace(lower).is_some() {
                    return None;
                }
            }
            "disc" | "circle" | "square" | "decimal" => {
                if marker_type.replace(lower).is_some() {
                    return None;
                }
            }
            _ if lower.starts_with("url(") && lower.ends_with(')') => {
                if !w3cos_std::background::is_valid_image_list(&token)
                    || image.replace(token).is_some()
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    // `none` can fill either type or image. Explicit values claim their
    // slots first; a third ambiguous token invalidates the whole shorthand.
    // It must not override a prior valid declaration in the cascade.
    let available = 2 - usize::from(marker_type.is_some()) - usize::from(image.is_some());
    if none_count > available {
        return None;
    }
    if marker_type.is_none() && none_count > 0 {
        marker_type = Some("none".into());
    }
    Some((
        marker_type.unwrap_or_else(|| "disc".into()),
        position.unwrap_or_else(|| "outside".into()),
        image.unwrap_or_else(|| "none".into()),
    ))
}

fn split_css_whitespace(value: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut start = None;
    let mut depth = 0_u32;
    for (index, ch) in value.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if ch.is_whitespace() && depth == 0 {
            if let Some(from) = start.take() {
                parts.push(value[from..index].to_string());
            }
        } else if start.is_none() {
            start = Some(index);
        }
    }
    if let Some(from) = start {
        parts.push(value[from..].to_string());
    }
    parts
}

pub(crate) fn parse_border_line_style(value: &str) -> Option<w3cos_std::style::BorderLineStyle> {
    use w3cos_std::style::BorderLineStyle;
    Some(match value.trim().to_ascii_lowercase().as_str() {
        "none" => BorderLineStyle::None,
        "hidden" => BorderLineStyle::Hidden,
        "dotted" => BorderLineStyle::Dotted,
        "dashed" => BorderLineStyle::Dashed,
        "solid" => BorderLineStyle::Solid,
        "double" => BorderLineStyle::Double,
        "groove" => BorderLineStyle::Groove,
        "ridge" => BorderLineStyle::Ridge,
        "inset" => BorderLineStyle::Inset,
        "outset" => BorderLineStyle::Outset,
        _ => return None,
    })
}

fn parse_border_line_style_edges(value: &str) -> Option<[w3cos_std::style::BorderLineStyle; 4]> {
    let values = split_css_whitespace(value)
        .into_iter()
        .map(|value| parse_border_line_style(&value))
        .collect::<Option<Vec<_>>>()?;
    match values.as_slice() {
        [all] => Some([*all; 4]),
        [vertical, horizontal] => Some([*vertical, *horizontal, *vertical, *horizontal]),
        [top, horizontal, bottom] => Some([*top, *horizontal, *bottom, *horizontal]),
        [top, right, bottom, left] => Some([*top, *right, *bottom, *left]),
        _ => None,
    }
}

fn parse_border_style_visibility(value: &str) -> Option<bool> {
    let styles = split_css_whitespace(value);
    if styles.is_empty() || styles.len() > 4 {
        return None;
    }
    let mut visible = false;
    for style in styles {
        match style.to_ascii_lowercase().as_str() {
            "none" | "hidden" => {}
            "dotted" | "dashed" | "solid" | "double" | "groove" | "ridge" | "inset" | "outset" => {
                visible = true
            }
            _ => return None,
        }
    }
    Some(visible)
}

fn parse_border_style_edges(value: &str) -> Option<[bool; 4]> {
    let values = split_css_whitespace(value)
        .into_iter()
        .map(|value| parse_border_style_visibility(&value))
        .collect::<Option<Vec<_>>>()?;
    match values.as_slice() {
        [all] => Some([*all; 4]),
        [vertical, horizontal] => Some([*vertical, *horizontal, *vertical, *horizontal]),
        [top, horizontal, bottom] => Some([*top, *horizontal, *bottom, *horizontal]),
        [top, right, bottom, left] => Some([*top, *right, *bottom, *left]),
        _ => None,
    }
}

fn parse_border_width_edges(value: &str) -> Option<[f32; 4]> {
    let values = split_css_whitespace(value)
        .into_iter()
        .map(|value| parse_border_width(&value))
        .collect::<Option<Vec<_>>>()?;
    match values.as_slice() {
        [all] => Some([*all; 4]),
        [vertical, horizontal] => Some([*vertical, *horizontal, *vertical, *horizontal]),
        [top, horizontal, bottom] => Some([*top, *horizontal, *bottom, *horizontal]),
        [top, right, bottom, left] => Some([*top, *right, *bottom, *left]),
        _ => None,
    }
}

pub(crate) fn parse_border_color_edges(value: &str) -> Option<[Color; 4]> {
    let values = split_css_whitespace(value)
        .into_iter()
        .map(|value| Color::from_css(&value))
        .collect::<Option<Vec<_>>>()?;
    match values.as_slice() {
        [all] => Some([*all; 4]),
        [vertical, horizontal] => Some([*vertical, *horizontal, *vertical, *horizontal]),
        [top, horizontal, bottom] => Some([*top, *horizontal, *bottom, *horizontal]),
        [top, right, bottom, left] => Some([*top, *right, *bottom, *left]),
        _ => None,
    }
}

fn expand_border_radius(values: &[f32]) -> Option<[f32; 4]> {
    match values {
        [all] => Some([*all; 4]),
        [vertical, horizontal] => Some([*vertical, *horizontal, *vertical, *horizontal]),
        [top_left, opposite, bottom_right] => {
            Some([*top_left, *opposite, *bottom_right, *opposite])
        }
        [top_left, top_right, bottom_right, bottom_left] => {
            Some([*top_left, *top_right, *bottom_right, *bottom_left])
        }
        _ => None,
    }
}

pub(crate) fn border_shorthand_color(
    value: &str,
    current_color: Color,
    width: impl Fn(&str) -> Option<f32>,
) -> Option<Color> {
    let parts = split_css_whitespace(value);
    if parts.is_empty() {
        return None;
    }
    let mut counts = [0; 3];
    let mut color = None;
    for part in parts {
        if width(&part).is_some_and(|width| width.is_finite() && width >= 0.0) {
            counts[0] += 1;
        } else if let Some(parsed) = Color::from_css(&part) {
            counts[1] += 1;
            color = Some(parsed);
        } else if part.eq_ignore_ascii_case("currentcolor") {
            counts[1] += 1;
            color = Some(current_color);
        } else if parse_border_line_style(&part).is_some() {
            counts[2] += 1;
        } else {
            return None;
        }
        if counts.into_iter().any(|count| count > 1) {
            return None;
        }
    }
    Some(color.unwrap_or(current_color))
}

fn valid_border_shorthand_source(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) || lower.contains("var(")
    {
        // Pending substitutions stay in the existing computed-value resolver.
        return true;
    }
    border_shorthand_color(value, Color::BLACK, |token| {
        let token = token.to_ascii_lowercase();
        parse_border_width(&token)
            .or_else(|| match parse_spacing(&token) {
                Some(
                    Spacing::Em(value)
                    | Spacing::Ch(value)
                    | Spacing::Rem(value)
                    | Spacing::Vw(value)
                    | Spacing::Vh(value),
                ) => Some(value),
                _ => None,
            })
            .or_else(|| {
                // Classify a deferred length expression without resolving it in
                // declaration storage; the existing length resolver owns its value.
                ["calc(", "min(", "max(", "clamp(", "env("]
                    .iter()
                    .any(|prefix| token.starts_with(prefix) && token.ends_with(')'))
                    .then_some(0.0)
            })
    })
    .is_some()
}

fn apply_border_shorthand(style: &mut Style, value: &str) {
    let mut width = None;
    let mut color = None;
    let mut visible = None;
    for part in split_css_whitespace(value) {
        if let Some(parsed) = parse_border_width(&part) {
            width = Some(parsed);
        } else if let Some(parsed) = Color::from_css(&part) {
            color = Some(parsed);
        } else if let Some(parsed) = parse_border_style_visibility(&part) {
            visible = Some(parsed);
        } else {
            return;
        }
    }
    if let Some(color) = color {
        style.set_border_color(color);
    }
    if let Some(width) = match visible {
        Some(false) => Some(0.0),
        Some(true) => Some(width.unwrap_or(3.0)),
        None => width,
    } {
        style.set_border_width(width);
        style.set_border_top_width(Some(width));
        style.set_border_right_width(Some(width));
        style.set_border_bottom_width(Some(width));
        style.set_border_left_width(Some(width));
    }
}

#[derive(Clone, Copy)]
enum BorderSide {
    Top,
    Right,
    Bottom,
    Left,
}

fn apply_border_side_shorthand(style: &mut Style, value: &str, side: BorderSide) {
    let mut width = None;
    let mut color = None;
    let mut visible = None;
    for part in split_css_whitespace(value) {
        if let Some(parsed) = parse_border_width(&part) {
            width = Some(parsed);
        } else if let Some(parsed) = Color::from_css(&part) {
            color = Some(parsed);
        } else if let Some(parsed) = parse_border_style_visibility(&part) {
            visible = Some(parsed);
        } else {
            return;
        }
    }
    let width = match visible {
        Some(false) => Some(0.0),
        Some(true) => Some(width.unwrap_or(3.0)),
        None => width,
    };
    match side {
        BorderSide::Top => {
            style.set_border_top_width(width);
            style.set_border_top_color(color);
        }
        BorderSide::Right => {
            style.set_border_right_width(width);
            style.set_border_right_color(color);
        }
        BorderSide::Bottom => {
            style.set_border_bottom_width(width);
            style.set_border_bottom_color(color);
        }
        BorderSide::Left => {
            style.set_border_left_width(width);
            style.set_border_left_color(color);
        }
    }
}

/// `translate`/`translateX`/`translateY` percentages of a `transform`
/// value as `"x,y"` (percent of the border-box width and height). `None`
/// when the value has none.
fn parse_translate_percent(value: &str) -> Option<String> {
    let percent = |part: Option<&str>| {
        part.and_then(|p| p.trim().strip_suffix('%'))
            .and_then(|p| p.trim().parse::<f32>().ok())
    };
    let (mut x, mut y) = (None, None);
    let v = value.trim();
    if let Some(inner) = extract_fn(v, "translateX") {
        x = percent(Some(inner));
    }
    if let Some(inner) = extract_fn(v, "translateY") {
        y = percent(Some(inner));
    }
    if let Some(start) = v.find("translate(") {
        let rest = &v[start + "translate(".len()..];
        let inner = rest.split(')').next().unwrap_or("");
        let mut parts = inner.split(',');
        x = percent(parts.next()).or(x);
        y = percent(parts.next()).or(y);
    }
    (x.is_some() || y.is_some()).then(|| format!("{},{}", x.unwrap_or(0.0), y.unwrap_or(0.0)))
}

fn parse_transform(value: &str) -> w3cos_std::style::Transform2D {
    let mut t = w3cos_std::style::Transform2D::IDENTITY;
    let v = value.trim();

    // translateX(10px)
    if let Some(inner) = extract_fn(v, "translateX") {
        t.translate_x = parse_px(inner).unwrap_or(0.0);
    }
    if let Some(inner) = extract_fn(v, "translateY") {
        t.translate_y = parse_px(inner).unwrap_or(0.0);
    }
    // translate(10px, 20px)
    if let Some(inner) = extract_fn(v, "translate") {
        let parts: Vec<&str> = inner.split(',').collect();
        if let Some(x) = parts.first().and_then(|s| parse_px(s.trim())) {
            t.translate_x = x;
        }
        if let Some(y) = parts.get(1).and_then(|s| parse_px(s.trim())) {
            t.translate_y = y;
        }
    }
    // scale(1.5) or scale(1.5, 2.0)
    if let Some(inner) = extract_fn(v, "scale") {
        let parts: Vec<&str> = inner.split(',').collect();
        if let Ok(sx) = parts[0].trim().parse::<f32>() {
            t.scale_x = sx;
            t.scale_y = parts
                .get(1)
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(sx);
        }
    }
    if let Some(inner) = extract_fn(v, "scaleX")
        && let Ok(s) = inner.trim().parse::<f32>()
    {
        t.scale_x = s;
    }
    if let Some(inner) = extract_fn(v, "scaleY")
        && let Ok(s) = inner.trim().parse::<f32>()
    {
        t.scale_y = s;
    }
    // rotate(45deg)
    if let Some(inner) = extract_fn(v, "rotate") {
        let deg_str = inner.trim().trim_end_matches("deg").trim_end_matches("rad");
        if let Ok(d) = deg_str.parse::<f32>() {
            t.rotate_deg = if inner.contains("rad") {
                d.to_degrees()
            } else {
                d
            };
        }
    }

    t
}

fn extract_fn<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let start = s.find(name)?;
    let rest = &s[start + name.len()..];
    let open = rest.find('(')?;
    let close = rest.find(')')?;
    Some(&rest[open + 1..close])
}

fn parse_text_align(value: &str) -> w3cos_std::style::TextAlign {
    use w3cos_std::style::TextAlign;
    match value.trim() {
        "start" => TextAlign::Start,
        "end" => TextAlign::End,
        "left" => TextAlign::Left,
        "right" => TextAlign::Right,
        "center" => TextAlign::Center,
        "justify" => TextAlign::Justify,
        _ => TextAlign::Start,
    }
}

fn parse_white_space(value: &str) -> Option<w3cos_std::style::WhiteSpace> {
    use w3cos_std::style::WhiteSpace;
    match value.trim() {
        "normal" => Some(WhiteSpace::Normal),
        "nowrap" => Some(WhiteSpace::NoWrap),
        "pre" => Some(WhiteSpace::Pre),
        "pre-wrap" => Some(WhiteSpace::PreWrap),
        "pre-line" => Some(WhiteSpace::PreLine),
        _ => None,
    }
}

fn parse_text_decoration(value: &str) -> w3cos_std::style::TextDecoration {
    use w3cos_std::style::TextDecoration;
    match value.trim() {
        "none" => TextDecoration::None,
        "underline" => TextDecoration::Underline,
        "overline" => TextDecoration::Overline,
        "line-through" => TextDecoration::LineThrough,
        _ => TextDecoration::None,
    }
}

fn parse_text_transform(value: &str) -> Option<w3cos_std::style::TextTransform> {
    use w3cos_std::style::TextTransform;
    match value.trim().to_ascii_lowercase().as_str() {
        "none" => Some(TextTransform::None),
        "capitalize" => Some(TextTransform::Capitalize),
        "uppercase" => Some(TextTransform::Uppercase),
        "lowercase" => Some(TextTransform::Lowercase),
        _ => None,
    }
}

fn parse_text_overflow(value: &str) -> w3cos_std::style::TextOverflow {
    use w3cos_std::style::TextOverflow;
    match value.trim() {
        "clip" => TextOverflow::Clip,
        "ellipsis" => TextOverflow::Ellipsis,
        _ => TextOverflow::Clip,
    }
}

fn parse_font_style(value: &str) -> w3cos_std::style::FontStyle {
    use w3cos_std::style::FontStyle;
    match value.trim() {
        "normal" => FontStyle::Normal,
        "italic" => FontStyle::Italic,
        "oblique" => FontStyle::Oblique,
        _ => FontStyle::Normal,
    }
}

fn parse_kern_feature_override(value: &str) -> Option<bool> {
    value.split(',').find_map(|feature| {
        let feature = feature.trim().to_ascii_lowercase();
        let suffix = feature
            .strip_prefix("\"kern\"")
            .or_else(|| feature.strip_prefix("'kern'"))?;
        match suffix.trim() {
            "" | "on" | "1" => Some(true),
            "off" | "0" => Some(false),
            _ => None,
        }
    })
}

/// `tab-size: <number [0,inf]> | <length [0,inf]>` (CSS Text 3 4.2).
/// Percentages and negative values are invalid; font-relative lengths
/// resolve against `font_size` (the declaring element's, so descendants
/// inherit pixels). Returns the computed value stored under
/// [`TAB_SIZE_PROPERTY`].
pub(crate) fn computed_tab_size(value: &str, font_size: f32) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    if value == "initial" {
        return Some("8".into());
    }
    let finite = |number: &str| {
        number
            .trim()
            .parse::<f32>()
            .ok()
            .filter(|number| number.is_finite() && *number >= 0.0)
    };
    if let Some(number) = finite(&value) {
        return Some(format!("{number}"));
    }
    if let Some(body) = value
        .strip_prefix("calc(")
        .and_then(|body| body.strip_suffix(')'))
    {
        return computed_tab_size_calc(body, font_size);
    }
    let pixels = [
        ("px", 1.0),
        ("rem", 16.0),
        ("em", font_size),
        ("ex", font_size * 0.5),
        ("in", 96.0),
        ("cm", 96.0 / 2.54),
        ("mm", 96.0 / 25.4),
        ("pt", 96.0 / 72.0),
        ("pc", 16.0),
        ("q", 96.0 / 101.6),
    ]
    .into_iter()
    .find_map(|(unit, scale)| {
        let number = value.strip_suffix(unit)?;
        // `rem` also ends in `em`; the earlier entry wins.
        if unit == "em" && number.ends_with('r') {
            return None;
        }
        finite(number).map(|number| number * scale)
    })?;
    Some(format!("{pixels}px"))
}

/// Whether `value` is a valid `tab-size` declaration value (a CSS-wide
/// keyword, or a non-negative number or length).
pub fn valid_tab_size_declaration(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "inherit" | "unset" | "revert" | "revert-layer"
    ) || computed_tab_size(value, 16.0).is_some()
}

/// A `calc()` sum of terms that are all numbers or all lengths, joined by
/// ` + ` / ` - `; a negative result clamps to 0 (CSS Values 4 10.12, the
/// property only allows non-negative values).  Nested functions are not
/// resolved.
fn computed_tab_size_calc(body: &str, font_size: f32) -> Option<String> {
    if body.contains('(') {
        return None;
    }
    let mut total = 0.0f32;
    let mut lengths = None;
    let mut sign = 1.0f32;
    let mut expect_term = true;
    for token in body.split_whitespace() {
        if expect_term {
            let (magnitude, term_sign) = match token.strip_prefix('-') {
                Some(rest) if !rest.is_empty() => (rest, -1.0),
                _ => (token, 1.0),
            };
            let computed = computed_tab_size(magnitude, font_size)?;
            let is_length = computed.ends_with("px");
            if *lengths.get_or_insert(is_length) != is_length {
                return None;
            }
            let number = computed.trim_end_matches("px").parse::<f32>().ok()?;
            total += sign * term_sign * number;
            expect_term = false;
        } else {
            sign = match token {
                "+" => 1.0,
                "-" => -1.0,
                _ => return None,
            };
            expect_term = true;
        }
    }
    if expect_term {
        return None;
    }
    let total = total.max(0.0);
    Some(if lengths? {
        format!("{total}px")
    } else {
        format!("{total}")
    })
}

#[cfg(test)]
mod grid_longhand_tests {
    use super::{COLUMN_GAP_PERCENT_PROPERTY, CSSStyleDeclaration, ROW_GAP_PERCENT_PROPERTY};

    #[test]
    fn place_self_sets_both_axes() {
        use w3cos_std::style::AlignSelf;
        let mut style = CSSStyleDeclaration::new();
        style.set_property("place-self", "start");
        let used = style.to_style();
        assert_eq!(used.align_self(), AlignSelf::FlexStart);
        assert_eq!(used.justify_self(), AlignSelf::FlexStart);
        style.set_property("place-self", "center stretch");
        let used = style.to_style();
        assert_eq!(used.align_self(), AlignSelf::Center);
        assert_eq!(used.justify_self(), AlignSelf::Stretch);
    }

    #[test]
    fn grid_line_longhands_rewrite_one_side_of_the_pair() {
        let mut style = CSSStyleDeclaration::new();
        style.set_property("grid-column-start", "2");
        style.set_property("grid-row-end", "span 2");
        let used = style.to_style();
        assert_eq!(used.grid_column_used(), Some("2 / auto"));
        assert_eq!(used.grid_row_used(), Some("auto / span 2"));
        // A lone custom ident in the shorthand is also the end line.
        style.set_property("grid-column", "a");
        style.set_property("grid-column-start", "1");
        assert_eq!(style.to_style().grid_column_used(), Some("1 / a"));
        style.set_property("grid-row", "1 / 3");
        style.set_property("grid-row-start", "initial");
        assert_eq!(style.to_style().grid_row_used(), Some("auto / 3"));
    }

    #[test]
    fn percentage_gaps_keep_their_value() {
        let gap = |style: &CSSStyleDeclaration, name: &str| {
            style
                .to_style()
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(name))
                .map(str::to_string)
        };
        let mut style = CSSStyleDeclaration::new();
        style.set_property("gap", "calc(10% + 25px)");
        assert_eq!(
            gap(&style, ROW_GAP_PERCENT_PROPERTY).as_deref(),
            Some("10 25")
        );
        assert_eq!(
            gap(&style, COLUMN_GAP_PERCENT_PROPERTY).as_deref(),
            Some("10 25")
        );
        style.set_property("gap", "5% 8px");
        assert_eq!(
            gap(&style, ROW_GAP_PERCENT_PROPERTY).as_deref(),
            Some("5 0")
        );
        assert_eq!(gap(&style, COLUMN_GAP_PERCENT_PROPERTY), None);
        style.set_property("row-gap", "4px");
        assert_eq!(gap(&style, ROW_GAP_PERCENT_PROPERTY), None);
        style.set_property("grid-column-gap", "20%");
        assert_eq!(
            gap(&style, COLUMN_GAP_PERCENT_PROPERTY).as_deref(),
            Some("20 0")
        );
        style.set_property("grid-gap", "3px 6px");
        let used = style.to_style();
        assert_eq!((used.row_gap(), used.column_gap()), (Some(3.0), Some(6.0)));
    }
}

#[cfg(test)]
mod place_content_tests {
    use super::{CSSStyleDeclaration, JUSTIFY_CONTENT_PROPERTY};
    use w3cos_std::style::{AlignContent, JustifyContent};

    fn justify_marker(style: &CSSStyleDeclaration) -> Option<String> {
        style
            .to_style()
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get(JUSTIFY_CONTENT_PROPERTY))
            .map(str::to_string)
    }

    #[test]
    fn place_content_sets_both_content_alignments() {
        let mut style = CSSStyleDeclaration::new();
        style.set_property("place-content", "start");
        assert_eq!(style.to_style().align_content(), AlignContent::FlexStart);
        assert_eq!(justify_marker(&style).as_deref(), Some("start"));
        style.set_property("place-content", "end space-between");
        assert_eq!(style.to_style().align_content(), AlignContent::FlexEnd);
        assert_eq!(
            style.to_style().justify_content(),
            JustifyContent::SpaceBetween
        );
        // A baseline value only applies to align-content; justify gets start.
        style.set_property("place-content", "first baseline");
        assert_eq!(justify_marker(&style).as_deref(), Some("start"));
    }
}

#[cfg(test)]
mod font_kerning_tests {
    use super::CSSStyleDeclaration;

    #[test]
    fn font_kerning_and_feature_settings_disable_kern_shaping() {
        let mut style = CSSStyleDeclaration::new();
        style.set_property("font-kerning", "none");
        assert!(!style.to_style().font_kerning);
        style.set_property("font-kerning", "normal");
        assert!(style.to_style().font_kerning);
        style.set_property("font-feature-settings", "\"kern\" off");
        assert_eq!(style.to_style().font_feature_kern, Some(false));
        style.set_property("font-feature-settings", "'kern' on");
        assert_eq!(style.to_style().font_feature_kern, Some(true));
        style.set_property("font-kerning", "none");
        assert_eq!(style.to_style().font_feature_kern, Some(true));
        style.set_property("font-feature-settings", "normal");
        assert_eq!(style.to_style().font_feature_kern, None);
    }
}

/// CSS-wide keywords. They are reserved, so on their own they name a keyword
/// rather than a font family.
fn is_css_wide_keyword(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    )
}

fn is_css_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n' | '\r' | '\u{c}')
}

/// Consume one CSS escape (CSS 2.1 §4.1.3): either `\` followed by one to six
/// hex digits and an optional trailing space, or `\` followed by any character
/// that is not a newline.
fn consume_css_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> bool {
    match chars.peek().copied() {
        None => false,
        Some('\n') | Some('\r') | Some('\u{c}') => false,
        Some(ch) if ch.is_ascii_hexdigit() => {
            let mut digits = 0;
            while digits < 6 && chars.peek().is_some_and(|ch| ch.is_ascii_hexdigit()) {
                chars.next();
                digits += 1;
            }
            if chars.peek().copied().is_some_and(is_css_whitespace) {
                chars.next();
            }
            true
        }
        Some(_) => {
            chars.next();
            true
        }
    }
}

/// A single CSS 2.1 identifier: `[-]?{nmstart}{nmchar}*`. `--foo` is not an
/// identifier, and a leading hyphen must be followed by a letter, `_`, an
/// escape or a non-ASCII character rather than a digit.
fn is_css_identifier(identifier: &str) -> bool {
    let mut chars = identifier.chars().peekable();
    if chars.peek() == Some(&'-') {
        chars.next();
        if chars.peek() == Some(&'-') {
            return false;
        }
    }
    let mut first = true;
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if !consume_css_escape(&mut chars) {
                return false;
            }
        } else {
            let allowed = if first {
                ch == '_' || ch.is_ascii_alphabetic() || !ch.is_ascii()
            } else {
                ch == '_' || ch == '-' || ch.is_ascii_alphanumeric() || !ch.is_ascii()
            };
            if !allowed {
                return false;
            }
        }
        first = false;
    }
    !first
}

/// Whether `value` is exactly one terminated CSS string, e.g. `"Times New
/// Roman"`. An unterminated string is a parse error that invalidates the
/// declaration.
fn is_css_string(value: &str) -> bool {
    let bytes = value.as_bytes();
    let Some(&quote) = bytes.first() else {
        return false;
    };
    let mut index = 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'\n' => return false,
            byte if byte == quote => return index + 1 == bytes.len(),
            _ => index += 1,
        }
    }
    false
}

/// Split a `font-family` value on top-level commas, honouring quoted strings.
/// `None` means a string was left unterminated.
fn split_font_family_list(value: &str) -> Option<Vec<&str>> {
    let bytes = value.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'"' | b'\'' => {
                let quote = bytes[index];
                index += 1;
                loop {
                    if index >= bytes.len() {
                        return None;
                    }
                    match bytes[index] {
                        b'\\' => index += 2,
                        b'\n' => return None,
                        byte if byte == quote => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            }
            b',' => {
                parts.push(&value[start..index]);
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    parts.push(&value[start..]);
    Some(parts)
}

/// Unquoted identifier sequences use one separating CSS whitespace. Quoted
/// names preserve their string contents; escaped identifiers keep their
/// existing representation until identifier escape decoding is performed.
fn normalize_font_family_value(value: &str) -> String {
    let families = split_font_family_list(value).unwrap_or_else(|| vec![value]);
    let single = families.len() == 1;
    families
        .into_iter()
        .map(|family| {
            let family = family.trim_matches(is_css_whitespace);
            if family.starts_with(['"', '\'']) {
                if single {
                    family.trim_matches('"').trim_matches('\'').to_string()
                } else {
                    family.to_string()
                }
            } else if family.contains('\\') {
                family.to_string()
            } else {
                family
                    .split(is_css_whitespace)
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// One `<family-name>`: either a single quoted string, or one or more
/// identifiers. A lone `inherit` is a keyword rather than a family name, while
/// `inherit foo` is an ordinary two-identifier name.
fn is_font_family_name(name: &str) -> bool {
    let name = name.trim_matches(is_css_whitespace);
    if name.is_empty() {
        return false;
    }
    if name.starts_with('"') || name.starts_with('\'') {
        return is_css_string(name);
    }
    let identifiers = name
        .split(is_css_whitespace)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if identifiers.is_empty() {
        return false;
    }
    if identifiers.len() == 1 && is_css_wide_keyword(identifiers[0]) {
        return false;
    }
    identifiers.iter().all(|part| is_css_identifier(part))
}

/// Whether a `font-family` declaration is valid CSS 2.1 (see §15.3 and the
/// identifier grammar in §4.1.3). Invalid characters invalidate the entire
/// declaration rather than being used as a font list, which is what the
/// `font-family-invalid-characters-*` tests assert.
pub(crate) fn is_valid_font_family_value(value: &str) -> bool {
    let value = value.trim_matches(is_css_whitespace);
    if value.is_empty() {
        return false;
    }
    // `var()` is substituted after the declaration has been validated, so the
    // unresolved form has to be accepted here.
    if value.contains("var(") {
        return true;
    }
    if is_css_wide_keyword(value) {
        return true;
    }
    split_font_family_list(value)
        .is_some_and(|parts| parts.iter().all(|part| is_font_family_name(part)))
}

/// The `font` shorthand's own keywords, which stand in for the whole value.
fn is_system_font_keyword(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "caption" | "icon" | "menu" | "message-box" | "small-caption" | "status-bar"
    )
}

/// The absolute and relative `font-size` keywords. `parse_font_size` resolves
/// lengths and percentages against the inherited size, so the caller's size is
/// only a stand-in there; the keywords have to be listed separately because it
/// does not know them.
fn is_font_size_keyword(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "xx-small"
            | "x-small"
            | "small"
            | "medium"
            | "large"
            | "x-large"
            | "xx-large"
            | "xxx-large"
            | "smaller"
            | "larger"
    )
}

/// A negative `font-size` is an invalid declaration: it must be ignored rather
/// than applied, and it must not count as declared either, or the element would
/// keep the initial font instead of inheriting one. `-0` is a valid zero length
/// (`font-size-100`), and `var()`/`calc()` cannot be judged before
/// substitution. `font-size-123` (`font-size: 20px; font-size: -10px`), the
/// `font-size-0xx` family (`font-size: 0; font-size: -1cm`) and
/// `css1/c526-font-sz-003` (`font-size: 1em; font-size: -0.5in`) assert exactly
/// that.
pub(crate) fn is_negative_font_size_value(value: &str) -> bool {
    let value = value.trim();
    if value.contains("var(") || value.contains("calc(") {
        return false;
    }
    if let Some(number) = value.strip_suffix("ex") {
        // `ex` is not one of `parse_font_size`'s units.
        return number
            .trim()
            .parse::<f32>()
            .is_ok_and(|number| number < 0.0);
    }
    parse_font_size(value, 16.0).is_some_and(|size| size < 0.0)
}

/// A token that can only be a `font-size`. A negative one is not a size at all,
/// so `font: -10px Ahem` has no size slot and the whole shorthand is invalid.
fn is_font_size_token(value: &str) -> bool {
    is_font_size_keyword(value)
        || (!is_negative_font_size_value(value) && parse_font_size(value, 16.0).is_some())
}

fn is_font_prefix_token(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "normal"
            | "italic"
            | "oblique"
            | "small-caps"
            | "bolder"
            | "lighter"
            | "bold"
            | "ultra-condensed"
            | "extra-condensed"
            | "condensed"
            | "semi-condensed"
            | "semi-expanded"
            | "expanded"
            | "extra-expanded"
            | "ultra-expanded"
    ) || value
        .parse::<f32>()
        .is_ok_and(|weight| weight.is_finite() && (1.0..=1000.0).contains(&weight))
}

/// `font-weight` is `<font-weight-absolute> | bolder | lighter`, where
/// `<font-weight-absolute>` is `normal | bold | <number [1, 1000]>`. A number
/// outside that range is an invalid declaration: it must be dropped rather than
/// applied, and it must not count as declared either, or the element would keep
/// the initial weight instead of inheriting one. `font-matching-rule-009` is
/// `#span1 { font-weight: 400 }` next to `#span2 { font-weight: 9000 }` against
/// a `font-weight-normal-ref.html` reference, so `9000` has to leave the
/// inherited 400 in place; storing it verbatim selected a heavier face and made
/// the two lines differ.
pub(crate) fn is_valid_font_weight_value(value: &str) -> bool {
    let value = value.trim();
    if value.contains("var(") || value.contains("calc(") {
        // The substituted value cannot be judged before variable resolution.
        return true;
    }
    let lower = value.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "normal"
            | "bold"
            | "bolder"
            | "lighter"
            | "inherit"
            | "initial"
            | "unset"
            | "revert"
            | "revert-layer"
    ) {
        return true;
    }
    value
        .parse::<f32>()
        .is_ok_and(|weight| weight.is_finite() && (1.0..=1000.0).contains(&weight))
}

/// The `bolder` / `lighter` step relative to the parent's computed weight.
///
/// CSS Fonts 4 §2.2.1 gives the step as a table over the inherited value `w`:
///
/// | inherited `w`   | `bolder`  | `lighter` |
/// |-----------------|-----------|-----------|
/// | `w < 100`       | 400       | no change |
/// | `100 ≤ w < 350` | 400       | 100       |
/// | `350 ≤ w < 550` | 700       | 100       |
/// | `550 ≤ w < 750` | 900       | 400       |
/// | `750 ≤ w < 900` | 900       | 700       |
/// | `900 ≤ w`       | no change | 700       |
///
/// `font-weight-rule-004` (`#parent { font-weight: 400 }` with `div div
/// { font-weight: bolder }` against a 700 reference), `-005` (900 stays 900),
/// `-006` (700 → 400) and `-007` (100 stays 100) are the four suite cases that
/// pin the table down. Returns `None` for every other value, so the caller can
/// leave an absolute weight alone.
pub(crate) fn relative_font_weight(keyword: &str, parent_weight: u16) -> Option<u16> {
    let parent = if (1..=1000).contains(&parent_weight) {
        parent_weight
    } else {
        // The initial value, for a parent that never resolved a weight.
        400
    };
    match keyword.trim().to_ascii_lowercase().as_str() {
        "bolder" => Some(match parent {
            0..350 => 400,
            350..550 => 700,
            550..900 => 900,
            // `900 ≤ w` keeps the inherited weight instead of going bolder.
            _ => parent,
        }),
        "lighter" => Some(match parent {
            // `w < 100` keeps the inherited weight instead of going lighter.
            0..100 => parent,
            100..550 => 100,
            550..750 => 400,
            _ => 700,
        }),
        _ => None,
    }
}

/// Whether the optional `/ <line-height>` of a `font` shorthand is acceptable.
/// CSS 2.1 §15.8 makes a negative line-height invalid, but negative zero
/// remains a valid zero after numeric parsing.
fn is_valid_font_line_height_token(value: &str) -> bool {
    parse_font_line_height(value, 16.0).is_some()
}

pub(crate) fn is_valid_line_height_value(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "inherit" | "initial" | "unset" | "revert" | "revert-layer"
    ) || parse_font_line_height(value, 16.0).is_some()
}

/// `font` requires both a `font-size` and a `font-family`, and rejects a
/// negative `line-height`. A value that fails any of those is an invalid
/// declaration: it must neither apply partially nor count as declared, or the
/// element would keep the initial font instead of inheriting one. `font-051`
/// (`font: serif`), `font-148` (`font: calc(10 * 10px) sans-serif`) and
/// `font-146` (`font: 4em/-2em serif`) assert exactly that.
pub(crate) fn is_valid_font_shorthand_value(value: &str) -> bool {
    let value = value.trim_matches(is_css_whitespace);
    if value.is_empty() {
        return false;
    }
    // `var()` is substituted after the declaration has been validated.
    if value.contains("var(") {
        return true;
    }
    if is_css_wide_keyword(value) || is_system_font_keyword(value) {
        return true;
    }
    let (before_line_height, after_slash) = split_top_level_once(value, '/')
        .map_or((value, None), |(before, after)| (before, Some(after)));
    let before_parts = split_css_whitespace(before_line_height);
    let Some(size_index) = before_parts
        .iter()
        .rposition(|part| is_font_size_token(part))
    else {
        return false;
    };
    if before_parts[..size_index]
        .iter()
        .any(|part| !is_font_prefix_token(part))
    {
        return false;
    }
    if let Some(after_slash) = after_slash {
        let after_slash = after_slash.trim_start();
        let line_height_end = after_slash
            .find(char::is_whitespace)
            .unwrap_or(after_slash.len());
        if !is_valid_font_line_height_token(&after_slash[..line_height_end]) {
            return false;
        }
        return !after_slash[line_height_end..].trim().is_empty();
    }
    !before_parts[size_index + 1..].join(" ").trim().is_empty()
}

pub(crate) fn parse_font_variant(value: &str) -> Option<w3cos_std::style::FontVariant> {
    match value.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(w3cos_std::style::FontVariant::Normal),
        "small-caps" => Some(w3cos_std::style::FontVariant::SmallCaps),
        _ => None,
    }
}

fn apply_font_shorthand(style: &mut Style, value: &str) {
    if !is_valid_font_shorthand_value(value) {
        return;
    }
    let (before_line_height, after_slash) = split_top_level_once(value, '/')
        .map_or((value, None), |(before, after)| (before, Some(after)));
    let before_parts = split_css_whitespace(before_line_height);
    let Some((size_index, size)) =
        before_parts
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, value)| {
                parse_font_size(value, style.font_size).map(|size| (index, size))
            })
    else {
        return;
    };

    // The shorthand resets every longhand it can set, so an omitted weight or
    // style returns to its initial value instead of surviving an earlier
    // declaration in the same rule (`shand-font-000`, `shand-font-001`).
    style.font_weight = Style::default().font_weight;
    style.font_style = Style::default().font_style;
    style.set_font_variant(Style::default().font_variant());
    style.font_size = size;
    for part in &before_parts[..size_index] {
        match part.as_str() {
            "italic" | "oblique" | "normal" => style.font_style = parse_font_style(part),
            "bold" => style.font_weight = 700,
            "small-caps" => style.set_font_variant(w3cos_std::style::FontVariant::SmallCaps),
            _ => {
                // The same `[1, 1000]` range as the longhand, so the shorthand
                // cannot smuggle in a weight the longhand would reject.
                if let Ok(weight) = part.parse::<f32>()
                    && weight.is_finite()
                    && (1.0..=1000.0).contains(&weight)
                {
                    style.font_weight = weight.round() as u16;
                }
            }
        }
    }

    let family = if let Some(after_slash) = after_slash {
        let after_slash = after_slash.trim_start();
        let line_height_end = after_slash
            .find(char::is_whitespace)
            .unwrap_or(after_slash.len());
        after_slash[line_height_end..].trim().to_string()
    } else {
        before_parts[size_index + 1..].join(" ")
    };
    if !family.is_empty() {
        style.font_family = Some(normalize_font_family_value(&family));
    }
    if let Some(size) =
        absolute_font_size_keyword_px(&before_parts[size_index], style.font_family.as_deref())
    {
        style.font_size = size;
    }
    if let Some(after_slash) = after_slash {
        let after_slash = after_slash.trim_start();
        let line_height_end = after_slash
            .find(char::is_whitespace)
            .unwrap_or(after_slash.len());
        let line_height = &after_slash[..line_height_end];
        if let Some(resolved_height) = parse_font_line_height(line_height, style.font_size) {
            style.line_height = resolved_height;
            style.set_line_height_is_normal(line_height.trim().eq_ignore_ascii_case("normal"));
            style.set_line_height_computed_px(computed_line_height_length(
                line_height,
                style.font_size,
                resolved_height,
            ));
        }
    } else {
        // The font shorthand resets omitted longhands. In particular, an
        // inherited or previously declared explicit line-height must not
        // survive a shorthand that selects the normal line-height.
        style.line_height = Style::default().line_height;
        style.set_line_height_is_normal(true);
        style.set_line_height_computed_px(None);
    }
}

fn parse_font_size(value: &str, inherited_size: f32) -> Option<f32> {
    let value = value.trim();
    if let Some(size) = absolute_font_size_keyword_px(value, None) {
        return Some(size);
    }
    // Declaration parsing uses a provisional inherited size. The document
    // cascade resolves the token again against the actual computed parent.
    match value.to_ascii_lowercase().as_str() {
        "larger" => return Some((f64::from(inherited_size) * 1.2) as f32),
        "smaller" => return Some((f64::from(inherited_size) / 1.2) as f32),
        _ => {}
    }
    if let Some(inner) = value
        .strip_prefix("calc(")
        .and_then(|value| value.strip_suffix(')'))
    {
        return match evaluate_font_size_calc(inner, inherited_size)? {
            FontCalcValue::Length(length) if length.is_finite() => Some(length),
            _ => None,
        };
    }
    if let Some(number) = value.strip_suffix("rem") {
        return number
            .trim()
            .parse::<f32>()
            .ok()
            .map(|number| number * 16.0);
    }
    if let Some(number) = value.strip_suffix("em") {
        return number
            .trim()
            .parse::<f32>()
            .ok()
            .map(|number| number * inherited_size);
    }
    if let Some(number) = value.strip_suffix('%') {
        return number
            .trim()
            .parse::<f32>()
            .ok()
            .map(|number| number * inherited_size / 100.0);
    }
    parse_px(value)
}

/// UA keyword defaults for proportional and generic monospace families.
/// Keyword sizing uses the final family, not the parent's numeric size.
pub(crate) fn absolute_font_size_keyword_px(value: &str, family: Option<&str>) -> Option<f32> {
    let index = match value.trim().to_ascii_lowercase().as_str() {
        "xx-small" => 0,
        "x-small" => 1,
        "small" => 2,
        "medium" => 3,
        "large" => 4,
        "x-large" => 5,
        "xx-large" => 6,
        "xxx-large" => 7,
        _ => return None,
    };
    let monospace = family.is_some_and(|family| family.trim().eq_ignore_ascii_case("monospace"));
    Some(if monospace {
        [9.0, 9.0, 10.0, 13.0, 16.0, 20.0, 26.0, 40.0][index]
    } else {
        [9.0, 10.0, 13.0, 16.0, 18.0, 24.0, 32.0, 48.0][index]
    })
}

#[derive(Clone, Copy)]
enum FontCalcValue {
    Number(f32),
    Length(f32),
}

fn evaluate_font_size_calc(value: &str, inherited_size: f32) -> Option<FontCalcValue> {
    fn split_operator<'a>(value: &'a str, operators: &[char]) -> Option<(&'a str, char, &'a str)> {
        let mut depth = 0_u32;
        let mut split = None;
        for (index, ch) in value.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => depth = depth.checked_sub(1)?,
                _ => {}
            }
            if depth != 0 || !operators.contains(&ch) {
                continue;
            }
            let left = value[..index].trim_end();
            let right = value[index + ch.len_utf8()..].trim_start();
            if left.is_empty()
                || right.is_empty()
                || left
                    .chars()
                    .last()
                    .is_some_and(|character| matches!(character, '+' | '-' | '*' | '/' | 'e' | 'E'))
            {
                continue;
            }
            split = Some((left, ch, right));
        }
        (depth == 0).then_some(split).flatten()
    }

    let value = value.trim();
    if let Some((left, operator, right)) = split_operator(value, &['+', '-']) {
        return match (
            evaluate_font_size_calc(left, inherited_size)?,
            evaluate_font_size_calc(right, inherited_size)?,
            operator,
        ) {
            (FontCalcValue::Length(a), FontCalcValue::Length(b), '+') => {
                Some(FontCalcValue::Length(a + b))
            }
            (FontCalcValue::Length(a), FontCalcValue::Length(b), '-') => {
                Some(FontCalcValue::Length(a - b))
            }
            (FontCalcValue::Number(a), FontCalcValue::Number(b), '+') => {
                Some(FontCalcValue::Number(a + b))
            }
            (FontCalcValue::Number(a), FontCalcValue::Number(b), '-') => {
                Some(FontCalcValue::Number(a - b))
            }
            _ => None,
        };
    }
    if let Some((left, operator, right)) = split_operator(value, &['*', '/']) {
        return match (
            evaluate_font_size_calc(left, inherited_size)?,
            evaluate_font_size_calc(right, inherited_size)?,
            operator,
        ) {
            (FontCalcValue::Number(a), FontCalcValue::Length(b), '*')
            | (FontCalcValue::Length(b), FontCalcValue::Number(a), '*') => {
                Some(FontCalcValue::Length(a * b))
            }
            (FontCalcValue::Length(a), FontCalcValue::Number(b), '/') if b != 0.0 => {
                Some(FontCalcValue::Length(a / b))
            }
            (FontCalcValue::Number(a), FontCalcValue::Number(b), '*') => {
                Some(FontCalcValue::Number(a * b))
            }
            (FontCalcValue::Number(a), FontCalcValue::Number(b), '/') if b != 0.0 => {
                Some(FontCalcValue::Number(a / b))
            }
            _ => None,
        };
    }
    if let Some(inner) = value
        .strip_prefix("calc(")
        .and_then(|value| value.strip_suffix(')'))
    {
        return evaluate_font_size_calc(inner, inherited_size);
    }
    if let Some(inner) = value
        .strip_prefix('(')
        .and_then(|value| value.strip_suffix(')'))
    {
        return evaluate_font_size_calc(inner, inherited_size);
    }
    if let Ok(number) = value.parse::<f32>() {
        return number.is_finite().then_some(FontCalcValue::Number(number));
    }
    parse_font_size(value, inherited_size).map(FontCalcValue::Length)
}

pub(crate) fn parse_font_line_height(value: &str, font_size: f32) -> Option<f32> {
    let value = value.trim();
    let ratio = if value.eq_ignore_ascii_case("normal") {
        Some(1.2)
    } else if let Some(number) = value.strip_suffix("rem") {
        number
            .trim()
            .parse::<f32>()
            .ok()
            .map(|number| number * 16.0 / font_size.max(1.0))
    } else if let Some(number) = value.strip_suffix("em") {
        number.trim().parse::<f32>().ok()
    } else if let Some(number) = value.strip_suffix("ex") {
        number.trim().parse::<f32>().ok().map(|number| number * 0.5)
    } else if let Some(number) = value.strip_suffix('%') {
        number
            .trim()
            .parse::<f32>()
            .ok()
            .map(|number| number / 100.0)
    } else if let Ok(number) = value.parse::<f32>() {
        Some(number)
    } else {
        parse_px(value).map(|px| px / font_size.max(1.0))
    };
    ratio.filter(|number| number.is_finite() && *number >= 0.0)
}

pub(crate) fn computed_line_height_length(value: &str, font_size: f32, ratio: f32) -> Option<f32> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("normal") || value.parse::<f32>().is_ok() {
        None
    } else {
        Some(font_size * ratio)
    }
}

fn parse_word_break(value: &str) -> w3cos_std::style::WordBreak {
    use w3cos_std::style::WordBreak;
    match value.trim() {
        "normal" => WordBreak::Normal,
        "break-all" => WordBreak::BreakAll,
        "keep-all" => WordBreak::KeepAll,
        "break-word" => WordBreak::BreakWord,
        _ => WordBreak::Normal,
    }
}

fn parse_overflow_wrap(value: &str) -> w3cos_std::style::WordBreak {
    use w3cos_std::style::WordBreak;
    match value.trim() {
        "anywhere" | "break-word" => WordBreak::BreakWord,
        _ => WordBreak::Normal,
    }
}

#[cfg(test)]
mod overflow_wrap_tests {
    use super::*;

    #[test]
    fn overflow_wrap_anywhere_updates_line_breaking_style() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("overflow-wrap", "anywhere");
        assert_eq!(
            declaration.to_style().word_break(),
            w3cos_std::style::WordBreak::BreakWord
        );
    }
}

#[cfg(test)]
mod font_family_validity_tests {
    use super::*;

    #[test]
    fn accepts_family_names_that_are_identifiers() {
        for value in [
            "Ahem",
            "serif",
            "monospace,serif",
            "test, foo, Ahem",
            "test-foo, Ahem",
            "test_foo, Ahem",
            "_testfoo, Ahem",
            "-testfoo, Ahem",
            "test-_foo, Ahem",
            "test\\foo, Ahem",
            "\\testfoo, Ahem",
            "Ahem\\!",
            "Courier New, Ahem",
            "\"White Space\", serif",
            "\"CSSTest Verify\"",
            "inherit foo, \"CSSTest Fallback\"",
            "foo inherit, \"CSSTest Fallback\"",
            "fooinherit, \"CSSTest Fallback\"",
            "inheritfoo, \"CSSTest Fallback\"",
            "testfoo _5, Ahem",
            "testfoo _5bar, Ahem",
            "_5testfoo, Ahem",
        ] {
            assert!(
                is_valid_font_family_value(value),
                "expected {value:?} to be a valid font-family value"
            );
        }
    }

    #[test]
    fn accepts_css_wide_keywords_and_unresolved_variables() {
        for value in ["inherit", "initial", "unset", "revert", "revert-layer"] {
            assert!(
                is_valid_font_family_value(value),
                "expected {value:?} to be valid"
            );
        }
        // `var()` is substituted after the declaration has been validated.
        assert!(is_valid_font_family_value("var(--mono)"));
        assert!(is_valid_font_family_value("var(--mono), Ahem"));
    }

    #[test]
    fn rejects_unquoted_invalid_characters() {
        for value in [
            "test!foo, Ahem",
            "test@foo, Ahem",
            "test#foo, Ahem",
            "test$foo, Ahem",
            "test%foo, Ahem",
            "test^foo, Ahem",
            "test&foo, Ahem",
            "test*foo, Ahem",
            "test=foo, Ahem",
            "test+foo, Ahem",
            "test|foo, Ahem",
            "test:foo, Ahem",
            "test.foo, Ahem",
            "test/foo, Ahem",
            "test?foo, Ahem",
            "test`foo, Ahem",
            "test~foo, Ahem",
            "test)foo, Ahem",
            "test(foo, Ahem",
            "test(foo), Ahem",
            "test{foo}, Ahem",
            "test{foo, Ahem",
            "test}foo, Ahem",
            "test]foo, Ahem",
            "test[foo, Ahem",
            "test[foo], Ahem",
            "test\"foo, Ahem",
            "test\"foo\", Ahem",
            "test'foo, Ahem",
            "test'foo', Ahem",
            "Ahem!",
            "Ahem, foo(bar), sans-serif",
            "Ahem, foo{bar}, sans-serif",
        ] {
            assert!(
                !is_valid_font_family_value(value),
                "expected {value:?} to be an invalid font-family value"
            );
        }
    }

    #[test]
    fn rejects_family_names_that_are_not_identifiers() {
        for value in [
            // A family name must not start with a digit.
            "1996, Ahem",
            "5testfoo, serif",
            "-5testfoo, serif",
            "test 5foo, serif",
            "testfoo 5-0, serif",
            "testfoo -5, serif",
            "testfoo -5bar, serif",
            "testfoo 5_0, serif",
            // An identifier must not start with two consecutive hyphens.
            "--foo bar, \"CSSTest Fallback\"",
            "bar --foo, \"CSSTest Fallback\"",
            // A lone keyword is reserved and cannot name a font.
            "inherit, \"CSSTest Fallback\"",
            "\"CSSTest Fallback\", inherit",
            // A family name is either one string or one or more identifiers.
            "\"inherit\" foo, \"CSSTest Fallback\"",
            // Empty list items are not family names.
            "",
            "Ahem,",
            ", Ahem",
        ] {
            assert!(
                !is_valid_font_family_value(value),
                "expected {value:?} to be an invalid font-family value"
            );
        }
    }

    #[test]
    fn invalid_declaration_keeps_the_previous_value() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-family", "Ahem");
        declaration.set_property("font-family", "5testfoo, serif");
        assert_eq!(
            declaration.to_style().font_family.as_deref(),
            Some("Ahem"),
            "an invalid declaration must not replace the previous font family"
        );
        declaration.set_property("font-family", "test\"foo, Ahem");
        assert_eq!(declaration.to_style().font_family.as_deref(), Some("Ahem"));
    }

    #[test]
    fn quoted_family_names_are_accepted() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-family", "\"Times New Roman\"");
        assert!(declaration.to_style().font_family.is_some());
        declaration.set_property("font-family", "'Arial'");
        assert!(declaration.to_style().font_family.is_some());
    }

    #[test]
    fn unquoted_font_family_collapses_identifier_whitespace() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-family", "  White\t \n Space  ");
        assert_eq!(
            declaration.to_style().font_family.as_deref(),
            Some("White Space")
        );
        declaration.set_property("font-family", "White   Space, serif");
        assert_eq!(
            declaration.to_style().font_family.as_deref(),
            Some("White Space, serif")
        );
        declaration.set_property("font-family", "\"White   Space\", serif");
        assert_eq!(
            declaration.to_style().font_family.as_deref(),
            Some("\"White   Space\", serif")
        );
    }
}

#[cfg(test)]
mod font_shorthand_tests {
    use super::*;

    #[test]
    fn normal_line_height_is_distinct_from_an_explicit_same_ratio() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("line-height", "normal");
        assert!(declaration.to_style().line_height_is_normal());
        declaration.set_property("line-height", "1.2");
        assert!(!declaration.to_style().line_height_is_normal());
        declaration.set_property("font", "20px Ahem");
        assert!(declaration.to_style().line_height_is_normal());
        declaration.set_property("font", "20px/1.2 Ahem");
        assert!(!declaration.to_style().line_height_is_normal());
        declaration.set_property("font", "20px/normal Ahem");
        assert!(declaration.to_style().line_height_is_normal());
    }

    #[test]
    fn font_shorthand_without_a_slash_resets_an_explicit_line_height() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("line-height", "2");
        declaration.set_property("font", "20px Ahem");
        assert_eq!(
            declaration.to_style().line_height,
            Style::default().line_height
        );
        declaration.set_property("font", "20px/1.5 Ahem");
        assert_eq!(declaration.to_style().line_height, 1.5);
    }

    #[test]
    fn font_shorthand_preserves_unitless_line_height() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font", "1em/1.25 serif");

        let style = declaration.to_style();
        assert_eq!(style.line_height, 1.25);
        assert_eq!(style.font_family.as_deref(), Some("serif"));
    }

    #[test]
    fn small_caps_longhand_and_shorthand_preserve_font_variant() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-variant", "small-caps");
        assert_eq!(declaration.get_property("font-variant"), "small-caps");
        declaration.set_property("font-variant", "unsupported");
        assert_eq!(declaration.get_property("font-variant"), "small-caps");
        declaration.set_property("font", "small-caps 96px serif");
        assert_eq!(declaration.get_property("font-variant"), "small-caps");
        declaration.set_property("font", "16px serif");
        assert_eq!(declaration.get_property("font-variant"), "normal");
    }

    #[test]
    fn font_shorthand_resolves_em_line_height_against_its_font_size() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font", "16px/1em Ahem");

        let style = declaration.to_style();
        assert_eq!(style.font_size, 16.0);
        assert_eq!(style.line_height, 1.0);
        assert_eq!(style.font_family.as_deref(), Some("Ahem"));
    }

    #[test]
    fn line_height_longhand_resolves_em_against_the_computed_font_size() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "20px");
        declaration.set_property("line-height", "1em");

        assert_eq!(declaration.to_style().line_height, 1.0);
    }

    /// `font-051` is `font: serif` on a span inside `font: 100px/1 Ahem`, and
    /// expects the span to keep Ahem at 100px: a shorthand with no font-size is
    /// an invalid declaration, not a family-only shorthand.
    #[test]
    fn font_shorthand_without_a_font_size_is_invalid() {
        assert!(!is_valid_font_shorthand_value("serif"));
        assert!(!is_valid_font_shorthand_value("Arial, sans-serif"));
        assert!(!is_valid_font_shorthand_value("bold"));

        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font", "100px/1 Ahem");
        declaration.set_property("font", "serif");
        let style = declaration.to_style();
        assert_eq!(style.font_size, 100.0);
        assert_eq!(style.font_family.as_deref(), Some("Ahem"));
    }

    /// `font-146` is `font: 4em/-2em serif`; a negative line-height invalidates
    /// the whole declaration, so the size and family must not survive it.
    #[test]
    fn font_shorthand_with_a_negative_line_height_is_invalid() {
        assert!(!is_valid_font_shorthand_value("4em/-2em serif"));
        assert!(is_valid_font_shorthand_value("4em/0 serif"));
        assert!(is_valid_font_shorthand_value("4em/2em serif"));

        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "20px");
        declaration.set_property("font", "4em/-2em serif");
        assert_eq!(declaration.to_style().font_size, 20.0);
    }

    #[test]
    fn negative_line_height_longhand_preserves_previous_valid_value() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "20px");
        declaration.set_property("line-height", "2em");
        declaration.set_property("line-height", "-1em");
        assert_eq!(declaration.to_style().line_height, 2.0);
        assert_eq!(declaration.to_style().line_height_computed_px(), Some(40.0));
        assert!(
            !declaration
                .inline_declarations
                .iter()
                .any(|(_, value)| value == "-1em")
        );
    }

    #[test]
    fn negative_zero_line_height_is_valid_but_negative_magnitude_is_not() {
        for value in ["-0", "-0px", "-0pt", "-0em", "-0%"] {
            assert_eq!(parse_font_line_height(value, 20.0), Some(0.0), "{value}");
            assert!(is_valid_font_line_height_token(value), "{value}");
        }
        for value in ["-1", "-1px", "-1pt", "-1em", "-1%"] {
            assert_eq!(parse_font_line_height(value, 20.0), None, "{value}");
            assert!(!is_valid_font_line_height_token(value), "{value}");
        }
    }

    #[test]
    fn contain_intrinsic_longhands_set_one_axis() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("contain-intrinsic-inline-size", "100px");
        declaration.set_property("contain-intrinsic-block-size", "auto 50px");
        let marker = |d: &CSSStyleDeclaration| {
            d.inner.custom_properties().as_ref().and_then(|p| {
                p.get(super::CONTAIN_INTRINSIC_SIZE_PROPERTY)
                    .map(str::to_string)
            })
        };
        assert_eq!(marker(&declaration).as_deref(), Some("100 50"));
        declaration.set_property("contain-intrinsic-width", "none");
        assert_eq!(marker(&declaration).as_deref(), Some("none 50"));
        declaration.set_property("contain-intrinsic-height", "none");
        assert_eq!(marker(&declaration), None);
    }

    /// Margins keep a mixed `calc()` (which may be negative) for LayoutNG.
    #[test]
    fn margin_calc_parses_percent_and_px() {
        use w3cos_std::style::Spacing;
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("margin-left", "calc(10% + 100px)");
        declaration.set_property("margin-top", "calc(50% - 20px)");
        declaration.set_property("margin-right", "calc(5px + 7px)");
        let style = declaration.inner.clone();
        assert_eq!(
            style.margin.left,
            Spacing::Calc {
                percent: 10.0,
                px: 100.0
            }
        );
        assert_eq!(
            style.margin.top,
            Spacing::Calc {
                percent: 50.0,
                px: -20.0
            }
        );
        assert_eq!(style.margin.right, Spacing::Px(12.0));
        declaration.set_property("margin", "calc(10px + 5%) 0");
        let style = declaration.inner.clone();
        assert_eq!(
            style.margin.bottom,
            Spacing::Calc {
                percent: 5.0,
                px: 10.0
            }
        );
    }

    /// Padding keeps a mixed `calc()` (floored at zero once resolved) and
    /// floors a pure length or percentage straight away.
    #[test]
    fn padding_calc_parses_percent_and_px() {
        use w3cos_std::style::Spacing;
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("padding-left", "calc(25% + 10px)");
        declaration.set_property("padding-top", "calc(100px - 50%)");
        declaration.set_property("padding-right", "calc(5px - 20px)");
        declaration.set_property("padding-bottom", "calc(10% * 2)");
        let style = declaration.inner.clone();
        assert_eq!(
            style.padding.left,
            Spacing::PaddingCalc {
                percent: 25.0,
                px: 10.0
            }
        );
        assert_eq!(
            style.padding.top,
            Spacing::PaddingCalc {
                percent: -50.0,
                px: 100.0
            }
        );
        assert_eq!(style.padding.right, Spacing::Px(0.0));
        assert_eq!(style.padding.bottom, Spacing::Percent(20.0));
        declaration.set_property("padding", "calc(10% + 5px) 0");
        assert_eq!(
            declaration.inner.padding.bottom,
            Spacing::PaddingCalc {
                percent: 10.0,
                px: 5.0
            }
        );
    }

    /// Size properties keep a mixed `calc()` for LayoutNG to resolve.
    #[test]
    fn size_calc_parses_percent_and_px() {
        use w3cos_std::style::Dimension;
        assert_eq!(
            super::parse_size_calc("calc(10% + 50px)"),
            Some(Dimension::calc_percent_px(10.0, 50.0))
        );
        assert_eq!(
            super::parse_size_calc("calc((100% - 20px) / 2)"),
            Some(Dimension::calc_percent_px(50.0, -10.0))
        );
        assert_eq!(
            super::parse_size_calc("calc(20px + 5px)"),
            Some(Dimension::Px(25.0))
        );
        assert_eq!(
            super::parse_size_calc("calc(50% * 2)"),
            Some(Dimension::Percent(100.0))
        );
        assert_eq!(super::parse_size_calc("calc(10% + 2em)"), None);
        assert_eq!(super::parse_size_calc("calc(10%+5px)"), None);
        assert_eq!(super::parse_size_calc("10px"), None);
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("width", "calc(10% + 50px)");
        assert_eq!(
            declaration.to_style().width,
            Dimension::calc_percent_px(10.0, 50.0)
        );
    }

    /// `font-148` puts a length-valued `calc()` where the size belongs.
    #[test]
    fn font_shorthand_accepts_length_valued_calc_size() {
        assert!(is_valid_font_shorthand_value("calc(10 * 10px) sans-serif"));
        assert!(!is_valid_font_shorthand_value(
            "calc(10px * 10px) sans-serif"
        ));
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font", "calc(10 * 10px) sans-serif");
        assert_eq!(declaration.to_style().font_size, 100.0);
        assert_eq!(
            declaration.to_style().font_family.as_deref(),
            Some("sans-serif")
        );

        for (value, expected) in [
            ("calc(10px + 5px * 2) serif", 20.0),
            ("calc((10px + 5px) * 2) serif", 30.0),
            ("calc(10px / 2) serif", 5.0),
        ] {
            assert!(is_valid_font_shorthand_value(value), "{value}");
            declaration.set_property("font", value);
            assert_eq!(declaration.to_style().font_size, expected, "{value}");
        }
    }

    #[test]
    fn font_shorthand_requires_a_family_after_the_size() {
        assert!(!is_valid_font_shorthand_value("12px"));
        assert!(!is_valid_font_shorthand_value("12px/1.2"));
        assert!(is_valid_font_shorthand_value("12px Ahem"));
        assert!(is_valid_font_shorthand_value("12px/1.2 Ahem"));
        assert!(is_valid_font_shorthand_value(
            "italic small-caps bold 12px/1.2 Ahem"
        ));
        assert!(is_valid_font_shorthand_value(
            "12px/1.2 \"White Space\", serif"
        ));
    }

    /// The keywords stand in for the whole value, and `var()` is substituted
    /// only after validation, so both forms have to be accepted here.
    #[test]
    fn font_shorthand_keywords_stay_valid() {
        assert!(is_valid_font_shorthand_value("inherit"));
        assert!(is_valid_font_shorthand_value("small-caption"));
        assert!(is_valid_font_shorthand_value("var(--font)"));
    }

    /// `shand-font-000` and `shand-font-001` declare `font-weight: bold` and
    /// then a `font` shorthand that omits the weight; the shorthand has to reset
    /// it, or the paragraph stays bold.
    #[test]
    fn font_shorthand_resets_an_omitted_weight_and_style() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-weight", "bold");
        declaration.set_property("font-style", "italic");
        declaration.set_property("font", "1em/normal serif");

        let style = declaration.to_style();
        assert_eq!(style.font_weight, Style::default().font_weight);
        assert_eq!(style.font_style, Style::default().font_style);

        declaration.set_property("font", "bold italic 1em/normal serif");
        let style = declaration.to_style();
        assert_eq!(style.font_weight, 700);
        assert_eq!(style.font_style, w3cos_std::style::FontStyle::Italic);
    }

    /// Every unit the `font-size-0xx` family exercises, plus the percentage and
    /// the bare number. `-0` is a valid zero length and must stay accepted.
    #[test]
    fn negative_font_sizes_are_rejected_in_every_unit() {
        for value in [
            "-10px", "-1cm", "-1mm", "-1in", "-1pt", "-1pc", "-1em", "-1rem", "-1ex", "-1%",
        ] {
            assert!(
                is_negative_font_size_value(value),
                "{value} should be negative"
            );
        }
        for value in [
            "0",
            "0px",
            "10px",
            "1cm",
            "1in",
            "1pt",
            "1pc",
            "1em",
            "1rem",
            "1ex",
            "1%",
            "larger",
            "xx-small",
            "var(--size)",
            "calc(10 * 10px)",
        ] {
            assert!(
                !is_negative_font_size_value(value),
                "{value} should not be negative"
            );
        }
        for value in [
            "-0", "-0px", "-0cm", "-0mm", "-0in", "-0pt", "-0pc", "-0em", "-0ex", "-0%",
        ] {
            assert!(
                !is_negative_font_size_value(value),
                "{value} is a zero length, not a negative one"
            );
        }
    }

    /// A rejected declaration must not apply *and* must not survive as the
    /// winning declaration: `font-size-123` is `font-size: 20px; font-size:
    /// -10px`, so the 20px has to stand.
    #[test]
    fn a_negative_font_size_leaves_the_previous_declaration_alone() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "20px");
        declaration.set_property("font-size", "-10px");
        assert_eq!(declaration.to_style().font_size, 20.0);

        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "0");
        declaration.set_property("font-size", "-1cm");
        assert_eq!(declaration.to_style().font_size, 0.0);
    }

    /// A negative size has no size slot, so the shorthand is invalid as a whole
    /// rather than valid with a strange size.
    #[test]
    fn a_font_shorthand_with_a_negative_size_is_invalid() {
        assert!(!is_valid_font_shorthand_value("-10px Ahem"));
        assert!(!is_valid_font_shorthand_value("bold -1em/2 Ahem"));
        assert!(is_valid_font_shorthand_value("0px Ahem"));
    }
}

fn parse_cursor(value: &str) -> w3cos_std::style::Cursor {
    use w3cos_std::style::Cursor;
    match value.trim() {
        "default" => Cursor::Default,
        "pointer" => Cursor::Pointer,
        "text" => Cursor::Text,
        "move" => Cursor::Move,
        "grab" => Cursor::Grab,
        "grabbing" => Cursor::Grabbing,
        "not-allowed" => Cursor::NotAllowed,
        "crosshair" => Cursor::Crosshair,
        "help" => Cursor::Help,
        "wait" => Cursor::Wait,
        "progress" => Cursor::Progress,
        "col-resize" => Cursor::ColResize,
        "row-resize" => Cursor::RowResize,
        "none" => Cursor::None,
        _ => Cursor::Default,
    }
}

fn parse_pointer_events(value: &str) -> w3cos_std::style::PointerEvents {
    use w3cos_std::style::PointerEvents;
    match value.trim() {
        "auto" => PointerEvents::Auto,
        "none" => PointerEvents::None,
        _ => PointerEvents::Auto,
    }
}

fn parse_user_select(value: &str) -> w3cos_std::style::UserSelect {
    use w3cos_std::style::UserSelect;
    match value.trim() {
        "auto" => UserSelect::Auto,
        "none" => UserSelect::None,
        "text" => UserSelect::Text,
        "all" => UserSelect::All,
        _ => UserSelect::Auto,
    }
}

fn parse_visibility(value: &str) -> w3cos_std::style::Visibility {
    use w3cos_std::style::Visibility;
    match value.trim() {
        "visible" => Visibility::Visible,
        "hidden" => Visibility::Hidden,
        "collapse" => Visibility::Collapse,
        _ => Visibility::Visible,
    }
}

fn parse_vertical_align_length(value: &str, style: &Style) -> Option<f32> {
    value
        .strip_suffix("rem")
        .and_then(|number| number.trim().parse::<f32>().ok())
        .map(|number| number * 16.0)
        .or_else(|| {
            value
                .strip_suffix("em")
                .and_then(|number| number.trim().parse::<f32>().ok())
                .map(|number| number * style.font_size)
        })
        .or_else(|| {
            value
                .strip_suffix("ex")
                .and_then(|number| number.trim().parse::<f32>().ok())
                .map(|number| number * style.font_size * 0.5)
        })
        .or_else(|| {
            value
                .strip_suffix('%')
                .and_then(|number| number.trim().parse::<f32>().ok())
                .map(|number| number * style.font_size * style.line_height / 100.0)
        })
        .or_else(|| parse_px(value))
}

fn parse_align_self(value: &str) -> w3cos_std::style::AlignSelf {
    use w3cos_std::style::AlignSelf;
    match value.trim() {
        "auto" => AlignSelf::Auto,
        "flex-start" | "start" => AlignSelf::FlexStart,
        "flex-end" | "end" => AlignSelf::FlexEnd,
        "center" => AlignSelf::Center,
        "baseline" => AlignSelf::Baseline,
        "stretch" => AlignSelf::Stretch,
        _ => AlignSelf::Auto,
    }
}

fn parse_align_content(value: &str) -> w3cos_std::style::AlignContent {
    use w3cos_std::style::AlignContent;
    match value.trim() {
        "flex-start" | "start" => AlignContent::FlexStart,
        "flex-end" | "end" => AlignContent::FlexEnd,
        "center" => AlignContent::Center,
        "space-between" => AlignContent::SpaceBetween,
        "space-around" => AlignContent::SpaceAround,
        "space-evenly" => AlignContent::SpaceEvenly,
        "stretch" => AlignContent::Stretch,
        _ => AlignContent::Stretch,
    }
}

fn parse_outline_style(value: &str) -> w3cos_std::style::OutlineStyle {
    use w3cos_std::style::OutlineStyle;
    match value.trim() {
        "none" => OutlineStyle::None,
        "solid" => OutlineStyle::Solid,
        "dashed" => OutlineStyle::Dashed,
        "dotted" => OutlineStyle::Dotted,
        "double" => OutlineStyle::Double,
        "groove" => OutlineStyle::Groove,
        "ridge" => OutlineStyle::Ridge,
        "inset" => OutlineStyle::Inset,
        "outset" => OutlineStyle::Outset,
        _ => OutlineStyle::None,
    }
}

fn parse_transition(value: &str) -> Option<w3cos_std::style::Transition> {
    use w3cos_std::style::{Easing, Transition, TransitionProperty};
    let parts = split_css_whitespace(value);
    if parts.is_empty() || value.trim().eq_ignore_ascii_case("none") {
        return None;
    }

    let property = match parts[0].as_str() {
        "all" => TransitionProperty::All,
        "opacity" => TransitionProperty::Opacity,
        "transform" => TransitionProperty::Transform,
        "background" | "background-color" => TransitionProperty::Background,
        "color" => TransitionProperty::Color,
        p => TransitionProperty::Custom(p.to_string()),
    };
    let mut times = parts.iter().skip(1).filter_map(|part| parse_time_ms(part));
    let duration_ms = times.next().unwrap_or(0);
    let delay_ms = times.next().unwrap_or(0);
    let easing = parts
        .iter()
        .skip(1)
        .find_map(|part| parse_easing(part))
        .unwrap_or(Easing::Ease);

    Some(Transition {
        property,
        duration_ms,
        easing,
        delay_ms,
    })
}

fn parse_animation(value: &str) -> Option<w3cos_std::style::Animation> {
    use w3cos_std::style::{
        Animation, AnimationDirection, AnimationFillMode, AnimationIterationCount, Easing,
    };
    let parts = split_css_whitespace(value);
    if parts.is_empty() || value.trim().eq_ignore_ascii_case("none") {
        return None;
    }
    // The first <time> is the duration, the second the (signed) delay.
    let mut times = parts.iter().filter_map(|part| parse_signed_time_ms(part));
    let duration_ms = times.next().unwrap_or(0).max(0) as u32;
    let delay_ms = times.next().unwrap_or(0);
    let easing = parts
        .iter()
        .find_map(|part| parse_easing(part))
        .unwrap_or(Easing::Ease);
    let iteration_count = if parts.iter().any(|part| part == "infinite") {
        AnimationIterationCount::Infinite
    } else {
        parts
            .iter()
            .find_map(|part| part.parse::<u32>().ok())
            .map(AnimationIterationCount::Count)
            .unwrap_or(AnimationIterationCount::Once)
    };
    let direction = if parts.iter().any(|part| part == "alternate-reverse") {
        AnimationDirection::AlternateReverse
    } else if parts.iter().any(|part| part == "alternate") {
        AnimationDirection::Alternate
    } else if parts.iter().any(|part| part == "reverse") {
        AnimationDirection::Reverse
    } else {
        AnimationDirection::Normal
    };
    let fill_mode = if parts.iter().any(|part| part == "forwards") {
        AnimationFillMode::Forwards
    } else if parts.iter().any(|part| part == "backwards") {
        AnimationFillMode::Backwards
    } else if parts.iter().any(|part| part == "both") {
        AnimationFillMode::Both
    } else {
        AnimationFillMode::None
    };
    let name = parts
        .iter()
        .rev()
        .find(|part| {
            parse_time_ms(part).is_none()
                && parse_easing(part).is_none()
                && !matches!(
                    part.as_str(),
                    "infinite"
                        | "normal"
                        | "reverse"
                        | "alternate"
                        | "alternate-reverse"
                        | "none"
                        | "forwards"
                        | "backwards"
                        | "both"
                        | "running"
                        | "paused"
                )
                && part.parse::<f32>().is_err()
        })?
        .to_string();
    Some(Animation {
        name,
        duration_ms,
        easing,
        delay_ms,
        iteration_count,
        direction,
        fill_mode,
        paused: parts.iter().any(|part| part.eq_ignore_ascii_case("paused")),
    })
}

fn animation_longhand(
    slot: &mut Option<w3cos_std::style::Animation>,
) -> &mut w3cos_std::style::Animation {
    use w3cos_std::style::{
        Animation, AnimationDirection, AnimationFillMode, AnimationIterationCount, Easing,
    };
    slot.get_or_insert_with(|| Animation {
        name: "none".to_string(),
        duration_ms: 0,
        easing: Easing::Ease,
        delay_ms: 0,
        iteration_count: AnimationIterationCount::Once,
        direction: AnimationDirection::Normal,
        fill_mode: AnimationFillMode::None,
        paused: false,
    })
}

fn parse_signed_time_ms(value: &str) -> Option<i32> {
    let value = value.trim();
    let ms = if let Some(ms) = value.strip_suffix("ms") {
        ms.parse::<f64>().ok()?
    } else if let Some(seconds) = value.strip_suffix('s') {
        seconds.parse::<f64>().ok()? * 1000.0
    } else {
        return None;
    };
    ms.is_finite()
        .then(|| ms.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32)
}

fn parse_time_ms(value: &str) -> Option<u32> {
    let value = value.trim();
    if let Some(ms) = value.strip_suffix("ms") {
        ms.parse::<f32>().ok().map(|value| value.max(0.0) as u32)
    } else if let Some(seconds) = value.strip_suffix('s') {
        seconds
            .parse::<f32>()
            .ok()
            .map(|value| (value.max(0.0) * 1000.0) as u32)
    } else {
        None
    }
}

pub(crate) fn parse_easing(value: &str) -> Option<w3cos_std::style::Easing> {
    use w3cos_std::style::{Easing, StepPosition};
    match value.trim() {
        "linear" => Some(Easing::Linear),
        "ease" => Some(Easing::Ease),
        "ease-in" => Some(Easing::EaseIn),
        "ease-out" => Some(Easing::EaseOut),
        "ease-in-out" => Some(Easing::EaseInOut),
        value if value.starts_with("cubic-bezier(") && value.ends_with(')') => {
            let values = value[13..value.len() - 1]
                .split(',')
                .map(str::trim)
                .map(str::parse::<f32>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let [x1, y1, x2, y2] = values.as_slice() else {
                return None;
            };
            // The x control points define time and must remain in [0, 1].
            // CSS permits y values outside that interval for overshoot curves.
            if !(0.0..=1.0).contains(x1) || !(0.0..=1.0).contains(x2) {
                return None;
            }
            Some(Easing::CubicBezier(*x1, *y1, *x2, *y2))
        }
        value if value.starts_with("steps(") && value.ends_with(')') => {
            let inner = &value[6..value.len() - 1];
            let mut parts = inner.split(',').map(str::trim);
            let count = parts.next()?.parse::<u32>().ok()?.max(1);
            let position = match parts.next().unwrap_or("jump-end") {
                "start" | "jump-start" => StepPosition::JumpStart,
                "jump-none" => StepPosition::JumpNone,
                "jump-both" => StepPosition::JumpBoth,
                _ => StepPosition::JumpEnd,
            };
            Some(Easing::Steps(count, position))
        }
        _ => None,
    }
}

fn easing_to_css(easing: w3cos_std::style::Easing) -> String {
    use w3cos_std::style::{Easing, StepPosition};
    match easing {
        Easing::Ease => "ease".to_string(),
        Easing::Linear => "linear".to_string(),
        Easing::EaseIn => "ease-in".to_string(),
        Easing::EaseOut => "ease-out".to_string(),
        Easing::EaseInOut => "ease-in-out".to_string(),
        Easing::CubicBezier(x1, y1, x2, y2) => {
            format!("cubic-bezier({x1}, {y1}, {x2}, {y2})")
        }
        Easing::Steps(count, position) => {
            let position = match position {
                StepPosition::JumpStart => "jump-start",
                StepPosition::JumpEnd => "jump-end",
                StepPosition::JumpNone => "jump-none",
                StepPosition::JumpBoth => "jump-both",
            };
            format!("steps({count}, {position})")
        }
    }
}

fn transition_to_css(transition: &w3cos_std::style::Transition) -> String {
    use w3cos_std::style::TransitionProperty;
    let property = match &transition.property {
        TransitionProperty::All => "all",
        TransitionProperty::Opacity => "opacity",
        TransitionProperty::Transform => "transform",
        TransitionProperty::Background => "background",
        TransitionProperty::Color => "color",
        TransitionProperty::Custom(property) => property,
    };
    format!(
        "{property} {}ms {} {}ms",
        transition.duration_ms,
        easing_to_css(transition.easing),
        transition.delay_ms
    )
}

fn animation_to_css(animation: &w3cos_std::style::Animation) -> String {
    format!(
        "{} {}ms {} {}ms",
        animation.name,
        animation.duration_ms,
        easing_to_css(animation.easing),
        animation.delay_ms
    )
}

fn transform_to_css(transform: w3cos_std::style::Transform2D) -> String {
    if transform.is_identity() {
        "none".to_string()
    } else {
        format!(
            "matrix({}, {}, {}, {}, {}, {})",
            transform.scale_x,
            0.0,
            0.0,
            transform.scale_y,
            transform.translate_x,
            transform.translate_y
        )
    }
}

/// `PreWrap` -> `pre-wrap`, `NotAllowed` -> `not-allowed`.
fn debug_kebab(debug: &str) -> String {
    let mut out = String::with_capacity(debug.len() + 4);
    for (index, c) in debug.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if index > 0 {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn camel_to_kebab_name(name: &str) -> String {
    if name.contains('-') {
        return name.to_string();
    }
    debug_kebab(name)
}

fn color_to_hex(color: Color) -> String {
    if color.a == 255 {
        format!("#{:02x}{:02x}{:02x}", color.r, color.g, color.b)
    } else {
        format!(
            "rgba({}, {}, {}, {})",
            color.r,
            color.g,
            color.b,
            (f32::from(color.a) / 255.0 * 1000.0).round() / 1000.0
        )
    }
}

fn gap_to_css(gap: f32) -> String {
    if gap == 0.0 {
        "normal".to_string()
    } else {
        format!("{gap}px")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn break_spaces_is_pre_wrap_with_the_break_spaces_flag() {
        let mut declaration = super::CSSStyleDeclaration::new();
        declaration.set_property("white-space", "break-spaces");
        assert_eq!(
            declaration.inner.white_space(),
            w3cos_std::style::WhiteSpace::PreWrap
        );
        assert!(declaration.inner.break_spaces());
        declaration.set_property("white-space", "pre-wrap");
        assert_eq!(
            declaration.inner.white_space(),
            w3cos_std::style::WhiteSpace::PreWrap
        );
        assert!(!declaration.inner.break_spaces());
    }

    #[test]
    fn translate_percentages_are_split_from_the_pixel_translation() {
        use super::parse_translate_percent as pct;
        assert_eq!(pct("translateX(-50%)").as_deref(), Some("-50,0"));
        assert_eq!(pct("translateY(25%)").as_deref(), Some("0,25"));
        assert_eq!(pct("translate(-100%, 10%)").as_deref(), Some("-100,10"));
        assert_eq!(pct("translate(50%, 3px)").as_deref(), Some("50,0"));
        assert_eq!(pct("translate(5px)"), None);
        assert_eq!(pct("translateX(10px) scale(2)"), None);
        assert_eq!(pct("none"), None);
    }

    #[test]
    fn resize_keywords_round_trip_and_invalid_values_keep_the_valid_declaration() {
        let mut declaration = super::CSSStyleDeclaration::new();
        assert_eq!(declaration.get_property("resize"), "none");
        for value in ["both", "horizontal", "vertical", "block", "inline", "none"] {
            declaration.set_property("resize", value);
            assert_eq!(declaration.get_property("resize"), value);
            declaration.set_property("resize", "sideways");
            assert_eq!(
                declaration.get_property("resize"),
                value,
                "invalid resize must not replace its winner"
            );
        }
    }

    #[test]
    fn explicit_decoration_color_is_independent_of_text_color() {
        let mut declaration = super::CSSStyleDeclaration::new();
        declaration.set_property("color", "green");
        declaration.set_property("text-decoration", "underline");
        declaration.set_property("text-decoration-color", "black");
        assert_eq!(declaration.get_property("text-decoration-color"), "black");
        assert_eq!(declaration.inner.color, Color::rgb(0, 128, 0));
        declaration.set_property("text-decoration-color", "not-a-color");
        assert_eq!(declaration.get_property("text-decoration-color"), "black");
        declaration.set_property("text-decoration-color", "currentColor");
        assert_eq!(
            declaration.get_property("text-decoration-color"),
            "currentcolor"
        );
    }

    #[test]
    fn font_weight_keywords_override_existing_numeric_weight() {
        let mut declaration = super::CSSStyleDeclaration::default();
        declaration.set_property("font-weight", "700");
        declaration.set_property("font-weight", "normal");
        assert_eq!(declaration.inner.font_weight, 400);
        declaration.set_property("font-weight", "bold");
        assert_eq!(declaration.inner.font_weight, 700);
    }
    use super::*;

    #[test]
    fn multicol_declarations_reach_the_typed_layout_style() {
        for (name, value) in [
            ("column-width", "100px"),
            ("column-count", "3"),
            ("column-fill", "auto"),
            ("columns", "3 100px"),
        ] {
            let mut declaration = CSSStyleDeclaration::new();
            let initial = declaration.inner.clone();
            declaration.set_property(name, value);
            assert_ne!(
                declaration.inner, initial,
                "{name}:{value} must affect layout style, not just CSSOM source text"
            );
        }
    }

    #[test]
    fn repeated_set_property_replaces_the_same_declaration() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("top", "1px");
        declaration.set_property("left", "2px");
        declaration.set_property("top", "4px");
        declaration.set_property("top", "9px");
        assert_eq!(declaration.inline_declarations.len(), 2);
        assert_eq!(
            declaration
                .inline_declarations
                .iter()
                .find(|(name, _)| name == "top")
                .map(|(_, value)| value.as_str()),
            Some("9px")
        );
        assert_eq!(declaration.inline_declarations[0].0, "top");
    }

    #[test]
    fn multicol_values_shorthand_resets_and_invalid_declarations() {
        let mut declaration = CSSStyleDeclaration::new();
        assert_eq!(declaration.inner.column_width(), Dimension::Auto);
        assert_eq!(declaration.inner.column_count(), None);
        assert_eq!(declaration.inner.column_fill(), ColumnFill::Balance);
        declaration.set_property("columns", "3 2em");
        assert_eq!(declaration.inner.column_width(), Dimension::Em(2.0));
        assert_eq!(declaration.inner.column_count(), Some(3));
        assert_eq!(declaration.get_property("columns"), "2em 3");
        for (name, value) in [
            ("column-width", "-1px"),
            ("column-width", "20%"),
            ("column-width", "3"),
            ("column-width", "NaNpx"),
            ("column-count", "0"),
            ("column-count", "2.5"),
            ("column-count", "-3"),
            ("column-fill", "stretch"),
            ("columns", "3 4"),
            ("columns", "10px 20px"),
            ("columns", "auto 2 10px"),
            ("columns", "inherit 10px"),
            ("columns", "unset auto"),
        ] {
            let before = declaration.inner.clone();
            let source_len = declaration.inline_declarations.len();
            declaration.set_property(name, value);
            assert_eq!(declaration.inner, before, "{name}:{value}");
            assert_eq!(
                declaration.inline_declarations.len(),
                source_len,
                "invalid CSSOM declaration"
            );
        }
        declaration.set_property("columns", "auto 120px");
        assert_eq!(declaration.inner.column_width(), Dimension::Px(120.0));
        assert_eq!(declaration.inner.column_count(), None);
        declaration.set_property("column-fill", "BALANCE-ALL");
        assert_eq!(declaration.get_property("column-fill"), "balance-all");
        declaration.set_property("columns", "2");
        assert_eq!(declaration.inner.column_width(), Dimension::Auto);
        assert_eq!(declaration.inner.column_count(), Some(2));
        assert_eq!(
            declaration.inner.column_fill(),
            ColumnFill::BalanceAll,
            "columns excludes fill"
        );
        declaration.set_property("columns", "initial");
        declaration.set_property("column-fill", "unset");
        assert_eq!(declaration.inner.column_width(), Dimension::Auto);
        assert_eq!(declaration.inner.column_count(), None);
        assert_eq!(declaration.inner.column_fill(), ColumnFill::Balance);
    }

    #[test]
    fn font_weight_out_of_range_is_an_invalid_declaration() {
        // `font-matching-rule-009`: `font-weight: 9000` has to be dropped so
        // the element keeps the inherited 400 instead of selecting a heavier
        // face. The longhand is `<number [1, 1000]>` (CSS Fonts 4 §2.2).
        for invalid in ["9000", "0", "-100", "1001", "heavy", ""] {
            assert!(
                !is_valid_font_weight_value(invalid),
                "{invalid} should be invalid"
            );
        }
        for valid in [
            "normal",
            "bold",
            "bolder",
            "lighter",
            "inherit",
            "initial",
            "unset",
            "revert",
            "revert-layer",
            "1",
            "100",
            "400",
            "700",
            "900",
            "1000",
        ] {
            assert!(is_valid_font_weight_value(valid), "{valid} should be valid");
        }

        let mut declaration = CSSStyleDeclaration::default();
        declaration.set_property("font-weight", "400");
        declaration.set_property("font-weight", "9000");
        assert_eq!(declaration.inner.font_weight, 400);
    }

    #[test]
    fn font_weight_relative_keywords_follow_the_fonts_4_step_table() {
        // The four suite cases: `font-weight-rule-004` (400 → 700), `-005`
        // (900 stays 900), `-006` (700 → 400) and `-007` (100 stays 100).
        assert_eq!(relative_font_weight("bolder", 400), Some(700));
        assert_eq!(relative_font_weight("bolder", 900), Some(900));
        assert_eq!(relative_font_weight("lighter", 700), Some(400));
        assert_eq!(relative_font_weight("lighter", 100), Some(100));
        // The rest of the §2.2.1 table, including every boundary.
        assert_eq!(relative_font_weight("bolder", 1), Some(400));
        assert_eq!(relative_font_weight("bolder", 349), Some(400));
        assert_eq!(relative_font_weight("bolder", 350), Some(700));
        assert_eq!(relative_font_weight("bolder", 549), Some(700));
        assert_eq!(relative_font_weight("bolder", 550), Some(900));
        assert_eq!(relative_font_weight("bolder", 899), Some(900));
        assert_eq!(relative_font_weight("bolder", 1000), Some(1000));
        assert_eq!(relative_font_weight("lighter", 99), Some(99));
        assert_eq!(relative_font_weight("lighter", 349), Some(100));
        assert_eq!(relative_font_weight("lighter", 350), Some(100));
        assert_eq!(relative_font_weight("lighter", 550), Some(400));
        assert_eq!(relative_font_weight("lighter", 749), Some(400));
        assert_eq!(relative_font_weight("lighter", 750), Some(700));
        assert_eq!(relative_font_weight("lighter", 1000), Some(700));
        // An absolute weight is left to the cascade.
        for absolute in ["normal", "bold", "400", "900"] {
            assert_eq!(relative_font_weight(absolute, 400), None);
        }
    }

    #[test]
    fn float_and_css_float_share_the_typed_property() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("float", "right");
        assert_eq!(declaration.inner.float, Float::Right);
        assert_eq!(declaration.get_property("cssFloat"), "right");

        declaration.set_property("cssFloat", "left");
        assert_eq!(declaration.inner.float, Float::Left);
        assert_eq!(declaration.get_property("float"), "left");

        declaration.set_property("clear", "both");
        assert_eq!(declaration.inner.clear, Clear::Both);
        assert_eq!(declaration.get_property("clear"), "both");

        declaration.set_property("float", "none");
        assert_eq!(declaration.inner.float, Float::None);
    }

    #[test]
    fn vertical_align_maps_to_portable_cross_axis_alignment() {
        let mut declaration = CSSStyleDeclaration::new();

        for (value, expected) in [
            ("top", w3cos_std::style::AlignSelf::FlexStart),
            ("text-top", w3cos_std::style::AlignSelf::FlexStart),
            ("middle", w3cos_std::style::AlignSelf::Center),
            ("bottom", w3cos_std::style::AlignSelf::FlexEnd),
            ("text-bottom", w3cos_std::style::AlignSelf::FlexEnd),
            ("baseline", w3cos_std::style::AlignSelf::Baseline),
        ] {
            declaration.set_property("vertical-align", value);
            assert_eq!(declaration.inner.align_self(), expected);
            assert_eq!(declaration.get_property("vertical-align"), value);
            assert_eq!(
                declaration.inner.custom_properties().as_ref().and_then(
                    |properties| properties.get("--w3cos-internal-vertical-align-keyword")
                ),
                matches!(value, "top" | "text-top" | "bottom" | "text-bottom").then_some(value),
            );
        }
    }

    #[test]
    fn percentage_foreground_color_retains_fractional_paint_channels() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("color", "rgb(0%, 50%, 0%)");
        assert_eq!(declaration.inner.color, Color::rgb(0, 128, 0));
        assert_eq!(declaration.inner.color_rgba(), Some([0.0, 0.5, 0.0, 1.0]));
        declaration.set_property("color", "not-a-color");
        assert_eq!(
            declaration.inner.color_rgba(),
            Some([0.0, 0.5, 0.0, 1.0]),
            "invalid declaration must not clear used paint precision"
        );
        declaration.set_property("color", "green");
        assert_eq!(
            declaration.inner.color_rgba(),
            None,
            "explicit named color replaces inherited fractional precision"
        );
    }

    #[test]
    fn vertical_align_length_extends_the_baseline_side_of_the_line_box() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.inner.font_size = 50.0;
        declaration.set_property("vertical-align", "0.8em");

        assert_eq!(
            declaration.inner.align_self(),
            w3cos_std::style::AlignSelf::Baseline
        );
        assert_eq!(declaration.inner.margin.bottom, Spacing::Px(30.0));
    }

    #[test]
    fn css_motion_shorthands_preserve_timing_and_longhand_delay() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("transition", "left 60s steps(1, jump-both)");
        let transition = declaration.inner.transition().as_ref().expect("transition");
        assert_eq!(transition.duration_ms, 60_000);
        assert_eq!(
            transition.easing,
            w3cos_std::style::Easing::Steps(1, w3cos_std::style::StepPosition::JumpBoth)
        );

        declaration.set_property("animation", "1s linear infinite alternate slide");
        declaration.set_property("animation-delay", "100ms");
        let animation = declaration.inner.animation().as_ref().expect("animation");
        assert_eq!(animation.name, "slide");
        assert_eq!(animation.duration_ms, 1_000);
        assert_eq!(animation.delay_ms, 100);
        assert_eq!(
            animation.iteration_count,
            w3cos_std::style::AnimationIterationCount::Infinite
        );
        assert_eq!(
            animation.direction,
            w3cos_std::style::AnimationDirection::Alternate
        );

        declaration.set_property("transition", "all 1s cubic-bezier(0, -0.5, 1, -0.5)");
        assert_eq!(
            declaration
                .inner
                .transition()
                .clone()
                .expect("bezier transition")
                .easing,
            w3cos_std::style::Easing::CubicBezier(0.0, -0.5, 1.0, -0.5)
        );
    }

    #[test]
    fn responsive_min_width_becomes_percent_size_with_fixed_cap() {
        for value in ["min(420px, 100%)", "min(100%, 420px)"] {
            let mut declaration = CSSStyleDeclaration::new();
            declaration.set_property("width", value);
            assert_eq!(declaration.inner.width, Dimension::Percent(100.0));
            assert_eq!(declaration.inner.max_width(), Dimension::Px(420.0));
        }
    }

    #[test]
    fn border_shorthand_accepts_rgba_color() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border", "1px solid rgba(215, 224, 238, 0.92)");
        assert_eq!(declaration.inner.border_width(), 1.0);
        assert_eq!(
            declaration.inner.border_color(),
            Color::rgba(215, 224, 238, 235)
        );
    }

    #[test]
    fn invalid_border_subproperty_duplicates_do_not_enter_the_cascade() {
        for property in [
            "border",
            "border-top",
            "border-right",
            "border-bottom",
            "border-left",
            "borderTop",
            "borderRight",
            "borderBottom",
            "borderLeft",
        ] {
            for value in [
                "red solid 16px red",
                "red 16px solid red",
                "red solid thick red",
                "red thick solid red",
                "2px 3px solid red",
                "2px solid dashed red",
                "6px sold green",
            ] {
                let mut empty = CSSStyleDeclaration::new();
                empty.set_property(property, value);
                assert!(
                    empty.inline_declarations.is_empty(),
                    "fresh {property}: {value}"
                );
                assert_eq!(empty.to_style(), CSSStyleDeclaration::new().to_style());
                let mut declaration = CSSStyleDeclaration::new();
                declaration.set_property(property, "2px solid cyan");
                let before = declaration.inner.clone();
                let computed_before = declaration.to_style();
                let declarations_before = declaration.inline_declarations.clone();
                declaration.set_property(property, value);
                assert_eq!(declaration.inner, before, "{property}: {value}");
                assert_eq!(
                    declaration.to_style(),
                    computed_before,
                    "computed {property}: {value}"
                );
                assert_eq!(
                    declaration.inline_declarations, declarations_before,
                    "invalid declaration must not hide a valid one: {property}: {value}"
                );
            }
        }
    }

    #[test]
    fn border_shorthand_validation_retains_valid_and_deferred_sources() {
        for property in [
            "border",
            "border-top",
            "border-right",
            "border-bottom",
            "border-left",
        ] {
            for value in [
                "2px solid cyan",
                "solid 1em",
                "2ex solid currentColor",
                "medium solid",
                "none",
                "hidden",
                "inherit",
                "initial",
                "unset",
                "revert",
                "revert-layer",
                "2px solid cyan !important",
                "var(--border)",
                "calc(1em + 2px) solid red",
            ] {
                let mut declaration = CSSStyleDeclaration::new();
                declaration.set_property(property, value);
                assert_eq!(
                    declaration.inline_declarations,
                    vec![(property.to_string(), value.to_string())],
                    "{property}: {value}"
                );
            }
        }
    }

    #[test]
    fn invalid_border_shorthand_does_not_partially_mutate_style() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border", "2px solid cyan");
        let before = declaration.inner.clone();

        declaration.set_property("border", "6px sold green");

        assert_eq!(declaration.inner, before);
    }

    #[test]
    fn border_none_resets_an_earlier_shorthand_width_on_every_side() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border", "1px solid cyan");
        declaration.set_property("border", "none");

        assert_eq!(declaration.inner.border_width(), 0.0);
        assert_eq!(declaration.inner.border_top_width(), Some(0.0));
        assert_eq!(declaration.inner.border_right_width(), Some(0.0));
        assert_eq!(declaration.inner.border_bottom_width(), Some(0.0));
        assert_eq!(declaration.inner.border_left_width(), Some(0.0));
    }

    #[test]
    fn border_side_none_resets_only_that_side_width() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border", "2px solid cyan");
        declaration.set_property("border-left", "none");

        assert_eq!(declaration.inner.border_top_width(), Some(2.0));
        assert_eq!(declaration.inner.border_right_width(), Some(2.0));
        assert_eq!(declaration.inner.border_bottom_width(), Some(2.0));
        assert_eq!(declaration.inner.border_left_width(), Some(0.0));
    }

    #[test]
    fn numeric_native_borders_survive_css_declaration_wrapping() {
        let mut declaration = CSSStyleDeclaration::from_style({
            let mut __style = Style::default();
            __style.set_border_width(6.0);
            __style.set_border_color(Color::rgb(255, 0, 0));
            __style
        });
        assert_eq!(declaration.to_style().border_width(), 6.0);
        assert_eq!(declaration.to_style().border_top_width(), None);
        declaration.set_property("border-left", "blue");
        assert_eq!(declaration.to_style().border_left_width(), Some(0.0));
        assert_eq!(declaration.to_style().border_top_width(), None);
    }

    #[test]
    fn border_shorthand_omitted_color_resets_to_final_current_color() {
        for property in [
            "border",
            "border-top",
            "border-right",
            "border-bottom",
            "border-left",
        ] {
            let mut declaration = CSSStyleDeclaration::new();
            declaration.set_property("color", "blue");
            declaration.set_property("border-color", "red");
            declaration.set_property(property, "solid 16px");
            declaration.set_property("color", "green");
            let style = declaration.to_style();
            let colors = [
                style.border_top_color(),
                style.border_right_color(),
                style.border_bottom_color(),
                style.border_left_color(),
            ]
            .map(|color| color.unwrap_or(style.border_color()));
            let target_edge = match property {
                "border-top" => Some(0),
                "border-right" => Some(1),
                "border-bottom" => Some(2),
                "border-left" => Some(3),
                _ => None,
            };
            for (edge, color) in colors.into_iter().enumerate() {
                let expected = if target_edge.is_none_or(|target| target == edge) {
                    Color::rgb(0, 128, 0)
                } else {
                    Color::rgb(255, 0, 0)
                };
                assert_eq!(color, expected, "{property}, edge={edge}");
            }
        }
    }

    #[test]
    fn border_width_does_not_activate_unspecified_side_styles() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-left", "blue");
        declaration.set_property("border-left-style", "solid");
        declaration.set_property("border-width", "5px");
        let style = declaration.to_style();
        assert_eq!(
            [
                style.border_top_width(),
                style.border_right_width(),
                style.border_bottom_width(),
                style.border_left_width()
            ],
            [Some(0.0), Some(0.0), Some(0.0), Some(5.0)]
        );
        assert_eq!(style.border_left_color(), Some(Color::rgb(0, 0, 255)));
    }

    #[test]
    fn hidden_border_style_retains_distinct_conflict_identity() {
        for property in [
            "border-style",
            "border-top-style",
            "border-right-style",
            "border-bottom-style",
            "border-left-style",
            "border",
            "border-top",
        ] {
            let mut hidden = CSSStyleDeclaration::new();
            let mut none = CSSStyleDeclaration::new();
            hidden.set_property(property, "hidden");
            none.set_property(property, "none");
            assert_ne!(
                hidden.to_style(),
                none.to_style(),
                "{property}: hidden suppresses conflicting collapsed edges; none does not"
            );
        }
    }

    #[test]
    fn border_line_style_identity_follows_the_physical_edge_cascade() {
        use w3cos_std::style::BorderLineStyle::{Hidden, None as NoLine, Solid};
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-style", "hidden solid none");
        declaration.set_property("border-left-style", "hidden");
        declaration.set_property("border-left-width", "12px");
        declaration.set_property("border-left-style", "not-a-style");
        assert_eq!(
            declaration.to_style().border_styles(),
            [Some(Hidden), Some(Solid), Some(NoLine), Some(Hidden)]
        );
        assert_eq!(declaration.to_style().border_left_width(), Some(0.0));
        declaration.set_property("border-left", "3px solid red");
        assert_eq!(declaration.to_style().border_styles()[3], Some(Solid));
        assert_eq!(declaration.to_style().border_left_width(), Some(3.0));
    }

    #[test]
    fn border_style_changes_preserve_declared_physical_widths() {
        for (value, expected) in [
            ("3px 10px", [3.0, 10.0, 3.0, 10.0]),
            ("3px 10px 30px", [3.0, 10.0, 30.0, 10.0]),
            ("3px 10px 25px 50px", [3.0, 10.0, 25.0, 50.0]),
            ("0px 10px 0px 50px", [0.0, 10.0, 0.0, 50.0]),
        ] {
            for width_first in [true, false] {
                let mut declaration = CSSStyleDeclaration::new();
                if !width_first {
                    declaration.set_property("border-style", "solid");
                }
                declaration.set_property("border-width", value);
                for line_style in ["solid", "none", "solid", "hidden", "solid"] {
                    declaration.set_property("border-style", line_style);
                    let style = declaration.to_style();
                    let widths = [
                        style.border_top_width(),
                        style.border_right_width(),
                        style.border_bottom_width(),
                        style.border_left_width(),
                    ]
                    .map(|width| width.unwrap_or(style.border_width()));
                    assert_eq!(
                        widths,
                        if line_style == "solid" {
                            expected
                        } else {
                            [0.0; 4]
                        },
                        "width={value}, style={line_style}, width_first={width_first}"
                    );
                }
            }
        }
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-width", "3px 10px 25px 50px");
        declaration.set_property("border-top-width", "0px");
        declaration.set_property("border-right-width", "7px");
        declaration.set_property("border-style", "solid");
        let style = declaration.to_style();
        assert_eq!(
            [
                style.border_top_width(),
                style.border_right_width(),
                style.border_bottom_width(),
                style.border_left_width()
            ],
            [Some(0.0), Some(7.0), Some(25.0), Some(50.0)]
        );
    }

    #[test]
    fn visible_border_style_uses_initial_medium_width() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-color", "orange");
        declaration.set_property("border-style", "solid");
        assert_eq!(declaration.inner.border_width(), 3.0);
        assert_eq!(declaration.inner.border_color(), Color::rgb(255, 165, 0));

        declaration.set_property("border-style", "none");
        assert_eq!(declaration.inner.border_width(), 0.0);
    }

    #[test]
    fn side_border_style_suppresses_later_width() {
        for side in ["top", "right", "bottom", "left"] {
            for visibility in ["none", "hidden"] {
                let mut declaration = CSSStyleDeclaration::new();
                declaration.set_property(&format!("border-{side}-style"), visibility);
                declaration.set_property(&format!("border-{side}-width"), "3px");
                let style = declaration.to_style();
                let width = match side {
                    "top" => style.border_top_width(),
                    "right" => style.border_right_width(),
                    "bottom" => style.border_bottom_width(),
                    _ => style.border_left_width(),
                };
                assert_eq!(width, Some(0.0), "{side}: {visibility}");
            }
        }
    }

    #[test]
    fn negative_border_width_does_not_replace_valid_declaration() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-bottom-width", "5px");
        declaration.set_property("border-bottom-width", "-1px");
        assert_eq!(declaration.inner.border_bottom_width(), Some(5.0));
        assert_eq!(declaration.to_style().border_bottom_width(), Some(0.0));
        declaration.set_property("border-bottom-style", "solid");
        assert_eq!(declaration.to_style().border_bottom_width(), Some(5.0));
    }

    #[test]
    fn side_border_style_restores_independently_declared_width() {
        for width in [0.0, 5.0] {
            let mut declaration = CSSStyleDeclaration::new();
            declaration.set_property("border-bottom-width", &format!("{width}px"));
            declaration.set_property("border-bottom-style", "none");
            declaration.set_property("border-bottom-style", "solid");
            assert_eq!(declaration.to_style().border_bottom_width(), Some(width));
        }
    }

    #[test]
    fn border_width_keywords_resolve_in_dynamic_declarations() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border", "solid thin");
        assert_eq!(declaration.inner.border_width(), 1.0);

        declaration.set_property("border-width", "medium thick");
        assert_eq!(declaration.inner.border_top_width(), Some(3.0));
        assert_eq!(declaration.inner.border_right_width(), Some(5.0));
        assert_eq!(declaration.inner.border_bottom_width(), Some(3.0));
        assert_eq!(declaration.inner.border_left_width(), Some(5.0));
    }

    #[test]
    fn multi_value_border_style_resolves_each_physical_edge() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-style", "solid none solid solid");

        assert_eq!(declaration.inner.border_top_width(), Some(3.0));
        assert_eq!(declaration.inner.border_right_width(), Some(0.0));
        assert_eq!(declaration.inner.border_bottom_width(), Some(3.0));
        assert_eq!(declaration.inner.border_left_width(), Some(3.0));
    }

    #[test]
    fn multi_value_border_color_resolves_each_physical_edge() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-color", "orange purple teal yellow");

        assert_eq!(
            declaration.inner.border_top_color(),
            Some(Color::rgb(255, 165, 0))
        );
        assert_eq!(
            declaration.inner.border_right_color(),
            Some(Color::rgb(128, 0, 128))
        );
        assert_eq!(
            declaration.inner.border_bottom_color(),
            Some(Color::rgb(0, 128, 128))
        );
        assert_eq!(
            declaration.inner.border_left_color(),
            Some(Color::rgb(255, 255, 0))
        );
    }

    #[test]
    fn border_width_overrides_provisional_border_style_edge_widths() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-style", "solid");
        declaration.set_property("border-width", "5px");

        assert_eq!(declaration.inner.border_width(), 5.0);
        assert_eq!(declaration.inner.border_top_width(), Some(5.0));
        assert_eq!(declaration.inner.border_right_width(), Some(5.0));
        assert_eq!(declaration.inner.border_bottom_width(), Some(5.0));
        assert_eq!(declaration.inner.border_left_width(), Some(5.0));
    }

    #[test]
    fn multi_value_border_radius_preserves_css_corner_order() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-radius", "4px 16px 16px");
        assert_eq!(
            declaration.inner.border_corner_radii(),
            [4.0, 16.0, 16.0, 16.0]
        );
    }

    #[test]
    fn box_shadow_accepts_omitted_spread_and_rgba_color() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("box-shadow", "0 18px 56px rgba(28, 55, 90, 0.12)");
        let shadow = declaration.inner.box_shadow().expect("parsed shadow");
        assert_eq!(shadow.spread_radius, 0.0);
        assert_eq!(shadow.color, Color::rgba(28, 55, 90, 31));
        assert!(declaration.inner.box_shadows().is_empty());
    }

    #[test]
    fn box_shadow_list_keeps_inset_and_outer_layers() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property(
            "box-shadow",
            "inset 0 1px 0 rgba(255, 255, 255, 0.16), 0 10px 20px rgba(0, 0, 0, 0.18)",
        );
        let first = declaration.inner.box_shadow().expect("inset");
        assert!(first.inset);
        assert_eq!(first.offset_y, 1.0);
        assert_eq!(first.blur_radius, 0.0);
        let outer = &declaration.inner.box_shadows()[0];
        assert!(!outer.inset);
        assert_eq!(outer.blur_radius, 20.0);
        assert_eq!(outer.offset_y, 10.0);
    }

    #[test]
    fn backdrop_filter_blur_is_the_standard_deviation() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("backdrop-filter", "blur(16px)");
        assert_eq!(declaration.inner.backdrop_blur(), Some(16.0));
        declaration.set_property("backdropFilter", "none");
        assert_eq!(declaration.inner.backdrop_blur(), None);
    }

    #[test]
    fn text_shadow_list_parses_blur_and_color() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("text-shadow", "0 1px 2px rgba(0, 0, 0, 0.45)");
        let shadow = &declaration.inner.text_shadows()[0];
        assert_eq!(shadow.offset_y, 1.0);
        assert_eq!(shadow.blur_radius, 2.0);
        assert_eq!(shadow.color.a, 115);
    }

    #[test]
    fn background_image_preserves_url_layers_and_none_clears_them() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property(
            "background-image",
            "linear-gradient(red, blue), url('images/card.png')",
        );
        assert_eq!(
            declaration.get_property("background-image"),
            "linear-gradient(red, blue), url('images/card.png')"
        );
        declaration.set_property("backgroundImage", "none");
        assert_eq!(declaration.get_property("background-image"), "none");
    }

    #[test]
    fn background_shorthand_expands_raster_placement_fields() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property(
            "background",
            "#123456 url('map/tile.png') center / cover no-repeat content-box padding-box",
        );
        assert_eq!(
            declaration.inner.background_image().as_deref(),
            Some("url('map/tile.png')")
        );
        assert_eq!(
            declaration.inner.background_size().as_deref(),
            Some("cover")
        );
        assert_eq!(
            declaration.inner.background_position().as_deref(),
            Some("center")
        );
        assert_eq!(
            declaration.inner.background_repeat().as_deref(),
            Some("no-repeat")
        );
        assert_eq!(
            declaration.inner.background_origin().as_deref(),
            Some("content-box")
        );
        assert_eq!(
            declaration.inner.background_clip().as_deref(),
            Some("padding-box")
        );
        assert_eq!(declaration.inner.background, Color::from_hex("#123456"));
    }

    #[test]
    fn background_retains_gradient_layers() {
        let value = "radial-gradient(circle at 85% 8%, rgba(22, 119, 255, 0.18), transparent 34%), linear-gradient(160deg, #f7faff 0%, #eef3fb 100%)";
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("background", value);
        assert_eq!(declaration.inner.background_image().as_deref(), Some(value));
    }

    #[test]
    fn background_attachment_and_blend_longhands_round_trip() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("background", "url(a.png) fixed, url(b.png) local");
        declaration.set_property("backgroundBlendMode", "multiply, screen");
        assert_eq!(
            declaration.get_property("background-attachment"),
            "fixed, local"
        );
        assert_eq!(
            declaration.get_property("background-blend-mode"),
            "multiply, screen"
        );
    }

    #[test]
    fn box_edge_shorthands_expand_like_css() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("padding", "12px 14px");
        declaration.set_property("margin", "1px 2px 3px 4px");
        assert_eq!(
            declaration.inner.padding,
            Edges {
                top: Spacing::Px(12.0),
                right: Spacing::Px(14.0),
                bottom: Spacing::Px(12.0),
                left: Spacing::Px(14.0),
            }
        );
        assert_eq!(
            declaration.inner.margin,
            Edges {
                top: Spacing::Px(1.0),
                right: Spacing::Px(2.0),
                bottom: Spacing::Px(3.0),
                left: Spacing::Px(4.0),
            }
        );
    }

    #[test]
    fn negative_padding_declarations_are_ignored() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("padding", "4px");
        declaration.set_property("padding-top", "-1%");
        declaration.set_property("padding-bottom", "-2px");
        declaration.set_property("padding", "1px -3px");
        assert_eq!(declaration.inner.padding, Edges::all(4.0));
    }

    #[test]
    fn word_spacing_em_resolves_against_the_computed_font_size() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "25px");
        declaration.set_property("word-spacing", "3em");
        assert_eq!(declaration.to_style().word_spacing(), 75.0);
    }

    #[test]
    fn word_spacing_ex_resolves_against_the_computed_font_size() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "16px");
        declaration.set_property("word-spacing", "12ex");
        assert_eq!(declaration.to_style().word_spacing(), 96.0);
        declaration.set_property("word-spacing", "+12ex");
        assert_eq!(declaration.to_style().word_spacing(), 96.0);
    }

    #[test]
    fn character_relative_spacing_does_not_alias_ch_to_em() {
        assert_ne!(
            parse_spacing("1ch"),
            Some(Spacing::Em(1.0)),
            "ch must retain zero-glyph units until the final font is known"
        );
        assert_eq!(parse_spacing("1ch"), Some(Spacing::Ch(1.0)));
        assert_eq!(parse_spacing("-2ch"), Some(Spacing::Ch(-2.0)));
        assert_eq!(parse_padding_spacing("-2ch"), None);
    }

    #[test]
    fn letter_spacing_em_resolves_against_the_computed_font_size() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "20px");
        declaration.set_property("letter-spacing", "6em");
        assert_eq!(declaration.to_style().letter_spacing(), 120.0);
    }

    #[test]
    fn letter_spacing_percentage_resolves_against_the_computed_font_size() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "30px");
        declaration.set_property("letter-spacing", "200%");
        assert_eq!(declaration.to_style().letter_spacing(), 60.0);
    }

    #[test]
    fn text_indent_preserves_relative_units_and_accepts_signed_absolute_lengths() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "20px");
        declaration.set_property("text-indent", "+72pt");
        assert_eq!(declaration.to_style().text_indent(), Dimension::Px(96.0));
        assert_eq!(declaration.get_property("text-indent"), "96px");

        declaration.set_property("text-indent", "200%");
        let style = declaration.to_style();
        assert_eq!(style.text_indent(), Dimension::Percent(200.0));
        assert_eq!(style.resolved_text_indent(80.0, 320.0, 240.0), 160.0);

        declaration.set_property("text-indent", "-100em");
        let style = declaration.to_style();
        assert_eq!(style.resolved_text_indent(80.0, 320.0, 240.0), -2000.0);

        declaration.set_property("text-indent", "+12ex");
        assert_eq!(declaration.to_style().text_indent(), Dimension::Em(6.0));
    }

    #[test]
    fn negative_margin_and_character_relative_lengths_remain_valid() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "10px");
        declaration.set_property("width", "4ch");
        declaration.set_property("margin", "0 -1ch");
        assert_eq!(declaration.inner.width, Dimension::Ch(4.0));
        assert_eq!(
            declaration.inner.margin,
            Edges {
                top: Spacing::Px(0.0),
                right: Spacing::Ch(-1.0),
                bottom: Spacing::Px(0.0),
                left: Spacing::Ch(-1.0),
            }
        );
    }

    #[test]
    fn ex_margin_resolves_to_the_fallback_half_em_x_height() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("font-size", "20px");
        declaration.set_property("margin-left", "12ex");
        assert_eq!(declaration.inner.margin.left, Spacing::Em(6.0));
        assert_eq!(declaration.to_style().margin_lengths().left, 120.0);
    }

    #[test]
    fn box_edge_shorthand_preserves_safe_area_environment_values() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property(
            "padding",
            "calc(36px + env(safe-area-inset-top)) 22px calc(28px + env(safe-area-inset-bottom))",
        );
        assert_eq!(
            declaration.inner.padding,
            Edges {
                top: Spacing::Composite {
                    px: 36.0,
                    safe_area: Some(SafeAreaEdge::Top),
                    keyboard_inset: false,
                },
                right: Spacing::Px(22.0),
                bottom: Spacing::Composite {
                    px: 28.0,
                    safe_area: Some(SafeAreaEdge::Bottom),
                    keyboard_inset: false,
                },
                left: Spacing::Px(22.0),
            }
        );
    }

    #[test]
    fn box_edge_shorthand_preserves_safe_area_maximum_values() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property(
            "padding",
            "max(8px, env(safe-area-inset-top)) max(16px, env(safe-area-inset-right)) 8px max(16px, env(safe-area-inset-left))",
        );
        assert_eq!(
            declaration.inner.padding,
            Edges {
                top: Spacing::Maximum {
                    px: 8.0,
                    safe_area: SafeAreaEdge::Top,
                },
                right: Spacing::Maximum {
                    px: 16.0,
                    safe_area: SafeAreaEdge::Right,
                },
                bottom: Spacing::Px(8.0),
                left: Spacing::Maximum {
                    px: 16.0,
                    safe_area: SafeAreaEdge::Left,
                },
            }
        );
    }

    #[test]
    fn modern_box_model_values_match_css_semantics() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("box-sizing", "border-box");
        declaration.set_property("margin", "1rem auto 12px 5%");
        declaration.set_property("gap", "8px 16px");
        declaration.set_property("border-spacing", "2px 4px");
        declaration.set_property("flex", "1 0%");
        declaration.set_property("overflow-x", "hidden");
        declaration.set_property("overflow-y", "auto");
        declaration.set_property("border-left", "4px solid #e74c3c");

        assert_eq!(declaration.inner.box_sizing(), BoxSizing::BorderBox);
        assert_eq!(declaration.inner.margin.top, Spacing::Rem(1.0));
        assert_eq!(declaration.inner.margin.right, Spacing::Auto);
        assert_eq!(declaration.inner.margin.bottom, Spacing::Px(12.0));
        assert_eq!(declaration.inner.margin.left, Spacing::Percent(5.0));
        assert_eq!(declaration.inner.row_gap(), Some(8.0));
        assert_eq!(declaration.inner.column_gap(), Some(16.0));
        assert_eq!(declaration.inner.border_spacing_x(), 2.0);
        assert_eq!(declaration.inner.border_spacing_y(), 4.0);
        assert_eq!(declaration.get_property("border-spacing"), "2px 4px");
        assert_eq!(declaration.inner.flex_grow(), 1.0);
        assert_eq!(declaration.inner.flex_shrink(), 1.0);
        assert_eq!(declaration.inner.flex_basis(), Dimension::Percent(0.0));
        assert_eq!(declaration.inner.resolved_overflow_x(), Overflow::Hidden);
        assert_eq!(declaration.inner.resolved_overflow_y(), Overflow::Auto);
        assert_eq!(declaration.inner.border_left_width(), Some(4.0));
        assert_eq!(
            declaration.inner.border_left_color(),
            Some(Color::rgb(231, 76, 60))
        );
    }

    #[test]
    fn block_axis_margin_and_padding_longhands_follow_the_writing_mode() {
        // The declared style ignores the longhands, like before the model
        // existed; the shadow of a cascade declaration maps them.
        let mut declared = CSSStyleDeclaration::new();
        declared.shadow_logical = true;
        declared.set_property("margin-block-start", "40px");
        declared.set_property("padding-block-end", "4px");
        assert_eq!(declared.inner.margin.top, Spacing::Px(0.0));
        assert_eq!(declared.inner.padding.bottom, Spacing::Px(0.0));
        if NG_BLOCK_AXIS_LOGICAL_PROPERTIES {
            let overrides = declared.logical_overrides().expect("overrides");
            assert_eq!(overrides.margin[0], Some(Spacing::Px(40.0)));
            assert_eq!(overrides.padding[2], Some(Spacing::Px(4.0)));
            assert_eq!(overrides.margin[2], None);
            let mut resolved = declared.to_style();
            overrides.apply(&mut resolved);
            assert_eq!(resolved.margin.top, Spacing::Px(40.0));
            assert_eq!(resolved.padding.bottom, Spacing::Px(4.0));
        } else {
            assert!(declared.logical_overrides().is_none());
        }

        let mut declaration = CSSStyleDeclaration::new();
        declaration.map_logical = true;
        declaration.map_block_axis = true;
        declaration.set_property("margin-block-start", "40px");
        declaration.set_property("marginBlockEnd", "6px");
        declaration.set_property("padding-block-start", "3px");
        declaration.set_property("paddingBlockEnd", "4px");
        assert_eq!(declaration.inner.margin.top, Spacing::Px(40.0));
        assert_eq!(declaration.inner.margin.bottom, Spacing::Px(6.0));
        assert_eq!(declaration.inner.padding.top, Spacing::Px(3.0));
        assert_eq!(declaration.inner.padding.bottom, Spacing::Px(4.0));

        let mut vertical = CSSStyleDeclaration::new();
        vertical.map_logical = true;
        vertical.map_block_axis = true;
        vertical.set_property("writing-mode", "vertical-rl");
        vertical.set_property("margin-block-start", "40px");
        vertical.set_property("padding-block-end", "4px");
        assert_eq!(vertical.inner.margin.top, Spacing::Px(0.0));
        assert_eq!(vertical.inner.margin.right, Spacing::Px(40.0));
        assert_eq!(vertical.inner.padding.bottom, Spacing::Px(0.0));
        assert_eq!(vertical.inner.padding.left, Spacing::Px(4.0));

        let mut lr = CSSStyleDeclaration::new();
        lr.map_logical = true;
        lr.map_block_axis = true;
        lr.set_property("writing-mode", "vertical-lr");
        lr.set_property("margin-block-start", "7px");
        lr.set_property("padding-block-end", "5px");
        assert_eq!(lr.inner.margin.left, Spacing::Px(7.0));
        assert_eq!(lr.inner.padding.right, Spacing::Px(5.0));
    }

    #[test]
    fn writing_mode_parses_and_logical_sizes_map_in_horizontal_tb_only() {
        let mut declaration = CSSStyleDeclaration::new();
        assert_eq!(declaration.inner.writing_mode(), WritingMode::HorizontalTb);
        declaration.map_logical = true;
        declaration.map_block_axis = true;
        {
            declaration.set_property("inline-size", "200px");
            declaration.set_property("maxBlockSize", "10px");
            declaration.set_property("min-inline-size", "5px");
            declaration.set_property("minBlockSize", "7px");
            declaration.set_property("max-inline-size", "50%");
            declaration.set_property("block-size", "40px");
            let style = &declaration.inner;
            assert_eq!(style.width, Dimension::Px(200.0));
            assert_eq!(style.max_height(), Dimension::Px(10.0));
            assert_eq!(style.min_width(), Dimension::Px(5.0));
            assert_eq!(style.min_height(), Dimension::Px(7.0));
            assert_eq!(style.max_width(), Dimension::Percent(50.0));
            assert_eq!(style.height, Dimension::Px(40.0));
            assert!(style.custom_properties().as_ref().is_none_or(|properties| {
                properties
                    .keys()
                    .all(|key| !key.starts_with(LOGICAL_SIZE_PROPERTY_PREFIX))
            }));
            // Keywords take the physical grammar: an inline-size keyword is the
            // width keyword.
            declaration.set_property("inline-size", "max-content");
            assert_eq!(declaration.inner.width, Dimension::Auto);
            assert_eq!(
                declaration
                    .inner
                    .custom_properties()
                    .as_ref()
                    .and_then(|properties| properties.get(WIDTH_KEYWORD_PROPERTY)),
                Some("max-content")
            );
        }
        // The declared style (no mapping) records the marker like any other
        // mode, and the cascade's shadow carries the physical value.
        let mut declared = CSSStyleDeclaration::new();
        declared.shadow_logical = true;
        declared.set_property("inline-size", "200px");
        declared.set_property("block-size", "30px");
        assert_eq!(declared.inner.width, Dimension::Auto);
        assert!(
            declared
                .inner
                .custom_properties()
                .as_ref()
                .is_some_and(|properties| properties
                    .contains_key("--w3cos-internal-logical-size-inline-size"))
        );
        let overrides = declared.logical_overrides().expect("overrides");
        assert_eq!(overrides.width, Some(Dimension::Px(200.0)));
        assert_eq!(
            overrides.height,
            NG_BLOCK_AXIS_LOGICAL_PROPERTIES.then_some(Dimension::Px(30.0))
        );
        assert!(overrides.markers.iter().any(|(key, value)| key
            == "--w3cos-internal-logical-size-inline-size"
            && value.is_none()));
        // No logical property, no shadow.
        let mut plain = CSSStyleDeclaration::new();
        plain.shadow_logical = true;
        plain.set_property("width", "10px");
        assert!(plain.logical_overrides().is_none());
        for (keyword, mode) in [
            ("vertical-rl", WritingMode::VerticalRl),
            ("vertical-lr", WritingMode::VerticalLr),
            ("sideways-rl", WritingMode::SidewaysRl),
            ("sideways-lr", WritingMode::SidewaysLr),
            ("tb-rl", WritingMode::VerticalRl),
            ("lr-tb", WritingMode::HorizontalTb),
            ("horizontal-tb", WritingMode::HorizontalTb),
        ] {
            let mut declaration = CSSStyleDeclaration::new();
            declaration.set_property("writing-mode", keyword);
            assert_eq!(declaration.inner.writing_mode(), mode, "{keyword}");
        }
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("writing-mode", "vertical-rl");
        declaration.set_property("writing-mode", "nonsense");
        assert_eq!(declaration.inner.writing_mode(), WritingMode::VerticalRl);
        declaration.set_property("writing-mode", "initial");
        assert_eq!(declaration.inner.writing_mode(), WritingMode::HorizontalTb);

        // Vertical modes keep the recorded marker and leave the physical
        // axes alone.
        let mut vertical = CSSStyleDeclaration::new();
        vertical.inner.set_writing_mode(WritingMode::VerticalLr);
        vertical.set_property("block-size", "40px");
        assert_eq!(vertical.inner.height, Dimension::Auto);
        assert!(
            vertical
                .inner
                .custom_properties()
                .as_ref()
                .is_some_and(|properties| properties
                    .contains_key("--w3cos-internal-logical-size-block-size"))
        );
    }

    #[test]
    fn width_keyword_and_auto_phrase_markers() {
        let mut declaration = CSSStyleDeclaration::new();
        // Logical sizes are only recorded outside horizontal-tb.
        declaration.inner.set_writing_mode(WritingMode::VerticalRl);
        declaration.set_property("inline-size", "200px");
        declaration.set_property("maxBlockSize", "10px");
        assert_eq!(declaration.inner.width, Dimension::Auto);
        let has = |declaration: &CSSStyleDeclaration, key: &str| {
            declaration
                .inner
                .custom_properties()
                .as_ref()
                .is_some_and(|properties| properties.contains_key(key))
        };
        assert!(has(
            &declaration,
            "--w3cos-internal-logical-size-inline-size"
        ));
        assert!(has(
            &declaration,
            "--w3cos-internal-logical-size-max-block-size"
        ));
        declaration.set_property("inline-size", "auto");
        assert!(!has(
            &declaration,
            "--w3cos-internal-logical-size-inline-size"
        ));
        declaration.set_property("inline-size", "max-content");
        assert!(!has(
            &declaration,
            "--w3cos-internal-logical-size-inline-size"
        ));
        assert!(has(&declaration, WIDTH_KEYWORD_PROPERTY));
        declaration.set_property("block-size", "40px");
        assert!(has(
            &declaration,
            "--w3cos-internal-logical-size-block-size"
        ));
        // Block-axis intrinsic keywords behave as the initial value.
        declaration.set_property("block-size", "min-content");
        assert!(!has(
            &declaration,
            "--w3cos-internal-logical-size-block-size"
        ));
        declaration.set_property("width", "max-content");
        assert_eq!(declaration.inner.width, Dimension::Auto);
        let marker = |declaration: &CSSStyleDeclaration, key: &str| {
            declaration
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(key).map(str::to_string))
        };
        assert_eq!(
            marker(&declaration, WIDTH_KEYWORD_PROPERTY).as_deref(),
            Some("max-content")
        );
        declaration.set_property("width", "fit-content( 50% )");
        assert_eq!(
            marker(&declaration, WIDTH_KEYWORD_PROPERTY).as_deref(),
            Some("fit-content(50%)")
        );
        declaration.set_property("width", "fit-content(-1px)");
        assert_eq!(
            marker(&declaration, WIDTH_KEYWORD_PROPERTY).as_deref(),
            Some("fit-content(50%)")
        );
        declaration.set_property("min-width", "fit-content(100px)");
        assert_eq!(
            marker(&declaration, MIN_WIDTH_KEYWORD_PROPERTY).as_deref(),
            Some("fit-content(100px)")
        );
        declaration.set_property("max-width", "200px");
        declaration.set_property("max-width", "min-content");
        assert_eq!(declaration.inner.max_width(), Dimension::Auto);
        assert_eq!(
            marker(&declaration, MAX_WIDTH_KEYWORD_PROPERTY).as_deref(),
            Some("min-content")
        );
        declaration.set_property("max-width", "30px");
        assert_eq!(declaration.inner.max_width(), Dimension::Px(30.0));
        assert!(marker(&declaration, MAX_WIDTH_KEYWORD_PROPERTY).is_none());
        declaration.set_property("min-height", "20px");
        declaration.set_property("min-height", "Max-Content");
        assert_eq!(declaration.inner.min_height(), Dimension::Auto);
        assert_eq!(
            marker(&declaration, MIN_HEIGHT_KEYWORD_PROPERTY).as_deref(),
            Some("max-content")
        );
        declaration.set_property("min-height", "10px");
        assert_eq!(declaration.inner.min_height(), Dimension::Px(10.0));
        assert!(marker(&declaration, MIN_HEIGHT_KEYWORD_PROPERTY).is_none());
        declaration.set_property("max-height", "min-content");
        assert_eq!(declaration.inner.max_height(), Dimension::Auto);
        assert!(marker(&declaration, MAX_HEIGHT_KEYWORD_PROPERTY).is_some());
        declaration.set_property("max-height", "none");
        assert!(marker(&declaration, MAX_HEIGHT_KEYWORD_PROPERTY).is_none());
        declaration.set_property("word-break", "auto-phrase");
        assert!(marker(&declaration, WORD_BREAK_AUTO_PHRASE_PROPERTY).is_some());
        declaration.set_property("word-break", "normal");
        assert!(marker(&declaration, WORD_BREAK_AUTO_PHRASE_PROPERTY).is_none());
    }

    #[test]
    fn stretch_keyword_sets_and_clears_axis_tokens() {
        let mut declaration = CSSStyleDeclaration::new();
        let token = |declaration: &CSSStyleDeclaration| {
            declaration
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get(STRETCH_PROPERTY).map(str::to_string))
                .unwrap_or_default()
        };
        declaration.set_property("width", "stretch");
        declaration.set_property("height", "-WEBKIT-fill-available");
        assert_eq!(declaration.inner.width, Dimension::Auto);
        assert_eq!(declaration.inner.height, Dimension::Auto);
        let mut tokens: Vec<String> = token(&declaration).split(',').map(String::from).collect();
        tokens.sort();
        assert_eq!(tokens, ["h", "w"]);
        declaration.set_property("min-width", "stretch");
        declaration.set_property("max-height", "stretch");
        assert!(token(&declaration).contains("minw"));
        assert!(token(&declaration).contains("maxh"));
        // A later size replaces stretch; an invalid value keeps it.
        declaration.set_property("width", "10px");
        assert_eq!(declaration.inner.width, Dimension::Px(10.0));
        assert!(!token(&declaration).split(',').any(|t| t == "w"));
        declaration.set_property("height", "bogus");
        assert!(token(&declaration).split(',').any(|t| t == "h"));
        declaration.set_property("height", "min-content");
        assert!(!token(&declaration).split(',').any(|t| t == "h"));
    }

    #[test]
    fn flex_shorthand_sets_grow_shrink_and_basis() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("flex", "1");
        assert_eq!(declaration.inner.flex_grow(), 1.0);
        assert_eq!(declaration.inner.flex_shrink(), 1.0);
        assert_eq!(declaration.inner.flex_basis(), Dimension::Percent(0.0));

        declaration.set_property("flex", "0 0 auto");
        assert_eq!(declaration.inner.flex_grow(), 0.0);
        assert_eq!(declaration.inner.flex_shrink(), 0.0);
        assert_eq!(declaration.inner.flex_basis(), Dimension::Auto);

        // A unitless non-zero basis is invalid and leaves the values alone.
        declaration.set_property("flex", "2 3 4");
        assert_eq!(declaration.inner.flex_grow(), 0.0);
        assert_eq!(declaration.inner.flex_shrink(), 0.0);
        assert_eq!(declaration.inner.flex_basis(), Dimension::Auto);
        declaration.set_property("flex", "2 3 0");
        assert_eq!(declaration.inner.flex_grow(), 2.0);
        assert_eq!(declaration.inner.flex_shrink(), 3.0);
        assert_eq!(declaration.inner.flex_basis(), Dimension::Px(0.0));
    }

    #[test]
    fn logical_box_properties_map_to_ltr_physical_edges() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("padding-inline", "10px 12px");
        declaration.set_property("margin-block", "4px 6px");
        declaration.set_property("border-inline-width", "0");
        declaration.set_property("border-block-start", "1px solid #dbe4ef");

        assert_eq!(declaration.inner.padding.left, Spacing::Px(10.0));
        assert_eq!(declaration.inner.padding.right, Spacing::Px(12.0));
        assert_eq!(declaration.inner.margin.top, Spacing::Px(4.0));
        assert_eq!(declaration.inner.margin.bottom, Spacing::Px(6.0));
        assert_eq!(declaration.inner.border_left_width(), Some(0.0));
        assert_eq!(declaration.inner.border_right_width(), Some(0.0));
        assert_eq!(declaration.inner.border_top_width(), Some(1.0));
    }

    #[test]
    fn border_block_and_inline_shorthands_set_both_edges_of_the_axis() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("border-block", "10px solid green");
        assert_eq!(declaration.inner.border_top_width(), Some(10.0));
        assert_eq!(declaration.inner.border_bottom_width(), Some(10.0));
        assert_eq!(declaration.inner.border_left_width(), None);
        assert_eq!(declaration.inner.border_right_width(), None);
        assert_eq!(
            declaration.inner.border_top_color(),
            declaration.inner.border_bottom_color()
        );
        assert!(declaration.inner.border_top_color().is_some());

        declaration.set_property("borderInline", "2px dashed red");
        assert_eq!(declaration.inner.border_left_width(), Some(2.0));
        assert_eq!(declaration.inner.border_right_width(), Some(2.0));
        // The block axis is untouched by the inline shorthand.
        assert_eq!(declaration.inner.border_top_width(), Some(10.0));

        // The cascade-level style keeps the line style and colour too, so
        // the edges paint (and are not masked to zero as a `none` edge).
        let mut painted = CSSStyleDeclaration::new();
        painted.set_property("border-block", "10px solid green");
        let style = painted.to_style();
        assert_eq!(style.border_top_width(), Some(10.0));
        assert_eq!(style.border_bottom_width(), Some(10.0));
        assert_eq!(style.border_left_width(), Some(0.0));
        assert_eq!(
            style.border_styles()[0],
            Some(w3cos_std::style::BorderLineStyle::Solid)
        );
        assert_eq!(style.border_top_color(), Color::from_css("green"));

        // `none` resets both edges; an invalid value changes nothing.
        declaration.set_property("border-block", "none");
        assert_eq!(declaration.inner.border_top_width(), Some(0.0));
        assert_eq!(declaration.inner.border_bottom_width(), Some(0.0));
        declaration.set_property("border-inline", "bogus");
        assert_eq!(declaration.inner.border_left_width(), Some(2.0));
    }

    #[test]
    fn dynamic_viewport_height_uses_viewport_units() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("height", "100dvh");
        assert_eq!(declaration.inner.height, Dimension::Vh(100.0));
    }

    #[test]
    fn invalid_width_and_background_preserve_prior_declarations() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("width", "10em");
        declaration.set_property("height", "1in");
        declaration.set_property("background", "green");
        declaration.set_property("width", "\"auto\"");
        declaration.set_property("height", "-1px");
        declaration.set_property("background", "\"red\"");

        assert_eq!(declaration.inner.width, Dimension::Em(10.0));
        assert_eq!(declaration.inner.height, Dimension::Px(96.0));
        assert_eq!(
            declaration.inner.background,
            Color::from_css("green").unwrap()
        );

        declaration.set_property("background", "url([) green");
        assert_eq!(
            declaration.inner.background,
            Color::from_css("green").unwrap()
        );
    }

    #[test]
    fn text_transform_round_trips_supported_keywords() {
        use w3cos_std::style::TextTransform;

        for (value, expected) in [
            ("none", TextTransform::None),
            ("capitalize", TextTransform::Capitalize),
            ("uppercase", TextTransform::Uppercase),
            ("lowercase", TextTransform::Lowercase),
        ] {
            let mut declaration = CSSStyleDeclaration::new();
            declaration.set_property("text-transform", value);
            assert_eq!(declaration.inner.text_transform(), expected);
            assert_eq!(declaration.get_property("text-transform"), value);
        }
    }

    #[test]
    fn css2_clip_rect_parses_absolute_units_and_auto_sides() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("clip", "rect(-0pt, 1in, auto, +0px)");
        assert_eq!(
            declaration.inner.clip(),
            Some(CssClipRect {
                top: Some(Dimension::Px(-0.0)),
                right: Some(Dimension::Px(96.0)),
                bottom: None,
                left: Some(Dimension::Px(0.0)),
            })
        );
        assert_eq!(
            declaration.get_property("clip"),
            "rect(-0px, 96px, auto, 0px)"
        );
    }

    #[test]
    fn z_index_clamps_valid_integers_to_the_supported_range() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("z-index", "-2147483649");
        assert_eq!(declaration.inner.z_index(), i32::MIN);

        declaration.set_property("z-index", "999999999999999999999999999999999999999999");
        assert_eq!(declaration.inner.z_index(), i32::MAX);

        declaration.set_property("z-index", "not-an-integer");
        assert_eq!(declaration.inner.z_index(), i32::MAX);
    }

    #[test]
    fn text_align_last_is_retained_for_line_layout() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("text-align-last", "right");
        assert_eq!(
            declaration
                .inner
                .custom_properties()
                .as_ref()
                .and_then(|properties| properties.get("--w3cos-internal-text-align-last")),
            Some("right")
        );
    }

    #[test]
    fn character_cell_width_retains_the_ch_unit() {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("width", "10ch");
        assert_eq!(declaration.inner.width, Dimension::Ch(10.0));
        assert_eq!(declaration.get_property("width"), "10ch");
    }
}
#[test]
fn aspect_ratio_is_stored_as_a_width_over_height_marker() {
    let ratio = |declaration: &CSSStyleDeclaration| {
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(ASPECT_RATIO_PROPERTY))
            .map(str::to_string)
    };
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("aspect-ratio", "1 / 1");
    assert_eq!(ratio(&declaration).as_deref(), Some("1"));
    let auto = |declaration: &CSSStyleDeclaration| {
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_some_and(|props| props.contains_key(ASPECT_RATIO_AUTO_PROPERTY))
    };
    assert!(!auto(&declaration));
    declaration.set_property("aspect-ratio", "auto 2 / 1");
    assert_eq!(ratio(&declaration).as_deref(), Some("2"));
    assert!(auto(&declaration));
    declaration.set_property("aspect-ratio", "1/0");
    assert_eq!(ratio(&declaration).as_deref(), Some("2"));
    assert!(auto(&declaration));
    declaration.set_property("aspect-ratio", "4 / 1 auto");
    assert_eq!(ratio(&declaration).as_deref(), Some("4"));
    assert!(auto(&declaration));
    declaration.set_property("aspect-ratio", "3");
    assert!(!auto(&declaration));
    declaration.set_property("aspect-ratio", "auto");
    assert_eq!(ratio(&declaration), None);
    assert!(!auto(&declaration));
}

#[test]
fn max_size_none_overrides_an_earlier_constraint() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("max-width", "10px");
    declaration.set_property("max-height", "20px");
    declaration.set_property("max-width", "none");
    declaration.set_property("max-height", "none");

    let style = declaration.to_style();
    assert_eq!(style.max_width(), Dimension::Auto);
    assert_eq!(style.max_height(), Dimension::Auto);
}

#[test]
fn inline_flex_round_trips_without_falling_back_to_block_flex() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("display", "inline-flex");
    assert_eq!(declaration.inner.display, Display::InlineFlex);
    assert_eq!(declaration.get_property("display"), "inline-flex");
}

#[test]
fn flow_root_display_round_trips_and_can_be_reset_to_block() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("display", "flow-root");
    assert_eq!(declaration.get_property("display"), "flow-root");
    declaration.set_property("display", "block");
    assert_eq!(declaration.get_property("display"), "block");
}

#[test]
fn flow_root_preserves_its_block_formatting_context_display() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("display", "flow-root");
    assert_eq!(declaration.inner.display, Display::FlowRoot);
}

#[test]
fn grid_lanes_stays_flex_and_percent_gaps_are_marked() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("display", "grid-lanes");
    assert_eq!(declaration.inner.display, Display::Flex);
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(GRID_LANES_PROPERTY)),
        Some("1")
    );
    assert!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_none_or(|props| !props.contains_key(UNRECOGNIZED_DISPLAY_PROPERTY))
    );
    declaration.set_property("display", "grid");
    assert_eq!(declaration.inner.display, Display::Grid);
    assert!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_none_or(|props| !props.contains_key(GRID_LANES_PROPERTY))
    );
    declaration.set_property("row-gap", "10%");
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(PERCENT_GAP_PROPERTY)),
        Some("row")
    );
    declaration.set_property("gap", "8px");
    assert!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_none_or(|props| !props.contains_key(PERCENT_GAP_PROPERTY))
    );
}

#[test]
fn gap_normal_clears_prior_pixel_gaps() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("gap", "10px");
    assert_eq!(declaration.inner.row_gap(), Some(10.0));
    assert_eq!(declaration.inner.column_gap(), Some(10.0));
    declaration.set_property("gap", "normal");
    assert_eq!(declaration.inner.row_gap(), None);
    assert_eq!(declaration.inner.column_gap(), None);
    assert_eq!(declaration.inner.gap(), 0.0);
}

#[test]
fn inherit_gap_copies_normal_and_pixel_gaps() {
    let mut parent = CSSStyleDeclaration::new();
    parent.set_property("gap", "normal");
    let mut child = CSSStyleDeclaration::new();
    child.set_property("gap", "20px");
    inherit_gap(&mut child.inner, &parent.inner, "gap");
    assert_eq!(child.inner.row_gap(), None);
    assert_eq!(child.inner.column_gap(), None);

    parent.set_property("gap", "12px 4px");
    inherit_gap(&mut child.inner, &parent.inner, "gap");
    assert_eq!(child.inner.row_gap(), Some(12.0));
    assert_eq!(child.inner.column_gap(), Some(4.0));
    assert_eq!(child.inner.gap(), 12.0);
}

#[test]
fn text_box_trim_and_edge_are_marked() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("text-box-trim", "trim-both");
    declaration.set_property("text-box-edge", "text");
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get(TEXT_BOX_TRIM_PROPERTY)),
        Some("trim-both")
    );
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get(TEXT_BOX_EDGE_PROPERTY)),
        Some("text")
    );
    declaration.set_property("text-box-trim", "none");
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get(TEXT_BOX_TRIM_PROPERTY)),
        Some("none")
    );
}

#[test]
fn run_in_records_an_earlier_block() {
    let run_in_block = |declaration: &CSSStyleDeclaration| {
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_some_and(|props| props.contains_key(RUN_IN_BLOCK_PROPERTY))
    };
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("display", "run-in");
    assert_eq!(declaration.inner.display, Display::Flex);
    assert!(!run_in_block(&declaration));
    declaration.set_property("display", "block");
    declaration.set_property("display", "run-in");
    assert_eq!(declaration.inner.display, Display::Flex);
    assert!(run_in_block(&declaration));
    declaration.set_property("display", "run-in");
    assert!(run_in_block(&declaration));
    declaration.set_property("display", "flex");
    assert!(!run_in_block(&declaration));
    declaration.set_property("display", "inline-grid");
    declaration.set_property("display", "run-in");
    assert!(!run_in_block(&declaration));
}

#[test]
fn webkit_box_orient_and_line_clamp_keep_markers() {
    let marker = |declaration: &CSSStyleDeclaration, key: &str| {
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(key))
            .map(str::to_string)
    };
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("-webkit-box-orient", "vertical");
    declaration.set_property("-webkit-line-clamp", "3");
    assert_eq!(
        marker(&declaration, WEBKIT_BOX_ORIENT_PROPERTY).as_deref(),
        Some("vertical")
    );
    assert_eq!(
        marker(&declaration, WEBKIT_LINE_CLAMP_PROPERTY).as_deref(),
        Some("3")
    );
    // Invalid values keep the declared one; `none` and `initial` clear it.
    for invalid in ["0", "-5", "auto", "1 ~", "2.5"] {
        declaration.set_property("-webkit-line-clamp", invalid);
        assert_eq!(
            marker(&declaration, WEBKIT_LINE_CLAMP_PROPERTY).as_deref(),
            Some("3")
        );
    }
    declaration.set_property("-webkit-box-orient", "inline-axis");
    assert_eq!(
        marker(&declaration, WEBKIT_BOX_ORIENT_PROPERTY).as_deref(),
        Some("horizontal")
    );
    declaration.set_property("-webkit-line-clamp", "none");
    assert_eq!(marker(&declaration, WEBKIT_LINE_CLAMP_PROPERTY), None);
    declaration.set_property("-webkit-line-clamp", "2");
    declaration.set_property("-webkit-line-clamp", "initial");
    assert_eq!(marker(&declaration, WEBKIT_LINE_CLAMP_PROPERTY), None);
    assert_eq!(marker(&declaration, LINE_CLAMP_PROPERTY), None);
    assert_eq!(marker(&declaration, CONTINUE_PROPERTY), None);
    // Standard `line-clamp: N` sets max-lines and `continue: collapse`.
    declaration.set_property("line-clamp", "2");
    assert_eq!(
        marker(&declaration, LINE_CLAMP_PROPERTY).as_deref(),
        Some("2")
    );
    assert_eq!(
        marker(&declaration, WEBKIT_LINE_CLAMP_PROPERTY).as_deref(),
        Some("2")
    );
    assert_eq!(
        marker(&declaration, CONTINUE_PROPERTY).as_deref(),
        Some("collapse")
    );
    // A later `-webkit-line-clamp` wins the same longhands (line-clamp-034):
    // `continue` becomes `-webkit-legacy`, so a box without `-webkit-box`
    // does not clamp.
    declaration.set_property("-webkit-line-clamp", "4");
    assert_eq!(
        marker(&declaration, LINE_CLAMP_PROPERTY).as_deref(),
        Some("4")
    );
    assert_eq!(
        marker(&declaration, CONTINUE_PROPERTY).as_deref(),
        Some("webkit-legacy")
    );
    declaration.set_property("line-clamp", "none");
    assert_eq!(marker(&declaration, LINE_CLAMP_PROPERTY), None);
    assert_eq!(marker(&declaration, CONTINUE_PROPERTY), None);
    // `line-clamp: auto` stores max-lines auto and continue: collapse.
    declaration.set_property("line-clamp", "3");
    declaration.set_property("line-clamp", "auto");
    assert_eq!(
        marker(&declaration, LINE_CLAMP_PROPERTY).as_deref(),
        Some("auto")
    );
    assert_eq!(
        marker(&declaration, CONTINUE_PROPERTY).as_deref(),
        Some("collapse")
    );
    // Invalid values keep the previous declaration.
    declaration.set_property("line-clamp", "0");
    assert_eq!(
        marker(&declaration, LINE_CLAMP_PROPERTY).as_deref(),
        Some("auto")
    );
    // `none` clears auto as well.
    declaration.set_property("line-clamp", "none");
    assert_eq!(marker(&declaration, LINE_CLAMP_PROPERTY), None);
    assert_eq!(marker(&declaration, CONTINUE_PROPERTY), None);
}

#[test]
fn unrecognized_display_and_flex_wrap_keep_a_marker() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("display", "-webkit-box");
    assert_eq!(declaration.inner.display, Display::Flex);
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(UNRECOGNIZED_DISPLAY_PROPERTY)),
        Some("-webkit-box")
    );
    declaration.set_property("display", "flex");
    assert!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_none_or(|props| !props.contains_key(UNRECOGNIZED_DISPLAY_PROPERTY))
    );
    declaration.set_property("display", "inline-grid");
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(UNRECOGNIZED_DISPLAY_PROPERTY)),
        Some("inline-grid")
    );
    declaration.set_property("flex-wrap", "balance");
    assert_eq!(declaration.inner.flex_wrap(), FlexWrap::NoWrap);
    assert_eq!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(UNRECOGNIZED_FLEX_WRAP_PROPERTY)),
        Some("balance")
    );
    declaration.set_property("flex-wrap", "nowrap");
    assert!(
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_none_or(|props| !props.contains_key(UNRECOGNIZED_FLEX_WRAP_PROPERTY))
    );
}

#[test]
fn flex_line_count_stores_a_positive_integer_marker() {
    let mut declaration = CSSStyleDeclaration::new();
    let marker = |declaration: &CSSStyleDeclaration| {
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(FLEX_LINE_COUNT_PROPERTY))
            .map(str::to_string)
    };
    declaration.set_property("flex-line-count", "3");
    assert_eq!(marker(&declaration).as_deref(), Some("3"));
    declaration.set_property("flex-line-count", "+2");
    assert_eq!(marker(&declaration).as_deref(), Some("2"));
    // Invalid values (zero, negative, fractional, keywords) are ignored.
    for value in ["0", "-1", "1.5", "auto", "wrap"] {
        declaration.set_property("flex-line-count", value);
        assert_eq!(marker(&declaration).as_deref(), Some("2"), "{value}");
    }
    declaration.set_property("flex-line-count", "initial");
    assert_eq!(marker(&declaration), None);
}

#[test]
fn overflow_clip_margin_parses_box_and_length() {
    let mut style = CSSStyleDeclaration::new();
    style.set_property("overflow-clip-margin", "content-box 12px");
    assert_eq!(style.inner.overflow_clip_margin(), (1, 12.0));
    style.set_property("overflow-clip-margin", "border-box");
    assert_eq!(style.inner.overflow_clip_margin(), (2, 0.0));
    style.set_property("overflow-clip-margin", "5");
    style.set_property("overflow-clip-margin", "-3px");
    assert_eq!(style.inner.overflow_clip_margin(), (2, 0.0));
    style.set_property("overflow-clip-margin", "7px");
    assert_eq!(style.inner.overflow_clip_margin(), (0, 7.0));
}

#[test]
fn overflow_clip_is_a_paint_only_flag_per_axis() {
    let mut style = CSSStyleDeclaration::new();
    style.set_property("overflow", "clip");
    assert_eq!(style.get_property("overflow"), "clip");
    assert_eq!(style.get_property("overflow-x"), "clip");
    assert!(style.inner.overflow_clip_x() && style.inner.overflow_clip_y());
    assert_eq!(style.inner.resolved_overflow_x(), Overflow::Visible);

    style.set_property("overflow-y", "hidden");
    assert_eq!(style.get_property("overflow"), "clip hidden");
    assert!(style.inner.overflow_clip_x() && !style.inner.overflow_clip_y());

    style.set_property("overflow", "visible clip");
    assert_eq!(style.get_property("overflow-x"), "visible");
    assert_eq!(style.get_property("overflow-y"), "clip");
    assert!(!style.inner.overflow_clip_x() && style.inner.overflow_clip_y());

    style.set_property("overflow", "scroll");
    assert!(!style.inner.overflow_clip_x() && !style.inner.overflow_clip_y());
    assert_eq!(style.get_property("overflow-x"), "scroll");
}

#[test]
fn flex_wrap_balance_forms_normalize_and_serialize() {
    for (value, expected) in [
        ("nowrap", "nowrap"),
        ("wrap", "wrap"),
        ("wrap-reverse", "wrap-reverse"),
        ("balance", "balance"),
        ("wrap balance", "balance"),
        ("balance wrap", "balance"),
        ("wrap-reverse balance", "wrap-reverse balance"),
        ("balance wrap-reverse", "wrap-reverse balance"),
    ] {
        assert_eq!(
            normalize_flex_wrap(value).as_deref(),
            Some(expected),
            "{value}"
        );
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("flex-wrap", value);
        assert_eq!(declaration.get_property("flex-wrap"), expected, "{value}");
    }
    for value in [
        "auto",
        "nowrap wrap",
        "wrap wrap",
        "balance balance",
        "balance nowrap",
        "nowrap balance",
        "wrap balance wrap",
        "wrap 2 balance",
        "balance 0",
    ] {
        assert_eq!(normalize_flex_wrap(value), None, "{value}");
    }
    // An invalid declaration leaves the previous value alone.
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("flex-wrap", "wrap");
    declaration.set_property("flex-wrap", "auto");
    assert_eq!(declaration.get_property("flex-wrap"), "wrap");
}

#[test]
fn flex_line_count_math_functions_round_and_clamp() {
    assert_eq!(parse_flex_line_count("2"), Some(2));
    assert_eq!(parse_flex_line_count("round(up, calc(7/2))"), Some(4));
    assert_eq!(parse_flex_line_count("calc(NaN)"), Some(1));
    assert_eq!(parse_flex_line_count("calc(0)"), Some(1));
    assert_eq!(parse_flex_line_count("calc(1 + 2 * 3)"), Some(7));
    for value in ["0", "-1", "1.5", "auto", "wrap", "calc(", "round(up)x"] {
        assert_eq!(parse_flex_line_count(value), None, "{value}");
    }
    let mut declaration = CSSStyleDeclaration::new();
    assert_eq!(declaration.get_property("flex-line-count"), "1");
    declaration.set_property("flex-line-count", "round(up, calc(7/2))");
    assert_eq!(declaration.get_property("flex-line-count"), "4");
}

#[test]
fn table_display_values_round_trip_without_falling_back_to_flex() {
    for (value, expected) in [
        ("table", Display::Table),
        ("inline-table", Display::InlineTable),
        ("table-row-group", Display::TableRowGroup),
        ("table-row", Display::TableRow),
        ("table-cell", Display::TableCell),
        ("table-caption", Display::TableCaption),
    ] {
        let mut declaration = CSSStyleDeclaration::new();
        declaration.set_property("display", value);
        assert_eq!(declaration.inner.display, expected);
        assert_eq!(declaration.get_property("display"), value);
    }
}

#[test]
fn flex_flow_sets_direction_and_wrap() {
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("flex-flow", "column wrap");
    assert_eq!(declaration.inner.flex_direction(), FlexDirection::Column);
    assert_eq!(declaration.inner.flex_wrap(), FlexWrap::Wrap);
    // An omitted longhand resets to its initial value.
    declaration.set_property("flex-flow", "wrap-reverse");
    assert_eq!(declaration.inner.flex_direction(), FlexDirection::Row);
    assert_eq!(declaration.inner.flex_wrap(), FlexWrap::WrapReverse);
    declaration.set_property("flex-flow", "row-reverse");
    assert_eq!(
        declaration.inner.flex_direction(),
        FlexDirection::RowReverse
    );
    assert_eq!(declaration.inner.flex_wrap(), FlexWrap::NoWrap);
    // Invalid declarations are dropped.
    declaration.set_property("flex-flow", "column column");
    declaration.set_property("flex-flow", "wrap bogus");
    assert_eq!(
        declaration.inner.flex_direction(),
        FlexDirection::RowReverse
    );
    assert_eq!(declaration.inner.flex_wrap(), FlexWrap::NoWrap);
}

#[test]
fn flex_basis_content_is_a_marker_over_an_auto_basis() {
    let marked = |declaration: &CSSStyleDeclaration| {
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .is_some_and(|props| props.contains_key(FLEX_BASIS_CONTENT_PROPERTY))
    };
    let mut declaration = CSSStyleDeclaration::new();
    declaration.set_property("flex", "1 1 content");
    assert!(marked(&declaration));
    assert_eq!(declaration.inner.flex_basis(), Dimension::Auto);
    declaration.set_property("flex", "1 1 auto");
    assert!(!marked(&declaration));
    declaration.set_property("flex-basis", "content");
    assert!(marked(&declaration));
    declaration.set_property("flex-basis", "10px");
    assert!(!marked(&declaration));
}

#[test]
fn last_baseline_alignment_sets_a_layout_marker() {
    let marker = |declaration: &CSSStyleDeclaration, property: &str| {
        declaration
            .inner
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(&format!("{LAST_BASELINE_PREFIX}{property}")))
            .map(|value| value.to_string())
    };
    let mut d = CSSStyleDeclaration::new();
    for (property, key) in [
        ("align-items", "align-items"),
        ("align-self", "align-self"),
        ("justify-self", "justify-self"),
        ("justify-items", "justify-items"),
    ] {
        assert_eq!(marker(&d, key), None);
        d.set_property(property, "last baseline");
        assert_eq!(marker(&d, key).as_deref(), Some("1"), "{property}");
        // Whitespace and case do not matter; any other value clears it.
        d.set_property(property, "  LAST   Baseline ");
        assert_eq!(marker(&d, key).as_deref(), Some("1"), "{property}");
        d.set_property(property, "baseline");
        assert_eq!(marker(&d, key), None, "{property}");
        d.set_property(property, "last baseline");
        d.set_property(property, "first baseline");
        assert_eq!(marker(&d, key), None, "{property}");
    }
    // The typed fields are unchanged by the marker.
    d.set_property("align-items", "last baseline");
    assert_eq!(d.inner.align_items(), parse_align_items("last baseline"));
}

#[test]
fn inherit_box_alignment_copies_typed_values_and_markers() {
    let mut parent = CSSStyleDeclaration::new();
    parent.set_property("align-items", "last baseline");
    parent.set_property("justify-items", "start");
    parent.set_property("place-content", "end");
    let mut child = CSSStyleDeclaration::new();
    for longhand in [
        "align-items",
        "justify-items",
        "align-content",
        "justify-content",
    ] {
        inherit_box_alignment(&mut child.inner, &parent.inner, longhand);
    }
    assert_eq!(child.inner.align_items(), parent.inner.align_items());
    assert_eq!(child.inner.justify_items(), parent.inner.justify_items());
    assert_eq!(child.inner.align_content(), parent.inner.align_content());
    assert_eq!(
        child.inner.justify_content(),
        parent.inner.justify_content()
    );
    let marker = |style: &Style, key: &str| {
        style
            .custom_properties()
            .as_ref()
            .and_then(|props| props.get(key))
            .map(|value| value.to_string())
    };
    for key in [
        ALIGN_ITEMS_KEYWORD_PROPERTY.to_string(),
        format!("{LAST_BASELINE_PREFIX}align-items"),
        JUSTIFY_CONTENT_PROPERTY.to_string(),
    ] {
        assert_eq!(
            marker(&child.inner, &key),
            marker(&parent.inner, &key),
            "{key}"
        );
    }
    assert_eq!(
        marker(&child.inner, &format!("{LAST_BASELINE_PREFIX}align-items")).as_deref(),
        Some("1")
    );
}

#[test]
fn flex_flow_shorthand_expands_to_direction_and_wrap() {
    use w3cos_std::style::{FlexDirection, FlexWrap};
    let apply = |declaration: &mut CSSStyleDeclaration, value: &str| {
        declaration.set_property("flex-flow", value);
        (
            declaration.inner.flex_direction(),
            declaration.inner.flex_wrap(),
        )
    };
    let mut d = CSSStyleDeclaration::new();
    assert_eq!(
        apply(&mut d, "column wrap"),
        (FlexDirection::Column, FlexWrap::Wrap)
    );
    // Either order; an omitted part resets to its initial value.
    assert_eq!(
        apply(&mut d, "wrap-reverse row-reverse"),
        (FlexDirection::RowReverse, FlexWrap::WrapReverse)
    );
    assert_eq!(
        apply(&mut d, "column"),
        (FlexDirection::Column, FlexWrap::NoWrap)
    );
    assert_eq!(apply(&mut d, "wrap"), (FlexDirection::Row, FlexWrap::Wrap));
    assert_eq!(
        apply(&mut d, "COLUMN-REVERSE NOWRAP"),
        (FlexDirection::ColumnReverse, FlexWrap::NoWrap)
    );
    // CSS-wide keywords reset both parts.
    apply(&mut d, "column wrap");
    assert_eq!(
        apply(&mut d, "initial"),
        (FlexDirection::Row, FlexWrap::NoWrap)
    );
    // Invalid declarations (duplicate or unknown parts) are ignored whole.
    apply(&mut d, "column wrap");
    for bad in ["column row", "wrap nowrap", "foo", "column wrap extra", ""] {
        assert_eq!(
            apply(&mut d, bad),
            (FlexDirection::Column, FlexWrap::Wrap),
            "{bad:?}"
        );
    }
    // The camelCase CSSOM name and the longhands keep working.
    d.set_property("flexFlow", "row-reverse wrap");
    assert_eq!(d.inner.flex_direction(), FlexDirection::RowReverse);
    assert_eq!(d.inner.flex_wrap(), FlexWrap::Wrap);
    d.set_property("flex-direction", "column");
    assert_eq!(d.inner.flex_direction(), FlexDirection::Column);
    assert_eq!(d.inner.flex_wrap(), FlexWrap::Wrap);
}

/// Each camelCase CSSOM name sets and reads the property of its kebab-case
/// name, and the declaration list keeps the name as it was written.
#[cfg(test)]
mod css_property_name_tests {
    use super::{CSSStyleDeclaration, css_property_name};
    use std::borrow::Cow;

    #[test]
    fn camel_case_names_become_kebab_case() {
        for (name, css) in [
            ("flexGrow", "flex-grow"),
            ("borderTopLeftRadius", "border-top-left-radius"),
            ("webkitLineClamp", "webkit-line-clamp"),
            ("cssFloat", "float"),
        ] {
            assert_eq!(css_property_name(name), css);
        }
        for name in [
            "color",
            "flex-grow",
            "-webkit-box-orient",
            "--Brand",
            "--myColor",
        ] {
            assert!(matches!(css_property_name(name), Cow::Borrowed(same) if same == name));
        }
    }

    #[test]
    fn camel_case_declarations_match_kebab_case_ones() {
        for (camel, kebab, value) in [
            ("alignSelf", "align-self", "safe center"),
            ("animationDuration", "animation-duration", "2s"),
            ("backgroundColor", "background-color", "red"),
            ("borderBlock", "border-block", "2px solid red"),
            ("borderInlineStart", "border-inline-start", "bogus"),
            ("borderRightStyle", "border-right-style", "solid"),
            ("borderBottomStyle", "border-bottom-style", "dashed"),
            ("columnCount", "column-count", "3"),
            ("cssFloat", "float", "left"),
            ("fontSize", "font-size", "20px"),
            ("gridRowStart", "grid-row-start", "2"),
            ("lineHeight", "line-height", "-1"),
            ("listStyle", "list-style", "none"),
            ("maxBlockSize", "max-block-size", "10px"),
            ("minInlineSize", "min-inline-size", "min-content"),
            ("tabSize", "tab-size", "4"),
            ("textDecorationColor", "text-decoration-color", "blue"),
            ("webkitBoxOrient", "-webkit-box-orient", "vertical"),
            ("webkitLineClamp", "-webkit-line-clamp", "2"),
        ] {
            for map_logical in [false, true] {
                let [camel_style, kebab_style] = [camel, kebab].map(|name| {
                    let mut style = CSSStyleDeclaration::new();
                    style.map_logical = map_logical;
                    style.map_block_axis = map_logical;
                    style.set_property(name, value);
                    style
                });
                assert_eq!(
                    format!("{:?}", camel_style.to_style()),
                    format!("{:?}", kebab_style.to_style()),
                    "{camel}: {value}"
                );
                assert_eq!(
                    camel_style.get_property(camel),
                    kebab_style.get_property(kebab)
                );
            }
        }
    }

    #[test]
    fn to_style_without_inline_declarations_zeros_invisible_borders() {
        let mut style = CSSStyleDeclaration::from_style(w3cos_std::style::Style::default());
        style
            .inner
            .set_border_styles([Some(w3cos_std::style::BorderLineStyle::None); 4]);
        style.inner.set_border_width(4.0);
        style.inner.set_border_top_width(Some(4.0));
        style.inner.set_border_right_width(Some(4.0));
        style.inner.set_border_bottom_width(Some(4.0));
        style.inner.set_border_left_width(Some(4.0));
        assert!(style.inline_declarations.is_empty());
        let used = style.to_style();
        assert_eq!(used.border_top_width(), Some(0.0));
        assert_eq!(used.border_right_width(), Some(0.0));
        assert_eq!(used.border_bottom_width(), Some(0.0));
        assert_eq!(used.border_left_width(), Some(0.0));
        assert_eq!(used.computed_border_widths(), [None; 4]);
    }

    #[test]
    fn to_style_without_inline_declarations_keeps_visible_border_widths() {
        let mut style = CSSStyleDeclaration::from_style(w3cos_std::style::Style::default());
        style
            .inner
            .set_border_styles([Some(w3cos_std::style::BorderLineStyle::Solid); 4]);
        style.inner.set_border_top_width(Some(3.0));
        style.inner.set_border_right_width(Some(3.0));
        style.inner.set_border_bottom_width(Some(3.0));
        style.inner.set_border_left_width(Some(3.0));
        assert!(style.inline_declarations.is_empty());
        let used = style.to_style();
        assert_eq!(used.border_top_width(), Some(3.0));
        assert_eq!(used.border_right_width(), Some(3.0));
        assert_eq!(used.border_bottom_width(), Some(3.0));
        assert_eq!(used.border_left_width(), Some(3.0));
    }

    #[test]
    fn the_declaration_list_keeps_the_written_name() {
        let mut style = CSSStyleDeclaration::new();
        style.set_property("flexGrow", "1");
        style.set_property("flexGrow", "2");
        style.set_property("--myColor", "red");
        assert_eq!(
            style.inline_declarations,
            [("flexGrow", "2"), ("--myColor", "red")]
                .map(|(name, value)| (name.to_string(), value.to_string()))
        );
        assert_eq!(style.inner.flex_grow(), 2.0);
    }
}
