//! Domain XML <-> plain Rust structs.
//!
//! The GUI never edits XML text directly: it reads a `VmConfig` out of the
//! domain's inactive XML, the user edits fields, and `apply()` writes only the
//! touched elements back into the original tree. Everything we don't model
//! (features, clock, channels, custom bits) survives untouched.

use anyhow::{Context, Result, anyhow, bail};
use xmltree::{Element, EmitterConfig, XMLNode};

// ---------------------------------------------------------------- tree helpers

fn child<'a>(e: &'a Element, name: &str) -> Option<&'a Element> {
    e.get_child(name)
}

fn child_mut_or_create<'a>(e: &'a mut Element, name: &str) -> &'a mut Element {
    if e.get_child(name).is_none() {
        e.children.push(XMLNode::Element(Element::new(name)));
    }
    e.get_mut_child(name).unwrap()
}

fn children<'a>(e: &'a Element, name: &'a str) -> impl Iterator<Item = &'a Element> + 'a {
    e.children
        .iter()
        .filter_map(|n| n.as_element())
        .filter(move |c| c.name == name)
}

fn text(e: &Element) -> String {
    e.get_text().map(|t| t.trim().to_string()).unwrap_or_default()
}

fn attr<'a>(e: &'a Element, k: &str) -> &'a str {
    e.attributes.get(k).map(|s| s.as_str()).unwrap_or("")
}

fn set_text(e: &mut Element, v: impl Into<String>) {
    e.children.retain(|n| !matches!(n, XMLNode::Text(_)));
    e.children.insert(0, XMLNode::Text(v.into()));
}

fn set_attr(e: &mut Element, k: &str, v: impl Into<String>) {
    e.attributes.insert(k.to_string(), v.into());
}

fn to_kib(value: &str, unit: &str) -> u64 {
    let v: u64 = value.trim().parse().unwrap_or(0);
    match unit {
        "" | "k" | "K" | "KiB" => v,
        "b" | "bytes" => v / 1024,
        "KB" => v * 1000 / 1024,
        "M" | "MiB" => v * 1024,
        "MB" => v * 1_000_000 / 1024,
        "G" | "GiB" => v * 1024 * 1024,
        "GB" => v * 1_000_000_000 / 1024,
        "T" | "TiB" => v * 1024 * 1024 * 1024,
        _ => v,
    }
}

pub fn parse(xml: &str) -> Result<Element> {
    Element::parse(xml.as_bytes()).context("parsing domain XML")
}

pub fn to_string(e: &Element) -> String {
    let mut out = Vec::new();
    let cfg = EmitterConfig::new()
        .perform_indent(true)
        .indent_string("  ")
        .write_document_declaration(false);
    e.write_with_config(&mut out, cfg).expect("xml write");
    String::from_utf8(out).unwrap_or_default()
}

// ---------------------------------------------------------------- model

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    /// disk | cdrom | floppy | lun
    pub device: String,
    /// file | block | network | volume
    pub kind: String,
    pub source: String,
    pub target: String,
    pub bus: String,
    pub format: String,
    pub readonly: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nic {
    /// network | bridge | direct | user
    pub kind: String,
    pub source: String,
    pub model: String,
    pub mac: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostDev {
    /// pci | usb
    pub kind: String,
    /// "0000:01:00.0" for PCI, "vendor:product" for USB
    pub address: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VmConfig {
    pub name: String,
    pub title: String,
    pub description: String,
    pub memory_mib: u64,
    pub vcpus: u32,
    /// 1 or 2; >1 writes an explicit topology
    pub threads: u32,
    /// host-passthrough | host-model | maximum | custom | "" (hypervisor default)
    pub cpu_mode: String,
    pub machine: String,
    pub arch: String,
    pub uefi: bool,
    pub secure_boot: bool,
    /// e.g. ["hd", "cdrom"]; empty when devices carry their own <boot order>
    pub boot_order: Vec<String>,
    pub per_device_boot: bool,
    pub boot_menu: bool,
    /// spice | vnc | none
    pub graphics: String,
    /// virtio | qxl | vga | bochs | ramfb | none
    pub video: String,
    pub disks: Vec<Disk>,
    pub nics: Vec<Nic>,
    pub hostdevs: Vec<HostDev>,
    pub filesystems: Vec<SharedFolder>,
    pub has_tpm: bool,
}

/// A host folder shared with the guest (`<filesystem>`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SharedFolder {
    pub source: String,
    /// mount tag the guest uses
    pub tag: String,
    /// virtiofs | 9p (path) | …
    pub driver: String,
    pub readonly: bool,
}

pub fn read(root: &Element) -> VmConfig {
    let mut c = VmConfig {
        name: child(root, "name").map(text).unwrap_or_default(),
        title: child(root, "title").map(text).unwrap_or_default(),
        description: child(root, "description").map(text).unwrap_or_default(),
        threads: 1,
        ..Default::default()
    };
    if let Some(m) = child(root, "memory") {
        c.memory_mib = to_kib(&text(m), attr(m, "unit")) / 1024;
    }
    if let Some(v) = child(root, "vcpu") {
        c.vcpus = text(v).parse().unwrap_or(1);
    }
    if let Some(cpu) = child(root, "cpu") {
        c.cpu_mode = attr(cpu, "mode").to_string();
        if let Some(t) = child(cpu, "topology") {
            c.threads = attr(t, "threads").parse().unwrap_or(1).max(1);
        }
    }
    if let Some(os) = child(root, "os") {
        if let Some(t) = child(os, "type") {
            c.machine = attr(t, "machine").to_string();
            c.arch = attr(t, "arch").to_string();
        }
        let loader = child(os, "loader");
        c.uefi = attr(os, "firmware") == "efi"
            || loader.is_some_and(|l| {
                let p = text(l).to_lowercase();
                attr(l, "type") == "pflash" || p.contains("ovmf") || p.contains("edk2")
            });
        c.secure_boot = loader.is_some_and(|l| attr(l, "secure") == "yes")
            || child(os, "firmware").is_some_and(|f| {
                children(f, "feature")
                    .any(|x| attr(x, "name") == "secure-boot" && attr(x, "enabled") == "yes")
            });
        c.boot_order = children(os, "boot").map(|b| attr(b, "dev").to_string()).collect();
        c.boot_menu = child(os, "bootmenu").is_some_and(|b| attr(b, "enable") == "yes");
    }
    if let Some(dev) = child(root, "devices") {
        for d in children(dev, "disk") {
            let src = child(d, "source");
            let source = src
                .map(|s| {
                    for k in ["file", "dev", "name", "volume"] {
                        let v = attr(s, k);
                        if !v.is_empty() {
                            return if k == "volume" {
                                format!("{}/{}", attr(s, "pool"), v)
                            } else {
                                v.to_string()
                            };
                        }
                    }
                    String::new()
                })
                .unwrap_or_default();
            c.per_device_boot |= child(d, "boot").is_some();
            c.disks.push(Disk {
                device: attr(d, "device").to_string(),
                kind: attr(d, "type").to_string(),
                source,
                target: child(d, "target").map(|t| attr(t, "dev").to_string()).unwrap_or_default(),
                bus: child(d, "target").map(|t| attr(t, "bus").to_string()).unwrap_or_default(),
                format: child(d, "driver").map(|t| attr(t, "type").to_string()).unwrap_or_default(),
                readonly: child(d, "readonly").is_some(),
            });
        }
        for n in children(dev, "interface") {
            c.per_device_boot |= child(n, "boot").is_some();
            let src = child(n, "source");
            let source = src
                .map(|s| {
                    ["network", "bridge", "dev"]
                        .iter()
                        .map(|k| attr(s, k))
                        .find(|v| !v.is_empty())
                        .unwrap_or("")
                        .to_string()
                })
                .unwrap_or_default();
            c.nics.push(Nic {
                kind: attr(n, "type").to_string(),
                source,
                model: child(n, "model").map(|m| attr(m, "type").to_string()).unwrap_or_default(),
                mac: child(n, "mac").map(|m| attr(m, "address").to_string()).unwrap_or_default(),
            });
        }
        for h in children(dev, "hostdev") {
            let kind = attr(h, "type").to_string();
            let address = child(h, "source")
                .map(|s| {
                    if kind == "pci" {
                        child(s, "address")
                            .map(|a| {
                                let hx = |k: &str| attr(a, k).trim_start_matches("0x").to_string();
                                format!("{:0>4}:{:0>2}:{:0>2}.{}", hx("domain"), hx("bus"), hx("slot"), hx("function"))
                            })
                            .unwrap_or_default()
                    } else {
                        let v = child(s, "vendor").map(|x| attr(x, "id").trim_start_matches("0x").to_string());
                        let p = child(s, "product").map(|x| attr(x, "id").trim_start_matches("0x").to_string());
                        format!("{}:{}", v.unwrap_or_default(), p.unwrap_or_default())
                    }
                })
                .unwrap_or_default();
            c.hostdevs.push(HostDev { kind, address });
        }
        c.graphics = child(dev, "graphics").map(|g| attr(g, "type").to_string()).unwrap_or_else(|| "none".into());
        c.video = child(dev, "video")
            .and_then(|v| child(v, "model"))
            .map(|m| attr(m, "type").to_string())
            .unwrap_or_else(|| "none".into());
        c.has_tpm = child(dev, "tpm").is_some();
        for f in children(dev, "filesystem") {
            c.filesystems.push(SharedFolder {
                source: child(f, "source").map(|s| attr(s, "dir").to_string()).unwrap_or_default(),
                tag: child(f, "target").map(|t| attr(t, "dir").to_string()).unwrap_or_default(),
                driver: child(f, "driver").map(|d| attr(d, "type").to_string()).filter(|d| !d.is_empty()).unwrap_or_else(|| "9p".into()),
                readonly: child(f, "readonly").is_some(),
            });
        }
    }
    c
}

/// Write the scalar settings of `c` back into the tree. Devices are edited
/// through the dedicated functions below so their unknown sub-elements survive.
pub fn apply(root: &mut Element, c: &VmConfig) -> Result<()> {
    if c.vcpus == 0 {
        bail!("A VM needs at least one vCPU");
    }
    if c.threads > 1 && c.vcpus % c.threads != 0 {
        bail!("vCPUs ({}) must be a multiple of threads per core ({})", c.vcpus, c.threads);
    }
    if c.memory_mib < 64 {
        bail!("Memory must be at least 64 MiB");
    }

    set_text(child_mut_or_create(root, "name"), c.name.clone());
    for (tag, val) in [("title", &c.title), ("description", &c.description)] {
        if val.is_empty() {
            root.take_child(tag);
        } else {
            set_text(child_mut_or_create(root, tag), val.clone());
        }
    }

    let kib = (c.memory_mib * 1024).to_string();
    for tag in ["memory", "currentMemory"] {
        let m = child_mut_or_create(root, tag);
        set_attr(m, "unit", "KiB");
        set_text(m, kib.clone());
    }
    let v = child_mut_or_create(root, "vcpu");
    set_text(v, c.vcpus.to_string());

    // CPU model + topology
    if c.cpu_mode.is_empty() && c.threads <= 1 {
        if let Some(cpu) = root.get_mut_child("cpu") {
            cpu.attributes.shift_remove("mode");
            cpu.attributes.shift_remove("check");
            cpu.take_child("topology");
        }
    } else {
        let cpu = child_mut_or_create(root, "cpu");
        if !c.cpu_mode.is_empty() {
            let old = cpu.attributes.get("mode").cloned().unwrap_or_default();
            set_attr(cpu, "mode", c.cpu_mode.clone());
            if old != c.cpu_mode {
                // model/feature children only make sense for the mode they came with
                if c.cpu_mode != "custom" {
                    cpu.take_child("model");
                }
                cpu.attributes.shift_remove("match");
                if c.cpu_mode == "host-passthrough" {
                    set_attr(cpu, "check", "none");
                    set_attr(cpu, "migratable", "on");
                }
            }
        }
        if c.threads > 1 || cpu.get_child("topology").is_some() {
            let t = child_mut_or_create(cpu, "topology");
            let threads = c.threads.max(1);
            set_attr(t, "sockets", "1");
            set_attr(t, "dies", "1");
            set_attr(t, "cores", (c.vcpus / threads).to_string());
            set_attr(t, "threads", threads.to_string());
        }
    }

    // Boot
    let os = child_mut_or_create(root, "os");
    os.children
        .retain(|n| !n.as_element().is_some_and(|e| e.name == "boot" || e.name == "bootmenu"));
    if !c.per_device_boot {
        for dev in &c.boot_order {
            let mut b = Element::new("boot");
            set_attr(&mut b, "dev", dev.clone());
            os.children.push(XMLNode::Element(b));
        }
    }
    if c.boot_menu {
        let mut b = Element::new("bootmenu");
        set_attr(&mut b, "enable", "yes");
        os.children.push(XMLNode::Element(b));
    }

    // Graphics + video
    let devices = child_mut_or_create(root, "devices");
    let cur_g = devices.get_child("graphics").map(|g| attr(g, "type").to_string()).unwrap_or_else(|| "none".into());
    if cur_g != c.graphics {
        while devices.take_child("graphics").is_some() {}
        if c.graphics != "none" {
            let mut g = Element::new("graphics");
            set_attr(&mut g, "type", c.graphics.clone());
            if c.graphics == "vnc" {
                set_attr(&mut g, "port", "-1");
            }
            set_attr(&mut g, "autoport", "yes");
            let mut l = Element::new("listen");
            set_attr(&mut l, "type", "address");
            g.children.push(XMLNode::Element(l));
            if c.graphics == "spice" {
                let mut gl = Element::new("image");
                set_attr(&mut gl, "compression", "off");
                g.children.push(XMLNode::Element(gl));
            }
            devices.children.push(XMLNode::Element(g));
        }
    }
    let cur_v = devices
        .get_child("video")
        .and_then(|v| v.get_child("model"))
        .map(|m| attr(m, "type").to_string())
        .unwrap_or_else(|| "none".into());
    if cur_v != c.video {
        let mut model = Element::new("model");
        set_attr(&mut model, "type", c.video.clone());
        if c.video == "virtio" || c.video == "vga" || c.video == "qxl" {
            set_attr(&mut model, "heads", "1");
            set_attr(&mut model, "primary", "yes");
        }
        let v = child_mut_or_create(devices, "video");
        v.take_child("model");
        v.children.insert(0, XMLNode::Element(model));
    }
    Ok(())
}

// ---------------------------------------------------------------- devices

fn devices_mut(root: &mut Element) -> &mut Element {
    child_mut_or_create(root, "devices")
}

/// Remove the `index`-th `<tag>` element under `<devices>`.
pub fn remove_device(root: &mut Element, tag: &str, index: usize) -> Result<()> {
    let devs = devices_mut(root);
    let pos = devs
        .children
        .iter()
        .enumerate()
        .filter(|(_, n)| n.as_element().is_some_and(|e| e.name == tag))
        .nth(index)
        .map(|(i, _)| i)
        .ok_or_else(|| anyhow!("no {tag} #{index}"))?;
    devs.children.remove(pos);
    Ok(())
}

fn push_device(root: &mut Element, xml: &str) -> Result<()> {
    let el = Element::parse(xml.as_bytes()).context("device XML")?;
    devices_mut(root).children.push(XMLNode::Element(el));
    Ok(())
}

/// Point disk `target` (vda…) at another image file of format `fmt`.
pub fn set_disk_file(root: &mut Element, target: &str, path: &str, fmt: &str) -> Result<()> {
    let devs = devices_mut(root);
    let disk = devs
        .children
        .iter_mut()
        .filter_map(|n| n.as_mut_element())
        .filter(|e| e.name == "disk")
        .find(|e| child(e, "target").and_then(|t| t.attributes.get("dev")).is_some_and(|d| d == target))
        .ok_or_else(|| anyhow!("no disk {target}"))?;
    match disk.attributes.get("type").map(String::as_str) {
        Some("file") => {}
        // from a storage pool: the new file is given by its path instead
        Some("volume") => {
            disk.attributes.insert("type".into(), "file".into());
            let src = child_mut_or_create(disk, "source");
            for a in ["pool", "volume", "mode"] {
                src.attributes.shift_remove(a);
            }
        }
        _ => bail!("{target} isn't an image file"),
    }
    child_mut_or_create(disk, "source").attributes.insert("file".into(), path.into());
    let drv = child_mut_or_create(disk, "driver");
    drv.attributes.entry("name".into()).or_insert_with(|| "qemu".into());
    drv.attributes.insert("type".into(), fmt.into());
    Ok(())
}

/// Pick the next free target name for a bus, e.g. vda -> vdb.
pub fn next_target(cfg: &VmConfig, bus: &str) -> String {
    let prefix = match bus {
        "virtio" => "vd",
        "ide" => "hd",
        "fdc" => "fd",
        _ => "sd", // sata, scsi, usb
    };
    for ch in b'a'..=b'z' {
        let name = format!("{prefix}{}", ch as char);
        if !cfg.disks.iter().any(|d| d.target == name) {
            return name;
        }
    }
    format!("{prefix}z")
}

pub fn disk_xml(d: &Disk) -> String {
    let (kind, src) = if d.source.starts_with("/dev/") {
        ("block", format!("<source dev='{}'/>", esc(&d.source)))
    } else if d.source.is_empty() {
        ("file", String::new())
    } else {
        ("file", format!("<source file='{}'/>", esc(&d.source)))
    };
    let format = if d.format.is_empty() {
        if d.device == "cdrom" { "raw" } else { "qcow2" }
    } else {
        &d.format
    };
    let ro = if d.device == "cdrom" || d.readonly { "<readonly/>" } else { "" };
    let discard = if d.device == "disk" { " discard='unmap'" } else { "" };
    format!(
        "<disk type='{kind}' device='{}'><driver name='qemu' type='{format}'{discard}/>{src}<target dev='{}' bus='{}'/>{ro}</disk>",
        esc(&d.device),
        esc(&d.target),
        esc(&d.bus)
    )
}

pub fn add_disk(root: &mut Element, d: &Disk) -> Result<()> {
    push_device(root, &disk_xml(d))
}

/// Swap (or eject, with an empty path) the media of a CD-ROM by its target.
pub fn set_cdrom_media(root: &mut Element, target: &str, path: &str) -> Result<()> {
    let devs = devices_mut(root);
    let disk = devs
        .children
        .iter_mut()
        .filter_map(|n| n.as_mut_element())
        .find(|e| e.name == "disk" && e.get_child("target").is_some_and(|t| attr(t, "dev") == target))
        .ok_or_else(|| anyhow!("no drive {target}"))?;
    disk.take_child("source");
    if !path.is_empty() {
        let mut s = Element::new("source");
        set_attr(&mut s, "file", path);
        let at = disk.children.iter().position(|n| n.as_element().is_some_and(|e| e.name == "target")).unwrap_or(0);
        disk.children.insert(at, XMLNode::Element(s));
    }
    Ok(())
}

/// The serialized `<disk>` element with the given target, for live device updates.
pub fn disk_element_xml(root: &Element, target: &str) -> Option<String> {
    let devs = root.get_child("devices")?;
    let disk = children(devs, "disk").find(|e| e.get_child("target").is_some_and(|t| attr(t, "dev") == target))?;
    Some(to_string(disk))
}

pub fn nic_xml(n: &Nic) -> String {
    let src = match n.kind.as_str() {
        "network" => format!("<source network='{}'/>", esc(&n.source)),
        "bridge" => format!("<source bridge='{}'/>", esc(&n.source)),
        "direct" => format!("<source dev='{}' mode='bridge'/>", esc(&n.source)),
        _ => String::new(),
    };
    let mac = if n.mac.is_empty() { String::new() } else { format!("<mac address='{}'/>", esc(&n.mac)) };
    let model = if n.model.is_empty() { "virtio" } else { &n.model };
    format!("<interface type='{}'>{mac}{src}<model type='{}'/></interface>", esc(&n.kind), esc(model))
}

pub fn add_nic(root: &mut Element, n: &Nic) -> Result<()> {
    push_device(root, &nic_xml(n))
}

/// "52:54:00:ab:cd:ef" (any case) is a valid unicast MAC.
pub fn valid_mac(mac: &str) -> bool {
    let parts: Vec<&str> = mac.split(':').collect();
    parts.len() == 6
        && parts.iter().all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
        && u8::from_str_radix(parts[0], 16).is_ok_and(|b| b & 1 == 0)
}

/// A random MAC in QEMU's 52:54:00 range.
pub fn random_mac() -> String {
    let mut seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1) ^ (std::process::id() as u64) << 32;
    let mut next = || {
        // xorshift: plenty for a MAC
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed & 0xff) as u8
    };
    format!("52:54:00:{:02x}:{:02x}:{:02x}", next(), next(), next())
}

/// Change NIC #index: model, source (for network/bridge NICs) and MAC
/// (empty MAC = let libvirt pick one). Everything else in it stays.
pub fn set_nic(root: &mut Element, index: usize, model: &str, source: Option<&str>, mac: &str) -> Result<()> {
    if !mac.is_empty() && !valid_mac(mac) {
        bail!("“{mac}” isn't a MAC address (like 52:54:00:12:34:56)");
    }
    let devs = devices_mut(root);
    let nic = devs
        .children
        .iter_mut()
        .filter_map(|n| n.as_mut_element())
        .filter(|e| e.name == "interface")
        .nth(index)
        .ok_or_else(|| anyhow!("no network interface #{index}"))?;
    if !model.is_empty() {
        child_mut_or_create(nic, "model").attributes.insert("type".into(), model.into());
    }
    if let Some(src) = source.filter(|s| !s.is_empty()) {
        let key = match nic.attributes.get("type").map(|s| s.as_str()) {
            Some("network") => "network",
            Some("bridge") => "bridge",
            _ => bail!("only virtual network and bridge cards can be moved"),
        };
        child_mut_or_create(nic, "source").attributes.insert(key.into(), src.into());
    }
    if mac.is_empty() {
        nic.children.retain(|n| n.as_element().is_none_or(|e| e.name != "mac"));
    } else {
        child_mut_or_create(nic, "mac").attributes.insert("address".into(), mac.to_lowercase());
    }
    Ok(())
}

/// A mount tag the guest can use: letters, digits, - and _.
pub fn tag_for(path: &str) -> String {
    let base = path.trim_end_matches('/').rsplit('/').next().unwrap_or("share");
    let t: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(36).collect();
    if t.trim_matches('_').is_empty() { "share".into() } else { t }
}

/// Share a host folder with the guest over virtiofs. virtiofs needs the
/// guest's RAM shared with the host, so <memoryBacking> gets
/// <access mode='shared'/> (and a memfd source unless huge pages are used).
pub fn add_shared_folder(root: &mut Element, dir: &str, tag: &str, readonly: bool) -> Result<()> {
    if !dir.starts_with('/') {
        bail!("the host folder must be a full path like /home/you/Share");
    }
    if tag.is_empty() || !tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        bail!("the mount tag can only use letters, digits, - and _");
    }
    if let Some(devs) = root.get_child("devices") {
        if children(devs, "filesystem").any(|f| child(f, "target").is_some_and(|t| attr(t, "dir") == tag)) {
            bail!("this VM already has a shared folder tagged “{tag}”");
        }
    }
    {
        let mb = child_mut_or_create(root, "memoryBacking");
        let hugepages = mb.get_child("hugepages").is_some();
        if !hugepages && mb.get_child("source").is_none() {
            child_mut_or_create(mb, "source").attributes.insert("type".into(), "memfd".into());
        }
        child_mut_or_create(mb, "access").attributes.insert("mode".into(), "shared".into());
    }
    let ro = if readonly { "<readonly/>" } else { "" };
    push_device(
        root,
        &format!("<filesystem type='mount' accessmode='passthrough'><driver type='virtiofs'/><source dir='{}'/><target dir='{}'/>{ro}</filesystem>", esc(dir), esc(tag)),
    )
}

/// PCI passthrough of a host device given as "0000:01:00.0".
pub fn add_pci_hostdev(root: &mut Element, addr: &str) -> Result<()> {
    let (dom, rest) = addr.split_once(':').ok_or_else(|| anyhow!("bad PCI address {addr}"))?;
    let (bus, rest) = rest.split_once(':').ok_or_else(|| anyhow!("bad PCI address {addr}"))?;
    let (slot, func) = rest.split_once('.').ok_or_else(|| anyhow!("bad PCI address {addr}"))?;
    push_device(
        root,
        &format!(
            "<hostdev mode='subsystem' type='pci' managed='yes'><source><address domain='0x{dom}' bus='0x{bus}' slot='0x{slot}' function='0x{func}'/></source></hostdev>"
        ),
    )
}

/// Pass a host USB device through by vendor:product. `startupPolicy=optional`
/// lets the VM start when it's unplugged. When two identical devices are
/// plugged in, `at` (bus, device) picks one (that number changes on replug).
pub fn add_usb_hostdev(root: &mut Element, vendor: &str, product: &str, at: Option<(u32, u32)>) -> Result<()> {
    let ok = |s: &str| s.len() == 4 && s.chars().all(|c| c.is_ascii_hexdigit());
    if !ok(vendor) || !ok(product) {
        bail!("bad USB id {vendor}:{product}");
    }
    let addr = at.map(|(b, d)| format!("<address bus='{b}' device='{d}'/>")).unwrap_or_default();
    push_device(
        root,
        &format!("<hostdev mode='subsystem' type='usb' managed='yes'><source startupPolicy='optional'><vendor id='0x{vendor}'/><product id='0x{product}'/>{addr}</source></hostdev>"),
    )
}

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\'', "&apos;").replace('"', "&quot;")
}

// ---------------------------------------------------------------- new VM

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OsKind {
    Linux,
    Windows,
    Other,
}

#[derive(Clone, Debug)]
pub struct NewVm {
    pub name: String,
    pub os: OsKind,
    pub memory_mib: u64,
    pub vcpus: u32,
    pub uefi: bool,
    pub tpm: bool,
    pub disk_path: Option<String>,
    pub disk_format: String,
    pub iso: Option<String>,
    pub nic: Option<Nic>,
    /// "kvm", "qemu", "test" ...
    pub domain_type: String,
}

/// Why libvirt would refuse a snapshot of a VM with these disks, if it would.
/// The snapshot lives inside the disk images, so every disk the VM can write
/// to has to be qcow2; CDs and read-only disks are left out of it.
pub fn no_snapshot(disks: &[Disk]) -> Option<String> {
    let bad: Vec<String> = disks
        .iter()
        .filter(|d| d.device != "cdrom" && !d.readonly && !d.source.is_empty() && d.format != "qcow2")
        .map(|d| format!("disk {} is {}", d.target, if d.format.is_empty() { "raw" } else { &d.format }))
        .collect();
    (!bad.is_empty()).then(|| format!("{}, and a snapshot needs every writable disk to be qcow2", bad.join(", ")))
}

pub fn new_vm_xml(v: &NewVm) -> String {
    let win = v.os == OsKind::Windows;
    let bus = if win { "sata" } else { "virtio" };
    let mut devs = String::new();
    let mut cfg = VmConfig::default();

    if let Some(p) = &v.disk_path {
        let d = Disk {
            device: "disk".into(),
            source: p.clone(),
            target: next_target(&cfg, bus),
            bus: bus.into(),
            format: v.disk_format.clone(),
            ..Default::default()
        };
        devs += &disk_xml(&d);
        cfg.disks.push(d);
    }
    if let Some(iso) = &v.iso {
        let d = Disk {
            device: "cdrom".into(),
            source: iso.clone(),
            target: next_target(&cfg, "sata"),
            bus: "sata".into(),
            format: "raw".into(),
            readonly: true,
            ..Default::default()
        };
        devs += &disk_xml(&d);
    }
    if let Some(n) = &v.nic {
        let mut n = n.clone();
        if n.model.is_empty() {
            n.model = if win { "e1000e".into() } else { "virtio".into() };
        }
        devs += &nic_xml(&n);
    }
    let kvm = v.domain_type == "kvm" || v.domain_type == "qemu";
    if kvm {
        devs += "<controller type='usb' model='qemu-xhci' ports='15'/>";
        devs += "<input type='tablet' bus='usb'/>";
        devs += "<graphics type='spice' autoport='yes'><listen type='address'/><image compression='off'/></graphics>";
        devs += "<channel type='spicevmc'><target type='virtio' name='com.redhat.spice.0'/></channel>";
        devs += "<channel type='unix'><target type='virtio' name='org.qemu.guest_agent.0'/></channel>";
        devs += "<video><model type='virtio' heads='1' primary='yes'/></video>";
        devs += "<sound model='ich9'/>";
        devs += "<memballoon model='virtio'/>";
        devs += "<rng model='virtio'><backend model='random'>/dev/urandom</backend></rng>";
        if v.tpm {
            devs += "<tpm model='tpm-crb'><backend type='emulator' version='2.0'/></tpm>";
        }
    }
    let firmware = if v.uefi { " firmware='efi'" } else { "" };
    let machine = if kvm { " machine='q35'" } else { "" };
    let cpu = if kvm { "<cpu mode='host-passthrough' check='none' migratable='on'/>" } else { "" };
    let features = if !kvm {
        ""
    } else if win {
        "<features><acpi/><apic/><hyperv mode='custom'><relaxed state='on'/><vapic state='on'/><spinlocks state='on' retries='8191'/><vpindex state='on'/><runtime state='on'/><synic state='on'/><stimer state='on'/><frequencies state='on'/><tlbflush state='on'/><ipi state='on'/></hyperv><vmport state='off'/></features>"
    } else {
        "<features><acpi/><apic/><vmport state='off'/></features>"
    };
    let clock = if win {
        "<clock offset='localtime'><timer name='rtc' tickpolicy='catchup'/><timer name='pit' tickpolicy='delay'/><timer name='hpet' present='no'/><timer name='hypervclock' present='yes'/></clock>"
    } else {
        "<clock offset='utc'><timer name='rtc' tickpolicy='catchup'/><timer name='pit' tickpolicy='delay'/><timer name='hpet' present='no'/></clock>"
    };
    let boot = if v.iso.is_some() { "<boot dev='cdrom'/><boot dev='hd'/>" } else { "<boot dev='hd'/>" };
    let kib = v.memory_mib * 1024;
    let xml = format!(
        "<domain type='{dt}'><name>{name}</name><memory unit='KiB'>{kib}</memory><currentMemory unit='KiB'>{kib}</currentMemory><vcpu placement='static'>{vc}</vcpu><os{firmware}><type arch='x86_64'{machine}>hvm</type>{boot}</os>{features}{cpu}{clock}<on_poweroff>destroy</on_poweroff><on_reboot>restart</on_reboot><on_crash>destroy</on_crash><devices>{devs}</devices></domain>",
        dt = esc(&v.domain_type),
        name = esc(&v.name),
        vc = v.vcpus,
    );
    // pretty-print through the tree so the XML tab looks sane
    parse(&xml).map(|e| to_string(&e)).unwrap_or(xml)
}

#[cfg(test)]
mod tests {
    #[test]
    fn snapshots_need_qcow2() {
        let d = |device: &str, target: &str, source: &str, format: &str, readonly: bool| Disk { device: device.into(), target: target.into(), source: source.into(), format: format.into(), readonly, ..Default::default() };
        let vda = d("disk", "vda", "/a.qcow2", "qcow2", false);
        let ok = [vda.clone(), d("cdrom", "sda", "/x.iso", "raw", true), d("cdrom", "sdc", "/y.iso", "raw", false), d("disk", "vdb", "/b.img", "raw", true), d("floppy", "fda", "", "raw", false)];
        assert_eq!(no_snapshot(&ok), None);
        let why = no_snapshot(&[vda.clone(), d("disk", "sdb", "/dev/sdx", "raw", false), d("floppy", "fda", "/f.img", "", false)]).unwrap();
        assert!(why.starts_with("disk sdb is raw, disk fda is raw, and"), "{why}");
        assert!(no_snapshot(&[d("disk", "vda", "/a.vmdk", "vmdk", false)]).unwrap().contains("vda is vmdk"));
    }

    #[test]
    fn disk_file_moves() {
        let mut r = Element::parse("<domain><devices><disk type='file' device='disk'><driver name='qemu' type='qcow2'/><source file='/a.qcow2'/><target dev='vdb' bus='virtio'/></disk></devices></domain>".as_bytes()).unwrap();
        set_disk_file(&mut r, "vdb", "/a.raw", "raw").unwrap();
        let x = to_string(&r);
        assert!(x.contains("file=\"/a.raw\"") && x.contains("type=\"raw\""), "{x}");
        assert!(set_disk_file(&mut r, "vdz", "/b", "raw").is_err());

        // a disk from a storage pool becomes a plain file
        let mut r = Element::parse("<domain><devices><disk type='volume' device='disk'><driver name='qemu' type='qcow2' cache='none'/><source pool='p' volume='a.qcow2'/><target dev='vda' bus='virtio'/></disk></devices></domain>".as_bytes()).unwrap();
        set_disk_file(&mut r, "vda", "/p/a.raw", "raw").unwrap();
        let d = &read(&r).disks[0];
        assert_eq!((d.kind.as_str(), d.source.as_str(), d.format.as_str()), ("file", "/p/a.raw", "raw"));
        let x = to_string(&r);
        assert!(!x.contains("pool=") && !x.contains("volume") && x.contains("cache=\"none\""), "{x}");
    }

    #[test]
    fn nic_edit_and_shared_folder() {
        let mut root = parse("<domain type='kvm'><name>x</name><devices><interface type='network'><mac address='52:54:00:aa:bb:cc'/><source network='default'/><model type='e1000e'/><boot order='2'/></interface></devices></domain>").unwrap();
        set_nic(&mut root, 0, "virtio", Some("lan"), "52:54:00:11:22:33").unwrap();
        let n = &read(&root).nics[0];
        assert_eq!((n.model.as_str(), n.source.as_str(), n.mac.as_str()), ("virtio", "lan", "52:54:00:11:22:33"));
        assert!(to_string(&root).contains("order"), "boot order kept");
        assert!(set_nic(&mut root, 0, "virtio", None, "01:00:00:00:00:00").is_err(), "multicast MAC");
        assert!(set_nic(&mut root, 0, "virtio", None, "nope").is_err());
        set_nic(&mut root, 0, "virtio", None, "").unwrap();
        assert!(read(&root).nics[0].mac.is_empty());
        assert!(valid_mac(&random_mac()));

        assert_eq!(tag_for("/home/me/My Share/"), "My_Share");
        add_shared_folder(&mut root, "/home/me/Share", "Share", true).unwrap();
        assert!(add_shared_folder(&mut root, "/srv", "Share", false).is_err(), "duplicate tag");
        assert!(add_shared_folder(&mut root, "rel/path", "x", false).is_err());
        let c = read(&root);
        assert_eq!(c.filesystems, vec![SharedFolder { source: "/home/me/Share".into(), tag: "Share".into(), driver: "virtiofs".into(), readonly: true }]);
        let x = to_string(&root);
        assert!(x.contains("memfd") && x.contains("shared"), "{x}");
    }

    #[test]
    fn usb_hostdev_xml() {
        let mut root = parse("<domain type='kvm'><name>x</name><devices/></domain>").unwrap();
        add_usb_hostdev(&mut root, "046d", "0ab5", None).unwrap();
        add_usb_hostdev(&mut root, "054c", "0ce6", Some((8, 6))).unwrap();
        assert!(add_usb_hostdev(&mut root, "zz", "0ab5", None).is_err());
        let c = read(&root);
        assert_eq!(c.hostdevs.len(), 2);
        assert_eq!((c.hostdevs[0].kind.as_str(), c.hostdevs[0].address.as_str()), ("usb", "046d:0ab5"));
        let x = to_string(&root);
        assert!(x.contains("startupPolicy=\"optional\"") || x.contains("startupPolicy='optional'"), "{x}");
        assert!(x.contains("bus=\"8\"") || x.contains("bus='8'"));
    }

    use super::*;

    const XML: &str = r#"<domain type='kvm'>
  <name>win11</name>
  <memory unit='GiB'>16</memory>
  <currentMemory unit='KiB'>16777216</currentMemory>
  <vcpu placement='static'>8</vcpu>
  <os firmware='efi'><type arch='x86_64' machine='pc-q35-9.0'>hvm</type><boot dev='hd'/></os>
  <cpu mode='host-passthrough'><topology sockets='1' dies='1' cores='4' threads='2'/></cpu>
  <devices>
    <disk type='file' device='disk'><driver name='qemu' type='qcow2'/><source file='/var/lib/libvirt/images/win11.qcow2'/><target dev='sda' bus='sata'/></disk>
    <disk type='file' device='cdrom'><driver name='qemu' type='raw'/><target dev='sdb' bus='sata'/><readonly/></disk>
    <interface type='network'><mac address='52:54:00:aa:bb:cc'/><source network='default'/><model type='e1000e'/></interface>
    <hostdev mode='subsystem' type='pci' managed='yes'><source><address domain='0x0000' bus='0x01' slot='0x00' function='0x0'/></source></hostdev>
    <graphics type='spice' autoport='yes'/>
    <video><model type='qxl' ram='65536' vram='65536'/></video>
    <custom-thing keep='me'/>
  </devices>
</domain>"#;

    #[test]
    fn roundtrip() {
        let mut root = parse(XML).unwrap();
        let mut c = read(&root);
        assert_eq!(c.memory_mib, 16384);
        assert_eq!(c.vcpus, 8);
        assert_eq!(c.threads, 2);
        assert!(c.uefi);
        assert_eq!(c.disks.len(), 2);
        assert_eq!(c.disks[1].source, "");
        assert_eq!(c.nics[0].source, "default");
        assert_eq!(c.hostdevs[0].address, "0000:01:00.0");
        assert_eq!(c.video, "qxl");

        c.vcpus = 12;
        c.memory_mib = 8192;
        c.video = "virtio".into();
        c.graphics = "vnc".into();
        c.boot_order = vec!["cdrom".into(), "hd".into()];
        apply(&mut root, &c).unwrap();
        set_cdrom_media(&mut root, "sdb", "/iso/win.iso").unwrap();
        remove_device(&mut root, "hostdev", 0).unwrap();
        let out = to_string(&root);
        let c2 = read(&parse(&out).unwrap());
        assert_eq!(c2.vcpus, 12);
        assert_eq!(c2.memory_mib, 8192);
        assert_eq!(c2.video, "virtio");
        assert_eq!(c2.graphics, "vnc");
        assert_eq!(c2.boot_order, vec!["cdrom", "hd"]);
        assert_eq!(c2.disks[1].source, "/iso/win.iso");
        assert!(c2.hostdevs.is_empty());
        assert!(out.contains("cores=\"6\""), "{out}");
        assert!(out.contains("custom-thing"));
    }

    #[test]
    fn rejects_bad_topology() {
        let mut root = parse(XML).unwrap();
        let mut c = read(&root);
        c.vcpus = 7;
        assert!(apply(&mut root, &c).is_err());
    }

    #[test]
    fn new_vm() {
        let xml = new_vm_xml(&NewVm {
            name: "deb".into(),
            os: OsKind::Linux,
            memory_mib: 4096,
            vcpus: 4,
            uefi: true,
            tpm: false,
            disk_path: Some("/img/deb.qcow2".into()),
            disk_format: "qcow2".into(),
            iso: Some("/iso/deb.iso".into()),
            nic: Some(Nic { kind: "network".into(), source: "default".into(), ..Default::default() }),
            domain_type: "kvm".into(),
        });
        let c = read(&parse(&xml).unwrap());
        assert_eq!(c.disks[0].target, "vda");
        assert_eq!(c.disks[1].device, "cdrom");
        assert_eq!(c.boot_order, vec!["cdrom", "hd"]);
        assert!(c.uefi);
    }
}

/// Real-world check: `VIRSHADMIN_REAL_XML=/dir cargo test real_xml -- --ignored --nocapture`
/// reads every *.xml there (e.g. from `virsh dumpxml --inactive --security-info`)
/// and makes sure an unchanged Apply leaves the domain exactly as it was.
#[cfg(test)]
mod real_xml {
    use super::*;

    fn canon(e: &Element) -> String {
        // compare structure, not whitespace
        let mut out = String::new();
        fn walk(e: &Element, depth: usize, out: &mut String) {
            let mut attrs: Vec<_> = e.attributes.iter().collect();
            attrs.sort();
            out.push_str(&format!("{}<{} {:?}>", "  ".repeat(depth), e.name, attrs));
            if let Some(t) = e.get_text() {
                let t = t.trim();
                if !t.is_empty() {
                    out.push_str(t);
                }
            }
            out.push('\n');
            for c in e.children.iter().filter_map(|c| c.as_element()) {
                walk(c, depth + 1, out);
            }
        }
        walk(e, 0, &mut out);
        out
    }

    #[test]
    #[ignore]
    fn real_xml_unchanged_apply() {
        let Ok(dir) = std::env::var("VIRSHADMIN_REAL_XML") else { return };
        let mut n = 0;
        for f in std::fs::read_dir(dir).unwrap().flatten() {
            if f.path().extension().is_none_or(|x| x != "xml") {
                continue;
            }
            let xml = std::fs::read_to_string(f.path()).unwrap();
            let orig = parse(&xml).unwrap();
            let c = read(&orig);
            println!(
                "{}: {} vCPU ({} thr), {} MiB, cpu={}, uefi={} sb={}, boot={:?} per_dev={}, gfx={}, video={}, tpm={}, disks={:?}, nics={}, hostdevs={:?}",
                c.name, c.vcpus, c.threads, c.memory_mib, c.cpu_mode, c.uefi, c.secure_boot, c.boot_order, c.per_device_boot,
                c.graphics, c.video, c.has_tpm,
                c.disks.iter().map(|d| format!("{} {} {}", d.device, d.target, d.bus)).collect::<Vec<_>>(),
                c.nics.len(),
                c.hostdevs.iter().map(|h| format!("{} {}", h.kind, h.address)).collect::<Vec<_>>(),
            );
            let mut edited = orig.clone();
            apply(&mut edited, &c).unwrap();
            let (a, b) = (canon(&orig), canon(&edited));
            if a != b {
                for (i, (x, y)) in a.lines().zip(b.lines()).enumerate() {
                    if x != y {
                        println!("  first difference at line {i}:\n  before: {x}\n  after:  {y}");
                        break;
                    }
                }
                println!("  lines before {} / after {}", a.lines().count(), b.lines().count());
            }
            assert_eq!(a, b, "{}: unchanged Apply changed the XML", c.name);
            n += 1;
        }
        println!("{n} domains round-tripped unchanged");
    }
}
