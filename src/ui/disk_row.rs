//! A disk on the Devices tab: click it to open its tools. Mount it on this
//! PC (in ~/mnt/virtual), check and repair its file systems, give it a new
//! partition table, or format it. The work runs off the main thread;
//! anything that writes needs the VM shut off, and erasing needs you to
//! type the disk's name.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::App;
use super::nic_row::{mark_header, plain};
use crate::backend::VmState;
use crate::domxml::Disk;
use crate::vdisk::{self, Img, Op};

fn pill(label: &str, tip: &str, destructive: bool) -> gtk::Button {
    let b = gtk::Button::builder().label(label).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["pill", "small"]).build();
    if destructive {
        b.add_css_class("destructive-action");
    }
    b
}

/// "~/mnt/virtual/x" for people.
fn short(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().to_string();
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() && s.starts_with(&h) => format!("~{}", &s[h.len()..]),
        _ => s,
    }
}

struct Ui {
    app: Rc<App>,
    img: Img,
    target: String,
    dir: std::path::PathBuf,
    row: adw::ExpanderRow,
    mount_row: adw::ActionRow,
    mount: gtk::Button,
    open: gtk::Button,
    buttons: Vec<gtk::Button>,
    spinner: gtk::Spinner,
    result: gtk::Label,
    result_row: adw::PreferencesRow,
    base_subtitle: String,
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
                self.mount_row.set_subtitle(&glib::markup_escape_text(&format!(
                    "Open its files on this PC, in {} ({} while the VM runs)",
                    short(&self.dir),
                    "read-only"
                )));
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

    /// Run `op` in the background; `what` says what's happening meanwhile.
    fn go(self: &Rc<Self>, op: Op, what: &str) {
        if op.writes() && !self.vm_off() {
            self.show("Shut the VM down first: this changes the disk, and the VM may be using it.", true);
            return;
        }
        self.busy(true);
        let root = vdisk::needs_root(&self.img, &op);
        self.show(&format!("{what}{}", if root { " (asking for your password: the image belongs to root)" } else { "" }), false);
        let (img, me) = (self.img.clone(), self.clone());
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || vdisk::run(&img, &op, &|_| {})).await.unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
            me.busy(false);
            match r {
                Ok(t) => me.show(&t, false),
                Err(e) => me.show(&format!("{e:#}"), true),
            }
            me.refresh();
        });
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

pub fn build(app: &Rc<App>, d: &Disk, remove: gtk::Button, io: &super::graph::Graph) -> adw::ExpanderRow {
    let base_subtitle = format!(
        "{}\n{} · {}",
        if d.source.is_empty() { "Empty" } else { &d.source },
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

    // only image files and host block devices can be opened here
    let usable = matches!(d.kind.as_str(), "file" | "block") && !d.source.is_empty();
    let local = app.uri().contains(":///") || app.uri().starts_with("test:");
    let why_not = if !local {
        Some("Disk tools work on this PC's VMs only (not over SSH)")
    } else if !usable {
        Some("Disk tools work on image files and host disks (not network or pool volumes)")
    } else if !vdisk::have("guestfish") {
        Some(vdisk::NEEDS)
    } else {
        None
    };
    if let Some(w) = why_not {
        let r = adw::ActionRow::builder().title("Disk tools").subtitle(w).subtitle_selectable(true).build();
        plain(&r);
        row.add_row(&r);
        if !(usable && local) {
            add_graph(&row, io);
            return row;
        }
    }

    let dir = vdisk::mount_dir(&app.vm.name(), &d.target);
    let mount_row = adw::ActionRow::builder().title("Mount on this PC").build();
    let open = pill("Open folder", "Open it in your file manager", false);
    let mount = pill("Mount", "Mount it on this PC (read-write while the VM is off)", false);
    mount_row.add_suffix(&open);
    mount_row.add_suffix(&mount);
    plain(&mount_row);
    row.add_row(&mount_row);

    let check_row = adw::ActionRow::builder()
        .title("Check and repair")
        .subtitle("Check reads only. Fix FS repairs the image and its file systems (VM off; a snapshot first is wise)")
        .build();
    let check = pill("Check", "Look for errors without changing anything", false);
    let fix = pill("Fix FS", "Repair the file systems (VM off)", false);
    check_row.add_suffix(&check);
    check_row.add_suffix(&fix);
    plain(&check_row);
    row.add_row(&check_row);

    let erase_row = adw::ActionRow::builder()
        .title("Erase")
        .subtitle("Initialize gives it a new empty partition table, Format one partition with a file system. Everything on it is lost (VM off)")
        .build();
    let init = pill("Initialize", "New empty partition table (erases the disk)", true);
    let format = pill("Format", "One partition over the whole disk with a file system (erases the disk)", true);
    erase_row.add_suffix(&init);
    erase_row.add_suffix(&format);
    plain(&erase_row);
    row.add_row(&erase_row);

    let result = gtk::Label::builder().xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).css_classes(["monospace", "caption"]).margin_start(12).margin_end(12).margin_top(10).margin_bottom(10).build();
    let result_row = adw::PreferencesRow::builder().child(&result).activatable(false).visible(false).build();
    plain(&result_row);
    row.add_row(&result_row);

    let buttons = vec![mount.clone(), check.clone(), fix.clone(), init.clone(), format.clone()];
    if why_not.is_some() {
        for b in &buttons {
            b.set_sensitive(false);
        }
        open.set_visible(false);
        add_graph(&row, io);
        return row;
    }
    add_graph(&row, io);

    let ui = Rc::new(Ui {
        app: app.clone(),
        img: Img { path: d.source.clone(), format: d.format.clone() },
        target: d.target.clone(),
        dir,
        row: row.clone(),
        mount_row,
        mount: mount.clone(),
        open: open.clone(),
        buttons,
        spinner,
        result,
        result_row,
        base_subtitle,
    });
    ui.refresh();

    {
        let ui = ui.clone();
        mount.connect_clicked(move |_| {
            if vdisk::mounted(&ui.dir).is_some() {
                ui.go(Op::Unmount { dir: ui.dir.clone() }, "Unmounting… (waits for writes to finish)");
            } else {
                let rw = ui.vm_off();
                ui.go(Op::Mount { dir: ui.dir.clone(), rw }, if rw { "Mounting read-write… (starts a small helper VM, a few seconds)" } else { "The VM is running, so mounting read-only…" });
            }
        });
    }
    {
        let ui = ui.clone();
        open.connect_clicked(move |_| {
            let uri = gio::File::for_path(&ui.dir).uri();
            if let Err(e) = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>) {
                ui.show(&format!("Can't open the folder: {e}"), true);
            }
        });
    }
    {
        let ui = ui.clone();
        check.connect_clicked(move |_| ui.go(Op::Check, "Checking… (reads only; big disks take a while)"));
    }
    {
        let ui = ui.clone();
        fix.connect_clicked(move |_| {
            if !ui.vm_off() {
                return ui.show("Shut the VM down first: Fix FS changes the disk.", true);
            }
            let d = adw::AlertDialog::new(
                Some(&format!("Fix the file systems on {}?", ui.target)),
                Some("Repairs the image file and every file system on it (ext2/3/4, XFS, FAT; NTFS gets its basic fixes, then run chkdsk in Windows). Take a snapshot first if the data matters."),
            );
            d.add_response("cancel", "Cancel");
            d.add_response("go", "Fix FS");
            d.set_response_appearance("go", adw::ResponseAppearance::Suggested);
            d.set_close_response("cancel");
            let ui2 = ui.clone();
            d.connect_response(None, move |_, r| {
                if r == "go" {
                    ui2.go(Op::Fix, "Repairing…");
                }
            });
            d.present(Some(&ui.app.window));
        });
    }
    {
        let ui = ui.clone();
        init.connect_clicked(move |_| erase_dialog(&ui, false));
    }
    {
        let ui = ui.clone();
        format.connect_clicked(move |_| erase_dialog(&ui, true));
    }
    row
}

/// Initialize (`format` false) or Format: pick the options, then type the
/// disk's name to unlock the button.
fn erase_dialog(ui: &Rc<Ui>, format: bool) {
    if !ui.vm_off() {
        return ui.show("Shut the VM down first: this erases the disk.", true);
    }
    if vdisk::mounted(&ui.dir).is_some() {
        return ui.show("Unmount it first.", true);
    }
    let what = if format { "Format" } else { "Initialize" };
    let d = adw::AlertDialog::new(
        Some(&format!("{what} {}?", ui.target)),
        Some(&format!(
            "{}\n\nEverything on {} is lost, and this can't be undone (unless you take a snapshot first).",
            if format { "Makes one partition over the whole disk and puts a file system on it." } else { "Gives the disk a new, empty partition table." },
            ui.img.path
        )),
    );
    let bx = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
    let list = gtk::ListBox::builder().css_classes(["boxed-list"]).selection_mode(gtk::SelectionMode::None).build();
    let fs = adw::ComboRow::builder().title("File system").model(&gtk::StringList::new(&vdisk::FORMATS.iter().map(|f| f.1).collect::<Vec<_>>())).build();
    let label = adw::EntryRow::builder().title("Label (optional)").build();
    let table = adw::ComboRow::builder().title("Partition table").model(&gtk::StringList::new(&["GPT (modern, UEFI)", "MBR (old BIOS guests)"])).build();
    if format {
        list.append(&fs);
        list.append(&label);
    }
    list.append(&table);
    let confirm = adw::EntryRow::builder().title(&format!("Type {} to confirm", ui.target)).build();
    list.append(&confirm);
    bx.append(&list);
    d.set_extra_child(Some(&bx));
    d.add_response("cancel", "Cancel");
    d.add_response("go", what);
    d.set_response_appearance("go", adw::ResponseAppearance::Destructive);
    d.set_response_enabled("go", false);
    d.set_close_response("cancel");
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
        ui2.go(op, if format { "Formatting…" } else { "Writing a new partition table…" });
    });
    d.present(Some(&ui.app.window));
}
