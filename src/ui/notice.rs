//! The notices that slide in above a page ("The VM is running…").

use adw::prelude::*;
use gtk::glib;

/// How long the page below keeps redrawing; the slide itself takes 250 ms.
const SLIDE_US: i64 = 400_000;

/// An invisible background, there on every other frame of the slide.
pub const CSS: &str = "\n.sliding { background-color: alpha(@window_bg_color, 0.01); }\n";

/// Show or hide `notice`, which pushes `below` down or lets it back up.
///
/// GTK redraws only what changed, and for tall letters it misses their top
/// row of pixels: each step of the slide then left a dot of the "l" of
/// "General" behind. A background that comes and goes makes it redraw all of
/// `below`, the empty space above the first heading included.
pub fn reveal(notice: &adw::Banner, below: &impl IsA<gtk::Widget>, show: bool) {
    if notice.is_revealed() == show {
        return;
    }
    notice.set_revealed(show);
    let start = std::cell::Cell::new(None);
    below.add_tick_callback(move |w, clock| {
        let now = clock.frame_time();
        let first = start.get().unwrap_or(now);
        start.set(Some(first));
        if now - first > SLIDE_US {
            w.remove_css_class("sliding");
            return glib::ControlFlow::Break;
        }
        if w.has_css_class("sliding") {
            w.remove_css_class("sliding");
        } else {
            w.add_css_class("sliding");
        }
        glib::ControlFlow::Continue
    });
}
