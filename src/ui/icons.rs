//! Small coloured icon "chips" for rows and card headers, picked from what
//! the row is about (CPU violet, memory cyan, disks blue, network green…).

use adw::prelude::*;

/// A tinted rounded square holding a symbolic icon.
pub fn chip(icon: &str, color: &str) -> gtk::Image {
    gtk::Image::builder().icon_name(icon).css_classes(["ico", &format!("ico-{color}")]).valign(gtk::Align::Center).build()
}

/// A chip for a card header icon, coloured by what the icon shows.
pub fn header(icon: &str) -> gtk::Image {
    chip(icon, color_of(icon))
}

fn color_of(icon: &str) -> &'static str {
    match icon {
        i if i.starts_with("power-profile") => "violet",
        "media-flash-symbolic" => "cyan",
        i if i.starts_with("drive-") || i.starts_with("media-optical") => "blue",
        i if i.starts_with("network-") => "green",
        "video-display-symbolic" | "preferences-desktop-display-symbolic" => "pink",
        "weather-clear-symbolic" => "red",
        "battery-full-charged-symbolic" => "amber",
        "view-grid-symbolic" => "violet",
        "camera-photo-symbolic" => "amber",
        i if i.contains("firmware") || i.contains("secure") => "amber",
        _ => "gray",
    }
}

/// (keywords, icon, colour); first match wins, so specific ones come first.
/// A keyword matches a whole word, or the start of a word when it's 3+ letters.
const RULES: &[(&[&str], &str, &str)] = &[
    (&["usb", "redirection"], "media-removable-symbolic", "orange"),
    (&["pci", "passthrough", "host device", "mediated", "shared memory", "iommu", "vfio"], "insert-link-symbolic", "teal"),
    (&["sound", "audio"], "audio-speakers-symbolic", "pink"),
    (&["input", "keyboard", "mouse", "evdev", "tablet"], "input-keyboard-symbolic", "indigo"),
    (&["snapshot", "snapshots"], "camera-photo-symbolic", "amber"),
    (&["temperature", "temperatures", "temp"], "weather-clear-symbolic", "red"),
    (&["firmware", "uefi", "bios", "secure", "tpm", "nvram", "boot", "enrolled"], "channel-secure-symbolic", "amber"),
    (&["gpu", "gpus", "graphics", "video", "display", "monitor", "monitors", "screen", "spice", "vnc", "opengl", "looking"], "video-display-symbolic", "pink"),
    (&["cpu", "vcpu", "processor", "core", "cores", "thread", "threads", "topology", "pinning", "emulator", "smt", "numa", "scheduling", "cache", "ccd", "features", "model"], "power-profile-performance-symbolic", "violet"),
    (&["memory", "ram", "huge", "balloon", "swap", "backing", "locked", "page", "hot-plug", "dimm", "modules"], "media-flash-symbolic", "cyan"),
    (&["disk", "disks", "storage", "drive", "nvme", "cd", "dvd", "iso", "pool", "pools", "volume", "image", "floppy", "lun", "shared folder", "filesystem"], "drive-harddisk-symbolic", "blue"),
    (&["network", "networks", "nic", "ip", "ips", "mac", "bridge", "interface", "interfaces", "dns", "route", "hostname", "address", "internet"], "network-wired-symbolic", "green"),
    (&["web", "password", "port", "listen", "browser"], "web-browser-symbolic", "blue"),
    (&["clock", "time", "uptime", "date", "timer"], "preferences-system-time-symbolic", "teal"),
    (&["power", "watt", "energy", "sleep", "suspend", "hibernate"], "battery-full-charged-symbolic", "amber"),
    (&["state", "autostart", "start", "lifecycle", "when it", "last change", "watchdog", "reboot", "shutdown", "tray"], "system-reboot-symbolic", "green"),
    (&["agent", "channel", "channels", "serial", "console", "terminal", "hook", "script", "scripts"], "utilities-terminal-symbolic", "gray"),
    (&["uuid", "id", "serial", "fingerprint"], "auth-fingerprint-symbolic", "teal"),
    (&["name", "title", "notes", "description"], "user-bookmarks-symbolic", "indigo"),
    (&["os", "guest os", "distro", "operating", "product", "vendor", "host"], "computer-symbolic", "blue"),
    (&["controller", "controllers", "random"], "applications-system-symbolic", "teal"),
    (&["machine", "platform", "hyper-v", "kvm", "hypervisor", "chipset", "board", "virtualization", "kernel", "libvirt", "qemu", "driver"], "emblem-system-symbolic", "indigo"),
    (&["theme", "opacity", "blur", "banner", "appearance", "window", "class", "style"], "preferences-desktop-display-symbolic", "violet"),
];

/// Icon and colour for a row titled `title`.
pub fn for_title(title: &str) -> (&'static str, &'static str) {
    let t = title.to_lowercase();
    let words: Vec<&str> = t.split(|c: char| !(c.is_alphanumeric() || c == '-')).filter(|w| !w.is_empty()).collect();
    for (keys, icon, color) in RULES {
        for k in *keys {
            let hit = if k.contains(' ') {
                t.contains(k)
            } else {
                words.iter().any(|w| w == k || (k.len() >= 3 && w.starts_with(k)))
            };
            if hit {
                return (icon, color);
            }
        }
    }
    ("dialog-information-symbolic", "gray")
}

/// Give every row under `w` that has no icon yet a chip matching its title.
/// Safe to call again after rows are added; decorated rows are skipped.
pub fn decorate(w: &gtk::Widget) {
    if let Some(row) = w.downcast_ref::<adw::PreferencesRow>() {
        if !row.has_css_class("has-ico") {
            row.add_css_class("has-ico");
            let title = row.title().to_string();
            let (icon, color) = for_title(&strip_markup(&title));
            let img = chip(icon, color);
            if let Some(r) = w.downcast_ref::<adw::ActionRow>() {
                r.add_prefix(&img);
            } else if let Some(r) = w.downcast_ref::<adw::EntryRow>() {
                r.add_prefix(&img);
            } else if let Some(r) = w.downcast_ref::<adw::ExpanderRow>() {
                r.add_prefix(&img);
            }
        }
    }
    let mut c = w.first_child();
    while let Some(ch) = c {
        decorate(&ch);
        c = ch.next_sibling();
    }
}

/// A small 👆 that bobs, for cards you can click to open.
pub fn tap_hint(tip: &str) -> gtk::Label {
    gtk::Label::builder().label("👆").css_classes(["tap-hint"]).tooltip_text(tip).valign(gtk::Align::Center).build()
}

fn strip_markup(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for ch in s.chars() {
        match ch {
            '<' => tag = true,
            '>' => tag = false,
            c if !tag => out.push(c),
            _ => {}
        }
    }
    out.replace("&amp;", "&")
}

pub const CSS: &str = r#"
@keyframes tap-bob {
  0%   { transform: translateY(0) scale(1); opacity: 0.55; }
  45%  { transform: translateY(-3px) scale(1.12); opacity: 1; }
  60%  { transform: translateY(1px) scale(0.94); opacity: 1; }
  100% { transform: translateY(0) scale(1); opacity: 0.55; }
}
.tap-hint { font-size: 15px; animation: tap-bob 1.6s ease-in-out infinite; }
.ico { padding: 5px; border-radius: 8px; -gtk-icon-size: 14px; }
.ico-violet { color: #8b5cf6; background-color: alpha(#8b5cf6, 0.16); }
.ico-cyan   { color: #06b6d4; background-color: alpha(#06b6d4, 0.16); }
.ico-blue   { color: #3b82f6; background-color: alpha(#3b82f6, 0.16); }
.ico-green  { color: #22c55e; background-color: alpha(#22c55e, 0.16); }
.ico-pink   { color: #ec4899; background-color: alpha(#ec4899, 0.16); }
.ico-amber  { color: #f59e0b; background-color: alpha(#f59e0b, 0.16); }
.ico-orange { color: #f97316; background-color: alpha(#f97316, 0.16); }
.ico-red    { color: #ef4444; background-color: alpha(#ef4444, 0.16); }
.ico-teal   { color: #14b8a6; background-color: alpha(#14b8a6, 0.16); }
.ico-indigo { color: #6366f1; background-color: alpha(#6366f1, 0.16); }
.ico-gray   { color: alpha(currentColor, 0.75); background-color: alpha(currentColor, 0.08); }
"#;

#[cfg(test)]
mod tests {
    use super::for_title;

    #[test]
    fn picks_by_meaning() {
        assert_eq!(for_title("vCPU pinning").1, "violet");
        assert_eq!(for_title("IP address").1, "green");
        assert_eq!(for_title("Disk · vda (virtio)").1, "blue");
        assert_eq!(for_title("Secure Boot").1, "amber");
        assert_eq!(for_title("USB").1, "orange");
        assert_eq!(for_title("Memory").1, "cyan");
        assert_eq!(for_title("Description").1, "indigo");
        assert_eq!(for_title("UUID").1, "teal");
        assert_eq!(for_title("Background opacity").1, "violet");
        assert_eq!(for_title("Serial console").1, "gray");
        assert_eq!(for_title("Guest hostname").1, "green");
        // "pinning" must not count as "ip"
        assert_ne!(for_title("pinning").1, "green");
    }
}
