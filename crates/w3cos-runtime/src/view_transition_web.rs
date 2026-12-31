//! View Transitions API lifecycle with old/new snapshot compositing.
//!
//! `document.startViewTransition` captures layout-backed snapshots of the
//! document root and any `view-transition-name` participants, then paints
//! `::view-transition-old` / `::view-transition-new` overlay boxes from those
//! snapshots. A missing layout box or paint fill keeps an explicit warning
//! and does not invent frames.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::layout::LayoutRect;
use crate::paint_artifact::PaintNode;
use w3cos_core::Value;
use w3cos_std::Color;
use w3cos_std::component::ComponentKind;
#[cfg(test)]
use w3cos_std::style::Style;

const UNPAINTABLE: &str =
    "View transition snapshot could not be captured or composited; no frame was invented";

#[derive(Clone, Copy)]
struct Snap {
    rect: LayoutRect,
    color: Color,
}

#[derive(Clone)]
struct Visual {
    old: Vec<Snap>,
    new: Vec<Snap>,
}

thread_local! {
    static CLASSES: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
    static ACTIVE: RefCell<Option<Value>> = const { RefCell::new(None) };
    static VISUAL: RefCell<Option<Visual>> = const { RefCell::new(None) };
}

#[cfg(test)]
thread_local! {
    static LAST_WARNING: RefCell<Option<String>> = const { RefCell::new(None) };
}

fn warn_unpaintable() {
    #[cfg(test)]
    LAST_WARNING.with(|slot| {
        *slot.borrow_mut() = Some(UNPAINTABLE.to_string());
    });
    eprintln!("[w3cos] warning: {UNPAINTABLE}");
}

fn ident_name(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    match value.to_ascii_lowercase().as_str() {
        "none" | "auto" | "unset" | "initial" | "inherit" | "revert" => None,
        _ => Some(value.to_string()),
    }
}

fn authored_name(node: u32) -> Option<String> {
    crate::dom::with_document(|document| {
        w3cos_dom::stylesheet::authored_view_transition_name(
            document,
            w3cos_dom::NodeId::from_u32(node),
        )
    })
}

fn view_transition_name(node: u32) -> Option<String> {
    authored_name(node).and_then(|value| ident_name(&value))
}

fn root_suppressed(node: u32) -> bool {
    authored_name(node).is_some_and(|value| value.trim().eq_ignore_ascii_case("none"))
}

fn push_elements(node: u32, out: &mut Vec<u32>) {
    if crate::dom::node_type(node) == 1 {
        out.push(node);
    }
    for child in crate::dom::children(node) {
        push_elements(child, out);
    }
}

fn fill_of(node: u32) -> Option<Color> {
    let background = crate::dom::with_document(|document| {
        document
            .computed_style_shared_for(w3cos_dom::NodeId::from_u32(node))
            .background
    });
    (background.a > 0).then_some(background)
}

fn rect_of(node: u32) -> Option<LayoutRect> {
    let rect = crate::dom::bounding_rect(node);
    if rect.is_empty() {
        return None;
    }
    Some(LayoutRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    })
}

fn participants() -> Vec<(String, u32)> {
    let body = crate::dom::body_id();
    let root = crate::dom::parent_node(body).unwrap_or(body);
    let mut nodes = Vec::new();
    push_elements(root, &mut nodes);
    let mut named = Vec::new();
    for node in nodes {
        if let Some(name) = view_transition_name(node) {
            named.push((name, node));
        }
    }
    if !named.iter().any(|(name, _)| name == "root") && !root_suppressed(root) {
        named.insert(0, ("root".into(), root));
    }
    named
}

fn snap_of(node: u32) -> Option<Snap> {
    let rect = rect_of(node)?;
    let color = fill_of(node)?;
    Some(Snap { rect, color })
}

#[inline(never)]
fn capture_snapshots(force_layout: bool) -> Vec<Snap> {
    let named = participants();
    if force_layout || named.iter().any(|(_, node)| rect_of(*node).is_none()) {
        let _ = crate::incremental_layout::flush();
    }
    let mut snaps = Vec::new();
    for (_, node) in named {
        match snap_of(node) {
            Some(snap) => snaps.push(snap),
            None => warn_unpaintable(),
        }
    }
    snaps
}

fn clear_visual() {
    VISUAL.with(|slot| {
        slot.borrow_mut().take();
    });
}

fn store_visual(old: Vec<Snap>, new: Vec<Snap>) {
    if old.is_empty() || new.is_empty() {
        clear_visual();
        warn_unpaintable();
        return;
    }
    VISUAL.with(|slot| {
        *slot.borrow_mut() = Some(Visual { old, new });
    });
    crate::incremental_layout::invalidate();
}

fn push_overlay(
    nodes: &mut Vec<PaintNode>,
    rects: &mut Vec<Option<LayoutRect>>,
    color: Color,
    rect: LayoutRect,
) {
    nodes.push(PaintNode {
        kind: ComponentKind::Box,
        style: crate::paint_artifact::paint_only_overlay_style(color).into(),
        parent: Some(0),
        sticky_counter_signal: None,
        source_run: None,
    });
    rects.push(Some(rect));
}

/// Paint-only `::view-transition-old` / `::view-transition-new` overlay boxes.
#[inline(never)]
pub(crate) fn append_paint_nodes(nodes: &mut Vec<PaintNode>, rects: &mut Vec<Option<LayoutRect>>) {
    let Some(visual) = VISUAL.with(|slot| slot.borrow().clone()) else {
        return;
    };
    if nodes.is_empty() {
        warn_unpaintable();
        return;
    }
    for snap in visual.old.iter().chain(visual.new.iter()) {
        push_overlay(nodes, rects, snap.color, snap.rect);
    }
    if ACTIVE.with(|active| active.borrow().is_none()) {
        clear_visual();
    }
}

fn illegal_class(name: &'static str) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let class = Value::function(move |_, _| {
            w3cos_core::throw_value(w3cos_core::class::construct(
                &crate::unsupported::dom_exception_class(),
                vec![
                    Value::string(&format!("Illegal constructor: {name}")),
                    Value::string("TypeError"),
                ],
            ))
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::from([("constructor".into(), class.clone())]));
        class.set_property("prototype", prototype);
        classes.borrow_mut().insert(name.into(), class.clone());
        class
    })
}

pub fn view_transition_class() -> Value {
    let class = illegal_class("ViewTransition");
    for member in [
        "finished",
        "ready",
        "skipTransition",
        "transitionRoot",
        "types",
        "updateCallbackDone",
        "waitUntil",
    ] {
        class
            .get_property("prototype")
            .set_property(member, Value::Undefined);
    }
    class
}
pub fn type_set_class() -> Value {
    let class = illegal_class("ViewTransitionTypeSet");
    for member in [
        "add", "clear", "delete", "entries", "forEach", "has", "keys", "size", "values",
    ] {
        class
            .get_property("prototype")
            .set_property(member, Value::Undefined);
    }
    class
}

fn event_class(name: &'static str, fields: &'static [&'static str]) -> Value {
    CLASSES.with(|classes| {
        if let Some(class) = classes.borrow().get(name).cloned() {
            return class;
        }
        let class = Value::function(move |this, args| {
            crate::web_events::event_class().call(this.clone(), args.clone());
            let init = args.get(1).cloned().unwrap_or(Value::Undefined);
            for field in fields {
                let value = init.get_property(field);
                this.set_property(
                    field,
                    if value.is_undefined() {
                        Value::Null
                    } else {
                        value
                    },
                );
            }
            Value::Undefined
        });
        class.set_property("name", Value::string(name));
        let prototype = Value::object(HashMap::from([("constructor".into(), class.clone())]));
        for field in fields {
            prototype.set_property(field, Value::Undefined);
        }
        w3cos_core::class::set_prototype_of(
            &prototype,
            &crate::web_events::event_class().get_property("prototype"),
        );
        class.set_property("prototype", prototype);
        classes.borrow_mut().insert(name.into(), class.clone());
        class
    })
}

pub fn page_reveal_event_class() -> Value {
    event_class("PageRevealEvent", &["viewTransition"])
}
pub fn page_swap_event_class() -> Value {
    event_class("PageSwapEvent", &["activation", "viewTransition"])
}

fn deferred() -> (Value, Value, Value) {
    let resolve = Rc::new(RefCell::new(Value::Undefined));
    let reject = Rc::new(RefCell::new(Value::Undefined));
    let resolve_for_executor = Rc::clone(&resolve);
    let reject_for_executor = Rc::clone(&reject);
    let promise = w3cos_core::promise::new(vec![Value::function(move |_, args| {
        *resolve_for_executor.borrow_mut() = args.first().cloned().unwrap_or(Value::Undefined);
        *reject_for_executor.borrow_mut() = args.get(1).cloned().unwrap_or(Value::Undefined);
        Value::Undefined
    })]);
    let resolve_value = resolve.borrow().clone();
    let reject_value = reject.borrow().clone();
    (promise, resolve_value, reject_value)
}

fn panic_value(payload: Box<dyn std::any::Any + Send>) -> Value {
    if let Some(value) = payload.downcast_ref::<w3cos_core::PanicValue>() {
        return value.0.clone();
    }
    if let Some(message) = payload.downcast_ref::<String>() {
        return Value::object(HashMap::from([
            ("name".into(), Value::string("Error")),
            ("message".into(), Value::string(message)),
        ]));
    }
    Value::object(HashMap::from([
        ("name".into(), Value::string("Error")),
        (
            "message".into(),
            Value::string("View transition update callback failed"),
        ),
    ]))
}

fn iterator(items: Vec<Value>) -> Value {
    Value::array(items).call_method("__w3cos_symbol_iterator", vec![])
}

fn type_set(initial: Vec<String>) -> Value {
    let values = Rc::new(RefCell::new(initial));
    let set = Value::object(HashMap::new());
    let values_for_size = Rc::clone(&values);
    set.set_property(
        "__w3cos_getter_size",
        Value::function(move |_, _| Value::Number(values_for_size.borrow().len() as f64)),
    );
    let values_for_has = Rc::clone(&values);
    set.set_property(
        "has",
        Value::function(move |_, args| {
            let value = args
                .first()
                .cloned()
                .unwrap_or(Value::Undefined)
                .to_js_string();
            Value::Bool(values_for_has.borrow().contains(&value))
        }),
    );
    let values_for_add = Rc::clone(&values);
    let set_for_add = set.clone();
    set.set_property(
        "add",
        Value::function(move |_, args| {
            let value = args
                .first()
                .cloned()
                .unwrap_or(Value::Undefined)
                .to_js_string();
            let mut values = values_for_add.borrow_mut();
            if !values.contains(&value) {
                values.push(value);
            }
            set_for_add.clone()
        }),
    );
    let values_for_delete = Rc::clone(&values);
    set.set_property(
        "delete",
        Value::function(move |_, args| {
            let value = args
                .first()
                .cloned()
                .unwrap_or(Value::Undefined)
                .to_js_string();
            let mut values = values_for_delete.borrow_mut();
            let before = values.len();
            values.retain(|item| item != &value);
            Value::Bool(before != values.len())
        }),
    );
    let values_for_clear = Rc::clone(&values);
    set.set_property(
        "clear",
        Value::function(move |_, _| {
            values_for_clear.borrow_mut().clear();
            Value::Undefined
        }),
    );
    for name in ["keys", "values"] {
        let values = Rc::clone(&values);
        set.set_property(
            name,
            Value::function(move |_, _| {
                iterator(
                    values
                        .borrow()
                        .iter()
                        .map(|value| Value::string(value))
                        .collect(),
                )
            }),
        );
    }
    let values_for_entries = Rc::clone(&values);
    set.set_property(
        "entries",
        Value::function(move |_, _| {
            iterator(
                values_for_entries
                    .borrow()
                    .iter()
                    .map(|value| Value::array(vec![Value::string(value), Value::string(value)]))
                    .collect(),
            )
        }),
    );
    let values_for_each = values;
    let set_for_each = set.clone();
    set.set_property(
        "forEach",
        Value::function(move |_, args| {
            let callback = args.first().cloned().unwrap_or(Value::Undefined);
            let this_arg = args.get(1).cloned().unwrap_or(Value::Undefined);
            for value in values_for_each.borrow().iter() {
                callback.call(
                    this_arg.clone(),
                    vec![
                        Value::string(value),
                        Value::string(value),
                        set_for_each.clone(),
                    ],
                );
            }
            Value::Undefined
        }),
    );
    set.set_property("__w3cos_symbol_iterator", set.get_property("values"));
    let prototype = type_set_class().get_property("prototype");
    for name in [
        "__w3cos_getter_size",
        "add",
        "clear",
        "delete",
        "entries",
        "forEach",
        "has",
        "keys",
        "values",
        "__w3cos_symbol_iterator",
    ] {
        prototype.set_property(name, set.get_property(name));
    }
    w3cos_core::class::set_prototype_of(&set, &prototype);
    set
}

fn start(args: Vec<Value>) -> Value {
    let old = capture_snapshots(false);
    let options = args.first().cloned().unwrap_or(Value::Undefined);
    let update = if options.is_function() {
        options.clone()
    } else {
        options.get_property("update")
    };
    let types = if options.is_object() {
        options
            .get_property("types")
            .iter()
            .map(|value| value.to_js_string())
            .collect()
    } else {
        Vec::new()
    };
    let (ready, ready_resolve, ready_reject) = deferred();
    let (updated, updated_resolve, updated_reject) = deferred();
    let (finished, finished_resolve, finished_reject) = deferred();
    let transition = Value::object(HashMap::from([
        ("ready".into(), ready),
        ("updateCallbackDone".into(), updated.clone()),
        ("finished".into(), finished),
        ("types".into(), type_set(types)),
        ("transitionRoot".into(), crate::jsdom::document_value()),
        ("__w3cos_waits".into(), Value::array(Vec::new())),
    ]));
    let transition_for_skip = transition.clone();
    let finished_resolve_for_skip = finished_resolve.clone();
    transition.set_property(
        "skipTransition",
        Value::function(move |_, _| {
            transition_for_skip.set_property("__w3cos_skipped", Value::Bool(true));
            finished_resolve_for_skip.call(Value::Undefined, vec![Value::Undefined]);
            ACTIVE.with(|active| *active.borrow_mut() = None);
            clear_visual();
            Value::Undefined
        }),
    );
    let transition_for_wait = transition.clone();
    transition.set_property(
        "waitUntil",
        Value::function(move |_, args| {
            transition_for_wait
                .get_property("__w3cos_waits")
                .call_method(
                    "push",
                    vec![args.first().cloned().unwrap_or(Value::Undefined)],
                );
            Value::Undefined
        }),
    );
    let prototype = view_transition_class().get_property("prototype");
    for name in [
        "ready",
        "updateCallbackDone",
        "finished",
        "types",
        "transitionRoot",
        "skipTransition",
        "waitUntil",
    ] {
        prototype.set_property(name, transition.get_property(name));
    }
    w3cos_core::class::set_prototype_of(&transition, &prototype);
    ACTIVE.with(|active| *active.borrow_mut() = Some(transition.clone()));

    let transition_for_job = transition.clone();
    crate::jsdom::queue_microtask_value(Value::function(move |_, _| {
        let result = if update.is_function() {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                update.call(Value::Undefined, vec![])
            }))
            .map_err(panic_value)
        } else {
            Ok(Value::Undefined)
        };
        match result {
            Ok(value) => {
                store_visual(old.clone(), capture_snapshots(true));
                ready_resolve.call(Value::Undefined, vec![Value::Undefined]);
                updated_resolve.call(Value::Undefined, vec![value]);
            }
            Err(error) => {
                clear_visual();
                ready_reject.call(Value::Undefined, vec![error.clone()]);
                updated_reject.call(Value::Undefined, vec![error.clone()]);
                finished_reject.call(Value::Undefined, vec![error]);
                ACTIVE.with(|active| *active.borrow_mut() = None);
                return Value::Undefined;
            }
        };
        let mut waits = vec![updated.clone()];
        waits.extend(transition_for_job.get_property("__w3cos_waits").iter());
        let all = w3cos_core::promise::all(vec![Value::array(waits)]);
        let finish = finished_resolve.clone();
        let fail = finished_reject.clone();
        all.call_method(
            "then",
            vec![
                Value::function(move |_, _| {
                    finish.call(Value::Undefined, vec![Value::Undefined]);
                    ACTIVE.with(|active| *active.borrow_mut() = None);
                    Value::Undefined
                }),
                Value::function(move |_, args| {
                    fail.call(
                        Value::Undefined,
                        vec![args.first().cloned().unwrap_or(Value::Undefined)],
                    );
                    ACTIVE.with(|active| *active.borrow_mut() = None);
                    Value::Undefined
                }),
            ],
        );
        Value::Undefined
    }));
    transition
}

pub fn install_document(document: &Value) {
    let start_method = Value::function(|_, args| start(args));
    document.set_property("startViewTransition", start_method.clone());
    document.set_property(
        "__w3cos_getter_activeViewTransition",
        Value::function(|_, _| {
            ACTIVE.with(|active| active.borrow().clone().unwrap_or(Value::Null))
        }),
    );
    let prototype = crate::dom_constructors::prototype("Document");
    prototype.set_property("startViewTransition", start_method);
    prototype.set_property(
        "__w3cos_getter_activeViewTransition",
        document.get_property("__w3cos_getter_activeViewTransition"),
    );
}

/// Drop any transition object owned by the document being discarded.
///
/// The shared Promise generation is advanced before this hook runs, so
/// abandoned transition continuations cannot settle callbacks in the new
/// Realm.
pub fn reset_realm() {
    ACTIVE.with(|active| {
        active.borrow_mut().take();
    });
    clear_visual();
    #[cfg(test)]
    LAST_WARNING.with(|slot| {
        slot.borrow_mut().take();
    });
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn last_warning() -> Option<String> {
        LAST_WARNING.with(|slot| slot.borrow().clone())
    }

    fn setup_paint_document() {
        reset_realm();
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::incremental_layout::invalidate();
        crate::jsdom::set_viewport(320.0, 120.0);
        w3cos_dom::stylesheet::clear_rules();
        LAST_WARNING.with(|slot| {
            slot.borrow_mut().take();
        });
    }

    fn style_set(element: &Value, property: &str, value: &str) {
        element.get_property("style").call_method(
            "setProperty",
            vec![Value::string(property), Value::string(value)],
        );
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

    fn suppress_root(document: &Value) {
        style_set(
            &document.get_property("documentElement"),
            "view-transition-name",
            "none",
        );
        style_set(
            &document.get_property("body"),
            "view-transition-name",
            "none",
        );
    }

    #[test]
    fn callback_and_waited_promises_settle_asynchronously() {
        let document = crate::jsdom::document_value();
        install_document(&document);
        let called = Rc::new(Cell::new(false));
        let called_for_update = Rc::clone(&called);
        let transition = document.call_method(
            "startViewTransition",
            vec![Value::function(move |_, _| {
                called_for_update.set(true);
                Value::Undefined
            })],
        );
        assert!(!called.get());
        assert!(w3cos_core::class::instance_of(
            &transition,
            &view_transition_class()
        ));
        crate::jsdom::drain_microtasks();
        assert!(called.get());
        assert!(document.get_property("activeViewTransition").is_null());
    }

    #[test]
    fn named_element_captures_old_and_new_overlay_boxes() {
        setup_paint_document();
        let document = crate::jsdom::document_value();
        install_document(&document);
        suppress_root(&document);
        let box_el = document.call_method("createElement", vec![Value::string("div")]);
        style_set(&box_el, "view-transition-name", "hero");
        style_set(&box_el, "background-color", "rgb(255, 0, 0)");
        style_set(&box_el, "width", "80px");
        style_set(&box_el, "height", "40px");
        document
            .get_property("body")
            .call_method("appendChild", vec![box_el.clone()]);
        let box_for_update = box_el.clone();
        document.call_method(
            "startViewTransition",
            vec![Value::function(move |_, _| {
                style_set(&box_for_update, "background-color", "rgb(0, 0, 255)");
                style_set(&box_for_update, "margin-left", "160px");
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        let (mut nodes, mut rects) = dummy_root();
        append_paint_nodes(&mut nodes, &mut rects);
        assert_eq!(nodes.len(), 3, "old and new snapshot overlay boxes");
        assert_eq!(nodes[1].style.background, Color::rgb(255, 0, 0));
        assert_eq!(nodes[2].style.background, Color::rgb(0, 0, 255));
        let old_rect = rects[1].expect("old snapshot rect");
        let new_rect = rects[2].expect("new snapshot rect");
        assert!(old_rect.width > 0.0 && old_rect.height > 0.0);
        assert!(new_rect.width > 0.0 && new_rect.height > 0.0);
        assert!(
            (new_rect.x - old_rect.x).abs() > 1.0,
            "new snapshot should use the updated position, old={old_rect:?} new={new_rect:?}"
        );
        assert!(last_warning().is_none());
    }

    #[test]
    fn unpaintable_named_element_warns_and_does_not_invent_a_frame() {
        setup_paint_document();
        let document = crate::jsdom::document_value();
        install_document(&document);
        suppress_root(&document);
        let box_el = document.call_method("createElement", vec![Value::string("div")]);
        style_set(&box_el, "view-transition-name", "hero");
        style_set(&box_el, "background-color", "rgb(255, 0, 0)");
        document
            .get_property("body")
            .call_method("appendChild", vec![box_el]);
        document.call_method(
            "startViewTransition",
            vec![Value::function(|_, _| Value::Undefined)],
        );
        crate::jsdom::drain_microtasks();
        let (mut nodes, mut rects) = dummy_root();
        append_paint_nodes(&mut nodes, &mut rects);
        assert_eq!(nodes.len(), 1);
        assert_eq!(rects.len(), 1);
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("could not be captured or composited"))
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
    fn old_and_new_snapshots_paint_captured_fills() {
        setup_paint_document();
        w3cos_dom::stylesheet::register_rule("body", &[("margin", "0"), ("background", "white")]);
        w3cos_dom::stylesheet::register_rule(
            "div",
            &[("margin", "0"), ("width", "80px"), ("height", "40px")],
        );
        let document = crate::jsdom::document_value();
        install_document(&document);
        suppress_root(&document);
        let box_el = document.call_method("createElement", vec![Value::string("div")]);
        style_set(&box_el, "view-transition-name", "hero");
        style_set(&box_el, "background-color", "rgb(255, 0, 0)");
        document
            .get_property("body")
            .call_method("appendChild", vec![box_el.clone()]);
        let _ = crate::headless::render_document_rgba(320, 120).expect("layout");
        LAST_WARNING.with(|slot| {
            slot.borrow_mut().take();
        });
        let box_for_update = box_el.clone();
        document.call_method(
            "startViewTransition",
            vec![Value::function(move |_, _| {
                style_set(&box_for_update, "background-color", "rgb(0, 0, 255)");
                style_set(&box_for_update, "margin-left", "160px");
                Value::Undefined
            })],
        );
        crate::jsdom::drain_microtasks();
        let frame = crate::headless::render_document_rgba(320, 120).expect("transition frame");
        let red = count_rgb(&frame, [255, 0, 0]);
        let blue = count_rgb(&frame, [0, 0, 255]);
        assert!(
            red > 100 && blue > 100,
            "old and new snapshots must both paint, red={red} blue={blue}"
        );
        assert!(last_warning().is_none());
    }

    #[cfg(any(feature = "skia", feature = "cpu-render"))]
    #[test]
    fn unpaintable_snapshot_does_not_invent_pixels() {
        setup_paint_document();
        w3cos_dom::stylesheet::register_rule("body", &[("margin", "0"), ("background", "white")]);
        let document = crate::jsdom::document_value();
        install_document(&document);
        suppress_root(&document);
        let box_el = document.call_method("createElement", vec![Value::string("div")]);
        style_set(&box_el, "view-transition-name", "hero");
        style_set(&box_el, "background-color", "rgb(255, 0, 0)");
        document
            .get_property("body")
            .call_method("appendChild", vec![box_el]);
        let baseline = crate::headless::render_document_rgba(320, 120).expect("baseline");
        LAST_WARNING.with(|slot| {
            slot.borrow_mut().take();
        });
        document.call_method(
            "startViewTransition",
            vec![Value::function(|_, _| Value::Undefined)],
        );
        crate::jsdom::drain_microtasks();
        let painted = crate::headless::render_document_rgba(320, 120).expect("unpaintable");
        assert_eq!(
            painted.rgba, baseline.rgba,
            "failed snapshots must not invent transition pixels"
        );
        assert_eq!(count_rgb(&painted, [255, 0, 0]), 0);
        assert!(
            last_warning()
                .as_deref()
                .is_some_and(|message| message.contains("could not be captured or composited"))
        );
    }
}
