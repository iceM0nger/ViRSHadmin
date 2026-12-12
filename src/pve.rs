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
        let v = p.sh("pveversion").map_err(|e| if e.to_string().starts_with("can't log in") { e } else { e.context("is this a Proxmox VE server?") })?;
        Ok((p, v.trim().to_string()))
    }

    /// Run a command on the server (no shell metacharacters from outside:
    /// every caller builds `cmd` from checked values only).
    /// ssh with our options, up to the target; the remote command comes next.
    fn ssh(&self) -> Command {
        let mut c = Command::new("ssh");
        c.args(ssh_opts()).arg("--").arg(&self.target);
        c
    }

    pub(crate) fn sh(&self, cmd: &str) -> Result<String> {
        let out = self
            .ssh()
            .arg(format!("export LC_ALL=C; {cmd}"))
            .stdin(Stdio::null())
            .output()
            .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { anyhow!("ssh isn't installed (pala -S openssh)") } else { anyhow!("running ssh: {e}") })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let err = err.lines().filter(|l| !l.trim().is_empty() && !l.contains("perl: warning") && !l.contains("LC_ALL")).last().unwrap_or("").trim().to_string();
            if out.status.code() == Some(255) {
                bail!("{}", login_help(&self.target, &err));
            }
            bail!("{}", if err.is_empty() { format!("{cmd} failed") } else { err });
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    pub fn cluster(&self) -> Result<Cluster> {
        parse_resources(&self.sh("pvesh get /cluster/resources --output-format json")?)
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

// ------------------------------------------------------------ the server itself

fn section<'a>(out: &'a str, name: &str) -> &'a str {
    let tag = format!("@@{name}\n");
    out.split(tag.as_str()).nth(1).map(|r| r.split("@@").next().unwrap_or("")).unwrap_or("")
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PveDisk {
    pub dev: String,
    pub model: String,
    pub size: u64,
    pub kind: String,
    pub health: String,
    /// life left, %
    pub wearout: Option<u64>,
    pub used: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PveStorage {
    pub name: String,
    pub kind: String,
    pub content: String,
    pub used: u64,
    pub total: u64,
    pub active: bool,
    pub shared: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PveIface {
    pub name: String,
    pub kind: String,
    pub active: bool,
    pub cidr: String,
    pub gateway: String,
    pub ports: String,
    pub comment: String,
}

/// Facts that change slowly: read on connect and every few minutes.
#[derive(Clone, Debug, Default)]
pub struct NodeDetails {
    pub cpu_model: String,
    pub cores: u64,
    pub threads: u64,
    pub sockets: u64,
    pub mhz: f64,
    pub version: String,
    pub boot: String,
    pub ksm_shared: u64,
    pub disks: Vec<PveDisk>,
    pub storage: Vec<PveStorage>,
    pub ifaces: Vec<PveIface>,
    /// packages with an update waiting (None: couldn't tell)
    pub updates: Option<usize>,
}

pub fn parse_details(node: &str, out: &str) -> NodeDetails {
    let j = |name: &str| serde_json::from_str::<Value>(section(out, name).trim()).unwrap_or(Value::Null);
    let st = j("status");
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let n = |v: &Value| v.as_u64().or_else(|| v.as_str().and_then(|x| x.parse().ok())).unwrap_or(0);
    let ci = &st["cpuinfo"];
    let boot = match (st["boot-info"]["mode"].as_str(), st["boot-info"]["secureboot"].as_u64()) {
        (Some("efi"), Some(1)) => "UEFI, Secure Boot on".to_string(),
        (Some("efi"), _) => "UEFI, Secure Boot off".to_string(),
        (Some(m), _) => m.to_uppercase(),
        _ => String::new(),
    };
    let _ = node;
    let mut d = NodeDetails {
        cpu_model: s(&ci["model"]),
        cores: n(&ci["cores"]),
        threads: n(&ci["cpus"]),
        sockets: n(&ci["sockets"]),
        mhz: ci["mhz"].as_str().and_then(|x| x.parse().ok()).unwrap_or(0.0),
        version: s(&st["pveversion"]),
        boot,
        ksm_shared: n(&st["ksm"]["shared"]),
        ..Default::default()
    };
    for x in j("disks").as_array().into_iter().flatten() {
        d.disks.push(PveDisk {
            dev: s(&x["devpath"]),
            model: s(&x["model"]).replace('_', " "),
            size: n(&x["size"]),
            kind: s(&x["type"]),
            health: s(&x["health"]),
            wearout: x["wearout"].as_u64(),
            used: s(&x["used"]),
        });
    }
    d.disks.sort_by(|a, b| a.dev.cmp(&b.dev));
    for x in j("storage").as_array().into_iter().flatten() {
        d.storage.push(PveStorage {
            name: s(&x["storage"]),
            kind: s(&x["type"]),
            content: s(&x["content"]).replace(',', ", "),
            used: n(&x["used"]),
            total: n(&x["total"]),
            active: n(&x["active"]) == 1,
            shared: n(&x["shared"]) == 1,
        });
    }
    d.storage.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    for x in j("net").as_array().into_iter().flatten() {
        d.ifaces.push(PveIface {
            name: s(&x["iface"]),
            kind: s(&x["type"]),
            active: n(&x["active"]) == 1,
            cidr: s(&x["cidr"]),
            gateway: s(&x["gateway"]),
            ports: s(&x["bridge_ports"]),
            comment: s(&x["comments"]).trim().to_string(),
        });
    }
    // bridges first, then the rest by name
    d.ifaces.sort_by(|a, b| (a.kind != "bridge", &a.name).cmp(&(b.kind != "bridge", &b.name)));
    d.updates = section(out, "upd").trim().parse().ok();
    d
}

impl Pve {
    /// Disks (with SMART health), storage, network setup, versions, updates.
    pub fn node_details(&self, node: &str) -> Result<NodeDetails> {
        check_node(node)?;
        let g = |path: &str| format!("pvesh get /nodes/{node}/{path} --output-format json 2>/dev/null");
        let cmd = format!(
            "echo @@status; {}; echo; echo @@disks; {}; echo; echo @@storage; {}; echo; echo @@net; {}; echo; echo @@upd; {} | grep -o '\"Package\"' | wc -l; echo @@end",
            g("status"),
            g("disks/list"),
            g("storage"),
            g("network"),
            g("apt/update")
        );
        Ok(parse_details(node, &self.sh(&cmd)?))
    }
}

/// An SSH login failure, with what to do about it.
pub fn login_help(target: &str, err: &str) -> String {
    let why = if err.is_empty() { "no reason given" } else { err };
    let fix = if err.contains("Permission denied") {
        if std::env::var_os("SSH_AUTH_SOCK").is_none() {
            "No SSH agent is running, so a key with a passphrase can't be used (ViRSHadmin doesn't type passphrases). \
             Start one (systemctl --user enable --now ssh-agent), add your key (ssh-add), then Reconnect. \
             If the server doesn't have your key yet: ssh-copy-id"
                .to_string()
        } else if agent_empty() {
            "Your SSH agent is running but holds no keys, and the server refused the key files ssh tried on its own. \
             Add your key to the agent (ssh-add ~/.ssh/id_ed25519, it asks the passphrase once), \
             or copy it to the server once with ssh-copy-id; then Reconnect"
                .to_string()
        } else {
            "The server refused every key your SSH agent offered. Add yours with ssh-add (ssh-add -l lists them), \
             or copy it to the server once with ssh-copy-id; then Reconnect"
                .to_string()
        }
    } else if err.contains("Could not resolve") || err.contains("timed out") || err.contains("No route") || err.contains("refused") {
        "Check the address and that SSH (port 22) is reachable".to_string()
    } else {
        "It needs SSH key login; check that ssh in a terminal gets in without a password".to_string()
    };
    format!("can't log in to {target} over SSH: {why}\n\n{fix}")
}

/// The agent runs but has no keys loaded (`ssh-add -l` exits 1).
fn agent_empty() -> bool {
    std::process::Command::new("ssh-add")
        .arg("-l")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.code() == Some(1))
        .unwrap_or(false)
}

fn runtime_dir() -> std::path::PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR").map(Into::into).unwrap_or_else(std::env::temp_dir)
}

fn ssh_opts() -> Vec<String> {
    let cp = format!("ControlPath={}/virshadmin-ssh-%C", runtime_dir().display());
    ["-o", "BatchMode=yes", "-o", "ConnectTimeout=8", "-o", "ServerAliveInterval=10", "-o", "ControlMaster=auto", "-o", &cp, "-o", "ControlPersist=60"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

/// How a guest's console opens.
#[derive(Clone, Debug, PartialEq)]
pub enum Console {
    /// a .vv file for remote-viewer (SPICE through Proxmox's spiceproxy, or VNC through our tunnel)
    Viewer(std::path::PathBuf),
    /// a terminal window running this (containers)
    Terminal(Vec<String>),
}

impl Pve {
    /// Where SSH really goes (an alias resolved), for the SPICE proxy.
    fn address(&self) -> String {
        Command::new("ssh")
            .args(["-G", "--", &self.target])
            .output()
            .ok()
            .and_then(|o| String::from_utf8_lossy(&o.stdout).lines().find_map(|l| l.strip_prefix("hostname ").map(str::to_string)))
            .unwrap_or_else(|| self.target.rsplit('@').next().unwrap_or(&self.target).to_string())
    }

    /// The VM's display setting (vga: qxl means SPICE).
    fn vga(&self, g: &Guest) -> Result<String> {
        let out = self.sh(&format!("pvesh get /nodes/{}/qemu/{}/config --output-format json", g.node, g.vmid))?;
        let v: Value = serde_json::from_str(&out).context("Proxmox sent something that isn't JSON")?;
        Ok(v["vga"].as_str().unwrap_or("").to_string())
    }

    /// Get the console ready: a .vv file for VMs (SPICE when the VM has a
    /// SPICE display, else VNC tunnelled over SSH), a shell for containers.
    pub fn console(&self, g: &Guest) -> Result<Console> {
        check_node(&g.node)?;
        if g.state != VmState::Running && g.state != VmState::Paused {
            bail!("start it first: a console needs it running");
        }
        if g.kind == Kind::Ct {
            let mut cmd = vec!["ssh".to_string(), "-t".into()];
            cmd.extend(ssh_opts());
            cmd.extend(["--".into(), self.target.clone(), format!("pct enter {}", g.vmid)]);
            return Ok(Console::Terminal(cmd));
        }
        let vga = self.vga(g)?;
        let vv = if is_spice(&vga) {
            let addr = self.address();
            check_proxy(&addr)?;
            let out = self.sh(&format!("pvesh create /nodes/{}/qemu/{}/spiceproxy --proxy {addr} --output-format json", g.node, g.vmid))?;
            spice_vv(&out)?
        } else {
            let (port, password) = self.vnc_tunnel(g)?;
            format!("[virt-viewer]\ntype=vnc\nhost=127.0.0.1\nport={port}\npassword={password}\ntitle={} (VM {})\ndelete-this-file=1\n", vv_safe(&g.name), g.vmid)
        };
        Ok(Console::Viewer(write_private(&format!("virshadmin-console-{}.vv", g.vmid), &vv)?))
    }

    /// A local port that, once connected, runs `qm vncproxy` over SSH with a
    /// one-time ticket (the VNC password; Proxmox expires it after 30 s).
    fn vnc_tunnel(&self, g: &Guest) -> Result<(u16, String)> {
        use std::io::Read;
        use std::net::TcpListener;
        let mut raw = [0u8; 8];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut raw)?;
        const ABC: &[u8] = b"abcdefghijkmnopqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let ticket: String = raw.iter().map(|b| ABC[*b as usize % ABC.len()] as char).collect();
        let listener = TcpListener::bind("127.0.0.1:0").context("opening a local port")?;
        let port = listener.local_addr()?.port();
        let mut ssh = self.ssh();
        ssh.arg(format!("export LC_ALL=C LC_PVE_TICKET={ticket}; exec qm vncproxy {}", g.vmid));
        std::thread::spawn(move || {
            // one viewer, within a minute
            let _ = listener.set_nonblocking(true);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let sock = loop {
                match listener.accept() {
                    Ok((s, _)) => break s,
                    Err(_) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(100)),
                    Err(_) => return,
                }
            };
            let _ = sock.set_nonblocking(false);
            let Ok(mut child) = ssh.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return };
            let (Some(mut to_vm), Some(mut from_vm)) = (child.stdin.take(), child.stdout.take()) else { return };
            let (Ok(mut rd), mut wr) = (sock.try_clone(), sock) else { return };
            let up = std::thread::spawn(move || {
                let _ = std::io::copy(&mut rd, &mut to_vm);
            });
            let _ = std::io::copy(&mut from_vm, &mut wr);
            let _ = wr.shutdown(std::net::Shutdown::Both);
            let _ = child.kill();
            let _ = child.wait();
            let _ = up.join();
        });
        Ok((port, ticket))
    }
}

pub fn is_spice(vga: &str) -> bool {
    let t = vga.split(',').next().unwrap_or("").trim();
    t.starts_with("qxl")
}

fn check_proxy(a: &str) -> Result<()> {
    if a.is_empty() || a.starts_with('-') || !a.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c)) {
        bail!("odd server address {a:?}");
    }
    Ok(())
}

/// No new lines in a .vv value.
fn vv_safe(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

/// pvesh spiceproxy JSON -> a remote-viewer .vv file.
pub fn spice_vv(json: &str) -> Result<String> {
    let v: Value = serde_json::from_str(json).context("Proxmox sent something that isn't JSON")?;
    let o = v.as_object().ok_or_else(|| anyhow!("no SPICE settings from Proxmox"))?;
    if !o.contains_key("password") {
        bail!("no SPICE ticket from Proxmox");
    }
    let mut s = String::from("[virt-viewer]\n");
    for (k, val) in o {
        let val = match val {
            Value::String(x) => x.replace('\n', "\\n"),
            Value::Null => continue,
            x => x.to_string(),
        };
        s.push_str(&format!("{k}={}\n", vv_safe(&val)));
    }
    Ok(s)
}

/// A file only you can read (the console password is in it).
fn write_private(name: &str, content: &str) -> Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let p = runtime_dir().join(name);
    let _ = std::fs::remove_file(&p);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&p).with_context(|| format!("writing {}", p.display()))?;
    f.write_all(content.as_bytes())?;
    Ok(p)
}

/// Open `cmd` in a terminal window: $TERMINAL, then the usual ones.
pub fn open_terminal(cmd: &[String], title: &str) -> Result<()> {
    let have = |t: &str| std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(t).is_file()));
    let env_term = std::env::var("TERMINAL").ok().filter(|t| !t.is_empty() && have(t));
    let candidates = ["konsole", "kgx", "ptyxis", "gnome-terminal", "xfce4-terminal", "alacritty", "kitty", "foot", "wezterm", "xterm"];
    let term = env_term.or_else(|| candidates.iter().find(|t| have(t)).map(|t| t.to_string())).ok_or_else(|| anyhow!("no terminal app found: install one, e.g. pala -S konsole, or set $TERMINAL"))?;
    let mut c = Command::new(&term);
    match term.as_str() {
        "konsole" => c.args(["-p", &format!("tabtitle={title}"), "-e"]),
        "kgx" | "ptyxis" | "gnome-terminal" => c.arg("--"),
        "xfce4-terminal" => c.args(["-T", title, "-x"]),
        "alacritty" => c.args(["-T", title, "-e"]),
        "kitty" => c.args(["--title", title]),
        "foot" => c.args(["-T", title]),
        "wezterm" => c.args(["start", "--"]),
        _ => c.args(["-T", title, "-e"]),
    };
    c.args(cmd).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().with_context(|| format!("starting {term}"))?;
    Ok(())
}

/// Open a .vv file in remote-viewer (from virt-viewer).
pub fn open_viewer(vv: &std::path::Path) -> Result<()> {
    Command::new("remote-viewer")
        .arg(vv)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { anyhow!("remote-viewer isn't installed (pala -S virt-viewer)") } else { anyhow!("starting remote-viewer: {e}") })?;
    Ok(())
}

pub fn check_node(n: &str) -> Result<()> {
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

    #[test]
    fn consoles() {
        assert!(is_spice("qxl") && is_spice("qxl2,memory=32") && !is_spice("virtio") && !is_spice(""));
        let vv = spice_vv(r#"{"type":"spice","host":"pvespiceproxy:abc","password":"t1","proxy":"http://10.0.0.2:3128","tls-port":61000,"ca":"-----BEGIN-----\nX\n-----END-----\n","delete-this-file":1}"#).unwrap();
        assert!(vv.starts_with("[virt-viewer]\n") && vv.contains("password=t1\n") && vv.contains("tls-port=61000\n") && vv.contains("ca=-----BEGIN-----\\nX"), "{vv}");
        assert!(vv.lines().count() == 8, "{vv}");
        assert!(spice_vv("{}").is_err());
        assert!(check_proxy("10.10.1.2").is_ok() && check_proxy("a;b").is_err());
    }

    #[test]
    fn node_details() {
        let det = "@@status\n{\"cpuinfo\":{\"model\":\"AMD Ryzen 9 5950X\",\"cores\":16,\"cpus\":32,\"sockets\":1,\"mhz\":\"3939.9\"},\"boot-info\":{\"mode\":\"efi\",\"secureboot\":0},\"pveversion\":\"pve-manager/9.3.1/x\",\"current-kernel\":{\"release\":\"7.0.14-30-pve\"},\"uptime\":1322178,\"rootfs\":{\"used\":10,\"total\":100}}\n@@disks\n[{\"devpath\":\"/dev/sdc\",\"model\":\"ST6000VX0023-2EF110\",\"size\":6001175126016,\"type\":\"hdd\",\"health\":\"PASSED\",\"wearout\":\"N/A\",\"used\":\"linux_raid_member\"},{\"devpath\":\"/dev/nvme0n1\",\"model\":\"INTEL SSD\",\"size\":512,\"type\":\"nvme\",\"health\":\"PASSED\",\"wearout\":97,\"used\":\"BIOS boot\"}]\n@@storage\n[{\"storage\":\"local\",\"type\":\"dir\",\"content\":\"images,rootdir\",\"used\":5,\"total\":10,\"active\":1}]\n@@net\n[{\"iface\":\"enp7s0\",\"type\":\"eth\",\"active\":1},{\"iface\":\"vmbr0\",\"type\":\"bridge\",\"active\":1,\"cidr\":\"10.10.1.2/24\",\"gateway\":\"10.10.1.1\",\"bridge_ports\":\"enp7s0\"}]\n@@upd\n32\n@@end\n";
        let d = parse_details("pve", det);
        assert_eq!((d.cpu_model.as_str(), d.cores, d.threads, d.boot.as_str()), ("AMD Ryzen 9 5950X", 16, 32, "UEFI, Secure Boot off"));
        assert_eq!((d.disks[0].dev.as_str(), d.disks[0].wearout, d.disks[1].wearout), ("/dev/nvme0n1", Some(97), None));
        assert_eq!(d.storage[0].content, "images, rootdir");
        assert_eq!((d.ifaces[0].name.as_str(), d.ifaces[0].cidr.as_str()), ("vmbr0", "10.10.1.2/24"));
        assert_eq!(d.updates, Some(32));
    }

    /// Reads a real server (no changes): VIRSHADMIN_PVE_TEST=pve://host cargo test pve_live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn pve_live() {
        crate::platform::ssh_env();
        let uri = std::env::var("VIRSHADMIN_PVE_TEST").expect("set VIRSHADMIN_PVE_TEST");
        let (p, v) = Pve::open(&uri).unwrap();
        if std::env::var("VIRSHADMIN_PVE_DISKS").is_ok() {
            for g in p.cluster().unwrap().guests {
                let d = p.guest_details(&g).unwrap();
                for k in d.conf.disks.iter().filter(|k| !k.cdrom && k.volume.contains(':')) {
                    match p.disk_info(&k.volume) {
                        Ok(i) => println!("{} {} {:10} {} {} virt {} used {} snaps {}", g.kind.short(), g.vmid, k.slot, i.path, i.format, i.virtual_size, i.actual_size, i.snapshots),
                        Err(e) => println!("{} {} {:10} {} ERR {e:#}", g.kind.short(), g.vmid, k.slot, k.volume),
                    }
                }
            }
            if let Some(g) = p.cluster().unwrap().guests.iter().find(|g| g.state == crate::backend::VmState::Running && g.kind == Kind::Vm) {
                println!("io {} {:?}", g.vmid, p.drive_io(g).unwrap());
            }
            return;
        }
        if std::env::var("VIRSHADMIN_PVE_BACKUPS").is_ok() {
            for g in p.cluster().unwrap().guests {
                let b = p.backups(&g).unwrap();
                println!("{} {} stores {:?} backups {} jobs {}", g.kind.short(), g.vmid, b.stores, b.list.len(), b.jobs.len());
                for x in &b.list {
                    println!("   {} {} {} prot={} [{}]", x.volid, x.size, x.ctime, x.protected, x.notes);
                }
            }
            println!("next id {}", p.next_id().unwrap());
            return;
        }
        if std::env::var("VIRSHADMIN_PVE_GUESTS").is_ok() {
            for g in p.cluster().unwrap().guests {
                let d = p.guest_details(&g).unwrap();
                println!("##### {} {} {} ips {:?} ({}) snaps {} pass {:?}", g.kind.short(), g.vmid, g.name, d.ips, d.ip_note, d.conf.snaps.len(), d.conf.passthrough.iter().map(|(k, v)| (k.clone(), crate::pve_guest::pass_name(&d, k, v))).collect::<Vec<_>>());
                for sec in crate::pve_guest::overview(&g, &d) {
                    println!("== {}", sec.title);
                    for r in &sec.rows {
                        println!("  {}: {}  [{}]", r.label, r.value, r.note);
                    }
                }
            }
            return;
        }
        println!("{v}");
        let c = p.cluster().unwrap();
        for g in &c.guests {
            println!("{} {} {:?} {} {:?} {} cores {:.1}% {}/{} up {}", g.kind.short(), g.vmid, g.name, g.node, g.state, g.cpus, g.cpu * 100.0, g.mem, g.maxmem, uptime(g.uptime));
        }
        for n in &c.nodes {
            let d = p.node_details(&n.name).unwrap();
            println!("node {} online={} | {} {}c/{}t | {} | updates {:?}", n.name, n.online, d.cpu_model, d.cores, d.threads, d.boot, d.updates);
            for k in &d.disks {
                println!("  disk {} {} {} {} wear {:?}", k.dev, k.model, k.kind, k.health, k.wearout);
            }
            for s in &d.storage {
                println!("  storage {} {} {}/{}", s.name, s.kind, s.used, s.total);
            }
            for i in &d.ifaces {
                println!("  iface {} {} {} {}", i.name, i.kind, i.cidr, i.ports);
            }
        }
            let (sections, notes) = p.host_report(&c.nodes[0].name).unwrap();
            for sec in &sections {
                println!("== {}", sec.title);
                for r in &sec.rows {
                    println!("  {}: {}  [{}]", r.label, r.value, r.note);
                }
            }
            let mut sm = crate::hoststats::Sampler::remote();
            sm.disk_notes = notes;
            sm.feed(p.snapshot().unwrap());
            std::thread::sleep(std::time::Duration::from_secs(1));
            let t = std::time::Instant::now();
            sm.feed(p.snapshot().unwrap());
            let h = &sm.hist;
            println!("snapshot in {:?}: cpu {:.1}% cores {} groups {:?} mhz0 {:.0} mem {}/{} temps {:?} pkg {:.0} W ifaces {:?} disks {:?}",
                t.elapsed(), h.cpu.last(), h.cores.len(), h.groups.iter().map(|g| (g.cpus.len(), g.l3_kib)).collect::<Vec<_>>(), h.mhz.first().copied().unwrap_or(0.0),
                h.mem_used, h.mem_total, h.temps.iter().map(|t| (t.label.clone(), t.hist.last())).collect::<Vec<_>>(), h.power_pkg.last(),
                h.ifaces.iter().map(|i| (i.name.clone(), i.kind, i.addrs.len())).collect::<Vec<_>>(),
                h.disks.iter().map(|d| (d.name.clone(), d.kind, d.mounts.clone())).collect::<Vec<_>>());
            assert!(h.ready && !h.cores.is_empty());
        assert!(!c.nodes.is_empty());
    }
}
