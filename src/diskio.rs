//! Who is using each disk right now: programs with disk traffic, and the
//! files they're moving (from /proc/<pid>/io, fd and fdinfo positions).
//! Only processes this user may read are seen, so root's work (a package
//! update, a backup run as root) doesn't show, unless you start the root
//! helper: the same binary run as `virshadmin --io-helper` through pkexec.
//! It only reads /proc and prints what it sees; it can't change anything.

use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One file a program is reading or writing.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FileIo {
    pub path: String,
    pub writing: bool,
    /// bytes per second through it (how far its position moved)
    pub rate: f64,
    pub pos: u64,
    /// file size (for reads: how far along it is)
    pub size: u64,
}

/// One program with disk traffic.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProcIo {
    pub pid: u32,
    pub name: String,
    pub read: f64,
    pub write: f64,
    pub files: Vec<FileIo>,
}

#[derive(Default)]
pub struct Sampler {
    /// pid -> (rchar, wchar, read_bytes, write_bytes)
    prev: HashMap<u32, (u64, u64, u64, u64)>,
    /// (pid, fd) -> (path, pos)
    pos: HashMap<(u32, u32), (String, u64)>,
    at: Option<Instant>,
}

/// "rchar: 1\nwchar: 2\n…" -> (rchar, wchar, read_bytes, write_bytes)
pub fn parse_io(t: &str) -> Option<(u64, u64, u64, u64)> {
    let mut v = [None; 4];
    for l in t.lines() {
        let (k, n) = l.split_once(':')?;
        let i = match k {
            "rchar" => 0,
            "wchar" => 1,
            "read_bytes" => 2,
            "write_bytes" => 3,
            _ => continue,
        };
        v[i] = n.trim().parse::<u64>().ok();
    }
    Some((v[0]?, v[1]?, v[2]?, v[3]?))
}

/// fdinfo -> (pos, opened for writing)
pub fn parse_fdinfo(t: &str) -> Option<(u64, bool)> {
    let mut pos = None;
    let mut flags = None;
    for l in t.lines() {
        if let Some(v) = l.strip_prefix("pos:") {
            pos = v.trim().parse::<u64>().ok();
        } else if let Some(v) = l.strip_prefix("flags:") {
            flags = u32::from_str_radix(v.trim(), 8).ok();
        }
    }
    // O_WRONLY = 1, O_RDWR = 2
    Some((pos?, flags? & 3 != 0))
}

/// Which disk a path is on: the longest mount point that holds it.
/// `mounts`: (mount point, disk name), from mountinfo.
pub fn disk_of<'a>(path: &str, mounts: &'a [(String, String)]) -> Option<&'a str> {
    mounts
        .iter()
        .filter(|(at, _)| at == "/" || path == at || path.starts_with(&format!("{at}/")))
        .max_by_key(|(at, _)| at.len())
        .map(|(_, d)| d.as_str())
}

/// (mount point, disk) for every mount of a /dev device in mountinfo;
/// partitions are mapped to their disk with `disks`. Network drives are
/// "net:<device number>" in `disks`.
pub fn mount_table(mountinfo: &str, disks: &[String]) -> Vec<(String, String)> {
    mountinfo
        .lines()
        .filter_map(|l| {
            let (left, right) = l.split_once(" - ")?;
            let at = left.split_whitespace().nth(4)?.replace("\\040", " ");
            let mut r = right.split_whitespace();
            let fstype = r.next()?;
            if crate::netdisks::is_network(fstype) {
                let key = format!("net:{}", left.split_whitespace().nth(2)?);
                return disks.contains(&key).then_some((at, key));
            }
            let dev = r.next()?.strip_prefix("/dev/")?;
            // longest disk name that the device starts with (nvme0n1 before nvme0)
            let disk = disks.iter().filter(|d| dev.starts_with(d.as_str())).max_by_key(|d| d.len())?;
            Some((at, disk.clone()))
        })
        .collect()
}

impl Sampler {
    /// Programs using each disk this second, busiest first.
    pub fn sample(&mut self, disks: &[String]) -> HashMap<String, Vec<ProcIo>> {
        let now = Instant::now();
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);
        self.at = Some(now);
        let mounts = mount_table(&fs::read_to_string("/proc/self/mountinfo").unwrap_or_default(), disks);
        let mut io_now = HashMap::new();
        let mut pos_now = HashMap::new();
        let mut out: HashMap<String, Vec<ProcIo>> = HashMap::new();
        let me = std::process::id();
        let Ok(procs) = fs::read_dir("/proc") else { return out };
        for p in procs.flatten() {
            let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            if pid == me {
                continue;
            }
            let Some(io) = fs::read_to_string(p.path().join("io")).ok().and_then(|t| parse_io(&t)) else { continue };
            io_now.insert(pid, io);
            let Some(old) = self.prev.get(&pid) else { continue };
            if secs < 0.2 {
                continue;
            }
            let d = |a: u64, b: u64| a.saturating_sub(b) as f64 / secs;
            let (rc, wc, rb, wb) = (d(io.0, old.0), d(io.1, old.1), d(io.2, old.2), d(io.3, old.3));
            // busy with files (cached reads count too), not just a socket
            if rc + wc < 64.0 * 1024.0 && rb + wb == 0.0 {
                continue;
            }
            // its open files, and how far each moved since last time
            let mut files: Vec<(String, FileIo)> = Vec::new();
            let Ok(fds) = fs::read_dir(p.path().join("fd")) else { continue };
            for f in fds.flatten() {
                let Some(fd) = f.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
                let Ok(target) = fs::read_link(f.path()) else { continue };
                let path = target.to_string_lossy().trim_end_matches(" (deleted)").to_string();
                if !path.starts_with('/') || ["/dev/", "/proc/", "/sys/", "/memfd:", "/run/"].iter().any(|x| path.starts_with(x)) {
                    continue;
                }
                let Some((pos, writing)) = fs::read_to_string(p.path().join(format!("fdinfo/{fd}"))).ok().and_then(|t| parse_fdinfo(&t)) else { continue };
                pos_now.insert((pid, fd), (path.clone(), pos));
                let moved = match self.pos.get(&(pid, fd)) {
                    Some((pp, old)) if *pp == path => pos.saturating_sub(*old),
                    _ => continue,
                };
                if moved == 0 {
                    continue;
                }
                let Some(disk) = disk_of(&path, &mounts) else { continue };
                let size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                files.push((disk.to_string(), FileIo { path, writing, rate: moved as f64 / secs, pos, size }));
            }
            if files.is_empty() {
                continue;
            }
            let name = fs::read_to_string(p.path().join("comm")).map(|s| s.trim().to_string()).unwrap_or_default();
            // the program shows under every disk it's moving files on
            let mut per: HashMap<String, Vec<FileIo>> = HashMap::new();
            for (disk, f) in files {
                per.entry(disk).or_default().push(f);
            }
            for (disk, mut fl) in per {
                fl.sort_by(|a, b| b.rate.total_cmp(&a.rate));
                let read: f64 = fl.iter().filter(|f| !f.writing).map(|f| f.rate).sum();
                let write: f64 = fl.iter().filter(|f| f.writing).map(|f| f.rate).sum();
                // block-level numbers when bigger (direct I/O, mmap)
                let (read, write) = (read.max(if rb > 0.0 { rb.min(rc.max(rb)) } else { 0.0 }), write.max(wb.min(wc.max(wb))));
                fl.truncate(4);
                out.entry(disk).or_default().push(ProcIo { pid, name: name.clone(), read, write, files: fl });
            }
        }
        for v in out.values_mut() {
            v.sort_by(|a, b| (b.read + b.write).total_cmp(&(a.read + a.write)));
            v.truncate(6);
        }
        self.prev = io_now;
        self.pos = pos_now;
        out
    }
}

pub type Activity = HashMap<String, Vec<ProcIo>>;

/// A disk name we accept from the app: sda, nvme0n1, mmcblk0, dm-0…
pub fn valid_disk(n: &str) -> bool {
    // a network drive: net:<major>:<minor>
    if let Some(d) = n.strip_prefix("net:") {
        return d.split_once(':').is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && a.len() < 8 && b.len() < 8 && (a.to_string() + b).chars().all(|c| c.is_ascii_digit()));
    }
    !n.is_empty() && n.len() <= 32 && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `virshadmin --io-helper`, run as root by pkexec. Reads the disk names
/// on stdin (one line, space separated, whenever they change), prints one
/// JSON line of activity a second, and quits when stdin closes (the app
/// stopped it or went away). Read-only: nothing it's told is a path or a
/// command.
pub fn helper_main() -> ! {
    let disks: Arc<Mutex<Vec<String>>> = Arc::default();
    {
        let disks = disks.clone();
        std::thread::spawn(move || {
            for line in std::io::stdin().lock().lines() {
                let Ok(line) = line else { break };
                *disks.lock().unwrap() = line.split_whitespace().filter(|n| valid_disk(n)).take(256).map(str::to_string).collect();
            }
            std::process::exit(0);
        });
    }
    let mut s = Sampler::default();
    let mut out = std::io::stdout().lock();
    loop {
        let names = disks.lock().unwrap().clone();
        let a = s.sample(&names);
        let line = serde_json::to_string(&a).unwrap_or_else(|_| "{}".into());
        if writeln!(out, "{line}").and_then(|_| out.flush()).is_err() {
            std::process::exit(0);
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum RootState {
    /// pkexec is asking for the password
    Asking,
    Running,
    Failed(String),
}

/// The app's end of the root helper.
pub struct RootIo {
    child: Option<Child>,
    stdin: Option<ChildStdin>,
    sent: String,
    shared: Arc<Mutex<(RootState, Option<Activity>)>>,
}

impl RootIo {
    /// Start the helper through pkexec; the desktop asks for the password.
    /// (VIRSHADMIN_IO_HELPER_DIRECT=1 runs it without pkexec, for testing.)
    pub fn start() -> Result<RootIo, String> {
        let exe = std::env::current_exe().map_err(|e| format!("can't find myself: {e}"))?;
        let mut cmd = if std::env::var_os("VIRSHADMIN_IO_HELPER_DIRECT").is_some() {
            Command::new(&exe)
        } else {
            let mut c = Command::new("pkexec");
            c.arg(&exe);
            c
        };
        let mut child = cmd
            .arg("--io-helper")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { "pkexec isn't installed (it comes with polkit: pala -S polkit)".to_string() } else { format!("running pkexec: {e}") })?;
        let stdout = child.stdout.take().ok_or("no pipe")?;
        let shared: Arc<Mutex<(RootState, Option<Activity>)>> = Arc::new(Mutex::new((RootState::Asking, None)));
        {
            let shared = shared.clone();
            std::thread::spawn(move || {
                let mut got = false;
                for line in std::io::BufReader::new(stdout).lines() {
                    let Ok(line) = line else { break };
                    if let Ok(a) = serde_json::from_str::<Activity>(&line) {
                        got = true;
                        *shared.lock().unwrap() = (RootState::Running, Some(a));
                    }
                }
                let mut g = shared.lock().unwrap();
                g.1 = None;
                g.0 = RootState::Failed(if got { "the root helper stopped".into() } else { "no password given, or polkit said no".into() });
            });
        }
        Ok(RootIo { stdin: child.stdin.take(), child: Some(child), sent: String::new(), shared })
    }

    pub fn state(&self) -> RootState {
        self.shared.lock().unwrap().0.clone()
    }

    /// Tell it the disks (when they change) and take its latest numbers.
    pub fn query(&mut self, disks: &[String]) -> Option<Activity> {
        let line = disks.join(" ");
        if line != self.sent {
            if let Some(w) = self.stdin.as_mut() {
                let _ = writeln!(w, "{line}").and_then(|_| w.flush());
            }
            self.sent = line;
        }
        self.shared.lock().unwrap().1.clone()
    }
}

impl Drop for RootIo {
    /// Closing its stdin makes the helper quit (we can't signal a root
    /// process); reap it in the background.
    fn drop(&mut self) {
        self.stdin.take();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill(); // works while pkexec still waits for the password
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_fdinfo_and_mounts() {
        let io = "rchar: 100\nwchar: 200\nsyscr: 1\nsyscw: 2\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n";
        assert_eq!(parse_io(io), Some((100, 200, 4096, 8192)));
        assert_eq!(parse_fdinfo("pos:\t1048576\nflags:\t0100000\nmnt_id:\t30\n"), Some((1048576, false)));
        assert_eq!(parse_fdinfo("pos:\t10\nflags:\t0100001\n"), Some((10, true)));
        assert_eq!(parse_fdinfo("pos:\t10\nflags:\t02100002\n"), Some((10, true)));
        let mi = "1 0 259:2 / / rw - btrfs /dev/nvme0n1p2 rw\n2 1 259:2 /@home /home rw - btrfs /dev/nvme0n1p2 rw\n\
                  3 1 8:17 / /home/me/mnt/big\\040disk rw - ext4 /dev/sdb1 rw\n4 1 0:5 / /proc rw - proc proc rw\n";
        let mi = format!("{mi}5 1 0:87 / /home/me/nas rw - nfs4 10.0.0.5:/tank rw,vers=4.2\n");
        let disks = vec!["nvme0n1".to_string(), "sdb".to_string(), "net:0:87".to_string()];
        let m = mount_table(&mi, &disks);
        assert_eq!(m.len(), 4);
        assert_eq!(disk_of("/home/me/nas/films/a.mkv", &m), Some("net:0:87"));
        assert!(valid_disk("net:0:87") && !valid_disk("net:../x") && !valid_disk("net:0:") && !valid_disk("net:a:1"));
        assert_eq!(disk_of("/home/me/movie.mkv", &m), Some("nvme0n1"));
        assert_eq!(disk_of("/home/me/mnt/big disk/movie.mkv", &m), Some("sdb"));
        assert_eq!(disk_of("/home/me/mnt/big diskette/x", &m), Some("nvme0n1"));
        assert!(valid_disk("nvme0n1") && valid_disk("dm-0") && !valid_disk("../etc") && !valid_disk("a b") && !valid_disk(""));
    }
}
