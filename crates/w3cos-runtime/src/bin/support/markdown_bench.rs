//! One shared chat fixture; distinct operations and timing boundaries.

use super::*;

const W: u32 = 800;
const H: u32 = 600;
const FULL_MESSAGES: usize = 200;
const FULL_UPDATES: usize = 25;
const CHUNK: &str = " appended text can wrap across lines";
const START: &str = "Streaming reply.";
const ORACLE_FONT_ENV: &str = "W3COS_MARKDOWN_ORACLE_FONT";
const ORACLE_FAMILY: &str = "MarkdownBenchMono";

fn pinned_font() -> Option<std::ffi::OsString> {
    env::var_os(ORACLE_FONT_ENV)
}

#[derive(Clone, Copy)]
pub(super) enum Phase {
    Geometry,
    Paint,
    Scroll,
}

impl Phase {
    pub(super) fn parse(arg: &str) -> Option<Self> {
        match arg {
            "geometry" => Some(Self::Geometry),
            "paint" => Some(Self::Paint),
            "scroll" => Some(Self::Scroll),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Geometry => "geometry",
            Self::Paint => "paint",
            Self::Scroll => "scroll",
        }
    }
}

fn fixture(messages: usize) -> String {
    use std::fmt::Write;
    let mut html = String::from(
        r#"<div id="chat" style="width:720px;height:480px;overflow:auto;overflow-anchor:none;background:white;color:#202020;font:14px/20px monospace">"#,
    );
    if pinned_font().is_some() {
        html = html.replace("monospace", ORACLE_FAMILY);
    }
    for i in 0..messages {
        let bg = if i % 2 == 0 { "#e6f0ff" } else { "#fafafa" };
        write!(
            html,
            r##"<div style="padding:4px 8px;background:{bg}"><p style="margin:0">Message {i}: a fixed history item with an <a href="#tail">inline link</a> and <code style="font-family:inherit">some_code()</code>.</p><ul style="margin:0"><li>List item</li></ul><pre style="margin:0;font-family:inherit"><code style="font-family:inherit">let value = {i};</code></pre></div>"##,
        )
        .unwrap();
    }
    write!(
        html,
        r#"<p id="reply" style="margin:0;padding:2px 8px;white-space:normal;background:#fff2d0">{START}</p><div id="tail" style="height:220px;background:#f0f0f0"></div></div>"#,
    )
    .unwrap();
    if pinned_font().is_none() {
        html = html
            .replace("<code style=\"font-family:inherit\">", "<code>")
            .replace(
                "<pre style=\"margin:0;font-family:inherit\">",
                "<pre style=\"margin:0\">",
            );
    }
    html
}

pub(super) fn browser_fixture() -> String {
    format!(
        r#"<!doctype html><meta charset="utf-8"><title>W3COS markdown chat benchmark</title><body style="margin:0">{}
<script>
const chat = document.getElementById('chat');
const reply = document.getElementById('reply');
const tail = document.getElementById('tail');
window.markdownBench = {{
  width: {W}, height: {H}, updates: {FULL_UPDATES},
  prepare(phase) {{ chat.scrollTop = phase === 'scroll' ? 0 : chat.scrollHeight; }},
  append(step) {{ reply.textContent = "{START}" + "{CHUNK}".repeat(step); }},
  geometry() {{ return tail.getBoundingClientRect().y; }},
  scroll(step) {{ chat.scrollTop = step % 2 === 0 ? 0 : 32; }},
}};
</script></body>"#,
        fixture(FULL_MESSAGES),
    )
}

fn lookup(document: &Value, id: &str) -> Value {
    let node = document.call_method("getElementById", vec![Value::string(id)]);
    assert!(jsdom::node_id_of(&node).is_some(), "missing #{id}");
    node
}

fn rect_y(element: &Value) -> f64 {
    element
        .call_method("getBoundingClientRect", vec![])
        .get_property("y")
        .to_number()
}

fn raster() -> Vec<u8> {
    let frame = headless::render_document_rgba_cpu(W, H).expect("chat CPU frame");
    assert_eq!(frame.rgba.len(), (W * H * 4) as usize);
    frame.rgba
}

// Used only after the clock stops; make interior shifts observable, not just
// changes in the RGBA buffer length or its total pixel intensity.
fn rgba_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf29ce484222325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
    })
}

fn run(phase: Phase, messages: usize, updates: usize) -> String {
    use std::fmt::Write;
    jsdom::reset_bridge();
    dom::reset_document();
    stylesheet::clear_rules();
    if let Some(path) = pinned_font() {
        use w3cos_runtime::font_face::{FontFace, FontRegistry, FontSource};
        let data = std::fs::read(path).expect("read oracle TTF");
        FontRegistry::global()
            .register(FontFace {
                family: ORACLE_FAMILY.to_owned(),
                src: FontSource::Bytes(data),
                ..FontFace::default()
            })
            .expect("register oracle TTF");
    }
    jsdom::set_viewport(f64::from(W), f64::from(H));
    let document = jsdom::document_value();
    let body = document.get_property("body");
    body.call_method(
        "setAttribute",
        vec![Value::string("style"), Value::string("margin:0")],
    );
    body.set_property("innerHTML", Value::string(&fixture(messages)));
    let chat = lookup(&document, "chat");
    let reply = lookup(&document, "reply");
    let tail = lookup(&document, "tail");
    let initial_scroll = match phase {
        Phase::Geometry | Phase::Paint => chat.get_property("scrollHeight").to_number(),
        Phase::Scroll => 0.0,
    };
    chat.set_property("scrollTop", Value::Number(initial_scroll));

    let (initial_y, initial_frame) = match phase {
        Phase::Geometry => (rect_y(&tail), 0),
        Phase::Paint | Phase::Scroll => (0.0, rgba_hash(&raster())),
    };
    let mut final_y = initial_y;
    let mut previous_frame = initial_frame;
    let mut changed_frames = 0;
    let mut samples_ns = Vec::with_capacity(updates);
    let mut flushes = Vec::new();
    let mut geometry_y = vec![initial_y];
    let mut geometry_scroll = Vec::new();
    if matches!(phase, Phase::Geometry) {
        geometry_scroll.push(chat.get_property("scrollTop").to_number());
    }

    for step in 1..=updates {
        match phase {
            Phase::Geometry | Phase::Paint => {
                // Build the input payload outside the timing bracket.
                let text = Value::string(&format!("{START}{}", CHUNK.repeat(step)));
                let started = Instant::now();
                reply.set_property("textContent", text);
                match phase {
                    Phase::Geometry => {
                        final_y = rect_y(&tail);
                        samples_ns.push(started.elapsed().as_nanos());
                        let stats = incremental_layout::last_flush_stats();
                        geometry_y.push(final_y);
                        geometry_scroll.push(chat.get_property("scrollTop").to_number());
                        flushes.push(format!(
                            "{{\"kind\":\"{}\",\"solved_nodes\":{}}}",
                            stats.kind, stats.solved_nodes,
                        ));
                    }
                    Phase::Paint => {
                        let image = raster();
                        samples_ns.push(started.elapsed().as_nanos());
                        let hash = rgba_hash(&image);
                        if hash != previous_frame {
                            changed_frames += 1;
                        }
                        previous_frame = hash;
                    }
                    Phase::Scroll => unreachable!(),
                }
            }
            Phase::Scroll => {
                let y = if step % 2 == 0 { 0.0 } else { 32.0 };
                let started = Instant::now();
                chat.set_property("scrollTop", Value::Number(y));
                let image = raster();
                samples_ns.push(started.elapsed().as_nanos());
                assert_eq!(chat.get_property("scrollTop").to_number(), y);
                let hash = rgba_hash(&image);
                if hash != previous_frame {
                    changed_frames += 1;
                }
                previous_frame = hash;
            }
        }
    }

    assert!(samples_ns.iter().all(|&ns| ns > 0));
    let mut report = format!(
        "{{\"fixture\":\"markdown-chat-v1\",\"phase\":\"{}\",\"history\":{messages},\"updates\":{updates},\"viewport\":[{W},{H}],\"requested_layout_mode\":\"{}\",\"median_ns\":{},\"samples_ns\":{}",
        phase.name(),
        w3cos_runtime::layout::layout_ng_mode_name(),
        median(&samples_ns),
        json_us(&samples_ns),
    );
    match phase {
        Phase::Geometry => {
            assert!(initial_y.is_finite() && final_y.is_finite() && final_y > initial_y);
            assert!(
                geometry_y
                    .iter()
                    .chain(&geometry_scroll)
                    .all(|x| x.is_finite()),
                "invalid geometry receipt",
            );
            write!(
                report,
                ",\"initial_y\":{initial_y},\"final_y\":{final_y},\"geometry_y\":{geometry_y:?},\"geometry_scroll\":{geometry_scroll:?},\"flushes\":[{}]",
                flushes.join(","),
            )
            .unwrap();
        }
        Phase::Paint | Phase::Scroll => {
            assert!(changed_frames > 0, "no visible change in {}", phase.name());
            if matches!(phase, Phase::Scroll) {
                assert_eq!(changed_frames, updates, "scroll ran without changing frame");
            }
            write!(
                report,
                ",\"changed_frames\":{changed_frames},\"initial_frame\":\"{initial_frame:016x}\",\"final_frame\":\"{previous_frame:016x}\"",
            )
            .unwrap();
        }
    }
    report.push('}');
    report
}

pub(super) fn full(phase: Phase) -> String {
    run(phase, FULL_MESSAGES, FULL_UPDATES) + "\n"
}

pub(super) fn smoke_child(phase: Phase) -> String {
    run(phase, 16, 3)
}

pub(super) fn full_geometry_receipt() -> String {
    launch("--markdown-phase", "geometry")
}

fn launch(flag: &str, value: &str) -> String {
    let exe = env::current_exe().expect("current exe");
    // A fresh process isolates the shared JS, layout and paint caches.
    let out = Command::new(exe)
        .arg(flag)
        .arg(value)
        .env("RUST_BACKTRACE", "1")
        .output()
        .expect("launch markdown benchmark child");
    assert!(
        out.status.success(),
        "markdown {value} failed: {}",
        String::from_utf8_lossy(&out.stderr),
    );
    let payload = String::from_utf8(out.stdout).expect("markdown benchmark JSON");
    payload.trim().to_owned()
}

pub(super) fn smoke() -> String {
    format!(
        "{{\"geometry\":{},\"paint\":{},\"scroll\":{}}}",
        launch("--child", "markdown-geometry"),
        launch("--child", "markdown-paint"),
        launch("--child", "markdown-scroll"),
    )
}
