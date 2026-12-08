//! A real DOM/CPU entry point for the selected-layout diagnostic gate.
#![cfg(feature = "cpu-render")]

use w3cos_runtime::{dom, headless, incremental_layout, jsdom};

#[test]
fn selected_route_smoke() {
    dom::reset_document();
    jsdom::set_viewport(320.0, 240.0);
    let node = dom::create_element("div");
    dom::set_style_property(node, "width", "80px");
    dom::set_style_property(node, "height", "30px");
    dom::set_style_property(node, "background-color", "red");
    dom::append_child(dom::body_id(), node);

    eprintln!("[layout-gate] begin geometry");
    assert!(incremental_layout::flush());
    let width = dom::with_document(|doc| {
        doc.get_layout_rect(w3cos_dom::node::NodeId::from_u32(node))
            .width
    });
    assert_eq!(width, 80.0);
    eprintln!("[layout-gate] end geometry");

    eprintln!("[layout-gate] begin paint");
    let frame = headless::render_document_rgba_cpu(320, 240).expect("CPU frame");
    assert_eq!(frame.rgba.len(), 320 * 240 * 4);
    assert!(frame.rgba.chunks_exact(4).any(|p| p == [255, 0, 0, 255]));
    eprintln!("[layout-gate] end paint");
}
