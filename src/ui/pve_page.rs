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
use super::graph::{self, Graph, Scale};
use crate::backend::VmState;
use crate::hoststats::Ring;
use crate::hostinfo::Section;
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
    hw_page: adw::PreferencesPage,
    hw_groups: RefCell<Vec<adw::PreferencesGroup>>,
    dev_page: adw::PreferencesPage,
    dev_groups: RefCell<Vec<adw::PreferencesGroup>>,
    snap_page: adw::PreferencesPage,
    snap_groups: RefCell<Vec<adw::PreferencesGroup>>,
    cpu: Graph,
    mem: Graph,
    net: Graph,
    disk: Graph,
    conf_view: gtk::TextView,

    hist: RefCell<HashMap<u32, Hist>>,
    /// the guest on show (VMID)
    current: RefCell<Option<u32>>,
    /// its config etc. were loaded for this (VMID, state)
    loaded: RefCell<Option<(u32, VmState)>>,
    details: RefCell<Option<GuestDetails>>,
    wired: std::cell::Cell<bool>,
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

        let hw_page = page();
        stack.add_titled_with_icon(&hw_page, Some("hardware"), "Hardware", "preferences-system-symbolic");
        let dev_page = page();
        stack.add_titled_with_icon(&dev_page, Some("devices"), "Devices", "drive-harddisk-symbolic");
        let snap_page = page();
        stack.add_titled_with_icon(&snap_page, Some("snapshots"), "Snapshots", "camera-photo-symbolic");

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
            hw_page,
            hw_groups: RefCell::default(),
            dev_page,
            dev_groups: RefCell::default(),
            snap_page,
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
        }
    }

    /// The power / console actions act on whichever guest is on show.
    fn wire(&self, app: &Rc<App>) {
        if self.wired.replace(true) {
            return;
        }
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

        // config, IPs, snapshots: on opening and when the state changes
        let key = (g.vmid, g.state);
        if *self.loaded.borrow() != Some(key) {
            *self.loaded.borrow_mut() = Some(key);
            self.load(app, g.clone());
        }
    }

    fn load(&self, app: &Rc<App>, g: Guest) {
        let Some(p) = app.pve.borrow().clone() else { return };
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
        let c = &d.conf;
        let ct = g.kind == Kind::Ct;
        let running = g.state == VmState::Running;
        self.ov_ip.set_subtitle(&if !running { "—".into() } else if d.ips.is_empty() { d.ip_note.clone() } else { d.ips.join(", ") });

        // Overview
        let sections = pve_guest::overview(g, &d);
        put_sections(&self.ov_page, &self.ov_groups, &sections);
        *self.ov_text.borrow_mut() = crate::hostinfo::as_text(&sections);

        // Hardware (read-only)
        let mut hw = Vec::new();
        let mut s = Section::new("General", "document-properties-symbolic");
        s.add("Name", if ct { c.get("hostname") } else { c.get("name") });
        s.add("Notes", c.get("description"));
        s.add("Tags", c.get("tags").replace(';', ", "));
        s.add(if ct { "Operating system" } else { "Guest OS type" }, if ct { c.get("ostype").to_string() } else { pve_guest::os_label(c.get("ostype")).to_string() });
        s.add("Start at boot", if c.get("onboot") == "1" { "Yes" } else { "No" });
        hw.push(s);
        let mut s = Section::new("CPU and memory", "processor-symbolic");
        let cores: u32 = c.get("cores").parse().unwrap_or(1);
        let sockets: u32 = c.get("sockets").parse().unwrap_or(1);
        s.add_note("vCPUs", (cores * sockets).to_string(), format!("{sockets} socket{} × {cores} core{}", if sockets == 1 { "" } else { "s" }, if cores == 1 { "" } else { "s" }));
        if !ct {
            s.add("CPU model", if c.get("cpu").is_empty() { "kvm64 (default)".to_string() } else { c.get("cpu").replace(',', ", ") });
        }
        s.add("Memory", crate::hostinfo::bytes(c.get("memory").parse::<u64>().unwrap_or(0) << 20));
        if ct {
            s.add("Swap", crate::hostinfo::bytes(c.get("swap").parse::<u64>().unwrap_or(0) << 20));
        } else {
            s.add("Ballooning", match c.get("balloon") { "0" => "Off".to_string(), "" => "On".into(), v => format!("At least {}", crate::hostinfo::bytes(v.parse::<u64>().unwrap_or(0) << 20)) });
        }
        hw.push(s);
        if !ct {
            let mut s = Section::new("Boot", "drive-harddisk-system-symbolic");
            s.add("Firmware", if c.get("bios") == "ovmf" { "UEFI (OVMF) · fixed after creation" } else { "BIOS (SeaBIOS)" });
            s.add("Machine", if c.get("machine").is_empty() { "i440fx (default)" } else { c.get("machine") });
            s.add("Boot from", pve_guest::boot_order(c));
            hw.push(s);
            let mut s = Section::new("Display", "video-display-symbolic");
            s.add("Display", pve_guest::vga_label(c.get("vga")));
            s.add("Guest agent", if c.get("agent").starts_with('1') || c.get("agent").contains("enabled=1") { "On" } else { "Off" });
            hw.push(s);
        }
        let mut s = Section::new("Changing these", "dialog-information-symbolic");
        s.add_note("Read-only here for now", "Use the Proxmox web UI to change them", "ViRSHadmin shows Proxmox guests without touching them; editing comes later");
        hw.push(s);
        put_sections(&self.hw_page, &self.hw_groups, &hw);

        // Devices
        for gr in self.dev_groups.borrow_mut().drain(..) {
            self.dev_page.remove(&gr);
        }
        let gd = adw::PreferencesGroup::builder().title(if ct { "Root disk and mount points" } else { "Disks and CD/DVD" }).build();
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
            gd.add(&dev_row(super::icons::header(icon), &title, &sub.join("\n")));
        }
        let gn = adw::PreferencesGroup::builder().title("Network").build();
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
            gn.add(&dev_row(super::icons::header("network-wired-symbolic"), &if n.name.is_empty() { n.slot.clone() } else { format!("{} ({})", n.slot, n.name) }, &sub.join("\n")));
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
        let gs = adw::PreferencesGroup::builder().title("Snapshots").description(if c.snaps.is_empty() { "No snapshots yet" } else { "" }).build();
        let current = c.get("parent");
        for s in c.snaps.iter().rev() {
            let when = glib::DateTime::from_unix_local(s.time).and_then(|d| d.format("%Y-%m-%d %H:%M")).map(|g| g.to_string()).unwrap_or_default();
            let mut sub = format!("{when} · {}", if s.vmstate { "with RAM" } else { "disks only" });
            if !s.description.is_empty() {
                sub += &format!(" · {}", s.description);
            }
            let t = if s.name == current { format!("{} (current)", s.name) } else { s.name.clone() };
            gs.add(&dev_row(super::icons::header("camera-photo-symbolic"), &t, &sub));
        }
        self.snap_page.add(&gs);
        self.snap_groups.borrow_mut().push(gs);

        self.conf_view.buffer().set_text(&c.raw);
        super::icons::decorate(self.stack.upcast_ref());
        *self.details.borrow_mut() = Some(d);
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
