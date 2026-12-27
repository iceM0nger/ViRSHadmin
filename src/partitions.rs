//! Give a VM disk's partitions other sizes. The disk itself is only read:
//! virt-resize builds a new image with the partitions in their new places,
//! and the VM is pointed at that one. Shrinking a file system has to happen
//! before the copy, so it's done on a throwaway qcow2 layer over the old disk.

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use crate::hostinfo::bytes as human;
use crate::vdisk::{self, Img, explain, free_in, guestfish, guestfs_env, last_sector, parse_filesystems, qinfo};

pub const MIB: u64 = 1 << 20;
pub const NEEDS: &str = "This needs virt-resize: pala -S guestfs-tools";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Part {
    pub num: u32,
    /// bytes
    pub start: u64,
    pub size: u64,
    /// ext4, ntfs, swap, crypto_LUKS…; empty: nothing known on it
    pub fs: String,
    /// where the guest mounts it ("/", "/home"), if its fstab says
    pub mount: String,
    pub label: String,
    /// the GPT partition's own name
    pub name: String,
    pub used: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Table {
    /// gpt or msdos
    pub kind: String,
    pub size: u64,
    pub sector: u64,
    pub parts: Vec<Part>,
}

impl Part {
    pub fn can_grow(&self) -> bool {
        self.can_shrink_fs() || self.fs == "xfs"
    }

    fn can_shrink_fs(&self) -> bool {
        matches!(self.fs.as_str(), "ext2" | "ext3" | "ext4" | "btrfs" | "ntfs")
    }

    /// The smallest size offered: what's used, plus room to work in.
    pub fn min(&self) -> u64 {
        match self.used {
            Some(u) if self.can_shrink_fs() => ((u + u / 6 + 512 * MIB).div_ceil(MIB) * MIB).min(self.size),
            _ => self.size,
        }
    }
}

impl Table {
    /// What all partitions together may take. Each one starts on a whole MiB,
    /// which can cost up to one per partition.
    pub fn capacity(&self) -> u64 {
        let first = self.parts.iter().map(|p| p.start).min().unwrap_or(MIB);
        let end = (last_sector(self.size, self.sector, self.kind == "gpt") + 1) * self.sector.max(1);
        end.saturating_sub(first).saturating_sub(self.parts.len() as u64 * MIB)
    }

    /// Bytes left with these new sizes; negative when it's too much.
    pub fn left(&self, sizes: &[(u32, u64)]) -> i64 {
        let sum: u64 = self.parts.iter().map(|p| new_size(p, sizes)).sum();
        self.capacity() as i64 - sum as i64
    }

    /// Room the throwaway layer can take: shrinking moves what lies past the new end.
    fn moving(&self, sizes: &[(u32, u64)]) -> u64 {
        self.parts.iter().map(|p| p.size.saturating_sub(new_size(p, sizes)).min(p.used.unwrap_or(0))).sum()
    }

    /// Why these sizes can't be, if they can't.
    pub fn refuse(&self, sizes: &[(u32, u64)]) -> Option<String> {
        if sizes.iter().any(|(n, _)| !self.parts.iter().any(|p| p.num == *n)) {
            return Some("the disk doesn't have that partition".into());
        }
        let changed: Vec<&Part> = self.parts.iter().filter(|p| new_size(p, sizes) != p.size).collect();
        if changed.is_empty() {
            return Some("nothing to change".into());
        }
        for p in changed {
            let to = new_size(p, sizes);
            if !p.can_grow() {
                return Some(format!("partition {} ({}) can't be resized", p.num, if p.fs.is_empty() { "unknown content" } else { &p.fs }));
            }
            if to < p.min() {
                return Some(format!("partition {} can't be smaller than {}", p.num, human(p.min())));
            }
        }
        let left = self.left(sizes);
        (left < 0).then(|| format!("that's {} more than the disk has", human(left.unsigned_abs())))
    }
}

/// The size `p` gets: a new one, in whole MiB, or the one it has.
fn new_size(p: &Part, sizes: &[(u32, u64)]) -> u64 {
    sizes.iter().find(|s| s.0 == p.num).map_or(p.size, |s| if s.1 == p.size { p.size } else { s.1 / MIB * MIB })
}

/// Read-only look at the partitions, their file systems and mount points.
pub fn read(img: &Img) -> Result<Table> {
    let mut s = String::from("run\necho @@type\n-part-get-parttype /dev/sda\necho @@size\n-blockdev-getsize64 /dev/sda\necho @@ss\n-blockdev-getss /dev/sda\necho @@parts\n-part-list /dev/sda\necho @@fs\n-list-filesystems\n");
    for n in 1..=16 {
        let d = format!("/dev/sda{n}");
        s.push_str(&format!(
            "echo @@vfs{n}\n-vfs-type {d}\necho @@uuid{n}\n-vfs-uuid {d}\necho @@label{n}\n-vfs-label {d}\necho @@name{n}\n-part-get-name /dev/sda {n}\necho @@mbr{n}\n-part-get-mbr-part-type /dev/sda {n}\necho @@use{n}\n-mount-ro {d} /\n-statvfs /\necho @@tab{n}\n-cat /etc/fstab\n-cat /@/etc/fstab\n-umount-all\n"
        ));
    }
    s.push_str("echo @@end\n");
    parse(&guestfish(img, false, &s)?)
}

pub fn parse(out: &str) -> Result<Table> {
    let section = |name: &str| -> String {
        let body = out.split(&format!("@@{name}\n")).nth(1).map(|r| r.split("@@").next().unwrap_or("")).unwrap_or("");
        body.lines().filter(|l| !l.contains("error:")).collect::<Vec<_>>().join("\n").trim().to_string()
    };
    // one value: an error can run over several lines, so then it's nothing at all
    let value = |name: &str| -> String {
        let body = out.split(&format!("@@{name}\n")).nth(1).map(|r| r.split("@@").next().unwrap_or("")).unwrap_or("");
        if body.contains("error:") { String::new() } else { body.trim().to_string() }
    };
    let mut t = Table { kind: section("type"), size: section("size").parse().unwrap_or(0), sector: section("ss").parse().unwrap_or(512), parts: Vec::new() };
    let fss = parse_filesystems(&section("fs"));
    let num = |text: &str, key: &str| text.lines().find_map(|l| l.trim().strip_prefix(key)?.trim().parse::<u64>().ok());
    for block in section("parts").split('}') {
        let (Some(n), Some(start), Some(size)) = (num(block, "part_num:"), num(block, "part_start:"), num(block, "part_size:")) else { continue };
        let vfs = value(&format!("vfs{n}"));
        let fs = fss.iter().find(|f| f.0 == format!("/dev/sda{n}")).map(|f| f.1.clone()).unwrap_or(vfs);
        let us = section(&format!("use{n}"));
        let used = match (num(&us, "frsize:"), num(&us, "blocks:"), num(&us, "bfree:")) {
            (Some(f), Some(b), Some(free)) if b > 0 => Some(b.saturating_sub(free) * f),
            _ => None,
        };
        if t.kind == "msdos" && (n > 4 || matches!(section(&format!("mbr{n}")).as_str(), "extended" | "logical")) {
            bail!("this disk has an extended MBR partition, and those can't be rearranged from here: use a GParted live ISO in the VM");
        }
        t.parts.push(Part { num: n as u32, start, size, fs, used, label: value(&format!("label{n}")), name: value(&format!("name{n}")), mount: String::new() });
    }
    if t.parts.is_empty() || !matches!(t.kind.as_str(), "gpt" | "msdos") {
        bail!("There are no partitions on this disk (or not in a GPT / MBR table)");
    }
    t.parts.sort_by_key(|p| p.start);
    // mount points from any fstab on the disk
    let tabs: String = t.parts.iter().map(|p| section(&format!("tab{}", p.num)) + "\n").collect();
    for p in &mut t.parts {
        let uuid = value(&format!("uuid{}", p.num));
        p.mount = tabs
            .lines()
            .filter_map(|l| {
                let mut w = l.split_whitespace();
                let (what, at) = (w.next()?.trim_matches('"').replace("=\"", "="), w.next()?);
                let hit = (!uuid.is_empty() && what.eq_ignore_ascii_case(&format!("UUID={uuid}")))
                    || (!p.label.is_empty() && what == format!("LABEL={}", p.label))
                    || (!p.name.is_empty() && what == format!("PARTLABEL={}", p.name))
                    || ["/dev/vda", "/dev/sda"].iter().any(|d| what == format!("{d}{}", p.num));
                (hit && at.starts_with('/')).then(|| at.to_string())
            })
            .min_by_key(|m| m.len())
            .unwrap_or_default();
    }
    Ok(t)
}

/// A new, empty file that disappears again unless it's kept.
struct Fresh(PathBuf, bool);

impl Fresh {
    fn new(p: PathBuf) -> Result<Fresh> {
        std::fs::OpenOptions::new().write(true).create_new(true).open(&p).with_context(|| format!("making {}", p.display()))?;
        Ok(Fresh(p, false))
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        if !self.1 {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

fn qemu_img(args: &[&str]) -> Result<()> {
    let out = Command::new("qemu-img").args(args).output().context("running qemu-img")?;
    if !out.status.success() {
        bail!("{}", explain(&String::from_utf8_lossy(&out.stderr)));
    }
    Ok(())
}

/// guestfish lines that make the file system on `p` `to` bytes big.
fn shrink_script(p: &Part, to: u64) -> String {
    let d = format!("/dev/sda{}", p.num);
    match p.fs.as_str() {
        "btrfs" => format!("mount {d} /\nbtrfs-filesystem-resize / size:{to}\numount /\n"),
        "ntfs" => format!("ntfsresize {d} size:{to}\n"),
        _ => format!("e2fsck-f {d}\nresize2fs-size {d} {to}\n"),
    }
}

/// guestfish lines that make the file system fill its new partition.
fn fill_script(p: &Part, shrunk: bool) -> String {
    let d = format!("/dev/sda{}", p.num);
    match p.fs.as_str() {
        "btrfs" => format!("mount {d} /\nbtrfs-filesystem-resize /\numount /\n"),
        "xfs" => format!("mount {d} /\nxfs-growfs /\numount /\n"),
        // the shrinking left it marked "check me", which would stop this
        "ntfs" => format!("ntfsresize {d}{}\n", if shrunk { " force:true" } else { "" }),
        _ => format!("e2fsck-f {d}\nresize2fs {d}\n"),
    }
}

/// Did the copy come out as asked? Says what's wrong if not.
pub fn compare(old: &Table, new: &Table, sizes: &[(u32, u64)]) -> Result<()> {
    if old.parts.len() != new.parts.len() || old.kind != new.kind {
        bail!("the new disk doesn't have the same partitions");
    }
    let mut moved = false;
    for (a, b) in old.parts.iter().zip(&new.parts) {
        let want = new_size(a, sizes);
        // an NTFS that waits for its check doesn't tell its label
        let label = a.label == b.label || (a.fs == "ntfs" && b.label.is_empty());
        // some systems find their partitions by name
        let name = a.name.is_empty() || a.name == b.name;
        if a.num != b.num || a.fs != b.fs || !label || !name {
            bail!("partition {} came out different", a.num);
        }
        if b.size < want || b.size > want + MIB {
            bail!("partition {} is {} instead of {}", a.num, human(b.size), human(want));
        }
        if a.used.is_some() != b.used.is_some() {
            bail!("the file system on partition {} doesn't open any more", a.num);
        }
        // boot loaders know these by their place
        if !moved && a.start != b.start {
            bail!("partition {} moved, and it shouldn't have", a.num);
        }
        moved |= want != a.size;
    }
    Ok(())
}

/// Free space kept next to the new disk. When the drive is full, the helper VM
/// just stops and waits, so that must never happen.
const SPARE: u64 = 512 * MIB;

fn full(dir: &Path) -> anyhow::Error {
    anyhow!("{} ran out of space, so this was stopped. The VM keeps its old disk, which is unchanged. Free some space and try again", dir.display())
}

/// Build `dest`: the disk `img` with the partitions at their new `sizes`.
pub fn apply(img: &Img, sizes: &[(u32, u64)], dest: &Path, progress: &(dyn Fn(f64) + Sync)) -> Result<String> {
    let q = qinfo(img)?;
    if q.snapshots > 0 {
        bail!("this image has {} internal snapshot(s), and they can't come along: delete them on the Snapshots tab first", q.snapshots);
    }
    let from = if img.format.is_empty() { q.format.clone() } else { img.format.clone() };
    let old = read(img)?;
    if let Some(why) = old.refuse(sizes) {
        bail!("{why}");
    }
    let dir = dest.parent().ok_or_else(|| anyhow!("no folder"))?;
    let need = q.actual_size + old.moving(sizes) + SPARE;
    if let Some(free) = free_in(dir).filter(|f| *f < need) {
        bail!("not enough room in {}: needs about {}, {} free", dir.display(), human(need), human(free));
    }
    progress(2.0);
    let path = std::fs::canonicalize(&img.path).with_context(|| img.path.clone())?.to_string_lossy().to_string();
    let mut new = Fresh::new(dest.to_path_buf())?;
    let changed: Vec<(&Part, u64)> = old.parts.iter().map(|p| (p, new_size(p, sizes))).filter(|(p, to)| *to != p.size).collect();

    // shrink on a layer over the old disk, so that one isn't written to
    let shrink: String = changed.iter().filter(|(p, to)| *to < p.size).map(|(p, to)| shrink_script(p, *to)).collect();
    let layer = if shrink.is_empty() {
        None
    } else {
        let l = Fresh::new(PathBuf::from(format!("{}.work", dest.display())))?;
        qemu_img(&["create", "-q", "-f", "qcow2", "-b", &path, "-F", &from, &l.0.to_string_lossy()])?;
        guestfish(&Img { path: l.0.to_string_lossy().to_string(), format: "qcow2".into() }, true, &format!("run\n{shrink}")).context("making a file system smaller")?;
        Some(l)
    };
    progress(10.0);

    let out = dest.to_string_lossy().to_string();
    qemu_img(&["create", "-q", "-f", &from, &out, &q.virtual_size.to_string()])?;
    let mut c = Command::new("sh");
    c.arg("-c").arg("exec \"$@\" 2>&1").arg("sh").arg("virt-resize");
    c.args(["--machine-readable", "--no-expand-content", "--no-extra-partition", "--align-first", "never", "--alignment", "2048"]);
    c.arg("--format").arg(if layer.is_some() { "qcow2" } else { &from }).arg("--output-format").arg(&from);
    for (p, to) in &changed {
        c.arg("--resize-force").arg(format!("/dev/sda{}={to}b", p.num));
    }
    c.arg(layer.as_ref().map_or(path.clone(), |l| l.0.to_string_lossy().to_string())).arg(&out);
    let mut child = guestfs_env(&mut c).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().context("running virt-resize")?;
    // stop it when something else fills the drive meanwhile
    let (pid, done, stopped) = (child.id() as i32, Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let watch = {
        let (dir, done, stopped) = (dir.to_path_buf(), done.clone(), stopped.clone());
        std::thread::spawn(move || {
            while !done.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(300));
                if !done.load(Relaxed) && free_in(&dir).is_some_and(|f| f < 32 * MIB) {
                    stopped.store(true, Relaxed);
                    unsafe { libc::kill(pid, libc::SIGTERM) };
                    return;
                }
            }
        })
    };
    let total: u64 = old.parts.iter().map(|p| new_size(p, sizes)).sum::<u64>().max(1);
    let (mut said, mut before, mut now) = (Vec::new(), 0u64, 0u64);
    for line in std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("no pipe"))?)) {
        let Ok(line) = line else { break };
        // "37/100" while it copies a partition; "Copying /dev/sda2" when it starts one
        let part = line.starts_with('[').then(|| line.split("Copying /dev/sda").nth(1)?.trim().parse::<u32>().ok()).flatten();
        if let Some(p) = part.and_then(|n| old.parts.iter().find(|p| p.num == n)) {
            before += now;
            now = new_size(p, sizes);
        }
        let done = line.trim().split_once("/100").and_then(|(a, _)| a.parse::<f64>().ok()).unwrap_or(0.0);
        if part.is_some() || done > 0.0 {
            progress(10.0 + 75.0 * ((before as f64 + now as f64 * done / 100.0) / total as f64).min(1.0));
        } else if !line.starts_with('{') {
            said.push(line);
        }
    }
    // its output has ended, so it's leaving; no more signals once it's collected
    done.store(true, Relaxed);
    let _ = watch.join();
    let ok = child.wait()?.success();
    if stopped.load(Relaxed) {
        return Err(full(dir));
    }
    if !ok {
        bail!("{}", explain(&said.join("\n")));
    }
    drop(layer);
    progress(85.0);

    // the file systems fill their partitions; names with a space got cut short
    let mut fill = String::from("run\n");
    for (p, to) in &changed {
        fill.push_str(&fill_script(p, *to < p.size));
    }
    for p in old.parts.iter().filter(|p| p.name.contains(' ')) {
        // goes into a script, so nothing that could end the quotes
        if !p.name.chars().any(|c| c.is_control() || "\"'\\".contains(c)) {
            // parted wants quotes of its own around it
            fill.push_str(&format!("part-set-name /dev/sda {} \"'{}'\"\n", p.num, p.name));
        }
    }
    if free_in(dir).is_some_and(|f| f < SPARE / 4) {
        return Err(full(dir));
    }
    let new_img = Img { path: out, format: from };
    guestfish(&new_img, true, &fill).context("filling the new partitions")?;
    progress(94.0);
    compare(&old, &read(&new_img)?, sizes).context("the new disk isn't right, so it was thrown away and the VM keeps the old one")?;
    progress(100.0);
    new.1 = true;
    let list = changed.iter().map(|(p, to)| format!("partition {}{} is {} now, was {}", p.num, if p.mount.is_empty() { String::new() } else { format!(" ({})", p.mount) }, human(*to), human(p.size))).collect::<Vec<_>>().join("\n");
    let ntfs = if changed.iter().any(|(p, _)| p.fs == "ntfs") { "\nWindows checks the disk once on its next start; let it finish." } else { "" };
    Ok(format!("@@dest {}\nDone:\n{list}\nThe VM now uses {}. The old disk is unchanged: {}. Start the VM and look around; delete the old one once you're happy.{ntfs}", dest.display(), dest.display(), img.path))
}

/// "2=1073741824,3=…" from the root helper's command line.
pub fn parse_sizes(s: &str) -> Result<Vec<(u32, u64)>> {
    s.split(',').map(|x| x.split_once('=').and_then(|(n, b)| Some((n.parse().ok()?, b.parse().ok()?))).ok_or_else(|| anyhow!("--sizes looks like 2=BYTES,3=BYTES"))).collect()
}

pub fn write_sizes(s: &[(u32, u64)]) -> String {
    s.iter().map(|(n, b)| format!("{n}={b}")).collect::<Vec<_>>().join(",")
}

pub fn missing() -> Option<&'static str> {
    if !vdisk::have("guestfish") { Some(vdisk::NEEDS) } else { (!vdisk::have("virt-resize")).then_some(NEEDS) }
}

#[cfg(test)]
mod tests {
    use super::*;
    const GIB: u64 = 1 << 30;

    fn disk() -> Table {
        let p = |num, start, size, fs: &str, used| Part { num, start, size, fs: fs.into(), used, ..Default::default() };
        Table {
            kind: "gpt".into(),
            size: 100 * GIB,
            sector: 512,
            parts: vec![p(1, MIB, 2 * GIB, "vfat", Some(GIB / 10)), p(2, MIB + 2 * GIB, 21 * GIB, "ext4", Some(18 * GIB)), p(3, MIB + 23 * GIB, 56 * GIB, "ext4", Some(20 * GIB))],
        }
    }

    #[test]
    fn what_is_allowed() {
        let t = disk();
        // boot 2, root 21, home 56 on a disk grown to 100: 21 GiB minus a few MiB
        assert_eq!(t.left(&[]), (21 * GIB - 5 * MIB) as i64);
        assert_eq!(t.refuse(&[(2, 40 * GIB)]), None);
        assert_eq!(t.refuse(&[(2, 60 * GIB), (3, 37 * GIB)]), None, "from home and from the free space");
        assert!(t.refuse(&[(2, 43 * GIB)]).unwrap().contains("more than the disk has"));
        assert!(t.refuse(&[(1, 3 * GIB)]).unwrap().contains("can't be resized"));
        assert!(t.refuse(&[(3, 20 * GIB)]).unwrap().contains("can't be smaller"));
        assert!(t.refuse(&[]).is_some() && t.refuse(&[(2, 21 * GIB)]).is_some() && t.refuse(&[(9, GIB)]).is_some());
        // home loses 19 GiB, so at most that much of its 20 moves; root loses nothing
        assert_eq!(t.moving(&[(2, 40 * GIB), (3, 37 * GIB)]), 19 * GIB);
        assert_eq!(t.moving(&[(2, 40 * GIB)]), 0);
        let mut x = disk();
        x.parts[2].fs = "xfs".into();
        assert!(x.refuse(&[(3, 50 * GIB)]).unwrap().contains("can't be smaller") && x.refuse(&[(3, 60 * GIB)]).is_none());
        x.parts[1].used = None;
        assert_eq!(x.parts[1].min(), 21 * GIB, "unknown use: only bigger");
    }

    #[test]
    fn checks_the_copy() {
        let old = disk();
        let sizes = [(2, 30 * GIB)];
        let mut new = disk();
        new.parts[1].size = 30 * GIB;
        new.parts[2].start += 9 * GIB;
        compare(&old, &new, &sizes).unwrap();
        let bad = |f: fn(&mut Table)| {
            let mut n = new.clone();
            f(&mut n);
            compare(&old, &n, &sizes).unwrap_err().to_string()
        };
        assert!(bad(|n| n.parts[1].size = 21 * GIB).contains("instead of"));
        assert!(bad(|n| n.parts[2].used = None).contains("doesn't open"));
        assert!(bad(|n| n.parts[2].label = "x".into()).contains("different"));
        assert!(bad(|n| n.parts[0].start = 0).contains("moved"));
        assert!(bad(|n| { n.parts.pop(); }).contains("same partitions"));
    }

    #[test]
    fn reads_a_disk() {
        let out = "@@type\ngpt\n@@size\n107374182400\n@@ss\n512\n@@parts\n[0] = {\n  part_num: 1\n  part_start: 1048576\n  part_end: 2148532223\n  part_size: 2147483648\n}\n[1] = {\n  part_num: 2\n  part_start: 2148532224\n  part_end: 24696061951\n  part_size: 22547529728\n}\n@@fs\n/dev/sda1: vfat\n/dev/sda2: btrfs\n@@vfs1\nvfat\n@@uuid1\nAB12-CD34\n@@label1\n@@name1\nEFI\n@@use1\nfrsize: 4096\nblocks: 1000\nbfree: 900\n@@tab1\n@@vfs2\nbtrfs\n@@uuid2\n11-22\n@@label2\nmy root\n@@name2\nroot part\n@@use2\nbsize: 4096\nfrsize: 4096\nblocks: 5000\nbfree: 1000\n@@tab2\nlibguestfs: error: cat: /etc/fstab: No such file\n# <fs> <dir>\nUUID=11-22 /home btrfs subvol=@home 0 0\nUUID=11-22 / btrfs subvol=@ 0 0\nUUID=AB12-CD34 /boot vfat defaults 0 2\n@@uuid3\nlibguestfs: error: no such device\n@@end\n";
        let t = parse(out).unwrap();
        assert_eq!((t.kind.as_str(), t.size, t.parts.len()), ("gpt", 107374182400, 2));
        assert_eq!((t.parts[0].mount.as_str(), t.parts[0].used), ("/boot", Some(409600)));
        let p = &t.parts[1];
        assert_eq!((p.mount.as_str(), p.fs.as_str(), p.label.as_str(), p.name.as_str(), p.used), ("/", "btrfs", "my root", "root part", Some(16384000)));
        let dirty = out.replace("my root", "libguestfs: error: vfs_label: ntfslabel: Volume is scheduled for check.\nPlease boot into Windows TWICE");
        assert_eq!(parse(&dirty).unwrap().parts[1].label, "");
        assert!(parse("@@type\nlibguestfs: error: x\n@@end\n").is_err());
        assert!(parse(&out.replace("gpt\n@@size", "msdos\n@@size").replace("@@use2", "@@mbr2\nextended\n@@use2")).unwrap_err().to_string().contains("extended"));
        assert_eq!(parse_sizes(&write_sizes(&[(2, 5), (3, 6)])).unwrap(), [(2, 5), (3, 6)]);
        assert!(parse_sizes("2").is_err() && parse_sizes("a=1").is_err());
    }
}
