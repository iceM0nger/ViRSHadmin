//! Proxmox VE over SSH. A connection URI `pve://HOST` (HOST being an SSH
//! alias or `user@host`) reads the server with `pvesh get … --output-format
//! json` and powers guests with `pvesh create …/status/<action>`, which
//! starts a Proxmox task and returns at once (like the web UI's buttons).
//! Logins are SSH-key only; one shared SSH connection is kept open for a
//! minute so the 2-second refresh stays cheap. Blocking: run on a worker.

use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::backend::VmState;

pub const SCHEME: &str = "pve://";

pub fn is_pve(uri: &str) -> bool {
    uri.starts_with(SCHEME)
}

/// The SSH target in `pve://HOST`: a plain host / alias, optionally `user@`.
pub fn target(uri: &str) -> Result<String> {
    let t = uri.strip_prefix(SCHEME).ok_or_else(|| anyhow!("not a pve:// URI"))?.trim_end_matches('/');
    let ok = !t.is_empty() && !t.starts_with('-') && t.chars().all(|c| c.is_ascii_alphanumeric() || "._-@:[]".contains(c)) && t.matches('@').count() <= 1;
    if !ok {
        bail!("{uri}: write it as pve://host, pve://user@host or pve://ssh-alias");
    }
    Ok(t.to_string())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// a QEMU VM (qm)
    Vm,
    /// an LXC container (pct)
    Ct,
}

impl Kind {
    pub fn api(self) -> &'static str {
        match self {
            Kind::Vm => "qemu",
            Kind::Ct => "lxc",
        }
    }
    pub fn short(self) -> &'static str {
        match self {
            Kind::Vm => "VM",
            Kind::Ct => "CT",
        }
    }
    pub fn long(self) -> &'static str {
        match self {
            Kind::Vm => "Virtual machine",
            Kind::Ct => "LXC container",
        }
    }
}

/// One guest, from /cluster/resources.
#[derive(Clone, Debug, PartialEq)]
pub struct Guest {
    pub vmid: u32,
    pub name: String,
    pub kind: Kind,
    pub node: String,
    pub state: VmState,
    /// "running", "stopped", … as Proxmox says it
    pub status: String,
    pub cpus: u32,
    /// 0..1 of all its cores
    pub cpu: f64,
    pub mem: u64,
    pub maxmem: u64,
    pub disk: u64,
    pub maxdisk: u64,
    pub uptime: u64,
    pub netin: u64,
    pub netout: u64,
    pub diskread: u64,
    pub diskwrite: u64,
    pub template: bool,
    /// backup, migrate, snapshot, … while one runs
    pub lock: String,
    pub tags: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub name: String,
    pub online: bool,
    pub cpus: u32,
    pub cpu: f64,
    pub mem: u64,
    pub maxmem: u64,
    pub disk: u64,
    pub maxdisk: u64,
    pub uptime: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Storage {
    pub name: String,
    pub node: String,
    pub used: u64,
    pub size: u64,
    pub ok: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Cluster {
    pub nodes: Vec<Node>,
    pub guests: Vec<Guest>,
    pub storage: Vec<Storage>,
}

fn u(v: &Value, k: &str) -> u64 {
    v[k].as_u64().or_else(|| v[k].as_f64().map(|f| f as u64)).unwrap_or(0)
}

/// /cluster/resources JSON -> nodes, guests (by VMID), storage.
pub fn parse_resources(json: &str) -> Result<Cluster> {
    let all: Vec<Value> = serde_json::from_str(json).context("Proxmox sent something that isn't JSON")?;
    let mut c = Cluster::default();
    for r in &all {
        let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
        match r["type"].as_str().unwrap_or("") {
            "node" => c.nodes.push(Node {
                name: s("node"),
                online: s("status") == "online",
                cpus: u(r, "maxcpu") as u32,
                cpu: r["cpu"].as_f64().unwrap_or(0.0),
                mem: u(r, "mem"),
                maxmem: u(r, "maxmem"),
                disk: u(r, "disk"),
                maxdisk: u(r, "maxdisk"),
                uptime: u(r, "uptime"),
            }),
            t @ ("qemu" | "lxc") => {
                let status = s("status");
                let state = match status.as_str() {
                    "running" => VmState::Running,
                    "stopped" => VmState::Off,
                    "paused" | "suspended" => VmState::Paused,
                    _ => VmState::Other,
                };
                c.guests.push(Guest {
                    vmid: u(r, "vmid") as u32,
                    name: s("name"),
                    kind: if t == "qemu" { Kind::Vm } else { Kind::Ct },
                    node: s("node"),
                    state,
                    status,
                    cpus: u(r, "maxcpu") as u32,
                    cpu: r["cpu"].as_f64().unwrap_or(0.0),
                    mem: u(r, "mem"),
                    maxmem: u(r, "maxmem"),
                    disk: u(r, "disk"),
                    maxdisk: u(r, "maxdisk"),
                    uptime: u(r, "uptime"),
                    netin: u(r, "netin"),
                    netout: u(r, "netout"),
                    diskread: u(r, "diskread"),
                    diskwrite: u(r, "diskwrite"),
                    template: u(r, "template") == 1,
                    lock: s("lock"),
                    tags: s("tags"),
                });
            }
            "storage" => c.storage.push(Storage { name: s("storage"), node: s("node"), used: u(r, "disk"), size: u(r, "maxdisk"), ok: s("status") == "available" }),
            _ => {}
        }
    }
    c.guests.sort_by_key(|g| g.vmid);
    c.nodes.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(c)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Start,
    Shutdown,
    Reboot,
    /// pull the plug
    Stop,
    /// VMs only: press reset
    Reset,
    Suspend,
    Resume,
}

impl Power {
    pub fn api(self) -> &'static str {
        match self {
            Power::Start => "start",
            Power::Shutdown => "shutdown",
            Power::Reboot => "reboot",
            Power::Stop => "stop",
            Power::Reset => "reset",
            Power::Suspend => "suspend",
            Power::Resume => "resume",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Power::Start => "Start",
            Power::Shutdown => "Shut down",
            Power::Reboot => "Reboot",
            Power::Stop => "Force stop",
            Power::Reset => "Reset",
            Power::Suspend => "Pause",
            Power::Resume => "Resume",
        }
    }
    pub fn allowed(self, kind: Kind) -> bool {
        !(kind == Kind::Ct && self == Power::Reset)
    }
}

pub struct Pve {
    pub uri: String,
    target: String,
}

impl Pve {
    /// Check we can log in and it's a Proxmox server.
    pub fn open(uri: &str) -> Result<(Pve, String)> {
        let p = Pve { uri: uri.to_string(), target: target(uri)? };
        let v = p.sh("pveversion").context("is this a Proxmox VE server?")?;
        Ok((p, v.trim().to_string()))
    }

    /// Run a command on the server (no shell metacharacters from outside:
    /// every caller builds `cmd` from checked values only).
    fn sh(&self, cmd: &str) -> Result<String> {
        let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
        let out = Command::new("ssh")
            .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "ServerAliveInterval=10"])
            .args(["-o", "ControlMaster=auto", "-o", &format!("ControlPath={runtime}/virshadmin-ssh-%C"), "-o", "ControlPersist=60"])
            .arg("--")
            .arg(&self.target)
            .arg(format!("export LC_ALL=C; {cmd}"))
            .stdin(Stdio::null())
            .output()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { anyhow!("ssh isn't installed (pala -S openssh)") } else { anyhow!("running ssh: {e}") })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.lines().filter(|l| !l.trim().is_empty() && !l.contains("perl: warning") && !l.contains("LC_ALL")).last().unwrap_or("").trim().to_string();
            if out.status.code() == Some(255) {
                bail!("can't log in to {} over SSH: {}. It needs key login (ssh-copy-id), no password prompts", self.target, if err.is_empty() { "no reason given".into() } else { err });
            }
            bail!("{}", if err.is_empty() { format!("{cmd} failed") } else { err });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn cluster(&self) -> Result<Cluster> {
        parse_resources(&self.sh("pvesh get /cluster/resources --output-format json")?)
    }

    /// Node facts for the host page: CPU model, kernel, PVE version.
    pub fn node_status(&self, node: &str) -> Result<Value> {
        check_node(node)?;
        let out = self.sh(&format!("pvesh get /nodes/{node}/status --output-format json"))?;
        serde_json::from_str(&out).context("Proxmox sent something that isn't JSON")
    }

    /// Start a power task; returns its UPID.
    pub fn power(&self, g: &Guest, p: Power) -> Result<String> {
        check_node(&g.node)?;
        if !p.allowed(g.kind) {
            bail!("containers have no reset; use Reboot");
        }
        if g.template {
            bail!("{} is a template; clone it to run it", g.vmid);
        }
        let out = self.sh(&format!("pvesh create /nodes/{}/{}/{}/status/{} --output-format json", g.node, g.kind.api(), g.vmid, p.api()))?;
        Ok(out.trim().trim_matches('"').to_string())
    }
}

fn check_node(n: &str) -> Result<()> {
    if n.is_empty() || !n.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
        bail!("odd node name {n:?}");
    }
    Ok(())
}

/// "3d 4h", "5h 12m", "7m"
pub fn uptime(s: u64) -> String {
    let (d, h, m) = (s / 86400, s % 86400 / 3600, s % 3600 / 60);
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RES: &str = r#"[
 {"id":"qemu/100","type":"qemu","vmid":100,"name":"dune-Server","node":"pve","status":"running","maxcpu":8,"cpu":0.0134,"mem":2882707456,"maxmem":21474836480,"maxdisk":107374182400,"disk":0,"uptime":1319750,"netin":5,"netout":6,"template":0},
 {"id":"lxc/105","type":"lxc","vmid":105,"name":"NGiNX-nPm","node":"pve","status":"stopped","maxcpu":1,"cpu":0,"mem":0,"maxmem":536870912,"uptime":0,"template":0,"tags":"web;proxy"},
 {"id":"qemu/9000","type":"qemu","vmid":9000,"name":"tpl","node":"pve","status":"stopped","template":1},
 {"id":"node/pve","type":"node","node":"pve","status":"online","maxcpu":32,"cpu":0.0049,"mem":41278005248,"maxmem":67318743040,"uptime":1319993},
 {"id":"storage/pve/local","type":"storage","storage":"local","node":"pve","status":"available","disk":100,"maxdisk":493948329984},
 {"id":"network/pve/zone/localnetwork","type":"network","status":"ok"}
]"#;

    #[test]
    fn resources() {
        let c = parse_resources(RES).unwrap();
        assert_eq!(c.guests.len(), 3);
        let g = &c.guests[0];
        assert_eq!((g.vmid, g.name.as_str(), g.kind, g.state, g.cpus), (100, "dune-Server", Kind::Vm, VmState::Running, 8));
        assert_eq!((c.guests[1].kind, c.guests[1].state, c.guests[1].tags.as_str()), (Kind::Ct, VmState::Off, "web;proxy"));
        assert!(c.guests[2].template);
        assert_eq!((c.nodes[0].name.as_str(), c.nodes[0].cpus, c.nodes[0].online), ("pve", 32, true));
        assert_eq!(c.storage[0].name, "local");
    }

    #[test]
    fn targets_and_power() {
        assert_eq!(target("pve://pve").unwrap(), "pve");
        assert_eq!(target("pve://root@10.10.1.2/").unwrap(), "root@10.10.1.2");
        for bad in ["pve://", "pve://-oProxyCommand=x", "pve://a;b", "pve://a b", "pve://$(x)"] {
            assert!(target(bad).is_err(), "{bad}");
        }
        assert!(!Power::Reset.allowed(Kind::Ct) && Power::Reset.allowed(Kind::Vm));
        assert!(check_node("pve").is_ok() && check_node("a;b").is_err());
        assert_eq!((uptime(1319750), uptime(7500), uptime(90)), ("15d 6h".into(), "2h 5m".into(), "1m".into()));
    }

    /// Reads a real server (no changes): VIRSHADMIN_PVE_TEST=pve://host cargo test pve_live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn pve_live() {
        let uri = std::env::var("VIRSHADMIN_PVE_TEST").expect("set VIRSHADMIN_PVE_TEST");
        let (p, v) = Pve::open(&uri).unwrap();
        println!("{v}");
        let c = p.cluster().unwrap();
        for g in &c.guests {
            println!("{} {} {:?} {} {:?} {} cores {:.1}% {}/{} up {}", g.kind.short(), g.vmid, g.name, g.node, g.state, g.cpus, g.cpu * 100.0, g.mem, g.maxmem, uptime(g.uptime));
        }
        for n in &c.nodes {
            println!("node {} online={} {} threads, cpu model {:?}", n.name, n.online, n.cpus, p.node_status(&n.name).unwrap()["cpuinfo"]["model"]);
        }
        assert!(!c.nodes.is_empty());
    }
}
