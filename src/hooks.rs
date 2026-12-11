//! Per-VM "before start" scripts, run by libvirt as root through its qemu
//! hook. Layout (the same one the common GPU-passthrough hook helper uses):
//!
//!   /etc/libvirt/hooks/qemu                                  dispatcher
//!   /etc/libvirt/hooks/qemu.d/<vm>/prepare/begin/*.sh        before start
//!
//! When `qemu` is someone else's script that doesn't run those folders,
//! ViRSHadmin leaves it alone and adds `qemu.d/virshadmin` instead:
//! libvirt 6.5+ runs every executable file in qemu.d/ as well.
//!
//! libvirt calls `qemu <vm> prepare begin -` before it sets anything up for
//! the VM; a script exiting non-zero stops the VM from starting. Writing
//! there needs root, so saves go through pkexec (your password prompt).
//! `VIRSHADMIN_HOOKS_DIR` points somewhere else for testing.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

/// Our script's file name inside a VM's prepare/begin folder.
pub const SCRIPT: &str = "virshadmin.sh";

pub fn hooks_dir() -> PathBuf {
    std::env::var_os("VIRSHADMIN_HOOKS_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/etc/libvirt/hooks"))
}

/// libvirt won't run a VM's folder with odd characters safely; keep names plain.
pub fn safe_name(vm: &str) -> bool {
    !vm.is_empty() && vm != "." && vm != ".." && !vm.contains('/') && !vm.contains('\0')
}

pub fn before_start_dir(base: &Path, vm: &str) -> PathBuf {
    base.join("qemu.d").join(vm).join("prepare").join("begin")
}

pub const DISPATCHER: &str = r#"#!/bin/bash
# Installed by ViRSHadmin. libvirt runs this as root for every QEMU VM event
# as:  qemu <vm> <operation> <sub-operation> <extra>
# It runs the executable files in
#   /etc/libvirt/hooks/qemu.d/<vm>/<operation>/<sub-operation>/
# in name order (the layout the common GPU-passthrough hook helper uses).
# A failing "prepare begin" script stops the VM from starting.
GUEST_NAME="$1"
HOOK_NAME="$2"
STATE_NAME="$3"
BASEDIR="$(dirname "$0")"
HOOKPATH="$BASEDIR/qemu.d/$GUEST_NAME/$HOOK_NAME/$STATE_NAME"
set -e
if [ -f "$HOOKPATH" ] && [ -x "$HOOKPATH" ]; then
    "$HOOKPATH" "$@"
elif [ -d "$HOOKPATH" ]; then
    while read -r file; do
        [ -n "$file" ] && "$file" "$@"
    done <<< "$(find -L "$HOOKPATH" -maxdepth 1 -type f -executable -print | sort)"
fi
"#;

/// The same runner as a qemu.d/ drop-in, next to someone else's qemu hook.
pub const DROPIN_NAME: &str = "virshadmin";

pub fn dropin() -> String {
    DISPATCHER
        .replace("# Installed by ViRSHadmin.", "# Installed by ViRSHadmin (qemu.d drop-in, next to your own qemu hook).")
        .replace("BASEDIR=\"$(dirname \"$0\")\"", "BASEDIR=\"$(dirname \"$(dirname \"$0\")\")\"")
}

pub fn template(vm: &str) -> String {
    format!(
        r#"#!/bin/bash
# Runs as root before "{vm}" starts, every time (ViRSHadmin, virsh, autostart).
# If this script fails (exits non-zero), the VM doesn't start.
# Output goes to the libvirt log: journalctl -u libvirtd -u virtqemud
set -e

# Examples, remove the # to use:
# sync; echo 3 > /proc/sys/vm/drop_caches; echo 1 > /proc/sys/vm/compact_memory   # free RAM for huge pages
# systemctl set-property --runtime -- user.slice AllowedCPUs=8-15,24-31            # keep the host off the VM's cores
# systemctl set-property --runtime -- system.slice AllowedCPUs=8-15,24-31
# systemctl set-property --runtime -- init.scope AllowedCPUs=8-15,24-31
"#
    )
}

/// What's in /etc/libvirt/hooks/qemu.
#[derive(Clone, Debug, PartialEq)]
pub enum Dispatcher {
    /// no qemu hook at all
    Missing,
    /// ours
    Ours,
    /// someone else's that runs qemu.d/<vm>/<op>/<sub> the same way
    Compatible,
    /// some other hook script, and no drop-in yet: saving adds qemu.d/virshadmin
    Foreign,
    /// some other hook script, with our qemu.d/virshadmin next to it
    DropIn,
}

pub fn dispatcher_kind(content: Option<&str>) -> Dispatcher {
    match content {
        None => Dispatcher::Missing,
        Some(c) if c.contains("Installed by ViRSHadmin") => Dispatcher::Ours,
        Some(c)
            if ["qemu.d/$GUEST_NAME/$HOOK_NAME/$STATE_NAME", "qemu.d/${GUEST_NAME}/${HOOK_NAME}/${STATE_NAME}", "qemu.d/$1/$2/$3", "qemu.d/${1}/${2}/${3}"]
                .iter()
                .any(|p| c.contains(p)) =>
        {
            Dispatcher::Compatible
        }
        Some(_) => Dispatcher::Foreign,
    }
}

/// Everything the UI shows for one VM.
#[derive(Clone, Debug)]
pub struct Status {
    pub base: PathBuf,
    pub dispatcher: Dispatcher,
    /// our script, if saved
    pub script: Option<String>,
    /// other files in the VM's prepare/begin folder (not ours)
    pub others: Vec<String>,
    /// the folder can't be read (permissions)
    pub unreadable: bool,
}

pub fn status(vm: &str) -> Status {
    let base = hooks_dir();
    let mut dispatcher = dispatcher_kind(fs::read_to_string(base.join("qemu")).ok().as_deref());
    if dispatcher == Dispatcher::Foreign && base.join("qemu.d").join(DROPIN_NAME).exists() {
        dispatcher = Dispatcher::DropIn;
    }
    let dir = before_start_dir(&base, vm);
    let script = fs::read_to_string(dir.join(SCRIPT)).ok();
    let mut others = Vec::new();
    let mut unreadable = false;
    match fs::read_dir(&dir) {
        Ok(rd) => {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n != SCRIPT {
                    others.push(n);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => unreadable = true,
        Err(_) => {}
    }
    others.sort();
    Status { base, dispatcher, script, others, unreadable }
}

/// Write `content` to `dest` as an executable root-owned file. Uses the
/// file system directly when we may (testing), else pkexec.
fn install_file(dest: &Path, content: &str) -> Result<()> {
    let parent = dest.parent().ok_or_else(|| anyhow!("bad path"))?;
    if writable(parent) {
        fs::create_dir_all(parent)?;
        fs::write(dest, content)?;
        set_exec(dest)?;
        return Ok(());
    }
    let tmp = tempfile(content)?;
    let r = root(&["install", "-D", "-m", "0755", "-o", "root", "-g", "root", &tmp.to_string_lossy(), &dest.to_string_lossy()]);
    let _ = fs::remove_file(&tmp);
    r
}

fn remove_file(dest: &Path) -> Result<()> {
    if !dest.exists() {
        return Ok(());
    }
    if dest.parent().is_some_and(writable) {
        return fs::remove_file(dest).context("removing the script");
    }
    root(&["rm", "-f", "--", &dest.to_string_lossy()])
}

/// Save the VM's before-start script, installing the dispatcher if missing.
pub fn save(vm: &str, script: &str) -> Result<()> {
    if !safe_name(vm) {
        bail!("this VM's name can't be used as a folder name");
    }
    let st = status(vm);
    let mut body = script.replace("\r\n", "\n");
    if !body.ends_with('\n') {
        body.push('\n');
    }
    if !body.starts_with("#!") {
        body.insert_str(0, "#!/bin/bash\n");
    }
    install_file(&before_start_dir(&st.base, vm).join(SCRIPT), &body)?;
    match st.dispatcher {
        Dispatcher::Missing => install_file(&st.base.join("qemu"), DISPATCHER)?,
        Dispatcher::Foreign => install_file(&st.base.join("qemu.d").join(DROPIN_NAME), &dropin())?,
        _ => {}
    }
    Ok(())
}

/// Lines that call virsh (not comments): a hook calling back into libvirt
/// can hang it, since libvirt waits for the hook.
pub fn calls_virsh(script: &str) -> bool {
    script.lines().map(|l| l.split('#').next().unwrap_or("")).any(|l| l.split(|c: char| !(c.is_alphanumeric() || c == '-' || c == '_')).any(|w| w == "virsh"))
}

pub fn remove(vm: &str) -> Result<()> {
    if !safe_name(vm) {
        bail!("this VM's name can't be used as a folder name");
    }
    remove_file(&before_start_dir(&hooks_dir(), vm).join(SCRIPT))
}

/// Which libvirt daemon runs QEMU VMs here (for the restart hint).
pub fn daemon() -> &'static str {
    let active = |u: &str| Command::new("systemctl").args(["is-active", "--quiet", u]).status().is_ok_and(|s| s.success());
    if active("virtqemud") { "virtqemud" } else { "libvirtd" }
}

fn writable(p: &Path) -> bool {
    // walk up to the first folder that exists
    let mut p = p.to_path_buf();
    while !p.exists() {
        if !p.pop() {
            return false;
        }
    }
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()) else { return false };
    // SAFETY: valid C string; access() only reads it
    unsafe { libc_access(c.as_ptr(), 2) == 0 }
}

unsafe extern "C" {
    #[link_name = "access"]
    fn libc_access(path: *const std::ffi::c_char, mode: i32) -> i32;
}

fn set_exec(p: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(p, fs::Permissions::from_mode(0o755))?;
    Ok(())
}

fn tempfile(content: &str) -> Result<PathBuf> {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let p = dir.join(format!("virshadmin-hook-{}.sh", std::process::id()));
    let mut f = fs::File::create(&p)?;
    f.write_all(content.as_bytes())?;
    Ok(p)
}

/// Run a command as root through polkit (the desktop asks for your password).
fn root(args: &[&str]) -> Result<()> {
    let out = Command::new("pkexec").args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow!("pkexec isn't installed (it comes with polkit: pala -S polkit)")
        } else {
            anyhow!("running pkexec: {e}")
        }
    })?;
    match out.status.code() {
        Some(0) => Ok(()),
        Some(126) => bail!("not saved: the password prompt was cancelled"),
        Some(127) => bail!("not allowed: polkit refused (is a polkit agent running?)"),
        _ => bail!("{}", String::from_utf8_lossy(&out.stderr).trim()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatcher_detection() {
        assert_eq!(dispatcher_kind(None), Dispatcher::Missing);
        assert_eq!(dispatcher_kind(Some(DISPATCHER)), Dispatcher::Ours);
        let helper = "GUEST_NAME=\"$1\"\nHOOKPATH=\"$BASEDIR/qemu.d/$GUEST_NAME/$HOOK_NAME/$STATE_NAME\"\n";
        assert_eq!(dispatcher_kind(Some(helper)), Dispatcher::Compatible);
        assert_eq!(dispatcher_kind(Some("#!/bin/sh\nlogger hi\n")), Dispatcher::Foreign);
        assert_eq!(dispatcher_kind(Some("exec \"/etc/libvirt/hooks/qemu.d/$1/$2/$3\"")), Dispatcher::Compatible);
        assert!(calls_virsh("env LC_ALL=C virsh net-info default | grep x") && !calls_virsh("# virsh net-start\necho ok") && !calls_virsh("virshadmin"));
        assert!(!safe_name("../etc") && !safe_name("") && safe_name("win_11-gpu"));
    }

    /// Save, read back, run through the dispatcher the way libvirt would, remove.
    #[test]
    fn save_run_remove_in_a_scratch_dir() {
        let base = std::env::temp_dir().join(format!("virshadmin-hooks-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        // SAFETY: tests in this module are the only users of the variable
        unsafe { std::env::set_var("VIRSHADMIN_HOOKS_DIR", &base) };
        let mark = base.join("ran");
        save("vm1", &format!("echo \"$1 $2 $3\" > {}", mark.display())).unwrap();
        let st = status("vm1");
        assert_eq!(st.dispatcher, Dispatcher::Ours);
        assert!(st.script.as_deref().unwrap().starts_with("#!/bin/bash\n"));
        // libvirt: qemu <vm> prepare begin -
        let ok = Command::new(base.join("qemu")).args(["vm1", "prepare", "begin", "-"]).status().unwrap();
        assert!(ok.success());
        assert_eq!(fs::read_to_string(&mark).unwrap().trim(), "vm1 prepare begin");
        // other VMs and events run nothing
        fs::remove_file(&mark).unwrap();
        Command::new(base.join("qemu")).args(["vm2", "prepare", "begin", "-"]).status().unwrap();
        Command::new(base.join("qemu")).args(["vm1", "release", "end", "-"]).status().unwrap();
        assert!(!mark.exists());
        // a failing script makes the hook fail (libvirt then won't start the VM)
        save("vm1", "exit 3").unwrap();
        assert!(!Command::new(base.join("qemu")).args(["vm1", "prepare", "begin", "-"]).status().unwrap().success());
        remove("vm1").unwrap();
        assert!(status("vm1").script.is_none());

        // someone else's qemu hook stays; a qemu.d drop-in runs ours
        fs::write(base.join("qemu"), "#!/bin/sh\nlogger theirs\n").unwrap();
        assert_eq!(status("vm1").dispatcher, Dispatcher::Foreign);
        save("vm1", &format!("echo \"$1 $2 $3\" > {}", mark.display())).unwrap();
        assert_eq!(status("vm1").dispatcher, Dispatcher::DropIn);
        assert_eq!(fs::read_to_string(base.join("qemu")).unwrap(), "#!/bin/sh\nlogger theirs\n");
        let drop = base.join("qemu.d").join(DROPIN_NAME);
        assert!(Command::new(&drop).args(["vm1", "prepare", "begin", "-"]).status().unwrap().success());
        assert_eq!(fs::read_to_string(&mark).unwrap().trim(), "vm1 prepare begin");
        let _ = fs::remove_dir_all(&base);
    }
}
