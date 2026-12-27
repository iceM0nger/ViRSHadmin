//! A disk on the Devices tab: click it to open its tools. Mount it on this
//! PC (in ~/mnt/virtual), check and repair it, resize or compact it,
//! convert or back it up, give it a new partition table or format it, and
//! see what's on it above its live I/O graph. The work runs off the main
//! thread; anything that writes needs the VM shut off, erasing needs you
//! to type the disk's name, and the risky ones can take a snapshot first.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::{gio, glib};

mod partitions;

use super::App;
use super::nic_row::{mark_header, plain};
use crate::backend::{DiskImage, VmState};
use crate::domxml::{self, Disk};
use crate::holders;
use crate::vdisk::{self, Img, Op, QInfo};

fn pill(label: &str, tip: &str, destructive: bool) -> gtk::Button {
    let b = gtk::Button::builder().label(label).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["pill", "small"]).build();
    if destructive {
        b.add_css_class("destructive-action");
    }
    b
}

/// "~/mnt/virtual/x" for people.
fn short(p: &Path) -> String {
    let s = p.to_string_lossy().to_string();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

fn now_stamp() -> String {
    glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d-%H%M").ok()).map(|s| s.to_string()).unwrap_or_else(|| "now".into())
}

/// What to do with a finished job's report.
type After = Box<dyn Fn(&Rc<Ui>, &str)>;

struct Ui {
    app: Rc<App>,
    img: Img,
    vm: String,
    target: String,
    dir: PathBuf,
    row: adw::ExpanderRow,
    mount_row: adw::ActionRow,
    size_row: adw::ActionRow,
    mount: gtk::Button,
    open: gtk::Button,
    buttons: Vec<gtk::Button>,
    spinner: gtk::Spinner,
    progress: gtk::ProgressBar,
    result: gtk::Label,
    result_row: adw::PreferencesRow,
    info: gtk::Label,
    base_subtitle: String,
    q: RefCell<Option<QInfo>>,
}

impl Ui {
    fn vm_off(&self) -> bool {
        matches!(self.app.vm.state(), Some(VmState::Off | VmState::Crashed) | None)
    }

    /// Mounted state into the row and its buttons.
    fn refresh(&self) {
        let m = vdisk::mounted(&self.dir);
        match &m {
            Some(m) => {
                self.mount_row.set_subtitle(&glib::markup_escape_text(&format!("Mounted {} at {}", if m.rw { "read-write" } else { "read-only" }, short(&self.dir))));
                self.mount.set_label("Unmount");
                self.row.set_subtitle(&glib::markup_escape_text(&format!("{}\nmounted on this PC at {}", self.base_subtitle, short(&self.dir))));
            }
            None => {
                self.mount_row.set_subtitle(&glib::markup_escape_text(&format!("Open its files on this PC, in {} (read-only while the VM runs)", short(&self.dir))));
                self.mount.set_label("Mount");
                self.row.set_subtitle(&glib::markup_escape_text(&self.base_subtitle));
            }
        }
        self.open.set_visible(m.is_some());
    }

    fn busy(&self, on: bool) {
        self.spinner.set_visible(on);
        self.spinner.set_spinning(on);
        for b in &self.buttons {
            b.set_sensitive(!on);
        }
        if !on {
            self.progress.set_visible(false);
        }
    }

    fn show(&self, text: &str, bad: bool) {
        self.result.set_markup(&format!(
            "{}{}{}",
            if bad { "<span foreground=\"#e01b24\">" } else { "" },
            glib::markup_escape_text(text),
            if bad { "</span>" } else { "" }
        ));
        self.result_row.set_visible(true);
    }

    /// Image facts into the Info row and the Size row.
    fn set_info(&self, q: Option<QInfo>, parts: Option<&str>) {
        if let Some(q) = &q {
            self.size_row.set_subtitle(&glib::markup_escape_text(&format!(
                "{} disk · uses {} on this PC{}",
                crate::hostinfo::bytes(q.virtual_size),
                crate::hostinfo::bytes(q.actual_size),
                if q.snapshots > 0 { format!(" · {} snapshot(s): delete them to resize", q.snapshots) } else { String::new() }
            )));
        }
        let mut t = q.as_ref().map(|q| q.describe()).unwrap_or_default();
        if let Some(p) = parts {
            t = format!("{t}\n{p}").trim().to_string();
        } else if q.is_some() {
            t.push_str("\nDetails shows its partitions with used and free space (takes a few seconds)");
        }
        self.info.set_text(&t);
        *self.q.borrow_mut() = q.or_else(|| self.q.borrow().clone());
    }

    /// Fast facts (qemu-img info) when this user can read the image.
    fn load_info(self: &Rc<Self>) {
        if vdisk::needs_root(&self.img, &Op::Info) {
            self.info.set_text("The image belongs to root: Details reads it (asks for your password)");
            return;
        }
        if !vdisk::have("qemu-img") {
            self.info.set_text("qemu-img isn't installed (pala -S qemu-img)");
            return;
        }
        let (img, me) = (self.img.clone(), self.clone());
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(move || vdisk::qinfo(&img)).await {
                Ok(Ok(q)) => me.set_info(Some(q), None),
                Ok(Err(e)) => me.info.set_text(&format!("{e:#}")),
                Err(_) => {}
            }
        });
    }

    /// Run `op` in the background; `what` says what's happening meanwhile,
    /// `after` gets the report when it worked.
    fn go(self: &Rc<Self>, op: Op, what: &str, after: Option<After>) {
        if op.writes() && !self.vm_off() {
            self.show("Shut the VM down first: this changes the disk, and the VM may be using it.", true);
            return;
        }
        self.busy(true);
        let job = self.app.job();
        let root = vdisk::needs_root(&self.img, &op);
        let unmounting = matches!(op, Op::Unmount { .. });
        self.show(&format!("{what}{}", if root { " (asking for your password: the image belongs to root)" } else { "" }), false);
        // progress from the worker, shown every quarter second
        let prog: Arc<Mutex<Option<f64>>> = Arc::default();
        let running = Rc::new(Cell::new(true));
        {
            let (prog, running, bar) = (prog.clone(), running.clone(), self.progress.clone());
            glib::timeout_add_local(std::time::Duration::from_millis(250), move || {
                if !running.get() {
                    return glib::ControlFlow::Break;
                }
                if let Some(p) = *prog.lock().unwrap() {
                    bar.set_visible(true);
                    bar.set_fraction((p / 100.0).clamp(0.0, 1.0));
                    bar.set_text(Some(&format!("{p:.0}%")));
                }
                glib::ControlFlow::Continue
            });
        }
        let (img, me) = (self.img.clone(), self.clone());
        glib::spawn_future_local(async move {
            let p2 = prog.clone();
            let r = gio::spawn_blocking(move || vdisk::run(&img, &op, &move |p| *p2.lock().unwrap() = Some(p)))
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
            running.set(false);
            me.busy(false);
            drop(job);
            match r {
                Ok(t) => {
                    // machine lines first ("@@info …", "@@dest …"), then words
                    let words: Vec<&str> = t.lines().filter(|l| !l.starts_with("@@")).collect();
                    me.show(&words.join("\n"), false);
                    if let Some(a) = after {
                        a(&me, &t);
                    }
                }
                Err(e) => {
                    let e = format!("{e:#}");
                    me.show(&e, true);
                    // only the root helper could see who that is
                    if let Some(who) = e.strip_prefix(vdisk::BUSY).filter(|_| unmounting) {
                        close_dialog(&me, who);
                    }
                }
            }
            me.refresh();
        });
    }

    /// Take a snapshot of the VM first when `on`, then `then`.
    fn snap_then(self: &Rc<Self>, on: bool, why: &str, then: impl FnOnce(&Rc<Ui>) + 'static) {
        if !on {
            return then(self);
        }
        let name = format!("before-{why}-{}-{}", self.target, now_stamp());
        let (vm, n2) = (self.vm.clone(), name.clone());
        let desc = format!("Taken by ViRSHadmin before {why} on {}", self.target);
        self.show(&format!("Taking snapshot {name}…"), false);
        let me = self.clone();
        self.app.run(
            move |b| b.snapshot_create(&vm, &n2, &desc),
            move |app, r| match r {
                Ok(()) => {
                    app.toast(&format!("Snapshot {name} taken"));
                    then(&me);
                }
                Err(e) => me.show(&format!("The snapshot failed, so nothing else was done: {e:#}\nTo go on without one, turn off “Take a snapshot first”."), true),
            },
        );
    }

    /// The "Take a snapshot first" switch, for qcow2 disks only. Off and greyed
    /// out when another disk of the VM rules a snapshot out.
    fn snap_switch(&self) -> Option<adw::SwitchRow> {
        if self.img.format != "qcow2" {
            return None;
        }
        let no = self.app.vm.cfg_snapshot().and_then(|c| domxml::no_snapshot(&c.disks));
        let sub = no.as_ref().map(|why| format!("Not possible: {why}")).unwrap_or_else(|| "So you can go back on the Snapshots tab".into());
        Some(adw::SwitchRow::builder().title("Take a snapshot first").subtitle(glib::markup_escape_text(&sub).as_str()).active(no.is_none()).sensitive(no.is_none()).build())
    }

    fn dialog(&self, heading: &str, body: &str, go: &str, destructive: bool) -> adw::AlertDialog {
        let d = adw::AlertDialog::new(Some(heading), Some(body));
        d.add_response("cancel", "Cancel");
        d.add_response("go", go);
        d.set_response_appearance("go", if destructive { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
        d.set_close_response("cancel");
        d
    }
}

/// The I/O graph at the bottom of a disk's drop-down (fed by the VM's stats).
pub fn io_graph() -> super::graph::Graph {
    let g = super::graph::Graph::new("Disk I/O", "drive-harddisk-symbolic", super::graph::Scale::Auto { min: 1024.0 * 1024.0 });
    g.set_chart_height(110);
    g.set_value("—", "while the VM runs");
    g
}

fn add_graph(row: &adw::ExpanderRow, g: &super::graph::Graph) {
    g.root.remove_css_class("card");
    g.root.set_margin_start(6);
    g.root.set_margin_end(6);
    let r = adw::PreferencesRow::builder().child(&g.root).activatable(false).build();
    plain(&r);
    row.add_row(&r);
}

fn tool_row(row: &adw::ExpanderRow, title: &str, subtitle: &str, buttons: &[&gtk::Button]) -> adw::ActionRow {
    let r = adw::ActionRow::builder().title(title).subtitle(subtitle).build();
    for b in buttons {
        r.add_suffix(*b);
    }
    plain(&r);
    row.add_row(&r);
    r
}

/// `image` is the real file or host disk behind `d`, or why there's none.
pub fn build(app: &Rc<App>, d: &Disk, image: Option<&Result<DiskImage, String>>, remove: gtk::Button, io: &super::graph::Graph) -> adw::ExpanderRow {
    let img = image.and_then(|i| i.as_ref().ok());
    // a pool's disk shows its real path too
    let (place, from) = match (img, d.source.split_once('/')) {
        (Some(i), Some((pool, _))) if d.kind == "volume" => (i.path.as_str(), format!("pool {pool} · ")),
        _ if d.source.is_empty() => ("Empty", String::new()),
        _ => (d.source.as_str(), String::new()),
    };
    let base_subtitle = format!(
        "{place}\n{from}{} · {}",
        d.bus,
        if d.format.is_empty() { "—" } else { &d.format }
    );
    let row = adw::ExpanderRow::builder()
        .title(glib::markup_escape_text(&format!("Disk {}", d.target)).as_str())
        .subtitle(glib::markup_escape_text(&base_subtitle).as_str())
        .build();
    row.add_prefix(&super::icons::header("drive-harddisk-symbolic"));
    plain(&row);
    mark_header(row.upcast_ref());
    let spinner = gtk::Spinner::builder().visible(false).valign(gtk::Align::Center).build();
    row.add_suffix(&spinner);
    row.add_suffix(&remove);

    let local = app.uri().contains(":///") || app.uri().starts_with("test:");
    let why_not = if !local {
        Some("Disk tools work on this PC's VMs only (not over SSH)")
    } else if img.is_none() {
        Some(image.and_then(|i| i.as_ref().err()).map_or("Can't tell where this disk's image is", String::as_str))
    } else if !vdisk::have("guestfish") {
        Some(vdisk::NEEDS)
    } else {
        None
    };
    if let Some(w) = why_not {
        let r = adw::ActionRow::builder().title("Disk tools").subtitle(glib::markup_escape_text(w)).subtitle_selectable(true).build();
        plain(&r);
        row.add_row(&r);
    }
    let Some(img) = img.filter(|_| local) else {
        add_graph(&row, io);
        return row;
    };
    let file = img.file;

    let open = pill("Open folder", "Open it in your file manager", false);
    let mount = pill("Mount", "Mount it on this PC (read-write while the VM is off)", false);
    let mount_row = tool_row(&row, "Mount on this PC", "", &[&open, &mount]);

    let check = pill("Check", "Look for errors without changing anything", false);
    let fix = pill("Fix FS", "Repair the file systems (VM off)", false);
    tool_row(&row, "Check and repair", "Check reads only. Fix FS repairs the image and its file systems (VM off)", &[&check, &fix]);

    let resize = pill("Resize", "Make the disk bigger, with its last partition and file system (VM off)", false);
    let compact = pill("Compact", "Give the guest's free space back to this PC (VM off)", false);
    let divide = pill("Partitions", "Choose how big each partition is (VM off)", false);
    let size_row = tool_row(&row, "Size", "Resize grows the disk; Partitions divides it; Compact shrinks the file on this PC", &[&resize, &divide, &compact]);
    resize.set_sensitive(file);
    divide.set_sensitive(file);
    compact.set_sensitive(file);

    let convert = pill("Convert", "qcow2 ↔ raw, and the VM uses the new file (VM off)", false);
    let backup = pill("Back up", "Copy the disk to a folder you pick, e.g. on your NAS (VM off)", false);
    tool_row(&row, "Copy", "Convert to the other format, or back it up as a qcow2 file", &[&convert, &backup]);
    convert.set_sensitive(file);

    let init = pill("Initialize", "New empty partition table (erases the disk)", true);
    let format = pill("Format", "One partition over the whole disk with a file system (erases the disk)", true);
    tool_row(&row, "Erase", "Initialize gives it a new empty partition table, Format one partition with a file system. Everything on it is lost (VM off)", &[&init, &format]);

    // what happened last, with a progress bar for long copies
    let result = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["monospace", "caption"]).build();
    let progress = gtk::ProgressBar::builder().show_text(true).visible(false).build();
    let rbox = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).margin_start(12).margin_end(12).margin_top(10).margin_bottom(10).build();
    rbox.append(&result);
    rbox.append(&progress);
    let result_row = adw::PreferencesRow::builder().child(&rbox).activatable(false).visible(false).build();
    plain(&result_row);
    row.add_row(&result_row);

    // what's on it, above the graph
    let info = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["caption"]).hexpand(true).label("…").build();
    let details = pill("Details", "Partitions and file systems with used and free space", false);
    let ibox = gtk::Box::builder().spacing(12).margin_start(12).margin_end(12).margin_top(10).margin_bottom(10).build();
    let ihead = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).hexpand(true).build();
    ihead.append(&gtk::Label::builder().label("Info").xalign(0.0).css_classes(["heading"]).build());
    ihead.append(&info);
    ibox.append(&ihead);
    ibox.append(&details);
    let info_row = adw::PreferencesRow::builder().child(&ibox).activatable(false).build();
    plain(&info_row);
    row.add_row(&info_row);
    add_graph(&row, io);

    let buttons = vec![mount.clone(), check.clone(), fix.clone(), resize.clone(), divide.clone(), compact.clone(), convert.clone(), backup.clone(), init.clone(), format.clone(), details.clone()];
    if why_not.is_some() {
        for b in &buttons {
            b.set_sensitive(false);
        }
        open.set_visible(false);
        return row;
    }

    let ui = Rc::new(Ui {
        app: app.clone(),
        img: Img { path: img.path.clone(), format: d.format.clone() },
        vm: app.vm.name(),
        target: d.target.clone(),
        dir: vdisk::mount_dir(&app.vm.name(), &d.target),
        row: row.clone(),
        mount_row,
        size_row,
        mount: mount.clone(),
        open: open.clone(),
        buttons,
        spinner,
        progress,
        result,
        result_row,
        info,
        base_subtitle,
        q: RefCell::default(),
    });
    ui.refresh();
    // facts load the first time the drop-down opens
    {
        let ui = ui.clone();
        let loaded = Cell::new(false);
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
    on(&mount, |ui| {
        if vdisk::mounted(&ui.dir).is_some() {
            unmount(ui);
        } else {
            let rw = ui.vm_off();
            ui.go(Op::Mount { dir: ui.dir.clone(), rw }, if rw { "Mounting read-write… (starts a small helper VM, a few seconds)" } else { "The VM is running, so mounting read-only…" }, None);
        }
    });
    on(&open, |ui| {
        let uri = gio::File::for_path(&ui.dir).uri();
        if let Err(e) = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>) {
            ui.show(&format!("Can't open the folder: {e}"), true);
        }
    });
    on(&check, |ui| ui.go(Op::Check, "Checking… (reads only; big disks take a while)", None));
    on(&fix, fix_dialog);
    on(&resize, resize_dialog);
    on(&divide, partitions::open);
    on(&compact, compact_dialog);
    on(&convert, convert_dialog);
    on(&backup, backup_dialog);
    on(&init, |ui| erase_dialog(ui, false));
    on(&format, |ui| erase_dialog(ui, true));
    on(&details, |ui| {
        ui.go(
            Op::Parts,
            "Reading partitions… (starts a small helper VM, a few seconds)",
            Some(Box::new(|ui, t| {
                let q = t.lines().find_map(|l| l.strip_prefix("@@info ")).and_then(|v| {
                    let n: Vec<u64> = v.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                    (n.len() == 3).then(|| QInfo { virtual_size: n[0], actual_size: n[1], snapshots: n[2] as usize, format: ui.img.format.clone(), backing: None })
                });
                let parts: Vec<&str> = t.lines().filter(|l| !l.starts_with("@@")).skip(1).collect();
                ui.set_info(q, Some(&parts.join("\n")));
                ui.result_row.set_visible(false);
            })),
        )
    });
    row
}

const UNMOUNTING: &str = "Unmounting… (waits for writes to finish)";

/// Unmount, or first ask about the programs that use the disk.
fn unmount(ui: &Rc<Ui>) {
    let (dir, ui) = (ui.dir.clone(), ui.clone());
    ui.busy(true);
    glib::spawn_future_local(async move {
        let d = dir.clone();
        let h = gio::spawn_blocking(move || holders::holders(&d)).await.unwrap_or_default();
        ui.busy(false);
        if h.is_empty() {
            ui.go(Op::Unmount { dir, close: false }, UNMOUNTING, None);
        } else {
            close_dialog(&ui, &holders::names(&h));
        }
    });
}

/// "zsh, python3 use the disk": close them and unmount?
fn close_dialog(ui: &Rc<Ui>, who: &str) {
    let list = who.split(", ").map(|w| format!("• {w}")).collect::<Vec<_>>().join("\n");
    let d = ui.dialog(
        &format!("Close what uses {} and unmount?", ui.target),
        &format!("The disk can't be unmounted while these programs use it:\n\n{list}\n\nWhat isn't saved in them is lost."),
        "Close and Unmount",
        true,
    );
    let ui2 = ui.clone();
    d.connect_response(None, move |_, r| {
        if r == "go" {
            ui2.go(Op::Unmount { dir: ui2.dir.clone(), close: true }, "Closing what uses the disk, then unmounting…", None);
        }
    });
    d.present(Some(&ui.app.window));
}

fn need_off(ui: &Rc<Ui>, what: &str) -> bool {
    if ui.vm_off() {
        return true;
    }
    ui.show(&format!("Shut the VM down first: {what}."), true);
    false
}

fn fix_dialog(ui: &Rc<Ui>) {
    if !need_off(ui, "Fix FS changes the disk") {
        return;
    }
    let d = ui.dialog(
        &format!("Fix the file systems on {}?", ui.target),
        "Repairs the image file and every file system on it (ext2/3/4, XFS, FAT; NTFS gets its basic fixes, then run chkdsk in Windows).",
        "Fix FS",
        false,
    );
    let snap = ui.snap_switch();
    if let Some(s) = &snap {
        let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
        list.append(s);
        d.set_extra_child(Some(&list));
    }
    let ui2 = ui.clone();
    d.connect_response(None, move |_, r| {
        if r == "go" {
            ui2.snap_then(snap.as_ref().is_some_and(|s| s.is_active()), "fix", |ui| ui.go(Op::Fix, "Repairing…", None));
        }
    });
    d.present(Some(&ui.app.window));
}

fn resize_dialog(ui: &Rc<Ui>) {
    if !need_off(ui, "resizing changes the disk") {
        return;
    }
    let gib = (1u64 << 30) as f64;
    let cur = ui.q.borrow().as_ref().map(|q| q.virtual_size as f64 / gib);
    if let Some(q) = ui.q.borrow().as_ref().filter(|q| q.snapshots > 0) {
        return ui.show(&format!("This image has {} snapshot(s), and qemu-img can't resize it then: delete them on the Snapshots tab first.", q.snapshots), true);
    }
    let d = ui.dialog(
        &format!("Resize {}", ui.target),
        &format!(
            "{}Type the new total size, not the space to add. Only growing: the disk gets bigger, then its last partition and file system grow into the new space (NTFS, ext4, XFS, Btrfs). On Windows system disks the Recovery partition is usually last; then extend C: in Windows afterwards. If a resize stopped halfway, choose the size it has now to finish it.",
            cur.map(|c| format!("Now {c:.0} GiB. ")).unwrap_or_default()
        ),
        "Resize",
        false,
    );
    let min = cur.map(|c| c.ceil()).unwrap_or(1.0);
    let size = adw::SpinRow::with_range(min, 65536.0, 1.0);
    size.set_title("New size (GiB)");
    size.set_value(cur.map(|c| (c * 1.25).ceil().max(min + 1.0)).unwrap_or(min));
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    list.append(&size);
    d.set_extra_child(Some(&list));
    let ui2 = ui.clone();
    d.connect_response(None, move |_, r| {
        if r == "go" {
            let bytes = size.value() as u64 * (1u64 << 30);
            ui2.go(Op::Resize { bytes }, "Resizing… (grows the image, then its last partition and file system)", Some(Box::new(|ui, _| ui.load_info())));
        }
    });
    d.present(Some(&ui.app.window));
}

fn compact_dialog(ui: &Rc<Ui>) {
    if !need_off(ui, "compacting rewrites the disk file") {
        return;
    }
    let d = ui.dialog(
        &format!("Compact {}?", ui.target),
        "Space the guest has freed (deleted files) stops taking room on this PC. Nothing inside the guest changes. It reads the whole disk, so big disks take a while.",
        "Compact",
        false,
    );
    let ui2 = ui.clone();
    d.connect_response(None, move |_, r| {
        if r == "go" {
            ui2.go(Op::Compact, "Compacting…", Some(Box::new(|ui, _| ui.load_info())));
        }
    });
    d.present(Some(&ui.app.window));
}

/// a.qcow2 -> a.raw (or a-2.raw if that's taken)
fn sibling(path: &str, ext: &str) -> PathBuf {
    let p = Path::new(path);
    let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "disk".into());
    let dir = p.parent().unwrap_or(Path::new("/"));
    let mut out = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while out.exists() {
        out = dir.join(format!("{stem}-{n}.{ext}"));
        n += 1;
    }
    out
}

fn convert_dialog(ui: &Rc<Ui>) {
    if !need_off(ui, "the VM is switched to the new file") {
        return;
    }
    let to = if ui.img.format == "raw" { "qcow2" } else { "raw" };
    let dest = sibling(&ui.img.path, to);
    let why = if to == "raw" {
        "raw is a little faster (good for a gaming VM), but has no snapshots and takes the disk's full size on file systems without sparse files."
    } else {
        "qcow2 grows as it fills, and can take snapshots."
    };
    let d = ui.dialog(
        &format!("Convert {} to {to}?", ui.target),
        &format!("Makes {} and points the VM at it. The old file is kept until you delete it.\n\n{why}", dest.display()),
        "Convert",
        false,
    );
    let ui2 = ui.clone();
    d.connect_response(None, move |_, r| {
        if r != "go" {
            return;
        }
        let (dest, to) = (dest.clone(), to.to_string());
        ui2.go(
            Op::Convert { to: to.clone(), dest: dest.clone() },
            &format!("Converting to {to}…"),
            Some(Box::new(move |ui, _| {
                let (t, p, f) = (ui.target.clone(), dest.to_string_lossy().to_string(), to.clone());
                ui.app.vm.edit(&ui.app, "The disk now uses the converted file", move |r| domxml::set_disk_file(r, &t, &p, &f));
            })),
        );
    });
    d.present(Some(&ui.app.window));
}

fn backup_dialog(ui: &Rc<Ui>) {
    if !need_off(ui, "a copy of a running disk isn't consistent") {
        return;
    }
    let fd = gtk::FileDialog::builder().title("Back up to which folder?").modal(true).build();
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let nas = home.join("mnt/storage");
    fd.set_initial_folder(Some(&gio::File::for_path(if nas.is_dir() { nas } else { home })));
    let ui2 = ui.clone();
    fd.select_folder(Some(&ui.app.window), gio::Cancellable::NONE, move |res| {
        let Ok(folder) = res else { return };
        let Some(dir) = folder.path() else { return };
        let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect::<String>();
        let dest = dir.join(format!("{}-{}-{}.qcow2", clean(&ui2.vm), clean(&ui2.target), now_stamp()));
        let d = ui2.dialog(&format!("Back up {}?", ui2.target), &format!("Copies the whole disk to\n{}", dest.display()), "Back up", false);
        let compress = adw::SwitchRow::builder().title("Compress").subtitle("Smaller file, slower copy").active(false).build();
        let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
        list.append(&compress);
        d.set_extra_child(Some(&list));
        let ui3 = ui2.clone();
        d.connect_response(None, move |_, r| {
            if r == "go" {
                ui3.go(Op::Backup { dest: dest.clone(), compress: compress.is_active() }, "Backing up…", None);
            }
        });
        d.present(Some(&ui2.app.window));
    });
}

/// Initialize (`format` false) or Format: pick the options, then type the
/// disk's name to unlock the button.
fn erase_dialog(ui: &Rc<Ui>, format: bool) {
    if !need_off(ui, "this erases the disk") {
        return;
    }
    if vdisk::mounted(&ui.dir).is_some() {
        return ui.show("Unmount it first.", true);
    }
    let what = if format { "Format" } else { "Initialize" };
    let d = ui.dialog(
        &format!("{what} {}?", ui.target),
        &format!(
            "{}\n\nEverything on {} is lost.",
            if format { "Makes one partition over the whole disk and puts a file system on it." } else { "Gives the disk a new, empty partition table." },
            ui.img.path
        ),
        what,
        true,
    );
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let fs = adw::ComboRow::builder().title("File system").model(&gtk::StringList::new(&vdisk::FORMATS.iter().map(|f| f.1).collect::<Vec<_>>())).build();
    let label = adw::EntryRow::builder().title("Label (optional)").build();
    let table = adw::ComboRow::builder().title("Partition table").model(&gtk::StringList::new(&["GPT (modern, UEFI)", "MBR (old BIOS guests)"])).build();
    if format {
        list.append(&fs);
        list.append(&label);
    }
    list.append(&table);
    let snap = ui.snap_switch();
    if let Some(s) = &snap {
        list.append(s);
    }
    let confirm = adw::EntryRow::builder().title(format!("Type {} to confirm", ui.target)).build();
    list.append(&confirm);
    d.set_extra_child(Some(&list));
    d.set_response_enabled("go", false);
    {
        let (d, target) = (d.clone(), ui.target.clone());
        confirm.connect_changed(move |e| d.set_response_enabled("go", e.text() == target));
    }
    let ui2 = ui.clone();
    d.connect_response(None, move |_, r| {
        if r != "go" {
            return;
        }
        let gpt = table.selected() == 0;
        let op = if format {
            let f = vdisk::FORMATS.get(fs.selected() as usize).map(|f| f.0).unwrap_or("ext4").to_string();
            Op::Format { label: vdisk::clean_label(&label.text(), &f), fs: f, gpt }
        } else {
            Op::Initialize { gpt }
        };
        let why = if format { "format" } else { "initialize" };
        ui2.snap_then(snap.as_ref().is_some_and(|s| s.is_active()), why, move |ui| {
            ui.go(op, if why == "format" { "Formatting…" } else { "Writing a new partition table…" }, Some(Box::new(|ui, _| ui.load_info())));
        });
    });
    d.present(Some(&ui.app.window));
}
