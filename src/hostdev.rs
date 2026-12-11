//! Graphics cards and monitors of the PC this runs on.
//!
//! GPUs are found as PCI display devices, so every card is listed, also one
//! bound to vfio-pci for a VM. Live numbers come from sysfs for AMD/Intel and
//! from `nvidia-smi` (streamed once a second by a helper thread) for NVIDIA.
//! Monitors come from the DRM connectors and their EDID, plus `kscreen-doctor`
//! on KDE for the current mode, scale and position.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};

use crate::hoststats::Ring;

#[derive(Clone, Debug, Default)]
pub struct Gpu {
    /// PCI address, e.g. 0000:01:00.0
    pub pci: String,
    pub name: String,
    pub vendor: &'static str,
    pub driver: String,
    /// card number in /sys/class/drm, to match monitors to their GPU
    pub card: Option<u32>,
    /// live numbers are available
    pub live: bool,
    /// why there are no live numbers, or other notes
    pub note: String,
    pub busy: Ring,
    pub mem_pct: Ring,
    pub power: Ring,
    pub power_limit: Option<f64>,
    pub vram_used: u64,
    pub vram_total: u64,
    /// system RAM the GPU uses (AMD GTT; what an iGPU mostly runs on)
    pub gtt_used: u64,
    pub gtt_total: u64,
    pub temp: Option<f64>,
    pub core_mhz: Option<f64>,
    pub mem_mhz: Option<f64>,
    pub fan_pct: Option<f64>,
    pub volts: Option<f64>,
    pub link: String,
    pub pstate: String,
    /// memory controller load %, video encoder % and decoder % right now
    pub mem_busy: Option<f64>,
    pub enc: Option<f64>,
    pub dec: Option<f64>,
    /// per-engine load right now, Windows names ("3D", "Copy", "Video Decode"…)
    pub engines: Vec<(String, f64)>,
    /// histories for the opened GPU view (kept by hoststats)
    pub hist: GpuHist,
}

/// 60 s of everything a GPU reports, for the big view.
#[derive(Clone, Debug, Default)]
pub struct GpuHist {
    pub mem_busy: Ring,
    pub enc: Ring,
    pub dec: Ring,
    pub temp: Ring,
    pub core_mhz: Ring,
    pub mem_mhz: Ring,
    pub fan: Ring,
    pub vram_gib: Ring,
    pub shared_gib: Ring,
    /// one ring per engine name, in the order first seen
    pub engines: Vec<(String, Ring)>,
}

impl GpuHist {
    /// Add this second's numbers from `g` (missing ones are skipped).
    pub fn push(&mut self, g: &Gpu) {
        let pairs: [(&mut Ring, Option<f64>); 7] = [
            (&mut self.mem_busy, g.mem_busy),
            (&mut self.enc, g.enc),
            (&mut self.dec, g.dec),
            (&mut self.temp, g.temp),
            (&mut self.core_mhz, g.core_mhz),
            (&mut self.mem_mhz, g.mem_mhz),
            (&mut self.fan, g.fan_pct),
        ];
        for (r, v) in pairs {
            if let Some(v) = v {
                r.push(v);
            }
        }
        if g.vram_total > 0 {
            self.vram_gib.push(g.vram_used as f64 / GIB);
        }
        if g.gtt_total > 0 {
            self.shared_gib.push(g.gtt_used as f64 / GIB);
        }
        for (name, v) in &g.engines {
            match self.engines.iter_mut().find(|e| e.0 == *name) {
                Some(e) => e.1.push(*v),
                None => {
                    let mut r = Ring::default();
                    r.push(*v);
                    self.engines.push((name.clone(), r));
                }
            }
        }
    }
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// One line of `nvidia-smi --query-gpu` (see NV_FIELDS).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NvSample {
    pub pci: String,
    pub name: String,
    pub busy: Option<f64>,
    pub mem_busy: Option<f64>,
    pub mem_used_mib: Option<f64>,
    pub mem_total_mib: Option<f64>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
    pub temp: Option<f64>,
    pub core_mhz: Option<f64>,
    pub mem_mhz: Option<f64>,
    pub fan: Option<f64>,
    pub pstate: String,
    pub enc: Option<f64>,
    pub dec: Option<f64>,
}

const NV_FIELDS: &str = "pci.bus_id,name,utilization.gpu,utilization.memory,memory.used,memory.total,power.draw,power.limit,temperature.gpu,clocks.gr,clocks.mem,fan.speed,pstate";
/// video engines; older drivers don't know these fields, so they're checked first
const NV_VIDEO: &str = ",utilization.encoder,utilization.decoder";

pub fn parse_nv_line(l: &str) -> Option<NvSample> {
    let f: Vec<&str> = l.split(',').map(str::trim).collect();
    if f.len() < 13 {
        return None;
    }
    let n = |i: usize| f[i].parse::<f64>().ok();
    // nvidia-smi gives 00000000:01:00.0; sysfs uses 0000:01:00.0
    let pci = f[0].to_lowercase();
    let pci = if pci.len() > 12 { pci[pci.len() - 12..].to_string() } else { pci };
    Some(NvSample {
        pci,
        name: f[1].to_string(),
        busy: n(2),
        mem_busy: n(3),
        mem_used_mib: n(4),
        mem_total_mib: n(5),
        power: n(6),
        power_limit: n(7),
        temp: n(8),
        core_mhz: n(9),
        mem_mhz: n(10),
        fan: n(11),
        pstate: f[12].to_string(),
        enc: f.get(13).and_then(|v| v.parse().ok()),
        dec: f.get(14).and_then(|v| v.parse().ok()),
    })
}

/// Latest nvidia-smi numbers by PCI address; the helper starts on first use.
/// None when nvidia-smi isn't installed.
fn nvidia() -> Option<HashMap<String, NvSample>> {
    static NV: OnceLock<Option<Arc<Mutex<HashMap<String, NvSample>>>>> = OnceLock::new();
    let shared = NV.get_or_init(|| {
        let video = Command::new("nvidia-smi")
            .args([&format!("--query-gpu=pci.bus_id{NV_VIDEO}"), "--format=csv,noheader"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        let fields = if video { format!("{NV_FIELDS}{NV_VIDEO}") } else { NV_FIELDS.to_string() };
        let mut child = Command::new("nvidia-smi")
            .args([&format!("--query-gpu={fields}"), "--format=csv,noheader,nounits", "-lms", "1000"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let out = child.stdout.take()?;
        let map: Arc<Mutex<HashMap<String, NvSample>>> = Arc::default();
        let m = map.clone();
        std::thread::Builder::new()
            .name("nvidia-smi".into())
            .spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if let Some(s) = parse_nv_line(&line) {
                        m.lock().unwrap().insert(s.pci.clone(), s);
                    }
                }
                let _ = child.wait();
            })
            .ok()?;
        Some(map)
    });
    shared.as_ref().map(|m| m.lock().unwrap().clone())
}

fn read(p: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(p).ok().map(|s| s.trim().to_string())
}

fn num(p: impl AsRef<Path>) -> Option<f64> {
    read(p).and_then(|v| v.parse::<f64>().ok())
}

/// Vendor and device names from the PCI ID database (hwdata), cached.
pub fn pci_name(vendor: &str, device: &str) -> Option<(String, String)> {
    static DB: OnceLock<String> = OnceLock::new();
    let db = DB.get_or_init(|| {
        ["/usr/share/hwdata/pci.ids", "/usr/share/misc/pci.ids", "/usr/share/pci.ids"]
            .iter()
            .find_map(|p| fs::read_to_string(p).ok())
            .unwrap_or_default()
    });
    lookup_pci(db, vendor, device)
}

pub fn lookup_pci(db: &str, vendor: &str, device: &str) -> Option<(String, String)> {
    let (v, d) = (vendor.trim_start_matches("0x").to_lowercase(), device.trim_start_matches("0x").to_lowercase());
    let mut vname = None;
    for l in db.lines() {
        if vname.is_none() {
            if l.len() > 6 && !l.starts_with('\t') && l.starts_with(&v) && l.as_bytes()[4] == b' ' {
                vname = Some(l[4..].trim().to_string());
            }
        } else if let Some(rest) = l.strip_prefix('\t') {
            if !rest.starts_with('\t') && rest.starts_with(&d) && rest.as_bytes().get(4) == Some(&b' ') {
                return Some((vname.unwrap(), rest[4..].trim().to_string()));
            }
        } else if !l.starts_with('#') && !l.is_empty() {
            break; // next vendor
        }
    }
    None
}

/// "GB203 [GeForce RTX 5080]" -> "GeForce RTX 5080"
fn marketing(name: &str) -> String {
    match (name.find('['), name.rfind(']')) {
        (Some(a), Some(b)) if b > a => name[a + 1..b].to_string(),
        _ => name.to_string(),
    }
}

/// Every PCI display device, with what can be read about it right now.
pub fn read_gpus() -> Vec<(Gpu, Option<f64>, Option<f64>, Option<f64>)> {
    // (gpu with this moment's static/current values, busy %, memory %, watts)
    let Ok(rd) = fs::read_dir("/sys/bus/pci/devices") else { return Vec::new() };
    let mut devs: Vec<_> = rd.flatten().map(|e| e.path()).filter(|d| read(d.join("class")).is_some_and(|c| c.starts_with("0x03"))).collect();
    devs.sort();
    let nv = if devs.iter().any(|d| read(d.join("vendor")).as_deref() == Some("0x10de")) { nvidia() } else { None };
    devs.into_iter()
        .map(|d| {
            let pci = d.file_name().unwrap().to_string_lossy().into_owned();
            let vid = read(d.join("vendor")).unwrap_or_default();
            let did = read(d.join("device")).unwrap_or_default();
            let driver = fs::read_link(d.join("driver")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
            let vendor = match vid.as_str() {
                "0x10de" => "NVIDIA",
                "0x1002" => "AMD",
                "0x8086" => "Intel",
                _ => "GPU",
            };
            let card = fs::read_dir(d.join("drm")).ok().and_then(|r| {
                r.flatten().find_map(|e| e.file_name().to_str().and_then(|n| n.strip_prefix("card")).and_then(|n| n.parse::<u32>().ok()))
            });
            let name = read(d.join("product_name"))
                .filter(|s| !s.is_empty())
                .or_else(|| pci_name(&vid, &did).map(|(_, dev)| marketing(&dev)))
                .unwrap_or_else(|| {
                    // no name database: say what kind it is
                    let small_vram = read(d.join("mem_info_vram_total")).and_then(|v| v.parse::<u64>().ok()).is_some_and(|v| v < 1 << 30);
                    let kind = if small_vram || d.join("boot_vga").exists() && vendor == "AMD" && small_vram { "integrated graphics" } else { "graphics" };
                    format!("{kind} ({})", did.trim_start_matches("0x"))
                });
            // the slot (the bridge above the card) can limit the link too
            let slot = fs::canonicalize(&d).ok().and_then(|p| p.parent().map(|p| p.to_path_buf()));
            let rd = |dir: &Path, f: &str| read(dir.join(f)).unwrap_or_default();
            let link = pcie_link(
                (&rd(&d, "current_link_speed"), &rd(&d, "current_link_width")),
                (&rd(&d, "max_link_speed"), &rd(&d, "max_link_width")),
                slot.as_ref().map(|s| (rd(s, "max_link_speed"), rd(s, "max_link_width"))).as_ref().map(|(a, b)| (a.as_str(), b.as_str())),
            );
            let mut g = Gpu { pci: pci.clone(), name, vendor, driver: driver.clone(), card, link, ..Default::default() };
            let (mut busy, mut memp, mut watts) = (None, None, None);
            if driver == "vfio-pci" {
                g.note = "passed through to a VM (vfio-pci): the VM owns it, so the host can't read it".into();
            } else if driver.is_empty() {
                g.note = "no driver loaded".into();
            } else if vid == "0x10de" && driver.starts_with("nvidia") {
                match nv.as_ref().and_then(|m| m.get(&pci)) {
                    Some(s) => {
                        g.live = true;
                        g.name = s.name.trim_start_matches("NVIDIA ").to_string();
                        busy = s.busy;
                        memp = s.mem_used_mib.zip(s.mem_total_mib).map(|(u, t)| if t > 0.0 { u * 100.0 / t } else { 0.0 });
                        watts = s.power;
                        g.power_limit = s.power_limit;
                        g.vram_used = s.mem_used_mib.map(|m| (m * 1048576.0) as u64).unwrap_or(0);
                        g.vram_total = s.mem_total_mib.map(|m| (m * 1048576.0) as u64).unwrap_or(0);
                        g.temp = s.temp;
                        g.core_mhz = s.core_mhz;
                        g.mem_mhz = s.mem_mhz;
                        g.fan_pct = s.fan;
                        g.pstate = s.pstate.clone();
                        g.mem_busy = s.mem_busy;
                        g.enc = s.enc;
                        g.dec = s.dec;
                    }
                    None if nv.is_none() => g.note = "install nvidia-utils for live numbers: pala -S nvidia-utils".into(),
                    None => g.note = "waiting for nvidia-smi…".into(),
                }
            } else {
                // amdgpu / i915 / xe sysfs
                busy = num(d.join("gpu_busy_percent"));
                g.mem_busy = num(d.join("mem_busy_percent"));
                let u = |f: &str| read(d.join(f)).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
                g.vram_used = u("mem_info_vram_used");
                g.vram_total = u("mem_info_vram_total");
                g.gtt_used = u("mem_info_gtt_used");
                g.gtt_total = u("mem_info_gtt_total");
                if g.vram_total > 0 {
                    // an iGPU has a tiny VRAM carve-out and lives in GTT; count both
                    let (used, total) = if g.vram_total < (1 << 30) { (g.vram_used + g.gtt_used, g.vram_total + g.gtt_total) } else { (g.vram_used, g.vram_total) };
                    memp = Some(used as f64 * 100.0 / total.max(1) as f64);
                }
                if let Some(h) = fs::read_dir(d.join("hwmon")).ok().and_then(|mut r| r.next()).and_then(|e| e.ok()).map(|e| e.path()) {
                    watts = num(h.join("power1_average")).or_else(|| num(h.join("power1_input"))).map(|uw| uw / 1e6);
                    g.power_limit = num(h.join("power1_cap")).map(|uw| uw / 1e6).filter(|w| *w > 0.0);
                    g.temp = num(h.join("temp1_input")).map(|m| m / 1000.0);
                    g.core_mhz = num(h.join("freq1_input")).map(|hz| hz / 1e6);
                    g.mem_mhz = num(h.join("freq2_input")).map(|hz| hz / 1e6);
                    g.volts = num(h.join("in0_input")).map(|mv| mv / 1000.0);
                    if let (Some(p), Some(m)) = (num(h.join("pwm1")), num(h.join("fan1_input"))) {
                        if m > 0.0 {
                            g.fan_pct = Some(p * 100.0 / 255.0);
                        }
                    }
                }
                g.live = busy.is_some() || watts.is_some();
                if !g.live {
                    g.note = format!("{driver} doesn't report load");
                }
            }
            (g, busy, memp, watts)
        })
        .collect()
}

/// "16.0 GT/s PCIe" -> 16.0
fn gts(s: &str) -> Option<f64> {
    s.split_whitespace().next()?.parse().ok().filter(|v: &f64| *v > 0.0)
}

/// GT/s -> PCIe generation ("4.0")
fn pcie_gen(gts: f64) -> &'static str {
    match gts {
        v if v >= 64.0 => "6.0",
        v if v >= 32.0 => "5.0",
        v if v >= 16.0 => "4.0",
        v if v >= 8.0 => "3.0",
        v if v >= 5.0 => "2.0",
        _ => "1.0",
    }
}

/// The link right now and what it can do: (speed, width) pairs as sysfs
/// gives them, for the card now, the card's maximum and the slot's maximum.
/// GPUs drop to a slower link when idle, so "now" is often below max.
pub fn pcie_link(now: (&str, &str), card: (&str, &str), slot: Option<(&str, &str)>) -> String {
    let (Some(ns), Ok(nw)) = (gts(now.0), now.1.parse::<u32>()) else { return String::new() };
    if nw == 0 {
        return String::new();
    }
    let cs = gts(card.0).unwrap_or(ns);
    let cw = card.1.parse::<u32>().unwrap_or(nw);
    let (ss, sw) = slot.map(|s| (gts(s.0).unwrap_or(cs), s.1.parse::<u32>().unwrap_or(cw))).unwrap_or((cs, cw));
    // the best this card can get in this slot
    let (ms, mw) = (cs.min(ss), cw.min(sw));
    let mut out = if ns >= ms && nw >= mw {
        format!("PCIe {} x{nw}", pcie_gen(ns))
    } else {
        format!("PCIe {} x{nw} now · {} x{mw} max (slows down when idle)", pcie_gen(ns), pcie_gen(ms))
    };
    if ss < cs || sw < cw {
        out.push_str(&format!(" · slot limits it: the card does {} x{cw}", pcie_gen(cs)));
    }
    out
}

/// A PCI device on this PC: its name and the driver bound right now.
pub fn pci_info(addr: &str) -> Option<crate::vminfo::DevInfo> {
    let d = Path::new("/sys/bus/pci/devices").join(addr);
    if !d.exists() {
        return None;
    }
    let (v, dev) = (read(d.join("vendor"))?, read(d.join("device"))?);
    let driver = fs::read_link(d.join("driver")).ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    // brand-new NVIDIA cards may be missing from pci.ids: ask the driver
    let nv = (v == "0x10de" && driver.starts_with("nvidia")).then(nvidia).flatten().and_then(|m| m.get(addr).map(|s| s.name.clone()));
    let name = nv
        .or_else(|| {
            pci_name(&v, &dev).map(|(vn, dn)| {
                let short = vn.split_whitespace().next().unwrap_or("").trim_end_matches(',');
                let m = marketing(&dn);
                if m.to_lowercase().contains(&short.to_lowercase()) { m } else { format!("{short} {m}") }
            })
        })
        .unwrap_or_else(|| {
            let class = read(d.join("class")).unwrap_or_default();
            let kind = match &class[..class.len().min(6)] {
                "0x0300" | "0x0302" | "0x0380" => "graphics card",
                "0x0403" => "audio device (often the GPU's HDMI sound)",
                "0x0c03" => "USB controller",
                "0x0108" => "NVMe drive",
                "0x0200" => "network card",
                _ => "PCI device",
            };
            format!("{kind} {}:{}", v.trim_start_matches("0x"), dev.trim_start_matches("0x"))
        });
    Some(crate::vminfo::DevInfo { name, driver, present: true })
}

/// A USB device by vendor:product: its name and whether it's plugged in.
pub fn usb_info(vendor: &str, product: &str) -> Option<crate::vminfo::DevInfo> {
    // plugged in? the device's own strings are the best name
    if let Ok(rd) = fs::read_dir("/sys/bus/usb/devices") {
        for e in rd.flatten() {
            let d = e.path();
            if read(d.join("idVendor")).as_deref() == Some(vendor) && read(d.join("idProduct")).as_deref() == Some(product) {
                // cheap devices often say just "COMPANY" / "USB DEVICE"
                let real = |s: Option<String>| s.filter(|s| !generic_usb_string(s));
                let name = match (real(read(d.join("manufacturer"))), real(read(d.join("product")))) {
                    (Some(m), Some(p)) if !p.to_lowercase().contains(&m.to_lowercase()) => format!("{m} {p}"),
                    (_, Some(p)) => p,
                    (Some(m), None) => m,
                    _ => String::new(),
                };
                let name = if name.is_empty() { usb_name(vendor, product).unwrap_or_default() } else { name };
                return Some(crate::vminfo::DevInfo { name, driver: String::new(), present: true });
            }
        }
    }
    Some(crate::vminfo::DevInfo { name: usb_name(vendor, product).unwrap_or_default(), driver: String::new(), present: false })
}

fn generic_usb_string(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    l.is_empty() || l == "company" || l.contains("usb device") || l == "generic" || l == "usb" || l == "manufacturer" || l == "product"
}

/// Name from the USB ID database (hwdata usb.ids).
fn usb_name(vendor: &str, product: &str) -> Option<String> {
    static DB: OnceLock<String> = OnceLock::new();
    let db = DB.get_or_init(|| ["/usr/share/hwdata/usb.ids", "/usr/share/misc/usb.ids", "/var/lib/usbutils/usb.ids"].iter().find_map(|p| fs::read_to_string(p).ok()).unwrap_or_default());
    lookup_pci(db, vendor, product).map(|(v, p)| format!("{} {p}", v.split_whitespace().next().unwrap_or("")))
}

// ---------------------------------------------------------------- monitors

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edid {
    /// three-letter maker code, e.g. LEN
    pub maker: String,
    pub product: u16,
    pub name: String,
    pub serial: String,
    pub year: u16,
    pub width_cm: u8,
    pub height_cm: u8,
    /// native mode from the first detailed timing
    pub native: Option<(u32, u32, f64)>,
    /// vertical refresh range the monitor accepts
    pub refresh: Option<(u32, u32)>,
    pub bits: Option<u8>,
    pub input: &'static str,
    pub version: String,
}

pub fn parse_edid(e: &[u8]) -> Option<Edid> {
    if e.len() < 128 || e[0..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] {
        return None;
    }
    let m = u16::from_be_bytes([e[8], e[9]]);
    let letter = |s: u16| (b'A' - 1 + (s & 0x1f) as u8) as char;
    let maker: String = [letter(m >> 10), letter(m >> 5), letter(m)].iter().collect();
    let mut x = Edid {
        maker,
        product: u16::from_le_bytes([e[10], e[11]]),
        year: if e[17] > 0 { 1990 + e[17] as u16 } else { 0 },
        width_cm: e[21],
        height_cm: e[22],
        version: format!("{}.{}", e[18], e[19]),
        ..Default::default()
    };
    if e[20] & 0x80 != 0 && e[19] >= 4 {
        x.bits = match (e[20] >> 4) & 7 {
            1 => Some(6),
            2 => Some(8),
            3 => Some(10),
            4 => Some(12),
            5 => Some(14),
            6 => Some(16),
            _ => None,
        };
        x.input = match e[20] & 0x0f {
            1 => "DVI",
            2 | 3 => "HDMI",
            4 => "MDDI",
            5 => "DisplayPort",
            _ => "",
        };
    }
    for i in 0..4 {
        let d = &e[54 + i * 18..72 + i * 18];
        let clock = u16::from_le_bytes([d[0], d[1]]) as f64 * 10_000.0;
        if clock > 0.0 {
            if x.native.is_none() {
                let ha = d[2] as u32 | ((d[4] as u32 >> 4) << 8);
                let hb = d[3] as u32 | ((d[4] as u32 & 0xf) << 8);
                let va = d[5] as u32 | ((d[7] as u32 >> 4) << 8);
                let vb = d[6] as u32 | ((d[7] as u32 & 0xf) << 8);
                let hz = clock / ((ha + hb) as f64 * (va + vb) as f64).max(1.0);
                x.native = Some((ha, va, (hz * 100.0).round() / 100.0));
            }
            continue;
        }
        let text = || String::from_utf8_lossy(&d[5..18]).split('\n').next().unwrap_or("").trim().to_string();
        match d[3] {
            0xfc => x.name = text(),
            0xff => x.serial = text(),
            0xfd => {
                let off = d[4];
                let min = d[5] as u32 + if off & 1 != 0 { 255 } else { 0 };
                let max = d[6] as u32 + if off & 2 != 0 { 255 } else { 0 };
                x.refresh = Some((min, max));
            }
            _ => {}
        }
    }
    Some(x)
}

/// What KDE says about an output right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Current {
    pub mode: Option<(u32, u32, f64)>,
    pub scale: Option<f64>,
    pub pos: Option<(i32, i32)>,
    pub primary: bool,
    pub hdr: Option<bool>,
    pub vrr: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Monitor {
    /// connector, e.g. DP-3
    pub connector: String,
    pub card: Option<u32>,
    pub enabled: bool,
    pub edid: Option<Edid>,
    /// sizes the connector offers (first is the preferred one)
    pub modes: Vec<String>,
    pub current: Option<Current>,
    /// another connector shows the same monitor (same serial): a second input
    pub same_as: Option<String>,
}

pub fn parse_kscreen(json: &str) -> HashMap<String, Current> {
    let mut out = HashMap::new();
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else { return out };
    for o in v["outputs"].as_array().into_iter().flatten() {
        let Some(name) = o["name"].as_str() else { continue };
        if o["enabled"].as_bool() == Some(false) {
            continue;
        }
        let cur_id = o["currentModeId"].as_str().map(str::to_string).or_else(|| o["currentModeId"].as_i64().map(|i| i.to_string()));
        let mode = o["modes"].as_array().into_iter().flatten().find(|m| {
            let id = m["id"].as_str().map(str::to_string).or_else(|| m["id"].as_i64().map(|i| i.to_string()));
            id.is_some() && id == cur_id
        });
        let c = Current {
            mode: mode.and_then(|m| Some((m["size"]["width"].as_u64()? as u32, m["size"]["height"].as_u64()? as u32, m["refreshRate"].as_f64()?))),
            scale: o["scale"].as_f64(),
            pos: o["pos"]["x"].as_i64().zip(o["pos"]["y"].as_i64()).map(|(x, y)| (x as i32, y as i32)),
            primary: o["priority"].as_i64() == Some(1) || o["primary"].as_bool() == Some(true),
            hdr: o["hdr"].as_bool(),
            vrr: o["vrrPolicy"].as_i64().map(|p| match p {
                0 => "never".to_string(),
                1 => "always".to_string(),
                _ => "automatic".to_string(),
            }),
        };
        out.insert(name.to_string(), c);
    }
    out
}

/// Connected monitors, from DRM connectors and EDID (+ KDE's current modes).
pub fn read_monitors() -> Vec<Monitor> {
    let Ok(rd) = fs::read_dir("/sys/class/drm") else { return Vec::new() };
    let kde = Command::new("kscreen-doctor").arg("-j").stderr(Stdio::null()).output().ok().map(|o| parse_kscreen(&String::from_utf8_lossy(&o.stdout))).unwrap_or_default();
    let mut v: Vec<Monitor> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let (card, conn) = name.strip_prefix("card")?.split_once('-')?;
            let d = e.path();
            if read(d.join("status")).as_deref() != Some("connected") || conn.starts_with("Writeback") {
                return None;
            }
            let modes: Vec<String> = read(d.join("modes")).unwrap_or_default().lines().map(str::to_string).fold(Vec::new(), |mut a, m| {
                if !a.contains(&m) {
                    a.push(m);
                }
                a
            });
            Some(Monitor {
                connector: conn.to_string(),
                card: card.parse().ok(),
                enabled: read(d.join("enabled")).as_deref() == Some("enabled"),
                edid: fs::read(d.join("edid")).ok().and_then(|b| parse_edid(&b)),
                current: kde.get(conn).cloned(),
                modes,
                same_as: None,
            })
        })
        .collect();
    v.sort_by(|a, b| (a.card, &a.connector).cmp(&(b.card, &b.connector)));
    for i in 0..v.len() {
        let key = v[i].edid.as_ref().filter(|e| !e.serial.is_empty()).map(|e| (e.maker.clone(), e.product, e.serial.clone()));
        if let Some(k) = key {
            if let Some(j) = (0..v.len()).find(|&j| j != i && v[j].edid.as_ref().is_some_and(|e| (e.maker.clone(), e.product, e.serial.clone()) == k)) {
                v[i].same_as = Some(v[j].connector.clone());
            }
        }
    }
    v
}

/// "LEN" -> "Lenovo" for the usual makers.
pub fn maker_name(code: &str) -> &str {
    match code {
        "LEN" => "Lenovo",
        "HWP" => "HP",
        "DEL" => "Dell",
        "SAM" | "SEC" => "Samsung",
        "GSM" => "LG",
        "AUS" => "ASUS",
        "ACR" => "Acer",
        "BNQ" => "BenQ",
        "AOC" => "AOC",
        "MSI" | "MST" => "MSI",
        "GBT" => "Gigabyte",
        "PHL" => "Philips",
        "VSC" => "ViewSonic",
        "SNY" => "Sony",
        "IVM" => "iiyama",
        "EIZ" | "ENC" => "EIZO",
        "AUO" => "AU Optronics",
        "BOE" => "BOE",
        "CMN" => "Innolux",
        "APP" => "Apple",
        "XMI" => "Xiaomi",
        _ => code,
    }
}

// ------------------------------------------------------------- memory sticks

/// One installed memory module (DIMM), from the firmware's SMBIOS table as
/// systemd-udev keeps it readable for everyone in /run/udev/data/+dmi:id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemModule {
    pub slot: String,
    /// "P0 CHANNEL A"
    pub bank: String,
    pub size: u64,
    /// DDR4, DDR5…
    pub kind: String,
    /// rated and running speed in MT/s
    pub speed: u32,
    pub configured: u32,
    pub maker: String,
    pub part: String,
    pub rank: u32,
}

/// Installed modules (empty slots left out); read once.
pub fn memory_modules() -> &'static [MemModule] {
    static MODS: OnceLock<Vec<MemModule>> = OnceLock::new();
    MODS.get_or_init(|| fs::read_to_string("/run/udev/data/+dmi:id").map(|t| parse_mem_modules(&t)).unwrap_or_default())
}

pub fn parse_mem_modules(t: &str) -> Vec<MemModule> {
    let mut by: std::collections::BTreeMap<u32, HashMap<String, String>> = Default::default();
    for l in t.lines() {
        let Some(rest) = l.strip_prefix("E:MEMORY_DEVICE_") else { continue };
        let Some((k, v)) = rest.split_once('=') else { continue };
        let Some((n, field)) = k.split_once('_') else { continue };
        let Ok(n) = n.parse::<u32>() else { continue };
        by.entry(n).or_default().insert(field.to_string(), v.trim().to_string());
    }
    let known = |v: Option<&String>| v.filter(|v| !matches!(v.as_str(), "" | "Unknown" | "Not Specified" | "NO DIMM")).cloned();
    by.into_values()
        .filter(|f| f.get("PRESENT").map(String::as_str) != Some("0") && f.get("SIZE").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) > 0)
        .map(|f| {
            let num = |k: &str| f.get(k).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
            let part = known(f.get("PART_NUMBER")).unwrap_or_default();
            let maker = known(f.get("MANUFACTURER"))
                .or_else(|| f.get("MODULE_MANUFACTURER_ID").and_then(|id| jedec_maker(id)).map(str::to_string))
                .or_else(|| maker_from_part(&part).map(str::to_string))
                .unwrap_or_default();
            MemModule {
                slot: f.get("LOCATOR").cloned().unwrap_or_default(),
                bank: f.get("BANK_LOCATOR").cloned().unwrap_or_default(),
                size: f.get("SIZE").and_then(|s| s.parse().ok()).unwrap_or(0),
                kind: known(f.get("TYPE")).unwrap_or_default(),
                speed: num("SPEED_MTS"),
                configured: num("CONFIGURED_SPEED_MTS"),
                maker,
                part,
                rank: num("RANK"),
            }
        })
        .collect()
}

/// JEDEC JEP106 maker codes as SMBIOS reports them ("Bank 5, Hex 0xCD").
fn jedec_maker(id: &str) -> Option<&'static str> {
    let bank: u32 = id.split(',').next()?.trim().strip_prefix("Bank ")?.parse().ok()?;
    let hex = id.rsplit("0x").next()?.trim().to_uppercase();
    Some(match (bank, hex.as_str()) {
        (1, "CE") => "Samsung",
        (1, "AD") => "SK hynix",
        (1, "2C") => "Micron",
        (2, "98") => "Kingston",
        (3, "9E") => "Corsair",
        (5, "CD") => "G.Skill",
        (5, "CB") => "ADATA",
        (5, "EF") => "TeamGroup",
        (6, "9B") => "Crucial",
        (7, "02") => "Patriot",
        (2, "FE") => "Elpida",
        (6, "02") => "Apacer",
        (5, "1C") => "PNY",
        _ => return None,
    })
}

fn maker_from_part(p: &str) -> Option<&'static str> {
    let p = p.to_uppercase();
    Some(match () {
        _ if p.starts_with("F4-") || p.starts_with("F5-") || p.starts_with("F3-") => "G.Skill",
        _ if p.starts_with("CM") => "Corsair",
        _ if p.starts_with("KF") || p.starts_with("KVR") || p.starts_with("KHX") => "Kingston",
        _ if p.starts_with("CT") || p.starts_with("BL") => "Crucial",
        _ if p.starts_with("M3") || p.starts_with("M4") => "Samsung",
        _ if p.starts_with("HMA") || p.starts_with("HMC") => "SK hynix",
        _ => return None,
    })
}

/// What a G.Skill part number says: F5-6000J2836G32G -> (6000, "28-36-36", 32 GB).
pub fn gskill_part(p: &str) -> Option<(u32, String, u32)> {
    let rest = p.strip_prefix("F5-").or_else(|| p.strip_prefix("F4-")).or_else(|| p.strip_prefix("F3-"))?;
    let speed_len = rest.find(|c: char| !c.is_ascii_digit())?;
    let speed: u32 = rest[..speed_len].parse().ok()?;
    let rest = &rest[speed_len + 1..]; // the letter before the timings
    let t_len = rest.find(|c: char| !c.is_ascii_digit())?;
    let t = &rest[..t_len];
    let timings = match t.len() {
        4 => format!("{}-{}-{}", &t[..2], &t[2..], &t[2..]),
        6 => format!("{}-{}-{}", &t[..2], &t[2..4], &t[4..]),
        _ => t.to_string(),
    };
    let rest = &rest[t_len + 1..]; // kit/ranks letter
    let g = rest.find('G')?;
    let size: u32 = rest[..g].parse().ok()?;
    Some((speed, timings, size))
}

/// (headline, details) for the Memory card: "2 × 32 GB DDR5-6000 · G.Skill".
pub fn memory_summary(mods: &[MemModule], slots: usize) -> Option<(String, String)> {
    let first = mods.first()?;
    let same = mods.iter().all(|m| m.size == first.size && m.part == first.part);
    let gb = |b: u64| b / (1 << 30);
    let kind = if first.speed > 0 { format!("{}-{}", first.kind, first.speed) } else { first.kind.clone() };
    let sizes = if same {
        format!("{} × {} GB", mods.len(), gb(first.size))
    } else {
        mods.iter().map(|m| format!("{} GB", gb(m.size))).collect::<Vec<_>>().join(" + ")
    };
    let mut head = format!("{sizes} {kind}");
    if !first.maker.is_empty() {
        head.push_str(&format!(" · {}", first.maker));
    }
    let mut d: Vec<String> = Vec::new();
    if !first.part.is_empty() {
        let mut p = format!("<b>{}</b>", first.part);
        if let Some((sp, t, size)) = gskill_part(&first.part) {
            p.push_str(&format!(" ({}-{sp} CL{t}, {size} GB a stick)", first.kind));
        }
        if !same {
            p.push_str(" and others");
        }
        d.push(p);
    }
    // the slowest stick sets the pace for all of them
    let run = mods.iter().map(|m| if m.configured > 0 { m.configured } else { m.speed }).filter(|s| *s > 0).min().unwrap_or(0);
    if run > 0 {
        let mut s = format!("running at <b>{run} MT/s</b> ({} MHz clock)", run / 2);
        if first.speed > run {
            s.push_str(&format!(", rated {} — turn on EXPO/XMP in the BIOS for full speed", first.speed));
        }
        d.push(s);
    }
    let channels: std::collections::BTreeSet<String> = mods.iter().filter_map(|m| m.bank.rsplit(' ').next().map(str::to_string)).collect();
    if channels.len() >= 2 {
        d.push(format!("{} channel ({})", if channels.len() == 2 { "dual" } else { "multi" }, channels.into_iter().collect::<Vec<_>>().join(", ")));
    } else if mods.len() >= 2 {
        d.push("single channel".into());
    }
    if first.rank == 2 {
        d.push("dual rank".into());
    }
    let used: Vec<&str> = mods.iter().map(|m| m.slot.as_str()).collect();
    if slots > 0 {
        d.push(format!("{} of {slots} slots: {}", mods.len(), used.join(", ")));
    }
    Some((head, d.join(" · ")))
}

/// Slots on the board (MEMORY_ARRAY_NUM_DEVICES); read once.
pub fn memory_slots() -> usize {
    static SLOTS: OnceLock<usize> = OnceLock::new();
    *SLOTS.get_or_init(|| {
        fs::read_to_string("/run/udev/data/+dmi:id")
            .ok()
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("E:MEMORY_ARRAY_NUM_DEVICES=").and_then(|v| v.trim().parse().ok())))
            .unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn memory_sticks() {
        let t = "E:MEMORY_DEVICE_0_PRESENT=0\nE:MEMORY_DEVICE_0_LOCATOR=DIMMA1\n\
E:MEMORY_DEVICE_1_SIZE=34359738368\nE:MEMORY_DEVICE_1_LOCATOR=DIMMA2\nE:MEMORY_DEVICE_1_BANK_LOCATOR=P0 CHANNEL A\nE:MEMORY_DEVICE_1_TYPE=DDR5\n\
E:MEMORY_DEVICE_1_SPEED_MTS=6000\nE:MEMORY_DEVICE_1_CONFIGURED_SPEED_MTS=6000\nE:MEMORY_DEVICE_1_MANUFACTURER=Unknown\nE:MEMORY_DEVICE_1_PART_NUMBER=F5-6000J2836G32G\n\
E:MEMORY_DEVICE_1_RANK=2\nE:MEMORY_DEVICE_1_MODULE_MANUFACTURER_ID=Bank 5, Hex 0xCD\n\
E:MEMORY_DEVICE_3_SIZE=34359738368\nE:MEMORY_DEVICE_3_LOCATOR=DIMMB2\nE:MEMORY_DEVICE_3_BANK_LOCATOR=P0 CHANNEL B\nE:MEMORY_DEVICE_3_TYPE=DDR5\n\
E:MEMORY_DEVICE_3_SPEED_MTS=6000\nE:MEMORY_DEVICE_3_CONFIGURED_SPEED_MTS=4800\nE:MEMORY_DEVICE_3_PART_NUMBER=F5-6000J2836G32G\nE:MEMORY_DEVICE_3_RANK=2\n\
E:MEMORY_DEVICE_3_MODULE_MANUFACTURER_ID=Bank 5, Hex 0xCD\n";
        let m = parse_mem_modules(t);
        assert_eq!(m.len(), 2);
        assert_eq!((m[0].maker.as_str(), m[0].slot.as_str(), m[0].speed), ("G.Skill", "DIMMA2", 6000));
        assert_eq!(gskill_part("F5-6000J2836G32G"), Some((6000, "28-36-36".into(), 32)));
        let (head, d) = memory_summary(&m, 4).unwrap();
        assert_eq!(head, "2 × 32 GB DDR5-6000 · G.Skill");
        assert!(d.contains("CL28-36-36") && d.contains("dual channel (A, B)") && d.contains("2 of 4 slots"), "{d}");
        // one stick runs slower: that's the speed of all, with a hint
        assert!(d.contains("4800 MT/s") && d.contains("2400 MHz") && d.contains("rated 6000"), "{d}");
        let fast = memory_summary(&m[..1], 4).unwrap().1;
        assert!(fast.contains("6000 MT/s</b> (3000 MHz clock)") && !fast.contains("rated"), "{fast}");
    }

    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }

    // first 128 bytes of the user's Lenovo G34w-30 over DisplayPort
    const G34W: &str = "00 ff ff ff ff ff ff 00 30 ae f1 66 5a 42 33 30 1d 20 01 04 b5 50 21 78 3b 35 45 ac 4f 46 a7 27 \
        13 50 54 ad cf 00 81 80 81 8a 95 00 a9 c0 b3 00 b3 0a d1 c0 d1 fc e7 7c 70 a0 d0 a0 29 50 30 20 \
        3a 00 1d 4e 31 00 00 1a 00 00 00 ff 00 55 52 33 33 30 33 42 5a 0a 20 20 20 20 00 00 00 fd 0c 30 \
        a5 1e 1e 5c 01 0a 20 20 20 20 20 20 00 00 00 fc 00 47 33 34 77 2d 33 30 0a 20 20 20 20 20 02 54";

    #[test]
    fn edid_lenovo() {
        let e = parse_edid(&hex(G34W)).unwrap();
        assert_eq!(e.maker, "LEN");
        assert_eq!(maker_name(&e.maker), "Lenovo");
        assert_eq!(e.name, "G34w-30");
        assert_eq!(e.serial, "UR3303BZ");
        assert_eq!((e.width_cm, e.height_cm), (80, 33));
        assert_eq!(e.year, 2022);
        assert_eq!(e.refresh, Some((48, 165)));
        assert_eq!(e.bits, Some(10));
        assert_eq!(e.input, "DisplayPort");
        let (w, h, hz) = e.native.unwrap();
        assert_eq!((w, h), (3440, 1440));
        assert!(hz > 59.0 && hz < 61.0, "{hz}");
    }

    #[test]
    fn pcie_now_and_max() {
        let g5 = ("32.0 GT/s PCIe", "16");
        // the user's RTX 5080 idling in a 5.0 x16 slot
        assert_eq!(pcie_link(("16.0 GT/s PCIe", "16"), g5, Some(g5)), "PCIe 4.0 x16 now · 5.0 x16 max (slows down when idle)");
        assert_eq!(pcie_link(g5, g5, Some(g5)), "PCIe 5.0 x16");
        // 5.0 card in a 4.0 x8 slot, running flat out
        assert_eq!(pcie_link(("16.0 GT/s PCIe", "8"), g5, Some(("16.0 GT/s PCIe", "8"))), "PCIe 4.0 x8 · slot limits it: the card does 5.0 x16");
        assert_eq!(pcie_link(("Unknown", "0"), g5, None), "");
    }

    #[test]
    fn generic_usb_strings() {
        assert!(generic_usb_string("COMPANY"));
        assert!(generic_usb_string("USB DEVICE"));
        assert!(!generic_usb_string("Blue Snowball"));
    }

    #[test]
    fn nvidia_line_and_pci_db() {
        let s = parse_nv_line("00000000:01:00.0, NVIDIA GeForce RTX 5080, 7, 3, 1234, 16303, 31.52, 360.00, 41, 210, 405, 0, P8").unwrap();
        assert_eq!(s.pci, "0000:01:00.0");
        assert_eq!(s.busy, Some(7.0));
        assert_eq!(s.power, Some(31.52));
        assert_eq!(s.fan, Some(0.0));
        assert_eq!(s.pstate, "P8");
        let n = parse_nv_line("00000000:01:00.0, NVIDIA X, [N/A], [N/A], 1, 2, [N/A], [N/A], 40, 1, 1, [N/A], P0").unwrap();
        assert_eq!(n.power, None);
        let db = "# c\n10de  NVIDIA Corporation\n\t2c02  GB203 [GeForce RTX 5080]\n\t\t1043 8a3c  sub\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t13c0  Granite Ridge [Radeon Graphics]\n";
        assert_eq!(lookup_pci(db, "0x10de", "0x2c02").map(|x| marketing(&x.1)), Some("GeForce RTX 5080".into()));
        assert_eq!(lookup_pci(db, "0x1002", "0x13c0").map(|x| marketing(&x.1)), Some("Radeon Graphics".into()));
        assert_eq!(lookup_pci(db, "0x10de", "0x9999"), None);
    }

    #[test]
    fn kscreen_json() {
        let j = r#"{"outputs":[{"name":"DP-3","enabled":true,"currentModeId":"2","priority":1,"scale":1.25,
            "pos":{"x":1920,"y":0},"vrrPolicy":2,"hdr":false,
            "modes":[{"id":"1","refreshRate":60.0,"size":{"width":3440,"height":1440}},
                     {"id":"2","refreshRate":164.9,"size":{"width":3440,"height":1440}}]},
            {"name":"HDMI-A-2","enabled":false,"modes":[]}]}"#;
        let k = parse_kscreen(j);
        assert_eq!(k.len(), 1);
        let c = &k["DP-3"];
        assert_eq!(c.mode, Some((3440, 1440, 164.9)));
        assert_eq!(c.scale, Some(1.25));
        assert!(c.primary);
        assert_eq!(c.vrr.as_deref(), Some("automatic"));
    }

    #[test]
    fn this_machine_does_not_panic() {
        let _ = read_gpus();
        let _ = read_monitors();
    }
}
