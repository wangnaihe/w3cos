#[cfg(target_os = "linux")]
#[path = "notification_linux.rs"]
mod linux;

#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
pub(crate) use linux::{BusAddress, open_authenticated, resolve_bus_address};

/// Broadcast a D-Bus signal on the session bus. Linux only; other desktops
/// have no session-bus client in this module.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
pub(crate) fn emit_session_signal(
    path: &str,
    interface: &str,
    member: &str,
    signature: &str,
    body: &[u8],
) -> bool {
    linux::emit_session_signal(path, interface, member, signature, body)
}

pub fn show(title: &str, body: &str) -> bool {
    show_with_icon(title, body, "")
}

pub fn show_with_icon(title: &str, body: &str, icon: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::notify(title, body, icon)
    }
    #[cfg(not(target_os = "linux"))]
    {
        notify_rust::Notification::new()
            .summary(title)
            .body(body)
            .icon(icon)
            .show()
            .is_ok()
    }
}
