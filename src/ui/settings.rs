//! Settings dialog: appearance (theme, background opacity) and the window
//! class to give compositor blur plugins such as KDE's Better Blur DX.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use super::App;

/// Wayland app_id = the GApplication id; KWin uses it as the window class.
pub const APP_ID: &str = "io.github.icem0nger.ViRSHadmin";
/// X11 / XWayland WM_CLASS comes from the program name (set in main.rs).
pub const X11_CLASS: &str = "virshadmin";

pub const MIN_OPACITY: f64 = 0.30;

const ICON_SVG: &[u8] = include_bytes!("../../data/icons/io.github.icem0nger.ViRSHadmin.svg");

/// Make the app icon available even when ViRSHadmin isn't installed (cargo run):
/// drop the embedded SVG into a cache dir and add it to the icon theme search path.
pub fn register_icon() {
    let Some(display) = gtk::gdk::Display::default() else { return };
    let theme = gtk::IconTheme::for_display(&display);
    if !theme.has_icon(APP_ID) {
        let dir = std::env::temp_dir().join(format!("virshadmin-icons-{}", whoami_uid()));
        let file = dir.join(format!("{APP_ID}.svg"));
        if std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&file, ICON_SVG).is_ok() {
            theme.add_search_path(&dir);
        }
    }
    gtk::Window::set_default_icon_name(APP_ID);
}

fn whoami_uid() -> String {
    std::fs::metadata("/proc/self").map(|m| std::os::unix::fs::MetadataExt::uid(&m).to_string()).unwrap_or_default()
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

    dialog.add(&page);
    dialog.present(Some(&app.window));
}

/// Apply saved appearance at startup.
pub fn init(app: &App) {
    if let Some(a) = app.config.borrow().opacity {
        apply_opacity(a);
    }
}
