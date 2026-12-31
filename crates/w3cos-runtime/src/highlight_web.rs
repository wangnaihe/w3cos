//! CSS Custom Highlight API data model and compositor range painting.
//!
//! Registered ranges from `CSS.highlights` paint as overlay decorations using
//! `::highlight()` / `::target-text` styles. A range without layout geometry
//! keeps an explicit warning and does not invent decorations.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::jsdom::realm_function;
use crate::layout::LayoutRect;
use crate::paint_artifact::PaintNode;
use w3cos_core::Value;
use w3cos_std::Color;
use w3cos_std::component::ComponentKind;
use w3cos_std::style::{Display, Position, Style};

pub(crate) const LAYER_PROPERTY: &str = "--w3cos-internal-highlight-layer";
const TARGET_TEXT: &str = "target-text";
const TARGET_TEXT_UA_FILL: Color = Color::rgb(255, 213, 0);

thread_local! {
    static HIGHLIGHT_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static HIGHLIGHT_REGISTRY_CLASS: RefCell<Option<Value>> = const { RefCell::new(None) };
    static HIGHLIGHT_REGISTRY: RefCell<Option<Value>> = const { RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static LAST_WARNING: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn arg(args: &[Value], index: usize) -> Value {
    args.get(index).cloned().unwrap_or(Value::Undefined)
}

fn type_error(message: &str) -> ! {
    w3cos_core::throw_value(w3cos_core::error_instance(
        "TypeError",
        vec![Value::string(message)],
    ))
}

fn invalidate_paint() {
    crate::incremental_layout::invalidate();
}

fn warn_unpaintable() {
    const MESSAGE: &str = "CSS.highlights range could not be painted; no decoration was invented";
    #[cfg(test)]
    LAST_WARNING.with(|slot| {
        *slot.borrow_mut() = Some(MESSAGE.to_string());
    });
    eprintln!("[w3cos] warning: {MESSAGE}");
}

struct Overlay {
    priority: i32,
    color: Color,
    rect: LayoutRect,
}

fn nearest_element(mut node: u32) -> Option<u32> {
    loop {
        if crate::dom::node_type(node) == 1 {
            return Some(node);
        }
        node = crate::dom::parent_node(node)?;
    }
}

fn overlay_fill(name: &str, originating: u32) -> Option<Color> {
    let pseudo = if name == TARGET_TEXT {
        "::target-text".to_string()
    } else {
        format!("::highlight({name})")
    };
    let style = crate::dom::with_document(|document| {
        document.computed_pseudo_style_for(w3cos_dom::NodeId::from_u32(originating), &pseudo)
    });
    if style.background.a > 0 {
        return Some(style.background);
    }
    (name == TARGET_TEXT).then_some(TARGET_TEXT_UA_FILL)
}

fn slice_node_rect(node: u32, start: u32, end: u32) -> Option<LayoutRect> {
    let full = crate::dom::bounding_rect(node);
    if full.is_empty() {
        return None;
    }
    let rect = LayoutRect {
        x: full.x,
        y: full.y,
        width: full.width,
        height: full.height,
    };
    if crate::dom::node_type(node) != 3 {
        return Some(rect);
    }
    let text = crate::dom::get_text_content(node)?;
    let total = text.chars().count() as u32;
    if total == 0 {
        return None;
    }
    let start = start.min(total);
    let end = end.min(total);
    if start >= end {
        return None;
    }
    if start == 0 && end == total {
        return Some(rect);
    }
    let width = rect.width * ((end - start) as f32 / total as f32);
    if width <= 0.0 {
        return None;
    }
    Some(LayoutRect {
        x: rect.x + rect.width * (start as f32 / total as f32),
        y: rect.y,
        width,
        height: rect.height,
    })
}

fn range_overlay_rects(range: &Value) -> Option<Vec<LayoutRect>> {
    let start_container = range.get_property("__sc").to_u32();
    let start_offset = range.get_property("__so").to_u32();
    let end_container = range.get_property("__ec").to_u32();
    let end_offset = range.get_property("__eo").to_u32();
    if start_container == 0 || end_container == 0 {
        return None;
    }
    if start_container == end_container && start_offset == end_offset {
        return None;
    }
    if start_container == end_container {
        return slice_node_rect(start_container, start_offset, end_offset).map(|rect| vec![rect]);
    }
    let mut rects = Vec::new();
    if let Some(rect) = slice_node_rect(start_container, start_offset, u32::MAX) {
        rects.push(rect);
    }
    if let Some(rect) = slice_node_rect(end_container, 0, end_offset) {
        rects.push(rect);
    }
    (!rects.is_empty()).then_some(rects)
}

fn collect_overlays() -> Vec<Overlay> {
    let registry = HIGHLIGHT_REGISTRY.with(|slot| slot.borrow().clone());
    let Some(registry) = registry else {
        return Vec::new();
    };
    let mut overlays = Vec::new();
    for entry in registry.call_method("entries", vec![]).iter() {
        let name = entry.get_property("0").to_js_string();
        let highlight = entry.get_property("1");
        let priority = highlight.get_property("priority").to_number() as i32;
        for range in highlight
            .call_method("__w3cos_ranges_snapshot", vec![])
            .iter()
        {
            let Some(rects) = range_overlay_rects(&range) else {
                warn_unpaintable();
                continue;
            };
            let Some(originating) = nearest_element(range.get_property("__sc").to_u32()) else {
                warn_unpaintable();
                continue;
            };
            let Some(color) = overlay_fill(&name, originating) else {
                continue;
            };
            overlays.extend(rects.into_iter().map(|rect| Overlay {
                priority,
                color,
                rect,
            }));
        }
    }
    overlays.sort_by_key(|overlay| overlay.priority);
    overlays
}

fn overlay_style(color: Color) -> Style {
    let mut style = Style::default();
    style.display = Display::Block;
    style.position = Position::Relative;
    style.background = color;
    style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([
        (LAYER_PROPERTY.into(), "1".into()),
        ("--w3cos-internal-z-index-specified".into(), "1".into()),
    ])));
    style
}

/// Paint-only overlay boxes for registered highlight ranges.
pub(crate) fn append_paint_nodes(nodes: &mut Vec<PaintNode>, rects: &mut Vec<Option<LayoutRect>>) {
    if nodes.is_empty() {
        return;
    }
    for overlay in collect_overlays() {
        nodes.push(PaintNode {
            kind: ComponentKind::Box,
            style: overlay_style(overlay.color).into(),
            parent: Some(0),
            sticky_counter_signal: None,
            source_run: None,
        });
        rects.push(Some(overlay.rect));
    }
}

fn abstract_range(value: &Value) -> bool {
    w3cos_core::class::instance_of(
        value,
        &crate::dom_constructors::constructor("AbstractRange"),
    )
}

fn range_array(ranges: &[Value]) -> Value {
    Value::array(ranges.to_vec())
}

pub fn highlight_class() -> Value {
    HIGHLIGHT_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, move |this, args| {
            if args.iter().any(|range| !abstract_range(range)) {
                type_error("Highlight entries must implement AbstractRange");
            }
            let ranges = Rc::new(RefCell::new(args));
            this.set_property("priority", Value::Number(0.0));
            this.set_property("type", Value::string("highlight"));
            this.set_property(
                "add",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |this, args| {
                        let range = arg(&args, 0);
                        if !abstract_range(&range) {
                            type_error("Highlight.add expects an AbstractRange");
                        }
                        if !ranges.borrow().iter().any(|item| item == &range) {
                            ranges.borrow_mut().push(range);
                            invalidate_paint();
                        }
                        this
                    }
                }),
            );
            this.set_property(
                "clear",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |_, _| {
                        if !ranges.borrow().is_empty() {
                            ranges.borrow_mut().clear();
                            invalidate_paint();
                        }
                        Value::Undefined
                    }
                }),
            );
            this.set_property(
                "delete",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |_, args| {
                        let range = arg(&args, 0);
                        let mut ranges = ranges.borrow_mut();
                        let previous = ranges.len();
                        ranges.retain(|item| item != &range);
                        let removed = previous != ranges.len();
                        if removed {
                            invalidate_paint();
                        }
                        Value::Bool(removed)
                    }
                }),
            );
            this.set_property(
                "has",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |_, args| {
                        Value::Bool(ranges.borrow().iter().any(|item| item == &arg(&args, 0)))
                    }
                }),
            );
            for name in ["keys", "values"] {
                this.set_property(
                    name,
                    realm_function(generation, {
                        let ranges = Rc::clone(&ranges);
                        move |_, _| range_array(&ranges.borrow())
                    }),
                );
            }
            this.set_property(
                "entries",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |_, _| {
                        Value::array(
                            ranges
                                .borrow()
                                .iter()
                                .map(|range| Value::array(vec![range.clone(), range.clone()]))
                                .collect(),
                        )
                    }
                }),
            );
            this.set_property(
                "forEach",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |this, args| {
                        let callback = arg(&args, 0);
                        if !callback.is_function() {
                            type_error("Highlight.forEach callback must be callable");
                        }
                        for range in ranges.borrow().iter() {
                            callback.call(
                                arg(&args, 1),
                                vec![range.clone(), range.clone(), this.clone()],
                            );
                        }
                        Value::Undefined
                    }
                }),
            );
            this.set_property(
                "__w3cos_getter_size",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |_, _| Value::Number(ranges.borrow().len() as f64)
                }),
            );
            this.set_property(
                "__w3cos_ranges_snapshot",
                realm_function(generation, {
                    let ranges = Rc::clone(&ranges);
                    move |_, _| range_array(&ranges.borrow())
                }),
            );
            Value::Undefined
        });
        class.set_property("name", Value::string("Highlight"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "add", "clear", "delete", "entries", "forEach", "has", "keys", "priority", "size",
            "type", "values",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn highlight_registry_class() -> Value {
    HIGHLIGHT_REGISTRY_CLASS.with(|slot| {
        if let Some(class) = slot.borrow().clone() {
            return class;
        }
        let generation = crate::jsdom::realm_generation();
        let class = realm_function(generation, |_, _| {
            type_error("Illegal constructor: HighlightRegistry")
        });
        class.set_property("name", Value::string("HighlightRegistry"));
        let prototype = Value::object(HashMap::new());
        prototype.set_property("constructor", class.clone());
        for member in [
            "clear",
            "delete",
            "entries",
            "forEach",
            "get",
            "has",
            "highlightsFromPoint",
            "keys",
            "set",
            "size",
            "values",
        ] {
            prototype.set_property(member, Value::Undefined);
        }
        class.set_property("prototype", prototype);
        *slot.borrow_mut() = Some(class.clone());
        class
    })
}

pub fn highlight_registry_value() -> Value {
    HIGHLIGHT_REGISTRY.with(|slot| {
        if let Some(value) = slot.borrow().clone() {
            return value;
        }
        let generation = crate::jsdom::realm_generation();
        let entries = Rc::new(RefCell::new(HashMap::<String, Value>::new()));
        let value = Value::object(HashMap::new());
        value.set_property(
            "set",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |this, args| {
                    let name = arg(&args, 0).to_js_string();
                    let highlight = arg(&args, 1);
                    if !w3cos_core::class::instance_of(&highlight, &highlight_class()) {
                        type_error("HighlightRegistry.set expects a Highlight");
                    }
                    entries.borrow_mut().insert(name, highlight);
                    invalidate_paint();
                    this
                }
            }),
        );
        value.set_property(
            "get",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, args| {
                    entries
                        .borrow()
                        .get(&arg(&args, 0).to_js_string())
                        .cloned()
                        .unwrap_or(Value::Undefined)
                }
            }),
        );
        value.set_property(
            "has",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, args| {
                    Value::Bool(entries.borrow().contains_key(&arg(&args, 0).to_js_string()))
                }
            }),
        );
        value.set_property(
            "delete",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, args| {
                    let removed = entries
                        .borrow_mut()
                        .remove(&arg(&args, 0).to_js_string())
                        .is_some();
                    if removed {
                        invalidate_paint();
                    }
                    Value::Bool(removed)
                }
            }),
        );
        value.set_property(
            "clear",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, _| {
                    if !entries.borrow().is_empty() {
                        entries.borrow_mut().clear();
                        invalidate_paint();
                    }
                    Value::Undefined
                }
            }),
        );
        value.set_property(
            "keys",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, _| {
                    Value::array(
                        entries
                            .borrow()
                            .keys()
                            .map(|name| Value::string(name))
                            .collect(),
                    )
                }
            }),
        );
        value.set_property(
            "values",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, _| Value::array(entries.borrow().values().cloned().collect())
            }),
        );
        value.set_property(
            "entries",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, _| {
                    Value::array(
                        entries
                            .borrow()
                            .iter()
                            .map(|(name, highlight)| {
                                Value::array(vec![Value::string(name), highlight.clone()])
                            })
                            .collect(),
                    )
                }
            }),
        );
        value.set_property(
            "forEach",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |this, args| {
                    let callback = arg(&args, 0);
                    if !callback.is_function() {
                        type_error("HighlightRegistry.forEach callback must be callable");
                    }
                    for (name, highlight) in entries.borrow().iter() {
                        callback.call(
                            arg(&args, 1),
                            vec![highlight.clone(), Value::string(name), this.clone()],
                        );
                    }
                    Value::Undefined
                }
            }),
        );
        value.set_property(
            "highlightsFromPoint",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, args| {
                    let x = arg(&args, 0).to_number();
                    let y = arg(&args, 1).to_number();
                    if !x.is_finite() || !y.is_finite() {
                        type_error(
                            "HighlightRegistry.highlightsFromPoint expects finite coordinates",
                        );
                    }
                    let mut hits = Vec::new();
                    for highlight in entries.borrow().values() {
                        let ranges = highlight.call_method("__w3cos_ranges_snapshot", vec![]);
                        let matching = ranges
                            .iter()
                            .filter(|range| {
                                let rect = range.call_method("getBoundingClientRect", vec![]);
                                let left = rect.get_property("left").to_number();
                                let right = rect.get_property("right").to_number();
                                let top = rect.get_property("top").to_number();
                                let bottom = rect.get_property("bottom").to_number();
                                x >= left && x <= right && y >= top && y <= bottom
                            })
                            .collect::<Vec<_>>();
                        if !matching.is_empty() {
                            hits.push(Value::object(HashMap::from([
                                ("highlight".to_string(), highlight.clone()),
                                ("ranges".to_string(), Value::array(matching)),
                            ])));
                        }
                    }
                    Value::array(hits)
                }
            }),
        );
        value.set_property(
            "__w3cos_getter_size",
            realm_function(generation, {
                let entries = Rc::clone(&entries);
                move |_, _| Value::Number(entries.borrow().len() as f64)
            }),
        );
        w3cos_core::class::set_prototype_of(
            &value,
            &highlight_registry_class().get_property("prototype"),
        );
        *slot.borrow_mut() = Some(value.clone());
        value
    })
}

pub fn reset() {
    HIGHLIGHT_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    HIGHLIGHT_REGISTRY_CLASS.with(|slot| {
        slot.borrow_mut().take();
    });
    HIGHLIGHT_REGISTRY.with(|slot| {
        slot.borrow_mut().take();
    });
    #[cfg(test)]
    LAST_WARNING.with(|slot| {
        slot.borrow_mut().take();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlight_and_registry_keep_set_and_map_semantics() {
        let range = crate::jsdom::range_value(0, 0, 0, 0);
        let highlight = w3cos_core::class::construct(&highlight_class(), vec![range.clone()]);
        assert_eq!(highlight.get_property("size").to_number(), 1.0);
        assert!(highlight.call_method("has", vec![range]).to_bool());

        let registry = highlight_registry_value();
        registry.call_method(
            "set",
            vec![Value::string("search-result"), highlight.clone()],
        );
        assert_eq!(registry.get_property("size").to_number(), 1.0);
        assert!(registry.call_method("get", vec![Value::string("search-result")]) == highlight);
        assert!(
            registry
                .call_method("delete", vec![Value::string("search-result")])
                .to_bool()
        );
    }

    #[test]
    fn highlights_and_registry_are_realm_owned() {
        reset();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        let old_range = crate::jsdom::range_value(0, 0, 0, 0);
        let old_class = highlight_class();
        let old_registry_class = highlight_registry_class();
        let old_highlight = w3cos_core::class::construct(&old_class, vec![old_range.clone()]);
        let old_registry = highlight_registry_value();
        old_registry.call_method(
            "set",
            vec![Value::string("old-result"), old_highlight.clone()],
        );
        old_registry_class
            .get_property("prototype")
            .set_property("oldRealmMarker", Value::Bool(true));

        crate::dom::reset_document();
        crate::jsdom::reset_bridge();

        let new_class = highlight_class();
        let new_registry_class = highlight_registry_class();
        let new_registry = highlight_registry_value();
        assert!(old_class != new_class);
        assert!(old_registry_class != new_registry_class);
        assert!(old_registry != new_registry);
        assert!(
            new_registry_class
                .get_property("prototype")
                .get_property("oldRealmMarker")
                .is_undefined()
        );
        assert_eq!(new_registry.get_property("size").to_number(), 0.0);
        assert!(
            old_registry
                .call_method("get", vec![Value::string("old-result")])
                .is_undefined()
        );
        assert!(
            old_highlight
                .call_method("has", vec![old_range])
                .is_undefined()
        );
        assert!(old_class.call(Value::Undefined, vec![]).is_undefined());

        let new_range = crate::jsdom::range_value(0, 0, 0, 0);
        let new_highlight = w3cos_core::class::construct(&new_class, vec![new_range.clone()]);
        assert!(new_highlight.call_method("has", vec![new_range]).to_bool());
        new_registry.call_method(
            "set",
            vec![Value::string("new-result"), new_highlight.clone()],
        );
        assert!(
            new_registry.call_method("get", vec![Value::string("new-result")]) == new_highlight
        );
        reset();
    }

    fn last_warning() -> Option<String> {
        LAST_WARNING.with(|slot| slot.borrow().clone())
    }

    fn setup_paint_document() {
        reset();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::incremental_layout::invalidate();
        crate::jsdom::set_viewport(320.0, 120.0);
        w3cos_dom::stylesheet::clear_rules();
        LAST_WARNING.with(|slot| {
            slot.borrow_mut().take();
        });
    }

    fn body_paragraph(text: &str) -> (Value, u32) {
        let document = crate::jsdom::document_value();
        let paragraph = document.call_method("createElement", vec![Value::string("p")]);
        paragraph.set_property("textContent", Value::string(text));
        document
            .get_property("body")
            .call_method("appendChild", vec![paragraph.clone()]);
        let text_node = paragraph.get_property("firstChild");
        let text_id = crate::jsdom::node_id_of(&text_node).expect("text node");
        (paragraph, text_id)
    }

    fn register_named_range(name: &str, node: u32, start: u32, end: u32) {
        let range = crate::jsdom::range_value(node, start, node, end);
        let highlight = w3cos_core::class::construct(&highlight_class(), vec![range]);
        highlight_registry_value().call_method("set", vec![Value::string(name), highlight]);
    }

    fn dummy_root() -> (Vec<PaintNode>, Vec<Option<LayoutRect>>) {
        let nodes = vec![PaintNode {
            kind: ComponentKind::Root,
            style: Style::default().into(),
            parent: None,
            sticky_counter_signal: None,
            source_run: None,
        }];
        let rects = vec![Some(LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 320.0,
            height: 120.0,
        })];
        (nodes, rects)
    }

    #[test]
    fn registered_range_appends_a_styled_overlay_box() {
        setup_paint_document();
        w3cos_dom::stylesheet::register_rule(
            "::highlight(search-result)",
            &[("background-color", "rgb(255, 0, 0)")],
        );
        let (_, text_id) = body_paragraph("HHHHHHHH");
        crate::dom::with_document_mut(|document| {
            document.set_layout_rect(
                w3cos_dom::NodeId::from_u32(text_id),
                w3cos_dom::DOMRect::new(0.0, 0.0, 160.0, 32.0),
            );
        });
        register_named_range("search-result", text_id, 0, 4);
        let (mut nodes, mut rects) = dummy_root();
        append_paint_nodes(&mut nodes, &mut rects);
        assert_eq!(nodes.len(), 2, "one overlay box for the registered range");
        assert_eq!(
            rects[1],
            Some(LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 80.0,
                height: 32.0,
            })
        );
        assert_eq!(nodes[1].style.background, Color::rgb(255, 0, 0));
        assert!(last_warning().is_none());
    }

    #[test]
    fn collapsed_range_warns_and_does_not_invent_a_paint_box() {
        setup_paint_document();
        w3cos_dom::stylesheet::register_rule(
            "::highlight(search-result)",
            &[("background-color", "rgb(255, 0, 0)")],
        );
        let (_, text_id) = body_paragraph("HHHHHHHH");
        crate::dom::with_document_mut(|document| {
            document.set_layout_rect(
                w3cos_dom::NodeId::from_u32(text_id),
                w3cos_dom::DOMRect::new(0.0, 0.0, 160.0, 32.0),
            );
        });
        register_named_range("search-result", text_id, 2, 2);
        let (mut nodes, mut rects) = dummy_root();
        append_paint_nodes(&mut nodes, &mut rects);
        assert_eq!(nodes.len(), 1);
        assert_eq!(rects.len(), 1);
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("could not be painted"))
        );
    }

    #[cfg(any(feature = "skia", feature = "cpu-render"))]
    fn count_rgb(frame: &crate::headless::HeadlessFrame, rgb: [u8; 3]) -> usize {
        frame
            .rgba
            .chunks_exact(4)
            .filter(|pixel| pixel[0] == rgb[0] && pixel[1] == rgb[1] && pixel[2] == rgb[2])
            .count()
    }

    #[cfg(any(feature = "skia", feature = "cpu-render"))]
    #[test]
    fn highlight_range_paints_author_background() {
        setup_paint_document();
        w3cos_dom::stylesheet::register_rule("body", &[("margin", "0"), ("background", "white")]);
        w3cos_dom::stylesheet::register_rule("p", &[("margin", "0"), ("font-size", "32px")]);
        w3cos_dom::stylesheet::register_rule(
            "::highlight(search-result)",
            &[("background-color", "rgb(255, 0, 0)")],
        );
        let (_, text_id) = body_paragraph("HHHHHHHH");
        register_named_range("search-result", text_id, 0, 4);
        let frame = crate::headless::render_document_rgba(320, 120).expect("highlight frame");
        let red = count_rgb(&frame, [255, 0, 0]);
        assert!(
            red > 100,
            "registered ::highlight() range must paint author background, red={red}"
        );
        assert!(last_warning().is_none());
    }

    #[cfg(any(feature = "skia", feature = "cpu-render"))]
    #[test]
    fn target_text_paints_ua_highlight() {
        setup_paint_document();
        w3cos_dom::stylesheet::register_rule("body", &[("margin", "0"), ("background", "white")]);
        w3cos_dom::stylesheet::register_rule("p", &[("margin", "0"), ("font-size", "32px")]);
        body_paragraph("target phrase");
        crate::jsdom::window_value()
            .get_property("location")
            .set_property("hash", Value::string("#:~:text=target"));
        let with = crate::headless::render_document_rgba(320, 120).expect("target-text frame");
        let yellow = count_rgb(&with, [255, 213, 0]);
        assert!(
            yellow > 100,
            "::target-text must paint the UA fill, yellow={yellow}"
        );
        highlight_registry_value().call_method("delete", vec![Value::string(TARGET_TEXT)]);
        let without = crate::headless::render_document_rgba(320, 120).expect("cleared frame");
        assert_eq!(
            count_rgb(&without, [255, 213, 0]),
            0,
            "clearing target-text must remove the painted fill"
        );
    }

    #[cfg(any(feature = "skia", feature = "cpu-render"))]
    #[test]
    fn unpaintable_range_does_not_invent_pixels() {
        setup_paint_document();
        w3cos_dom::stylesheet::register_rule("body", &[("margin", "0"), ("background", "white")]);
        w3cos_dom::stylesheet::register_rule(
            "::highlight(search-result)",
            &[("background-color", "rgb(255, 0, 0)")],
        );
        let (_, text_id) = body_paragraph("HHHHHHHH");
        let baseline = crate::headless::render_document_rgba(320, 120).expect("baseline");
        LAST_WARNING.with(|slot| {
            slot.borrow_mut().take();
        });
        register_named_range("search-result", text_id, 3, 3);
        let painted = crate::headless::render_document_rgba(320, 120).expect("unpaintable");
        assert_eq!(
            painted.rgba, baseline.rgba,
            "collapsed ranges must not invent highlight pixels"
        );
        assert_eq!(count_rgb(&painted, [255, 0, 0]), 0);
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("could not be painted"))
        );
    }
}
