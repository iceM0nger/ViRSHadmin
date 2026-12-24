//! NEW BUILD: the glowing mark in the banner, its panel (what's new, Check now,
//! Update now), the check on a schedule, the tray and taskbar hints, and
//! Settings → Updates. Same idea as DLSS5-VKLayer Enhanced's window.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use super::{App, banner, tray};
use crate::update as up;

pub struct UpdateMark {
    /// the mark in the list's header, for when the banner is hidden
    pub button: gtk::Button,
    /// this start still shows the build date (the first few of a new build)
    pub stamp: Cell<bool>,
    pop: gtk::Popover,
    head: gtk::Label,
    notes: gtk::Label,
    status: gtk::Label,
    check: gtk::Button,
    install: gtk::Button,
    restart: gtk::Button,
    /// a check is under way
    looking: Cell<bool>,
    /// installing now: leave the panel's words alone
    busy: Cell<bool>,
    /// this version is installed and waits for a restart
    ready: RefCell<Option<String>>,
}

pub fn new() -> UpdateMark {
    let head = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["heading"]).build();
    let notes = gtk::Label::builder().xalign(0.0).yalign(0.0).wrap(true).max_width_chars(60).build();
    let scroll = gtk::ScrolledWindow::builder().child(&notes).hscrollbar_policy(gtk::PolicyType::Never).height_request(260).vexpand(true).build();
    let status = gtk::Label::builder().xalign(0.0).wrap(true).max_width_chars(60).visible(false).build();
    let check = gtk::Button::with_label("Check now");
    let install = gtk::Button::builder().label("Update now").css_classes(["suggested-action"]).tooltip_text("Downloads the release, checks it, installs it and restarts ViRSHadmin").build();
    let restart = gtk::Button::builder().label("Restart ViRSHadmin").css_classes(["suggested-action"]).visible(false).build();
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    buttons.append(&check);
    buttons.append(&install);
    buttons.append(&restart);
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_start(8).margin_end(8).margin_top(8).margin_bottom(8).width_request(560).build();
    body.append(&head);
    body.append(&scroll);
    body.append(&status);
    body.append(&buttons);
    let pop = gtk::Popover::builder().child(&body).build();
    let button = gtk::Button::builder().css_classes(["update-mark", "flat"]).valign(gtk::Align::Center).visible(false).build();
    UpdateMark {
        button,
        stamp: Cell::new(false),
        pop,
        head,
        notes,
        status,
        check,
        install,
        restart,
        looking: Cell::new(false),
        busy: Cell::new(false),
        ready: RefCell::new(None),
    }
}

impl UpdateMark {
    fn say(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
    }

    /// Let go of the panel before the window goes.
    pub fn detach(&self) {
        if self.pop.parent().is_some() {
            self.pop.unparent();
        }
    }
}

/// The newer version on offer, if any.
fn offered(app: &App) -> Option<String> {
    let v = app.config.borrow().update_version.clone();
    (!v.is_empty() && up::is_newer(&v, up::VERSION)).then_some(v)
}

/// Fill the marks and the panel from what the config remembers.
pub fn show(app: &App) {
    let m = &app.updates;
    let offer = offered(app);
    let ready = m.ready.borrow().clone();
    // the banner's mark: two lines, like NEW BUILD / 0.2.1 available
    let line = match (&ready, &offer) {
        (Some(v), _) => format!("{v} installed: restart"),
        (None, Some(v)) => format!("{v} available"),
        (None, None) => banner::BUILD_TIME.to_string(),
    };
    let news = ready.is_some() || offer.is_some();
    app.banner.marker_text.set_markup(&format!("<b>NEW BUILD</b>\n<small>{}</small>", glib::markup_escape_text(&line)));
    app.banner.marker.set_visible(news || m.stamp.get());
    m.button.set_visible(news && !app.config.borrow().show_banner);
    m.button.set_label(&format!("⬆ {}", ready.as_ref().or(offer.as_ref()).cloned().unwrap_or_default()));
    if m.busy.get() || ready.is_some() {
        return;
    }
    let c = app.config.borrow();
    if let Some(v) = &offer {
        m.head.set_text(&format!("NEW BUILD: ViRSHadmin {v} is available (this is {})", up::VERSION));
        m.notes.set_text(&up::plain_notes(&c.update_notes));
    } else {
        let checked = if c.update_last == 0 { "no check for a newer one yet".to_string() } else { format!("no newer one found, checked {}", when(c.update_last)) };
        m.head.set_text(&format!("This build: ViRSHadmin {} · {checked}", up::VERSION));
        m.notes.set_text(&up::plain_notes(up::own_notes()));
    }
    // a packaged copy is the package manager's: say how, offer nothing to install
    m.install.set_visible(offer.is_some() && !up::managed());
    m.say(&if offer.is_some() && up::managed() { format!("Update available: {}.", up::MANAGED) } else { String::new() });
}

/// Open the panel, under whichever mark shows; `look` also checks for a release.
pub fn open(app: &Rc<App>, look: bool) {
    if !app.window.is_visible() || !app.window.is_active() {
        app.show_window();
    }
    let anchor: gtk::Widget = if app.config.borrow().show_banner {
        if app.banner.marker.is_visible() { app.banner.marker.clone().upcast() } else { app.banner.version.clone().upcast() }
    } else if app.updates.button.is_visible() {
        app.updates.button.clone().upcast()
    } else {
        app.conn_drop.clone().upcast()
    };
    open_at(app, &anchor);
    if look {
        check(app, true);
    }
}

fn open_at(app: &Rc<App>, anchor: &gtk::Widget) {
    show(app);
    // it hangs on the window's main box and points at the mark: as the mark's
    // own child it made the banner grow
    let Some(host) = app.banner.root.parent() else { return };
    let (pop, anchor) = (app.updates.pop.clone(), anchor.clone());
    if pop.parent().is_none() {
        pop.set_parent(&host);
    }
    // once the window is laid out (it may have been in the tray)
    glib::timeout_add_local_once(Duration::from_millis(50), move || {
        if pop.parent().is_none() {
            return;
        }
        if let Some(b) = anchor.compute_bounds(&host) {
            pop.set_pointing_to(Some(&gtk::gdk::Rectangle::new(b.x() as i32, b.y() as i32, b.width() as i32, b.height() as i32)));
        }
        pop.popup();
    });
}

/// Look for a release; `manual` says the result either way.
pub fn check(app: &Rc<App>, manual: bool) {
    let m = &app.updates;
    if m.busy.get() || m.ready.borrow().is_some() || m.looking.replace(true) {
        return;
    }
    m.check.set_sensitive(false);
    if manual {
        m.say("Looking for a new release…");
    }
    let app = app.clone();
    glib::spawn_future_local(async move {
        let r = gio::spawn_blocking(up::latest).await.unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
        let was = app.config.borrow().update_version.clone();
        {
            let mut c = app.config.borrow_mut();
            c.update_last = up::now();
            match &r {
                Ok(rel) => {
                    let newer = up::is_newer(&rel.version, up::VERSION);
                    c.update_version = if newer { rel.version.clone() } else { String::new() };
                    c.update_notes = if newer { rel.notes.clone() } else { String::new() };
                    c.update_error.clear();
                }
                Err(e) => c.update_error = format!("{e:#}"),
            }
            c.save();
        }
        let m = &app.updates;
        m.looking.set(false);
        m.check.set_sensitive(true);
        show(&app);
        let now = offered(&app);
        hints(&app, now.clone());
        let panel = m.pop.is_visible();
        match (&r, &now) {
            (Err(e), _) if manual && panel => m.say(&format!("Couldn't look for updates: {e:#}")),
            (Err(e), _) if manual => app.error("Looking for updates", e),
            (Ok(_), Some(v)) if (manual || *v != was) && !panel => app.note(&format!("NEW BUILD: ViRSHadmin {v} is available. Click NEW BUILD at the top to update"), 8),
            (Ok(_), None) if manual && panel => m.say(&format!("ViRSHadmin {} is the newest release.", up::VERSION)),
            (Ok(_), None) if manual => app.toast(&format!("ViRSHadmin {} is the newest release", up::VERSION)),
            _ => {}
        }
        // the first time a release is seen, also when the window is in the tray
        if let Some(v) = now.filter(|v| !manual && *v != was && !app.window.is_active()) {
            let n = gio::Notification::new("NEW BUILD");
            n.set_body(Some(&format!("ViRSHadmin {v} is available. Click to see what's new and update.")));
            n.set_default_action("app.updates");
            if let Some(a) = app.window.application() {
                a.send_notification(Some("update"), &n);
            }
        }
        if let Some(f) = app.updates_changed.borrow().as_ref() {
            f();
        }
    });
}

/// Check again when the last look is older than `secs` (and checks are on).
pub fn check_if_older(app: &Rc<App>, secs: u64) {
    let c = app.config.borrow();
    let stale = up::interval_secs(&c.update_interval) > 0 && up::now().saturating_sub(c.update_last) >= secs;
    drop(c);
    if stale {
        check(app, false);
    }
}

/// The tray icon and the taskbar button say it too.
fn hints(app: &App, offer: Option<String>) {
    if let Some(t) = app.tray.borrow().as_ref() {
        tray::set_offer(t, offer.clone(), offer.is_some());
    }
    taskbar(app, offer.is_some());
}

/// Plasma and dock-style launchers: a badge with a count on the app's button.
fn taskbar(app: &App, on: bool) {
    let Some(bus) = app.window.application().and_then(|a| a.dbus_connection()) else { return };
    let props: HashMap<&str, glib::Variant> = HashMap::from([("count", i64::from(on).to_variant()), ("count-visible", on.to_variant()), ("urgent", on.to_variant())]);
    let args = (format!("application://{}.desktop", crate::platform::APP_ID), props).to_variant();
    let _ = bus.emit_signal(None, "/io/github/icem0nger/virshadmin", "com.canonical.Unity.LauncherEntry", "Update", Some(&args));
}

fn install(app: &Rc<App>) {
    let m = &app.updates;
    if let Err(e) = up::own_prefix() {
        m.say(&format!("{e:#}"));
        return;
    }
    m.busy.set(true);
    m.install.set_sensitive(false);
    m.check.set_sensitive(false);
    m.say("Downloading the release, checking it and installing it. ViRSHadmin restarts when it's done…");
    let app = app.clone();
    glib::spawn_future_local(async move {
        let r = gio::spawn_blocking(|| up::latest().and_then(|rel| up::install(&rel).map(|_| rel.version)))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
        let m = &app.updates;
        m.busy.set(false);
        match r {
            Ok(v) => {
                {
                    let mut c = app.config.borrow_mut();
                    c.update_version.clear();
                    c.update_notes.clear();
                    c.save();
                }
                *m.ready.borrow_mut() = Some(v.clone());
                hints(&app, None);
                show(&app);
                m.install.set_visible(false);
                m.check.set_visible(false);
                m.restart.set_visible(true);
                // never cut off a running job or something half typed
                let why = if app.jobs.get() > 0 {
                    "a job is still running"
                } else if app.window.visible_dialog().is_some() {
                    "a window is still open"
                } else {
                    m.say(&format!("ViRSHadmin {v} is installed. Restarting…"));
                    let app = app.clone();
                    glib::timeout_add_local_once(Duration::from_millis(1200), move || restart(&app));
                    return;
                };
                m.say(&format!("ViRSHadmin {v} is installed, but {why}: press Restart when you're ready. Running VMs aren't touched."));
                app.note(&format!("ViRSHadmin {v} is installed: restart it when you're ready"), 8);
            }
            Err(e) => {
                m.install.set_sensitive(true);
                m.check.set_sensitive(true);
                show(&app);
                m.say(&format!("Update failed: {e:#}"));
            }
        }
    });
}

fn restart(app: &Rc<App>) {
    match up::restart() {
        Ok(()) => app.quit(),
        Err(e) => app.updates.say(&format!("{e:#}")),
    }
}

/// The same yellow glow as the banner's mark, small enough for the header.
pub const CSS: &str = r#"
.update-mark {
  color: #1c1400; background: #facc15; font-weight: 800; font-size: 11px;
  border-radius: 99px; padding: 0 10px; min-height: 24px;
  box-shadow: 0 0 10px 1px rgba(250,204,21,0.75);
  animation: new-build-glow 1.6s ease-in-out infinite alternate;
}
.update-mark:hover { background: #fde047; }
"#;

pub fn init(app: &Rc<App>) {
    show(app);
    let m = &app.updates;
    for b in [&m.button, &app.banner.marker, &app.banner.version] {
        let a = app.clone();
        b.connect_clicked(move |b| open_at(&a, b.upcast_ref()));
    }
    let on = |b: &gtk::Button, f: fn(&Rc<App>)| {
        let a = app.clone();
        b.connect_clicked(move |_| f(&a));
    };
    on(&m.check, |a| check(a, true));
    on(&m.install, install);
    on(&m.restart, restart);
    // a click on the desktop notification
    if let Some(gapp) = app.window.application() {
        let act = gio::SimpleAction::new("updates", None);
        let a = app.clone();
        act.connect_activate(move |_, _| open(&a, false));
        gapp.add_action(&act);
    }
    // soon after every start, so a fresh release isn't missed for a day;
    // after that whenever the chosen interval has passed
    {
        let app = app.clone();
        glib::timeout_add_local_once(Duration::from_secs(4), move || {
            hints(&app, offered(&app));
            check_if_older(&app, 300);
        });
    }
    {
        let app = app.clone();
        glib::timeout_add_local(Duration::from_secs(900), move || {
            let due = {
                let c = app.config.borrow();
                up::due(&c.update_interval, c.update_last, up::now())
            };
            if due {
                check(&app, false);
            }
            glib::ControlFlow::Continue
        });
    }
    // while a release is offered: the tray icon blinks, and the taskbar is told
    // again now and then (one sent before its button exists is lost)
    {
        let app = app.clone();
        let n = Cell::new(0u32);
        glib::timeout_add_local(Duration::from_millis(700), move || {
            if app.updates.ready.borrow().is_none() {
                if let Some(v) = offered(&app) {
                    n.set(n.get().wrapping_add(1));
                    if let Some(t) = app.tray.borrow().as_ref() {
                        tray::set_offer(t, Some(v), n.get() % 2 == 0);
                    }
                    if n.get() % 21 == 0 {
                        taskbar(&app, true);
                    }
                }
            }
            glib::ControlFlow::Continue
        });
    }
}

fn when(secs: u64) -> String {
    if secs == 0 {
        return "never".into();
    }
    let ago = up::now().saturating_sub(secs);
    match ago {
        0..=89 => "just now".into(),
        90..=5399 => format!("{} minutes ago", ago / 60),
        5400..=129_599 => format!("{} hours ago", ago / 3600),
        _ => format!("{} days ago", ago / 86_400),
    }
}

/// Settings → Updates.
pub fn settings_group(app: &Rc<App>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder()
        .title("Updates")
        .description(format!("When a new release is out, the NEW BUILD mark at the top says so and the tray icon blinks: click it to see what's new and to update. Releases come from github.com/{}. This is {}.", up::REPO, up::VERSION))
        .build();
    let labels: Vec<&str> = up::INTERVALS.iter().map(|i| i.1).collect();
    let every = adw::ComboRow::builder().title("Check for updates").subtitle("Also at every start, unless it's Never").model(&gtk::StringList::new(&labels)).build();
    let cur = app.config.borrow().update_interval.clone();
    every.set_selected(up::INTERVALS.iter().position(|i| i.0 == cur).unwrap_or(3) as u32);
    {
        let app = app.clone();
        every.connect_selected_notify(move |c| {
            let mut cfg = app.config.borrow_mut();
            cfg.update_interval = up::INTERVALS[(c.selected() as usize).min(up::INTERVALS.len() - 1)].0.to_string();
            cfg.save();
        });
    }
    g.add(&every);

    let last = adw::ActionRow::builder().title("Last check").subtitle_selectable(true).build();
    let now = gtk::Button::builder().label("Check now").valign(gtk::Align::Center).css_classes(["pill", "small"]).build();
    last.add_suffix(&now);
    let fill = {
        let app = app.clone();
        let last = last.clone();
        move || {
            let c = app.config.borrow();
            let mut s = when(c.update_last);
            if !c.update_error.is_empty() {
                s.push_str(&format!(" · failed: {}", c.update_error));
            } else if !c.update_version.is_empty() {
                s.push_str(&format!(" · {} is available (NEW BUILD at the top)", c.update_version));
            } else if c.update_last > 0 {
                s.push_str(" · up to date");
            }
            if up::managed() {
                s.push_str(&format!("\nInstalled as a package: {}", up::MANAGED));
            } else if let Err(e) = up::own_prefix() {
                s.push_str(&format!("\nCan't update itself: {e:#}"));
            }
            last.set_subtitle(&glib::markup_escape_text(&s));
        }
    };
    fill();
    *app.updates_changed.borrow_mut() = Some(Box::new(fill));
    {
        let app = app.clone();
        now.connect_clicked(move |_| {
            check(&app, true);
        });
    }
    g.add(&last);
    g
}
