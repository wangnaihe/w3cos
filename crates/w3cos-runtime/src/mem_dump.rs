//! Optional retained-memory dump for headless measurement (`W3COS_MEM_DUMP`).

use w3cos_std::component::{Component, ComponentKind, EventAction};
use w3cos_std::style::Style;

use crate::paint_artifact::{PaintArtifact, PaintNode};

pub(crate) fn enabled() -> bool {
    std::env::var_os("W3COS_MEM_DUMP").is_some()
}

pub(crate) fn rss_hwm_kb() -> (u64, u64) {
    let Ok(status) = std::fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let mut rss = 0u64;
    let mut hwm = 0u64;
    for line in status.lines() {
        if let Some(value) = line.strip_prefix("VmRSS:") {
            rss = value
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        } else if let Some(value) = line.strip_prefix("VmHWM:") {
            hwm = value
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    (rss, hwm)
}

pub(crate) fn mark(phase: &str) {
    if !enabled() {
        return;
    }
    let (rss, hwm) = rss_hwm_kb();
    eprintln!("W3COS_MEM_PHASE phase={phase} rss_kb={rss} hwm_kb={hwm}");
}

fn kind_heap(kind: &ComponentKind) -> usize {
    match kind {
        ComponentKind::Text { content } => content.capacity(),
        ComponentKind::Button { label } => label.capacity(),
        ComponentKind::Image { src } => src.capacity(),
        ComponentKind::TextInput {
            value, placeholder, ..
        } => value.capacity() + placeholder.capacity(),
        ComponentKind::SvgDocument { source, .. } => source.capacity(),
        _ => 0,
    }
}

fn style_heap(style: &Style) -> usize {
    style
        .font_family
        .as_ref()
        .map(|family| family.capacity())
        .unwrap_or(0)
}

fn action_heap(action: &EventAction) -> usize {
    match action {
        EventAction::Notify(a, b) => a.capacity() + b.capacity(),
        EventAction::HistoryPush { path, .. } => path.capacity(),
        EventAction::FetchGet { url, .. } => url.capacity(),
        EventAction::SpeechRecognitionStart { lang, .. } => lang.capacity(),
        EventAction::Invoke {
            input_placeholder, ..
        } => input_placeholder.capacity(),
        _ => 0,
    }
}

pub(crate) fn component_bytes(node: &Component) -> usize {
    let mut bytes = std::mem::size_of::<Component>()
        + node.children.capacity() * std::mem::size_of::<Component>();
    bytes += kind_heap(&node.kind);
    bytes += style_heap(&node.style);
    bytes += action_heap(&node.on_click);
    for child in &node.children {
        bytes += component_bytes(child);
    }
    bytes
}

pub(crate) fn unique_component_styles(node: &Component) -> usize {
    fn walk(node: &Component, unique: &mut std::collections::HashSet<usize>) {
        unique.insert(std::sync::Arc::as_ptr(node.style.as_shared()) as usize);
        for child in &node.children {
            walk(child, unique);
        }
    }
    let mut unique = std::collections::HashSet::new();
    walk(node, &mut unique);
    unique.len()
}

fn paint_node_bytes(nodes: &[PaintNode]) -> usize {
    let mut bytes = nodes.len() * std::mem::size_of::<PaintNode>();
    for node in nodes {
        bytes += kind_heap(&node.kind);
        bytes += style_heap(&node.style);
    }
    bytes
}

pub(crate) fn dump_paint_artifact(artifact: &PaintArtifact) {
    if !enabled() {
        return;
    }
    let display_items = artifact.display_items.capacity()
        * std::mem::size_of::<crate::paint_artifact::DisplayItem>();
    let chunks =
        artifact.chunks.capacity() * std::mem::size_of::<crate::paint_artifact::PaintChunk>();
    let node_properties = artifact.node_properties.capacity()
        * std::mem::size_of::<crate::paint_artifact::PaintProperties>();
    let mut unique_styles = std::collections::HashSet::new();
    for node in &artifact.nodes {
        unique_styles.insert(std::sync::Arc::as_ptr(node.style.as_shared()) as usize);
    }
    eprintln!(
        "W3COS_MEM_PAINT nodes={} paint_node_bytes={} unique_styles={} display_items={} display_item_bytes={} chunks={} chunk_bytes={} node_properties={} property_bytes={} rects={} z_order={} text_fragment_slots={}",
        artifact.nodes.len(),
        paint_node_bytes(&artifact.nodes),
        unique_styles.len(),
        artifact.display_items.len(),
        display_items,
        artifact.chunks.len(),
        chunks,
        artifact.node_properties.len(),
        node_properties,
        artifact.rect_by_index.len(),
        artifact.z_order.len(),
        artifact.text_fragments.len(),
    );
}

pub(crate) fn dump_dom_and_js(phase: &str) {
    if !enabled() {
        return;
    }
    mark(phase);
    let report = crate::dom::with_document(|document| document.retained_memory_report());
    eprintln!("W3COS_MEM_DOM phase={phase} {report}");
    crate::jsdom::dump_js_dom_memory(phase);
    eprintln!(
        "W3COS_MEM_SIZEOF component={} paint_node={} style={} event_action={} layout_rect={}",
        std::mem::size_of::<Component>(),
        std::mem::size_of::<PaintNode>(),
        std::mem::size_of::<Style>(),
        std::mem::size_of::<EventAction>(),
        std::mem::size_of::<crate::layout::LayoutRect>(),
    );
}

pub(crate) fn resolve_all_computed_styles() {
    crate::dom::with_document(|document| document.warm_computed_styles());
}
