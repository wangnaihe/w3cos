//! Runtime stylesheet registry + selector matcher.
//!
//! CSS imported by ESM modules (`import "./x.css"`) is parsed at compile time
//! by `w3cos-compiler` and baked into the generated bundle as precompiled
//! selector bytecode. [`Document::to_component_tree`](crate::Document) then
//! applies matching rules *before* inline styles (inline wins).
//!
//! Supported selectors:
//! - `*`, `tag`, `.class`, `#id`
//! - compound `tag.a.b` / `tag.a#id`
//! - descendant `A B` and child `A > B` combinators
//! - attribute presence/equality/token/dash/prefix/suffix/substring matching
//! - structural `:first-child` and `:root`
//! - comma groups (split into separate rules at registration)
//!
//! Dynamic pseudo-classes (`:hover`, `:focus`, ...) remain inert until their
//! required runtime state is represented. Generated `::before`/`::after`
//! declarations are exposed separately for the component-tree bridge.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use crate::{Document, NodeId, NodeType};

mod has_invalidation;
mod rule_set;
mod selector_bytecode;
mod selector_filter;
mod selector_parse_cache;

pub(crate) use has_invalidation::{HasDependency, has_index};
use rule_set::RuleSet;
pub(crate) use rule_set::{FollowingPosition, FollowingScan};
pub(crate) use selector_filter::AncestorBloom;
use selector_filter::LazyAncestorBloom;
pub use selector_filter::StyleRecalcScope;

/// Ancestor-chain entry used for descendant/child combinator matching.
#[derive(Debug, Clone, Default)]
pub struct SelectorContext {
    pub tag: String,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attributes: Vec<(String, String)>,
    pub is_first_child: bool,
    pub is_root: bool,
    pub is_focused: bool,
    pub is_focus_visible: bool,
    pub is_focus_within: bool,
    pub previous_siblings: Vec<Rc<SelectorContext>>,
    /// HTML defines a small set of enumerated attribute values as ASCII
    /// case-insensitive. XML/XHTML attribute values remain case-sensitive.
    pub html_document: bool,
    /// HTML element names and attribute names are ASCII case-insensitive in
    /// selectors; foreign and XML element names are case-sensitive.
    pub html_element: bool,
}

impl SelectorContext {
    pub fn new(tag: &str, id: Option<&str>, classes: &[&str]) -> Self {
        Self {
            tag: tag.to_string(),
            id: id.map(|s| s.to_string()),
            classes: classes.iter().map(|s| s.to_string()).collect(),
            attributes: Vec::new(),
            is_first_child: false,
            is_root: false,
            is_focused: false,
            is_focus_visible: false,
            is_focus_within: false,
            previous_siblings: Vec::new(),
            html_document: true,
            html_element: true,
        }
    }

    pub fn with_attributes(mut self, attributes: &[(&str, &str)]) -> Self {
        self.attributes = attributes
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect();
        self
    }

    pub fn with_tree_state(mut self, is_first_child: bool, is_root: bool) -> Self {
        self.is_first_child = is_first_child;
        self.is_root = is_root;
        self
    }

    pub fn with_previous_siblings(mut self, previous_siblings: Vec<SelectorContext>) -> Self {
        self.previous_siblings = previous_siblings.into_iter().map(Rc::new).collect();
        self
    }

    pub fn with_focus_state(mut self, focused: bool, visible: bool, within: bool) -> Self {
        self.is_focused = focused;
        self.is_focus_visible = focused && visible;
        self.is_focus_within = within;
        self
    }

    pub(crate) fn with_shared_previous_siblings(
        mut self,
        previous_siblings: Vec<Rc<SelectorContext>>,
    ) -> Self {
        self.previous_siblings = previous_siblings;
        self
    }

    pub fn with_html_document(mut self, html_document: bool) -> Self {
        self.html_document = html_document;
        self
    }

    pub fn with_html_element(mut self, html_element: bool) -> Self {
        self.html_element = html_element;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum AttributeSelector {
    Present(String),
    Equals(String, String, bool),
    Includes(String, String, bool),
    DashMatch(String, String, bool),
    Prefix(String, String, bool),
    Suffix(String, String, bool),
    Substring(String, String, bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum PseudoClass {
    FirstChild,
    LastChild,
    FirstOfType,
    LastOfType,
    OnlyChild,
    OnlyOfType,
    Empty,
    Root,
    Link,
    Visited,
    Target,
    Enabled,
    Disabled,
    Checked,
    Focus,
    FocusVisible,
    FocusWithin,
    /// CSS Overflow 5 active scroll marker of a `scroll-target-group`.
    TargetCurrent,
    Dir(String),
    Lang(String),
    Has(String),
    Not(String),
    /// `:is()` (and `:matches()`): any selector of the list.
    Is(String),
    /// `:where()`: `:is()` without specificity.
    Where(String),
    NthChild(String),
    NthLastChild(String),
    NthOfType(String),
    NthLastOfType(String),
}

/// Combinator linking a compound selector to the compound on its left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Combinator {
    /// `A B` — any ancestor.
    Descendant,
    /// `A > B` — direct parent only.
    Child,
    /// `A + B` — immediately preceding element sibling.
    AdjacentSibling,
    /// `A ~ B` — any preceding element sibling.
    GeneralSibling,
}

/// A single compound selector (no combinators), e.g. `div.item#main`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
struct CompoundSelector {
    universal: bool,
    any_namespace: bool,
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
    attributes: Vec<AttributeSelector>,
    pseudo_classes: Vec<PseudoClass>,
    /// Contains a selector feature that cannot yet be evaluated — the rule
    /// never matches.
    unsupported: bool,
}

impl CompoundSelector {
    fn matches_without_pseudo_classes(&self, ctx: &SelectorContext) -> bool {
        if self.unsupported {
            return false;
        }
        if let Some(tag) = &self.tag {
            let actual_tag = if self.any_namespace || !tag.contains(':') {
                ctx.tag
                    .rsplit_once(':')
                    .map_or(ctx.tag.as_str(), |(_, local)| local)
            } else {
                &ctx.tag
            };
            let tag_matches = if ctx.html_element {
                tag.eq_ignore_ascii_case(actual_tag)
            } else {
                tag == actual_tag
            };
            if !tag_matches {
                return false;
            }
        }
        if let Some(id) = &self.id
            && ctx.id.as_deref() != Some(id.as_str())
        {
            return false;
        }
        self.classes
            .iter()
            .all(|c| ctx.classes.iter().any(|have| have == c))
            && self.attributes.iter().all(|selector| match selector {
                AttributeSelector::Present(name) => ctx
                    .attributes
                    .iter()
                    .any(|(have, _)| attribute_name_eq(ctx, have, name)),
                AttributeSelector::Equals(name, value, insensitive) => {
                    ctx.attributes.iter().any(|(have, actual)| {
                        attribute_name_eq(ctx, have, name)
                            && attribute_value_eq(ctx, name, actual, value, *insensitive)
                    })
                }
                AttributeSelector::Includes(name, value, insensitive) => {
                    !value.is_empty()
                        && ctx.attributes.iter().any(|(have, actual)| {
                            attribute_name_eq(ctx, have, name)
                                && actual.split_ascii_whitespace().any(|token| {
                                    attribute_value_eq(ctx, name, token, value, *insensitive)
                                })
                        })
                }
                AttributeSelector::DashMatch(name, value, insensitive) => {
                    !value.is_empty()
                        && ctx.attributes.iter().any(|(have, actual)| {
                            attribute_name_eq(ctx, have, name)
                                && (attribute_value_eq(ctx, name, actual, value, *insensitive)
                                    || attribute_value_dash_prefix(
                                        ctx,
                                        name,
                                        actual,
                                        value,
                                        *insensitive,
                                    ))
                        })
                }
                AttributeSelector::Prefix(name, value, insensitive) => {
                    !value.is_empty()
                        && ctx.attributes.iter().any(|(have, actual)| {
                            attribute_name_eq(ctx, have, name)
                                && attribute_value_starts_with(actual, value, *insensitive)
                        })
                }
                AttributeSelector::Suffix(name, value, insensitive) => {
                    !value.is_empty()
                        && ctx.attributes.iter().any(|(have, actual)| {
                            attribute_name_eq(ctx, have, name)
                                && attribute_value_ends_with(actual, value, *insensitive)
                        })
                }
                AttributeSelector::Substring(name, value, insensitive) => {
                    !value.is_empty()
                        && ctx.attributes.iter().any(|(have, actual)| {
                            attribute_name_eq(ctx, have, name)
                                && attribute_value_contains(actual, value, *insensitive)
                        })
                }
            })
    }

    fn matches(&self, ctx: &SelectorContext) -> bool {
        self.matches_without_pseudo_classes(ctx)
            && self.pseudo_classes.iter().all(|pseudo| match pseudo {
                PseudoClass::FirstChild => ctx.is_first_child,
                PseudoClass::Root => ctx.is_root,
                PseudoClass::Focus => ctx.is_focused,
                PseudoClass::FocusVisible => ctx.is_focus_visible,
                PseudoClass::FocusWithin => ctx.is_focus_within,
                _ => false,
            })
    }

    /// Same answer as `matches_without_pseudo_classes` on the node's selector
    /// context, read straight from the node. Returns `None` when the compound
    /// has attribute selectors, which need the full context. Building that
    /// context copies every class and attribute into fresh strings, so the
    /// common tag/id/class compound skips it.
    fn matches_node_directly(&self, document: &Document, node: NodeId) -> Option<bool> {
        if self.unsupported {
            return Some(false);
        }
        let dom_node = document.get_node(node);
        if let Some(tag) = &self.tag {
            let node_tag = dom_node.tag.as_static();
            let actual_tag = if self.any_namespace || !tag.contains(':') {
                node_tag
                    .rsplit_once(':')
                    .map_or(node_tag, |(_, local)| local)
            } else {
                node_tag
            };
            let tag_matches = if document.is_html_document() && dom_node.is_html_element {
                tag.eq_ignore_ascii_case(actual_tag)
            } else {
                tag == actual_tag
            };
            if !tag_matches {
                return Some(false);
            }
        }
        if let Some(id) = &self.id {
            let node_id = dom_node
                .attributes
                .iter()
                .find(|(name, _)| name.as_static() == "id")
                .map(|(_, value)| value.as_str());
            if node_id != Some(id.as_str()) {
                return Some(false);
            }
        }
        if !self.classes.iter().all(|class| {
            dom_node
                .class_list
                .iter()
                .any(|have| have.as_static() == class.as_str())
        }) {
            return Some(false);
        }
        Some(compound_attributes_match_node(
            document,
            dom_node,
            &self.attributes,
        ))
    }

    fn specificity(&self) -> u32 {
        let ids = u32::from(self.id.is_some());
        let pseudo_classes = self
            .pseudo_classes
            .iter()
            .filter(|pseudo| !matches!(pseudo, PseudoClass::Where(_)))
            .count();
        let classes = (self.classes.len() + self.attributes.len() + pseudo_classes) as u32;
        let tags = u32::from(self.tag.is_some());
        ids * 1_000_000 + classes * 1_000 + tags
    }
}

fn attribute_name_eq(ctx: &SelectorContext, actual: &str, expected: &str) -> bool {
    attribute_name_eq_for(ctx.html_element, actual, expected)
}

fn attribute_name_eq_for(html_element: bool, actual: &str, expected: &str) -> bool {
    if let Some(local_name) = expected.strip_prefix("*|") {
        let actual_local_name = actual
            .rsplit_once(':')
            .map_or(actual, |(_, actual_local_name)| actual_local_name);
        return if html_element {
            actual_local_name.eq_ignore_ascii_case(local_name)
        } else {
            actual_local_name == local_name
        };
    }
    if html_element {
        actual.eq_ignore_ascii_case(expected)
    } else {
        actual == expected
    }
}

fn attribute_value_eq(
    ctx: &SelectorContext,
    attribute_name: &str,
    actual: &str,
    expected: &str,
    insensitive: bool,
) -> bool {
    attribute_value_eq_for(
        ctx.html_document,
        attribute_name,
        actual,
        expected,
        insensitive,
    )
}

fn attribute_value_eq_for(
    html_document: bool,
    attribute_name: &str,
    actual: &str,
    expected: &str,
    insensitive: bool,
) -> bool {
    if insensitive || html_document && attribute_name.eq_ignore_ascii_case("lang") {
        actual.eq_ignore_ascii_case(expected)
    } else {
        actual == expected
    }
}

fn attribute_value_dash_prefix(
    ctx: &SelectorContext,
    attribute_name: &str,
    actual: &str,
    expected: &str,
    insensitive: bool,
) -> bool {
    attribute_value_dash_prefix_for(
        ctx.html_document,
        attribute_name,
        actual,
        expected,
        insensitive,
    )
}

fn attribute_value_dash_prefix_for(
    html_document: bool,
    attribute_name: &str,
    actual: &str,
    expected: &str,
    insensitive: bool,
) -> bool {
    let Some(prefix) = actual.get(..expected.len()) else {
        return false;
    };
    attribute_value_eq_for(html_document, attribute_name, prefix, expected, insensitive)
        && actual
            .get(expected.len()..)
            .is_some_and(|suffix| suffix.starts_with('-'))
}

fn attribute_value_starts_with(actual: &str, expected: &str, insensitive: bool) -> bool {
    if insensitive {
        actual
            .to_ascii_lowercase()
            .starts_with(&expected.to_ascii_lowercase())
    } else {
        actual.starts_with(expected)
    }
}

fn attribute_value_ends_with(actual: &str, expected: &str, insensitive: bool) -> bool {
    if insensitive {
        actual
            .to_ascii_lowercase()
            .ends_with(&expected.to_ascii_lowercase())
    } else {
        actual.ends_with(expected)
    }
}

fn attribute_value_contains(actual: &str, expected: &str, insensitive: bool) -> bool {
    if insensitive {
        actual
            .to_ascii_lowercase()
            .contains(&expected.to_ascii_lowercase())
    } else {
        actual.contains(expected)
    }
}

/// A registered rule: a selector chain (rightmost = subject) + declarations.
#[derive(Debug, Clone)]
struct Rule {
    origin: StylesheetOrigin,
    /// Compounds left-to-right; `combinators[i]` links `chain[i]` to `chain[i+1]`.
    /// Compounds are interned: equal compounds of different rules share one
    /// allocation (Code-OSS repeats a few thousand distinct compounds tens of
    /// thousands of times).
    chain: SelectorChain,
    combinators: Box<[Combinator]>,
    declarations: Rc<[(Rc<str>, Rc<str>)]>,
    specificity: u32,
    order: u32,
    /// `None` identifies process/application styles registered by native AOT.
    /// Browser page styles use a loader-owned id so navigation can release
    /// only that page's rules without deleting the host application's CSS.
    owner: Option<u64>,
    document_root: Option<NodeId>,
    /// Pseudo-elements participate in their own cascade and never style the
    /// originating element's principal box.
    pseudo_element: Option<Box<str>>,
    /// Required features on the target's ancestor chain. This is only a
    /// no-false-negative prefilter; the complete matcher remains authoritative.
    ancestor_filter: AncestorBloom,
}

thread_local! {
    static RULE_SET: RefCell<RuleSet> = RefCell::new(RuleSet::default());
    /// Intern pool for CSS declaration property names and values. Compiled
    /// stylesheets (e.g. Code-OSS's 12,500+ rules) repeat the same property
    /// names and values hundreds of times; sharing `Rc<str>` eliminates tens of
    /// thousands of duplicate `Box<str>` allocations.
    static CSS_STR_POOL: RefCell<HashSet<Rc<str>>> = RefCell::new(HashSet::new());
    static STYLE_GENERATION: Cell<u64> = const { Cell::new(1) };
    /// Bit 0: any rule. Bit 1: sibling. Bit 2: relational. Bit 3: structural.
    /// Bit 4: sibling-scoped :has(). Bit 5: `style` attribute selector.
    /// Bit 6: transitions. Bit 7: counters or quotes.
    /// Hot DOM mutations read this cell instead of borrowing `RULES`.
    ///
    /// The dependency-flag readers (sibling, relational, structural,
    /// sibling-scoped `:has()`, `style` attribute), which only gate mutation
    /// invalidation, do not run a deferred compiled registration (see
    /// [`defer_compiled_rules`]); `has_rules`, `has_position_dependent_rules`
    /// and `generation` do, since they also gate style and layout reads.
    static RULE_FLAGS: Cell<u16> = const { Cell::new(0) };
    /// Compiled stylesheet registration this thread has not run yet; see
    /// [`defer_compiled_rules`].
    static DEFERRED_RULES: Cell<Option<fn()>> = const { Cell::new(None) };
}

/// This thread's rule set. Every access first runs any deferred compiled
/// stylesheet registration, so no matching, cascade, invalidation-anchor or
/// rule-set mutation ever observes the rule set without the compiled rules.
static RULES: RuleSetAccess = RuleSetAccess;

struct RuleSetAccess;

impl RuleSetAccess {
    #[inline]
    fn with<R>(&'static self, f: impl FnOnce(&RefCell<RuleSet>) -> R) -> R {
        run_deferred_rules();
        RULE_SET.with(f)
    }
}

#[inline]
fn run_deferred_rules() {
    // Taken before running, so the registration's own rule-set accesses
    // do not re-enter it.
    if let Some(register) = DEFERRED_RULES.with(Cell::take) {
        register();
    }
}

/// Defers this thread's compiled stylesheet registration (`register`, the
/// generated `register_styles`) until the thread first reads or changes its
/// rule set, reads the style generation, or asks whether it has any rules.
///
/// Rules are thread-local, and a `worker_threads` worker re-runs the
/// compiled entry on its own thread, so each worker would otherwise build
/// its own copy of every bundled stylesheet rule even though workers almost
/// never style a document. A worker still creates the host document skeleton
/// (e.g. for `self.document` lookups), whose appends consult the dependency
/// flags, so those flags deliberately do not run the registration. That is
/// safe because they only decide how much to invalidate after a mutation,
/// and nothing can be cached yet: every style, selector-context and layout
/// read goes through `generation`, `has_rules` or the rule set first, and
/// the registration then refreshes the flags and bumps the generation like a
/// stylesheet added at runtime, so every older cache entry is stale. A
/// pending registration replaced by a second call runs first, preserving
/// registration order.
pub fn defer_compiled_rules(register: fn()) {
    run_deferred_rules();
    DEFERRED_RULES.with(|deferred| deferred.set(Some(register)));
}

fn pack_rule_flags(rules: &RuleSet) -> u16 {
    let mut flags = 0u16;
    if !rules.rules.is_empty() {
        flags |= 1;
    }
    if rules.has_sibling_dependencies() {
        flags |= 2;
    }
    if rules.has_relational_dependencies() {
        flags |= 4;
    }
    if rules.has_structural_dependencies() {
        flags |= 8;
    }
    if rules.has_sibling_scoped_relational() {
        flags |= 16;
    }
    if rules.has_style_attribute_dependencies() {
        flags |= 32;
    }
    if rules.has_match_volatile_rules() {
        flags |= 256;
    }
    if rules.has_transition_rules() {
        flags |= 64;
    }
    if rules.has_counter_rules() {
        flags |= 128;
    }
    flags
}

fn refresh_rule_flags() {
    let flags = RULES.with(|rules| pack_rule_flags(&rules.borrow()));
    RULE_FLAGS.with(|cell| cell.set(flags));
}

fn bump_generation() {
    STYLE_GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));
    // Not a pure append: earlier generations can no longer be diffed.
    APPEND_HISTORY.with(|history| history.borrow_mut().clear());
}

thread_local! {
    /// `(generation, rule count, rule flags)` after each pure rule append since
    /// the last other stylesheet change. See [`appended_rules_since`].
    static APPEND_HISTORY: RefCell<Vec<(u64, usize, u16)>> = const { RefCell::new(Vec::new()) };
}

/// Appends remembered for [`appended_rules_since`]; older ones read as unknown.
const APPEND_HISTORY_MAX: usize = 256;

/// Rules were only appended: bump the generation but remember where the
/// previous generation's rule list ended.
fn bump_generation_appended(before: (u64, usize, u16)) {
    STYLE_GENERATION.with(|generation| generation.set(generation.get().wrapping_add(1)));
    let after = (
        generation(),
        RULES.with(|rules| rules.borrow().rules.len()),
        RULE_FLAGS.with(Cell::get),
    );
    APPEND_HISTORY.with(|history| {
        let mut history = history.borrow_mut();
        if history.last().map(|entry| entry.0) != Some(before.0) {
            history.clear();
            history.push(before);
        }
        history.push(after);
        if history.len() > APPEND_HISTORY_MAX {
            let excess = history.len() - APPEND_HISTORY_MAX;
            history.drain(..excess);
        }
    });
}

/// Indices of the rules appended since stylesheet `generation`, when every
/// change since then appended rules and none changed the rule-set flags
/// (sibling, relational, structural, volatile, transition). `None` when the
/// difference is unknown: a removal, a scope or `@keyframes` change, or history
/// too old.
pub fn appended_rules_since(generation: u64) -> Option<std::ops::Range<usize>> {
    if generation == self::generation() {
        let len = RULES.with(|rules| rules.borrow().rules.len());
        return Some(len..len);
    }
    let flags = RULE_FLAGS.with(Cell::get);
    let start = APPEND_HISTORY.with(|history| {
        history
            .borrow()
            .iter()
            .find(|entry| entry.0 == generation)
            .map(|entry| (entry.1, entry.2))
    })?;
    // Bit 0 only says "some rule exists"; the dependency bits must match.
    if (start.1 | 1) != (flags | 1) {
        return None;
    }
    let len = RULES.with(|rules| rules.borrow().rules.len());
    (start.0 <= len).then_some(start.0..len)
}

/// Whether any rule in `range` (from [`appended_rules_since`]) may style element
/// `node`: its principal box or one of its pseudo-elements. Container-query
/// rules always count.
pub fn appended_rules_may_match(
    document: &Document,
    node: NodeId,
    range: std::ops::Range<usize>,
) -> bool {
    if document.get_node(node).node_type != NodeType::Element {
        return false;
    }
    RULES.with(|rules| {
        let rules = rules.borrow();
        let Some(appended) = rules.rules.get(range) else {
            return true;
        };
        let scope = rules.document_scope_for_node(document, node);
        appended.iter().any(|rule| {
            if rule.chain.is_empty()
                || rule
                    .declarations
                    .iter()
                    .any(|(property, _)| property.as_ref() == CONTAINER_QUERY_MARKER)
            {
                return true;
            }
            rule_matches_document_scope(rule, scope)
                && matches_chain_node(
                    document,
                    node,
                    &rule.chain,
                    &rule.combinators,
                    rule.chain.len() - 1,
                    None,
                    None,
                )
        })
    })
}

/// `@keyframes` changed: computed styles depending on them are stale.
pub(crate) fn note_animation_rules_changed() {
    bump_generation();
}

pub fn generation() -> u64 {
    // Every style, selector-context and layout cache is keyed by this, so
    // reading it is a styled read: run any deferred registration first.
    run_deferred_rules();
    STYLE_GENERATION.with(Cell::get)
}

/// Blink's descendant invalidation sets for class changes
/// (`RuleFeatureSet::CollectFeaturesFromSelector`): the classes that appear
/// in a compound left of a descendant/child combinator. Toggling any other
/// class can only change the element's own matched rules. `None` when the
/// sheet has a selector this summary cannot bound (`:not()`/`:has()` or an
/// attribute selector off the subject, sibling or relational combinators,
/// match-volatile rules); callers then invalidate the whole subtree.
/// Pseudo-element rules count their subject classes too, since the generated
/// box is a child of the element. Classes are ASCII-lowercased (quirks mode
/// matches them case-insensitively).
fn descendant_class_features() -> Option<std::rc::Rc<std::collections::HashSet<String>>> {
    thread_local! {
        static FEATURES: RefCell<Option<(u64, Option<std::rc::Rc<std::collections::HashSet<String>>>)>> =
            const { RefCell::new(None) };
    }
    let generation = generation();
    if let Some(hit) = FEATURES.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|(cached, _)| *cached == generation)
            .map(|(_, features)| features.clone())
    }) {
        return hit;
    }
    let features = RULES.with(|rules| {
        let rules = rules.borrow();
        if rules.has_sibling_dependencies()
            || rules.has_relational_dependencies()
            || rules.has_match_volatile_rules()
        {
            return None;
        }
        let mut classes = std::collections::HashSet::new();
        for rule in &rules.rules {
            let subject = rule.chain.len().saturating_sub(1);
            for (index, compound) in rule.chain.iter().enumerate() {
                let off_subject = index < subject;
                if off_subject || rule.pseudo_element.is_some() {
                    if !compound.attributes.is_empty()
                        || compound.pseudo_classes.iter().any(|pseudo| {
                            matches!(pseudo, PseudoClass::Not(_) | PseudoClass::Has(_))
                        })
                    {
                        return None;
                    }
                    classes.extend(
                        compound
                            .classes
                            .iter()
                            .map(|class| class.to_ascii_lowercase()),
                    );
                }
            }
        }
        Some(std::rc::Rc::new(classes))
    });
    FEATURES.with(|slot| *slot.borrow_mut() = Some((generation, features.clone())));
    features
}

/// `true` when changing `class` on an element can change the matched rules
/// of its descendants (or the sheet is too complex to tell).
pub(crate) fn class_change_reaches_descendants(class: &str) -> bool {
    descendant_class_features().is_none_or(|classes| classes.contains(&class.to_ascii_lowercase()))
}

pub(crate) fn has_sibling_dependencies() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 2 != 0)
}
/// `+`/`~` combinators: an attribute edit can restyle following siblings.
pub fn has_sibling_selectors() -> bool {
    has_sibling_dependencies()
}

/// `:has()`-style selectors: a mutation can restyle any ancestor.
pub fn has_relational_selectors() -> bool {
    has_relational_dependencies()
}

pub(crate) fn has_relational_dependencies() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 4 != 0)
}

/// Sibling, structural, and relational selectors can change when a node moves.
pub fn tree_order_affects_matching() -> bool {
    has_sibling_dependencies() || has_structural_dependencies() || has_relational_dependencies()
}

/// A `:has()` argument starts with a sibling combinator, so preceding siblings
/// of a mutated node (and of its ancestors) can change.
pub(crate) fn has_sibling_scoped_relational() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 16 != 0)
}

/// Whether `ctx` can anchor a `:has()` compound; see `RuleSet::relational_anchor`.
pub(crate) fn relational_anchor(ctx: &SelectorContext) -> Option<u8> {
    RULES.with(|rules| rules.borrow().relational_anchor(ctx))
}

pub(crate) fn positional_anchor_matches(
    ctx: &SelectorContext,
    parent: &SelectorContext,
    ancestors: AncestorBloom,
    siblings_only: bool,
) -> bool {
    RULES.with(|rules| {
        rules
            .borrow()
            .positional_anchor_matches(ctx, parent, ancestors, siblings_only)
    })
}

pub(crate) fn following_anchor_matches(
    ctx: &SelectorContext,
    parent: &SelectorContext,
    ancestors: AncestorBloom,
    position: FollowingPosition,
) -> bool {
    RULES.with(|rules| {
        rules
            .borrow()
            .following_anchor_matches(ctx, parent, ancestors, position)
    })
}

pub(crate) fn removal_anchor_matches(
    ctx: &SelectorContext,
    parent: &SelectorContext,
    ancestors: AncestorBloom,
    later: bool,
) -> bool {
    RULES.with(|rules| {
        rules
            .borrow()
            .removal_anchor_matches(ctx, parent, ancestors, later)
    })
}

pub(crate) fn following_of_type_needed(parent: &SelectorContext, ancestors: AncestorBloom) -> bool {
    RULES.with(|rules| rules.borrow().following_of_type_needed(parent, ancestors))
}

pub(crate) fn following_scan(parent: &SelectorContext, ancestors: AncestorBloom) -> FollowingScan {
    RULES.with(|rules| rules.borrow().following_scan(parent, ancestors))
}

pub(crate) fn sibling_any_anchor_matches(
    ctx: &SelectorContext,
    parent: &SelectorContext,
    ancestors: AncestorBloom,
) -> bool {
    RULES.with(|rules| {
        rules
            .borrow()
            .sibling_any_anchor_matches(ctx, parent, ancestors)
    })
}

/// Features on the ancestor chain shared by the children of `parent`.
pub(crate) fn children_ancestor_bloom(document: &Document, parent: NodeId) -> AncestorBloom {
    AncestorBloom::for_children_of(document, parent)
}

pub(crate) fn empty_anchor_matches(ctx: &SelectorContext) -> bool {
    RULES.with(|rules| rules.borrow().empty_anchor_matches(ctx))
}

/// Whether any selector observes the `style` attribute.
pub(crate) fn has_style_attribute_dependencies() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 32 != 0)
}

pub(crate) fn has_structural_dependencies() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 8 != 0)
}

const CONTAINER_QUERY_MARKER: &str = "__w3cos_container_query";

fn rule_has_container_query(rule: &Rule) -> bool {
    rule.declarations
        .iter()
        .any(|(property, _)| property.as_ref() == CONTAINER_QUERY_MARKER)
}

/// Register a stylesheet rule. Comma-separated selector groups are split into
/// independent rules. One syntactically invalid selector invalidates the
/// complete selector list, as required by CSS 2.1.
pub fn register_rule(selector: &str, declarations: &[(&str, &str)]) {
    register_rule_with_owner(None, StylesheetOrigin::Author, selector, declarations);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StylesheetOrigin {
    User,
    Author,
}

fn cascade_rank(origin: StylesheetOrigin, important: bool) -> usize {
    match (origin, important) {
        (StylesheetOrigin::User, false) => 0,
        (StylesheetOrigin::Author, false) => 1,
        (StylesheetOrigin::Author, true) => 2,
        (StylesheetOrigin::User, true) => 3,
    }
}

/// Register a user-origin rule without changing its selector specificity.
pub fn register_user_rule(selector: &str, declarations: &[(&str, &str)]) {
    register_rule_with_owner(None, StylesheetOrigin::User, selector, declarations);
}

/// Register one page-owned Browser rule.
pub fn register_rule_for_owner(owner: u64, selector: &str, declarations: &[(&str, &str)]) {
    register_rule_with_owner(
        Some(owner),
        StylesheetOrigin::Author,
        selector,
        declarations,
    );
}

/// Register author CSS for an embedded document, not its host document.
pub fn register_rule_for_document(
    owner: u64,
    root: NodeId,
    selector: &str,
    declarations: &[(&str, &str)],
) {
    register_document_scope(owner, root);
    if declarations.is_empty() {
        return;
    }
    if let Some(parsed) = parse_selector_list(selector) {
        register_parsed_rules(
            Some(owner),
            Some(root),
            StylesheetOrigin::Author,
            parsed,
            declarations,
        );
    }
}

/// Establish a document boundary even when it has no author stylesheet.
/// The loader releases both the boundary and its rules with `clear_owner`.
pub fn register_document_scope(owner: u64, root: NodeId) {
    let changed =
        RULES.with(|rules| rules.borrow_mut().document_roots.insert(root, owner) != Some(owner));
    if changed {
        bump_generation();
    }
}

fn register_rule_with_owner(
    owner: Option<u64>,
    origin: StylesheetOrigin,
    selector: &str,
    declarations: &[(&str, &str)],
) {
    if declarations.is_empty() {
        return;
    }
    let Some(parsed) = parse_selector_list(selector) else {
        return;
    };
    register_parsed_rules(owner, None, origin, parsed, declarations);
}

fn parse_selector_list(
    selector: &str,
) -> Option<Vec<(Vec<CompoundSelector>, Vec<Combinator>, Option<String>)>> {
    split_selector_group(selector)
        .into_iter()
        .map(|single| {
            let (single, pseudo_element) = strip_terminal_pseudo_element(&single);
            parse_selector_chain_cached(&single).map(|parsed| {
                (
                    parsed.chain.clone(),
                    parsed.combinators.clone(),
                    pseudo_element,
                )
            })
        })
        .collect()
}

/// Validate a complete selector list, including terminal pseudo-elements.
/// DOM query APIs use this to distinguish invalid syntax from a valid
/// pseudo-element selector, which can never match an Element.
pub fn selector_list_is_valid(selector: &str) -> bool {
    parse_selector_list(selector).is_some()
}

/// Compile one authored selector list into the versioned bytecode consumed by
/// [`register_compiled_rule`]. Static ESM CSS uses this at W3COS build time;
/// dynamic stylesheets continue to call [`register_rule`].
pub fn compile_selector_bytecode(selector: &str) -> Option<Vec<Vec<u8>>> {
    parse_selector_list(selector).map(|parsed| {
        parsed
            .into_iter()
            .map(|(chain, combinators, pseudo_element)| {
                selector_bytecode::encode(&chain, &combinators, pseudo_element.as_deref())
            })
            .collect()
    })
}

/// Register a selector that was parsed and encoded by
/// [`compile_selector_bytecode`] during AOT compilation.
pub fn register_compiled_rule(bytecode: &[u8], declarations: &[(&str, &str)]) {
    if declarations.is_empty() {
        return;
    }
    let Some((chain, combinators, pseudo_element)) = selector_bytecode::decode(bytecode) else {
        return;
    };
    register_parsed_rules(
        None,
        None,
        StylesheetOrigin::Author,
        vec![(chain, combinators, pseudo_element)],
        declarations,
    );
}

fn register_parsed_rules(
    owner: Option<u64>,
    document_root: Option<NodeId>,
    origin: StylesheetOrigin,
    parsed: Vec<(Vec<CompoundSelector>, Vec<Combinator>, Option<String>)>,
    declarations: &[(&str, &str)],
) {
    let before = (
        generation(),
        RULES.with(|rules| rules.borrow().rules.len()),
        RULE_FLAGS.with(Cell::get),
    );
    let added = RULES.with(|rules| {
        let mut rules = rules.borrow_mut();
        let initial_len = rules.rules.len();
        let shared_declarations: Rc<[(Rc<str>, Rc<str>)]> = CSS_STR_POOL.with(|pool| {
            let mut pool = pool.borrow_mut();
            let mut intern = |text: &str| -> Rc<str> {
                if let Some(existing) = pool.get(text) {
                    Rc::clone(existing)
                } else {
                    let rc: Rc<str> = Rc::from(text);
                    pool.insert(Rc::clone(&rc));
                    rc
                }
            };
            declarations
                .iter()
                .map(|(p, v)| (intern(p), intern(v)))
                .collect()
        });
        for (chain, combinators, pseudo_element) in parsed {
            let specificity = chain.iter().map(CompoundSelector::specificity).sum();
            let ancestor_filter = AncestorBloom::for_rule(&chain, &combinators);
            let order = rules.rules.len() as u32;
            rules.push(Rule {
                origin,
                chain: SelectorChain::intern(chain),
                combinators: combinators.into_boxed_slice(),
                declarations: Rc::clone(&shared_declarations),
                specificity,
                order,
                owner,
                document_root,
                pseudo_element: pseudo_element.map(String::into_boxed_str),
                ancestor_filter,
            });
        }
        rules.rules.len() != initial_len
    });
    if added {
        refresh_rule_flags();
        bump_generation_appended(before);
    }
}

fn strip_trailing_pseudo_element_classes(lower: &str) -> (&str, &str) {
    // CSS Overflow 5 allows :target-current (and related) after
    // ::scroll-marker. Longer suffixes first.
    for suffix in [
        ":target-current",
        ":target-before",
        ":target-after",
        ":focus-visible",
        ":focus",
        ":hover",
        ":active",
    ] {
        if lower.ends_with(suffix) {
            return (&lower[..lower.len() - suffix.len()], suffix);
        }
    }
    (lower, "")
}

fn strip_terminal_pseudo_element(selector: &str) -> (String, Option<String>) {
    let selector = selector.trim_end();
    let lower = selector.to_ascii_lowercase();
    let (base, classes) = strip_trailing_pseudo_element_classes(&lower);
    // Longer authored forms first so ::column::scroll-marker wins over
    // ::scroll-marker or ::column.
    for (authored, canonical) in [
        ("::column::scroll-marker", "::column::scroll-marker"),
        ("::scroll-marker-group", "::scroll-marker-group"),
        ("::scroll-marker", "::scroll-marker"),
        ("::column", "::column"),
        ("::first-letter", "::first-letter"),
        ("::first-line", "::first-line"),
        (":first-letter", "::first-letter"),
        (":first-line", "::first-line"),
        ("::before", "::before"),
        ("::after", "::after"),
        (":before", "::before"),
        (":after", "::after"),
    ] {
        if base.ends_with(authored) {
            let authored_len = authored.len() + classes.len();
            let subject = &selector[..selector.len() - authored_len];
            // A pseudo-element without a compound selector has an implicit
            // universal subject. Keep the preceding combinator: `div :after`
            // targets descendants of div, not div's own ::after box.
            let implicit_subject = subject.chars().last().is_some_and(|character| {
                character.is_ascii_whitespace() || matches!(character, '>' | '+' | '~')
            });
            let name = if classes.is_empty() {
                canonical.to_string()
            } else {
                format!("{canonical}{classes}")
            };
            return (
                if subject.trim().is_empty() {
                    "*".to_string()
                } else if implicit_subject {
                    format!("{subject}*")
                } else {
                    subject.to_string()
                },
                Some(name),
            );
        }
    }
    (selector.to_string(), None)
}

/// Remove Browser rules owned by one page/loader while preserving native AOT
/// and other page contexts.
pub fn clear_owner(owner: u64) {
    // Loaders can be retained by another thread-local and dropped during
    // thread teardown after this registry has already been destroyed.
    // Cleanup is idempotent, so a late teardown must become a no-op instead
    // of panicking on TLS destruction order. A still-deferred compiled
    // registration only adds owner-less rules, so it need not run here.
    let removed = RULE_SET.try_with(|rules| {
        let mut rules = rules.borrow_mut();
        let initial_len = rules.rules.len();
        let initial_roots = rules.document_roots.len();
        rules.rules.retain(|rule| rule.owner != Some(owner));
        rules
            .document_roots
            .retain(|_, root_owner| *root_owner != owner);
        rules.rebuild_index();
        rules.rules.len() != initial_len || rules.document_roots.len() != initial_roots
    });
    if matches!(removed, Ok(true)) {
        refresh_rule_flags();
        bump_generation();
    }
}

/// Remove all registered rules.
pub fn clear_rules() {
    let removed = RULES.with(|rules| {
        let mut rules = rules.borrow_mut();
        let removed = !rules.rules.is_empty() || !rules.document_roots.is_empty();
        *rules = RuleSet::default();
        removed
    });
    let removed = crate::animation::clear_keyframes_owner(None) || removed;
    CSS_STR_POOL.with(|pool| {
        let mut pool = pool.borrow_mut();
        pool.clear();
        pool.shrink_to_fit();
    });
    if removed {
        refresh_rule_flags();
        bump_generation();
    }
}

/// Number of registered rules (after comma-group splitting).
pub fn rule_count() -> usize {
    RULES.with(|rules| rules.borrow().rules.len())
}

/// Whether a declaration can give an element a `transition` the runtime
/// samples (`left` or `transform`). `parse_transition` reads only the first
/// token of the shorthand, so this mirrors that and stays conservative for
/// anything it cannot resolve statically (`var()`, CSS-wide keywords).
pub(crate) fn declares_sampled_transition(property: &str, value: &str) -> bool {
    if !property.eq_ignore_ascii_case("transition") {
        return false;
    }
    let (value, _) = declaration_value_and_importance(value);
    let value = value.trim();
    if value.is_empty() || value.eq_ignore_ascii_case("none") {
        return false;
    }
    if value.contains("var(") || value.contains("VAR(") {
        return true;
    }
    let first = value.split_whitespace().next().unwrap_or("");
    ["all", "transform", "left"]
        .iter()
        .any(|name| first.eq_ignore_ascii_case(name))
        || ["inherit", "initial", "unset", "revert", "revert-layer"]
            .iter()
            .any(|keyword| value.eq_ignore_ascii_case(keyword))
}

/// Whether some registered rule that declares a sampled transition matches
/// `node` (as the element itself or as the origin of a generated pseudo
/// element). Cheaper than a computed style, and never a false negative.
pub(crate) fn node_matches_motion_rule(document: &Document, node: NodeId) -> bool {
    RULES.with(|rules| {
        let rules = rules.borrow();
        rules.has_motion_rules()
            && rules.motion_rules().any(|rule| {
                matches_chain_node(
                    document,
                    node,
                    &rule.chain,
                    &rule.combinators,
                    rule.chain.len() - 1,
                    None,
                    None,
                )
            })
    })
}

/// Matched-rule lists stay valid across inline-style-only edits unless a
/// rule depends on container size or the `style` attribute.
pub(crate) fn matched_rules_survive_inline_style_edits() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 256 == 0)
}

/// Whether any rules are registered — fast path for the DOM walk.
thread_local! {
    /// (stylesheet generation, some rule declares an animation) memo.
    static ANIMATION_RULES_MEMO: Cell<Option<(u64, bool)>> = const { Cell::new(None) };
}

/// Some registered rule declares an animation property (the shorthand or an
/// animation longhand) or the all shorthand, which can reset it. Without
/// one, and without an inline animation, no element can have a CSS
/// animation to start. Memoized per stylesheet generation.
pub fn has_animation_rules() -> bool {
    let generation = self::generation();
    if let Some((memo_generation, any)) = ANIMATION_RULES_MEMO.with(Cell::get)
        && memo_generation == generation
    {
        return any;
    }
    let any = RULES.with(|rules| {
        rules.borrow().rules.iter().any(|rule| {
            rule.declarations.iter().any(|(property, _)| {
                let property = property.trim();
                property.eq_ignore_ascii_case("all")
                    || property
                        .get(..9)
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("animation"))
            })
        })
    });
    ANIMATION_RULES_MEMO.with(|memo| memo.set(Some((generation, any))));
    any
}

/// Some registered rule declares `transition*`. Without one (and without an
/// inline transition) a class or style edit cannot start a CSS transition,
/// so callers skip the before/after style snapshots.
pub fn has_transition_rules() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 64 != 0)
}

/// Some rule declares `counter-*`, `quotes`, or a `content` that reads a
/// counter or quote: inserting or removing a box can renumber later boxes.
pub fn has_counter_rules() -> bool {
    RULE_FLAGS.with(|cell| cell.get() & 128 != 0)
}

pub(crate) fn declaration_uses_counters(property: &str, value: &str) -> bool {
    rule_set::declaration_uses_counters(property, value)
}

/// `!important` declarations of the matched rules in cascade order.
pub(crate) fn important_declarations_for_rules(matched: &[u32]) -> Vec<(String, String)> {
    if matched.is_empty() {
        return Vec::new();
    }
    RULES.with(|rules| {
        let rules = rules.borrow();
        let mut out = Vec::new();
        for &index in matched {
            let Some(rule) = rules.rules.get(index as usize) else {
                continue;
            };
            for (property, value) in rule.declarations.iter() {
                let (value, important) = declaration_value_and_importance(value);
                if important && property.as_ref() != CONTAINER_QUERY_MARKER {
                    out.push((property.to_string(), value.to_string()));
                }
            }
        }
        out
    })
}

/// Whether any of the matched principal rules declares a transition.
pub(crate) fn rules_declare_transition(matched: &[u32]) -> bool {
    RULES.with(|rules| {
        let rules = rules.borrow();
        matched.iter().any(|&index| {
            rules.rules.get(index as usize).is_some_and(|rule| {
                rule.declarations
                    .iter()
                    .any(|(property, _)| property.starts_with("transition"))
            })
        })
    })
}

/// Whether any pseudo-element rule declares a transition (memoized per
/// stylesheet generation).
pub(crate) fn pseudo_rules_declare_transition() -> bool {
    thread_local! {
        static MEMO: Cell<(u64, bool)> = const { Cell::new((0, false)) };
    }
    let generation = generation();
    let (memo_generation, memo) = MEMO.with(Cell::get);
    if memo_generation == generation {
        return memo;
    }
    let value = RULES.with(|rules| {
        rules.borrow().rules.iter().any(|rule| {
            rule.pseudo_element.is_some()
                && rule
                    .declarations
                    .iter()
                    .any(|(property, _)| property.starts_with("transition"))
        })
    });
    MEMO.with(|cell| cell.set((generation, value)));
    value
}

pub fn has_rules() -> bool {
    // Also gates style and layout reads, so it runs any deferred
    // registration; only the dependency flags below stay lazy.
    run_deferred_rules();
    RULE_FLAGS.with(|cell| cell.get() & 1 != 0)
}

/// Sibling, structural, or relational selectors can give two elements with
/// the same attributes different computed styles. Callers that reuse a
/// cascaded style across elements must fall back while this is set.
pub fn has_position_dependent_rules() -> bool {
    run_deferred_rules();
    RULE_FLAGS.with(|cell| cell.get() & (2 | 4 | 8) != 0)
}

/// Indices of the principal-box rules matching `node`, in (specificity,
/// order) order. Blink's ElementRuleCollector produces the same list of
/// matched rules; the MatchedPropertiesCache is keyed by it, so a cache hit
/// never materializes declaration strings.
pub(crate) fn matching_rule_indices_for_node(document: &Document, node: NodeId) -> Vec<u32> {
    let ancestor_bloom = LazyAncestorBloom::new(|| AncestorBloom::for_node(document, node), false);
    RULES.with(|rules| {
        let rules = rules.borrow();
        let document_scope = rules.document_scope_for_node(document, node);
        let mut matched: Vec<u32> = Vec::new();
        rules.for_each_candidate_bucket(document, node, |bucket| {
            for &index in bucket {
                let rule = &rules.rules[index];
                if rule.pseudo_element.is_none()
                    && rule_matches_document_scope(rule, document_scope)
                    && ancestor_bloom.might_contain(rule.ancestor_filter)
                    && matches_chain_node(
                        document,
                        node,
                        &rule.chain,
                        &rule.combinators,
                        rule.chain.len() - 1,
                        None,
                        None,
                    )
                    && rule
                        .declarations
                        .iter()
                        .filter(|(property, _)| property.as_ref() == CONTAINER_QUERY_MARKER)
                        .all(|(_, query)| container_query_matches(&rules, document, node, query))
                {
                    matched.push(index as u32);
                }
            }
        });
        matched.sort_unstable_by_key(|&index| {
            let rule = &rules.rules[index as usize];
            (rule.specificity, rule.order, index)
        });
        matched.dedup();
        matched
    })
}

/// Cascade-ordered declarations of rules from [`matching_rule_indices_for_node`].
pub(crate) fn cascade_declarations_for_rules(matched: &[u32]) -> Vec<CascadeDeclaration> {
    if matched.is_empty() {
        return Vec::new();
    }
    RULES.with(|rules| {
        let rules = rules.borrow();
        let mut buckets: [Vec<_>; 4] = std::array::from_fn(|_| Vec::new());
        for &index in matched {
            let rule = &rules.rules[index as usize];
            for (prop, value) in rule.declarations.iter() {
                if prop.as_ref() != CONTAINER_QUERY_MARKER {
                    let (value, is_important) = declaration_value_and_importance(value);
                    let declaration = CascadeDeclaration {
                        origin: rule.origin,
                        property: prop.to_string(),
                        value: value.to_string(),
                        specificity: rule.specificity,
                        important: is_important,
                    };
                    buckets[cascade_rank(rule.origin, is_important)].push(declaration);
                }
            }
        }
        buckets.into_iter().flatten().collect()
    })
}

/// Declarations of every rule matching the given element, ordered for
/// application: ascending (specificity, registration order) so that applying
/// them sequentially leaves the winning value last. Each declaration carries
/// its rule's specificity.
///
/// `ancestors` is the element's ancestor chain, nearest parent LAST.
pub fn matching_declarations(
    tag: &str,
    id: Option<&str>,
    classes: &[&str],
    ancestors: &[SelectorContext],
) -> Vec<(String, String, u32)> {
    let ctx = SelectorContext::new(tag, id, classes);
    matching_declarations_for_context(&ctx, ancestors)
}

pub fn matching_declarations_for_context(
    ctx: &SelectorContext,
    ancestors: &[SelectorContext],
) -> Vec<(String, String, u32)> {
    let ancestor_bloom = LazyAncestorBloom::new(
        || AncestorBloom::for_contexts(ancestors),
        ancestors.is_empty(),
    );
    RULES.with(|rules| {
        let rules = rules.borrow();
        let mut matched: Vec<&Rule> = rules
            .candidate_indices_for_context(ctx)
            .into_iter()
            .map(|index| &rules.rules[index])
            .filter(|rule| {
                rule.pseudo_element.is_none()
                    && rule.document_root.is_none()
                    && !rule_has_container_query(rule)
                    && ancestor_bloom.might_contain(rule.ancestor_filter)
                    && rule_matches(rule, &ctx, ancestors)
            })
            .collect();
        w3cos_std::cold_sort::sort_by_key(&mut matched, |rule| (rule.specificity, rule.order));
        let mut buckets: [Vec<_>; 4] = std::array::from_fn(|_| Vec::new());
        for rule in matched {
            for (prop, value) in rule.declarations.iter() {
                if prop.as_ref() != CONTAINER_QUERY_MARKER {
                    let (value, is_important) = declaration_value_and_importance(value);
                    let declaration = (prop.to_string(), value.to_string(), rule.specificity);
                    buckets[cascade_rank(rule.origin, is_important)].push(declaration);
                }
            }
        }
        buckets.into_iter().flatten().collect()
    })
}

#[cfg(test)]
fn candidate_rule_count_for_context(ctx: &SelectorContext) -> usize {
    RULES.with(|rules| rules.borrow().candidate_indices_for_context(ctx).len())
}

#[cfg(test)]
fn ancestor_filtered_candidate_rule_count_for_context(
    ctx: &SelectorContext,
    ancestors: &[SelectorContext],
) -> usize {
    let ancestor_bloom = LazyAncestorBloom::new(
        || AncestorBloom::for_contexts(ancestors),
        ancestors.is_empty(),
    );
    RULES.with(|rules| {
        let rules = rules.borrow();
        rules
            .candidate_indices_for_context(ctx)
            .into_iter()
            .filter(|index| ancestor_bloom.might_contain(rules.rules[*index].ancestor_filter))
            .count()
    })
}

fn matched_property_value(
    rules: &[Rule],
    document: &Document,
    node: NodeId,
    document_scope: Option<NodeId>,
    property: &str,
) -> Option<String> {
    let ancestor_bloom = LazyAncestorBloom::new(|| AncestorBloom::for_node(document, node), false);
    let mut declarations = rules
        .iter()
        .filter(|rule| rule.pseudo_element.is_none() && !rule_has_container_query(rule))
        .filter(|rule| rule_matches_document_scope(rule, document_scope))
        .filter(|rule| ancestor_bloom.might_contain(rule.ancestor_filter))
        .filter(|rule| {
            matches_chain_node(
                document,
                node,
                &rule.chain,
                &rule.combinators,
                rule.chain.len() - 1,
                None,
                None,
            )
        })
        .filter_map(|rule| {
            rule.declarations
                .iter()
                .rev()
                .find(|(name, _)| name.eq_ignore_ascii_case(property))
                .map(|(_, value)| {
                    let (value, important) = declaration_value_and_importance(value);
                    (
                        cascade_rank(rule.origin, important),
                        rule.specificity,
                        rule.order,
                        value.to_string(),
                    )
                })
        })
        .collect::<Vec<_>>();
    w3cos_std::cold_sort::sort_by_key(&mut declarations, |(priority, specificity, order, _)| {
        (*priority, *specificity, *order)
    });
    declarations.pop().map(|(_, _, _, value)| value)
}

fn css_length_px(value: &str) -> Option<f32> {
    let value = value.trim();
    value
        .strip_suffix("px")
        .and_then(|number| number.trim().parse::<f32>().ok())
        .or_else(|| {
            value
                .strip_suffix("rem")
                .and_then(|number| number.trim().parse::<f32>().ok())
                .map(|number| number * 16.0)
        })
}

fn container_condition_matches(prelude: &str, width: f32, height: f32) -> bool {
    let Some(condition_start) = prelude.find('(') else {
        return false;
    };
    prelude[condition_start..].split(" and ").all(|condition| {
        let condition = condition
            .trim()
            .trim_matches(|character| character == '(' || character == ')')
            .trim();
        if let Some((feature, value)) = condition.split_once(':') {
            let Some(length) = css_length_px(value) else {
                return false;
            };
            return match feature.trim() {
                "min-width" => width >= length,
                "max-width" => width <= length,
                "min-height" => height >= length,
                "max-height" => height <= length,
                _ => false,
            };
        }
        let mut parts = condition.split_ascii_whitespace();
        let feature = parts.next().unwrap_or_default();
        let operator = parts.next().unwrap_or_default();
        let Some(length) = parts.next().and_then(css_length_px) else {
            return false;
        };
        match (feature, operator) {
            ("width", "=") => (width - length).abs() < f32::EPSILON,
            ("width", ">") => width > length,
            ("width", ">=") => width >= length,
            ("width", "<") => width < length,
            ("width", "<=") => width <= length,
            ("height", "=") => (height - length).abs() < f32::EPSILON,
            ("height", ">") => height > length,
            ("height", ">=") => height >= length,
            ("height", "<") => height < length,
            ("height", "<=") => height <= length,
            _ => false,
        }
    })
}

fn rule_matches_document_scope(rule: &Rule, scope: Option<NodeId>) -> bool {
    rule.origin == StylesheetOrigin::User || rule.document_root == scope
}

fn container_query_matches(
    rules: &RuleSet,
    document: &Document,
    node: NodeId,
    query: &str,
) -> bool {
    let scope = rules.document_scope_for_node(document, node);
    let mut ancestor = document.get_node(node).parent;
    while let Some(candidate) = ancestor {
        let container_type =
            matched_property_value(&rules.rules, document, candidate, scope, "container-type");
        if container_type
            .as_deref()
            .is_some_and(|value| matches!(value.trim(), "size" | "inline-size"))
        {
            let width = matched_property_value(&rules.rules, document, candidate, scope, "width")
                .as_deref()
                .and_then(css_length_px)
                .unwrap_or_default();
            let height = matched_property_value(&rules.rules, document, candidate, scope, "height")
                .as_deref()
                .and_then(css_length_px)
                .unwrap_or_default();
            return container_condition_matches(query, width, height);
        }
        ancestor = document.get_node(candidate).parent;
    }
    false
}

/// Declarations matching a concrete DOM element. Tree-dependent selectors
/// such as `:has()` cannot be evaluated from a flattened [`SelectorContext`],
/// so live documents use this path for cascade matching.
pub fn matching_declarations_for_node(
    document: &Document,
    node: NodeId,
) -> Vec<(String, String, u32)> {
    matching_cascade_declarations_for_node(document, node)
        .into_iter()
        .map(|declaration| {
            (
                declaration.property,
                declaration.value,
                declaration.specificity,
            )
        })
        .collect()
}

#[derive(Clone)]
pub(crate) struct CascadeDeclaration {
    pub origin: StylesheetOrigin,
    pub property: String,
    pub value: String,
    pub specificity: u32,
    pub important: bool,
}

pub(crate) fn matching_cascade_declarations_for_node(
    document: &Document,
    node: NodeId,
) -> Vec<CascadeDeclaration> {
    matching_cascade_declarations_with_stability(document, node).0
}

/// The cascade declarations plus whether they depend only on the node's own
/// style revision and the stylesheet generation. A candidate rule guarded by a
/// container query depends on layout, so its result must not be reused.
pub(crate) fn matching_cascade_declarations_with_stability(
    document: &Document,
    node: NodeId,
) -> (Vec<CascadeDeclaration>, bool) {
    let ancestor_bloom = LazyAncestorBloom::new(|| AncestorBloom::for_node(document, node), false);
    let mut stable = true;
    let declarations = RULES.with(|rules| {
        let rules = rules.borrow();
        let document_scope = rules.document_scope_for_node(document, node);
        let mut matched: Vec<&Rule> = rules
            .candidate_indices_for_node(document, node)
            .into_iter()
            .map(|index| &rules.rules[index])
            .inspect(|rule| {
                if rule.pseudo_element.is_none()
                    && rule
                        .declarations
                        .iter()
                        .any(|(property, _)| property.as_ref() == CONTAINER_QUERY_MARKER)
                {
                    stable = false;
                }
            })
            .filter(|rule| {
                rule.pseudo_element.is_none()
                    && rule_matches_document_scope(rule, document_scope)
                    && ancestor_bloom.might_contain(rule.ancestor_filter)
                    && matches_chain_node(
                        document,
                        node,
                        &rule.chain,
                        &rule.combinators,
                        rule.chain.len() - 1,
                        None,
                        None,
                    )
                    && rule
                        .declarations
                        .iter()
                        .filter(|(property, _)| property.as_ref() == CONTAINER_QUERY_MARKER)
                        .all(|(_, query)| container_query_matches(&rules, document, node, query))
            })
            .collect();
        matched.sort_by_key(|rule| (rule.specificity, rule.order));
        let mut buckets: [Vec<_>; 4] = std::array::from_fn(|_| Vec::new());
        for rule in matched {
            for (prop, value) in rule.declarations.iter() {
                if prop.as_ref() != CONTAINER_QUERY_MARKER {
                    let (value, is_important) = declaration_value_and_importance(value);
                    let declaration = CascadeDeclaration {
                        origin: rule.origin,
                        property: prop.to_string(),
                        value: value.to_string(),
                        specificity: rule.specificity,
                        important: is_important,
                    };
                    buckets[cascade_rank(rule.origin, is_important)].push(declaration);
                }
            }
        }
        buckets.into_iter().flatten().collect()
    });
    (declarations, stable)
}

/// Declarations matching one generated pseudo-element box. The selector is
/// evaluated against its originating element, while cascade results stay
/// isolated from the element's principal style.
pub fn matching_pseudo_declarations_for_node(
    document: &Document,
    node: NodeId,
    pseudo_element: &str,
) -> Vec<(String, String, u32)> {
    matching_pseudo_declarations_with_stability(document, node, pseudo_element).0
}

/// Like `matching_pseudo_declarations_for_node`, plus whether the answer is a
/// pure function of the node's style revision and the stylesheet generation.
/// A candidate guarded by a container query depends on layout, so it is not.
pub fn matching_pseudo_declarations_with_stability(
    document: &Document,
    node: NodeId,
    pseudo_element: &str,
) -> (Vec<(String, String, u32)>, bool) {
    let ancestor_bloom = LazyAncestorBloom::new(|| AncestorBloom::for_node(document, node), false);
    let mut stable = true;
    let declarations = RULES.with(|rules| {
        let rules = rules.borrow();
        let document_scope = rules.document_scope_for_node(document, node);
        let mut matched: Vec<&Rule> = rules
            .pseudo_candidate_indices_for_node(document, node)
            .into_iter()
            .map(|index| &rules.rules[index])
            .filter(|rule| rule.pseudo_element.as_deref() == Some(pseudo_element))
            .inspect(|rule| {
                if rule
                    .declarations
                    .iter()
                    .any(|(property, _)| property.as_ref() == CONTAINER_QUERY_MARKER)
                {
                    stable = false;
                }
            })
            .filter(|rule| rule_matches_document_scope(rule, document_scope))
            .filter(|rule| ancestor_bloom.might_contain(rule.ancestor_filter))
            .filter(|rule| {
                matches_chain_node(
                    document,
                    node,
                    &rule.chain,
                    &rule.combinators,
                    rule.chain.len() - 1,
                    None,
                    None,
                ) && rule
                    .declarations
                    .iter()
                    .filter(|(property, _)| property.as_ref() == CONTAINER_QUERY_MARKER)
                    .all(|(_, query)| container_query_matches(&rules, document, node, query))
            })
            .collect();
        w3cos_std::cold_sort::sort_by_key(&mut matched, |rule| (rule.specificity, rule.order));
        let mut buckets: [Vec<_>; 4] = std::array::from_fn(|_| Vec::new());
        for rule in matched {
            for (property, value) in rule.declarations.iter() {
                if property.as_ref() != CONTAINER_QUERY_MARKER {
                    let (value, is_important) = declaration_value_and_importance(value);
                    let declaration = (property.to_string(), value.to_string(), rule.specificity);
                    buckets[cascade_rank(rule.origin, is_important)].push(declaration);
                }
            }
        }
        buckets.into_iter().flatten().collect()
    });
    (declarations, stable)
}

pub(crate) fn declaration_value_and_importance(value: &str) -> (&str, bool) {
    let value = value.trim();
    let Some(marker) = value.rfind('!') else {
        return (value, false);
    };
    if value[marker + 1..].trim().eq_ignore_ascii_case("important") {
        (value[..marker].trim_end(), true)
    } else {
        (value, false)
    }
}

/// Parse and match an authored selector list without registering a stylesheet
/// rule. This is the shared selector path used by DOM `matches()`.
pub fn selector_matches_context(
    selector: &str,
    ctx: &SelectorContext,
    ancestors: &[SelectorContext],
) -> Result<bool, ()> {
    let selector = trim_css_whitespace(selector);
    if selector.is_empty() || selector.starts_with(',') || selector.ends_with(',') {
        return Err(());
    }
    let parsed = parse_selector_list_cached(selector).ok_or(())?;
    let ancestor_bloom = LazyAncestorBloom::new(
        || AncestorBloom::for_contexts(ancestors),
        ancestors.is_empty(),
    );
    Ok(parsed.iter().any(|parsed| {
        ancestor_bloom.might_contain(parsed.ancestor_filter)
            && selector_chain_matches_context(&parsed.chain, &parsed.combinators, ctx, ancestors)
    }))
}

/// Match an authored selector list directly against DOM node ids. Unlike the
/// cascade path this walks parents and siblings lazily, avoiding recursive
/// `SelectorContext` cloning for DOM API calls that may execute thousands of
/// matches against the same large document.
pub fn selector_matches_node(
    selector: &str,
    document: &Document,
    node: NodeId,
) -> Result<bool, ()> {
    selector_matches_node_with_target(selector, document, node, None)
}

/// Match a node while supplying its browsing context's decoded URL target.
/// Location state belongs to the runtime document, not to DOM attributes, so
/// browsing-context callers provide it explicitly for `:target` evaluation.
pub fn selector_matches_node_with_target(
    selector: &str,
    document: &Document,
    node: NodeId,
    target_id: Option<&str>,
) -> Result<bool, ()> {
    let selector = trim_css_whitespace(selector);
    if selector.is_empty() || selector.starts_with(',') || selector.ends_with(',') {
        return Err(());
    }
    // The overwhelmingly common DOM `matches()` input is one selector. Avoid
    // allocating a one-element selector-group Vec and owned String before the
    // cached parse. A literal comma is a conservative gate: commas nested in
    // attributes/functions take the existing group-aware path, while a true
    // selector list still preserves its parsing and short-circuit semantics.
    if !selector.contains(',') {
        let parsed = parse_selector_chain_cached(selector).ok_or(())?;
        if let Some(class) = single_class_selector(&parsed.chain, &parsed.combinators) {
            let node = document.get_node(node);
            return Ok(node.node_type == NodeType::Element
                && node
                    .class_list
                    .iter()
                    .any(|candidate| candidate.as_static() == class));
        }
        return Ok(matches_chain_node(
            document,
            node,
            &parsed.chain,
            &parsed.combinators,
            parsed.chain.len() - 1,
            target_id,
            None,
        ));
    }
    let parsed = parse_selector_list_cached(selector).ok_or(())?;
    Ok(parsed.iter().any(|parsed| {
        matches_chain_node(
            document,
            node,
            &parsed.chain,
            &parsed.combinators,
            parsed.chain.len() - 1,
            target_id,
            None,
        )
    }))
}

/// `querySelector[All]` over the descendants of `scope` in tree order.
/// Like Blink's SelectorQuery the group is parsed once (not per candidate)
/// and the walk follows sibling links without collecting the subtree.
/// A selector that does not parse matches nothing, as per-node matching did.
pub fn query_selector_descendants(
    selector: &str,
    document: &Document,
    scope: NodeId,
    limit: usize,
) -> Vec<NodeId> {
    let mut matches = Vec::new();
    let selector = trim_css_whitespace(selector);
    if selector.is_empty() || selector.starts_with(',') || selector.ends_with(',') {
        return matches;
    }
    let Some(parsed) = parse_selector_list_cached(selector) else {
        return matches;
    };
    let next_in_subtree = |node: NodeId| -> Option<NodeId> {
        if let Some(child) = document.get_node(node).first_child {
            return Some(child);
        }
        let mut current = node;
        while current != scope {
            let current_node = document.get_node(current);
            if let Some(next) = crate::node::sib(current_node.next_sibling) {
                return Some(next);
            }
            current = current_node.parent?;
        }
        None
    };
    let mut cursor = document.get_node(scope).first_child;
    while let Some(node) = cursor {
        if document.get_node(node).node_type == NodeType::Element
            && parsed.iter().any(|parsed| {
                matches_chain_node(
                    document,
                    node,
                    &parsed.chain,
                    &parsed.combinators,
                    parsed.chain.len() - 1,
                    None,
                    None,
                )
            })
        {
            matches.push(node);
            if matches.len() >= limit {
                break;
            }
        }
        cursor = next_in_subtree(node);
    }
    matches
}

/// Match prefixes of a relative selector under a reference element. This is
/// the legacy Selectors API overload exercised by the upstream WPT: the
/// reference element supplies the implicit scope, and nodes on a matching
/// relative-selector path are observable as matches.
pub fn selector_matches_node_relative_to_scope(
    selector: &str,
    document: &Document,
    node: NodeId,
    scope: NodeId,
    target_id: Option<&str>,
) -> Result<bool, ()> {
    let selector = trim_css_whitespace(selector);
    if selector.is_empty() || selector.starts_with(',') || selector.ends_with(',') {
        return Err(());
    }
    let parsed = parse_selector_list_cached(selector).ok_or(())?;
    Ok(parsed.iter().any(|parsed| {
        (0..parsed.chain.len()).any(|index| {
            matches_chain_node(
                document,
                node,
                &parsed.chain,
                &parsed.combinators,
                index,
                target_id,
                Some(scope),
            )
        })
    }))
}

fn matches_chain_node<'c>(
    document: &Document,
    node: NodeId,
    chain: impl Into<ChainRef<'c>>,
    combinators: &[Combinator],
    index: usize,
    target_id: Option<&str>,
    scope: Option<NodeId>,
) -> bool {
    let chain: ChainRef<'_> = chain.into();
    if document.get_node(node).node_type != NodeType::Element
        || !compound_matches_node(document, node, &chain[index], target_id)
    {
        return false;
    }
    if index == 0 {
        return scope
            .is_none_or(|scope| node != scope && node_is_descendant_of(document, node, scope));
    }
    match combinators[index - 1] {
        Combinator::Child => document.get_node(node).parent.is_some_and(|parent| {
            matches_chain_node(
                document,
                parent,
                chain,
                combinators,
                index - 1,
                target_id,
                scope,
            )
        }),
        Combinator::Descendant => {
            let mut ancestor = document.get_node(node).parent;
            while let Some(candidate) = ancestor {
                if matches_chain_node(
                    document,
                    candidate,
                    chain,
                    combinators,
                    index - 1,
                    target_id,
                    scope,
                ) {
                    return true;
                }
                ancestor = document.get_node(candidate).parent;
            }
            false
        }
        Combinator::AdjacentSibling => {
            previous_element_sibling(document, node).is_some_and(|sibling| {
                matches_chain_node(
                    document,
                    sibling,
                    chain,
                    combinators,
                    index - 1,
                    target_id,
                    scope,
                )
            })
        }
        Combinator::GeneralSibling => {
            let mut sibling = previous_element_sibling(document, node);
            while let Some(candidate) = sibling {
                if matches_chain_node(
                    document,
                    candidate,
                    chain,
                    combinators,
                    index - 1,
                    target_id,
                    scope,
                ) {
                    return true;
                }
                sibling = previous_element_sibling(document, candidate);
            }
            false
        }
    }
}

fn node_is_descendant_of(document: &Document, node: NodeId, ancestor: NodeId) -> bool {
    let mut parent = document.get_node(node).parent;
    while let Some(candidate) = parent {
        if candidate == ancestor {
            return true;
        }
        parent = document.get_node(candidate).parent;
    }
    false
}

/// Attribute selectors read straight from the node (main #114): no owned
/// `SelectorContext` copy of every class and attribute string.
fn compound_attributes_match_node(
    document: &Document,
    node: &crate::node::DomNode,
    attributes: &[AttributeSelector],
) -> bool {
    let html_document = document.is_html_document();
    let html_element = html_document && node.is_html_element;
    attributes.iter().all(|selector| match selector {
        AttributeSelector::Present(name) => node
            .attributes
            .iter()
            .any(|(actual, _)| attribute_name_eq_for(html_element, actual.as_static(), name)),
        AttributeSelector::Equals(name, value, insensitive) => {
            node.attributes.iter().any(|(actual_name, actual)| {
                attribute_name_eq_for(html_element, actual_name.as_static(), name)
                    && attribute_value_eq_for(
                        html_document,
                        name,
                        actual.as_str(),
                        value,
                        *insensitive,
                    )
            })
        }
        AttributeSelector::Includes(name, value, insensitive) => {
            !value.is_empty()
                && node.attributes.iter().any(|(actual_name, actual)| {
                    attribute_name_eq_for(html_element, actual_name.as_static(), name)
                        && actual.as_str().split_ascii_whitespace().any(|token| {
                            attribute_value_eq_for(html_document, name, token, value, *insensitive)
                        })
                })
        }
        AttributeSelector::DashMatch(name, value, insensitive) => {
            !value.is_empty()
                && node.attributes.iter().any(|(actual_name, actual)| {
                    attribute_name_eq_for(html_element, actual_name.as_static(), name)
                        && (attribute_value_eq_for(
                            html_document,
                            name,
                            actual.as_str(),
                            value,
                            *insensitive,
                        ) || attribute_value_dash_prefix_for(
                            html_document,
                            name,
                            actual.as_str(),
                            value,
                            *insensitive,
                        ))
                })
        }
        AttributeSelector::Prefix(name, value, insensitive) => {
            !value.is_empty()
                && node.attributes.iter().any(|(actual_name, actual)| {
                    attribute_name_eq_for(html_element, actual_name.as_static(), name)
                        && attribute_value_starts_with(actual.as_str(), value, *insensitive)
                })
        }
        AttributeSelector::Suffix(name, value, insensitive) => {
            !value.is_empty()
                && node.attributes.iter().any(|(actual_name, actual)| {
                    attribute_name_eq_for(html_element, actual_name.as_static(), name)
                        && attribute_value_ends_with(actual.as_str(), value, *insensitive)
                })
        }
        AttributeSelector::Substring(name, value, insensitive) => {
            !value.is_empty()
                && node.attributes.iter().any(|(actual_name, actual)| {
                    attribute_name_eq_for(html_element, actual_name.as_static(), name)
                        && attribute_value_contains(actual.as_str(), value, *insensitive)
                })
        }
    })
}

fn compound_matches_node(
    document: &Document,
    node: NodeId,
    compound: &CompoundSelector,
    target_id: Option<&str>,
) -> bool {
    let basic_matches = match compound.matches_node_directly(document, node) {
        Some(matched) => matched,
        None => compound.matches_without_pseudo_classes(&selector_context_for_node(document, node)),
    };
    if !basic_matches {
        return false;
    }
    compound
        .pseudo_classes
        .iter()
        .all(|pseudo| pseudo_matches_node(document, node, pseudo, target_id))
}

fn pseudo_matches_node(
    document: &Document,
    node: NodeId,
    pseudo: &PseudoClass,
    target_id: Option<&str>,
) -> bool {
    let dom_node = document.get_node(node);
    let element_siblings = || {
        dom_node.parent.map_or_else(Vec::new, |parent| {
            document
                .children_ids(parent)
                .into_iter()
                .filter(|sibling| document.get_node(*sibling).node_type == NodeType::Element)
                .collect::<Vec<_>>()
        })
    };
    let type_siblings = || {
        element_siblings()
            .into_iter()
            .filter(|sibling| {
                document
                    .get_node(*sibling)
                    .tag
                    .as_str()
                    .eq_ignore_ascii_case(&dom_node.tag.as_str())
            })
            .collect::<Vec<_>>()
    };
    match pseudo {
        PseudoClass::FirstChild => element_siblings().first().copied() == Some(node),
        PseudoClass::LastChild => element_siblings().last().copied() == Some(node),
        PseudoClass::FirstOfType => type_siblings().first().copied() == Some(node),
        PseudoClass::LastOfType => type_siblings().last().copied() == Some(node),
        PseudoClass::OnlyChild => element_siblings().as_slice() == [node],
        PseudoClass::OnlyOfType => type_siblings().as_slice() == [node],
        PseudoClass::Empty => document.children_ids(node).into_iter().all(|child| {
            let child = document.get_node(child);
            match child.node_type {
                NodeType::Element => false,
                NodeType::Text | NodeType::CdataSection => {
                    child.text_content.as_deref().unwrap_or_default().is_empty()
                }
                _ => true,
            }
        }),
        PseudoClass::Root => dom_node
            .parent
            .is_none_or(|parent| document.get_node(parent).node_type == NodeType::Document),
        PseudoClass::Link => {
            matches!(dom_node.tag.as_str().as_str(), "a" | "area")
                && dom_node
                    .attributes
                    .iter()
                    .any(|(name, _)| name.as_str().eq_ignore_ascii_case("href"))
        }
        PseudoClass::Visited => false,
        PseudoClass::Focus => document.is_focused(node),
        PseudoClass::FocusVisible => document.is_focus_visible(node),
        PseudoClass::FocusWithin => document.is_focus_within(node),
        PseudoClass::TargetCurrent => document.is_target_current(node),
        PseudoClass::Target => target_id.is_some_and(|target_id| {
            dom_node
                .attributes
                .iter()
                .any(|(name, value)| name.as_str().eq_ignore_ascii_case("id") && value == target_id)
        }),
        PseudoClass::Enabled => {
            is_disableable_element(dom_node.tag.as_str().as_str())
                && !has_attribute(document, node, "disabled")
        }
        PseudoClass::Disabled => {
            is_disableable_element(dom_node.tag.as_str().as_str())
                && has_attribute(document, node, "disabled")
        }
        PseudoClass::Checked => {
            (dom_node.tag.as_str() == "input" && has_attribute(document, node, "checked"))
                || (dom_node.tag.as_str() == "option" && has_attribute(document, node, "selected"))
        }
        PseudoClass::Dir(expected) => node_direction(document, node) == *expected,
        PseudoClass::Lang(expected) => node_language(document, node).is_some_and(|language| {
            language.eq_ignore_ascii_case(expected)
                || language
                    .get(expected.len()..)
                    .is_some_and(|suffix| suffix.starts_with('-'))
                    && language
                        .get(..expected.len())
                        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(expected))
        }),
        PseudoClass::Has(selector) => {
            relative_selector_matches(document, node, selector, target_id)
        }
        PseudoClass::Not(selector) => {
            selector_matches_node_with_target(selector, document, node, target_id)
                .is_ok_and(|matched| !matched)
        }
        PseudoClass::Is(selector) | PseudoClass::Where(selector) => {
            selector_matches_node_with_target(selector, document, node, target_id)
                .is_ok_and(|matched| matched)
        }
        PseudoClass::NthChild(expression) => matches_nth_child(
            document,
            node,
            element_siblings(),
            expression,
            false,
            target_id,
        ),
        PseudoClass::NthLastChild(expression) => matches_nth_child(
            document,
            node,
            element_siblings(),
            expression,
            true,
            target_id,
        ),
        PseudoClass::NthOfType(expression) => {
            matches_nth_position(&type_siblings(), node, expression, false)
        }
        PseudoClass::NthLastOfType(expression) => {
            matches_nth_position(&type_siblings(), node, expression, true)
        }
    }
}

fn relative_selector_matches(
    document: &Document,
    anchor: NodeId,
    selector: &str,
    target_id: Option<&str>,
) -> bool {
    split_selector_group_cached(selector)
        .iter()
        .any(|relative| {
            let relative = trim_css_whitespace(relative);
            let (combinator, selector) = relative
                .chars()
                .next()
                .filter(|character| matches!(character, '>' | '+' | '~'))
                .map_or((None, relative), |character| {
                    (
                        Some(character),
                        trim_css_whitespace(&relative[character.len_utf8()..]),
                    )
                });
            if selector.is_empty() {
                return false;
            }
            let matches = |candidate| {
                document.get_node(candidate).node_type == NodeType::Element
                    && selector_matches_node_with_target(selector, document, candidate, target_id)
                        .unwrap_or(false)
            };
            match combinator {
                Some('>') => document.children_ids(anchor).into_iter().any(matches),
                Some('+') => next_element_sibling(document, anchor).is_some_and(matches),
                Some('~') => following_element_siblings(document, anchor)
                    .into_iter()
                    .any(matches),
                None => {
                    let mut pending = document.children_ids(anchor);
                    while let Some(candidate) = pending.pop() {
                        if matches(candidate) {
                            return true;
                        }
                        pending.extend(document.children_ids(candidate));
                    }
                    false
                }
                Some(_) => false,
            }
        })
}

fn next_element_sibling(document: &Document, node: NodeId) -> Option<NodeId> {
    following_element_siblings(document, node)
        .into_iter()
        .next()
}

fn following_element_siblings(document: &Document, node: NodeId) -> Vec<NodeId> {
    let Some(parent) = document.get_node(node).parent else {
        return Vec::new();
    };
    document
        .children_ids(parent)
        .into_iter()
        .skip_while(|candidate| *candidate != node)
        .skip(1)
        .filter(|candidate| document.get_node(*candidate).node_type == NodeType::Element)
        .collect()
}

fn is_disableable_element(tag: &str) -> bool {
    matches!(
        tag,
        "button" | "fieldset" | "input" | "optgroup" | "option" | "select" | "textarea"
    )
}

fn has_attribute(document: &Document, node: NodeId, expected: &str) -> bool {
    document
        .get_node(node)
        .attributes
        .iter()
        .any(|(name, _)| name.as_str().eq_ignore_ascii_case(expected))
}

fn node_language(document: &Document, mut node: NodeId) -> Option<String> {
    loop {
        let current = document.get_node(node);
        if let Some((_, language)) = current.attributes.iter().find(|(name, _)| {
            matches!(
                name.as_str().to_ascii_lowercase().as_str(),
                "lang" | "xml:lang"
            )
        }) {
            return Some(language.as_str().to_string());
        }
        let Some(parent) = current.parent else {
            return document_language(document);
        };
        node = parent;
    }
}

pub(crate) fn document_language(document: &Document) -> Option<String> {
    document
        .query_selector_all("meta")
        .into_iter()
        .find(|meta| {
            meta.get_attribute(document, "http-equiv")
                .is_some_and(|value| value.eq_ignore_ascii_case("content-language"))
        })
        .and_then(|meta| meta.get_attribute(document, "content").map(str::to_string))
        .filter(|language| !language.trim().is_empty())
}

fn node_direction(document: &Document, mut node: NodeId) -> String {
    loop {
        let current = document.get_node(node);
        if let Some((_, direction)) = current
            .attributes
            .iter()
            .find(|(name, _)| name.as_str().eq_ignore_ascii_case("dir"))
        {
            let direction = direction.trim().to_ascii_lowercase();
            if matches!(direction.as_str(), "ltr" | "rtl") {
                return direction;
            }
        }
        let Some(parent) = current.parent else {
            return "ltr".to_string();
        };
        node = parent;
    }
}

/// Splits `An+B of S` (Selectors 4) into the `An+B` part and the selector
/// list `S`. Plain `An+B` yields no selector list.
pub(crate) fn split_nth_of_selector(expression: &str) -> (&str, Option<&str>) {
    let bytes = expression.as_bytes();
    let mut index = 0;
    while index + 1 < bytes.len() {
        if bytes[index..index + 2].eq_ignore_ascii_case(b"of")
            && index > 0
            && is_css_whitespace(bytes[index - 1] as char)
            && bytes
                .get(index + 2)
                .is_none_or(|next| is_css_whitespace(*next as char))
        {
            return (
                trim_css_whitespace(&expression[..index]),
                Some(trim_css_whitespace(&expression[index + 2..])),
            );
        }
        index += 1;
    }
    (trim_css_whitespace(expression), None)
}

/// `:nth-child(An+B [of S])` and `:nth-last-child(An+B [of S])`: with `S`, only
/// siblings matching `S` are counted, and the subject must match it as well.
fn matches_nth_child(
    document: &Document,
    node: NodeId,
    siblings: Vec<NodeId>,
    expression: &str,
    from_end: bool,
    target_id: Option<&str>,
) -> bool {
    let (an_plus_b, selector) = split_nth_of_selector(expression);
    let Some(selector) = selector else {
        return matches_nth_position(&siblings, node, an_plus_b, from_end);
    };
    let counted = siblings
        .into_iter()
        .filter(|sibling| {
            selector_matches_node_with_target(selector, document, *sibling, target_id)
                .is_ok_and(|matched| matched)
        })
        .collect::<Vec<_>>();
    matches_nth_position(&counted, node, an_plus_b, from_end)
}

fn matches_nth_position(
    siblings: &[NodeId],
    node: NodeId,
    expression: &str,
    from_end: bool,
) -> bool {
    let Some(index) = siblings.iter().position(|sibling| *sibling == node) else {
        return false;
    };
    let position = if from_end {
        siblings.len() - index
    } else {
        index + 1
    } as i64;
    let Some((a, b)) = parse_an_plus_b(expression) else {
        return false;
    };
    if a == 0 {
        return position == b;
    }
    let delta = position - b;
    delta % a == 0 && delta / a >= 0
}

fn parse_an_plus_b(expression: &str) -> Option<(i64, i64)> {
    let expression = expression
        .chars()
        .filter(|character| !is_css_whitespace(*character))
        .collect::<String>()
        .to_ascii_lowercase();
    match expression.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let Some(n) = expression.find('n') else {
        return expression.parse().ok().map(|value| (0, value));
    };
    let a = match &expression[..n] {
        "" | "+" => 1,
        "-" => -1,
        value => value.parse().ok()?,
    };
    let b = match &expression[n + 1..] {
        "" => 0,
        value => value.parse().ok()?,
    };
    Some((a, b))
}

fn previous_element_sibling(document: &Document, node: NodeId) -> Option<NodeId> {
    let mut sibling = crate::node::sib(document.get_node(node).prev_sibling);
    while let Some(candidate) = sibling {
        if document.get_node(candidate).node_type == NodeType::Element {
            return Some(candidate);
        }
        sibling = crate::node::sib(document.get_node(candidate).prev_sibling);
    }
    None
}

fn selector_context_for_node(document: &Document, id: NodeId) -> SelectorContext {
    #[cfg(test)]
    NODE_SELECTOR_CONTEXT_CONSTRUCTIONS.with(|count| count.set(count.get() + 1));
    let node = document.get_node(id);
    let id_attribute = node
        .attributes
        .iter()
        .find(|(name, _)| name.as_str() == "id")
        .map(|(_, value)| value.as_str());
    let classes = node
        .class_list
        .iter()
        .map(|class| class.as_str().to_string())
        .collect::<Vec<_>>();
    let class_refs = classes.iter().map(String::as_str).collect::<Vec<_>>();
    let attributes = node
        .attributes
        .iter()
        .map(|(name, value)| (name.as_str().to_string(), value.as_str()))
        .collect::<Vec<_>>();
    let attribute_refs = attributes
        .iter()
        .map(|(name, value)| (name.as_str(), *value))
        .collect::<Vec<_>>();
    let is_first_child = node.node_type == NodeType::Element
        && node.parent.is_some()
        && previous_element_sibling(document, id).is_none();
    let is_root = node
        .parent
        .is_none_or(|parent| document.get_node(parent).node_type == NodeType::Document);
    SelectorContext::new(&node.tag.as_str(), id_attribute, &class_refs)
        .with_attributes(&attribute_refs)
        .with_tree_state(is_first_child, is_root)
        .with_focus_state(
            document.is_focused(id),
            document.is_focus_visible(id),
            document.is_focus_within(id),
        )
        .with_html_document(document.is_html_document())
        .with_html_element(document.is_html_document() && node.is_html_element)
}

#[cfg(test)]
thread_local! {
    static NODE_SELECTOR_CONTEXT_CONSTRUCTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_node_selector_context_constructions() {
    NODE_SELECTOR_CONTEXT_CONSTRUCTIONS.with(|count| count.set(0));
}

#[cfg(test)]
fn node_selector_context_constructions() -> usize {
    NODE_SELECTOR_CONTEXT_CONSTRUCTIONS.with(std::cell::Cell::get)
}

#[cfg(test)]
fn compound_matches_node_via_owned_context(
    document: &Document,
    node: NodeId,
    compound: &CompoundSelector,
    target_id: Option<&str>,
) -> bool {
    compound.matches_without_pseudo_classes(&selector_context_for_node(document, node))
        && compound
            .pseudo_classes
            .iter()
            .all(|pseudo| pseudo_matches_node(document, node, pseudo, target_id))
}

fn rule_matches(rule: &Rule, ctx: &SelectorContext, ancestors: &[SelectorContext]) -> bool {
    selector_chain_matches_context(&rule.chain, &rule.combinators, ctx, ancestors)
}

fn selector_chain_matches_context<'c>(
    chain: impl Into<ChainRef<'c>>,
    combinators: &[Combinator],
    ctx: &SelectorContext,
    ancestors: &[SelectorContext],
) -> bool {
    let chain: ChainRef<'_> = chain.into();
    let Some(subject) = chain.last() else {
        return false;
    };
    if !subject.matches(ctx) {
        return false;
    }
    // Walk the rest of the chain right-to-left against the ancestor chain
    // (ancestors is ordered root..parent, nearest parent last).
    let mut current = ctx;
    let mut cursor = ancestors.len(); // next ancestor index to consider (exclusive)
    for i in (0..chain.len().saturating_sub(1)).rev() {
        let compound = &chain[i];
        let combinator = combinators[i];
        match combinator {
            Combinator::Child => {
                if cursor == 0 {
                    return false;
                }
                let parent = &ancestors[cursor - 1];
                if !compound_matches_ctx(compound, parent) {
                    return false;
                }
                current = parent;
                cursor -= 1;
            }
            Combinator::Descendant => {
                let mut found = false;
                while cursor > 0 {
                    cursor -= 1;
                    if compound_matches_ctx(compound, &ancestors[cursor]) {
                        current = &ancestors[cursor];
                        found = true;
                        break;
                    }
                }
                if !found {
                    return false;
                }
            }
            Combinator::AdjacentSibling => {
                let Some(sibling) = current.previous_siblings.last() else {
                    return false;
                };
                if !compound_matches_ctx(compound, sibling) {
                    return false;
                }
                current = sibling;
            }
            Combinator::GeneralSibling => {
                let Some(sibling) = current
                    .previous_siblings
                    .iter()
                    .rev()
                    .find(|sibling| compound_matches_ctx(compound, sibling))
                else {
                    return false;
                };
                current = sibling;
            }
        }
    }
    true
}

fn compound_matches_ctx(compound: &CompoundSelector, ctx: &SelectorContext) -> bool {
    compound.matches(ctx)
}

/// CSS whitespace is intentionally narrower than Unicode whitespace. In
/// particular NBSP and EM SPACE are valid identifier code points and must not
/// be removed from selectors.
pub fn trim_css_whitespace(value: &str) -> &str {
    value.trim_matches(is_css_whitespace)
}

fn is_css_whitespace(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{000c}')
}

/// Split a selector group on top-level commas (paren/bracket aware).
fn split_selector_group(selector: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut paren = 0i32;
    let mut bracket = 0i32;
    for ch in selector.chars() {
        match ch {
            '(' => paren += 1,
            ')' => paren -= 1,
            '[' => bracket += 1,
            ']' => bracket -= 1,
            ',' if paren == 0 && bracket == 0 => {
                let trimmed = trim_css_whitespace(&current);
                parts.push(trimmed.to_string());
                current.clear();
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    let trimmed = trim_css_whitespace(&current);
    parts.push(trimmed.to_string());
    parts
}

fn is_ident_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' || ch >= '\u{80}'
}

fn consume_css_escape(chars: &[char], pos: usize) -> Option<(char, usize)> {
    if chars.get(pos) != Some(&'\\') {
        return None;
    }
    let Some(next) = chars.get(pos + 1).copied() else {
        return Some(('\u{fffd}', pos + 1));
    };
    if matches!(next, '\n' | '\r' | '\u{c}') {
        return None;
    }
    if next.is_ascii_hexdigit() {
        let mut end = pos + 1;
        let mut digits = String::new();
        while end < chars.len() && digits.len() < 6 && chars[end].is_ascii_hexdigit() {
            digits.push(chars[end]);
            end += 1;
        }
        if end < chars.len() && is_css_whitespace(chars[end]) {
            let whitespace = chars[end];
            end += 1;
            if whitespace == '\r' && chars.get(end) == Some(&'\n') {
                end += 1;
            }
        }
        let codepoint = u32::from_str_radix(&digits, 16).ok()?;
        let value = if codepoint == 0 {
            '\u{fffd}'
        } else {
            char::from_u32(codepoint).unwrap_or('\u{fffd}')
        };
        Some((value, end))
    } else {
        Some((next, pos + 2))
    }
}

fn parse_css_identifier(chars: &[char], mut pos: usize) -> Option<(String, usize)> {
    let mut value = String::new();
    match *chars.get(pos)? {
        '\\' => {
            let (escaped, next) = consume_css_escape(chars, pos)?;
            value.push(escaped);
            pos = next;
        }
        '-' => {
            let next = *chars.get(pos + 1)?;
            if next.is_ascii_digit() {
                return None;
            }
            value.push('-');
            pos += 1;
        }
        first
            if first == '_'
                || first.is_ascii_alphabetic()
                || first >= '\u{80}'
                || first == '\0' =>
        {
            value.push(if first == '\0' { '\u{fffd}' } else { first });
            pos += 1;
        }
        _ => return None,
    }

    while pos < chars.len() {
        if is_ident_char(chars[pos]) || chars[pos] == '\0' {
            value.push(if chars[pos] == '\0' {
                '\u{fffd}'
            } else {
                chars[pos]
            });
            pos += 1;
        } else if chars[pos] == '\\' {
            let (escaped, next) = consume_css_escape(chars, pos)?;
            value.push(escaped);
            pos = next;
        } else {
            break;
        }
    }
    Some((value, pos))
}

fn parse_complete_css_identifier(value: &str) -> Option<String> {
    let chars = value.chars().collect::<Vec<_>>();
    let (identifier, end) = parse_css_identifier(&chars, 0)?;
    (end == chars.len()).then_some(identifier)
}

/// Decode a value only when its complete token shape is a CSS identifier.
/// This preserves strings, functions, and delimiters for their own parsers.
pub fn css_unescape_identifier(value: &str) -> Option<String> {
    parse_complete_css_identifier(value)
}

/// Parse a complete `#id` selector through the same CSS identifier consumer
/// used by the authored selector engine. Callers can then use indexed DOM id
/// lookup without maintaining a second escape implementation.
pub fn parse_simple_id_selector(selector: &str) -> Option<String> {
    parse_complete_css_identifier(selector.strip_prefix('#')?)
}

pub fn css_unescape(value: &str) -> Option<String> {
    let chars = value.chars().collect::<Vec<_>>();
    let mut output = String::new();
    let mut pos = 0usize;
    while pos < chars.len() {
        if chars[pos] == '\\' {
            // A newline escaped inside a CSS string is a continuation, not a
            // character escape. CSS Syntax removes the pair entirely; CRLF
            // is one newline and therefore consumes all three characters.
            if let Some(next) = chars.get(pos + 1).copied()
                && matches!(next, '\n' | '\r' | '\u{000c}')
            {
                pos += 2;
                if next == '\r' && chars.get(pos) == Some(&'\n') {
                    pos += 1;
                }
                continue;
            }
            let (escaped, next) = consume_css_escape(&chars, pos)?;
            output.push(escaped);
            pos = next;
        } else {
            output.push(chars[pos]);
            pos += 1;
        }
    }
    Some(output)
}

fn parse_attribute_name(value: &str) -> Option<String> {
    let local_name = if let Some(local_name) = value.strip_prefix("*|") {
        return parse_complete_css_identifier(local_name).map(|name| format!("*|{name}"));
    } else if value.contains('|') {
        return None;
    } else {
        value
    };
    parse_complete_css_identifier(local_name)
}

/// Parse a selector chain into compounds + combinators. Returns `None` when
/// the selector is structurally unparseable (empty compound, sibling
/// combinator, dangling combinator) — the rule is dropped.
fn parse_selector_chain(selector: &str) -> Option<(Vec<CompoundSelector>, Vec<Combinator>)> {
    let chars: Vec<char> = selector.chars().collect();
    let mut chain = Vec::new();
    let mut combinators = Vec::new();
    let mut pos = 0usize;
    let mut pending_combinator: Option<Combinator> = None;
    let mut saw_space = false;

    while pos < chars.len() {
        let ch = chars[pos];
        if is_css_whitespace(ch) {
            saw_space = true;
            pos += 1;
            continue;
        }
        match ch {
            '>' => {
                if chain.len() == combinators.len() {
                    return None; // dangling combinator before any compound
                }
                if pending_combinator.is_some() {
                    return None;
                }
                pending_combinator = Some(Combinator::Child);
                saw_space = false;
                pos += 1;
                continue;
            }
            '+' => {
                if chain.len() == combinators.len() {
                    return None;
                }
                if pending_combinator.is_some() {
                    return None;
                }
                pending_combinator = Some(Combinator::AdjacentSibling);
                saw_space = false;
                pos += 1;
                continue;
            }
            '~' => {
                if chain.len() == combinators.len() {
                    return None;
                }
                if pending_combinator.is_some() {
                    return None;
                }
                pending_combinator = Some(Combinator::GeneralSibling);
                saw_space = false;
                pos += 1;
                continue;
            }
            _ => {}
        }
        // Start of a compound selector.
        if !chain.is_empty() {
            let combinator = match pending_combinator.take() {
                Some(c) => c,
                None if saw_space => Combinator::Descendant,
                None => return None, // two compounds without a combinator
            };
            combinators.push(combinator);
        }
        saw_space = false;
        let (compound, next) = parse_compound(&chars, pos)?;
        chain.push(compound);
        pos = next;
    }

    if chain.is_empty() || pending_combinator.is_some() {
        return None;
    }
    Some((chain, combinators))
}

fn parse_selector_chain_cached(
    selector: &str,
) -> Option<Rc<selector_parse_cache::ParsedSelectorChain>> {
    selector_parse_cache::get_or_parse(selector, parse_selector_chain)
}

/// Parsed selector list for `selector`, split on top-level commas exactly as
/// `split_selector_group` does and parsed chain by chain. `None` when any
/// entry fails to parse. Cached (bounded LRU) because pseudo-class arguments
/// such as `:not(.a, .b)` are re-evaluated for every candidate node.
fn parse_selector_list_cached(
    selector: &str,
) -> Option<Rc<[Rc<selector_parse_cache::ParsedSelectorChain>]>> {
    // A single selector keeps going straight to the chain cache, so its
    // caching and eviction behaviour is unchanged and no list is built.
    if !selector.contains(',') {
        return parse_selector_chain_cached(selector).map(|parsed| Rc::from([parsed]));
    }
    selector_parse_cache::get_or_parse_list(selector, |selector| {
        split_selector_group(selector)
            .iter()
            .map(|single| parse_selector_chain_cached(single))
            .collect()
    })
}

/// `split_selector_group`, memoized in a bounded LRU cache.
fn split_selector_group_cached(selector: &str) -> Rc<[Box<str>]> {
    selector_parse_cache::get_or_split(selector, split_selector_group)
}

fn single_class_selector<'a>(
    chain: &'a [CompoundSelector],
    combinators: &[Combinator],
) -> Option<&'a str> {
    let [compound] = chain else {
        return None;
    };
    (!compound.unsupported
        && !compound.universal
        && !compound.any_namespace
        && compound.tag.is_none()
        && compound.id.is_none()
        && compound.classes.len() == 1
        && compound.attributes.is_empty()
        && compound.pseudo_classes.is_empty()
        && combinators.is_empty())
    .then(|| compound.classes[0].as_str())
}

/// Parse one compound selector starting at `pos`. Returns the compound and
/// the index just past it.
fn parse_compound(chars: &[char], mut pos: usize) -> Option<(CompoundSelector, usize)> {
    let mut compound = CompoundSelector::default();
    let mut consumed_any = false;

    // Optional leading element name or universal `*`.
    if pos < chars.len() {
        if chars[pos] == '*' && chars.get(pos + 1) == Some(&'|') && chars.get(pos + 2) == Some(&'*')
        {
            compound.any_namespace = true;
            compound.universal = true;
            consumed_any = true;
            pos += 3;
        } else if chars[pos] == '*' && chars.get(pos + 1) == Some(&'|') {
            let (tag, next) = parse_css_identifier(chars, pos + 2)?;
            compound.any_namespace = true;
            compound.tag = Some(tag);
            consumed_any = true;
            pos = next;
        } else if chars[pos] == '*' {
            compound.universal = true;
            consumed_any = true;
            pos += 1;
        } else if let Some((tag, next)) = parse_css_identifier(chars, pos) {
            compound.tag = Some(tag);
            consumed_any = true;
            pos = next;
        }
    }

    loop {
        if pos >= chars.len() {
            break;
        }
        match chars[pos] {
            '.' | '#' => {
                let is_class = chars[pos] == '.';
                pos += 1;
                let (name, next) = parse_css_identifier(chars, pos)?;
                pos = next;
                if is_class {
                    compound.classes.push(name);
                } else {
                    compound.id = Some(name);
                }
                consumed_any = true;
            }
            '[' => {
                let start = pos + 1;
                pos = start;
                while pos < chars.len() && chars[pos] != ']' {
                    pos += 1;
                }
                let expression: String = chars[start..pos].iter().collect();
                if pos < chars.len() {
                    pos += 1;
                }
                let expression = trim_css_whitespace(&expression);
                if let Some((name, operator, value)) = parse_attribute_matcher(expression) {
                    let name = parse_attribute_name(trim_css_whitespace(name))?;
                    let (raw_value, insensitive) = parse_attribute_value_modifier(value)?;
                    let quoted = (raw_value.starts_with('"') && raw_value.ends_with('"'))
                        || (raw_value.starts_with('\'') && raw_value.ends_with('\''));
                    if raw_value.is_empty() {
                        return None;
                    }
                    let value = if quoted {
                        css_unescape(&raw_value[1..raw_value.len().saturating_sub(1)])?
                    } else {
                        parse_complete_css_identifier(raw_value)?
                    };
                    let selector = match operator {
                        "=" => AttributeSelector::Equals(name, value, insensitive),
                        "~=" => AttributeSelector::Includes(name, value, insensitive),
                        "|=" => AttributeSelector::DashMatch(name, value, insensitive),
                        "^=" => AttributeSelector::Prefix(name, value, insensitive),
                        "$=" => AttributeSelector::Suffix(name, value, insensitive),
                        "*=" => AttributeSelector::Substring(name, value, insensitive),
                        _ => return None,
                    };
                    compound.attributes.push(selector);
                } else if let Some(name) = parse_attribute_name(expression) {
                    compound.attributes.push(AttributeSelector::Present(name));
                } else {
                    return None;
                }
                consumed_any = true;
            }
            ':' => {
                pos += 1;
                let pseudo_element = pos < chars.len() && chars[pos] == ':';
                if pseudo_element {
                    pos += 1;
                }
                let start = pos;
                while pos < chars.len() && is_ident_char(chars[pos]) {
                    pos += 1;
                }
                let name = chars[start..pos]
                    .iter()
                    .collect::<String>()
                    .to_ascii_lowercase();
                // Optional parenthesized argument, e.g. `:nth-child(2n+1)`.
                let has_arguments = pos < chars.len() && chars[pos] == '(';
                let mut argument = String::new();
                if has_arguments {
                    let mut depth = 1i32;
                    pos += 1;
                    let argument_start = pos;
                    while pos < chars.len() && depth > 0 {
                        if chars[pos] == '(' {
                            depth += 1;
                        } else if chars[pos] == ')' {
                            depth -= 1;
                        }
                        pos += 1;
                    }
                    if depth == 0 {
                        argument = chars[argument_start..pos - 1].iter().collect();
                    } else {
                        argument = chars[argument_start..pos].iter().collect();
                    }
                }
                match (pseudo_element, has_arguments, name.as_str()) {
                    (false, false, "first-child") => {
                        compound.pseudo_classes.push(PseudoClass::FirstChild)
                    }
                    (false, false, "last-child") => {
                        compound.pseudo_classes.push(PseudoClass::LastChild)
                    }
                    (false, false, "first-of-type") => {
                        compound.pseudo_classes.push(PseudoClass::FirstOfType)
                    }
                    (false, false, "last-of-type") => {
                        compound.pseudo_classes.push(PseudoClass::LastOfType)
                    }
                    (false, false, "only-child") => {
                        compound.pseudo_classes.push(PseudoClass::OnlyChild)
                    }
                    (false, false, "only-of-type") => {
                        compound.pseudo_classes.push(PseudoClass::OnlyOfType)
                    }
                    (false, false, "empty") => compound.pseudo_classes.push(PseudoClass::Empty),
                    (false, false, "root") => compound.pseudo_classes.push(PseudoClass::Root),
                    (false, false, "link") => compound.pseudo_classes.push(PseudoClass::Link),
                    (false, false, "visited") => compound.pseudo_classes.push(PseudoClass::Visited),
                    (false, false, "target") => compound.pseudo_classes.push(PseudoClass::Target),
                    (false, false, "enabled") => compound.pseudo_classes.push(PseudoClass::Enabled),
                    (false, false, "disabled") => {
                        compound.pseudo_classes.push(PseudoClass::Disabled)
                    }
                    (false, false, "checked") => compound.pseudo_classes.push(PseudoClass::Checked),
                    (false, false, "focus") => compound.pseudo_classes.push(PseudoClass::Focus),
                    (false, false, "focus-visible") => {
                        compound.pseudo_classes.push(PseudoClass::FocusVisible)
                    }
                    (false, false, "focus-within") => {
                        compound.pseudo_classes.push(PseudoClass::FocusWithin)
                    }
                    (false, false, "target-current") => {
                        compound.pseudo_classes.push(PseudoClass::TargetCurrent)
                    }
                    (false, false, "active" | "hover" | "indeterminate" | "placeholder-shown") => {
                        compound.unsupported = true
                    }
                    (
                        true,
                        false,
                        "after" | "backdrop" | "before" | "first-letter" | "first-line" | "marker"
                        | "placeholder" | "selection",
                    ) => return None,
                    (false, false, "after" | "before" | "first-letter" | "first-line") => {
                        return None;
                    }
                    (true, true, "slotted") if !argument.is_empty() => compound.unsupported = true,
                    (false, true, "dir") => {
                        let direction = trim_css_whitespace(&argument).to_ascii_lowercase();
                        if !matches!(direction.as_str(), "ltr" | "rtl") {
                            return None;
                        }
                        compound.pseudo_classes.push(PseudoClass::Dir(direction))
                    }
                    (false, true, "lang") => {
                        let argument = trim_css_whitespace(&argument).to_string();
                        if argument.is_empty() {
                            return None;
                        }
                        compound.pseudo_classes.push(PseudoClass::Lang(argument))
                    }
                    (false, true, "has") => {
                        let argument = trim_css_whitespace(&argument).to_string();
                        if argument.is_empty()
                            || split_selector_group(&argument).iter().any(|relative| {
                                let relative = trim_css_whitespace(relative);
                                let selector = relative
                                    .chars()
                                    .next()
                                    .filter(|character| matches!(character, '>' | '+' | '~'))
                                    .map_or(relative, |character| {
                                        trim_css_whitespace(&relative[character.len_utf8()..])
                                    });
                                selector.is_empty() || parse_selector_chain(selector).is_none()
                            })
                        {
                            return None;
                        }
                        compound.pseudo_classes.push(PseudoClass::Has(argument))
                    }
                    (false, true, "not") => {
                        let argument = trim_css_whitespace(&argument).to_string();
                        if argument.is_empty()
                            || split_selector_group(&argument)
                                .iter()
                                .any(|selector| parse_selector_chain(selector).is_none())
                        {
                            return None;
                        }
                        compound.pseudo_classes.push(PseudoClass::Not(argument))
                    }
                    (false, true, "is" | "matches" | "where") => {
                        let argument = trim_css_whitespace(&argument).to_string();
                        // Forgiving list: invalid entries are dropped.
                        let valid = split_selector_group(&argument)
                            .into_iter()
                            .filter(|selector| parse_selector_chain(selector).is_some())
                            .collect::<Vec<_>>();
                        if valid.is_empty() {
                            compound.unsupported = true;
                        } else if name == "where" {
                            compound
                                .pseudo_classes
                                .push(PseudoClass::Where(valid.join(", ")))
                        } else {
                            compound
                                .pseudo_classes
                                .push(PseudoClass::Is(valid.join(", ")))
                        }
                    }
                    (false, true, "nth-child" | "nth-last-child") => {
                        let (an_plus_b, selector) = split_nth_of_selector(&argument);
                        let valid_selector = selector.is_none_or(|selector| {
                            !selector.is_empty()
                                && split_selector_group(selector)
                                    .into_iter()
                                    .all(|single| parse_selector_chain(&single).is_some())
                        });
                        if parse_an_plus_b(an_plus_b).is_none() || !valid_selector {
                            compound.unsupported = true;
                        } else if name == "nth-child" {
                            compound
                                .pseudo_classes
                                .push(PseudoClass::NthChild(argument))
                        } else {
                            compound
                                .pseudo_classes
                                .push(PseudoClass::NthLastChild(argument))
                        }
                    }
                    (false, true, "nth-of-type") => compound
                        .pseudo_classes
                        .push(PseudoClass::NthOfType(argument)),
                    (false, true, "nth-last-of-type") => compound
                        .pseudo_classes
                        .push(PseudoClass::NthLastOfType(argument)),
                    _ => return None,
                }
                consumed_any = true;
            }
            _ => break,
        }
    }

    if !consumed_any {
        return None;
    }
    Some((compound, pos))
}

fn parse_attribute_matcher(expression: &str) -> Option<(&str, &str, &str)> {
    for operator in ["~=", "|=", "^=", "$=", "*=", "="] {
        if let Some((name, value)) = expression.split_once(operator) {
            return Some((name, operator, value));
        }
    }
    None
}

fn parse_attribute_value_modifier(value: &str) -> Option<(&str, bool)> {
    let value = trim_css_whitespace(value);
    let value_end = if let Some(quote @ ('\'' | '"')) = value.chars().next() {
        let mut escaped = false;
        value
            .char_indices()
            .skip(1)
            .find_map(|(index, character)| {
                if escaped {
                    escaped = false;
                    return None;
                }
                if character == '\\' {
                    escaped = true;
                    return None;
                }
                (character == quote).then_some(index + character.len_utf8())
            })?
    } else {
        value
            .char_indices()
            .find_map(|(index, character)| {
                matches!(character, ' ' | '\t' | '\n' | '\r' | '\u{000c}').then_some(index)
            })
            .unwrap_or(value.len())
    };
    let raw_value = &value[..value_end];
    let modifier = trim_css_whitespace(&value[value_end..]);
    let insensitive = match modifier {
        "" | "s" | "S" => false,
        "i" | "I" => true,
        _ => return None,
    };
    Some((raw_value, insensitive))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(tag: &str, id: Option<&str>, classes: &[&str]) -> SelectorContext {
        SelectorContext::new(tag, id, classes)
    }

    fn setup() {
        clear_rules();
    }

    #[test]
    fn matches_tag_class_id_universal() {
        setup();
        register_rule("div", &[("color", "red")]);
        register_rule(".item", &[("width", "10px")]);
        register_rule("#main", &[("height", "20px")]);
        register_rule("*", &[("gap", "1px")]);

        let matched = matching_declarations("div", Some("main"), &["item"], &[]);
        let props: Vec<&str> = matched.iter().map(|(p, _, _)| p.as_str()).collect();
        assert!(props.contains(&"color"));
        assert!(props.contains(&"width"));
        assert!(props.contains(&"height"));
        assert!(props.contains(&"gap"));

        let none = matching_declarations("span", None, &[], &[]);
        assert!(none.iter().all(|(p, _, _)| p == "gap"));
    }

    #[test]
    fn candidate_index_skips_unrelated_subject_buckets() {
        setup();
        for index in 0..128 {
            register_rule(&format!(".unrelated-{index}"), &[("unused", "true")]);
        }
        register_rule("#target", &[("id-hit", "true")]);
        register_rule(".active", &[("class-hit", "true")]);
        register_rule("[data-state]", &[("attribute-hit", "true")]);
        register_rule("button", &[("tag-hit", "true")]);
        register_rule("*", &[("universal-hit", "true")]);

        let element = SelectorContext::new("button", Some("target"), &["active"])
            .with_attributes(&[("data-state", "ready")]);
        assert_eq!(rule_count(), 133);
        assert_eq!(candidate_rule_count_for_context(&element), 5);
        assert_eq!(matching_declarations_for_context(&element, &[]).len(), 5);
    }

    #[test]
    fn ancestor_filter_skips_same_subject_rules_before_chain_matching() {
        setup();
        for _ in 0..128 {
            register_rule(".missing .target", &[("unused", "true")]);
        }
        register_rule(".present .target", &[("matched", "true")]);

        let element = SelectorContext::new("span", None, &["target"]);
        let ancestors = [SelectorContext::new("div", None, &["present"])];
        assert_eq!(candidate_rule_count_for_context(&element), 129);
        assert_eq!(
            ancestor_filtered_candidate_rule_count_for_context(&element, &ancestors),
            1
        );
        assert_eq!(
            matching_declarations_for_context(&element, &ancestors).len(),
            1
        );
    }

    #[test]
    #[ignore = "diagnostic microbenchmark; run in release mode with --nocapture"]
    fn ancestor_filter_microbenchmark() {
        use std::hint::black_box;
        use std::time::Instant;

        // This isolates stylesheet candidate filtering, not browser rendering
        // or end-to-end frame latency. Compare the same test on both revisions.
        for depth in [0, 32, 256] {
            let ancestors = vec![SelectorContext::new("div", None, &["active"]); depth];
            let target = SelectorContext::new("span", None, &["target"]);
            for (scenario, selector) in [
                ("simple", ".target"),
                ("ancestor-hit", ".active .target"),
                ("ancestor-miss", ".missing .target"),
                ("no-candidates", ".other"),
            ] {
                setup();
                register_rule(selector, &[("color", "red")]);
                for _ in 0..1_000 {
                    black_box(matching_declarations_for_context(&target, &ancestors));
                }
                let iterations = match depth {
                    0 => 1_000_000,
                    32 => 200_000,
                    _ => 30_000,
                };
                for repetition in 0..5 {
                    let started = Instant::now();
                    for _ in 0..iterations {
                        black_box(matching_declarations_for_context(
                            black_box(&target),
                            black_box(&ancestors),
                        ));
                    }
                    println!(
                        "ancestor-filter scenario={scenario} depth={depth} repetition={repetition} ns_per_op={:.2}",
                        started.elapsed().as_nanos() as f64 / f64::from(iterations)
                    );
                }
            }
        }
    }

    #[test]
    fn direct_compound_match_agrees_with_selector_context_match() {
        setup();
        let selectors = [
            "div", "DIV", "span", "*", "*|div", ".a", ".a.b", ".b.a", ".missing", "div.a",
            "div.a.b", "#x", "div#x", "#y", "span#y.c", "svg|rect", "x|item", "item", "ns:item",
            "*|item", ".A", "#X",
        ];
        let compounds: Vec<CompoundSelector> = selectors
            .iter()
            .filter_map(|selector| {
                let chars: Vec<char> = selector.chars().collect();
                parse_compound(&chars, 0).map(|(compound, _)| compound)
            })
            .collect();
        assert!(compounds.len() >= 18);
        for html_document in [true, false] {
            let mut document = Document::new();
            document.set_html_document(html_document);
            let body = document.body().id;
            let mut nodes = Vec::new();
            for (tag, id, class) in [
                ("div", Some("x"), Some("a b")),
                ("DIV", None, Some("a")),
                ("span", Some("y"), Some("c a")),
                ("ns:item", None, None),
                ("item", Some("x"), Some("A")),
                ("rect", None, Some("b a b")),
            ] {
                let element = document.create_element(tag);
                if let Some(id) = id {
                    element.set_attribute(&mut document, "id", id);
                }
                if let Some(class) = class {
                    element.set_attribute(&mut document, "class", class);
                }
                document.append_child(body, element.id);
                nodes.push(element.id);
            }
            let mut compared = 0;
            let mut matched = 0;
            for compound in &compounds {
                for node in &nodes {
                    let direct = compound.matches_node_directly(&document, *node);
                    let via_context = compound.matches_without_pseudo_classes(
                        &selector_context_for_node(&document, *node),
                    );
                    assert_eq!(
                        direct,
                        Some(via_context),
                        "html_document={html_document} compound={compound:?} tag={}",
                        document.get_node(*node).tag.as_str()
                    );
                    compared += 1;
                    matched += usize::from(via_context);
                }
            }
            assert_eq!(compared, compounds.len() * nodes.len());
            assert!(matched > 8, "the probe set must exercise matches");
            assert!(matched < compared, "the probe set must exercise misses");
        }
    }

    #[test]
    fn attribute_compounds_match_directly_without_owned_context() {
        setup();
        let chars: Vec<char> = "div[data-x=\"1\"]".chars().collect();
        let (compound, _) = parse_compound(&chars, 0).expect("parse");
        let mut document = Document::new();
        let element = document.create_element("div");
        document.append_child(document.body().id, element.id);
        reset_node_selector_context_constructions();
        assert_eq!(
            compound.matches_node_directly(&document, element.id),
            Some(false)
        );
        assert!(!compound_matches_node(
            &document, element.id, &compound, None
        ));
        element.set_attribute(&mut document, "data-x", "1");
        assert_eq!(
            compound.matches_node_directly(&document, element.id),
            Some(true)
        );
        assert!(compound_matches_node(
            &document, element.id, &compound, None
        ));
        assert_eq!(
            node_selector_context_constructions(),
            0,
            "attribute compounds must not build an owned selector context"
        );
    }

    #[test]
    fn lazy_ancestor_filter_observes_mutations_in_node_and_pseudo_cascades() {
        setup();
        register_rule("span", &[("color", "blue")]);
        register_rule(".active span", &[("color", "red")]);
        register_rule(".active span::before", &[("content", "'active'")]);
        let mut document = Document::new();
        let parent = document.create_element("div");
        let target = document.create_element("span");
        document.append_child(document.body().id, parent.id);
        document.append_child(parent.id, target.id);

        let initial = matching_declarations_for_node(&document, target.id);
        assert_eq!(initial.len(), 1);
        assert_eq!(initial[0].1, "blue");
        assert!(matching_pseudo_declarations_for_node(&document, target.id, "::before").is_empty());

        parent.set_attribute(&mut document, "class", "active");
        let active = matching_declarations_for_node(&document, target.id);
        assert_eq!(active.len(), 2);
        assert_eq!(active[1].1, "red");
        assert_eq!(
            matching_pseudo_declarations_for_node(&document, target.id, "::before")[0].1,
            "'active'"
        );

        parent.set_attribute(&mut document, "class", "inactive");
        assert_eq!(
            matching_declarations_for_node(&document, target.id),
            initial
        );
        assert!(matching_pseudo_declarations_for_node(&document, target.id, "::before").is_empty());

        let active_parent = document.create_element("div");
        active_parent.set_attribute(&mut document, "class", "active");
        document.append_child(document.body().id, active_parent.id);
        document.append_child(active_parent.id, target.id);
        assert_eq!(matching_declarations_for_node(&document, target.id), active);
        assert_eq!(
            matching_pseudo_declarations_for_node(&document, target.id, "::before")[0].1,
            "'active'"
        );
    }

    #[test]
    fn selector_parse_cache_reuses_valid_and_invalid_results() {
        selector_parse_cache::clear_for_test();
        let target = SelectorContext::new("span", None, &["target"]);

        assert_eq!(selector_matches_context(".target", &target, &[]), Ok(true));
        assert_eq!(selector_matches_context(".target", &target, &[]), Ok(true));
        assert_eq!(selector_matches_context("[data-x=", &target, &[]), Err(()));
        assert_eq!(selector_matches_context("[data-x=", &target, &[]), Err(()));

        assert_eq!(selector_parse_cache::parse_count_for_test(), 2);
    }

    #[test]
    fn selector_parse_cache_is_bounded_and_evicts_the_least_recently_used_entry() {
        selector_parse_cache::clear_for_test();
        let target = SelectorContext::new("span", None, &[]);
        for index in 0..selector_parse_cache::SELECTOR_PARSE_CACHE_CAPACITY {
            let selector = format!(".item-{index}");
            assert_eq!(selector_matches_context(&selector, &target, &[]), Ok(false));
        }

        assert_eq!(selector_matches_context(".item-0", &target, &[]), Ok(false));
        assert_eq!(
            selector_matches_context(".overflow", &target, &[]),
            Ok(false)
        );
        assert_eq!(selector_matches_context(".item-1", &target, &[]), Ok(false));
        assert_eq!(
            selector_parse_cache::parse_count_for_test(),
            selector_parse_cache::SELECTOR_PARSE_CACHE_CAPACITY + 2
        );
    }

    static DEFERRED_RUNS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn deferred_sibling_styles() {
        DEFERRED_RUNS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        // Registration itself touches the rule set; it must not re-enter.
        assert_eq!(rule_count(), 0);
        register_rule(".lead + .b", &[("color", "red")]);
        register_rule("li:first-child", &[("color", "blue")]);
    }

    fn deferred_runs() -> usize {
        DEFERRED_RUNS.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[test]
    fn deferred_compiled_rules_run_once_on_first_styled_access() {
        // Fresh threads: rules are thread-local, as on a worker thread. The
        // counter is shared, so the cases run one after another.
        let run = |probe: fn() -> bool| {
            std::thread::spawn(move || {
                let before = deferred_runs();
                defer_compiled_rules(deferred_sibling_styles);
                assert_eq!(
                    deferred_runs(),
                    before,
                    "deferral must not register eagerly"
                );
                assert!(probe());
                assert_eq!(deferred_runs(), before + 1);
                // Later accesses see the same rules without re-registering.
                assert_eq!(rule_count(), 2);
                assert!(has_sibling_dependencies() && has_structural_dependencies());
                assert_eq!(deferred_runs(), before + 1);
            })
            .join()
            .unwrap();
        };
        // Style-read gates, rule-set readers and writers.
        run(has_rules);
        run(has_position_dependent_rules);
        run(|| generation() > 1);
        run(|| rule_count() == 2);
        run(|| {
            let mut document = Document::new();
            let item = document.create_element("li");
            document.append_child(document.body().id, item.id);
            matching_declarations_for_node(&document, item.id)
                .iter()
                .any(|declaration| declaration.1 == "blue")
        });
        run(|| {
            register_rule("p", &[("color", "green")]);
            // Compiled rules keep their eager order ahead of later rules.
            RULES.with(|rules| rules.borrow().rules.len()) == 3 && {
                clear_rules();
                register_rule(".lead + .b", &[("color", "red")]);
                register_rule("li:first-child", &[("color", "blue")]);
                true
            }
        });
        // The mutation-only dependency flags, and so building a worker's
        // host document skeleton, do not build the copy.
        let before = deferred_runs();
        std::thread::spawn(|| {
            defer_compiled_rules(deferred_sibling_styles);
            let _document = Document::new();
            assert!(
                !(has_sibling_dependencies()
                    || has_structural_dependencies()
                    || has_relational_dependencies()
                    || has_sibling_scoped_relational()
                    || has_style_attribute_dependencies())
            );
        })
        .join()
        .unwrap();
        assert_eq!(deferred_runs(), before);
    }

    #[test]
    fn invalidation_dependencies_track_active_rules_and_owner_cleanup() {
        setup();
        assert!(!has_sibling_dependencies());
        assert!(!has_relational_dependencies());

        register_rule_for_owner(7, ".a + .b", &[("color", "red")]);
        assert!(has_sibling_dependencies());
        assert!(!has_relational_dependencies());

        register_rule_for_owner(8, ".host:not(:has(.flag))", &[("color", "blue")]);
        assert!(has_relational_dependencies());

        clear_owner(8);
        assert!(has_sibling_dependencies());
        assert!(!has_relational_dependencies());
        clear_owner(7);
        assert!(!has_sibling_dependencies());
        assert!(!has_structural_dependencies());
        register_rule("li:first-child", &[("color", "blue")]);
        assert!(has_structural_dependencies());
        assert!(!has_sibling_dependencies());
    }

    #[test]
    fn style_attribute_dependency_needs_an_attribute_selector() {
        setup();
        assert!(!has_style_attribute_dependencies());
        for selector in [
            ".monaco-style",
            "div:not(.inline-style)",
            ":is(.a-style, .b)",
            ":where(styled-box)",
            "li:not([data-style])",
            "li:not([styles])",
        ] {
            register_rule(selector, &[("color", "red")]);
            assert!(
                !has_style_attribute_dependencies(),
                "{selector} cannot observe the style attribute"
            );
        }
        for selector in [
            "[style]",
            "div[style*=\"x\"]",
            "div:not([ STYLE ])",
            ":is(p, [style^=a])",
            "div:has([style=\"a\"])",
        ] {
            setup();
            register_rule(selector, &[("color", "red")]);
            assert!(
                has_style_attribute_dependencies(),
                "{selector} observes the style attribute"
            );
        }
    }

    fn nth_of_fixture() -> (Document, Vec<NodeId>) {
        let mut document = Document::new();
        let list = document.create_element("ul");
        document.body().append_child(&mut document, list);
        // li.a, li.b, li.a, li.b, li.a
        let items = ["a", "b", "a", "b", "a"]
            .into_iter()
            .map(|class| {
                let item = document.create_element("li");
                item.class_list_add(&mut document, class);
                list.append_child(&mut document, item);
                item.id
            })
            .collect();
        (document, items)
    }

    fn nth_of_matches(document: &Document, items: &[NodeId], selector: &str) -> Vec<usize> {
        items
            .iter()
            .enumerate()
            .filter(|(_, item)| selector_matches_node(selector, document, **item) == Ok(true))
            .map(|(index, _)| index)
            .collect()
    }

    #[test]
    fn nth_child_of_selector_counts_only_matching_siblings() {
        let (document, items) = nth_of_fixture();
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(2 of .a)"),
            [2]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(1 of .b)"),
            [1]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(odd of .a)"),
            [0, 4]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(2n+1 OF .a)"),
            [0, 4]
        );
        // The subject itself must match the selector list.
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(1 of .b)"),
            [1]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(n of .b)"),
            [1, 3]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(2 of .a, .b)"),
            [1]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(2 of :not(.b))"),
            [2]
        );
    }

    #[test]
    fn nth_last_child_of_selector_counts_from_the_end_among_matching_siblings() {
        let (document, items) = nth_of_fixture();
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-last-child(1 of .a)"),
            [4]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-last-child(1 of .b)"),
            [3]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-last-child(2 of .a)"),
            [2]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-last-child(1 of :not(.a))"),
            [3]
        );
    }

    #[test]
    fn nth_child_without_of_still_counts_every_element_sibling() {
        let (document, items) = nth_of_fixture();
        assert_eq!(nth_of_matches(&document, &items, "li:nth-child(2)"), [1]);
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-child(2n)"),
            [1, 3]
        );
        assert_eq!(
            nth_of_matches(&document, &items, "li:nth-last-child(1)"),
            [4]
        );
    }

    #[test]
    fn nth_child_of_selector_rejects_invalid_arguments() {
        let (document, items) = nth_of_fixture();
        for selector in [
            "li:nth-child(2 of)",
            "li:nth-child(2 of ,)",
            "li:nth-child(banana of .a)",
            "li:nth-last-child(1 of [)",
        ] {
            assert!(
                nth_of_matches(&document, &items, selector).is_empty(),
                "{selector}"
            );
        }
        // `of S` is not part of the `-of-type` forms.
        assert!(nth_of_matches(&document, &items, "li:nth-of-type(1 of .a)").is_empty());
    }

    #[test]
    fn split_nth_of_selector_requires_whitespace_around_of() {
        assert_eq!(split_nth_of_selector("2n+1 of .a"), ("2n+1", Some(".a")));
        assert_eq!(
            split_nth_of_selector(" odd\tOf\n.a, .b "),
            ("odd", Some(".a, .b"))
        );
        assert_eq!(split_nth_of_selector("2n+1"), ("2n+1", None));
        assert_eq!(split_nth_of_selector("2 of"), ("2", Some("")));
        assert_eq!(split_nth_of_selector("of"), ("of", None));
        assert_eq!(split_nth_of_selector("2 offset"), ("2 offset", None));
    }

    #[test]
    fn any_namespace_type_selector_uses_the_local_tag_bucket() {
        setup();
        register_rule("*|rect", &[("fill", "red")]);
        let element = SelectorContext::new("svg:rect", None, &[]).with_html_element(false);
        assert_eq!(candidate_rule_count_for_context(&element), 1);
        assert_eq!(matching_declarations_for_context(&element, &[]).len(), 1);
    }

    #[test]
    fn compiled_selector_bytecode_preserves_the_dynamic_parser_ir() {
        for selector in [
            "section#main.card[data-role='USER' i] > span.item:first-child::before",
            "[*|href][class~=active][lang|=en][data-id^=pre][data-id$=post][data-id*=middle]",
            ":last-child:last-of-type:first-of-type:only-child:only-of-type:empty:root",
            "a:link:visited:target:enabled:disabled:checked:dir(rtl):lang(en)",
            "div:has(> button):not(.hidden):nth-child(2n+1):nth-last-child(2):nth-of-type(odd):nth-last-of-type(even)",
        ] {
            let parsed = parse_selector_list(selector).expect("dynamic parser accepts selector");
            let bytecodes =
                compile_selector_bytecode(selector).expect("AOT compiler accepts selector");
            assert_eq!(parsed.len(), bytecodes.len());
            for (expected, bytecode) in parsed.iter().zip(bytecodes) {
                let decoded = selector_bytecode::decode(&bytecode).expect("bytecode decodes");
                assert_eq!(format!("{expected:?}"), format!("{decoded:?}"));
            }
        }
    }

    #[test]
    fn compiled_rules_share_registration_and_fail_closed_on_invalid_bytecode() {
        setup();
        let bytecodes = compile_selector_bytecode(".active, #target").unwrap();
        for bytecode in bytecodes {
            register_compiled_rule(&bytecode, &[("color", "red")]);
        }
        register_compiled_rule(&[255, 0, 0], &[("invalid", "true")]);

        assert_eq!(rule_count(), 2);
        assert_eq!(
            matching_declarations("div", None, &["active"], &[]).len(),
            1
        );
        assert_eq!(
            matching_declarations("div", Some("target"), &[], &[]).len(),
            1
        );
    }

    #[test]
    fn matches_compound() {
        setup();
        register_rule("div.item.active", &[("color", "red")]);
        register_rule("span.item", &[("color", "blue")]);

        let hit = matching_declarations("div", None, &["item", "active"], &[]);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].1, "red");

        let miss = matching_declarations("div", None, &["item"], &[]);
        assert!(miss.is_empty());
    }

    #[test]
    fn matches_descendant_and_child() {
        setup();
        register_rule(".monaco-editor .find-widget", &[("position", "absolute")]);
        register_rule(".outer > .inner", &[("color", "red")]);

        let ancestors = vec![ctx("body", None, &[]), ctx("div", None, &["monaco-editor"])];
        let hit = matching_declarations("div", None, &["find-widget"], &ancestors);
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].1, "absolute");

        // Grandparent .outer with parent div: descendant `> ` must fail...
        let ancestors = vec![ctx("div", None, &["outer"]), ctx("div", None, &[])];
        let miss = matching_declarations("span", None, &["inner"], &ancestors);
        assert!(miss.is_empty());
        // ...but with the direct parent being .outer it matches.
        let ancestors = vec![ctx("div", None, &["outer"])];
        let hit = matching_declarations("span", None, &["inner"], &ancestors);
        assert_eq!(hit.len(), 1);
    }

    #[test]
    fn descendant_chain_skips_levels() {
        setup();
        register_rule(".a .b .c", &[("color", "red")]);
        let ancestors = vec![
            ctx("div", None, &["a"]),
            ctx("div", None, &["x"]),
            ctx("div", None, &["b"]),
        ];
        let hit = matching_declarations("span", None, &["c"], &ancestors);
        assert_eq!(hit.len(), 1);
    }

    #[test]
    fn unqualified_type_selector_matches_a_prefixed_elements_local_name() {
        setup();
        register_rule("svg", &[("height", "100px")]);

        let hit = matching_declarations("svg:svg", None, &[], &[]);
        assert_eq!(hit.len(), 1);
    }

    #[test]
    fn specificity_then_registration_order() {
        setup();
        // Registered in this order on purpose: class first, then id, then tag.
        register_rule(".item", &[("color", "class")]);
        register_rule("#main", &[("color", "id")]);
        register_rule("div", &[("color", "tag")]);
        register_rule(".item", &[("width", "first")]);
        register_rule(".item", &[("width", "second")]);

        let matched = matching_declarations("div", Some("main"), &["item"], &[]);
        let applied: Vec<(&str, &str)> = matched
            .iter()
            .map(|(p, v, _)| (p.as_str(), v.as_str()))
            .collect();
        // tag < class < id specificity; same-specificity keeps registration order.
        assert_eq!(
            applied,
            [
                ("color", "tag"),
                ("color", "class"),
                ("width", "first"),
                ("width", "second"),
                ("color", "id")
            ]
        );
    }

    #[test]
    fn structural_pseudo_classes_match_but_dynamic_and_pseudo_elements_do_not() {
        setup();
        register_rule(".btn:hover", &[("color", "red")]);
        register_rule("li:first-child", &[("color", "blue")]);
        register_rule(":root", &[("display", "block")]);
        register_rule("a::before", &[("color", "green")]);

        assert!(matching_declarations("button", None, &["btn"], &[]).is_empty());
        assert!(matching_declarations("li", None, &[], &[]).is_empty());
        let first = SelectorContext::new("li", None, &[]).with_tree_state(true, false);
        assert_eq!(matching_declarations_for_context(&first, &[]).len(), 1);
        let root = SelectorContext::new("html", None, &[]).with_tree_state(true, true);
        assert_eq!(matching_declarations_for_context(&root, &[]).len(), 1);
        assert!(matching_declarations("a", None, &[], &[]).is_empty());
        assert_eq!(rule_count(), 4);
    }

    #[test]
    fn attribute_presence_and_equality_selectors_match_runtime_attributes() {
        setup();
        register_rule("button[disabled]", &[("opacity", "0.5")]);
        register_rule("[data-role='user']", &[("color", "white")]);

        let disabled =
            SelectorContext::new("button", None, &[]).with_attributes(&[("disabled", "")]);
        let user =
            SelectorContext::new("article", None, &[]).with_attributes(&[("data-role", "user")]);
        let assistant = SelectorContext::new("article", None, &[])
            .with_attributes(&[("data-role", "assistant")]);

        assert!(rule_matches(
            &RULES.with(|rules| rules.borrow().rules[0].clone()),
            &disabled,
            &[]
        ));
        assert!(rule_matches(
            &RULES.with(|rules| rules.borrow().rules[1].clone()),
            &user,
            &[]
        ));
        assert!(!rule_matches(
            &RULES.with(|rules| rules.borrow().rules[1].clone()),
            &assistant,
            &[]
        ));
    }

    #[test]
    fn attribute_match_operators_and_html_attribute_name_case_work() {
        setup();
        register_rule("[CLASS]", &[("present", "yes")]);
        register_rule("[class~=active]", &[("token", "yes")]);
        register_rule("[lang|=en]", &[("language", "yes")]);
        register_rule("[data-id^=pre]", &[("prefix", "yes")]);
        register_rule("[data-id$=post]", &[("suffix", "yes")]);
        register_rule("[data-id*=middle]", &[("substring", "yes")]);
        register_rule("[name*=user i]", &[("insensitive", "yes")]);
        let element = SelectorContext::new("div", None, &["button", "active"]).with_attributes(&[
            ("class", "button active"),
            ("lang", "en-GB"),
            ("data-id", "pre-middle-post"),
            ("name", "User"),
        ]);
        assert_eq!(matching_declarations_for_context(&element, &[]).len(), 7);
    }

    #[test]
    fn node_matches_single_class_fast_path_preserves_parser_and_fallback_semantics() {
        selector_parse_cache::clear_for_test();
        let mut document = Document::new();
        let element = document.create_element("div");
        element.set_attribute(&mut document, "class", "active other");
        element.set_attribute(&mut document, "data-value", ",");
        document.append_child(document.body().id, element.id);

        assert_eq!(
            selector_matches_node(".active", &document, element.id),
            Ok(true)
        );
        assert_eq!(
            selector_matches_node(r".act\69 ve", &document, element.id),
            Ok(true),
            "the fast path must use the parser's decoded class token"
        );
        assert_eq!(
            selector_matches_node(".inactive", &document, element.id),
            Ok(false)
        );
        assert_eq!(
            selector_matches_node(".active.other", &document, element.id),
            Ok(true),
            "multi-class compounds must retain the general matcher"
        );
        assert_eq!(
            selector_matches_node("div.active", &document, element.id),
            Ok(true),
            "tag/class compounds must retain the general matcher"
        );
        assert_eq!(
            selector_matches_node("[class~=active]", &document, element.id),
            Ok(true),
            "attribute selectors must retain the general matcher"
        );
        assert_eq!(
            selector_matches_node("[data-value=',']", &document, element.id),
            Ok(true),
            "commas nested in attributes must retain the group-aware matcher"
        );
        assert_eq!(
            selector_matches_node(".inactive, .active", &document, element.id),
            Ok(true),
            "selector lists must retain parsing and short-circuit semantics"
        );
        assert_eq!(
            selector_matches_node(":is(.inactive, .active)", &document, element.id),
            Ok(true),
            "commas nested in functional pseudo-classes must retain the group-aware matcher"
        );
        assert_eq!(
            selector_matches_node(":is(.inactive)", &document, element.id),
            Ok(false),
            "functional pseudo-classes must not be mistaken for a bare class selector"
        );
        assert_eq!(selector_matches_node(".", &document, element.id), Err(()));
        assert_eq!(
            selector_matches_node("div >", &document, element.id),
            Err(())
        );

        let parsed = parse_selector_chain_cached(".active").unwrap();
        assert_eq!(
            single_class_selector(&parsed.chain, &parsed.combinators),
            Some("active")
        );
        let compound = parse_selector_chain_cached(".active.other").unwrap();
        assert_eq!(
            single_class_selector(&compound.chain, &compound.combinators),
            None
        );
    }

    #[test]
    fn foreign_element_type_and_attribute_names_are_case_sensitive() {
        setup();
        register_rule("lineargradient[viewbox]", &[("wrong-case", "yes")]);
        register_rule("linearGradient[viewBox]", &[("exact-case", "yes")]);
        let element = SelectorContext::new("linearGradient", None, &[])
            .with_attributes(&[("viewBox", "0 0 10 10")])
            .with_html_element(false);
        let declarations = matching_declarations_for_context(&element, &[]);
        assert_eq!(declarations.len(), 1);
        assert_eq!(
            (declarations[0].0.as_str(), declarations[0].1.as_str()),
            ("exact-case", "yes")
        );
    }

    #[test]
    fn node_matcher_stays_equivalent_to_owned_context_reference() {
        setup();
        let mut document = Document::new();
        let parent = document.create_element("div");
        let target = document.create_element("span");
        let child = document.create_element("em");
        let sibling = document.create_element("strong");
        parent.set_attribute(&mut document, "class", "outer");
        target.set_attribute(&mut document, "id", "target");
        target.set_attribute(&mut document, "class", "button active");
        target.set_attribute(&mut document, "lang", "en-GB");
        target.set_attribute(&mut document, "data-id", "pre-middle-post");
        target.set_attribute(&mut document, "name", "User");
        child.set_attribute(&mut document, "class", "child");
        document.append_child(document.body().id, parent.id);
        document.append_child(parent.id, target.id);
        document.append_child(target.id, child.id);
        document.append_child(parent.id, sibling.id);
        document.set_focus_state(Some(target.id), true);

        for (selector, target_id, expected) in [
            ("span", None, true),
            ("SPAN", None, true),
            ("#target", None, true),
            (".active", None, true),
            (".missing", None, false),
            ("[CLASS]", None, true),
            ("[class~=active]", None, true),
            ("[lang|=EN]", None, true),
            ("[data-id^=pre]", None, true),
            ("[data-id$=post]", None, true),
            ("[data-id*=middle]", None, true),
            ("[name*=user i]", None, true),
            ("[name=User s]", None, true),
            ("[name=user s]", None, false),
            ("[class~=ACTIVE i]", None, true),
            ("[class~=ACTIVE s]", None, false),
            ("[data-id|=PRE i]", None, true),
            ("[data-id|=PRE s]", None, false),
            ("[data-id^=PRE i]", None, true),
            ("[data-id^=PRE s]", None, false),
            ("[data-id$=POST i]", None, true),
            ("[data-id$=POST s]", None, false),
            ("[data-id*=MIDDLE i]", None, true),
            ("[data-id*=MIDDLE s]", None, false),
            (r#".\61 ctive"#, None, true),
            ("span:first-child", None, true),
            ("span:last-child", None, false),
            ("span:first-of-type", None, true),
            ("span:last-of-type", None, true),
            ("span:only-child", None, false),
            ("span:only-of-type", None, true),
            ("span:empty", None, false),
            ("span:nth-child(1)", None, true),
            ("span:nth-last-child(2)", None, true),
            ("span:nth-of-type(1)", None, true),
            ("span:nth-last-of-type(1)", None, true),
            ("span:root", None, false),
            ("span:focus", None, true),
            ("span:focus-visible", None, true),
            ("span:focus-within", None, true),
            ("span:target", Some("target"), true),
            ("span:not(.missing)", None, true),
            ("span:has(> .child)", None, true),
        ] {
            let parsed = parse_selector_chain_cached(selector).expect("valid selector");
            assert_eq!(parsed.chain.len(), 1, "selector={selector}");
            let compound = &parsed.chain[0];
            assert_eq!(
                compound_matches_node_via_owned_context(&document, target.id, compound, target_id,),
                expected,
                "owned reference selector={selector}",
            );
            assert_eq!(
                compound_matches_node(&document, target.id, compound, target_id),
                expected,
                "candidate selector={selector}",
            );
        }

        for (selector, expected) in [
            ("div > span.active", Ok(true)),
            ("body span.active", Ok(true)),
            ("span.active + em", Ok(false)),
            ("span.active ~ strong", Ok(false)),
            (".missing, span.active", Ok(true)),
            (r#"[data-id='pre,middle'], span.active"#, Ok(true)),
            ("span,,em", Err(())),
        ] {
            assert_eq!(
                selector_matches_node(selector, &document, target.id),
                expected,
                "selector={selector}",
            );
        }
        assert_eq!(
            selector_matches_node("span.active ~ strong", &document, sibling.id),
            Ok(true),
        );
        assert_eq!(
            selector_matches_node(":root", &document, document.body().id),
            Ok(true),
        );
        assert_eq!(
            selector_matches_node_relative_to_scope(
                ".active", &document, target.id, parent.id, None,
            ),
            Ok(true),
        );
    }

    #[test]
    fn node_matcher_keeps_foreign_and_xml_case_semantics() {
        setup();
        let mut document = Document::new();
        document.set_html_document(false);
        let target = document.create_element("svg:linearGradient");
        document.set_html_element(target.id, false);
        target.set_attribute_ns(
            &mut document,
            Some("http://www.w3.org/1999/xlink"),
            "xlink:href",
            Some("xlink"),
            "href",
            "Value",
        );
        document.append_child(document.body().id, target.id);

        for (selector, expected) in [
            ("linearGradient", true),
            ("lineargradient", false),
            ("*|linearGradient", true),
            ("[*|href]", true),
            ("[*|href=Value]", true),
            ("[*|href=value]", false),
            ("[*|HREF]", false),
        ] {
            let parsed = parse_selector_chain_cached(selector).expect("valid selector");
            let compound = parsed.chain.last().expect("selector compound");
            assert_eq!(
                compound_matches_node_via_owned_context(&document, target.id, compound, None),
                expected,
                "owned reference selector={selector}",
            );
            assert_eq!(
                compound_matches_node(&document, target.id, compound, None),
                expected,
                "candidate selector={selector}",
            );
        }
    }

    #[test]
    fn node_matcher_keeps_foreign_element_case_semantics_in_html_documents() {
        setup();
        let mut document = Document::new();
        let target = document.create_element("svg:linearGradient");
        document.set_html_element(target.id, false);
        target.set_attribute_ns(
            &mut document,
            Some("http://www.w3.org/1999/xlink"),
            "xlink:href",
            Some("xlink"),
            "href",
            "Value",
        );
        document.append_child(document.body().id, target.id);

        for (selector, expected) in [
            ("linearGradient", true),
            ("lineargradient", false),
            ("[*|href=Value s]", true),
            ("[*|href=value s]", false),
            ("[*|href=value i]", true),
        ] {
            let parsed = parse_selector_chain_cached(selector).expect("valid selector");
            let compound = parsed.chain.last().expect("selector compound");
            assert_eq!(
                compound_matches_node_via_owned_context(&document, target.id, compound, None),
                expected,
                "owned reference selector={selector}",
            );
            assert_eq!(
                compound_matches_node(&document, target.id, compound, None),
                expected,
                "candidate selector={selector}",
            );
        }
    }

    #[test]
    fn node_matcher_reads_live_class_and_attribute_state() {
        setup();
        let mut document = Document::new();
        let target = document.create_element("span");
        document.append_child(document.body().id, target.id);
        reset_node_selector_context_constructions();

        target.set_class_name(&mut document, "active");
        assert_eq!(
            selector_matches_node(".active", &document, target.id),
            Ok(true)
        );
        target.set_class_name(&mut document, "inactive");
        assert_eq!(
            selector_matches_node(".active", &document, target.id),
            Ok(false)
        );
        assert_eq!(
            selector_matches_node(".inactive", &document, target.id),
            Ok(true)
        );
        target.set_attribute(&mut document, "data-state", "ready");
        assert_eq!(
            selector_matches_node("[data-state=ready]", &document, target.id),
            Ok(true),
        );
        target.remove_attribute(&mut document, "data-state");
        assert_eq!(
            selector_matches_node("[data-state=ready]", &document, target.id),
            Ok(false),
        );
        assert_eq!(
            node_selector_context_constructions(),
            0,
            "node selector matching must not materialize owned SelectorContext values",
        );
    }

    #[test]
    fn any_namespace_attribute_selector_matches_by_local_name() {
        setup();
        register_rule("[*|href]", &[("present", "yes")]);
        register_rule("[*|href=foo]", &[("equals", "yes")]);
        let element = SelectorContext::new("svg", None, &[])
            .with_attributes(&[("xlink:href", "foo")])
            .with_html_element(false);
        assert_eq!(matching_declarations_for_context(&element, &[]).len(), 2);
    }

    #[test]
    fn selector_api_only_pseudo_elements_are_valid_but_never_match_elements() {
        setup();
        for selector in [
            ":not(*|*)",
            "div:first-line",
            "::slotted(foo)",
            "::slotted(foo",
        ] {
            register_rule(selector, &[("matched", "no")]);
        }
        let element = SelectorContext::new("div", None, &[]);
        assert!(matching_declarations_for_context(&element, &[]).is_empty());
        assert_eq!(rule_count(), 4);
    }

    #[test]
    fn scroll_marker_pseudos_are_stripped_from_the_subject() {
        let (subject, pseudo) = strip_terminal_pseudo_element("#container::scroll-marker-group");
        assert_eq!(subject, "#container");
        assert_eq!(pseudo.as_deref(), Some("::scroll-marker-group"));
        let (subject, pseudo) = strip_terminal_pseudo_element("#container::column::scroll-marker");
        assert_eq!(subject, "#container");
        assert_eq!(pseudo.as_deref(), Some("::column::scroll-marker"));
        let (subject, pseudo) =
            strip_terminal_pseudo_element("#container::column::scroll-marker:target-current");
        assert_eq!(subject, "#container");
        assert_eq!(
            pseudo.as_deref(),
            Some("::column::scroll-marker:target-current")
        );
    }

    #[test]
    fn first_line_and_first_letter_rules_remain_isolated_from_the_originating_element() {
        setup();
        register_rule("p:first-line", &[("color", "fuchsia")]);
        register_rule("p::first-letter", &[("font-size", "98px")]);
        register_rule(":after", &[("border", "3px solid green")]);

        let element = SelectorContext::new("p", None, &[]);
        assert!(matching_declarations_for_context(&element, &[]).is_empty());
        assert_eq!(rule_count(), 3);
        RULES.with(|rules| {
            let rules = rules.borrow();
            assert_eq!(
                rules.rules[0].pseudo_element.as_deref(),
                Some("::first-line")
            );
            assert_eq!(
                rules.rules[1].pseudo_element.as_deref(),
                Some("::first-letter")
            );
            assert_eq!(rules.rules[2].pseudo_element.as_deref(), Some("::after"));
            assert_eq!(rules.rules[2].chain[0].tag.as_deref(), None);
        });
    }

    #[test]
    fn whitespace_before_a_pseudo_element_keeps_the_descendant_subject() {
        setup();
        let mut document = Document::new();
        let outer = document.create_element("div");
        let inner = document.create_element("p");
        outer.append_child(&mut document, inner);
        document.body().append_child(&mut document, outer);
        register_rule("p:after", &[("content", "'FAILED'")]);
        register_rule("div :after", &[("content", "'PASSED'")]);

        let outer_declarations =
            matching_pseudo_declarations_for_node(&document, outer.id, "::after");
        assert!(
            outer_declarations.is_empty(),
            "a descendant pseudo must not match div itself"
        );
        let inner_declarations =
            matching_pseudo_declarations_for_node(&document, inner.id, "::after");
        assert_eq!(
            inner_declarations
                .last()
                .map(|(_, value, _)| value.as_str()),
            Some("'PASSED'")
        );
    }

    #[test]
    fn comma_groups_split_into_rules() {
        setup();
        register_rule(".a, div.b , #c", &[("color", "red")]);
        assert_eq!(rule_count(), 3);
        assert_eq!(matching_declarations("span", None, &["a"], &[]).len(), 1);
        assert_eq!(matching_declarations("div", None, &["b"], &[]).len(), 1);
        assert_eq!(matching_declarations("p", Some("c"), &[], &[]).len(), 1);
    }

    #[test]
    fn invalid_selector_member_invalidates_the_complete_list() {
        setup();
        for selector in [
            "p:first-line p, #target",
            "p:first-line[id=target], #target",
            ":lang(), #target",
            "p:unknown-pseudo, #target",
        ] {
            register_rule(selector, &[("color", "red")]);
        }
        assert_eq!(rule_count(), 0);
    }

    #[test]
    fn pseudo_class_names_are_ascii_case_insensitive() {
        setup();
        register_rule("div:fiRsT-cHiLd", &[("color", "green")]);
        let element = SelectorContext::new("div", None, &[]).with_tree_state(true, false);
        assert_eq!(matching_declarations_for_context(&element, &[]).len(), 1);
    }

    fn assert_node_first_child_state(document: &Document, expected: &[(NodeId, bool)]) {
        for &(id, expected) in expected {
            let node = document.get_node(id);
            let reference = node.parent.is_some_and(|parent| {
                document
                    .children_ids(parent)
                    .into_iter()
                    .find(|sibling| document.get_node(*sibling).node_type == NodeType::Element)
                    == Some(id)
            });
            let context = selector_context_for_node(document, id);
            assert_eq!(context.is_first_child, expected, "node {id:?}");
            assert_eq!(context.is_first_child, reference, "node {id:?}");
            assert_eq!(document.matches_selector(id, ":first-child"), Ok(expected));
        }
    }

    #[test]
    fn node_first_child_context_skips_text_and_comments_and_rejects_detached_nodes() {
        setup();
        let mut document = Document::new();
        let parent = document.create_element("div");
        let leading_text = document.create_text_node("before");
        let leading_comment = document.create_comment("before");
        let first = document.create_element("span");
        let middle_text = document.create_text_node("between");
        let middle_comment = document.create_comment("between");
        let second = document.create_element("span");
        let trailing_text = document.create_text_node("after");
        first.set_class_name(&mut document, "item");
        second.set_class_name(&mut document, "item");
        assert_node_first_child_state(
            &document,
            &[
                (parent.id, false),
                (first.id, false),
                (leading_comment.id, false),
            ],
        );
        for id in [
            leading_text.id,
            leading_comment.id,
            first.id,
            middle_text.id,
            middle_comment.id,
            second.id,
            trailing_text.id,
        ] {
            document.append_child(parent.id, id);
        }
        let expected = [
            (leading_text.id, false),
            (leading_comment.id, false),
            (first.id, true),
            (middle_text.id, false),
            (middle_comment.id, false),
            (second.id, false),
            (trailing_text.id, false),
        ];
        // A child in a detached subtree is still its parent's first element.
        assert_node_first_child_state(&document, &expected);
        document.append_child(document.body().id, parent.id);
        assert_node_first_child_state(&document, &expected);
        assert_eq!(
            document.matches_selector(first.id, ".item:first-child"),
            Ok(true)
        );
        assert_eq!(
            document.matches_selector(second.id, ".item:first-child"),
            Ok(false)
        );
    }

    #[test]
    fn node_first_child_context_tracks_reorder_removal_and_reparenting() {
        setup();
        let mut document = Document::new();
        let parent = document.create_element("div");
        let destination = document.create_element("section");
        document.append_child(document.body().id, parent.id);
        document.append_child(document.body().id, destination.id);
        let leading_text = document.create_text_node("before");
        let leading_comment = document.create_comment("before");
        let first = document.create_element("span");
        let middle_text = document.create_text_node("between");
        let second = document.create_element("span");
        for id in [
            leading_text.id,
            leading_comment.id,
            first.id,
            middle_text.id,
            second.id,
        ] {
            document.append_child(parent.id, id);
        }
        let destination_comment = document.create_comment("destination");
        let anchor = document.create_element("b");
        document.append_child(destination.id, destination_comment.id);
        document.append_child(destination.id, anchor.id);
        assert_node_first_child_state(&document, &[(first.id, true), (second.id, false)]);

        document.insert_before(parent.id, second.id, first.id);
        assert_node_first_child_state(&document, &[(first.id, false), (second.id, true)]);
        document.remove_child(parent.id, second.id);
        assert_node_first_child_state(&document, &[(first.id, true), (second.id, false)]);
        document.append_child(destination.id, second.id);
        assert_node_first_child_state(&document, &[(anchor.id, true), (second.id, false)]);
        document.insert_before(destination.id, first.id, anchor.id);
        assert_node_first_child_state(
            &document,
            &[
                (first.id, true),
                (anchor.id, false),
                (second.id, false),
                (middle_text.id, false),
            ],
        );
        document.remove_child(destination.id, first.id);
        assert_node_first_child_state(&document, &[(first.id, false), (anchor.id, true)]);
        document.remove_child(destination.id, anchor.id);
        assert_node_first_child_state(&document, &[(anchor.id, false), (second.id, true)]);
    }

    #[test]
    fn sibling_combinators_match_preceding_element_contexts() {
        setup();
        register_rule(".a + .b", &[("color", "red")]);
        register_rule(".a ~ .c", &[("color", "blue")]);
        let a = ctx("div", None, &["a"]);
        let b = ctx("div", None, &["b"]).with_previous_siblings(vec![a.clone()]);
        let c = ctx("div", None, &["c"]).with_previous_siblings(vec![a, b.clone()]);
        assert_eq!(matching_declarations_for_context(&b, &[])[0].1, "red");
        assert_eq!(matching_declarations_for_context(&c, &[])[0].1, "blue");
        assert_eq!(rule_count(), 2);
    }

    #[test]
    fn ancestor_filter_stops_at_sibling_edges_without_false_negatives() {
        setup();
        register_rule(".a + .b > .target", &[("color", "red")]);
        let a = ctx("div", None, &["a"]);
        let parent = ctx("div", None, &["b"]).with_previous_siblings(vec![a]);
        let target = ctx("span", None, &["target"]);

        assert_eq!(
            ancestor_filtered_candidate_rule_count_for_context(&target, &[parent.clone()]),
            1
        );
        assert_eq!(
            matching_declarations_for_context(&target, &[parent])[0].1,
            "red"
        );
    }

    #[test]
    fn clear_empties_registry() {
        setup();
        register_rule(".a", &[("color", "red")]);
        assert!(has_rules());
        clear_rules();
        assert!(!has_rules());
        assert_eq!(rule_count(), 0);
    }

    #[test]
    fn invalid_selector_member_discards_complete_group() {
        setup();
        register_rule("[1digit], div", &[("color", "red")]);
        register_rule("[title~=], p.valid", &[("color", "red")]);
        assert!(matching_declarations("div", None, &[], &[]).is_empty());
        assert!(matching_declarations("p", None, &["valid"], &[]).is_empty());
    }

    #[test]
    fn quoted_empty_token_selector_is_valid_and_never_matches() {
        setup();
        register_rule("[title~=\"\"], p.valid", &[("color", "green")]);
        let empty = SelectorContext::new("p", None, &[]).with_attributes(&[("title", "")]);
        assert!(matching_declarations_for_context(&empty, &[]).is_empty());
        assert_eq!(
            matching_declarations("p", None, &["valid"], &[])[0].1,
            "green"
        );
    }

    #[test]
    fn simple_id_selector_consumes_css_escapes_and_replacement_characters() {
        assert_eq!(
            parse_simple_id_selector(r"#\30 next"),
            Some("0next".to_string())
        );
        assert_eq!(
            parse_simple_id_selector("#spac\\65\r\ns"),
            Some("spaces".to_string())
        );
        assert_eq!(
            parse_simple_id_selector("#eof\\"),
            Some("eof\u{fffd}".to_string())
        );
        assert_eq!(
            parse_simple_id_selector("#ab\0c"),
            Some("ab\u{fffd}c".to_string())
        );
        assert_eq!(
            parse_simple_id_selector("#\u{a0}"),
            Some("\u{a0}".to_string())
        );
        assert_eq!(trim_css_whitespace(" \t#\u{2003}\r\n"), "#\u{2003}");
    }

    #[test]
    fn css_string_unescape_removes_escaped_line_continuations() {
        assert_eq!(css_unescape("left\\\nright"), Some("leftright".to_string()));
        assert_eq!(css_unescape("left\\\rright"), Some("leftright".to_string()));
        assert_eq!(
            css_unescape("left\\\r\nright"),
            Some("leftright".to_string())
        );
        assert_eq!(
            css_unescape("left\\\u{000c}right"),
            Some("leftright".to_string())
        );
    }

    #[test]
    fn html_lang_attribute_values_are_ascii_case_insensitive_only_in_html() {
        setup();
        register_rule("[lang|=es]", &[("color", "green")]);
        let html = SelectorContext::new("div", None, &[])
            .with_attributes(&[("lang", "ES-mx")])
            .with_html_document(true);
        let xhtml = html.clone().with_html_document(false);
        assert_eq!(matching_declarations_for_context(&html, &[]).len(), 1);
        assert!(matching_declarations_for_context(&xhtml, &[]).is_empty());
    }

    #[test]
    fn content_language_meta_supplies_the_document_language() {
        setup();
        register_rule("div:lang(fr)", &[("color", "green")]);
        let mut document = Document::new();
        let meta = document.create_element("meta");
        meta.set_attribute(&mut document, "http-equiv", "content-language");
        meta.set_attribute(&mut document, "content", "fr");
        document.append_child(document.body().id, meta.id);
        let target = document.create_element("div");
        document.append_child(document.body().id, target.id);

        assert_eq!(
            matching_declarations_for_node(&document, target.id).len(),
            1
        );
    }

    #[test]
    fn embedded_document_rules_do_not_style_the_host_document() {
        setup();
        let mut document = Document::new();
        let outer = document.create_element("p");
        document.append_child(document.body().id, outer.id);
        let root = document.create_element("html");
        let inner = document.create_element("p");
        document.append_child(root.id, inner.id);
        register_rule_for_owner(7, "p", &[("color", "red")]);
        register_rule_for_document(7, root.id, "p", &[("color", "green")]);
        assert_eq!(
            matching_declarations_for_node(&document, outer.id),
            vec![("color".to_string(), "red".to_string(), 1)]
        );
        assert_eq!(
            matching_declarations_for_node(&document, inner.id),
            vec![("color".to_string(), "green".to_string(), 1)]
        );
        assert_eq!(
            matching_declarations("p", None, &[], &[]),
            vec![("color".to_string(), "red".to_string(), 1)]
        );
    }

    #[test]
    fn embedded_document_scope_isolates_pseudos_and_keeps_user_origin() {
        setup();
        let mut document = Document::new();
        let outer = document.create_element("p");
        document.append_child(document.body().id, outer.id);
        let root = document.create_element("html");
        let inner = document.create_element("p");
        document.append_child(root.id, inner.id);
        let unstyled_root = document.create_element("html");
        let unstyled = document.create_element("p");
        document.append_child(unstyled_root.id, unstyled.id);
        register_rule_for_owner(7, "p::before", &[("content", "'outer'")]);
        register_rule_for_owner(7, "p", &[("color", "red")]);
        register_rule_for_document(8, root.id, "p::before", &[("content", "'inner'")]);
        register_rule_for_document(8, root.id, ":root", &[("color", "green")]);
        register_document_scope(8, unstyled_root.id);
        register_user_rule("p", &[("font-size", "20px")]);
        assert_eq!(
            matching_pseudo_declarations_for_node(&document, outer.id, "::before")[0].1,
            "'outer'"
        );
        assert_eq!(
            matching_pseudo_declarations_for_node(&document, inner.id, "::before")[0].1,
            "'inner'"
        );
        assert_eq!(
            matching_declarations_for_node(&document, root.id)[0].1,
            "green"
        );
        for node in [inner.id, unstyled.id] {
            assert_eq!(
                matching_declarations_for_node(&document, node),
                vec![("font-size".to_string(), "20px".to_string(), 1)]
            );
        }
        assert!(
            matching_pseudo_declarations_for_node(&document, unstyled.id, "::before").is_empty()
        );
        clear_owner(8);
        RULES.with(|rules| assert!(rules.borrow().document_roots.is_empty()));
        assert_eq!(
            matching_pseudo_declarations_for_node(&document, outer.id, "::before")[0].1,
            "'outer'"
        );
    }

    #[test]
    fn user_origin_order_is_shared_by_context_node_and_pseudo() {
        for important in [false, true] {
            clear_rules();
            let (author_selector, user_selector, author_value, user_value, expected) = if important
            {
                (
                    "#target",
                    "span",
                    "green !important",
                    "red !important",
                    "red",
                )
            } else {
                ("span", "#target", "green", "red", "green")
            };
            register_rule(author_selector, &[("color", author_value)]);
            register_user_rule(user_selector, &[("color", user_value)]);
            register_rule(
                &format!("{author_selector}::before"),
                &[("color", author_value)],
            );
            register_user_rule(
                &format!("{user_selector}::before"),
                &[("color", user_value)],
            );
            let context = SelectorContext::new("span", Some("target"), &[]);
            let mut document = Document::new();
            let target = document.create_element("span");
            target.set_attribute(&mut document, "id", "target");
            document.body().append_child(&mut document, target);
            for declarations in [
                matching_declarations_for_context(&context, &[]),
                matching_declarations_for_node(&document, target.id),
                matching_pseudo_declarations_for_node(&document, target.id, "::before"),
            ] {
                assert_eq!(declarations.last().unwrap().1, expected);
            }
        }
    }

    #[test]
    fn important_declarations_apply_after_more_specific_normal_declarations() {
        setup();
        register_rule("*", &[("color", "white ! important")]);
        register_rule("p", &[("color", "red")]);
        let element = SelectorContext::new("p", None, &[]);
        let declarations = matching_declarations_for_context(&element, &[]);

        assert_eq!(
            declarations.last().map(|(_, value, _)| value.as_str()),
            Some("white")
        );
    }

    #[test]
    fn dir_pseudo_class_follows_the_current_ancestor_chain() {
        let mut document = Document::new();
        let source = document.create_element("div");
        source.set_attribute(&mut document, "dir", "ltr");
        let target = document.create_element("span");
        document.append_child(source.id, target.id);
        document.append_child(document.body().id, source.id);
        assert_eq!(document.matches_selector(target.id, ":dir(ltr)"), Ok(true));
        assert_eq!(document.matches_selector(target.id, ":dir(rtl)"), Ok(false));

        let destination = document.create_element("div");
        destination.set_attribute(&mut document, "dir", "rtl");
        document.append_child(document.body().id, destination.id);
        document.append_child(destination.id, target.id);
        assert_eq!(document.matches_selector(target.id, ":dir(ltr)"), Ok(false));
        assert_eq!(document.matches_selector(target.id, ":dir(rtl)"), Ok(true));
    }

    #[test]
    fn has_pseudo_class_tracks_descendants_in_selector_and_cascade_matching() {
        setup();
        let mut document = Document::new();
        let parent = document.create_element("div");
        parent.set_attribute(&mut document, "id", "parent");
        document.append_child(document.body().id, parent.id);
        let button = document.create_element("button");
        register_rule("#parent:has(button)", &[("display", "none")]);

        assert_eq!(
            document.matches_selector(parent.id, ":has(button)"),
            Ok(false)
        );
        assert_ne!(
            document.computed_style_for(parent.id).display,
            w3cos_std::style::Display::None
        );

        document.append_child(parent.id, button.id);

        assert_eq!(
            document.matches_selector(parent.id, ":has(button)"),
            Ok(true)
        );
        assert_eq!(
            document.computed_style_for(parent.id).display,
            w3cos_std::style::Display::None
        );
    }

    #[test]
    fn pseudo_element_rules_use_an_isolated_originating_element_cascade() {
        setup();
        let mut document = Document::new();
        let item = document.create_element("div");
        item.set_attribute(&mut document, "id", "item");
        document.append_child(document.body().id, item.id);
        register_rule("#item", &[("left", "10px")]);
        register_rule(
            "#item::before",
            &[("left", "20px"), ("transition", "left 1s")],
        );
        register_rule("#item:after", &[("left", "30px")]);
        register_rule("#item.big::before", &[("left", "40px")]);

        assert_eq!(
            document.computed_style_for(item.id).left(),
            w3cos_std::style::Dimension::Px(10.0)
        );
        assert_eq!(
            document
                .computed_pseudo_style_for(item.id, "::before")
                .left(),
            w3cos_std::style::Dimension::Px(20.0)
        );
        assert_eq!(
            document
                .computed_pseudo_style_for(item.id, "::after")
                .left(),
            w3cos_std::style::Dimension::Px(30.0)
        );
        item.set_attribute(&mut document, "class", "big");
        assert_eq!(
            document
                .computed_pseudo_style_for(item.id, "::before")
                .left(),
            w3cos_std::style::Dimension::Px(40.0)
        );
    }

    #[test]
    fn pseudo_element_rules_are_indexed_apart_from_element_rules() {
        setup();
        let mut document = Document::new();
        let item = document.create_element("div");
        item.set_attribute(&mut document, "class", "icon icon");
        document.append_child(document.body().id, item.id);
        register_rule(".icon", &[("color", "red")]);
        register_rule(".icon::before", &[("content", "\"x\"")]);
        register_rule("div::after", &[("content", "\"y\"")]);
        register_rule("::before", &[("content", "\"z\"")]);
        for index in 0..64 {
            register_rule(&format!(".other-{index}::before"), &[("content", "\"n\"")]);
        }

        RULES.with(|rules| {
            let rules = rules.borrow();
            let element = rules.candidate_indices_for_node(&document, item.id);
            assert_eq!(
                element.len(),
                1,
                "only the .icon element rule, no pseudo rules"
            );
            assert!(rules.rules[element[0]].pseudo_element.is_none());
            let mut pseudo = rules.pseudo_candidate_indices_for_node(&document, item.id);
            pseudo.sort_unstable();
            let mut unique = pseudo.clone();
            unique.dedup();
            assert_eq!(pseudo, unique, "no duplicate candidates");
            assert_eq!(pseudo.len(), 3, ".icon::before, div::after and ::before");
            assert!(
                pseudo
                    .iter()
                    .all(|index| rules.rules[*index].pseudo_element.is_some())
            );
        });
        let before = matching_pseudo_declarations_for_node(&document, item.id, "::before");
        assert_eq!(before.len(), 2);
        let after = matching_pseudo_declarations_for_node(&document, item.id, "::after");
        assert_eq!(after.len(), 1);
        assert_eq!(
            matching_declarations_for_node(&document, item.id)
                .iter()
                .filter(|declaration| declaration.0 == "content")
                .count(),
            0
        );
    }

    #[test]
    fn clearing_page_owner_preserves_native_and_other_page_rules() {
        setup();
        register_rule(".native", &[("color", "native")]);
        register_rule_for_owner(7, ".page-a", &[("color", "page-a")]);
        register_rule_for_owner(8, ".page-b", &[("color", "page-b")]);

        clear_owner(7);

        assert_eq!(rule_count(), 2);
        assert_eq!(
            matching_declarations("div", None, &["native"], &[])[0].1,
            "native"
        );
        assert!(matching_declarations("div", None, &["page-a"], &[]).is_empty());
        assert_eq!(
            matching_declarations("div", None, &["page-b"], &[])[0].1,
            "page-b"
        );
    }

    // ---- GB-49: RuleSet candidate dedup and selector-list caching ----

    fn gb49_sorted_unique(mut v: Vec<usize>) -> Vec<usize> {
        v.sort_unstable();
        v.dedup();
        v
    }

    fn gb49_assert_unique(label: &str, v: &[usize]) {
        let mut sorted = v.to_vec();
        sorted.sort_unstable();
        let mut unique = sorted.clone();
        unique.dedup();
        assert_eq!(sorted, unique, "{label}: duplicate candidates in {v:?}");
    }

    /// Reference: every rule index whose bucket key the element carries,
    /// computed by scanning the registered rules directly.
    fn gb49_node_candidates(document: &Document, node: NodeId) -> Vec<usize> {
        RULES.with(|rules| rules.borrow().candidate_indices_for_node(document, node))
    }

    fn gb49_push_class(document: &mut Document, node: NodeId, class: &str) {
        let atom = crate::atom::Atom::intern(class);
        document.get_node_mut(node).class_list.push(atom);
    }

    fn gb49_push_attr(document: &mut Document, node: NodeId, name: &str, value: &str) {
        document.get_node_mut(node).attributes.push((
            crate::atom::Atom::intern(name),
            crate::node::AttrValue::new(value),
        ));
    }

    #[test]
    fn gb49_candidates_dedup_repeated_class_tokens_and_attribute_keys() {
        setup();
        register_rule("*", &[("color", "black")]);
        register_rule("div", &[("color", "black")]);
        register_rule("#main", &[("color", "black")]);
        register_rule(".dup", &[("color", "red")]);
        register_rule(".dup.extra", &[("color", "red")]);
        register_rule(".other", &[("color", "red")]);
        register_rule("[data-k]", &[("color", "blue")]);
        register_rule("[data-k=v]", &[("color", "blue")]);
        register_rule("[data-z]", &[("color", "blue")]);
        register_rule("span", &[("color", "blue")]);

        let mut document = Document::new();
        let item = document.create_element("div");
        item.set_attribute(&mut document, "id", "main");
        item.set_attribute(&mut document, "class", "dup other");
        item.set_attribute(&mut document, "data-k", "v");
        // Repeated class token and attribute names that share an index key.
        gb49_push_class(&mut document, item.id, "dup");
        gb49_push_class(&mut document, item.id, "other");
        gb49_push_attr(&mut document, item.id, "DATA-K", "v");
        gb49_push_attr(&mut document, item.id, "svg:data-k", "v");
        document.append_child(document.body().id, item.id);

        let candidates = gb49_node_candidates(&document, item.id);
        gb49_assert_unique("mixed buckets", &candidates);
        // *, div, #main, .dup, .other, [data-k], [data-k=v]; `.dup.extra` may be
        // bucketed under `extra`, which the node does not carry.
        assert!((7..=8).contains(&candidates.len()), "{candidates:?}");

        let decls = matching_declarations_for_node(&document, item.id);
        let colors = decls.iter().filter(|(p, _, _)| p == "color").count();
        assert_eq!(colors, 7, "each matched rule contributes once: {decls:?}");

        // Context path with duplicated class and attribute keys.
        let mut context = SelectorContext::new("div", Some("main"), &["dup", "other", "dup"]);
        context.attributes = vec![
            ("data-k".to_string(), "v".to_string()),
            ("DATA-K".to_string(), "v".to_string()),
        ];
        let context_candidates =
            RULES.with(|rules| rules.borrow().candidate_indices_for_context(&context));
        gb49_assert_unique("context", &context_candidates);
        assert!(
            (7..=8).contains(&context_candidates.len()),
            "{context_candidates:?}"
        );
        assert_eq!(
            gb49_sorted_unique(context_candidates),
            gb49_sorted_unique(candidates.clone())
        );
    }

    #[test]
    fn gb49_candidates_empty_single_and_large_lists() {
        setup();
        let mut document = Document::new();
        let bare = document.create_element("p");
        document.append_child(document.body().id, bare.id);
        assert!(gb49_node_candidates(&document, bare.id).is_empty());

        register_rule(".only", &[("color", "red")]);
        let single = document.create_element("p");
        single.set_attribute(&mut document, "class", "only");
        document.append_child(document.body().id, single.id);
        assert_eq!(gb49_node_candidates(&document, single.id).len(), 1);

        // More distinct buckets than the inline seen-bucket storage, each
        // repeated, plus universal rules.
        register_rule("*", &[("margin", "0")]);
        let many = document.create_element("p");
        document.append_child(document.body().id, many.id);
        for index in 0..40 {
            let class = format!("c{index}");
            register_rule(&format!(".{class}"), &[("color", "red")]);
            register_rule(&format!(".{class}.x"), &[("color", "blue")]);
            gb49_push_class(&mut document, many.id, &class);
            gb49_push_class(&mut document, many.id, &class);
        }
        let candidates = gb49_node_candidates(&document, many.id);
        gb49_assert_unique("large", &candidates);
        // 1 universal + 40 `.cN` + up to 40 `.cN.x` (bucketed under `x` on main).
        assert!((41..=81).contains(&candidates.len()), "{candidates:?}");
        assert!(candidates.len() >= 41);
        let sorted = gb49_sorted_unique(candidates);
        assert!(sorted.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn gb49_selector_list_cache_matches_uncached_semantics() {
        setup();
        selector_parse_cache::clear_for_test();
        let mut document = Document::new();
        let parent = document.create_element("ul");
        let a = document.create_element("li");
        a.set_attribute(&mut document, "class", "a");
        let b = document.create_element("li");
        b.set_attribute(&mut document, "class", "b");
        b.set_attribute(&mut document, "data-x", ",");
        let c = document.create_element("li");
        c.set_attribute(&mut document, "class", "c");
        document.append_child(document.body().id, parent.id);
        document.append_child(parent.id, a.id);
        document.append_child(parent.id, b.id);
        document.append_child(parent.id, c.id);

        let lists = [
            ".a, .b",
            ".a,.c",
            " .b , [data-x=\",\"] ",
            "li:not(.a, .c)",
            ":not(.a, .b)",
            "ul:has(> .b, > .zz)",
            "ul:has(.c, .zz)",
            "li:nth-child(n of .a, .b)",
            "[data-x=\",\"], .a",
            ":not(:not(.a, .b), .c)",
        ];
        for selector in lists {
            for node in [parent.id, a.id, b.id, c.id] {
                let expected = {
                    // Reference evaluation through the uncached split.
                    let trimmed = trim_css_whitespace(selector);
                    if trimmed.is_empty() || trimmed.starts_with(',') || trimmed.ends_with(',') {
                        Err(())
                    } else {
                        split_selector_group(trimmed)
                            .into_iter()
                            .map(|single| parse_selector_chain_cached(&single))
                            .collect::<Option<Vec<_>>>()
                            .ok_or(())
                            .map(|parsed| {
                                parsed.into_iter().any(|parsed| {
                                    matches_chain_node(
                                        &document,
                                        node,
                                        &parsed.chain,
                                        &parsed.combinators,
                                        parsed.chain.len() - 1,
                                        None,
                                        None,
                                    )
                                })
                            })
                    }
                };
                assert_eq!(
                    selector_matches_node(selector, &document, node),
                    expected,
                    "{selector} on {node:?}"
                );
                assert_eq!(
                    selector_matches_node(selector, &document, node),
                    expected,
                    "cached {selector} on {node:?}"
                );
                let context = selector_context_for_node(&document, node);
                let _ = selector_matches_context(selector, &context, &[]);
                let _ = selector_matches_node_relative_to_scope(
                    selector, &document, node, parent.id, None,
                );
            }
        }

        for invalid in [", .a", ".a,", "", ".a,, .b", "[data-x=", ":not(.a, [)"] {
            assert_eq!(
                selector_matches_node(invalid, &document, a.id),
                Err(()),
                "{invalid}"
            );
            assert_eq!(
                selector_matches_node(invalid, &document, a.id),
                Err(()),
                "cached {invalid}"
            );
        }
    }

    #[test]
    fn gb49_selector_list_and_split_caches_are_reused_and_bounded() {
        setup();
        selector_parse_cache::clear_for_test();
        let mut document = Document::new();
        let item = document.create_element("div");
        item.set_attribute(&mut document, "class", "a");
        document.append_child(document.body().id, item.id);

        for _ in 0..5 {
            assert_eq!(
                selector_matches_node(".a, .b", &document, item.id),
                Ok(true)
            );
            assert_eq!(
                selector_matches_node(".zz, [x=", &document, item.id),
                Err(())
            );
        }
        assert_eq!(selector_parse_cache::list_parse_count_for_test(), 2);

        let parts = split_selector_group_cached(":scope > .a, .b");
        assert_eq!(&*parts, &*split_selector_group_cached(":scope > .a, .b"));
        assert_eq!(parts.len(), 2);
        assert_eq!(selector_parse_cache::split_count_for_test(), 1);

        for index in 0..(selector_parse_cache::SELECTOR_PARSE_CACHE_CAPACITY + 20) {
            let selector = format!(".g{index}, .h{index}");
            let _ = selector_matches_node(&selector, &document, item.id);
            let _ = split_selector_group_cached(&selector);
        }
        let (lists, splits) = selector_parse_cache::list_cache_len_for_test();
        assert!(lists <= selector_parse_cache::SELECTOR_PARSE_CACHE_CAPACITY);
        assert!(splits <= selector_parse_cache::SELECTOR_PARSE_CACHE_CAPACITY);
    }

    #[test]
    fn gb49_pseudo_class_selector_lists_match_through_cache() {
        setup();
        selector_parse_cache::clear_for_test();
        register_rule(".a:not(.b, .c)", &[("color", "red")]);
        register_rule("li:is(.b, .c)", &[("color", "green")]);
        register_rule("li:where(.c, .zz)", &[("color", "blue")]);
        register_rule("ul:has(> .b, > .c)", &[("color", "black")]);
        register_rule("ul:has(.c)", &[("color", "white")]);
        register_rule("li:not([data-x=\",\"], .c)", &[("margin", "1px")]);

        let mut document = Document::new();
        let parent = document.create_element("ul");
        let a = document.create_element("li");
        a.set_attribute(&mut document, "class", "a");
        let b = document.create_element("li");
        b.set_attribute(&mut document, "class", "b");
        let c = document.create_element("li");
        c.set_attribute(&mut document, "class", "c");
        c.set_attribute(&mut document, "data-x", ",");
        document.append_child(document.body().id, parent.id);
        document.append_child(parent.id, a.id);
        document.append_child(parent.id, b.id);
        document.append_child(parent.id, c.id);

        let color = |node: NodeId| {
            matching_declarations_for_node(&document, node)
                .into_iter()
                .filter(|(p, _, _)| p == "color")
                .map(|(_, v, _)| v)
                .collect::<Vec<_>>()
        };
        for _ in 0..3 {
            assert_eq!(color(a.id), vec!["red"]);
            assert_eq!(color(b.id), vec!["green"]);
            let mut c_colors = color(c.id);
            c_colors.sort();
            assert_eq!(c_colors, vec!["blue", "green"]);
            assert_eq!(color(parent.id), vec!["black", "white"]);
            let margin = |node: NodeId| {
                matching_declarations_for_node(&document, node)
                    .iter()
                    .any(|(p, _, _)| p == "margin")
            };
            assert!(margin(a.id) && margin(b.id) && !margin(c.id));
        }
        // Repeated evaluations reuse the cached lists.
        let before = selector_parse_cache::list_parse_count_for_test();
        let _ = color(a.id);
        assert_eq!(selector_parse_cache::list_parse_count_for_test(), before);
    }

    /// GB-49 microbench: Code-OSS-like RuleSet candidate collection plus
    /// pseudo-class selector-list matching. Run with
    /// `cargo test -p w3cos-dom --lib gb49_microbench -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn gb49_microbench_candidates_and_pseudo_lists() {
        use std::time::Instant;
        setup();
        // Stylesheet: universal, tag, id, class and attribute buckets.
        for index in 0..40 {
            register_rule("*", &[("box-sizing", "border-box")]);
            register_rule(&format!("div.u{index}"), &[("color", "red")]);
        }
        for index in 0..300 {
            register_rule(&format!(".monaco-c{index}"), &[("color", "red")]);
            register_rule(&format!(".monaco-c{index}.focused"), &[("color", "blue")]);
            register_rule(&format!("[data-k{index}]"), &[("color", "green")]);
            register_rule(&format!("span.t{index}"), &[("color", "green")]);
        }
        for index in 0..60 {
            register_rule(&format!("#id{index}"), &[("color", "black")]);
        }
        // Pseudo-class selector lists.
        register_rule(
            ".row:not(.disabled, .hidden, [aria-hidden=true])",
            &[("opacity", "1")],
        );
        register_rule(".row:not(.x)", &[("opacity", "1")]);
        register_rule(
            ".pane:has(> .monaco-c1, > .monaco-c2, .monaco-c3)",
            &[("display", "flex")],
        );
        register_rule(
            ".row:nth-child(2n+1 of .odd, .monaco-c4)",
            &[("opacity", "1")],
        );

        let mut document = Document::new();
        let pane = document.create_element("div");
        pane.set_attribute(&mut document, "class", "pane");
        document.append_child(document.body().id, pane.id);
        let mut nodes = Vec::new();
        for index in 0..400 {
            let row = document.create_element(if index % 3 == 0 { "span" } else { "div" });
            let class = format!(
                "row monaco-c{} monaco-c{} t{}{}",
                index % 300,
                (index * 7) % 300,
                index % 300,
                if index % 5 == 0 { " focused" } else { "" }
            );
            row.set_attribute(&mut document, "class", &class);
            if index % 4 == 0 {
                row.set_attribute(&mut document, "id", &format!("id{}", index % 60));
            }
            row.set_attribute(&mut document, &format!("data-k{}", index % 300), "v");
            document.append_child(pane.id, row.id);
            nodes.push(row.id);
        }
        let child = document.create_element("div");
        child.set_attribute(&mut document, "class", "monaco-c2");
        document.append_child(pane.id, child.id);

        let candidate_pass = || {
            let mut total = 0usize;
            RULES.with(|rules| {
                let rules = rules.borrow();
                for &node in &nodes {
                    total += rules.candidate_indices_for_node(&document, node).len();
                    rules.for_each_candidate_bucket(&document, node, |bucket| {
                        total += bucket.len();
                    });
                }
            });
            total
        };
        let cascade_pass = || {
            let mut total = 0usize;
            for &node in &nodes {
                total += matching_declarations_for_node(&document, node).len();
                total += matching_rule_indices_for_node(&document, node).len();
            }
            total += matching_declarations_for_node(&document, pane.id).len();
            total
        };
        let selector_pass = || {
            let mut total = 0usize;
            for &node in &nodes {
                for selector in [
                    ".row:not(.disabled, .hidden)",
                    ".monaco-c1, .monaco-c2, .row",
                    ".row:not(.x, .y)",
                ] {
                    total += document.matches_selector(node, selector).unwrap_or(false) as usize;
                }
            }
            total
        };

        let median = |mut v: Vec<f64>| {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v[v.len() / 2]
        };
        let bench = |name: &str, iterations: usize, f: &dyn Fn() -> usize| {
            let mut samples = Vec::new();
            let mut checksum = 0;
            for _ in 0..5 {
                checksum = f();
                let start = Instant::now();
                for _ in 0..iterations {
                    checksum = checksum.wrapping_add(f());
                }
                samples.push(start.elapsed().as_secs_f64() * 1e3 / iterations as f64);
            }
            println!(
                "GB49BENCH {name} median_ms_per_pass={:.4} samples={:?} checksum={checksum}",
                median(samples.clone()),
                samples
                    .iter()
                    .map(|s| (s * 1e4).round() / 1e4)
                    .collect::<Vec<_>>()
            );
        };
        bench("candidates", 200, &candidate_pass);
        bench("cascade", 50, &cascade_pass);
        bench("selector_lists", 50, &selector_pass);
    }
}

/// A rule's compound chain whose compounds are interned per thread.
///
/// Indexing and iteration hand out `&CompoundSelector`, so matching code is
/// unchanged. Interned compounds are held weakly in the pool, so removing
/// rules releases compounds that no rule references any more.
#[derive(Debug, Clone, Default)]
struct SelectorChain(Box<[Rc<CompoundSelector>]>);

thread_local! {
    /// Hash of a compound to the interned copies with that hash. Keys hold no
    /// compound data of their own, and dead entries are pruned as they are met.
    static COMPOUND_POOL: RefCell<std::collections::HashMap<u64, Vec<std::rc::Weak<CompoundSelector>>>> =
        RefCell::new(std::collections::HashMap::new());
}

impl SelectorChain {
    fn intern(chain: Vec<CompoundSelector>) -> Self {
        use std::hash::BuildHasher;
        Self(
            chain
                .into_iter()
                .map(|compound| {
                    COMPOUND_POOL.with(|pool| {
                        let mut pool = pool.borrow_mut();
                        let hash = pool.hasher().hash_one(&compound);
                        let bucket = pool.entry(hash).or_default();
                        let mut found = None;
                        bucket.retain(|weak| match weak.upgrade() {
                            Some(shared) => {
                                if found.is_none() && *shared == compound {
                                    found = Some(shared);
                                }
                                true
                            }
                            None => false,
                        });
                        if let Some(shared) = found {
                            return shared;
                        }
                        let shared = Rc::new(compound);
                        bucket.push(Rc::downgrade(&shared));
                        shared
                    })
                })
                .collect(),
        )
    }

    #[cfg(test)]
    fn as_slice(&self) -> Vec<CompoundSelector> {
        self.0.iter().map(|compound| (**compound).clone()).collect()
    }
}

impl SelectorChain {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn last(&self) -> Option<&CompoundSelector> {
        self.0.last().map(|compound| &**compound)
    }

    fn get(&self, index: usize) -> Option<&CompoundSelector> {
        self.0.get(index).map(|compound| &**compound)
    }

    fn iter(&self) -> impl Iterator<Item = &CompoundSelector> {
        self.0.iter().map(|compound| &**compound)
    }
}

/// Borrowed selector chain: either a freshly parsed chain or an interned
/// rule chain. Lets the matchers take both without copying.
#[derive(Clone, Copy)]
enum ChainRef<'a> {
    Plain(&'a [CompoundSelector]),
    Interned(&'a SelectorChain),
}

impl<'a> From<&'a [CompoundSelector]> for ChainRef<'a> {
    fn from(chain: &'a [CompoundSelector]) -> Self {
        Self::Plain(chain)
    }
}

impl<'a> From<&'a Vec<CompoundSelector>> for ChainRef<'a> {
    fn from(chain: &'a Vec<CompoundSelector>) -> Self {
        Self::Plain(chain)
    }
}

impl<'a> From<&'a SelectorChain> for ChainRef<'a> {
    fn from(chain: &'a SelectorChain) -> Self {
        Self::Interned(chain)
    }
}

impl<'a> ChainRef<'a> {
    fn len(self) -> usize {
        match self {
            Self::Plain(chain) => chain.len(),
            Self::Interned(chain) => chain.len(),
        }
    }

    fn get(self, index: usize) -> Option<&'a CompoundSelector> {
        match self {
            Self::Plain(chain) => chain.get(index),
            Self::Interned(chain) => chain.get(index),
        }
    }

    fn last(self) -> Option<&'a CompoundSelector> {
        match self {
            Self::Plain(chain) => chain.last(),
            Self::Interned(chain) => chain.last(),
        }
    }
}

impl std::ops::Index<usize> for ChainRef<'_> {
    type Output = CompoundSelector;

    fn index(&self, index: usize) -> &CompoundSelector {
        self.get(index).expect("selector chain index out of bounds")
    }
}

impl std::ops::Index<usize> for SelectorChain {
    type Output = CompoundSelector;

    fn index(&self, index: usize) -> &CompoundSelector {
        &self.0[index]
    }
}
