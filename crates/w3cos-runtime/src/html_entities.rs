//! Compact replacement for html_escape's decode_html_entities.
//!
//! The html-escape crate stores its 2125 named character references as
//! [(&[u8], &str); 2125] in .data.rel.ro, which costs about 68 KB of table
//! plus 4250 dynamic relocations (about 102 KB of .rela.dyn). This module
//! keeps the same table as a 24,631-byte relocation-free .rodata blob
//! (html_entities_table.bin, produced by scripts/gen-html-entities-table.py
//! from html-escape 0.2.15) and ports the decoder with identical semantics,
//! without unsafe code.
//!
//! Only exact named and numeric character references ending with ; are
//! decoded. Invalid Unicode scalar values, null, and C0 controls other than
//! ASCII whitespace are left unchanged. Legacy semicolonless references and C1
//! control replacements are not implemented.

use std::borrow::Cow;

include!("html_entities_table.rs");

static TABLE: &[u8] = include_bytes!("html_entities_table.bin");

#[inline]
fn read_u16(offset: usize) -> usize {
    match TABLE.get(offset..offset + 2) {
        Some([lo, hi]) => usize::from(u16::from_le_bytes([*lo, *hi])),
        _ => 0,
    }
}

fn name_at(index: usize) -> &'static [u8] {
    let start = OFFSETS_LEN + read_u16(index * 2);
    let end = OFFSETS_LEN + read_u16(index * 2 + 2);
    TABLE.get(start..end).unwrap_or(&[])
}

fn value_at(index: usize) -> Option<char> {
    let start = OFFSETS_LEN + NAMES_LEN + index * 3;
    match TABLE.get(start..start + 3) {
        Some([a, b, c]) => {
            char::from_u32(u32::from(*a) | (u32::from(*b) << 8) | (u32::from(*c) << 16))
        }
        _ => None,
    }
}

/// Looks up a named reference (without the leading ampersand and trailing
/// semicolon) by binary search over the sorted names.
fn decode_named_entity(name: &[u8]) -> Option<char> {
    let mut low = 0;
    let mut high = ENTITY_COUNT;
    while low < high {
        let mid = low + (high - low) / 2;
        match name_at(mid).cmp(name) {
            std::cmp::Ordering::Less => low = mid + 1,
            std::cmp::Ordering::Greater => high = mid,
            std::cmp::Ordering::Equal => return value_at(mid),
        }
    }
    None
}

/// Turn the value of a numeric character reference into a character, rejecting
/// the code points which cannot appear in an HTML document.
#[inline]
fn decode_character(number: u32) -> Option<char> {
    let character = char::try_from(number).ok()?;

    match character {
        // These are the ASCII whitespace characters, which are legitimate in an HTML document.
        '\t' | '\n' | '\u{000C}' | '\r' => Some(character),
        // U+0000 and the other C0 control characters are not.
        '\0'..='\u{001F}' => None,
        _ => Some(character),
    }
}

#[inline]
fn decode_decimal_entity(text: &str, start: usize, end: usize) -> Option<char> {
    let digits = text.get(start..end)?;

    // parse accepts a leading sign, but a numeric character reference consists of digits only.
    if !digits.as_bytes().first()?.is_ascii_digit() {
        return None;
    }

    decode_character(digits.parse::<u32>().ok()?)
}

#[inline]
fn decode_hex_entity(text: &str, start: usize, end: usize) -> Option<char> {
    let digits = text.get(start..end)?;

    // from_str_radix accepts a leading sign, but a numeric character reference consists of digits only.
    if !digits.as_bytes().first()?.is_ascii_hexdigit() {
        return None;
    }

    decode_character(u32::from_str_radix(digits, 16).ok()?)
}

struct DecodedEntity {
    start: usize,
    end: usize,
    value: char,
}

/// Finds the next reference at or after `start` that decodes to a character.
///
/// This is a direct port of html-escape 0.2.15's find_decoded_entity: a
/// candidate ends at the next semicolon, is abandoned if another ampersand or
/// the end of input comes first, and a candidate that does not decode is
/// skipped.
fn find_decoded_entity(text: &str, start: usize) -> Option<DecodedEntity> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut p = start;

    while p < len {
        if bytes[p] != b'&' {
            p += 1;
            continue;
        }
        let entity_start = p;
        p += 1;
        if p == len {
            return None;
        }
        // body is the index of the first byte after &, &#, or &#x.
        let (kind, body) = match bytes[p] {
            b'&' => continue,
            b';' => {
                p += 1;
                continue;
            }
            b'#' => {
                p += 1;
                if p == len {
                    return None;
                }
                match bytes[p] {
                    b'&' => continue,
                    b';' => {
                        p += 1;
                        continue;
                    }
                    b'x' | b'X' => {
                        p += 1;
                        if p == len {
                            return None;
                        }
                        match bytes[p] {
                            b'&' => continue,
                            b';' => {
                                p += 1;
                                continue;
                            }
                            _ => (2u8, p),
                        }
                    }
                    _ => (1u8, p),
                }
            }
            _ => (0u8, p),
        };

        // Scan the candidate body for its terminating semicolon.
        loop {
            p += 1;
            if p == len {
                return None;
            }
            match bytes[p] {
                b'&' => break,
                b';' => {
                    let value = match kind {
                        0 => decode_named_entity(&bytes[body..p]),
                        1 => decode_decimal_entity(text, body, p),
                        _ => decode_hex_entity(text, body, p),
                    };
                    if let Some(value) = value {
                        return Some(DecodedEntity {
                            start: entity_start,
                            end: p + 1,
                            value,
                        });
                    }
                    p += 1;
                    break;
                }
                _ => (),
            }
        }
    }

    None
}

/// Decode HTML entities in a given string.
///
/// Behaves exactly like html_escape's decode_html_entities 0.2.15, including
/// returning `Cow::Borrowed` when nothing is decoded.
pub fn decode_html_entities(text: &str) -> Cow<'_, str> {
    let entity = match find_decoded_entity(text, 0) {
        Some(entity) => entity,
        None => return Cow::Borrowed(text),
    };

    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..entity.start]);
    out.push(entity.value);

    // entity.end is right after a semicolon, so it is a UTF-8 boundary.
    let mut start = entity.end;
    while let Some(entity) = find_decoded_entity(text, start) {
        out.push_str(text.get(start..entity.start).unwrap_or(""));
        out.push(entity.value);
        start = entity.end;
    }
    out.push_str(text.get(start..).unwrap_or(""));

    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    fn check(input: &str) {
        let ours = decode_html_entities(input);
        let theirs = html_escape::decode_html_entities(input);
        assert_eq!(ours, theirs, "mismatch for {input:?}");
        assert_eq!(
            matches!(ours, Cow::Borrowed(_)),
            matches!(theirs, Cow::Borrowed(_)),
            "Cow variant mismatch for {input:?}"
        );
    }

    fn table_entries() -> Vec<(&'static str, char)> {
        (0..ENTITY_COUNT)
            .map(|i| {
                (
                    std::str::from_utf8(name_at(i)).unwrap(),
                    value_at(i).unwrap(),
                )
            })
            .collect()
    }

    fn swap_case(s: &str) -> String {
        s.chars()
            .enumerate()
            .map(|(i, c)| {
                if i % 2 == 0 {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect()
    }

    #[test]
    fn table_matches_html_escape_named_entities() {
        let ours = table_entries();
        assert_eq!(ours.len(), html_escape::NAMED_ENTITIES.len());
        for ((name, value), (their_name, their_value)) in
            ours.iter().zip(html_escape::NAMED_ENTITIES.iter())
        {
            assert_eq!(name.as_bytes(), *their_name);
            assert_eq!(value.to_string(), *their_value);
        }
    }

    #[test]
    fn every_named_entity_with_variants() {
        let mut checked = 0usize;
        for (name, _) in table_entries() {
            let upper = name.to_uppercase();
            let lower = name.to_lowercase();
            let mixed = swap_case(name);
            for input in [
                format!("&{name};"),
                format!("&{name}"),
                format!("x&{name};y"),
                format!("&{name}x;"),
                format!("&x{name};"),
                format!("&{upper};"),
                format!("&{lower};"),
                format!("&{mixed};"),
                format!("&{name};&{name};&&{name};"),
                format!("&{name}&{name};"),
                format!("&{name}&;"),
                format!("\r\n&{name};\r\n"),
                format!("\u{e9}&{name};\u{4e2d}"),
            ] {
                check(&input);
                checked += 1;
            }
        }
        assert_eq!(checked, 2125 * 13);
    }

    #[test]
    fn numeric_references() {
        let mut cases: Vec<String> = Vec::new();
        for n in 0u32..0x120 {
            cases.push(format!("&#{n};"));
            cases.push(format!("&#x{n:x};"));
            cases.push(format!("&#X{n:X};"));
            cases.push(format!("&#{n:06};"));
        }
        for cp in [
            0x7f,
            0x80,
            0x85,
            0x9f,
            0xa0,
            0xd7ff,
            0xd800,
            0xdfff,
            0xe000,
            0xfdcf,
            0xfdd0,
            0xfdef,
            0xfffe,
            0xffff,
            0x10000,
            0x10ffff,
            0x110000,
            0x1fffff,
            0x7fff_ffff,
            0x8000_0000u32,
            0xffff_fffeu32,
        ] {
            cases.push(format!("&#{cp};"));
            cases.push(format!("&#x{cp:x};"));
        }
        for s in [
            "&#;",
            "&#x;",
            "&#X;",
            "&#",
            "&#x",
            "&;",
            "&",
            "&#+65;",
            "&#-65;",
            "&#x+41;",
            "&#x-41;",
            "&# 65;",
            "&#65 ;",
            "&#x 41;",
            "&#99999999999;",
            "&#xFFFFFFFFF;",
            "&#x110000;",
            "&#1114112;",
            "&#0;",
            "&#00;",
            "&#x0;",
            "&#11;",
            "&#x000B;",
            "&#9;",
            "&#12;",
            "&#13;",
            "a&#66",
            "&#x4",
            "&#xZZ;",
            "&#1a;",
            "&#x1g;",
            "&#&#65;",
            "&##65;",
            "&#x&#x41;",
            "&&#65;",
            "&&&amp;",
            "&amp",
            "&amp;",
            "&AMP;",
            "&Amp;",
            "&\r\n;",
            "&\u{a0};",
            "&\u{e9};",
            "&#xD800;",
            "&#55296;",
        ] {
            cases.push(s.to_string());
        }
        for c in &cases {
            check(c);
        }
    }

    #[test]
    fn fragments_and_malformed_input() {
        for s in [
            "",
            "&",
            "plain text",
            "<p title=\"&quot;x&quot;\">&lt;b&gt;Tom &amp; Jerry&lt;/b&gt;</p>",
            "&amp;lt;",
            "&amp;amp;",
            "&&amp;",
            "&a&amp;",
            "&unknown; &amp",
            "&#x1F600;&#128512;&NotEqualTilde;",
            "&notinva;",
            "&notinv;",
            "&notin;",
            "&not",
            "\r\nline&nbsp;\r\n",
            "&copy\u{0};",
            "&\u{0}amp;",
            "\u{65e5}\u{672c}\u{8a9e}&hellip;\u{30c6}\u{30b9}\u{30c8}&#x3002;",
            "&CounterClockwiseContourIntegral;",
        ] {
            check(s);
        }
    }

    #[test]
    fn random_strings_match() {
        let names = table_entries();
        let alphabet: Vec<&str> = vec![
            "&", ";", "#", "x", "X", "a", "m", "p", "l", "t", "g", "0", "1", "9", "F", "+", "-",
            " ", "\r", "\n", "\t", "\u{b}", "\u{e9}", "\u{4e2d}", "\"", "<", ">", "\0", "z",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20000 {
            let len = (next() % 24) as usize;
            let mut s = String::new();
            for _ in 0..len {
                if next() % 4 == 0 {
                    let (name, _) = names[(next() as usize) % names.len()];
                    s.push('&');
                    s.push_str(name);
                    if next() % 3 != 0 {
                        s.push(';');
                    }
                } else {
                    s.push_str(alphabet[(next() as usize) % alphabet.len()]);
                }
            }
            check(&s);
        }
    }
}
