//! A Proxmox guest (VM or LXC container) with the same header and tabs as a
//! local VM. Live numbers come from the 2-second /cluster/resources refresh
//! (see `App::refresh`), so every guest keeps a little history; the config,
//! IPs and snapshots are read when it's opened or its state changes.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::App;
use super::pve_devices as devices;
use super::pve_snapshots as snaps;
use super::graph::{self, Graph, Scale};
use crate::backend::VmState;
use crate::hoststats::Ring;
use crate::pve::{self, Guest, Kind, Power, Pve};
use crate::pve_guest::{self, GuestDetails};

#[derive(Default)]
struct Hist {
    cpu: Ring,
    mem: Ring,
    net_in: Ring,
    net_out: Ring,
    disk_r: Ring,
    disk_w: Ring,
    last: Option<(std::time::Instant, u64, u64, u64, u64)>,
}

/// The same tabs as a local VM: Info (the server), Overview, Hardware,
/// Devices, Snapshots, Stats and Config (the guest's config file).
pub struct PvePage {
    pub root: adw::ToolbarView,
    stack: adw::ViewStack,
    actions: gio::SimpleActionGroup,
    title: adw::WindowTitle,
    pill: gtk::Label,
    start_btn: gtk::Button,
    console_btn: gtk::Button,
    pub info: Rc<super::info::InfoView>,

    ov_page: adw::PreferencesPage,
    ov_state: adw::ActionRow,
    ov_cpu: adw::ActionRow,
    cpu_bar: gtk::LevelBar,
    ov_mem: adw::ActionRow,
    ov_ip: adw::ActionRow,
    ov_groups: RefCell<Vec<adw::PreferencesGroup>>,
    ov_text: Rc<RefCell<String>>,
    hw: Hw,
    dev_page: adw::PreferencesPage,
    dev_groups: RefCell<Vec<adw::PreferencesGroup>>,
    snap_page: adw::PreferencesPage,
    pub(super) bk: super::pve_backups::BkView,
    snap_groups: RefCell<Vec<adw::PreferencesGroup>>,
    cpu: Graph,
    mem: Graph,
    net: Graph,
    disk: Graph,
    conf_view: gtk::TextView,

    hist: RefCell<HashMap<u32, Hist>>,
    /// the guest on show (VMID)
    pub(super) current: RefCell<Option<u32>>,
    /// its config etc. were loaded for this (VMID, state)
    loaded: RefCell<Option<(u32, VmState)>>,
    pub(super) details: RefCell<Option<GuestDetails>>,
    wired: std::cell::Cell<bool>,
    app: RefCell<std::rc::Weak<App>>,
    /// per-drive I/O graphs of the guest on show (slot → graph, read, write)
    drive_io: RefCell<HashMap<String, (Graph, Ring, Ring)>>,
    /// last counters: (VMID, when, slot → (read, written))
    drive_last: RefCell<Option<(u32, std::time::Instant, HashMap<String, (u64, u64)>)>>,
    io_busy: std::cell::Cell<bool>,
    /// the guest the drive graphs are for
    drive_for: std::cell::Cell<u32>,
}

fn page() -> adw::PreferencesPage {
    let p = adw::PreferencesPage::new();
    super::info::widen(p.upcast_ref(), 900);
    p
}

/// Sections as groups of property rows (like the local Overview).
fn put_sections(page: &adw::PreferencesPage, groups: &RefCell<Vec<adw::PreferencesGroup>>, sections: &[crate::hostinfo::Section]) {
    for g in groups.borrow_mut().drain(..) {
        page.remove(&g);
    }
    for s in sections {
        let g = adw::PreferencesGroup::builder().title(glib::markup_escape_text(&s.title)).build();
        for r in &s.rows {
            let mut sub = glib::markup_escape_text(&r.value).to_string();
            if !r.note.is_empty() {
                sub.push_str(&format!("\n<small>{}</small>", glib::markup_escape_text(&r.note)));
            }
            let row = adw::ActionRow::builder().title(glib::markup_escape_text(&r.label)).subtitle(sub).subtitle_selectable(true).build();
            row.add_css_class("property");
            g.add(&row);
        }
        page.add(&g);
        groups.borrow_mut().push(g);
    }
    super::icons::decorate(page.upcast_ref());
}

fn dev_row(icon: gtk::Image, title: &str, sub: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(title).as_str())
        .subtitle(glib::markup_escape_text(sub).as_str())
        .subtitle_selectable(true)
        .build();
    row.add_prefix(&icon);
    row.add_css_class("has-ico");
    row
}

impl PvePage {
    pub fn new() -> PvePage {
        let stack = adw::ViewStack::new();

        // header: the same buttons as a local VM
        let pill = gtk::Label::builder().css_classes(["pill", "state-off"]).valign(gtk::Align::Center).build();
        let start_btn = gtk::Button::builder().icon_name("media-playback-start-symbolic").tooltip_text("Start").action_name("pve.start").build();
        let stop_btn = gtk::Button::builder().icon_name("system-shutdown-symbolic").tooltip_text("Shut down").action_name("pve.shutdown").build();
        let menu = gio::Menu::new();
        menu.append(Some("Reboot"), Some("pve.reboot"));
        menu.append(Some("Suspend"), Some("pve.suspend"));
        let hard = gio::Menu::new();
        hard.append(Some("Reset (hard)"), Some("pve.reset"));
        hard.append(Some("Force off"), Some("pve.stop"));
        menu.append_section(None, &hard);
        let power_btn = gtk::MenuButton::builder().icon_name("pan-down-symbolic").menu_model(&menu).tooltip_text("More power options").build();
        let power_box = gtk::Box::builder().css_classes(["linked"]).build();
        power_box.append(&stop_btn);
        power_box.append(&power_btn);
        let console_btn = gtk::Button::builder().icon_name("video-display-symbolic").tooltip_text("Open console").action_name("pve.console").build();
        let title = adw::WindowTitle::new("", "");
        let header = adw::HeaderBar::new();
        header.set_title_widget(Some(&title));
        header.pack_start(&start_btn);
        header.pack_start(&power_box);
        header.pack_start(&pill);
        header.pack_end(&console_btn);
        let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).halign(gtk::Align::Center).build();
        let tabs_bar = gtk::Box::builder().css_classes(["tabs-bar"]).build();
        tabs_bar.append(&gtk::ScrolledWindow::builder()
            .child(&switcher)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build());

        // Info: the server it runs on
        let info = super::info::InfoView::new(Some("The Proxmox server this guest runs on"));
        stack.add_titled_with_icon(&info.root, Some("info"), "Info", "computer-symbolic");

        // Overview
        let ov_state = adw::ActionRow::builder().title("State").build();
        let cpu_bar = gtk::LevelBar::builder().min_value(0.0).max_value(100.0).width_request(160).valign(gtk::Align::Center).build();
        let ov_cpu = adw::ActionRow::builder().title("CPU usage").build();
        ov_cpu.add_suffix(&cpu_bar);
        let ov_mem = adw::ActionRow::builder().title("Memory").build();
        let ov_ip = adw::ActionRow::builder().title("IP address").subtitle_selectable(true).build();
        let g_status = adw::PreferencesGroup::builder().title("Status").build();
        for r in [&ov_state, &ov_cpu, &ov_mem, &ov_ip] {
            r.add_css_class("property");
            g_status.add(r);
        }
        let ov_text: Rc<RefCell<String>> = Rc::default();
        let ov_copy = gtk::Button::builder().icon_name("edit-copy-symbolic").tooltip_text("Copy everything about this guest as text").css_classes(["flat"]).build();
        {
            let t = ov_text.clone();
            ov_copy.connect_clicked(move |b| {
                b.clipboard().set_text(&t.borrow());
                if let Some(o) = b.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
                    o.add_toast(adw::Toast::new("Details copied"));
                }
            });
        }
        g_status.set_header_suffix(Some(&ov_copy));
        let ov_page = page();
        ov_page.add(&g_status);
        stack.add_titled_with_icon(&ov_page, Some("overview"), "Overview", "dialog-information-symbolic");

        let hw = Hw::new();
        stack.add_titled_with_icon(&hw.root, Some("hardware"), "Hardware", "preferences-system-symbolic");
        let dev_page = page();
        stack.add_titled_with_icon(&dev_page, Some("devices"), "Devices", "drive-harddisk-symbolic");
        let snap_page = page();
        stack.add_titled_with_icon(&snap_page, Some("snapshots"), "Snapshots", "camera-photo-symbolic");
        let bk = super::pve_backups::BkView::new();
        stack.add_titled_with_icon(&bk.page, Some("backups"), "Backups", "document-save-symbolic");

        // Stats
        let cpu = Graph::new("CPU", "processor-symbolic", Scale::Fixed(100.0));
        let mem = Graph::new("Memory", "memory-symbolic", Scale::Auto { min: 64.0 * 1024.0 * 1024.0 });
        let net = Graph::new("Network", "network-transmit-receive-symbolic", Scale::Auto { min: 64.0 * 1024.0 });
        let disk = Graph::new("Disk I/O", "drive-harddisk-symbolic", Scale::Auto { min: 1024.0 * 1024.0 });
        let flow = gtk::FlowBox::builder().selection_mode(gtk::SelectionMode::None).homogeneous(true).min_children_per_line(1).max_children_per_line(2).column_spacing(12).row_spacing(12).build();
        for g in [&cpu, &mem, &net, &disk] {
            g.root.set_width_request(280);
            flow.insert(&g.root, -1);
        }
        let mut c = flow.first_child();
        while let Some(w) = c {
            w.set_focusable(false);
            c = w.next_sibling();
        }
        let stats_page = page();
        let sg = adw::PreferencesGroup::builder().title("Live").description("From Proxmox, every 2 seconds · while ViRSHadmin is open").build();
        sg.add(&flow);
        stats_page.add(&sg);
        stack.add_titled_with_icon(&stats_page, Some("stats"), "Stats", "power-profile-balanced-symbolic");

        // Config: the file itself
        let conf_view = gtk::TextView::builder().monospace(true).editable(false).css_classes(["xml-view"]).wrap_mode(gtk::WrapMode::None).build();
        let conf_bar = gtk::ActionBar::new();
        conf_bar.pack_start(&gtk::Label::builder().label("The guest's Proxmox config file (/etc/pve/…), read-only here").css_classes(["dim-label"]).build());
        let conf_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        conf_box.append(&gtk::ScrolledWindow::builder().child(&conf_view).vexpand(true).build());
        conf_box.append(&conf_bar);
        stack.add_titled_with_icon(&conf_box, Some("config"), "Config", "text-x-generic-symbolic");

        let root = adw::ToolbarView::new();
        root.add_top_bar(&header);
        root.add_top_bar(&tabs_bar);
        root.set_content(Some(&stack));
        stack.set_visible_child_name("overview");
        let actions = gio::SimpleActionGroup::new();
        root.insert_action_group("pve", Some(&actions));

        PvePage {
            root,
            stack,
            actions,
            title,
            pill,
            start_btn,
            console_btn,
            info,
            ov_page,
            ov_state,
            ov_cpu,
            cpu_bar,
            ov_mem,
            ov_ip,
            ov_groups: RefCell::default(),
            ov_text,
            hw,
            dev_page,
            dev_groups: RefCell::default(),
            snap_page,
            bk,
            snap_groups: RefCell::default(),
            cpu,
            mem,
            net,
            disk,
            conf_view,
            hist: RefCell::default(),
            current: RefCell::default(),
            loaded: RefCell::default(),
            details: RefCell::default(),
            wired: std::cell::Cell::new(false),
            app: RefCell::default(),
            drive_io: RefCell::default(),
            drive_last: RefCell::default(),
            io_busy: std::cell::Cell::new(false),
            drive_for: std::cell::Cell::new(0),
        }
    }

    /// The power / console actions act on whichever guest is on show.
    fn wire(&self, app: &Rc<App>) {
        if self.wired.replace(true) {
            return;
        }
        *self.app.borrow_mut() = Rc::downgrade(app);
        let acts: [(&str, Option<Power>); 8] = [
            ("start", Some(Power::Start)),
            ("resume", Some(Power::Resume)),
            ("shutdown", Some(Power::Shutdown)),
            ("reboot", Some(Power::Reboot)),
            ("suspend", Some(Power::Suspend)),
            ("reset", Some(Power::Reset)),
            ("stop", Some(Power::Stop)),
            ("console", None),
        ];
        {
            let w = Rc::downgrade(app);
            self.hw.apply.connect_clicked(move |_| {
                if let Some(app) = w.upgrade() {
                    apply_hardware(&app);
                }
            });
            let w = Rc::downgrade(app);
            self.hw.revert.connect_clicked(move |_| {
                if let Some(app) = w.upgrade() {
                    let page = &app.pve_page;
                    let d = page.details.borrow().clone();
                    let id = *page.current.borrow();
                    let g = id.and_then(|id| app.pve_guests.borrow().iter().find(|g| g.vmid == id).cloned());
                    if let (Some(d), Some(g)) = (d, g) {
                        page.hw.fill(&g, &d);
                    }
                }
            });
        }
        for (name, p) in acts {
            let a = gio::SimpleAction::new(name, None);
            let w = Rc::downgrade(app);
            a.connect_activate(move |_, _| {
                let Some(app) = w.upgrade() else { return };
                let id = *app.pve_page.current.borrow();
                let Some(g) = id.and_then(|id| app.pve_guests.borrow().iter().find(|g| g.vmid == id).cloned()) else { return };
                match p {
                    Some(p) => power(&app, &g, p),
                    None => console(&app, &g),
                }
            });
            self.actions.add_action(&a);
        }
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
                // the counters are totals since start: rates from the change
                let rate = |now_v: u64, old: u64, dt: f64| if now_v >= old { (now_v - old) as f64 / dt } else { 0.0 };
                match h.last {
                    Some((t, i, o, r, w)) => {
                        let dt = now.duration_since(t).as_secs_f64().max(0.5);
                        h.net_in.push(rate(g.netin, i, dt));
                        h.net_out.push(rate(g.netout, o, dt));
                        h.disk_r.push(rate(g.diskread, r, dt));
                        h.disk_w.push(rate(g.diskwrite, w, dt));
                    }
                    None => {
                        for r in [&mut h.net_in, &mut h.net_out, &mut h.disk_r, &mut h.disk_w] {
                            r.push(0.0);
                        }
                    }
                }
                h.last = Some((now, g.netin, g.netout, g.diskread, g.diskwrite));
            }
        }
        let cur = *self.current.borrow();
        if let Some(g) = cur.and_then(|id| guests.iter().find(|g| g.vmid == id)) {
            self.show(app, g);
        }
    }

    pub fn open(&self, app: &Rc<App>, vmid: u32) {
        self.wire(app);
        *self.current.borrow_mut() = Some(vmid);
        *self.loaded.borrow_mut() = None;
        *self.details.borrow_mut() = None;
        let g = app.pve_guests.borrow().iter().find(|g| g.vmid == vmid).cloned();
        if let Some(g) = g {
            self.show(app, &g);
        }
    }

    fn show(&self, app: &Rc<App>, g: &Guest) {
        let b = crate::hostinfo::bytes;
        let name = if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() };
        self.title.set_title(&name);
        self.title.set_subtitle(&format!("{} {} on {}", g.kind.long(), g.vmid, g.node));
        let running = g.state == VmState::Running;
        let label = if g.template { "Template" } else { g.state.label() };
        self.pill.set_label(label);
        self.pill.set_css_classes(&["pill", g.state.css()]);
        self.ov_state.set_subtitle(&format!(
            "{label}{}{}",
            if running { format!(" for {}", pve::uptime(g.uptime)) } else { String::new() },
            if g.lock.is_empty() { String::new() } else { format!(" · locked ({})", g.lock) }
        ));
        self.cpu_bar.set_value(if running { g.cpu * 100.0 } else { 0.0 });
        self.ov_cpu.set_subtitle(&if running { format!("{:.1}% of {} cores", g.cpu * 100.0, g.cpus) } else { "—".into() });
        self.ov_mem.set_subtitle(&if running { format!("{} of {}", b(g.mem), b(g.maxmem)) } else { format!("{} allocated", b(g.maxmem)) });

        // the same actions as a local VM, enabled for this state
        let en = |n: &str, on: bool| {
            if let Some(a) = self.actions.lookup_action(n).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on && !g.template);
            }
        };
        let paused = g.state == VmState::Paused;
        let vm = g.kind == Kind::Vm;
        en("start", g.state == VmState::Off);
        en("resume", paused);
        en("shutdown", running);
        en("reboot", running);
        en("suspend", running && vm);
        en("reset", running && vm);
        en("stop", running || paused);
        en("console", running || paused);
        self.console_btn.set_tooltip_text(Some(if vm { "Open console (SPICE on qxl displays, else VNC through SSH)" } else { "Root shell in the container (pct enter)" }));
        self.console_btn.set_icon_name(if vm { "video-display-symbolic" } else { "utilities-terminal-symbolic" });
        if paused {
            self.start_btn.set_action_name(Some("pve.resume"));
            self.start_btn.set_tooltip_text(Some("Resume"));
        } else {
            self.start_btn.set_action_name(Some("pve.start"));
            self.start_btn.set_tooltip_text(Some("Start"));
        }

        if let Some(h) = self.hist.borrow().get(&g.vmid) {
            self.cpu.set(vec![("CPU", &h.cpu, graph::VIOLET, true)]);
            self.cpu.set_value(&if running { format!("{:.1}%", h.cpu.last()) } else { "—".into() }, &format!("of {} cores", g.cpus));
            self.mem.set(vec![("Used", &h.mem, graph::CYAN, true)]);
            self.mem.set_value(&if running { b(g.mem) } else { "—".into() }, &format!("of {}", b(g.maxmem)));
            self.net.set(vec![("In", &h.net_in, graph::GREEN, true), ("Out", &h.net_out, graph::AMBER, true)]);
            self.net.set_value(&if running { super::info::rate(h.net_in.last()) } else { "—".into() }, &if running { format!("in · {} out", super::info::rate(h.net_out.last())) } else { "while it runs".into() });
            self.disk.set(vec![("Read", &h.disk_r, graph::BLUE, true), ("Write", &h.disk_w, graph::PINK, true)]);
            self.disk.set_value(&if running { super::info::rate(h.disk_r.last()) } else { "—".into() }, &if running { format!("read · {} written", super::info::rate(h.disk_w.last())) } else { "while it runs".into() });
        }

        self.sample_drives(app, g);

        // config, IPs, snapshots: on opening and when the state changes
        let key = (g.vmid, g.state);
        if *self.loaded.borrow() != Some(key) {
            *self.loaded.borrow_mut() = Some(key);
            self.load(app, g.clone());
        }
    }

    /// The I/O graph of a drive, kept while the same guest is on show.
    fn drive_graph(&self, slot: &str) -> Graph {
        let mut m = self.drive_io.borrow_mut();
        m.entry(slot.to_string()).or_insert_with(|| (super::disk_row::io_graph(), Ring::default(), Ring::default())).0.clone()
    }

    pub(super) fn show_tab(&self, name: &str) {
        self.stack.set_visible_child_name(name);
    }

    /// Per-drive read / write rates while the Devices tab shows a running VM.
    fn sample_drives(&self, app: &Rc<App>, g: &Guest) {
        if g.kind != Kind::Vm || g.state != VmState::Running || self.stack.visible_child_name().as_deref() != Some("devices") || self.io_busy.get() {
            return;
        }
        let Some(p) = app.pve.borrow().clone() else { return };
        self.io_busy.set(true);
        let g2 = g.clone();
        let vmid = g.vmid;
        run(app, p, move |p| p.drive_io(&g2), move |app, r| {
            let page = &app.pve_page;
            page.io_busy.set(false);
            let Ok(now) = r else { return };
            let t = std::time::Instant::now();
            let prev = page.drive_last.borrow_mut().replace((vmid, t, now.clone()));
            let Some((id, t0, before)) = prev else { return };
            if id != vmid || page.drive_for.get() != vmid {
                return;
            }
            let dt = t.duration_since(t0).as_secs_f64().max(0.5);
            for (slot, (graph, rr, ww)) in page.drive_io.borrow_mut().iter_mut() {
                let (Some(a), Some(b)) = (before.get(slot), now.get(slot)) else { continue };
                let rd = b.0.saturating_sub(a.0) as f64 / dt;
                let wr = b.1.saturating_sub(a.1) as f64 / dt;
                rr.push(rd);
                ww.push(wr);
                graph.set(vec![("Read", rr, graph::BLUE, true), ("Write", ww, graph::PINK, true)]);
                graph.set_value(&super::info::rate(rd), &format!("read · {} written", super::info::rate(wr)));
            }
        });
    }

    /// Read the guest again (after a change).
    pub fn reload(&self, app: &Rc<App>) {
        let id = *self.current.borrow();
        if let Some(g) = id.and_then(|id| app.pve_guests.borrow().iter().find(|g| g.vmid == id).cloned()) {
            *self.loaded.borrow_mut() = Some((g.vmid, g.state));
            self.load(app, g);
        }
    }

    fn load(&self, app: &Rc<App>, g: Guest) {
        let Some(p) = app.pve.borrow().clone() else { return };
        super::pve_backups::load(app, &g);
        let g2 = g.clone();
        run(app, p, move |p| p.guest_details(&g2), move |app, r| {
            let page = &app.pve_page;
            if *page.current.borrow() != Some(g.vmid) {
                return;
            }
            match r {
                Ok(d) => page.fill(&g, d),
                Err(e) => app.error(&format!("Reading {} {}", g.kind.short(), g.vmid), &e),
            }
        });
    }

    fn fill(&self, g: &Guest, d: GuestDetails) {
        if self.drive_for.replace(g.vmid) != g.vmid {
            self.drive_io.borrow_mut().clear();
        }
        let c = &d.conf;
        let ct = g.kind == Kind::Ct;
        let running = g.state == VmState::Running;
        self.ov_ip.set_subtitle(&if !running { "—".into() } else if d.ips.is_empty() { d.ip_note.clone() } else { d.ips.join(", ") });

        // Overview
        let sections = pve_guest::overview(g, &d);
        put_sections(&self.ov_page, &self.ov_groups, &sections);
        *self.ov_text.borrow_mut() = crate::hostinfo::as_text(&sections);

        // Hardware: editable
        self.hw.fill(g, &d);

        // Devices
        for gr in self.dev_groups.borrow_mut().drain(..) {
            self.dev_page.remove(&gr);
        }
        let app_w = self.app.borrow().clone();
        // a button that runs `f(app)` when clicked
        let btn = |icon: &str, tip: &str, f: Rc<dyn Fn(&Rc<App>)>| {
            let b = gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build();
            let w = app_w.clone();
            b.connect_clicked(move |_| {
                if let Some(app) = w.upgrade() {
                    f(&app);
                }
            });
            b
        };
        let add_box = |items: Vec<gtk::Button>| {
            let bx = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            for b in items {
                bx.append(&b);
            }
            bx
        };
        let gd = adw::PreferencesGroup::builder().title(if ct { "Root disk and mount points" } else { "Disks and CD/DVD" }).build();
        let mut adds = Vec::new();
        if ct {
            adds.push(btn("list-add-symbolic", "Add a mount point", Rc::new(|app| devices::add_disk(app))));
        } else {
            adds.push(btn("media-optical-symbolic", "Add a CD/DVD drive", Rc::new(|app| devices::edit_cd(app, None))));
            adds.push(btn("list-add-symbolic", "Add a disk", Rc::new(|app| devices::add_disk(app))));
        }
        gd.set_header_suffix(Some(&add_box(adds)));
        let agent = {
            let a = c.get("agent");
            a.starts_with('1') || a.contains("enabled=1")
        };
        for k in &c.disks {
            let cd = k.cdrom;
            let (title, icon) = if cd {
                (format!("CD/DVD {}", k.slot), "media-optical-symbolic")
            } else {
                let what = match k.slot.trim_end_matches(|ch: char| ch.is_ascii_digit()) {
                    "efidisk" => "UEFI settings",
                    "tpmstate" => "TPM state",
                    "unused" => "Unused disk",
                    "rootfs" => "Root disk",
                    "mp" => "Mount point",
                    _ => "Disk",
                };
                (format!("{what} {}", k.slot), "drive-harddisk-symbolic")
            };
            let src = if cd { if k.volume == "cdrom" { "Host drive".into() } else { k.volume.clone() } } else { k.volume.clone() };
            let mut sub = vec![src];
            if k.size > 0 {
                sub.push(crate::hostinfo::bytes(k.size));
            }
            let o = crate::pve_info::opt_note(&k.opts);
            if !o.is_empty() {
                sub.push(o);
            }
            let slot = k.slot.clone();
            let real_disk = !cd && (pve_guest::device_key(&slot) || slot == "rootfs");
            if real_disk {
                if let Some(app) = app_w.upgrade() {
                    let edit = btn("document-edit-symbolic", "Change this disk", Rc::new(move |app| devices::edit_disk(app, &slot)));
                    let io = (!ct).then(|| self.drive_graph(&k.slot));
                    gd.add(&super::pve_drive::build(&app, g, k, &title, &sub.join("\n"), edit, io.as_ref(), agent));
                    continue;
                }
            }
            let row = dev_row(super::icons::header(icon), &title, &sub.join("\n"));
            if cd && pve_guest::device_key(&slot) {
                row.add_suffix(&btn("document-edit-symbolic", "Change the disc", Rc::new(move |app| devices::edit_cd(app, Some(slot.clone())))));
            }
            gd.add(&row);
        }
        let gn = adw::PreferencesGroup::builder().title("Network").build();
        gn.set_header_suffix(Some(&btn("list-add-symbolic", "Add a network card", Rc::new(|app| devices::edit_nic(app, None)))));
        for n in &c.nics {
            let mut sub = vec![format!("{} · bridge {}", n.model, if n.bridge.is_empty() { "—" } else { &n.bridge }), format!("MAC {}", n.mac)];
            if !n.ip.is_empty() {
                sub.push(format!("IP {}{}", n.ip, if n.gw.is_empty() { String::new() } else { format!(" · gateway {}", n.gw) }));
            }
            let mut flags = Vec::new();
            if !n.vlan.is_empty() {
                flags.push(format!("VLAN {}", n.vlan));
            }
            if n.firewall {
                flags.push("firewall".to_string());
            }
            if n.disconnected {
                flags.push("unplugged".to_string());
            }
            if !flags.is_empty() {
                sub.push(flags.join(" · "));
            }
            let row = dev_row(super::icons::header("network-wired-symbolic"), &if n.name.is_empty() { n.slot.clone() } else { format!("{} ({})", n.slot, n.name) }, &sub.join("\n"));
            let slot = n.slot.clone();
            row.add_suffix(&btn("document-edit-symbolic", "Change this network card", Rc::new(move |app| devices::edit_nic(app, Some(slot.clone())))));
            gn.add(&row);
        }
        if c.nics.is_empty() {
            gn.set_description(Some("No network card"));
        }
        let gp = adw::PreferencesGroup::builder()
            .title("Passthrough")
            .description(if c.passthrough.is_empty() { "None" } else { "Host devices handed to this guest" })
            .build();
        for (k, v) in &c.passthrough {
            let usb = k.starts_with("usb");
            gp.add(&dev_row(
                if usb { super::icons::chip("media-removable-symbolic", "orange") } else { super::icons::chip("insert-link-symbolic", "teal") },
                &pve_guest::pass_name(&d, k, v),
                &format!("{} · {v}", k),
            ));
        }
        for gr in [gd, gn, gp] {
            self.dev_page.add(&gr);
            self.dev_groups.borrow_mut().push(gr);
        }

        // Snapshots
        for gr in self.snap_groups.borrow_mut().drain(..) {
            self.snap_page.remove(&gr);
        }
        let gs = adw::PreferencesGroup::builder()
            .title("Snapshots")
            .description(if c.snaps.is_empty() { "No snapshots yet" } else { "Newer ones sit under the one they came from" })
            .build();
        gs.set_header_suffix(Some(&btn("camera-photo-symbolic", "Take a snapshot", Rc::new(|app| snaps::take(app)))));
        let current = c.get("parent");
        for (s, depth) in snaps::tree(c) {
            let mut sub = format!("{} · {}", snaps::when(s.time), if s.vmstate { "with RAM" } else { "disks only" });
            if !s.description.is_empty() {
                sub += &format!("\n{}", s.description);
            }
            let title = format!("{}{}", "    ".repeat(depth.min(8)), s.name);
            let row = dev_row(super::icons::header("camera-photo-symbolic"), &title, &sub);
            if s.name == current {
                row.add_suffix(&gtk::Label::builder().label("you are here").css_classes(["pill", "state-running"]).valign(gtk::Align::Center).build());
            }
            for (icon, tip, which) in [("edit-undo-symbolic", "Roll back to this snapshot", 0), ("document-edit-symbolic", "Change the description", 1), ("user-trash-symbolic", "Delete this snapshot", 2)] {
                let n = s.name.clone();
                row.add_suffix(&btn(icon, tip, Rc::new(move |app| match which {
                    0 => snaps::rollback(app, &n),
                    1 => snaps::describe(app, &n),
                    _ => snaps::delete(app, &n),
                })));
            }
            gs.add(&row);
        }
        self.snap_page.add(&gs);
        self.snap_groups.borrow_mut().push(gs);

        self.conf_view.buffer().set_text(&c.raw);
        super::icons::decorate(self.stack.upcast_ref());
        *self.details.borrow_mut() = Some(d);
    }
}

const CPU_TYPES: &[&str] = &["host", "x86-64-v2-AES", "x86-64-v3", "x86-64-v4", "kvm64", "qemu64", "max"];
const VGA_TYPES: &[&str] = &["std", "qxl", "virtio", "virtio-gl", "vmware", "cirrus", "serial0", "none"];

fn combo(title: &str) -> (adw::ComboRow, gtk::StringList) {
    let list = gtk::StringList::new(&[]);
    let row = adw::ComboRow::builder().title(title).model(&list).build();
    (row, list)
}

/// Pick `value` in a combo, adding it first if it's not one of `known`.
fn combo_fill(row: &adw::ComboRow, list: &gtk::StringList, known: &[String], labels: &dyn Fn(&str) -> String, value: &str) -> Vec<String> {
    let mut vals: Vec<String> = known.to_vec();
    if !vals.iter().any(|v| v == value) {
        vals.insert(0, value.to_string());
    }
    list.splice(0, list.n_items(), &vals.iter().map(|v| labels(v)).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    row.set_selected(vals.iter().position(|v| v == value).unwrap_or(0) as u32);
    vals
}

/// What the Hardware tab started from, to work out the changes.
#[derive(Clone, Default, PartialEq)]
struct HwBase {
    ct: bool,
    name: String,
    notes: String,
    notes_editable: bool,
    tags: String,
    onboot: bool,
    sockets: u32,
    cores: u32,
    cpu: String,
    mem_mib: u64,
    balloon: String,
    swap_mib: u64,
    boot: Vec<String>,
    legacy_boot: bool,
    vga: String,
    agent: String,
}

struct Hw {
    root: gtk::Box,
    banner: adw::Banner,
    name: adw::EntryRow,
    notes: adw::EntryRow,
    tags: adw::EntryRow,
    onboot: adw::SwitchRow,
    sockets: adw::SpinRow,
    cores: adw::SpinRow,
    cpu: (adw::ComboRow, gtk::StringList),
    mem: adw::SpinRow,
    balloon: adw::SwitchRow,
    swap: adw::SpinRow,
    fw: adw::ActionRow,
    machine: adw::ActionRow,
    boot: (adw::ComboRow, gtk::StringList),
    vga: (adw::ComboRow, gtk::StringList),
    agent: adw::SwitchRow,
    g_boot: adw::PreferencesGroup,
    g_disp: adw::PreferencesGroup,
    apply: gtk::Button,
    revert: gtk::Button,
    base: RefCell<Option<HwBase>>,
    cpu_vals: RefCell<Vec<String>>,
    boot_vals: RefCell<Vec<String>>,
    vga_vals: RefCell<Vec<String>>,
}

impl Hw {
    fn new() -> Hw {
        let name = adw::EntryRow::builder().title("Name").build();
        let notes = adw::EntryRow::builder().title("Notes (optional)").build();
        let tags = adw::EntryRow::builder().title("Tags (comma separated)").build();
        let onboot = adw::SwitchRow::builder().title("Start with the server").subtitle("Start at boot of the Proxmox server").build();
        let g_gen = adw::PreferencesGroup::builder().title("General").build();
        for r in [name.upcast_ref::<gtk::Widget>(), notes.upcast_ref(), tags.upcast_ref(), onboot.upcast_ref()] {
            g_gen.add(r);
        }
        let sockets = adw::SpinRow::with_range(1.0, 8.0, 1.0);
        sockets.set_title("Sockets");
        let cores = adw::SpinRow::with_range(1.0, 512.0, 1.0);
        cores.set_title("Cores per socket");
        let cpu = combo("CPU model");
        cpu.0.set_subtitle("host gives the VM the real CPU (fastest, but no live migration to other CPUs)");
        let mem = adw::SpinRow::with_range(0.125, 4096.0, 0.25);
        mem.set_digits(2);
        mem.set_title("Memory (GiB)");
        let balloon = adw::SwitchRow::builder().title("Ballooning").subtitle("Lets Proxmox take back RAM the guest doesn't use").build();
        let swap = adw::SpinRow::with_range(0.0, 512.0, 0.25);
        swap.set_digits(2);
        swap.set_title("Swap (GiB)");
        let g_cpu = adw::PreferencesGroup::builder().title("CPU and memory").build();
        for r in [sockets.upcast_ref::<gtk::Widget>(), cores.upcast_ref(), cpu.0.upcast_ref(), mem.upcast_ref(), balloon.upcast_ref(), swap.upcast_ref()] {
            g_cpu.add(r);
        }
        let fw = adw::ActionRow::builder().title("Firmware").build();
        let machine = adw::ActionRow::builder().title("Machine").build();
        for r in [&fw, &machine] {
            r.add_css_class("property");
        }
        let boot = combo("Boot from");
        let g_boot = adw::PreferencesGroup::builder().title("Boot").build();
        g_boot.add(&fw);
        g_boot.add(&machine);
        g_boot.add(&boot.0);
        let vga = combo("Display");
        let agent = adw::SwitchRow::builder().title("QEMU guest agent").subtitle("Clean shutdown and IP addresses (install qemu-guest-agent in the guest)").build();
        let g_disp = adw::PreferencesGroup::builder().title("Display and agent").build();
        g_disp.add(&vga.0);
        g_disp.add(&agent);

        let pp = page();
        pp.set_vexpand(true);
        for g in [&g_gen, &g_cpu, &g_boot, &g_disp] {
            pp.add(g);
        }
        let banner = adw::Banner::new("");
        let apply = gtk::Button::builder().label("Apply").css_classes(["suggested-action"]).build();
        let revert = gtk::Button::builder().label("Revert").build();
        let bar = gtk::ActionBar::new();
        bar.pack_start(&gtk::Label::builder().label("Saved to Proxmox when you press Apply").css_classes(["dim-label"]).build());
        bar.pack_end(&apply);
        bar.pack_end(&revert);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.append(&banner);
        root.append(&pp);
        root.append(&bar);
        Hw {
            root,
            banner,
            name,
            notes,
            tags,
            onboot,
            sockets,
            cores,
            cpu,
            mem,
            balloon,
            swap,
            fw,
            machine,
            boot,
            vga,
            agent,
            g_boot,
            g_disp,
            apply,
            revert,
            base: RefCell::default(),
            cpu_vals: RefCell::default(),
            boot_vals: RefCell::default(),
            vga_vals: RefCell::default(),
        }
    }

    fn fill(&self, g: &Guest, d: &GuestDetails) {
        let c = &d.conf;
        let ct = g.kind == Kind::Ct;
        let num = |k: &str, dflt: u64| c.get(k).parse::<u64>().unwrap_or(dflt);
        let boot_raw = c.get("boot");
        let legacy_boot = !boot_raw.is_empty() && !boot_raw.starts_with("order=");
        let mut boot: Vec<String> = boot_raw.strip_prefix("order=").map(|o| o.split(';').map(str::to_string).collect()).unwrap_or_default();
        if boot.is_empty() {
            boot = c.disks.iter().filter(|k| !k.slot.starts_with("efidisk") && !k.slot.starts_with("tpmstate") && !k.slot.starts_with("unused")).map(|k| k.slot.clone()).collect();
        }
        let b = HwBase {
            ct,
            name: c.get(if ct { "hostname" } else { "name" }).to_string(),
            notes: c.notes_raw.trim().to_string(),
            notes_editable: !c.notes_raw.trim().contains('\n') && !c.notes_raw.contains('<'),
            tags: c.get("tags").replace(';', ", "),
            onboot: c.get("onboot") == "1",
            sockets: num("sockets", 1) as u32,
            cores: num("cores", 1) as u32,
            cpu: c.get("cpu").to_string(),
            mem_mib: num("memory", 512),
            balloon: c.get("balloon").to_string(),
            swap_mib: num("swap", 512),
            boot,
            legacy_boot,
            vga: c.get("vga").to_string(),
            agent: c.get("agent").to_string(),
        };
        self.name.set_text(&b.name);
        self.name.set_title(if ct { "Host name" } else { "Name" });
        self.notes.set_text(if b.notes_editable { &b.notes } else { "" });
        self.notes.set_sensitive(b.notes_editable);
        self.notes.set_title(if b.notes_editable { "Notes (optional)" } else { "Notes: several lines or HTML, change them in the web UI" });
        self.tags.set_text(&b.tags);
        self.onboot.set_active(b.onboot);
        self.sockets.set_value(b.sockets as f64);
        self.cores.set_value(b.cores as f64);
        self.mem.set_value(b.mem_mib as f64 / 1024.0);
        self.balloon.set_active(b.balloon != "0");
        self.swap.set_value(b.swap_mib as f64 / 1024.0);
        for w in [self.sockets.upcast_ref::<gtk::Widget>(), self.cpu.0.upcast_ref(), self.balloon.upcast_ref()] {
            w.set_visible(!ct);
        }
        self.swap.set_visible(ct);
        self.cores.set_title(if ct { "Cores" } else { "Cores per socket" });
        self.g_boot.set_visible(!ct);
        self.g_disp.set_visible(!ct);
        let cpu_type = b.cpu.split(',').next().unwrap_or("").to_string();
        let known: Vec<String> = CPU_TYPES.iter().map(|x| x.to_string()).collect();
        *self.cpu_vals.borrow_mut() = combo_fill(&self.cpu.0, &self.cpu.1, &known, &|v| if v.is_empty() { "kvm64 (default)".into() } else { v.to_string() }, &cpu_type);
        let uefi = c.get("bios") == "ovmf";
        let sb = c.get("efidisk0").contains("pre-enrolled-keys=1");
        self.fw.set_subtitle(if uefi { if sb { "UEFI with Secure Boot keys · fixed after creation" } else { "UEFI · fixed after creation" } } else { "BIOS (SeaBIOS) · fixed after creation" });
        self.machine.set_subtitle(if c.get("machine").is_empty() { "i440fx (default)" } else { c.get("machine") });
        let devs: Vec<String> = {
            let mut v = b.boot.clone();
            for k in c.disks.iter().filter(|k| !k.slot.starts_with("efidisk") && !k.slot.starts_with("tpmstate") && !k.slot.starts_with("unused")) {
                if !v.contains(&k.slot) {
                    v.push(k.slot.clone());
                }
            }
            for n in &c.nics {
                if !v.contains(&n.slot) {
                    v.push(n.slot.clone());
                }
            }
            v
        };
        let label_of = |slot: &str| -> String {
            if let Some(k) = c.disks.iter().find(|k| k.slot == slot) {
                if k.cdrom {
                    format!("{slot} · CD/DVD {}", k.volume.rsplit('/').next().unwrap_or(""))
                } else {
                    format!("{slot} · disk {}", crate::hostinfo::bytes(k.size))
                }
            } else if slot.starts_with("net") {
                format!("{slot} · network (PXE)")
            } else {
                slot.to_string()
            }
        };
        let first = b.boot.first().cloned().unwrap_or_default();
        *self.boot_vals.borrow_mut() = combo_fill(&self.boot.0, &self.boot.1, &devs, &label_of, &first);
        self.boot.0.set_sensitive(!b.legacy_boot);
        self.boot.0.set_subtitle(if b.legacy_boot { "Old-style boot setting: change it in the web UI" } else { "The rest keep their order after it" });
        let vga_type = b.vga.split(',').next().unwrap_or("").to_string();
        let known: Vec<String> = VGA_TYPES.iter().map(|x| x.to_string()).collect();
        *self.vga_vals.borrow_mut() = combo_fill(&self.vga.0, &self.vga.1, &known, &|v| pve_guest::vga_label(v), if vga_type.is_empty() { "std" } else { &vga_type });
        self.agent.set_active(b.agent.starts_with('1') || b.agent.contains("enabled=1"));

        // what waits for a restart
        let running = g.state == VmState::Running;
        if !d.pending.is_empty() {
            self.banner.set_title(&format!("Saved, waiting for a restart of the guest: {}", d.pending.join(", ")));
            self.banner.set_revealed(true);
        } else if running {
            self.banner.set_title("It's running: Proxmox applies what it can now, the rest after a full shut down and start");
            self.banner.set_revealed(true);
        } else {
            self.banner.set_revealed(false);
        }
        *self.base.borrow_mut() = Some(b);
    }

    /// (key, old, new) for display, and the set / delete lists to send.
    fn changes(&self) -> (Vec<(String, String, String)>, Vec<(String, String)>, Vec<String>) {
        let Some(b) = self.base.borrow().clone() else { return Default::default() };
        let mut show = Vec::new();
        let mut set = Vec::new();
        let mut del = Vec::new();
        let mut put = |label: &str, key: &str, old: String, new: String, value: Option<String>| {
            if old != new {
                show.push((label.to_string(), old, new));
                match value {
                    Some(v) => set.push((key.to_string(), v)),
                    None => del.push(key.to_string()),
                }
            }
        };
        let name = self.name.text().trim().to_string();
        put(if b.ct { "Host name" } else { "Name" }, if b.ct { "hostname" } else { "name" }, b.name.clone(), name.clone(), Some(name));
        if b.notes_editable {
            let n = self.notes.text().trim().to_string();
            put("Notes", "description", b.notes.clone(), n.clone(), if n.is_empty() { None } else { Some(n) });
        }
        let tags: Vec<String> = self.tags.text().split([',', ';', ' ']).map(|t| t.trim().to_string()).filter(|t| !t.is_empty()).collect();
        let tags_s = tags.join(", ");
        put("Tags", "tags", b.tags.clone(), tags_s, if tags.is_empty() { None } else { Some(tags.join(";")) });
        let yn = |v: bool| if v { "Yes".to_string() } else { "No".to_string() };
        put("Start with the server", "onboot", yn(b.onboot), yn(self.onboot.is_active()), Some(if self.onboot.is_active() { "1" } else { "0" }.into()));
        let cores = self.cores.value() as u32;
        put("Cores", "cores", b.cores.to_string(), cores.to_string(), Some(cores.to_string()));
        let mem = (self.mem.value() * 1024.0).round() as u64;
        put("Memory", "memory", crate::hostinfo::bytes(b.mem_mib << 20), crate::hostinfo::bytes(mem << 20), Some(mem.to_string()));
        if b.ct {
            let sw = (self.swap.value() * 1024.0).round() as u64;
            put("Swap", "swap", crate::hostinfo::bytes(b.swap_mib << 20), crate::hostinfo::bytes(sw << 20), Some(sw.to_string()));
        } else {
            let so = self.sockets.value() as u32;
            put("Sockets", "sockets", b.sockets.to_string(), so.to_string(), Some(so.to_string()));
            let old_type = b.cpu.split(',').next().unwrap_or("").to_string();
            let new_type = self.cpu_vals.borrow().get(self.cpu.0.selected() as usize).cloned().unwrap_or_default();
            if new_type != old_type {
                // keep any flags after the type
                let rest = b.cpu.split_once(',').map(|x| format!(",{}", x.1)).unwrap_or_default();
                put("CPU model", "cpu", if old_type.is_empty() { "kvm64".into() } else { old_type }, new_type.clone(), Some(format!("{new_type}{rest}")));
            }
            let on = self.balloon.is_active();
            let was = b.balloon != "0";
            if on != was {
                put("Ballooning", "balloon", yn(was), yn(on), if on { None } else { Some("0".into()) });
            }
            if !b.legacy_boot {
                let first = self.boot_vals.borrow().get(self.boot.0.selected() as usize).cloned().unwrap_or_default();
                if b.boot.first() != Some(&first) && !first.is_empty() {
                    let mut order = vec![first.clone()];
                    order.extend(b.boot.iter().filter(|x| **x != first).cloned());
                    put("Boot order", "boot", b.boot.join(" → "), order.join(" → "), Some(format!("order={}", order.join(";"))));
                }
            }
            let old_vga = b.vga.split(',').next().unwrap_or("").to_string();
            let new_vga = self.vga_vals.borrow().get(self.vga.0.selected() as usize).cloned().unwrap_or_default();
            if new_vga != (if old_vga.is_empty() { "std".to_string() } else { old_vga.clone() }) {
                let rest = b.vga.split_once(',').map(|x| format!(",{}", x.1)).unwrap_or_default();
                put("Display", "vga", pve_guest::vga_label(&old_vga), pve_guest::vga_label(&new_vga), Some(format!("{new_vga}{rest}")));
            }
            let a_on = self.agent.is_active();
            let a_was = b.agent.starts_with('1') || b.agent.contains("enabled=1");
            if a_on != a_was {
                // keep the agent's other options
                let rest: Vec<&str> = b.agent.split(',').filter(|p| !p.is_empty() && *p != "0" && *p != "1" && !p.starts_with("enabled=")).collect();
                let v = if rest.is_empty() { if a_on { "1".to_string() } else { "0".to_string() } } else { format!("enabled={},{}", a_on as u8, rest.join(",")) };
                put("QEMU guest agent", "agent", yn(a_was), yn(a_on), Some(v));
            }
        }
        (show, set, del)
    }
}

/// Show what will change, ask, then send it to Proxmox.
fn apply_hardware(app: &Rc<App>) {
    let page = &app.pve_page;
    let id = *page.current.borrow();
    let Some(g) = id.and_then(|id| app.pve_guests.borrow().iter().find(|g| g.vmid == id).cloned()) else { return };
    let (show, set, del) = page.hw.changes();
    if show.is_empty() {
        app.toast("Nothing changed");
        return;
    }
    if set.iter().any(|(k, v)| (k == "name" || k == "hostname") && v.is_empty()) {
        app.toast("The name can't be empty");
        return;
    }
    let digest = page.details.borrow().as_ref().map(|d| d.digest.clone()).unwrap_or_default();
    let name = if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() };
    let body = show.iter().map(|(k, a, b)| format!("{k}: {} → {}", if a.is_empty() { "—" } else { a }, if b.is_empty() { "—" } else { b })).collect::<Vec<_>>().join("\n");
    let running = g.state == VmState::Running;
    let d = adw::AlertDialog::new(
        Some(&format!("Change {name} ({} {})?", g.kind.short(), g.vmid)),
        Some(&format!("{body}{}", if running { "\n\nIt's running: what can't change live waits until it's shut down and started again." } else { "" })),
    );
    d.add_response("cancel", "Cancel");
    d.add_response("go", "Apply");
    d.set_response_appearance("go", adw::ResponseAppearance::Suggested);
    d.set_close_response("cancel");
    let app2 = app.clone();
    d.connect_response(None, move |_, r| {
        if r != "go" {
            return;
        }
        let Some(p) = app2.pve.borrow().clone() else { return };
        let (g, set, del, digest, name) = (g.clone(), set.clone(), del.clone(), digest.clone(), name.clone());
        run(&app2, p, move |p| p.set_config(&g, &set, &del, &digest), move |app, r| match r {
            Ok(_) => {
                app.toast(&format!("{name}: saved to Proxmox"));
                app.refresh();
                app.pve_page.reload(app);
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let hint = if msg.contains("digest") { "\n\nSomeone changed it meanwhile (web UI?). It was read again: check and apply once more." } else { "" };
                app.error(&format!("Changing {name}"), &anyhow::anyhow!("{msg}{hint}"));
                app.pve_page.reload(app);
            }
        });
    });
    d.present(Some(&app.window));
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
