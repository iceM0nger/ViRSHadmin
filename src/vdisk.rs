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
    Unmount { dir: PathBuf },
}

impl Op {
    pub fn writes(&self) -> bool {
        matches!(self, Op::Fix | Op::Initialize { .. } | Op::Format { .. }) || matches!(self, Op::Mount { rw: true, .. })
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
    let tools: &[&str] = match op {
        Op::Mount { .. } => &["guestmount", "virt-filesystems"],
        Op::Unmount { .. } => &["guestunmount"],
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
        Op::Unmount { dir } => mounted(dir).is_some_and(|m| m.root),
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
pub fn run(img: &Img, op: &Op) -> Result<String> {
    if let Some(m) = missing(op) {
        bail!("{m}");
    }
    if !matches!(op, Op::Unmount { .. }) && !Path::new(&img.path).exists() {
        bail!("{} doesn't exist", img.path);
    }
    if op.writes() && block_in_use(&img.path) {
        bail!("{} is mounted on this PC; unmount it here first", img.path);
    }
    if let Op::Mount { dir, .. } = op {
        std::fs::create_dir_all(dir).with_context(|| format!("making {}", dir.display()))?;
    }
    if needs_root(img, op) {
        return run_root(img, op);
    }
    do_op(img, op)
}

/// The same thing through `pkexec virshadmin --disk-tool …`.
fn run_root(img: &Img, op: &Op) -> Result<String> {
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
        Op::Unmount { dir } => args.extend(["unmount".into(), "--dir".into(), dir.to_string_lossy().into()]),
    }
    if !img.format.is_empty() {
        args.extend(["--format".into(), img.format.clone()]);
    }
    args.extend(["--".into(), img.path.clone()]);
    let out = Command::new("pkexec").arg(exe).args(&args).stdin(Stdio::null()).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound { anyhow!("pkexec isn't installed (it comes with polkit: pala -S polkit)") } else { anyhow!("running pkexec: {e}") }
    })?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match out.status.code() {
        Some(0) => Ok(text),
        Some(126) => bail!("no password given"),
        Some(127) => bail!("not allowed: polkit said no (is a polkit agent running?)"),
        _ => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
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
        while let Some(a) = it.next() {
            let mut val = || it.next().cloned().ok_or_else(|| anyhow!("{a} needs a value"));
            match a.as_str() {
                "--format" => format = val()?,
                "--fs" => fs = val()?,
                "--label" => label = val()?,
                "--table" => table = val()?,
                "--dir" => dir = Some(PathBuf::from(val()?)),
                "--rw" => rw = true,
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
            "unmount" => Op::Unmount { dir: checked_dir()? },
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
        do_op(&img, &op)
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

fn guestfs_env(c: &mut Command) -> &mut Command {
    // run the appliance ourselves, not through libvirt
    c.env("LIBGUESTFS_BACKEND", "direct")
}

/// guestfish with `script` on stdin; stdout and stderr together.
fn guestfish(img: &Img, rw: bool, script: &str) -> Result<String> {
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

fn do_op(img: &Img, op: &Op) -> Result<String> {
    match op {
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
        Op::Unmount { dir } => {
            let out = Command::new("guestunmount").arg(dir).output().context("running guestunmount")?;
            if !out.status.success() {
                bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
            }
            let _ = std::fs::remove_dir(dir);
            Ok("Unmounted".into())
        }
    }
}

/// guestfish ran without a word: fine; anything with "error" isn't.
fn check_quiet(out: &str) -> Result<()> {
    match out.lines().find(|l| l.contains("error")) {
        Some(e) => bail!("{}", e.rsplit("error:").next().unwrap_or(e).trim()),
        None => Ok(()),
    }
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
    let list = c.arg("-a").arg(&img.path).arg("--long").arg("--csv").arg("-b").output().context("running virt-filesystems")?;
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
        // Windows left NTFS half-closed: read-only still works
        if rw && windows_dirty(&err) {
            let mut c = Command::new("guestmount");
            guestfs_env(&mut c);
            if !img.format.is_empty() {
                c.arg(format!("--format={}", img.format));
            }
            c.arg("-a").arg(&img.path).arg("--ro");
            if root {
                c.arg("-o").arg("allow_other");
            }
            let again = c.arg("-m").arg(&dev).arg(dir).output().context("running guestmount")?;
            if again.status.success() {
                return Ok(format!(
                    "Mounted {dev} read-only at {}: Windows didn't fully shut down (Fast Startup or hibernation), so writing is refused. \
                     For read-write, turn off Fast Startup in Windows (Power Options) and shut it down again.",
                    dir.display()
                ));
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
    } else if e.contains("lock") {
        " · something else has the image open (the VM, or another mount): shut it down or unmount it first"
    } else {
        ""
    };
    // the last lines say the most; libguestfs prints a lot before them
    let lines: Vec<&str> = e.lines().filter(|l| !l.trim().is_empty()).collect();
    let tail = lines[lines.len().saturating_sub(4)..].join("\n");
    format!("{}{hint}", if tail.is_empty() { "libguestfs failed without saying why".into() } else { tail })
}

/// From `virt-filesystems --long --csv -b`: the biggest mountable one.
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

        // what virt-filesystems --long --csv -b really prints (MBR before Size)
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
    }
}
