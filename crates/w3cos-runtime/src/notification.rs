#[cfg(target_os = "linux")]
#[path = "notification_linux.rs"]
mod linux;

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
