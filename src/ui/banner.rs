//! Slim banner across the top of the window (same look as assets/banner.svg),
//! with a glowing yellow "NEW BUILD · date time" marker for the first few
//! starts of each new build.

use adw::prelude::*;

use crate::config::Config;

/// Set by build.rs: seconds since 1970 and local "YYYY-MM-DD HH:MM" of the build.
pub const BUILD_ID: &str = env!("VIRSHADMIN_BUILD_ID");
pub const BUILD_TIME: &str = env!("VIRSHADMIN_BUILD_TIME");
/// The marker shows on this many starts of a new build.
pub const SHOW_RUNS: u32 = 4;

pub struct Banner {
    pub root: gtk::Box,
    pub marker: gtk::Label,
}

pub fn new() -> Banner {
    let root = gtk::Box::builder().spacing(14).css_classes(["app-banner"]).build();
    let icon = gtk::Image::builder().icon_name(crate::platform::APP_ID).pixel_size(40).build();
    let title = gtk::Label::builder()
        .use_markup(true)
        .label("ViRSH<span foreground='#c4b5fd'>admin</span>")
        .xalign(0.0)
        .css_classes(["banner-title"])
        .build();
    let tagline = gtk::Label::builder()
        .label("libvirt &amp; KVM virtual machines, without the XML")
        .use_markup(true)
        .xalign(0.0)
        .ellipsize(gtk::pango::EllipsizeMode::End)
        .css_classes(["banner-tagline"])
        .build();
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).hexpand(true).build();
    text.append(&title);
    text.append(&tagline);
    let when = if BUILD_TIME.is_empty() { String::new() } else { format!(" · {BUILD_TIME}") };
    let marker = gtk::Label::builder()
        .label(format!("NEW BUILD{when}"))
        .css_classes(["new-build"])
        .valign(gtk::Align::Center)
        .tooltip_text(format!("Shown on the first {SHOW_RUNS} starts of a new build"))
        .visible(false)
        .build();
    let version = gtk::Label::builder()
        .label(format!("v{}", env!("CARGO_PKG_VERSION")))
        .css_classes(["banner-version"])
        .valign(gtk::Align::Center)
        .build();
    root.append(&icon);
    root.append(&text);
    root.append(&marker);
    root.append(&version);
    Banner { root, marker }
}

/// Count one start of this build. Returns whether the NEW BUILD marker shows.
pub fn count_run(cfg: &mut Config) -> bool {
    if cfg.build_seen != BUILD_ID {
        cfg.build_seen = BUILD_ID.to_string();
        cfg.build_runs = 0;
    }
    cfg.build_runs = cfg.build_runs.saturating_add(1);
    cfg.save();
    cfg.build_runs <= SHOW_RUNS
}

pub const CSS: &str = r#"
.app-banner {
  background-image: linear-gradient(100deg, #1e1b4b 0%, #3b0764 45%, #6d28d9 80%, #a21caf 100%);
  padding: 8px 16px;
}
.banner-title { color: #ffffff; font-size: 20px; font-weight: 800; letter-spacing: -0.3px; }
.banner-tagline { color: rgba(255,255,255,0.72); font-size: 12px; }
.banner-version {
  color: rgba(255,255,255,0.75); font-size: 11px; font-weight: 700;
  border: 1px solid rgba(255,255,255,0.25); border-radius: 99px; padding: 1px 9px;
}
.new-build {
  color: #fde047; font-weight: 900; font-size: 13px; letter-spacing: 1px;
  text-shadow: 0 0 6px rgba(250,204,21,0.9), 0 0 14px rgba(250,204,21,0.55);
  animation: new-build-glow 1.6s ease-in-out infinite alternate;
}
@keyframes new-build-glow {
  from { text-shadow: 0 0 3px rgba(250,204,21,0.55), 0 0 8px rgba(250,204,21,0.25); }
  to   { text-shadow: 0 0 8px rgba(253,224,71,1.0),  0 0 20px rgba(250,204,21,0.75); }
}
"#;
