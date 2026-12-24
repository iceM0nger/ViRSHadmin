//! Live numbers about the PC this runs on, sampled once a second from /proc
//! and /sys, with the last 60 seconds kept for the Info tab's graphs.
//! Linux only; elsewhere `Sampler::sample` simply finds nothing.

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::time::Instant;

/// Where the numbers come from: this PC's own /proc and /sys, or a copy of
/// another machine's (a Proxmox server, read over SSH once a second).
#[derive(Clone, Debug, Default)]
pub enum Src {
    #[default]
    Local,
    Snap(Snapshot),
}

/// Files, paths that exist and symlink targets from another machine.
#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub files: std::collections::HashMap<String, String>,
    pub exists: std::collections::HashSet<String>,
    pub links: std::collections::HashMap<String, String>,
    /// `ip -j addr show` output
    pub ip_json: String,
}

impl Snapshot {
    /// Parse the output of the snapshot script (see `pve::SNAP_SCRIPT`):
    /// `@@files` with `path\0line` lines, `@@exists`, `@@links` + `@@real`, `@@ip`.
    pub fn parse(out: &str) -> Snapshot {
        let mut s = Snapshot::default();
        let mut part = "";
        let (mut links, mut real) = (Vec::new(), Vec::new());
        for l in out.lines() {
            if let Some(p) = l.strip_prefix("@@").filter(|p| p.chars().all(|c| c.is_ascii_lowercase())) {
                part = p;
                continue;
            }
            match part {
                "files" => {
                    if let Some((path, line)) = l.split_once('\0') {
                        let e = s.files.entry(path.to_string()).or_default();
                        if !e.is_empty() {
                            e.push('\n');
                        }
                        e.push_str(line);
                        // a file's parent dirs exist too
                        let mut d = Path::new(path).parent();
                        while let Some(x) = d.filter(|x| x.as_os_str().len() > 1) {
                            if !s.exists.insert(x.to_string_lossy().into_owned()) {
                                break;
                            }
                            d = x.parent();
                        }
                    }
                }
                "exists" => {
                    s.exists.insert(l.to_string());
                }
                "links" => links.push(l.to_string()),
                "real" => real.push(l.to_string()),
                "ip" => {
                    s.ip_json.push_str(l);
                    s.ip_json.push('\n');
                }
                _ => {}
            }
        }
        s.links = links.into_iter().zip(real).collect();
        for k in s.links.keys() {
            s.exists.insert(k.clone());
        }
        s
    }
}

impl Src {
    fn key(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }
    pub fn is_local(&self) -> bool {
        matches!(self, Src::Local)
    }
    /// The whole file as it is.
    pub fn raw(&self, p: impl AsRef<Path>) -> Option<String> {
        match self {
            Src::Local => fs::read_to_string(p).ok(),
            Src::Snap(s) => s.files.get(&Self::key(p.as_ref())).map(|v| format!("{v}\n")),
        }
    }
    /// The file, trimmed.
    pub fn read(&self, p: impl AsRef<Path>) -> Option<String> {
        self.raw(p).map(|s| s.trim().to_string())
    }
    pub fn exists(&self, p: impl AsRef<Path>) -> bool {
        match self {
            Src::Local => p.as_ref().exists(),
            Src::Snap(s) => {
                let k = Self::key(p.as_ref());
                s.exists.contains(&k) || s.files.contains_key(&k)
            }
        }
    }
    /// Where a symlink really points.
    pub fn real(&self, p: impl AsRef<Path>) -> Option<String> {
        match self {
            Src::Local => fs::canonicalize(p).ok().map(|p| p.to_string_lossy().into_owned()),
            Src::Snap(s) => s.links.get(&Self::key(p.as_ref())).cloned(),
        }
    }
    /// The full paths of what's in a directory.
    pub fn list(&self, dir: impl AsRef<Path>) -> Vec<std::path::PathBuf> {
        match self {
            Src::Local => fs::read_dir(dir).map(|d| d.flatten().map(|e| e.path()).collect()).unwrap_or_default(),
            Src::Snap(s) => {
                let pre = format!("{}/", Self::key(dir.as_ref()));
                let mut v: Vec<String> = s
                    .exists
                    .iter()
                    .chain(s.files.keys())
                    .filter_map(|k| k.strip_prefix(&pre).map(|rest| format!("{pre}{}", rest.split('/').next().unwrap_or(rest))))
                    .collect();
                v.sort();
                v.dedup();
                v.into_iter().map(Into::into).collect()
            }
        }
    }
}

/// Seconds of history kept for each graph.
pub const HISTORY: usize = 60;

/// A ring of the last HISTORY values.
#[derive(Clone, Debug, Default)]
pub struct Ring(pub VecDeque<f64>);

impl Ring {
    pub fn push(&mut self, v: f64) {
        if self.0.len() == HISTORY {
            self.0.pop_front();
        }
        self.0.push_back(v);
    }
    pub fn last(&self) -> f64 {
        self.0.back().copied().unwrap_or(0.0)
    }
}

/// CPUs that share one L3 cache (one CCD on Ryzen).
#[derive(Clone, Debug, PartialEq)]
pub struct CoreGroup {
    pub cpus: Vec<usize>,
    pub l3_kib: u64,
    /// "3D V-Cache" for the CCD with the bigger L3 on X3D chips
    pub tag: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct Temp {
    pub label: String,
    pub hist: Ring,
}

/// One IP address on an interface.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Addr {
    pub ip: String,
    pub prefix: u8,
    pub v6: bool,
    /// reachable from the internet (not private, CGNAT, link-local or ULA)
    pub public: bool,
}

/// One network interface, with its traffic.
#[derive(Clone, Debug, Default)]
pub struct Iface {
    pub name: String,
    /// "Ethernet", "Wi-Fi", "Bridge", "VM NIC (tap)", "VPN / tunnel", "Virtual"
    pub kind: &'static str,
    /// "up", "down", "unknown"…
    pub state: String,
    pub mac: String,
    pub mtu: u32,
    /// link speed in Mb/s when known
    pub speed: Option<u32>,
    /// bridge it's plugged into (vnetN → virbr0)
    pub master: Option<String>,
    pub addrs: Vec<Addr>,
    /// carries the default route: the way out to the internet
    pub default_route: bool,
    pub rx: Ring,
    pub tx: Ring,
    pub rx_total: u64,
    pub tx_total: u64,
}

/// One physical disk, Windows Task Manager style.
#[derive(Clone, Debug, Default)]
pub struct DiskDev {
    pub name: String,
    pub model: String,
    /// "NVMe SSD", "SSD", "HDD", "USB", "CD/DVD"
    pub kind: &'static str,
    pub size: u64,
    /// mount points of it and its partitions
    pub mounts: Vec<String>,
    /// bytes per second
    pub read: Ring,
    pub write: Ring,
    /// share of the second the disk was busy, %
    pub active: Ring,
    /// average time per request this second, ms
    pub response: Ring,
    pub read_total: u64,
    pub write_total: u64,
}

/// /proc/diskstats numbers for one disk.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DiskCounters {
    pub reads: u64,
    pub read_sectors: u64,
    pub read_ms: u64,
    pub writes: u64,
    pub write_sectors: u64,
    pub write_ms: u64,
    pub busy_ms: u64,
}

pub fn parse_disks(s: &str, is_disk: impl Fn(&str) -> bool) -> Vec<(String, DiskCounters)> {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let name = *f.get(2)?;
            if !is_disk(name) {
                return None;
            }
            let n = |i: usize| f.get(i).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            Some((name.to_string(), DiskCounters { reads: n(3), read_sectors: n(5), read_ms: n(6), writes: n(7), write_sectors: n(9), write_ms: n(10), busy_ms: n(12) }))
        })
        .collect()
}

/// What kind of disk `name` is, from sysfs.
fn disk_kind(src: &Src, name: &str) -> &'static str {
    let b = Path::new("/sys/block").join(name);
    let real = src.real(&b).unwrap_or_default();
    if name.starts_with("sr") {
        "CD/DVD"
    } else if real.contains("/usb") {
        "USB"
    } else if name.starts_with("nvme") {
        "NVMe SSD"
    } else if src.read(b.join("queue/rotational")).as_deref() == Some("1") {
        "HDD"
    } else {
        "SSD"
    }
}

/// Real mount points on `disk` or its partitions, from /proc/self/mountinfo:
/// no bind mounts (container and sandbox plumbing), no /run, /proc, /sys.
fn disk_mounts(mountinfo: &str, disk: &str) -> Vec<String> {
    let mut out: Vec<String> = mountinfo
        .lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let f: Vec<&str> = left.split_whitespace().collect();
            let (root, at) = (*f.get(3)?, f.get(4)?.replace("\\040", " "));
            let dev = right.split_whitespace().nth(1)?.strip_prefix("/dev/")?;
            let part = dev.strip_prefix(disk)?;
            let ours = part.is_empty() || part.chars().all(|c| c.is_ascii_digit()) || part.strip_prefix('p').is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit()));
            // the fs root, or a btrfs subvolume like /@home; anything deeper is a bind mount
            let whole = root == "/" || (root.starts_with("/@") && root.matches('/').count() == 1);
            let plumbing = ["/run/", "/proc", "/sys", "/var/lib/containers", "/var/lib/docker"].iter().any(|p| at.starts_with(p)) || at.contains("/containers/storage/");
            (ours && whole && !plumbing).then_some(at)
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Everything the graphs draw.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub cpu: Ring,
    /// latest load of each logical CPU, 0..=100
    pub cores: Vec<f64>,
    /// load history of each logical CPU
    pub core_hist: Vec<Ring>,
    /// latest clock of each logical CPU in MHz (0 when unknown)
    pub mhz: Vec<f64>,
    pub groups: Vec<CoreGroup>,
    /// per-CCD temperatures (k10temp Tccd1, Tccd2…) in group order
    pub ccd_temp: Vec<f64>,
    pub mem: Ring,
    pub swap: Ring,
    pub mem_used: u64,
    pub mem_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    pub net_rx: Ring,
    pub net_tx: Ring,
    pub disk_r: Ring,
    pub disk_w: Ring,
    pub temps: Vec<Temp>,
    pub gpus: Vec<crate::hostdev::Gpu>,
    /// connected monitors (refreshed every 5 s)
    pub monitors: Vec<crate::hostdev::Monitor>,
    /// CPU package and core power in watts (RAPL), and energy used since start in Wh
    pub power_pkg: Ring,
    pub power_core: Ring,
    pub energy_wh: f64,
    /// RAPL exists but this user can't read it (root-only on some distros)
    pub power_denied: bool,
    /// every interface but loopback, internet-facing first
    pub ifaces: Vec<Iface>,
    /// every whole disk (not partitions, loop or zram), in name order
    pub disks: Vec<DiskDev>,
    /// network drives (NFS, SMB, SSHFS…)
    pub shares: Vec<crate::netdisks::Share>,
    /// the address the internet sees (looked up in the background)
    pub public_ip: Option<String>,
    /// at least one sample was taken
    pub ready: bool,
    /// another machine's /run/udev/data/+dmi:id (its RAM modules)
    pub dmi_udev: Option<String>,
    /// these numbers are another machine's (no GPUs, programs or public IP from here)
    pub remote: bool,
}

#[derive(Default)]
pub struct Sampler {
    cpu: Vec<(u64, u64)>,
    net: Option<(u64, u64)>,
    ifnet: std::collections::HashMap<String, (u64, u64)>,
    rapl: Vec<Option<u64>>,
    engines: crate::gpuengines::Sampler,
    ticks: u64,
    disk: Option<(u64, u64)>,
    /// per-disk counters last second
    disk_prev: std::collections::HashMap<String, DiskCounters>,
    net_disks: crate::netdisks::Sampler,
    at: Option<Instant>,
    pub hist: History,
    pub src: Src,
    /// extra "used by" notes per disk name (sda → "VM 250 trueNAS")
    pub disk_notes: std::collections::HashMap<String, Vec<String>>,
}

impl Sampler {
    pub fn new() -> Self {
        let mut s = Sampler::default();
        s.hist.groups = core_groups(&Src::Local, Path::new("/sys/devices/system/cpu"));
        s
    }

    /// A sampler for another machine, fed with `feed`.
    pub fn remote() -> Self {
        Sampler { src: Src::Snap(Snapshot::default()), ..Default::default() }
    }

    /// A fresh read of the other machine: sample it.
    pub fn feed(&mut self, snap: Snapshot) {
        self.src = Src::Snap(snap);
        if self.hist.groups.is_empty() {
            self.hist.groups = core_groups(&self.src, Path::new("/sys/devices/system/cpu"));
        }
        self.sample();
        self.hist.remote = true;
        if let Src::Snap(s) = &self.src {
            self.hist.dmi_udev = s.files.get("/run/udev/data/+dmi:id").cloned();
        }
    }

    /// Read everything once; call about once a second.
    pub fn sample(&mut self) {
        let now = Instant::now();
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0).max(0.001);
        let first = self.at.is_none();
        self.at = Some(now);
        let src = &self.src;
        let h = &mut self.hist;

        // CPU: the first line is the total, then one per CPU
        if let Some(stat) = src.raw("/proc/stat") {
            let now_cpu = parse_stat(&stat);
            if !first && now_cpu.len() == self.cpu.len() && !now_cpu.is_empty() {
                let loads: Vec<f64> = now_cpu.iter().zip(&self.cpu).map(|(n, p)| busy_pct(*p, *n)).collect();
                h.cpu.push(loads[0]);
                h.cores = loads[1..].to_vec();
                if h.core_hist.len() != h.cores.len() {
                    h.core_hist = vec![Ring::default(); h.cores.len()];
                }
                for (r, l) in h.core_hist.iter_mut().zip(&h.cores) {
                    r.push(*l);
                }
            }
            self.cpu = now_cpu;
        }
        h.mhz = (0..h.cores.len().max(self.cpu.len().saturating_sub(1)))
            .map(|i| {
                src.read(format!("/sys/devices/system/cpu/cpu{i}/cpufreq/scaling_cur_freq"))
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .map(|k| k / 1000.0)
                    .unwrap_or(0.0)
            })
            .collect();

        if let Some(m) = src.raw("/proc/meminfo") {
            let (total, avail, st, sf) = parse_meminfo(&m);
            h.mem_total = total;
            h.mem_used = total.saturating_sub(avail);
            h.swap_total = st;
            h.swap_used = st.saturating_sub(sf);
            h.mem.push(pct(h.mem_used, total));
            h.swap.push(pct(h.swap_used, st));
        }

        if let Some(d) = src.raw("/proc/net/dev") {
            // every interface: details every 5 s (or when the set changes), traffic every second
            let counters = parse_net_all(&d);
            let names: Vec<&str> = counters.iter().map(|c| c.0.as_str()).collect();
            let known: Vec<&str> = h.ifaces.iter().map(|i| i.name.as_str()).collect();
            if self.ticks % 5 == 0 || names.iter().any(|n| !known.contains(n)) || known.len() != names.len() {
                let mut fresh = read_ifaces(src, &names);
                for f in &mut fresh {
                    if let Some(old) = h.ifaces.iter().find(|o| o.name == f.name) {
                        f.rx = old.rx.clone();
                        f.tx = old.tx.clone();
                    }
                }
                h.ifaces = fresh;
            }
            for (name, rx, tx) in &counters {
                if let Some(i) = h.ifaces.iter_mut().find(|i| &i.name == name) {
                    if let (Some(p), false) = (self.ifnet.get(name), first) {
                        i.rx.push(rx.saturating_sub(p.0) as f64 / secs);
                        i.tx.push(tx.saturating_sub(p.1) as f64 / secs);
                    }
                    i.rx_total = *rx;
                    i.tx_total = *tx;
                }
                self.ifnet.insert(name.clone(), (*rx, *tx));
            }
            self.ticks += 1;
            let cur = parse_net(&d, |i| src.exists(format!("/sys/class/net/{i}/device")));
            if let (Some(p), false) = (self.net, first) {
                h.net_rx.push(cur.0.saturating_sub(p.0) as f64 / secs);
                h.net_tx.push(cur.1.saturating_sub(p.1) as f64 / secs);
            }
            self.net = Some(cur);
        }

        if let Some(d) = src.raw("/proc/diskstats") {
            let cur = parse_disk(&d, |dev| src.exists(format!("/sys/block/{dev}/device")));
            if let (Some(p), false) = (self.disk, first) {
                // sectors are always 512 bytes in diskstats
                h.disk_r.push(cur.0.saturating_sub(p.0) as f64 * 512.0 / secs);
                h.disk_w.push(cur.1.saturating_sub(p.1) as f64 * 512.0 / secs);
            }
            self.disk = Some(cur);

            // each disk on its own, with details every 5 s
            let now_disks = parse_disks(&d, |dev| src.exists(format!("/sys/block/{dev}/device")));
            let names: Vec<&String> = now_disks.iter().map(|d| &d.0).collect();
            let fresh = h.disks.iter().map(|d| &d.name).ne(names.iter().copied());
            if fresh || self.ticks % 5 == 1 {
                let mounts = src.raw("/proc/self/mountinfo").unwrap_or_default();
                let mut list: Vec<DiskDev> = Vec::new();
                for (name, _) in &now_disks {
                    let b = Path::new("/sys/block").join(name);
                    let old = h.disks.iter().find(|d| d.name == *name).cloned().unwrap_or_default();
                    list.push(DiskDev {
                        name: name.clone(),
                        model: src.read(b.join("device/model")).unwrap_or_default(),
                        kind: disk_kind(src, name),
                        size: src.read(b.join("size")).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0) * 512,
                        mounts: {
                            let mut m = disk_mounts(&mounts, name);
                            m.extend(self.disk_notes.get(name).cloned().unwrap_or_default());
                            m
                        },
                        ..old
                    });
                }
                h.disks = list;
            }
            for (name, c) in &now_disks {
                let Some(dd) = h.disks.iter_mut().find(|d| d.name == *name) else { continue };
                dd.read_total = c.read_sectors * 512;
                dd.write_total = c.write_sectors * 512;
                if let (Some(p), false) = (self.disk_prev.get(name), first) {
                    dd.read.push(c.read_sectors.saturating_sub(p.read_sectors) as f64 * 512.0 / secs);
                    dd.write.push(c.write_sectors.saturating_sub(p.write_sectors) as f64 * 512.0 / secs);
                    dd.active.push((c.busy_ms.saturating_sub(p.busy_ms) as f64 / (secs * 10.0)).clamp(0.0, 100.0));
                    let ios = (c.reads + c.writes).saturating_sub(p.reads + p.writes);
                    let ms = (c.read_ms + c.write_ms).saturating_sub(p.read_ms + p.write_ms);
                    dd.response.push(if ios > 0 { ms as f64 / ios as f64 } else { 0.0 });
                }
            }
            self.disk_prev = now_disks.into_iter().collect();
        }
        if src.is_local() {
            self.net_disks.sample(&mut h.shares, secs);
        }

        // power: RAPL counts energy in µJ and wraps at max_energy_range_uj
        let zones = rapl_zones(src, Path::new("/sys/class/powercap"));
        h.power_denied = zones.iter().any(|z| z.2.is_none());
        if self.rapl.len() != zones.len() {
            self.rapl = vec![None; zones.len()];
        }
        for (i, (name, max, now)) in zones.iter().enumerate() {
            let (Some(now), Some(prev)) = (*now, self.rapl[i]) else {
                self.rapl[i] = *now;
                continue;
            };
            let used = if now >= prev { now - prev } else { now + max.saturating_sub(prev) };
            let watts = used as f64 / 1e6 / secs;
            if name.starts_with("package") {
                h.power_pkg.push(watts);
                h.energy_wh += used as f64 / 1e6 / 3600.0;
            } else if name == "core" {
                h.power_core.push(watts);
            }
            self.rapl[i] = Some(now);
        }

        let (temps, ccd) = read_temps(src, Path::new("/sys/class/hwmon"));
        h.ccd_temp = ccd;
        for (label, v) in temps {
            match h.temps.iter_mut().find(|t| t.label == label) {
                Some(t) => t.hist.push(v),
                None => {
                    let mut t = Temp { label, hist: Ring::default() };
                    t.hist.push(v);
                    h.temps.push(t);
                }
            }
        }

        // GPUs every second (keeping each one's history), monitors every 5 s
        let local = src.is_local();
        let mut engine_loads = if local { self.engines.sample() } else { Default::default() };
        for (fresh, busy, memp, watts) in if local { crate::hostdev::read_gpus() } else { Vec::new() } {
            let mut g = match h.gpus.iter().position(|o| o.pci == fresh.pci) {
                Some(k) => {
                    let old = h.gpus.remove(k);
                    crate::hostdev::Gpu { busy: old.busy, mem_pct: old.mem_pct, power: old.power, hist: old.hist, ..fresh }
                }
                None => fresh,
            };
            // engines: DRM fdinfo when the driver has it, else what the card reports
            let from_fdinfo = engine_loads.remove(&g.pci).filter(|e| !e.is_empty()).map(|mut e| {
                if let Some(m) = g.mem_busy {
                    e.push(("Memory controller".to_string(), m));
                }
                e
            });
            g.engines = from_fdinfo.unwrap_or_else(|| {
                let mut e = Vec::new();
                if g.live {
                    let nv = g.vendor == "NVIDIA";
                    e.push((if nv { "3D / Compute" } else { "GPU" }.to_string(), busy.unwrap_or(0.0)));
                    if let Some(m) = g.mem_busy {
                        e.push(("Memory controller".to_string(), m));
                    }
                    if let Some(v) = g.enc {
                        e.push(("Video Encode".to_string(), v));
                    }
                    if let Some(v) = g.dec {
                        e.push(("Video Decode".to_string(), v));
                    }
                }
                e
            });
            if g.live {
                g.busy.push(busy.unwrap_or(0.0));
                if let Some(m) = memp {
                    g.mem_pct.push(m);
                }
                if let Some(w) = watts {
                    g.power.push(w);
                }
                let mut hist = std::mem::take(&mut g.hist);
                hist.push(&g);
                g.hist = hist;
            }
            h.gpus.push(g);
        }
        // live cards first, the busiest-looking (most memory) first
        h.gpus.sort_by(|a, b| b.live.cmp(&a.live).then(b.vram_total.cmp(&a.vram_total)));
        if local && (self.ticks % 5 == 1 || h.monitors.is_empty() && self.ticks < 3) {
            h.monitors = crate::hostdev::read_monitors();
        }
        h.ready = !h.cpu.0.is_empty();
    }
}

fn pct(a: u64, b: u64) -> f64 {
    if b == 0 { 0.0 } else { a as f64 * 100.0 / b as f64 }
}

/// (busy, total) jiffies for the total line and each cpuN line.
pub fn parse_stat(s: &str) -> Vec<(u64, u64)> {
    s.lines()
        .filter(|l| l.starts_with("cpu"))
        .map(|l| {
            let v: Vec<u64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
            // user nice system idle iowait irq softirq steal (guest is already in user)
            let total: u64 = v.iter().take(8).sum();
            let idle = v.get(3).copied().unwrap_or(0) + v.get(4).copied().unwrap_or(0);
            (total.saturating_sub(idle), total)
        })
        .collect()
}

pub fn busy_pct(prev: (u64, u64), now: (u64, u64)) -> f64 {
    let dt = now.1.saturating_sub(prev.1);
    if dt == 0 {
        return 0.0;
    }
    (now.0.saturating_sub(prev.0) as f64 * 100.0 / dt as f64).clamp(0.0, 100.0)
}

/// (MemTotal, MemAvailable, SwapTotal, SwapFree) in bytes.
pub fn parse_meminfo(s: &str) -> (u64, u64, u64, u64) {
    let get = |k: &str| {
        s.lines()
            .find(|l| l.starts_with(k) && l[k.len()..].starts_with(':'))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    (get("MemTotal"), get("MemAvailable"), get("SwapTotal"), get("SwapFree"))
}

/// Received and sent bytes summed over physical interfaces (`is_phys`).
pub fn parse_net(s: &str, is_phys: impl Fn(&str) -> bool) -> (u64, u64) {
    s.lines()
        .skip(2)
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            let name = name.trim();
            if name == "lo" || !is_phys(name) {
                return None;
            }
            let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            Some((*v.first()?, *v.get(8)?))
        })
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// RAPL zones: (name, wrap value, energy now in µJ or None when unreadable).
/// Only the first package and its core zone, so multi-socket boxes don't double up.
fn rapl_zones(src: &Src, dir: &Path) -> Vec<(String, u64, Option<u64>)> {
    let mut out = Vec::new();
    for z in ["intel-rapl:0", "intel-rapl:0:0"] {
        let d = dir.join(z);
        let Some(name) = src.read(d.join("name")) else { continue };
        let max = src.read(d.join("max_energy_range_uj")).and_then(|v| v.parse().ok()).unwrap_or(u64::MAX);
        out.push((name, max, src.read(d.join("energy_uj")).and_then(|v| v.parse().ok())));
    }
    out
}

/// (name, received, sent) for every interface but loopback.
pub fn parse_net_all(s: &str) -> Vec<(String, u64, u64)> {
    s.lines()
        .skip(2)
        .filter_map(|l| {
            let (name, rest) = l.split_once(':')?;
            let name = name.trim();
            if name == "lo" {
                return None;
            }
            let v: Vec<u64> = rest.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            Some((name.to_string(), *v.first()?, *v.get(8)?))
        })
        .collect()
}

/// Is this address one the internet can reach?
pub fn is_public(ip: &str) -> bool {
    match ip.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => {
            let o = a.octets();
            !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified() || a.is_broadcast()
                // carrier-grade NAT 100.64.0.0/10
                || (o[0] == 100 && (64..128).contains(&o[1])))
        }
        Ok(std::net::IpAddr::V6(a)) => {
            let s = a.segments()[0];
            // global unicast is 2000::/3; fe80 link-local and fc00::/7 ULA aren't
            (0x2000..0x4000).contains(&s)
        }
        Err(_) => false,
    }
}

/// Interfaces named in the default routes (/proc/net/route, /proc/net/ipv6_route).
fn default_route_ifaces(src: &Src) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(r) = src.raw("/proc/net/route") {
        v.extend(parse_default_v4(&r));
    }
    if let Some(r) = src.raw("/proc/net/ipv6_route") {
        for l in r.lines() {
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() >= 10 && f[0] == "00000000000000000000000000000000" && f[1] == "00" && f[9] != "lo" && !v.contains(&f[9].to_string()) {
                v.push(f[9].to_string());
            }
        }
    }
    v
}

pub fn parse_default_v4(route: &str) -> Vec<String> {
    route
        .lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (f.len() > 7 && f[1] == "00000000" && f[7] == "00000000").then(|| f[0].to_string())
        })
        .collect()
}

/// Details of the named interfaces; the one with the default route first.
fn read_ifaces(src: &Src, names: &[&str]) -> Vec<Iface> {
    let addrs = match src {
        Src::Local => read_addrs(),
        Src::Snap(s) => parse_ip_json(&s.ip_json),
    };
    let defaults = default_route_ifaces(src);
    let mut v: Vec<Iface> = names
        .iter()
        .map(|&name| {
            let d = Path::new("/sys/class/net").join(name);
            let has = |f: &str| src.exists(d.join(f));
            let kind = if has("wireless") || has("phy80211") {
                "Wi-Fi"
            } else if has("bridge") {
                "Bridge"
            } else if has("tun_flags") {
                if name.starts_with("vnet") || name.starts_with("tap") { "VM NIC (tap)" } else { "VPN / tunnel" }
            } else if name.starts_with("vnet") || name.starts_with("macvtap") {
                "VM NIC (tap)"
            } else if name.starts_with("wg") || name.starts_with("tailscale") || name.starts_with("zt") {
                "VPN / tunnel"
            } else if has("device") {
                "Ethernet"
            } else {
                "Virtual"
            };
            Iface {
                name: name.to_string(),
                kind,
                state: src.read(d.join("operstate")).unwrap_or_default(),
                mac: src.read(d.join("address")).unwrap_or_default(),
                mtu: src.read(d.join("mtu")).and_then(|v| v.parse().ok()).unwrap_or(0),
                speed: src.read(d.join("speed")).and_then(|v| v.parse::<i64>().ok()).filter(|v| *v > 0).map(|v| v as u32),
                master: src.real(d.join("master")).and_then(|p| Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned())),
                addrs: addrs.iter().filter(|a| a.0 == name).map(|a| a.1.clone()).collect(),
                default_route: defaults.iter().any(|d| d == name),
                ..Default::default()
            }
        })
        .collect();
    // internet-facing first, then up before down, physical before virtual
    let rank = |i: &Iface| {
        let k = ["Ethernet", "Wi-Fi", "VPN / tunnel", "Bridge", "VM NIC (tap)", "Virtual"].iter().position(|k| *k == i.kind).unwrap_or(9);
        (!i.default_route, i.state != "up" && i.addrs.is_empty(), k, i.name.clone())
    };
    v.sort_by_key(rank);
    v
}

/// (interface, address) from `ip -j addr`; empty when iproute2 isn't there.
fn read_addrs() -> Vec<(String, Addr)> {
    let Ok(out) = std::process::Command::new("ip").args(["-j", "addr", "show"]).output() else { return Vec::new() };
    parse_ip_json(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_ip_json(s: &str) -> Vec<(String, Addr)> {
    let Ok(serde_json::Value::Array(links)) = serde_json::from_str::<serde_json::Value>(s) else { return Vec::new() };
    let mut v = Vec::new();
    for l in links {
        let name = l["ifname"].as_str().unwrap_or_default().to_string();
        for a in l["addr_info"].as_array().into_iter().flatten() {
            let Some(ip) = a["local"].as_str() else { continue };
            let v6 = a["family"].as_str() == Some("inet6");
            v.push((
                name.clone(),
                Addr { ip: ip.to_string(), prefix: a["prefixlen"].as_u64().unwrap_or(0) as u8, v6, public: is_public(ip) },
            ));
        }
    }
    v
}

/// The address the internet sees, asked from a "what's my IP" service over
/// plain HTTP (the answer is just the address). None when offline.
pub fn lookup_public_ip() -> Option<String> {
    use std::io::{Read, Write};
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::Duration;
    for host in ["api.ipify.org", "ipv4.icanhazip.com"] {
        let Some(addr) = (host, 80).to_socket_addrs().ok().and_then(|mut a| a.next()) else { continue };
        let Ok(mut c) = TcpStream::connect_timeout(&addr, Duration::from_secs(4)) else { continue };
        let _ = c.set_read_timeout(Some(Duration::from_secs(4)));
        let req = format!("GET / HTTP/1.1\r\nHost: {host}\r\nUser-Agent: ViRSHadmin\r\nConnection: close\r\n\r\n");
        if c.write_all(req.as_bytes()).is_err() {
            continue;
        }
        let mut buf = String::new();
        let _ = c.take(4096).read_to_string(&mut buf);
        if let Some(body) = buf.split("\r\n\r\n").nth(1) {
            let ip = body.trim();
            if ip.parse::<std::net::IpAddr>().is_ok() {
                return Some(ip.to_string());
            }
        }
    }
    None
}

/// Sectors read and written summed over whole disks (`is_disk`), not partitions.
pub fn parse_disk(s: &str, is_disk: impl Fn(&str) -> bool) -> (u64, u64) {
    s.lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let name = *f.get(2)?;
            if !is_disk(name) {
                return None;
            }
            Some((f.get(5)?.parse::<u64>().ok()?, f.get(9)?.parse::<u64>().ok()?))
        })
        .fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// CPU groups by shared L3, biggest cache first marked "3D V-Cache" when the
/// groups differ in size (X3D Ryzen), the others "higher clocks".
pub fn core_groups(src: &Src, cpu_dir: &Path) -> Vec<CoreGroup> {
    let mut groups: Vec<CoreGroup> = Vec::new();
    for i in 0.. {
        let d = cpu_dir.join(format!("cpu{i}"));
        if !src.exists(&d) {
            break;
        }
        let idx = d.join("cache/index3");
        let list = src.read(idx.join("shared_cpu_list")).unwrap_or_default();
        let size = src.read(idx.join("size")).map(|s| parse_kib(&s)).unwrap_or(0);
        let cpus = parse_cpu_list(&list);
        if cpus.is_empty() || groups.iter().any(|g| g.cpus == cpus) {
            continue;
        }
        groups.push(CoreGroup { cpus, l3_kib: size, tag: "" });
    }
    let sizes: Vec<u64> = groups.iter().map(|g| g.l3_kib).collect();
    let (min, max) = (sizes.iter().min().copied().unwrap_or(0), sizes.iter().max().copied().unwrap_or(0));
    if groups.len() > 1 && max > min {
        for g in &mut groups {
            g.tag = if g.l3_kib == max { "3D V-Cache" } else { "higher clocks" };
        }
    }
    groups
}

fn parse_kib(s: &str) -> u64 {
    let n: u64 = s.trim_end_matches(|c: char| c.is_alphabetic()).parse().unwrap_or(0);
    if s.ends_with('M') { n * 1024 } else { n }
}

/// "0-7,16-23" -> [0..7, 16..23]
pub fn parse_cpu_list(s: &str) -> Vec<usize> {
    let mut v = Vec::new();
    for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>()) {
                    v.extend(a..=b);
                }
            }
            None => v.extend(part.parse::<usize>().ok()),
        }
    }
    v
}

/// Named temperatures worth graphing (°C), and the per-CCD ones in order.
fn read_temps(src: &Src, hwmon: &Path) -> (Vec<(String, f64)>, Vec<f64>) {
    let mut out = Vec::new();
    let mut ccd: Vec<(u32, f64)> = Vec::new();
    let mut nvme_hot: Option<f64> = None;
    let mut dirs = src.list(hwmon);
    dirs.sort();
    for d in dirs {
        let name = src.read(d.join("name")).unwrap_or_default();
        let temp = |n: u32| src.read(d.join(format!("temp{n}_input"))).and_then(|v| v.parse::<f64>().ok()).map(|m| m / 1000.0);
        let label = |n: u32| src.read(d.join(format!("temp{n}_label"))).unwrap_or_default();
        match name.as_str() {
            "k10temp" | "coretemp" | "zenpower" => {
                for n in 1..=16 {
                    let Some(t) = temp(n) else { continue };
                    let l = label(n);
                    if l == "Tctl" || l == "Tdie" || l.starts_with("Package") {
                        if !out.iter().any(|(k, _): &(String, f64)| k == "CPU") {
                            out.push(("CPU".into(), t));
                        }
                    } else if let Some(i) = l.strip_prefix("Tccd").and_then(|x| x.parse::<u32>().ok()) {
                        ccd.push((i, t));
                    }
                }
            }
            "amdgpu" | "nouveau" | "i915" | "xe" => {
                if let Some(t) = temp(1).filter(|t| *t > 0.0) {
                    if !out.iter().any(|(k, _)| k == "GPU") {
                        out.push(("GPU".into(), t));
                    }
                }
            }
            "nvme" => {
                if let Some(t) = temp(1) {
                    nvme_hot = Some(nvme_hot.map_or(t, |h: f64| h.max(t)));
                }
            }
            "spd5118" | "jc42" => {
                if let Some(t) = temp(1) {
                    if !out.iter().any(|(k, _)| k == "RAM") {
                        out.push(("RAM".into(), t));
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(t) = nvme_hot {
        out.push(("NVMe".into(), t));
    }
    ccd.sort_by_key(|c| c.0);
    (out, ccd.into_iter().map(|c| c.1).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_load_from_two_reads() {
        let a = parse_stat("cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\n");
        let b = parse_stat("cpu  200 0 200 1000 0 0 0 0 0 0\ncpu0 100 0 100 400 0 0 0 0 0 0\n");
        assert_eq!(a.len(), 2);
        assert!((busy_pct(a[0], b[0]) - 50.0).abs() < 0.01);
        assert!((busy_pct(a[1], b[1]) - 100.0).abs() < 0.01);
    }

    #[test]
    fn meminfo_net_disk() {
        let m = "MemTotal:       65536 kB\nMemFree: 1 kB\nMemAvailable:   16384 kB\nSwapTotal: 1024 kB\nSwapFree: 512 kB\n";
        assert_eq!(parse_meminfo(m), (65536 * 1024, 16384 * 1024, 1024 * 1024, 512 * 1024));
        let n = "h1\nh2\n    lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\nenp9s0: 1000 5 0 0 0 0 0 0 300 2 0 0 0 0 0 0\nvirbr0: 7 0 0 0 0 0 0 0 7 0 0 0 0 0 0 0\n";
        assert_eq!(parse_net(n, |i| i.starts_with("enp")), (1000, 300));
        let d = "   8 0 sda 10 0 100 0 5 0 50 0 0 0 0\n   8 1 sda1 10 0 99 0 5 0 49 0 0 0 0\n";
        assert_eq!(parse_disk(d, |x| x == "sda"), (100, 50));
        let all = parse_disks(d, |x| x == "sda");
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].1.read_sectors, all[0].1.write_sectors), (100, 50));
        let m = "22 1 259:2 / / rw - btrfs /dev/nvme0n1p2 rw\n\
                 23 22 259:2 /@home /home rw - btrfs /dev/nvme0n1p2 rw\n\
                 24 22 259:1 / /boot rw - vfat /dev/nvme0n1p1 rw\n\
                 25 22 8:1 / /mnt/My\\040Disk rw - ext4 /dev/sda1 rw\n\
                 26 22 8:1 /home/me/x /run/host/x rw - ext4 /dev/sda1 rw\n\
                 27 22 8:1 /etc/hosts /etc/hosts rw - ext4 /dev/sda1 rw\n\
                 28 22 8:17 / /x rw - ext4 /dev/sdaa1 rw\n";
        assert_eq!(disk_mounts(m, "nvme0n1"), vec!["/", "/boot", "/home"]);
        assert_eq!(disk_mounts(m, "sda"), vec!["/mnt/My Disk"]);
    }

    #[test]
    fn interfaces_and_addresses() {
        assert!(is_public("8.8.8.8"));
        assert!(!is_public("10.10.1.5"));
        assert!(!is_public("192.168.122.1"));
        assert!(!is_public("100.72.1.1"));
        assert!(is_public("2a02:1810::1"));
        assert!(!is_public("fe80::1"));
        assert!(!is_public("fd00::1"));
        let route = "Iface\tDestination\tGateway\tFlags\tRefCnt\tUse\tMetric\tMask\nenp9s0\t00000000\t01010A0A\t0003\t0\t0\t100\t00000000\nenp9s0\t00010A0A\t00000000\t0001\t0\t0\t100\t00FFFFFF\n";
        assert_eq!(parse_default_v4(route), vec!["enp9s0".to_string()]);
        let j = r#"[{"ifname":"enp9s0","addr_info":[{"family":"inet","local":"10.10.1.5","prefixlen":24},{"family":"inet6","local":"fe80::1","prefixlen":64}]}]"#;
        let a = parse_ip_json(j);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].1, Addr { ip: "10.10.1.5".into(), prefix: 24, v6: false, public: false });
        assert!(a[1].1.v6);
        let n = "h1\nh2\n    lo: 1 0 0 0 0 0 0 0 1 0 0 0 0 0 0 0\nvirbr0: 7 0 0 0 0 0 0 0 9 0 0 0 0 0 0 0\n";
        assert_eq!(parse_net_all(n), vec![("virbr0".to_string(), 7, 9)]);
    }

    #[test]
    fn cpu_lists_and_ring() {
        assert_eq!(parse_cpu_list("0-2,8"), vec![0, 1, 2, 8]);
        assert_eq!(parse_kib("98304K"), 98304);
        assert_eq!(parse_kib("96M"), 98304);
        let mut r = Ring::default();
        for i in 0..100 {
            r.push(i as f64);
        }
        assert_eq!(r.0.len(), HISTORY);
        assert_eq!(r.last(), 99.0);
    }

    /// Runs on whatever machine the tests run on: just must not panic.
    /// How long a reading takes on this machine: cargo test sample_cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn sample_cost() {
        let mut s = Sampler::new();
        let mut ms = Vec::new();
        for _ in 0..12 {
            let t = std::time::Instant::now();
            s.sample();
            ms.push(t.elapsed().as_secs_f64() * 1000.0);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
        println!("ms per reading: {ms:.1?}");
    }

    #[test]
    fn sample_this_machine() {
        let mut s = Sampler::new();
        s.sample();
        std::thread::sleep(std::time::Duration::from_millis(200));
        s.sample();
        if cfg!(target_os = "linux") {
            assert!(s.hist.ready);
            assert!(!s.hist.cores.is_empty());
        }
    }
}
