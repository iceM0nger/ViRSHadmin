//! Everything about one VM for the Overview tab: its config (from the domain
//! XML) explained in plain words, plus live facts from libvirt. Pure: the
//! host-side lookups (PCI/USB names, CPU core groups) are passed in.

use xmltree::{Element, XMLNode};

use crate::hostinfo::{Row, Section, bytes};
use crate::hoststats::{CoreGroup, parse_cpu_list};

/// Live facts libvirt gives about the VM (all optional).
#[derive(Clone, Debug, Default)]
pub struct Live {
    /// "running", "shut off"…
    pub state: String,
    /// why: "booted", "shut down by the guest"…
    pub reason: String,
    pub id: Option<u32>,
    pub persistent: Option<bool>,
    pub autostart: Option<bool>,
    pub managed_save: bool,
    pub ips: Vec<String>,
    /// guest hostname from the QEMU guest agent
    pub hostname: Option<String>,
    /// (target, capacity, allocation on host)
    pub blocks: Vec<(String, u64, u64)>,
    /// live XML targets for NICs: (mac, host-side device like vnet3)
    pub nic_dev: Vec<(String, String)>,
}

/// What the host knows about a passed-through device.
#[derive(Clone, Debug, Default)]
pub struct DevInfo {
    pub name: String,
    /// driver bound on the host right now ("vfio-pci", "nvidia"…), PCI only
    pub driver: String,
    /// USB: plugged in right now
    pub present: bool,
}

pub struct HostCtx<'a> {
    /// CPU groups by L3 cache (CCDs), for explaining pinning
    pub groups: &'a [CoreGroup],
    pub pci: &'a dyn Fn(&str) -> Option<DevInfo>,
    pub usb: &'a dyn Fn(&str, &str) -> Option<DevInfo>,
}

// ------------------------------------------------------------- xml helpers

fn child<'a>(e: &'a Element, name: &str) -> Option<&'a Element> {
    e.children.iter().find_map(|n| match n {
        XMLNode::Element(c) if c.name == name => Some(c),
        _ => None,
    })
}

fn children<'a>(e: &'a Element, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
    e.children.iter().filter_map(move |n| match n {
        XMLNode::Element(c) if c.name == name => Some(c),
        _ => None,
    })
}

fn all_children(e: &Element) -> impl Iterator<Item = &Element> {
    e.children.iter().filter_map(|n| match n {
        XMLNode::Element(c) => Some(c),
        _ => None,
    })
}

fn at<'a>(e: &'a Element, path: &[&str]) -> Option<&'a Element> {
    path.iter().try_fold(e, |e, p| child(e, p))
}

fn attr<'a>(e: &'a Element, a: &str) -> &'a str {
    e.attributes.get(a).map(|s| s.as_str()).unwrap_or("")
}

fn text(e: &Element) -> String {
    e.get_text().map(|t| t.trim().to_string()).unwrap_or_default()
}

/// <memory unit='KiB'>…</memory> in bytes
fn mem_bytes(e: &Element) -> u64 {
    let v: u64 = text(e).parse().unwrap_or(0);
    let mul: u64 = match attr(e, "unit").to_lowercase().as_str() {
        "b" | "bytes" => 1,
        "k" | "kib" | "" => 1024,
        "kb" => 1000,
        "m" | "mib" => 1 << 20,
        "mb" => 1_000_000,
        "g" | "gib" => 1 << 30,
        "gb" => 1_000_000_000,
        "t" | "tib" => 1 << 40,
        _ => 1024,
    };
    v * mul
}

fn row(label: &str, value: impl Into<String>) -> Row {
    Row { label: label.into(), value: value.into(), note: String::new() }
}

fn rown(label: &str, value: impl Into<String>, note: impl Into<String>) -> Row {
    Row { label: label.into(), value: value.into(), note: note.into() }
}

fn on(e: Option<&Element>) -> bool {
    e.is_some_and(|e| matches!(attr(e, "state"), "on" | "yes" | ""))
}

/// "0-7,16-23" for a sorted list of CPUs
pub fn cpu_ranges(v: &[usize]) -> String {
    let mut v = v.to_vec();
    v.sort_unstable();
    v.dedup();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let mut j = i;
        while j + 1 < v.len() && v[j + 1] == v[j] + 1 {
            j += 1;
        }
        out.push(if j > i { format!("{}-{}", v[i], v[j]) } else { v[i].to_string() });
        i = j + 1;
    }
    out.join(",")
}

/// Which CCD(s) a set of host CPUs is on, e.g. "CCD 0 · 3D V-Cache".
pub fn which_ccd(cpus: &[usize], groups: &[CoreGroup]) -> String {
    if groups.len() < 2 || cpus.is_empty() {
        return String::new();
    }
    let hit: Vec<String> = groups
        .iter()
        .enumerate()
        .filter(|(_, g)| cpus.iter().any(|c| g.cpus.contains(c)))
        .map(|(i, g)| if g.tag.is_empty() { format!("CCD {i}") } else { format!("CCD {i} · {}", g.tag) })
        .collect();
    let all_in_one = groups.iter().any(|g| cpus.iter().all(|c| g.cpus.contains(c)));
    match (hit.len(), all_in_one) {
        (1, true) => format!("all on {}", hit[0]),
        _ => format!("spread over {}", hit.join(" and ")),
    }
}

/// Plain words for libvirt's state reason names (Debug names of the virt crate).
pub fn reason_words(state: &str, reason: &str) -> String {
    let r = match reason {
        "Booted" => "started",
        "Shutdown" if state == "shut off" => "shut down from inside",
        "Shutdown" => "shutting down",
        "Destroyed" => "forced off",
        "Crashed" => "crashed",
        "Migrated" => "migrated",
        "Saved" => "saved to disk",
        "Failed" => "failed to start",
        "FromSnapshot" => "from a snapshot",
        "Daemon" => "stopped by libvirt",
        "Restored" => "restored from a save",
        "Unpaused" => "resumed",
        "Wakeup" => "woke up",
        "User" => "paused by you",
        "IoError" => "paused: disk I/O error (disk full?)",
        "Watchdog" => "paused by the watchdog",
        "ShuttingDown" => "shutting down",
        "StartingUp" => "starting",
        "ApiError" => "paused after an error",
        "Unknown" | "NoState" | "" => "",
        other => other,
    };
    r.to_string()
}

fn usb_id(e: &Element) -> String {
    attr(e, "id").trim_start_matches("0x").to_lowercase()
}

// ------------------------------------------------------------------ report

pub fn report(root: &Element, live: &Live, host: &HostCtx) -> Vec<Section> {
    let devices = child(root, "devices");
    let devs = |name: &'static str| devices.into_iter().flat_map(move |d| children(d, name));
    let mut out = Vec::new();

    // ---------------------------------------------------------- identity
    let mut r = Vec::new();
    let name = child(root, "name").map(text).unwrap_or_default();
    r.push(row("Name", &name));
    if let Some(t) = child(root, "title").map(text).filter(|t| !t.is_empty()) {
        r.push(row("Title", t));
    }
    if let Some(t) = child(root, "description").map(text).filter(|t| !t.is_empty()) {
        r.push(row("Notes", t));
    }
    let why = reason_words(&live.state, &live.reason);
    if !why.is_empty() {
        r.push(rown("Last change", why, format!("now {}", live.state)));
    }
    if let Some(h) = &live.hostname {
        r.push(rown("Guest hostname", h, "from the QEMU guest agent"));
    }
    if !live.ips.is_empty() {
        r.push(row("IP addresses", live.ips.join(", ")));
    }
    let os = root
        .children
        .iter()
        .filter_map(|n| n.as_element())
        .find(|e| e.name == "metadata")
        .and_then(|m| all_children(m).find(|e| e.name == "libosinfo"))
        .and_then(|l| all_children(l).find(|e| e.name == "os"))
        .map(|o| attr(o, "id").to_string())
        .filter(|s| !s.is_empty());
    if let Some(id) = os {
        // http://microsoft.com/win/11 -> win 11
        let short = id.split("://").nth(1).unwrap_or(&id).split('/').skip(1).collect::<Vec<_>>().join(" ");
        r.push(rown("Guest OS", short, id));
    }
    r.push(row("UUID", child(root, "uuid").map(text).unwrap_or_default()));
    if let Some(id) = live.id {
        r.push(rown("Domain ID", id.to_string(), "while running"));
    }
    let kind = attr(root, "type");
    let emulator = devices.and_then(|d| child(d, "emulator")).map(text).unwrap_or_default();
    r.push(rown("Hypervisor", if kind == "kvm" { "KVM (hardware virtualization)".into() } else { kind.to_string() }, emulator));
    let mut flags = Vec::new();
    match live.persistent {
        Some(false) => flags.push("transient: gone when it stops".to_string()),
        Some(true) => flags.push("defined permanently".into()),
        None => {}
    }
    if live.autostart == Some(true) {
        flags.push("starts with the host".into());
    }
    if live.managed_save {
        flags.push("has a saved state: next start resumes it".into());
    }
    if !flags.is_empty() {
        r.push(row("Lifecycle", flags.join(" · ")));
    }
    let act = |t: &str| child(root, t).map(text).unwrap_or_default();
    let (p, rb, c) = (act("on_poweroff"), act("on_reboot"), act("on_crash"));
    if !(p.is_empty() && rb.is_empty() && c.is_empty()) {
        r.push(row("When it…", format!("powers off: {} · reboots: {} · crashes: {}", or_default(&p, "destroy"), or_default(&rb, "restart"), or_default(&c, "destroy"))));
    }
    out.push(Section { title: "Identity".into(), icon: "computer-symbolic".into(), rows: r });

    // ---------------------------------------------------------- processor
    let mut r = Vec::new();
    let vcpu = child(root, "vcpu");
    let vmax: u32 = vcpu.map(text).and_then(|t| t.parse().ok()).unwrap_or(0);
    let vcur: u32 = vcpu.and_then(|v| attr(v, "current").parse().ok()).unwrap_or(vmax);
    r.push(rown("vCPUs", if vcur != vmax { format!("{vcur} of {vmax}") } else { vmax.to_string() }, vcpu.map(|v| attr(v, "placement")).filter(|p| !p.is_empty()).map(|p| format!("placement {p}")).unwrap_or_default()));
    let cpu = child(root, "cpu");
    if let Some(t) = cpu.and_then(|c| child(c, "topology")) {
        let g = |a: &str| attr(t, a).parse::<u32>().unwrap_or(1);
        let mut parts = vec![format!("{} socket(s)", g("sockets"))];
        if g("dies") > 1 {
            parts.push(format!("{} dies", g("dies")));
        }
        if g("clusters") > 1 {
            parts.push(format!("{} clusters", g("clusters")));
        }
        parts.push(format!("{} cores", g("cores")));
        parts.push(format!("{} threads per core", g("threads")));
        r.push(rown("Topology", parts.join(" × "), if g("threads") > 1 { "SMT like the host: the guest sees hyper-threads" } else { "" }));
    }
    if let Some(c) = cpu {
        let mode = attr(c, "mode");
        let model = child(c, "model").map(text).unwrap_or_default();
        let (v, n) = match mode {
            "host-passthrough" => ("Host passthrough".to_string(), "the guest sees this exact CPU: fastest, but can't move to a different CPU"),
            "host-model" => ("Host model".to_string(), "closest named model with the host's features"),
            "maximum" => ("Maximum".to_string(), "everything the hypervisor can offer"),
            "custom" if !model.is_empty() => (format!("Custom: {model}"), "a named CPU model"),
            _ => ("Hypervisor default".to_string(), ""),
        };
        r.push(rown("CPU model", v, n));
        let feats: Vec<String> = children(c, "feature")
            .map(|f| {
                let n = attr(f, "name");
                match attr(f, "policy") {
                    "disable" | "forbid" => format!("−{n}"),
                    _ => format!("+{n}"),
                }
            })
            .collect();
        if !feats.is_empty() {
            let mut note = Vec::new();
            if feats.iter().any(|f| f == "+invtsc") {
                note.push("invtsc: stable TSC clock (good for games and timing)");
            }
            if feats.iter().any(|f| f == "−svm" || f == "−vmx") {
                note.push("no nested virtualization inside the guest");
            }
            if feats.iter().any(|f| f == "−hypervisor") {
                note.push("hides that it's a VM");
            }
            r.push(rown("CPU features", feats.join(" "), note.join(" · ")));
        }
        if let Some(cache) = child(c, "cache") {
            r.push(row("Cache", format!("{} {}", attr(cache, "mode"), attr(cache, "level")).trim().to_string()));
        }
    }
    // pinning
    if let Some(ct) = child(root, "cputune") {
        let pins: Vec<(usize, Vec<usize>)> = children(ct, "vcpupin").map(|p| (attr(p, "vcpu").parse().unwrap_or(0), parse_cpu_list(attr(p, "cpuset")))).collect();
        if !pins.is_empty() {
            let hcpus: Vec<usize> = pins.iter().flat_map(|p| p.1.clone()).collect();
            let one_to_one = pins.iter().all(|p| p.1.len() == 1);
            let detail = if one_to_one && pins.len() <= 32 {
                pins.iter().map(|(v, h)| format!("{v}→{}", h[0])).collect::<Vec<_>>().join(" ")
            } else {
                String::new()
            };
            let place = which_ccd(&hcpus, host.groups);
            let value = format!("{} vCPU(s) on host CPUs {}{}", pins.len(), cpu_ranges(&hcpus), if place.is_empty() { String::new() } else { format!(" · {place}") });
            r.push(rown("vCPU pinning", value, detail));
        }
        for (tag, label) in [("emulatorpin", "Emulator threads"), ("iothreadpin", "I/O threads")] {
            let sets: Vec<usize> = children(ct, tag).flat_map(|p| parse_cpu_list(attr(p, "cpuset"))).collect();
            if !sets.is_empty() {
                let place = which_ccd(&sets, host.groups);
                r.push(row(label, format!("on host CPUs {}{}", cpu_ranges(&sets), if place.is_empty() { String::new() } else { format!(" · {place}") })));
            }
        }
        let sched: Vec<String> = children(ct, "vcpusched").map(|s| format!("{} {} {}", attr(s, "vcpus"), attr(s, "scheduler"), attr(s, "priority")).trim().to_string()).collect();
        if !sched.is_empty() {
            r.push(row("Real-time scheduling", sched.join(" · ")));
        }
    }
    if let Some(n) = child(root, "iothreads").map(text).filter(|t| t != "0") {
        r.push(row("Dedicated I/O threads", n));
    }
    if let Some(nt) = at(root, &["numatune", "memory"]) {
        r.push(row("NUMA", format!("memory {} on node(s) {}", attr(nt, "mode"), attr(nt, "nodeset"))));
    }
    out.push(Section { title: "Processor".into(), icon: "power-profile-performance-symbolic".into(), rows: r });

    // ---------------------------------------------------------- memory
    let mut r = Vec::new();
    let mem = child(root, "memory").map(mem_bytes).unwrap_or(0);
    let cur = child(root, "currentMemory").map(mem_bytes).unwrap_or(mem);
    r.push(rown("Memory", bytes(mem), if cur < mem { format!("{} given right now (balloon)", bytes(cur)) } else { String::new() }));
    if let Some(m) = child(root, "maxMemory") {
        r.push(rown("Hot-plug limit", bytes(mem_bytes(m)), format!("{} slots", attr(m, "slots"))));
    }
    if let Some(mb) = child(root, "memoryBacking") {
        if let Some(hp) = child(mb, "hugepages") {
            let size = child(hp, "page").map(|p| format!("{} {}", attr(p, "size"), attr(p, "unit"))).unwrap_or_else(|| "default size".into());
            r.push(rown("Huge pages", format!("yes ({})", size.trim()), "reserved on the host at boot: faster, but that RAM is set aside"));
        }
        if child(mb, "locked").is_some() {
            r.push(rown("Locked", "yes", "never swapped out on the host"));
        }
        if child(mb, "nosharepages").is_some() {
            r.push(row("Page sharing", "off (no KSM)"));
        }
        let src = child(mb, "source").map(|s| attr(s, "type")).unwrap_or("");
        let access = child(mb, "access").map(|s| attr(s, "mode")).unwrap_or("");
        if !src.is_empty() || !access.is_empty() {
            let note = if access == "shared" { "shared memory: needed for virtiofs folder sharing" } else { "" };
            r.push(rown("Backing", format!("{} {}", if src.is_empty() { "anonymous" } else { src }, if access.is_empty() { String::new() } else { format!("· {access}") }).trim().to_string(), note));
        }
    }
    let balloon = devs("memballoon").next().map(|b| attr(b, "model").to_string()).unwrap_or_default();
    r.push(rown(
        "Balloon",
        match balloon.as_str() {
            "none" => "off".to_string(),
            "" => "not configured".into(),
            m => format!("{m}"),
        },
        if balloon == "none" { "the guest keeps all its memory; usage stats from inside aren't available" } else { "lets the host take back unused guest memory" },
    ));
    out.push(Section { title: "Memory".into(), icon: "media-flash-symbolic".into(), rows: r });

    // ---------------------------------------------------------- firmware
    let mut r = Vec::new();
    let os_el = child(root, "os");
    let ty = os_el.and_then(|o| child(o, "type"));
    let loader = os_el.and_then(|o| child(o, "loader"));
    let efi = os_el.is_some_and(|o| attr(o, "firmware") == "efi") || loader.is_some_and(|l| text(l).contains("OVMF") || text(l).contains("edk2") || text(l).contains("AAVMF"));
    let fw_feat = |n: &str| os_el.and_then(|o| child(o, "firmware")).and_then(|f| children(f, "feature").find(|x| attr(x, "name") == n)).map(|x| attr(x, "enabled") == "yes");
    let sb = fw_feat("secure-boot").unwrap_or(false) || loader.is_some_and(|l| attr(l, "secure") == "yes");
    r.push(rown("Firmware", if efi { "UEFI" } else { "BIOS (legacy)" }, loader.map(text).unwrap_or_default()));
    if efi {
        let keys = fw_feat("enrolled-keys");
        r.push(rown(
            "Secure Boot",
            if sb { "on" } else { "off" },
            match (sb, keys) {
                (true, Some(false)) => "Microsoft keys not pre-enrolled (fine for Windows 11's check; enrol in the guest if needed)",
                (true, _) => "only signed boot loaders start",
                _ => "",
            },
        ));
        if let Some(n) = os_el.and_then(|o| child(o, "nvram")).map(text).filter(|t| !t.is_empty()) {
            r.push(rown("UEFI variables", n, "the VM's own NVRAM file"));
        }
    }
    if let Some(t) = ty {
        r.push(rown("Machine", attr(t, "machine"), format!("{} · {}", attr(t, "arch"), if attr(t, "machine").contains("q35") { "Q35: PCIe, needed for GPU passthrough" } else if attr(t, "machine").contains("i440") || attr(t, "machine").starts_with("pc-") && !attr(t, "machine").contains("q35") { "i440FX: older PCI chipset" } else { "" })));
    }
    let boots: Vec<String> = os_el.into_iter().flat_map(|o| children(o, "boot")).map(|b| attr(b, "dev").to_string()).collect();
    let per_dev = devices.is_some_and(|d| all_children(d).any(|x| child(x, "boot").is_some()));
    if !boots.is_empty() {
        let words: Vec<&str> = boots.iter().map(|b| match b.as_str() { "hd" => "disk", "cdrom" => "CD/DVD", "network" => "network", "fd" => "floppy", o => o }).collect();
        r.push(row("Boot order", words.join(" → ")));
    } else if per_dev {
        r.push(row("Boot order", "set on each device"));
    }
    if os_el.and_then(|o| child(o, "bootmenu")).is_some_and(|b| attr(b, "enable") == "yes") {
        r.push(row("Boot menu", "shown at start"));
    }
    if let Some(t) = devs("tpm").next() {
        let be = child(t, "backend");
        r.push(rown(
            "TPM",
            format!("{} {}", be.map(|b| attr(b, "version")).unwrap_or(""), attr(t, "model")).trim().to_string(),
            match be.map(|b| attr(b, "type")) {
                Some("emulator") => "software TPM (swtpm): satisfies Windows 11",
                Some("passthrough") => "the host's real TPM",
                _ => "",
            },
        ));
    }
    let feats = child(root, "features");
    if let Some(hv) = feats.and_then(|f| child(f, "hyperv")) {
        let on_list: Vec<String> = all_children(hv)
            .filter(|e| matches!(attr(e, "state"), "on" | ""))
            .map(|e| match e.name.as_str() {
                "spinlocks" if !attr(e, "retries").is_empty() => format!("spinlocks({})", attr(e, "retries")),
                "vendor_id" => format!("vendor_id={}", attr(e, "value")),
                n => n.to_string(),
            })
            .collect();
        if !on_list.is_empty() {
            r.push(rown("Hyper-V enlightenments", on_list.join(" "), format!("{} · make Windows run faster as a guest", if attr(hv, "mode").is_empty() { "custom" } else { attr(hv, "mode") })));
        }
    }
    if on(feats.and_then(|f| at(f, &["kvm", "hidden"]))) {
        r.push(rown("KVM hidden", "yes", "the guest can't see KVM (old NVIDIA drivers needed this)"));
    }
    let mut other = Vec::new();
    for (tag, word) in [("acpi", "ACPI"), ("apic", "APIC"), ("smm", "SMM"), ("pae", "PAE"), ("ioapic", "IOAPIC")] {
        if let Some(f) = feats.and_then(|f| child(f, tag)) {
            if matches!(attr(f, "state"), "on" | "") {
                other.push(word);
            }
        }
    }
    if !other.is_empty() {
        r.push(row("Platform", other.join(" · ")));
    }
    if let Some(clock) = child(root, "clock") {
        let timers: Vec<String> = children(clock, "timer")
            .map(|t| {
                let n = attr(t, "name");
                if attr(t, "present") == "no" { format!("−{n}") } else if !attr(t, "mode").is_empty() { format!("{n}({})", attr(t, "mode")) } else { n.to_string() }
            })
            .collect();
        r.push(rown("Clock", match attr(clock, "offset") { "localtime" => "local time (what Windows expects)", "utc" => "UTC", o => o }, timers.join(" ")));
    }
    out.push(Section { title: "Firmware & platform".into(), icon: "emblem-system-symbolic".into(), rows: r });

    // ---------------------------------------------------------- storage
    let mut r = Vec::new();
    for d in devs("disk") {
        let dev = attr(d, "device");
        let target = child(d, "target").map(|t| (attr(t, "dev").to_string(), attr(t, "bus").to_string())).unwrap_or_default();
        let drv = child(d, "driver");
        let src = child(d, "source").map(|s| {
            for a in ["file", "dev", "name", "volume", "dir"] {
                let v = attr(s, a);
                if !v.is_empty() {
                    return if a == "volume" { format!("{} (pool {})", v, attr(s, "pool")) } else if attr(s, "protocol").is_empty() { v.to_string() } else { format!("{}://{}", attr(s, "protocol"), v) };
                }
            }
            String::new()
        });
        let label = format!(
            "{} · {}{}",
            match dev {
                "cdrom" => "CD/DVD",
                "floppy" => "Floppy",
                "lun" => "LUN",
                _ => "Disk",
            },
            target.0,
            if target.1.is_empty() { String::new() } else { format!(" ({})", target.1) }
        );
        let value = match (&src, dev) {
            (None, "cdrom") | (Some(_), "cdrom") if src.as_deref().unwrap_or("").is_empty() => "empty".to_string(),
            (Some(s), _) if !s.is_empty() => s.clone(),
            _ => "no source".into(),
        };
        let mut note = Vec::new();
        if let Some((_, cap, alloc)) = live.blocks.iter().find(|b| b.0 == target.0) {
            if *cap > 0 {
                note.push(if *alloc > 0 && alloc < cap { format!("{} disk, {} used on the host", bytes(*cap), bytes(*alloc)) } else { format!("{} disk", bytes(*cap)) });
            }
        }
        if let Some(dr) = drv {
            if !attr(dr, "type").is_empty() {
                note.push(attr(dr, "type").to_string());
            }
            match attr(dr, "cache") {
                "" => {}
                "none" => note.push("cache none (direct I/O)".into()),
                c => note.push(format!("cache {c}")),
            }
            if !attr(dr, "io").is_empty() {
                note.push(format!("io {}", attr(dr, "io")));
            }
            if attr(dr, "discard") == "unmap" {
                note.push("TRIM passed through".into());
            }
            if !attr(dr, "iothread").is_empty() {
                note.push(format!("I/O thread {}", attr(dr, "iothread")));
            }
        }
        if child(d, "readonly").is_some() && dev != "cdrom" {
            note.push("read-only".into());
        }
        if child(d, "shareable").is_some() {
            note.push("shareable".into());
        }
        if let Some(b) = child(d, "boot") {
            note.push(format!("boot #{}", attr(b, "order")));
        }
        r.push(rown(&label, value, note.join(" · ")));
    }
    for f in devs("filesystem") {
        let drv = child(f, "driver").map(|d| attr(d, "type")).unwrap_or("9p");
        let src = child(f, "source").map(|s| attr(s, "dir").to_string()).unwrap_or_default();
        let tag = child(f, "target").map(|t| attr(t, "dir").to_string()).unwrap_or_default();
        r.push(rown(&format!("Shared folder · {tag}"), src, format!("{drv}: mount tag \"{tag}\" in the guest{}", if child(f, "readonly").is_some() { " · read-only" } else { "" })));
    }
    if !r.is_empty() {
        out.push(Section { title: "Storage".into(), icon: "drive-harddisk-symbolic".into(), rows: r });
    }

    // ---------------------------------------------------------- network
    let mut r = Vec::new();
    for (i, n) in devs("interface").enumerate() {
        let kind = attr(n, "type");
        let s = child(n, "source");
        let src = match kind {
            "network" => format!("network {}", s.map(|s| attr(s, "network")).unwrap_or("")),
            "bridge" => format!("bridge {}", s.map(|s| attr(s, "bridge")).unwrap_or("")),
            "direct" => format!("macvtap on {} ({})", s.map(|s| attr(s, "dev")).unwrap_or(""), s.map(|s| attr(s, "mode")).unwrap_or("vepa")),
            "user" => "user-mode (NAT inside QEMU)".into(),
            "hostdev" => "SR-IOV / passthrough".into(),
            k => k.to_string(),
        };
        let mac = child(n, "mac").map(|m| attr(m, "address").to_string()).unwrap_or_default();
        let model = child(n, "model").map(|m| attr(m, "type").to_string()).unwrap_or_default();
        let mut note = vec![mac.clone()];
        if !model.is_empty() {
            note.push(if model == "virtio" { "virtio (fast)".into() } else { model.clone() });
        }
        if let Some((_, dev)) = live.nic_dev.iter().find(|(m, _)| m.eq_ignore_ascii_case(&mac)) {
            note.push(format!("host side {dev}"));
        }
        if child(n, "link").is_some_and(|l| attr(l, "state") == "down") {
            note.push("cable unplugged".into());
        }
        if let Some(b) = child(n, "boot") {
            note.push(format!("boot #{}", attr(b, "order")));
        }
        r.push(rown(&format!("NIC {}", i + 1), src, note.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")));
    }
    if !r.is_empty() {
        out.push(Section { title: "Network".into(), icon: "network-transmit-receive-symbolic".into(), rows: r });
    }

    // ---------------------------------------------------------- passthrough
    let mut r = Vec::new();
    for h in devs("hostdev") {
        let managed = attr(h, "managed") == "yes";
        match attr(h, "type") {
            "pci" => {
                let a = at(h, &["source", "address"]);
                let addr = a
                    .map(|a| {
                        let n = |k: &str| u32::from_str_radix(attr(a, k).trim_start_matches("0x"), 16).unwrap_or(0);
                        format!("{:04x}:{:02x}:{:02x}.{:x}", n("domain"), n("bus"), n("slot"), n("function"))
                    })
                    .unwrap_or_default();
                let info = (host.pci)(&addr);
                let name = info.as_ref().map(|i| i.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "PCI device".into());
                let mut note = vec![addr.clone()];
                note.push(if managed { "libvirt detaches it from the host on start".into() } else { "managed='no': you detach it from the host yourself".to_string() });
                if let Some(i) = &info {
                    if !i.driver.is_empty() {
                        note.push(match i.driver.as_str() {
                            "vfio-pci" => "now on vfio-pci (ready for the VM)".to_string(),
                            d if live.state == "running" => format!("host driver {d}"),
                            d => format!("the host is using it now ({d})"),
                        });
                    }
                }
                if child(h, "rom").is_some_and(|r| attr(r, "bar") == "off") {
                    note.push("ROM BAR off".into());
                }
                if let Some(f) = child(h, "rom").map(|r| attr(r, "file")).filter(|f| !f.is_empty()) {
                    note.push(format!("vBIOS {f}"));
                }
                r.push(rown("PCI", name, note.join(" · ")));
            }
            "usb" => {
                let s = child(h, "source");
                let v = s.and_then(|s| child(s, "vendor")).map(usb_id).unwrap_or_default();
                let p = s.and_then(|s| child(s, "product")).map(usb_id).unwrap_or_default();
                let info = (host.usb)(&v, &p);
                let name = info.as_ref().map(|i| i.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "USB device".into());
                let mut note = vec![format!("{v}:{p}")];
                if s.is_some_and(|s| attr(s, "startupPolicy") == "optional") {
                    note.push("optional: the VM starts without it".into());
                }
                if let Some(i) = &info {
                    note.push(if i.present { "plugged in".into() } else { "not plugged in".into() });
                }
                r.push(rown("USB", name, note.join(" · ")));
            }
            "mdev" => r.push(row("Mediated device", at(h, &["source", "address"]).map(|a| attr(a, "uuid").to_string()).unwrap_or_default())),
            k => r.push(row("Host device", k.to_string())),
        }
    }
    for i in devs("input").filter(|i| attr(i, "type") == "evdev") {
        let dev = child(i, "source").map(|s| attr(s, "dev").to_string()).unwrap_or_default();
        let short = dev.rsplit('/').next().unwrap_or(&dev).to_string();
        r.push(rown("Input (evdev)", short, format!("{dev} · press both Ctrl keys to switch between host and VM")));
    }
    if !r.is_empty() {
        out.push(Section { title: "Passthrough".into(), icon: "video-display-symbolic".into(), rows: r });
    }

    // ---------------------------------------------------------- display & devices
    let mut r = Vec::new();
    let graphics: Vec<String> = devs("graphics")
        .map(|g| {
            let mut s = attr(g, "type").to_uppercase();
            if child(g, "gl").is_some_and(|gl| attr(gl, "enable") == "yes") {
                s.push_str(" with OpenGL");
            }
            let port = attr(g, "port");
            if !port.is_empty() && port != "-1" {
                s.push_str(&format!(" on port {port}"));
            }
            s
        })
        .collect();
    r.push(rown("Display", if graphics.is_empty() { "none (headless)".to_string() } else { graphics.join(", ") }, if graphics.is_empty() && devs("hostdev").any(|h| attr(h, "type") == "pci") { "the passed-through GPU drives a real monitor" } else { "" }));
    for v in devs("video") {
        if let Some(m) = child(v, "model") {
            let ty = attr(m, "type");
            let mut note = Vec::new();
            if let Some(acc) = child(m, "acceleration") {
                if attr(acc, "accel3d") == "yes" {
                    note.push("3D acceleration".to_string());
                }
            }
            for (a, w) in [("vram", "VRAM"), ("heads", "screens")] {
                let x = attr(m, a);
                if !x.is_empty() {
                    note.push(if a == "vram" { format!("{w} {}", bytes(x.parse::<u64>().unwrap_or(0) * 1024)) } else { format!("{x} {w}") });
                }
            }
            r.push(rown("Video", if ty == "none" { "none".into() } else { ty.to_string() }, note.join(" · ")));
        }
    }
    let sound: Vec<String> = devs("sound").map(|s| attr(s, "model").to_string()).collect();
    let audio: Vec<String> = devs("audio").map(|a| attr(a, "type").to_string()).collect();
    if !sound.is_empty() || !audio.is_empty() {
        r.push(rown("Sound", if sound.is_empty() { "no sound card".into() } else { sound.join(", ") }, if audio.is_empty() { String::new() } else { format!("audio backend {}", audio.join(", ")) }));
    }
    let inputs: Vec<String> = devs("input").filter(|i| attr(i, "type") != "evdev").map(|i| format!("{} ({})", attr(i, "type"), attr(i, "bus"))).collect();
    if !inputs.is_empty() {
        r.push(row("Input", inputs.join(", ")));
    }
    let chans: Vec<String> = devs("channel")
        .map(|c| match child(c, "target").map(|t| attr(t, "name")).unwrap_or("") {
            "org.qemu.guest_agent.0" => "QEMU guest agent".to_string(),
            "com.redhat.spice.0" => "SPICE agent (clipboard, resize)".into(),
            n => n.to_string(),
        })
        .collect();
    r.push(rown("Agent channels", if chans.is_empty() { "none".into() } else { chans.join(", ") }, if chans.iter().any(|c| c.starts_with("QEMU")) { "" } else { "no guest agent: no clean shutdown via agent, no IPs from inside" }));
    for s in devs("shmem") {
        let name = attr(s, "name");
        let size = child(s, "size").map(mem_bytes).unwrap_or(0);
        r.push(rown("Shared memory", name, format!("{}{}", bytes(size), if name.contains("looking-glass") { " · Looking Glass frame buffer" } else { "" })));
    }
    if let Some(w) = devs("watchdog").next() {
        r.push(row("Watchdog", format!("{} → {}", attr(w, "model"), attr(w, "action"))));
    }
    if let Some(rng) = devs("rng").next() {
        r.push(row("Random numbers", format!("{} from {}", attr(rng, "model"), child(rng, "backend").map(text).unwrap_or_default())));
    }
    let redir = devs("redirdev").count();
    if redir > 0 {
        r.push(rown("USB redirection", format!("{redir} slot(s)"), "plug USB sticks into the VM from the viewer"));
    }
    let serial = devs("serial").count() + devs("console").count();
    if serial > 0 {
        r.push(row("Serial console", "yes"));
    }
    let mut ctl: Vec<(String, usize)> = Vec::new();
    for c in devs("controller") {
        let k = match (attr(c, "type"), attr(c, "model")) {
            ("pci", "pcie-root-port") => "PCIe root port".to_string(),
            ("pci", _) => continue,
            ("usb", m) => format!("USB {}", if m.contains("xhci") { "3 (xHCI)" } else { m }),
            (t, _) => t.to_string(),
        };
        match ctl.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1 += 1,
            None => ctl.push((k, 1)),
        }
    }
    if !ctl.is_empty() {
        r.push(row("Controllers", ctl.iter().map(|(k, n)| if *n > 1 { format!("{n}× {k}") } else { k.clone() }).collect::<Vec<_>>().join(" · ")));
    }
    let pm = child(root, "pm");
    if let Some(pm) = pm {
        let s3 = child(pm, "suspend-to-mem").map(|e| attr(e, "enabled") == "yes");
        let s4 = child(pm, "suspend-to-disk").map(|e| attr(e, "enabled") == "yes");
        r.push(row("Guest sleep", format!("suspend {} · hibernate {}", yn(s3), yn(s4))));
    }
    out.push(Section { title: "Display & devices".into(), icon: "preferences-desktop-display-symbolic".into(), rows: r });

    out
}

fn yn(v: Option<bool>) -> &'static str {
    match v {
        Some(true) => "on",
        Some(false) => "off",
        None => "default",
    }
}

fn or_default<'a>(s: &'a str, d: &'a str) -> &'a str {
    if s.is_empty() { d } else { s }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups() -> Vec<CoreGroup> {
        vec![
            CoreGroup { cpus: parse_cpu_list("0-7,16-23"), l3_kib: 98304, tag: "3D V-Cache" },
            CoreGroup { cpus: parse_cpu_list("8-15,24-31"), l3_kib: 32768, tag: "higher clocks" },
        ]
    }

    #[test]
    fn ranges_and_ccds() {
        assert_eq!(cpu_ranges(&[0, 1, 2, 16, 17, 5]), "0-2,5,16-17");
        let g = groups();
        assert_eq!(which_ccd(&parse_cpu_list("0-7,16-23"), &g), "all on CCD 0 · 3D V-Cache");
        assert_eq!(which_ccd(&[7, 8], &g), "spread over CCD 0 · 3D V-Cache and CCD 1 · higher clocks");
        assert_eq!(reason_words("shut off", "Shutdown"), "shut down from inside");
    }

    const XML: &str = r#"<domain type='kvm'>
  <name>gpu</name><uuid>607405ac-1497-4459-b880-3438d2ae73d7</uuid>
  <metadata><libosinfo:libosinfo xmlns:libosinfo="http://libosinfo.org/xmlns/libvirt/domain/1.0"><libosinfo:os id="http://microsoft.com/win/11"/></libosinfo:libosinfo></metadata>
  <memory unit='KiB'>50331648</memory><currentMemory unit='KiB'>50331648</currentMemory>
  <memoryBacking><source type='memfd'/><access mode='shared'/></memoryBacking>
  <vcpu placement='static'>4</vcpu><iothreads>1</iothreads>
  <cputune><vcpupin vcpu='0' cpuset='0'/><vcpupin vcpu='1' cpuset='16'/><vcpupin vcpu='2' cpuset='1'/><vcpupin vcpu='3' cpuset='17'/>
    <emulatorpin cpuset='8-15,24-31'/><iothreadpin iothread='1' cpuset='8-15,24-31'/></cputune>
  <os firmware='efi'><type arch='x86_64' machine='pc-q35-11.0'>hvm</type>
    <firmware><feature enabled='no' name='enrolled-keys'/><feature enabled='yes' name='secure-boot'/></firmware>
    <loader readonly='yes' secure='yes' type='pflash'>/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd</loader><boot dev='hd'/></os>
  <features><acpi/><apic/><hyperv mode='custom'><relaxed state='on'/><spinlocks state='on' retries='8191'/><vpindex state='on'/></hyperv><smm state='on'/></features>
  <cpu mode='host-passthrough'><topology sockets='1' dies='1' clusters='1' cores='2' threads='2'/><feature policy='require' name='invtsc'/><feature policy='disable' name='svm'/></cpu>
  <clock offset='localtime'><timer name='hpet' present='no'/><timer name='tsc' present='yes' mode='native'/></clock>
  <devices><emulator>/usr/bin/qemu-system-x86_64</emulator>
    <disk type='file' device='disk'><driver name='qemu' type='qcow2' cache='none' io='native' discard='unmap' iothread='1'/><source file='/vm/win11.qcow2'/><target dev='vda' bus='virtio'/></disk>
    <disk type='file' device='cdrom'><target dev='sda' bus='sata'/><readonly/></disk>
    <filesystem type='mount'><driver type='virtiofs'/><source dir='/srv/share'/><target dir='hostshare'/></filesystem>
    <interface type='network'><mac address='52:54:00:4c:2f:05'/><source network='default'/><model type='virtio'/></interface>
    <tpm model='tpm-crb'><backend type='emulator' version='2.0'/></tpm>
    <video><model type='none'/></video>
    <hostdev mode='subsystem' type='pci' managed='no'><source><address domain='0x0000' bus='0x01' slot='0x00' function='0x0'/></source><rom bar='off'/></hostdev>
    <hostdev mode='subsystem' type='usb' managed='yes'><source startupPolicy='optional'><vendor id='0x054c'/><product id='0x0d5e'/></source></hostdev>
    <memballoon model='none'/>
  </devices></domain>"#;

    fn find<'a>(s: &'a [Section], title: &str, label: &str) -> &'a Row {
        s.iter().find(|x| x.title == title).unwrap_or_else(|| panic!("no section {title}")).rows.iter().find(|r| r.label == label).unwrap_or_else(|| panic!("no row {label} in {title}"))
    }

    #[test]
    fn report_explains_a_passthrough_vm() {
        let root = Element::parse(XML.as_bytes()).unwrap();
        let g = groups();
        let pci = |a: &str| (a == "0000:01:00.0").then(|| DevInfo { name: "GeForce RTX 5080".into(), driver: "nvidia".into(), present: true });
        let usb = |v: &str, p: &str| (v == "054c" && p == "0d5e").then(|| DevInfo { name: "DualSense Edge".into(), driver: String::new(), present: false });
        let live = Live { state: "shut off".into(), reason: "Shutdown".into(), blocks: vec![("vda".into(), 120 << 30, 43 << 30)], ..Default::default() };
        let s = report(&root, &live, &HostCtx { groups: &g, pci: &pci, usb: &usb });
        assert_eq!(find(&s, "Identity", "Last change").value, "shut down from inside");
        assert_eq!(find(&s, "Identity", "Guest OS").value, "win 11");
        assert!(find(&s, "Processor", "vCPU pinning").value.contains("all on CCD 0 · 3D V-Cache"));
        assert!(find(&s, "Processor", "Emulator threads").value.contains("CCD 1"));
        assert!(find(&s, "Processor", "CPU features").note.contains("invtsc"));
        assert_eq!(find(&s, "Memory", "Memory").value, "48.0 GiB");
        assert!(find(&s, "Memory", "Backing").note.contains("virtiofs"));
        assert_eq!(find(&s, "Firmware & platform", "Secure Boot").value, "on");
        assert!(find(&s, "Firmware & platform", "TPM").note.contains("Windows 11"));
        assert!(find(&s, "Firmware & platform", "Hyper-V enlightenments").value.contains("spinlocks(8191)"));
        let disk = find(&s, "Storage", "Disk · vda (virtio)");
        assert!(disk.note.contains("120 GiB disk"), "{}", disk.note);
        assert!(disk.note.contains("TRIM"));
        assert_eq!(find(&s, "Storage", "CD/DVD · sda (sata)").value, "empty");
        assert_eq!(find(&s, "Storage", "Shared folder · hostshare").value, "/srv/share");
        let gpu = find(&s, "Passthrough", "PCI");
        assert_eq!(gpu.value, "GeForce RTX 5080");
        assert!(gpu.note.contains("host is using it now (nvidia)"), "{}", gpu.note);
        let pad = find(&s, "Passthrough", "USB");
        assert!(pad.note.contains("not plugged in") && pad.note.contains("optional"));
        assert!(find(&s, "Display & devices", "Display").note.contains("real monitor"));
    }

    /// Feeds the user's real domain XML when present (see domxml real_xml).
    #[test]
    #[ignore]
    fn real_xml_report() {
        let Ok(dir) = std::env::var("VIRSHADMIN_REAL_XML") else { return };
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let root = Element::parse(std::fs::read(e.path()).unwrap().as_slice()).unwrap();
            let g = groups();
            let pci = |_: &str| None;
            let usb = |_: &str, _: &str| None;
            let s = report(&root, &Live::default(), &HostCtx { groups: &g, pci: &pci, usb: &usb });
            println!("===== {}", e.path().display());
            for sec in s {
                println!("--- {}", sec.title);
                for r in sec.rows {
                    println!("{:<24} {}{}", r.label, r.value, if r.note.is_empty() { String::new() } else { format!("   [{}]", r.note) });
                }
            }
        }
    }
}
