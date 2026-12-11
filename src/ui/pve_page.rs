//! A Proxmox guest (VM or LXC container): what it is, live CPU and memory,
//! and power buttons. Numbers come from the 2-second /cluster/resources
//! refresh (see `App::refresh`), so every guest keeps a little history.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::App;
use super::graph::{self, Graph, Scale};
use crate::backend::VmState;
use crate::hoststats::Ring;
use crate::pve::{self, Guest, Kind, Power, Pve};

#[derive(Default)]
struct Hist {
    cpu: Ring,
    mem: Ring,
    net_in: Ring,
    net_out: Ring,
    last: Option<(std::time::Instant, u64, u64)>,
}

pub struct PvePage {
    pub root: adw::ToolbarView,
    title: adw::WindowTitle,
    heading: gtk::Label,
    sub: gtk::Label,
    buttons: gtk::Box,
    rows: Vec<(&'static str, adw::ActionRow)>,
    cpu: Graph,
    mem: Graph,
    net: Graph,
    hist: RefCell<HashMap<u32, Hist>>,
    /// the guest on show (VMID)
    current: RefCell<Option<u32>>,
    /// the buttons are for this state, so they're only rebuilt when it changes
    shown: RefCell<Option<(u32, VmState, String)>>,
}

impl PvePage {
    pub fn new() -> PvePage {
        let title = adw::WindowTitle::new("", "");
        let root = adw::ToolbarView::new();
        root.add_top_bar(&adw::HeaderBar::builder().title_widget(&title).build());
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(18).margin_bottom(24).margin_start(12).margin_end(12).build();
        let heading = gtk::Label::builder().xalign(0.0).css_classes(["title-1"]).wrap(true).build();
        let sub = gtk::Label::builder().xalign(0.0).css_classes(["dim-label"]).wrap(true).build();
        let head = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
        head.append(&heading);
        head.append(&sub);
        content.append(&head);
        let buttons = gtk::Box::builder().spacing(8).build();
        content.append(&buttons);

        let group = adw::PreferencesGroup::builder().title("Details").build();
        let mut rows = Vec::new();
        for key in ["Status", "Node", "CPU", "Memory", "Disk", "Uptime", "Network", "Disk I/O", "Tags", "Lock"] {
            let r = adw::ActionRow::builder().title(key).subtitle_selectable(true).build();
            r.add_css_class("property");
            group.add(&r);
            rows.push((key, r));
        }
        content.append(&group);

        let cpu = Graph::new("CPU", "processor-symbolic", Scale::Fixed(100.0));
        let mem = Graph::new("Memory", "memory-symbolic", Scale::Auto { min: 64.0 * 1024.0 * 1024.0 });
        let net = Graph::new("Network", "network-transmit-receive-symbolic", Scale::Auto { min: 64.0 * 1024.0 });
        for g in [&cpu, &mem, &net] {
            g.set_chart_height(120);
            content.append(&g.root);
        }
        let page = adw::PreferencesPage::new();
        let g = adw::PreferencesGroup::new();
        g.add(&content);
        page.add(&g);
        super::info::widen(page.upcast_ref(), 900);
        root.set_content(Some(&page));
        PvePage { root, title, heading, sub, buttons, rows, cpu, mem, net, hist: RefCell::default(), current: RefCell::default(), shown: RefCell::default() }
    }

    fn row(&self, key: &str) -> &adw::ActionRow {
        &self.rows.iter().find(|r| r.0 == key).expect("row").1
    }

    /// New numbers for every guest (history), then redraw the one on show.
    pub fn push(&self, app: &Rc<App>, guests: &[Guest]) {
        let now = std::time::Instant::now();
        {
            let mut hist = self.hist.borrow_mut();
            hist.retain(|id, _| guests.iter().any(|g| g.vmid == *id));
            for g in guests {
                let h = hist.entry(g.vmid).or_default();
                h.cpu.push(if g.state == VmState::Running { g.cpu * 100.0 } else { 0.0 });
                h.mem.push(g.mem as f64);
                // netin/netout are totals since start: rates from the change
                let (rin, rout) = match h.last {
                    Some((t, i, o)) if g.netin >= i && g.netout >= o => {
                        let dt = now.duration_since(t).as_secs_f64().max(0.5);
                        ((g.netin - i) as f64 / dt, (g.netout - o) as f64 / dt)
                    }
                    _ => (0.0, 0.0),
                };
                h.net_in.push(rin);
                h.net_out.push(rout);
                h.last = Some((now, g.netin, g.netout));
            }
        }
        let cur = *self.current.borrow();
        if let Some(g) = cur.and_then(|id| guests.iter().find(|g| g.vmid == id)) {
            self.show(app, g);
        }
    }

    pub fn open(&self, app: &Rc<App>, vmid: u32) {
        *self.current.borrow_mut() = Some(vmid);
        *self.shown.borrow_mut() = None;
        let g = app.pve_guests.borrow().iter().find(|g| g.vmid == vmid).cloned();
        if let Some(g) = g {
            self.show(app, &g);
        }
    }

    fn show(&self, app: &Rc<App>, g: &Guest) {
        let b = crate::hostinfo::bytes;
        let name = if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() };
        self.title.set_title(&name);
        self.title.set_subtitle(&format!("{} {} on {}", g.kind.short(), g.vmid, g.node));
        self.heading.set_label(&name);
        self.sub.set_label(&format!(
            "{} {} · {}{}",
            g.kind.long(),
            g.vmid,
            if g.template { "template".to_string() } else { g.state.label().to_string() },
            if g.state == VmState::Running { format!(" for {}", pve::uptime(g.uptime)) } else { String::new() }
        ));
        let running = g.state == VmState::Running;
        let set = |k: &str, v: String| {
            let r = self.row(k);
            r.set_visible(!v.is_empty());
            r.set_subtitle(&glib::markup_escape_text(&v));
        };
        set("Status", format!("{} (Proxmox: {})", g.state.label(), g.status));
        set("Node", g.node.clone());
        set("CPU", format!("{} core{}{}", g.cpus, if g.cpus == 1 { "" } else { "s" }, if running { format!(" · {:.1}% used", g.cpu * 100.0) } else { String::new() }));
        set("Memory", if running { format!("{} of {}", b(g.mem), b(g.maxmem)) } else { b(g.maxmem) });
        set(
            "Disk",
            match (g.kind, g.disk) {
                (Kind::Ct, d) if d > 0 => format!("{} used of {}", b(d), b(g.maxdisk)),
                _ if g.maxdisk > 0 => format!("{} boot disk", b(g.maxdisk)),
                _ => String::new(),
            },
        );
        set("Uptime", if running { pve::uptime(g.uptime) } else { String::new() });
        set("Network", if running { format!("{} in · {} out since start", b(g.netin), b(g.netout)) } else { String::new() });
        set("Disk I/O", if running && (g.diskread + g.diskwrite) > 0 { format!("{} read · {} written since start", b(g.diskread), b(g.diskwrite)) } else { String::new() });
        set("Tags", g.tags.replace(';', ", "));
        set("Lock", if g.lock.is_empty() { String::new() } else { format!("{} (Proxmox is busy with it)", g.lock) });

        if let Some(h) = self.hist.borrow().get(&g.vmid) {
            self.cpu.set(vec![("CPU", &h.cpu, graph::VIOLET, true)]);
            self.cpu.set_value(&if running { format!("{:.1}%", h.cpu.last()) } else { "—".into() }, &format!("of {} cores", g.cpus));
            self.mem.set(vec![("Used", &h.mem, graph::CYAN, true)]);
            self.mem.set_value(&if running { b(g.mem) } else { "—".into() }, &format!("of {}", b(g.maxmem)));
            self.net.set(vec![("In", &h.net_in, graph::GREEN, true), ("Out", &h.net_out, graph::AMBER, true)]);
            self.net.set_value(&if running { format!("{}/s", b(h.net_in.last() as u64)) } else { "—".into() }, &if running { format!("in · {}/s out", b(h.net_out.last() as u64)) } else { "while it runs".into() });
        }

        // power buttons, rebuilt only when the state changes
        let key = (g.vmid, g.state, g.lock.clone());
        if self.shown.borrow().as_ref() == Some(&key) {
            return;
        }
        *self.shown.borrow_mut() = Some(key);
        while let Some(c) = self.buttons.first_child() {
            self.buttons.remove(&c);
        }
        if g.template {
            self.buttons.append(&gtk::Label::builder().label("Templates don't run: clone it in Proxmox").css_classes(["dim-label"]).build());
            return;
        }
        let acts: &[Power] = match g.state {
            VmState::Running if g.kind == Kind::Vm => &[Power::Shutdown, Power::Reboot, Power::Suspend, Power::Reset, Power::Stop],
            VmState::Running => &[Power::Shutdown, Power::Reboot, Power::Stop],
            VmState::Paused => &[Power::Resume, Power::Stop],
            VmState::Off => &[Power::Start],
            _ => &[Power::Start, Power::Stop],
        };
        if matches!(g.state, VmState::Running | VmState::Paused) {
            let (label, tip) = match g.kind {
                Kind::Vm => ("Console", "Open its screen in remote-viewer (SPICE on qxl displays, else VNC through SSH)"),
                Kind::Ct => ("Shell", "A root shell inside the container (pct enter), in a terminal window"),
            };
            let btn = gtk::Button::builder().label(label).tooltip_text(tip).css_classes(["pill"]).build();
            let (app, g) = (app.clone(), g.clone());
            btn.connect_clicked(move |_| console(&app, &g));
            self.buttons.append(&btn);
            self.buttons.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        }
        for &p in acts {
            let btn = gtk::Button::builder().label(p.label()).css_classes(["pill"]).build();
            match p {
                Power::Start | Power::Resume => btn.add_css_class("suggested-action"),
                Power::Stop | Power::Reset => btn.add_css_class("destructive-action"),
                _ => {}
            }
            let (app, g) = (app.clone(), g.clone());
            btn.connect_clicked(move |_| power(&app, &g, p));
            self.buttons.append(&btn);
        }
    }
}

/// Open the guest's screen (VMs) or a shell in it (containers).
fn console(app: &Rc<App>, g: &Guest) {
    let Some(p) = app.pve.borrow().clone() else { return };
    let name = if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() };
    let title = format!("{name} ({} {})", g.kind.short(), g.vmid);
    let g = g.clone();
    app.toast(&format!("Opening {name}…"));
    run(app, p, move |p| {
        match p.console(&g)? {
            pve::Console::Viewer(vv) => pve::open_viewer(&vv),
            pve::Console::Terminal(cmd) => pve::open_terminal(&cmd, &title),
        }
    }, move |app, r| {
        if let Err(e) = r {
            app.error(&format!("Console for {name}"), &e);
        }
    });
}

/// Ask first (except for Start / Resume), then send it to Proxmox.
fn power(app: &Rc<App>, g: &Guest, p: Power) {
    let name = if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() };
    if matches!(p, Power::Start | Power::Resume) {
        return send(app, g.clone(), p);
    }
    let body = match p {
        Power::Shutdown => "Asks the guest to shut down, like pressing its power button (needs the QEMU guest agent or ACPI in a VM).",
        Power::Reboot => "Asks the guest to restart.",
        Power::Suspend => "Freezes the VM where it is; Resume carries on.",
        Power::Reset => "Restarts the VM at once, like the reset button. Unsaved work in it is lost.",
        Power::Stop => "Cuts the power at once. Unsaved work in it is lost, and its file systems may need a check.",
        _ => "",
    };
    let d = adw::AlertDialog::new(Some(&format!("{} {name} ({} {})?", p.label(), g.kind.short(), g.vmid)), Some(body));
    d.add_response("cancel", "Cancel");
    d.add_response("go", p.label());
    d.set_response_appearance("go", if matches!(p, Power::Stop | Power::Reset) { adw::ResponseAppearance::Destructive } else { adw::ResponseAppearance::Suggested });
    d.set_close_response("cancel");
    let (app2, g) = (app.clone(), g.clone());
    d.connect_response(None, move |_, r| {
        if r == "go" {
            send(&app2, g.clone(), p);
        }
    });
    d.present(Some(&app.window));
}

fn send(app: &Rc<App>, g: Guest, p: Power) {
    let Some(pve) = app.pve.borrow().clone() else { return };
    let name = if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() };
    run(app, pve, move |x| x.power(&g, p), move |app, r| match r {
        Ok(_) => {
            app.toast(&format!("{}: {} sent to Proxmox", name, p.label()));
            app.refresh();
        }
        Err(e) => app.error(&format!("{} {name}", p.label()), &e),
    });
}

/// Run `f` against the Proxmox connection on a worker thread.
pub fn run<T: Send + 'static>(app: &Rc<App>, pve: Arc<Pve>, f: impl FnOnce(&Pve) -> anyhow::Result<T> + Send + 'static, done: impl FnOnce(&Rc<App>, anyhow::Result<T>) + 'static) {
    let generation = app.generation.get();
    let app = app.clone();
    glib::spawn_future_local(async move {
        let r = gio::spawn_blocking(move || f(&pve)).await.unwrap_or_else(|_| Err(anyhow::anyhow!("worker thread panicked")));
        if app.generation.get() == generation {
            done(&app, r);
        }
    });
}
