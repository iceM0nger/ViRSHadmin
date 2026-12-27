//! Work on a VM's disk image from this PC: mount it here as a folder,
//! check and repair its file systems, give it a new partition table, or
//! format it. Uses libguestfs (guestmount, guestfish, virt-filesystems),
//! which opens the disk inside a tiny appliance VM, never in this PC's
//! kernel, plus qemu-img for the image file itself.
//!
//! Images you can't read (root-owned, like under /var/lib/libvirt/images)
//! are handled by this same binary as `virshadmin --disk-tool …` run
//! through pkexec, so the desktop asks for your password.

use anyhow::{Context, Result, anyhow, bail};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::holders;

pub const NEEDS: &str = "This needs libguestfs: pala -S libguestfs";

/// File systems Format can make: (guestfs name, what to call it).
pub const FORMATS: [(&str, &str); 5] = [
    ("ntfs", "NTFS (Windows)"),
    ("ext4", "ext4 (Linux)"),
    ("xfs", "XFS (Linux)"),
    ("btrfs", "Btrfs (Linux)"),
    ("vfat", "FAT32 (everything, max 4 GB a file)"),
];

/// Microsoft basic data: so Windows sees NTFS / FAT partitions on GPT.
const MS_DATA: &str = "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7";

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    /// read-only: image metadata and every file system
    Check,
    /// repair the image and its file systems (VM off)
    Fix,
    /// new empty partition table (VM off): `gpt` or MBR
    Initialize { gpt: bool },
    /// one partition over the whole disk with a file system (VM off)
    Format { fs: String, label: String, gpt: bool },
    Mount { dir: PathBuf, rw: bool },
    /// `close`: first close the programs that use it
    Unmount { dir: PathBuf, close: bool },
    /// image facts (qemu-img info): fast
    Info,
    /// partitions and file systems with used / free (libguestfs)
    Parts,
    /// grow the disk to `bytes`, then its last partition and file system (VM off)
    Resize { bytes: u64 },
    /// give free space inside the guest back to this PC (virt-sparsify, VM off)
    Compact,
    /// a copy in the other format (`to`: raw or qcow2) at `dest`; the VM is pointed at it
    Convert { to: String, dest: PathBuf },
    /// a copy at `dest` (qcow2, optionally compressed)
    Backup { dest: PathBuf, compress: bool },
    /// the partitions as "@@table {json}", for the Partitions window
    Table,
    /// a copy at `dest` whose partitions have these sizes; the VM is pointed at it (VM off)
    Partition { sizes: Vec<(u32, u64)>, dest: PathBuf },
}

impl Op {
    pub fn writes(&self) -> bool {
        matches!(self, Op::Fix | Op::Initialize { .. } | Op::Format { .. } | Op::Resize { .. } | Op::Compact | Op::Convert { .. } | Op::Partition { .. })
            || matches!(self, Op::Mount { rw: true, .. })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Img {
    pub path: String,
    /// qcow2, raw…; empty if libvirt doesn't say
    pub format: String,
}

pub fn have(cmd: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

/// What's missing to do `op`, if anything.
pub fn missing(op: &Op) -> Option<&'static str> {
    if matches!(op, Op::Partition { .. }) {
        return crate::partitions::missing();
    }
    let tools: &[&str] = match op {
        Op::Mount { .. } => &["guestmount", "virt-filesystems"],
        Op::Unmount { .. } => &["guestunmount"],
        Op::Info | Op::Convert { .. } | Op::Backup { .. } => &["qemu-img"],
        Op::Parts => &["virt-filesystems", "virt-df"],
        Op::Resize { .. } => &["qemu-img", "guestfish"],
        Op::Compact => &["virt-sparsify"],
        _ => &["guestfish"],
    };
    tools.iter().any(|t| !have(t)).then_some(NEEDS)
}

fn access(path: &str, write: bool) -> bool {
    let Ok(c) = std::ffi::CString::new(path) else { return false };
    unsafe { libc::access(c.as_ptr(), if write { libc::R_OK | libc::W_OK } else { libc::R_OK }) == 0 }
}

/// This user can't open the image for `op`, so pkexec is needed.
pub fn needs_root(img: &Img, op: &Op) -> bool {
    match op {
        Op::Unmount { dir, .. } => mounted(dir).is_some_and(|m| m.root),
        // only reads the image, writes a new file next to it / in the folder
        Op::Convert { dest, .. } | Op::Backup { dest, .. } | Op::Partition { dest, .. } => !access(&img.path, false) || !dest.parent().is_some_and(|p| access(&p.to_string_lossy(), true)),
        _ => !access(&img.path, op.writes()),
    }
}

/// Where a VM's disk gets mounted on this PC.
pub fn mount_dir(vm: &str, target: &str) -> PathBuf {
    let clean = |s: &str| s.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect::<String>();
    base_dir().join(format!("{}-{}", clean(vm), clean(target)))
}

/// ~/mnt/virtual: next to your other mounts in ~/mnt.
fn base_dir() -> PathBuf {
    home_of(unsafe { libc::getuid() }).unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default())).join("mnt/virtual")
}

/// A user's home folder from the password database.
fn home_of(uid: u32) -> Option<PathBuf> {
    let pw = unsafe { libc::getpwuid(uid) };
    if pw.is_null() {
        return None;
    }
    let dir = unsafe { std::ffi::CStr::from_ptr((*pw).pw_dir) };
    Some(PathBuf::from(dir.to_string_lossy().to_string()))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mounted {
    pub rw: bool,
    /// mounted by the root helper
    pub root: bool,
}

/// Is a guestmount on `dir`?
pub fn mounted(dir: &Path) -> Option<Mounted> {
    let mi = std::fs::read_to_string("/proc/self/mountinfo").ok()?;
    parse_mounted(&mi, &dir.to_string_lossy())
}

pub fn parse_mounted(mountinfo: &str, dir: &str) -> Option<Mounted> {
    mountinfo.lines().find_map(|l| {
        let (left, right) = l.split_once(" - ")?;
        let f: Vec<&str> = left.split_whitespace().collect();
        if f.get(4)?.replace("\\040", " ") != dir || !right.starts_with("fuse") {
            return None;
        }
        let rw = f.get(5)?.split(',').next() == Some("rw");
        let root = right.split_whitespace().nth(2).is_some_and(|o| o.split(',').any(|x| x == "user_id=0"));
        Some(Mounted { rw, root })
    })
}

/// Disks of `vm` mounted on this PC right now (their mount folders).
pub fn mounts_of(vm: &str) -> Vec<PathBuf> {
    let prefix = mount_dir(vm, "");
    let p = prefix.to_string_lossy().to_string();
    let Ok(mi) = std::fs::read_to_string("/proc/self/mountinfo") else { return vec![] };
    mi.lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let at = left.split_whitespace().nth(4)?.replace("\\040", " ");
            (right.starts_with("fuse") && at.starts_with(&p)).then(|| PathBuf::from(at))
        })
        .collect()
}

/// A host block device that's mounted on this PC (or a partition of it is).
pub fn block_in_use(path: &str) -> bool {
    let Some(dev) = path.strip_prefix("/dev/") else { return false };
    let Ok(real) = std::fs::canonicalize(path) else { return false };
    let real = real.to_string_lossy().to_string();
    let Ok(mi) = std::fs::read_to_string("/proc/self/mountinfo") else { return false };
    mi.lines().any(|l| {
        let src = l.split_once(" - ").and_then(|(_, r)| r.split_whitespace().nth(1)).unwrap_or("");
        !dev.is_empty() && (src.starts_with(&real) || src.starts_with(path))
    })
}

/// Do `op` on `img`, asking for the password when the image needs root.
/// Blocking: call it off the main thread. Returns a report for people.
pub fn run(img: &Img, op: &Op, progress: &(dyn Fn(f64) + Sync)) -> Result<String> {
    if let Some(m) = missing(op) {
        bail!("{m}");
    }
    if !matches!(op, Op::Unmount { .. }) && !Path::new(&img.path).exists() {
        bail!("{} doesn't exist", img.path);
    }
    if op.writes() && block_in_use(&img.path) {
        bail!("{} is mounted on this PC; unmount it here first", img.path);
    }
    if let Op::Convert { dest, .. } | Op::Backup { dest, .. } | Op::Partition { dest, .. } = op {
        if dest.exists() {
            bail!("{} already exists", dest.display());
        }
    }
    if let Op::Mount { dir, .. } = op {
        std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    }
    if needs_root(img, op) {
        return run_root(img, op, progress);
    }
    do_op(img, op, progress)
}

/// The same thing through `pkexec virshadmin --disk-tool …`.
fn run_root(img: &Img, op: &Op, progress: &(dyn Fn(f64) + Sync)) -> Result<String> {
    let exe = std::env::current_exe().context("finding myself")?;
    let mut args: Vec<String> = vec!["--disk-tool".into()];
    match op {
        Op::Check => args.push("check".into()),
        Op::Fix => args.push("fix".into()),
        Op::Initialize { gpt } => args.extend(["initialize".into(), "--table".into(), if *gpt { "gpt" } else { "mbr" }.into()]),
        Op::Format { fs, label, gpt } => args.extend(["format".into(), "--fs".into(), fs.clone(), "--label".into(), label.clone(), "--table".into(), if *gpt { "gpt" } else { "mbr" }.into()]),
        Op::Mount { dir, rw } => {
            args.extend(["mount".into(), "--dir".into(), dir.to_string_lossy().into()]);
            if *rw {
                args.push("--rw".into());
            }
        }
        Op::Unmount { dir, close } => {
            args.extend(["unmount".into(), "--dir".into(), dir.to_string_lossy().into()]);
            if *close {
                args.push("--close".into());
            }
        }
        Op::Info => args.push("info".into()),
        Op::Parts => args.push("parts".into()),
        Op::Resize { bytes } => args.extend(["resize".into(), "--bytes".into(), bytes.to_string()]),
        Op::Compact => args.push("compact".into()),
        Op::Table => args.push("table".into()),
        Op::Partition { sizes, dest } => args.extend(["partition".into(), "--sizes".into(), crate::partitions::write_sizes(sizes), "--dest".into(), dest.to_string_lossy().into()]),
        Op::Convert { to, dest } => args.extend(["convert".into(), "--to".into(), to.clone(), "--dest".into(), dest.to_string_lossy().into()]),
        Op::Backup { dest, compress } => {
            args.extend(["backup".into(), "--dest".into(), dest.to_string_lossy().into()]);
            if *compress {
                args.push("--compress".into());
            }
        }
    }
    if !img.format.is_empty() {
        args.extend(["--format".into(), img.format.clone()]);
    }
    args.extend(["--".into(), img.path.clone()]);
    let mut child = Command::new("pkexec").arg(exe).args(&args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { anyhow!("pkexec isn't installed (it comes with polkit: pala -S polkit)") } else { anyhow!("running pkexec: {e}") }
    })?;
    let mut err_pipe = child.stderr.take().ok_or_else(|| anyhow!("no pipe"))?;
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut err_pipe, &mut s);
        s
    });
    // "@@progress 12.5" lines are progress; the rest is the report
    let mut text = Vec::new();
    for line in std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().ok_or_else(|| anyhow!("no pipe"))?)) {
        let Ok(line) = line else { break };
        match line.strip_prefix("@@progress ").and_then(|p| p.trim().parse::<f64>().ok()) {
            Some(p) => progress(p),
            None => text.push(line),
        }
    }
    let status = child.wait()?;
    let text = text.join("\n").trim().to_string();
    match status.code() {
        Some(0) => Ok(text),
        Some(126) => bail!("no password given"),
        Some(127) => bail!("not allowed: polkit said no (is a polkit agent running?)"),
        _ => {
            let err = err_thread.join().unwrap_or_default().trim().to_string();
            bail!("{}", if err.is_empty() { text } else { err })
        }
    }
}

/// `virshadmin --disk-tool OP [--format F] [--fs X --label L --table gpt|mbr] [--dir D] [--rw] -- IMAGE`,
/// run as root by pkexec. Everything it's told is checked first.
pub fn helper_main(args: &[String]) -> ! {
    let r = (|| -> Result<String> {
        let mut it = args.iter();
        let opname = it.next().ok_or_else(|| anyhow!("no operation"))?.clone();
        let (mut format, mut fs, mut label, mut table, mut dir, mut rw, mut path) = (String::new(), String::new(), String::new(), "gpt".to_string(), None, false, None);
        let (mut bytes, mut to, mut dest, mut compress, mut close) = (0u64, String::new(), None::<PathBuf>, false, false);
        let mut sizes = Vec::new();
        while let Some(a) = it.next() {
            let mut val = || it.next().cloned().ok_or_else(|| anyhow!("{a} needs a value"));
            match a.as_str() {
                "--format" => format = val()?,
                "--fs" => fs = val()?,
                "--label" => label = val()?,
                "--table" => table = val()?,
                "--dir" => dir = Some(PathBuf::from(val()?)),
                "--rw" => rw = true,
                "--bytes" => bytes = val()?.parse().map_err(|_| anyhow!("--bytes needs a number"))?,
                "--sizes" => sizes = crate::partitions::parse_sizes(&val()?)?,
                "--to" => to = val()?,
                "--dest" => dest = Some(PathBuf::from(val()?)),
                "--compress" => compress = true,
                "--close" => close = true,
                "--" => path = it.next().cloned(),
                x => bail!("unknown option {x}"),
            }
        }
        let path = path.ok_or_else(|| anyhow!("no image"))?;
        if !["", "raw", "qcow2", "qed", "vdi", "vmdk", "vhdx", "vpc"].contains(&format.as_str()) {
            bail!("unknown image format {format}");
        }
        let gpt = match table.as_str() {
            "gpt" => true,
            "mbr" => false,
            _ => bail!("table must be gpt or mbr"),
        };
        // only under the caller's own mount folder
        let uid = std::env::var("PKEXEC_UID").unwrap_or_default();
        let mut checked_dir = || -> Result<PathBuf> {
            let d = dir.take().ok_or_else(|| anyhow!("--dir needed"))?;
            let home = uid.parse::<u32>().ok().and_then(home_of).ok_or_else(|| anyhow!("who's asking? (no PKEXEC_UID)"))?;
            let base = home.join("mnt/virtual");
            if !d.starts_with(&base) || d.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
                bail!("mount folders live under {}", base.display());
            }
            Ok(d)
        };
        let op = match opname.as_str() {
            "check" => Op::Check,
            "fix" => Op::Fix,
            "initialize" => Op::Initialize { gpt },
            "format" => {
                if !FORMATS.iter().any(|f| f.0 == fs) {
                    bail!("can't make {fs}");
                }
                Op::Format { label: clean_label(&label, &fs), fs, gpt }
            }
            "mount" => Op::Mount { dir: checked_dir()?, rw },
            "unmount" => Op::Unmount { dir: checked_dir()?, close },
            "info" => Op::Info,
            "parts" => Op::Parts,
            "resize" => Op::Resize { bytes },
            "compact" => Op::Compact,
            "table" => Op::Table,
            "partition" => Op::Partition { dest: checked_dest(dest.take(), if format == "raw" { "raw" } else { "qcow2" })?, sizes },
            "convert" => {
                if !["raw", "qcow2"].contains(&to.as_str()) {
                    bail!("convert to raw or qcow2");
                }
                Op::Convert { dest: checked_dest(dest.take(), &to)?, to }
            }
            "backup" => Op::Backup { dest: checked_dest(dest.take(), "qcow2")?, compress },
            x => bail!("unknown operation {x}"),
        };
        let img = Img { path, format };
        if !matches!(op, Op::Unmount { .. }) {
            let m = std::fs::metadata(&img.path).with_context(|| img.path.clone())?;
            use std::os::unix::fs::FileTypeExt;
            if !(m.is_file() || m.file_type().is_block_device()) {
                bail!("{} isn't a disk image or a block device", img.path);
            }
            if op.writes() && block_in_use(&img.path) {
                bail!("{} is mounted on this PC", img.path);
            }
        }
        let out = do_op(&img, &op, &|p| {
            println!("@@progress {p:.1}");
            let _ = std::io::stdout().flush();
        })?;
        // the new file belongs to whoever asked (a backup) or to the old one's owner (a convert)
        use std::os::unix::fs::MetadataExt;
        match &op {
            Op::Backup { dest, .. } => {
                let uid = std::env::var("PKEXEC_UID").ok().and_then(|u| u.parse::<u32>().ok());
                let _ = std::os::unix::fs::chown(dest, uid, None);
            }
            Op::Convert { dest, .. } | Op::Partition { dest, .. } => {
                if let Ok(m) = std::fs::metadata(&img.path) {
                    let _ = std::os::unix::fs::chown(dest, Some(m.uid()), Some(m.gid()));
                    let _ = std::fs::set_permissions(dest, std::os::unix::fs::PermissionsExt::from_mode(m.mode() & 0o777));
                }
            }
            _ => {}
        }
        Ok(out)
    })();
    match r {
        Ok(t) => {
            println!("{t}");
            std::process::exit(0)
        }
        Err(e) => {
            eprintln!("{e:#}");
            std::process::exit(1)
        }
    }
}

/// Where the helper may write a copy: an absolute path to a new file with
/// the right extension, in a folder that exists.
fn checked_dest(d: Option<PathBuf>, ext: &str) -> Result<PathBuf> {
    let d = d.ok_or_else(|| anyhow!("--dest needed"))?;
    if !d.is_absolute() || d.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        bail!("{} isn't a plain absolute path", d.display());
    }
    if d.extension().and_then(|e| e.to_str()) != Some(ext) {
        bail!("{} should end in .{ext}", d.display());
    }
    if d.exists() || std::fs::symlink_metadata(&d).is_ok() {
        bail!("{} already exists", d.display());
    }
    if !d.parent().is_some_and(|p| p.is_dir()) {
        bail!("no folder {}", d.parent().map(|p| p.display().to_string()).unwrap_or_default());
    }
    Ok(d)
}

/// A label the file system takes: printable, no quotes, short enough.
pub fn clean_label(l: &str, fs: &str) -> String {
    let max = match fs {
        "vfat" => 11,
        "xfs" => 12,
        "ext4" => 16,
        _ => 32,
    };
    let s: String = l.chars().filter(|c| c.is_ascii_alphanumeric() || " _-".contains(*c)).take(max).collect();
    let s = s.trim().to_string();
    if fs == "vfat" { s.to_uppercase() } else { s }
}

pub fn guestfs_env(c: &mut Command) -> &mut Command {
    // run the appliance ourselves, not through libvirt
    c.env("LIBGUESTFS_BACKEND", "direct")
}

/// guestfish with `script` on stdin; stdout and stderr together.
pub fn guestfish(img: &Img, rw: bool, script: &str) -> Result<String> {
    let mut c = Command::new("sh");
    c.arg("-c").arg("exec \"$@\" 2>&1").arg("sh").arg("guestfish").arg(if rw { "--rw" } else { "--ro" });
    if !img.format.is_empty() {
        c.arg(format!("--format={}", img.format));
    }
    c.arg("-a").arg(&img.path);
    let mut child = guestfs_env(&mut c).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().context("running guestfish")?;
    child.stdin.take().ok_or_else(|| anyhow!("no pipe"))?.write_all(script.as_bytes())?;
    let out = child.wait_with_output()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() && !text.contains("@@") {
        bail!("{}", explain(&text));
    }
    Ok(text)
}

/// (device, type) of every file system, swap and unknown left out.
fn filesystems(img: &Img) -> Result<Vec<(String, String)>> {
    let out = guestfish(img, false, "run\nlist-filesystems\n")?;
    Ok(parse_filesystems(&out))
}

pub fn parse_filesystems(out: &str) -> Vec<(String, String)> {
    out.lines()
        .filter_map(|l| {
            let (d, t) = l.split_once(": ")?;
            let t = t.trim();
            (d.starts_with("/dev/") && !matches!(t, "swap" | "unknown" | "" | "crypto_LUKS")).then(|| (d.to_string(), t.to_string()))
        })
        .collect()
}

/// The guestfish lines that check (or repair) one file system.
fn fs_script(dev: &str, fs: &str, repair: bool) -> String {
    let tag = format!("echo @@ {dev} {fs}\n");
    let body = match (fs, repair) {
        ("ext2" | "ext3" | "ext4", false) => format!("-fsck {fs} {dev}\n"),
        ("ext2" | "ext3" | "ext4", true) => format!("-e2fsck {dev} correct:true\n-fsck {fs} {dev}\n"),
        ("vfat" | "msdos", _) => format!("-fsck vfat {dev}\n"),
        ("xfs", false) => format!("-xfs-repair {dev} nomodify:true\n"),
        ("xfs", true) => format!("-xfs-repair {dev}\n"),
        ("btrfs", _) => format!("-btrfs-fsck {dev}\necho ok\n"),
        ("ntfs", _) => format!("-ntfsfix {dev}\necho ok\n"),
        _ => "echo skip\n".to_string(),
    };
    tag + &body
}

/// Turn guestfish's output after each "@@ dev fs" marker into words.
pub fn fs_report(out: &str, repair: bool) -> Vec<String> {
    let mut lines = Vec::new();
    let mut parts = out.split("@@ ").skip(1);
    for part in parts.by_ref() {
        let mut ls = part.lines();
        let head = ls.next().unwrap_or("").trim().to_string();
        let (dev, fs) = head.split_once(' ').unwrap_or((&head, ""));
        let rest: Vec<&str> = ls.map(str::trim).filter(|l| !l.is_empty()).collect();
        let error = rest.iter().find(|l| l.contains("error:")).map(|l| l.rsplit("error:").next().unwrap_or(l).trim().to_string());
        let code = rest.iter().rev().find_map(|l| l.parse::<i32>().ok());
        let verdict = if rest.first() == Some(&"skip") {
            "nothing to check here".to_string()
        } else if let Some(e) = error {
            format!("problems: {e}")
        } else {
            match (fs, code) {
                (_, Some(0)) | ("btrfs" | "ntfs", None) => "clean".to_string(),
                ("xfs", Some(_)) if !repair => "has errors: use Fix FS".to_string(),
                (_, Some(1)) if !repair => "has errors: use Fix FS".to_string(),
                (_, Some(1 | 2)) => "repaired".to_string(),
                (_, Some(c)) => format!("still has errors (code {c})"),
                _ => "checked".to_string(),
            }
        };
        let extra = match (fs, repair) {
            ("ntfs", true) => " · for a full repair run chkdsk /f in Windows",
            ("btrfs", true) => " · Btrfs is only checked here; repair it from inside the guest",
            _ => "",
        };
        lines.push(format!("{dev} ({fs}): {verdict}{extra}"));
    }
    lines
}

/// qemu-img check (qcow2 and friends; raw has no metadata to check).
fn image_check(img: &Img, repair: bool) -> Option<String> {
    if img.format.is_empty() || img.format == "raw" || !have("qemu-img") {
        return None;
    }
    let mut c = Command::new("qemu-img");
    c.arg("check").arg("-f").arg(&img.format);
    if repair {
        c.arg("-r").arg("all");
    } else {
        c.arg("-U"); // a running VM holds the lock; read anyway
    }
    let out = c.arg(&img.path).output().ok()?;
    let t = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let short: Vec<&str> = t.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("Image end offset") && !l.contains("allocated clusters")).collect();
    Some(format!("Image file ({}): {}", img.format, if short.is_empty() { "checked".into() } else { short.join(" · ") }))
}

fn do_op(img: &Img, op: &Op, progress: &(dyn Fn(f64) + Sync)) -> Result<String> {
    match op {
        Op::Info => {
            let q = qinfo(img)?;
            Ok(format!("@@info {} {} {}\n{}", q.virtual_size, q.actual_size, q.snapshots, q.describe()))
        }
        Op::Parts => {
            // the image line too: for root-owned images this is the one look
            let head = qinfo(img).map(|q| format!("@@info {} {} {}\n{}\n", q.virtual_size, q.actual_size, q.snapshots, q.describe())).unwrap_or_default();
            Ok(head + &parts(img)?)
        }
        Op::Resize { bytes } => resize(img, *bytes),
        Op::Compact => compact(img),
        Op::Table => Ok(format!("@@table {}", serde_json::to_string(&crate::partitions::read(img)?)?)),
        Op::Partition { sizes, dest } => {
            let from = if img.format.is_empty() { qinfo(img)?.format } else { img.format.clone() };
            if !["raw", "qcow2"].contains(&from.as_str()) {
                bail!("this works on qcow2 and raw disks; Convert this one first");
            }
            crate::partitions::apply(img, sizes, dest, progress)
        }
        Op::Convert { to, dest } => {
            let from = if img.format.is_empty() { qinfo(img)?.format } else { img.format.clone() };
            if from == *to {
                bail!("it's {to} already");
            }
            room_for(img, dest)?;
            qemu_convert(&["-f", &from, "-O", to], img, dest, progress)?;
            Ok(format!("@@dest {}\nConverted to {to}: {}. The VM now uses it; the old file is kept ({}), delete it once you're happy.", dest.display(), dest.display(), img.path))
        }
        Op::Backup { dest, compress } => {
            let from = if img.format.is_empty() { qinfo(img)?.format } else { img.format.clone() };
            room_for(img, dest)?;
            let mut a = vec!["-f", from.as_str(), "-O", "qcow2"];
            if *compress {
                a.push("-c");
            }
            qemu_convert(&a, img, dest, progress)?;
            let size = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
            Ok(format!("Backed up to {} ({})", dest.display(), crate::hostinfo::bytes(size)))
        }
        Op::Check | Op::Fix => {
            let repair = *op == Op::Fix;
            let mut report: Vec<String> = image_check(img, repair).into_iter().collect();
            let fss = filesystems(img)?;
            if fss.is_empty() {
                report.push("No file systems on this disk (empty, encrypted, or not initialized yet)".into());
            } else {
                let script = String::from("run\n") + &fss.iter().map(|(d, f)| fs_script(d, f, repair)).collect::<String>();
                report.extend(fs_report(&guestfish(img, repair, &script)?, repair));
            }
            Ok(report.join("\n"))
        }
        Op::Initialize { gpt } => {
            let t = if *gpt { "gpt" } else { "msdos" };
            guestfish(img, true, &format!("run\nwipefs /dev/sda\npart-init /dev/sda {t}\n")).map(|o| check_quiet(&o))??;
            Ok(format!("New empty {} partition table. Next: Format, or partition it inside the guest.", if *gpt { "GPT" } else { "MBR" }))
        }
        Op::Format { fs, label, gpt } => {
            let t = if *gpt { "gpt" } else { "msdos" };
            let mut s = format!("run\nwipefs /dev/sda\npart-disk /dev/sda {t}\n");
            if *gpt && matches!(fs.as_str(), "ntfs" | "vfat") {
                s.push_str(&format!("part-set-gpt-type /dev/sda 1 {MS_DATA}\n"));
            }
            if !*gpt && matches!(fs.as_str(), "ntfs") {
                s.push_str("part-set-mbr-id /dev/sda 1 0x07\n");
            }
            if !*gpt && matches!(fs.as_str(), "vfat") {
                s.push_str("part-set-mbr-id /dev/sda 1 0x0c\n");
            }
            let label = clean_label(label, fs);
            if label.is_empty() {
                s.push_str(&format!("mkfs {fs} /dev/sda1\n"));
            } else {
                s.push_str(&format!("mkfs {fs} /dev/sda1 label:\"{label}\"\n"));
            }
            guestfish(img, true, &s).map(|o| check_quiet(&o))??;
            let name = FORMATS.iter().find(|f| f.0 == fs).map(|f| f.1).unwrap_or(fs);
            Ok(format!("Formatted: one {} partition {name}{}", if *gpt { "GPT" } else { "MBR" }, if label.is_empty() { String::new() } else { format!(", label “{label}”") }))
        }
        Op::Mount { dir, rw } => mount(img, dir, *rw),
        Op::Unmount { dir, close } => unmount(dir, *close),
    }
}

/// How a refused unmount starts; the programs' names follow.
pub const BUSY: &str = "The disk is still in use by: ";

fn unmount(dir: &Path, close: bool) -> Result<String> {
    if mounted(dir).is_none() {
        bail!("{} isn't mounted", dir.display());
    }
    let mut closed = String::new();
    // something can open the disk again meanwhile (a file manager's previews)
    let mut tries = if close { 3 } else { 1 };
    loop {
        if close {
            let h = holders::holders(dir);
            if !h.is_empty() {
                closed = format!(". Closed: {}", holders::names(&h));
                holders::close(dir);
            }
        }
        let out = Command::new("guestunmount").arg("--retry=1").arg(dir).output().context("running guestunmount")?;
        if out.status.success() {
            break;
        }
        tries -= 1;
        if tries == 0 {
            let h = holders::holders(dir);
            if h.is_empty() {
                bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
            }
            bail!("{BUSY}{}", holders::names(&h));
        }
    }
    let written = holders::wait_written(dir);
    let _ = std::fs::remove_dir(dir);
    Ok(format!("Unmounted{closed}{}", if written { "" } else { "\nIt's still writing the last data to the image: wait a little before you start the VM" }))
}

/// guestfish ran without a word: fine; anything with "error" isn't.
fn check_quiet(out: &str) -> Result<()> {
    match out.lines().find(|l| l.contains("error")) {
        Some(e) => bail!("{}", e.rsplit("error:").next().unwrap_or(e).trim()),
        None => Ok(()),
    }
}

// ------------------------------------------------------------ image facts

#[derive(Clone, Debug, Default, PartialEq)]
pub struct QInfo {
    pub format: String,
    pub virtual_size: u64,
    /// what it takes on this PC's disk
    pub actual_size: u64,
    pub snapshots: usize,
    pub backing: Option<String>,
}

impl QInfo {
    pub fn describe(&self) -> String {
        let b = crate::hostinfo::bytes;
        let mut s = format!("{} · {} disk · uses {} on this PC", self.format, b(self.virtual_size), b(self.actual_size));
        if self.snapshots > 0 {
            s.push_str(&format!(" · {} snapshot{}", self.snapshots, if self.snapshots == 1 { "" } else { "s" }));
        }
        if let Some(bk) = &self.backing {
            s.push_str(&format!(" · based on {bk}"));
        }
        s
    }
}

pub fn parse_qinfo(json: &str) -> Option<QInfo> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    Some(QInfo {
        format: v["format"].as_str().unwrap_or("").to_string(),
        virtual_size: v["virtual-size"].as_u64()?,
        actual_size: v["actual-size"].as_u64().unwrap_or(0),
        snapshots: v["snapshots"].as_array().map(|a| a.len()).unwrap_or(0),
        backing: v["backing-filename"].as_str().map(str::to_string),
    })
}

/// qemu-img info (-U: fine while the VM runs).
pub fn qinfo(img: &Img) -> Result<QInfo> {
    let mut c = Command::new("qemu-img");
    c.arg("info").arg("-U").arg("--output=json");
    if !img.format.is_empty() {
        c.arg("-f").arg(&img.format);
    }
    let out = c.arg(&img.path).output().context("running qemu-img")?;
    if !out.status.success() {
        bail!("{}", explain(&String::from_utf8_lossy(&out.stderr)));
    }
    parse_qinfo(&String::from_utf8_lossy(&out.stdout)).ok_or_else(|| anyhow!("qemu-img said something odd"))
}

/// Partitions and file systems, with used and free space.
fn parts(img: &Img) -> Result<String> {
    let fmt = |c: &mut Command| {
        guestfs_env(c);
        if !img.format.is_empty() {
            c.arg(format!("--format={}", img.format));
        }
        c.arg("-a").arg(&img.path);
    };
    let mut c = Command::new("virt-filesystems");
    fmt(&mut c);
    let fs = c.args(["--partitions", "--filesystems", "--long", "--csv"]).output().context("running virt-filesystems")?;
    if !fs.status.success() {
        bail!("{}", explain(&String::from_utf8_lossy(&fs.stderr)));
    }
    let mut c = Command::new("virt-df");
    fmt(&mut c);
    let df = c.arg("--csv").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let lines = parts_report(&String::from_utf8_lossy(&fs.stdout), &df);
    Ok(if lines.is_empty() { "No partitions or file systems on it".into() } else { lines.join("\n") })
}

/// virt-filesystems (--partitions --filesystems --long --csv) + virt-df --csv -> lines.
pub fn parts_report(fs_csv: &str, df_csv: &str) -> Vec<String> {
    let b = crate::hostinfo::bytes;
    let mut df: std::collections::HashMap<String, (u64, u64)> = Default::default();
    let mut dl = df_csv.lines();
    if let Some(h) = dl.next() {
        let head: Vec<&str> = h.split(',').map(str::trim).collect();
        let col = |n: &str| head.iter().position(|x| *x == n);
        if let (Some(fi), Some(ui), Some(ai)) = (col("Filesystem"), col("Used"), col("Available")) {
            for l in dl {
                let f: Vec<&str> = l.split(',').collect();
                let (Some(name), Some(u), Some(a)) = (f.get(fi), f.get(ui).and_then(|x| x.parse::<u64>().ok()), f.get(ai).and_then(|x| x.parse::<u64>().ok())) else { continue };
                let dev = name.rsplit(':').next().unwrap_or(name).to_string();
                df.insert(dev, (u * 1024, a * 1024));
            }
        }
    }
    let mut lines = fs_csv.lines();
    let Some(h) = lines.next() else { return vec![] };
    let head: Vec<&str> = h.split(',').collect();
    let col = |n: &str| head.iter().position(|x| x.trim() == n);
    let (Some(ni), Some(ti), Some(vi), Some(li), Some(si)) = (col("Name"), col("Type"), col("VFS"), col("Label"), col("Size")) else { return vec![] };
    let rows: Vec<Vec<String>> = lines.map(|l| l.split(',').map(str::to_string).collect()).collect();
    let get = |r: &Vec<String>, i: usize| r.get(i).cloned().unwrap_or_default();
    let mut out = Vec::new();
    // one line per partition (or whole-disk file system), its file system folded in
    let mut names: Vec<String> = rows.iter().map(|r| get(r, ni)).collect();
    names.dedup();
    for name in names {
        let fsr = rows.iter().find(|r| get(r, ni) == name && get(r, ti) == "filesystem");
        let pr = rows.iter().find(|r| get(r, ni) == name && get(r, ti) == "partition");
        let size = fsr.or(pr).and_then(|r| get(r, si).parse::<u64>().ok()).unwrap_or(0);
        let mut l = format!("{name} · {}", b(size));
        match fsr {
            Some(r) => {
                let vfs = get(r, vi);
                l.push_str(&format!(" · {vfs}"));
                let label = get(r, li);
                if !label.is_empty() && label != "-" {
                    l.push_str(&format!(" “{label}”"));
                }
                if let Some((u, a)) = df.get(&name) {
                    l.push_str(&format!(" · {} used, {} free", b(*u), b(*a)));
                }
            }
            None => l.push_str(" · no file system (e.g. Microsoft reserved)"),
        }
        out.push(l);
    }
    out
}

/// Enough free space where `dest` goes for what the image holds.
fn room_for(img: &Img, dest: &Path) -> Result<()> {
    let need = qinfo(img).map(|q| q.actual_size).unwrap_or(0);
    let dir = dest.parent().ok_or_else(|| anyhow!("no folder"))?;
    if let Some(free) = free_in(dir).filter(|f| *f < need) {
        bail!("not enough room in {}: needs about {}, {} free", dir.display(), crate::hostinfo::bytes(need), crate::hostinfo::bytes(free));
    }
    Ok(())
}

/// Bytes a user can still write in `dir`.
pub fn free_in(dir: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(dir.to_string_lossy().as_bytes()).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0).then(|| s.f_bavail as u64 * s.f_frsize as u64)
}

/// qemu-img convert with -p, reporting the percentage as it goes.
fn qemu_convert(args: &[&str], img: &Img, dest: &Path, progress: &(dyn Fn(f64) + Sync)) -> Result<()> {
    let mut child = Command::new("qemu-img").arg("convert").arg("-p").args(args).arg(&img.path).arg(dest).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().context("running qemu-img")?;
    let mut err_pipe = child.stderr.take().ok_or_else(|| anyhow!("no pipe"))?;
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut err_pipe, &mut s);
        s
    });
    let mut out = child.stdout.take().ok_or_else(|| anyhow!("no pipe"))?;
    let mut buf = [0u8; 256];
    let mut acc = String::new();
    loop {
        let n = std::io::Read::read(&mut out, &mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
        if let Some(p) = last_percent(&acc) {
            progress(p);
        }
        if acc.len() > 4096 {
            acc = acc[acc.len() - 256..].to_string();
        }
    }
    let st = child.wait()?;
    if !st.success() {
        let _ = std::fs::remove_file(dest);
        bail!("{}", explain(&err_thread.join().unwrap_or_default()));
    }
    progress(100.0);
    Ok(())
}

/// "    (12.34/100%)\r    (13.00/100%)" -> 13.0
pub fn last_percent(s: &str) -> Option<f64> {
    let end = s.rfind("/100%")?;
    let start = s[..end].rfind('(')? + 1;
    s[start..end].trim().parse().ok()
}

/// The Windows Recovery partition's GPT type: free space after it can't
/// be added to C: from here.
const WIN_RECOVERY: &str = "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC";

/// What a read-only look at the disk says, for Resize.
#[derive(Debug, Default, PartialEq)]
pub struct Layout {
    pub table: String,
    pub size: u64,
    pub sector: u64,
    /// last partition: (number, its file system, its GPT type)
    pub last: Option<(u32, String, String)>,
    /// last byte of that partition
    pub last_end: u64,
}

pub fn parse_layout(out: &str) -> Layout {
    let mut l = Layout::default();
    let section = |name: &str| -> String {
        out.split(&format!("@@{name}\n")).nth(1).map(|r| r.split("@@").next().unwrap_or("").trim().to_string()).unwrap_or_default()
    };
    l.table = section("type").lines().next().unwrap_or("").trim().to_string();
    if l.table.contains("error") {
        l.table.clear();
    }
    l.size = section("size").trim().parse().unwrap_or(0);
    l.sector = section("ss").trim().parse().unwrap_or(512);
    // part-list: records with part_num / part_end
    let mut last: Option<(u32, u64)> = None;
    let mut num = 0u32;
    for line in section("parts").lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("part_num:") {
            num = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("part_end:") {
            let end: u64 = v.trim().parse().unwrap_or(0);
            if last.is_none_or(|(_, e)| end > e) {
                last = Some((num, end));
            }
        }
    }
    if let Some((n, end)) = last {
        l.last_end = end;
        let fs = parse_filesystems(&section("fs")).into_iter().find(|(d, _)| d == &format!("/dev/sda{n}")).map(|x| x.1).unwrap_or_default();
        let gtype = section(&format!("gpt{n}")).lines().next().unwrap_or("").trim().to_string();
        l.last = Some((n, fs, if gtype.contains("error") { String::new() } else { gtype.to_uppercase() }));
    }
    l
}

/// The last sector a partition may use on a disk of this size. Tools disagree
/// about the end of a GPT disk: sgdisk leaves 34 sectors free or, when the last
/// partition ended on a whole MiB, that whole MiB. So stop before it.
pub fn last_sector(bytes: u64, sector: u64, gpt: bool) -> u64 {
    let sector = sector.max(1);
    let (total, mib) = (bytes / sector, ((1 << 20) / sector).max(1));
    if gpt { ((total / mib).saturating_sub(1) * mib).saturating_sub(1) } else { total.saturating_sub(1) }
}

/// Grow the disk, then its last partition and the file system on it. At the
/// size it has already, only the latter: that finishes a resize that stopped.
fn resize(img: &Img, bytes: u64) -> Result<String> {
    let b = crate::hostinfo::bytes;
    let q = qinfo(img)?;
    if bytes < q.virtual_size {
        bail!("it's {} now: only growing is offered here (shrinking can destroy data)", b(q.virtual_size));
    }
    if q.snapshots > 0 {
        bail!("this image has {} internal snapshot(s), and qemu-img can't resize it then: delete them on the Snapshots tab first", q.snapshots);
    }
    // what's on it, before touching anything
    let mut look = String::from("run\necho @@type\n-part-get-parttype /dev/sda\necho @@size\n-blockdev-getsize64 /dev/sda\necho @@ss\n-blockdev-getss /dev/sda\necho @@parts\n-part-list /dev/sda\necho @@fs\n-list-filesystems\n");
    for n in 1..=16 {
        look.push_str(&format!("echo @@gpt{n}\n-part-get-gpt-type /dev/sda {n}\n"));
    }
    look.push_str("echo @@end\n");
    let before = parse_layout(&guestfish(img, false, &look)?);
    if before.table == "msdos" && bytes > 2 * (1u64 << 40) {
        bail!("an MBR disk can't use more than 2 TiB: keep it under that, or convert the guest to GPT first");
    }
    let grown = if bytes == q.virtual_size {
        format!("The disk stays at {}", b(bytes))
    } else {
        let mut c = Command::new("qemu-img");
        c.arg("resize");
        if !img.format.is_empty() {
            c.arg("-f").arg(&img.format);
        }
        let out = c.arg(&img.path).arg(bytes.to_string()).output().context("running qemu-img")?;
        if !out.status.success() {
            bail!("{}", explain(&String::from_utf8_lossy(&out.stderr)));
        }
        format!("Disk grown from {} to {}", b(q.virtual_size), b(bytes))
    };
    let Some((n, fs, gtype)) = before.last.clone() else {
        return Ok(format!("{grown}. It has no partitions yet: the new space is ready for Format or the guest."));
    };
    if gtype == WIN_RECOVERY {
        return Ok(format!("{grown}. The last partition is Windows Recovery, so the new space sits after it, unallocated: in Windows, extend C: in Disk Management (delete or move the recovery partition first)."));
    }
    let grow_fs = match fs.as_str() {
        "ntfs" => format!("ntfsresize /dev/sda{n}\n"),
        "ext2" | "ext3" | "ext4" => format!("e2fsck-f /dev/sda{n}\nresize2fs /dev/sda{n}\n"),
        "xfs" => format!("mount /dev/sda{n} /\nxfs-growfs /\numount /\n"),
        "btrfs" => format!("mount /dev/sda{n} /\nbtrfs-filesystem-resize /\numount /\n"),
        _ => {
            return Ok(format!("{grown}. Partition {n} holds {}, which isn't grown from here: the new space is unallocated, use it from inside the guest.", if fs.is_empty() { "no file system" } else { &fs }));
        }
    };
    let gpt = before.table == "gpt";
    let end = last_sector(bytes, before.sector, gpt);
    let mut script = String::from("run\n");
    if gpt {
        script.push_str("part-expand-gpt /dev/sda\n");
    }
    // never pull the end in: that would cut into the file system
    if end > before.last_end / before.sector.max(1) {
        script.push_str(&format!("part-resize /dev/sda {n} {end}\n"));
    }
    script.push_str(&grow_fs);
    guestfish(img, true, &script)
        .and_then(|o| check_quiet(&o))
        .map_err(|e| {
            let e = format!("{e:#}");
            let first = if e.contains("scheduled for check") { "Start Windows once so it can check the disk, and shut it down. Then" } else { "To try that part again," };
            anyhow!("{grown}, but partition {n} ({fs}) couldn't be grown into it: {e}\n{first} press Resize and choose the size it has now.")
        })?;
    let ntfs = if fs == "ntfs" { " Windows checks the disk once on its next start; let it finish." } else { "" };
    Ok(format!("{grown}; partition {n} ({fs}) and its file system now fill it.{ntfs}"))
}

/// virt-sparsify --in-place: free space inside the guest stops taking room here.
fn compact(img: &Img) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let used = || std::fs::metadata(&img.path).map(|m| m.blocks() * 512).unwrap_or(0);
    let before = used();
    let mut c = Command::new("virt-sparsify");
    guestfs_env(&mut c);
    if !img.format.is_empty() {
        c.arg(format!("--format={}", img.format));
    }
    let out = c.arg("--in-place").arg(&img.path).output().context("running virt-sparsify")?;
    if !out.status.success() {
        bail!("{}", explain(&String::from_utf8_lossy(&out.stderr)));
    }
    let after = used();
    let b = crate::hostinfo::bytes;
    Ok(format!("Compacted: uses {} on this PC now, was {} ({} given back)", b(after), b(before), b(before.saturating_sub(after))))
}

/// Mount the guest's OS the way it mounts itself (-i), or else its
/// biggest file system.
fn mount(img: &Img, dir: &Path, rw: bool) -> Result<String> {
    let root = unsafe { libc::geteuid() } == 0;
    let base = |c: &mut Command| {
        guestfs_env(c);
        if !img.format.is_empty() {
            c.arg(format!("--format={}", img.format));
        }
        c.arg("-a").arg(&img.path).arg(if rw { "--rw" } else { "--ro" });
        if !rw {
            // --ro alone still lists the mount as rw, and the disk's row reads that
            c.arg("-o").arg("ro");
        }
        if root {
            // so you (not just root) can open the folder
            c.arg("-o").arg("allow_other");
        }
    };
    let mut c = Command::new("guestmount");
    base(&mut c);
    let out = c.arg("-i").arg(dir).output().context("running guestmount")?;
    if out.status.success() {
        return Ok(format!("Mounted {} at {}", if rw { "read-write" } else { "read-only" }, dir.display()));
    }
    // -i only works on a disk with an OS on it; a data disk lands here
    let first_err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    // no OS on it: the biggest file system
    let mut c = Command::new("virt-filesystems");
    guestfs_env(&mut c);
    if !img.format.is_empty() {
        c.arg(format!("--format={}", img.format));
    }
    let list = c.arg("-a").arg(&img.path).arg("--long").arg("--csv").output().context("running virt-filesystems")?;
    if !list.status.success() {
        bail!("{}", explain(&String::from_utf8_lossy(&list.stderr)));
    }
    let csv = String::from_utf8_lossy(&list.stdout);
    let Some(dev) = biggest_fs(&csv) else {
        let why = if first_err.contains("no operating system") || first_err.is_empty() { String::new() } else { format!("\n{}", explain(&first_err)) };
        bail!("libguestfs found no file system it can mount on this disk (it may be encrypted, e.g. BitLocker, or use a file system libguestfs doesn't know){why}");
    };
    let mut c = Command::new("guestmount");
    base(&mut c);
    let out = c.arg("-m").arg(&dev).arg(dir).output().context("running guestmount")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        // read-write refused (on NTFS nearly always Windows left it half-closed,
        // and guestmount doesn't pass that reason on): read-only often still works
        if rw {
            let mut c = Command::new("guestmount");
            guestfs_env(&mut c);
            if !img.format.is_empty() {
                c.arg(format!("--format={}", img.format));
            }
            c.arg("-a").arg(&img.path).args(["--ro", "-o", "ro"]);
            if root {
                c.arg("-o").arg("allow_other");
            }
            let again = c.arg("-m").arg(&dev).arg(dir).output().context("running guestmount")?;
            if again.status.success() {
                let ntfs = windows_dirty(&err) || csv.lines().any(|l| l.starts_with(&format!("{dev},")) && l.contains(",ntfs,"));
                return Ok(if ntfs {
                    format!(
                        "Mounted {dev} read-only at {}: read-write was refused because Windows didn't fully shut this disk down (Fast Startup or hibernation). \
                         For read-write: in Windows turn off Fast Startup (Power Options) and shut down fully (or run chkdsk /f on that drive), then mount again.",
                        dir.display()
                    )
                } else {
                    format!("Mounted {dev} read-only at {}: read-write was refused (the file system may need Check / Fix FS first).", dir.display())
                });
            }
        }
        bail!("{}", explain(&err));
    }
    Ok(format!("Mounted {dev} {} at {}", if rw { "read-write" } else { "read-only" }, dir.display()))
}

fn windows_dirty(err: &str) -> bool {
    let e = err.to_lowercase();
    e.contains("unclean file system") || e.contains("hibernat") || e.contains("fast restart") || e.contains("metadata kept in windows cache")
}

/// libguestfs errors, plus what to do about the usual ones.
pub fn explain(err: &str) -> String {
    let e = err.trim();
    let hint = if windows_dirty(e) {
        " · Windows didn't fully shut down (Fast Startup or hibernation): turn off Fast Startup in Windows and shut it down again"
    } else if e.contains("/dev/kvm") {
        " · libguestfs can't use /dev/kvm: add yourself to the kvm group (sudo usermod -aG kvm $USER, then log in again)"
    } else if e.contains("supermin") && (e.contains("kernel") || e.contains("vmlinuz")) {
        " · libguestfs can't read the kernel it boots its helper VM with: sudo chmod 0644 /boot/vmlinuz-*"
    } else if e.contains("Permission denied") {
        " · this user can't open the image (it belongs to root): ViRSHadmin asks for your password for that"
    } else if e.contains("\" lock") || e.contains("write lock") || e.contains("is locked") || e.contains("Failed to lock") {
        " · something else has the image open (the VM, or another mount): shut it down or unmount it first"
    } else {
        ""
    };
    // the last lines say the most; libguestfs prints a lot before them
    let lines: Vec<&str> = e.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(4)..].join("\n");
    format!("{}{hint}", if tail.is_empty() { "libguestfs failed without saying why".into() } else { tail })
}

/// From `virt-filesystems --long --csv` (sizes in bytes): the biggest mountable one.
/// Columns are found by name (with --long there's an MBR column before Size).
pub fn biggest_fs(csv: &str) -> Option<String> {
    let mut lines = csv.lines();
    let head: Vec<&str> = lines.next()?.split(',').collect();
    let col = |n: &str| head.iter().position(|h| h.trim() == n);
    let (ni, ti, vi, si) = (col("Name")?, col("Type")?, col("VFS")?, col("Size")?);
    lines
        .filter_map(|l| {
            let f: Vec<&str> = l.split(',').collect();
            let (name, kind, vfs, size) = (*f.get(ni)?, *f.get(ti)?, *f.get(vi)?, f.get(si)?.parse::<u64>().ok()?);
            (kind == "filesystem" && !matches!(vfs, "swap" | "unknown")).then(|| (size, name.to_string()))
        })
        .max()
        .map(|x| x.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing_and_reports() {
        assert_eq!(parse_filesystems("/dev/sda1: vfat\n/dev/sda2: ntfs\n/dev/sda3: swap\n/dev/sdb1: unknown\n"), vec![("/dev/sda1".into(), "vfat".into()), ("/dev/sda2".into(), "ntfs".into())]);
        let out = "@@ /dev/sda1 ext4\n0\n@@ /dev/sda2 ext4\n1\n@@ /dev/sda3 xfs\n1\n@@ /dev/sda4 ntfs\nlibguestfs: error: ntfsfix: Volume is corrupt\nok\n@@ /dev/sda5 btrfs\nok\n";
        let r = fs_report(out, false);
        assert_eq!(r[0], "/dev/sda1 (ext4): clean");
        assert_eq!(r[1], "/dev/sda2 (ext4): has errors: use Fix FS");
        assert_eq!(r[2], "/dev/sda3 (xfs): has errors: use Fix FS");
        assert!(r[3].contains("problems:") && r[3].contains("Volume is corrupt"), "{}", r[3]);
        assert_eq!(r[4], "/dev/sda5 (btrfs): clean");
        let fixed = fs_report("@@ /dev/sda1 ext4\n1\n@@ /dev/sda2 ntfs\nok\n", true);
        assert_eq!(fixed[0], "/dev/sda1 (ext4): repaired");
        assert!(fixed[1].contains("chkdsk"));
        assert!(fs_script("/dev/sda1", "ext4", true).contains("e2fsck /dev/sda1 correct:true"));
        assert!(fs_script("/dev/sda1", "xfs", false).contains("nomodify:true"));

        // what virt-filesystems --long --csv really prints (MBR before Size)
        let csv = "Name,Type,VFS,Label,MBR,Size,Parent\n/dev/sda1,filesystem,vfat,EFI,-,104857600,-\n/dev/sda2,filesystem,ntfs,Data,-,500000000000,-\n/dev/sda3,filesystem,swap,-,-,8000000000000,-\n";
        assert_eq!(biggest_fs(csv).as_deref(), Some("/dev/sda2"));
        assert_eq!(biggest_fs("Name,Type,VFS,Label,Size,Parent\n/dev/sda1,filesystem,ext4,-,1000,-\n").as_deref(), Some("/dev/sda1"));
        assert_eq!(biggest_fs("Name,Type,VFS,Label,MBR,Size,Parent\n"), None);
        assert!(explain("libguestfs: error: could not access /dev/kvm").contains("kvm group"));

        assert_eq!(clean_label("My \"Data\"; rm", "ntfs"), "My Data rm");
        assert_eq!(clean_label("games disk 2024", "vfat"), "GAMES DISK"); // 11 chars, trailing space trimmed

        let mi = "1 0 0:50 / /home/me/mnt/virtual/win-vdb rw,nosuid - fuse /dev/fuse rw,user_id=0,group_id=0,allow_other\n";
        assert_eq!(parse_mounted(mi, "/home/me/mnt/virtual/win-vdb"), Some(Mounted { rw: true, root: true }));
        assert_eq!(parse_mounted(mi, "/x"), None);
        assert!(mount_dir("my vm/../x", "vda").to_string_lossy().ends_with("/mnt/virtual/my_vm_.._x-vda"));
        assert!(Op::Mount { dir: "/x".into(), rw: false }.writes() == false && Op::Fix.writes());
        assert!(!explain("mount: wrong fs type, bad option, bad superblock on /dev/sda1").contains("something else"));
        assert!(explain("qemu: Failed to get \"write\" lock").contains("something else"));
        assert!(Op::Resize { bytes: 1 }.writes() && !Op::Info.writes() && !Op::Backup { dest: "/x".into(), compress: false }.writes());

        let q = parse_qinfo(r#"{"virtual-size": 536870912000, "filename": "x.qcow2", "format": "qcow2", "actual-size": 300000000000, "snapshots": [{"id": "1"}]}"#).unwrap();
        assert_eq!((q.format.as_str(), q.virtual_size, q.snapshots), ("qcow2", 536870912000, 1));
        assert!(q.describe().contains("1 snapshot") && q.describe().contains("on this PC"));

        assert_eq!(last_percent("    (0.00/100%)\r    (12.34/100%)\r"), Some(12.34));
        assert_eq!(last_percent("nothing"), None);

        let fs = "Name,Type,VFS,Label,MBR,Size,Parent\n/dev/sda1,partition,-,-,-,16777216,/dev/sda\n/dev/sda2,filesystem,ntfs,Games,-,500000000000,-\n/dev/sda2,partition,-,-,-,500000000000,/dev/sda\n";
        let df = "Virtual Machine,Filesystem,1K-blocks,Used,Available,Use%\n/x/GTA6.qcow2,/dev/sda2,488281250,400000000,88281250,82%\n";
        let r = parts_report(fs, df);
        assert_eq!(r.len(), 2, "{r:?}");
        assert!(r[0].contains("no file system"));
        assert!(r[1].contains("ntfs “Games”") && r[1].contains("used") && r[1].contains("free"), "{}", r[1]);

        let look = "@@type\ngpt\n@@size\n536870912000\n@@ss\n512\n@@parts\n[0] = {\n  part_num: 1\n  part_start: 17408\n  part_end: 16794623\n}\n[1] = {\n  part_num: 2\n  part_start: 16794624\n  part_end: 536869863423\n}\n@@fs\n/dev/sda2: ntfs\n@@gpt1\nE3C9E316-0B5C-4DB8-817D-F92DF00215AE\n@@gpt2\nebd0a0a2-b9e5-4433-87c0-68b6b72699c7\n@@gpt3\nlibguestfs: error: no partition 3\n@@end\n";
        let l = parse_layout(look);
        assert_eq!((l.table.as_str(), l.size, l.sector), ("gpt", 536870912000, 512));
        assert_eq!(l.last, Some((2, "ntfs".into(), "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7".into())));
        assert_eq!(l.last_end, 536869863423);
    }

    #[test]
    fn partition_end_after_resize() {
        let gib = 1u64 << 30;
        // sgdisk -e may keep the last MiB of a GPT disk: the last usable sector
        // is then total - 2048, and 34 sectors from the end was refused
        let total = 30 * gib / 512;
        assert_eq!(last_sector(30 * gib, 512, true), total - 2048 - 1);
        assert_eq!((last_sector(30 * gib, 512, true) + 1) % 2048, 0, "ends on a whole MiB");
        assert!(last_sector(30 * gib + 512, 512, true) <= total - 2048);
        assert_eq!(last_sector(30 * gib, 4096, true), 30 * gib / 4096 - 256 - 1);
        assert_eq!(last_sector(30 * gib, 512, false), total - 1);
        assert_eq!(last_sector(0, 0, true), 0);
    }
}
