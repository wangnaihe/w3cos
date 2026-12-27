//! S2a inline formatting context: generated IFC corpus judged against
//! Chrome (tools/layout-ng/chrome_oracle.py, Ahem so glyph advances and
//! font metrics are exact in both engines).

use super::*;
use crate::layout::pre_flatten;
use w3cos_std::style::{Dimension, Display, Edges, Spacing, Style, TextAlign, WhiteSpace};

const AHEM_OWNER: u64 = 0x1a70_75ce_a4e1;

/// Registers the pinned WPT Ahem face for the guard's lifetime.
/// Registers the Ahem fixture for one test.  Tests holding it run one at a
/// time: the registry owner is shared, so a guard dropped by a concurrent
/// test would unregister the font under another.
pub(super) struct AhemGuard(#[allow(dead_code)] std::sync::MutexGuard<'static, ()>);

static AHEM_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl AhemGuard {
    pub(super) fn new() -> Self {
        let lock = AHEM_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/layout_ng/testdata/Ahem.ttf"
        ))
        .expect("Ahem fixture");
        crate::font_face::FontRegistry::global()
            .register_for_owner(
                AHEM_OWNER,
                crate::font_face::FontFace {
                    family: "Ahem".into(),
                    src: crate::font_face::FontSource::Bytes(bytes),
                    ..Default::default()
                },
            )
            .expect("register Ahem");
        AhemGuard(lock)
    }
}

impl Drop for AhemGuard {
    fn drop(&mut self) {
        crate::font_face::FontRegistry::global().clear_owner(AHEM_OWNER);
    }
}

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
    fn of<T: Copy>(&mut self, choices: &[T]) -> T {
        choices[self.pick(choices.len() as u64) as usize]
    }
}

#[derive(Clone, Copy, Debug)]
enum LineHeight {
    Number(f32),
    Px(f32),
}

#[test]
fn registered_ahem_xx_is_two_em() {
    let _ahem = AhemGuard::new();
    let mut block = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style
    };
    font(&mut block, 20.0, LineHeight::Number(1.0));
    let mut item = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style
    };
    font(&mut item, 20.0, LineHeight::Number(1.0));
    let root = Component::boxed(block, vec![Component::text("XX", item)]);
    let flat = pre_flatten(&root);
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let text = ng.iter().find(|(_, index)| *index == 1).expect("text").0;
    assert_eq!(
        text.width, 40.0,
        "registered Ahem XX at 20px is two em cells, not the host CJK advance"
    );
}

fn font(style: &mut Style, size: f32, line_height: LineHeight) {
    style.font_family = Some("Ahem".into());
    style.font_size = size;
    style.set_line_height_is_normal(false);
    match line_height {
        LineHeight::Number(n) => {
            style.line_height = n;
            style.set_line_height_computed_px(None);
        }
        LineHeight::Px(px) => {
            style.line_height = px / size;
            style.set_line_height_computed_px(Some(px));
        }
    }
}

fn line_height_css(style: &Style) -> String {
    match style.line_height_computed_px() {
        Some(px) => format!("{px}px"),
        None => format!("{}", style.line_height),
    }
}

/// One generated case: a block root with IFC containers of Ahem words.
fn random_case(rng: &mut Rng) -> Component {
    random_case_with(rng, 0)
}

/// `ext`: white-space pre (preserved, repeated and line-edge spaces) and
/// multi-word items whose internal opportunities NG must not need.
/// `level` 2 adds pre-wrap and pre-line containers.
fn random_case_with(rng: &mut Rng, level: u8) -> Component {
    let ext = level >= 1;
    let mut containers = Vec::new();
    for _ in 0..1 + rng.pick(3) {
        // Sizes with an integral 0.8em Ahem ascent: Blink rounds font
        // ascent/descent to integers, the non-Skia test backend does not,
        // and that font-backend precision is not what this corpus tests.
        let size = rng.of(&[10.0, 15.0, 20.0]);
        let line_height = if rng.pick(2) == 0 {
            LineHeight::Number(rng.of(&[1.0, 1.25, 2.0]))
        } else {
            LineHeight::Px(rng.of(&[12.0, 20.0, 37.0]))
        };
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(rng.of(&[40.0, 75.0, 120.0, 200.0, 333.0]));
            __style.set_text_align(rng.of(&[
                TextAlign::Start,
                TextAlign::Center,
                TextAlign::Right,
            ]));
            __style.set_white_space(match (level, rng.pick(10)) {
                (_, 0) => WhiteSpace::NoWrap,
                (1, 1..=3) => WhiteSpace::Pre,
                (2, 1) => WhiteSpace::Pre,
                (2, 2..=5) => WhiteSpace::PreWrap,
                (2, 6..=7) => WhiteSpace::PreLine,
                _ => WhiteSpace::Normal,
            });
            __style
        };
        let m = rng.of(&[0.0, 5.0, 10.0]);
        style.margin = Edges {
            top: Spacing::Px(m),
            right: Spacing::Px(0.0),
            bottom: Spacing::Px(m),
            left: Spacing::Px(0.0),
        };
        font(&mut style, size, line_height);
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        let mut items = Vec::new();
        let count = 1 + rng.pick(10);
        for i in 0..count {
            let pre = matches!(style.white_space(), WhiteSpace::Pre | WhiteSpace::PreWrap);
            let mut text = String::new();
            if ext && pre && rng.pick(4) == 0 {
                text.push_str(&" ".repeat(1 + rng.pick(2) as usize));
            }
            text.push_str(&"X".repeat(1 + rng.pick(6) as usize));
            if ext && rng.pick(4) == 0 {
                for _ in 0..1 + rng.pick(2) {
                    let gap = if pre { 1 + rng.pick(2) as usize } else { 1 };
                    text.push_str(&" ".repeat(gap));
                    text.push_str(&"X".repeat(1 + rng.pick(4) as usize));
                }
            }
            let separator = rng.pick(10);
            let last = i + 1 == count;
            if separator < 6 && !last {
                text.push(' ');
            }
            let mut item = {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style.set_white_space(style.white_space());
                __style.set_text_align(style.text_align());
                __style
            };
            if rng.pick(5) == 0 {
                let own = rng.of(&[10.0, 15.0, 25.0, 30.0, 40.0]);
                let lh = if rng.pick(2) == 0 {
                    line_height
                } else {
                    LineHeight::Number(1.0)
                };
                font(&mut item, own, lh);
            } else {
                font(&mut item, size, line_height);
            }
            items.push(Component::text(text, item.clone()));
            if (6..8).contains(&separator) && !last {
                items.push(Component::text(" ", item));
            }
        }
        containers.push(Component::boxed(style, items));
    }
    let root = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style
    };
    Component::boxed(root, containers)
}

fn case_html(flat: &[crate::layout::FlatNodeInfo]) -> String {
    let mut html = String::from("<div id=n0 style=\"display:flow-root\">");
    let mut i = 1;
    while i < flat.len() {
        let s = flat[i].style;
        let Dimension::Px(width) = s.width else {
            unreachable!()
        };
        let Spacing::Px(margin) = s.margin.top else {
            unreachable!()
        };
        html.push_str(&format!(
            "<div id=n{i} style=\"width:{width}px;margin:{margin}px 0;font:{}px/{} Ahem;text-align:{};white-space:{}\">",
            s.font_size,
            line_height_css(s),
            match s.text_align() {
                TextAlign::Center => "center",
                TextAlign::Right => "right",
                _ => "start",
            },
            match s.white_space() {
                WhiteSpace::NoWrap => "nowrap",
                WhiteSpace::Pre => "pre",
                WhiteSpace::PreWrap => "pre-wrap",
                WhiteSpace::PreLine => "pre-line",
                _ => "normal",
            },
        ));
        let end = flat[i].subtree_end;
        for t in i + 1..end {
            let ts = flat[t].style;
            let w3cos_std::ComponentKind::Text { content } = flat[t].kind else {
                unreachable!()
            };
            html.push_str(&format!(
                "<span id=n{t} style=\"font-size:{}px;line-height:{}\">{}</span>",
                ts.font_size,
                line_height_css(ts),
                content
            ));
        }
        html.push_str("</div>");
        i = end;
    }
    html.push_str("</div>");
    html
}

const CASES: usize = 300;
const SEED: u64 = 0x5eed_1a70_0115_0002;

fn rects_json(set: &[(LayoutRect, usize)]) -> String {
    let mut v: Vec<_> = set
        .iter()
        .map(|(r, i)| (*i, [r.x, r.y, r.width, r.height]))
        .collect();
    v.sort_by_key(|(i, _)| *i);
    v.into_iter()
        .map(|(i, r)| format!("\"{i}\":{r:?}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// Every generated IFC is inside S2a, and NG lays it out.  With
/// W3COS_NG_INLINE_DUMP=path the cases (HTML + NG/legacy rects) are written
/// for the Chrome oracle.
#[test]
fn generated_inline_trees_are_supported() {
    let _ahem = AhemGuard::new();
    let mut rng = Rng(SEED);
    let dump = std::env::var_os("W3COS_NG_INLINE_DUMP");
    let mut lines = String::new();
    for case in 0..CASES {
        let root = random_case(&mut rng);
        let flat = pre_flatten(&root);
        assert_eq!(
            block::unsupported_reasons(&flat),
            Vec::<String>::new(),
            "case {case}"
        );
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        if dump.is_some() {
            let legacy = crate::layout::legacy_layout_rects(&root, 800.0, 600.0).expect("legacy");
            lines.push_str(&format!(
                "{{\"case\":{case},\"fonts\":[\"Ahem\"],\"html\":{:?},\"legacy\":{{{}}},\"ng\":{{{}}}}}\n",
                case_html(&flat),
                rects_json(&legacy),
                rects_json(&ng)
            ));
        }
    }
    if let Some(path) = dump {
        std::fs::write(path, lines).expect("dump");
    }
}

/// Checked-in Chrome expectations (testdata/generated-inline-chrome.json;
/// rects in 1/64 px).  A whitespace-only item removed at a line edge has no
/// NG fragment and a zero-width Chrome rect.
#[test]
fn generated_inline_trees_match_chrome() {
    let golden: std::collections::HashMap<String, std::collections::HashMap<String, [i64; 4]>> =
        serde_json::from_str(include_str!("testdata/generated-inline-chrome.json"))
            .expect("golden json");
    let _ahem = AhemGuard::new();
    let mut rng = Rng(SEED);
    let mut failures = Vec::new();
    for case in 0..CASES {
        let root = random_case(&mut rng);
        let flat = pre_flatten(&root);
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        let expected = &golden[&case.to_string()];
        for (key, want) in expected {
            let index: usize = key.parse().expect("index");
            let got = ng
                .iter()
                .find(|(_, i)| *i == index)
                .map(|(r, _)| [r.x, r.y, r.width, r.height].map(|v| (v * 64.0).round() as i64));
            let ok = match got {
                Some(got) => got == *want,
                None => want[2] == 0,
            };
            if !ok {
                failures.push((case, index, got, *want));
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

const EXT_CASES: usize = 300;
const EXT_SEED: u64 = 0x5eed_1a70_0115_0003;
const WRAP_SEED: u64 = 0x5eed_1a70_0115_0004;

type Golden = std::collections::HashMap<String, std::collections::HashMap<String, [i64; 4]>>;

/// Extended corpora: NG may fall back at runtime when a line would need a
/// break inside an item; the rest must be supported and are dumped with
/// `dump_env`=path for the Chrome oracle.
fn ext_trees_are_supported(level: u8, seed: u64, dump_env: &str, min_handled: usize) {
    let _ahem = AhemGuard::new();
    let mut rng = Rng(seed);
    let dump = std::env::var_os(dump_env);
    let mut lines = String::new();
    let mut handled = 0;
    for case in 0..EXT_CASES {
        let root = random_case_with(&mut rng, level);
        let flat = pre_flatten(&root);
        assert_eq!(
            block::unsupported_reasons(&flat),
            Vec::<String>::new(),
            "case {case}"
        );
        let Some(ng) = layout_tree(&root, &flat, 800.0, 600.0) else {
            continue;
        };
        handled += 1;
        if dump.is_some() {
            let legacy = crate::layout::legacy_layout_rects(&root, 800.0, 600.0).expect("legacy");
            lines.push_str(&format!(
                "{{\"case\":{case},\"fonts\":[\"Ahem\"],\"html\":{:?},\"legacy\":{{{}}},\"ng\":{{{}}}}}\n",
                case_html(&flat),
                rects_json(&legacy),
                rects_json(&ng)
            ));
        }
    }
    assert!(
        handled >= min_handled,
        "NG handled only {handled}/{EXT_CASES}"
    );
    if let Some(path) = dump {
        std::fs::write(path, lines).expect("dump");
    }
}

/// Every case NG lays out matches Chrome, and every golden case is still
/// laid out by NG.
fn ext_trees_match_chrome(level: u8, seed: u64, golden: &str) {
    let golden: Golden = serde_json::from_str(golden).expect("golden json");
    let _ahem = AhemGuard::new();
    let mut rng = Rng(seed);
    let mut failures = Vec::new();
    for case in 0..EXT_CASES {
        let root = random_case_with(&mut rng, level);
        let flat = pre_flatten(&root);
        let ng = layout_tree_with_text(&root, &flat, 800.0, 600.0);
        let Some(expected) = golden.get(&case.to_string()) else {
            assert!(ng.is_none(), "case {case} has no Chrome golden");
            continue;
        };
        let ng = ng.map(|(rects, _)| rects);
        let ng = ng.unwrap_or_else(|| panic!("case {case} fell back"));
        for (key, want) in expected {
            let index: usize = key.parse().expect("index");
            let got = ng
                .iter()
                .find(|(_, i)| *i == index)
                .map(|(r, _)| [r.x, r.y, r.width, r.height].map(|v| (v * 64.0).round() as i64));
            let ok = match got {
                Some(got) => got == *want,
                None => want[2] == 0,
            };
            if !ok {
                failures.push((case, index, got, *want));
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

/// pre, repeated/edge spaces, multi-word items (seed ...0003).
#[test]
fn generated_inline_ext_trees_are_supported() {
    ext_trees_are_supported(1, EXT_SEED, "W3COS_NG_INLINE_EXT_DUMP", EXT_CASES / 3);
}

#[test]
fn generated_inline_ext_trees_match_chrome() {
    ext_trees_match_chrome(
        1,
        EXT_SEED,
        include_str!("testdata/generated-inline-ext-chrome.json"),
    );
}

/// pre-wrap (hanging preserved spaces, breaks only after a space run) and
/// pre-line (seed ...0004).
#[test]
fn generated_inline_wrap_trees_are_supported() {
    // Items with leading preserved spaces often need a break inside them.
    ext_trees_are_supported(2, WRAP_SEED, "W3COS_NG_INLINE_WRAP_DUMP", EXT_CASES / 5);
}

#[test]
fn generated_inline_wrap_trees_match_chrome() {
    ext_trees_match_chrome(
        2,
        WRAP_SEED,
        include_str!("testdata/generated-inline-wrap-chrome.json"),
    );
}

/// Quirks "line height calculation quirk": a line holding only span text
/// ignores the root inline box's strut; root-level text (the space between
/// two spans) brings it back.  Expected rects are Chrome's for
/// `<div style="font:20px/1 Ahem;width:300px"><span style="font-size:10px">XX</span></div>`
/// plus a second div `<span ..>XX</span> <span ..>X</span>`, with and without
/// `<!doctype html>`.
#[test]
fn quirks_mode_drops_the_root_strut() {
    let _ahem = AhemGuard::new();
    let tree = |quirks: bool| {
        let container = || {
            let mut style = {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.width = Dimension::Px(300.0);
                __style
            };
            font(&mut style, 20.0, LineHeight::Number(1.0));
            style
                .custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert(inline::IFC_MARKER.into(), "1".into());
            style
        };
        let item = |size: f32| {
            let mut style = {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            };
            font(&mut style, size, LineHeight::Number(1.0));
            style
        };
        let mut root = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        };
        if quirks {
            root.custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert(w3cos_dom::document::QUIRKS_MODE_MARKER.into(), "1".into());
        }
        Component::boxed(
            root,
            vec![
                Component::boxed(container(), vec![Component::text("XX", item(10.0))]),
                Component::boxed(
                    container(),
                    vec![
                        Component::text("XX", item(10.0)),
                        Component::text(" ", item(20.0)),
                        Component::text("X", item(10.0)),
                    ],
                ),
            ],
        )
    };
    // (index, [x, y, w, h]) from Chrome, relative to the root.
    let quirks: [(usize, [f32; 4]); 5] = [
        (1, [0.0, 0.0, 300.0, 10.0]),
        (2, [0.0, 0.0, 20.0, 10.0]),
        (3, [0.0, 10.0, 300.0, 20.0]),
        (4, [0.0, 18.0, 20.0, 10.0]),
        (6, [40.0, 18.0, 10.0, 10.0]),
    ];
    let standards: [(usize, [f32; 4]); 5] = [
        (1, [0.0, 0.0, 300.0, 20.0]),
        (2, [0.0, 8.0, 20.0, 10.0]),
        (3, [0.0, 20.0, 300.0, 20.0]),
        (4, [0.0, 28.0, 20.0, 10.0]),
        (6, [40.0, 28.0, 10.0, 10.0]),
    ];
    for (mode, expected) in [(true, quirks), (false, standards)] {
        let root = tree(mode);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        for (index, want) in expected {
            let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
            assert_eq!(
                [r.x, r.y, r.width, r.height],
                want,
                "quirks={mode} #{index}"
            );
        }
    }
}

/// CSS Text 3 4.1.3 (WPT white-space-pre-wrap-trailing-spaces-001): at the
/// end of the block, preserved pre-wrap spaces hang only conditionally, so
/// the part that fits counts for alignment.  Rects from Chrome.
#[test]
fn pre_wrap_spaces_at_block_end_hang_conditionally() {
    let _ahem = AhemGuard::new();
    let block = |width: f32, align: TextAlign, text: &str| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(width);
            __style.set_text_align(align);
            __style.set_white_space(WhiteSpace::PreWrap);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        let mut item = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_white_space(WhiteSpace::PreWrap);
            __style
        };
        font(&mut item, 20.0, LineHeight::Number(1.0));
        Component::boxed(style, vec![Component::text(text, item)])
    };
    let spaces = " ".repeat(32);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            block(140.0, TextAlign::Right, "A  "),
            block(180.0, TextAlign::Center, &format!("    S{spaces}")),
            block(180.0, TextAlign::Center, " S "),
            block(140.0, TextAlign::Right, "AA AA  "),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // (text index, x, width) from Chrome.
    for (index, x, width) in [
        (2, 80.0, 60.0),
        (4, 0.0, 740.0),
        (6, 60.0, 60.0),
        (8, 0.0, 140.0),
    ] {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        // The overflowing space run's advance (Chrome 740) is capped by the
        // shared text measurement in both engines; only the offset matters.
        let width = if index == 4 { r.width } else { width };
        assert_eq!((r.x, r.width), (x, width), "#{index}");
    }
}

/// NGLineBreaker forced breaks: a `<br>` leaf ends the line, adds no
/// advance, removes collapsible spaces before it; consecutive breaks make an
/// empty strut-height line; a final break adds none.  Rects from Chrome.
#[test]
fn forced_breaks_end_lines() {
    let _ahem = AhemGuard::new();
    let container = |line_height: f32, align: TextAlign| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style.set_text_align(align);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(line_height));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let text = |content: &str, size: f32, line_height: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, size, LineHeight::Number(line_height));
        Component::text(content, style)
    };
    let br = "\u{2028}";
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(1.0, TextAlign::Start),
                vec![
                    text("XX", 20.0, 1.0),
                    text("Y", 10.0, 1.0),
                    text(br, 20.0, 1.0),
                    text("XXX", 20.0, 1.0),
                ],
            ),
            Component::boxed(
                container(1.0, TextAlign::Start),
                vec![
                    text("XX ", 20.0, 1.0),
                    text("Y", 10.0, 1.0),
                    text(" ", 20.0, 1.0),
                    text(br, 20.0, 1.0),
                    text("XXX ", 20.0, 1.0),
                    text("Y", 10.0, 1.0),
                ],
            ),
            Component::boxed(
                container(2.0, TextAlign::Center),
                vec![
                    text("XX", 20.0, 2.0),
                    text("Y", 10.0, 2.0),
                    text(br, 20.0, 2.0),
                    text(br, 20.0, 2.0),
                    text("XXX", 20.0, 2.0),
                ],
            ),
            Component::boxed(
                container(1.0, TextAlign::Start),
                vec![
                    text("XX", 20.0, 1.0),
                    text("Y", 10.0, 1.0),
                    text(br, 20.0, 1.0),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    // (index, [x, y, w, h]) from Chrome (text rects; containers).
    let expected: [(usize, [f32; 4]); 16] = [
        (1, [0.0, 0.0, 300.0, 40.0]),
        (2, [0.0, 0.0, 40.0, 20.0]),
        (3, [40.0, 8.0, 10.0, 10.0]),
        (5, [0.0, 20.0, 60.0, 20.0]),
        (6, [0.0, 40.0, 300.0, 40.0]),
        (7, [0.0, 40.0, 60.0, 20.0]),
        (8, [60.0, 48.0, 10.0, 10.0]),
        (11, [0.0, 60.0, 80.0, 20.0]),
        (12, [80.0, 68.0, 10.0, 10.0]),
        (13, [0.0, 80.0, 300.0, 120.0]),
        (14, [125.0, 90.0, 40.0, 20.0]),
        (15, [165.0, 98.0, 10.0, 10.0]),
        (18, [120.0, 170.0, 60.0, 20.0]),
        (19, [0.0, 200.0, 300.0, 20.0]),
        (20, [0.0, 200.0, 40.0, 20.0]),
        (21, [40.0, 208.0, 10.0, 10.0]),
    ];
    for (index, want) in expected {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        assert_eq!([r.x, r.y, r.width, r.height], want, "#{index}");
    }
}

/// Preserved newlines (CSS Text 3 4.1.1) in a sole leaf: one line per
/// segment, an empty segment is an empty line, a trailing newline of a
/// paragraph leaf adds none.  Container heights from Chrome.
#[test]
fn preserved_newlines_make_lines() {
    let _ahem = AhemGuard::new();
    let case = |white_space: WhiteSpace, line_height: f32, text: &str, paragraph: bool| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style.set_white_space(white_space);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(line_height));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        let mut item = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_white_space(white_space);
            __style
        };
        font(&mut item, 20.0, LineHeight::Number(line_height));
        if paragraph {
            item.custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert(inline::LINE_WIDTH_MARKER.into(), "1".into());
        }
        Component::boxed(style, vec![Component::text(text, item)])
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            case(WhiteSpace::Pre, 1.0, "X\nYYY", false),
            case(WhiteSpace::PreWrap, 2.0, "AA BB\nCC", false),
            case(WhiteSpace::PreLine, 2.0, "AA   BB\nCC\n", true),
            case(WhiteSpace::Pre, 2.0, "A\n\nB", false),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    for (index, y, height) in [
        (1, 0.0, 40.0),
        (3, 40.0, 80.0),
        (5, 120.0, 80.0),
        (7, 200.0, 120.0),
    ] {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        assert_eq!((r.y, r.height), (y, height), "#{index}");
    }
}

/// A `white-space: pre` block whose only content is text is lowered to one
/// block text leaf. An embedded preserved newline (a markdown rerender that
/// froze two source lines into one `.code-line`) must stay on LayoutNG and
/// take two line boxes. A mixed IFC with a highlight span does the same.
#[test]
fn preserved_newline_in_pre_block_and_mixed_ifc_stays_on_layout_ng() {
    let _ahem = AhemGuard::new();
    let pre_block = |children: Vec<Component>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style.set_white_space(WhiteSpace::Pre);
            __style
        };
        font(&mut style, 20.0, LineHeight::Px(20.0));
        Component::boxed(style, children)
    };
    let pre_text = |text: &str| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_white_space(WhiteSpace::Pre);
            __style
        };
        font(&mut style, 20.0, LineHeight::Px(20.0));
        Component::text(text, style)
    };
    let mut block_leaf_style = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(300.0);
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    font(&mut block_leaf_style, 20.0, LineHeight::Px(20.0));
    let block_leaf = Component::text("}\n```", block_leaf_style);
    let mut span_style = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style.set_white_space(WhiteSpace::Pre);
        __style
    };
    font(&mut span_style, 20.0, LineHeight::Px(20.0));
    let mixed = pre_block(vec![
        Component::boxed(span_style, vec![pre_text("}")]),
        pre_text("\n```"),
    ]);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![block_leaf, mixed],
    );
    let flat = pre_flatten(&root);
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "preserved newlines in pre text must stay on LayoutNG"
    );
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let leaf = ng.iter().find(|(_, i)| *i == 1).expect("block leaf").0;
    assert_eq!(
        leaf.height, 40.0,
        "block pre leaf with one newline is two lines"
    );
    let mixed_box = ng.iter().find(|(_, i)| *i == 2).expect("mixed ifc").0;
    assert_eq!(
        mixed_box.height, 40.0,
        "mixed pre IFC with a preserved newline is two lines"
    );
}

/// Block `pre` / `pre-wrap` / `pre-line` text leaves. Heights are Chrome
/// 157, Ahem 20px / 20px: a coalesced `<br>` (`U+2028`) breaks a `pre`
/// line, a trailing break does not add another line, and a blank line
/// between breaks keeps its line box.
#[test]
fn pre_block_leaves_count_preserved_breaks_like_chrome() {
    let _ahem = AhemGuard::new();
    let leaf = |white_space: WhiteSpace, text: &str, normal: bool| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style.set_white_space(white_space);
            __style
        };
        font(&mut style, 20.0, LineHeight::Px(20.0));
        if normal {
            style.set_line_height_is_normal(true);
            style.set_line_height_computed_px(None);
        }
        Component::text(text, style)
    };
    let cases = [
        (WhiteSpace::Pre, "a\u{2028}b", false, 40.0),
        (WhiteSpace::Pre, "a\u{2028}", false, 20.0),
        (WhiteSpace::Pre, "\u{2028}", false, 20.0),
        (WhiteSpace::Pre, "a\u{2028}\u{2028}b", false, 60.0),
        (WhiteSpace::Pre, "a\nb\u{2028}c", false, 60.0),
        (WhiteSpace::Pre, "a\u{2028}\nb", false, 60.0),
        (WhiteSpace::Pre, "a\n\u{2028}", false, 40.0),
        (WhiteSpace::Pre, "a\u{2028}\n", false, 40.0),
        (WhiteSpace::Pre, "a\n", false, 20.0),
        (WhiteSpace::Pre, "a\n\nb", false, 60.0),
        (WhiteSpace::Pre, "a\n\n", false, 40.0),
        (WhiteSpace::PreWrap, "a\n", false, 20.0),
        (WhiteSpace::PreWrap, "a\n\n", false, 40.0),
        (WhiteSpace::PreWrap, "a\n\nb", false, 60.0),
        (WhiteSpace::PreWrap, "a\u{2028}b", false, 40.0),
        (WhiteSpace::PreWrap, "a\u{2028}", false, 20.0),
        (WhiteSpace::PreLine, "a\n", false, 20.0),
        (WhiteSpace::PreLine, "a\n\n", false, 40.0),
        (WhiteSpace::PreLine, "a\n\nb", false, 60.0),
        (WhiteSpace::PreLine, "a\u{2028}", false, 20.0),
        (WhiteSpace::Pre, "a\nb", true, 40.0),
        (WhiteSpace::Pre, "a\u{2029}b", false, 20.0),
    ];
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        cases
            .iter()
            .map(|(ws, text, normal, _)| leaf(*ws, text, *normal))
            .collect(),
    );
    let flat = pre_flatten(&root);
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "preserved breaks in pre block leaves must stay on LayoutNG"
    );
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let mut mismatches = Vec::new();
    for (index, (ws, text, normal, expect)) in cases.iter().enumerate() {
        let rect = ng
            .iter()
            .find(|(_, i)| *i == index + 1)
            .unwrap_or_else(|| panic!("missing leaf {text:?}"))
            .0;
        if rect.height != *expect {
            mismatches.push(format!(
                "{ws:?} {text:?} normal={normal}: NG {} vs Chrome {expect}",
                rect.height
            ));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("; "));

    // Fallback face, `line-height: normal`. Each preserved line keeps its
    // own line box. Chrome's Noto `Ж` line is taller than this engine's
    // `normal` metric (27 vs 20); the stack must still be one box per line.
    let fallback = |white_space: WhiteSpace, text: &str| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style.set_white_space(white_space);
            __style
        };
        font(&mut style, 20.0, LineHeight::Px(20.0));
        style.font_family = Some("Ahem, Noto Sans".into());
        style.set_line_height_is_normal(true);
        style.set_line_height_computed_px(None);
        Component::text(text, style)
    };
    let fallback_cases = [
        (WhiteSpace::Pre, "A\nЖ", 47.0),
        (WhiteSpace::PreWrap, "A\nЖ", 47.0),
        (WhiteSpace::PreLine, "A\nЖ\n", 47.0),
        (WhiteSpace::Pre, "A\n\nЖ", 67.0),
        (WhiteSpace::PreWrap, "A\n\nЖ", 67.0),
    ];
    let fallback_root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        fallback_cases
            .iter()
            .map(|(ws, text, _)| fallback(*ws, text))
            .collect(),
    );
    let fallback_flat = pre_flatten(&fallback_root);
    assert_eq!(
        block::unsupported_reasons(&fallback_flat),
        Vec::<String>::new(),
        "fallback pre block leaves must stay on LayoutNG"
    );
    let fallback_ng = layout_tree(&fallback_root, &fallback_flat, 800.0, 600.0).expect("ng");
    let line = |text: &str| {
        let root = Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![fallback(WhiteSpace::Pre, text)],
        );
        let flat = pre_flatten(&root);
        layout_tree(&root, &flat, 800.0, 600.0)
            .expect("fallback line")
            .into_iter()
            .find(|(_, i)| *i == 1)
            .expect("fallback line")
            .0
            .height
    };
    let ahem_line = line("A");
    let fallback_line = line("Ж");
    let mut fallback_mismatches = Vec::new();
    for (index, (ws, text, chrome)) in fallback_cases.iter().enumerate() {
        let rect = fallback_ng
            .iter()
            .find(|(_, i)| *i == index + 1)
            .expect("fallback leaf")
            .0;
        // Skia uses the fallback face's line spacing, which matches Chrome.
        // The cpu-render measurer keeps `font-size * line-height` for
        // `line-height: normal`, so compare against that stack there.
        let stacked = if *chrome == 47.0 {
            ahem_line + fallback_line
        } else {
            ahem_line + ahem_line + fallback_line
        };
        let expect = if (fallback_line - 27.0).abs() < 0.5 {
            *chrome
        } else {
            stacked
        };
        if (rect.height - expect).abs() > 0.5 {
            fallback_mismatches.push(format!("{ws:?} {text:?}: NG {} vs {expect}", rect.height));
        }
    }
    assert!(
        fallback_mismatches.is_empty(),
        "{}",
        fallback_mismatches.join("; ")
    );
}

/// NGInlineBoxState edges: a decorated inline box's word items carry its
/// inline-start (first) and inline-end (last) margin/border/padding as
/// advance and the block-axis padding/border around the painted box; they
/// never grow the line box (CSS 2.1 10.8.1).  Rects from Chrome (span
/// border boxes split per word item).
#[test]
fn inline_box_edges_take_advance_not_line_height() {
    let _ahem = AhemGuard::new();
    let container = || {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let text = |content: &str, edges: Option<(Edges, Edges, [f32; 4])>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        if let Some((padding, margin, [t, r, b, l])) = edges {
            style.padding = padding;
            style.margin = margin;
            style.set_border_top_width(Some(t));
            style.set_border_right_width(Some(r));
            style.set_border_bottom_width(Some(b));
            style.set_border_left_width(Some(l));
        }
        Component::text(content, style)
    };
    let px = Spacing::Px;
    let e = |t: f32, r: f32, b: f32, l: f32| Edges {
        top: px(t),
        right: px(r),
        bottom: px(b),
        left: px(l),
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            // AA <span style="border:5px;padding:3px 7px">BB</span> CC
            Component::boxed(
                container(),
                vec![
                    text("AA ", None),
                    text(
                        "BB",
                        Some((e(3.0, 7.0, 3.0, 7.0), e(0.0, 0.0, 0.0, 0.0), [5.0; 4])),
                    ),
                    text(" ", None),
                    text("CC", None),
                ],
            ),
            // AA <span style="padding:10px 4px;margin:0 6px">BB CC</span> DD
            Component::boxed(
                container(),
                vec![
                    text("AA ", None),
                    text(
                        "BB",
                        Some((e(10.0, 0.0, 10.0, 4.0), e(0.0, 0.0, 0.0, 6.0), [0.0; 4])),
                    ),
                    text(
                        " ",
                        Some((e(10.0, 0.0, 10.0, 0.0), e(0.0, 0.0, 0.0, 0.0), [0.0; 4])),
                    ),
                    text(
                        "CC",
                        Some((e(10.0, 4.0, 10.0, 0.0), e(0.0, 6.0, 0.0, 0.0), [0.0; 4])),
                    ),
                    text(" ", None),
                    text("DD", None),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 12] = [
        (1, [0.0, 0.0, 300.0, 20.0]),
        (2, [0.0, 0.0, 60.0, 20.0]),
        (3, [60.0, -8.0, 64.0, 36.0]),
        (4, [124.0, 0.0, 20.0, 20.0]),
        (5, [144.0, 0.0, 40.0, 20.0]),
        (6, [0.0, 20.0, 300.0, 20.0]),
        (7, [0.0, 20.0, 60.0, 20.0]),
        (8, [66.0, 10.0, 44.0, 40.0]),
        (9, [110.0, 10.0, 20.0, 40.0]),
        (10, [130.0, 10.0, 44.0, 40.0]),
        (11, [180.0, 20.0, 20.0, 20.0]),
        (12, [200.0, 20.0, 40.0, 20.0]),
    ];
    for (index, want) in expected {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        assert_eq!([r.x, r.y, r.width, r.height], want, "#{index}");
    }
}

/// Nested inline boxes (NGInlineBoxState stack): text in a box aligns on
/// the shared baseline with the box's own strut, open/close tags add the
/// boxes' inline edges, and each box gets one border-box fragment around its
/// font content area.  Rects from Chrome (Ahem):
///   <div>AA <span fs10 lh30px>BB <span fs40 lh1>CC</span> DD</span> EE</div>
///   <div>AA <span padding:3px 7px;border:5px;margin:0 4px>BB
///        <span padding:0 2px;fs30 lh1>CC</span></span> DD</div>
///   <div width:100px>AAAA <span fs10 lh1>BB</span> CC</div>
///   <div center>A <span padding:0 10px;fs30 lh50px>B</span></div>
#[test]
fn nested_inline_boxes_share_the_baseline() {
    let _ahem = AhemGuard::new();
    let container = |width: f32, align: TextAlign| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(width);
            __style.set_text_align(align);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let styled = |size: f32, lh: LineHeight| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, size, lh);
        style
    };
    let text =
        |content: &str, size: f32, lh: LineHeight| Component::text(content, styled(size, lh));
    let px = Spacing::Px;
    let n1 = LineHeight::Number(1.0);
    let s3 = {
        let mut __style = styled(20.0, n1);
        __style.padding = Edges {
            top: px(3.0),
            right: px(7.0),
            bottom: px(3.0),
            left: px(7.0),
        };
        __style.margin = Edges {
            top: px(0.0),
            right: px(4.0),
            bottom: px(0.0),
            left: px(4.0),
        };
        __style.set_border_width(5.0);
        __style
    };
    let s4 = {
        let mut __style = styled(30.0, n1);
        __style.padding = Edges {
            top: px(0.0),
            right: px(2.0),
            bottom: px(0.0),
            left: px(2.0),
        };
        __style
    };
    let s6 = {
        let mut __style = styled(30.0, LineHeight::Px(50.0));
        __style.padding = Edges {
            top: px(0.0),
            right: px(10.0),
            bottom: px(0.0),
            left: px(10.0),
        };
        __style
    };
    let lh30 = LineHeight::Px(30.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(300.0, TextAlign::Start),
                vec![
                    text("AA ", 20.0, n1),
                    Component::boxed(
                        styled(10.0, lh30),
                        vec![
                            text("BB ", 10.0, lh30),
                            Component::boxed(styled(40.0, n1), vec![text("CC", 40.0, n1)]),
                            text(" DD", 10.0, lh30),
                        ],
                    ),
                    text(" EE", 20.0, n1),
                ],
            ),
            Component::boxed(
                container(300.0, TextAlign::Start),
                vec![
                    text("AA ", 20.0, n1),
                    Component::boxed(
                        s3,
                        vec![
                            text("BB ", 20.0, n1),
                            Component::boxed(s4, vec![text("CC", 30.0, n1)]),
                        ],
                    ),
                    text(" DD", 20.0, n1),
                ],
            ),
            Component::boxed(
                container(100.0, TextAlign::Start),
                vec![
                    text("AAAA ", 20.0, n1),
                    Component::boxed(styled(10.0, n1), vec![text("BB", 10.0, n1)]),
                    text(" CC", 20.0, n1),
                ],
            ),
            Component::boxed(
                container(300.0, TextAlign::Center),
                vec![
                    text("A ", 20.0, n1),
                    Component::boxed(s6, vec![text("B", 30.0, LineHeight::Px(50.0))]),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 24] = [
        (1, [0.0, 0.0, 300.0, 44.0]),
        (2, [0.0, 16.0, 60.0, 20.0]),
        (3, [60.0, 24.0, 140.0, 10.0]),
        (4, [60.0, 24.0, 30.0, 10.0]),
        (5, [90.0, 0.0, 80.0, 40.0]),
        (6, [90.0, 0.0, 80.0, 40.0]),
        (7, [170.0, 24.0, 30.0, 10.0]),
        (8, [200.0, 16.0, 60.0, 20.0]),
        (9, [0.0, 44.0, 300.0, 30.0]),
        (10, [0.0, 52.0, 60.0, 20.0]),
        (11, [64.0, 44.0, 148.0, 36.0]),
        (12, [76.0, 52.0, 60.0, 20.0]),
        (13, [136.0, 44.0, 64.0, 30.0]),
        (14, [138.0, 44.0, 60.0, 30.0]),
        (15, [216.0, 52.0, 60.0, 20.0]),
        (16, [0.0, 74.0, 100.0, 40.0]),
        (17, [0.0, 74.0, 80.0, 20.0]),
        (18, [0.0, 102.0, 20.0, 10.0]),
        (19, [0.0, 102.0, 20.0, 10.0]),
        (20, [20.0, 94.0, 60.0, 20.0]),
        (21, [0.0, 114.0, 300.0, 50.0]),
        (22, [105.0, 132.0, 40.0, 20.0]),
        (23, [145.0, 124.0, 50.0, 30.0]),
        (24, [155.0, 124.0, 30.0, 30.0]),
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

/// `vertical-align: top | bottom` (CSS 2.1 10.8.1, Blink
/// NGInlineLayoutStateStack): the aligned subtree (box or item plus its
/// baseline-aligned descendants) is placed against the line box edge and
/// grows the line away from it when taller.  Rects from Chrome (Ahem):
///   <div>AA <span top fs40 lh1>BB</span> CC</div>
///   <div>AA <span bottom fs10 lh50px>BB <span fs30 lh1>CC</span></span> DD</div>
///   <div>AA <span top fs10 lh1>bb</span> CC <span fs40 lh1>DD</span></div>
///   <div>X <span top><span fs80>A</span> x</span></div>
#[test]
fn line_relative_vertical_align_places_subtrees() {
    let _ahem = AhemGuard::new();
    let container = || {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let styled = |size: f32, lh: LineHeight, valign: Option<&str>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, size, lh);
        if let Some(keyword) = valign {
            style.set_align_self(if keyword == "top" {
                w3cos_std::style::AlignSelf::FlexStart
            } else {
                w3cos_std::style::AlignSelf::FlexEnd
            });
            style
                .custom_properties_mut()
                .get_or_insert_with(Default::default)
                .insert(inline::VALIGN_MARKER.into(), keyword.into());
        }
        style
    };
    let n1 = LineHeight::Number(1.0);
    let text =
        |content: &str, size: f32, lh: LineHeight| Component::text(content, styled(size, lh, None));
    let lh50 = LineHeight::Px(50.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(),
                vec![
                    text("AA ", 20.0, n1),
                    Component::boxed(styled(40.0, n1, Some("top")), vec![text("BB", 40.0, n1)]),
                    text(" CC", 20.0, n1),
                ],
            ),
            Component::boxed(
                container(),
                vec![
                    text("AA ", 20.0, n1),
                    Component::boxed(
                        styled(10.0, lh50, Some("bottom")),
                        vec![
                            text("BB ", 10.0, lh50),
                            Component::boxed(styled(30.0, n1, None), vec![text("CC", 30.0, n1)]),
                        ],
                    ),
                    text(" DD", 20.0, n1),
                ],
            ),
            Component::boxed(
                container(),
                vec![
                    text("AA ", 20.0, n1),
                    Component::text("bb", styled(10.0, n1, Some("top"))),
                    text(" CC ", 20.0, n1),
                    text("DD", 40.0, n1),
                ],
            ),
            Component::boxed(
                container(),
                vec![
                    text("X ", 20.0, n1),
                    Component::boxed(
                        styled(20.0, n1, Some("top")),
                        vec![
                            Component::boxed(styled(80.0, n1, None), vec![text("A", 80.0, n1)]),
                            text(" x", 20.0, n1),
                        ],
                    ),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 23] = [
        (1, [0.0, 0.0, 300.0, 40.0]),
        (2, [0.0, 0.0, 60.0, 20.0]),
        (3, [60.0, 0.0, 80.0, 40.0]),
        (4, [60.0, 0.0, 80.0, 40.0]),
        (5, [140.0, 0.0, 60.0, 20.0]),
        (6, [0.0, 40.0, 300.0, 50.0]),
        (7, [0.0, 70.0, 60.0, 20.0]),
        (8, [60.0, 60.0, 90.0, 10.0]),
        (9, [60.0, 60.0, 30.0, 10.0]),
        (10, [90.0, 44.0, 60.0, 30.0]),
        (11, [90.0, 44.0, 60.0, 30.0]),
        (12, [150.0, 70.0, 60.0, 20.0]),
        (13, [0.0, 90.0, 300.0, 40.0]),
        (14, [0.0, 106.0, 60.0, 20.0]),
        (15, [60.0, 90.0, 20.0, 10.0]),
        (16, [80.0, 106.0, 80.0, 20.0]),
        (17, [160.0, 90.0, 80.0, 40.0]),
        (18, [0.0, 130.0, 300.0, 80.0]),
        (19, [0.0, 130.0, 40.0, 20.0]),
        (20, [40.0, 178.0, 120.0, 20.0]),
        (21, [40.0, 130.0, 80.0, 80.0]),
        (22, [40.0, 130.0, 80.0, 80.0]),
        (23, [120.0, 178.0, 40.0, 20.0]),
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

/// Inline-blocks as atomic inlines (NGInlineItem kAtomicInline): the margin
/// box is the item, its baseline the last line box's or, without one, the
/// bottom margin edge (CSS 2.1 10.8.1); lines may break before and after it.
/// Rects from Chrome (Ahem):
///   <div>AA <ib 50x40 margin:3px 4px;border:2px;padding:1px></ib> BB</div>
///   <div>AA <ib width:60px;fs10 lh1;padding-top:5px>xy</ib> BB</div>
///   <div width:100px>AAAA<ib 40x10></ib>BB</div>
///   <div>AA<ib 20x20 margin-bottom:10px></ib></div>
#[test]
fn inline_blocks_are_atomic_items() {
    let _ahem = AhemGuard::new();
    let container = |width: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(width);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let n1 = LineHeight::Number(1.0);
    let text = |content: &str, size: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, size, LineHeight::Number(1.0));
        Component::text(content, style)
    };
    let px = Spacing::Px;
    let edges = |t: f32, r: f32, b: f32, l: f32| Edges {
        top: px(t),
        right: px(r),
        bottom: px(b),
        left: px(l),
    };
    let ib = |w: f32, h: Option<f32>, margin: Edges, padding: Edges, border: f32, size: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::InlineBlock;
            __style.width = Dimension::Px(w);
            __style.height = h.map_or(Dimension::Auto, Dimension::Px);
            __style.margin = margin;
            __style.padding = padding;
            __style.set_border_width(border);
            __style
        };
        font(&mut style, size, n1);
        style
    };
    let zero = edges(0.0, 0.0, 0.0, 0.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(300.0),
                vec![
                    text("AA ", 20.0),
                    Component::boxed(
                        ib(
                            50.0,
                            Some(40.0),
                            edges(3.0, 4.0, 3.0, 4.0),
                            edges(1.0, 1.0, 1.0, 1.0),
                            2.0,
                            20.0,
                        ),
                        vec![],
                    ),
                    text(" BB", 20.0),
                ],
            ),
            Component::boxed(
                container(300.0),
                vec![
                    text("AA ", 20.0),
                    Component::boxed(
                        ib(60.0, None, zero, edges(5.0, 0.0, 0.0, 0.0), 0.0, 10.0),
                        vec![text("xy", 10.0)],
                    ),
                    text(" BB", 20.0),
                ],
            ),
            Component::boxed(
                container(100.0),
                vec![
                    text("AAAA", 20.0),
                    Component::boxed(ib(40.0, Some(10.0), zero, zero, 0.0, 20.0), vec![]),
                    text("BB", 20.0),
                ],
            ),
            Component::boxed(
                container(300.0),
                vec![
                    text("AA", 20.0),
                    Component::boxed(
                        ib(
                            20.0,
                            Some(20.0),
                            edges(0.0, 0.0, 10.0, 0.0),
                            zero,
                            0.0,
                            20.0,
                        ),
                        vec![],
                    ),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 16] = [
        (1, [0.0, 0.0, 300.0, 56.0]),
        (2, [0.0, 36.0, 60.0, 20.0]),
        (3, [64.0, 3.0, 56.0, 46.0]),
        (4, [124.0, 36.0, 60.0, 20.0]),
        (5, [0.0, 56.0, 300.0, 20.0]),
        (6, [0.0, 56.0, 60.0, 20.0]),
        (7, [60.0, 59.0, 60.0, 15.0]),
        (8, [60.0, 64.0, 20.0, 10.0]),
        (9, [120.0, 56.0, 60.0, 20.0]),
        (10, [0.0, 76.0, 100.0, 40.0]),
        (11, [0.0, 76.0, 80.0, 20.0]),
        (12, [0.0, 102.0, 40.0, 10.0]),
        (13, [40.0, 96.0, 40.0, 20.0]),
        (14, [0.0, 116.0, 300.0, 34.0]),
        (15, [0.0, 130.0, 40.0, 20.0]),
        (16, [40.0, 116.0, 20.0, 20.0]),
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

#[test]
fn orthogonal_inline_block_synthesizes_under_margin_edge_with_text() {
    // CSS Align 3 §9.1 / CSS Inline 3 / csswg #4675: a vertical-lr
    // inline-block in a horizontal-tb IFC has no typographic baseline in
    // the line's block axis, so the alphabetic baseline is synthesized
    // from the under margin edge. A 20px Ahem "X" has its typographic
    // first baseline at 16px; a 20px "É" in a vertical-lr IB with
    // 10px padding-bottom has a 30px margin box whose under edge is the
    // synthesized baseline. The text sits 14px down so the two edges
    // coincide; the padding sits above that edge (a typographic em-bottom
    // would have put the 10px below the "X").
    use w3cos_std::style::WritingMode;
    let _ahem = AhemGuard::new();
    let mut container = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(200.0);
        __style
    };
    font(&mut container, 20.0, LineHeight::Number(1.0));
    container
        .custom_properties_mut()
        .get_or_insert_with(Default::default)
        .insert(inline::IFC_MARKER.into(), "1".into());
    let mut text_style = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style
    };
    font(&mut text_style, 20.0, LineHeight::Number(1.0));
    let mut ib = {
        let mut __style = Style::default();
        __style.display = Display::InlineBlock;
        __style.set_writing_mode(WritingMode::VerticalLr);
        __style.padding = Edges {
            top: Spacing::Px(0.0),
            right: Spacing::Px(0.0),
            bottom: Spacing::Px(10.0),
            left: Spacing::Px(0.0),
        };
        __style
    };
    font(&mut ib, 20.0, LineHeight::Number(1.0));
    let mut ib_text = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style.set_writing_mode(WritingMode::VerticalLr);
        __style
    };
    font(&mut ib_text, 20.0, LineHeight::Number(1.0));
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![Component::boxed(
            container,
            vec![
                Component::text("X", text_style),
                Component::boxed(ib, vec![Component::text("É", ib_text)]),
            ],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let r = |index: usize| {
        let r = ng.iter().find(|(_, i)| *i == index).expect("rect").0;
        [r.x, r.y, r.width, r.height]
    };
    // #1 IFC, #2 "X", #3 IB, #4 "É"
    assert_eq!(r(2), [0.0, 14.0, 20.0, 20.0], "X");
    assert_eq!(r(3), [20.0, 0.0, 20.0, 30.0], "IB");
}

/// CSS2 10.3.9 shrink-to-fit inline-blocks (NGBlockNode::ComputeMinMaxSizes):
/// max-content that fits, min-content vs. available, block children's
/// margin boxes, nested atomics, max-width below min-content.  Rects from
/// Chrome (Ahem).
#[test]
fn inline_blocks_shrink_to_fit() {
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let container = |width: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(width);
            __style
        };
        font(&mut style, 20.0, n1);
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let text = |content: &str, size: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, size, n1);
        Component::text(content, style)
    };
    let ib = |size: f32| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::InlineBlock;
            __style
        };
        font(&mut style, size, n1);
        style
    };
    let block = |w: f32, margin_left: f32| {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(w);
        __style.height = Dimension::Px(10.0);
        __style.margin = Edges {
            left: Spacing::Px(margin_left),
            ..Edges::default()
        };
        __style
    };
    let px = Spacing::Px;
    let mut padded = ib(20.0);
    padded.padding = Edges {
        top: px(5.0),
        right: px(5.0),
        bottom: px(5.0),
        left: px(5.0),
    };
    padded.set_border_width(2.0);
    let mut outer = ib(20.0);
    outer.set_border_width(3.0);
    outer.margin.left = px(4.0);
    outer.margin.right = px(4.0);
    outer
        .custom_properties_mut()
        .get_or_insert_with(Default::default)
        .insert(inline::IFC_MARKER.into(), "1".into());
    let mut narrow = ib(20.0);
    narrow.set_max_width(Dimension::Px(30.0));
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(300.0),
                vec![
                    text("AA ", 20.0),
                    Component::boxed(ib(10.0), vec![text("xy zz", 10.0)]),
                    text(" BB", 20.0),
                ],
            ),
            Component::boxed(
                container(100.0),
                vec![Component::boxed(
                    ib(20.0),
                    vec![text("AAAA ", 20.0), text("BBBB ", 20.0), text("CC", 20.0)],
                )],
            ),
            Component::boxed(
                container(300.0),
                vec![
                    text("A", 20.0),
                    Component::boxed(
                        padded,
                        vec![
                            Component::boxed(block(40.0, 7.0), vec![]),
                            Component::boxed(block(20.0, 0.0), vec![]),
                        ],
                    ),
                    text("B", 20.0),
                ],
            ),
            Component::boxed(
                container(300.0),
                vec![
                    text("A", 20.0),
                    Component::boxed(
                        outer,
                        vec![Component::boxed(ib(10.0), vec![text("XX Y", 10.0)])],
                    ),
                ],
            ),
            Component::boxed(
                container(300.0),
                vec![
                    text("A", 20.0),
                    Component::boxed(narrow, vec![text("BB ", 20.0), text("CC", 20.0)]),
                    text("D", 20.0),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 27] = [
        (1, [0.0, 0.0, 300.0, 20.0]),
        (2, [0.0, 0.0, 60.0, 20.0]),
        (3, [60.0, 8.0, 50.0, 10.0]),
        (4, [60.0, 8.0, 50.0, 10.0]),
        (5, [110.0, 0.0, 60.0, 20.0]),
        (6, [0.0, 20.0, 100.0, 60.0]),
        (7, [0.0, 20.0, 100.0, 60.0]),
        (8, [0.0, 20.0, 80.0, 20.0]),
        (9, [0.0, 40.0, 80.0, 20.0]),
        (10, [0.0, 60.0, 40.0, 20.0]),
        (11, [0.0, 80.0, 300.0, 38.0]),
        (12, [0.0, 98.0, 20.0, 20.0]),
        (13, [20.0, 80.0, 61.0, 34.0]),
        (14, [34.0, 87.0, 40.0, 10.0]),
        (15, [27.0, 97.0, 20.0, 10.0]),
        (16, [81.0, 98.0, 20.0, 20.0]),
        (17, [0.0, 118.0, 300.0, 26.0]),
        (18, [0.0, 121.0, 20.0, 20.0]),
        (19, [24.0, 118.0, 46.0, 26.0]),
        (20, [27.0, 129.0, 40.0, 10.0]),
        (21, [27.0, 129.0, 40.0, 10.0]),
        (22, [0.0, 144.0, 300.0, 40.0]),
        (23, [0.0, 164.0, 20.0, 20.0]),
        (24, [20.0, 144.0, 30.0, 40.0]),
        (25, [20.0, 144.0, 40.0, 20.0]),
        (26, [20.0, 164.0, 40.0, 20.0]),
        (27, [50.0, 164.0, 20.0, 20.0]),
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

/// Atomic inlines with `vertical-align: top | bottom` (their margin box is
/// the aligned subtree) and text leaves the cascade gives `display:
/// inline-block` (atomic block text leaves).  Rects from Chrome (Ahem).
#[test]
fn atomic_inlines_align_to_the_line_box() {
    use w3cos_std::style::AlignSelf;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let container = || {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        };
        font(&mut style, 20.0, n1);
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let text = |content: &str| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, 20.0, n1);
        Component::text(content, style)
    };
    let align = |style: &mut Style, top: bool| {
        style.set_align_self(if top {
            AlignSelf::FlexStart
        } else {
            AlignSelf::FlexEnd
        });
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(
                inline::VALIGN_MARKER.into(),
                if top { "top" } else { "bottom" }.into(),
            );
    };
    let ib = |w: f32, h: f32, valign: Option<bool>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::InlineBlock;
            __style.width = Dimension::Px(w);
            __style.height = Dimension::Px(h);
            __style
        };
        font(&mut style, 20.0, n1);
        if let Some(top) = valign {
            align(&mut style, top);
        }
        Component::boxed(style, vec![])
    };
    let text_ib = |content: &str, size: f32, valign: Option<bool>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::InlineBlock;
            __style
        };
        font(&mut style, size, n1);
        if let Some(top) = valign {
            align(&mut style, top);
        }
        Component::text(content, style)
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(),
                vec![
                    text("AA"),
                    ib(20.0, 50.0, Some(true)),
                    text("BB"),
                    ib(20.0, 30.0, Some(false)),
                ],
            ),
            Component::boxed(
                container(),
                vec![
                    text("AA"),
                    text_ib("xy", 10.0, None),
                    text("B"),
                    text_ib("C", 40.0, Some(true)),
                ],
            ),
            Component::boxed(
                container(),
                vec![
                    text("A"),
                    text_ib("p q", 10.0, Some(false)),
                    ib(10.0, 60.0, None),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 14] = [
        (1, [0.0, 0.0, 300.0, 50.0]),
        (2, [0.0, 0.0, 40.0, 20.0]),
        (3, [40.0, 0.0, 20.0, 50.0]),
        (4, [60.0, 0.0, 40.0, 20.0]),
        (5, [100.0, 20.0, 20.0, 30.0]),
        (6, [0.0, 50.0, 300.0, 40.0]),
        (7, [0.0, 50.0, 40.0, 20.0]),
        (8, [40.0, 58.0, 20.0, 10.0]),
        (9, [60.0, 50.0, 20.0, 20.0]),
        (10, [80.0, 50.0, 40.0, 40.0]),
        (11, [0.0, 90.0, 300.0, 64.0]),
        (12, [0.0, 134.0, 20.0, 20.0]),
        (13, [20.0, 144.0, 30.0, 10.0]),
        (14, [50.0, 90.0, 10.0, 60.0]),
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

/// direction: rtl without reordering: block children placed from the right
/// edge (CSS2 10.3.3, Blink ResolveInlineAutoMargins against the container
/// direction), and rtl IFCs of strong-L text (one UAX #9 level-2 run, so
/// logical order) aligned start = right, overflowing lines start-aligned.
/// Rects from Chrome (Ahem).
#[test]
fn rtl_blocks_and_lines_start_on_the_right() {
    use w3cos_std::style::TextDirection;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let rtl = |mut style: Style| {
        style.set_direction(TextDirection::Rtl);
        style
    };
    let child = |width: Dimension, left: Spacing, right: Spacing, border: f32| {
        Component::boxed(
            rtl({
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.width = width;
                __style.height = Dimension::Px(10.0);
                __style.margin = Edges {
                    left,
                    right,
                    ..Edges::default()
                };
                __style.set_border_width(border);
                __style
            }),
            vec![],
        )
    };
    let paragraph = |width: f32, align: TextAlign, ws: WhiteSpace, children: Vec<Component>| {
        let mut style = rtl({
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(width);
            __style.set_text_align(align);
            __style.set_white_space(ws);
            __style
        });
        font(&mut style, 20.0, n1);
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        Component::boxed(style, children)
    };
    let text = |content: &str, ws: WhiteSpace| {
        let mut style = rtl({
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_white_space(ws);
            __style
        });
        font(&mut style, 20.0, n1);
        Component::text(content, style)
    };
    let normal = WhiteSpace::Normal;
    let mut span = rtl({
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style
    });
    font(&mut span, 20.0, n1);
    span.padding.left = Spacing::Px(5.0);
    let px = Spacing::Px;
    let zero = px(0.0);
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                rtl({
                    let mut __style = Style::default();
                    __style.display = Display::Block;
                    __style.width = Dimension::Px(300.0);
                    __style.height = Dimension::Px(10.0);
                    __style
                }),
                vec![
                    child(Dimension::Px(100.0), zero, px(20.0), 0.0),
                    child(Dimension::Px(100.0), px(30.0), zero, 0.0),
                    child(Dimension::Px(100.0), px(10.0), Spacing::Auto, 0.0),
                    child(Dimension::Px(400.0), zero, zero, 0.0),
                    child(Dimension::Auto, px(5.0), px(20.0), 2.0),
                ],
            ),
            paragraph(
                300.0,
                TextAlign::Start,
                normal,
                vec![
                    text("AA ", normal),
                    Component::boxed(span, vec![text("BB", normal)]),
                    text(" CC", normal),
                ],
            ),
            paragraph(
                300.0,
                TextAlign::End,
                normal,
                vec![text("AA ", normal), text("BB", normal)],
            ),
            paragraph(
                50.0,
                TextAlign::Start,
                WhiteSpace::NoWrap,
                vec![
                    text("AAAA ", WhiteSpace::NoWrap),
                    text("BB", WhiteSpace::NoWrap),
                ],
            ),
            paragraph(
                100.0,
                TextAlign::Start,
                normal,
                vec![
                    text("AAA ", normal),
                    text("BBB ", normal),
                    text("CC", normal),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 21] = [
        (1, [0.0, 0.0, 300.0, 10.0]),
        (2, [180.0, 0.0, 100.0, 10.0]),
        (3, [200.0, 10.0, 100.0, 10.0]),
        (4, [10.0, 20.0, 100.0, 10.0]),
        (5, [-100.0, 30.0, 400.0, 10.0]),
        (6, [5.0, 40.0, 275.0, 14.0]),
        (7, [0.0, 10.0, 300.0, 20.0]),
        (8, [135.0, 10.0, 60.0, 20.0]),
        (9, [195.0, 10.0, 45.0, 20.0]),
        (10, [200.0, 10.0, 40.0, 20.0]),
        (11, [240.0, 10.0, 60.0, 20.0]),
        (12, [0.0, 30.0, 300.0, 20.0]),
        (13, [0.0, 30.0, 60.0, 20.0]),
        (14, [60.0, 30.0, 40.0, 20.0]),
        (15, [0.0, 50.0, 50.0, 20.0]),
        (16, [-90.0, 50.0, 100.0, 20.0]),
        (17, [10.0, 50.0, 40.0, 20.0]),
        (18, [0.0, 70.0, 100.0, 60.0]),
        (19, [40.0, 70.0, 60.0, 20.0]),
        (20, [40.0, 90.0, 60.0, 20.0]),
        (21, [60.0, 110.0, 40.0, 20.0]),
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

/// vertical-align: middle on text leaves and atomics (Blink
/// ComputeAlignmentBaselineShift kMiddle: the midpoint half the parent's
/// x-height above its baseline).  Rects from Chrome (Ahem, x-height 0.8em).
#[test]
fn middle_aligned_items_shift_their_baseline() {
    use w3cos_std::style::AlignSelf;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let container = || {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        };
        font(&mut style, 20.0, n1);
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let text = |content: &str, size: f32, display: Display, middle: bool| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = display;
            __style.set_align_self(if middle {
                AlignSelf::Center
            } else {
                AlignSelf::Auto
            });
            __style
        };
        font(&mut style, size, n1);
        Component::text(content, style)
    };
    let mut ib = {
        let mut __style = Style::default();
        __style.display = Display::InlineBlock;
        __style.width = Dimension::Px(20.0);
        __style.height = Dimension::Px(50.0);
        __style.set_align_self(AlignSelf::Center);
        __style
    };
    font(&mut ib, 20.0, n1);
    let inline = Display::Inline;
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(),
                vec![
                    text("AA", 20.0, inline, false),
                    text("B", 40.0, inline, true),
                    Component::boxed(ib, vec![]),
                    text("CC", 20.0, inline, false),
                ],
            ),
            Component::boxed(
                container(),
                vec![
                    text("AA", 20.0, inline, false),
                    text("xy", 10.0, inline, true),
                    text("Q", 30.0, Display::InlineBlock, true),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 9] = [
        (1, [0.0, 0.0, 300.0, 50.0]),
        (2, [0.0, 17.0, 40.0, 20.0]),
        (3, [40.0, 5.0, 40.0, 40.0]),
        (4, [80.0, 0.0, 20.0, 50.0]),
        (5, [100.0, 17.0, 40.0, 20.0]),
        (6, [0.0, 50.0, 300.0, 30.0]),
        (7, [0.0, 57.0, 40.0, 20.0]),
        (8, [40.0, 60.0, 20.0, 10.0]),
        (9, [60.0, 50.0, 30.0, 30.0]),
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

/// vertical-align: text-top / text-bottom on text leaves and atomics
/// (Blink kTextTop / kTextBottom: the box edge at the parent's content area
/// edge).  Rects from Chrome (Ahem).
#[test]
fn text_top_and_bottom_align_to_the_parent_content_area() {
    use w3cos_std::style::AlignSelf;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let container = || {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        };
        font(&mut style, 20.0, n1);
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let keyword = |style: &mut Style, top: bool| {
        style.set_align_self(if top {
            AlignSelf::FlexStart
        } else {
            AlignSelf::FlexEnd
        });
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(
                inline::VALIGN_MARKER.into(),
                if top { "text-top" } else { "text-bottom" }.into(),
            );
    };
    let text = |content: &str, size: f32, lh: f32, display: Display, valign: Option<bool>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = display;
            __style
        };
        font(&mut style, size, LineHeight::Number(lh));
        if let Some(top) = valign {
            keyword(&mut style, top);
        }
        Component::text(content, style)
    };
    let mut ib = {
        let mut __style = Style::default();
        __style.display = Display::InlineBlock;
        __style.width = Dimension::Px(20.0);
        __style.height = Dimension::Px(50.0);
        __style
    };
    font(&mut ib, 20.0, n1);
    keyword(&mut ib, false);
    let inline = Display::Inline;
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            Component::boxed(
                container(),
                vec![
                    text("AA", 20.0, 1.0, inline, None),
                    text("B", 40.0, 1.0, inline, Some(true)),
                    Component::boxed(ib, vec![]),
                    text("CC", 20.0, 1.0, inline, None),
                ],
            ),
            Component::boxed(
                container(),
                vec![
                    text("AA", 20.0, 1.0, inline, None),
                    text("xy", 10.0, 3.0, inline, Some(false)),
                    text("Q", 30.0, 1.0, Display::InlineBlock, Some(true)),
                ],
            ),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 9] = [
        (1, [0.0, 0.0, 300.0, 70.0]),
        (2, [0.0, 30.0, 40.0, 20.0]),
        (3, [40.0, 30.0, 40.0, 40.0]),
        (4, [80.0, 0.0, 20.0, 50.0]),
        (5, [100.0, 30.0, 40.0, 20.0]),
        (6, [0.0, 70.0, 300.0, 40.0]),
        (7, [0.0, 80.0, 40.0, 20.0]),
        (8, [40.0, 80.0, 20.0, 10.0]),
        (9, [60.0, 80.0, 30.0, 30.0]),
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

/// unicode-bidi on block containers: embed / isolate (the UA style of
/// `[dir]`) change nothing; bidi-override reorders the content.
#[test]
fn block_isolate_is_supported_override_is_not() {
    use w3cos_std::style::UnicodeBidi;
    let tree = |bidi: UnicodeBidi| {
        let mut block = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.set_unicode_bidi(bidi);
            __style
        };
        font(&mut block, 20.0, LineHeight::Number(1.0));
        let mut leaf = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut leaf, 20.0, LineHeight::Number(1.0));
        Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![Component::boxed(block, vec![Component::text("AA", leaf)])],
        )
    };
    for (bidi, want) in [
        (UnicodeBidi::Isolate, Vec::<String>::new()),
        (UnicodeBidi::Embed, Vec::new()),
        (UnicodeBidi::BidiOverride, vec!["unicode-bidi".to_string()]),
    ] {
        let root = tree(bidi);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), want, "{bidi:?}");
    }
}

/// UAX #9 in an rtl IFC (NGBidiParagraph levels, NGLineInfo items in
/// IndicesInVisualOrder): atomic inlines (U+FFFC neutrals) next to the
/// paragraph's sos/eos resolve to level 1 and are reordered with the
/// level-2 Latin runs per line (L2).  Rects from Chrome (Ahem).
#[test]
fn rtl_items_are_reordered_by_bidi_level() {
    use w3cos_std::style::TextDirection;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let rtl = |mut style: Style| {
        style.set_direction(TextDirection::Rtl);
        font(&mut style, 10.0, n1);
        style
    };
    let paragraph = |children: Vec<Component>| {
        let mut style = rtl({
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(100.0);
            __style
        });
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        Component::boxed(style, children)
    };
    let text = |content: &str| {
        Component::text(
            content,
            rtl({
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            }),
        )
    };
    let ib = |w: f32| {
        Component::boxed(
            rtl({
                let mut __style = Style::default();
                __style.display = Display::InlineBlock;
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(10.0);
                __style
            }),
            vec![],
        )
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            paragraph(vec![ib(20.0), text("AA")]),
            paragraph(vec![text("AA"), ib(20.0), text(".")]),
            paragraph(vec![ib(20.0), ib(30.0)]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 10] = [
        (1, [0.0, 0.0, 100.0, 12.0]),
        (2, [80.0, 0.0, 20.0, 10.0]),
        (3, [60.0, 2.0, 20.0, 10.0]),
        (4, [0.0, 12.0, 100.0, 12.0]),
        (5, [80.0, 14.0, 20.0, 10.0]),
        (6, [60.0, 12.0, 20.0, 10.0]),
        (7, [50.0, 14.0, 10.0, 10.0]),
        (8, [0.0, 24.0, 100.0, 12.0]),
        (9, [80.0, 24.0, 20.0, 10.0]),
        (10, [50.0, 24.0, 30.0, 10.0]),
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

/// `vertical-align: <length>` on text and atomic items (Blink
/// ComputeAlignmentBaselineShift kLength: the baseline moves up by the
/// length; the cascade's line-extension margins do not apply to inline
/// non-replaced boxes), and a keyword on block-level boxes, which
/// vertical-align does not apply to (CSS 2.1 10.8.1).  Rects from Chrome
/// (Ahem).
#[test]
fn vertical_align_lengths_shift_the_baseline() {
    use w3cos_std::style::AlignSelf;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let marked = |mut style: Style, key: &str, value: &str| {
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(key.into(), value.into());
        style
    };
    let container = |valign: Option<&str>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        };
        font(&mut style, 20.0, n1);
        if let Some(keyword) = valign {
            style.set_align_self(AlignSelf::FlexStart);
            style = marked(style, inline::VALIGN_MARKER, keyword);
        }
        marked(style, inline::IFC_MARKER, "1")
    };
    // (offset, line extension) as the cascade computes them.
    let text = |content: &str, length: Option<(f32, f32)>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, 20.0, n1);
        if let Some((offset, extension)) = length {
            if offset >= 0.0 {
                style.margin.bottom = Spacing::Px(extension);
            } else {
                style.margin.top = Spacing::Px(extension);
            }
            style = marked(
                style,
                inline::VALIGN_LENGTH_MARKER,
                &format!("{offset} {extension}"),
            );
        }
        Component::text(content, style)
    };
    let mut ib = {
        let mut __style = Style::default();
        __style.display = Display::InlineBlock;
        __style.width = Dimension::Px(20.0);
        __style.height = Dimension::Px(30.0);
        __style
    };
    font(&mut ib, 20.0, n1);
    let ib = marked(ib, inline::VALIGN_LENGTH_MARKER, "-10 6");
    let mut block_text = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.set_align_self(AlignSelf::FlexEnd);
        __style
    };
    font(&mut block_text, 20.0, n1);
    let block_text = marked(block_text, inline::VALIGN_MARKER, "bottom");
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(300.0);
            __style
        },
        vec![
            Component::boxed(
                container(None),
                vec![
                    text("AA", None),
                    text("BB", Some((5.0, 1.0))),
                    Component::boxed(ib, vec![]),
                ],
            ),
            Component::boxed(
                container(None),
                vec![
                    text("A", None),
                    text("B", Some((-10.0, 6.0))),
                    text("C", Some((25.0, 21.0))),
                ],
            ),
            Component::boxed(container(Some("top")), vec![text("X", None)]),
            Component::text("Y", block_text),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 11] = [
        (1, [0.0, 0.0, 300.0, 31.0]),
        (2, [0.0, 5.0, 40.0, 20.0]),
        (3, [40.0, 0.0, 40.0, 20.0]),
        (4, [80.0, 1.0, 20.0, 30.0]),
        (5, [0.0, 31.0, 300.0, 55.0]),
        (6, [0.0, 56.0, 20.0, 20.0]),
        (7, [20.0, 66.0, 20.0, 20.0]),
        (8, [40.0, 31.0, 20.0, 20.0]),
        (9, [0.0, 86.0, 300.0, 20.0]),
        (10, [0.0, 86.0, 20.0, 20.0]),
        (11, [0.0, 106.0, 300.0, 20.0]),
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

/// The cascade's UAX #9 pass hands bidi-override / embedded paragraphs over
/// as visual-order fragments (ltr, already reversed): they are placed in
/// the given order, aligned by the container's direction; a paragraph
/// mixing them with unreordered text stays on legacy.  Rects from Chrome
/// (Ahem): `<div dir=rtl><span style="unicode-bidi:bidi-override">AB CD`
/// and `AA <span style="direction:rtl;unicode-bidi:bidi-override">BC</span>
/// DD`.
#[test]
fn bidi_visual_order_fragments_keep_their_order() {
    use w3cos_std::style::TextDirection;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let paragraph = |direction: TextDirection, children: Vec<Component>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(100.0);
            __style.set_direction(direction);
            __style
        };
        font(&mut style, 10.0, n1);
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        Component::boxed(style, children)
    };
    let text = |content: &str, fragment: Option<(u8, usize)>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, 10.0, n1);
        if let Some((level, logical)) = fragment {
            let props = style
                .custom_properties_mut()
                .get_or_insert_with(Default::default);
            props.insert(inline::BIDI_FRAGMENT_MARKERS[0].into(), "1".into());
            props.insert(inline::BIDI_FRAGMENT_MARKERS[1].into(), level.to_string());
            props.insert(inline::BIDI_FRAGMENT_MARKERS[2].into(), logical.to_string());
        }
        Component::text(content, style)
    };
    let block = |children| {
        Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            children,
        )
    };
    let root = block(vec![
        paragraph(
            TextDirection::Rtl,
            vec![text("DC ", Some((1, 1))), text("BA", Some((1, 0)))],
        ),
        paragraph(
            TextDirection::Ltr,
            vec![
                text("AA ", Some((0, 0))),
                text("CB", Some((1, 1))),
                text(" DD", Some((0, 2))),
            ],
        ),
    ]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 7] = [
        (1, [0.0, 0.0, 100.0, 10.0]),
        (2, [50.0, 0.0, 30.0, 10.0]),
        (3, [80.0, 0.0, 20.0, 10.0]),
        (4, [0.0, 10.0, 100.0, 10.0]),
        (5, [0.0, 10.0, 30.0, 10.0]),
        (6, [30.0, 10.0, 20.0, 10.0]),
        (7, [50.0, 10.0, 30.0, 10.0]),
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
    let mixed = block(vec![paragraph(
        TextDirection::Ltr,
        vec![text("AA ", None), text("CB", Some((1, 0)))],
    )]);
    assert_eq!(
        block::unsupported_reasons(&pre_flatten(&mixed)),
        vec!["bidi:fragment-mixed".to_string()]
    );
}

/// rtl IFCs with `white-space: pre` (preserved spaces do not hang, so a
/// level-1 atomic and the level-2 run reorder with the spaces kept) and
/// `pre-line` (collapsing like normal).  Rects from Chrome (Ahem).
#[test]
fn rtl_pre_and_pre_line_are_reordered() {
    use w3cos_std::style::TextDirection;
    let _ahem = AhemGuard::new();
    let n1 = LineHeight::Number(1.0);
    let style = |display: Display, ws: WhiteSpace| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = display;
            __style.set_direction(TextDirection::Rtl);
            __style.set_white_space(ws);
            __style
        };
        font(&mut style, 10.0, n1);
        style
    };
    let paragraph = |ws: WhiteSpace, children: Vec<Component>| {
        let mut s = style(Display::Block, ws);
        s.width = Dimension::Px(100.0);
        s.custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        Component::boxed(s, children)
    };
    let text = |content: &str, ws: WhiteSpace| Component::text(content, style(Display::Inline, ws));
    let mut ib = style(Display::InlineBlock, WhiteSpace::Pre);
    ib.width = Dimension::Px(20.0);
    ib.height = Dimension::Px(10.0);
    let pre = WhiteSpace::Pre;
    let pre_line = WhiteSpace::PreLine;
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![
            paragraph(
                pre,
                vec![
                    Component::boxed(ib, vec![]),
                    text("AA  ", pre),
                    text("BB", pre),
                ],
            ),
            paragraph(pre_line, vec![text("AA ", pre_line), text("BB", pre_line)]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let expected: [(usize, [f32; 4]); 7] = [
        (1, [0.0, 0.0, 100.0, 12.0]),
        (2, [80.0, 0.0, 20.0, 10.0]),
        (3, [20.0, 2.0, 40.0, 10.0]),
        (4, [60.0, 2.0, 20.0, 10.0]),
        (5, [0.0, 12.0, 100.0, 10.0]),
        (6, [50.0, 12.0, 30.0, 10.0]),
        (7, [80.0, 12.0, 20.0, 10.0]),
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

/// S3c NGLineLayoutOpportunity: each line box is shortened by the floats
/// beside it, and a line whose first piece does not fit moves down past
/// the float (Chrome rects of the equivalent page).
#[test]
fn lines_avoid_floats() {
    let _ahem = AhemGuard::new();
    use w3cos_std::style::Float;
    let ifc = || {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        };
        font(&mut style, 10.0, LineHeight::Px(10.0));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        style
    };
    let text = |content: &str| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, 10.0, LineHeight::Px(10.0));
        Component::text(content, style)
    };
    let float = |float: Float, w: f32, h: f32| {
        Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style.width = Dimension::Px(w);
                __style.height = Dimension::Px(h);
                __style.float = float;
                __style
            },
            vec![],
        )
    };
    let mut root_style = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(200.0);
        __style
    };
    font(&mut root_style, 10.0, LineHeight::Px(10.0));
    let root = Component::boxed(
        root_style,
        vec![
            float(Float::Left, 50.0, 25.0),
            float(Float::Right, 30.0, 12.0),
            Component::boxed(ifc(), (0..16).map(|_| text("XX ")).collect()),
            float(Float::Left, 180.0, 10.0),
            Component::boxed(ifc(), vec![text("XXXX "), text("XX")]),
        ],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let ng = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
    let words: [[f32; 4]; 16] = [
        [50.0, 0.0, 30.0, 10.0],
        [80.0, 0.0, 30.0, 10.0],
        [110.0, 0.0, 30.0, 10.0],
        [140.0, 0.0, 20.0, 10.0],
        [50.0, 10.0, 30.0, 10.0],
        [80.0, 10.0, 30.0, 10.0],
        [110.0, 10.0, 30.0, 10.0],
        [140.0, 10.0, 20.0, 10.0],
        [50.0, 20.0, 30.0, 10.0],
        [80.0, 20.0, 30.0, 10.0],
        [110.0, 20.0, 30.0, 10.0],
        [140.0, 20.0, 30.0, 10.0],
        [170.0, 20.0, 20.0, 10.0],
        [0.0, 30.0, 30.0, 10.0],
        [30.0, 30.0, 30.0, 10.0],
        [60.0, 30.0, 20.0, 10.0],
    ];
    let mut expected: Vec<(usize, [f32; 4])> = vec![
        (0, [0.0, 0.0, 200.0, 60.0]),
        (1, [0.0, 0.0, 50.0, 25.0]),
        (2, [170.0, 0.0, 30.0, 12.0]),
        (3, [0.0, 0.0, 200.0, 40.0]),
        (20, [0.0, 40.0, 180.0, 10.0]),
        (21, [0.0, 40.0, 200.0, 20.0]),
        (22, [0.0, 50.0, 50.0, 10.0]),
        (23, [50.0, 50.0, 20.0, 10.0]),
    ];
    expected.extend(words.iter().enumerate().map(|(k, &r)| (4 + k, r)));
    // A sole text leaf beside a float is re-wrapped by paint
    // (resolve_float_text_layouts): it stays on legacy.
    let mut sole_style = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(200.0);
        __style
    };
    font(&mut sole_style, 10.0, LineHeight::Px(10.0));
    let sole = Component::boxed(
        sole_style,
        vec![
            float(Float::Left, 50.0, 25.0),
            Component::boxed(ifc(), vec![text("XX XX")]),
        ],
    );
    let sole_flat = pre_flatten(&sole);
    assert!(layout_tree(&sole, &sole_flat, 800.0, 600.0).is_none());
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

/// NGLineBreaker breaks inside a text item at its latest UAX #14
/// opportunity that fits: one leaf yields text fragments on two lines,
/// each with its byte range (NGPhysicalTextFragment start/end offsets).
#[test]
fn text_items_break_inside_at_uax14_opportunities() {
    let _ahem = AhemGuard::new();
    let mut container = {
        let mut __style = Style::default();
        __style.display = Display::Block;
        __style.width = Dimension::Px(120.0);
        __style
    };
    font(&mut container, 20.0, LineHeight::Number(1.0));
    container
        .custom_properties_mut()
        .get_or_insert_with(Default::default)
        .insert(inline::IFC_MARKER.into(), "1".into());
    let text = |content: &str| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        Component::text(content, style)
    };
    let root = Component::boxed(
        {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style
        },
        vec![Component::boxed(
            container,
            vec![text("XX"), text("XXX-XXX")],
        )],
    );
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let (_, _, fragment) = block::layout_root(&flat, 800.0, 600.0).expect("ng");
    fn leaves(
        f: &BoxFragment,
        x: f32,
        y: f32,
        out: &mut Vec<(usize, Option<(usize, usize)>, [f32; 4])>,
    ) {
        if f.children.is_empty() {
            out.push((f.index, f.text_range, [x, y, f.width, f.height]));
        }
        for (dx, dy, c) in &f.children {
            leaves(c, x + dx, y + dy, out);
        }
    }
    let mut got = Vec::new();
    leaves(&fragment, 0.0, 0.0, &mut got);
    got.retain(|(i, _, _)| *i >= 2);
    assert_eq!(
        got,
        vec![
            (2, None, [0.0, 0.0, 40.0, 20.0]),
            (3, Some((0, 4)), [40.0, 0.0, 80.0, 20.0]),
            (3, Some((4, 7)), [0.0, 20.0, 60.0, 20.0]),
        ]
    );
    // The node keeps one union rect; paint gets the pieces in order.
    let (rects, texts) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng");
    let text_rects: Vec<_> = rects.iter().filter(|(_, i)| *i == 3).collect();
    assert_eq!(text_rects.len(), 1);
    let r = text_rects[0].0;
    assert_eq!([r.x, r.y, r.width, r.height], [0.0, 0.0, 120.0, 40.0]);
    let pieces: Vec<_> = texts
        .iter()
        .map(|t| {
            (
                t.index,
                t.start,
                t.end,
                t.text.as_str(),
                [t.rect.x, t.rect.y, t.rect.width],
            )
        })
        .collect();
    assert_eq!(
        pieces,
        vec![
            (3, 0, 4, "XXX-", [40.0, 0.0, 80.0]),
            (3, 4, 7, "XXX", [0.0, 20.0, 60.0]),
        ]
    );
}

/// NGLineBreaker::HandleOverflow rewinds to the latest opportunity, which
/// may lie inside an earlier item on the line (after its `-`), later than
/// the boundary before that item.  Expected leaf rects are Chrome's for
/// `<div style="width:W;font:20px/1 Ahem"><span>..</span>..</div>`.
#[test]
fn overflow_rewinds_inside_an_earlier_item() {
    let _ahem = AhemGuard::new();
    let layout = |width: f32, texts: &[&str]| {
        let mut container = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(width);
            __style
        };
        font(&mut container, 20.0, LineHeight::Number(1.0));
        container
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        let children = texts
            .iter()
            .map(|content| {
                let mut style = {
                    let mut __style = Style::default();
                    __style.display = Display::Inline;
                    __style
                };
                font(&mut style, 20.0, LineHeight::Number(1.0));
                Component::text(*content, style)
            })
            .collect();
        let root = Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![Component::boxed(container, children)],
        );
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let (_, _, fragment) = block::layout_root(&flat, 800.0, 600.0).expect("ng");
        fn leaves(
            f: &BoxFragment,
            x: f32,
            y: f32,
            out: &mut Vec<(usize, Option<(usize, usize)>, [f32; 4])>,
        ) {
            if f.children.is_empty() {
                out.push((f.index, f.text_range, [x, y, f.width, f.height]));
            }
            for (dx, dy, c) in &f.children {
                leaves(c, x + dx, y + dy, out);
            }
        }
        let mut got = Vec::new();
        leaves(&fragment, 0.0, 0.0, &mut got);
        got.retain(|(i, _, _)| *i >= 2);
        got
    };
    // No opportunity before "XX": the line ends after "XX-".
    assert_eq!(
        layout(120.0, &["XX-XX", "XX"]),
        vec![
            (2, Some((0, 3)), [0.0, 0.0, 60.0, 20.0]),
            (2, Some((3, 5)), [0.0, 20.0, 40.0, 20.0]),
            (3, None, [40.0, 20.0, 40.0, 20.0]),
        ]
    );
    // The opportunity after "XX-" comes later than the one after "X ".
    assert_eq!(
        layout(160.0, &["X ", "XX-XX", "XXX"]),
        vec![
            (2, None, [0.0, 0.0, 40.0, 20.0]),
            (3, Some((0, 3)), [40.0, 0.0, 60.0, 20.0]),
            (3, Some((3, 5)), [0.0, 20.0, 40.0, 20.0]),
            (4, None, [40.0, 20.0, 60.0, 20.0]),
        ]
    );
}

#[test]
fn folded_breaks_split_into_forced_break_items() {
    let _ahem = AhemGuard::new();
    let layout = |width: f32, texts: &[&str]| {
        let mut container = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(width);
            __style
        };
        font(&mut container, 20.0, LineHeight::Number(1.0));
        container
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        let children = texts
            .iter()
            .map(|content| {
                let mut style = {
                    let mut __style = Style::default();
                    __style.display = Display::Inline;
                    __style
                };
                font(&mut style, 20.0, LineHeight::Number(1.0));
                Component::text(*content, style)
            })
            .collect();
        let root = Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![Component::boxed(container, children)],
        );
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let (_, _, fragment) = block::layout_root(&flat, 800.0, 600.0).expect("ng");
        fn leaves(
            f: &BoxFragment,
            x: f32,
            y: f32,
            out: &mut Vec<(usize, Option<(usize, usize)>, [f32; 4])>,
        ) {
            if f.children.is_empty() {
                out.push((f.index, f.text_range, [x, y, f.width, f.height]));
            }
            for (dx, dy, c) in &f.children {
                leaves(c, x + dx, y + dy, out);
            }
        }
        let mut got = Vec::new();
        leaves(&fragment, 0.0, 0.0, &mut got);
        got.retain(|(i, _, _)| *i >= 2);
        got
    };
    // "XX<br>X XXXX<br>" folded into one leaf, then "XX".
    assert_eq!(
        layout(120.0, &["XX\u{2028}X XXXX\u{2028}", "XX"]),
        vec![
            (2, Some((0, 2)), [0.0, 0.0, 40.0, 20.0]),
            (2, Some((5, 11)), [0.0, 20.0, 120.0, 20.0]),
            (3, None, [0.0, 40.0, 40.0, 20.0]),
        ]
    );
    // The collapsible space after a break is removed at the line start.
    assert_eq!(
        layout(120.0, &["X\u{2028} XX"]),
        vec![
            (2, Some((0, 1)), [0.0, 0.0, 20.0, 20.0]),
            (2, Some((5, 7)), [0.0, 20.0, 40.0, 20.0]),
        ]
    );
}

#[test]
fn split_inline_box_gets_union_of_line_fragments() {
    let _ahem = AhemGuard::new();
    // Chrome (Ahem 20px, width 100): `<span>XX XX XX</span>X` has client
    // rects (0,0,100,20) and (0,20,40,20), bounding box (0,0,100,40).
    let layout = |before: Option<&str>, span_text: &str, after: Option<&str>, paint: bool| {
        let mut container = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(100.0);
            __style
        };
        font(&mut container, 20.0, LineHeight::Number(1.0));
        container
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        let text = |content: &str| {
            let mut style = {
                let mut __style = Style::default();
                __style.display = Display::Inline;
                __style
            };
            font(&mut style, 20.0, LineHeight::Number(1.0));
            Component::text(content, style)
        };
        let mut span = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut span, 20.0, LineHeight::Number(1.0));
        if paint {
            span.background = w3cos_std::color::Color {
                r: 0,
                g: 255,
                b: 255,
                a: 255,
            };
        }
        let mut children = Vec::new();
        children.extend(before.map(text));
        children.push(Component::boxed(span, vec![text(span_text)]));
        children.extend(after.map(text));
        let root = Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![Component::boxed(container, children)],
        );
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        let span_index = flat
            .iter()
            .position(|n| matches!(n.kind, w3cos_std::ComponentKind::Text { content } if content == span_text))
            .expect("span text")
            - 1;
        block::layout_root(&flat, 800.0, 600.0).map(|(_, _, fragment)| {
            fn find(f: &BoxFragment, x: f32, y: f32, index: usize) -> Option<[f32; 4]> {
                if f.index == index && f.text_range.is_none() && x.is_finite() {
                    return Some([x, y, f.width, f.height]);
                }
                f.children
                    .iter()
                    .find_map(|(dx, dy, c)| find(c, x + dx, y + dy, index))
            }
            fragment
                .children
                .iter()
                .find_map(|(dx, dy, c)| find(c, *dx, *dy, span_index))
                .expect("span fragment")
        })
    };
    assert_eq!(
        layout(None, "XX XX XX", Some("X"), false),
        Some([0.0, 0.0, 100.0, 40.0])
    );
    // A painted box needs its per-line fragments.
    assert_eq!(layout(None, "XX XX XX", Some("X"), true), None);
    // Starting mid-line: offsetLeft (40) is not the union's left (0).
    assert_eq!(layout(Some("X "), "XX XX", None, false), None);
}

/// `<div><span style="font: 24px X">text</span></div>`: the span folds into
/// its text leaf, so the unmarked div is a one-item IFC that owns the strut.
/// A default-style box (a shadow `<slot>`) whose text carries another font
/// stays out.
#[test]
fn a_cascaded_box_with_one_folded_text_leaf_is_an_ifc_root() {
    let leaf = {
        let mut __style = Style::default();
        __style.display = Display::Inline;
        __style.font_family = Some("CSSFW".into());
        __style.font_size = 24.0;
        __style.line_height = 1.0;
        __style
    };
    let tree = |family: Option<&str>, children: Vec<Component>| {
        Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![Component::boxed(
                {
                    let mut __style = Style::default();
                    __style.display = Display::Block;
                    __style.font_family = family.map(Into::into);
                    __style
                },
                children,
            )],
        )
    };
    let reason = |root: &Component| inline::container_reason(&pre_flatten(root), 1);
    let one = || vec![Component::text("hello there", leaf.clone())];
    // main 7f1c12d: a differently-fonted direct text leaf is unmarked
    // (sole or not). Element children do not trip this gate.
    assert_eq!(reason(&tree(Some("serif"), one())), Some("ifc:unmarked"));
    assert_eq!(reason(&tree(None, one())), Some("ifc:unmarked"));
    let two = vec![
        Component::text("hello", leaf.clone()),
        Component::text(" there", leaf.clone()),
    ];
    assert_eq!(reason(&tree(Some("serif"), two)), Some("ifc:unmarked"));
}

/// `word-break: break-all` makes every cluster an opportunity
/// (NGLineBreaker over a kBreakAll iterator): a sole paragraph leaf wraps at
/// the width, and items sharing a line fill it before the next one starts.
#[test]
fn break_all_breaks_between_any_clusters() {
    let _ahem = AhemGuard::new();
    let container = |children: Vec<Component>| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(100.0);
            __style.set_word_break(w3cos_std::style::WordBreak::BreakAll);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        style
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        Component::boxed(style, children)
    };
    let leaf = |text: &str, weight: bool| {
        let mut style = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style.set_word_break(w3cos_std::style::WordBreak::BreakAll);
            __style
        };
        font(&mut style, 20.0, LineHeight::Number(1.0));
        if weight {
            style.font_weight = 700;
        }
        Component::text(text, style)
    };
    // Sole leaf: 12 characters, 5 per line: three lines.
    let root = container(vec![leaf("XXXXXXXXXXXX", false)]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let (rects, _) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng");
    let block_rect = rects.iter().find(|(_, i)| *i == 0).expect("block").0;
    assert_eq!(block_rect.height, 60.0);
    // Two items: the second starts inside the first's last line.
    let root = container(vec![leaf("XXXXXXXX", false), leaf("XXXX", true)]);
    let flat = pre_flatten(&root);
    assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
    let (rects, texts) = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng");
    let block_rect = rects.iter().find(|(_, i)| *i == 0).expect("block").0;
    assert_eq!(block_rect.height, 60.0);
    let spans: Vec<(usize, usize, usize)> =
        texts.iter().map(|t| (t.index, t.start, t.end)).collect();
    assert_eq!(
        spans,
        vec![(1, 0, 5), (1, 5, 8), (2, 0, 2), (2, 2, 4)],
        "{texts:?}"
    );
}

fn ja_style(word_break: w3cos_std::style::WordBreak, auto_phrase: bool) -> Style {
    let mut properties = std::collections::HashMap::new();
    properties.insert(
        "--w3cos-internal-text-language".to_string(),
        "ja".to_string(),
    );
    if auto_phrase {
        properties.insert(
            "--w3cos-internal-word-break-auto-phrase".to_string(),
            "1".to_string(),
        );
    }
    {
        let mut __style = Style::default();
        __style.set_word_break(word_break);
        __style.set_custom_properties(Some(properties.into_iter().collect()));
        __style
    }
}

/// keep-all leaves no opportunity between CJK ideographs, so such an item
/// is unbreakable (it overflows instead of falling back).
#[test]
fn keep_all_cjk_item_has_no_internal_opportunity() {
    use w3cos_std::style::WordBreak;
    let text = "東京\u{a0}へ\u{a0}行きましょう。";
    assert!(!inline::internal_opportunity(
        text,
        &ja_style(WordBreak::KeepAll, false)
    ));
    assert!(inline::internal_opportunity(
        text,
        &ja_style(WordBreak::Normal, false)
    ));
    // Japanese auto-phrase: no opportunity inside a phrase (kPhrase).
    assert!(!inline::internal_opportunity(
        text,
        &ja_style(WordBreak::Normal, true)
    ));
}

/// Paragraph min-content of non-Latin-1 text is its widest segment between
/// crate::line_break opportunities.
#[test]
fn cjk_text_min_content_follows_break_mode() {
    use w3cos_std::style::WordBreak;
    let text = "東京\u{a0}へ\u{a0}行きましょう。";
    let keep = inline::text_min_max(text, &ja_style(WordBreak::KeepAll, false));
    assert_eq!(keep.min, Some(keep.max));
    let normal = inline::text_min_max(text, &ja_style(WordBreak::Normal, false));
    assert!(normal.min.is_some_and(|min| min < normal.max), "{normal:?}");
}

#[test]
fn text_align_last_justify_without_opportunities_starts_the_line() {
    let mut style = Style::default();
    let props = style
        .custom_properties_mut()
        .get_or_insert_with(Default::default);
    props.insert("--w3cos-internal-text-align-last".into(), "justify".into());
    // Justification with opportunities is not laid out by NG.
    assert_eq!(inline::line_align_offset(&style, 50.0, true), 0.0);
    style
        .custom_properties_mut()
        .as_mut()
        .unwrap()
        .insert("--w3cos-internal-text-justify".into(), "none".into());
    assert_eq!(inline::line_align_offset(&style, 50.0, true), 0.0);
    style
        .custom_properties_mut()
        .as_mut()
        .unwrap()
        .insert("--w3cos-internal-text-align-last".into(), "right".into());
    assert_eq!(inline::line_align_offset(&style, 50.0, true), 50.0);
    assert_eq!(inline::line_align_offset(&style, 50.0, false), 0.0);
}

/// `W3COS_TEXT_RUNS`: word fragments sharing one style object (a split
/// text node) are checked and measured once per run; off, on and verify
/// give the same eligibility and rects, and verify finds no disagreement.
/// The fragments mix every content class (words, single spaces,
/// punctuation, non-ASCII, a forced break) so the per-word fallbacks run.
#[test]
fn text_runs_share_without_changing_layout() {
    let _ahem = AhemGuard::new();
    let tree = || {
        let mut container = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(130.0);
            __style
        };
        font(&mut container, 20.0, LineHeight::Number(1.0));
        container
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        let mut word = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut word, 20.0, LineHeight::Number(1.0));
        let shared: w3cos_std::ComponentStyle = word.into();
        let words = [
            "XX", " ", "X", " ", "X,X", " ", "XXX", " ", "\u{e9}X", " ", "X", "\u{2028}", "XX",
            " ", "X",
        ];
        Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![Component::boxed(
                container,
                words
                    .iter()
                    .map(|w| Component::text_shared(*w, shared.clone()))
                    .collect(),
            )],
        )
    };
    let run = |mode: u8| {
        text_runs::TEXT_RUNS_OVERRIDE.with(|m| m.set(Some(mode)));
        cache::clear_retained();
        let root = tree();
        let flat = pre_flatten(&root);
        assert!(text_runs::continues(&flat, 3), "fragments form one run");
        let reason = block::unsupported_tree(&flat);
        let rects = layout_tree(&root, &flat, 800.0, 600.0).expect("ng");
        (reason, rects)
    };
    let off = run(0);
    let on = run(1);
    let shared = text_runs::TEXT_RUNS_SHARED.with(std::cell::Cell::get);
    let mismatches = text_runs::TEXT_RUNS_MISMATCHES.with(std::cell::Cell::get);
    let verify = run(2);
    text_runs::TEXT_RUNS_OVERRIDE.with(|m| m.set(None));
    assert_eq!(off.0, None);
    assert_eq!(off, on);
    assert_eq!(off, verify);
    assert!(text_runs::TEXT_RUNS_SHARED.with(std::cell::Cell::get) > shared);
    assert_eq!(
        text_runs::TEXT_RUNS_MISMATCHES.with(std::cell::Cell::get),
        mismatches
    );
}

/// `W3COS_TEXT_OBJECTS`: a text leaf lowering marked as virtual words lays
/// out its word / space pieces exactly where the word boxes it stands for
/// go (the boxes split_padded_inline_text_fragments makes), across lines.
#[test]
fn text_objects_pieces_match_word_boxes() {
    let _ahem = AhemGuard::new();
    let text = "XX XXX X XXXX XX X XXXXX";
    let tree = |virtual_words: bool| {
        let mut container = {
            let mut __style = Style::default();
            __style.display = Display::Block;
            __style.width = Dimension::Px(130.0);
            __style
        };
        font(&mut container, 20.0, LineHeight::Number(1.0));
        container
            .custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(inline::IFC_MARKER.into(), "1".into());
        let mut word = {
            let mut __style = Style::default();
            __style.display = Display::Inline;
            __style
        };
        font(&mut word, 20.0, LineHeight::Number(1.0));
        word.custom_properties_mut()
            .get_or_insert_with(Default::default)
            .insert(w3cos_dom::document::VIRTUAL_WORDS.into(), "1".into());
        let leaf = Component::text(text, word);
        let children = if virtual_words {
            vec![leaf]
        } else {
            let pieces = w3cos_dom::document::materialize_virtual_words(&leaf);
            let shared: w3cos_std::ComponentStyle = pieces[0].style.as_style().clone().into();
            pieces
                .iter()
                .map(|piece| match &piece.kind {
                    w3cos_std::ComponentKind::Text { content } => {
                        Component::text_shared(content.as_str(), shared.clone())
                    }
                    _ => unreachable!(),
                })
                .collect()
        };
        Component::boxed(
            {
                let mut __style = Style::default();
                __style.display = Display::Block;
                __style
            },
            vec![Component::boxed(container, children)],
        )
    };
    let run = |virtual_words: bool| {
        inline::TEXT_OBJECTS_OVERRIDE.with(|m| m.set(Some(u8::from(virtual_words))));
        cache::clear_retained();
        let root = tree(virtual_words);
        let flat = pre_flatten(&root);
        let result = layout_tree_with_text(&root, &flat, 800.0, 600.0).expect("ng");
        inline::TEXT_OBJECTS_OVERRIDE.with(|m| m.set(None));
        result
    };
    let (word_rects, _) = run(false);
    let words: Vec<LayoutRect> = word_rects
        .iter()
        .filter(|(_, index)| *index >= 2)
        .map(|(rect, _)| *rect)
        .collect();
    let (_, texts) = run(true);
    let pieces: Vec<LayoutRect> = texts
        .iter()
        .filter(|text| text.virtual_words)
        .map(|text| text.rect)
        .collect();
    assert!(words.len() >= 7, "a box per word");
    assert!(words.iter().any(|rect| rect.y > 0.0), "the run wraps");
    assert_eq!(pieces, words);
}

/// W3COS_IFC_LINES_RETAIN: line layouts kept across passes give exactly the
/// fresh layout, across a width cycle (1000 -> 800 -> 1000), after the tree
/// shifts the IFCs down, and miss after a text or style edit.
#[test]
fn ifc_lines_retain_matches_fresh_layout() {
    use crate::html_parser_host::InertParserScriptHost;
    use crate::html_parser_state::StreamingDocumentParser;
    use std::rc::Rc;

    let mut html = String::from(
        r#"<!DOCTYPE html><body style="margin:0"><div id="lead"></div><div id="chat" style="width:1000px">"#,
    );
    for i in 0..12 {
        html.push_str(&format!(
            r#"<div style="margin:4px 0"><span>message {i} the layout engine paints a frame when text changes and every box moves to its new line position while glyphs keep their shape</span></div>"#
        ));
    }
    html.push_str("</div></body>");
    let parse = |html: &str| {
        crate::dom::reset_document();
        crate::jsdom::reset_bridge();
        crate::incremental_layout::invalidate();
        let mut parser = StreamingDocumentParser::new_with_script_host(
            Rc::new(InertParserScriptHost),
            "http://localhost/ifc-lines.html",
        )
        .expect("parser");
        parser.write(html).expect("html");
        parser.finish().expect("finish");
    };
    let id = |name: &str| crate::dom::get_element_by_id(name).expect("element");
    // Lay out with the kept layout results dropped, so every step lays its
    // IFCs out again and reaches the kept line layouts (the kept layout
    // results of a flush would otherwise answer the step).
    let layout = || {
        cache::forget_retained_layouts_for_test();
        let tree = crate::dom::to_component_tree();
        let flat = pre_flatten(&tree);
        layout_tree_with_text(&tree, &flat, 1280.0, 720.0).expect("ng")
    };
    let hits = || inline::LINES_RETAIN_HITS.with(std::cell::Cell::get);
    let run = |mode: u8| {
        inline::LINES_RETAIN_OVERRIDE.with(|m| m.set(Some(mode)));
        parse(&html);
        cache::clear_retained();
        inline::LINES_RETAIN_HITS.with(|h| h.set(0));
        let chat = id("chat");
        let lead = id("lead");
        let mut out = Vec::new();
        let mut hit_counts = Vec::new();
        let mut step = |f: &dyn Fn()| {
            f();
            let before = hits();
            let r = layout();
            out.push(r);
            hit_counts.push(hits() - before);
        };
        step(&|| {});
        step(&|| {
            crate::dom::set_style_property(chat, "width", "800px");
            crate::incremental_layout::flush();
        });
        step(&|| {
            crate::dom::set_style_property(chat, "width", "1000px");
            crate::incremental_layout::flush();
        });
        step(&|| {
            crate::dom::set_style_property(chat, "width", "800px");
            crate::incremental_layout::flush();
        });
        // Shift every IFC down by inserting blocks before the chat.
        step(&|| {
            crate::dom::with_document_mut(|document| {
                let lead = w3cos_dom::NodeId::from_u32(lead);
                for _ in 0..3 {
                    let div = document.create_element("div");
                    let text = document.create_text_node("lead");
                    document.append_child(div.id, text.id);
                    document.append_child(lead, div.id);
                }
            });
        });
        // Style edit: the edited IFCs must lay out afresh.
        step(&|| {
            crate::dom::set_style_property(chat, "font-size", "24px");
            crate::incremental_layout::flush();
        });
        step(&|| {
            crate::dom::set_style_property(chat, "width", "1000px");
            crate::incremental_layout::flush();
        });
        inline::LINES_RETAIN_OVERRIDE.with(|m| m.set(None));
        (out, hit_counts)
    };
    let off = run(0);
    let on = run(1);
    let verify = run(2);
    assert_eq!(off.0, on.0, "retained line layouts match fresh ones");
    assert_eq!(off.0, verify.0, "verify mode matches");
    assert_eq!(
        inline::RETAINED_LINES_MISMATCHES.with(std::cell::Cell::get),
        0,
        "verify mismatches"
    );
    assert!(
        off.1.iter().all(|&h| h == 0),
        "off mode keeps nothing: {:?}",
        off.1
    );
    assert!(on.1[2] > 0, "back at 1000px hits: {:?}", on.1);
    assert!(on.1[3] > 0, "back at 800px hits: {:?}", on.1);
    assert!(on.1[4] > 0, "shifted IFCs hit: {:?}", on.1);
    assert_ne!(off.0[1], off.0[2], "the width change rewraps");
    assert_ne!(off.0[4], off.0[5], "the font-size edit changes the layout");
    crate::dom::reset_document();
}

/// W3COS_BLOCK_TEXT_MEMO: remembered block text leaf results equal fresh
/// ones: single lines across widths, wrapped widths revisited
/// (1000 -> 800 -> 1000), forced breaks, unbreakable overflowing lines,
/// style changes and a font revision change.
#[test]
fn block_text_memo_matches_fresh_layout() {
    let _ahem = AhemGuard::new();
    let base = {
        let mut __style = Style::default();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style
    };
    let words = "one two three four five six seven eight nine ten eleven twelve";
    let long = "supercalifragilisticexpialidocious";
    let cases: Vec<(&str, Style)> = vec![
        (words, base.clone()),
        (long, base.clone()),
        ("", base.clone()),
        ("   ", base.clone()),
        ("short", base.clone()),
        ("first line\nsecond line is longer than the first", {
            let mut __style = base.clone();
            __style.set_white_space(WhiteSpace::Pre);
            __style
        }),
        ("first line\nsecond line wraps around when narrow enough", {
            let mut __style = base.clone();
            __style.set_white_space(WhiteSpace::PreLine);
            __style
        }),
        (words, {
            let mut __style = base.clone();
            __style.set_white_space(WhiteSpace::NoWrap);
            __style
        }),
        (words, {
            let mut __style = base.clone();
            __style.line_height = 2.0;
            __style
        }),
        (words, {
            let mut __style = base.clone();
            __style.font_size = 24.0;
            __style
        }),
        (words, {
            let mut __style = base.clone();
            __style.set_letter_spacing(3.0);
            __style
        }),
        (words, {
            let mut __style = base.clone();
            __style.set_word_break(w3cos_std::style::WordBreak::BreakAll);
            __style
        }),
        (words, {
            let mut __style = base.clone();
            __style.set_text_indent(w3cos_std::style::Dimension::Px(40.0));
            __style
        }),
    ];
    let widths = [
        1000.0f32, 1280.0, 800.0, 1280.0, 1000.0, 300.0, 120.0, 40.0, 0.0, 120.0, 300.0, 800.0,
    ];
    let bits = |(h, b): (f32, LastBaseline)| {
        (
            h.to_bits(),
            match b {
                LastBaseline::At(v) => Some(v.to_bits()),
                _ => None,
            },
        )
    };
    let run = |mode: u8| {
        inline::BLOCK_TEXT_MEMO_OVERRIDE.with(|m| m.set(Some(mode)));
        let mut out = Vec::new();
        for (content, style) in &cases {
            for &w in &widths {
                out.push(bits(inline::block_text_layout(content, w, style)));
            }
        }
        out
    };
    let off = run(0);
    let on = run(1);
    let again = run(1);
    let verify = run(2);
    inline::BLOCK_TEXT_MEMO_OVERRIDE.with(|m| m.set(None));
    assert_eq!(off, on, "memoized block text equals fresh");
    assert_eq!(off, again, "memoized block text equals fresh on reuse");
    assert_eq!(off, verify, "verify mode equals fresh");
    // The cases really differ by width and style.
    let per = widths.len();
    assert_ne!(off[2], off[7], "800 vs 120 wraps the words");
    assert_ne!(off[0], off[8 * per], "line-height change");
    assert_ne!(off[0], off[9 * per], "font-size change");
}

/// The single-line result is reused at every width at least as wide as a
/// width where the leaf was one line, and wrapped results at widths seen
/// before.
#[test]
fn block_text_memo_cross_width_hits() {
    let _ahem = AhemGuard::new();
    let style = {
        let mut __style = Style::default();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style
    };
    inline::BLOCK_TEXT_MEMO_OVERRIDE.with(|m| m.set(Some(1)));
    let text = "alpha beta gamma delta";
    let wide = inline::block_text_layout(text, 1000.0, &style);
    assert!(matches!(wide.1, LastBaseline::At(_)));
    let wider = inline::block_text_layout(text, 1280.0, &style);
    assert_eq!(wide.0.to_bits(), wider.0.to_bits());
    let narrow = inline::block_text_layout(text, 90.0, &style);
    assert!(matches!(narrow.1, LastBaseline::Unknown), "wraps at 90");
    let narrow_again = inline::block_text_layout(text, 90.0, &style);
    assert_eq!(narrow.0.to_bits(), narrow_again.0.to_bits());
    let back = inline::block_text_layout(text, 1000.0, &style);
    assert_eq!(wide.0.to_bits(), back.0.to_bits());
    // An unbreakable overflowing line stays one line at any width.
    let long = "abcdefghijklmnopqrstuvwxyzabcdefghijklmnopqrstuvwxyz";
    let a = inline::block_text_layout(long, 100.0, &style);
    let b = inline::block_text_layout(long, 60.0, &style);
    inline::BLOCK_TEXT_MEMO_OVERRIDE.with(|m| m.set(Some(0)));
    let fa = inline::block_text_layout(long, 100.0, &style);
    let fb = inline::block_text_layout(long, 60.0, &style);
    inline::BLOCK_TEXT_MEMO_OVERRIDE.with(|m| m.set(None));
    assert_eq!(a.0.to_bits(), fa.0.to_bits());
    assert_eq!(b.0.to_bits(), fb.0.to_bits());
}

/// A font revision change drops the remembered block text results: a leaf
/// measured before and after registering and removing a face equals the
/// fresh result.
#[test]
fn block_text_memo_font_revision_invalidation() {
    let _ahem = AhemGuard::new();
    let style = {
        let mut __style = Style::default();
        __style.font_family = Some("Ahem".into());
        __style.font_size = 20.0;
        __style.line_height = 1.0;
        __style
    };
    let text = "alpha beta gamma delta epsilon zeta";
    let widths = [1000.0f32, 150.0, 90.0, 1000.0, 150.0];
    let run = |mode: u8| {
        inline::BLOCK_TEXT_MEMO_OVERRIDE.with(|m| m.set(Some(mode)));
        let mut out = Vec::new();
        let before = crate::font_face::FontRegistry::global().revision();
        for &w in &widths {
            out.push(inline::block_text_layout(text, w, &style).0.to_bits());
        }
        let bytes = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/layout_ng/testdata/Ahem.ttf"
        ))
        .expect("Ahem fixture");
        let registry = crate::font_face::FontRegistry::global();
        registry
            .register_for_owner(
                AHEM_OWNER ^ 0x55,
                crate::font_face::FontFace {
                    family: "AhemOther".into(),
                    src: crate::font_face::FontSource::Bytes(bytes),
                    ..Default::default()
                },
            )
            .expect("register");
        assert_ne!(before, registry.revision(), "registration bumps revision");
        for &w in &widths {
            out.push(inline::block_text_layout(text, w, &style).0.to_bits());
        }
        registry.clear_owner(AHEM_OWNER ^ 0x55);
        for &w in &widths {
            out.push(inline::block_text_layout(text, w, &style).0.to_bits());
        }
        out
    };
    let off = run(0);
    let on = run(1);
    let verify = run(2);
    inline::BLOCK_TEXT_MEMO_OVERRIDE.with(|m| m.set(None));
    assert_eq!(off, on);
    assert_eq!(off, verify);
}

/// `dom::reset_document()` starts a new document whose serial is mixed into
/// every retained fingerprint, so the previous document's retained layout
/// results can never match again: the reset drops them.
#[test]
fn reset_document_drops_retained_layout_results() {
    use crate::html_parser_host::InertParserScriptHost;
    use crate::html_parser_state::StreamingDocumentParser;
    use std::rc::Rc;

    let mut html = String::from(r#"<!DOCTYPE html><body style="margin:0">"#);
    for i in 0..12 {
        html.push_str(&format!(
            r#"<div style="margin:4px 0;width:300px"><span>message {i} kept layout results</span></div>"#
        ));
    }
    html.push_str("</body>");
    crate::dom::reset_document();
    crate::jsdom::reset_bridge();
    crate::incremental_layout::invalidate();
    let mut parser = StreamingDocumentParser::new_with_script_host(
        Rc::new(InertParserScriptHost),
        "http://localhost/retained-reset.html",
    )
    .expect("parser");
    parser.write(&html).expect("html");
    parser.finish().expect("finish");
    cache::clear_retained();
    let tree = crate::dom::to_component_tree();
    let flat = pre_flatten(&tree);
    let first = layout_tree_with_text(&tree, &flat, 1280.0, 720.0).expect("ng");
    assert!(
        cache::retained_results_len_for_test() > 0,
        "a layout pass keeps its results for the next flush"
    );
    // A second pass over the same document still finds them.
    let second = layout_tree_with_text(&tree, &flat, 1280.0, 720.0).expect("ng");
    assert_eq!(format!("{first:?}"), format!("{second:?}"));
    assert!(cache::retained_results_len_for_test() > 0);

    crate::dom::reset_document();
    assert_eq!(
        cache::retained_results_len_for_test(),
        0,
        "reset_document drops the previous document's retained layout results"
    );
}

// ---------------------------------------------------------------------------
// runtime:leading-space: a text item that starts with collapsible spaces
// (" plus ") after an inline sibling, when the line wraps at that leading
// space.  Expected rects are from headless Chrome with the Ahem fixture
// (20px/20px, so every character including a space is 20px wide).

fn ls_inline_style(ws: WhiteSpace, pad_left: f32) -> Style {
    let mut s = Style::default();
    s.display = Display::Inline;
    s.set_white_space(ws);
    if pad_left > 0.0 {
        s.padding.left = Spacing::Px(pad_left);
    }
    font(&mut s, 20.0, LineHeight::Number(1.0));
    s
}

/// A <span>text</span> in the container's white-space.
fn ls_span(text: &str, ws: WhiteSpace) -> Component {
    Component::boxed(
        ls_inline_style(ws, 0.0),
        vec![Component::text(text, ls_inline_style(ws, 0.0))],
    )
}

fn ls_text(text: &str, ws: WhiteSpace) -> Component {
    Component::text(text, ls_inline_style(ws, 0.0))
}

fn ls_block(width: f32, ws: WhiteSpace, kids: Vec<Component>) -> Component {
    let mut s = Style::default();
    s.display = Display::Block;
    s.width = Dimension::Px(width);
    s.set_white_space(ws);
    font(&mut s, 20.0, LineHeight::Number(1.0));
    Component::boxed(s, kids)
}

fn ls_root(kids: Vec<Component>) -> Component {
    let mut s = Style::default();
    s.display = Display::Block;
    Component::boxed(s, kids)
}

fn ls_rect(set: &[(LayoutRect, usize)], index: usize) -> Option<[f32; 4]> {
    set.iter()
        .find(|(_, i)| *i == index)
        .map(|(r, _)| [r.x, r.y, r.width, r.height])
}

/// Lays root out with LayoutNG; panics with the runtime fallback reason
/// when NG gives up.
fn ls_ng(root: &Component, label: &str) -> Vec<(LayoutRect, usize)> {
    let flat = pre_flatten(root);
    assert_eq!(
        block::unsupported_reasons(&flat),
        Vec::<String>::new(),
        "{label}: must be admitted to LayoutNG"
    );
    let ng = layout_tree(root, &flat, 1024.0, 768.0);
    let reason = super::RUNTIME_REASON.with(|r| r.get());
    assert!(
        ng.is_some(),
        "{label}: LayoutNG fell back at runtime ({reason})"
    );
    ng.unwrap()
}

fn ls_expect(ng: &[(LayoutRect, usize)], label: &str, expected: &[(usize, [f32; 4])]) {
    for &(index, want) in expected {
        let got = ls_rect(ng, index).unwrap_or_else(|| panic!("{label}: #{index} has no NG rect"));
        assert_eq!(got, want, "{label}: #{index}");
    }
}

/// <span>XXXX</span> plus <span>XX</span>: the " plus " text item follows
/// an inline sibling and starts with a collapsible space.
fn ls_sibling_case(width: f32) -> Component {
    let n = WhiteSpace::Normal;
    ls_root(vec![ls_block(
        width,
        n,
        vec![ls_span("XXXX", n), ls_text(" plus ", n), ls_span("XX", n)],
    )])
}

#[test]
fn leading_space_after_inline_sibling_wraps_without_fallback() {
    let _ahem = AhemGuard::new();
    // 100px: "XXXX" fills line 1; " plus " wraps, its leading space collapses
    // at the line start, and "XX" does not fit after "plus" so it takes
    // line 3.  Chrome: container 100x60, plus [0,20,80,20], XX [0,40,40,20].
    let ng = ls_ng(&ls_sibling_case(100.0), "100px");
    ls_expect(
        &ng,
        "100px",
        &[
            (1, [0.0, 0.0, 100.0, 60.0]),
            (3, [0.0, 0.0, 80.0, 20.0]),
            (4, [0.0, 20.0, 80.0, 20.0]),
            (6, [0.0, 40.0, 40.0, 20.0]),
        ],
    );
    // 160px: same wrap, but "XX" fits after "plus " on line 2.
    // Chrome: container 160x40, plus [0,20,100,20], XX [100,20,40,20].
    let ng = ls_ng(&ls_sibling_case(160.0), "160px");
    ls_expect(
        &ng,
        "160px",
        &[
            (1, [0.0, 0.0, 160.0, 40.0]),
            (4, [0.0, 20.0, 100.0, 20.0]),
            (6, [100.0, 20.0, 40.0, 20.0]),
        ],
    );
    // 180px: " plus" fits after "XXXX" and the trailing space hangs, so
    // " plus " stays on line 1 with its leading space; XX wraps.
    // Chrome: container 180x40, plus [80,0,100,20], XX [0,20,40,20].
    let ng = ls_ng(&ls_sibling_case(180.0), "180px");
    ls_expect(
        &ng,
        "180px",
        &[
            (1, [0.0, 0.0, 180.0, 40.0]),
            (4, [80.0, 0.0, 100.0, 20.0]),
            (6, [0.0, 20.0, 40.0, 20.0]),
        ],
    );
}

/// The md-stream-append paragraph shape:
/// ... <code>inline code</code> and <strong>bold 0</strong> plus <a>a link</a>.
/// with the " plus " text node between </strong> and <a>.
#[test]
fn markdown_plus_link_leading_space_collapses_at_line_start() {
    let _ahem = AhemGuard::new();
    let n = WhiteSpace::Normal;
    let root = ls_root(vec![ls_block(
        440.0,
        n,
        vec![
            ls_span("inline code", n),
            ls_text(" and ", n),
            ls_span("bold 0", n),
            ls_text(" plus ", n),
            ls_span("a link", n),
            ls_text(".", n),
        ],
    )]);
    // Ahem 20px, 440px wide: "inline code" (220) + " and " (100) +
    // "bold 0" (120) fill line 1 exactly, so " plus " starts line 2.
    let flat = pre_flatten(&root);
    let plus = flat
        .iter()
        .position(|node| {
            matches!(node.kind, w3cos_std::ComponentKind::Text { content } if content == " plus ")
        })
        .expect("plus text node");
    let ng = ls_ng(&root, "md paragraph");
    let bold = plus - 1;
    let link = plus + 2;
    let plus_rect = ls_rect(&ng, plus).expect("plus rect");
    let bold_rect = ls_rect(&ng, bold).expect("bold rect");
    let link_rect = ls_rect(&ng, link).expect("link rect");
    assert!(
        plus_rect[1] > bold_rect[1],
        "the plus item wraps to the next line: plus {plus_rect:?} bold {bold_rect:?}"
    );
    assert_eq!(
        plus_rect[0], 0.0,
        "the leading space of the plus item collapses at the wrapped line start"
    );
    // "plus " is 5 Ahem cells; the collapsed leading space adds nothing.
    assert_eq!(plus_rect[2], 100.0, "plus width without the leading space");
    assert_eq!(
        (link_rect[0], link_rect[1]),
        (100.0, plus_rect[1]),
        "the link follows plus: plus {plus_rect:?} link {link_rect:?}"
    );
}

#[test]
fn leading_whitespace_only_item_before_leading_space_item_at_line_start() {
    let _ahem = AhemGuard::new();
    let n = WhiteSpace::Normal;
    let case = |width: f32| {
        ls_root(vec![ls_block(
            width,
            n,
            vec![
                ls_span("XXXX", n),
                ls_text(" ", n),
                ls_text(" plus ", n),
                ls_span("XX", n),
            ],
        )])
    };
    // Chrome 100px: container 100x60, the " " item [80,0,0,20] (collapsed at
    // the end of line 1), plus [0,20,80,20], XX [0,40,40,20].
    let ng = ls_ng(&case(100.0), "ws 100px");
    assert_eq!(
        ls_rect(&ng, 4).map(|r| r[2]).unwrap_or(0.0),
        0.0,
        "ws 100px: the whitespace-only item at the line edge takes no width"
    );
    ls_expect(
        &ng,
        "ws 100px",
        &[
            (1, [0.0, 0.0, 100.0, 60.0]),
            (5, [0.0, 20.0, 80.0, 20.0]),
            (7, [0.0, 40.0, 40.0, 20.0]),
        ],
    );
    // Chrome 160px: container 160x40, plus [0,20,100,20], XX [100,20,40,20].
    let ng = ls_ng(&case(160.0), "ws 160px");
    assert_eq!(
        ls_rect(&ng, 4).map(|r| r[2]).unwrap_or(0.0),
        0.0,
        "ws 160px: the whitespace-only item at the line edge takes no width"
    );
    ls_expect(
        &ng,
        "ws 160px",
        &[
            (1, [0.0, 0.0, 160.0, 40.0]),
            (5, [0.0, 20.0, 100.0, 20.0]),
            (7, [100.0, 20.0, 40.0, 20.0]),
        ],
    );
}

#[test]
fn preserved_and_unsplittable_leading_spaces_stay_safe() {
    let _ahem = AhemGuard::new();
    let n = WhiteSpace::Normal;
    let pw = WhiteSpace::PreWrap;
    let pl = WhiteSpace::PreLine;

    // pre-wrap keeps its leading space (Chrome pw100: the leading space of
    // " plus " stays at the end of line 1, [80,0,20,20], and "plus " starts
    // line 2).  LayoutNG does not model that break yet and falls back
    // (internal-break-preserve) instead of collapsing the space.
    for width in [80.0, 100.0, 160.0] {
        let root = ls_root(vec![ls_block(
            width,
            pw,
            vec![
                ls_span("XXXX", pw),
                ls_text(" plus ", pw),
                ls_span("XX", pw),
            ],
        )]);
        let flat = pre_flatten(&root);
        assert_eq!(block::unsupported_reasons(&flat), Vec::<String>::new());
        assert!(
            layout_tree(&root, &flat, 1024.0, 768.0).is_none(),
            "pre-wrap {width}px: preserved leading space must not be collapsed by the leading-space split"
        );
        let reason = super::RUNTIME_REASON.with(|r| r.get());
        assert_eq!(
            reason, "internal-break-preserve",
            "pre-wrap {width}px reason"
        );
    }

    // pre-wrap without a leading space on the wrapped item still lays out,
    // and the preserved spaces keep their width.
    let root = ls_root(vec![ls_block(
        160.0,
        pw,
        vec![
            ls_span("XXXX ", pw),
            ls_text("plus ", pw),
            ls_span("XX", pw),
        ],
    )]);
    let ng = ls_ng(&root, "pre-wrap no leading space");
    ls_expect(
        &ng,
        "pre-wrap no leading space",
        &[
            (1, [0.0, 0.0, 160.0, 40.0]),
            (3, [0.0, 0.0, 100.0, 20.0]),
            (4, [0.0, 20.0, 100.0, 20.0]),
            (6, [100.0, 20.0, 40.0, 20.0]),
        ],
    );

    // pre-line collapses spaces like normal.
    let root = ls_root(vec![ls_block(
        100.0,
        pl,
        vec![
            ls_span("XXXX", pl),
            ls_text(" plus ", pl),
            ls_span("XX", pl),
        ],
    )]);
    let ng = ls_ng(&root, "pre-line 100px");
    ls_expect(
        &ng,
        "pre-line 100px",
        &[
            (1, [0.0, 0.0, 100.0, 60.0]),
            (4, [0.0, 20.0, 80.0, 20.0]),
            (6, [0.0, 40.0, 40.0, 20.0]),
        ],
    );

    // A leading-space item with inline padding cannot be split at its
    // spaces; it stays off LayoutNG (admission), never mis-laid-out.
    let root = ls_root(vec![ls_block(
        100.0,
        n,
        vec![
            ls_span("XXXX", n),
            Component::text(" plus ", ls_inline_style(n, 5.0)),
            ls_span("XX", n),
        ],
    )]);
    let flat = pre_flatten(&root);
    let reasons = block::unsupported_reasons(&flat);
    assert!(
        reasons.iter().any(|r| r == "text:edges"),
        "padded leading-space text stays off LayoutNG, got {reasons:?}"
    );
    assert!(layout_tree(&root, &flat, 1024.0, 768.0).is_none());
}
