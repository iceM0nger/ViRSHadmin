//! Unlocking an SSH key that has a passphrase, from ViRSHadmin's own window.
//!
//! The passphrase goes to `ssh-add` and stays in the SSH agent's memory until
//! it stops (log out, restart). ViRSHadmin never saves it, and it never shows
//! up in a command line or the environment: ssh-add asks its "askpass"
//! program, which is this program again, and that one reads it from the pipe
//! ssh-add got as its stdin.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};

const ASKPASS: &str = "VIRSHADMIN_ASKPASS";

/// Called first in main: are we the askpass helper? Then hand over one line.
pub fn askpass() -> bool {
    if std::env::var_os(ASKPASS).is_none() {
        return false;
    }
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    // byte by byte: ssh-add asks again after a wrong one, and must find the end
    while std::io::stdin().read(&mut b).is_ok_and(|n| n == 1) && b[0] != b'\n' {
        line.push(b[0]);
    }
    let mut out = std::io::stdout();
    let _ = out.write_all(&line).and_then(|_| out.write_all(b"\n")).and_then(|_| out.flush());
    true
}

/// The SSH target of a connection: pve://me@host → me@host,
/// qemu+ssh://me@host:22/system → me@host. None when it isn't over SSH.
pub fn target(uri: &str) -> Option<String> {
    if crate::pve::is_pve(uri) {
        return crate::pve::target(uri).ok();
    }
    let (scheme, rest) = uri.split_once("://")?;
    if !scheme.ends_with("+ssh") {
        return None;
    }
    let host = rest.split(['/', '?']).next()?;
    // without the port ([::1]:22 keeps its brackets' content)
    let host = match host.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    let ok = !host.is_empty() && !host.starts_with('-') && host.chars().all(|c| c.is_ascii_alphanumeric() || "._-@:[]".contains(c));
    ok.then(|| host.to_string())
}

/// The key files in `ssh -G` output, in the order ssh tries them.
fn identity_files(out: &str, home: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    for l in out.lines() {
        let Some(f) = l.strip_prefix("identityfile ") else { continue };
        let p = match f.trim().strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(f.trim()),
        };
        if !v.contains(&p) {
            v.push(p);
        }
    }
    v
}

/// Is this private key locked with a passphrase?
fn has_passphrase(key: &Path) -> bool {
    Command::new("ssh-keygen")
        .args(["-y", "-P", "", "-f"])
        .arg(key)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .is_ok_and(|o| !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("incorrect passphrase"))
}

/// Keys ssh would use for this connection that are locked and not in the
/// agent. Empty when there is no agent to put them in.
pub fn locked(uri: &str) -> Vec<PathBuf> {
    let Some(target) = target(uri) else { return Vec::new() };
    let Ok(agent) = Command::new("ssh-add").arg("-L").stdin(Stdio::null()).output() else { return Vec::new() };
    // 0: has keys, 1: empty, 2: no agent
    if !matches!(agent.status.code(), Some(0 | 1)) {
        return Vec::new();
    }
    let loaded = String::from_utf8_lossy(&agent.stdout).into_owned();
    let Ok(cfg) = Command::new("ssh").args(["-G", "--"]).arg(&target).stdin(Stdio::null()).output() else { return Vec::new() };
    let home = dirs::home_dir().unwrap_or_default();
    identity_files(&String::from_utf8_lossy(&cfg.stdout), &home)
        .into_iter()
        .filter(|k| k.is_file() && !in_agent(k, &loaded) && has_passphrase(k))
        .collect()
}

fn in_agent(key: &Path, loaded: &str) -> bool {
    let mut p = key.as_os_str().to_owned();
    p.push(".pub");
    let text = std::fs::read_to_string(p).unwrap_or_default();
    text.split_whitespace().nth(1).is_some_and(|blob| loaded.split_whitespace().any(|w| w == blob))
}

/// Put a key into the agent. Ok(false): wrong passphrase.
pub fn unlock(key: &Path, passphrase: &str) -> Result<bool> {
    if passphrase.is_empty() || passphrase.contains(['\n', '\r', '\0']) {
        return Ok(false);
    }
    let mut child = Command::new("ssh-add")
        .arg("--")
        .arg(key)
        .env("SSH_ASKPASS", crate::update::own_exe()?)
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env(ASKPASS, "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("running ssh-add")?;
    if let Some(mut i) = child.stdin.take() {
        // it may be gone already (unreadable key…): its own message says why
        let _ = i.write_all(format!("{passphrase}\n").as_bytes());
    }
    let out = child.wait_with_output()?;
    if out.status.success() {
        return Ok(true);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    if err.trim().is_empty() || err.contains("passphrase") {
        return Ok(false);
    }
    bail!("{}", err.trim())
}

/// ~/.ssh/id_ed25519 instead of the full path
pub fn short(key: &Path) -> String {
    match dirs::home_dir().and_then(|h| key.strip_prefix(h).ok().map(|p| p.display().to_string())) {
        Some(p) => format!("~/{p}"),
        None => key.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(target("pve://root@10.0.0.2").as_deref(), Some("root@10.0.0.2"));
        assert_eq!(target("qemu+ssh://me@nas:2222/system").as_deref(), Some("me@nas"));
        assert_eq!(target("qemu+ssh://nas/session?x=1").as_deref(), Some("nas"));
        assert_eq!(target("qemu+ssh://-oProxyCommand=x/system"), None);
        assert_eq!(target("qemu:///system"), None);
        assert_eq!(target("qemu+tls://nas/system"), None);
    }

    #[test]
    fn key_files() {
        let out = "user root\nidentityfile ~/.ssh/id_rsa\nidentitiesonly no\nidentityfile /k/a b\nidentityfile ~/.ssh/id_rsa\n";
        assert_eq!(identity_files(out, Path::new("/home/x")), [PathBuf::from("/home/x/.ssh/id_rsa"), PathBuf::from("/k/a b")]);
    }

    /// Knows a locked key from an open one (throwaway keys).
    #[test]
    fn passphrases() {
        let d = std::env::temp_dir().join(format!("virshadmin-keys-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        for (name, pass) in [("open", ""), ("locked", "test words")] {
            let ok = Command::new("ssh-keygen").args(["-q", "-t", "ed25519", "-N", pass, "-f"]).arg(d.join(name)).stdin(Stdio::null()).status();
            if !ok.is_ok_and(|s| s.success()) {
                return; // no OpenSSH here
            }
        }
        assert!(!has_passphrase(&d.join("open")));
        assert!(has_passphrase(&d.join("locked")));
        assert!(!has_passphrase(&d.join("missing")));
        let blob = std::fs::read_to_string(d.join("open.pub")).unwrap();
        assert!(in_agent(&d.join("open"), &blob));
        assert!(!in_agent(&d.join("locked"), &blob));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
