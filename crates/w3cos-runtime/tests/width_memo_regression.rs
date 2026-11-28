use w3cos_core::Value;
use w3cos_runtime::{dom, incremental_layout, jsdom};

fn add(parent: u32, id: &str, width: &str, height: &str, extra: &[(&str, &str)]) -> u32 {
    let n = dom::create_element("div");
    dom::set_attribute(n, "id", id);
    dom::set_style_property(n, "width", width);
    dom::set_style_property(n, "height", height);
    for &(key, val) in extra {
        dom::set_style_property(n, key, val);
    }
    dom::append_child(parent, n);
    n
}
fn find(id: &str) -> Value {
    jsdom::document_value().call_method("getElementById", vec![Value::string(id)])
}
fn r(id: &str, field: &str) -> f64 {
    find(id)
        .call_method("getBoundingClientRect", vec![])
        .get_property(field)
        .to_number()
}
fn flush() -> &'static str {
    assert!(incremental_layout::flush());
    incremental_layout::last_flush_stats().kind
}
fn setup(width: &str, b: &str, c: &str) -> [u32;3] {
    dom::reset_document();
    jsdom::reset_bridge();
    incremental_layout::invalidate();
    jsdom::set_viewport(640.0, 480.0);
    let body = dom::body_id();
    dom::set_style_property(body, "margin", "0px");
    let sc = add(body, "sc", "240px", "200px", &[("overflow", "hidden")]);
    let a = add(sc, "a", width, "100px", &[]);
    let b = add(sc, "b", "120px", b, &[]);
    let c = add(sc, "c", "100px", c, &[]);
    add(sc, "tail", "100px", "100px", &[]);
    add(body, "viewport-probe", "50%", "1px", &[]);
    add(body, "guard", "16px", "24px", &[("margin-left", "1px")]);
    assert_eq!(incremental_layout::last_flush_stats().kind, "none");
    assert_eq!(flush(), "rebuild");
    [a, b, c]
}
fn read() -> [f64;5] {
    [
        r("a", "width"),
        r("b", "height"),
        r("c", "height"),
        r("tail", "y") - r("sc", "y"),
        find("sc").get_property("scrollHeight").to_number(),
    ]
}
fn fresh(width: &'static str, b: &'static str, c: &'static str) -> [f64;5] {
    std::thread::spawn(move || {
        setup(width, b, c);
        read()
    })
    .join()
    .expect("fresh layout")
}
fn case_direct() {
    let expected = fresh("120px", "140px", "100px");
    assert_eq!(expected, [120.0, 140.0, 100.0, 340.0, 440.0]);
    let [_a, b, _c] = setup("120px", "100px", "100px");
    let start = read();
    assert_eq!(start, [120.0, 100.0, 100.0, 300.0, 400.0]);
    dom::set_style_property(b, "height", "140px");
    let route = flush();
    let after = read();
    assert!(matches!(route, "style-subtree" | "retained"));
    assert_eq!(after, expected);
}
fn case_width(change_others: bool, replay_more: bool) {
    let normal = fresh("120px", "100px", "100px");
    let expected = if change_others {
        fresh("120px", "140px", "130px")
    } else {
        normal
    };
    let [a, b, c] = setup("120px", "100px", "100px");
    assert_eq!(read(), normal);
    dom::set_style_property(a, "width", "96px");
    let first = flush();
    assert_eq!(first, "retained");
    assert_eq!(read(), [96.0, 100.0, 100.0, 300.0, 400.0]);
    if change_others {
        dom::set_style_property(b, "height", "140px");
        dom::set_style_property(c, "height", "130px");
        let route = flush();
        assert_eq!(route, "retained");
        assert_eq!(read(), [96.0, 140.0, 130.0, 370.0, 470.0]);
    }
    dom::set_style_property(a, "width", "120px");
    let restoration = flush();
    let after = read();

    if change_others {
        assert_eq!(restoration, "retained");
        assert_eq!(after, expected);
    } else {
        assert_eq!(restoration, "memo");
        assert_eq!(after, normal);
    }
    if replay_more {
        assert!(!change_others);
        for (next, expected_width) in [("96px", 96.0), ("120px", 120.0)] {
            dom::set_style_property(a, "width", next);
            let route = flush();
            let observed = read();
            assert_eq!(route, "memo");
            assert_eq!(observed, [expected_width, 100.0, 100.0, 300.0, 400.0]);
        }
        return;
    }
    if !change_others {
        // Extend this exact warm sequence only after proving that restoring A
        // at 120 px really replayed a memo and published the correct boxes.
        dom::set_style_property(b, "height", "140px");
        dom::set_style_property(c, "height", "130px");
        let final_route = flush();
        let observed = read();
        let expected = fresh("120px", "140px", "130px");
        assert_eq!(expected, [120.0, 140.0, 130.0, 370.0, 470.0]);

        assert_eq!(final_route, "retained");
        assert_eq!(observed, expected);
    }
}
fn legacy_retained_mode() -> bool {
    std::env::var("W3COS_LAYOUT_NG").as_deref() == Ok("0")
        && std::env::var("W3COS_SUBTREE_RELAYOUT").as_deref() == Ok("0")
}

#[test]
fn fixed_width_height_mutation_updates_follower_and_extent() {
    case_direct();
}

#[test]
fn legacy_memo_replay_does_not_revert_width_on_the_next_retained_edit() {
    if legacy_retained_mode() {
        case_width(false, false);
    }
}

#[test]
fn legacy_memos_do_not_restore_obsolete_sibling_heights() {
    if legacy_retained_mode() {
        case_width(true, false);
    }
}

#[test]
fn legacy_width_alternation_keeps_reusing_memos() {
    if legacy_retained_mode() {
        case_width(false, true);
    }
}

#[test]
fn legacy_memo_replay_after_viewport_roundtrip_keeps_later_layout_current() {
    if !legacy_retained_mode() {
        return;
    }
    let [a, b, c] = setup("104px", "100px", "100px");
    assert_eq!(r("viewport-probe", "width"), 320.0);
    let _ = read();
    for width in ["96px", "120px"] {
        dom::set_style_property(a, "width", width);
        assert_eq!(flush(), "retained");
        let _ = read();
    }
    jsdom::set_viewport(800.0, 480.0);
    assert!(incremental_layout::flush());
    assert_eq!(r("viewport-probe", "width"), 400.0);
    jsdom::set_viewport(640.0, 480.0);
    dom::set_style_property(a, "width", "96px");
    assert_eq!(flush(), "memo");
    assert_eq!(r("viewport-probe", "width"), 320.0);
    assert_eq!(r("a", "width"), 96.0);
    dom::set_style_property(b, "height", "140px");
    dom::set_style_property(c, "height", "130px");
    assert_eq!(flush(), "retained");
    assert_eq!(read(), fresh("96px", "140px", "130px"));
}
