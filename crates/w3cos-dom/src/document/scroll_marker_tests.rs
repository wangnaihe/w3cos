//! CSS Overflow 5 `::scroll-marker-group` / `::column::scroll-marker`.

use super::*;
use w3cos_std::component::ComponentKind;
use w3cos_std::style::{Contain, Display, FlexDirection, ScrollMarkerGroup, TextDecoration};

fn find_marker_group(component: &w3cos_std::Component) -> Option<&w3cos_std::Component> {
    if component
        .style
        .custom_properties()
        .as_ref()
        .is_some_and(|properties| properties.contains_key("--w3cos-internal-scroll-marker-group"))
    {
        return Some(component);
    }
    component.children.iter().find_map(find_marker_group)
}

fn descendant_text(component: &w3cos_std::Component) -> String {
    let mut output = String::new();
    fn walk(component: &w3cos_std::Component, output: &mut String) {
        if let ComponentKind::Text { content } = &component.kind {
            output.push_str(content);
        }
        for child in &component.children {
            walk(child, output);
        }
    }
    walk(component, &mut output);
    output
}

#[test]
fn scroll_marker_group_is_a_preceding_sibling_with_column_markers() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule(
        "div",
        &[("scroll-marker-group", "before"), ("overflow", "hidden")],
    );
    crate::stylesheet::register_rule(
        "div::scroll-marker-group",
        &[
            ("display", "flex"),
            ("height", "50px"),
            ("background", "cyan"),
        ],
    );
    crate::stylesheet::register_rule(
        "div::column::scroll-marker",
        &[
            ("display", "flex"),
            ("width", "50px"),
            ("height", "50px"),
            ("background", "hotpink"),
            ("content", "'*'"),
        ],
    );
    crate::stylesheet::register_rule(
        "div::column::scroll-marker:target-current",
        &[("background", "green")],
    );

    let mut document = Document::new();
    let container = document.create_element("div");
    document.body().append_child(&mut document, container);
    assert_eq!(
        document
            .computed_style_for(container.id)
            .scroll_marker_group(),
        ScrollMarkerGroup::Before
    );

    // First build has no layout-time column count yet.
    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("group on first build");
    assert_eq!(group.style.display, Display::Flex);
    assert_eq!(group.style.flex_direction(), FlexDirection::Row);
    assert!(group.children.is_empty());

    assert!(set_column_pseudo_count(container.id, 5));
    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("group after count");
    assert_eq!(group.children.len(), 5);
    assert_eq!(descendant_text(&group.children[0]), "*");
    assert_eq!(group.children[0].style.background.g, 128); // green
    assert_eq!(group.children[1].style.background.g, 105); // hotpink
    assert_eq!(
        group.children[1].style.color,
        w3cos_std::Color::rgb(0, 0, 238)
    );
    assert_eq!(
        group.children[1].style.text_decoration(),
        TextDecoration::Underline
    );
    assert!(!set_column_pseudo_count(container.id, 5));

    crate::stylesheet::clear_rules();
    clear_column_pseudo_counts();
}

#[test]
fn child_scroll_markers_fill_the_group_without_a_column_count() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule(
        "section",
        &[("scroll-marker-group", "after"), ("overflow", "hidden")],
    );
    crate::stylesheet::register_rule(
        "section::scroll-marker-group",
        &[("display", "flex"), ("height", "20px")],
    );
    crate::stylesheet::register_rule(
        "section>div::scroll-marker",
        &[
            ("content", "''"),
            ("width", "20px"),
            ("background", "green"),
        ],
    );

    let mut document = Document::new();
    let scroller = document.create_element("section");
    let first = document.create_element("div");
    let second = document.create_element("div");
    scroller.append_child(&mut document, first);
    scroller.append_child(&mut document, second);
    document.body().append_child(&mut document, scroller);

    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("group for child markers");
    assert_eq!(group.children.len(), 2);
    assert_eq!(
        document
            .computed_style_for(scroller.id)
            .scroll_marker_group(),
        ScrollMarkerGroup::After
    );

    crate::stylesheet::clear_rules();
    clear_column_pseudo_counts();
}

#[test]
fn column_scroll_marker_defaults_to_a_link_sized_box() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule(
        "div",
        &[("scroll-marker-group", "before"), ("overflow", "hidden")],
    );
    crate::stylesheet::register_rule("div::scroll-marker-group", &[("display", "flex")]);
    crate::stylesheet::register_rule(
        "div::column::scroll-marker",
        &[
            ("content", "counter(item)"),
            ("width", "100px"),
            ("height", "100px"),
            ("background", "green"),
        ],
    );

    let mut document = Document::new();
    let container = document.create_element("div");
    document.body().append_child(&mut document, container);
    assert!(set_column_pseudo_count(container.id, 1));
    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("group");
    assert_eq!(group.children.len(), 1);
    let marker = &group.children[0];
    assert_eq!(marker.style.display, Display::Inline);
    assert_eq!(marker.style.width, w3cos_std::style::Dimension::Px(100.0));
    assert_eq!(marker.style.height, w3cos_std::style::Dimension::Px(100.0));
    assert_eq!(marker.style.color, w3cos_std::Color::rgb(0, 0, 238));
    assert_eq!(marker.style.text_decoration(), TextDecoration::Underline);
    assert!(
        !matches!(marker.kind, ComponentKind::Text { .. }),
        "a sized generated marker keeps a principal box, got {:?}",
        marker.kind
    );
    assert!(
        !descendant_text(marker).is_empty(),
        "the principal box wraps the generated text run, got {:?}",
        marker.kind
    );
    // CSS text-decoration is not inherited; the decorating principal
    // box paints the UA underline. Copying it onto an inner run would
    // paint the same stripe twice. Walk through an inner anonymous IFC.
    fn assert_text_runs_have_no_copied_decoration(component: &w3cos_std::Component) {
        if matches!(component.kind, ComponentKind::Text { .. }) {
            assert_eq!(
                component.style.text_decoration(),
                TextDecoration::None,
                "inner generated text must not copy the owner's decoration"
            );
        }
        for child in &component.children {
            assert_text_runs_have_no_copied_decoration(child);
        }
    }
    assert_text_runs_have_no_copied_decoration(marker);

    crate::stylesheet::clear_rules();
    clear_column_pseudo_counts();
}

#[test]
fn active_column_marker_follows_the_overflow5_scroll_algorithm() {
    // 001/006/007: 5 columns of 140 in a 420px port, range 280.
    let port_stride = (420.0, 140.0);
    assert_eq!(
        Document::select_active_column_scroll_marker(0.0, port_stride, 5),
        0
    );
    assert_eq!(
        Document::select_active_column_scroll_marker(280.0, port_stride, 5),
        4
    );
    assert_eq!(
        Document::select_active_column_scroll_marker(400.0, port_stride, 5),
        4
    );
    // 014: 3 columns of 100 in a 100px port, range 200, scrollTo(100, 0).
    let port_stride = (100.0, 100.0);
    assert_eq!(
        Document::select_active_column_scroll_marker(0.0, port_stride, 3),
        0
    );
    assert_eq!(
        Document::select_active_column_scroll_marker(100.0, port_stride, 3),
        1
    );
    assert_eq!(
        Document::select_active_column_scroll_marker(200.0, port_stride, 3),
        2
    );
}

#[test]
fn column_scroll_marker_counters_increment_in_column_order() {
    crate::stylesheet::clear_rules();
    clear_column_pseudo_counts();
    crate::stylesheet::register_rule(
        "#scroller",
        &[
            ("overflow", "hidden"),
            ("scroll-marker-group", "after"),
            ("counter-reset", "item"),
            ("columns", "1"),
            ("height", "100px"),
            ("width", "100px"),
        ],
    );
    crate::stylesheet::register_rule(
        "#scroller::scroll-marker-group",
        &[("display", "flex"), ("height", "100px"), ("width", "300px")],
    );
    crate::stylesheet::register_rule(
        "#scroller::column::scroll-marker",
        &[
            ("content", "counter(item)"),
            ("counter-increment", "item"),
            ("width", "100px"),
            ("height", "100px"),
        ],
    );

    let mut document = Document::new();
    let scroller = document.create_element("div");
    scroller.set_attribute(&mut document, "id", "scroller");
    for label in ["1", "2", "3"] {
        let item = document.create_element("div");
        item.set_attribute(&mut document, "class", "item");
        let text = document.create_text_node(label);
        item.append_child(&mut document, text);
        scroller.append_child(&mut document, item);
    }
    document.body().append_child(&mut document, scroller);
    assert!(set_column_pseudo_count(scroller.id, 3));

    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("group");
    let labels: Vec<String> = group.children.iter().map(descendant_text).collect();
    assert_eq!(
        labels,
        vec!["1".to_string(), "2".to_string(), "3".to_string()],
        "each ::column::scroll-marker should increment then use counter(item)"
    );

    crate::stylesheet::clear_rules();
    clear_column_pseudo_counts();
}

#[test]
fn scroll_marker_group_is_not_created_without_a_scroll_container() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule("div", &[("scroll-marker-group", "after")]);
    crate::stylesheet::register_rule(
        "div::scroll-marker-group",
        &[
            ("background-color", "red"),
            ("display", "flex"),
            ("height", "100px"),
            ("width", "100px"),
        ],
    );
    let mut document = Document::new();
    let box_elem = document.create_element("div");
    document.body().append_child(&mut document, box_elem);
    let tree = document.to_component_tree();
    assert!(
        find_marker_group(&tree).is_none(),
        "non-scroller must not generate ::scroll-marker-group"
    );
    crate::stylesheet::clear_rules();
}

#[test]
fn unstyled_scroll_marker_group_is_size_contained() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule(
        "div",
        &[("scroll-marker-group", "after"), ("overflow", "hidden")],
    );
    // No author display/size on the group: UA display is block and
    // Overflow 5 applies `contain: size !important`.
    crate::stylesheet::register_rule(
        "div::column::scroll-marker",
        &[
            ("content", "' '"),
            ("width", "50px"),
            ("height", "50px"),
            ("background", "blue"),
        ],
    );
    let mut document = Document::new();
    let scroller = document.create_element("div");
    document.body().append_child(&mut document, scroller);
    assert!(set_column_pseudo_count(scroller.id, 2));
    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("unstyled group is still generated");
    assert_eq!(group.style.display, Display::Block);
    assert_eq!(group.style.contain(), Contain::Size);
    assert_eq!(group.children.len(), 2);
    crate::stylesheet::clear_rules();
    clear_column_pseudo_counts();
}

#[test]
fn author_display_none_suppresses_the_scroll_marker_group() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule(
        "div",
        &[("scroll-marker-group", "after"), ("overflow", "hidden")],
    );
    crate::stylesheet::register_rule("div::scroll-marker-group", &[("display", "none")]);
    crate::stylesheet::register_rule(
        "div::column::scroll-marker",
        &[("content", "' '"), ("width", "50px"), ("height", "50px")],
    );
    let mut document = Document::new();
    let scroller = document.create_element("div");
    document.body().append_child(&mut document, scroller);
    assert!(set_column_pseudo_count(scroller.id, 2));
    let tree = document.to_component_tree();
    assert!(
        find_marker_group(&tree).is_none(),
        "author display:none must suppress the group and its markers"
    );
    crate::stylesheet::clear_rules();
    clear_column_pseudo_counts();
}

#[test]
fn child_scroll_marker_host_is_the_originating_element() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule(
        "section",
        &[("scroll-marker-group", "before"), ("overflow", "auto")],
    );
    crate::stylesheet::register_rule(
        "section::scroll-marker-group",
        &[("display", "flex"), ("height", "20px"), ("width", "40px")],
    );
    crate::stylesheet::register_rule(
        "section>div::scroll-marker",
        &[
            ("content", "''"),
            ("width", "100px"),
            ("height", "20px"),
            ("display", "inline-block"),
        ],
    );
    let mut document = Document::new();
    let scroller = document.create_element("section");
    let target = document.create_element("div");
    scroller.append_child(&mut document, target);
    document.body().append_child(&mut document, scroller);
    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("group");
    assert_eq!(group.children.len(), 1);
    let origin = group.children[0]
        .style
        .custom_properties()
        .as_ref()
        .and_then(|properties| properties.get(super::SCROLL_MARKER_ORIGIN))
        .map(str::to_string);
    assert_eq!(origin, Some(target.id.as_u32().to_string()));
    assert!(
        !matches!(
            group.children[0].on_click,
            w3cos_std::EventAction::NativeHost { .. }
        ),
        "marker must not alias the originating element's layout rect"
    );
    crate::stylesheet::clear_rules();
}

#[test]
fn link_styled_scroll_markers_are_non_atomic_inlines() {
    // scroll-marker-011: letters in a block group must be non-atomic
    // inlines (like <a>P</a>), not IFC rows, so they share one line.
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule(
        "section",
        &[("scroll-marker-group", "before"), ("overflow", "hidden")],
    );
    crate::stylesheet::register_rule(
        "section::scroll-marker-group",
        &[("display", "block"), ("height", "2em")],
    );
    crate::stylesheet::register_rule(
        "section>div::scroll-marker",
        &[("content", "attr(data-letter)")],
    );

    let mut document = Document::new();
    let scroller = document.create_element("section");
    for letter in ["P", "A", "S", "S"] {
        let item = document.create_element("div");
        item.set_attribute(&mut document, "data-letter", letter);
        scroller.append_child(&mut document, item);
    }
    document.body().append_child(&mut document, scroller);

    let tree = document.to_component_tree();
    let group = find_marker_group(&tree).expect("group");
    assert_eq!(group.children.len(), 4);
    let mut letters = String::new();
    for marker in &group.children {
        assert_eq!(marker.style.display, Display::Inline);
        assert_eq!(marker.style.text_decoration(), TextDecoration::Underline);
        assert_eq!(marker.style.color, w3cos_std::Color::rgb(0, 0, 238));
        assert!(
            !matches!(marker.kind, ComponentKind::Text { .. }),
            "UA link decoration keeps a principal box"
        );
        assert!(
            !marker
                .style
                .custom_properties()
                .as_ref()
                .is_some_and(|properties| {
                    properties.contains_key("--w3cos-internal-inline-formatting-context")
                }),
            "the letter is not its own IFC"
        );
        assert!(
            marker.children.iter().all(|child| !child
                .style
                .custom_properties()
                .as_ref()
                .is_some_and(|properties| {
                    properties.contains_key("--w3cos-internal-inline-formatting-context")
                })),
            "no inner IFC between the principal and the letter"
        );
        let text = descendant_text(marker);
        assert_eq!(text.len(), 1, "got {text:?}");
        letters.push_str(&text);
        fn assert_no_copied_decoration(component: &w3cos_std::Component) {
            if matches!(component.kind, ComponentKind::Text { .. }) {
                assert_eq!(component.style.text_decoration(), TextDecoration::None);
            }
            for child in &component.children {
                assert_no_copied_decoration(child);
            }
        }
        assert_no_copied_decoration(marker);
    }
    assert_eq!(letters, "PASS");

    crate::stylesheet::clear_rules();
}

/// `scroll-target-group: auto` turns `<a href="#id">` descendants into scroll
/// markers; `:target-current` follows the targets' scroller.
fn target_group_fixture(
    document: &mut Document,
) -> (
    Vec<crate::element::Element>,
    crate::element::Element,
    Vec<NodeId>,
    NodeId,
) {
    crate::stylesheet::register_rule(".group", &[("scroll-target-group", "auto")]);
    crate::stylesheet::register_rule(".scroller", &[("overflow", "auto"), ("height", "130px")]);
    let wrapper = document.create_element("div");
    wrapper.set_attribute(document, "class", "group");
    document.body().append_child(document, wrapper);
    let scroller = document.create_element("div");
    scroller.set_attribute(document, "class", "scroller");
    document.body().append_child(document, scroller);
    let mut links = Vec::new();
    let mut targets = Vec::new();
    for index in 1..=4 {
        let link = document.create_element("a");
        link.set_attribute(document, "href", &format!("#target{index}"));
        wrapper.append_child(document, link);
        links.push(link);
        let target = document.create_element("div");
        target.set_attribute(document, "id", &format!("target{index}"));
        scroller.append_child(document, target);
        targets.push(target.id);
    }
    (links, scroller, targets, wrapper.id)
}

fn target_group_rects(
    scroller: NodeId,
    targets: &[NodeId],
) -> impl Fn(NodeId) -> Option<crate::DOMRect> + '_ {
    move |id| {
        if id == scroller {
            return Some(crate::DOMRect::new(0.0, 20.0, 100.0, 130.0));
        }
        let index = targets.iter().position(|&target| target == id)?;
        Some(crate::DOMRect::new(
            5.0,
            25.0 + 105.0 * index as f32,
            100.0,
            100.0,
        ))
    }
}

#[test]
fn scroll_target_group_selects_target_current_marker() {
    crate::stylesheet::clear_rules();
    crate::stylesheet::register_rule("a", &[("color", "red")]);
    crate::stylesheet::register_rule("a:target-current", &[("color", "green")]);
    let mut document = Document::new();
    let (links, scroller, targets, group) = target_group_fixture(&mut document);
    assert!(
        document
            .computed_style_for(group)
            .custom_properties()
            .as_ref()
            .is_some_and(|p| p.contains_key(crate::css_style::SCROLL_TARGET_GROUP_PROPERTY))
    );
    let red = document.computed_style_for(links[0].id).color;
    let rects = target_group_rects(scroller.id, &targets);

    assert!(document.update_target_current(&[group], &rects, 600.0));
    assert!(document.is_target_current(links[0].id));
    assert_ne!(document.computed_style_for(links[0].id).color, red);
    assert_eq!(document.computed_style_for(links[1].id).color, red);
    // Unchanged geometry keeps the set (no relayout loop).
    assert!(!document.update_target_current(&[group], &rects, 600.0));

    // Scrolled to the end: the last target is active.
    document.set_scroll(scroller.id, None, Some(290.0));
    assert!(document.update_target_current(&[group], &rects, 600.0));
    assert!(document.is_target_current(links[3].id));
    assert!(!document.is_target_current(links[0].id));
    assert_eq!(document.computed_style_for(links[0].id).color, red);

    // A target within half a scrollport ahead wins over a far one behind.
    document.set_scroll(scroller.id, None, Some(90.0));
    document.update_target_current(&[group], &rects, 600.0);
    assert!(document.is_target_current(links[1].id));

    // No group container: nothing matches.
    assert!(document.update_target_current(&[], &rects, 600.0));
    assert!(!document.has_target_current());
}

#[test]
fn scroll_target_group_ignores_links_without_targets() {
    crate::stylesheet::clear_rules();
    let mut document = Document::new();
    let (links, scroller, targets, group) = target_group_fixture(&mut document);
    links[0].set_attribute(&mut document, "href", "");
    links[1].set_attribute(&mut document, "href", "#missing");
    let rects = target_group_rects(scroller.id, &targets);
    document.update_target_current(&[group], &rects, 600.0);
    assert!(document.is_target_current(links[2].id));
}

#[test]
fn scroll_target_group_resolves_the_laid_out_element_for_a_reused_id() {
    crate::stylesheet::clear_rules();
    let mut document = Document::new();
    let (links, scroller, mut targets, group) = target_group_fixture(&mut document);
    // cloneNode + remove + prepend: the detached original keeps the id.
    let old = targets[0];
    let clone = document.clone_node(old, false);
    document.remove_child(scroller.id, old);
    document.insert_before(scroller.id, clone, targets[1]);
    targets[0] = clone;
    let rects = target_group_rects(scroller.id, &targets);
    document.update_target_current(&[group], &rects, 600.0);
    assert!(document.is_target_current(links[0].id));
}

#[test]
fn scroll_target_group_scroll_still_dirties_layout() {
    crate::stylesheet::clear_rules();
    let mut document = Document::new();
    let (_links, scroller, targets, group) = target_group_fixture(&mut document);
    let rects = target_group_rects(scroller.id, &targets);
    document.update_target_current(&[group], &rects, 600.0);
    let _ = document.take_precise_dirty();
    document.set_scroll(scroller.id, None, Some(90.0));
    assert!(
        document.has_precise_dirty(),
        "scroll-target-group must refresh :target-current after a scroll"
    );
    crate::stylesheet::clear_rules();
}
