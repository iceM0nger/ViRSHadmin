//! Info view: host facts (see `hostinfo.rs`) as libadwaita groups.
//! Used twice: the first tab of a VM, and the page shown when no VM is picked.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;

use super::graph::{self, CoreDetail, CoreGrid, GpuDetail, Graph, IfaceList, MonitorList, Scale};
use crate::hostinfo::{self, Section};
use crate::hoststats::History;

pub struct InfoView {
    /// the page, with the opened Cores view laid over it
    pub root: gtk::Overlay,
    page: adw::PreferencesPage,
    /// opened Cores card: shown over the whole page, grows out of the card
    detail: CoreDetail,
    /// an opened GPU card, the same way
    gpu_detail: GpuDetail,
    /// which GPU is open (index into History::gpus)
    gpu_open: std::cell::Cell<Option<usize>>,
    /// the latest samples, so an opened GPU view starts filled
    last: RefCell<Option<History>>,
    anim: RefCell<Option<adw::TimedAnimation>>,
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
    /// one card per GPU, made as GPUs show up
    gpus: RefCell<Vec<Graph>>,
    flow: gtk::FlowBox,
    /// called with a GPU card's index when it's clicked
    on_gpu: RefCell<Option<Rc<dyn Fn(usize)>>>,
    power: Graph,
    ifaces: IfaceList,
    monitors: MonitorList,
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
            power: Graph::new("Power", "battery-full-charged-symbolic", Scale::Auto { min: 50.0 }),
            ifaces: IfaceList::new(),
            monitors: MonitorList::new(),
            gpus: RefCell::default(),
            on_gpu: RefCell::default(),
            flow: gtk::FlowBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .homogeneous(true)
                .min_children_per_line(1)
                .max_children_per_line(2)
                .column_spacing(12)
                .row_spacing(12)
                .build(),
            group,
        };
        // two cards per row when there's room, one when narrow
        let flow = &l.flow;
        for w in [&l.cpu.root, &l.power.root, &l.mem.root, &l.temp.root, &l.net.root, &l.disk.root] {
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
        col.append(flow);
        col.append(&l.monitors.root);
        col.append(&l.ifaces.root);
        l.group.add(&col);
        l
    }

    fn update(&self, h: &History, opened: Option<&CoreDetail>, gpu: Option<(usize, &GpuDetail)>) {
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
        if let Some(d) = opened {
            d.set(&groups, &h.cores, &h.mhz, &h.core_hist);
        }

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

        // one card per GPU, including ones passed through to a VM
        {
            let mut cards = self.gpus.borrow_mut();
            while cards.len() < h.gpus.len() {
                let g = Graph::new("Graphics", "video-display-symbolic", Scale::Fixed(100.0));
                g.root.set_width_request(280);
                // the whole card opens the big GPU view
                g.root.set_cursor_from_name(Some("pointer"));
                g.root.set_tooltip_text(Some("Click to open this GPU's engines, memory and sensors"));
                g.clickable("Click to open this GPU's engines, memory and sensors");
                let click = gtk::GestureClick::new();
                let idx = cards.len();
                let cb = self.on_gpu.borrow().clone();
                click.connect_released(move |_, _, _, _| {
                    if let Some(cb) = &cb {
                        cb(idx);
                    }
                });
                g.root.add_controller(click);
                self.flow.insert(&g.root, -1);
                if let Some(c) = g.root.parent() {
                    c.set_focusable(false);
                }
                cards.push(g);
            }
            while cards.len() > h.gpus.len() {
                let g = cards.pop().unwrap();
                if let Some(c) = g.root.parent() {
                    self.flow.remove(&c);
                }
            }
            for (i, (card, g)) in cards.iter().zip(&h.gpus).enumerate() {
                let name = if g.name.starts_with(g.vendor) { g.name.clone() } else { format!("{} {}", g.vendor, g.name) };
                card.set_title(&name);
                let watts = g.power.0.back().map(|w| format!(" · {w:.0} W")).unwrap_or_default();
                if g.live {
                    card.set_value(&format!("{:.0}%", g.busy.last()), &format!("load{watts}"));
                } else {
                    card.set_value("—", "");
                }
                let mut st: Vec<String> = Vec::new();
                if g.vram_total > 0 {
                    st.push(format!("VRAM <b>{}</b> of {}", hostinfo::bytes(g.vram_used), hostinfo::bytes(g.vram_total)));
                }
                if g.gtt_total > 0 && g.vram_total < (1 << 30) {
                    st.push(format!("shared RAM <b>{}</b> of {}", hostinfo::bytes(g.gtt_used), hostinfo::bytes(g.gtt_total)));
                }
                if let Some(w) = g.power.0.back() {
                    st.push(match g.power_limit {
                        Some(l) => format!("power <b>{w:.0} W</b> of {l:.0} W"),
                        None => format!("power <b>{w:.0} W</b>"),
                    });
                }
                if let Some(t) = g.temp {
                    st.push(format!("<b>{t:.0} °C</b>"));
                }
                if let Some(c) = g.core_mhz {
                    st.push(format!("core {c:.0} MHz"));
                }
                if let Some(m) = g.mem_mhz {
                    st.push(format!("memory {m:.0} MHz"));
                }
                if let Some(f) = g.fan_pct {
                    st.push(format!("fan {f:.0}%"));
                }
                if let Some(v) = g.volts {
                    st.push(format!("{v:.2} V"));
                }
                if !g.pstate.is_empty() {
                    st.push(g.pstate.clone());
                }
                if !g.link.is_empty() {
                    st.push(g.link.clone());
                }
                let screens: Vec<&str> = h.monitors.iter().filter(|m| m.card.is_some() && m.card == g.card).map(|m| m.connector.as_str()).collect();
                if !screens.is_empty() {
                    st.push(format!("drives {}", screens.join(", ")));
                }
                st.push(format!("{} · {}", glib::markup_escape_text(&g.driver), g.pci));
                if !g.note.is_empty() {
                    st.push(format!("<span foreground='#f59e0b'>{}</span>", glib::markup_escape_text(&g.note)));
                }
                card.set_stats(&st.join(" · "));
                if let Some((open, d)) = gpu {
                    if open == i {
                        d.set(g, &name, &st.join(" · "));
                    }
                }
                let mut series = vec![("Load", &g.busy, graph::TEAL, true)];
                if !g.mem_pct.0.is_empty() {
                    series.push(("Memory", &g.mem_pct, graph::VIOLET, false));
                }
                if !g.live {
                    series.clear();
                }
                card.set(series);
            }
        }

        let gpu_name = |card: Option<u32>| {
            h.gpus.iter().find(|g| g.card.is_some() && g.card == card).map(|g| g.name.clone()).unwrap_or_else(|| "GPU".into())
        };
        self.monitors.set(&h.monitors, gpu_name);
    }
}

/// Let the page grow wider than libadwaita's usual 600 px, so graph cards
/// sit two per row (the page's own clamp has no setter in libadwaita 1.5).
pub fn widen(w: &gtk::Widget, max: i32) {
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
pub fn rate(bps: f64) -> String {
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
        let page = adw::PreferencesPage::new();
        let root = gtk::Overlay::builder().child(&page).build();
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
        page.add(&head);
        let live = Live::new();
        page.add(&live.group);
        widen(page.upcast_ref(), 1080);
        let detail = CoreDetail::new();
        detail.root.set_visible(false);
        root.add_overlay(&detail.root);
        let gpu_detail = GpuDetail::new();
        gpu_detail.root.set_visible(false);
        root.add_overlay(&gpu_detail.root);
        let v = Rc::new(InfoView { root, page, detail, gpu_detail, gpu_open: Default::default(), last: RefCell::default(), anim: RefCell::default(), groups: RefCell::default(), text: RefCell::default(), copy_btn, refresh_btn, live });
        {
            // the whole Cores card opens it
            let card = &v.live.cores.root;
            card.set_cursor_from_name(Some("pointer"));
            card.set_tooltip_text(Some("Click to open every core's graph"));
            v.live.cores.clickable("Click to open every core's graph");
            let click = gtk::GestureClick::new();
            let w = Rc::downgrade(&v);
            click.connect_released(move |_, _, _, _| {
                if let Some(v) = w.upgrade() {
                    v.open_cores(true);
                }
            });
            card.add_controller(click);
            let w = Rc::downgrade(&v);
            v.detail.close.connect_clicked(move |_| {
                if let Some(v) = w.upgrade() {
                    v.open_cores(false);
                }
            });
            let w = Rc::downgrade(&v);
            *v.live.on_gpu.borrow_mut() = Some(Rc::new(move |i| {
                if let Some(v) = w.upgrade() {
                    v.open_gpu(Some(i));
                }
            }));
            let w = Rc::downgrade(&v);
            v.gpu_detail.close.connect_clicked(move |_| {
                if let Some(v) = w.upgrade() {
                    v.open_gpu(None);
                }
            });
            let keys = gtk::EventControllerKey::new();
            let w = Rc::downgrade(&v);
            keys.connect_key_pressed(move |_, k, _, _| {
                if let Some(v) = w.upgrade() {
                    if k == gtk::gdk::Key::Escape && v.detail.root.is_visible() {
                        v.open_cores(false);
                        return glib::Propagation::Stop;
                    }
                    if k == gtk::gdk::Key::Escape && v.gpu_detail.root.is_visible() {
                        v.open_gpu(None);
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            });
            v.root.add_controller(keys);
        }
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

    /// Grow the Cores card into the whole page (or shrink it back), from
    /// where the card sits on screen.
    fn open_cores(self: &Rc<Self>, open: bool) {
        let (d, from, back) = (self.detail.root.clone(), self.live.cores.root.clone(), self.detail.close.clone());
        self.grow(&d, &from, &back, open);
    }

    /// Open GPU card `i` (None: close the open one).
    fn open_gpu(self: &Rc<Self>, i: Option<usize>) {
        let idx = i.or(self.gpu_open.get());
        let Some(card) = idx.and_then(|k| self.live.gpus.borrow().get(k).map(|g| g.root.clone())) else { return };
        if i.is_some() {
            self.gpu_open.set(i);
            // fill it before it shows
            if let Some(h) = self.last.borrow().as_ref() {
                self.live.update(h, None, i.map(|k| (k, &self.gpu_detail)));
            }
        }
        let (d, back) = (self.gpu_detail.root.clone(), self.gpu_detail.close.clone());
        self.grow(&d, &card, &back, i.is_some());
        if i.is_none() {
            self.gpu_open.set(None);
        }
    }

    /// Grow overlay `d` out of card `src` to fill the page, or shrink it back.
    fn grow(self: &Rc<Self>, d: &gtk::Box, src: &gtk::Box, back: &gtk::Button, open: bool) {
        if let Some(a) = self.anim.borrow_mut().take() {
            a.skip();
        }
        let (w, h) = (self.root.width() as f64, self.root.height() as f64);
        let from = src.compute_bounds(&self.root).map(|b| {
            (b.x() as f64, b.y() as f64, w - (b.x() + b.width()) as f64, h - (b.y() + b.height()) as f64)
        });
        // card on screen: grow from it; scrolled away: grow from the middle
        let (l, t, r, b) = match from {
            Some((l, t, r, b)) if t > -100.0 && b > -100.0 => (l.max(0.0), t.max(0.0), r.max(0.0), b.max(0.0)),
            _ => (w * 0.2, h * 0.2, w * 0.2, h * 0.2),
        };
        let edge = 12.0;
        let place = {
            let d = d.clone();
            move |k: f64| {
                let m = |a: f64| (a + (edge - a) * k).round() as i32;
                d.set_margin_start(m(l));
                d.set_margin_top(m(t));
                d.set_margin_end(m(r));
                d.set_margin_bottom(m(b));
                d.set_opacity(0.35 + 0.65 * k);
            }
        };
        if open {
            place(0.0);
            d.set_visible(true);
            back.grab_focus();
        }
        let target = adw::CallbackAnimationTarget::new(place);
        let anim = adw::TimedAnimation::builder()
            .widget(&self.root)
            .value_from(if open { 0.0 } else { 1.0 })
            .value_to(if open { 1.0 } else { 0.0 })
            .duration(260)
            .easing(adw::Easing::EaseOutCubic)
            .target(&target)
            .build();
        if !open {
            let (d, src) = (d.clone(), src.clone());
            anim.connect_done(move |_| {
                d.set_visible(false);
                src.grab_focus();
            });
        }
        anim.play();
        *self.anim.borrow_mut() = Some(anim);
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
            // kept current while closed too, so it opens already filled
            let gpu = self.gpu_open.get().map(|k| (k, &self.gpu_detail));
            self.live.update(h, Some(&self.detail), gpu);
            if self.gpu_open.get().is_none() {
                *self.last.borrow_mut() = Some(h.clone());
            }
        }
    }

    fn clear(&self) {
        for g in self.groups.borrow_mut().drain(..) {
            self.page.remove(&g);
        }
    }

    pub fn set_loading(&self) {
        self.clear();
        let g = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title("Reading host information…").build();
        row.add_prefix(&gtk::Spinner::builder().spinning(true).build());
        g.add(&row);
        self.page.add(&g);
        self.groups.borrow_mut().push(g);
        self.copy_btn.set_sensitive(false);
    }

    pub fn set_error(&self, msg: &str) {
        self.clear();
        let g = adw::PreferencesGroup::new();
        let row = adw::ActionRow::builder().title("Couldn't read host information").subtitle(glib::markup_escape_text(msg)).build();
        row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
        g.add(&row);
        self.page.add(&g);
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
            self.page.add(&g);
            self.groups.borrow_mut().push(g);
        }
        super::icons::decorate(self.root.upcast_ref());
        *self.text.borrow_mut() = hostinfo::as_text(sections);
        self.copy_btn.set_sensitive(true);
    }
}
