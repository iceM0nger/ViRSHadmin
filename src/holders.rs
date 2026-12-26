//! Programs that keep a mounted disk busy (a terminal inside it, an open file),
//! and closing them so it can be unmounted. Read from /proc; as root it sees and
//! closes everyone's programs, otherwise only this user's.

use std::collections::HashSet;
use std::path::Path;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct Holder {
    pub pid: i32,
    /// for people: "zsh (terminal in dolphin)"
    pub name: String,
}

const SHELLS: &[&str] = &["zsh", "bash", "fish", "sh", "dash", "ksh", "nu"];

/// Is `link` (from /proc) `dir` or something in it? Containers see the same
/// folder with a prefix (/run/host/home/…), so it may start later in the path.
fn inside(link: &str, dir: &str) -> bool {
    link.match_indices(dir).any(|(i, _)| matches!(link.as_bytes().get(i + dir.len()), None | Some(b'/') | Some(b' ')))
}

fn comm(pid: i32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim().to_string()
}

fn parent(pid: i32) -> i32 {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    s.lines().find_map(|l| l.strip_prefix("PPid:")?.trim().parse().ok()).unwrap_or(0)
}

fn pids() -> Vec<i32> {
    let Ok(d) = std::fs::read_dir("/proc") else { return vec![] };
    d.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()
}

fn uses(pid: i32, dir: &str) -> bool {
    let p = format!("/proc/{pid}");
    let link = |f: &Path| std::fs::read_link(f).is_ok_and(|l| inside(&l.to_string_lossy(), dir));
    ["cwd", "root", "exe"].iter().any(|f| link(&Path::new(&p).join(f)))
        || std::fs::read_dir(format!("{p}/fd")).is_ok_and(|d| d.flatten().any(|e| link(&e.path())))
        || std::fs::read_to_string(format!("{p}/maps")).is_ok_and(|m| m.lines().any(|l| l.find('/').is_some_and(|i| inside(&l[i..], dir))))
}

/// ViRSHadmin and what it was started from: never closed.
fn ours() -> HashSet<i32> {
    let mut out = HashSet::from([1]);
    let mut p = std::process::id() as i32;
    while p > 1 && out.insert(p) {
        p = parent(p);
    }
    out
}

/// The guestmount that serves `dir`.
fn servers(dir: &str) -> Vec<i32> {
    let serves = |p: &i32| std::fs::read(format!("/proc/{p}/cmdline")).is_ok_and(|c| c.split(|b| *b == 0).any(|a| a == dir.as_bytes()));
    pids().into_iter().filter(|p| comm(*p) == "guestmount" && serves(p)).collect()
}

/// Everything that uses files or folders in `dir`.
pub fn holders(dir: &Path) -> Vec<Holder> {
    let dir = dir.to_string_lossy();
    let (ours, servers) = (ours(), servers(&dir));
    pids()
        .into_iter()
        .filter(|p| !ours.contains(p) && !servers.contains(p) && uses(*p, &dir))
        .map(|pid| {
            let name = comm(pid);
            let up = comm(parent(pid));
            let name = if SHELLS.contains(&name.as_str()) && !up.is_empty() { format!("{name} (terminal in {up})") } else { name };
            Holder { pid, name }
        })
        .collect()
}

/// Their names, each once.
pub fn names(h: &[Holder]) -> String {
    let mut out: Vec<&str> = Vec::new();
    for x in h {
        if !out.contains(&x.name.as_str()) {
            out.push(&x.name);
        }
    }
    out.join(", ")
}

fn wait_until(limit: Duration, done: impl Fn() -> bool) -> bool {
    let t = Instant::now();
    while !done() {
        if t.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

/// Close whatever uses `dir`: ask first (hang up + terminate), and after 3 s force
/// what's left (a shell at its prompt ignores being asked). Returns what's still there.
pub fn close(dir: &Path) -> Vec<Holder> {
    let send = |sigs: &[i32]| {
        for h in holders(dir) {
            for s in sigs {
                unsafe { libc::kill(h.pid, *s) };
            }
        }
    };
    send(&[libc::SIGHUP, libc::SIGTERM]);
    if !wait_until(Duration::from_secs(3), || holders(dir).is_empty()) {
        send(&[libc::SIGKILL]);
        wait_until(Duration::from_secs(2), || holders(dir).is_empty());
    }
    holders(dir)
}

/// After unmounting, guestmount still writes the last data out: wait for it to end.
pub fn wait_written(dir: &Path) -> bool {
    let dir = dir.to_string_lossy();
    wait_until(Duration::from_secs(60), || servers(&dir).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn paths() {
        let d = "/home/me/mnt/virtual/a-vda";
        assert!(inside(d, d) && inside("/home/me/mnt/virtual/a-vda/x/y", d));
        assert!(inside("/run/host/home/me/mnt/virtual/a-vda/x", d));
        assert!(inside("/home/me/mnt/virtual/a-vda (deleted)", d));
        assert!(!inside("/home/me/mnt/virtual/a-vda2/x", d) && !inside("/home/me", d));
    }

    #[test]
    fn finds_and_closes_only_what_is_inside() {
        let base = std::env::temp_dir().join(format!("virshadmin-hold-{}", std::process::id()));
        let (dir, other) = (base.join("in"), base.join("in2"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(dir.join("f"), "x").unwrap();
        // one that ignores being asked, like a shell at its prompt; one with an open file; a bystander
        let mut stubborn = Command::new("sh").args(["-c", "trap '' HUP TERM; while :; do sleep 0.1; done"]).current_dir(&dir).spawn().unwrap();
        let mut file = Command::new("sleep").arg("60").stdin(std::fs::File::open(dir.join("f")).unwrap()).spawn().unwrap();
        let mut bystander = Command::new("sleep").arg("60").current_dir(&other).spawn().unwrap();
        // reap them as they end, so they don't linger as zombies
        std::thread::sleep(Duration::from_millis(200));
        let h = holders(&dir);
        let has = |p: u32| h.iter().any(|x| x.pid == p as i32);
        assert!(has(stubborn.id()) && has(file.id()) && !has(bystander.id()), "{h:?}");
        assert!(names(&h).contains("sleep"));
        assert!(close(&dir).is_empty());
        assert!(!stubborn.wait().unwrap().success() && !file.wait().unwrap().success());
        assert!(bystander.try_wait().unwrap().is_none(), "the bystander still runs");
        bystander.kill().unwrap();
        bystander.wait().unwrap();
        std::fs::remove_dir_all(&base).unwrap();
    }
}
