//! One Proxmox guest's configuration, read for the same tabs a local VM has:
//! its config file (with snapshots), its IP addresses (guest agent for VMs,
//! the container's interfaces for CTs) and the names of passed-through
//! PCI / USB devices. Read-only.

use anyhow::Result;
use serde_json::Value;

use crate::hostinfo::{Section, bytes};
use crate::pve::{Guest, Kind, Pve, check_node};
use crate::pve_info::{GuestDisk, parse_guest_disks};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snap {
    pub name: String,
    pub time: i64,
    pub description: String,
    pub parent: String,
    /// RAM saved too (VMs)
    pub vmstate: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nic {
    pub slot: String,
    /// virtio, e1000e, vmxnet3, veth…
    pub model: String,
    pub mac: String,
    pub bridge: String,
    /// eth0 inside a container
    pub name: String,
    pub ip: String,
    pub gw: String,
    pub vlan: String,
    pub firewall: bool,
    pub disconnected: bool,
    pub rate: String,
}

/// A guest's config file, split up.
#[derive(Clone, Debug, Default)]
pub struct GuestConf {
    /// the file as it is (Config tab)
    pub raw: String,
    /// key: value lines of the current config, in file order
    pub keys: Vec<(String, String)>,
    pub disks: Vec<GuestDisk>,
    pub nics: Vec<Nic>,
    /// (slot, value): hostpci0 → "0000:0e:00,pcie=1", usb0 → "host=046d:c52b"
    pub passthrough: Vec<(String, String)>,
    pub snaps: Vec<Snap>,
    /// the notes as stored (may be HTML / several lines)
    pub notes_raw: String,
}

impl GuestConf {
    pub fn get(&self, k: &str) -> &str {
        self.keys.iter().find(|x| x.0 == k).map(|x| x.1.as_str()).unwrap_or("")
    }
}

/// "a,b=c" option lists → value of `key`
fn opt<'a>(v: &'a str, key: &str) -> &'a str {
    v.split(',').find_map(|p| p.strip_prefix(key).and_then(|r| r.strip_prefix('='))).unwrap_or("")
}

/// Notes are often HTML / Markdown (community scripts): keep just the words.
pub fn plain_notes(s: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for ch in s.chars() {
        match ch {
            '<' => tag = true,
            '>' if tag => tag = false,
            _ if !tag => out.push(ch),
            _ => {}
        }
    }
    out.lines()
        .map(|l| l.trim().trim_start_matches('#').trim())
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn unescape(s: &str) -> String {
    // Proxmox stores notes URL-encoded after a leading '#'
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(x) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(x);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse_conf(raw: &str, vmid: u32, ct: bool) -> GuestConf {
    let mut c = GuestConf { raw: raw.to_string(), ..Default::default() };
    let mut notes = Vec::new();
    let mut section: Option<Snap> = None;
    let mut main = String::new();
    for l in raw.lines() {
        if let Some(name) = l.strip_prefix('[').and_then(|x| x.strip_suffix(']')) {
            if let Some(s) = section.take() {
                c.snaps.push(s);
            }
            section = (name != "PENDING" && !name.starts_with("special:")).then(|| Snap { name: name.to_string(), ..Default::default() });
            if section.is_none() {
                // pending changes etc.: skip until the next section
                section = Some(Snap { name: String::new(), ..Default::default() });
            }
            continue;
        }
        if let Some(s) = section.as_mut() {
            if let Some((k, v)) = l.split_once(": ") {
                match k {
                    "snaptime" => s.time = v.trim().parse().unwrap_or(0),
                    "parent" => s.parent = v.trim().to_string(),
                    "vmstate" => s.vmstate = true,
                    _ => {}
                }
            } else if let Some(n) = l.strip_prefix('#') {
                if !s.description.is_empty() {
                    s.description.push(' ');
                }
                s.description.push_str(&unescape(n).trim().to_string());
            }
            continue;
        }
        if let Some(n) = l.strip_prefix('#') {
            notes.push(unescape(n));
            continue;
        }
        main.push_str(l);
        main.push('\n');
        let Some((k, v)) = l.split_once(": ") else { continue };
        let v = v.trim();
        c.keys.push((k.to_string(), v.to_string()));
        let base = k.trim_end_matches(|ch: char| ch.is_ascii_digit());
        if base == "net" && base.len() < k.len() {
            let first = v.split(',').next().unwrap_or("");
            let mut n = Nic { slot: k.to_string(), bridge: opt(v, "bridge").into(), vlan: opt(v, "tag").into(), rate: opt(v, "rate").into(), firewall: opt(v, "firewall") == "1", disconnected: opt(v, "link_down") == "1", ..Default::default() };
            if ct {
                n.model = opt(v, "type").into();
                n.name = opt(v, "name").into();
                n.mac = opt(v, "hwaddr").into();
                n.ip = [opt(v, "ip"), opt(v, "ip6")].iter().filter(|x| !x.is_empty()).cloned().collect::<Vec<_>>().join(", ");
                n.gw = opt(v, "gw").into();
            } else if let Some((m, mac)) = first.split_once('=') {
                n.model = m.into();
                n.mac = mac.into();
            }
            c.nics.push(n);
        } else if (base == "hostpci" || base == "usb") && base.len() < k.len() {
            c.passthrough.push((k.to_string(), v.to_string()));
        }
    }
    if let Some(s) = section.take() {
        c.snaps.push(s);
    }
    c.snaps.retain(|s| !s.name.is_empty());
    c.notes_raw = notes.join("\n");
    if !notes.is_empty() {
        c.keys.insert(0, ("description".into(), plain_notes(&notes.join("\n"))));
    }
    let path = format!("### /x/{}/{vmid}.conf\n", if ct { "lxc" } else { "qemu-server" });
    c.disks = parse_guest_disks(&(path + &main));
    c
}

/// Everything the guest tabs show beyond /cluster/resources.
#[derive(Clone, Debug, Default)]
pub struct GuestDetails {
    pub conf: GuestConf,
    pub ips: Vec<String>,
    /// PCI address → name (from lspci on the server)
    pub pci: Vec<(String, String)>,
    /// vendor:product → name (lsusb)
    pub usb: Vec<(String, String)>,
    /// why there are no IPs (no agent…)
    pub ip_note: String,
    /// Proxmox's checksum of the config: a change is refused if someone else changed it meanwhile
    pub digest: String,
    /// settings saved but waiting for a restart (running VMs)
    pub pending: Vec<String>,
}

/// Settings the Hardware tab may change (nothing else is ever sent).
pub const EDITABLE: &[&str] = &["name", "hostname", "description", "tags", "onboot", "cores", "sockets", "cpu", "memory", "balloon", "swap", "boot", "vga", "agent"];

/// Device keys that can be set from the Devices tab: disks, CD/DVD,
/// container mount points and network cards. (Not unusedN: deleting
/// those destroys the data; not hostpci/usb: passthrough stays manual.)
pub fn device_key(k: &str) -> bool {
    let base = k.trim_end_matches(|c: char| c.is_ascii_digit());
    let n = &k[base.len()..];
    !n.is_empty() && n.len() <= 2 && ["ide", "sata", "scsi", "virtio", "mp", "net"].contains(&base)
}

fn key_ok(k: &str) -> bool {
    EDITABLE.contains(&k) || device_key(k)
}

/// Change one "a,b=c,d=e" option: Some(v) sets it, None removes it.
pub fn set_opt(v: &str, key: &str, val: Option<&str>) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut done = false;
    for (i, p) in v.split(',').enumerate() {
        let is_key = i > 0 && p.split_once('=').map(|x| x.0) == Some(key);
        if is_key {
            if let (Some(x), false) = (val, done) {
                parts.push(format!("{key}={x}"));
                done = true;
            }
        } else if !p.is_empty() || i == 0 {
            parts.push(p.to_string());
        }
    }
    if let (Some(x), false) = (val, done) {
        parts.push(format!("{key}={x}"));
    }
    parts.join(",")
}

/// Replace the first part (volume, or model=MAC) and keep the options.
pub fn set_first(v: &str, first: &str) -> String {
    match v.split_once(',') {
        Some((_, rest)) => format!("{first},{rest}"),
        None => first.to_string(),
    }
}

/// The first free slot: bus0, bus1… up to `max`.
pub fn free_slot(c: &GuestConf, bus: &str, max: u32, prefer: &[u32]) -> Option<String> {
    let used = |s: &str| c.keys.iter().any(|(k, _)| k == s);
    prefer.iter().copied().chain(0..max).map(|i| format!("{bus}{i}")).find(|s| !used(s))
}

pub fn opt_of<'a>(v: &'a str, key: &str) -> &'a str {
    opt(v, key)
}

/// Grow a disk: `pvesh set …/resize --disk scsi0 --size +10G`.
pub fn resize_command(node: &str, ct: bool, vmid: u32, disk: &str, grow_gib: u32) -> Result<String> {
    check_node(node)?;
    if !(device_key(disk) && !disk.starts_with("net")) && disk != "rootfs" {
        anyhow::bail!("{disk} can't be resized from here");
    }
    if grow_gib == 0 || grow_gib > 65536 {
        anyhow::bail!("odd size");
    }
    Ok(format!("pvesh set /nodes/{node}/{}/{vmid}/resize --disk {disk} --size '+{grow_gib}G'", if ct { "lxc" } else { "qemu" }))
}

/// A storage on the node, for new disks.
#[derive(Clone, Debug, Default)]
pub struct Store {
    pub name: String,
    /// images, rootdir, iso…
    pub content: String,
    pub avail: u64,
}

/// What the device dialogs offer: storages, ISO images, bridges.
#[derive(Clone, Debug, Default)]
pub struct Choices {
    pub stores: Vec<Store>,
    pub isos: Vec<String>,
    pub bridges: Vec<String>,
}

pub fn parse_choices(out: &str) -> Choices {
    let mut ch = Choices::default();
    if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(section(out, "st").trim()) {
        for x in a {
            if x["active"].as_u64() == Some(0) {
                continue;
            }
            ch.stores.push(Store {
                name: x["storage"].as_str().unwrap_or("").into(),
                content: x["content"].as_str().unwrap_or("").into(),
                avail: x["avail"].as_u64().unwrap_or(0),
            });
        }
    }
    ch.stores.retain(|s| !s.name.is_empty());
    ch.stores.sort_by(|a, b| a.name.cmp(&b.name));
    if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(section(out, "br").trim()) {
        for x in a {
            let t = x["type"].as_str().unwrap_or("");
            if t == "bridge" || t == "OVSBridge" {
                ch.bridges.push(x["iface"].as_str().unwrap_or("").into());
            }
        }
    }
    ch.bridges.retain(|b| !b.is_empty());
    ch.bridges.sort();
    for l in section(out, "iso").lines() {
        if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(l.trim()) {
            for x in a {
                if let Some(v) = x["volid"].as_str() {
                    ch.isos.push(v.into());
                }
            }
        }
    }
    ch.isos.sort_by_key(|v| v.to_lowercase());
    ch
}

/// What to do with a snapshot.
#[derive(Clone, Debug, PartialEq)]
pub enum SnapAct {
    /// name, description, with RAM (running VMs)
    Take(String, String, bool),
    /// name, start the VM afterwards
    Rollback(String, bool),
    Delete(String),
    /// name, new description
    Describe(String, String),
}

/// Proxmox's snapshot names: a letter, then letters, digits or _ (2–40 chars).
pub fn snap_name_ok(n: &str) -> bool {
    let mut ch = n.chars();
    matches!(ch.next(), Some(c) if c.is_ascii_alphabetic())
        && n.len() >= 2
        && n.len() <= 40
        && ch.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !n.eq_ignore_ascii_case("current")
}

pub fn snap_command(node: &str, ct: bool, vmid: u32, act: &SnapAct) -> Result<String> {
    check_node(node)?;
    let base = format!("/nodes/{node}/{}/{vmid}/snapshot", if ct { "lxc" } else { "qemu" });
    let name = match act {
        SnapAct::Take(n, ..) | SnapAct::Rollback(n, _) | SnapAct::Delete(n) | SnapAct::Describe(n, _) => n,
    };
    if !snap_name_ok(name) {
        anyhow::bail!("A snapshot name starts with a letter and has only letters, digits and _ (2 to 40)");
    }
    let desc_ok = |d: &str| !d.contains(['\0', '\n', '\r']);
    Ok(match act {
        SnapAct::Take(n, d, ram) => {
            if !desc_ok(d) {
                anyhow::bail!("description: one line please");
            }
            let mut c = format!("pvesh create {base} --snapname {n}");
            if !d.is_empty() {
                c.push_str(&format!(" --description {}", quote(d)));
            }
            if *ram && !ct {
                c.push_str(" --vmstate 1");
            }
            c
        }
        SnapAct::Rollback(n, start) => {
            let mut c = format!("pvesh create {base}/{n}/rollback");
            if *start && !ct {
                c.push_str(" --start 1");
            }
            c
        }
        SnapAct::Delete(n) => format!("pvesh delete {base}/{n}"),
        SnapAct::Describe(n, d) => {
            if !desc_ok(d) {
                anyhow::bail!("description: one line please");
            }
            format!("pvesh set {base}/{n}/config --description {}", quote(d))
        }
    })
}

/// A backup file of a guest (vzdump).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Backup {
    /// "local:backup/vzdump-qemu-102-2026_12_12-09_30_00.vma.zst"
    pub volid: String,
    pub storage: String,
    pub size: u64,
    pub ctime: i64,
    pub notes: String,
    pub protected: bool,
    pub format: String,
}

/// A scheduled backup job that covers the guest.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BackupJob {
    pub schedule: String,
    pub storage: String,
    pub mode: String,
    pub enabled: bool,
    pub comment: String,
}

#[derive(Clone, Debug, Default)]
pub struct Backups {
    pub list: Vec<Backup>,
    /// storages that hold backups
    pub stores: Vec<String>,
    pub jobs: Vec<BackupJob>,
}

/// A volume id we are willing to put in a command: "store:path" without odd characters.
pub fn volid_ok(v: &str) -> bool {
    let Some((st, path)) = v.split_once(':') else { return false };
    !st.is_empty()
        && !path.is_empty()
        && !v.contains("..")
        && st.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        && path.chars().all(|c| c.is_ascii_alphanumeric() || "-_./+".contains(c))
}

fn store_ok(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

pub fn parse_backups(out: &str, vmid: u32) -> Backups {
    let mut b = Backups::default();
    for l in section(out, "list").lines() {
        let Some((st, json)) = l.split_once('\t') else { continue };
        if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(json.trim()) {
            if !b.stores.iter().any(|x| x == st) {
                b.stores.push(st.to_string());
            }
            for x in a {
                if x["vmid"].as_u64() != Some(vmid as u64) {
                    continue;
                }
                b.list.push(Backup {
                    volid: x["volid"].as_str().unwrap_or("").into(),
                    storage: st.to_string(),
                    size: x["size"].as_u64().unwrap_or(0),
                    ctime: x["ctime"].as_i64().unwrap_or(0),
                    notes: x["notes"].as_str().unwrap_or("").into(),
                    protected: x["protected"].as_u64() == Some(1) || x["protected"].as_bool() == Some(true),
                    format: x["format"].as_str().unwrap_or("").into(),
                });
            }
        } else if !st.is_empty() && json.trim() == "[]" && !b.stores.iter().any(|x| x == st) {
            b.stores.push(st.to_string());
        }
    }
    b.list.retain(|x| !x.volid.is_empty());
    b.list.sort_by(|a, c| c.ctime.cmp(&a.ctime));
    if let Ok(Value::Array(a)) = serde_json::from_str::<Value>(section(out, "jobs").trim()) {
        for j in a {
            let ids = j["vmid"].as_str().unwrap_or("");
            let all = j["all"].as_u64() == Some(1) || j["all"].as_bool() == Some(true);
            let excluded = j["exclude"].as_str().unwrap_or("").split(',').any(|x| x.trim() == vmid.to_string());
            let listed = ids.split(',').any(|x| x.trim() == vmid.to_string());
            if (all && !excluded) || listed {
                b.jobs.push(BackupJob {
                    schedule: j["schedule"].as_str().or(j["starttime"].as_str()).unwrap_or("").into(),
                    storage: j["storage"].as_str().unwrap_or("").into(),
                    mode: j["mode"].as_str().unwrap_or("snapshot").into(),
                    enabled: j["enabled"].as_u64() != Some(0),
                    comment: j["comment"].as_str().unwrap_or("").into(),
                });
            }
        }
    }
    b
}

/// `vzdump` of one guest to a storage.
pub fn backup_command(node: &str, vmid: u32, storage: &str, mode: &str, compress: &str, notes: &str, protected: bool) -> Result<String> {
    check_node(node)?;
    if !store_ok(storage) || !["snapshot", "suspend", "stop"].contains(&mode) || !["0", "zstd", "gzip", "lzo"].contains(&compress) {
        anyhow::bail!("odd backup settings");
    }
    if notes.contains(['\0', '\n', '\r']) {
        anyhow::bail!("notes: one line please");
    }
    let mut c = format!("pvesh create /nodes/{node}/vzdump --vmid {vmid} --storage {storage} --mode {mode} --compress {compress} --remove 0");
    if !notes.is_empty() {
        c.push_str(&format!(" --notes-template {}", quote(notes)));
    }
    if protected {
        c.push_str(" --protected 1");
    }
    Ok(c)
}

/// Restore a backup into `target` (a new ID, or the guest itself with `force`).
pub fn restore_command(node: &str, ct: bool, target: u32, volid: &str, force: bool) -> Result<String> {
    check_node(node)?;
    if !volid_ok(volid) || target < 100 {
        anyhow::bail!("odd backup");
    }
    let mut c = if ct {
        format!("pvesh create /nodes/{node}/lxc --vmid {target} --ostemplate {} --restore 1", quote(volid))
    } else {
        format!("pvesh create /nodes/{node}/qemu --vmid {target} --archive {}", quote(volid))
    };
    if force {
        c.push_str(" --force 1");
    } else {
        // a copy next to the original: new MAC addresses
        c.push_str(" --unique 1");
    }
    Ok(c)
}

pub fn backup_volume_command(node: &str, volid: &str, act: &str) -> Result<String> {
    check_node(node)?;
    if !volid_ok(volid) {
        anyhow::bail!("odd backup");
    }
    let st = volid.split(':').next().unwrap_or("");
    let path = format!("/nodes/{node}/storage/{st}/content/{volid}");
    Ok(match act {
        "delete" => format!("pvesh delete {path}"),
        "protect" => format!("pvesh set {path} --protected 1"),
        "unprotect" => format!("pvesh set {path} --protected 0"),
        _ => anyhow::bail!("odd action"),
    })
}

/// Destroy a guest: its config, snapshots and the disks its config names, and
/// its place in backup jobs and HA. Backups stay. Without `force`, so Proxmox
/// itself refuses a running or protected one.
pub fn destroy_command(node: &str, ct: bool, vmid: u32) -> Result<String> {
    check_node(node)?;
    if vmid < 100 {
        anyhow::bail!("odd guest ID");
    }
    Ok(format!("pvesh delete /nodes/{node}/{}/{vmid} --purge 1 --destroy-unreferenced-disks 0", if ct { "lxc" } else { "qemu" }))
}

/// What destroying this guest erases, and what it only lets go of: whole disks
/// and folders of the server (paths), ISO images and volumes of other guests.
pub fn destroy_list(c: &GuestConf, vmid: u32) -> (Vec<GuestDisk>, Vec<GuestDisk>) {
    c.disks.iter().filter(|d| !d.cdrom).cloned().partition(|d| {
        let own = d.volume.split(['/', ':']).any(|p| {
            ["vm-", "base-", "subvol-", "basevol-"].iter().any(|k| p.strip_prefix(k).is_some_and(|r| r.split('-').next() == Some(vmid.to_string().as_str())))
        });
        !d.volume.starts_with('/') && own
    })
}

/// 'value' for the remote shell.
pub fn quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

/// The `pvesh set` command for a config change: only EDITABLE keys, with
/// the digest so Proxmox refuses it if the config changed in between.
pub fn set_command(node: &str, ct: bool, vmid: u32, set: &[(String, String)], delete: &[String], digest: &str) -> Result<String> {
    check_node(node)?;
    if set.is_empty() && delete.is_empty() {
        anyhow::bail!("nothing to change");
    }
    let mut cmd = format!("pvesh set /nodes/{node}/{}/{vmid}/config", if ct { "lxc" } else { "qemu" });
    for (k, v) in set {
        if !key_ok(k) {
            anyhow::bail!("{k} can't be changed from here");
        }
        if v.contains('\0') || (k != "description" && v.contains('\n')) {
            anyhow::bail!("{k}: invalid value");
        }
        cmd.push_str(&format!(" --{k} {}", quote(v)));
    }
    for k in delete {
        if !key_ok(k) {
            anyhow::bail!("{k} can't be changed from here");
        }
    }
    if !delete.is_empty() {
        cmd.push_str(&format!(" --delete {}", quote(&delete.join(","))));
    }
    if digest.chars().all(|c| c.is_ascii_hexdigit()) && !digest.is_empty() {
        cmd.push_str(&format!(" --digest {digest}"));
    }
    Ok(cmd)
}

/// Keys with a change waiting for a restart, from `…/pending`.
pub fn parse_pending(json: &str) -> Vec<String> {
    let Ok(Value::Array(a)) = serde_json::from_str::<Value>(json) else { return Vec::new() };
    a.iter()
        .filter(|x| x.get("pending").is_some() || x.get("delete").is_some())
        .filter_map(|x| x["key"].as_str().map(str::to_string))
        .filter(|k| k != "digest")
        .collect()
}

fn section<'a>(out: &'a str, name: &str) -> &'a str {
    let tag = format!("@@{name}\n");
    let Some(i) = out.find(&tag) else { return "" };
    let rest = &out[i + tag.len()..];
    &rest[..rest.find("\n@@").map(|j| j + 1).unwrap_or(rest.len())]
}

/// IPv4 / global IPv6 addresses from the agent's or the container's interface list.
pub fn parse_ips(json: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Ok(Value::Array(ifs)) = serde_json::from_str::<Value>(json) else { return out };
    for i in ifs {
        if i["name"].as_str() == Some("lo") {
            continue;
        }
        for a in i["ip-addresses"].as_array().into_iter().flatten() {
            let ip = a["ip-address"].as_str().unwrap_or("");
            if ip.is_empty() || ip.starts_with("127.") || ip == "::1" || ip.starts_with("fe80") || ip.starts_with("169.254.") {
                continue;
            }
            if !out.iter().any(|x: &String| x == ip) {
                out.push(ip.to_string());
            }
        }
    }
    out
}

impl Pve {
    pub fn guest_details(&self, g: &Guest) -> Result<GuestDetails> {
        check_node(&g.node)?;
        let ct = g.kind == Kind::Ct;
        let file = format!("/etc/pve/nodes/{}/{}/{}.conf", g.node, if ct { "lxc" } else { "qemu-server" }, g.vmid);
        let running = g.state == crate::backend::VmState::Running;
        let ips = match (running, ct) {
            (false, _) => ":".to_string(),
            (true, true) => format!("pvesh get /nodes/{}/lxc/{}/interfaces --output-format json 2>&1", g.node, g.vmid),
            (true, false) => format!("qm guest cmd {} network-get-interfaces 2>&1", g.vmid),
        };
        let api = format!("/nodes/{}/{}/{}", g.node, if ct { "lxc" } else { "qemu" }, g.vmid);
        let out = self.sh(&format!(
            "echo @@conf; cat {file}; echo @@ips; {ips}; echo; echo @@pci; lspci -D 2>/dev/null; echo @@usb; lsusb 2>/dev/null; \
             echo @@digest; pvesh get {api}/config --output-format json 2>/dev/null | grep -o '\"digest\":\"[0-9a-f]*\"'; \
             echo @@pending; pvesh get {api}/pending --output-format json 2>/dev/null; echo; echo @@end"
        ))?;
        let mut d = GuestDetails { conf: parse_conf(section(&out, "conf"), g.vmid, ct), ..Default::default() };
        d.digest = section(&out, "digest").trim().trim_start_matches("\"digest\":\"").trim_end_matches('"').to_string();
        d.pending = parse_pending(section(&out, "pending").trim());
        let ip_out = section(&out, "ips");
        d.ips = parse_ips(ip_out);
        if running && d.ips.is_empty() {
            d.ip_note = if ip_out.contains("No QEMU guest agent configured") {
                "Unknown: the QEMU guest agent is off for this VM (Options → QEMU Guest Agent)".into()
            } else if ip_out.contains("not running") || ip_out.contains("timeout") {
                "Unknown: the guest agent isn't running inside the VM".into()
            } else {
                "None reported".into()
            };
        }
        let wanted: Vec<String> = d.conf.passthrough.iter().filter(|p| p.0.starts_with("hostpci")).map(|p| p.1.split(',').next().unwrap_or("").to_string()).collect();
        d.pci = section(&out, "pci")
            .lines()
            .filter_map(|l| l.split_once(' ').map(|(a, b)| (a.to_string(), b.split_once(": ").map(|x| x.1).unwrap_or(b).to_string())))
            .filter(|(a, _)| wanted.iter().any(|w| !w.is_empty() && (a.starts_with(w.as_str()) || a.starts_with(&format!("0000:{w}")))))
            .collect();
        d.usb = section(&out, "usb")
            .lines()
            .filter_map(|l| {
                let rest = l.split_once(" ID ")?.1;
                let (id, name) = rest.split_once(' ').unwrap_or((rest, ""));
                Some((id.to_lowercase(), name.trim().to_string()))
            })
            .collect();
        Ok(d)
    }
}

impl Pve {
    /// Change settings of a guest. Returns what Proxmox said (a task id or nothing).
    pub fn set_config(&self, g: &Guest, set: &[(String, String)], delete: &[String], digest: &str) -> Result<String> {
        let cmd = set_command(&g.node, g.kind == Kind::Ct, g.vmid, set, delete, digest)?;
        Ok(self.sh(&format!("{cmd} 2>&1"))?.trim().to_string())
    }

    /// Take, roll back, delete or describe a snapshot (waits for the task).
    pub fn guest_snapshot(&self, g: &Guest, act: &SnapAct) -> Result<String> {
        let cmd = snap_command(&g.node, g.kind == Kind::Ct, g.vmid, act)?;
        Ok(self.sh(&format!("{cmd} 2>&1"))?.trim().to_string())
    }

    /// This guest's backups on every storage, the storages and the jobs.
    pub fn backups(&self, g: &Guest) -> Result<Backups> {
        check_node(&g.node)?;
        let n = &g.node;
        let out = self.sh(&format!(
            "echo @@list; for s in $(pvesh get /nodes/{n}/storage --content backup --enabled 1 --output-format json 2>/dev/null | grep -o '\"storage\":\"[^\"]*\"' | cut -d'\"' -f4); do \
             printf '%s\\t' \"$s\"; pvesh get /nodes/{n}/storage/$s/content --content backup --vmid {} --output-format json 2>/dev/null | tr -d '\\n'; echo; done; \
             echo @@jobs; pvesh get /cluster/backup --output-format json 2>/dev/null; echo; echo @@end",
            g.vmid
        ))?;
        Ok(parse_backups(&out, g.vmid))
    }

    /// Run a backup / restore / volume command and wait for it.
    pub fn run_task(&self, cmd: &str) -> Result<String> {
        let out = self.sh(&format!("{cmd} 2>&1; echo \"@@rc=$?\""))?;
        let (text, rc) = out.rsplit_once("@@rc=").unwrap_or((&out, "0"));
        if rc.trim() != "0" {
            anyhow::bail!("{}", text.trim().lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n"));
        }
        Ok(text.trim().to_string())
    }

    /// Destroy a guest, if it's still the one the user was shown.
    pub fn destroy(&self, g: &Guest, digest: &str) -> Result<()> {
        let cmd = destroy_command(&g.node, g.kind == Kind::Ct, g.vmid)?;
        if digest.is_empty() || self.guest_details(g)?.digest != digest {
            anyhow::bail!("its settings changed in the meantime, so nothing was deleted. Look at it again first");
        }
        self.run_task(&cmd).map(|_| ())
    }

    pub fn next_id(&self) -> Result<u32> {
        Ok(self.sh("pvesh get /cluster/nextid")?.trim().trim_matches('"').parse()?)
    }

    /// Change devices: the config change (with the digest), then any disk growth.
    pub fn change_devices(&self, g: &Guest, set: &[(String, String)], delete: &[String], digest: &str, grow: Option<(String, u32)>) -> Result<String> {
        let ct = g.kind == Kind::Ct;
        let mut cmds = Vec::new();
        if !set.is_empty() || !delete.is_empty() {
            cmds.push(set_command(&g.node, ct, g.vmid, set, delete, digest)?);
        }
        if let Some((disk, n)) = grow {
            cmds.push(resize_command(&g.node, ct, g.vmid, &disk, n)?);
        }
        if cmds.is_empty() {
            anyhow::bail!("nothing to change");
        }
        // stop at the first failure; its message is the output
        let script = cmds.iter().map(|c| format!("{c} 2>&1 || exit 1")).collect::<Vec<_>>().join("; ");
        Ok(self.sh(&script)?.trim().to_string())
    }

    /// Storages, ISO images and bridges of a node, for the device dialogs.
    pub fn choices(&self, node: &str) -> Result<Choices> {
        check_node(node)?;
        let out = self.sh(&format!(
            "echo @@st; pvesh get /nodes/{node}/storage --enabled 1 --output-format json 2>/dev/null; echo; \
             echo @@br; pvesh get /nodes/{node}/network --output-format json 2>/dev/null; echo; \
             echo @@iso; for s in $(pvesh get /nodes/{node}/storage --enabled 1 --content iso --output-format json 2>/dev/null | grep -o '\"storage\":\"[^\"]*\"' | cut -d'\"' -f4); do \
             pvesh get /nodes/{node}/storage/$s/content --content iso --output-format json 2>/dev/null; echo; done; echo @@end"
        ))?;
        Ok(parse_choices(&out))
    }
}

/// Name of a passed-through device, from the server's lspci / lsusb.
pub fn pass_name(d: &GuestDetails, slot: &str, v: &str) -> String {
    let first = v.split(',').next().unwrap_or("");
    if slot.starts_with("hostpci") {
        let addr = if first.starts_with("mapping=") { "" } else { first };
        let names: Vec<&str> = d.pci.iter().filter(|(a, _)| !addr.is_empty() && (a.starts_with(addr) || a.starts_with(&format!("0000:{addr}")))).map(|(_, n)| n.as_str()).collect();
        if names.is_empty() { "PCI device".into() } else { names.join(" + ") }
    } else {
        let id = opt(v, "host").to_lowercase();
        d.usb.iter().find(|(i, _)| *i == id).map(|(_, n)| n.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "USB device".into())
    }
}

fn yes(v: &str) -> &'static str {
    if v == "1" || v.starts_with("1,") || v.starts_with("enabled=1") { "Yes" } else { "No" }
}

pub fn os_label(ostype: &str) -> &str {
    match ostype {
        "l26" => "Linux (kernel 2.6 – 6.x)",
        "l24" => "Linux 2.4",
        "win11" => "Windows 11 / Server 2022+",
        "win10" => "Windows 10 / Server 2016–2019",
        "win8" => "Windows 8 / Server 2012",
        "win7" => "Windows 7 / Server 2008 R2",
        "wxp" | "w2k" | "w2k3" | "w2k8" | "wvista" => "Older Windows",
        "solaris" => "Solaris",
        "other" => "Other",
        o => o,
    }
}

pub fn vga_label(vga: &str) -> String {
    let t = vga.split(',').next().unwrap_or("");
    match t {
        "" | "std" => "Standard VGA".into(),
        "qxl" | "qxl2" | "qxl3" | "qxl4" => "SPICE (qxl)".into(),
        "virtio" => "VirtIO-GPU".into(),
        "virtio-gl" => "VirtIO-GPU with 3D (VirGL)".into(),
        "vmware" => "VMware compatible".into(),
        "cirrus" => "Cirrus".into(),
        "serial0" | "serial1" => "Serial terminal".into(),
        "none" => "None".into(),
        o => o.into(),
    }
}

pub fn boot_order(c: &GuestConf) -> String {
    let b = c.get("boot");
    if let Some(o) = b.strip_prefix("order=") {
        return o.replace(';', " → ");
    }
    // legacy "cdn" letters
    b.chars().map(|ch| match ch {
        'c' => "disk",
        'd' => "CD/DVD",
        'n' => "network",
        'a' => "floppy",
        _ => "",
    }).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" → ")
}

/// The Overview's detail sections.
pub fn overview(g: &Guest, d: &GuestDetails) -> Vec<Section> {
    let c = &d.conf;
    let ct = g.kind == Kind::Ct;
    let mut out = Vec::new();

    let mut s = Section::new(if ct { "Container" } else { "Virtual machine" }, "computer-symbolic");
    s.add("Name", if ct { c.get("hostname") } else { c.get("name") });
    s.add("ID", format!("{} {} on node {}", g.kind.short(), g.vmid, g.node));
    s.add("Notes", c.get("description"));
    s.add("Tags", c.get("tags").replace(';', ", "));
    if ct {
        s.add("Operating system", c.get("ostype"));
        s.add_note("Unprivileged", yes(c.get("unprivileged")), "Root inside is not root on the server");
        s.add("Features", c.get("features").replace(',', ", "));
    } else {
        s.add("Guest OS type", os_label(c.get("ostype")));
    }
    s.add_note(
        "Start at boot",
        yes(c.get("onboot")),
        c.get("startup").replace(',', ", ").replace("order=", "order ").replace("up=", "wait up ").replace("down=", "wait down "),
    );
    if g.template {
        s.add("Template", "Yes");
    }
    if !c.get("lock").is_empty() {
        s.add_note("Lock", c.get("lock"), "Proxmox is busy with it (backup, migration…)");
    }
    out.push(s);

    let mut s = Section::new("Processor", "processor-symbolic");
    let cores: u32 = c.get("cores").parse().unwrap_or(1);
    let sockets: u32 = c.get("sockets").parse().unwrap_or(1);
    s.add_note("vCPUs", (cores * sockets).to_string(), format!("{sockets} socket{} × {cores} core{}", if sockets == 1 { "" } else { "s" }, if cores == 1 { "" } else { "s" }));
    if !ct {
        let cpu = c.get("cpu").split(',').next().unwrap_or("");
        s.add_note(
            "CPU type",
            if cpu.is_empty() { "kvm64 (default)" } else { cpu },
            if cpu == "host" { "Host passthrough: the VM sees the real CPU" } else { "" },
        );
        s.add("NUMA", yes(c.get("numa")));
    }
    s.add("CPU limit", c.get("cpulimit"));
    s.add("CPU weight", c.get("cpuunits"));
    s.add("Pinned to CPUs", c.get("affinity"));
    out.push(s);

    let mut s = Section::new("Memory", "memory-symbolic");
    let mem: u64 = c.get("memory").parse().unwrap_or(0);
    s.add("Memory", bytes(mem << 20));
    if ct {
        s.add("Swap", bytes(c.get("swap").parse::<u64>().unwrap_or(0) << 20));
    } else {
        let b = c.get("balloon");
        s.add_note(
            "Ballooning",
            match b {
                "0" => "Off".to_string(),
                "" => "On".to_string(),
                v => format!("On, at least {}", bytes(v.parse::<u64>().unwrap_or(0) << 20)),
            },
            "Lets Proxmox take back RAM the guest doesn't use",
        );
        s.add("Huge pages", c.get("hugepages"));
    }
    out.push(s);

    if !ct {
        let mut s = Section::new("Boot and firmware", "drive-harddisk-system-symbolic");
        let uefi = c.get("bios") == "ovmf";
        let sb = opt(c.get("efidisk0"), "pre-enrolled-keys") == "1";
        s.add_note(
            "Firmware",
            if uefi { if sb { "UEFI with Secure Boot keys" } else { "UEFI" } } else { "BIOS (SeaBIOS)" },
            if uefi && !c.disks.iter().any(|x| x.slot.starts_with("efidisk")) { "No EFI disk: UEFI settings are lost at shutdown" } else { "" },
        );
        s.add("Machine", if c.get("machine").is_empty() { "i440fx (default)".to_string() } else { c.get("machine").to_string() });
        s.add("Boot order", boot_order(c));
        s.add("TPM", if c.disks.iter().any(|x| x.slot.starts_with("tpmstate")) { "Yes (v2.0)" } else { "No" });
        if !c.get("args").is_empty() {
            s.add_note("Extra QEMU arguments", "Set", "Custom args in the config: see the Config tab");
        }
        out.push(s);

        let mut s = Section::new("Display and agent", "video-display-symbolic");
        s.add("Display", vga_label(c.get("vga")));
        s.add_note("QEMU guest agent", yes(c.get("agent")), "Clean shutdown, IP addresses and file system freeze for backups");
        s.add("Tablet pointer", if c.get("tablet") == "0" { "No" } else { "Yes" });
        out.push(s);
    }

    let mut s = Section::new(if ct { "Storage" } else { "Disks" }, "drive-harddisk-symbolic");
    for k in c.disks.iter().filter(|k| !k.cdrom) {
        s.add_note(&k.slot, format!("{} · {}", k.volume.rsplit('/').next().filter(|_| k.volume.starts_with("/dev/")).map(|x| format!("whole disk {x}")).unwrap_or_else(|| k.volume.clone()), bytes(k.size)), crate::pve_info::opt_note(&k.opts));
    }
    for k in c.disks.iter().filter(|k| k.cdrom) {
        s.add(&k.slot, format!("CD/DVD: {}", k.volume.rsplit('/').next().unwrap_or(&k.volume)));
    }
    out.push(s);

    let mut s = Section::new("Network", "network-wired-symbolic");
    if g.state == crate::backend::VmState::Running {
        s.add_note("IP addresses", d.ips.join(", "), "");
        if d.ips.is_empty() {
            s.add("IP addresses", d.ip_note.clone());
        }
    }
    for n in &c.nics {
        let mut v = vec![format!("{} on {}", n.model, if n.bridge.is_empty() { "—" } else { &n.bridge })];
        if !n.ip.is_empty() {
            v.push(n.ip.clone());
        }
        let mut note = vec![format!("MAC {}", n.mac)];
        if !n.vlan.is_empty() {
            note.push(format!("VLAN {}", n.vlan));
        }
        if n.firewall {
            note.push("firewall on".into());
        }
        if n.disconnected {
            note.push("cable unplugged".into());
        }
        if !n.gw.is_empty() {
            note.push(format!("gateway {}", n.gw));
        }
        if !n.rate.is_empty() {
            note.push(format!("limited to {} MB/s", n.rate));
        }
        s.add_note(&if n.name.is_empty() { n.slot.clone() } else { format!("{} ({})", n.slot, n.name) }, v.join(" · "), note.join(" · "));
    }
    out.push(s);

    if !c.passthrough.is_empty() {
        let mut s = Section::new("Passthrough", "insert-link-symbolic");
        for (k, v) in &c.passthrough {
            s.add_note(k, pass_name(d, k, v), v.clone());
        }
        out.push(s);
    }
    if !c.snaps.is_empty() {
        let mut s = Section::new("Snapshots", "camera-photo-symbolic");
        s.add("Snapshots", c.snaps.len().to_string());
        s.add("Current state is based on", c.get("parent"));
        out.push(s);
    }
    out.retain(|s| !s.rows.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf_parts() {
        let raw = "#My%20server\nagent: 1\nbios: ovmf\nboot: order=scsi0;ide2;net0\ncores: 4\nefidisk0: local:100/vm-100-disk-0.raw,efitype=4m,pre-enrolled-keys=1,size=528K\n\
                   hostpci0: 0000:0e:00,pcie=1\nmemory: 8192\nname: web\nnet0: virtio=BC:24:11:00:00:01,bridge=vmbr0,firewall=1,tag=10\nparent: before\n\
                   scsi0: local:100/vm-100-disk-1.qcow2,size=32G\nusb0: host=046d:c52b\nvga: qxl\n\n[before]\n#first one\nmemory: 4096\nsnaptime: 1700000000\nvmstate: local:state\n";
        let c = parse_conf(raw, 100, false);
        assert_eq!(c.get("description"), "My server");
        assert_eq!(c.get("memory"), "8192");
        assert_eq!(c.disks.len(), 2);
        assert_eq!(c.nics[0], Nic { slot: "net0".into(), model: "virtio".into(), mac: "BC:24:11:00:00:01".into(), bridge: "vmbr0".into(), vlan: "10".into(), firewall: true, ..Default::default() });
        assert_eq!(c.passthrough.len(), 2);
        assert_eq!(c.snaps, vec![Snap { name: "before".into(), time: 1700000000, description: "first one".into(), parent: String::new(), vmstate: true }]);
        assert_eq!(boot_order(&c), "scsi0 → ide2 → net0");
        let ct = parse_conf("hostname: db\nnet0: name=eth0,bridge=vmbr0,gw=10.0.0.1,hwaddr=AA:BB:CC:DD:EE:FF,ip=10.0.0.5/24,type=veth\nrootfs: local:201/vm-201-disk-0.raw,size=8G\n", 201, true);
        assert_eq!((ct.nics[0].name.as_str(), ct.nics[0].ip.as_str(), ct.disks[0].slot.as_str()), ("eth0", "10.0.0.5/24", "rootfs"));
        let d = GuestDetails { conf: c, pci: vec![("0000:0e:00.0".into(), "ConnectX-3".into())], usb: vec![("046d:c52b".into(), "Logitech Unifying".into())], ..Default::default() };
        assert_eq!(pass_name(&d, "hostpci0", "0000:0e:00,pcie=1"), "ConnectX-3");
        assert_eq!(pass_name(&d, "usb0", "host=046d:c52b"), "Logitech Unifying");
        let g = crate::pve::parse_resources(r#"[{"type":"qemu","vmid":100,"name":"web","node":"pve","status":"stopped"}]"#).unwrap().guests.remove(0);
        let ov = overview(&g, &d);
        assert!(ov.iter().any(|s| s.title == "Passthrough"));
    }

    #[test]
    fn set_commands() {
        let c = set_command("pve", false, 250, &[("cores".into(), "8".into()), ("name".into(), "it's".into())], &["balloon".into()], "ab12").unwrap();
        assert_eq!(c, "pvesh set /nodes/pve/qemu/250/config --cores '8' --name 'it'\\''s' --delete 'balloon' --digest ab12");
        assert!(set_command("pve", true, 1, &[("args".into(), "x".into())], &[], "").is_err());
        assert!(set_command("pve", false, 1, &[("name".into(), "a\nb".into())], &[], "").is_err());
        assert!(set_command("p;x", false, 1, &[("cores".into(), "2".into())], &[], "").is_err());
        assert!(set_command("pve", false, 1, &[], &[], "").is_err());
        assert!(set_command("pve", false, 1, &[("cores".into(), "2".into())], &[], "zz;rm").unwrap().ends_with("'2'"));
        assert_eq!(parse_pending(r#"[{"key":"cores","value":6,"pending":8},{"key":"memory","value":4096},{"key":"balloon","delete":1}]"#), vec!["cores", "balloon"]);
    }

    #[test]
    fn device_edits() {
        assert!(device_key("scsi0") && device_key("net12") && device_key("mp3") && device_key("ide2"));
        assert!(!device_key("unused0") && !device_key("hostpci0") && !device_key("scsi") && !device_key("efidisk0") && !device_key("net123"));
        let c = set_command("pve", false, 1, &[("scsi1".into(), "local-lvm:32,discard=on".into())], &["net1".into()], "").unwrap();
        assert_eq!(c, "pvesh set /nodes/pve/qemu/1/config --scsi1 'local-lvm:32,discard=on' --delete 'net1'");
        assert!(set_command("pve", false, 1, &[], &["unused0".into()], "").is_err());
        assert_eq!(set_opt("local:1/a.qcow2,size=32G,ssd=1", "ssd", None), "local:1/a.qcow2,size=32G");
        assert_eq!(set_opt("local:1/a.qcow2,size=32G", "discard", Some("on")), "local:1/a.qcow2,size=32G,discard=on");
        assert_eq!(set_opt("virtio=AA,bridge=vmbr0,tag=5", "tag", Some("7")), "virtio=AA,bridge=vmbr0,tag=7");
        assert_eq!(set_first("virtio=AA,bridge=vmbr0", "e1000=AA"), "e1000=AA,bridge=vmbr0");
        assert_eq!(set_first("none,media=cdrom", "local:iso/d.iso"), "local:iso/d.iso,media=cdrom");
        assert_eq!(resize_command("pve", true, 2, "rootfs", 4).unwrap(), "pvesh set /nodes/pve/lxc/2/resize --disk rootfs --size '+4G'");
        assert!(resize_command("pve", false, 2, "net0", 4).is_err() && resize_command("pve", false, 2, "scsi0", 0).is_err());
        let c = parse_conf("ide2: none,media=cdrom\nnet0: virtio=AA,bridge=vmbr0\nscsi0: local:1/a,size=1G\n", 1, false);
        assert_eq!(free_slot(&c, "ide", 4, &[2, 0]).as_deref(), Some("ide0"));
        assert_eq!(free_slot(&c, "net", 32, &[]).as_deref(), Some("net1"));
        let out = "@@st\n[{\"storage\":\"local\",\"content\":\"iso,backup\",\"avail\":100,\"active\":1},{\"storage\":\"local-lvm\",\"content\":\"images,rootdir\",\"avail\":5,\"active\":1}]\n@@br\n[{\"iface\":\"vmbr0\",\"type\":\"bridge\"},{\"iface\":\"eno1\",\"type\":\"eth\"}]\n@@iso\n[{\"volid\":\"local:iso/b.iso\"},{\"volid\":\"local:iso/A.iso\"}]\n\n@@end\n";
        let ch = parse_choices(out);
        assert_eq!(ch.stores.len(), 2);
        assert_eq!(ch.bridges, vec!["vmbr0".to_string()]);
        assert_eq!(ch.isos, vec!["local:iso/A.iso".to_string(), "local:iso/b.iso".to_string()]);
    }

    #[test]
    fn destroying() {
        assert_eq!(destroy_command("pve", false, 100).unwrap(), "pvesh delete /nodes/pve/qemu/100 --purge 1 --destroy-unreferenced-disks 0");
        assert_eq!(destroy_command("pve", true, 105).unwrap(), "pvesh delete /nodes/pve/lxc/105 --purge 1 --destroy-unreferenced-disks 0");
        assert!(destroy_command("pve;x", false, 100).is_err() && destroy_command("pve", false, 0).is_err());
        let c = parse_conf(
            "scsi0: local-lvm:vm-100-disk-0,size=32G\nscsi1: /dev/disk/by-id/ata-X,size=8T\nide2: local:iso/a.iso,media=cdrom\n\
             sata0: local:100/vm-100-disk-1.qcow2,size=4G\nscsi2: local-lvm:vm-1001-disk-0,size=1G\nunused0: local-lvm:vm-100-disk-9\n\
             scsi3: local:90/base-90-disk-0.qcow2/100/vm-100-disk-3.qcow2,size=2G\n",
            100,
            false,
        );
        let slots = |v: &[GuestDisk]| v.iter().map(|d| d.slot.clone()).collect::<Vec<_>>();
        let (gone, kept) = destroy_list(&c, 100);
        assert_eq!(slots(&gone), ["scsi0", "sata0", "unused0", "scsi3"]);
        assert_eq!(slots(&kept), ["scsi1", "scsi2"]);
        let c = parse_conf("rootfs: tank:subvol-105-disk-0,size=8G\nmp0: /tank/media,mp=/media\n", 105, true);
        let (gone, kept) = destroy_list(&c, 105);
        assert_eq!((slots(&gone), slots(&kept)), (vec!["rootfs".to_string()], vec!["mp0".to_string()]));
    }

    #[test]
    fn snapshots() {
        assert!(snap_name_ok("before_update") && snap_name_ok("a1"));
        assert!(!snap_name_ok("1abc") && !snap_name_ok("a") && !snap_name_ok("a-b") && !snap_name_ok("a b") && !snap_name_ok("current") && !snap_name_ok("a;rm"));
        let t = |a: SnapAct, ct| snap_command("pve", ct, 100, &a).unwrap();
        assert_eq!(t(SnapAct::Take("s1".into(), "it's ok".into(), true), false), "pvesh create /nodes/pve/qemu/100/snapshot --snapname s1 --description 'it'\\''s ok' --vmstate 1");
        assert_eq!(t(SnapAct::Take("s1".into(), "".into(), true), true), "pvesh create /nodes/pve/lxc/100/snapshot --snapname s1");
        assert_eq!(t(SnapAct::Rollback("s1".into(), true), false), "pvesh create /nodes/pve/qemu/100/snapshot/s1/rollback --start 1");
        assert_eq!(t(SnapAct::Delete("s1".into()), true), "pvesh delete /nodes/pve/lxc/100/snapshot/s1");
        assert_eq!(t(SnapAct::Describe("s1".into(), "x".into()), false), "pvesh set /nodes/pve/qemu/100/snapshot/s1/config --description 'x'");
        assert!(snap_command("pve", false, 1, &SnapAct::Delete("../x".into())).is_err());
        assert!(snap_command("pve", false, 1, &SnapAct::Take("ok".into(), "a\nb".into(), false)).is_err());
    }

    #[test]
    fn backups() {
        assert!(volid_ok("iSo:backup/vzdump-qemu-102-2026_12_12-09_30_00.vma.zst"));
        assert!(!volid_ok("iSo:backup/../x") && !volid_ok("x") && !volid_ok("a:b c") && !volid_ok("a:b;rm"));
        assert_eq!(
            backup_command("pve", 102, "iSo", "snapshot", "zstd", "{{guestname}} it's", true).unwrap(),
            "pvesh create /nodes/pve/vzdump --vmid 102 --storage iSo --mode snapshot --compress zstd --remove 0 --notes-template '{{guestname}} it'\\''s' --protected 1"
        );
        assert!(backup_command("pve", 1, "a;b", "snapshot", "zstd", "", false).is_err());
        assert_eq!(restore_command("pve", false, 105, "l:backup/a.vma.zst", false).unwrap(), "pvesh create /nodes/pve/qemu --vmid 105 --archive 'l:backup/a.vma.zst' --unique 1");
        assert_eq!(restore_command("pve", true, 201, "l:backup/a.tar.zst", true).unwrap(), "pvesh create /nodes/pve/lxc --vmid 201 --ostemplate 'l:backup/a.tar.zst' --restore 1 --force 1");
        assert_eq!(backup_volume_command("pve", "iSo:backup/a.vma", "delete").unwrap(), "pvesh delete /nodes/pve/storage/iSo/content/iSo:backup/a.vma");
        let out = "@@list\niSo\t[{\"volid\":\"iSo:backup/a.vma.zst\",\"vmid\":102,\"ctime\":5,\"size\":10,\"protected\":1},{\"volid\":\"iSo:backup/b.vma.zst\",\"vmid\":103,\"ctime\":6}]\nlocal\t[]\n@@jobs\n[{\"all\":1,\"exclude\":\"103\",\"schedule\":\"sun 01:00\",\"storage\":\"iSo\"},{\"vmid\":\"100,102\",\"schedule\":\"daily\",\"enabled\":0}]\n@@end\n";
        let b = parse_backups(out, 102);
        assert_eq!(b.list.len(), 1);
        assert!(b.list[0].protected);
        assert_eq!(b.stores, vec!["iSo".to_string(), "local".to_string()]);
        assert_eq!(b.jobs.len(), 2);
        assert!(!b.jobs[1].enabled);
        assert_eq!(parse_backups(out, 103).jobs.len(), 0);
    }

    #[test]
    fn ips() {
        let j = r#"[{"name":"lo","ip-addresses":[{"ip-address":"127.0.0.1"}]},{"name":"eth0","ip-addresses":[{"ip-address":"10.10.1.8"},{"ip-address":"fe80::1"},{"ip-address":"2a02::5"}]}]"#;
        assert_eq!(parse_ips(j), vec!["10.10.1.8".to_string(), "2a02::5".to_string()]);
    }
}
