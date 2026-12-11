//! Live numbers about the PC this runs on, sampled once a second from /proc
//! and /sys, with the last 60 seconds kept for the Info tab's graphs.
//! Linux only; elsewhere `Sampler::sample` simply finds nothing.

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::time::Instant;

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

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    pub name: String,
    pub busy: Ring,
    pub vram_used: u64,
    pub vram_total: u64,
}

/// Everything the graphs draw.
#[derive(Clone, Debug, Default)]
pub struct History {
    pub cpu: Ring,
    /// latest load of each logical CPU, 0..=100
    pub cores: Vec<f64>,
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
    pub gpus: Vec<Gpu>,
    /// at least one sample was taken
    pub ready: bool,
}

#[derive(Default)]
pub struct Sampler {
    cpu: Vec<(u64, u64)>,
    net: Option<(u64, u64)>,
    disk: Option<(u64, u64)>,
    at: Option<Instant>,
    pub hist: History,
}

impl Sampler {
    pub fn new() -> Self {
        let mut s = Sampler::default();
        s.hist.groups = core_groups(Path::new("/sys/devices/system/cpu"));
        s
    }

    /// Read everything once; call about once a second.
    pub fn sample(&mut self) {
        let now = Instant::now();
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0).max(0.001);
        let first = self.at.is_none();
        self.at = Some(now);
        let h = &mut self.hist;

        // CPU: the first line is the total, then one per CPU
        if let Ok(stat) = fs::read_to_string("/proc/stat") {
            let now_cpu = parse_stat(&stat);
            if !first && now_cpu.len() == self.cpu.len() && !now_cpu.is_empty() {
                let loads: Vec<f64> = now_cpu.iter().zip(&self.cpu).map(|(n, p)| busy_pct(*p, *n)).collect();
                h.cpu.push(loads[0]);
                h.cores = loads[1..].to_vec();
            }
            self.cpu = now_cpu;
        }
        h.mhz = (0..h.cores.len().max(self.cpu.len().saturating_sub(1)))
            .map(|i| {
                fs::read_to_string(format!("/sys/devices/system/cpu/cpu{i}/cpufreq/scaling_cur_freq"))
                    .ok()
                    .and_then(|v| v.trim().parse::<f64>().ok())
                    .map(|k| k / 1000.0)
                    .unwrap_or(0.0)
            })
            .collect();

        if let Ok(m) = fs::read_to_string("/proc/meminfo") {
            let (total, avail, st, sf) = parse_meminfo(&m);
            h.mem_total = total;
            h.mem_used = total.saturating_sub(avail);
            h.swap_total = st;
            h.swap_used = st.saturating_sub(sf);
            h.mem.push(pct(h.mem_used, total));
            h.swap.push(pct(h.swap_used, st));
        }

        if let Ok(d) = fs::read_to_string("/proc/net/dev") {
            let cur = parse_net(&d, |i| Path::new(&format!("/sys/class/net/{i}/device")).exists());
            if let (Some(p), false) = (self.net, first) {
                h.net_rx.push(cur.0.saturating_sub(p.0) as f64 / secs);
                h.net_tx.push(cur.1.saturating_sub(p.1) as f64 / secs);
            }
            self.net = Some(cur);
        }

        if let Ok(d) = fs::read_to_string("/proc/diskstats") {
            let cur = parse_disk(&d, |dev| Path::new(&format!("/sys/block/{dev}/device")).exists());
            if let (Some(p), false) = (self.disk, first) {
                // sectors are always 512 bytes in diskstats
                h.disk_r.push(cur.0.saturating_sub(p.0) as f64 * 512.0 / secs);
                h.disk_w.push(cur.1.saturating_sub(p.1) as f64 * 512.0 / secs);
            }
            self.disk = Some(cur);
        }

        let (temps, ccd) = read_temps(Path::new("/sys/class/hwmon"));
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

        for (i, (name, busy, used, total)) in read_gpus(Path::new("/sys/class/drm")).into_iter().enumerate() {
            if h.gpus.len() <= i {
                h.gpus.push(Gpu { name, ..Default::default() });
            }
            let g = &mut h.gpus[i];
            g.busy.push(busy);
            g.vram_used = used;
            g.vram_total = total;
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

fn read(p: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

/// CPU groups by shared L3, biggest cache first marked "3D V-Cache" when the
/// groups differ in size (X3D Ryzen), the others "higher clocks".
pub fn core_groups(cpu_dir: &Path) -> Vec<CoreGroup> {
    let mut groups: Vec<CoreGroup> = Vec::new();
    for i in 0.. {
        let d = cpu_dir.join(format!("cpu{i}"));
        if !d.exists() {
            break;
        }
        let idx = d.join("cache/index3");
        let list = read(idx.join("shared_cpu_list")).unwrap_or_default();
        let size = read(idx.join("size")).map(|s| parse_kib(&s)).unwrap_or(0);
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
fn read_temps(hwmon: &Path) -> (Vec<(String, f64)>, Vec<f64>) {
    let mut out = Vec::new();
    let mut ccd: Vec<(u32, f64)> = Vec::new();
    let mut nvme_hot: Option<f64> = None;
    let Ok(rd) = fs::read_dir(hwmon) else { return (out, Vec::new()) };
    let mut dirs: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for d in dirs {
        let name = read(d.join("name")).unwrap_or_default();
        let temp = |n: u32| read(d.join(format!("temp{n}_input"))).and_then(|v| v.parse::<f64>().ok()).map(|m| m / 1000.0);
        let label = |n: u32| read(d.join(format!("temp{n}_label"))).unwrap_or_default();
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

/// (name, busy %, VRAM used, VRAM total) for GPUs that report how busy they are.
fn read_gpus(drm: &Path) -> Vec<(String, f64, u64, u64)> {
    let Ok(rd) = fs::read_dir(drm) else { return Vec::new() };
    let mut cards: Vec<_> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("card") && !n.contains('-')))
        .collect();
    cards.sort();
    cards
        .into_iter()
        .filter_map(|c| {
            let dev = c.join("device");
            let busy: f64 = read(dev.join("gpu_busy_percent"))?.parse().ok()?;
            let num = |f: &str| read(dev.join(f)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let total = num("mem_info_vram_total");
            let name = read(dev.join("product_name"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| if total > 4 << 30 { "GPU".into() } else { "Integrated GPU".into() });
            Some((name, busy, num("mem_info_vram_used"), total))
        })
        .collect()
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
