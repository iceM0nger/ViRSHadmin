//! Stats tab: live graphs for the selected VM (see `vmstats.rs`).

use adw::prelude::*;
use gtk::glib;

use super::graph::{self, CoreGrid, Graph, Scale};
use super::info::{rate, widen};
use crate::hostinfo::bytes;
use crate::vmstats::VmHistory;

pub struct StatsView {
    pub root: adw::PreferencesPage,
    off: adw::StatusPage,
    body: gtk::Box,
    cpu: Graph,
    vcpus: CoreGrid,
    mem: Graph,
    disk: Graph,
    net: Graph,
}

impl StatsView {
    pub fn new() -> StatsView {
        let root = adw::PreferencesPage::new();
        let group = adw::PreferencesGroup::builder().title("Live").description("This VM, updated every second · last 60 seconds").build();
        let off = adw::StatusPage::builder()
            .icon_name("media-playback-stop-symbolic")
            .title("Not running")
            .description("Start the VM to see its live CPU, memory, disk and network use.")
            .build();
        let v = StatsView {
            cpu: Graph::new("Processor", "power-profile-performance-symbolic", Scale::Fixed(100.0)),
            vcpus: CoreGrid::titled("vCPUs", "vCPU"),
            mem: Graph::new("Memory", "media-flash-symbolic", Scale::Auto { min: 256.0 * 1048576.0 }),
            disk: Graph::new("Disks", "drive-harddisk-symbolic", Scale::Auto { min: 1024.0 * 1024.0 }),
            net: Graph::new("Network", "network-transmit-receive-symbolic", Scale::Auto { min: 64.0 * 1024.0 }),
            body: gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).visible(false).build(),
            off,
            root,
        };
        let flow = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .homogeneous(true)
            .min_children_per_line(1)
            .max_children_per_line(2)
            .column_spacing(12)
            .row_spacing(12)
            .build();
        for w in [&v.cpu.root, &v.mem.root, &v.disk.root, &v.net.root] {
            w.set_width_request(280);
            flow.insert(w, -1);
        }
        let mut c = flow.first_child();
        while let Some(w) = c {
            w.set_focusable(false);
            c = w.next_sibling();
        }
        v.body.append(&v.vcpus.root);
        v.body.append(&flow);
        let col = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
        col.append(&v.off);
        col.append(&v.body);
        group.add(&col);
        v.root.add(&group);
        widen(v.root.upcast_ref(), 1080);
        v
    }

    /// `place`: where the vCPUs sit on the host ("on host CPUs 0-7 · CCD 0…").
    pub fn update(&self, h: &VmHistory, running: bool, place: &str) {
        self.off.set_visible(!running);
        self.body.set_visible(running);
        if !running || !h.ready {
            return;
        }
        let Some(last) = &h.last else { return };
        let n = h.vcpu.len();

        // processor
        self.cpu.set_value(
            &format!("{:.0}%", h.cpu.last()),
            &format!("of its {} vCPU{} · {:.1}% of the host", last.vcpu_ns.len().max(n), if n == 1 { "" } else { "s" }, h.host_cpu.last()),
        );
        // only meaningful when libvirt reports per-vCPU times
        let vcpu_times = h.vcpu.iter().any(|v| *v > 0.0) || h.cpu.last() < 0.5;
        self.cpu.set_stats(&if vcpu_times { format!("QEMU's own threads (emulator, I/O): {:.0}% of one core", h.overhead.last()) } else { String::new() });
        self.cpu.set(vec![("Guest", &h.cpu, graph::VIOLET, true)]);

        // per vCPU tiles
        self.vcpus.root.set_visible(n > 0);
        if n > 0 {
            let title = if place.is_empty() { format!("{n} vCPUs") } else { format!("{n} vCPUs · {}", glib::markup_escape_text(place)) };
            self.vcpus.set(&[(title, (0..n).collect())], &h.vcpu, &[]);
        }

        // memory
        let total = last.mem_cur_kib * 1024;
        match last.mem.as_ref().and_then(|m| m.guest_used()) {
            Some(used) => {
                let used = used * 1024;
                self.mem.set_value(&bytes(used), &format!("used inside the guest, of {}", bytes(total)));
            }
            None => self.mem.set_value(&bytes(total), "given to the guest (no balloon stats from inside)"),
        }
        let rss = last.mem.as_ref().and_then(|m| m.rss).map(|k| k * 1024);
        let mut st = vec![];
        if let Some(r) = rss {
            st.push(format!("QEMU process on the host: {}", bytes(r)));
        }
        if last.mem_max_kib > last.mem_cur_kib {
            st.push(format!("ballooned down from {}", bytes(last.mem_max_kib * 1024)));
        }
        if let Some(c) = last.mem.as_ref().and_then(|m| m.caches) {
            st.push(format!("guest disk cache {}", bytes(c * 1024)));
        }
        self.mem.set_stats(&glib::markup_escape_text(&st.join(" · ")));
        let mut series = Vec::new();
        if last.mem.as_ref().and_then(|m| m.guest_used()).is_some() {
            series.push(("Guest used", &h.guest_used, graph::CYAN, true));
        }
        if rss.is_some() {
            series.push(("On host", &h.rss, graph::TEAL, false));
        }
        self.mem.set(series);

        // disks and network
        match last.disk {
            Some(_) => {
                self.disk.set_value(&format!("R {}", rate(h.disk_r.last())), &format!("W {}", rate(h.disk_w.last())));
                self.disk.set(vec![("Read", &h.disk_r, graph::BLUE, true), ("Write", &h.disk_w, graph::PINK, true)]);
            }
            None => self.disk.set_value("—", "no disk counters"),
        }
        match last.net {
            Some(_) => {
                self.net.set_value(&format!("↓ {}", rate(h.net_rx.last())), &format!("↑ {}", rate(h.net_tx.last())));
                self.net.set(vec![("Down", &h.net_rx, graph::GREEN, true), ("Up", &h.net_tx, graph::AMBER, true)]);
            }
            None => self.net.set_value("—", "no network card, or it's passed through"),
        }
    }
}
