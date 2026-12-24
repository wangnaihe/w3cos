//! Scope of the restyle a DOM mutation needs when `:has()` rules exist.
//!
//! Without this, every mutation under a relational rule restyles the whole
//! document and the retained layout cannot splice. Each `:has()` argument's
//! features come from [`stylesheet::has_index`]; a mutation that touches none
//! of them leaves every `:has()` result unchanged, and one that touches some
//! only restyles the subtrees of the ancestors that can be anchors (the
//! reduced form of Blink's `StyleEngine::InvalidateAncestorsOrSiblingsAffectedByHas`).

use std::collections::HashSet;

use super::Document;
use crate::atom::Atom;
use crate::node::{DomNode, NodeId, NodeType, sib};
use crate::stylesheet::{self, HasDependency};

pub(super) enum RelationalChange<'a> {
    /// Class tokens added or removed on the node.
    Classes(&'a [Atom]),
    /// One attribute of the node changed (lowercase or not).
    Attribute(&'a str),
    /// Subtrees inserted under or removed from the node.
    ChildList(&'a [NodeId]),
    /// Character data of the node or of a text child changed.
    Text,
}

pub(super) enum RelationalScope {
    /// No `:has()` result can change.
    Clean,
    /// Restyle these subtrees as well as the mutation's own scope.
    Roots(Vec<NodeId>),
    /// Restyle the whole document.
    Document,
}

/// Selector features present on a set of elements (all lowercase).
#[derive(Default)]
struct Features {
    any_element: bool,
    classes: HashSet<String>,
    ids: HashSet<String>,
    tags: HashSet<String>,
    attributes: HashSet<String>,
}

impl Features {
    fn add(&mut self, node: &DomNode) {
        if node.node_type != NodeType::Element {
            return;
        }
        self.any_element = true;
        let tag = node.tag.as_static();
        let local = tag.rsplit_once(':').map_or(tag, |(_, local)| local);
        self.tags.insert(local.to_ascii_lowercase());
        for class in node.class_list.iter() {
            self.classes.insert(class.as_static().to_ascii_lowercase());
        }
        for (name, value) in node.attributes.iter() {
            let name = name.as_static().to_ascii_lowercase();
            if name == "id" {
                self.ids.insert(value.as_str().to_ascii_lowercase());
            }
            self.attributes.insert(name);
        }
    }

    fn touches(&self, dependency: &HasDependency) -> bool {
        (self.any_element && dependency.any_element)
            || self
                .classes
                .iter()
                .any(|class| dependency.classes.contains(class.as_str()))
            || self
                .ids
                .iter()
                .any(|id| dependency.ids.contains(id.as_str()))
            || self
                .tags
                .iter()
                .any(|tag| dependency.tags.contains(tag.as_str()))
            || self
                .attributes
                .iter()
                .any(|name| dependency.attributes.contains(name.as_str()))
    }
}

fn anchor_matches(dependency: &HasDependency, node: &DomNode) -> bool {
    if node.node_type != NodeType::Element {
        return false;
    }
    if let Some(tag) = dependency.anchor_tag.as_deref() {
        let actual = node.tag.as_static();
        let local = actual.rsplit_once(':').map_or(actual, |(_, local)| local);
        if !local.eq_ignore_ascii_case(tag) {
            return false;
        }
    }
    if let Some(id) = dependency.anchor_id.as_deref()
        && !node.attributes.iter().any(|(name, value)| {
            name.as_static() == "id" && value.as_str().eq_ignore_ascii_case(id)
        })
    {
        return false;
    }
    dependency.anchor_classes.iter().all(|wanted| {
        node.class_list
            .iter()
            .any(|class| class.as_static().eq_ignore_ascii_case(wanted))
    })
}

impl Document {
    pub(super) fn live_node(&self, id: NodeId) -> Option<&DomNode> {
        self.nodes.get(id.0 as usize).and_then(Option::as_ref)
    }

    fn collect_subtree_features(&self, root: NodeId, features: &mut Features) {
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            let Some(node) = self.live_node(id) else {
                continue;
            };
            features.add(node);
            let mut child = node.first_child;
            while let Some(cid) = child {
                pending.push(cid);
                child = self.live_node(cid).and_then(|node| sib(node.next_sibling));
            }
        }
    }

    /// The node and its children: what child-index, emptiness, and sibling
    /// relations inside a `:has()` argument observe after a child-list edit.
    fn collect_child_features(&self, parent: NodeId, features: &mut Features) {
        let Some(node) = self.live_node(parent) else {
            return;
        };
        features.add(node);
        let mut child = node.first_child;
        while let Some(cid) = child {
            let Some(child_node) = self.live_node(cid) else {
                break;
            };
            features.add(child_node);
            child = sib(child_node.next_sibling);
        }
    }

    pub(super) fn relational_scope(
        &self,
        at: NodeId,
        change: RelationalChange<'_>,
    ) -> RelationalScope {
        let index = stylesheet::has_index();
        if index.opaque {
            return RelationalScope::Document;
        }
        let Some(at_node) = self.live_node(at) else {
            return RelationalScope::Document;
        };
        // Text edits are seen through the element that holds them.
        let start = match change {
            RelationalChange::Text if at_node.node_type != NodeType::Element => {
                match at_node.parent {
                    Some(parent) => parent,
                    None => return RelationalScope::Clean,
                }
            }
            _ => at,
        };
        if self
            .live_node(start)
            .is_none_or(|node| node.node_type == NodeType::Document)
        {
            return RelationalScope::Document;
        }
        let mut changed = None::<Features>;
        let mut neighbourhood = None::<Features>;
        let mut roots = Vec::new();
        for dependency in &index.dependencies {
            let positional = dependency.structural || dependency.sibling;
            let touched = match change {
                RelationalChange::Classes(tokens) => {
                    dependency.attributes.contains("class")
                        || tokens.iter().any(|token| {
                            dependency
                                .classes
                                .contains(token.as_static().to_ascii_lowercase().as_str())
                        })
                }
                RelationalChange::Attribute(name) => {
                    let name = name.to_ascii_lowercase();
                    dependency.attributes.contains(name.as_str())
                        || (name == "id" && !dependency.ids.is_empty())
                        || (name == "class" && !dependency.classes.is_empty())
                }
                RelationalChange::ChildList(subtrees) => {
                    let changed = changed.get_or_insert_with(|| {
                        let mut features = Features::default();
                        for &root in subtrees {
                            self.collect_subtree_features(root, &mut features);
                        }
                        features
                    });
                    changed.touches(dependency)
                        || (positional
                            && neighbourhood
                                .get_or_insert_with(|| {
                                    let mut features = Features::default();
                                    self.collect_child_features(start, &mut features);
                                    features
                                })
                                .touches(dependency))
                }
                RelationalChange::Text => {
                    dependency.structural
                        && neighbourhood
                            .get_or_insert_with(|| {
                                let mut features = Features::default();
                                if let Some(node) = self.live_node(start) {
                                    features.add(node);
                                }
                                features
                            })
                            .touches(dependency)
                }
            };
            if !touched {
                continue;
            }
            if positional
                && matches!(
                    change,
                    RelationalChange::ChildList(_) | RelationalChange::Text
                )
            {
                roots.push(start);
            }
            // The highest ancestor that can be an anchor: its subtree holds
            // every lower anchor and everything they can restyle.
            let mut highest = None;
            let mut current = Some(start);
            while let Some(id) = current {
                let Some(node) = self.live_node(id) else {
                    break;
                };
                if node.node_type == NodeType::Document {
                    break;
                }
                if anchor_matches(dependency, node) {
                    highest = Some(id);
                }
                current = node.parent;
            }
            let Some(anchor) = highest else {
                continue;
            };
            let root = if dependency.outer_sibling {
                match self.live_node(anchor).and_then(|node| node.parent) {
                    Some(parent) => parent,
                    None => continue,
                }
            } else {
                anchor
            };
            if self
                .live_node(root)
                .is_none_or(|node| node.node_type == NodeType::Document)
            {
                return RelationalScope::Document;
            }
            roots.push(root);
        }
        roots.sort_unstable_by_key(|id| id.0);
        roots.dedup();
        if roots.is_empty() {
            RelationalScope::Clean
        } else {
            RelationalScope::Roots(roots)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stylesheet::{clear_rules, register_rule};

    fn red() -> w3cos_std::Color {
        w3cos_std::Color::rgb(255, 0, 0)
    }

    fn tree(
        document: &mut Document,
    ) -> (
        crate::Element,
        crate::Element,
        crate::Element,
        crate::Element,
    ) {
        let host = document.create_element("div");
        host.class_list_add(document, "host");
        let mid = document.create_element("div");
        let child = document.create_element("span");
        let other = document.create_element("div");
        host.append_child(document, mid);
        mid.append_child(document, child);
        let body = document.body();
        body.append_child(document, host);
        body.append_child(document, other);
        (host, mid, child, other)
    }

    #[test]
    fn unrelated_class_change_keeps_anchor_styles_and_never_falls_back() {
        clear_rules();
        register_rule(".host:has(.flag)", &[("color", "red")]);
        let mut document = Document::new();
        let (host, _mid, child, other) = tree(&mut document);
        document.computed_style_for(host.id);
        document.computed_style_for(other.id);
        let before = document.relational_fallback_count();

        child.class_list_add(&mut document, "noise");
        assert!(document.computed_style_cache_is_current(host.id));
        assert!(document.computed_style_cache_is_current(other.id));

        child.class_list_add(&mut document, "flag");
        assert!(!document.computed_style_cache_is_current(host.id));
        assert!(document.computed_style_cache_is_current(other.id));
        assert_eq!(document.computed_style_for(host.id).color, red());

        child.class_list_remove(&mut document, "flag");
        assert_ne!(document.computed_style_for(host.id).color, red());
        assert_eq!(document.relational_fallback_count(), before);
        clear_rules();
    }

    #[test]
    fn inserted_and_removed_subtrees_restyle_matching_anchors() {
        clear_rules();
        register_rule(".host:has(.flag)", &[("color", "red")]);
        let mut document = Document::new();
        let (host, mid, child, other) = tree(&mut document);
        document.computed_style_for(host.id);
        document.computed_style_for(other.id);

        let plain = document.create_element("p");
        mid.append_child(&mut document, plain);
        assert!(document.computed_style_cache_is_current(host.id));

        let wrapper = document.create_element("div");
        let flag = document.create_element("i");
        flag.class_list_add(&mut document, "flag");
        wrapper.append_child(&mut document, flag);
        child.append_child(&mut document, wrapper);
        assert!(document.computed_style_cache_is_current(other.id));
        assert_eq!(document.computed_style_for(host.id).color, red());

        child.remove_child(&mut document, &wrapper);
        assert_ne!(document.computed_style_for(host.id).color, red());
        clear_rules();
    }

    #[test]
    fn attribute_and_structural_arguments() {
        clear_rules();
        register_rule(".host:has([data-on])", &[("color", "red")]);
        register_rule(".host:has(.last:last-child)", &[("width", "10px")]);
        let mut document = Document::new();
        let (host, mid, child, other) = tree(&mut document);
        child.class_list_add(&mut document, "last");
        assert!(matches!(
            document.computed_style_for(host.id).width,
            w3cos_std::style::Dimension::Px(_)
        ));
        document.computed_style_for(other.id);

        child.set_attribute(&mut document, "title", "x");
        assert!(document.computed_style_cache_is_current(host.id));
        child.set_attribute(&mut document, "data-on", "1");
        assert_eq!(document.computed_style_for(host.id).color, red());

        let tail = document.create_element("b");
        mid.append_child(&mut document, tail);
        assert!(!matches!(
            document.computed_style_for(host.id).width,
            w3cos_std::style::Dimension::Px(_)
        ));
        assert!(document.computed_style_cache_is_current(other.id));
        clear_rules();
    }

    #[test]
    fn anchor_with_outer_sibling_combinator_restyles_following_siblings() {
        clear_rules();
        register_rule(".host:has(.flag) + div", &[("color", "red")]);
        let mut document = Document::new();
        let (_host, _mid, child, other) = tree(&mut document);
        assert_ne!(document.computed_style_for(other.id).color, red());
        child.class_list_add(&mut document, "flag");
        assert_eq!(document.computed_style_for(other.id).color, red());
        clear_rules();
    }

    #[test]
    fn empty_argument_follows_text_edits() {
        clear_rules();
        register_rule(".host:has(.box:empty)", &[("color", "red")]);
        let mut document = Document::new();
        let (host, _mid, child, _other) = tree(&mut document);
        let text = document.create_text_node("");
        child.append_child(&mut document, text);
        child.class_list_add(&mut document, "box");
        assert_eq!(document.computed_style_for(host.id).color, red());
        text.set_text_content(&mut document, "text");
        assert_ne!(document.computed_style_for(host.id).color, red());
        clear_rules();
    }

    #[test]
    fn opaque_argument_falls_back_to_document_scope() {
        clear_rules();
        register_rule(".host:has(.a:placeholder-shown)", &[("color", "red")]);
        let mut document = Document::new();
        let (host, _mid, child, other) = tree(&mut document);
        document.computed_style_for(host.id);
        document.computed_style_for(other.id);
        let before = document.relational_fallback_count();
        child.class_list_add(&mut document, "noise");
        assert_ne!(document.relational_fallback_count(), before);
        assert!(!document.computed_style_cache_is_current(other.id));
        clear_rules();
    }
}
