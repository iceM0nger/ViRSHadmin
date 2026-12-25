//! Deleting a Proxmox VM or container from the list. There is no undo, so it
//! first reads the guest from the server, says exactly what goes and what
//! stays, and wants the guest's ID typed (like Proxmox's own web page).

use std::rc::Rc;

use adw::prelude::*;

use super::App;
use super::pve_devices::label;
use super::pve_page::run;
use crate::backend::VmState;
use crate::hostinfo::bytes;
use crate::pve::{Guest, Kind};
use crate::pve_guest::{GuestDetails, destroy_list};
use crate::pve_info::GuestDisk;

pub fn ask(app: &Rc<App>, id: &str) {
    let Some(g) = app.pve_guests.borrow().iter().find(|g| g.vmid.to_string() == id).cloned() else { return };
    let Some(p) = app.pve.borrow().clone() else { return };
    let what = format!("{} ({} {})", label(&g), g.kind.short(), g.vmid);
    if g.state != VmState::Off {
        return tell(app, &format!("{what} is still on"), "Shut it down first, then delete it.");
    }
    let g2 = g.clone();
    run(app, p, move |p| p.guest_details(&g2), move |app, r| match r {
        Ok(d) if d.conf.get("protection") == "1" => tell(
            app,
            &format!("{what} is protected"),
            "Its Protection option is on in Proxmox, so it can't be deleted. Turn that off in the web page first (Options → Protection).",
        ),
        Ok(d) => confirm(app, g, d, &what),
        Err(e) => app.error(&format!("Couldn't read {what}"), &e),
    });
}

fn tell(app: &Rc<App>, heading: &str, body: &str) {
    let d = adw::AlertDialog::new(Some(heading), Some(body));
    d.add_response("ok", "OK");
    d.set_default_response(Some("ok"));
    d.set_close_response("ok");
    d.present(Some(&app.window));
}

fn lines(v: &[GuestDisk]) -> String {
    v.iter()
        .map(|d| if d.size > 0 { format!("• {}: {} ({})", d.slot, d.volume, bytes(d.size)) } else { format!("• {}: {}", d.slot, d.volume) })
        .collect::<Vec<_>>()
        .join("\n")
}

fn confirm(app: &Rc<App>, g: Guest, det: GuestDetails, what: &str) {
    let (gone, kept) = destroy_list(&det.conf, g.vmid);
    let kind = if g.kind == Kind::Ct { "container" } else { "VM" };
    let mut body = format!("This can't be undone. The {kind} and its settings are deleted from {}", g.node);
    match det.conf.snaps.len() {
        0 => {}
        1 => body.push_str(", with its snapshot"),
        n => body.push_str(&format!(", with its {n} snapshots")),
    }
    body.push('.');
    if !gone.is_empty() {
        body.push_str(&format!("\n\nErased for good:\n{}", lines(&gone)));
    }
    if !kept.is_empty() {
        body.push_str(&format!("\n\nNot erased, only let go:\n{}", lines(&kept)));
    }
    body.push_str("\n\nIts backups stay.");
    let d = adw::AlertDialog::new(Some(&format!("Delete {what}?")), Some(&body));
    let typed = adw::EntryRow::builder().title(format!("Type {} to confirm", g.vmid)).build();
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    list.append(&typed);
    d.set_extra_child(Some(&list));
    d.add_response("cancel", "Cancel");
    d.add_response("delete", "Delete");
    d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    d.set_response_enabled("delete", false);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    {
        let (d, id) = (d.clone(), g.vmid.to_string());
        typed.connect_changed(move |t| d.set_response_enabled("delete", t.text().trim() == id));
    }
    let (app2, what) = (app.clone(), what.to_string());
    d.connect_response(Some("delete"), move |_, _| {
        let app = &app2;
        let Some(p) = app.pve.borrow().clone() else { return };
        let (g, digest, what) = (g.clone(), det.digest.clone(), what.clone());
        let id = g.vmid.to_string();
        app.toast(&format!("Deleting {what}…"));
        let job = app.job();
        run(app, p, move |p| p.destroy(&g, &digest), move |app, r| {
            drop(job);
            match r {
                Ok(()) => {
                    app.toast(&format!("{what} deleted"));
                    if app.selected.borrow().as_deref() == Some(id.as_str()) {
                        app.select(None);
                    }
                }
                Err(e) => app.error(&format!("Deleting {what} failed"), &e),
            }
            app.refresh();
        });
    });
    d.present(Some(&app.window));
    typed.grab_focus();
}
