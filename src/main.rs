mod backend;
mod config;
mod domxml;
mod ui;

use adw::prelude::*;

fn main() -> gtk::glib::ExitCode {
    // libvirt prints every error to stderr by default; we show them as toasts instead
    virt::error::clear_error_callback();
    let app = adw::Application::builder().application_id("io.github.icem0nger.ViRSHadmin").build();
    app.set_accels_for_action("win.new-vm", &["<Control>n"]);
    app.set_accels_for_action("win.refresh", &["F5", "<Control>r"]);
    for i in 1..=5 {
        app.set_accels_for_action(&format!("win.tab({i})"), &[&format!("<Alt>{i}")]);
    }
    app.connect_activate(|app| {
        // single window: re-activating just raises it
        if let Some(w) = app.active_window() {
            w.present();
            return;
        }
        ui::build(app);
    });
    app.run()
}
