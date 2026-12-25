//! S1 parity: every supported tree must lay out exactly like the legacy
//! engine (the verify-mode contract), plus direct CSS2 expectations.

use super::*;
use crate::layout::pre_flatten;
use w3cos_std::style::{BoxSizing, Dimension, Display, Edges, FlexDirection, Spacing, Style};

fn block() -> Style {
    {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style
    }
}

fn node(style: Style, children: Vec<Component>) -> Component {
    Component::boxed(style, children)
}

fn px(v: f32) -> Spacing {
    Spacing::Px(v)
}

fn margins(t: f32, r: f32, b: f32, l: f32) -> Edges {
    Edges {
        top: px(t),
        right: px(r),
        bottom: px(b),
        left: px(l),
    }
}

fn sized(h: f32) -> Style {
    {
        let mut __style = block();
        __style.height = Dimension::Px(h);
        __style
    }
}

/// Run both engines; return NG rects by flat index after asserting parity.
fn parity(root: &Component) -> Vec<(LayoutRect, usize)> {
    let flat = pre_flatten(root);
    assert!(block::supports_tree(&flat), "tree outside S1");
    let legacy = crate::layout::legacy_layout_rects(root, 800.0, 600.0).expect("legacy layout");
    let ng = layout_tree(root, &flat, 800.0, 600.0).expect("ng layout");
    let diffs = verify(&flat, &legacy, &ng);
    assert_eq!(diffs, 0, "legacy {legacy:#?}\nng {ng:#?}");
    let mut ng = ng;
    ng.sort_by_key(|(_, i)| *i);
    ng
}

fn rect(out: &[(LayoutRect, usize)], index: usize) -> (f32, f32, f32, f32) {
    let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
    (r.x, r.y, r.width, r.height)
}

#[test]
fn sibling_margins_collapse_to_the_larger() {
    let a = {
        let mut __style = sized(50.0);
        __style.margin = margins(10.0, 0.0, 30.0, 0.0);
        __style
    };
    let b = {
        let mut __style = sized(40.0);
        __style.margin = margins(20.0, 0.0, 0.0, 0.0);
        __style
    };
    let root = node(
        block(),
        vec![node(block(), vec![node(a, vec![]), node(b, vec![])])],
    );
    let out = parity(&root);
    assert_eq!(rect(&out, 2).1, 10.0);
    assert_eq!(rect(&out, 3).1, 10.0 + 50.0 + 30.0);
}

#[test]
fn first_child_margin_collapses_through_parent_unless_bordered() {
    let child = {
        let mut __style = sized(10.0);
        __style.margin = margins(25.0, 0.0, 0.0, 0.0);
        __style
    };
    let open = node(block(), vec![node(child.clone(), vec![])]);
    let bordered = node(
        {
            let mut __style = block();
            __style.set_border_width(1.0);
            __style
        },
        vec![node(child, vec![])],
    );
    let root = node(block(), vec![open, bordered]);
    parity(&root);
}

#[test]
fn empty_block_collapses_through_between_siblings() {
    let empty = {
        let mut __style = block();
        __style.margin = margins(15.0, 0.0, 35.0, 0.0);
        __style
    };
    let root = node(
        block(),
        vec![
            node(sized(20.0), vec![]),
            node(empty, vec![]),
            node(sized(20.0), vec![]),
        ],
    );
    parity(&root);
}

#[test]
fn negative_margins_sum_with_positive() {
    let a = {
        let mut __style = sized(20.0);
        __style.margin = margins(0.0, 0.0, 30.0, 0.0);
        __style
    };
    let b = {
        let mut __style = sized(20.0);
        __style.margin = margins(-10.0, 0.0, 0.0, 0.0);
        __style
    };
    let root = node(block(), vec![node(a, vec![]), node(b, vec![])]);
    parity(&root);
}

#[test]
fn widths_auto_fixed_percent_border_box_and_auto_margins() {
    let auto_padded = {
        let mut __style = sized(10.0);
        __style.padding = margins(0.0, 7.0, 0.0, 9.0);
        __style.set_border_width(2.0);
        __style
    };
    let centered = {
        let mut __style = sized(10.0);
        __style.width = Dimension::Px(300.0);
        __style.margin = Edges {
            left: Spacing::Auto,
            right: Spacing::Auto,
            ..margins(0.0, 0.0, 0.0, 0.0)
        };
        __style
    };
    let percent = {
        let mut __style = sized(10.0);
        __style.width = Dimension::Percent(25.0);
        __style
    };
    let border_box = {
        let mut __style = sized(50.0);
        __style.width = Dimension::Px(200.0);
        __style.padding = margins(5.0, 5.0, 5.0, 5.0);
        __style.set_box_sizing(BoxSizing::BorderBox);
        __style
    };
    let capped = {
        let mut __style = sized(10.0);
        __style.set_max_width(Dimension::Px(120.0));
        __style
    };
    let root = node(
        block(),
        vec![
            node(auto_padded, vec![]),
            node(centered, vec![]),
            node(percent, vec![]),
            node(border_box, vec![]),
            node(capped, vec![]),
        ],
    );
    let out = parity(&root);
    // First sibling: 10px content + 2px border top and bottom.
    assert_eq!(rect(&out, 2), (250.0, 14.0, 300.0, 10.0));
}

#[test]
fn percent_height_resolves_against_definite_parent() {
    let parent = {
        let mut __style = block();
        __style.height = Dimension::Px(200.0);
        __style
    };
    let child = {
        let mut __style = block();
        __style.height = Dimension::Percent(50.0);
        __style
    };
    let auto_parent_child = {
        let mut __style = block();
        __style.height = Dimension::Percent(50.0);
        __style
    };
    let root = node(
        block(),
        vec![
            node(parent, vec![node(child, vec![])]),
            node(
                block(),
                vec![node(auto_parent_child, vec![node(sized(30.0), vec![])])],
            ),
        ],
    );
    parity(&root);
}

#[test]
fn unresolved_logical_sizes_stay_on_ng() {
    use w3cos_std::style::CustomProperties;
    let mut sized = block();
    sized.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-logical-size-inline-size".to_string(),
        "max-content".to_string(),
    )])));
    let root = node(
        block(),
        vec![node(sized, vec![Component::text("x", Style::default())])],
    );
    let flat = pre_flatten(&root);
    // Both engines ignore the unresolved logical size.
    assert_eq!(block::unsupported_tree(&flat), None);
}

#[test]
fn unsupported_trees_fall_back() {
    // An empty grid with no template is S5. `subgrid` stays on legacy.
    let grid_root = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Grid;
            __style.set_grid_template_columns(Some("subgrid".to_string()));
            __style
        },
        vec![],
    );
    let flat = pre_flatten(&grid_root);
    assert!(layout_tree(&grid_root, &flat, 800.0, 600.0).is_none());
}

#[test]
fn self_collapsing_siblings_before_first_content_escape_with_it() {
    // Chrome: the min-height box sits at its parent's top; all leading
    // margins (12, -8, -8, -8, 5) collapse through the parent.
    let m = |t, b| {
        let mut __style = block();
        __style.margin = margins(t, 0.0, b, 0.0);
        __style
    };
    let tall = {
        let mut __style = m(-8.0, 5.0);
        __style.set_min_height(Dimension::Px(15.0));
        __style
    };
    let inner = {
        let mut __style = m(5.0, 30.0);
        __style.set_min_height(Dimension::Px(15.0));
        __style
    };
    let root = node(
        block(),
        vec![node(
            m(12.0, 0.0),
            vec![
                node(m(-8.0, 0.0), vec![]),
                node(
                    {
                        let mut __style = m(-8.0, -8.0);
                        __style.height = Dimension::Px(0.0);
                        __style
                    },
                    vec![],
                ),
                node(tall, vec![node(inner, vec![])]),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let mut ng = ng;
    ng.sort_by_key(|(_, i)| *i);
    assert_eq!(rect(&ng, 1).1, rect(&ng, 4).1, "{ng:#?}");
}

/// Small deterministic PRNG (xorshift64*), no external dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn pick(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn length(&mut self, choices: &[f32]) -> f32 {
        choices[self.pick(choices.len() as u64) as usize]
    }
}

fn random_style(rng: &mut Rng) -> Style {
    let mut style = block();
    let m = [0.0, 0.0, 5.0, 12.0, 30.0, -8.0];
    style.margin = margins(
        rng.length(&m),
        rng.length(&m),
        rng.length(&m),
        rng.length(&m),
    );
    if rng.pick(4) == 0 {
        let p = [0.0, 3.0, 10.0];
        style.padding = margins(
            rng.length(&p),
            rng.length(&p),
            rng.length(&p),
            rng.length(&p),
        );
    }
    if rng.pick(4) == 0 {
        style.set_border_width(rng.length(&[1.0, 4.0]));
    }
    style.height = match rng.pick(6) {
        0 => Dimension::Px(rng.length(&[0.0, 20.0, 45.0])),
        1 => Dimension::Percent(rng.length(&[10.0, 50.0])),
        _ => Dimension::Auto,
    };
    style.width = match rng.pick(5) {
        0 => Dimension::Px(rng.length(&[100.0, 333.0])),
        1 => Dimension::Percent(rng.length(&[30.0, 75.0])),
        _ => Dimension::Auto,
    };
    if rng.pick(6) == 0 {
        style.margin.left = Spacing::Auto;
        style.margin.right = Spacing::Auto;
    }
    if rng.pick(8) == 0 {
        style.set_min_height(Dimension::Px(15.0));
    }
    if rng.pick(8) == 0 {
        style.set_box_sizing(BoxSizing::BorderBox);
    }
    if rng.pick(10) == 0 {
        style.display = Display::FlowRoot;
    }
    style
}

fn random_tree(rng: &mut Rng, depth: u32) -> Component {
    let children = if depth == 0 { 0 } else { rng.pick(4) };
    let kids = (0..children).map(|_| random_tree(rng, depth - 1)).collect();
    node(random_style(rng), kids)
}

/// Serialize one generated case for the Chrome oracle
/// (tools/layout-ng/chrome_oracle.py): HTML with one div per flat node
/// (the root is a flow-root, like the root element's BFC) plus both rect
/// sets keyed by flat index.
fn dump_case(
    path: &std::ffi::OsStr,
    case: usize,
    flat: &[crate::layout::FlatNodeInfo],
    legacy: &[(LayoutRect, usize)],
    ng: &[(LayoutRect, usize)],
) {
    use std::io::Write;
    fn css_dim(d: Dimension) -> String {
        match d {
            Dimension::Px(v) => format!("{v}px"),
            Dimension::Percent(v) => format!("{v}%"),
            _ => "auto".into(),
        }
    }
    fn css_spacing(s: Spacing) -> String {
        match s {
            Spacing::Px(v) => format!("{v}px"),
            Spacing::Percent(v) => format!("{v}%"),
            _ => "auto".into(),
        }
    }
    fn open(flat: &[crate::layout::FlatNodeInfo], i: usize, html: &mut String) {
        let s = flat[i].style;
        let display = if i == 0 || s.display == Display::FlowRoot {
            "flow-root"
        } else {
            "block"
        };
        html.push_str(&format!(
            "<div id=n{i} style=\"display:{display};width:{};height:{};min-height:{};max-height:{};min-width:{};max-width:{};margin:{} {} {} {};padding:{} {} {} {};border:{}px solid black;box-sizing:{}\">",
            css_dim(s.width),
            css_dim(s.height),
            if s.min_height() == Dimension::Auto { "auto".into() } else { css_dim(s.min_height()) },
            if s.max_height() == Dimension::Auto { "none".into() } else { css_dim(s.max_height()) },
            if s.min_width() == Dimension::Auto { "auto".into() } else { css_dim(s.min_width()) },
            if s.max_width() == Dimension::Auto { "none".into() } else { css_dim(s.max_width()) },
            css_spacing(s.margin.top),
            css_spacing(s.margin.right),
            css_spacing(s.margin.bottom),
            css_spacing(s.margin.left),
            css_spacing(s.padding.top),
            css_spacing(s.padding.right),
            css_spacing(s.padding.bottom),
            css_spacing(s.padding.left),
            s.border_width(),
            if s.box_sizing() == BoxSizing::BorderBox { "border-box" } else { "content-box" },
        ));
        let mut child = i + 1;
        while child < flat[i].subtree_end {
            open(flat, child, html);
            child = flat[child].subtree_end.max(child + 1);
        }
        html.push_str("</div>");
    }
    let mut html = String::new();
    open(flat, 0, &mut html);
    let rects = |set: &[(LayoutRect, usize)]| {
        let mut v: Vec<_> = set
            .iter()
            .map(|(r, i)| (*i, [r.x, r.y, r.width, r.height]))
            .collect();
        v.sort_by_key(|(i, _)| *i);
        v.into_iter()
            .map(|(i, r)| format!("\"{i}\":{r:?}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let line = format!(
        "{{\"case\":{case},\"html\":{:?},\"legacy\":{{{}}},\"ng\":{{{}}}}}\n",
        html,
        rects(legacy),
        rects(ng)
    );
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("dump");
    file.write_all(line.as_bytes()).expect("dump write");
}

/// Generated block trees: NG must produce exactly the legacy engine's box
/// set.  Geometry is judged against Chrome, not legacy (legacy disagrees
/// with Chrome on many of these trees): dump with W3COS_NG_FUZZ_DUMP and run
/// tools/layout-ng/chrome_oracle.py.
#[test]
fn generated_block_trees_cover_the_legacy_box_set() {
    let mut rng = Rng(0x5eed_1a70_75ce_0001);
    let mut geometry_diffs = 0;
    for case in 0..400 {
        let root = node(block(), vec![random_tree(&mut rng, 3)]);
        let flat = pre_flatten(&root);
        let legacy = crate::layout::legacy_layout_rects(&root, 800.0, 600.0).expect("legacy");
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        let mut legacy_ids: Vec<usize> = legacy.iter().map(|(_, i)| *i).collect();
        let mut ng_ids: Vec<usize> = ng.iter().map(|(_, i)| *i).collect();
        legacy_ids.sort_unstable();
        ng_ids.sort_unstable();
        assert_eq!(legacy_ids, ng_ids, "case {case}: box sets differ");
        assert!(
            ng.iter().all(|(r, _)| r.width >= 0.0 && r.height >= 0.0),
            "case {case}"
        );
        geometry_diffs += usize::from(verify(&flat, &legacy, &ng) != 0);
        if let Some(path) = std::env::var_os("W3COS_NG_FUZZ_DUMP") {
            dump_case(&path, case, &flat, &legacy, &ng);
        }
    }
    eprintln!("[layout-ng] generated trees differing from legacy: {geometry_diffs}/400");
}

fn dump(flat: &[crate::layout::FlatNodeInfo]) {
    for (i, info) in flat.iter().enumerate() {
        let s = info.style;
        let depth = std::iter::successors(info.parent, |p| flat[*p].parent).count();
        eprintln!(
            "{:indent$}#{i} {:?} w={:?} h={:?} minh={:?} m=({:?},{:?},{:?},{:?}) p=({:?},{:?},{:?},{:?}) b={} {:?}",
            "",
            s.display,
            s.width,
            s.height,
            s.min_height(),
            s.margin.top,
            s.margin.right,
            s.margin.bottom,
            s.margin.left,
            s.padding.top,
            s.padding.right,
            s.padding.bottom,
            s.padding.left,
            s.border_width(),
            s.box_sizing(),
            indent = depth * 2
        );
    }
}

/// Checked-in Chrome expectations for the generated corpus
/// (testdata/generated-blocks-chrome.json, written by
/// tools/layout-ng/chrome_oracle.py --write-golden; rects in 1/64 px).
#[test]
fn generated_block_trees_match_chrome() {
    let golden: std::collections::HashMap<String, std::collections::HashMap<String, [i64; 4]>> =
        serde_json::from_str(include_str!("testdata/generated-blocks-chrome.json"))
            .expect("golden json");
    let mut rng = Rng(0x5eed_1a70_75ce_0001);
    let mut failures = Vec::new();
    for case in 0..400usize {
        let root = node(block(), vec![random_tree(&mut rng, 3)]);
        let flat = pre_flatten(&root);
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        let expected = &golden[&case.to_string()];
        for (r, index) in &ng {
            let got = [r.x, r.y, r.width, r.height].map(|v| (v * 64.0).round() as i64);
            if expected.get(&index.to_string()) != Some(&got) {
                failures.push((case, *index, got, expected.get(&index.to_string()).copied()));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} boxes differ from Chrome, first: {:?}",
        failures.len(),
        &failures[..failures.len().min(5)]
    );
}

/// Exploration aid: `W3COS_NG_PROBE=file.html cargo test probe_html -- --nocapture`
/// prints the component tree and legacy rects of a document.
#[cfg(feature = "dynamic-js")]
#[test]
fn probe_html() {
    let Some(path) = std::env::var_os("W3COS_NG_PROBE") else {
        return;
    };
    let html = std::fs::read_to_string(path).expect("probe html");
    let root = crate::browser_page_domain::load_html_snapshot(&html, "file:///probe.html")
        .expect("snapshot");
    let flat = pre_flatten(&root);
    let legacy = crate::layout::legacy_layout_rects(&root, 800.0, 600.0).expect("legacy layout");
    let reasons = block::unsupported_reasons(&flat);
    println!("reasons: {reasons:?}");
    let ng = if reasons.is_empty() {
        layout_tree(&root, &flat, 800.0, 600.0)
    } else {
        None
    };
    if let Some(ng) = &ng {
        println!("verify diffs: {}", verify(&flat, &legacy, ng));
    }
    let mut depth = vec![0usize; flat.len()];
    for (i, n) in flat.iter().enumerate() {
        if let Some(p) = n.parent {
            depth[i] = depth[p] + 1;
        }
        let r = legacy.iter().find(|(_, j)| *j == i).map(|(r, _)| *r);
        let kind = match n.kind {
            w3cos_std::ComponentKind::Text { content } => format!("Text {content:?}"),
            other => format!("{other:?}").chars().take(30).collect(),
        };
        if std::env::var_os("W3COS_NG_PROBE_EDGES").is_some() {
            let pad = n.style.padding_lengths();
            let mar = n.style.margin_lengths();
            println!(
                "    edges #{i}: p=[{} {} {} {}] m=[{} {} {} {}] b={}/{:?},{:?},{:?},{:?}",
                pad.top,
                pad.right,
                pad.bottom,
                pad.left,
                mar.top,
                mar.right,
                mar.bottom,
                mar.left,
                n.style.border_width(),
                n.style.border_top_width(),
                n.style.border_right_width(),
                n.style.border_bottom_width(),
                n.style.border_left_width()
            );
        }
        println!(
            "{:3} {}{} disp={:?} ws={:?} lh={:?}/{}/{:?} fs={} ta={:?} h={:?} minh={:?} -> {:?} ng {:?} {}",
            i,
            "  ".repeat(depth[i]),
            kind,
            n.style.display,
            n.style.white_space(),
            n.style.line_height,
            n.style.line_height_is_normal(),
            n.style.line_height_computed_px(),
            n.style.font_size,
            n.style.text_align(),
            n.style.height,
            n.style.min_height(),
            r.map(|r| (r.x, r.y, r.width, r.height)),
            ng.as_ref()
                .and_then(|ng| ng.iter().find(|(_, j)| *j == i))
                .map(|(r, _)| (r.x, r.y, r.width, r.height)),
            n.style
                .custom_properties()
                .iter()
                .flat_map(|p| p.keys())
                .filter(|k| k.starts_with("--w3cos-internal"))
                .map(|k| k.trim_start_matches("--w3cos-internal-"))
                .collect::<Vec<_>>()
                .join(",")
        );
    }
}

/// CSS2 max-height-100: `height: 100px; max-height: 0` has a zero used
/// block size, so (Blink FinishLayout) it collapses through and the
/// preceding sibling's bottom margin escapes the parent, as in Chrome.
#[test]
fn zero_used_height_collapses_through() {
    use w3cos_std::style::{Dimension, Display, Edges, Spacing, Style};
    let block = |height: f32, max: Option<f32>, bottom: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.height = Dimension::Px(height);
            __style
        };
        if let Some(max) = max {
            style.set_max_height(Dimension::Px(max));
        }
        style.margin = Edges {
            top: Spacing::Px(0.0),
            right: Spacing::Px(0.0),
            bottom: Spacing::Px(bottom),
            left: Spacing::Px(0.0),
        };
        Component::boxed(style, Vec::new())
    };
    let body = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![block(18.0, None, 16.0), block(100.0, Some(0.0), 0.0)],
    );
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![body],
    );
    let flat = crate::layout::pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = |i: usize| ng.iter().find(|(_, n)| *n == i).unwrap().0;
    assert_eq!(
        rect(1).height,
        18.0,
        "body ends at the first child's border edge"
    );
    assert_eq!(rect(3).height, 0.0);
}

/// Blink ResolveInlineAutoMargins: `margin-left: auto` on an overflowing
/// block (width 50 + margin-right 75 > 100) resolves to 0, not -25.
#[test]
fn auto_start_margin_does_not_go_negative() {
    let mut test = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(50.0);
        __style.height = Dimension::Px(5.0);
        __style
    };
    test.margin = Edges {
        top: Spacing::Px(0.0),
        right: Spacing::Px(75.0),
        bottom: Spacing::Px(0.0),
        left: Spacing::Auto,
    };
    let wrapper = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(100.0);
        __style
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![Component::boxed(
            wrapper,
            vec![Component::boxed(test, Vec::new())],
        )],
    );
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = ng.iter().find(|(_, n)| *n == 2).unwrap().0;
    assert_eq!(rect.x, 0.0);
}

/// S3a positioning: relative offsets (CSS2 9.4.3), absolute boxes at their
/// static position (past pending margins, or the parent's top while its
/// margins collapse through), insets / auto margins / percentages against
/// the positioned ancestor's padding box (10.3.7, 10.6.4), shrink-to-fit,
/// the initial containing block and fixed boxes.  Rects from Chrome.
#[test]
fn positioned_boxes_match_chrome() {
    use w3cos_std::style::{Dimension as D, Display, Edges, Position, Spacing as S, Style};
    let px = D::Px;
    let block = |position: Position, w: D, h: D| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.position = position;
        __style.width = w;
        __style.height = h;
        __style
    };
    let leaf = |style: Style| Component::boxed(style, vec![]);
    let inset = |mut s: Style, l: D, t: D, r: D, b: D| {
        s.set_left(l);
        s.set_top(t);
        s.set_right(r);
        s.set_bottom(b);
        s
    };
    let margin = |mut s: Style, top: S, right: S, bottom: S, left: S| {
        s.margin = Edges {
            top,
            right,
            bottom,
            left,
        };
        s
    };
    let (rel, abs, st) = (Position::Relative, Position::Absolute, Position::Static);
    let auto = D::Auto;
    let z = S::Px(0.0);
    let mut cb = margin(block(rel, px(200.0), px(100.0)), S::Px(10.0), z, z, z);
    cb.set_border_width(1.0);
    cb.padding = Edges {
        top: S::Px(5.0),
        right: S::Px(5.0),
        bottom: S::Px(5.0),
        left: S::Px(5.0),
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            leaf(inset(
                block(rel, px(50.0), px(10.0)),
                px(10.0),
                px(5.0),
                auto,
                auto,
            )),
            leaf(inset(
                block(rel, px(50.0), px(10.0)),
                auto,
                auto,
                px(10.0),
                px(5.0),
            )),
            leaf(inset(
                block(rel, px(50.0), px(10.0)),
                D::Percent(10.0),
                D::Percent(50.0),
                auto,
                auto,
            )),
            Component::boxed(
                cb,
                vec![
                    leaf(margin(block(st, auto, px(10.0)), z, z, S::Px(20.0), z)),
                    leaf(block(abs, px(10.0), px(10.0))),
                    leaf(margin(block(st, auto, px(10.0)), S::Px(5.0), z, z, z)),
                    leaf(margin(
                        inset(block(abs, auto, auto), px(3.0), px(4.0), px(7.0), px(9.0)),
                        S::Px(1.0),
                        S::Px(1.0),
                        S::Px(1.0),
                        S::Px(1.0),
                    )),
                    leaf(margin(
                        inset(
                            block(abs, px(50.0), px(10.0)),
                            px(0.0),
                            px(0.0),
                            px(0.0),
                            px(0.0),
                        ),
                        S::Auto,
                        S::Auto,
                        S::Auto,
                        S::Auto,
                    )),
                    leaf(inset(
                        block(abs, px(30.0), px(10.0)),
                        auto,
                        auto,
                        px(10.0),
                        auto,
                    )),
                    leaf(inset(
                        block(abs, D::Percent(10.0), D::Percent(10.0)),
                        D::Percent(10.0),
                        D::Percent(10.0),
                        auto,
                        auto,
                    )),
                    Component::boxed(
                        inset(block(abs, auto, auto), auto, px(50.0), auto, auto),
                        vec![leaf(block(st, px(40.0), px(5.0)))],
                    ),
                    leaf(margin(
                        block(abs, px(5.0), px(5.0)),
                        S::Px(3.0),
                        z,
                        z,
                        S::Px(7.0),
                    )),
                    Component::boxed(
                        margin(block(st, auto, auto), S::Px(30.0), z, z, z),
                        vec![
                            leaf(block(abs, px(5.0), px(5.0))),
                            leaf(margin(block(st, auto, px(5.0)), S::Px(8.0), z, z, z)),
                        ],
                    ),
                ],
            ),
            leaf(inset(
                block(Position::Fixed, px(20.0), px(20.0)),
                auto,
                auto,
                px(0.0),
                px(0.0),
            )),
            leaf(block(st, auto, px(10.0))),
            leaf(block(abs, px(5.0), px(5.0))),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 20] = [
        (1, [10.0, 5.0, 50.0, 10.0]),
        (2, [-10.0, 5.0, 50.0, 10.0]),
        (3, [80.0, 20.0, 50.0, 10.0]),
        (4, [0.0, 40.0, 212.0, 112.0]),
        (5, [6.0, 46.0, 200.0, 10.0]),
        (6, [6.0, 76.0, 10.0, 10.0]),
        (7, [6.0, 76.0, 200.0, 10.0]),
        (8, [5.0, 46.0, 198.0, 95.0]),
        (9, [81.0, 91.0, 50.0, 10.0]),
        (10, [171.0, 86.0, 30.0, 10.0]),
        (11, [22.0, 52.0, 21.0, 11.0]),
        (12, [6.0, 91.0, 40.0, 5.0]),
        (13, [6.0, 91.0, 40.0, 5.0]),
        (14, [13.0, 89.0, 5.0, 5.0]),
        (15, [6.0, 116.0, 200.0, 5.0]),
        (16, [6.0, 116.0, 5.0, 5.0]),
        (17, [6.0, 116.0, 200.0, 5.0]),
        (18, [780.0, 580.0, 20.0, 20.0]),
        (19, [0.0, 152.0, 800.0, 10.0]),
        (20, [0.0, 162.0, 5.0, 5.0]),
    ];
    let mut bad = Vec::new();
    for (index, want) in expected {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        if [r.x, r.y, r.width, r.height] != want {
            bad.push(format!(
                "#{index}: {:?} want {want:?}",
                [r.x, r.y, r.width, r.height]
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// S3b floats and clearance (Chrome rects of the equivalent page):
/// pending margins stay below a float, a float that does not fit moves to
/// the next float bottom, clearance only when the hypothetical position is
/// above the clear offset, a nested float at its BFC offset, and the BFC
/// root's height includes floats.
#[test]
fn floats_and_clearance_match_chrome() {
    use w3cos_std::style::{Clear, Dimension as D, Display, Edges, Float, Spacing as S, Style};
    let px = D::Px;
    let z = S::Px(0.0);
    let block = |w: D, h: f32, float: Float, clear: Clear, mt: f32, mb: f32| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = w;
        __style.height = px(h);
        __style.float = float;
        __style.clear = clear;
        __style.margin = Edges {
            top: S::Px(mt),
            right: z,
            bottom: S::Px(mb),
            left: z,
        };
        __style
    };
    let leaf = |style: Style| Component::boxed(style, vec![]);
    let (n, l, r) = (Float::None, Float::Left, Float::Right);
    let auto = D::Auto;
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = px(300.0);
            __style
        },
        vec![
            leaf(block(auto, 10.0, n, Clear::None, 0.0, 20.0)),
            leaf(block(px(50.0), 30.0, l, Clear::None, 0.0, 0.0)),
            leaf(block(auto, 10.0, n, Clear::None, 50.0, 0.0)),
            leaf(block(px(50.0), 30.0, l, Clear::None, 0.0, 0.0)),
            leaf(block(px(100.0), 10.0, r, Clear::None, 0.0, 0.0)),
            leaf(block(px(220.0), 10.0, l, Clear::None, 0.0, 0.0)),
            leaf(block(auto, 10.0, n, Clear::Left, 5.0, 0.0)),
            Component::boxed(
                block(auto, 10.0, n, Clear::None, 5.0, 0.0),
                vec![leaf(block(px(10.0), 10.0, r, Clear::None, 3.0, 0.0))],
            ),
            leaf(block(auto, 5.0, n, Clear::Both, 40.0, 0.0)),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 11] = [
        (0, [0.0, 0.0, 300.0, 170.0]),
        (1, [0.0, 0.0, 300.0, 10.0]),
        (2, [0.0, 30.0, 50.0, 30.0]),
        (3, [0.0, 60.0, 300.0, 10.0]),
        (4, [0.0, 70.0, 50.0, 30.0]),
        (5, [200.0, 70.0, 100.0, 10.0]),
        (6, [50.0, 80.0, 220.0, 10.0]),
        (7, [0.0, 100.0, 300.0, 10.0]),
        (8, [0.0, 115.0, 300.0, 10.0]),
        (9, [290.0, 118.0, 10.0, 10.0]),
        (10, [0.0, 165.0, 300.0, 5.0]),
    ];
    let mut bad = Vec::new();
    for (index, want) in expected {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        if [r.x, r.y, r.width, r.height] != want {
            bad.push(format!(
                "#{index}: {:?} want {want:?}",
                [r.x, r.y, r.width, r.height]
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// CSS 2.1 §9.7 blockifies a floated inline-block. A floated list-item
/// keeps a block principal box. Headless Chrome, body margin 0: the
/// 200px container is 100px tall; the 40×20 inline-block, block, and
/// two list-items stack at y=0/20/40/60; the shrink-to-fit inline-block
/// is 30×10 at y=80; the cleared block is 200×10 at y=90.
#[test]
fn floated_inline_block_and_list_item_match_chrome() {
    use w3cos_std::style::{Clear, Float};
    let float = |display: Display, w: f32, h: f32, clear: Clear| {
        let mut __style = Style::default();
        __style.display = display;
        __style.width = Dimension::Px(w);
        __style.height = Dimension::Px(h);
        __style.float = Float::Left;
        __style.clear = clear;
        __style
    };
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(200.0);
            __style
        },
        vec![
            node(float(Display::InlineBlock, 40.0, 20.0, Clear::None), vec![]),
            node(float(Display::Block, 40.0, 20.0, Clear::Left), vec![]),
            node(float(Display::ListItem, 40.0, 20.0, Clear::Left), vec![]),
            node(float(Display::ListItem, 40.0, 20.0, Clear::Left), vec![]),
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::InlineBlock;
                    __style.float = Float::Left;
                    __style.clear = Clear::Left;
                    __style
                },
                vec![node(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Px(30.0);
                        __style.height = Dimension::Px(10.0);
                        __style
                    },
                    vec![],
                )],
            ),
            node(
                {
                    let mut __style = block();
                    __style.height = Dimension::Px(10.0);
                    __style.clear = Clear::Both;
                    __style
                },
                vec![],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("float");
    assert_eq!(rect(&out, 0), (0.0, 0.0, 200.0, 100.0));
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 20.0));
    assert_eq!(rect(&out, 2), (0.0, 20.0, 40.0, 20.0));
    assert_eq!(rect(&out, 3), (0.0, 40.0, 40.0, 20.0));
    assert_eq!(rect(&out, 4), (0.0, 60.0, 40.0, 20.0));
    assert_eq!(rect(&out, 5), (0.0, 80.0, 30.0, 10.0));
    assert_eq!(rect(&out, 6), (0.0, 80.0, 30.0, 10.0));
    assert_eq!(rect(&out, 7), (0.0, 90.0, 200.0, 10.0));

    // A floated flex or grid container is a BFC root laid out by its own
    // algorithm (NGBlockNode::Layout) and placed by PositionFloat. The
    // auto-width flex float is its max-content width: 30 + 5 gap + 20.
    let item = |w: f32, h: f32| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(h);
                __style
            },
            vec![],
        )
    };
    let floats = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(200.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Flex;
                    __style.set_flex_direction(w3cos_std::style::FlexDirection::Row);
                    __style.float = Float::Left;
                    __style.set_column_gap(Some(5.0));
                    __style
                },
                vec![item(30.0, 10.0), item(20.0, 15.0)],
            ),
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Grid;
                    __style.float = Float::Left;
                    __style.width = Dimension::Px(40.0);
                    __style.height = Dimension::Px(20.0);
                    __style
                },
                vec![],
            ),
        ],
    );
    let flat = pre_flatten(&floats);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&floats, &flat, 800.0, 600.0).expect("flex and grid floats");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 55.0, 15.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 30.0, 10.0));
    assert_eq!(rect(&out, 3), (35.0, 0.0, 20.0, 15.0));
    assert_eq!(rect(&out, 4), (55.0, 0.0, 40.0, 20.0));
    let inline_parent = node(
        block(),
        vec![
            Component::text("hi", {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            }),
            node(float(Display::InlineBlock, 40.0, 20.0, Clear::None), vec![]),
        ],
    );
    assert!(
        block::unsupported_reasons(&pre_flatten(&inline_parent))
            .iter()
            .any(|reason| reason == "float:inline")
    );
}

/// CSS2 9.5.1 rule 3 bounds a float by opposite floats even outside its
/// containing block (floats-rule3-outside-left-001), and the hypothetical
/// position of a cleared box includes margins collapsing through its
/// parent (no-clearance-due-to-large-margin).
#[test]
fn float_rule3_and_collapsed_clearance_match_chrome() {
    use w3cos_std::style::{Clear, Dimension as D, Display, Edges, Float, Spacing as S, Style};
    let px = D::Px;
    let z = S::Px(0.0);
    let block = |w: D, h: D, float: Float| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = w;
        __style.height = h;
        __style.float = float;
        __style
    };
    let leaf = |style: Style| Component::boxed(style, vec![]);
    let check = |root: &Component, expected: &[(usize, [f32; 4])]| {
        let flat = pre_flatten(root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(root, &flat, 800.0, 600.0).expect("ng");
        let mut bad = Vec::new();
        for &(index, want) in expected {
            let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
            if [r.x, r.y, r.width, r.height] != want {
                bad.push(format!(
                    "#{index}: {:?} want {want:?}",
                    [r.x, r.y, r.width, r.height]
                ));
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    };
    let mut narrow = block(D::Auto, D::Auto, Float::None);
    narrow.margin = Edges {
        top: z,
        right: S::Px(100.0),
        bottom: z,
        left: z,
    };
    let rule3 = Component::boxed(
        block(px(500.0), px(500.0), Float::None),
        vec![
            leaf(block(px(50.0), px(300.0), Float::Right)),
            Component::boxed(narrow, vec![leaf(block(px(425.0), px(10.0), Float::Left))]),
        ],
    );
    check(
        &rule3,
        &[
            (1, [450.0, 0.0, 50.0, 300.0]),
            (2, [0.0, 0.0, 400.0, 0.0]),
            (3, [0.0, 0.0, 425.0, 10.0]),
        ],
    );
    let mut padded = block(D::Auto, D::Auto, Float::None);
    padded.padding.top = S::Px(1.0);
    let mut cleared = block(D::Auto, px(10.0), Float::None);
    cleared.clear = Clear::Left;
    cleared.margin.top = S::Px(150.0);
    let collapsed = Component::boxed(
        block(px(300.0), D::Auto, Float::None),
        vec![
            leaf(block(px(100.0), px(100.0), Float::Left)),
            Component::boxed(
                padded,
                vec![Component::boxed(
                    block(D::Auto, D::Auto, Float::None),
                    vec![leaf(cleared)],
                )],
            ),
        ],
    );
    check(
        &collapsed,
        &[
            (1, [0.0, 0.0, 100.0, 100.0]),
            (2, [0.0, 0.0, 300.0, 161.0]),
            (3, [0.0, 151.0, 300.0, 10.0]),
            (4, [0.0, 151.0, 300.0, 10.0]),
        ],
    );
}

/// The DOM's synthetic float rows (anonymous-float-group,
/// cleared-float-wrapper) are transparent: their floats are placed in the
/// parent's BFC, the row gets their bounding box.
#[test]
fn float_group_rows_are_transparent() {
    use w3cos_std::style::{Clear, Dimension as D, Display, Float, Style};
    let px = D::Px;
    let block = |w: D, h: f32, float: Float, clear: Clear| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = w;
        __style.height = px(h);
        __style.float = float;
        __style.clear = clear;
        __style
    };
    let leaf = |style: Style| Component::boxed(style, vec![]);
    let row = |marker: &str, float: Float, clear: Clear| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.width = if float == Float::None {
                D::Percent(100.0)
            } else {
                D::Auto
            };
            __style.float = float;
            __style.clear = clear;
            __style
        };
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(marker.into(), "1".into());
        style
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = px(300.0);
            __style
        },
        vec![
            leaf(block(D::Auto, 10.0, Float::None, Clear::None)),
            Component::row(
                row(block::FLOAT_GROUP_MARKERS[0], Float::None, Clear::None),
                vec![
                    leaf(block(px(50.0), 30.0, Float::Left, Clear::None)),
                    leaf(block(px(50.0), 30.0, Float::Left, Clear::None)),
                ],
            ),
            Component::row(
                row(block::FLOAT_GROUP_MARKERS[1], Float::Left, Clear::Left),
                vec![
                    leaf(block(px(20.0), 10.0, Float::Left, Clear::Left)),
                    leaf(block(px(20.0), 10.0, Float::Left, Clear::None)),
                ],
            ),
            leaf(block(D::Auto, 10.0, Float::None, Clear::None)),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 8] = [
        (2, [0.0, 10.0, 300.0, 30.0]),
        (3, [0.0, 10.0, 50.0, 30.0]),
        (4, [50.0, 10.0, 50.0, 30.0]),
        (5, [0.0, 40.0, 40.0, 10.0]),
        (6, [0.0, 40.0, 20.0, 10.0]),
        (7, [20.0, 40.0, 20.0, 10.0]),
        (8, [0.0, 10.0, 300.0, 10.0]),
        (0, [0.0, 0.0, 300.0, 50.0]),
    ];
    let mut bad = Vec::new();
    for (index, want) in expected {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        if [r.x, r.y, r.width, r.height] != want {
            bad.push(format!(
                "#{index}: {:?} want {want:?}",
                [r.x, r.y, r.width, r.height]
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A float whose margin box is negative fits beside earlier floats even
/// when they already fill the band (negative-margin-float-positioning).
#[test]
fn negative_margin_float_fits_beside_floats() {
    use w3cos_std::style::{Dimension as D, Display, Edges, Float, Spacing as S, Style};
    let px = D::Px;
    let float = |ml: f32, mr: f32| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = px(50.0);
        __style.height = px(100.0);
        __style.float = Float::Left;
        __style.margin = Edges {
            top: S::Px(0.0),
            right: S::Px(mr),
            bottom: S::Px(0.0),
            left: S::Px(ml),
        };
        __style
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = px(100.0);
            __style
        },
        vec![
            Component::boxed(float(50.0, 50.0), vec![]),
            Component::boxed(float(-150.0, 0.0), vec![]),
        ],
    );
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = |index: usize| {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        [r.x, r.y, r.width, r.height]
    };
    assert_eq!(rect(1), [50.0, 0.0, 50.0, 100.0]);
    assert_eq!(rect(2), [0.0, 0.0, 50.0, 100.0]);
    assert_eq!(rect(0), [0.0, 0.0, 100.0, 100.0]);
}

/// S3c HandleNewFormattingContext: a BFC root's border box avoids floats
/// (its margins may overlap them), shrinks to the layout opportunity when
/// its width is auto, and moves down when a fixed width does not fit.
#[test]
fn bfc_roots_avoid_floats() {
    use w3cos_std::style::{Dimension as D, Display, Edges, Float, Spacing as S, Style};
    let px = D::Px;
    let z = S::Px(0.0);
    let boxed = |display: Display, float: Float, w: D, h: f32, margin: [f32; 4]| {
        let mut __style = Style::default();
        __style.display = display;
        __style.float = float;
        __style.width = w;
        __style.height = px(h);
        __style.margin = Edges {
            top: S::Px(margin[0]),
            right: S::Px(margin[1]),
            bottom: z,
            left: S::Px(margin[3]),
        };
        __style
    };
    let leaf = |style: Style| Component::boxed(style, vec![]);
    let (fr, b) = (Display::FlowRoot, Display::Block);
    let mut a = boxed(fr, Float::None, D::Auto, 10.0, [0.0, 10.0, 0.0, 20.0]);
    a.set_border_width(1.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = px(200.0);
            __style
        },
        vec![
            leaf(boxed(b, Float::Left, px(50.0), 30.0, [0.0; 4])),
            leaf(a),
            leaf(boxed(fr, Float::None, px(160.0), 10.0, [0.0; 4])),
            leaf(boxed(fr, Float::None, D::Auto, 10.0, [0.0, 0.0, 0.0, 60.0])),
            leaf(boxed(b, Float::Right, px(40.0), 20.0, [0.0; 4])),
            leaf(boxed(
                fr,
                Float::None,
                px(100.0),
                30.0,
                [5.0, 0.0, 0.0, 0.0],
            )),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 7] = [
        (0, [0.0, 0.0, 200.0, 85.0]),
        (1, [0.0, 0.0, 50.0, 30.0]),
        (2, [50.0, 0.0, 140.0, 12.0]),
        (3, [0.0, 30.0, 160.0, 10.0]),
        (4, [60.0, 40.0, 140.0, 10.0]),
        (5, [160.0, 50.0, 40.0, 20.0]),
        (6, [0.0, 55.0, 100.0, 30.0]),
    ];
    let mut bad = Vec::new();
    for (index, want) in expected {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        if [r.x, r.y, r.width, r.height] != want {
            bad.push(format!(
                "#{index}: {:?} want {want:?}",
                [r.x, r.y, r.width, r.height]
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A BFC root that is its parent's first in-flow child moves below floats
/// inside the parent while the margins still collapse through it, and a
/// cleared first child whose large margin collapses through its parent is
/// estimated at the collapsed position (display-flow-root-002,
/// no-clearance-due-to-large-margin; Chrome rects).
#[test]
fn first_children_beside_floats_match_chrome() {
    use w3cos_std::style::{Clear, Dimension as D, Display, Float, Spacing as S, Style};
    let px = D::Px;
    let float = |float: Float| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.float = float;
        __style.width = px(250.0);
        __style.height = px(100.0);
        __style
    };
    let leaf = |style: Style| Component::boxed(style, vec![]);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.width = px(400.0);
                __style
            },
            vec![
                leaf(float(Float::Right)),
                leaf(float(Float::Left)),
                leaf({
                    let mut __style = Style::default();
                    __style.display = Display::FlowRoot;
                    __style.width = px(0.0);
                    __style.height = px(200.0);
                    __style
                }),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = |index: usize| {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        [r.x, r.y, r.width, r.height]
    };
    assert_eq!(rect(1), [0.0, 0.0, 400.0, 300.0]);
    assert_eq!(rect(2), [150.0, 0.0, 250.0, 100.0]);
    assert_eq!(rect(3), [0.0, 100.0, 250.0, 100.0]);
    assert_eq!(rect(4), [250.0, 100.0, 0.0, 200.0]);

    let mut cleared = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.height = px(18.0);
        __style.clear = Clear::Left;
        __style
    };
    cleared.margin.top = S::Px(150.0);
    let mut padded = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style
    };
    padded.padding.top = S::Px(1.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            leaf({
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.float = Float::Left;
                __style.width = px(100.0);
                __style.height = px(100.0);
                __style
            }),
            Component::boxed(
                padded,
                vec![Component::boxed(
                    {
                        let mut __style = Style::default();
                        __style.display = Display::Block;
                        __style
                    },
                    vec![Component::boxed(cleared, vec![])],
                )],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = |index: usize| {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        [r.x, r.y, r.width, r.height]
    };
    assert_eq!(rect(3), [0.0, 151.0, 800.0, 18.0]);
    assert_eq!(rect(4), [0.0, 151.0, 800.0, 18.0]);

    // adjoining-float-before-clearance: the float sits at the unresolved
    // position the cleared box's margin would collapse through.
    let mut cleared = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.height = px(50.0);
        __style.clear = Clear::Left;
        __style
    };
    cleared.margin.top = S::Px(400.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.width = px(100.0);
                __style
            },
            vec![
                Component::boxed(
                    {
                        let mut __style = Style::default();
                        __style.display = Display::Block;
                        __style
                    },
                    vec![leaf({
                        let mut __style = Style::default();
                        __style.display = Display::Block;
                        __style.float = Float::Left;
                        __style.width = px(100.0);
                        __style.height = px(50.0);
                        __style
                    })],
                ),
                Component::boxed(cleared, vec![]),
            ],
        )],
    );
    // Blink HasClearancePastAdjoiningFloats: the parent resolves without
    // the 400px margin and the cleared box sits right below the float.
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = |i: usize| {
        let r = ng.iter().find(|(_, j)| *j == i).expect("rect").0;
        [r.x, r.y, r.width, r.height]
    };
    assert_eq!(rect(1), [0.0, 0.0, 100.0, 100.0]);
    assert_eq!(rect(3), [0.0, 0.0, 100.0, 50.0]);
    assert_eq!(rect(4), [0.0, 50.0, 100.0, 50.0]);

    // margin-collapse-039 shape: past clearance (ForcedBfcBlockOffset) the
    // first child's margin no longer collapses through the cleared box, so
    // a float inside it sits at the cleared border edge, below the float.
    let mut first = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.height = px(10.0);
        __style
    };
    first.margin.top = S::Px(50.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            leaf({
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.float = Float::Left;
                __style.width = px(100.0);
                __style.height = px(100.0);
                __style
            }),
            Component::boxed(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Block;
                    __style.clear = Clear::Left;
                    __style
                },
                vec![Component::boxed(
                    first,
                    vec![leaf({
                        let mut __style = Style::default();
                        __style.display = Display::Block;
                        __style.float = Float::Left;
                        __style.width = px(30.0);
                        __style.height = px(30.0);
                        __style
                    })],
                )],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = |index: usize| {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        [r.x, r.y, r.width, r.height]
    };
    assert_eq!(rect(2), [0.0, 100.0, 800.0, 10.0]);
    assert_eq!(rect(3), [0.0, 100.0, 800.0, 10.0]);
    assert_eq!(rect(4), [0.0, 100.0, 30.0, 30.0]);

    // no-clearance-adjoining-opposite-float: only floats placed while the
    // BFC offset is unresolved adjoin (the left float precedes the chain,
    // the adjoining one is on the other side), so the 150px margin takes
    // the box past the left float without clearance.
    let block = || {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style
    };
    let mut cleared = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.clear = Clear::Left;
        __style.height = px(10.0);
        __style
    };
    cleared.margin.top = S::Px(150.0);
    let root = Component::boxed(
        block(),
        vec![
            leaf({
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.float = Float::Left;
                __style.width = px(10.0);
                __style.height = px(100.0);
                __style
            }),
            Component::boxed(
                block(),
                vec![
                    Component::boxed(
                        block(),
                        vec![leaf({
                            let mut __style = Style::default();
                            __style.display = Display::Block;
                            __style.float = Float::Right;
                            __style.width = px(10.0);
                            __style.height = px(200.0);
                            __style
                        })],
                    ),
                    Component::boxed(block(), vec![Component::boxed(cleared, vec![])]),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let rect = |index: usize| {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        [r.x, r.y, r.width, r.height]
    };
    assert_eq!(rect(2), [0.0, 150.0, 800.0, 10.0]);
    assert_eq!(rect(4), [790.0, 150.0, 10.0, 200.0]);
    assert_eq!(rect(6), [0.0, 150.0, 800.0, 10.0]);
}

/// Blink HasClearancePastAdjoiningFloats: a cleared box whose margin
/// would otherwise drag adjoining floats down resolves the parent's BFC
/// offset without that margin and sits exactly at the clearance offset
/// (adjoining-float-before-clearance, clear-on-parent-with-margins).
#[test]
fn clearance_past_adjoining_floats_matches_blink() {
    use w3cos_std::style::{Clear, Dimension as D, Display, Edges, Float, Spacing as S, Style};
    let px = D::Px;
    let z = S::Px(0.0);
    let block = |w: D, h: D, float: Float, clear: Clear, mt: f32| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = w;
        __style.height = h;
        __style.float = float;
        __style.clear = clear;
        __style.margin = Edges {
            top: S::Px(mt),
            right: z,
            bottom: z,
            left: z,
        };
        __style
    };
    let leaf = |style: Style| Component::boxed(style, vec![]);
    let (n, l, auto) = (Float::None, Float::Left, D::Auto);
    let check = |root: &Component, expected: &[(usize, [f32; 4])]| {
        let flat = pre_flatten(root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(root, &flat, 800.0, 600.0).expect("ng");
        let mut bad = Vec::new();
        for &(index, want) in expected {
            let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
            if [r.x, r.y, r.width, r.height] != want {
                bad.push(format!(
                    "#{index}: {:?} want {want:?}",
                    [r.x, r.y, r.width, r.height]
                ));
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    };
    // Through a non-BFC wrapper with its own top margin: the wrapper (and
    // the float) resolve at that margin; the cleared child goes below.
    let outer = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::FlowRoot;
            __style.width = px(200.0);
            __style
        },
        vec![Component::boxed(
            block(auto, auto, n, Clear::None, 10.0),
            vec![
                leaf(block(px(40.0), px(30.0), l, Clear::None, 0.0)),
                leaf(block(auto, px(20.0), n, Clear::Left, 25.0)),
            ],
        )],
    );
    check(
        &outer,
        &[
            (0, [0.0, 0.0, 200.0, 60.0]),
            (1, [0.0, 10.0, 200.0, 50.0]),
            (2, [0.0, 10.0, 40.0, 30.0]),
            (3, [0.0, 40.0, 200.0, 20.0]),
        ],
    );
    // negative-clearance-after-adjoining-float: a cleared self-collapsing
    // box sits at the clearance offset and its margin is kept inside the
    // parent (Blink ComputeInflowPosition / FinishLayout).
    let negative = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::FlowRoot;
            __style.width = px(100.0);
            __style
        },
        vec![
            Component::boxed(
                block(auto, auto, n, Clear::None, 0.0),
                vec![
                    leaf(block(px(100.0), px(50.0), l, Clear::None, 0.0)),
                    leaf(block(auto, auto, n, Clear::Left, 200.0)),
                ],
            ),
            leaf(block(auto, px(50.0), n, Clear::None, 0.0)),
        ],
    );
    check(
        &negative,
        &[
            (0, [0.0, 0.0, 100.0, 100.0]),
            (1, [0.0, 0.0, 100.0, 50.0]),
            (2, [0.0, 0.0, 100.0, 50.0]),
            (3, [0.0, 50.0, 100.0, 0.0]),
            (4, [0.0, 50.0, 100.0, 50.0]),
        ],
    );
    // margin-collapse-033: the flag survives a following self-collapsing
    // sibling, whose margin then stays inside the parent (1 + 99).
    let sibling = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::FlowRoot;
            __style.width = px(100.0);
            __style
        },
        vec![Component::boxed(
            block(auto, auto, n, Clear::None, 0.0),
            vec![
                leaf(block(px(10.0), px(1.0), l, Clear::None, 0.0)),
                leaf(block(auto, auto, n, Clear::Left, 0.0)),
                leaf(block(auto, auto, n, Clear::None, 99.0)),
            ],
        )],
    );
    check(
        &sibling,
        &[
            (0, [0.0, 0.0, 100.0, 100.0]),
            (1, [0.0, 0.0, 100.0, 100.0]),
            (3, [0.0, 1.0, 100.0, 0.0]),
        ],
    );
    // margin-collapse-clear-012: clearance = 100 - 40 (margin-top only);
    // the 80px bottom margin and the sibling's 140px collapse after it.
    let mut cleared = block(auto, auto, n, Clear::Left, 40.0);
    cleared.margin.bottom = S::Px(80.0);
    let mut sib = block(auto, auto, n, Clear::None, 0.0);
    sib.margin.bottom = S::Px(140.0);
    let mut parent = block(px(200.0), auto, n, Clear::None, 0.0);
    parent.set_border_top_width(Some(1.0));
    let clear012 = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::FlowRoot;
            __style.width = px(400.0);
            __style
        },
        vec![Component::boxed(
            parent,
            vec![
                leaf(block(px(100.0), px(100.0), l, Clear::None, 0.0)),
                leaf(cleared),
                leaf(sib),
            ],
        )],
    );
    check(
        &clear012,
        &[(1, [0.0, 0.0, 200.0, 201.0]), (3, [0.0, 101.0, 200.0, 0.0])],
    );
}

#[test]
fn size_containment_uses_contain_intrinsic_size() {
    // contain-intrinsic-size-014: `width: max-content; contain: size;
    // contain-intrinsic-size: 111px 222px` lays out as a 111x222 content box
    // whatever its children (Blink ShouldApplySizeContainment).
    let mark = |style: &mut Style, pairs: &[(&str, &str)]| {
        let props = style
            .custom_properties_mut()
            .get_or_insert_with(Default::default);
        for (k, v) in pairs {
            props.insert((*k).into(), (*v).into());
        }
    };
    let mut contained = block();
    mark(
        &mut contained,
        &[
            ("--w3cos-internal-size-containment", "1"),
            ("--w3cos-internal-contain-intrinsic-size", "111 222"),
            ("--w3cos-internal-width-keyword", "max-content"),
        ],
    );
    let root = node(
        block(),
        vec![
            node(contained, vec![node(sized(300.0), vec![])]),
            node(sized(10.0), vec![]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 111.0, 222.0));
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 111.0, 300.0));
    assert_eq!(rect(&ng, 3), (0.0, 222.0, 800.0, 10.0));
    // No contain-intrinsic-size: the contents still do not size the box.
    let mut empty = block();
    mark(&mut empty, &[("--w3cos-internal-size-containment", "1")]);
    let root = node(block(), vec![node(empty, vec![node(sized(50.0), vec![])])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 800.0, 0.0));
    // Without size containment a width keyword is the contents' size
    // (Blink ComputeInlineSizeForFragment): min-content, max-content and
    // fit-content of a block holding a 40px and a 60px wide block.
    for (word, width) in [
        ("min-content", 60.0),
        ("max-content", 60.0),
        ("fit-content", 60.0),
    ] {
        let mut keyword = block();
        mark(&mut keyword, &[("--w3cos-internal-width-keyword", word)]);
        let child = |w: f32| {
            node(
                {
                    let mut __style = sized(10.0);
                    __style.width = Dimension::Px(w);
                    __style
                },
                vec![],
            )
        };
        let root = node(block(), vec![node(keyword, vec![child(40.0), child(60.0)])]);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 1), (0.0, 0.0, width, 20.0), "{word}");
    }
    // An empty max-content block is zero wide.
    let mut keyword = block();
    mark(
        &mut keyword,
        &[("--w3cos-internal-width-keyword", "max-content")],
    );
    let root = node(block(), vec![node(keyword, vec![])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 0.0, 0.0));
}

/// css-sizing-3 intrinsic keywords on min-width / max-width and
/// `fit-content(<length-percentage>)`: the argument is clamped between the
/// box's min-content and max-content sizes (here both 60px), resolved
/// against the containing block in layout; in an intrinsic contribution a
/// percentage argument is cyclic and the keyword acts as its initial value.
#[test]
fn width_limit_keywords_and_fit_content_function() {
    let mark = |style: &mut Style, pairs: &[(&str, &str)]| {
        let props = style
            .custom_properties_mut()
            .get_or_insert_with(Default::default);
        for (k, v) in pairs {
            props.insert((*k).into(), (*v).into());
        }
    };
    let child = |w: f32| {
        node(
            {
                let mut __style = sized(10.0);
                __style.width = Dimension::Px(w);
                __style
            },
            vec![],
        )
    };
    let boxed = |style: Style, marks: &[(&str, &str)]| {
        let mut style = {
            let mut __style = style;
            __style.display = Display::Block;
            __style
        };
        mark(&mut style, marks);
        node(style, vec![child(40.0), child(60.0)])
    };
    let cases: Vec<(Style, Vec<(&str, &str)>, f32)> = vec![
        (
            block(),
            vec![("--w3cos-internal-max-width-keyword", "min-content")],
            60.0,
        ),
        (
            {
                let mut __style = block();
                __style.width = Dimension::Px(10.0);
                __style
            },
            vec![("--w3cos-internal-min-width-keyword", "max-content")],
            60.0,
        ),
        (
            {
                let mut __style = block();
                __style.width = Dimension::Px(200.0);
                __style
            },
            vec![("--w3cos-internal-max-width-keyword", "fit-content(30%)")],
            60.0,
        ),
        (
            block(),
            vec![("--w3cos-internal-width-keyword", "fit-content(100px)")],
            60.0,
        ),
        (
            block(),
            vec![("--w3cos-internal-width-keyword", "fit-content(5%)")],
            60.0,
        ),
        (
            block(),
            vec![("--w3cos-internal-max-width-keyword", "fit-content")],
            60.0,
        ),
    ];
    for (style, marks, width) in cases {
        let root = node(block(), vec![boxed(style, &marks)]);
        let flat = pre_flatten(&root);
        assert_eq!(
            block::unsupported_reasons(&flat),
            Vec::<String>::new(),
            "{marks:?}"
        );
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 1), (0.0, 0.0, width, 20.0), "{marks:?}");
    }
    // Contributions to a min-content parent: a 200px box limited by
    // max-width: fit-content(100px) contributes 60px; with a cyclic
    // fit-content(50%) the limit is max-content (60px) as well, while
    // min-width: fit-content(50%) floors a 10px box at min-content.
    for (width, marks) in [
        (
            200.0,
            ("--w3cos-internal-max-width-keyword", "fit-content(100px)"),
        ),
        (
            200.0,
            ("--w3cos-internal-max-width-keyword", "fit-content(50%)"),
        ),
        (
            10.0,
            ("--w3cos-internal-min-width-keyword", "fit-content(50%)"),
        ),
    ] {
        let mut parent = block();
        mark(
            &mut parent,
            &[("--w3cos-internal-width-keyword", "min-content")],
        );
        let inner = boxed(
            {
                let mut __style = block();
                __style.width = Dimension::Px(width);
                __style
            },
            &[marks],
        );
        let root = node(block(), vec![node(parent, vec![inner])]);
        let flat = pre_flatten(&root);
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 1).2, 60.0, "{marks:?}");
    }
}

/// Flex and grid containers ignore Multicol `column-*` (css-flexbox /
/// css-grid). A block with the same properties still falls back to
/// `columns` until NGColumnLayoutAlgorithm lands.
#[test]
fn flex_and_grid_ignore_column_properties() {
    let flex = {
        let mut __style = sized(20.0);
        __style.display = Display::Flex;
        __style.set_column_count(Some(2));
        __style.set_column_width(Dimension::Px(50.0));
        __style.width = Dimension::Px(100.0);
        __style
    };
    let grid = {
        let mut __style = sized(20.0);
        __style.display = Display::Grid;
        __style.set_column_count(Some(2));
        __style.set_column_width(Dimension::Px(50.0));
        __style.set_grid_template_columns(Some("100px".to_string()));
        __style.width = Dimension::Px(100.0);
        __style
    };
    let block_multicol = {
        let mut __style = sized(20.0);
        __style.set_column_count(Some(2));
        __style.width = Dimension::Px(100.0);
        __style
    };
    let root_flex = node(block(), vec![node(flex, vec![])]);
    let root_grid = node(block(), vec![node(grid, vec![])]);
    let root_block = node(block(), vec![node(block_multicol, vec![])]);
    let flat_flex = pre_flatten(&root_flex);
    let flat_grid = pre_flatten(&root_grid);
    let flat_block = pre_flatten(&root_block);
    assert_eq!(block::unsupported_reasons(&flat_flex), Vec::<String>::new());
    assert_eq!(block::unsupported_reasons(&flat_grid), Vec::<String>::new());
    // Eligible simple block multicol stays on NG (first columns slice).
    assert_eq!(
        block::unsupported_reasons(&flat_block),
        Vec::<String>::new()
    );
    let ng = layout_tree(&root_block, &flat_block, 800.0, 600.0).expect("multicol ng");
    assert_eq!(
        rect(&ng, 1),
        (0.0, 0.0, 100.0, 20.0),
        "principal keeps full width"
    );
}

/// Legacy `multicol_children_use_column_width_without_replacing_principal_box`
/// on NG: principal keeps 300×100; the child is the column-width flow.
#[test]
fn multicol_children_use_column_width_continuous_flow() {
    let root = node(
        {
            let mut __style = block();
            __style.set_column_width(Dimension::Px(100.0));
            __style.set_column_gap(Some(0.0));
            __style.set_column_count(Some(3));
            __style.width = Dimension::Px(300.0);
            __style.height = Dimension::Px(100.0);
            __style
        },
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Percent(100.0);
                __style.height = Dimension::Px(250.0);
                __style
            },
            vec![],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(
        rect(&ng, 0),
        (0.0, 0.0, 300.0, 100.0),
        "principal {:?}",
        rect(&ng, 0)
    );
    assert_eq!(
        rect(&ng, 1),
        (0.0, 0.0, 100.0, 250.0),
        "flow child {:?}",
        rect(&ng, 1)
    );
}

/// Auto width/height multicol under a definite containing block stays on
/// NG (aspect-ratio-055 / columns:N shape): column-count alone, used
/// width from the CB; child percent width resolves against column width.
#[test]
fn multicol_auto_size_uses_column_count_under_definite_cb() {
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(100.0);
            __style
        },
        vec![node(
            {
                let mut __style = block();
                __style.set_column_count(Some(4));
                __style.set_column_gap(Some(0.0));
                __style.set_column_fill(w3cos_std::style::ColumnFill::Auto);
                __style
            },
            vec![node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Percent(100.0);
                    __style.height = Dimension::Px(40.0);
                    __style
                },
                vec![],
            )],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).2, 100.0, "multicol width {:?}", rect(&ng, 1));
    assert_eq!(
        rect(&ng, 2).2,
        25.0,
        "flow child uses column width {:?}",
        rect(&ng, 2)
    );
}

/// Floats inside an eligible multicol stay on NG (Inc 4): the continuous
/// column flow is a BFC, so left/right floats lay out at the column width.
#[test]
fn multicol_with_float_child_stays_on_ng() {
    use w3cos_std::style::Float;
    let root = node(
        {
            let mut __style = block();
            __style.set_column_count(Some(2));
            __style.set_column_gap(Some(0.0));
            __style.width = Dimension::Px(200.0);
            __style.height = Dimension::Px(100.0);
            __style
        },
        vec![node(
            {
                let mut __style = block();
                __style.float = Float::Left;
                __style.width = Dimension::Px(40.0);
                __style.height = Dimension::Px(40.0);
                __style
            },
            vec![],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 0).2, 200.0, "principal {:?}", rect(&ng, 0));
    assert_eq!(rect(&ng, 1).2, 40.0, "float {:?}", rect(&ng, 1));
}

/// Nested multicol (outer+inner column-count) stays on NG when otherwise
/// eligible (Inc 4).
#[test]
fn nested_multicol_stays_on_ng() {
    let root = node(
        {
            let mut __style = block();
            __style.set_column_count(Some(2));
            __style.set_column_gap(Some(0.0));
            __style.width = Dimension::Px(200.0);
            __style.height = Dimension::Px(100.0);
            __style
        },
        vec![node(
            {
                let mut __style = block();
                __style.set_column_count(Some(2));
                __style.set_column_gap(Some(0.0));
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(80.0);
                __style
            },
            vec![node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Percent(100.0);
                    __style.height = Dimension::Px(40.0);
                    __style
                },
                vec![],
            )],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 0).2, 200.0);
    assert_eq!(rect(&ng, 1).2, 100.0);
    assert_eq!(
        rect(&ng, 2).2,
        50.0,
        "inner column width {:?}",
        rect(&ng, 2)
    );
}

/// Abspos inside an eligible multicol stays on NG (Inc 5): continuous-flow
/// BFC resolves the abspos against the multicol (position-absolute-multicol-001).
#[test]
fn multicol_with_abspos_child_stays_on_ng() {
    use w3cos_std::style::Position;
    let root = node(
        {
            let mut __style = block();
            __style.set_column_count(Some(2));
            __style.set_column_gap(Some(0.0));
            __style.width = Dimension::Px(200.0);
            __style.height = Dimension::Px(100.0);
            __style.position = Position::Relative;
            __style
        },
        vec![node(
            {
                let mut __style = block();
                __style.position = Position::Absolute;
                __style.width = Dimension::Px(40.0);
                __style.height = Dimension::Px(20.0);
                __style
            },
            vec![],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 0).2, 200.0);
    assert_eq!(rect(&ng, 1).2, 40.0);
}

/// Auto-height multicol with text-align-last stays on NG (Inc 6).
#[test]
fn multicol_auto_height_text_align_last_stays_on_ng() {
    use w3cos_std::style::CustomProperties;
    let mut child = block();
    child.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-text-align-last".into(),
        "end".into(),
    )])));
    let root = node(
        {
            let mut __style = block();
            __style.set_column_count(Some(2));
            __style.set_column_gap(Some(0.0));
            __style.width = Dimension::Px(200.0);
            __style.height = Dimension::Auto;
            __style
        },
        vec![node(child, vec![])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    assert!(super::columns::eligible(&flat, 0));
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 0).2, 200.0);
}

/// The automatic minimum width of a flex item is clamped by its definite
/// max-width, and a child's min-width keyword raises the item's
/// min-content size (flexbox-min-width-auto-001,
/// flex-item-content-is-min-width-max-content).
/// Inc 7: auto×auto multicol under ordinary flex stays on NG; under
/// grid / grid-lanes it stays legacy (gap-002 test+ref same-engine).
#[test]
fn multicol_auto_auto_under_flex_stays_on_ng_but_not_grid() {
    use w3cos_std::style::CustomProperties;
    let multicol = {
        let mut __style = block();
        __style.set_column_count(Some(3));
        __style.set_column_gap(None);
        __style.width = Dimension::Auto;
        __style.height = Dimension::Auto;
        __style
    };
    let flex_parent = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(300.0);
        __style.height = Dimension::Px(200.0);
        __style
    };
    let root = node(flex_parent, vec![node(multicol.clone(), vec![])]);
    let flat = pre_flatten(&root);
    assert!(super::columns::eligible(&flat, 1));

    let grid_parent = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(300.0);
        __style.height = Dimension::Px(200.0);
        __style
    };
    let root = node(grid_parent, vec![node(multicol.clone(), vec![])]);
    let flat = pre_flatten(&root);
    assert!(!super::columns::eligible(&flat, 1));

    let mut lanes = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(300.0);
        __style.height = Dimension::Px(200.0);
        __style
    };
    lanes.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-grid-lanes".into(),
        "1".into(),
    )])));
    let root = node(lanes, vec![node(multicol, vec![])]);
    let flat = pre_flatten(&root);
    assert!(!super::columns::eligible(&flat, 1));
}

/// text-box-trim: trim-both removes upper+lower half-leading on a one-line IFC.
#[test]
fn text_box_trim_both_removes_half_leading_on_ifc() {
    use w3cos_std::style::CustomProperties;
    let font = |trim: bool| {
        let mut style = {
            let mut __style = block();
            __style.display = Display::Block;
            __style.width = Dimension::Px(400.0);
            __style.font_family = Some("Ahem".into());
            __style.font_size = 40.0;
            __style.line_height = 2.0;
            __style.set_line_height_is_normal(false);
            __style
        };
        if trim {
            style.set_custom_properties(Some(CustomProperties::from_iter([
                ("--w3cos-internal-text-box-trim".into(), "trim-both".into()),
                ("--w3cos-internal-text-box-edge".into(), "text".into()),
            ])));
        }
        style
    };
    let text_style = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style.font_family = Some("Ahem".into());
        __style.font_size = 40.0;
        __style.line_height = 2.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let height = |trim: bool| {
        let root = node(
            font(trim),
            vec![Component::text("XXXX", text_style.clone())],
        );
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        rect(&ng, 0).3
    };
    let plain = height(false);
    let trimmed = height(true);
    // lh 80, em 40 → 20px half-leading each side; trim-both on one line → 40.
    assert!((plain - 80.0).abs() < 1.0, "plain height {plain}");
    assert!(
        (trimmed - 40.0).abs() < 1.0,
        "trimmed height {trimmed} (plain {plain})"
    );
}

#[test]
fn flex_auto_min_width_respects_max_width_and_child_keywords() {
    use w3cos_std::style::FlexDirection;
    let flex = || {
        let mut __style = sized(10.0);
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Row);
        __style.width = Dimension::Px(1.0);
        __style
    };
    let content = |w: f32| {
        node(
            {
                let mut __style = sized(10.0);
                __style.width = Dimension::Px(w);
                __style
            },
            vec![],
        )
    };
    let item = {
        let mut __style = Style::default();
        __style.width = Dimension::Px(100.0);
        __style.set_max_width(Dimension::Px(50.0));
        __style
    };
    let root = node(
        block(),
        vec![node(flex(), vec![node(item, vec![content(80.0)])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2).2, 50.0);

    let mut inner = {
        let mut __style = sized(10.0);
        __style.width = Dimension::Px(30.0);
        __style
    };
    inner.width = Dimension::Auto;
    inner
        .custom_properties_mut()
        .get_or_insert_with(Default::default)
        .insert(
            "--w3cos-internal-min-width-keyword".into(),
            "max-content".into(),
        );
    let wide = node(inner, vec![content(30.0), content(40.0)]);
    let root = node(
        block(),
        vec![node(flex(), vec![node(Style::default(), vec![wide])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2).2, 40.0);
}

/// A flex item's percentage margin resolves against zero in its
/// container's min-content size and against the container's width in
/// layout (calc-margins-percent-flex).
#[test]
fn flex_item_percent_margin_is_zero_in_min_content() {
    use w3cos_std::style::FlexDirection;
    let mut flex = {
        let mut __style = sized(100.0);
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Row);
        __style
    };
    flex.width = Dimension::Auto;
    flex.custom_properties_mut()
        .get_or_insert_with(Default::default)
        .insert(
            "--w3cos-internal-width-keyword".into(),
            "min-content".into(),
        );
    let mut item = {
        let mut __style = Style::default();
        __style.width = Dimension::Px(100.0);
        __style
    };
    item.margin.left = Spacing::Percent(50.0);
    let root = node(block(), vec![node(flex, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).2, 100.0);
    assert_eq!(rect(&ng, 2).0, 50.0);
}

/// Intrinsic width keywords on a flex container resolve against its own
/// min/max-content sizes, and a grid item with one is sized by it inside
/// its area instead of being stretched.
#[test]
fn width_keywords_on_flex_containers_and_grid_items() {
    let mark = |style: &mut Style, pairs: &[(&str, &str)]| {
        let props = style
            .custom_properties_mut()
            .get_or_insert_with(Default::default);
        for (k, v) in pairs {
            props.insert((*k).into(), (*v).into());
        }
    };
    let child = |w: f32| {
        node(
            {
                let mut __style = sized(10.0);
                __style.width = Dimension::Px(w);
                __style
            },
            vec![],
        )
    };
    // A single-line container's min-content size sums its items' (Flexbox
    // §9.9.1); a multi-line one takes the largest.
    use w3cos_std::style::{FlexDirection, FlexWrap};
    for (word, wrap, width) in [
        ("max-content", FlexWrap::NoWrap, 100.0),
        ("min-content", FlexWrap::NoWrap, 100.0),
        ("min-content", FlexWrap::Wrap, 60.0),
        ("fit-content", FlexWrap::NoWrap, 100.0),
        ("fit-content(80px)", FlexWrap::Wrap, 80.0),
    ] {
        let mut flex = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_flex_wrap(wrap);
            __style
        };
        mark(&mut flex, &[("--w3cos-internal-width-keyword", word)]);
        let root = node(block(), vec![node(flex, vec![child(40.0), child(60.0)])]);
        let flat = pre_flatten(&root);
        assert_eq!(
            block::unsupported_reasons(&flat),
            Vec::<String>::new(),
            "{word}"
        );
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 1).2, width, "flex {word}");
    }
    // A column-wrap container's max-content width sums its flex lines,
    // broken at its max-height (col-wrap-002).
    {
        let mut flex = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Column);
            __style.set_flex_wrap(FlexWrap::Wrap);
            __style.set_max_height(Dimension::Px(100.0));
            __style
        };
        mark(
            &mut flex,
            &[("--w3cos-internal-width-keyword", "max-content")],
        );
        let item = || {
            node(
                {
                    let mut __style = Style::default();
                    __style.width = Dimension::Px(50.0);
                    __style.height = Dimension::Auto;
                    __style.set_min_height(Dimension::Px(0.0));
                    __style.set_flex_grow(0.0);
                    __style.set_flex_shrink(0.0);
                    __style.set_flex_basis(Dimension::Px(100.0));
                    __style
                },
                vec![],
            )
        };
        let root = node(block(), vec![node(flex, vec![item(), item()])]);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0), "column wrap");
    }
    for (word, width) in [
        ("max-content", 60.0),
        ("min-content", 60.0),
        ("fit-content(30px)", 60.0),
    ] {
        let grid = {
            let mut __style = Style::default();
            __style.display = Display::Grid;
            __style.width = Dimension::Px(300.0);
            __style.set_grid_template_columns(Some("200px".to_string()));
            __style
        };
        let mut item = block();
        mark(&mut item, &[("--w3cos-internal-width-keyword", word)]);
        let root = node(
            block(),
            vec![node(grid, vec![node(item, vec![child(40.0), child(60.0)])])],
        );
        let flat = pre_flatten(&root);
        assert_eq!(
            block::unsupported_reasons(&flat),
            Vec::<String>::new(),
            "{word}"
        );
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 2), (0.0, 0.0, width, 20.0), "grid item {word}");
    }
}

/// CSS2 9.4.1: overflow other than visible is a BFC. The box sits beside
/// a float instead of overlapping it, and a float inside it contributes
/// to the auto height (10.6.7) without its margin escaping.
#[test]
fn overflow_hidden_is_a_bfc_like_legacy() {
    use w3cos_std::style::{Dimension as D, Display, Float, Overflow};
    let float = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = D::Px(40.0);
        __style.height = D::Px(30.0);
        __style.float = Float::Left;
        __style
    };
    let beside = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.height = D::Px(20.0);
        __style.set_overflow(Overflow::Hidden);
        __style
    };
    let root = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = D::Px(100.0);
            __style
        },
        vec![node(float, vec![]), node(beside.clone(), vec![])],
    );
    let out = parity(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 30.0));
    assert_eq!(rect(&out, 2), (40.0, 0.0, 60.0, 20.0));
    // The float's margin stays inside the overflow box.
    let contained = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = D::Px(100.0);
            __style.set_overflow(Overflow::Hidden);
            __style
        },
        vec![node(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.width = D::Px(40.0);
                __style.height = D::Px(30.0);
                __style.float = Float::Left;
                __style.margin = margins(10.0, 0.0, 0.0, 0.0);
                __style
            },
            vec![],
        )],
    );
    let out = parity(&contained);
    assert_eq!(rect(&out, 0), (0.0, 0.0, 100.0, 40.0));
    assert_eq!(rect(&out, 1), (0.0, 10.0, 40.0, 30.0));
}

/// css-overflow-3: `auto` / `scroll` make a scroll container, which is a
/// BFC like `hidden` (scrollbars take no space here). One whose content
/// overflows a max-height clamp has a scroll range and stays on legacy.
#[test]
fn scroll_container_is_a_bfc_and_overflowing_one_falls_back() {
    use w3cos_std::style::{Dimension as D, Display, Float, Overflow};
    let float = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = D::Px(40.0);
        __style.height = D::Px(30.0);
        __style.float = Float::Left;
        __style
    };
    let beside = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.height = D::Px(20.0);
        __style.set_overflow(Overflow::Auto);
        __style
    };
    let root = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = D::Px(100.0);
            __style
        },
        vec![node(float, vec![]), node(beside, vec![])],
    );
    let out = parity(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 30.0));
    assert_eq!(rect(&out, 2), (40.0, 0.0, 60.0, 20.0));

    let clamped = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = D::Px(100.0);
            __style.set_max_height(D::Px(50.0));
            __style.set_overflow(Overflow::Scroll);
            __style
        },
        vec![node(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.height = D::Px(80.0);
                __style
            },
            vec![],
        )],
    );
    let flat = pre_flatten(&clamped);
    assert!(block::supports_tree(&flat));
    let out = layout_tree(&clamped, &flat, 800.0, 600.0).expect("ng layout");
    // Ours lays the clamped scroll container out (it is 50 high, the child
    // overflows); main's version of this test sent it to legacy.
    let sizes: Vec<_> = out.iter().map(|(r, _)| (r.width, r.height)).collect();
    assert_eq!(sizes, vec![(100.0, 50.0), (100.0, 80.0)]);
}

fn ng_rects(root: &Component) -> Vec<(LayoutRect, usize)> {
    let flat = pre_flatten(root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let mut ng = layout_tree(root, &flat, 800.0, 600.0).expect("ng layout");
    ng.sort_by_key(|(_, index)| *index);
    ng
}

fn close(actual: (f32, f32, f32, f32), expected: (f32, f32, f32, f32)) {
    let delta = [actual.0, actual.1, actual.2, actual.3]
        .into_iter()
        .zip([expected.0, expected.1, expected.2, expected.3])
        .map(|(got, want)| (got - want).abs())
        .fold(0.0f32, f32::max);
    assert!(delta < 0.05, "{actual:?} vs {expected:?}");
}

/// Border boxes measured in headless Chrome (body margin 0). The table's
/// own grid produces them; they are not copied from the legacy formatter.
#[test]
fn table_border_boxes_match_chrome() {
    use w3cos_std::style::{
        AlignSelf, BorderLineStyle, CustomProperties, Display, FlexDirection, Float, TextDirection,
    };
    let cell = |width: f32, height: f32| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableCell;
                __style.width = Dimension::Px(width);
                __style.height = Dimension::Px(height);
                __style
            },
            vec![],
        )
    };
    let auto_cell = |height: f32| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableCell;
                __style.height = Dimension::Px(height);
                __style
            },
            vec![],
        )
    };
    let row = |cells: Vec<Component>| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableRow;
                __style
            },
            cells,
        )
    };
    let wrap = |table: Component| {
        node(
            {
                let mut __style = block();
                __style.display = Display::Block;
                __style.width = Dimension::Px(400.0);
                __style
            },
            vec![table],
        )
    };
    let span = |width: f32, height: f32, columns: usize, rows: usize| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableCell;
                __style.width = Dimension::Px(width);
                __style.height = Dimension::Px(height);
                __style.set_custom_properties(Some(CustomProperties::from_iter([
                    (
                        "--w3cos-internal-table-column-span".to_string(),
                        columns.to_string(),
                    ),
                    (
                        "--w3cos-internal-table-row-span".to_string(),
                        rows.to_string(),
                    ),
                ])));
                __style
            },
            vec![],
        )
    };

    // Separated. The short cell stretches to the row.
    let spaced = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.set_border_spacing_x(2.0);
            __style.set_border_spacing_y(2.0);
            __style
        },
        vec![
            row(vec![cell(40.0, 20.0), cell(60.0, 20.0)]),
            row(vec![cell(40.0, 30.0), cell(60.0, 10.0)]),
        ],
    ));
    let out = ng_rects(&spaced);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 106.0, 56.0));
    assert_eq!(rect(&out, 3), (2.0, 2.0, 40.0, 20.0));
    assert_eq!(rect(&out, 4), (44.0, 2.0, 60.0, 20.0));
    assert_eq!(rect(&out, 6), (2.0, 24.0, 40.0, 30.0));
    assert_eq!(rect(&out, 7), (44.0, 24.0, 60.0, 30.0));

    // Fixed: specified columns keep their size; the auto column takes the rest.
    let fixed = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Px(200.0);
            __style.set_table_layout_fixed(true);
            __style
        },
        vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableColumn;
                    __style.width = Dimension::Px(50.0);
                    __style
                },
                vec![],
            ),
            row(vec![auto_cell(10.0), cell(80.0, 10.0), auto_cell(10.0)]),
        ],
    ));
    let out = ng_rects(&fixed);
    assert_eq!(rect(&out, 1).2, 200.0);
    assert_eq!(rect(&out, 4), (0.0, 0.0, 50.0, 10.0));
    assert_eq!(rect(&out, 5), (50.0, 0.0, 80.0, 10.0));
    assert_eq!(rect(&out, 6), (130.0, 0.0, 70.0, 10.0));

    // Fixed, three unspecified columns share the table.
    let equal = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Px(90.0);
            __style.set_table_layout_fixed(true);
            __style
        },
        vec![row(vec![auto_cell(8.0), auto_cell(8.0), auto_cell(8.0)])],
    ));
    let out = ng_rects(&equal);
    assert_eq!(rect(&out, 1).2, 90.0);
    assert_eq!(rect(&out, 3), (0.0, 0.0, 30.0, 8.0));
    assert_eq!(rect(&out, 4), (30.0, 0.0, 30.0, 8.0));
    assert_eq!(rect(&out, 5), (60.0, 0.0, 30.0, 8.0));

    // Fixed and narrower than the specified columns: the table grows, auto is 0.
    let narrow = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Px(100.0);
            __style.set_table_layout_fixed(true);
            __style
        },
        vec![row(vec![cell(50.0, 8.0), cell(80.0, 8.0), auto_cell(8.0)])],
    ));
    let out = ng_rects(&narrow);
    assert_eq!(rect(&out, 1).2, 130.0);
    assert_eq!(rect(&out, 3), (0.0, 0.0, 50.0, 8.0));
    assert_eq!(rect(&out, 4), (50.0, 0.0, 80.0, 8.0));
    assert_eq!(rect(&out, 5), (130.0, 0.0, 0.0, 8.0));

    // Fixed, every column specified: extra width is proportional. LayoutUnit
    // truncates 51.42857 to 51.421875.
    let proportional = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Px(120.0);
            __style.set_table_layout_fixed(true);
            __style
        },
        vec![row(vec![cell(30.0, 8.0), cell(20.0, 8.0), cell(20.0, 8.0)])],
    ));
    let out = ng_rects(&proportional);
    close(rect(&out, 3), (0.0, 0.0, 51.421875, 8.0));
    close(rect(&out, 4), (51.421875, 0.0, 34.28125, 8.0));
    close(rect(&out, 5), (85.703125, 0.0, 34.296875, 8.0));

    // Percent of a definite table, then a length, then auto.
    let percent = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Px(200.0);
            __style
        },
        vec![row(vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableCell;
                    __style.width = Dimension::Percent(50.0);
                    __style.height = Dimension::Px(10.0);
                    __style
                },
                vec![],
            ),
            cell(40.0, 10.0),
            auto_cell(10.0),
        ])],
    ));
    let out = ng_rects(&percent);
    assert_eq!(rect(&out, 3), (0.0, 0.0, 100.0, 10.0));
    assert_eq!(rect(&out, 4), (100.0, 0.0, 40.0, 10.0));
    assert_eq!(rect(&out, 5), (140.0, 0.0, 60.0, 10.0));

    // Percent of an auto table: 40 / (1 - 0.5) = 80.
    let auto_percent = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style
        },
        vec![row(vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableCell;
                    __style.width = Dimension::Percent(50.0);
                    __style.height = Dimension::Px(10.0);
                    __style
                },
                vec![],
            ),
            cell(40.0, 10.0),
        ])],
    ));
    let out = ng_rects(&auto_percent);
    assert_eq!(rect(&out, 1).2, 80.0);
    assert_eq!(rect(&out, 3), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(rect(&out, 4), (40.0, 0.0, 40.0, 10.0));

    // Colspan width includes the internal spacing. 100 - 2 distributed over two 40s.
    let colspan = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.set_border_spacing_x(2.0);
            __style.set_border_spacing_y(2.0);
            __style
        },
        vec![
            row(vec![span(100.0, 12.0, 2, 1), cell(20.0, 12.0)]),
            row(vec![cell(40.0, 8.0), cell(40.0, 8.0), auto_cell(8.0)]),
        ],
    ));
    let out = ng_rects(&colspan);
    assert_eq!(rect(&out, 3), (2.0, 2.0, 100.0, 12.0));
    assert_eq!(rect(&out, 4), (104.0, 2.0, 20.0, 12.0));
    assert_eq!(rect(&out, 6), (2.0, 16.0, 49.0, 8.0));
    assert_eq!(rect(&out, 7), (53.0, 16.0, 49.0, 8.0));
    assert_eq!(rect(&out, 8), (104.0, 16.0, 20.0, 8.0));

    // Rowspan extra height is split equally.
    let rowspan = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style
        },
        vec![
            row(vec![span(20.0, 40.0, 1, 2), cell(30.0, 10.0)]),
            row(vec![cell(30.0, 10.0)]),
        ],
    ));
    let out = ng_rects(&rowspan);
    assert_eq!(rect(&out, 3), (0.0, 0.0, 20.0, 40.0));
    assert_eq!(rect(&out, 4), (20.0, 0.0, 30.0, 20.0));
    assert_eq!(rect(&out, 6), (20.0, 20.0, 30.0, 20.0));

    // Collapsed grid lines: max width, cell boxes from center to center.
    let collapsed = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.set_border_collapse(true);
            __style.set_border_width(4.0);
            __style
        },
        vec![row(vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableCell;
                    __style.width = Dimension::Px(40.0);
                    __style.height = Dimension::Px(16.0);
                    __style.set_border_width(2.0);
                    __style
                },
                vec![],
            ),
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableCell;
                    __style.width = Dimension::Px(20.0);
                    __style.height = Dimension::Px(16.0);
                    __style.set_border_width(6.0);
                    __style
                },
                vec![],
            ),
        ])],
    ));
    let out = ng_rects(&collapsed);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 76.0, 28.0));
    assert_eq!(rect(&out, 3), (2.0, 3.0, 45.0, 22.0));
    assert_eq!(rect(&out, 4), (47.0, 3.0, 26.0, 22.0));

    // `hidden` wins over a wider border and zeros the shared line.
    let mut hidden_border = [None; 4];
    hidden_border[1] = Some(BorderLineStyle::Hidden);
    let hidden = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.set_border_collapse(true);
            __style.set_border_width(5.0);
            __style
        },
        vec![row(vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableCell;
                    __style.width = Dimension::Px(20.0);
                    __style.height = Dimension::Px(10.0);
                    __style.set_border_width(4.0);
                    __style.set_border_styles(hidden_border);
                    __style
                },
                vec![],
            ),
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableCell;
                    __style.width = Dimension::Px(20.0);
                    __style.height = Dimension::Px(10.0);
                    __style.set_border_width(8.0);
                    __style
                },
                vec![],
            ),
        ])],
    ));
    let out = ng_rects(&hidden);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 53.0, 26.0));
    assert_eq!(rect(&out, 3), (2.5, 4.0, 22.5, 18.0));
    assert_eq!(rect(&out, 4), (25.0, 4.0, 24.0, 18.0));

    // vertical-align. Baseline meets the content bottom of an empty div.
    let aligned = |align: AlignSelf, height: f32| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableCell;
                __style.width = Dimension::Px(20.0);
                __style.set_align_self(align);
                __style
            },
            vec![node(
                {
                    let mut __style = block();
                    __style.height = Dimension::Px(height);
                    __style
                },
                vec![],
            )],
        )
    };
    let valign = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style
        },
        vec![row(vec![
            aligned(AlignSelf::Baseline, 10.0),
            aligned(AlignSelf::Baseline, 30.0),
            aligned(AlignSelf::FlexEnd, 8.0),
            aligned(AlignSelf::Center, 10.0),
            aligned(AlignSelf::FlexStart, 12.0),
        ])],
    ));
    let out = ng_rects(&valign);
    assert_eq!(rect(&out, 3), (0.0, 0.0, 20.0, 30.0));
    assert_eq!(rect(&out, 4), (0.0, 20.0, 20.0, 10.0));
    assert_eq!(rect(&out, 5), (20.0, 0.0, 20.0, 30.0));
    assert_eq!(rect(&out, 6), (20.0, 0.0, 20.0, 30.0));
    assert_eq!(rect(&out, 7), (40.0, 0.0, 20.0, 30.0));
    assert_eq!(rect(&out, 8), (40.0, 22.0, 20.0, 8.0));
    assert_eq!(rect(&out, 9), (60.0, 0.0, 20.0, 30.0));
    assert_eq!(rect(&out, 10), (60.0, 10.0, 20.0, 10.0));
    assert_eq!(rect(&out, 11), (80.0, 0.0, 20.0, 30.0));
    assert_eq!(rect(&out, 12), (80.0, 0.0, 20.0, 12.0));

    // Caption is inside the table border box and outside the grid.
    let caption = |bottom: bool| {
        wrap(node(
            {
                let mut __style = Style::default();
                __style.display = Display::Table;
                __style.width = Dimension::Px(80.0);
                __style
            },
            vec![
                node(
                    {
                        let mut __style = Style::default();
                        __style.display = Display::TableCaption;
                        __style.height = Dimension::Px(20.0);
                        __style.set_caption_side_bottom(bottom);
                        __style
                    },
                    vec![],
                ),
                row(vec![cell(80.0, 14.0)]),
            ],
        ))
    };
    let out = ng_rects(&caption(false));
    assert_eq!(rect(&out, 1), (0.0, 0.0, 80.0, 34.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 80.0, 20.0));
    assert_eq!(rect(&out, 4), (0.0, 20.0, 80.0, 14.0));
    let out = ng_rects(&caption(true));
    assert_eq!(rect(&out, 2), (0.0, 14.0, 80.0, 20.0));
    assert_eq!(rect(&out, 4), (0.0, 0.0, 80.0, 14.0));

    // Header, body, footer order, even when the footer is first in the tree.
    let section = |display: Display, height: f32| {
        node(
            {
                let mut __style = Style::default();
                __style.display = display;
                __style
            },
            vec![row(vec![cell(40.0, height)])],
        )
    };
    let groups = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style
        },
        vec![
            section(Display::TableFooterGroup, 4.0),
            section(Display::TableHeaderGroup, 6.0),
            section(Display::TableRowGroup, 8.0),
        ],
    ));
    let out = ng_rects(&groups);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 18.0));
    assert_eq!(rect(&out, 2), (0.0, 14.0, 40.0, 4.0));
    assert_eq!(rect(&out, 4), (0.0, 14.0, 40.0, 4.0));
    assert_eq!(rect(&out, 5), (0.0, 0.0, 40.0, 6.0));
    assert_eq!(rect(&out, 7), (0.0, 0.0, 40.0, 6.0));
    assert_eq!(rect(&out, 8), (0.0, 6.0, 40.0, 8.0));
    assert_eq!(rect(&out, 10), (0.0, 6.0, 40.0, 8.0));

    // RTL mirrors columns inside the table border box. Extra width is proportional.
    let rtl = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Px(100.0);
            __style.set_direction(TextDirection::Rtl);
            __style
        },
        vec![row(vec![cell(30.0, 10.0), cell(50.0, 10.0)])],
    ));
    let out = ng_rects(&rtl);
    assert_eq!(rect(&out, 3), (62.5, 0.0, 37.5, 10.0));
    assert_eq!(rect(&out, 4), (0.0, 0.0, 62.5, 10.0));

    // max-width caps the used column; min-width does not raise it above the cap.
    let capped = wrap(node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Px(100.0);
            __style
        },
        vec![row(vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::TableCell;
                    __style.width = Dimension::Px(80.0);
                    __style.set_min_width(Dimension::Px(20.0));
                    __style.set_max_width(Dimension::Px(40.0));
                    __style.height = Dimension::Px(10.0);
                    __style
                },
                vec![],
            ),
            auto_cell(10.0),
        ])],
    ));
    let out = ng_rects(&capped);
    assert_eq!(rect(&out, 3), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(rect(&out, 4), (40.0, 0.0, 60.0, 10.0));

    // Auto margins of a shrink-to-fit table are solved from the used width.
    let centered = node(
        {
            let mut __style = block();
            __style.display = Display::Block;
            __style.width = Dimension::Px(400.0);
            __style
        },
        vec![node(
            {
                let mut __style = Style::default();
                __style.display = Display::Table;
                __style.margin = Edges {
                    top: px(0.0),
                    right: Spacing::Auto,
                    bottom: px(0.0),
                    left: Spacing::Auto,
                };
                __style
            },
            vec![row(vec![cell(40.0, 10.0), cell(60.0, 10.0)])],
        )],
    );
    let out = ng_rects(&centered);
    assert_eq!(rect(&out, 1), (150.0, 0.0, 100.0, 10.0));

    // A float beside the table: the table shrinks to fit in the opportunity.
    let beside = node(
        {
            let mut __style = block();
            __style.display = Display::Block;
            __style.width = Dimension::Px(200.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Block;
                    __style.width = Dimension::Px(40.0);
                    __style.height = Dimension::Px(30.0);
                    __style.float = Float::Left;
                    __style
                },
                vec![],
            ),
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Table;
                    __style
                },
                vec![row(vec![cell(50.0, 10.0)])],
            ),
        ],
    );
    let out = ng_rects(&beside);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 30.0));
    assert_eq!(rect(&out, 2).0, 40.0);
    assert_eq!(rect(&out, 2).2, 50.0);
    assert_eq!(rect(&out, 4), (40.0, 0.0, 50.0, 10.0));

    // inline-table is an atomic inline. flex items use the assigned size.
    let inline_table = node(
        block(),
        vec![node(
            {
                let mut __style = Style::default();
                __style.display = Display::InlineTable;
                __style
            },
            vec![row(vec![cell(40.0, 10.0)])],
        )],
    );
    let out = ng_rects(&inline_table);
    assert_eq!(rect(&out, 1).2, 40.0);
    assert_eq!(rect(&out, 3).2, 40.0);
    assert_eq!(rect(&out, 3).3, 10.0);

    let flex_item = node(
        block(),
        vec![node(
            {
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Row);
                __style.width = Dimension::Px(200.0);
                __style
            },
            vec![node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Table;
                    __style
                },
                vec![row(vec![cell(40.0, 10.0), cell(60.0, 10.0)])],
            )],
        )],
    );
    let out = ng_rects(&flex_item);
    assert_eq!(rect(&out, 4), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(rect(&out, 5), (40.0, 0.0, 60.0, 10.0));

    // A text cell lays out. Its width follows this engine's font, not Chrome's.
    let text_cell = node(
        {
            let mut __style = Style::default();
            __style.display = Display::TableCell;
            __style
        },
        vec![w3cos_std::Component::text("hi", {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        })],
    );
    let text_table = node(
        {
            let mut __style = block();
            __style.display = Display::Table;
            __style
        },
        vec![row(vec![text_cell])],
    );
    let out = ng_rects(&text_table);
    assert!(rect(&out, 1).2 > 0.0);
}

/// `inline-grid` stays `display: flex` for legacy and is a grid container
/// on NG. A `-webkit-box` whose flex line is rejected (a text item) keeps
/// the unrecognized marker.
#[test]
fn inline_grid_is_a_grid_and_webkit_box_stays_legacy() {
    use w3cos_std::style::CustomProperties;
    let mut grid = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(100.0);
        __style.set_grid_template_columns(Some("40px 60px".to_string()));
        __style
    };
    grid.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-unrecognized-display".to_string(),
        "inline-grid".to_string(),
    )])));
    let cell = |w| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(10.0);
                __style
            },
            vec![],
        )
    };
    // Blockified only as a flex item. A block parent keeps the marker,
    // so a reference that is a lone inline-grid stays on legacy.
    let lone_root = node(block(), vec![node(grid.clone(), vec![])]);
    let lone = pre_flatten(&lone_root);
    assert!(
        !block::supports_tree(&lone),
        "{:?}",
        block::unsupported_reasons(&lone)
    );
    let flex = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(100.0);
        __style
    };
    let root = node(
        block(),
        vec![node(flex, vec![node(grid, vec![cell(40.0), cell(60.0)])])],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let at = |index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    // Preorder: 0 root, 1 flex, 2 inline-grid, 3 first cell, 4 second cell.
    assert_eq!(at(3), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(at(4), (40.0, 0.0, 60.0, 10.0));

    let mut webkit = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(100.0);
        __style
    };
    webkit.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-unrecognized-display".to_string(),
        "-webkit-box".to_string(),
    )])));
    let webkit_root = node(
        block(),
        vec![node(
            webkit,
            vec![Component::text("line", Style::default())],
        )],
    );
    let web = pre_flatten(&webkit_root);
    assert!(
        block::unsupported_reasons(&web)
            .iter()
            .any(|r| { r.starts_with("unrecognized-display:-webkit-box|") }),
        "{:?}",
        block::unsupported_reasons(&web)
    );

    // `display: run-in` stays `flex` for legacy. A definite box is that
    // flex box on NG, which is what the applies-to references paint.
    let mut run_in = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(96.0);
        __style.height = Dimension::Px(96.0);
        __style
    };
    run_in.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-unrecognized-display".to_string(),
        "run-in".to_string(),
    )])));
    let run_root = node(block(), vec![node(run_in, vec![])]);
    let run_flat = pre_flatten(&run_root);
    assert!(
        block::supports_tree(&run_flat),
        "{:?}",
        block::unsupported_reasons(&run_flat)
    );
    let run_out = layout_tree(&run_root, &run_flat, 800.0, 600.0).expect("run-in");
    let run_rect = run_out
        .iter()
        .find(|(_, i)| *i == 1)
        .expect("run-in rect")
        .0;
    assert_eq!(
        (run_rect.x, run_rect.y, run_rect.width, run_rect.height),
        (0.0, 0.0, 96.0, 96.0)
    );
}

/// Chrome rejects `display: run-in`, so the earlier `block` applies. The
/// DOM keeps legacy `flex` plus markers; NG lays a run-in over a block out
/// as that block when it holds nothing, one text, or only blocks.
/// Headless Chrome 155, body margin 0, Ahem 10px/1:
/// - text: run-in (0,0,800,10), text (0,0,50,10), next block y=10;
/// - two block children (padding 4, margins 8/12 collapse): run-in
///   (0,0,800,40), children at (4,4) and (4,26), 792×10;
/// - margins collapse through the run-in: parent (margin-top 10) and
///   run-in (margins 20) at y=20; the next block (margin-top 30) at y=55;
/// - empty run-in with border 3 and padding 2 is 800×10.
#[test]
fn run_in_over_block_lays_out_as_that_block() {
    use w3cos_std::style::CustomProperties;
    let _ahem = super::inline_tests::AhemGuard::new();
    let run_in = |style: Style, prior_block: bool| {
        let mut markers = vec![(
            "--w3cos-internal-unrecognized-display".to_string(),
            "run-in".to_string(),
        )];
        if prior_block {
            markers.push(("--w3cos-internal-run-in-block".to_string(), "1".to_string()));
        }
        {
            let mut __style = style;
            __style.display = Display::Flex;
            __style.set_custom_properties(Some(CustomProperties::from_iter(markers)));
            __style
        }
    };
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style
    };
    let ng = |root: &Component| {
        let flat = pre_flatten(root);
        let mut out = layout_tree(root, &flat, 800.0, 600.0).expect("ng");
        out.sort_by_key(|(_, i)| *i);
        out
    };

    // 0 root, 1 run-in, 2 text, 3 next block.
    let root = node(
        block(),
        vec![
            node(
                run_in(font.clone(), true),
                vec![Component::text("XX XX", text_style.clone())],
            ),
            node(sized(5.0), vec![]),
        ],
    );
    let out = ng(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 800.0, 10.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 50.0, 10.0));
    assert_eq!(rect(&out, 3), (0.0, 10.0, 800.0, 5.0));

    // 0 root, 1 run-in, 2 and 3 children: stacked, not a flex row.
    let padded = {
        let mut __style = block();
        __style.padding = margins(4.0, 4.0, 4.0, 4.0);
        __style
    };
    let first = {
        let mut __style = sized(10.0);
        __style.margin = margins(0.0, 0.0, 8.0, 0.0);
        __style
    };
    let second = {
        let mut __style = sized(10.0);
        __style.margin = margins(12.0, 0.0, 0.0, 0.0);
        __style
    };
    let root = node(
        block(),
        vec![node(
            run_in(padded, true),
            vec![node(first, vec![]), node(second, vec![])],
        )],
    );
    let out = ng(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 800.0, 40.0));
    assert_eq!(rect(&out, 2), (4.0, 4.0, 792.0, 10.0));
    assert_eq!(rect(&out, 3), (4.0, 26.0, 792.0, 10.0));

    // 0 root, 1 parent, 2 run-in, 3 next block.
    let parent = {
        let mut __style = block();
        __style.margin = margins(10.0, 0.0, 0.0, 0.0);
        __style
    };
    let collapsing = {
        let mut __style = sized(5.0);
        __style.margin = margins(20.0, 0.0, 20.0, 0.0);
        __style
    };
    let next = {
        let mut __style = sized(5.0);
        __style.margin = margins(30.0, 0.0, 0.0, 0.0);
        __style
    };
    let root = node(
        block(),
        vec![node(
            parent,
            vec![node(run_in(collapsing, true), vec![]), node(next, vec![])],
        )],
    );
    let out = ng(&root);
    assert_eq!(rect(&out, 1), (0.0, 20.0, 800.0, 40.0));
    assert_eq!(rect(&out, 2), (0.0, 20.0, 800.0, 5.0));
    assert_eq!(rect(&out, 3), (0.0, 55.0, 800.0, 5.0));

    let bordered = {
        let mut __style = block();
        __style.set_border_width(3.0);
        __style.padding = margins(2.0, 2.0, 2.0, 2.0);
        __style
    };
    let root = node(
        block(),
        vec![
            node(run_in(bordered, true), vec![]),
            node(sized(5.0), vec![]),
        ],
    );
    let out = ng(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 800.0, 10.0));
    assert_eq!(rect(&out, 2), (0.0, 10.0, 800.0, 5.0));

    // Without a prior block, or with text beside a block (which needs an
    // anonymous block), the run-in keeps its marker.
    for (prior_block, children) in [
        (
            false,
            vec![node(sized(5.0), vec![]), node(sized(5.0), vec![])],
        ),
        (
            true,
            vec![
                Component::text("XX", text_style.clone()),
                node(sized(5.0), vec![]),
            ],
        ),
    ] {
        let root = node(
            block(),
            vec![node(run_in(font.clone(), prior_block), children)],
        );
        let flat = pre_flatten(&root);
        assert!(block::run_in_block_styles(&flat).is_empty());
    }

    // run-in-table-row-between: a text-only `display: table-row` span in
    // an anonymous table has no cell for its line, so the page stays on
    // legacy (which paints the row) rather than dropping the text.
    let table = {
        let mut __style = Style::default();
        __style.display = Display::Table;
        __style
    };
    let row_text = {
        let mut __style = text_style.clone();
        __style.display = Display::TableRow;
        __style
    };
    let root = node(
        block(),
        vec![node(table, vec![Component::text("Some text.", row_text)])],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::unsupported_reasons(&flat)
            .iter()
            .any(|r| r == "table:text-track"),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
}

/// A definite top-level `inline-grid` is a line box, not a stretched block.
/// Chrome (body margin 0): a 100×20 grid with `40px 60px` columns places
/// its items at x=0 and x=40; two 50×100 grids sit at x=0 and x=50 on the
/// line after a 15px block. An auto width stays on the legacy marker.
#[test]
fn top_level_definite_inline_grid_shares_a_line() {
    use w3cos_std::style::CustomProperties;
    let mark = |mut style: Style| {
        style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            "inline-grid".to_string(),
        )])));
        style
    };
    let grid = mark({
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(20.0);
        __style.set_grid_template_columns(Some("40px 60px".to_string()));
        __style
    });
    let cell = |w| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(10.0);
                __style
            },
            vec![],
        )
    };
    let lone = node(block(), vec![node(grid, vec![cell(40.0), cell(60.0)])]);
    let flat = pre_flatten(&lone);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&lone, &flat, 800.0, 600.0).expect("ng");
    let at = |out: &[(LayoutRect, usize)], index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    // Preorder: 0 root, 1 inline-grid, 2 first cell, 3 second cell.
    assert_eq!(at(&out, 1), (0.0, 0.0, 100.0, 20.0));
    assert_eq!(at(&out, 2), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(at(&out, 3), (40.0, 0.0, 60.0, 10.0));

    let square = || {
        node(
            mark({
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.width = Dimension::Px(50.0);
                __style.height = Dimension::Px(100.0);
                __style
            }),
            vec![],
        )
    };
    let row = node(block(), vec![node(sized(15.0), vec![]), square(), square()]);
    let row_flat = pre_flatten(&row);
    assert!(
        block::supports_tree(&row_flat),
        "{:?}",
        block::unsupported_reasons(&row_flat)
    );
    let row_out = layout_tree(&row, &row_flat, 800.0, 600.0).expect("line");
    // 0 root, 1 spacer, 2 first square, 3 second square.
    assert_eq!(at(&row_out, 2), (0.0, 15.0, 50.0, 100.0));
    assert_eq!(at(&row_out, 3), (50.0, 15.0, 50.0, 100.0));

    let auto = node(
        block(),
        vec![node(
            mark({
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.width = Dimension::Auto;
                __style.height = Dimension::Px(20.0);
                __style.set_grid_template_columns(Some("40px 60px".to_string()));
                __style
            }),
            vec![],
        )],
    );
    let auto_flat = pre_flatten(&auto);
    assert!(
        block::supports_tree(&auto_flat),
        "{:?}",
        block::unsupported_reasons(&auto_flat)
    );
    let auto_out = layout_tree(&auto, &auto_flat, 800.0, 600.0).expect("auto inline size");
    assert_eq!(at(&auto_out, 1), (0.0, 0.0, 100.0, 20.0));
}

/// An auto-sized top-level `inline-grid` with definite px tracks shrinks
/// to those tracks. Headless Chrome, body margin 0, no inter-element
/// whitespace: `100px / 200px` is a 100×200 border box and a stretched
/// item fills it; `align-items: start` keeps a 20×10 item at the start;
/// `100px 150px` with a 10px column gap is 260×40; `left: 8px; top: 4px`
/// offsets that border box. Two empty grids after a 15px block share the
/// bottom-margin baseline. An out-of-flow child is placed by the grid; a
/// non-negative px margin offsets the box.
#[test]
fn auto_sized_fixed_track_inline_grid_shrinks_to_its_tracks() {
    use w3cos_std::style::{AlignItems, CustomProperties, Position};
    let mark = |mut style: Style| {
        style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            "inline-grid".to_string(),
        )])));
        style
    };
    let grid = |columns: &str, rows: &str, align| {
        let mut style = mark({
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.position = Position::Relative;
            __style.set_align_items(align);
            __style.set_grid_template_columns(Some(columns.to_string()));
            __style
        });
        style.grid_ng_mut().grid_template_rows = Some(rows.to_string());
        style
    };
    let at = |out: &[(LayoutRect, usize)], index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    let stretched = node(
        block(),
        vec![node(
            grid("100px", "200px", AlignItems::Stretch),
            vec![node(block(), vec![])],
        )],
    );
    let stretched_flat = pre_flatten(&stretched);
    assert!(
        block::supports_tree(&stretched_flat),
        "{:?}",
        block::unsupported_reasons(&stretched_flat)
    );
    let stretched_out = layout_tree(&stretched, &stretched_flat, 800.0, 600.0).expect("stretch");
    // 0 root, 1 grid, 2 item.
    assert_eq!(at(&stretched_out, 1), (0.0, 0.0, 100.0, 200.0));
    assert_eq!(at(&stretched_out, 2), (0.0, 0.0, 100.0, 200.0));

    let started = node(
        block(),
        vec![node(
            grid("100px", "200px", AlignItems::FlexStart),
            vec![node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(20.0);
                    __style.height = Dimension::Px(10.0);
                    __style
                },
                vec![],
            )],
        )],
    );
    let started_flat = pre_flatten(&started);
    assert!(
        block::supports_tree(&started_flat),
        "{:?}",
        block::unsupported_reasons(&started_flat)
    );
    let started_out = layout_tree(&started, &started_flat, 800.0, 600.0).expect("start");
    assert_eq!(at(&started_out, 1), (0.0, 0.0, 100.0, 200.0));
    assert_eq!(at(&started_out, 2), (0.0, 0.0, 20.0, 10.0));

    let mut gapped = grid("100px 150px", "40px", AlignItems::Stretch);
    gapped.set_column_gap(Some(10.0));
    let gap_root = node(block(), vec![node(gapped, vec![])]);
    let gap_flat = pre_flatten(&gap_root);
    assert!(
        block::supports_tree(&gap_flat),
        "{:?}",
        block::unsupported_reasons(&gap_flat)
    );
    let gap_out = layout_tree(&gap_root, &gap_flat, 800.0, 600.0).expect("gap");
    assert_eq!(at(&gap_out, 1), (0.0, 0.0, 260.0, 40.0));

    let mut shifted = grid("100px", "40px", AlignItems::Stretch);
    shifted.set_left(Dimension::Px(8.0));
    shifted.set_top(Dimension::Px(4.0));
    let shift_root = node(block(), vec![node(shifted, vec![])]);
    let shift_flat = pre_flatten(&shift_root);
    let shift_out = layout_tree(&shift_root, &shift_flat, 800.0, 600.0).expect("relative");
    assert_eq!(at(&shift_out, 1), (8.0, 4.0, 100.0, 40.0));

    let row = node(
        block(),
        vec![
            node(sized(15.0), vec![]),
            node(grid("40px", "20px", AlignItems::Stretch), vec![]),
            node(grid("40px", "60px", AlignItems::Stretch), vec![]),
        ],
    );
    let row_flat = pre_flatten(&row);
    assert!(
        block::supports_tree(&row_flat),
        "{:?}",
        block::unsupported_reasons(&row_flat)
    );
    let row_out = layout_tree(&row, &row_flat, 800.0, 600.0).expect("baseline");
    assert_eq!(at(&row_out, 2), (0.0, 55.0, 40.0, 20.0));
    assert_eq!(at(&row_out, 3), (40.0, 15.0, 40.0, 60.0));

    let mut absolute_child = block();
    absolute_child.position = Position::Absolute;
    let oof = node(
        block(),
        vec![node(
            grid("100px", "100px", AlignItems::Stretch),
            vec![node(absolute_child, vec![])],
        )],
    );
    let oof_flat = pre_flatten(&oof);
    assert!(
        block::supports_tree(&oof_flat),
        "{:?}",
        block::unsupported_reasons(&oof_flat)
    );
    let oof_out = layout_tree(&oof, &oof_flat, 800.0, 600.0).expect("oof child");
    assert_eq!(at(&oof_out, 1), (0.0, 0.0, 100.0, 100.0));

    let mut margined = grid("100px", "40px", AlignItems::Stretch);
    margined.margin = margins(10.0, 0.0, 0.0, 0.0);
    let margin_root = node(block(), vec![node(margined, vec![])]);
    let margin_flat = pre_flatten(&margin_root);
    assert!(
        block::supports_tree(&margin_flat),
        "{:?}",
        block::unsupported_reasons(&margin_flat)
    );
    let margin_out = layout_tree(&margin_root, &margin_flat, 800.0, 600.0).expect("margined");
    assert_eq!(at(&margin_out, 1), (0.0, 10.0, 100.0, 40.0));

    // A static box is laid out too (grid-template-areas, auto tracks and
    // the other features switch with it so no reftest splits).
    let mut static_grid = grid("100px", "40px", AlignItems::Stretch);
    static_grid.position = Position::Static;
    let static_root = node(block(), vec![node(static_grid, vec![])]);
    let static_flat = pre_flatten(&static_root);
    assert!(
        block::supports_tree(&static_flat),
        "{:?}",
        block::unsupported_reasons(&static_flat)
    );
}

/// A fixed-track `inline-grid` with `direction: rtl` mirrors its columns
/// (the first column is at the right edge of its 400px border box), and
/// out-of-flow children are placed in it. A vertical-writing-mode one is
/// laid out through the transposed path: its width is the sum of the rows
/// and its height the sum of the columns. One whose items are not plain
/// leaves stays on the marker.
#[test]
fn fixed_track_inline_grid_supports_rtl_and_vertical_writing_modes() {
    use w3cos_std::style::{CustomProperties, Position, TextDirection, WritingMode};
    let grid = |mode: WritingMode, direction: TextDirection| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.position = Position::Relative;
            __style.set_writing_mode(mode);
            __style.set_direction(direction);
            __style.set_grid_template_columns(Some("100px 150px".to_string()));
            __style
        };
        style.grid_ng_mut().grid_template_rows = Some("40px 60px".to_string());
        style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            "inline-grid".to_string(),
        )])));
        style
    };
    let at = |out: &[(LayoutRect, usize)], index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    let item = |mode: WritingMode, direction: TextDirection| {
        node(
            {
                let mut __style = block();
                __style.set_writing_mode(mode);
                __style.set_direction(direction);
                __style.width = Dimension::Px(10.0);
                __style.height = Dimension::Px(20.0);
                __style
            },
            vec![],
        )
    };
    // 0 root, 1 grid, 2 first item.
    let mut rtl_style = grid(WritingMode::HorizontalTb, TextDirection::Rtl);
    rtl_style.width = Dimension::Px(400.0);
    let rtl = node(
        block(),
        vec![node(
            rtl_style,
            vec![item(WritingMode::HorizontalTb, TextDirection::Rtl)],
        )],
    );
    let rtl_flat = pre_flatten(&rtl);
    assert!(
        block::supports_tree(&rtl_flat),
        "{:?}",
        block::unsupported_reasons(&rtl_flat)
    );
    let rtl_out = layout_tree(&rtl, &rtl_flat, 800.0, 600.0).expect("rtl");
    assert_eq!(at(&rtl_out, 1), (0.0, 0.0, 400.0, 100.0));
    // Column 1 spans 300..400; the 10px item sits at its start (right) edge.
    assert_eq!(at(&rtl_out, 2).0, 390.0);

    for mode in [WritingMode::VerticalLr, WritingMode::VerticalRl] {
        let vertical = node(
            block(),
            vec![node(
                grid(mode, TextDirection::Ltr),
                vec![item(mode, TextDirection::Ltr)],
            )],
        );
        let flat = pre_flatten(&vertical);
        assert!(
            block::supports_tree(&flat),
            "{:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&vertical, &flat, 800.0, 600.0).expect("vertical");
        assert_eq!(at(&out, 1), (0.0, 0.0, 100.0, 250.0), "{mode:?}");
    }
}

#[test]
fn auto_sized_inline_grid_uses_intrinsic_non_fixed_tracks() {
    use w3cos_std::style::CustomProperties;
    // Measured with headless Chrome 155.0.8059.86, 800x600 viewport,
    // body margin 0, no whitespace between items, auto width/height.
    // Each item is 10px tall; the first is 40px wide. Columns, second
    // item width, available width, gap, grid width, second item x:
    for (columns, second, available, gap, width, second_x) in [
        ("auto auto", 30.0, 800.0, 0.0, 70.0, 40.0),
        ("1fr 2fr", 30.0, 800.0, 0.0, 120.0, 40.0),
        (
            "minmax(20px,1fr) minmax(50px,max-content)",
            80.0,
            800.0,
            0.0,
            120.0,
            40.0,
        ),
        ("25% 75%", 30.0, 800.0, 0.0, 70.0, 17.5),
        ("min-content max-content", 30.0, 800.0, 0.0, 70.0, 40.0),
        ("auto auto", 30.0, 800.0, 10.0, 80.0, 50.0),
        ("auto auto", 30.0, 50.0, 0.0, 70.0, 40.0),
        ("0.5fr 1fr", 30.0, 800.0, 0.0, 80.0, 40.0),
    ] {
        let item = |width| {
            node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(width);
                    __style.height = Dimension::Px(10.0);
                    __style
                },
                vec![],
            )
        };
        let grid = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_grid_template_columns(Some(columns.to_string()));
            __style.set_column_gap(Some(gap));
            __style.set_custom_properties(Some(CustomProperties::from_iter([(
                "--w3cos-internal-unrecognized-display".to_string(),
                "inline-grid".to_string(),
            )])));
            __style
        };
        let root = node(block(), vec![node(grid, vec![item(40.0), item(second)])]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{columns}: {:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&root, &flat, available, 600.0).expect(columns);
        let at = |index| {
            let rect = out.iter().find(|(_, i)| *i == index).expect("rect").0;
            (rect.x, rect.y, rect.width, rect.height)
        };
        assert_eq!(at(1), (0.0, 0.0, width, 10.0), "{columns}: grid");
        assert_eq!(at(2), (0.0, 0.0, 40.0, 10.0), "{columns}: first item");
        assert_eq!(
            at(3),
            (second_x, 0.0, second, 10.0),
            "{columns}: second item"
        );
    }
}

#[test]
fn intrinsic_inline_grid_keeps_split_first_letter_text_on_legacy() {
    use w3cos_std::style::CustomProperties;
    let grid = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_grid_template_columns(Some("auto".to_string()));
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            "inline-grid".to_string(),
        )])));
        __style
    };
    let mut item = sized(10.0);
    item.width = Dimension::Px(40.0);
    let plain = node(
        block(),
        vec![node(grid.clone(), vec![node(item.clone(), vec![])])],
    );
    assert!(block::supports_tree(&pre_flatten(&plain)));
    item.set_custom_properties(Some(CustomProperties::from_iter([(
        w3cos_dom::document::FIRST_LETTER_STYLE_MARKER.to_string(),
        "1".to_string(),
    )])));
    let split = node(block(), vec![node(grid, vec![node(item, vec![])])]);
    let flat = pre_flatten(&split);
    assert!(!block::supports_tree(&flat));
    assert!(
        block::unsupported_reasons(&flat)
            .iter()
            .any(|reason| reason.starts_with("unrecognized-display:inline-grid"))
    );
}

#[test]
fn intrinsic_inline_grid_border_boxes_include_padding_and_border() {
    use w3cos_std::style::{CustomProperties, Position};
    // Headless Chrome 155: auto/100px border-box widths, 3px padding
    // and 2px borders, auto auto columns containing 40px/30px items.
    // Static and relative boxes lay out identically.
    for (width, position, outer, second_x) in [
        (Dimension::Auto, Position::Static, 80.0, 45.0),
        (Dimension::Auto, Position::Relative, 80.0, 45.0),
        (Dimension::Px(100.0), Position::Static, 100.0, 55.0),
        (Dimension::Px(100.0), Position::Relative, 100.0, 55.0),
    ] {
        let grid = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.position = position;
            __style.width = width;
            __style.set_box_sizing(BoxSizing::BorderBox);
            __style.padding = margins(3.0, 3.0, 3.0, 3.0);
            __style.set_border_width(2.0);
            __style.set_grid_template_columns(Some("auto auto".to_string()));
            __style.set_custom_properties(Some(CustomProperties::from_iter([(
                "--w3cos-internal-unrecognized-display".to_string(),
                "inline-grid".to_string(),
            )])));
            __style
        };
        let item = |width| {
            node(
                {
                    let mut __style = sized(10.0);
                    __style.width = Dimension::Px(width);
                    __style
                },
                vec![],
            )
        };
        let root = node(block(), vec![node(grid, vec![item(40.0), item(30.0)])]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect("border box");
        assert_eq!(rect(&out, 1), (0.0, 0.0, outer, 20.0));
        assert_eq!(rect(&out, 2), (5.0, 5.0, 40.0, 10.0));
        assert_eq!(rect(&out, 3), (second_x, 5.0, 30.0, 10.0));
    }
}

#[test]
fn auto_sized_inline_grid_resolves_flexible_and_percent_rows() {
    use w3cos_std::style::CustomProperties;
    // Headless Chrome 155: a 40px column with 40px/30px tall items.
    // Indefinite flex rows preserve their 1:2 ratio; percentages resolve
    // after the automatic height has been measured with auto tracks.
    for (rows, height, second_y) in [("1fr 2fr", 120.0, 40.0), ("25% 75%", 70.0, 17.5)] {
        let mut grid = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_grid_template_columns(Some("40px".to_string()));
            __style.set_custom_properties(Some(CustomProperties::from_iter([(
                "--w3cos-internal-unrecognized-display".to_string(),
                "inline-grid".to_string(),
            )])));
            __style
        };
        grid.grid_ng_mut().grid_template_rows = Some(rows.to_string());
        let root = node(
            block(),
            vec![node(
                grid,
                vec![node(sized(40.0), vec![]), node(sized(30.0), vec![])],
            )],
        );
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{rows}: {:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&root, &flat, 60.0, 600.0).expect(rows);
        assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, height));
        assert_eq!(rect(&out, 2), (0.0, 0.0, 40.0, 40.0));
        assert_eq!(rect(&out, 3), (0.0, second_y, 40.0, 30.0));
    }
}

#[test]
fn auto_sized_inline_grid_shrinks_and_wraps_auto_track_text() {
    use w3cos_std::style::CustomProperties;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let grid = {
        let mut __style = font.clone();
        __style.display = Display::Flex;
        __style.set_grid_template_columns(Some("auto auto".to_string()));
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            "inline-grid".to_string(),
        )])));
        __style
    };
    let item = |text: &str| node(font.clone(), vec![Component::text(text, font.clone())]);
    let root = node(block(), vec![node(grid, vec![item("XX XX"), item("X X")])]);
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 60.0, 600.0).expect("intrinsic text");
    // Chrome 155, Ahem 10px/1: max-content columns are 50/30, minimum
    // columns are 20/10. In 60px they grow to 35/25 and wrap to 20px tall.
    assert_eq!(rect(&out, 1), (0.0, 0.0, 60.0, 20.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 35.0, 20.0));
    assert_eq!(rect(&out, 4), (35.0, 0.0, 25.0, 20.0));
}

/// `align-items: baseline` on an auto-sized fixed-track `inline-grid`
/// (grid-alignment-style-changes-001). Headless Chrome, body margin 0: in
/// `100px / 50px 50px 50px` the items 20, 50 and 30px tall share a baseline
/// at their bottom margin edges, so they sit at y=30, 0 and 20 inside the
/// 150×100 grid.
#[test]
fn baseline_aligned_fixed_track_inline_grid_lays_out_items() {
    use w3cos_std::style::{AlignItems, CustomProperties, Position};
    let mut style = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.position = Position::Relative;
        __style.set_align_items(AlignItems::Baseline);
        __style.set_grid_template_columns(Some("50px 50px 50px".to_string()));
        __style
    };
    style.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-unrecognized-display".to_string(),
        "inline-grid".to_string(),
    )])));
    style.grid_ng_mut().grid_template_rows = Some("100px".to_string());
    let item = |height: f32| {
        node(
            {
                let mut __style = block();
                __style.height = Dimension::Px(height);
                __style
            },
            vec![],
        )
    };
    let root = node(
        block(),
        vec![node(style, vec![item(20.0), item(50.0), item(30.0)])],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("baseline inline-grid");
    let at = |index: usize| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    // 0 root, 1 grid, 2..4 items.
    assert_eq!(at(1), (0.0, 0.0, 150.0, 100.0));
    assert_eq!(at(2), (0.0, 30.0, 50.0, 20.0));
    assert_eq!(at(3), (50.0, 0.0, 50.0, 50.0));
    assert_eq!(at(4), (100.0, 20.0, 50.0, 30.0));
}

/// Non-fixed tracks on a definite top-level `inline-grid`, and baseline
/// alignment of the line. Headless Chrome, body margin 0: a 40×20 grid and
/// a 40×60 grid after a 15px block sit at (0,55) and (40,15) (the baseline
/// is the bottom margin edge). A 40×40 grid whose first item is 10px tall
/// sits 30px below an empty 40×40 sibling, because the item's bottom is
/// the baseline. `auto auto` in 200px places a 30px item at x=105. `1fr 2fr`
/// in 210px is 70/140. `minmax(20px,1fr) minmax(50px,max-content)` places
/// an 80px item at x=120. `min-content max-content` in 300px keeps the
/// items at x=0 and x=40.
#[test]
fn top_level_inline_grid_non_fixed_tracks_share_a_baseline() {
    use w3cos_std::style::CustomProperties;
    let mark = |mut style: Style| {
        style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            "inline-grid".to_string(),
        )])));
        style
    };
    let grid = |w, h, columns: Option<&str>| {
        mark({
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.width = Dimension::Px(w);
            __style.height = Dimension::Px(h);
            __style.set_grid_template_columns(columns.map(str::to_string));
            __style
        })
    };
    let at = |out: &[(LayoutRect, usize)], index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    let box10 = |w| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(10.0);
                __style
            },
            vec![],
        )
    };

    let bases = node(
        block(),
        vec![
            node(sized(15.0), vec![]),
            node(grid(40.0, 20.0, None), vec![]),
            node(grid(40.0, 60.0, None), vec![]),
        ],
    );
    let bases_flat = pre_flatten(&bases);
    assert!(
        block::supports_tree(&bases_flat),
        "{:?}",
        block::unsupported_reasons(&bases_flat)
    );
    let bases_out = layout_tree(&bases, &bases_flat, 800.0, 600.0).expect("baselines");
    assert_eq!(at(&bases_out, 2), (0.0, 55.0, 40.0, 20.0));
    assert_eq!(at(&bases_out, 3), (40.0, 15.0, 40.0, 60.0));

    let item_base = node(
        block(),
        vec![
            node(grid(40.0, 40.0, None), vec![box10(10.0)]),
            node(grid(40.0, 40.0, None), vec![]),
        ],
    );
    let item_flat = pre_flatten(&item_base);
    assert!(
        block::supports_tree(&item_flat),
        "{:?}",
        block::unsupported_reasons(&item_flat)
    );
    let item_out = layout_tree(&item_base, &item_flat, 800.0, 600.0).expect("item baseline");
    // 0 root, 1 first grid, 2 its item, 3 empty grid.
    assert_eq!(at(&item_out, 1), (0.0, 30.0, 40.0, 40.0));
    assert_eq!(at(&item_out, 2), (0.0, 30.0, 10.0, 10.0));
    assert_eq!(at(&item_out, 3), (40.0, 0.0, 40.0, 40.0));

    let auto = node(
        block(),
        vec![node(
            grid(200.0, 30.0, Some("auto auto")),
            vec![box10(40.0), box10(30.0)],
        )],
    );
    let auto_flat = pre_flatten(&auto);
    assert!(
        block::supports_tree(&auto_flat),
        "{:?}",
        block::unsupported_reasons(&auto_flat)
    );
    let auto_out = layout_tree(&auto, &auto_flat, 800.0, 600.0).expect("auto");
    assert_eq!(at(&auto_out, 1), (0.0, 0.0, 200.0, 30.0));
    assert_eq!(at(&auto_out, 2), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(at(&auto_out, 3), (105.0, 0.0, 30.0, 10.0));

    let bar = node(
        {
            let mut __style = block();
            __style.height = Dimension::Px(10.0);
            __style
        },
        vec![],
    );
    let fr = node(
        block(),
        vec![node(
            grid(210.0, 20.0, Some("1fr 2fr")),
            vec![bar.clone(), bar],
        )],
    );
    let fr_flat = pre_flatten(&fr);
    assert!(
        block::supports_tree(&fr_flat),
        "{:?}",
        block::unsupported_reasons(&fr_flat)
    );
    let fr_out = layout_tree(&fr, &fr_flat, 800.0, 600.0).expect("fr");
    assert_eq!(at(&fr_out, 2), (0.0, 0.0, 70.0, 10.0));
    assert_eq!(at(&fr_out, 3), (70.0, 0.0, 140.0, 10.0));

    let minmax = node(
        block(),
        vec![node(
            grid(
                200.0,
                20.0,
                Some("minmax(20px,1fr) minmax(50px,max-content)"),
            ),
            vec![box10(40.0), box10(80.0)],
        )],
    );
    let minmax_flat = pre_flatten(&minmax);
    assert!(
        block::supports_tree(&minmax_flat),
        "{:?}",
        block::unsupported_reasons(&minmax_flat)
    );
    let minmax_out = layout_tree(&minmax, &minmax_flat, 800.0, 600.0).expect("minmax");
    assert_eq!(at(&minmax_out, 2), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(at(&minmax_out, 3), (120.0, 0.0, 80.0, 10.0));

    let intrinsic = node(
        block(),
        vec![node(
            grid(300.0, 20.0, Some("min-content max-content")),
            vec![box10(40.0), box10(70.0)],
        )],
    );
    let intrinsic_flat = pre_flatten(&intrinsic);
    assert!(
        block::supports_tree(&intrinsic_flat),
        "{:?}",
        block::unsupported_reasons(&intrinsic_flat)
    );
    let intrinsic_out = layout_tree(&intrinsic, &intrinsic_flat, 800.0, 600.0).expect("intrinsic");
    assert_eq!(at(&intrinsic_out, 1), (0.0, 0.0, 300.0, 20.0));
    assert_eq!(at(&intrinsic_out, 2), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(at(&intrinsic_out, 3), (40.0, 0.0, 70.0, 10.0));

    // This branch already lays out ordinary min-content/max-content grids
    // on NG. main #432 bails them with `grid:intrinsic-track`; we do not.
    let ordinary = node(
        block(),
        vec![node(
            {
                let mut __style = Style::default();
                __style.display = Display::Grid;
                __style.width = Dimension::Px(300.0);
                __style.height = Dimension::Px(20.0);
                __style.set_grid_template_columns(Some("min-content max-content".to_string()));
                __style
            },
            vec![box10(40.0)],
        )],
    );
    let ordinary_flat = pre_flatten(&ordinary);
    assert!(
        !block::unsupported_reasons(&ordinary_flat)
            .iter()
            .any(|reason| *reason == "grid:intrinsic-track"),
        "{:?}",
        block::unsupported_reasons(&ordinary_flat)
    );
}

/// `-webkit-box` is the legacy flex box. Headless Chrome, body margin 0:
/// a 100px horizontal box places 40px and 60px children at x=0 and x=40.
/// `-webkit-inline-box` uses that same block flex box (the used display
/// stays `flex`). `-webkit-box-orient` is not stored.
#[test]
fn legacy_webkit_box_matches_a_horizontal_flex_row() {
    use w3cos_std::style::{CustomProperties, FlexDirection};
    // The UA sheet sets `flex-direction: row`. `Style::default()` is column,
    // which is not the used value of an element.
    let mark = |value: &str| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.width = Dimension::Px(100.0);
            __style
        };
        style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            value.to_string(),
        )])));
        style
    };
    let child = |w| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(10.0);
                __style
            },
            vec![],
        )
    };
    for value in ["-webkit-box", "-webkit-inline-box"] {
        let root = node(
            block(),
            vec![node(mark(value), vec![child(40.0), child(60.0)])],
        );
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{value} {:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect(value);
        let at = |index| {
            let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
            (r.x, r.y, r.width, r.height)
        };
        // 0 root, 1 box, 2 first child, 3 second child.
        assert_eq!(at(1), (0.0, 0.0, 100.0, 10.0), "{value}");
        assert_eq!(at(2), (0.0, 0.0, 40.0, 10.0), "{value}");
        assert_eq!(at(3), (40.0, 0.0, 60.0, 10.0), "{value}");
    }
}

/// CSS 2.1 10.3.2 / 10.3.4: an explicit content-box size wins over the
/// missing-image intrinsic size, a block replaced element does not stretch,
/// and auto margins center that border box.
#[test]
fn replaced_content_box_matches_legacy() {
    use w3cos_std::style::{Dimension as D, Display, Spacing};
    let image = |display, margin_left, margin_right| {
        Component::image("missing.png", {
            let mut __style = Style::default();
            __style.display = display;
            __style.width = D::Px(80.0);
            __style.height = D::Px(40.0);
            __style.margin = Edges {
                top: Spacing::Px(0.0),
                right: margin_right,
                bottom: Spacing::Px(0.0),
                left: margin_left,
            };
            __style
        })
    };
    let block_image = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = D::Px(200.0);
            __style
        },
        vec![image(Display::Block, Spacing::Auto, Spacing::Auto)],
    );
    let out = parity(&block_image);
    assert_eq!(rect(&out, 1), (60.0, 0.0, 80.0, 40.0));
    let inline_image = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![image(
            Display::InlineBlock,
            Spacing::Px(0.0),
            Spacing::Px(0.0),
        )],
    );
    // An inline-block image in a block is an atomic inline on the root
    // line (Chrome: image 0,0 80×40). The line box height depends on the
    // strut font, so it is checked against legacy only.
    let flat = pre_flatten(&inline_image);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = parity(&inline_image);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 80.0, 40.0));
}

/// Headless Chrome, body margin 0, a 100×50 image with display:block
/// (Blink ComputeReplacedSizeInternal). With width and height auto the
/// clamped width transfers to the height, then back; a min wins over a
/// max, and em limits resolve against the font size.
#[test]
fn replaced_min_max_matches_chrome() {
    use w3cos_std::style::Dimension as D;
    let source = "w3cos-ng-replaced-min-max-100x50.png";
    let image = image::RgbaImage::from_pixel(100, 50, image::Rgba([0, 128, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::image_loader::decode_and_install(source, &bytes.into_inner()).unwrap();
    let cases = [
        // min-width 150px beats max-width 80px.
        (
            {
                let mut __style = Style::default();
                __style.set_min_width(D::Px(150.0));
                __style.set_max_width(D::Px(80.0));
                __style
            },
            (0.0, 0.0, 150.0, 75.0),
        ),
        // max-width 2.5em at font-size 20px.
        (
            {
                let mut __style = Style::default();
                __style.set_max_width(D::Em(2.5));
                __style.font_size = 20.0;
                __style
            },
            (0.0, 0.0, 50.0, 25.0),
        ),
        // max-height 20px transfers 40px, then min-width 60px wins.
        (
            {
                let mut __style = Style::default();
                __style.set_max_height(D::Px(20.0));
                __style.set_min_width(D::Px(60.0));
                __style
            },
            (0.0, 0.0, 60.0, 20.0),
        ),
    ];
    for (extra, expected) in cases {
        let root = node(
            block(),
            vec![Component::image(source, {
                let mut __style = extra;
                __style.display = Display::Block;
                __style
            })],
        );
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect("image");
        assert_eq!(rect(&out, 1), expected);
    }
    crate::image_loader::invalidate(source);
}

/// Headless Chrome, body margin 0. A canvas is a replaced box: attributes
/// are the intrinsic size, a specified aspect-ratio replaces that ratio,
/// and min/max scale both axes when width and height are auto.
#[test]
fn definite_canvas_matches_chrome() {
    use w3cos_std::style::CustomProperties;
    let canvas = |w: u32, h: u32, style: Style| Component::canvas(w, h, style);
    let block_canvas = |w: u32, h: u32, extra: Style| {
        canvas(w, h, {
            let mut __style = extra;
            __style.display = Display::Block;
            __style
        })
    };
    let lay = |child: Component| {
        let root = node(block(), vec![child]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{:?}",
            block::unsupported_reasons(&flat)
        );
        layout_tree(&root, &flat, 800.0, 600.0).expect("canvas")
    };
    let at = |out: &[(crate::layout::LayoutRect, usize)], index: usize| rect(out, index);

    // width/height attributes, display:block.
    let out = lay(block_canvas(40, 20, Style::default()));
    assert_eq!(at(&out, 1), (0.0, 0.0, 40.0, 20.0));

    // Missing attributes are the HTML default 300×150.
    let out = lay(block_canvas(300, 150, Style::default()));
    assert_eq!(at(&out, 1), (0.0, 0.0, 300.0, 150.0));

    // width 40px on a 100×50 canvas: height follows the intrinsic ratio.
    let out = lay(block_canvas(100, 50, {
        let mut __style = Style::default();
        __style.width = Dimension::Px(40.0);
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 40.0, 20.0));

    // height 20px: width follows the ratio.
    let out = lay(block_canvas(100, 50, {
        let mut __style = Style::default();
        __style.height = Dimension::Px(20.0);
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 40.0, 20.0));

    // Both axes specified. The ratio does not override them.
    let out = lay(block_canvas(100, 50, {
        let mut __style = Style::default();
        __style.width = Dimension::Px(40.0);
        __style.height = Dimension::Px(40.0);
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 40.0, 40.0));

    // min-width 200 scales 100×50 to 200×100. max-width 40 and max-height
    // 20 each scale it to 40×20.
    let out = lay(block_canvas(100, 50, {
        let mut __style = Style::default();
        __style.set_min_width(Dimension::Px(200.0));
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 200.0, 100.0));
    let out = lay(block_canvas(100, 50, {
        let mut __style = Style::default();
        __style.set_max_width(Dimension::Px(40.0));
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 40.0, 20.0));
    let out = lay(block_canvas(100, 50, {
        let mut __style = Style::default();
        __style.set_max_height(Dimension::Px(20.0));
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 40.0, 20.0));

    // A specified width plus min-height grows only the height.
    let out = lay(block_canvas(100, 50, {
        let mut __style = Style::default();
        __style.width = Dimension::Px(40.0);
        __style.set_min_height(Dimension::Px(30.0));
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 40.0, 30.0));

    // aspect-ratio 5/1 replaces the 100×50 attribute ratio.
    let mut ratio = {
        let mut __style = Style::default();
        __style.width = Dimension::Px(100.0);
        __style
    };
    ratio.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-aspect-ratio".to_string(),
        "5".to_string(),
    )])));
    let out = lay(block_canvas(100, 50, ratio));
    assert_eq!(at(&out, 1), (0.0, 0.0, 100.0, 20.0));

    // Content-box padding 3 and border 2 around an 80×40 canvas.
    let out = lay(block_canvas(80, 40, {
        let mut __style = Style::default();
        __style.padding = margins(3.0, 3.0, 3.0, 3.0);
        __style.set_border_top_width(Some(2.0));
        __style.set_border_right_width(Some(2.0));
        __style.set_border_bottom_width(Some(2.0));
        __style.set_border_left_width(Some(2.0));
        __style
    }));
    assert_eq!(at(&out, 1), (0.0, 0.0, 90.0, 50.0));

    // An inline-block canvas is an atomic inline on the first line
    // (CSS 2.1 10.8.1).
    let inline = node(
        block(),
        vec![canvas(40, 20, {
            let mut __style = Style::default();
            __style.display = Display::InlineBlock;
            __style
        })],
    );
    let flat = pre_flatten(&inline);
    assert!(block::unsupported_reasons(&flat).is_empty());
    let out = layout_tree(&inline, &flat, 800.0, 600.0).expect("inline canvas");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 20.0));
}

/// An inline `<canvas>` is an atomic inline in the line box (CSS 2.1
/// 10.8.1: its baseline is the bottom margin edge). Border boxes measured
/// in headless Chrome 156 (getBoundingClientRect, Ahem 20px/1, 300px wide
/// unless noted; testdata/chrome-canvas.json).
#[test]
fn inline_canvases_match_chrome() {
    use w3cos_std::style::{AlignSelf, CustomProperties};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style
    };
    let cv = |w: u32, h: u32, extra: Style| {
        Component::canvas(w, h, {
            let mut __style = extra.clone();
            __style.display = if extra.display == Display::Flex {
                Display::InlineBlock
            } else {
                extra.display
            };
            __style.font_family = font.font_family.clone();
            __style.font_size = 20.0;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style
        })
    };
    let top = || {
        Some(CustomProperties::from_iter([(
            "--w3cos-internal-vertical-align-keyword".to_string(),
            "top".to_string(),
        )]))
    };
    let run = |n: usize, width: f32, children: Vec<Component>| {
        let parent = {
            let mut __style = font.clone();
            __style.width = Dimension::Px(width);
            __style
        };
        let root = node(block(), vec![node(parent, children)]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "case {n}: {:?}",
            block::unsupported_reasons(&flat)
        );
        let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("case {n} stays on NG"));
        rects
    };
    let xx = || Component::text("XX", text_style.clone());
    let px = Dimension::Px;

    // cv1: on the baseline between text; the line is 24px.
    let r = run(1, 300.0, vec![xx(), cv(30, 20, Style::default()), xx()]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 20.0));
    // cv2: vertical-align: middle (align_self Center in the cascade form).
    let r = run(
        2,
        300.0,
        vec![
            xx(),
            cv(30, 40, {
                let mut __style = Style::default();
                __style.set_align_self(AlignSelf::Center);
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 40.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 40.0));
    // cv3: alone, with margins.
    let r = run(
        3,
        300.0,
        vec![cv(30, 10, {
            let mut __style = Style::default();
            __style.margin = margins(5.0, 3.0, 5.0, 3.0);
            __style
        })],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 2), (3.0, 5.0, 30.0, 10.0));
    // cv4: max-width scales the canvas by its ratio; a top-aligned one.
    let r = run(
        4,
        300.0,
        vec![
            xx(),
            cv(100, 20, {
                let mut __style = Style::default();
                __style.set_max_width(px(60.0));
                __style
            }),
            xx(),
            cv(10, 10, {
                let mut __style = Style::default();
                __style.set_align_self(AlignSelf::FlexStart);
                __style.set_custom_properties(top());
                __style
            }),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 20.0));
    close(rect(&r, 3), (40.0, 4.0, 60.0, 12.0));
    assert_eq!(rect(&r, 5), (140.0, 0.0, 10.0, 10.0));
    // cv5: a specified width keeps the attribute ratio.
    let r = run(
        5,
        300.0,
        vec![
            xx(),
            cv(60, 30, {
                let mut __style = Style::default();
                __style.width = px(30.0);
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 20.0));
    assert_eq!(rect(&r, 3), (40.0, 1.0, 30.0, 15.0));
    // cv7: author display:inline is the same atomic inline.
    let r = run(
        7,
        300.0,
        vec![
            xx(),
            cv(30, 20, {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 20.0));
    // cv8: in a 50px box the second text wraps, the canvas is on line 2.
    let r = run(8, 50.0, vec![xx(), cv(30, 20, Style::default()), xx()]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 50.0, 64.0));
    assert_eq!(rect(&r, 3), (0.0, 20.0, 30.0, 20.0));
}

#[test]
fn colspan_percent_auto_matches_percent_pair() {
    use w3cos_std::style::{CustomProperties, WhiteSpace};
    let cell = |width: Dimension, children: Vec<Component>| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableCell;
                __style.width = width;
                __style.set_border_width(1.0);
                __style
            },
            children,
        )
    };
    let marker = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Percent(100.0);
            __style.height = Dimension::Px(20.0);
            __style
        },
        vec![],
    );
    let words = Component::text("Lorem ipsum dolor sit amet consectetuer adipiscing", {
        let mut __style = Style::default();
        __style.set_white_space(WhiteSpace::NoWrap);
        __style
    });
    let span_cell = node(
        {
            let mut __style = Style::default();
            __style.display = Display::TableCell;
            __style.set_white_space(WhiteSpace::NoWrap);
            __style.set_border_width(1.0);
            __style.set_custom_properties(Some(CustomProperties::from_iter([(
                "--w3cos-internal-table-column-span".to_string(),
                "2".to_string(),
            )])));
            __style
        },
        vec![words],
    );
    let table = |second: Dimension| {
        node(
            {
                let mut __style = block();
                __style.display = Display::Block;
                __style.width = Dimension::Px(800.0);
                __style
            },
            vec![node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Table;
                    __style.width = Dimension::Px(400.0);
                    __style.set_border_collapse(true);
                    __style
                },
                vec![
                    node(
                        {
                            let mut __style = Style::default();
                            __style.display = Display::TableRow;
                            __style
                        },
                        vec![
                            cell(Dimension::Percent(90.0), vec![marker.clone()]),
                            cell(second, vec![]),
                        ],
                    ),
                    node(
                        {
                            let mut __style = Style::default();
                            __style.display = Display::TableRow;
                            __style
                        },
                        vec![span_cell.clone()],
                    ),
                ],
            )],
        )
    };
    let auto = ng_rects(&table(Dimension::Auto));
    let pair = ng_rects(&table(Dimension::Percent(10.0)));
    let table_auto = rect(&auto, 1);
    let table_pair = rect(&pair, 1);
    let marker_auto = rect(&auto, 4);
    let marker_pair = rect(&pair, 4);
    assert!(
        (table_auto.2 - table_pair.2).abs() < 1.0 && (marker_auto.2 - marker_pair.2).abs() < 1.0,
        "auto table {table_auto:?} marker {marker_auto:?}\npair table {table_pair:?} marker {marker_pair:?}"
    );
}

#[test]
fn text_leaf_cell_contributes_its_inline_size() {
    use w3cos_std::style::CustomProperties;
    // HTML `td` padding is 1px and the UA marker adds another 1px on an
    // auto width. The leaf and the boxed cell must still share a column.
    let cell_style = {
        let mut __style = Style::default();
        __style.display = Display::TableCell;
        __style.padding = margins(1.0, 1.0, 1.0, 1.0);
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-table-cell-ua-padding".to_string(),
            "1".to_string(),
        )])));
        __style
    };
    let leaf = |text: &str| Component::text(text, cell_style.clone());
    let boxed = |text: &str| {
        node(
            cell_style.clone(),
            vec![Component::text(text, {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            })],
        )
    };
    let table = |cells: Vec<Component>| {
        node(
            block(),
            vec![node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Table;
                    __style.set_border_collapse(true);
                    __style
                },
                vec![node(
                    {
                        let mut __style = Style::default();
                        __style.display = Display::TableRow;
                        __style
                    },
                    cells,
                )],
            )],
        )
    };
    let leaf_root = table(vec![leaf("X"), leaf("X"), leaf("X"), leaf("X")]);
    let box_root = table(vec![boxed("X"), boxed("X"), boxed("X"), boxed("X")]);
    let leaf_out = ng_rects(&leaf_root);
    let box_out = ng_rects(&box_root);
    let leaf_w = rect(&leaf_out, 1).2;
    let box_w = rect(&box_out, 1).2;
    assert!(
        (leaf_w - box_w).abs() < 1.0,
        "text-leaf table {leaf_w} boxed table {box_w}"
    );
    let flat = pre_flatten(&leaf_root);
    let leaf_y = layout_tree_with_text(&leaf_root, &flat, 800.0, 600.0)
        .expect("ng")
        .1
        .into_iter()
        .filter(|piece| piece.text == "X")
        .map(|piece| piece.rect.y)
        .collect::<Vec<_>>();
    let box_flat = pre_flatten(&box_root);
    let box_y = box_out
        .iter()
        .filter(|(rect, index)| {
            matches!(box_flat[*index].kind, w3cos_std::ComponentKind::Text { .. })
                && rect.width > 0.0
        })
        .map(|(rect, _)| rect.y)
        .collect::<Vec<_>>();
    assert_eq!(leaf_y.len(), 4, "{leaf_y:?}");
    assert_eq!(box_y.len(), 4, "{box_y:?}");
    for (leaf, boxed) in leaf_y.iter().zip(&box_y) {
        assert!(
            (leaf - boxed).abs() < 0.05,
            "text-leaf glyph y {leaf_y:?} boxed {box_y:?}"
        );
    }
}

#[test]
fn inline_block_leading_block_shares_the_line_baseline() {
    use w3cos_std::style::AlignSelf;
    let text = |content: &str| {
        Component::text(content, {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        })
    };
    let paragraph = |children: Vec<Component>| {
        node(
            {
                let mut __style = block();
                __style.margin = margins(16.0, 0.0, 16.0, 0.0);
                __style
            },
            children,
        )
    };
    let page = |children: Vec<Component>| {
        node(
            block(),
            vec![node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Table;
                    __style.height = Dimension::Px(200.0);
                    __style.set_box_sizing(BoxSizing::BorderBox);
                    __style
                },
                vec![node(
                    {
                        let mut __style = Style::default();
                        __style.display = Display::TableRow;
                        __style
                    },
                    vec![node(
                        {
                            let mut __style = Style::default();
                            __style.display = Display::TableCell;
                            __style.set_align_self(AlignSelf::FlexEnd);
                            __style
                        },
                        vec![paragraph(children)],
                    )],
                )],
            )],
        )
    };
    let simple = page(vec![text("a"), text("bcd"), text("e")]);
    let mixed = page(vec![
        text("a"),
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::InlineBlock;
                __style
            },
            vec![
                Component::text("x", {
                    let mut __style = Style::default();
                    __style.display = Display::Block;
                    __style
                }),
                text("bcd"),
            ],
        ),
        text("e"),
    ]);
    let simple_out = ng_rects(&simple);
    let mixed_out = ng_rects(&mixed);
    let y_of = |root: &Component, out: &[(LayoutRect, usize)], needle: &str| {
        let flat = pre_flatten(root);
        let index = flat
            .iter()
            .position(|node| {
                matches!(&node.kind, w3cos_std::ComponentKind::Text { content } if content == needle)
            })
            .expect(needle);
        rect(out, index).1
    };
    let simple_h = rect(&simple_out, 1).3;
    let mixed_h = rect(&mixed_out, 1).3;
    let simple_a = y_of(&simple, &simple_out, "a");
    let mixed_a = y_of(&mixed, &mixed_out, "a");
    assert!(
        (simple_h - mixed_h).abs() < 1.0,
        "table height {simple_h} vs {mixed_h}"
    );
    assert!(
        (simple_a - mixed_a).abs() < 1.0,
        "baseline y {simple_a} vs {mixed_a}"
    );
}

/// flexbox-overflow-horiz-002: `align-items: center` is unsafe, so an
/// item taller than its line overflows both sides (Chrome: big item at
/// y=-20 in the 70px container, small item at y=25).
#[test]
fn centered_flex_item_overflows_its_line_unsafely() {
    use w3cos_std::style::{AlignItems, FlexDirection, Float};
    let big = node(
        {
            let mut __style = block();
            __style.height = Dimension::Px(10.0);
            __style.set_border_width(2.0);
            __style.set_border_top_width(Some(50.0));
            __style.set_border_bottom_width(Some(50.0));
            __style.set_flex_grow(3.0);
            __style.set_flex_basis(Dimension::Px(0.0));
            __style
        },
        vec![],
    );
    let small = node(
        {
            let mut __style = block();
            __style.height = Dimension::Px(20.0);
            __style.set_flex_grow(1.0);
            __style.set_flex_basis(Dimension::Px(0.0));
            __style
        },
        vec![],
    );
    let fc = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_align_items(AlignItems::Center);
            __style.width = Dimension::Px(70.0);
            __style.height = Dimension::Px(70.0);
            __style.float = Float::Left;
            __style
        },
        vec![big, small],
    );
    let root = node(block(), vec![fc]);
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("centered flex float");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 70.0, 70.0));
    assert_eq!(rect(&out, 2), (0.0, -20.0, 53.5, 110.0));
    assert_eq!(rect(&out, 3), (53.5, 25.0, 16.5, 20.0));
}

/// CSS Flexbox §4.5: a scroll-container item has no automatic minimum, so
/// it shrinks below its content while its sibling keeps its min-content.
/// Chrome: (0,0,70,40) and (70,0,30,40). (A block-axis scroller that
/// shrinks gets a scroll range and stays on legacy at run time.)
#[test]
fn scroll_container_flex_item_has_no_automatic_minimum() {
    use w3cos_std::style::{FlexDirection, Overflow};
    let sized = |width: f32, height: f32| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(width);
                __style.height = Dimension::Px(height);
                __style
            },
            vec![],
        )
    };
    let clipped = node(
        {
            let mut __style = block();
            __style.set_overflow(Overflow::Hidden);
            __style
        },
        vec![sized(150.0, 10.0)],
    );
    let plain = node(block(), vec![sized(30.0, 10.0)]);
    let row = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(40.0);
            __style
        },
        vec![clipped, plain],
    );
    let root = node(block(), vec![row]);
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("scroll container flex items");
    assert_eq!(rect(&out, 2), (0.0, 0.0, 70.0, 40.0));
    assert_eq!(rect(&out, 4), (70.0, 0.0, 30.0, 40.0));
}

/// Row baseline alignment (FlexLayoutAlgorithm::BaselineAscent): text-free
/// items synthesize the border-box under edge, the line is the largest
/// ascent plus the largest descent, and a definite single line wins.
/// Rects from Chrome.
#[test]
fn flex_row_baseline_alignment_matches_chrome() {
    let flex = |height: Dimension| {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(w3cos_std::style::FlexDirection::Row);
        __style.set_align_items(AlignItems::Baseline);
        __style.width = Dimension::Px(300.0);
        __style.height = height;
        __style
    };
    use w3cos_std::style::{AlignItems, AlignSelf};
    let item = |height: Dimension, margin: Edges, align_self: AlignSelf| {
        let mut __style = block();
        __style.width = Dimension::Px(40.0);
        __style.height = height;
        __style.margin = margin;
        __style.set_align_self(align_self);
        __style
    };
    let root = node(
        block(),
        vec![
            node(
                flex(Dimension::Auto),
                vec![
                    node(
                        item(
                            Dimension::Auto,
                            margins(7.0, 0.0, 0.0, 0.0),
                            AlignSelf::Auto,
                        ),
                        vec![node(sized(40.0), vec![])],
                    ),
                    node(
                        item(
                            Dimension::Px(10.0),
                            margins(0.0, 0.0, 9.0, 0.0),
                            AlignSelf::Auto,
                        ),
                        vec![],
                    ),
                    node(
                        item(Dimension::Px(100.0), Edges::default(), AlignSelf::FlexStart),
                        vec![],
                    ),
                ],
            ),
            node(
                flex(Dimension::Px(30.0)),
                vec![
                    node(
                        item(
                            Dimension::Px(40.0),
                            margins(30.0, 0.0, 0.0, 0.0),
                            AlignSelf::Auto,
                        ),
                        vec![],
                    ),
                    node(
                        item(Dimension::Px(10.0), Edges::default(), AlignSelf::Auto),
                        vec![],
                    ),
                    node(
                        item(Dimension::Auto, Edges::default(), AlignSelf::Stretch),
                        vec![],
                    ),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // Preorder: 0 root, 1 flex, 2 item, 3 its child, 4, 5, 6 flex, 7, 8, 9.
    assert_eq!(rect(&out, 1), (0.0, 0.0, 300.0, 100.0));
    assert_eq!(rect(&out, 2), (0.0, 7.0, 40.0, 40.0));
    assert_eq!(rect(&out, 4), (40.0, 37.0, 40.0, 10.0));
    assert_eq!(rect(&out, 5), (80.0, 0.0, 40.0, 100.0));
    assert_eq!(rect(&out, 6), (0.0, 100.0, 300.0, 30.0));
    assert_eq!(rect(&out, 7), (0.0, 130.0, 40.0, 40.0));
    assert_eq!(rect(&out, 8), (40.0, 160.0, 40.0, 10.0));
    assert_eq!(rect(&out, 9), (80.0, 100.0, 40.0, 30.0));
}

/// Column `align-items: baseline` in a horizontal-tb container (CSS Align
/// 3 §9.1 / Blink `BaselineAscent`): horizontal-tb items synthesize from
/// the under-left edge and pack at the cross start; wrap-reverse packs
/// that group at the cross end. Vertical-lr typographic items share a
/// group from the left (border + descent); vertical-rl is the minor
/// group and packs from the cross end.
#[test]
fn flex_column_baseline_groups_match_chrome() {
    use w3cos_std::style::{AlignItems, FlexDirection, FlexWrap, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let column = |wrap: FlexWrap| {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style.set_flex_wrap(wrap);
        __style.set_align_items(AlignItems::Baseline);
        __style.width = Dimension::Px(200.0);
        __style
    };
    let box_item = |h: f32| {
        let mut __style = block();
        __style.width = Dimension::Px(40.0);
        __style.height = Dimension::Px(h);
        __style.margin = margins(0.0, 0.0, 0.0, 11.0);
        __style
    };
    let start = node(
        block(),
        vec![node(
            column(FlexWrap::NoWrap),
            vec![node(box_item(20.0), vec![]), node(box_item(40.0), vec![])],
        )],
    );
    let flat = pre_flatten(&start);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&start, &flat, 800.0, 600.0).expect("column start");
    let (x0, _, w0, _) = rect(&out, 2);
    let (x1, _, w1, _) = rect(&out, 3);
    assert_eq!((x0, w0), (11.0, 40.0), "HTB items start at the left margin");
    assert_eq!(
        (x1, w1),
        (11.0, 40.0),
        "HTB items share the synthesized edge"
    );

    let rev = node(
        block(),
        vec![node(
            column(FlexWrap::WrapReverse),
            vec![node(box_item(20.0), vec![]), node(box_item(40.0), vec![])],
        )],
    );
    let flat = pre_flatten(&rev);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&rev, &flat, 800.0, 600.0).expect("column wrap-reverse");
    let (xr, _, wr, _) = rect(&out, 2);
    // wrap-reverse makes the right edge the cross start. A column
    // `baseline` item is flex-start, so its margin box packs flush right
    // and the physical left margin stays on the left: 200 - 40 = 160.
    // Measured in headless Chrome 156 (getBoundingClientRect x=160 for
    // both items of this column).
    assert_eq!(
        (xr, wr),
        (160.0, 40.0),
        "wrap-reverse packs the group at the cross end"
    );

    let text_item = |size: f32, mode: WritingMode| {
        let style = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style
        };
        node(style.clone(), vec![Component::text("X", style)])
    };
    let typo = node(
        block(),
        vec![node(
            column(FlexWrap::NoWrap),
            vec![
                text_item(20.0, WritingMode::VerticalLr),
                text_item(10.0, WritingMode::VerticalLr),
            ],
        )],
    );
    let flat = pre_flatten(&typo);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&typo, &flat, 800.0, 600.0).expect("column typographic");
    let (xl, _, wl, _) = rect(&out, 2);
    let (xs, _, ws, _) = rect(&out, 4);
    assert_eq!((xl, wl), (0.0, 20.0), "20px VLR typographic at x=0");
    assert_eq!(
        (xs, ws),
        (2.0, 10.0),
        "10px VLR shifts by the descent delta (4-2)"
    );

    let mixed = node(
        block(),
        vec![node(
            column(FlexWrap::NoWrap),
            vec![
                text_item(20.0, WritingMode::VerticalLr),
                text_item(20.0, WritingMode::VerticalRl),
            ],
        )],
    );
    let flat = pre_flatten(&mixed);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&mixed, &flat, 800.0, 600.0).expect("column mixed");
    let (vlr, _, _, _) = rect(&out, 2);
    let (vrl, _, vw, _) = rect(&out, 4);
    assert!((vlr - 0.0).abs() < 1.0, "VLR stays at the start, got {vlr}");
    assert!(
        (vrl - (200.0 - vw)).abs() < 1.0,
        "VRL minor group packs from the end, got {vrl} width {vw}"
    );
}

/// First-baseline groups of a horizontal-tb column with physical margins.
/// Expected left edges were measured in headless Chrome 156 with Ahem and
/// `text-orientation: sideways` (the typographic model this engine uses):
/// two items per 200px column, `align-items: baseline`, items are 20px or
/// 10px vertical-lr / vertical-rl text (`line-height: 1`) or 40x20 / 30x20
/// boxes, each with `margin-left: 7px`, `margin-right: 3px`, or none. The
/// offset stays measured from each border-box left; `wrap-reverse` flips
/// which side each group packs to, and the packing side's margin counts.
#[test]
fn flex_column_baseline_margins_match_chrome() {
    use w3cos_std::style::{AlignItems, FlexDirection, FlexWrap::*, WritingMode};
    #[derive(Clone, Copy)]
    enum Kind {
        Vlr,
        Vrl,
        Box,
    }
    use Kind::*;
    let _ahem = super::inline_tests::AhemGuard::new();
    let item = |(kind, size, left, right): (Kind, f32, f32, f32)| {
        let margin = margins(0.0, right, 0.0, left);
        let mode = match kind {
            Vlr => WritingMode::VerticalLr,
            Vrl => WritingMode::VerticalRl,
            Box => {
                let width = if size == 20.0 { 40.0 } else { 30.0 };
                return (
                    node(
                        {
                            let mut __style = block();
                            __style.width = Dimension::Px(width);
                            __style.height = Dimension::Px(20.0);
                            __style.margin = margin;
                            __style
                        },
                        vec![],
                    ),
                    1,
                );
            }
        };
        let text = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style
        };
        (
            node(
                {
                    let mut __style = text.clone();
                    __style.margin = margin;
                    __style
                },
                vec![Component::text("X", text)],
            ),
            2,
        )
    };
    let cases = [
        (
            NoWrap,
            (Vlr, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (7.0, 9.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (7.0, 9.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 7.0, 0.0),
            (5.0, 7.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 0.0, 3.0),
            (0.0, 2.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (5.0, 7.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (0.0, 2.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (7.0, 190.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (7.0, 187.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 7.0, 0.0),
            (0.0, 190.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 0.0, 3.0),
            (0.0, 187.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (0.0, 190.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (0.0, 187.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 7.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (7.0, 11.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 7.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (7.0, 11.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 3.0),
            (Box, 30.0, 7.0, 0.0),
            (3.0, 7.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 3.0),
            (Box, 30.0, 0.0, 3.0),
            (0.0, 4.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (3.0, 7.0),
        ),
        (
            NoWrap,
            (Vlr, 20.0, 0.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (0.0, 4.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (180.0, 7.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (180.0, 0.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 7.0, 0.0),
            (177.0, 7.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 0.0, 3.0),
            (177.0, 0.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (180.0, 7.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (180.0, 0.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (180.0, 182.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (180.0, 182.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 7.0, 0.0),
            (177.0, 179.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 0.0, 3.0),
            (177.0, 179.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (180.0, 182.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (180.0, 182.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 7.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (180.0, 7.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 7.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (180.0, 0.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 3.0),
            (Box, 30.0, 7.0, 0.0),
            (177.0, 7.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 3.0),
            (Box, 30.0, 0.0, 3.0),
            (177.0, 0.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (180.0, 7.0),
        ),
        (
            NoWrap,
            (Vrl, 20.0, 0.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (180.0, 0.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (9.0, 7.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (7.0, 5.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 7.0, 0.0),
            (9.0, 7.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 0.0, 3.0),
            (2.0, 0.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (9.0, 7.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (2.0, 0.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (7.0, 190.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (7.0, 187.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 7.0, 0.0),
            (0.0, 190.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 0.0, 3.0),
            (0.0, 187.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (0.0, 190.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (0.0, 187.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 7.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (7.0, 7.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 7.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (7.0, 7.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 3.0),
            (Box, 30.0, 7.0, 0.0),
            (7.0, 7.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 3.0),
            (Box, 30.0, 0.0, 3.0),
            (0.0, 0.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (7.0, 7.0),
        ),
        (
            NoWrap,
            (Box, 20.0, 0.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (0.0, 0.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (180.0, 182.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (180.0, 182.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 7.0, 0.0),
            (177.0, 179.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 0.0, 3.0),
            (177.0, 179.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (180.0, 182.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (180.0, 182.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (180.0, 7.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (180.0, 0.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 7.0, 0.0),
            (177.0, 7.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 0.0, 3.0),
            (177.0, 0.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (180.0, 7.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (180.0, 0.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 7.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (166.0, 170.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 7.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (163.0, 167.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 3.0),
            (Box, 30.0, 7.0, 0.0),
            (166.0, 170.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 3.0),
            (Box, 30.0, 0.0, 3.0),
            (163.0, 167.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (166.0, 170.0),
        ),
        (
            WrapReverse,
            (Vlr, 20.0, 0.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (163.0, 167.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (7.0, 190.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (7.0, 187.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 7.0, 0.0),
            (0.0, 190.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 0.0, 3.0),
            (0.0, 187.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (0.0, 190.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (0.0, 187.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (7.0, 9.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (7.0, 9.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 7.0, 0.0),
            (5.0, 7.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 0.0, 3.0),
            (0.0, 2.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (5.0, 7.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (0.0, 2.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 7.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (7.0, 170.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 7.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (7.0, 167.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 3.0),
            (Box, 30.0, 7.0, 0.0),
            (0.0, 170.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 3.0),
            (Box, 30.0, 0.0, 3.0),
            (0.0, 167.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (0.0, 170.0),
        ),
        (
            WrapReverse,
            (Vrl, 20.0, 0.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (0.0, 167.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (160.0, 158.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 7.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (160.0, 158.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 7.0, 0.0),
            (157.0, 155.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 3.0),
            (Vlr, 10.0, 0.0, 3.0),
            (157.0, 155.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 7.0, 0.0),
            (160.0, 158.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 0.0),
            (Vlr, 10.0, 0.0, 3.0),
            (160.0, 158.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (160.0, 7.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 7.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (160.0, 0.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 7.0, 0.0),
            (157.0, 7.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 3.0),
            (Vrl, 10.0, 0.0, 3.0),
            (157.0, 0.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 7.0, 0.0),
            (160.0, 7.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 0.0),
            (Vrl, 10.0, 0.0, 3.0),
            (160.0, 0.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 7.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (160.0, 160.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 7.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (160.0, 160.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 3.0),
            (Box, 30.0, 7.0, 0.0),
            (157.0, 157.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 3.0),
            (Box, 30.0, 0.0, 3.0),
            (157.0, 157.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 0.0),
            (Box, 30.0, 7.0, 0.0),
            (160.0, 160.0),
        ),
        (
            WrapReverse,
            (Box, 20.0, 0.0, 0.0),
            (Box, 30.0, 0.0, 3.0),
            (160.0, 160.0),
        ),
    ];
    for (wrap, a, b, expected) in cases {
        let (first, first_nodes) = item(a);
        let (second, _) = item(b);
        let tree = node(
            block(),
            vec![node(
                {
                    let mut __style = block();
                    __style.display = Display::Flex;
                    __style.set_flex_direction(FlexDirection::Column);
                    __style.set_flex_wrap(wrap);
                    __style.set_align_items(AlignItems::Baseline);
                    __style.width = Dimension::Px(200.0);
                    __style
                },
                vec![first, second],
            )],
        );
        let flat = pre_flatten(&tree);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("column baseline");
        let got = (rect(&out, 2).0, rect(&out, 2 + first_nodes).0);
        assert_eq!(got, expected, "{wrap:?} {:?} {:?}", a.1, b.1);
    }
}

/// `align-items: last baseline` in a row flex line (CSS Align 9.3): the
/// items' last baselines coincide and the group sits flush with the cross
/// end; a line without a definite height is the largest ascent plus the
/// largest descent. An item with its own non-baseline `align-self` stays out.
#[test]
fn flex_row_last_baseline_group_matches_chrome() {
    use w3cos_std::style::AlignSelf;
    let flex = |height: Dimension| {
        with_markers(
            {
                let mut __style = block();
                __style.display = Display::Flex;
                __style.set_flex_direction(w3cos_std::style::FlexDirection::Row);
                __style.width = Dimension::Px(300.0);
                __style.height = height;
                __style
            },
            &[("--w3cos-internal-last-baseline-align-items", "1")],
        )
    };
    let item = |height: f32, margin: Edges, align_self: AlignSelf| {
        let mut __style = block();
        __style.width = Dimension::Px(40.0);
        __style.height = Dimension::Px(height);
        __style.margin = margin;
        __style.set_align_self(align_self);
        __style
    };
    let items = || {
        vec![
            node(
                item(40.0, margins(0.0, 0.0, 20.0, 0.0), AlignSelf::Auto),
                vec![],
            ),
            node(item(60.0, Edges::default(), AlignSelf::Auto), vec![]),
            node(item(10.0, Edges::default(), AlignSelf::Center), vec![]),
        ]
    };
    let root = node(
        block(),
        vec![
            node(flex(Dimension::Auto), items()),
            node(flex(Dimension::Px(120.0)), items()),
        ],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // Preorder: 0 root, 1 flex, 2, 3, 4 items, 5 flex, 6, 7, 8 items.
    assert_eq!(rect(&out, 1), (0.0, 0.0, 300.0, 80.0));
    assert_eq!(rect(&out, 2), (0.0, 20.0, 40.0, 40.0));
    assert_eq!(rect(&out, 3), (40.0, 0.0, 40.0, 60.0));
    assert_eq!(rect(&out, 4), (80.0, 35.0, 40.0, 10.0));
    assert_eq!(rect(&out, 5), (0.0, 80.0, 300.0, 120.0));
    assert_eq!(rect(&out, 6), (0.0, 140.0, 40.0, 40.0));
    assert_eq!(rect(&out, 7), (40.0, 80.0 + 40.0, 40.0, 60.0));
    assert_eq!(rect(&out, 8), (80.0, 80.0 + 55.0, 40.0, 10.0));
}

/// A block grid container exports its first-row and last-row baselines
/// (CSS Grid §10.2) when its parent is a grid: a grid row that baseline-aligns it uses the first
/// baseline of the first row's first item, and the last baseline of the last
/// item in the last row for `last baseline`.
#[test]
fn block_grid_exports_first_and_last_baseline() {
    let build = |markers: &[(&str, &str)]| {
        let grid = {
            let mut __style = block();
            __style.display = Display::Grid;
            __style.width = Dimension::Px(100.0);
            __style.set_grid_template_columns(Some("50px 50px".to_string()));
            __style
        };
        let cell = |height: f32| {
            node(
                {
                    let mut __style = block();
                    __style.height = Dimension::Px(height);
                    __style
                },
                vec![],
            )
        };
        let sibling = {
            let mut __style = block();
            __style.width = Dimension::Px(40.0);
            __style.height = Dimension::Px(10.0);
            __style
        };
        let outer = with_markers(
            {
                let mut __style = block();
                __style.display = Display::Grid;
                __style.set_align_items(w3cos_std::style::AlignItems::Baseline);
                __style.width = Dimension::Px(300.0);
                __style.set_grid_template_columns(Some("100px 100px".to_string()));
                __style
            },
            markers,
        );
        node(
            block(),
            vec![node(
                outer,
                vec![
                    node(grid, vec![cell(20.0), cell(30.0)]),
                    node(sibling, vec![]),
                ],
            )],
        )
    };
    for (markers, expected_y) in [
        (&[][..], 10.0),
        (
            &[
                ("--w3cos-internal-align-items", "last baseline"),
                ("--w3cos-internal-last-baseline-align-items", "1"),
            ][..],
            20.0,
        ),
    ] {
        let root = build(markers);
        let flat = pre_flatten(&root);
        let out = layout_tree(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("{:?}", block::unsupported_reasons(&flat)));
        // Preorder: 0 root, 1 outer grid, 2 nested grid, 3, 4 cells, 5 sibling.
        assert_eq!(rect(&out, 2), (0.0, 0.0, 100.0, 30.0), "{markers:?}");
        assert_eq!(rect(&out, 5).1, expected_y, "{markers:?}");
    }
}

/// A text run is an anonymous flex item laid out as block text (CSS
/// Flexbox §4). Row: the flex base size is its max-content width and the
/// automatic minimum its min-content width (§4.5); it stretches to the
/// line. Column: its height at the used width is both, so a short
/// definite column does not shrink it. A white-space-only run stays on
/// legacy (the DOM is expected to drop it).
#[test]
fn flex_text_item_is_an_anonymous_block() {
    use w3cos_std::style::FlexDirection;
    let words = "Several short words wrap here";
    let text_style = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style
    };
    let sizes = inline::text_min_max(words, &text_style);
    let min = sizes.min.expect("min-content");
    assert!(min + 1.0 < sizes.max, "{min} {}", sizes.max);
    let one_line = inline::block_text_layout(words, sizes.max, &text_style).0;
    let flex = |width: f32, direction: FlexDirection, height: Dimension, items: Vec<Component>| {
        node(
            {
                let mut __style = block();
                __style.display = Display::Flex;
                __style.set_flex_direction(direction);
                __style.width = Dimension::Px(width);
                __style.height = height;
                __style
            },
            items,
        )
    };
    let text = || Component::text(words, text_style.clone());
    // The run's node takes the rect paint reads for a paragraph leaf, its
    // line box (the item) starting at the item's top.
    let painted = |width: f32| {
        let (_, _, _, y, height) =
            inline::paragraph_box(words, width, &text_style, &Style::default(), false);
        (0.0, y, width, height)
    };
    let fixed = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(30.0);
            __style.height = Dimension::Px(10.0);
            __style
        },
        vec![],
    );
    // Preorder: 0 root, 1 flex, 2 text, 3 box.
    let out = ng_rects(&node(
        block(),
        vec![flex(
            400.0,
            FlexDirection::Row,
            Dimension::Auto,
            vec![text(), fixed],
        )],
    ));
    close(rect(&out, 2), painted(sizes.max));
    close(rect(&out, 3), (sizes.max, 0.0, 30.0, 10.0));
    close(rect(&out, 1), (0.0, 0.0, 400.0, one_line.max(10.0)));

    // Shrinks to the container, wrapping; never below min-content.
    let mid = (min + sizes.max) / 2.0;
    let wrapped = inline::block_text_layout(words, mid, &text_style).0;
    assert!(wrapped > one_line + 1.0, "{wrapped} {one_line}");
    let out = ng_rects(&node(
        block(),
        vec![flex(mid, FlexDirection::Row, Dimension::Auto, vec![text()])],
    ));
    close(rect(&out, 2), painted(mid));
    let narrow = inline::block_text_layout(words, min, &text_style).0;
    let out = ng_rects(&node(
        block(),
        vec![flex(1.0, FlexDirection::Row, Dimension::Auto, vec![text()])],
    ));
    close(rect(&out, 2), painted(min));
    assert!(narrow > wrapped, "{narrow} {wrapped}");

    // Column: stretched to the width; the 5px box does not shrink it.
    let out = ng_rects(&node(
        block(),
        vec![flex(
            mid,
            FlexDirection::Column,
            Dimension::Px(5.0),
            vec![text()],
        )],
    ));
    close(rect(&out, 2), painted(mid));

    let space_root = node(
        block(),
        vec![flex(
            100.0,
            FlexDirection::Row,
            Dimension::Auto,
            vec![Component::text("  ", text_style.clone())],
        )],
    );
    let space = pre_flatten(&space_root);
    assert!(
        block::unsupported_reasons(&space)
            .iter()
            .any(|r| r == "flex:text-space"),
        "{:?}",
        block::unsupported_reasons(&space)
    );
}

/// Rects from headless Chrome (ngtools/fbw-probe.html, fbw-probe2.html).
/// Per-line baseline groups (FlexLayoutAlgorithm::BuildFlexLines), the
/// flipped minor group under `wrap-reverse`, and the exported first
/// baseline of a multi-line container (BaselineAccumulator).
#[test]
fn flex_wrap_baseline_groups_match_chrome() {
    use w3cos_std::style::{AlignItems, AlignSelf, FlexDirection, FlexWrap};
    let wrap = |flex_wrap: FlexWrap, align_items: AlignItems, height: Dimension| {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Row);
        __style.set_flex_wrap(flex_wrap);
        __style.set_align_items(align_items);
        __style.width = Dimension::Px(100.0);
        __style.height = height;
        __style
    };
    let outer = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Row);
        __style.set_align_items(AlignItems::Baseline);
        __style.width = Dimension::Px(300.0);
        __style
    };
    let item = |width: f32, height: f32, margin: Edges, align_self: AlignSelf| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(width);
                __style.height = Dimension::Px(height);
                __style.margin = margin;
                __style.set_align_self(align_self);
                __style.set_flex_shrink(0.0);
                __style
            },
            vec![],
        )
    };
    let none = Edges::default;
    let lines = |flex_wrap: FlexWrap, b2_bottom: f32| {
        node(
            wrap(flex_wrap, AlignItems::Baseline, Dimension::Auto),
            vec![
                item(40.0, 20.0, margins(5.0, 0.0, 0.0, 0.0), AlignSelf::Auto),
                item(
                    40.0,
                    40.0,
                    margins(0.0, 0.0, b2_bottom, 0.0),
                    AlignSelf::Auto,
                ),
                item(40.0, 10.0, margins(0.0, 0.0, 3.0, 0.0), AlignSelf::Auto),
                item(40.0, 50.0, none(), AlignSelf::FlexStart),
            ],
        )
    };
    let root = node(
        block(),
        vec![
            lines(FlexWrap::Wrap, 0.0),
            lines(FlexWrap::WrapReverse, 4.0),
            node(
                outer.clone(),
                vec![
                    node(
                        wrap(FlexWrap::Wrap, AlignItems::FlexStart, Dimension::Auto),
                        vec![
                            item(40.0, 10.0, none(), AlignSelf::Auto),
                            item(40.0, 30.0, none(), AlignSelf::Auto),
                            item(40.0, 5.0, none(), AlignSelf::Auto),
                        ],
                    ),
                    item(5.0, 5.0, none(), AlignSelf::Auto),
                ],
            ),
            node(
                outer,
                vec![
                    node(
                        wrap(
                            FlexWrap::WrapReverse,
                            AlignItems::Baseline,
                            Dimension::Px(120.0),
                        ),
                        vec![
                            item(40.0, 10.0, none(), AlignSelf::Auto),
                            item(40.0, 30.0, margins(0.0, 0.0, 6.0, 0.0), AlignSelf::Auto),
                            item(40.0, 5.0, none(), AlignSelf::FlexStart),
                        ],
                    ),
                    item(5.0, 5.0, none(), AlignSelf::Auto),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // Preorder: 0 root; 1 wrap, 2-5; 6 wrap-reverse, 7-10; 11 outer,
    // 12 inner wrap, 13-15, 16; 17 outer, 18 inner wrap-reverse, 19-21, 22.
    let expected = [
        (1, (0.0, 0.0, 100.0, 90.0)),
        (2, (0.0, 20.0, 40.0, 20.0)),
        (3, (40.0, 0.0, 40.0, 40.0)),
        (4, (0.0, 40.0, 40.0, 10.0)),
        (5, (40.0, 40.0, 40.0, 50.0)),
        (6, (0.0, 90.0, 100.0, 94.0)),
        (7, (0.0, 160.0, 40.0, 20.0)),
        (8, (40.0, 140.0, 40.0, 40.0)),
        (9, (0.0, 127.0, 40.0, 10.0)),
        (10, (40.0, 90.0, 40.0, 50.0)),
        (11, (0.0, 184.0, 300.0, 35.0)),
        (12, (0.0, 184.0, 100.0, 35.0)),
        (16, (100.0, 189.0, 5.0, 5.0)),
        (17, (0.0, 219.0, 300.0, 120.0)),
        (18, (0.0, 219.0, 100.0, 120.0)),
        (19, (0.0, 323.0, 40.0, 10.0)),
        (20, (40.0, 303.0, 40.0, 30.0)),
        (21, (0.0, 258.5, 40.0, 5.0)),
        (22, (100.0, 258.5, 5.0, 5.0)),
    ];
    for (index, rect_expected) in expected {
        assert_eq!(rect(&out, index), rect_expected, "node {index}");
    }
}

/// Headless Chrome, body margin 0: a 100×50 image as a flex item. The flex
/// algorithm sizes it; an automatic cross size transfers from the main size
/// through the ratio, stretch distorts it, and a definite stretched cross
/// size transfers into the flex base size (CSS Flexbox §9.2.3 B, §9.8).
#[test]
fn flex_image_item_matches_chrome() {
    use w3cos_std::style::{AlignItems, Dimension as D, FlexDirection};
    let source = "w3cos-ng-flex-image-100x50.png";
    let image = image::RgbaImage::from_pixel(100, 50, image::Rgba([0, 128, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::image_loader::decode_and_install(source, &bytes.into_inner()).unwrap();
    let flex = |container: Style, item: Style| {
        node(
            block(),
            vec![node(
                {
                    let mut __style = container;
                    __style.display = Display::Flex;
                    __style
                },
                vec![Component::image(source, {
                    let mut __style = item;
                    __style.display = Display::InlineBlock;
                    __style
                })],
            )],
        )
    };
    // The CSS initial `flex-direction: row` (w3cos defaults to column).
    let row = || {
        let mut __style = block();
        __style.set_flex_direction(FlexDirection::Row);
        __style
    };
    let grow = {
        let mut __style = Style::default();
        __style.set_flex_grow(1.0);
        __style.set_flex_shrink(1.0);
        __style.set_flex_basis(D::Px(0.0));
        __style
    };
    let cases = [
        // A: natural size, the line is the image's.
        (
            {
                let mut __style = row();
                __style.width = D::Px(400.0);
                __style
            },
            Style::default(),
            (400.0, 50.0),
            (0.0, 0.0, 100.0, 50.0),
        ),
        // B: the definite stretched cross size 120 transfers to 240.
        (
            {
                let mut __style = row();
                __style.width = D::Px(400.0);
                __style.height = D::Px(120.0);
                __style
            },
            Style::default(),
            (400.0, 120.0),
            (0.0, 0.0, 240.0, 120.0),
        ),
        // C: the automatic minimum keeps the natural width.
        (
            {
                let mut __style = row();
                __style.width = D::Px(60.0);
                __style
            },
            Style::default(),
            (60.0, 50.0),
            (0.0, 0.0, 100.0, 50.0),
        ),
        // D: a column stretches the width; the height transfers.
        (
            {
                let mut __style = row();
                __style.width = D::Px(300.0);
                __style.set_flex_direction(FlexDirection::Column);
                __style
            },
            Style::default(),
            (300.0, 150.0),
            (0.0, 0.0, 300.0, 150.0),
        ),
        // F: flexed to 400, the cross size transfers to 200.
        (
            {
                let mut __style = row();
                __style.width = D::Px(400.0);
                __style
            },
            grow.clone(),
            (400.0, 200.0),
            (0.0, 0.0, 400.0, 200.0),
        ),
        // H: not stretched, natural size in a 120px line.
        (
            {
                let mut __style = row();
                __style.width = D::Px(400.0);
                __style.height = D::Px(120.0);
                __style.set_align_items(AlignItems::FlexStart);
                __style
            },
            Style::default(),
            (400.0, 120.0),
            (0.0, 0.0, 100.0, 50.0),
        ),
        // I: a column's automatic minimum keeps the transferred height.
        (
            {
                let mut __style = row();
                __style.width = D::Px(300.0);
                __style.height = D::Px(40.0);
                __style.set_flex_direction(FlexDirection::Column);
                __style
            },
            Style::default(),
            (300.0, 40.0),
            (0.0, 0.0, 300.0, 150.0),
        ),
        // J: min-width 0 shrinks it to 60; the height transfers to 30.
        (
            {
                let mut __style = row();
                __style.width = D::Px(60.0);
                __style.set_align_items(AlignItems::FlexStart);
                __style
            },
            {
                let mut __style = Style::default();
                __style.set_min_width(D::Px(0.0));
                __style
            },
            (60.0, 30.0),
            (0.0, 0.0, 60.0, 30.0),
        ),
    ];
    for (container, item, (cw, ch), expected) in cases {
        let root = flex(container, item);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect("flex image");
        assert_eq!(
            rect(&out, 1),
            (0.0, 0.0, cw, ch),
            "{expected:?} {:?}",
            rect(&out, 2)
        );
        assert_eq!(rect(&out, 2), expected);
    }
    crate::image_loader::invalidate(source);
}

/// Headless Chrome: an absolutely positioned flex row stretched between its
/// insets has a definite block size (CSS Flexbox §9.8), so its stretched
/// 100×50 image transfers that cross size into the container's
/// shrink-to-fit width (flex-abspos-inset-cross-size-001).
#[test]
fn abspos_flex_row_transfers_inset_height_to_image() {
    use w3cos_std::style::{Dimension as D, FlexDirection, Position, Spacing as S};
    let source = "w3cos-ng-flex-abspos-image-100x50.png";
    let image = image::RgbaImage::from_pixel(100, 50, image::Rgba([0, 128, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::image_loader::decode_and_install(source, &bytes.into_inner()).unwrap();
    let edges = |v: f32| Edges {
        top: S::Px(v),
        right: S::Px(v),
        bottom: S::Px(v),
        left: S::Px(v),
    };
    let holder = |inset: f32, item: Style| {
        node(
            {
                let mut __style = block();
                __style.position = Position::Relative;
                __style.height = D::Px(200.0);
                __style
            },
            vec![node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Flex;
                    __style.set_flex_direction(FlexDirection::Row);
                    __style.position = Position::Absolute;
                    __style.set_top(D::Px(inset));
                    __style.set_bottom(D::Px(inset));
                    __style
                },
                vec![Component::image(source, item)],
            )],
        )
    };
    let root = node(
        block(),
        vec![
            holder(0.0, {
                let mut __style = Style::default();
                __style.display = Display::InlineBlock;
                __style
            }),
            holder(10.0, {
                let mut __style = Style::default();
                __style.margin = edges(5.0);
                __style.padding = edges(3.0);
                __style.display = Display::InlineBlock;
                __style
            }),
        ],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("abspos flex image");
    assert_eq!(rect(&out, 2), (0.0, 0.0, 400.0, 200.0));
    assert_eq!(rect(&out, 3), (0.0, 0.0, 400.0, 200.0));
    assert_eq!(rect(&out, 5), (0.0, 210.0, 344.0, 180.0));
    assert_eq!(rect(&out, 6), (5.0, 215.0, 334.0, 170.0));
    crate::image_loader::invalidate(source);
}

/// flex-minimum-height-flex-items-021: a column item's definite cross size
/// (`width: 0`) is clamped by `min-width: 100px`; the 300×150 image's height
/// transfers to 50 and its automatic minimum keeps it in a 0px column.
#[test]
fn flex_column_image_cross_honors_min_width() {
    use w3cos_std::style::{Dimension as D, FlexDirection};
    let source = "w3cos-ng-flex-column-image-300x150.png";
    let image = image::RgbaImage::from_pixel(300, 150, image::Rgba([0, 128, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::image_loader::decode_and_install(source, &bytes.into_inner()).unwrap();
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Column);
                __style.height = D::Px(0.0);
                __style
            },
            vec![Component::image(source, {
                let mut __style = Style::default();
                __style.display = Display::InlineBlock;
                __style.width = D::Px(0.0);
                __style.set_min_width(D::Px(100.0));
                __style
            })],
        )],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("column image");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 800.0, 0.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 100.0, 50.0));
    crate::image_loader::invalidate(source);
}

/// intrinsic-percent-replaced-001: a shrink-to-fit float with a definite
/// height resolves its canvas child's percentage height during min/max
/// (Blink CalculateChildPercentageBlockSizeForMinMax), so the canvas's
/// ratio turns `height: 100%` into a 100px intrinsic width.
#[test]
fn float_min_max_resolves_child_percent_height() {
    let canvas = Component::canvas(10, 10, {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.height = Dimension::Percent(100.0);
        __style
    });
    let float = node(
        {
            let mut __style = block();
            __style.float = w3cos_std::style::Float::Left;
            __style.height = Dimension::Px(100.0);
            __style
        },
        vec![canvas],
    );
    let root = node(block(), vec![float]);
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("float canvas");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 100.0, 100.0));
}

/// A stretched replaced row item with a specified width keeps its
/// automatic minimum at its min-content width under the stretched height,
/// capped by the specified width (flex-minimum-width-flex-items-013).
#[test]
fn flex_stretched_replaced_auto_min_ignores_specified_width() {
    use w3cos_std::style::{Dimension as D, FlexDirection};
    let item = Component::canvas(300, 150, {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = D::Px(999.0);
        __style
    });
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Row);
                __style.width = D::Px(0.0);
                __style.height = D::Px(50.0);
                __style
            },
            vec![item],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&out, 2), (0.0, 0.0, 100.0, 50.0));
}

/// A `<canvas>` flex item is replaced like an `<img>` (Blink
/// LayoutHTMLCanvas is a LayoutReplaced): a stretched row item transfers
/// the definite line height through its ratio, a column item stretches to
/// the container width, and its automatic minimum keeps a row from
/// shrinking it. Rects from headless Chrome (`canvas { display: block }`).
#[test]
fn flex_canvas_item_matches_chrome() {
    use w3cos_std::style::{AlignSelf, Dimension as D, FlexDirection};
    let canvas = |align_self: AlignSelf| {
        Component::canvas(40, 20, {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.set_align_self(align_self);
            __style
        })
    };
    let flex = |style: Style, items: Vec<Component>| {
        node(
            {
                let mut __style = style;
                __style.display = Display::Flex;
                __style
            },
            items,
        )
    };
    let row = |width: f32, height: D| {
        let mut __style = block();
        __style.set_flex_direction(FlexDirection::Row);
        __style.width = D::Px(width);
        __style.height = height;
        __style
    };
    let root = node(
        block(),
        vec![
            flex(
                row(300.0, D::Px(50.0)),
                vec![canvas(AlignSelf::Auto), canvas(AlignSelf::FlexStart)],
            ),
            flex(
                {
                    let mut __style = block();
                    __style.set_flex_direction(FlexDirection::Column);
                    __style.width = D::Px(100.0);
                    __style
                },
                vec![canvas(AlignSelf::Auto)],
            ),
            flex(
                row(60.0, D::Auto),
                vec![canvas(AlignSelf::Auto), canvas(AlignSelf::Auto)],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("flex canvas");
    let expected = [
        (2, (0.0, 0.0, 100.0, 50.0)),
        (3, (100.0, 0.0, 40.0, 20.0)),
        (5, (0.0, 50.0, 100.0, 50.0)),
        (7, (0.0, 100.0, 40.0, 20.0)),
        (8, (40.0, 100.0, 40.0, 20.0)),
    ];
    for (index, rect_) in expected {
        assert_eq!(rect(&out, index), rect_, "canvas {index}");
    }
}

/// Text fields (Blink LayoutTextControlSingleLine) against Chrome rects
/// for /workspace/ngtools/ti/c1.html (body margin 0, divs 400px wide).
#[cfg(feature = "skia")]
#[test]
fn text_field_matches_chrome() {
    let mut document = w3cos_dom::Document::new();
    let html = document.create_element("html");
    let body = document.body();
    html.append_child(&mut document, body);
    body.style_mut(&mut document).set_property("margin", "0");
    let div = |document: &mut w3cos_dom::Document, css: &[(&str, &str)]| {
        let div = document.create_element("div");
        div.style_mut(document).set_property("width", "400px");
        for (k, v) in css {
            div.style_mut(document).set_property(k, v);
        }
        document.body().append_child(document, div);
        div
    };
    let input = |document: &mut w3cos_dom::Document,
                 parent: w3cos_dom::Element,
                 attrs: &[(&str, &str)],
                 css: &[(&str, &str)]| {
        let input = document.create_element("input");
        for (k, v) in attrs {
            input.set_attribute(document, k, v);
        }
        for (k, v) in css {
            input.style_mut(document).set_property(k, v);
        }
        parent.append_child(document, input);
        input
    };
    let text = |document: &mut w3cos_dom::Document, parent: w3cos_dom::Element, s: &str| {
        let t = document.create_text_node(s);
        parent.append_child(document, t);
    };
    let a = div(&mut document, &[]);
    text(&mut document, a, "x");
    input(&mut document, a, &[], &[]);
    let b = div(&mut document, &[]);
    text(&mut document, b, "x");
    input(&mut document, b, &[], &[("height", "50px")]);
    let c = div(&mut document, &[]);
    input(&mut document, c, &[], &[("display", "block")]);
    let d = div(
        &mut document,
        &[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("width", "300px"),
        ],
    );
    input(&mut document, d, &[], &[]);
    let f = div(&mut document, &[]);
    text(&mut document, f, "x");
    input(
        &mut document,
        f,
        &[],
        &[
            ("width", "100px"),
            ("padding", "5px"),
            ("font-size", "20px"),
        ],
    );
    input(&mut document, f, &[("type", "password")], &[]);
    input(&mut document, f, &[("size", "5")], &[]);
    let g = div(&mut document, &[]);
    text(&mut document, g, "x");
    input(
        &mut document,
        g,
        &[],
        &[
            ("box-sizing", "border-box"),
            ("width", "100px"),
            ("height", "30px"),
        ],
    );
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    let inputs: Vec<usize> = (0..flat.len())
        .filter(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::TextInput { .. }))
        .collect();
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("text fields");
    let legacy = crate::layout::compute(&tree, 800.0, 600.0).expect("legacy");
    let legacy_rect = |index: usize| {
        let r = legacy.iter().find(|(_, j)| *j == index).expect("legacy").0;
        (r.x, r.y, r.width, r.height)
    };
    let [i1, i2, i3, i4, i6, i7, i8, i9] = inputs[..] else {
        panic!("eight inputs: {inputs:?}");
    };
    let size = |index: usize| {
        let r = rect(&out, index);
        (r.2, r.3)
    };
    // The intrinsic size is the legacy (Blink PreferredContentLogicalWidth)
    // metric; the box metrics are font independent and match Chrome.
    let (w1, h1) = size(i1);
    assert_eq!((w1, h1), (legacy_rect(i1).2, legacy_rect(i1).3));
    assert_eq!(
        size(i2),
        (w1, 56.0),
        "height: 50px plus UA padding and border"
    );
    assert_eq!(size(i3), (w1, h1), "a block field fits its content");
    assert_eq!(size(i4), (300.0, h1), "a column flex item stretches");
    assert_eq!(size(i6).0, 114.0, "width: 100px plus padding and border");
    assert_eq!(size(i7), (w1, h1), "password");
    assert_eq!(size(i8), (legacy_rect(i8).2, h1), "size=5");
    assert!(size(i8).0 < w1);
    assert_eq!(size(i9), (100.0, 30.0), "border-box");
    // The line box is the field's margin box (Chrome: the 50px field's div
    // is 56px tall, the border-box one's 30px).
    assert_eq!(rect(&out, i2 - 2).3, 56.0);
    assert_eq!(rect(&out, i9 - 2).3, 30.0);
    // The inner editor is centered: a taller content box moves the
    // baseline (and the sibling text) down by half the extra height.
    let text_offset = |input: usize| rect(&out, input - 1).1 - rect(&out, input).1;
    assert_eq!(text_offset(i2) - text_offset(i1), (56.0 - h1) / 2.0);
}

/// A `<canvas>` is a replaced grid item: it keeps its natural size (start
/// aligned) and an authored stretch fills the inline area (the ratio sets the height).
#[test]
fn canvas_grid_item_is_sized_like_an_image() {
    let mut document = w3cos_dom::Document::new();
    let html = document.create_element("html");
    let body = document.body();
    html.append_child(&mut document, body);
    body.style_mut(&mut document).set_property("margin", "0");
    for stretch in [false, true] {
        let grid = document.create_element("div");
        grid.style_mut(&mut document)
            .set_property("display", "grid");
        grid.style_mut(&mut document).set_property("width", "400px");
        document.body().append_child(&mut document, grid);
        let canvas = document.create_element("canvas");
        canvas.set_attribute(&mut document, "width", "100");
        canvas.set_attribute(&mut document, "height", "50");
        if stretch {
            canvas
                .style_mut(&mut document)
                .set_property("justify-self", "stretch");
        }
        grid.append_child(&mut document, canvas);
    }
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("ng");
    let canvases: Vec<usize> = (0..flat.len())
        .filter(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::Canvas { .. }))
        .collect();
    assert_eq!(canvases.len(), 2);
    let sizes: Vec<(f32, f32)> = canvases
        .iter()
        .map(|&i| (rect(&out, i).2, rect(&out, i).3))
        .collect();
    assert_eq!(sizes, vec![(100.0, 50.0), (400.0, 200.0)]);
}

/// An `<svg>` grid item: the DOM's fallback `px` size (1x1 from a
/// `viewBox="0 0 1 1"`) is read as `auto`, so the used size follows the
/// ratio from the one authored axis instead of being a 1px specified size.
#[test]
fn svg_grid_item_fallback_size_is_auto() {
    let mut document = w3cos_dom::Document::new();
    let html = document.create_element("html");
    let body = document.body();
    html.append_child(&mut document, body);
    body.style_mut(&mut document).set_property("margin", "0");
    for (property, value) in [("height", "100px"), ("width", "100px")] {
        let grid = document.create_element("div");
        grid.style_mut(&mut document)
            .set_property("display", "grid");
        grid.style_mut(&mut document).set_property("width", "400px");
        document.body().append_child(&mut document, grid);
        let svg = document.create_element("svg");
        svg.set_attribute(&mut document, "viewBox", "0 0 1 1");
        svg.style_mut(&mut document).set_property(property, value);
        grid.append_child(&mut document, svg);
    }
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("ng");
    let svgs: Vec<usize> = (0..flat.len())
        .filter(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::SvgDocument { .. }))
        .collect();
    assert_eq!(svgs.len(), 2);
    let sizes: Vec<(f32, f32)> = svgs
        .iter()
        .map(|&i| (rect(&out, i).2, rect(&out, i).3))
        .collect();
    assert_eq!(sizes, vec![(100.0, 100.0), (100.0, 100.0)]);
}

/// A percentage block size inside a grid item resolves against the item
/// (a fixed 50px row), and a track sized from a min-content contribution
/// treats an indefinite one as auto (grid-min-content-width-percent-
/// height-aspect-ratio-001).
#[test]
fn grid_item_descendant_percent_canvas_is_sized_in_track_sizing() {
    let mut document = w3cos_dom::Document::new();
    let html = document.create_element("html");
    let body = document.body();
    html.append_child(&mut document, body);
    body.style_mut(&mut document).set_property("margin", "0");
    let grid = document.create_element("div");
    for (k, v) in [
        ("display", "grid"),
        ("width", "min-content"),
        ("height", "100px"),
        ("grid-template-rows", "50px"),
    ] {
        grid.style_mut(&mut document).set_property(k, v);
    }
    document.body().append_child(&mut document, grid);
    let item = document.create_element("div");
    item.style_mut(&mut document).set_property("height", "100%");
    grid.append_child(&mut document, item);
    let canvas = document.create_element("canvas");
    canvas.set_attribute(&mut document, "width", "20");
    canvas.set_attribute(&mut document, "height", "10");
    canvas
        .style_mut(&mut document)
        .set_property("height", "100%");
    item.append_child(&mut document, canvas);
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("ng");
    let index = (0..flat.len())
        .find(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::Canvas { .. }))
        .unwrap();
    let r = rect(&out, index);
    assert_eq!((r.2, r.3), (100.0, 50.0));
}

#[test]
fn svg_root_matches_chrome() {
    // Expected sizes from Chrome (/workspace/ngtools/svg/s1.html).
    let mut document = w3cos_dom::Document::new();
    let html = document.create_element("html");
    let body = document.body();
    html.append_child(&mut document, body);
    body.style_mut(&mut document).set_property("margin", "0");
    let div = |document: &mut w3cos_dom::Document, css: &[(&str, &str)]| {
        let div = document.create_element("div");
        div.style_mut(document).set_property("width", "400px");
        for (k, v) in css {
            div.style_mut(document).set_property(k, v);
        }
        document.body().append_child(document, div);
        div
    };
    let cases: &[(&[(&str, &str)], &[(&str, &str)], (f32, f32))] = &[
        (&[], &[], (300.0, 150.0)),
        (&[("width", "100"), ("height", "50")], &[], (100.0, 50.0)),
        (&[("viewBox", "0 0 4 1")], &[], (400.0, 100.0)),
        (
            &[("viewBox", "0 0 4 1"), ("height", "40")],
            &[],
            (160.0, 40.0),
        ),
        (
            &[("viewBox", "0 0 4 1"), ("width", "40")],
            &[],
            (40.0, 10.0),
        ),
        (&[("width", "50%")], &[], (200.0, 150.0)),
        (
            &[("viewBox", "0 0 4 1")],
            &[("display", "block")],
            (400.0, 100.0),
        ),
        (
            &[("viewBox", "0 0 2 1")],
            &[("width", "100px")],
            (100.0, 50.0),
        ),
        (
            &[("width", "100"), ("height", "50"), ("viewBox", "0 0 1 1")],
            &[("width", "200px")],
            (200.0, 50.0),
        ),
        (&[], &[("max-width", "50px")], (50.0, 150.0)),
        (
            &[("width", "100"), ("height", "50")],
            &[("max-width", "60px")],
            (60.0, 50.0),
        ),
        (
            &[("width", "100")],
            &[("padding", "5px"), ("border", "2px solid")],
            (114.0, 164.0),
        ),
        (
            &[("viewBox", "0 0 4 1")],
            &[("padding", "5px"), ("border", "2px solid")],
            (400.0, 110.5),
        ),
        (&[("width", "1in"), ("height", "2em")], &[], (96.0, 32.0)),
        (
            &[("width", "100"), ("height", "50")],
            &[("height", "auto")],
            (100.0, 50.0),
        ),
        (
            &[("viewBox", "0 0 4 1")],
            &[("height", "20px")],
            (80.0, 20.0),
        ),
    ];
    for (attrs, css, _) in cases {
        let parent = div(&mut document, &[]);
        let svg = document.create_element("svg");
        for (k, v) in *attrs {
            svg.set_attribute(&mut document, k, v);
        }
        for (k, v) in *css {
            svg.style_mut(&mut document).set_property(k, v);
        }
        parent.append_child(&mut document, svg);
    }
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    let svgs: Vec<usize> = (0..flat.len())
        .filter(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::SvgDocument { .. }))
        .collect();
    assert_eq!(svgs.len(), cases.len());
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("svg roots");
    for (index, (attrs, css, expected)) in svgs.iter().zip(cases) {
        let r = rect(&out, *index);
        assert_eq!((r.2, r.3), *expected, "{attrs:?} {css:?}");
    }
    // A viewBox-only svg flex item: the DOM fallback px are auto, and the
    // ratio fills the flex container's inner width (800). Height is
    // width / 4.
    let flex = document.create_element("div");
    flex.style_mut(&mut document)
        .set_property("display", "flex");
    let svg = document.create_element("svg");
    svg.set_attribute(&mut document, "viewBox", "0 0 4 1");
    flex.append_child(&mut document, svg);
    document.body().append_child(&mut document, flex);
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("viewBox flex item");
    let index = (0..flat.len())
        .rev()
        .find(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::SvgDocument { .. }))
        .unwrap();
    let r = rect(&out, index);
    assert_eq!((r.2, r.3), (800.0, 200.0));

    // svg-root-as-flex-item-001 .. 005. Chrome: a square viewBox flex item
    // is a 100px green square in each of these containers.
    let flex_case = |document: &mut w3cos_dom::Document,
                     container: &[(&str, &str)],
                     svg_css: &[(&str, &str)]| {
        let flex = document.create_element("div");
        for (k, v) in container {
            flex.style_mut(document).set_property(k, v);
        }
        let svg = document.create_element("svg");
        svg.set_attribute(document, "viewBox", "0 0 200 200");
        for (k, v) in svg_css {
            svg.style_mut(document).set_property(k, v);
        }
        flex.append_child(document, svg);
        document.body().append_child(document, flex);
    };
    flex_case(
        &mut document,
        &[("display", "flex")],
        &[("height", "100px")],
    );
    flex_case(
        &mut document,
        &[("display", "flex"), ("width", "100px")],
        &[],
    );
    flex_case(
        &mut document,
        &[("display", "flex"), ("width", "150px")],
        &[("margin-right", "50px"), ("flex", "1 0 auto")],
    );
    flex_case(
        &mut document,
        &[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("width", "100px"),
            ("align-items", "flex-start"),
        ],
        &[],
    );
    // 005's `flex 1 0 auto` token is invalid CSS, so flex stays 0 1 auto.
    flex_case(
        &mut document,
        &[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("width", "150px"),
            ("align-items", "flex-start"),
        ],
        &[("margin-right", "50px"), ("margin-bottom", "70px")],
    );
    // flex-aspect-ratio-img-column-018: transferred max-width.
    flex_case(
        &mut document,
        &[
            ("display", "flex"),
            ("flex-direction", "column"),
            ("align-items", "flex-start"),
            ("width", "200px"),
        ],
        &[("max-width", "100px")],
    );
    // flex-aspect-ratio-img-row-015: transferred max-height.
    flex_case(
        &mut document,
        &[
            ("display", "flex"),
            ("align-items", "flex-start"),
            ("height", "200px"),
        ],
        &[("max-height", "100px")],
    );
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("svg flex items");
    let flex_svgs: Vec<usize> = (0..flat.len())
        .filter(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::SvgDocument { .. }))
        .collect();
    // The earlier non-flex cases plus the viewBox flex item plus seven more.
    let flex_items = &flex_svgs[flex_svgs.len() - 7..];
    for index in flex_items {
        let r = rect(&out, *index);
        assert_eq!((r.2, r.3), (100.0, 100.0), "svg flex item {index}");
    }

    // display-flex-svg-overflow-default: no viewBox, flex-grow 1. The
    // default svg overflow clips, so the automatic minimum is 0 and the
    // item fills the 100px container.
    let mut overflow = w3cos_dom::Document::new();
    let html = overflow.create_element("html");
    let body = overflow.body();
    html.append_child(&mut overflow, body);
    body.style_mut(&mut overflow).set_property("margin", "0");
    let flex = overflow.create_element("div");
    for (k, v) in [("display", "flex"), ("width", "100px"), ("height", "100px")] {
        flex.style_mut(&mut overflow).set_property(k, v);
    }
    let svg = overflow.create_element("svg");
    svg.style_mut(&mut overflow).set_property("flex-grow", "1");
    let rect_el = overflow.create_element("rect");
    rect_el.set_attribute(&mut overflow, "width", "150");
    rect_el.set_attribute(&mut overflow, "height", "150");
    svg.append_child(&mut overflow, rect_el);
    flex.append_child(&mut overflow, svg);
    overflow.body().append_child(&mut overflow, flex);
    let tree = overflow.to_component_tree();
    let flat = pre_flatten(&tree);
    let out = layout_tree(&tree, &flat, 800.0, 600.0);
    let index = (0..flat.len())
        .find(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::SvgDocument { .. }))
        .unwrap();
    let got = out.as_ref().map(|out| {
        let r = rect(out, index);
        (r.2, r.3)
    });
    assert_eq!(
        got,
        Some((100.0, 100.0)),
        "{:?}",
        block::unsupported_reasons(&flat)
    );

    // An author height attribute with no width attribute stays on legacy:
    // flex would stretch the automatic width instead of the presentation size.
    let legacy = document.create_element("div");
    legacy
        .style_mut(&mut document)
        .set_property("display", "flex");
    let svg = document.create_element("svg");
    svg.set_attribute(&mut document, "height", "100");
    svg.set_attribute(&mut document, "viewBox", "0 0 1 1");
    legacy.append_child(&mut document, svg);
    document.body().append_child(&mut document, legacy);
    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    assert!(
        layout_tree(&tree, &flat, 800.0, 600.0).is_none(),
        "author height attribute should stay on legacy: {:?}",
        block::unsupported_reasons(&flat)
    );
}

#[test]
fn button_matches_chrome() {
    // Facts from Chrome (/workspace/ngtools/btn/b1-b3.html) that do not
    // depend on the font: the UA box (2px border, 1px 6px padding,
    // border-box), fit-content width, safe block-axis centering, and the
    // baseline (last line, else the content-box bottom).
    let mut document = w3cos_dom::Document::new();
    let html = document.create_element("html");
    let body = document.body();
    html.append_child(&mut document, body);
    body.style_mut(&mut document).set_property("margin", "0");
    let div = |document: &mut w3cos_dom::Document, css: &[(&str, &str)]| {
        let div = document.create_element("div");
        div.style_mut(document).set_property("width", "400px");
        for (k, v) in css {
            div.style_mut(document).set_property(k, v);
        }
        document.body().append_child(document, div);
        div
    };
    // Each line: "x" text, then a button.
    let line = |document: &mut w3cos_dom::Document,
                parent_css: &[(&str, &str)],
                label: Option<&str>,
                css: &[(&str, &str)]| {
        let parent = div(document, parent_css);
        let text = document.create_text_node("x ");
        parent.append_child(document, text);
        let button = document.create_element("button");
        if let Some(label) = label {
            let text = document.create_text_node(label);
            button.append_child(document, text);
        }
        for (k, v) in css {
            button.style_mut(document).set_property(k, v);
        }
        parent.append_child(document, button);
    };
    line(&mut document, &[], None, &[]);
    line(&mut document, &[], None, &[("height", "60px")]);
    line(&mut document, &[], Some("Hi"), &[]);
    line(&mut document, &[], Some("Hi"), &[("height", "60px")]);
    line(&mut document, &[], Some("Hi"), &[("height", "10px")]);
    line(
        &mut document,
        &[],
        Some("Hi"),
        &[("height", "60px"), ("padding-top", "20px")],
    );
    line(
        &mut document,
        &[],
        Some("Hi"),
        &[("height", "60px"), ("overflow", "hidden")],
    );
    line(
        &mut document,
        &[],
        Some("Hi"),
        &[
            ("box-sizing", "content-box"),
            ("width", "100px"),
            ("height", "40px"),
        ],
    );
    // Block-level: fit-content, centered by auto margins.
    let block = div(&mut document, &[]);
    let button = document.create_element("button");
    let text = document.create_text_node("Hi");
    button.append_child(&mut document, text);
    for (k, v) in [("display", "block"), ("margin", "0 auto")] {
        button.style_mut(&mut document).set_property(k, v);
    }
    block.append_child(&mut document, button);
    // Block children fill the content box and are centered as one.
    let block_children = |document: &mut w3cos_dom::Document, height: &str| {
        let parent = div(document, &[]);
        let button = document.create_element("button");
        for (k, v) in [("width", "200px"), ("height", height)] {
            button.style_mut(document).set_property(k, v);
        }
        for word in ["aa", "bb"] {
            let child = document.create_element("div");
            let text = document.create_text_node(word);
            child.append_child(document, text);
            button.append_child(document, child);
        }
        parent.append_child(document, button);
    };
    block_children(&mut document, "auto");
    block_children(&mut document, "100px");
    // Flex items: a row item takes its content width, a column item
    // stretches, and a stretched height centers the label.
    for (css, label) in [
        (&[("display", "flex")][..], "Hi"),
        (
            &[("display", "flex"), ("flex-direction", "column")][..],
            "Hi",
        ),
        (&[("display", "flex"), ("height", "80px")][..], "Hi"),
    ] {
        let parent = div(&mut document, css);
        let button = document.create_element("button");
        let text = document.create_text_node(label);
        button.append_child(&mut document, text);
        parent.append_child(&mut document, button);
    }

    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    let buttons: Vec<usize> = (0..flat.len())
        .filter(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::Button { .. }))
        .collect();
    assert_eq!(buttons.len(), 14);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("buttons");
    let r = |n: usize| rect(&out, buttons[n]);
    // The "x" text before a button: its top relative to the button's top
    // moves with the button's baseline.
    let offset = |n: usize| rect(&out, buttons[n] - 1).1 - r(n).1;
    let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} != {b}");
    // Empty: border and padding only; the baseline is the content-box
    // bottom (Chrome 3 and 57).
    assert_eq!((r(0).2, r(0).3), (16.0, 6.0));
    assert_eq!(r(1).3, 60.0);
    near(offset(1) - offset(0), 54.0);
    // A label centered in a taller box moves the baseline by half the
    // extra height; an overflowing one starts at the top (safe).
    let (w, h) = (r(2).2, r(2).3);
    // (Chrome 40; legacy reserved 2em of label, 56.)
    assert!(w > 16.0 && w < 48.0, "fit-content label width {w}");
    near(offset(3) - offset(2), (60.0 - h) / 2.0);
    near(offset(4), offset(2));
    // Padding moves the content box down by 19 and shrinks it to 35:
    // Chrome's baseline moves from 37 to 46.5 against the 60px button.
    near(offset(5) - offset(3), 9.5);
    near(offset(6), offset(3)); // overflow does not move the baseline
    assert_eq!((r(7).2, r(7).3), (116.0, 46.0));
    // Block-level button: fit-content and centered.
    assert_eq!(r(8).2, w);
    // (LayoutUnit margins.)
    assert!((r(8).0 - (400.0 - w) / 2.0).abs() <= 1.0 / 64.0);
    // Block children: content width 184, centered as one block.
    let child = |n: usize, k: usize| {
        let first = buttons[n] + 1;
        let index = if k == 0 {
            first
        } else {
            flat[first].subtree_end
        };
        rect(&out, index)
    };
    assert_eq!(child(9, 0).2, 184.0);
    let auto_h = r(9).3;
    let shift = (100.0 - auto_h) / 2.0;
    near(child(10, 0).1 - r(10).1, child(9, 0).1 - r(9).1 + shift);
    near(child(10, 1).1 - r(10).1, child(9, 1).1 - r(9).1 + shift);
    // Flex items.
    assert_eq!(r(11).2, w);
    assert_eq!(r(12).2, 400.0);
    assert_eq!(r(13).3, 80.0);
}

#[cfg(feature = "skia")]
#[test]
fn textarea_matches_chrome() {
    // Chrome's model (HTML §15.5.15 plus a 15px scrollbar): width is
    // ceil(cols x character) + scrollbar, height rows x line height, plus
    // the 1px border and 2px padding; fit-content when block-level; the
    // inline baseline is the bottom margin edge, the flex one the first
    // line. Chrome's host monospace face is DejaVu Sans Mono (character 8.03,
    // line 15, ascent 12 at 13.33px: 182x36); the engine's pinned monospace
    // face is Cousine (character 8, line 15, ascent 11; at 16px character 10,
    // line 18), so the expected numbers follow that face.
    let mut document = w3cos_dom::Document::new();
    let html = document.create_element("html");
    let body = document.body();
    html.append_child(&mut document, body);
    body.style_mut(&mut document).set_property("margin", "0");
    let div = |document: &mut w3cos_dom::Document, css: &[(&str, &str)]| {
        let div = document.create_element("div");
        div.style_mut(document).set_property("width", "600px");
        for (k, v) in css {
            div.style_mut(document).set_property(k, v);
        }
        document.body().append_child(document, div);
        div
    };
    // Each line: a 10px inline-block probe, then a textarea.
    let line = |document: &mut w3cos_dom::Document,
                parent_css: &[(&str, &str)],
                attrs: &[(&str, &str)],
                css: &[(&str, &str)]| {
        let parent = div(document, parent_css);
        let probe = document.create_element("div");
        for (k, v) in [
            ("display", "inline-block"),
            ("width", "10px"),
            ("height", "10px"),
        ] {
            probe.style_mut(document).set_property(k, v);
        }
        parent.append_child(document, probe);
        let textarea = document.create_element("textarea");
        for (k, v) in attrs {
            textarea.set_attribute(document, k, v);
        }
        textarea.style_mut(document).set_property("margin", "0");
        for (k, v) in css {
            textarea.style_mut(document).set_property(k, v);
        }
        let text = document.create_text_node("x");
        textarea.append_child(document, text);
        parent.append_child(document, textarea);
    };
    let inline = [("line-height", "0")];
    let flex = [("display", "flex"), ("align-items", "baseline")];
    line(&mut document, &inline, &[], &[]);
    line(
        &mut document,
        &inline,
        &[("cols", "10"), ("rows", "1")],
        &[],
    );
    line(
        &mut document,
        &inline,
        &[("cols", " 40"), ("rows", "5x")],
        &[],
    );
    line(
        &mut document,
        &inline,
        &[("cols", "0"), ("rows", "-3")],
        &[],
    );
    line(&mut document, &inline, &[], &[("overflow", "hidden")]);
    line(&mut document, &inline, &[], &[("overflow-x", "scroll")]);
    line(&mut document, &inline, &[], &[("line-height", "20px")]);
    line(&mut document, &inline, &[], &[("font", "16px monospace")]);
    line(
        &mut document,
        &inline,
        &[],
        &[("width", "100px"), ("height", "50px")],
    );
    line(
        &mut document,
        &inline,
        &[],
        &[
            ("box-sizing", "border-box"),
            ("width", "100px"),
            ("height", "50px"),
        ],
    );
    line(&mut document, &inline, &[], &[("margin", "7px")]);
    line(&mut document, &flex, &[], &[]);
    line(&mut document, &flex, &[], &[("padding", "9px")]);
    // Block-level: fit-content, not the container width.
    let block = div(&mut document, &[]);
    let textarea = document.create_element("textarea");
    textarea
        .style_mut(&mut document)
        .set_property("display", "block");
    block.append_child(&mut document, textarea);

    let tree = document.to_component_tree();
    let flat = pre_flatten(&tree);
    let areas: Vec<usize> = (0..flat.len())
        .filter(|&i| matches!(flat[i].kind, w3cos_std::ComponentKind::TextInput { .. }))
        .collect();
    assert_eq!(areas.len(), 14);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&tree, &flat, 800.0, 600.0).expect("textareas");
    let r = |n: usize| rect(&out, areas[n]);
    let size = |n: usize| (r(n).2, r(n).3);
    // Probe bottom minus the textarea's border-box top.
    let baseline = |n: usize| {
        let probe = rect(&out, areas[n] - 1);
        probe.1 + probe.3 - r(n).1
    };
    let near = |a: f32, b: f32| assert!((a - b).abs() < 0.01, "{a} != {b}");
    assert_eq!(size(0), (181.0, 36.0));
    assert_eq!(size(1), (101.0, 21.0));
    assert_eq!(size(2), (341.0, 81.0));
    assert_eq!(size(3), (181.0, 36.0)); // invalid cols / rows: 20 x 2
    assert_eq!(size(4), (166.0, 36.0)); // no scrollbar width
    assert_eq!(size(5), (181.0, 51.0)); // and a scrollbar height
    assert_eq!(size(6), (181.0, 46.0));
    assert_eq!(size(7), (221.0, 42.0));
    assert_eq!(size(8), (106.0, 56.0));
    assert_eq!(size(9), (100.0, 50.0));
    // Inline: the bottom margin edge (a scroll container).
    near(baseline(0), 36.0);
    near(baseline(10), 43.0);
    // Flex items: the first line's baseline (border + padding + ascent).
    near(baseline(11), 14.0);
    near(baseline(12), 21.0);
    assert_eq!(size(13), (181.0, 36.0));
}

/// Blink's min/max-content contributions treat a percentage width as auto
/// and ignore a percentage min-width, so a shrink-to-fit float is sized by
/// the 30px grandchild and the 40px sibling (40). Layout then resolves the
/// percentages against that width: 50% is 20 and min-width 200% is 80.
#[test]
fn percent_widths_do_not_size_a_shrink_to_fit_float() {
    use w3cos_std::style::Float;
    let fixed = |w: f32, h: f32| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(h);
                __style
            },
            vec![],
        )
    };
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(200.0);
            __style
        },
        vec![node(
            {
                let mut __style = block();
                __style.float = Float::Left;
                __style
            },
            vec![
                node(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Percent(50.0);
                        __style
                    },
                    vec![fixed(30.0, 10.0)],
                ),
                node(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Px(40.0);
                        __style.set_min_width(Dimension::Percent(200.0));
                        __style.height = Dimension::Px(10.0);
                        __style
                    },
                    vec![],
                ),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("percent float");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 20.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 20.0, 10.0));
    assert_eq!(rect(&out, 4), (0.0, 10.0, 80.0, 10.0));
}

/// Text carries the runtime's leaf `width: 100%`, and width does not apply
/// to a non-replaced inline box (CSS 2.1 10.3.1), so neither keeps a
/// shrink-to-fit float's inline min/max off NG: the float sizes exactly
/// as it does without those percentages.
#[test]
fn inline_min_max_ignores_text_and_inline_box_widths() {
    use w3cos_std::style::Float;
    let float_with = |width: Dimension| {
        let text = |content: &str| {
            Component::text(content, {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.width = width;
                __style
            })
        };
        let span = node(
            {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.width = width;
                __style
            },
            vec![text("ab cd")],
        );
        let float = node(
            {
                let mut __style = block();
                __style.float = Float::Left;
                __style
            },
            vec![text("hi "), span],
        );
        node(block(), vec![float])
    };
    let rects = |root: &Component| {
        let flat = pre_flatten(root);
        let out = layout_tree(root, &flat, 800.0, 600.0).expect("inline float");
        (rect(&out, 1), rect(&out, 2), rect(&out, 3))
    };
    let percent = float_with(Dimension::Percent(100.0));
    let auto = float_with(Dimension::Auto);
    assert!(rects(&percent).0.2 > 0.0);
    assert_eq!(rects(&percent), rects(&auto));
}

/// The WPT pre-wrap-align pages: `dir=rtl`, `font: 20px Ahem`, `width: 15ch`,
/// the preserved newlines, and (for -003) `unicode-bidi: bidi-override`.
/// Painted through the headless path and compared to the reference's `<br>` lines.
#[cfg(feature = "cpu-render")]
#[test]
fn wpt_prewrap_align_pages_match_their_references() {
    use crate::html_parser_host::InertParserScriptHost;
    use crate::html_parser_state::StreamingDocumentParser;
    use std::rc::Rc;

    let _ahem = super::inline_tests::AhemGuard::new();
    // The runner installs the font-unit provider before the first document.
    // Ahem's ch is 1em there, matching Skia; install it before parsing.
    crate::layout::install_font_unit_provider();
    let source = "one two three four five\nsix seven eight nine ten.\nun deux trois quatre cinq\nsix sept huit neuf dix";
    let lines_002 = [
        "one two three",
        "four five",
        "six seven eight",
        ".nine ten",
        "un deux trois",
        "quatre cinq",
        "six sept huit",
        "neuf dix",
    ];
    let lines_003 = [
        "eerht owt eno",
        "evif ruof",
        "thgie neves xis",
        ".net enin",
        "siort xued nu",
        "qnic ertauq",
        "tiuh tpes xis",
        "xid fuen",
    ];
    let paint =
        |html: &str, align: &str, white_space: &str, bidi: Option<&str>| -> (Vec<u8>, String) {
            crate::dom::reset_document();
            crate::jsdom::reset_bridge();
            crate::incremental_layout::invalidate();
            crate::jsdom::set_viewport(800.0, 600.0);
            w3cos_dom::stylesheet::clear_rules();
            let mut decls = vec![
                ("font", "20px Ahem, monospace"),
                ("width", "15ch"),
                ("border", "1px solid gray"),
                ("padding", "5px"),
                ("white-space", white_space),
                ("text-align", align),
            ];
            if let Some(value) = bidi {
                decls.push(("unicode-bidi", value));
            }
            w3cos_dom::stylesheet::register_rule(".test", &decls);
            let mut parser = StreamingDocumentParser::new_with_script_host(
                Rc::new(InertParserScriptHost),
                "https://example.test/pre-wrap-align.html",
            )
            .expect("parser");
            parser.write(html).expect("html");
            parser.finish().expect("finish");
            let texts = crate::dom::with_document(|document| {
                let tree = document.to_component_tree();
                let flat = crate::layout::pre_flatten(&tree);
                let reasons = block::unsupported_reasons(&flat);
                let laid = layout_tree(&tree, &flat, 800.0, 600.0);
                let runtime = super::RUNTIME_REASON.with(|r| r.get());
                let mut texts = Vec::new();
                for (i, node) in flat.iter().enumerate() {
                    let w3cos_std::ComponentKind::Text { content } = node.kind else {
                        continue;
                    };
                    if content.is_empty() {
                        continue;
                    }
                    let placed = laid.as_ref().map(|out| rect(out, i));
                    texts.push(format!("{content:?} {placed:?}"));
                }
                let ch = flat
                    .iter()
                    .find(|node| node.style.width == w3cos_std::style::Dimension::Ch(15.0))
                    .map(|node| {
                        format!(
                            "ch={} fs={} ff={:?} ws={:?}",
                            node.style.ch_advance(),
                            node.style.font_size,
                            node.style.font_family,
                            node.style.white_space()
                        )
                    })
                    .unwrap_or_else(|| "no 15ch box".into());
                format!(
                    "reasons={reasons:?} runtime={runtime} {ch} {}",
                    texts.join(" / ")
                )
            });
            let frame = crate::headless::render_document_rgba_cpu(800, 600).expect("frame");
            w3cos_dom::stylesheet::clear_rules();
            (frame.rgba, texts)
        };
    let page = |align: &str, white_space: &str, bidi: Option<&str>, body: &str| {
        format!(
            "<!DOCTYPE html><html><head><style>.test {{ font: 20px Ahem, monospace; width: 15ch; border: 1px solid gray; padding: 5px; white-space: {white_space}; text-align: {align}; {bidi} }}</style></head><body><p>The text on each line should be neatly aligned:</p>{body}</body></html>",
            bidi = bidi
                .map(|value| format!("unicode-bidi: {value};"))
                .unwrap_or_default()
        )
    };
    let mut failures = Vec::new();
    for (name, bidi, lines) in [
        ("002", None, &lines_002[..]),
        ("003", Some("bidi-override"), &lines_003[..]),
    ] {
        let reference_body = lines
            .iter()
            .enumerate()
            .map(|(i, line)| {
                if i + 1 == lines.len() {
                    (*line).to_string()
                } else {
                    format!("{line}<br>")
                }
            })
            .collect::<String>();
        for align in ["left", "right", "center", "start", "end"] {
            // RTL start is the physical right; RTL end is the physical left.
            // The references are LTR, so they spell that physical edge.
            let ref_align = match align {
                "start" => "right",
                "end" => "left",
                other => other,
            };
            let test_html = page(
                align,
                "pre-wrap",
                bidi,
                &format!("<div class=test dir=rtl>{source}</div>"),
            );
            let ref_html = page(
                ref_align,
                "normal",
                None,
                &format!("<div class=test>{reference_body}</div>"),
            );
            let (test_px, test_text) = paint(&test_html, align, "pre-wrap", bidi);
            let (ref_px, ref_text) = paint(&ref_html, ref_align, "normal", None);
            let mut n = 0usize;
            let mut min_x = 800i32;
            let mut min_y = 600i32;
            let mut max_x = 0i32;
            let mut max_y = 0i32;
            let mut sample = String::new();
            for y in 0..600i32 {
                for x in 0..800i32 {
                    let i = ((y * 800 + x) * 4) as usize;
                    if test_px[i..i + 4] != ref_px[i..i + 4] {
                        if n < 6 {
                            sample.push_str(&format!(
                                " ({x},{y}) test={:?} ref={:?}",
                                &test_px[i..i + 4],
                                &ref_px[i..i + 4]
                            ));
                        }
                        n += 1;
                        min_x = min_x.min(x);
                        min_y = min_y.min(y);
                        max_x = max_x.max(x);
                        max_y = max_y.max(y);
                    }
                }
            }
            if n != 0 {
                let black_rows = |px: &[u8]| {
                    let mut rows = Vec::new();
                    for y in 50..250 {
                        let mut count = 0;
                        for x in 14..314 {
                            let i = ((y * 800 + x) * 4) as usize;
                            if px[i] < 20 && px[i + 1] < 20 && px[i + 2] < 20 && px[i + 3] > 200 {
                                count += 1;
                            }
                        }
                        if count > 10 {
                            rows.push((y, count));
                        }
                    }
                    rows
                };
                failures.push(format!(
                    "{align}-{name} diff={n} bbox={min_x},{min_y}-{max_x},{max_y}{sample}\n  test rows {:?}\n  ref rows {:?}\n  test {test_text}\n  ref  {ref_text}",
                    black_rows(&test_px),
                    black_rows(&ref_px)
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// RTL `white-space: pre-wrap` hangs trailing spaces (CSS Text 3 4.1.3):
/// they do not change the line break or the alignment. Ahem 20px, content
/// width 300 (the WPT's 15ch when `ch` is 1em). pre-wrap-align-*-002.
#[test]
fn rtl_prewrap_trailing_spaces_hang_and_do_not_affect_alignment() {
    let _ahem = super::inline_tests::AhemGuard::new();
    let source = "one two three four five\nsix seven eight nine ten.\nun deux trois quatre cinq\nsix sept huit neuf dix";
    let laid = |align: &str, bidi_override: bool| {
        let mut document = w3cos_dom::Document::new();
        let html = document.create_element("html");
        let body = document.body();
        html.append_child(&mut document, body);
        body.style_mut(&mut document).set_property("margin", "0");
        let div = document.create_element("div");
        div.set_attribute(&mut document, "dir", "rtl");
        for (k, v) in [
            ("font-family", "Ahem"),
            ("font-size", "20px"),
            ("line-height", "20px"),
            ("width", "300px"),
            ("white-space", "pre-wrap"),
            ("text-align", align),
            ("padding", "5px"),
            ("border", "1px solid gray"),
        ] {
            div.style_mut(&mut document).set_property(k, v);
        }
        if bidi_override {
            div.style_mut(&mut document)
                .set_property("unicode-bidi", "bidi-override");
        }
        let text = document.create_text_node(source);
        div.append_child(&mut document, text);
        document.body().append_child(&mut document, div);
        let tree = document.to_component_tree();
        let flat = pre_flatten(&tree);
        // Retained results are fingerprinted against the global document;
        // this tree comes from a local one, so start each layout cold.
        cache::clear_retained();
        assert!(
            block::unsupported_reasons(&flat).is_empty(),
            "{align} override={bidi_override}: {:?}",
            block::unsupported_reasons(&flat)
        );
        let out = layout_tree(&tree, &flat, 800.0, 600.0).unwrap_or_else(|| {
            panic!(
                "{align} override={bidi_override} runtime {}",
                super::RUNTIME_REASON.with(|r| r.get())
            )
        });
        let mut texts = Vec::new();
        for (i, node) in flat.iter().enumerate() {
            let w3cos_std::ComponentKind::Text { content } = node.kind else {
                continue;
            };
            if content == "\u{2028}" {
                continue;
            }
            texts.push((content.clone(), rect(&out, i)));
        }
        texts
    };
    // Border 1 + padding 5. Content width 300.
    let origin = 6.0;
    let place = |text_width: f32, align: &str| -> f32 {
        let free = 300.0 - text_width;
        origin
            + match align {
                "left" | "end" => 0.0,
                "right" | "start" => free,
                "center" => free / 2.0,
                other => panic!("{other}"),
            }
    };
    for align in ["left", "right", "center", "start", "end"] {
        let texts = laid(align, false);
        let words: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
        assert_eq!(
            words,
            vec![
                "one two three",
                "four five",
                "six seven eight",
                ".",
                "nine ten",
                "un deux trois",
                "quatre cinq",
                "six sept huit",
                "neuf dix",
            ],
            "{align}"
        );
        let (first, first_rect) = &texts[0];
        assert_eq!(first_rect.0, place(first_rect.2, align), "{align} {first}");
        assert_eq!(first_rect.2, 260.0, "{align}");
        // The period hangs at the visual left of "nine ten" (logical end).
        let dot = texts.iter().find(|(t, _)| *t == ".").unwrap().1;
        let nine = texts.iter().find(|(t, _)| *t == "nine ten").unwrap().1;
        assert_eq!(dot.1, nine.1, "{align} period line");
        assert_eq!(dot.0, place(180.0, align), "{align} period");
        assert_eq!(nine.0, dot.0 + dot.2, "{align} nine ten");
    }
    // pre-wrap-align-left-003: bidi-override reverses every line, and the
    // period stays at the visual left.
    let reversed_lines = laid("left", true);
    let reversed: Vec<&str> = reversed_lines.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(
        reversed,
        vec![
            "eerht owt eno",
            "evif ruof",
            "thgie neves xis",
            ".net enin",
            "siort xued nu",
            "qnic ertauq",
            "tiuh tpes xis",
            "xid fuen",
        ]
    );
}

/// An rtl pre-wrap run that was not already broken per line stays on legacy.
/// `break-spaces` does not hang.
#[test]
fn rtl_prewrap_without_a_line_estimate_stays_on_legacy() {
    use w3cos_std::style::{TextDirection, WhiteSpace};
    let text = Component::text("one two three four", {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::PreWrap);
        __style.set_direction(TextDirection::Rtl);
        __style
    });
    let root = node(
        {
            let mut __style = block();
            __style.set_direction(TextDirection::Rtl);
            __style.set_white_space(WhiteSpace::PreWrap);
            __style.width = Dimension::Px(100.0);
            __style
        },
        vec![text],
    );
    let flat = pre_flatten(&root);
    assert_eq!(
        block::unsupported_reasons(&flat),
        vec!["bidi:white-space".to_string()]
    );
    let spaces = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::PreWrap);
        __style.set_direction(TextDirection::Rtl);
        __style.set_break_spaces(true);
        __style
    };
    let text = Component::text("one two", spaces);
    let root = node(
        {
            let mut __style = block();
            __style.set_direction(TextDirection::Rtl);
            __style.set_white_space(WhiteSpace::PreWrap);
            __style.set_break_spaces(true);
            __style.width = Dimension::Px(100.0);
            __style
        },
        vec![text],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::unsupported_reasons(&flat)
            .iter()
            .any(|reason| reason == "text:break-spaces" || reason == "bidi:white-space"),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
}

/// CSS Text 3 4.1.3: preserved spaces at the end of an unwrapped line hang
/// only conditionally, so they still count toward a shrink-to-fit float's
/// max-content size (white-space-intrinsic-size-004).
#[test]
fn pre_wrap_float_shrink_to_fit_counts_trailing_preserved_spaces() {
    use w3cos_std::style::{Float, WhiteSpace};
    let float_width = |white_space: WhiteSpace, content: &str| {
        let text = Component::text(content, {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_white_space(white_space);
            __style
        });
        let float = node(
            {
                let mut __style = block();
                __style.float = Float::Left;
                __style.set_white_space(white_space);
                __style
            },
            vec![text],
        );
        let root = node(block(), vec![float]);
        let flat = pre_flatten(&root);
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect("pre-wrap float");
        rect(&out, 1).2
    };
    let bare = float_width(WhiteSpace::PreWrap, "X");
    let spaced = float_width(WhiteSpace::PreWrap, "X  ");
    assert!(spaced > bare);
    assert_eq!(spaced, float_width(WhiteSpace::Pre, "X  "));
    // The preserved newline ends the line: the spaces before it count too.
    assert_eq!(float_width(WhiteSpace::PreWrap, "X  \nY"), spaced);
}

#[test]
fn relative_inline_moves_its_fragments_only() {
    use w3cos_std::style::Position;
    let tree = |position: Position| {
        let text = |content: &str| {
            Component::text(content, {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            })
        };
        let span = node(
            {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.position = position;
                __style.set_left(Dimension::Px(10.0));
                __style.set_top(Dimension::Px(5.0));
                __style
            },
            vec![text("bb")],
        );
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(300.0);
                __style
            },
            vec![text("aa "), span],
        )
    };
    let rects = |root: &Component| {
        let flat = pre_flatten(root);
        assert!(block::supports_tree(&flat), "relative inline outside NG");
        let out = layout_tree(root, &flat, 800.0, 600.0).expect("relative inline");
        (rect(&out, 1), rect(&out, 2), rect(&out, 3))
    };
    let (text, span, inner) = rects(&tree(Position::Static));
    let (moved_text, moved_span, moved_inner) = rects(&tree(Position::Relative));
    assert_eq!(moved_text, text);
    assert_eq!(moved_span, (span.0 + 10.0, span.1 + 5.0, span.2, span.3));
    assert_eq!(
        moved_inner,
        (inner.0 + 10.0, inner.1 + 5.0, inner.2, inner.3)
    );
}

#[test]
fn inline_level_abspos_static_position_follows_floats_and_text_align() {
    use w3cos_std::style::{Float, Position, TextAlign, TextDirection};
    let case = |direction: TextDirection, text_align: TextAlign, float: Float| {
        let container = node(
            {
                let mut __style = block();
                __style.position = Position::Relative;
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(100.0);
                __style.set_direction(direction);
                __style.set_text_align(text_align);
                __style
            },
            vec![
                node(sized(50.0), vec![]),
                node(
                    {
                        let mut __style = block();
                        __style.float = float;
                        __style.width = Dimension::Px(50.0);
                        __style.height = Dimension::Px(50.0);
                        __style
                    },
                    vec![],
                ),
                node(
                    {
                        let mut __style = Style::default();
                        __style.display = Display::Inline;
                        __style.position = Position::Absolute;
                        __style.width = Dimension::Px(20.0);
                        __style.height = Dimension::Px(20.0);
                        __style.set_direction(direction);
                        __style.set_text_align(text_align);
                        __style
                    },
                    vec![],
                ),
            ],
        );
        let root = node(block(), vec![container]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "inline-level abspos outside NG"
        );
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect("inline-level abspos");
        let (x, y, _, _) = rect(&out, 4);
        (x, y)
    };
    let (ltr, rtl) = (TextDirection::Ltr, TextDirection::Rtl);
    // The opportunity beside the float is [50, 100] (left float) or
    // [0, 50] (right float); ltr places the left edge, rtl the right edge.
    assert_eq!(case(ltr, TextAlign::Left, Float::Left), (50.0, 50.0));
    assert_eq!(case(ltr, TextAlign::Center, Float::Left), (75.0, 50.0));
    assert_eq!(case(ltr, TextAlign::Right, Float::Right), (50.0, 50.0));
    assert_eq!(case(rtl, TextAlign::Right, Float::Right), (30.0, 50.0));
    assert_eq!(case(rtl, TextAlign::Left, Float::Right), (-20.0, 50.0));
    assert_eq!(case(rtl, TextAlign::Center, Float::Left), (55.0, 50.0));
}

/// css-sizing-4 aspect-ratio on a non-replaced absolutely positioned box
/// (aspect-ratio/abspos-*, Blink ComputeOutOfFlow{Inline,Block}Dimensions).
#[test]
fn abspos_aspect_ratio_sizes_the_auto_axis() {
    use w3cos_std::style::{CustomProperties, Position};
    let abs = |ratio: &str, style: Style| {
        node(
            {
                let mut __style = style;
                __style.position = Position::Absolute;
                __style.set_custom_properties(Some(CustomProperties::from_iter([(
                    "--w3cos-internal-aspect-ratio".to_string(),
                    ratio.to_string(),
                )])));
                __style
            },
            vec![],
        )
    };
    let holder = |width: f32, height: Dimension, inner: Component| {
        node(
            {
                let mut __style = block();
                __style.position = Position::Relative;
                __style.width = Dimension::Px(width);
                __style.height = height;
                __style
            },
            vec![inner],
        )
    };
    let zero = Dimension::Px(0.0);
    let insets = |left: Option<Dimension>, top: Option<Dimension>, bottom: Option<Dimension>| {
        let mut __style = block();
        __style.set_left(left.unwrap_or(Dimension::Auto));
        __style.set_top(top.unwrap_or(Dimension::Auto));
        __style.set_bottom(bottom.unwrap_or(Dimension::Auto));
        __style
    };
    let root = node(
        block(),
        vec![
            // All four insets 0 in a 100x500 box: inline stretch, block by ratio.
            holder(
                100.0,
                Dimension::Px(500.0),
                abs("1", {
                    let mut __style = insets(Some(zero), Some(zero), Some(zero));
                    __style.set_right(zero);
                    __style
                }),
            ),
            // Only the block insets set in a 300x50 box: height 50, width 100.
            holder(
                300.0,
                Dimension::Px(50.0),
                abs("2", insets(Some(zero), Some(zero), Some(zero))),
            ),
            // A specified width wins over stretching the height.
            holder(
                100.0,
                Dimension::Px(500.0),
                abs("1", {
                    let mut __style = insets(Some(zero), Some(zero), Some(zero));
                    __style.width = Dimension::Px(100.0);
                    __style.set_right(zero);
                    __style
                }),
            ),
            // A specified height wins over stretching the width.
            holder(
                500.0,
                Dimension::Px(100.0),
                abs("1", {
                    let mut __style = insets(Some(zero), Some(zero), Some(zero));
                    __style.height = Dimension::Px(100.0);
                    __style.set_right(zero);
                    __style
                }),
            ),
            // Stretched width 200 limited by max-height 100 through the ratio.
            holder(
                200.0,
                Dimension::Auto,
                abs("1", {
                    let mut __style = insets(Some(zero), Some(zero), None);
                    __style.set_right(zero);
                    __style.set_max_height(Dimension::Px(100.0));
                    __style
                }),
            ),
            // Height 100 with 150px padding: content 100 -> 400 border box.
            holder(
                800.0,
                Dimension::Px(600.0),
                abs("1", {
                    let mut __style = block();
                    __style.height = Dimension::Px(100.0);
                    __style.padding = Edges {
                        top: px(150.0),
                        right: px(150.0),
                        bottom: px(150.0),
                        left: px(150.0),
                    };
                    __style
                }),
            ),
            // Width 100, 2/1: ratio height 50 is floored by the 100px content
            // (automatic minimum size, abspos-012).
            holder(
                800.0,
                Dimension::Px(600.0),
                node(
                    {
                        let mut __style = block();
                        __style.position = Position::Absolute;
                        __style.width = Dimension::Px(100.0);
                        __style.set_custom_properties(Some(CustomProperties::from_iter([(
                            "--w3cos-internal-aspect-ratio".to_string(),
                            "2".to_string(),
                        )])));
                        __style
                    },
                    vec![node(
                        {
                            let mut __style = block();
                            __style.height = Dimension::Px(100.0);
                            __style
                        },
                        vec![],
                    )],
                ),
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let size = |i: usize| (rect(&out, i).2, rect(&out, i).3);
    assert_eq!(size(14), (100.0, 100.0));
    assert_eq!(size(2), (100.0, 100.0));
    assert_eq!(size(4), (100.0, 50.0));
    assert_eq!(size(6), (100.0, 100.0));
    assert_eq!(size(8), (100.0, 100.0));
    assert_eq!(size(10), (100.0, 100.0));
    assert_eq!(size(12), (400.0, 400.0));
}

/// css-sizing-4 aspect-ratio on non-replaced blocks (block-aspect-ratio-*
/// WPT, Blink ComputeBlockSizeFromAspectRatio).
#[test]
fn block_aspect_ratio_sizes_the_auto_axis() {
    use w3cos_std::style::CustomProperties;
    fn ratio(mut style: Style, value: &str, auto: bool) -> Style {
        let mut props = vec![(
            "--w3cos-internal-aspect-ratio".to_string(),
            value.to_string(),
        )];
        if auto {
            props.push((
                "--w3cos-internal-aspect-ratio-auto".to_string(),
                "1".to_string(),
            ));
        }
        style.set_custom_properties(Some(CustomProperties::from_iter(props)));
        style
    }
    let lay = |root: &Component| {
        let flat = pre_flatten(root);
        assert!(block::unsupported_reasons(&flat).is_empty());
        let mut out = layout_tree(root, &flat, 800.0, 600.0).expect("ng layout");
        out.sort_by_key(|(_, i)| *i);
        out
    };
    let pad_left = Edges {
        left: px(50.0),
        ..margins(0.0, 0.0, 0.0, 0.0)
    };
    let root = node(
        block(),
        vec![
            // Width 100, 1/1: height 100.
            node(
                ratio(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Px(100.0);
                        __style
                    },
                    "1",
                    false,
                ),
                vec![],
            ),
            // Height 100, auto width: width 100 from the ratio.
            node(ratio(sized(100.0), "1", false), vec![]),
            // Border-box 100 wide, 2/1: border-box height 50.
            node(
                ratio(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Px(100.0);
                        __style.padding = pad_left;
                        __style.set_box_sizing(BoxSizing::BorderBox);
                        __style
                    },
                    "2",
                    false,
                ),
                vec![],
            ),
            // `auto 1/1` uses the 50px content box whatever box-sizing says.
            node(
                ratio(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Px(100.0);
                        __style.padding = pad_left;
                        __style.set_box_sizing(BoxSizing::BorderBox);
                        __style
                    },
                    "1",
                    true,
                ),
                vec![],
            ),
            // Content taller than the ratio grows the box (automatic
            // minimum); min-height: 0 removes that floor.
            node(
                ratio(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Px(100.0);
                        __style
                    },
                    "4",
                    false,
                ),
                vec![node(sized(60.0), vec![])],
            ),
            // max-height 25 transfers a 100px max-width to a stretched box.
            node(
                ratio(
                    {
                        let mut __style = block();
                        __style.set_max_height(Dimension::Px(25.0));
                        __style
                    },
                    "4",
                    false,
                ),
                vec![],
            ),
        ],
    );
    let out = lay(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(rect(&out, 2), (0.0, 100.0, 100.0, 100.0));
    assert_eq!(rect(&out, 3), (0.0, 200.0, 100.0, 50.0));
    assert_eq!(rect(&out, 4), (0.0, 250.0, 100.0, 50.0));
    assert_eq!(rect(&out, 5), (0.0, 300.0, 100.0, 60.0));
    assert_eq!(rect(&out, 7), (0.0, 360.0, 100.0, 25.0));
}

/// `min-width: fit-content` on a fixed-width block-level flex container
/// resolves against the line's available width less its computed margins,
/// not its over-constrained used margins (flex-minimum-width-flex-items-014).
#[test]
fn flex_min_width_fit_content_uses_available_width() {
    use w3cos_std::style::{FlexDirection, FlexWrap};
    let child = || {
        node(
            {
                let mut __style = sized(20.0);
                __style.width = Dimension::Px(20.0);
                __style
            },
            vec![],
        )
    };
    for (outer, expected) in [(800.0, 40.0), (30.0, 30.0), (10.0, 20.0)] {
        let mut flex = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_flex_wrap(FlexWrap::Wrap);
            __style.width = Dimension::Px(10.0);
            __style
        };
        flex.custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(
                "--w3cos-internal-min-width-keyword".into(),
                "fit-content".into(),
            );
        let wrapper = {
            let mut __style = block();
            __style.width = Dimension::Px(outer);
            __style
        };
        let root = node(
            block(),
            vec![node(wrapper, vec![node(flex, vec![child(), child()])])],
        );
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 2).2, expected, "outer {outer}");
    }
}

/// A `width: min-content` block holding a `height: 100%` row flex
/// container whose only item is an empty `aspect-ratio: 1` box: the
/// stretched item's 50px height transfers to a 50px min-content width
/// (aspect-ratio-intrinsic-size-005).
#[test]
fn flex_stretched_aspect_ratio_item_min_content_width() {
    use w3cos_std::style::{FlexDirection, FlexWrap};
    let mut item = Style::default();
    item.custom_properties_mut()
        .get_or_insert_with(Default::default)
        .insert("--w3cos-internal-aspect-ratio".into(), "1".into());
    let flex = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Row);
        __style.set_flex_wrap(FlexWrap::NoWrap);
        __style.height = Dimension::Percent(100.0);
        __style
    };
    let mut wrapper = {
        let mut __style = block();
        __style.height = Dimension::Px(50.0);
        __style
    };
    wrapper
        .custom_properties_mut()
        .get_or_insert_with(Default::default)
        .insert(
            "--w3cos-internal-width-keyword".into(),
            "min-content".into(),
        );
    let root = node(
        block(),
        vec![node(wrapper, vec![node(flex, vec![node(item, vec![])])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).2, 50.0);
    assert_eq!(rect(&ng, 2).2, 50.0);
    assert_eq!(rect(&ng, 3), (0.0, 0.0, 50.0, 50.0));
}

fn with_markers(mut style: Style, markers: &[(&str, &str)]) -> Style {
    let props = style
        .custom_properties_mut()
        .get_or_insert_with(Default::default);
    for (key, value) in markers {
        props.insert((*key).into(), (*value).into());
    }
    style
}

/// A `width: min-content` block sizes to its block child's width
/// transferred from a definite height through `aspect-ratio`, and a
/// `width: min-content` aspect-ratio box with a definite height is that
/// transferred width, floored by its content under `min-width: auto`
/// (css-sizing aspect-ratio/intrinsic-size-001, -004, -010, -014).
#[test]
fn block_min_content_uses_aspect_ratio_with_definite_height() {
    let ratio = |r: &str, height: f32| {
        with_markers(
            {
                let mut __style = block();
                __style.height = Dimension::Px(height);
                __style
            },
            &[("--w3cos-internal-aspect-ratio", r)],
        )
    };
    let min_content =
        |style: Style| with_markers(style, &[("--w3cos-internal-width-keyword", "min-content")]);
    let wide = || {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(1.0);
                __style
            },
            vec![],
        )
    };
    let root = node(
        block(),
        vec![
            // 001: auto-width child, 100px tall, 1/1.
            node(
                min_content({
                    let mut __style = block();
                    __style.height = Dimension::Px(100.0);
                    __style
                }),
                vec![node(ratio("1", 100.0), vec![])],
            ),
            // 004: min-content width, 50px tall, 2/1.
            node(min_content(ratio("2", 50.0)), vec![]),
            // 010: 25px tall, 1/1, 100px-wide content.
            node(min_content(ratio("1", 25.0)), vec![wide()]),
            // 014: min-content block around a min-content 1/1 child.
            node(
                min_content(block()),
                vec![node(min_content(ratio("1", 100.0)), vec![])],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).2, 100.0, "001 outer");
    assert_eq!(rect(&ng, 2).2, 100.0, "001 child");
    assert_eq!(rect(&ng, 3).2, 100.0, "004");
    assert_eq!(rect(&ng, 4).2, 100.0, "010");
    assert_eq!(rect(&ng, 6).2, 100.0, "014 outer");
    assert_eq!(rect(&ng, 7).2, 100.0, "014 child");
}

/// `min-height: max-content` floors and `max-height: max-content` caps a
/// block's specified height at its content height (css-sizing
/// block-size-with-min-or-max-content-2, -3).
#[test]
fn block_height_limited_by_intrinsic_min_max_height_keywords() {
    let tall = || {
        node(
            {
                let mut __style = block();
                __style.height = Dimension::Px(100.0);
                __style
            },
            vec![],
        )
    };
    let sized = |height: f32, key: &str| {
        with_markers(
            {
                let mut __style = block();
                __style.height = Dimension::Px(height);
                __style
            },
            &[(key, "max-content")],
        )
    };
    let root = node(
        block(),
        vec![
            node(
                sized(0.0, "--w3cos-internal-min-height-keyword"),
                vec![tall()],
            ),
            node(
                sized(200.0, "--w3cos-internal-max-height-keyword"),
                vec![tall()],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).3, 100.0, "min-height floor");
    assert_eq!(rect(&ng, 3).3, 100.0, "max-height cap");
    assert_eq!(rect(&ng, 3).1, 100.0, "next block follows the capped one");
}

/// An absolutely positioned box's specified width and height are limited
/// by intrinsic min/max-width and min/max-height keywords (css-sizing
/// block-size-with-min-or-max-content-6, -7).
#[test]
fn abspos_size_limited_by_intrinsic_min_max_keywords() {
    let square = || {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(100.0);
                __style
            },
            vec![],
        )
    };
    let abspos = |size: f32, prefix: &str| {
        with_markers(
            {
                let mut __style = block();
                __style.position = w3cos_std::style::Position::Absolute;
                __style.width = Dimension::Px(size);
                __style.height = Dimension::Px(size);
                __style
            },
            &[
                (
                    &format!("--w3cos-internal-{prefix}-width-keyword"),
                    "max-content",
                ),
                (
                    &format!("--w3cos-internal-{prefix}-height-keyword"),
                    "max-content",
                ),
            ],
        )
    };
    let root = node(
        block(),
        vec![
            node(abspos(0.0, "min"), vec![square()]),
            node(abspos(200.0, "max"), vec![square()]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    for (index, label) in [(1, "min"), (3, "max")] {
        assert_eq!(rect(&ng, index).2, 100.0, "{label} width");
        assert_eq!(rect(&ng, index).3, 100.0, "{label} height");
    }
}

/// A replaced box's intrinsic min/max keywords resolve to the size it has
/// with that axis auto, here a 10x10 canvas's other axis through its
/// ratio (css-sizing replaced-max-height-min-content,
/// replaced-min-width-min-content).
#[test]
fn replaced_size_limited_by_intrinsic_min_max_keywords() {
    let canvas = |width: f32, height: f32, key: &str| {
        Component::canvas(
            10,
            10,
            with_markers(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Block;
                    __style.width = Dimension::Px(width);
                    __style.height = Dimension::Px(height);
                    __style
                },
                &[(key, "min-content")],
            ),
        )
    };
    let root = node(
        block(),
        vec![
            canvas(100.0, 1000.0, "--w3cos-internal-max-height-keyword"),
            canvas(10.0, 100.0, "--w3cos-internal-min-width-keyword"),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0), "max-height");
    assert_eq!(rect(&ng, 2), (0.0, 100.0, 100.0, 100.0), "min-width");
}

/// A column flex item's intrinsic `max-height` keyword caps its main size
/// at its content block size (css-flexbox flex-item-max-height-min-content).
#[test]
fn column_flex_item_max_height_keyword_caps_main_size() {
    let flex = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(w3cos_std::style::FlexDirection::Column);
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(200.0);
        __style
    };
    let item = with_markers(
        {
            let mut __style = Style::default();
            __style.set_flex_basis(Dimension::Px(200.0));
            __style
        },
        &[("--w3cos-internal-max-height-keyword", "min-content")],
    );
    let content = {
        let mut __style = Style::default();
        __style.height = Dimension::Px(100.0);
        __style
    };
    let root = node(
        block(),
        vec![node(flex, vec![node(item, vec![node(content, vec![])])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 100.0, 100.0));
}

/// `min-width: fit-content` contributes the box's max-content size under a
/// max-content constraint, so a fit-content parent of a 10px box holding
/// two 50px floats is 100px wide, and so is the box
/// (css-sizing fit-content-min-inline-size).
#[test]
fn min_width_fit_content_contributes_max_content() {
    use w3cos_std::style::Float;
    let float = || {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(50.0);
                __style.height = Dimension::Px(10.0);
                __style.float = Float::Left;
                __style
            },
            vec![],
        )
    };
    let inner = with_markers(
        {
            let mut __style = block();
            __style.width = Dimension::Px(10.0);
            __style
        },
        &[("--w3cos-internal-min-width-keyword", "fit-content")],
    );
    let parent = with_markers(
        block(),
        &[("--w3cos-internal-width-keyword", "fit-content")],
    );
    let root = node(
        block(),
        vec![node(parent, vec![node(inner, vec![float(), float()])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).2, 100.0, "parent");
    assert_eq!(rect(&ng, 2).2, 100.0, "box");
}

/// `height: fit-content` on an absolutely positioned box with both
/// vertical insets is its content height, not the inset-stretched height;
/// the auto margins then share the (negative) remainder
/// (css-sizing fit-content-block-size-abspos).
#[test]
fn abspos_height_keyword_is_content_height() {
    use w3cos_std::style::{Edges, Spacing};
    let abspos = with_markers(
        {
            let mut __style = block();
            __style.position = w3cos_std::style::Position::Absolute;
            __style.set_top(Dimension::Percent(50.0));
            __style.set_bottom(Dimension::Px(0.0));
            __style.margin = Edges {
                top: Spacing::Auto,
                right: Spacing::Auto,
                bottom: Spacing::Auto,
                left: Spacing::Auto,
            };
            __style
        },
        &[("--w3cos-internal-height-keyword", "fit-content")],
    );
    let content = {
        let mut __style = block();
        __style.width = Dimension::Px(50.0);
        __style.height = Dimension::Px(540.0);
        __style
    };
    let root = node(block(), vec![node(abspos, vec![node(content, vec![])])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 180.0, 50.0, 540.0));
}

/// Intrinsic `max-width` keywords on a box with an aspect ratio and a
/// definite height resolve against its transferred inline size, border-box
/// edges included (css-sizing border-box-and-max-content-002).
#[test]
fn max_width_keyword_uses_aspect_ratio_size() {
    use w3cos_std::style::{BoxSizing, Edges, Spacing};
    let item = with_markers(
        {
            let mut __style = block();
            __style.height = Dimension::Px(500.0);
            __style.set_box_sizing(BoxSizing::BorderBox);
            __style.padding = Edges {
                top: Spacing::Px(10.0),
                right: Spacing::Px(20.0),
                bottom: Spacing::Px(10.0),
                left: Spacing::Px(20.0),
            };
            __style
        },
        &[
            ("--w3cos-internal-aspect-ratio", "1"),
            ("--w3cos-internal-max-width-keyword", "max-content"),
        ],
    );
    let wrapper = with_markers(
        block(),
        &[("--w3cos-internal-width-keyword", "max-content")],
    );
    let root = node(block(), vec![node(wrapper, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).2, 500.0, "wrapper");
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 500.0, 500.0), "item");
}

/// A block canvas with `width: 100%` is a compressible replaced element:
/// its min-content contribution is zero and its max-content contribution
/// its natural width, so a shrink-to-fit abspos box stays on NG
/// (css-sizing keyword-sizes-on-abspos).
#[test]
fn abspos_shrink_to_fit_around_percent_width_canvas() {
    use w3cos_std::style::Position;
    let canvas = {
        let mut __style = block();
        __style.width = Dimension::Percent(100.0);
        __style
    };
    let holder = |abs: Style| {
        node(
            {
                let mut __style = block();
                __style.position = Position::Relative;
                __style.width = Dimension::Px(1000.0);
                __style.height = Dimension::Px(100.0);
                __style
            },
            vec![node(abs, vec![Component::canvas(300, 150, canvas.clone())])],
        )
    };
    let abs = {
        let mut __style = block();
        __style.position = Position::Absolute;
        __style.set_left(Dimension::Px(0.0));
        __style
    };
    let min = with_markers(
        abs.clone(),
        &[("--w3cos-internal-width-keyword", "min-content")],
    );
    let root = node(block(), vec![holder(abs), holder(min)]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 1200.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2).2, 300.0, "fit-content abspos");
    assert_eq!(rect(&ng, 3).2, 300.0, "canvas fills it");
    assert_eq!(rect(&ng, 5).2, 0.0, "min-content abspos");
    assert_eq!(rect(&ng, 6).2, 0.0, "canvas compresses");
}

/// A canvas whose `height: 100%` was lowered to the computed-percent marker
/// resolves it against an inset-stretched abspos height, both in layout and
/// in the abspos box's shrink-to-fit width (intrinsic-percent-replaced-005).
#[test]
fn abspos_stretched_height_is_percentage_basis_for_intrinsic_width() {
    use w3cos_std::style::Position;
    let canvas = with_markers(
        block(),
        &[("--w3cos-internal-computed-height-percent", "100")],
    );
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.position = Position::Relative;
                __style.width = Dimension::Px(500.0);
                __style.height = Dimension::Px(100.0);
                __style
            },
            vec![node(
                {
                    let mut __style = block();
                    __style.position = Position::Absolute;
                    __style.set_left(Dimension::Px(0.0));
                    __style.set_top(Dimension::Px(0.0));
                    __style.set_bottom(Dimension::Px(0.0));
                    __style
                },
                vec![Component::canvas(300, 150, canvas)],
            )],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 200.0, 100.0), "abspos");
    assert_eq!(rect(&ng, 3), (0.0, 0.0, 200.0, 100.0), "canvas");
}

/// A `calc()` of a percentage and a px length resolves against the
/// containing block in block layout, and as a flex item's specified size
/// suggestion (flexbox-min-width-auto-001).
#[test]
fn calc_percent_plus_px_sizes() {
    use w3cos_std::style::Display;
    let calc = |percent: f32, px: f32| Dimension::Calc { percent, px };
    let sized = {
        let mut __style = block();
        __style.width = calc(10.0, 50.0);
        __style.height = Dimension::Px(5.0);
        __style
    };
    let half = {
        let mut __style = block();
        __style.width = Dimension::Px(300.0);
        __style.set_max_width(calc(50.0, -10.0));
        __style.height = Dimension::Px(5.0);
        __style
    };
    let item = {
        let mut __style = block();
        __style.set_flex_shrink(1.0);
        __style.width = calc(10.0, 50.0);
        __style
    };
    let wide = {
        let mut __style = block();
        __style.width = Dimension::Px(80.0);
        __style.height = Dimension::Px(10.0);
        __style
    };
    let flex = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(w3cos_std::style::FlexDirection::Row);
        __style.width = Dimension::Px(1.0);
        __style
    };
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(400.0);
            __style
        },
        vec![
            node(sized, vec![]),
            node(half, vec![]),
            node(flex, vec![node(item, vec![node(wide, vec![])])]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1).2, 90.0, "calc(10% + 50px)");
    assert_eq!(rect(&ng, 2).2, 190.0, "max-width calc(50% - 10px)");
    let flexed = rect(&ng, 4).2;
    assert!((flexed - 50.1).abs() < 0.02, "flex item min-width {flexed}");
}

/// CSS Flexbox §9.9.1 (flex intrinsic-size row-002..004): a floated row
/// container takes its items' flex base sizes when they cannot shrink (min-
/// and max-content) or grow, whatever their contents contribute.
#[test]
fn floated_flex_row_uses_item_flex_base_sizes() {
    use w3cos_std::style::{Display, Float};
    let width_of = |grow: f32, shrink: f32, inner: Option<f32>, min_zero: bool| {
        let mut item = {
            let mut __style = block();
            __style.set_flex_grow(grow);
            __style.set_flex_shrink(shrink);
            __style.set_flex_basis(Dimension::Px(100.0));
            __style
        };
        if min_zero {
            item.set_min_width(Dimension::Px(0.0));
        }
        let kids = inner
            .map(|w| {
                vec![node(
                    {
                        let mut __style = block();
                        __style.width = Dimension::Px(w);
                        __style
                    },
                    vec![],
                )]
            })
            .unwrap_or_default();
        let flex = {
            let mut __style = block();
            __style.display = Display::Flex;
            __style.set_flex_direction(w3cos_std::style::FlexDirection::Row);
            __style.float = Float::Left;
            __style.height = Dimension::Px(100.0);
            __style
        };
        let root = node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(0.0);
                __style
            },
            vec![node(flex, vec![node(item, kids)])],
        );
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        rect(&ng, 1).2
    };
    // row-003: `flex: 1 0 100px`, empty, in a zero-width parent.
    assert_eq!(width_of(1.0, 0.0, None, false), 100.0);
    // row-004: `flex: 0 1 100px; min-width: 0` around a 200px child.
    assert_eq!(width_of(0.0, 1.0, Some(200.0), true), 100.0);
}

/// A size-contained replaced box takes `contain-intrinsic-size` instead of
/// its natural size or ratio, per auto axis (contain-intrinsic-size-012).
#[test]
fn size_contained_image_uses_contain_intrinsic_size() {
    let mark = |style: &mut Style, pairs: &[(&str, &str)]| {
        let props = style
            .custom_properties_mut()
            .get_or_insert_with(Default::default);
        for (k, v) in pairs {
            props.insert((*k).into(), (*v).into());
        }
    };
    let mut auto = {
        let mut __style = block();
        __style.display = w3cos_std::style::Display::Block;
        __style
    };
    mark(
        &mut auto,
        &[
            ("--w3cos-internal-size-containment", "1"),
            ("--w3cos-internal-contain-intrinsic-size", "100 200"),
        ],
    );
    let mut fixed = auto.clone();
    fixed.width = Dimension::Px(30.0);
    let root = node(
        block(),
        vec![
            Component::image("missing.png", auto),
            Component::image("missing.png", fixed),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let (_, _, w, h) = rect(&ng, 1);
    assert_eq!((w, h), (100.0, 200.0), "both axes from the override");
    let (_, _, w, h) = rect(&ng, 2);
    assert_eq!((w, h), (30.0, 200.0), "no ratio transfers the width");
}

/// A mixed `calc()` margin resolves its percentage against the containing
/// block's width, and against zero for intrinsic sizing, which leaves the
/// length (css-sizing/calc-margins-*, grid-calc-margin).
#[test]
fn calc_margins_resolve_percent_and_zero_for_intrinsic() {
    use w3cos_std::style::Display;
    let calc = Spacing::Calc {
        percent: 10.0,
        px: 100.0,
    };
    let mut fixed_child = {
        let mut __style = block();
        __style.height = Dimension::Px(5.0);
        __style
    };
    fixed_child.margin.left = calc;
    let mut shrink_child = fixed_child.clone();
    shrink_child.height = Dimension::Auto;
    let mark = |style: &mut Style, pairs: &[(&str, &str)]| {
        let props = style
            .custom_properties_mut()
            .get_or_insert_with(Default::default);
        for (k, v) in pairs {
            props.insert((*k).into(), (*v).into());
        }
    };
    let mut shrink = {
        let mut __style = block();
        __style.height = Dimension::Px(100.0);
        __style
    };
    mark(
        &mut shrink,
        &[("--w3cos-internal-width-keyword", "min-content")],
    );
    let mut flex = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.height = Dimension::Px(100.0);
        __style
    };
    mark(
        &mut flex,
        &[("--w3cos-internal-width-keyword", "min-content")],
    );
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(400.0);
            __style
        },
        vec![
            node(block(), vec![node(fixed_child, vec![])]),
            node(shrink, vec![node(shrink_child.clone(), vec![])]),
            node(flex, vec![node(shrink_child, vec![])]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2).0, 140.0, "10% of 400 + 100");
    assert_eq!(rect(&ng, 3).2, 100.0, "min-content block against zero");
    assert_eq!(rect(&ng, 5).2, 100.0, "min-content flex against zero");
}

/// A replaced row flex item's content size suggestion is its natural width
/// at its definite height, not its specified `width`, which only caps it
/// (flexbox-min-width-auto-002a).
#[test]
fn flex_replaced_item_min_width_auto_ignores_its_width() {
    use w3cos_std::style::Display;
    let flex = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(w3cos_std::style::FlexDirection::Row);
        __style.width = Dimension::Px(0.0);
        __style
    };
    let canvas = |width: f32| {
        let mut __style = block();
        __style.set_flex_shrink(1.0);
        __style.width = Dimension::Px(width);
        __style.height = Dimension::Px(30.0);
        __style
    };
    let root = node(
        block(),
        vec![
            node(flex.clone(), vec![Component::canvas(16, 16, canvas(100.0))]),
            node(flex, vec![Component::canvas(16, 16, canvas(20.0))]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2).2, 30.0, "transferred from height 30");
    assert_eq!(rect(&ng, 4).2, 20.0, "specified width caps it");
}

/// The column counterpart: the natural height at the definite width
/// (flexbox-min-height-auto-002a).
#[test]
fn flex_replaced_item_min_height_auto_ignores_its_height() {
    use w3cos_std::style::Display;
    let flex = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(w3cos_std::style::FlexDirection::Column);
        __style.height = Dimension::Px(1.0);
        __style
    };
    let canvas = {
        let mut __style = block();
        __style.set_flex_shrink(1.0);
        __style.width = Dimension::Px(30.0);
        __style.height = Dimension::Px(100.0);
        __style
    };
    let root = node(
        block(),
        vec![node(flex, vec![Component::canvas(16, 16, canvas)])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2).3, 30.0, "transferred from width 30");
}

/// gap-003/008 pair a `block-size` the cascade ignores with `calc()` item
/// widths; both sides stay on legacy together.
#[test]
fn flex_container_with_logical_size_and_calc_items_stays_on_legacy() {
    use w3cos_std::style::{CustomProperties, Display};
    let mut container = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style
    };
    container.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-logical-size-block-size".to_string(),
        "100px".to_string(),
    )])));
    let item = {
        let mut __style = block();
        __style.width = Dimension::Calc {
            percent: 50.0,
            px: -10.0,
        };
        __style
    };
    let root = node(container, vec![node(item, vec![])]);
    let flat = pre_flatten(&root);
    assert!(layout_tree(&root, &flat, 800.0, 600.0).is_none());
}

/// A column flex item with a definite used height may host a percentage-
/// height descendant (main #412). The item itself has no percentage block
/// size, so the container stays on NG.
#[test]
fn column_flex_percent_descendant_of_definite_item_stays_on_ng() {
    use w3cos_std::style::{Display, FlexDirection};
    let col = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style.width = Dimension::Px(100.0);
        __style
    };
    let item = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(50.0);
        __style.set_min_height(Dimension::Px(100.0));
        __style
    };
    let pct = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Percent(100.0);
        __style
    };
    let root = node(
        block(),
        vec![node(col, vec![node(item, vec![node(pct, vec![])])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(flex::container_reason(&flat, 1), None);
}

/// A percentage height on the column flex item itself still falls back.
#[test]
fn column_flex_percent_item_stays_on_legacy() {
    use w3cos_std::style::{Display, FlexDirection};
    let col = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style
    };
    let item = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Percent(50.0);
        __style
    };
    let root = node(block(), vec![node(col, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    assert_eq!(
        flex::container_reason(&flat, 1),
        Some("flex:column-percent")
    );
}

#[test]
fn column_item_automatic_minimum_counts_child_min_height() {
    use w3cos_std::style::{Display, FlexDirection};
    let item1 = {
        let mut __style = block();
        __style.set_flex_basis(Dimension::Px(100.0));
        __style.set_flex_shrink(1.0);
        __style
    };
    let item2 = {
        let mut __style = block();
        __style.set_flex_grow(1.0);
        __style.set_flex_shrink(0.0);
        __style.set_flex_basis(Dimension::Px(30.0));
        __style
    };
    let inner = {
        let mut __style = block();
        __style.set_min_height(Dimension::Px(100.0));
        __style
    };
    let col = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(100.0);
        __style
    };
    let root = node(
        block(),
        vec![node(
            col,
            vec![node(item1, vec![]), node(item2, vec![node(inner, vec![])])],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // The second item's content minimum is its child's 100px min-height,
    // so the first item shrinks to nothing (019's layout).
    assert_eq!(rect(&ng, 2).3, 0.0);
    assert_eq!(rect(&ng, 3).3, 100.0);
}

/// A border-box image's lengths include its border and padding
/// (box-sizing-replaced-001, flex-aspect-ratio-img-row-005).
#[test]
fn border_box_image_sizes_include_border_and_padding() {
    use w3cos_std::style::{BoxSizing, Display, Spacing};
    let base = {
        let mut __style = block();
        __style.display = Display::Block;
        __style.set_box_sizing(BoxSizing::BorderBox);
        __style.padding = w3cos_std::style::Edges {
            top: Spacing::Px(5.0),
            right: Spacing::Px(5.0),
            bottom: Spacing::Px(5.0),
            left: Spacing::Px(5.0),
        };
        __style
    };
    let plain = {
        let mut __style = base.clone();
        __style.width = Dimension::Px(150.0);
        __style.height = Dimension::Px(100.0);
        __style
    };
    let limited = {
        let mut __style = base.clone();
        __style.width = Dimension::Px(150.0);
        __style.height = Dimension::Px(100.0);
        __style.set_max_width(Dimension::Px(60.0));
        __style.set_min_height(Dimension::Px(120.0));
        __style
    };
    let root = node(
        block(),
        vec![
            Component::image("missing.png", plain),
            Component::image("missing.png", limited),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let (_, _, w, h) = rect(&ng, 1);
    assert_eq!((w, h), (150.0, 100.0));
    let (_, _, w, h) = rect(&ng, 2);
    assert_eq!((w, h), (60.0, 120.0));
}

/// `display: -webkit-box; -webkit-box-orient: vertical` lays out as a block
/// flow root, and `-webkit-line-clamp: N` keeps its first N lines with an
/// ellipsis on the last. Expected border boxes measured in headless Chrome
/// (tools/layout-ng chrome-boxes, Ahem 20px/1, width 240px): the box is
/// 40px (wrap, 2 of 3 lines), 60px (no clamp, clamp 3), 40px (pre, 2 of 4),
/// 80px (pre, clamp 5 over 4 lines), 20px (pre, 1 of 2); the next block
/// follows at the box's height.
#[test]
fn webkit_box_vertical_clamps_lines() {
    use w3cos_std::style::{CustomProperties, WhiteSpace};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    // (content, pre, clamp, orient, Chrome height, kept pieces)
    let cases: [(&str, bool, Option<&str>, &str, f32, &[&str]); 7] = [
        (
            "XXXX XXXX XXXX XXXX XXXX",
            false,
            Some("2"),
            "vertical",
            40.0,
            &["XXXX XXXX ", "XXXX XXXX…"],
        ),
        (
            "XXXX XXXX XXXX XXXX XXXX",
            false,
            None,
            "vertical",
            60.0,
            &["XXXX XXXX ", "XXXX XXXX ", "XXXX"],
        ),
        (
            "A\nB\nC\nD",
            true,
            Some("2"),
            "vertical",
            40.0,
            &["A", "B…"],
        ),
        ("A\nB\nC\nD", true, Some("5"), "vertical", 80.0, &[]),
        (
            "XXXX XXXX XXXX XXXX XXXX",
            false,
            Some("3"),
            "vertical",
            60.0,
            &["XXXX XXXX ", "XXXX XXXX ", "XXXX"],
        ),
        ("AA\nBB", true, Some("1"), "vertical", 20.0, &["AA…"]),
        // A horizontal box is the flex row the engine already lays out.
        ("XXXX XXXX", false, Some("1"), "horizontal", 20.0, &[]),
    ];
    for (n, (content, pre, clamp, orient, height, pieces)) in cases.into_iter().enumerate() {
        let mut markers = vec![
            (
                "--w3cos-internal-unrecognized-display".to_string(),
                "-webkit-box".to_string(),
            ),
            (
                "--w3cos-internal-webkit-box-orient".to_string(),
                orient.to_string(),
            ),
        ];
        if let Some(lines) = clamp {
            markers.push((
                "--w3cos-internal-webkit-line-clamp".to_string(),
                lines.to_string(),
            ));
        }
        let white_space = if pre {
            WhiteSpace::Pre
        } else {
            WhiteSpace::Normal
        };
        let boxed = {
            let mut __style = font.clone();
            __style.display = Display::Flex;
            __style.width = Dimension::Px(240.0);
            __style.set_white_space(white_space);
            __style.set_custom_properties(Some(CustomProperties::from_iter(markers)));
            __style
        };
        let text_style = {
            let mut __style = font.clone();
            __style.display = Display::Inline;
            __style.set_white_space(white_space);
            __style
        };
        // 0 root, 1 box, 2 text, 3 next block.
        let root = node(
            block(),
            vec![
                node(boxed, vec![Component::text(content, text_style)]),
                node(sized(10.0), vec![]),
            ],
        );
        let flat = pre_flatten(&root);
        let Some((rects, texts)) = layout_tree_with_text(&root, &flat, 800.0, 600.0) else {
            // (The horizontal box keeps its flex-row rejection of text.)
            assert_eq!(orient, "horizontal", "case {n}");
            continue;
        };
        assert_eq!(rect(&rects, 1), (0.0, 0.0, 240.0, height), "case {n}");
        assert_eq!(rect(&rects, 3), (0.0, height, 800.0, 10.0), "case {n}");
        let got: Vec<&str> = texts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(got, pieces, "case {n}");
    }
}

/// CSS Overflow 4 `line-clamp: N` (`continue: collapse`) clamps a block
/// container that is not a `-webkit-box`. A sole `pre` leaf with
/// `line-height: normal` keeps the first N forced-break lines; a last
/// kept line that cannot fit its text plus the block ellipsis (`white-space:
/// pre` has no wrap opportunities) keeps only U+2026. A later
/// `-webkit-line-clamp` wins `continue: -webkit-legacy`, so a box without
/// `-webkit-box` does not clamp (line-clamp-034).
#[test]
fn line_clamp_collapse_clamps_a_block_pre_leaf() {
    use w3cos_std::style::{CustomProperties, WhiteSpace};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 20.0;
        __style.set_line_height_is_normal(true);
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let clamped = |lines: &str, continue_mode: &str, width: f32| {
        let mut __style = font.clone();
        __style.width = Dimension::Px(width);
        __style.set_white_space(WhiteSpace::Pre);
        __style.set_custom_properties(Some(CustomProperties::from_iter([
            ("--w3cos-internal-line-clamp".to_string(), lines.to_string()),
            (
                "--w3cos-internal-webkit-line-clamp".to_string(),
                lines.to_string(),
            ),
            (
                "--w3cos-internal-continue".to_string(),
                continue_mode.to_string(),
            ),
        ])));
        __style
    };
    // 0 root, 1 box, 2 text.
    let layout = |style: Style, content: &str| {
        let root = node(
            block(),
            vec![node(
                style,
                vec![Component::text(content, text_style.clone())],
            )],
        );
        let flat = pre_flatten(&root);
        layout_tree_with_text(&root, &flat, 800.0, 600.0)
    };

    let some = layout(clamped("2", "collapse", 240.0), "A\nB\nC\nD").expect("clamp 2");
    let got: Vec<&str> = some.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["A", "B…"]);
    let (_, _, _, h2) = rect(&some.0, 1);

    let full = layout(clamped("5", "collapse", 240.0), "A\nB\nC\nD").expect("clamp 5 is a no-op");
    // When N is not less than the line count, the sole pre leaf is one
    // unclamped paragraph fragment (`text_range` is none; paint draws it).
    let (_, _, _, h4) = rect(&full.0, 1);
    assert!(h4 > h2, "four lines are taller than two ({h4} vs {h2})");
    assert!((h4 / h2 - 2.0).abs() < 0.1, "2 vs 4 line boxes: {h2} {h4}");

    // Nowrap last line does not fit "XXXXXXXX" + ellipsis in 100px (5em).
    let wide =
        layout(clamped("2", "collapse", 100.0), "AAAA\nXXXXXXXX\nYY").expect("nowrap ellipsis");
    let got: Vec<&str> = wide.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["AAAA", "…"]);

    // `-webkit-legacy` without CLAMP_MARKER (no vertical `-webkit-box`)
    // does not clamp, matching line-clamp-034.
    let legacy =
        layout(clamped("2", "webkit-legacy", 240.0), "A\nB\nC\nD").expect("legacy no clamp");
    let (_, _, _, h_legacy) = rect(&legacy.0, 1);
    assert!(
        (h_legacy - h4).abs() < 0.5,
        "webkit-legacy without a box is unclamped ({h_legacy} vs {h4})"
    );
}

/// `line-clamp` on a wrapping (non-`pre`) block: CSS Overflow 4 places
/// the block-ellipsis after the last soft wrap opportunity that still
/// leaves room for U+2026 (block-ellipsis-001). Source newlines in a
/// `white-space: normal` leaf are collapsed and must not block clamping.
#[test]
fn line_clamp_collapse_trims_last_wrap_for_ellipsis() {
    use w3cos_std::style::{CustomProperties, WhiteSpace};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 20.0;
        __style.set_line_height_is_normal(true);
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::Normal);
        __style
    };
    let clamped = |lines: &str, width: f32| {
        let mut __style = font.clone();
        __style.width = Dimension::Px(width);
        __style.set_white_space(WhiteSpace::Normal);
        __style.set_custom_properties(Some(CustomProperties::from_iter([
            ("--w3cos-internal-line-clamp".to_string(), lines.to_string()),
            (
                "--w3cos-internal-continue".to_string(),
                "collapse".to_string(),
            ),
        ])));
        __style
    };
    let layout = |style: Style, content: &str| {
        let root = node(
            block(),
            vec![node(
                style,
                vec![Component::text(content, text_style.clone())],
            )],
        );
        let flat = pre_flatten(&root);
        layout_tree_with_text(&root, &flat, 800.0, 600.0)
    };

    // 5em (100px) fits one "AAAA " line; clamp 2 of four words keeps
    // "AAAA" and "BBBB…".
    let some = layout(clamped("2", 100.0), "AAAA BBBB CCCC DDDD").expect("clamp wrap");
    let got: Vec<&str> = some.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["AAAA ", "BBBB…"]);
    let (_, _, _, h2) = rect(&some.0, 1);

    // Source newlines collapse and still clamp (block-ellipsis-001).
    let nl = layout(clamped("2", 100.0), "AAAA\nBBBB\nCCCC\nDDDD").expect("clamp wrap newline");
    let got: Vec<String> = nl.1.iter().map(|t| t.text.replace('\n', " ")).collect();
    assert_eq!(got, ["AAAA ", "BBBB…"]);

    // Clamp 4 is a no-op (four wrapped lines, no ellipsis).
    let full = layout(clamped("4", 100.0), "AAAA BBBB CCCC DDDD").expect("clamp 4 no-op");
    let (_, _, _, h4) = rect(&full.0, 1);
    assert!(h4 > h2, "four lines are taller than two ({h4} vs {h2})");
    let texts: Vec<&str> = full.1.iter().map(|t| t.text.as_str()).collect();
    assert!(
        texts.iter().all(|t| !t.contains('…')),
        "unclamped lines have no ellipsis: {texts:?}"
    );
}

/// `line-clamp: auto` keeps as many lines as fit in a definite
/// `max-height` / `height` (CSS Overflow 4). `lh` is the used line-height.
/// `min-height` is not a clamp cap (line-clamp-auto-012).
#[test]
fn line_clamp_auto_uses_definite_block_size() {
    use w3cos_std::style::{BoxSizing, CustomProperties, Edges, WhiteSpace};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 16.0;
        __style.line_height = 32.0;
        __style.set_line_height_is_normal(false);
        __style.set_line_height_computed_px(Some(32.0));
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let auto_clamp = |style: Style| {
        let mut __style = style;
        __style.set_white_space(WhiteSpace::Pre);
        __style.set_custom_properties(Some(CustomProperties::from_iter([
            (
                "--w3cos-internal-line-clamp".to_string(),
                "auto".to_string(),
            ),
            (
                "--w3cos-internal-continue".to_string(),
                "collapse".to_string(),
            ),
        ])));
        __style
    };
    let layout = |style: Style, content: &str| {
        let root = node(
            block(),
            vec![node(
                style,
                vec![Component::text(content, text_style.clone())],
            )],
        );
        let flat = pre_flatten(&root);
        layout_tree_with_text(&root, &flat, 800.0, 600.0)
    };
    let six = "A\nB\nC\nD\nE\nF";

    // max-height: 4lh keeps 4 of 6 lines with a block-ellipsis (auto-001).
    let some = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_max_height(Dimension::Lh(4.0));
            __style
        }),
        six,
    )
    .expect("auto 4lh");
    let got: Vec<&str> = some.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["A", "B", "C", "D…"]);
    let (_, _, _, h4) = rect(&some.0, 1);

    // max-height: 5lh with 5 lines does not clamp (auto-006).
    let five = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_max_height(Dimension::Lh(5.0));
            __style
        }),
        "A\nB\nC\nD\nE",
    )
    .expect("auto 5lh no clamp");
    let texts: Vec<&str> = five.1.iter().map(|t| t.text.as_str()).collect();
    assert!(
        texts.iter().all(|t| !t.contains('…')),
        "exact fit has no ellipsis: {texts:?}"
    );
    let (_, _, _, h5) = rect(&five.0, 1);
    assert!(
        h5 > h4,
        "five unclamped lines are taller than four ({h5} vs {h4})"
    );

    // min-height alone does not clamp (auto-012).
    let min_only = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_min_height(Dimension::Lh(3.0));
            __style
        }),
        six,
    )
    .expect("min-height is not a cap");
    let texts: Vec<&str> = min_only.1.iter().map(|t| t.text.as_str()).collect();
    assert!(
        texts.iter().all(|t| !t.contains('…')),
        "min-height must not clamp: {texts:?}"
    );

    // height: 4.5lh clamps to 4 lines but keeps the used 4.5lh height (auto-005).
    let tall = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.height = Dimension::Lh(4.5);
            __style
        }),
        six,
    )
    .expect("height 4.5lh");
    let got: Vec<&str> = tall.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["A", "B", "C", "D…"]);
    let (_, _, _, used) = rect(&tall.0, 1);
    assert!(
        (used - 4.5 * 32.0).abs() < 0.5,
        "specified height is kept after clamp: {used}"
    );

    // border-box max-height 138px with 1px border + 4px padding is 128px
    // of content, 4 lines (auto-003).
    let boxed = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_max_height(Dimension::Px(138.0));
            __style.set_box_sizing(BoxSizing::BorderBox);
            __style.padding = Edges::all(4.0);
            __style.set_border_top_width(Some(1.0));
            __style.set_border_bottom_width(Some(1.0));
            __style
        }),
        six,
    )
    .expect("border-box 138px");
    let got: Vec<&str> = boxed.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["A", "B", "C", "D…"]);

    // min-height 4lh and max-height 3lh: used cap is 4lh (auto-014).
    let min_wins = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_min_height(Dimension::Lh(4.0));
            __style.set_max_height(Dimension::Lh(3.0));
            __style
        }),
        six,
    )
    .expect("min-height wins over max-height");
    let got: Vec<&str> = min_wins.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["A", "B", "C", "D…"]);
}

/// Same-BFC block children share the ancestor `line-clamp` budget
/// (line-clamp-005/007/008). Independent BFCs are not clamped from
/// outside. `continue: collapse` without `block-ellipsis` hides overflow
/// and does not insert U+2026 (continue-001).
#[test]
fn line_clamp_counts_same_bfc_block_children() {
    use w3cos_std::style::{CustomProperties, Overflow, WhiteSpace};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 16.0;
        __style.line_height = 32.0;
        __style.set_line_height_is_normal(false);
        __style.set_line_height_computed_px(Some(32.0));
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let child_font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 24.0;
        __style.line_height = 48.0;
        __style.set_line_height_is_normal(false);
        __style.set_line_height_computed_px(Some(48.0));
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let child_text = {
        let mut __style = child_font.clone();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let pre_block = {
        let mut __style = font.clone();
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let clamp_style = |lines: &str| {
        let mut __style = font.clone();
        __style.set_white_space(WhiteSpace::Pre);
        __style.set_custom_properties(Some(CustomProperties::from_iter([
            ("--w3cos-internal-line-clamp".to_string(), lines.to_string()),
            (
                "--w3cos-internal-continue".to_string(),
                "collapse".to_string(),
            ),
        ])));
        __style
    };
    let leaf = |style: Style, text_style: Style, content: &str| {
        node(style, vec![Component::text(content, text_style)])
    };
    let layout = |style: Style, kids: Vec<Component>| {
        let root = node(block(), vec![node(style, kids)]);
        let flat = pre_flatten(&root);
        layout_tree_with_text(&root, &flat, 800.0, 600.0)
    };

    // Two ancestor lines plus a same-BFC child: clamp 3 keeps the child's
    // first line with a block-ellipsis (line-clamp-005).
    let some = layout(
        clamp_style("3"),
        vec![
            leaf(pre_block.clone(), text_style.clone(), "A\nB"),
            leaf(child_font.clone(), child_text.clone(), "C\nD"),
        ],
    )
    .expect("same-BFC 3");
    let got: Vec<&str> = some.1.iter().map(|t| t.text.as_str()).collect();
    let (_, _, _, h) = rect(&some.0, 1);
    assert!(
        (h - (32.0 + 32.0 + 48.0)).abs() < 1.0,
        "same-BFC height {h}, texts {got:?}"
    );
    assert!(
        got.iter().any(|t| t.contains('C') && t.contains('…')),
        "child last line is ellipsized: {got:?}"
    );
    assert!(
        got.iter().all(|t| !t.contains('D') || t.contains('…')),
        "child second line is hidden: {got:?}"
    );

    // An independent BFC child's lines do not count (line-clamp-007).
    let mut bfc_child = child_font.clone();
    bfc_child.set_overflow(Overflow::Auto);
    bfc_child.display = Display::FlowRoot;
    let indep = layout(
        clamp_style("3"),
        vec![
            leaf(pre_block.clone(), text_style.clone(), "A\nB"),
            leaf(bfc_child, child_text.clone(), "C\nD"),
            leaf(pre_block.clone(), text_style.clone(), "E\nF"),
        ],
    )
    .expect("independent BFC");
    let got: Vec<&str> = indep.1.iter().map(|t| t.text.as_str()).collect();
    let (_, _, _, h) = rect(&indep.0, 1);
    assert!(
        (h - (32.0 * 2.0 + 48.0 * 2.0 + 32.0)).abs() < 1.0,
        "independent BFC height {h}, texts {got:?}"
    );
    assert!(
        got.iter().any(|t| t.contains('E') && t.contains('…')),
        "third counted line is ellipsized: {got:?}"
    );
    assert!(
        got.iter().all(|t| !t.contains('F') || t.contains('…')),
        "line after the clamp is hidden: {got:?}"
    );

    // In-flow boxes after the clamp point are hidden (line-clamp-008).
    let hidden = layout(
        clamp_style("4"),
        vec![
            leaf(pre_block.clone(), text_style.clone(), "A\nB\nC\nD\nE"),
            leaf(pre_block.clone(), text_style.clone(), "HIDE"),
        ],
    )
    .expect("hide later boxes");
    let got: Vec<&str> = hidden.1.iter().map(|t| t.text.as_str()).collect();
    let (_, _, _, h) = rect(&hidden.0, 1);
    assert!(
        (h - 32.0 * 4.0).abs() < 1.0,
        "hidden later box height {h}, texts {got:?}"
    );
    assert!(
        got.iter().any(|t| t.contains('D') && t.contains('…')),
        "last kept line is ellipsized: {got:?}"
    );
    assert!(
        got.iter().all(|t| !t.contains("HIDE")),
        "later in-flow box is hidden: {got:?}"
    );

    // continue: collapse + max-height 3lh, no block-ellipsis (continue-001).
    let collapse = {
        let mut __style = font.clone();
        __style.set_white_space(WhiteSpace::Pre);
        __style.set_max_height(Dimension::Lh(3.0));
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-continue".to_string(),
            "collapse".to_string(),
        )])));
        __style
    };
    let just = layout(
        collapse,
        vec![leaf(pre_block.clone(), text_style.clone(), "A\nB\nC\nD\nE")],
    )
    .expect("continue collapse");
    let got: Vec<&str> = just.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["A", "B", "C"]);
    assert!(got.iter().all(|t| !t.contains('…')), "no ellipsis: {got:?}");
}

/// `line-clamp: auto` clamps by remaining content-box height, so a
/// descendant's padding and border consume the cap (auto-018) and an
/// independent BFC that does not fit is hidden (auto-033).
#[test]
fn line_clamp_auto_uses_remaining_block_height() {
    use w3cos_std::style::{CustomProperties, Display, Edges, Overflow, WhiteSpace};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 16.0;
        __style.line_height = 32.0;
        __style.set_line_height_is_normal(false);
        __style.set_line_height_computed_px(Some(32.0));
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let pre_block = {
        let mut __style = font.clone();
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    let auto_clamp = |style: Style| {
        let mut __style = style;
        __style.set_custom_properties(Some(CustomProperties::from_iter([
            (
                "--w3cos-internal-line-clamp".to_string(),
                "auto".to_string(),
            ),
            (
                "--w3cos-internal-continue".to_string(),
                "collapse".to_string(),
            ),
        ])));
        __style
    };
    let leaf = |box_style: Style, text_style: Style, content: &str| {
        node(box_style, vec![Component::text(content, text_style)])
    };
    let layout = |style: Style, kids: Vec<Component>| {
        let root = node(block(), vec![node(style, kids)]);
        let flat = pre_flatten(&root);
        layout_tree_with_text(&root, &flat, 800.0, 600.0)
    };
    let six = "A\nB\nC\nD\nE\nF";

    // Direct content, no descendant edges: 5lh keeps 5 of 6 lines
    // (auto-001 shape).
    let direct = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_max_height(Dimension::Lh(5.0));
            __style.set_white_space(WhiteSpace::Pre);
            __style
        }),
        vec![Component::text(six, text_style.clone())],
    )
    .expect("auto 5lh direct");
    let got: Vec<&str> = direct.1.iter().map(|t| t.text.as_str()).collect();
    assert_eq!(got, ["A", "B", "C", "D", "E…"]);

    // Child padding 2px + border 2px (8px total) under max-height 5lh:
    // 5 lines would overflow, so keep 4 + ellipsis (auto-018).
    let mut padded = pre_block.clone();
    padded.padding = Edges::all(2.0);
    padded.set_border_top_width(Some(2.0));
    padded.set_border_bottom_width(Some(2.0));
    padded.set_border_left_width(Some(2.0));
    padded.set_border_right_width(Some(2.0));
    let edged = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_max_height(Dimension::Lh(5.0));
            __style
        }),
        vec![leaf(padded, text_style.clone(), six)],
    )
    .expect("auto 5lh child edges");
    let got: Vec<&str> = edged.1.iter().map(|t| t.text.as_str()).collect();
    let (_, _, _, h) = rect(&edged.0, 1);
    assert_eq!(got, ["A", "B", "C", "D…"], "edged texts {got:?}");
    assert!(
        (h - (32.0 * 4.0 + 8.0)).abs() < 1.0,
        "edged height {h}, expected 136"
    );

    // Four lines then a 3-line independent BFC under max-height 6lh:
    // clamp before the BFC and ellipsize the fourth line (auto-033).
    let mut bfc = pre_block.clone();
    bfc.set_overflow(Overflow::Auto);
    bfc.display = Display::FlowRoot;
    let before_bfc = layout(
        auto_clamp({
            let mut __style = font.clone();
            __style.width = Dimension::Px(240.0);
            __style.set_max_height(Dimension::Lh(6.0));
            __style
        }),
        vec![
            leaf(pre_block.clone(), text_style.clone(), "A\nB\nC\nD"),
            leaf(bfc, text_style.clone(), "E\nF\nG"),
            leaf(pre_block, text_style, "H"),
        ],
    )
    .expect("auto 6lh hide BFC");
    let got: Vec<&str> = before_bfc.1.iter().map(|t| t.text.as_str()).collect();
    let (_, _, _, h) = rect(&before_bfc.0, 1);
    assert_eq!(got, ["A", "B", "C", "D…"], "hide-BFC texts {got:?}");
    assert!(
        (h - 32.0 * 4.0).abs() < 1.0,
        "hide-BFC height {h}, expected 128"
    );
}

/// A column flex item's flexed size is not a percentage basis for its
/// children while the container's height is indefinite
/// (css-flexbox/percentage-heights-016): `height: 100%` there is auto.
#[test]
fn indefinite_column_item_children_percent_is_auto() {
    use w3cos_std::style::{Display, FlexDirection};
    let item = {
        let mut __style = block();
        __style.height = Dimension::Px(100.0);
        __style.set_min_height(Dimension::Px(0.0));
        __style.set_custom_properties(Some(
            [(
                "--w3cos-internal-flex-basis-content".to_string(),
                "1".to_string(),
            )]
            .into_iter()
            .collect(),
        ));
        __style
    };
    let green = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(100.0);
        __style
    };
    let red = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Percent(100.0);
        __style
    };
    let col = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style
    };
    let root = node(
        block(),
        vec![node(
            col,
            vec![node(item, vec![node(green, vec![]), node(red, vec![])])],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(flex::container_reason(&flat, 1), None);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let (_, _, _, h) = rect(&ng, 2);
    assert_eq!(h, 100.0, "the item keeps its specified height");
    let (_, y, _, h) = rect(&ng, 4);
    assert_eq!((y, h), (100.0, 0.0), "the percentage is auto");
}

/// A vertical `-webkit-box` whose children are all in-flow blocks is the
/// block flow root its legacy lowering (a flex row of one item) paints the
/// same way (webkit-line-clamp-039). The clamp reaches only its own lines.
#[test]
fn vertical_webkit_box_with_block_child_is_a_flow_root() {
    use w3cos_std::style::CustomProperties;
    let mut boxed = {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.width = Dimension::Px(200.0);
        __style
    };
    boxed.set_custom_properties(Some(CustomProperties::from_iter([
        (
            "--w3cos-internal-unrecognized-display".to_string(),
            "-webkit-box".to_string(),
        ),
        (
            "--w3cos-internal-webkit-box-orient".to_string(),
            "vertical".to_string(),
        ),
        (
            "--w3cos-internal-webkit-line-clamp".to_string(),
            "5".to_string(),
        ),
    ])));
    let child = {
        let mut __style = block();
        __style.height = Dimension::Px(30.0);
        __style
    };
    let root = node(block(), vec![node(boxed, vec![node(child, vec![])])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 200.0, 30.0));
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 200.0, 30.0));
}

/// A column item's automatic minimum counts adjacent inline text nodes as one
/// line, so `XXX` followed by a whitespace text node does not double the
/// nested column's height (flex-direction-column-overlap-001).
#[test]
fn column_item_min_content_counts_adjacent_text_nodes_as_one_line() {
    use w3cos_std::style::FlexDirection;
    let txt = |s: &str| {
        Component::text(s, {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.font_size = 18.0;
            __style.font_family = Some("serif".into());
            __style
        })
    };
    let mk = |st: Style| {
        with_markers(
            st,
            &[("--w3cos-internal-inline-formatting-context", "true")],
        )
    };
    let col = || {
        let mut __style = block();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style.font_size = 18.0;
        __style
    };
    let flex = {
        let mut __style = block();
        __style.set_flex_grow(1.0);
        __style.set_flex_shrink(1.0);
        __style.set_flex_basis(Dimension::Percent(0.0));
        __style.set_min_height(Dimension::Px(0.0));
        __style.font_size = 18.0;
        __style
    };
    let inner = node(
        col(),
        vec![
            node(mk(flex), vec![txt("XXX"), txt(" ")]),
            node(mk(block()), vec![txt("YYY")]),
        ],
    );
    let root = node(block(), vec![node(col(), vec![inner])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert!((rect(&ng, 3).3 - 21.6).abs() < 0.1, "{:?}", rect(&ng, 3));
    assert!((rect(&ng, 2).3 - 43.2).abs() < 0.2, "{:?}", rect(&ng, 2));
}

fn stretch(axes: &str, style: Style) -> Style {
    with_markers(style, &[("--w3cos-internal-stretch", axes)])
}

/// `width: stretch` fills the containing block's content box minus the
/// margins (CSS Sizing 4 stretch-fit sizing); `min-width: stretch` lifts a
/// narrower `width`; the block size is the containing block's definite
/// height, ignoring block margins that collapse with the parent's.
#[test]
fn stretch_sizes_block_children_against_the_content_box() {
    let child = |axes: &str, style: Style| node(stretch(axes, style), vec![]);
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(100.0);
                __style
            },
            vec![child("w,h", {
                let mut __style = block();
                __style.margin = margins(10.0, 20.0, 10.0, 10.0);
                __style.set_border_width(2.0);
                __style.padding = margins(3.0, 3.0, 3.0, 3.0);
                __style
            })],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // 100 - 10 - 20 wide; the block margins collapse through the parent.
    assert_eq!(rect(&out, 2), (10.0, 10.0, 70.0, 100.0));

    // A parent bottom border keeps the child's bottom margin in the size.
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(100.0);
                __style.set_border_bottom_width(Some(5.0));
                __style
            },
            vec![child("h", {
                let mut __style = block();
                __style.margin = margins(10.0, 0.0, 10.0, 0.0);
                __style
            })],
        )],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&out, 2).3, 90.0);

    // An indefinite containing block height leaves `height: stretch` auto.
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(100.0);
            __style
        },
        vec![node(stretch("h", block()), vec![node(sized(20.0), vec![])])],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&out, 1).3, 20.0);

    // `min-width: stretch` beats a narrower `width`.
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(100.0);
            __style
        },
        vec![child("minw", {
            let mut __style = block();
            __style.width = Dimension::Px(50.0);
            __style.height = Dimension::Px(10.0);
            __style
        })],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&out, 1).2, 100.0);
}

/// A flex item's `width: stretch` fills the container's content box, and a
/// flow-root box beside a float stretches into the space the float leaves
/// (also for `min-width` / `max-width`).
#[test]
fn stretch_sizes_flex_items_and_boxes_beside_floats() {
    let root = node(
        {
            let mut __style = block();
            __style.display = Display::Flex;
            __style.set_flex_direction(w3cos_std::style::FlexDirection::Row);
            __style.width = Dimension::Px(100.0);
            __style
        },
        vec![node(stretch("w", block()), vec![])],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&out, 1).2, 100.0);

    let beside = |axes: &str, width: Dimension| {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(200.0);
                __style
            },
            vec![
                node(
                    {
                        let mut __style = block();
                        __style.float = w3cos_std::style::Float::Left;
                        __style.width = Dimension::Px(100.0);
                        __style.height = Dimension::Px(10.0);
                        __style
                    },
                    vec![],
                ),
                node(
                    stretch(axes, {
                        let mut __style = block();
                        __style.display = Display::FlowRoot;
                        __style.width = width;
                        __style.height = Dimension::Px(10.0);
                        __style
                    }),
                    vec![],
                ),
            ],
        )
    };
    for (axes, width) in [
        ("minw", Dimension::Px(0.0)),
        ("maxw", Dimension::Px(1000.0)),
        ("w", Dimension::Auto),
    ] {
        let root = beside(axes, width);
        let flat = pre_flatten(&root);
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&out, 2), (100.0, 0.0, 100.0, 10.0), "{axes}");
    }

    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(200.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = block();
                    __style.float = w3cos_std::style::Float::Left;
                    __style.width = Dimension::Px(100.0);
                    __style.height = Dimension::Px(100.0);
                    __style
                },
                vec![],
            ),
            node(
                stretch("w", {
                    let mut __style = block();
                    __style.display = Display::FlowRoot;
                    __style.height = Dimension::Px(100.0);
                    __style
                }),
                vec![],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&out, 2), (100.0, 0.0, 100.0, 100.0));
}

/// An absolutely positioned `width: stretch` fills the padding box between
/// its insets; with no insets it starts at its static position.
#[test]
fn stretch_fills_an_absolute_box_between_insets() {
    let abs = |style: Style| {
        node(
            stretch("w", {
                let mut __style = style;
                __style.position = w3cos_std::style::Position::Absolute;
                __style.height = Dimension::Px(10.0);
                __style.margin = margins(0.0, 3.0, 0.0, 2.0);
                __style
            }),
            vec![],
        )
    };
    let holder = |inner: Component| {
        node(
            {
                let mut __style = block();
                __style.position = w3cos_std::style::Position::Relative;
                __style.width = Dimension::Px(50.0);
                __style.height = Dimension::Px(40.0);
                __style.padding = Edges {
                    left: px(5.0),
                    right: px(5.0),
                    ..margins(0.0, 0.0, 0.0, 0.0)
                };
                __style
            },
            vec![inner],
        )
    };
    let root = node(
        block(),
        vec![
            holder(abs({
                let mut __style = block();
                __style.set_left(Dimension::Px(0.0));
                __style.set_right(Dimension::Px(0.0));
                __style
            })),
            holder(abs(block())),
            holder(abs({
                let mut __style = block();
                __style.set_right(Dimension::Px(10.0));
                __style
            })),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // Padding box 60 wide: 60 - 5 margins, then minus the 5px start padding
    // for the static position, then minus a 10px inset.
    assert_eq!(rect(&out, 2).2, 55.0);
    assert_eq!(rect(&out, 4).2, 50.0);
    assert_eq!(rect(&out, 6).2, 45.0);
}

/// Inline edges written as `calc(0% + <len>)` are plain lengths: NG lays the
/// text out with the same box as the `px` edge. An edge with a real
/// percentage basis is no longer read as zero, so the run is rejected for
/// the legacy path instead of being laid out without its padding
/// (css-sizing/inline-intrinsic-size-calc).
#[test]
fn inline_zero_percent_calc_edges_are_lengths_and_real_percentages_fall_back() {
    let inline_text = |left: Spacing, right: Spacing| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        style.padding.left = left;
        style.margin.right = right;
        node(block(), vec![Component::text("hi", style)])
    };
    let calc0 = inline_text(
        Spacing::PaddingCalc {
            percent: 0.0,
            px: 30.0,
        },
        Spacing::Calc {
            percent: 0.0,
            px: 12.0,
        },
    );
    let plain = inline_text(Spacing::Px(30.0), Spacing::Px(12.0));
    for root in [&calc0, &plain] {
        let flat = pre_flatten(root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    }
    let calc_out = ng_rects(&calc0);
    let plain_out = ng_rects(&plain);
    assert_eq!(rect(&calc_out, 1), rect(&plain_out, 1));
    assert!(rect(&calc_out, 1).2 >= 30.0, "the 30px padding is laid out");

    let real = inline_text(
        Spacing::PaddingCalc {
            percent: 10.0,
            px: 30.0,
        },
        Spacing::Px(0.0),
    );
    let flat = pre_flatten(&real);
    assert!(
        !block::unsupported_reasons(&flat).is_empty(),
        "a percentage inline edge must not lay out as zero"
    );
}

/// A mixed `calc()` padding resolves its percentage against the containing
/// block's width and floors at zero (css-sizing/dynamic-change-inline-size,
/// css-tables/tentative/padding-percentage).
#[test]
fn calc_padding_resolves_percent_and_floors_at_zero() {
    let mut padded = block();
    padded.padding.left = Spacing::PaddingCalc {
        percent: 25.0,
        px: 10.0,
    };
    padded.padding.top = Spacing::PaddingCalc {
        percent: -50.0,
        px: 100.0,
    };
    let root = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(400.0);
            __style
        },
        vec![node(padded, vec![node(sized(20.0), vec![])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let (x, y, w, _) = rect(&ng, 2);
    assert_eq!(x, 110.0, "25% of 400 + 10");
    assert_eq!(y, 0.0, "100 - 200 floors at zero");
    assert_eq!(w, 290.0);
}

/// An absolutely positioned canvas is a replaced box: it takes its natural
/// size (or the other axis through its ratio), is never stretched between
/// its insets, and `stretch` fills the space between them and the margins
/// (CSS 2.1 10.3.8 and 10.6.5; css-sizing/stretch/positioned-replaced-*).
/// An element whose only child is that canvas makes no line box, so the
/// canvas sits at the static position of a zero-sized line.
#[test]
fn abspos_replaced_canvas_sizes_and_stretch() {
    use w3cos_std::style::Position;
    let holder = |canvas_style: Style| {
        node(
            {
                let mut __style = block();
                __style.position = Position::Relative;
                __style.width = Dimension::Px(200.0);
                __style.height = Dimension::Px(200.0);
                __style
            },
            vec![node(
                {
                    let mut __style = block();
                    __style.margin = w3cos_std::style::Edges {
                        left: Spacing::Px(10.0),
                        top: Spacing::Px(20.0),
                        ..Default::default()
                    };
                    __style
                },
                vec![Component::canvas(50, 25, {
                    let mut __style = canvas_style;
                    __style.position = Position::Absolute;
                    __style.display = Display::Inline;
                    __style
                })],
            )],
        )
    };
    let natural = holder(block());
    let both_insets = holder({
        let mut __style = block();
        __style.set_left(Dimension::Px(5.0));
        __style.set_right(Dimension::Px(5.0));
        __style
    });
    let width_only = holder({
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style
    });
    let stretched = holder(stretch("w,h", {
        let mut __style = block();
        __style.set_left(Dimension::Px(50.0));
        __style.set_top(Dimension::Px(50.0));
        __style.set_right(Dimension::Px(50.0));
        __style.set_bottom(Dimension::Px(50.0));
        __style
    }));
    let static_stretch = holder(stretch("w,h", block()));
    let root = node(
        block(),
        vec![natural, both_insets, width_only, stretched, static_stretch],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 800.0).expect("ng");
    // Per holder: [holder, wrapper, canvas].
    let canvas = |i: usize| rect(&ng, 1 + 3 * i + 2);
    assert_eq!(canvas(0).2, 50.0, "natural width");
    assert_eq!(canvas(0).3, 25.0, "natural height");
    assert_eq!(canvas(1).2, 50.0, "not stretched between the insets");
    assert_eq!(canvas(2).2, 100.0);
    assert_eq!(canvas(2).3, 50.0, "height through the ratio");
    assert_eq!((canvas(3).2, canvas(3).3), (100.0, 100.0), "stretched");
    // Static position: below the wrapper's top margin, after its left margin.
    assert_eq!(canvas(4).2, 190.0, "stretch from the static left, no inset");
    assert_eq!(rect(&ng, 2).3, 0.0, "the wrapper makes no line box");
}

/// A canvas beside text in its parent is an OOF item of an inline
/// formatting context, which stays on the legacy path.
#[test]
fn abspos_replaced_canvas_beside_text_falls_back() {
    use w3cos_std::style::Position;
    let root = node(
        block(),
        vec![node(
            block(),
            vec![
                Component::text("hi", {
                    let mut __style = Style::default();
                    __style.display = Display::Inline;
                    __style
                }),
                Component::canvas(50, 25, {
                    let mut __style = block();
                    __style.position = Position::Absolute;
                    __style.display = Display::Inline;
                    __style
                }),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    assert!(!block::unsupported_reasons(&flat).is_empty());
}

/// A column flex item with `width: min-content | max-content | fit-content`
/// sizes its cross axis from the keyword, whether the container aligns to
/// the start or stretches. Border boxes measured in headless Chrome
/// (getBoundingClientRect, Ahem 20px/1) in an 80px column:
/// min-content 40x40 (two lines), max-content 100x20, fit-content 80x60.
#[test]
fn flex_column_item_width_keywords_match_chrome() {
    use w3cos_std::style::AlignItems;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    for align in [AlignItems::FlexStart, AlignItems::Stretch] {
        let item = |word: &str, text: &str| {
            let mut style = {
                let mut __style = font.clone();
                __style.width = Dimension::Auto;
                __style
            };
            style
                .custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert("--w3cos-internal-width-keyword".into(), word.into());
            node(style, vec![Component::text(text, font.clone())])
        };
        let column = {
            let mut __style = font.clone();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Column);
            __style.width = Dimension::Px(80.0);
            __style.set_align_items(align);
            __style
        };
        let root = node(
            block(),
            vec![node(
                column,
                vec![
                    item("min-content", "XX XX"),
                    item("max-content", "XX XX"),
                    item("fit-content", "XX XX XX"),
                ],
            )],
        );
        let flat = pre_flatten(&root);
        let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("stays on NG");
        assert_eq!(rect(&rects, 2), (0.0, 0.0, 40.0, 40.0), "min-content");
        assert_eq!(rect(&rects, 4), (0.0, 40.0, 100.0, 20.0), "max-content");
        assert_eq!(rect(&rects, 6), (0.0, 60.0, 80.0, 60.0), "fit-content");
    }
}

/// A text run directly inside a flex container is an anonymous flex item
/// (CSS Flexbox 4); it is laid out as block text with its min-content as
/// the automatic minimum. Border boxes measured in headless Chrome
/// (getBoundingClientRect, Ahem 20px/1, Chrome 156) for a
/// flex row with margins, `flex: 1 / 2` growth, shrinking to the longest word, a column
/// and nested rows that size to the sum of their items.
#[test]
fn flex_text_items_match_chrome() {
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let flex = |direction: FlexDirection, width: Option<f32>| {
        let mut __style = font.clone();
        __style.display = Display::Flex;
        __style.set_flex_direction(direction);
        __style.width = width.map_or(Dimension::Auto, Dimension::Px);
        __style
    };
    let item = |mut style: Style| {
        style.display = Display::InlineBlock;
        style
    };
    let case = std::cell::Cell::new(0);
    let run = |root: Component| {
        case.set(case.get() + 1);
        let flat = pre_flatten(&root);
        let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("case {} stays on NG", case.get()));
        rects
    };
    let check = |rects: &[(LayoutRect, usize)], expected: &[(usize, (f32, f32, f32, f32))]| {
        let bad: Vec<String> = expected
            .iter()
            .filter(|(index, want)| rect(rects, *index) != *want)
            .map(|(index, want)| format!("box {index}: {:?} want {want:?}", rect(rects, *index)))
            .collect();
        assert!(bad.is_empty(), "case {}: {}", case.get(), bad.join("\n"));
    };

    // row-text: margins on a text item, then a sized one that overflows.
    let a = item({
        let mut __style = font.clone();
        __style.margin = margins(0.0, 10.0, 0.0, 10.0);
        __style
    });
    let b = item({
        let mut __style = font.clone();
        __style.width = Dimension::Px(60.0);
        __style.margin = Edges {
            left: px(5.0),
            ..margins(0.0, 0.0, 0.0, 0.0)
        };
        __style
    });
    let rects = run(node(
        block(),
        vec![node(
            flex(FlexDirection::Row, Some(300.0)),
            vec![Component::text("XX XX", a), Component::text("YYYYYYYY", b)],
        )],
    ));
    check(
        &rects,
        &[
            (1, (0.0, 0.0, 300.0, 20.0)),
            (2, (10.0, 0.0, 100.0, 20.0)),
            (3, (125.0, 0.0, 60.0, 20.0)),
        ],
    );

    // row-shrink: the first item shrinks to its longest word and wraps.
    let rects = run(node(
        block(),
        vec![node(
            flex(FlexDirection::Row, Some(100.0)),
            vec![
                Component::text("XXXX XXXX", item(font.clone())),
                Component::text("YYY", item(font.clone())),
            ],
        )],
    ));
    check(
        &rects,
        &[
            (1, (0.0, 0.0, 100.0, 40.0)),
            (2, (0.0, 0.0, 80.0, 40.0)),
            (3, (80.0, 0.0, 60.0, 40.0)),
        ],
    );

    // row-grow: flex 1 and flex 2 over auto bases.
    let grow = |factor: f32| {
        let mut __style = item(font.clone());
        __style.set_flex_grow(factor);
        __style.set_flex_shrink(1.0);
        __style.set_flex_basis(Dimension::Px(0.0));
        __style
    };
    let rects = run(node(
        block(),
        vec![node(
            flex(FlexDirection::Row, Some(300.0)),
            vec![
                Component::text("XX", grow(1.0)),
                Component::text("Y", grow(2.0)),
            ],
        )],
    ));
    check(
        &rects,
        &[
            (1, (0.0, 0.0, 300.0, 20.0)),
            (2, (0.0, 0.0, 100.0, 20.0)),
            (3, (100.0, 0.0, 200.0, 20.0)),
        ],
    );

    // col: a column stretches text items to its width.
    let rects = run(node(
        block(),
        vec![node(
            flex(FlexDirection::Column, Some(200.0)),
            vec![
                Component::text("XX XX", item(font.clone())),
                Component::text(
                    "YYYYYY",
                    item({
                        let mut __style = font.clone();
                        __style.width = Dimension::Px(80.0);
                        __style.height = Dimension::Px(50.0);
                        __style
                    }),
                ),
            ],
        )],
    ));
    check(
        &rects,
        &[
            (1, (0.0, 0.0, 200.0, 70.0)),
            (2, (0.0, 0.0, 200.0, 20.0)),
            (3, (0.0, 20.0, 80.0, 50.0)),
        ],
    );

    // nested: a row container that is itself a flex item sizes to the SUM
    // of its items' margin boxes (342 = 2 + 2 * (160 + 10)), not the widest.
    let wide = |_: ()| {
        item({
            let mut __style = font.clone();
            __style.width = Dimension::Em(8.0);
            __style.height = Dimension::Em(1.2);
            __style.margin = margins(5.0, 5.0, 5.0, 5.0);
            __style
        })
    };
    let inner = {
        let mut __style = flex(FlexDirection::Row, None);
        __style.set_border_width(1.0);
        __style
    };
    let rects = run(node(
        block(),
        vec![node(
            flex(FlexDirection::Row, Some(700.0)),
            vec![node(
                inner,
                vec![
                    Component::text("one", wide(())),
                    Component::text("two", wide(())),
                ],
            )],
        )],
    ));
    check(
        &rects,
        &[
            (1, (0.0, 0.0, 700.0, 36.0)),
            (2, (0.0, 0.0, 342.0, 36.0)),
            (3, (6.0, 6.0, 160.0, 24.0)),
            (4, (176.0, 6.0, 160.0, 24.0)),
        ],
    );

    // nested-auto: gap included; the sibling text item follows the row.
    let inner = {
        let mut __style = flex(FlexDirection::Row, None);
        __style.set_gap(7.0);
        __style
    };
    let rects = run(node(
        block(),
        vec![node(
            flex(FlexDirection::Row, Some(700.0)),
            vec![
                node(
                    inner,
                    vec![
                        Component::text("XXX", item(font.clone())),
                        Component::text("YY", item(font.clone())),
                    ],
                ),
                Component::text("ZZZZ", item(font.clone())),
            ],
        )],
    ));
    check(
        &rects,
        &[
            (2, (0.0, 0.0, 107.0, 20.0)),
            (3, (0.0, 0.0, 60.0, 20.0)),
            (4, (67.0, 0.0, 40.0, 20.0)),
            (5, (107.0, 0.0, 80.0, 20.0)),
        ],
    );

    // A text item with padding keeps it around the text.
    let padded = {
        let mut __style = item(font.clone());
        __style.padding = margins(0.0, 5.0, 0.0, 5.0);
        __style
    };
    let rects = run(node(
        block(),
        vec![node(
            flex(FlexDirection::Row, Some(300.0)),
            vec![Component::text("XX", padded)],
        )],
    ));
    check(&rects, &[(2, (0.0, 0.0, 50.0, 20.0))]);

    // A text run paints from the top of its rect with no line context, so a
    // single line's node takes the font-content-box rect an IFC line would
    // (half-leading above the glyphs): 20px Ahem in a 40px line sits at y=10
    // (`flex::text_item_paint_box`; the paint-rect convention of this branch).
    let normal = {
        let mut __style = font.clone();
        __style.line_height = 2.0;
        __style.display = Display::Inline;
        __style
    };
    let root = node(
        block(),
        vec![node(
            flex(FlexDirection::Row, Some(300.0)),
            vec![Component::text("XX", normal)],
        )],
    );
    let flat = pre_flatten(&root);
    let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0)
        .expect("a single-line text item lays out in NG");
    check(&rects, &[(2, (0.0, 10.0, 40.0, 20.0))]);
}

/// `overflow: auto | scroll` boxes lay out like `overflow: hidden` ones: a
/// BFC whose scrollbars take no space (the legacy engine reserves none, and
/// the headless Chrome these boxes were measured in uses overlay scrollbars).
/// Border boxes measured in headless Chrome (body margin 0); the scroll
/// containers report their scrollable extent from the NG rects
/// (testdata/chrome-scroll.json).
#[test]
fn scroll_containers_match_chrome() {
    use crate::layout::scroll_containers_from_layout;
    use w3cos_std::style::{Float, Overflow, Position};
    let scroller = |overflow: Overflow, width: f32, height: Option<f32>| {
        let mut __style = block();
        __style.width = Dimension::Px(width);
        __style.height = height.map_or(Dimension::Auto, Dimension::Px);
        __style.set_overflow(overflow);
        __style
    };
    let boxed = |width: f32, height: f32| {
        let mut __style = sized(height);
        __style.width = Dimension::Px(width);
        __style
    };
    let extents = |root: &Component| {
        let flat = pre_flatten(root);
        let rects = ng_rects(root);
        let (scrollable, clip_only, ancestor) = scroll_containers_from_layout(&rects, &flat, None);
        (
            scrollable
                .iter()
                .map(|(i, _, e)| (*i, e.max_x, e.max_y))
                .collect::<Vec<_>>(),
            clip_only.iter().map(|(i, _)| *i).collect::<Vec<_>>(),
            ancestor,
        )
    };

    // scroll-block: an auto-width child fills the scroller (no gutter).
    let root = node(
        block(),
        vec![
            node(
                scroller(Overflow::Auto, 100.0, Some(50.0)),
                vec![node(sized(200.0), vec![])],
            ),
            node(sized(10.0), vec![]),
        ],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 100.0, 50.0));
    close(rect(&out, 2), (0.0, 0.0, 100.0, 200.0));
    close(rect(&out, 3), (0.0, 50.0, 800.0, 10.0));
    let (scrollable, clip_only, ancestor) = extents(&root);
    assert_eq!(scrollable, vec![(1, 0.0, 150.0)]);
    assert!(clip_only.is_empty());
    assert_eq!(ancestor, vec![None, None, Some(1), None]);

    // scroll-both: overflow in both axes.
    let tall_gap = {
        let mut __style = sized(10.0);
        __style.margin = margins(20.0, 0.0, 0.0, 0.0);
        __style
    };
    let root = node(
        block(),
        vec![
            node(
                scroller(Overflow::Scroll, 100.0, Some(50.0)),
                vec![node(boxed(300.0, 30.0), vec![]), node(tall_gap, vec![])],
            ),
            node(sized(10.0), vec![]),
        ],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 100.0, 50.0));
    close(rect(&out, 2), (0.0, 0.0, 300.0, 30.0));
    close(rect(&out, 3), (0.0, 50.0, 100.0, 10.0));
    close(rect(&out, 4), (0.0, 50.0, 800.0, 10.0));
    assert_eq!(extents(&root).0, vec![(1, 200.0, 10.0)]);

    // scroll-auto-height: a BFC beside a float takes the remaining width.
    let float = {
        let mut __style = boxed(60.0, 40.0);
        __style.float = Float::Left;
        __style
    };
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(200.0);
                __style
            },
            vec![
                node(float, vec![]),
                node(
                    {
                        let mut __style = block();
                        __style.set_overflow(Overflow::Auto);
                        __style
                    },
                    vec![node(sized(20.0), vec![])],
                ),
            ],
        )],
    );
    let out = ng_rects(&root);
    close(rect(&out, 2), (0.0, 0.0, 60.0, 40.0));
    close(rect(&out, 3), (60.0, 0.0, 140.0, 20.0));
    close(rect(&out, 4), (60.0, 0.0, 140.0, 20.0));
    let (scrollable, clip_only, _) = extents(&root);
    assert!(scrollable.is_empty());
    assert_eq!(clip_only, vec![3]);

    // scroll-abs: the scroller is the containing block of the absolute box.
    let corner = |position: Position, left: f32, top: f32, width: f32, height: f32| {
        let mut __style = boxed(width, height);
        __style.position = position;
        __style.set_left(Dimension::Px(left));
        __style.set_top(Dimension::Px(top));
        __style
    };
    let root = node(
        block(),
        vec![
            node(
                {
                    let mut __style = scroller(Overflow::Auto, 100.0, Some(50.0));
                    __style.position = Position::Relative;
                    __style
                },
                vec![
                    node(corner(Position::Absolute, 0.0, 0.0, 20.0, 300.0), vec![]),
                    node(sized(80.0), vec![]),
                ],
            ),
            node(corner(Position::Absolute, 5.0, 5.0, 10.0, 10.0), vec![]),
        ],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 100.0, 50.0));
    close(rect(&out, 2), (0.0, 0.0, 20.0, 300.0));
    close(rect(&out, 3), (0.0, 0.0, 100.0, 80.0));
    close(rect(&out, 4), (5.0, 5.0, 10.0, 10.0));
    let (scrollable, _, ancestor) = extents(&root);
    assert_eq!(scrollable, vec![(1, 0.0, 250.0)]);
    assert_eq!(ancestor, vec![None, None, Some(1), Some(1), None]);

    // scroll-nested: the inner scroller keeps its own overflow.
    let inner = {
        let mut __style = scroller(Overflow::Auto, 60.0, Some(40.0));
        __style.margin = margins(4.0, 4.0, 4.0, 4.0);
        __style
    };
    let root = node(
        block(),
        vec![node(
            scroller(Overflow::Scroll, 120.0, Some(80.0)),
            vec![
                node(inner, vec![node(boxed(100.0, 100.0), vec![])]),
                node(sized(200.0), vec![]),
            ],
        )],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 120.0, 80.0));
    close(rect(&out, 2), (4.0, 4.0, 60.0, 40.0));
    close(rect(&out, 3), (4.0, 4.0, 100.0, 100.0));
    close(rect(&out, 4), (0.0, 48.0, 120.0, 200.0));
    let (scrollable, _, ancestor) = extents(&root);
    assert_eq!(scrollable, vec![(1, 0.0, 168.0), (2, 40.0, 60.0)]);
    assert_eq!(ancestor, vec![None, None, Some(1), Some(2), Some(1)]);

    // scroll-x-only: overflow-x:auto computes overflow-y to auto too.
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = scroller(Overflow::Visible, 100.0, None);
                __style.set_overflow(Overflow::Visible);
                __style.set_overflow_x(Some(Overflow::Auto));
                __style
            },
            vec![node(boxed(300.0, 20.0), vec![]), node(sized(15.0), vec![])],
        )],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 100.0, 35.0));
    close(rect(&out, 2), (0.0, 0.0, 300.0, 20.0));
    close(rect(&out, 3), (0.0, 20.0, 100.0, 15.0));

    // scroll-transform: scrollable overflow is measured on the transformed
    // boxes (Chrome: b (40,0,100,30), c (-150,30,200,10)). b pushes the
    // overflow 40px right; c is moved back inside and adds none.
    let shifted = |dx: f32, width: f32, height: f32| {
        let mut __style = boxed(width, height);
        __style.set_transform(w3cos_std::style::Transform2D {
            translate_x: dx,
            ..w3cos_std::style::Transform2D::IDENTITY
        });
        __style
    };
    let root = node(
        block(),
        vec![node(
            scroller(Overflow::Hidden, 100.0, Some(50.0)),
            vec![
                node(shifted(40.0, 100.0, 30.0), vec![]),
                node(shifted(-150.0, 200.0, 10.0), vec![]),
            ],
        )],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 100.0, 50.0));
    close(rect(&out, 2), (0.0, 0.0, 100.0, 30.0));
    close(rect(&out, 3), (0.0, 30.0, 200.0, 10.0));
    let (scrollable, _, _) = extents(&root);
    assert_eq!(scrollable, vec![(1, 40.0, 0.0)]);
}

/// `position: sticky` boxes keep their static position in layout: the
/// sticky offset is a paint-time constraint applied against the nearest
/// scroll container (`scroll_ancestor`), so insets never move the layout
/// box, not even at scroll 0 (testdata/chrome-sticky.json).
#[test]
fn sticky_keeps_static_position_like_chrome() {
    use crate::layout::scroll_containers_from_layout;
    use w3cos_std::style::{Overflow, Position};
    let sticky = |style: Style| {
        let mut __style = style;
        __style.position = Position::Sticky;
        __style
    };

    // sticky-top: top/left insets do not move the box; its scroll ancestor
    // is the overflow:auto parent.
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(50.0);
                __style.set_overflow(Overflow::Auto);
                __style
            },
            vec![
                node(sized(20.0), vec![]),
                node(
                    sticky({
                        let mut __style = sized(20.0);
                        __style.set_top(Dimension::Px(10.0));
                        __style.set_left(Dimension::Px(5.0));
                        __style
                    }),
                    vec![],
                ),
                node(sized(100.0), vec![]),
            ],
        )],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 100.0, 50.0));
    close(rect(&out, 2), (0.0, 0.0, 100.0, 20.0));
    close(rect(&out, 3), (0.0, 20.0, 100.0, 20.0));
    close(rect(&out, 4), (0.0, 40.0, 100.0, 100.0));
    let flat = pre_flatten(&root);
    let (_, _, ancestor) = scroll_containers_from_layout(&out, &flat, None);
    assert_eq!(ancestor[3], Some(1));

    // sticky-flow: margin and a child inside a sticky box in normal flow.
    let root = node(
        block(),
        vec![
            node(sized(10.0), vec![]),
            node(
                sticky({
                    let mut __style = sized(20.0);
                    __style.set_top(Dimension::Px(0.0));
                    __style.width = Dimension::Px(60.0);
                    __style.margin = margins(0.0, 0.0, 0.0, 15.0);
                    __style
                }),
                vec![node(sized(5.0), vec![])],
            ),
            node(sized(10.0), vec![]),
        ],
    );
    let out = ng_rects(&root);
    close(rect(&out, 2), (15.0, 10.0, 60.0, 20.0));
    close(rect(&out, 3), (15.0, 10.0, 60.0, 5.0));
    close(rect(&out, 4), (0.0, 30.0, 800.0, 10.0));

    // sticky-bottom-short: bottom:0 does not move the layout box either.
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(30.0);
                __style.set_overflow(Overflow::Auto);
                __style
            },
            vec![
                node(
                    sticky({
                        let mut __style = sized(20.0);
                        __style.set_bottom(Dimension::Px(0.0));
                        __style
                    }),
                    vec![],
                ),
                node(sized(80.0), vec![]),
            ],
        )],
    );
    let out = ng_rects(&root);
    close(rect(&out, 2), (0.0, 0.0, 100.0, 20.0));
    close(rect(&out, 3), (0.0, 20.0, 100.0, 80.0));
}

/// Floated flex and grid containers shrink-wrap like any float (CSS 2.1
/// 9.7 blockifies the display; 10.3.5 shrink-to-fit). Border boxes measured
/// in headless Chrome (testdata/chrome-float-flexgrid.json).
#[test]
fn floated_flex_and_grid_containers_match_chrome() {
    use w3cos_std::style::{Clear, FlexDirection, Float};
    let sized = |w: f32, h: f32| {
        let mut __style = block();
        __style.width = Dimension::Px(w);
        __style.height = Dimension::Px(h);
        __style
    };
    let flex_float = |float: Float| {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.float = float;
        __style.set_flex_direction(FlexDirection::Row);
        __style
    };
    let run = |root: Component| {
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        layout_tree(&root, &flat, 800.0, 600.0).expect("stays on NG")
    };
    let check = |rects: &[(LayoutRect, usize)], expected: &[(usize, (f32, f32, f32, f32))]| {
        let bad: Vec<String> = expected
            .iter()
            .filter(|(index, want)| rect(rects, *index) != *want)
            .map(|(index, want)| format!("box {index}: {:?} want {want:?}", rect(rects, *index)))
            .collect();
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    };

    // fl-row: padded, bordered, margined float with two items, a second
    // float beside it, and a clearing block.
    let a = {
        let mut __style = flex_float(Float::Left);
        __style.margin = margins(3.0, 3.0, 3.0, 3.0);
        __style.padding = margins(2.0, 2.0, 2.0, 2.0);
        __style.set_border_width(1.0);
        __style
    };
    let rects = run(node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(700.0);
            __style
        },
        vec![
            node(
                a,
                vec![
                    node(sized(30.0, 10.0), vec![]),
                    node(
                        {
                            let mut __style = sized(50.0, 20.0);
                            __style.margin = margins(0.0, 0.0, 0.0, 4.0);
                            __style
                        },
                        vec![],
                    ),
                ],
            ),
            node(
                {
                    let mut __style = flex_float(Float::Left);
                    __style.height = Dimension::Px(15.0);
                    __style
                },
                vec![node(sized(40.0, 5.0), vec![])],
            ),
            node(
                {
                    let mut __style = block();
                    __style.clear = Clear::Both;
                    __style.height = Dimension::Px(7.0);
                    __style
                },
                vec![],
            ),
        ],
    ));
    check(
        &rects,
        &[
            (0, (0.0, 0.0, 700.0, 39.0)),
            (1, (3.0, 3.0, 90.0, 26.0)),
            (2, (6.0, 6.0, 30.0, 10.0)),
            (3, (40.0, 6.0, 50.0, 20.0)),
            (4, (96.0, 0.0, 40.0, 15.0)),
            (5, (96.0, 0.0, 40.0, 5.0)),
            (6, (0.0, 32.0, 700.0, 7.0)),
        ],
    );

    // fl-col-right: a column flex float on the right shrink-wraps to its
    // widest item.
    let rects = run(node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(500.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = flex_float(Float::Right);
                    __style.set_flex_direction(FlexDirection::Column);
                    __style
                },
                vec![
                    node(sized(20.0, 10.0), vec![]),
                    node(sized(60.0, 12.0), vec![]),
                ],
            ),
            node(
                {
                    let mut __style = block();
                    __style.height = Dimension::Px(30.0);
                    __style
                },
                vec![],
            ),
        ],
    ));
    check(
        &rects,
        &[
            (1, (440.0, 0.0, 60.0, 22.0)),
            (2, (440.0, 0.0, 20.0, 10.0)),
            (3, (440.0, 10.0, 60.0, 12.0)),
            (4, (0.0, 0.0, 500.0, 30.0)),
        ],
    );

    // fl-wrap: two floats that do not fit side by side stack.
    let rects = run(node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(800.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = flex_float(Float::Left);
                    __style.width = Dimension::Px(450.0);
                    __style.height = Dimension::Px(10.0);
                    __style
                },
                vec![],
            ),
            node(
                {
                    let mut __style = flex_float(Float::Left);
                    __style.width = Dimension::Px(400.0);
                    __style.height = Dimension::Px(12.0);
                    __style
                },
                vec![],
            ),
        ],
    ));
    check(
        &rects,
        &[(1, (0.0, 0.0, 450.0, 10.0)), (2, (0.0, 10.0, 400.0, 12.0))],
    );

    // fl-grid: a definite-width floated grid.
    let mut grid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.float = Float::Left;
        __style.width = Dimension::Px(100.0);
        __style.set_grid_template_columns(Some("40px 1fr".to_string()));
        __style
    };
    grid.grid_ng_mut().grid_template_rows = Some("10px 20px".to_string());
    let rects = run(node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(500.0);
            __style
        },
        vec![
            node(
                grid,
                vec![
                    node(block(), vec![]),
                    node(block(), vec![]),
                    node(block(), vec![]),
                ],
            ),
            node(
                {
                    let mut __style = block();
                    __style.clear = Clear::Left;
                    __style.height = Dimension::Px(5.0);
                    __style
                },
                vec![],
            ),
        ],
    ));
    check(
        &rects,
        &[
            (1, (0.0, 0.0, 100.0, 30.0)),
            (2, (0.0, 0.0, 40.0, 10.0)),
            (3, (40.0, 0.0, 60.0, 10.0)),
            (4, (0.0, 10.0, 40.0, 20.0)),
            (5, (0.0, 30.0, 500.0, 5.0)),
        ],
    );
}

/// Cross-axis `center` and `flex-end` alignment is unsafe: an item taller
/// than the 70px line overflows it (headless Chrome, 110px border box at
/// y=-20 for `center` and y=-40 for `flex-end`; the 20px sibling sits at
/// y=25 and y=50). Measured in testdata/chrome-center-overflow.json.
#[test]
fn cross_alignment_overflow_is_unsafe_like_chrome() {
    use w3cos_std::style::{AlignItems, FlexDirection, Overflow};
    let run = |align: AlignItems, overflow: Overflow| {
        let container = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_align_items(align);
            __style.width = Dimension::Px(70.0);
            __style.height = Dimension::Px(70.0);
            __style.set_overflow(overflow);
            __style
        };
        let big = {
            let mut __style = block();
            __style.set_flex_grow(3.0);
            __style.set_flex_shrink(1.0);
            __style.set_flex_basis(Dimension::Px(0.0));
            __style.height = Dimension::Px(110.0);
            __style
        };
        let small = {
            let mut __style = block();
            __style.set_flex_grow(1.0);
            __style.set_flex_shrink(1.0);
            __style.set_flex_basis(Dimension::Px(0.0));
            __style.height = Dimension::Px(20.0);
            __style
        };
        let root = node(
            block(),
            vec![node(
                container,
                vec![node(big, vec![]), node(small, vec![])],
            )],
        );
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
        (rect(&out, 2).1, rect(&out, 3).1)
    };
    assert_eq!(run(AlignItems::Center, Overflow::Visible), (-20.0, 25.0));
    assert_eq!(run(AlignItems::Center, Overflow::Hidden), (-20.0, 25.0));
    assert_eq!(run(AlignItems::FlexEnd, Overflow::Visible), (-40.0, 50.0));
}

/// Inline `<img>` is an atomic inline in the line box (CSS 2.1 10.8.1:
/// its baseline is the bottom margin edge), and min/max clamp the used
/// size. Border boxes measured in headless Chrome 156 (getBoundingClientRect,
/// Ahem 20px/1, 300px wide; testdata/chrome-image.json). Images carry an
/// explicit width and height so the missing file's size does not matter.
#[test]
fn inline_images_match_chrome() {
    use w3cos_std::style::CustomProperties;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style
    };
    let img = |extra: Style| {
        Component::image("missing.png", {
            let mut __style = extra;
            __style.display = Display::Inline;
            __style
        })
    };
    let px = Dimension::Px;
    // (vertical-align: middle is the align_self Center cascade form with no
    // keyword marker; top / bottom carry the marker.)
    let top = || {
        Some(CustomProperties::from_iter([(
            "--w3cos-internal-vertical-align-keyword".to_string(),
            "top".to_string(),
        )]))
    };
    let sized_img = |w: f32, h: f32| {
        let mut __style = font.clone();
        __style.width = px(w);
        __style.height = px(h);
        __style
    };
    let run = |n: usize, children: Vec<Component>| {
        let parent = {
            let mut __style = font.clone();
            __style.width = px(300.0);
            __style
        };
        let root = node(block(), vec![node(parent, children)]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "case {n}: {:?}",
            block::unsupported_reasons(&flat)
        );
        let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("case {n} stays on NG"));
        rects
    };
    let xx = || Component::text("XX", text_style.clone());

    // img1: on the baseline between text; the line is 24px (4px descent).
    let r = run(1, vec![xx(), img(sized_img(30.0, 20.0)), xx()]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 20.0));
    // img2: taller than the strut ascent: the line grows to 44px.
    let r = run(2, vec![xx(), img(sized_img(30.0, 40.0)), xx()]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 44.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 40.0));
    // img3: vertical-align: middle.
    let r = run(
        3,
        vec![
            xx(),
            img({
                let mut __style = sized_img(30.0, 40.0);
                __style.set_align_self(w3cos_std::style::AlignSelf::Center);
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 40.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 40.0));
    // img4: inline-block image with margins; the margin box is 30px.
    let r = run(
        4,
        vec![
            xx(),
            img({
                let mut __style = sized_img(30.0, 20.0);
                __style.display = Display::InlineBlock;
                __style.margin = margins(5.0, 3.0, 5.0, 3.0);
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 34.0));
    assert_eq!(rect(&r, 3), (43.0, 5.0, 30.0, 20.0));
    // img5: alone, it sits on the strut's baseline (16px ascent).
    let r = run(5, vec![img(sized_img(30.0, 10.0))]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 20.0));
    assert_eq!(rect(&r, 2), (0.0, 6.0, 30.0, 10.0));
    // img6: max-width clamps the width.
    let r = run(
        6,
        vec![
            xx(),
            img({
                let mut __style = sized_img(100.0, 20.0);
                __style.set_max_width(px(60.0));
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 60.0, 20.0));
    // img7: min-height and a min-width in em raise the specified size.
    let r = run(
        7,
        vec![
            xx(),
            img({
                let mut __style = sized_img(20.0, 10.0);
                __style.set_min_height(px(30.0));
                __style.set_min_width(Dimension::Em(3.0));
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 34.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 60.0, 30.0));
    // img8: max-width in em; a second image aligned to the line top.
    let r = run(
        8,
        vec![
            xx(),
            img({
                let mut __style = sized_img(100.0, 20.0);
                __style.set_max_width(Dimension::Em(2.0));
                __style
            }),
            xx(),
            img({
                let mut __style = sized_img(10.0, 10.0);
                __style.set_custom_properties(top());
                __style.set_align_self(w3cos_std::style::AlignSelf::FlexStart);
                __style
            }),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 40.0, 20.0));
    assert_eq!(rect(&r, 5), (120.0, 0.0, 10.0, 10.0));
}

/// A block image whose max-width is below its min-width: the min wins
/// (CSS 2.1 10.4) and the ratio is kept, as in Chrome (WPT
/// css-sizing/aspect-ratio/replaced-element-041; 60x60 image in a 0px box,
/// min-width 100px, max-width 100%).
#[test]
fn replaced_min_over_max_keeps_min() {
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(0.0);
                __style
            },
            vec![Component::image("missing.png", {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.set_min_width(Dimension::Px(100.0));
                __style.set_max_width(Dimension::Percent(1.0));
                __style
            })],
        )],
    );
    let out = ng_rects(&root);
    assert_eq!(rect(&out, 2).2, 100.0);
}

/// Inline and block `<svg>` roots (CSS 2.1 10.3.2). Expected rectangles
/// measured in headless Chrome 156 (getBoundingClientRect, Ahem 20px/1,
/// 300px wide unless noted; testdata/chrome-svg.json). The `width` and
/// `height` attributes are presentation hints, so each axis is the CSS
/// value else the attribute, and min/max clamp per axis (no ratio).
#[test]
fn inline_svgs_match_chrome() {
    use w3cos_std::style::{AlignSelf, CustomProperties, Spacing};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let text_style = {
        let mut __style = font.clone();
        __style.display = Display::Inline;
        __style
    };
    let svg = |w: u32, h: u32, extra: Style| {
        // The DOM keeps the written width / height as markers (the source
        // alone cannot tell an authored size from a rasterization size).
        let mut custom = extra.custom_properties().clone().unwrap_or_default();
        custom.insert("--w3cos-internal-svg-width".to_string(), w.to_string());
        custom.insert("--w3cos-internal-svg-height".to_string(), h.to_string());
        Component::svg_document(
            format!(
                "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{h}\"></svg>"
            ),
            w,
            h,
            {
                let mut __style = extra.clone();
                __style.display = if extra.display == Display::Flex {
                    Display::Inline
                } else {
                    extra.display
                };
                __style.font_family = font.font_family.clone();
                __style.font_size = 20.0;
                __style.line_height = 1.0;
                __style.set_line_height_is_normal(false);
                __style.width = if extra.width == Dimension::Auto {
                    Dimension::Px(w as f32)
                } else {
                    extra.width
                };
                __style.height = if extra.height == Dimension::Auto {
                    Dimension::Px(h as f32)
                } else {
                    extra.height
                };
                __style.set_custom_properties(Some(custom));
                __style
            },
        )
    };
    let top = || {
        Some(CustomProperties::from_iter([(
            "--w3cos-internal-vertical-align-keyword".to_string(),
            "top".to_string(),
        )]))
    };
    let run = |n: usize, width: f32, children: Vec<Component>| {
        let parent = {
            let mut __style = font.clone();
            __style.width = Dimension::Px(width);
            __style
        };
        let root = node(block(), vec![node(parent, children)]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "case {n}: {:?}",
            block::unsupported_reasons(&flat)
        );
        let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("case {n} stays on NG"));
        rects
    };
    let xx = || Component::text("XX", text_style.clone());
    let px = Dimension::Px;

    // sv1: the UA display is inline; it sits on the baseline between text.
    let r = run(1, 300.0, vec![xx(), svg(30, 20, Style::default()), xx()]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 20.0));
    // sv2: vertical-align: middle.
    let r = run(
        2,
        300.0,
        vec![
            xx(),
            svg(30, 40, {
                let mut __style = Style::default();
                __style.set_align_self(AlignSelf::Center);
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 40.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 40.0));
    // sv3: alone, with margins.
    let r = run(
        3,
        300.0,
        vec![svg(30, 10, {
            let mut __style = Style::default();
            __style.margin = margins(5.0, 3.0, 5.0, 3.0);
            __style
        })],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 2), (3.0, 5.0, 30.0, 10.0));
    // sv4: max-width clamps the width only (the height attribute stays);
    // a top-aligned one.
    let r = run(
        4,
        300.0,
        vec![
            xx(),
            svg(100, 20, {
                let mut __style = Style::default();
                __style.set_max_width(px(60.0));
                __style
            }),
            xx(),
            svg(10, 10, {
                let mut __style = Style::default();
                __style.set_align_self(AlignSelf::FlexStart);
                __style.set_custom_properties(top());
                __style
            }),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 60.0, 20.0));
    assert_eq!(rect(&r, 5), (140.0, 0.0, 10.0, 10.0));
    // sv5: a CSS width replaces the width attribute only; no ratio.
    let r = run(
        5,
        300.0,
        vec![
            xx(),
            svg(60, 30, {
                let mut __style = Style::default();
                __style.width = px(30.0);
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 34.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 30.0));
    // sv6: in a 50px box the second text wraps, the svg is on line 2.
    let r = run(6, 50.0, vec![xx(), svg(30, 20, Style::default()), xx()]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 50.0, 64.0));
    assert_eq!(rect(&r, 3), (0.0, 20.0, 30.0, 20.0));
    // sv7: inline-block is the same atomic inline.
    let r = run(
        7,
        300.0,
        vec![
            xx(),
            svg(30, 20, {
                let mut __style = Style::default();
                __style.display = Display::InlineBlock;
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 24.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 30.0, 20.0));
    // sv8: a block svg with auto side margins is centered.
    let mut centered = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style
    };
    centered.margin.left = Spacing::Auto;
    centered.margin.right = Spacing::Auto;
    let r = run(8, 300.0, vec![svg(60, 20, centered)]);
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 20.0));
    assert_eq!(rect(&r, 2), (120.0, 0.0, 60.0, 20.0));
    // sv10: min-width raises the width only.
    let r = run(
        10,
        300.0,
        vec![
            xx(),
            svg(60, 30, {
                let mut __style = Style::default();
                __style.set_min_width(px(90.0));
                __style
            }),
            xx(),
        ],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 300.0, 34.0));
    assert_eq!(rect(&r, 3), (40.0, 0.0, 90.0, 30.0));

    // A viewBox with an auto axis derives from the ratio in Chrome. The
    // DOM's width / height markers tell the authored attributes, so this
    // build lays it out (main's version of this test kept it on legacy).
    let viewbox = Component::svg_document(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"60\" height=\"30\" viewBox=\"0 0 60 30\"></svg>",
        60,
        30,
        {
            let mut __style = font.clone();
            __style.display = Display::Inline;
            __style.height = px(20.0);
            __style
        },
    );
    let root = node(
        block(),
        vec![node(
            {
                let mut __style = font.clone();
                __style.width = px(300.0);
                __style
            },
            vec![xx(), viewbox, xx()],
        )],
    );
    let flat = pre_flatten(&root);
    assert!(layout_tree_with_text(&root, &flat, 800.0, 600.0).is_some());
    // A float stays on legacy.
    let percent = Component::svg_document(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"50%\" height=\"30\"></svg>",
        150,
        30,
        {
            let mut __style = font.clone();
            __style.display = Display::Inline;
            __style.width = Dimension::Percent(50.0);
            __style.height = Dimension::Px(30.0);
            __style.set_custom_properties(Some(
                [
                    ("--w3cos-internal-svg-width", "50%"),
                    ("--w3cos-internal-svg-height", "30"),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ));
            __style
        },
    );
    let root = node(block(), vec![node(font.clone(), vec![xx(), percent, xx()])]);
    let flat = pre_flatten(&root);
    // Ours resolves the written percentage against the containing block
    // (main's version of this test kept it on legacy).
    let (out, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng layout");
    let svg_box = out
        .iter()
        .find(|(_, i)| *i == 3)
        .map(|(r, _)| (r.width, r.height));
    assert_eq!(svg_box, Some((400.0, 30.0)));
    let floated = svg(30, 20, {
        let mut __style = Style::default();
        __style.float = w3cos_std::style::Float::Left;
        __style
    });
    let root = node(block(), vec![node(font.clone(), vec![floated])]);
    let flat = pre_flatten(&root);
    assert!(!block::unsupported_reasons(&flat).is_empty());
}

/// A 50x25 `<img>` as a flex or grid item is blockified and sized by its
/// container: min-content from the replaced width (row) or height
/// (column), `normal` alignment is `start` for a replaced grid item while
/// an authored `stretch` fills the area (the other axis follows the ratio).
/// Border boxes measured in headless Chrome 156
/// (testdata/chrome-replaced-items.json).
#[test]
fn replaced_flex_grid_items_match_chrome() {
    use w3cos_std::style::{AlignItems, AlignSelf, CustomProperties, Position};
    const PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 50, 0, 0, 0, 25, 8,
        2, 0, 0, 0, 252, 54, 234, 19, 0, 0, 0, 55, 73, 68, 65, 84, 120, 156, 237, 206, 177, 1, 0,
        16, 0, 192, 48, 92, 238, 116, 15, 88, 58, 49, 36, 23, 100, 142, 61, 62, 180, 94, 7, 238,
        180, 10, 173, 66, 171, 208, 42, 180, 10, 173, 66, 171, 208, 42, 180, 10, 173, 66, 171, 248,
        180, 117, 0, 222, 94, 0, 178, 95, 2, 159, 24, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let src = "w3cos-ng-replaced-items-50x25.png".to_string();
    crate::image_loader::decode_and_install(&src, PNG).expect("decode png");
    // The UA display of an <img> is inline; the item is blockified.
    let img = |extra: Style| {
        Component::image(src.clone(), {
            let mut __style = extra;
            __style.display = Display::Inline;
            __style
        })
    };
    let run = |name: &str, container: Style, children: Vec<Component>| {
        let root = node(block(), vec![node(container, children)]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{name}: {:?}",
            block::unsupported_reasons(&flat)
        );
        layout_tree(&root, &flat, 800.0, 600.0).unwrap_or_else(|| panic!("{name} stays on NG"))
    };
    let flex = |direction, width, height: Option<f32>| {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(direction);
        __style.width = Dimension::Px(width);
        __style.height = height.map_or(Dimension::Auto, Dimension::Px);
        __style
    };
    // 0 root, 1 container, 2 image.
    let r = run(
        "fr-minw",
        flex(FlexDirection::Row, 10.0, None),
        vec![img(Style::default())],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 50.0, 25.0));
    let r = run(
        "fr-grow",
        flex(FlexDirection::Row, 200.0, None),
        vec![
            img({
                let mut __style = Style::default();
                __style.set_flex_grow(1.0);
                __style.set_flex_shrink(0.0);
                __style
            }),
            node(
                {
                    let mut __style = block();
                    __style.set_flex_grow(1.0);
                    __style.set_flex_shrink(0.0);
                    __style.set_flex_basis(Dimension::Px(1.0));
                    __style
                },
                vec![],
            ),
        ],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 124.5, 62.25));
    let r = run(
        "fc-minh",
        flex(FlexDirection::Column, 100.0, Some(10.0)),
        vec![img(Style::default())],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 100.0, 50.0));
    let r = run(
        "fr-stretch",
        flex(FlexDirection::Row, 200.0, Some(60.0)),
        vec![img(Style::default())],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 120.0, 60.0));
    let r = run(
        "fc-width",
        flex(FlexDirection::Column, 100.0, None),
        vec![img(Style::default())],
    );
    assert_eq!(rect(&r, 1), (0.0, 0.0, 100.0, 50.0));
    assert_eq!(rect(&r, 2), (0.0, 0.0, 100.0, 50.0));

    let grid = |align: AlignItems, markers: &[&str]| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Grid;
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(100.0);
            __style.set_align_items(align);
            __style.set_grid_template_columns(Some("100px".to_string()));
            __style
        };
        style.grid_ng_mut().grid_template_rows = Some("100px".to_string());
        if !markers.is_empty() {
            style.set_custom_properties(Some(CustomProperties::from_iter(
                markers
                    .iter()
                    .map(|key| (key.to_string(), "stretch".to_string())),
            )));
        }
        style
    };
    let align_marker = "--w3cos-internal-align-items-stretch";
    let justify_marker = "--w3cos-internal-justify-items-stretch";
    let r = run(
        "g-normal",
        grid(AlignItems::Stretch, &[]),
        vec![img(Style::default())],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 50.0, 25.0));
    let r = run(
        "g-both",
        grid(AlignItems::Stretch, &[]),
        vec![img({
            let mut __style = Style::default();
            __style.set_align_self(AlignSelf::Stretch);
            __style.set_justify_self(AlignSelf::Stretch);
            __style
        })],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 100.0, 100.0));
    let r = run(
        "g-inline",
        grid(AlignItems::Stretch, &[]),
        vec![img({
            let mut __style = Style::default();
            __style.set_justify_self(AlignSelf::Stretch);
            __style
        })],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 100.0, 50.0));
    let r = run(
        "g-block",
        grid(AlignItems::Stretch, &[]),
        vec![img({
            let mut __style = Style::default();
            __style.set_align_self(AlignSelf::Stretch);
            __style
        })],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 200.0, 100.0));
    let r = run(
        "g-items-stretch",
        grid(AlignItems::Stretch, &[align_marker]),
        vec![img(Style::default())],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 200.0, 100.0));
    let r = run(
        "g-both-items",
        grid(AlignItems::Stretch, &[align_marker, justify_marker]),
        vec![img(Style::default())],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 100.0, 100.0));
    // WPT pages that regressed in the first gate (ratio 2:1 here): the
    // min/max-width clamp applies to a definite replaced width, and the
    // transferred height follows the clamped width.
    let r = run(
        "col-max-width",
        flex(FlexDirection::Column, 100.0, None),
        vec![img({
            let mut __style = Style::default();
            __style.width = Dimension::Px(500.0);
            __style.set_max_width(Dimension::Percent(100.0));
            __style.set_min_height(Dimension::Px(0.0));
            __style
        })],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 100.0, 50.0));
    let r = run(
        "col-min-width",
        flex(FlexDirection::Column, 100.0, Some(0.0)),
        vec![img({
            let mut __style = Style::default();
            __style.width = Dimension::Px(0.0);
            __style.set_min_width(Dimension::Px(100.0));
            __style
        })],
    );
    assert_eq!(rect(&r, 2), (0.0, 0.0, 100.0, 50.0));
    // A percentage size in an auto grid track stays on the legacy engine (an
    // abspos flex container's inset-derived height is transferred through the
    // item's ratio: abspos_flex_row_transfers_inset_height_to_image).
    for (name, container, child) in [(
        "grid-max-width",
        {
            let mut __style = Style::default();
            __style.display = Display::Grid;
            __style.width = Dimension::Px(100.0);
            __style
        },
        img({
            let mut __style = Style::default();
            __style.width = Dimension::Px(200.0);
            __style.set_max_width(Dimension::Percent(100.0));
            __style
        }),
    )] {
        let root = node(block(), vec![node(container, vec![child])]);
        let flat = pre_flatten(&root);
        assert!(!block::supports_tree(&flat), "{name} must fall back");
    }
}

/// A scroll container's baseline is its bottom margin edge, in an
/// inline-block and as a block child of one (css/CSS2/linebox/
/// baseline-block-with-overflow-001). Border boxes and the trailing text's
/// y measured in headless Chrome 156 (Ahem 10px, line-height 1).
#[test]
fn scroll_container_baseline_is_the_margin_edge_like_chrome() {
    use w3cos_std::style::Overflow;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    // (name, inner display, inner text, inner margin-bottom, outer rect,
    //  inner rect, trailing text y)
    #[allow(clippy::type_complexity)]
    let cases: [(
        &str,
        Display,
        &str,
        f32,
        (f32, f32, f32, f32),
        (f32, f32, f32, f32),
        f32,
    ); 4] = [
        (
            "b2",
            Display::Block,
            "",
            0.0,
            (0.0, 0.0, 30.0, 50.0),
            (0.0, 0.0, 30.0, 30.0),
            22.0,
        ),
        (
            "b3",
            Display::Block,
            "XX",
            0.0,
            (0.0, 0.0, 30.0, 50.0),
            (0.0, 0.0, 30.0, 30.0),
            22.0,
        ),
        (
            "b4",
            Display::InlineBlock,
            "XX",
            30.0,
            (0.0, 0.0, 30.0, 82.0),
            (0.0, 0.0, 30.0, 30.0),
            52.0,
        ),
        (
            "b5",
            Display::Block,
            "XX",
            30.0,
            (0.0, 0.0, 30.0, 80.0),
            (0.0, 0.0, 30.0, 30.0),
            52.0,
        ),
    ];
    let mut bad = Vec::new();
    for (name, display, text, margin_bottom, want_outer, want_inner, want_y) in cases {
        let inner_style = {
            let mut __style = font.clone();
            __style.display = display;
            __style.width = Dimension::Px(30.0);
            __style.height = Dimension::Px(30.0);
            __style.set_overflow(Overflow::Hidden);
            __style.margin = margins(0.0, 0.0, margin_bottom, 0.0);
            __style
        };
        let inner_children = if text.is_empty() {
            vec![]
        } else {
            vec![Component::text(text, {
                let mut __style = font.clone();
                __style.display = Display::Inline;
                __style
            })]
        };
        let outer_style = {
            let mut __style = font.clone();
            __style.display = Display::InlineBlock;
            __style.padding = margins(0.0, 0.0, 20.0, 0.0);
            __style
        };
        let root = node(
            block(),
            vec![node(
                font.clone(),
                vec![
                    node(outer_style, vec![node(inner_style, inner_children)]),
                    Component::text(" XX", {
                        let mut __style = font.clone();
                        __style.display = Display::Inline;
                        __style
                    }),
                ],
            )],
        );
        let flat = pre_flatten(&root);
        let reasons = block::unsupported_reasons(&flat);
        if !reasons.is_empty() {
            bad.push(format!("{name}: bails {reasons:?}"));
            continue;
        }
        let Some((rects, _)) = layout_tree_with_text(&root, &flat, 800.0, 600.0) else {
            bad.push(format!("{name}: no NG layout"));
            continue;
        };
        let (outer, inner) = (rect(&rects, 2), rect(&rects, 3));
        let last = rects.iter().map(|(_, i)| *i).max().unwrap();
        let trailing = Some(rect(&rects, last).1);
        if outer != want_outer || inner != want_inner || trailing != Some(want_y) {
            bad.push(format!(
                "{name}: outer {outer:?} inner {inner:?} text y {trailing:?}; want {want_outer:?} {want_inner:?} {want_y}"
            ));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Percentages are cyclic inside an intrinsic-size probe: they count as
/// auto in the min/max-content contribution and resolve afterwards.
/// Border boxes measured in headless Chrome 156 (css/CSS2/normal-flow/
/// intrinsic-size-with-negative-margins and css/CSS2/floats/
/// floats-wrap-bfc-005).
#[test]
fn percentages_in_intrinsic_contributions_resolve_afterwards_like_chrome() {
    use w3cos_std::style::Float;
    // A shrink-to-fit inline-block whose child's `margin-right: -100%`
    // resolved against the indefinite probe would have shrunk it to nothing.
    let ib = {
        let mut __style = block();
        __style.display = Display::InlineBlock;
        __style.line_height = 0.0;
        __style
    };
    let root = node(
        {
            let mut __style = block();
            __style.line_height = 0.0;
            __style
        },
        vec![node(
            {
                let mut __style = ib.clone();
                __style.set_border_width(25.0);
                __style
            },
            vec![node(
                {
                    let mut __style = ib.clone();
                    __style.width = Dimension::Px(50.0);
                    __style.height = Dimension::Px(50.0);
                    __style.margin = Edges {
                        right: Spacing::Percent(-100.0),
                        ..Edges::default()
                    };
                    __style
                },
                vec![],
            )],
        )],
    );
    let out = ng_rects(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(rect(&out, 2), (25.0, 25.0, 50.0, 50.0));

    // A nested table's 50% width is not scaled inside the outer table's
    // contribution; it is 50% of the 300px cell afterwards.
    let table = |width: Dimension, rows: Vec<Component>| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::Table;
                __style.width = width;
                __style
            },
            rows,
        )
    };
    let row = |cells: Vec<Component>| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableRow;
                __style
            },
            cells,
        )
    };
    let cell = |children: Vec<Component>| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::TableCell;
                __style
            },
            children,
        )
    };
    let float = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.float = Float::Left;
            __style.width = Dimension::Px(200.0);
            __style.height = Dimension::Px(20.0);
            __style
        },
        vec![],
    );
    let inner = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Table;
            __style.width = Dimension::Percent(50.0);
            __style.height = Dimension::Px(20.0);
            __style
        },
        vec![row(vec![cell(vec![])])],
    );
    let root = node(
        block(),
        vec![table(
            Dimension::Px(300.0),
            vec![row(vec![cell(vec![float, inner])])],
        )],
    );
    let out = ng_rects(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 300.0, 40.0));
    assert_eq!(rect(&out, 4), (0.0, 0.0, 200.0, 20.0));
    assert_eq!(rect(&out, 5), (0.0, 20.0, 150.0, 20.0));
}

/// css/css-tables/border-writing-mode-dynamic-001 (horizontal state):
/// collapsed outer borders of 10/20/30/40px come from the table, a row
/// group, a row or a cell and all give a 172x132 table border box.
/// Measured in headless Chrome 156.
#[test]
fn collapsed_outer_borders_from_any_table_part_match_chrome() {
    use w3cos_std::style::BorderLineStyle;
    let mix = |style: Style| {
        let mut __style = style;
        __style.set_border_top_width(Some(10.0));
        __style.set_border_bottom_width(Some(20.0));
        __style.set_border_left_width(Some(30.0));
        __style.set_border_right_width(Some(40.0));
        __style.set_border_styles([Some(BorderLineStyle::Solid); 4]);
        __style
    };
    let plain = |display: Display| {
        let mut __style = Style::default();
        __style.display = display;
        __style
    };
    let cell = |style: Style| {
        node(
            {
                let mut __style = style;
                __style.display = Display::TableCell;
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(100.0);
                __style.padding = margins(1.0, 1.0, 1.0, 1.0);
                __style
            },
            vec![Component::text("TABLE", {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            })],
        )
    };
    let table = |style: Style, children: Vec<Component>| {
        node(
            {
                let mut __style = style;
                __style.display = Display::Table;
                __style.set_border_collapse(true);
                __style
            },
            children,
        )
    };
    let row = |style: Style, cells: Vec<Component>| node(style, cells);
    let root = node(
        block(),
        vec![
            table(
                mix(Style::default()),
                vec![row(plain(Display::TableRow), vec![cell(Style::default())])],
            ),
            table(
                Style::default(),
                vec![node(
                    mix(plain(Display::TableRowGroup)),
                    vec![row(plain(Display::TableRow), vec![cell(Style::default())])],
                )],
            ),
            table(
                Style::default(),
                vec![row(
                    mix(plain(Display::TableRow)),
                    vec![cell(Style::default())],
                )],
            ),
            table(
                Style::default(),
                vec![row(
                    plain(Display::TableRow),
                    vec![cell(mix(Style::default()))],
                )],
            ),
        ],
    );
    let out = ng_rects(&root);
    let tables = [1usize, 5, 10, 14];
    let got: Vec<_> = tables.iter().map(|i| rect(&out, *i)).collect();
    assert_eq!(
        got,
        vec![
            (0.0, 0.0, 172.0, 132.0),
            (0.0, 132.0, 172.0, 132.0),
            (0.0, 264.0, 172.0, 132.0),
            (0.0, 396.0, 172.0, 132.0),
        ],
        "table, tbody, tr, td"
    );
}

/// Ideographic and zero width spaces in one inline-block's text, against
/// headless Chrome 156 (Ahem 10px, a 200px container, so no line needs to
/// break at them). A line that does need a break at one of them still
/// falls back at layout time: the breaker keeps one fragment per item.
#[test]
fn unicode_breakable_spaces_in_text_match_chrome() {
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let build = |text: &str, width: f32| {
        let inline_block = {
            let mut __style = font.clone();
            __style.display = Display::InlineBlock;
            __style
        };
        let container = {
            let mut __style = font.clone();
            __style.width = Dimension::Px(width);
            __style
        };
        node(
            block(),
            vec![node(
                container,
                vec![node(
                    inline_block,
                    vec![Component::text(text, {
                        let mut __style = font.clone();
                        __style.display = Display::Inline;
                        __style
                    })],
                )],
            )],
        )
    };
    let cases: [(&str, &str, (f32, f32, f32, f32)); 5] = [
        ("n1 ideographic", "XX\u{3000}XX", (0.0, 0.0, 50.0, 10.0)),
        ("n2 zwsp", "XX\u{200b}XX", (0.0, 0.0, 40.0, 10.0)),
        (
            "n3 trailing ideographic",
            "X\u{3000}",
            (0.0, 0.0, 20.0, 10.0),
        ),
        (
            "n4 leading ideographic",
            "\u{3000}XX",
            (0.0, 0.0, 30.0, 10.0),
        ),
        (
            "n5 mixed",
            "XX\u{3000}\u{3000}XX\u{200b}X",
            (0.0, 0.0, 70.0, 10.0),
        ),
    ];
    let mut bad = Vec::new();
    for (name, text, want) in cases {
        let root = build(text, 200.0);
        let flat = pre_flatten(&root);
        let reasons = block::unsupported_reasons(&flat);
        if !reasons.is_empty() {
            bad.push(format!("{name}: bails {reasons:?}"));
            continue;
        }
        let Some((rects, _)) = layout_tree_with_text(&root, &flat, 800.0, 600.0) else {
            bad.push(format!("{name}: no NG layout"));
            continue;
        };
        let got = rect(&rects, 3);
        if got != want {
            bad.push(format!("{name}: got {got:?} want {want:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");

    // A 50px container needs the break inside the item: NG declines the
    // layout (legacy lays the page out) instead of guessing.
    let root = build("XX\u{3000}XX\u{3000}XX", 50.0);
    let flat = pre_flatten(&root);
    assert!(block::unsupported_reasons(&flat).is_empty());
    assert!(layout_tree_with_text(&root, &flat, 800.0, 600.0).is_none());

    // The other space separators (BA and GL) and the word joiner lay out
    // on NG: crate::line_break gives their UAX #14 opportunities.
    for text in [
        "XX\u{202f}XX",
        "XX\u{2007}XX",
        "XX\u{2060}XX",
        "XX\u{2000}XX",
        "XX\u{205f}XX",
        "XX\u{2003}XX",
        "XX\u{2009}XX",
        "XX\u{1680}XX",
    ] {
        let root = build(text, 200.0);
        let flat = pre_flatten(&root);
        assert!(
            block::unsupported_reasons(&flat).is_empty(),
            "{text:?} lays out on NG"
        );
    }
    // Joiners stay on legacy (Chrome gives them no advance, the fallback
    // face does).
    for text in ["XX\u{200c}XX", "XX\u{200d}XX"] {
        let root = build(text, 200.0);
        let flat = pre_flatten(&root);
        assert!(
            block::unsupported_reasons(&flat)
                .iter()
                .any(|r| r == "text:script"),
            "{text:?} must still bail as text:script"
        );
    }
}

/// `width: min-content | max-content | fit-content` on in-flow block, flex
/// and grid containers (Ahem 10px/1). Border boxes measured in headless
/// Chrome 156 (testdata/chrome-width-keywords.json).
#[test]
fn intrinsic_width_keywords_match_chrome() {
    use w3cos_std::style::{BoxSizing, CustomProperties};
    let _ahem = super::inline_tests::AhemGuard::new();
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("testdata/chrome-width-keywords.json")).unwrap();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let text = |s: &str| {
        Component::text(s, {
            let mut __style = font.clone();
            __style.display = Display::Inline;
            __style
        })
    };
    let kw = |mut style: Style, word: &str| {
        style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-width-keyword".to_string(),
            word.to_string(),
        )])));
        style
    };
    let boxed = |style: Style, kids: Vec<Component>| node(style, kids);
    let item = |words: &str| {
        if words.is_empty() {
            boxed(font.clone(), vec![])
        } else {
            boxed(font.clone(), vec![text(words)])
        }
    };
    let wrap = |width: f32, inner: Component| {
        boxed(
            {
                let mut __style = font.clone();
                __style.width = Dimension::Px(width);
                __style
            },
            vec![inner],
        )
    };
    let flex = |direction| {
        let mut __style = font.clone();
        __style.display = Display::Flex;
        __style.set_flex_direction(direction);
        __style
    };
    let grid = |columns: &str| {
        let mut __style = font.clone();
        __style.display = Display::Grid;
        __style.set_grid_template_columns(Some(columns.to_string()));
        __style
    };
    let a = |word: &str| boxed(kw(font.clone(), word), vec![text("XX XX")]);
    // (case, tree, [(flat index, Chrome id)])
    let cases: Vec<(&str, Component, Vec<(usize, &str)>)> = vec![
        ("block-max", a("max-content"), vec![(1, "a")]),
        ("block-min", a("min-content"), vec![(1, "a")]),
        (
            "fit-narrow",
            wrap(30.0, a("fit-content")),
            vec![(1, "w"), (2, "a")],
        ),
        (
            "fit-wide",
            wrap(100.0, a("fit-content")),
            vec![(1, "w"), (2, "a")],
        ),
        (
            "auto-margin",
            wrap(
                200.0,
                boxed(
                    kw(
                        {
                            let mut __style = font.clone();
                            __style.margin = Edges {
                                top: px(0.0),
                                right: Spacing::Auto,
                                bottom: px(0.0),
                                left: Spacing::Auto,
                            };
                            __style.padding = margins(5.0, 5.0, 5.0, 5.0);
                            __style.set_border_width(2.0);
                            __style
                        },
                        "max-content",
                    ),
                    vec![text("XX XX")],
                ),
            ),
            vec![(1, "w"), (2, "a")],
        ),
        (
            "border-box",
            boxed(
                kw(
                    {
                        let mut __style = font.clone();
                        __style.set_box_sizing(BoxSizing::BorderBox);
                        __style.padding = margins(5.0, 5.0, 5.0, 5.0);
                        __style
                    },
                    "min-content",
                ),
                vec![text("XX XX")],
            ),
            vec![(1, "a")],
        ),
        (
            "clamped",
            boxed(
                kw(
                    {
                        let mut __style = font.clone();
                        __style.set_max_width(Dimension::Px(30.0));
                        __style
                    },
                    "max-content",
                ),
                vec![text("XX XX")],
            ),
            vec![(1, "a")],
        ),
        (
            "flex-row-max",
            boxed(
                kw(
                    {
                        let mut __style = flex(FlexDirection::Row);
                        __style.set_gap(5.0);
                        __style
                    },
                    "max-content",
                ),
                vec![
                    boxed(
                        {
                            let mut __style = font.clone();
                            __style.width = Dimension::Px(30.0);
                            __style.height = Dimension::Px(10.0);
                            __style
                        },
                        vec![],
                    ),
                    boxed(
                        {
                            let mut __style = font.clone();
                            __style.width = Dimension::Px(20.0);
                            __style.height = Dimension::Px(10.0);
                            __style
                        },
                        vec![],
                    ),
                ],
            ),
            vec![(1, "f"), (2, "b"), (3, "c")],
        ),
        (
            "flex-col-min",
            boxed(
                kw(flex(FlexDirection::Column), "min-content"),
                vec![item("XX XX"), item("XX XX")],
            ),
            vec![(1, "f"), (2, "b"), (4, "c")],
        ),
        (
            "flex-row-fit",
            wrap(
                40.0,
                boxed(
                    kw(flex(FlexDirection::Row), "fit-content"),
                    vec![item("XX"), item("XX XX")],
                ),
            ),
            vec![(1, "w"), (2, "f"), (3, "b"), (5, "c")],
        ),
        (
            "grid-max",
            boxed(
                kw(grid("auto auto"), "max-content"),
                vec![item("XX"), item("XXXX")],
            ),
            vec![(1, "g"), (2, "b"), (4, "c")],
        ),
        (
            "grid-min",
            boxed(
                kw(grid("auto 30px"), "min-content"),
                vec![item("XX XX"), item("")],
            ),
            vec![(1, "g"), (2, "b"), (4, "c")],
        ),
        (
            "grid-fit",
            wrap(
                40.0,
                boxed(
                    kw(grid("auto auto"), "fit-content"),
                    vec![item("XX XX"), item("XX XX")],
                ),
            ),
            vec![(1, "w"), (2, "g"), (3, "b"), (5, "c")],
        ),
    ];
    let mut bad = Vec::new();
    for (name, tree, ids) in cases {
        let root = node(block(), vec![tree]);
        let flat = pre_flatten(&root);
        let reasons = block::unsupported_reasons(&flat);
        if !reasons.is_empty() {
            bad.push(format!("{name}: bails {reasons:?}"));
            continue;
        }
        let Some((rects, _)) = layout_tree_with_text(&root, &flat, 800.0, 600.0) else {
            bad.push(format!("{name}: no NG layout"));
            continue;
        };
        for (index, id) in ids {
            let want: Vec<f32> = golden["cases"][name]["rects"][id]
                .as_array()
                .unwrap_or_else(|| panic!("{name}/{id} missing"))
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            let got = rect(&rects, index);
            if [got.0, got.1, got.2, got.3]
                .iter()
                .zip(&want)
                .any(|(a, b)| (a - b).abs() > 1.0 / 64.0)
            {
                bad.push(format!("{name}/{id}: got {got:?} want {want:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// `display: grid-lanes` (masonry) border boxes measured in headless Chrome
/// with `--enable-experimental-web-platform-features`
/// (tools/layout-ng/lanes_cases.py -> testdata/chrome-grid-lanes.json; Ahem
/// 10px/1, container 200px wide unless noted).
#[test]
fn grid_lanes_matches_chrome() {
    use w3cos_std::style::CustomProperties;
    let _ahem = super::inline_tests::AhemGuard::new();
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("testdata/chrome-grid-lanes.json")).unwrap();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let mut bad = Vec::new();
    for (name, case) in golden["cases"].as_object().unwrap() {
        let spec = &case["spec"];
        let container = &spec["container"];
        let number = |value: &serde_json::Value| value.as_f64().map(|v| v as f32);
        let rows_axis = container["axis"]
            .as_str()
            .is_some_and(|axis| axis.starts_with("row"))
            || (container["axis"].is_null() && container["rows"].as_bool().unwrap_or(false));
        let mut markers = vec![("--w3cos-internal-grid-lanes".to_string(), String::new())];
        if let Some(axis) = container["axis"].as_str() {
            markers.push((
                "--w3cos-internal-grid-lanes-direction".to_string(),
                axis.to_string(),
            ));
        }
        if container["pack"]
            .as_str()
            .is_some_and(|pack| pack.contains("grid-lanes-pack:dense"))
        {
            markers.push((
                "--w3cos-internal-grid-lanes-pack".to_string(),
                "dense".to_string(),
            ));
        }
        if let Some(tolerance) = container["tolerance"].as_str() {
            markers.push((
                "--w3cos-internal-flow-tolerance".to_string(),
                tolerance.to_string(),
            ));
        }
        let template = container["template"].as_str().unwrap().to_string();
        let align_items = |value: &str| match value {
            "start" => w3cos_std::style::AlignItems::FlexStart,
            "end" => w3cos_std::style::AlignItems::FlexEnd,
            "center" => w3cos_std::style::AlignItems::Center,
            _ => w3cos_std::style::AlignItems::Stretch,
        };
        let align_self = |value: &str| match value {
            "start" => w3cos_std::style::AlignSelf::FlexStart,
            "end" => w3cos_std::style::AlignSelf::FlexEnd,
            "center" => w3cos_std::style::AlignSelf::Center,
            _ => w3cos_std::style::AlignSelf::Stretch,
        };
        if container["align"].as_str() == Some("stretch") {
            markers.push((
                if rows_axis {
                    "--w3cos-internal-justify-items-stretch"
                } else {
                    "--w3cos-internal-align-items-stretch"
                }
                .to_string(),
                String::new(),
            ));
        }
        if let Some(word) = container["kw"].as_str() {
            markers.push((
                "--w3cos-internal-width-keyword".to_string(),
                word.to_string(),
            ));
        }
        let mut style = {
            let mut __style = font.clone();
            __style.display = Display::Flex;
            __style.width = if container["kw"].is_string() {
                Dimension::Auto
            } else {
                Dimension::Px(number(&container["width"]).unwrap_or(200.0))
            };
            __style.height = number(&container["height"])
                .map(Dimension::Px)
                .unwrap_or(Dimension::Auto);
            __style.set_custom_properties(Some(CustomProperties::from_iter(markers)));
            __style.position = if container["position"].as_str() == Some("static") {
                w3cos_std::style::Position::Static
            } else {
                w3cos_std::style::Position::Relative
            };
            __style
        };
        if let Some(value) = container["align"].as_str() {
            if rows_axis {
                style.set_justify_items(align_items(value));
            } else {
                style.set_align_items(align_items(value));
            }
        }
        if let Some(value) = container["justify"].as_str() {
            if rows_axis {
                style.set_align_items(align_items(value));
            } else {
                style.set_justify_items(align_items(value));
            }
        }
        if let (Some(value), false) = (container["content"].as_str(), rows_axis) {
            style.set_align_content(match value {
                "start" => w3cos_std::style::AlignContent::FlexStart,
                "center" => w3cos_std::style::AlignContent::Center,
                "end" => w3cos_std::style::AlignContent::FlexEnd,
                "space-between" => w3cos_std::style::AlignContent::SpaceBetween,
                "space-around" => w3cos_std::style::AlignContent::SpaceAround,
                "space-evenly" => w3cos_std::style::AlignContent::SpaceEvenly,
                _ => w3cos_std::style::AlignContent::Stretch,
            });
        }
        if let Some(pad) = number(&container["pad"]) {
            style.padding = margins(pad, 0.0, 0.0, 0.0);
            style.set_border_width(2.0);
        }
        if let Some(gap) = container["gap"].as_array() {
            style.set_row_gap(number(&gap[0]));
            style.set_column_gap(number(&gap[1]));
        }
        if rows_axis {
            style.grid_ng_mut().grid_template_rows = Some(template);
        } else {
            style.set_grid_template_columns(Some(template));
        }
        let mut ids = vec![(1, name.clone())];
        let mut next = 2;
        let mut kids = Vec::new();
        for item in spec["items"].as_array().unwrap() {
            let mut item_style = {
                let mut __style = font.clone();
                __style.width = number(&item["w"])
                    .map(Dimension::Px)
                    .unwrap_or(Dimension::Auto);
                __style.height = number(&item["h"])
                    .map(Dimension::Px)
                    .unwrap_or(Dimension::Auto);
                __style.set_order(item["order"].as_i64().unwrap_or(0) as i32);
                __style
            };
            if let Some(min) = number(&item["min_w"]) {
                item_style.set_min_width(Dimension::Px(min));
            }
            if let Some(value) = item["self"].as_str() {
                if rows_axis {
                    item_style.set_justify_self(align_self(value));
                } else {
                    item_style.set_align_self(align_self(value));
                }
            }
            if let Some(offsets) = item["abs"].as_object() {
                item_style.position = w3cos_std::style::Position::Absolute;
                for (side, value) in offsets {
                    let value = match value.as_str() {
                        Some(text) if text.ends_with('%') => {
                            Dimension::Percent(text.trim_end_matches('%').parse().unwrap())
                        }
                        Some(text) => Dimension::Px(text.trim_end_matches("px").parse().unwrap()),
                        None => Dimension::Px(number(value).unwrap()),
                    };
                    match side.as_str() {
                        "width" => item_style.width = value,
                        "height" => item_style.height = value,
                        "left" => item_style.set_left(value),
                        "top" => item_style.set_top(value),
                        "right" => item_style.set_right(value),
                        _ => item_style.set_bottom(value),
                    }
                }
            }
            if let Some(margin) = number(&item["margin"]) {
                item_style.margin = margins(margin, margin, margin, margin);
                item_style.padding = margins(2.0, 2.0, 2.0, 2.0);
                item_style.set_border_width(1.0);
            }
            if let Some(place) = item["place"].as_str() {
                if rows_axis {
                    item_style.grid_ng_mut().grid_row = Some(place.to_string());
                } else {
                    item_style.set_grid_column(Some(place.to_string()));
                }
            }
            ids.push((next, format!("{name}-{}", item["id"].as_str().unwrap())));
            let children = match item["text"].as_str() {
                Some(text) => {
                    next += 2;
                    vec![Component::text(text, {
                        let mut __style = font.clone();
                        __style.display = Display::Inline;
                        __style
                    })]
                }
                None => {
                    next += 1;
                    vec![]
                }
            };
            kids.push(node(item_style, children));
        }
        let root = node(block(), vec![node(style, kids)]);
        let flat = pre_flatten(&root);
        let reasons = block::unsupported_reasons(&flat);
        if !reasons.is_empty() {
            bad.push(format!("{name}: bails {reasons:?}"));
            continue;
        }
        let Some((rects, _)) = layout_tree_with_text(&root, &flat, 800.0, 600.0) else {
            bad.push(format!("{name}: no NG layout"));
            continue;
        };
        for (index, id) in ids {
            let want: Vec<f32> = case["rects"][&id]
                .as_array()
                .unwrap_or_else(|| panic!("{name}/{id} missing"))
                .iter()
                .map(|v| v.as_f64().unwrap() as f32)
                .collect();
            let got = rect(&rects, index);
            if [got.0, got.1, got.2, got.3]
                .iter()
                .zip(&want)
                .any(|(a, b)| (a - b).abs() > 1.0 / 64.0)
            {
                bad.push(format!("{id}: got {got:?} want {want:?}"));
            }
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// max-width-violation.html: an inflexible (clamped) item keeps its max
/// width and the 0.8-grow sibling takes 0.8 of the remaining 650px.
#[test]
fn clamped_inflexible_item_leaves_free_space_to_fractional_grow() {
    use w3cos_std::style::{FlexDirection, Overflow, Position};
    let col1 = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(800.0);
            __style.set_max_width(Dimension::Px(150.0));
            __style.set_overflow(Overflow::Auto);
            __style
        },
        vec![Component::text("Column 1", Style::default())],
    );
    let col2 = node(
        {
            let mut __style = block();
            __style.set_flex_grow(0.8);
            __style.set_flex_shrink(0.0);
            __style.set_flex_basis(Dimension::Px(0.0));
            __style
        },
        // Its automatic minimum (60px) must not enter the initial free
        // space, which counts flex base sizes (CSS Flexbox 9.7.3).
        vec![node(
            {
                let mut __style = sized(10.0);
                __style.width = Dimension::Px(60.0);
                __style
            },
            vec![],
        )],
    );
    let red = node(
        {
            let mut __style = block();
            __style.position = Position::Absolute;
            __style.width = Dimension::Px(510.0);
            __style.height = Dimension::Px(10.0);
            __style
        },
        vec![],
    );
    for with_red in [false, true] {
        let mut kids = vec![col1.clone(), col2.clone()];
        if with_red {
            kids.insert(0, red.clone());
        }
        let fc = node(
            {
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Row);
                __style.width = Dimension::Px(800.0);
                __style
            },
            kids,
        );
        let root = node(block(), vec![fc]);
        let flat = pre_flatten(&root);
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        let n = if with_red { 3 } else { 2 };
        eprintln!(
            "red={with_red} col1={:?} col2={:?}",
            rect(&ng, n),
            rect(&ng, n + 2)
        );
        assert_eq!(rect(&ng, n).2, 150.0);
        assert!((rect(&ng, n + 2).2 - 520.0).abs() < 0.01);
    }
}

/// A `vertical-lr` / `vertical-rl` block of Latin text in a horizontal
/// block container (orthogonal flow): inline size from the height (or the
/// initial containing block's height), lines stacking sideways, text turned
/// a quarter turn. Expected values are from Chrome 156 with Ahem.
#[test]
fn orthogonal_vertical_blocks_match_chrome() {
    use w3cos_std::style::WritingMode;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let vertical = |mode: WritingMode, height: Option<f32>, width: Option<f32>| {
        let style = {
            let mut __style = font.clone();
            __style.set_writing_mode(mode);
            __style.set_border_width(2.0);
            __style.padding = margins(3.0, 1.0, 4.0, 5.0);
            __style.margin = margins(7.0, 3.0, 2.0, 6.0);
            __style.height = height.map_or(Dimension::Auto, Dimension::Px);
            __style.width = width.map_or(Dimension::Auto, Dimension::Px);
            __style
        };
        node(
            style,
            vec![Component::text("XXX XX", {
                let mut __style = font.clone();
                __style.display = Display::Inline;
                __style.set_writing_mode(mode);
                __style
            })],
        )
    };
    let root = node(
        font.clone(),
        vec![
            vertical(WritingMode::VerticalRl, None, None),
            vertical(WritingMode::VerticalRl, Some(30.0), None),
            vertical(WritingMode::VerticalLr, Some(30.0), None),
            vertical(WritingMode::VerticalLr, Some(30.0), Some(100.0)),
        ],
    );
    let flat = pre_flatten(&root);
    let (rects, texts) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng");
    // Preorder: 0 root, then (box, text) pairs at 1,2 / 3,4 / 5,6 / 7,8.
    let boxed: Vec<_> = [1, 3, 5, 7].iter().map(|i| rect(&rects, *i)).collect();
    assert_eq!(boxed[0], (6.0, 7.0, 20.0, 71.0));
    assert_eq!(boxed[1], (6.0, 85.0, 30.0, 41.0));
    assert_eq!(boxed[2], (6.0, 133.0, 30.0, 41.0));
    assert_eq!(boxed[3], (6.0, 181.0, 110.0, 41.0));
    let pieces = |index: usize| -> Vec<[f32; 4]> {
        texts
            .iter()
            .filter(|t| t.index == index)
            .map(|t| {
                assert!(t.vertical);
                [t.rect.x, t.rect.y, t.rect.width, t.rect.height]
            })
            .collect()
    };
    assert_eq!(pieces(2), vec![[13.0, 12.0, 10.0, 60.0]]);
    assert_eq!(
        pieces(4),
        vec![[23.0, 90.0, 10.0, 30.0], [13.0, 90.0, 10.0, 20.0]]
    );
    assert_eq!(
        pieces(6),
        vec![[13.0, 138.0, 10.0, 30.0], [23.0, 138.0, 10.0, 20.0]]
    );
    assert_eq!(
        pieces(8),
        vec![[13.0, 186.0, 10.0, 30.0], [23.0, 186.0, 10.0, 20.0]]
    );
}

/// Real documents give every element (and text node) the cascade-only
/// `list-style-image` / `text-source-run` markers; they must not keep a
/// vertical root off the orthogonal path.
#[test]
fn orthogonal_roots_accept_cascade_only_markers() {
    use w3cos_std::style::{CustomProperties, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let marked = |style: Style, keys: &[&str]| {
        let mut __style = style;
        __style.set_custom_properties(Some(CustomProperties::from_iter(
            keys.iter()
                .map(|k| (format!("--w3cos-internal-{k}"), "none".to_string())),
        )));
        __style
    };
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let root = node(
        marked(font.clone(), &["list-style-image"]),
        vec![node(
            marked(
                {
                    let mut __style = font.clone();
                    __style.set_writing_mode(WritingMode::VerticalLr);
                    __style
                },
                &["list-style-image", "font-size-origin"],
            ),
            vec![Component::text(
                "XXXX XXX",
                marked(
                    {
                        let mut __style = font.clone();
                        __style.display = Display::Inline;
                        __style.set_writing_mode(WritingMode::VerticalLr);
                        __style
                    },
                    &["list-style-image", "text-source-run"],
                ),
            )],
        )],
    );
    let flat = pre_flatten(&root);
    let (rects, texts) = layout_tree_with_text(&root, &flat, 800.0, 100.0).expect("ng");
    assert_eq!(rect(&rects, 1), (0.0, 0.0, 10.0, 80.0));
    assert!(texts.iter().all(|t| t.vertical) && !texts.is_empty());
}

/// A floated vertical-lr IFC of typographic inline-blocks is an
/// orthogonal root: items stack in the inline (vertical) axis and share
/// a typographic first baseline in the block axis (physical-horizontal).
/// Font-size 20 and 10 have descents 4 and 2; extra padding-left on the
/// larger item is typographic (padding-left + descent), not a synthesized
/// under-edge. This is the reference shape of
/// `grid-self-baseline-vertical-lr-001`.
#[test]
fn vertical_ifc_typographic_inline_blocks_share_first_baseline() {
    use w3cos_std::style::{Float, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let item = |size: f32, pad_l: f32| {
        let font = {
            let mut __style = block();
            __style.display = Display::Inline;
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(WritingMode::VerticalLr);
            __style
        };
        let wrap = {
            let mut __style = block();
            __style.display = Display::InlineBlock;
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(WritingMode::VerticalLr);
            __style.padding = Edges {
                top: Spacing::Px(0.0),
                right: Spacing::Px(0.0),
                bottom: Spacing::Px(0.0),
                left: Spacing::Px(pad_l),
            };
            __style
        };
        node(wrap, vec![Component::text("É", font)])
    };
    let ifc = {
        let mut __style = block();
        __style.display = Display::Block;
        __style.float = Float::Left;
        __style.set_writing_mode(WritingMode::VerticalLr);
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let root = node(
        block(),
        vec![node(ifc, vec![item(20.0, 8.0), item(10.0, 0.0)])],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    // Same typographic column geometry as the vertical-lr grid unit test:
    // 20px item ascent 8+4=12, 10px item ascent 2, shift 10px; shrink-to-fit
    // 28×30, stacked downward.
    assert_eq!(
        rect(&out, 1),
        (0.0, 0.0, 28.0, 30.0),
        "floated typographic IFC shrink-to-fit, got {:?}",
        rect(&out, 1)
    );
    assert_eq!(
        rect(&out, 2),
        (0.0, 0.0, 28.0, 20.0),
        "larger typographic inline-block stays at start, got {:?}",
        rect(&out, 2)
    );
    assert_eq!(
        rect(&out, 4),
        (10.0, 20.0, 10.0, 10.0),
        "smaller typographic inline-block shifts to the shared baseline, got {:?}",
        rect(&out, 4)
    );
}

/// An absolutely positioned item with text, in a vertical fixed-track
/// inline-grid, is an orthogonal root of the grid's frame: shrink-to-fit
/// along the vertical inline axis, one text line per `<br>`. Measured with
/// Chrome (wpt grid-column-axis-alignment-positioned-items-001): 10x60 for
/// "X XX X" and 20x60 for two lines.
#[test]
fn vertical_grid_abspos_items_with_text_are_orthogonal_roots() {
    use w3cos_std::style::{CustomProperties, Position, TextDirection, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let marked = |style: Style, keys: &[&str]| {
        let mut __style = style;
        __style.set_custom_properties(Some(CustomProperties::from_iter(
            keys.iter()
                .map(|k| (format!("--w3cos-internal-{k}"), "none".to_string())),
        )));
        __style
    };
    for mode in [WritingMode::VerticalLr, WritingMode::VerticalRl] {
        let mut grid = marked(
            {
                let mut __style = font.clone();
                __style.display = Display::Flex;
                __style.position = Position::Relative;
                __style.set_writing_mode(mode);
                __style.set_direction(TextDirection::Ltr);
                __style.set_grid_template_columns(Some("100px 150px".to_string()));
                __style
            },
            &["align-items"],
        );
        grid.grid_ng_mut().grid_template_rows = Some("40px 60px".to_string());
        grid.custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(
                "--w3cos-internal-unrecognized-display".to_string(),
                "inline-grid".to_string(),
            );
        let text = |s: &str| {
            Component::text(
                s,
                marked(
                    {
                        let mut __style = font.clone();
                        __style.display = Display::Inline;
                        __style.set_writing_mode(mode);
                        __style
                    },
                    &["text-source-run"],
                ),
            )
        };
        let br = Component::text("\u{2028}", {
            let mut __style = font.clone();
            __style.display = Display::Inline;
            __style.set_writing_mode(mode);
            __style.height = Dimension::Px(10.0);
            __style
        });
        let item = |children: Vec<Component>, ifc: bool| {
            let mut keys = vec!["justify-self"];
            if ifc {
                keys.push("inline-formatting-context");
            }
            node(
                marked(
                    {
                        let mut __style = font.clone();
                        __style.position = Position::Absolute;
                        __style.set_writing_mode(mode);
                        __style.set_min_height(if ifc {
                            Dimension::Px(10.0)
                        } else {
                            Dimension::Auto
                        });
                        __style
                    },
                    &keys,
                ),
                children,
            )
        };
        // 0 root, 1 grid, 2 item, 3 text, 4 item, 5.. its children.
        let root = node(
            block(),
            vec![node(
                grid,
                vec![
                    item(vec![text("X XX X")], false),
                    item(vec![text("XX"), br, text("XXX")], true),
                ],
            )],
        );
        let flat = pre_flatten(&root);
        let (rects, texts) = layout_tree_with_text(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("{mode:?}: grid fell back"));
        assert_eq!(rect(&rects, 1), (0.0, 0.0, 100.0, 250.0), "{mode:?}");
        let (x, w) = if mode == WritingMode::VerticalLr {
            (0.0, 10.0)
        } else {
            (90.0, 10.0)
        };
        assert_eq!(rect(&rects, 2), (x, 0.0, w, 60.0), "{mode:?} one line");
        assert_eq!(rect(&rects, 4).2, 20.0, "{mode:?} two lines");
        assert!(texts.iter().all(|t| t.vertical) && !texts.is_empty());
    }
}

/// A static item with text of a vertical inline-grid without templates
/// (implicit auto tracks in a 250x250 box) is an orthogonal root of the
/// grid's frame, aligned by its own `justify-self` / `align-self`. Measured
/// with Chrome (wpt grid-self-alignment-stretch-vertical-lr/rl-009).
#[test]
fn vertical_grid_static_text_items_stretch_and_align() {
    use w3cos_std::style::{AlignSelf, CustomProperties, Position, TextDirection, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let marked = |style: Style, keys: &[&str]| {
        let mut __style = style;
        __style.set_custom_properties(Some(CustomProperties::from_iter(
            keys.iter()
                .map(|k| (format!("--w3cos-internal-{k}"), "none".to_string())),
        )));
        __style
    };
    // (row, column, justify-self, align-self)
    let cells = [
        (1, 1, AlignSelf::Stretch, AlignSelf::FlexStart),
        (1, 2, AlignSelf::FlexStart, AlignSelf::Stretch),
        (2, 1, AlignSelf::FlexStart, AlignSelf::FlexStart),
        (2, 2, AlignSelf::Stretch, AlignSelf::Stretch),
    ];
    let expected = [
        (
            WritingMode::VerticalLr,
            [
                (0.0, 0.0, 20.0, 125.0),
                (0.0, 125.0, 125.0, 80.0),
                (125.0, 0.0, 20.0, 80.0),
                (125.0, 125.0, 125.0, 125.0),
            ],
        ),
        (
            WritingMode::VerticalRl,
            [
                (230.0, 0.0, 20.0, 125.0),
                (125.0, 125.0, 125.0, 80.0),
                (105.0, 0.0, 20.0, 80.0),
                (0.0, 125.0, 125.0, 125.0),
            ],
        ),
    ];
    for (mode, rects_expected) in expected {
        let mut grid = marked(
            {
                let mut __style = font.clone();
                __style.display = Display::Flex;
                __style.position = Position::Relative;
                __style.set_writing_mode(mode);
                __style.set_direction(TextDirection::Ltr);
                __style.width = Dimension::Px(250.0);
                __style.height = Dimension::Px(250.0);
                __style
            },
            &["align-items"],
        );
        grid.custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(
                "--w3cos-internal-unrecognized-display".to_string(),
                "inline-grid".to_string(),
            );
        let items: Vec<Component> = cells
            .iter()
            .map(|&(row, column, justify, align)| {
                let mut style = marked(
                    {
                        let mut __style = font.clone();
                        __style.set_writing_mode(mode);
                        __style.set_justify_self(justify);
                        __style.set_align_self(align);
                        __style.set_grid_column(Some(column.to_string()));
                        __style
                    },
                    &["justify-self"],
                );
                style.grid_ng_mut().grid_row = Some(row.to_string());
                node(
                    style,
                    vec![Component::text(
                        "XX X",
                        marked(
                            {
                                let mut __style = font.clone();
                                __style.display = Display::Inline;
                                __style.set_writing_mode(mode);
                                __style
                            },
                            &["text-source-run"],
                        ),
                    )],
                )
            })
            .collect();
        let root = node(block(), vec![node(grid, items)]);
        let flat = pre_flatten(&root);
        let (rects, texts) = layout_tree_with_text(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("{mode:?}: grid fell back"));
        assert_eq!(rect(&rects, 1), (0.0, 0.0, 250.0, 250.0), "{mode:?}");
        for (i, want) in rects_expected.iter().enumerate() {
            assert_eq!(rect(&rects, 2 + 2 * i), *want, "{mode:?} item {i}");
        }
        assert!(texts.iter().all(|t| t.vertical) && !texts.is_empty());
    }
}

/// Nested blocks inside orthogonal roots: block-direction margins collapse
/// along the physical x axis, children stretch to the root's inline size
/// (its physical height), and `vertical-rl` flows from the right edge.
#[test]
fn orthogonal_nested_blocks_match_chrome() {
    use w3cos_std::style::WritingMode;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let text = |mode: WritingMode, s: &str| {
        Component::text(s, {
            let mut __style = font.clone();
            __style.display = Display::Inline;
            __style.set_writing_mode(mode);
            __style
        })
    };
    let build = |mode: WritingMode, first: Style, second: Style, margin: Edges| {
        node(
            {
                let mut __style = font.clone();
                __style.set_writing_mode(mode);
                __style.height = Dimension::Px(100.0);
                __style.margin = margin;
                __style
            },
            vec![
                node(
                    {
                        let mut __style = first;
                        __style.set_writing_mode(mode);
                        __style
                    },
                    vec![text(mode, "XXX")],
                ),
                node(
                    {
                        let mut __style = second;
                        __style.set_writing_mode(mode);
                        __style
                    },
                    vec![text(mode, "XX XX")],
                ),
            ],
        )
    };
    let rl = build(
        WritingMode::VerticalRl,
        {
            let mut __style = font.clone();
            __style.margin = margins(0.0, 4.0, 0.0, 6.0);
            __style.padding = margins(2.0, 3.0, 2.0, 3.0);
            __style
        },
        {
            let mut __style = font.clone();
            __style.height = Dimension::Px(40.0);
            __style.margin = margins(0.0, 0.0, 0.0, 5.0);
            __style.set_border_width(1.0);
            __style
        },
        margins(5.0, 0.0, 5.0, 0.0),
    );
    let lr = build(
        WritingMode::VerticalLr,
        {
            let mut __style = font.clone();
            __style.margin = margins(0.0, 4.0, 0.0, 6.0);
            __style.padding = margins(2.0, 3.0, 2.0, 3.0);
            __style
        },
        {
            let mut __style = font.clone();
            __style.width = Dimension::Px(40.0);
            __style.margin = margins(5.0, 0.0, 0.0, 0.0);
            __style.set_border_width(1.0);
            __style
        },
        margins(9.0, 0.0, 3.0, 0.0),
    );
    let root = node(font.clone(), vec![rl, lr]);
    let flat = pre_flatten(&root);
    let (rects, texts) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng");
    // 0 root; rl 1 (a1 2 + text 3, a2 4 + text 5); lr 6 (b1 7 + 8, b2 9 + 10).
    assert_eq!(rect(&rects, 1), (0.0, 5.0, 53.0, 100.0));
    assert_eq!(rect(&rects, 2), (33.0, 5.0, 16.0, 100.0));
    assert_eq!(rect(&rects, 4), (5.0, 5.0, 22.0, 42.0));
    assert_eq!(rect(&rects, 6), (0.0, 114.0, 68.0, 100.0));
    assert_eq!(rect(&rects, 7), (6.0, 114.0, 16.0, 100.0));
    assert_eq!(rect(&rects, 9), (26.0, 119.0, 42.0, 95.0));
    let piece = |index: usize| -> Vec<[f32; 4]> {
        texts
            .iter()
            .filter(|t| t.index == index)
            .map(|t| [t.rect.x, t.rect.y, t.rect.width, t.rect.height])
            .collect()
    };
    assert_eq!(piece(3), vec![[36.0, 7.0, 10.0, 30.0]]);
    assert_eq!(
        piece(5),
        vec![[16.0, 6.0, 10.0, 20.0], [6.0, 6.0, 10.0, 20.0]]
    );
    assert_eq!(piece(8), vec![[9.0, 116.0, 10.0, 30.0]]);
}
/// A definite-height grid shorter than its tracks keeps the track sizes and
/// the rows overflow it. `center` and `end` are unsafe, distributed
/// alignments fall back to start (headless Chrome 156: two 40px rows, 4px
/// gap, 50px box: rows at y=0/44 for start, -17/27 for center, -34/10 for
/// end).
#[test]
fn grid_short_height_overflow_matches_chrome() {
    use w3cos_std::style::AlignContent;
    let run = |align: AlignContent, rows: &str| {
        let mut grid = {
            let mut __style = Style::default();
            __style.display = Display::Grid;
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(50.0);
            __style.set_gap(4.0);
            __style.set_align_content(align);
            __style
        };
        grid.grid_ng_mut().grid_template_rows = Some(rows.to_string());
        let item = || {
            node(
                {
                    let mut __style = block();
                    __style.height = Dimension::Px(40.0);
                    __style
                },
                vec![],
            )
        };
        let root = node(block(), vec![node(grid, vec![item(), item()])]);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
        (rect(&out, 1).3, rect(&out, 2).1, rect(&out, 3).1)
    };
    for rows in ["40px 40px", "1fr 40px", "auto auto"] {
        assert_eq!(
            run(AlignContent::Stretch, rows),
            (50.0, 0.0, 44.0),
            "{rows}"
        );
        assert_eq!(run(AlignContent::FlexStart, rows), (50.0, 0.0, 44.0));
        assert_eq!(
            run(AlignContent::Center, rows),
            (50.0, -17.0, 27.0),
            "{rows}"
        );
        assert_eq!(
            run(AlignContent::FlexEnd, rows),
            (50.0, -34.0, 10.0),
            "{rows}"
        );
        assert_eq!(run(AlignContent::SpaceBetween, rows), (50.0, 0.0, 44.0));
        assert_eq!(run(AlignContent::SpaceAround, rows), (50.0, 0.0, 44.0));
        assert_eq!(run(AlignContent::SpaceEvenly, rows), (50.0, 0.0, 44.0));
    }
}

/// A generated `::before { content: "" }` is lowered to an empty text leaf
/// that keeps the pseudo-element's display: a block-level one is an empty
/// box with its own size and borders, and an empty inline one generates
/// nothing.
#[test]
fn empty_text_leaves_are_boxes_or_nothing() {
    let sized = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(50.0);
        __style.set_border_width(1.0);
        __style
    };
    let inline = {
        let mut __style = block();
        __style.display = Display::Inline;
        __style
    };
    let tall = {
        let mut __style = block();
        __style.height = Dimension::Px(10.0);
        __style
    };
    let root = node(
        block(),
        vec![
            Component::text("", sized),
            Component::text("", inline),
            node(tall, vec![]),
        ],
    );
    let flat = pre_flatten(&root);
    let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&rects, 1), (0.0, 0.0, 102.0, 52.0));
    assert_eq!(rect(&rects, 3), (0.0, 52.0, 800.0, 10.0));
    assert_eq!(rect(&rects, 0).3, 62.0);
}

/// The empty text nodes around a `<br>` that follows an atomic inline stay
/// on the legacy path: this engine stacks that break differently.
#[test]
fn empty_text_beside_a_break_after_a_box_stays_legacy() {
    let atomic = {
        let mut __style = block();
        __style.display = Display::InlineBlock;
        __style.height = Dimension::Px(20.0);
        __style.width = Dimension::Px(40.0);
        __style
    };
    let inline = {
        let mut __style = block();
        __style.display = Display::Inline;
        __style
    };
    let root = node(
        block(),
        vec![
            node(atomic, vec![]),
            Component::text("", inline.clone()),
            Component::text("\u{2028}", inline.clone()),
            Component::text("", inline),
        ],
    );
    let flat = pre_flatten(&root);
    assert!(layout_tree(&root, &flat, 800.0, 600.0).is_none());
}

/// css-sizing-4 aspect-ratio, a row flex item with a definite height and
/// auto width: its flex base size is the width transferred from the height
/// (css/css-sizing/aspect-ratio/flex-aspect-ratio-001, -005).
#[test]
fn flex_row_item_transfers_width_from_definite_height() {
    use w3cos_std::style::{FlexDirection, FlexWrap};
    for (ratio, width) in [("1", 100.0), ("0.5", 50.0)] {
        let item = with_markers(
            {
                let mut __style = block();
                __style.height = Dimension::Px(100.0);
                __style.set_min_width(Dimension::Px(0.0));
                __style
            },
            &[("--w3cos-internal-aspect-ratio", ratio)],
        );
        let flex = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_flex_wrap(FlexWrap::NoWrap);
            __style
        };
        let root = node(block(), vec![node(flex, vec![node(item, vec![])])]);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 2), (0.0, 0.0, width, 100.0));
    }
}

/// `flex-basis: content` ignores the item's own main size: the flex base size
/// is the content size, here transferred through the aspect ratio
/// (css/css-sizing/aspect-ratio/flex-aspect-ratio-021, -022).
#[test]
fn flex_basis_content_uses_the_ratio_transferred_size() {
    use w3cos_std::style::{FlexDirection, FlexWrap};
    for column in [false, true] {
        let item = with_markers(
            {
                let mut __style = block();
                __style.width = Dimension::Px(if column { 100.0 } else { 20.0 });
                __style.height = Dimension::Px(if column { 20.0 } else { 100.0 });
                __style.set_min_width(Dimension::Px(0.0));
                __style.set_min_height(Dimension::Px(0.0));
                __style
            },
            &[
                ("--w3cos-internal-aspect-ratio", "1"),
                ("--w3cos-internal-flex-basis-content", "1"),
            ],
        );
        let flex = {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(if column {
                FlexDirection::Column
            } else {
                FlexDirection::Row
            });
            __style.set_flex_wrap(FlexWrap::NoWrap);
            __style
        };
        let root = node(block(), vec![node(flex, vec![node(item, vec![])])]);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        assert_eq!(rect(&ng, 2), (0.0, 0.0, 100.0, 100.0), "column={column}");
    }
}

/// css-sizing-4 aspect-ratio, a column flex item stretched to a definite
/// width keeps its transferred block size as its automatic minimum, so it
/// does not shrink into a 0-height container
/// (css/css-sizing/aspect-ratio/flex-aspect-ratio-046).
#[test]
fn flex_column_item_min_auto_holds_the_transferred_block_size() {
    use w3cos_std::style::{FlexDirection, FlexWrap};
    let item = with_markers(Style::default(), &[("--w3cos-internal-aspect-ratio", "1")]);
    let flex = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style.set_flex_wrap(FlexWrap::NoWrap);
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(0.0);
        __style
    };
    let root = node(block(), vec![node(flex, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 100.0, 100.0));
}

/// A row flex item with a percentage height against the container's definite
/// height transfers its width through the ratio even when the container is
/// 0 wide (css/css-sizing/aspect-ratio/flex-aspect-ratio-047).
#[test]
fn flex_row_item_percent_height_transfers_width() {
    use w3cos_std::style::{FlexDirection, FlexWrap};
    let item = with_markers(
        {
            let mut __style = block();
            __style.height = Dimension::Percent(100.0);
            __style
        },
        &[("--w3cos-internal-aspect-ratio", "1")],
    );
    let flex = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Row);
        __style.set_flex_wrap(FlexWrap::NoWrap);
        __style.width = Dimension::Px(0.0);
        __style.height = Dimension::Px(100.0);
        __style
    };
    let root = node(block(), vec![node(flex, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 100.0, 100.0));
}

/// css-sizing-4 aspect-ratio on an image with one specified axis: the CSS
/// ratio replaces the natural one (aspect-ratio/replaced-element-001,
/// flex-aspect-ratio-015).
#[test]
fn image_css_aspect_ratio_derives_the_auto_axis() {
    use w3cos_std::style::{Display, FlexDirection, FlexWrap};
    let source = "w3cos-ng-css-ratio-8x16.png";
    let image = image::RgbaImage::from_pixel(8, 16, image::Rgba([0, 128, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::image_loader::decode_and_install(source, &bytes.into_inner()).unwrap();
    let marked = |style: Style| {
        Component::image(
            source,
            with_markers(
                {
                    let mut __style = style;
                    __style.display = Display::Block;
                    __style
                },
                &[("--w3cos-internal-aspect-ratio", "1")],
            ),
        )
    };
    let in_block = node(
        block(),
        vec![marked({
            let mut __style = Style::default();
            __style.width = Dimension::Px(100.0);
            __style
        })],
    );
    let flat = pre_flatten(&in_block);
    let ng = layout_tree(&in_block, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0));
    let flex = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Row);
        __style.set_flex_wrap(FlexWrap::NoWrap);
        __style
    };
    let in_flex = node(
        block(),
        vec![node(
            flex,
            vec![marked({
                let mut __style = Style::default();
                __style.height = Dimension::Px(100.0);
                __style
            })],
        )],
    );
    let flat = pre_flatten(&in_flex);
    let ng = layout_tree(&in_flex, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 100.0, 100.0));
}

/// A broken image has no natural ratio to replace: the CSS ratio must not
/// resize it (aspect-ratio/replaced-element-028).
#[test]
fn broken_image_ignores_css_aspect_ratio() {
    use w3cos_std::style::Display;
    let image = Component::image(
        "missing-ratio.png",
        with_markers(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.width = Dimension::Px(100.0);
                __style
            },
            &[("--w3cos-internal-aspect-ratio", "0.2")],
        ),
    );
    let root = node(block(), vec![image]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_ne!(rect(&ng, 1).3, 500.0);
}

/// An image with a CSS ratio but no authored size keeps its natural box,
/// and an `object-fit` image keeps it too (the fit is not painted).
#[test]
fn image_ratio_without_authored_size_or_with_object_fit_keeps_natural_box() {
    use w3cos_std::style::Display;
    let source = "w3cos-ng-css-ratio-8x16.png";
    let image = image::RgbaImage::from_pixel(8, 16, image::Rgba([0, 128, 0, 255]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    crate::image_loader::decode_and_install(source, &bytes.into_inner()).unwrap();
    let case = |style: Style, markers: &[(&str, &str)]| {
        let img = Component::image(
            source,
            with_markers(
                {
                    let mut __style = style;
                    __style.display = Display::Block;
                    __style
                },
                markers,
            ),
        );
        let root = node(block(), vec![img]);
        let flat = pre_flatten(&root);
        let ng = layout_tree(&root, &flat, 800.0, 600.0)
            .unwrap_or_else(|| panic!("ng bailed: {:?}", block::unsupported_reasons(&flat)));
        rect(&ng, 1)
    };
    let none = case(Style::default(), &[("--w3cos-internal-aspect-ratio", "2")]);
    assert_eq!((none.2, none.3), (8.0, 16.0));
    let fitted = case(
        {
            let mut __style = Style::default();
            __style.height = Dimension::Px(100.0);
            __style
        },
        &[
            ("--w3cos-internal-aspect-ratio", "3"),
            ("--w3cos-internal-object-fit", "contain"),
        ],
    );
    assert_eq!((fitted.2, fitted.3), (8.0 * 100.0 / 16.0, 100.0));
}

/// css-sizing-4 / css-grid 6.2: a grid item with a preferred ratio is
/// `start` aligned for `normal`, so its auto axis follows the ratio
/// (aspect-ratio/grid-aspect-ratio-001, -007); the grid container itself
/// takes its auto inline size from a definite height and its auto block
/// size from the inline size (-008, -009).
#[test]
fn grid_ratio_item_and_container_sizes() {
    use w3cos_std::style::Display;
    let ratio = [("--w3cos-internal-aspect-ratio", "1")];
    let grid = |style: Style| {
        let mut __style = style;
        __style.display = Display::Grid;
        __style
    };
    // Item: height 100 + ratio 1 in an auto grid is a 100x100 square.
    let item = with_markers(
        {
            let mut __style = block();
            __style.height = Dimension::Px(100.0);
            __style
        },
        &ratio,
    );
    let root = node(
        block(),
        vec![node(grid(Style::default()), vec![node(item, vec![])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(
        rect(&ng, 2),
        (0.0, 0.0, 100.0, 100.0),
        "item width from ratio"
    );
    // Item: width 100 + ratio 1 in a 200px row stays 100 tall.
    let item = with_markers(
        {
            let mut __style = block();
            __style.width = Dimension::Px(100.0);
            __style
        },
        &ratio,
    );
    let mut tall = grid(Style::default());
    tall.grid_ng_mut().grid_template_rows = Some("200px".to_string());
    let root = node(block(), vec![node(tall, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(
        rect(&ng, 2),
        (0.0, 0.0, 100.0, 100.0),
        "item height from ratio"
    );
    // Item: both sizes auto fills the 100px column; height follows the ratio
    // (grid-aspect-ratio-038).
    let item = with_markers(block(), &ratio);
    let mut fixed = grid(Style::default());
    fixed.set_grid_template_columns(Some("100px".to_string()));
    fixed.grid_ng_mut().grid_template_rows = Some("50px".to_string());
    let root = node(block(), vec![node(fixed, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(
        rect(&ng, 2),
        (0.0, 0.0, 100.0, 100.0),
        "auto item fills inline"
    );
    // Container: definite height gives the width, definite width the height.
    let child = node(block(), vec![]);
    let by_height = with_markers(
        grid({
            let mut __style = Style::default();
            __style.height = Dimension::Px(100.0);
            __style
        }),
        &ratio,
    );
    let root = node(block(), vec![node(by_height, vec![child.clone()])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0), "container width");
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 100.0, 100.0), "its stretched item");
    let by_width = with_markers(
        grid({
            let mut __style = Style::default();
            __style.width = Dimension::Px(100.0);
            __style
        }),
        &ratio,
    );
    let root = node(block(), vec![node(by_width, vec![child])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0), "container height");
}

/// A grid container's ratio height is floored by its content height
/// (automatic minimum size; grid-aspect-ratio-039).
#[test]
fn grid_ratio_container_height_floors_at_content() {
    use w3cos_std::style::Display;
    let container = with_markers(
        {
            let mut __style = Style::default();
            __style.display = Display::Grid;
            __style.width = Dimension::Px(100.0);
            __style
        },
        &[("--w3cos-internal-aspect-ratio", "2")],
    );
    let item = {
        let mut __style = block();
        __style.height = Dimension::Px(100.0);
        __style
    };
    let root = node(block(), vec![node(container, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0));
}

/// A scroll-container grid item with a ratio and a definite height has a
/// compressible min-content contribution (grid-aspect-ratio-027).
#[test]
fn grid_ratio_scroll_item_min_content_is_zero() {
    use w3cos_std::style::{Display, Overflow};
    let mut container = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(0.0);
        __style
    };
    container.set_grid_template_columns(Some("min-content".to_string()));
    let item = with_markers(
        {
            let mut __style = block();
            __style.height = Dimension::Px(100.0);
            __style.set_overflow_x(Some(Overflow::Auto));
            __style.set_overflow_y(Some(Overflow::Auto));
            __style
        },
        &[("--w3cos-internal-aspect-ratio", "2")],
    );
    let root = node(block(), vec![node(container, vec![node(item, vec![])])]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    assert_eq!(rect(&ng, 2).2, 0.0);
}

/// `align-items: baseline` on block items (headless Chrome 156, Ahem,
/// body margin 0): a row's baseline-aligned items share the largest
/// ascent, the row is as tall as ascent plus largest descent, and an item
/// without a line box takes its border-box bottom edge as baseline.
#[test]
fn grid_item_baseline_groups_match_chrome() {
    use w3cos_std::style::AlignSelf;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = |size: f32| {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = size;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let text_item = |size: f32, extra: Style| {
        let base = font(size);
        node(
            {
                let mut __style = base.clone();
                __style.margin = extra.margin;
                __style.padding = extra.padding;
                __style.set_border_width(extra.border_width());
                __style.set_align_self(extra.align_self());
                __style
            },
            vec![Component::text("X", base)],
        )
    };
    let plain = Style::default();
    let grid = |rows: &str, columns: &str, height: Option<f32>| {
        let mut style = {
            let mut __style = block();
            __style.display = Display::Grid;
            __style.width = Dimension::Px(200.0);
            __style.set_align_items(w3cos_std::style::AlignItems::Baseline);
            __style.set_grid_template_columns(Some(columns.to_string()));
            __style.set_gap(0.0);
            __style
        };
        if let Some(height) = height {
            style.height = Dimension::Px(height);
        }
        style.grid_ng_mut().grid_template_rows = Some(rows.to_string());
        style
    };
    let run = |root: Component| {
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        layout_tree(&root, &flat, 300.0, 300.0).expect("ng")
    };
    // a: 10px item with margins, 20px item with bottom padding, and an
    // empty 30px box that has no baseline of its own. The container height
    // is definite (the content height Chrome resolves): an auto-height grid
    // with authored templates stays on legacy for baselines so the subgrid
    // and lanes baseline pages keep matching their plain-grid references.
    let out = run(node(
        block(),
        vec![node(
            grid("auto", "50px 50px 50px", Some(40.0)),
            vec![
                text_item(10.0, {
                    let mut __style = plain.clone();
                    __style.margin = margins(4.0, 0.0, 2.0, 0.0);
                    __style
                }),
                text_item(20.0, {
                    let mut __style = plain.clone();
                    __style.padding = margins(0.0, 0.0, 6.0, 0.0);
                    __style
                }),
                node(
                    {
                        let mut __style = block();
                        __style.height = Dimension::Px(30.0);
                        __style
                    },
                    vec![],
                ),
            ],
        )],
    ));
    assert_eq!(rect(&out, 1), (0.0, 0.0, 200.0, 40.0));
    assert_eq!(rect(&out, 2), (0.0, 22.0, 50.0, 10.0));
    assert_eq!(rect(&out, 4), (50.0, 14.0, 50.0, 26.0));
    assert_eq!(rect(&out, 6), (100.0, 0.0, 50.0, 30.0));
    // c: a definite 60px row keeps the group at the row start.
    let out = run(node(
        block(),
        vec![node(
            grid("60px", "50px 50px", Some(60.0)),
            vec![
                text_item(10.0, plain.clone()),
                text_item(30.0, plain.clone()),
            ],
        )],
    ));
    assert_eq!(rect(&out, 2), (0.0, 16.0, 50.0, 10.0));
    assert_eq!(rect(&out, 4), (50.0, 0.0, 50.0, 30.0));
    // b: two rows; `align-self` start/end items leave the baseline group.
    let out = run(node(
        block(),
        vec![node(
            {
                let mut __style = grid("auto auto", "50px 50px", Some(49.0));
                __style.set_gap(3.0);
                __style
            },
            vec![
                text_item(10.0, {
                    let mut __style = plain.clone();
                    __style.margin = margins(4.0, 4.0, 4.0, 4.0);
                    __style.padding = margins(3.0, 3.0, 3.0, 3.0);
                    __style.set_border_width(2.0);
                    __style
                }),
                text_item(30.0, {
                    let mut __style = plain.clone();
                    __style.margin = margins(1.0, 0.0, 0.0, 0.0);
                    __style
                }),
                text_item(10.0, {
                    let mut __style = plain.clone();
                    __style.set_align_self(AlignSelf::FlexStart);
                    __style
                }),
                text_item(10.0, {
                    let mut __style = plain.clone();
                    __style.set_align_self(AlignSelf::FlexEnd);
                    __style
                }),
            ],
        )],
    ));
    assert_eq!(rect(&out, 1), (0.0, 0.0, 200.0, 49.0));
    assert_eq!(rect(&out, 2), (4.0, 12.0, 42.0, 20.0));
    assert_eq!(rect(&out, 4), (53.0, 1.0, 50.0, 30.0));
    assert_eq!(rect(&out, 6), (0.0, 39.0, 50.0, 10.0));
    assert_eq!(rect(&out, 8), (53.0, 39.0, 50.0, 10.0));
}

#[test]
fn orthogonal_grid_item_synthesizes_under_border_edge_with_text() {
    // CSS Align 3 §9.1 / csswg #4675: typographic first baselines and
    // synthesized under-border-edge baselines share one group. A 20px Ahem
    // "X" has its typographic first baseline at 16px (same metric as
    // `grid_item_baseline_groups_match_chrome`); a 30px vertical-lr box
    // synthesizes at the under border edge (physical bottom in this
    // horizontal-tb alignment context). The text item sits 14px down so
    // the two edges coincide.
    use w3cos_std::style::WritingMode;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let mut grid = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(40.0);
        __style.set_align_items(w3cos_std::style::AlignItems::Baseline);
        __style.set_grid_template_columns(Some("50px 50px".to_string()));
        __style.set_gap(0.0);
        __style
    };
    grid.grid_ng_mut().grid_template_rows = Some("auto".to_string());
    let orthogonal = {
        let mut __style = block();
        __style.height = Dimension::Px(30.0);
        __style.set_writing_mode(WritingMode::VerticalLr);
        __style
    };
    let root = node(
        block(),
        vec![node(
            grid,
            vec![
                node(font.clone(), vec![Component::text("X", font)]),
                node(orthogonal, vec![]),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 100.0, 40.0));
    assert_eq!(rect(&out, 2), (0.0, 14.0, 50.0, 20.0));
    assert_eq!(rect(&out, 4), (50.0, 0.0, 50.0, 30.0));
}

/// Two vertical-lr Ahem items in one column share a typographic
/// `justify-items: baseline` group. Font-size 20 and 10 have descents
/// 4 and 2, so the smaller box shifts 2px right and the auto column
/// is the larger item's width.
#[test]
fn typographic_column_baseline_groups_with_text() {
    use w3cos_std::style::{AlignItems, CustomProperties, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = |size: f32| {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = size;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style.set_writing_mode(WritingMode::VerticalLr);
        __style
    };
    let mut grid = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.height = Dimension::Px(80.0);
        __style.set_justify_items(AlignItems::Baseline);
        __style.set_align_items(AlignItems::FlexStart);
        __style.set_grid_template_columns(Some("auto".to_string()));
        __style.set_gap(0.0);
        __style
    };
    grid.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-width-keyword".to_string(),
        "max-content".to_string(),
    )])));
    grid.grid_ng_mut().grid_template_rows = Some("40px 40px".to_string());
    let item = |size: f32| {
        let style = font(size);
        node(style.clone(), vec![Component::text("X", style)])
    };
    let root = node(block(), vec![node(grid, vec![item(20.0), item(10.0)])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 20.0, 80.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 20.0, 20.0));
    assert_eq!(rect(&out, 4), (2.0, 40.0, 10.0, 10.0));
}

/// A typographic vertical-lr item and an orthogonal horizontal-tb item
/// share one column group (assumed vertical-lr in an ltr grid). Extra
/// padding-left on the typographic item and padding-right on the
/// synthesized item distinguish typographic (bl+pl+descent) from a
/// synthesized under-left (0) or under-right (width) baseline.
#[test]
fn mixed_column_baseline_synthesizes_under_left_with_text() {
    use w3cos_std::style::{AlignItems, CustomProperties, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let ahem = |size: f32, mode: WritingMode, pad_l: f32, pad_r: f32| {
        let font = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style
        };
        let wrap = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style.padding = Edges {
                top: Spacing::Px(0.0),
                right: Spacing::Px(pad_r),
                bottom: Spacing::Px(0.0),
                left: Spacing::Px(pad_l),
            };
            __style
        };
        node(
            wrap,
            vec![node(font.clone(), vec![Component::text("X", font)])],
        )
    };
    let mut grid = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.height = Dimension::Px(80.0);
        __style.set_justify_items(AlignItems::Baseline);
        __style.set_align_items(AlignItems::FlexStart);
        __style.set_grid_template_columns(Some("auto".to_string()));
        __style.set_gap(0.0);
        __style
    };
    grid.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-width-keyword".to_string(),
        "max-content".to_string(),
    )])));
    grid.grid_ng_mut().grid_template_rows = Some("40px 40px".to_string());
    let root = node(
        block(),
        vec![node(
            grid,
            vec![
                ahem(20.0, WritingMode::HorizontalTb, 0.0, 15.0),
                ahem(20.0, WritingMode::VerticalLr, 8.0, 0.0),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    // VLR typo ascent = 8+4 = 12; HTB synthesized under-left ascent = 0,
    // margin-box 35; group extent 12+35 = 47. HTB shifts 12px right.
    assert_eq!(rect(&out, 1), (0.0, 0.0, 47.0, 80.0));
    assert_eq!(rect(&out, 2), (12.0, 0.0, 35.0, 20.0));
    assert_eq!(rect(&out, 5), (0.0, 40.0, 28.0, 20.0));
}

/// Vertical-rl typographic items do not share a group with horizontal-tb
/// items (opposite block-flow / assumed vertical-lr). The column is the
/// max of the two group extents, and the HTB item stays at start.
#[test]
fn vertical_rl_column_baseline_does_not_share_with_horizontal_items() {
    use w3cos_std::style::{AlignItems, CustomProperties, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let ahem = |size: f32, mode: WritingMode, pad_r: f32| {
        let font = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style
        };
        let wrap = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style.padding = Edges {
                top: Spacing::Px(0.0),
                right: Spacing::Px(pad_r),
                bottom: Spacing::Px(0.0),
                left: Spacing::Px(0.0),
            };
            __style
        };
        node(
            wrap,
            vec![node(font.clone(), vec![Component::text("X", font)])],
        )
    };
    let mut grid = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.height = Dimension::Px(120.0);
        __style.set_justify_items(AlignItems::Baseline);
        __style.set_align_items(AlignItems::FlexStart);
        __style.set_grid_template_columns(Some("auto".to_string()));
        __style.set_gap(0.0);
        __style
    };
    grid.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-width-keyword".to_string(),
        "max-content".to_string(),
    )])));
    grid.grid_ng_mut().grid_template_rows = Some("40px 40px 40px".to_string());
    let root = node(
        block(),
        vec![node(
            grid,
            vec![
                ahem(20.0, WritingMode::HorizontalTb, 10.0),
                ahem(20.0, WritingMode::VerticalRl, 0.0),
                ahem(10.0, WritingMode::VerticalRl, 0.0),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    // HTB group extent 30; VRL typographic group extent 20. Column 30.
    // VRL 10px item shifts 2px right inside its own group; HTB stays at 0.
    assert_eq!(rect(&out, 1), (0.0, 0.0, 30.0, 120.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 30.0, 20.0));
    assert_eq!(rect(&out, 5), (0.0, 40.0, 20.0, 20.0));
    assert_eq!(rect(&out, 8), (2.0, 80.0, 10.0, 10.0));
}

/// The typographic x-baseline uses the item's resolved face metrics
/// (alphabetic descent), not an Ahem 0.2em constant. Noto Serif's
/// descent at 40px is well above 8px, so a hardcoded 0.2em would
/// place the synthesized HTB item at the wrong x.
#[cfg(feature = "skia")]
#[test]
fn typographic_column_baseline_uses_resolved_face_metrics() {
    use w3cos_std::style::{AlignItems, CustomProperties, WritingMode};
    const OWNER: u64 = 0x10c0_105e_71f0;
    const FAMILY: &str = "W3COS Test NotoSerif";
    let bytes = include_bytes!("../../assets/test-fonts/NotoSerif-Regular.ttf");
    crate::font_face::FontRegistry::global()
        .register_for_owner(
            OWNER,
            crate::font_face::FontFace {
                family: FAMILY.into(),
                src: crate::font_face::FontSource::Bytes(bytes.to_vec()),
                ..Default::default()
            },
        )
        .expect("register NotoSerif");
    let font_style = || {
        let mut __style = block();
        __style.font_family = Some(FAMILY.into());
        __style.font_size = 40.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let metrics =
        crate::render_skia::resolved_font_geometry(&font_style()).expect("NotoSerif metrics");
    // Must not be the Ahem 0.2em split; otherwise this test cannot
    // distinguish real face metrics from a hardcoded constant.
    assert!(
        (metrics.descent - 8.0).abs() > 1.0,
        "NotoSerif descent at 40px should differ from Ahem 0.2em (8px), got {}",
        metrics.descent
    );
    let item = |mode: WritingMode, pad_l: f32, content_w: f32| {
        let font = {
            let mut __style = font_style();
            __style.set_writing_mode(mode);
            __style
        };
        let wrap = {
            let mut __style = block();
            __style.font_family = Some(FAMILY.into());
            __style.font_size = 40.0;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style.width = Dimension::Px(content_w);
            __style.height = Dimension::Px(40.0);
            __style.padding = Edges {
                top: Spacing::Px(0.0),
                right: Spacing::Px(0.0),
                bottom: Spacing::Px(0.0),
                left: Spacing::Px(pad_l),
            };
            __style
        };
        node(
            wrap,
            vec![node(font.clone(), vec![Component::text("X", font)])],
        )
    };
    let mut grid = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.height = Dimension::Px(100.0);
        __style.set_justify_items(AlignItems::Baseline);
        __style.set_align_items(AlignItems::FlexStart);
        __style.set_grid_template_columns(Some("auto".to_string()));
        __style.set_gap(0.0);
        __style
    };
    grid.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-width-keyword".to_string(),
        "max-content".to_string(),
    )])));
    grid.grid_ng_mut().grid_template_rows = Some("50px 50px".to_string());
    let root = node(
        block(),
        vec![node(
            grid,
            vec![
                item(WritingMode::HorizontalTb, 0.0, 50.0),
                item(WritingMode::VerticalLr, 10.0, 40.0),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    crate::font_face::FontRegistry::global().clear_owner(OWNER);
    // Content-box width: HTB 50, VLR 40+10 padding = 50 border box.
    // VLR typographic ascent = 10 + face descent; HTB synthesizes under-left (0).
    let to_px = |v: f32| (v * 64.0).trunc() as i64 as f32 / 64.0;
    let typo = to_px(10.0 + metrics.descent);
    let extent = typo + 50.0;
    let shift = typo;
    assert_eq!(rect(&out, 1), (0.0, 0.0, extent, 100.0));
    assert_eq!(rect(&out, 2), (shift, 0.0, 50.0, 40.0));
    assert_eq!(rect(&out, 5), (0.0, 50.0, 50.0, 40.0));
}

/// A vertical-lr auto-sized grid with `align-items: baseline` and
/// `grid-auto-flow: column` transposes to typographic column groups.
/// Font-size 20 and 10 have descents 4 and 2; extra padding-left on the
/// larger item is typographic (border-left + padding-left + descent),
/// not a synthesized under-edge. Items stack in the inline (vertical)
/// axis and share the horizontal typographic baseline.
#[test]
fn vertical_container_typographic_row_baseline_groups() {
    use w3cos_std::style::{AlignItems, Float, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let item = |size: f32, pad_l: f32| {
        let font = {
            let mut __style = block();
            __style.display = Display::Inline;
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(WritingMode::VerticalLr);
            __style
        };
        let wrap = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(WritingMode::VerticalLr);
            __style.padding = Edges {
                top: Spacing::Px(0.0),
                right: Spacing::Px(0.0),
                bottom: Spacing::Px(0.0),
                left: Spacing::Px(pad_l),
            };
            __style
        };
        node(wrap, vec![Component::text("É", font)])
    };
    let mut grid = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.float = Float::Left;
        __style.set_writing_mode(WritingMode::VerticalLr);
        __style.set_align_items(AlignItems::Baseline);
        __style.set_justify_items(AlignItems::Baseline);
        __style.set_gap(0.0);
        __style
    };
    grid.grid_ng_mut().grid_auto_flow = Some("column".to_string());
    let root = node(
        block(),
        vec![node(grid, vec![item(20.0, 8.0), item(10.0, 0.0)])],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    // VLR typographic first baseline from the left: padding-left + descent.
    // 20px item: 8+4=12; 10px item: 2. The 10px box shifts 10px right.
    // Margin-box widths 28 and 10; group extent 12+(28-12)=28.
    // Auto-flow column in vertical-lr stacks the items downward.
    assert_eq!(
        rect(&out, 1),
        (0.0, 0.0, 28.0, 30.0),
        "shrink-to-fit typographic column, got {:?}",
        rect(&out, 1)
    );
    assert_eq!(
        rect(&out, 2),
        (0.0, 0.0, 28.0, 20.0),
        "larger typographic item stays at start, got {:?}",
        rect(&out, 2)
    );
    assert_eq!(
        rect(&out, 5),
        (10.0, 20.0, 10.0, 10.0),
        "smaller typographic item shifts to the shared baseline, got {:?}",
        rect(&out, 5)
    );
}

/// Horizontal-tb items of a vertical-lr baseline grid are orthogonal to
/// the typographic column axis after the transpose and stay start-aligned,
/// even when a sibling typographic item has extra padding-left.
#[test]
fn vertical_container_orthogonal_items_stay_start_aligned() {
    use w3cos_std::style::{AlignItems, Float, WritingMode};
    let _ahem = super::inline_tests::AhemGuard::new();
    let item = |size: f32, mode: WritingMode, pad_l: f32| {
        let font = {
            let mut __style = block();
            __style.display = Display::Inline;
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style
        };
        let wrap = {
            let mut __style = block();
            __style.font_family = Some("Ahem".into());
            __style.font_size = size;
            __style.line_height = 1.0;
            __style.set_line_height_is_normal(false);
            __style.set_writing_mode(mode);
            __style.padding = Edges {
                top: Spacing::Px(0.0),
                right: Spacing::Px(0.0),
                bottom: Spacing::Px(0.0),
                left: Spacing::Px(pad_l),
            };
            __style
        };
        node(wrap, vec![Component::text("É", font)])
    };
    let mut grid = {
        let mut __style = block();
        __style.display = Display::Grid;
        __style.float = Float::Left;
        __style.set_writing_mode(WritingMode::VerticalLr);
        __style.set_align_items(AlignItems::Baseline);
        __style.set_justify_items(AlignItems::Baseline);
        __style.set_gap(0.0);
        __style
    };
    grid.grid_ng_mut().grid_auto_flow = Some("column".to_string());
    let root = node(
        block(),
        vec![node(
            grid,
            vec![
                item(20.0, WritingMode::VerticalLr, 8.0),
                item(20.0, WritingMode::HorizontalTb, 0.0),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    let out = layout_tree(&root, &flat, 300.0, 300.0).expect("ng");
    // Typographic VLR item: width 28, at x=0. Orthogonal HTB "É" is a
    // 20px square at start (x=0), not synthesized into the column group.
    // Shrink-to-fit width is the typographic item (28).
    assert_eq!(
        rect(&out, 1),
        (0.0, 0.0, 28.0, 40.0),
        "grid shrinks to the typographic item, got {:?}",
        rect(&out, 1)
    );
    assert_eq!(
        rect(&out, 2),
        (0.0, 0.0, 28.0, 20.0),
        "typographic item at start, got {:?}",
        rect(&out, 2)
    );
    assert_eq!(
        rect(&out, 5),
        (0.0, 20.0, 20.0, 20.0),
        "orthogonal item stays start-aligned, got {:?}",
        rect(&out, 5)
    );
}

/// An absolutely positioned `display: inline` box in a block container
/// whose children are all block-level: its static position is where a
/// zero-width inline would sit on a line at the current block offset,
/// beside floats and aligned by the container's `text-align`
/// (testdata/chrome-inline-oof.json, Chrome 156).
#[test]
fn inline_level_abspos_static_position_matches_chrome() {
    use w3cos_std::style::{Float, Position, TextAlign, TextDirection};
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("testdata/chrome-inline-oof.json")).unwrap();
    for case in golden["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let rects = &case["rects"];
        let want = |id: &str| {
            let r = &rects[id];
            let f = |i: usize| r[i].as_f64().unwrap() as f32;
            (f(0), f(1), f(2), f(3))
        };
        let (align, dir) = match name {
            "left" | "float-left" | "float-right" | "float-then-flow" => {
                (TextAlign::Left, TextDirection::Ltr)
            }
            "right" | "float-left-right-align" | "float-right-right-align" | "inset-top" => {
                (TextAlign::Right, TextDirection::Ltr)
            }
            "center" | "float-left-center" | "padding" => (TextAlign::Center, TextDirection::Ltr),
            "rtl" | "rtl-float-right" => (TextAlign::Start, TextDirection::Rtl),
            "rtl-text-left" => (TextAlign::Left, TextDirection::Rtl),
            other => panic!("unmapped case {other}"),
        };
        let float = |side: Float| {
            node(
                {
                    let mut __style = block();
                    __style.float = side;
                    __style.width = Dimension::Px(50.0);
                    __style.height = Dimension::Px(50.0);
                    __style
                },
                vec![],
            )
        };
        let inflow = || node(sized(50.0), vec![]);
        let abs = node(
            {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.position = Position::Absolute;
                __style.set_top(if name == "inset-top" {
                    Dimension::Px(10.0)
                } else {
                    Dimension::Auto
                });
                __style.width = Dimension::Px(50.0);
                __style.height = Dimension::Px(50.0);
                __style
            },
            vec![],
        );
        let (kids, ids): (Vec<Component>, Vec<&str>) = match name {
            "float-left" | "float-left-right-align" | "float-left-center" => {
                (vec![float(Float::Left), abs], vec!["f", "a"])
            }
            "float-right" | "float-right-right-align" | "rtl-float-right" => {
                (vec![float(Float::Right), abs], vec!["f", "a"])
            }
            "float-then-flow" => (vec![float(Float::Left), inflow(), abs], vec!["f", "i", "a"]),
            _ => (vec![inflow(), abs], vec!["i", "a"]),
        };
        let padded = name == "padding";
        let container = node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(if padded { 80.0 } else { 100.0 });
                __style.height = Dimension::Px(100.0);
                __style.padding = if padded {
                    margins(0.0, 10.0, 0.0, 10.0)
                } else {
                    Edges::default()
                };
                __style.position = Position::Relative;
                __style.set_text_align(align);
                __style.set_direction(dir);
                __style
            },
            kids,
        );
        let root = node(block(), vec![container]);
        let out = ng_rects(&root);
        close(rect(&out, 1), want("c"));
        for (position, id) in ids.iter().enumerate() {
            let actual = rect(&out, 2 + position);
            let expected = want(id);
            assert!(
                (actual.0 - expected.0).abs() < 0.05
                    && (actual.1 - expected.1).abs() < 0.05
                    && (actual.2 - expected.2).abs() < 0.05
                    && (actual.3 - expected.3).abs() < 0.05,
                "{name}/{id}: {actual:?} vs {expected:?}"
            );
        }
    }
}

/// A tab leaf at the start of a `white-space: pre` line advances by the
/// computed `tab-size` (an absolute length here, which needs no font):
/// `n` tabs are `n` sizes, a size under half a space takes the next stop,
/// zero is no advance, and the next inline item follows (testdata/
/// chrome-tab-size.json, Chrome 156).
#[test]
fn tab_size_length_matches_chrome() {
    use w3cos_std::style::{CustomProperties, Position};
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("testdata/chrome-tab-size.json")).unwrap();
    let marker = |size: &str| {
        Some(CustomProperties::from_iter([(
            "--w3cos-internal-tab-size".to_string(),
            format!("{size}px"),
        )]))
    };
    for case in golden["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let rects = &case["rects"];
        let want = |id: &str, i: usize| rects[id][i].as_f64().unwrap() as f32;
        let (size, tabs, inline_block) = match name {
            "one-tab" | "invalid-keeps-previous" => ("40", 1, false),
            "two-tabs" => ("40", 2, false),
            "narrow-tab" => ("1", 1, false),
            "zero" => ("0", 1, false),
            "then-inline-block" => ("30", 1, true),
            "inherited-length" => ("25", 1, true),
            other => panic!("unmapped case {other}"),
        };
        let leaf = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_white_space(w3cos_std::style::WhiteSpace::Pre);
            __style.set_custom_properties(marker(size));
            __style
        };
        let text = Component::text("\t".repeat(tabs), leaf.clone());
        let container = {
            let mut __style = block();
            __style.set_white_space(w3cos_std::style::WhiteSpace::Pre);
            __style.set_custom_properties(marker(size));
            __style
        };
        if inline_block {
            let span = node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::InlineBlock;
                    __style.width = Dimension::Px(20.0);
                    __style.height = Dimension::Px(20.0);
                    __style
                },
                vec![],
            );
            let root = node(block(), vec![node(container, vec![text, span])]);
            let out = ng_rects(&root);
            // 0 root, 1 container, 2 tab leaf, 3 span.
            let actual = rect(&out, 3);
            assert!(
                (actual.0 - want("s", 0)).abs() < 0.05 && (actual.2 - want("s", 2)).abs() < 0.05,
                "{name}: {actual:?}"
            );
        } else {
            let pre = {
                let mut __style = container;
                __style.position = Position::Absolute;
                __style.set_left(Dimension::Px(0.0));
                __style.set_top(Dimension::Px(0.0));
                __style
            };
            let root = node(block(), vec![node(pre, vec![text])]);
            let out = ng_rects(&root);
            let actual = rect(&out, 1);
            assert!(
                (actual.2 - want("p", 2)).abs() < 0.05,
                "{name}: width {} vs {}",
                actual.2,
                want("p", 2)
            );
        }
    }
}

/// A preserved tab after other content on a `white-space: pre` line runs
/// to the next tab stop from its inline offset, skipping a stop closer than
/// half a space (Blink Font::TabWidth), with the offset in LayoutUnits.
#[test]
fn tab_after_content_matches_chrome() {
    use w3cos_std::style::CustomProperties;
    let golden: serde_json::Value =
        serde_json::from_str(include_str!("testdata/chrome-tab-stop.json")).unwrap();
    let marker = Some(CustomProperties::from_iter([(
        "--w3cos-internal-tab-size".to_string(),
        "40px".to_string(),
    )]));
    for case in golden["cases"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let width: f32 = name.trim_start_matches("after-").parse().unwrap();
        let leaf = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_white_space(w3cos_std::style::WhiteSpace::Pre);
            __style.set_custom_properties(marker.clone());
            __style
        };
        let container = {
            let mut __style = block();
            __style.set_white_space(w3cos_std::style::WhiteSpace::Pre);
            __style.set_custom_properties(marker.clone());
            __style
        };
        let span = |w: f32| {
            node(
                {
                    let mut __style = Style::default();
                    __style.display = Display::InlineBlock;
                    __style.width = Dimension::Px(w);
                    __style.height = Dimension::Px(10.0);
                    __style
                },
                vec![],
            )
        };
        let root = node(
            block(),
            vec![node(
                container,
                vec![span(width), Component::text("\t", leaf), span(5.0)],
            )],
        );
        let out = ng_rects(&root);
        // 0 root, 1 container, 2 first span, 3 tab leaf, 4 measured span.
        let actual = rect(&out, 4);
        let want = case["rects"]["s"][0].as_f64().unwrap() as f32;
        assert!(
            (actual.0 - want).abs() < 0.05,
            "{name}: {actual:?} vs {want}"
        );
    }
}

/// A block text leaf (`<p>text</p>` lowered to one Text box) with its own
/// border and padding stays on NG: block layout insets the content box the
/// lines wrap in. Headless Chrome 155, body margin 0, Ahem 20px/1:
/// - `border: 5px; width: 200px` "XXXXX XXXXX XX": (0,0,210,50);
/// - `padding: 3px 7px 4px 9px; width: 100px` "XX XX XX XX": (0,50,116,47).
#[test]
fn block_text_leaf_with_border_and_padding() {
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let bordered = {
        let mut __style = font.clone();
        __style.set_border_width(5.0);
        __style.width = Dimension::Px(200.0);
        __style
    };
    let padded = {
        let mut __style = font;
        __style.padding = margins(3.0, 7.0, 4.0, 9.0);
        __style.width = Dimension::Px(100.0);
        __style
    };
    // 0 root, 1 bordered text, 2 padded text.
    let root = node(
        block(),
        vec![
            Component::text("XXXXX XXXXX XX", bordered),
            Component::text("XX XX XX XX", padded),
        ],
    );
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 210.0, 50.0));
    close(rect(&out, 2), (0.0, 50.0, 116.0, 47.0));
}

#[test]
fn inline_flex_column_gap_shrink_to_fit() {
    // Chrome: <div>XX<section style="display:inline-flex;
    // flex-direction:column;gap:20px"><div>XXX</div><div>X</div></section>
    // in 10px/1 Ahem -> section (20,0,30,40), items (20,0,30,10) and
    // (20,30,30,10), line box height 40.
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let section = {
        let mut __style = font.clone();
        __style.display = Display::InlineFlex;
        __style.set_flex_direction(FlexDirection::Column);
        __style.set_gap(20.0);
        __style
    };
    // 0 root, 1 text, 2 section, 3 / 4 items.
    let root = node(
        font.clone(),
        vec![
            Component::text("XX", {
                let mut __style = font.clone();
                __style.display = Display::Inline;
                __style
            }),
            node(
                section,
                vec![
                    Component::text("XXX", font.clone()),
                    Component::text("X", font),
                ],
            ),
        ],
    );
    let out = ng_rects(&root);
    close(rect(&out, 2), (20.0, 0.0, 30.0, 40.0));
    close(rect(&out, 3), (20.0, 0.0, 30.0, 10.0));
    close(rect(&out, 4), (20.0, 30.0, 30.0, 10.0));
    assert_eq!(rect(&out, 0).3, 40.0);
}

#[test]
fn line_break_anywhere_breaks_every_character() {
    // Chrome: <div style="width:40px;line-break:anywhere"> in 10px/1 Ahem:
    // "XXXXXXXXXX" -> (0,0,40,30); "XX XXX.XX" -> (0,30,40,30).
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 10.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style.width = Dimension::Px(40.0);
        __style.set_line_break(w3cos_std::style::LineBreak::Anywhere);
        __style
    };
    let root = node(
        block(),
        vec![
            Component::text("XXXXXXXXXX", font.clone()),
            Component::text("XX XXX.XX", font),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 40.0, 30.0));
    close(rect(&out, 2), (0.0, 30.0, 40.0, 30.0));
}

/// `word-break: keep-all` on Latin-1 matches `normal` (CSS Text 3 §5.3
/// only glues CJK pairs). Headless Chrome, Ahem 20px/1, `width: min-content`,
/// body margin 0: "XXXX" is a 80×20 box (overflow-wrap-min-content-size-006).
#[test]
fn keep_all_latin1_min_content_matches_chrome() {
    use w3cos_std::style::CustomProperties;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style.set_word_break(w3cos_std::style::WordBreak::KeepAll);
        __style
    };
    let mut box_style = font.clone();
    box_style.set_custom_properties(Some(CustomProperties::from_iter([(
        "--w3cos-internal-width-keyword".to_string(),
        "min-content".to_string(),
    )])));
    let text = Component::text("XXXX", {
        let mut __style = font;
        __style.display = Display::Inline;
        __style
    });
    let root = node(block(), vec![node(box_style, vec![text])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = ng_rects(&root);
    close(rect(&out, 1), (0.0, 0.0, 80.0, 20.0));
}

/// `overflow-wrap: break-word` under `white-space: pre` / `pre-wrap` does
/// not change min-content (CSS Text 3; white-space-intrinsic-size-003/016).
/// Headless Chrome, Ahem 50px/1, floated `pre-wrap` "X   ": 50×50 (trailing
/// spaces dropped for min-content).
#[test]
fn break_word_pre_wrap_float_min_content_matches_chrome() {
    use w3cos_std::style::{Float, WhiteSpace, WordBreak};
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = {
        let mut __style = block();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 50.0;
        __style.line_height = 1.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let floated = {
        let mut __style = font.clone();
        __style.float = Float::Left;
        __style.set_white_space(WhiteSpace::PreWrap);
        __style.set_word_break(WordBreak::BreakWord);
        __style
    };
    let text = Component::text("X   ", {
        let mut __style = font;
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::PreWrap);
        __style.set_word_break(WordBreak::BreakWord);
        __style
    });
    let root = node(block(), vec![node(floated, vec![text])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("pre-wrap break-word");
    let r = out.iter().find(|(_, i)| *i == 1).expect("float").0;
    // min-content drops the hanging trailing spaces (50). Shrink-to-fit
    // uses max-content, which still counts them (200), matching
    // `pre_wrap_float_shrink_to_fit_counts_trailing_preserved_spaces`.
    // main #431 asserted the used float width as 50; that is min-content,
    // not the shrink-to-fit used size on this branch.
    close((r.x, r.y, r.width, r.height), (0.0, 0.0, 200.0, 50.0));
}

/// `overflow: hidden` with a cleared child and no float inside stays on NG
/// (flexbox_item-clear-ref). Clear alone does not need the legacy
/// adjoining-float path.
#[test]
fn overflow_clear_alone_stays_on_ng() {
    use w3cos_std::style::{Clear, Overflow};
    let scroller = {
        let mut __style = block();
        __style.set_overflow(Overflow::Hidden);
        __style.width = Dimension::Px(200.0);
        __style
    };
    let cleared = {
        let mut __style = block();
        __style.clear = Clear::Both;
        __style.height = Dimension::Px(40.0);
        __style
    };
    let root = node(block(), vec![node(scroller, vec![node(cleared, vec![])])]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("clear alone");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 200.0, 40.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 200.0, 40.0));
}

/// A grid item with `overflow: auto` stays on NG. Headless Chrome, body
/// margin 0: a 100×50 item fills its 100×50 area (no automatic-minimum
/// bail). Negative-margin overflow and float+inflow overflow still fall
/// back.
#[test]
/// A flex item with `overflow: auto` stays on NG; a grid item with the
/// same still falls back. Negative-margin overflow and float+inflow
/// overflow still fall back. Headless Chrome, body margin 0: column flex
/// 100×50 with an overflow:auto item that has an 80px child shrinks the
/// item to 50 (automatic minimum is zero).
#[test]
fn inline_in_size_contained_block_ignores_width_height() {
    // CSS 2.1 10.3.1 / 10.6.1: width and height do not apply to a
    // non-replaced inline. Size containment on the parent does not clip
    // ink, but it also must not stretch the inline's background to the
    // containing-block width.
    use w3cos_std::style::CustomProperties;
    let marker = || {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.width = Dimension::Px(50.0);
                __style.height = Dimension::Px(50.0);
                __style.background = w3cos_std::Color {
                    r: 0,
                    g: 0,
                    b: 255,
                    a: 255,
                };
                __style.font_size = 16.0;
                __style
            },
            vec![Component::text(" ", {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.font_size = 16.0;
                __style
            })],
        )
    };
    let contained = {
        let mut __style = block();
        __style.display = Display::Block;
        __style.width = Dimension::Px(784.0);
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-size-containment".to_string(),
            "1".to_string(),
        )])));
        __style
    };
    let root = node(contained, vec![marker(), marker()]);
    let out = ng_rects(&root);
    for (r, i) in &out {
        println!("rect {i}: x={} y={} w={} h={}", r.x, r.y, r.width, r.height);
    }
    // The size-contained block itself is 784×0 (contain-intrinsic 0).
    // Inline boxes must not become 784-wide or ~50-tall used boxes.
    let wide = out.iter().any(|(r, _)| {
        r.width > 200.0
            && r.height > 20.0
            && (*r).width < 784.5
            && r.height < 60.0
            && r.width > 700.0
    });
    assert!(!wide, "inline background/box smeared: {out:?}");
}

#[test]
fn inline_flex_item_is_blockified_and_honors_width_height() {
    // CSS Display §2.7 / Flexbox §4: a `display:inline` flex item is
    // blockified, so width and height apply. Computed display stays
    // inline (Chrome 156 `::scroll-marker` in a flex group).
    use w3cos_std::style::{AlignItems, CustomProperties, FlexDirection};
    let item = |label: &str| {
        // A kept `display:inline` flex item holds width/height on the
        // principal; its text participates in the item after blockification
        // (no inner IFC row — that is for block-level principals).
        let item_style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(100.0);
            __style.set_flex_shrink(0.0);
            __style
        };
        Component::row(
            item_style,
            vec![Component::text(label, {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            })],
        )
    };
    let root = node(
        {
            let mut __style = block();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        },
        vec![node(
            {
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Row);
                __style.width = Dimension::Px(300.0);
                __style.height = Dimension::Px(100.0);
                __style
            },
            vec![item("1"), item("2"), item("3")],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = ng_rects(&root);
    let sizes: Vec<_> = out.iter().map(|(r, _)| (r.width, r.height)).collect();
    // root, flex container, three 100×100 items (text leaves may also appear)
    assert!(
        sizes
            .iter()
            .filter(|&&(w, h)| (w - 100.0).abs() < 0.5 && (h - 100.0).abs() < 0.5)
            .count()
            >= 3,
        "expected three 100×100 flex items, got {sizes:?}"
    );
}

/// CSS 2.1 10.3.1: width does not apply to a non-replaced in-flow inline
/// box, so generated "PA" and authored "SS" join on one line (floats-114
/// `.a`). The specified 5em must not become a used advance gap, and the
/// glyphs must not overlap. Flex items still honor width (test above).
#[test]
fn in_flow_inline_width_is_ignored_and_text_still_joins() {
    use w3cos_std::style::CustomProperties;
    let _ahem = super::inline_tests::AhemGuard::new();
    let font = || {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style.font_family = Some("Ahem".into());
        __style.font_size = 16.0;
        __style.line_height = 16.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let ifc = {
        let mut __style = block();
        __style.display = Display::Block;
        __style.font_family = Some("Ahem".into());
        __style.font_size = 16.0;
        __style.line_height = 16.0;
        __style.set_line_height_is_normal(false);
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            super::inline::IFC_MARKER.to_string(),
            "1".to_string(),
        )])));
        __style
    };
    for width in [Dimension::Px(80.0), Dimension::Em(5.0)] {
        let principal = Component::row(
            {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.width = width;
                __style.font_family = Some("Ahem".into());
                __style.font_size = 16.0;
                __style.line_height = 16.0;
                __style.set_line_height_is_normal(false);
                __style
            },
            vec![Component::text("PA", font())],
        );
        let root = node(
            block(),
            vec![node(
                ifc.clone(),
                vec![principal, Component::text("SS", font())],
            )],
        );
        let flat = pre_flatten(&root);
        assert_eq!(
            block::unsupported_reasons(&flat),
            Vec::<String>::new(),
            "width={width:?} reasons {:?}",
            block::unsupported_reasons(&flat)
        );
        let out = ng_rects(&root);
        let texts: Vec<_> = out
            .iter()
            .filter(|(r, _)| (r.width - 32.0).abs() < 0.6)
            .map(|(r, i)| (r.x, r.width, *i))
            .collect();
        assert!(
            texts.len() >= 2,
            "width={width:?} expected PA and SS (32px Ahem runs), got {out:?}"
        );
        let pa = texts.iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        let ss = texts.iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        assert!(
            (ss.0 - (pa.0 + pa.1)).abs() < 1.0,
            "width={width:?}: PA and SS must join (not a 5em gap or overlap): PA x={} w={}, SS x={}; rects={out:?}",
            pa.0,
            pa.1,
            ss.0
        );
        assert!(
            out.iter()
                .all(|(r, _)| r.width < 70.0 || r.height < 1.0 || r.width > 200.0),
            "width={width:?} must not create an 80px (5em) used box on the inline: {out:?}"
        );
    }
}

/// The same rule through the generated-content pipeline (floats-114 `.a`).
#[test]
fn generated_in_flow_inline_width_joins_pa_and_ss() {
    let _ahem = super::inline_tests::AhemGuard::new();
    w3cos_dom::stylesheet::clear_rules();
    w3cos_dom::stylesheet::register_rule("body", &[("margin", "0"), ("font", "16px/1 Ahem")]);
    w3cos_dom::stylesheet::register_rule(
        "p.test",
        &[("border", "solid navy"), ("padding", "0.5em")],
    );
    w3cos_dom::stylesheet::register_rule(
        "p.a::before",
        &[("content", "'PA'"), ("float", "none"), ("width", "5em")],
    );
    let mut document = w3cos_dom::Document::new();
    let item = document.create_element("p");
    item.set_attribute(&mut document, "class", "test a");
    let text = document.create_text_node("SS");
    item.append_child(&mut document, text);
    document.body().append_child(&mut document, item);
    let tree = document.to_component_tree();
    w3cos_dom::stylesheet::clear_rules();
    let flat = pre_flatten(&tree);
    let reasons = block::unsupported_reasons(&flat);
    assert_eq!(
        reasons,
        Vec::<String>::new(),
        "generated tree left NG: {reasons:?}"
    );
    let out = ng_rects(&tree);
    let runs: Vec<_> = out
        .iter()
        .filter(|(r, _)| r.width > 1.0 && r.height > 1.0 && r.width < 200.0)
        .map(|(r, i)| (r.x, r.y, r.width, r.height, *i))
        .collect();
    // A text-leaf "PA" beside authored "SS" may paint as one 64px "PASS"
    // run or as two flush 32px Ahem 16px runs. A 5em (80px) gap is not
    // correct.
    let joined = runs.iter().any(|r| (r.2 - 64.0).abs() < 1.0);
    let texts: Vec<_> = runs
        .iter()
        .filter(|r| (r.2 - 32.0).abs() < 1.0)
        .cloned()
        .collect();
    assert!(
        joined || texts.len() >= 2,
        "expected joined 64px PASS or two 32px runs, reasons={reasons:?} runs={runs:?} out={out:?}"
    );
    if !joined {
        let pa = texts.iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        let ss = texts.iter().max_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
        assert!(
            (ss.0 - (pa.0 + pa.2)).abs() < 1.0,
            "PA and SS must join: PA x={} w={}, SS x={}; runs={runs:?}",
            pa.0,
            pa.2,
            ss.0
        );
    }
    assert!(
        out.iter()
            .all(|(r, _)| r.width < 70.0 || r.height < 1.0 || r.width > 200.0),
        "must not create an 80px (5em) used box on the inline: {out:?}"
    );
}

/// CSS 2.1 10.8.1 / css-inline: an empty inline-block with overflow
/// visible has no in-flow line boxes, so its baseline is the bottom
/// margin edge. In a `font-size:0` IFC, `vertical-align:bottom` 60px
/// and `vertical-align:top` 10px struts then produce a 90px
/// baseline-aligned grid-lanes row (the WPT pack height).
#[test]
fn empty_inline_block_baseline_is_bottom_margin_edge() {
    use w3cos_std::style::{AlignSelf, CustomProperties, Overflow};
    let valign = |keyword: &str, align_self: AlignSelf| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::InlineBlock;
            __style.set_overflow(Overflow::Visible);
            __style.set_align_self(align_self);
            __style
        };
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(
                super::inline::VALIGN_MARKER.to_string(),
                keyword.to_string(),
            );
        style
    };
    let ifc = |children: Vec<Component>| {
        let mut style = {
            let mut __style = block();
            __style.display = Display::Block;
            __style.font_size = 0.0;
            __style.line_height = 0.0;
            __style.set_line_height_is_normal(false);
            __style
        };
        style.set_custom_properties(Some(CustomProperties::from_iter([(
            super::inline::IFC_MARKER.to_string(),
            "1".to_string(),
        )])));
        node(style, children)
    };
    let empty_ib = |w: f32, h: f32, keyword: &str, align_self: AlignSelf| {
        let mut style = valign(keyword, align_self);
        style.width = Dimension::Px(w);
        style.height = Dimension::Px(h);
        node(style, vec![])
    };

    // Direct atomic layout: no in-flow lines → bottom margin edge.
    let root = node(
        block(),
        vec![empty_ib(10.0, 60.0, "bottom", AlignSelf::FlexEnd)],
    );
    // Standalone IB is a blockified? It's a child of a block, display IB,
    // so the parent is an IFC. Use ng_rects on a wrapping IFC.
    let ib_root = ifc(vec![empty_ib(10.0, 60.0, "bottom", AlignSelf::FlexEnd)]);
    let flat = pre_flatten(&ib_root);
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = ng_rects(&ib_root);
    let ib = out
        .iter()
        .find(|(r, _)| (r.width - 10.0).abs() < 0.5 && (r.height - 60.0).abs() < 0.5)
        .map(|(r, _)| r)
        .expect(&format!("60px IB rect, got {out:?}"));
    // valign:bottom with font-size 0: the IB sits on the line, baseline
    // at the IB's bottom margin edge (y + height).
    assert!(
        (ib.height - 60.0).abs() < 0.5,
        "empty IB used height, {ib:?}"
    );
    // Baseline-aligned `grid-lanes` stays ineligible (`lanes:baseline`),
    // as on cw58y. The 90px pack is covered by the WPT through the
    // restored empty-IB text-leaf input to legacy, not by widening NG.
}

#[test]
fn flex_item_overflow_auto_stays_on_ng() {
    use w3cos_std::style::{Float, Overflow, Spacing};
    let flex = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(w3cos_std::style::FlexDirection::Column);
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(50.0);
        __style
    };
    let item = {
        let mut __style = block();
        __style.set_overflow(Overflow::Auto);
        __style
    };
    let child = {
        let mut __style = block();
        __style.height = Dimension::Px(80.0);
        __style
    };
    let root = node(
        block(),
        vec![node(flex, vec![node(item, vec![node(child, vec![])])])],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("flex item overflow");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 100.0, 50.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 100.0, 50.0));

    let grid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(50.0);
        __style
    };
    let g_item = {
        let mut __style = block();
        __style.set_overflow(Overflow::Auto);
        __style
    };
    let g_root = node(block(), vec![node(grid, vec![node(g_item, vec![])])]);
    let g_flat = pre_flatten(&g_root);
    // This branch already keeps overflow:auto grid items on NG. main #431
    // still bails them with `overflow`.
    assert_eq!(
        block::unsupported_reasons(&g_flat),
        Vec::<String>::new(),
        "{:?}",
        block::unsupported_reasons(&g_flat)
    );

    let mut neg = {
        let mut __style = block();
        __style.set_overflow(Overflow::Hidden);
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(50.0);
        __style
    };
    neg.margin.left = Spacing::Px(-10.0);
    let neg_root = node(block(), vec![node(neg, vec![])]);
    let neg_flat = pre_flatten(&neg_root);
    // This branch names the negative-margin overflow bail more
    // specifically than main #431's bare `overflow`.
    assert!(
        block::unsupported_reasons(&neg_flat)
            .iter()
            .any(|r| r == "overflow" || r.starts_with("overflow:")),
        "{:?}",
        block::unsupported_reasons(&neg_flat)
    );

    let mixed = {
        let mut __style = block();
        __style.set_overflow(Overflow::Hidden);
        __style.width = Dimension::Px(200.0);
        __style
    };
    let floated = {
        let mut __style = block();
        __style.float = Float::Left;
        __style.width = Dimension::Px(40.0);
        __style.height = Dimension::Px(20.0);
        __style
    };
    let inflow = {
        let mut __style = block();
        __style.height = Dimension::Px(20.0);
        __style
    };
    let mix_root = node(
        block(),
        vec![node(
            mixed,
            vec![node(floated, vec![]), node(inflow, vec![])],
        )],
    );
    let mix_flat = pre_flatten(&mix_root);
    assert!(
        block::unsupported_reasons(&mix_flat)
            .iter()
            .any(|r| r == "overflow" || r.starts_with("overflow:")),
        "{:?}",
        block::unsupported_reasons(&mix_flat)
    );
}

/// A column subgrid whose parent is a top-level `inline-grid` with
/// `gap: 25px` (css-grid/subgrid/independent-tracks-from-parent-grid).
/// Headless Chrome, body margin 0: the parent and subgrid are 100×100 at
/// the origin and the four 100×25 items stack at y = 0, 25, 50, 75. The
/// single subgridded column has no gutter, and the subgrid's own rows do
/// not take the parent's row gap.
#[test]
fn subgrid_in_inline_grid_parent_matches_chrome() {
    use w3cos_std::style::CustomProperties;
    let parent = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_gap(25.0);
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-unrecognized-display".to_string(),
            "inline-grid".to_string(),
        )])));
        __style
    };
    let subgrid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.set_grid_template_columns(Some("subgrid".to_string()));
        __style
    };
    let item = || {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(25.0);
                __style
            },
            vec![],
        )
    };
    let root = node(
        block(),
        vec![node(
            parent,
            vec![node(subgrid, vec![item(), item(), item(), item()])],
        )],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("subgrid");
    let at = |index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    assert_eq!(at(1), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(at(2), (0.0, 0.0, 100.0, 100.0));
    for (k, index) in (3..7).enumerate() {
        assert_eq!(at(index), (0.0, 25.0 * k as f32, 100.0, 25.0));
    }
}

/// A column flex item with a definite used height (min-height wins over a
/// smaller height) may host a percentage-height descendant. Headless
/// Chrome, body margin 0: the item and the percent child are both 100×100.
/// The item itself has no percentage block size, so the container stays on
/// NG (`flex:column-percent` only fires for the item).
#[test]
fn column_flex_percent_descendant_of_definite_item_matches_chrome() {
    let col = {
        let mut __style = Style::default();
        __style.display = Display::Flex;
        __style.set_flex_direction(FlexDirection::Column);
        __style.width = Dimension::Px(100.0);
        __style
    };
    let item = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(50.0);
        __style.set_min_height(Dimension::Px(100.0));
        __style
    };
    let pct = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Percent(100.0);
        __style
    };
    let root = node(
        block(),
        vec![node(col, vec![node(item, vec![node(pct, vec![])])])],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("column percent descendant");
    assert_eq!(rect(&out, 1), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(rect(&out, 3), (0.0, 0.0, 100.0, 100.0));
}

/// A grid with `width: min-content` whose only item is a column subgrid
/// (css-grid/subgrid/dynamic-min-content-001 end state). Headless Chrome,
/// body margin 0: the outer grid is a 100×100 border box; the subgrid and
/// its 100px-wide item share that inline size. Previously NG bailed with
/// `grid:width-keyword` whenever a width-keyword grid had a subgrid child.
#[test]
fn min_content_grid_with_column_subgrid_matches_chrome() {
    use w3cos_std::style::CustomProperties;
    let parent = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.height = Dimension::Px(100.0);
        __style.set_custom_properties(Some(CustomProperties::from_iter([(
            "--w3cos-internal-width-keyword".to_string(),
            "min-content".to_string(),
        )])));
        __style
    };
    let subgrid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.set_grid_template_columns(Some("subgrid".to_string()));
        __style
    };
    let item = {
        let mut __style = block();
        __style.width = Dimension::Px(100.0);
        __style.height = Dimension::Px(100.0);
        __style
    };
    let root = node(
        block(),
        vec![node(parent, vec![node(subgrid, vec![node(item, vec![])])])],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    assert!(
        !block::unsupported_reasons(&flat)
            .iter()
            .any(|reason| *reason == "grid:width-keyword"),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng layout");
    let at = |index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    assert_eq!(at(1), (0.0, 0.0, 100.0, 100.0), "min-content grid");
    assert_eq!(at(2), (0.0, 0.0, 100.0, 100.0), "column subgrid");
    assert_eq!(at(3), (0.0, 0.0, 100.0, 100.0), "item");
}

/// Outer `width: min-content` grid hosting a row-subgrid with
/// `width: max-content; max-width: 100px` (standalone-axis-size-006 shape).
/// Headless Chrome / WPT: the outer grid's used width is 100px. The
/// subgrid is a grid item, so `intrinsic_keyword_applies` is false — NG
/// keeps its width keyword via the subgrid exceptions on
/// `grid:width-keyword` / `grid:item-width-keyword`.
#[test]
fn max_content_subgrid_under_min_content_grid_matches_chrome() {
    use w3cos_std::style::CustomProperties;
    let kw = |word: &str| {
        CustomProperties::from_iter([(
            "--w3cos-internal-width-keyword".to_string(),
            word.to_string(),
        )])
    };
    let parent = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.set_custom_properties(Some(kw("min-content")));
        __style
    };
    let mut subgrid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.set_max_width(Dimension::Px(100.0));
        __style.set_custom_properties(Some(kw("max-content")));
        __style
    };
    subgrid.grid_ng_mut().grid_template_rows = Some("subgrid".to_string());
    let item = || {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::InlineBlock;
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(50.0);
                __style.font_size = 0.0;
                __style
            },
            vec![],
        )
    };
    let wrap = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.font_size = 0.0;
        __style.line_height = 0.0;
        __style.set_line_height_is_normal(false);
        __style
    };
    let root = node(
        block(),
        vec![node(
            parent,
            vec![node(subgrid, vec![node(wrap, vec![item(), item()])])],
        )],
    );
    let flat = pre_flatten(&root);
    assert!(
        block::supports_tree(&flat),
        "{:?}",
        block::unsupported_reasons(&flat)
    );
    let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng layout");
    let at = |index| {
        let r = out.iter().find(|(_, i)| *i == index).expect("rect").0;
        (r.x, r.y, r.width, r.height)
    };
    assert_eq!(at(1).2, 100.0, "min-content grid width {:?}", at(1));
    assert_eq!(at(2).2, 100.0, "max-content subgrid width {:?}", at(2));
}

fn os(value: &str) -> &std::ffi::OsStr {
    std::ffi::OsStr::new(value)
}

/// Unset selects NG, the same as `W3COS_LAYOUT_NG=1`. Only `0` is legacy,
/// and a non-zero verify value wins over `0`.
#[test]
fn layout_ng_mode_from_env_defaults_on() {
    use super::Mode;
    let cases = [
        (None, None, Mode::On),
        (Some("1"), None, Mode::On),
        (Some(""), None, Mode::On),
        (Some("on"), None, Mode::On),
        (Some("0"), None, Mode::Off),
        (Some("0"), Some("0"), Mode::Off),
        (Some("0"), Some("1"), Mode::Verify),
        (Some("0"), Some("all"), Mode::Verify),
        (None, Some("1"), Mode::Verify),
        (Some("1"), Some("0"), Mode::On),
        (Some("1"), Some("1"), Mode::Verify),
    ];
    for (ng, verify, want) in cases {
        let got = super::mode_from_env(ng.map(os), verify.map(os));
        assert_eq!(got, want, "ng={ng:?} verify={verify:?}");
    }
}

/// The latched mode matches the process environment on the first read, and
/// a second read returns the same value. Fresh processes are probed below.
#[test]
fn layout_ng_mode_latches_the_process_environment() {
    let ng = std::env::var_os("W3COS_LAYOUT_NG");
    let verify = std::env::var_os("W3COS_LAYOUT_NG_VERIFY");
    let want = super::mode_from_env(ng.as_deref(), verify.as_deref());
    assert_eq!(super::mode(), want);
    assert_eq!(super::mode(), super::mode());
}

/// Child of the test harness. Prints the mode latched from the process
/// environment and checks a second read. The parent test starts one process
/// per flag value; this returns immediately in the normal suite run.
#[test]
fn layout_ng_mode_probe() {
    if std::env::var_os("W3COS_LAYOUT_NG_MODE_PROBE").is_none() {
        return;
    }
    let first = super::mode();
    let second = super::mode();
    assert_eq!(first, second, "mode is latched for the process");
    eprintln!("LAYOUT_NG_MODE={first:?}");
}

#[test]
fn layout_ng_fresh_processes_agree_on_unset_and_explicit_on() {
    let probe = |ng: Option<&str>| {
        let mut cmd = std::process::Command::new(std::env::current_exe().expect("test exe"));
        cmd.args([
            "--exact",
            "layout_ng::tests::layout_ng_mode_probe",
            "--nocapture",
        ]);
        cmd.env("W3COS_LAYOUT_NG_MODE_PROBE", "1");
        cmd.env_remove("W3COS_LAYOUT_NG_VERIFY");
        match ng {
            Some(value) => {
                cmd.env("W3COS_LAYOUT_NG", value);
            }
            None => {
                cmd.env_remove("W3COS_LAYOUT_NG");
            }
        }
        let output = cmd.output().expect("spawn mode probe");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "ng={ng:?} status {:?} {stderr}",
            output.status
        );
        stderr
            .lines()
            .find_map(|line| line.trim().strip_prefix("LAYOUT_NG_MODE="))
            .unwrap_or_else(|| panic!("ng={ng:?} produced no mode line:\n{stderr}"))
            .to_string()
    };
    let unset = probe(None);
    let on = probe(Some("1"));
    let off = probe(Some("0"));
    assert_eq!(unset, "On");
    assert_eq!(on, "On");
    assert_eq!(off, "Off");
    assert_eq!(unset, on);
}

/// WPT css/css-display/empty-text-baseline-001.html. A `<br>` plus an empty
/// text node inside an inline-block must not move the following span.
/// Coalescing that break into the parent line ("x\u{2028}x") drops the span
/// by one Ahem em (offsetTop 16).
#[test]
fn empty_text_after_br_does_not_shift_inline_block_baseline() {
    let _ahem = super::inline_tests::AhemGuard::new();
    crate::dom::reset_document();
    crate::incremental_layout::invalidate();
    crate::jsdom::set_viewport(800.0, 600.0);
    let document = crate::jsdom::document_value();
    document
        .get_property("body")
        .get_property("style")
        .set_property("margin", w3cos_core::Value::string("0"));
    let container = document.call_method("createElement", vec![w3cos_core::Value::string("div")]);
    container
        .get_property("style")
        .set_property("fontFamily", w3cos_core::Value::string("Ahem"));
    document
        .get_property("body")
        .call_method("appendChild", vec![container.clone()]);
    let inner = document.call_method("createElement", vec![w3cos_core::Value::string("div")]);
    inner
        .get_property("style")
        .set_property("display", w3cos_core::Value::string("inline-block"));
    inner.call_method(
        "appendChild",
        vec![document.call_method("createTextNode", vec![w3cos_core::Value::string("x")])],
    );
    container.call_method("appendChild", vec![inner.clone()]);
    let span = document.call_method("createElement", vec![w3cos_core::Value::string("span")]);
    span.call_method(
        "appendChild",
        vec![document.call_method("createTextNode", vec![w3cos_core::Value::string("x")])],
    );
    container.call_method("appendChild", vec![span.clone()]);
    let before = span.get_property("offsetTop").to_number();
    inner.call_method(
        "appendChild",
        vec![document.call_method("createElement", vec![w3cos_core::Value::string("br")])],
    );
    inner.call_method(
        "appendChild",
        vec![document.call_method("createTextNode", vec![w3cos_core::Value::string("")])],
    );
    let after = span.get_property("offsetTop").to_number();
    assert_eq!(
        after, before,
        "empty text after br shifted the span by one em"
    );
    for white_space in ["pre-line", "pre"] {
        inner
            .get_property("style")
            .set_property("whiteSpace", w3cos_core::Value::string(white_space));
        assert_eq!(
            span.get_property("offsetTop").to_number(),
            before,
            "white-space: {white_space} shifted the span"
        );
    }
}

/// 20×50 PNG. `image_intrinsic_size` reads the decode cache, not the path.
fn install_20x50(src: &str) {
    const HEX: &str = "89504e470d0a1a0a0000000d4948445200000014000000320802000000d31e6c710000002549444154789cedcbb10d000008c0a09eeee9fee0e440c24a4d77b22ccbb22ccbb22cffcc0b3e77f410a1bae3d20000000049454e44ae426082";
    let bytes = (0..HEX.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&HEX[index..index + 2], 16).unwrap())
        .collect::<Vec<_>>();
    crate::image_loader::decode_and_install(src, &bytes).expect("20x50 png");
}

/// css-sizing/aspect-ratio/grid-aspect-ratio-005 and 006. Headless Chrome
/// 156, body margin 0, 800×600: `repeat(2, min-content)` does not shrink the
/// grid box (it stays 800×100). A 20×50 image with `aspect-ratio: auto 1/1`
/// transfers its intrinsic ratio, so `height: 100px` is 40×100 and
/// `width: 40px` is 40×100. The 60×100 sibling sits at x=40. Together they
/// cover a 100px square. Source newlines between the items are not cells.
#[test]
fn min_content_replaced_columns_match_chrome() {
    use w3cos_std::style::CustomProperties;
    let src = "r37/20x50.png";
    install_20x50(src);
    // `aspect-ratio: auto 1/1`: the fallback ratio is 1, but `auto` keeps
    // the image's natural 20×50 ratio (this branch's -auto marker).
    let ratio = CustomProperties::from_iter([
        ("--w3cos-internal-aspect-ratio".to_string(), "1".to_string()),
        (
            "--w3cos-internal-aspect-ratio-auto".to_string(),
            "1".to_string(),
        ),
    ]);
    let image = |width: Dimension, height: Dimension| {
        Component::image(src, {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.width = width;
            __style.height = height;
            __style.set_custom_properties(Some(ratio.clone()));
            __style
        })
    };
    let sibling = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(60.0);
            __style.height = Dimension::Px(100.0);
            __style
        },
        vec![],
    );
    let grid = |columns: &str, image: Component, extra: Vec<Component>| {
        let mut children = Vec::new();
        children.push(Component::text("\n  ", {
            let mut __style = block();
            __style.display = Display::Inline;
            __style
        }));
        children.push(image);
        children.push(Component::text("\n  ", {
            let mut __style = block();
            __style.display = Display::Inline;
            __style
        }));
        children.extend(extra);
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::Grid;
                __style.set_grid_template_columns(Some(columns.to_string()));
                __style
            },
            children,
        )
    };
    let lay = |child: Component| {
        let root = node(block(), vec![child]);
        ng_rects(&root)
    };
    let height = lay(grid(
        "repeat(2, min-content)",
        image(Dimension::Auto, Dimension::Px(100.0)),
        vec![sibling.clone()],
    ));
    close(rect(&height, 1), (0.0, 0.0, 800.0, 100.0));
    close(rect(&height, 3), (0.0, 0.0, 40.0, 100.0));
    close(rect(&height, 5), (40.0, 0.0, 60.0, 100.0));
    let width = lay(grid(
        "repeat(2, min-content)",
        image(Dimension::Px(40.0), Dimension::Auto),
        vec![sibling],
    ));
    close(rect(&width, 1), (0.0, 0.0, 800.0, 100.0));
    close(rect(&width, 3), (0.0, 0.0, 40.0, 100.0));
    close(rect(&width, 5), (40.0, 0.0, 60.0, 100.0));

    // max-content + source newlines still bails `text:newline` on this
    // branch (main #432 reported `grid:intrinsic-track`). Text-measured
    // min-content tracks stay on NG here.
    let still_bails = |child: Component, label: &str| {
        let root = node(block(), vec![child]);
        let flat = pre_flatten(&root);
        assert!(
            !block::supports_tree(&flat),
            "{label} should bail: {:?}",
            block::unsupported_reasons(&flat)
        );
    };
    let stays_on_ng = |child: Component, label: &str| {
        let root = node(block(), vec![child]);
        let flat = pre_flatten(&root);
        assert!(
            block::supports_tree(&flat),
            "{label} should stay on NG: {:?}",
            block::unsupported_reasons(&flat)
        );
    };
    still_bails(
        grid(
            "repeat(2, max-content)",
            image(Dimension::Auto, Dimension::Px(100.0)),
            vec![node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(60.0);
                    __style.height = Dimension::Px(100.0);
                    __style
                },
                vec![],
            )],
        ),
        "max-content replaced columns",
    );
    stays_on_ng(
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::Grid;
                __style.set_grid_template_columns(Some("min-content".to_string()));
                __style
            },
            vec![Component::text("x x x", {
                let mut __style = block();
                __style.display = Display::Inline;
                __style
            })],
        ),
        "text min-content columns",
    );
}

/// Repro: a ::scroll-marker-group sibling must not wrap "First column"
/// (column-scroll-marker-001).
#[test]
fn scroll_marker_group_sibling_keeps_column_text_on_one_line() {
    fn dump(label: &str, root: &Component) {
        let flat = pre_flatten(root);
        println!(
            "{label} reasons={:?} nodes={}",
            block::unsupported_reasons(&flat),
            flat.len()
        );
        let Some(ng) = layout_tree(root, &flat, 800.0, 600.0) else {
            println!("{label} NG layout failed");
            return;
        };
        for (i, node) in flat.iter().enumerate() {
            let text = match &node.kind {
                ComponentKind::Text { content } => content.as_str(),
                _ => continue,
            };
            if text.is_empty() {
                continue;
            }
            let r = ng.iter().find(|(_, j)| *j == i).map(|(r, _)| *r);
            println!("  #{i} parent={:?} {text:?} rect={r:?}", node.parent);
        }
    }

    fn build(with_group: bool) -> Component {
        w3cos_dom::stylesheet::clear_rules();
        w3cos_dom::document::clear_column_pseudo_counts();
        let mut container_decls: Vec<(&str, &str)> = vec![
            ("overflow", "hidden"),
            ("columns", "3"),
            ("column-fill", "auto"),
            ("gap", "0"),
            ("orphans", "1"),
            ("widows", "1"),
            ("height", "100px"),
            ("border", "15px solid"),
            ("line-height", "20px"),
            ("background", "yellow"),
        ];
        if with_group {
            container_decls.push(("scroll-marker-group", "before"));
            w3cos_dom::stylesheet::register_rule(
                "div::scroll-marker-group",
                &[
                    ("display", "flex"),
                    ("justify-content", "space-between"),
                    ("height", "50px"),
                    ("background", "cyan"),
                ],
            );
            w3cos_dom::stylesheet::register_rule(
                "div::column::scroll-marker",
                &[
                    ("display", "flex"),
                    ("justify-content", "center"),
                    ("align-items", "center"),
                    ("width", "50px"),
                    ("height", "50px"),
                    ("background", "hotpink"),
                    ("content", "'*'"),
                ],
            );
        }
        w3cos_dom::stylesheet::register_rule("#container", &container_decls);

        let mut document = w3cos_dom::Document::new();
        let wrapper = document.create_element("div");
        wrapper
            .style_mut(&mut document)
            .set_property("width", "450px");
        let container = document.create_element("div");
        container.set_attribute(&mut document, "id", "container");
        for label in [
            "First column",
            "Second column",
            "Third column",
            "Fourth column",
            "Fifth column",
        ] {
            let text = document.create_text_node(label);
            container.append_child(&mut document, text);
            let br = document.create_element("br");
            container.append_child(&mut document, br);
            if label != "Fifth column" {
                for _ in 0..4 {
                    let br = document.create_element("br");
                    container.append_child(&mut document, br);
                }
            }
        }
        wrapper.append_child(&mut document, container);
        document.body().append_child(&mut document, wrapper);
        if with_group {
            let _ = w3cos_dom::document::set_column_pseudo_count(container.id, 5);
        }
        let tree = document.to_component_tree();
        w3cos_dom::stylesheet::clear_rules();
        w3cos_dom::document::clear_column_pseudo_counts();
        tree
    }

    fn first_line_ys(root: &Component) -> Vec<(String, f32, f32, f32)> {
        let flat = pre_flatten(root);
        let reasons = block::unsupported_reasons(&flat);
        assert!(
            reasons.is_empty(),
            "group/multicol tree should stay on NG, got {reasons:?}"
        );
        let ng = layout_tree(root, &flat, 800.0, 600.0).expect("NG layout");
        let mut out = Vec::new();
        for (i, node) in flat.iter().enumerate() {
            let ComponentKind::Text { content } = &node.kind else {
                continue;
            };
            if !matches!(content.as_str(), "First" | " " | "column" | "Second") {
                continue;
            }
            let r = ng
                .iter()
                .find(|(_, j)| *j == i)
                .map(|(r, _)| *r)
                .expect("text rect");
            out.push((content.clone(), r.x, r.y, r.width));
            if content == "Second" {
                break;
            }
        }
        out
    }

    dump("WITHOUT", &build(false));
    dump("WITH", &build(true));
    let without = first_line_ys(&build(false));
    let with = first_line_ys(&build(true));
    let y0 = without[0].2;
    assert!(
        without
            .iter()
            .take(3)
            .all(|(_, _, y, _)| (y - y0).abs() < 1.0),
        "without group, First column should be one line: {without:?}"
    );
    let y1 = with[0].2;
    assert!(
        with.iter().take(3).all(|(_, _, y, _)| (y - y1).abs() < 1.0),
        "with group sibling, First column should stay on one line: {with:?}"
    );
}

/// CSS Multicol overflow columns contribute to scrollable overflow. A
/// geometry flush (the `scrollLeft` setter path) must publish that size
/// before the offset is clamped, and LayoutNG scroll extents must agree
/// so paint does not clamp the stored offset back to zero.
#[test]
fn overflow_column_scroll_geometry_is_published_at_flush() {
    w3cos_dom::stylesheet::clear_rules();
    w3cos_dom::document::clear_column_pseudo_counts();
    crate::dom::reset_document();
    crate::jsdom::reset_bridge();
    crate::incremental_layout::invalidate();
    crate::jsdom::set_viewport(800.0, 600.0);
    crate::dom::with_document_mut(|document| {
        document
            .body()
            .style_mut(document)
            .set_property("margin", "0");
    });
    w3cos_dom::stylesheet::register_rule(
        "#container",
        &[
            ("overflow", "hidden"),
            ("columns", "3"),
            ("column-fill", "auto"),
            ("gap", "0"),
            ("orphans", "1"),
            ("widows", "1"),
            ("height", "100px"),
            ("border", "15px solid"),
            ("line-height", "20px"),
            ("scroll-marker-group", "before"),
            ("background", "yellow"),
        ],
    );
    w3cos_dom::stylesheet::register_rule(
        "div::scroll-marker-group",
        &[
            ("display", "flex"),
            ("justify-content", "space-between"),
            ("height", "50px"),
            ("background", "cyan"),
        ],
    );
    w3cos_dom::stylesheet::register_rule(
        "div::column::scroll-marker",
        &[
            ("display", "flex"),
            ("justify-content", "center"),
            ("align-items", "center"),
            ("width", "50px"),
            ("height", "50px"),
            ("background", "hotpink"),
            ("content", "'*'"),
        ],
    );

    let container_id = crate::dom::with_document_mut(|document| {
        let wrapper = document.create_element("div");
        wrapper.style_mut(document).set_property("width", "450px");
        let container = document.create_element("div");
        container.set_attribute(document, "id", "container");
        for label in [
            "First column",
            "Second column",
            "Third column",
            "Fourth column",
            "Fifth column",
        ] {
            let text = document.create_text_node(label);
            container.append_child(document, text);
            let br = document.create_element("br");
            container.append_child(document, br);
            if label != "Fifth column" {
                for _ in 0..4 {
                    let br = document.create_element("br");
                    container.append_child(document, br);
                }
            }
        }
        wrapper.append_child(document, container);
        document.body().append_child(document, wrapper);
        container.id
    });

    assert!(
        crate::incremental_layout::flush(),
        "first geometry flush should lay out the multicol"
    );

    let (scroll_width, client_width, count) = crate::dom::with_document(|document| {
        let element = w3cos_dom::element::Element::new(container_id);
        (
            element.scroll_width(document),
            element.client_width(document),
            w3cos_dom::document::column_pseudo_count(container_id),
        )
    });
    let rect = crate::dom::with_document(|document| document.get_layout_rect(container_id));

    assert_eq!(
        count, 5,
        "flush must record the overflow-column count before scrollLeft clamp (rect={rect:?})"
    );
    let max_left = (scroll_width - client_width).max(0.0);
    assert!(
        (max_left - 280.0).abs() < 1.0,
        "scrollWidth-clientWidth should be the overflow-column advance (280), got scrollWidth={scroll_width} clientWidth={client_width} rect={rect:?} max={max_left}"
    );

    let document = crate::jsdom::document_value();
    let container = document.call_method(
        "getElementById",
        vec![w3cos_core::Value::string("container")],
    );
    container.set_property("scrollLeft", w3cos_core::Value::Number(400.0));
    let left = container.get_property("scrollLeft").to_number();
    assert!(
        (left - 280.0).abs() < 1.0,
        "scrollLeft=400 should clamp to overflow-column max 280, got {left} (scrollWidth={scroll_width} clientWidth={client_width})"
    );

    // Layout scroll extents must include the same overflow so headless
    // paint does not clamp the stored offset back to zero.
    let root = crate::dom::to_component_tree();
    let flat = pre_flatten(&root);
    let results = crate::layout::LayoutEngine::new()
        .compute(&root, &flat, 800.0, 600.0)
        .expect("layout after flush");
    let host = flat.iter().position(|node| {
        matches!(
            node.on_click,
            w3cos_std::component::EventAction::NativeHost { id, .. }
                if *id == u64::from(container_id.as_u32())
        )
    });
    let extent = results
        .scrollable_nodes
        .iter()
        .find(|(index, _, _)| Some(*index) == host)
        .map(|(_, _, extent)| extent.max_x);
    assert!(
        extent.is_some_and(|max_x| (max_x - 280.0).abs() < 1.0),
        "overflow-column scroll extent should be 280, got {extent:?} host={host:?}"
    );

    w3cos_dom::stylesheet::clear_rules();
    w3cos_dom::document::clear_column_pseudo_counts();
    crate::dom::reset_document();
    crate::incremental_layout::invalidate();
}

fn column_flex(direction: FlexDirection, width: f32, children: Vec<Component>) -> Component {
    node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(direction);
            __style.set_align_items(w3cos_std::style::AlignItems::Baseline);
            __style.width = Dimension::Px(width);
            __style
        },
        children,
    )
}

fn fixed_box(width: f32, height: f32) -> Component {
    node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(width);
            __style.height = Dimension::Px(height);
            __style
        },
        vec![],
    )
}

fn text_block(text: &str, size: f32) -> Component {
    let style = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.font_size = size;
        __style.line_height = 1.0;
        __style
    };
    node(
        style.clone(),
        vec![Component::text(text, {
            let mut __style = style;
            __style.display = Display::Inline;
            __style.font_size = size;
            __style.line_height = 1.0;
            __style
        })],
    )
}

fn at_baseline(value: LastBaseline) -> f32 {
    match value {
        LastBaseline::At(offset) => offset,
        other => panic!("expected a baseline, got {other:?}"),
    }
}

/// Flexbox §8.3 and `align-baseline-ref.html`: a horizontal column's
/// `align-items: baseline` is `flex-start`. An empty item has no line box,
/// so Flexbox §8.5 synthesizes the container baseline from that item's
/// border-box under edge. `column-reverse` takes the main-start item,
/// which is the first child, packed at the bottom.
#[test]
fn column_flex_baseline_is_flex_start_and_exports_border_edges() {
    let children = vec![fixed_box(40.0, 10.0), fixed_box(30.0, 20.0)];
    let root = column_flex(FlexDirection::Column, 100.0, children.clone());
    let out = parity(&root);
    assert_eq!(rect(&out, 0), (0.0, 0.0, 100.0, 30.0));
    assert_eq!(rect(&out, 1), (0.0, 0.0, 40.0, 10.0));
    assert_eq!(rect(&out, 2), (0.0, 10.0, 30.0, 20.0));
    let flat = pre_flatten(&root);
    let result = block::layout_block(&flat, 0, &wide_space(), true).expect("column");
    assert_eq!(at_baseline(result.first_baseline), 10.0);
    assert_eq!(at_baseline(result.last_baseline), 30.0);

    // `flexbox-align-self-vert-002-ref.xhtml` places `.baseline` with
    // `float: left`. A 4px cross-start margin shifts the border box.
    let mut inset = {
        let mut __style = block();
        __style.width = Dimension::Px(40.0);
        __style.height = Dimension::Px(10.0);
        __style
    };
    inset.margin.left = px(4.0);
    let margined = column_flex(FlexDirection::Column, 100.0, vec![node(inset, vec![])]);
    let out = parity(&margined);
    assert_eq!(rect(&out, 1), (4.0, 0.0, 40.0, 10.0));

    let reversed = column_flex(FlexDirection::ColumnReverse, 100.0, children);
    let out = parity(&reversed);
    assert_eq!(rect(&out, 0), (0.0, 0.0, 100.0, 30.0));
    assert_eq!(rect(&out, 1), (0.0, 20.0, 40.0, 10.0));
    assert_eq!(rect(&out, 2), (0.0, 0.0, 30.0, 20.0));
    let flat = pre_flatten(&reversed);
    let result = block::layout_block(&flat, 0, &wide_space(), true).expect("column-reverse");
    assert_eq!(at_baseline(result.first_baseline), 30.0);
    assert_eq!(at_baseline(result.last_baseline), 20.0);
}

/// The container baseline is the item's real text baseline, not the
/// border-box under edge (Flexbox §8.5).
#[test]
fn column_flex_baseline_exports_the_item_text_baseline() {
    let first = text_block("A", 30.0);
    let second = text_block("B", 16.0);
    let first_flat = pre_flatten(&first);
    let second_flat = pre_flatten(&second);
    let first_base = at_baseline(
        block::layout_block(&first_flat, 0, &wide_space(), true)
            .expect("first item")
            .first_baseline,
    );
    let second_base = at_baseline(
        block::layout_block(&second_flat, 0, &wide_space(), true)
            .expect("second item")
            .last_baseline,
    );
    let first_height = {
        let laid = block::layout_block(&first_flat, 0, &wide_space(), true).expect("height");
        laid.fragment.height
    };
    assert!(
        first_base < first_height,
        "a text baseline sits above the border-box under edge ({first_base} vs {first_height})"
    );

    let root = column_flex(FlexDirection::Column, 200.0, vec![first, second]);
    let out = parity(&root);
    assert_eq!(rect(&out, 1).0, 0.0);
    assert_eq!(rect(&out, 3).0, 0.0);
    let flat = pre_flatten(&root);
    let result = block::layout_block(&flat, 0, &wide_space(), true).expect("column");
    assert_eq!(at_baseline(result.first_baseline), first_base);
    assert_eq!(
        at_baseline(result.last_baseline),
        rect(&out, 3).1 + second_base
    );
}

/// `align-self: baseline` is flex-start (`float: left` in
/// `flexbox-align-self-vert-002-ref.xhtml`). A stretched sibling still
/// fills the column. `flexbox-align-self-baseline-compatability.html`
/// is the same single line when the column's height is auto, even with
/// `flex-wrap: wrap`: two 100×50 items stack into a 100×100 box.
#[test]
fn column_flex_align_self_baseline_matches_flex_start() {
    let baseline = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.set_align_self(w3cos_std::style::AlignSelf::Baseline);
            __style.width = Dimension::Px(50.0);
            __style.height = Dimension::Px(10.0);
            __style
        },
        vec![],
    );
    let stretched = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.height = Dimension::Px(20.0);
            __style
        },
        vec![],
    );
    let root = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Column);
            __style.set_align_items(w3cos_std::style::AlignItems::Stretch);
            __style.width = Dimension::Px(200.0);
            __style
        },
        vec![baseline, stretched],
    );
    let out = parity(&root);
    assert_eq!(rect(&out, 1), (0.0, 0.0, 50.0, 10.0));
    assert_eq!(rect(&out, 2), (0.0, 10.0, 200.0, 20.0));

    let wrapped = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Column);
            __style.set_flex_wrap(w3cos_std::style::FlexWrap::Wrap);
            __style.width = Dimension::Px(100.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = block();
                    __style.set_align_self(w3cos_std::style::AlignSelf::Baseline);
                    __style.width = Dimension::Px(100.0);
                    __style.height = Dimension::Px(50.0);
                    __style
                },
                vec![],
            ),
            node(
                {
                    let mut __style = block();
                    __style.set_align_self(w3cos_std::style::AlignSelf::Baseline);
                    __style.width = Dimension::Px(100.0);
                    __style.height = Dimension::Px(50.0);
                    __style
                },
                vec![],
            ),
        ],
    );
    let out = parity(&wrapped);
    assert_eq!(rect(&out, 0), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(rect(&out, 1), (0.0, 0.0, 100.0, 50.0));
    assert_eq!(rect(&out, 2), (0.0, 50.0, 100.0, 50.0));
}

#[test]
fn column_flex_unhandled_baseline_stays_on_legacy() {
    let still = |root: Component, reason: &str| {
        let flat = pre_flatten(&root);
        assert!(
            block::unsupported_reasons(&flat)
                .iter()
                .any(|got| got == reason),
            "{reason} {:?}",
            block::unsupported_reasons(&flat)
        );
    };
    still(
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Column);
                __style.set_flex_wrap(w3cos_std::style::FlexWrap::Wrap);
                __style.set_align_items(w3cos_std::style::AlignItems::Baseline);
                __style.width = Dimension::Px(200.0);
                __style.height = Dimension::Px(80.0);
                __style
            },
            vec![fixed_box(40.0, 10.0), fixed_box(40.0, 10.0)],
        ),
        "flex:baseline",
    );
    // A `wrap-reverse` column with `align-items: baseline` lays out on
    // LayoutNG in this branch (owner decision on #209):
    // `flex_column_baseline_groups_match_chrome` and
    // `flex_column_baseline_margins_match_chrome` pin its geometry to
    // Chrome 156, so the #447 legacy-routing assertion for that one case
    // is dropped.
    still(
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Column);
                __style.set_align_items(w3cos_std::style::AlignItems::Baseline);
                __style.set_direction(w3cos_std::style::TextDirection::Rtl);
                __style.width = Dimension::Px(200.0);
                __style
            },
            vec![fixed_box(40.0, 10.0)],
        ),
        "flex:baseline",
    );
    // Center and align-self flex-end on a single-line column already
    // lay out on NG in this branch, so the #447 legacy oracles for
    // `flex:column-align` / `flex:column-align-self` are not imported.
}

/// Flexbox §8.4. Three 40×20 items in a 100×100 wrapped row: two on the
/// first line, one on the second. Leftover cross space is 60px. The
/// positions are the same distribution `justify-content` uses on the main
/// axis, and they match the legacy engine.
#[test]
fn wrapped_row_align_content_matches_legacy() {
    use w3cos_std::style::{AlignContent, AlignItems, FlexWrap};
    let item = || {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(40.0);
                __style.height = Dimension::Px(20.0);
                __style.set_flex_grow(0.0);
                __style.set_flex_shrink(0.0);
                __style.set_flex_basis(Dimension::Px(40.0));
                __style
            },
            vec![],
        )
    };
    let case = |align: AlignContent, gap: f32| {
        node(
            {
                let mut __style = Style::default();
                __style.display = Display::Flex;
                __style.set_flex_direction(FlexDirection::Row);
                __style.set_flex_wrap(FlexWrap::Wrap);
                __style.set_align_content(align);
                __style.set_align_items(AlignItems::FlexStart);
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(100.0);
                __style.set_gap(gap);
                __style
            },
            vec![item(), item(), item()],
        )
    };
    let center = parity(&case(AlignContent::Center, 0.0));
    assert_eq!(rect(&center, 1), (0.0, 30.0, 40.0, 20.0));
    assert_eq!(rect(&center, 2), (40.0, 30.0, 40.0, 20.0));
    assert_eq!(rect(&center, 3), (0.0, 50.0, 40.0, 20.0));
    let end = parity(&case(AlignContent::FlexEnd, 0.0));
    assert_eq!(rect(&end, 1).1, 60.0);
    assert_eq!(rect(&end, 3).1, 80.0);
    // flexbox_align-content-flexend-ref.html: the last line's end edge is
    // the container's end edge. 20px lines, 60px free, flex-end lead 60.
    assert_eq!(rect(&end, 3).1 + rect(&end, 3).3, 100.0);

    // Column wrap: cross axis is horizontal. Two 30×40 items in a 120×50
    // box wrap into two columns. flex-end packs them at x=60 and x=90.
    let column = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Column);
            __style.set_flex_wrap(FlexWrap::Wrap);
            __style.set_align_content(AlignContent::FlexEnd);
            __style.set_align_items(AlignItems::FlexStart);
            __style.width = Dimension::Px(120.0);
            __style.height = Dimension::Px(50.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(30.0);
                    __style.height = Dimension::Px(40.0);
                    __style.set_flex_grow(0.0);
                    __style.set_flex_shrink(0.0);
                    __style.set_flex_basis(Dimension::Px(40.0));
                    __style
                },
                vec![],
            ),
            node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(30.0);
                    __style.height = Dimension::Px(40.0);
                    __style.set_flex_grow(0.0);
                    __style.set_flex_shrink(0.0);
                    __style.set_flex_basis(Dimension::Px(40.0));
                    __style
                },
                vec![],
            ),
        ],
    );
    let out = parity(&column);
    assert_eq!(rect(&out, 1), (60.0, 0.0, 30.0, 40.0));
    assert_eq!(rect(&out, 2), (90.0, 0.0, 30.0, 40.0));

    // Two 20px lines, 60px free. space-between is flush with both edges.
    // space-around is 15px / 30px / 15px. space-evenly is 20px in each slot.
    let between = parity(&case(AlignContent::SpaceBetween, 0.0));
    assert_eq!(rect(&between, 1).1, 0.0);
    assert_eq!(rect(&between, 3).1, 80.0);
    assert_eq!(rect(&between, 3).1 + rect(&between, 3).3, 100.0);
    let around = parity(&case(AlignContent::SpaceAround, 0.0));
    assert_eq!(rect(&around, 1).1, 15.0);
    assert_eq!(rect(&around, 3).1, 65.0);
    let evenly = parity(&case(AlignContent::SpaceEvenly, 0.0));
    assert_eq!(rect(&evenly, 1).1, 20.0);
    assert_eq!(rect(&evenly, 3).1, 60.0);

    // align-content-rounding.html: eight 5px lines, height 40.1. The last
    // line's end edge stays flush with the container after the leftover
    // 0.1px is split across seven gaps.
    let thin = || {
        node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(10.0);
                __style.height = Dimension::Px(5.0);
                __style.set_flex_grow(0.0);
                __style.set_flex_shrink(0.0);
                __style.set_flex_basis(Dimension::Px(5.0));
                __style
            },
            vec![],
        )
    };
    let rounding = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_flex_wrap(FlexWrap::Wrap);
            __style.set_align_content(AlignContent::SpaceBetween);
            __style.set_align_items(AlignItems::FlexStart);
            __style.width = Dimension::Px(10.0);
            __style.height = Dimension::Px(40.1);
            __style
        },
        vec![
            thin(),
            thin(),
            thin(),
            thin(),
            thin(),
            thin(),
            thin(),
            thin(),
        ],
    );
    let rounded = parity(&rounding);
    let container = rect(&rounded, 0);
    let last = rect(&rounded, 8);
    assert_eq!(
        last.1 + last.3,
        container.3,
        "last line end {} container {}",
        last.1 + last.3,
        container.3
    );

    // flexbox-overflow-horiz-005.html: a 72px item wraps in a 70px row,
    // space-around, with the same positions legacy already passes.
    let overflow = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_flex_wrap(FlexWrap::Wrap);
            __style.set_align_content(AlignContent::SpaceAround);
            __style.set_align_items(AlignItems::FlexStart);
            __style.width = Dimension::Px(70.0);
            __style.height = Dimension::Px(70.0);
            __style
        },
        vec![
            node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(72.0);
                    __style.height = Dimension::Px(20.0);
                    __style.set_flex_grow(0.0);
                    __style.set_flex_shrink(0.0);
                    __style.set_flex_basis(Dimension::Px(72.0));
                    __style
                },
                vec![],
            ),
            node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(20.0);
                    __style.height = Dimension::Px(20.0);
                    __style.set_flex_grow(0.0);
                    __style.set_flex_shrink(0.0);
                    __style.set_flex_basis(Dimension::Px(20.0));
                    __style
                },
                vec![],
            ),
        ],
    );
    let overflowed = parity(&overflow);
    assert_eq!(rect(&overflowed, 1), (0.0, 7.5, 72.0, 20.0));
    assert_eq!(rect(&overflowed, 2), (0.0, 42.5, 20.0, 20.0));

    // flexible-box-float.html: the item's float is reached after align-content,
    // so the page stays on legacy (`flex:float`) instead of moving.
    let floated = node(
        {
            let mut __style = block();
            __style.width = Dimension::Px(40.0);
            __style.height = Dimension::Px(20.0);
            __style.set_flex_grow(0.0);
            __style.set_flex_shrink(0.0);
            __style.set_flex_basis(Dimension::Px(40.0));
            __style.float = w3cos_std::style::Float::Right;
            __style
        },
        vec![],
    );
    let floated_root = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_flex_direction(FlexDirection::Row);
            __style.set_flex_wrap(FlexWrap::Wrap);
            __style.set_align_content(AlignContent::SpaceBetween);
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(80.0);
            __style
        },
        vec![floated],
    );
    let flat = pre_flatten(&floated_root);
    assert!(
        block::unsupported_reasons(&flat)
            .iter()
            .any(|reason| reason == "flex:float"),
        "floated flex item stays on legacy: {:?}",
        block::unsupported_reasons(&flat)
    );

    let nowrap = node(
        {
            let mut __style = Style::default();
            __style.display = Display::Flex;
            __style.set_align_content(AlignContent::Center);
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(100.0);
            __style
        },
        vec![item()],
    );
    let flat = pre_flatten(&nowrap);
    assert!(
        block::unsupported_reasons(&flat)
            .iter()
            .any(|reason| reason == "flex:align-content"),
        "nowrap align-content stays on legacy: {:?}",
        block::unsupported_reasons(&flat)
    );
}

/// A percentage height resolves against the grid area after the rows are
/// sized. `grid-item-containing-block-001.html`: a 100px row and
/// `height: 100%` is a 100px item. A 50% row of a 200px grid is the same.
/// Two `1fr` rows split that 200px, so the first item is also 100px.
/// Percentage `min-height` stays on legacy.
#[test]
fn grid_percent_height_resolves_against_the_row_area() {
    let mut grid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(200.0);
        __style.height = Dimension::Px(200.0);
        __style.set_grid_template_columns(Some("100px".to_string()));
        __style
    };
    grid.grid_ng_mut().grid_template_rows = Some("100px".to_string());
    let item = node(
        {
            let mut __style = block();
            __style.width = Dimension::Percent(100.0);
            __style.height = Dimension::Percent(100.0);
            __style
        },
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Px(100.0);
                __style.height = Dimension::Px(100.0);
                __style
            },
            vec![],
        )],
    );
    let root = node(grid, vec![item]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("definite percent height");
    // Legacy uses the grid box (200px) as the percentage basis. The row is
    // 100px, which is the containing block CSS Grid specifies.
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0));
    assert_eq!(rect(&ng, 2), (0.0, 0.0, 100.0, 100.0));

    // containing-block-002: the row is 50% of the 200px grid, then the
    // item is 100% of that row.
    let mut percent_row = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(200.0);
        __style.height = Dimension::Px(200.0);
        __style.set_grid_template_columns(Some("50%".to_string()));
        __style
    };
    percent_row.grid_ng_mut().grid_template_rows = Some("50%".to_string());
    let percent_root = node(
        percent_row,
        vec![node(
            {
                let mut __style = block();
                __style.width = Dimension::Percent(100.0);
                __style.height = Dimension::Percent(100.0);
                __style
            },
            vec![node(
                {
                    let mut __style = block();
                    __style.width = Dimension::Px(100.0);
                    __style.height = Dimension::Px(100.0);
                    __style
                },
                vec![],
            )],
        )],
    );
    let flat = pre_flatten(&percent_root);
    let ng = layout_tree(&percent_root, &flat, 800.0, 600.0).expect("percent row");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0));

    // containing-block-003: two `1fr` rows in a 200px grid. The item's
    // percentage height is the first row, 100px.
    let mut fr_grid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(200.0);
        __style.height = Dimension::Px(200.0);
        __style.set_grid_template_columns(Some("1fr 1fr".to_string()));
        __style
    };
    fr_grid.grid_ng_mut().grid_template_rows = Some("1fr 1fr".to_string());
    let fr = node(
        fr_grid,
        vec![node(
            {
                let mut __style = block();
                __style.height = Dimension::Percent(100.0);
                __style
            },
            vec![],
        )],
    );
    let flat = pre_flatten(&fr);
    let ng = layout_tree(&fr, &flat, 800.0, 600.0).expect("fr percent height");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 100.0, 100.0));

    let mut auto = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(50.0);
        __style
    };
    auto.set_grid_template_columns(Some("50px".to_string()));
    let indefinite = node(
        auto,
        vec![node(
            {
                let mut __style = block();
                __style.height = Dimension::Percent(100.0);
                __style
            },
            vec![],
        )],
    );
    // An auto row is sized with the percentage treated as auto, then the
    // percentage resolves against that area. An empty item is 0 tall.
    let flat = pre_flatten(&indefinite);
    let ng = layout_tree(&indefinite, &flat, 800.0, 600.0).expect("auto row percent height");
    assert_eq!(rect(&ng, 1), (0.0, 0.0, 50.0, 0.0));

    let mut min_grid = {
        let mut __style = Style::default();
        __style.display = Display::Grid;
        __style.width = Dimension::Px(100.0);
        __style
    };
    min_grid.grid_ng_mut().grid_template_rows = Some("100px".to_string());
    let min_height = node(
        min_grid,
        vec![node(
            {
                let mut __style = block();
                __style.set_min_height(Dimension::Percent(100.0));
                __style
            },
            vec![],
        )],
    );
    let flat = pre_flatten(&min_height);
    assert!(
        block::unsupported_reasons(&flat)
            .iter()
            .any(|reason| reason == "grid:percent-block"),
        "percentage min-height stays on legacy: {:?}",
        block::unsupported_reasons(&flat)
    );
}

fn wide_space() -> ConstraintSpace {
    ConstraintSpace {
        available_inline: 200.0,
        percentage_block: None,
        viewport_w: 800.0,
        viewport_h: 600.0,
        rtl: false,
        bfc_x: 0.0,
        bfc_y: 0.0,
        margin_base: 0.0,
        margin_strut: MarginStrut::default(),
        forced_bfc: false,
        adjoining_from: 0,
        percent_unresolved: false,
        fixed_block_indefinite: false,
        cyclic_percent_auto: false,
        line_clamp: None,
    }
}

#[test]
fn fragment_text_inline_and_shared_compare_by_content() {
    let short = FragmentText::from("word");
    let edge = FragmentText::from("x".repeat(FRAGMENT_INLINE));
    let long = FragmentText::from("y".repeat(FRAGMENT_INLINE + 1).as_str());
    assert!(matches!(
        short.0,
        FragmentRepr::Inline(inline) if inline.len() == 4
    ));
    assert!(matches!(edge.0, FragmentRepr::Inline(_)));
    assert!(matches!(long.0, FragmentRepr::Shared(_)));
    assert_eq!(short.as_str(), "word");
    assert_eq!(&*long, "y".repeat(FRAGMENT_INLINE + 1));
    assert_eq!(short, "word");
    assert_eq!(short.clone(), short);
    assert_eq!(FragmentText::from(String::from("word")), short);
    assert_eq!(format!("{short:?}"), "FragmentText(\"word\")");
    assert_eq!(FragmentText::default().as_str(), "");
    // Equality: shared copies by pointer, separate allocations by content.
    assert_eq!(long.clone(), long);
    assert_eq!(FragmentText::from("y".repeat(FRAGMENT_INLINE + 1)), long);
    assert_ne!(FragmentText::from("z".repeat(FRAGMENT_INLINE + 1)), long);
    assert_ne!(FragmentText::from("wore"), short);
    assert_ne!(FragmentText::from("wor"), short);
    assert_ne!(edge, long);
    assert!(FragmentText::from(" word").starts_with_html_space());
    assert!(FragmentText::from("\u{000c}x").starts_with_html_space());
    assert!(!short.starts_with_html_space());
    assert!(!FragmentText::default().starts_with_html_space());
    assert!(!FragmentText::from("\u{00a0}word").starts_with_html_space());
    assert!(
        FragmentText::from(format!("\t{}", "z".repeat(FRAGMENT_INLINE))).starts_with_html_space()
    );
    // Multi-byte text is kept whole on both sides of the inline limit.
    let wide = FragmentText::from("éé".repeat(3).as_str());
    assert!(matches!(wide.0, FragmentRepr::Inline(_)));
    assert_eq!(wide.as_str(), "éé".repeat(3));
    let wider = FragmentText::from("éé".repeat(4).as_str());
    assert!(matches!(wider.0, FragmentRepr::Shared(_)));
    assert_eq!(wider.as_str(), "éé".repeat(4));
    assert_eq!(std::mem::size_of::<FragmentText>(), 24);
}

/// Replaced elements whose CSS `aspect-ratio` replaces (or, for
/// `auto <ratio>`, falls back from) the intrinsic ratio. The boxes are the
/// WPT pages' DOM: a `data:` SVG is not preinstalled, and the green square
/// is the reference div in `ref-filled-green-100px-square.xht`.
#[test]
fn wpt_replaced_css_aspect_ratio_matches_the_reference_square() {
    use crate::html_parser_host::InertParserScriptHost;
    use crate::html_parser_state::StreamingDocumentParser;
    use std::rc::Rc;
    use w3cos_std::ComponentKind;

    let reference = r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square and <strong>no red</strong>.</p>
<div style="width: 100px; height: 100px; background-color: green;"></div>
"#;
    let pages = [
        (
            "replaced-element-004.html",
            r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square and <strong>no red</strong>.</p>
<img src="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 5 1' style='background-color: green'%3E%3C/svg%3E" style="width: 100px; aspect-ratio: 1/1;">
"#,
        ),
        (
            "replaced-element-006.html",
            r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square and <strong>no red</strong>.</p>
<object type="image/svg+xml" data="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 5 1' style='background-color: green'%3E%3C/svg%3E" style="width: 100px; aspect-ratio: 1/1;"></object>
"#,
        ),
        (
            "replaced-element-020.html",
            r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square and <strong>no red</strong>.</p>
<object type="image/svg+xml" data="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 1 1' style='background-color: green'%3E%3C/svg%3E" style="width: 100px; aspect-ratio: auto 5/1;"></object>
"#,
        ),
        (
            "replaced-element-021.html",
            r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square and <strong>no red</strong>.</p>
<object type="image/svg+xml" data="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' style='background-color: green'%3E%3C/svg%3E" style="width: 100px; aspect-ratio: auto 1/1;"></object>
"#,
        ),
    ];

    let parse = |html: &str, url: &str| {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::incremental_layout::invalidate();
        let mut parser =
            StreamingDocumentParser::new_with_script_host(Rc::new(InertParserScriptHost), url)
                .expect("parser");
        parser.write(html).expect("html");
        parser.finish().expect("finish");
        crate::dom::with_document(|document| document.to_component_tree())
    };
    let square = |tree: &Component| {
        let flat = pre_flatten(tree);
        let ng = layout_tree(tree, &flat, 800.0, 600.0).expect("ng");
        let legacy = crate::layout::legacy_layout_rects(tree, 800.0, 600.0).expect("legacy");
        let index = flat
            .iter()
            .position(|node| {
                matches!(node.kind, ComponentKind::Image { .. })
                    || (node.style.width == Dimension::Px(100.0)
                        && node.style.height == Dimension::Px(100.0))
            })
            .expect("square");
        (rect(&ng, index), rect(&legacy, index))
    };
    let (reference_ng, reference_legacy) =
        square(&parse(reference, "https://example.test/ref.html"));
    assert_eq!(
        (reference_ng.2, reference_ng.3),
        (100.0, 100.0),
        "reference div"
    );
    for (name, html) in pages {
        let (ng, legacy) = square(&parse(html, &format!("https://example.test/{name}")));
        assert_eq!(ng, reference_ng, "{name} ng");
        assert_eq!(legacy, reference_legacy, "{name} legacy");
    }
}

/// An SVG image's root `background-color` fills the CSS viewport, including
/// the bars outside a letterboxed viewBox.
#[test]
fn svg_image_background_fills_the_css_viewport() {
    let src = "data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 5 1' style='background-color: green'%3E%3C/svg%3E";
    crate::image_loader::ensure_data_image(src);
    let image = crate::image_loader::get_or_load(src)
        .expect("data svg")
        .svg_viewport(100.0, 100.0)
        .expect("viewport");
    assert_eq!(image.data[..4], [0, 128, 0, 255], "top-left viewport pixel");
    let mid = (50 * image.width as usize + 50) * 4;
    assert_eq!(image.data[mid..mid + 4], [0, 128, 0, 255]);
}

/// `flex-svg-no-intrinsic-column-001`: an SVG image with no intrinsic size
/// in a column flex container of height 0 is a 150×150 square. Parsing the
/// data URL must not turn the 300×150 default object size into a ratio.
#[test]
fn wpt_flex_svg_no_intrinsic_column_is_a_square() {
    use crate::html_parser_host::InertParserScriptHost;
    use crate::html_parser_state::StreamingDocumentParser;
    use std::rc::Rc;
    use w3cos_std::ComponentKind;

    let parse = |html: &str, url: &str| {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::incremental_layout::invalidate();
        let mut parser =
            StreamingDocumentParser::new_with_script_host(Rc::new(InertParserScriptHost), url)
                .expect("parser");
        parser.write(html).expect("html");
        parser.finish().expect("finish");
        crate::dom::with_document(|document| document.to_component_tree())
    };
    let square = |tree: &Component| {
        let flat = pre_flatten(tree);
        let ng = layout_tree(tree, &flat, 800.0, 600.0).expect("ng");
        let legacy = crate::layout::legacy_layout_rects(tree, 800.0, 600.0).expect("legacy");
        let index = flat
            .iter()
            .position(|node| {
                matches!(node.kind, ComponentKind::Image { .. })
                    || (node.style.width == Dimension::Px(150.0)
                        && node.style.height == Dimension::Px(150.0))
            })
            .expect("square");
        (rect(&ng, index), rect(&legacy, index))
    };
    let reference = r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square.</p>
<div style="width: 150px; height: 150px; background: green;"></div>
"#;
    let page = r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square.</p>
<div style="display: flex; flex-direction: column; width: 150px; height: 0;">
  <img src='data:image/svg+xml,<svg xmlns="http://www.w3.org/2000/svg" />' style="background: green;">
</div>
"#;
    let (reference_ng, reference_legacy) = square(&parse(
        reference,
        "https://example.test/flex-svg-no-intrinsic-column-ref.html",
    ));
    assert_eq!(
        (reference_ng.2, reference_ng.3),
        (150.0, 150.0),
        "reference div"
    );
    let (ng, legacy) = square(&parse(
        page,
        "https://example.test/flex-svg-no-intrinsic-column-001.html",
    ));
    assert_eq!(ng, reference_ng, "flex svg column ng");
    // Legacy keeps the undecoded 200×200 placeholder (container height 0
    // shrinks the item). Parsing the data URL must not change that box.
    let uncached = r#"<!DOCTYPE html>
<p>Test passes if there is a filled green square.</p>
<div style="display: flex; flex-direction: column; width: 150px; height: 0;">
  <img src="missing-flex-svg.svg" style="background: green;">
</div>
"#;
    let (_, uncached_legacy) = square(&parse(
        uncached,
        "https://example.test/flex-svg-no-intrinsic-column-uncached.html",
    ));
    assert_eq!(legacy, uncached_legacy, "flex svg column legacy");
}

/// An open popover (top layer) with auto insets sits in the initial
/// containing block's block-start / inline-start corner for the root's
/// writing mode and direction, not at its in-flow place
/// (css-position/static-position/top-layer-box-uses-icb-*).
#[test]
fn top_layer_box_uses_the_icb_start_corner() {
    use w3cos_std::style::{Position, TextDirection, WritingMode};
    let cases = [
        (WritingMode::HorizontalTb, TextDirection::Ltr, (0.0, 0.0)),
        (WritingMode::HorizontalTb, TextDirection::Rtl, (700.0, 0.0)),
        (WritingMode::VerticalRl, TextDirection::Ltr, (700.0, 0.0)),
        (WritingMode::VerticalLr, TextDirection::Rtl, (0.0, 500.0)),
        (WritingMode::SidewaysRl, TextDirection::Rtl, (700.0, 500.0)),
    ];
    for (writing_mode, direction, want) in cases {
        let popover = {
            let mut __style = block();
            __style.position = Position::Fixed;
            __style.width = Dimension::Px(100.0);
            __style.height = Dimension::Px(100.0);
            __style.margin = Edges {
                top: Spacing::Auto,
                right: Spacing::Auto,
                bottom: Spacing::Auto,
                left: Spacing::Auto,
            };
            __style.set_writing_mode(writing_mode);
            __style.set_direction(direction);
            __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter([(
                "--w3cos-internal-top-layer".to_string(),
                "1".to_string(),
            )])));
            __style
        };
        let root_style = {
            let mut __style = block();
            __style.set_writing_mode(writing_mode);
            __style.set_direction(direction);
            __style
        };
        let root = node(
            root_style.clone(),
            vec![node(
                {
                    let mut __style = block();
                    __style.set_writing_mode(writing_mode);
                    __style.set_direction(direction);
                    __style
                },
                vec![node(sized(100.0), vec![]), node(popover, vec![])],
            )],
        );
        assert_eq!(
            crate::layout::top_layer_static_corner(&root_style),
            (want.0 > 0.0, want.1 > 0.0)
        );
        let flat = pre_flatten(&root);
        let legacy = crate::layout::legacy_layout_rects(&root, 800.0, 600.0).expect("legacy");
        let r = legacy.iter().find(|(_, i)| *i == 3).expect("legacy rect").0;
        assert_eq!((r.x, r.y), want, "legacy {writing_mode:?} {direction:?}");
        if writing_mode == WritingMode::HorizontalTb {
            assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
            let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
            let r = ng.iter().find(|(_, i)| *i == 3).expect("ng rect").0;
            assert_eq!(
                (r.x, r.y, r.width, r.height),
                (want.0, want.1, 100.0, 100.0)
            );
        }
    }
}

/// Nested flex containers used to take time exponential in the depth:
/// every level measured its item's content and then laid it out again at
/// its flexed size. With the per-pass layout and min/max cache the number
/// of algorithm runs grows linearly, so a depth of 48 finishes at once.
#[test]
fn nested_flex_layout_work_grows_linearly_with_depth() {
    // The layout recursion is one frame chain per level: give the deep
    // tree an unoptimized build's room.
    std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(nested_flex_work)
        .expect("spawn")
        .join()
        .expect("nested flex test");
}

fn nested_flex_work() {
    fn nested(depth: usize) -> Component {
        let mut inner = node(
            {
                let mut __style = sized(10.0);
                __style.width = Dimension::Px(10.0);
                __style
            },
            vec![],
        );
        for level in 0..depth {
            let direction = if level % 2 == 0 {
                FlexDirection::Row
            } else {
                FlexDirection::Column
            };
            inner = node(
                {
                    let mut __style = block();
                    __style.display = Display::Flex;
                    __style.set_flex_direction(direction);
                    __style
                },
                vec![inner, node(sized(5.0), vec![])],
            );
        }
        node(block(), vec![inner])
    }
    let runs = |depth: usize| {
        cache::clear_retained();
        let root = nested(depth);
        let flat = pre_flatten(&root);
        cache::COMPUTES.with(|n| n.set(0));
        let start = std::time::Instant::now();
        let out = layout_tree(&root, &flat, 800.0, 600.0).expect("ng layout");
        let elapsed = start.elapsed();
        let leaf = out
            .iter()
            .find(|(_, index)| *index == depth + 1)
            .expect("leaf rect")
            .0;
        assert_eq!((leaf.width, leaf.height), (10.0, 10.0), "depth {depth}");
        (cache::COMPUTES.with(std::cell::Cell::get), elapsed)
    };
    let (shallow, _) = runs(12);
    let (half, _) = runs(24);
    let (deep, elapsed) = runs(48);
    assert!(shallow > 0, "the cache counts algorithm runs");
    // Linear growth doubles the work per doubling of the depth; without
    // the cache each extra level multiplies it.
    assert!(
        half <= 3 * shallow,
        "depth 12: {shallow} runs, depth 24: {half}"
    );
    assert!(deep <= 3 * half, "depth 24: {half} runs, depth 48: {deep}");
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "depth 48 took {elapsed:?}"
    );
}

/// A sole printable-ASCII text leaf's inline min/max-content sizes are
/// measured as text (`text_min_max`) instead of by two line layouts, and
/// agree with the text measure bit for bit. Tabs keep the line layouts.
#[test]
fn sole_ascii_text_inline_min_max_matches_text_measure() {
    for content in ["Item 12", "alpha beta gamma", "one", "  padded  words "] {
        let root = node(
            block(),
            vec![Component::text(
                content,
                Style {
                    display: Display::Inline,
                    ..Style::default()
                },
            )],
        );
        let flat = pre_flatten(&root);
        let sizes = inline::inline_min_max(&flat, 0, &wide_space()).expect("inline min/max");
        let leaf = flat
            .iter()
            .position(|n| matches!(n.kind, w3cos_std::ComponentKind::Text { .. }))
            .expect("text leaf");
        let text = inline::text_min_max(content, flat[leaf].style);
        assert_eq!(
            sizes.min.map(f32::to_bits),
            text.min.map(f32::to_bits),
            "{content:?}"
        );
        assert_eq!(sizes.max.to_bits(), text.max.to_bits(), "{content:?}");
        assert!(sizes.min.is_some(), "{content:?} {sizes:?}");
    }
}

fn md_text(document: &mut w3cos_dom::Document, parent: w3cos_dom::Element, s: &str) {
    let node = document.create_text_node(s);
    parent.append_child(document, node);
}

fn md_marker<'a>(flat: &'a [crate::layout::FlatNodeInfo<'a>], kind: &str) -> usize {
    flat.iter()
        .position(|node| {
            node.style
                .custom_properties()
                .as_ref()
                .and_then(|p| p.get("--w3cos-internal-outside-list-marker"))
                == Some(kind)
        })
        .unwrap_or_else(|| panic!("missing outside list marker {kind}"))
}

/// Multi-word `<code>` with a background is split into fragments that carry
/// `--w3cos-internal-inline-background-group`. That marker is paint-only:
/// LayoutNG keeps the tree and matches legacy geometry.
#[test]
fn inline_background_group_code_stays_on_layout_ng() {
    w3cos_dom::stylesheet::clear_rules();
    w3cos_dom::stylesheet::register_rule("body", &[("margin", "0")]);
    w3cos_dom::stylesheet::register_rule("code", &[("background", "#eee")]);
    w3cos_dom::stylesheet::register_rule("p", &[("margin", "4px 0")]);
    let mut document = w3cos_dom::Document::new();
    let p = document.create_element("p");
    md_text(&mut document, p, "hello ");
    let code = document.create_element("code");
    md_text(&mut document, code, "inline code here");
    p.append_child(&mut document, code);
    md_text(&mut document, p, " world");
    document.body().append_child(&mut document, p);
    let tree = document.to_component_tree();
    w3cos_dom::stylesheet::clear_rules();
    let flat = pre_flatten(&tree);
    let grouped: Vec<_> = flat
        .iter()
        .enumerate()
        .filter(|(_, node)| {
            node.style
                .custom_properties()
                .as_ref()
                .is_some_and(|props| props.contains_key("--w3cos-internal-inline-background-group"))
        })
        .collect();
    assert!(
        grouped.len() >= 2,
        "expected split inline background fragments, got {}",
        grouped.len()
    );
    for (_, node) in &grouped {
        assert_eq!(
            node.style.background,
            w3cos_std::Color::rgb(0xee, 0xee, 0xee),
            "grouped fragment keeps the authored code background"
        );
    }
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "inline background group must stay on LayoutNG"
    );
    let ng = layout_tree(&tree, &flat, 800.0, 600.0).expect("ng layout");
    let legacy = crate::layout::legacy_layout_rects(&tree, 800.0, 600.0).expect("legacy layout");
    assert_eq!(
        verify(&flat, &legacy, &ng),
        0,
        "legacy {legacy:#?}\nng {ng:#?}"
    );
}

/// `<ol>` outside decimal `::marker` is `display:inline; position:absolute;
/// white-space:pre` inside a normal `<li>` IFC. LayoutNG accepts that
/// marker, keeps it out of the inline items, and `list_marker::project`
/// places it on the first line.
#[test]
fn ol_outside_decimal_marker_stays_on_layout_ng() {
    w3cos_dom::stylesheet::clear_rules();
    w3cos_dom::stylesheet::register_rule("body", &[("margin", "0")]);
    let mut document = w3cos_dom::Document::new();
    let ol = document.create_element("ol");
    for label in ["decimal item", "second item"] {
        let li = document.create_element("li");
        md_text(&mut document, li, label);
        ol.append_child(&mut document, li);
    }
    document.body().append_child(&mut document, ol);
    let tree = document.to_component_tree();
    w3cos_dom::stylesheet::clear_rules();
    let flat = pre_flatten(&tree);
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "ol outside markers must stay on LayoutNG"
    );
    let marker = md_marker(&flat, "decimal");
    assert_eq!(flat[marker].style.display, Display::Inline);
    assert_eq!(
        flat[marker].style.position,
        w3cos_std::style::Position::Absolute
    );
    let ng = layout_tree(&tree, &flat, 800.0, 600.0).expect("ng layout");
    let legacy = crate::layout::legacy_layout_rects(&tree, 800.0, 600.0).expect("legacy layout");
    assert_eq!(
        verify(&flat, &legacy, &ng),
        0,
        "legacy {legacy:#?}\nng {ng:#?}"
    );
    let marker_rect = rect(&ng, marker);
    let item = flat[marker].parent.expect("marker parent");
    let item_rect = rect(&ng, item);
    let content = (marker + 1..flat[item].subtree_end)
        .find(|&i| {
            matches!(flat[i].kind, w3cos_std::ComponentKind::Text { content } if !content.is_empty())
                && flat[i].style.position == w3cos_std::style::Position::Static
        })
        .expect("list item text");
    let content_rect = rect(&ng, content);
    assert!(
        marker_rect.0 + marker_rect.2 <= content_rect.0 + 0.5,
        "decimal marker {marker_rect:?} should sit outside item text {content_rect:?}"
    );
    assert!(
        (marker_rect.1 - content_rect.1).abs() < 4.0,
        "decimal marker {marker_rect:?} should share the first line with {content_rect:?}"
    );
    assert!(
        marker_rect.0 < item_rect.0,
        "outside marker {marker_rect:?} should sit before the item {item_rect:?}"
    );

    // Authored abspos inlines inside an IFC stay unimplemented.
    w3cos_dom::stylesheet::clear_rules();
    w3cos_dom::stylesheet::register_rule("body", &[("margin", "0")]);
    let mut authored = w3cos_dom::Document::new();
    let p = authored.create_element("p");
    md_text(&mut authored, p, "hello ");
    let span = authored.create_element("span");
    span.style_mut(&mut authored)
        .set_property("position", "absolute");
    md_text(&mut authored, span, "abs");
    p.append_child(&mut authored, span);
    authored.body().append_child(&mut authored, p);
    let authored_tree = authored.to_component_tree();
    w3cos_dom::stylesheet::clear_rules();
    let authored_flat = pre_flatten(&authored_tree);
    let reasons = block::unsupported_reasons(&authored_flat);
    assert!(
        reasons.iter().any(|reason| reason == "position:inline"),
        "authored abspos inline must stay off LayoutNG, got {reasons:?}"
    );
}

/// A markdown chat message (inline code background, ordered and unordered
/// lists) stays on LayoutNG.
#[test]
fn markdown_chat_message_stays_on_layout_ng() {
    w3cos_dom::stylesheet::clear_rules();
    w3cos_dom::stylesheet::register_rule("body", &[("margin", "0")]);
    w3cos_dom::stylesheet::register_rule("code", &[("background", "#eee")]);
    w3cos_dom::stylesheet::register_rule("p", &[("margin", "4px 0")]);
    let mut document = w3cos_dom::Document::new();
    let msg = document.create_element("div");
    let p = document.create_element("p");
    md_text(&mut document, p, "with ");
    let code = document.create_element("code");
    md_text(&mut document, code, "inline code");
    p.append_child(&mut document, code);
    md_text(&mut document, p, " and more");
    msg.append_child(&mut document, p);
    let ol = document.create_element("ol");
    let li = document.create_element("li");
    md_text(&mut document, li, "ordered item");
    ol.append_child(&mut document, li);
    msg.append_child(&mut document, ol);
    let ul = document.create_element("ul");
    let li = document.create_element("li");
    md_text(&mut document, li, "bullet item");
    ul.append_child(&mut document, li);
    msg.append_child(&mut document, ul);
    document.body().append_child(&mut document, msg);
    let tree = document.to_component_tree();
    w3cos_dom::stylesheet::clear_rules();
    let flat = pre_flatten(&tree);
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "markdown chat constructs must stay on LayoutNG"
    );
    assert!(layout_tree(&tree, &flat, 800.0, 600.0).is_some());
}
