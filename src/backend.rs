//! Thin, blocking wrapper over libvirt. Every call here runs on a worker
//! thread (see `ui::spawn`), never on the GTK main loop.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow, bail};
use virt::connect::Connect;
use virt::domain::{Domain, DomainState};
use virt::enumutil::Enum;
use virt::storage_pool::StoragePool;
use virt::storage_vol::StorageVol;
use virt::sys;

use crate::domxml;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmState {
    Running,
    Paused,
    Off,
    Crashed,
    Suspended,
    ShuttingDown,
    Other,
}

impl VmState {
    pub fn label(self) -> &'static str {
        match self {
            VmState::Running => "Running",
            VmState::Paused => "Paused",
            VmState::Off => "Shut off",
            VmState::Crashed => "Crashed",
            VmState::Suspended => "Suspended",
            VmState::ShuttingDown => "Shutting down",
            VmState::Other => "Unknown",
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            VmState::Running => "state-running",
            VmState::Paused | VmState::Suspended | VmState::ShuttingDown => "state-paused",
            VmState::Crashed => "state-crashed",
            _ => "state-off",
        }
    }
    pub fn is_active(self) -> bool {
        !matches!(self, VmState::Off | VmState::Crashed)
    }
}

#[derive(Clone, Debug)]
pub struct VmSummary {
    pub name: String,
    pub title: String,
    pub state: VmState,
    pub vcpus: u32,
    pub mem_kib: u64,
    pub max_mem_kib: u64,
    pub cpu_time_ns: u64,
    pub autostart: bool,
    /// CPU use (0-100) when the server says it directly (Proxmox)
    pub cpu_now: Option<f64>,
    /// shown before the state in the list, e.g. "VM 100"
    pub badge: String,
}

/// What the disk tools open for a disk.
#[derive(Clone, Debug, PartialEq)]
pub struct DiskImage {
    pub path: String,
    /// an image file, not a host block device
    pub file: bool,
}

/// A VM's hard disks by target: what to open, or why there's nothing to.
pub type DiskImages = HashMap<String, std::result::Result<DiskImage, String>>;

#[derive(Clone, Debug, Default)]
pub struct HostInfo {
    pub hostname: String,
    pub uri: String,
    pub cpu_model: String,
    pub cpus: u32,
    pub mem_kib: u64,
    pub free_kib: u64,
    pub driver: String,
    pub lib_version: String,
}

#[derive(Clone, Debug)]
pub struct PoolInfo {
    pub name: String,
    pub active: bool,
    pub path: String,
    pub available: u64,
}

/// Where a new disk image goes.
#[derive(Clone, Debug)]
pub enum Place {
    Pool(String),
    Folder(String),
}

#[derive(Clone, Debug)]
pub struct NetInfo {
    pub name: String,
    pub active: bool,
    pub bridge: String,
}

#[derive(Clone, Debug)]
pub struct SnapInfo {
    pub name: String,
    pub description: String,
    pub created: i64,
    pub state: String,
    pub current: bool,
}

#[derive(Clone, Debug)]
pub struct PciDev {
    pub address: String,
    pub description: String,
    pub iommu_group: String,
}

/// A libvirt network's IPv4 DHCP setup: where fixed IPs can go.
#[derive(Clone, Debug, PartialEq)]
pub struct NetDhcp {
    pub name: String,
    pub active: bool,
    /// the host's address on it (the gateway), e.g. 192.168.122.1
    pub gateway: std::net::Ipv4Addr,
    pub prefix: u8,
    /// handed out dynamically
    pub range: Option<(std::net::Ipv4Addr, std::net::Ipv4Addr)>,
    /// fixed IPs: (mac, ip, name)
    pub hosts: Vec<(String, String, String)>,
}

impl NetDhcp {
    pub fn subnet(&self) -> String {
        let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix as u32) };
        format!("{}/{}", std::net::Ipv4Addr::from(u32::from(self.gateway) & mask), self.prefix)
    }

    pub fn fixed_ip(&self, mac: &str) -> Option<&str> {
        self.hosts.iter().find(|h| h.0.eq_ignore_ascii_case(mac)).map(|h| h.1.as_str())
    }

    /// Is `ip` usable as a fixed address for `mac` on this network?
    pub fn check(&self, ip: &str, mac: &str) -> Result<std::net::Ipv4Addr> {
        let a: std::net::Ipv4Addr = ip.trim().parse().map_err(|_| anyhow!("“{ip}” isn't an IPv4 address"))?;
        let mask = if self.prefix == 0 { 0 } else { u32::MAX << (32 - self.prefix as u32) };
        let (n, g) = (u32::from(a), u32::from(self.gateway));
        if n & mask != g & mask {
            bail!("{a} isn't in this network ({})", self.subnet());
        }
        if n == g {
            bail!("{a} is the host's own address on this network");
        }
        if n & !mask == 0 || n & !mask == !mask {
            bail!("{a} is the network or broadcast address");
        }
        if let Some(h) = self.hosts.iter().find(|h| h.1 == a.to_string() && !h.0.eq_ignore_ascii_case(mac)) {
            bail!("{a} is already reserved for {}", h.0);
        }
        Ok(a)
    }
}

pub fn parse_net_dhcp(xml: &str) -> Option<NetDhcp> {
    let root = domxml::parse(xml).ok()?;
    let name = root.get_child("name").and_then(|n| n.get_text()).map(|t| t.trim().to_string()).unwrap_or_default();
    for ip in root.children.iter().filter_map(|n| n.as_element()).filter(|e| e.name == "ip") {
        let at = |k: &str| ip.attributes.get(k).map(|s| s.as_str()).unwrap_or("");
        if !matches!(at("family"), "" | "ipv4") {
            continue;
        }
        let Ok(gateway) = at("address").parse::<std::net::Ipv4Addr>() else { continue };
        let prefix = match (at("prefix").parse::<u8>(), at("netmask").parse::<std::net::Ipv4Addr>()) {
            (Ok(p), _) => p,
            (_, Ok(m)) => u32::from(m).count_ones() as u8,
            _ => 24,
        };
        let dhcp = ip.get_child("dhcp");
        let range = dhcp.and_then(|d| d.get_child("range")).and_then(|r| {
            let a = |k: &str| r.attributes.get(k).and_then(|v| v.parse().ok());
            Some((a("start")?, a("end")?))
        });
        let hosts = dhcp
            .into_iter()
            .flat_map(|d| d.children.iter().filter_map(|n| n.as_element()).filter(|e| e.name == "host"))
            .map(|h| {
                let g = |k: &str| h.attributes.get(k).cloned().unwrap_or_default();
                (g("mac").to_lowercase(), g("ip"), g("name"))
            })
            .collect();
        return Some(NetDhcp { name, active: false, gateway, prefix, range, hosts });
    }
    None
}

/// A USB device plugged into the host (what lsusb lists).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsbDev {
    /// "054c", "0d5e" (lowercase hex, no 0x)
    pub vendor: String,
    pub product: String,
    pub name: String,
    pub bus: u32,
    pub device: u32,
    /// link speed, e.g. "480 Mb/s" (sysfs only)
    pub speed: String,
}

/// One libvirt node device XML (capability usb_device) -> UsbDev. Hubs and
/// the Linux Foundation root hubs are left out: they can't be passed through.
pub fn parse_usb_nodedev(xml: &str) -> Option<UsbDev> {
    let root = domxml::parse(xml).ok()?;
    let cap = root.get_child("capability")?;
    if cap.attributes.get("type").map(|s| s.as_str()) != Some("usb_device") {
        return None;
    }
    let num = |k: &str| cap.get_child(k).and_then(|c| c.get_text()).and_then(|t| t.trim().parse::<u32>().ok()).unwrap_or(0);
    let id = |k: &str| cap.get_child(k).and_then(|c| c.attributes.get("id")).map(|s| s.trim_start_matches("0x").to_lowercase()).unwrap_or_default();
    let txt = |k: &str| cap.get_child(k).and_then(|c| c.get_text()).map(|t| t.trim().to_string()).unwrap_or_default();
    let vendor = id("vendor");
    if vendor == "1d6b" || vendor.is_empty() {
        return None;
    }
    let (vn, pn) = (txt("vendor"), txt("product"));
    let name = if pn.to_lowercase().contains(&vn.to_lowercase()) || vn.is_empty() { pn } else { format!("{vn} {pn}") };
    Some(UsbDev { vendor, product: id("product"), name: name.trim().to_string(), bus: num("bus"), device: num("device"), speed: String::new() })
}

/// USB devices from this PC's sysfs (when libvirt can't list them).
pub fn local_usb_devices() -> Vec<UsbDev> {
    let rd = |d: &std::path::Path, f: &str| std::fs::read_to_string(d.join(f)).ok().map(|s| s.trim().to_string());
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/sys/bus/usb/devices") else { return out };
    for e in dir.flatten() {
        let d = e.path();
        let (Some(vendor), Some(product)) = (rd(&d, "idVendor"), rd(&d, "idProduct")) else { continue };
        // skip hubs (class 09) and root hubs
        if vendor == "1d6b" || rd(&d, "bDeviceClass").as_deref() == Some("09") {
            continue;
        }
        let name = crate::hostdev::usb_info(&vendor, &product).map(|i| i.name).filter(|n| !n.is_empty()).unwrap_or_else(|| "USB device".into());
        let speed = rd(&d, "speed").map(|s| format!("{s} Mb/s")).unwrap_or_default();
        let n = |f: &str| rd(&d, f).and_then(|v| v.parse().ok()).unwrap_or(0);
        out.push(UsbDev { vendor, product, name, bus: n("busnum"), device: n("devnum"), speed });
    }
    out
}

#[derive(Clone, Copy, Debug)]
pub enum Action {
    Start,
    Shutdown,
    Reboot,
    ForceOff,
    Reset,
    Pause,
    Resume,
}

pub struct Backend {
    pub conn: Connect,
    pub uri: String,
}

fn e(err: virt::error::Error) -> anyhow::Error {
    anyhow!("{}", err.message())
}

fn version_str(v: u32) -> String {
    format!("{}.{}.{}", v / 1_000_000, (v / 1000) % 1000, v % 1000)
}

impl Backend {
    pub fn open(uri: &str) -> Result<Self> {
        if crate::pve::is_pve(uri) {
            bail!("{uri} is a Proxmox connection: those work in the desktop window only (not in the web UI yet)");
        }
        let conn = Connect::open(Some(uri)).map_err(e).with_context(|| format!("connecting to {uri}"))?;
        // keep remote (ssh/tcp) connections from silently dying
        let _ = conn.set_keep_alive(5, 3);
        Ok(Backend { conn, uri: uri.to_string() })
    }

    /// Domain type to use for new VMs ("kvm" for QEMU, "test" for the test driver...).
    pub fn domain_type(&self) -> String {
        match self.conn.driver_type().unwrap_or_default().to_lowercase().as_str() {
            "qemu" => "kvm".into(),
            other => other.to_string(),
        }
    }

    pub fn host(&self) -> Result<HostInfo> {
        let ni = self.conn.node_info().map_err(e)?;
        Ok(HostInfo {
            hostname: self.conn.hostname().unwrap_or_default(),
            uri: self.uri.clone(),
            cpu_model: ni.model,
            cpus: ni.cpus,
            mem_kib: ni.memory,
            free_kib: self.conn.free_memory().unwrap_or(0) / 1024,
            driver: self.conn.driver_type().unwrap_or_default(),
            lib_version: self.conn.lib_version().map(version_str).unwrap_or_default(),
        })
    }

    /// Everything for the Info tab. Slow-ish (several libvirt calls): run on a worker.
    pub fn host_report(&self) -> Result<Vec<crate::hostinfo::Section>> {
        use crate::hostinfo::{self, Raw};
        let ni = self.conn.node_info().map_err(e)?;
        let caps = self.conn.capabilities().unwrap_or_default();
        let driver = self.conn.driver_type().unwrap_or_default();
        let virttype = if driver.eq_ignore_ascii_case("qemu") { Some("kvm") } else { None };
        let page_sizes: Vec<u32> = domxml::parse(&caps)
            .ok()
            .and_then(|c| c.get_child("host").and_then(|h| h.get_child("cpu")).cloned())
            .map(|cpu| {
                cpu.children
                    .iter()
                    .filter_map(|c| c.as_element())
                    .filter(|c| c.name == "pages")
                    .filter_map(|p| p.attributes.get("size").and_then(|s| s.parse().ok()))
                    .collect()
            })
            .unwrap_or_default();
        let free_pages = if page_sizes.is_empty() {
            Vec::new()
        } else {
            self.conn
                .free_pages(&page_sizes, 0, 1, 0)
                .map(|v| page_sizes.iter().copied().zip(v).collect())
                .unwrap_or_default()
        };
        let local = hostinfo::is_local_uri(&self.uri);
        let raw = Raw {
            uri: self.uri.clone(),
            hostname: self.conn.hostname().unwrap_or_default(),
            lib_version: self.conn.lib_version().map(version_str).unwrap_or_default(),
            hyp_version: self.conn.hyp_version().map(hostinfo::version).unwrap_or_default(),
            node_model: ni.model,
            node_cpus: ni.cpus,
            node_mhz: ni.mhz,
            node_mem_kib: ni.memory,
            free_bytes: self.conn.free_memory().unwrap_or(0),
            max_vcpus: self.conn.max_vcpus(virttype).unwrap_or(0),
            caps,
            sysinfo: self.conn.sys_info(0).unwrap_or_default(),
            // q35: the machine type for UEFI/Secure Boot VMs (the default i440fx reports no Secure Boot)
            domcaps: self
                .conn
                .domain_capabilities(None, None, virttype.map(|_| "q35"), virttype, 0)
                .or_else(|_| self.conn.domain_capabilities(None, None, None, virttype, 0))
                .unwrap_or_default(),
            free_pages,
            pools: self.pools().unwrap_or_default().into_iter().map(|p| (p.name, p.active, p.available, p.path)).collect(),
            networks: self.networks().unwrap_or_default().into_iter().map(|n| (n.name, n.active, n.bridge)).collect(),
            pci_names: if local {
                self.pci_devices().unwrap_or_default().into_iter().map(|d| (d.address, d.description)).collect()
            } else {
                Vec::new()
            },
            local: local.then(hostinfo::read_local),
            driver,
        };
        Ok(hostinfo::report(&raw))
    }

    pub fn list_vms(&self) -> Result<Vec<VmSummary>> {
        let mut out = Vec::new();
        for d in self.conn.list_all_domains(0).map_err(e)? {
            let info = d.info().map_err(e)?;
            let state = match d.state().map(|s| s.0).unwrap_or(info.state) {
                Enum::Known(DomainState::Running) | Enum::Known(DomainState::Blocked) => VmState::Running,
                Enum::Known(DomainState::Paused) => VmState::Paused,
                Enum::Known(DomainState::Shutoff) => VmState::Off,
                Enum::Known(DomainState::Shutdown) => VmState::ShuttingDown,
                Enum::Known(DomainState::Crashed) => VmState::Crashed,
                Enum::Known(DomainState::PMSuspended) => VmState::Suspended,
                _ => VmState::Other,
            };
            out.push(VmSummary {
                name: d.name().map_err(e)?,
                title: d.metadata(sys::VIR_DOMAIN_METADATA_TITLE as i32, None, 0).unwrap_or_default(),
                state,
                vcpus: info.nr_virt_cpu,
                mem_kib: info.memory,
                max_mem_kib: info.max_mem,
                cpu_time_ns: info.cpu_time,
                autostart: d.autostart().unwrap_or(false),
                cpu_now: None,
                badge: String::new(),
            });
        }
        out.sort_by_key(|v| v.name.to_lowercase());
        Ok(out)
    }

    fn dom(&self, name: &str) -> Result<Domain> {
        self.conn.lookup_domain_by_name(name).map_err(e)
    }

    pub fn action(&self, name: &str, a: Action) -> Result<()> {
        let d = self.dom(name)?;
        match a {
            Action::Start => d.create().map_err(e),
            Action::Shutdown => d.shutdown().map_err(e),
            Action::Reboot => d.reboot(0).map_err(e),
            Action::ForceOff => d.destroy().map_err(e),
            Action::Reset => d.reset().map(|_| ()).map_err(e),
            Action::Pause => d.suspend().map(|_| ()).map_err(e),
            Action::Resume => d.resume().map(|_| ()).map_err(e),
        }
    }

    /// Persistent (inactive) config — what edits are made against.
    pub fn xml(&self, name: &str) -> Result<String> {
        self.dom(name)?
            .xml_desc(sys::VIR_DOMAIN_XML_INACTIVE | sys::VIR_DOMAIN_XML_SECURE)
            .map_err(e)
    }

    /// Define new config. If the name changed, libvirt's rename is used first.
    pub fn define(&self, old_name: &str, xml: &str) -> Result<()> {
        let root = domxml::parse(xml)?;
        let new_name = domxml::read(&root).name;
        if !old_name.is_empty() && new_name != old_name {
            let d = self.dom(old_name)?;
            if d.is_active().unwrap_or(false) {
                bail!("Shut the VM down before renaming it");
            }
            d.rename(&new_name, 0).map_err(e)?;
        }
        self.conn.define_domain_xml(xml).map_err(e)?;
        Ok(())
    }

    pub fn set_autostart(&self, name: &str, on: bool) -> Result<()> {
        self.dom(name)?.set_autostart(on).map_err(e)?;
        Ok(())
    }

    /// Is the connection still usable? libvirt only notices a closed socket when
    /// it is used, so ask the daemon something small instead of trusting is_alive.
    pub fn alive(&self) -> bool {
        self.conn.is_alive().unwrap_or(false) && self.conn.lib_version().is_ok()
    }

    /// The storage volume behind a disk, given as a path or as pool + volume.
    fn disk_volume(&self, disk: &domxml::Disk) -> Option<StorageVol> {
        if disk.kind == "volume" {
            let (pool, vol) = disk.source.split_once('/')?;
            return self.conn.lookup_storage_pool_by_name(pool).ok()?.lookup_storage_vol_by_name(vol).ok();
        }
        self.conn.lookup_storage_vol_by_path(&disk.source).ok()
    }

    /// Where a disk's image is; its source as written when no pool knows it.
    fn disk_path(&self, disk: &domxml::Disk) -> String {
        self.disk_volume(disk).and_then(|v| v.path().ok()).unwrap_or_else(|| disk.source.clone())
    }

    /// The file or host device the disk tools open for a disk: the disk's own path, or
    /// where its storage pool keeps it. The error says why there's nothing to open.
    pub fn disk_image(&self, disk: &domxml::Disk) -> Result<DiskImage> {
        if disk.source.is_empty() {
            bail!("No image: this disk is empty");
        }
        match disk.kind.as_str() {
            "file" | "block" => return Ok(DiskImage { path: disk.source.clone(), file: disk.kind == "file" }),
            "volume" => {}
            _ => bail!("Disk tools work on image files, host disks and storage pools (not network disks)"),
        }
        let (pool, vol) = disk.source.split_once('/').ok_or_else(|| anyhow!("Bad volume {}", disk.source))?;
        let p = self.conn.lookup_storage_pool_by_name(pool).map_err(|_| anyhow!("There's no storage pool named {pool}"))?;
        if !p.is_active().map_err(e)? {
            bail!("The storage pool {pool} is off. Start it (virsh pool-start {pool}), then open this VM again");
        }
        let v = p.lookup_storage_vol_by_name(vol).map_err(|_| anyhow!("{vol} isn't in the storage pool {pool}. If the file is new, run virsh pool-refresh {pool}"))?;
        let file = match v.info().map_err(e)?.kind {
            sys::VIR_STORAGE_VOL_FILE => true,
            sys::VIR_STORAGE_VOL_BLOCK => false,
            _ => bail!("Disk tools can't open this storage pool's disks: they aren't files or host disks on this PC"),
        };
        Ok(DiskImage { path: v.path().map_err(e)?, file })
    }

    /// `disk_image` for every hard disk in a VM's XML, by target (vda…).
    pub fn disk_images(&self, xml: &str) -> DiskImages {
        let Ok(root) = domxml::parse(xml) else { return HashMap::new() };
        domxml::read(&root).disks.iter().filter(|d| d.device == "disk").map(|d| (d.target.clone(), self.disk_image(d).map_err(|e| format!("{e:#}")))).collect()
    }

    /// The other VMs that use the image at `path`, with the disk's target there.
    pub fn disk_users(&self, path: &str, except: &str) -> Result<Vec<(String, String)>> {
        let mut users = Vec::new();
        for vm in self.list_vms()?.iter().filter(|v| v.name != except) {
            let c = domxml::read(&domxml::parse(&self.xml(&vm.name)?)?);
            users.extend(c.disks.iter().filter(|d| !d.source.is_empty() && self.disk_path(d) == path).map(|d| (vm.name.clone(), d.target.clone())));
        }
        Ok(users)
    }

    /// Point a VM's disk at another image file.
    pub fn move_disk(&self, vm: &str, target: &str, path: &str, fmt: &str) -> Result<()> {
        let mut root = domxml::parse(&self.xml(vm)?)?;
        domxml::set_disk_file(&mut root, target, path, fmt)?;
        self.define(vm, &domxml::to_string(&root))
    }

    /// Delete a VM. The VM goes first and its disks after, so a refused delete
    /// never leaves a VM without its disks.
    pub fn delete_vm(&self, name: &str, with_storage: bool) -> Result<Vec<String>> {
        let d = self.dom(name)?;
        let mut disks = Vec::new();
        if with_storage {
            let cfg = domxml::read(&domxml::parse(&self.xml(name)?)?);
            let mut shared = std::collections::HashSet::new();
            for other in self.list_vms()?.iter().filter(|v| v.name != name) {
                let xml = self.xml(&other.name).with_context(|| format!("checking whether {} uses the same disks", other.name))?;
                let c = domxml::read(&domxml::parse(&xml)?);
                shared.extend(c.disks.iter().filter(|x| !x.source.is_empty()).map(|x| self.disk_path(x)));
            }
            for disk in cfg.disks.iter().filter(|x| x.device == "disk" && !x.source.is_empty()) {
                let path = self.disk_path(disk);
                let used = shared.contains(&path);
                disks.push((path, used, self.disk_volume(disk)));
            }
        }
        if d.is_active().map_err(e)? {
            d.destroy().map_err(e).context("forcing it off")?;
        }
        let flags = sys::VIR_DOMAIN_UNDEFINE_MANAGED_SAVE
            | sys::VIR_DOMAIN_UNDEFINE_SNAPSHOTS_METADATA
            | sys::VIR_DOMAIN_UNDEFINE_NVRAM
            | sys::VIR_DOMAIN_UNDEFINE_CHECKPOINTS_METADATA;
        if let Err(first) = d.undefine_flags(flags) {
            // drivers without these flags; if that fails too, the first error is the real one
            d.undefine().map_err(|_| e(first))?;
        }
        Ok(disks
            .into_iter()
            .map(|(path, used, vol)| match vol {
                _ if used => format!("{path} (another VM uses it, left alone)"),
                None => format!("{path} (not in a storage pool, left alone)"),
                Some(v) => match v.delete(0) {
                    Ok(_) => path,
                    Err(err) => format!("{path} (could not be deleted: {})", err.message()),
                },
            })
            .collect())
    }

    /// Swap CD media in the saved config and, if the VM is running, live too.
    pub fn change_media(&self, name: &str, target: &str, path: &str) -> Result<bool> {
        let mut root = domxml::parse(&self.xml(name)?)?;
        domxml::set_cdrom_media(&mut root, target, path)?;
        self.conn.define_domain_xml(&domxml::to_string(&root)).map_err(e)?;
        let d = self.dom(name)?;
        if !d.is_active().unwrap_or(false) {
            return Ok(false);
        }
        let mut live = domxml::parse(&d.xml_desc(0).map_err(e)?)?;
        domxml::set_cdrom_media(&mut live, target, path)?;
        let disk = domxml::disk_element_xml(&live, target).ok_or_else(|| anyhow!("no drive {target}"))?;
        d.update_device_flags(&disk, sys::VIR_DOMAIN_AFFECT_LIVE)
            .map_err(e)
            .context("saved for next boot, but swapping the disc live failed")?;
        Ok(true)
    }

    /// Disk targets and host-side NIC devices of a running VM (for vm_sample).
    pub fn vm_targets(&self, name: &str) -> (Vec<String>, Vec<String>) {
        let mut out = (Vec::new(), Vec::new());
        let Ok(d) = self.dom(name) else { return out };
        let Ok(x) = d.xml_desc(0) else { return out };
        let Ok(root) = domxml::parse(&x) else { return out };
        let Some(devs) = root.get_child("devices") else { return out };
        for e in devs.children.iter().filter_map(|n| n.as_element()) {
            let dev = e.get_child("target").and_then(|t| t.attributes.get("dev")).cloned();
            match (e.name.as_str(), dev) {
                ("disk", Some(t)) if e.attributes.get("device").map(|s| s.as_str()) != Some("cdrom") => out.0.push(t),
                ("interface", Some(t)) => out.1.push(t),
                _ => {}
            }
        }
        out
    }

    /// One reading of a VM's counters for the Stats tab.
    pub fn vm_sample(&self, name: &str, disks: &[String], nics: &[String]) -> Result<crate::vmstats::Raw> {
        let d = self.dom(name)?;
        let at = std::time::Instant::now();
        let info = d.info().map_err(e)?;
        let active = d.is_active().unwrap_or(false);
        let mut r = crate::vmstats::Raw {
            at,
            active,
            cpu_ns: info.cpu_time,
            vcpu_ns: Vec::new(),
            vcpu_host: Vec::new(),
            mem_max_kib: info.max_mem,
            mem_cur_kib: info.memory,
            mem: None,
            disk: None,
            net: None,
            disks: Vec::new(),
        };
        if !active {
            return Ok(r);
        }
        // per-vCPU times (not wrapped by the virt crate)
        let n = info.nr_virt_cpu as usize;
        if n > 0 {
            let mut v: Vec<sys::virVcpuInfo> = vec![sys::virVcpuInfo { number: 0, state: 0, cpuTime: 0, cpu: -1 }; n];
            // SAFETY: the buffer holds n entries; no cpumaps requested
            let got = unsafe { sys::virDomainGetVcpus(d.as_ptr(), v.as_mut_ptr(), n as i32, std::ptr::null_mut(), 0) };
            if got > 0 {
                for x in &v[..got as usize] {
                    r.vcpu_ns.push(x.cpuTime);
                    r.vcpu_host.push(x.cpu);
                }
            }
        }
        if let Ok(m) = d.memory_stats(0) {
            let tags: Vec<(u32, u64)> = m.iter().map(|s| (s.tag, s.val)).collect();
            if !tags.is_empty() {
                r.mem = Some(crate::vmstats::MemStats::from_tags(&tags));
            }
        }
        let mut disk = (0u64, 0u64);
        let mut any = false;
        for t in disks {
            if let Ok(b) = d.block_stats(t) {
                disk.0 += b.rd_bytes.max(0) as u64;
                disk.1 += b.wr_bytes.max(0) as u64;
                r.disks.push((t.to_string(), b.rd_bytes.max(0) as u64, b.wr_bytes.max(0) as u64));
                any = true;
            }
        }
        r.disk = any.then_some(disk);
        let mut net = (0u64, 0u64);
        let mut any = false;
        for t in nics {
            if let Ok(s) = d.interface_stats(t) {
                net.0 += s.rx_bytes.max(0) as u64;
                net.1 += s.tx_bytes.max(0) as u64;
                any = true;
            }
        }
        r.net = any.then_some(net);
        Ok(r)
    }

    /// Live facts for the Overview tab (all best effort).
    pub fn vm_live(&self, name: &str, xml_inactive: &str) -> crate::vminfo::Live {
        let mut l = crate::vminfo::Live::default();
        let Ok(d) = self.dom(name) else { return l };
        if let Ok((_, reason)) = d.state() {
            // Debug looks like Running(Known(Booted)): keep the last word
            let dbg = format!("{reason:?}");
            l.reason = dbg.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty() && *w != "Known").last().unwrap_or("").to_string();
        }
        l.id = d.id();
        l.persistent = d.is_persistent().ok();
        l.autostart = d.autostart().ok();
        l.managed_save = d.has_managed_save(0).unwrap_or(false);
        let active = d.is_active().unwrap_or(false);
        // disk sizes, for every disk target in the config
        if let Ok(root) = domxml::parse(xml_inactive) {
            let cfg = domxml::read(&root);
            for disk in cfg.disks.iter().filter(|x| x.device == "disk") {
                if let Ok(b) = d.block_info(&disk.target, 0) {
                    l.blocks.push((disk.target.clone(), b.capacity, b.allocation));
                }
            }
        }
        if active {
            l.ips = self.ips(name);
            // host-side device names (vnetN) only exist while running
            if let Ok(x) = d.xml_desc(0) {
                if let Ok(root) = domxml::parse(&x) {
                    if let Some(devs) = root.get_child("devices") {
                        for n in devs.children.iter().filter_map(|n| n.as_element()).filter(|e| e.name == "interface") {
                            let mac = n.get_child("mac").and_then(|m| m.attributes.get("address")).cloned().unwrap_or_default();
                            if let Some(t) = n.get_child("target").and_then(|t| t.attributes.get("dev")) {
                                l.nic_dev.push((mac, t.clone()));
                            }
                        }
                    }
                }
            }
            // the guest agent only answers when there's a channel for it
            if xml_inactive.contains("org.qemu.guest_agent.0") {
                l.hostname = d.hostname(0).ok().filter(|h| !h.is_empty());
            }
        }
        l
    }

    /// Guest IPs: DHCP leases first, then the guest agent.
    pub fn ips(&self, name: &str) -> Vec<String> {
        let Ok(d) = self.dom(name) else { return vec![] };
        if !d.is_active().unwrap_or(false) {
            return vec![];
        }
        for src in [sys::VIR_DOMAIN_INTERFACE_ADDRESSES_SRC_LEASE, sys::VIR_DOMAIN_INTERFACE_ADDRESSES_SRC_AGENT] {
            if let Ok(ifs) = d.interface_addresses(src, 0) {
                let v: Vec<String> = ifs
                    .iter()
                    .filter(|i| i.name != "lo")
                    .flat_map(|i| i.addrs.iter().map(|a| format!("{}/{}", a.addr, a.prefix)))
                    .filter(|a| !a.starts_with("127.") && !a.starts_with("::1") && !a.starts_with("fe80"))
                    .collect();
                if !v.is_empty() {
                    return v;
                }
            }
        }
        vec![]
    }

    // ---------------------------------------------------------- snapshots

    pub fn snapshots(&self, name: &str) -> Result<Vec<SnapInfo>> {
        let d = self.dom(name)?;
        let mut out = Vec::new();
        for s in d.list_all_snapshots(0).map_err(e)? {
            let xml = s.xml_desc(0).map_err(e)?;
            let root = domxml::parse(&xml)?;
            let get = |k: &str| root.get_child(k).and_then(|c| c.get_text()).map(|t| t.trim().to_string()).unwrap_or_default();
            out.push(SnapInfo {
                name: s.name().map_err(e)?,
                description: get("description"),
                created: get("creationTime").parse().unwrap_or(0),
                state: get("state"),
                current: s.is_current(0).unwrap_or(false),
            });
        }
        out.sort_by_key(|s| s.created);
        Ok(out)
    }

    pub fn snapshot_create(&self, name: &str, snap: &str, desc: &str) -> Result<()> {
        let xml = format!(
            "<domainsnapshot><name>{}</name><description>{}</description></domainsnapshot>",
            domxml::esc(snap),
            domxml::esc(desc)
        );
        let d = self.dom(name)?;
        d.create_snapshot_xml(&xml, sys::VIR_DOMAIN_SNAPSHOT_CREATE_ATOMIC).map(|_| ()).map_err(|err| {
            // say it in plain words when it's the disks
            let disks = d.xml_desc(0).ok().and_then(|x| domxml::parse(&x).ok()).map(|r| domxml::read(&r).disks).unwrap_or_default();
            domxml::no_snapshot(&disks).map(|why| anyhow!("Not possible: {why}")).unwrap_or_else(|| e(err))
        })
    }

    pub fn snapshot_revert(&self, name: &str, snap: &str) -> Result<()> {
        let d = self.dom(name)?;
        let s = Domain::lookup_snapshot_by_name(&d, snap, 0).map_err(e)?;
        s.revert(0).map_err(e)?;
        Ok(())
    }

    pub fn snapshot_delete(&self, name: &str, snap: &str) -> Result<()> {
        let d = self.dom(name)?;
        let s = Domain::lookup_snapshot_by_name(&d, snap, 0).map_err(e)?;
        s.delete(0).map_err(e)?;
        Ok(())
    }

    // ---------------------------------------------------------- storage / network

    pub fn pools(&self) -> Result<Vec<PoolInfo>> {
        let mut out = Vec::new();
        for p in self.conn.list_all_storage_pools(0).map_err(e)? {
            let info = p.info().map_err(e)?;
            let path = p
                .xml_desc(0)
                .ok()
                .and_then(|x| domxml::parse(&x).ok())
                .and_then(|r| r.get_child("target").and_then(|t| t.get_child("path")).and_then(|p| p.get_text()).map(|t| t.trim().to_string()))
                .unwrap_or_default();
            out.push(PoolInfo {
                name: p.name().map_err(e)?,
                active: p.is_active().unwrap_or(false),
                path,
                available: info.available,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    pub fn networks(&self) -> Result<Vec<NetInfo>> {
        let mut out = Vec::new();
        for n in self.conn.list_all_networks(0).map_err(e)? {
            out.push(NetInfo {
                name: n.name().map_err(e)?,
                active: n.is_active().unwrap_or(false),
                bridge: n.bridge_name().unwrap_or_default(),
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    /// Run `f` with the pool for `place`, started and up to date. A folder no
    /// pool covers gets a temporary pool that is gone again afterwards; that way
    /// libvirt itself makes the file, on remote hosts too.
    fn with_pool<T>(&self, place: &Place, f: impl FnOnce(&StoragePool) -> Result<T>) -> Result<T> {
        let ready = |p: StoragePool| -> Result<StoragePool> {
            if !p.is_active().unwrap_or(false) {
                p.create(0).map_err(e).context("starting the storage pool")?;
            }
            // files put there since the last look must not be overwritten
            p.refresh(0).map_err(e).context("reading the storage pool")?;
            Ok(p)
        };
        let folder = match place {
            Place::Pool(name) => return f(&ready(self.conn.lookup_storage_pool_by_name(name).map_err(e)?)?),
            Place::Folder(path) => path.trim_end_matches('/'),
        };
        if !folder.starts_with('/') {
            bail!("Give the folder's full path, starting with /");
        }
        if let Some(p) = self.pools()?.into_iter().find(|p| p.path.trim_end_matches('/') == folder) {
            return f(&ready(self.conn.lookup_storage_pool_by_name(&p.name).map_err(e)?)?);
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let xml = format!("<pool type='dir'><name>virshadmin-{stamp}</name><target><path>{}</path></target></pool>", domxml::esc(folder));
        let p = self.conn.create_storage_pool_xml(&xml, 0).map_err(e).with_context(|| format!("opening {folder}"))?;
        let r = f(&p);
        let _ = p.destroy(); // forgets the pool, the files stay
        r
    }

    /// Make an empty disk image; returns its path. Never overwrites a file.
    pub fn create_volume(&self, place: &Place, name: &str, gib: u64, format: &str) -> Result<String> {
        let xml = format!(
            "<volume><name>{}</name><capacity unit='GiB'>{gib}</capacity><allocation>0</allocation><target><format type='{}'/></target></volume>",
            domxml::esc(name),
            domxml::esc(format)
        );
        self.with_pool(place, |p| {
            if p.lookup_storage_vol_by_name(name).is_ok() {
                bail!("{name} already exists there");
            }
            StorageVol::create_xml(p, &xml, 0).map_err(e)?.path().map_err(e)
        })
    }

    /// Take back an image `create_volume` just made.
    pub fn delete_volume(&self, place: &Place, name: &str) -> Result<()> {
        self.with_pool(place, |p| {
            p.lookup_storage_vol_by_name(name).map_err(e)?.delete(0).map_err(e)?;
            Ok(())
        })
    }

    /// PCI devices on the host, for passthrough.
    pub fn pci_devices(&self) -> Result<Vec<PciDev>> {
        let mut out = Vec::new();
        for d in self.conn.list_all_node_devices(sys::VIR_CONNECT_LIST_NODE_DEVICES_CAP_PCI_DEV).map_err(e)? {
            let Ok(xml) = d.xml_desc(0) else { continue };
            let Ok(root) = domxml::parse(&xml) else { continue };
            let Some(cap) = root.get_child("capability") else { continue };
            let num = |k: &str| {
                cap.get_child(k)
                    .and_then(|c| c.get_text())
                    .and_then(|t| t.trim().parse::<u32>().ok())
                    .unwrap_or(0)
            };
            let txt = |k: &str| cap.get_child(k).and_then(|c| c.get_text()).map(|t| t.trim().to_string()).unwrap_or_default();
            let address = format!("{:04x}:{:02x}:{:02x}.{:x}", num("domain"), num("bus"), num("slot"), num("function"));
            let iommu_group = cap
                .get_child("iommuGroup")
                .and_then(|g| g.attributes.get("number").cloned())
                .unwrap_or_default();
            out.push(PciDev { address, description: format!("{} {}", txt("vendor"), txt("product")).trim().to_string(), iommu_group });
        }
        out.sort_by(|a, b| a.address.cmp(&b.address));
        Ok(out)
    }

    /// DHCP setup of a libvirt network (None: no IPv4 DHCP there).
    pub fn net_dhcp(&self, net: &str) -> Result<Option<NetDhcp>> {
        let n = self.conn.lookup_network_by_name(net).map_err(e)?;
        let xml = n.xml_desc(0).map_err(e)?;
        Ok(parse_net_dhcp(&xml).map(|mut d| {
            d.active = n.is_active().unwrap_or(false);
            d
        }))
    }

    /// Reserve `ip` for `mac` in the network's DHCP (None removes it). When
    /// the card's MAC changed, `old_mac`'s reservation is dropped first.
    pub fn set_fixed_ip(&self, net: &str, mac: &str, old_mac: Option<&str>, ip: Option<&str>) -> Result<()> {
        let n = self.conn.lookup_network_by_name(net).map_err(e)?;
        let mut d = parse_net_dhcp(&n.xml_desc(0).map_err(e)?).ok_or_else(|| anyhow!("network “{net}” has no IPv4 DHCP, so it can't hand out fixed IPs"))?;
        let flags = sys::VIR_NETWORK_UPDATE_AFFECT_CONFIG | if n.is_active().unwrap_or(false) { sys::VIR_NETWORK_UPDATE_AFFECT_LIVE } else { 0 };
        let host = |m: &str, ip: &str, name: &str| {
            let nm = if name.is_empty() { String::new() } else { format!(" name='{}'", domxml::esc(name)) };
            format!("<host mac='{}'{nm} ip='{}'/>", domxml::esc(m), domxml::esc(ip))
        };
        let section = sys::VIR_NETWORK_SECTION_IP_DHCP_HOST;
        if let Some(old) = old_mac.filter(|o| !o.eq_ignore_ascii_case(mac)) {
            if let Some(h) = d.hosts.iter().find(|h| h.0.eq_ignore_ascii_case(old)).cloned() {
                n.update(sys::VIR_NETWORK_UPDATE_COMMAND_DELETE, section, -1, &host(&h.0, &h.1, &h.2), flags).map_err(e)?;
                d.hosts.retain(|x| !x.0.eq_ignore_ascii_case(old));
            }
        }
        let current = d.hosts.iter().find(|h| h.0.eq_ignore_ascii_case(mac));
        match (current, ip.map(str::trim).filter(|i| !i.is_empty())) {
            (Some(h), None) => n.update(sys::VIR_NETWORK_UPDATE_COMMAND_DELETE, section, -1, &host(&h.0, &h.1, &h.2), flags).map_err(e)?,
            (Some(h), Some(ip)) if h.1 != ip => {
                let a = d.check(ip, mac)?;
                n.update(sys::VIR_NETWORK_UPDATE_COMMAND_MODIFY, section, -1, &host(mac, &a.to_string(), &h.2), flags).map_err(e)?
            }
            (None, Some(ip)) => {
                let a = d.check(ip, mac)?;
                n.update(sys::VIR_NETWORK_UPDATE_COMMAND_ADD_LAST, section, -1, &host(mac, &a.to_string(), ""), flags).map_err(e)?
            }
            _ => {}
        }
        Ok(())
    }

    /// USB devices on the host, from libvirt (works for remote hosts too),
    /// falling back to this PC's sysfs when the connection is local.
    pub fn usb_devices(&self) -> Result<Vec<UsbDev>> {
        // the test driver runs in-process on this PC too
        let here = crate::hostinfo::is_local_uri(&self.uri) || self.uri.starts_with("test:");
        let mut out: Vec<UsbDev> = match self.conn.list_all_node_devices(sys::VIR_CONNECT_LIST_NODE_DEVICES_CAP_USB_DEV) {
            Ok(devs) => devs.iter().filter_map(|d| d.xml_desc(0).ok()).filter_map(|x| parse_usb_nodedev(&x)).collect(),
            Err(_) if here => Vec::new(),
            Err(err) => return Err(e(err)),
        };
        if out.is_empty() && here {
            out = local_usb_devices();
        }
        out.sort_by(|a, b| (a.bus, a.device).cmp(&(b.bus, b.device)));
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    //! Runs against libvirt's built-in test driver (no daemon, no KVM needed).
    use super::*;
    use crate::domxml::{NewVm, Nic, OsKind};

    #[test]
    fn network_dhcp_and_fixed_ip_checks() {
        let x = "<network><name>default</name><ip address='192.168.122.1' netmask='255.255.255.0'><dhcp>\
            <range start='192.168.122.2' end='192.168.122.254'/><host mac='52:54:00:AA:00:01' name='nas' ip='192.168.122.10'/></dhcp></ip></network>";
        let d = parse_net_dhcp(x).unwrap();
        assert_eq!((d.prefix, d.subnet().as_str()), (24, "192.168.122.0/24"));
        assert_eq!(d.fixed_ip("52:54:00:aa:00:01"), Some("192.168.122.10"));
        assert!(d.check("192.168.122.50", "52:54:00:4c:2f:05").is_ok());
        assert!(d.check("10.0.0.5", "x").is_err(), "other subnet");
        assert!(d.check("192.168.122.1", "x").is_err(), "gateway");
        assert!(d.check("192.168.122.255", "x").is_err(), "broadcast");
        assert!(d.check("192.168.122.10", "52:54:00:4c:2f:05").is_err(), "taken");
        assert!(d.check("192.168.122.10", "52:54:00:aa:00:01").is_ok(), "own reservation");
        assert!(parse_net_dhcp("<network><name>iso</name></network>").is_none());
        // set and remove on the test driver's own network
        let b = Backend::open("test:///default").unwrap();
        let net = b.networks().unwrap()[0].name.clone();
        if b.net_dhcp(&net).unwrap().is_some() {
            let d = b.net_dhcp(&net).unwrap().unwrap();
            let ip = std::net::Ipv4Addr::from(u32::from(d.gateway) + 77).to_string();
            b.set_fixed_ip(&net, "52:54:00:12:34:56", None, Some(&ip)).unwrap();
            assert_eq!(b.net_dhcp(&net).unwrap().unwrap().fixed_ip("52:54:00:12:34:56"), Some(ip.as_str()));
            // MAC changed: the reservation moves with it
            b.set_fixed_ip(&net, "52:54:00:65:43:21", Some("52:54:00:12:34:56"), Some(&ip)).unwrap();
            let d = b.net_dhcp(&net).unwrap().unwrap();
            assert_eq!((d.fixed_ip("52:54:00:12:34:56"), d.fixed_ip("52:54:00:65:43:21")), (None, Some(ip.as_str())));
            b.set_fixed_ip(&net, "52:54:00:65:43:21", None, None).unwrap();
            assert_eq!(b.net_dhcp(&net).unwrap().unwrap().fixed_ip("52:54:00:65:43:21"), None);
        }
    }

    #[test]
    fn usb_nodedev_xml() {
        let x = "<device><name>usb_3_7</name><capability type='usb_device'><bus>3</bus><device>7</device>\
            <product id='0x0d5e'>Wireless Headset</product><vendor id='0x054c'>Sony Corp.</vendor></capability></device>";
        let u = parse_usb_nodedev(x).unwrap();
        assert_eq!((u.vendor.as_str(), u.product.as_str(), u.bus, u.device), ("054c", "0d5e", 3, 7));
        assert_eq!(u.name, "Sony Corp. Wireless Headset");
        let hub = "<device><capability type='usb_device'><bus>1</bus><device>1</device><product id='0x0002'>2.0 root hub</product><vendor id='0x1d6b'>Linux Foundation</vendor></capability></device>";
        assert!(parse_usb_nodedev(hub).is_none());
    }

    /// A demo host of its own: test:///default is one host shared by all tests.
    fn own_host(name: &str) -> Backend {
        let f = std::env::temp_dir().join(format!("virshadmin-{name}-{}.xml", std::process::id()));
        std::fs::write(&f, "<node><pool type='dir'><name>p</name><target><path>/pool</path></target></pool></node>").unwrap();
        let b = Backend::open(&format!("test://{}", f.display())).unwrap();
        let _ = std::fs::remove_file(f);
        b
    }

    /// Disks given as pool + volume are deleted too, and one another VM uses is kept.
    #[test]
    fn delete_vm_with_pool_volumes() {
        let b = own_host("delete_vm_with_pool_volumes");
        assert!(b.alive());
        let pool = b.pools().unwrap()[0].name.clone();
        let place = Place::Pool(pool.clone());
        let own = b.create_volume(&place, "own.qcow2", 1, "qcow2").unwrap();
        let both = b.create_volume(&place, "both.qcow2", 1, "qcow2").unwrap();
        let vm = |name: &str, disks: &str| {
            let xml = format!("<domain type='test'><name>{name}</name><memory>65536</memory><os><type>hvm</type></os><devices>{disks}</devices></domain>");
            b.define("", &xml).unwrap();
        };
        let vol = |v: &str, dev: &str| format!("<disk type='volume' device='disk'><source pool='{pool}' volume='{v}'/><target dev='{dev}'/></disk>");
        vm("one", &(vol("own.qcow2", "vda") + &vol("both.qcow2", "vdb")));
        vm("two", &format!("<disk type='file' device='disk'><source file='{both}'/><target dev='vda'/></disk>"));

        // the shared disk is known both ways, and can be moved to a new file
        assert_eq!(b.disk_users(&both, "one").unwrap(), [("two".to_string(), "vda".to_string())]);
        assert_eq!(b.disk_users(&both, "two").unwrap(), [("one".to_string(), "vdb".to_string())]);
        assert!(b.disk_users(&own, "one").unwrap().is_empty());
        vm("three", &vol("both.qcow2", "vda"));
        b.move_disk("three", "vda", "/new/both-2.qcow2", "qcow2").unwrap();
        assert_eq!(b.disk_users("/new/both-2.qcow2", "").unwrap(), [("three".to_string(), "vda".to_string())]);
        assert_eq!(b.disk_users(&both, "one").unwrap().len(), 1);

        let said = b.delete_vm("one", true).unwrap();
        assert_eq!(said[0], own);
        assert!(said[1].contains("another VM uses it"), "{said:?}");
        assert!(b.conn.lookup_storage_vol_by_path(&own).is_err());
        assert!(b.conn.lookup_storage_vol_by_path(&both).is_ok());
        // now nobody else uses it
        assert_eq!(b.delete_vm("two", true).unwrap(), vec![both.clone()]);
        assert!(b.conn.lookup_storage_vol_by_path(&both).is_err());
    }

    /// The disk tools get the real path both ways: a file path, and pool + volume.
    #[test]
    fn disk_image_both_ways() {
        let b = own_host("disk_image_both_ways");
        let path = b.create_volume(&Place::Pool("p".into()), "a.qcow2", 1, "qcow2").unwrap();
        let d = |kind: &str, source: &str| domxml::Disk { kind: kind.into(), source: source.into(), ..Default::default() };
        let want = DiskImage { path: path.clone(), file: true };
        assert_eq!(b.disk_image(&d("file", &path)).unwrap(), want);
        assert_eq!(b.disk_image(&d("volume", "p/a.qcow2")).unwrap(), want);
        assert_eq!(b.disk_image(&d("block", "/dev/sdx")).unwrap(), DiskImage { path: "/dev/sdx".into(), file: false });
        let why = |kind: &str, source: &str| b.disk_image(&d(kind, source)).unwrap_err().to_string();
        assert!(why("volume", "p/gone.qcow2").contains("isn't in the storage pool p"));
        assert!(why("volume", "q/a.qcow2").contains("no storage pool named q"));
        assert!(why("network", "ceph/a").contains("not network disks"));
        assert!(why("file", "").contains("empty"));
        let xml = "<domain><devices><disk type='volume' device='disk'><source pool='p' volume='a.qcow2'/><target dev='vda'/></disk><disk type='volume' device='cdrom'><source pool='p' volume='x.iso'/><target dev='sda'/></disk></devices></domain>";
        let all = b.disk_images(xml);
        assert_eq!((all.len(), all["vda"].as_ref()), (1, Ok(&want)));
        b.conn.lookup_storage_pool_by_name("p").unwrap().destroy().unwrap();
        assert!(why("volume", "p/a.qcow2").contains("is off"));
    }

    #[test]
    fn new_disk_in_any_folder() {
        let b = own_host("new_disk_in_any_folder");
        let before = b.pools().unwrap().len();
        let at = Place::Folder("/some/where/".into());
        assert_eq!(b.create_volume(&at, "a.qcow2", 5, "qcow2").unwrap(), "/some/where/a.qcow2");
        assert_eq!(b.pools().unwrap().len(), before, "the temporary pool is gone");
        assert!(b.create_volume(&Place::Folder("some/where".into()), "a.qcow2", 5, "qcow2").is_err());
        // a folder that is a pool already goes through that pool
        let p = b.pools().unwrap()[0].clone();
        b.create_volume(&Place::Folder(p.path.clone()), "b.qcow2", 5, "qcow2").unwrap();
        let pool = Place::Pool(p.name.clone());
        let err = b.create_volume(&pool, "b.qcow2", 5, "qcow2").unwrap_err();
        assert!(err.to_string().contains("already exists"), "{err}");
        b.delete_volume(&pool, "b.qcow2").unwrap();
        b.create_volume(&pool, "b.qcow2", 5, "qcow2").unwrap();
    }

    /// Real files, on a libvirt of your own: VIRSHADMIN_TEST_URI=… cargo test real_disk -- --ignored
    #[test]
    #[ignore]
    fn real_disk_in_a_folder() {
        let b = Backend::open(&std::env::var("VIRSHADMIN_TEST_URI").unwrap()).unwrap();
        let dir = std::env::temp_dir().join(format!("virshadmin disk & {}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("mine.qcow2"), "keep").unwrap();
        let at = Place::Folder(dir.to_string_lossy().into_owned());
        let before = b.pools().unwrap().len();
        let path = b.create_volume(&at, "new.qcow2", 40, "qcow2").unwrap();
        assert_eq!(&std::fs::read(&path).unwrap()[..4], b"QFI\xfb");
        assert!(std::fs::metadata(&path).unwrap().len() < 1 << 20, "an empty image is small");
        assert!(b.create_volume(&at, "mine.qcow2", 1, "qcow2").is_err());
        assert_eq!(std::fs::read(dir.join("mine.qcow2")).unwrap(), b"keep");
        assert_eq!(b.pools().unwrap().len(), before);
        b.delete_volume(&at, "new.qcow2").unwrap();
        assert!(!std::path::Path::new(&path).exists());
        let gone = Place::Folder(dir.join("nope").to_string_lossy().into_owned());
        eprintln!("missing folder: {:#}", b.create_volume(&gone, "x.qcow2", 1, "qcow2").unwrap_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn full_flow_on_test_driver() {
        let b = Backend::open("test:///default").unwrap();
        let vms = b.list_vms().unwrap();
        assert_eq!(vms[0].name, "test");
        assert_eq!(vms[0].state, VmState::Running);

        // hardware edit through the same path the Hardware tab uses
        let mut root = domxml::parse(&b.xml("test").unwrap()).unwrap();
        let mut c = domxml::read(&root);
        c.vcpus = 4;
        c.memory_mib = 2048;
        c.title = "Test box".into();
        domxml::apply(&mut root, &c).unwrap();
        b.define("test", &domxml::to_string(&root)).unwrap();
        let c2 = domxml::read(&domxml::parse(&b.xml("test").unwrap()).unwrap());
        assert_eq!((c2.vcpus, c2.memory_mib, c2.title.as_str()), (4, 2048, "Test box"));

        // new VM with a fresh volume, like the New VM dialog
        let pools = b.pools().unwrap();
        let nets = b.networks().unwrap();
        let path = b.create_volume(&Place::Pool(pools[0].name.clone()), "deb.qcow2", 10, "qcow2").unwrap();
        let xml = domxml::new_vm_xml(&NewVm {
            name: "deb".into(),
            os: OsKind::Linux,
            memory_mib: 1024,
            vcpus: 2,
            uefi: false,
            tpm: false,
            disk_path: Some(path.clone()),
            disk_format: "qcow2".into(),
            iso: Some("/iso/debian.iso".into()),
            nic: Some(Nic { kind: "network".into(), source: nets[0].name.clone(), ..Default::default() }),
            domain_type: b.domain_type(),
        });
        b.define("", &xml).unwrap();
        b.action("deb", Action::Start).unwrap();
        assert!(b.list_vms().unwrap().iter().any(|v| v.name == "deb" && v.state == VmState::Running));

        // snapshots
        b.snapshot_create("deb", "s1", "first").unwrap();
        assert_eq!(b.snapshots("deb").unwrap()[0].name, "s1");
        b.snapshot_delete("deb", "s1").unwrap();
        assert!(b.snapshots("deb").unwrap().is_empty());

        // rename while off
        b.action("deb", Action::ForceOff).unwrap();

        // CD swap (the test driver has no live device update, so do it while off)
        assert!(!b.change_media("deb", "sda", "/iso/other.iso").unwrap());
        let c = domxml::read(&domxml::parse(&b.xml("deb").unwrap()).unwrap());
        assert_eq!(c.disks.iter().find(|d| d.device == "cdrom").unwrap().source, "/iso/other.iso");
        b.change_media("deb", "sda", "").unwrap();

        let mut root = domxml::parse(&b.xml("deb").unwrap()).unwrap();
        let mut c = domxml::read(&root);
        c.name = "debian".into();
        domxml::apply(&mut root, &c).unwrap();
        b.define("deb", &domxml::to_string(&root)).unwrap();
        assert!(b.list_vms().unwrap().iter().any(|v| v.name == "debian"));

        // delete with storage
        let removed = b.delete_vm("debian", true).unwrap();
        assert!(removed.contains(&path), "{removed:?}");
        assert!(!b.list_vms().unwrap().iter().any(|v| v.name == "debian"));
    }
}
