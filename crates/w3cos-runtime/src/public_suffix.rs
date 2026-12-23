//! Compact table-driven replacement for the psl crate's suffix_str and
//! domain_str, used by the cookie store.
//!
//! The psl crate compiles the Public Suffix List into ~2.6 MB of generated
//! match code (about 640 KB of .text in the size probes). This module walks
//! the same rule set encoded as a breadth-first label trie in
//! public_suffix_table.bin (~106 KiB of .rodata) with no allocations and no
//! unsafe code. The table is produced by scripts/gen-psl-table.py; see
//! public_suffix_table.rs for source and license attribution.
//!
//! Semantics match psl 2.1.281 exactly for &str input: labels are compared
//! byte-for-byte (case-sensitive, no IDNA/punycode conversion), one trailing
//! dot is ignored, and the default rule * makes an unlisted TLD a suffix.

include!("public_suffix_table.rs");

static TABLE: &[u8] = include_bytes!("public_suffix_table.bin");

const RULE: u32 = 1;
const WILD: u32 = 2;
const EXC: u32 = 4;

#[inline]
fn read_u16(offset: usize) -> usize {
    match TABLE.get(offset..offset + 2) {
        Some([lo, hi]) => usize::from(u16::from_le_bytes([*lo, *hi])),
        _ => 0,
    }
}

#[inline]
fn read_u32(offset: usize) -> u32 {
    match TABLE.get(offset..offset + 4) {
        Some([a, b, c, d]) => u32::from_le_bytes([*a, *b, *c, *d]),
        _ => 0,
    }
}

/// Child entries of node as a range of child-entry indices.
#[inline]
fn children(node: usize) -> (usize, usize) {
    (read_u16(node * 2), read_u16(node * 2 + 2))
}

#[inline]
fn child_entry(index: usize) -> u32 {
    read_u32(NODES_LEN + index * 4)
}

#[inline]
fn child_label(entry: u32) -> &'static [u8] {
    let start = NODES_LEN + CHILDREN_LEN + (entry & 0x3_ffff) as usize;
    let len = ((entry >> 18) & 0x3f) as usize;
    TABLE.get(start..start + len).unwrap_or(&[])
}

/// Finds the child of node whose label equals label.
/// Returns (child node index, flags).
fn find_child(node: usize, label: &[u8]) -> Option<(usize, u32)> {
    let (mut lo, mut hi) = children(node);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let entry = child_entry(mid);
        match child_label(entry).cmp(label) {
            core::cmp::Ordering::Less => lo = mid + 1,
            core::cmp::Ordering::Greater => hi = mid,
            core::cmp::Ordering::Equal => return Some((mid + 1, entry >> 24)),
        }
    }
    None
}

/// Length in bytes of the public suffix of name, ignoring one trailing dot
/// (which the caller adds back), or 0 when there is none.
fn suffix_len(name: &[u8]) -> usize {
    let body = match name.strip_suffix(b".") {
        Some(body) => body,
        None => name,
    };
    let mut labels = body.rsplit(|byte| *byte == b'.');
    let Some(tld) = labels.next() else {
        return 0;
    };
    // Default rule *: an unlisted TLD is itself the public suffix.
    let mut best = tld.len();
    let Some((mut node, node_flags)) = find_child(0, tld) else {
        return best;
    };
    let mut flags = node_flags;
    // Byte length of the domain part covered by node (from the right).
    let mut acc = tld.len();
    for label in labels {
        match find_child(node, label) {
            Some((child, child_flags)) => {
                acc += 1 + label.len();
                if child_flags & EXC != 0 {
                    // Exception rule: the suffix is the rule minus its leftmost label.
                    return acc - 1 - label.len();
                }
                if child_flags & RULE != 0 {
                    best = acc;
                }
                node = child;
                flags = child_flags;
            }
            None => {
                if flags & WILD != 0 {
                    best = acc + 1 + label.len();
                }
                return best;
            }
        }
    }
    best
}

/// Get the public suffix of the domain, like psl::suffix_str.
pub(crate) fn suffix_str(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    let fqdn = usize::from(bytes.ends_with(b"."));
    let len = suffix_len(bytes) + fqdn;
    if len == 0 {
        return None;
    }
    let suffix = bytes.get(bytes.len() - len..)?;
    let suffix = if fqdn == 1 {
        &suffix[..suffix.len() - 1]
    } else {
        suffix
    };
    core::str::from_utf8(suffix).ok()
}

/// Get the registrable domain, like psl::domain_str.
pub(crate) fn domain_str(name: &str) -> Option<&str> {
    let bytes = name.as_bytes();
    let fqdn = usize::from(bytes.ends_with(b"."));
    let suffix_len = suffix_len(bytes) + fqdn;
    if suffix_len == 0 {
        return None;
    }
    let name_len = bytes.len();
    if name_len < suffix_len + 2 {
        return None;
    }
    let subdomain = bytes.get(..name_len - (1 + suffix_len))?;
    let root_label = subdomain.rsplit(|byte| *byte == b'.').next()?;
    let registrable_len = root_label.len() + 1 + suffix_len;
    let domain = bytes.get(name_len - registrable_len..)?;
    let domain = if fqdn == 1 {
        &domain[..domain.len() - 1]
    } else {
        domain
    };
    core::str::from_utf8(domain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    // psl 2.1.281 data/rules.txt (sha256 d3dbdf78...b3b7a), copied verbatim.
    const RULES: &[u8] = include_bytes!("public_suffix_rules_test.txt");

    fn rules() -> Vec<String> {
        String::from_utf8(RULES.to_vec())
            .unwrap()
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect()
    }

    fn check(name: &str, mismatches: &mut Vec<String>) {
        if suffix_str(name) != psl::suffix_str(name) {
            mismatches.push(format!(
                "suffix {name:?}: ours {:?} psl {:?}",
                suffix_str(name),
                psl::suffix_str(name)
            ));
        }
        if domain_str(name) != psl::domain_str(name) {
            mismatches.push(format!(
                "domain {name:?}: ours {:?} psl {:?}",
                domain_str(name),
                psl::domain_str(name)
            ));
        }
    }

    #[test]
    fn matches_psl_on_every_rule_and_derived_names() {
        let rules = rules();
        assert_eq!(rules.len(), 10602);
        let mut names: BTreeSet<String> = BTreeSet::new();
        let prefixes = [
            "",
            "a.",
            "www.",
            "x.y.",
            "deep.a.b.c.",
            "WWW.",
            "a..",
            ".a.",
            "..",
            "a-",
            "-.",
            "xn--fiqs8s.",
        ];
        let suffixes = ["", ".", "..", ".x"];
        for rule in &rules {
            let core = rule.trim_start_matches('!').trim_start_matches("*.");
            let parent = rule.strip_prefix("*.").or_else(|| rule.strip_prefix("!."));
            let mut bases = vec![core.to_string(), rule.clone()];
            if let Some(p) = parent {
                bases.push(p.to_string());
            }
            // parent of the rule and a sibling label
            if let Some((_, p)) = core.split_once('.') {
                bases.push(p.to_string());
                bases.push(format!("zzsibling.{p}"));
                bases.push(format!("a.zzsibling.{p}"));
            }
            for base in bases {
                for p in prefixes {
                    for s in suffixes {
                        names.insert(format!("{p}{base}{s}"));
                    }
                }
                names.insert(base.to_uppercase());
                names.insert(format!("A.{base}"));
                names.insert(format!("a.{}", base.to_uppercase()));
            }
        }
        let fixed = [
            "",
            ".",
            "..",
            "...",
            "com",
            "com.",
            "COM",
            "example.COM",
            "localhost",
            "foo.bar.unknown",
            "unknown",
            "a.b",
            "a..b",
            ".com",
            "com.",
            ".com.",
            "a.com.",
            "a.com..",
            "127.0.0.1",
            "[::1]",
            "::1",
            "*.com",
            "*",
            "a.*",
            "例子.中国",
            "例子.公司.香港",
            "日本語.jp",
            "www.日本語.jp",
            "xn--fsq.xn--fiqs8s",
            "www.ck",
            "city.kawasaki.jp",
            "foo.city.kawasaki.jp",
            "a.futurecms.at",
            "b.a.futurecms.at",
            "b.ex.futurecms.at",
            "c.b.ex.futurecms.at",
            "airoapp.ai",
            "x.airoapp.ai",
            "github.io",
            "a.github.io",
            "blogspot.com",
            "foo.blogspot.com",
            "a.b.ck",
            "www.www.ck",
            "foo.ck",
            "ck",
            "0.bg",
            "1.0.bg",
            "\u{0}",
            "a.\u{0}",
            "é.com",
            "e\u{301}.com",
            "a.b.c.d.e.f.g.h.kobe.jp",
            "example.com ",
            " example.com",
        ];
        for f in fixed {
            names.insert(f.to_string());
        }
        // deterministic pseudo-random names from label fragments
        let frags = [
            "a",
            "com",
            "ck",
            "www",
            "city",
            "kawasaki",
            "jp",
            "co",
            "uk",
            "",
            "X",
            "中国",
            "xn--fiqs8s",
            "ex",
            "futurecms",
            "at",
            "*",
            "0",
        ];
        let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
        for _ in 0..200_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let n = 1 + (state % 6) as usize;
            let mut parts = Vec::new();
            let mut s = state;
            for _ in 0..n {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                parts.push(frags[(s >> 33) as usize % frags.len()]);
            }
            let mut name = parts.join(".");
            if s & 1 == 1 {
                name.push('.');
            }
            names.insert(name);
        }
        let mut mismatches = Vec::new();
        for name in &names {
            check(name, &mut mismatches);
        }
        assert!(
            mismatches.is_empty(),
            "{} mismatches of {} names:\n{}",
            mismatches.len(),
            names.len(),
            mismatches
                .iter()
                .take(40)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
        println!("checked {} names", names.len());
    }
}
