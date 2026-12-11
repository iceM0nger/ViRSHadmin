//! Live graph cards: smooth area charts over the last 60 s, and a per-core
//! load grid grouped by CCD.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::cairo;

use crate::hoststats::{HISTORY, Ring};

pub type Rgb = (f64, f64, f64);

pub const VIOLET: Rgb = (0.545, 0.361, 0.965);
pub const CYAN: Rgb = (0.024, 0.714, 0.831);
pub const GREEN: Rgb = (0.133, 0.773, 0.369);
pub const AMBER: Rgb = (0.961, 0.620, 0.043);
pub const BLUE: Rgb = (0.231, 0.510, 0.965);
pub const PINK: Rgb = (0.925, 0.282, 0.600);
pub const ORANGE: Rgb = (0.976, 0.451, 0.086);
pub const RED: Rgb = (0.937, 0.267, 0.267);
pub const TEAL: Rgb = (0.078, 0.722, 0.651);

/// Colours for temperature lines, in order.
pub const PALETTE: [Rgb; 6] = [ORANGE, PINK, CYAN, GREEN, VIOLET, AMBER];

#[derive(Clone, Copy)]
pub enum Scale {
    /// fixed 0..=max (percent graphs)
    Fixed(f64),
    /// 0..=a rounded-up maximum of what's shown, at least `min`
    Auto { min: f64 },
    /// around what's shown (temperatures), never narrower than `span`
    Range { span: f64 },
}

struct Data {
    series: Vec<(Ring, Rgb, bool)>,
    scale: Scale,
    /// sparkline: no grid, smaller dot
    mini: bool,
}

/// One card: title, legend, big current value, and the chart.
#[derive(Clone)]
pub struct Graph {
    pub root: gtk::Box,
    area: gtk::DrawingArea,
    value: gtk::Label,
    detail: gtk::Label,
    stats: gtk::Label,
    title: gtk::Label,
    legend: gtk::Box,
    data: Rc<RefCell<Data>>,
}

impl Graph {
    pub fn new(title: &str, icon: &str, scale: Scale) -> Graph {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).css_classes(["card", "graph-card"]).build();
        let head = gtk::Box::builder().spacing(8).build();
        head.append(&super::icons::header(icon));
        let title = gtk::Label::builder().label(title).css_classes(["heading"]).xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).build();
        head.append(&title);
        let legend = gtk::Box::builder().spacing(10).hexpand(true).halign(gtk::Align::End).build();
        head.append(&legend);
        let value = gtk::Label::builder().css_classes(["graph-value", "numeric"]).xalign(0.0).build();
        let detail = gtk::Label::builder().css_classes(["dim-label", "caption"]).xalign(0.0).max_width_chars(22).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        let area = gtk::DrawingArea::builder().content_height(110).hexpand(true).build();
        root.append(&head);
        let vals = gtk::Box::builder().spacing(10).build();
        vals.append(&value);
        detail.set_valign(gtk::Align::Baseline);
        vals.append(&detail);
        root.append(&vals);
        let stats = gtk::Label::builder().css_classes(["caption"]).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).max_width_chars(30).visible(false).use_markup(true).build();
        root.append(&stats);
        root.append(&area);
        let data = Rc::new(RefCell::new(Data { series: Vec::new(), scale, mini: false }));
        {
            let data = data.clone();
            area.set_draw_func(move |a, cr, w, h| {
                let _ = draw_chart(a, cr, w as f64, h as f64, &data.borrow());
            });
        }
        Graph { root, area, value, detail, stats, title, legend, data }
    }

    /// Replace the lines with these (data, colour, filled), with legend names.
    pub fn set(&self, series: Vec<(&str, &Ring, Rgb, bool)>) {
        // rebuild the legend only when the names change
        let names: Vec<String> = series.iter().map(|s| s.0.to_string()).collect();
        let cur: Vec<String> = {
            let mut v = Vec::new();
            let mut c = self.legend.first_child();
            while let Some(w) = c {
                if let Some(l) = w.last_child().and_downcast::<gtk::Label>() {
                    v.push(l.label().to_string());
                }
                c = w.next_sibling();
            }
            v
        };
        if names != cur {
            while let Some(c) = self.legend.first_child() {
                self.legend.remove(&c);
            }
            if series.len() > 1 {
                for (name, _, rgb, _) in &series {
                    let b = gtk::Box::builder().spacing(4).build();
                    let dot = gtk::DrawingArea::builder().content_width(8).content_height(8).valign(gtk::Align::Center).build();
                    let rgb = *rgb;
                    dot.set_draw_func(move |_, cr, w, h| {
                        cr.set_source_rgb(rgb.0, rgb.1, rgb.2);
                        cr.arc(w as f64 / 2.0, h as f64 / 2.0, 4.0, 0.0, std::f64::consts::TAU);
                        let _ = cr.fill();
                    });
                    b.append(&dot);
                    b.append(&gtk::Label::builder().label(*name).css_classes(["caption"]).build());
                    self.legend.append(&b);
                }
            }
        }
        self.data.borrow_mut().series = series.into_iter().map(|(_, r, c, f)| (r.clone(), c, f)).collect();
        self.area.queue_draw();
    }

    pub fn set_title(&self, t: &str) {
        self.title.set_label(t);
    }

    /// Extra facts under the value (markup), hidden when empty.
    pub fn set_stats(&self, markup: &str) {
        self.stats.set_visible(!markup.is_empty());
        self.stats.set_markup(markup);
    }

    /// Chart height in pixels (the big views use taller charts).
    /// Mark the card as one you can click to open (a bobbing hand in its header).
    pub fn clickable(&self, tip: &str) {
        // on the value line: the header is already full on narrow cards
        if let Some(vals) = self.value.parent().and_downcast::<gtk::Box>() {
            let h = super::icons::tap_hint(tip);
            h.set_halign(gtk::Align::End);
            vals.append(&h);
        }
    }

    pub fn set_chart_height(&self, h: i32) {
        self.area.set_content_height(h);
    }

    pub fn set_value(&self, value: &str, detail: &str) {
        self.value.set_label(value);
        self.detail.set_label(detail);
    }
}

fn nice_max(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let mag = 10f64.powf(v.log10().floor());
    for m in [1.0, 2.0, 2.5, 5.0, 10.0] {
        if v <= m * mag {
            return m * mag;
        }
    }
    10.0 * mag
}

fn draw_chart(a: &gtk::DrawingArea, cr: &cairo::Context, w: f64, h: f64, d: &Data) -> Result<(), cairo::Error> {
    let fg = a.color();
    let (fr, fgc, fb) = (fg.red() as f64, fg.green() as f64, fg.blue() as f64);
    let (top, bottom) = (4.0, h - 2.0);

    // vertical range
    let all = d.series.iter().flat_map(|s| s.0.0.iter().copied());
    let (lo, hi) = match d.scale {
        Scale::Fixed(m) => (0.0, m),
        Scale::Auto { min } => (0.0, nice_max(all.fold(min, f64::max))),
        Scale::Range { span } => {
            let (mn, mx) = all.fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
            if mn > mx {
                (0.0, span)
            } else {
                let mid = (mn + mx) / 2.0;
                let half = ((mx - mn) / 2.0 + 3.0).max(span / 2.0);
                ((mid - half).floor().max(0.0), (mid + half).ceil())
            }
        }
    };
    let y = |v: f64| bottom - ((v - lo) / (hi - lo).max(1e-9)).clamp(0.0, 1.0) * (bottom - top);
    let step = w / (HISTORY - 1) as f64;

    // grid
    let grid_alpha = if d.mini { 0.0 } else { 0.10 };
    cr.set_line_width(1.0);
    cr.set_dash(&[2.0, 4.0], 0.0);
    cr.set_source_rgba(fr, fgc, fb, grid_alpha);
    for i in 0..=3 {
        let gy = (top + (bottom - top) * i as f64 / 3.0).round() + 0.5;
        cr.move_to(0.0, gy);
        cr.line_to(w, gy);
    }
    cr.stroke()?;
    cr.set_dash(&[], 0.0);

    for (ring, (r, g, b), filled) in &d.series {
        let n = ring.0.len();
        if n < 2 {
            continue;
        }
        // newest on the right
        let pts: Vec<(f64, f64)> = ring.0.iter().enumerate().map(|(i, v)| (w - (n - 1 - i) as f64 * step, y(*v))).collect();
        let path = |cr: &cairo::Context| {
            cr.move_to(pts[0].0, pts[0].1);
            for win in pts.windows(2) {
                let ((x0, y0), (x1, y1)) = (win[0], win[1]);
                let mx = (x0 + x1) / 2.0;
                cr.curve_to(mx, y0, mx, y1, x1, y1);
            }
        };
        if *filled {
            path(cr);
            cr.line_to(pts[n - 1].0, bottom);
            cr.line_to(pts[0].0, bottom);
            cr.close_path();
            // fade from the line's highest point, so low lines still get colour
            let peak = pts.iter().map(|p| p.1).fold(bottom, f64::min).min(bottom - 12.0);
            let grad = cairo::LinearGradient::new(0.0, peak, 0.0, bottom);
            grad.add_color_stop_rgba(0.0, *r, *g, *b, 0.42);
            grad.add_color_stop_rgba(1.0, *r, *g, *b, 0.02);
            cr.set_source(&grad)?;
            cr.fill()?;
        }
        path(cr);
        cr.set_source_rgb(*r, *g, *b);
        cr.set_line_width(2.0);
        cr.set_line_join(cairo::LineJoin::Round);
        cr.stroke()?;
        // glowing dot on the newest value
        let (lx, ly) = pts[n - 1];
        let k = if d.mini { 0.6 } else { 1.0 };
        cr.set_source_rgba(*r, *g, *b, 0.25);
        cr.arc(lx - 4.0 * k, ly, 6.0 * k, 0.0, std::f64::consts::TAU);
        cr.fill()?;
        cr.set_source_rgb(*r, *g, *b);
        cr.arc(lx - 4.0 * k, ly, 3.0 * k, 0.0, std::f64::consts::TAU);
        cr.fill()?;
    }
    Ok(())
}

/// Load of every logical CPU as small tiles, one row block per CCD.
pub struct CoreGrid {
    pub root: gtk::Box,
    rows: RefCell<Vec<(gtk::Label, Vec<(gtk::DrawingArea, gtk::Label, Rc<RefCell<f64>>)>)>>,
    body: gtk::Box,
    shape: RefCell<Vec<usize>>,
    /// tooltip prefix: "CPU 3", "vCPU 3"
    tip: &'static str,
    head: gtk::Box,
}

impl CoreGrid {
    pub fn new() -> CoreGrid {
        CoreGrid::titled("Cores", "CPU")
    }

    pub fn titled(title: &str, tip: &'static str) -> CoreGrid {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).css_classes(["card", "graph-card"]).build();
        let head = gtk::Box::builder().spacing(8).build();
        head.append(&super::icons::header("view-grid-symbolic"));
        head.append(&gtk::Label::builder().label(title).css_classes(["heading"]).xalign(0.0).hexpand(true).build());
        root.append(&head);
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        root.append(&body);
        CoreGrid { root, rows: RefCell::default(), body, shape: RefCell::default(), tip, head }
    }

    /// Mark the card as one you can click to open.
    pub fn clickable(&self, tip: &str) {
        self.head.append(&super::icons::tap_hint(tip));
    }

    /// `groups`: (header text, cpu numbers); `load` and `mhz` per CPU.
    pub fn set(&self, groups: &[(String, Vec<usize>)], load: &[f64], mhz: &[f64]) {
        let shape: Vec<usize> = groups.iter().map(|g| g.1.len()).collect();
        if *self.shape.borrow() != shape {
            while let Some(c) = self.body.first_child() {
                self.body.remove(&c);
            }
            let mut rows = Vec::new();
            for (_, cpus) in groups {
                let header = gtk::Label::builder().xalign(0.0).css_classes(["caption-heading"]).use_markup(true).build();
                self.body.append(&header);
                let flow = gtk::FlowBox::builder()
                    .selection_mode(gtk::SelectionMode::None)
                    .homogeneous(true)
                    .min_children_per_line(4)
                    .max_children_per_line(16)
                    .valign(gtk::Align::Start)
                    .column_spacing(4)
                    .row_spacing(4)
                    .build();
                let mut tiles = Vec::new();
                for &cpu in cpus {
                    let level = Rc::new(RefCell::new(0.0));
                    let area = gtk::DrawingArea::builder().content_width(34).content_height(38).build();
                    {
                        let level = level.clone();
                        area.set_draw_func(move |a, cr, w, h| {
                            let _ = draw_tile(a, cr, w as f64, h as f64, *level.borrow());
                        });
                    }
                    let num = gtk::Label::builder().css_classes(["tile-label", "numeric"]).valign(gtk::Align::Center).build();
                    let ov = gtk::Overlay::builder().child(&area).tooltip_text(format!("{} {cpu}", self.tip)).build();
                    ov.add_overlay(&num);
                    flow.insert(&ov, -1);
                    if let Some(c) = ov.parent() {
                        c.set_focusable(false);
                    }
                    tiles.push((area, num, level));
                }
                self.body.append(&flow);
                rows.push((header, tiles));
            }
            *self.rows.borrow_mut() = rows;
            *self.shape.borrow_mut() = shape;
        }
        for ((title, cpus), (header, tiles)) in groups.iter().zip(self.rows.borrow().iter()) {
            let avg = if cpus.is_empty() { 0.0 } else { cpus.iter().map(|c| load.get(*c).copied().unwrap_or(0.0)).sum::<f64>() / cpus.len() as f64 };
            let clocks: Vec<f64> = cpus.iter().filter_map(|c| mhz.get(*c).copied()).filter(|m| *m > 0.0).collect();
            let clock = if clocks.is_empty() { String::new() } else { format!(" · {:.2} GHz avg", clocks.iter().sum::<f64>() / clocks.len() as f64 / 1000.0) };
            header.set_markup(&format!("{title}  <span alpha='60%'>{avg:.0}%{clock}</span>"));
            for ((area, num, level), cpu) in tiles.iter().zip(cpus) {
                let l = load.get(*cpu).copied().unwrap_or(0.0);
                *level.borrow_mut() = l;
                num.set_label(&format!("{l:.0}"));
                area.queue_draw();
            }
        }
    }
}

/// Load colour: violet when quiet, through pink and orange to red when busy.
pub fn heat(l: f64) -> Rgb {
    let stops = [(0.0, VIOLET), (50.0, PINK), (80.0, ORANGE), (100.0, RED)];
    for win in stops.windows(2) {
        let ((a, ca), (b, cb)) = (win[0], win[1]);
        if l <= b {
            let t = ((l - a) / (b - a)).clamp(0.0, 1.0);
            return (ca.0 + (cb.0 - ca.0) * t, ca.1 + (cb.1 - ca.1) * t, ca.2 + (cb.2 - ca.2) * t);
        }
    }
    RED
}

fn rounded(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.0).min(h / 2.0);
    use std::f64::consts::{FRAC_PI_2, PI};
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * FRAC_PI_2);
    cr.close_path();
}

fn draw_tile(a: &gtk::DrawingArea, cr: &cairo::Context, w: f64, h: f64, load: f64) -> Result<(), cairo::Error> {
    let fg = a.color();
    rounded(cr, 0.0, 0.0, w, h, 6.0);
    cr.set_source_rgba(fg.red() as f64, fg.green() as f64, fg.blue() as f64, 0.06);
    cr.fill_preserve()?;
    cr.clip();
    let (r, g, b) = heat(load);
    let fill = (h * load / 100.0).max(if load > 0.5 { 2.0 } else { 0.0 });
    let grad = cairo::LinearGradient::new(0.0, h - fill, 0.0, h);
    grad.add_color_stop_rgba(0.0, r, g, b, 0.95);
    grad.add_color_stop_rgba(1.0, r, g, b, 0.55);
    cr.set_source(&grad)?;
    cr.rectangle(0.0, h - fill, w, fill);
    cr.fill()?;
    cr.reset_clip();
    Ok(())
}

/// A tiny chart for one interface's down/up traffic.
fn sparkline() -> (gtk::DrawingArea, Rc<RefCell<Data>>) {
    let area = gtk::DrawingArea::builder().content_width(150).content_height(34).valign(gtk::Align::Center).build();
    let data = Rc::new(RefCell::new(Data { series: Vec::new(), scale: Scale::Auto { min: 2048.0 }, mini: true }));
    let d = data.clone();
    area.set_draw_func(move |a, cr, w, h| {
        let _ = draw_chart(a, cr, w as f64, h as f64, &d.borrow());
    });
    (area, data)
}

struct IfaceRow {
    name: String,
    title: gtk::Label,
    addrs: gtk::Label,
    extra: gtk::Label,
    dot: gtk::Label,
    rates: gtk::Label,
    spark: gtk::DrawingArea,
    data: Rc<RefCell<Data>>,
}

/// Every network interface: state, addresses, live traffic; the
/// internet-facing one marked, with the public IP in the header.
pub struct IfaceList {
    pub root: gtk::Box,
    list: gtk::ListBox,
    public: gtk::Label,
    rows: RefCell<Vec<IfaceRow>>,
}

impl IfaceList {
    pub fn new() -> IfaceList {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
        let head = gtk::Box::builder().spacing(8).margin_start(4).build();
        head.append(&super::icons::header("network-wired-symbolic"));
        head.append(&gtk::Label::builder().label("Network interfaces").css_classes(["heading"]).xalign(0.0).hexpand(true).build());
        let public = gtk::Label::builder()
            .use_markup(true)
            .selectable(true)
            .css_classes(["public-ip"])
            .tooltip_text("The address the internet sees, from api.ipify.org (looked up when Info loads or you press Read again)")
            .build();
        head.append(&public);
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        root.append(&head);
        root.append(&list);
        IfaceList { root, list, public, rows: RefCell::default() }
    }

    pub fn set_public(&self, ip: Option<&str>, looking: bool) {
        match (ip, looking) {
            (Some(ip), _) => self.public.set_markup(&format!("🌐 Public IP <b>{}</b>", gtk::glib::markup_escape_text(ip))),
            (None, true) => self.public.set_markup("<span alpha='60%'>🌐 looking up public IP…</span>"),
            (None, false) => self.public.set_markup("<span alpha='60%'>🌐 public IP unknown (offline?)</span>"),
        }
    }

    pub fn set(&self, ifaces: &[crate::hoststats::Iface], public_ip: Option<&str>, rate: fn(f64) -> String) {
        let names: Vec<&str> = ifaces.iter().map(|i| i.name.as_str()).collect();
        let same = self.rows.borrow().iter().map(|r| r.name.as_str()).eq(names.iter().copied());
        if !same {
            self.list.remove_all();
            let mut rows = Vec::new();
            for i in ifaces {
                let dot = gtk::Label::builder().use_markup(true).valign(gtk::Align::Start).margin_top(2).build();
                let title = gtk::Label::builder().use_markup(true).xalign(0.0).wrap(true).build();
                let addrs = gtk::Label::builder().use_markup(true).xalign(0.0).wrap(true).wrap_mode(gtk::pango::WrapMode::WordChar).selectable(true).build();
                let extra = gtk::Label::builder().xalign(0.0).wrap(true).css_classes(["dim-label", "caption"]).build();
                let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).build();
                text.append(&title);
                text.append(&addrs);
                text.append(&extra);
                let rates = gtk::Label::builder().use_markup(true).xalign(1.0).css_classes(["numeric", "caption"]).width_chars(13).build();
                let (spark, data) = sparkline();
                let right = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).valign(gtk::Align::Center).build();
                right.append(&spark);
                right.append(&rates);
                let b = gtk::Box::builder().spacing(10).margin_top(10).margin_bottom(10).margin_start(12).margin_end(12).build();
                b.append(&dot);
                b.append(&text);
                b.append(&right);
                let row = gtk::ListBoxRow::builder().child(&b).activatable(false).focusable(false).build();
                self.list.append(&row);
                rows.push(IfaceRow { name: i.name.clone(), title, addrs, extra, dot, rates, spark, data });
            }
            *self.rows.borrow_mut() = rows;
        }
        let esc = |s: &str| gtk::glib::markup_escape_text(s).to_string();
        for (i, r) in ifaces.iter().zip(self.rows.borrow().iter()) {
            let up = i.state == "up" || (i.state == "unknown" && !i.addrs.is_empty());
            r.dot.set_markup(if up { "<span foreground='#22c55e'>●</span>" } else { "<span alpha='35%'>●</span>" });
            let mut t = format!("<b>{}</b>  <span alpha='60%' size='small'>{}</span>", esc(&i.name), i.kind);
            if i.default_route {
                t.push_str("  <span background='#16a34a' foreground='white' weight='bold' size='small'> INTERNET </span>");
            }
            if let Some(m) = &i.master {
                t.push_str(&format!("  <span alpha='60%' size='small'>→ {}</span>", esc(m)));
            }
            if !up {
                t.push_str("  <span alpha='50%' size='small'>down</span>");
            }
            r.title.set_markup(&t);
            let addrs: Vec<String> = i
                .addrs
                .iter()
                .map(|a| {
                    let ip = format!("{}/{}", esc(&a.ip), a.prefix);
                    let ip = if a.v6 { format!("<span alpha='70%' size='small'>{ip}</span>") } else { ip };
                    let is_ext = public_ip == Some(a.ip.as_str());
                    if a.public || is_ext {
                        format!("{ip} <span foreground='#16a34a' weight='bold' size='small'>external</span>")
                    } else {
                        ip
                    }
                })
                .collect();
            let mut addr_line = if addrs.is_empty() { "<span alpha='50%'>no address</span>".to_string() } else { addrs.join("   ") };
            // behind a router: the internet sees the public IP, not ours
            if i.default_route && !i.addrs.iter().any(|a| a.public || public_ip == Some(a.ip.as_str())) {
                if let Some(p) = public_ip {
                    addr_line.push_str(&format!("   <span foreground='#16a34a' size='small'>→ internet sees <b>{}</b> (NAT)</span>", esc(p)));
                }
            }
            r.addrs.set_markup(&addr_line);
            let mut extra = Vec::new();
            if !i.mac.is_empty() && i.mac != "00:00:00:00:00:00" {
                extra.push(i.mac.clone());
            }
            if let Some(s) = i.speed {
                extra.push(if s >= 1000 { format!("{} Gb/s", s as f64 / 1000.0) } else { format!("{s} Mb/s") });
            }
            if i.mtu > 0 {
                extra.push(format!("MTU {}", i.mtu));
            }
            extra.push(format!("total ↓ {} ↑ {}", crate::hostinfo::bytes(i.rx_total), crate::hostinfo::bytes(i.tx_total)));
            r.extra.set_label(&extra.join(" · "));
            r.rates.set_markup(&format!("<span foreground='#22c55e'>↓</span> {}  <span foreground='#f59e0b'>↑</span> {}", rate(i.rx.last()), rate(i.tx.last())));
            r.data.borrow_mut().series = vec![(i.rx.clone(), GREEN, true), (i.tx.clone(), AMBER, false)];
            r.spark.queue_draw();
        }
    }
}

/// Connected monitors with what their EDID and the desktop say.
pub struct MonitorList {
    pub root: gtk::Box,
    list: gtk::ListBox,
    shown: RefCell<String>,
}

impl MonitorList {
    pub fn new() -> MonitorList {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(8).build();
        let head = gtk::Box::builder().spacing(8).margin_start(4).build();
        head.append(&super::icons::header("video-display-symbolic"));
        head.append(&gtk::Label::builder().label("Monitors").css_classes(["heading"]).xalign(0.0).build());
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        root.append(&head);
        root.append(&list);
        MonitorList { root, list, shown: RefCell::default() }
    }

    /// `gpu_name(card)` names the GPU a connector belongs to.
    pub fn set(&self, mons: &[crate::hostdev::Monitor], gpu_name: impl Fn(Option<u32>) -> String) {
        use crate::hostdev::maker_name;
        self.root.set_visible(!mons.is_empty());
        let esc = |s: &str| gtk::glib::markup_escape_text(s).to_string();
        let rows: Vec<(String, String, String)> = mons
            .iter()
            .map(|m| {
                let e = m.edid.as_ref();
                let title = match e {
                    // "HP E241i", not "HP HP E241i"
                    Some(e) if !e.name.is_empty() && e.name.to_lowercase().starts_with(&maker_name(&e.maker).to_lowercase()) => e.name.clone(),
                    Some(e) if !e.name.is_empty() => format!("{} {}", maker_name(&e.maker), e.name),
                    Some(e) => format!("{} monitor {:04x}", maker_name(&e.maker), e.product),
                    None => "Monitor".into(),
                };
                let mut t = format!("<b>{}</b>  <span alpha='60%' size='small'>{} on {}</span>", esc(&title), esc(&m.connector), esc(&gpu_name(m.card)));
                if m.current.as_ref().is_some_and(|c| c.primary) {
                    t.push_str("  <span background='#7c3aed' foreground='white' weight='bold' size='small'> PRIMARY </span>");
                }
                if !m.enabled {
                    t.push_str("  <span alpha='50%' size='small'>off</span>");
                }
                let mut l1 = Vec::new();
                if let Some((w, h, hz)) = m.current.as_ref().and_then(|c| c.mode) {
                    l1.push(format!("<b>{w}×{h} @ {hz:.1} Hz</b> now"));
                }
                if let Some((w, h, hz)) = e.and_then(|e| e.native) {
                    l1.push(format!("native {w}×{h} @ {hz:.0} Hz"));
                } else if let Some(mode) = m.modes.first() {
                    l1.push(format!("native {mode}"));
                }
                if let Some((lo, hi)) = e.and_then(|e| e.refresh) {
                    l1.push(format!("{lo}–{hi} Hz"));
                }
                if let Some(e) = e.filter(|e| e.width_cm > 0 && e.height_cm > 0) {
                    let diag = ((e.width_cm as f64).powi(2) + (e.height_cm as f64).powi(2)).sqrt() / 2.54;
                    l1.push(format!("{diag:.1}″ ({}×{} cm)", e.width_cm, e.height_cm));
                }
                if let Some(b) = e.and_then(|e| e.bits) {
                    l1.push(format!("{b}-bit"));
                }
                let mut l2 = Vec::new();
                if let Some(c) = &m.current {
                    if let Some(s) = c.scale.filter(|s| (*s - 1.0).abs() > 0.001) {
                        l2.push(format!("scale {:.0}%", s * 100.0));
                    }
                    if let Some((x, y)) = c.pos {
                        l2.push(format!("at {x},{y}"));
                    }
                    if let Some(v) = &c.vrr {
                        l2.push(format!("adaptive sync {v}"));
                    }
                    if c.hdr == Some(true) {
                        l2.push("HDR on".into());
                    }
                }
                if let Some(e) = e {
                    if !e.input.is_empty() {
                        l2.push(e.input.to_string());
                    }
                    if e.year > 0 {
                        l2.push(format!("made {}", e.year));
                    }
                    if !e.serial.is_empty() {
                        l2.push(format!("serial {}", esc(&e.serial)));
                    }
                }
                if let Some(o) = &m.same_as {
                    l2.push(format!("same screen also on {} (second input)", esc(o)));
                }
                if m.modes.len() > 1 {
                    l2.push(format!("{} modes", m.modes.len()));
                }
                (t, l1.join(" · "), l2.join(" · "))
            })
            .collect();
        let key = format!("{rows:?}");
        if *self.shown.borrow() == key {
            return;
        }
        *self.shown.borrow_mut() = key;
        self.list.remove_all();
        for (t, l1, l2) in rows {
            let b = gtk::Box::builder().spacing(12).margin_top(10).margin_bottom(10).margin_start(12).margin_end(12).build();
            b.append(&gtk::Image::builder().icon_name("video-display-symbolic").pixel_size(28).valign(gtk::Align::Center).css_classes(["dim-label"]).build());
            let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(3).hexpand(true).build();
            for (m, cls) in [(t, None), (l1, None), (l2, Some("dim-label"))] {
                if m.is_empty() {
                    continue;
                }
                let l = gtk::Label::builder().use_markup(true).label(m).xalign(0.0).wrap(true).selectable(true).build();
                if let Some(c) = cls {
                    l.add_css_class(c);
                    l.add_css_class("caption");
                }
                text.append(&l);
            }
            b.append(&text);
            self.list.append(&gtk::ListBoxRow::builder().child(&b).activatable(false).focusable(false).build());
        }
    }
}

pub const CSS: &str = r#"
.public-ip { padding: 2px 10px; border-radius: 99px; background: alpha(#22c55e, 0.15); color: #16a34a; font-weight: 600; }
.graph-card { padding: 12px 14px 10px; }
.graph-value { font-size: 22px; font-weight: 800; }
.tile-label { font-size: 10px; font-weight: 700; }
.core-detail { background-color: @window_bg_color; box-shadow: 0 6px 28px rgba(0,0,0,0.28), 0 0 0 1px alpha(currentColor, 0.08); }
.core-tile { padding: 8px 10px 6px; border-radius: 8px; background-color: alpha(currentColor, 0.04); }
.core-num { font-size: 34px; font-weight: 800; opacity: 0.30; margin: 4px 10px; }
.core-tile .caption { font-size: 13px; }
"#;

#[cfg(test)]
mod tests {
    #[test]
    fn nice_maxima() {
        assert_eq!(super::nice_max(0.0), 1.0);
        assert_eq!(super::nice_max(3.2), 5.0);
        assert_eq!(super::nice_max(180.0), 200.0);
        assert_eq!(super::nice_max(1_100_000.0), 2_000_000.0);
    }
}

/// The Cores card opened up: one small graph per logical CPU, grouped
/// like the card (CCD 0, CCD 1…).
pub struct CoreDetail {
    pub root: gtk::Box,
    pub close: gtk::Button,
    summary: gtk::Label,
    body: gtk::Box,
    #[allow(clippy::type_complexity)]
    rows: RefCell<Vec<(gtk::Label, Vec<(gtk::DrawingArea, gtk::Label, Rc<RefCell<Data>>)>)>>,
    shape: RefCell<Vec<usize>>,
}

impl CoreDetail {
    pub fn new() -> CoreDetail {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["card", "graph-card", "core-detail"]).build();
        let head = gtk::Box::builder().spacing(8).build();
        let close = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text("Back (Esc)").css_classes(["flat", "circular"]).build();
        head.append(&close);
        head.append(&super::icons::header("view-grid-symbolic"));
        head.append(&gtk::Label::builder().label("Cores").css_classes(["heading"]).xalign(0.0).build());
        let summary = gtk::Label::builder().css_classes(["dim-label", "caption"]).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        head.append(&summary);
        root.append(&head);
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&body).build();
        root.append(&scroll);
        CoreDetail { root, close, summary, body, rows: RefCell::default(), shape: RefCell::default() }
    }

    /// Same groups as `CoreGrid::set`, plus each CPU's load history.
    pub fn set(&self, groups: &[(String, Vec<usize>)], load: &[f64], mhz: &[f64], hist: &[Ring]) {
        let shape: Vec<usize> = groups.iter().map(|g| g.1.len()).collect();
        if *self.shape.borrow() != shape {
            while let Some(c) = self.body.first_child() {
                self.body.remove(&c);
            }
            let mut rows = Vec::new();
            for (_, cpus) in groups {
                let header = gtk::Label::builder().xalign(0.0).css_classes(["caption-heading"]).use_markup(true).build();
                self.body.append(&header);
                let flow = gtk::FlowBox::builder()
                    .selection_mode(gtk::SelectionMode::None)
                    .homogeneous(true)
                    // same 4 per row in every CCD: big graphs
                    .min_children_per_line(4.min(cpus.len().max(1)) as u32)
                    .max_children_per_line(4)
                    .valign(gtk::Align::Start)
                    .column_spacing(10)
                    .row_spacing(10)
                    .build();
                let mut tiles = Vec::new();
                for &cpu in cpus {
                    let data = Rc::new(RefCell::new(Data { series: Vec::new(), scale: Scale::Fixed(100.0), mini: false }));
                    let area = gtk::DrawingArea::builder().content_width(150).content_height(130).hexpand(true).build();
                    {
                        let data = data.clone();
                        area.set_draw_func(move |a, cr, w, h| {
                            let _ = draw_chart(a, cr, w as f64, h as f64, &data.borrow());
                        });
                    }
                    let label = gtk::Label::builder().css_classes(["caption", "numeric"]).xalign(0.0).use_markup(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
                    let tile = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).css_classes(["core-tile"]).tooltip_text(format!("CPU {cpu}")).build();
                    tile.append(&label);
                    // the core number on the graph itself
                    let num = gtk::Label::builder().label(cpu.to_string()).css_classes(["core-num", "numeric"]).halign(gtk::Align::Start).valign(gtk::Align::Start).can_target(false).build();
                    let ov = gtk::Overlay::builder().child(&area).build();
                    ov.add_overlay(&num);
                    tile.append(&ov);
                    flow.insert(&tile, -1);
                    if let Some(c) = tile.parent() {
                        c.set_focusable(false);
                    }
                    tiles.push((area, label, data));
                }
                self.body.append(&flow);
                rows.push((header, tiles));
            }
            *self.rows.borrow_mut() = rows;
            *self.shape.borrow_mut() = shape;
        }
        let all: Vec<f64> = mhz.iter().copied().filter(|m| *m > 0.0).collect();
        let total = if load.is_empty() { 0.0 } else { load.iter().sum::<f64>() / load.len() as f64 };
        let top = all.iter().copied().fold(0.0, f64::max);
        self.summary.set_label(&format!(
            "{} threads · {total:.0}% average{} · last 60 seconds",
            load.len(),
            if top > 0.0 { format!(" · up to {:.2} GHz", top / 1000.0) } else { String::new() }
        ));
        for ((title, cpus), (header, tiles)) in groups.iter().zip(self.rows.borrow().iter()) {
            let avg = if cpus.is_empty() { 0.0 } else { cpus.iter().map(|c| load.get(*c).copied().unwrap_or(0.0)).sum::<f64>() / cpus.len() as f64 };
            let clocks: Vec<f64> = cpus.iter().filter_map(|c| mhz.get(*c).copied()).filter(|m| *m > 0.0).collect();
            let clock = if clocks.is_empty() { String::new() } else { format!(" · {:.2} GHz avg", clocks.iter().sum::<f64>() / clocks.len() as f64 / 1000.0) };
            header.set_markup(&format!("{title}  <span alpha='60%'>{avg:.0}%{clock}</span>"));
            for ((area, label, data), cpu) in tiles.iter().zip(cpus) {
                let l = load.get(*cpu).copied().unwrap_or(0.0);
                let ghz = mhz.get(*cpu).copied().filter(|m| *m > 0.0).map(|m| format!(" · {:.2} GHz", m / 1000.0)).unwrap_or_default();
                // the CPU number sits on the graph; the label keeps load and clock
                label.set_markup(&format!("<b>{l:.0}%</b><span alpha='70%'>{ghz}</span>"));
                let ring = hist.get(*cpu).cloned().unwrap_or_default();
                data.borrow_mut().series = vec![(ring, heat(l), true)];
                area.queue_draw();
            }
        }
    }
}

/// A GPU card opened up, like Windows Task Manager's GPU page: a big graph
/// per engine (3D, Compute, Copy, Video…), memory, then power, temperature,
/// clocks and fan.
pub struct GpuDetail {
    pub root: gtk::Box,
    pub close: gtk::Button,
    title: gtk::Label,
    summary: gtk::Label,
    facts: gtk::Label,
    engines: gtk::FlowBox,
    memory: gtk::FlowBox,
    sensors: gtk::FlowBox,
    /// (key, card) per section; rebuilt when another GPU is shown
    cards: RefCell<Vec<(String, Graph)>>,
    shown: RefCell<String>,
}

fn big_flow(per_row: u32) -> gtk::FlowBox {
    gtk::FlowBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .homogeneous(true)
        .min_children_per_line(per_row)
        .max_children_per_line(per_row)
        .valign(gtk::Align::Start)
        .column_spacing(10)
        .row_spacing(10)
        .build()
}

fn section(title: &str) -> gtk::Label {
    gtk::Label::builder().label(title).xalign(0.0).css_classes(["caption-heading"]).margin_top(4).build()
}

impl GpuDetail {
    pub fn new() -> GpuDetail {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["card", "graph-card", "core-detail"]).build();
        let head = gtk::Box::builder().spacing(8).build();
        let close = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text("Back (Esc)").css_classes(["flat", "circular"]).build();
        head.append(&close);
        head.append(&super::icons::header("video-display-symbolic"));
        let title = gtk::Label::builder().css_classes(["heading"]).xalign(0.0).build();
        head.append(&title);
        let summary = gtk::Label::builder().css_classes(["dim-label", "caption"]).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        head.append(&summary);
        root.append(&head);
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).build();
        let (engines, memory, sensors) = (big_flow(2), big_flow(2), big_flow(2));
        body.append(&section("Engines"));
        body.append(&engines);
        body.append(&section("Memory"));
        body.append(&memory);
        body.append(&section("Power, temperature, clocks"));
        body.append(&sensors);
        let facts = gtk::Label::builder().xalign(0.0).wrap(true).use_markup(true).selectable(true).css_classes(["caption"]).margin_top(4).build();
        body.append(&facts);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&body).build();
        root.append(&scroll);
        GpuDetail { root, close, title, summary, facts, engines, memory, sensors, cards: RefCell::default(), shown: RefCell::default() }
    }

    fn card(&self, flow: &gtk::FlowBox, key: &str, title: &str, icon: &str, scale: Scale) -> Graph {
        if let Some((_, g)) = self.cards.borrow().iter().find(|c| c.0 == key) {
            return g.clone();
        }
        let g = Graph::new(title, icon, scale);
        g.set_chart_height(170);
        flow.insert(&g.root, -1);
        if let Some(c) = g.root.parent() {
            c.set_focusable(false);
        }
        self.cards.borrow_mut().push((key.to_string(), g.clone()));
        g
    }

    /// Show GPU `g`; `name` is its display name, `facts` the card's details (markup).
    pub fn set(&self, g: &crate::hostdev::Gpu, name: &str, facts: &str) {
        if *self.shown.borrow() != g.pci {
            for f in [&self.engines, &self.memory, &self.sensors] {
                while let Some(c) = f.first_child() {
                    f.remove(&c);
                }
            }
            self.cards.borrow_mut().clear();
            *self.shown.borrow_mut() = g.pci.clone();
        }
        self.title.set_label(name);
        self.summary.set_label(&if g.live { format!("{:.0}% load · last 60 seconds", g.busy.last()) } else { g.note.clone() });
        self.facts.set_markup(facts);
        let h = &g.hist;

        // engines
        for (i, (e, ring)) in h.engines.iter().enumerate() {
            let c = self.card(&self.engines, &format!("e:{e}"), e, "video-display-symbolic", Scale::Fixed(100.0));
            let now = g.engines.iter().find(|x| x.0 == *e).map(|x| x.1).unwrap_or(0.0);
            c.set_value(&format!("{now:.0}%"), "");
            let col = [VIOLET, BLUE, TEAL, PINK, ORANGE, GREEN, AMBER, CYAN][i % 8];
            c.set(vec![(e.as_str(), ring, col, true)]);
        }
        self.engines.set_visible(!h.engines.is_empty());

        // memory
        let gib = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
        if g.vram_total > 0 {
            let c = self.card(&self.memory, "vram", "Dedicated memory (VRAM)", "media-flash-symbolic", Scale::Fixed(gib(g.vram_total)));
            let pct = g.vram_used as f64 * 100.0 / g.vram_total.max(1) as f64;
            c.set_value(&crate::hostinfo::bytes(g.vram_used), &format!("of {} · {pct:.0}%", crate::hostinfo::bytes(g.vram_total)));
            c.set(vec![("VRAM", &h.vram_gib, CYAN, true)]);
        }
        if g.gtt_total > 0 {
            let c = self.card(&self.memory, "gtt", "Shared memory (system RAM)", "media-flash-symbolic", Scale::Fixed(gib(g.gtt_total)));
            c.set_value(&crate::hostinfo::bytes(g.gtt_used), &format!("of {}", crate::hostinfo::bytes(g.gtt_total)));
            c.set(vec![("Shared", &h.shared_gib, TEAL, true)]);
        }
        self.memory.set_visible(g.vram_total > 0 || g.gtt_total > 0);

        // sensors
        if !g.power.0.is_empty() {
            let scale = match g.power_limit {
                Some(l) => Scale::Fixed(l),
                None => Scale::Auto { min: 20.0 },
            };
            let c = self.card(&self.sensors, "power", "Power", "battery-full-charged-symbolic", scale);
            let limit = g.power_limit.map(|l| format!("of {l:.0} W limit")).unwrap_or_default();
            c.set_value(&format!("{:.0} W", g.power.last()), &limit);
            c.set(vec![("Power", &g.power, AMBER, true)]);
        }
        if !h.temp.0.is_empty() {
            let c = self.card(&self.sensors, "temp", "Temperature", "weather-clear-symbolic", Scale::Range { span: 20.0 });
            c.set_value(&format!("{:.0} °C", h.temp.last()), "");
            c.set(vec![("GPU", &h.temp, RED, false)]);
        }
        if !h.core_mhz.0.is_empty() || !h.mem_mhz.0.is_empty() {
            let c = self.card(&self.sensors, "clock", "Clocks", "power-profile-performance-symbolic", Scale::Auto { min: 500.0 });
            let mut v = Vec::new();
            if let Some(m) = g.core_mhz {
                v.push(format!("core {m:.0} MHz"));
            }
            if let Some(m) = g.mem_mhz {
                v.push(format!("memory {m:.0} MHz"));
            }
            c.set_value(&g.core_mhz.map(|m| format!("{:.2} GHz", m / 1000.0)).unwrap_or_else(|| "—".into()), &v.join(" · "));
            let mut lines = Vec::new();
            if !h.core_mhz.0.is_empty() {
                lines.push(("Core", &h.core_mhz, VIOLET, false));
            }
            if !h.mem_mhz.0.is_empty() {
                lines.push(("Memory", &h.mem_mhz, PINK, false));
            }
            c.set(lines);
        }
        if !h.fan.0.is_empty() {
            let c = self.card(&self.sensors, "fan", "Fan", "emblem-synchronizing-symbolic", Scale::Fixed(100.0));
            c.set_value(&format!("{:.0}%", h.fan.last()), "");
            c.set(vec![("Fan", &h.fan, BLUE, true)]);
        }
    }
}

/// One big card in a ListDetail.
pub struct DetailItem {
    /// stays the same for the same thing (interface or disk name)
    pub key: String,
    pub title: String,
    pub icon: &'static str,
    pub scale: Scale,
    pub value: String,
    pub detail: String,
    /// facts under the value (markup)
    pub stats: String,
    pub series: Vec<(String, Ring, Rgb, bool)>,
}

/// A card opened up into big graphs, one card per thing: every network
/// interface, or every disk (active time and transfer rate).
pub struct ListDetail {
    pub root: gtk::Box,
    pub close: gtk::Button,
    /// the header row (back, icon, title, summary) for extra buttons
    pub head: gtk::Box,
    summary: gtk::Label,
    flow: gtk::FlowBox,
    cards: RefCell<Vec<(String, Graph)>>,
}

impl ListDetail {
    pub fn new(title: &str, icon: &str) -> ListDetail {
        let root = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(10).css_classes(["card", "graph-card", "core-detail"]).build();
        let head = gtk::Box::builder().spacing(8).build();
        let close = gtk::Button::builder().icon_name("go-previous-symbolic").tooltip_text("Back (Esc)").css_classes(["flat", "circular"]).build();
        head.append(&close);
        head.append(&super::icons::header(icon));
        head.append(&gtk::Label::builder().label(title).css_classes(["heading"]).xalign(0.0).build());
        let summary = gtk::Label::builder().css_classes(["dim-label", "caption"]).xalign(0.0).hexpand(true).ellipsize(gtk::pango::EllipsizeMode::End).build();
        head.append(&summary);
        root.append(&head);
        let flow = big_flow(2);
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).vexpand(true).child(&flow).build();
        root.append(&scroll);
        ListDetail { root, close, head, summary, flow, cards: RefCell::default() }
    }

    pub fn set(&self, summary: &str, items: &[DetailItem]) {
        self.summary.set_label(summary);
        let keys: Vec<&str> = items.iter().map(|i| i.key.as_str()).collect();
        if self.cards.borrow().iter().map(|c| c.0.as_str()).ne(keys.iter().copied()) {
            while let Some(c) = self.flow.first_child() {
                self.flow.remove(&c);
            }
            let mut cards = Vec::new();
            for it in items {
                let g = Graph::new(&it.title, it.icon, it.scale);
                g.set_chart_height(170);
                self.flow.insert(&g.root, -1);
                if let Some(c) = g.root.parent() {
                    c.set_focusable(false);
                }
                cards.push((it.key.clone(), g));
            }
            *self.cards.borrow_mut() = cards;
        }
        for (it, (_, g)) in items.iter().zip(self.cards.borrow().iter()) {
            g.set_title(&it.title);
            g.set_value(&it.value, &it.detail);
            g.set_stats(&it.stats);
            g.set(it.series.iter().map(|(n, r, c, f)| (n.as_str(), r, *c, *f)).collect());
        }
    }
}
