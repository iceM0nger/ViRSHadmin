//! Tools for a Proxmox guest's drives, run on the server over SSH:
//! qemu-img info / check, partitions through a read-only qemu-nbd,
//! per-drive I/O counters, trim through the guest, and moving a drive
//! to another storage or format.

use std::collections::HashMap;

use anyhow::Result;
use serde_json::Value;

use crate::pve::{Guest, Kind, Pve, check_node};
use crate::pve_guest::{quote, volid_ok};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DiskInfo {
    /// where it is on the server
    pub path: String,
    pub format: String,
    pub virtual_size: u64,
    /// space it takes on the storage
    pub actual_size: u64,
    /// qcow2 internal snapshots
    pub snapshots: usize,
    pub backing: String,
    /// false: an LVM volume that only exists while the guest runs
    pub active: bool,
}

pub fn info_command(volid: &str) -> Result<String> {
    if !volid_ok(volid) {
        anyhow::bail!("odd volume");
    }
    Ok(format!(
        "p=$(pvesm path {v}) && echo \"@@path $p\" && if [ -e \"$p\" ]; then qemu-img info -U --output=json \"$p\"; \
         else echo @@inactive; lvs --units b --nosuffix --noheadings -o lv_size,data_percent \"${{p#/dev/}}\" 2>/dev/null; fi",
        v = quote(volid)
    ))
}

pub fn parse_info(out: &str) -> Option<DiskInfo> {
    let path = out.lines().find_map(|l| l.strip_prefix("@@path "))?.trim().to_string();
    if let Some(i) = out.find("@@inactive") {
        let n: Vec<f64> = out[i..].lines().nth(1).unwrap_or("").split_whitespace().filter_map(|x| x.parse().ok()).collect();
        let size = n.first().copied().unwrap_or(0.0) as u64;
        let used = n.get(1).map(|p| (size as f64 * p / 100.0) as u64).unwrap_or(size);
        return Some(DiskInfo { path, format: "raw".into(), virtual_size: size, actual_size: used, active: false, ..Default::default() });
    }
    let json = &out[out.find('{')?..];
    let v: Value = serde_json::from_str(json.trim()).ok()?;
    Some(DiskInfo {
        path,
        format: v["format"].as_str().unwrap_or("").into(),
        virtual_size: v["virtual-size"].as_u64().unwrap_or(0),
        actual_size: v["actual-size"].as_u64().unwrap_or(0),
        snapshots: v["snapshots"].as_array().map(|a| a.len()).unwrap_or(0),
        backing: v["backing-filename"].as_str().unwrap_or("").into(),
        active: true,
    })
}

fn path_ok(p: &str) -> bool {
    p.starts_with('/') && !p.contains("..") && !p.contains(['\'', '\n', '\0'])
}

fn fmt_ok(f: &str) -> bool {
    ["qcow2", "raw", "vmdk", "qed", "vpc", "vhdx"].contains(&f)
}

/// Partitions and file systems, read through a read-only qemu-nbd that's
/// always disconnected again.
pub fn parts_command(path: &str, format: &str) -> Result<String> {
    if !path_ok(path) || !fmt_ok(format) {
        anyhow::bail!("odd disk");
    }
    Ok(format!(
        "modprobe nbd max_part=16 2>/dev/null; dev=''; for n in $(seq 0 15); do s=/sys/block/nbd$n; [ -e $s ] || continue; \
         if [ \"$(cat $s/size)\" = 0 ] && [ ! -e $s/pid ]; then dev=/dev/nbd$n; break; fi; done; \
         [ -n \"$dev\" ] || {{ echo 'No free nbd device on the server'; exit 1; }}; \
         trap 'qemu-nbd -d $dev >/dev/null 2>&1' EXIT; \
         qemu-nbd -r --force-share -f {format} -c $dev {p} || exit 1; sleep 1; \
         echo @@parts; lsblk -bnP -o NAME,SIZE,FSTYPE,LABEL,PARTTYPENAME $dev",
        p = quote(path)
    ))
}

/// One partition (or the whole disk) from lsblk -P.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Part {
    pub name: String,
    pub size: u64,
    pub fstype: String,
    pub label: String,
    pub kind: String,
}

pub fn parse_parts(out: &str) -> Vec<Part> {
    let Some(i) = out.find("@@parts") else { return Vec::new() };
    let get = |l: &str, k: &str| -> String {
        let tag = format!("{k}=\"");
        l.find(&tag).map(|i| &l[i + tag.len()..]).and_then(|r| r.split('"').next()).unwrap_or("").to_string()
    };
    out[i..]
        .lines()
        .skip(1)
        .filter(|l| l.contains("NAME="))
        .map(|l| Part { name: get(l, "NAME"), size: get(l, "SIZE").parse().unwrap_or(0), fstype: get(l, "FSTYPE"), label: get(l, "LABEL"), kind: get(l, "PARTTYPENAME") })
        .collect()
}

/// qemu-img check (read only), or with repair.
pub fn check_command(path: &str, repair: bool) -> Result<String> {
    if !path_ok(path) {
        anyhow::bail!("odd disk");
    }
    Ok(format!("qemu-img check {}-f qcow2 {}", if repair { "-r all " } else { "" }, quote(path)))
}

/// Trim the guest's free space (VMs through the guest agent).
pub fn trim_command(ct: bool, vmid: u32) -> String {
    if ct { format!("pct fstrim {vmid}") } else { format!("qm guest cmd {vmid} fstrim") }
}

/// What the guest agent's fstrim gave back, one line per file system.
pub fn trim_summary(out: &str) -> String {
    let Some(v) = out.find('{').and_then(|i| serde_json::from_str::<Value>(out[i..].trim()).ok()) else { return out.trim().to_string() };
    let lines: Vec<String> = v["paths"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|p| {
                    let path = p["path"].as_str().unwrap_or("?");
                    match (p["trimmed"].as_u64(), p["error"].as_str()) {
                        (_, Some(e)) => format!("{path} · {e}"),
                        (Some(n), _) => format!("{path} · {} given back", crate::hostinfo::bytes(n)),
                        _ => format!("{path} · done"),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    if lines.is_empty() { "Done.".into() } else { lines.join("\n") }
}

/// Check and repair a container volume's file system (container off).
pub fn fsck_command(vmid: u32, slot: &str) -> Result<String> {
    if !(slot == "rootfs" || crate::pve_guest::device_key(slot) && slot.starts_with("mp")) {
        anyhow::bail!("odd volume");
    }
    Ok(format!("pct fsck {vmid} --device {slot}"))
}

/// Move a drive to another storage, optionally in another format.
pub fn move_command(ct: bool, vmid: u32, slot: &str, storage: &str, format: &str, delete_old: bool) -> Result<String> {
    let st_ok = !storage.is_empty() && storage.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    if !st_ok || !(crate::pve_guest::device_key(slot) || slot == "rootfs") || slot.starts_with("net") || (!format.is_empty() && !fmt_ok(format)) {
        anyhow::bail!("odd move");
    }
    let del = if delete_old { 1 } else { 0 };
    Ok(if ct {
        format!("pct move-volume {vmid} {slot} {storage} --delete {del}")
    } else {
        let f = if format.is_empty() { String::new() } else { format!(" --format {format}") };
        format!("qm disk move {vmid} {slot} {storage}{f} --delete {del}")
    })
}

/// Read / written bytes per drive of a running VM (from status/current).
pub fn parse_blockstat(json: &str) -> HashMap<String, (u64, u64)> {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return HashMap::new() };
    v["blockstat"]
        .as_object()
        .map(|o| o.iter().map(|(k, s)| (k.clone(), (s["rd_bytes"].as_u64().unwrap_or(0), s["wr_bytes"].as_u64().unwrap_or(0)))).collect())
        .unwrap_or_default()
}

impl Pve {
    pub fn disk_info(&self, volid: &str) -> Result<DiskInfo> {
        let out = self.run_task(&info_command(volid)?)?;
        parse_info(&out).ok_or_else(|| anyhow::anyhow!("qemu-img gave no info"))
    }

    pub fn disk_parts(&self, path: &str, format: &str) -> Result<Vec<Part>> {
        Ok(parse_parts(&self.run_task(&parts_command(path, format)?)?))
    }

    pub fn drive_io(&self, g: &Guest) -> Result<HashMap<String, (u64, u64)>> {
        check_node(&g.node)?;
        if g.kind == Kind::Ct {
            return Ok(HashMap::new());
        }
        Ok(parse_blockstat(&self.sh(&format!("pvesh get /nodes/{}/qemu/{}/status/current --output-format json", g.node, g.vmid))?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_tools() {
        assert!(info_command("local:100/vm-100-disk-1.qcow2").unwrap().starts_with("p=$(pvesm path 'local:100/vm-100-disk-1.qcow2') && echo \"@@path $p\" && if [ -e \"$p\" ]; then qemu-img info -U"));
        assert!(info_command("x;rm").is_err());
        let i = parse_info("@@path /var/lib/vz/images/100/a.qcow2\n{\"format\":\"qcow2\",\"virtual-size\":100,\"actual-size\":40,\"snapshots\":[{},{}]}\n").unwrap();
        assert_eq!((i.format.as_str(), i.virtual_size, i.actual_size, i.snapshots), ("qcow2", 100, 40, 2));
        let i = parse_info("@@path /dev/vg/vm-1-disk-0\n@@inactive\n  1000 \n").unwrap();
        assert!(!i.active && i.virtual_size == 1000 && i.actual_size == 1000);
        let i = parse_info("@@path /dev/vg/vm-1-disk-0\n@@inactive\n  1000 25.00\n").unwrap();
        assert_eq!(i.actual_size, 250);
        assert!(parts_command("/x/a.qcow2", "qcow2").unwrap().contains("qemu-nbd -r --force-share -f qcow2 -c $dev '/x/a.qcow2'"));
        assert!(parts_command("/x/a'b", "qcow2").is_err() && parts_command("/x/a", "evil").is_err());
        let p = parse_parts("junk\n@@parts\nNAME=\"nbd0\" SIZE=\"100\" FSTYPE=\"\" LABEL=\"\" PARTTYPENAME=\"\"\nNAME=\"nbd0p1\" SIZE=\"60\" FSTYPE=\"ext4\" LABEL=\"root fs\" PARTTYPENAME=\"Linux filesystem\"\n");
        assert_eq!(p.len(), 2);
        assert_eq!((p[1].fstype.as_str(), p[1].label.as_str(), p[1].size), ("ext4", "root fs", 60));
        assert_eq!(check_command("/x/a.qcow2", true).unwrap(), "qemu-img check -r all -f qcow2 '/x/a.qcow2'");
        assert_eq!(move_command(false, 101, "scsi0", "local-lvm", "raw", false).unwrap(), "qm disk move 101 scsi0 local-lvm --format raw --delete 0");
        assert_eq!(move_command(true, 201, "rootfs", "local", "", true).unwrap(), "pct move-volume 201 rootfs local --delete 1");
        assert!(move_command(false, 1, "net0", "x", "", false).is_err() && move_command(false, 1, "scsi0", "a;b", "", false).is_err());
        assert_eq!(fsck_command(201, "mp0").unwrap(), "pct fsck 201 --device mp0");
        assert!(fsck_command(201, "scsi0").is_err());
        assert_eq!(trim_summary(r#"{"paths":[{"path":"/","trimmed":2147483648},{"path":"/boot","error":"not supported"}]}"#), "/ · 2.0 GiB given back\n/boot · not supported");
        assert_eq!(trim_summary("/: 1.2 GiB trimmed\n"), "/: 1.2 GiB trimmed");
        let b = parse_blockstat(r#"{"blockstat":{"scsi0":{"rd_bytes":5,"wr_bytes":7}}}"#);
        assert_eq!(b["scsi0"], (5, 7));
    }
}
