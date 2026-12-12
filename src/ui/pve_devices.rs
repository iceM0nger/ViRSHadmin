//! Changing a Proxmox guest's devices: disks, CD/DVD, mount points and
//! network cards. Every change goes through `pvesh set` with the config's
//! digest (and `…/resize` to grow a disk).

use std::rc::Rc;

use adw::prelude::*;

use super::App;
use super::pve_page::run;
use crate::pve::{Guest, Kind};
use crate::pve_guest::{Choices, GuestDetails, free_slot, opt_of, set_first, set_opt};

/// The guest on show and its details.
pub(super) fn current(app: &Rc<App>) -> Option<(Guest, GuestDetails)> {
    let page = &app.pve_page;
    let id = (*page.current.borrow())?;
    let g = app.pve_guests.borrow().iter().find(|g| g.vmid == id).cloned()?;
    let d = page.details.borrow().clone()?;
    Some((g, d))
}

pub(super) fn label(g: &Guest) -> String {
    if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() }
}

/// Send a change, then read the guest again.
fn send(app: &Rc<App>, g: &Guest, d: &GuestDetails, set: Vec<(String, String)>, del: Vec<String>, grow: Option<(String, u32)>, done_msg: String) {
    let Some(p) = app.pve.borrow().clone() else { return };
    let (g, digest, name) = (g.clone(), d.digest.clone(), label(g));
    run(app, p, move |p| p.change_devices(&g, &set, &del, &digest, grow), move |app, r| {
        match r {
            Ok(_) => {
                app.toast(&format!("{name}: {done_msg}"));
                app.refresh();
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let hint = if msg.contains("digest") { "\n\nSomeone changed it meanwhile (web UI?). It was read again: check and try once more." } else { "" };
                app.error(&format!("Changing {name}"), &anyhow::anyhow!("{msg}{hint}"));
            }
        }
        app.pve_page.reload(app);
    });
}

/// Read the node's storages, ISOs and bridges, then go on.
fn with_choices(app: &Rc<App>, g: &Guest, then: impl FnOnce(&Rc<App>, Choices) + 'static) {
    let Some(p) = app.pve.borrow().clone() else { return };
    let node = g.node.clone();
    run(app, p, move |p| p.choices(&node), move |app, r| match r {
        Ok(ch) => then(app, ch),
        Err(e) => app.error("Reading the server's storages", &e),
    });
}

fn combo(title: &str, labels: &[String], sel: usize) -> adw::ComboRow {
    let list = gtk::StringList::new(&labels.iter().map(String::as_str).collect::<Vec<_>>());
    let row = adw::ComboRow::builder().title(title).model(&list).build();
    row.set_selected(sel.min(labels.len().saturating_sub(1)) as u32);
    row
}

pub(super) fn switch(title: &str, sub: &str, on: bool) -> adw::SwitchRow {
    let r = adw::SwitchRow::builder().title(title).active(on).build();
    if !sub.is_empty() {
        r.set_subtitle(sub);
    }
    r
}

/// A dialog with a list of rows and the given responses (id, label, look).
pub(super) fn dialog(heading: &str, body: &str, rows: &[&gtk::Widget], responses: &[(&str, &str, adw::ResponseAppearance)]) -> adw::AlertDialog {
    let d = adw::AlertDialog::new(Some(heading), (!body.is_empty()).then_some(body));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
    for r in rows {
        list.append(*r);
    }
    if !rows.is_empty() {
        d.set_extra_child(Some(&list));
    }
    for (id, l, look) in responses {
        d.add_response(id, l);
        d.set_response_appearance(id, *look);
    }
    d.set_close_response("cancel");
    d.set_default_response(Some("save"));
    d
}

/// Ask once more before something that takes a device away.
pub(super) fn confirm(app: &Rc<App>, heading: &str, body: &str, go: &str, f: impl Fn(&Rc<App>) + 'static) {
    let d = adw::AlertDialog::new(Some(heading), Some(body));
    d.add_response("cancel", "Cancel");
    d.add_response("go", go);
    d.set_response_appearance("go", adw::ResponseAppearance::Destructive);
    d.set_close_response("cancel");
    let app2 = app.clone();
    d.connect_response(None, move |_, r| {
        if r == "go" {
            f(&app2);
        }
    });
    d.present(Some(&app.window));
}

pub(super) const R_CANCEL: (&str, &str, adw::ResponseAppearance) = ("cancel", "Cancel", adw::ResponseAppearance::Default);
const R_SAVE: (&str, &str, adw::ResponseAppearance) = ("save", "Save", adw::ResponseAppearance::Suggested);

fn bus_of(slot: &str) -> &str {
    slot.trim_end_matches(|c: char| c.is_ascii_digit())
}

fn iso_label(v: &str) -> String {
    match v {
        "none" => "No disc".into(),
        "cdrom" => "The server's own drive".into(),
        _ => v.rsplit('/').next().unwrap_or(v).to_string(),
    }
}

/// Change the disc (Some(slot)) or add a CD/DVD drive (None).
pub fn edit_cd(app: &Rc<App>, slot: Option<String>) {
    let Some((g, _)) = current(app) else { return };
    with_choices(app, &g, move |app, ch| {
        let Some((g, d)) = current(app) else { return };
        let raw = slot.as_deref().map(|s| d.conf.get(s).to_string()).unwrap_or_default();
        let now = raw.split(',').next().unwrap_or("none").to_string();
        let mut vals = vec!["none".to_string()];
        if now == "cdrom" {
            vals.push("cdrom".into());
        }
        vals.extend(ch.isos.iter().cloned());
        if !vals.contains(&now) {
            vals.push(now.clone());
        }
        let labels: Vec<String> = vals.iter().map(|v| iso_label(v)).collect();
        let pick = combo("Disc", &labels, vals.iter().position(|v| *v == now).unwrap_or(0));
        pick.set_subtitle(if ch.isos.is_empty() { "No ISO images on the server's storages" } else { "ISO images on the server's storages" });
        let mut resp = vec![R_CANCEL];
        if slot.is_some() {
            resp.push(("remove", "Remove drive", adw::ResponseAppearance::Destructive));
        }
        resp.push(R_SAVE);
        let heading = match &slot {
            Some(s) => format!("CD/DVD {s} of {}", label(&g)),
            None => format!("Add a CD/DVD drive to {}", label(&g)),
        };
        let dl = dialog(&heading, "", &[pick.upcast_ref()], &resp);
        let app2 = app.clone();
        dl.connect_response(None, move |_, r| {
            let v = vals.get(pick.selected() as usize).cloned().unwrap_or_else(|| "none".into());
            match (r, &slot) {
                ("save", Some(s)) => {
                    if v == now {
                        return;
                    }
                    let value = set_opt(&set_opt(&set_first(&raw, &v), "size", None), "media", Some("cdrom"));
                    let msg = if v == "none" { format!("{s} ejected") } else { format!("{s} now has {}", iso_label(&v)) };
                    send(&app2, &g, &d, vec![(s.clone(), value)], vec![], None, msg);
                }
                ("save", None) => {
                    let Some(s) = free_slot(&d.conf, "ide", 4, &[2, 0, 1, 3]).or_else(|| free_slot(&d.conf, "sata", 6, &[])) else {
                        app2.toast("No free IDE or SATA slot");
                        return;
                    };
                    send(&app2, &g, &d, vec![(s.clone(), format!("{v},media=cdrom"))], vec![], None, format!("CD/DVD drive {s} added"));
                }
                ("remove", Some(s)) => {
                    let (g, d, s) = (g.clone(), d.clone(), s.clone());
                    confirm(&app2, &format!("Remove CD/DVD drive {s}?"), "The drive is taken out of the VM. ISO files stay on the server.", "Remove", move |app| {
                        send(app, &g, &d, vec![], vec![s.clone()], None, format!("CD/DVD drive {s} removed"));
                    });
                }
                _ => {}
            }
        });
        dl.present(Some(&app.window));
    });
}

const CACHES: &[(&str, &str)] = &[("", "Default (no cache)"), ("writeback", "Write back (fast, needs a UPS)"), ("writethrough", "Write through"), ("directsync", "Direct sync"), ("unsafe", "Unsafe (fastest, data can be lost)")];

/// Grow a disk / mount point, change its options, or detach it.
pub fn edit_disk(app: &Rc<App>, slot: &str) {
    let Some((g, d)) = current(app) else { return };
    let slot = slot.to_string();
    let ct = g.kind == Kind::Ct;
    let raw = d.conf.get(&slot).to_string();
    let vol = raw.split(',').next().unwrap_or("").to_string();
    let k = d.conf.disks.iter().find(|k| k.slot == slot).cloned().unwrap_or_default();
    let device = vol.starts_with('/');
    let bus = bus_of(&slot).to_string();

    let grow = adw::SpinRow::with_range(0.0, 65536.0, 1.0);
    grow.set_title("Grow by (GiB)");
    let now = if k.size > 0 { format!("Now {}. ", crate::hostinfo::bytes(k.size)) } else { String::new() };
    grow.set_subtitle(&if ct {
        format!("{now}Disks can only grow; Proxmox grows the filesystem too")
    } else {
        format!("{now}Disks can only grow; the partition inside the VM still has to be grown")
    });
    grow.set_visible(!device);
    let mut rows: Vec<gtk::Widget> = vec![grow.clone().upcast()];

    let cache_now = opt_of(&raw, "cache").to_string();
    let mut cache_vals: Vec<String> = CACHES.iter().map(|c| c.0.to_string()).collect();
    let mut cache_labels: Vec<String> = CACHES.iter().map(|c| c.1.to_string()).collect();
    if !cache_vals.contains(&cache_now) {
        cache_vals.push(cache_now.clone());
        cache_labels.push(cache_now.clone());
    }
    let cache = combo("Cache", &cache_labels, cache_vals.iter().position(|v| *v == cache_now).unwrap_or(0));
    let discard = switch("Discard", "Pass the guest's TRIM to the storage, so freed space is given back", opt_of(&raw, "discard") == "on");
    let ssd = switch("Show as an SSD", "", opt_of(&raw, "ssd") == "1");
    let iothread = switch("IO thread", "Its own thread for this disk's I/O", opt_of(&raw, "iothread") == "1");
    let backup = switch("Include in backups", "", opt_of(&raw, "backup") != "0");
    if !ct {
        rows.push(cache.clone().upcast());
        rows.push(discard.clone().upcast());
        if bus != "virtio" {
            rows.push(ssd.clone().upcast());
        }
        if bus == "scsi" || bus == "virtio" {
            rows.push(iothread.clone().upcast());
        }
        rows.push(backup.clone().upcast());
    } else if slot != "rootfs" {
        rows.push(backup.clone().upcast());
    }
    let what = if slot == "rootfs" { "Root disk".to_string() } else if ct { format!("Mount point {slot}") } else { format!("Disk {slot}") };
    let body = if ct && slot != "rootfs" { format!("{vol}\nInside the container: {}", opt_of(&raw, "mp")) } else { vol.clone() };
    let mut resp = vec![R_CANCEL];
    if slot != "rootfs" {
        resp.push(("detach", "Detach", adw::ResponseAppearance::Destructive));
    }
    resp.push(R_SAVE);
    let refs: Vec<&gtk::Widget> = rows.iter().collect();
    let dl = dialog(&format!("{what} of {}", label(&g)), &body, &refs, &resp);
    let app2 = app.clone();
    dl.connect_response(None, move |_, r| match r {
        "save" => {
            let mut v = raw.clone();
            if !ct {
                let c = cache_vals.get(cache.selected() as usize).cloned().unwrap_or_default();
                v = set_opt(&v, "cache", (!c.is_empty()).then_some(c.as_str()));
                v = set_opt(&v, "discard", discard.is_active().then_some("on"));
                if bus != "virtio" {
                    v = set_opt(&v, "ssd", ssd.is_active().then_some("1"));
                }
                if bus == "scsi" || bus == "virtio" {
                    v = set_opt(&v, "iothread", iothread.is_active().then_some("1"));
                }
            }
            if slot != "rootfs" {
                v = set_opt(&v, "backup", (!backup.is_active()).then_some("0"));
            }
            let n = grow.value() as u32;
            let set = if v != raw { vec![(slot.clone(), v)] } else { vec![] };
            if set.is_empty() && n == 0 {
                return;
            }
            let msg = if n > 0 { format!("{slot} grown by {n} GiB") } else { format!("{slot} changed") };
            send(&app2, &g, &d, set, vec![], (n > 0).then(|| (slot.clone(), n)), msg);
        }
        "detach" => {
            let body = if device {
                format!("{vol} is taken out of the {}. The disk itself isn't touched.", if ct { "container" } else { "VM" })
            } else {
                "It becomes an \"Unused disk\" in Proxmox: the data stays, and it can be attached again or deleted in the web UI.".to_string()
            };
            let (g, d, slot) = (g.clone(), d.clone(), slot.clone());
            confirm(&app2, &format!("Detach {slot}?"), &body, "Detach", move |app| {
                send(app, &g, &d, vec![], vec![slot.clone()], None, format!("{slot} detached"));
            });
        }
        _ => {}
    });
    dl.present(Some(&app.window));
}

/// A new disk (VMs) or mount point (containers) on one of the server's storages.
pub fn add_disk(app: &Rc<App>) {
    let Some((g, _)) = current(app) else { return };
    with_choices(app, &g, move |app, ch| {
        let Some((g, d)) = current(app) else { return };
        let ct = g.kind == Kind::Ct;
        let want = if ct { "rootdir" } else { "images" };
        let stores: Vec<_> = ch.stores.iter().filter(|s| s.content.split(',').any(|c| c == want)).cloned().collect();
        if stores.is_empty() {
            app.toast(&format!("No storage on the server holds {}", if ct { "container volumes" } else { "disk images" }));
            return;
        }
        let st_labels: Vec<String> = stores.iter().map(|s| format!("{} · {} free", s.name, crate::hostinfo::bytes(s.avail))).collect();
        let store = combo("Storage", &st_labels, 0);
        let size = adw::SpinRow::with_range(1.0, 65536.0, 1.0);
        size.set_title("Size (GiB)");
        size.set_value(if ct { 8.0 } else { 32.0 });
        let buses = ["scsi", "virtio", "sata", "ide"];
        let first_bus = d.conf.disks.iter().filter(|k| !k.cdrom).map(|k| bus_of(&k.slot)).find(|b| buses.contains(b)).unwrap_or("scsi");
        let bus_labels: Vec<String> = ["SCSI (VirtIO SCSI, recommended)", "VirtIO block", "SATA", "IDE"].iter().map(|s| s.to_string()).collect();
        let bus = combo("Bus", &bus_labels, buses.iter().position(|b| *b == first_bus).unwrap_or(0));
        let discard = switch("Discard", "Give freed space back to the storage", true);
        let ssd = switch("Show as an SSD", "", true);
        let path = adw::EntryRow::builder().title("Path inside the container").text("/mnt/data").build();
        let rows: Vec<gtk::Widget> = if ct {
            vec![store.clone().upcast(), size.clone().upcast(), path.clone().upcast()]
        } else {
            vec![bus.clone().upcast(), store.clone().upcast(), size.clone().upcast(), discard.clone().upcast(), ssd.clone().upcast()]
        };
        let refs: Vec<&gtk::Widget> = rows.iter().collect();
        let heading = format!("Add a {} to {}", if ct { "mount point" } else { "disk" }, label(&g));
        let dl = dialog(&heading, "A new, empty volume is created on the storage.", &refs, &[R_CANCEL, ("save", "Add", adw::ResponseAppearance::Suggested)]);
        let app2 = app.clone();
        dl.connect_response(None, move |_, r| {
            if r != "save" {
                return;
            }
            let st = &stores[(store.selected() as usize).min(stores.len() - 1)];
            let gib = size.value() as u32;
            let (slot, value) = if ct {
                let p = path.text().trim().to_string();
                if !p.starts_with('/') || p.len() < 2 || p.contains([',', '=', '\'', '"', ' ', '\n']) {
                    app2.toast("The path must start with / and have no spaces, commas or quotes");
                    return;
                }
                let Some(s) = free_slot(&d.conf, "mp", 100, &[]) else { return };
                (s, format!("{}:{gib},mp={p}", st.name))
            } else {
                let b = buses[(bus.selected() as usize).min(3)];
                let max = match b { "scsi" => 31, "virtio" => 16, "sata" => 6, _ => 4 };
                let Some(s) = free_slot(&d.conf, b, max, &[]) else {
                    app2.toast(&format!("No free {b} slot"));
                    return;
                };
                let mut v = format!("{}:{gib}", st.name);
                if discard.is_active() {
                    v.push_str(",discard=on");
                }
                if ssd.is_active() && b != "virtio" {
                    v.push_str(",ssd=1");
                }
                (s, v)
            };
            send(&app2, &g, &d, vec![(slot.clone(), value)], vec![], None, format!("{slot} added ({gib} GiB on {})", st.name));
        });
        dl.present(Some(&app.window));
    });
}

const MODELS: &[(&str, &str)] = &[("virtio", "VirtIO (fastest)"), ("e1000", "Intel E1000"), ("e1000e", "Intel E1000E"), ("rtl8139", "Realtek RTL8139"), ("vmxnet3", "VMware vmxnet3")];

/// Change a network card (Some(slot)) or add one (None).
pub fn edit_nic(app: &Rc<App>, slot: Option<String>) {
    let Some((g, _)) = current(app) else { return };
    with_choices(app, &g, move |app, ch| {
        let Some((g, d)) = current(app) else { return };
        let ct = g.kind == Kind::Ct;
        let raw = slot.as_deref().map(|s| d.conf.get(s).to_string()).unwrap_or_default();
        let nic = slot.as_deref().and_then(|s| d.conf.nics.iter().find(|n| n.slot == s)).cloned().unwrap_or_default();

        let mut bridges = ch.bridges.clone();
        if !nic.bridge.is_empty() && !bridges.contains(&nic.bridge) {
            bridges.insert(0, nic.bridge.clone());
        }
        if bridges.is_empty() {
            bridges.push("vmbr0".into());
        }
        let bridge = combo("Bridge", &bridges, bridges.iter().position(|b| *b == nic.bridge).unwrap_or(0));
        let mut model_vals: Vec<String> = MODELS.iter().map(|m| m.0.to_string()).collect();
        let mut model_labels: Vec<String> = MODELS.iter().map(|m| m.1.to_string()).collect();
        if !ct && !nic.model.is_empty() && !model_vals.contains(&nic.model) {
            model_vals.push(nic.model.clone());
            model_labels.push(nic.model.clone());
        }
        let model = combo("Model", &model_labels, model_vals.iter().position(|m| *m == nic.model).unwrap_or(0));
        let vlan = adw::EntryRow::builder().title("VLAN tag (empty for none)").text(&nic.vlan).build();
        let firewall = switch("Proxmox firewall", "", if slot.is_some() { nic.firewall } else { true });
        let connected = switch("Connected", "Off unplugs the cable", !nic.disconnected);
        let ip = adw::EntryRow::builder().title("IPv4: dhcp, or an address like 10.0.0.5/24").text(if slot.is_some() { opt_of(&raw, "ip") } else { "dhcp" }).build();
        let gw = adw::EntryRow::builder().title("Gateway (static only)").text(&nic.gw).build();
        let mut rows: Vec<gtk::Widget> = Vec::new();
        if !ct {
            rows.push(model.clone().upcast());
        }
        rows.push(bridge.clone().upcast());
        rows.push(vlan.clone().upcast());
        if ct {
            rows.push(ip.clone().upcast());
            rows.push(gw.clone().upcast());
        }
        rows.push(firewall.clone().upcast());
        rows.push(connected.clone().upcast());
        let refs: Vec<&gtk::Widget> = rows.iter().collect();
        let mut resp = vec![R_CANCEL];
        if slot.is_some() {
            resp.push(("remove", "Remove", adw::ResponseAppearance::Destructive));
        }
        resp.push(R_SAVE);
        let (heading, body) = match &slot {
            Some(s) => (format!("Network card {s} of {}", label(&g)), format!("MAC {}", nic.mac)),
            None => (format!("Add a network card to {}", label(&g)), "Proxmox picks a new MAC address.".to_string()),
        };
        let dl = dialog(&heading, &body, &refs, &resp);
        let app2 = app.clone();
        dl.connect_response(None, move |_, r| match r {
            "save" => {
                let tag = vlan.text().trim().to_string();
                if !tag.is_empty() && !tag.parse::<u16>().is_ok_and(|t| (1..=4094).contains(&t)) {
                    app2.toast("The VLAN tag is a number from 1 to 4094");
                    return;
                }
                let ip_s = ip.text().trim().to_string();
                let gw_s = gw.text().trim().to_string();
                if ct {
                    let ok_ip = ip_s.is_empty() || ip_s == "dhcp" || ip_s == "manual" || (ip_s.contains('/') && ip_s.chars().all(|c| c.is_ascii_hexdigit() || ".:/".contains(c)));
                    if !ok_ip {
                        app2.toast("IPv4: dhcp, manual, or an address with its prefix like 10.0.0.5/24");
                        return;
                    }
                    if !gw_s.chars().all(|c| c.is_ascii_hexdigit() || ".:".contains(c)) {
                        app2.toast("The gateway is an address like 10.0.0.1");
                        return;
                    }
                }
                let br = bridges.get(bridge.selected() as usize).cloned().unwrap_or_default();
                let mut v = match (&slot, ct) {
                    (Some(_), false) => {
                        let m = model_vals.get(model.selected() as usize).cloned().unwrap_or_default();
                        if m != nic.model { set_first(&raw, &format!("{m}={}", nic.mac)) } else { raw.clone() }
                    }
                    (Some(_), true) => raw.clone(),
                    (None, false) => model_vals.get(model.selected() as usize).cloned().unwrap_or_else(|| "virtio".into()),
                    (None, true) => {
                        let names: Vec<&str> = d.conf.nics.iter().map(|n| n.name.as_str()).collect();
                        let name = (0..32).map(|i| format!("eth{i}")).find(|n| !names.contains(&n.as_str())).unwrap_or_else(|| "eth9".into());
                        format!("name={name},type=veth")
                    }
                };
                v = set_opt(&v, "bridge", Some(&br));
                v = set_opt(&v, "tag", (!tag.is_empty()).then_some(tag.as_str()));
                v = set_opt(&v, "firewall", firewall.is_active().then_some("1"));
                v = set_opt(&v, "link_down", (!connected.is_active()).then_some("1"));
                if ct {
                    v = set_opt(&v, "ip", (!ip_s.is_empty()).then_some(ip_s.as_str()));
                    let static_ip = ip_s.contains('/');
                    v = set_opt(&v, "gw", (static_ip && !gw_s.is_empty()).then_some(gw_s.as_str()));
                }
                let s = match &slot {
                    Some(s) => s.clone(),
                    None => match free_slot(&d.conf, "net", 32, &[]) {
                        Some(s) => s,
                        None => {
                            app2.toast("No free network slot");
                            return;
                        }
                    },
                };
                if slot.is_some() && v == raw {
                    return;
                }
                let msg = if slot.is_some() { format!("{s} changed") } else { format!("{s} added on {br}") };
                send(&app2, &g, &d, vec![(s, v)], vec![], None, msg);
            }
            "remove" => {
                let Some(s) = slot.clone() else { return };
                let (g, d) = (g.clone(), d.clone());
                confirm(&app2, &format!("Remove network card {s}?"), &format!("MAC {} goes away with it; the guest loses this connection.", nic.mac), "Remove", move |app| {
                    send(app, &g, &d, vec![], vec![s.clone()], None, format!("{s} removed"));
                });
            }
            _ => {}
        });
        dl.present(Some(&app.window));
    });
}

