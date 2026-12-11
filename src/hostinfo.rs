//! "Info" tab: everything worth knowing about the host the VMs run on.
//!
//! Two sources:
//! - libvirt (works for local and remote hosts): node info, capabilities,
//!   SMBIOS system info, domain capabilities, free huge pages, pools, networks
//! - this PC's /proc and /sys, only when the connection is local
//!   (OS, kernel, boot options, IOMMU groups, vfio, KVM module)
//!
//! Parsing is kept apart from fetching so it can be tested on saved XML.

use xmltree::Element;

use crate::domxml;

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Row {
    pub label: String,
    pub value: String,
    /// optional second line (explanation, details)
    pub note: String,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Section {
    pub title: String,
    pub icon: &'static str,
    pub rows: Vec<Row>,
}

impl Section {
    pub fn new(title: &str, icon: &'static str) -> Self {
        Section { title: title.into(), icon, rows: Vec::new() }
    }
    pub fn add(&mut self, label: &str, value: impl Into<String>) -> &mut Self {
        let value = value.into();
        if !value.trim().is_empty() {
            self.rows.push(Row { label: label.into(), value, note: String::new() });
        }
        self
    }
    pub fn add_note(&mut self, label: &str, value: impl Into<String>, note: impl Into<String>) -> &mut Self {
        let value = value.into();
        if !value.trim().is_empty() {
            self.rows.push(Row { label: label.into(), value, note: note.into() });
        }
        self
    }
}

/// Everything fetched from libvirt (and this PC), before turning it into rows.
#[derive(Default)]
pub struct Raw {
    pub uri: String,
    pub hostname: String,
    pub driver: String,
    pub lib_version: String,
    pub hyp_version: String,
    pub node_model: String,
    pub node_cpus: u32,
    pub node_mhz: u32,
    pub node_mem_kib: u64,
    pub free_bytes: u64,
    pub max_vcpus: u32,
    pub caps: String,
    pub sysinfo: String,
    pub domcaps: String,
    /// (page size KiB, free pages)
    pub free_pages: Vec<(u32, u64)>,
    /// (name, active, autostart?, free bytes, path)
    pub pools: Vec<(String, bool, u64, String)>,
    /// (name, active, bridge)
    pub networks: Vec<(String, bool, String)>,
    /// (address, name) of every PCI device, for naming vfio-bound ones
    pub pci_names: Vec<(String, String)>,
    pub local: Option<Local>,
}

/// Facts only readable on this PC itself.
#[derive(Default, Clone)]
pub struct Local {
    pub os: String,
    pub kernel: String,
    pub uptime_s: u64,
    pub load: String,
    pub cmdline: String,
    pub iommu_groups: usize,
    pub kvm_module: String,
    pub nested: String,
    pub vfio_devices: Vec<String>,
    pub swap_kib: u64,
    pub available_kib: u64,
    /// (page size KiB, total, free) from /sys/kernel/mm/hugepages
    pub hugepages: Vec<(u64, u64, u64)>,
}

/// Is this a connection to the PC ViRSHadmin runs on? (`qemu:///system` yes,
/// `qemu+ssh://server/system` no)
pub fn is_local_uri(uri: &str) -> bool {
    uri.split_once("://").is_some_and(|(_, rest)| rest.starts_with('/'))
}


pub fn read_local() -> Local {
    read_from(&crate::hoststats::Src::Local)
}

/// The same facts from this PC or a snapshot of another machine.
pub fn read_from(src: &crate::hoststats::Src) -> Local {
    let read = |p: &str| src.read(p).unwrap_or_default();
    let names = |d: &str| src.list(d).into_iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect::<Vec<_>>();
    let mut l = Local::default();
    let osr = read("/etc/os-release");
    l.os = osr
        .lines()
        .find_map(|x| x.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches('"').to_string())
        .unwrap_or_default();
    l.kernel = read("/proc/sys/kernel/osrelease");
    l.uptime_s = read("/proc/uptime").split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0);
    l.load = read("/proc/loadavg").split_whitespace().take(3).collect::<Vec<_>>().join("  ");
    l.cmdline = read("/proc/cmdline");
    l.iommu_groups = names("/sys/kernel/iommu_groups").len();
    for m in ["kvm_amd", "kvm_intel"] {
        if src.exists(format!("/sys/module/{m}")) {
            l.kvm_module = m.into();
            l.nested = read(&format!("/sys/module/{m}/parameters/nested"));
        }
    }
    {
        let mut v: Vec<String> = names("/sys/bus/pci/drivers/vfio-pci").into_iter().filter(|n| n.contains(':') && n.contains('.')).collect();
        v.sort();
        l.vfio_devices = v;
    }
    let mem = read("/proc/meminfo");
    let kib = |k: &str| {
        mem.lines()
            .find(|x| x.starts_with(k))
            .and_then(|x| x.split_whitespace().nth(1))
            .and_then(|n| n.parse::<u64>().ok())
            .unwrap_or(0)
    };
    l.swap_kib = kib("SwapTotal:");
    l.available_kib = kib("MemAvailable:");
    {
        for p in src.list("/sys/kernel/mm/hugepages") {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(); // hugepages-2048kB
            let Some(size) = name.strip_prefix("hugepages-").and_then(|s| s.strip_suffix("kB")).and_then(|s| s.parse().ok()) else {
                continue;
            };
            let n = |f: &str| src.read(p.join(f)).and_then(|s| s.parse().ok()).unwrap_or(0);
            l.hugepages.push((size, n("nr_hugepages"), n("free_hugepages")));
        }
        l.hugepages.sort();
    }
    l
}

// ------------------------------------------------------------------ formatting helpers

pub fn bytes(b: u64) -> String {
    let b = b as f64;
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = b;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 { format!("{b} B") } else if v >= 100.0 { format!("{v:.0} {}", U[i]) } else { format!("{v:.1} {}", U[i]) }
}

fn page(kib: u64) -> String {
    if kib >= 1048576 { format!("{} GiB", kib / 1048576) } else if kib >= 1024 { format!("{} MiB", kib / 1024) } else { format!("{kib} KiB") }
}

pub fn duration(s: u64) -> String {
    let (d, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    match (d, h) {
        (0, 0) => format!("{m} min"),
        (0, _) => format!("{h} h {m} min"),
        _ => format!("{d} d {h} h"),
    }
}

/// libvirt packs versions as major*1_000_000 + minor*1000 + micro
pub fn version(v: u32) -> String {
    if v == 0 { String::new() } else { format!("{}.{}.{}", v / 1_000_000, v / 1000 % 1000, v % 1000) }
}

fn text(e: &Element, path: &[&str]) -> String {
    let mut cur = e;
    for p in path {
        match cur.get_child(*p) {
            Some(c) => cur = c,
            None => return String::new(),
        }
    }
    cur.get_text().map(|t| t.trim().to_string()).unwrap_or_default()
}

fn attr(e: &Element, k: &str) -> String {
    e.attributes.get(k).cloned().unwrap_or_default()
}

fn elems<'a>(e: &'a Element, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
    e.children.iter().filter_map(|c| c.as_element()).filter(move |c| c.name == name)
}

/// SMBIOS `<entry name='x'>` lookup; skips the usual placeholder junk.
fn entry(e: &Element, name: &str) -> String {
    elems(e, "entry")
        .find(|x| attr(x, "name") == name)
        .and_then(|x| x.get_text())
        .map(|t| t.trim().to_string())
        .filter(|t| {
            let l = t.to_lowercase();
            !(l.is_empty() || l.contains("to be filled") || l == "unknown" || l == "default string" || l == "not specified" || l == "none")
        })
        .unwrap_or_default()
}

/// "0-7,16-23" → 16
fn cpu_count(list: &str) -> usize {
    list.split(',')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('-') {
            Some((a, b)) => b.trim().parse::<usize>().unwrap_or(0).saturating_sub(a.trim().parse().unwrap_or(0)) + 1,
            None => 1,
        })
        .sum()
}

fn yes_no(b: bool) -> String {
    if b { "Yes".into() } else { "No".into() }
}

/// Boot options that matter for VMs, picked out of the kernel command line.
fn vm_kernel_params(cmdline: &str) -> Vec<String> {
    const KEYS: [&str; 14] = [
        "amd_iommu", "intel_iommu", "iommu", "vfio-pci.ids", "vfio_pci.ids", "isolcpus", "nohz_full", "rcu_nocbs",
        "hugepages", "hugepagesz", "default_hugepagesz", "kvm.ignore_msrs", "pcie_acs_override", "video",
    ];
    cmdline
        .split_whitespace()
        .filter(|w| KEYS.iter().any(|k| w.split('=').next() == Some(*k)))
        .map(str::to_string)
        .collect()
}

// ------------------------------------------------------------------ report

pub fn report(r: &Raw) -> Vec<Section> {
    let caps = domxml::parse(&r.caps).ok();
    let sysinfo = domxml::parse(&r.sysinfo).ok();
    let domcaps = domxml::parse(&r.domcaps).ok();
    let host_cpu = caps.as_ref().and_then(|c| c.get_child("host")).and_then(|h| h.get_child("cpu"));
    let mut out = Vec::new();

    // ---- host / OS
    let mut s = Section::new(if r.local.is_some() { "This PC" } else { "Host" }, "computer-symbolic");
    s.add("Hostname", &r.hostname);
    if let Some(l) = &r.local {
        s.add("Operating system", &l.os);
        s.add("Kernel", &l.kernel);
        if l.uptime_s > 0 {
            s.add("Up for", duration(l.uptime_s));
        }
        s.add_note("Load", &l.load, "Average over 1, 5 and 15 minutes");
    }
    s.add("Connection", &r.uri);
    let hyp = if r.hyp_version.is_empty() { r.driver.clone() } else { format!("{} {}", r.driver, r.hyp_version) };
    s.add("Hypervisor", hyp);
    s.add("libvirt", &r.lib_version);
    out.push(s);

    // ---- board / firmware (SMBIOS)
    if let Some(si) = &sysinfo {
        let mut s = Section::new("Motherboard and firmware", "drive-harddisk-system-symbolic");
        if let Some(sys) = si.get_child("system") {
            s.add("System", format!("{} {}", entry(sys, "manufacturer"), entry(sys, "product")).trim().to_string());
        }
        if let Some(b) = si.get_child("baseBoard") {
            let board = entry(b, "product");
            let maker = entry(b, "manufacturer");
            s.add("Motherboard", if board.contains(&maker) || maker.is_empty() { board } else { format!("{maker} {board}") });
        }
        if let Some(b) = si.get_child("bios") {
            let v = [entry(b, "vendor"), entry(b, "version")].join(" ").trim().to_string();
            let date = entry(b, "date");
            s.add("BIOS / UEFI", if date.is_empty() { v } else { format!("{v} ({date})") });
        }
        if !s.rows.is_empty() {
            out.push(s);
        }
    }

    // ---- CPU
    let mut s = Section::new("Processor", "processor-symbolic");
    let proc_name = sysinfo
        .as_ref()
        .and_then(|si| elems(si, "processor").next().map(|p| entry(p, "version")))
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| r.node_model.clone());
    s.add("Model", proc_name);
    if let Some(c) = host_cpu {
        if let Some(t) = c.get_child("topology") {
            let (so, co, th) = (attr(t, "sockets"), attr(t, "cores"), attr(t, "threads"));
            let total = r.node_cpus;
            s.add_note(
                "Cores and threads",
                format!("{co} cores, {total} threads"),
                format!("{so} socket × {co} cores × {th} threads per core"),
            );
        }
    } else if r.node_cpus > 0 {
        s.add("Threads", r.node_cpus.to_string());
    }
    if r.node_mhz > 0 {
        s.add("Clock", format!("{} MHz", r.node_mhz));
    }
    // L3 groups = CCDs / CCXs on Ryzen; the big one is the 3D V-Cache die
    if let Some(cache) = caps.as_ref().and_then(|c| c.get_child("host")).and_then(|h| h.get_child("cache")) {
        let l3: Vec<(u64, String, String)> = elems(cache, "bank")
            .filter(|b| attr(b, "level") == "3")
            .map(|b| (attr(b, "size").parse().unwrap_or(0), attr(b, "unit"), attr(b, "cpus")))
            .collect();
        if l3.len() > 1 {
            let max = l3.iter().map(|x| x.0).max().unwrap_or(0);
            let min = l3.iter().map(|x| x.0).min().unwrap_or(0);
            for (i, (size, unit, cpus)) in l3.iter().enumerate() {
                let tag = if max != min && *size == max { " — 3D V-Cache" } else if max != min { " — higher clocks" } else { "" };
                s.add_note(
                    &format!("Core group {}", i + 1),
                    format!("CPUs {cpus}"),
                    format!("{size} {unit} L3 cache, {} threads{tag}", cpu_count(cpus)),
                );
            }
        } else if let Some((size, unit, _)) = l3.first() {
            s.add("L3 cache", format!("{size} {unit}"));
        }
    }
    if let Some(c) = host_cpu {
        s.add_note(
            "libvirt CPU model",
            text(c, &["model"]),
            "What “Host model” maps to; “Host passthrough” gives the VM the real CPU",
        );
        s.add("Vendor", text(c, &["vendor"]));
        if let Some(sig) = c.get_child("signature") {
            s.add("Family / model / stepping", format!("{} / {} / {}", attr(sig, "family"), attr(sig, "model"), attr(sig, "stepping")));
        }
        if let Some(m) = c.get_child("microcode") {
            let v: u64 = attr(m, "version").parse().unwrap_or(0);
            if v > 0 {
                s.add("Microcode", format!("0x{v:x}"));
            }
        }
        if let Some(t) = elems(c, "counter").find(|x| attr(x, "name") == "tsc") {
            let hz: f64 = attr(t, "frequency").parse().unwrap_or(0.0);
            if hz > 0.0 {
                s.add("TSC", format!("{:.3} GHz{}", hz / 1e9, if attr(t, "scaling") == "yes" { ", scaling" } else { "" }));
            }
        }
        let n = elems(c, "feature").count();
        if n > 0 {
            s.add("CPU flags reported", n.to_string());
        }
    }
    if r.max_vcpus > 0 {
        s.add("Max vCPUs per VM", r.max_vcpus.to_string());
    }
    out.push(s);

    // ---- memory
    let mut s = Section::new("Memory", "memory-symbolic");
    s.add_note("Usable", bytes(r.node_mem_kib * 1024), "What the OS sees; a bit less than installed");
    if let Some(l) = &r.local {
        if l.available_kib > 0 {
            s.add_note("Available", bytes(l.available_kib * 1024), "Free plus caches the kernel can give back");
        }
        s.add("Swap", if l.swap_kib > 0 { bytes(l.swap_kib * 1024) } else { "None".into() });
    } else if r.free_bytes > 0 {
        s.add("Free", bytes(r.free_bytes));
    }
    if let Some(si) = &sysinfo {
        for (i, m) in elems(si, "memory_device").enumerate() {
            let size = entry(m, "size");
            if size.is_empty() || size.to_lowercase().contains("no module") {
                continue;
            }
            let slot = entry(m, "locator");
            let desc = [size, entry(m, "type"), entry(m, "speed")].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" · ");
            let part = [entry(m, "manufacturer"), entry(m, "part_number")].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(" ");
            s.add_note(&if slot.is_empty() { format!("Module {}", i + 1) } else { slot }, desc, part);
        }
    }
    // huge pages: totals from this PC's /sys if local, else libvirt's free counts
    let mut huge = Vec::new();
    if let Some(l) = &r.local {
        for (size, total, free) in &l.hugepages {
            huge.push((*size, Some(*total), *free));
        }
    } else {
        for (size, free) in r.free_pages.iter().filter(|p| p.0 > 4) {
            huge.push((*size as u64, None, *free));
        }
    }
    for (size, total, free) in huge {
        let v = match total {
            Some(0) => "None reserved".to_string(),
            Some(t) => format!("{free} of {t} free ({} reserved)", bytes(t * size * 1024)),
            None => format!("{free} free"),
        };
        s.add(&format!("Huge pages, {}", page(size)), v);
    }
    out.push(s);

    // ---- virtualization
    let mut s = Section::new("Virtualization", "applications-system-symbolic");
    if let Some(c) = &caps {
        let kvm = elems(c, "guest").any(|g| {
            g.get_child("arch").is_some_and(|a| elems(a, "domain").any(|d| attr(d, "type") == "kvm"))
        });
        if r.driver.eq_ignore_ascii_case("qemu") {
            s.add_note("KVM acceleration", yes_no(kvm), if kvm { "" } else { "VMs run emulated and slow: check BIOS SVM/VT-x and the kvm module" });
        }
        if let Some(i) = c.get_child("host").and_then(|h| h.get_child("iommu")) {
            let ok = attr(i, "support") == "yes";
            s.add_note("IOMMU (for PCI passthrough)", yes_no(ok), if ok { "" } else { "Enable SVM/VT-d + IOMMU in the BIOS and amd_iommu=on / intel_iommu=on" });
        }
        let models: Vec<String> = c
            .get_child("host")
            .map(|h| elems(h, "secmodel").map(|m| text(m, &["model"])).filter(|m| !m.is_empty() && m != "none").collect())
            .unwrap_or_default();
        s.add("Security drivers", models.join(", "));
    }
    if let Some(l) = &r.local {
        if !l.kvm_module.is_empty() {
            let nested = matches!(l.nested.as_str(), "1" | "Y" | "y");
            s.add_note("KVM module", &l.kvm_module, if nested { "Nested virtualization on" } else { "Nested virtualization off" });
        }
        if l.iommu_groups > 0 {
            s.add("IOMMU groups", l.iommu_groups.to_string());
        }
        if !l.vfio_devices.is_empty() {
            for a in &l.vfio_devices {
                let name = r.pci_names.iter().find(|(x, _)| x == a).map(|x| x.1.clone()).unwrap_or_default();
                s.add_note("Bound to vfio-pci", a, name);
            }
        }
        let kp = vm_kernel_params(&l.cmdline);
        s.add_note("Kernel boot options", if kp.is_empty() { "None for VMs".into() } else { kp.join("  ") }, "IOMMU, vfio, CPU isolation and huge page options from the kernel command line");
    }
    if let Some(d) = &domcaps {
        let os = d.get_child("os");
        let fw: Vec<String> = os
            .and_then(|o| elems(o, "enum").find(|e| attr(e, "name") == "firmware"))
            .map(|e| {
                elems(e, "value")
                    .filter_map(|v| v.get_text())
                    .map(|t| if t.trim() == "efi" { "UEFI".to_string() } else { t.trim().to_uppercase() })
                    .collect()
            })
            .unwrap_or_default();
        let sb = os
            .and_then(|o| o.get_child("firmwareFeatures"))
            .and_then(|f| elems(f, "enum").find(|e| attr(e, "name") == "secureBoot"))
            .is_some_and(|e| elems(e, "value").any(|v| v.get_text().is_some_and(|t| t.trim() == "yes")));
        let mut fws = if fw.is_empty() { vec!["BIOS".to_string()] } else { fw };
        if !fws.iter().any(|f| f == "BIOS") {
            fws.insert(0, "BIOS".into());
        }
        s.add_note(
            "Firmware for VMs",
            fws.join(", "),
            if sb { "Secure Boot available (needed for Windows 11)" } else { "No Secure Boot firmware found (install edk2-ovmf)" },
        );
        if let Some(m) = text(d, &["machine"]).split('-').last().filter(|_| !text(d, &["machine"]).is_empty()) {
            s.add("Newest q35 machine type", format!("pc-q35-{m}"));
        }
        let dev = d.get_child("devices");
        let tpm = dev.and_then(|x| x.get_child("tpm")).is_some_and(|t| attr(t, "supported") == "yes");
        s.add("Virtual TPM", yes_no(tpm));
        let feats = d.get_child("features");
        let hv = feats.and_then(|f| f.get_child("hyperv")).is_some_and(|h| attr(h, "supported") == "yes");
        if hv {
            s.add_note("Hyper-V enlightenments", "Yes", "Speeds up Windows guests");
        }
        let sec: Vec<&str> = [("sev", "AMD SEV"), ("sgx", "Intel SGX"), ("tdx", "Intel TDX")]
            .iter()
            .filter(|(k, _)| feats.and_then(|f| f.get_child(*k)).is_some_and(|x| attr(x, "supported") == "yes"))
            .map(|x| x.1)
            .collect();
        s.add("Confidential VMs", if sec.is_empty() { "Not available".into() } else { sec.join(", ") });
    }
    out.push(s);

    // ---- storage and networks
    let mut s = Section::new("Storage pools and networks", "network-server-symbolic");
    for (name, active, free, path) in &r.pools {
        s.add_note(
            &format!("Pool “{name}”"),
            if *active { format!("{} free", bytes(*free)) } else { "Not running".into() },
            path.clone(),
        );
    }
    for (name, active, bridge) in &r.networks {
        s.add_note(
            &format!("Network “{name}”"),
            if *active { "Running".to_string() } else { "Not running".to_string() },
            if bridge.is_empty() { String::new() } else { format!("bridge {bridge}") },
        );
    }
    if !s.rows.is_empty() {
        out.push(s);
    }
    out
}

/// Plain-text version, for "Copy all" (forum posts, bug reports).
pub fn as_text(sections: &[Section]) -> String {
    let mut t = String::new();
    for s in sections {
        t.push_str(&format!("## {}\n", s.title));
        for r in &s.rows {
            t.push_str(&format!("{}: {}", r.label, r.value));
            if !r.note.is_empty() {
                t.push_str(&format!("  ({})", r.note));
            }
            t.push('\n');
        }
        t.push('\n');
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert!(is_local_uri("qemu:///system"));
        assert!(is_local_uri("test:///default"));
        assert!(!is_local_uri("qemu+ssh://root@nas/system"));
        assert_eq!(cpu_count("0-7,16-23"), 16);
        assert_eq!(cpu_count("3"), 1);
        assert_eq!(version(10_000_000), "10.0.0");
        assert_eq!(bytes(65302252 * 1024), "62.3 GiB");
        assert_eq!(
            vm_kernel_params("quiet amd_iommu=on iommu=pt vfio-pci.ids=10de:2684 splash isolcpus=0-7"),
            vec!["amd_iommu=on", "iommu=pt", "vfio-pci.ids=10de:2684", "isolcpus=0-7"]
        );
    }

    /// `VIRSHADMIN_HOST_XML=<dir with caps.xml sysinfo.xml domcaps.xml> cargo test host_xml -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn host_xml_report() {
        let Ok(d) = std::env::var("VIRSHADMIN_HOST_XML") else { return };
        let f = |n: &str| std::fs::read_to_string(format!("{d}/{n}")).unwrap_or_default();
        let raw = Raw {
            uri: "qemu:///system".into(),
            hostname: "test-host".into(),
            driver: "QEMU".into(),
            node_cpus: 32,
            node_mhz: 5693,
            node_mem_kib: 65302252,
            caps: f("caps.xml"),
            sysinfo: f("sysinfo.xml"),
            domcaps: f("domcaps.xml"),
            local: Some(read_local()),
            ..Default::default()
        };
        print!("{}", as_text(&report(&raw)));
    }
}
