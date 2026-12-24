//! Settings dialog: appearance (theme, background opacity) and the window
//! class to give compositor blur plugins such as KDE's Better Blur DX.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use super::App;

/// Wayland app_id = the GApplication id; KWin uses it as the window class.
pub const APP_ID: &str = crate::platform::APP_ID;
/// X11 / XWayland WM_CLASS comes from the program name (set in main.rs).
pub const X11_CLASS: &str = "virshadmin";

pub const MIN_OPACITY: f64 = 0.30;

pub const ICON_SVG: &[u8] = include_bytes!("../../data/icons/io.github.icem0nger.ViRSHadmin.svg");

/// Make the app icon available even when ViRSHadmin isn't installed (cargo run):
/// drop the embedded SVG into a cache dir and add it to the icon theme search path.
/// Make the app icon available even when ViRSHadmin isn't installed.
/// Returns the folder holding it, for the tray (which can't see our icon theme).
pub fn register_icon() -> String {
    let dir = std::env::temp_dir().join(format!("virshadmin-icons-{}", crate::platform::user_tag()));
    let ok = std::fs::create_dir_all(&dir).is_ok() && std::fs::write(dir.join(format!("{APP_ID}.svg")), ICON_SVG).is_ok();
    if let Some(display) = gtk::gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        if ok && !theme.has_icon(APP_ID) {
            theme.add_search_path(&dir);
        }
    }
    gtk::Window::set_default_icon_name(APP_ID);
    if ok { dir.to_string_lossy().into_owned() } else { String::new() }
}

thread_local! {
    static OPACITY_CSS: RefCell<Option<gtk::CssProvider>> = const { RefCell::new(None) };
}

/// Make the window's own backgrounds see-through; text, cards and dialogs stay solid.
fn opacity_css(a: f64) -> String {
    if a >= 0.995 {
        return String::new();
    }
    format!(
        "window.background {{ background-color: alpha(@window_bg_color, {a:.2}); }}
         .sidebar-pane {{ background-color: alpha(@sidebar_bg_color, {a:.2}); }}
         .content-pane, navigation-view, toolbarview, viewstack, stack {{ background-color: transparent; }}
         headerbar {{ background-color: alpha(@headerbar_bg_color, {h:.2}); box-shadow: none; }}
         .sidebar-pane headerbar {{ background-color: transparent; }}
         actionbar > revealer > box {{ background-color: alpha(@window_bg_color, {h:.2}); }}
         textview.xml-view, textview.xml-view text {{ background-color: alpha(@view_bg_color, {h:.2}); }}
         banner > revealer > widget {{ background-color: alpha(@accent_bg_color, 0.35); }}",
        h = (a + 0.15).min(1.0),
    )
}

pub fn apply_opacity(a: f64) {
    let a = a.clamp(MIN_OPACITY, 1.0);
    OPACITY_CSS.with(|p| {
        let mut p = p.borrow_mut();
        let provider = p.get_or_insert_with(|| {
            let prov = gtk::CssProvider::new();
            gtk::style_context_add_provider_for_display(
                &gtk::gdk::Display::default().expect("display"),
                &prov,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
            prov
        });
        provider.load_from_string(&opacity_css(a));
    });
}

fn on_wayland() -> bool {
    gtk::gdk::Display::default().is_some_and(|d| d.type_().name().contains("Wayland"))
}

fn copy_row(dialog: &adw::PreferencesDialog, title: &str, value: &'static str, active: bool) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(value)
        .subtitle_selectable(true)
        .build();
    row.add_css_class("property");
    if active {
        let tag = gtk::Label::builder().label("in use now").css_classes(["pill", "state-running"]).valign(gtk::Align::Center).build();
        row.add_suffix(&tag);
    }
    let copy = gtk::Button::builder()
        .icon_name("edit-copy-symbolic")
        .tooltip_text("Copy")
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    let d = dialog.clone();
    copy.connect_clicked(move |b| {
        b.clipboard().set_text(value);
        d.add_toast(adw::Toast::new(&format!("Copied “{value}”")));
    });
    row.add_suffix(&copy);
    row
}

pub fn show(app: &Rc<App>) {
    let dialog = adw::PreferencesDialog::builder().title("Settings").search_enabled(false).build();
    let page = adw::PreferencesPage::builder().title("General").icon_name("preferences-system-symbolic").build();

    // ---- appearance
    let g_look = adw::PreferencesGroup::builder().title("Appearance").build();

    let themes = [("system", "Follow system"), ("light", "Light"), ("dark", "Dark")];
    let theme = adw::ComboRow::builder()
        .title("Theme")
        .model(&gtk::StringList::new(&themes.map(|t| t.1)))
        .build();
    let cur = app.config.borrow().theme.clone().unwrap_or_else(|| "system".into());
    theme.set_selected(themes.iter().position(|t| t.0 == cur).unwrap_or(0) as u32);
    {
        let app = app.clone();
        theme.connect_selected_notify(move |c| {
            let key = themes[(c.selected() as usize).min(2)].0;
            let _ = WidgetExt::activate_action(&app.window, "win.theme", Some(&key.to_variant()));
        });
    }
    g_look.add(&theme);

    let show_banner = adw::SwitchRow::builder()
        .title("Show banner")
        .subtitle("The ViRSHadmin strip at the top of the window, with the NEW BUILD marker")
        .active(app.config.borrow().show_banner)
        .build();
    {
        let app = app.clone();
        show_banner.connect_active_notify(move |s| {
            app.banner.root.set_visible(s.is_active());
            let mut c = app.config.borrow_mut();
            c.show_banner = s.is_active();
            c.save();
            drop(c);
            super::updates::show(&app);
        });
    }
    g_look.add(&show_banner);

    let opacity = app.config.borrow().opacity.unwrap_or(1.0).clamp(MIN_OPACITY, 1.0);
    let value = gtk::Label::builder().label(format!("{:.0}%", opacity * 100.0)).width_chars(5).xalign(1.0).css_classes(["numeric"]).build();
    let scale = gtk::Scale::with_range(gtk::Orientation::Horizontal, MIN_OPACITY * 100.0, 100.0, 5.0);
    scale.set_value(opacity * 100.0);
    scale.set_draw_value(false);
    scale.set_hexpand(true);
    scale.set_width_request(200);
    scale.set_valign(gtk::Align::Center);
    for m in [50.0, 75.0] {
        scale.add_mark(m, gtk::PositionType::Bottom, None);
    }
    let row = adw::ActionRow::builder()
        .title("Background opacity")
        .subtitle("Below 100% the desktop shows through; pair it with blur below")
        .build();
    row.add_suffix(&scale);
    row.add_suffix(&value);
    {
        let app = app.clone();
        scale.connect_value_changed(move |s| {
            let a = (s.value() / 100.0).clamp(MIN_OPACITY, 1.0);
            value.set_label(&format!("{:.0}%", a * 100.0));
            apply_opacity(a);
            let mut cfg = app.config.borrow_mut();
            cfg.opacity = Some(a);
            cfg.save();
        });
    }
    g_look.add(&row);
    page.add(&g_look);

    // ---- blur
    let wl = on_wayland();
    let g_blur = adw::PreferencesGroup::builder()
        .title("Window blur")
        .description(
            "ViRSHadmin can't blur by itself; your compositor does it. For KDE's Better Blur DX: \
             System Settings → Desktop Effects → Better Blur DX → Force blur, add the window class below, \
             then turn the opacity above below 100%.",
        )
        .build();
    g_blur.add(&copy_row(&dialog, "Window class (Wayland)", APP_ID, wl));
    g_blur.add(&copy_row(&dialog, "Window class (X11 / XWayland)", X11_CLASS, !wl));
    page.add(&g_blur);

    page.add(&background_group(app, &dialog));
    page.add(&web_group(app, &dialog));
    page.add(&super::updates::settings_group(app));

    dialog.add(&page);
    {
        let app = app.clone();
        dialog.connect_closed(move |_| *app.updates_changed.borrow_mut() = None);
    }
    dialog.present(Some(&app.window));
    {
        let d = dialog.clone();
        gtk::glib::idle_add_local_once(move || super::icons::decorate(d.upcast_ref()));
    }
}

/// Apply saved appearance at startup.
pub fn init(app: &App) {
    if let Some(a) = app.config.borrow().opacity {
        apply_opacity(a);
    }
}


// ------------------------------------------------------------------ web UI

fn web_status(app: &App) -> (String, Option<String>) {
    if let Some(h) = app.web.borrow().as_ref() {
        (format!("Running at {}", h.base_url()), Some(h.base_url()))
    } else if let Some(e) = app.web_error.borrow().as_ref() {
        (format!("Not running: {e}"), None)
    } else if super::NO_WEB.with(|n| n.get()) {
        ("Off for this run (--no-web)".into(), None)
    } else {
        ("Off".into(), None)
    }
}

fn password_subtitle(app: &App) -> &'static str {
    let c = app.config.borrow();
    match (c.web.password.is_empty(), c.web.lan) {
        (false, _) => "Set: browsers must sign in",
        (true, false) => "None: anyone using this PC can open it",
        (true, true) => "⚠ None: anyone on your network can control your VMs",
    }
}

fn web_group(app: &Rc<App>, dialog: &adw::PreferencesDialog) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder()
        .title("Web UI")
        .description(
            "Manage VMs from a browser on this PC, your phone or another machine while ViRSHadmin runs. \
             For a web UI without the window (e.g. on a server), run virshadmin --web.",
        )
        .build();
    let web = app.config.borrow().web.clone();

    let enabled = adw::SwitchRow::builder().title("Run web UI with the app").active(web.enabled).build();
    let status = adw::ActionRow::builder().title("Address").subtitle_selectable(true).build();
    status.add_css_class("property");
    let open = gtk::Button::builder().icon_name("web-browser-symbolic").tooltip_text("Open in browser").valign(gtk::Align::Center).css_classes(["flat"]).build();
    let copy = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copy address").valign(gtk::Align::Center).css_classes(["flat"]).build();
    status.add_suffix(&open);
    status.add_suffix(&copy);

    let port = adw::SpinRow::with_range(1024.0, 65535.0, 1.0);
    port.set_title("Port");
    port.set_value(web.port as f64);
    let lan = adw::SwitchRow::builder()
        .title("Allow other devices")
        .subtitle("Listen on the network, not just this PC. Plain HTTP: fine at home, use an SSH tunnel or TLS proxy elsewhere.")
        .active(web.lan)
        .build();

    // password: none by default; type your own (Enter / ✓ saves) or generate one
    let pw_state = adw::ActionRow::builder().title("Password").subtitle(password_subtitle(app)).build();
    let gen_btn = gtk::Button::builder().label("Generate").tooltip_text("Make a random password and copy it").valign(gtk::Align::Center).build();
    let clear = gtk::Button::builder().icon_name("user-trash-symbolic").tooltip_text("Remove password").valign(gtk::Align::Center).css_classes(["flat"]).build();
    clear.set_sensitive(!web.password.is_empty());
    pw_state.add_suffix(&gen_btn);
    pw_state.add_suffix(&clear);
    let pw_entry = adw::PasswordEntryRow::builder().title("Set your own password").show_apply_button(true).build();

    for r in [
        enabled.upcast_ref::<gtk::Widget>(),
        status.upcast_ref(),
        port.upcast_ref(),
        lan.upcast_ref(),
        pw_state.upcast_ref(),
        pw_entry.upcast_ref(),
    ] {
        g.add(r);
    }

    let refresh: Rc<dyn Fn()> = {
        let (app, status, open, copy, pw_state, clear) = (app.clone(), status.clone(), open.clone(), copy.clone(), pw_state.clone(), clear.clone());
        Rc::new(move || {
            let (text, link) = web_status(&app);
            status.set_subtitle(&glib::markup_escape_text(&text));
            open.set_sensitive(link.is_some());
            copy.set_sensitive(link.is_some());
            pw_state.set_subtitle(password_subtitle(&app));
            clear.set_sensitive(!app.config.borrow().web.password.is_empty());
        })
    };
    refresh();

    let restart: Rc<dyn Fn()> = {
        let (app, refresh) = (app.clone(), refresh.clone());
        Rc::new(move || {
            if app.config.borrow().web.enabled && !super::NO_WEB.with(|n| n.get()) {
                app.start_web();
            } else {
                app.stop_web();
                *app.web_error.borrow_mut() = None;
            }
            refresh();
        })
    };
    let set_password: Rc<dyn Fn(String)> = {
        let (app, restart) = (app.clone(), restart.clone());
        Rc::new(move |pw: String| {
            {
                let mut cfg = app.config.borrow_mut();
                cfg.web.password = pw;
                cfg.save();
            }
            restart(); // new session secret: every browser signs in again
        })
    };

    {
        let (app, restart) = (app.clone(), restart.clone());
        enabled.connect_active_notify(move |s| {
            {
                let mut cfg = app.config.borrow_mut();
                cfg.web.enabled = s.is_active();
                cfg.save();
            }
            if s.is_active() {
                super::NO_WEB.with(|n| n.set(false));
            }
            restart();
        });
    }
    {
        let (app, restart) = (app.clone(), restart.clone());
        // restart only when the user is done changing the number
        let pending: Rc<std::cell::Cell<Option<glib::SourceId>>> = Rc::default();
        port.connect_value_notify(move |p| {
            let v = p.value() as u16;
            if let Some(id) = pending.take() {
                id.remove();
            }
            let (app, restart, pending2) = (app.clone(), restart.clone(), pending.clone());
            pending.set(Some(glib::timeout_add_local_once(std::time::Duration::from_millis(700), move || {
                pending2.set(None);
                {
                    let mut cfg = app.config.borrow_mut();
                    if cfg.web.port == v {
                        return;
                    }
                    cfg.web.port = v;
                    cfg.save();
                }
                restart();
            })));
        });
    }
    {
        let (app, restart) = (app.clone(), restart.clone());
        lan.connect_active_notify(move |s| {
            {
                let mut cfg = app.config.borrow_mut();
                cfg.web.lan = s.is_active();
                cfg.save();
            }
            restart();
        });
    }
    {
        let (app, d) = (app.clone(), dialog.clone());
        open.connect_clicked(move |_| {
            if let Some(link) = web_status(&app).1 {
                gtk::UriLauncher::new(&link).launch(Some(&app.window), gtk::gio::Cancellable::NONE, |_| {});
                d.add_toast(adw::Toast::new("Opening your browser…"));
            }
        });
    }
    {
        let (app, d) = (app.clone(), dialog.clone());
        copy.connect_clicked(move |b| {
            if let Some(link) = web_status(&app).1 {
                b.clipboard().set_text(&link);
                d.add_toast(adw::Toast::new("Address copied"));
            }
        });
    }
    {
        let (d, set_password) = (dialog.clone(), set_password.clone());
        pw_entry.connect_apply(move |e| {
            let pw = e.text().to_string();
            if pw.chars().count() < 6 {
                d.add_toast(adw::Toast::new("Use at least 6 characters"));
                return;
            }
            e.set_text("");
            set_password(pw);
            d.add_toast(adw::Toast::new("Password saved; browsers need to sign in again"));
        });
    }
    {
        let (d, set_password) = (dialog.clone(), set_password.clone());
        gen_btn.connect_clicked(move |b| {
            let pw = crate::config::new_token();
            b.clipboard().set_text(&pw);
            set_password(pw.clone());
            let t = adw::Toast::builder()
                .title(format!("New password copied: {pw}"))
                .timeout(0) // stays until dismissed, so it can be written down
                .build();
            d.add_toast(t);
        });
    }
    {
        let (d, set_password) = (dialog.clone(), set_password.clone());
        clear.connect_clicked(move |_| {
            set_password(String::new());
            d.add_toast(adw::Toast::new("Password removed"));
        });
    }
    g
}


// ------------------------------------------------------------------ background / autostart

fn background_group(app: &Rc<App>, dialog: &adw::PreferencesDialog) -> adw::PreferencesGroup {
    let has_tray = app.tray.borrow().is_some();
    let g = adw::PreferencesGroup::builder()
        .title("Running in the background")
        .description(if has_tray {
            "With the tray icon, ViRSHadmin and its web UI keep running after you close the window. Quit from the tray or ☰ menu."
        } else {
            "No tray found on this desktop, so closing the window quits ViRSHadmin. On GNOME, the AppIndicator extension adds a tray."
        })
        .build();
    let close = adw::SwitchRow::builder()
        .title("Close to tray")
        .subtitle("Closing the window keeps ViRSHadmin running in the tray")
        .active(app.config.borrow().close_to_tray)
        .sensitive(has_tray)
        .build();
    let auto = adw::SwitchRow::builder()
        .title("Start with the desktop")
        .subtitle("Starts hidden in the tray when you log in, so the web UI is always there")
        .active(crate::platform::autostart_enabled())
        .build();
    g.add(&close);
    g.add(&auto);
    {
        let app = app.clone();
        close.connect_active_notify(move |s| {
            let mut c = app.config.borrow_mut();
            c.close_to_tray = s.is_active();
            c.save();
        });
    }
    {
        let d = dialog.clone();
        auto.connect_active_notify(move |s| {
            if let Err(e) = crate::platform::set_autostart(s.is_active()) {
                d.add_toast(adw::Toast::new(&format!("Couldn't change the autostart entry: {e}")));
            }
        });
    }
    g
}
