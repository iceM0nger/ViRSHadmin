//! VM commands from the shell: `virshadmin start frostlion-gpu` and friends.
//! The same calls as the app's buttons, without a window.

use anyhow::{Result, bail};

use crate::backend::{Action, Backend, VmState};
use crate::pve::{Power, Pve};

pub const COMMANDS: &[&str] = &["update", "list", "start", "shutdown", "reboot", "stop", "reset", "suspend", "resume"];

pub const HELP: &str = "\
VM commands (no window; use -c/--uri for another connection):
  virshadmin list                 every VM with its state
  virshadmin start NAME           start (refused while one of its disks is mounted on this PC)
  virshadmin shutdown NAME        ask the guest to shut down (ACPI)
  virshadmin reboot NAME          ask the guest to reboot
  virshadmin stop NAME            force off (pull the plug)
  virshadmin reset NAME           press reset
  virshadmin suspend NAME         pause
  virshadmin resume NAME          resume a paused VM
  Proxmox guests by name or ID:   virshadmin -c pve://HOST start 140

Updates:
  virshadmin update --check       is a newer release out?
  virshadmin update               download, check and install it (copies in ~/.local)
";

pub fn is_command(w: &str) -> bool {
    COMMANDS.contains(&w)
}

/// Which connection: -c/--uri, else the one the app used last, else qemu:///system.
fn uri(given: Option<String>) -> String {
    given.or(crate::config::Config::load().last).unwrap_or_else(|| "qemu:///system".into())
}

/// Run one command; exit code 0 on success, 1 on failure, 2 on bad use.
pub fn run(cmd: &str, args: &[String], given_uri: Option<String>) -> i32 {
    if cmd == "update" {
        return match update(args) {
            Ok(m) => {
                println!("{m}");
                0
            }
            Err(e) => {
                eprintln!("virshadmin: {e:#}");
                1
            }
        };
    }
    let uri = uri(given_uri);
    let r = if crate::pve::is_pve(&uri) { run_pve(cmd, args, &uri) } else { run_libvirt(cmd, args, &uri) };
    match r {
        Ok(msg) => {
            if !msg.is_empty() {
                println!("{msg}");
            }
            0
        }
        Err(e) => {
            eprintln!("virshadmin: {e:#}");
            1
        }
    }
}

fn update(args: &[String]) -> Result<String> {
    use crate::update as up;
    let check_only = match args {
        [] => false,
        [a] if a == "--check" => true,
        _ => bail!("use: virshadmin update [--check]"),
    };
    let r = up::latest();
    let mut cfg = crate::config::Config::load();
    cfg.update_last = up::now();
    cfg.update_error = r.as_ref().err().map(|e| format!("{e:#}")).unwrap_or_default();
    if let Ok(r) = &r {
        let newer = up::is_newer(&r.version, up::VERSION);
        cfg.update_version = if newer { r.version.clone() } else { String::new() };
        cfg.update_notes = if newer { r.notes.clone() } else { String::new() };
    }
    cfg.save();
    let r = r?;
    if !up::is_newer(&r.version, up::VERSION) {
        return Ok(format!("ViRSHadmin {} is up to date (newest release: {})", up::VERSION, r.version));
    }
    let head = format!("ViRSHadmin {} is available (this is {})\n\n{}\n", r.version, up::VERSION, up::plain_notes(&r.notes));
    if up::managed() {
        let msg = format!("{head}\nUpdate available: {}", up::MANAGED);
        if check_only {
            return Ok(msg);
        }
        bail!("{msg}");
    }
    if check_only {
        return Ok(format!("{head}\nInstall it with: virshadmin update"));
    }
    println!("{head}");
    println!("Downloading and checking {} …", r.tarball.rsplit('/').next().unwrap_or(""));
    let out = up::install(&r)?;
    let mut cfg = crate::config::Config::load();
    cfg.update_version.clear();
    cfg.update_notes.clear();
    cfg.save();
    Ok(format!("{}\nUpdated to {}. Restart ViRSHadmin if it's open (tray icon → Quit, then start it again).", out.lines().next().unwrap_or(""), r.version))
}

fn one_name<'a>(cmd: &str, args: &'a [String]) -> Result<&'a str> {
    match args {
        [n] => Ok(n),
        [] => bail!("{cmd} needs a VM name, e.g. virshadmin {cmd} my-vm"),
        _ => bail!("{cmd} takes one VM name"),
    }
}

fn action(cmd: &str) -> Option<(Action, &'static str)> {
    Some(match cmd {
        "start" => (Action::Start, "started"),
        "shutdown" => (Action::Shutdown, "shutdown requested (the guest must react to ACPI)"),
        "reboot" => (Action::Reboot, "reboot requested"),
        "stop" => (Action::ForceOff, "powered off"),
        "reset" => (Action::Reset, "reset"),
        "suspend" => (Action::Pause, "paused"),
        "resume" => (Action::Resume, "resumed"),
        _ => return None,
    })
}

/// Nothing to do: say so instead of a libvirt / Proxmox error.
fn already(cmd: &str, s: VmState) -> Option<&'static str> {
    match (cmd, s) {
        ("start", VmState::Running) => Some("already running"),
        ("start", VmState::Paused) => Some("paused, use resume"),
        ("shutdown" | "stop", VmState::Off) => Some("already off"),
        ("suspend", VmState::Paused) => Some("already paused"),
        ("resume", VmState::Running) => Some("already running"),
        _ => None,
    }
}

fn state_word(s: VmState) -> &'static str {
    s.label()
}

fn run_libvirt(cmd: &str, args: &[String], uri: &str) -> Result<String> {
    libvirt(&Backend::open(uri)?, cmd, args)
}

fn libvirt(b: &Backend, cmd: &str, args: &[String]) -> Result<String> {
    let uri = b.uri.as_str();
    if cmd == "list" {
        if !args.is_empty() {
            bail!("list takes no arguments");
        }
        let mut vms = b.list_vms()?;
        vms.sort_by(|a, b| a.name.cmp(&b.name));
        let w = vms.iter().map(|v| v.name.chars().count()).max().unwrap_or(4).max(4);
        let mut out = format!("{:w$}  STATE        CPUS  MEMORY", "NAME");
        for v in &vms {
            out.push_str(&format!("\n{:w$}  {:11}  {:4}  {}", v.name, state_word(v.state), v.vcpus, crate::hostinfo::bytes(v.max_mem_kib * 1024)));
        }
        return Ok(out);
    }
    let name = one_name(cmd, args)?;
    let Some((a, done)) = action(cmd) else { bail!("unknown command {cmd}") };
    let Some(vm) = b.list_vms()?.into_iter().find(|v| v.name == name) else {
        bail!("no VM named {name} on {uri} (virshadmin list shows them)");
    };
    if let Some(m) = already(cmd, vm.state) {
        return Ok(format!("{name}: {m}"));
    }
    // a disk mounted on this PC and the VM writing to it would wreck it
    if matches!(a, Action::Start | Action::Resume) {
        let m = crate::vdisk::mounts_of(name);
        if !m.is_empty() {
            let list = m.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
            bail!("unmount its disks first: mounted on this PC: {list}");
        }
    }
    b.action(name, a)?;
    Ok(format!("{name}: {done}"))
}

fn power(cmd: &str) -> Option<Power> {
    Some(match cmd {
        "start" => Power::Start,
        "shutdown" => Power::Shutdown,
        "reboot" => Power::Reboot,
        "stop" => Power::Stop,
        "reset" => Power::Reset,
        "suspend" => Power::Suspend,
        "resume" => Power::Resume,
        _ => return None,
    })
}

fn run_pve(cmd: &str, args: &[String], uri: &str) -> Result<String> {
    let (p, _) = Pve::open(uri)?;
    let mut guests = p.cluster()?.guests;
    guests.sort_by_key(|g| g.vmid);
    if cmd == "list" {
        if !args.is_empty() {
            bail!("list takes no arguments");
        }
        let w = guests.iter().map(|g| g.name.chars().count()).max().unwrap_or(4).max(4);
        let mut out = format!("{:>5}  {:w$}  KIND  STATE        NODE", "ID", "NAME");
        for g in &guests {
            out.push_str(&format!("\n{:>5}  {:w$}  {:4}  {:11}  {}", g.vmid, g.name, g.kind.short(), state_word(g.state), g.node));
        }
        return Ok(out);
    }
    let want = one_name(cmd, args)?;
    let Some(pw) = power(cmd) else { bail!("unknown command {cmd}") };
    let hits: Vec<_> = guests.iter().filter(|g| g.vmid.to_string() == want || g.name == want).collect();
    let g = match hits.as_slice() {
        [g] => *g,
        [] => bail!("no guest {want} on {uri} (virshadmin -c {uri} list shows them)"),
        _ => bail!("{} guests are named {want}: use the ID", hits.len()),
    };
    if let Some(m) = already(cmd, g.state) {
        return Ok(format!("{} {} ({}): {m}", g.kind.short(), g.vmid, g.name));
    }
    p.power(g, pw)?;
    let done = action(cmd).map(|a| a.1).unwrap_or("done");
    Ok(format!("{} {} ({}): {done}", g.kind.short(), g.vmid, g.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn libvirt_commands() {
        // a demo host of its own: test:///default is shared by all tests
        let f = std::env::temp_dir().join(format!("virshadmin-cli-{}.xml", std::process::id()));
        std::fs::write(&f, "<node><domain type='test'><name>test</name><memory>1048576</memory><os><type>hvm</type></os></domain></node>").unwrap();
        let b = Backend::open(&format!("test://{}", f.display())).unwrap();
        let _ = std::fs::remove_file(f);
        let go = |c: &str| libvirt(&b, c, &["test".to_string()]).unwrap();
        assert!(libvirt(&b, "list", &[]).unwrap().contains("Running"));
        assert_eq!(go("stop"), "test: powered off");
        assert_eq!(go("stop"), "test: already off");
        assert_eq!(go("start"), "test: started");
        assert_eq!(go("suspend"), "test: paused");
        assert_eq!(go("start"), "test: paused, use resume");
        assert_eq!(go("resume"), "test: resumed");
        assert!(libvirt(&b, "start", &["nope".into()]).is_err());
        assert!(libvirt(&b, "start", &[]).is_err());
        assert!(is_command("start") && !is_command("--web"));
    }
}
