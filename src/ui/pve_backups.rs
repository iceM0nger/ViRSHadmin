//! Proxmox guest backups (vzdump): list, back up now, restore, protect, delete.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;

use super::App;
use super::pve_devices::{R_CANCEL, confirm, current, dialog, label, switch};
use super::pve_page::run;
use super::pve_snapshots::when;
use crate::backend::VmState;
use crate::pve::{Guest, Kind};
use crate::pve_guest::{self, Backup, Backups};

pub struct BkView {
    pub page: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    data: RefCell<Backups>,
    /// a backup / restore is running (one at a time from here)
    busy: Cell<bool>,
    /// the guest these are for
    vmid: Cell<u32>,
}

impl BkView {
    pub fn new() -> BkView {
        let page = adw::PreferencesPage::new();
        super::info::widen(page.upcast_ref(), 900);
        BkView { page, groups: RefCell::default(), data: RefCell::default(), busy: Cell::new(false), vmid: Cell::new(0) }
    }

    fn clear(&self) {
        for g in self.groups.borrow_mut().drain(..) {
            self.page.remove(&g);
        }
    }

    fn add(&self, g: adw::PreferencesGroup) {
        self.page.add(&g);
        self.groups.borrow_mut().push(g);
    }

    /// "Reading…" until the list arrives.
    pub fn loading(&self, vmid: u32) {
        self.vmid.set(vmid);
        self.clear();
        self.add(adw::PreferencesGroup::builder().title("Backups").description("Reading the server's backup storages…").build());
    }

    pub fn fill(&self, app: &Rc<App>, g: &Guest, b: Backups) {
        if self.vmid.get() != g.vmid {
            return;
        }
        self.clear();
        let w = Rc::downgrade(app);
        let btn = |icon: &str, tip: &str, f: Rc<dyn Fn(&Rc<App>)>| {
            let b = gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build();
            let w = w.clone();
            b.connect_clicked(move |_| {
                if let Some(app) = w.upgrade() {
                    f(&app);
                }
            });
            b
        };
        let desc = if self.busy.get() {
            "A backup or restore is running…".to_string()
        } else if b.stores.is_empty() {
            "No storage on the server takes backups (Datacenter → Storage → content \"Backup\")".to_string()
        } else if b.list.is_empty() {
            format!("No backups yet on {}", b.stores.join(", "))
        } else {
            format!("{} on {}", if b.list.len() == 1 { "1 backup".to_string() } else { format!("{} backups", b.list.len()) }, b.stores.join(", "))
        };
        let gl = adw::PreferencesGroup::builder().title("Backups").description(desc).build();
        let now = btn("document-save-symbolic", "Back up now", Rc::new(back_up));
        now.set_sensitive(!b.stores.is_empty() && !self.busy.get());
        gl.set_header_suffix(Some(&now));
        for x in &b.list {
            let mut sub = vec![format!("{} · {} · {}", when(x.ctime), crate::hostinfo::bytes(x.size), x.storage)];
            if !x.notes.is_empty() {
                sub.push(x.notes.clone());
            }
            let file = x.volid.split_once(':').map(|v| v.1).unwrap_or(&x.volid);
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(file.rsplit('/').next().unwrap_or(file)).as_str())
                .subtitle(glib::markup_escape_text(&sub.join("\n")).as_str())
                .subtitle_selectable(true)
                .build();
            row.add_prefix(&super::icons::header(if x.protected { "changes-prevent-symbolic" } else { "document-save-symbolic" }));
            row.add_css_class("has-ico");
            let (v1, v2, v3) = (x.volid.clone(), x.volid.clone(), x.volid.clone());
            let prot = x.protected;
            row.add_suffix(&btn(
                if prot { "changes-allow-symbolic" } else { "changes-prevent-symbolic" },
                if prot { "Unprotect (allow deleting)" } else { "Protect from deleting and pruning" },
                Rc::new(move |app| volume(app, &v1, if prot { "unprotect" } else { "protect" })),
            ));
            let rs = btn("document-revert-symbolic", "Restore", Rc::new(move |app| restore(app, &v2)));
            rs.set_sensitive(!self.busy.get());
            row.add_suffix(&rs);
            let del = btn("user-trash-symbolic", if prot { "Protected: unprotect it first" } else { "Delete this backup" }, Rc::new(move |app| volume(app, &v3, "delete")));
            del.set_sensitive(!prot);
            row.add_suffix(&del);
            gl.add(&row);
        }
        self.add(gl);

        let gj = adw::PreferencesGroup::builder()
            .title("Scheduled backups")
            .description(if b.jobs.is_empty() { "No backup job covers this guest (Datacenter → Backup in the web UI)" } else { "Backup jobs that include this guest (set up in the web UI)" })
            .build();
        for j in &b.jobs {
            let mut sub = format!("to {} · mode {}", if j.storage.is_empty() { "—" } else { &j.storage }, j.mode);
            if !j.enabled {
                sub.push_str(" · disabled");
            }
            if !j.comment.is_empty() {
                sub.push_str(&format!("\n{}", j.comment));
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(if j.schedule.is_empty() { "Schedule" } else { &j.schedule }).as_str())
                .subtitle(glib::markup_escape_text(&sub).as_str())
                .build();
            row.add_prefix(&super::icons::header("alarm-symbolic"));
            row.add_css_class("has-ico");
            gj.add(&row);
        }
        self.add(gj);
        super::icons::decorate(self.page.upcast_ref());
        *self.data.borrow_mut() = b;
    }
}

use gtk::glib;

/// Read the list again.
pub fn load(app: &Rc<App>, g: &Guest) {
    let Some(p) = app.pve.borrow().clone() else { return };
    app.pve_page.bk.loading(g.vmid);
    let g2 = g.clone();
    let g = g.clone();
    run(app, p, move |p| p.backups(&g2), move |app, r| {
        match r {
            Ok(b) => app.pve_page.bk.fill(app, &g, b),
            Err(e) => {
                app.pve_page.bk.fill(app, &g, Backups::default());
                app.error("Reading backups", &e);
            }
        }
    });
}

/// Run a long task (backup, restore), then read things again.
fn task(app: &Rc<App>, g: &Guest, cmd: String, busy: String, done: String) {
    let Some(p) = app.pve.borrow().clone() else { return };
    let bk = &app.pve_page.bk;
    bk.busy.set(true);
    let name = label(g);
    app.toast(&format!("{name}: {busy}"));
    let cur = bk.data.borrow().clone();
    bk.fill(app, g, cur);
    let g = g.clone();
    let job = app.job();
    run(app, p, move |p| p.run_task(&cmd), move |app, r| {
        drop(job);
        app.pve_page.bk.busy.set(false);
        match r {
            Ok(_) => app.toast(&format!("{name}: {done}")),
            Err(e) => app.error(&name, &e),
        }
        app.refresh();
        load(app, &g);
    });
}

const MODES: &[(&str, &str)] = &[("snapshot", "Snapshot: keeps running (needs the guest agent for a clean copy)"), ("suspend", "Suspend: pauses it while copying"), ("stop", "Stop: shuts it down briefly, safest copy")];
const COMPRESS: &[(&str, &str)] = &[("zstd", "ZSTD (fast and small)"), ("gzip", "GZIP"), ("lzo", "LZO"), ("0", "None")];

fn back_up(app: &Rc<App>) {
    let Some((g, _)) = current(app) else { return };
    let stores = app.pve_page.bk.data.borrow().stores.clone();
    if stores.is_empty() {
        return;
    }
    let combo = |title: &str, labels: Vec<String>| {
        let list = gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
        adw::ComboRow::builder().title(title).model(&list).build()
    };
    let store = combo("Storage", stores.clone());
    let mode = combo("Mode", MODES.iter().map(|m| m.1.to_string()).collect());
    let comp = combo("Compression", COMPRESS.iter().map(|m| m.1.to_string()).collect());
    let notes = adw::EntryRow::builder().title("Notes ({{guestname}} is the guest's name)").text("{{guestname}}").build();
    let prot = switch("Protect it", "Can't be deleted or pruned until unprotected", false);
    let rows: [&gtk::Widget; 5] = [store.upcast_ref(), mode.upcast_ref(), comp.upcast_ref(), notes.upcast_ref(), prot.upcast_ref()];
    let dl = dialog(
        &format!("Back up {}", label(&g)),
        "A full copy of its disks and settings, as one file on the storage. It can take a while; the guest keeps working unless you pick Stop.",
        &rows,
        &[R_CANCEL, ("save", "Back up", adw::ResponseAppearance::Suggested)],
    );
    let app2 = app.clone();
    dl.connect_response(None, move |_, r| {
        if r != "save" {
            return;
        }
        let st = &stores[(store.selected() as usize).min(stores.len() - 1)];
        let m = MODES[(mode.selected() as usize).min(MODES.len() - 1)].0;
        let c = COMPRESS[(comp.selected() as usize).min(COMPRESS.len() - 1)].0;
        match pve_guest::backup_command(&g.node, g.vmid, st, m, c, notes.text().trim(), prot.is_active()) {
            Ok(cmd) => task(&app2, &g, cmd, format!("backing up to {st}… (this can take a while)"), format!("backup on {st} done")),
            Err(e) => app2.error("Backup", &e),
        }
    });
    dl.present(Some(&app.window));
}

fn find(app: &Rc<App>, volid: &str) -> Option<Backup> {
    app.pve_page.bk.data.borrow().list.iter().find(|b| b.volid == volid).cloned()
}

fn restore(app: &Rc<App>, volid: &str) {
    let Some((g, _)) = current(app) else { return };
    let Some(b) = find(app, volid) else { return };
    let ct = g.kind == Kind::Ct;
    if (ct && volid.contains("-qemu-")) || (!ct && volid.contains("-lxc-")) {
        app.toast("That backup is of a different kind of guest");
        return;
    }
    let Some(p) = app.pve.borrow().clone() else { return };
    run(app, p, |p| p.next_id(), move |app, r| {
        let next = match r {
            Ok(n) => n,
            Err(e) => return app.error("Asking for a free ID", &e),
        };
        let stopped = g.state == VmState::Off;
        let what = if ct { "container" } else { "VM" };
        let body = format!(
            "Backup from {} ({}).\n\nAs new: a copy with ID {next} and new MAC addresses, left shut off; {} stays as it is.\n\nReplace: {} is overwritten with the backup — its disks now and its snapshots are lost.{}",
            when(b.ctime),
            crate::hostinfo::bytes(b.size),
            label(&g),
            label(&g),
            if stopped { String::new() } else { format!(" Shut the {what} down first to replace it.") }
        );
        let d = adw::AlertDialog::new(Some(&format!("Restore {}?", label(&g))), Some(&body));
        d.add_response("cancel", "Cancel");
        d.add_response("replace", "Replace it");
        d.set_response_appearance("replace", adw::ResponseAppearance::Destructive);
        d.set_response_enabled("replace", stopped);
        d.add_response("new", &format!("As new ({next})"));
        d.set_response_appearance("new", adw::ResponseAppearance::Suggested);
        d.set_close_response("cancel");
        let app2 = app.clone();
        let volid = b.volid.clone();
        d.connect_response(None, move |_, r| {
            let (target, force) = match r {
                "new" => (next, false),
                "replace" => (g.vmid, true),
                _ => return,
            };
            let cmd = match pve_guest::restore_command(&g.node, ct, target, &volid, force) {
                Ok(c) => c,
                Err(e) => return app2.error("Restore", &e),
            };
            let (g, name) = (g.clone(), label(&g));
            if force {
                let cmd = cmd.clone();
                confirm(&app2, &format!("Overwrite {name}?"), &format!("Everything on {name} now is replaced by the backup from {}. This can't be undone.", when(b.ctime)), "Overwrite", move |app| {
                    task(app, &g, cmd.clone(), "restoring… (this can take a while)".into(), "restored from the backup".into());
                });
            } else {
                task(&app2, &g, cmd, format!("restoring as {target}… (this can take a while)"), format!("restored as {what} {target}"));
            }
        });
        d.present(Some(&app.window));
    });
}

/// Protect, unprotect or delete a backup file.
fn volume(app: &Rc<App>, volid: &str, act: &str) {
    let Some((g, _)) = current(app) else { return };
    let Some(b) = find(app, volid) else { return };
    let cmd = match pve_guest::backup_volume_command(&g.node, volid, act) {
        Ok(c) => c,
        Err(e) => return app.error("Backup", &e),
    };
    let go = move |app: &Rc<App>| {
        let Some(p) = app.pve.borrow().clone() else { return };
        let (g, cmd) = (g.clone(), cmd.clone());
        let act = act_label(&cmd);
        run(app, p, move |p| p.run_task(&cmd), move |app, r| {
            match r {
                Ok(_) => app.toast(&format!("Backup {act}")),
                Err(e) => app.error("Backup", &e),
            }
            load(app, &g);
        });
    };
    if act == "delete" {
        confirm(
            app,
            "Delete this backup?",
            &format!("The backup from {} ({}) on {} is deleted for good. It can't be restored any more.", when(b.ctime), crate::hostinfo::bytes(b.size), b.storage),
            "Delete",
            go,
        );
    } else {
        go(app);
    }
}

fn act_label(cmd: &str) -> &'static str {
    if cmd.starts_with("pvesh delete") {
        "deleted"
    } else if cmd.ends_with("--protected 1") {
        "protected"
    } else {
        "unprotected"
    }
}
