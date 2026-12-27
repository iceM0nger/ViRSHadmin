//! Main window: connection picker + VM list on the left, VM details on the right.

pub mod banner;
mod notice;
mod updates;
mod key_unlock;
mod pve_delete;
pub mod dialogs;
pub mod disk_row;
pub mod graph;
pub mod hooks_view;
pub mod icons;
pub mod info;
pub mod nic_row;
pub mod pve_page;
mod pve_devices;
mod pve_snapshots;
mod pve_backups;
mod pve_drive;
pub mod settings;
pub mod stats;
#[cfg(target_os = "linux")]
pub mod tray;
#[cfg(not(target_os = "linux"))]
#[path = "tray_stub.rs"]
pub mod tray;
pub mod vm_page;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use anyhow::{Result, anyhow};
use gtk::{gio, glib};

use crate::backend::{Backend, HostInfo, VmState, VmSummary};
use crate::config::Config;

pub const CSS: &str = r#"
.tabs-bar { padding: 0 6px 6px; border-bottom: 1px solid alpha(@view_fg_color, 0.08); }
.dot { min-width: 10px; min-height: 10px; border-radius: 5px; }
.state-running { background: @success_color; }
.state-paused { background: @warning_color; }
.state-crashed { background: @error_color; }
.state-off { background: alpha(@view_fg_color, 0.25); }
.pill { padding: 2px 10px; border-radius: 99px; font-weight: bold; font-size: 0.85em; }
.pill.state-running { background: alpha(@success_color, 0.18); color: @success_color; }
.pill.state-paused { background: alpha(@warning_color, 0.18); color: @warning_color; }
.pill.state-crashed { background: alpha(@error_color, 0.18); color: @error_color; }
.pill.state-off { background: alpha(@view_fg_color, 0.08); color: alpha(@view_fg_color, 0.7); }
.vm-row { padding: 8px 6px; }
.xml-view { font-family: monospace; font-size: 0.92em; padding: 12px; }
.stat-big { font-size: 1.6em; font-weight: 800; }
"#;

thread_local! {
    /// `--no-web` on the command line: skip the web UI for this run
    pub static NO_WEB: Cell<bool> = const { Cell::new(false) };
    /// `--hidden`: start in the tray without showing the window
    pub static HIDDEN: Cell<bool> = const { Cell::new(false) };
}

pub struct Row {
    pub dot: gtk::Box,
    pub name: gtk::Label,
    pub sub: gtk::Label,
}

pub struct App {
    pub window: adw::ApplicationWindow,
    pub toasts: adw::ToastOverlay,
    pub split: adw::NavigationSplitView,
    pub backend: RefCell<Option<Arc<Backend>>>,
    /// a Proxmox connection instead of libvirt (pve://host)
    pub pve: RefCell<Option<Arc<crate::pve::Pve>>>,
    pub pve_guests: RefCell<Vec<crate::pve::Guest>>,
    pub pve_page: pve_page::PvePage,
    /// the Proxmox server's live numbers for the Info tab, and whether a read is under way
    pub pve_sampler: RefCell<crate::hoststats::Sampler>,
    pub pve_reading: Cell<bool>,
    pub host: RefCell<Option<HostInfo>>,
    pub config: RefCell<Config>,
    pub conn_model: gtk::StringList,
    pub conn_drop: gtk::DropDown,
    pub list: gtk::ListBox,
    pub rows: RefCell<Vec<(String, Row)>>,
    pub vms: RefCell<Vec<VmSummary>>,
    pub selected: RefCell<Option<String>>,
    pub content_stack: gtk::Stack,
    pub host_page: adw::StatusPage,
    /// "Unlock SSH key…" on the can't-connect page, and the keys it is about
    pub unlock_btn: gtk::Button,
    pub locked_keys: RefCell<Vec<std::path::PathBuf>>,
    pub host_details: gtk::Label,
    /// host page: "connecting…/error" status, or the Info view once connected
    pub host_stack: gtk::Stack,
    pub host_info: Rc<info::InfoView>,
    pub content_page: adw::NavigationPage,
    pub new_vm_btn: gtk::Button,
    /// bumped on every reconnect so late results from the old connection are dropped
    pub generation: Cell<u64>,
    pub refreshing: Cell<bool>,
    /// the last refresh failed and the user was told
    pub refresh_failed: Cell<bool>,
    pub cpu: RefCell<HashMap<String, (u64, Instant, f64)>>,
    pub vm: vm_page::VmPage,
    pub web: RefCell<Option<crate::web::WebHandle>>,
    pub web_error: RefCell<Option<String>>,
    pub tray: RefCell<Option<tray::Handle>>,
    /// "still running in the tray" note shown once per run
    pub told_tray: Cell<bool>,
    pub banner: banner::Banner,
    pub updates: updates::UpdateMark,
    /// Settings → Updates refreshes its "Last check" row through this while open
    pub updates_changed: RefCell<Option<Box<dyn Fn()>>>,
    /// this start was counted for the NEW BUILD marker
    pub run_counted: Cell<bool>,
    /// long jobs under way (disk tools, Proxmox tasks): an update waits with its restart
    pub jobs: Cell<u32>,
    /// live host numbers for the Info tab's graphs
    pub sampler: RefCell<crate::hoststats::Sampler>,
    /// the sampler is away on a worker thread, reading
    pub sampling: Cell<bool>,
}

pub struct Job(Rc<App>);

impl Drop for Job {
    fn drop(&mut self) {
        self.0.jobs.set(self.0.jobs.get().saturating_sub(1));
    }
}

impl App {
    /// Run `f` against the backend on a worker thread, then `done` on the UI thread.
    pub fn run<T: Send + 'static>(
        self: &Rc<Self>,
        f: impl FnOnce(&Backend) -> Result<T> + Send + 'static,
        done: impl FnOnce(&Rc<App>, Result<T>) + 'static,
    ) {
        let Some(b) = self.backend.borrow().clone() else { return };
        let generation = self.generation.get();
        let app = self.clone();
        glib::spawn_future_local(async move {
            // libvirt restarting closes our connection: open a new one before
            // doing the work, or everything fails until the app is restarted
            let (r, fresh) = gio::spawn_blocking(move || {
                if b.alive() {
                    return (f(&b), None);
                }
                match Backend::open(&b.uri) {
                    Ok(n) => {
                        let n = Arc::new(n);
                        (f(&n), Some(n))
                    }
                    Err(err) => (Err(err.context("the connection to libvirt was lost")), None),
                }
            })
            .await
            .unwrap_or_else(|_| (Err(anyhow!("worker thread panicked")), None));
            if app.generation.get() == generation {
                if let Some(n) = fresh {
                    *app.backend.borrow_mut() = Some(n);
                }
                done(&app, r);
            }
        });
    }

    /// Start (or restart) the built-in web UI with the current settings.
    pub fn start_web(&self) {
        self.stop_web();
        let (opts, ok) = {
            let cfg = self.config.borrow();
            let password = cfg.web.password.clone();
            let uri = self.uri();
            let uri = if uri.is_empty() { cfg.last.clone().unwrap_or_else(|| "qemu:///system".into()) } else { uri };
            (
                crate::web::WebOptions { port: cfg.web.port, lan: cfg.web.lan, password, connections: cfg.connections.clone(), uri },
                cfg.web.enabled,
            )
        };
        if !ok {
            return;
        }
        match crate::web::start(opts) {
            Ok(h) => {
                let url = h.base_url();
                *self.web.borrow_mut() = Some(h);
                *self.web_error.borrow_mut() = None;
                self.tray_web(Some(url));
            }
            Err(e) => {
                let msg = format!("{e:#}");
                let hint = if msg.contains("in use") {
                    " (is `virshadmin --web` already running? It serves the same UI.)"
                } else {
                    ""
                };
                *self.web_error.borrow_mut() = Some(format!("{msg}{hint}"));
            }
        }
    }

    pub fn stop_web(&self) {
        if let Some(h) = self.web.borrow_mut().take() {
            h.stop();
        }
        self.tray_web(None);
    }

    fn tray_web(&self, url: Option<String>) {
        if let Some(t) = self.tray.borrow().as_ref() {
            tray::set_web(t, url);
        }
    }

    /// A start counts once the window is really shown (not a tray-only autostart).
    pub fn count_run_once(self: &Rc<Self>) {
        if !self.run_counted.replace(true) {
            let show = banner::count_run(&mut self.config.borrow_mut());
            self.updates.stamp.set(show);
            updates::show(self);
        }
    }

    pub fn show_window(self: &Rc<Self>) {
        self.count_run_once();
        self.window.set_visible(true);
        self.window.present();
        self.refresh();
        updates::check_if_older(self, 3600);
    }

    /// Hide the window but keep running (tray + web UI).
    /// Remember the window size and maximized state for the next start.
    pub fn save_geometry(&self) {
        if !self.window.is_visible() {
            return;
        }
        // default_size follows the user's resizes and stays the
        // un-maximized size while maximized
        let (w, h) = self.window.default_size();
        let max = self.window.is_maximized();
        let mut c = self.config.borrow_mut();
        let (w, h) = (Some(w).filter(|v| *v > 0), Some(h).filter(|v| *v > 0));
        if (c.window_width, c.window_height, c.window_maximized) != (w.or(c.window_width), h.or(c.window_height), max) {
            c.window_width = w.or(c.window_width);
            c.window_height = h.or(c.window_height);
            c.window_maximized = max;
            c.save();
        }
    }

    pub fn hide_to_tray(&self) {
        self.save_geometry();
        self.window.set_visible(false);
        if !self.told_tray.replace(true) {
            let n = gtk::gio::Notification::new("ViRSHadmin is still running");
            let what = if self.web.borrow().is_some() { "The web UI stays available. " } else { "" };
            n.set_body(Some(&format!("{what}Use the tray icon to open it again, or Quit there to stop.")));
            if let Some(a) = self.window.application() {
                a.send_notification(Some("tray"), &n);
            }
        }
    }

    pub fn quit(&self) {
        self.save_geometry();
        self.updates.detach();
        self.stop_web();
        if let Some(t) = self.tray.borrow_mut().take() {
            tray::shutdown(t);
        }
        if let Some(a) = self.window.application() {
            a.quit();
        }
    }

    /// Counts as a long job until dropped.
    pub fn job(self: &Rc<Self>) -> Job {
        self.jobs.set(self.jobs.get() + 1);
        Job(self.clone())
    }

    pub fn toast(&self, msg: &str) {
        let t = adw::Toast::new(&glib::markup_escape_text(msg));
        t.set_timeout(3);
        self.toasts.add_toast(t);
    }

    /// A toast that stays longer, for something to act on.
    pub fn note(&self, msg: &str, secs: u32) {
        let t = adw::Toast::builder().title(glib::markup_escape_text(msg)).timeout(secs).build();
        self.toasts.add_toast(t);
    }

    pub fn error(&self, what: &str, err: &anyhow::Error) {
        // toasts take markup: error text can hold & < >
        let t = adw::Toast::new(&glib::markup_escape_text(&format!("{what}: {err:#}")));
        t.set_timeout(8);
        self.toasts.add_toast(t);
    }

    pub fn uri(&self) -> String {
        if let Some(p) = self.pve.borrow().as_ref() {
            return p.uri.clone();
        }
        self.backend.borrow().as_ref().map(|b| b.uri.clone()).unwrap_or_default()
    }

    pub fn summary(&self, name: &str) -> Option<VmSummary> {
        self.vms.borrow().iter().find(|v| v.name == name).cloned()
    }

    pub fn cpu_pct(&self, name: &str) -> f64 {
        self.cpu.borrow().get(name).map(|c| c.2).unwrap_or(0.0)
    }

    // ------------------------------------------------------------ connections

    pub fn reload_conn_model(&self) {
        let cfg = self.config.borrow();
        let n = self.conn_model.n_items();
        let names: Vec<&str> = cfg.connections.iter().map(|c| c.name.as_str()).collect();
        self.conn_model.splice(0, n, &names);
    }

    pub fn connect_index(self: &Rc<Self>, idx: usize) {
        let Some(conn) = self.config.borrow().connections.get(idx).cloned() else { return };
        self.generation.set(self.generation.get() + 1);
        let generation = self.generation.get();
        *self.backend.borrow_mut() = None;
        *self.pve.borrow_mut() = None;
        self.pve_guests.borrow_mut().clear();
        *self.host.borrow_mut() = None;
        self.vms.borrow_mut().clear();
        self.set_rows(&[]);
        self.select(None);
        self.new_vm_btn.set_sensitive(false);
        self.host_page.set_icon_name(Some("network-transmit-receive-symbolic"));
        self.host_page.set_title(&format!("Connecting to {}…", conn.name));
        self.host_page.set_description(Some(&conn.uri));
        self.host_details.set_visible(false);
        self.unlock_btn.set_visible(false);
        self.locked_keys.borrow_mut().clear();
        self.host_stack.set_visible_child_name("status");
        {
            let mut cfg = self.config.borrow_mut();
            cfg.last = Some(conn.uri.clone());
            cfg.save();
        }

        if crate::pve::is_pve(&conn.uri) {
            return self.connect_pve(conn.uri.clone(), generation);
        }
        let app = self.clone();
        let uri = conn.uri.clone();
        glib::spawn_future_local(async move {
            let r = gio::spawn_blocking(move || {
                let b = Backend::open(&uri)?;
                let h = b.host()?;
                Ok::<_, anyhow::Error>((b, h))
            })
            .await
            .unwrap_or_else(|_| Err(anyhow!("worker thread panicked")));
            if app.generation.get() != generation {
                return;
            }
            match r {
                Ok((b, h)) => {
                    *app.backend.borrow_mut() = Some(Arc::new(b));
                    app.show_host(&h);
                    *app.host.borrow_mut() = Some(h);
                    app.new_vm_btn.set_sensitive(true);
                    app.refresh();
                    app.load_host_info();
                }
                Err(err) => {
                    app.host_page.set_icon_name(Some("network-error-symbolic"));
                    app.host_page.set_title("Can't connect");
                    let e = format!("{err:#}");
                    let hint = if e.contains("nc: invalid option") || e.contains("libvirt-sock") && e.contains("No such file") {
                        "That server has no libvirt. If it's a Proxmox VE server, add it as Add connection → Proxmox VE server (SSH) instead."
                    } else if e.contains("ssh-askpass") || e.contains("Permission denied") {
                        "The SSH login needs your key: start an SSH agent and add your key (systemctl --user enable --now ssh-agent, then ssh-add), or copy it to the server with ssh-copy-id."
                    } else {
                        "Check that libvirtd/virtqemud is running and that your user is in the libvirt group. SSH connections need key-based login."
                    };
                    app.host_page.set_description(Some(&format!("{e}\n\n{hint}")));
                    if e.contains("Permission denied") || e.contains("askpass") {
                        key_unlock::offer(&app, conn.uri.clone());
                    }
                }
            }
        });
    }

    /// Read the live numbers on a worker thread: it takes 25-50 ms, which
    /// the window would feel as a hitch every second.
    fn sample_host(self: &Rc<Self>) {
        if self.sampling.replace(true) {
            return;
        }
        // the numbers so far stay here for whoever looks meanwhile
        let mut s = self.sampler.take();
        self.sampler.borrow_mut().hist = s.hist.clone();
        let app = self.clone();
        glib::spawn_future_local(async move {
            let back = gtk::gio::spawn_blocking(move || {
                s.sample();
                s
            })
            .await;
            app.sampling.set(false);
            let Ok(mut s) = back else { return };
            // may have been looked up in the meantime
            s.hist.public_ip = app.sampler.borrow_mut().hist.public_ip.take();
            *app.sampler.borrow_mut() = s;
            let s = app.sampler.borrow();
            if app.pve.borrow().is_none() {
                app.host_info.update_live(&s.hist);
            }
            app.vm.info.update_live(&s.hist);
        });
    }

    /// Read host facts for both Info views (VM tab and host page).
    /// Ask the internet which address it sees us as, off the main thread.
    pub fn lookup_public_ip(self: &Rc<Self>) {
        let known = self.sampler.borrow().hist.public_ip.clone();
        for v in [&self.host_info, &self.vm.info] {
            v.set_public_ip(known.as_deref(), true);
        }
        let app = self.clone();
        glib::spawn_future_local(async move {
            let ip = gtk::gio::spawn_blocking(crate::hoststats::lookup_public_ip).await.ok().flatten();
            let ip = ip.or(known);
            app.sampler.borrow_mut().hist.public_ip = ip.clone();
            for v in [&app.host_info, &app.vm.info] {
                v.set_public_ip(ip.as_deref(), false);
            }
        });
    }

    pub fn load_host_info(self: &Rc<Self>) {
        if let Some(p) = self.pve.borrow().clone() {
            // the Proxmox server: the same Info tab, read over SSH
            let who = crate::pve::target(&p.uri).unwrap_or_default();
            for v in [&self.host_info, &self.pve_page.info] {
                v.set_loading();
                v.set_live(true);
                v.set_machine(Some(&who));
            }
            let node = self.pve_guests.borrow().first().map(|g| g.node.clone());
            return pve_page::run(
                self,
                p,
                move |p| {
                    let node = match node {
                        Some(n) => n,
                        None => p.cluster()?.nodes.first().map(|n| n.name.clone()).ok_or_else(|| anyhow!("the server lists no node"))?,
                    };
                    p.host_report(&node)
                },
                |app, r| match r {
                    Ok((s, notes)) => {
                        app.host_info.set(&s);
                        app.pve_page.info.set(&s);
                        app.pve_sampler.borrow_mut().disk_notes = notes;
                    }
                    Err(e) => {
                        app.host_info.set_error(&format!("{e:#}"));
                        app.pve_page.info.set_error(&format!("{e:#}"));
                    }
                },
            );
        }
        self.host_info.set_machine(None);
        self.host_info.set_loading();
        self.vm.info.set_loading();
        let local = crate::hostinfo::is_local_uri(&self.uri());
        self.host_info.set_live(local);
        self.vm.info.set_live(local);
        if local {
            self.lookup_public_ip();
        }
        self.run(
            |b| b.host_report(),
            |app, r| match r {
                Ok(s) => {
                    app.host_info.set(&s);
                    app.vm.info.set(&s);
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    app.host_info.set_error(&msg);
                    app.vm.info.set_error(&msg);
                }
            },
        );
    }

    /// Log in to a Proxmox server over SSH and read it once.
    fn connect_pve(self: &Rc<Self>, uri: String, generation: u64) {
        let app = self.clone();
        glib::spawn_future_local(async move {
            let u = uri.clone();
            let r = gio::spawn_blocking(move || {
                let (p, version) = crate::pve::Pve::open(&u)?;
                let c = p.cluster()?;
                Ok::<_, anyhow::Error>((p, version, (), c))
            })
            .await
            .unwrap_or_else(|_| Err(anyhow!("worker thread panicked")));
            if app.generation.get() != generation {
                return;
            }
            match r {
                Ok((p, version, _cpu, c)) => {
                    *app.pve.borrow_mut() = Some(Arc::new(p));
                    let _ = version;
                    *app.pve_sampler.borrow_mut() = crate::hoststats::Sampler::remote();
                    app.pve_reading.set(false);
                    app.host_stack.set_visible_child_name("info");
                    app.apply_pve(c);
                    app.load_host_info();
                }
                Err(err) => {
                    app.host_page.set_icon_name(Some("network-error-symbolic"));
                    app.host_page.set_title("Can't connect");
                    let e = format!("{err:#}");
                    app.host_page.set_description(Some(&e));
                    if e.contains("Permission denied") {
                        key_unlock::offer(&app, uri);
                    }
                }
            }
        });
    }

    /// Proxmox guests into the sidebar (VMID as the key, name shown).
    fn apply_pve(self: &Rc<Self>, c: crate::pve::Cluster) {
        let vms: Vec<VmSummary> = c
            .guests
            .iter()
            .map(|g| VmSummary {
                name: g.vmid.to_string(),
                title: if g.name.is_empty() { format!("{} {}", g.kind.short(), g.vmid) } else { g.name.clone() },
                state: g.state,
                vcpus: g.cpus,
                mem_kib: g.mem / 1024,
                max_mem_kib: g.maxmem / 1024,
                cpu_time_ns: 0,
                autostart: false,
                cpu_now: Some(g.cpu * 100.0),
                badge: format!("{} {}{}", g.kind.short(), g.vmid, if g.template { " · template" } else { "" }),
            })
            .collect();
        *self.pve_guests.borrow_mut() = c.guests.clone();
        self.pve_page.push(self, &c.guests);
        self.apply_list(vms);
    }

    fn show_host(&self, h: &HostInfo) {
        self.host_stack.set_visible_child_name("info");
        self.host_page.set_icon_name(Some("computer-symbolic"));
        self.host_page.set_title("Connected");
        self.host_page.set_description(Some("Pick a VM on the left, or create a new one."));
        self.host_details.set_markup(&format!(
            "<big><b>{}</b></big>\n{} · {} CPUs · {} RAM ({} free)\n{} driver · libvirt {}\n<tt>{}</tt>",
            glib::markup_escape_text(&h.hostname),
            glib::markup_escape_text(&h.cpu_model),
            h.cpus,
            fmt_kib(h.mem_kib),
            fmt_kib(h.free_kib),
            glib::markup_escape_text(&h.driver),
            glib::markup_escape_text(&h.lib_version),
            glib::markup_escape_text(&h.uri),
        ));
        self.host_details.set_visible(true);
    }

    // ------------------------------------------------------------ VM list

    pub fn refresh(self: &Rc<Self>) {
        if self.refreshing.get() {
            return;
        }
        if let Some(p) = self.pve.borrow().clone() {
            self.refreshing.set(true);
            return pve_page::run(self, p, |p| p.cluster(), |app, r| {
                app.refreshing.set(false);
                match r {
                    Ok(c) => app.apply_pve(c),
                    Err(err) => app.error("Refreshing Proxmox failed", &err),
                }
            });
        }
        if self.backend.borrow().is_none() {
            return;
        }
        self.refreshing.set(true);
        self.run(
            |b| b.list_vms(),
            |app, r| {
                app.refreshing.set(false);
                match r {
                    Ok(vms) => {
                        app.refresh_failed.set(false);
                        app.apply_list(vms)
                    }
                    // say it once, not on every refresh until libvirt is back
                    Err(err) => {
                        if !app.refresh_failed.replace(true) {
                            app.error("Refreshing VMs failed", &err)
                        }
                    }
                }
            },
        );
    }

    fn apply_list(self: &Rc<Self>, vms: Vec<VmSummary>) {
        let now = Instant::now();
        {
            let mut cpu = self.cpu.borrow_mut();
            for v in &vms {
                if let Some(p) = v.cpu_now {
                    cpu.insert(v.name.clone(), (0, now, p.clamp(0.0, 100.0)));
                    continue;
                }
                let pct = match cpu.get(&v.name) {
                    Some(&(t, at, _)) if v.state == VmState::Running && v.cpu_time_ns >= t => {
                        let dt = now.duration_since(at).as_nanos().max(1) as f64;
                        ((v.cpu_time_ns - t) as f64 / dt / v.vcpus.max(1) as f64 * 100.0).clamp(0.0, 100.0)
                    }
                    _ => 0.0,
                };
                cpu.insert(v.name.clone(), (v.cpu_time_ns, now, pct));
            }
            cpu.retain(|k, _| vms.iter().any(|v| &v.name == k));
        }
        *self.vms.borrow_mut() = vms.clone();
        self.set_rows(&vms);

        let sel = self.selected.borrow().clone();
        if let Some(name) = sel {
            match vms.iter().find(|v| v.name == name) {
                Some(_) if self.pve.borrow().is_some() => {}
                Some(v) => self.vm.update_status(self, v),
                None => self.select(None),
            }
        }
    }

    fn set_rows(self: &Rc<Self>, vms: &[VmSummary]) {
        let same = {
            let rows = self.rows.borrow();
            rows.len() == vms.len() && rows.iter().zip(vms).all(|(r, v)| r.0 == v.name)
        };
        if !same {
            while let Some(c) = self.list.first_child() {
                self.list.remove(&c);
            }
            let mut rows = self.rows.borrow_mut();
            rows.clear();
            for v in vms {
                let dot = gtk::Box::builder().valign(gtk::Align::Center).css_classes(["dot"]).build();
                let name = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["heading"]).build();
                let sub = gtk::Label::builder().xalign(0.0).ellipsize(gtk::pango::EllipsizeMode::End).css_classes(["dim-label", "caption"]).build();
                let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
                text.append(&name);
                text.append(&sub);
                let b = gtk::Box::builder().spacing(12).css_classes(["vm-row"]).build();
                b.append(&dot);
                b.append(&text);
                text.set_hexpand(true);
                let del = gtk::Button::builder()
                    .icon_name("user-trash-symbolic")
                    .tooltip_text(format!("Delete {}…", if v.title.is_empty() { &v.name } else { &v.title }))
                    .valign(gtk::Align::Center)
                    .css_classes(["flat", "circular"])
                    .build();
                let (app, vm) = (Rc::downgrade(self), v.name.clone());
                del.connect_clicked(move |_| {
                    let Some(app) = app.upgrade() else { return };
                    if app.pve.borrow().is_some() {
                        pve_delete::ask(&app, &vm);
                    } else {
                        dialogs::delete_vm(&app, &vm);
                    }
                });
                b.append(&del);
                let row = gtk::ListBoxRow::builder().child(&b).build();
                self.list.append(&row);
                rows.push((v.name.clone(), Row { dot, name, sub }));
            }
            // restore selection; let go of `rows` first: select_row runs the
            // row-selected handler, which reads it (a held borrow aborted the app)
            let sel = self.selected.borrow().clone();
            let at = sel.and_then(|s| rows.iter().position(|r| r.0 == s));
            drop(rows);
            if let Some(i) = at {
                if let Some(r) = self.list.row_at_index(i as i32) {
                    self.list.select_row(Some(&r));
                }
            }
        }
        let rows = self.rows.borrow();
        for ((_, r), v) in rows.iter().zip(vms) {
            r.name.set_label(if v.title.is_empty() { &v.name } else { &v.title });
            r.dot.set_css_classes(&["dot", v.state.css()]);
            let mut sub = format!("{} · {} vCPU · {}", v.state.label(), v.vcpus, fmt_kib(v.max_mem_kib));
            if !v.badge.is_empty() {
                sub = format!("{} · {sub}", v.badge);
            }
            if v.state == VmState::Running {
                sub += &format!(" · {:.0}% CPU", self.cpu_pct(&v.name));
            }
            r.sub.set_label(&sub);
            r.dot.set_tooltip_text(Some(v.state.label()));
        }
    }

    pub fn select(self: &Rc<Self>, name: Option<String>) {
        *self.selected.borrow_mut() = name.clone();
        match name {
            Some(n) if self.pve.borrow().is_some() => {
                let title = self.summary(&n).map(|v| v.title).unwrap_or_else(|| n.clone());
                self.content_page.set_title(&title);
                self.content_stack.set_visible_child_name("pve");
                if let Ok(id) = n.parse() {
                    self.pve_page.open(self, id);
                }
                self.split.set_show_content(true);
            }
            Some(n) => {
                let v = self.summary(&n);
                self.content_page.set_title(&n);
                self.content_stack.set_visible_child_name("vm");
                self.vm.open(self, &n);
                if let Some(v) = v {
                    self.vm.update_status(self, &v);
                }
                self.split.set_show_content(true);
            }
            None => {
                self.list.unselect_all();
                self.content_page.set_title("Host");
                self.content_stack.set_visible_child_name("host");
            }
        }
    }

    pub fn select_after_refresh(self: &Rc<Self>, name: String) {
        self.run(
            |b| b.list_vms(),
            move |app, r| {
                if let Ok(vms) = r {
                    app.apply_list(vms);
                }
                app.select(Some(name.clone()));
                let at = app.rows.borrow().iter().position(|r| r.0 == name);
                if let Some(i) = at {
                    if let Some(r) = app.list.row_at_index(i as i32) {
                        app.list.select_row(Some(&r));
                    }
                }
            },
        );
    }
}

pub fn apply_theme(t: &str) {
    adw::StyleManager::default().set_color_scheme(match t {
        "light" => adw::ColorScheme::ForceLight,
        "dark" => adw::ColorScheme::ForceDark,
        _ => adw::ColorScheme::Default,
    });
}

pub fn fmt_kib(kib: u64) -> String {
    let gib = kib as f64 / 1024.0 / 1024.0;
    if gib >= 1.0 {
        format!("{:.1} GiB", gib).replace(".0 GiB", " GiB")
    } else {
        format!("{} MiB", kib / 1024)
    }
}

pub fn fmt_bytes(b: u64) -> String {
    fmt_kib(b / 1024)
}

pub fn build(application: &adw::Application) {
    // before any window exists, so every window picks the icon up
    let icon_dir = settings::register_icon();
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&format!("{CSS}{}{}{}{}{}", banner::CSS, notice::CSS, graph::CSS, icons::CSS, updates::CSS));
    gtk::style_context_add_provider_for_display(
        &gtk::gdk::Display::default().expect("display"),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let config = Config::load();
    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title("ViRSHadmin")
        .default_width(config.window_width.unwrap_or(1180).clamp(360, 10000))
        .default_height(config.window_height.unwrap_or(760).clamp(400, 10000))
        .width_request(360)
        .height_request(400)
        .maximized(config.window_maximized)
        .build();

    // ---- sidebar
    let conn_model = gtk::StringList::new(&[]);
    let conn_drop = gtk::DropDown::builder().model(&conn_model).hexpand(true).tooltip_text("Connection").build();

    let new_vm_btn = gtk::Button::builder().icon_name("list-add-symbolic").tooltip_text("New VM").sensitive(false).build();
    let menu = gio::Menu::new();
    menu.append(Some("Add connection…"), Some("win.add-conn"));
    menu.append(Some("Remove this connection"), Some("win.remove-conn"));
    menu.append(Some("Reconnect"), Some("win.reconnect"));
    let prefs = gio::Menu::new();
    prefs.append(Some("Settings"), Some("win.settings"));
    menu.append_section(None, &prefs);
    let theme = gio::Menu::new();
    theme.append(Some("Follow system"), Some("win.theme::system"));
    theme.append(Some("Light"), Some("win.theme::light"));
    theme.append(Some("Dark"), Some("win.theme::dark"));
    menu.append_submenu(Some("Theme"), &theme);
    let about = gio::Menu::new();
    about.append(Some("Check for updates…"), Some("win.updates"));
    about.append(Some("About ViRSHadmin"), Some("win.about"));
    about.append(Some("Quit"), Some("win.quit"));
    menu.append_section(None, &about);
    let menu_btn = gtk::MenuButton::builder().icon_name("open-menu-symbolic").menu_model(&menu).build();

    let side_header = adw::HeaderBar::builder().show_title(false).build();
    side_header.pack_start(&new_vm_btn);
    side_header.pack_end(&menu_btn);
    // the same mark as the banner's, for when the banner is hidden
    let updates = updates::new();
    side_header.pack_end(&updates.button);

    let conn_box = gtk::Box::builder().margin_start(12).margin_end(12).margin_bottom(6).build();
    conn_box.append(&conn_drop);

    let list = gtk::ListBox::builder().css_classes(["navigation-sidebar"]).build();
    let placeholder = adw::StatusPage::builder()
        .icon_name("computer-symbolic")
        .title("No VMs")
        .description("Create one with the + button")
        .css_classes(["compact"])
        .build();
    list.set_placeholder(Some(&placeholder));
    let scroller = gtk::ScrolledWindow::builder().child(&list).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();

    let side_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
    side_box.append(&conn_box);
    side_box.append(&scroller);
    let side_tv = adw::ToolbarView::new();
    side_tv.add_top_bar(&side_header);
    side_tv.set_content(Some(&side_box));
    let sidebar_page = adw::NavigationPage::new(&side_tv, "Virtual Machines");

    // ---- content
    let host_details = gtk::Label::builder().justify(gtk::Justification::Center).selectable(true).visible(false).build();
    let unlock_btn = gtk::Button::builder().label("Unlock SSH key…").halign(gtk::Align::Center).css_classes(["suggested-action", "pill"]).visible(false).build();
    let host_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
    host_box.append(&unlock_btn);
    host_box.append(&host_details);
    let host_page = adw::StatusPage::builder().icon_name("computer-symbolic").title("ViRSHadmin").child(&host_box).vexpand(true).build();
    let host_info = info::InfoView::new(Some("Pick a VM on the left, or create a new one."));
    let host_stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
    host_stack.add_named(&host_page, Some("status"));
    host_stack.add_named(&host_info.root, Some("info"));
    let host_tv = adw::ToolbarView::new();
    host_tv.add_top_bar(&adw::HeaderBar::builder().title_widget(&adw::WindowTitle::new("Host", "")).build());
    host_tv.set_content(Some(&host_stack));

    let vm = vm_page::VmPage::new();
    let content_stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).build();
    content_stack.add_named(&host_tv, Some("host"));
    content_stack.add_named(&vm.root, Some("vm"));
    let pve_page = pve_page::PvePage::new();
    content_stack.add_named(&pve_page.root, Some("pve"));
    let content_page = adw::NavigationPage::new(&content_stack, "Host");

    let split = adw::NavigationSplitView::builder()
        .sidebar(&sidebar_page)
        .content(&content_page)
        .min_sidebar_width(270.0)
        .max_sidebar_width(380.0)
        .build();

    let toasts = adw::ToastOverlay::new();
    toasts.set_child(Some(&split));
    toasts.set_vexpand(true);
    let banner = banner::new();
    banner.root.set_visible(config.show_banner);
    let outer = gtk::Box::builder().orientation(gtk::Orientation::Vertical).build();
    outer.append(&banner.root);
    outer.append(&toasts);
    window.set_content(Some(&outer));

    let bp = adw::Breakpoint::new(adw::BreakpointCondition::parse("max-width: 720sp").unwrap());
    bp.add_setter(&split, "collapsed", Some(&true.to_value()));
    window.add_breakpoint(bp);

    let app = Rc::new(App {
        window: window.clone(),
        toasts,
        split,
        backend: RefCell::new(None),
        pve: RefCell::new(None),
        pve_guests: RefCell::new(Vec::new()),
        pve_page,
        pve_sampler: RefCell::new(crate::hoststats::Sampler::remote()),
        pve_reading: Cell::new(false),
        host: RefCell::new(None),
        config: RefCell::new(config),
        conn_model,
        conn_drop: conn_drop.clone(),
        list: list.clone(),
        rows: RefCell::new(Vec::new()),
        vms: RefCell::new(Vec::new()),
        selected: RefCell::new(None),
        content_stack,
        host_page,
        unlock_btn,
        locked_keys: RefCell::new(Vec::new()),
        host_details,
        host_stack,
        host_info,
        content_page,
        new_vm_btn: new_vm_btn.clone(),
        generation: Cell::new(0),
        refreshing: Cell::new(false),
        refresh_failed: Cell::new(false),
        cpu: RefCell::new(HashMap::new()),
        vm,
        web: RefCell::new(None),
        web_error: RefCell::new(None),
        tray: RefCell::new(None),
        told_tray: Cell::new(false),
        banner,
        updates,
        updates_changed: RefCell::new(None),
        jobs: Cell::new(0),
        run_counted: Cell::new(false),
        sampler: RefCell::new(crate::hoststats::Sampler::new()),
        sampling: Cell::new(false),
    });
    app.vm.wire(&app);
    updates::init(&app);

    // ---- signals
    {
        let app = app.clone();
        list.connect_row_activated(move |_, row| {
            let name = app.rows.borrow().get(row.index() as usize).map(|r| r.0.clone());
            if name.is_some() && name != *app.selected.borrow() {
                app.select(name);
            } else if name.is_some() {
                app.split.set_show_content(true);
            }
        });
    }
    {
        let app = app.clone();
        list.connect_row_selected(move |_, row| {
            let Some(row) = row else { return };
            let name = app.rows.borrow().get(row.index() as usize).map(|r| r.0.clone());
            if name.is_some() && name != *app.selected.borrow() {
                app.select(name);
            }
        });
    }
    {
        let app = app.clone();
        new_vm_btn.connect_clicked(move |_| dialogs::new_vm(&app));
    }

    let add_action = |name: &str, f: Box<dyn Fn(&Rc<App>)>| {
        let a = gio::SimpleAction::new(name, None);
        let app = app.clone();
        a.connect_activate(move |_, _| f(&app));
        window.add_action(&a);
    };
    add_action("new-vm", Box::new(|app| if app.backend.borrow().is_some() { dialogs::new_vm(app) }));
    add_action("refresh", Box::new(|app| {
        app.refresh();
        app.load_host_info();
        if app.selected.borrow().is_some() {
            app.vm.load(app);
        }
    }));
    {
        let tab = gio::SimpleAction::new("tab", Some(glib::VariantTy::INT32));
        let app = app.clone();
        tab.connect_activate(move |_, v| {
            if let Some(i) = v.and_then(|v| v.get::<i32>()) {
                app.vm.show_tab(i);
            }
        });
        window.add_action(&tab);
    }
    add_action("settings", Box::new(|app| settings::show(app)));
    add_action("add-conn", Box::new(|app| dialogs::add_connection(app)));
    add_action(
        "remove-conn",
        Box::new(|app| {
            let idx = app.conn_drop.selected() as usize;
            let mut cfg = app.config.borrow_mut();
            if cfg.connections.len() <= 1 || idx >= cfg.connections.len() {
                drop(cfg);
                app.toast("Keep at least one connection");
                return;
            }
            cfg.connections.remove(idx);
            cfg.save();
            drop(cfg);
            app.reload_conn_model();
            app.conn_drop.set_selected(0);
        }),
    );
    add_action(
        "reconnect",
        Box::new(|app| {
            let i = app.conn_drop.selected() as usize;
            app.connect_index(i);
        }),
    );
    {
        let w = Rc::downgrade(&app);
        app.unlock_btn.connect_clicked(move |_| {
            if let Some(app) = w.upgrade() {
                key_unlock::ask(&app);
            }
        });
    }
    add_action("updates", Box::new(|app| updates::open(app, true)));
    add_action("quit", Box::new(|app| app.quit()));
    add_action(
        "about",
        Box::new(|app| {
            let d = adw::AboutDialog::builder()
                .application_name("ViRSHadmin")
                .application_icon(settings::APP_ID)
                .version(env!("CARGO_PKG_VERSION"))
                .comments("libvirt VM manager without the XML pain")
                .website("https://github.com/iceM0nger/ViRSHadmin")
                .issue_url("https://github.com/iceM0nger/ViRSHadmin/issues")
                .license_type(gtk::License::MitX11)
                .build();
            d.present(Some(&app.window));
        }),
    );

    // theme: follow system unless overridden, remembered in the config
    {
        let current = app.config.borrow().theme.clone().unwrap_or_else(|| "system".into());
        apply_theme(&current);
        let act = gio::SimpleAction::new_stateful("theme", Some(glib::VariantTy::STRING), &current.to_variant());
        let app2 = app.clone();
        act.connect_activate(move |a, v| {
            let Some(t) = v.and_then(|v| v.get::<String>()) else { return };
            a.set_state(&t.to_variant());
            apply_theme(&t);
            let mut cfg = app2.config.borrow_mut();
            cfg.theme = Some(t);
            cfg.save();
        });
        window.add_action(&act);
    }

    settings::init(&app);

    // connection list
    app.reload_conn_model();
    let start_idx = {
        let cfg = app.config.borrow();
        cfg.last.as_ref().and_then(|u| cfg.connections.iter().position(|c| &c.uri == u)).unwrap_or(0)
    };
    conn_drop.set_selected(start_idx as u32);
    {
        let app = app.clone();
        conn_drop.connect_selected_notify(move |d| {
            let i = d.selected();
            if i != gtk::INVALID_LIST_POSITION {
                app.connect_index(i as usize);
            }
        });
    }
    app.connect_index(start_idx);

    for v in [&app.host_info, &app.vm.info, &app.pve_page.info] {
        let app = app.clone();
        v.refresh_btn.connect_clicked(move |_| app.load_host_info());
    }

    // tray icon first, so the web UI address can show in its tooltip
    *app.tray.borrow_mut() = tray::spawn(&app, icon_dir);

    // web UI runs alongside the window (Settings → Web UI, or --no-web to skip)
    if !NO_WEB.with(|n| n.get()) {
        app.start_web();
    }
    // developer aid for README screenshots:
    // VIRSHADMIN_SCREENSHOT=out.png [VIRSHADMIN_SCREENSHOT_DELAY=secs] renders
    // the window to a PNG at 2x after the delay, then quits
    if let Ok(path) = std::env::var("VIRSHADMIN_SCREENSHOT") {
        let delay = std::env::var("VIRSHADMIN_SCREENSHOT_DELAY").ok().and_then(|d| d.parse().ok()).unwrap_or(65);
        let app = app.clone();
        glib::timeout_add_seconds_local_once(delay, move || {
            match screenshot(&app.window, &path) {
                Ok(()) => eprintln!("screenshot saved to {path}"),
                Err(e) => eprintln!("screenshot failed: {e}"),
            }
            app.quit();
        });
    }

    // live graphs: sample once a second while the window is up, so the
    // history is already there when you open Info
    {
        let app = app.clone();
        glib::timeout_add_local(Duration::from_secs(1), move || {
            if app.window.is_visible() {
                app.sample_host();
                let pve = app.pve.borrow().clone();
                app.vm.tick_stats(&app);
                // the Proxmox server: one SSH read a second, the same graphs
                if let Some(p) = pve.filter(|_| !app.pve_reading.get()) {
                    app.pve_reading.set(true);
                    pve_page::run(&app, p, |p| p.snapshot(), |app, r| {
                        app.pve_reading.set(false);
                        if let Ok(snap) = r {
                            let mut s = app.pve_sampler.borrow_mut();
                            s.feed(snap);
                            app.host_info.update_live(&s.hist);
                            app.pve_page.info.update_live(&s.hist);
                        }
                    });
                }
            }
            glib::ControlFlow::Continue
        });
    }
    // remember the size shortly after resizing stops (also survives logout/crash)
    {
        let pending: Rc<RefCell<Option<glib::SourceId>>> = Rc::default();
        for prop in ["default-width", "default-height", "maximized"] {
            let app = app.clone();
            let pending = pending.clone();
            window.connect_notify_local(Some(prop), move |_, _| {
                if let Some(id) = pending.borrow_mut().take() {
                    id.remove();
                }
                let app = app.clone();
                let p2 = pending.clone();
                *pending.borrow_mut() = Some(glib::timeout_add_local_once(Duration::from_millis(800), move || {
                    p2.borrow_mut().take();
                    app.save_geometry();
                }));
            });
        }
    }
    {
        let app = app.clone();
        window.connect_close_request(move |_| {
            // with a tray icon, closing only hides: the web UI keeps running
            if app.tray.borrow().is_some() && app.config.borrow().close_to_tray {
                app.hide_to_tray();
                return glib::Propagation::Stop;
            }
            app.quit();
            glib::Propagation::Proceed
        });
    }

    // live refresh
    {
        let app = app.clone();
        glib::timeout_add_local(Duration::from_secs(2), move || {
            if app.window.is_visible() {
                app.refresh();
            }
            glib::ControlFlow::Continue
        });
    }

    // --hidden (autostart): stay in the tray, but only if there is one to come back from
    if HIDDEN.with(|h| h.get()) && app.tray.borrow().is_some() {
        app.told_tray.set(true);
    } else {
        app.count_run_once();
        window.present();
    }
}

/// Render a window to a PNG at twice its size (see VIRSHADMIN_SCREENSHOT).
fn screenshot(window: &adw::ApplicationWindow, path: &str) -> Result<(), String> {
    let (w, h) = (window.width() as f32, window.height() as f32);
    let paintable = gtk::WidgetPaintable::new(Some(window));
    let snap = gtk::Snapshot::new();
    snap.scale(2.0, 2.0);
    paintable.snapshot(&snap, w as f64, h as f64);
    let node = snap.to_node().ok_or("nothing to render")?;
    let renderer = gtk::gsk::CairoRenderer::new();
    renderer.realize(None).map_err(|e| e.to_string())?;
    let tex = renderer.render_texture(&node, Some(&gtk::graphene::Rect::new(0.0, 0.0, w * 2.0, h * 2.0)));
    renderer.unrealize();
    tex.save_to_png(path).map_err(|e| e.to_string())
}
