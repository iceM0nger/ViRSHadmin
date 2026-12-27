//! Animated banner across the top of the window (same look as assets/banner.svg),
//! with a glowing yellow NEW BUILD marker: a new release to install, or the
//! build date for the first few starts of each new build. Click it (or the
//! version) for what's new and updates; ui/updates.rs fills it in.

mod constellation;

use adw::prelude::*;

use crate::config::Config;

/// Set by build.rs: seconds since 1970 and local "YYYY-MM-DD HH:MM" of the build.
pub const BUILD_ID: &str = env!("VIRSHADMIN_BUILD_ID");
pub const BUILD_TIME: &str = env!("VIRSHADMIN_BUILD_TIME");
/// The marker shows on this many starts of a new build.
pub const SHOW_RUNS: u32 = 4;

pub struct Banner {
    pub root: gtk::Box,
    pub marker: gtk::Button,
    pub marker_text: gtk::Label,
    pub version: gtk::Button,
}

pub fn new() -> Banner {
    let root = gtk::Box::builder().spacing(14).css_classes(["app-banner"]).build();
    let icon = gtk::Image::builder().icon_name(crate::platform::APP_ID).pixel_size(48).build();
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
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).valign(gtk::Align::Center).build();
    text.append(&title);
    text.append(&tagline);
    let marker_text = gtk::Label::builder().use_markup(true).justify(gtk::Justification::Center).css_classes(["new-build"]).build();
    let marker = gtk::Button::builder().child(&marker_text).css_classes(["flat", "banner-button"]).valign(gtk::Align::Center).visible(false).build();
    let version = gtk::Button::builder()
        .label(format!("v{}", env!("CARGO_PKG_VERSION")))
        .css_classes(["flat", "banner-version"])
        .valign(gtk::Align::Center)
        .tooltip_text("What's new and updates")
        .build();
    root.append(&icon);
    root.append(&text);
    let art = constellation::artwork();
    root.append(&art);
    root.append(&marker);
    art.set_content_height(82);
    root.append(&version);
    Banner { root, marker, marker_text, version }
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
  border: 1px solid rgba(255,255,255,0.25); border-radius: 99px; padding: 1px 9px; min-height: 0;
}
.banner-version:hover, .banner-button:hover { background: rgba(255,255,255,0.14); }
.banner-button { padding: 2px 10px; min-height: 0; }
.new-build {
  color: #fde047; font-weight: 700; font-size: 12px;
  text-shadow: 0 0 6px rgba(250,204,21,0.9), 0 0 14px rgba(250,204,21,0.55);
  animation: new-build-glow 1.6s steps(16) infinite alternate;
}
@keyframes new-build-glow {
  from { text-shadow: 0 0 3px rgba(250,204,21,0.55), 0 0 8px rgba(250,204,21,0.25); }
  to   { text-shadow: 0 0 8px rgba(253,224,71,1.0),  0 0 20px rgba(250,204,21,0.75); }
}
@keyframes frost-vir {
  from { background-position: 0% 50%, 100% 50%, -40% 50%, 8% 100%, center, center; }
  to { background-position: 100% 50%, 0% 50%, 140% 50%, 92% 100%, center, center; }
}
.app-banner {
  background-image: radial-gradient(ellipse 50% 100% at 50% 100%, alpha(#66dcff, .31), transparent),
    radial-gradient(ellipse 50% 95% at 50% 0%, alpha(#ff9bdd, .24), transparent),
    linear-gradient(66deg, transparent 26%, alpha(#66dcff, .08) 47%, alpha(#66dcff, .26) 49%, transparent 50%, alpha(#ff9bdd, .11) 55%, transparent 72%),
    radial-gradient(ellipse 50% 100% at 50% 100%, alpha(#66dcff, .95), transparent),
    none, linear-gradient(100deg, #1e1b4b, #3b0764 45%, #6d28d9 80%, #a21caf);
  background-repeat: no-repeat;
  background-size: 58% 100%, 48% 100%, 35% 100%, 24% 2px, 100% 100%, 100% 100%;
  background-position: 0% 50%, 100% 50%, -40% 50%, 8% 100%, center, center;
  /* steps: 15 redraws a second, not one for every frame of the monitor */
  animation: frost-vir 14s steps(210) infinite alternate;
}
.app-banner.still { animation-play-state: paused; }
"#;
