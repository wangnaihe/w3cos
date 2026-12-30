//! Text measurement and wrapping (layout estimates + font-accurate paint).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;

use w3cos_std::style::{Display, Style, WhiteSpace};

const TEXT_PAINT_CACHE_CAPACITY: usize = 4096;
const FORCED_LINE_BREAK: char = '\u{2028}';
const PARAGRAPH_SEPARATOR: char = '\u{2029}';

pub(crate) use w3cos_std::inline_text::explicit_hyphen_break_end;

/// Used inline advances occupy CSS layout units, not raw shaping precision.
/// Keep glyph positions and Canvas measurements unsnapped; only the layout
/// item advance is rounded upward, as in Blink ShapeResult::SnappedWidth.
pub(crate) fn inline_layout_advance(advance: f32) -> f32 {
    let units = advance * 64.0;
    if units.is_finite() {
        units.ceil() / 64.0
    } else {
        advance
    }
}

/// Carry source boundaries through whitespace preparation and soft line cuts.
/// Line matching is monotonic, so repeated text maps to its own source range.
pub(crate) fn authored_line_styles(
    text: &str,
    style: &Style,
    lines: &[String],
) -> Option<Vec<Style>> {
    // One line and no fragment-end or CSSOM-owner stamp: the line's ends
    // are just its length and it has no owner ranges, which reads the same as
    // `style` (`line_metadata_reads_unchanged`), so the answer is `None`
    // whether or not the line is found below.
    if lines.len() == 1
        && style.custom_properties().as_ref().is_none_or(|properties| {
            properties
                .get(w3cos_std::inline_text::FRAGMENT_ENDS)
                .is_none()
                && properties
                    .get(w3cos_std::inline_text::CSSOM_OWNER_RANGES)
                    .is_none()
        })
    {
        return None;
    }
    authored_line_styles_full(text, style, lines)
}

fn authored_line_styles_full(text: &str, style: &Style, lines: &[String]) -> Option<Vec<Style>> {
    let ends =
        w3cos_std::inline_text::fragment_ends(text, style).unwrap_or_else(|| vec![text.len()]);
    let normalized = prepare_text_for_white_space(text, style.white_space());
    let ends = ends
        .into_iter()
        .map(|end| prepare_text_for_white_space(&text[..end], style.white_space()).len())
        .collect::<Vec<_>>();
    let owner_ranges = w3cos_std::inline_text::cssom_owner_ranges(text, style)
        .into_iter()
        .map(|(owner, start, end)| {
            (
                owner,
                prepare_text_for_white_space(&text[..start], style.white_space()).len(),
                prepare_text_for_white_space(&text[..end], style.white_space()).len(),
            )
        })
        .collect::<Vec<_>>();
    let mut cursor = 0;
    let mut result = Vec::with_capacity(lines.len());
    for line in lines {
        let start = cursor + normalized.get(cursor..)?.find(line.as_str())?;
        let end = start + line.len();
        let local_ends = ends
            .iter()
            .copied()
            .filter(|offset| *offset > start && *offset < end)
            .map(|offset| offset - start)
            .chain(std::iter::once(line.len()))
            .collect::<Vec<_>>();
        let local_owner_ranges = owner_ranges
            .iter()
            .filter_map(|(owner, owner_start, owner_end)| {
                let local_start = (*owner_start).max(start);
                let local_end = (*owner_end).min(end);
                // Disjoint owners can precede this line. Do not subtract
                // the line start until the intersection is known nonempty.
                (local_start < local_end).then(|| (*owner, local_start - start, local_end - start))
            })
            .collect::<Vec<_>>();
        if lines.len() == 1
            && w3cos_std::inline_text::line_metadata_reads_unchanged(
                style,
                line,
                &local_ends,
                &local_owner_ranges,
            )
        {
            // The one line's style would read the same as `style`, which
            // callers fall back to; skip the clone.
            return None;
        }
        let mut line_style = style.clone();
        w3cos_std::inline_text::set_fragment_ends(&mut line_style, line, &local_ends);
        w3cos_std::inline_text::set_cssom_owner_ranges(&mut line_style, line, &local_owner_ranges);
        result.push(line_style);
        cursor = end;
    }
    Some(result)
}

struct TextPaintSlot {
    max_width: u32,
    line_widths: Vec<u32>,
    font: u64,
    font_size: u32,
    white_space: u8,
    break_mode: crate::line_break::BreakMode,
    layout: Rc<TextPaintLayout>,
}

/// Retained shaped text data shared by CPU and GPU painters. Blink keeps the
/// equivalent data in shaped text fragments/display items so scrolling a
/// previously prepared interest rect does not repeat line breaking and ink
/// measurement on the presentation frame.
pub struct TextPaintLayout {
    pub lines: Vec<String>,
    pub ink_bounds: Vec<InkBounds>,
}

/// The logical-start edge belongs to the first inline fragment only. Restore
/// the containing line's start for continuation lines, including the margin
/// already consumed by the first fragment's layout position.
pub(crate) fn inline_text_continuation_box(
    content: crate::layout::LayoutRect,
    style: &Style,
) -> crate::layout::LayoutRect {
    if style.display != Display::Inline {
        return content;
    }
    let padding = style.padding_lengths();
    let margin = style.margin_lengths();
    match style.direction() {
        w3cos_std::style::TextDirection::Ltr => {
            let start = padding.left
                + margin.left
                + style.border_left_width().unwrap_or(style.border_width());
            crate::layout::LayoutRect {
                x: content.x - start,
                width: content.width + start,
                ..content
            }
        }
        w3cos_std::style::TextDirection::Rtl => {
            let start = padding.right
                + margin.right
                + style.border_right_width().unwrap_or(style.border_width());
            crate::layout::LayoutRect {
                width: content.width + start,
                ..content
            }
        }
    }
}

/// Slice an inline decoration around a shaped line's advance box. Horizontal
/// edges occur only at the logical first/last fragment; margins never paint.
pub(crate) fn inline_fragment_border_widths(style: &Style, first: bool, last: bool) -> [f32; 4] {
    let rtl = style.direction() == w3cos_std::style::TextDirection::Rtl;
    [
        style.border_top_width().unwrap_or(style.border_width()),
        if (last && !rtl) || (first && rtl) {
            style.border_right_width().unwrap_or(style.border_width())
        } else {
            0.0
        },
        style.border_bottom_width().unwrap_or(style.border_width()),
        if (first && !rtl) || (last && rtl) {
            style.border_left_width().unwrap_or(style.border_width())
        } else {
            0.0
        },
    ]
}

/// Slice an inline decoration around a shaped line's advance box. Horizontal
/// edges occur only at the logical first/last fragment; margins never paint.
pub(crate) fn inline_fragment_background_box(
    line: crate::layout::LayoutRect,
    advance: f32,
    style: &Style,
    first: bool,
    last: bool,
) -> crate::layout::LayoutRect {
    let padding = style.padding_lengths();
    let rtl = style.direction() == w3cos_std::style::TextDirection::Rtl;
    let left = if (first && !rtl) || (last && rtl) {
        padding.left + style.border_left_width().unwrap_or(style.border_width())
    } else {
        0.0
    };
    let right = if (last && !rtl) || (first && rtl) {
        padding.right + style.border_right_width().unwrap_or(style.border_width())
    } else {
        0.0
    };
    let top = padding.top + style.border_top_width().unwrap_or(style.border_width());
    let bottom = padding.bottom + style.border_bottom_width().unwrap_or(style.border_width());
    crate::layout::LayoutRect {
        x: line.x - left,
        y: line.y - top,
        // Decoration is layout geometry. A raw shaping float just below a
        // half-pixel must not move the border to a different device column.
        // Glyph positions and Canvas text measurements remain unsnapped.
        width: inline_layout_advance(advance.max(0.0)) + left + right,
        height: line.height + top + bottom,
    }
}

/// Justification is applied to spaces in a contextual glyph run, before its
/// precise cursor becomes floating-point paint coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct JustificationExpansion {
    ordinary: f64,
    residual: f64,
    last_space: usize,
}

impl JustificationExpansion {
    pub(crate) fn for_text(mut self, text: &str) -> Self {
        self.last_space = text.rfind(' ').unwrap_or(self.last_space);
        self
    }

    pub(crate) fn at_space(self, byte_offset: usize) -> f64 {
        self.ordinary
            + if byte_offset == self.last_space {
                self.residual
            } else {
                0.0
            }
    }
}

pub(crate) fn justification_expansion(
    line: &str,
    available: f32,
    advance: f32,
) -> Option<JustificationExpansion> {
    if line.starts_with(' ') || line.ends_with(' ') {
        return None;
    }
    let last_space = line.rfind(' ')?;
    let count = line.bytes().filter(|byte| *byte == b' ').count();
    let advance = inline_layout_advance(advance);
    if !available.is_finite() || !advance.is_finite() || available <= advance {
        return None;
    }
    let remainder = f64::from(available - advance);
    let ordinary = (remainder * 65536.0 / count as f64).trunc() / 65536.0;
    Some(JustificationExpansion {
        ordinary,
        residual: remainder - ordinary * count as f64,
        last_space,
    })
}

/// Positions shaped words without changing their glyph advances. Only the
/// collapsible inter-word spaces receive the positive justification remainder.
pub fn justified_word_positions<'a>(
    line: &'a str,
    available: f32,
    mut measure: impl FnMut(&str) -> f32,
) -> Option<Vec<(&'a str, f32)>> {
    let words: Vec<_> = line.split(' ').filter(|word| !word.is_empty()).collect();
    if words.len() < 2 || line.starts_with(' ') || line.ends_with(' ') {
        return None;
    }
    // Justification distributes the remaining used line width, not the raw
    // shaping width. Keep glyph advances unchanged, but use the same snapped
    // inline width as line layout before deciding whether expansion fits.
    let advance = inline_layout_advance(measure(line));
    if !available.is_finite() || available <= advance {
        return None;
    }
    let gaps = words.len() - 1;
    let mut remainder = f64::from(available - advance);
    // ShapeResultSpacing uses 16.16 expansion per opportunity and gives the
    // residual to the final opportunity. Accumulating raw float quotients
    // instead can move a glyph across a raster subpixel phase boundary.
    let extra = (remainder * 65536.0 / gaps as f64).trunc() / 65536.0;
    let mut offset = 0.0_f64;
    let mut output = Vec::with_capacity(words.len());
    for (index, word) in words.into_iter().enumerate() {
        output.push((word, offset as f32));
        if index < gaps {
            let expansion = if index + 1 == gaps { remainder } else { extra };
            remainder -= expansion;
            offset += f64::from(measure(word)) + f64::from(measure(" ")) + expansion;
        }
    }
    Some(output)
}

/// Recover preserved paragraph boundaries from the normalized source rather
/// than treating every non-final painted line as an automatic wrap.
pub fn paragraph_terminal_lines(
    text: &str,
    white_space: WhiteSpace,
    lines: &[String],
) -> Vec<bool> {
    let normalized = prepare_text_for_white_space(text, white_space);
    let mut remaining = normalized.as_str();
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            remaining = remaining.trim_start_matches(' ');
            if let Some(rest) = remaining.strip_prefix(line.as_str()) {
                remaining = rest.trim_start_matches(' ');
            }
            let terminal =
                remaining.starts_with(['\n', FORCED_LINE_BREAK]) || index + 1 == lines.len();
            if remaining.starts_with(['\n', FORCED_LINE_BREAK]) {
                remaining = &remaining[remaining.chars().next().unwrap().len_utf8()..];
            }
            terminal
        })
        .collect()
}

pub struct TextPrepaintRequest {
    pub text: String,
    pub width: f32,
    pub font_size: f32,
    pub white_space: WhiteSpace,
}

#[derive(Default)]
struct TextPaintCache {
    /// Keyed by the text alone so a hit does not allocate the key.
    entries: HashMap<String, Vec<TextPaintSlot>>,
    len: usize,
}

thread_local! {
    static TEXT_PAINT_CACHE: RefCell<TextPaintCache> = RefCell::new(TextPaintCache::default());
}

fn white_space_key(value: WhiteSpace) -> u8 {
    match value {
        WhiteSpace::Normal => 0,
        WhiteSpace::NoWrap => 1,
        WhiteSpace::Pre => 2,
        WhiteSpace::PreWrap => 3,
        WhiteSpace::PreLine => 4,
    }
}

fn normalized_segment_breaks(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '\r' => {
                if characters.peek() == Some(&'\n') {
                    characters.next();
                }
                output.push('\n');
            }
            '\u{000c}' => output.push('\n'),
            _ => output.push(character),
        }
    }
    output
}

fn collapse_css_whitespace_sequences(text: &str) -> String {
    let mut output = String::with_capacity(text.len());
    let mut pending_space = false;
    for character in text.chars() {
        if character == FORCED_LINE_BREAK {
            // A lowered BR remains a mandatory break in collapsing modes.
            // Its line edges discard adjacent CSS spaces; they are not a
            // shaping advance on either side of the break.
            pending_space = false;
            output.push(character);
        } else if matches!(character, ' ' | '\t' | '\n' | '\u{000c}') {
            pending_space = true;
        } else {
            if pending_space {
                if !output.ends_with(FORCED_LINE_BREAK) {
                    output.push(' ');
                }
                pending_space = false;
            }
            output.push(character);
        }
    }
    if pending_space && !output.ends_with(FORCED_LINE_BREAK) {
        output.push(' ');
    }
    output
}

fn collapse_pre_line_whitespace(text: &str) -> String {
    let lines = text.split('\n').collect::<Vec<_>>();
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let collapsed = collapse_css_whitespace_sequences(line);
            let collapsed = if index > 0 {
                collapsed.trim_start_matches(' ')
            } else {
                collapsed.as_str()
            };
            let collapsed = if index + 1 < lines.len() {
                collapsed.trim_end_matches(' ')
            } else {
                collapsed
            };
            collapsed.to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn expand_tabs(text: &str) -> String {
    const TAB_SIZE: usize = 8;

    let mut output = String::with_capacity(text.len());
    let mut column = 0usize;
    for character in text.chars() {
        match character {
            '\n' | FORCED_LINE_BREAK => {
                output.push('\n');
                column = 0;
            }
            '\t' => {
                let spaces = TAB_SIZE - column % TAB_SIZE;
                output.extend(std::iter::repeat_n(' ', spaces));
                column += spaces;
            }
            _ => {
                output.push(character);
                column += 1;
            }
        }
    }
    output
}

pub fn prepare_text_for_white_space(text: &str, white_space: WhiteSpace) -> String {
    let text = normalized_segment_breaks(text);
    match white_space {
        WhiteSpace::Normal | WhiteSpace::NoWrap => collapse_css_whitespace_sequences(&text),
        WhiteSpace::PreLine => collapse_pre_line_whitespace(&text),
        // A `pre` line never soft-wraps, so its preserved tabs stay tab
        // characters and are advanced to the block's tab stops from the
        // line start when the line is measured and painted (Blink shapes a
        // tab as a ShapeResult whose width depends on its line position;
        // `tab-size` is honoured there). pre-wrap still expands to columns
        // because wrapping measures partial runs.
        WhiteSpace::Pre => text.replace(FORCED_LINE_BREAK, "\n"),
        WhiteSpace::PreWrap => expand_tabs(&text),
    }
}

/// The break at the end of an inline text fragment terminates its current
/// line, but there is no following fragment with paintable area. Keep the
/// break in shaping/flow while excluding that synthetic empty fragment from
/// the inline box's used block size. Block/pre boxes still retain their final
/// empty line.
pub fn used_text_line_count(text: &str, style: &Style, lines: &[String]) -> usize {
    let terminal_preserved_break = text
        .chars()
        .next_back()
        .is_some_and(|character| matches!(character, '\n' | FORCED_LINE_BREAK));
    if style.display == Display::Inline
        && terminal_preserved_break
        && lines.last().is_some_and(String::is_empty)
    {
        lines.len().saturating_sub(1).max(1)
    } else {
        lines.len().max(1)
    }
}

/// Characters that should not begin a new line (CJK punctuation rules).
fn may_not_start_line(ch: char) -> bool {
    matches!(
        ch,
        '。' | '，'
            | '、'
            | '；'
            | '：'
            | '？'
            | '！'
            | '.'
            | ','
            | ';'
            | ':'
            | '?'
            | '!'
            | ')'
            | '）'
            | '」'
            | '』'
            | '》'
            | '】'
            | '％'
            | '%'
            | '…'
    )
}

/// Characters that should not end a line.
fn may_not_end_line(ch: char) -> bool {
    matches!(
        ch,
        '(' | '（' | '「' | '『' | '《' | '【' | '￥' | '$' | '£'
    )
}

fn is_orphan_punctuation_line(line: &str) -> bool {
    let t = line.trim();
    !t.is_empty() && t.chars().all(may_not_start_line)
}

fn merge_orphan_punctuation_lines(lines: &mut Vec<String>) {
    let mut i = 1;
    while i < lines.len() {
        if is_orphan_punctuation_line(&lines[i]) {
            let tail = lines[i].clone();
            lines[i - 1].push_str(&tail);
            lines.remove(i);
        } else {
            i += 1;
        }
    }
}

fn collapses_wrap_space(white_space: WhiteSpace) -> bool {
    matches!(white_space, WhiteSpace::Normal | WhiteSpace::PreLine)
}

fn wrap_greedy<F>(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    collapse_overflow_space: bool,
    mut char_width: F,
) -> Vec<String>
where
    F: FnMut(char) -> f32,
{
    if max_width <= 1.0 {
        // Finite narrow widths are real CSS constraints, not an unbounded
        // layout sentinel. Keep unbreakable words overflowing intact while
        // still taking ordinary spaces and CJK break opportunities.
        return wrap_greedy_with_line_width(
            text,
            1,
            false,
            crate::line_break::BreakMode::default(),
            |index| {
                if index == 0 {
                    first_line_width
                } else {
                    max_width
                }
            },
            |run| run.chars().map(&mut char_width).sum(),
        );
    }

    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut current_w = 0.0f32;

    let mut flush = |lines: &mut Vec<String>, current: &mut String, current_w: &mut f32| {
        if !current.is_empty() {
            lines.push(std::mem::take(current));
            *current_w = 0.0;
        }
    };

    for ch in text.chars() {
        if matches!(ch, '\n' | FORCED_LINE_BREAK) {
            lines.push(std::mem::take(&mut current));
            current_w = 0.0;
            continue;
        }
        let cw = char_width(ch);
        let available_width = if lines.is_empty() {
            first_line_width
        } else {
            max_width
        };
        if !current.is_empty() && current_w + cw > available_width {
            // `white-space: normal` / `pre-line`: the space that ends the
            // line is the wrap opportunity. It is not the first glyph of
            // the next line (an Ahem space is one em and would force
            // another break).
            if collapse_overflow_space && ch == ' ' {
                // Only a space that does not fit is the wrap opportunity.
                // A space that fits — a leading space, a trailing space
                // inside the line, or a run whose whole text is one space —
                // stays in the measured line. Dropping every space that
                // starts an empty buffer turned " BB" into "BB" (one em
                // short) and " " into an empty line.
                flush(&mut lines, &mut current, &mut current_w);
                continue;
            }
            if may_not_start_line(ch) {
                // Keep closing punctuation with the preceding character
                // without letting the completed line exceed its paint box.
                // Moving one character is the usual CJK kinsoku fallback.
                if let Some(last) = current.pop() {
                    let last_w = char_width(last);
                    current_w = (current_w - last_w).max(0.0);
                    flush(&mut lines, &mut current, &mut current_w);
                    current.push(last);
                    current_w = last_w;
                }
            } else if current.chars().last().is_some_and(may_not_end_line) {
                let last = current.pop().unwrap();
                flush(&mut lines, &mut current, &mut current_w);
                current.push(last);
                current_w = char_width(last);
            } else {
                flush(&mut lines, &mut current, &mut current_w);
            }
        }
        current.push(ch);
        current_w += cw;
    }
    if !current.is_empty() || text.ends_with('\n') {
        lines.push(current);
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    merge_orphan_punctuation_lines(&mut lines);
    lines
}

/// Greedy wrapping backed by shaped-run measurement.
///
/// Summing isolated glyph advances loses kerning and shaping adjustments. That
/// is observable when a shrink-to-fit inline box is exactly its max-content
/// width: layout measures the shaped word, while paint used to wrap its final
/// glyph because the isolated advances were wider. Measure each candidate run
/// with the paint backend so line breaking and intrinsic sizing share one
/// metric space.
fn wrap_greedy_with_run_width<F>(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    preserve_spaces: bool,
    mode: crate::line_break::BreakMode,
    run_width: F,
) -> Vec<String>
where
    F: FnMut(&str) -> f32,
{
    wrap_greedy_with_line_width(
        text,
        1,
        preserve_spaces,
        mode,
        |index| {
            if index == 0 {
                first_line_width
            } else {
                max_width
            }
        },
        run_width,
    )
}

fn defer_unbreakable_word_to_available_band(
    lines: &mut Vec<String>,
    word: &str,
    max_defer_lines: usize,
    line_width: &mut impl FnMut(usize) -> f32,
    run_width: &mut impl FnMut(&str) -> f32,
) {
    if word.is_empty()
        || word
            .chars()
            .any(|ch| (ch.is_whitespace() && ch != '\u{00a0}') || is_cjk_line_break_character(ch))
    {
        return;
    }
    let width = run_width(word);
    if width > line_width(lines.len()) + 0.01 {
        // Every complete word, not only the paragraph's first word, can
        // wait for a wider float band. If no later band fits, preserve the
        // usual unbreakable overflow instead of manufacturing clearance.
        for index in lines.len() + 1..=max_defer_lines {
            if width <= line_width(index) + 0.01 {
                lines.resize(index, String::new());
                break;
            }
        }
    }
}

fn wrap_greedy_with_line_width(
    text: &str,
    max_defer_lines: usize,
    preserve_spaces: bool,
    mode: crate::line_break::BreakMode,
    line_width: impl FnMut(usize) -> f32,
    run_width: impl FnMut(&str) -> f32,
) -> Vec<String> {
    wrap_greedy_with_line_width_estimated(
        text,
        max_defer_lines,
        preserve_spaces,
        mode,
        line_width,
        run_width,
        None,
    )
}

/// Cluster advances of a whole paragraph, shaped once, and the largest
/// difference between a line measured from them and the same line shaped
/// on its own (the contextual shaping lost at the two cut points).
pub(crate) struct ParagraphWidths {
    /// UTF-8 start of each cluster of the prepared text, ascending.
    starts: Vec<usize>,
    /// `before[i]` is the summed advance of clusters `0..i`.
    before: Vec<f32>,
    len: usize,
    margin: f32,
    /// `W3COS_PARAGRAPH_INDEX`: `by_byte[b]` is the number of clusters
    /// starting before byte `b` (`0..=len`), so the per-character checks of
    /// the line breaker read offsets without a search (Blink's ShapeResult
    /// keeps per-character data indexed by offset).
    by_byte: Option<Vec<u32>>,
}

/// `W3COS_PARAGRAPH_INDEX=1|verify` (default off): see
/// [`ParagraphWidths::by_byte`]. `verify` also searches and compares.
fn paragraph_index_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = PARAGRAPH_INDEX_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("W3COS_PARAGRAPH_INDEX").as_deref() {
        Ok("1") => 1,
        Ok("verify") => 2,
        _ => 0,
    })
}

#[cfg(test)]
thread_local! {
    pub(crate) static PARAGRAPH_INDEX_OVERRIDE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

thread_local! {
    pub(crate) static PARAGRAPH_INDEX_MISMATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

impl ParagraphWidths {
    pub(crate) fn new(clusters: &[(usize, f32)], len: usize, margin: f32) -> Option<Self> {
        if clusters.windows(2).any(|pair| pair[0].0 >= pair[1].0)
            || clusters.last().is_some_and(|last| last.0 >= len)
            || !margin.is_finite()
        {
            return None;
        }
        let mut before = Vec::with_capacity(clusters.len() + 1);
        let mut sum = 0.0f32;
        before.push(0.0);
        for (_, advance) in clusters {
            if !advance.is_finite() {
                return None;
            }
            sum += advance;
            before.push(sum);
        }
        let starts: Vec<usize> = clusters.iter().map(|(start, _)| *start).collect();
        let by_byte = (paragraph_index_mode() != 0).then(|| {
            let mut by_byte = Vec::with_capacity(len + 1);
            let mut count = 0usize;
            for byte in 0..=len {
                while count < starts.len() && starts[count] < byte {
                    count += 1;
                }
                by_byte.push(count as u32);
            }
            by_byte
        });
        Some(Self {
            starts,
            before,
            len,
            margin,
            by_byte,
        })
    }

    /// Number of clusters starting before `byte`.
    fn clusters_before(&self, byte: usize) -> usize {
        let searched = || self.starts.partition_point(|&start| start < byte);
        match self.by_byte.as_ref().and_then(|by_byte| by_byte.get(byte)) {
            Some(&count) => {
                let count = count as usize;
                if paragraph_index_mode() == 2 {
                    w3cos_dom::verify_hit!("W3COS_PARAGRAPH_INDEX");
                    if count != searched() {
                        PARAGRAPH_INDEX_MISMATCHES.with(|n| n.set(n.get() + 1));
                        eprintln!("[paragraph-index-verify] mismatch at byte {byte}");
                        return searched();
                    }
                }
                count
            }
            None => searched(),
        }
    }

    /// Advance of the clusters starting before `byte`.
    fn advance_before(&self, byte: usize) -> f32 {
        self.before[self.clusters_before(byte)]
    }

    /// A cut that does not split a cluster (Blink reuses a ShapeResult only
    /// at safe-to-break offsets; a partial cluster such as half an emoji ZWJ
    /// sequence shapes to different glyphs on its own).
    fn is_cluster_boundary(&self, byte: usize) -> bool {
        if byte == self.len {
            return true;
        }
        if self.by_byte.is_some() && byte < self.len {
            let index = self.clusters_before(byte);
            return self.starts.get(index) == Some(&byte);
        }
        self.starts.binary_search(&byte).is_ok()
    }

    /// Whether `text[start..end]` certainly fits `available`: both cuts are
    /// cluster boundaries and its paragraph advance stays a whole margin
    /// short of it.
    fn certainly_fits(&self, start: usize, end: usize, available: f32) -> bool {
        self.is_cluster_boundary(start)
            && self.is_cluster_boundary(end)
            && self.advance_before(end) - self.advance_before(start) + self.margin < available
    }

    /// Whether the whole paragraph certainly overflows `available`: its
    /// advance exceeds it by more than a whole margin.
    fn certainly_overflows(&self, available: f32) -> bool {
        self.advance_before(self.len) - self.margin > available
    }
}

/// `W3COS_WRAP_FIT_ESTIMATE=1|verify` (default off): the one-line check
/// before greedy wrapping reads the paragraph's single shaping (Blink's
/// line breaker takes the whole paragraph's ShapeResult width) and shapes
/// the whole text on its own only when that lands within a margin of the
/// available width. `verify` also shapes it and reports a differing answer.
pub(crate) fn wrap_fit_estimate_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = WRAP_FIT_ESTIMATE_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_WRAP_FIT_ESTIMATE").as_deref() {
            Ok("1") => 1,
            Ok("verify") => 2,
            _ => 0,
        },
    )
}

#[cfg(test)]
thread_local! {
    pub(crate) static WRAP_FIT_ESTIMATE_OVERRIDE: std::cell::Cell<Option<u8>> = const { std::cell::Cell::new(None) };
}

thread_local! {
    pub(crate) static WRAP_FIT_ESTIMATE_HITS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    pub(crate) static WRAP_FIT_ESTIMATE_MISMATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn wrap_estimate_verify() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("W3COS_WRAP_ESTIMATE_VERIFY").is_some_and(|v| v != "0"))
}

/// Greedy wrapping that measures a candidate line on its own only when its
/// advance in the paragraph's single shaping (`estimate`, Blink's
/// ShapingLineBreaker reading line widths from the paragraph ShapeResult)
/// comes within a margin of the available width. Lines far from the edge
/// fit whatever the cut points' contextual shaping does, so skipping their
/// exact measurement keeps every break where it was.
fn wrap_greedy_with_line_width_estimated(
    text: &str,
    max_defer_lines: usize,
    preserve_spaces: bool,
    mode: crate::line_break::BreakMode,
    mut line_width: impl FnMut(usize) -> f32,
    mut run_width: impl FnMut(&str) -> f32,
    mut estimate: Option<&mut dyn FnMut(&str) -> Option<ParagraphWidths>>,
) -> Vec<String> {
    // Shaping prefixes is not monotonic: a trailing directional control can
    // change neutral resolution and reduce the complete run's advance. Never
    // invent a soft break when that complete run fits the first available band.
    // Mandatory breaks still take the ordinary line-by-line path below.
    // Shaped on the first overflow check, like the opportunities.
    let mut paragraph: Option<Option<ParagraphWidths>> = None;
    if !text.is_empty()
        && !text
            .chars()
            .any(|ch| matches!(ch, '\n' | FORCED_LINE_BREAK))
    {
        let available_width = line_width(0).max(1.0);
        let fitting_roundoff = available_width * f32::EPSILON * 4.0;
        let limit = available_width + fitting_roundoff;
        let fit_mode = wrap_fit_estimate_mode();
        // `Some(fits)` when the paragraph shaping decides it.
        let estimated = match (fit_mode, estimate.as_mut()) {
            (0, _) | (_, None) => None,
            (_, Some(estimate)) => paragraph
                .get_or_insert_with(|| estimate(text))
                .as_ref()
                .and_then(|widths| {
                    if widths.certainly_fits(0, text.len(), limit) {
                        Some(true)
                    } else if widths.certainly_overflows(limit) {
                        Some(false)
                    } else {
                        None
                    }
                }),
        };
        let fits = match estimated {
            Some(fits) if fit_mode == 1 => {
                WRAP_FIT_ESTIMATE_HITS.with(|n| n.set(n.get() + 1));
                fits
            }
            Some(fits) => {
                WRAP_FIT_ESTIMATE_HITS.with(|n| n.set(n.get() + 1));
                w3cos_dom::verify_hit!("W3COS_WRAP_FIT_ESTIMATE");
                let exact = run_width(text) <= limit;
                if exact != fits {
                    WRAP_FIT_ESTIMATE_MISMATCHES.with(|n| n.set(n.get() + 1));
                    eprintln!(
                        "[wrap-fit-estimate-verify] mismatch: estimate {fits} exact {exact} for {} bytes",
                        text.len()
                    );
                }
                exact
            }
            None => run_width(text) <= limit,
        };
        if fits {
            return vec![text.to_string()];
        }
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    // `current` is always `text[current_start..]` up to the character being
    // placed, so break opportunities of the whole text index into it.
    let mut current_start = 0usize;
    // UAX #14 opportunities (crate::line_break), computed on the first
    // overflow only: most runs fit and never need them.
    let mut opportunities: Option<Vec<usize>> = None;
    let flush = |lines: &mut Vec<String>, current: &mut String| {
        if !current.is_empty() {
            lines.push(std::mem::take(current));
        }
    };

    for (position, ch) in text.char_indices() {
        if matches!(ch, ' ' | '\n' | FORCED_LINE_BREAK) {
            defer_unbreakable_word_to_available_band(
                &mut lines,
                &current,
                max_defer_lines,
                &mut line_width,
                &mut run_width,
            );
        }
        if matches!(ch, '\n' | FORCED_LINE_BREAK) {
            lines.push(std::mem::take(&mut current));
            current_start = position + ch.len_utf8();
            continue;
        }

        current.push(ch);
        let available_width = line_width(lines.len()).max(1.0);
        // Line edges and shaped cluster sums cross f32 boundaries. Recovering
        // an available advance by subtracting absolute edges can lose a few
        // ulps; do not turn that numerical loss into a CSS soft break. This is
        // far below a 1/64px LayoutUnit, so genuinely narrower lines still wrap.
        let fitting_roundoff = available_width.max(1.0) * f32::EPSILON * 4.0;
        let certainly_fits = estimate.as_mut().is_some_and(|estimate| {
            paragraph
                .get_or_insert_with(|| estimate(text))
                .as_ref()
                .is_some_and(|widths| {
                    widths.certainly_fits(
                        current_start,
                        position + ch.len_utf8(),
                        available_width + fitting_roundoff,
                    )
                })
        });
        if certainly_fits && wrap_estimate_verify() {
            let exact = run_width(&current);
            if exact > available_width + fitting_roundoff {
                eprintln!(
                    "[wrap-estimate-verify] {current:?} exact {exact} > available {available_width}"
                );
            }
        }
        if !certainly_fits
            && current.chars().count() > 1
            && run_width(&current) > available_width + fitting_roundoff
        {
            if mode.hang_last_punctuation
                && position + ch.len_utf8() == text.len()
                && crate::line_break::is_hangable_last(ch)
            {
                // hanging-punctuation: last.
                continue;
            }
            if ch == ' ' && mode.break_space == crate::line_break::BreakSpace::AfterSpaceRun {
                if preserve_spaces {
                    // Preserved spaces hang past the line end.
                    continue;
                }
                // A collapsible space at the end of the line is removed;
                // the next line starts after it.
                current.pop();
                while current.ends_with(' ') {
                    current.pop();
                }
                flush(&mut lines, &mut current);
                current_start = position + 1;
                continue;
            }
            // NGLineBreaker: the latest break opportunity before the
            // overflowing character (explicit hyphens stay on the preceding
            // line), or, for overflow-wrap: anywhere / break-word, the latest
            // grapheme boundary when the run has no opportunity.
            let opportunities = opportunities
                .get_or_insert_with(|| crate::line_break::break_opportunities(text, mode));
            let latest = |boundaries: &[usize]| {
                let k = boundaries.partition_point(|&o| o <= position);
                (k > 0 && boundaries[k - 1] > current_start).then(|| boundaries[k - 1])
            };
            let split = latest(opportunities)
                .or_else(|| {
                    // CSS Text 3 5.2: with overflow-wrap: normal, keep-all
                    // may relax to word-break: normal when the line has no
                    // other opportunity.
                    (mode.kind == crate::line_break::LineBreakType::KeepAll)
                        .then(|| {
                            let normal = crate::line_break::BreakMode {
                                kind: crate::line_break::LineBreakType::Normal,
                                ..mode
                            };
                            latest(&crate::line_break::break_opportunities(text, normal))
                        })
                        .flatten()
                })
                .or_else(|| {
                    mode.break_anywhere_if_overflow
                        .then(|| latest(&crate::line_break::grapheme_boundaries(text)))
                        .flatten()
                });
            if let Some(split) = split {
                let at = split - current_start;
                let rest = &current[at..];
                // break-spaces keeps the spaces that start the next line.
                let trimmed = if mode.break_space == crate::line_break::BreakSpace::AfterSpaceRun {
                    rest.trim_start_matches(' ')
                } else {
                    rest
                };
                let skipped = rest.len() - trimmed.len();
                let remainder = trimmed.to_string();
                current.truncate(at);
                if !preserve_spaces {
                    while current.ends_with(' ') {
                        current.pop();
                    }
                }
                flush(&mut lines, &mut current);
                current = remainder;
                current_start = split + skipped;
            }
        }
    }
    defer_unbreakable_word_to_available_band(
        &mut lines,
        &current,
        max_defer_lines,
        &mut line_width,
        &mut run_width,
    );
    if !current.is_empty() || text.ends_with('\n') {
        lines.push(current);
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    merge_orphan_punctuation_lines(&mut lines);
    lines
}

fn sum_char_widths(text: &str, char_width: &mut impl FnMut(char) -> f32) -> f32 {
    text.chars().map(char_width).sum()
}

/// CSS greedy wrap whose line width is the sum of per-character advances.
///
/// [`wrap_greedy_with_line_width_estimated`] remeasures the whole candidate
/// line on every character, which is quadratic in the paragraph length.
/// Summed advances are additive, so the same overflow test can keep a
/// running width and only remeasure a remainder after a soft break.
fn wrap_greedy_css_with_char_width(
    text: &str,
    max_defer_lines: usize,
    preserve_spaces: bool,
    mode: crate::line_break::BreakMode,
    mut line_width: impl FnMut(usize) -> f32,
    mut char_width: impl FnMut(char) -> f32,
) -> Vec<String> {
    if !text.is_empty()
        && !text
            .chars()
            .any(|ch| matches!(ch, '\n' | FORCED_LINE_BREAK))
    {
        let available_width = line_width(0).max(1.0);
        let fitting_roundoff = available_width * f32::EPSILON * 4.0;
        let limit = available_width + fitting_roundoff;
        if sum_char_widths(text, &mut char_width) <= limit {
            return vec![text.to_string()];
        }
    }
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_start = 0usize;
    let mut current_w = 0.0f32;
    let mut current_chars = 0usize;
    let mut opportunities: Option<Vec<usize>> = None;
    let flush = |lines: &mut Vec<String>, current: &mut String| {
        if !current.is_empty() {
            lines.push(std::mem::take(current));
        }
    };

    for (position, ch) in text.char_indices() {
        if matches!(ch, ' ' | '\n' | FORCED_LINE_BREAK) {
            defer_unbreakable_word_to_available_band(
                &mut lines,
                &current,
                max_defer_lines,
                &mut line_width,
                &mut |run| sum_char_widths(run, &mut char_width),
            );
        }
        if matches!(ch, '\n' | FORCED_LINE_BREAK) {
            lines.push(std::mem::take(&mut current));
            current_start = position + ch.len_utf8();
            current_w = 0.0;
            current_chars = 0;
            continue;
        }

        current.push(ch);
        current_w += char_width(ch);
        current_chars += 1;
        let available_width = line_width(lines.len()).max(1.0);
        let fitting_roundoff = available_width.max(1.0) * f32::EPSILON * 4.0;
        if current_chars > 1 && current_w > available_width + fitting_roundoff {
            if mode.hang_last_punctuation
                && position + ch.len_utf8() == text.len()
                && crate::line_break::is_hangable_last(ch)
            {
                continue;
            }
            if ch == ' ' && mode.break_space == crate::line_break::BreakSpace::AfterSpaceRun {
                if preserve_spaces {
                    continue;
                }
                current.pop();
                while current.ends_with(' ') {
                    current.pop();
                }
                flush(&mut lines, &mut current);
                current_start = position + 1;
                current_w = 0.0;
                current_chars = 0;
                continue;
            }
            let opportunities = opportunities
                .get_or_insert_with(|| crate::line_break::break_opportunities(text, mode));
            let latest = |boundaries: &[usize]| {
                let k = boundaries.partition_point(|&o| o <= position);
                (k > 0 && boundaries[k - 1] > current_start).then(|| boundaries[k - 1])
            };
            let split = latest(opportunities)
                .or_else(|| {
                    (mode.kind == crate::line_break::LineBreakType::KeepAll)
                        .then(|| {
                            let normal = crate::line_break::BreakMode {
                                kind: crate::line_break::LineBreakType::Normal,
                                ..mode
                            };
                            latest(&crate::line_break::break_opportunities(text, normal))
                        })
                        .flatten()
                })
                .or_else(|| {
                    mode.break_anywhere_if_overflow
                        .then(|| latest(&crate::line_break::grapheme_boundaries(text)))
                        .flatten()
                });
            if let Some(split) = split {
                let at = split - current_start;
                let rest = &current[at..];
                let trimmed = if mode.break_space == crate::line_break::BreakSpace::AfterSpaceRun {
                    rest.trim_start_matches(' ')
                } else {
                    rest
                };
                let skipped = rest.len() - trimmed.len();
                let remainder = trimmed.to_string();
                current.truncate(at);
                if !preserve_spaces {
                    while current.ends_with(' ') {
                        current.pop();
                    }
                }
                flush(&mut lines, &mut current);
                current = remainder;
                current_start = split + skipped;
                current_w = sum_char_widths(&current, &mut char_width);
                current_chars = current.chars().count();
            }
        }
    }
    defer_unbreakable_word_to_available_band(
        &mut lines,
        &current,
        max_defer_lines,
        &mut line_width,
        &mut |run| sum_char_widths(run, &mut char_width),
    );
    if !current.is_empty() || text.ends_with('\n') {
        lines.push(current);
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    merge_orphan_punctuation_lines(&mut lines);
    lines
}

pub(crate) fn is_cjk_line_break_character(character: char) -> bool {
    matches!(
        character,
        '\u{2e80}'..='\u{2fff}'
            | '\u{3000}'..='\u{303f}'
            | '\u{3040}'..='\u{30ff}'
            | '\u{31c0}'..='\u{31ef}'
            | '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{ac00}'..='\u{d7af}'
            | '\u{f900}'..='\u{faff}'
    )
}

/// Ideographs in the bundled subset sometimes report a near-zero advance.
/// A full em matches the browser's CJK cell better than that missing width.
pub fn snapped_glyph_advance(ch: char, advance: f32, font_size: f32) -> f32 {
    if is_cjk_line_break_character(ch) && advance < font_size * 0.85 {
        font_size
    } else {
        advance
    }
}

pub fn estimated_char_width(ch: char, font_size: f32) -> f32 {
    if is_non_rendering_format_character(ch) {
        return 0.0;
    }
    let ch = font_glyph_character(ch);
    if ch == ' ' {
        font_size * 0.33
    } else if ch.is_ascii() {
        font_size * 0.55
    } else {
        font_size * 1.0
    }
}

/// Content identity plus all parsing settings, not a recyclable Font address.
/// Reading the precomputed file hash keeps the hot-path key allocation-free.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct GlyphMetricKey {
    file_hash: usize,
    collection_index: u32,
    geometry_scale: u32,
    load_substitutions: bool,
    font_size: u32,
}

impl GlyphMetricKey {
    fn new(font: &fontdue::Font, font_size: f32) -> Self {
        let settings = font.settings();
        Self {
            file_hash: font.file_hash(),
            collection_index: settings.collection_index,
            geometry_scale: settings.scale.to_bits(),
            load_substitutions: settings.load_substitutions,
            font_size: font_size.to_bits(),
        }
    }
}

thread_local! {
    static ASCII_ADVANCE: RefCell<(Option<GlyphMetricKey>, [f32; 128])> =
        const { RefCell::new((None, [0.0; 128])) };
}

pub fn char_advance(ch: char, font_size: f32, font: &fontdue::Font) -> f32 {
    ASCII_ADVANCE.with(|slot| char_advance_cached(ch, font_size, font, &mut slot.borrow_mut()))
}

type AsciiAdvanceCache = (Option<GlyphMetricKey>, [f32; 128]);

/// [`char_advance`] against an already borrowed ASCII cache.
///
/// A positive slot under the *primary* font's key was stored only after that
/// font itself was found to contain the glyph (the store uses the effective
/// font's key, and a fallback font never shares the primary key unless it has
/// the same content and settings, hence the same coverage). So an ASCII hit
/// here returns exactly what the full path below would compute, without the
/// coverage lookups or fallback resolution.
#[inline]
fn char_advance_cached(
    ch: char,
    font_size: f32,
    font: &fontdue::Font,
    cache: &mut AsciiAdvanceCache,
) -> f32 {
    if is_non_rendering_format_character(ch) {
        return 0.0;
    }
    let glyph = font_glyph_character(ch);
    let mut primary_key = None;
    if (glyph as u32) < 128 {
        let key = GlyphMetricKey::new(font, font_size);
        if cache.0 == Some(key) {
            let advance = cache.1[glyph as usize];
            if advance > 0.0 {
                return advance;
            }
        }
        primary_key = Some(key);
    }
    let fallback = if font.chars().contains_key(&glyph) {
        None
    } else {
        crate::font_face::parsed_fallback(glyph)
    };
    let font = fallback.as_deref().unwrap_or(font);
    if !font.chars().contains_key(&glyph) {
        return estimated_char_width(glyph, font_size);
    }
    let ascii = (glyph as u32) < 128;
    let key = if fallback.is_none() {
        primary_key.unwrap_or_else(|| GlyphMetricKey::new(font, font_size))
    } else {
        GlyphMetricKey::new(font, font_size)
    };
    if ascii && fallback.is_some() && cache.0 == Some(key) {
        let advance = cache.1[glyph as usize];
        if advance > 0.0 {
            return advance;
        }
    }
    let advance = font.metrics(glyph, font_size).advance_width;
    let advance = if advance > 0.0 {
        advance
    } else {
        estimated_char_width(glyph, font_size)
    };
    let advance = snapped_glyph_advance(glyph, advance, font_size);
    if ascii && advance > 0.0 {
        if cache.0 != Some(key) {
            *cache = (Some(key), [0.0; 128]);
        }
        cache.1[glyph as usize] = advance;
    }
    advance
}

pub(crate) fn font_glyph_character(character: char) -> char {
    if matches!(character, '\u{00a0}' | PARAGRAPH_SEPARATOR) {
        ' '
    } else {
        character
    }
}

pub(crate) fn font_render_text(
    text: &str,
    direction: w3cos_std::style::TextDirection,
) -> Cow<'_, str> {
    font_render_text_with_boundaries(text, direction).0
}

fn font_render_text_with_boundaries(
    text: &str,
    direction: w3cos_std::style::TextDirection,
) -> (Cow<'_, str>, Vec<usize>) {
    if text.is_ascii() && direction == w3cos_std::style::TextDirection::Ltr {
        return (Cow::Borrowed(text), Vec::new());
    }

    let paragraph_level = match direction {
        w3cos_std::style::TextDirection::Ltr => unicode_bidi::Level::ltr(),
        w3cos_std::style::TextDirection::Rtl => unicode_bidi::Level::rtl(),
    };
    let bidi = unicode_bidi::BidiInfo::new(text, Some(paragraph_level));
    let logical = text.chars().collect::<Vec<_>>();
    if bidi.paragraphs.is_empty() {
        return (Cow::Borrowed(text), Vec::new());
    }
    let mut rendered = String::new();
    let mut boundaries = Vec::new();
    let mut previous_rtl = None;
    for paragraph in &bidi.paragraphs {
        // An authored PS changes bidi paragraph resolution, not CSS line
        // breaking. Resolve every paragraph before normalizing its glyph;
        // reordering all levels together would join independent paragraphs.
        let start = text[..paragraph.range.start].chars().count();
        let end = start + text[paragraph.range.clone()].chars().count();
        let all_levels = bidi.reordered_levels_per_char(paragraph, paragraph.range.clone());
        let levels = &all_levels[start..end];
        // CSS retains an authored PS on this visual line. Independent bidi
        // resolution alone does not start a paint box: only a direction
        // transition requires a new shaping segment/quantized origin.
        for local_index in unicode_bidi::BidiInfo::reorder_visual(levels) {
            let index = start + local_index;
            let character = logical[index];
            if is_non_rendering_format_character(character) {
                continue;
            }
            let rtl = levels[local_index].is_rtl();
            if previous_rtl.is_some_and(|previous| previous != rtl) {
                boundaries.push(rendered.len());
            }
            previous_rtl = Some(rtl);
            let character = if rtl {
                unicode_bidi_mirroring::get_mirrored(character).unwrap_or(character)
            } else {
                character
            };
            rendered.push(font_glyph_character(character));
        }
    }
    if rendered == text {
        (Cow::Borrowed(text), boundaries)
    } else {
        (Cow::Owned(rendered), boundaries)
    }
}

pub(crate) fn font_render_text_for_style<'a>(
    text: &'a str,
    style: &w3cos_std::style::Style,
) -> Cow<'a, str> {
    font_render_text_for_style_with_boundaries(text, style).0
}

/// Resolve segment starts before removing bidi controls. Re-parsing the
/// visual string would lose those controls' effect on neutral characters.
pub(crate) fn font_render_text_for_style_with_boundaries<'a>(
    text: &'a str,
    style: &w3cos_std::style::Style,
) -> (Cow<'a, str>, Vec<usize>) {
    let language = style
        .custom_properties()
        .as_ref()
        .and_then(|properties| properties.get("--w3cos-internal-text-language"));
    let continues_word = style
        .custom_properties()
        .as_ref()
        .is_some_and(|properties| {
            properties
                .get("--w3cos-internal-text-transform-continues-word")
                .is_some_and(|value| value == "1")
        });
    let transformed =
        w3cos_std::style::transformed_text(text, style.text_transform(), language, continues_word);
    if style
        .custom_properties()
        .as_ref()
        .is_some_and(|properties| {
            properties
                .get("--w3cos-internal-bidi-visual-order")
                .is_some_and(|value| value == "1")
        })
    {
        if transformed
            .chars()
            .any(|character| font_glyph_character(character) != character)
        {
            return (
                Cow::Owned(transformed.chars().map(font_glyph_character).collect()),
                Vec::new(),
            );
        }
        return (transformed, Vec::new());
    }
    match transformed {
        Cow::Borrowed(text) => font_render_text_with_boundaries(text, style.direction()),
        Cow::Owned(text) => {
            let (rendered, boundaries) = font_render_text_with_boundaries(&text, style.direction());
            (Cow::Owned(rendered.into_owned()), boundaries)
        }
    }
}

pub(crate) fn is_non_rendering_format_character(character: char) -> bool {
    matches!(
        character,
        '\u{feff}' // Zero-width no-break space is retained in CSS text, but has no glyph.
            | '\u{200b}' // Zero-width space remains available to line breaking, not font shaping.
            | '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'
            | '\u{202b}'
            | '\u{202c}'
            | '\u{202d}'
            | '\u{202e}'
            | '\u{2066}'
            | '\u{2067}'
            | '\u{2068}'
            | '\u{2069}'
    )
}

pub fn measure_text_width_estimate(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|ch| estimated_char_width(ch, font_size))
        .sum()
}

/// Greedy wrap for layout (no font required).
pub fn wrap_text_estimate(
    text: &str,
    max_width: f32,
    font_size: f32,
    line_height: f32,
    white_space: WhiteSpace,
) -> (Vec<String>, f32) {
    let line_h = font_size * line_height;
    let lines = if css_break_wrap_enabled() {
        wrap_text_with_summed_char_width(
            text,
            max_width,
            white_space,
            crate::line_break::BreakMode::default(),
            |ch| estimated_char_width(ch, font_size),
        )
    } else {
        wrap_text_with_char_width(text, max_width, white_space, |ch| {
            estimated_char_width(ch, font_size)
        })
    };
    let height = lines.len() as f32 * line_h;
    (lines, height)
}

pub fn wrapped_block_height_estimate(content: &str, width: f32, style: &Style) -> f32 {
    let inner_w = (width - style.padding_lengths().left - style.padding_lengths().right).max(1.0);
    let (lines, _) = wrap_text_estimate(
        content,
        inner_w,
        style.font_size,
        style.line_height,
        style.white_space(),
    );
    let h = used_text_line_count(content, style, &lines) as f32
        * crate::layout::inline_style_line_height(&style);
    h + style.padding_lengths().top + style.padding_lengths().bottom
}

pub fn text_intrinsic_size_estimate(content: &str, style: &Style, wrap_width: f32) -> (f32, f32) {
    let inner_w =
        (wrap_width - style.padding_lengths().left - style.padding_lengths().right).max(1.0);
    let (lines, _) = wrap_text_estimate(
        content,
        inner_w,
        style.font_size,
        style.line_height,
        style.white_space(),
    );
    let h = used_text_line_count(content, style, &lines) as f32
        * crate::layout::inline_style_line_height(&style);
    let width_lines = wrap_text_with_char_width(content, inner_w, style.white_space(), |ch| {
        estimated_char_width(ch, style.font_size)
    });
    let max_line_w = width_lines
        .iter()
        .map(|line| measure_text_width_estimate(line, style.font_size))
        .fold(0.0f32, f32::max);
    (
        max_line_w + style.padding_lengths().left + style.padding_lengths().right,
        h + style.padding_lengths().top + style.padding_lengths().bottom,
    )
}

/// Font-accurate intrinsic size — must match paint-time metrics for layout/paint parity.
pub fn text_intrinsic_size_font(
    content: &str,
    style: &Style,
    wrap_width: f32,
    font: &fontdue::Font,
) -> (f32, f32) {
    if let Some(measured) = fast_text_intrinsic_size(content, style, wrap_width, font) {
        return measured;
    }
    text_intrinsic_size_font_slow(content, style, wrap_width, font)
}

fn text_intrinsic_size_font_slow(
    content: &str,
    style: &Style,
    wrap_width: f32,
    font: &fontdue::Font,
) -> (f32, f32) {
    let inner_w =
        (wrap_width - style.padding_lengths().left - style.padding_lengths().right).max(1.0);
    let lines = wrap_text_font_in(
        content,
        inner_w,
        style.font_size,
        font,
        style.white_space(),
        crate::line_break::BreakMode::of(style),
    );
    let line_h = crate::layout::inline_style_line_height(&style);
    let used_line_count = used_text_line_count(content, style, &lines);
    let h = if used_line_count == 1 && style.line_height_computed_px().is_none() {
        single_line_content_height(&lines[0], style.font_size, style.line_height, font)
    } else {
        used_line_count as f32 * line_h
    };
    // Intrinsic width stays on the historical character wrap. Word wrap can
    // drop a collapsible space at the soft break and shrink the paint box,
    // which moves scroll-paint pixels. Height still uses the word-wrapped
    // line count so layout matches paint and Chrome.
    let width_lines = wrap_text_with_char_width(content, inner_w, style.white_space(), |ch| {
        char_advance(ch, style.font_size, font)
    });
    let max_line_w = width_lines
        .iter()
        .map(|line| measure_text_width_font(line, style.font_size, font))
        .fold(0.0f32, f32::max);
    let mut width = max_line_w + style.padding_lengths().left + style.padding_lengths().right;
    if let w3cos_std::style::Dimension::Px(min_width) = style.min_width() {
        width = width.max(min_width);
    }
    (
        width,
        h + style.padding_lengths().top + style.padding_lengths().bottom,
    )
}

pub fn wrapped_block_height_font(
    content: &str,
    width: f32,
    style: &Style,
    font: &fontdue::Font,
) -> f32 {
    if let Some(height) = fast_wrapped_block_height(content, width, style, font) {
        return height;
    }
    wrapped_block_height_font_slow(content, width, style, font)
}

fn wrapped_block_height_font_slow(
    content: &str,
    width: f32,
    style: &Style,
    font: &fontdue::Font,
) -> f32 {
    let inner_w = (width - style.padding_lengths().left - style.padding_lengths().right).max(1.0);
    let lines = wrap_text_font_in(
        content,
        inner_w,
        style.font_size,
        font,
        style.white_space(),
        crate::line_break::BreakMode::of(style),
    );
    let line_h = crate::layout::inline_style_line_height(&style);
    let used_line_count = used_text_line_count(content, style, &lines);
    let block_h = if used_line_count == 1 && style.line_height_computed_px().is_none() {
        single_line_content_height(&lines[0], style.font_size, style.line_height, font)
    } else {
        // An authored length (`line-height: 20px`) is the line box. Ink may
        // overflow it; it does not grow offsetHeight the way a unitless or
        // `normal` line-height does.
        used_line_count as f32 * line_h
    };
    block_h + style.padding_lengths().top + style.padding_lengths().bottom
}

/// Top/bottom extents relative to baseline at y = 0 (same coords as [`draw_text_line`]).
pub fn single_line_vertical_metrics(
    text: &str,
    font_size: f32,
    font: &fontdue::Font,
) -> (f32, f32) {
    let mut top = f32::MAX;
    let mut bottom = f32::MIN;
    // The font and size are fixed for the whole string, so borrow the ASCII
    // vertical cache once and resolve its font key once per string.
    ASCII_VERTICAL.with(|cell| {
        let mut slot = cell.borrow_mut();
        let mut checked = false;
        // Resolves the cache key on the first ASCII glyph only, so strings
        // without ASCII glyphs never touch the font key.
        macro_rules! ensure_key {
            () => {
                if !checked {
                    checked = true;
                    let key = GlyphMetricKey::new(font, font_size);
                    if slot.0 != Some(key) {
                        slot.0 = Some(key);
                        slot.1 = [(0, 0.0, 0.0); 128];
                    }
                }
            };
        }
        let bytes = text.as_bytes();
        if bytes.iter().all(u8::is_ascii) {
            // ASCII has no non-rendering format characters and no
            // `font_glyph_character` remapping, so bytes index the cache directly.
            for &byte in bytes {
                ensure_key!();
                let entry = slot.1[byte as usize];
                let extent = match entry.0 {
                    1 => continue,
                    2 => (entry.1, entry.2),
                    _ => {
                        let Some(extent) =
                            uncached_glyph_vertical_extent(byte as char, font_size, font)
                        else {
                            slot.1[byte as usize] = (1, 0.0, 0.0);
                            continue;
                        };
                        slot.1[byte as usize] = (2, extent.0, extent.1);
                        extent
                    }
                };
                top = top.min(extent.0);
                bottom = bottom.max(extent.1);
            }
        } else {
            for character in text.chars() {
                if is_non_rendering_format_character(character) {
                    continue;
                }
                let ch = font_glyph_character(character);
                let extent = if (ch as u32) < 128 {
                    ensure_key!();
                    let entry = slot.1[ch as usize];
                    match entry.0 {
                        1 => continue,
                        2 => Some((entry.1, entry.2)),
                        _ => {
                            let extent = uncached_glyph_vertical_extent(ch, font_size, font);
                            slot.1[ch as usize] = match extent {
                                None => (1, 0.0, 0.0),
                                Some((top, bottom)) => (2, top, bottom),
                            };
                            extent
                        }
                    }
                } else {
                    uncached_glyph_vertical_extent(ch, font_size, font)
                };
                if let Some((char_top, char_bottom)) = extent {
                    top = top.min(char_top);
                    bottom = bottom.max(char_bottom);
                }
            }
        }
    });
    if top == f32::MAX {
        (-font_size, font_size * 0.2)
    } else {
        (top, bottom)
    }
}

type AsciiVerticalCache = (Option<GlyphMetricKey>, [(u8, f32, f32); 128]);

thread_local! {
    /// Per-ASCII vertical extents for one font metric key. `tag` 0 is empty,
    /// 1 is a zero-ink glyph that does not contribute, 2 is a real extent.
    static ASCII_VERTICAL: RefCell<AsciiVerticalCache> =
        const { RefCell::new((None, [(0, 0.0, 0.0); 128])) };
}

#[cfg(test)]
fn glyph_vertical_extent(
    character: char,
    font_size: f32,
    font: &fontdue::Font,
) -> Option<(f32, f32)> {
    if is_non_rendering_format_character(character) {
        return None;
    }
    let ch = font_glyph_character(character);
    if (ch as u32) < 128 {
        let key = GlyphMetricKey::new(font, font_size);
        return ASCII_VERTICAL.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.0 != Some(key) {
                slot.0 = Some(key);
                slot.1 = [(0, 0.0, 0.0); 128];
            }
            let entry = slot.1[ch as usize];
            match entry.0 {
                1 => None,
                2 => Some((entry.1, entry.2)),
                _ => {
                    let extent = uncached_glyph_vertical_extent(ch, font_size, font);
                    slot.1[ch as usize] = match extent {
                        None => (1, 0.0, 0.0),
                        Some((top, bottom)) => (2, top, bottom),
                    };
                    extent
                }
            }
        });
    }
    uncached_glyph_vertical_extent(ch, font_size, font)
}

fn uncached_glyph_vertical_extent(
    ch: char,
    font_size: f32,
    font: &fontdue::Font,
) -> Option<(f32, f32)> {
    if !font.chars().contains_key(&ch) {
        return Some((-font_size * 0.88, font_size * 0.12));
    }
    let metrics = font.metrics(ch, font_size);
    if metrics.width == 0 && metrics.height == 0 {
        return None;
    }
    Some((
        -(metrics.height as f32) - metrics.ymin as f32,
        -metrics.ymin as f32,
    ))
}

/// CSS white-space collapse leaves this string unchanged, so a single-line
/// measure can skip the allocating wrap. Anything else (controls, non-ASCII,
/// leading/trailing/doubled spaces) stays on the slow path.
fn css_collapse_is_identity(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.iter().any(|byte| !byte.is_ascii() || *byte < b' ') {
        return false;
    }
    if bytes.first() == Some(&b' ') || bytes.last() == Some(&b' ') {
        return false;
    }
    let mut previous_space = false;
    for &byte in bytes {
        let space = byte == b' ';
        if space && previous_space {
            return false;
        }
        previous_space = space;
    }
    true
}

/// Intrinsic size of one unwrapped line, or `None` when wrapping or whitespace
/// collapse might disagree with [`text_intrinsic_size_font_slow`].
pub(crate) fn fast_text_intrinsic_size(
    content: &str,
    style: &Style,
    wrap_width: f32,
    font: &fontdue::Font,
) -> Option<(f32, f32)> {
    let (advance, content_height) = fast_single_line(content, style, wrap_width, font)?;
    let padding = style.padding_lengths();
    let mut width = advance + padding.left + padding.right;
    if let w3cos_std::style::Dimension::Px(min_width) = style.min_width() {
        width = width.max(min_width);
    }
    Some((width, content_height + padding.top + padding.bottom))
}

/// Block height of one unwrapped line, or `None` when [`wrapped_block_height_font_slow`]
/// might break the line or collapse whitespace.
pub(crate) fn fast_wrapped_block_height(
    content: &str,
    width: f32,
    style: &Style,
    font: &fontdue::Font,
) -> Option<f32> {
    let (_, content_height) = fast_single_line(content, style, width, font)?;
    let padding = style.padding_lengths();
    Some(content_height + padding.top + padding.bottom)
}

fn fast_single_line(
    content: &str,
    style: &Style,
    wrap_width: f32,
    font: &fontdue::Font,
) -> Option<(f32, f32)> {
    if !matches!(style.white_space(), WhiteSpace::Normal | WhiteSpace::NoWrap) {
        return None;
    }
    if !css_collapse_is_identity(content) {
        return None;
    }
    let padding = style.padding_lengths();
    let raw_inner = wrap_width - padding.left - padding.right;
    let advance = measure_text_width_font(content, style.font_size, font);
    if style.white_space() == WhiteSpace::Normal {
        // `wrap_greedy` treats a max width of 1px as the narrow-constraint
        // path, and a run wraps only when the next glyph would exceed it.
        if raw_inner <= 1.0 || advance > raw_inner {
            return None;
        }
    }
    let content_height = if style.line_height_computed_px().is_none() {
        single_line_content_height(content, style.font_size, style.line_height, font)
    } else {
        crate::layout::inline_style_line_height(style)
    };
    Some((advance, content_height))
}

/// `y` argument for [`draw_text_line`] so glyphs are vertically centered in `box_height`.
pub fn y_for_draw_text_line_centered(
    text: &str,
    font_size: f32,
    font: &fontdue::Font,
    box_top: f32,
    box_height: f32,
) -> f32 {
    let (top, bottom) = single_line_vertical_metrics(text, font_size, font);
    let text_h = (bottom - top).max(1.0);
    let baseline = box_top + (box_height - text_h) * 0.5 - top;
    baseline - font_size
}

pub fn single_line_content_height(
    text: &str,
    font_size: f32,
    line_height: f32,
    font: &fontdue::Font,
) -> f32 {
    let (top, bottom) = single_line_vertical_metrics(text, font_size, font);
    let visual = bottom - top;
    visual.max(font_size * line_height)
}

/// Split a field value into the committed prefix and the IME composition suffix.
pub fn split_preedit_suffix<'a>(display: &'a str, suffix: &str) -> Option<(&'a str, &'a str)> {
    if suffix.is_empty() || !display.ends_with(suffix) {
        return None;
    }
    let split_at = display.len() - suffix.len();
    if !display.is_char_boundary(split_at) {
        return None;
    }
    Some(display.split_at(split_at))
}

pub fn measure_text_width_font(text: &str, font_size: f32, font: &fontdue::Font) -> f32 {
    // Borrow the ASCII advance cache once per string instead of once per char.
    ASCII_ADVANCE.with(|slot| {
        let mut cache = slot.borrow_mut();
        let bytes = text.as_bytes();
        if bytes.iter().all(u8::is_ascii) {
            // ASCII has no non-rendering format characters and no
            // `font_glyph_character` remapping. The font and size are fixed
            // for the string, so resolve the cache key once.
            let key = GlyphMetricKey::new(font, font_size);
            if cache.0 == Some(key) {
                let mut sum = 0.0f32;
                let mut complete = true;
                for &byte in bytes {
                    let advance = cache.1[byte as usize];
                    if advance > 0.0 {
                        sum += advance;
                    } else {
                        complete = false;
                        break;
                    }
                }
                if complete {
                    return sum;
                }
            }
        }
        text.chars()
            .map(|ch| char_advance_cached(ch, font_size, font, &mut cache))
            .sum()
    })
}

/// Pixel origin for a glyph — shared by ink measurement and CPU paint.
pub fn glyph_pixel_origin(cursor_x: f32, cursor_y: f32, metrics: &fontdue::Metrics) -> (i32, i32) {
    let gx = cursor_x.round() as i32;
    let gy = (cursor_y - metrics.height as f32 - metrics.ymin as f32).round() as i32;
    (gx, gy)
}

/// Visual ink bounds when drawn with [`draw_text_line`] at `(origin_x, origin_y)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InkBounds {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl InkBounds {
    pub fn empty() -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            width: 0.0,
            height: 0.0,
        }
    }
}

/// Same placement rules as [`crate::render_cpu::draw_text_line`].
pub fn measure_text_ink_bounds(
    text: &str,
    font_size: f32,
    font: &fontdue::Font,
    origin_x: f32,
    origin_y: f32,
) -> InkBounds {
    let mut cursor_x = origin_x;
    let cursor_y = origin_y + font_size;
    let mut left = f32::MAX;
    let mut top = f32::MAX;
    let mut right = f32::MIN;
    let mut bottom = f32::MIN;
    let mut saw_ink = false;

    for character in text.chars() {
        if is_non_rendering_format_character(character) {
            continue;
        }
        let ch = font_glyph_character(character);
        if !font.chars().contains_key(&ch) {
            let advance = estimated_char_width(ch, font_size);
            saw_ink = true;
            left = left.min(cursor_x);
            top = top.min(origin_y);
            right = right.max(cursor_x + advance);
            bottom = bottom.max(origin_y + font_size);
            cursor_x += advance;
            continue;
        }
        let metrics = font.metrics(ch, font_size);
        let advance = if metrics.advance_width > 0.0 {
            metrics.advance_width
        } else {
            estimated_char_width(ch, font_size)
        };
        if metrics.width == 0 || metrics.height == 0 {
            cursor_x += advance;
            continue;
        }

        saw_ink = true;
        let (gx, gy) = glyph_pixel_origin(cursor_x, cursor_y, &metrics);
        let gx = gx as f32;
        let gy = gy as f32;
        left = left.min(gx);
        top = top.min(gy);
        right = right.max(gx + metrics.width as f32);
        bottom = bottom.max(gy + metrics.height as f32);
        cursor_x += advance;
    }

    if !saw_ink {
        return InkBounds::empty();
    }

    InkBounds {
        left,
        top,
        width: (right - left).max(0.0),
        height: (bottom - top).max(0.0),
    }
}

pub fn wrap_text_font(
    text: &str,
    max_width: f32,
    font_size: f32,
    font: &fontdue::Font,
    white_space: WhiteSpace,
) -> Vec<String> {
    wrap_text_font_in(
        text,
        max_width,
        font_size,
        font,
        white_space,
        crate::line_break::BreakMode::default(),
    )
}

fn wrap_text_font_in(
    text: &str,
    max_width: f32,
    font_size: f32,
    font: &fontdue::Font,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
) -> Vec<String> {
    if css_break_wrap_enabled() {
        wrap_text_with_summed_char_width(text, max_width, white_space, mode, |ch| {
            char_advance(ch, font_size, font)
        })
    } else {
        wrap_text_with_char_width(text, max_width, white_space, |ch| {
            char_advance(ch, font_size, font)
        })
    }
}

/// Default LayoutNG uses CSS break opportunities. The legacy escape hatch
/// keeps the historical character wrap so layout, paint, and the scroll
/// checksum stay aligned with that engine.
fn css_break_wrap_enabled() -> bool {
    crate::layout_ng::mode() != crate::layout_ng::Mode::Off
}

/// CSS wrapping from per-character advances. Soft breaks follow the run's
/// `BreakMode`, so Latin words stay intact under `white-space: normal`
/// unless `overflow-wrap` / `word-break` / `line-break` allow another cut.
pub(crate) fn wrap_text_with_summed_char_width(
    text: &str,
    max_width: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    char_width: impl FnMut(char) -> f32,
) -> Vec<String> {
    let text = prepare_text_for_white_space(text, white_space);
    if white_space == WhiteSpace::NoWrap {
        return text.split(FORCED_LINE_BREAK).map(str::to_string).collect();
    }
    if white_space == WhiteSpace::Pre {
        return text
            .split(['\n', FORCED_LINE_BREAK])
            .map(str::to_string)
            .collect();
    }
    wrap_greedy_css_with_char_width(
        &text,
        1,
        white_space == WhiteSpace::PreWrap,
        mode,
        |_| max_width,
        char_width,
    )
}

fn wrap_text_with_summed_char_width_and_first_line(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    char_width: impl FnMut(char) -> f32,
) -> Vec<String> {
    let text = prepare_text_for_white_space(text, white_space);
    if matches!(white_space, WhiteSpace::NoWrap | WhiteSpace::Pre) {
        return text
            .split(['\n', FORCED_LINE_BREAK])
            .map(str::to_string)
            .collect();
    }
    let first_line_width = first_line_width.max(1.0);
    wrap_greedy_css_with_char_width(
        &text,
        1,
        white_space == WhiteSpace::PreWrap,
        mode,
        |index| {
            if index == 0 {
                first_line_width
            } else {
                max_width
            }
        },
        char_width,
    )
}

pub fn wrap_text_with_char_width(
    text: &str,
    max_width: f32,
    white_space: WhiteSpace,
    mut char_width: impl FnMut(char) -> f32,
) -> Vec<String> {
    let text = prepare_text_for_white_space(text, white_space);
    if white_space == WhiteSpace::NoWrap {
        return text.split(FORCED_LINE_BREAK).map(str::to_string).collect();
    }
    if white_space == WhiteSpace::Pre {
        return text
            .split(['\n', FORCED_LINE_BREAK])
            .map(str::to_string)
            .collect();
    }
    if white_space == WhiteSpace::PreWrap && max_width <= 1.0 {
        return wrap_greedy_with_line_width(
            &text,
            1,
            true,
            crate::line_break::BreakMode::default(),
            |_| max_width,
            |run| run.chars().map(&mut char_width).sum(),
        );
    }
    wrap_greedy(
        &text,
        max_width,
        max_width,
        collapses_wrap_space(white_space),
        char_width,
    )
}

pub fn wrap_text_with_char_width_and_first_line(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    white_space: WhiteSpace,
    mut char_width: impl FnMut(char) -> f32,
) -> Vec<String> {
    let text = prepare_text_for_white_space(text, white_space);
    if matches!(white_space, WhiteSpace::NoWrap | WhiteSpace::Pre) {
        return text
            .split(['\n', FORCED_LINE_BREAK])
            .map(str::to_string)
            .collect();
    }
    if white_space == WhiteSpace::PreWrap && max_width <= 1.0 {
        return wrap_greedy_with_line_width(
            &text,
            1,
            true,
            crate::line_break::BreakMode::default(),
            |index| {
                if index == 0 {
                    first_line_width
                } else {
                    max_width
                }
            },
            |run| run.chars().map(&mut char_width).sum(),
        );
    }
    wrap_greedy(
        &text,
        max_width,
        first_line_width.max(1.0),
        collapses_wrap_space(white_space),
        char_width,
    )
}

pub fn wrap_text_with_run_width(
    text: &str,
    max_width: f32,
    white_space: WhiteSpace,
    run_width: impl FnMut(&str) -> f32,
) -> Vec<String> {
    wrap_text_with_run_width_in(
        text,
        max_width,
        white_space,
        crate::line_break::BreakMode::default(),
        run_width,
    )
}

pub(crate) fn wrap_text_with_run_width_in(
    text: &str,
    max_width: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    run_width: impl FnMut(&str) -> f32,
) -> Vec<String> {
    let text = prepare_text_for_white_space(text, white_space);
    if white_space == WhiteSpace::NoWrap {
        return text.split(FORCED_LINE_BREAK).map(str::to_string).collect();
    }
    if white_space == WhiteSpace::Pre {
        return text
            .split(['\n', FORCED_LINE_BREAK])
            .map(str::to_string)
            .collect();
    }
    wrap_greedy_with_run_width(
        &text,
        max_width,
        max_width,
        white_space == WhiteSpace::PreWrap,
        mode,
        run_width,
    )
}

pub fn wrap_text_with_run_width_and_first_line(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    white_space: WhiteSpace,
    run_width: impl FnMut(&str) -> f32,
) -> Vec<String> {
    wrap_text_with_run_width_and_first_line_in(
        text,
        max_width,
        first_line_width,
        white_space,
        crate::line_break::BreakMode::default(),
        run_width,
    )
}

pub(crate) fn wrap_text_with_run_width_and_first_line_in(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    run_width: impl FnMut(&str) -> f32,
) -> Vec<String> {
    wrap_text_with_run_width_and_first_line_in_estimated(
        text,
        max_width,
        first_line_width,
        white_space,
        mode,
        run_width,
        None,
    )
}

/// `wrap_text_with_run_width_and_first_line_in` that reads candidate line
/// widths from the paragraph's single shaping (`estimate`) and measures a
/// line on its own only near the available edge.
pub(crate) fn wrap_text_with_run_width_and_first_line_in_estimated(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    run_width: impl FnMut(&str) -> f32,
    estimate: Option<&mut dyn FnMut(&str) -> Option<ParagraphWidths>>,
) -> Vec<String> {
    let text = prepare_text_for_white_space(text, white_space);
    if matches!(white_space, WhiteSpace::NoWrap | WhiteSpace::Pre) {
        return text
            .split(['\n', FORCED_LINE_BREAK])
            .map(str::to_string)
            .collect();
    }
    let first_line_width = first_line_width.max(1.0);
    wrap_greedy_with_line_width_estimated(
        &text,
        1,
        white_space == WhiteSpace::PreWrap,
        mode,
        |index| {
            if index == 0 {
                first_line_width
            } else {
                max_width
            }
        },
        run_width,
        estimate,
    )
}

/// Wrap against resolved per-line exclusion bands. Missing bands use the full
/// containing width; forced breaks consume a band just like automatic wraps.
/// Band geometry must be resolved by layout, not inferred from text contents.
pub fn wrap_text_with_run_width_and_line_widths(
    text: &str,
    max_width: f32,
    line_widths: &[f32],
    white_space: WhiteSpace,
    run_width: impl FnMut(&str) -> f32,
) -> Vec<String> {
    wrap_text_with_run_width_and_line_widths_in(
        text,
        max_width,
        line_widths,
        white_space,
        crate::line_break::BreakMode::default(),
        run_width,
    )
}

pub(crate) fn wrap_text_with_run_width_and_line_widths_in(
    text: &str,
    max_width: f32,
    line_widths: &[f32],
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    run_width: impl FnMut(&str) -> f32,
) -> Vec<String> {
    let text = prepare_text_for_white_space(text, white_space);
    if matches!(white_space, WhiteSpace::NoWrap | WhiteSpace::Pre) {
        return text
            .split(['\n', FORCED_LINE_BREAK])
            .map(str::to_string)
            .collect();
    }
    wrap_greedy_with_line_width(
        &text,
        line_widths.len().max(1),
        white_space == WhiteSpace::PreWrap,
        mode,
        |index| line_widths.get(index).copied().unwrap_or(max_width),
        run_width,
    )
}

pub fn retained_text_paint_layout(
    text: &str,
    max_width: f32,
    font_size: f32,
    font: &fontdue::Font,
    white_space: WhiteSpace,
) -> Rc<TextPaintLayout> {
    let mut font_hasher = DefaultHasher::new();
    font.hash(&mut font_hasher);
    retained_text_paint_layout_with(
        text,
        max_width,
        font_size,
        white_space,
        font_hasher.finish(),
        |character| char_advance(character, font_size, font),
        |line| measure_text_ink_bounds(line, font_size, font, 0.0, 0.0),
    )
}

pub fn retained_text_paint_layout_with(
    text: &str,
    max_width: f32,
    font_size: f32,
    white_space: WhiteSpace,
    font_identity: u64,
    char_width: impl FnMut(char) -> f32,
    measure_ink: impl FnMut(&str) -> InkBounds,
) -> Rc<TextPaintLayout> {
    retained_text_paint_layout_with_in(
        text,
        max_width,
        font_size,
        white_space,
        crate::line_break::BreakMode::default(),
        font_identity,
        char_width,
        measure_ink,
    )
}

pub(crate) fn retained_text_paint_layout_with_in(
    text: &str,
    max_width: f32,
    font_size: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    font_identity: u64,
    char_width: impl FnMut(char) -> f32,
    mut measure_ink: impl FnMut(&str) -> InkBounds,
) -> Rc<TextPaintLayout> {
    cached_text_paint_layout(
        text,
        max_width,
        &[max_width],
        font_size,
        white_space,
        mode,
        font_identity,
        || {
            // Default LayoutNG paint uses the same CSS breaks as layout.
            // `W3COS_LAYOUT_NG=0` keeps the historical character wrap so the
            // legacy scroll-paint checksum does not move.
            let lines = if css_break_wrap_enabled() {
                wrap_text_with_summed_char_width(text, max_width, white_space, mode, char_width)
            } else {
                wrap_text_with_char_width(text, max_width, white_space, char_width)
            };
            let ink_bounds = lines.iter().map(|line| measure_ink(line)).collect();
            TextPaintLayout { lines, ink_bounds }
        },
    )
}

pub fn retained_text_paint_layout_with_first_line(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    font_size: f32,
    white_space: WhiteSpace,
    font_identity: u64,
    char_width: impl FnMut(char) -> f32,
    measure_ink: impl FnMut(&str) -> InkBounds,
) -> Rc<TextPaintLayout> {
    retained_text_paint_layout_with_first_line_in(
        text,
        max_width,
        first_line_width,
        font_size,
        white_space,
        crate::line_break::BreakMode::default(),
        font_identity,
        char_width,
        measure_ink,
    )
}

pub(crate) fn retained_text_paint_layout_with_first_line_in(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    font_size: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    font_identity: u64,
    char_width: impl FnMut(char) -> f32,
    mut measure_ink: impl FnMut(&str) -> InkBounds,
) -> Rc<TextPaintLayout> {
    cached_text_paint_layout(
        text,
        max_width,
        &[first_line_width],
        font_size,
        white_space,
        mode,
        font_identity,
        || {
            let lines = if css_break_wrap_enabled() {
                wrap_text_with_summed_char_width_and_first_line(
                    text,
                    max_width,
                    first_line_width,
                    white_space,
                    mode,
                    char_width,
                )
            } else {
                wrap_text_with_char_width_and_first_line(
                    text,
                    max_width,
                    first_line_width,
                    white_space,
                    char_width,
                )
            };
            let ink_bounds = lines.iter().map(|line| measure_ink(line)).collect();
            TextPaintLayout { lines, ink_bounds }
        },
    )
}

pub fn retained_text_paint_layout_with_run_width(
    text: &str,
    max_width: f32,
    font_size: f32,
    white_space: WhiteSpace,
    font_identity: u64,
    run_width: impl FnMut(&str) -> f32,
    mut measure_ink: impl FnMut(&str) -> InkBounds,
) -> Rc<TextPaintLayout> {
    cached_text_paint_layout(
        text,
        max_width,
        &[max_width],
        font_size,
        white_space,
        crate::line_break::BreakMode::default(),
        font_identity,
        || {
            let lines = wrap_text_with_run_width(text, max_width, white_space, run_width);
            let ink_bounds = lines.iter().map(|line| measure_ink(line)).collect();
            TextPaintLayout { lines, ink_bounds }
        },
    )
}

pub fn retained_text_paint_layout_with_run_width_and_first_line(
    text: &str,
    max_width: f32,
    first_line_width: f32,
    font_size: f32,
    white_space: WhiteSpace,
    font_identity: u64,
    run_width: impl FnMut(&str) -> f32,
    measure_ink: impl FnMut(&str) -> InkBounds,
) -> Rc<TextPaintLayout> {
    retained_text_paint_layout_with_run_width_and_line_widths(
        text,
        max_width,
        &[first_line_width],
        font_size,
        white_space,
        font_identity,
        run_width,
        measure_ink,
    )
}

/// Retain shaped lines using every resolved exclusion-band width in the key.
/// Origins belong to paint geometry and do not affect the shaped-line cache.
pub fn retained_text_paint_layout_with_run_width_and_line_widths(
    text: &str,
    max_width: f32,
    line_widths: &[f32],
    font_size: f32,
    white_space: WhiteSpace,
    font_identity: u64,
    run_width: impl FnMut(&str) -> f32,
    measure_ink: impl FnMut(&str) -> InkBounds,
) -> Rc<TextPaintLayout> {
    retained_text_paint_layout_with_run_width_and_line_widths_in(
        text,
        max_width,
        line_widths,
        font_size,
        white_space,
        crate::line_break::BreakMode::default(),
        font_identity,
        run_width,
        measure_ink,
        None,
    )
}

pub(crate) fn retained_text_paint_layout_with_run_width_and_line_widths_in(
    text: &str,
    max_width: f32,
    line_widths: &[f32],
    font_size: f32,
    white_space: WhiteSpace,
    mode: crate::line_break::BreakMode,
    font_identity: u64,
    run_width: impl FnMut(&str) -> f32,
    mut measure_ink: impl FnMut(&str) -> InkBounds,
    estimate: Option<&mut dyn FnMut(&str) -> Option<ParagraphWidths>>,
) -> Rc<TextPaintLayout> {
    cached_text_paint_layout(
        text,
        max_width,
        line_widths,
        font_size,
        white_space,
        mode,
        font_identity,
        || {
            let prepared = prepare_text_for_white_space(text, white_space);
            let lines = if matches!(white_space, WhiteSpace::NoWrap | WhiteSpace::Pre) {
                prepared
                    .split(['\n', FORCED_LINE_BREAK])
                    .map(str::to_string)
                    .collect()
            } else {
                wrap_greedy_with_line_width_estimated(
                    &prepared,
                    line_widths.len().max(1),
                    white_space == WhiteSpace::PreWrap,
                    mode,
                    |index| line_widths.get(index).copied().unwrap_or(max_width),
                    run_width,
                    estimate,
                )
            };
            let ink_bounds = lines.iter().map(|line| measure_ink(line)).collect();
            TextPaintLayout { lines, ink_bounds }
        },
    )
}

fn cached_text_paint_layout(
    text: &str,
    max_width: f32,
    line_widths: &[f32],
    font_size: f32,
    white_space: WhiteSpace,
    break_mode: crate::line_break::BreakMode,
    font_identity: u64,
    build: impl FnOnce() -> TextPaintLayout,
) -> Rc<TextPaintLayout> {
    let max_width_bits = max_width.to_bits();
    let font_size_bits = font_size.to_bits();
    let white_space = white_space_key(white_space);
    if let Some(cached) = TEXT_PAINT_CACHE.with(|cache| {
        cache.borrow().entries.get(text).and_then(|slots| {
            slots
                .iter()
                .find(|slot| {
                    slot.max_width == max_width_bits
                        && slot.font == font_identity
                        && slot.font_size == font_size_bits
                        && slot.white_space == white_space
                        && slot.break_mode == break_mode
                        && slot.line_widths.len() == line_widths.len()
                        && slot
                            .line_widths
                            .iter()
                            .zip(line_widths)
                            .all(|(bits, width)| *bits == width.to_bits())
                })
                .map(|slot| slot.layout.clone())
        })
    }) {
        return cached;
    }

    let layout = Rc::new(build());
    TEXT_PAINT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len >= TEXT_PAINT_CACHE_CAPACITY {
            cache.entries.clear();
            cache.len = 0;
        }
        let slot = TextPaintSlot {
            max_width: max_width_bits,
            line_widths: line_widths.iter().map(|width| width.to_bits()).collect(),
            font: font_identity,
            font_size: font_size_bits,
            white_space,
            break_mode,
            layout: layout.clone(),
        };
        if let Some(slots) = cache.entries.get_mut(text) {
            slots.push(slot);
        } else {
            cache.entries.insert(text.to_owned(), vec![slot]);
        }
        cache.len += 1;
    });
    layout
}

pub fn prepaint_text_interest_rect(
    requests: &[TextPrepaintRequest],
    font: &fontdue::Font,
    budget: std::time::Duration,
) -> usize {
    let started = std::time::Instant::now();
    let mut prepared = 0;
    for request in requests {
        if prepared > 0 && started.elapsed() >= budget {
            break;
        }
        retained_text_paint_layout(
            &request.text,
            request.width.max(1.0),
            request.font_size,
            font,
            request.white_space,
        );
        prepared += 1;
    }
    prepared
}

pub fn clear_paint_cache() {
    TEXT_PAINT_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        cache.entries.clear();
        cache.len = 0;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_line_styles_skip_owner_ranges_that_end_before_the_line() {
        // An owner range that ends before a later line must be dropped
        // for that line rather than underflow its line-local offsets.
        let text = "aaa bbb";
        let mut style = Style::default();
        w3cos_std::inline_text::set_cssom_owner_ranges(&mut style, text, &[(7, 0, 3)]);
        let lines = vec!["aaa".to_string(), "bbb".to_string()];
        let styles = authored_line_styles_full(text, &style, &lines).expect("two line styles");
        assert_eq!(styles.len(), 2);
        assert_eq!(
            w3cos_std::inline_text::cssom_owner_ranges("aaa", &styles[0]),
            vec![(7, 0, 3)]
        );
        assert!(w3cos_std::inline_text::cssom_owner_ranges("bbb", &styles[1]).is_empty());
    }

    #[test]
    fn authored_line_styles_one_line_early_out_matches_full_path() {
        // The early out claims the full path returns `None` for one line of
        // a run with no fragment-end or owner stamp, whatever the line is.
        let mut styles = vec![Style::default()];
        let mut pre = Style::default();
        pre.set_white_space(WhiteSpace::Pre);
        styles.push(pre);
        let mut source = Style::default();
        source.set_custom_properties(Some(Default::default()));
        source.custom_properties_mut().as_mut().unwrap().insert(
            w3cos_std::inline_text::SOURCE_RUN.to_string(),
            "1".to_string(),
        );
        styles.push(source);
        for style in &styles {
            for text in ["", "one", "  one  two ", "a\nb", "x"] {
                for line in ["", "one", "one two", "zzz", text] {
                    let lines = [line.to_string()];
                    assert_eq!(
                        authored_line_styles(text, style, &lines),
                        authored_line_styles_full(text, style, &lines),
                        "{text:?} {line:?}"
                    );
                    assert_eq!(authored_line_styles(text, style, &lines), None);
                }
            }
        }
    }

    #[test]
    fn break_spaces_leading_space_is_a_wrap_opportunity_that_keeps_the_word() {
        // overflow-wrap-break-word-006: " XXXXX " in a 5ch box with
        // white-space: break-spaces and overflow-wrap: break-word wraps after
        // the leading space so the word stays intact on the next line.
        let mut style = w3cos_std::style::Style::default();
        style.set_white_space(WhiteSpace::PreWrap);
        style.set_break_spaces(true);
        style.set_word_break(w3cos_std::style::WordBreak::BreakWord);
        let lines = wrap_text_with_run_width_and_first_line_in(
            " XXXXX ",
            100.0,
            100.0,
            style.white_space(),
            crate::line_break::BreakMode::of(&style),
            |run| run.chars().count() as f32 * 20.0,
        );
        assert!(
            lines.len() >= 2 && lines[0] == " " && lines[1].starts_with("XXXXX"),
            "expected a leading-space line then the unbroken word, got {lines:?}"
        );
    }

    #[test]
    fn explicit_hyphens_wrap_at_the_latest_available_break() {
        // V576 DEFAULT Chromium141, Courier20px, width6ch. Spaces removed
        // at soft line cuts are not part of the retained painted line.
        let cases: &[(&str, &[&str])] = &[
            ("left-hand", &["left-", "hand"]),
            ("a left-hand", &["a", "left-", "hand"]),
            ("abc-def-ghi", &["abc-", "def-", "ghi"]),
            ("abc\u{2010}def", &["abc\u{2010}", "def"]),
            ("abc\u{2011}def", &["abc\u{2011}def"]),
            ("abc\u{00a0}def", &["abc\u{00a0}def"]),
            ("abc-123", &["abc-", "123"]),
            ("123-456", &["123-", "456"]),
            ("-abcdef", &["-", "abcdef"]),
            ("אבג-def", &["אבג-", "def"]),
        ];
        for white_space in [WhiteSpace::Normal, WhiteSpace::PreLine, WhiteSpace::PreWrap] {
            for &(text, expected) in cases {
                let expected = if white_space == WhiteSpace::PreWrap && text == "a left-hand" {
                    vec!["a ", "left-", "hand"]
                } else {
                    expected.to_vec()
                };
                let measure = |run: &str| run.chars().count() as f32 * 12.0;
                assert_eq!(
                    wrap_text_with_run_width(text, 72.0, white_space, measure),
                    expected,
                    "{white_space:?}: {text:?}"
                );
                assert_eq!(
                    wrap_text_with_run_width_and_first_line(text, 72.0, 72.0, white_space, measure),
                    expected
                );
                assert_eq!(
                    wrap_text_with_run_width_and_line_widths(
                        text,
                        72.0,
                        &[72.0],
                        white_space,
                        measure
                    ),
                    expected
                );
            }
        }
        for white_space in [WhiteSpace::Pre, WhiteSpace::NoWrap] {
            for &(text, _) in cases {
                assert_eq!(
                    wrap_text_with_run_width(text, 72.0, white_space, |run| run.chars().count()
                        as f32
                        * 12.0),
                    [text]
                );
            }
        }
        assert_eq!(
            wrap_text_with_run_width("a left-hand", 96.0, WhiteSpace::Normal, |run| run
                .chars()
                .count()
                as f32
                * 12.0),
            ["a left-", "hand"]
        );
    }

    #[test]
    fn authored_boundaries_follow_whitespace_normalization_and_repeated_lines() {
        let text = "\n  All the words are aligned.  \n";
        let mut style = Style::default();
        w3cos_std::inline_text::set_fragment_ends(&mut style, text, &[11, 16, text.len()]);
        let lines = vec!["All the words are aligned.".into()];
        let styles = authored_line_styles(text, &style, &lines).unwrap();
        assert_eq!(
            w3cos_std::inline_text::fragment_ends(&lines[0], &styles[0]),
            Some(vec![8, 13, lines[0].len()])
        );
        let owner_start = text.find("the words").unwrap();
        let owner_end = owner_start + "the words".len();
        w3cos_std::inline_text::set_cssom_owner_ranges(
            &mut style,
            text,
            &[(17, owner_start, owner_end)],
        );
        let styles = authored_line_styles(text, &style, &lines).unwrap();
        assert_eq!(
            w3cos_std::inline_text::cssom_owner_ranges(&lines[0], &styles[0]),
            vec![(17, 4, 13)]
        );
        let repeated = "one two one two";
        w3cos_std::inline_text::set_fragment_ends(&mut style, repeated, &[3, 7, 11, 15]);
        let lines = vec!["one two".into(), "one two".into()];
        let styles = authored_line_styles(repeated, &style, &lines).unwrap();
        for (line, style) in lines.iter().zip(styles) {
            assert_eq!(
                w3cos_std::inline_text::fragment_ends(line, &style),
                Some(vec![3, 7])
            );
        }
    }

    #[test]
    fn authored_owner_ranges_skip_disjoint_wrapped_lines() {
        let text = "alpha bravo charlie delta echo tail";
        let mut style = Style::default();
        w3cos_std::inline_text::set_cssom_owner_ranges(
            &mut style,
            text,
            &[(17, 0, 30), (18, 31, 35)],
        );
        let lines = vec![
            "alpha bravo".into(),
            "charlie".into(),
            "delta echo".into(),
            "tail".into(),
        ];
        let styles = authored_line_styles(text, &style, &lines).unwrap();
        let owners = lines
            .iter()
            .zip(styles.iter())
            .map(|(line, style)| w3cos_std::inline_text::cssom_owner_ranges(line, style))
            .collect::<Vec<_>>();
        assert_eq!(
            owners,
            [
                vec![(17, 0, 11)],
                vec![(17, 0, 7)],
                vec![(17, 0, 10)],
                vec![(18, 0, 4)],
            ]
        );
    }

    #[test]
    fn finite_narrow_width_keeps_words_overflowing_but_breaks_at_spaces() {
        let text = "lorem\u{00a0}ipsum lastline";
        let measure = |run: &str| run.chars().count() as f32 * 10.0;
        for width in [0.0, 0.5, 1.0] {
            for white_space in [WhiteSpace::Normal, WhiteSpace::PreLine] {
                let expected = ["lorem\u{00a0}ipsum", "lastline"];
                assert_eq!(
                    wrap_text_with_run_width(text, width, white_space, measure),
                    expected
                );
                assert_eq!(
                    wrap_text_with_run_width_and_first_line(
                        text,
                        width,
                        width,
                        white_space,
                        measure
                    ),
                    expected
                );
                assert_eq!(
                    wrap_text_with_run_width_and_line_widths(
                        text,
                        width,
                        &[width],
                        white_space,
                        measure
                    ),
                    expected
                );
                assert_eq!(
                    wrap_text_with_char_width(text, width, white_space, |_| 10.0),
                    expected
                );
            }
            for white_space in [WhiteSpace::NoWrap, WhiteSpace::Pre] {
                assert_eq!(
                    wrap_text_with_run_width(text, width, white_space, measure),
                    [text]
                );
            }
            let preserved = "  a b  ";
            let expected = wrap_text_with_run_width(preserved, width, WhiteSpace::PreWrap, measure);
            assert_eq!(expected.concat(), preserved);
            assert_eq!(
                wrap_text_with_char_width(preserved, width, WhiteSpace::PreWrap, |_| 10.0),
                expected
            );
            assert_eq!(
                wrap_text_with_char_width_and_first_line(
                    preserved,
                    width,
                    width,
                    WhiteSpace::PreWrap,
                    |_| 10.0
                ),
                expected
            );
        }
        assert_eq!(
            wrap_text_with_run_width(text, f32::INFINITY, WhiteSpace::Normal, measure),
            [text]
        );
    }

    #[test]
    fn resolved_line_bands_wrap_each_line_and_preserve_white_space_controls() {
        let measure = |run: &str| run.chars().count() as f32 * 10.0;
        let text = "a b c d e f";
        let bands = [30.0, 20.0, 30.0];
        assert_eq!(
            wrap_text_with_run_width_and_line_widths(
                text,
                60.0,
                &bands,
                WhiteSpace::Normal,
                measure
            ),
            ["a b", "c", "d e", "f"]
        );
        assert_eq!(
            wrap_text_with_run_width_and_line_widths(
                "a\u{2028}b c d",
                60.0,
                &bands,
                WhiteSpace::Normal,
                measure
            ),
            ["a", "b", "c d"]
        );
        for white_space in [WhiteSpace::NoWrap, WhiteSpace::Pre] {
            assert_eq!(
                wrap_text_with_run_width_and_line_widths(text, 60.0, &bands, white_space, measure),
                [text]
            );
        }
        assert_eq!(
            wrap_text_with_run_width_and_line_widths(
                text,
                60.0,
                &[30.0],
                WhiteSpace::Normal,
                measure
            ),
            wrap_text_with_run_width_and_first_line(text, 60.0, 30.0, WhiteSpace::Normal, measure)
        );
    }

    #[test]
    fn later_unbreakable_word_moves_past_narrow_float_bands() {
        let measure = |run: &str| run.chars().count() as f32 * 15.0;
        assert_eq!(
            wrap_text_with_run_width_and_line_widths(
                "x x x xx x x x",
                90.0,
                &[15.0; 5],
                WhiteSpace::Normal,
                measure,
            ),
            ["x", "x", "x", "", "", "xx x x", "x"]
        );
    }

    #[test]
    fn unbreakable_word_moves_past_narrow_first_float_band() {
        let measure = |run: &str| run.chars().count() as f32 * 20.0;
        assert_eq!(
            wrap_text_with_run_width_and_line_widths(
                "xxxxxxxx",
                160.0,
                &[140.0],
                WhiteSpace::Normal,
                measure
            ),
            ["", "xxxxxxxx"]
        );
    }

    #[test]
    fn retained_line_bands_reuse_identical_widths_but_not_changed_continuations() {
        clear_paint_cache();
        let measure = |run: &str| run.chars().count() as f32 * 10.0;
        let ink = |run: &str| InkBounds {
            left: 0.0,
            top: 0.0,
            width: measure(run),
            height: 10.0,
        };
        let retain = |widths: &[f32]| {
            retained_text_paint_layout_with_run_width_and_line_widths(
                "a b c d e f",
                60.0,
                widths,
                10.0,
                WhiteSpace::Normal,
                0x4241_4e44,
                measure,
                ink,
            )
        };
        let narrow = retain(&[30.0, 20.0, 30.0]);
        let repeated = retain(&[30.0, 20.0, 30.0]);
        let wide = retain(&[30.0, 60.0, 30.0]);
        assert!(Rc::ptr_eq(&narrow, &repeated));
        assert!(!Rc::ptr_eq(&narrow, &wide));
        assert_eq!(narrow.lines, ["a b", "c", "d e", "f"]);
        assert_eq!(wide.lines, ["a b", "c d e", "f"]);
    }

    #[test]
    fn inline_continuation_restores_first_fragment_margin_and_edges_only() {
        use w3cos_std::style::{Spacing, TextDirection};
        for direction in [TextDirection::Ltr, TextDirection::Rtl] {
            let mut style = {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.set_direction(direction);
                __style
            };
            if direction == TextDirection::Ltr {
                style.margin.left = Spacing::Px(100.0);
                style.padding.left = Spacing::Px(6.0);
                style.set_border_left_width(Some(4.0));
            } else {
                style.margin.right = Spacing::Px(100.0);
                style.padding.right = Spacing::Px(6.0);
                style.set_border_right_width(Some(4.0));
            }
            let content = crate::layout::LayoutRect {
                x: if direction == TextDirection::Ltr {
                    118.0
                } else {
                    8.0
                },
                y: 0.0,
                width: 674.0,
                height: 16.0,
            };
            let continuation = inline_text_continuation_box(content, &style);
            assert_eq!((continuation.x, continuation.width), (8.0, 784.0));
            style.display = Display::Block;
            let block = inline_text_continuation_box(content, &style);
            assert_eq!((block.x, block.width), (content.x, content.width));
        }
    }

    #[test]
    fn justification_expansion_preserves_space_residual_before_glyph_positions() {
        let expansion = justification_expansion("a b c d", 100.015625, 70.0).unwrap();
        assert_eq!(expansion.at_space(1), 655701.0 / 65536.0);
        assert_eq!(expansion.at_space(3), 655701.0 / 65536.0);
        assert_eq!(expansion.at_space(5), 655702.0 / 65536.0);
        assert!(justification_expansion("a b", 50.01, 50.003).is_none());
    }

    #[test]
    fn justification_distributes_fixed_point_remainder_to_the_final_opportunity() {
        let positions = justified_word_positions("a b c d", 100.015625, |text| match text {
            "a b c d" => 70.0,
            " " => 10.0,
            _ => 10.0,
        })
        .unwrap();
        let extra = 655701.0_f64 / 65536.0;
        assert_eq!(positions[1].1, (20.0 + extra) as f32);
        assert_eq!(positions[2].1, (40.0 + 2.0 * extra) as f32);
        assert_eq!(positions[3].1, 90.015625);
    }

    #[test]
    fn justification_uses_snapped_line_width_before_distributing_expansion() {
        let space = 10.0 + 0.5 / 65536.0;
        let positions = justified_word_positions("a b c", 100.0, |text| match text {
            "a b c" => 30.0 + 2.0 * space,
            " " => space,
            _ => 10.0,
        })
        .unwrap();
        let expansion = (100.0 - 50.015625) / 2.0;
        assert_eq!(positions[1].1, 10.0 + space + expansion);
        assert_eq!(positions[2].1, 2.0 * (10.0 + space + expansion));
    }

    #[test]
    fn justification_does_not_expand_past_the_available_layout_width() {
        let positions = justified_word_positions("a b", 50.01, |text| match text {
            "a b" => 50.003,
            " " => 10.003,
            _ => 20.0,
        });
        assert!(positions.is_none());
    }

    #[test]
    fn justified_words_expand_spaces_but_not_glyph_advances() {
        let positions =
            justified_word_positions("abc def", 180.0, |text| text.len() as f32 * 20.0).unwrap();
        assert_eq!(positions, vec![("abc", 0.0), ("def", 120.0)]);
        assert!(justified_word_positions("abcdef", 180.0, |_| 120.0).is_none());
        assert!(justified_word_positions("abc def", 100.0, |_| 140.0).is_none());
    }

    #[test]
    fn justified_paragraph_endings_distinguish_forced_and_automatic_breaks() {
        let text = "abc def ghi\njkl mno pqr";
        let lines =
            wrap_text_with_run_width(text, 7.0, WhiteSpace::PreLine, |text| text.len() as f32);
        assert_eq!(lines, vec!["abc def", "ghi", "jkl mno", "pqr"]);
        assert_eq!(
            paragraph_terminal_lines(text, WhiteSpace::PreLine, &lines),
            vec![false, true, false, true]
        );
    }

    #[test]
    fn retained_paint_layout_reuses_shaping_for_same_interest_item() {
        clear_paint_cache();
        let font = fontdue::Font::from_bytes(
            include_bytes!("../assets/Inter-Regular.ttf") as &[u8],
            fontdue::FontSettings::default(),
        )
        .unwrap();
        let first =
            retained_text_paint_layout("prepared text", 180.0, 16.0, &font, WhiteSpace::Normal);
        let second =
            retained_text_paint_layout("prepared text", 180.0, 16.0, &font, WhiteSpace::Normal);
        assert!(Rc::ptr_eq(&first, &second));
    }

    #[test]
    fn cjk_estimate_uses_chars_not_bytes() {
        let w_byte_guess = "中文".len() as f32 * 12.0;
        let w = measure_text_width_estimate("中文", 12.0);
        assert!(w < w_byte_guess);
        assert!((w - 24.0).abs() < 0.1);
    }

    #[test]
    fn compact_metrics_face_uses_one_em_for_missing_cjk() {
        let font = fontdue::Font::from_bytes(
            include_bytes!("../assets/Inter-Regular.ttf") as &[u8],
            fontdue::FontSettings::default(),
        )
        .unwrap();
        assert!(!font.chars().contains_key(&'中'));
        assert!((char_advance('中', 16.0, &font) - 16.0).abs() < 0.1);
        let ink = measure_text_ink_bounds("中", 16.0, &font, 0.0, 0.0);
        assert!((ink.width - 16.0).abs() < 0.1);
        assert!((ink.height - 16.0).abs() < 0.1);
    }

    #[test]
    fn cjk_closing_punctuation_stays_inside_wrap_width() {
        let max_width = 4.0;
        let lines = wrap_greedy("甲乙丙丁。戊", max_width, max_width, false, |_| 1.0);
        assert_eq!(lines, vec!["甲乙丙", "丁。戊"]);
        assert!(
            lines
                .iter()
                .all(|line| line.chars().count() as f32 <= max_width)
        );
    }

    #[test]
    fn shaped_run_width_keeps_kerning_pair_inside_its_intrinsic_box() {
        let isolated = wrap_text_with_char_width("PASS", 3.5, WhiteSpace::Normal, |_| 1.0);
        assert_eq!(isolated, vec!["PAS", "S"]);

        let shaped = wrap_text_with_run_width("PASS", 3.5, WhiteSpace::Normal, |text| {
            text.chars().count() as f32 - text.chars().count().saturating_sub(1) as f32 * 0.2
        });
        assert_eq!(shaped, vec!["PASS"]);
    }

    #[test]
    fn char_width_wrap_drops_the_space_that_ends_an_exact_line() {
        let lines = wrap_text_with_char_width("XX XX XX XX", 100.0, WhiteSpace::Normal, |_| 20.0);
        assert_eq!(lines, vec!["XX XX".to_string(), "XX XX".to_string()]);
    }

    #[test]
    fn char_width_wrap_keeps_a_space_that_fits() {
        // A fitting space is part of the measured run. The previous
        // empty-buffer skip deleted it and every following inline box
        // that started with a space lost one em.
        assert_eq!(
            wrap_text_with_char_width(" BB", 80.0, WhiteSpace::Normal, |_| 20.0),
            vec![" BB".to_string()]
        );
        assert_eq!(
            wrap_text_with_char_width(" ", 80.0, WhiteSpace::Normal, |_| 20.0),
            vec![" ".to_string()]
        );
        // The word before an overflowing space is kept whole; only that
        // space is consumed.
        assert_eq!(
            wrap_text_with_char_width("XX XX ", 100.0, WhiteSpace::Normal, |_| 20.0),
            vec!["XX XX".to_string()]
        );
    }

    fn overflowing_collapsible_space_is_consumed_by_the_soft_wrap() {
        let lines = wrap_text_with_run_width("1 2 3 4", 6.0, WhiteSpace::Normal, |text| {
            text.chars()
                .map(|character| if character == ' ' { 4.0 } else { 1.0 })
                .sum()
        });
        assert_eq!(lines, vec!["1 2", "3 4"]);
    }

    #[test]
    fn pre_wrap_breaks_after_preserved_space_sequence() {
        let measure = |text: &str| text.chars().count() as f32;
        assert_eq!(
            wrap_text_with_run_width("XX   XX", 5.0, WhiteSpace::PreWrap, measure),
            vec!["XX   ", "XX"]
        );
    }

    #[test]
    fn normal_white_space_does_not_split_an_overflowing_latin_word() {
        let lines = wrap_text_with_run_width("XXXXXX XXXXXX", 3.0, WhiteSpace::Normal, |text| {
            text.chars().count() as f32
        });
        assert_eq!(lines, vec!["XXXXXX", "XXXXXX"]);
    }

    #[test]
    fn ahem_markdown_reply_wraps_on_word_boundaries_for_layout_and_paint() {
        // Oracle fixture: Ahem 14px, content width 704px (50 glyphs). After
        // twelve `" appended text can wrap across lines"` chunks the reply is
        // 10 word-wrapped lines in Chrome. Character wrap packed 9 lines and
        // split `lines` / `across`.
        let font = fontdue::Font::from_bytes(
            include_bytes!("layout_ng/testdata/Ahem.ttf") as &[u8],
            fontdue::FontSettings::default(),
        )
        .unwrap();
        let text = format!(
            "Streaming reply.{}",
            " appended text can wrap across lines".repeat(12)
        );
        let layout = wrap_text_font(&text, 704.0, 14.0, &font, WhiteSpace::Normal);
        let expected = if css_break_wrap_enabled() { 10 } else { 9 };
        assert_eq!(layout.len(), expected, "{layout:?}");
        let words: Vec<&str> = text.split(' ').collect();
        for line in &layout {
            if css_break_wrap_enabled() {
                for token in line.split(' ') {
                    assert!(
                        words.contains(&token),
                        "soft wrap split a Latin word: {line:?} in {layout:?}"
                    );
                }
            }
        }
        let historical = wrap_text_with_char_width(&text, 704.0, WhiteSpace::Normal, |_| 14.0);
        assert_eq!(historical.len(), 9, "{historical:?}");
        assert!(
            historical
                .iter()
                .any(|line| line.ends_with("lin") || line.starts_with("es ")),
            "character wrap should still split words: {historical:?}"
        );
    }

    #[test]
    fn summed_css_wrap_matches_remeasured_run_width() {
        // Incremental summed advances must keep the same CSS breaks as the
        // previous path that remeasured the candidate line on every character.
        let samples = [
            "Streaming reply. appended text can wrap across lines",
            "XXXXXX XXXXXX",
            "a left-hand side",
            "one two three four five six seven eight",
            "  leading and trailing  ",
            "keep\nforced breaks here",
        ];
        let modes = [
            crate::line_break::BreakMode::default(),
            crate::line_break::BreakMode {
                kind: crate::line_break::LineBreakType::BreakAll,
                ..crate::line_break::BreakMode::default()
            },
        ];
        for text in samples {
            for white_space in [WhiteSpace::Normal, WhiteSpace::PreWrap, WhiteSpace::PreLine] {
                for mode in modes {
                    for width in [8.0, 14.0, 40.0, 72.0, 704.0] {
                        let measure = |run: &str| run.chars().count() as f32;
                        let expected =
                            wrap_text_with_run_width_in(text, width, white_space, mode, measure);
                        let actual = wrap_text_with_summed_char_width(
                            text,
                            width,
                            white_space,
                            mode,
                            |_| 1.0,
                        );
                        assert_eq!(
                            actual, expected,
                            "text={text:?} width={width} white_space={white_space:?} mode={mode:?}"
                        );
                        let expected_first = wrap_text_with_run_width_and_first_line_in(
                            text,
                            width,
                            (width * 0.5).max(1.0),
                            white_space,
                            mode,
                            measure,
                        );
                        let actual_first = wrap_text_with_summed_char_width_and_first_line(
                            text,
                            width,
                            (width * 0.5).max(1.0),
                            white_space,
                            mode,
                            |_| 1.0,
                        );
                        assert_eq!(actual_first, expected_first);
                    }
                }
            }
        }
    }

    #[test]
    fn first_line_width_only_changes_the_first_soft_wrap() {
        let lines = wrap_text_with_run_width_and_first_line(
            "aa aa aa",
            5.0,
            2.0,
            WhiteSpace::Normal,
            |text| text.chars().count() as f32,
        );
        assert_eq!(lines, vec!["aa", "aa aa"]);

        let negatively_indented = wrap_text_with_run_width_and_first_line(
            "aa aa aa",
            5.0,
            20.0,
            WhiteSpace::Normal,
            |text| text.chars().count() as f32,
        );
        assert_eq!(negatively_indented, vec!["aa aa aa"]);
    }

    #[test]
    fn normal_white_space_still_wraps_cjk_at_character_boundaries() {
        let lines = wrap_text_with_run_width("甲乙丙丁", 2.0, WhiteSpace::Normal, |text| {
            text.chars().count() as f32
        });
        assert_eq!(lines, vec!["甲乙", "丙丁"]);
    }

    #[test]
    fn css_white_space_modes_prepare_generated_text_before_shaping() {
        let source = "This text\n\tshould   be";
        assert_eq!(
            prepare_text_for_white_space(source, WhiteSpace::Normal),
            "This text should be"
        );
        assert_eq!(
            prepare_text_for_white_space(source, WhiteSpace::NoWrap),
            "This text should be"
        );
        assert_eq!(
            prepare_text_for_white_space(source, WhiteSpace::PreLine),
            "This text\nshould be"
        );
        assert_eq!(
            prepare_text_for_white_space(source, WhiteSpace::Pre),
            "This text\n\tshould   be"
        );
    }

    #[test]
    fn pre_line_keeps_fragment_edge_space_for_adjoining_inline_boxes() {
        assert_eq!(
            prepare_text_for_white_space("XX ", WhiteSpace::PreLine),
            "XX "
        );
        assert_eq!(
            prepare_text_for_white_space(" X \n Y ", WhiteSpace::PreLine),
            " X\nY "
        );
    }

    #[test]
    fn non_breaking_space_uses_the_regular_space_glyph_advance() {
        let font = fontdue::Font::from_bytes(
            include_bytes!("../assets/Inter-Regular.ttf") as &[u8],
            fontdue::FontSettings::default(),
        )
        .unwrap();

        assert_eq!(
            prepare_text_for_white_space("left\u{00a0}right", WhiteSpace::Normal),
            "left\u{00a0}right",
            "NBSP must retain its no-break identity during line breaking"
        );
        assert!(
            (char_advance('\u{00a0}', 16.0, &font) - char_advance(' ', 16.0, &font)).abs() < 0.01,
            "NBSP must paint with the regular space glyph advance"
        );
    }

    #[test]
    fn zero_width_no_break_space_is_preserved_then_not_painted() {
        let source = "XX\u{feff}\u{feff}\u{feff}XX";
        assert_eq!(
            prepare_text_for_white_space(source, WhiteSpace::Normal),
            source
        );
        assert_eq!(
            font_render_text(source, w3cos_std::style::TextDirection::Ltr),
            "XXXX"
        );
        assert_eq!(estimated_char_width('\u{feff}', 16.0), 0.0);
    }

    #[test]
    fn zero_width_space_keeps_its_break_marker_without_glyph_advance() {
        let source = "X\u{200b} X";
        let font = fontdue::Font::from_bytes(
            include_bytes!("../assets/Inter-Regular.ttf") as &[u8],
            fontdue::FontSettings::default(),
        )
        .unwrap();
        assert_eq!(
            prepare_text_for_white_space(source, WhiteSpace::Normal),
            source
        );
        assert_eq!(
            font_render_text(source, w3cos_std::style::TextDirection::Ltr),
            "X X"
        );
        assert_eq!(estimated_char_width('\u{200b}', 20.0), 0.0);
        assert_eq!(char_advance('\u{200b}', 20.0, &font), 0.0);
    }

    #[test]
    fn ascii_numbers_and_punctuation_respect_rtl_paragraph_direction() {
        use w3cos_std::style::TextDirection::{Ltr, Rtl};

        assert_eq!(font_render_text("1.", Rtl), ".1");
        assert_eq!(font_render_text("12. ", Rtl), " .12");
        assert_eq!(font_render_text("1.", Ltr), "1.");
        assert_eq!(font_render_text("List item text.", Rtl), ".List item text");
    }

    #[test]
    fn resolved_bidi_boundaries_keep_control_effect_after_glyph_normalization() {
        let style = w3cos_std::style::Style::default();
        let (text, boundaries) =
            font_render_text_for_style_with_boundaries("\u{200f}\u{a0} + - × ÷ א", &style);
        assert_eq!(text, "א ÷ × - +  ");
        assert!(
            boundaries.is_empty(),
            "one RTL segment remains one segment after RLM removal"
        );
        let (text, boundaries) =
            font_render_text_for_style_with_boundaries("א + - × ÷ \u{a0}", &style);
        assert_eq!(text, "א + - × ÷  ");
        assert_eq!(
            boundaries,
            vec!["א".len()],
            "an actual logical level boundary is retained"
        );
    }

    #[test]
    fn explicit_bidi_overrides_are_reordered_before_font_rendering() {
        assert_eq!(
            font_render_text("\u{202e}elbadaer", w3cos_std::style::TextDirection::Ltr),
            "readable"
        );
        assert_eq!(
            font_render_text(
                "\u{202e}d c \u{202d}ab\u{202c}",
                w3cos_std::style::TextDirection::Ltr,
            ),
            "ab c d"
        );
    }

    #[test]
    fn visual_order_marker_skips_a_second_bidi_reorder() {
        let mut style = w3cos_std::style::Style::default();
        style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
            "--w3cos-internal-bidi-visual-order".to_string(),
            "1".to_string(),
        )])));
        assert_eq!(font_render_text_for_style("םול🇱🇮", &style), "םול🇱🇮");
        assert_eq!(
            font_render_text_for_style("א ÷ × - + \u{00a0}", &style),
            "א ÷ × - +  ",
            "visual-order runs must still normalize NBSP to the regular space glyph"
        );
    }

    #[test]
    fn css_paragraph_direction_controls_natural_bidi_and_mirroring() {
        assert_eq!(
            font_render_text("c d (א a b)", w3cos_std::style::TextDirection::Rtl,),
            font_render_text("(a b א) c d", w3cos_std::style::TextDirection::Ltr,)
        );
    }

    #[test]
    fn rlm_neutral_sequence_matches_its_ltr_override_control() {
        assert_eq!(
            font_render_text(
                "\u{200f}\u{00a0} + - × ÷ א",
                w3cos_std::style::TextDirection::Ltr,
            ),
            font_render_text(
                "\u{202d}א ÷ × - + \u{00a0}\u{202c}",
                w3cos_std::style::TextDirection::Ltr,
            )
        );
        assert_eq!(
            font_render_text(
                "ת + - × ÷ \u{00a0}\u{200f}",
                w3cos_std::style::TextDirection::Ltr,
            ),
            font_render_text(
                "\u{202d}\u{00a0} ÷ × - + ת\u{202c}",
                w3cos_std::style::TextDirection::Ltr,
            )
        );
        assert_eq!(
            font_render_text(
                "ת + - × ÷ \u{00a0}\u{200f}",
                w3cos_std::style::TextDirection::Ltr,
            ),
            "  ÷ × - + ת"
        );
    }

    #[test]
    fn pre_preserves_explicit_and_empty_lines_without_soft_wrapping() {
        let lines = wrap_text_with_run_width("first\n\nsecond", 1.0, WhiteSpace::Pre, |_| 100.0);
        assert_eq!(lines, vec!["first", "", "second"]);
    }

    #[test]
    fn terminal_break_does_not_create_a_painted_empty_inline_fragment() {
        let content = "  \n";
        let lines = wrap_text_with_run_width(content, 100.0, WhiteSpace::Pre, |_| 8.0);
        assert_eq!(lines, vec!["  ", ""]);
        assert_eq!(
            used_text_line_count(
                content,
                &{
                    let mut __style = Style::default();
                    __style.display = Display::Inline;
                    __style.set_white_space(WhiteSpace::Pre);
                    __style
                },
                &lines,
            ),
            1
        );
        assert_eq!(
            used_text_line_count(
                content,
                &{
                    let mut __style = Style::default();
                    __style.display = Display::Block;
                    __style.set_white_space(WhiteSpace::Pre);
                    __style
                },
                &lines,
            ),
            2,
            "block preformatted content retains its terminal empty line"
        );
    }

    #[test]
    fn forced_break_survives_normal_and_nowrap_whitespace_modes() {
        for white_space in [WhiteSpace::Normal, WhiteSpace::NoWrap] {
            let lines =
                wrap_text_with_run_width("first\u{2028}second", 1000.0, white_space, |text| {
                    text.len() as f32
                });
            assert_eq!(lines, vec!["first", "second"]);
        }
    }

    #[test]
    fn forced_break_discards_collapsible_line_edge_spaces() {
        let text = "first \u{2028} wonderful to see \u{2028}third";
        let expected = vec!["first", "wonderful to see", "third"];
        for white_space in [WhiteSpace::Normal, WhiteSpace::NoWrap, WhiteSpace::PreLine] {
            assert_eq!(
                wrap_text_with_char_width(text, 1000.0, white_space, |_| 1.0),
                expected
            );
            assert_eq!(
                wrap_text_with_char_width_and_first_line(text, 1000.0, 900.0, white_space, |_| 1.0),
                expected
            );
            assert_eq!(
                wrap_text_with_run_width(text, 1000.0, white_space, |run| run.len() as f32),
                expected
            );
            assert_eq!(
                wrap_text_with_run_width_and_first_line(
                    text,
                    1000.0,
                    900.0,
                    white_space,
                    |run| run.len() as f32
                ),
                expected
            );
            assert_eq!(
                wrap_text_with_run_width_and_line_widths(
                    text,
                    1000.0,
                    &[900.0, 950.0],
                    white_space,
                    |run| run.len() as f32
                ),
                expected
            );
        }
        for white_space in [WhiteSpace::Pre, WhiteSpace::PreWrap] {
            assert_eq!(
                wrap_text_with_run_width(text, 1000.0, white_space, |run| run.len() as f32),
                vec!["first ", " wonderful to see ", "third"]
            );
        }
    }

    #[test]
    fn authored_ps_keeps_bidi_paragraphs_without_a_css_forced_break() {
        let text = "א + - × ÷ \u{a0}\u{2029}\u{a0} + - × ÷ ת";
        let lines = wrap_text_with_run_width(text, 1000.0, WhiteSpace::Pre, |run| {
            run.chars().count() as f32
        });
        assert_eq!(
            lines,
            vec![text.to_string()],
            "Chromium141 preserves authored PS in one CSS line; it is not a BR marker"
        );
        assert_eq!(
            font_render_text(text, w3cos_std::style::TextDirection::Ltr),
            "א + - × ÷     + - × ÷ ת",
            "each bidi paragraph resolves independently before the PS space glyph is emitted"
        );
        let (rendered, boundaries) =
            font_render_text_with_boundaries(text, w3cos_std::style::TextDirection::Ltr);
        assert_eq!(
            boundaries,
            vec!["א".len(), rendered.len() - "ת".len()],
            "a PS preserves independent resolution but not a fictitious same-direction paint segment"
        );
    }

    #[test]
    fn unicode_paragraph_separator_is_preserved_in_preformatted_css_text() {
        assert_eq!(
            wrap_text_with_run_width("first\u{2029}second", 1000.0, WhiteSpace::Pre, |text| text
                .len()
                as f32,),
            vec!["first\u{2029}second"]
        );
    }

    #[test]
    fn vertical_metrics_orders_top_bottom() {
        let data = include_bytes!("../assets/CJK-Subset.ttf");
        let font =
            fontdue::Font::from_bytes(data as &[u8], fontdue::FontSettings::default()).unwrap();
        let (top, bottom) = single_line_vertical_metrics("AI", 12.0, &font);
        assert!(bottom > top);
        let y = y_for_draw_text_line_centered("AI", 12.0, &font, 0.0, 18.0);
        assert!(y.is_finite());
    }

    #[test]
    fn ink_bounds_centered_in_box() {
        let data = include_bytes!("../assets/CJK-Subset.ttf");
        let font =
            fontdue::Font::from_bytes(data as &[u8], fontdue::FontSettings::default()).unwrap();
        let ink = measure_text_ink_bounds("发", 14.0, &font, 0.0, 0.0);
        assert!(ink.width > 0.0);
        assert!(ink.height > 0.0);
        let box_top = 10.0;
        let box_h = 40.0;
        let y = box_top + (box_h - ink.height) * 0.5 - ink.top;
        let ink_after = measure_text_ink_bounds("发", 14.0, &font, -ink.left, y);
        let center_y = box_top + box_h * 0.5;
        let ink_center_y = ink_after.top + ink_after.height * 0.5;
        assert!((ink_center_y - center_y).abs() < 0.6);
    }

    #[test]
    fn embedded_font_covers_common_simplified_chinese_input() {
        let data = include_bytes!("../assets/CJK-Subset.ttf");
        let font =
            fontdue::Font::from_bytes(data as &[u8], fontdue::FontSettings::default()).unwrap();

        for ch in "我说的是啥的都是和聊天候选输入法上海→杭州★▼×".chars()
        {
            assert_ne!(font.lookup_glyph_index(ch), 0, "missing glyph for {ch}");
        }
    }

    #[test]
    fn text_transform_applies_before_font_visual_ordering() {
        use w3cos_std::style::TextTransform;

        for (transform, expected) in [
            (TextTransform::Capitalize, "Filler Text FILLER"),
            (TextTransform::Uppercase, "FILLER TEXT FILLER"),
            (TextTransform::Lowercase, "filler text filler"),
        ] {
            let style = {
                let mut __style = Style::default();
                __style.set_text_transform(transform);
                __style
            };
            assert_eq!(
                font_render_text_for_style("filler text FILLER", &style),
                expected
            );
        }

        let turkish = {
            let mut __style = Style::default();
            __style.set_text_transform(TextTransform::Uppercase);
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-text-language".to_string(),
                "tr".to_string(),
            )])));
            __style
        };
        assert_eq!(font_render_text_for_style("i ı", &turkish), "İ I");
        assert_eq!(
            font_render_text_for_style("I İ", &{
                let mut __style = turkish;
                __style.set_text_transform(TextTransform::Lowercase);
                __style
            }),
            "ı i"
        );
        assert_eq!(
            font_render_text_for_style("ᾀᾐᾠᾳῃῳ", &{
                let mut __style = Style::default();
                __style.set_text_transform(TextTransform::Uppercase);
                __style
            }),
            // Chromium141 full uppercase; old simple-case WPT references
            // remain a separate strict-reference result.
            "ἈΙἨΙὨΙΑΙΗΙΩΙ"
        );
    }

    fn inter_font() -> fontdue::Font {
        fontdue::Font::from_bytes(
            include_bytes!("../assets/Inter-Regular.ttf") as &[u8],
            fontdue::FontSettings::default(),
        )
        .unwrap()
    }

    fn assert_same_size(left: (f32, f32), right: (f32, f32)) {
        assert_eq!(left.0.to_bits(), right.0.to_bits(), "width");
        assert_eq!(left.1.to_bits(), right.1.to_bits(), "height");
    }

    #[test]
    fn ascii_metrics_follow_font_replacement_at_the_same_address() {
        let parse = |bytes: &[u8]| {
            fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap()
        };
        let mut font = Box::new(parse(include_bytes!(
            "../assets/test-fonts/Arimo-Regular.ttf"
        )));
        let replacement = parse(include_bytes!("../assets/test-fonts/Cousine-Regular.ttf"));
        assert_eq!(font.units_per_em(), replacement.units_per_em());
        let size = 32.0;
        let old_address = font.as_ref() as *const fontdue::Font;
        let old_advance = char_advance('A', size, &font);
        let old_vertical = glyph_vertical_extent('A', size, &font);
        let expected_advance = replacement.metrics('A', size).advance_width;
        let expected_vertical = uncached_glyph_vertical_extent('A', size, &replacement);
        assert_ne!(old_advance, expected_advance);
        assert_ne!(old_vertical, expected_vertical);

        *font = replacement;
        assert_eq!(old_address, font.as_ref() as *const fontdue::Font);
        assert_eq!(char_advance('A', size, &font), expected_advance);
        assert_eq!(glyph_vertical_extent('A', size, &font), expected_vertical);
        // A warm repeat must retain the same metrics too.
        assert_eq!(char_advance('A', size, &font), expected_advance);
        assert_eq!(glyph_vertical_extent('A', size, &font), expected_vertical);
    }

    #[test]
    fn glyph_metric_keys_include_font_settings_and_size() {
        let font = inter_font();
        let clone = font.clone();
        let key = GlyphMetricKey::new(&font, 16.0);
        assert_eq!(key, GlyphMetricKey::new(&clone, 16.0));
        assert_ne!(key, GlyphMetricKey::new(&font, 24.0));
        for settings in [
            fontdue::FontSettings {
                scale: 80.0,
                ..fontdue::FontSettings::default()
            },
            fontdue::FontSettings {
                load_substitutions: false,
                ..fontdue::FontSettings::default()
            },
        ] {
            let variant = fontdue::Font::from_bytes(
                include_bytes!("../assets/Inter-Regular.ttf") as &[u8],
                settings,
            )
            .unwrap();
            assert_eq!(font.file_hash(), variant.file_hash());
            assert_eq!(variant.settings(), settings);
            assert_ne!(key, GlyphMetricKey::new(&variant, 16.0));
        }
    }

    #[test]
    fn single_line_fast_path_matches_wrapping_measure() {
        let font = inter_font();
        let mut style = {
            let mut __style = Style::default();
            __style.font_size = 14.0;
            __style
        };
        style.padding.top = w3cos_std::style::Spacing::Px(4.0);
        style.padding.right = w3cos_std::style::Spacing::Px(4.0);
        style.padding.bottom = w3cos_std::style::Spacing::Px(4.0);
        style.padding.left = w3cos_std::style::Spacing::Px(4.0);
        style.set_min_width(w3cos_std::style::Dimension::Px(8.0));

        for white_space in [WhiteSpace::Normal, WhiteSpace::NoWrap] {
            style.set_white_space(white_space);
            for (text, width) in [
                ("Item 12", 360.0),
                ("Item 12", 80.0),
                ("", 360.0),
                ("abc", 40.0),
                ("a b c d e f", 200.0),
            ] {
                let slow = text_intrinsic_size_font_slow(text, &style, width, &font);
                let fast = fast_text_intrinsic_size(text, &style, width, &font);
                if let Some(fast) = fast {
                    assert_same_size(fast, slow);
                }
                assert_same_size(text_intrinsic_size_font(text, &style, width, &font), slow);
                let slow_height = wrapped_block_height_font_slow(text, width, &style, &font);
                if let Some(fast_height) = fast_wrapped_block_height(text, width, &style, &font) {
                    assert_eq!(fast_height.to_bits(), slow_height.to_bits());
                }
                assert_eq!(
                    wrapped_block_height_font(text, width, &style, &font).to_bits(),
                    slow_height.to_bits()
                );
            }
        }

        style.set_white_space(WhiteSpace::Normal);
        let narrow = "Item 12 Item 12 Item 12 Item 12";
        assert!(fast_text_intrinsic_size(narrow, &style, 40.0, &font).is_none());
        let wrapped = text_intrinsic_size_font_slow(narrow, &style, 40.0, &font);
        let unwrapped = text_intrinsic_size_font_slow("Item", &style, 400.0, &font);
        assert!(wrapped.1 > unwrapped.1);

        style.set_line_height_computed_px(Some(20.0));
        let authored = text_intrinsic_size_font_slow("Item 3", &style, 360.0, &font);
        assert_same_size(
            fast_text_intrinsic_size("Item 3", &style, 360.0, &font).unwrap(),
            authored,
        );

        style.set_line_height_computed_px(None);
        style.set_white_space(WhiteSpace::Normal);
        for text in [" Item", "Item ", "Item  2", "a\nb", "你好", "pre\t"] {
            assert!(
                fast_text_intrinsic_size(text, &style, 360.0, &font).is_none(),
                "{text}"
            );
            assert!(
                fast_wrapped_block_height(text, 360.0, &style, &font).is_none(),
                "{text}"
            );
        }
        style.set_white_space(WhiteSpace::Pre);
        assert!(fast_text_intrinsic_size("Item 1", &style, 360.0, &font).is_none());
    }

    #[test]
    fn paragraph_width_estimate_keeps_every_break() {
        // A run width with contextual shaping at the cuts: a line loses 3px
        // when it ends in 'o' (a kerning pair) and gains 2px when it starts
        // in 'W'.
        let run_width = |line: &str| {
            let mut width = line.chars().count() as f32 * 10.0;
            if line.ends_with('o') {
                width -= 3.0;
            }
            if line.starts_with('W') {
                width += 2.0;
            }
            width
        };
        let text = "Wo Wo Wooo oWo Wo foo bar Wo baz quux Woo Wo";
        let mut estimate = |prepared: &str| {
            let clusters: Vec<(usize, f32)> =
                prepared.char_indices().map(|(at, _)| (at, 10.0)).collect();
            ParagraphWidths::new(&clusters, prepared.len(), 10.0)
        };
        for width in [25.0, 39.0, 40.0, 41.0, 57.0, 60.0, 97.0, 140.0] {
            let plain = wrap_greedy_with_line_width(
                text,
                1,
                false,
                crate::line_break::BreakMode::default(),
                |_| width,
                run_width,
            );
            let estimated = wrap_greedy_with_line_width_estimated(
                text,
                1,
                false,
                crate::line_break::BreakMode::default(),
                |_| width,
                run_width,
                Some(&mut estimate),
            );
            assert_eq!(plain, estimated, "width {width}");
        }
    }

    /// `W3COS_WRAP_FIT_ESTIMATE`: the one-line check read from the
    /// paragraph shaping keeps every break, and skips shaping the whole
    /// text on its own when the answer is clear.
    #[test]
    fn wrap_fit_estimate_keeps_every_break() {
        struct Off;
        impl Drop for Off {
            fn drop(&mut self) {
                WRAP_FIT_ESTIMATE_OVERRIDE.with(|m| m.set(None));
            }
        }
        let _off = Off;
        let text = "Wo Wo Wooo oWo Wo foo bar Wo baz quux Woo Wo";
        let mut estimate = |prepared: &str| {
            let clusters: Vec<(usize, f32)> =
                prepared.char_indices().map(|(at, _)| (at, 10.0)).collect();
            ParagraphWidths::new(&clusters, prepared.len(), 10.0)
        };
        for mode in [2u8, 1] {
            WRAP_FIT_ESTIMATE_OVERRIDE.with(|m| m.set(Some(mode)));
            WRAP_FIT_ESTIMATE_HITS.with(|n| n.set(0));
            for width in [25.0, 40.0, 97.0, 140.0, 430.0, 438.0, 440.0, 445.0, 600.0] {
                let run_width = |line: &str| {
                    let mut width = line.chars().count() as f32 * 10.0;
                    if line.ends_with('o') {
                        width -= 3.0;
                    }
                    if line.starts_with('W') {
                        width += 2.0;
                    }
                    width
                };
                WRAP_FIT_ESTIMATE_OVERRIDE.with(|m| m.set(Some(0)));
                let plain = wrap_greedy_with_line_width_estimated(
                    text,
                    1,
                    false,
                    crate::line_break::BreakMode::default(),
                    |_| width,
                    run_width,
                    Some(&mut estimate),
                );
                WRAP_FIT_ESTIMATE_OVERRIDE.with(|m| m.set(Some(mode)));
                let whole = std::cell::Cell::new(0);
                let counted = |line: &str| {
                    if line == text {
                        whole.set(whole.get() + 1);
                    }
                    run_width(line)
                };
                let estimated = wrap_greedy_with_line_width_estimated(
                    text,
                    1,
                    false,
                    crate::line_break::BreakMode::default(),
                    |_| width,
                    counted,
                    Some(&mut estimate),
                );
                assert_eq!(plain, estimated, "mode {mode} width {width}");
                if mode == 1 && (width < 400.0 || width > 450.0) {
                    assert_eq!(whole.get(), 0, "width {width}: shaped the whole text");
                }
            }
            assert!(WRAP_FIT_ESTIMATE_HITS.with(std::cell::Cell::get) > 0);
        }
        assert_eq!(WRAP_FIT_ESTIMATE_MISMATCHES.with(std::cell::Cell::get), 0);
    }

    /// `W3COS_PARAGRAPH_INDEX`: the byte index answers like the searches.
    #[test]
    fn paragraph_index_matches_the_search() {
        struct Off;
        impl Drop for Off {
            fn drop(&mut self) {
                PARAGRAPH_INDEX_OVERRIDE.with(|m| m.set(None));
            }
        }
        let _off = Off;
        let clusters = [(0, 10.0), (1, 10.0), (4, 7.5), (5, 3.0), (9, 1.0)];
        PARAGRAPH_INDEX_OVERRIDE.with(|m| m.set(Some(0)));
        let plain = ParagraphWidths::new(&clusters, 11, 2.0).unwrap();
        for mode in [2u8, 1] {
            PARAGRAPH_INDEX_OVERRIDE.with(|m| m.set(Some(mode)));
            let indexed = ParagraphWidths::new(&clusters, 11, 2.0).unwrap();
            assert!(indexed.by_byte.is_some());
            for byte in 0..=11 {
                assert_eq!(
                    indexed.advance_before(byte).to_bits(),
                    plain.advance_before(byte).to_bits(),
                    "byte {byte}"
                );
                assert_eq!(
                    indexed.is_cluster_boundary(byte),
                    plain.is_cluster_boundary(byte),
                    "byte {byte}"
                );
                for end in byte..=11 {
                    for available in [5.0, 20.0, 40.0] {
                        assert_eq!(
                            indexed.certainly_fits(byte, end, available),
                            plain.certainly_fits(byte, end, available)
                        );
                    }
                }
            }
        }
        assert_eq!(PARAGRAPH_INDEX_MISMATCHES.with(std::cell::Cell::get), 0);
    }

    #[test]
    fn paragraph_width_estimate_never_cuts_a_cluster() {
        // "e" + combining acute shaped as one cluster.
        let widths = ParagraphWidths::new(&[(0, 10.0), (1, 10.0), (4, 10.0)], 5, 0.0).unwrap();
        assert!(widths.certainly_fits(0, 4, 100.0));
        assert!(!widths.certainly_fits(0, 2, 100.0));
        assert!(widths.certainly_fits(1, 5, 100.0));
        assert!(!widths.certainly_fits(0, 5, 30.0));
        assert!(ParagraphWidths::new(&[(1, 1.0), (0, 1.0)], 2, 0.0).is_none());
    }

    fn reference_char_advance(ch: char, font_size: f32, font: &fontdue::Font) -> f32 {
        // Pre-optimization `char_advance`, kept verbatim as an oracle.
        if is_non_rendering_format_character(ch) {
            return 0.0;
        }
        let ch = font_glyph_character(ch);
        let fallback = if font.chars().contains_key(&ch) {
            None
        } else {
            crate::font_face::parsed_fallback(ch)
        };
        let font = fallback.as_deref().unwrap_or(font);
        if !font.chars().contains_key(&ch) {
            return estimated_char_width(ch, font_size);
        }
        let advance = font.metrics(ch, font_size).advance_width;
        let advance = if advance > 0.0 {
            advance
        } else {
            estimated_char_width(ch, font_size)
        };
        snapped_glyph_advance(ch, advance, font_size)
    }

    #[test]
    fn char_advance_ascii_fast_path_matches_reference_across_fonts() {
        let parse = |bytes: &[u8]| {
            fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).unwrap()
        };
        let fonts = [
            inter_font(),
            parse(include_bytes!("../assets/test-fonts/Arimo-Regular.ttf")),
            parse(include_bytes!("../assets/test-fonts/Cousine-Regular.ttf")),
            parse(include_bytes!("../assets/CJK-Subset.ttf")),
        ];
        let chars: Vec<char> = (0u32..0x300)
            .filter_map(char::from_u32)
            .chain(['\u{200b}', '\u{feff}', '\u{200e}', '\u{4e2d}', '\u{ff21}'])
            .collect();
        for size in [12.0f32, 16.0, 32.0] {
            for font in &fonts {
                // Cold and warm passes, alternating fonts so the single-slot
                // cache is repeatedly replaced.
                for _ in 0..2 {
                    for &ch in &chars {
                        let expected = reference_char_advance(ch, size, font);
                        let actual = char_advance(ch, size, font);
                        assert_eq!(
                            actual.to_bits(),
                            expected.to_bits(),
                            "char {ch:?} size {size}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn measure_text_width_font_matches_per_char_advance() {
        let cjk = fontdue::Font::from_bytes(
            include_bytes!("../assets/CJK-Subset.ttf") as &[u8],
            fontdue::FontSettings::default(),
        )
        .unwrap();
        let inter = inter_font();
        let samples = [
            "",
            "Hello, world! 0123",
            "a\u{200b}b\u{feff}c",
            "nbsp\u{00a0}space",
            "ASCII then \u{4e2d}\u{6587} mixed",
            "\t\n control",
        ];
        for font in [&inter, &cjk] {
            for text in samples {
                for size in [14.0f32, 20.0] {
                    let measured = measure_text_width_font(text, size, font);
                    let per_char: f32 = text.chars().map(|ch| char_advance(ch, size, font)).sum();
                    let reference: f32 = text
                        .chars()
                        .map(|ch| reference_char_advance(ch, size, font))
                        .sum();
                    assert_eq!(measured.to_bits(), per_char.to_bits(), "{text:?}");
                    assert_eq!(measured.to_bits(), reference.to_bits(), "{text:?}");
                }
            }
        }
        // Non-rendering format characters contribute nothing.
        assert_eq!(char_advance('\u{200b}', 20.0, &inter), 0.0);
        assert_eq!(
            measure_text_width_font("ab\u{200b}", 20.0, &inter).to_bits(),
            measure_text_width_font("ab", 20.0, &inter).to_bits()
        );
    }
}
