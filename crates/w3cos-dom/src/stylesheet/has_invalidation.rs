//! Features each `:has()` argument can observe, so a DOM mutation that
//! touches none of them skips the document-wide restyle (a reduced form of
//! Blink's relative-selector invalidation sets in `RuleFeatureSet`).
//!
//! The analysis is deliberately conservative: anything the scanner does not
//! understand marks the dependency opaque, and an opaque dependency sends
//! every mutation back to the document-scope invalidation.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use super::{Combinator, CompoundSelector, PseudoClass, RuleSet};

/// One `:has()` occurrence in a registered rule.
#[derive(Debug, Default)]
pub(crate) struct HasDependency {
    /// Positive features of the compound carrying `:has()` (lowercase).
    /// All empty means any element can be the anchor.
    pub(crate) anchor_tag: Option<Box<str>>,
    pub(crate) anchor_id: Option<Box<str>>,
    pub(crate) anchor_classes: Vec<Box<str>>,
    /// A `+`/`~` lies between the anchor compound and the subject, so an
    /// anchor change restyles its following siblings.
    pub(crate) outer_sibling: bool,
    /// The argument could not be analysed.
    pub(crate) opaque: bool,
    /// `+`/`~` anywhere in the argument.
    pub(crate) sibling: bool,
    /// Child-index or emptiness pseudo-classes in the argument.
    pub(crate) structural: bool,
    /// Some compound of the argument has no tag/id/class/attribute feature.
    pub(crate) any_element: bool,
    pub(crate) classes: HashSet<Box<str>>,
    pub(crate) ids: HashSet<Box<str>>,
    pub(crate) tags: HashSet<Box<str>>,
    pub(crate) attributes: HashSet<Box<str>>,
}

#[derive(Debug, Default)]
pub(crate) struct HasIndex {
    pub(crate) dependencies: Vec<HasDependency>,
    /// Any dependency is opaque.
    pub(crate) opaque: bool,
}

thread_local! {
    static HAS_INDEX: RefCell<Option<(u64, Rc<HasIndex>)>> = const { RefCell::new(None) };
}

/// The `:has()` feature index of the current rule set.
pub(crate) fn has_index() -> Rc<HasIndex> {
    let generation = super::generation();
    if let Some(index) = HAS_INDEX.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|(seen, _)| *seen == generation)
            .map(|(_, index)| Rc::clone(index))
    }) {
        return index;
    }
    let index = Rc::new(super::RULES.with(|rules| build(&rules.borrow())));
    HAS_INDEX.with(|slot| *slot.borrow_mut() = Some((generation, Rc::clone(&index))));
    index
}

fn lower(text: &str) -> Box<str> {
    text.to_ascii_lowercase().into_boxed_str()
}

fn build(rules: &RuleSet) -> HasIndex {
    let mut index = HasIndex::default();
    for rule in &rules.rules {
        for (position, compound) in rule.chain.iter().enumerate() {
            let outer_sibling = rule.combinators[position.min(rule.combinators.len())..]
                .iter()
                .any(|combinator| {
                    matches!(
                        combinator,
                        Combinator::AdjacentSibling | Combinator::GeneralSibling
                    )
                });
            for pseudo in &compound.pseudo_classes {
                let dependency = match pseudo {
                    PseudoClass::Has(argument) => {
                        let mut dependency = anchored(compound, outer_sibling);
                        analyse(argument, &mut dependency, false, 0);
                        dependency
                    }
                    PseudoClass::Not(selector)
                        if selector.to_ascii_lowercase().contains(":has(") =>
                    {
                        HasDependency {
                            opaque: true,
                            ..HasDependency::default()
                        }
                    }
                    _ => continue,
                };
                index.opaque |= dependency.opaque;
                index.dependencies.push(dependency);
            }
        }
    }
    index
}

fn anchored(compound: &CompoundSelector, outer_sibling: bool) -> HasDependency {
    HasDependency {
        anchor_tag: compound
            .tag
            .as_deref()
            .filter(|tag| !tag.is_empty() && *tag != "*")
            .map(|tag| lower(tag.rsplit_once(':').map_or(tag, |(_, local)| local))),
        anchor_id: compound.id.as_deref().map(lower),
        anchor_classes: compound.classes.iter().map(|class| lower(class)).collect(),
        outer_sibling,
        ..HasDependency::default()
    }
}

fn is_ident_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_' || byte >= 0x80
}

fn read_ident(bytes: &[u8], mut at: usize) -> usize {
    while at < bytes.len() && is_ident_byte(bytes[at]) {
        at += 1;
    }
    at
}

/// Index just past the `)` closing the group opened before `at`, or `None`.
fn close_paren(bytes: &[u8], mut at: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut quote = None;
    while at < bytes.len() {
        let byte = bytes[at];
        match quote {
            Some(open) => {
                if byte == b'\\' {
                    at += 1;
                } else if byte == open {
                    quote = None;
                }
            }
            None => match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(at + 1);
                    }
                }
                _ => {}
            },
        }
        at += 1;
    }
    None
}

/// Collect the features of a selector list into `dependency`. `nested`
/// argument lists (`:not()`, `:is()`, `:where()`) contribute features but
/// never prove that a compound needs one.
fn analyse(text: &str, dependency: &mut HasDependency, nested: bool, depth: usize) {
    if depth > 8 {
        dependency.opaque = true;
        return;
    }
    let bytes = text.as_bytes();
    let mut at = 0;
    let mut started = false;
    let mut positive = false;
    let finish = |started: &mut bool, positive: &mut bool, dependency: &mut HasDependency| {
        if *started && !*positive && !nested {
            dependency.any_element = true;
        }
        *started = false;
        *positive = false;
    };
    while at < bytes.len() {
        let byte = bytes[at];
        match byte {
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'>' | b',' => {
                finish(&mut started, &mut positive, dependency);
                at += 1;
            }
            b'+' | b'~' => {
                finish(&mut started, &mut positive, dependency);
                dependency.sibling = true;
                at += 1;
            }
            b'*' => {
                if bytes.get(at + 1) == Some(&b'|') {
                    dependency.opaque = true;
                    return;
                }
                started = true;
                at += 1;
            }
            b'.' | b'#' => {
                let end = read_ident(bytes, at + 1);
                if end == at + 1 || bytes.get(end) == Some(&b'\\') {
                    dependency.opaque = true;
                    return;
                }
                let name = lower(&text[at + 1..end]);
                if byte == b'.' {
                    dependency.classes.insert(name);
                } else {
                    dependency.ids.insert(name);
                }
                started = true;
                positive = true;
                at = end;
            }
            b'[' => {
                let name_start = at + 1;
                let name_end = read_ident(bytes, name_start);
                if name_end == name_start {
                    dependency.opaque = true;
                    return;
                }
                let mut end = name_end;
                let mut quote = None;
                while end < bytes.len() {
                    let current = bytes[end];
                    match quote {
                        Some(open) if current == open => quote = None,
                        Some(_) => {}
                        None if current == b'"' || current == b'\'' => quote = Some(current),
                        None if current == b']' => break,
                        None if current == b'|' && bytes.get(end + 1) != Some(&b'=') => {
                            dependency.opaque = true;
                            return;
                        }
                        None => {}
                    }
                    if current == b'\\' {
                        dependency.opaque = true;
                        return;
                    }
                    end += 1;
                }
                if end >= bytes.len() {
                    dependency.opaque = true;
                    return;
                }
                dependency
                    .attributes
                    .insert(lower(&text[name_start..name_end]));
                started = true;
                positive = true;
                at = end + 1;
            }
            b':' => {
                if bytes.get(at + 1) == Some(&b':') {
                    dependency.opaque = true;
                    return;
                }
                let name_end = read_ident(bytes, at + 1);
                let name = text[at + 1..name_end].to_ascii_lowercase();
                let (argument, end) = if bytes.get(name_end) == Some(&b'(') {
                    let Some(end) = close_paren(bytes, name_end + 1) else {
                        dependency.opaque = true;
                        return;
                    };
                    (Some(&text[name_end + 1..end - 1]), end)
                } else {
                    (None, name_end)
                };
                started = true;
                match (name.as_str(), argument) {
                    ("not" | "is" | "where" | "matches", Some(inner)) => {
                        analyse(inner, dependency, true, depth + 1);
                    }
                    (
                        "focus" | "focus-visible" | "focus-within" | "target-current" | "visited"
                        | "root" | "hover" | "active",
                        None,
                    ) => {}
                    ("checked", None) => {
                        dependency.attributes.insert(lower("checked"));
                        dependency.attributes.insert(lower("selected"));
                    }
                    ("enabled" | "disabled", None) => {
                        dependency.attributes.insert(lower("disabled"));
                    }
                    ("link" | "any-link", None) => {
                        dependency.attributes.insert(lower("href"));
                    }
                    ("target", None) => {
                        dependency.attributes.insert(lower("id"));
                    }
                    ("dir", Some(_)) => {
                        dependency.attributes.insert(lower("dir"));
                    }
                    ("lang", Some(_)) => {
                        dependency.attributes.insert(lower("lang"));
                    }
                    (
                        "first-child" | "last-child" | "only-child" | "first-of-type"
                        | "last-of-type" | "only-of-type" | "empty",
                        None,
                    ) => dependency.structural = true,
                    (
                        "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type",
                        Some(inner),
                    ) if !inner.to_ascii_lowercase().contains("of") => {
                        dependency.structural = true;
                    }
                    _ => {
                        dependency.opaque = true;
                        return;
                    }
                }
                at = end;
            }
            _ if is_ident_byte(byte) => {
                let end = read_ident(bytes, at);
                if bytes.get(end) == Some(&b'|') || bytes.get(end) == Some(&b'\\') {
                    dependency.opaque = true;
                    return;
                }
                if !started {
                    dependency.tags.insert(lower(&text[at..end]));
                    positive = true;
                    started = true;
                } else {
                    dependency.opaque = true;
                    return;
                }
                at = end;
            }
            _ => {
                dependency.opaque = true;
                return;
            }
        }
    }
    finish(&mut started, &mut positive, dependency);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dep(argument: &str) -> HasDependency {
        let mut dependency = HasDependency::default();
        analyse(argument, &mut dependency, false, 0);
        dependency
    }

    #[test]
    fn class_argument_features() {
        let d = dep(".chat-model-picker-dropdown");
        assert!(!d.opaque && !d.any_element && !d.sibling && !d.structural);
        assert!(d.classes.contains("chat-model-picker-dropdown"));
    }

    #[test]
    fn child_and_sibling_combinators() {
        let d = dep("> .monaco-scrollable-element > .split-view-container");
        assert!(!d.opaque && !d.sibling && !d.any_element);
        let d = dep("+ [data-code] > .chat-codeblock-pill-widget");
        assert!(!d.opaque && d.sibling && d.attributes.contains("data-code"));
    }

    #[test]
    fn pseudo_classes() {
        let d = dep("> :not(.hidden)");
        assert!(!d.opaque && d.any_element && d.classes.contains("hidden"));
        let d = dep(".survey-list-input:checked");
        assert!(d.attributes.contains("checked") && !d.any_element);
        let d = dep("> .rendered-markdown:last-child");
        assert!(d.structural);
        let d = dep(".monaco-icon-label:is(.a, .b)");
        assert!(!d.opaque && d.classes.contains("a") && d.classes.contains("b"));
        let d = dep(".x:placeholder-shown");
        assert!(d.opaque);
        let d = dep(".x :has(.y)");
        assert!(d.opaque);
        let d = dep("input[type=checkbox]");
        assert!(!d.opaque && d.tags.contains("input") && d.attributes.contains("type"));
        let d = dep("+ .quota-bit:not([style*=\"display: none\"])");
        assert!(!d.opaque && d.sibling && d.attributes.contains("style"));
    }

    #[test]
    fn universal_and_escapes() {
        assert!(dep("*").any_element);
        assert!(dep(".a\\:b").opaque);
        assert!(dep("svg|rect").opaque);
    }
}
