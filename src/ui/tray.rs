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
        ksni::Category::SystemServices
    }
    fn icon_name(&self) -> String {
        APP_ID.into()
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
    let handle = VTray { tx, icon_dir, web: None }.spawn().ok()?;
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
