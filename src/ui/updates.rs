//! The UPDATE mark in the banner, its popover (notes, Update now, Restart),
//! the check on a schedule, and Settings → Updates.

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use super::App;
use crate::update as up;

pub struct UpdateMark {
    pub button: gtk::MenuButton,
    notes: gtk::Label,
    status: gtk::Label,
    install: gtk::Button,
    restart: gtk::Button,
}

pub fn new() -> UpdateMark {
    let notes = gtk::Label::builder().xalign(0.0).yalign(0.0).wrap(true).max_width_chars(60).build();
    let scroll = gtk::ScrolledWindow::builder().child(&notes).propagate_natural_height(true).max_content_height(320).min_content_width(420).build();
    let status = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label", "caption"]).visible(false).build();
    let install = gtk::Button::builder().label("Update now").css_classes(["suggested-action", "pill"]).build();
    let restart = gtk::Button::builder().label("Restart ViRSHadmin").css_classes(["suggested-action", "pill"]).visible(false).build();
    let buttons = gtk::Box::builder().spacing(8).halign(gtk::Align::End).build();
    buttons.append(&install);
    buttons.append(&restart);
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).margin_start(6).margin_end(6).margin_top(6).margin_bottom(6).build();
    body.append(&gtk::Label::builder().label("What's new").xalign(0.0).css_classes(["title-4"]).build());
    body.append(&scroll);
    body.append(&status);
    body.append(&buttons);
    let pop = gtk::Popover::builder().child(&body).build();
    let button = gtk::MenuButton::builder()
        .label("UPDATE")
        .popover(&pop)
        .css_classes(["update-mark", "flat"])
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    UpdateMark { button, notes, status, install, restart }
}

impl UpdateMark {
    fn say(&self, text: &str) {
        self.status.set_text(text);
        self.status.set_visible(!text.is_empty());
    }
}

/// Show or hide the mark for what the config remembers.
fn show(app: &App) {
    let (v, notes) = {
        let c = app.config.borrow();
        (c.update_version.clone(), c.update_notes.clone())
    };
    let m = &app.updates;
    let offered = !v.is_empty() && up::is_newer(&v, up::VERSION);
    m.button.set_visible(offered);
    if offered {
        m.button.set_label(&format!("⬆ {v}"));
        m.notes.set_text(&format!("ViRSHadmin {v} (this is {})\n\n{}", up::VERSION, up::plain_notes(&notes)));
        if up::managed() {
            // the package manager updates this copy: say how, offer nothing to install
            m.install.set_visible(false);
            m.say(&format!("Update available: {}.", up::MANAGED));
        }
    }
}

/// Look for a release; `manual` says the result in a toast either way.
pub fn check(app: &Rc<App>, manual: bool) {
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
        show(&app);
        let now = app.config.borrow().update_version.clone();
        match r {
            Ok(_) if !now.is_empty() && (manual || now != was) => app.toast(&format!("ViRSHadmin {now} is available: click ⬆ {now} at the top of the list")),
            Ok(rel) if manual => app.toast(&format!("ViRSHadmin {} is up to date (newest release: {})", up::VERSION, rel.version)),
            Err(e) if manual => app.error("Looking for updates", &e),
            _ => {}
        }
        if let Some(f) = app.updates_changed.borrow().as_ref() {
            f();
        }
    });
}

fn install(app: &Rc<App>) {
    let m = &app.updates;
    if let Err(e) = up::own_prefix() {
        m.say(&format!("{e:#}"));
        return;
    }
    m.install.set_sensitive(false);
    m.say("Downloading the release and checking its SHA-256…");
    let app = app.clone();
    glib::spawn_future_local(async move {
        let r = gio::spawn_blocking(|| up::latest().and_then(|rel| up::install(&rel).map(|_| rel.version)))
            .await
            .unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
        let m = &app.updates;
        match r {
            Ok(v) => {
                {
                    let mut c = app.config.borrow_mut();
                    c.update_version.clear();
                    c.update_notes.clear();
                    c.save();
                }
                m.say(&format!("ViRSHadmin {v} is installed. Restart to use it (running VMs aren't touched)."));
                m.install.set_visible(false);
                m.restart.set_visible(true);
                m.button.set_label(&format!("⟳ {v}"));
            }
            Err(e) => {
                m.install.set_sensitive(true);
                m.say(&format!("Update failed, nothing changed: {e:#}"));
            }
        }
    });
}

/// The same yellow glow as the banner's NEW BUILD marker, small enough for the header.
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
    {
        let a = app.clone();
        app.updates.install.connect_clicked(move |_| install(&a));
    }
    {
        let a = app.clone();
        app.updates.restart.connect_clicked(move |_| match up::restart() {
            Ok(()) => a.quit(),
            Err(e) => a.updates.say(&format!("{e:#}")),
        });
    }
    // a check when one is due: shortly after start, then once an hour
    let tick = {
        let app = app.clone();
        move || {
            let (iv, last) = {
                let c = app.config.borrow();
                (c.update_interval.clone(), c.update_last)
            };
            if up::due(&iv, last, up::now()) {
                check(&app, false);
            }
        }
    };
    let t = tick.clone();
    glib::timeout_add_local_once(Duration::from_secs(15), t);
    glib::timeout_add_local(Duration::from_secs(3600), move || {
        tick();
        glib::ControlFlow::Continue
    });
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
        .description(format!("New releases from github.com/{}: downloaded, checked against their SHA-256 and installed like install.sh does. This is {}.", up::REPO, up::VERSION))
        .build();
    let labels: Vec<&str> = up::INTERVALS.iter().map(|i| i.1).collect();
    let every = adw::ComboRow::builder().title("Look for updates").model(&gtk::StringList::new(&labels)).build();
    let cur = app.config.borrow().update_interval.clone();
    every.set_selected(up::INTERVALS.iter().position(|i| i.0 == cur).unwrap_or(1) as u32);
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
                s.push_str(&format!(" · {} is available (⬆ at the top of the VM list)", c.update_version));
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
