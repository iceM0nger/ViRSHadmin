//! Dialogs: new VM, connections, devices, snapshots, delete.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::{App, fmt_bytes};
use crate::backend::{Action, NetInfo, Place, PoolInfo};
use crate::config::{Conn, ssh_uri};
use crate::domxml::{self, Disk, NewVm, Nic, OsKind};

/// A dialog with Cancel / <ok> in the header and a preferences page as body.
fn form(app: &Rc<App>, title: &str, ok: &str, page: &adw::PreferencesPage) -> (adw::Dialog, gtk::Button) {
    let dialog = adw::Dialog::builder().title(title).content_width(680).build();
    let header = adw::HeaderBar::builder().show_end_title_buttons(false).show_start_title_buttons(false).build();
    let cancel = gtk::Button::with_label("Cancel");
    let ok_btn = gtk::Button::builder().label(ok).css_classes(["suggested-action"]).build();
    header.pack_start(&cancel);
    header.pack_end(&ok_btn);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(page));
    dialog.set_child(Some(&tv));
    {
        let d = dialog.clone();
        cancel.connect_clicked(move |_| {
            d.close();
        });
    }
    dialog.present(Some(&app.window));
    {
        let d = dialog.clone();
        gtk::glib::idle_add_local_once(move || super::icons::decorate(d.upcast_ref()));
    }
    (dialog, ok_btn)
}

fn string_combo(title: &str, items: &[String]) -> adw::ComboRow {
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    let combo = adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&refs)).build();
    full_text(&combo);
    combo
}

/// The stock row and popup cut items at about 20 letters: show them whole.
fn full_text(combo: &adw::ComboRow) {
    // the chosen item in the row: cut only when the row itself is too narrow
    let chosen = gtk::SignalListItemFactory::new();
    chosen.connect_setup(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        item.set_child(Some(&gtk::Label::builder().xalign(1.0).ellipsize(gtk::pango::EllipsizeMode::End).max_width_chars(48).build()));
    });
    chosen.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        if let (Some(l), Some(s)) = (item.child().and_downcast::<gtk::Label>(), item.item().and_downcast::<gtk::StringObject>()) {
            l.set_label(&s.string());
        }
    });
    combo.set_factory(Some(&chosen));

    let factory = gtk::SignalListItemFactory::new();
    let weak = combo.downgrade();
    factory.connect_setup(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        b.append(&gtk::Label::builder().xalign(0.0).hexpand(true).build());
        b.append(&gtk::Image::from_icon_name("object-select-symbolic"));
        item.set_child(Some(&b));
        if let Some(c) = weak.upgrade() {
            let item = item.downgrade();
            c.connect_selected_notify(move |c| {
                if let Some(item) = item.upgrade() {
                    mark_selected(c, &item);
                }
            });
        }
    });
    let weak = combo.downgrade();
    factory.connect_bind(move |_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let text = item.item().and_downcast::<gtk::StringObject>().map(|s| s.string()).unwrap_or_default();
        if let Some(l) = item.child().and_then(|b| b.first_child()).and_downcast::<gtk::Label>() {
            l.set_label(&text);
        }
        if let Some(c) = weak.upgrade() {
            mark_selected(&c, item);
        }
    });
    combo.set_list_factory(Some(&factory));
}

/// The check mark sits on the chosen item only.
fn mark_selected(combo: &adw::ComboRow, item: &gtk::ListItem) {
    if let Some(check) = item.child().and_then(|b| b.last_child()) {
        check.set_opacity(if combo.selected() == item.position() { 1.0 } else { 0.0 });
    }
}

fn spin(title: &str, min: f64, max: f64, step: f64, value: f64) -> adw::SpinRow {
    let s = adw::SpinRow::with_range(min, max, step);
    s.set_title(title);
    s.set_value(value);
    s
}

fn pool_label(p: &PoolInfo) -> String {
    if p.active { format!("{} — {} free", p.name, fmt_bytes(p.available)) } else { format!("{} — not started", p.name) }
}

/// "Save to": a storage pool or any other folder.
#[derive(Clone)]
struct PlaceRows {
    combo: adw::ComboRow,
    folder: adw::EntryRow,
    pools: Rc<Vec<PoolInfo>>,
}

impl PlaceRows {
    /// `suggest` is the file name the "save as" window starts with.
    fn new(app: &Rc<App>, pools: &[PoolInfo], suggest: impl Fn() -> String + 'static) -> Self {
        let mut items: Vec<String> = pools.iter().map(pool_label).collect();
        items.push("Other folder…".into());
        let combo = string_combo("Save to", &items);
        let local = is_local(app);
        let folder = adw::EntryRow::builder().title(if local { "Folder, or folder and file name" } else { "Folder on the remote host" }).build();
        if local {
            let browse = gtk::Button::builder().icon_name("folder-open-symbolic").valign(gtk::Align::Center).css_classes(["flat"]).tooltip_text("Choose where to save it…").build();
            folder.add_suffix(&browse);
            let (app, folder) = (app.clone(), folder.clone());
            browse.connect_clicked(move |_| {
                let folder = folder.clone();
                // "save as", so a new name can be typed (a folder chooser
                // refuses anything that isn't there yet)
                let fd = gtk::FileDialog::builder().title("Save the new disk as").initial_name(suggest()).modal(true).build();
                let now = split_place(&folder.text()).0;
                if now.starts_with('/') {
                    fd.set_initial_folder(Some(&gio::File::for_path(now)));
                }
                fd.save(Some(&app.window), gio::Cancellable::NONE, move |res| {
                    if let Ok(Some(p)) = res.map(|f| f.path()) {
                        folder.set_text(&with_qcow2(&p.to_string_lossy()));
                    }
                });
            });
        }
        let rows = PlaceRows { combo, folder, pools: Rc::new(pools.to_vec()) };
        let r = rows.clone();
        rows.combo.connect_selected_notify(move |_| r.sync());
        rows.combo.set_selected(pools.iter().position(|p| p.name == "default").unwrap_or(0) as u32);
        rows.sync();
        rows
    }

    /// Show the pool's folder under the choice, or the folder field.
    fn sync(&self) {
        let pool = self.pools.get(self.combo.selected() as usize);
        self.folder.set_visible(pool.is_none() && self.combo.is_visible());
        self.combo.set_subtitle(&match pool {
            Some(p) if p.active => glib::markup_escape_text(&p.path).to_string(),
            Some(p) => format!("{} · will be started", glib::markup_escape_text(&p.path)),
            None => String::new(),
        });
    }

    fn set_visible(&self, on: bool) {
        self.combo.set_visible(on);
        self.sync();
    }

    /// Where to save, and the file name if one was given.
    fn get(&self) -> Result<(Place, Option<String>), &'static str> {
        if let Some(p) = self.pools.get(self.combo.selected() as usize) {
            return Ok((Place::Pool(p.name.clone()), None));
        }
        let (dir, file) = split_place(&self.folder.text());
        if dir.starts_with('/') { Ok((Place::Folder(dir), file)) } else { Err("Choose where to save the new disk") }
    }
}

/// "/vms/a.qcow2" is a folder and a file; anything else is a folder.
fn split_place(text: &str) -> (String, Option<String>) {
    let t = text.trim();
    match t.rsplit_once('/') {
        Some((dir, file)) if file.len() > 6 && file.to_lowercase().ends_with(".qcow2") => {
            (if dir.is_empty() { "/" } else { dir }.to_string(), Some(file.to_string()))
        }
        _ => (t.to_string(), None),
    }
}

fn with_qcow2(name: &str) -> String {
    if name.to_lowercase().ends_with(".qcow2") { name.to_string() } else { format!("{name}.qcow2") }
}

fn image_format(path: &str) -> &'static str {
    if !path.starts_with("/dev/") && path.to_lowercase().ends_with(".qcow2") { "qcow2" } else { "raw" }
}

/// Make an empty qcow2 file right away, starting from the place chosen in the
/// form; `done` gets its path.
fn create_disk(app: &Rc<App>, from: &PlaceRows, vm: &str, gib: f64, done: impl Fn(&Rc<App>, String) + 'static) {
    let page = adw::PreferencesPage::new();
    let g = adw::PreferencesGroup::builder().description("An empty qcow2 file. It starts small and grows as the VM fills it.").build();
    let name = adw::EntryRow::builder().title("File name").text(format!("{}.qcow2", if vm.is_empty() { "disk" } else { vm })).build();
    let size = spin("Disk size (GiB)", 1.0, 65536.0, 1.0, gib.max(1.0));
    let place = {
        let name = name.clone();
        PlaceRows::new(app, &from.pools, move || with_qcow2(name.text().trim()))
    };
    {
        // a file chosen there belongs in "File name"
        let name = name.clone();
        place.folder.connect_changed(move |f| {
            if let (dir, Some(file)) = split_place(&f.text()) {
                name.set_text(&file);
                let f = f.clone();
                glib::idle_add_local_once(move || f.set_text(&dir));
            }
        });
    }
    place.combo.set_selected(from.combo.selected());
    place.folder.set_text(&from.folder.text());
    g.add(&name);
    g.add(&size);
    g.add(&place.combo);
    g.add(&place.folder);
    page.add(&g);
    let (d, ok) = form(app, "Create empty disk", "Create", &page);
    let app = app.clone();
    let done = Rc::new(done);
    ok.connect_clicked(move |ok| {
        let mut file = name.text().trim().to_string();
        if file.is_empty() || file.contains('/') || file.starts_with('.') {
            app.toast("Give the disk a file name without slashes");
            return;
        }
        file = with_qcow2(&file);
        let at = match place.get() {
            Ok((p, _)) => p,
            Err(why) => return app.toast(why),
        };
        let gib = size.value() as u64;
        ok.set_sensitive(false);
        let (d, ok, done) = (d.clone(), ok.clone(), done.clone());
        app.run(
            move |b| b.create_volume(&at, &file, gib, "qcow2"),
            move |app, r| {
                ok.set_sensitive(true);
                match r {
                    Ok(path) => {
                        d.close();
                        app.toast(&format!("Created {path}"));
                        done(app, path);
                    }
                    Err(e) => app.error("Creating the disk failed", &e),
                }
            },
        );
    });
}

fn is_local(app: &App) -> bool {
    let u = app.uri();
    u.contains(":///") || u.starts_with("test:")
}

/// Pick an ISO: a file chooser for local hosts, a path entry for remote ones.
pub fn choose_iso(app: &Rc<App>, local: bool, done: impl Fn(&Rc<App>, String) + 'static) {
    if local {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Disc images"));
        for p in ["*.iso", "*.ISO", "*.img"] {
            filter.add_pattern(p);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        let fd = gtk::FileDialog::builder().title("Choose an ISO").filters(&filters).modal(true).build();
        let app = app.clone();
        fd.open(Some(&app.window.clone()), gio::Cancellable::NONE, move |res| {
            if let Ok(f) = res {
                if let Some(p) = f.path() {
                    done(&app, p.to_string_lossy().into_owned());
                }
            }
        });
    } else {
        let page = adw::PreferencesPage::new();
        let g = adw::PreferencesGroup::builder().description("Path on the remote host").build();
        let e = adw::EntryRow::builder().title("ISO path").build();
        g.add(&e);
        page.add(&g);
        let (d, ok) = form(app, "Insert ISO", "Insert", &page);
        let app = app.clone();
        ok.connect_clicked(move |_| {
            let p = e.text().trim().to_string();
            if !p.is_empty() {
                d.close();
                done(&app, p);
            }
        });
    }
}

// ------------------------------------------------------------------ new VM

pub fn new_vm(app: &Rc<App>) {
    app.run(
        |b| Ok((b.pools()?, b.networks()?, b.domain_type())),
        |app, r| match r {
            Ok((pools, nets, dt)) => new_vm_dialog(app, pools, nets, dt),
            Err(e) => app.error("Couldn't read storage/networks", &e),
        },
    );
}

fn new_vm_dialog(app: &Rc<App>, pools: Vec<PoolInfo>, nets: Vec<NetInfo>, domain_type: String) {
    let host_cpus = app.host.borrow().as_ref().map(|h| h.cpus).unwrap_or(64) as f64;
    let host_gib = app.host.borrow().as_ref().map(|h| h.mem_kib as f64 / 1048576.0).unwrap_or(256.0).floor();

    let page = adw::PreferencesPage::new();

    let g_os = adw::PreferencesGroup::new();
    let name = adw::EntryRow::builder().title("Name").build();
    let os = string_combo("Operating system", &["Linux".into(), "Windows".into(), "Other".into()]);
    let iso = adw::EntryRow::builder().title("Install ISO (optional)").build();
    let browse = gtk::Button::builder().icon_name("document-open-symbolic").valign(gtk::Align::Center).css_classes(["flat"]).tooltip_text("Browse…").build();
    iso.add_suffix(&browse);
    g_os.add(&name);
    g_os.add(&os);
    g_os.add(&iso);

    let g_res = adw::PreferencesGroup::builder().title("Resources").build();
    let vcpus = spin("vCPUs", 1.0, host_cpus.max(1.0), 1.0, 4.0_f64.min(host_cpus));
    let mem = spin("Memory (GiB)", 0.5, host_gib.max(1.0), 0.5, 4.0_f64.min(host_gib));
    mem.set_digits(1);
    g_res.add(&vcpus);
    g_res.add(&mem);

    let g_disk = adw::PreferencesGroup::builder().title("Storage").build();
    let disk = spin("Disk size (GiB, 0 = none)", 0.0, 65536.0, 1.0, 40.0);
    let place = {
        let name = name.clone();
        PlaceRows::new(app, &pools, move || match name.text().trim() {
            "" => "disk.qcow2".into(),
            n => with_qcow2(n),
        })
    };
    let have = adw::EntryRow::builder().title("Use an existing disk instead (optional)").build();
    if is_local(app) {
        let pick = gtk::Button::builder().icon_name("document-open-symbolic").valign(gtk::Align::Center).css_classes(["flat"]).tooltip_text("Browse…").build();
        have.add_suffix(&pick);
        let (app, have) = (app.clone(), have.clone());
        pick.connect_clicked(move |_| {
            let have = have.clone();
            let fd = gtk::FileDialog::builder().title("Choose a disk image").modal(true).build();
            fd.open(Some(&app.window), gio::Cancellable::NONE, move |res| {
                if let Ok(Some(p)) = res.map(|f| f.path()) {
                    have.set_text(&p.to_string_lossy());
                }
            });
        });
    }
    let create = gtk::Button::builder().label("Create empty disk…").valign(gtk::Align::Center).tooltip_text("Make an empty qcow2 file now and use it for this VM").build();
    g_disk.set_header_suffix(Some(&create));
    g_disk.add(&disk);
    g_disk.add(&place.combo);
    g_disk.add(&place.folder);
    g_disk.add(&have);
    {
        // an existing disk needs no size or place
        let (disk, place) = (disk.clone(), place.clone());
        have.connect_changed(move |h| {
            let new = h.text().trim().is_empty();
            disk.set_visible(new);
            place.set_visible(new);
        });
    }
    {
        let (app, name, disk, place, have) = (app.clone(), name.clone(), disk.clone(), place.clone(), have.clone());
        create.connect_clicked(move |_| {
            let have = have.clone();
            create_disk(&app, &place, name.text().trim(), disk.value(), move |_, path| have.set_text(&path));
        });
    }

    let g_net = adw::PreferencesGroup::builder().title("Network").build();
    let mut net_items: Vec<String> = nets.iter().map(|n| format!("Virtual network “{}”{}", n.name, if n.active { "" } else { " (inactive)" })).collect();
    net_items.push("Host bridge…".into());
    net_items.push("No network".into());
    let net = string_combo("Connect to", &net_items);
    if let Some(i) = nets.iter().position(|n| n.name == "default") {
        net.set_selected(i as u32);
    }
    let bridge = adw::EntryRow::builder().title("Bridge name (e.g. br0)").visible(false).build();
    g_net.add(&net);
    g_net.add(&bridge);
    {
        let bridge = bridge.clone();
        let n = nets.len() as u32;
        net.connect_selected_notify(move |c| bridge.set_visible(c.selected() == n));
    }

    let g_fw = adw::PreferencesGroup::builder().title("Firmware").build();
    let uefi = adw::SwitchRow::builder().title("UEFI").subtitle("Needed for Windows 11 and Secure Boot").active(true).build();
    let tpm = adw::SwitchRow::builder().title("TPM 2.0").subtitle("Emulated with swtpm").build();
    let start = adw::SwitchRow::builder().title("Start after creating").active(true).build();
    g_fw.add(&uefi);
    g_fw.add(&tpm);
    g_fw.add(&start);

    for g in [&g_os, &g_res, &g_disk, &g_net, &g_fw] {
        page.add(g);
    }

    {
        let (mem, disk, tpm) = (mem.clone(), disk.clone(), tpm.clone());
        os.connect_selected_notify(move |c| {
            let win = c.selected() == 1;
            tpm.set_active(win);
            if win {
                mem.set_value(mem.value().max(8.0_f64.min(host_gib)));
                if disk.value() > 0.0 {
                    disk.set_value(disk.value().max(80.0));
                }
            }
        });
    }
    {
        let app2 = app.clone();
        let iso = iso.clone();
        let local = is_local(app);
        browse.connect_clicked(move |_| {
            let iso = iso.clone();
            choose_iso(&app2, local, move |_, p| iso.set_text(&p));
        });
    }

    let (dialog, ok) = form(app, "New virtual machine", "Create", &page);
    let app = app.clone();
    ok.connect_clicked(move |ok| {
        let n = name.text().trim().to_string();
        if n.is_empty() || n.contains('/') || n.contains(char::is_whitespace) {
            name.add_css_class("error");
            app.toast("Give the VM a name without spaces or slashes");
            return;
        }
        let os_kind = match os.selected() {
            0 => OsKind::Linux,
            1 => OsKind::Windows,
            _ => OsKind::Other,
        };
        let sel = net.selected() as usize;
        let nic = if sel < nets.len() {
            Some(Nic { kind: "network".into(), source: nets[sel].name.clone(), ..Default::default() })
        } else if sel == nets.len() {
            let br = bridge.text().trim().to_string();
            if br.is_empty() {
                app.toast("Enter the bridge name");
                return;
            }
            Some(Nic { kind: "bridge".into(), source: br, ..Default::default() })
        } else {
            None
        };
        let existing = have.text().trim().to_string();
        if !existing.is_empty() && !existing.starts_with('/') {
            app.toast("Give the disk's full path, starting with /");
            return;
        }
        // (where, file name, GiB) of a disk to make
        let new_disk = match disk.value() as u64 {
            gib if gib > 0 && existing.is_empty() => match place.get() {
                Ok((p, file)) => Some((p, file.unwrap_or_else(|| format!("{n}.qcow2")), gib)),
                Err(why) => return app.toast(why),
            },
            _ => None,
        };
        let iso_path = iso.text().trim().to_string();
        let spec = NewVm {
            name: n.clone(),
            os: os_kind,
            memory_mib: (mem.value() * 1024.0) as u64,
            vcpus: vcpus.value() as u32,
            uefi: uefi.is_active(),
            tpm: tpm.is_active(),
            disk_format: if existing.is_empty() { "qcow2" } else { image_format(&existing) }.into(),
            disk_path: Some(existing).filter(|p| !p.is_empty()),
            iso: if iso_path.is_empty() { None } else { Some(iso_path) },
            nic,
            domain_type: domain_type.clone(),
        };
        let start_now = start.is_active();
        ok.set_sensitive(false);
        let dialog = dialog.clone();
        let ok = ok.clone();
        app.run(
            move |b| {
                let mut spec = spec;
                if let Some((at, file, gib)) = &new_disk {
                    spec.disk_path = Some(b.create_volume(at, file, *gib, "qcow2")?);
                }
                let xml = domxml::new_vm_xml(&spec);
                if let Err(e) = b.define("", &xml) {
                    if let Some((at, file, _)) = &new_disk {
                        let _ = b.delete_volume(at, file);
                    }
                    return Err(e);
                }
                if start_now {
                    b.action(&spec.name, Action::Start)?;
                }
                Ok(spec.name)
            },
            move |app, r| {
                ok.set_sensitive(true);
                match r {
                    Ok(name) => {
                        dialog.close();
                        app.toast(&format!("Created {name}"));
                        app.select_after_refresh(name);
                    }
                    Err(e) => app.error("Creating VM failed", &e),
                }
            },
        );
    });
}

// ------------------------------------------------------------------ connections

pub fn add_connection(app: &Rc<App>) {
    let page = adw::PreferencesPage::new();
    let g = adw::PreferencesGroup::new();
    let kind = string_combo(
        "Type",
        &["Remote host over SSH".into(), "Proxmox VE server (SSH)".into(), "This computer (system)".into(), "This computer (user session)".into(), "Custom URI".into()],
    );
    let label = adw::EntryRow::builder().title("Display name").build();
    let host = adw::EntryRow::builder().title("Host (name or IP)").build();
    let user = adw::EntryRow::builder().title("SSH user (empty = current)").build();
    let uri = adw::EntryRow::builder().title("URI, e.g. qemu+tcp://host/system").visible(false).build();
    for r in [kind.upcast_ref::<gtk::Widget>(), label.upcast_ref(), host.upcast_ref(), user.upcast_ref(), uri.upcast_ref()] {
        g.add(r);
    }
    g.set_description(Some("SSH connections use your SSH keys (ssh-agent); password prompts aren't supported. For Proxmox, an alias from ~/.ssh/config works as the host."));
    page.add(&g);
    {
        let (host, user, uri) = (host.clone(), user.clone(), uri.clone());
        kind.connect_selected_notify(move |k| {
            let s = k.selected();
            host.set_visible(s <= 1);
            user.set_visible(s <= 1);
            uri.set_visible(s == 4);
        });
    }
    let (d, ok) = form(app, "Add connection", "Add", &page);
    let app = app.clone();
    ok.connect_clicked(move |_| {
        let u = match kind.selected() {
            0 => {
                if host.text().trim().is_empty() {
                    app.toast("Enter a host");
                    return;
                }
                ssh_uri(&user.text(), &host.text(), false)
            }
            1 => {
                let (h, us) = (host.text().trim().to_string(), user.text().trim().to_string());
                if h.is_empty() {
                    app.toast("Enter the Proxmox host (name, IP or SSH alias)");
                    return;
                }
                let u = format!("{}{}{h}", crate::pve::SCHEME, if us.is_empty() { String::new() } else { format!("{us}@") });
                if let Err(e) = crate::pve::target(&u) {
                    app.toast(&format!("{e:#}"));
                    return;
                }
                u
            }
            2 => "qemu:///system".into(),
            3 => "qemu:///session".into(),
            _ => uri.text().trim().to_string(),
        };
        if u.is_empty() {
            return;
        }
        let name = if label.text().trim().is_empty() {
            if kind.selected() <= 1 { host.text().trim().to_string() } else { u.clone() }
        } else {
            label.text().trim().to_string()
        };
        let idx = {
            let mut cfg = app.config.borrow_mut();
            cfg.connections.push(Conn { name, uri: u });
            cfg.save();
            cfg.connections.len() - 1
        };
        app.reload_conn_model();
        app.conn_drop.set_selected(idx as u32);
        d.close();
    });
}

// ------------------------------------------------------------------ delete / snapshots

pub fn delete_vm(app: &Rc<App>, name: &str) {
    // the list shows titles, cut short when long: name the VM in full here
    let title = app.summary(name).map(|v| v.title).filter(|t| !t.is_empty() && t != name);
    let shown = title.map(|t| format!("{t} ({name})")).unwrap_or_else(|| name.to_string());
    let d = adw::AlertDialog::new(
        Some(&format!("Delete {shown}?")),
        Some("The VM definition, its snapshots and UEFI variables are removed. A running VM is forced off first."),
    );
    let storage = gtk::CheckButton::with_label("Also delete its disk images (only images inside storage pools)");
    d.set_extra_child(Some(&storage));
    d.add_response("cancel", "Cancel");
    d.add_response("delete", "Delete");
    d.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    d.set_default_response(Some("cancel"));
    d.set_close_response("cancel");
    let app2 = app.clone();
    let name = name.to_string();
    d.connect_response(None, move |_, resp| {
        if resp != "delete" {
            return;
        }
        let (n, with) = (name.clone(), storage.is_active());
        let gone = name.clone();
        app2.run(
            move |b| b.delete_vm(&n, with),
            move |app, r| match r {
                Ok(removed) => {
                    // "path (why it was kept)" or just the path of a deleted image
                    let removed: Vec<String> = removed.into_iter().map(|p| if p.ends_with(')') { p } else { format!("removed {p}") }).collect();
                    app.toast(&if removed.is_empty() { "VM deleted".to_string() } else { format!("VM deleted; {}", removed.join(", ")) });
                    if app.selected.borrow().as_deref() == Some(gone.as_str()) {
                        app.select(None);
                    }
                    app.refresh();
                }
                Err(e) => app.error("Delete failed", &e),
            },
        );
    });
    d.present(Some(&app.window));
    {
        let d = d.clone();
        gtk::glib::idle_add_local_once(move || super::icons::decorate(d.upcast_ref()));
    }
}

pub fn take_snapshot(app: &Rc<App>, vm: &str) {
    let page = adw::PreferencesPage::new();
    let g = adw::PreferencesGroup::builder()
        .description("Running VMs include their memory. Note: QEMU can't take internal snapshots of UEFI VMs with pflash NVRAM — use a BIOS VM or external tools for those.")
        .build();
    let stamp = glib::DateTime::now_local().and_then(|d| d.format("snap-%Y%m%d-%H%M")).map(|s| s.to_string()).unwrap_or_else(|_| "snap".into());
    let name = adw::EntryRow::builder().title("Name").text(stamp).build();
    let desc = adw::EntryRow::builder().title("Description (optional)").build();
    g.add(&name);
    g.add(&desc);
    page.add(&g);
    let (d, ok) = form(app, "Take snapshot", "Take", &page);
    if let Some(why) = app.vm.cfg_snapshot().and_then(|c| domxml::no_snapshot(&c.disks)) {
        g.set_description(Some(&glib::markup_escape_text(&format!("Not possible: {why}."))));
        name.set_sensitive(false);
        desc.set_sensitive(false);
        ok.set_sensitive(false);
    }
    let app = app.clone();
    let vm = vm.to_string();
    ok.connect_clicked(move |ok| {
        let (vm, n, ds) = (vm.clone(), name.text().trim().to_string(), desc.text().trim().to_string());
        if n.is_empty() {
            return;
        }
        ok.set_sensitive(false);
        let (d, ok) = (d.clone(), ok.clone());
        app.run(
            move |b| b.snapshot_create(&vm, &n, &ds),
            move |app, r| {
                ok.set_sensitive(true);
                match r {
                    Ok(()) => {
                        d.close();
                        app.toast("Snapshot taken");
                        app.vm.load(app);
                    }
                    Err(e) => app.error("Snapshot failed", &e),
                }
            },
        );
    });
}

pub fn confirm_snapshot(app: &Rc<App>, snap: &str, revert: bool) {
    let (heading, body, label) = if revert {
        (format!("Revert to “{snap}”?"), "The VM's current state is lost unless you snapshot it first.", "Revert")
    } else {
        (format!("Delete snapshot “{snap}”?"), "This can't be undone.", "Delete")
    };
    let d = adw::AlertDialog::new(Some(&heading), Some(body));
    d.add_response("cancel", "Cancel");
    d.add_response("go", label);
    d.set_response_appearance("go", adw::ResponseAppearance::Destructive);
    d.set_close_response("cancel");
    let app2 = app.clone();
    let snap = snap.to_string();
    d.connect_response(None, move |_, resp| {
        if resp != "go" {
            return;
        }
        let (vm, s) = (app2.vm.name(), snap.clone());
        app2.run(
            move |b| if revert { b.snapshot_revert(&vm, &s) } else { b.snapshot_delete(&vm, &s) },
            move |app, r| match r {
                Ok(()) => {
                    app.toast(if revert { "Reverted" } else { "Snapshot deleted" });
                    app.vm.load(app);
                    app.refresh();
                }
                Err(e) => app.error("Snapshot", &e),
            },
        );
    });
    d.present(Some(&app.window));
    {
        let d = d.clone();
        gtk::glib::idle_add_local_once(move || super::icons::decorate(d.upcast_ref()));
    }
}

// ------------------------------------------------------------------ devices

pub fn add_disk(app: &Rc<App>) {
    app.run(|b| b.pools(), |app, r| match r {
        Ok(pools) => add_disk_dialog(app, pools),
        Err(e) => app.error("Couldn't list storage pools", &e),
    });
}

fn add_disk_dialog(app: &Rc<App>, pools: Vec<PoolInfo>) {
    let page = adw::PreferencesPage::new();
    let g = adw::PreferencesGroup::new();
    let kind = string_combo("Add", &["New disk image".into(), "Existing image or block device".into(), "CD/DVD drive".into()]);
    let size = spin("Disk size (GiB)", 1.0, 65536.0, 1.0, 40.0);
    let vm = app.vm.name();
    let place = PlaceRows::new(app, &pools, move || format!("{vm}-disk.qcow2"));
    let path = adw::EntryRow::builder().title("Path (e.g. /dev/nvme1n1 or /data/disk.qcow2)").visible(false).build();
    let browse = gtk::Button::builder().icon_name("document-open-symbolic").valign(gtk::Align::Center).css_classes(["flat"]).build();
    path.add_suffix(&browse);
    let buses = ["virtio", "sata", "scsi", "usb"];
    let bus = string_combo("Bus", &["VirtIO (fastest, Linux / Windows with drivers)".into(), "SATA (works everywhere)".into(), "SCSI".into(), "USB".into()]);
    for r in [kind.upcast_ref::<gtk::Widget>(), size.upcast_ref(), place.combo.upcast_ref(), place.folder.upcast_ref(), path.upcast_ref(), bus.upcast_ref()] {
        g.add(r);
    }
    page.add(&g);
    {
        let (size, place, path, bus) = (size.clone(), place.clone(), path.clone(), bus.clone());
        kind.connect_selected_notify(move |k| {
            let s = k.selected();
            size.set_visible(s == 0);
            place.set_visible(s == 0);
            path.set_visible(s != 0);
            path.set_title(if s == 2 { "ISO path (optional)" } else { "Path (e.g. /dev/nvme1n1 or /data/disk.qcow2)" });
            if s == 2 {
                bus.set_selected(1);
            }
        });
    }
    {
        let app2 = app.clone();
        let path = path.clone();
        let local = is_local(app);
        browse.connect_clicked(move |_| {
            let path = path.clone();
            if local {
                let fd = gtk::FileDialog::builder().title("Choose image").modal(true).build();
                fd.open(Some(&app2.window.clone()), gio::Cancellable::NONE, move |res| {
                    if let Ok(Some(p)) = res.map(|f| f.path()) {
                        path.set_text(&p.to_string_lossy());
                    }
                });
            } else {
                app2.toast("Type the path on the remote host");
            }
        });
    }
    let (d, ok) = form(app, "Add storage", "Add", &page);
    let app = app.clone();
    ok.connect_clicked(move |_| {
        let Some(cfg) = app.vm.cfg_snapshot() else { return };
        let bus_name = buses[bus.selected() as usize].to_string();
        let target = domxml::next_target(&cfg, &bus_name);
        match kind.selected() {
            0 => {
                let (p, file) = match place.get() {
                    Ok(p) => p,
                    Err(why) => return app.toast(why),
                };
                let gib = size.value() as u64;
                let vol = file.unwrap_or_else(|| format!("{}-{}.qcow2", cfg.name, target));
                let d = d.clone();
                app.run(
                    move |b| b.create_volume(&p, &vol, gib, "qcow2"),
                    move |app, r| match r {
                        Ok(path) => {
                            d.close();
                            let disk = Disk { device: "disk".into(), source: path, target, bus: bus_name, format: "qcow2".into(), ..Default::default() };
                            app.vm.edit(app, "Disk added", move |root| domxml::add_disk(root, &disk));
                        }
                        Err(e) => app.error("Creating image failed", &e),
                    },
                );
            }
            k => {
                let src = path.text().trim().to_string();
                if k == 1 && src.is_empty() {
                    app.toast("Enter a path");
                    return;
                }
                let cd = k == 2;
                let format = if cd { "raw" } else { image_format(&src) };
                let disk = Disk {
                    device: if cd { "cdrom" } else { "disk" }.into(),
                    source: src,
                    target,
                    bus: bus_name,
                    format: format.into(),
                    readonly: cd,
                    ..Default::default()
                };
                d.close();
                app.vm.edit(&app, if cd { "CD/DVD drive added" } else { "Disk added" }, move |root| domxml::add_disk(root, &disk));
            }
        }
    });
}

pub fn add_nic(app: &Rc<App>) {
    app.run(|b| b.networks(), |app, r| match r {
        Ok(nets) => add_nic_dialog(app, nets),
        Err(e) => app.error("Couldn't list networks", &e),
    });
}

fn add_nic_dialog(app: &Rc<App>, nets: Vec<NetInfo>) {
    let page = adw::PreferencesPage::new();
    let g = adw::PreferencesGroup::new();
    let mut items: Vec<String> = nets.iter().map(|n| if n.bridge.is_empty() { format!("Virtual network “{}”", n.name) } else { format!("Virtual network “{}” ({})", n.name, n.bridge) }).collect();
    items.push("Host bridge…".into());
    items.push("User-mode (no setup, NAT)".into());
    let src = string_combo("Connect to", &items);
    let bridge = adw::EntryRow::builder().title("Bridge name (e.g. br0)").visible(nets.is_empty()).build();
    let models = ["virtio", "e1000e", "rtl8139"];
    let model = string_combo("Model", &["VirtIO (fastest)".into(), "Intel e1000e (Windows without drivers)".into(), "Realtek rtl8139 (old guests)".into()]);
    g.add(&src);
    g.add(&bridge);
    g.add(&model);
    page.add(&g);
    {
        let bridge = bridge.clone();
        let n = nets.len() as u32;
        src.connect_selected_notify(move |c| bridge.set_visible(c.selected() == n));
    }
    let (d, ok) = form(app, "Add network interface", "Add", &page);
    let app = app.clone();
    ok.connect_clicked(move |_| {
        let s = src.selected() as usize;
        let nic = if s < nets.len() {
            Nic { kind: "network".into(), source: nets[s].name.clone(), ..Default::default() }
        } else if s == nets.len() {
            let br = bridge.text().trim().to_string();
            if br.is_empty() {
                app.toast("Enter the bridge name");
                return;
            }
            Nic { kind: "bridge".into(), source: br, ..Default::default() }
        } else {
            Nic { kind: "user".into(), ..Default::default() }
        };
        let nic = Nic { model: models[model.selected() as usize].into(), ..nic };
        d.close();
        app.vm.edit(&app, "Network interface added", move |root| domxml::add_nic(root, &nic));
    });
}

pub fn add_pci(app: &Rc<App>) {
    app.run(
        |b| {
            let pci = b.pci_devices()?;
            let usb = b.usb_devices().unwrap_or_default();
            Ok((pci, usb))
        },
        |app, r| match r {
            Ok((pci, usb)) => add_passthrough_dialog(app, pci, usb),
            Err(e) => app.error("Couldn't list host devices", &e),
        },
    );
}

/// One pickable device in the passthrough dialog.
struct Pick {
    title: String,
    subtitle: String,
    icon: (&'static str, &'static str),
    /// already in this VM
    added: bool,
    add: Rc<dyn Fn()>,
}

/// Search box + list of devices, each with an Add button.
fn device_list(picks: Vec<Pick>, placeholder: &str, empty: &str) -> gtk::Box {
    let search = gtk::SearchEntry::builder().placeholder_text(placeholder).hexpand(true).build();
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).valign(gtk::Align::Start).build();
    let rows: Rc<RefCell<Vec<(adw::ActionRow, String)>>> = Rc::default();
    let n = picks.len();
    for p in picks {
        let row = adw::ActionRow::builder()
            .title(glib::markup_escape_text(&p.title).as_str())
            .subtitle(glib::markup_escape_text(&p.subtitle).as_str())
            .activatable(!p.added)
            .build();
        row.add_prefix(&super::icons::chip(p.icon.0, p.icon.1));
        row.add_css_class("has-ico");
        if p.added {
            row.add_suffix(&gtk::Label::builder().label("in this VM").css_classes(["dim-label", "caption"]).valign(gtk::Align::Center).build());
        } else {
            let add = gtk::Button::builder().label("Add").valign(gtk::Align::Center).css_classes(["flat"]).build();
            row.add_suffix(&add);
            row.set_activatable_widget(Some(&add));
            let f = p.add.clone();
            add.connect_clicked(move |_| f());
        }
        list.append(&row);
        rows.borrow_mut().push((row, format!("{} {}", p.title, p.subtitle).to_lowercase()));
    }
    {
        let rows = rows.clone();
        search.connect_search_changed(move |s| {
            let q = s.text().to_lowercase();
            for (r, hay) in rows.borrow().iter() {
                r.set_visible(q.is_empty() || hay.contains(&q));
            }
        });
    }
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).margin_start(12).margin_end(12).margin_top(6).margin_bottom(12).build();
    content.append(&search);
    if n == 0 {
        content.append(&adw::StatusPage::builder().title(empty).icon_name("dialog-information-symbolic").build());
    }
    content.append(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build());
    content
}

fn add_passthrough_dialog(app: &Rc<App>, pci: Vec<crate::backend::PciDev>, usb: Vec<crate::backend::UsbDev>) {
    let dialog = adw::Dialog::builder().title("Pass through a host device").content_width(640).content_height(600).build();
    let have = app.vm.cfg_snapshot().map(|c| c.hostdevs).unwrap_or_default();
    let has = |kind: &str, addr: &str| have.iter().any(|h| h.kind == kind && h.address.eq_ignore_ascii_case(addr));

    let pci_picks = pci
        .iter()
        .map(|dev| {
            let addr = dev.address.clone();
            let (app2, d) = (app.clone(), dialog.clone());
            Pick {
                title: dev.description.clone(),
                subtitle: format!("{} · IOMMU group {}", dev.address, if dev.iommu_group.is_empty() { "?" } else { &dev.iommu_group }),
                icon: ("insert-link-symbolic", "teal"),
                added: has("pci", &dev.address),
                add: Rc::new(move || {
                    d.close();
                    let addr = addr.clone();
                    app2.vm.edit(&app2, "Device added — make sure its whole IOMMU group goes with it", move |root| domxml::add_pci_hostdev(root, &addr));
                }),
            }
        })
        .collect();

    let usb_picks = usb
        .iter()
        .map(|dev| {
            let id = format!("{}:{}", dev.vendor, dev.product);
            // two identical devices: pin this one by its bus/device number
            let twins = usb.iter().filter(|u| u.vendor == dev.vendor && u.product == dev.product).count() > 1;
            let at = twins.then_some((dev.bus, dev.device));
            let (v, p) = (dev.vendor.clone(), dev.product.clone());
            let (app2, d) = (app.clone(), dialog.clone());
            let mut sub = vec![id.clone(), format!("bus {} device {}", dev.bus, dev.device)];
            if !dev.speed.is_empty() {
                sub.push(dev.speed.clone());
            }
            if twins {
                sub.push("two of these are plugged in".into());
            }
            Pick {
                title: if dev.name.is_empty() { "USB device".into() } else { dev.name.clone() },
                subtitle: sub.join(" · "),
                icon: ("media-removable-symbolic", "orange"),
                added: has("usb", &id),
                add: Rc::new(move || {
                    d.close();
                    let (v, p) = (v.clone(), p.clone());
                    app2.vm.edit(&app2, "USB device added · the VM still starts when it's unplugged", move |root| domxml::add_usb_hostdev(root, &v, &p, at));
                }),
            }
        })
        .collect();

    let stack = adw::ViewStack::new();
    stack.add_titled_with_icon(&device_list(pci_picks, "Filter (e.g. NVIDIA, NVMe, USB controller)", "No PCI devices found"), Some("pci"), "PCI", "insert-link-symbolic");
    stack.add_titled_with_icon(&device_list(usb_picks, "Filter (e.g. Sony, DVD, keyboard)", "No USB devices found"), Some("usb"), "USB", "media-removable-symbolic");
    let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).build();
    let header = adw::HeaderBar::new();
    header.set_title_widget(Some(&switcher));
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.set_content(Some(&stack));
    dialog.set_child(Some(&tv));
    dialog.present(Some(&app.window));
}

// ------------------------------------------------------------------ shared folder

/// virtiofsd ships separately on Arch; libvirt looks for it here.
fn virtiofsd_installed() -> bool {
    ["/usr/lib/virtiofsd", "/usr/libexec/virtiofsd", "/usr/bin/virtiofsd"].iter().any(|p| std::path::Path::new(p).exists())
}

pub fn add_shared_folder(app: &Rc<App>) {
    let local = is_local(app);
    let page = adw::PreferencesPage::new();
    let g = adw::PreferencesGroup::builder()
        .description("The guest sees this host folder live, over virtiofs. The VM's memory is set to shared, which virtiofs needs; it takes effect after a full shut down.")
        .build();
    let dir = adw::EntryRow::builder().title(if local { "Host folder" } else { "Folder path on the remote host" }).build();
    let tag = adw::EntryRow::builder().title("Mount tag (the name the guest uses)").build();
    let ro = adw::SwitchRow::builder().title("Read-only").subtitle("The guest can read but not change the files").build();
    if local {
        let pick = gtk::Button::builder().icon_name("folder-open-symbolic").tooltip_text("Choose a folder").valign(gtk::Align::Center).css_classes(["flat"]).build();
        let (app2, dir2) = (app.clone(), dir.clone());
        pick.connect_clicked(move |_| {
            let fd = gtk::FileDialog::builder().title("Choose a folder to share").modal(true).build();
            let dir = dir2.clone();
            fd.select_folder(Some(&app2.window.clone()), gio::Cancellable::NONE, move |res| {
                if let Some(p) = res.ok().and_then(|f| f.path()) {
                    dir.set_text(&p.to_string_lossy());
                }
            });
        });
        dir.add_suffix(&pick);
    }
    {
        // follow the folder name until the tag is edited by hand
        let tag = tag.clone();
        let last = Rc::new(std::cell::RefCell::new(String::new()));
        dir.connect_changed(move |d| {
            let auto = domxml::tag_for(&d.text());
            let cur = tag.text().to_string();
            if cur.is_empty() || cur == *last.borrow() {
                tag.set_text(&auto);
                *last.borrow_mut() = auto;
            }
        });
    }
    for r in [dir.upcast_ref::<gtk::Widget>(), tag.upcast_ref(), ro.upcast_ref()] {
        g.add(r);
        r.add_css_class("has-ico");
    }
    page.add(&g);
    if local && !virtiofsd_installed() {
        let warn = adw::PreferencesGroup::builder()
            .description("virtiofsd isn't installed on this PC, so the VM won't start with a shared folder. Install it with: pala -S virtiofsd")
            .build();
        page.add(&warn);
    }
    let guest = adw::PreferencesGroup::builder()
        .title("In the guest")
        .description("Linux: sudo mount -t virtiofs TAG /mnt/TAG (or add it to /etc/fstab)\nWindows: install WinFsp and the VirtIO-FS service from the virtio-win ISO; the folder shows up as a drive")
        .build();
    page.add(&guest);
    let (d, ok) = form(app, "Share a folder", "Share", &page);
    let app = app.clone();
    ok.connect_clicked(move |_| {
        let p = dir.text().trim().trim_end_matches('/').to_string();
        let t = tag.text().trim().to_string();
        if p.is_empty() {
            return app.toast("Choose the folder to share");
        }
        if local && !std::path::Path::new(&p).is_dir() {
            return app.toast(&format!("{p} isn't a folder on this PC"));
        }
        let readonly = ro.is_active();
        d.close();
        app.vm.edit(&app, "Folder shared · mount it in the guest with its tag", move |r| domxml::add_shared_folder(r, &p, &t, readonly));
    });
}

#[cfg(test)]
mod place_tests {
    use super::{split_place, with_qcow2};

    #[test]
    fn folder_or_file() {
        assert_eq!(split_place(" /vms/FL_OS.qcow2 "), ("/vms".into(), Some("FL_OS.qcow2".into())));
        assert_eq!(split_place("/a.QCOW2"), ("/".into(), Some("a.QCOW2".into())));
        assert_eq!(split_place("/vms/new/"), ("/vms/new/".into(), None));
        assert_eq!(split_place("/vms/.qcow2"), ("/vms/.qcow2".into(), None));
        assert_eq!(split_place(""), (String::new(), None));
        assert_eq!(with_qcow2("/vms/FL_OS"), "/vms/FL_OS.qcow2");
        assert_eq!(with_qcow2("a.Qcow2"), "a.Qcow2");
    }
}
