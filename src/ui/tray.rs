//! Tray icon (StatusNotifierItem over D-Bus, shown by KDE Plasma and most
//! panels). While it exists, closing the window only hides it, so the web UI
//! keeps running; Quit in the tray menu ends everything.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use ksni::blocking::TrayMethods;

use super::App;
use super::settings::APP_ID;

pub type Handle = ksni::blocking::Handle<VTray>;

pub fn set_web(h: &Handle, url: Option<String>) {
    h.update(|t| t.web = url);
}

/// A new release is offered (its version) or not; `lit` is the glowing half of the blink.
pub fn set_offer(h: &Handle, offer: Option<String>, lit: bool) {
    h.update(|t| {
        t.offer = offer;
        t.lit = lit;
    });
}

pub fn shutdown(h: Handle) {
    let _ = h.shutdown();
}

pub enum Cmd {
    Toggle,
    Show,
    OpenWeb,
    Updates,
    Quit,
}

pub struct VTray {
    tx: async_channel::Sender<Cmd>,
    icon_dir: String,
    /// the icon itself at several sizes, so the panel never has to find a file
    pixmaps: Vec<ksni::Icon>,
    /// web UI address, shown in the tooltip and enabling "Open web UI"
    pub web: Option<String>,
    /// the same icon with a yellow badge, while a new release is offered
    badged: Vec<ksni::Icon>,
    offer: Option<String>,
    lit: bool,
}

impl ksni::Tray for VTray {
    fn id(&self) -> String {
        "virshadmin".into()
    }
    fn title(&self) -> String {
        "ViRSHadmin".into()
    }
    fn category(&self) -> ksni::Category {
        ksni::Category::ApplicationStatus
    }
    fn status(&self) -> ksni::Status {
        if self.offer.is_some() { ksni::Status::NeedsAttention } else { ksni::Status::Active }
    }
    fn icon_name(&self) -> String {
        // with pixmaps, no name: Plasma prefers a name and shows nothing
        // when it can't find it in the icon theme
        if self.pixmaps.is_empty() { APP_ID.into() } else { String::new() }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        if self.offer.is_some() && self.lit { self.badged.clone() } else { self.pixmaps.clone() }
    }
    fn attention_icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icon_pixmap()
    }
    fn icon_theme_path(&self) -> String {
        self.icon_dir.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "ViRSHadmin".into(),
            description: {
                let web = match &self.web {
                    Some(u) => format!("Web UI: {u}"),
                    None => "Web UI off".into(),
                };
                match &self.offer {
                    Some(v) => format!("NEW BUILD: {v} is available\n{web}"),
                    None => web,
                }
            },
            ..Default::default()
        }
    }
    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.tx.send_blocking(Cmd::Toggle);
    }
    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        vec![
            StandardItem {
                label: "Show ViRSHadmin".into(),
                icon_name: APP_ID.into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send_blocking(Cmd::Show);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open web UI".into(),
                icon_name: "web-browser-symbolic".into(),
                enabled: self.web.is_some(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send_blocking(Cmd::OpenWeb);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: match &self.offer {
                    Some(v) => format!("NEW BUILD: update to {v}…"),
                    None => "Check for updates…".into(),
                },
                icon_name: "software-update-available-symbolic".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send_blocking(Cmd::Updates);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit-symbolic".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send_blocking(Cmd::Quit);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        true // keep the item; it comes back when the panel restarts
    }
}

/// Put the icon in the tray. `None` when no tray host is running (e.g. GNOME
/// without the AppIndicator extension); then closing the window quits as usual.
pub fn spawn(app: &Rc<App>, icon_dir: String) -> Option<Handle> {
    let (tx, rx) = async_channel::unbounded();
    let pixmaps = render_pixmaps(&icon_dir);
    let handle = VTray { tx, icon_dir, badged: pixmaps.iter().map(badge).collect(), pixmaps, web: None, offer: None, lit: false }.spawn().ok()?;
    let app = app.clone();
    glib::spawn_future_local(async move {
        while let Ok(cmd) = rx.recv().await {
            match cmd {
                Cmd::Toggle => {
                    if app.window.is_visible() && app.window.is_active() {
                        app.hide_to_tray();
                    } else {
                        app.show_window();
                    }
                }
                Cmd::Show => app.show_window(),
                Cmd::OpenWeb => {
                    if let Some(url) = app.web.borrow().as_ref().map(|h| h.base_url()) {
                        gtk::UriLauncher::new(&url).launch(gtk::Window::NONE, gtk::gio::Cancellable::NONE, |_| {});
                    }
                }
                Cmd::Updates => super::updates::open(&app, true),
                Cmd::Quit => app.quit(),
            }
        }
    });
    Some(handle)
}

/// The icon with a yellow dot in its top right corner.
fn badge(icon: &ksni::Icon) -> ksni::Icon {
    let (w, mut data) = (icon.width, icon.data.clone());
    let r = w as f64 * 0.27;
    let (cx, cy) = (w as f64 - r, r);
    for y in 0..icon.height {
        for x in 0..w {
            let d = ((x as f64 + 0.5 - cx).powi(2) + (y as f64 + 0.5 - cy).powi(2)).sqrt();
            let px = if d <= r * 0.78 { [255, 0xfa, 0xcc, 0x15] } else if d <= r { [255, 0x1c, 0x14, 0x00] } else { continue };
            let i = ((y * w + x) * 4) as usize;
            data[i..i + 4].copy_from_slice(&px);
        }
    }
    ksni::Icon { width: w, height: icon.height, data }
}

/// The app icon as ARGB32 (network byte order) at the usual tray sizes.
fn render_pixmaps(icon_dir: &str) -> Vec<ksni::Icon> {
    let file = std::path::Path::new(icon_dir).join(format!("{APP_ID}.svg"));
    [16, 22, 24, 32, 48, 64, 128]
        .into_iter()
        .filter_map(|size| {
            let pb = gtk::gdk_pixbuf::Pixbuf::from_file_at_scale(&file, size, size, true).ok()?;
            let pb = if pb.has_alpha() { pb } else { pb.add_alpha(false, 0, 0, 0).ok()? };
            let (w, h, stride) = (pb.width(), pb.height(), pb.rowstride() as usize);
            let src = pb.read_pixel_bytes();
            let mut data = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let i = y * stride + x * 4;
                    let (r, g, b, a) = (src[i], src[i + 1], src[i + 2], src[i + 3]);
                    data.extend_from_slice(&[a, r, g, b]);
                }
            }
            Some(ksni::Icon { width: w, height: h, data })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn icon_renders_for_tray() {
        let dir = std::env::temp_dir().join(format!("virshadmin-tray-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}.svg", super::APP_ID)), super::super::settings::ICON_SVG).unwrap();
        let p = super::render_pixmaps(dir.to_str().unwrap());
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(p.len(), 7, "all sizes rendered");
        let big = p.last().unwrap();
        assert_eq!((big.width, big.height), (128, 128));
        assert_eq!(big.data.len(), 128 * 128 * 4);
        // the badge: yellow in the top right, the rest untouched
        let b = super::badge(big);
        let at = |x: usize, y: usize| (y * 128 + x) * 4;
        assert_eq!(b.data[at(93, 34)..at(93, 34) + 4], [255, 0xfa, 0xcc, 0x15]);
        assert_eq!(b.data[at(20, 100)..at(60, 100)], big.data[at(20, 100)..at(60, 100)]);
        // somewhere in the middle it's opaque
        let mid = ((64 * 128 + 64) * 4) as usize;
        assert_eq!(big.data[mid], 255);
    }
}
