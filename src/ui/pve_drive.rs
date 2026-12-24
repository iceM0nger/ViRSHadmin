//! A Proxmox guest's drive as an expander, like a local VM's drive:
//! info and partitions, I/O graph, check / repair, grow / trim, move or
//! convert, and a way to the Backups tab. Everything runs on the server.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::App;
use super::graph::Graph;
use super::nic_row::{mark_header, plain};
use super::pve_devices::{R_CANCEL, confirm, dialog, switch};
use super::pve_page::run;
use crate::backend::VmState;
use crate::pve::{Guest, Kind};
use crate::pve_disk::{self, DiskInfo};
use crate::pve_info::GuestDisk;

fn pill(label: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder().label(label).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["pill", "small"]).build()
}

fn tool_row(row: &adw::ExpanderRow, title: &str, sub: &str, buttons: &[&gtk::Button]) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(title).subtitle(sub).build();
    for b in buttons {
        r.add_suffix(*b);
    }
    plain(&r);
    row.add_row(&r);
    r
}

struct Ui {
    app: Rc<App>,
    g: Guest,
    k: GuestDisk,
    info: gtk::Label,
    result: gtk::Label,
    result_row: adw::PreferencesRow,
    spinner: gtk::Spinner,
    check_row: adw::ActionRow,
    check: gtk::Button,
    repair: gtk::Button,
    details: gtk::Button,
    facts: RefCell<Option<DiskInfo>>,
}

impl Ui {
    fn ct(&self) -> bool {
        self.g.kind == Kind::Ct
    }
    fn off(&self) -> bool {
        self.g.state == VmState::Off
    }
    fn show(&self, text: &str) {
        self.result.set_text(text.trim());
        self.result_row.set_visible(!text.trim().is_empty());
    }
    fn busy(&self, on: bool) {
        self.spinner.set_visible(on);
        self.spinner.set_spinning(on);
    }

    /// Enable what fits the disk and the guest's state.
    fn update(&self) {
        let f = self.facts.borrow();
        let active = f.as_ref().is_some_and(|i| i.active);
        let qcow = f.as_ref().is_some_and(|i| i.format == "qcow2");
        self.details.set_sensitive(active);
        if self.ct() {
            self.check.set_sensitive(self.off() && self.k.slot != "" && (self.k.slot == "rootfs" || self.k.slot.starts_with("mp")));
            self.check_row.set_subtitle(if self.off() { "Checks and repairs its file system (pct fsck)" } else { "Shut the container down first" });
        } else {
            self.check.set_sensitive(qcow && self.off());
            self.repair.set_sensitive(qcow && self.off());
            self.check_row.set_subtitle(if f.is_none() {
                "…"
            } else if !qcow {
                "Only qcow2 images can be checked here (this one is raw: check it inside the guest)"
            } else if !self.off() {
                "Shut the VM down first: Check reads only, Repair fixes the image"
            } else {
                "Check reads only; Repair fixes leaks and errors in the image"
            });
        }
    }

    /// Run a command on the server and show what it said.
    fn go(self: &Rc<Self>, cmd: String, busy: &str) {
        self.go_then(cmd, busy, None, |t| t.to_string());
    }

    /// `done`: the page is read again afterwards, and this is said in a toast.
    fn go_then(self: &Rc<Self>, cmd: String, busy: &str, done: Option<String>, shape: fn(&str) -> String) {
        let Some(p) = self.app.pve.borrow().clone() else { return };
        self.show(busy);
        self.busy(true);
        let ui = self.clone();
        let job = self.app.job();
        run(&self.app, p, move |p| p.run_task(&cmd), move |app, r| {
            drop(job);
            ui.busy(false);
            match (r, &done) {
                (Ok(_), Some(msg)) => app.toast(msg),
                (Err(e), Some(_)) => app.error(&format!("{} on {}", ui.k.slot, ui.g.name), &e),
                (Ok(t), None) => ui.show(&if t.trim().is_empty() { "Done.".to_string() } else { shape(&t) }),
                (Err(e), None) => ui.show(&format!("Failed: {e:#}")),
            }
            if done.is_some() {
                app.refresh();
                app.pve_page.reload(app);
            }
        });
    }

    fn load_info(self: &Rc<Self>) {
        let Some(p) = self.app.pve.borrow().clone() else { return };
        let vol = self.k.volume.clone();
        let ui = self.clone();
        run(&self.app, p, move |p| p.disk_info(&vol), move |_, r| {
            match r {
                Ok(i) => {
                    let b = crate::hostinfo::bytes;
                    let mut t = vec![format!("{} · {} disk · {} used on the storage", i.format, b(i.virtual_size), b(i.actual_size))];
                    if i.snapshots > 0 {
                        t.push(format!("{} snapshots inside the image", i.snapshots));
                    }
                    if !i.backing.is_empty() {
                        t.push(format!("based on {}", i.backing));
                    }
                    t.push(i.path.clone());
                    if !i.active {
                        t.push("LVM volume: it only exists while the guest runs, so partitions can't be read now".into());
                    }
                    ui.info.set_text(&t.join("\n"));
                    *ui.facts.borrow_mut() = Some(i);
                }
                Err(e) => ui.info.set_text(&format!("Can't read it: {e:#}")),
            }
            ui.update();
        });
    }
}

/// `edit` is the pencil that opens the grow / options dialog.
pub fn build(app: &Rc<App>, g: &Guest, k: &GuestDisk, title: &str, subtitle: &str, edit: gtk::Button, io: Option<&Graph>, agent: bool) -> adw::ExpanderRow {
    let row = adw::ExpanderRow::builder().title(glib::markup_escape_text(title).as_str()).subtitle(glib::markup_escape_text(subtitle).as_str()).build();
    row.add_prefix(&super::icons::header("drive-harddisk-symbolic"));
    plain(&row);
    mark_header(row.upcast_ref());
    let spinner = gtk::Spinner::builder().visible(false).valign(gtk::Align::Center).build();
    row.add_suffix(&spinner);
    row.add_suffix(&edit);

    let ct = g.kind == Kind::Ct;
    let running = g.state == VmState::Running;

    // a whole disk of the server passed through: nothing to run on it from here
    if !k.volume.contains(':') {
        let r = adw::ActionRow::builder()
            .title("Disk tools")
            .subtitle("This is a whole disk of the server passed through: see it under Disks in the server's Info tab")
            .build();
        plain(&r);
        row.add_row(&r);
        if let Some(gr) = io {
            add_graph(&row, gr);
        }
        return row;
    }

    // info, above the tools
    let info = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["caption"]).hexpand(true).label("…").build();
    let details = pill("Details", "Partitions and file systems (read through a read-only connection on the server)");
    let ibox = gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).margin_top(10).margin_bottom(10).build();
    let ihead = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
    ihead.append(&gtk::Label::builder().label("Info").xalign(0.0).css_classes(["heading"]).build());
    ihead.append(&info);
    ibox.append(&ihead);
    ibox.append(&details);
    let info_row = adw::PreferencesRow::builder().child(&ibox).activatable(false).build();
    plain(&info_row);
    row.add_row(&info_row);
    details.set_sensitive(false);
    // what the last tool said, right under Info
    let result = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["monospace", "caption"]).margin_start(12).margin_end(12).margin_top(10).margin_bottom(10).build();
    let result_row = adw::PreferencesRow::builder().child(&result).activatable(false).visible(false).build();
    plain(&result_row);
    row.add_row(&result_row);

    let check = pill(if ct { "Check & fix" } else { "Check" }, if ct { "Check and repair the file system (container off)" } else { "Look for errors in the image without changing it (VM off)" });
    let repair = pill("Repair", "Fix leaks and errors in the image (VM off)");
    let check_row = if ct { tool_row(&row, "Check and repair", "…", &[&check]) } else { tool_row(&row, "Check and repair", "…", &[&check, &repair]) };
    check.set_sensitive(false);
    repair.set_sensitive(false);

    let grow = pill("Grow", "Make the disk bigger");
    let trim = pill("Trim", "Give the guest's free space back to the storage");
    let agent = !ct && agent;
    let trim_ok = running && (ct || agent);
    trim.set_sensitive(trim_ok);
    tool_row(
        &row,
        "Size",
        &if !running {
            "Grow makes it bigger. Trim works while it runs".to_string()
        } else if !ct && !agent {
            "Grow makes it bigger. Trim needs the QEMU guest agent (Hardware tab) running in the VM".to_string()
        } else if !ct {
            "Grow makes it bigger. Trim gives free space back (needs Discard on, in this disk's options)".to_string()
        } else {
            "Grow makes it bigger. Trim gives the container's free space back to the storage".to_string()
        },
        &[&grow, &trim],
    );

    let mv = pill("Move", "To another storage, or another format (qcow2 ↔ raw); works while it runs");
    let bk = pill("Back up", "Back up the whole guest (Backups tab)");
    tool_row(&row, "Copy", "Move it to another storage or format, or back up the guest", &[&mv, &bk]);

    if let Some(gr) = io {
        add_graph(&row, gr);
    }

    let ui = Rc::new(Ui { app: app.clone(), g: g.clone(), k: k.clone(), info, result, result_row, spinner, check_row, check: check.clone(), repair: repair.clone(), details: details.clone(), facts: RefCell::default() });
    ui.update();
    {
        let ui = ui.clone();
        let loaded = std::cell::Cell::new(false);
        row.connect_expanded_notify(move |r| {
            if r.is_expanded() && !loaded.replace(true) {
                ui.load_info();
            }
        });
    }
    let on = |b: &gtk::Button, f: fn(&Rc<Ui>)| {
        let ui = ui.clone();
        b.connect_clicked(move |_| f(&ui));
    };
    on(&details, |ui| {
        let Some(i) = ui.facts.borrow().clone() else { return };
        let Some(p) = ui.app.pve.borrow().clone() else { return };
        ui.show("Reading partitions…");
        ui.busy(true);
        let ui2 = ui.clone();
        run(&ui.app, p, move |p| p.disk_parts(&i.path, &i.format), move |_, r| {
            ui2.busy(false);
            match r {
                Ok(parts) => {
                    let b = crate::hostinfo::bytes;
                    let lines: Vec<String> = parts
                        .iter()
                        .skip(1)
                        .enumerate()
                        .map(|(n, x)| {
                            let mut l = format!("Partition {} · {}", n + 1, b(x.size));
                            for v in [&x.fstype, &x.label, &x.kind] {
                                if !v.is_empty() {
                                    l.push_str(&format!(" · {v}"));
                                }
                            }
                            l
                        })
                        .collect();
                    let whole = parts.first().map(|x| if x.fstype.is_empty() { String::new() } else { format!("No partition table: the whole disk is {}", x.fstype) }).unwrap_or_default();
                    ui2.show(&if lines.is_empty() { if whole.is_empty() { "No partitions found (empty, or a format Linux can't read)".to_string() } else { whole } } else { lines.join("\n") });
                }
                Err(e) => ui2.show(&format!("Can't read the partitions: {e:#}")),
            }
        });
    });
    on(&check, |ui| {
        if ui.ct() {
            let Ok(cmd) = pve_disk::fsck_command(ui.g.vmid, &ui.k.slot) else { return };
            let ui2 = ui.clone();
            confirm(&ui.app, &format!("Check and fix {}?", ui.k.slot), "fsck repairs what it finds in the file system. The container stays off while it runs.", "Check & fix", move |_| {
                ui2.go(cmd.clone(), "Checking… (big volumes take a while)")
            });
        } else if let Some(i) = ui.facts.borrow().clone() {
            if let Ok(cmd) = pve_disk::check_command(&i.path, false) {
                ui.go(cmd, "Checking… (reads only)");
            }
        }
    });
    on(&repair, |ui| {
        let Some(i) = ui.facts.borrow().clone() else { return };
        let Ok(cmd) = pve_disk::check_command(&i.path, true) else { return };
        let ui2 = ui.clone();
        confirm(&ui.app, &format!("Repair {}?", ui.k.slot), "qemu-img fixes leaked space and errors in the image file. Run Check first to see what it finds; a backup before is a good idea.", "Repair", move |_| {
            ui2.go(cmd.clone(), "Repairing…")
        });
    });
    on(&grow, |ui| super::pve_devices::edit_disk(&ui.app, &ui.k.slot));
    on(&trim, |ui| ui.go_then(pve_disk::trim_command(ui.ct(), ui.g.vmid), "Trimming… (the guest reports what it gave back)", None, pve_disk::trim_summary));
    on(&mv, move_dialog);
    on(&bk, |ui| ui.app.pve_page.show_tab("backups"));
    row
}

fn add_graph(row: &adw::ExpanderRow, g: &Graph) {
    g.root.remove_css_class("card");
    g.root.set_margin_start(6);
    g.root.set_margin_end(6);
    if let Some(p) = g.root.parent() {
        if let Some(b) = p.downcast_ref::<adw::PreferencesRow>() {
            b.set_child(None::<&gtk::Widget>);
        }
    }
    let r = adw::PreferencesRow::builder().child(&g.root).activatable(false).build();
    plain(&r);
    row.add_row(&r);
}

fn move_dialog(ui: &Rc<Ui>) {
    let Some(p) = ui.app.pve.borrow().clone() else { return };
    let node = ui.g.node.clone();
    let ui = ui.clone();
    run(&ui.app.clone(), p, move |p| p.choices(&node), move |app, r| {
        let ch = match r {
            Ok(c) => c,
            Err(e) => return app.error("Reading the server's storages", &e),
        };
        let want = if ui.ct() { "rootdir" } else { "images" };
        let here = ui.k.volume.split(':').next().unwrap_or("").to_string();
        let stores: Vec<_> = ch.stores.iter().filter(|s| s.content.split(',').any(|c| c == want)).cloned().collect();
        if stores.is_empty() {
            return app.toast("No storage on the server holds disks");
        }
        let labels: Vec<String> = stores.iter().map(|s| format!("{}{} · {} free", s.name, if s.name == here { " (where it is)" } else { "" }, crate::hostinfo::bytes(s.avail))).collect();
        let list = gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
        let store = adw::ComboRow::builder().title("To storage").model(&list).build();
        store.set_selected(stores.iter().position(|s| s.name != here).unwrap_or(0) as u32);
        let fmts = ["", "qcow2", "raw", "vmdk"];
        let flist = gtk::StringList::new(&["As the storage likes it", "qcow2", "raw", "vmdk"]);
        let format = adw::ComboRow::builder().title("Format").subtitle("Only file storages (directory, NFS, CIFS) can pick").model(&flist).build();
        let delete = switch("Delete the old copy", "Off: it stays as an \"Unused disk\" until you delete it in the web UI", false);
        let rows: Vec<&gtk::Widget> = if ui.ct() { vec![store.upcast_ref(), delete.upcast_ref()] } else { vec![store.upcast_ref(), format.upcast_ref(), delete.upcast_ref()] };
        let d = dialog(
            &format!("Move {}", ui.k.slot),
            "Copies the disk to the storage you pick and switches the guest to the copy. A running VM keeps running.",
            &rows,
            &[R_CANCEL, ("save", "Move", adw::ResponseAppearance::Suggested)],
        );
        let ui2 = ui.clone();
        d.connect_response(None, move |_, r| {
            if r != "save" {
                return;
            }
            let st = &stores[(store.selected() as usize).min(stores.len() - 1)];
            let f = if ui2.ct() { "" } else { fmts[(format.selected() as usize).min(3)] };
            if st.name == here && f.is_empty() {
                return ui2.app.toast("That's where it is already: pick another storage or a format");
            }
            match pve_disk::move_command(ui2.ct(), ui2.g.vmid, &ui2.k.slot, &st.name, f, delete.is_active()) {
                Ok(cmd) => ui2.go_then(cmd, &format!("Moving to {}… (copies the whole disk; big ones take a while)", st.name), Some(format!("{} moved to {}", ui2.k.slot, st.name)), |t| t.to_string()),
                Err(e) => ui2.app.error("Move", &e),
            }
        });
        d.present(Some(&app.window));
    });
}
