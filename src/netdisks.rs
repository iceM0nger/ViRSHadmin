//! Network drives: NAS shares over NFS, SMB/CIFS, SSHFS and other FUSE
//! network file systems. They aren't in /proc/diskstats, so speeds come
//! from /proc/self/mountstats (NFS keeps bytes and timings per mount) and
//! /proc/fs/cifs/Stats (SMB); the others are listed without speeds.
//! Free space is asked in the background: a NAS that's gone away would
//! hang the asking thread, never the app.

use crate::hoststats::Ring;
use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// One mounted network drive.
#[derive(Clone, Debug, Default)]
pub struct Share {
    /// "net:0:87" (the mount's device number): the same key the Disks view
    /// and the activity sampler use
    pub key: String,
    /// where it's mounted, the shortest of its mount points
    pub mount: String,
    /// "10.10.10.5:/mnt/MediA" or "//nas/share"
    pub source: String,
    pub server: String,
    /// "NFS 4.2", "SMB 3.1.1", "SSHFS"…
    pub kind: String,
    pub size: u64,
    pub free: u64,
    /// the NAS didn't answer the last free-space question in time
    pub stalled: bool,
    /// bytes per second (only when the file system counts them)
    pub read: Ring,
    pub write: Ring,
    /// average time a read or write took on the server, ms (NFS)
    pub response: Ring,
    pub read_total: u64,
    pub write_total: u64,
    /// speeds are known (NFS, SMB with stats)
    pub counted: bool,
}

/// Network file system types we list.
pub fn is_network(fstype: &str) -> bool {
    matches!(fstype, "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" | "ceph" | "glusterfs" | "davfs" | "afs")
        || fstype.strip_prefix("fuse.").is_some_and(|f| matches!(f, "sshfs" | "rclone" | "s3fs" | "davfs2" | "smbnetfs" | "glusterfs" | "cephfs" | "juicefs" | "gcsfuse"))
}

fn kind(fstype: &str, opts: &str) -> String {
    let vers = opts.split(',').find_map(|o| o.strip_prefix("vers=")).unwrap_or("");
    let base = match fstype {
        "nfs" | "nfs4" => "NFS",
        "cifs" | "smb3" | "smbfs" => "SMB",
        "fuse.sshfs" => "SSHFS",
        "fuse.rclone" => "rclone",
        "fuse.s3fs" => "S3",
        "9p" => "9p",
        "ceph" | "fuse.cephfs" => "Ceph",
        "davfs" | "fuse.davfs2" => "WebDAV",
        other => other.strip_prefix("fuse.").unwrap_or(other),
    };
    if vers.is_empty() || !matches!(base, "NFS" | "SMB") {
        base.to_string()
    } else if base == "SMB" && vers == "default" {
        "SMB".into()
    } else {
        format!("{base} {vers}")
    }
}

fn server_of(source: &str) -> String {
    if let Some(r) = source.strip_prefix("//") {
        return r.split('/').next().unwrap_or(r).to_string();
    }
    // nfs "host:/path", sshfs "user@host:/path", "[fe80::1]:/x"
    let s = source.rsplit_once(":/").map(|(h, _)| h).or_else(|| source.split_once(':').map(|(h, _)| h)).unwrap_or(source);
    s.rsplit('@').next().unwrap_or(s).trim_matches(['[', ']']).to_string()
}

/// Mounts only the system makes, not where you'd look for your files.
fn plumbing(at: &str) -> bool {
    at.starts_with("/run/") || at.starts_with("/proc") || at.starts_with("/sys") || at.contains("/containers/storage/") || at.starts_with("/var/lib/")
}

/// (device "0:87", mount point, fstype, source, super options), one per
/// device: its shortest real mount point.
pub fn parse_shares(mountinfo: &str) -> Vec<(String, String, String, String, String)> {
    let mut by: HashMap<String, (String, String, String, String, String)> = HashMap::new();
    for l in mountinfo.lines() {
        let Some((left, right)) = l.split_once(" - ") else { continue };
        let f: Vec<&str> = left.split_whitespace().collect();
        let r: Vec<&str> = right.split_whitespace().collect();
        let (Some(dev), Some(root), Some(at), Some(fstype)) = (f.get(2), f.get(3), f.get(4), r.first()) else { continue };
        if !is_network(fstype) || *root != "/" {
            continue;
        }
        let at = at.replace("\\040", " ");
        if plumbing(&at) {
            continue;
        }
        let e = (dev.to_string(), at, fstype.to_string(), r.get(1).unwrap_or(&"").replace("\\040", " "), r.get(2).unwrap_or(&"").to_string());
        match by.get(*dev) {
            Some(old) if old.1.len() <= e.1.len() => {}
            _ => {
                by.insert(dev.to_string(), e);
            }
        }
    }
    let mut v: Vec<_> = by.into_values().collect();
    v.sort_by(|a, b| a.1.cmp(&b.1));
    v
}

/// NFS counters per mount point: (bytes read from the server, written to
/// it, READ+WRITE ops, their total execute ms).
pub fn parse_mountstats(t: &str) -> HashMap<String, (u64, u64, u64, u64)> {
    let mut out = HashMap::new();
    let mut cur: Option<String> = None;
    let mut c = (0u64, 0u64, 0u64, 0u64);
    let flush = |cur: &mut Option<String>, c: &mut (u64, u64, u64, u64), out: &mut HashMap<String, _>| {
        if let Some(m) = cur.take() {
            out.insert(m, *c);
        }
        *c = (0, 0, 0, 0);
    };
    for l in t.lines() {
        if let Some(rest) = l.strip_prefix("device ") {
            flush(&mut cur, &mut c, &mut out);
            if rest.contains(" with fstype nfs") {
                cur = rest.split_once(" mounted on ").and_then(|(_, r)| r.split_once(" with fstype ")).map(|(m, _)| m.replace("\\040", " "));
            }
            continue;
        }
        if cur.is_none() {
            continue;
        }
        let l = l.trim();
        if let Some(b) = l.strip_prefix("bytes:") {
            // normal read, normal write, direct read, direct write, server read, server write…
            let n: Vec<u64> = b.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if n.len() >= 6 {
                c.0 = n[4];
                c.1 = n[5];
            }
        } else if let Some(op) = l.strip_prefix("READ:").or_else(|| l.strip_prefix("WRITE:")) {
            // ops trans timeouts sent recv queue rtt execute
            let n: Vec<u64> = op.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if n.len() >= 8 {
                c.2 += n[0];
                c.3 += n[7];
            }
        }
    }
    flush(&mut cur, &mut c, &mut out);
    out
}

/// SMB counters per share ("\\server\share" -> (read, written)).
pub fn parse_cifs_stats(t: &str) -> HashMap<String, (u64, u64)> {
    let mut out = HashMap::new();
    let mut cur: Option<String> = None;
    for l in t.lines() {
        let l = l.trim();
        // "1) \\server\share" (newer kernels add "Mounts: 1 ..." after it)
        if let Some((n, rest)) = l.split_once(") ") {
            if n.chars().all(|c| c.is_ascii_digit()) && rest.starts_with("\\\\") {
                cur = Some(rest.split_whitespace().next().unwrap_or(rest).to_lowercase());
                continue;
            }
        }
        let Some(k) = &cur else { continue };
        if l.starts_with("Bytes read:") {
            let n: Vec<u64> = l.split_whitespace().filter_map(|x| x.parse().ok()).collect();
            if n.len() >= 2 {
                out.insert(k.clone(), (n[0], n[1]));
            }
        }
    }
    out
}

/// size and free bytes, as `df` would say
fn statvfs(path: &str) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(path).ok()?;
    let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut s) } == 0).then(|| (s.f_blocks as u64 * s.f_frsize as u64, s.f_bavail as u64 * s.f_frsize as u64))
}

#[derive(Default)]
pub struct Sampler {
    prev: HashMap<String, (u64, u64, u64, u64)>,
    /// mount -> (asked at, answer): free-space questions in flight
    space: Arc<Mutex<HashMap<String, (Instant, Option<(u64, u64)>, bool)>>>,
    ticks: u64,
}

impl Sampler {
    /// Refresh `shares` (keeps their history); `secs` since the last call.
    pub fn sample(&mut self, shares: &mut Vec<Share>, secs: f64) {
        self.ticks += 1;
        let mi = fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let found = parse_shares(&mi);
        if found.is_empty() {
            shares.clear();
            return;
        }
        let nfs = fs::read_to_string("/proc/self/mountstats").map(|t| parse_mountstats(&t)).unwrap_or_default();
        let cifs = fs::read_to_string("/proc/fs/cifs/Stats").map(|t| parse_cifs_stats(&t)).unwrap_or_default();
        let mut list = Vec::new();
        let mut now_prev = HashMap::new();
        for (dev, at, fstype, source, opts) in found {
            let key = format!("net:{dev}");
            let mut s = shares.iter().find(|s| s.key == key).cloned().unwrap_or_default();
            s.key = key.clone();
            s.mount = at.clone();
            s.server = server_of(&source);
            s.source = source.clone();
            s.kind = kind(&fstype, &opts);
            let counters = if fstype.starts_with("nfs") {
                nfs.get(&at).copied()
            } else if fstype.starts_with("smb") || fstype == "cifs" {
                cifs.get(&source.replace('/', "\\").to_lowercase()).map(|&(r, w)| (r, w, 0, 0))
            } else {
                None
            };
            s.counted = counters.is_some();
            if let Some(c) = counters {
                s.read_total = c.0;
                s.write_total = c.1;
                if let Some(p) = self.prev.get(&key) {
                    s.read.push(c.0.saturating_sub(p.0) as f64 / secs);
                    s.write.push(c.1.saturating_sub(p.1) as f64 / secs);
                    let ops = c.2.saturating_sub(p.2);
                    s.response.push(if ops > 0 { c.3.saturating_sub(p.3) as f64 / ops as f64 } else { 0.0 });
                }
                now_prev.insert(key, c);
            }
            self.free_space(&mut s);
            list.push(s);
        }
        self.prev = now_prev;
        *shares = list;
    }

    /// Ask for free space every 10 s in a thread of its own; a share that
    /// takes over 5 s to answer is marked stalled, and isn't asked again
    /// until it answers.
    fn free_space(&self, s: &mut Share) {
        let mut g = self.space.lock().unwrap();
        let now = Instant::now();
        let ask = match g.get(&s.mount) {
            None => true,
            Some((at, _, done)) => *done && now.duration_since(*at) >= Duration::from_secs(10),
        };
        if let Some((at, ans, done)) = g.get(&s.mount) {
            if let Some((size, free)) = ans {
                (s.size, s.free) = (*size, *free);
            }
            s.stalled = !done && now.duration_since(*at) > Duration::from_secs(5);
        }
        if ask {
            let old = g.get(&s.mount).and_then(|e| e.1);
            g.insert(s.mount.clone(), (now, old, false));
            let (space, mount) = (self.space.clone(), s.mount.clone());
            std::thread::spawn(move || {
                let r = statvfs(&mount);
                if let Some(e) = space.lock().unwrap().get_mut(&mount) {
                    e.1 = r.or(e.1);
                    e.2 = true;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shares_and_counters() {
        let mi = "1 0 0:87 / /home/me/mnt/ai rw - nfs4 10.10.10.5:/mnt/Ai/Ai rw,vers=4.2,hard\n\
                  2 0 0:87 / /run/host/home/me/mnt/ai rw - nfs4 10.10.10.5:/mnt/Ai/Ai rw,vers=4.2\n\
                  3 0 0:90 / /mnt/smb\\040share rw - cifs //nas/Public rw,vers=3.1.1\n\
                  4 0 0:91 / /home/me/box rw - fuse.sshfs me@box.lan:/srv rw\n\
                  5 0 0:92 /sub /home/me/bind rw - nfs4 10.10.10.5:/mnt/x rw\n\
                  6 0 8:1 / / rw - ext4 /dev/sda1 rw\n";
        let s = parse_shares(mi);
        assert_eq!(s.len(), 3, "{s:?}");
        // sorted by mount point; the /run/host copy and the bind mount are left out
        assert_eq!((s[1].0.as_str(), s[1].1.as_str()), ("0:87", "/home/me/mnt/ai"));
        assert_eq!(kind(&s[1].2, &s[1].4), "NFS 4.2");
        assert_eq!(s[2].1, "/mnt/smb share");
        assert_eq!(kind(&s[2].2, &s[2].4), "SMB 3.1.1");
        assert_eq!(kind(&s[0].2, &s[0].4), "SSHFS");
        assert_eq!(server_of("10.10.10.5:/mnt/Ai"), "10.10.10.5");
        assert_eq!(server_of("//nas/Public"), "nas");
        assert_eq!(server_of("me@box.lan:/srv"), "box.lan");
        assert_eq!(server_of("[fe80::1]:/x"), "fe80::1");

        let ms = "device sysfs mounted on /sys with fstype sysfs\n\
                  device 10.10.10.5:/mnt/Ai/Ai mounted on /home/me/mnt/ai with fstype nfs4 statvers=1.1\n\
                  \tbytes:\t10 20 0 0 1000 2000 0 0\n\tper-op statistics\n\
                  \t        READ: 4 4 0 100 200 1 30 40 0\n\t       WRITE: 1 1 0 100 200 1 5 10 0\n\
                  \t      COMMIT: 9 9 0 0 0 0 0 999 0\n\
                  device 10.10.10.5:/x mounted on /mnt/my\\040nas with fstype nfs statvers=1.1\n\tbytes:\t0 0 0 0 7 8 0 0\n";
        let m = parse_mountstats(ms);
        assert_eq!(m.get("/home/me/mnt/ai"), Some(&(1000, 2000, 5, 50)));
        assert_eq!(m.get("/mnt/my nas"), Some(&(7, 8, 0, 0)));
        assert_eq!(m.len(), 2);

        let cs = "Resources in use\nCIFS Session: 1\n\n1) \\\\nas\\Public\nSMBs: 12\nBytes read: 4096  Bytes written: 512\n";
        assert_eq!(parse_cifs_stats(cs).get("\\\\nas\\public"), Some(&(4096, 512)));
        assert_eq!("//nas/Public".replace('/', "\\").to_lowercase(), "\\\\nas\\public");
    }
}
