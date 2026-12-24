//! Source fragment boundaries retained through anonymous text coalescing.
use crate::Style;

pub const FRAGMENT_ENDS: &str = "--w3cos-internal-text-fragment-ends";
pub const SOURCE_RUN: &str = "--w3cos-internal-text-source-run";

/// Authored text-run identity previously stamped into [`Style`] custom
/// properties. Readers still accept a leftover style marker so tests and
/// older component trees keep shaping the same way.
pub fn source_run_from_style(style: &Style) -> Option<&str> {
    style
        .custom_properties()
        .as_ref()
        .and_then(|properties| properties.get(SOURCE_RUN))
}

/// Move a style-stamped source-run marker onto the component node.
pub fn take_source_run_from_style(style: &mut Style) -> Option<std::sync::Arc<str>> {
    let value = source_run_from_style(style).map(std::sync::Arc::<str>::from)?;
    if let Some(properties) = style.custom_properties_mut().as_mut() {
        properties.remove_shared(SOURCE_RUN);
        if properties.is_empty() {
            style.set_custom_properties(None);
        }
    }
    Some(value)
}

pub const DECORATION_COLOR: &str = "--w3cos-internal-text-decoration-color";
pub const CSSOM_OWNER_RANGES: &str = "--w3cos-internal-cssom-owner-ranges";
pub const CSSOM_BOX_OWNERS: &str = "--w3cos-internal-cssom-box-owners";

/// UTF-8 byte ranges within a coalesced text run that still belong to a
/// dissolved source inline. The text fingerprint rejects inherited metadata
/// after any lowering pass that replaces the content.
pub fn cssom_owner_ranges(text: &str, style: &Style) -> Vec<(u32, usize, usize)> {
    let Some(value) = style
        .custom_properties()
        .as_ref()
        .and_then(|properties| properties.get(CSSOM_OWNER_RANGES))
    else {
        return Vec::new();
    };
    let Some((hash, records)) = value.split_once(':') else {
        return Vec::new();
    };
    if u64::from_str_radix(hash, 16).ok() != Some(fingerprint(text)) {
        return Vec::new();
    }
    records
        .split(';')
        .filter_map(|record| {
            let mut fields = record.split(',');
            let owner = fields.next()?.parse().ok()?;
            let start = fields.next()?.parse().ok()?;
            let end = fields.next()?.parse().ok()?;
            if fields.next().is_some()
                || start >= end
                || end > text.len()
                || !text.is_char_boundary(start)
                || !text.is_char_boundary(end)
            {
                return None;
            }
            Some((owner, start, end))
        })
        .collect()
}

pub fn set_cssom_owner_ranges(style: &mut Style, text: &str, ranges: &[(u32, usize, usize)]) {
    // Write only what changes: the map is usually shared with the parent's
    // (large) theme map, and every write unshares (clones) it. An unchanged
    // value, or removing an absent key, keeps it shared; a changed value is
    // one overwrite instead of a remove plus an insert.
    let properties = style
        .custom_properties_mut()
        .get_or_insert_with(Default::default);
    match cssom_owner_ranges_value(text, ranges) {
        Some(value) => properties.insert_shared(CSSOM_OWNER_RANGES, &value),
        None => properties.remove_shared(CSSOM_OWNER_RANGES),
    }
}

/// The `CSSOM_OWNER_RANGES` value `set_cssom_owner_ranges` stores, if any.
fn cssom_owner_ranges_value(text: &str, ranges: &[(u32, usize, usize)]) -> Option<String> {
    let records = ranges
        .iter()
        .filter(|(_, start, end)| {
            *start < *end
                && *end <= text.len()
                && text.is_char_boundary(*start)
                && text.is_char_boundary(*end)
        })
        .map(|(owner, start, end)| format!("{owner},{start},{end}"))
        .collect::<Vec<_>>();
    (!records.is_empty()).then(|| format!("{:x}:{}", fingerprint(text), records.join(";")))
}

pub fn cssom_box_owners(style: &Style) -> Vec<u32> {
    style
        .custom_properties()
        .as_ref()
        .and_then(|properties| properties.get(CSSOM_BOX_OWNERS))
        .into_iter()
        .flat_map(|value| value.split(','))
        .filter_map(|owner| owner.parse().ok())
        .collect()
}

pub fn append_cssom_box_owner(style: &mut Style, owner: u32) {
    let properties = style
        .custom_properties_mut()
        .get_or_insert_with(Default::default);
    let mut owners = properties
        .get(CSSOM_BOX_OWNERS)
        .unwrap_or_default()
        .to_string();
    if owners
        .split(',')
        .filter_map(|value| value.parse::<u32>().ok())
        .any(|candidate| candidate == owner)
    {
        return;
    }
    if !owners.is_empty() {
        owners.push(',');
    }
    owners.push_str(&owner.to_string());
    properties.insert(CSSOM_BOX_OWNERS.into(), owners);
}

/// Anonymous text paints its decorating element's used properties; CSS
/// element boxes still do not inherit these properties by default.
pub fn copy_used_decoration(style: &mut Style, owner: &Style) {
    // Every write to the inherited group goes through `Arc::make_mut`, which
    // unshares it even when the value does not change. A text run usually
    // already carries its parent's decoration, so only write what differs:
    // otherwise each lowered text node would hold its own copy of an
    // inherited group (and custom-property map) equal to its siblings',
    // and later style sharing would compare them deeply.
    let decoration = owner.text_decoration();
    if style.text_decoration() != decoration {
        style.set_text_decoration(decoration);
    }
    let current = style
        .custom_properties()
        .as_ref()
        .and_then(|p| p.get(DECORATION_COLOR));
    let value = owner
        .custom_properties()
        .as_ref()
        .and_then(|p| p.get(DECORATION_COLOR));
    if current == value {
        return;
    }
    if let Some(value) = value {
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(DECORATION_COLOR.into(), value.to_string());
    } else if let Some(properties) = style.custom_properties_mut().as_mut() {
        properties.remove(DECORATION_COLOR);
    }
}

/// Explicit hyphens stay on the preceding line; following glue suppresses
/// their break opportunity. DOM fragments and font wrapping share this rule.
pub fn explicit_hyphen_break_end(text: &str, index: usize) -> Option<usize> {
    let character = text.get(index..)?.chars().next()?;
    if !matches!(character, '-' | '\u{2010}') {
        return None;
    }
    let end = index + character.len_utf8();
    text[end..]
        .chars()
        .next()
        .filter(|next| !matches!(next, '\u{00a0}' | '\u{202f}' | '\u{2060}' | '\u{feff}'))
        .map(|_| end)
}

const DECORATION_COUNT: &str = "--w3cos-internal-decoration-owner-count";
const DECORATION_OWNER: &str = "--w3cos-internal-decoration-owner-";

/// A dissolved split-inline owner is paint metadata, not CSS inheritance.
/// Keep family text after the first newline, so commas/quotes in family names
/// are never interpreted as numeric record separators. No new wire fields.
pub fn prepend_decoration_owner(style: &mut Style, owner: &Style) {
    use crate::style::{FontStyle, FontVariant, TextDecoration};
    let line = match owner.text_decoration() {
        TextDecoration::None => return,
        TextDecoration::Underline => "u",
        TextDecoration::Overline => "o",
        TextDecoration::LineThrough => "s",
    };
    let font_style = match owner.font_style {
        FontStyle::Normal => "n",
        FontStyle::Italic => "i",
        FontStyle::Oblique => "o",
    };
    let p = style
        .custom_properties_mut()
        .get_or_insert_with(Default::default);
    let count = p
        .get(DECORATION_COUNT)
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(p.len());
    for index in (0..count).rev() {
        if let Some(value) = p.remove(&format!("{DECORATION_OWNER}{index}")) {
            p.insert(
                format!("{DECORATION_OWNER}{}", index + 1),
                value.to_string(),
            );
        }
    }
    let variant = if owner.font_variant() == FontVariant::SmallCaps {
        ",s"
    } else {
        ""
    };
    let decoration_color = owner
        .custom_properties()
        .as_ref()
        .and_then(|p| p.get(DECORATION_COLOR))
        .and_then(|value| crate::Color::from_css(value))
        .map(|color| {
            format!(
                ",c#{:02x}{:02x}{:02x}{:02x}",
                color.r, color.g, color.b, color.a
            )
        })
        .unwrap_or_default();
    p.insert(
        format!("{DECORATION_OWNER}0"),
        format!(
            "{line},{},{},{font_style},{},{},{},{},{}{variant}{decoration_color}\n{}",
            owner.font_size,
            owner.font_weight,
            owner.color.r,
            owner.color.g,
            owner.color.b,
            owner.color.a,
            u8::from(owner.font_family.is_some()),
            owner.font_family.as_deref().unwrap_or("")
        ),
    );
    p.insert(DECORATION_COUNT.into(), (count + 1).to_string());
}

pub fn decoration_owners(style: &Style) -> Vec<Style> {
    use crate::style::{FontStyle, FontVariant, TextDecoration};
    let Some(p) = &style.custom_properties() else {
        return Vec::new();
    };
    let count = p
        .get(DECORATION_COUNT)
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0)
        .min(p.len());
    (0..count)
        .filter_map(|index| {
            let (record, family) = p
                .get(&format!("{DECORATION_OWNER}{index}"))?
                .split_once('\n')?;
            let mut parts = record.split(',').collect::<Vec<_>>();
            let decoration_color = parts
                .last()
                .and_then(|part| part.strip_prefix("c#"))
                .and_then(|hex| crate::Color::from_css(&format!("#{hex}")));
            if decoration_color.is_some() {
                parts.pop();
            }
            if !matches!(parts.len(), 9 | 10) {
                return None;
            }
            let text_decoration = match parts[0] {
                "u" => TextDecoration::Underline,
                "o" => TextDecoration::Overline,
                "s" => TextDecoration::LineThrough,
                _ => return None,
            };
            let font_style = match parts[3] {
                "n" => FontStyle::Normal,
                "i" => FontStyle::Italic,
                "o" => FontStyle::Oblique,
                _ => return None,
            };
            let font_variant = match parts.get(9).copied() {
                None => FontVariant::Normal,
                Some("s") => FontVariant::SmallCaps,
                _ => return None,
            };
            let font_size: f32 = parts[1].parse().ok()?;
            if !font_size.is_finite() || font_size <= 0.0 {
                return None;
            }
            Some({
                let mut __style = Style::default();
                __style.set_text_decoration(text_decoration);
                __style.font_size = font_size;
                __style.font_weight = parts[2].parse().ok()?;
                __style.font_style = font_style;
                __style.set_font_variant(font_variant);
                __style.color = crate::Color::rgba(
                    parts[4].parse().ok()?,
                    parts[5].parse().ok()?,
                    parts[6].parse().ok()?,
                    parts[7].parse().ok()?,
                );
                __style.font_family = match parts[8] {
                    "0" => None,
                    "1" => Some(family.into()),
                    _ => return None,
                };
                __style.set_custom_properties(decoration_color.map(|color| {
                    crate::style::CustomProperties::from_iter([(
                        DECORATION_COLOR.into(),
                        format!(
                            "#{:02x}{:02x}{:02x}{:02x}",
                            color.r, color.g, color.b, color.a
                        ),
                    )])
                }));
                __style
            })
        })
        .collect()
}

pub fn metadata_cache_key(style: &Style) -> u64 {
    style.custom_properties().as_ref().map_or(0, |properties| {
        [FRAGMENT_ENDS, CSSOM_OWNER_RANGES]
            .into_iter()
            .filter_map(|key| properties.get(key))
            .fold(0, |hash, value| hash ^ fingerprint(value).rotate_left(1))
    })
}

fn fingerprint(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

/// Ignore inherited/stale metadata when a lowering pass replaced the text.
/// These offsets are UTF-8 byte ends, never glyph or character indices.
pub fn fragment_ends(text: &str, style: &Style) -> Option<Vec<usize>> {
    let value = style.custom_properties().as_ref()?.get(FRAGMENT_ENDS)?;
    let (hash, ends) = value.split_once(':')?;
    if u64::from_str_radix(hash, 16).ok()? != fingerprint(text) {
        return None;
    }
    let ends = ends
        .split(',')
        .map(str::parse)
        .collect::<Result<Vec<usize>, _>>()
        .ok()?;
    if ends.last().copied() != Some(text.len())
        || ends.first().copied()? == 0
        || ends.windows(2).any(|pair| pair[0] >= pair[1])
        || ends.iter().any(|end| !text.is_char_boundary(*end))
    {
        return None;
    }
    Some(ends)
}

pub fn append_fragment_ends(output: &mut Vec<usize>, offset: usize, text: &str, style: &Style) {
    if text.is_empty() {
        return;
    }
    output.extend(
        fragment_ends(text, style)
            .unwrap_or_else(|| vec![text.len()])
            .into_iter()
            .map(|end| offset + end),
    );
}

/// Generated word/space pieces still belong to their one original text run.
/// Rejoining them must not manufacture a new CSS inline shaping boundary.
pub fn append_source_fragment_ends(
    output: &mut Vec<usize>,
    offset: usize,
    text: &str,
    style: &Style,
    previous_source: &mut Option<String>,
) {
    if text.is_empty() {
        return;
    }
    append_source_fragment_ends_for_run(
        output,
        offset,
        text,
        style,
        source_run_from_style(style),
        previous_source,
    );
}

/// Same as [`append_source_fragment_ends`], with the source-run identity
/// supplied by the component node rather than the style map.
pub fn append_source_fragment_ends_for_run(
    output: &mut Vec<usize>,
    offset: usize,
    text: &str,
    style: &Style,
    source: Option<&str>,
    previous_source: &mut Option<String>,
) {
    if text.is_empty() {
        return;
    }
    let source = source
        .map(str::to_string)
        .or_else(|| source_run_from_style(style).map(str::to_string));
    if source.is_some() && source == *previous_source && output.last().copied() == Some(offset) {
        output.pop();
    }
    append_fragment_ends(output, offset, text, style);
    *previous_source = source;
}

pub fn set_fragment_ends(style: &mut Style, text: &str, ends: &[usize]) {
    // As in set_cssom_owner_ranges: no write unless the value changes, so a
    // shared theme map is not cloned just to remove and re-add the same key.
    let properties = style
        .custom_properties_mut()
        .get_or_insert_with(Default::default);
    match fragment_ends_value(text, ends) {
        Some(value) => {
            properties.remove_shared(SOURCE_RUN);
            properties.insert_shared(FRAGMENT_ENDS, &value);
        }
        None => properties.remove_shared(FRAGMENT_ENDS),
    }
}

/// The `FRAGMENT_ENDS` value `set_fragment_ends` stores, if any.
fn fragment_ends_value(text: &str, ends: &[usize]) -> Option<String> {
    let ends = canonical_fragment_ends(text, ends)?;
    let offsets = ends
        .iter()
        .map(usize::to_string)
        .collect::<Vec<_>>()
        .join(",");
    Some(format!("{:x}:{offsets}", fingerprint(text)))
}

/// The ends `set_fragment_ends` records for `text`: what `fragment_ends`
/// then returns. `None` when there is at most one end (nothing is stored).
fn canonical_fragment_ends(text: &str, ends: &[usize]) -> Option<Vec<usize>> {
    let mut ends = ends
        .iter()
        .copied()
        .filter(|end| *end > 0 && *end <= text.len() && text.is_char_boundary(*end))
        .collect::<Vec<_>>();
    ends.sort_unstable();
    ends.dedup();
    if ends.last().copied() != Some(text.len()) && !text.is_empty() {
        ends.push(text.len());
    }
    (ends.len() > 1).then_some(ends)
}

/// True when restamping `style` for `text` with `set_fragment_ends(.., ends)`
/// and `set_cssom_owner_ranges(.., ranges)` changes nothing a reader of that
/// text sees: `fragment_ends(text, ..)` returns the same ends (a value stamped
/// for another text already reads as absent), and the owner ranges and
/// source-run marker are stored unchanged.
pub fn line_metadata_reads_unchanged(
    style: &Style,
    text: &str,
    ends: &[usize],
    ranges: &[(u32, usize, usize)],
) -> bool {
    let get = |key: &str| {
        style
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get(key))
    };
    let ends = canonical_fragment_ends(text, ends);
    (ends.is_none() || get(SOURCE_RUN).is_none())
        && fragment_ends(text, style) == ends
        && get(CSSOM_OWNER_RANGES) == cssom_owner_ranges_value(text, ranges).as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_metadata_reads_unchanged_matches_restamped_style() {
        let text = "one two";
        let mut stale = Style::default();
        set_fragment_ends(&mut stale, "other text", &[5, 10]);
        assert!(line_metadata_reads_unchanged(
            &stale,
            text,
            &[text.len()],
            &[]
        ));
        let mut restamped = stale.clone();
        set_fragment_ends(&mut restamped, text, &[text.len()]);
        assert_eq!(fragment_ends(text, &stale), fragment_ends(text, &restamped));

        let mut own = Style::default();
        set_fragment_ends(&mut own, text, &[3, 7]);
        assert!(line_metadata_reads_unchanged(&own, text, &[3, 7], &[]));
        assert!(!line_metadata_reads_unchanged(&own, text, &[7], &[]));
        assert!(!line_metadata_reads_unchanged(
            &Style::default(),
            text,
            &[3, 7],
            &[]
        ));
        own.custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(SOURCE_RUN.into(), "1".into());
        assert!(!line_metadata_reads_unchanged(&own, text, &[3, 7], &[]));

        let mut owned = Style::default();
        set_cssom_owner_ranges(&mut owned, text, &[(4, 0, 3)]);
        assert!(line_metadata_reads_unchanged(
            &owned,
            text,
            &[text.len()],
            &[(4, 0, 3)]
        ));
        assert!(!line_metadata_reads_unchanged(
            &owned,
            text,
            &[text.len()],
            &[]
        ));
    }

    #[test]
    fn rewriting_unchanged_run_metadata_keeps_a_shared_map_shared() {
        let mut theme = crate::style::CustomProperties::from_iter(
            (0..64).map(|i| (format!("--theme-{i}"), i.to_string())),
        );
        let text = "hello world";
        let mut seed = {
            let mut __style = Style::default();
            __style.set_custom_properties(Some(theme.clone()));
            __style
        };
        set_cssom_owner_ranges(&mut seed, text, &[(7, 0, 5)]);
        set_fragment_ends(&mut seed, text, &[5]);
        theme = seed.custom_properties().clone().unwrap();

        let before = crate::custom_properties::map_clone_count();
        for _ in 0..16 {
            let mut style = {
                let mut __style = Style::default();
                __style.set_custom_properties(Some(theme.clone()));
                __style
            };
            set_cssom_owner_ranges(&mut style, text, &[(7, 0, 5)]);
            set_fragment_ends(&mut style, text, &[5]);
            assert_eq!(style.custom_properties().as_ref(), Some(&theme));
        }
        assert_eq!(
            crate::custom_properties::map_clone_count(),
            before,
            "unchanged owner ranges / fragment ends must not unshare the map"
        );

        // A real change still writes, and an empty set still clears.
        let mut style = {
            let mut __style = Style::default();
            __style.set_custom_properties(Some(theme.clone()));
            __style
        };
        set_cssom_owner_ranges(&mut style, text, &[]);
        set_fragment_ends(&mut style, text, &[]);
        assert!(cssom_owner_ranges(text, &style).is_empty());
        assert!(fragment_ends(text, &style).is_none());
        set_cssom_owner_ranges(&mut style, text, &[(9, 6, 11)]);
        assert_eq!(cssom_owner_ranges(text, &style), vec![(9, 6, 11)]);
    }

    #[test]
    fn unchanged_used_decoration_keeps_the_shared_inherited_group() {
        use std::sync::Arc;
        let mut owner = Style::default();
        owner.set_text_decoration(crate::style::TextDecoration::Underline);
        owner.set_custom_properties(Some(crate::style::CustomProperties::from_iter([(
            "--theme".to_string(),
            "dark".to_string(),
        )])));
        // A text node starts from its parent's computed style, so it shares
        // the parent's inherited group and custom-property map.
        let mut text = owner.clone();
        assert!(Arc::ptr_eq(&text.inherited, &owner.inherited));
        copy_used_decoration(&mut text, &owner);
        assert!(
            Arc::ptr_eq(&text.inherited, &owner.inherited),
            "a no-op decoration copy must not unshare the inherited group"
        );
        assert_eq!(text, owner);

        // Copying the same decoration onto a separately built but equal
        // style leaves its groups untouched as well.
        let mut separate = owner.clone();
        separate.inherited = Arc::new((*owner.inherited).clone());
        let separate_inherited = Arc::clone(&separate.inherited);
        copy_used_decoration(&mut separate, &owner);
        assert!(Arc::ptr_eq(&separate.inherited, &separate_inherited));
        assert_eq!(separate, owner);

        // Idempotent: copying twice changes nothing.
        copy_used_decoration(&mut text, &owner);
        assert!(Arc::ptr_eq(&text.inherited, &owner.inherited));
    }

    #[test]
    fn changed_used_decoration_is_copied_without_touching_the_owner() {
        use std::sync::Arc;
        let mut owner = Style::default();
        owner.set_text_decoration(crate::style::TextDecoration::Underline);
        owner.set_custom_properties(Some(crate::style::CustomProperties::from_iter([
            (DECORATION_COLOR.into(), "rgb(1, 2, 3)".into()),
            ("--theme".to_string(), "dark".to_string()),
        ])));
        let owner_before = owner.clone();

        // Different decoration and decoration color: both are copied, and
        // the owner keeps its own group.
        let mut text = Style::default();
        copy_used_decoration(&mut text, &owner);
        assert_eq!(
            text.text_decoration(),
            crate::style::TextDecoration::Underline
        );
        assert_eq!(
            text.custom_properties()
                .as_ref()
                .unwrap()
                .get(DECORATION_COLOR),
            Some("rgb(1, 2, 3)")
        );
        assert_eq!(owner, owner_before);

        // Same decoration, but the text carries a stale decoration color the
        // owner does not have: only that marker is removed.
        let mut plain_owner = Style::default();
        plain_owner.set_custom_properties(Some(crate::style::CustomProperties::from_iter([(
            "--theme".to_string(),
            "dark".to_string(),
        )])));
        let mut stale = plain_owner.clone();
        stale
            .custom_properties_mut()
            .as_mut()
            .unwrap()
            .insert(DECORATION_COLOR.into(), "red".into());
        copy_used_decoration(&mut stale, &plain_owner);
        assert_eq!(stale.custom_properties(), plain_owner.custom_properties());
        assert!(!Arc::ptr_eq(&stale.inherited, &plain_owner.inherited));

        // Same decoration color, different decoration line.
        let mut line_only = owner.clone();
        line_only.set_text_decoration(crate::style::TextDecoration::None);
        copy_used_decoration(&mut line_only, &owner);
        assert_eq!(line_only, owner);

        // Owner without custom properties at all, text without either.
        let bare_owner = Style::default();
        let mut bare = Style::default();
        let bare_inherited = Arc::clone(&bare.inherited);
        copy_used_decoration(&mut bare, &bare_owner);
        assert!(Arc::ptr_eq(&bare.inherited, &bare_inherited));
        assert_eq!(bare, bare_owner);
    }

    #[test]
    fn explicit_decoration_color_survives_used_text_and_owner_snapshots() {
        let owner = {
            let mut __style = Style::default();
            __style.color = crate::Color::rgb(0, 128, 0);
            __style.set_text_decoration(crate::style::TextDecoration::Underline);
            __style.set_font_variant(crate::style::FontVariant::SmallCaps);
            __style.set_custom_properties(Some(crate::style::CustomProperties::from_iter([(
                DECORATION_COLOR.into(),
                "rgba(37, 99, 211, 0.5)".into(),
            )])));
            __style
        };
        let mut text = {
            let mut __style = Style::default();
            __style.color = crate::Color::BLACK;
            __style
        };
        copy_used_decoration(&mut text, &owner);
        assert_eq!(text.text_decoration(), owner.text_decoration());
        assert_eq!(text.color, crate::Color::BLACK);
        assert_eq!(
            text.custom_properties()
                .as_ref()
                .unwrap()
                .get(DECORATION_COLOR),
            owner
                .custom_properties()
                .as_ref()
                .unwrap()
                .get(DECORATION_COLOR)
        );
        prepend_decoration_owner(&mut text, &owner);
        let snapshots = decoration_owners(&text);
        assert_eq!(snapshots.len(), 1);
        assert_eq!(snapshots[0].color, owner.color);
        assert_eq!(snapshots[0].font_variant(), owner.font_variant());
        let value = snapshots[0]
            .custom_properties()
            .as_ref()
            .unwrap()
            .get(DECORATION_COLOR)
            .unwrap();
        assert_eq!(
            crate::Color::from_css(value),
            crate::Color::from_css("rgba(37, 99, 211, 0.5)")
        );
        copy_used_decoration(&mut text, &Style::default());
        assert!(
            !text
                .custom_properties()
                .as_ref()
                .unwrap()
                .contains_key(DECORATION_COLOR)
        );
    }

    #[test]
    fn decoration_owners_preserve_nested_order_and_independent_text_style() {
        use crate::{
            Color,
            style::{FontStyle, FontVariant, TextDecoration},
        };
        let mut child = {
            let mut __style = Style::default();
            __style.color = Color::rgb(0, 128, 0);
            __style.font_size = 24.0;
            __style
        };
        let inner = {
            let mut __style = Style::default();
            __style.set_text_decoration(TextDecoration::Overline);
            __style.font_family = Some("'Comma, Family',\nserif".into());
            __style.font_style = FontStyle::Italic;
            __style.set_font_variant(FontVariant::SmallCaps);
            __style.font_weight = 700;
            __style.color = Color::rgb(0, 0, 238);
            __style.font_size = 16.5;
            __style
        };
        let outer = {
            let mut __style = Style::default();
            __style.set_text_decoration(TextDecoration::Underline);
            __style.color = Color::rgba(255, 0, 0, 128);
            __style.font_size = 12.0;
            __style
        };
        prepend_decoration_owner(&mut child, &inner);
        prepend_decoration_owner(&mut child, &outer);
        let owners = decoration_owners(&child);
        assert_eq!(owners.len(), 2);
        assert_eq!(owners[0].text_decoration(), outer.text_decoration());
        assert_eq!(owners[0].color, outer.color);
        assert_eq!(owners[1].font_family, inner.font_family);
        assert_eq!(owners[1].font_style, inner.font_style);
        assert_eq!(owners[1].font_variant(), FontVariant::SmallCaps);
        assert_eq!(
            owners[0].font_variant(),
            FontVariant::Normal,
            "legacy nine-field metadata remains valid"
        );
        assert_eq!(owners[1].font_weight, inner.font_weight);
        assert_eq!(owners[1].font_size, inner.font_size);
        assert_eq!(child.text_decoration(), TextDecoration::None);
        assert_eq!(child.color, Color::rgb(0, 128, 0));
        assert_eq!(child.font_size, 24.0);
    }

    #[test]
    fn source_offsets_are_utf8_checked_and_bound_to_the_actual_text() {
        let mut style = Style::default();
        set_fragment_ends(&mut style, "é界X", &[1, 2, 5, 6]);
        assert_eq!(fragment_ends("é界X", &style), Some(vec![2, 5, 6]));
        assert_eq!(fragment_ends("é界Y", &style), None);
        let mut ends = Vec::new();
        append_fragment_ends(&mut ends, 8, "é界X", &style);
        assert_eq!(ends, [10, 13, 14]);
    }

    #[test]
    fn cssom_owner_ranges_are_utf8_checked_and_bound_to_the_actual_text() {
        let mut style = Style::default();
        set_cssom_owner_ranges(
            &mut style,
            "aé界z",
            &[(7, 1, 3), (8, 3, 6), (9, 2, 6), (10, 6, 7)],
        );
        assert_eq!(
            cssom_owner_ranges("aé界z", &style),
            vec![(7, 1, 3), (8, 3, 6), (10, 6, 7)]
        );
        assert!(cssom_owner_ranges("aé界x", &style).is_empty());
    }
}
