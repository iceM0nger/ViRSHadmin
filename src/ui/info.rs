//! Info view: host facts (see `hostinfo.rs`) as libadwaita groups.
//! Used twice: the first tab of a VM, and the page shown when no VM is picked.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::graph::{self, CoreGrid, Graph, IfaceList, Scale};
use crate::hostinfo::{self, Section};
use crate::hoststats::History;

pub struct InfoView {
    pub root: adw::PreferencesPage,
    groups: RefCell<Vec<adw::PreferencesGroup>>,
    text: RefCell<String>,
    copy_btn: gtk::Button,
    pub refresh_btn: gtk::Button,
    live: Live,
}

/// The "Live" graphs at the top of the Info view.
struct Live {
    group: adw::PreferencesGroup,
    cpu: Graph,
    cores: CoreGrid,
    mem: Graph,
    net: Graph,
    disk: Graph,
    temp: Graph,
    gpu: Graph,
    power: Graph,
    ifaces: IfaceList,
}

impl Live {
    fn new() -> Live {
        let group = adw::PreferencesGroup::builder()
            .title("Live")
            .description("This PC, updated every second · last 60 seconds")
            .visible(false)
            .build();
        let l = Live {
            cpu: Graph::new("Processor", "power-profile-performance-symbolic", Scale::Fixed(100.0)),
            cores: CoreGrid::new(),
            mem: Graph::new("Memory", "media-flash-symbolic", Scale::Fixed(100.0)),
            net: Graph::new("Network", "network-transmit-receive-symbolic", Scale::Auto { min: 64.0 * 1024.0 }),
            disk: Graph::new("Disks", "drive-harddisk-symbolic", Scale::Auto { min: 1024.0 * 1024.0 }),
            temp: Graph::new("Temperatures", "weather-clear-symbolic", Scale::Range { span: 20.0 }),
            gpu: Graph::new("Graphics", "video-display-symbolic", Scale::Fixed(100.0)),
            power: Graph::new("Power", "battery-full-charged-symbolic", Scale::Auto { min: 50.0 }),
            ifaces: IfaceList::new(),
            group,
        };
        // two cards per row when there's room, one when narrow
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(12)
            .row_spacing(12)
            .build();
        for w in [&l.cpu.root, &l.power.root, &l.mem.root, &l.temp.root, &l.net.root, &l.disk.root, &l.gpu.root] {
            w.set_width_request(280);
            flow.insert(w, -1);
        }
        // FlowBox children are focusable rows; the cards aren't clickable
        let mut c = flow.first_child();
        while let Some(w) = c {
            w.set_focusable(false);
            c = w.next_sibling();
        }
        let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        col.append(&l.cores.root);
        col.append(&flow);
        col.append(&l.ifaces.root);
        l.group.add(&col);
        l
    }

    fn update(&self, h: &History) {
        if !h.ready {
            return;
        }
        // processor
        let cpu_temp = h.temps.iter().find(|t| t.label == "CPU").map(|t| format!("{:.0} °C", t.hist.last()));
        let clocks: Vec<f64> = h.mhz.iter().copied().filter(|m| *m > 0.0).collect();
        let top = clocks.iter().copied().fold(0.0, f64::max);
        let detail = [
            Some(format!("{} threads", h.cores.len())),
            (top > 0.0).then(|| format!("up to {:.2} GHz", top / 1000.0)),
            cpu_temp,
        ];
        self.cpu.set_value(&format!("{:.0}%", h.cpu.last()), &detail.into_iter().flatten().collect::<Vec<_>>().join(" · "));
        self.cpu.set(vec![("CPU", &h.cpu, graph::VIOLET, true)]);

        // cores by CCD
        let groups: Vec<(String, Vec<usize>)> = if h.groups.len() > 1 {
            h.groups
                .iter()
                .enumerate()
                .map(|(i, g)| {
                    let temp = h.ccd_temp.get(i).map(|t| format!(" · {t:.0} °C")).unwrap_or_default();
                    let tag = if g.tag.is_empty() { String::new() } else { format!(" · {}", g.tag) };
                    (format!("<b>CCD {i}</b>{tag} · {} MiB L3{temp}", g.l3_kib / 1024), g.cpus.clone())
                })
                .collect()
        } else {
            vec![("<b>All cores</b>".into(), (0..h.cores.len()).collect())]
        };
        self.cores.set(&groups, &h.cores, &h.mhz);

        // memory
        self.mem.set_value(
            &format!("{:.0}%", h.mem.last()),
            &format!(
                "{} of {}{}",
                hostinfo::bytes(h.mem_used),
                hostinfo::bytes(h.mem_total),
                if h.swap_total > 0 { format!(" · swap {}", hostinfo::bytes(h.swap_used)) } else { String::new() }
            ),
        );
        let mut mem = vec![("RAM", &h.mem, graph::CYAN, true)];
        if h.swap_total > 0 {
            mem.push(("Swap", &h.swap, graph::AMBER, false));
        }
        self.mem.set(mem);

        // network and disks
        self.net.set_value(&format!("↓ {}", rate(h.net_rx.last())), &format!("↑ {}", rate(h.net_tx.last())));
        self.net.set(vec![("Down", &h.net_rx, graph::GREEN, true), ("Up", &h.net_tx, graph::AMBER, true)]);
        self.disk.set_value(&format!("R {}", rate(h.disk_r.last())), &format!("W {}", rate(h.disk_w.last())));
        self.disk.set(vec![("Read", &h.disk_r, graph::BLUE, true), ("Write", &h.disk_w, graph::PINK, true)]);

        // temperatures
        self.temp.root.set_visible(!h.temps.is_empty());
        if let Some(hot) = h.temps.iter().max_by(|a, b| a.hist.last().total_cmp(&b.hist.last())) {
            let others = h.temps.iter().map(|t| format!("{} {:.0}°", t.label, t.hist.last())).collect::<Vec<_>>().join(" · ");
            self.temp.set_value(&format!("{:.0} °C", hot.hist.last()), &format!("hottest: {} · {others}", hot.label));
        }
        self.temp.set(h.temps.iter().enumerate().map(|(i, t)| (t.label.as_str(), &t.hist, graph::PALETTE[i % graph::PALETTE.len()], false)).collect());

        // power (CPU package from RAPL; the rest of the PC has no meter)
        let have_power = !h.power_pkg.0.is_empty();
        self.power.root.set_visible(have_power || h.power_denied);
        if have_power {
            let core = if h.power_core.0.is_empty() { String::new() } else { format!("cores {:.0} W · ", h.power_core.last()) };
            self.power.set_value(&format!("{:.0} W", h.power_pkg.last()), &format!("CPU package · {core}{:.1} Wh since start", h.energy_wh));
            let mut s = vec![("Package", &h.power_pkg, graph::AMBER, true)];
            if !h.power_core.0.is_empty() {
                s.push(("Cores", &h.power_core, graph::RED, false));
            }
            self.power.set(s);
        } else if h.power_denied {
            self.power.set_value("—", "CPU power meter is root-only here: sudo chmod o+r /sys/class/powercap/intel-rapl:0/energy_uj");
        }

        self.ifaces.set(&h.ifaces, h.public_ip.as_deref(), rate);

        // GPUs the host can see (a passed-through card belongs to its VM)
        self.gpu.root.set_visible(!h.gpus.is_empty());
        if let Some(g) = h.gpus.first() {
            let vram = if g.vram_total > 0 { format!(" · VRAM {} of {}", hostinfo::bytes(g.vram_used), hostinfo::bytes(g.vram_total)) } else { String::new() };
            let more = if h.gpus.len() > 1 { format!(" · +{} more", h.gpus.len() - 1) } else { String::new() };
            self.gpu.set_value(&format!("{:.0}%", g.busy.last()), &format!("{}{vram}{more}", g.name));
        }
        self.gpu.set(h.gpus.iter().enumerate().map(|(i, g)| (g.name.as_str(), &g.busy, if i == 0 { graph::TEAL } else { graph::PINK }, i == 0)).collect());
    }
}

/// Let the page grow wider than libadwaita's usual 600 px, so graph cards
/// sit two per row (the page's own clamp has no setter in libadwaita 1.5).
fn widen(w: &gtk::Widget, max: i32) {
    if let Some(c) = w.downcast_ref::<adw::Clamp>() {
        c.set_maximum_size(max);
        c.set_tightening_threshold(max * 3 / 4);
        return;
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        widen(&c, max);
        child = c.next_sibling();
    }
}

/// "12.3 MB/s"
fn rate(bps: f64) -> String {
    let units = ["B/s", "KB/s", "MB/s", "GB/s"];
    let mut v = bps;
    let mut u = 0;
    while v >= 1000.0 && u < units.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    if u == 0 { format!("{v:.0} {}", units[u]) } else { format!("{v:.1} {}", units[u]) }
}

impl InfoView {
    pub fn new(hint: Option<&str>) -> Rc<Self> {
        let root = adw::PreferencesPage::new();
        let head = adw::PreferencesGroup::builder().title("Host information").build();
        if let Some(h) = hint {
            head.set_description(Some(h));
        }
        let copy_btn = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text("Copy everything as text (for forum posts and bug reports)")
            .css_classes(["flat"])
            .sensitive(false)
            .build();
        let refresh_btn = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Read again").css_classes(["flat"]).build();
        let suffix = gtk::Box::builder().spacing(4).build();
        suffix.append(&copy_btn);
        suffix.append(&refresh_btn);
        head.set_header_suffix(Some(&suffix));
        root.add(&head);
        let live = Live::new();
        root.add(&live.group);
        widen(root.upcast_ref(), 1080);
        let v = Rc::new(InfoView { root, groups: RefCell::default(), text: RefCell::default(), copy_btn, refresh_btn, live });
        {
            let w = Rc::downgrade(&v);
            v.copy_btn.connect_clicked(move |b| {
                if let Some(v) = w.upgrade() {
                    b.clipboard().set_text(&v.text.borrow());
                    if let Some(o) = b.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
                        o.add_toast(adw::Toast::new("Host information copied"));
                    }
                }
            });
        }
        v.set_loading();
        v
    }

    /// Show or hide the live graphs (only for the PC this runs on).
    pub fn set_live(&self, on: bool) {
        self.live.group.set_visible(on);
    }

    /// Public IP lookup state, shown in the interfaces header.
    pub fn set_public_ip(&self, ip: Option<&str>, looking: bool) {
        self.live.ifaces.set_public(ip, looking);
    }

    /// New samples: redraw if this view is on screen.
    pub fn update_live(&self, h: &History) {
        if self.live.group.is_visible() && self.root.is_mapped() {
            self.live.update(h);
        }
    }

    fn clear(&self) {
        for g in self.groups.borrow_mut().drain(..) {
            self.root.remove(&g);
        }
    }

    pub fn set_loading(&self) {
        self.clear();
        let g = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title("Reading host information…").build();
        row.add_prefix(&gtk::Spinner::builder().spinning(true).build());
        g.add(&row);
        self.root.add(&g);
        self.groups.borrow_mut().push(g);
        self.copy_btn.set_sensitive(false);
    }

    pub fn set_error(&self, msg: &str) {
        self.clear();
        let g = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title("Couldn't read host information").subtitle(glib::markup_escape_text(msg)).build();
        row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        g.add(&row);
        self.root.add(&g);
        self.groups.borrow_mut().push(g);
        self.copy_btn.set_sensitive(false);
    }

    pub fn set(&self, sections: &[Section]) {
        self.clear();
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
            self.root.add(&g);
            self.groups.borrow_mut().push(g);
        }
        *self.text.borrow_mut() = hostinfo::as_text(sections);
        self.copy_btn.set_sensitive(true);
    }
}
