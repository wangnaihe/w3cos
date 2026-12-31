use anyhow::Result;
use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use crate::dom;
use crate::paint_artifact::{PaintArtifact, PaintNode, reuse_or_clone_paint_nodes};
use crate::retained_layers::{CompositorOverrides, LayerPaintAction, RetainedLayerTree};
use crate::text_layout;
use crate::tile_manager::{TileManager, TileRequest};

#[cfg(any(
    feature = "cpu-render",
    all(feature = "skia", any(target_os = "ios", target_os = "android"))
))]
use std::rc::Rc;

#[cfg(feature = "gpu")]
use std::sync::Arc;
use w3cos_dom::host_runtime;
use winit::application::ApplicationHandler;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use winit::dpi::LogicalSize;
use winit::event::{
    ElementState, MouseButton, MouseScrollDelta, StartCause, TouchPhase, WindowEvent,
};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Window, WindowAttributes, WindowId};

/// Desktop startup size. Mobile windows must use the platform's native
/// fullscreen bounds; forcing a reference-device size clips other devices.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn default_logical_size() -> LogicalSize<f64> {
    let (width, height) = state::shell_viewport();
    LogicalSize::new(width as f64, height as f64)
}

/// `_NET_ACTIVE_WINDOW` is a no-op without a window manager. Xvfb is that
/// case, so also call `XSetInputFocus` when the handle is an X11 window.
/// Real window managers still get `Window::focus_window`.
#[cfg(target_os = "linux")]
fn claim_x11_keyboard_focus(window: &Window) {
    use std::ffi::{CStr, c_int, c_ulong, c_void};
    use std::sync::OnceLock;
    use winit::raw_window_handle::{
        HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle,
    };

    let Ok(window_handle) = window.window_handle() else {
        return;
    };
    let Ok(display_handle) = window.display_handle() else {
        return;
    };
    let RawWindowHandle::Xlib(xwindow) = window_handle.as_raw() else {
        return;
    };
    let RawDisplayHandle::Xlib(xdisplay) = display_handle.as_raw() else {
        return;
    };
    let Some(display) = xdisplay.display else {
        return;
    };
    let display = display.as_ptr();

    type LockFn = unsafe extern "C" fn(*mut c_void);
    type SetFn = unsafe extern "C" fn(*mut c_void, c_ulong, c_int, c_ulong) -> c_int;
    type FlushFn = unsafe extern "C" fn(*mut c_void) -> c_int;

    struct XlibFocus {
        lock: LockFn,
        unlock: LockFn,
        set_input_focus: SetFn,
        flush: FlushFn,
    }

    fn load() -> Option<XlibFocus> {
        unsafe fn lookup<T>(handle: *mut c_void, name: &[u8]) -> Option<T> {
            let symbol = CStr::from_bytes_with_nul(name).ok()?;
            let ptr = libc::dlsym(handle, symbol.as_ptr());
            if ptr.is_null() {
                None
            } else {
                Some(std::mem::transmute_copy(&ptr))
            }
        }
        unsafe {
            let handle = libc::dlopen(
                CStr::from_bytes_with_nul(b"libX11.so.6\0").ok()?.as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_GLOBAL,
            );
            if handle.is_null() {
                return None;
            }
            Some(XlibFocus {
                lock: lookup(handle, b"XLockDisplay\0")?,
                unlock: lookup(handle, b"XUnlockDisplay\0")?,
                set_input_focus: lookup(handle, b"XSetInputFocus\0")?,
                flush: lookup(handle, b"XFlush\0")?,
            })
        }
    }

    static FNS: OnceLock<Option<XlibFocus>> = OnceLock::new();
    let Some(fns) = FNS.get_or_init(load).as_ref() else {
        return;
    };
    const REVERT_TO_PARENT: c_int = 2;
    const CURRENT_TIME: c_ulong = 0;
    unsafe {
        (fns.lock)(display);
        (fns.set_input_focus)(display, xwindow.window, REVERT_TO_PARENT, CURRENT_TIME);
        (fns.flush)(display);
        (fns.unlock)(display);
    }
    if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
        eprintln!("[W3C OS][IME] XSetInputFocus window={}", xwindow.window);
    }
}

#[cfg(all(
    not(target_os = "linux"),
    not(any(target_os = "ios", target_os = "android"))
))]
fn claim_x11_keyboard_focus(_window: &Window) {}

fn default_window_attributes() -> WindowAttributes {
    let attributes = WindowAttributes::default().with_title("W3C OS");
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        attributes
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        attributes.with_inner_size(default_logical_size())
    }
}

#[cfg(feature = "skia")]
fn skia_backend_requested() -> bool {
    let requested = std::env::var("W3COS_RENDERER").ok();
    if requested.as_deref() == Some("skia") {
        return true;
    }
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        return !matches!(requested.as_deref(), Some("gpu" | "cpu"));
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    false
}

/// Physical backing-store size for the platform view.
///
/// winit's iOS `inner_size()` reports the safe-area rectangle, while wgpu's
/// raw UIKit handle targets the full-screen UIView. A safe-area-sized Metal
/// drawable is therefore stretched by Core Animation and distorts the scene.
/// Safe areas belong to CSS env(), not the GPU backing store.
fn window_backing_size(window: &Window) -> winit::dpi::PhysicalSize<u32> {
    #[cfg(target_os = "ios")]
    {
        window.outer_size()
    }
    #[cfg(not(target_os = "ios"))]
    {
        window.inner_size()
    }
}

#[cfg(feature = "gpu")]
fn gpu_aa_config() -> AaConfig {
    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        AaConfig::Area
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        AaConfig::Msaa16
    }
}

#[cfg(target_os = "ios")]
const IOS_CONTENT_INSET_TOP: f32 = 47.0;

#[cfg(not(target_os = "ios"))]
const IOS_CONTENT_INSET_TOP: f32 = 0.0;

#[cfg(target_os = "ios")]
fn update_safe_area_from_window(window: &Window, scale: f32) {
    if !w3cos_std::safe_area::is_enabled() {
        return;
    }
    if let Some(insets) = crate::ios_input::safe_area_insets(window) {
        w3cos_std::safe_area::set_insets(insets);
        return;
    }
    let outer = window.outer_size();
    let inner = window.inner_size();
    let pos = window
        .inner_position()
        .unwrap_or(winit::dpi::PhysicalPosition::new(0, 0));
    let top = pos.y as f32 / scale;
    let left = pos.x as f32 / scale;
    let bottom = (outer
        .height
        .saturating_sub(pos.y as u32)
        .saturating_sub(inner.height)) as f32
        / scale;
    let right = (outer
        .width
        .saturating_sub(pos.x as u32)
        .saturating_sub(inner.width)) as f32
        / scale;
    w3cos_std::safe_area::set_insets(w3cos_std::safe_area::SafeAreaInsets {
        top,
        right,
        bottom,
        left,
    });
}

#[cfg(not(target_os = "ios"))]
fn update_safe_area_from_window(_window: &Window, _scale: f32) {}

/// Layout viewport derived from the platform window (Visual Viewport semantics).
#[derive(Clone, Copy, Debug, PartialEq)]
struct ViewportLayout {
    layout_w: f32,
    layout_h: f32,
    offset_y: f32,
    keyboard_inset_bottom: f32,
}

/// Estimated soft-keyboard height when the platform does not shrink `content_rect`
/// (common with `NativeActivity` + pan). ~260 CSS px ≈ typical Android IME.
const ANDROID_IME_FALLBACK_INSET: f32 = 260.0;
/// NativeActivity normally wakes the winit Looper for touch and window input.
/// Keep only a low-frequency watchdog while an editable control owns the IME;
/// this catches OEM content-rect updates that arrive without a resize event
/// without turning the entire Android event loop into a busy poll.
#[cfg(target_os = "android")]
const ANDROID_VIEWPORT_WATCHDOG_INTERVAL_MS: u64 = 250;
const HOST_TREE_SCROLL_ANCHOR_SUPPRESSION: Duration = Duration::from_secs(2);

#[cfg(any(test, target_os = "ios", target_os = "android"))]
const BACK_SWIPE_EDGE_WIDTH: f32 = 24.0;
#[cfg(any(test, target_os = "ios", target_os = "android"))]
const BACK_SWIPE_SLOP: f32 = 12.0;
#[cfg(any(test, target_os = "ios", target_os = "android"))]
const BACK_SWIPE_COMMIT_DISTANCE: f32 = 72.0;

const IME_LETTERS: [&str; 26] = [
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r", "s",
    "t", "u", "v", "w", "x", "y", "z",
];
const IME_DIGITS: [&str; 9] = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];

fn shell_shortcut_name(logical: &Key, control: bool, super_key: bool) -> &'static str {
    if matches!(logical, Key::Named(NamedKey::Escape)) {
        return "Escape";
    }
    let modified = control || super_key;
    if modified && matches!(logical, Key::Named(NamedKey::Space)) {
        return "Mod+Space";
    }
    if modified && let Key::Character(text) = logical {
        if text.eq_ignore_ascii_case("k") {
            return "Mod+K";
        }
        if text.eq_ignore_ascii_case("z") {
            return "Mod+Z";
        }
        if text.as_str() == " " {
            return "Mod+Space";
        }
    }
    ""
}

fn ime_char_name(text: impl AsRef<str>) -> Option<&'static str> {
    let text = text.as_ref();
    let mut chars = text.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    match ch {
        'a'..='z' => Some(IME_LETTERS[(ch as u8 - b'a') as usize]),
        'A'..='Z' => Some(IME_LETTERS[(ch as u8 - b'A') as usize]),
        '1'..='9' => Some(IME_DIGITS[(ch as u8 - b'1') as usize]),
        ' ' => Some("Space"),
        _ => None,
    }
}

/// Keys the shell pinyin session may consume before they reach the field.
fn ime_key_name(logical: &Key) -> Option<&'static str> {
    match logical {
        Key::Named(NamedKey::Backspace) => Some("Backspace"),
        Key::Named(NamedKey::Space) => Some("Space"),
        Key::Named(NamedKey::Enter) => Some("Enter"),
        Key::Character(text) => ime_char_name(text),
        _ => None,
    }
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
fn is_horizontal_back_swipe(dx: f32, dy: f32) -> bool {
    dx > BACK_SWIPE_SLOP && dx > dy.abs() * 1.25
}

#[cfg(any(test, target_os = "ios", target_os = "android"))]
fn can_start_back_swipe(x: f32, can_go_back: bool) -> bool {
    x <= BACK_SWIPE_EDGE_WIDTH && can_go_back
}

/// Maximum compositor-only travel before a deferred host-tree virtualizer update
/// is committed. Blink similarly keeps scrolling on the compositor while
/// main-thread prepaint advances often enough that the interest rect cannot
/// be exhausted by a fast fling.
fn deferred_scroll_checkpoint_distance(viewport_extent: f32) -> f32 {
    (viewport_extent * 0.5).max(160.0)
}

fn should_restore_host_tree_scroll_anchor(
    programmatic_scroll_applied: bool,
    direct_scroll_active: bool,
) -> bool {
    !programmatic_scroll_applied && !direct_scroll_active
}

/// Ordinary overflow scrolling updates the paint offset and keeps layout.
/// Virtual-list window changes and scroll-marker/target-group restyles still
/// rebuild layout, matching the document scroll lifecycle.
fn programmatic_scroll_needs_layout(
    document_layout_dirty: bool,
    virtual_window_changed: bool,
) -> bool {
    document_layout_dirty || virtual_window_changed
}

impl ViewportLayout {
    fn from_window(window: &Window, scale: f32, inset_top: f32, _ime_open: bool) -> Self {
        let size = window_backing_size(window);
        let full_w = size.width as f32 / scale;
        let full_h = size.height as f32 / scale;
        let mut keyboard_inset_bottom = 0.0_f32;
        let mut layout_w = full_w;
        let mut layout_h = (full_h - inset_top).max(1.0);
        let mut offset_y = inset_top;

        #[cfg(target_os = "android")]
        {
            use winit::platform::android::WindowExtAndroid;
            let rect = window.content_rect();
            let rw = rect.right - rect.left;
            let rh = rect.bottom - rect.top;
            if rw > 0 && rh > 0 {
                layout_w = rw as f32 / scale;
                let visible_h = rh as f32 / scale;
                offset_y = inset_top + rect.top as f32 / scale;
                keyboard_inset_bottom = (full_h - visible_h - rect.top as f32 / scale).max(0.0);
            }
            if _ime_open && keyboard_inset_bottom < 8.0 {
                keyboard_inset_bottom = ANDROID_IME_FALLBACK_INSET;
            }
        }

        #[cfg(target_os = "ios")]
        {
            keyboard_inset_bottom = crate::ios_input::keyboard_inset_bottom(window).unwrap_or(0.0);
        }

        if w3cos_std::viewport::interactive_widget().resizes_layout_viewport()
            && keyboard_inset_bottom > 0.0
        {
            layout_h = (full_h - inset_top - keyboard_inset_bottom).max(1.0);
            #[cfg(target_os = "android")]
            if offset_y > inset_top + 0.5 {
                offset_y = inset_top;
            }
        } else if keyboard_inset_bottom > 0.0 {
            layout_h = (full_h - inset_top).max(1.0);
            offset_y = inset_top;
        } else {
            #[cfg(target_os = "android")]
            {
                use winit::platform::android::WindowExtAndroid;
                let rect = window.content_rect();
                let rh = rect.bottom - rect.top;
                if rh > 0 {
                    layout_h = (rh as f32 / scale - inset_top).max(1.0);
                    offset_y = inset_top + rect.top as f32 / scale;
                }
            }
        }

        w3cos_std::keyboard_inset::set_bottom(keyboard_inset_bottom);
        Self {
            layout_w,
            layout_h,
            offset_y,
            keyboard_inset_bottom,
        }
    }

    fn ime_open_for_app(app: &App) -> bool {
        app.focused_index.is_some_and(|idx| {
            matches!(app.get_kind_at(idx), Some(ComponentKind::TextInput { .. }))
        })
    }
}

#[cfg(feature = "cpu-render")]
use std::num::NonZeroU32;
#[cfg(feature = "cpu-render")]
use tiny_skia::Pixmap;

#[cfg(feature = "gpu")]
use vello::peniko::FontData;
#[cfg(feature = "gpu")]
use vello::util::{RenderContext, RenderSurface};
#[cfg(feature = "gpu")]
use vello::wgpu;
#[cfg(feature = "gpu")]
use vello::{AaConfig, Renderer, RendererOptions, Scene};

use crate::compositor::lerp_transform;
use crate::fling::MobileFlingCurve;
use crate::layout::{self, LayoutEngine, LayoutRect, ScrollExtent};
use crate::overscroll::OverscrollState;
#[cfg(feature = "cpu-render")]
use crate::render_cpu;
#[cfg(feature = "gpu")]
use crate::render_gpu;
use crate::state;
use crate::virtual_list::{KeyedVirtualList, VirtualListConfig, VisibleWindow};
use w3cos_std::color::Color;
use w3cos_std::style::{
    Dimension, Easing, OverscrollBehavior, Position, Transform2D, TransitionProperty,
};
use w3cos_std::{Component, ComponentKind, EventAction};

const ANIMATION_FRAME_INTERVAL_MS: u64 = 16;
const TOUCH_SCROLL_SLOP: f32 = 8.0;
const KINETIC_SCROLL_MIN_VELOCITY: f32 = 80.0;
/// Set on the shell intent field. Read only when Enter is pressed there.
const INTENT_SUBMIT_PROPERTY: &str = "--w3cos-intent-submit";

fn draft_for_action(
    root: &Component,
    values: &HashMap<usize, String>,
    action: &EventAction,
) -> String {
    let EventAction::Invoke {
        input_placeholder, ..
    } = action
    else {
        return String::new();
    };
    if input_placeholder.is_empty() {
        return String::new();
    }
    let Some((index, fallback)) = w3cos_std::find_text_input(root, input_placeholder) else {
        return String::new();
    };
    values
        .get(&index)
        .cloned()
        .unwrap_or_else(|| fallback.to_string())
}

fn intent_submit_draft(
    root: &Component,
    values: &HashMap<usize, String>,
    focus_idx: usize,
) -> Option<(u8, String)> {
    let flat = layout::pre_flatten(root);
    let node = flat.get(focus_idx)?;
    let ComponentKind::TextInput { value, .. } = node.kind else {
        return None;
    };
    let code = node
        .style
        .custom_properties()
        .as_ref()?
        .get(INTENT_SUBMIT_PROPERTY)?
        .parse::<u8>()
        .ok()?;
    Some((
        code,
        values
            .get(&focus_idx)
            .cloned()
            .unwrap_or_else(|| value.clone()),
    ))
}

/// After an intent hook rewrites a marked field, copy that value into the
/// edit buffer. Paint prefers the buffer, and this does not run on keystrokes.
fn sync_marked_text_inputs(root: &Component, values: &mut HashMap<usize, String>) {
    fn walk(node: &Component, index: &mut usize, values: &mut HashMap<usize, String>) {
        let current = *index;
        *index += 1;
        let marked = node
            .style
            .custom_properties()
            .as_ref()
            .is_some_and(|properties| properties.contains_key(INTENT_SUBMIT_PROPERTY));
        if marked && let ComponentKind::TextInput { value, .. } = &node.kind {
            values.insert(current, value.clone());
        }
        for child in &node.children {
            walk(child, index, values);
        }
    }
    let mut index = 0;
    walk(root, &mut index, values);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventLoopSchedule {
    Poll,
    Wait,
    WaitUntil(Instant),
}

fn event_loop_schedule(
    now: Instant,
    has_pending_frame_work: bool,
    has_animations: bool,
    animation_deadline: Option<Instant>,
    timer_deadline: Option<Instant>,
    has_devtools: bool,
) -> EventLoopSchedule {
    if has_pending_frame_work {
        return EventLoopSchedule::Poll;
    }
    if animation_deadline.is_some_and(|deadline| deadline <= now) {
        return EventLoopSchedule::Poll;
    }
    match (has_animations, timer_deadline) {
        (false, None) => {
            if has_devtools {
                EventLoopSchedule::WaitUntil(now + Duration::from_millis(100))
            } else {
                EventLoopSchedule::Wait
            }
        }
        (true, None) => EventLoopSchedule::WaitUntil(
            animation_deadline.expect("active animation has a deadline"),
        ),
        (false, Some(deadline)) => {
            if has_devtools {
                EventLoopSchedule::WaitUntil(deadline.min(now + Duration::from_millis(100)))
            } else {
                EventLoopSchedule::WaitUntil(deadline)
            }
        }
        (true, Some(deadline)) => EventLoopSchedule::WaitUntil(
            deadline.min(animation_deadline.expect("active animation has a deadline")),
        ),
    }
}

fn animation_frame_work_active(
    rendering_active: bool,
    native_pending: bool,
    js_pending: bool,
) -> bool {
    rendering_active && (native_pending || js_pending)
}

fn touch_moved_beyond_slop(start: (f32, f32), current: (f32, f32)) -> bool {
    let dx = current.0 - start.0;
    let dy = current.1 - start.1;
    dx * dx + dy * dy > TOUCH_SCROLL_SLOP * TOUCH_SCROLL_SLOP
}

#[cfg(target_os = "ios")]
const IOS_IME_RETRY_INTERVAL_MS: u64 = 16;
#[cfg(target_os = "ios")]
const IOS_IME_RETRY_LIMIT: u8 = 24;
#[cfg(target_os = "ios")]
const IOS_IME_VIEWPORT_POLL_LIMIT: u8 = 24;
#[cfg(target_os = "ios")]
const IOS_IME_IDLE_POLL_INTERVAL_MS: u64 = 33;

#[cfg(target_os = "ios")]
#[derive(Clone, Copy)]
struct IosImeRetry {
    deadline: Instant,
    attempts: u8,
}
const KINETIC_SCROLL_STOP_VELOCITY: f32 = 12.0;
// At large virtual-list offsets f32's representable step can exceed 0.001px.
// A sub-0.05px remainder is numerical noise, not an unconsumed boundary delta.
const SCROLL_CHAIN_EPSILON: f32 = 0.05;
const KINETIC_SCROLL_MAX_VELOCITY: f32 = 6_000.0;
const KINETIC_VELOCITY_WINDOW: Duration = Duration::from_millis(150);

fn web_key(key: &Key) -> String {
    match key {
        Key::Character(value) => value.to_string(),
        Key::Named(named) => match named {
            NamedKey::Space => " ".to_string(),
            _ => format!("{named:?}"),
        },
        Key::Dead(value) => value.map_or_else(|| "Dead".to_string(), |value| value.to_string()),
        Key::Unidentified(_) => "Unidentified".to_string(),
    }
}

fn web_code(key: PhysicalKey) -> String {
    match key {
        PhysicalKey::Code(code) => match code {
            KeyCode::Space => "Space".to_string(),
            _ => format!("{code:?}"),
        },
        PhysicalKey::Unidentified(_) => "Unidentified".to_string(),
    }
}

fn text_input_delta(previous: &str, next: &str) -> (String, &'static str) {
    let previous_chars = previous.chars().collect::<Vec<_>>();
    let next_chars = next.chars().collect::<Vec<_>>();
    let prefix = previous_chars
        .iter()
        .zip(&next_chars)
        .take_while(|(left, right)| left == right)
        .count();
    let suffix = previous_chars[prefix..]
        .iter()
        .rev()
        .zip(next_chars[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count();
    let inserted_end = next_chars.len().saturating_sub(suffix).max(prefix);
    let data = next_chars[prefix..inserted_end].iter().collect::<String>();
    let input_type = if data.is_empty() && previous_chars.len() > next_chars.len() {
        "deleteContentBackward"
    } else {
        "insertText"
    };
    (data, input_type)
}

// ---------------------------------------------------------------------------
// HitNode — interactive region for click/focus
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct HitNode {
    rect: LayoutRect,
    index: usize,
    is_interactive: bool,
    is_host_target: bool,
    is_focusable: bool,
    /// DOM host nodes keep a compact flag instead of cloning `EventAction`.
    /// The live action stays in `App::flat_actions`.
    is_native_host: bool,
}

/// Hover and focus rings belong on a button or text field. A container that
/// only catches clicks — the modal scrim, the desktop, a window surface —
/// stays interactive, but it must not stroke a ring around the screen.
fn hover_outline_for(hit: &HitNode) -> bool {
    hit.is_focusable
}

fn physical_column_hit_nodes(nodes: Vec<HitNode>, artifact: &PaintArtifact) -> Vec<HitNode> {
    let mut seen = HashSet::new();
    nodes
        .into_iter()
        // (Repeated entries of one box without column fragments are the
        // TEXT_OBJECTS word pieces; keep each.)
        .filter(|node| {
            seen.insert(node.index)
                || crate::layout_ng::text_objects()
                    && artifact
                        .column_fragments
                        .get(node.index)
                        .is_none_or(|fragments| fragments.is_empty())
        })
        .flat_map(|node| {
            let fragments = artifact
                .column_fragments
                .get(node.index)
                .filter(|fragments| !fragments.is_empty());
            match fragments {
                Some(fragments) => fragments
                    .iter()
                    .map(|fragment| HitNode {
                        rect: fragment.visual_rect,
                        ..node.clone()
                    })
                    .collect::<Vec<_>>(),
                None => vec![node],
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
struct ScrollDamage {
    index: usize,
    delta_y: f32,
}

#[derive(Clone, Default)]
enum RepaintMode {
    Full,
    ScrollOnly(Vec<ScrollDamage>),
    /// Opacity / transform only; GPU/Skia replay retained layer recordings.
    CompositorOnly,
    ScrollContentChanged(Vec<ScrollDamage>),
    ExternalAfterScroll {
        scroll_indices: Vec<usize>,
        damage_indices: Vec<usize>,
    },
    #[default]
    Clean,
}

impl RepaintMode {
    fn queue_scroll_damage(&mut self, index: usize, delta_y: f32) {
        match self {
            RepaintMode::ScrollOnly(damages) | RepaintMode::ScrollContentChanged(damages) => {
                if let Some(damage) = damages.iter_mut().find(|damage| damage.index == index) {
                    damage.delta_y += delta_y;
                } else {
                    damages.push(ScrollDamage { index, delta_y });
                }
            }
            RepaintMode::Clean | RepaintMode::CompositorOnly => {
                *self = RepaintMode::ScrollOnly(vec![ScrollDamage { index, delta_y }]);
            }
            RepaintMode::ExternalAfterScroll { .. } => {
                *self = RepaintMode::ScrollOnly(vec![ScrollDamage { index, delta_y }]);
            }
            // Layout/style/host-tree invalidation already requires a complete
            // repaint. A later scroll event in the same frame must not
            // downgrade it to retained framebuffer strip-copying.
            RepaintMode::Full => {}
        }
    }
}

fn repaint_after_host_tree_rebuild(current: RepaintMode) -> RepaintMode {
    match current {
        RepaintMode::ScrollOnly(damages) => RepaintMode::ScrollOnly(damages),
        RepaintMode::ScrollContentChanged(damages) => RepaintMode::ScrollContentChanged(damages),
        RepaintMode::ExternalAfterScroll {
            scroll_indices,
            damage_indices,
        } => RepaintMode::ExternalAfterScroll {
            scroll_indices,
            damage_indices,
        },
        RepaintMode::Clean => RepaintMode::Clean,
        RepaintMode::CompositorOnly => RepaintMode::CompositorOnly,
        RepaintMode::Full => RepaintMode::Full,
    }
}

fn prepare_for_repaint<T>(repaint_mode: &RepaintMode, prepare: impl FnOnce() -> T) -> Option<T> {
    if matches!(repaint_mode, RepaintMode::Clean) {
        None
    } else {
        Some(prepare())
    }
}

fn take_repaint_for_present(
    queued_repaint_mode: &mut RepaintMode,
    has_active_animations: bool,
) -> RepaintMode {
    repaint_for_present(std::mem::take(queued_repaint_mode), has_active_animations)
}

fn repaint_after_host_tree_content_change(
    current: RepaintMode,
    recent_scroll_damage: &[ScrollDamage],
) -> RepaintMode {
    match current {
        RepaintMode::ScrollOnly(damages) | RepaintMode::ScrollContentChanged(damages)
            if !damages.is_empty() =>
        {
            RepaintMode::ScrollContentChanged(damages)
        }
        RepaintMode::Clean if !recent_scroll_damage.is_empty() => {
            RepaintMode::ScrollContentChanged(recent_scroll_damage.to_vec())
        }
        RepaintMode::ExternalAfterScroll {
            scroll_indices,
            damage_indices,
        } => RepaintMode::ExternalAfterScroll {
            scroll_indices,
            damage_indices,
        },
        RepaintMode::Full
        | RepaintMode::Clean
        | RepaintMode::CompositorOnly
        | RepaintMode::ScrollOnly(_)
        | RepaintMode::ScrollContentChanged(_) => RepaintMode::Full,
    }
}

fn host_tree_rebuild_changes_painted_content(
    old_flat: &[layout::FlatNodeInfo<'_>],
    new_flat: &[layout::FlatNodeInfo<'_>],
) -> bool {
    if old_flat.len() != new_flat.len() {
        return true;
    }

    old_flat
        .iter()
        .zip(new_flat)
        .any(|(old, new)| match (old.kind, new.kind) {
            (ComponentKind::Root, ComponentKind::Root)
            | (ComponentKind::Column, ComponentKind::Column)
            | (ComponentKind::Row, ComponentKind::Row)
            | (ComponentKind::Box, ComponentKind::Box) => false,
            (ComponentKind::Text { content: old }, ComponentKind::Text { content: new }) => {
                old != new
            }
            (ComponentKind::Button { label: old }, ComponentKind::Button { label: new }) => {
                old != new
            }
            (ComponentKind::Image { src: old }, ComponentKind::Image { src: new }) => old != new,
            (
                ComponentKind::TextInput {
                    value: old_value,
                    placeholder: old_placeholder,
                    secure: old_secure,
                },
                ComponentKind::TextInput {
                    value: new_value,
                    placeholder: new_placeholder,
                    secure: new_secure,
                },
            ) => {
                old_value != new_value
                    || old_placeholder != new_placeholder
                    || old_secure != new_secure
            }
            (
                ComponentKind::Canvas {
                    width: old_width,
                    height: old_height,
                },
                ComponentKind::Canvas {
                    width: new_width,
                    height: new_height,
                },
            ) => old_width != new_width || old_height != new_height,
            (
                ComponentKind::SvgDocument {
                    source: old_source,
                    width: old_width,
                    height: old_height,
                    event_targets: old_targets,
                },
                ComponentKind::SvgDocument {
                    source: new_source,
                    width: new_width,
                    height: new_height,
                    event_targets: new_targets,
                },
            ) => {
                old_source != new_source
                    || old_width != new_width
                    || old_height != new_height
                    || old_targets != new_targets
            }
            (
                ComponentKind::VirtualList {
                    item_count: old_count,
                    estimated_item_height: old_height,
                    overscan: old_overscan,
                    total_extent: _,
                },
                ComponentKind::VirtualList {
                    item_count: new_count,
                    estimated_item_height: new_height,
                    overscan: new_overscan,
                    total_extent: _,
                },
            ) => old_count != new_count || old_height != new_height || old_overscan != new_overscan,
            _ => true,
        })
}

fn host_tree_rebuild_changes_visual_output(
    old_flat: &[layout::FlatNodeInfo<'_>],
    new_flat: &[layout::FlatNodeInfo<'_>],
) -> bool {
    old_flat.len() != new_flat.len()
        || old_flat
            .iter()
            .zip(new_flat)
            .any(|(old, new)| host_tree_node_changes_visual_output(old, new))
}

fn host_tree_node_changes_visual_output(
    old: &layout::FlatNodeInfo<'_>,
    new: &layout::FlatNodeInfo<'_>,
) -> bool {
    old.style != new.style
        || host_tree_rebuild_changes_painted_content(
            std::slice::from_ref(old),
            std::slice::from_ref(new),
        )
}

fn node_is_descendant_of(mut index: usize, ancestor: usize, parents: &[Option<usize>]) -> bool {
    while let Some(parent) = parents.get(index).copied().flatten() {
        if parent == ancestor {
            return true;
        }
        index = parent;
    }
    false
}

fn repaint_for_present(current: RepaintMode, has_active_animations: bool) -> RepaintMode {
    if has_active_animations {
        RepaintMode::Full
    } else {
        current
    }
}

struct KineticScroll {
    index: usize,
    curve: MobileFlingCurve,
    started_at: Instant,
    last_offset: f32,
}

fn estimate_touch_velocity(samples: &VecDeque<(Instant, f32)>, now: Instant) -> Option<f32> {
    let &(latest_time, latest_y) = samples.back()?;
    if now.duration_since(latest_time) > KINETIC_VELOCITY_WINDOW {
        return None;
    }
    // The queue deliberately retains one sample immediately before the
    // window boundary. Including it avoids iOS's tiny terminal Move events
    // collapsing an otherwise fast fling to zero velocity.
    let &(earliest_time, earliest_y) = samples.front()?;
    let elapsed = latest_time.duration_since(earliest_time).as_secs_f32();
    (elapsed >= 0.008).then(|| {
        ((earliest_y - latest_y) / elapsed)
            .clamp(-KINETIC_SCROLL_MAX_VELOCITY, KINETIC_SCROLL_MAX_VELOCITY)
    })
}

fn bounded_scroll_step(stored_offset: f32, delta: f32, max_offset: f32) -> (f32, f32, f32) {
    let base_offset = stored_offset.clamp(0.0, max_offset);
    let next_offset = (base_offset + delta).clamp(0.0, max_offset);
    (base_offset, next_offset, next_offset - base_offset)
}

fn scroll_damage_crosses_stacking_context(
    damages: &[ScrollDamage],
    paint_z: &[i32],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    painted_rects: &[(usize, LayoutRect)],
) -> bool {
    damages.iter().any(|damage| {
        let target_z = paint_z.get(damage.index).copied().unwrap_or_default();
        if target_z != 0 {
            return true;
        }
        let Some(scroll_rect) = scrollable
            .iter()
            .find(|(idx, _, _)| *idx == damage.index)
            .map(|(_, rect, _)| *rect)
        else {
            return true;
        };
        painted_rects.iter().any(|(idx, rect)| {
            paint_z.get(*idx).copied().unwrap_or_default() > target_z
                && rect.x < scroll_rect.x + scroll_rect.width
                && rect.x + rect.width > scroll_rect.x
                && rect.y < scroll_rect.y + scroll_rect.height
                && rect.y + rect.height > scroll_rect.y
        })
    })
}

// ---------------------------------------------------------------------------
// SpatialGrid — O(1) hit testing via grid-based spatial hash
// ---------------------------------------------------------------------------

struct SpatialGrid {
    cell_size: f32,
    cols: usize,
    cells: Vec<Vec<usize>>,
}

impl SpatialGrid {
    fn empty() -> Self {
        Self {
            cell_size: 64.0,
            cols: 1,
            cells: Vec::new(),
        }
    }

    fn build(hit_nodes: &[HitNode], viewport_w: f32, viewport_h: f32) -> Self {
        let cell_size = 64.0f32;
        let cols = ((viewport_w / cell_size).ceil() as usize).max(1);
        let rows = ((viewport_h / cell_size).ceil() as usize).max(1);
        let mut cells = vec![Vec::new(); cols * rows];

        for (i, hit) in hit_nodes.iter().enumerate() {
            if !hit.is_host_target {
                continue;
            }
            let x0 = (hit.rect.x / cell_size).floor().max(0.0) as usize;
            let y0 = (hit.rect.y / cell_size).floor().max(0.0) as usize;
            let x1 = ((hit.rect.x + hit.rect.width) / cell_size)
                .ceil()
                .min(cols as f32) as usize;
            let y1 = ((hit.rect.y + hit.rect.height) / cell_size)
                .ceil()
                .min(rows as f32) as usize;

            for cy in y0..y1 {
                for cx in x0..x1 {
                    if cy < rows && cx < cols {
                        cells[cy * cols + cx].push(i);
                    }
                }
            }
        }

        Self {
            cell_size,
            cols,
            cells,
        }
    }

    fn query(
        &self,
        x: f32,
        y: f32,
        hit_nodes: &[HitNode],
        parents: &[Option<usize>],
    ) -> Option<usize> {
        if self.cells.is_empty() {
            return None;
        }
        let cx = (x / self.cell_size).floor() as usize;
        let cy = (y / self.cell_size).floor() as usize;
        let cell_idx = cy * self.cols + cx;

        if cell_idx >= self.cells.len() {
            return None;
        }

        // Match browser hit testing when a delegated host and a real control
        // overlap. DOM/layout order alone is insufficient because framework
        // wrappers can be emitted after their button child.
        for priority in [3_u8, 2, 1, 0] {
            let mut best = None;
            for &hit_idx in self.cells[cell_idx].iter().rev() {
                let hit = &hit_nodes[hit_idx];
                if hit.is_host_target
                    && match priority {
                        3 => hit.is_focusable && hit.is_native_host,
                        2 => hit.is_focusable,
                        1 => hit.is_interactive,
                        _ => true,
                    }
                    && x >= hit.rect.x
                    && x <= hit.rect.x + hit.rect.width
                    && y >= hit.rect.y
                    && y <= hit.rect.y + hit.rect.height
                {
                    match best {
                        None => best = Some(hit.index),
                        Some(current) => {
                            // A parent and its lowered child can have the same
                            // focusable button rect after a React rebuild. The
                            // browser targets the deepest element regardless of
                            // layout-cache insertion order. Preserve reverse
                            // paint order for unrelated overlapping siblings.
                            let mut cursor = parents.get(hit.index).copied().flatten();
                            while let Some(parent) = cursor {
                                if parent == current {
                                    best = Some(hit.index);
                                    break;
                                }
                                cursor = parents.get(parent).copied().flatten();
                            }
                        }
                    }
                }
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }

    fn query_document(
        x: f32,
        y: f32,
        hit_nodes: &[HitNode],
        parents: &[Option<usize>],
        required_scroll_ancestor: Option<(usize, &[Option<usize>])>,
    ) -> Option<usize> {
        // The fast grid intentionally covers only the viewport. Layout
        // rectangles remain in document coordinates, so after scrollTop is
        // applied a target can be visible while still living below that grid.
        // Scan only on that transformed-coordinate fallback instead of sizing
        // the grid to an arbitrarily long document.
        for priority in [3_u8, 2, 1, 0] {
            let mut best = None;
            for hit in hit_nodes.iter().rev() {
                if hit.is_host_target
                    && required_scroll_ancestor.is_none_or(|(required, ancestors)| {
                        let mut current = Some(hit.index);
                        while let Some(index) = current {
                            let ancestor = ancestors.get(index).copied().flatten();
                            if ancestor == Some(required) {
                                return true;
                            }
                            current = ancestor;
                        }
                        false
                    })
                    && match priority {
                        3 => hit.is_focusable && hit.is_native_host,
                        2 => hit.is_focusable,
                        1 => hit.is_interactive,
                        _ => true,
                    }
                    && x >= hit.rect.x
                    && x <= hit.rect.x + hit.rect.width
                    && y >= hit.rect.y
                    && y <= hit.rect.y + hit.rect.height
                {
                    match best {
                        None => best = Some(hit.index),
                        Some(current) => {
                            // Scrolled content uses document coordinates and
                            // must make the same deepest-element choice as the
                            // viewport grid. Dynamic framework rebuilds can
                            // otherwise put an overlapping parent after its
                            // labeled button child in the layout cache.
                            let mut cursor = parents.get(hit.index).copied().flatten();
                            while let Some(parent) = cursor {
                                if parent == current {
                                    best = Some(hit.index);
                                    break;
                                }
                                cursor = parents.get(parent).copied().flatten();
                            }
                        }
                    }
                }
            }
            if best.is_some() {
                return best;
            }
        }
        None
    }
}

fn hit_test_order_key(hit: &HitNode, paint_z: &[i32]) -> (bool, i32, bool, bool, usize) {
    (
        hit.is_native_host,
        paint_z.get(hit.index).copied().unwrap_or_default(),
        hit.is_focusable,
        hit.is_interactive,
        hit.index,
    )
}

/// Whether a resolved style lets the box be a pointer hit-test target.
fn style_is_pointer_hittable(style: &w3cos_std::style::Style) -> bool {
    !matches!(
        style.visibility(),
        w3cos_std::style::Visibility::Hidden | w3cos_std::style::Visibility::Collapse
    ) && !matches!(
        style.pointer_events(),
        w3cos_std::style::PointerEvents::None
    )
}

fn none_event_action() -> &'static EventAction {
    static NONE: EventAction = EventAction::None;
    &NONE
}

fn dom_host_disabled(action: &EventAction) -> bool {
    match action {
        EventAction::NativeHost { id, .. } => crate::dom::has_attribute(*id as u32, "disabled"),
        _ => false,
    }
}

fn has_scroll_transform(
    index: usize,
    scroll_ancestors: &[Option<usize>],
    offsets: &HashMap<usize, (f32, f32)>,
    overscroll_states: &HashMap<usize, OverscrollState>,
) -> bool {
    let mut current = scroll_ancestors.get(index).copied().flatten();
    while let Some(ancestor) = current {
        let (sx, sy) = offsets.get(&ancestor).copied().unwrap_or_default();
        if sx.abs() > 0.001
            || sy.abs() > 0.001
            || overscroll_displacement_y(overscroll_states, ancestor).abs() > 0.001
        {
            return true;
        }
        current = scroll_ancestors.get(ancestor).copied().flatten();
    }
    false
}

// ---------------------------------------------------------------------------
// ActiveAnimation
// ---------------------------------------------------------------------------

enum ActiveAnimation {
    LayoutHeight {
        target_id: u64,
        node_index: usize,
        from: f32,
        to: f32,
        start: Instant,
        duration_ms: f64,
        delay_ms: f64,
        easing: Easing,
    },
    Opacity {
        target_id: u64,
        node_index: usize,
        from: f32,
        to: f32,
        start: Instant,
        duration_ms: f64,
        delay_ms: f64,
        easing: Easing,
    },
    Background {
        target_id: u64,
        node_index: usize,
        from: Color,
        to: Color,
        start: Instant,
        duration_ms: f64,
        delay_ms: f64,
        easing: Easing,
    },
    Transform {
        target_id: u64,
        node_index: usize,
        from: Transform2D,
        to: Transform2D,
        start: Instant,
        duration_ms: f64,
        delay_ms: f64,
        easing: Easing,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AnimatedProperty {
    LayoutHeight,
    Opacity,
    Background,
    Transform,
}

impl ActiveAnimation {
    fn target_id(&self) -> u64 {
        match self {
            ActiveAnimation::LayoutHeight { target_id, .. }
            | ActiveAnimation::Opacity { target_id, .. }
            | ActiveAnimation::Background { target_id, .. }
            | ActiveAnimation::Transform { target_id, .. } => *target_id,
        }
    }

    fn property(&self) -> AnimatedProperty {
        match self {
            ActiveAnimation::LayoutHeight { .. } => AnimatedProperty::LayoutHeight,
            ActiveAnimation::Opacity { .. } => AnimatedProperty::Opacity,
            ActiveAnimation::Background { .. } => AnimatedProperty::Background,
            ActiveAnimation::Transform { .. } => AnimatedProperty::Transform,
        }
    }

    fn node_index(&self) -> usize {
        match self {
            ActiveAnimation::LayoutHeight { node_index, .. } => *node_index,
            ActiveAnimation::Opacity { node_index, .. } => *node_index,
            ActiveAnimation::Background { node_index, .. } => *node_index,
            ActiveAnimation::Transform { node_index, .. } => *node_index,
        }
    }

    fn progress(&self, now: Instant) -> f32 {
        let elapsed_ms = now
            .duration_since(match self {
                ActiveAnimation::LayoutHeight { start, .. } => *start,
                ActiveAnimation::Opacity { start, .. } => *start,
                ActiveAnimation::Background { start, .. } => *start,
                ActiveAnimation::Transform { start, .. } => *start,
            })
            .as_secs_f64()
            * 1000.0;
        let delay_ms = match self {
            ActiveAnimation::LayoutHeight { delay_ms, .. } => *delay_ms,
            ActiveAnimation::Opacity { delay_ms, .. } => *delay_ms,
            ActiveAnimation::Background { delay_ms, .. } => *delay_ms,
            ActiveAnimation::Transform { delay_ms, .. } => *delay_ms,
        };
        let duration_ms = match self {
            ActiveAnimation::LayoutHeight { duration_ms, .. } => *duration_ms,
            ActiveAnimation::Opacity { duration_ms, .. } => *duration_ms,
            ActiveAnimation::Background { duration_ms, .. } => *duration_ms,
            ActiveAnimation::Transform { duration_ms, .. } => *duration_ms,
        };
        let effective_elapsed = elapsed_ms - delay_ms;
        if effective_elapsed <= 0.0 {
            return 0.0;
        }
        (effective_elapsed / duration_ms).min(1.0) as f32
    }

    fn is_complete(&self, now: Instant) -> bool {
        self.progress(now) >= 1.0
    }

    fn eased_progress(&self, now: Instant) -> f32 {
        let progress = self.progress(now);
        match self {
            ActiveAnimation::LayoutHeight { easing, .. }
            | ActiveAnimation::Opacity { easing, .. }
            | ActiveAnimation::Background { easing, .. }
            | ActiveAnimation::Transform { easing, .. } => easing.interpolate(progress),
        }
    }

    fn sampled_height(&self, now: Instant) -> Option<f32> {
        let ActiveAnimation::LayoutHeight { from, to, .. } = self else {
            return None;
        };
        Some(*from + self.eased_progress(now) * (*to - *from))
    }

    fn sampled_opacity(&self, now: Instant) -> Option<f32> {
        let ActiveAnimation::Opacity { from, to, .. } = self else {
            return None;
        };
        Some(*from + self.eased_progress(now) * (*to - *from))
    }

    fn sampled_background(&self, now: Instant) -> Option<Color> {
        let ActiveAnimation::Background { from, to, .. } = self else {
            return None;
        };
        let progress = self.eased_progress(now);
        Some(Color::rgba(
            lerp_u8(from.r, to.r, progress),
            lerp_u8(from.g, to.g, progress),
            lerp_u8(from.b, to.b, progress),
            lerp_u8(from.a, to.a, progress),
        ))
    }

    fn sampled_transform(&self, now: Instant) -> Option<Transform2D> {
        let ActiveAnimation::Transform { from, to, .. } = self else {
            return None;
        };
        Some(lerp_transform(*from, *to, self.eased_progress(now)))
    }
}

fn transition_pair_id(parent_id: u64, old_id: u64, new_id: u64) -> u64 {
    let (first, second) = if old_id <= new_id {
        (old_id, new_id)
    } else {
        (new_id, old_id)
    };
    parent_id.rotate_left(13) ^ first.rotate_left(29) ^ second.rotate_left(47)
}

fn animated_layout_cache(
    layout_cache: &[(LayoutRect, usize)],
    animations: &[ActiveAnimation],
    now: Instant,
) -> Option<Vec<(LayoutRect, usize)>> {
    if !animations
        .iter()
        .any(|animation| matches!(animation, ActiveAnimation::LayoutHeight { .. }))
    {
        return None;
    }

    let mut animated = layout_cache.to_vec();
    for animation in animations {
        let ActiveAnimation::LayoutHeight {
            node_index,
            from,
            to,
            ..
        } = animation
        else {
            continue;
        };
        let eased = animation.eased_progress(now);
        if let Some((rect, _)) = animated.iter_mut().find(|(_, idx)| idx == node_index) {
            rect.height = from + eased * (to - from);
        }
    }
    Some(animated)
}

fn animated_clip_nodes(
    clip_nodes: &[(usize, LayoutRect)],
    animations: &[ActiveAnimation],
    now: Instant,
) -> Option<Vec<(usize, LayoutRect)>> {
    if !animations
        .iter()
        .any(|animation| matches!(animation, ActiveAnimation::LayoutHeight { .. }))
    {
        return None;
    }

    let mut animated = clip_nodes.to_vec();
    for animation in animations {
        let ActiveAnimation::LayoutHeight {
            node_index,
            from,
            to,
            ..
        } = animation
        else {
            continue;
        };
        let eased = animation.eased_progress(now);
        if let Some((_, rect)) = animated.iter_mut().find(|(idx, _)| idx == node_index) {
            rect.height = from + eased * (to - from);
        }
    }
    Some(animated)
}

// ---------------------------------------------------------------------------
// GPU render state
// ---------------------------------------------------------------------------
#[cfg(feature = "gpu")]
enum GpuState {
    Active {
        surface: RenderSurface<'static>,
        window: Arc<Window>,
    },
    Suspended(Option<Arc<Window>>),
}

// ---------------------------------------------------------------------------
// AI Bridge screenshot provider — reads the cached framebuffer
// ---------------------------------------------------------------------------
#[cfg(feature = "ai-bridge")]
struct FrameCacheScreenshot;

#[cfg(feature = "ai-bridge")]
impl w3cos_ai_bridge::server::ScreenshotProvider for FrameCacheScreenshot {
    fn capture_png(&self) -> Option<Vec<u8>> {
        crate::frame_cache::request_screenshot();
        crate::frame_cache::encode_png()
    }

    fn capture_annotated(&self) -> w3cos_ai_bridge::server::AnnotatedFrame {
        use w3cos_ai_bridge::screenshot::ElementAnnotation;
        use w3cos_ai_bridge::server::AnnotatedFrame;
        let marks = crate::frame_cache::layout_marks();
        if marks.is_empty() {
            return AnnotatedFrame::MissingLayout(
                "layout bounds are not available for this frame; annotated screenshot was not drawn",
            );
        }
        let Some((width, height, rgba, _)) = crate::frame_cache::snapshot() else {
            crate::frame_cache::request_screenshot();
            return AnnotatedFrame::MissingLayout(
                "framebuffer has not been presented yet; annotated screenshot was not drawn",
            );
        };
        let annotations = marks
            .into_iter()
            .map(|mark| ElementAnnotation {
                index: mark.index,
                node_id: mark.node_id,
                label: format!("{}: {}", mark.role, mark.name),
                bounds: mark.bounds,
                interactive: true,
            })
            .collect();
        AnnotatedFrame::Ready {
            width,
            height,
            rgba,
            annotations,
        }
    }

    fn layout_index_json(&self) -> Option<String> {
        let marks = crate::frame_cache::layout_marks();
        if marks.is_empty() {
            return None;
        }
        let entries: Vec<_> = marks
            .iter()
            .map(|mark| {
                serde_json::json!({
                    "index": mark.index,
                    "node_id": mark.node_id,
                    "role": mark.role,
                    "name": mark.name,
                    "interactive": true,
                })
            })
            .collect();
        Some(serde_json::to_string(&entries).unwrap_or_else(|_| "[]".into()))
    }

    fn layout_summary(&self) -> Option<String> {
        let marks = crate::frame_cache::layout_marks();
        if marks.is_empty() {
            return None;
        }
        let mut summary = format!(
            "UI: {} elements, {} interactive\n---\n",
            marks.len(),
            marks.len()
        );
        for mark in &marks {
            summary.push_str(&format!(
                "[{}] {}: {} [interactive]\n",
                mark.index, mark.role, mark.name
            ));
        }
        Some(summary)
    }

    fn invoke_layout_index(
        &self,
        index: u32,
        action: w3cos_ai_bridge::dom_access::ActionType,
    ) -> w3cos_ai_bridge::server::LayoutInvoke {
        use w3cos_ai_bridge::dom_access::ActionType;
        use w3cos_ai_bridge::server::LayoutInvoke;
        let marks = crate::frame_cache::layout_marks();
        let Some(mark) = marks.iter().find(|mark| mark.index == index) else {
            return LayoutInvoke::Absent;
        };
        match action {
            ActionType::Click | ActionType::Focus => {
                crate::frame_cache::enqueue_layout_click(mark.node_id);
                LayoutInvoke::Invoked
            }
            _ => LayoutInvoke::Rejected("component layout index accepts click or focus"),
        }
    }
}

// ---------------------------------------------------------------------------
// CPU presenter — softbuffer context/surface must be created once, not per frame
// ---------------------------------------------------------------------------

#[cfg(any(
    feature = "cpu-render",
    all(feature = "skia", any(target_os = "ios", target_os = "android"))
))]
struct CpuPresenter {
    window: Rc<Window>,
    #[cfg(feature = "cpu-render")]
    _context: Option<softbuffer::Context<winit::event_loop::OwnedDisplayHandle>>,
    #[cfg(feature = "cpu-render")]
    surface: Option<softbuffer::Surface<winit::event_loop::OwnedDisplayHandle, Rc<Window>>>,
    #[cfg(feature = "cpu-render")]
    framebuffer: Option<Pixmap>,
    #[cfg(all(feature = "skia", feature = "cpu-render"))]
    skia: Option<crate::render_skia::SkiaRasterizer>,
    #[cfg(all(feature = "skia", target_os = "ios"))]
    skia_metal: Option<crate::render_skia::SkiaMetalPresenter>,
    #[cfg(all(feature = "skia", target_os = "android"))]
    skia_vulkan: Option<crate::render_skia_vulkan::SkiaVulkanPresenter>,
    #[cfg(feature = "cpu-render")]
    clip_masks: render_cpu::ClipMaskCache,
    #[cfg(feature = "cpu-render")]
    buffer_size: (u32, u32),
}

struct ComponentVirtualList {
    engine: KeyedVirtualList<usize, Component, HashMap<usize, String>, ()>,
    template: Component,
    window: VisibleWindow,
    scroll_offset: f32,
}

struct TextCompositionState {
    index: usize,
    base_value: String,
    data: String,
}

#[derive(Clone, Debug)]
struct HostTreeScrollAnchor {
    scroll_host_id: u64,
    anchor_host_id: u64,
    visual_top: f32,
}

// ---------------------------------------------------------------------------
// App struct
// ---------------------------------------------------------------------------
struct App {
    builder: Option<fn() -> Component>,
    dom_setup: Option<fn()>,
    dom_mode: bool,
    root: Component,
    font: &'static fontdue::Font,
    mouse_x: f32,
    mouse_y: f32,
    scale_factor: f64,
    hovered_index: Option<usize>,
    pressed_index: Option<usize>,
    pointer_down_default_prevented: bool,
    touch_pointer_target: Option<usize>,
    focused_index: Option<usize>,
    #[cfg(target_os = "ios")]
    ios_ime_retry: Option<IosImeRetry>,
    #[cfg(target_os = "ios")]
    ios_ime_viewport_poll: Option<IosImeRetry>,
    text_input_values: HashMap<usize, String>,
    text_composition: Option<TextCompositionState>,
    hit_nodes: Vec<HitNode>,
    focusable_indices: Vec<usize>,
    layout_cache: Vec<(LayoutRect, usize)>,
    scrollable_nodes: Vec<(usize, LayoutRect, ScrollExtent)>,
    clip_only_nodes: Vec<(usize, LayoutRect)>,
    scroll_offsets: HashMap<usize, (f32, f32)>,
    overscroll_states: HashMap<usize, OverscrollState>,
    last_overscroll_tick: Option<Instant>,
    initialized_scroll_targets: HashSet<usize>,
    user_scrolled_nodes: HashSet<usize>,
    sticky_counter_bases: HashMap<usize, i64>,
    sticky_marker_index: HashMap<usize, HashMap<usize, Vec<f32>>>,
    pending_sticky_scrolls: HashSet<usize>,
    virtual_lists: HashMap<usize, ComponentVirtualList>,
    virtual_scroll_indices: HashMap<usize, usize>,
    needs_layout: bool,
    needs_tree_rebuild: bool,
    needs_style_refresh: bool,
    needs_text_refresh: bool,
    animations: Vec<ActiveAnimation>,
    last_frame_time: Option<Instant>,
    modifiers: ModifiersState,
    last_touch_y: Option<f32>,
    touch_start_position: Option<(f32, f32)>,
    touch_samples: VecDeque<(Instant, f32)>,
    touch_scroll_active: bool,
    touch_scroll_index: Option<usize>,
    #[cfg(any(target_os = "ios", target_os = "android"))]
    back_swipe_start: Option<(f32, f32)>,
    #[cfg(any(target_os = "ios", target_os = "android"))]
    back_swipe_active: bool,
    kinetic_scroll: Option<KineticScroll>,
    content_inset_top: f32,
    viewport: ViewportLayout,
    repaint_mode: RepaintMode,
    recent_scroll_damage: Vec<ScrollDamage>,
    recent_external_damage_indices: Vec<usize>,
    /// Blink-style compositor-first scrolling: present the retained scroll
    /// frame before committing host-tree work scheduled by the scroll event.
    deferred_host_tree_scroll_commit: bool,
    /// Compositor-only distance travelled per scroll host since the last
    /// Host-tree virtual-window commit.
    deferred_host_tree_scroll_distance: HashMap<usize, f32>,
    /// Blink-style scroll-anchor suppression window. ResizeObserver work can
    /// land immediately after touch end, when `touch_scroll_active` is already
    /// false but the user's just-written scroll offset is still authoritative.
    host_tree_scroll_anchor_suppressed_until: Option<Instant>,
    /// Layout generation most recently delivered to ResizeObserver. Blink
    /// only enters the observer delivery loop after layout invalidation;
    /// polling every event-loop turn makes scrolling proportional to the
    /// mounted DOM size even when geometry is unchanged.
    resize_observer_layout_generation: Option<u64>,

    /// UA presenter selection when both GPU and CPU backends are compiled in.
    #[cfg(all(feature = "gpu", feature = "cpu-render"))]
    using_gpu: bool,

    // Performance: persistent layout engine (avoids TaffyTree rebuild on resize)
    layout_engine: LayoutEngine,
    // Performance: scroll ancestor map (avoids O(n*depth) parent walk)
    scroll_ancestor: Vec<Option<usize>>,
    flat_parents: Vec<Option<usize>>,
    /// Per-node `EventAction` from the last flatten of `root`. Kept across
    /// frames and rebuilt only when the component tree is walked again, so
    /// scroll and hit-testing do not re-flatten a large document.
    flat_actions: Vec<EventAction>,
    /// Blink maps layout objects to paint/scroll nodes once. Rebuilt with
    /// `flat_actions` and reused on every programmatic scroll frame.
    host_indices: HashMap<u64, usize>,
    paint_artifact: PaintArtifact,
    retained_layers: RetainedLayerTree,
    #[cfg(feature = "gpu")]
    retained_layer_scenes: Vec<Scene>,
    tile_manager: TileManager,
    // Performance: spatial grid for O(1) hit testing
    spatial_grid: SpatialGrid,
    // Performance: dirty frame detection
    paint_generation: u64,
    layout_generation: u64,
    first_frame_presented: bool,
    /// Pointer motion that arrived before the first painted frame. Layout and
    /// hover run after that frame so startup does not pay a second full layout.
    deferred_pre_paint_pointer: bool,
    /// Whether the platform surface is active. Rendering opportunities,
    /// including rAF callbacks, pause while the application is suspended.
    rendering_active: bool,

    // DevTools integration (Chrome DevTools Protocol)
    #[cfg(feature = "devtools")]
    devtools_handle: Option<crate::devtools::DevToolsHandle>,
    #[cfg(feature = "devtools")]
    devtools_highlight: Option<i64>,

    // AI Bridge HTTP server
    #[cfg(feature = "ai-bridge")]
    ai_bridge_handle: Option<w3cos_ai_bridge::AiBridgeHandle>,

    // GPU-specific
    /// Created only when the GPU presenter is actually selected. A CPU /
    /// software window must not pay for a wgpu instance, Vulkan ICDs, or a
    /// cloned UI font blob.
    #[cfg(feature = "gpu")]
    render_cx: Option<RenderContext>,
    #[cfg(feature = "gpu")]
    renderers: Vec<Option<Renderer>>,
    #[cfg(feature = "gpu")]
    gpu_state: GpuState,
    #[cfg(feature = "gpu")]
    scene: Scene,
    #[cfg(feature = "gpu")]
    font_data: Option<FontData>,
    #[cfg(feature = "gpu")]
    glyph_cache: render_gpu::GlyphCache,
    #[cfg(feature = "gpu")]
    gpu_filter_pipelines: Option<crate::gpu_filter::GpuFilterPipelines>,
    #[cfg(feature = "gpu")]
    gpu_layer_textures: Option<crate::gpu_filter::GpuLayerTextures>,
    #[cfg(feature = "gpu")]
    gpu_output_texture_pool: crate::gpu_filter::GpuOutputTexturePool,

    // CPU presenter — softbuffer path; also the iOS/Android Skia window owner.
    #[cfg(any(
        feature = "cpu-render",
        all(feature = "skia", any(target_os = "ios", target_os = "android"))
    ))]
    cpu: Option<CpuPresenter>,
}

impl App {
    fn new_reactive(builder: fn() -> Component) -> Self {
        let root = builder();
        Self::create(Some(builder), None, false, root)
    }

    fn new_static(root: Component) -> Self {
        Self::create(None, None, false, root)
    }

    fn new_dom(setup: fn()) -> Self {
        crate::dom::reset_document();
        setup();
        crate::jsdom::drain_bootstrap_tasks(64);
        let root = crate::dom::to_component_tree();
        crate::dom::clear_document_dirty();
        Self::create(None, Some(setup), true, root)
    }

    fn create(
        builder: Option<fn() -> Component>,
        dom_setup: Option<fn()>,
        dom_mode: bool,
        root: Component,
    ) -> Self {
        // Layout and every rendering backend share the Host-selected system
        // face; deterministic embedded faces are restricted to tests.
        let font = layout::layout_font();

        let mut app = Self {
            builder,
            dom_setup,
            dom_mode,
            root,
            font,
            mouse_x: 0.0,
            mouse_y: 0.0,
            scale_factor: 1.0,
            hovered_index: None,
            pressed_index: None,
            pointer_down_default_prevented: false,
            touch_pointer_target: None,
            focused_index: None,
            #[cfg(target_os = "ios")]
            ios_ime_retry: None,
            #[cfg(target_os = "ios")]
            ios_ime_viewport_poll: None,
            text_input_values: HashMap::new(),
            text_composition: None,
            hit_nodes: Vec::new(),
            focusable_indices: Vec::new(),
            layout_cache: Vec::new(),
            scrollable_nodes: Vec::new(),
            clip_only_nodes: Vec::new(),
            scroll_offsets: HashMap::new(),
            overscroll_states: HashMap::new(),
            last_overscroll_tick: None,
            initialized_scroll_targets: HashSet::new(),
            user_scrolled_nodes: HashSet::new(),
            sticky_counter_bases: HashMap::new(),
            sticky_marker_index: HashMap::new(),
            pending_sticky_scrolls: HashSet::new(),
            virtual_lists: HashMap::new(),
            virtual_scroll_indices: HashMap::new(),
            needs_layout: true,
            needs_tree_rebuild: true,
            needs_style_refresh: false,
            needs_text_refresh: false,
            animations: Vec::new(),
            last_frame_time: None,
            modifiers: ModifiersState::default(),
            last_touch_y: None,
            touch_start_position: None,
            touch_samples: VecDeque::new(),
            touch_scroll_active: false,
            touch_scroll_index: None,
            #[cfg(any(target_os = "ios", target_os = "android"))]
            back_swipe_start: None,
            #[cfg(any(target_os = "ios", target_os = "android"))]
            back_swipe_active: false,
            kinetic_scroll: None,
            content_inset_top: if w3cos_std::safe_area::is_enabled() {
                0.0
            } else {
                IOS_CONTENT_INSET_TOP
            },
            viewport: ViewportLayout {
                layout_w: 1.0,
                layout_h: 1.0,
                offset_y: 0.0,
                keyboard_inset_bottom: 0.0,
            },
            repaint_mode: RepaintMode::Full,
            recent_scroll_damage: Vec::new(),
            recent_external_damage_indices: Vec::new(),
            deferred_host_tree_scroll_commit: false,
            deferred_host_tree_scroll_distance: HashMap::new(),
            host_tree_scroll_anchor_suppressed_until: None,
            resize_observer_layout_generation: None,
            #[cfg(all(feature = "gpu", feature = "cpu-render"))]
            using_gpu: true,

            layout_engine: LayoutEngine::new(),
            scroll_ancestor: Vec::new(),
            flat_parents: Vec::new(),
            flat_actions: Vec::new(),
            host_indices: HashMap::new(),
            paint_artifact: PaintArtifact::default(),
            retained_layers: RetainedLayerTree::default(),
            #[cfg(feature = "gpu")]
            retained_layer_scenes: Vec::new(),
            tile_manager: TileManager::default(),
            spatial_grid: SpatialGrid::empty(),
            paint_generation: 0,
            layout_generation: 0,
            first_frame_presented: false,
            deferred_pre_paint_pointer: false,
            rendering_active: false,

            #[cfg(feature = "devtools")]
            devtools_handle: None,
            #[cfg(feature = "devtools")]
            devtools_highlight: None,

            #[cfg(feature = "ai-bridge")]
            ai_bridge_handle: None,

            #[cfg(feature = "gpu")]
            render_cx: None,
            #[cfg(feature = "gpu")]
            renderers: vec![],
            #[cfg(feature = "gpu")]
            gpu_state: GpuState::Suspended(None),
            #[cfg(feature = "gpu")]
            scene: Scene::new(),
            #[cfg(feature = "gpu")]
            font_data: None,
            #[cfg(feature = "gpu")]
            glyph_cache: render_gpu::GlyphCache::new(),
            #[cfg(feature = "gpu")]
            gpu_filter_pipelines: None,
            #[cfg(feature = "gpu")]
            gpu_layer_textures: None,
            #[cfg(feature = "gpu")]
            gpu_output_texture_pool: crate::gpu_filter::GpuOutputTexturePool::new(),

            #[cfg(any(
                feature = "cpu-render",
                all(feature = "skia", any(target_os = "ios", target_os = "android"))
            ))]
            cpu: None,
        };
        app.ensure_flat_index();
        app
    }

    fn paint(&mut self) {
        #[cfg(all(feature = "gpu", feature = "cpu-render"))]
        {
            if self.using_gpu {
                self.paint_gpu();
            } else {
                self.paint_cpu();
            }
            crate::uitest::write_snapshot();
            return;
        }
        #[cfg(all(feature = "gpu", not(feature = "cpu-render")))]
        self.paint_gpu();
        #[cfg(all(feature = "cpu-render", not(feature = "gpu")))]
        self.paint_cpu();
        #[cfg(all(
            not(feature = "gpu"),
            not(feature = "cpu-render"),
            feature = "skia",
            any(target_os = "ios", target_os = "android")
        ))]
        self.paint_cpu();
        #[cfg(not(all(feature = "gpu", feature = "cpu-render")))]
        crate::uitest::write_snapshot();
    }

    fn process_uitest_commands(&mut self) {
        for command in crate::uitest::drain_pending_commands(256) {
            let applied = match &command {
                crate::uitest::PendingCommand::Action(action) => {
                    state::execute_action(&state::parse_action_string(action));
                    let changed = state::is_dirty();
                    if changed {
                        self.rebuild_if_dirty();
                        self.repaint_mode = RepaintMode::Full;
                    }
                    changed
                }
                crate::uitest::PendingCommand::Scroll(dy) => {
                    self.ensure_layout();
                    let target = self
                        .scrollable_nodes
                        .iter()
                        .max_by(|(_, _, left), (_, _, right)| {
                            left.max_y
                                .partial_cmp(&right.max_y)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                        .map(|(index, _, _)| *index);
                    target
                        .map(|index| self.scroll_node_by(index, *dy).abs() > 0.001)
                        .unwrap_or(false)
                }
                crate::uitest::PendingCommand::Click(index) => {
                    let exists = self
                        .hit_nodes
                        .iter()
                        .any(|hit| hit.index == *index && hit.is_interactive);
                    if exists {
                        self.handle_click(*index);
                    }
                    exists
                }
                crate::uitest::PendingCommand::Input { index, value } => {
                    let current =
                        self.text_input_values.get(index).cloned().or_else(|| {
                            match self.get_kind_at(*index) {
                                Some(ComponentKind::TextInput { value, .. }) => Some(value.clone()),
                                _ => None,
                            }
                        });
                    current
                        .map(|current| {
                            let (data, input_type) = text_input_delta(&current, value);
                            self.apply_native_text_input(
                                *index,
                                value.clone(),
                                &data,
                                input_type,
                                false,
                            )
                        })
                        .unwrap_or(false)
                }
            };
            crate::uitest::record_command_result(&command, applied);
        }

        if crate::uitest::take_repaint_request() {
            self.microtask_checkpoint();
            self.rebuild_if_dirty();
            self.request_repaint();
        }
        self.schedule_next_bench_repaint();
    }

    fn schedule_next_bench_repaint(&mut self) {
        if crate::uitest::take_bench_repaint() {
            self.repaint_mode = RepaintMode::Full;
            self.request_repaint();
        }
    }

    /// Run the HTML microtask checkpoint at a native task boundary.
    ///
    /// Event listeners run synchronously, but Promise reactions and
    /// `queueMicrotask` callbacks must settle before the next platform task.
    /// Rebuild once after the queue reaches quiescence so DOM changes
    /// produced by those jobs are visible without requiring a second input.
    fn microtask_checkpoint(&mut self) -> usize {
        self.microtask_checkpoint_impl(true)
    }

    /// Checkpoint reached inside the current rendering opportunity. DOM/state
    /// work is rebuilt before paint, so it must not request a redundant frame.
    fn rendering_microtask_checkpoint(&mut self) -> usize {
        self.microtask_checkpoint_impl(false)
    }

    fn microtask_checkpoint_impl(&mut self, request_repaint: bool) -> usize {
        let ran = crate::jsdom::drain_microtasks();
        if ran > 0
            || state::is_dirty()
            || host_runtime::has_pending_render()
            || (self.dom_mode && crate::dom::is_document_dirty())
        {
            self.rebuild_if_dirty();
            if request_repaint {
                self.request_repaint();
            }
        }
        ran
    }

    fn prepare_compositor_tiles(&mut self) -> (Vec<TileRequest>, HashSet<usize>) {
        let velocity_y = self
            .recent_scroll_damage
            .last()
            .map(|damage| damage.delta_y * 60.0)
            .unwrap_or_default();
        let candidates: Vec<_> = self
            .paint_artifact
            .display_items
            .iter()
            .map(|item| {
                let mut visual = item.visual_rect;
                if let Some(scroll_index) = self
                    .scroll_ancestor
                    .get(item.client_index)
                    .copied()
                    .flatten()
                    && let Some((scroll_x, scroll_y)) = self.scroll_offsets.get(&scroll_index)
                {
                    visual.x -= scroll_x;
                    visual.y -= scroll_y;
                }
                (item.client_index, visual)
            })
            .collect();
        let requests = self.tile_manager.prepare_frame(
            self.paint_artifact.generation,
            LayoutRect {
                x: 0.0,
                y: 0.0,
                width: self.viewport.layout_w,
                height: self.viewport.layout_h,
            },
            velocity_y,
            self.scale_factor as f32,
            candidates,
        );
        let clients = requests
            .iter()
            .flat_map(|request| self.tile_manager.clients_for(request.id))
            .collect();
        (requests, clients)
    }

    fn complete_compositor_tiles(&mut self, requests: &[TileRequest]) {
        for request in requests {
            self.tile_manager.mark_ready(request.id, request.generation);
        }
    }

    fn collect_scroll_interest_text(
        &self,
        scale: f32,
        tile_clients: &HashSet<usize>,
    ) -> Vec<text_layout::TextPrepaintRequest> {
        let Some(damage) = self.recent_scroll_damage.last().copied() else {
            return Vec::new();
        };
        let Some((_, scrollport, _)) = self
            .scrollable_nodes
            .iter()
            .find(|(index, _, _)| *index == damage.index)
        else {
            return Vec::new();
        };
        let scroll_y = self
            .scroll_offsets
            .get(&damage.index)
            .map(|(_, y)| *y)
            .unwrap_or_default();
        let direction = damage.delta_y.signum();
        if direction == 0.0 {
            return Vec::new();
        }
        let lookahead = (scrollport.height * 1.5 + damage.delta_y.abs() * 4.0)
            .clamp(scrollport.height, scrollport.height * 3.0);
        let flat = self.paint_artifact.nodes.as_slice();
        let mut requests = Vec::new();
        for &(rect, index) in &self.layout_cache {
            if index == damage.index
                || (!tile_clients.is_empty() && !tile_clients.contains(&index))
                || !node_is_descendant_of(index, damage.index, &self.flat_parents)
            {
                continue;
            }
            let visual_top = rect.y - scroll_y;
            let visual_bottom = visual_top + rect.height;
            // Include the current viewport as well as the directional
            // lookahead. A fast fling can replace the virtual window between
            // frames; those newly mounted, already-visible rows did not exist
            // during the previous prepaint pass.
            let in_interest = if direction > 0.0 {
                visual_bottom > scrollport.y - 32.0
                    && visual_top < scrollport.y + scrollport.height + lookahead
            } else {
                visual_top < scrollport.y + scrollport.height + 32.0
                    && visual_bottom > scrollport.y - lookahead
            };
            if !in_interest {
                continue;
            }
            let Some(node) = flat.get(index) else {
                continue;
            };
            let text = match &node.kind {
                ComponentKind::Text { content } => content.clone(),
                ComponentKind::Button { label } => label.clone(),
                ComponentKind::TextInput {
                    value,
                    placeholder,
                    secure,
                } => {
                    if value.is_empty() {
                        placeholder.clone()
                    } else if *secure {
                        "•".repeat(value.chars().count())
                    } else {
                        value.clone()
                    }
                }
                _ => continue,
            };
            let padding = node.style.padding_lengths();
            let horizontal_inset = if node.style.background.a > 0 {
                node.style.border_width() * 2.0
            } else {
                padding.left + padding.right + node.style.border_width() * 2.0
            };
            requests.push(text_layout::TextPrepaintRequest {
                text,
                width: ((rect.width - horizontal_inset).max(1.0)) * scale,
                font_size: node.style.font_size * scale,
                white_space: node.style.white_space(),
            });
            if requests.len() >= 128 {
                break;
            }
        }
        requests
    }

    #[cfg(feature = "gpu")]
    fn collect_scroll_interest_display_chunks(
        &self,
        tile_clients: &HashSet<usize>,
    ) -> Vec<render_gpu::DisplayChunkPrepaintRequest> {
        let Some(damage) = self.recent_scroll_damage.last().copied() else {
            return Vec::new();
        };
        let Some((_, scrollport, _)) = self
            .scrollable_nodes
            .iter()
            .find(|(index, _, _)| *index == damage.index)
        else {
            return Vec::new();
        };
        let scroll_y = self
            .scroll_offsets
            .get(&damage.index)
            .map(|(_, y)| *y)
            .unwrap_or_default();
        let direction = damage.delta_y.signum();
        if direction == 0.0 {
            return Vec::new();
        }
        let lookahead = (scrollport.height * 1.5 + damage.delta_y.abs() * 4.0)
            .clamp(scrollport.height, scrollport.height * 3.0);
        let flat = self.paint_artifact.nodes.as_slice();
        let mut requests = Vec::new();
        for &(rect, index) in &self.layout_cache {
            if index == damage.index
                || (!tile_clients.is_empty() && !tile_clients.contains(&index))
                || !node_is_descendant_of(index, damage.index, &self.flat_parents)
            {
                continue;
            }
            let visual_top = rect.y - scroll_y;
            let visual_bottom = visual_top + rect.height;
            // Prepaint newly mounted visible chunks too. Limiting this to the
            // offscreen lookahead makes their first frame pay synchronous text
            // layout/display-list construction, which presents as a flash
            // when the virtualizer swaps windows during a fast fling.
            let in_interest = if direction > 0.0 {
                visual_bottom > scrollport.y - 32.0
                    && visual_top < scrollport.y + scrollport.height + lookahead
            } else {
                visual_top < scrollport.y + scrollport.height + 32.0
                    && visual_bottom > scrollport.y - lookahead
            };
            if !in_interest {
                continue;
            }
            let Some(node) = flat.get(index) else {
                continue;
            };
            if !matches!(
                node.kind,
                ComponentKind::Text { .. } | ComponentKind::Button { .. }
            ) {
                continue;
            }
            requests.push(render_gpu::DisplayChunkPrepaintRequest {
                kind: node.kind.clone(),
                style: node.style.as_style().clone(),
                width: rect.width,
                height: rect.height,
            });
            if requests.len() >= 128 {
                break;
            }
        }
        requests
    }

    fn get_window_gpu(&self) -> Option<&Window> {
        #[cfg(feature = "gpu")]
        {
            return match &self.gpu_state {
                GpuState::Active { window, .. } => Some(window.as_ref()),
                GpuState::Suspended(Some(w)) => Some(w.as_ref()),
                GpuState::Suspended(None) => None,
            };
        }
        #[cfg(not(feature = "gpu"))]
        {
            None
        }
    }

    fn get_window(&self) -> Option<&Window> {
        #[cfg(all(feature = "gpu", feature = "cpu-render"))]
        {
            if self.using_gpu {
                return self.get_window_gpu();
            }
            return self.cpu.as_ref().map(|cpu| cpu.window.as_ref());
        }
        #[cfg(all(feature = "gpu", not(feature = "cpu-render")))]
        {
            return self.get_window_gpu();
        }
        #[cfg(all(feature = "cpu-render", not(feature = "gpu")))]
        {
            return self.cpu.as_ref().map(|cpu| cpu.window.as_ref());
        }
        #[cfg(all(
            not(feature = "gpu"),
            not(feature = "cpu-render"),
            feature = "skia",
            any(target_os = "ios", target_os = "android")
        ))]
        {
            return self.cpu.as_ref().map(|cpu| cpu.window.as_ref());
        }
        #[cfg(all(
            not(any(feature = "gpu", feature = "cpu-render")),
            not(all(feature = "skia", any(target_os = "ios", target_os = "android")))
        ))]
        {
            None
        }
    }

    #[cfg(any(
        feature = "cpu-render",
        all(feature = "skia", any(target_os = "ios", target_os = "android"))
    ))]
    fn ensure_cpu_presenter(&mut self, event_loop: &ActiveEventLoop) {
        if self.cpu.is_some() {
            return;
        }
        let attrs = default_window_attributes();
        let window = Rc::new(event_loop.create_window(attrs).unwrap());
        self.scale_factor = window.scale_factor();
        #[cfg(all(feature = "skia", target_os = "ios"))]
        let skia_metal = skia_backend_requested()
            .then(|| crate::render_skia::SkiaMetalPresenter::new_host(&window))
            .flatten();
        #[cfg(all(feature = "skia", target_os = "android"))]
        let skia_vulkan = skia_backend_requested()
            .then(|| crate::render_skia_vulkan::SkiaVulkanPresenter::new_host(&window))
            .flatten();
        #[cfg(all(feature = "skia", target_os = "android"))]
        if skia_backend_requested() && skia_vulkan.is_none() {
            #[cfg(feature = "cpu-render")]
            eprintln!("[W3C OS] Skia Vulkan unavailable; falling back to Skia raster");
            #[cfg(not(feature = "cpu-render"))]
            eprintln!(
                "[W3C OS] Skia Vulkan presenter unavailable; this mobile artifact does not include a software renderer"
            );
        }
        #[cfg(all(feature = "skia", target_os = "ios", not(feature = "cpu-render")))]
        if skia_backend_requested() && skia_metal.is_none() {
            eprintln!(
                "[W3C OS] Skia Metal presenter unavailable; this mobile artifact does not include a software renderer"
            );
        }
        #[cfg(all(feature = "skia", target_os = "ios"))]
        let direct_skia = skia_metal.is_some();
        #[cfg(all(feature = "skia", target_os = "android"))]
        let direct_skia = skia_vulkan.is_some();
        #[cfg(not(all(feature = "skia", any(target_os = "ios", target_os = "android"))))]
        let direct_skia = false;
        #[cfg(not(feature = "cpu-render"))]
        let _ = direct_skia;
        // Chromium keeps software and accelerated raster modes mutually
        // exclusive. A direct Skia presenter owns the native window, so do
        // not also create softbuffer's backing store and a CPU raster surface.
        #[cfg(feature = "cpu-render")]
        let (context, surface) = if direct_skia {
            (None, None)
        } else {
            let context = softbuffer::Context::new(event_loop.owned_display_handle())
                .expect("softbuffer context");
            let surface =
                softbuffer::Surface::new(&context, window.clone()).expect("softbuffer surface");
            (Some(context), Some(surface))
        };
        self.cpu = Some(CpuPresenter {
            window,
            #[cfg(feature = "cpu-render")]
            _context: context,
            #[cfg(feature = "cpu-render")]
            surface,
            #[cfg(feature = "cpu-render")]
            framebuffer: None,
            #[cfg(all(feature = "skia", feature = "cpu-render"))]
            skia: (!direct_skia)
                .then(crate::render_skia::SkiaRasterizer::new_host)
                .flatten(),
            #[cfg(all(feature = "skia", target_os = "ios"))]
            skia_metal,
            #[cfg(all(feature = "skia", target_os = "android"))]
            skia_vulkan,
            #[cfg(feature = "cpu-render")]
            clip_masks: render_cpu::ClipMaskCache::default(),
            #[cfg(feature = "cpu-render")]
            buffer_size: (0, 0),
        });
        self.needs_layout = true;
    }

    fn rebuild_if_dirty(&mut self) {
        let host_dirty = host_runtime::has_pending_render();
        let signal_dirty = state::is_dirty() || host_dirty;
        let dom_dirty = self.dom_mode && crate::dom::is_document_dirty();

        if !signal_dirty && !dom_dirty {
            return;
        }

        // A host commit replaces the component tree. Move the old tree out
        // instead of deep-cloning every mounted row before building its
        // replacement; the old tree remains available for diffing, stable
        // index remapping and transition discovery below.
        let old_root = if self.dom_mode || self.builder.is_some() {
            std::mem::replace(&mut self.root, Component::root(Vec::new()))
        } else {
            self.root.clone()
        };

        if signal_dirty {
            state::clear_dirty();
        }
        if host_dirty {
            // Drain before calling the builder. Ref callbacks and effects may
            // enqueue a follow-up render while the new tree is being built;
            // that work must remain pending for the next event-loop turn.
            host_runtime::clear_pending_render();
        }
        if dom_dirty {
            crate::dom::clear_document_dirty();
        }

        if self.dom_mode {
            self.root = crate::dom::to_component_tree();
            self.flat_actions.clear();
            self.host_indices.clear();
            self.needs_layout = true;
            self.needs_tree_rebuild = true;
            self.repaint_mode = RepaintMode::Full;
            self.hovered_index = None;
            self.pressed_index = None;
            self.collect_transition_animations(&old_root);
            self.ensure_flat_index();
        } else if let Some(builder) = self.builder {
            let old_flat = layout::pre_flatten(&old_root);
            let builder_started = Instant::now();
            self.root = builder();
            crate::perf::record_tree_builder(builder_started.elapsed());
            let reconcile_started = Instant::now();
            let new_flat = layout::pre_flatten(&self.root);
            self.flat_actions = new_flat.iter().map(|node| node.on_click.clone()).collect();
            self.flat_parents = new_flat.iter().map(|node| node.parent).collect();
            self.host_indices = host_indices_from_actions(&self.flat_actions);
            let visual_output_changed =
                host_dirty && host_tree_rebuild_changes_visual_output(&old_flat, &new_flat);
            let stable_index_remap = build_stable_index_remap(&old_flat, &new_flat);
            let external_damage_indices = host_dirty.then(|| {
                old_flat
                    .iter()
                    .zip(&new_flat)
                    .enumerate()
                    .filter_map(|(old_index, (old, new))| {
                        let inside_active_scroll = self.recent_scroll_damage.iter().any(|damage| {
                            old_index == damage.index
                                || node_is_descendant_of(
                                    old_index,
                                    damage.index,
                                    &self.flat_parents,
                                )
                        });
                        (!inside_active_scroll && host_tree_node_changes_visual_output(old, new))
                            .then(|| stable_index_remap.get(&old_index).copied())
                            .flatten()
                    })
                    .collect::<Vec<_>>()
            });
            remap_indexed_map(&mut self.scroll_offsets, &stable_index_remap);
            remap_indexed_map(&mut self.overscroll_states, &stable_index_remap);
            remap_indexed_set(&mut self.initialized_scroll_targets, &stable_index_remap);
            remap_indexed_set(&mut self.user_scrolled_nodes, &stable_index_remap);
            remap_indexed_set(&mut self.pending_sticky_scrolls, &stable_index_remap);
            remap_indexed_map(
                &mut self.deferred_host_tree_scroll_distance,
                &stable_index_remap,
            );
            if let Some(index) = self.touch_scroll_index {
                self.touch_scroll_index = stable_index_remap.get(&index).copied();
            }
            if let Some(kinetic) = &mut self.kinetic_scroll {
                if let Some(&new_index) = stable_index_remap.get(&kinetic.index) {
                    kinetic.index = new_index;
                } else {
                    self.kinetic_scroll = None;
                }
            }
            let display_changed = !layout::layout_display_unchanged(&old_flat, &new_flat);
            let other_style_changed =
                !layout::layout_styles_unchanged_except_display(&old_flat, &new_flat);
            self.needs_layout = true;
            // Stable Show slots already exist in the persistent Taffy tree.
            // Patch their display styles and let Taffy dirty only affected
            // ancestors; rebuilding the entire tree makes a local card toggle
            // proportional to a long conversation's total node count.
            self.needs_tree_rebuild =
                !layout::layout_shape_unchanged(&old_flat, &new_flat) || other_style_changed;
            self.needs_style_refresh = display_changed && !self.needs_tree_rebuild;
            self.needs_text_refresh = !layout::layout_text_unchanged(&old_flat, &new_flat);
            self.repaint_mode = if visual_output_changed {
                // A standard virtualizer reuses the same host slots for
                // different rows. Once their text/image/input payload changes,
                // framebuffer strip-copying would move pixels rendered for the
                // previous rows and can leave duplicates or blank islands.
                repaint_after_host_tree_content_change(
                    std::mem::take(&mut self.repaint_mode),
                    &self.recent_scroll_damage,
                )
            } else if host_dirty {
                // A fixed-size virtual window only unmounts rows that have
                // already left the viewport. When the retained host slots keep
                // the same paint payload, preserve accumulated scroll damage.
                repaint_after_host_tree_rebuild(std::mem::take(&mut self.repaint_mode))
            } else {
                // Signal/DOM work outside the host adapter is never a deferred virtual-window
                // swap and therefore invalidates the complete frame.
                RepaintMode::Full
            };
            if let Some(indices) = external_damage_indices {
                for index in indices {
                    if !self.recent_external_damage_indices.contains(&index) {
                        self.recent_external_damage_indices.push(index);
                    }
                    if let RepaintMode::ExternalAfterScroll { damage_indices, .. } =
                        &mut self.repaint_mode
                        && !damage_indices.contains(&index)
                    {
                        damage_indices.push(index);
                    }
                }
            }
            self.hovered_index = None;
            self.pressed_index = None;
            self.collect_transition_animations(&old_root);
            crate::perf::record_tree_reconcile(reconcile_started.elapsed());
        }
        let drop_started = Instant::now();
        drop(old_root);
        crate::perf::record_tree_drop(drop_started.elapsed());
    }

    fn active_deferred_scroll_checkpoint_due(&self) -> bool {
        if !self.deferred_host_tree_scroll_commit
            || (!self.touch_scroll_active && self.kinetic_scroll.is_none())
        {
            return false;
        }
        self.deferred_host_tree_scroll_distance
            .iter()
            .any(|(index, distance)| {
                let viewport_extent = self
                    .scrollable_nodes
                    .iter()
                    .find(|(scroll_index, _, _)| scroll_index == index)
                    .map(|(_, rect, _)| rect.height)
                    .unwrap_or(self.viewport.layout_h);
                *distance >= deferred_scroll_checkpoint_distance(viewport_extent)
            })
    }

    fn host_tree_scroll_anchor_suppressed(&self) -> bool {
        self.touch_scroll_active
            || self.kinetic_scroll.is_some()
            || self
                .host_tree_scroll_anchor_suppressed_until
                .is_some_and(|deadline| Instant::now() < deadline)
    }

    fn flush_deferred_scroll_commit(&mut self, allow_active_checkpoint: bool) {
        // Keep direct manipulation on the retained compositor path for the
        // drag/fling, but advance the virtualizer's prepaint window before a
        // fast gesture can outrun its retained overscan. Multiple scroll
        // events are still coalesced into the latest host-tree update.
        let active = self.touch_scroll_active || self.kinetic_scroll.is_some();
        if active && (!allow_active_checkpoint || !self.active_deferred_scroll_checkpoint_due()) {
            return;
        }
        if !std::mem::take(&mut self.deferred_host_tree_scroll_commit) {
            return;
        }
        if !host_runtime::has_pending_render() {
            self.deferred_host_tree_scroll_distance.clear();
            return;
        }

        // Commit one coalesced host-tree virtual-window update. The normal path
        // calls this from the scroll event once the retained interest window
        // has travelled far enough; RedrawRequested remains a fallback when
        // the platform delivers paint before the next input sample.
        let commit_started = Instant::now();
        self.rebuild_if_dirty();
        crate::perf::record_tree_commit(commit_started.elapsed());
        self.deferred_host_tree_scroll_distance.clear();
        self.request_repaint();
    }

    fn materialize_virtual_list(
        &mut self,
        ordinal: usize,
        viewport_extent: f32,
        scroll_offset: f32,
    ) -> bool {
        let Some(node) = nth_virtual_list_mut(&mut self.root, ordinal) else {
            return false;
        };
        let ComponentKind::VirtualList {
            item_count,
            estimated_item_height,
            overscan,
            total_extent,
        } = node.kind
        else {
            return false;
        };
        if !self.virtual_lists.contains_key(&ordinal) {
            let Some(template) = node.children.first().cloned() else {
                return false;
            };
            self.virtual_lists.insert(
                ordinal,
                ComponentVirtualList {
                    engine: KeyedVirtualList::new(VirtualListConfig::new(
                        item_count,
                        estimated_item_height,
                        overscan,
                    )),
                    template,
                    window: VisibleWindow {
                        start: 0,
                        end: 0,
                        before_extent: 0.0,
                        visible_extent: 0.0,
                        after_extent: 0.0,
                    },
                    scroll_offset: 0.0,
                },
            );
        }

        let host = self.virtual_lists.get_mut(&ordinal).unwrap();
        host.engine.resize(item_count);
        let anchor_index = host.engine.index_at_offset(scroll_offset);
        host.engine.set_anchor(
            anchor_index,
            anchor_index,
            host.engine.offset_of(anchor_index) - scroll_offset,
        );
        let window = host.engine.visible_window(scroll_offset, viewport_extent);
        // A state update rebuilds `self.root`, so this node may be a
        // fresh VirtualList containing only its row template even when the
        // retained host's visible range and offset did not change. In that
        // case we must re-inject the mounted rows and both spacers instead of
        // taking the unchanged-window fast path.
        let node_has_materialized_window = node.children.len() == host.engine.mounted_len() + 2;
        if node_has_materialized_window
            && host.window == window
            && (host.scroll_offset - scroll_offset).abs() <= 0.01
            && (host.engine.total_extent() - total_extent).abs() <= 0.01
        {
            return false;
        }
        let template = host.template.clone();
        host.engine.reconcile(
            window,
            |index| index,
            |_, index| virtual_item_from_template(&template, index),
            |component, _, index| *component = virtual_item_from_template(&template, index),
            |_| None,
            |_, _| {},
        );
        host.window = window;
        host.scroll_offset = scroll_offset;
        let mut children = Vec::with_capacity(host.engine.mounted_len() + 2);
        children.push(virtual_spacer(window.before_extent));
        children.extend(host.engine.mounted().map(|item| item.node.clone()));
        children.push(virtual_spacer(window.after_extent));
        node.children = children;
        if let ComponentKind::VirtualList { total_extent, .. } = &mut node.kind {
            *total_extent = host.engine.total_extent();
        }
        true
    }

    fn materialize_all_virtual_lists(&mut self, viewport_extent: f32) -> bool {
        let count = count_virtual_lists(&self.root);
        let mut changed = false;
        for ordinal in 0..count {
            let offset = self
                .virtual_lists
                .get(&ordinal)
                .map(|host| host.scroll_offset)
                .unwrap_or(0.0);
            changed |= self.materialize_virtual_list(ordinal, viewport_extent, offset);
        }
        changed
    }

    fn collect_transition_animations(&mut self, old_root: &Component) {
        let old_flat = layout::pre_flatten(old_root);
        let new_flat = layout::pre_flatten(&self.root);
        let now = Instant::now();
        let old_by_id: HashMap<u64, (usize, &layout::FlatNodeInfo<'_>)> = old_flat
            .iter()
            .enumerate()
            .map(|(idx, node)| (node.stable_id, (idx, node)))
            .collect();

        for (idx, new_node) in new_flat.iter().enumerate() {
            let Some(transition) = &new_node.style.transition() else {
                continue;
            };
            let target_id = new_node.stable_id;
            let duration_ms = transition.duration_ms as f64;
            let delay_ms = transition.delay_ms as f64;
            let easing = transition.easing;

            let animates_opacity = matches!(
                transition.property,
                TransitionProperty::All | TransitionProperty::Opacity
            );
            let animates_background = matches!(
                transition.property,
                TransitionProperty::All | TransitionProperty::Background
            );
            let animates_transform = matches!(
                transition.property,
                TransitionProperty::All | TransitionProperty::Transform
            );
            let Some((old_idx, old_node)) = old_by_id.get(&target_id).copied() else {
                let is_side_panel = matches!(
                    new_node.style.width,
                    Dimension::Percent(percent) if percent >= 50.0
                ) && matches!(
                    new_node.style.height,
                    Dimension::Percent(percent) if percent >= 90.0
                );
                let is_overlay = matches!(
                    new_node.style.position,
                    Position::Absolute | Position::Fixed
                );
                // Host-tree ids are rebuilt on a state update and virtual
                // windows move later siblings between flat-tree indices. Only
                // overlay-shaped nodes receive an implicit enter transition;
                // ordinary content must provide two concrete style states.
                if !is_side_panel && !is_overlay {
                    continue;
                }
                // Conditional rendering inserts the entering subtree instead of
                // keeping a display:none wrapper around it. CSS transitions
                // still need an initial paint value, just as a browser gets
                // one from an enter class/keyframe before committing the
                // final style on the next frame.
                if !layout::is_node_visible(&new_flat, idx) {
                    continue;
                }
                if animates_opacity && new_node.style.opacity > 0.0 {
                    self.animations.push(ActiveAnimation::Opacity {
                        target_id,
                        node_index: idx,
                        from: 0.0,
                        to: new_node.style.opacity,
                        start: now,
                        duration_ms,
                        delay_ms,
                        easing,
                    });
                }
                if animates_transform {
                    let mut from = new_node.style.transform();
                    if is_side_panel || is_overlay {
                        let panel_width = match new_node.style.width {
                            Dimension::Percent(percent) => self.viewport.layout_w * percent / 100.0,
                            Dimension::Px(width) => width,
                            _ => self.viewport.layout_w * 0.8,
                        };
                        from.translate_x -= panel_width.max(48.0);
                    } else {
                        from.translate_y += 10.0;
                    }
                    self.animations.push(ActiveAnimation::Transform {
                        target_id,
                        node_index: idx,
                        from,
                        to: new_node.style.transform(),
                        start: now,
                        duration_ms,
                        delay_ms,
                        easing,
                    });
                }
                continue;
            };
            // A Show/conditional normally toggles display on a stable wrapper,
            // while the transitioning child keeps display:flex in both trees.
            // CSS transitions on that child still need to observe the effective
            // visibility change through its ancestors.
            let became_visible = !layout::is_node_visible(&old_flat, old_idx)
                && layout::is_node_visible(&new_flat, idx);

            if animates_opacity
                && (old_node.style.opacity != new_node.style.opacity || became_visible)
            {
                let from = self
                    .animations
                    .iter()
                    .rev()
                    .find(|animation| {
                        animation.target_id() == target_id
                            && animation.property() == AnimatedProperty::Opacity
                    })
                    .and_then(|animation| animation.sampled_opacity(now))
                    .unwrap_or_else(|| {
                        if became_visible {
                            0.0
                        } else {
                            old_node.style.opacity
                        }
                    });
                self.animations.retain(|animation| {
                    animation.target_id() != target_id
                        || animation.property() != AnimatedProperty::Opacity
                });
                self.animations.push(ActiveAnimation::Opacity {
                    target_id,
                    node_index: idx,
                    from,
                    to: new_node.style.opacity,
                    start: now,
                    duration_ms,
                    delay_ms,
                    easing,
                });
            }
            if animates_background
                && (old_node.style.background.r != new_node.style.background.r
                    || old_node.style.background.g != new_node.style.background.g
                    || old_node.style.background.b != new_node.style.background.b
                    || old_node.style.background.a != new_node.style.background.a)
            {
                let from = self
                    .animations
                    .iter()
                    .rev()
                    .find(|animation| {
                        animation.target_id() == target_id
                            && animation.property() == AnimatedProperty::Background
                    })
                    .and_then(|animation| animation.sampled_background(now))
                    .unwrap_or(old_node.style.background);
                self.animations.retain(|animation| {
                    animation.target_id() != target_id
                        || animation.property() != AnimatedProperty::Background
                });
                self.animations.push(ActiveAnimation::Background {
                    target_id,
                    node_index: idx,
                    from,
                    to: new_node.style.background,
                    start: now,
                    duration_ms,
                    delay_ms,
                    easing,
                });
            }
            if animates_transform
                && (old_node.style.transform() != new_node.style.transform() || became_visible)
            {
                let from = self
                    .animations
                    .iter()
                    .rev()
                    .find(|animation| {
                        animation.target_id() == target_id
                            && animation.property() == AnimatedProperty::Transform
                    })
                    .and_then(|animation| animation.sampled_transform(now))
                    .unwrap_or_else(|| {
                        let mut from = old_node.style.transform();
                        if became_visible {
                            from = new_node.style.transform();
                            let is_side_panel = matches!(
                                new_node.style.width,
                                Dimension::Percent(percent) if percent >= 50.0
                            ) && matches!(
                                new_node.style.height,
                                Dimension::Percent(percent) if percent >= 90.0
                            );
                            if is_side_panel
                                || matches!(
                                    new_node.style.position,
                                    Position::Absolute | Position::Fixed
                                )
                            {
                                let panel_width = match new_node.style.width {
                                    Dimension::Percent(percent) => {
                                        self.viewport.layout_w * percent / 100.0
                                    }
                                    Dimension::Px(width) => width,
                                    _ => self.viewport.layout_w * 0.8,
                                };
                                from.translate_x -= panel_width.max(48.0);
                            } else {
                                from.translate_y += 10.0;
                            }
                        }
                        from
                    });
                self.animations.retain(|animation| {
                    animation.target_id() != target_id
                        || animation.property() != AnimatedProperty::Transform
                });
                self.animations.push(ActiveAnimation::Transform {
                    target_id,
                    node_index: idx,
                    from,
                    to: new_node.style.transform(),
                    start: now,
                    duration_ms,
                    delay_ms,
                    easing,
                });
            }
        }
    }

    fn ensure_layout(&mut self) {
        self.ensure_layout_pass(0);
    }

    fn replay_deferred_pre_paint_pointer(&mut self) {
        if !self.deferred_pre_paint_pointer {
            return;
        }
        self.deferred_pre_paint_pointer = false;
        self.dispatch_cursor_moved_hover();
    }

    fn dispatch_cursor_moved_hover(&mut self) {
        self.ensure_layout();
        if let Some(idx) = self.hit_test(self.mouse_x, self.mouse_y) {
            self.dispatch_native_pointer(
                idx,
                "move",
                1,
                "mouse",
                -1,
                u16::from(self.pressed_index.is_some()),
                if self.pressed_index.is_some() {
                    0.5
                } else {
                    0.0
                },
            );
            self.rebuild_if_dirty();
        }
        self.update_hover_at_pointer();
    }

    fn publish_uitest_targets(
        &self,
        flat: &[layout::FlatNodeInfo<'_>],
        input_window_offset: (f32, f32),
    ) {
        crate::uitest::set_hit_targets(
            self.hit_nodes
                .iter()
                // Keep disabled DOM controls visible to UI diagnostics while
                // excluding them from normal activation and focus semantics.
                .filter(|hit| hit.is_interactive || dom_host_disabled(self.action_at(hit.index)))
                .map(|hit| {
                    let action = self.action_at(hit.index);
                    let kind =
                        uitest_kind_at(flat, hit.index).or_else(|| self.get_kind_at(hit.index));
                    let label = match kind {
                        Some(ComponentKind::Button { label }) if label.is_empty() => match action {
                            EventAction::NativeHost { id, .. } => {
                                crate::dom::get_descendant_text_content(*id as u32)
                            }
                            _ => String::new(),
                        },
                        Some(ComponentKind::Button { label }) => label.clone(),
                        Some(ComponentKind::TextInput { placeholder, .. }) => placeholder.clone(),
                        _ => String::new(),
                    };
                    let host_id = match action {
                        EventAction::NativeHost { id, .. } => Some(*id),
                        _ => None,
                    };
                    crate::uitest::UiHitTarget {
                        index: hit.index,
                        label,
                        action: format!("{action:?}"),
                        host_id,
                        disabled: host_id
                            .is_some_and(|id| crate::dom::has_attribute(id as u32, "disabled")),
                        aria_disabled: host_id
                            .and_then(|id| crate::dom::get_attribute(id as u32, "aria-disabled")),
                        interaction_state: host_id.and_then(|id| {
                            crate::dom::get_attribute(id as u32, "data-interaction-state")
                        }),
                        cx: hit.rect.x + hit.rect.width / 2.0 + input_window_offset.0,
                        cy: hit.rect.y + hit.rect.height / 2.0 + input_window_offset.1,
                    }
                })
                .collect(),
        );
        crate::uitest::set_input_targets(
            self.hit_nodes
                .iter()
                .filter(|hit| {
                    matches!(
                        uitest_kind_at(flat, hit.index).or_else(|| self.get_kind_at(hit.index)),
                        Some(ComponentKind::TextInput { .. })
                    )
                })
                .map(|hit| crate::uitest::UiInputTarget {
                    index: hit.index,
                    x: hit.rect.x + input_window_offset.0,
                    y: hit.rect.y + input_window_offset.1,
                    width: hit.rect.width,
                    height: hit.rect.height,
                })
                .collect(),
        );
        let rects = first_layout_rects_by_index(&self.layout_cache, flat.len());
        crate::uitest::set_image_targets(
            flat.iter()
                .enumerate()
                .filter_map(|(index, node)| {
                    let ComponentKind::Image { src } = node.kind else {
                        return None;
                    };
                    let rect = rects
                        .get(index)
                        .copied()
                        .flatten()
                        .unwrap_or_else(missing_uitest_image_rect);
                    let object_url_bytes = src
                        .starts_with("blob:w3cos/")
                        .then(|| {
                            w3cos_core::web::object_url_resource(src).map(|(bytes, _)| bytes.len())
                        })
                        .flatten();
                    let (decoded_width, decoded_height) = crate::image_loader::dimensions(src)
                        .map(|(width, height)| (Some(width), Some(height)))
                        .unwrap_or((None, None));
                    Some(crate::uitest::UiImageTarget {
                        src: src.clone(),
                        x: rect.x + input_window_offset.0,
                        y: rect.y + input_window_offset.1,
                        width: rect.width,
                        height: rect.height,
                        object_url_bytes,
                        decoded_width,
                        decoded_height,
                    })
                })
                .collect(),
        );
        crate::uitest::set_text_targets(
            flat.iter()
                .enumerate()
                .filter_map(|(index, node)| {
                    let ComponentKind::Text { content } = &node.kind else {
                        return None;
                    };
                    let rect = rects.get(index).copied().flatten()?;
                    Some(crate::uitest::UiTextTarget {
                        text: content.clone(),
                        x: rect.x + input_window_offset.0,
                        y: rect.y + input_window_offset.1,
                        width: rect.width,
                        height: rect.height,
                    })
                })
                .collect(),
        );
    }

    /// Flatten `root` once and keep the per-node actions/parents until the
    /// next structural walk. Callers that only need host ids or parents use
    /// this instead of `layout::pre_flatten` on every input event.
    fn ensure_flat_index(&mut self) {
        if self.flat_actions.len() == self.flat_parents.len()
            && !self.flat_actions.is_empty()
            && (self.paint_artifact.nodes.is_empty()
                || self.flat_actions.len() <= self.paint_artifact.nodes.len())
        {
            if self.host_indices.is_empty() {
                self.rebuild_host_indices();
            }
            return;
        }
        let flat = layout::pre_flatten(&self.root);
        self.flat_actions = flat.iter().map(|node| node.on_click.clone()).collect();
        self.flat_parents = flat.iter().map(|node| node.parent).collect();
        self.rebuild_host_indices();
    }

    fn rebuild_host_indices(&mut self) {
        self.host_indices = host_indices_from_actions(&self.flat_actions);
    }

    fn flat_action(&self, index: usize) -> Option<&EventAction> {
        self.flat_actions.get(index)
    }

    fn build_window_paint_artifact(
        &self,
        paint_nodes: Vec<PaintNode>,
        canvas_body_index: Option<usize>,
        width: f32,
        height: f32,
        previous: Option<&PaintArtifact>,
    ) -> PaintArtifact {
        let cull_mode = crate::paint_artifact::paint_cull_rect_mode();
        if cull_mode != 0 {
            let scroll_y = crate::jsdom::window_scroll_offset().1;
            let kept = previous.and_then(|artifact| artifact.cull_band);
            crate::paint_artifact::PAINT_CULL_BAND.with(|band| {
                band.set(Some(crate::paint_artifact::cull_band_for_viewport(
                    kept, scroll_y, height,
                )));
            });
            let scroller_y: Vec<(u32, f32)> = self
                .scrollable_nodes
                .iter()
                .map(|(index, _, _)| {
                    let y = self
                        .scroll_offsets
                        .get(index)
                        .map(|(_, y)| *y)
                        .unwrap_or(0.0);
                    (*index as u32, y)
                })
                .collect();
            let (shift_y, in_scroller, scroller_y) =
                crate::paint_artifact::overflow_cull_state(&self.scroll_ancestor, &scroller_y);
            crate::paint_artifact::set_paint_cull_scroll(shift_y, in_scroller, scroller_y);
        }
        let mut artifact = PaintArtifact::build_reusing(
            paint_nodes,
            &self.layout_cache,
            self.layout_generation + 1,
            canvas_body_index,
            Some((width, height)),
            previous,
        );
        if cull_mode != 0 {
            crate::paint_artifact::PAINT_CULL_BAND.with(|band| band.set(None));
            crate::paint_artifact::clear_paint_cull_scroll();
        }
        artifact.viewport_scroll = crate::jsdom::window_scroll_offset();
        artifact
    }

    /// A kept cull band that no longer covers the window viewport would omit
    /// boxes the next frame must paint. Rebuild the artifact from the current
    /// layout without walking the component tree again.
    fn refresh_window_cull_band(&mut self) {
        if crate::paint_artifact::paint_cull_rect_mode() == 0
            || self.paint_artifact.nodes.is_empty()
            || self.layout_cache.is_empty()
        {
            self.paint_artifact.viewport_scroll = crate::jsdom::window_scroll_offset();
            return;
        }
        let scroll = crate::jsdom::window_scroll_offset();
        self.paint_artifact.viewport_scroll = scroll;
        let scroller_y: Vec<(u32, f32)> = self
            .scrollable_nodes
            .iter()
            .map(|(index, _, _)| {
                let y = self
                    .scroll_offsets
                    .get(index)
                    .map(|(_, y)| *y)
                    .unwrap_or(0.0);
                (*index as u32, y)
            })
            .collect();
        if self
            .paint_artifact
            .cull_band_covers(scroll.1, self.viewport.layout_h, 0.0)
            && self.paint_artifact.overflow_cull_covers(&scroller_y)
        {
            return;
        }
        // CPU raster walks layout boxes and live scroll offsets. Blink moves
        // the CullRect / overflow interest rect without rebuilding every
        // paint node when only the scroll position changed on a clean layout.
        if !self.window_cull_rebuild_needs_display_items() {
            refresh_retained_cull_state(
                &mut self.paint_artifact,
                &self.scroll_ancestor,
                &scroller_y,
                scroll.1,
                self.viewport.layout_h,
            );
            return;
        }
        // GPU / Skia retained layers paint from display items, so a band
        // move still rebuilds the artifact. Move the kept nodes instead of
        // cloning the whole 75k list.
        let paint_nodes = std::mem::take(&mut self.paint_artifact.nodes);
        let canvas_body_index = self.paint_artifact.body_index;
        let width = self.viewport.layout_w;
        let height = self.viewport.layout_h;
        let previous = std::mem::take(&mut self.paint_artifact);
        let prev_texts = previous.text_fragments.clone();
        self.paint_artifact = self.build_window_paint_artifact(
            paint_nodes,
            canvas_body_index,
            width,
            height,
            Some(&previous),
        );
        self.paint_artifact.text_fragments = prev_texts;
        self.retained_layers.invalidate_recordings();
    }

    fn window_cull_rebuild_needs_display_items(&self) -> bool {
        #[cfg(feature = "skia")]
        if skia_backend_requested() {
            return true;
        }
        #[cfg(all(feature = "gpu", feature = "cpu-render"))]
        {
            return self.using_gpu;
        }
        #[cfg(all(feature = "gpu", not(feature = "cpu-render")))]
        {
            return true;
        }
        #[cfg(not(feature = "gpu"))]
        {
            false
        }
    }

    fn action_at(&self, index: usize) -> &EventAction {
        match self.flat_actions.get(index) {
            Some(action) => action,
            None => none_event_action(),
        }
    }

    #[cfg(feature = "cpu-render")]
    fn dump_retained_memory(&self) {
        if std::env::var_os("W3COS_MEM_DUMP").is_none() {
            return;
        }
        fn component_bytes(node: &Component) -> usize {
            let mut bytes = std::mem::size_of::<Component>()
                + node.children.capacity() * std::mem::size_of::<Component>();
            match &node.kind {
                ComponentKind::Text { content } => bytes += content.capacity(),
                ComponentKind::Button { label } => bytes += label.capacity(),
                ComponentKind::Image { src } => bytes += src.capacity(),
                ComponentKind::TextInput {
                    value, placeholder, ..
                } => bytes += value.capacity() + placeholder.capacity(),
                ComponentKind::SvgDocument { source, .. } => bytes += source.capacity(),
                _ => {}
            }
            if let EventAction::Invoke {
                input_placeholder, ..
            } = &node.on_click
            {
                bytes += input_placeholder.capacity();
            }
            if let Some(family) = node.style.font_family.as_ref() {
                bytes += family.capacity();
            }
            for child in &node.children {
                bytes += component_bytes(child);
            }
            bytes
        }
        fn paint_node_bytes(nodes: &[PaintNode]) -> usize {
            let mut bytes = nodes.len() * std::mem::size_of::<PaintNode>();
            for node in nodes {
                match &node.kind {
                    ComponentKind::Text { content } => bytes += content.capacity(),
                    ComponentKind::Button { label } => bytes += label.capacity(),
                    ComponentKind::Image { src } => bytes += src.capacity(),
                    ComponentKind::TextInput {
                        value, placeholder, ..
                    } => bytes += value.capacity() + placeholder.capacity(),
                    ComponentKind::SvgDocument { source, .. } => bytes += source.capacity(),
                    _ => {}
                }
                if let Some(family) = node.style.font_family.as_ref() {
                    bytes += family.capacity();
                }
            }
            bytes
        }
        fn action_bytes(actions: &[EventAction]) -> usize {
            let mut bytes = actions.len() * std::mem::size_of::<EventAction>();
            for action in actions {
                match action {
                    EventAction::Notify(a, b) => bytes += a.capacity() + b.capacity(),
                    EventAction::HistoryPush { path, .. } => bytes += path.capacity(),
                    EventAction::FetchGet { url, .. } => bytes += url.capacity(),
                    EventAction::SpeechRecognitionStart { lang, .. } => bytes += lang.capacity(),
                    EventAction::Invoke {
                        input_placeholder, ..
                    } => bytes += input_placeholder.capacity(),
                    _ => {}
                }
            }
            bytes
        }
        let rss_kb = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                status.lines().find_map(|line| {
                    line.strip_prefix("VmRSS:")
                        .and_then(|value| value.split_whitespace().next())
                        .and_then(|value| value.parse::<u64>().ok())
                })
            })
            .unwrap_or(0);
        eprintln!(
            "W3COS_MEM rss_kb={rss_kb} nodes={} component_bytes={} paint_nodes={} paint_node_bytes={} hit_nodes={} hit_node_bytes={} flat_actions={} flat_action_bytes={} layout_cache={} layout_cache_bytes={} paint_rects={} framebuffer_bytes={}",
            self.paint_artifact.nodes.len(),
            component_bytes(&self.root),
            self.paint_artifact.nodes.len(),
            paint_node_bytes(&self.paint_artifact.nodes),
            self.hit_nodes.len(),
            self.hit_nodes.capacity() * std::mem::size_of::<HitNode>(),
            self.flat_actions.len(),
            action_bytes(&self.flat_actions),
            self.layout_cache.len(),
            self.layout_cache.capacity() * std::mem::size_of::<(LayoutRect, usize)>(),
            self.paint_artifact.rect_by_index.len(),
            {
                #[cfg(feature = "cpu-render")]
                {
                    self.cpu
                        .as_ref()
                        .and_then(|cpu| cpu.framebuffer.as_ref())
                        .map(|pixmap| pixmap.data().len())
                        .unwrap_or(0)
                }
                #[cfg(not(feature = "cpu-render"))]
                {
                    0usize
                }
            }
        );
        eprintln!(
            "W3COS_MEM_SIZEOF component={} paint_node={} hit_node={} style={} event_action={} layout_rect={}",
            std::mem::size_of::<Component>(),
            std::mem::size_of::<PaintNode>(),
            std::mem::size_of::<HitNode>(),
            std::mem::size_of::<w3cos_std::style::Style>(),
            std::mem::size_of::<EventAction>(),
            std::mem::size_of::<LayoutRect>(),
        );
    }

    #[cfg(feature = "gpu")]
    fn ensure_gpu_runtime(&mut self) {
        if self.render_cx.is_none() {
            self.render_cx = Some(RenderContext::new());
        }
        if self.font_data.is_none() {
            let host_font = crate::font_face::host_ui_font();
            self.font_data = Some(render_gpu::make_owned_font_data(
                host_font.data.clone(),
                host_font.index,
            ));
        }
    }

    fn publish_webgl_canvases(&self) {
        if !crate::webgl_draw::has_live_contexts() {
            return;
        }
        if self.flat_actions.is_empty() {
            let flat = layout::pre_flatten(&self.root);
            crate::webgl_draw::publish_drawing_buffers(flat.iter().enumerate().filter_map(
                |(index, node)| match &node.on_click {
                    EventAction::NativeHost { id, .. } => {
                        u32::try_from(*id).ok().map(|id| (index, id))
                    }
                    _ => None,
                },
            ));
            return;
        }
        crate::webgl_draw::publish_drawing_buffers(
            self.flat_actions
                .iter()
                .enumerate()
                .filter_map(|(index, action)| match action {
                    EventAction::NativeHost { id, .. } => {
                        u32::try_from(*id).ok().map(|id| (index, id))
                    }
                    _ => None,
                }),
        );
    }

    fn ensure_layout_pass(&mut self, measurement_pass: u8) {
        let window = match self.get_window() {
            Some(w) => w,
            None => return,
        };
        let scale = self.scale_factor as f32;
        let size = window_backing_size(window);
        if size.width == 0 || size.height == 0 {
            return;
        }
        update_safe_area_from_window(&window, scale);
        let inset_top = if w3cos_std::safe_area::is_enabled() {
            0.0
        } else {
            self.content_inset_top
        };
        let viewport = ViewportLayout::from_window(
            &window,
            scale,
            inset_top,
            ViewportLayout::ime_open_for_app(self),
        );
        if state::note_shell_viewport(viewport.layout_w, viewport.layout_h) {
            state::mark_dirty();
        }
        #[cfg(target_os = "ios")]
        let input_window_offset = window
            .outer_position()
            .map(|position| (position.x as f32 / scale, position.y as f32 / scale))
            .unwrap_or((0.0, 0.0));
        #[cfg(not(target_os = "ios"))]
        let input_window_offset = (0.0, 0.0);

        if std::env::var_os("W3COS_INPUT_TRACE").is_some() && self.viewport != viewport {
            eprintln!(
                "[W3C OS][VIEWPORT] physical={}x{} scale={:.3} logical={:.1}x{:.1} offsetY={:.1} keyboard={:.1}",
                size.width,
                size.height,
                scale,
                viewport.layout_w,
                viewport.layout_h,
                viewport.offset_y,
                viewport.keyboard_inset_bottom
            );
        }

        if !self.needs_layout && !self.layout_cache.is_empty() && self.viewport == viewport {
            return;
        }
        let previous_viewport = self.viewport;
        self.viewport = viewport;
        if previous_viewport != viewport {
            crate::jsdom::set_device_pixel_ratio(self.scale_factor);
            crate::jsdom::set_viewport(viewport.layout_w as f64, viewport.layout_h as f64);
        }

        let w = viewport.layout_w;
        let layout_h = viewport.layout_h;
        let layout_offset_y = viewport.offset_y;

        if self.materialize_all_virtual_lists(layout_h) {
            self.needs_tree_rebuild = true;
        }

        let dummy_action = EventAction::None;
        let mut previous_artifact = std::mem::take(&mut self.paint_artifact);
        let old_paint_nodes = std::mem::take(&mut previous_artifact.nodes);
        let refresh_text = self.needs_text_refresh;
        self.needs_text_refresh = false;
        let reuse_flatten = !self.needs_tree_rebuild
            && !self.needs_style_refresh
            && !refresh_text
            && !old_paint_nodes.is_empty();
        let retained_flat = if reuse_flatten {
            Some(paint_nodes_as_flat(&old_paint_nodes, &dummy_action))
        } else {
            None
        };
        let walked_flat = if !reuse_flatten {
            Some(layout::pre_flatten(&self.root))
        } else {
            None
        };
        if let Some(flat) = walked_flat.as_ref() {
            self.flat_actions = flat.iter().map(|node| node.on_click.clone()).collect();
            self.flat_parents = flat.iter().map(|node| node.parent).collect();
            self.host_indices = host_indices_from_actions(&self.flat_actions);
        }
        let flat: &[layout::FlatNodeInfo<'_>] = retained_flat
            .as_deref()
            .or(walked_flat.as_deref())
            .expect("layout flatten");
        if self.needs_tree_rebuild {
            self.layout_engine.invalidate();
            self.needs_tree_rebuild = false;
            self.needs_style_refresh = false;
        } else if self.needs_style_refresh && self.layout_engine.tree_valid() {
            let _ = self.layout_engine.patch_display_styles(flat);
            self.needs_style_refresh = false;
        }

        // compute() replaces layout_cache. Move the previous rects aside for
        // FLIP transitions instead of cloning the whole vec every pass.
        let old_layout_cache = std::mem::take(&mut self.layout_cache);
        let results = self
            .layout_engine
            .compute(&self.root, &flat, w, layout_h)
            .unwrap_or_else(|_| layout::LayoutResults::empty());
        if self.dom_mode
            && crate::incremental_layout::virtual_words_fell_back(&self.layout_engine, flat)
        {
            // TEXT_OBJECTS: lower word boxes and lay out again.
            drop(results);
            drop(retained_flat);
            drop(walked_flat);
            self.layout_cache = old_layout_cache;
            previous_artifact.nodes = old_paint_nodes;
            self.paint_artifact = previous_artifact;
            self.needs_text_refresh = refresh_text;
            self.viewport = previous_viewport;
            self.root = crate::dom::to_component_tree();
            self.flat_actions.clear();
            self.host_indices.clear();
            self.needs_tree_rebuild = true;
            self.needs_layout = true;
            return self.ensure_layout_pass(measurement_pass);
        }

        self.layout_cache = results.layout_cache;
        let results_text_fragments = results.text_fragments;
        self.scrollable_nodes = results.scrollable_nodes;
        for (idx, _, extent) in &self.scrollable_nodes {
            if let Some((x, y)) = self.scroll_offsets.get_mut(idx) {
                let before = (*x, *y);
                *x = (*x).clamp(0.0, extent.max_x);
                *y = (*y).clamp(0.0, extent.max_y);
                if std::env::var_os("W3COS_AOT_TRACE").is_some()
                    && (before.0 != *x || before.1 != *y)
                {
                    eprintln!(
                        "[w3cos-aot] clamp scroll index={idx} from={before:?} to=({x}, {y}) extent=({}, {})",
                        extent.max_x, extent.max_y
                    );
                }
            }
        }
        self.overscroll_states.retain(|idx, _| {
            self.scrollable_nodes
                .iter()
                .any(|(scroll_idx, _, _)| scroll_idx == idx)
        });
        if self.overscroll_states.is_empty() {
            self.last_overscroll_tick = None;
        }
        self.clip_only_nodes = results.clip_only_nodes;
        self.scroll_ancestor = results.scroll_ancestor;
        publish_scroll_tree_clips(
            &self.scroll_ancestor,
            &self.scrollable_nodes,
            &self.clip_only_nodes,
            flat,
        );
        if self.flat_parents.len() != flat.len() {
            self.flat_parents = flat.iter().map(|n| n.parent).collect();
        }
        self.virtual_scroll_indices.clear();
        let mut virtual_ordinal = 0;
        for (idx, node) in flat.iter().enumerate() {
            if matches!(node.kind, ComponentKind::VirtualList { .. }) {
                self.virtual_scroll_indices.insert(idx, virtual_ordinal);
                virtual_ordinal += 1;
            }
        }
        // State changes can insert/remove siblings before a virtual
        // list (for example a sticky card switching between expanded and
        // compact branches). Flat node indices then move, while the retained
        // virtual-list host still owns the authoritative scroll offset. Do
        // not let the new scroll node inherit 0 (or an unrelated stale index
        // entry), otherwise its leading spacer is painted without the
        // matching scroll translation and appears as a large blank block.
        sync_virtual_scroll_offsets(
            &self.virtual_scroll_indices,
            &self.virtual_lists,
            &mut self.scroll_offsets,
        );
        offset_layout_y(
            layout_offset_y,
            &mut self.layout_cache,
            &mut self.scrollable_nodes,
            &mut self.clip_only_nodes,
        );
        apply_initial_scroll_targets(
            &flat,
            &self.layout_cache,
            &self.scrollable_nodes,
            &self.scroll_ancestor,
            &mut self.scroll_offsets,
            &mut self.initialized_scroll_targets,
            &mut self.user_scrolled_nodes,
        );
        self.sticky_marker_index =
            build_sticky_marker_index(&flat, &self.layout_cache, &self.scroll_ancestor);
        Self::collect_layout_transition_animations(
            &mut self.animations,
            &flat,
            &self.layout_cache,
            &old_layout_cache,
            previous_viewport,
            viewport,
        );

        // TEXT_OBJECTS: a virtual word leaf hit-tests as its word boxes.
        let mut virtual_hits: HashMap<usize, Vec<LayoutRect>> = HashMap::new();
        if crate::layout_ng::text_objects() {
            for fragment in results_text_fragments
                .iter()
                .filter(|fragment| fragment.virtual_words)
            {
                let mut rect = fragment.rect;
                if layout_offset_y > 0.0 {
                    rect.y += layout_offset_y;
                }
                virtual_hits.entry(fragment.index).or_default().push(rect);
            }
        }
        if reuse_flatten && virtual_hits.is_empty() {
            let rects: HashMap<usize, LayoutRect> = self
                .layout_cache
                .iter()
                .map(|(rect, idx)| (*idx, *rect))
                .collect();
            for hit in &mut self.hit_nodes {
                if let Some(rect) = rects.get(&hit.index) {
                    hit.rect = *rect;
                }
            }
            self.spatial_grid = SpatialGrid::build(&self.hit_nodes, w, layout_h + layout_offset_y);
        } else {
            self.hit_nodes.clear();
            self.focusable_indices.clear();
            for &(rect, idx) in &self.layout_cache {
                if let Some(node) = flat.get(idx) {
                    if !layout::is_node_visible(&flat, idx) {
                        continue;
                    }
                    // `visibility: hidden` / `pointer-events: none` boxes keep
                    // layout but are never pointer targets (invisible overlays
                    // such as Code OSS `.drop-block-overlay` would otherwise
                    // swallow every click). Keyboard focus is unaffected for
                    // `pointer-events: none`.
                    let pointer_hittable = style_is_pointer_hittable(node.style);
                    let disabled = dom_host_disabled(&node.on_click);
                    let is_interactive = (matches!(node.kind, ComponentKind::Button { .. })
                        || matches!(node.kind, ComponentKind::TextInput { .. })
                        || node.on_click.has_pointer_interaction())
                        && !disabled;
                    let is_host_target =
                        is_interactive || matches!(node.on_click, EventAction::NativeHost { .. });
                    let is_focusable = (matches!(node.kind, ComponentKind::Button { .. })
                        || matches!(node.kind, ComponentKind::TextInput { .. }))
                        && !disabled;
                    if is_focusable {
                        self.focusable_indices.push(idx);
                    }
                    if !pointer_hittable {
                        continue;
                    }
                    if let Some(pieces) = virtual_hits.get(&idx) {
                        for piece in pieces {
                            self.hit_nodes.push(HitNode {
                                rect: *piece,
                                index: idx,
                                is_interactive,
                                is_host_target,
                                is_focusable,
                                is_native_host: matches!(
                                    node.on_click,
                                    EventAction::NativeHost { .. }
                                ),
                            });
                        }
                        continue;
                    }
                    self.hit_nodes.push(HitNode {
                        rect,
                        index: idx,
                        is_interactive,
                        is_host_target,
                        is_focusable,
                        is_native_host: matches!(node.on_click, EventAction::NativeHost { .. }),
                    });
                }
            }

            self.spatial_grid = SpatialGrid::build(&self.hit_nodes, w, layout_h + layout_offset_y);
        }
        if crate::uitest::hook_enabled() {
            self.publish_uitest_targets(flat, input_window_offset);
        }

        if measurement_pass < 2
            && self.dom_mode
            && crate::incremental_layout::sync_column_scroll_marker_counts(
                &flat,
                &self.layout_cache,
                (w, layout_h),
            )
        {
            drop(retained_flat);
            drop(walked_flat);
            previous_artifact.nodes = old_paint_nodes;
            self.paint_artifact = previous_artifact;
            self.root = crate::dom::to_component_tree();
            self.flat_actions.clear();
            self.host_indices.clear();
            self.needs_layout = true;
            self.needs_tree_rebuild = true;
            self.ensure_layout_pass(measurement_pass + 1);
            return;
        }

        let (virtual_heights_changed, virtual_anchor_corrections) = measure_virtual_list_rows(
            &flat,
            &self.layout_cache,
            &self.virtual_scroll_indices,
            &mut self.virtual_lists,
            &mut self.scroll_offsets,
        );
        let canvas_body_index = self.flat_actions.iter().position(|action| {
            matches!(
                action,
                EventAction::NativeHost { id, .. }
                    if *id == u64::from(crate::dom::body_id())
            )
        });
        if virtual_heights_changed && measurement_pass < 2 {
            // Dynamic rows are first laid out with the virtualizer's estimate.
            // Re-materialize spacers and recompute layout before presenting
            // this frame so a newly encountered tall/short row never exposes
            // the intermediate estimated geometry for one refresh interval.
            drop(retained_flat);
            drop(walked_flat);
            previous_artifact.nodes = old_paint_nodes;
            self.paint_artifact = previous_artifact;
            for (scroll_index, correction) in virtual_anchor_corrections {
                self.queue_scroll_damage(scroll_index, correction);
            }
            self.needs_layout = true;
            self.needs_tree_rebuild = true;
            self.ensure_layout_pass(measurement_pass + 1);
            return;
        }
        drop(retained_flat);
        let (paint_nodes, _style_clones) = if reuse_flatten {
            (old_paint_nodes, 0usize)
        } else {
            reuse_or_clone_paint_nodes(
                old_paint_nodes,
                walked_flat
                    .as_ref()
                    .expect("walked flatten")
                    .iter()
                    .map(|node| {
                        (
                            node.kind,
                            node.style,
                            node.parent,
                            node.sticky_counter_signal,
                            node.text_source_run(),
                        )
                    }),
            )
        };
        let had_column_fragments = previous_artifact
            .column_fragments
            .iter()
            .any(|fragments| !fragments.is_empty());
        // Last frame's text pieces, kept for nodes whose pieces did not change.
        let prev_texts = std::mem::take(&mut previous_artifact.text_fragments);
        previous_artifact.nodes = paint_nodes.clone();
        self.paint_artifact = self.build_window_paint_artifact(
            paint_nodes,
            canvas_body_index,
            w,
            layout_h,
            Some(&previous_artifact),
        );
        self.paint_artifact
            .set_text_fragments(&results_text_fragments, Some(&prev_texts));
        drop(prev_texts);
        drop(previous_artifact);
        if had_column_fragments
            || self
                .paint_artifact
                .column_fragments
                .iter()
                .any(|fragments| !fragments.is_empty())
        {
            self.hit_nodes = physical_column_hit_nodes(
                std::mem::take(&mut self.hit_nodes),
                &self.paint_artifact,
            );
            self.spatial_grid = SpatialGrid::build(&self.hit_nodes, w, layout_h + layout_offset_y);
        }
        for (scroll_index, correction) in virtual_anchor_corrections {
            self.queue_scroll_damage(scroll_index, correction);
        }
        self.needs_layout = virtual_heights_changed;
        if virtual_heights_changed {
            self.needs_tree_rebuild = true;
            self.request_repaint();
        }
        self.layout_generation += 1;
        // The flatten borrow of `self.root` ends with the last use of `flat`.
        // Apply a one-shot label focus only on this final pass so a virtual-list
        // remeasure does not consume the request against a stale tree.
        self.apply_requested_focus();
        self.ensure_focused_input_visible();
    }

    /// FLIP layout transitions: hit testing moves to the final geometry immediately,
    /// while painting interpolates from the previous position. Text metrics stay at
    /// their final size, so viewport and IME reflow does not stretch glyphs.
    fn collect_layout_transition_animations(
        animations: &mut Vec<ActiveAnimation>,
        flat: &[layout::FlatNodeInfo<'_>],
        layout_cache: &[(LayoutRect, usize)],
        old_layout_cache: &[(LayoutRect, usize)],
        old_viewport: ViewportLayout,
        new_viewport: ViewportLayout,
    ) {
        if old_layout_cache.is_empty() {
            return;
        }
        let old_rects: HashMap<usize, LayoutRect> = old_layout_cache
            .iter()
            .map(|(rect, idx)| (*idx, *rect))
            .collect();
        let new_indices: HashSet<usize> = layout_cache.iter().map(|(_, idx)| *idx).collect();
        let now = Instant::now();
        let before_count = animations.len();
        let viewport_changed = (old_viewport.layout_w - new_viewport.layout_w).abs() >= 0.5
            || (old_viewport.layout_h - new_viewport.layout_h).abs() >= 0.5
            || (old_viewport.offset_y - new_viewport.offset_y).abs() >= 0.5;
        for &(new_rect, idx) in layout_cache {
            let Some(node) = flat.get(idx) else {
                continue;
            };
            let is_root_bottom_anchor = node.parent == Some(0)
                && new_rect.y + new_rect.height
                    >= new_viewport.layout_h + new_viewport.offset_y - 96.0;
            let (transition_property, duration_ms, delay_ms, easing) =
                if let Some(transition) = &node.style.transition() {
                    (
                        transition.property.clone(),
                        transition.duration_ms,
                        transition.delay_ms,
                        transition.easing,
                    )
                } else if viewport_changed && is_root_bottom_anchor {
                    // Visual Viewport resize is a UA interaction. Keep the
                    // bottom composer visually attached to the UIKit keyboard
                    // even when application CSS does not opt into transition.
                    (TransitionProperty::Transform, 280, 0, Easing::EaseOut)
                } else {
                    continue;
                };
            let belongs_to_sticky_subtree = std::iter::successors(Some(idx), |current| {
                flat.get(*current)
                    .and_then(|current_node| current_node.parent)
            })
            .any(|current| {
                flat.get(current).is_some_and(|current_node| {
                    matches!(current_node.style.position, Position::Sticky)
                })
            });
            // Compiled conditional branches remain sibling nodes and switch
            // `display`, so the entering branch has a different flat index.
            // Pair it with the nearest transitioned sibling that left layout;
            // this preserves the visual box across a Show/conditional swap.
            let old_entry = old_rects
                .get(&idx)
                .copied()
                .map(|rect| (rect, idx))
                .or_else(|| {
                    old_layout_cache
                        .iter()
                        .filter(|(_, old_idx)| !new_indices.contains(old_idx))
                        .filter(|(_, old_idx)| {
                            flat.get(*old_idx).is_some_and(|old_node| {
                                old_node.parent == node.parent
                                    && old_node.style.transition().is_some()
                            })
                        })
                        .min_by_key(|(_, old_idx)| old_idx.abs_diff(idx))
                        .map(|(rect, old_idx)| (*rect, *old_idx))
                });
            let Some((old_rect, old_idx)) = old_entry else {
                continue;
            };
            if old_rect.width <= 0.0
                || old_rect.height <= 0.0
                || new_rect.width <= 0.0
                || new_rect.height <= 0.0
            {
                continue;
            }
            let animates_height = matches!(transition_property, TransitionProperty::All)
                || matches!(
                    &transition_property,
                    TransitionProperty::Custom(property) if property.eq_ignore_ascii_case("height")
                );
            // `display:none` sibling replacement is discrete in Blink. Pairing
            // two Show branches inside a sticky container makes the entering
            // child paint with the leaving branch's 55vh height while its
            // parent already owns the compact final layout, exposing a large
            // blank panel. Same-node height transitions remain supported.
            let can_animate_height = old_idx == idx || !belongs_to_sticky_subtree;
            if can_animate_height
                && animates_height
                && (old_rect.height - new_rect.height).abs() >= 0.5
            {
                let target_id = if old_idx == idx {
                    node.stable_id
                } else {
                    let parent_id = node
                        .parent
                        .and_then(|parent| flat.get(parent))
                        .map(|parent| parent.stable_id)
                        .unwrap_or(0);
                    let old_id = flat
                        .get(old_idx)
                        .map(|old_node| old_node.stable_id)
                        .unwrap_or(old_idx as u64);
                    transition_pair_id(parent_id, old_id, node.stable_id)
                };
                let from = animations
                    .iter()
                    .rev()
                    .find(|animation| {
                        animation.target_id() == target_id
                            && animation.property() == AnimatedProperty::LayoutHeight
                    })
                    .and_then(|animation| animation.sampled_height(now))
                    .unwrap_or(old_rect.height);
                animations.retain(|animation| {
                    animation.target_id() != target_id
                        || animation.property() != AnimatedProperty::LayoutHeight
                });
                animations.push(ActiveAnimation::LayoutHeight {
                    target_id,
                    node_index: idx,
                    from,
                    to: new_rect.height,
                    start: now,
                    duration_ms: duration_ms as f64,
                    delay_ms: delay_ms as f64,
                    easing,
                });
            }
            if !matches!(
                transition_property,
                TransitionProperty::All | TransitionProperty::Transform
            ) {
                continue;
            }
            if viewport_changed && belongs_to_sticky_subtree {
                // Sticky geometry is resolved against the scrollport during
                // painting. Applying a flow-space FLIP translation on top of
                // that resolved position makes sticky content drift while the
                // software keyboard resizes the viewport.
                animations.retain(|animation| {
                    animation.target_id() != node.stable_id
                        || animation.property() != AnimatedProperty::Transform
                });
                continue;
            }
            let delta_x = old_rect.x - new_rect.x;
            let mut delta_y = old_rect.y - new_rect.y;
            let viewport_height_delta = old_viewport.layout_h - new_viewport.layout_h;
            let is_bottom_anchored = new_rect.y + new_rect.height
                >= new_viewport.layout_h + new_viewport.offset_y - 96.0;
            if delta_y.abs() < 0.5 && viewport_height_delta.abs() >= 0.5 && is_bottom_anchored {
                delta_y = viewport_height_delta;
            }
            if delta_x.abs() < 0.5 && delta_y.abs() < 0.5 {
                continue;
            }
            let mut from = node.style.transform();
            from.translate_x += delta_x;
            from.translate_y += delta_y;
            let target_id = node.stable_id;
            let from = animations
                .iter()
                .rev()
                .find(|animation| {
                    animation.target_id() == target_id
                        && animation.property() == AnimatedProperty::Transform
                })
                .and_then(|animation| animation.sampled_transform(now))
                .unwrap_or(from);
            animations.retain(|animation| {
                animation.target_id() != target_id
                    || animation.property() != AnimatedProperty::Transform
            });
            animations.push(ActiveAnimation::Transform {
                target_id,
                node_index: idx,
                from,
                to: node.style.transform(),
                start: now,
                duration_ms: duration_ms as f64,
                delay_ms: delay_ms as f64,
                easing,
            });
        }
        if std::env::var_os("W3COS_INPUT_TRACE").is_some()
            && (old_viewport.layout_h - new_viewport.layout_h).abs() >= 0.5
        {
            eprintln!(
                "[W3C OS][IME] layout transition viewport {:.1}->{:.1} animations={}",
                old_viewport.layout_h,
                new_viewport.layout_h,
                animations.len().saturating_sub(before_count)
            );
        }
    }

    /// Scroll focused `TextInput` into view (HTML `scrollIntoView` semantics).
    fn ensure_focused_input_visible(&mut self) {
        let focus_idx = match self.focused_index {
            Some(i) => i,
            None => return,
        };
        if !matches!(
            self.get_kind_at(focus_idx),
            Some(ComponentKind::TextInput { .. })
        ) {
            return;
        }
        let focus_rect = match self
            .layout_cache
            .iter()
            .find(|(_, idx)| *idx == focus_idx)
            .map(|(r, _)| *r)
        {
            Some(r) => r,
            None => return,
        };
        let scroll_idx = self.scroll_ancestor.get(focus_idx).copied().flatten();
        let scroll_idx = match scroll_idx {
            Some(i) => i,
            None => return,
        };
        let (scroll_rect, extent) = match self
            .scrollable_nodes
            .iter()
            .find(|(i, _, _)| *i == scroll_idx)
            .map(|(_, r, e)| (*r, *e))
        {
            Some(v) => v,
            None => return,
        };

        let (ox, oy) = self
            .scroll_offsets
            .get(&scroll_idx)
            .copied()
            .unwrap_or((0.0, 0.0));
        let mut new_oy = oy;
        let margin = 12.0;
        let focus_bottom = focus_rect.y + focus_rect.height;
        let visible_bottom = scroll_rect.y + scroll_rect.height;
        if focus_bottom > visible_bottom - margin {
            new_oy = (new_oy + (focus_bottom - visible_bottom + margin)).min(extent.max_y);
        }
        if focus_rect.y < scroll_rect.y + margin {
            new_oy = (new_oy + (focus_rect.y - scroll_rect.y - margin)).max(0.0);
        }
        if (new_oy - oy).abs() > 0.001 {
            self.scroll_offsets.insert(scroll_idx, (ox, new_oy));
            self.queue_scroll_damage(scroll_idx, new_oy - oy);
        }
    }

    fn poll_viewport_inset(&mut self) -> bool {
        let window = match self.get_window() {
            Some(w) => w,
            None => return false,
        };
        let scale = self.scale_factor as f32;
        let inset_top = if w3cos_std::safe_area::is_enabled() {
            0.0
        } else {
            self.content_inset_top
        };
        let viewport = ViewportLayout::from_window(
            &window,
            scale,
            inset_top,
            ViewportLayout::ime_open_for_app(self),
        );
        if viewport != self.viewport {
            // Commit the new viewport inside `ensure_layout`. Keeping the
            // previous value here is required for FLIP transitions to retain
            // both ends of an IME-driven viewport resize.
            self.needs_layout = true;
            self.request_repaint();
            true
        } else {
            false
        }
    }

    #[cfg(target_os = "ios")]
    fn poll_native_text_input(&mut self) -> bool {
        let Some(focus_idx) = self.focused_index else {
            return false;
        };
        if !matches!(
            self.get_kind_at(focus_idx),
            Some(ComponentKind::TextInput { .. })
        ) {
            return false;
        }
        let state = {
            let Some(window) = self.get_window() else {
                return false;
            };
            crate::ios_input::text_input_state(window)
        };
        let Some(state) = state else {
            return false;
        };
        let fallback_value = match self.get_kind_at(focus_idx) {
            Some(ComponentKind::TextInput { value, .. }) => value.clone(),
            _ => String::new(),
        };
        let previous = self
            .text_input_values
            .entry(focus_idx)
            .or_insert(fallback_value)
            .clone();
        let was_composing = self
            .text_composition
            .as_ref()
            .is_some_and(|composition| composition.index == focus_idx);
        let (data, default_input_type) = text_input_delta(&previous, &state.text);
        let mut event_data = data.clone();
        if state.is_composing && !was_composing {
            self.text_composition = Some(TextCompositionState {
                index: focus_idx,
                base_value: previous.clone(),
                data: data.clone(),
            });
            self.dispatch_native_composition(focus_idx, "start", "");
        }
        if state.is_composing {
            if let Some(composition) = self.text_composition.as_mut() {
                event_data = text_input_delta(&composition.base_value, &state.text).0;
                composition.data = event_data.clone();
            }
            self.dispatch_native_composition(focus_idx, "update", &event_data);
        } else if was_composing {
            let previous_composition_data = self
                .text_composition
                .take()
                .map(|composition| composition.data)
                .unwrap_or_default();
            if event_data.is_empty() {
                event_data = previous_composition_data;
            }
            self.dispatch_native_composition(focus_idx, "end", &event_data);
        }
        let changed = previous != state.text;
        let applied = !changed
            || self.apply_native_text_input(
                focus_idx,
                state.text,
                &event_data,
                if state.is_composing {
                    "insertCompositionText"
                } else if was_composing {
                    "insertFromComposition"
                } else {
                    default_input_type
                },
                state.is_composing,
            );
        if !applied {
            if let Some(window) = self.get_window() {
                crate::ios_input::set_text_input_value(window, &previous);
            }
        }
        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
            eprintln!(
                "[W3C OS][IME] native text changed composing={}",
                state.is_composing
            );
        }
        // Marked text participates in painting immediately so Pinyin is
        // visible while UIKit still owns candidate selection. DOM input/
        // composition events remain separated at the adapter boundary.
        self.request_repaint();
        changed || was_composing != state.is_composing
    }

    // -----------------------------------------------------------------------
    // GPU paint — zero-copy via style overrides (no root.clone())
    // -----------------------------------------------------------------------
    #[cfg(feature = "gpu")]
    fn paint_gpu(&mut self) {
        self.sync_gpu_surface_to_window();
        let layout_started = Instant::now();
        self.ensure_layout();
        self.refresh_window_cull_band();
        self.publish_webgl_canvases();
        crate::perf::record_layout(layout_started.elapsed());
        let paint_started = Instant::now();

        let (dev_id, width, height) = match &self.gpu_state {
            GpuState::Active { surface, .. } => {
                (surface.dev_id, surface.config.width, surface.config.height)
            }
            _ => return,
        };
        if width == 0 || height == 0 {
            return;
        }
        let paint_anims = self.animations.iter().any(|animation| {
            !matches!(
                animation.property(),
                AnimatedProperty::Opacity | AnimatedProperty::Transform
            )
        });
        let compositor_anims = self.animations.iter().any(|animation| {
            matches!(
                animation.property(),
                AnimatedProperty::Opacity | AnimatedProperty::Transform
            )
        });
        let mut repaint_mode = take_repaint_for_present(&mut self.repaint_mode, paint_anims);
        if matches!(repaint_mode, RepaintMode::Clean) && compositor_anims {
            repaint_mode = RepaintMode::CompositorOnly;
        }
        let Some((tile_requests, tile_clients)) =
            prepare_for_repaint(&repaint_mode, || self.prepare_compositor_tiles())
        else {
            crate::perf::record_paint(paint_started.elapsed());
            return;
        };

        let now = Instant::now();

        let flat = self.paint_artifact.nodes.as_slice();
        // CSS canvas background propagation: the platform surface continues
        // behind translucent system UI such as the rounded iOS keyboard. Use
        // the root (or its document-element child) instead of exposing the
        // renderer's historical dark debug clear color.
        let canvas_background = self.paint_artifact.canvas_background;

        // A CSS transform establishes a transformed subtree, so animated
        // translation must affect descendants as well as the panel box.
        let mut style_overrides = animated_style_overrides(flat, &self.animations, now);

        if let Some(hover_idx) = self.hovered_index {
            if hover_idx < flat.len() {
                let entry = style_overrides
                    .entry(hover_idx)
                    .or_insert_with(|| flat[hover_idx].style.as_style().clone());
                if self.pressed_index == Some(hover_idx) {
                    entry.opacity = 0.6;
                } else if entry.background.a > 0 {
                    entry.background.r = entry.background.r.saturating_add(25);
                    entry.background.g = entry.background.g.saturating_add(25);
                    entry.background.b = entry.background.b.saturating_add(25);
                }
            }
        }

        let animated_layout = animated_layout_cache(&self.layout_cache, &self.animations, now);
        let layout_cache = animated_layout
            .as_deref()
            .unwrap_or(self.layout_cache.as_slice());
        let animated_clips = animated_clip_nodes(&self.clip_only_nodes, &self.animations, now);
        let clip_only_nodes = animated_clips
            .as_deref()
            .unwrap_or(self.clip_only_nodes.as_slice());

        let scroll_info = build_scroll_info_fast(
            &self.scroll_ancestor,
            &self.scrollable_nodes,
            clip_only_nodes,
            &self.scroll_offsets,
            &self.overscroll_states,
            layout_cache,
            flat,
            Some((
                &self.paint_artifact.sticky_owner,
                &self.paint_artifact.rect_by_index,
            )),
            self.viewport.layout_w,
            self.viewport.layout_h,
        );
        let compositor_overrides = CompositorOverrides::from_style_map(&style_overrides);
        if self.hovered_index.is_some() || self.pressed_index.is_some() {
            self.retained_layers.invalidate_recordings();
        }
        let layer_action = self.retained_layers.sync(
            &self.paint_artifact,
            &self.scroll_offsets,
            &compositor_overrides,
        );
        let can_replay = matches!(layer_action, LayerPaintAction::Replay)
            && self.retained_layers.recordings_valid()
            && self.retained_layer_scenes.len() == self.retained_layers.layers.len();

        let scale = self.scale_factor as f32;
        if !can_replay {
            let display_chunks = self.collect_scroll_interest_display_chunks(&tile_clients);
            if !display_chunks.is_empty() {
                self.glyph_cache.prepaint_display_chunks(
                    &display_chunks,
                    self.font_data.as_ref().expect("GPU font data"),
                    &self.font,
                    Duration::from_micros(1_500),
                );
            }
        }

        let device_handle = &self.render_cx.as_ref().expect("GPU context").devices[dev_id];
        if self.gpu_filter_pipelines.is_none() {
            self.gpu_filter_pipelines = Some(crate::gpu_filter::GpuFilterPipelines::new(
                &device_handle.device,
            ));
        }

        self.scene.reset();
        if can_replay {
            self.retained_layers.note_replay();
            crate::perf::record_paint_path("retained-layer-replay");
            render_gpu::composite_retained_layers(
                &mut self.scene,
                &self.retained_layer_scenes,
                &self.retained_layers.layers,
                &self.paint_artifact,
                &scroll_info,
                &compositor_overrides,
                scale,
            );
        } else {
            let layer_nodes: Vec<
                Vec<(usize, LayoutRect, &ComponentKind, &w3cos_std::style::Style)>,
            > = self
                .retained_layers
                .layers
                .iter()
                .map(|layer| {
                    layer
                        .client_indices
                        .iter()
                        .filter_map(|&idx| {
                            let node = self.paint_artifact.nodes.get(idx)?;
                            let rect = self
                                .paint_artifact
                                .rect_by_index
                                .get(idx)
                                .copied()
                                .flatten()?;
                            let style = style_overrides.get(&idx).unwrap_or(node.style.as_style());
                            Some((idx, rect, &node.kind, style))
                        })
                        .collect()
                })
                .collect();
            let mut recordings = Vec::with_capacity(layer_nodes.len());
            {
                let pipelines = self.gpu_filter_pipelines.as_mut().unwrap();
                let layer_pool = &mut self.gpu_layer_textures;
                let output_pool = &mut self.gpu_output_texture_pool;
                let renderer = self
                    .renderers
                    .get_mut(dev_id)
                    .and_then(|r| r.as_mut())
                    .expect("gpu renderer");
                let mut filter_ctx = crate::gpu_filter::GpuFilterCtx {
                    device: &device_handle.device,
                    queue: &device_handle.queue,
                    renderer,
                    antialiasing_method: gpu_aa_config(),
                    pipelines,
                    layer_pool,
                    output_pool,
                    scale_factor: scale,
                };
                for nodes in &layer_nodes {
                    recordings.push(render_gpu::record_layer_scene(
                        nodes,
                        self.font_data.as_ref().expect("GPU font data"),
                        &self.font,
                        &self.text_input_values,
                        self.focused_index,
                        &mut self.glyph_cache,
                        Some(&mut filter_ctx),
                    ));
                }
            }
            self.retained_layer_scenes = recordings;
            self.retained_layers.note_rebuild();
            crate::perf::record_paint_path("full-scene-rebuild");
            render_gpu::composite_retained_layers(
                &mut self.scene,
                &self.retained_layer_scenes,
                &self.retained_layers.layers,
                &self.paint_artifact,
                &scroll_info,
                &compositor_overrides,
                scale,
            );
        }

        // Draw hover outline (logical pixels — render function handles DPI)
        if let Some(hover_idx) = self.hovered_index {
            if let Some(hit) = self
                .hit_nodes
                .iter()
                .find(|h| h.index == hover_idx && hover_outline_for(h))
            {
                render_gpu::draw_hover_outline(&mut self.scene, hit.rect, scale);
            }
        }

        // Draw focus ring for focused buttons
        if let Some(focus_idx) = self.focused_index {
            if self.hovered_index != Some(focus_idx) {
                if let Some(node) = flat.get(focus_idx) {
                    if matches!(&node.kind, ComponentKind::Button { .. }) {
                        if let Some(hit) = self
                            .hit_nodes
                            .iter()
                            .find(|h| h.index == focus_idx && h.is_focusable)
                        {
                            render_gpu::draw_focus_ring(&mut self.scene, hit.rect, scale);
                        }
                    }
                }
            }
        }

        drop(style_overrides);

        // Cleanup animations
        self.animations.retain(|a| !a.is_complete(now));
        self.last_frame_time = Some(now);
        self.paint_generation += 1;

        if !self.animations.is_empty() {
            self.request_repaint();
        }

        // GPU submit
        let mut replay_deferred_pointer = false;
        let GpuState::Active { surface, .. } = &self.gpu_state else {
            return;
        };

        let device_handle = &self.render_cx.as_ref().expect("GPU context").devices[dev_id];
        let mut presented = false;
        if let Some(renderer) = self.renderers.get_mut(dev_id).and_then(|r| r.as_mut()) {
            let render_result = renderer.render_to_texture(
                &device_handle.device,
                &device_handle.queue,
                &self.scene,
                &surface.target_view,
                &vello::RenderParams {
                    base_color: vello::peniko::Color::new([
                        canvas_background.r as f32 / 255.0,
                        canvas_background.g as f32 / 255.0,
                        canvas_background.b as f32 / 255.0,
                        canvas_background.a as f32 / 255.0,
                    ]),
                    width,
                    height,
                    antialiasing_method: gpu_aa_config(),
                },
            );
            if let Err(e) = render_result {
                self.gpu_output_texture_pool.end_frame(renderer);
                eprintln!("[W3C OS] GPU render error: {e}");
                return;
            }

            self.gpu_output_texture_pool.end_frame(renderer);

            let surface_texture = match surface.surface.get_current_texture() {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("[W3C OS] Failed to get surface texture: {e}");
                    return;
                }
            };
            let mut encoder =
                device_handle
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                        label: Some("Surface Blit"),
                    });
            surface.blitter.copy(
                &device_handle.device,
                &mut encoder,
                &surface.target_view,
                &surface_texture
                    .texture
                    .create_view(&wgpu::TextureViewDescriptor::default()),
            );
            let screenshot_requested = crate::frame_cache::take_screenshot_request();
            let plan = render_gpu::gpu_present_plan(screenshot_requested);
            render_gpu::present_swapchain(&device_handle.queue, encoder, surface_texture);
            presented = true;
            if !self.first_frame_presented {
                // Keep this as field writes: `surface` still borrows `gpu_state`.
                self.first_frame_presented = true;
                eprintln!("[W3C OS] first frame presented");
                replay_deferred_pointer = self.deferred_pre_paint_pointer;
                self.deferred_pre_paint_pointer = false;
            }
            if plan.copy_framebuffer_to_cpu {
                if let Some(rgba) = render_gpu::copy_texture_view_to_cpu(
                    &device_handle.device,
                    &device_handle.queue,
                    &surface.target_view,
                    width,
                    height,
                ) {
                    crate::frame_cache::store_from_slice(width, height, &rgba);
                }
            }
            let _ = device_handle.device.poll(wgpu::PollType::Poll);
        }
        if presented {
            self.complete_compositor_tiles(&tile_requests);
        }
        if replay_deferred_pointer {
            self.replay_deferred_pre_paint_pointer();
        }
        crate::perf::record_paint(paint_started.elapsed());
    }

    /// iOS can resize the native `UIWindow` after winit has created the Metal
    /// surface without delivering a later `Resized` event. Keep the drawable
    /// and layout viewport sourced from the same current window bounds before
    /// every frame so a launch-time size (for example 375 pt) cannot clip a
    /// wider runtime window (for example 402 pt).
    #[cfg(feature = "gpu")]
    fn sync_gpu_surface_to_window(&mut self) {
        let (window, configured_width, configured_height) = match &self.gpu_state {
            GpuState::Active { surface, window } => {
                (window.clone(), surface.config.width, surface.config.height)
            }
            _ => return,
        };
        let size = window_backing_size(&window);
        if size.width == 0 || size.height == 0 {
            return;
        }

        self.scale_factor = window.scale_factor();
        if size.width == configured_width && size.height == configured_height {
            return;
        }

        if let GpuState::Active { surface, .. } = &mut self.gpu_state {
            if let Some(render_cx) = self.render_cx.as_mut() {
                render_cx.resize_surface(surface, size.width, size.height);
            }
        }
        self.needs_layout = true;
    }

    // -----------------------------------------------------------------------
    // CPU paint — same zero-copy pattern
    // -----------------------------------------------------------------------

    /// Write the first CPU frame to `W3COS_FRAME_DUMP`. Returns true when the
    /// process should exit after present (`W3COS_FRAME_DUMP_EXIT`).
    #[cfg(feature = "cpu-render")]
    fn maybe_dump_cpu_frame(pixmap: &tiny_skia::Pixmap) -> bool {
        let Ok(path) = std::env::var("W3COS_FRAME_DUMP") else {
            return false;
        };
        if path.is_empty() {
            return false;
        }
        use std::sync::atomic::{AtomicBool, Ordering};
        if let Ok(delay) = std::env::var("W3COS_FRAME_DUMP_AFTER_MS")
            && let Ok(ms) = delay.parse::<u64>()
        {
            static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
            if START.get_or_init(Instant::now).elapsed() < Duration::from_millis(ms) {
                return false;
            }
        }
        static DUMPED: AtomicBool = AtomicBool::new(false);
        if DUMPED.swap(true, Ordering::Relaxed) {
            return false;
        }
        match Self::pixmap_opaque_png(pixmap).and_then(|bytes| {
            std::fs::write(&path, bytes).map_err(|error| format!("png write failed: {error}"))
        }) {
            Ok(()) => eprintln!("[W3C OS] frame dumped to {path}"),
            Err(error) => eprintln!("[W3C OS] frame dump failed: {error}"),
        }
        std::env::var_os("W3COS_FRAME_DUMP_EXIT").is_some()
    }

    /// Screenshot PNG for `W3COS_FRAME_DUMP` / `W3COS_SCREEN` captures.
    ///
    /// Opaque pixels pass through. A zero alpha byte keeps its RGB and is
    /// written as 255, so the file is not a fully transparent PNG.
    #[cfg(feature = "cpu-render")]
    fn pixmap_opaque_png(pixmap: &Pixmap) -> Result<Vec<u8>, String> {
        let mut rgba = Vec::with_capacity(pixmap.data().len());
        for pixel in pixmap.pixels() {
            let alpha = pixel.alpha();
            let (red, green, blue) = if alpha == 0 || alpha == 255 {
                (pixel.red(), pixel.green(), pixel.blue())
            } else {
                let straight = pixel.demultiply();
                (straight.red(), straight.green(), straight.blue())
            };
            rgba.extend_from_slice(&[red, green, blue, 255]);
        }
        crate::frame_cache::encode_rgba_png(pixmap.width(), pixmap.height(), &rgba)
    }

    #[cfg(any(
        feature = "cpu-render",
        all(feature = "skia", any(target_os = "ios", target_os = "android"))
    ))]
    #[cfg_attr(not(feature = "cpu-render"), allow(unused))]
    fn paint_cpu(&mut self) {
        let layout_started = Instant::now();
        self.ensure_layout();
        self.refresh_window_cull_band();
        self.publish_webgl_canvases();
        self.paint_artifact.viewport_scroll = crate::jsdom::window_scroll_offset();
        crate::perf::record_layout(layout_started.elapsed());
        let paint_started = Instant::now();

        let Some(cpu_ref) = self.cpu.as_ref() else {
            return;
        };
        let window = cpu_ref.window.clone();
        let size = window_backing_size(&window);
        let (w, h) = (size.width, size.height);
        let scale = self.scale_factor as f32;
        if w == 0 || h == 0 {
            return;
        }
        #[cfg(all(feature = "skia", target_os = "ios"))]
        let direct_skia_present = skia_backend_requested() && cpu_ref.skia_metal.is_some();
        #[cfg(all(feature = "skia", target_os = "android"))]
        let direct_skia_present = skia_backend_requested() && cpu_ref.skia_vulkan.is_some();
        #[cfg(not(all(feature = "skia", any(target_os = "ios", target_os = "android"))))]
        let direct_skia_present = false;
        let has_active_animations = !self.animations.is_empty();
        let animation_forced_full =
            has_active_animations && !matches!(self.repaint_mode, RepaintMode::Full);
        let repaint_mode = take_repaint_for_present(&mut self.repaint_mode, has_active_animations);
        let Some((tile_requests, tile_clients)) =
            prepare_for_repaint(&repaint_mode, || self.prepare_compositor_tiles())
        else {
            crate::perf::record_paint(paint_started.elapsed());
            return;
        };

        // Direct Metal/Vulkan frames never consume the CPU framebuffer. Keep a
        // one-pixel scratch value for the shared control flow instead of
        // retaining a full RGBA screen beside the swapchain.
        #[cfg(feature = "cpu-render")]
        let mut pixmap = match self.cpu.as_mut().unwrap().framebuffer.take() {
            Some(existing)
                if !direct_skia_present && existing.width() == w && existing.height() == h =>
            {
                existing
            }
            _ => match Pixmap::new(
                if direct_skia_present { 1 } else { w },
                if direct_skia_present { 1 } else { h },
            ) {
                Some(p) => p,
                None => return,
            },
        };

        let now = Instant::now();
        let flat = self.paint_artifact.nodes.as_slice();
        let canvas_background = self.paint_artifact.canvas_background;

        let mut style_overrides = animated_style_overrides(flat, &self.animations, now);
        if !direct_skia_present && let Some(hover_idx) = self.hovered_index {
            if hover_idx < flat.len() {
                let entry = style_overrides
                    .entry(hover_idx)
                    .or_insert_with(|| flat[hover_idx].style.as_style().clone());
                if self.pressed_index == Some(hover_idx) {
                    entry.opacity = 0.6;
                } else if entry.background.a > 0 {
                    entry.background.r = entry.background.r.saturating_add(25);
                    entry.background.g = entry.background.g.saturating_add(25);
                    entry.background.b = entry.background.b.saturating_add(25);
                }
            }
        }

        let animated_layout = animated_layout_cache(&self.layout_cache, &self.animations, now);
        let layout_cache = animated_layout
            .as_deref()
            .unwrap_or(self.layout_cache.as_slice());
        let animated_clips = animated_clip_nodes(&self.clip_only_nodes, &self.animations, now);
        let clip_only_nodes = animated_clips
            .as_deref()
            .unwrap_or(self.clip_only_nodes.as_slice());

        let scroll_info_raw = build_scroll_info_fast(
            &self.scroll_ancestor,
            &self.scrollable_nodes,
            clip_only_nodes,
            &self.scroll_offsets,
            &self.overscroll_states,
            layout_cache,
            flat,
            Some((
                &self.paint_artifact.sticky_owner,
                &self.paint_artifact.rect_by_index,
            )),
            self.viewport.layout_w,
            self.viewport.layout_h,
        );
        // Cull before cloning/scaling styles. The previous raster path skipped
        // offscreen nodes only after allocating a Style and render tuple for
        // every node, which made long lists O(total nodes) in expensive work.
        let viewport_scroll = self.paint_artifact.viewport_scroll;
        let visible_layout: Vec<(LayoutRect, usize)> = layout_cache
            .iter()
            .copied()
            .filter(|&(rect, idx)| {
                // Window scroll moves root content in viewport space. Overflow
                // scroll is already applied by `scroll_info_raw`; subtract the
                // document scroll here so a scrolled page still culls offscreen
                // boxes instead of painting the whole node list.
                let attached = self.paint_artifact.viewport_attached(idx);
                let visual = if attached {
                    rect
                } else {
                    LayoutRect {
                        x: rect.x - viewport_scroll.0,
                        y: rect.y - viewport_scroll.1,
                        ..rect
                    }
                };
                node_intersects_paint_cull(
                    idx,
                    visual,
                    &scroll_info_raw,
                    self.viewport.layout_w,
                    self.viewport.layout_h,
                    64.0,
                )
            })
            .collect();

        // Scale visible layout rects (logical) → physical Pixmap pixels.
        // Clone Style only when DPI scale is not 1 and the node actually
        // reads font_size / border_* from Style. Container boxes with no
        // radius or border keep a borrow of the paint-artifact style.
        let scale_pixels = (scale - 1.0).abs() >= f32::EPSILON;
        let mut scaled_styles: Vec<w3cos_std::style::Style> = Vec::new();
        let mut scaled_slot: Vec<Option<usize>> = Vec::with_capacity(visible_layout.len());
        if scale_pixels {
            scaled_styles.reserve(visible_layout.len());
        }
        for &(_, idx) in &visible_layout {
            let Some(node) = flat.get(idx) else {
                scaled_slot.push(None);
                continue;
            };
            let base = style_overrides.get(&idx).unwrap_or(node.style.as_style());
            if scale_pixels && cpu_paint_style_needs_scale(&node.kind, base) {
                let mut s = base.clone();
                s.font_size *= scale;
                let border_radius = s.border_radius() * scale;
                let border_width = s.border_width() * scale;
                s.set_border_radius(border_radius);
                s.set_border_width(border_width);
                scaled_slot.push(Some(scaled_styles.len()));
                scaled_styles.push(s);
            } else {
                scaled_slot.push(None);
            }
        }

        let mut render_nodes: Vec<(usize, LayoutRect, &ComponentKind, &w3cos_std::style::Style)> =
            visible_layout
                .iter()
                .enumerate()
                .filter_map(|(i, &(rect, idx))| {
                    let node = flat.get(idx)?;
                    let scaled_rect = LayoutRect {
                        x: rect.x * scale,
                        y: rect.y * scale,
                        width: rect.width * scale,
                        height: rect.height * scale,
                    };
                    let style = scaled_slot
                        .get(i)
                        .copied()
                        .flatten()
                        .and_then(|slot| scaled_styles.get(slot))
                        .unwrap_or_else(|| {
                            style_overrides.get(&idx).unwrap_or(node.style.as_style())
                        });
                    Some((idx, scaled_rect, &node.kind, style))
                })
                .collect();
        let paint_z = &self.paint_artifact.z_order;
        for (idx, node) in self.paint_artifact.nodes.iter().enumerate() {
            if node
                .style
                .custom_properties()
                .as_ref()
                .is_some_and(|p| p.contains_key("--w3cos-internal-media-controls-layer"))
                && let Some(rect) = self.paint_artifact.rect_by_index[idx]
            {
                render_nodes.push((
                    idx,
                    LayoutRect {
                        x: rect.x * scale,
                        y: rect.y * scale,
                        width: rect.width * scale,
                        height: rect.height * scale,
                    },
                    &node.kind,
                    node.style.as_style(),
                ));
            }
        }
        render_nodes.sort_by(|(left, _, _, _), (right, _, _, _)| {
            self.paint_artifact
                .paint_order_key(*left)
                .cmp(self.paint_artifact.paint_order_key(*right))
        });

        let table_replay = crate::table_paint::replay(&render_nodes, &self.paint_artifact);
        let render_nodes = table_replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect::<Vec<_>>();
        let bidi_replay = crate::bidi_paint::replay(&render_nodes, &self.paint_artifact);
        let render_nodes = bidi_replay
            .iter()
            .map(|node| {
                (
                    node.index,
                    node.rect,
                    node.kind.as_ref(),
                    node.style.as_ref(),
                )
            })
            .collect::<Vec<_>>();
        let scroll_info: Vec<Option<(f32, f32, LayoutRect)>> = scroll_info_raw
            .iter()
            .map(|si| {
                si.map(|(sx, sy, clip)| {
                    (
                        sx * scale,
                        sy * scale,
                        LayoutRect {
                            x: clip.x * scale,
                            y: clip.y * scale,
                            width: clip.width * scale,
                            height: clip.height * scale,
                        },
                    )
                })
            })
            .collect();

        let scaled_scrollable: Vec<(usize, LayoutRect, ScrollExtent)> = self
            .scrollable_nodes
            .iter()
            .map(|(i, r, e)| {
                (
                    *i,
                    LayoutRect {
                        x: r.x * scale,
                        y: r.y * scale,
                        width: r.width * scale,
                        height: r.height * scale,
                    },
                    *e,
                )
            })
            .collect();
        #[cfg(feature = "skia")]
        let compositor_overrides = CompositorOverrides::from_style_map(&style_overrides);
        #[cfg(all(feature = "skia", target_os = "ios"))]
        let painted_with_skia_metal = skia_backend_requested()
            && self
                .cpu
                .as_mut()
                .and_then(|cpu| cpu.skia_metal.as_mut())
                .is_some_and(|skia| {
                    skia.render_frame(
                        w,
                        h,
                        &render_nodes,
                        &self.font,
                        &scroll_info,
                        &self.text_input_values,
                        self.focused_index,
                        canvas_background,
                        Some(&self.paint_artifact),
                        Some(&compositor_overrides),
                        scale,
                    )
                });
        #[cfg(not(all(feature = "skia", target_os = "ios")))]
        let painted_with_skia_metal = false;

        #[cfg(all(feature = "skia", target_os = "android"))]
        let painted_with_skia_vulkan = skia_backend_requested()
            && self
                .cpu
                .as_mut()
                .and_then(|cpu| cpu.skia_vulkan.as_mut())
                .is_some_and(|skia| {
                    skia.render_frame(
                        w,
                        h,
                        &render_nodes,
                        &self.font,
                        &scroll_info,
                        &self.text_input_values,
                        self.focused_index,
                        canvas_background,
                        Some(&self.paint_artifact),
                        Some(&compositor_overrides),
                        scale,
                    )
                });
        #[cfg(not(all(feature = "skia", target_os = "android")))]
        let painted_with_skia_vulkan = false;

        #[cfg(all(feature = "skia", feature = "cpu-render"))]
        let painted_with_skia_raster = !painted_with_skia_metal
            && !painted_with_skia_vulkan
            && skia_backend_requested()
            && self
                .cpu
                .as_mut()
                .and_then(|cpu| cpu.skia.as_mut())
                .and_then(|skia| {
                    skia.render_frame(
                        w,
                        h,
                        &render_nodes,
                        &self.font,
                        &scroll_info,
                        &self.text_input_values,
                        self.focused_index,
                        canvas_background,
                        Some(&self.paint_artifact),
                        Some(&compositor_overrides),
                        scale,
                    )
                })
                .is_some_and(|rgba| {
                    pixmap.data_mut().copy_from_slice(rgba);
                    true
                });
        #[cfg(not(all(feature = "skia", feature = "cpu-render")))]
        let painted_with_skia_raster = false;
        let painted_with_skia =
            painted_with_skia_metal || painted_with_skia_vulkan || painted_with_skia_raster;

        // Default to a full softbuffer blit. Retained paint paths below narrow
        // this to scrollports / node rects when the pixmap only changed there.
        #[cfg(feature = "cpu-render")]
        let mut softbuffer_damage = SoftbufferDamage::Full;
        #[cfg(feature = "cpu-render")]
        if painted_with_skia {
            crate::perf::record_paint_path("skia-full");
        } else {
            match repaint_mode {
                RepaintMode::ScrollOnly(damages) => {
                    let scaled_damages: Vec<(usize, f32)> = damages
                        .iter()
                        .map(|damage| (damage.index, damage.delta_y * scale))
                        .collect();
                    let painted_rects: Vec<(usize, LayoutRect)> = render_nodes
                        .iter()
                        .map(|(idx, rect, _, _)| (*idx, *rect))
                        .collect();
                    if scroll_damage_crosses_stacking_context(
                        &damages,
                        &paint_z,
                        &scaled_scrollable,
                        &painted_rects,
                    ) {
                        // Raster-copying moves already-composited pixels. Inside
                        // an overlay stacking context this can copy the page below
                        // through translucent list gaps. CPU layers do not yet own
                        // independent backing stores, so repaint the composed
                        // overlay frame for correctness.
                        render_cpu::render_frame(
                            &mut pixmap,
                            &render_nodes,
                            &self.font,
                            &scroll_info,
                            &self.text_input_values,
                            self.focused_index,
                            &mut self.cpu.as_mut().unwrap().clip_masks,
                        );
                        crate::perf::record_paint_path("full-stacking");
                    } else {
                        let retained = render_cpu::render_scroll_damage(
                            &mut pixmap,
                            &render_nodes,
                            &self.font,
                            &scroll_info,
                            &self.text_input_values,
                            self.focused_index,
                            &scaled_damages,
                            &scaled_scrollable,
                            &self.scroll_ancestor,
                            &mut self.cpu.as_mut().unwrap().clip_masks,
                        );
                        if retained {
                            // Softbuffer was not strip-shifted — blit the whole
                            // scrollport(s), which is still << full-window when
                            // chrome surrounds the scroller.
                            softbuffer_damage = SoftbufferDamage::from_layout_rects(
                                damages.iter().filter_map(|damage| {
                                    scaled_scrollable
                                        .iter()
                                        .find(|(idx, _, _)| *idx == damage.index)
                                        .map(|(_, rect, _)| *rect)
                                }),
                                w,
                                h,
                            );
                            crate::perf::record_paint_path("retained-scroll");
                        } else {
                            crate::perf::record_paint_path("full-scroll-fallback");
                        }
                    }
                }
                RepaintMode::ScrollContentChanged(damages) => {
                    let scaled_damages: Vec<(usize, f32)> = damages
                        .iter()
                        .map(|damage| (damage.index, damage.delta_y * scale))
                        .collect();
                    let retained = render_cpu::render_scroll_content_change(
                        &mut pixmap,
                        &render_nodes,
                        &self.font,
                        &scroll_info,
                        &self.text_input_values,
                        self.focused_index,
                        &scaled_damages,
                        &scaled_scrollable,
                        &self.scroll_ancestor,
                        &mut self.cpu.as_mut().unwrap().clip_masks,
                    );
                    if retained {
                        softbuffer_damage = SoftbufferDamage::from_layout_rects(
                            damages.iter().filter_map(|damage| {
                                scaled_scrollable
                                    .iter()
                                    .find(|(idx, _, _)| *idx == damage.index)
                                    .map(|(_, rect, _)| *rect)
                            }),
                            w,
                            h,
                        );
                        crate::perf::record_paint_path("retained-content-change");
                    } else {
                        crate::perf::record_paint_path("full-content-fallback");
                    }
                }
                RepaintMode::ExternalAfterScroll {
                    scroll_indices,
                    damage_indices,
                } => {
                    let damaged = if scroll_indices.len() == 1 {
                        render_cpu::render_damage_nodes(
                            &mut pixmap,
                            &render_nodes,
                            &self.font,
                            &scroll_info,
                            &self.text_input_values,
                            self.focused_index,
                            &damage_indices,
                            &mut self.cpu.as_mut().unwrap().clip_masks,
                        )
                    } else {
                        None
                    };
                    if let Some(rects) = damaged {
                        softbuffer_damage = SoftbufferDamage::from_layout_rects(rects, w, h);
                        crate::perf::record_paint_path("external-after-scroll");
                    } else {
                        render_cpu::render_frame(
                            &mut pixmap,
                            &render_nodes,
                            &self.font,
                            &scroll_info,
                            &self.text_input_values,
                            self.focused_index,
                            &mut self.cpu.as_mut().unwrap().clip_masks,
                        );
                        crate::perf::record_paint_path("full-external-fallback");
                    }
                }
                RepaintMode::CompositorOnly => {
                    render_cpu::render_frame(
                        &mut pixmap,
                        &render_nodes,
                        &self.font,
                        &scroll_info,
                        &self.text_input_values,
                        self.focused_index,
                        &mut self.cpu.as_mut().unwrap().clip_masks,
                    );
                    crate::perf::record_paint_path("full-compositor-cpu");
                }
                RepaintMode::Full => {
                    render_cpu::render_frame(
                        &mut pixmap,
                        &render_nodes,
                        &self.font,
                        &scroll_info,
                        &self.text_input_values,
                        self.focused_index,
                        &mut self.cpu.as_mut().unwrap().clip_masks,
                    );
                    crate::perf::record_paint_path(if animation_forced_full {
                        "full-animation"
                    } else {
                        "full"
                    });
                }
                RepaintMode::Clean => unreachable!("clean frames return before raster preparation"),
            }
        }
        #[cfg(feature = "cpu-render")]
        if let Some(hover_idx) = self.hovered_index {
            if let Some(hit) = self
                .hit_nodes
                .iter()
                .find(|h| h.index == hover_idx && hover_outline_for(h))
            {
                draw_hover_outline_cpu(&mut pixmap, hit.rect);
                softbuffer_damage.union_layout_rect(hit.rect, w, h);
            }
        }
        #[cfg(feature = "cpu-render")]
        if !direct_skia_present && let Some(focus_idx) = self.focused_index {
            if self.hovered_index != Some(focus_idx) {
                if let Some(node) = flat.get(focus_idx) {
                    if matches!(node.kind, ComponentKind::Button { .. }) {
                        if let Some(hit) = self
                            .hit_nodes
                            .iter()
                            .find(|h| h.index == focus_idx && h.is_focusable)
                        {
                            draw_focus_ring_cpu(&mut pixmap, hit.rect);
                            softbuffer_damage.union_layout_rect(hit.rect, w, h);
                        }
                    }
                }
            }
        }

        drop(render_nodes);
        drop(style_overrides);

        self.animations.retain(|a| !a.is_complete(now));
        self.last_frame_time = Some(now);
        self.paint_generation += 1;

        let needs_anim_repaint = !self.animations.is_empty();

        #[cfg(all(
            feature = "cpu-render",
            any(feature = "devtools", feature = "ai-bridge")
        ))]
        {
            if !direct_skia_present && crate::frame_cache::take_screenshot_request() {
                crate::frame_cache::store_from_slice(w, h, pixmap.data());
            }
        }

        #[cfg(feature = "cpu-render")]
        let dump_exit = Self::maybe_dump_cpu_frame(&pixmap);
        #[cfg(feature = "cpu-render")]
        let mut replay_deferred_pointer = false;
        #[cfg(feature = "cpu-render")]
        if let Some(cpu) = self.cpu.as_mut() {
            if !painted_with_skia_metal && !painted_with_skia_vulkan {
                cpu.present(&pixmap, w, h, softbuffer_damage);
            }
            cpu.framebuffer = (!direct_skia_present).then_some(pixmap);
            if !self.first_frame_presented {
                self.first_frame_presented = true;
                eprintln!("[W3C OS] first frame presented");
                replay_deferred_pointer = self.deferred_pre_paint_pointer;
                self.deferred_pre_paint_pointer = false;
                self.dump_retained_memory();
            }
        }
        #[cfg(feature = "cpu-render")]
        if replay_deferred_pointer {
            self.replay_deferred_pre_paint_pointer();
        }
        #[cfg(feature = "cpu-render")]
        if dump_exit {
            if crate::perf::enabled() {
                eprintln!("W3COS_PERF_SUMMARY {}", crate::perf::summary_json());
            }
            std::thread::sleep(Duration::from_millis(200));
            std::process::exit(0);
        }
        #[cfg(not(feature = "cpu-render"))]
        {
            if painted_with_skia_metal || painted_with_skia_vulkan {
                if !self.first_frame_presented {
                    self.first_frame_presented = true;
                    eprintln!("[W3C OS] first frame presented");
                    self.replay_deferred_pre_paint_pointer();
                }
            } else {
                eprintln!(
                    "[W3C OS] Skia Metal/Vulkan presenter unavailable; this mobile artifact does not include a software renderer"
                );
            }
        }
        self.complete_compositor_tiles(&tile_requests);
        if needs_anim_repaint {
            self.request_repaint();
        }
        let interest_requests = self.collect_scroll_interest_text(scale, &tile_clients);
        if !self.touch_scroll_active && self.kinetic_scroll.is_none() {
            self.recent_scroll_damage.clear();
        }
        crate::perf::record_paint(paint_started.elapsed());
        #[cfg(feature = "cpu-render")]
        if !interest_requests.is_empty() {
            render_cpu::prepaint_text_interest_rect(
                &interest_requests,
                &self.font,
                Duration::from_micros(1_500),
            );
        }
    }

    fn set_pointer_logical(&mut self, physical_x: f64, physical_y: f64) {
        let scale = self.scale_factor as f32;
        self.mouse_x = physical_x as f32 / scale;
        self.mouse_y = physical_y as f32 / scale;
    }

    fn update_hover_at_pointer(&mut self) {
        #[cfg(any(target_os = "ios", target_os = "android"))]
        {
            // Touch-only mobile surfaces do not have a persistent hover
            // state. Some simulator/device event bridges still emit
            // CursorMoved after a touch, which previously left the desktop
            // debug hover rectangle painted over text until the next frame.
            if self.hovered_index.take().is_some() {
                self.request_repaint();
            }
        }

        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        {
            self.ensure_layout();
            let new_hover = self.hit_test(self.mouse_x, self.mouse_y);
            if new_hover != self.hovered_index {
                if let Some(previous) = self.hovered_index {
                    self.dispatch_native_pointer(previous, "leave", 1, "mouse", -1, 0, 0.0);
                }
                if let Some(current) = new_hover {
                    self.dispatch_native_pointer(current, "enter", 1, "mouse", -1, 0, 0.0);
                }
                self.rebuild_if_dirty();
                self.hovered_index = new_hover;
                if let Some(window) = self.get_window() {
                    let pointer_cursor = new_hover.is_some_and(|idx| {
                        self.hit_nodes
                            .iter()
                            .find(|hit| hit.index == idx)
                            .is_some_and(|hit| hit.is_interactive)
                    });
                    if pointer_cursor {
                        window.set_cursor(winit::window::Cursor::Icon(
                            winit::window::CursorIcon::Pointer,
                        ));
                    } else {
                        window.set_cursor(winit::window::Cursor::Icon(
                            winit::window::CursorIcon::Default,
                        ));
                    }
                }
                self.request_repaint();
            }
        }
    }

    fn pointer_pressed(&mut self, pointer_type: &str, pointer_id: i64) {
        self.ensure_layout();
        state::note_pointer_sample(pointer_type, self.mouse_x, self.mouse_y);
        let hit = self.hit_test(self.mouse_x, self.mouse_y);
        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
            eprintln!(
                "[W3C OS][TOUCH] down x={:.1} y={:.1} hit={hit:?} focused={:?}",
                self.mouse_x, self.mouse_y, self.focused_index
            );
        }
        crate::uitest::set_pointer_hit(self.mouse_x, self.mouse_y, hit);
        let hold_code = hit.and_then(|idx| state::shell_hold_code(&self.root, idx));
        if let Some(idx) = hit {
            if let Some((id, mode)) = state::shell_gesture_at(&self.root, idx) {
                if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                    eprintln!("[W3C OS][GESTURE] id={id} mode={mode}");
                }
                state::shell_drag_begin(id, mode, self.mouse_x, self.mouse_y);
            } else {
                state::shell_drag_clear();
            }
            let stable_host_id = self.native_host_chain(idx).first().copied();
            let prevented =
                self.dispatch_native_pointer(idx, "down", pointer_id, pointer_type, 0, 1, 0.5);
            if !self.adopt_dom_active_text_input() {
                self.focus_dom_text_input_within_hit(idx);
            }
            self.rebuild_if_dirty();
            self.ensure_layout();
            self.pointer_down_default_prevented = prevented;
            self.pressed_index = Some(
                stable_host_id
                    .and_then(|id| self.native_host_index(id))
                    .unwrap_or(idx),
            );
            #[cfg(target_os = "ios")]
            if !prevented && matches!(self.get_kind_at(idx), Some(ComponentKind::TextInput { .. }))
            {
                // Keep keyboard activation inside the native touch-down user
                // gesture. Small real-finger movement can promote the gesture
                // to scrolling before touch-up and would otherwise drop focus.
                self.focus_text_input(idx);
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            self.request_repaint();
        } else {
            self.pointer_down_default_prevented = false;
            self.set_focused_index(None);
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            self.request_repaint();
        }
        if let Some(code) = hold_code {
            state::shell_hold_begin(code);
            self.rebuild_if_dirty();
            self.apply_queued_ime_text();
            self.request_repaint();
        } else {
            let _ = state::shell_hold_end();
        }
        let ink_hit = hit.is_some_and(|idx| state::shell_ink_at(&self.root, idx));
        if ink_hit {
            state::shell_ink_begin(self.mouse_x, self.mouse_y);
            self.rebuild_if_dirty();
            self.request_repaint();
        } else if state::shell_ink_is_active() {
            let _ = state::shell_ink_end();
            self.rebuild_if_dirty();
        }
    }

    fn pointer_released(&mut self, pointer_type: &str, pointer_id: i64) {
        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
            eprintln!(
                "[W3C OS][TOUCH] up x={:.1} y={:.1} pressed={:?} scrolled={}",
                self.mouse_x, self.mouse_y, self.pressed_index, self.touch_scroll_active
            );
        }
        let ink_consumed = state::shell_ink_end();
        let hold_consumed = state::shell_hold_end();
        let drag_consumed = state::shell_drag_end();
        let capture_consumed = hold_consumed || ink_consumed;
        if !drag_consumed && state::take_shell_swipe(self.mouse_x, self.mouse_y) {
            self.pressed_index = None;
            self.pointer_down_default_prevented = false;
            self.rebuild_if_dirty();
            if capture_consumed {
                self.apply_queued_ime_text();
            }
            self.repaint_after_interaction();
            return;
        }
        if let Some(pressed_idx) = self.pressed_index.take() {
            if drag_consumed || capture_consumed {
                self.pointer_down_default_prevented = false;
                self.rebuild_if_dirty();
                if capture_consumed {
                    self.apply_queued_ime_text();
                }
                self.repaint_after_interaction();
                return;
            }
            let stable_host_id = self.native_host_chain(pressed_idx).first().copied();
            self.dispatch_native_pointer(pressed_idx, "up", pointer_id, pointer_type, 0, 0, 0.0);
            // Browser-generated click runs after pointerup/touchend listeners
            // and their discrete-event microtasks have reached a checkpoint.
            // React can otherwise still be inside the previous event batch,
            // leaving the old lowered button mounted just long enough for the
            // following click to target a stale implementation node.
            self.microtask_checkpoint();
            self.rebuild_if_dirty();
            self.ensure_layout();
            let released_idx = stable_host_id
                .and_then(|id| self.native_host_index(id))
                .unwrap_or(pressed_idx);
            #[cfg(any(target_os = "ios", target_os = "android"))]
            {
                // Mobile touch end coordinates can be rounded or shifted by the
                // platform compositor. A gesture that was not promoted to scroll
                // should activate the target captured on touch start.
                self.handle_click(released_idx);
                return;
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            {
                let current_hover = self.hit_test(self.mouse_x, self.mouse_y);
                if current_hover == Some(released_idx) {
                    self.handle_click(released_idx);
                } else {
                    self.pointer_down_default_prevented = false;
                    self.repaint_after_interaction();
                }
            }
        } else if drag_consumed || capture_consumed {
            self.pointer_down_default_prevented = false;
            self.rebuild_if_dirty();
            if capture_consumed {
                self.apply_queued_ime_text();
            }
            self.repaint_after_interaction();
        } else {
            self.pointer_down_default_prevented = false;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_native_pointer(
        &self,
        idx: usize,
        phase: &str,
        pointer_id: i64,
        pointer_type: &str,
        button: i16,
        buttons: u16,
        pressure: f32,
    ) -> bool {
        let mut chain = self.native_host_chain(idx);
        if matches!(phase, "enter" | "leave") {
            chain.truncate(1);
        }
        if self.dom_mode {
            return chain.first().is_some_and(|target| {
                crate::jsdom::dispatch_native_pointer(
                    *target as u32,
                    phase,
                    self.mouse_x,
                    self.mouse_y,
                    pointer_id,
                    pointer_type,
                    button,
                    buttons,
                    pressure,
                    true,
                    self.modifiers.alt_key(),
                    self.modifiers.control_key(),
                    self.modifiers.super_key(),
                    self.modifiers.shift_key(),
                )
            });
        }
        host_runtime::dispatch_pointer_chain(
            &chain,
            phase,
            self.mouse_x,
            self.mouse_y,
            pointer_id,
            pointer_type,
            button,
            buttons,
            pressure,
            true,
            self.modifiers.alt_key(),
            self.modifiers.control_key(),
            self.modifiers.super_key(),
            self.modifiers.shift_key(),
        )
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<usize> {
        let flat = self.paint_artifact.nodes.as_slice();
        let mut visual_host_fallback = None;
        if flat
            .iter()
            .any(|node| matches!(node.style.position, w3cos_std::style::Position::Sticky))
        {
            let scroll_info = build_scroll_info_fast(
                &self.scroll_ancestor,
                &self.scrollable_nodes,
                &self.clip_only_nodes,
                &self.scroll_offsets,
                &self.overscroll_states,
                &self.layout_cache,
                &flat,
                None,
                self.viewport.layout_w,
                self.viewport.layout_h,
            );
            // Hit testing must follow the same stacking order as painting.
            // A sticky subtree can be earlier in DOM order while its z-index
            // deliberately places it above later conversation content.
            let mut hit_order: Vec<&HitNode> = self.hit_nodes.iter().collect();
            let mut paint_z = vec![0; flat.len()];
            for (idx, node) in flat.iter().enumerate() {
                let inherited = node.parent.map(|parent| paint_z[parent]).unwrap_or(0);
                paint_z[idx] = if node.parent.is_none() {
                    i32::MIN
                } else {
                    crate::paint_artifact::effective_z_order(&node.style, inherited)
                };
            }
            // At the same stacking level, prefer a real control over a broad
            // delegated-event host. Frameworks attach pointer listeners to
            // ordinary containers too; without this tie-breaker, a container
            // whose layout overlaps a scrolled button can absorb the tap.
            hit_order.sort_by_key(|hit| hit_test_order_key(hit, &paint_z));
            for hit in hit_order.into_iter().rev() {
                let (rect, clip) = match scroll_info.get(hit.index).copied().flatten() {
                    Some((sx, sy, clip)) => (
                        LayoutRect {
                            x: hit.rect.x - sx,
                            y: hit.rect.y - sy,
                            ..hit.rect
                        },
                        Some(clip),
                    ),
                    None => (hit.rect, None),
                };
                let inside_clip = clip.is_none_or(|clip| {
                    x >= clip.x
                        && x <= clip.x + clip.width
                        && y >= clip.y
                        && y <= clip.y + clip.height
                });
                if inside_clip
                    && x >= rect.x
                    && x <= rect.x + rect.width
                    && y >= rect.y
                    && y <= rect.y + rect.height
                {
                    let mut current = Some(hit.index);
                    while let Some(idx) = current {
                        if self
                            .hit_nodes
                            .iter()
                            .find(|candidate| candidate.index == idx)
                            .is_some_and(|candidate| candidate.is_host_target)
                        {
                            let target = self
                                .hit_nodes
                                .iter()
                                .find(|candidate| candidate.index == idx);
                            if target.is_some_and(|candidate| candidate.is_focusable) {
                                return Some(self.normalize_dom_hit_target(idx));
                            }
                            visual_host_fallback.get_or_insert(idx);
                            break;
                        }
                        current = self.flat_parents.get(idx).copied().flatten();
                    }
                }
            }
        }

        let direct = self
            .spatial_grid
            .query(x, y, &self.hit_nodes, &self.flat_parents);
        if direct.is_some_and(|idx| {
            !has_scroll_transform(
                idx,
                &self.scroll_ancestor,
                &self.scroll_offsets,
                &self.overscroll_states,
            )
        }) {
            return direct.map(|idx| self.normalize_dom_hit_target(idx));
        }

        #[cfg(any(target_os = "ios", target_os = "android"))]
        if direct.is_none() {
            const TEXT_INPUT_HIT_SLOP: f32 = 24.0;
            if let Some(hit) = self.hit_nodes.iter().rev().find(|hit| {
                matches!(
                    self.get_kind_at(hit.index),
                    Some(ComponentKind::TextInput { .. })
                ) && x >= hit.rect.x - TEXT_INPUT_HIT_SLOP
                    && x <= hit.rect.x + hit.rect.width + TEXT_INPUT_HIT_SLOP
                    && y >= hit.rect.y - TEXT_INPUT_HIT_SLOP
                    && y <= hit.rect.y + hit.rect.height + TEXT_INPUT_HIT_SLOP
            }) {
                return Some(self.normalize_dom_hit_target(hit.index));
            }
        }

        let (lx, ly, scroll_index) = self.viewport_to_layout_context(x, y);
        scroll_index
            .and_then(|index| {
                SpatialGrid::query_document(
                    lx,
                    ly,
                    &self.hit_nodes,
                    &self.flat_parents,
                    Some((index, self.scroll_ancestor.as_slice())),
                )
            })
            .or_else(|| {
                self.spatial_grid
                    .query(lx, ly, &self.hit_nodes, &self.flat_parents)
            })
            .or(visual_host_fallback)
            .or(direct)
            .map(|idx| self.normalize_dom_hit_target(idx))
    }

    /// Lowered DOM controls can contain an implementation-only focusable
    /// component whose rectangle is the one painted and hit-tested. Browser
    /// events must still target the corresponding DOM host, never that
    /// internal component index.
    fn normalize_dom_hit_target(&self, idx: usize) -> usize {
        if !self.dom_mode {
            return idx;
        }
        let Some(hit) = self.hit_nodes.iter().find(|hit| hit.index == idx) else {
            return idx;
        };
        if let EventAction::NativeHost { id, .. } = self.action_at(hit.index) {
            return self.native_host_index(*id).unwrap_or(idx);
        }
        if !hit.is_focusable {
            return idx;
        }
        self.native_host_chain(idx)
            .first()
            .and_then(|host_id| self.native_host_index(*host_id))
            .unwrap_or(idx)
    }

    fn viewport_to_layout(&self, x: f32, y: f32) -> (f32, f32) {
        let (x, y, _) = self.viewport_to_layout_context(x, y);
        (x, y)
    }

    fn viewport_to_layout_context(&self, x: f32, y: f32) -> (f32, f32, Option<usize>) {
        for (idx, rect, _) in self.scrollable_nodes.iter().rev() {
            let (sx, sy) = self.scroll_offsets.get(idx).copied().unwrap_or((0.0, 0.0));
            let visual_sy = sy - overscroll_displacement_y(&self.overscroll_states, *idx);
            // The scroll viewport is stationary; only its contents move. Using
            // an offset viewport makes adjacent fixed controls (for example a
            // composer below a feed) hit-test as scrolled content.
            if x >= rect.x && x <= rect.x + rect.width && y >= rect.y && y <= rect.y + rect.height {
                return (x + sx, y + visual_sy, Some(*idx));
            }
        }
        (x, y, None)
    }

    fn hit_test_scroll(&self, x: f32, y: f32) -> Option<usize> {
        let flat = self.paint_artifact.nodes.as_slice();
        let scroll_info = build_scroll_info_fast(
            &self.scroll_ancestor,
            &self.scrollable_nodes,
            &self.clip_only_nodes,
            &self.scroll_offsets,
            &self.overscroll_states,
            &self.layout_cache,
            &flat,
            None,
            self.viewport.layout_w,
            self.viewport.layout_h,
        );
        let mut paint_z = vec![0; flat.len()];
        for (idx, node) in flat.iter().enumerate() {
            let inherited = node.parent.map(|parent| paint_z[parent]).unwrap_or(0);
            paint_z[idx] = if node.parent.is_none() {
                i32::MIN
            } else {
                crate::paint_artifact::effective_z_order(&node.style, inherited)
            };
        }
        let overlay_blockers: Vec<(usize, LayoutRect)> = self
            .layout_cache
            .iter()
            .filter_map(|&(rect, idx)| {
                let node = flat.get(idx)?;
                matches!(
                    node.style.position,
                    w3cos_std::style::Position::Absolute | w3cos_std::style::Position::Fixed
                )
                .then_some((idx, rect))
            })
            .collect();
        let input_scrollable = self
            .scrollable_nodes
            .iter()
            .copied()
            .filter(|(idx, _, _)| {
                flat.get(*idx).is_some_and(|node| {
                    matches!(
                        node.style.resolved_overflow_x(),
                        w3cos_std::style::Overflow::Auto | w3cos_std::style::Overflow::Scroll
                    ) || matches!(
                        node.style.resolved_overflow_y(),
                        w3cos_std::style::Overflow::Auto | w3cos_std::style::Overflow::Scroll
                    )
                })
            })
            .collect::<Vec<_>>();
        topmost_scroll_node_at(
            x,
            y,
            &input_scrollable,
            &scroll_info,
            &paint_z,
            &overlay_blockers,
        )
    }

    fn scroll_at_pointer(&mut self, dy: f32) {
        if dy == 0.0 {
            return;
        }
        self.ensure_layout();
        let Some(idx) = self.hit_test_scroll(self.mouse_x, self.mouse_y) else {
            return;
        };
        self.scroll_node_by(idx, dy);
        self.flush_pending_sticky_counters();
    }

    fn apply_programmatic_scroll_requests(&mut self) -> bool {
        if self.get_window().is_none() {
            return false;
        }
        let mut requests = host_runtime::take_scroll_requests();
        requests.extend(
            dom::take_scroll_requests()
                .into_iter()
                .map(|(node, left, top)| (u64::from(node), left, top)),
        );
        if requests.is_empty() {
            return false;
        }
        self.ensure_layout();
        self.ensure_flat_index();
        let mut changed = false;
        let mut virtual_window_changed = false;
        for (host_id, requested_x, requested_y) in requests {
            let Some(index) = self.host_indices.get(&host_id).copied() else {
                continue;
            };
            let Some((_, viewport, extent)) = self
                .scrollable_nodes
                .iter()
                .find(|(scroll_index, _, _)| *scroll_index == index)
                .copied()
            else {
                continue;
            };
            let (current_x, current_y) =
                self.scroll_offsets.get(&index).copied().unwrap_or_default();
            let next_x = requested_x.unwrap_or(current_x).clamp(0.0, extent.max_x);
            let next_y = requested_y.unwrap_or(current_y).clamp(0.0, extent.max_y);
            if std::env::var_os("W3COS_AOT_TRACE").is_some()
                || std::env::var_os("W3COS_SCROLL_TRACE").is_some()
            {
                eprintln!(
                    "[w3cos-aot] apply scroll host={host_id} index={index} requested=({requested_x:?}, {requested_y:?}) current=({current_x}, {current_y}) next=({next_x}, {next_y}) extent=({}, {})",
                    extent.max_x, extent.max_y
                );
            }
            if (next_x - current_x).abs() <= 0.001 && (next_y - current_y).abs() <= 0.001 {
                continue;
            }
            self.scroll_offsets.insert(index, (next_x, next_y));
            dom::sync_scroll_offset(host_id as u32, Some(next_x), Some(next_y));
            crate::uitest::set_programmatic_scroll_offset(index, next_y, requested_y);
            host_runtime::dispatch_scroll(host_id, next_y);
            if let Some(ordinal) = self.virtual_scroll_indices.get(&index).copied() {
                self.materialize_virtual_list(ordinal, viewport.height, next_y);
                virtual_window_changed = true;
                self.needs_tree_rebuild = true;
            }
            changed = true;
            if (next_y - current_y).abs() > 0.001 {
                self.queue_scroll_damage(index, next_y - current_y);
            } else if (next_x - current_x).abs() > 0.001 {
                self.repaint_mode = RepaintMode::Full;
            }
        }
        if changed {
            self.rebuild_if_dirty();
            let document_layout_dirty =
                self.dom_mode && dom::with_document(|document| document.is_dirty());
            if programmatic_scroll_needs_layout(document_layout_dirty, virtual_window_changed) {
                if document_layout_dirty {
                    // scroll-marker-group / scroll-target-group can restyle
                    // :target-current from the new offset. Rebuild so paint
                    // sees those styles, then lay out again.
                    self.root = crate::dom::to_component_tree();
                    self.flat_actions.clear();
                    self.host_indices.clear();
                    self.needs_tree_rebuild = true;
                    crate::dom::with_document_mut(|document| {
                        let _ = document.take_dirty();
                        let _ = document.take_precise_dirty();
                    });
                }
                self.needs_layout = true;
                self.repaint_mode = RepaintMode::Full;
            }
            self.request_repaint();
        }
        changed
    }

    fn dispatch_resize_observers(&self, max_entries: usize) -> (bool, bool) {
        let rects: HashMap<usize, LayoutRect> = self
            .layout_cache
            .iter()
            .map(|&(rect, index)| (index, rect))
            .collect();
        let sizes = self
            .flat_actions
            .iter()
            .enumerate()
            .filter_map(|(index, action)| {
                let EventAction::NativeHost { id, .. } = action else {
                    return None;
                };
                let rect = rects.get(&index)?;
                Some((*id, rect.width, rect.height))
            })
            .collect::<Vec<_>>();
        w3cos_core::dispatch_resize_observers_bounded(&sizes, max_entries)
    }

    fn capture_host_tree_scroll_anchors(&self) -> Vec<HostTreeScrollAnchor> {
        let rects: HashMap<usize, LayoutRect> = self
            .layout_cache
            .iter()
            .map(|&(rect, index)| (index, rect))
            .collect();
        self.scrollable_nodes
            .iter()
            .filter_map(|(scroll_index, viewport, _)| {
                let (_, scroll_y) = self
                    .scroll_offsets
                    .get(scroll_index)
                    .copied()
                    .unwrap_or_default();
                if scroll_y <= 0.01 {
                    return None;
                }
                let EventAction::NativeHost {
                    id: scroll_host_id, ..
                } = self.flat_action(*scroll_index)?
                else {
                    return None;
                };
                // Blink searches in preorder: a partially visible containing
                // block constrains the search to its descendants, while the
                // first fully visible box wins. This avoids selecting a huge
                // scroll spacer merely because its block-start is far above
                // the viewport.
                let mut constrained = None;
                let anchor = self
                    .paint_artifact
                    .nodes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, node)| {
                        if self.scroll_ancestor.get(index).copied().flatten() != Some(*scroll_index)
                        {
                            return None;
                        }
                        let EventAction::NativeHost {
                            id: anchor_host_id, ..
                        } = self.flat_action(index)?
                        else {
                            return None;
                        };
                        if matches!(
                            node.style.position,
                            w3cos_std::style::Position::Fixed | w3cos_std::style::Position::Sticky
                        ) || !node.style.overflow_anchor()
                        {
                            return None;
                        }
                        let mut ancestor = self.flat_parents.get(index).copied().flatten();
                        while let Some(parent) = ancestor {
                            if parent == *scroll_index {
                                break;
                            }
                            if !self
                                .paint_artifact
                                .nodes
                                .get(parent)?
                                .style
                                .overflow_anchor()
                            {
                                return None;
                            }
                            ancestor = self.flat_parents.get(parent).copied().flatten();
                        }
                        let rect = *rects.get(&index)?;
                        let visual_top = rect.y - scroll_y;
                        let visual_bottom = visual_top + rect.height;
                        let viewport_bottom = viewport.y + viewport.height;
                        (rect.width > 1.0
                            && rect.height > 1.0
                            && visual_bottom > viewport.y
                            && visual_top < viewport_bottom)
                            .then_some((
                                *anchor_host_id,
                                visual_top,
                                visual_top >= viewport.y && visual_bottom <= viewport_bottom,
                            ))
                    })
                    .find_map(|candidate| {
                        if candidate.2 {
                            Some(candidate)
                        } else {
                            constrained = Some(candidate);
                            None
                        }
                    })
                    .or(constrained)?;
                Some(HostTreeScrollAnchor {
                    scroll_host_id: *scroll_host_id,
                    anchor_host_id: anchor.0,
                    visual_top: anchor.1,
                })
            })
            .collect()
    }

    fn restore_host_tree_scroll_anchors(&mut self, anchors: &[HostTreeScrollAnchor]) {
        if anchors.is_empty() {
            return;
        }
        self.ensure_flat_index();
        let rects: HashMap<usize, LayoutRect> = self
            .layout_cache
            .iter()
            .map(|&(rect, index)| (index, rect))
            .collect();
        for anchor in anchors {
            let Some(scroll_index) = self.host_indices.get(&anchor.scroll_host_id).copied() else {
                continue;
            };
            let Some(anchor_index) = self.host_indices.get(&anchor.anchor_host_id).copied() else {
                continue;
            };
            let Some(anchor_rect) = rects.get(&anchor_index) else {
                continue;
            };
            let Some((_, _, extent)) = self
                .scrollable_nodes
                .iter()
                .find(|(index, _, _)| *index == scroll_index)
            else {
                continue;
            };
            let (scroll_x, old_scroll_y) = self
                .scroll_offsets
                .get(&scroll_index)
                .copied()
                .unwrap_or_default();
            let new_scroll_y = (anchor_rect.y - anchor.visual_top).clamp(0.0, extent.max_y);
            if std::env::var_os("W3COS_SCROLL_TRACE").is_some() {
                eprintln!(
                    "[W3C OS][ANCHOR] host={} current={old_scroll_y:.3} restored={new_scroll_y:.3} visualTop={:.3} rectY={:.3} extent={:.3}",
                    anchor.anchor_host_id, anchor.visual_top, anchor_rect.y, extent.max_y,
                );
            }
            if (new_scroll_y - old_scroll_y).abs() <= 0.01 {
                continue;
            }
            self.scroll_offsets
                .insert(scroll_index, (scroll_x, new_scroll_y));
            crate::uitest::set_anchor_scroll_offset(scroll_index, new_scroll_y);
            host_runtime::dispatch_scroll(anchor.scroll_host_id, new_scroll_y);
        }
    }

    fn scroll_node_by(&mut self, idx: usize, dy: f32) -> f32 {
        let Some(max_y) = self
            .scrollable_nodes
            .iter()
            .find(|(i, _, _)| *i == idx)
            .map(|(_, _, extent)| extent.max_y)
        else {
            return 0.0;
        };
        let (ox, stored_oy) = self.scroll_offsets.get(&idx).copied().unwrap_or((0.0, 0.0));
        let (oy, new_oy, applied) = bounded_scroll_step(stored_oy, dy, max_y);
        if (stored_oy - oy).abs() > 0.001 {
            self.scroll_offsets.insert(idx, (ox, oy));
            crate::uitest::set_scroll_offset(idx, oy);
        }
        if applied.abs() > 0.001 {
            self.user_scrolled_nodes.insert(idx);
            self.host_tree_scroll_anchor_suppressed_until =
                Some(Instant::now() + HOST_TREE_SCROLL_ANCHOR_SUPPRESSION);
            self.scroll_offsets.insert(idx, (ox, new_oy));
            crate::uitest::set_scroll_offset(idx, new_oy);
            let virtual_ordinal = self.virtual_scroll_indices.get(&idx).copied();
            // Queue retained framebuffer damage before any renderer commit so
            // a subsequent host-window swap can upgrade ScrollOnly to
            // ScrollContentChanged instead of repainting the full viewport.
            self.queue_scroll_damage(idx, applied);
            self.ensure_flat_index();
            let native_scroll = self.flat_action(idx).and_then(|action| match action {
                EventAction::NativeHost {
                    id, scroll: true, ..
                } => Some(*id),
                _ => None,
            });
            if let Some(host_id) = native_scroll {
                dom::sync_scroll_offset(host_id as u32, Some(ox), Some(new_oy));
                host_runtime::dispatch_scroll(host_id, new_oy);
                let pending_render = host_runtime::has_pending_render();
                self.deferred_host_tree_scroll_commit |= pending_render;
                if pending_render {
                    *self
                        .deferred_host_tree_scroll_distance
                        .entry(idx)
                        .or_default() += applied.abs();
                }
            }
            if let Some(ordinal) = virtual_ordinal {
                let viewport_extent = self
                    .scrollable_nodes
                    .iter()
                    .find(|(index, _, _)| *index == idx)
                    .map(|(_, rect, _)| rect.height)
                    .unwrap_or(self.viewport.layout_h);
                if self.materialize_virtual_list(ordinal, viewport_extent, new_oy) {
                    self.needs_layout = true;
                    self.needs_tree_rebuild = true;
                    self.repaint_mode = repaint_after_host_tree_content_change(
                        std::mem::take(&mut self.repaint_mode),
                        &self.recent_scroll_damage,
                    );
                }
            }
            if self.sticky_marker_index.contains_key(&idx) {
                self.pending_sticky_scrolls.insert(idx);
            }
            self.request_repaint();
        }
        applied
    }

    fn overscroll_behavior(&self, idx: usize) -> OverscrollBehavior {
        self.paint_artifact
            .nodes
            .get(idx)
            .map(|node| node.style.overscroll_behavior())
            .unwrap_or_default()
    }

    fn scrollport_height(&self, idx: usize) -> f32 {
        self.scrollable_nodes
            .iter()
            .find(|(node_idx, _, _)| *node_idx == idx)
            .map(|(_, rect, _)| rect.height)
            .unwrap_or(self.viewport.layout_h)
    }

    /// Return the next user-scrollable container in the scroll chain.
    ///
    /// `scroll_ancestor` also contains `overflow: hidden` clip owners. Those
    /// establish a clip/scroll container for painting, but they cannot consume
    /// a direct-manipulation gesture. Handing boundary delta to one of them
    /// used to attach rubber-band state to an unpainted node and made both the
    /// bounce and the remaining momentum disappear.
    fn scroll_chain_parent(&self, idx: usize) -> Option<usize> {
        direct_scroll_chain_parent(idx, &self.scroll_ancestor, &self.scrollable_nodes)
    }

    /// Apply direct-manipulation scrolling with CSS scroll chaining. Any
    /// unconsumed boundary delta becomes a compositor-only rubber-band unless
    /// `overscroll-behavior: none` suppresses the local affordance.
    fn apply_touch_scroll(&mut self, start_idx: usize, dy: f32) -> usize {
        let mut remaining = if let Some(state) = self.overscroll_states.get_mut(&start_idx) {
            state.consume_restoring_drag(dy)
        } else {
            dy
        };
        if remaining.abs() <= SCROLL_CHAIN_EPSILON {
            self.repaint_mode = RepaintMode::Full;
            self.request_repaint();
            return start_idx;
        }

        let mut current = start_idx;
        loop {
            remaining -= self.scroll_node_by(current, remaining);
            if remaining.abs() <= SCROLL_CHAIN_EPSILON {
                return current;
            }

            let behavior = self.overscroll_behavior(current);
            if behavior == OverscrollBehavior::Auto
                && let Some(parent) = self.scroll_chain_parent(current)
            {
                current = parent;
                continue;
            }

            if behavior != OverscrollBehavior::None {
                let viewport_height = self.scrollport_height(current);
                let state = self.overscroll_states.entry(current).or_default();
                state.drag_past_boundary(remaining, viewport_height);
                if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                    eprintln!(
                        "[W3C OS][SCROLL] boundary index={} remaining={:.1} visual={:.1}",
                        current, remaining, state.displacement_y
                    );
                }
                self.last_overscroll_tick = None;
                self.repaint_mode = RepaintMode::Full;
                self.request_repaint();
            }
            return current;
        }
    }

    fn release_active_overscroll(&mut self, visual_velocity_y: f32) -> bool {
        let mut released = false;
        for state in self.overscroll_states.values_mut() {
            if state.displacement_y.abs() > 0.001 {
                state.release(visual_velocity_y);
                released = true;
            }
        }
        if released {
            self.last_overscroll_tick = Some(Instant::now());
            self.repaint_mode = RepaintMode::Full;
            self.request_repaint();
        }
        released
    }

    /// Advance inertial scrolling through the same CSS scroll chain as direct
    /// manipulation. When momentum reaches the terminal boundary, transfer
    /// its remaining velocity into the rubber-band spring instead of dropping
    /// the gesture abruptly.
    fn apply_kinetic_scroll(&mut self, start_idx: usize, dy: f32, velocity_y: f32) -> bool {
        let mut current = start_idx;
        let mut remaining = dy;
        loop {
            let requested = remaining;
            let applied = self.scroll_node_by(current, requested);
            remaining -= applied;
            let offset = self.scroll_offsets.get(&current).map(|(_, y)| *y);
            let extent = self
                .scrollable_nodes
                .iter()
                .find(|(idx, _, _)| *idx == current)
                .map(|(_, _, extent)| extent.max_y);
            crate::uitest::set_kinetic_attempt(current, extent, offset, applied);
            if remaining.abs() <= SCROLL_CHAIN_EPSILON {
                return true;
            }

            let behavior = self.overscroll_behavior(current);
            if behavior == OverscrollBehavior::Auto
                && let Some(parent) = self.scroll_chain_parent(current)
            {
                current = parent;
                continue;
            }

            if behavior != OverscrollBehavior::None {
                let viewport_height = self.scrollport_height(current);
                let state = self.overscroll_states.entry(current).or_default();
                state.drag_past_boundary(remaining, viewport_height);
                state.release(-velocity_y * 0.25);
                self.last_overscroll_tick = Some(Instant::now());
                self.repaint_mode = RepaintMode::Full;
                self.request_repaint();
            }
            return false;
        }
    }

    fn tick_overscroll(&mut self) {
        if self.overscroll_states.is_empty() || self.touch_scroll_active {
            return;
        }
        let now = Instant::now();
        let elapsed = self
            .last_overscroll_tick
            .replace(now)
            .map(|last| now.duration_since(last).as_secs_f32())
            .unwrap_or(0.0);
        if elapsed <= 0.0 {
            return;
        }
        self.overscroll_states
            .retain(|_, state| state.tick(elapsed));
        if self.overscroll_states.is_empty() {
            self.last_overscroll_tick = None;
        }
        self.repaint_mode = RepaintMode::Full;
        self.request_repaint();
    }

    fn update_sticky_counters(&mut self, scroll_idx: usize) {
        let Some((_, scroll_rect, _)) = self
            .scrollable_nodes
            .iter()
            .find(|(idx, _, _)| *idx == scroll_idx)
            .copied()
        else {
            return;
        };
        let scroll_y = self
            .scroll_offsets
            .get(&scroll_idx)
            .map(|(_, y)| *y)
            .unwrap_or(0.0);
        let counts = sticky_marker_counts(
            &self.sticky_marker_index,
            scroll_idx,
            scroll_rect.y,
            scroll_y,
        );
        let mut changed = false;
        for (signal, passed) in counts {
            let base = *self
                .sticky_counter_bases
                .entry(signal)
                .or_insert_with(|| state::get_signal(signal));
            let next = base.saturating_add(passed as i64);
            if state::get_signal(signal) != next {
                state::set_signal(signal, next);
                changed = true;
            }
        }
        if changed {
            self.rebuild_if_dirty();
        }
    }

    fn flush_pending_sticky_counters(&mut self) {
        let pending = std::mem::take(&mut self.pending_sticky_scrolls);
        for scroll_idx in pending {
            self.update_sticky_counters(scroll_idx);
        }
    }

    fn tick_kinetic_scroll(&mut self) {
        let Some(mut kinetic) = self.kinetic_scroll.take() else {
            return;
        };
        let now = Instant::now();
        let elapsed = now.duration_since(kinetic.started_at).as_secs_f32();
        let sample = kinetic.curve.sample(elapsed);
        let delta = sample.offset - kinetic.last_offset;
        if delta.abs() < 0.001 && sample.active {
            self.kinetic_scroll = Some(kinetic);
            return;
        }
        let continued = self.apply_kinetic_scroll(kinetic.index, delta, sample.velocity);
        kinetic.last_offset = sample.offset;
        let remains_active =
            continued && sample.active && sample.velocity.abs() >= KINETIC_SCROLL_STOP_VELOCITY;
        crate::uitest::set_kinetic_tick(
            remains_active,
            elapsed,
            delta,
            sample.velocity,
            sample.active,
            continued,
        );
        if remains_active {
            self.kinetic_scroll = Some(kinetic);
            // Kinetic samples can arrive in a burst before RedrawRequested.
            // Store the active gesture first so a host-tree replacement can
            // remap its scroll-host index, then advance the interest window.
            if self.active_deferred_scroll_checkpoint_due() {
                self.flush_deferred_scroll_commit(true);
            }
        } else {
            self.flush_pending_sticky_counters();
            self.finish_scroll_gesture();
        }
    }

    fn finish_scroll_gesture(&mut self) {
        // End the compositor-first phase with an explicit main-thread commit.
        // Android may coalesce all redraw requests from a short injected or
        // high-velocity gesture into one event delivered after Touch::Ended.
        // Flushing here ensures that final event paints the current host-tree
        // interest window instead of the previous overscan window.
        self.flush_deferred_scroll_commit(false);
        if self.recent_scroll_damage.is_empty() {
            return;
        }
        self.recent_scroll_damage.clear();
        self.recent_external_damage_indices.clear();
        // Direct manipulation uses retained compositor damage, but the
        // gesture boundary is a main-thread lifecycle checkpoint. Rebuild the
        // currently mounted virtual window once so variable-height geometry,
        // child layout and observer measurements cannot leak an intermediate
        // gesture tree into the settled frame.
        self.needs_layout = true;
        self.needs_tree_rebuild = true;
        self.repaint_mode = RepaintMode::Full;
        self.request_repaint();
    }

    fn queue_scroll_damage(&mut self, index: usize, delta_y: f32) {
        if let Some(damage) = self
            .recent_scroll_damage
            .iter_mut()
            .find(|damage| damage.index == index)
        {
            // This vector is fallback context for a host-tree commit that lands
            // after the current retained frame was presented. Keep the most
            // recent physical movement, not the whole gesture distance,
            // otherwise a long fling eventually exceeds the viewport and
            // forces a full-raster fallback.
            damage.delta_y = delta_y;
        } else {
            self.recent_scroll_damage
                .push(ScrollDamage { index, delta_y });
        }
        self.repaint_mode.queue_scroll_damage(index, delta_y);
    }

    fn sync_soft_keyboard(&mut self) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        {
            use winit::dpi::{PhysicalPosition, PhysicalSize};

            let Some(window) = self.get_window() else {
                return;
            };
            let Some(focus_idx) = self.focused_index else {
                #[cfg(target_os = "ios")]
                crate::ios_input::resign_text_input(window);
                window.set_ime_allowed(false);
                #[cfg(target_os = "ios")]
                {
                    self.ios_ime_retry = None;
                    self.ios_ime_viewport_poll = Some(IosImeRetry {
                        deadline: Instant::now()
                            + std::time::Duration::from_millis(IOS_IME_RETRY_INTERVAL_MS),
                        attempts: 0,
                    });
                }
                return;
            };
            let Some(kind) = self.get_kind_at(focus_idx) else {
                #[cfg(target_os = "ios")]
                crate::ios_input::resign_text_input(window);
                window.set_ime_allowed(false);
                #[cfg(target_os = "ios")]
                {
                    self.ios_ime_retry = None;
                    self.ios_ime_viewport_poll = Some(IosImeRetry {
                        deadline: Instant::now()
                            + std::time::Duration::from_millis(IOS_IME_RETRY_INTERVAL_MS),
                        attempts: 0,
                    });
                }
                return;
            };
            if !matches!(kind, ComponentKind::TextInput { .. }) {
                #[cfg(target_os = "ios")]
                crate::ios_input::resign_text_input(window);
                window.set_ime_allowed(false);
                #[cfg(target_os = "ios")]
                {
                    self.ios_ime_retry = None;
                    self.ios_ime_viewport_poll = Some(IosImeRetry {
                        deadline: Instant::now()
                            + std::time::Duration::from_millis(IOS_IME_RETRY_INTERVAL_MS),
                        attempts: 0,
                    });
                }
                return;
            }
            let initial_value = self
                .text_input_values
                .get(&focus_idx)
                .cloned()
                .or_else(|| match kind {
                    ComponentKind::TextInput { value, .. } => Some(value.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            #[cfg(target_os = "ios")]
            let secure = matches!(kind, ComponentKind::TextInput { secure: true, .. });
            #[cfg(target_os = "ios")]
            crate::uitest::set_native_key_window(crate::ios_input::ensure_key_window(window));
            #[cfg(not(target_os = "ios"))]
            window.set_ime_allowed(true);
            #[cfg(target_os = "ios")]
            let is_first_responder =
                crate::ios_input::ensure_text_input_first_responder(window, &initial_value, secure);
            #[cfg(target_os = "ios")]
            crate::uitest::set_native_first_responder(is_first_responder);
            if let Some(&(rect, _)) = self.layout_cache.iter().find(|(_, i)| *i == focus_idx) {
                let scale = self.scale_factor as f32;
                let x = (rect.x * scale) as i32;
                let y = ((rect.y + rect.height) * scale) as i32;
                let w = (rect.width * scale).max(1.0) as u32;
                let h = (rect.height * scale).max(1.0) as u32;
                window.set_ime_cursor_area(PhysicalPosition::new(x, y), PhysicalSize::new(w, h));
            }
            #[cfg(target_os = "ios")]
            {
                // UIKit can accept first responder before keyboard presentation
                // actually starts. Keep the event loop awake until the keyboard
                // layout guide confirms a visible inset; otherwise a real finger
                // tap can require a later scroll event while XCUITest still passes.
                let keyboard_visible = crate::ios_input::keyboard_inset_bottom(window)
                    .is_some_and(|inset| inset > 8.0);
                if is_first_responder == Some(true) && keyboard_visible {
                    self.ios_ime_retry = None;
                } else {
                    let attempts = self.ios_ime_retry.map(|retry| retry.attempts).unwrap_or(0);
                    self.ios_ime_retry = (attempts < IOS_IME_RETRY_LIMIT).then(|| IosImeRetry {
                        deadline: Instant::now()
                            + std::time::Duration::from_millis(IOS_IME_RETRY_INTERVAL_MS),
                        attempts: attempts + 1,
                    });
                }
            }
        }
    }

    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    fn claim_desktop_text_focus(&self, window: &Window) {
        window.focus_window();
        // XSetInputFocus is what lets Xvfb and xdotool reach this window.
        // Turning on the XIM context filters those raw key events, and with
        // no input method running they never come back as committed text.
        // Set W3COS_IME=1 when a real input method should own the field.
        let allow_ime = std::env::var_os("W3COS_IME").is_some();
        window.set_ime_allowed(allow_ime);
        claim_x11_keyboard_focus(window);
    }

    fn focus_text_input(&mut self, idx: usize) {
        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
            eprintln!("[W3C OS][IME] TextInput focus index={idx}");
        }
        self.set_focused_index(Some(idx));
        // set_focused_index returns early when this field is already focused.
        // Claim again so a second click on Xvfb still pulls keyboard focus.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let Some(window) = self.get_window() {
            self.claim_desktop_text_focus(window);
        }
        #[cfg(target_os = "ios")]
        {
            self.ios_ime_viewport_poll = Some(IosImeRetry {
                deadline: Instant::now()
                    + std::time::Duration::from_millis(IOS_IME_RETRY_INTERVAL_MS),
                attempts: 0,
            });
        }
        self.needs_layout = true;
        self.repaint_after_interaction();
    }

    fn adopt_dom_active_text_input(&mut self) -> bool {
        if !self.dom_mode {
            return false;
        }
        let Some(active_id) = crate::jsdom::active_element_id() else {
            return false;
        };
        self.ensure_flat_index();
        let Some(index) = (0..self.flat_actions.len()).find(|&index| {
            let kind = self
                .paint_artifact
                .nodes
                .get(index)
                .map(|node| &node.kind)
                .or_else(|| self.get_kind_at(index));
            matches!(kind, Some(ComponentKind::TextInput { .. }))
                && matches!(
                    self.flat_action(index),
                    Some(EventAction::NativeHost { id, .. }) if *id == active_id as u64
                )
        }) else {
            return false;
        };
        if self.focused_index == Some(index) {
            return true;
        }
        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
            eprintln!(
                "[W3C OS][IME] adopting DOM active textarea target={active_id} index={index}"
            );
        }
        self.focused_index = Some(index);
        crate::uitest::set_focused_index(Some(index));
        self.sync_soft_keyboard();
        self.needs_layout = true;
        true
    }

    fn focus_dom_text_input_within_hit(&mut self, hit_index: usize) {
        if !self.dom_mode {
            return;
        }
        let host_chain = self.native_host_chain(hit_index);
        // Browser default focus delegation applies to a label and its control,
        // not to every input that merely shares a form/section ancestor with
        // the clicked element. Matching any common ancestor made a button tap
        // focus the first input elsewhere in the same login card.
        let Some(label_id) = host_chain
            .iter()
            .copied()
            .find(|id| crate::dom::tag_name(*id as u32).eq_ignore_ascii_case("label"))
        else {
            return;
        };
        self.ensure_flat_index();
        let candidate = (0..self.flat_actions.len()).find_map(|index| {
            let EventAction::NativeHost { id, .. } = self.flat_action(index)? else {
                return None;
            };
            let kind = self
                .paint_artifact
                .nodes
                .get(index)
                .map(|node| &node.kind)
                .or_else(|| self.get_kind_at(index));
            if !matches!(kind, Some(ComponentKind::TextInput { .. })) {
                return None;
            }
            let mut parent = crate::dom::parent_node(*id as u32);
            while let Some(parent_id) = parent {
                if parent_id as u64 == label_id {
                    return Some(index);
                }
                parent = crate::dom::parent_node(parent_id);
            }
            None
        });
        if let Some(index) = candidate {
            if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                eprintln!(
                    "[W3C OS][IME] focusing descendant DOM textarea index={index} from hit={hit_index}"
                );
            }
            self.focus_text_input(index);
        }
    }

    fn dom_hit_is_label(&self, hit_index: usize) -> bool {
        self.dom_mode
            && self
                .native_host_chain(hit_index)
                .iter()
                .copied()
                .any(|id| crate::dom::tag_name(id as u32).eq_ignore_ascii_case("label"))
    }

    fn note_ime_target(&self, idx: usize) {
        let Some(node) = self.paint_artifact.nodes.get(idx) else {
            return;
        };
        let ComponentKind::TextInput { value, secure, .. } = &node.kind else {
            return;
        };
        let role = node
            .style
            .custom_properties()
            .as_ref()
            .and_then(|properties| properties.get("--w3cos-ime"))
            .map(str::to_string)
            .unwrap_or_default();
        let current = self
            .text_input_values
            .get(&idx)
            .cloned()
            .unwrap_or_else(|| value.clone());
        let rect = self
            .hit_nodes
            .iter()
            .find(|hit| hit.index == idx)
            .map(|hit| hit.rect);
        state::note_ime_field(state::ImeFieldNote {
            index: idx,
            value: current,
            role,
            secure: *secure,
            x: rect.map(|rect| rect.x).unwrap_or(0.0),
            y: rect.map(|rect| rect.y).unwrap_or(0.0),
            width: rect.map(|rect| rect.width).unwrap_or(0.0),
            height: rect.map(|rect| rect.height).unwrap_or(0.0),
        });
    }

    fn style_property(&self, idx: usize, name: &str) -> Option<String> {
        self.paint_artifact
            .nodes
            .get(idx)?
            .style
            .custom_properties()
            .as_ref()?
            .get(name)
            .map(str::to_string)
    }

    /// Remember a text field for the shell keyboard, and keep that note while
    /// the pointer is on an IME key so the key can still edit the field.
    fn sync_ime_note(&self, next: Option<usize>) {
        let had = state::current_ime_field().is_some();
        match next {
            Some(idx) if matches!(self.get_kind_at(idx), Some(ComponentKind::TextInput { .. })) => {
                self.note_ime_target(idx);
            }
            Some(idx) if self.style_property(idx, "--w3cos-ime-keep").is_some() => {}
            _ => state::clear_ime_field(),
        }
        if had != state::current_ime_field().is_some() {
            state::mark_dirty();
        }
    }

    fn apply_queued_ime_text(&mut self) {
        let queued = state::take_ime_replacements();
        if queued.is_empty() {
            return;
        }
        let mut restore = None;
        for (index, text) in queued {
            if !matches!(
                self.get_kind_at(index),
                Some(ComponentKind::TextInput { .. })
            ) {
                continue;
            }
            self.apply_native_text_input(index, text, "", "insertReplacementText", false);
            restore = Some(index);
        }
        if let Some(index) = restore {
            let focused_is_text = self.focused_index.is_some_and(|idx| {
                matches!(self.get_kind_at(idx), Some(ComponentKind::TextInput { .. }))
            });
            if !focused_is_text {
                self.focus_text_input(index);
            }
        }
    }

    fn apply_native_text_input(
        &mut self,
        idx: usize,
        value: String,
        data: &str,
        input_type: &str,
        is_composing: bool,
    ) -> bool {
        let chain = self.native_host_chain(idx);
        if self.dom_mode
            && let Some(target) = chain.first().copied()
        {
            let target = target as u32;
            if crate::jsdom::dispatch_native_before_input(target, data, input_type, is_composing) {
                self.rebuild_if_dirty();
                return false;
            }
            self.text_input_values.insert(idx, value.clone());
            crate::jsdom::dispatch_native_input(target, &value, data, input_type, is_composing);
            self.rebuild_if_dirty();
            return true;
        }
        if host_runtime::dispatch_before_input_chain(&chain, data, input_type, is_composing) {
            self.rebuild_if_dirty();
            return false;
        }
        self.text_input_values.insert(idx, value.clone());
        host_runtime::dispatch_input_chain(&chain, value, data, input_type, is_composing);
        self.rebuild_if_dirty();
        true
    }

    fn dispatch_native_composition(&mut self, idx: usize, phase: &str, data: &str) {
        host_runtime::dispatch_composition_chain(&self.native_host_chain(idx), phase, data);
        self.rebuild_if_dirty();
    }

    fn handle_click(&mut self, idx: usize) {
        let allow_default_focus = !self.pointer_down_default_prevented;
        self.pointer_down_default_prevented = false;
        if let Some(hit) = self.hit_nodes.iter().find(|h| h.index == idx) {
            // HTML disabled form controls do not receive browser-generated
            // click activation or focus. Keep their host box in hit testing so
            // ancestors do not accidentally activate, but stop here before
            // dispatching the DOM click chain.
            if dom_host_disabled(self.action_at(hit.index)) {
                crate::uitest::set_click_trace(format!(
                    "disabled control index={idx} chain={:?}",
                    self.native_host_chain(idx)
                ));
                self.repaint_after_interaction();
                return;
            }
            let kind_is_text_input =
                matches!(self.get_kind_at(idx), Some(ComponentKind::TextInput { .. }));
            let kind_is_button =
                matches!(self.get_kind_at(idx), Some(ComponentKind::Button { .. }));

            if kind_is_text_input {
                if allow_default_focus {
                    self.focus_text_input(idx);
                }
                if self.dispatch_native_click_bubble(idx) {
                    self.rebuild_if_dirty();
                }
                return;
            }
            if kind_is_button {
                let action = self.action_at(hit.index).clone();
                let mut draft = state::with_shell_win_draft(
                    &self.root,
                    idx,
                    draft_for_action(&self.root, &self.text_input_values, &action),
                );
                if let Some(key) = self.style_property(idx, "--w3cos-softkey") {
                    draft = key;
                }
                // Focus dispatch can synchronously run React handlers and
                // rebuild the lowered component tree. Preserve the DOM host
                // chain captured by pointer-down so the subsequent click is
                // never retargeted through a now-stale flat-tree index.
                let click_chain = self.native_host_chain(idx);
                // Mobile Safari does not focus a button merely because it was
                // tapped. More importantly, dispatching a synthetic focus here
                // can synchronously remount a React control between touchend
                // and click, leaving the browser-generated click on a detached
                // host. Text controls still take focus in their own branch.
                #[cfg(not(any(target_os = "ios", target_os = "android")))]
                if allow_default_focus {
                    self.set_focused_index(Some(idx));
                }
                let click_prevented = self.dispatch_native_click_chain(&click_chain);
                let submitted = if self.dom_mode && !click_prevented {
                    click_chain.iter().find_map(|target| {
                        crate::jsdom::dispatch_native_submit_for_control(*target as u32)
                    })
                } else {
                    None
                };
                if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                    eprintln!(
                        "[W3C OS][CLICK] button index={idx} prevented={click_prevented} submitted={submitted:?} chain={:?}",
                        click_chain
                    );
                }
                crate::uitest::set_click_trace(format!(
                    "button index={idx} prevented={click_prevented} submitted={submitted:?} chain={:?}",
                    click_chain
                ));
                if !action.is_none() && !matches!(action, EventAction::NativeHost { .. }) {
                    state::execute_action_with_draft(&action, &draft);
                } else if !click_prevented && submitted.is_none() {
                    eprintln!("[W3C OS] Click → Button (no action)");
                }
                let refreshed = state::is_dirty();
                self.rebuild_if_dirty();
                if refreshed && matches!(action, EventAction::Invoke { .. }) {
                    sync_marked_text_inputs(&self.root, &mut self.text_input_values);
                }
                self.apply_queued_ime_text();
                self.repaint_after_interaction();
                return;
            }
            let action = self.action_at(hit.index).clone();
            let draft = state::with_shell_win_draft(
                &self.root,
                idx,
                draft_for_action(&self.root, &self.text_input_values, &action),
            );
            // A browser moves focus away from a text control when the user
            // activates a non-focusable surface. Do this before click
            // dispatch so a click handler can still focus another control.
            // Labels are excluded because pointer-down already delegated
            // focus to their descendant input.
            if allow_default_focus && !self.dom_hit_is_label(idx) {
                self.set_focused_index(None);
            }
            let dispatched_native = self.dispatch_native_click_bubble(idx);
            self.adopt_dom_active_text_input();
            if self.dom_mode {
                self.rebuild_if_dirty();
                self.repaint_after_interaction();
                return;
            }
            let has_legacy_action =
                !action.is_none() && !matches!(action, EventAction::NativeHost { .. });
            if has_legacy_action {
                state::execute_action_with_draft(&action, &draft);
            }
            if dispatched_native || has_legacy_action {
                let refreshed = state::is_dirty();
                self.rebuild_if_dirty();
                if refreshed && matches!(action, EventAction::Invoke { .. }) {
                    sync_marked_text_inputs(&self.root, &mut self.text_input_values);
                }
                self.repaint_after_interaction();
                return;
            }
        }
        self.set_focused_index(None);
        self.repaint_after_interaction();
    }

    fn dispatch_native_click_bubble(&self, idx: usize) -> bool {
        let chain = self.native_host_chain(idx);
        self.dispatch_native_click_chain(&chain)
    }

    fn dispatch_native_click_chain(&self, chain: &[u64]) -> bool {
        if self.dom_mode {
            chain
                .first()
                .is_some_and(|target| crate::jsdom::dispatch_native_click(*target as u32))
        } else {
            host_runtime::dispatch_click_chain(&chain)
        }
    }

    fn native_host_chain(&self, idx: usize) -> Vec<u64> {
        if self.flat_actions.is_empty() {
            let flat = layout::pre_flatten(&self.root);
            if let Some(node) = flat.get(idx)
                && let ComponentKind::SvgDocument {
                    source,
                    event_targets,
                    ..
                } = node.kind
                && let Some((rect, _)) = self
                    .layout_cache
                    .iter()
                    .find(|(_, node_index)| *node_index == idx)
                && rect.width > 0.0
                && rect.height > 0.0
            {
                let (layout_x, layout_y) = self.viewport_to_layout(self.mouse_x, self.mouse_y);
                let content = crate::svg_renderer::content_box(*rect, node.style);
                if content.width <= 0.0 || content.height <= 0.0 {
                    return Vec::new();
                }
                let width = content.width.ceil().max(1.0) as u32;
                let height = content.height.ceil().max(1.0) as u32;
                let raster_x = (layout_x - content.x) * width as f32 / content.width;
                let raster_y = (layout_y - content.y) * height as f32 / content.height;
                if let Some(mut host_ids) = crate::svg_renderer::hit_test_inline(
                    source,
                    width,
                    height,
                    event_targets,
                    raster_x,
                    raster_y,
                ) {
                    let mut current = node.parent;
                    while let Some(index) = current {
                        let Some(ancestor) = flat.get(index) else {
                            break;
                        };
                        if let EventAction::NativeHost { id, .. } = ancestor.on_click {
                            host_ids.push(*id);
                        }
                        current = ancestor.parent;
                    }
                    return host_ids;
                }
            }
            let mut current = Some(idx);
            let mut host_ids = Vec::new();
            while let Some(index) = current {
                let Some(node) = flat.get(index) else {
                    break;
                };
                if let EventAction::NativeHost { id, .. } = node.on_click {
                    host_ids.push(*id);
                }
                current = node.parent;
            }
            return host_ids;
        }
        if let Some(node) = self.paint_artifact.nodes.get(idx)
            && let ComponentKind::SvgDocument {
                source,
                event_targets,
                ..
            } = &node.kind
            && let Some((rect, _)) = self
                .layout_cache
                .iter()
                .find(|(_, node_index)| *node_index == idx)
            && rect.width > 0.0
            && rect.height > 0.0
        {
            let (layout_x, layout_y) = self.viewport_to_layout(self.mouse_x, self.mouse_y);
            let content = crate::svg_renderer::content_box(*rect, node.style.as_style());
            if content.width <= 0.0 || content.height <= 0.0 {
                return Vec::new();
            }
            let width = content.width.ceil().max(1.0) as u32;
            let height = content.height.ceil().max(1.0) as u32;
            let raster_x = (layout_x - content.x) * width as f32 / content.width;
            let raster_y = (layout_y - content.y) * height as f32 / content.height;
            if let Some(mut host_ids) = crate::svg_renderer::hit_test_inline(
                source,
                width,
                height,
                event_targets,
                raster_x,
                raster_y,
            ) {
                let mut current = node.parent;
                while let Some(index) = current {
                    if let Some(EventAction::NativeHost { id, .. }) = self.flat_action(index) {
                        host_ids.push(*id);
                    }
                    current = self.flat_parents.get(index).copied().flatten();
                }
                return host_ids;
            }
        }

        let mut current = Some(idx);
        let mut host_ids = Vec::new();
        while let Some(index) = current {
            if let Some(EventAction::NativeHost { id, .. }) = self.flat_action(index) {
                host_ids.push(*id);
            }
            current = self.flat_parents.get(index).copied().flatten().or_else(|| {
                self.paint_artifact
                    .nodes
                    .get(index)
                    .and_then(|node| node.parent)
            });
        }
        host_ids
    }

    fn native_host_index(&self, host_id: u64) -> Option<usize> {
        self.hit_nodes
            .iter()
            .rev()
            .find(|hit| {
                matches!(
                    self.action_at(hit.index),
                    EventAction::NativeHost { id, .. } if *id == host_id
                )
            })
            .map(|hit| hit.index)
            .or_else(|| {
                self.flat_actions.iter().rposition(
                    |action| matches!(action, EventAction::NativeHost { id, .. } if *id == host_id),
                )
            })
    }

    fn set_focused_index(&mut self, next: Option<usize>) {
        if self.focused_index == next {
            return;
        }
        if let Some(previous) = self.focused_index {
            if self
                .text_composition
                .as_ref()
                .is_some_and(|composition| composition.index == previous)
            {
                let data = self
                    .text_composition
                    .take()
                    .map(|composition| composition.data)
                    .unwrap_or_default();
                self.dispatch_native_composition(previous, "end", &data);
            }
            let chain = self.native_host_chain(previous);
            if self.dom_mode {
                if let Some(target) = chain.first() {
                    crate::jsdom::dispatch_native_focus(*target as u32, false);
                }
            } else {
                host_runtime::dispatch_focus_chain(&chain, false);
            }
        }
        self.focused_index = next;
        self.sync_ime_note(next);
        crate::uitest::set_focused_index(next);
        #[cfg(target_os = "ios")]
        if let Some(current) = next {
            let initial_value =
                self.text_input_values.get(&current).cloned().or_else(|| {
                    match self.get_kind_at(current) {
                        Some(ComponentKind::TextInput { value, .. }) => Some(value.clone()),
                        _ => None,
                    }
                });
            if let Some(initial_value) = initial_value
                && let Some(window) = self.get_window()
            {
                // UIKit intentionally reuses one hidden UITextField for all DOM
                // controls. It can remain first responder while focus moves, so
                // ensure_text_input_first_responder() will not replace its text.
                // Seed the newly focused control before polling native edits.
                crate::ios_input::set_text_input_value(window, &initial_value);
            }
        }
        self.sync_soft_keyboard();
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        if let Some(window) = self.get_window() {
            let text_input = next.is_some_and(|index| {
                matches!(
                    self.get_kind_at(index),
                    Some(ComponentKind::TextInput { .. })
                )
            });
            if text_input {
                self.claim_desktop_text_focus(window);
            } else {
                window.set_ime_allowed(false);
            }
        }
        if let Some(current) = next {
            let chain = self.native_host_chain(current);
            if self.dom_mode {
                if let Some(target) = chain.first() {
                    crate::jsdom::dispatch_native_focus(*target as u32, true);
                }
            } else {
                host_runtime::dispatch_focus_chain(&chain, true);
            }
        }
        self.rebuild_if_dirty();
        self.needs_layout = true;
    }

    fn repaint_after_interaction(&mut self) {
        self.repaint_mode = RepaintMode::Full;
        self.request_repaint();
    }

    fn get_kind_at(&self, idx: usize) -> Option<&ComponentKind> {
        get_kind_recursive(&self.root, idx, &mut 0)
    }

    fn request_repaint(&self) {
        if let Some(window) = self.get_window() {
            window.request_redraw();
        }
    }

    fn focus_next(&mut self, backward: bool) {
        if self.focusable_indices.is_empty() {
            return;
        }
        let current_pos = self
            .focused_index
            .and_then(|idx| self.focusable_indices.iter().position(|&i| i == idx));
        let next_pos = match (current_pos, backward) {
            (None, false) => Some(0),
            (None, true) => Some(self.focusable_indices.len().saturating_sub(1)),
            (Some(p), false) => {
                if p + 1 < self.focusable_indices.len() {
                    Some(p + 1)
                } else {
                    Some(0)
                }
            }
            (Some(p), true) => {
                if p > 0 {
                    Some(p - 1)
                } else {
                    Some(self.focusable_indices.len().saturating_sub(1))
                }
            }
        };
        if let Some(pos) = next_pos {
            self.set_focused_index(Some(self.focusable_indices[pos]));
        }
    }

    fn apply_requested_focus(&mut self) {
        let Some(label) = state::take_focus_label() else {
            return;
        };
        let found = self.focusable_indices.iter().copied().find(|index| {
            matches!(
                self.get_kind_at(*index),
                Some(ComponentKind::Button { label: current }) if current == &label
            )
        });
        if let Some(index) = found {
            self.set_focused_index(Some(index));
        }
    }

    fn focus_input_placeholder(&mut self, placeholder: &str) {
        self.ensure_layout();
        let found = self.focusable_indices.iter().copied().find(|index| {
            matches!(
                self.get_kind_at(*index),
                Some(ComponentKind::TextInput {
                    placeholder: current,
                    ..
                }) if current == placeholder
            )
        });
        if let Some(index) = found {
            self.set_focused_index(Some(index));
        }
    }

    #[cfg(feature = "ai-bridge")]
    fn poll_ai_bridge(&mut self) {
        state::run_agent_poll_hook();
        if state::is_dirty() {
            self.rebuild_if_dirty();
            self.request_repaint();
        }
        if self.ai_bridge_handle.is_none() {
            return;
        }
        // Bounds and pixels are copied here, while answering a bridge request,
        // not while rasterizing. Markers are drawn later inside the bridge.
        let (layout, pixels) = w3cos_ai_bridge::server::take_bridge_prep();
        if layout {
            self.publish_layout_marks();
        }
        if pixels {
            self.copy_retained_framebuffer();
        }

        // Component shells such as w3cos-shell are not in DOM mode. The
        // listener still has to drain the queue: permission checks run here,
        // and skipping the poll leaves clients blocked until the 5s timeout.
        if let Some(handle) = &self.ai_bridge_handle {
            crate::dom::with_document_mut(|doc| {
                handle.poll_and_respond(doc);
            });
        }
        for node_id in crate::frame_cache::take_layout_clicks() {
            self.handle_click(node_id as usize);
        }
        if crate::frame_cache::screenshot_request_pending() {
            self.request_repaint();
        }
    }

    #[cfg(feature = "ai-bridge")]
    fn publish_layout_marks(&self) {
        let mut marks = Vec::new();
        let mut index = 1u32;
        for hit in &self.hit_nodes {
            if !hit.is_interactive || hit.rect.width <= 0.0 || hit.rect.height <= 0.0 {
                continue;
            }
            let (role, name) = match self.get_kind_at(hit.index) {
                Some(ComponentKind::Button { label }) => ("button", label.clone()),
                Some(ComponentKind::TextInput {
                    placeholder, value, ..
                }) => {
                    let name = if placeholder.is_empty() {
                        value.clone()
                    } else {
                        placeholder.clone()
                    };
                    ("textbox", name)
                }
                _ => ("generic", String::new()),
            };
            let scale = self.scale_factor as f32;
            marks.push(crate::frame_cache::LayoutMark {
                index,
                node_id: hit.index as u32,
                role: role.to_string(),
                name,
                bounds: [
                    hit.rect.x * scale,
                    hit.rect.y * scale,
                    hit.rect.width * scale,
                    hit.rect.height * scale,
                ],
            });
            index += 1;
        }
        crate::frame_cache::store_layout_marks(marks);
    }

    #[cfg(feature = "ai-bridge")]
    fn copy_retained_framebuffer(&self) {
        #[cfg(feature = "cpu-render")]
        if let Some(pixmap) = self.cpu.as_ref().and_then(|cpu| cpu.framebuffer.as_ref()) {
            crate::frame_cache::store_from_slice(pixmap.width(), pixmap.height(), pixmap.data());
            return;
        }
        crate::frame_cache::request_screenshot();
    }

    #[cfg(feature = "devtools")]
    fn poll_devtools(&mut self) {
        use crate::devtools::server::{DevToolsToMain, DomSnapshot, SerializedDocument};

        let handle = match &self.devtools_handle {
            Some(h) => h,
            None => return,
        };

        for msg in handle.poll_messages() {
            match msg {
                DevToolsToMain::RequestSnapshot => {
                    let serialized_doc = if self.dom_mode {
                        crate::dom::with_document(|doc| SerializedDocument::from_document(doc))
                    } else {
                        let mut nodes = Vec::new();
                        Self::serialize_component_tree(&self.root, None, &mut nodes);
                        SerializedDocument { nodes }
                    };
                    let snapshot = DomSnapshot {
                        serialized_doc,
                        layout_rects: self.layout_cache.clone(),
                    };
                    handle.send_snapshot(snapshot);
                }
                DevToolsToMain::HighlightNode(node_id) => {
                    self.devtools_highlight = node_id;
                    self.request_repaint();
                }
            }
        }
    }

    #[cfg(feature = "devtools")]
    fn serialize_component_tree(
        comp: &Component,
        parent_id: Option<u32>,
        nodes: &mut Vec<crate::devtools::server::SerializedNode>,
    ) {
        use crate::devtools::server::SerializedNode;

        let my_id = nodes.len() as u32;

        let (tag, text, attrs) = match &comp.kind {
            ComponentKind::Root | ComponentKind::Column | ComponentKind::VirtualList { .. } => {
                ("div", None, vec![])
            }
            ComponentKind::Row => ("div", None, vec![]),
            ComponentKind::Box => ("div", None, vec![]),
            ComponentKind::Text { content } => ("#text", Some(content.clone()), vec![]),
            ComponentKind::Button { label } => ("button", Some(label.clone()), vec![]),
            ComponentKind::Image { src } => ("img", None, vec![("src".to_string(), src.clone())]),
            ComponentKind::TextInput {
                value,
                placeholder,
                secure,
            } => (
                "input",
                Some(if *secure {
                    "•".repeat(value.chars().count())
                } else {
                    value.clone()
                }),
                vec![
                    ("placeholder".to_string(), placeholder.clone()),
                    (
                        "type".to_string(),
                        if *secure { "password" } else { "text" }.to_string(),
                    ),
                ],
            ),
            ComponentKind::Canvas { width, height } => (
                "canvas",
                None,
                vec![
                    ("width".to_string(), width.to_string()),
                    ("height".to_string(), height.to_string()),
                ],
            ),
            ComponentKind::SvgPath { .. } => ("path", None, vec![]),
            ComponentKind::SvgDocument { width, height, .. } => (
                "svg",
                None,
                vec![
                    ("width".to_string(), width.to_string()),
                    ("height".to_string(), height.to_string()),
                ],
            ),
        };

        let node_type = if tag == "#text" { 3u8 } else { 1u8 };
        if my_id == 0 {
            // Root node is the document node
            nodes.push(SerializedNode {
                id: 0,
                node_type: 9,
                tag: "#document".to_string(),
                text_content: None,
                parent: None,
                children: vec![1],
                attributes: vec![],
                class_list: vec![],
                style: w3cos_std::style::Style::default(),
            });

            nodes.push(SerializedNode {
                id: 1,
                node_type: 1,
                tag: "body".to_string(),
                text_content: None,
                parent: Some(0),
                children: vec![],
                attributes: vec![],
                class_list: vec![],
                style: comp.style.clone(),
            });

            let body_idx = 1u32;
            let mut child_ids = Vec::new();
            for child in &comp.children {
                let child_id = nodes.len() as u32;
                child_ids.push(child_id);
                Self::serialize_component_tree(child, Some(body_idx), nodes);
            }
            nodes[1].children = child_ids;
            return;
        }

        nodes.push(SerializedNode {
            id: my_id,
            node_type,
            tag: tag.to_string(),
            text_content: text,
            parent: parent_id,
            children: vec![],
            attributes: attrs,
            class_list: vec![],
            style: comp.style.clone(),
        });

        let mut child_ids = Vec::new();
        for child in &comp.children {
            let child_id = nodes.len() as u32;
            child_ids.push(child_id);
            Self::serialize_component_tree(child, Some(my_id), nodes);
        }
        nodes[my_id as usize].children = child_ids;
    }

    #[cfg(feature = "gpu")]
    fn try_init_gpu(&mut self, event_loop: &ActiveEventLoop) -> bool {
        if matches!(self.gpu_state, GpuState::Active { .. }) {
            return true;
        }
        let window = match &self.gpu_state {
            GpuState::Suspended(cached) => cached.clone().unwrap_or_else(|| {
                let attrs = default_window_attributes();
                Arc::new(event_loop.create_window(attrs).unwrap())
            }),
            GpuState::Active { .. } => return true,
        };

        self.scale_factor = window.scale_factor();
        let size = window_backing_size(&window);
        self.ensure_gpu_runtime();

        let surface = match pollster::block_on(
            self.render_cx
                .as_mut()
                .expect("GPU context")
                .create_surface(
                    window.clone(),
                    size.width.max(1),
                    size.height.max(1),
                    wgpu::PresentMode::AutoVsync,
                ),
        ) {
            Ok(surface) => surface,
            Err(error) => {
                eprintln!("[W3C OS] GPU surface initialization failed: {error}");
                return false;
            }
        };

        while self.renderers.len() <= surface.dev_id {
            self.renderers.push(None);
        }
        if self.renderers[surface.dev_id].is_none() {
            let dev = &self.render_cx.as_ref().expect("GPU context").devices[surface.dev_id];
            let downlevel = dev.adapter().get_downlevel_capabilities();
            if !downlevel
                .flags
                .contains(wgpu::DownlevelFlags::INDIRECT_EXECUTION)
            {
                eprintln!("[W3C OS] GPU adapter lacks indirect execution; using CPU renderer");
                return false;
            }
            let init_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                Renderer::new(
                    &dev.device,
                    RendererOptions {
                        antialiasing_support: [gpu_aa_config()].into_iter().collect(),
                        ..RendererOptions::default()
                    },
                )
            }));
            match init_result {
                Ok(Ok(renderer)) => self.renderers[surface.dev_id] = Some(renderer),
                Ok(Err(error)) => {
                    eprintln!("[W3C OS] GPU renderer initialization failed: {error}");
                    return false;
                }
                Err(_) => {
                    eprintln!("[W3C OS] GPU renderer initialization panicked; using CPU renderer");
                    return false;
                }
            }
        }

        self.gpu_state = GpuState::Active { surface, window };
        self.needs_layout = true;
        true
    }

    #[cfg(not(feature = "gpu"))]
    fn try_init_gpu(&mut self, _event_loop: &ActiveEventLoop) -> bool {
        false
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn count_virtual_lists(component: &Component) -> usize {
    usize::from(matches!(component.kind, ComponentKind::VirtualList { .. }))
        + component
            .children
            .iter()
            .map(count_virtual_lists)
            .sum::<usize>()
}

fn nth_virtual_list_mut(component: &mut Component, target: usize) -> Option<&mut Component> {
    fn visit<'a>(
        component: &'a mut Component,
        target: usize,
        cursor: &mut usize,
    ) -> Option<&'a mut Component> {
        if matches!(component.kind, ComponentKind::VirtualList { .. }) {
            if *cursor == target {
                return Some(component);
            }
            *cursor += 1;
        }
        for child in &mut component.children {
            if let Some(found) = visit(child, target, cursor) {
                return Some(found);
            }
        }
        None
    }
    visit(component, target, &mut 0)
}

fn virtual_spacer(height: f32) -> Component {
    let mut style = w3cos_std::style::Style::default();
    style.height = Dimension::Px(height.max(0.0));
    style.set_flex_shrink(0.0);
    Component::boxed(style, vec![])
}

fn build_stable_index_remap(
    old_flat: &[layout::FlatNodeInfo<'_>],
    new_flat: &[layout::FlatNodeInfo<'_>],
) -> HashMap<usize, usize> {
    let new_indices: HashMap<u64, usize> = new_flat
        .iter()
        .enumerate()
        .map(|(index, node)| (node.stable_id, index))
        .collect();
    old_flat
        .iter()
        .enumerate()
        .filter_map(|(old_index, node)| {
            new_indices
                .get(&node.stable_id)
                .copied()
                .map(|new_index| (old_index, new_index))
        })
        .collect()
}

fn remap_indexed_map<T>(values: &mut HashMap<usize, T>, remap: &HashMap<usize, usize>) {
    *values = std::mem::take(values)
        .into_iter()
        .filter_map(|(old_index, value)| {
            remap
                .get(&old_index)
                .copied()
                .map(|new_index| (new_index, value))
        })
        .collect();
}

fn remap_indexed_set(values: &mut HashSet<usize>, remap: &HashMap<usize, usize>) {
    *values = std::mem::take(values)
        .into_iter()
        .filter_map(|old_index| remap.get(&old_index).copied())
        .collect();
}

fn sync_virtual_scroll_offsets(
    virtual_scroll_indices: &HashMap<usize, usize>,
    virtual_lists: &HashMap<usize, ComponentVirtualList>,
    scroll_offsets: &mut HashMap<usize, (f32, f32)>,
) {
    for (&scroll_index, &ordinal) in virtual_scroll_indices {
        let Some(host) = virtual_lists.get(&ordinal) else {
            continue;
        };
        let x = scroll_offsets
            .get(&scroll_index)
            .map(|(x, _)| *x)
            .unwrap_or(0.0);
        scroll_offsets.insert(scroll_index, (x, host.scroll_offset));
    }
}

fn virtual_item_from_template(template: &Component, index: usize) -> Component {
    let mut item = template.clone();
    replace_virtual_index(&mut item, index);
    item
}

fn measure_virtual_list_rows(
    flat: &[layout::FlatNodeInfo<'_>],
    layout_cache: &[(LayoutRect, usize)],
    virtual_scroll_indices: &HashMap<usize, usize>,
    virtual_lists: &mut HashMap<usize, ComponentVirtualList>,
    scroll_offsets: &mut HashMap<usize, (f32, f32)>,
) -> (bool, Vec<(usize, f32)>) {
    let rects: HashMap<usize, LayoutRect> = layout_cache
        .iter()
        .map(|(rect, index)| (*index, *rect))
        .collect();
    let mut changed = false;
    let mut anchor_corrections = Vec::new();
    for (&root_index, &ordinal) in virtual_scroll_indices {
        let Some(host) = virtual_lists.get_mut(&ordinal) else {
            continue;
        };
        let direct_children: Vec<usize> = flat
            .iter()
            .enumerate()
            .filter_map(|(index, node)| (node.parent == Some(root_index)).then_some(index))
            .collect();
        if direct_children.len() < 2 {
            continue;
        }
        let logical_indices: Vec<usize> = host.engine.mounted().map(|item| item.index).collect();
        let before_total = host.engine.total_extent();
        let mut anchor_correction = 0.0;
        for (&node_index, logical_index) in direct_children[1..direct_children.len() - 1]
            .iter()
            .zip(logical_indices)
        {
            if let Some(rect) = rects.get(&node_index) {
                anchor_correction += host.engine.measure(logical_index, rect.height);
            }
        }
        changed |= (host.engine.total_extent() - before_total).abs() > 0.01;
        if anchor_correction.abs() > 0.01 {
            host.scroll_offset = (host.scroll_offset + anchor_correction).max(0.0);
            let (x, y) = scroll_offsets
                .get(&root_index)
                .copied()
                .unwrap_or((0.0, 0.0));
            scroll_offsets.insert(root_index, (x, (y + anchor_correction).max(0.0)));
            anchor_corrections.push((root_index, anchor_correction));
        }
    }
    (changed, anchor_corrections)
}

fn replace_virtual_index(component: &mut Component, index: usize) {
    let replacement = index.to_string();
    match &mut component.kind {
        ComponentKind::Text { content } => *content = content.replace("{index}", &replacement),
        ComponentKind::Button { label } => *label = label.replace("{index}", &replacement),
        ComponentKind::TextInput {
            value, placeholder, ..
        } => {
            *value = value.replace("{index}", &replacement);
            *placeholder = placeholder.replace("{index}", &replacement);
        }
        _ => {}
    }
    for child in &mut component.children {
        replace_virtual_index(child, index);
    }
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let t = t.clamp(0.0, 1.0);
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

fn paint_nodes_as_flat<'a>(
    nodes: &'a [PaintNode],
    dummy_action: &'a EventAction,
) -> Vec<layout::FlatNodeInfo<'a>> {
    let mut flat: Vec<layout::FlatNodeInfo<'a>> = nodes
        .iter()
        .filter(|node| !node.is_paint_only())
        .map(|node| layout::FlatNodeInfo {
            component: None,
            stable_id: 0,
            kind: &node.kind,
            style: node.style.as_style(),
            on_click: dummy_action,
            sticky_counter_signal: node.sticky_counter_signal,
            parent: node.parent,
            subtree_end: 0,
            source_run: node.text_source_run(),
        })
        .collect();
    // Paint-only filtering does not keep preorder ranges; scans stay
    // bounded by the whole list here.
    let len = flat.len();
    for node in &mut flat {
        node.subtree_end = len;
    }
    flat
}

#[cfg(test)]
#[test]
fn retained_layout_excludes_video_controls_paint_children() {
    use w3cos_std::style::Style;
    let nodes = vec![
        PaintNode {
            kind: ComponentKind::Root,
            style: Style::default().into(),
            parent: None,
            sticky_counter_signal: None,
            source_run: None,
        },
        PaintNode {
            kind: ComponentKind::Box,
            style: {
                let mut __style = Style::default();
                __style.set_custom_properties(Some(w3cos_std::style::CustomProperties::from_iter(
                    [("--w3cos-internal-video-controls".into(), "no-source".into())],
                )));
                __style
            }
            .into(),
            parent: Some(0),
            sticky_counter_signal: None,
            source_run: None,
        },
        PaintNode {
            kind: ComponentKind::Box,
            style: Style::default().into(),
            parent: Some(0),
            sticky_counter_signal: None,
            source_run: None,
        },
    ];
    let rect = LayoutRect {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
    };
    let artifact = PaintArtifact::build(nodes, &[(rect, 0), (rect, 1), (rect, 2)], 1);
    assert_eq!(artifact.nodes.len(), 4);
    let action = EventAction::None;
    let flat = paint_nodes_as_flat(&artifact.nodes, &action);
    assert_eq!(
        flat.len(),
        3,
        "UA paint children must never enter layout reuse"
    );
    assert_eq!(flat[2].parent, Some(0));
    assert!(
        std::ptr::eq(flat[2].style, artifact.nodes[2].style.as_style()),
        "source indices must remain stable"
    );
}

trait PaintNodeView {
    fn paint_style(&self) -> &w3cos_std::style::Style;
    fn paint_parent(&self) -> Option<usize>;
}

impl PaintNodeView for layout::FlatNodeInfo<'_> {
    fn paint_style(&self) -> &w3cos_std::style::Style {
        self.style
    }

    fn paint_parent(&self) -> Option<usize> {
        self.parent
    }
}

impl PaintNodeView for PaintNode {
    fn paint_style(&self) -> &w3cos_std::style::Style {
        self.style.as_style()
    }

    fn paint_parent(&self) -> Option<usize> {
        self.parent
    }
}

fn animated_style_overrides<T: PaintNodeView>(
    flat: &[T],
    animations: &[ActiveAnimation],
    now: Instant,
) -> HashMap<usize, w3cos_std::style::Style> {
    let mut overrides = HashMap::new();
    let mut subtree_translations = Vec::new();

    for animation in animations {
        let idx = animation.node_index();
        if idx >= flat.len() {
            continue;
        }
        let eased = animation.eased_progress(now);
        let entry = overrides
            .entry(idx)
            .or_insert_with(|| flat[idx].paint_style().clone());
        match animation {
            ActiveAnimation::LayoutHeight { .. } => {}
            ActiveAnimation::Opacity { from, to, .. } => {
                entry.opacity = *from + eased * (to - from);
            }
            ActiveAnimation::Background { from, to, .. } => {
                entry.background = Color::rgba(
                    lerp_u8(from.r, to.r, eased),
                    lerp_u8(from.g, to.g, eased),
                    lerp_u8(from.b, to.b, eased),
                    lerp_u8(from.a, to.a, eased),
                );
            }
            ActiveAnimation::Transform { from, to, .. } => {
                let sampled = lerp_transform(*from, *to, eased);
                entry.set_transform(sampled);
                subtree_translations.push((
                    idx,
                    sampled.translate_x - flat[idx].paint_style().transform().translate_x,
                    sampled.translate_y - flat[idx].paint_style().transform().translate_y,
                ));
            }
        }
    }

    // Flat nodes are depth-first. Once the ancestor chain no longer reaches
    // the animated node, its contiguous subtree has ended.
    for (ancestor, dx, dy) in subtree_translations {
        for idx in (ancestor + 1)..flat.len() {
            let mut parent = flat[idx].paint_parent();
            let mut belongs_to_subtree = false;
            while let Some(parent_idx) = parent {
                if parent_idx == ancestor {
                    belongs_to_subtree = true;
                    break;
                }
                parent = flat[parent_idx].paint_parent();
            }
            if !belongs_to_subtree {
                break;
            }
            let entry = overrides
                .entry(idx)
                .or_insert_with(|| flat[idx].paint_style().clone());
            entry.transform_mut().translate_x += dx;
            entry.transform_mut().translate_y += dy;
        }
    }

    overrides
}

fn get_kind_recursive<'a>(
    comp: &'a Component,
    target: usize,
    counter: &mut usize,
) -> Option<&'a ComponentKind> {
    let my_idx = *counter;
    *counter += 1;
    if my_idx == target {
        return Some(&comp.kind);
    }
    for child in &comp.children {
        if let Some(k) = get_kind_recursive(child, target, counter) {
            return Some(k);
        }
    }
    None
}

/// `hit.index` is the flatten index assigned while building `hit_nodes`.
fn uitest_kind_at<'a>(
    flat: &'a [layout::FlatNodeInfo<'a>],
    index: usize,
) -> Option<&'a ComponentKind> {
    flat.get(index).map(|node| node.kind)
}

/// First-match index → rect table. Later duplicates keep the first layout box,
/// matching `layout_cache.iter().find_map(...)`.
fn first_layout_rects_by_index(
    layout_cache: &[(LayoutRect, usize)],
    flat_len: usize,
) -> Vec<Option<LayoutRect>> {
    let mut rects = vec![None; flat_len];
    for &(rect, index) in layout_cache {
        if let Some(slot) = rects.get_mut(index)
            && slot.is_none()
        {
            *slot = Some(rect);
        }
    }
    rects
}

fn missing_uitest_image_rect() -> LayoutRect {
    LayoutRect {
        x: -1.0,
        y: -1.0,
        width: 0.0,
        height: 0.0,
    }
}

fn cursor_moved_needs_layout(first_frame_presented: bool) -> bool {
    first_frame_presented
}

fn node_intersects_paint_cull(
    idx: usize,
    rect: LayoutRect,
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    viewport_w: f32,
    viewport_h: f32,
    overscan: f32,
) -> bool {
    let (paint_rect, clip) = match scroll_info.get(idx).copied().flatten() {
        Some((sx, sy, clip)) => (
            LayoutRect {
                x: rect.x - sx,
                y: rect.y - sy,
                width: rect.width,
                height: rect.height,
            },
            Some(clip),
        ),
        None => (rect, None),
    };
    let intersects = |a: LayoutRect, b: LayoutRect| {
        a.width > 0.0
            && a.height > 0.0
            && b.width > 0.0
            && b.height > 0.0
            && a.x < b.x + b.width
            && a.x + a.width > b.x
            && a.y < b.y + b.height
            && a.y + a.height > b.y
    };
    let viewport = LayoutRect {
        x: -overscan,
        y: -overscan,
        width: viewport_w + overscan * 2.0,
        height: viewport_h + overscan * 2.0,
    };
    if !intersects(paint_rect, viewport) {
        return false;
    }
    clip.is_none_or(|clip| {
        intersects(
            paint_rect,
            LayoutRect {
                x: clip.x - overscan,
                y: clip.y - overscan,
                width: clip.width + overscan * 2.0,
                height: clip.height + overscan * 2.0,
            },
        )
    })
}

fn build_sticky_marker_index(
    flat: &[layout::FlatNodeInfo<'_>],
    layout_cache: &[(LayoutRect, usize)],
    scroll_ancestor: &[Option<usize>],
) -> HashMap<usize, HashMap<usize, Vec<f32>>> {
    let mut index: HashMap<usize, HashMap<usize, Vec<f32>>> = HashMap::new();
    for &(rect, idx) in layout_cache {
        let Some(signal) = flat.get(idx).and_then(|node| node.sticky_counter_signal) else {
            continue;
        };
        let Some(scroll_idx) = scroll_ancestor.get(idx).copied().flatten() else {
            continue;
        };
        index
            .entry(scroll_idx)
            .or_default()
            .entry(signal)
            .or_default()
            .push(rect.y);
    }
    for signals in index.values_mut() {
        for positions in signals.values_mut() {
            positions.sort_by(f32::total_cmp);
        }
    }
    index
}

fn sticky_marker_counts(
    index: &HashMap<usize, HashMap<usize, Vec<f32>>>,
    scroll_idx: usize,
    threshold_y: f32,
    scroll_y: f32,
) -> HashMap<usize, usize> {
    let Some(signals) = index.get(&scroll_idx) else {
        return HashMap::new();
    };
    let crossing_y = threshold_y + scroll_y;
    let mut counts = HashMap::with_capacity(signals.len());
    for (&signal, positions) in signals {
        counts.insert(
            signal,
            positions.partition_point(|position| *position <= crossing_y),
        );
    }
    counts
}

fn topmost_scroll_node_at(
    x: f32,
    y: f32,
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    scroll_info: &[Option<(f32, f32, LayoutRect)>],
    paint_z: &[i32],
    overlay_blockers: &[(usize, LayoutRect)],
) -> Option<usize> {
    let candidate = scrollable
        .iter()
        .filter_map(|(idx, rect, _)| {
            let (visual_rect, clip) = match scroll_info.get(*idx).copied().flatten() {
                Some((sx, sy, clip)) => (
                    LayoutRect {
                        x: rect.x - sx,
                        y: rect.y - sy,
                        ..*rect
                    },
                    Some(clip),
                ),
                None => (*rect, None),
            };
            let inside_rect = x >= visual_rect.x
                && x <= visual_rect.x + visual_rect.width
                && y >= visual_rect.y
                && y <= visual_rect.y + visual_rect.height;
            let inside_clip = clip.is_none_or(|clip| {
                x >= clip.x && x <= clip.x + clip.width && y >= clip.y && y <= clip.y + clip.height
            });
            (inside_rect && inside_clip).then_some((paint_z.get(*idx).copied().unwrap_or(0), *idx))
        })
        .max()
        .map(|(z, idx)| (z, idx));
    let candidate_z = candidate.map(|(z, _)| z).unwrap_or(i32::MIN);
    let blocked = overlay_blockers.iter().any(|(idx, rect)| {
        paint_z.get(*idx).copied().unwrap_or_default() > candidate_z
            && x >= rect.x
            && x <= rect.x + rect.width
            && y >= rect.y
            && y <= rect.y + rect.height
    });
    (!blocked).then(|| candidate.map(|(_, idx)| idx)).flatten()
}

fn host_indices_from_actions(actions: &[EventAction]) -> HashMap<u64, usize> {
    actions
        .iter()
        .enumerate()
        .filter_map(|(index, action)| match action {
            EventAction::NativeHost { id, .. } => Some((*id, index)),
            _ => None,
        })
        .collect()
}

/// Clip rects by box index, read-only once built. Few entries are a sorted
/// list; many entries add a dense box-index table pointing into that list.
/// Duplicate box indices keep the last rect, as collecting into a
/// HashMap did.
#[derive(Debug, Default, Clone)]
struct ScrollClipRects {
    entries: Vec<(usize, LayoutRect)>,
    /// Box index -> position in entries (u32::MAX: none). Empty when the
    /// list is small or the box indices are too sparse for a dense table.
    dense: Vec<u32>,
}

const SCROLL_CLIP_SMALL: usize = 8;
const SCROLL_CLIP_MAX_DENSE: usize = 1 << 22;

impl ScrollClipRects {
    fn from_entries(entries: impl IntoIterator<Item = (usize, LayoutRect)>) -> Self {
        let mut entries: Vec<(usize, LayoutRect)> = entries.into_iter().collect();
        if entries.windows(2).any(|pair| pair[0].0 > pair[1].0) {
            // Stable: among equal box indices the later input stays later.
            entries.sort_by_key(|entry| entry.0);
        }
        let mut out = 0usize;
        for i in 0..entries.len() {
            if out > 0 && entries[out - 1].0 == entries[i].0 {
                entries[out - 1] = entries[i];
            } else {
                entries[out] = entries[i];
                out += 1;
            }
        }
        entries.truncate(out);
        let mut dense = Vec::new();
        if entries.len() > SCROLL_CLIP_SMALL && entries.len() < u32::MAX as usize {
            let max = entries[entries.len() - 1].0;
            if max < SCROLL_CLIP_MAX_DENSE && max + 1 <= entries.len().saturating_mul(4096) {
                dense = vec![u32::MAX; max + 1];
                for (at, &(index, _)) in entries.iter().enumerate() {
                    dense[index] = at as u32;
                }
            }
        }
        Self { entries, dense }
    }

    /// Position of index in this lookup's entry list.
    #[inline]
    fn find(&self, index: usize) -> Option<usize> {
        if !self.dense.is_empty() {
            let at = *self.dense.get(index)?;
            (at != u32::MAX).then_some(at as usize)
        } else if self.entries.len() <= SCROLL_CLIP_SMALL {
            self.entries.iter().position(|entry| entry.0 == index)
        } else {
            self.entries
                .binary_search_by_key(&index, |entry| entry.0)
                .ok()
        }
    }

    #[inline]
    fn get(&self, index: &usize) -> Option<&LayoutRect> {
        self.find(*index).map(|at| &self.entries[at].1)
    }

    #[inline]
    fn contains_key(&self, index: &usize) -> bool {
        self.find(*index).is_some()
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

impl FromIterator<(usize, LayoutRect)> for ScrollClipRects {
    fn from_iter<I: IntoIterator<Item = (usize, LayoutRect)>>(iter: I) -> Self {
        Self::from_entries(iter)
    }
}

type SharedScrollClipRects = (
    std::sync::Arc<ScrollClipRects>,
    std::sync::Arc<ScrollClipRects>,
);

/// Per-scroller clip rects and membership, rebuilt on layout like Blink's
/// `ScrollTree`. Scroll frames reuse the clips and only apply live offsets.
struct ScrollTreeClips {
    node_len: usize,
    scrollable: Vec<(usize, LayoutRect)>,
    clip_only: Vec<(usize, LayoutRect)>,
    scrollable_rect: std::sync::Arc<ScrollClipRects>,
    clip_only_rect: std::sync::Arc<ScrollClipRects>,
}

thread_local! {
    static SCROLL_TREE_CLIPS: std::cell::RefCell<Option<ScrollTreeClips>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn publish_scroll_tree_clips<T: PaintNodeView>(
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    clip_only: &[(usize, LayoutRect)],
    flat: &[T],
) {
    let scrollable_rect = scrollable
        .iter()
        .map(|(i, r, _)| {
            (
                *i,
                flat.get(*i).map_or(*r, |node| {
                    crate::paint_artifact::overflow_clip_rect(node.paint_style(), *r)
                }),
            )
        })
        .collect();
    let clip_only_rect = clip_only
        .iter()
        .map(|(i, r)| {
            (
                *i,
                flat.get(*i).map_or(*r, |node| {
                    crate::paint_artifact::overflow_clip_rect(node.paint_style(), *r)
                }),
            )
        })
        .collect();
    let scrollable_rect = std::sync::Arc::new(scrollable_rect);
    let clip_only_rect = std::sync::Arc::new(clip_only_rect);
    SCROLL_TREE_CLIPS.with(|slot| {
        *slot.borrow_mut() = Some(ScrollTreeClips {
            node_len: scroll_ancestor.len(),
            scrollable: scrollable
                .iter()
                .map(|(index, rect, _)| (*index, *rect))
                .collect(),
            clip_only: clip_only.to_vec(),
            scrollable_rect,
            clip_only_rect,
        });
    });
}

fn cached_scroll_tree_clips(
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    clip_only: &[(usize, LayoutRect)],
) -> Option<SharedScrollClipRects> {
    SCROLL_TREE_CLIPS.with(|slot| {
        let cache = slot.borrow();
        let cache = cache.as_ref()?;
        let same_scrollable = cache.scrollable.len() == scrollable.len()
            && cache
                .scrollable
                .iter()
                .zip(scrollable)
                .all(|(kept, now)| kept.0 == now.0 && kept.1 == now.1);
        (cache.node_len == scroll_ancestor.len() && same_scrollable && cache.clip_only == clip_only)
            .then(|| {
                (
                    std::sync::Arc::clone(&cache.scrollable_rect),
                    std::sync::Arc::clone(&cache.clip_only_rect),
                )
            })
    })
}

/// Move a retained artifact's CullRect / overflow interest rect to the
/// current scroll without cloning paint nodes or rebuilding the artifact.
pub(crate) fn refresh_retained_cull_state(
    artifact: &mut PaintArtifact,
    scroll_ancestor: &[Option<usize>],
    scroller_y: &[(u32, f32)],
    scroll_y: f32,
    height: f32,
) {
    let kept = artifact.cull_band;
    artifact.cull_band = Some(crate::paint_artifact::cull_band_for_viewport(
        kept, scroll_y, height,
    ));
    let (shift_y, in_scroller, scroller_y) =
        crate::paint_artifact::overflow_cull_state(scroll_ancestor, scroller_y);
    artifact.cull_shift_y = shift_y;
    artifact.cull_in_scroller = in_scroller;
    artifact.cull_scroller_y = scroller_y;
    artifact.viewport_scroll.1 = scroll_y;
}

fn direct_scroll_chain_parent(
    idx: usize,
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
) -> Option<usize> {
    let parent = scroll_ancestor.get(idx).copied().flatten()?;
    scrollable
        .iter()
        .any(|(scroll_idx, _, _)| *scroll_idx == parent)
        .then_some(parent)
}

/// Build scroll info using pre-computed scroll ancestors and optionally the
/// retained PrePaint ownership/geometry produced by the last layout pass.
/// O(n) instead of O(n * tree_depth), with no tree walk on compositor scroll.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn build_headless_scroll_info(
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    clip_only: &[(usize, LayoutRect)],
    offsets: &HashMap<usize, (f32, f32)>,
    layouts: &[(LayoutRect, usize)],
    flat: &[layout::FlatNodeInfo<'_>],
    viewport_w: f32,
    viewport_h: f32,
) -> Vec<Option<(f32, f32, LayoutRect)>> {
    build_headless_scroll_info_with_prepaint(
        scroll_ancestor,
        scrollable,
        clip_only,
        offsets,
        layouts,
        flat,
        None,
        viewport_w,
        viewport_h,
    )
}

pub(crate) fn build_headless_scroll_info_with_prepaint<T: PaintNodeView>(
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    clip_only: &[(usize, LayoutRect)],
    offsets: &HashMap<usize, (f32, f32)>,
    layouts: &[(LayoutRect, usize)],
    flat: &[T],
    retained_prepaint: Option<(&[Option<usize>], &[Option<LayoutRect>])>,
    viewport_w: f32,
    viewport_h: f32,
) -> Vec<Option<(f32, f32, LayoutRect)>> {
    build_scroll_info_fast(
        scroll_ancestor,
        scrollable,
        clip_only,
        offsets,
        &HashMap::new(),
        layouts,
        flat,
        retained_prepaint,
        viewport_w,
        viewport_h,
    )
}

/// `W3COS_SCROLL_INFO_TAIL_EXTEND` (on by default, `=0` turns it off,
/// `=verify` checks incremental prefix reuse / tail extend against a full
/// `build_scroll_info_fast`).
pub(crate) fn scroll_info_tail_extend_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = SCROLL_INFO_TAIL_EXTEND_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_SCROLL_INFO_TAIL_EXTEND").as_deref() {
            Ok("0" | "false" | "no") => 0,
            Ok("verify") => 2,
            _ => 1,
        },
    )
}

#[cfg(test)]
thread_local! {
    pub(crate) static SCROLL_INFO_TAIL_EXTEND_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
    /// (incremental hits, full-rebuild fallbacks, verify mismatches).
    pub(crate) static SCROLL_INFO_TAIL_EXTEND_STATS: std::cell::Cell<(u64, u64, u64)> =
        const { std::cell::Cell::new((0, 0, 0)) };
}

fn rect_bits_eq(a: LayoutRect, b: LayoutRect) -> bool {
    a.x.to_bits() == b.x.to_bits()
        && a.y.to_bits() == b.y.to_bits()
        && a.width.to_bits() == b.width.to_bits()
        && a.height.to_bits() == b.height.to_bits()
}

fn scroll_clip_rects_bits_eq(a: &ScrollClipRects, b: &ScrollClipRects) -> bool {
    a.entries.len() == b.entries.len()
        && a.entries
            .iter()
            .zip(&b.entries)
            .all(|((i1, r1), (i2, r2))| i1 == i2 && rect_bits_eq(*r1, *r2))
}

pub(crate) struct HeadlessScrollInfoToken {
    generation: u64,
    viewport_w_bits: u32,
    viewport_h_bits: u32,
    scrollable_rect: std::sync::Arc<ScrollClipRects>,
    clip_only_rect: std::sync::Arc<ScrollClipRects>,
    offsets: Vec<(usize, (u32, u32))>,
    has_sticky: bool,
}

struct CachedHeadlessScrollInfo {
    token: HeadlessScrollInfoToken,
    scroll_info: Vec<Option<(f32, f32, LayoutRect)>>,
}

thread_local! {
    static CACHED_HEADLESS_SCROLL_INFO: std::cell::RefCell<Option<CachedHeadlessScrollInfo>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn clear_cached_scroll_info() {
    CACHED_HEADLESS_SCROLL_INFO.with(|slot| *slot.borrow_mut() = None);
}

pub(crate) fn recycle_headless_scroll_info(
    scroll_info: Vec<Option<(f32, f32, LayoutRect)>>,
    token: Option<HeadlessScrollInfoToken>,
) {
    if let Some(token) = token {
        CACHED_HEADLESS_SCROLL_INFO.with(|slot| {
            *slot.borrow_mut() = Some(CachedHeadlessScrollInfo { token, scroll_info });
        });
    }
}

fn resolve_scroll_clip_rects<T: PaintNodeView>(
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    clip_only: &[(usize, LayoutRect)],
    flat: &[T],
) -> (
    std::sync::Arc<ScrollClipRects>,
    std::sync::Arc<ScrollClipRects>,
) {
    if let Some(cached) = cached_scroll_tree_clips(scroll_ancestor, scrollable, clip_only) {
        return cached;
    }
    publish_scroll_tree_clips(scroll_ancestor, scrollable, clip_only, flat);
    cached_scroll_tree_clips(scroll_ancestor, scrollable, clip_only).unwrap_or_else(|| {
        let scrollable_rect = ScrollClipRects::from_entries(scrollable.iter().map(|(i, r, _)| {
            (
                *i,
                flat.get(*i).map_or(*r, |node| {
                    crate::paint_artifact::overflow_clip_rect(node.paint_style(), *r)
                }),
            )
        }));
        let clip_only_rect = ScrollClipRects::from_entries(clip_only.iter().map(|(i, r)| {
            (
                *i,
                flat.get(*i).map_or(*r, |node| {
                    crate::paint_artifact::overflow_clip_rect(node.paint_style(), *r)
                }),
            )
        }));
        (
            std::sync::Arc::new(scrollable_rect),
            std::sync::Arc::new(clip_only_rect),
        )
    })
}

#[allow(clippy::too_many_arguments, private_bounds)]
pub(crate) fn build_headless_scroll_info_incremental<T: PaintNodeView>(
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    clip_only: &[(usize, LayoutRect)],
    offsets: &HashMap<usize, (f32, f32)>,
    layouts: &[(LayoutRect, usize)],
    flat: &[T],
    viewport_w: f32,
    viewport_h: f32,
    changes: Option<&crate::incremental_layout::PaintChanges>,
    generation: u64,
) -> (
    Vec<Option<(f32, f32, LayoutRect)>>,
    Option<HeadlessScrollInfoToken>,
) {
    let mode = scroll_info_tail_extend_mode();
    if mode == 0 || scroll_ancestor.is_empty() {
        clear_cached_scroll_info();
        let out = build_scroll_info_fast(
            scroll_ancestor,
            scrollable,
            clip_only,
            offsets,
            &HashMap::new(),
            layouts,
            flat,
            None,
            viewport_w,
            viewport_h,
        );
        return (out, None);
    }

    let (scrollable_rect, clip_only_rect) =
        resolve_scroll_clip_rects(scroll_ancestor, scrollable, clip_only, flat);
    let mut offsets_key: Vec<(usize, (u32, u32))> = offsets
        .iter()
        .map(|(&idx, &(x, y))| (idx, (x.to_bits(), y.to_bits())))
        .collect();
    offsets_key.sort_unstable_by_key(|&(idx, _)| idx);

    let viewport_w_bits = viewport_w.to_bits();
    let viewport_h_bits = viewport_h.to_bits();

    let prev = CACHED_HEADLESS_SCROLL_INFO.with(|slot| slot.borrow_mut().take());
    if let (Some(prev), Some(changes)) = (prev, changes) {
        let can_reuse = changes.started
            && changes.generation == generation
            && prev.token.generation.checked_add(1) == Some(generation)
            && prev.scroll_info.len() == changes.base_len
            && scroll_ancestor.len() == changes.len
            && changes.segments.len() == 1
            && changes.segments[0] == (0, 0)
            && !prev.token.has_sticky
            && prev.token.viewport_w_bits == viewport_w_bits
            && prev.token.viewport_h_bits == viewport_h_bits
            && prev.token.offsets == offsets_key
            && scroll_clip_rects_bits_eq(&prev.token.scrollable_rect, &scrollable_rect)
            && scroll_clip_rects_bits_eq(&prev.token.clip_only_rect, &clip_only_rect)
            && changes.changed.iter().all(|&(start, end)| {
                let s = (start as usize).min(flat.len());
                let e = (end as usize).min(flat.len());
                flat[s..e]
                    .iter()
                    .all(|node| !matches!(node.paint_style().position, Position::Sticky))
            });
        if can_reuse {
            let empty_overscroll = HashMap::new();
            let mut out = prev.scroll_info;
            out.resize(scroll_ancestor.len(), None);
            let mut memo: Vec<Option<Option<(f32, f32, LayoutRect)>>> =
                vec![None; scrollable_rect.len() + clip_only_rect.len()];
            for &(start, end) in &changes.changed {
                let s = (start as usize).min(scroll_ancestor.len());
                let e = (end as usize).min(scroll_ancestor.len());
                for idx in s..e {
                    let Some(anc_idx) = scroll_ancestor[idx] else {
                        out[idx] = None;
                        continue;
                    };
                    if let Some(at) = scrollable_rect.find(anc_idx) {
                        let val = if let Some(cached) = memo[at] {
                            cached
                        } else {
                            let clip = scrollable_rect.entries[at].1;
                            let (outer_sx, outer_sy) = accumulated_outer_scroll_transform(
                                scroll_ancestor.get(anc_idx).copied().flatten(),
                                scroll_ancestor,
                                &scrollable_rect,
                                offsets,
                                &empty_overscroll,
                            );
                            let (own_sx, own_sy) =
                                offsets.get(&anc_idx).copied().unwrap_or((0.0, 0.0));
                            let sx = own_sx + outer_sx;
                            let sy = own_sy + outer_sy;
                            let mut effective_clip = clip;
                            effective_clip.x -= outer_sx;
                            effective_clip.y -= outer_sy;
                            if anc_idx == 0 {
                                effective_clip.width = effective_clip.width.max(viewport_w);
                                effective_clip.height = effective_clip.height.max(viewport_h);
                            }
                            if let Some(outer_clip) = outer_scrollport_visual_clip(
                                scroll_ancestor.get(anc_idx).copied().flatten(),
                                scroll_ancestor,
                                &scrollable_rect,
                                offsets,
                                &empty_overscroll,
                            ) {
                                effective_clip = intersect_layout_rect(effective_clip, outer_clip);
                            }
                            let computed = Some((sx, sy, effective_clip));
                            memo[at] = Some(computed);
                            computed
                        };
                        out[idx] = val;
                    } else if let Some(at) = clip_only_rect.find(anc_idx) {
                        let memo_at = scrollable_rect.len() + at;
                        let val = if let Some(cached) = memo[memo_at] {
                            cached
                        } else {
                            let clip = clip_only_rect.entries[at].1;
                            let (sx, sy) = accumulated_outer_scroll_transform(
                                scroll_ancestor.get(anc_idx).copied().flatten(),
                                scroll_ancestor,
                                &scrollable_rect,
                                offsets,
                                &empty_overscroll,
                            );
                            let mut effective_clip = LayoutRect {
                                x: clip.x - sx,
                                y: clip.y - sy,
                                ..clip
                            };
                            if let Some(outer_clip) = outer_scrollport_visual_clip(
                                scroll_ancestor.get(anc_idx).copied().flatten(),
                                scroll_ancestor,
                                &scrollable_rect,
                                offsets,
                                &empty_overscroll,
                            ) {
                                effective_clip = intersect_layout_rect(effective_clip, outer_clip);
                            }
                            let computed = Some((sx, sy, effective_clip));
                            memo[memo_at] = Some(computed);
                            computed
                        };
                        out[idx] = val;
                    } else {
                        out[idx] = None;
                    }
                }
            }
            #[cfg(test)]
            SCROLL_INFO_TAIL_EXTEND_STATS.with(|s| {
                let (hits, fallbacks, bad) = s.get();
                s.set((hits + 1, fallbacks, bad));
            });
            if mode == 2 {
                w3cos_dom::verify_hit!("W3COS_SCROLL_INFO_TAIL_EXTEND");
                let fresh = build_scroll_info_fast(
                    scroll_ancestor,
                    scrollable,
                    clip_only,
                    offsets,
                    &empty_overscroll,
                    layouts,
                    flat,
                    None,
                    viewport_w,
                    viewport_h,
                );
                if fresh != out {
                    #[cfg(test)]
                    SCROLL_INFO_TAIL_EXTEND_STATS.with(|s| {
                        let (hits, fallbacks, bad) = s.get();
                        s.set((hits, fallbacks, bad + 1));
                    });
                    eprintln!(
                        "[scroll-info-tail-extend-verify] mismatch: len={}/{}",
                        out.len(),
                        fresh.len()
                    );
                    out = fresh;
                }
            }
            let token = HeadlessScrollInfoToken {
                generation,
                viewport_w_bits,
                viewport_h_bits,
                scrollable_rect,
                clip_only_rect,
                offsets: offsets_key,
                has_sticky: false,
            };
            return (out, Some(token));
        }
    }

    #[cfg(test)]
    SCROLL_INFO_TAIL_EXTEND_STATS.with(|s| {
        let (hits, fallbacks, bad) = s.get();
        s.set((hits, fallbacks + 1, bad));
    });
    let out = build_scroll_info_fast(
        scroll_ancestor,
        scrollable,
        clip_only,
        offsets,
        &HashMap::new(),
        layouts,
        flat,
        None,
        viewport_w,
        viewport_h,
    );
    let has_sticky = flat
        .iter()
        .any(|node| matches!(node.paint_style().position, Position::Sticky));
    let token = HeadlessScrollInfoToken {
        generation,
        viewport_w_bits,
        viewport_h_bits,
        scrollable_rect,
        clip_only_rect,
        offsets: offsets_key,
        has_sticky,
    };
    (out, Some(token))
}

/// `W3COS_SCROLL_INFO_SHARED` (on by default, `=0` turns it off, `=verify`
/// checks it): compute each scroll
/// container's scroll offset and clip once and share it with every
/// descendant that is not under a sticky box, like the scroll translation
/// and clip nodes Blink's paint property trees keep per scroller
/// (sticky descendants still resolve their own offset). `verify` also
/// computes every box on its own, reports a difference and uses it.
pub(crate) fn scroll_info_shared_mode() -> u8 {
    #[cfg(test)]
    if let Some(mode) = SCROLL_INFO_SHARED_OVERRIDE.with(std::cell::Cell::get) {
        return mode;
    }
    static MODE: std::sync::OnceLock<u8> = std::sync::OnceLock::new();
    *MODE.get_or_init(
        || match std::env::var("W3COS_SCROLL_INFO_SHARED").ok().as_deref() {
            Some("0" | "false") => 0,
            Some("verify") => 2,
            _ => 1,
        },
    )
}

#[cfg(test)]
thread_local! {
    pub(crate) static SCROLL_INFO_SHARED_OVERRIDE: std::cell::Cell<Option<u8>> =
        const { std::cell::Cell::new(None) };
}

thread_local! {
    /// (boxes that took a shared entry, verify mismatches).
    pub(crate) static SCROLL_INFO_SHARED_STATS: std::cell::Cell<(u64, u64)> =
        const { std::cell::Cell::new((0, 0)) };
}

fn build_scroll_info_fast<T: PaintNodeView>(
    scroll_ancestor: &[Option<usize>],
    scrollable: &[(usize, LayoutRect, ScrollExtent)],
    clip_only: &[(usize, LayoutRect)],
    offsets: &HashMap<usize, (f32, f32)>,
    overscroll_states: &HashMap<usize, OverscrollState>,
    layout_cache: &[(LayoutRect, usize)],
    flat: &[T],
    retained_prepaint: Option<(&[Option<usize>], &[Option<LayoutRect>])>,
    viewport_w: f32,
    viewport_h: f32,
) -> Vec<Option<(f32, f32, LayoutRect)>> {
    if scroll_ancestor.is_empty() {
        return Vec::new();
    }

    // Layout retains border boxes for hit testing and scroll extent. The
    // compositor's visual overflow clip, like PaintArtifact's clip node, is
    // the padding box (CSS 2.1 11.1.1). Reuse the layout-time ScrollTree
    // clips when the scrollers have not changed.
    let (scrollable_rect, clip_only_rect) =
        if let Some(cached) = cached_scroll_tree_clips(scroll_ancestor, scrollable, clip_only) {
            cached
        } else {
            publish_scroll_tree_clips(scroll_ancestor, scrollable, clip_only, flat);
            cached_scroll_tree_clips(scroll_ancestor, scrollable, clip_only).unwrap_or_else(|| {
                let scrollable_rect = scrollable
                    .iter()
                    .map(|(i, r, _)| {
                        (
                            *i,
                            flat.get(*i).map_or(*r, |node| {
                                crate::paint_artifact::overflow_clip_rect(node.paint_style(), *r)
                            }),
                        )
                    })
                    .collect();
                let clip_only_rect = clip_only
                    .iter()
                    .map(|(i, r)| {
                        (
                            *i,
                            flat.get(*i).map_or(*r, |node| {
                                crate::paint_artifact::overflow_clip_rect(node.paint_style(), *r)
                            }),
                        )
                    })
                    .collect();
                (
                    std::sync::Arc::new(scrollable_rect),
                    std::sync::Arc::new(clip_only_rect),
                )
            })
        };
    let shared = scroll_info_shared_mode();
    // The shared path without retained PrePaint data finds a box's sticky
    // owner by walking up from it, only for boxes under a scroll or clip
    // container; the full per-box tables are built for the other modes.
    let full_tables = retained_prepaint.is_some() || shared != 1;
    let mut owned_rect_by_index = Vec::new();
    let mut owned_sticky_owner = Vec::new();
    let (sticky_owner, rect_by_index) = if let Some(retained) = retained_prepaint {
        retained
    } else if full_tables {
        owned_rect_by_index.resize(flat.len(), None);
        for &(rect, idx) in layout_cache {
            if idx < owned_rect_by_index.len() {
                owned_rect_by_index[idx] = Some(rect);
            }
        }
        owned_sticky_owner.resize(flat.len(), None);
        for (idx, node) in flat.iter().enumerate() {
            owned_sticky_owner[idx] = if matches!(node.paint_style().position, Position::Sticky) {
                Some(idx)
            } else {
                node.paint_parent()
                    .and_then(|parent| owned_sticky_owner[parent])
            };
        }
        (
            owned_sticky_owner.as_slice(),
            owned_rect_by_index.as_slice(),
        )
    } else {
        (&[][..], &[][..])
    };
    let sticky_from_tables = |idx: usize| {
        sticky_owner.get(idx).copied().flatten().and_then(|owner| {
            rect_by_index
                .get(owner)
                .copied()
                .flatten()
                .map(|rect| (owner, rect))
        })
    };

    let entry = |ancestor: &Option<usize>,
                 sticky: Option<(usize, LayoutRect)>|
     -> Option<(f32, f32, LayoutRect)> {
        match ancestor {
            Some(anc_idx) => {
                if let Some(&clip) = scrollable_rect.get(anc_idx) {
                    let (outer_sx, outer_sy) = accumulated_outer_scroll_transform(
                        scroll_ancestor.get(*anc_idx).copied().flatten(),
                        scroll_ancestor,
                        &scrollable_rect,
                        offsets,
                        overscroll_states,
                    );
                    let (own_sx, own_sy) = offsets.get(anc_idx).copied().unwrap_or((0.0, 0.0));
                    let mut sx = own_sx + outer_sx;
                    let mut sy = own_sy + outer_sy;
                    let mut effective_clip = clip;
                    effective_clip.x -= outer_sx;
                    effective_clip.y -= outer_sy;
                    // The document element's scrollport is the viewport: its
                    // box (shorter than the viewport, or than the content a
                    // viewport-sized scroller shows) does not bound what the
                    // descendants paint.
                    if *anc_idx == 0 {
                        effective_clip.width = effective_clip.width.max(viewport_w);
                        effective_clip.height = effective_clip.height.max(viewport_h);
                    }
                    if let Some(outer_clip) = outer_scrollport_visual_clip(
                        scroll_ancestor.get(*anc_idx).copied().flatten(),
                        scroll_ancestor,
                        &scrollable_rect,
                        offsets,
                        overscroll_states,
                    ) {
                        effective_clip = intersect_layout_rect(effective_clip, outer_clip);
                    }
                    if let Some((owner, owner_rect)) = sticky {
                        let style = flat[owner].paint_style();
                        if let Some(sticky_scroll_idx) = nearest_scrollable_ancestor(
                            scroll_ancestor.get(owner).copied().flatten(),
                            scroll_ancestor,
                            &scrollable_rect,
                        ) && let Some(&sticky_clip) = scrollable_rect.get(&sticky_scroll_idx)
                        {
                            let (sticky_sx, sticky_sy) = offsets
                                .get(&sticky_scroll_idx)
                                .copied()
                                .unwrap_or((0.0, 0.0));
                            let top = style.top().resolve(
                                sticky_clip.height,
                                16.0,
                                style.font_size,
                                viewport_w,
                                viewport_h,
                            );
                            let bottom = style.bottom().resolve(
                                sticky_clip.height,
                                16.0,
                                style.font_size,
                                viewport_w,
                                viewport_h,
                            );
                            let sticky_effective_y = sticky_scroll_offset(
                                owner_rect,
                                sticky_clip,
                                top,
                                bottom,
                                sticky_sy,
                            );
                            if sticky_scroll_idx == *anc_idx {
                                sy = sticky_effective_y;
                            } else {
                                // A scrollable list inside a sticky panel needs
                                // both its own scroll and the panel's clamped
                                // outer-scroll transform.
                                sx += sticky_sx;
                                let sticky_visual_y = sticky_effective_y
                                    - overscroll_displacement_y(
                                        overscroll_states,
                                        sticky_scroll_idx,
                                    );
                                sy += sticky_visual_y;
                                effective_clip.x -= sticky_sx;
                                effective_clip.y -= sticky_visual_y;
                            }
                        }
                    }
                    sy -= overscroll_displacement_y(overscroll_states, *anc_idx);
                    Some((sx, sy, effective_clip))
                } else if let Some(&clip) = clip_only_rect.get(anc_idx) {
                    let (mut sx, mut sy) = accumulated_outer_scroll_transform(
                        scroll_ancestor.get(*anc_idx).copied().flatten(),
                        scroll_ancestor,
                        &scrollable_rect,
                        offsets,
                        overscroll_states,
                    );
                    let mut effective_clip = LayoutRect {
                        x: clip.x - sx,
                        y: clip.y - sy,
                        ..clip
                    };
                    if let Some(outer_clip) = outer_scrollport_visual_clip(
                        scroll_ancestor.get(*anc_idx).copied().flatten(),
                        scroll_ancestor,
                        &scrollable_rect,
                        offsets,
                        overscroll_states,
                    ) {
                        effective_clip = intersect_layout_rect(effective_clip, outer_clip);
                    }
                    if let Some((owner, owner_rect)) = sticky {
                        sx = 0.0;
                        sy = 0.0;
                        effective_clip = clip;
                        let style = flat[owner].paint_style();
                        if let Some(sticky_scroll_idx) = nearest_scrollable_ancestor(
                            scroll_ancestor.get(owner).copied().flatten(),
                            scroll_ancestor,
                            &scrollable_rect,
                        ) && let Some(&sticky_clip) = scrollable_rect.get(&sticky_scroll_idx)
                        {
                            let (sticky_sx, sticky_sy) = offsets
                                .get(&sticky_scroll_idx)
                                .copied()
                                .unwrap_or((0.0, 0.0));
                            let top = style.top().resolve(
                                sticky_clip.height,
                                16.0,
                                style.font_size,
                                viewport_w,
                                viewport_h,
                            );
                            let bottom = style.bottom().resolve(
                                sticky_clip.height,
                                16.0,
                                style.font_size,
                                viewport_w,
                                viewport_h,
                            );
                            sx = sticky_sx;
                            sy =
                                sticky_scroll_offset(
                                    owner_rect,
                                    sticky_clip,
                                    top,
                                    bottom,
                                    sticky_sy,
                                ) - overscroll_displacement_y(overscroll_states, sticky_scroll_idx);
                            effective_clip.x -= sx;
                            effective_clip.y -= sy;
                        }
                    }
                    Some((sx, sy, effective_clip))
                } else {
                    None
                }
            }
            None => None,
        }
    };
    if shared == 0 {
        return scroll_ancestor
            .iter()
            .enumerate()
            .map(|(idx, ancestor)| entry(ancestor, sticky_from_tables(idx)))
            .collect();
    }
    // One scroll node per scroll container (Blink paint property trees):
    // every non-sticky descendant of the same container shares its offset
    // and clip.
    let lazy_rects: std::cell::OnceCell<Vec<Option<LayoutRect>>> = std::cell::OnceCell::new();
    let sticky_walk = |idx: usize| -> Option<(usize, LayoutRect)> {
        let mut current = Some(idx);
        while let Some(index) = current {
            let node = flat.get(index)?;
            if matches!(node.paint_style().position, Position::Sticky) {
                let rects = lazy_rects.get_or_init(|| {
                    let mut rects = vec![None; flat.len()];
                    for &(rect, at) in layout_cache {
                        if let Some(slot) = rects.get_mut(at) {
                            *slot = Some(rect);
                        }
                    }
                    rects
                });
                return rects
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|rect| (index, rect));
            }
            current = node.paint_parent();
        }
        None
    };
    // One memo slot per scroll or clip container: scrollable entries first,
    // then clip-only entries.
    type ScrollInfoValue = Option<(f32, f32, LayoutRect)>;
    let mut memo: Vec<Option<ScrollInfoValue>> = Vec::new();
    let (mut shared_hits, mut mismatches) = (0u64, 0u64);
    let mut out = Vec::with_capacity(scroll_ancestor.len());
    for (idx, ancestor) in scroll_ancestor.iter().enumerate() {
        let Some(anc_idx) = *ancestor else {
            out.push(None);
            continue;
        };
        let memo_at = if let Some(at) = scrollable_rect.find(anc_idx) {
            at
        } else if let Some(at) = clip_only_rect.find(anc_idx) {
            scrollable_rect.len() + at
        } else {
            out.push(None);
            continue;
        };
        let sticky = if retained_prepaint.is_some() {
            sticky_from_tables(idx)
        } else {
            sticky_walk(idx)
        };
        let value = if sticky.is_some() {
            entry(ancestor, sticky)
        } else {
            if memo.is_empty() {
                memo.resize(scrollable_rect.len() + clip_only_rect.len(), None);
            }
            if let Some(value) = memo[memo_at] {
                shared_hits += 1;
                value
            } else {
                let value = entry(ancestor, None);
                memo[memo_at] = Some(value);
                value
            }
        };
        out.push(value);
    }
    if shared == 2 {
        w3cos_dom::verify_hit!("W3COS_SCROLL_INFO_SHARED");
        for (idx, ancestor) in scroll_ancestor.iter().enumerate() {
            let fresh = entry(ancestor, sticky_from_tables(idx));
            if fresh != out[idx] {
                mismatches += 1;
                eprintln!(
                    "[scroll-info-shared-verify] mismatch: box {idx}: shared {:?} fresh {fresh:?}",
                    out[idx]
                );
                out[idx] = fresh;
            }
        }
    }
    SCROLL_INFO_SHARED_STATS.with(|stats| {
        let (hits, bad) = stats.get();
        stats.set((hits + shared_hits, bad + mismatches));
    });
    out
}

fn accumulated_outer_scroll_transform(
    mut ancestor: Option<usize>,
    scroll_ancestor: &[Option<usize>],
    scrollable_rect: &ScrollClipRects,
    offsets: &HashMap<usize, (f32, f32)>,
    overscroll_states: &HashMap<usize, OverscrollState>,
) -> (f32, f32) {
    let mut sx = 0.0;
    let mut sy = 0.0;
    while let Some(index) = ancestor {
        if scrollable_rect.contains_key(&index) {
            let (offset_x, offset_y) = offsets.get(&index).copied().unwrap_or_default();
            sx += offset_x;
            sy += offset_y - overscroll_displacement_y(overscroll_states, index);
        }
        ancestor = scroll_ancestor.get(index).copied().flatten();
    }
    (sx, sy)
}

fn nearest_scrollable_ancestor(
    mut ancestor: Option<usize>,
    scroll_ancestor: &[Option<usize>],
    scrollable_rect: &ScrollClipRects,
) -> Option<usize> {
    while let Some(index) = ancestor {
        if scrollable_rect.contains_key(&index) {
            return Some(index);
        }
        ancestor = scroll_ancestor.get(index).copied().flatten();
    }
    None
}

fn outer_scrollport_visual_clip(
    mut ancestor: Option<usize>,
    scroll_ancestor: &[Option<usize>],
    scrollable_rect: &ScrollClipRects,
    offsets: &HashMap<usize, (f32, f32)>,
    overscroll_states: &HashMap<usize, OverscrollState>,
) -> Option<LayoutRect> {
    while let Some(index) = ancestor {
        if let Some(rect) = scrollable_rect.get(&index).copied() {
            let (sx, sy) = accumulated_outer_scroll_transform(
                scroll_ancestor.get(index).copied().flatten(),
                scroll_ancestor,
                scrollable_rect,
                offsets,
                overscroll_states,
            );
            return Some(LayoutRect {
                x: rect.x - sx,
                y: rect.y - sy,
                ..rect
            });
        }
        ancestor = scroll_ancestor.get(index).copied().flatten();
    }
    None
}

fn intersect_layout_rect(a: LayoutRect, b: LayoutRect) -> LayoutRect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    let right = (a.x + a.width).min(b.x + b.width);
    let bottom = (a.y + a.height).min(b.y + b.height);
    LayoutRect {
        x,
        y,
        width: (right - x).max(0.0),
        height: (bottom - y).max(0.0),
    }
}

fn overscroll_displacement_y(states: &HashMap<usize, OverscrollState>, scroll_idx: usize) -> f32 {
    states
        .get(&scroll_idx)
        .map(|state| state.displacement_y)
        .unwrap_or(0.0)
}

fn sticky_scroll_offset(
    owner: LayoutRect,
    scrollport: LayoutRect,
    sticky_top: Option<f32>,
    sticky_bottom: Option<f32>,
    scroll_y: f32,
) -> f32 {
    if let Some(top) = sticky_top {
        return scroll_y.min((owner.y - scrollport.y - top).max(0.0));
    }
    if let Some(bottom) = sticky_bottom {
        let bottom_limit = scrollport.y + scrollport.height - bottom - owner.height;
        return scroll_y.max(owner.y - bottom_limit);
    }
    scroll_y
}

// ---------------------------------------------------------------------------
// CPU-only drawing helpers
// ---------------------------------------------------------------------------

/// Physical-pixel damage for the softbuffer present blit.
///
/// The retained RGBA pixmap can update only dirty regions (scroll strips,
/// changed nodes). softbuffer still needs those pixels as `0x00RRGGBB`.
/// Backends that report `Buffer::age() >= 1` keep the previous frame, so we
/// can swizzle only the dirty rects. Age-0 backends (AppKit) allocate a fresh
/// zeroed buffer every frame and must take the full-frame path.
#[cfg(feature = "cpu-render")]
#[derive(Clone, Debug)]
enum SoftbufferDamage {
    Full,
    /// `(x, y, width, height)` in physical pixmap pixels.
    Rects(Vec<[u32; 4]>),
}

#[cfg(feature = "cpu-render")]
impl SoftbufferDamage {
    fn from_layout_rects(rects: impl IntoIterator<Item = LayoutRect>, w: u32, h: u32) -> Self {
        let mut out = Vec::new();
        for rect in rects {
            if let Some(px) = layout_rect_to_pixel_damage(rect, w, h) {
                out.push(px);
            }
        }
        if out.is_empty() {
            SoftbufferDamage::Rects(Vec::new())
        } else {
            SoftbufferDamage::Rects(out)
        }
    }

    fn union_layout_rect(&mut self, rect: LayoutRect, w: u32, h: u32) {
        let SoftbufferDamage::Rects(rects) = self else {
            return;
        };
        let Some(px) = layout_rect_to_pixel_damage(rect, w, h) else {
            return;
        };
        rects.push(px);
    }
}

#[cfg(feature = "cpu-render")]
fn layout_rect_to_pixel_damage(rect: LayoutRect, fb_w: u32, fb_h: u32) -> Option<[u32; 4]> {
    if fb_w == 0 || fb_h == 0 {
        return None;
    }
    let x0 = (rect.x.floor() as i32).clamp(0, fb_w as i32);
    let y0 = (rect.y.floor() as i32).clamp(0, fb_h as i32);
    let x1 = ((rect.x + rect.width).ceil() as i32).clamp(0, fb_w as i32);
    let y1 = ((rect.y + rect.height).ceil() as i32).clamp(0, fb_h as i32);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    Some([x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32])
}

#[cfg(feature = "cpu-render")]
impl CpuPresenter {
    fn present(&mut self, pixmap: &Pixmap, w: u32, h: u32, damage: SoftbufferDamage) {
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        if self.buffer_size != (w, h) {
            if let (Some(w_nz), Some(h_nz)) = (NonZeroU32::new(w), NonZeroU32::new(h)) {
                let _ = surface.resize(w_nz, h_nz);
                self.buffer_size = (w, h);
            }
        }
        let mut buffer = match surface.buffer_mut() {
            Ok(b) => b,
            Err(_) => return,
        };
        // tiny-skia pixmap is RGBA and is retained for scroll-damage copies.
        // Swizzle into the softbuffer in place (0x00RRGGBB); do not mutate
        // the pixmap and do not allocate a third framebuffer.
        //
        // Age >= 1 means this buffer still holds the previous present, so
        // dirty-rect swizzle is correct. Age 0 (fresh/unspecified) requires a
        // full-frame write — AppKit always takes this path.
        let use_damage = buffer.age() >= 1;
        match (use_damage, damage) {
            (true, SoftbufferDamage::Rects(rects)) if rects.is_empty() => {
                // Pixmap unchanged vs last present; skip the blit.
            }
            (true, SoftbufferDamage::Rects(rects)) => {
                let fb_w = pixmap.width();
                rgba8_to_softbuffer_xrgb_rects(pixmap.data(), fb_w, &mut buffer, &rects);
                let damage_rects: Vec<softbuffer::Rect> = rects
                    .iter()
                    .filter_map(|&[x, y, rw, rh]| {
                        let width = NonZeroU32::new(rw)?;
                        let height = NonZeroU32::new(rh)?;
                        Some(softbuffer::Rect {
                            x,
                            y,
                            width,
                            height,
                        })
                    })
                    .collect();
                if damage_rects.is_empty() {
                    let _ = buffer.present();
                } else {
                    let _ = buffer.present_with_damage(&damage_rects);
                }
            }
            (_, SoftbufferDamage::Full) | (false, SoftbufferDamage::Rects(_)) => {
                rgba8_to_softbuffer_xrgb(pixmap.data(), &mut buffer);
                let _ = buffer.present();
            }
        }
    }
}

/// Pack tiny-skia RGBA8888 into softbuffer native `0x00RRGGBB` u32s.
///
/// softbuffer's buffer is already the swapchain. A separate BGRA pixmap
/// would add a full-screen RSS copy and would break CPU retained-scroll,
/// which reads the RGBA pixmap on the next frame.
#[cfg(feature = "cpu-render")]
fn rgba8_to_softbuffer_xrgb(src: &[u8], dst: &mut [u32]) {
    let n = dst.len().min(src.len() / 4);
    if n == 0 {
        return;
    }
    let src = &src[..n * 4];
    let dst = &mut dst[..n];
    swizzle_rgba8_to_xrgb(src, dst);
}

/// Swizzle only the damaged physical-pixel rectangles into softbuffer.
#[cfg(feature = "cpu-render")]
fn rgba8_to_softbuffer_xrgb_rects(src: &[u8], src_width: u32, dst: &mut [u32], rects: &[[u32; 4]]) {
    let src_width = src_width as usize;
    if src_width == 0 {
        return;
    }
    let dst_height = dst.len() / src_width;
    for &[x, y, w, h] in rects {
        let x = x as usize;
        let y = y as usize;
        let w = w as usize;
        let h = h as usize;
        if w == 0 || h == 0 || x >= src_width || y >= dst_height {
            continue;
        }
        let w = w.min(src_width - x);
        let h = h.min(dst_height - y);
        for row in 0..h {
            let src_off = ((y + row) * src_width + x) * 4;
            let dst_off = (y + row) * src_width + x;
            let src_row = &src[src_off..src_off + w * 4];
            let dst_row = &mut dst[dst_off..dst_off + w];
            swizzle_rgba8_to_xrgb(src_row, dst_row);
        }
    }
}

#[cfg(feature = "cpu-render")]
fn swizzle_rgba8_to_xrgb(src: &[u8], dst: &mut [u32]) {
    let n = dst.len().min(src.len() / 4);
    if n == 0 {
        return;
    }
    let src = &src[..n * 4];
    let dst = &mut dst[..n];
    if src.as_ptr() as usize % std::mem::align_of::<u32>() == 0 {
        let src32 = unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<u32>(), n) };
        for (out, &px) in dst.iter_mut().zip(src32) {
            #[cfg(target_endian = "little")]
            {
                // bytes [R,G,B,A] as LE u32 = 0xAABBGGRR → 0x00RRGGBB
                *out = ((px & 0x0000_00FF) << 16) | (px & 0x0000_FF00) | ((px >> 16) & 0xFF);
            }
            #[cfg(target_endian = "big")]
            {
                // bytes [R,G,B,A] as BE u32 = 0xRRGGBBAA → 0x00RRGGBB
                *out = px >> 8;
            }
        }
    } else {
        for (out, chunk) in dst.iter_mut().zip(src.chunks_exact(4)) {
            *out = (chunk[0] as u32) << 16 | (chunk[1] as u32) << 8 | (chunk[2] as u32);
        }
    }
}

#[cfg(feature = "cpu-render")]
fn cpu_paint_style_needs_scale(kind: &ComponentKind, style: &w3cos_std::style::Style) -> bool {
    if style.border_radius() != 0.0
        || style.border_width() != 0.0
        || style.border_top_width().is_some()
        || style.border_right_width().is_some()
        || style.border_bottom_width().is_some()
        || style.border_left_width().is_some()
    {
        return true;
    }
    matches!(
        kind,
        ComponentKind::Text { .. }
            | ComponentKind::Button { .. }
            | ComponentKind::TextInput { .. }
            | ComponentKind::Image { .. }
    )
}

#[cfg(all(test, feature = "cpu-render"))]
mod cpu_present_swizzle_tests {
    use super::{
        layout_rect_to_pixel_damage, rgba8_to_softbuffer_xrgb, rgba8_to_softbuffer_xrgb_rects,
    };
    use crate::layout::LayoutRect;

    #[test]
    fn frame_dump_png_is_opaque_when_alpha_byte_is_zero() {
        let mut pixmap = tiny_skia::Pixmap::new(1, 1).unwrap();
        pixmap.data_mut().copy_from_slice(&[10, 20, 30, 0]);
        let png = super::App::pixmap_opaque_png(&pixmap).unwrap();
        let image = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(image.get_pixel(0, 0).0, [10, 20, 30, 255]);
    }

    #[test]
    fn packs_rgba_bytes_as_xrgb() {
        let src = [0x11u8, 0x22, 0x33, 0x44, 0xAA, 0xBB, 0xCC, 0xDD];
        let mut dst = [0u32; 2];
        rgba8_to_softbuffer_xrgb(&src, &mut dst);
        assert_eq!(dst[0], 0x0011_2233);
        assert_eq!(dst[1], 0x00AA_BBCC);
    }

    #[test]
    fn empty_src_or_dst_is_a_no_op() {
        let mut dst = [0xFFFFu32; 1];
        rgba8_to_softbuffer_xrgb(&[], &mut dst);
        assert_eq!(dst[0], 0xFFFF);
        let mut empty: [u32; 0] = [];
        rgba8_to_softbuffer_xrgb(&[1, 2, 3, 4], &mut empty);
    }

    #[test]
    fn rect_swizzle_updates_only_damaged_pixels() {
        // 2x2 pixmap, damage only the bottom-right pixel.
        let src = [
            0x11, 0x22, 0x33, 0xFF, 0x44, 0x55, 0x66, 0xFF, 0x77, 0x88, 0x99, 0xFF, 0xAA, 0xBB,
            0xCC, 0xFF,
        ];
        let mut dst = [0u32; 4];
        rgba8_to_softbuffer_xrgb_rects(&src, 2, &mut dst, &[[1, 1, 1, 1]]);
        assert_eq!(dst[0], 0);
        assert_eq!(dst[1], 0);
        assert_eq!(dst[2], 0);
        assert_eq!(dst[3], 0x00AA_BBCC);
    }

    #[test]
    fn layout_rect_clamps_to_framebuffer() {
        let px = layout_rect_to_pixel_damage(
            LayoutRect {
                x: -4.0,
                y: 10.5,
                width: 20.0,
                height: 5.0,
            },
            16,
            20,
        )
        .unwrap();
        assert_eq!(px, [0, 10, 16, 6]);
    }

    #[test]
    fn hover_ring_skips_a_click_catching_container() {
        let scrim = super::HitNode {
            rect: LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 1200.0,
                height: 732.0,
            },
            index: 3,
            is_interactive: true,
            is_host_target: true,
            is_focusable: false,
            is_native_host: false,
        };
        let confirm = super::HitNode {
            is_focusable: true,
            ..scrim.clone()
        };
        assert!(
            !super::hover_outline_for(&scrim),
            "a desktop scrim must not paint a ring"
        );
        assert!(super::hover_outline_for(&confirm));
    }

    #[test]
    fn hover_outline_is_jade_not_indigo() {
        let mut pixmap = tiny_skia::Pixmap::new(64, 64).unwrap();
        super::draw_hover_outline_cpu(
            &mut pixmap,
            LayoutRect {
                x: 8.0,
                y: 8.0,
                width: 48.0,
                height: 48.0,
            },
        );
        let mut jade = 0;
        let mut indigo = 0;
        for pixel in pixmap.pixels() {
            if pixel.alpha() < 8 {
                continue;
            }
            let r = pixel.red();
            let g = pixel.green();
            let b = pixel.blue();
            if b > r.saturating_add(30) && b > g.saturating_add(30) {
                indigo += 1;
            }
            if g > r.saturating_add(15) && g.saturating_add(8) >= b {
                jade += 1;
            }
        }
        assert_eq!(indigo, 0, "hover outline still paints indigo");
        assert!(jade > 20, "expected a jade hover ring, saw {jade} pixels");
    }
}

#[cfg(feature = "cpu-render")]
fn draw_hover_outline_cpu(pixmap: &mut Pixmap, rect: LayoutRect) {
    let [r, g, b, a] = crate::HOVER_OUTLINE_RGBA;
    let color = tiny_skia::Color::from_rgba8(r, g, b, a);
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;

    let w = 2.0;
    for r in [
        tiny_skia::Rect::from_xywh(rect.x, rect.y, rect.width, w),
        tiny_skia::Rect::from_xywh(rect.x, rect.y + rect.height - w, rect.width, w),
        tiny_skia::Rect::from_xywh(rect.x, rect.y, w, rect.height),
        tiny_skia::Rect::from_xywh(rect.x + rect.width - w, rect.y, w, rect.height),
    ]
    .into_iter()
    .flatten()
    {
        pixmap.fill_rect(r, &paint, tiny_skia::Transform::identity(), None);
    }
}

#[cfg(feature = "cpu-render")]
fn draw_focus_ring_cpu(pixmap: &mut Pixmap, rect: LayoutRect) {
    // Jade ring, 2px thick, drawn 2px outside the control.
    let color = tiny_skia::Color::from_rgba8(233, 255, 245, 230);
    let mut paint = tiny_skia::Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;

    let w = 2.0;
    let x = rect.x - 2.0;
    let y = rect.y - 2.0;
    let width = rect.width + 4.0;
    let height = rect.height + 4.0;
    for r in [
        tiny_skia::Rect::from_xywh(x, y, width, w),
        tiny_skia::Rect::from_xywh(x, y + height - w, width, w),
        tiny_skia::Rect::from_xywh(x, y, w, height),
        tiny_skia::Rect::from_xywh(x + width - w, y, w, height),
    ]
    .into_iter()
    .flatten()
    {
        pixmap.fill_rect(r, &paint, tiny_skia::Transform::identity(), None);
    }
}

// ---------------------------------------------------------------------------
// ApplicationHandler
// ---------------------------------------------------------------------------

impl ApplicationHandler for App {
    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        self.tick_kinetic_scroll();
        self.tick_overscroll();

        // DOM callbacks can enqueue follow-up work while committing. Pump
        // bounded synchronous renders to a stable tree before consuming DOM
        // requests such as element.scrollTo(); otherwise a request from an
        // intermediate virtualizer render can be clamped against stale layout.
        let mut rebuilt = false;
        if !self.deferred_host_tree_scroll_commit {
            for _ in 0..8 {
                if !state::is_dirty() && !host_runtime::has_pending_render() {
                    break;
                }
                self.rebuild_if_dirty();
                rebuilt = true;
            }
        }
        if rebuilt {
            self.request_repaint();
        }
        self.apply_programmatic_scroll_requests();
        // ResizeObserver delivery is layout-driven, not an event-loop poll.
        // Deliver all currently mounted rows as one callback and coalesce their
        // state changes into one host-tree commit. Do not synchronously chase a
        // resize/render feedback loop: newly mounted targets are measured on
        // the next event-loop turn.
        let observer_pass_limit = 1;
        let observer_entry_budget = 128;
        for _ in 0..observer_pass_limit {
            self.ensure_layout();
            crate::observers_web::refresh_resize_observers();
            crate::observers_web::refresh_intersection_observers();
            if self.resize_observer_layout_generation == Some(self.layout_generation) {
                break;
            }
            let anchors = self.capture_host_tree_scroll_anchors();
            let observed_generation = self.layout_generation;
            let observer_started = Instant::now();
            let (delivered, pending) = self.dispatch_resize_observers(observer_entry_budget);
            crate::perf::record_observer_delivery(observer_started.elapsed());
            self.resize_observer_layout_generation = (!pending).then_some(observed_generation);
            if !delivered {
                break;
            }
            rebuilt = true;
            // A ResizeObserver callback can dirty the host tree again. Commit the
            // batched measurements once; follow-up work remains dirty and is
            // picked up by the next repaint turn.
            let commit_started = Instant::now();
            self.rebuild_if_dirty();
            crate::perf::record_tree_commit(commit_started.elapsed());
            let programmatic_scroll_applied = self.apply_programmatic_scroll_requests();
            self.ensure_layout();
            // Blink suppresses UA anchoring while direct manipulation is
            // active as well as when script explicitly changes scrollTop.
            // Otherwise ResizeObserver delivery can restore an older visual
            // anchor over the user's latest touch/fling offset.
            if should_restore_host_tree_scroll_anchor(
                programmatic_scroll_applied,
                self.host_tree_scroll_anchor_suppressed(),
            ) {
                self.restore_host_tree_scroll_anchors(&anchors);
            }
            if pending {
                self.request_repaint();
            }
        }
        if rebuilt {
            self.request_repaint();
        }

        if crate::speech::poll() {
            self.rebuild_if_dirty();
            self.request_repaint();
        }
        if state::shell_poll_soon() {
            state::run_shell_poll_hook();
            if state::is_dirty() {
                self.rebuild_if_dirty();
                self.apply_queued_ime_text();
                self.request_repaint();
            }
        }

        #[cfg(target_os = "ios")]
        if self
            .ios_ime_retry
            .is_some_and(|retry| retry.deadline <= Instant::now())
        {
            self.sync_soft_keyboard();
        }

        #[cfg(target_os = "ios")]
        if self
            .ios_ime_viewport_poll
            .is_some_and(|poll| poll.deadline <= Instant::now())
        {
            self.poll_native_text_input();
            let previous_attempts = self
                .ios_ime_viewport_poll
                .map(|poll| poll.attempts)
                .unwrap_or(IOS_IME_VIEWPORT_POLL_LIMIT);
            let changed = self.poll_viewport_inset();
            let stable_attempts = if changed {
                0
            } else {
                previous_attempts
                    .saturating_add(1)
                    .min(IOS_IME_VIEWPORT_POLL_LIMIT)
            };
            let should_continue =
                ViewportLayout::ime_open_for_app(self) || self.viewport.keyboard_inset_bottom > 0.0;
            let interval_ms = if stable_attempts < IOS_IME_VIEWPORT_POLL_LIMIT {
                IOS_IME_RETRY_INTERVAL_MS
            } else {
                IOS_IME_IDLE_POLL_INTERVAL_MS
            };
            self.ios_ime_viewport_poll = should_continue.then(|| IosImeRetry {
                deadline: Instant::now() + std::time::Duration::from_millis(interval_ms),
                attempts: stable_attempts,
            });
        }

        // Native timers used to run only on ResumeTimeReached. A loop that
        // wakes from a user event or a redraw otherwise left the clock stuck.
        let timer_actions = crate::timers::tick();
        for action in &timer_actions {
            state::execute_action(action);
        }
        if !timer_actions.is_empty() {
            self.rebuild_if_dirty();
            self.request_repaint();
        }

        // Tray click and menu callbacks are queued by the status-item thread.
        // Deliver them on this turn, before timers, so a handler can schedule
        // work that the microtask checkpoint below will flush.
        if crate::w3cos_extensions::flush_tray_events() > 0 {
            self.rebuild_if_dirty();
            self.request_repaint();
        }

        // Media-center / media-key actions are queued by the host adapter
        // thread. Deliver them on this turn so page handlers can run.
        if crate::media_session_host::flush_host_actions() > 0 {
            self.rebuild_if_dirty();
            self.request_repaint();
        }

        // A due JS timer is eligible at every native task boundary. Limiting
        // this to ResumeTimeReached starves setTimeout(0) while redraw, touch,
        // or IME polling keeps the loop in Poll/WaitCancelled turns.
        // rAF remains reserved for the rendering opportunity before paint.
        let js_ran = crate::jsdom::tick_timers() + crate::jsdom::drain_microtasks();
        if js_ran > 0 {
            self.rebuild_if_dirty();
            self.request_repaint();
        }

        #[cfg(feature = "devtools")]
        self.poll_devtools();

        #[cfg(feature = "ai-bridge")]
        self.poll_ai_bridge();

        self.microtask_checkpoint();
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, _event: ()) {
        self.process_uitest_commands();
        state::run_agent_poll_hook();
        if state::is_dirty() {
            self.rebuild_if_dirty();
            self.request_repaint();
        }
        self.microtask_checkpoint();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // android-activity registers NativeActivity input/window sources with
        // ALooper, so Wait remains immediately interruptible by touch, resize,
        // lifecycle and request_redraw wakeups. The old unconditional Poll
        // path kept android_main at 100% of one core even on a static screen.
        #[cfg(target_os = "android")]
        let _ = self.poll_viewport_inset();

        // UIKit may swallow the first redraw requested from `resumed` while
        // the CAMetalLayer is still joining the foreground scene. Keep the
        // lifecycle active until a frame has actually been submitted.
        #[cfg(target_os = "ios")]
        if self.rendering_active && !self.first_frame_presented {
            self.request_repaint();
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + std::time::Duration::from_millis(16),
            ));
            return;
        }

        let has_animation_frame = animation_frame_work_active(
            self.rendering_active,
            crate::timers::has_pending_animation_frame(),
            crate::jsdom::has_pending_animation_frame(),
        );
        let has_animations = !self.animations.is_empty()
            || crate::image_loader::has_active_animations()
            || self.kinetic_scroll.is_some()
            || !self.overscroll_states.is_empty()
            || has_animation_frame;
        // Android can coalesce request_redraw() with the redraw currently
        // being delivered. Keep one immediate turn alive while the renderer
        // or the host tree still has frame work; after it drains, static screens block
        // in ALooper again.
        let has_pending_frame_work = self.get_window().is_some()
            && (self.deferred_host_tree_scroll_commit
                || state::is_dirty()
                || host_runtime::has_pending_render()
                || self.needs_layout
                || !matches!(self.repaint_mode, RepaintMode::Clean));
        let now = Instant::now();
        let animation_deadline = has_animations.then(|| {
            self.last_frame_time.unwrap_or(now)
                + std::time::Duration::from_millis(ANIMATION_FRAME_INTERVAL_MS)
        });

        let mut timer_deadline = crate::timers::next_deadline();
        if let Some(js_deadline) = crate::jsdom::next_timer_deadline() {
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(js_deadline))
                    .unwrap_or(js_deadline),
            );
        }
        #[cfg(target_os = "android")]
        if self.focused_index.is_some_and(|index| {
            matches!(
                self.get_kind_at(index),
                Some(ComponentKind::TextInput { .. })
            )
        }) || self.viewport.keyboard_inset_bottom > 0.0
        {
            let viewport_deadline =
                now + std::time::Duration::from_millis(ANDROID_VIEWPORT_WATCHDOG_INTERVAL_MS);
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(viewport_deadline))
                    .unwrap_or(viewport_deadline),
            );
        }
        #[cfg(target_os = "ios")]
        if let Some(retry) = self.ios_ime_retry {
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(retry.deadline))
                    .unwrap_or(retry.deadline),
            );
        }
        #[cfg(target_os = "ios")]
        if let Some(poll) = self.ios_ime_viewport_poll {
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(poll.deadline))
                    .unwrap_or(poll.deadline),
            );
        }
        if let Some(network_deadline) = crate::network_information_web::next_sample_deadline() {
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(network_deadline))
                    .unwrap_or(network_deadline),
            );
        }
        if let Some(permission_deadline) = crate::permissions_web::next_sample_deadline() {
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(permission_deadline))
                    .unwrap_or(permission_deadline),
            );
        }
        if let Some(speech_deadline) = crate::speech::next_deadline() {
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(speech_deadline))
                    .unwrap_or(speech_deadline),
            );
        }
        if let Some(tts_deadline) = crate::speech_synthesis_host::next_deadline() {
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(tts_deadline))
                    .unwrap_or(tts_deadline),
            );
        }
        if state::shell_poll_soon() {
            let soon = now + Duration::from_millis(50);
            timer_deadline = Some(
                timer_deadline
                    .map(|deadline| deadline.min(soon))
                    .unwrap_or(soon),
            );
        }

        #[cfg(feature = "devtools")]
        let has_devtools = self.devtools_handle.is_some();
        #[cfg(not(feature = "devtools"))]
        let has_devtools = false;

        #[cfg(feature = "ai-bridge")]
        let has_devtools = has_devtools || self.ai_bridge_handle.is_some();

        // Keep animation cadence anchored to the previous frame start. Using
        // `now + 16ms` here adds layout/paint time to every interval and can
        // turn a 60 Hz transition into a visibly uneven 15–30 Hz sequence.
        // An overdue frame requests one immediate turn; static Android frames
        // now block in ALooper instead of spinning.
        match event_loop_schedule(
            now,
            has_pending_frame_work,
            has_animations,
            animation_deadline,
            timer_deadline,
            has_devtools,
        ) {
            EventLoopSchedule::Poll => {
                self.request_repaint();
                event_loop.set_control_flow(ControlFlow::Poll);
            }
            EventLoopSchedule::Wait => event_loop.set_control_flow(ControlFlow::Wait),
            EventLoopSchedule::WaitUntil(deadline) => {
                event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
            }
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
            eprintln!(
                "[W3C OS][WINDOW] resumed ai_port={:?}",
                std::env::var("W3COS_AI_PORT").ok()
            );
        }
        self.rendering_active = true;
        self.first_frame_presented = false;
        // The platform may preserve the Rust application while replacing or
        // discarding the mobile backing surface. A redraw request alone is
        // insufficient when the retained document is otherwise clean:
        // `paint_cpu` returns before replay and the fresh swapchain can expose
        // undefined/partially preserved pixels. Treat every resume as surface
        // damage and replay the complete PaintArtifact once.
        self.repaint_mode = RepaintMode::Full;

        #[cfg(target_os = "ios")]
        crate::uitest::maybe_start_server();

        #[cfg(all(feature = "gpu", feature = "cpu-render"))]
        {
            #[cfg(feature = "skia")]
            let prefer_gpu = !skia_backend_requested()
                && std::env::var("W3COS_RENDERER").ok().as_deref() != Some("cpu");
            #[cfg(not(feature = "skia"))]
            let prefer_gpu = std::env::var("W3COS_RENDERER").ok().as_deref() != Some("cpu");
            if prefer_gpu && self.try_init_gpu(event_loop) {
                self.using_gpu = true;
                crate::perf::set_backend("gpu");
                eprintln!("[W3C OS] renderer backend=gpu");
            } else {
                self.ensure_cpu_presenter(event_loop);
                self.using_gpu = false;
                #[cfg(feature = "skia")]
                let backend = if skia_backend_requested() {
                    #[cfg(target_os = "ios")]
                    {
                        if self
                            .cpu
                            .as_ref()
                            .is_some_and(|cpu| cpu.skia_metal.is_some())
                        {
                            "skia-metal"
                        } else {
                            "skia-raster"
                        }
                    }
                    #[cfg(target_os = "android")]
                    {
                        if self
                            .cpu
                            .as_ref()
                            .is_some_and(|cpu| cpu.skia_vulkan.is_some())
                        {
                            "skia-vulkan"
                        } else {
                            "skia-raster"
                        }
                    }
                    #[cfg(not(any(target_os = "ios", target_os = "android")))]
                    {
                        "skia-raster"
                    }
                } else {
                    "cpu"
                };
                #[cfg(not(feature = "skia"))]
                let backend = "cpu";
                crate::perf::set_backend(backend);
                eprintln!("[W3C OS] renderer backend={backend}");
            }
        }

        #[cfg(all(feature = "gpu", not(feature = "cpu-render")))]
        {
            let _ = self.try_init_gpu(event_loop);
        }

        #[cfg(feature = "cpu-render")]
        {
            #[cfg(feature = "gpu")]
            if !self.using_gpu {
                self.ensure_cpu_presenter(event_loop);
            }
            #[cfg(not(feature = "gpu"))]
            self.ensure_cpu_presenter(event_loop);
        }
        #[cfg(all(feature = "cpu-render", not(feature = "gpu")))]
        crate::perf::set_backend("cpu");

        #[cfg(all(
            feature = "skia",
            not(feature = "cpu-render"),
            not(feature = "gpu"),
            any(target_os = "ios", target_os = "android")
        ))]
        {
            self.ensure_cpu_presenter(event_loop);
            #[cfg(target_os = "ios")]
            let backend = if self
                .cpu
                .as_ref()
                .is_some_and(|cpu| cpu.skia_metal.is_some())
            {
                "skia-metal"
            } else {
                "skia-unavailable"
            };
            #[cfg(target_os = "android")]
            let backend = if self
                .cpu
                .as_ref()
                .is_some_and(|cpu| cpu.skia_vulkan.is_some())
            {
                "skia-vulkan"
            } else {
                "skia-unavailable"
            };
            crate::perf::set_backend(backend);
            eprintln!("[W3C OS] renderer backend={backend}");
        }

        #[cfg(feature = "devtools")]
        {
            if self.devtools_handle.is_none() {
                let port = std::env::var("W3COS_DEVTOOLS_PORT")
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(9229u16);
                self.devtools_handle = Some(crate::devtools::DevToolsServer::start(port));
            }
        }

        #[cfg(feature = "ai-bridge")]
        {
            if self.ai_bridge_handle.is_none() {
                if let Ok(port_str) = std::env::var("W3COS_AI_PORT") {
                    if let Ok(port) = port_str.parse::<u16>() {
                        let provider: std::sync::Arc<
                            dyn w3cos_ai_bridge::server::ScreenshotProvider,
                        > = std::sync::Arc::new(FrameCacheScreenshot);
                        self.ai_bridge_handle =
                            Some(w3cos_ai_bridge::server::start_with_provider(port, provider));
                        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                            eprintln!("[W3C OS][WINDOW] AI Bridge requested on port {port}");
                        }
                    }
                }
            }
        }

        // Mobile platforms do not consistently emit an initial resize event
        // after the surface becomes active. Always schedule the first frame.
        self.request_repaint();
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        self.rendering_active = false;
        self.first_frame_presented = false;

        #[cfg(all(any(feature = "cpu-render", feature = "skia"), target_os = "android"))]
        {
            // NativeActivity may replace its ANativeWindow after backgrounding.
            // Drop the Vulkan surface/device with the old window and rebuild
            // from the fresh raw handle on the next `resumed` callback.
            self.cpu = None;
            #[cfg(feature = "skia")]
            {
                // Skia owns process-global font/glyph/resource caches in
                // addition to the per-DirectContext cache. Once the Android
                // Vulkan context is gone, retaining those entries can make a
                // later context reuse atlas state backed by the old device.
                skia_safe::graphics::purge_all_caches();
            }
        }

        #[cfg(feature = "gpu")]
        {
            if let GpuState::Active { window, .. } =
                std::mem::replace(&mut self.gpu_state, GpuState::Suspended(None))
            {
                self.gpu_state = GpuState::Suspended(Some(window));
            }
        }
    }

    fn memory_warning(&mut self, _event_loop: &ActiveEventLoop) {
        crate::image_loader::clear_cache();
        crate::svg_renderer::clear_cache();
        crate::canvas2d::clear_surfaces();
        crate::text_layout::clear_paint_cache();
        #[cfg(feature = "cpu-render")]
        render_cpu::clear_glyph_cache();
        #[cfg(any(feature = "devtools", feature = "ai-bridge"))]
        crate::frame_cache::clear();

        #[cfg(feature = "cpu-render")]
        if let Some(cpu) = self.cpu.as_mut() {
            cpu.framebuffer = None;
            cpu.clip_masks = render_cpu::ClipMaskCache::default();
            #[cfg(all(feature = "skia", target_os = "android"))]
            if let Some(vulkan) = cpu.skia_vulkan.as_mut() {
                vulkan.purge_cached_resources();
            }
            #[cfg(feature = "skia")]
            skia_safe::graphics::purge_all_caches();
        }
        #[cfg(all(feature = "skia", not(feature = "cpu-render"), target_os = "android"))]
        if let Some(vulkan) = self.cpu.as_mut().and_then(|cpu| cpu.skia_vulkan.as_mut()) {
            vulkan.purge_cached_resources();
            skia_safe::graphics::purge_all_caches();
        }
        eprintln!("[W3C OS] released recreatable resources after memory warning");
        self.repaint_mode = RepaintMode::Full;
        self.request_repaint();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::ModifiersChanged(mods) => {
                self.modifiers = mods.state();
            }

            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.scale_factor = scale_factor;
                self.needs_layout = true;
                self.request_repaint();
            }

            WindowEvent::RedrawRequested => {
                crate::perf::begin_frame();
                // HTML's rendering opportunity: run one snapshot of native
                // and JS rAF callbacks before style/layout/paint. Callbacks
                // queued by this batch remain pending for the next frame.
                if self.rendering_active {
                    let animation_actions = crate::timers::take_animation_frame_actions();
                    for action in &animation_actions {
                        state::execute_action(action);
                    }
                    let js_animation_callbacks = crate::jsdom::run_animation_frame();
                    if !animation_actions.is_empty() || js_animation_callbacks > 0 {
                        self.rendering_microtask_checkpoint();
                    }
                }
                // Script scrollTop during rAF must land on this frame's paint
                // offset. Ordinary overflow keeps the existing layout.
                self.apply_programmatic_scroll_requests();
                // Advance the virtualizer interest window before presenting.
                // Doing this after paint permits one blank frame when a fling
                // crosses the retained overscan boundary.
                if self.active_deferred_scroll_checkpoint_due() {
                    self.flush_deferred_scroll_commit(true);
                }
                self.paint();
                self.flush_deferred_scroll_commit(false);
                crate::perf::end_frame();
                self.schedule_next_bench_repaint();
            }

            WindowEvent::Resized(_size) => {
                #[cfg(all(feature = "skia", target_os = "android"))]
                if let Some(vulkan) = self.cpu.as_mut().and_then(|cpu| cpu.skia_vulkan.as_mut()) {
                    vulkan.invalidate_swapchain();
                }
                #[cfg(feature = "gpu")]
                {
                    let resize_gpu = {
                        #[cfg(all(feature = "gpu", feature = "cpu-render"))]
                        {
                            self.using_gpu
                        }
                        #[cfg(all(feature = "gpu", not(feature = "cpu-render")))]
                        {
                            true
                        }
                        #[cfg(not(feature = "gpu"))]
                        {
                            false
                        }
                    };
                    let surface_size = self
                        .get_window_gpu()
                        .map(window_backing_size)
                        .unwrap_or(_size);
                    if resize_gpu && surface_size.width > 0 && surface_size.height > 0 {
                        if let GpuState::Active {
                            ref mut surface, ..
                        } = self.gpu_state
                        {
                            if let Some(render_cx) = self.render_cx.as_mut() {
                                render_cx.resize_surface(
                                    surface,
                                    surface_size.width,
                                    surface_size.height,
                                );
                            }
                        }
                    }
                }
                self.needs_layout = true;
                self.request_repaint();
            }

            WindowEvent::CursorMoved { position, .. } => {
                // winit gives physical pixels; convert to logical for hit testing
                self.set_pointer_logical(position.x, position.y);
                if state::shell_ink_is_active() {
                    state::shell_ink_move(self.mouse_x, self.mouse_y);
                    self.rebuild_if_dirty();
                    self.request_repaint();
                } else if self.pressed_index.is_some() || state::shell_drag_is_active() {
                    state::shell_drag_move(self.mouse_x, self.mouse_y);
                    self.rebuild_if_dirty();
                }
                // XInput2 can deliver mouse-enter before the first paint. A
                // synchronous layout here would duplicate the first-frame
                // layout of a large document. Keep the latest pointer and
                // run hit-test/hover after that frame is presented.
                if !cursor_moved_needs_layout(self.first_frame_presented) {
                    self.deferred_pre_paint_pointer = true;
                    return;
                }
                self.dispatch_cursor_moved_hover();
            }

            WindowEvent::Touch(touch) => {
                self.set_pointer_logical(touch.location.x, touch.location.y);
                match touch.phase {
                    TouchPhase::Started => {
                        // A new finger interrupts the previous fling. Commit
                        // its latest scroll offset and virtualizer interest window
                        // before starting the next gesture; dropping the
                        // kinetic state directly can strand the viewport
                        // beyond the last mounted overscan window.
                        if self.kinetic_scroll.take().is_some() {
                            self.flush_pending_sticky_counters();
                            self.finish_scroll_gesture();
                        }
                        self.last_overscroll_tick = None;
                        let now = Instant::now();
                        self.last_touch_y = Some(self.mouse_y);
                        self.touch_start_position = Some((self.mouse_x, self.mouse_y));
                        self.touch_samples.clear();
                        self.touch_samples.push_back((now, self.mouse_y));
                        self.touch_scroll_active = false;
                        self.touch_scroll_index = self.hit_test_scroll(self.mouse_x, self.mouse_y);
                        #[cfg(any(target_os = "ios", target_os = "android"))]
                        {
                            self.back_swipe_start =
                                can_start_back_swipe(self.mouse_x, crate::history::can_go_back())
                                    .then_some((self.mouse_x, self.mouse_y));
                            self.back_swipe_active = false;
                        }
                        self.pointer_pressed("touch", touch.id as i64);
                        self.touch_pointer_target = self.pressed_index;
                    }
                    TouchPhase::Moved => {
                        if state::shell_ink_is_active() {
                            state::shell_ink_move(self.mouse_x, self.mouse_y);
                            self.rebuild_if_dirty();
                            self.last_touch_y = Some(self.mouse_y);
                            self.request_repaint();
                            return;
                        }
                        #[cfg(any(target_os = "ios", target_os = "android"))]
                        if let Some((start_x, start_y)) = self.back_swipe_start {
                            let dx = self.mouse_x - start_x;
                            let dy = self.mouse_y - start_y;
                            if !self.back_swipe_active && is_horizontal_back_swipe(dx, dy) {
                                self.back_swipe_active = true;
                                if let Some(idx) = self.touch_pointer_target.take() {
                                    self.dispatch_native_pointer(
                                        idx,
                                        "cancel",
                                        touch.id as i64,
                                        "touch",
                                        -1,
                                        0,
                                        0.0,
                                    );
                                    self.rebuild_if_dirty();
                                }
                                self.pressed_index = None;
                                self.pointer_down_default_prevented = false;
                                self.touch_scroll_index = None;
                            } else if !self.back_swipe_active
                                && dy.abs() > BACK_SWIPE_SLOP
                                && dy.abs() >= dx.abs()
                            {
                                self.back_swipe_start = None;
                            }
                            if self.back_swipe_active {
                                return;
                            }
                        }
                        let pointer_target = if self.touch_scroll_active {
                            None
                        } else {
                            self.touch_pointer_target
                                .or_else(|| self.hit_test(self.mouse_x, self.mouse_y))
                        };
                        if let Some(idx) = pointer_target {
                            self.dispatch_native_pointer(
                                idx,
                                "move",
                                touch.id as i64,
                                "touch",
                                -1,
                                1,
                                0.5,
                            );
                        }
                        self.rebuild_if_dirty();
                        if let Some(last_y) = self.last_touch_y {
                            let now = Instant::now();
                            let dy = last_y - self.mouse_y;
                            self.touch_samples.push_back((now, self.mouse_y));
                            while self.touch_samples.len() > 2
                                && now.duration_since(self.touch_samples[1].0)
                                    > KINETIC_VELOCITY_WINDOW
                            {
                                self.touch_samples.pop_front();
                            }
                            let moved_beyond_slop =
                                self.touch_start_position.is_some_and(|start| {
                                    touch_moved_beyond_slop(start, (self.mouse_x, self.mouse_y))
                                });
                            if !self.touch_scroll_active && moved_beyond_slop {
                                // Losing/remapping the scroll host must not
                                // restore tap eligibility. Gesture recognition
                                // and scroll consumption are separate: any
                                // movement beyond touch slop cancels activation.
                                self.touch_scroll_active = self.touch_scroll_index.is_some();
                                if let Some(idx) = self.touch_pointer_target.take() {
                                    self.dispatch_native_pointer(
                                        idx,
                                        "cancel",
                                        touch.id as i64,
                                        "touch",
                                        -1,
                                        0,
                                        0.0,
                                    );
                                    self.rebuild_if_dirty();
                                }
                                self.pressed_index = None;
                                self.pointer_down_default_prevented = false;
                            }
                            // Pointer-event cancellation does not disable a browser's
                            // direct-manipulation pan. That policy belongs to CSS
                            // touch-action; coupling it to preventDefault here also
                            // disabled the terminal overscroll affordance.
                            if self.touch_scroll_active {
                                if let Some(index) = self.touch_scroll_index {
                                    self.touch_scroll_index =
                                        Some(self.apply_touch_scroll(index, dy));
                                    // Touch-move events can arrive in a burst
                                    // before winit delivers RedrawRequested.
                                    // Commit after saving the current scroll
                                    // host so the tree rebuild can remap it.
                                    if self.active_deferred_scroll_checkpoint_due() {
                                        self.flush_deferred_scroll_commit(true);
                                    }
                                }
                            } else {
                                self.update_hover_at_pointer();
                            }
                            self.last_touch_y = Some(self.mouse_y);
                        }
                    }
                    TouchPhase::Ended => {
                        #[cfg(any(target_os = "ios", target_os = "android"))]
                        if self.back_swipe_active {
                            let should_navigate =
                                self.back_swipe_start.is_some_and(|(start_x, _)| {
                                    self.mouse_x - start_x >= BACK_SWIPE_COMMIT_DISTANCE
                                });
                            self.back_swipe_start = None;
                            self.back_swipe_active = false;
                            self.last_touch_y = None;
                            self.touch_start_position = None;
                            self.touch_samples.clear();
                            self.touch_scroll_active = false;
                            self.touch_scroll_index = None;
                            self.touch_pointer_target = None;
                            if should_navigate && crate::history::back() {
                                self.rebuild_if_dirty();
                                self.request_repaint();
                            }
                            return;
                        }
                        #[cfg(any(target_os = "ios", target_os = "android"))]
                        {
                            self.back_swipe_start = None;
                        }
                        let moved_beyond_slop =
                            self.touch_start_position.take().is_some_and(|start| {
                                touch_moved_beyond_slop(start, (self.mouse_x, self.mouse_y))
                            });
                        if moved_beyond_slop && !self.touch_scroll_active {
                            // Some platforms coalesce the final movement into
                            // TouchPhase::Ended. Revoke activation before the
                            // release path can synthesize click.
                            if let Some(idx) = self.touch_pointer_target.take() {
                                self.dispatch_native_pointer(
                                    idx,
                                    "cancel",
                                    touch.id as i64,
                                    "touch",
                                    -1,
                                    0,
                                    0.0,
                                );
                                self.rebuild_if_dirty();
                            }
                            self.pressed_index = None;
                            self.pointer_down_default_prevented = false;
                        }
                        let release_velocity =
                            estimate_touch_velocity(&self.touch_samples, Instant::now())
                                .unwrap_or(0.0);
                        let recent_velocity = release_velocity.abs() >= KINETIC_SCROLL_MIN_VELOCITY;
                        let released_overscroll = self.touch_scroll_active
                            && self.release_active_overscroll(-release_velocity * 0.35);
                        if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                            let displacement = self
                                .overscroll_states
                                .values()
                                .map(|state| state.displacement_y.abs())
                                .fold(0.0_f32, f32::max);
                            eprintln!(
                                "[W3C OS][SCROLL] end active={} recent={} velocity={:.1} overscroll={:.1} released={}",
                                self.touch_scroll_active,
                                recent_velocity,
                                release_velocity,
                                displacement,
                                released_overscroll
                            );
                        }
                        let mut started_kinetic = false;
                        if self.touch_scroll_active && recent_velocity {
                            if let Some(index) = self.touch_scroll_index {
                                crate::uitest::set_kinetic_started(release_velocity);
                                self.kinetic_scroll = Some(KineticScroll {
                                    index,
                                    curve: MobileFlingCurve::new(release_velocity),
                                    started_at: Instant::now(),
                                    last_offset: 0.0,
                                });
                                started_kinetic = true;
                                self.request_repaint();
                            }
                        }
                        self.last_touch_y = None;
                        self.touch_samples.clear();
                        self.touch_scroll_index = None;
                        if self.touch_scroll_active {
                            self.touch_scroll_active = false;
                        } else {
                            self.pointer_released("touch", touch.id as i64);
                        }
                        self.touch_pointer_target = None;
                        // A sticky-counter commit can rebuild the flattened
                        // tree and invalidate the scroll-node index captured by
                        // the fling. Treat drag + inertia as one gesture and
                        // defer that rebuild until kinetic scrolling settles.
                        if !started_kinetic {
                            self.flush_pending_sticky_counters();
                            self.finish_scroll_gesture();
                        }
                    }
                    TouchPhase::Cancelled => {
                        let _ = state::shell_ink_end();
                        #[cfg(any(target_os = "ios", target_os = "android"))]
                        {
                            self.back_swipe_start = None;
                            self.back_swipe_active = false;
                        }
                        if let Some(idx) = self.touch_pointer_target.take() {
                            self.dispatch_native_pointer(
                                idx,
                                "cancel",
                                touch.id as i64,
                                "touch",
                                -1,
                                0,
                                0.0,
                            );
                            self.rebuild_if_dirty();
                        }
                        self.release_active_overscroll(0.0);
                        self.last_touch_y = None;
                        self.touch_start_position = None;
                        self.touch_samples.clear();
                        self.touch_scroll_active = false;
                        self.touch_scroll_index = None;
                        self.pressed_index = None;
                        self.pointer_down_default_prevented = false;
                        self.flush_pending_sticky_counters();
                        self.request_repaint();
                    }
                }
            }

            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => match state {
                ElementState::Pressed => self.pointer_pressed("mouse", 1),
                ElementState::Released => self.pointer_released("mouse", 1),
            },

            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                    eprintln!(
                        "[W3C OS][KEY] logical={:?} state={:?} text={:?}",
                        event.logical_key, event.state, event.text
                    );
                }
                if event.state == ElementState::Pressed && !event.repeat {
                    let shortcut = shell_shortcut_name(
                        &event.logical_key,
                        self.modifiers.control_key(),
                        self.modifiers.super_key(),
                    );
                    if !shortcut.is_empty() {
                        if let Some(focus_idx) = self.focused_index {
                            self.note_ime_target(focus_idx);
                        }
                        if state::shell_key(shortcut) {
                            self.apply_queued_ime_text();
                            if let Some(placeholder) = state::take_focus_placeholder() {
                                self.focus_input_placeholder(&placeholder);
                            }
                            self.rebuild_if_dirty();
                            self.request_repaint();
                            return;
                        }
                    }
                }
                if event.state == ElementState::Pressed
                    && crate::w3cos_extensions::shortcuts_active()
                    && crate::w3cos_extensions::dispatch_matching_shortcut(
                        &web_key(&event.logical_key),
                        self.modifiers.control_key(),
                        self.modifiers.alt_key(),
                        self.modifiers.shift_key(),
                        self.modifiers.super_key(),
                    )
                {
                    return;
                }
                #[cfg(target_os = "android")]
                if event.state == ElementState::Pressed
                    && matches!(event.logical_key, Key::Named(NamedKey::BrowserBack))
                    && crate::history::back()
                {
                    self.rebuild_if_dirty();
                    self.request_repaint();
                    return;
                }
                // DOM pages: keyboard events go to document.activeElement, with the
                // native focus chain only as the fallback target.
                let dom_key_target = if self.dom_mode {
                    let fallback = self.focused_index.and_then(|focus_idx| {
                        self.native_host_chain(focus_idx)
                            .first()
                            .map(|target| *target as u32)
                    });
                    crate::jsdom::keyboard_event_target(fallback)
                } else {
                    None
                };
                if let Some(target) = dom_key_target {
                    let default_prevented = crate::jsdom::dispatch_native_key(
                        target,
                        &web_key(&event.logical_key),
                        &web_code(event.physical_key),
                        event.repeat,
                        self.modifiers.alt_key(),
                        self.modifiers.control_key(),
                        self.modifiers.super_key(),
                        self.modifiers.shift_key(),
                        event.state == ElementState::Pressed,
                    );
                    self.rebuild_if_dirty();
                    if default_prevented {
                        return;
                    }
                } else if let Some(focus_idx) = self.focused_index {
                    let chain = self.native_host_chain(focus_idx);
                    let key = web_key(&event.logical_key);
                    let code = web_code(event.physical_key);
                    let default_prevented = if self.dom_mode {
                        false
                    } else {
                        host_runtime::dispatch_key_chain(
                            &chain,
                            &key,
                            &code,
                            event.repeat,
                            self.modifiers.alt_key(),
                            self.modifiers.control_key(),
                            self.modifiers.super_key(),
                            self.modifiers.shift_key(),
                            event.state == ElementState::Pressed,
                        )
                    };
                    self.rebuild_if_dirty();
                    if default_prevented {
                        return;
                    }
                }
                if event.state != ElementState::Pressed {
                    return;
                }
                // The focused DOM element may be driven by an EditContext
                // (Monaco): typed text becomes a `textupdate` there instead of
                // a native text-control edit.
                if self.dom_mode
                    && !self.modifiers.control_key()
                    && !self.modifiers.super_key()
                    && !self.modifiers.alt_key()
                    && let Some(text) = event.text.as_ref()
                    && !text.is_empty()
                    && !text.chars().all(|c| c.is_control())
                    && crate::jsdom::deliver_edit_context_text(text)
                {
                    self.rebuild_if_dirty();
                    self.repaint_mode = RepaintMode::Full;
                    self.request_repaint();
                    return;
                }
                if self.dom_mode
                    && !self.modifiers.control_key()
                    && !self.modifiers.super_key()
                    && !self.modifiers.alt_key()
                    && let Some(input_type) = crate::jsdom::edit_context_input_type_for_key(
                        &web_key(&event.logical_key),
                        self.modifiers.shift_key(),
                    )
                    && crate::jsdom::deliver_edit_context_command(input_type)
                {
                    self.rebuild_if_dirty();
                    self.repaint_mode = RepaintMode::Full;
                    self.request_repaint();
                    return;
                }
                if let Some(focus_idx) = self.focused_index {
                    if let Some(kind) = self.get_kind_at(focus_idx) {
                        match kind {
                            ComponentKind::TextInput { value, .. } => {
                                let value = value.clone();
                                if self
                                    .text_composition
                                    .as_ref()
                                    .is_some_and(|composition| composition.index == focus_idx)
                                {
                                    return;
                                }
                                if !self.modifiers.control_key()
                                    && !self.modifiers.super_key()
                                    && !self.modifiers.alt_key()
                                    && let Some(name) = ime_key_name(&event.logical_key)
                                {
                                    self.note_ime_target(focus_idx);
                                    if state::shell_key(name) {
                                        self.apply_queued_ime_text();
                                        self.rebuild_if_dirty();
                                        self.request_repaint();
                                        return;
                                    }
                                }
                                if let Key::Named(NamedKey::Backspace) = event.logical_key {
                                    let next = if self.dom_mode {
                                        self.native_host_chain(focus_idx)
                                            .first()
                                            .map(|target| {
                                                crate::jsdom::text_control_value_after_edit(
                                                    *target as u32,
                                                    "",
                                                    "deleteContentBackward",
                                                )
                                            })
                                            .unwrap_or_else(|| value.clone())
                                    } else {
                                        let current = self
                                            .text_input_values
                                            .entry(focus_idx)
                                            .or_insert_with(|| value.clone())
                                            .clone();
                                        let mut chars: Vec<char> = current.chars().collect();
                                        chars.pop();
                                        chars.into_iter().collect()
                                    };
                                    if next != value {
                                        self.apply_native_text_input(
                                            focus_idx,
                                            next,
                                            "",
                                            "deleteContentBackward",
                                            false,
                                        );
                                        self.repaint_mode = RepaintMode::Full;
                                        self.request_repaint();
                                    }
                                    return;
                                }
                                if let Key::Named(NamedKey::Tab) = event.logical_key {
                                    self.focus_next(self.modifiers.shift_key());
                                    self.request_repaint();
                                    return;
                                }
                                if let Key::Named(NamedKey::Enter) = event.logical_key {
                                    let chain = self.native_host_chain(focus_idx);
                                    let is_textarea = chain.first().is_some_and(|host_id| {
                                        if self.dom_mode {
                                            crate::dom::tag_name(*host_id as u32) == "textarea"
                                        } else {
                                            host_runtime::host_local_name(*host_id)
                                                .is_some_and(|name| name == "textarea")
                                        }
                                    });
                                    if is_textarea {
                                        let next = if self.dom_mode {
                                            chain
                                                .first()
                                                .map(|target| {
                                                    crate::jsdom::text_control_value_after_edit(
                                                        *target as u32,
                                                        "\n",
                                                        "insertLineBreak",
                                                    )
                                                })
                                                .unwrap_or_else(|| value.clone())
                                        } else {
                                            let mut next = self
                                                .text_input_values
                                                .entry(focus_idx)
                                                .or_insert_with(|| value.clone())
                                                .clone();
                                            next.push('\n');
                                            next
                                        };
                                        self.apply_native_text_input(
                                            focus_idx,
                                            next,
                                            "\n",
                                            "insertLineBreak",
                                            false,
                                        );
                                    } else if let Some((code, draft)) = intent_submit_draft(
                                        &self.root,
                                        &self.text_input_values,
                                        focus_idx,
                                    ) {
                                        // Key repeat must not re-run propose. The matcher
                                        // stays off the character-input path entirely.
                                        if !event.repeat {
                                            state::execute_action_with_draft(
                                                &EventAction::Invoke {
                                                    code,
                                                    input_placeholder: String::new(),
                                                },
                                                &draft,
                                            );
                                        }
                                        let refreshed = state::is_dirty();
                                        self.rebuild_if_dirty();
                                        if refreshed {
                                            sync_marked_text_inputs(
                                                &self.root,
                                                &mut self.text_input_values,
                                            );
                                        }
                                        self.repaint_after_interaction();
                                        return;
                                    } else if host_runtime::dispatch_submit_chain(&chain).is_some()
                                    {
                                        self.rebuild_if_dirty();
                                        self.repaint_after_interaction();
                                        return;
                                    }
                                    self.rebuild_if_dirty();
                                    self.repaint_after_interaction();
                                    return;
                                }
                                if let Some(ref text) = event.text {
                                    if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                                        eprintln!("[W3C OS][IME] key text={text:?}");
                                    }
                                    if !text.is_empty() && !text.chars().all(|c| c.is_control()) {
                                        let next = if self.dom_mode {
                                            self.native_host_chain(focus_idx)
                                                .first()
                                                .map(|target| {
                                                    crate::jsdom::text_control_value_after_edit(
                                                        *target as u32,
                                                        text,
                                                        "insertText",
                                                    )
                                                })
                                                .unwrap_or_else(|| {
                                                    let mut next = value.clone();
                                                    next.push_str(text);
                                                    next
                                                })
                                        } else {
                                            let mut next = self
                                                .text_input_values
                                                .entry(focus_idx)
                                                .or_insert_with(|| value.clone())
                                                .clone();
                                            next.push_str(text);
                                            next
                                        };
                                        self.apply_native_text_input(
                                            focus_idx,
                                            next,
                                            text,
                                            "insertText",
                                            false,
                                        );
                                        self.repaint_mode = RepaintMode::Full;
                                        self.request_repaint();
                                        return;
                                    }
                                }
                            }
                            ComponentKind::Button { .. } => {
                                if let Key::Named(NamedKey::Enter) | Key::Named(NamedKey::Space) =
                                    event.logical_key
                                {
                                    self.handle_click(focus_idx);
                                    return;
                                }
                                if let Key::Named(NamedKey::Tab) = event.logical_key {
                                    self.focus_next(self.modifiers.shift_key());
                                    self.request_repaint();
                                    return;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                if let Key::Named(NamedKey::Tab) = event.logical_key {
                    self.focus_next(self.modifiers.shift_key());
                    self.request_repaint();
                }
            }

            WindowEvent::Ime(ime) => {
                if self.dom_mode {
                    let (step, text) = match &ime {
                        winit::event::Ime::Preedit(text, _) => ("preedit", text.as_str()),
                        winit::event::Ime::Commit(text) => ("commit", text.as_str()),
                        winit::event::Ime::Enabled | winit::event::Ime::Disabled => ("end", ""),
                    };
                    if crate::jsdom::deliver_edit_context_ime(step, text) {
                        self.rebuild_if_dirty();
                        self.repaint_mode = RepaintMode::Full;
                        self.request_repaint();
                        self.microtask_checkpoint();
                        return;
                    }
                }
                if let Some(focus_idx) = self.focused_index {
                    let Some(ComponentKind::TextInput { value, .. }) = self.get_kind_at(focus_idx)
                    else {
                        return;
                    };
                    let fallback_value = value.clone();
                    match ime {
                        winit::event::Ime::Enabled => {
                            if self.text_composition.is_none() {
                                let base_value = self
                                    .text_input_values
                                    .get(&focus_idx)
                                    .cloned()
                                    .unwrap_or(fallback_value);
                                self.text_composition = Some(TextCompositionState {
                                    index: focus_idx,
                                    base_value,
                                    data: String::new(),
                                });
                                self.dispatch_native_composition(focus_idx, "start", "");
                            }
                        }
                        winit::event::Ime::Preedit(preedit, _) => {
                            if self.text_composition.is_none() {
                                let base_value = self
                                    .text_input_values
                                    .get(&focus_idx)
                                    .cloned()
                                    .unwrap_or(fallback_value);
                                self.text_composition = Some(TextCompositionState {
                                    index: focus_idx,
                                    base_value,
                                    data: String::new(),
                                });
                                self.dispatch_native_composition(focus_idx, "start", "");
                            }
                            let Some(composition) = self.text_composition.as_mut() else {
                                return;
                            };
                            composition.data = preedit.clone();
                            let mut next = composition.base_value.clone();
                            next.push_str(&preedit);
                            self.dispatch_native_composition(focus_idx, "update", &preedit);
                            self.apply_native_text_input(
                                focus_idx,
                                next,
                                &preedit,
                                "insertCompositionText",
                                true,
                            );
                            self.repaint_mode = RepaintMode::Full;
                            self.request_repaint();
                        }
                        winit::event::Ime::Commit(commit) => {
                            let base_value = self
                                .text_composition
                                .take()
                                .map(|composition| composition.base_value)
                                .or_else(|| self.text_input_values.get(&focus_idx).cloned())
                                .unwrap_or(fallback_value);
                            self.dispatch_native_composition(focus_idx, "end", &commit);
                            let next = if self.dom_mode {
                                self.native_host_chain(focus_idx)
                                    .first()
                                    .map(|target| {
                                        crate::jsdom::text_control_value_after_edit(
                                            *target as u32,
                                            &commit,
                                            "insertFromComposition",
                                        )
                                    })
                                    .unwrap_or_else(|| {
                                        let mut next = base_value;
                                        next.push_str(&commit);
                                        next
                                    })
                            } else {
                                let mut next = base_value;
                                next.push_str(&commit);
                                next
                            };
                            self.apply_native_text_input(
                                focus_idx,
                                next,
                                &commit,
                                "insertFromComposition",
                                false,
                            );
                            self.repaint_mode = RepaintMode::Full;
                            self.request_repaint();
                        }
                        winit::event::Ime::Disabled => {
                            if let Some(composition) = self.text_composition.take() {
                                self.dispatch_native_composition(
                                    focus_idx,
                                    "end",
                                    &composition.data,
                                );
                            }
                        }
                    }
                }
            }

            WindowEvent::Focused(focused) => {
                if std::env::var_os("W3COS_INPUT_TRACE").is_some() {
                    eprintln!("[W3C OS][FOCUS] {focused}");
                }
            }

            WindowEvent::MouseWheel { delta, .. } => {
                let (delta_x, delta_y, delta_mode, scroll_y) = match delta {
                    MouseScrollDelta::LineDelta(x, y) => (-x, -y, 1, -y * 24.0),
                    MouseScrollDelta::PixelDelta(pos) => {
                        (-pos.x as f32, -pos.y as f32, 0, -pos.y as f32)
                    }
                };
                self.ensure_layout();
                let prevented = self
                    .hit_test(self.mouse_x, self.mouse_y)
                    .is_some_and(|idx| {
                        host_runtime::dispatch_wheel_chain(
                            &self.native_host_chain(idx),
                            self.mouse_x,
                            self.mouse_y,
                            delta_x,
                            delta_y,
                            delta_mode,
                            self.modifiers.alt_key(),
                            self.modifiers.control_key(),
                            self.modifiers.super_key(),
                            self.modifiers.shift_key(),
                        )
                    });
                self.rebuild_if_dirty();
                if !prevented {
                    self.scroll_at_pointer(scroll_y);
                }
            }

            _ => {}
        }
        self.microtask_checkpoint();
    }
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

fn offset_layout_y(
    inset_top: f32,
    layout_cache: &mut [(LayoutRect, usize)],
    scrollable: &mut [(usize, LayoutRect, ScrollExtent)],
    clip_only: &mut [(usize, LayoutRect)],
) {
    if inset_top <= 0.0 {
        return;
    }
    for (rect, _) in layout_cache.iter_mut() {
        rect.y += inset_top;
    }
    for (_, rect, _) in scrollable.iter_mut() {
        rect.y += inset_top;
    }
    for (_, rect) in clip_only.iter_mut() {
        rect.y += inset_top;
    }
}

/// CSS Scroll Snap Level 2 `scroll-initial-target`: the first rendered target
/// in tree order establishes the initial position of its nearest scrollport.
/// A late target is honored until the user manually scrolls that container.
fn apply_initial_scroll_targets(
    flat: &[layout::FlatNodeInfo<'_>],
    layout_cache: &[(LayoutRect, usize)],
    scrollable_nodes: &[(usize, LayoutRect, ScrollExtent)],
    scroll_ancestor: &[Option<usize>],
    scroll_offsets: &mut HashMap<usize, (f32, f32)>,
    initialized: &mut HashSet<usize>,
    user_scrolled: &mut HashSet<usize>,
) {
    let rects: HashMap<usize, LayoutRect> = layout_cache
        .iter()
        .map(|(rect, index)| (*index, *rect))
        .collect();
    let scrollports: HashMap<usize, (LayoutRect, ScrollExtent)> = scrollable_nodes
        .iter()
        .map(|(index, rect, extent)| (*index, (*rect, *extent)))
        .collect();
    let active_scrollports: HashSet<usize> = scrollports.keys().copied().collect();
    initialized.retain(|index| active_scrollports.contains(index));
    user_scrolled.retain(|index| active_scrollports.contains(index));

    let mut claimed_scrollports = HashSet::new();
    for (target_index, node) in flat.iter().enumerate() {
        if node.style.scroll_initial_target() != w3cos_std::style::ScrollInitialTarget::Nearest
            || !layout::is_node_visible(flat, target_index)
        {
            continue;
        }
        let Some(mut scroll_index) = scroll_ancestor.get(target_index).copied().flatten() else {
            continue;
        };
        while !scrollports.contains_key(&scroll_index) {
            let Some(parent_index) = scroll_ancestor.get(scroll_index).copied().flatten() else {
                break;
            };
            scroll_index = parent_index;
        }
        let (Some(target_rect), Some((scroll_rect, extent))) = (
            rects.get(&target_index).copied(),
            scrollports.get(&scroll_index).copied(),
        ) else {
            continue;
        };
        if !claimed_scrollports.insert(scroll_index) || user_scrolled.contains(&scroll_index) {
            continue;
        }
        let y = initial_scroll_target_offset(target_rect.y, scroll_rect.y, extent.max_y);
        let x = scroll_offsets
            .get(&scroll_index)
            .map(|(x, _)| *x)
            .unwrap_or(0.0);
        if initialized.contains(&scroll_index)
            && scroll_offsets
                .get(&scroll_index)
                .is_some_and(|(_, current_y)| y <= *current_y + 0.01)
        {
            continue;
        }
        scroll_offsets.insert(scroll_index, (x, y));
        initialized.insert(scroll_index);
    }
}

fn initial_scroll_target_offset(target_y: f32, scrollport_y: f32, max_y: f32) -> f32 {
    (target_y - scrollport_y).clamp(0.0, max_y)
}

#[cfg(test)]
mod scroll_physics_tests {
    use super::*;

    #[test]
    fn document_fallback_finds_scrolled_in_targets_below_initial_viewport() {
        let button_rect = LayoutRect {
            x: 24.0,
            y: 920.0,
            width: 120.0,
            height: 44.0,
        };
        let targets = vec![
            HitNode {
                rect: button_rect,
                index: 2,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
            HitNode {
                rect: button_rect,
                index: 3,
                is_interactive: true,
                is_host_target: true,
                is_focusable: false,
                is_native_host: false,
            },
            HitNode {
                rect: button_rect,
                index: 4,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
        ];
        let grid = SpatialGrid::build(&targets, 375.0, 812.0);
        let parents = [None; 5];
        let scroll_ancestors = [None, None, Some(1), Some(1), None];

        assert_eq!(grid.query(40.0, 940.0, &targets, &parents), None);
        assert_eq!(
            SpatialGrid::query_document(
                40.0,
                940.0,
                &targets,
                &parents,
                Some((1, &scroll_ancestors)),
            ),
            Some(2)
        );
    }

    #[test]
    fn document_fallback_accepts_targets_inside_nested_clip_owners() {
        let button_rect = LayoutRect {
            x: 24.0,
            y: 920.0,
            width: 120.0,
            height: 44.0,
        };
        let targets = vec![HitNode {
            rect: button_rect,
            index: 3,
            is_interactive: true,
            is_host_target: true,
            is_focusable: true,
            is_native_host: false,
        }];
        let parents = [None; 4];
        // The button is clipped by node 2, which is itself inside scroll host 1.
        let scroll_ancestors = [None, None, Some(1), Some(2)];

        assert_eq!(
            SpatialGrid::query_document(
                40.0,
                940.0,
                &targets,
                &parents,
                Some((1, &scroll_ancestors)),
            ),
            Some(3)
        );
    }

    #[test]
    fn pointer_hittable_rejects_hidden_and_pointer_events_none() {
        use w3cos_std::style::{PointerEvents, Style, Visibility};
        let mut style = Style::default();
        assert!(style_is_pointer_hittable(&style));
        style.set_visibility(Visibility::Hidden);
        assert!(!style_is_pointer_hittable(&style));
        style.set_visibility(Visibility::Collapse);
        assert!(!style_is_pointer_hittable(&style));
        style.set_visibility(Visibility::Visible);
        style.set_pointer_events(PointerEvents::None);
        assert!(!style_is_pointer_hittable(&style));
        style.set_pointer_events(PointerEvents::Auto);
        assert!(style_is_pointer_hittable(&style));
    }

    #[test]
    fn same_layer_hit_order_prefers_controls_over_delegated_hosts() {
        let rect = LayoutRect {
            x: 20.0,
            y: 20.0,
            width: 120.0,
            height: 44.0,
        };
        let broad_host = HitNode {
            rect,
            index: 8,
            is_interactive: true,
            is_host_target: true,
            is_focusable: false,
            is_native_host: false,
        };
        let button = HitNode {
            rect,
            index: 3,
            is_interactive: true,
            is_host_target: true,
            is_focusable: true,
            is_native_host: false,
        };
        let paint_z = [0; 9];

        assert!(hit_test_order_key(&button, &paint_z) > hit_test_order_key(&broad_host, &paint_z));
    }

    #[test]
    fn fixed_auto_multicol_hit_regions_keep_identity_and_remove_logical_overflow() {
        use crate::paint_artifact::ColumnFragment;
        let rect = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 15.0,
            height: 250.0,
        };
        let node = HitNode {
            rect,
            index: 0,
            is_interactive: true,
            is_host_target: true,
            is_focusable: true,
            is_native_host: false,
        };
        let mut artifact = PaintArtifact::default();
        artifact.column_fragments = vec![
            (0..3)
                .map(|column| ColumnFragment {
                    visual_rect: LayoutRect {
                        x: column as f32 * 100.0,
                        y: 0.0,
                        width: 15.0,
                        height: if column == 2 { 50.0 } else { 100.0 },
                    },
                    translate_x: column as f32 * 100.0,
                    translate_y: -(column as f32 * 100.0),
                    clip_top: 0.0,
                    clip_bottom: 100.0,
                })
                .collect(),
        ];
        let hits = physical_column_hit_nodes(vec![node.clone(), node], &artifact);
        assert_eq!(hits.len(), 3, "retained fragments must not expand twice");
        assert!(hits.iter().all(|hit| hit.index == 0 && hit.is_focusable));
        let grid = SpatialGrid::build(&hits, 300.0, 300.0);
        for x in [5.0, 105.0, 205.0] {
            assert_eq!(grid.query(x, 25.0, &hits, &[None]), Some(0));
        }
        assert_eq!(grid.query(205.0, 75.0, &hits, &[None]), None);
        assert_eq!(grid.query(5.0, 150.0, &hits, &[None]), None);
    }

    #[test]
    fn hit_order_prefers_dom_host_over_higher_z_lowered_button_node() {
        let rect = LayoutRect {
            x: 20.0,
            y: 20.0,
            width: 120.0,
            height: 44.0,
        };
        let dom_button = HitNode {
            rect,
            index: 3,
            is_interactive: true,
            is_host_target: true,
            is_focusable: true,
            is_native_host: true,
        };
        let lowered_button = HitNode {
            rect,
            index: 4,
            is_interactive: true,
            is_host_target: true,
            is_focusable: true,
            is_native_host: false,
        };
        let paint_z = [0, 0, 0, 0, 10];

        assert!(
            hit_test_order_key(&dom_button, &paint_z)
                > hit_test_order_key(&lowered_button, &paint_z)
        );
    }

    #[test]
    fn viewport_grid_prefers_control_over_later_delegated_host() {
        let rect = LayoutRect {
            x: 20.0,
            y: 20.0,
            width: 120.0,
            height: 44.0,
        };
        let targets = vec![
            HitNode {
                rect,
                index: 3,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
            HitNode {
                rect,
                index: 8,
                is_interactive: true,
                is_host_target: true,
                is_focusable: false,
                is_native_host: false,
            },
        ];
        let grid = SpatialGrid::build(&targets, 375.0, 812.0);
        let parents = [None; 9];

        assert_eq!(grid.query(40.0, 40.0, &targets, &parents), Some(3));
    }

    #[test]
    fn viewport_grid_prefers_focusable_dom_host_over_lowered_button_node() {
        let rect = LayoutRect {
            x: 20.0,
            y: 20.0,
            width: 120.0,
            height: 44.0,
        };
        let targets = vec![
            HitNode {
                rect,
                index: 3,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: true,
            },
            HitNode {
                rect,
                index: 4,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
        ];
        let grid = SpatialGrid::build(&targets, 375.0, 812.0);
        let parents = [None; 5];

        assert_eq!(grid.query(40.0, 40.0, &targets, &parents), Some(3));
    }

    #[test]
    fn viewport_grid_prefers_deepest_overlapping_button_after_rebuild() {
        let rect = LayoutRect {
            x: 20.0,
            y: 20.0,
            width: 120.0,
            height: 44.0,
        };
        // Layout-cache iteration can put the child before its parent, making
        // reverse insertion order alone select the parent.
        let targets = vec![
            HitNode {
                rect,
                index: 4,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
            HitNode {
                rect,
                index: 3,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
        ];
        let grid = SpatialGrid::build(&targets, 375.0, 812.0);
        let parents = [None, None, None, None, Some(3)];

        assert_eq!(grid.query(40.0, 40.0, &targets, &parents), Some(4));
    }

    #[test]
    fn document_query_prefers_deepest_overlapping_button_after_scroll() {
        let rect = LayoutRect {
            x: 20.0,
            y: 920.0,
            width: 120.0,
            height: 44.0,
        };
        let targets = vec![
            HitNode {
                rect,
                index: 4,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
            HitNode {
                rect,
                index: 3,
                is_interactive: true,
                is_host_target: true,
                is_focusable: true,
                is_native_host: false,
            },
        ];
        let parents = [None, None, None, Some(1), Some(3)];

        assert_eq!(
            SpatialGrid::query_document(40.0, 940.0, &targets, &parents, Some((1, &parents)),),
            Some(4)
        );
    }

    #[test]
    fn nested_clip_owner_inherits_outer_scroll_transform() {
        let scroll_ancestors = [None, None, Some(1), Some(2)];
        let offsets = HashMap::from([(1, (0.0, 300.0)), (2, (0.0, 0.0))]);

        assert!(has_scroll_transform(
            3,
            &scroll_ancestors,
            &offsets,
            &HashMap::new(),
        ));
    }

    #[test]
    fn back_swipe_requires_an_edge_origin_and_horizontal_intent() {
        assert!(can_start_back_swipe(5.0, true));
        assert!(!can_start_back_swipe(25.0, true));
        assert!(!can_start_back_swipe(5.0, false));
        assert!(is_horizontal_back_swipe(20.0, 4.0));
        assert!(!is_horizontal_back_swipe(10.0, 1.0));
        assert!(!is_horizontal_back_swipe(20.0, 18.0));
        assert!(96.0 >= BACK_SWIPE_COMMIT_DISTANCE);
    }

    #[test]
    fn touch_slop_cancels_tap_for_vertical_and_horizontal_drag() {
        let start = (120.0, 240.0);
        assert!(!touch_moved_beyond_slop(start, (124.0, 244.0)));
        assert!(touch_moved_beyond_slop(start, (120.0, 249.0)));
        assert!(touch_moved_beyond_slop(start, (129.0, 240.0)));
    }

    fn label_focus_dom_setup() {
        let button = crate::dom::create_element("button");
        crate::dom::set_attribute(button, "id", "one-tap");
        crate::dom::append_child(crate::dom::body_id(), button);

        let label = crate::dom::create_element("label");
        crate::dom::set_attribute(label, "id", "email-label");
        let caption = crate::dom::create_element("span");
        crate::dom::append_child(label, caption);
        let input = crate::dom::create_element("input");
        crate::dom::set_attribute(input, "id", "email-input");
        crate::dom::append_child(label, input);
        crate::dom::append_child(crate::dom::body_id(), label);
    }

    #[test]
    fn disabled_dom_host_is_not_interactive_or_focusable() {
        crate::jsdom::reset_bridge();
        let button = crate::dom::create_element("button");
        crate::dom::set_attribute(button, "disabled", "");
        let action = EventAction::NativeHost {
            id: u64::from(button),
            click: true,
            scroll: false,
            input: false,
            focus: true,
            keyboard: false,
            submit: false,
            pointer: true,
            wheel: false,
        };

        assert!(dom_host_disabled(&action));
        crate::dom::remove_attribute(button, "disabled");
        assert!(!dom_host_disabled(&action));
    }

    fn flat_index_for_dom_id(app: &App, dom_id: u32) -> usize {
        layout::pre_flatten(&app.root)
            .iter()
            .position(|node| {
                matches!(
                    node.on_click,
                    EventAction::NativeHost { id, .. } if *id == dom_id as u64
                )
            })
            .expect("DOM node must be present in the component tree")
    }

    #[test]
    fn button_does_not_focus_input_from_shared_form_ancestor() {
        crate::jsdom::reset_bridge();
        let mut app = App::new_dom(label_focus_dom_setup);
        let button = crate::dom::get_element_by_id("one-tap").unwrap();
        let label = crate::dom::get_element_by_id("email-label").unwrap();
        let input = crate::dom::get_element_by_id("email-input").unwrap();
        let button_index = flat_index_for_dom_id(&app, button);
        let label_index = flat_index_for_dom_id(&app, label);
        let input_index = flat_index_for_dom_id(&app, input);

        app.focus_dom_text_input_within_hit(button_index);
        assert_eq!(app.focused_index, None);

        app.focus_dom_text_input_within_hit(label_index);
        assert_eq!(app.focused_index, Some(input_index));
    }

    fn deferred_dom_setup() {
        let mount = crate::dom::create_element("div");
        crate::dom::append_child(crate::dom::body_id(), mount);
        let commit = w3cos_core::Value::function(move |_, _| {
            let text = crate::dom::create_text_node("mounted after host task");
            crate::dom::append_child(mount, text);
            w3cos_core::Value::Undefined
        });
        crate::jsdom::window_value()
            .call_method("setTimeout", vec![commit, w3cos_core::Value::Number(0.0)]);
    }

    #[test]
    fn dom_bootstrap_drains_deferred_initial_commit() {
        crate::jsdom::reset_bridge();
        let app = App::new_dom(deferred_dom_setup);
        let flat = layout::pre_flatten(&app.root);

        assert!(flat.iter().any(|node| matches!(
            &node.kind,
            ComponentKind::Text { content } if content == "mounted after host task"
        )));
    }

    fn microtask_dom_setup() {
        let mount = crate::dom::create_element("div");
        crate::dom::set_attribute(mount, "id", "microtask-result");
        crate::dom::append_child(crate::dom::body_id(), mount);
    }

    #[test]
    fn native_task_microtask_checkpoint_commits_dom_before_next_input() {
        crate::jsdom::reset_bridge();
        let mut app = App::new_dom(microtask_dom_setup);
        let mount = crate::dom::get_element_by_id("microtask-result").unwrap();
        crate::jsdom::queue_microtask_value(w3cos_core::Value::function(move |_, _| {
            let text = crate::dom::create_text_node("committed at task boundary");
            crate::dom::append_child(mount, text);
            w3cos_core::Value::Undefined
        }));

        assert!(!layout::pre_flatten(&app.root).iter().any(|node| matches!(
            &node.kind,
            ComponentKind::Text { content } if content == "committed at task boundary"
        )));
        assert_eq!(app.microtask_checkpoint(), 1);
        assert!(layout::pre_flatten(&app.root).iter().any(|node| matches!(
            &node.kind,
            ComponentKind::Text { content } if content == "committed at task boundary"
        )));
    }

    #[test]
    fn static_event_loop_blocks_without_background_services() {
        let now = Instant::now();
        assert_eq!(
            event_loop_schedule(now, false, false, None, None, false),
            EventLoopSchedule::Wait
        );
    }

    #[test]
    fn active_animation_uses_deadline_and_only_polls_when_overdue() {
        let now = Instant::now();
        let future = now + Duration::from_millis(16);
        assert_eq!(
            event_loop_schedule(now, false, true, Some(future), None, false),
            EventLoopSchedule::WaitUntil(future)
        );
        assert_eq!(
            event_loop_schedule(now, false, true, Some(now), None, false),
            EventLoopSchedule::Poll
        );
    }

    #[test]
    fn animation_frame_work_pauses_while_surface_is_suspended() {
        assert!(animation_frame_work_active(true, false, true));
        assert!(animation_frame_work_active(true, true, false));
        assert!(!animation_frame_work_active(false, true, true));
    }

    #[test]
    fn timer_wakeup_preempts_animation_deadline() {
        let now = Instant::now();
        let timer = now + Duration::from_millis(5);
        let animation = now + Duration::from_millis(16);
        assert_eq!(
            event_loop_schedule(now, false, true, Some(animation), Some(timer), false),
            EventLoopSchedule::WaitUntil(timer)
        );
    }

    #[test]
    fn pending_frame_work_keeps_one_immediate_turn_alive() {
        let now = Instant::now();
        assert_eq!(
            event_loop_schedule(now, true, false, None, None, false),
            EventLoopSchedule::Poll
        );
    }

    #[test]
    fn deferred_virtualizer_checkpoint_advances_before_one_viewport() {
        assert_eq!(deferred_scroll_checkpoint_distance(400.0), 200.0);
        assert_eq!(deferred_scroll_checkpoint_distance(200.0), 160.0);
        assert!(
            deferred_scroll_checkpoint_distance(812.0) < 812.0,
            "a fast fling must refresh the virtualizer interest window before it can expose a blank viewport"
        );
    }

    #[test]
    fn direct_scroll_suppresses_resize_observer_anchor_restore() {
        assert!(should_restore_host_tree_scroll_anchor(false, false));
        assert!(!should_restore_host_tree_scroll_anchor(true, false));
        assert!(!should_restore_host_tree_scroll_anchor(false, true));
    }

    #[test]
    fn text_input_delta_handles_unicode_insert_and_delete() {
        assert_eq!(
            text_input_delta("上海", "上中海"),
            ("中".to_string(), "insertText")
        );
        assert_eq!(
            text_input_delta("上海", "上"),
            ("".to_string(), "deleteContentBackward")
        );
    }

    #[test]
    fn host_tree_virtual_window_content_change_requires_full_repaint() {
        let old_root = Component::root(vec![Component::text(
            "row-56",
            w3cos_std::style::Style::default(),
        )]);
        let new_root = Component::root(vec![Component::text(
            "row-57",
            w3cos_std::style::Style::default(),
        )]);

        let old_flat = layout::pre_flatten(&old_root);
        let new_flat = layout::pre_flatten(&new_root);
        assert!(host_tree_rebuild_changes_painted_content(
            &old_flat, &new_flat
        ));
    }

    #[test]
    fn unchanged_host_tree_content_keeps_scroll_damage_path() {
        let old_root = Component::root(vec![Component::text(
            "row-56",
            w3cos_std::style::Style::default(),
        )]);
        let new_root = old_root.clone();

        let old_flat = layout::pre_flatten(&old_root);
        let new_flat = layout::pre_flatten(&new_root);
        assert!(!host_tree_rebuild_changes_painted_content(
            &old_flat, &new_flat
        ));
    }

    #[test]
    fn remounted_host_tree_with_identical_pixels_keeps_scroll_damage_path() {
        let old_root = Component::root(vec![Component::text(
            "row-56",
            w3cos_std::style::Style::default(),
        )]);
        let new_root = Component::root(vec![Component::text(
            "row-56",
            w3cos_std::style::Style::default(),
        )]);

        let old_flat = layout::pre_flatten(&old_root);
        let new_flat = layout::pre_flatten(&new_root);
        assert!(!host_tree_rebuild_changes_painted_content(
            &old_flat, &new_flat
        ));
    }

    #[test]
    fn svg_revision_changes_pixels_without_changing_layout_shape() {
        let old_root = Component::root(vec![Component::svg_document(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="red"/></svg>"#,
            64,
            32,
            w3cos_std::style::Style::default(),
        )]);
        let new_root = Component::root(vec![Component::svg_document(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="blue"/></svg>"#,
            64,
            32,
            w3cos_std::style::Style::default(),
        )]);

        let old_flat = layout::pre_flatten(&old_root);
        let new_flat = layout::pre_flatten(&new_root);
        assert!(layout::layout_shape_unchanged(&old_flat, &new_flat));
        assert!(host_tree_rebuild_changes_painted_content(
            &old_flat, &new_flat
        ));
    }

    #[test]
    fn touch_velocity_uses_recent_motion_window_instead_of_last_delta() {
        let now = Instant::now();
        let samples = VecDeque::from([
            (now - Duration::from_millis(120), 300.0),
            (now - Duration::from_millis(40), 200.0),
            (now - Duration::from_millis(5), 198.0),
        ]);

        let velocity = estimate_touch_velocity(&samples, now).unwrap();
        assert!(velocity > 800.0);
    }

    #[test]
    fn stale_touch_motion_does_not_start_kinetic_scroll() {
        let now = Instant::now();
        let samples = VecDeque::from([
            (now - Duration::from_millis(300), 300.0),
            (now - Duration::from_millis(200), 200.0),
        ]);

        assert_eq!(estimate_touch_velocity(&samples, now), None);
    }

    #[test]
    fn ordinary_programmatic_scroll_reuses_layout() {
        assert!(!programmatic_scroll_needs_layout(false, false));
        assert!(programmatic_scroll_needs_layout(true, false));
        assert!(programmatic_scroll_needs_layout(false, true));
    }

    #[test]
    fn stale_offset_above_new_extent_does_not_consume_kinetic_delta() {
        let (base, next, applied) = bounded_scroll_step(140.0, -20.0, 100.0);
        assert_eq!(base, 100.0);
        assert_eq!(next, 80.0);
        assert_eq!(applied, -20.0);
    }

    #[test]
    fn large_offset_rounding_is_not_treated_as_a_scroll_boundary() {
        let requested = -23.666_f32;
        let (_, _, applied) = bounded_scroll_step(78_142.68, requested, 78_466.0);
        assert!((requested - applied).abs() <= SCROLL_CHAIN_EPSILON);
    }

    #[test]
    fn hidden_clip_owner_does_not_receive_scroll_chain_delta() {
        let rect = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 375.0,
            height: 600.0,
        };
        let scrollable = vec![(
            2,
            rect,
            ScrollExtent {
                max_x: 0.0,
                max_y: 1_000.0,
            },
        )];
        let ancestors = vec![None, None, Some(1)];

        assert_eq!(direct_scroll_chain_parent(2, &ancestors, &scrollable), None);
    }

    #[test]
    fn direct_scrollable_owner_receives_scroll_chain_delta() {
        let rect = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 375.0,
            height: 600.0,
        };
        let scrollable = vec![
            (
                1,
                rect,
                ScrollExtent {
                    max_x: 0.0,
                    max_y: 500.0,
                },
            ),
            (
                2,
                rect,
                ScrollExtent {
                    max_x: 0.0,
                    max_y: 1_000.0,
                },
            ),
        ];
        let ancestors = vec![None, None, Some(1)];

        assert_eq!(
            direct_scroll_chain_parent(2, &ancestors, &scrollable),
            Some(1)
        );
    }

    #[test]
    fn initial_scroll_target_aligns_block_start() {
        assert_eq!(initial_scroll_target_offset(640.0, 80.0, 2_000.0), 560.0);
    }

    #[test]
    fn initial_scroll_target_clamps_tail_to_scroll_end() {
        assert_eq!(
            initial_scroll_target_offset(2_400.0, 80.0, 2_000.0),
            2_000.0
        );
    }

    #[test]
    fn first_initial_scroll_target_in_tree_order_wins() {
        let target_style = {
            let mut __style = w3cos_std::style::Style::default();
            __style.set_scroll_initial_target(w3cos_std::style::ScrollInitialTarget::Nearest);
            __style
        };
        let root = Component::root(vec![Component::column(
            {
                let mut __style = w3cos_std::style::Style::default();
                __style.set_overflow(w3cos_std::style::Overflow::Scroll);
                __style
            },
            vec![
                Component::boxed(target_style.clone(), vec![]),
                Component::boxed(target_style, vec![]),
            ],
        )]);
        let flat = layout::pre_flatten(&root);
        let layout_cache = vec![
            (
                LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 375.0,
                    height: 500.0,
                },
                1,
            ),
            (
                LayoutRect {
                    x: 0.0,
                    y: 700.0,
                    width: 1.0,
                    height: 1.0,
                },
                2,
            ),
            (
                LayoutRect {
                    x: 0.0,
                    y: 1_400.0,
                    width: 1.0,
                    height: 1.0,
                },
                3,
            ),
        ];
        let scrollable = vec![(
            1,
            layout_cache[0].0,
            ScrollExtent {
                max_x: 0.0,
                max_y: 1_000.0,
            },
        )];
        let ancestors = vec![None, None, Some(1), Some(1)];
        let mut offsets = HashMap::new();
        let mut initialized = HashSet::new();
        let mut user_scrolled = HashSet::new();

        apply_initial_scroll_targets(
            &flat,
            &layout_cache,
            &scrollable,
            &ancestors,
            &mut offsets,
            &mut initialized,
            &mut user_scrolled,
        );

        assert_eq!(offsets.get(&1), Some(&(0.0, 700.0)));
        assert!(initialized.contains(&1));
    }

    #[test]
    fn initial_scroll_target_follows_late_content_growth() {
        let target_style = {
            let mut __style = w3cos_std::style::Style::default();
            __style.set_scroll_initial_target(w3cos_std::style::ScrollInitialTarget::Nearest);
            __style
        };
        let root = Component::root(vec![Component::column(
            w3cos_std::style::Style::default(),
            vec![Component::boxed(target_style, vec![])],
        )]);
        let flat = layout::pre_flatten(&root);
        let viewport = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 375.0,
            height: 500.0,
        };
        let scrollable = vec![(
            1,
            viewport,
            ScrollExtent {
                max_x: 0.0,
                max_y: 400.0,
            },
        )];
        let ancestors = vec![None, None, Some(1)];
        let mut offsets = HashMap::new();
        let mut initialized = HashSet::new();
        let mut user_scrolled = HashSet::new();

        apply_initial_scroll_targets(
            &flat,
            &[
                (viewport, 1),
                (
                    LayoutRect {
                        y: 120.0,
                        ..viewport
                    },
                    2,
                ),
            ],
            &scrollable,
            &ancestors,
            &mut offsets,
            &mut initialized,
            &mut user_scrolled,
        );
        apply_initial_scroll_targets(
            &flat,
            &[
                (viewport, 1),
                (
                    LayoutRect {
                        y: 360.0,
                        ..viewport
                    },
                    2,
                ),
            ],
            &scrollable,
            &ancestors,
            &mut offsets,
            &mut initialized,
            &mut user_scrolled,
        );

        assert_eq!(offsets.get(&1), Some(&(0.0, 360.0)));
    }

    #[test]
    fn late_initial_scroll_target_does_not_override_user_scroll() {
        let target_style = {
            let mut __style = w3cos_std::style::Style::default();
            __style.set_scroll_initial_target(w3cos_std::style::ScrollInitialTarget::Nearest);
            __style
        };
        let root = Component::root(vec![Component::column(
            w3cos_std::style::Style::default(),
            vec![Component::boxed(target_style, vec![])],
        )]);
        let flat = layout::pre_flatten(&root);
        let viewport = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 375.0,
            height: 500.0,
        };
        let layout_cache = vec![(viewport, 1), (viewport, 2)];
        let scrollable = vec![(
            1,
            viewport,
            ScrollExtent {
                max_x: 0.0,
                max_y: 1_000.0,
            },
        )];
        let ancestors = vec![None, None, Some(1)];
        let mut offsets = HashMap::from([(1, (0.0, 120.0))]);
        let mut initialized = HashSet::new();
        let mut user_scrolled = HashSet::from([1]);

        apply_initial_scroll_targets(
            &flat,
            &layout_cache,
            &scrollable,
            &ancestors,
            &mut offsets,
            &mut initialized,
            &mut user_scrolled,
        );

        assert_eq!(offsets.get(&1), Some(&(0.0, 120.0)));
        assert!(!initialized.contains(&1));
    }

    #[test]
    fn sticky_scroll_follows_flow_then_clamps_to_top_inset() {
        let owner = LayoutRect {
            x: 0.0,
            y: 180.0,
            width: 100.0,
            height: 40.0,
        };
        let scrollport = LayoutRect {
            x: 0.0,
            y: 80.0,
            width: 100.0,
            height: 200.0,
        };
        assert_eq!(
            sticky_scroll_offset(owner, scrollport, Some(12.0), None, 40.0),
            40.0
        );
        assert_eq!(
            sticky_scroll_offset(owner, scrollport, Some(12.0), None, 140.0),
            88.0
        );
    }

    #[test]
    fn sticky_bottom_pins_to_scrollport_end_then_follows_flow() {
        let owner = LayoutRect {
            x: 0.0,
            y: 500.0,
            width: 100.0,
            height: 48.0,
        };
        let scrollport = LayoutRect {
            x: 0.0,
            y: 100.0,
            width: 100.0,
            height: 300.0,
        };
        assert_eq!(
            sticky_scroll_offset(owner, scrollport, None, Some(0.0), 0.0),
            148.0
        );
        assert_eq!(
            sticky_scroll_offset(owner, scrollport, None, Some(0.0), 240.0),
            240.0
        );
    }

    #[test]
    fn sticky_skips_clip_only_ancestor_to_find_scrollport() {
        let scrollport = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 100.0,
        };
        let scrollable = ScrollClipRects::from_entries([(1, scrollport)]);
        let ancestors = vec![None, None, Some(1), Some(2)];
        assert_eq!(
            nearest_scrollable_ancestor(Some(2), &ancestors, &scrollable),
            Some(1)
        );
    }

    #[test]
    fn sticky_nested_scroller_wins_over_feed_at_visual_position() {
        let extent = ScrollExtent {
            max_x: 0.0,
            max_y: 1_000.0,
        };
        let scrollable = vec![
            (
                0,
                LayoutRect {
                    x: 0.0,
                    y: 80.0,
                    width: 375.0,
                    height: 700.0,
                },
                extent,
            ),
            (
                1,
                LayoutRect {
                    x: 20.0,
                    y: 600.0,
                    width: 335.0,
                    height: 400.0,
                },
                extent,
            ),
        ];
        let scroll_info = vec![
            None,
            Some((
                0.0,
                500.0,
                LayoutRect {
                    x: 20.0,
                    y: 100.0,
                    width: 335.0,
                    height: 400.0,
                },
            )),
        ];

        assert_eq!(
            topmost_scroll_node_at(100.0, 180.0, &scrollable, &scroll_info, &[0, 20], &[]),
            Some(1)
        );
        assert_eq!(
            topmost_scroll_node_at(10.0, 180.0, &scrollable, &scroll_info, &[0, 20], &[]),
            Some(0)
        );
    }

    #[test]
    fn overlay_without_scroll_extent_blocks_page_scroll_below() {
        let extent = ScrollExtent {
            max_x: 0.0,
            max_y: 1_000.0,
        };
        let feed = vec![(
            0,
            LayoutRect {
                x: 0.0,
                y: 80.0,
                width: 375.0,
                height: 700.0,
            },
            extent,
        )];
        let drawer = [(
            1,
            LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 800.0,
            },
        )];

        assert_eq!(
            topmost_scroll_node_at(150.0, 400.0, &feed, &[None], &[0, 100], &drawer),
            None
        );
        assert_eq!(
            topmost_scroll_node_at(350.0, 400.0, &feed, &[None], &[0, 100], &drawer),
            Some(0)
        );
    }

    #[test]
    fn clip_only_descendants_keep_outer_scroll_transform() {
        let mut feed_style = w3cos_std::Style::default();
        feed_style.set_overflow(w3cos_std::style::Overflow::Scroll);
        let mut clip_style = w3cos_std::Style::default();
        clip_style.set_overflow(w3cos_std::style::Overflow::Hidden);
        let root = Component::root(vec![Component::column(
            feed_style,
            vec![Component::column(
                clip_style,
                vec![Component::column(w3cos_std::Style::default(), vec![])],
            )],
        )]);
        let flat = layout::pre_flatten(&root);
        let feed_rect = LayoutRect {
            x: 0.0,
            y: 100.0,
            width: 375.0,
            height: 600.0,
        };
        let clip_rect = LayoutRect {
            x: 10.0,
            y: 300.0,
            width: 355.0,
            height: 180.0,
        };
        let scroll_info = build_scroll_info_fast(
            &[None, None, Some(1), Some(2)],
            &[(
                1,
                feed_rect,
                ScrollExtent {
                    max_x: 0.0,
                    max_y: 1_000.0,
                },
            )],
            &[(2, clip_rect)],
            &HashMap::from([(1, (0.0, 250.0))]),
            &HashMap::new(),
            &[(feed_rect, 1), (clip_rect, 2), (clip_rect, 3)],
            &flat,
            None,
            375.0,
            700.0,
        );

        let (_, sy, visual_clip) = scroll_info[3].unwrap();
        assert_eq!(sy, 250.0);
        assert_eq!(visual_clip.y, 100.0);
    }

    #[test]
    fn compositor_overflow_clip_excludes_the_border_for_scroll_and_hidden() {
        let border_box = LayoutRect {
            x: 10.0,
            y: 20.0,
            width: 110.0,
            height: 30.0,
        };
        let expected = LayoutRect {
            x: 15.0,
            y: 25.0,
            width: 100.0,
            height: 20.0,
        };
        for overflow in [
            w3cos_std::style::Overflow::Hidden,
            w3cos_std::style::Overflow::Scroll,
        ] {
            let root = Component::root(vec![Component::column(
                {
                    let mut __style = w3cos_std::Style::default();
                    __style.display = w3cos_std::style::Display::Block;
                    __style.set_overflow(overflow);
                    __style.set_border_width(5.0);
                    __style
                },
                vec![Component::column(w3cos_std::Style::default(), vec![])],
            )]);
            let flat = layout::pre_flatten(&root);
            let scrollable = if overflow == w3cos_std::style::Overflow::Scroll {
                vec![(
                    1,
                    border_box,
                    ScrollExtent {
                        max_x: 0.0,
                        max_y: 10.0,
                    },
                )]
            } else {
                Vec::new()
            };
            let clip_only = if overflow == w3cos_std::style::Overflow::Hidden {
                vec![(1, border_box)]
            } else {
                Vec::new()
            };
            let scroll_info = build_scroll_info_fast(
                &[None, None, Some(1)],
                &scrollable,
                &clip_only,
                &HashMap::new(),
                &HashMap::new(),
                &[(border_box, 1), (border_box, 2)],
                &flat,
                None,
                800.0,
                600.0,
            );
            assert_eq!(scroll_info[2].unwrap().2, expected, "{overflow:?}");
        }
    }

    #[test]
    fn clip_only_descendants_follow_their_sticky_owner() {
        let mut feed_style = w3cos_std::Style::default();
        feed_style.set_overflow(w3cos_std::style::Overflow::Scroll);
        let mut sticky_style = w3cos_std::Style::default();
        sticky_style.position = w3cos_std::style::Position::Sticky;
        sticky_style.set_top(w3cos_std::style::Dimension::Px(0.0));
        let mut clip_style = w3cos_std::Style::default();
        clip_style.set_overflow(w3cos_std::style::Overflow::Hidden);
        let root = Component::root(vec![Component::column(
            feed_style,
            vec![Component::column(
                sticky_style,
                vec![Component::column(
                    clip_style,
                    vec![Component::column(w3cos_std::Style::default(), vec![])],
                )],
            )],
        )]);
        let flat = layout::pre_flatten(&root);
        let feed_rect = LayoutRect {
            x: 0.0,
            y: 100.0,
            width: 375.0,
            height: 600.0,
        };
        let sticky_rect = LayoutRect {
            x: 10.0,
            y: 300.0,
            width: 355.0,
            height: 180.0,
        };
        let clip_rect = sticky_rect;
        let layout_cache = vec![
            (feed_rect, 1),
            (sticky_rect, 2),
            (clip_rect, 3),
            (clip_rect, 4),
        ];
        let scrollable = vec![(
            1,
            feed_rect,
            ScrollExtent {
                max_x: 0.0,
                max_y: 1_000.0,
            },
        )];
        let scroll_ancestor = vec![None, None, Some(1), Some(1), Some(3)];
        let scroll_info = build_scroll_info_fast(
            &scroll_ancestor,
            &scrollable,
            &[(3, clip_rect)],
            &HashMap::from([(1, (0.0, 250.0))]),
            &HashMap::new(),
            &layout_cache,
            &flat,
            None,
            375.0,
            700.0,
        );

        let (_, sy, visual_clip) = scroll_info[4].unwrap();
        assert_eq!(sy, 200.0);
        assert_eq!(visual_clip.y, 100.0);

        let bouncing_scroll_info = build_scroll_info_fast(
            &scroll_ancestor,
            &scrollable,
            &[(3, clip_rect)],
            &HashMap::from([(1, (0.0, 250.0))]),
            &HashMap::from([(
                1,
                OverscrollState {
                    displacement_y: 30.0,
                    velocity_y: 0.0,
                },
            )]),
            &layout_cache,
            &flat,
            None,
            375.0,
            700.0,
        );
        let (_, bouncing_sy, bouncing_clip) = bouncing_scroll_info[4].unwrap();
        assert_eq!(bouncing_sy, 170.0);
        assert_eq!(bouncing_clip.y, 130.0);
    }

    #[test]
    fn flip_transition_starts_at_previous_layout_position() {
        let mut style = w3cos_std::Style::default();
        style.set_transition(Some(w3cos_std::style::Transition {
            property: TransitionProperty::Transform,
            duration_ms: 260,
            easing: Easing::EaseOut,
            delay_ms: 0,
        }));
        let root = Component::column(style, vec![]);
        let flat = layout::pre_flatten(&root);
        let old = vec![(
            LayoutRect {
                x: 10.0,
                y: 500.0,
                width: 355.0,
                height: 60.0,
            },
            0,
        )];
        let new = vec![(
            LayoutRect {
                x: 10.0,
                y: 200.0,
                width: 355.0,
                height: 60.0,
            },
            0,
        )];
        let mut animations = Vec::new();

        let viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 700.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 0.0,
        };
        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &new,
            &old,
            viewport,
            viewport,
        );

        assert_eq!(animations.len(), 1);
        match &animations[0] {
            ActiveAnimation::Transform { from, to, .. } => {
                assert_eq!(from.translate_y, 300.0);
                assert_eq!(to.translate_y, 0.0);
            }
            _ => panic!("expected FLIP transform animation"),
        }
    }

    #[test]
    fn animated_parent_translation_moves_entire_subtree() {
        let root = Component::root(vec![Component::column(
            w3cos_std::Style::default(),
            vec![Component::text("drawer child", w3cos_std::Style::default())],
        )]);
        let flat = layout::pre_flatten(&root);
        let now = Instant::now();
        let animations = vec![ActiveAnimation::Transform {
            target_id: flat[1].stable_id,
            node_index: 1,
            from: Transform2D {
                translate_x: -300.0,
                ..Transform2D::IDENTITY
            },
            to: Transform2D::IDENTITY,
            start: now,
            duration_ms: 280.0,
            delay_ms: 0.0,
            easing: Easing::Linear,
        }];

        let overrides = animated_style_overrides(&flat, &animations, now);

        assert_eq!(overrides[&1].transform().translate_x, -300.0);
        assert_eq!(overrides[&2].transform().translate_x, -300.0);
    }

    #[test]
    fn layout_transition_interpolates_height_without_scaling_content() {
        let mut style = w3cos_std::Style::default();
        style.set_transition(Some(w3cos_std::style::Transition {
            property: TransitionProperty::All,
            duration_ms: 240,
            easing: Easing::Linear,
            delay_ms: 0,
        }));
        let root = Component::column(style, vec![]);
        let flat = layout::pre_flatten(&root);
        let old = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 180.0,
            },
            0,
        )];
        let new = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 52.0,
            },
            0,
        )];
        let viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 700.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 0.0,
        };
        let mut animations = Vec::new();

        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &new,
            &old,
            viewport,
            viewport,
        );

        assert_eq!(animations.len(), 1);
        match &animations[0] {
            ActiveAnimation::LayoutHeight { from, to, .. } => {
                assert_eq!(*from, 180.0);
                assert_eq!(*to, 52.0);
            }
            _ => panic!("expected layout height animation"),
        }

        let now = Instant::now();
        if let ActiveAnimation::LayoutHeight { start, .. } = &mut animations[0] {
            *start = now - std::time::Duration::from_millis(120);
        }
        let animated = animated_layout_cache(&new, &animations, now).unwrap();
        assert!((animated[0].0.height - 116.0).abs() < 0.01);
    }

    #[test]
    fn layout_transition_retargets_from_current_sample() {
        let mut style = w3cos_std::Style::default();
        style.set_transition(Some(w3cos_std::style::Transition {
            property: TransitionProperty::All,
            duration_ms: 240,
            easing: Easing::Linear,
            delay_ms: 0,
        }));
        let root = Component::column(style, vec![]);
        let flat = layout::pre_flatten(&root);
        let expanded = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 180.0,
            },
            0,
        )];
        let compact = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 52.0,
            },
            0,
        )];
        let viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 700.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 0.0,
        };
        let now = Instant::now();
        let mut animations = Vec::new();

        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &compact,
            &expanded,
            viewport,
            viewport,
        );
        let start_at = now - std::time::Duration::from_millis(120);
        let (first_from, first_to) = match &mut animations[0] {
            ActiveAnimation::LayoutHeight {
                start, from, to, ..
            } => {
                *start = start_at;
                (*from, *to)
            }
            _ => panic!("expected layout height animation"),
        };
        // The retarget samples the running animation at its own Instant::now(), so the
        // exact progress depends on how long the test thread took to get there. Bound it
        // by clocks read just before and after the call instead of assuming 120ms flat
        // (a loaded machine used to land a couple of ms later and fail the old ±1px check).
        let before = Instant::now();
        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &expanded,
            &compact,
            viewport,
            viewport,
        );
        let after = Instant::now();
        let sample = |at: Instant| {
            let progress = (at.duration_since(start_at).as_secs_f32() / 0.240).min(1.0);
            first_from + progress * (first_to - first_from)
        };
        let (a, b) = (sample(before), sample(after));
        let (lo, hi) = (a.min(b) - 0.01, a.max(b) + 0.01);

        assert_eq!(animations.len(), 1);
        match animations[0] {
            ActiveAnimation::LayoutHeight { from, to, .. } => {
                assert!(
                    (lo..=hi).contains(&from),
                    "retargeted from={from}, expected the running sample in {lo}..={hi}"
                );
                assert!(
                    (from - 116.0).abs() < 1.0 || after.duration_since(start_at).as_millis() > 121,
                    "retargeted from={from} on an unloaded run"
                );
                assert_eq!(to, 180.0);
            }
            _ => panic!("expected retargeted layout height animation"),
        }
    }

    #[test]
    fn layout_transition_pairs_conditional_sibling_replacement() {
        let transition = Some(w3cos_std::style::Transition {
            property: TransitionProperty::All,
            duration_ms: 520,
            easing: Easing::EaseInOut,
            delay_ms: 0,
        });
        let mut compact_style = w3cos_std::Style::default();
        compact_style.height = Dimension::Px(52.0);
        compact_style.set_transition(transition.clone());
        let mut card_style = w3cos_std::Style::default();
        card_style.display = w3cos_std::style::Display::None;
        card_style.set_transition(transition);
        let root = Component::column(
            w3cos_std::Style::default(),
            vec![
                Component::row(compact_style, vec![]),
                Component::column(card_style, vec![]),
            ],
        );
        let flat = layout::pre_flatten(&root);
        let old = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 180.0,
            },
            2,
        )];
        let new = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 52.0,
            },
            1,
        )];
        let viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 700.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 0.0,
        };
        let mut animations = Vec::new();

        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &new,
            &old,
            viewport,
            viewport,
        );

        assert!(matches!(
            animations.as_slice(),
            [ActiveAnimation::LayoutHeight {
                node_index: 1,
                from: 180.0,
                to: 52.0,
                ..
            }]
        ));
    }

    #[test]
    fn sticky_show_collapse_does_not_retain_leaving_branch_height() {
        let transition = Some(w3cos_std::style::Transition {
            property: TransitionProperty::All,
            duration_ms: 280,
            easing: Easing::EaseOut,
            delay_ms: 0,
        });
        let mut compact_style = w3cos_std::Style::default();
        compact_style.height = Dimension::Px(52.0);
        compact_style.set_transition(transition.clone());
        let mut expanded_style = w3cos_std::Style::default();
        expanded_style.display = w3cos_std::style::Display::None;
        expanded_style.set_transition(transition);
        let mut sticky_style = w3cos_std::Style::default();
        sticky_style.position = Position::Sticky;
        let root = Component::column(
            w3cos_std::Style::default(),
            vec![Component::column(
                sticky_style,
                vec![
                    Component::row(compact_style, vec![]),
                    Component::column(expanded_style, vec![]),
                ],
            )],
        );
        let flat = layout::pre_flatten(&root);
        let old = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 520.0,
            },
            3,
        )];
        let new = vec![(
            LayoutRect {
                x: 10.0,
                y: 100.0,
                width: 355.0,
                height: 52.0,
            },
            2,
        )];
        let viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 700.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 0.0,
        };
        let mut animations = Vec::new();

        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &new,
            &old,
            viewport,
            viewport,
        );

        assert!(
            animations
                .iter()
                .all(|animation| animation.property() != AnimatedProperty::LayoutHeight),
            "sticky Show replacement must use its compact final height immediately"
        );
    }

    #[test]
    fn flip_transition_uses_viewport_delta_for_bottom_anchored_ime_ui() {
        let mut style = w3cos_std::Style::default();
        style.set_transition(Some(w3cos_std::style::Transition {
            property: TransitionProperty::Transform,
            duration_ms: 260,
            easing: Easing::EaseOut,
            delay_ms: 0,
        }));
        let root = Component::column(style, vec![]);
        let flat = layout::pre_flatten(&root);
        let rect = LayoutRect {
            x: 10.0,
            y: 630.0,
            width: 355.0,
            height: 60.0,
        };
        let cache = vec![(rect, 0)];
        let old_viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 800.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 0.0,
        };
        let new_viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 700.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 100.0,
        };
        let mut animations = Vec::new();

        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &cache,
            &cache,
            old_viewport,
            new_viewport,
        );

        match &animations[0] {
            ActiveAnimation::Transform { from, .. } => assert_eq!(from.translate_y, 100.0),
            _ => panic!("expected viewport FLIP transform animation"),
        }
    }

    #[test]
    fn keyboard_viewport_change_does_not_flip_sticky_subtree() {
        let mut sticky_style = w3cos_std::Style::default();
        sticky_style.position = Position::Sticky;
        sticky_style.set_top(Dimension::Px(0.0));
        let mut card_style = w3cos_std::Style::default();
        card_style.set_transition(Some(w3cos_std::style::Transition {
            property: TransitionProperty::All,
            duration_ms: 280,
            easing: Easing::EaseOut,
            delay_ms: 0,
        }));
        let root = Component::root(vec![Component::column(
            sticky_style,
            vec![Component::column(card_style, vec![])],
        )]);
        let flat = layout::pre_flatten(&root);
        let old = vec![(
            LayoutRect {
                x: 16.0,
                y: 280.0,
                width: 343.0,
                height: 180.0,
            },
            2,
        )];
        let new = vec![(
            LayoutRect {
                x: 16.0,
                y: 120.0,
                width: 343.0,
                height: 180.0,
            },
            2,
        )];
        let old_viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 812.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 0.0,
        };
        let new_viewport = ViewportLayout {
            layout_w: 375.0,
            layout_h: 479.0,
            offset_y: 0.0,
            keyboard_inset_bottom: 333.0,
        };
        let mut animations = vec![ActiveAnimation::Transform {
            target_id: flat[2].stable_id,
            node_index: 2,
            from: Transform2D {
                translate_y: 24.0,
                ..Default::default()
            },
            to: Transform2D::default(),
            start: Instant::now(),
            duration_ms: 280.0,
            delay_ms: 0.0,
            easing: Easing::EaseOut,
        }];

        App::collect_layout_transition_animations(
            &mut animations,
            &flat,
            &new,
            &old,
            old_viewport,
            new_viewport,
        );

        assert!(animations.is_empty());
    }

    #[test]
    fn sticky_markers_accumulate_after_crossing_scrollport_top() {
        let mut first = Component::column(w3cos_std::Style::default(), vec![]);
        first.sticky_counter_signal = Some(7);
        let mut second = Component::column(w3cos_std::Style::default(), vec![]);
        second.sticky_counter_signal = Some(7);
        let root = Component::column(w3cos_std::Style::default(), vec![first, second]);
        let flat = layout::pre_flatten(&root);
        let layout_cache = vec![
            (
                LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 375.0,
                    height: 700.0,
                },
                0,
            ),
            (
                LayoutRect {
                    x: 0.0,
                    y: 100.0,
                    width: 335.0,
                    height: 80.0,
                },
                1,
            ),
            (
                LayoutRect {
                    x: 0.0,
                    y: 300.0,
                    width: 335.0,
                    height: 80.0,
                },
                2,
            ),
        ];
        let scroll_ancestor = vec![None, Some(0), Some(0)];
        let index = build_sticky_marker_index(&flat, &layout_cache, &scroll_ancestor);

        let before = sticky_marker_counts(&index, 0, 0.0, 50.0);
        assert_eq!(before.get(&7), Some(&0));

        let after_first = sticky_marker_counts(&index, 0, 0.0, 150.0);
        assert_eq!(after_first.get(&7), Some(&1));

        let after_both = sticky_marker_counts(&index, 0, 0.0, 350.0);
        assert_eq!(after_both.get(&7), Some(&2));
    }

    #[test]
    fn paint_cull_applies_window_scroll_before_viewport_test() {
        let rect = LayoutRect {
            x: 20.0,
            y: 1_000.0,
            width: 335.0,
            height: 80.0,
        };
        let visual = LayoutRect {
            y: rect.y - 900.0,
            ..rect
        };
        assert!(node_intersects_paint_cull(
            0,
            visual,
            &[],
            375.0,
            812.0,
            0.0,
        ));
        let far = LayoutRect {
            y: 2_000.0 - 900.0,
            ..rect
        };
        assert!(!node_intersects_paint_cull(0, far, &[], 375.0, 812.0, 0.0,));
    }

    #[test]
    fn paint_cull_applies_scroll_offset_before_viewport_test() {
        let scroll_info = vec![Some((
            0.0,
            900.0,
            LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 375.0,
                height: 700.0,
            },
        ))];
        assert!(node_intersects_paint_cull(
            0,
            LayoutRect {
                x: 20.0,
                y: 1_000.0,
                width: 335.0,
                height: 80.0,
            },
            &scroll_info,
            375.0,
            812.0,
            0.0,
        ));
    }

    #[test]
    fn paint_cull_rejects_offscreen_scrolled_node() {
        let scroll_info = vec![Some((
            0.0,
            900.0,
            LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 375.0,
                height: 700.0,
            },
        ))];
        assert!(!node_intersects_paint_cull(
            0,
            LayoutRect {
                x: 20.0,
                y: 2_000.0,
                width: 335.0,
                height: 80.0,
            },
            &scroll_info,
            375.0,
            812.0,
            0.0,
        ));
    }

    #[test]
    fn paint_cull_respects_scrollport_clip() {
        let scroll_info = vec![Some((
            0.0,
            0.0,
            LayoutRect {
                x: 0.0,
                y: 200.0,
                width: 375.0,
                height: 300.0,
            },
        ))];
        assert!(!node_intersects_paint_cull(
            0,
            LayoutRect {
                x: 20.0,
                y: 40.0,
                width: 335.0,
                height: 80.0,
            },
            &scroll_info,
            375.0,
            812.0,
            0.0,
        ));
    }

    #[test]
    fn overlay_scroll_damage_requires_composed_repaint() {
        let damage = ScrollDamage {
            index: 2,
            delta_y: 24.0,
        };
        let scrollable = [(
            2,
            LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 300.0,
                height: 600.0,
            },
            ScrollExtent {
                max_x: 0.0,
                max_y: 1_000.0,
            },
        )];
        assert!(!scroll_damage_crosses_stacking_context(
            &[damage],
            &[0, 0, 0],
            &scrollable,
            &[(2, scrollable[0].1)]
        ));
        assert!(scroll_damage_crosses_stacking_context(
            &[damage],
            &[0, 100, 0],
            &scrollable,
            &[(
                1,
                LayoutRect {
                    x: 0.0,
                    y: 0.0,
                    width: 240.0,
                    height: 600.0,
                }
            )]
        ));
    }

    #[test]
    fn component_virtual_list_materializes_only_viewport_window() {
        let mut list_style = w3cos_std::style::Style::default();
        list_style.height = Dimension::Px(500.0);
        list_style.set_overflow(w3cos_std::style::Overflow::Scroll);
        let mut item_style = w3cos_std::style::Style::default();
        item_style.height = Dimension::Px(50.0);
        item_style.set_flex_shrink(0.0);
        let virtual_list = Component::virtual_list(
            1_000,
            50.0,
            100.0,
            list_style,
            Component::text("row-{index}", item_style),
        );
        let root = Component::root(vec![virtual_list]);
        let mut app = App::new_static(root);

        assert!(app.materialize_virtual_list(0, 500.0, 20_000.0));
        let flat = layout::pre_flatten(&app.root);
        assert!(flat.len() < 25, "only the overscanned window is mounted");
        assert_eq!(app.virtual_lists[&0].engine.mounted_len(), 15);
        assert_eq!(app.virtual_lists[&0].engine.total_extent(), 50_000.0);
        assert!(flat.iter().any(|node| matches!(
            node.kind,
            ComponentKind::Text { content } if content == "row-398"
        )));

        let results = layout::compute_with_scroll(&app.root, 375.0, 500.0).unwrap();
        assert!(!results.1.is_empty(), "layout={:?}", results.0);
        assert!(results.1[0].2.max_y > 49_000.0);
    }

    #[test]
    fn virtual_list_keeps_scroll_offset_when_host_tree_flat_index_moves() {
        let mut list_style = w3cos_std::style::Style::default();
        list_style.height = Dimension::Px(500.0);
        list_style.set_overflow(w3cos_std::style::Overflow::Scroll);
        let virtual_list = Component::virtual_list(
            1_000,
            50.0,
            100.0,
            list_style,
            Component::text("row-{index}", w3cos_std::style::Style::default()),
        );
        let mut app = App::new_static(Component::root(vec![virtual_list]));
        assert!(app.materialize_virtual_list(0, 500.0, 2_400.0));

        let indices = HashMap::from([(42, 0)]);
        let mut offsets = HashMap::from([(42, (0.0, 0.0))]);
        sync_virtual_scroll_offsets(&indices, &app.virtual_lists, &mut offsets);

        assert_eq!(offsets.get(&42), Some(&(0.0, 2_400.0)));
    }

    #[test]
    fn host_tree_rebuild_reinjects_unchanged_virtual_window_into_fresh_node() {
        let make_list = || {
            let mut style = w3cos_std::style::Style::default();
            style.height = Dimension::Px(500.0);
            style.set_overflow(w3cos_std::style::Overflow::Scroll);
            Component::virtual_list(
                1_000,
                50.0,
                100.0,
                style,
                Component::text("row-{index}", w3cos_std::style::Style::default()),
            )
        };
        let mut app = App::new_static(Component::root(vec![make_list()]));
        assert!(app.materialize_virtual_list(0, 500.0, 2_400.0));

        app.root = Component::root(vec![make_list()]);
        assert!(
            app.materialize_virtual_list(0, 500.0, 2_400.0),
            "a fresh host-tree node must not take the retained host's unchanged-window fast path"
        );
        let flat = layout::pre_flatten(&app.root);
        assert!(flat.iter().any(|node| matches!(
            node.kind,
            ComponentKind::Text { content } if content == "row-46"
        )));
    }

    #[test]
    fn host_tree_rebuild_remaps_scroll_state_by_stable_tree_identity() {
        let style = w3cos_std::style::Style::default();
        let old_root = Component::root(vec![
            Component::boxed(style.clone(), vec![]),
            Component::boxed(style.clone(), vec![]),
        ]);
        let new_root = Component::root(vec![
            Component::boxed(
                style.clone(),
                vec![
                    Component::boxed(style.clone(), vec![]),
                    Component::boxed(style.clone(), vec![]),
                ],
            ),
            Component::boxed(style, vec![]),
        ]);
        let old_flat = layout::pre_flatten(&old_root);
        let new_flat = layout::pre_flatten(&new_root);
        let remap = build_stable_index_remap(&old_flat, &new_flat);
        let mut offsets = HashMap::from([(2, (0.0, 888.0))]);

        remap_indexed_map(&mut offsets, &remap);

        assert_eq!(remap.get(&2), Some(&4));
        assert_eq!(offsets.get(&4), Some(&(0.0, 888.0)));
        assert!(!offsets.contains_key(&2));
    }

    #[test]
    fn host_tree_full_repaint_is_not_downgraded_by_scroll_damage() {
        let mut invalidated = RepaintMode::Full;
        invalidated.queue_scroll_damage(7, 84.0);
        assert!(matches!(invalidated, RepaintMode::Full));

        let mut clean = RepaintMode::Clean;
        clean.queue_scroll_damage(7, 84.0);
        assert!(matches!(
            clean,
            RepaintMode::ScrollOnly(ref damages)
                if damages.len() == 1 && damages[0].index == 7 && damages[0].delta_y == 84.0
        ));
    }

    #[test]
    fn host_tree_virtual_content_change_preserves_pending_scroll_strip() {
        let mut pending = RepaintMode::Clean;
        pending.queue_scroll_damage(7, 84.0);

        let repaint = repaint_after_host_tree_content_change(pending, &[]);

        assert!(matches!(
            repaint,
            RepaintMode::ScrollContentChanged(ref damages)
                if damages.len() == 1 && damages[0].index == 7 && damages[0].delta_y == 84.0
        ));
    }

    #[test]
    fn new_scroll_supersedes_pending_external_reconciliation() {
        let mut pending = RepaintMode::ExternalAfterScroll {
            scroll_indices: vec![7],
            damage_indices: vec![3],
        };

        pending.queue_scroll_damage(7, -42.0);

        assert!(matches!(
            pending,
            RepaintMode::ScrollOnly(ref damages)
                if damages.len() == 1 && damages[0].index == 7 && damages[0].delta_y == -42.0
        ));
    }

    #[test]
    fn host_tree_visual_diff_detects_style_changes_but_skips_identical_trees() {
        let base = w3cos_std::style::Style::default();
        let old_root = Component::root(vec![Component::boxed(base.clone(), vec![])]);
        let same_root = Component::root(vec![Component::boxed(base.clone(), vec![])]);
        let mut changed = base;
        changed.width = Dimension::Px(240.0);
        let changed_root = Component::root(vec![Component::boxed(changed, vec![])]);
        let old_flat = layout::pre_flatten(&old_root);
        let same_flat = layout::pre_flatten(&same_root);
        let changed_flat = layout::pre_flatten(&changed_root);

        assert!(!host_tree_rebuild_changes_visual_output(
            &old_flat, &same_flat
        ));
        assert!(host_tree_rebuild_changes_visual_output(
            &old_flat,
            &changed_flat
        ));
        assert!(matches!(
            repaint_after_host_tree_rebuild(RepaintMode::Clean),
            RepaintMode::Clean
        ));
    }

    #[test]
    fn active_cpu_animation_repaints_every_presented_frame() {
        assert!(matches!(
            repaint_for_present(RepaintMode::Clean, true),
            RepaintMode::Full
        ));
        assert!(matches!(
            repaint_for_present(RepaintMode::Clean, false),
            RepaintMode::Clean
        ));
    }

    #[test]
    fn presented_frame_consumes_queued_repaint_state() {
        let mut queued = RepaintMode::Full;

        assert!(matches!(
            take_repaint_for_present(&mut queued, false),
            RepaintMode::Full
        ));
        assert!(matches!(queued, RepaintMode::Clean));
    }

    #[test]
    fn clean_cpu_repaint_skips_compositor_preparation() {
        let mut prepared = false;

        let result = prepare_for_repaint(&RepaintMode::Clean, || {
            prepared = true;
            1
        });

        assert_eq!(result, None);
        assert!(!prepared);

        let result = prepare_for_repaint(&RepaintMode::Full, || {
            prepared = true;
            2
        });

        assert_eq!(result, Some(2));
        assert!(prepared);
    }
}

pub fn run_reactive(builder: fn() -> Component) -> Result<()> {
    let event_loop = EventLoop::new()?;
    crate::uitest::set_event_loop_proxy(event_loop.create_proxy());
    let mut app = App::new_reactive(builder);
    event_loop.run_app(&mut app)?;
    Ok(())
}

pub fn run_static(root: Component) -> Result<()> {
    let event_loop = EventLoop::new()?;
    crate::uitest::set_event_loop_proxy(event_loop.create_proxy());
    let mut app = App::new_static(root);
    event_loop.run_app(&mut app)?;
    Ok(())
}

pub fn run_dom(setup: fn()) -> Result<()> {
    let event_loop = EventLoop::new()?;
    crate::uitest::set_event_loop_proxy(event_loop.create_proxy());
    let mut app = App::new_dom(setup);
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(target_os = "android")]
pub fn run_reactive_android(
    android_app: winit::platform::android::activity::AndroidApp,
    builder: fn() -> Component,
) -> Result<()> {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    let event_loop = EventLoop::builder().with_android_app(android_app).build()?;
    crate::uitest::set_event_loop_proxy(event_loop.create_proxy());
    let mut app = App::new_reactive(builder);
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(target_os = "android")]
pub fn run_dom_android(
    android_app: winit::platform::android::activity::AndroidApp,
    setup: fn(),
) -> Result<()> {
    use winit::platform::android::EventLoopBuilderExtAndroid;
    let event_loop = EventLoop::builder().with_android_app(android_app).build()?;
    crate::uitest::set_event_loop_proxy(event_loop.create_proxy());
    let mut app = App::new_dom(setup);
    event_loop.run_app(&mut app)?;
    Ok(())
}

#[cfg(test)]
mod uitest_target_tests {
    use super::*;
    use w3cos_std::style::Style;

    fn sample_tree() -> Component {
        Component::root(vec![
            Component::button("Save", Style::default()),
            Component::text_input("", "Name", Style::default()),
            Component::image("logo.png", Style::default()),
            Component::text("Hello", Style::default()),
        ])
    }

    fn sample_cache(flat_len: usize) -> Vec<(LayoutRect, usize)> {
        (0..flat_len)
            .map(|index| {
                (
                    LayoutRect {
                        x: index as f32 * 10.0,
                        y: index as f32 * 4.0,
                        width: 20.0,
                        height: 8.0,
                    },
                    index,
                )
            })
            .collect()
    }

    #[test]
    fn uitest_kind_lookup_matches_recursive_walk() {
        let root = sample_tree();
        let flat = layout::pre_flatten(&root);
        for index in 0..flat.len() {
            let recursive = get_kind_recursive(&root, index, &mut 0);
            assert_eq!(uitest_kind_at(&flat, index), recursive);
        }
        assert!(uitest_kind_at(&flat, flat.len()).is_none());
        assert!(uitest_kind_at(&flat, flat.len() + 3).is_none());
    }

    #[test]
    fn first_layout_rect_table_keeps_first_duplicate() {
        let cache = vec![
            (
                LayoutRect {
                    x: 1.0,
                    y: 2.0,
                    width: 3.0,
                    height: 4.0,
                },
                1,
            ),
            (
                LayoutRect {
                    x: 9.0,
                    y: 9.0,
                    width: 9.0,
                    height: 9.0,
                },
                1,
            ),
            (
                LayoutRect {
                    x: 5.0,
                    y: 6.0,
                    width: 7.0,
                    height: 8.0,
                },
                0,
            ),
        ];
        let table = first_layout_rects_by_index(&cache, 3);
        let linear = |index: usize| {
            cache
                .iter()
                .find_map(|(rect, candidate)| (*candidate == index).then_some(*rect))
        };
        assert_eq!(table[0], linear(0));
        assert_eq!(table[1], linear(1));
        assert_eq!(table[2], None);
        assert_eq!(
            table[1].unwrap(),
            LayoutRect {
                x: 1.0,
                y: 2.0,
                width: 3.0,
                height: 4.0,
            }
        );
    }

    #[test]
    fn uitest_image_and_text_targets_match_linear_scan() {
        let root = sample_tree();
        let flat = layout::pre_flatten(&root);
        let mut cache = sample_cache(flat.len());
        cache.retain(|(_, index)| !matches!(flat[*index].kind, ComponentKind::Image { .. }));
        let table = first_layout_rects_by_index(&cache, flat.len());

        let linear_images: Vec<_> = flat
            .iter()
            .enumerate()
            .filter_map(|(index, node)| {
                let ComponentKind::Image { src } = node.kind else {
                    return None;
                };
                let rect = cache
                    .iter()
                    .find_map(|(rect, candidate)| (*candidate == index).then_some(*rect))
                    .unwrap_or_else(missing_uitest_image_rect);
                Some((src.clone(), rect))
            })
            .collect();
        let table_images: Vec<_> = flat
            .iter()
            .enumerate()
            .filter_map(|(index, node)| {
                let ComponentKind::Image { src } = node.kind else {
                    return None;
                };
                let rect = table
                    .get(index)
                    .copied()
                    .flatten()
                    .unwrap_or_else(missing_uitest_image_rect);
                Some((src.clone(), rect))
            })
            .collect();
        assert_eq!(table_images, linear_images);
        assert_eq!(table_images[0].1, missing_uitest_image_rect());

        let linear_text: Vec<_> = flat
            .iter()
            .enumerate()
            .filter_map(|(index, node)| {
                let ComponentKind::Text { content } = &node.kind else {
                    return None;
                };
                let rect = cache
                    .iter()
                    .find_map(|(rect, candidate)| (*candidate == index).then_some(*rect))?;
                Some((content.clone(), rect))
            })
            .collect();
        let table_text: Vec<_> = flat
            .iter()
            .enumerate()
            .filter_map(|(index, node)| {
                let ComponentKind::Text { content } = &node.kind else {
                    return None;
                };
                let rect = table.get(index).copied().flatten()?;
                Some((content.clone(), rect))
            })
            .collect();
        assert_eq!(table_text, linear_text);
        assert!(!table_text.is_empty());
    }

    #[test]
    fn uitest_hit_and_input_kinds_match_flat_index() {
        let root = sample_tree();
        let flat = layout::pre_flatten(&root);
        let hits: Vec<usize> = flat
            .iter()
            .enumerate()
            .filter(|(_, node)| {
                matches!(
                    node.kind,
                    ComponentKind::Button { .. } | ComponentKind::TextInput { .. }
                )
            })
            .map(|(index, _)| index)
            .collect();
        for index in hits {
            assert_eq!(
                uitest_kind_at(&flat, index),
                get_kind_recursive(&root, index, &mut 0)
            );
        }
        let input_from_flat = flat.iter().enumerate().any(|(index, _)| {
            matches!(
                uitest_kind_at(&flat, index),
                Some(ComponentKind::TextInput { .. })
            )
        });
        assert!(input_from_flat);
    }

    #[test]
    fn cursor_moved_layout_waits_for_first_painted_frame() {
        assert!(!cursor_moved_needs_layout(false));
        assert!(cursor_moved_needs_layout(true));
    }

    #[test]
    fn cached_host_indices_rebuild_when_flat_actions_change() {
        let first = [
            EventAction::None,
            EventAction::NativeHost {
                id: 11,
                click: false,
                scroll: true,
                input: false,
                focus: false,
                keyboard: false,
                submit: false,
                pointer: false,
                wheel: false,
            },
            EventAction::NativeHost {
                id: 22,
                click: false,
                scroll: false,
                input: false,
                focus: false,
                keyboard: false,
                submit: false,
                pointer: false,
                wheel: false,
            },
        ];
        let cached = host_indices_from_actions(&first);
        assert_eq!(cached.get(&11), Some(&1));
        assert_eq!(cached.get(&22), Some(&2));

        let rebuilt = [
            EventAction::NativeHost {
                id: 22,
                click: false,
                scroll: false,
                input: false,
                focus: false,
                keyboard: false,
                submit: false,
                pointer: false,
                wheel: false,
            },
            EventAction::None,
            EventAction::NativeHost {
                id: 11,
                click: false,
                scroll: true,
                input: false,
                focus: false,
                keyboard: false,
                submit: false,
                pointer: false,
                wheel: false,
            },
        ];
        let next = host_indices_from_actions(&rebuilt);
        assert_ne!(
            cached, next,
            "a flat-tree rebuild must drop stale host indices"
        );
        assert_eq!(next.get(&22), Some(&0));
        assert_eq!(next.get(&11), Some(&2));
        assert_eq!(next.get(&33), None);
    }
}

#[cfg(test)]
mod compact_scroll_clip_tests {
    use super::*;

    fn rect(i: usize) -> LayoutRect {
        LayoutRect {
            x: i as f32,
            y: (i * 2) as f32,
            width: 100.0 + i as f32,
            height: 80.0,
        }
    }

    struct Node {
        style: w3cos_std::style::Style,
        parent: Option<usize>,
    }

    impl PaintNodeView for Node {
        fn paint_style(&self) -> &w3cos_std::style::Style {
            &self.style
        }
        fn paint_parent(&self) -> Option<usize> {
            self.parent
        }
    }

    #[test]
    fn compact_scroll_clip_lookup_matches_hash_map() {
        let cases: Vec<Vec<(usize, LayoutRect)>> = vec![
            Vec::new(),
            vec![(3, rect(3))],
            vec![(5, rect(5)), (1, rect(1)), (5, rect(9)), (0, rect(0))],
            (0..8).rev().map(|i| (i * 3, rect(i))).collect(),
            (0..40).rev().map(|i| (i * 3, rect(i))).collect(),
            (0..40)
                .rev()
                .flat_map(|i| [(i * 2, rect(i)), (i * 2, rect(i + 100))])
                .collect(),
            (0..12)
                .map(|i| (SCROLL_CLIP_MAX_DENSE + i * 7, rect(i)))
                .collect(),
            vec![(usize::MAX, rect(1)), (2, rect(2))],
        ];
        for (case, input) in cases.iter().enumerate() {
            let old: HashMap<usize, LayoutRect> = input.iter().copied().collect();
            let new = ScrollClipRects::from_entries(input.iter().copied());
            assert_eq!(new.len(), old.len(), "case {case}");
            let mut probes: Vec<usize> = (0..130).collect();
            probes.extend(input.iter().map(|entry| entry.0));
            probes.extend(input.iter().filter_map(|entry| entry.0.checked_add(1)));
            probes.push(usize::MAX);
            for probe in probes {
                assert_eq!(
                    new.get(&probe),
                    old.get(&probe),
                    "case {case}, probe {probe}"
                );
                assert_eq!(
                    new.contains_key(&probe),
                    old.contains_key(&probe),
                    "case {case}, probe {probe}"
                );
            }
        }
        assert!(
            ScrollClipRects::from_entries((0..8).map(|i| (i, rect(i))))
                .dense
                .is_empty()
        );
        assert!(
            !ScrollClipRects::from_entries((0..9).map(|i| (i, rect(i))))
                .dense
                .is_empty()
        );
    }

    #[test]
    fn cached_scroll_clips_share_storage_and_republish_on_change() {
        let extent = ScrollExtent {
            max_x: 0.0,
            max_y: 100.0,
        };
        let nodes: Vec<Node> = (0..4)
            .map(|i: usize| Node {
                style: w3cos_std::style::Style::default(),
                parent: i.checked_sub(1),
            })
            .collect();
        let ancestors = vec![None, Some(1), Some(1), Some(3)];
        let scrollable = vec![(1, rect(1), extent)];
        let clip_only = vec![(3, rect(3))];
        SCROLL_TREE_CLIPS.with(|slot| *slot.borrow_mut() = None);
        assert!(cached_scroll_tree_clips(&ancestors, &scrollable, &clip_only).is_none());

        publish_scroll_tree_clips(&ancestors, &scrollable, &clip_only, &nodes);
        let first = cached_scroll_tree_clips(&ancestors, &scrollable, &clip_only).unwrap();
        let second = cached_scroll_tree_clips(&ancestors, &scrollable, &clip_only).unwrap();
        assert!(std::sync::Arc::ptr_eq(&first.0, &second.0));
        assert!(std::sync::Arc::ptr_eq(&first.1, &second.1));

        let changed = vec![(1, rect(7), extent)];
        assert!(cached_scroll_tree_clips(&ancestors, &changed, &clip_only).is_none());
        publish_scroll_tree_clips(&ancestors, &changed, &clip_only, &nodes);
        let third = cached_scroll_tree_clips(&ancestors, &changed, &clip_only).unwrap();
        assert!(!std::sync::Arc::ptr_eq(&first.0, &third.0));
        let expected = crate::paint_artifact::overflow_clip_rect(&nodes[1].style, rect(7));
        assert_eq!(third.0.get(&1), Some(&expected));
        // A reader holding the earlier clips still sees them unchanged.
        let before = crate::paint_artifact::overflow_clip_rect(&nodes[1].style, rect(1));
        assert_eq!(first.0.get(&1), Some(&before));
        SCROLL_TREE_CLIPS.with(|slot| *slot.borrow_mut() = None);
    }

    #[test]
    fn compact_scroll_info_shared_matches_verified_build() {
        struct Restore;
        impl Drop for Restore {
            fn drop(&mut self) {
                SCROLL_INFO_SHARED_OVERRIDE.with(|mode| mode.set(None));
                SCROLL_TREE_CLIPS.with(|slot| *slot.borrow_mut() = None);
            }
        }
        let _restore = Restore;
        let extent = ScrollExtent {
            max_x: 0.0,
            max_y: 1000.0,
        };
        // Few containers (small lists) and many containers (dense tables).
        for containers in [3usize, 20] {
            // Node 0 root; each container k is node 1 + 3k, followed by a
            // child and a sticky child.
            let count = 1 + containers * 3;
            let mut nodes = Vec::new();
            let mut ancestors = Vec::new();
            let mut scrollable = Vec::new();
            let mut clip_only = Vec::new();
            let mut offsets = HashMap::new();
            let mut layouts = Vec::new();
            nodes.push(Node {
                style: w3cos_std::style::Style::default(),
                parent: None,
            });
            ancestors.push(None);
            layouts.push((rect(0), 0));
            for k in 0..containers {
                let c = 1 + k * 3;
                let parent_scroll = if k == 0 { None } else { Some(1 + (k - 1) * 3) };
                nodes.push(Node {
                    style: w3cos_std::style::Style::default(),
                    parent: Some(parent_scroll.unwrap_or(0)),
                });
                ancestors.push(parent_scroll);
                nodes.push(Node {
                    style: w3cos_std::style::Style::default(),
                    parent: Some(c),
                });
                ancestors.push(Some(c));
                let mut sticky = w3cos_std::style::Style::default();
                if k % 2 == 0 {
                    sticky.position = Position::Sticky;
                }
                nodes.push(Node {
                    style: sticky,
                    parent: Some(c),
                });
                ancestors.push(Some(c));
                for i in c..c + 3 {
                    layouts.push((rect(i), i));
                }
                if k % 3 == 2 {
                    clip_only.push((c, rect(c)));
                } else {
                    scrollable.push((c, rect(c), extent));
                }
                offsets.insert(c, (k as f32, (k * 5) as f32));
            }
            assert_eq!(nodes.len(), count);
            // Unsorted containers exercise ordering during construction.
            scrollable.reverse();
            let input = |nodes: &[Node]| {
                build_scroll_info_fast(
                    &ancestors,
                    &scrollable,
                    &clip_only,
                    &offsets,
                    &HashMap::new(),
                    &layouts,
                    nodes,
                    None,
                    800.0,
                    600.0,
                )
            };
            SCROLL_TREE_CLIPS.with(|slot| *slot.borrow_mut() = None);
            SCROLL_INFO_SHARED_OVERRIDE.with(|mode| mode.set(Some(0)));
            let separate = input(&nodes);
            SCROLL_INFO_SHARED_OVERRIDE.with(|mode| mode.set(Some(1)));
            let shared = input(&nodes);
            SCROLL_INFO_SHARED_OVERRIDE.with(|mode| mode.set(Some(2)));
            let verified = input(&nodes);
            assert_eq!(shared.len(), count);
            assert_eq!(shared, verified);
            assert_eq!(shared, separate);
            assert!(shared.iter().any(Option::is_some));

            let old_scrollable: HashMap<usize, LayoutRect> =
                scrollable.iter().map(|(i, r, _)| (*i, *r)).collect();
            let cached = cached_scroll_tree_clips(&ancestors, &scrollable, &clip_only).unwrap();
            for i in 0..count {
                let expected_old = {
                    let mut current = Some(i);
                    let mut found = None;
                    while let Some(at) = current {
                        if old_scrollable.contains_key(&at) {
                            found = Some(at);
                            break;
                        }
                        current = ancestors[at];
                    }
                    found
                };
                // Membership is unchanged by the clip computation.
                assert_eq!(cached.0.contains_key(&i), old_scrollable.contains_key(&i));
                let mut current = Some(i);
                let mut found = None;
                while let Some(at) = current {
                    if cached.0.contains_key(&at) {
                        found = Some(at);
                        break;
                    }
                    current = ancestors[at];
                }
                assert_eq!(found, expected_old);
                assert_eq!(
                    nearest_scrollable_ancestor(Some(i), &ancestors, &cached.0),
                    expected_old
                );
            }
        }
    }
}

#[cfg(test)]
mod scroll_info_tail_extend_tests {
    use super::*;

    struct SimpleNode {
        style: w3cos_std::Style,
        parent: Option<usize>,
    }

    impl PaintNodeView for SimpleNode {
        fn paint_style(&self) -> &w3cos_std::Style {
            &self.style
        }
        fn paint_parent(&self) -> Option<usize> {
            self.parent
        }
    }

    fn make_nodes(count: usize, sticky_at: Option<usize>) -> Vec<SimpleNode> {
        let mut nodes = Vec::with_capacity(count);
        for i in 0..count {
            let mut style = w3cos_std::Style::default();
            if sticky_at == Some(i) {
                style.position = Position::Sticky;
            }
            nodes.push(SimpleNode {
                style,
                parent: if i == 0 { None } else { Some(0) },
            });
        }
        nodes
    }

    #[test]
    fn tail_extend_reuses_prefix_and_falls_back_on_offset_resize_or_sticky() {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                SCROLL_INFO_TAIL_EXTEND_OVERRIDE.with(|c| c.set(None));
                clear_cached_scroll_info();
            }
        }
        let _reset = Reset;
        clear_cached_scroll_info();
        SCROLL_INFO_TAIL_EXTEND_OVERRIDE.with(|c| c.set(Some(2)));
        SCROLL_INFO_TAIL_EXTEND_STATS.with(|s| s.set((0, 0, 0)));

        let scroller_rect = LayoutRect {
            x: 0.0,
            y: 0.0,
            width: 800.0,
            height: 600.0,
        };
        let extent = ScrollExtent {
            max_x: 0.0,
            max_y: 600.0,
        };
        let scrollable = vec![(0usize, scroller_rect, extent)];
        let clip_only: Vec<(usize, LayoutRect)> = Vec::new();
        let mut offsets = HashMap::new();
        offsets.insert(0usize, (0.0, 0.0));

        // Frame 1 (gen 1): 5 nodes -> fallback builds cache.
        let anc1 = vec![None, Some(0), Some(0), Some(0), Some(0)];
        let flat1 = make_nodes(5, None);
        let (info1, tok1) = build_headless_scroll_info_incremental(
            &anc1,
            &scrollable,
            &clip_only,
            &offsets,
            &[],
            &flat1,
            800.0,
            600.0,
            None,
            1,
        );
        recycle_headless_scroll_info(info1, tok1);
        assert_eq!(
            SCROLL_INFO_TAIL_EXTEND_STATS.with(std::cell::Cell::get),
            (0, 1, 0)
        );

        // Frame 2 (gen 2): tail append 3 nodes -> incremental hit with 0 verify mismatches.
        let anc2 = vec![
            None,
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
        ];
        let flat2 = make_nodes(8, None);
        let changes2 = crate::incremental_layout::PaintChanges {
            started: true,
            base_len: 5,
            len: 8,
            changed: vec![(0, 1), (5, 8)],
            moved: Vec::new(),
            generation: 2,
            segments: vec![(0, 0)],
            texts_sorted: false,
        };
        let (info2, tok2) = build_headless_scroll_info_incremental(
            &anc2,
            &scrollable,
            &clip_only,
            &offsets,
            &[],
            &flat2,
            800.0,
            600.0,
            Some(&changes2),
            2,
        );
        recycle_headless_scroll_info(info2, tok2);
        assert_eq!(
            SCROLL_INFO_TAIL_EXTEND_STATS.with(std::cell::Cell::get),
            (1, 1, 0)
        );

        // Frame 3 (gen 3): scroll offset changed -> must fall back.
        offsets.insert(0usize, (0.0, 40.0));
        let anc3 = vec![
            None,
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
        ];
        let flat3 = make_nodes(9, None);
        let changes3 = crate::incremental_layout::PaintChanges {
            started: true,
            base_len: 8,
            len: 9,
            changed: vec![(0, 1), (8, 9)],
            moved: Vec::new(),
            generation: 3,
            segments: vec![(0, 0)],
            texts_sorted: false,
        };
        let (info3, tok3) = build_headless_scroll_info_incremental(
            &anc3,
            &scrollable,
            &clip_only,
            &offsets,
            &[],
            &flat3,
            800.0,
            600.0,
            Some(&changes3),
            3,
        );
        assert_eq!(info3[1].map(|v| v.1), Some(40.0));
        recycle_headless_scroll_info(info3, tok3);
        assert_eq!(
            SCROLL_INFO_TAIL_EXTEND_STATS.with(std::cell::Cell::get),
            (1, 2, 0)
        );

        // Frame 4 (gen 4): container resized -> must fall back.
        let resized = vec![(
            0usize,
            LayoutRect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 500.0,
            },
            extent,
        )];
        let anc4 = vec![
            None,
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
        ];
        let flat4 = make_nodes(10, None);
        let changes4 = crate::incremental_layout::PaintChanges {
            started: true,
            base_len: 9,
            len: 10,
            changed: vec![(0, 1), (9, 10)],
            moved: Vec::new(),
            generation: 4,
            segments: vec![(0, 0)],
            texts_sorted: false,
        };
        let (info4, tok4) = build_headless_scroll_info_incremental(
            &anc4,
            &resized,
            &clip_only,
            &offsets,
            &[],
            &flat4,
            800.0,
            600.0,
            Some(&changes4),
            4,
        );
        recycle_headless_scroll_info(info4, tok4);
        assert_eq!(
            SCROLL_INFO_TAIL_EXTEND_STATS.with(std::cell::Cell::get),
            (1, 3, 0)
        );

        // Frame 5 (gen 5): appended sticky node -> must fall back.
        let anc5 = vec![
            None,
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
            Some(0),
        ];
        let flat5 = make_nodes(11, Some(10));
        let changes5 = crate::incremental_layout::PaintChanges {
            started: true,
            base_len: 10,
            len: 11,
            changed: vec![(0, 1), (10, 11)],
            moved: Vec::new(),
            generation: 5,
            segments: vec![(0, 0)],
            texts_sorted: false,
        };
        let (info5, tok5) = build_headless_scroll_info_incremental(
            &anc5,
            &resized,
            &clip_only,
            &offsets,
            &[],
            &flat5,
            800.0,
            600.0,
            Some(&changes5),
            5,
        );
        recycle_headless_scroll_info(info5, tok5);
        assert_eq!(
            SCROLL_INFO_TAIL_EXTEND_STATS.with(std::cell::Cell::get),
            (1, 4, 0)
        );
    }
}
