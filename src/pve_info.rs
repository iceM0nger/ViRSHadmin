//! The Proxmox server in the Info tab: one SSH read collects the same /proc
//! and /sys files the local Info tab reads (live graphs, cores, temperatures,
//! power, disks, network), and the slow facts become the same kind of
//! sections, plus Proxmox's own: storage, disks with SMART and what uses
//! them, every guest's disks, and the network setup.

use std::collections::HashMap;

use anyhow::Result;

use crate::hostinfo::{self, Raw, Section, bytes};
use crate::hoststats::{Snapshot, Src};
use crate::pve::{NodeDetails, Pve, check_node};

/// Everything the live sampler and the host facts need, in one go.
/// Output: `@@files` (`path\0line` from grep), `@@exists`, `@@links` and
/// `@@real` (same order), `@@ip` (ip -j addr).
pub const SNAP_SCRIPT: &str = r#"echo @@files
grep -H --null -s '' /proc/stat /proc/meminfo /proc/net/dev /proc/diskstats /proc/self/mountinfo /proc/net/route /proc/net/ipv6_route \
 /proc/loadavg /proc/uptime /proc/cmdline /proc/sys/kernel/osrelease /proc/sys/kernel/hostname /etc/os-release /run/udev/data/+dmi:id \
 /sys/class/dmi/id/sys_vendor /sys/class/dmi/id/product_name /sys/class/dmi/id/board_vendor /sys/class/dmi/id/board_name \
 /sys/class/dmi/id/bios_vendor /sys/class/dmi/id/bios_version /sys/class/dmi/id/bios_date \
 /sys/devices/system/cpu/cpu*/cpufreq/scaling_cur_freq /sys/devices/system/cpu/cpu*/cache/index3/shared_cpu_list /sys/devices/system/cpu/cpu*/cache/index3/size \
 /sys/block/*/size /sys/block/*/queue/rotational /sys/block/*/device/model \
 /sys/class/net/*/operstate /sys/class/net/*/address /sys/class/net/*/mtu /sys/class/net/*/speed \
 /sys/class/hwmon/hwmon*/name /sys/class/hwmon/hwmon*/temp*_input /sys/class/hwmon/hwmon*/temp*_label \
 /sys/class/powercap/intel-rapl:0/name /sys/class/powercap/intel-rapl:0/energy_uj /sys/class/powercap/intel-rapl:0/max_energy_range_uj \
 /sys/class/powercap/intel-rapl:0:0/name /sys/class/powercap/intel-rapl:0:0/energy_uj /sys/class/powercap/intel-rapl:0:0/max_energy_range_uj \
 /sys/module/kvm_amd/parameters/nested /sys/module/kvm_intel/parameters/nested \
 /sys/kernel/mm/hugepages/*/nr_hugepages /sys/kernel/mm/hugepages/*/free_hugepages
echo @@exists
for p in /sys/block/*/device /sys/class/net/* /sys/class/net/*/device /sys/class/net/*/wireless /sys/class/net/*/phy80211 \
 /sys/class/net/*/bridge /sys/class/net/*/tun_flags /sys/devices/system/cpu/cpu[0-9]* /sys/class/hwmon/* /sys/kernel/iommu_groups/* \
 /sys/module/kvm_amd /sys/module/kvm_intel /sys/bus/pci/drivers/vfio-pci/0* /sys/kernel/mm/hugepages/*; do [ -e "$p" ] && echo "$p"; done
L=; for p in /sys/block/* /sys/class/net/*/master; do [ -L "$p" ] && L="$L $p"; done
echo @@links; for p in $L; do echo "$p"; done
echo @@real; [ -n "$L" ] && realpath $L
echo @@ip; ip -j addr show
echo @@end"#;

impl Pve {
    /// One read of the server's counters and files.
    pub fn snapshot(&self) -> Result<Snapshot> {
        Ok(Snapshot::parse(&self.sh(SNAP_SCRIPT)?))
    }

    /// The Info tab's sections for the server, and "used by" notes per disk
    /// for the live disk list.
    pub fn host_report(&self, node: &str) -> Result<(Vec<Section>, HashMap<String, Vec<String>>)> {
        check_node(node)?;
        let d = self.node_details(node)?;
        let snap = self.snapshot()?;
        let extra = self.sh(&format!(
            "echo @@conf; for f in /etc/pve/nodes/{node}/qemu-server/*.conf /etc/pve/nodes/{node}/lxc/*.conf; do [ -e \"$f\" ] && {{ echo \"### $f\"; sed '/^\\[/q' \"$f\"; }}; done; \
             echo @@byid; find /dev/disk/by-id -maxdepth 1 -type l -printf '%f %l\\n' 2>/dev/null; \
             echo @@pvs; pvs --noheadings -o pv_name,vg_name 2>/dev/null; \
             echo @@pci; lspci -D 2>/dev/null; \
             echo @@qemu; pveversion -v 2>/dev/null | grep -E '^pve-qemu-kvm'; echo @@end"
        ))?;
        Ok(build(&self.uri, &d, &snap, &extra))
    }
}

/// One disk of one guest, from its config.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GuestDisk {
    pub vmid: u32,
    pub ct: bool,
    pub name: String,
    /// scsi0, virtio1, efidisk0, rootfs, mp0…
    pub slot: String,
    /// "local:100/vm-100-disk-1.qcow2" or "/dev/disk/by-id/ata-…"
    pub volume: String,
    pub size: u64,
    pub opts: Vec<String>,
    pub cdrom: bool,
}

/// "100G", "7814026584K", "528K" → bytes
fn conf_size(s: &str) -> u64 {
    let (n, unit) = s.split_at(s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len()));
    let n: f64 = n.parse().unwrap_or(0.0);
    let m = match unit {
        "K" => 1u64 << 10,
        "M" => 1 << 20,
        "G" => 1 << 30,
        "T" => 1 << 40,
        _ => 1,
    };
    (n * m as f64) as u64
}

pub fn parse_guest_disks(conf: &str) -> Vec<GuestDisk> {
    let mut out = Vec::new();
    let mut cur: Option<(u32, bool)> = None;
    let mut name = String::new();
    let mut pending: Vec<GuestDisk> = Vec::new();
    let flush = |pending: &mut Vec<GuestDisk>, name: &str, out: &mut Vec<GuestDisk>| {
        for mut g in pending.drain(..) {
            g.name = name.to_string();
            out.push(g);
        }
    };
    for l in conf.lines() {
        if let Some(path) = l.strip_prefix("### ") {
            flush(&mut pending, &name, &mut out);
            name.clear();
            let id = path.rsplit('/').next().and_then(|f| f.strip_suffix(".conf")).and_then(|v| v.parse().ok());
            cur = id.map(|v| (v, path.contains("/lxc/")));
            continue;
        }
        let Some((vmid, ct)) = cur else { continue };
        let Some((k, v)) = l.split_once(": ") else { continue };
        if k == "name" || k == "hostname" {
            name = v.trim().to_string();
            continue;
        }
        let slot = k.trim_end_matches(|c: char| c.is_ascii_digit());
        let disk_key = ["scsi", "sata", "ide", "virtio", "efidisk", "tpmstate", "unused", "mp"].contains(&slot) && slot.len() < k.len() || k == "rootfs";
        if !disk_key {
            continue;
        }
        let mut parts = v.split(',');
        let volume = parts.next().unwrap_or("").trim().to_string();
        let mut g = GuestDisk { vmid, ct, slot: k.to_string(), volume, ..Default::default() };
        for p in parts {
            match p.split_once('=') {
                Some(("size", s)) => g.size = conf_size(s),
                Some(("media", "cdrom")) => g.cdrom = true,
                Some(("serial", _)) | Some(("efitype", _)) | Some(("pre-enrolled-keys", _)) | Some(("version", _)) => {}
                Some((a, b)) => g.opts.push(format!("{a}={b}")),
                None => {}
            }
        }
        if g.volume == "none" {
            continue;
        }
        pending.push(g);
    }
    flush(&mut pending, &name, &mut out);
    out
}

fn section<'a>(out: &'a str, name: &str) -> &'a str {
    let tag = format!("@@{name}\n");
    let Some(i) = out.find(&tag) else { return "" };
    let rest = &out[i + tag.len()..];
    &rest[..rest.find("\n@@").map(|j| j + 1).unwrap_or(rest.len())]
}

/// "nvme1n1p3" → "nvme1n1" when that's a disk on the list.
fn whole(dev: &str, disks: &[String]) -> Option<String> {
    let d = dev.trim_start_matches("/dev/");
    disks.iter().filter(|x| d.starts_with(x.as_str())).max_by_key(|x| x.len()).cloned()
}

pub fn opt_note(opts: &[String]) -> String {
    let mut v = Vec::new();
    for o in opts {
        match o.as_str() {
            "backup=0" => v.push("not in backups".to_string()),
            "ssd=1" => v.push("shown as SSD".into()),
            "discard=on" => v.push("discard (TRIM) on".into()),
            "iothread=1" => v.push("I/O thread".into()),
            "cache=unsafe" => v.push("cache unsafe (fast, risky on power loss)".into()),
            o if o.starts_with("cache=") => v.push(o.replace('=', " ")),
            "replicate=0" => v.push("not replicated".into()),
            _ => {}
        }
    }
    v.join(" · ")
}

pub fn build(uri: &str, d: &NodeDetails, snap: &Snapshot, extra: &str) -> (Vec<Section>, HashMap<String, Vec<String>>) {
    let src = Src::Snap(snap.clone());
    let f = |p: &str| src.read(p).unwrap_or_default();
    let guests = parse_guest_disks(section(extra, "conf"));
    let byid: HashMap<String, String> = section(extra, "byid")
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(a, b)| (a.to_string(), b.rsplit('/').next().unwrap_or(b).to_string())))
        .collect();
    let disk_names: Vec<String> = src.list("/sys/block").iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
    let pvs: Vec<(String, String)> = section(extra, "pvs")
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.to_string(), it.next().unwrap_or("").to_string()))
        })
        .collect();

    // what uses each disk: passed to a guest, an LVM group (and the storage on it)
    let mut used: HashMap<String, Vec<String>> = HashMap::new();
    for g in &guests {
        if let Some(id) = g.volume.strip_prefix("/dev/disk/by-id/") {
            if let Some(dev) = byid.get(id) {
                used.entry(dev.clone()).or_default().push(format!("passed to {} {} {} ({})", if g.ct { "CT" } else { "VM" }, g.vmid, g.name, g.slot));
            }
        } else if let Some(dev) = g.volume.strip_prefix("/dev/").and_then(|x| whole(x, &disk_names)) {
            used.entry(dev).or_default().push(format!("passed to VM {} {} ({})", g.vmid, g.name, g.slot));
        }
    }
    for (pv, vg) in &pvs {
        if let Some(dev) = whole(pv, &disk_names) {
            let st: Vec<&str> = d.storage.iter().filter(|s| s.name == *vg || (s.kind.starts_with("lvm") && s.name == *vg)).map(|s| s.name.as_str()).collect();
            used.entry(dev).or_default().push(if vg == "pve" {
                "LVM “pve”: the Proxmox system, local".to_string()
            } else if st.is_empty() {
                format!("LVM group “{vg}”")
            } else {
                format!("LVM group “{vg}”: storage {}", st.join(", "))
            });
        }
    }

    // the same sections as the local Info tab
    let local = hostinfo::read_from(&src);
    let cpus = d.threads.max(1) as u32;
    let tpc = if d.cores > 0 { d.threads / d.cores.max(1) } else { 1 };
    let groups = crate::hoststats::core_groups(&src, std::path::Path::new("/sys/devices/system/cpu"));
    let banks: String = groups
        .iter()
        .map(|g| {
            let list = g.cpus.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(",");
            let (size, unit) = if g.l3_kib % 1024 == 0 { (g.l3_kib / 1024, "MiB") } else { (g.l3_kib, "KiB") };
            format!("<bank id='0' level='3' type='both' size='{size}' unit='{unit}' cpus='{list}'/>")
        })
        .collect();
    let vendor = if d.cpu_model.contains("AMD") { "AMD" } else if d.cpu_model.contains("Intel") { "Intel" } else { "" };
    let caps = format!(
        "<capabilities><host><cpu><vendor>{vendor}</vendor><topology sockets='{}' dies='1' cores='{}' threads='{tpc}'/></cpu>\
         <iommu support='{}'/><cache>{banks}</cache></host><guest><arch name='x86_64'><domain type='kvm'/></arch></guest></capabilities>",
        d.sockets.max(1),
        d.cores / d.sockets.max(1),
        if local.iommu_groups > 0 { "yes" } else { "no" }
    );
    let x = |v: &str| v.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let mut si = format!(
        "<sysinfo type='smbios'><bios><entry name='vendor'>{}</entry><entry name='version'>{}</entry><entry name='date'>{}</entry></bios>\
         <system><entry name='manufacturer'>{}</entry><entry name='product'>{}</entry></system>\
         <baseBoard><entry name='manufacturer'>{}</entry><entry name='product'>{}</entry></baseBoard>\
         <processor><entry name='version'>{}</entry></processor>",
        x(&f("/sys/class/dmi/id/bios_vendor")),
        x(&f("/sys/class/dmi/id/bios_version")),
        x(&f("/sys/class/dmi/id/bios_date")),
        x(&f("/sys/class/dmi/id/sys_vendor").replace("System manufacturer", "")),
        x(&f("/sys/class/dmi/id/product_name").replace("System Product Name", "")),
        x(&f("/sys/class/dmi/id/board_vendor")),
        x(&f("/sys/class/dmi/id/board_name")),
        x(&d.cpu_model)
    );
    for m in crate::hostdev::parse_mem_modules(&f("/run/udev/data/+dmi:id")) {
        si.push_str(&format!(
            "<memory_device><entry name='size'>{} GB</entry><entry name='type'>{}</entry><entry name='speed'>{}</entry><entry name='locator'>{}</entry><entry name='manufacturer'>{}</entry><entry name='part_number'>{}</entry></memory_device>",
            m.size >> 30,
            x(&m.kind),
            if m.speed > 0 { format!("{} MT/s", m.speed) } else { String::new() },
            x(&m.slot),
            x(&m.maker),
            x(&m.part)
        ));
    }
    si.push_str("</sysinfo>");
    let qemu = section(extra, "qemu").split_whitespace().nth(1).unwrap_or("").split('-').next().unwrap_or("").to_string();
    let mem_kib = snap.files.get("/proc/meminfo").and_then(|m| m.lines().next()).and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok()).unwrap_or(0);
    // PCI names, and which VM each passed-through device goes to
    let mut pci_names: Vec<(String, String)> = section(extra, "pci")
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(a, b)| (a.to_string(), b.split_once(": ").map(|x| x.1).unwrap_or(b).to_string())))
        .collect();
    let mut vm = String::new();
    for l in section(extra, "conf").lines() {
        if let Some(path) = l.strip_prefix("### ") {
            let id = path.rsplit('/').next().and_then(|f| f.strip_suffix(".conf")).unwrap_or("");
            let name = guests.iter().find(|g| g.vmid.to_string() == id).map(|g| g.name.as_str()).unwrap_or("");
            vm = format!("VM {id} {name}").trim().to_string();
        } else if let Some((k, v)) = l.split_once(": ").filter(|(k, _)| k.starts_with("hostpci")) {
            let mut addr = v.split(',').next().unwrap_or("").trim().to_string();
            if addr.len() == 7 {
                addr = format!("0000:{addr}");
            }
            for (a, n) in pci_names.iter_mut() {
                if a.starts_with(&addr) {
                    n.push_str(&format!(" · passed to {vm} ({k})"));
                }
            }
        }
    }
    pci_names.retain(|(a, _)| local.vfio_devices.contains(a));
    let raw = Raw {
        pci_names,
        uri: uri.to_string(),
        hostname: f("/proc/sys/kernel/hostname"),
        driver: "QEMU".into(),
        hyp_version: if qemu.is_empty() { String::new() } else { format!("{qemu} (KVM)") },
        node_model: d.cpu_model.clone(),
        node_cpus: cpus,
        node_mhz: d.mhz as u32,
        node_mem_kib: mem_kib,
        caps,
        sysinfo: si,
        local: Some(local),
        ..Default::default()
    };
    let mut out = hostinfo::report(&raw);
    out.retain(|s| !s.rows.is_empty() && s.title != "Storage pools and networks");
    if let Some(first) = out.first_mut() {
        first.title = "Proxmox server".into();
        first.rows.retain(|r| r.label != "libvirt");
        first.rows.insert(1, hostinfo::Row { label: "Proxmox VE".into(), value: d.version.clone(), note: String::new() });
        if let Some(u) = d.updates {
            first.rows.push(hostinfo::Row {
                label: "Updates".into(),
                value: if u == 0 { "Up to date".into() } else { format!("{u} packages waiting") },
                note: if u == 0 { String::new() } else { "Install them in the web UI (Updates) or with apt full-upgrade".into() },
            });
        }
        if !d.boot.is_empty() {
            first.rows.push(hostinfo::Row { label: "Boot".into(), value: d.boot.clone(), note: String::new() });
        }
        if d.ksm_shared > 0 {
            first.rows.push(hostinfo::Row { label: "KSM".into(), value: format!("{} shared", bytes(d.ksm_shared)), note: "Identical memory pages of guests merged into one".into() });
        }
    }

    // storage
    let mut s = Section::new("Proxmox storage", "drive-multidisk-symbolic");
    for st in &d.storage {
        let pct = if st.total > 0 { st.used as f64 * 100.0 / st.total as f64 } else { 0.0 };
        s.add_note(
            &format!("{} ({})", st.name, st.kind),
            if st.total > 0 { format!("{} of {} used ({pct:.0}%) · {} free", bytes(st.used), bytes(st.total), bytes(st.total.saturating_sub(st.used))) } else { "Not active".into() },
            format!("Holds {}{}", st.content, if st.shared { " · shared" } else { "" }),
        );
    }
    out.push(s);

    // physical disks
    let mut s = Section::new("Disks in the server", "drive-harddisk-symbolic");
    for k in &d.disks {
        let name = k.dev.trim_start_matches("/dev/");
        let kind = match k.kind.as_str() {
            "nvme" => "NVMe SSD",
            "ssd" => "SSD",
            "hdd" => "HDD",
            _ => {
                if src.read(format!("/sys/block/{name}/queue/rotational")).as_deref() == Some("1") {
                    "HDD"
                } else {
                    "Disk"
                }
            }
        };
        let mut v = vec![k.model.clone(), kind.to_string(), bytes(k.size)];
        if !k.health.is_empty() {
            v.push(format!("SMART {}", k.health));
        }
        if let Some(w) = k.wearout {
            v.push(format!("{w}% life left"));
        }
        let mut note: Vec<String> = used.get(name).cloned().unwrap_or_default();
        if note.is_empty() && !k.used.is_empty() {
            note.push(format!("Used for {}", k.used));
        }
        if note.is_empty() {
            note.push("Not used".into());
        }
        s.add_note(&k.dev, v.join(" · "), note.join(" · "));
    }
    out.push(s);

    // every guest's disks
    let mut s = Section::new("Guest disks", "drive-harddisk-system-symbolic");
    for g in guests.iter().filter(|g| !g.cdrom) {
        let label = format!("{} {} {} · {}", if g.ct { "CT" } else { "VM" }, g.vmid, g.name, g.slot);
        let value = if let Some(id) = g.volume.strip_prefix("/dev/disk/by-id/") {
            let dev = byid.get(id).cloned().unwrap_or_default();
            let model = d.disks.iter().find(|k| k.dev.ends_with(&format!("/{dev}"))).map(|k| k.model.clone()).unwrap_or_else(|| id.to_string());
            format!("Whole disk /dev/{dev} · {model} · {}", bytes(g.size))
        } else {
            format!("{} · {}", g.volume, if g.size > 0 { bytes(g.size) } else { "size unknown".into() })
        };
        let what = match g.slot.trim_end_matches(|c: char| c.is_ascii_digit()) {
            "efidisk" => "UEFI settings".to_string(),
            "tpmstate" => "TPM state".to_string(),
            "unused" => "Not attached (left over)".to_string(),
            "rootfs" => "Root file system".to_string(),
            _ => String::new(),
        };
        let note = [what, opt_note(&g.opts)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
        s.add_note(&label, value, note);
    }
    for g in guests.iter().filter(|g| g.cdrom && g.volume != "cdrom") {
        s.add_note(&format!("VM {} {} · {}", g.vmid, g.name, g.slot), format!("CD/DVD: {}", g.volume.split('/').last().unwrap_or(&g.volume)), "");
    }
    out.push(s);

    // network setup
    let mut s = Section::new("Proxmox network", "network-wired-symbolic");
    for i in &d.ifaces {
        let kind = match i.kind.as_str() {
            "bridge" => "Bridge",
            "eth" => "Network port",
            "bond" => "Bond",
            "vlan" => "VLAN",
            k => k,
        };
        let mut v = vec![kind.to_string()];
        if !i.cidr.is_empty() {
            v.push(i.cidr.clone());
        }
        if !i.active {
            v.push("not in use".into());
        }
        let mut n = Vec::new();
        if !i.gateway.is_empty() {
            n.push(format!("gateway {}", i.gateway));
        }
        if !i.ports.is_empty() {
            n.push(format!("ports {}", i.ports));
        }
        if !i.comment.is_empty() {
            n.push(i.comment.clone());
        }
        s.add_note(&i.name, v.join(" · "), n.join(" · "));
    }
    out.push(s);
    out.retain(|s| !s.rows.is_empty());
    (out, used)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_disks_and_sizes() {
        assert_eq!(conf_size("100G"), 100 << 30);
        assert_eq!(conf_size("528K"), 528 << 10);
        let conf = "### /etc/pve/nodes/pve/qemu-server/250.conf\nname: trueNAS\nscsi0: local:250/vm-250-disk-0.qcow2,backup=0,cache=unsafe,size=35G,ssd=1\n\
                    scsi1: /dev/disk/by-id/ata-ST8000_X,backup=0,serial=X,size=7814026584K\nide2: none,media=cdrom\nscsihw: virtio-scsi-pci\n\
                    ### /etc/pve/nodes/pve/lxc/110.conf\nhostname: ZipLine\nrootfs: local:110/vm-110-disk-0.raw,size=100G\n";
        let g = parse_guest_disks(conf);
        assert_eq!(g.len(), 3);
        assert_eq!((g[0].vmid, g[0].name.as_str(), g[0].slot.as_str(), g[0].size), (250, "trueNAS", "scsi0", 35 << 30));
        assert!(g[1].volume.starts_with("/dev/disk/by-id/"));
        assert!(g[2].ct && g[2].name == "ZipLine" && g[2].slot == "rootfs");
        assert_eq!(opt_note(&g[0].opts), "not in backups · cache unsafe (fast, risky on power loss) · shown as SSD");
        assert_eq!(whole("/dev/nvme1n1p3", &["nvme1n1".into(), "sda".into()]), Some("nvme1n1".into()));
    }

    #[test]
    fn snapshot_parse() {
        let out = "@@files\n/proc/loadavg\00.1 0.2 0.3 1/2 3\n/sys/class/hwmon/hwmon0/name\0k10temp\n/proc/stat\0cpu 1 2\n/proc/stat\0cpu0 1 2\n\
                   @@exists\n/sys/block/sda/device\n@@links\n/sys/block/sda\n@@real\n/sys/devices/pci0/ata1/block/sda\n@@ip\n[]\n@@end\n";
        let s = Snapshot::parse(out);
        let src = Src::Snap(s);
        assert_eq!(src.read("/proc/stat").unwrap(), "cpu 1 2\ncpu0 1 2");
        assert!(src.exists("/sys/block/sda/device"));
        assert!(src.exists("/sys/class/hwmon/hwmon0"));
        assert_eq!(src.list("/sys/class/hwmon").len(), 1);
        assert_eq!(src.real("/sys/block/sda").unwrap(), "/sys/devices/pci0/ata1/block/sda");
        assert_eq!(src.list("/sys/block"), vec![std::path::PathBuf::from("/sys/block/sda")]);
    }
}
