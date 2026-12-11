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

pub fn shutdown(h: Handle) {
    let _ = h.shutdown();
}

pub enum Cmd {
    Toggle,
    Show,
    OpenWeb,
    Quit,
}

pub struct VTray {
    tx: async_channel::Sender<Cmd>,
    icon_dir: String,
    /// the icon itself at several sizes, so the panel never has to find a file
    pixmaps: Vec<ksni::Icon>,
    /// web UI address, shown in the tooltip and enabling "Open web UI"
    pub web: Option<String>,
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
        ksni::Status::Active
    }
    fn icon_name(&self) -> String {
        // with pixmaps, no name: Plasma prefers a name and shows nothing
        // when it can't find it in the icon theme
        if self.pixmaps.is_empty() { APP_ID.into() } else { String::new() }
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.pixmaps.clone()
    }
    fn icon_theme_path(&self) -> String {
        self.icon_dir.clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "ViRSHadmin".into(),
            description: match &self.web {
                Some(u) => format!("Web UI: {u}"),
                None => "Web UI off".into(),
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
    let handle = VTray { tx, icon_dir, pixmaps, web: None }.spawn().ok()?;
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
                Cmd::Quit => app.quit(),
            }
        }
    });
    Some(handle)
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
        // somewhere in the middle it's opaque
        let mid = ((64 * 128 + 64) * 4) as usize;
        assert_eq!(big.data[mid], 255);
    }
}
