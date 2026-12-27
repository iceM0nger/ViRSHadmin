//! The right-hand side: one VM, as forms instead of XML.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use anyhow::Result;
use gtk::{gio, glib};
use xmltree::Element;

use super::{App, dialogs, fmt_kib};
use crate::backend::{Action, DiskImages, SnapInfo, VmState, VmSummary};
use crate::domxml::{self, VmConfig};

const CPU_MODES: &[(&str, &str)] = &[
    ("", "Hypervisor default"),
    ("host-passthrough", "Host passthrough (fastest)"),
    ("host-model", "Host model (migratable)"),
    ("maximum", "Maximum"),
    ("custom", "Custom model"),
];
const THREADS: &[(&str, &str)] = &[("1", "1 (no SMT)"), ("2", "2 (SMT)")];
const BOOT: &[(&str, &str)] = &[("hd", "Hard disk"), ("cdrom", "CD/DVD"), ("network", "Network (PXE)")];
const GRAPHICS: &[(&str, &str)] = &[("spice", "SPICE"), ("vnc", "VNC"), ("none", "None (headless / GPU passthrough)")];
const VIDEO: &[(&str, &str)] = &[
    ("virtio", "VirtIO"),
    ("qxl", "QXL"),
    ("vga", "VGA"),
    ("bochs", "Bochs"),
    ("ramfb", "ramfb"),
    ("none", "None"),
];

fn combo(title: &str, opts: &[(&str, &str)]) -> adw::ComboRow {
    let labels: Vec<&str> = opts.iter().map(|o| o.1).collect();
    adw::ComboRow::builder().title(title).model(&gtk::StringList::new(&labels)).build()
}

fn combo_set(c: &adw::ComboRow, opts: &[(&str, &str)], v: &str) {
    c.set_selected(opts.iter().position(|o| o.0 == v).map(|i| i as u32).unwrap_or(gtk::INVALID_LIST_POSITION));
}

/// Selected key, or `orig` if the current value isn't one we know.
fn combo_get(c: &adw::ComboRow, opts: &[(&str, &str)], orig: &str) -> String {
    opts.get(c.selected() as usize).map(|o| o.0.to_string()).unwrap_or_else(|| orig.to_string())
}

fn icon_button(icon: &str, tip: &str) -> gtk::Button {
    gtk::Button::builder().icon_name(icon).tooltip_text(tip).valign(gtk::Align::Center).css_classes(["flat"]).build()
}

pub struct VmPage {
    pub root: adw::ToolbarView,
    stack: adw::ViewStack,
    actions: gio::SimpleActionGroup,
    name: RefCell<String>,
    xml_root: RefCell<Option<Element>>,
    cfg: RefCell<Option<VmConfig>>,
    updating: Cell<bool>,
    state: Cell<Option<VmState>>,

    pub info: Rc<super::info::InfoView>,
    hooks: Rc<super::hooks_view::HooksView>,
    stats: super::stats::StatsView,
    vmhist: RefCell<crate::vmstats::VmHistory>,
    /// disk targets and NIC devices of the running VM, read once per run
    stat_targets: RefCell<Option<(Vec<String>, Vec<String>)>>,
    /// a sample is in flight since…
    stat_busy: Cell<Option<std::time::Instant>>,
    /// names of the passed-through devices, from the last load
    dev_names: RefCell<DevNames>,
    title: adw::WindowTitle,
    pill: gtk::Label,
    start_btn: gtk::Button,
    banner: adw::Banner,

    ov_state: adw::ActionRow,
    ov_cpu: adw::ActionRow,
    cpu_bar: gtk::LevelBar,
    ov_mem: adw::ActionRow,
    ov_ip: adw::ActionRow,
    ov_autostart: adw::SwitchRow,
    ov_page: adw::PreferencesPage,
    ov_groups: RefCell<Vec<adw::PreferencesGroup>>,
    ov_text: Rc<RefCell<String>>,

    hw_name: adw::EntryRow,
    hw_title: adw::EntryRow,
    hw_desc: adw::EntryRow,
    hw_vcpus: adw::SpinRow,
    hw_threads: adw::ComboRow,
    hw_cpu_mode: adw::ComboRow,
    hw_mem: adw::SpinRow,
    hw_fw: adw::ActionRow,
    hw_boot: adw::ComboRow,
    hw_bootmenu: adw::SwitchRow,
    hw_graphics: adw::ComboRow,
    hw_video: adw::ComboRow,
    hw_apply: gtk::Button,
    hw_revert: gtk::Button,

    g_disks: adw::PreferencesGroup,
    g_nics: adw::PreferencesGroup,
    g_pci: adw::PreferencesGroup,
    g_fs: adw::PreferencesGroup,
    dev_rows: RefCell<Vec<(adw::PreferencesGroup, gtk::Widget)>>,
    /// I/O graphs inside the disk drop-downs, by target (vda…)
    disk_graphs: RefCell<Vec<(String, super::graph::Graph)>>,

    g_snaps: adw::PreferencesGroup,
    snap_rows: RefCell<Vec<adw::ActionRow>>,

    xml_view: gtk::TextView,
    xml_apply: gtk::Button,
    xml_reload: gtk::Button,
}

impl VmPage {
    pub fn new() -> Self {
        let stack = adw::ViewStack::new();

        // ---------------------------------------------------- header
        let pill = gtk::Label::builder().css_classes(["pill", "state-off"]).valign(gtk::Align::Center).build();
        let start_btn = gtk::Button::builder().icon_name("media-playback-start-symbolic").tooltip_text("Start").action_name("vm.start").build();
        let stop_btn = gtk::Button::builder().icon_name("system-shutdown-symbolic").tooltip_text("Shut down (ACPI)").action_name("vm.shutdown").build();
        let power_menu = gio::Menu::new();
        power_menu.append(Some("Reboot"), Some("vm.reboot"));
        power_menu.append(Some("Pause"), Some("vm.pause"));
        let hard = gio::Menu::new();
        hard.append(Some("Reset (hard)"), Some("vm.reset"));
        hard.append(Some("Force off"), Some("vm.force-off"));
        power_menu.append_section(None, &hard);
        let power_btn = gtk::MenuButton::builder().icon_name("pan-down-symbolic").menu_model(&power_menu).tooltip_text("More power options").build();
        let power_box = gtk::Box::builder().css_classes(["linked"]).build();
        power_box.append(&stop_btn);
        power_box.append(&power_btn);
        let console_btn = gtk::Button::builder().icon_name("video-display-symbolic").tooltip_text("Open console (virt-viewer)").action_name("vm.console").build();
        let more = gio::Menu::new();
        more.append(Some("Take snapshot…"), Some("vm.snapshot"));
        let danger = gio::Menu::new();
        danger.append(Some("Delete VM…"), Some("vm.delete"));
        more.append_section(None, &danger);
        let more_btn = gtk::MenuButton::builder().icon_name("view-more-symbolic").menu_model(&more).build();

        let header = adw::HeaderBar::new();
        // VM name in the header; the tabs get their own row below, so all
        // seven fit with their labels (they were cut to "…" in the header)
        let title = adw::WindowTitle::new("", "");
        header.set_title_widget(Some(&title));
        let switcher = adw::ViewSwitcher::builder().stack(&stack).policy(adw::ViewSwitcherPolicy::Wide).halign(gtk::Align::Center).build();
        let tabs_bar = gtk::Box::builder().css_classes(["tabs-bar"]).build();
        tabs_bar.append(&gtk::ScrolledWindow::builder()
            .child(&switcher)
            .hscrollbar_policy(gtk::PolicyType::Automatic)
            .vscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build());
        header.pack_start(&start_btn);
        header.pack_start(&power_box);
        header.pack_start(&pill);
        header.pack_end(&more_btn);
        header.pack_end(&console_btn);

        let banner = adw::Banner::new("The VM is running — hardware changes are saved now and apply after a full shut down and start.");

        // ---------------------------------------------------- info (host)
        let info = super::info::InfoView::new(Some("The machine this VM runs on"));
        stack.add_titled_with_icon(&info.root, Some("info"), "Info", "computer-symbolic");

        // ---------------------------------------------------- overview
        let ov_state = adw::ActionRow::builder().title("State").build();
        let cpu_bar = gtk::LevelBar::builder().min_value(0.0).max_value(100.0).width_request(160).valign(gtk::Align::Center).build();
        let ov_cpu = adw::ActionRow::builder().title("CPU usage").build();
        ov_cpu.add_suffix(&cpu_bar);
        let ov_mem = adw::ActionRow::builder().title("Memory").build();
        let ov_ip = adw::ActionRow::builder().title("IP address").subtitle_selectable(true).build();
        let ov_autostart = adw::SwitchRow::builder().title("Start with host").subtitle("Autostart when libvirt starts").build();
        for r in [&ov_state, &ov_cpu, &ov_mem, &ov_ip] {
            r.add_css_class("property");
        }
        let g_status = adw::PreferencesGroup::builder().title("Status").build();
        g_status.add(&ov_state);
        g_status.add(&ov_cpu);
        g_status.add(&ov_mem);
        g_status.add(&ov_ip);
        g_status.add(&ov_autostart);
        let ov_text: Rc<RefCell<String>> = Rc::default();
        let ov_copy = gtk::Button::builder()
            .icon_name("edit-copy-symbolic")
            .tooltip_text("Copy everything about this VM as text (for forum posts and bug reports)")
            .css_classes(["flat"])
            .build();
        {
            let t = ov_text.clone();
            ov_copy.connect_clicked(move |b| {
                b.clipboard().set_text(&t.borrow());
                if let Some(o) = b.ancestor(adw::ToastOverlay::static_type()).and_downcast::<adw::ToastOverlay>() {
                    o.add_toast(adw::Toast::new("VM details copied"));
                }
            });
        }
        g_status.set_header_suffix(Some(&ov_copy));
        let ov_page = adw::PreferencesPage::new();
        ov_page.add(&g_status);
        super::info::widen(ov_page.upcast_ref(), 900);
        stack.add_titled_with_icon(&ov_page, Some("overview"), "Overview", "dialog-information-symbolic");

        // ---------------------------------------------------- hardware
        let hw_name = adw::EntryRow::builder().title("Name").build();
        let hw_title = adw::EntryRow::builder().title("Display title (optional)").build();
        let hw_desc = adw::EntryRow::builder().title("Notes (optional)").build();
        let g_gen = adw::PreferencesGroup::builder().title("General").build();
        g_gen.add(&hw_name);
        g_gen.add(&hw_title);
        g_gen.add(&hw_desc);

        let hw_vcpus = adw::SpinRow::with_range(1.0, 512.0, 1.0);
        hw_vcpus.set_title("vCPUs");
        let hw_threads = combo("Threads per core", THREADS);
        hw_threads.set_subtitle("2 mirrors an SMT host; vCPUs must be even");
        let hw_cpu_mode = combo("CPU model", CPU_MODES);
        let hw_mem = adw::SpinRow::with_range(0.25, 4096.0, 0.5);
        hw_mem.set_digits(2);
        hw_mem.set_title("Memory (GiB)");
        let g_cpu = adw::PreferencesGroup::builder().title("CPU and memory").build();
        g_cpu.add(&hw_vcpus);
        g_cpu.add(&hw_threads);
        g_cpu.add(&hw_cpu_mode);
        g_cpu.add(&hw_mem);

        let hw_fw = adw::ActionRow::builder().title("Firmware").build();
        hw_fw.add_css_class("property");
        let hw_boot = combo("Boot from", BOOT);
        let hw_bootmenu = adw::SwitchRow::builder().title("Show boot menu").build();
        let g_boot = adw::PreferencesGroup::builder().title("Boot").build();
        g_boot.add(&hw_fw);
        g_boot.add(&hw_boot);
        g_boot.add(&hw_bootmenu);

        let hw_graphics = combo("Display", GRAPHICS);
        let hw_video = combo("Video card", VIDEO);
        let g_disp = adw::PreferencesGroup::builder().title("Display").build();
        g_disp.add(&hw_graphics);
        g_disp.add(&hw_video);

        let hw_pp = adw::PreferencesPage::new();
        hw_pp.set_vexpand(true);
        let hooks = Rc::new(super::hooks_view::HooksView::new());
        for g in [&g_gen, &g_cpu, &g_boot, &g_disp, &hooks.group] {
            hw_pp.add(g);
        }
        let hw_apply = gtk::Button::builder().label("Apply").css_classes(["suggested-action"]).build();
        let hw_revert = gtk::Button::builder().label("Revert").build();
        let hw_bar = gtk::ActionBar::new();
        hw_bar.pack_end(&hw_apply);
        hw_bar.pack_end(&hw_revert);
        let hw_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        hw_box.append(&hw_pp);
        hw_box.append(&hw_bar);
        stack.add_titled_with_icon(&hw_box, Some("hardware"), "Hardware", "preferences-system-symbolic");

        // ---------------------------------------------------- devices
        let g_disks = adw::PreferencesGroup::builder().title("Disks and CD/DVD").build();
        let g_nics = adw::PreferencesGroup::builder().title("Network").build();
        let g_pci = adw::PreferencesGroup::builder()
            .title("Passthrough")
            .description("Host devices handed to the VM: PCI (GPU, NVMe, USB controllers…) and single USB devices (headset, DVD drive, gamepad…)")
            .build();
        let g_fs = adw::PreferencesGroup::builder().title("Shared folders").build();
        let dev_page = adw::PreferencesPage::new();
        dev_page.add(&g_disks);
        dev_page.add(&g_nics);
        dev_page.add(&g_pci);
        dev_page.add(&g_fs);
        stack.add_titled_with_icon(&dev_page, Some("devices"), "Devices", "drive-harddisk-symbolic");

        // ---------------------------------------------------- snapshots
        let g_snaps = adw::PreferencesGroup::builder().title("Snapshots").build();
        let snap_add = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text("Take snapshot").css_classes(["flat"]).action_name("vm.snapshot").build();
        g_snaps.set_header_suffix(Some(&snap_add));
        let snap_page = adw::PreferencesPage::new();
        snap_page.add(&g_snaps);
        stack.add_titled_with_icon(&snap_page, Some("snapshots"), "Snapshots", "camera-photo-symbolic");

        // ---------------------------------------------------- raw XML
        let xml_view = gtk::TextView::builder().monospace(true).css_classes(["xml-view"]).wrap_mode(gtk::WrapMode::None).build();
        let xml_scroll = gtk::ScrolledWindow::builder().child(&xml_view).vexpand(true).build();
        let xml_apply = gtk::Button::builder().label("Save XML").css_classes(["destructive-action"]).build();
        let xml_reload = gtk::Button::builder().label("Reload").build();
        let xml_bar = gtk::ActionBar::new();
        xml_bar.pack_start(&gtk::Label::builder().label("Escape hatch: edits here go straight to libvirt.").css_classes(["dim-label"]).build());
        xml_bar.pack_end(&xml_apply);
        xml_bar.pack_end(&xml_reload);
        let xml_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        xml_box.append(&xml_scroll);
        xml_box.append(&xml_bar);
        let stats = super::stats::StatsView::new();
        stack.add_titled_with_icon(&stats.root, Some("stats"), "Stats", "power-profile-balanced-symbolic");
        stack.add_titled_with_icon(&xml_box, Some("xml"), "XML", "text-x-generic-symbolic");

        let root = adw::ToolbarView::new();
        root.add_top_bar(&header);
        root.add_top_bar(&tabs_bar);
        root.add_top_bar(&banner);
        root.set_content(Some(&stack));
        // Info is first in the tab row, but a VM opens on its Overview
        stack.set_visible_child_name("overview");

        let actions = gio::SimpleActionGroup::new();
        root.insert_action_group("vm", Some(&actions));

        VmPage {
            root,
            stack,
            actions,
            name: RefCell::new(String::new()),
            xml_root: RefCell::new(None),
            cfg: RefCell::new(None),
            updating: Cell::new(false),
            state: Cell::new(None),
            info,
            hooks,
            stats,
            vmhist: RefCell::default(),
            stat_targets: RefCell::default(),
            stat_busy: Cell::new(None),
            dev_names: RefCell::default(),
            title,
            pill,
            start_btn,
            banner,
            ov_state,
            ov_cpu,
            cpu_bar,
            ov_mem,
            ov_ip,
            ov_autostart,
            ov_page,
            ov_groups: RefCell::default(),
            ov_text,
            hw_name,
            hw_title,
            hw_desc,
            hw_vcpus,
            hw_threads,
            hw_cpu_mode,
            hw_mem,
            hw_fw,
            hw_boot,
            hw_bootmenu,
            hw_graphics,
            hw_video,
            hw_apply,
            hw_revert,
            g_disks,
            g_nics,
            g_pci,
            g_fs,
            dev_rows: RefCell::new(Vec::new()),
            disk_graphs: RefCell::new(Vec::new()),
            g_snaps,
            snap_rows: RefCell::new(Vec::new()),
            xml_view,
            xml_apply,
            xml_reload,
        }
    }

    pub fn name(&self) -> String {
        self.name.borrow().clone()
    }

    /// The shown VM's state, as of the last refresh.
    pub fn state(&self) -> Option<VmState> {
        self.state.get()
    }

    pub fn show_tab(&self, i: i32) {
        let names = ["info", "overview", "hardware", "devices", "snapshots", "stats", "xml"];
        if let Some(n) = names.get((i - 1).max(0) as usize) {
            self.stack.set_visible_child_name(n);
        }
    }

    pub fn cfg_snapshot(&self) -> Option<VmConfig> {
        self.cfg.borrow().clone()
    }

    /// Connect signals; called once the App exists.
    pub fn wire(&self, app: &Rc<App>) {
        self.hooks.wire(app);
        let power = |id: &str, a: Action, msg: &'static str| {
            let act = gio::SimpleAction::new(id, None);
            let app = app.clone();
            act.connect_activate(move |_, _| {
                let name = app.vm.name();
                // a disk mounted on this PC and the VM writing to it would wreck it
                if matches!(a, Action::Start | Action::Resume) {
                    let m = crate::vdisk::mounts_of(&name);
                    if !m.is_empty() {
                        let list = m.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
                        app.error("Unmount its disks first", &anyhow::anyhow!("mounted on this PC: {list}. Unmount them on the Devices tab, then start the VM."));
                        return;
                    }
                }
                app.run(
                    move |b| b.action(&name, a),
                    move |app, r| match r {
                        Ok(()) => {
                            app.toast(msg);
                            app.refresh();
                        }
                        Err(e) => app.error("Failed", &e),
                    },
                );
            });
            self.actions.add_action(&act);
        };
        power("start", Action::Start, "Starting…");
        power("shutdown", Action::Shutdown, "Shutdown requested (guest must react to ACPI)");
        power("reboot", Action::Reboot, "Reboot requested");
        power("force-off", Action::ForceOff, "Powered off");
        power("reset", Action::Reset, "Reset");
        power("pause", Action::Pause, "Paused");
        power("resume", Action::Resume, "Resumed");

        let simple = |id: &str, f: Box<dyn Fn(&Rc<App>)>| {
            let act = gio::SimpleAction::new(id, None);
            let app = app.clone();
            act.connect_activate(move |_, _| f(&app));
            self.actions.add_action(&act);
        };
        simple("console", Box::new(open_console));
        simple("delete", Box::new(|app| dialogs::delete_vm(app, &app.vm.name())));
        simple("snapshot", Box::new(|app| dialogs::take_snapshot(app, &app.vm.name())));

        // autostart switch
        {
            let app = app.clone();
            self.ov_autostart.connect_active_notify(move |s| {
                if app.vm.updating.get() {
                    return;
                }
                let (name, on) = (app.vm.name(), s.is_active());
                app.run(
                    move |b| b.set_autostart(&name, on),
                    move |app, r| match r {
                        Ok(()) => app.toast(if on { "Will start with the host" } else { "Autostart off" }),
                        Err(e) => app.error("Autostart", &e),
                    },
                );
            });
        }
        {
            let app = app.clone();
            self.hw_apply.connect_clicked(move |_| app.vm.apply_hardware(&app));
        }
        {
            let app = app.clone();
            self.hw_revert.connect_clicked(move |_| app.vm.fill_hardware());
        }
        {
            let app = app.clone();
            self.xml_reload.connect_clicked(move |_| app.vm.load(&app));
        }
        {
            let app = app.clone();
            self.xml_apply.connect_clicked(move |_| {
                let buf = app.vm.xml_view.buffer();
                let xml = buf.text(&buf.start_iter(), &buf.end_iter(), false).to_string();
                let old = app.vm.name();
                app.run(
                    move |b| {
                        b.define(&old, &xml)?;
                        Ok(domxml::read(&domxml::parse(&xml)?).name)
                    },
                    |app, r| match r {
                        Ok(new) => {
                            app.toast("XML saved");
                            app.select_after_refresh(new);
                        }
                        Err(e) => app.error("libvirt rejected the XML", &e),
                    },
                );
            });
        }
        {
            let app = app.clone();
            self.stack.connect_visible_child_name_notify(move |_| app.vm.sync_banner());
        }
    }

    fn sync_banner(&self) {
        let page = self.stack.visible_child_name().unwrap_or_default();
        let active = self.state.get().is_some_and(|s| s.is_active());
        super::notice::reveal(&self.banner, &self.stack, active && (page == "hardware" || page == "devices"));
    }

    /// Show a different VM.
    pub fn open(&self, app: &Rc<App>, name: &str) {
        *self.name.borrow_mut() = name.to_string();
        self.title.set_title(name);
        *self.cfg.borrow_mut() = None;
        *self.xml_root.borrow_mut() = None;
        self.state.set(None);
        self.ov_ip.set_subtitle("—");
        *self.vmhist.borrow_mut() = Default::default();
        *self.stat_targets.borrow_mut() = None;
        self.stat_busy.set(None);
        self.stats.update(&self.vmhist.borrow(), false, "");
        self.load(app);
    }

    /// Once a second: read the VM's counters in the background, then redraw Stats.
    /// Each disk drop-down's I/O graph from the VM's per-disk rates.
    fn update_disk_graphs(&self) {
        let h = self.vmhist.borrow();
        for (t, g) in self.disk_graphs.borrow().iter() {
            match h.per_disk.iter().find(|d| d.0 == *t) {
                Some((_, rd, wr)) => {
                    g.set_value(&format!("R {}", super::info::rate(rd.last())), &format!("W {}", super::info::rate(wr.last())));
                    g.set(vec![("Read", rd, super::graph::BLUE, true), ("Write", wr, super::graph::PINK, false)]);
                }
                None => {
                    g.set_value("—", if h.last.as_ref().is_some_and(|r| r.active) { "waiting for the next reading" } else { "while the VM runs" });
                    g.set(vec![("Read", &crate::hoststats::Ring::default(), super::graph::BLUE, true), ("Write", &crate::hoststats::Ring::default(), super::graph::PINK, false)]);
                }
            }
        }
    }

    pub fn tick_stats(&self, app: &Rc<App>) {
        let name = self.name();
        if name.is_empty() {
            return;
        }
        let active = app.summary(&name).is_some_and(|v| v.state.is_active());
        if !active {
            if self.vmhist.borrow().last.is_some() || self.stat_targets.borrow().is_some() {
                *self.vmhist.borrow_mut() = Default::default();
                *self.stat_targets.borrow_mut() = None;
            }
            self.stats.update(&self.vmhist.borrow(), false, "");
            self.update_disk_graphs();
            return;
        }
        // one at a time (a slow remote host shouldn't pile up requests)
        if self.stat_busy.get().is_some_and(|t| t.elapsed().as_secs() < 5) {
            return;
        }
        self.stat_busy.set(Some(std::time::Instant::now()));
        let targets = self.stat_targets.borrow().clone();
        app.run(
            move |b| {
                let t = targets.unwrap_or_else(|| b.vm_targets(&name));
                let r = b.vm_sample(&name, &t.0, &t.1)?;
                Ok((name, t, r))
            },
            |app, res| {
                let vm = &app.vm;
                vm.stat_busy.set(None);
                let Ok((name, t, r)) = res else { return };
                if name != vm.name() {
                    return;
                }
                let running = r.active;
                *vm.stat_targets.borrow_mut() = running.then_some(t);
                let host_cpus = app.host.borrow().as_ref().map(|h| h.cpus as usize).unwrap_or(1);
                let local = crate::hostinfo::is_local_uri(&app.uri());
                let place = if local && !r.vcpu_host.is_empty() {
                    let cpus: Vec<usize> = r.vcpu_host.iter().filter(|c| **c >= 0).map(|c| *c as usize).collect();
                    let groups = app.sampler.borrow().hist.groups.clone();
                    let ccd = crate::vminfo::which_ccd(&cpus, &groups);
                    format!("running on host CPUs {}{}", crate::vminfo::cpu_ranges(&cpus), if ccd.is_empty() { String::new() } else { format!(" · {ccd}") })
                } else {
                    String::new()
                };
                vm.vmhist.borrow_mut().push(r, host_cpus);
                vm.stats.update(&vm.vmhist.borrow(), running, &place);
                vm.update_disk_graphs();
            },
        );
    }

    /// (Re)load config, snapshots and IPs for the current VM.
    pub fn load(&self, app: &Rc<App>) {
        let name = self.name();
        app.run(
            move |b| {
                let xml = b.xml(&name)?;
                let snaps = b.snapshots(&name).unwrap_or_default();
                let live = b.vm_live(&name, &xml);
                let ips = live.ips.clone();
                // names of passed-through devices, read on this PC (only meaningful when local)
                let local = crate::hostinfo::is_local_uri(&b.uri);
                let devs = if local { DevNames::read(&xml) } else { DevNames::remote(b, &xml) };
                let images = b.disk_images(&xml);
                Ok((name, xml, snaps, ips, live, devs, local, images))
            },
            |app, r| match r {
                Ok((name, xml, snaps, ips, live, devs, local, images)) if name == app.vm.name() => {
                    *app.vm.dev_names.borrow_mut() = devs.clone();
                    app.vm.fill(app, &xml, snaps, ips, &images);
                    app.vm.fill_overview(app, live, devs, local);
                }
                Ok(_) => {}
                Err(e) => app.error("Loading VM", &e),
            },
        );
    }

    fn fill(&self, app: &Rc<App>, xml: &str, snaps: Vec<SnapInfo>, ips: Vec<String>, images: &DiskImages) {
        let root = match domxml::parse(xml) {
            Ok(r) => r,
            Err(e) => return app.error("Bad XML from libvirt", &e),
        };
        let cfg = domxml::read(&root);
        *self.cfg.borrow_mut() = Some(cfg.clone());
        *self.xml_root.borrow_mut() = Some(root);
        self.xml_view.buffer().set_text(xml);

        self.ov_ip.set_subtitle(&if ips.is_empty() { "—".to_string() } else { ips.join(", ") });
        self.hw_fw.set_subtitle(&format!("{} · fixed after creation", fw_label(&cfg)));

        if let Some(h) = app.host.borrow().as_ref() {
            self.hw_vcpus.adjustment().set_upper(h.cpus.max(cfg.vcpus) as f64);
            self.hw_mem.adjustment().set_upper((h.mem_kib as f64 / 1048576.0).max(cfg.memory_mib as f64 / 1024.0).ceil());
        }
        self.fill_hardware();
        self.fill_devices(app, &cfg, images);
        self.fill_snapshots(app, snaps);
        self.hooks.fill(app, &self.name());
        super::icons::decorate(self.stack.upcast_ref());
        if let Some(v) = app.summary(&self.name()) {
            self.update_status(app, &v);
        }
    }

    /// The Overview's detail sections, rebuilt from the config + live facts.
    fn fill_overview(&self, app: &Rc<App>, mut live: crate::vminfo::Live, devs: DevNames, local: bool) {
        let Some(root) = self.xml_root.borrow().clone() else { return };
        if let Some(v) = app.summary(&self.name()) {
            live.state = v.state.label().to_lowercase();
        }
        let groups = if local { app.sampler.borrow().hist.groups.clone() } else { Vec::new() };
        let pci = |a: &str| devs.pci.iter().find(|(k, _)| k == a).map(|(_, d)| d.clone());
        let usb = |v: &str, p: &str| devs.usb.iter().find(|(k, _)| *k == format!("{v}:{p}")).map(|(_, d)| d.clone());
        let sections = crate::vminfo::report(&root, &live, &crate::vminfo::HostCtx { groups: &groups, pci: &pci, usb: &usb });
        for g in self.ov_groups.borrow_mut().drain(..) {
            self.ov_page.remove(&g);
        }
        for s in &sections {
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
            self.ov_page.add(&g);
            self.ov_groups.borrow_mut().push(g);
        }
        super::icons::decorate(self.ov_page.upcast_ref());
        *self.ov_text.borrow_mut() = crate::hostinfo::as_text(&sections);
    }

    pub fn fill_hardware(&self) {
        let Some(c) = self.cfg.borrow().clone() else { return };
        self.updating.set(true);
        self.hw_name.set_text(&c.name);
        self.hw_title.set_text(&c.title);
        self.hw_desc.set_text(&c.description);
        self.hw_vcpus.set_value(c.vcpus as f64);
        combo_set(&self.hw_threads, THREADS, &c.threads.to_string());
        combo_set(&self.hw_cpu_mode, CPU_MODES, &c.cpu_mode);
        self.hw_mem.set_value(c.memory_mib as f64 / 1024.0);
        combo_set(&self.hw_boot, BOOT, c.boot_order.first().map(|s| s.as_str()).unwrap_or("hd"));
        self.hw_boot.set_sensitive(!c.per_device_boot);
        self.hw_boot.set_subtitle(if c.per_device_boot { "Set per device in the XML" } else { "" });
        self.hw_bootmenu.set_active(c.boot_menu);
        combo_set(&self.hw_graphics, GRAPHICS, &c.graphics);
        combo_set(&self.hw_video, VIDEO, &c.video);
        self.updating.set(false);
    }

    fn apply_hardware(&self, app: &Rc<App>) {
        let (Some(old), Some(mut root)) = (self.cfg.borrow().clone(), self.xml_root.borrow().clone()) else { return };
        let mut c = old.clone();
        c.name = self.hw_name.text().trim().to_string();
        c.title = self.hw_title.text().trim().to_string();
        c.description = self.hw_desc.text().trim().to_string();
        c.vcpus = self.hw_vcpus.value() as u32;
        c.threads = combo_get(&self.hw_threads, THREADS, &old.threads.to_string()).parse().unwrap_or(1);
        c.cpu_mode = combo_get(&self.hw_cpu_mode, CPU_MODES, &old.cpu_mode);
        c.memory_mib = (self.hw_mem.value() * 1024.0).round() as u64;
        if !c.per_device_boot {
            let first = combo_get(&self.hw_boot, BOOT, "hd");
            let mut order = vec![first.clone()];
            for d in old.boot_order.iter().chain(["hd".to_string()].iter()) {
                if !order.contains(d) {
                    order.push(d.clone());
                }
            }
            if old.boot_order.first() == Some(&first) {
                order = old.boot_order.clone();
            }
            c.boot_order = order;
        }
        c.boot_menu = self.hw_bootmenu.is_active();
        c.graphics = combo_get(&self.hw_graphics, GRAPHICS, &old.graphics);
        c.video = combo_get(&self.hw_video, VIDEO, &old.video);

        if c == old {
            app.toast("Nothing changed");
            return;
        }
        if c.name.is_empty() {
            app.toast("Name can't be empty");
            return;
        }
        if let Err(e) = domxml::apply(&mut root, &c) {
            app.error("Invalid settings", &e);
            return;
        }
        let xml = domxml::to_string(&root);
        let old_name = old.name.clone();
        let new_name = c.name.clone();
        let running = self.state.get().is_some_and(|s| s.is_active());
        app.run(
            move |b| b.define(&old_name, &xml),
            move |app, r| match r {
                Ok(()) => {
                    app.toast(if running { "Saved — applies after the VM restarts" } else { "Saved" });
                    app.select_after_refresh(new_name.clone());
                }
                Err(e) => app.error("Saving failed", &e),
            },
        );
    }

    /// Apply a change to the saved XML tree and define it.
    pub fn edit(&self, app: &Rc<App>, msg: &'static str, f: impl FnOnce(&mut Element) -> Result<()>) {
        let Some(mut root) = self.xml_root.borrow().clone() else { return };
        if let Err(e) = f(&mut root) {
            return app.error("Edit failed", &e);
        }
        let xml = domxml::to_string(&root);
        let name = self.name();
        app.run(
            move |b| b.define(&name, &xml),
            move |app, r| match r {
                Ok(()) => {
                    app.toast(msg);
                    app.vm.load(app);
                }
                Err(e) => app.error("libvirt refused the change", &e),
            },
        );
    }

    fn add_dev_row(&self, g: &adw::PreferencesGroup, row: impl IsA<gtk::Widget>) {
        g.add(&row);
        self.dev_rows.borrow_mut().push((g.clone(), row.upcast()));
    }

    fn fill_devices(&self, app: &Rc<App>, cfg: &VmConfig, images: &DiskImages) {
        for (g, r) in self.dev_rows.borrow_mut().drain(..) {
            g.remove(&r);
        }
        self.disk_graphs.borrow_mut().clear();
        let local = app.uri().contains(":///") || app.uri().starts_with("test:");

        let add_disk = icon_button("list-add-symbolic", "Add disk or CD/DVD");
        {
            let app = app.clone();
            add_disk.connect_clicked(move |_| dialogs::add_disk(&app));
        }
        self.g_disks.set_header_suffix(Some(&add_disk));

        let mut idx = 0usize;
        for d in &cfg.disks {
            let is_cd = d.device == "cdrom";
            let kind = match d.device.as_str() {
                "cdrom" => "CD/DVD",
                "floppy" => "Floppy",
                _ => "Disk",
            };
            if d.device == "disk" {
                let rm = icon_button("user-trash-symbolic", "Remove from VM (the image file is kept)");
                let i = idx;
                let app2 = app.clone();
                rm.connect_clicked(move |_| app2.vm.edit(&app2, "Removed (image file kept)", move |r| domxml::remove_device(r, "disk", i)));
                let io = super::disk_row::io_graph();
                self.add_dev_row(&self.g_disks, super::disk_row::build(app, d, images.get(&d.target), rm, &io));
                self.disk_graphs.borrow_mut().push((d.target.clone(), io));
                idx += 1;
                continue;
            }
            let src = if d.source.is_empty() { "Empty".to_string() } else { d.source.clone() };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&format!("{kind} {}", d.target)).as_str())
                .subtitle(glib::markup_escape_text(&format!("{src}\n{} · {}", d.bus, if d.format.is_empty() { "—" } else { &d.format })).as_str())
                .subtitle_selectable(true)
                .build();
            row.add_prefix(&super::icons::header(if is_cd { "media-optical-symbolic" } else { "drive-harddisk-symbolic" }));
            row.add_css_class("has-ico");
            if is_cd {
                let open = icon_button("document-open-symbolic", "Insert ISO…");
                let target = d.target.clone();
                let app2 = app.clone();
                open.connect_clicked(move |_| dialogs::choose_iso(&app2, local, {
                    let target = target.clone();
                    move |app, path| change_media(app, &target, &path)
                }));
                row.add_suffix(&open);
                if !d.source.is_empty() {
                    let eject = icon_button("media-eject-symbolic", "Eject");
                    let target = d.target.clone();
                    let app2 = app.clone();
                    eject.connect_clicked(move |_| change_media(&app2, &target, ""));
                    row.add_suffix(&eject);
                }
            }
            let rm = icon_button("user-trash-symbolic", "Remove from VM (the image file is kept)");
            let i = idx;
            let app2 = app.clone();
            rm.connect_clicked(move |_| app2.vm.edit(&app2, "Removed (image file kept)", move |r| domxml::remove_device(r, "disk", i)));
            row.add_suffix(&rm);
            self.add_dev_row(&self.g_disks, row);
            idx += 1;
        }

        let add_nic = icon_button("list-add-symbolic", "Add network interface");
        {
            let app = app.clone();
            add_nic.connect_clicked(move |_| dialogs::add_nic(&app));
        }
        self.g_nics.set_header_suffix(Some(&add_nic));
        for (i, n) in cfg.nics.iter().enumerate() {
            let rm = icon_button("user-trash-symbolic", "Remove");
            let app2 = app.clone();
            rm.connect_clicked(move |_| app2.vm.edit(&app2, "Network interface removed", move |r| domxml::remove_device(r, "interface", i)));
            self.add_dev_row(&self.g_nics, super::nic_row::build(app, i, n, rm));
        }
        self.g_nics.set_description(if cfg.nics.is_empty() { Some("No network card. Use + to add one.") } else { Some("Click a card to change its adapter, MAC or fixed IP") });

        let add_pci = icon_button("list-add-symbolic", "Pass through a host PCI or USB device");
        {
            let app = app.clone();
            add_pci.connect_clicked(move |_| dialogs::add_pci(&app));
        }
        self.g_pci.set_header_suffix(Some(&add_pci));
        for (i, h) in cfg.hostdevs.iter().enumerate() {
            // name first, then the address it sits at, then what the host says
            let names = self.dev_names.borrow();
            let info = names.name_of(&h.kind, &h.address);
            let name = info.map(|i| i.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| if h.kind == "usb" { "USB device".into() } else { "PCI device".into() });
            let mut sub = vec![format!("{} {}", h.kind.to_uppercase(), h.address)];
            if let Some(i) = info {
                if !i.driver.is_empty() {
                    sub.push(if i.driver == "vfio-pci" { "on vfio-pci, ready for the VM".into() } else { format!("host driver {}", i.driver) });
                }
                if h.kind == "usb" {
                    sub.push(if i.present { "plugged in".into() } else { "not plugged in".into() });
                }
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&name).as_str())
                .subtitle(glib::markup_escape_text(&sub.join(" · ")).as_str())
                .subtitle_selectable(true)
                .build();
            drop(names);
            row.add_prefix(&if h.kind == "usb" { super::icons::chip("media-removable-symbolic", "orange") } else { super::icons::chip("insert-link-symbolic", "teal") });
            row.add_css_class("has-ico");
            let rm = icon_button("user-trash-symbolic", "Remove");
            let app2 = app.clone();
            rm.connect_clicked(move |_| app2.vm.edit(&app2, "Passthrough device removed", move |r| domxml::remove_device(r, "hostdev", i)));
            row.add_suffix(&rm);
            self.add_dev_row(&self.g_pci, row);
        }
        self.g_pci.set_description(Some(if cfg.hostdevs.is_empty() {
            "None. Use + to hand a host device (GPU, NVMe, USB controller…) to this VM."
        } else {
            "Host devices handed to this VM"
        }));

        let add_fs = icon_button("list-add-symbolic", "Share a host folder with this VM");
        {
            let app = app.clone();
            add_fs.connect_clicked(move |_| dialogs::add_shared_folder(&app));
        }
        self.g_fs.set_header_suffix(Some(&add_fs));
        for (i, f) in cfg.filesystems.iter().enumerate() {
            let mut sub = format!("{} · tag {} · {}", f.source, f.tag, f.driver);
            if f.readonly {
                sub.push_str(" · read-only");
            }
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(f.source.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&f.source)).as_str())
                .subtitle(glib::markup_escape_text(&sub).as_str())
                .subtitle_selectable(true)
                .build();
            row.add_prefix(&super::icons::header("folder-symbolic"));
            row.add_css_class("has-ico");
            let rm = icon_button("user-trash-symbolic", "Stop sharing (the folder itself is kept)");
            let app2 = app.clone();
            rm.connect_clicked(move |_| app2.vm.edit(&app2, "Shared folder removed", move |r| domxml::remove_device(r, "filesystem", i)));
            row.add_suffix(&rm);
            self.add_dev_row(&self.g_fs, row);
        }
        self.g_fs.set_description(Some(if cfg.filesystems.is_empty() {
            "None. Use + to share a host folder with the guest (virtiofs)."
        } else {
            "In Linux guests: sudo mount -t virtiofs TAG /mnt/TAG · in Windows: install WinFsp and the virtio-win VirtIO-FS service"
        }));
    }

    fn fill_snapshots(&self, app: &Rc<App>, snaps: Vec<SnapInfo>) {
        for r in self.snap_rows.borrow_mut().drain(..) {
            self.g_snaps.remove(&r);
        }
        self.g_snaps.set_description(Some(if snaps.is_empty() { "No snapshots yet" } else { "" }));
        for s in snaps.into_iter().rev() {
            let when = glib::DateTime::from_unix_local(s.created)
                .and_then(|d| d.format("%Y-%m-%d %H:%M"))
                .map(|g| g.to_string())
                .unwrap_or_default();
            let mut sub = format!("{when} · {}", s.state);
            if !s.description.is_empty() {
                sub += &format!(" · {}", s.description);
            }
            let title = if s.current { format!("{} (current)", s.name) } else { s.name.clone() };
            let row = adw::ActionRow::builder()
                .title(glib::markup_escape_text(&title).as_str())
                .subtitle(glib::markup_escape_text(&sub).as_str())
                .build();
            row.add_prefix(&super::icons::header("camera-photo-symbolic"));
            row.add_css_class("has-ico");
            let revert = icon_button("edit-undo-symbolic", "Revert to this snapshot");
            let del = icon_button("user-trash-symbolic", "Delete snapshot");
            {
                let app = app.clone();
                let n = s.name.clone();
                revert.connect_clicked(move |_| dialogs::confirm_snapshot(&app, &n, true));
            }
            {
                let app = app.clone();
                let n = s.name.clone();
                del.connect_clicked(move |_| dialogs::confirm_snapshot(&app, &n, false));
            }
            row.add_suffix(&revert);
            row.add_suffix(&del);
            self.g_snaps.add(&row);
            self.snap_rows.borrow_mut().push(row);
        }
    }

    /// Live numbers from the 2-second poll.
    pub fn update_status(&self, app: &Rc<App>, v: &VmSummary) {
        if v.name != self.name() {
            return;
        }
        let changed = self.state.get() != Some(v.state);
        self.state.set(Some(v.state));
        self.pill.set_label(v.state.label());
        self.pill.set_css_classes(&["pill", v.state.css()]);
        self.ov_state.set_subtitle(v.state.label());

        let active = v.state.is_active();
        let en = |n: &str, on: bool| {
            if let Some(a) = self.actions.lookup_action(n).and_downcast::<gio::SimpleAction>() {
                a.set_enabled(on);
            }
        };
        let paused = v.state == VmState::Paused;
        en("start", !active);
        en("resume", paused);
        en("shutdown", v.state == VmState::Running);
        en("reboot", v.state == VmState::Running);
        en("pause", v.state == VmState::Running);
        en("reset", active);
        en("force-off", active);
        en("console", active);
        if paused {
            self.start_btn.set_action_name(Some("vm.resume"));
            self.start_btn.set_tooltip_text(Some("Resume"));
        } else {
            self.start_btn.set_action_name(Some("vm.start"));
            self.start_btn.set_tooltip_text(Some("Start"));
        }

        let pct = app.cpu_pct(&v.name);
        self.cpu_bar.set_value(pct);
        self.ov_cpu.set_subtitle(&if v.state == VmState::Running { format!("{pct:.1}% of {} vCPU", v.vcpus) } else { "—".into() });
        self.ov_mem.set_subtitle(&if active {
            format!("{} of {}", fmt_kib(v.mem_kib), fmt_kib(v.max_mem_kib))
        } else {
            format!("{} allocated", fmt_kib(v.max_mem_kib))
        });
        if self.ov_autostart.is_active() != v.autostart {
            self.updating.set(true);
            self.ov_autostart.set_active(v.autostart);
            self.updating.set(false);
        }
        self.sync_banner();
        if changed && self.cfg.borrow().is_some() {
            // state flipped (e.g. VM booted): IPs etc. may have changed
            let name = v.name.clone();
            app.run(move |b| Ok(b.ips(&name)), |app, r| {
                if let Ok(ips) = r {
                    app.vm.ov_ip.set_subtitle(&if ips.is_empty() { "—".to_string() } else { ips.join(", ") });
                }
            });
        }
    }
}

fn fw_label(c: &VmConfig) -> String {
    match (c.uefi, c.secure_boot) {
        (true, true) => "UEFI + Secure Boot".into(),
        (true, false) => "UEFI".into(),
        _ => "BIOS".into(),
    }
}

fn change_media(app: &Rc<App>, target: &str, path: &str) {
    let (name, target, path) = (app.vm.name(), target.to_string(), path.to_string());
    let ejecting = path.is_empty();
    app.run(
        move |b| b.change_media(&name, &target, &path),
        move |app, r| match r {
            Ok(live) => {
                app.toast(match (ejecting, live) {
                    (true, _) => "Ejected",
                    (false, true) => "Disc inserted (live)",
                    (false, false) => "Disc inserted",
                });
                app.vm.load(app);
            }
            Err(e) => app.error("Changing media failed", &e),
        },
    );
}

fn open_console(app: &Rc<App>) {
    let uri = app.uri();
    let name = app.vm.name();
    match std::process::Command::new("virt-viewer").args(["--connect", &uri, "--wait", &name]).spawn() {
        Ok(_) => app.toast("Opening console…"),
        Err(_) => app.toast("virt-viewer isn't installed (pala -S virt-viewer)"),
    }
}

/// Host-side names of a VM's passed-through devices (read in the worker).
#[derive(Clone, Default)]
struct DevNames {
    pci: Vec<(String, crate::vminfo::DevInfo)>,
    usb: Vec<(String, crate::vminfo::DevInfo)>,
}

impl DevNames {
    /// Names from the remote host's libvirt (no driver info there).
    fn remote(b: &crate::backend::Backend, xml: &str) -> Self {
        let mut d = DevNames::default();
        let Ok(root) = domxml::parse(xml) else { return d };
        let cfg = domxml::read(&root);
        if cfg.hostdevs.is_empty() {
            return d;
        }
        let pci = b.pci_devices().unwrap_or_default();
        let usb = b.usb_devices().unwrap_or_default();
        for h in cfg.hostdevs {
            let info = |name: String| crate::vminfo::DevInfo { name, driver: String::new(), present: true };
            match h.kind.as_str() {
                "pci" => {
                    if let Some(p) = pci.iter().find(|p| p.address.eq_ignore_ascii_case(&h.address)) {
                        d.pci.push((h.address.clone(), info(p.description.clone())));
                    }
                }
                "usb" => {
                    let u = usb.iter().find(|u| format!("{}:{}", u.vendor, u.product).eq_ignore_ascii_case(&h.address));
                    let present = u.is_some();
                    let mut i = info(u.map(|u| u.name.clone()).unwrap_or_default());
                    i.present = present;
                    d.usb.push((h.address.to_lowercase(), i));
                }
                _ => {}
            }
        }
        d
    }

    fn name_of(&self, kind: &str, addr: &str) -> Option<&crate::vminfo::DevInfo> {
        let list = if kind == "usb" { &self.usb } else { &self.pci };
        list.iter().find(|(k, _)| k.eq_ignore_ascii_case(addr)).map(|(_, i)| i)
    }

    fn read(xml: &str) -> Self {
        let mut d = DevNames::default();
        let Ok(root) = domxml::parse(xml) else { return d };
        let Some(devices) = root.get_child("devices") else { return d };
        for h in devices.children.iter().filter_map(|n| n.as_element()).filter(|e| e.name == "hostdev") {
            let Some(src) = h.get_child("source") else { continue };
            let a = |e: &Element, k: &str| e.attributes.get(k).cloned().unwrap_or_default();
            match h.attributes.get("type").map(|s| s.as_str()) {
                Some("pci") => {
                    if let Some(ad) = src.get_child("address") {
                        let n = |k: &str| u32::from_str_radix(a(ad, k).trim_start_matches("0x"), 16).unwrap_or(0);
                        let addr = format!("{:04x}:{:02x}:{:02x}.{:x}", n("domain"), n("bus"), n("slot"), n("function"));
                        if let Some(i) = crate::hostdev::pci_info(&addr) {
                            d.pci.push((addr, i));
                        }
                    }
                }
                Some("usb") => {
                    let id = |k: &str| src.get_child(k).map(|e| a(e, "id").trim_start_matches("0x").to_lowercase()).unwrap_or_default();
                    let (v, p) = (id("vendor"), id("product"));
                    if let Some(i) = crate::hostdev::usb_info(&v, &p) {
                        d.usb.push((format!("{v}:{p}"), i));
                    }
                }
                _ => {}
            }
        }
        d
    }
}
