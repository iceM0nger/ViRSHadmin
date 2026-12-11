//! The Proxmox server's own page: what it is, live graphs (CPU with I/O
//! wait, memory, network, disk I/O, temperatures, power), the guests using
//! it most, storage, disks with SMART health and wear, and the network setup.
//! Live counters come every 2 s while the page is on show; the slower facts
//! every few minutes.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::time::Instant;

use adw::prelude::*;
use gtk::glib;

use super::graph::{self, Graph, Scale};
use super::info::rate;
use crate::backend::VmState;
use crate::hoststats::Ring;
use crate::pve::{self, Guest, NodeDetails, NodeLive};

#[derive(Default)]
struct Rings {
    cpu: Ring,
    wait: Ring,
    mem: Ring,
    swap: Ring,
    net_in: Ring,
    net_out: Ring,
    disk_r: Ring,
    disk_w: Ring,
    power: Ring,
    temps: Vec<(String, Ring)>,
}

pub struct PveHost {
    pub root: adw::PreferencesPage,
    title: gtk::Label,
    sub: gtk::Label,
    facts: gtk::Label,
    cpu: Graph,
    mem: Graph,
    net: Graph,
    disk: Graph,
    temp: Graph,
    power: Graph,
    guests: adw::PreferencesGroup,
    guest_rows: RefCell<Vec<adw::ActionRow>>,
    storage: adw::PreferencesGroup,
    disks: adw::PreferencesGroup,
    ifaces: adw::PreferencesGroup,
    /// live rate labels on disk / interface rows, by name
    disk_rates: RefCell<HashMap<String, gtk::Label>>,
    iface_rates: RefCell<HashMap<String, gtk::Label>>,
    rings: RefCell<Rings>,
    prev: RefCell<Option<(Instant, NodeLive)>>,
    pub details_at: Cell<Option<Instant>>,
    pub details_busy: Cell<bool>,
    details: RefCell<Option<NodeDetails>>,
}

fn group(title: &str, desc: &str) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder().title(title).description(desc).build()
}

fn clear(g: &adw::PreferencesGroup, rows: impl IntoIterator<Item = gtk::Widget>) {
    for r in rows {
        g.remove(&r);
    }
}

impl PveHost {
    pub fn new() -> PveHost {
        let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(24).build();
        let head = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
        let title = gtk::Label::builder().xalign(0.0).css_classes(["title-1"]).build();
        let sub = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label"]).build();
        let facts = gtk::Label::builder().xalign(0.0).wrap(true).selectable(true).use_markup(true).build();
        head.append(&title);
        head.append(&sub);
        head.append(&facts);
        content.append(&head);

        let cpu = Graph::new("CPU", "processor-symbolic", Scale::Fixed(100.0));
        let mem = Graph::new("Memory", "memory-symbolic", Scale::Fixed(100.0));
        let net = Graph::new("Network", "network-transmit-receive-symbolic", Scale::Auto { min: 128.0 * 1024.0 });
        let disk = Graph::new("Disk I/O", "drive-harddisk-symbolic", Scale::Auto { min: 1024.0 * 1024.0 });
        let temp = Graph::new("Temperatures", "temperature-symbolic", Scale::Range { span: 20.0 });
        let power = Graph::new("CPU power", "battery-full-charging-symbolic", Scale::Auto { min: 50.0 });
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(12)
            .row_spacing(12)
            .build();
        for g in [&cpu, &mem, &net, &disk, &temp, &power] {
            g.root.set_width_request(280);
            flow.insert(&g.root, -1);
        }
        let mut c = flow.first_child();
        while let Some(w) = c {
            w.set_focusable(false);
            c = w.next_sibling();
        }
        temp.root.set_visible(false);
        power.root.set_visible(false);
        content.append(&flow);

        let root = adw::PreferencesPage::new();
        let top = adw::PreferencesGroup::new();
        top.add(&content);
        root.add(&top);
        let guests = group("Busiest guests", "Running VMs and containers, by CPU");
        let storage = group("Storage", "");
        let disks = group("Disks", "SMART health and how much life SSDs have left");
        let ifaces = group("Network", "");
        for g in [&guests, &storage, &disks, &ifaces] {
            root.add(g);
        }
        super::info::widen(root.upcast_ref(), 1100);
        PveHost {
            root,
            title,
            sub,
            facts,
            cpu,
            mem,
            net,
            disk,
            temp,
            power,
            guests,
            guest_rows: RefCell::default(),
            storage,
            disks,
            ifaces,
            disk_rates: RefCell::default(),
            iface_rates: RefCell::default(),
            rings: RefCell::default(),
            prev: RefCell::default(),
            details_at: Cell::new(None),
            details_busy: Cell::new(false),
            details: RefCell::default(),
        }
    }

    /// A new server: forget the old one's numbers.
    pub fn reset(&self, version: &str) {
        *self.rings.borrow_mut() = Rings::default();
        *self.prev.borrow_mut() = None;
        *self.details.borrow_mut() = None;
        self.details_at.set(None);
        self.title.set_label("Proxmox VE");
        self.sub.set_label(version);
        self.facts.set_label("Reading the server…");
    }

    /// The header line from the cluster view (node CPU / RAM / uptime).
    pub fn set_cluster(&self, c: &pve::Cluster) {
        let b = crate::hostinfo::bytes;
        let (vms, cts) = (c.guests.iter().filter(|g| g.kind == pve::Kind::Vm).count(), c.guests.iter().filter(|g| g.kind == pve::Kind::Ct).count());
        let running = c.guests.iter().filter(|g| g.state == VmState::Running).count();
        if let Some(n) = c.nodes.first() {
            self.title.set_label(&n.name);
            if self.details.borrow().is_none() {
                self.facts.set_markup(&glib::markup_escape_text(&format!("{} threads · {} RAM · up {}", n.cpus, b(n.maxmem), pve::uptime(n.uptime))));
            }
        }
        let d = self.details.borrow();
        let version = d.as_ref().map(|d| d.version.clone()).unwrap_or_default();
        self.sub.set_label(&format!(
            "{}{vms} VMs and {cts} containers, {running} running{}",
            if version.is_empty() { String::new() } else { format!("{version} · ") },
            d.as_ref().and_then(|d| d.updates).filter(|u| *u > 0).map(|u| format!(" · {u} updates waiting")).unwrap_or_default()
        ));
        drop(d);
        self.set_guests(&c.guests);
    }

    fn set_guests(&self, guests: &[Guest]) {
        let b = crate::hostinfo::bytes;
        let mut run: Vec<&Guest> = guests.iter().filter(|g| g.state == VmState::Running).collect();
        run.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
        run.truncate(8);
        let mut rows = self.guest_rows.borrow_mut();
        while rows.len() > run.len() {
            if let Some(r) = rows.pop() {
                self.guests.remove(&r);
            }
        }
        while rows.len() < run.len() {
            let r = adw::ActionRow::new();
            r.add_suffix(&gtk::Label::builder().css_classes(["numeric"]).build());
            self.guests.add(&r);
            rows.push(r);
        }
        for (r, g) in rows.iter().zip(&run) {
            r.set_title(&glib::markup_escape_text(&format!("{} · {} {}", g.name, g.kind.short(), g.vmid)));
            r.set_subtitle(&glib::markup_escape_text(&format!("{} cores · {} of {} RAM · up {}", g.cpus, b(g.mem), b(g.maxmem), pve::uptime(g.uptime))));
            if let Some(l) = suffix_label(r) {
                l.set_label(&format!("{:.1}%", g.cpu * 100.0));
            }
        }
        self.guests.set_visible(!run.is_empty());
    }

    /// Counters every 2 s: rates from the previous read, into the graphs.
    pub fn push_live(&self, l: NodeLive) {
        let now = Instant::now();
        let prev = self.prev.borrow_mut().replace((now, l.clone()));
        let Some((t0, p)) = prev else { return };
        let dt = now.duration_since(t0).as_secs_f64().max(0.5);
        let d = |a: u64, b: u64| a.saturating_sub(b) as f64;
        let mut r = self.rings.borrow_mut();

        // CPU and I/O wait, % of all threads
        let total = d(l.cpu_total, p.cpu_total).max(1.0);
        let busy = (100.0 * (1.0 - d(l.cpu_idle, p.cpu_idle) / total)).clamp(0.0, 100.0);
        let wait = (100.0 * d(l.cpu_wait, p.cpu_wait) / total).clamp(0.0, 100.0);
        r.cpu.push(busy);
        r.wait.push(wait);
        self.cpu.set(vec![("Busy", &r.cpu, graph::VIOLET, true), ("I/O wait", &r.wait, graph::AMBER, false)]);
        self.cpu.set_value(&format!("{busy:.0}%"), &format!("load {:.2} {:.2} {:.2}", l.load[0], l.load[1], l.load[2]));
        let det = self.details.borrow();
        if let Some(dd) = det.as_ref() {
            self.cpu.set_stats(&glib::markup_escape_text(&format!("{} · {} cores / {} threads · {:.0} MHz now · I/O wait {wait:.1}%", dd.cpu_model, dd.cores, dd.threads, dd.mhz)));
        }

        // memory and swap, % of each
        let b = crate::hostinfo::bytes;
        let used = l.mem_total.saturating_sub(l.mem_avail);
        let mem_pct = 100.0 * used as f64 / l.mem_total.max(1) as f64;
        let swap_used = l.swap_total.saturating_sub(l.swap_free);
        let swap_pct = if l.swap_total > 0 { 100.0 * swap_used as f64 / l.swap_total as f64 } else { 0.0 };
        r.mem.push(mem_pct);
        r.swap.push(swap_pct);
        self.mem.set(vec![("RAM", &r.mem, graph::CYAN, true), ("Swap", &r.swap, graph::PINK, false)]);
        self.mem.set_value(&b(used), &format!("of {} ({mem_pct:.0}%)", b(l.mem_total)));
        let ksm = det.as_ref().map(|d| d.ksm_shared).filter(|k| *k > 0).map(|k| format!(" · KSM shares {}", b(k))).unwrap_or_default();
        self.mem.set_stats(&glib::markup_escape_text(&format!("Swap {} of {}{ksm}", b(swap_used), b(l.swap_total))));
        drop(det);

        // network: the bridges (or physical NICs)
        let any_bridge = l.net.iter().any(|n| n.0.starts_with("vmbr"));
        let (mut rx, mut tx) = (0.0, 0.0);
        let mut per_if: HashMap<&str, (f64, f64)> = HashMap::new();
        for (name, i, o) in &l.net {
            if let Some((_, pi, po)) = p.net.iter().find(|x| &x.0 == name) {
                let (ri, ro) = (d(*i, *pi) / dt, d(*o, *po) / dt);
                per_if.insert(name, (ri, ro));
                if pve::uplink(name, any_bridge) {
                    rx += ri;
                    tx += ro;
                }
            }
        }
        r.net_in.push(rx);
        r.net_out.push(tx);
        self.net.set(vec![("In", &r.net_in, graph::GREEN, true), ("Out", &r.net_out, graph::AMBER, true)]);
        self.net.set_value(&rate(rx), &format!("in · {} out", rate(tx)));
        for (name, l) in self.iface_rates.borrow().iter() {
            l.set_label(&per_if.get(name.as_str()).map(|(i, o)| format!("↓ {}  ↑ {}", rate(*i), rate(*o))).unwrap_or_default());
        }

        // disks
        let (mut rd, mut wr) = (0.0, 0.0);
        let rates = self.disk_rates.borrow();
        for (name, r0, w0, busy_ms) in &l.disks {
            if let Some((_, pr, pw, pb)) = p.disks.iter().find(|x| &x.0 == name) {
                let (a, bb) = (d(*r0, *pr) / dt, d(*w0, *pw) / dt);
                rd += a;
                wr += bb;
                if let Some(lbl) = rates.get(&format!("/dev/{name}")) {
                    let active = (d(*busy_ms, *pb) / (dt * 10.0)).clamp(0.0, 100.0);
                    lbl.set_label(&if a + bb > 0.0 { format!("R {}  W {}  · {active:.0}% busy", rate(a), rate(bb)) } else { "idle".into() });
                }
            }
        }
        drop(rates);
        r.disk_r.push(rd);
        r.disk_w.push(wr);
        self.disk.set(vec![("Read", &r.disk_r, graph::BLUE, true), ("Write", &r.disk_w, graph::PINK, true)]);
        self.disk.set_value(&rate(rd), &format!("read · {} written", rate(wr)));

        // temperatures: CPU, hottest NVMe, chipset, RAM
        let pick = |chips: &[&str], labels: &[&str]| -> Option<f64> {
            l.temps
                .iter()
                .filter(|(c, lb, _)| chips.contains(&c.as_str()) && (labels.is_empty() || labels.contains(&lb.as_str())))
                .map(|t| t.2)
                .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
        };
        let wanted: Vec<(&str, Option<f64>)> = vec![
            ("CPU", pick(&["k10temp", "coretemp", "zenpower"], &["Tctl", "Tdie", "Package id 0"])),
            ("NVMe", pick(&["nvme"], &["Composite"])),
            ("Chipset", pick(&["asusec", "nct6775", "nct6798", "it8686", "it8688"], &["Chipset", "PCH_CHIP_TEMP", "PCH"])),
            ("RAM", pick(&["jc42", "spd5118"], &[])),
        ];
        let have: Vec<(&str, f64)> = wanted.into_iter().filter_map(|(n, v)| v.map(|v| (n, v))).collect();
        if !have.is_empty() {
            for (n, v) in &have {
                match r.temps.iter_mut().find(|x| x.0 == *n) {
                    Some(x) => x.1.push(*v),
                    None => {
                        let mut ring = Ring::default();
                        ring.push(*v);
                        r.temps.push((n.to_string(), ring));
                    }
                }
            }
            let colors = [graph::ORANGE, graph::CYAN, graph::GREEN, graph::VIOLET];
            self.temp.set(r.temps.iter().zip(colors).map(|((n, ring), c)| (n.as_str(), ring, c, false)).collect());
            self.temp.set_value(&format!("{:.0} °C", have[0].1), &format!("{} · {}", have[0].0, have.iter().skip(1).map(|(n, v)| format!("{n} {v:.0} °C")).collect::<Vec<_>>().join(" · ")));
            self.temp.root.set_visible(true);
        }

        // CPU package power from the energy counter
        if let (Some(e1), Some(e0)) = (l.energy_uj, p.energy_uj) {
            if e1 >= e0 {
                let w = (e1 - e0) as f64 / 1e6 / dt;
                r.power.push(w);
                self.power.set(vec![("Package", &r.power, graph::ORANGE, true)]);
                self.power.set_value(&format!("{w:.0} W"), "CPU package");
                self.power.root.set_visible(true);
            }
        }
    }

    pub fn set_details(&self, d: NodeDetails) {
        let b = crate::hostinfo::bytes;
        self.facts.set_markup(&glib::markup_escape_text(&format!(
            "{} · {} cores / {} threads{} · {} · kernel {} · up {} · root disk {} of {}",
            d.cpu_model,
            d.cores,
            d.threads,
            if d.sockets > 1 { format!(" · {} sockets", d.sockets) } else { String::new() },
            d.boot,
            d.kernel,
            pve::uptime(d.uptime),
            b(d.rootfs.0),
            b(d.rootfs.1)
        )));

        // storage with a fill bar
        clear(&self.storage, children_rows(&self.storage));
        for s in &d.storage {
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&format!("{} · {}{}", s.name, s.kind, if s.shared { " · shared" } else { "" })).as_str())
                .subtitle(glib::markup_escape_text(&format!("{} of {} used · holds {}{}", b(s.used), b(s.total), s.content, if s.active { "" } else { " · not active" })).as_str())
                .build();
            let frac = if s.total > 0 { s.used as f64 / s.total as f64 } else { 0.0 };
            let bar = gtk::LevelBar::builder().min_value(0.0).max_value(1.0).value(frac).width_request(140).valign(gtk::Align::Center).build();
            row.add_suffix(&gtk::Label::builder().label(format!("{:.0}%", frac * 100.0)).css_classes(["numeric", "dim-label"]).build());
            row.add_suffix(&bar);
            self.storage.add(&row);
        }
        self.storage.set_visible(!d.storage.is_empty());

        // disks: health, wear, live rate
        clear(&self.disks, children_rows(&self.disks));
        let mut rates = HashMap::new();
        for k in &d.disks {
            let kind = match k.kind.as_str() {
                "nvme" => "NVMe SSD",
                "ssd" => "SSD",
                "hdd" => "HDD",
                _ => "Disk",
            };
            let wear = k.wearout.map(|w| format!(" · {w}% life left")).unwrap_or_default();
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&format!("{} · {}", k.dev, k.model)).as_str())
                .subtitle(glib::markup_escape_text(&format!("{kind} · {}{wear}{}", b(k.size), if k.used.is_empty() { String::new() } else { format!(" · {}", k.used) })).as_str())
                .build();
            let rate_lbl = gtk::Label::builder().css_classes(["caption", "dim-label", "numeric"]).build();
            row.add_suffix(&rate_lbl);
            rates.insert(k.dev.clone(), rate_lbl);
            let ok = k.health == "PASSED" || k.health == "OK";
            let h = gtk::Label::builder().label(if k.health.is_empty() { "?" } else { &k.health }).css_classes([if ok { "success" } else { "error" }, "caption-heading"]).build();
            row.add_suffix(&h);
            self.disks.add(&row);
        }
        *self.disk_rates.borrow_mut() = rates;
        self.disks.set_visible(!d.disks.is_empty());

        // network setup, live per-interface rates
        clear(&self.ifaces, children_rows(&self.ifaces));
        let mut rates = HashMap::new();
        for i in &d.ifaces {
            let mut sub = vec![if i.kind == "bridge" { "bridge".to_string() } else if i.kind == "eth" { "network port".into() } else { i.kind.clone() }];
            if !i.cidr.is_empty() {
                sub.push(i.cidr.clone());
            }
            if !i.gateway.is_empty() {
                sub.push(format!("gateway {}", i.gateway));
            }
            if !i.ports.is_empty() {
                sub.push(format!("ports {}", i.ports));
            }
            if !i.active {
                sub.push("not in use".into());
            }
            if !i.comment.is_empty() {
                sub.push(i.comment.clone());
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&i.name).as_str())
                .subtitle(glib::markup_escape_text(&sub.join(" · ")).as_str())
                .build();
            let lbl = gtk::Label::builder().css_classes(["caption", "dim-label", "numeric"]).build();
            row.add_suffix(&lbl);
            rates.insert(i.name.clone(), lbl);
            self.ifaces.add(&row);
        }
        *self.iface_rates.borrow_mut() = rates;
        self.ifaces.set_visible(!d.ifaces.is_empty());
        *self.details.borrow_mut() = Some(d);
    }
}

fn suffix_label(r: &adw::ActionRow) -> Option<gtk::Label> {
    // the one Label added as a suffix: walk down to it
    let mut stack = vec![r.clone().upcast::<gtk::Widget>()];
    while let Some(w) = stack.pop() {
        if let Ok(l) = w.clone().downcast::<gtk::Label>() {
            if l.has_css_class("numeric") {
                return Some(l);
            }
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            stack.push(x.clone());
            c = x.next_sibling();
        }
    }
    None
}

/// The rows a PreferencesGroup holds (to clear it).
fn children_rows(g: &adw::PreferencesGroup) -> Vec<gtk::Widget> {
    let mut out = Vec::new();
    let mut stack = vec![g.clone().upcast::<gtk::Widget>()];
    while let Some(w) = stack.pop() {
        if w.is::<adw::ActionRow>() {
            out.push(w);
            continue;
        }
        let mut c = w.first_child();
        while let Some(x) = c {
            stack.push(x.clone());
            c = x.next_sibling();
        }
    }
    out
}
