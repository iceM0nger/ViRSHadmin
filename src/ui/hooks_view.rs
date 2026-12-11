//! "Before start script" group on the Hardware tab (see `hooks.rs`).

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::App;
use crate::hooks::{self, Dispatcher};

pub struct HooksView {
    pub group: adw::PreferencesGroup,
    state: adw::ActionRow,
    others: adw::ActionRow,
    editor: gtk::Box,
    view: gtk::TextView,
    save: gtk::Button,
    remove: gtk::Button,
}

impl HooksView {
    pub fn new() -> HooksView {
        let group = adw::PreferencesGroup::builder()
            .title("Before start script")
            .description("Runs as root right before this VM starts, every time: from ViRSHadmin, virsh or autostart. If it fails, the VM doesn't start.")
            .build();
        let save = gtk::Button::builder().label("Save").css_classes(["suggested-action"]).valign(gtk::Align::Center).tooltip_text("Save as root (asks for your password)").build();
        let remove = gtk::Button::builder().icon_name("user-trash-symbolic").css_classes(["flat"]).valign(gtk::Align::Center).tooltip_text("Remove the script").build();
        let buttons = gtk::Box::builder().spacing(6).build();
        buttons.append(&remove);
        buttons.append(&save);
        group.set_header_suffix(Some(&buttons));
        let state = adw::ActionRow::builder().title("Hook").subtitle_selectable(true).build();
        state.add_css_class("property");
        let others = adw::ActionRow::builder().title("Other scripts in this folder").visible(false).build();
        others.add_css_class("property");
        group.add(&state);
        group.add(&others);
        let view = gtk::TextView::builder()
            .monospace(true)
            .wrap_mode(gtk::WrapMode::None)
            .top_margin(10)
            .bottom_margin(10)
            .left_margin(12)
            .right_margin(12)
            .css_classes(["hook-editor"])
            .build();
        let scroll = gtk::ScrolledWindow::builder().child(&view).min_content_height(240).css_classes(["card"]).build();
        let editor = gtk::Box::builder().orientation(gtk::Orientation::Vertical).margin_top(12).build();
        editor.append(&scroll);
        group.add(&editor);
        HooksView { group, state, others, editor, view, save, remove }
    }

    /// Re-read the script and hook state for the current VM.
    pub fn fill(&self, app: &Rc<App>, vm: &str) {
        let uri = app.uri();
        let usable = crate::hostinfo::is_local_uri(&uri) && !uri.contains("/session") && !uri.starts_with("test:");
        let testing = std::env::var_os("VIRSHADMIN_HOOKS_DIR").is_some();
        if !(usable || testing) {
            self.state.set_subtitle("Only for VMs on this PC's system libvirt (qemu:///system): hooks live on the host that runs the VM.");
            self.others.set_visible(false);
            self.editor.set_visible(false);
            self.save.set_visible(false);
            self.remove.set_visible(false);
            return;
        }
        self.editor.set_visible(true);
        self.save.set_visible(true);
        self.remove.set_visible(true);
        let st = hooks::status(vm);
        let folder = hooks::before_start_dir(&st.base, vm);
        let esc = |s: &str| glib::markup_escape_text(s).to_string();
        self.state.set_subtitle(&match st.dispatcher {
            Dispatcher::DropIn if st.script.is_some() => format!(
                "Active · {} · run by qemu.d/{} next to your own qemu hook (restart libvirt once if it's new)",
                esc(&folder.join(hooks::SCRIPT).to_string_lossy()),
                hooks::DROPIN_NAME
            ),
            Dispatcher::DropIn => format!("No script yet · saving puts it in {}", esc(&folder.to_string_lossy())),
            Dispatcher::Ours | Dispatcher::Compatible if st.script.is_some() => format!("Active · {}", esc(&folder.join(hooks::SCRIPT).to_string_lossy())),
            Dispatcher::Ours | Dispatcher::Compatible => format!("No script yet · saving puts it in {}", esc(&folder.to_string_lossy())),
            Dispatcher::Missing => "Not set up yet · saving also installs libvirt's qemu hook (one time); then restart libvirt once so it notices".to_string(),
            Dispatcher::Foreign => format!(
                "{} is your own hook script; it stays as it is. Saving adds {} next to it (libvirt runs both), then restart libvirt once so it notices",
                esc(&st.base.join("qemu").to_string_lossy()),
                esc(&st.base.join("qemu.d").join(hooks::DROPIN_NAME).to_string_lossy())
            ),
        });
        if st.unreadable {
            self.others.set_visible(true);
            self.others.set_subtitle("This folder is root-only, so ViRSHadmin can't show what's in it");
        } else {
            self.others.set_visible(!st.others.is_empty());
            self.others.set_subtitle(&format!("{} · they run too, in name order", esc(&st.others.join(", "))));
        }
        self.save.set_sensitive(true);
        self.remove.set_sensitive(st.script.is_some());
        self.view.buffer().set_text(&st.script.unwrap_or_else(|| hooks::template(vm)));
    }

    pub fn wire(self: &Rc<Self>, app: &Rc<App>) {
        {
            let app = app.clone();
            let me = self.clone();
            self.save.connect_clicked(move |_| {
                let vm = app.vm.name();
                let b = me.view.buffer();
                let text = b.text(&b.start_iter(), &b.end_iter(), false).to_string();
                let was_missing = matches!(hooks::status(&vm).dispatcher, Dispatcher::Missing | Dispatcher::Foreign);
                let virsh = hooks::calls_virsh(&text);
                me.run(&app, "Saving the script", move || hooks::save(&vm, &text), move |app| {
                    let warn = if virsh {
                        " ⚠ The script calls virsh: libvirt waits for the hook while it runs, so calling back into libvirt can hang it. \
                          For the network, run virsh net-autostart default once instead."
                    } else {
                        ""
                    };
                    if was_missing {
                        app.note(&format!("Saved. libvirt only sees a new hook when it starts: sudo systemctl restart {} (running VMs keep running).{warn}", hooks::daemon()), 20);
                    } else if virsh {
                        app.note(&format!("Before start script saved.{warn}"), 20);
                    } else {
                        app.toast("Before start script saved");
                    }
                });
            });
        }
        {
            let app = app.clone();
            let me = self.clone();
            self.remove.connect_clicked(move |_| {
                let vm = app.vm.name();
                me.run(&app, "Removing the script", move || hooks::remove(&vm), |app| app.toast("Before start script removed"));
            });
        }
    }

    /// Run a (possibly password-prompting) job off the UI thread, then refresh.
    fn run(self: &Rc<Self>, app: &Rc<App>, what: &'static str, job: impl FnOnce() -> anyhow::Result<()> + Send + 'static, ok: impl FnOnce(&Rc<App>) + 'static) {
        self.save.set_sensitive(false);
        self.remove.set_sensitive(false);
        let app = app.clone();
        let me = self.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(job).await.unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
            match r {
                Ok(()) => ok(&app),
                Err(e) => app.error(what, &e),
            }
            me.fill(&app, &app.vm.name());
        });
    }
}
