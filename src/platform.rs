//! Everything that differs between operating systems lives here, so the rest
//! of ViRSHadmin stays the same on Linux and on a future Windows port
//! (Windows as the admin panel for QEMU hosts: libvirt's Windows client
//! reaches them over qemu+ssh://, and a direct QMP backend could follow for
//! QEMU running on Windows itself).
//!
//! | piece                 | Linux                                   | Windows                                  |
//! |-----------------------|-----------------------------------------|------------------------------------------|
//! | tray icon             | StatusNotifierItem (ksni, ui/tray.rs)   | to do: Shell_NotifyIcon (tray-icon crate)|
//! | start with desktop    | ~/.config/autostart/<app id>.desktop    | HKCU\…\Run value (reg.exe)               |
//! | headless server       | systemd unit + sysusers (data/)         | to do: Windows service / Task Scheduler  |
//! | private settings file | mode 0600                               | user profile ACLs (%APPDATA%)            |
//! | "is there a display?" | WAYLAND_DISPLAY / DISPLAY / BROADWAY    | always yes                               |
//! | hidden password input | stty -echo                              | plain input for now                      |

use std::io::{self, Write};
use std::path::Path;

pub const APP_ID: &str = "io.github.icem0nger.ViRSHadmin";

/// Where an SSH agent listens when SSH_AUTH_SOCK isn't passed on (started
/// from a menu, autostart or a tray copy from before the agent): the systemd
/// user agent, GNOME / KDE keyring agents. `exists` is for tests.
pub fn find_ssh_agent(runtime: &std::path::Path, exists: impl Fn(&std::path::Path) -> bool) -> Option<std::path::PathBuf> {
    ["ssh-agent.socket", "gcr/ssh", "keyring/ssh", "openssh_agent"].iter().map(|n| runtime.join(n)).find(|p| exists(p))
}

/// Before anything starts: give ssh (ours and libvirt's) the SSH agent and a
/// passphrase window if the environment didn't.
pub fn ssh_env() {
    if cfg!(windows) {
        return;
    }
    let is_sock = |p: &std::path::Path| {
        use std::os::unix::fs::FileTypeExt;
        std::fs::metadata(p).is_ok_and(|m| m.file_type().is_socket())
    };
    let have = std::env::var_os("SSH_AUTH_SOCK").is_some_and(|s| is_sock(std::path::Path::new(&s)));
    if !have {
        if let Some(rt) = std::env::var_os("XDG_RUNTIME_DIR") {
            if let Some(s) = find_ssh_agent(std::path::Path::new(&rt), is_sock) {
                // SAFETY: called first thing in main, before any thread exists
                unsafe { std::env::set_var("SSH_AUTH_SOCK", s) };
            }
        }
    }
    if std::env::var_os("SSH_ASKPASS").is_none() {
        if let Some(a) = ["/usr/bin/ksshaskpass", "/usr/lib/ssh/x11-ssh-askpass", "/usr/lib/seahorse/ssh-askpass"].iter().find(|p| std::path::Path::new(p).exists()) {
            // SAFETY: as above
            unsafe { std::env::set_var("SSH_ASKPASS", a) };
        }
    }
}

/// Can a window be shown at all? If not, ViRSHadmin runs as the web UI only.
pub fn has_display() -> bool {
    if cfg!(windows) {
        return true;
    }
    ["WAYLAND_DISPLAY", "DISPLAY", "BROADWAY_DISPLAY"].iter().any(|v| std::env::var_os(v).is_some())
}

/// Write a file only the current user can read (it may hold the web password).
pub fn write_private(path: &Path, data: &[u8]) -> io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(data)?;
        // also fixes files created by older versions with wider permissions
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
    #[cfg(not(unix))]
    {
        // %APPDATA% is already private to the user
        std::fs::File::create(path)?.write_all(data)
    }
}

/// Something unique per user for temp-folder names.
pub fn user_tag() -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata("/proc/self").map(|m| m.uid().to_string()).unwrap_or_else(|_| env_user())
    }
    #[cfg(not(unix))]
    {
        env_user()
    }
}

fn env_user() -> String {
    std::env::var("USER").or_else(|_| std::env::var("USERNAME")).unwrap_or_default()
}

/// Turn terminal echo off/on while a password is typed.
pub fn set_echo(on: bool) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("stty").arg(if on { "echo" } else { "-echo" }).status();
    }
    #[cfg(not(unix))]
    {
        let _ = on; // Windows: to do (SetConsoleMode); input stays visible for now
    }
}

// ------------------------------------------------------------------ start with the desktop

#[cfg(not(windows))]
fn autostart_file() -> std::path::PathBuf {
    dirs::config_dir().unwrap_or_default().join("autostart").join(format!("{APP_ID}.desktop"))
}

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autostart_enabled() -> bool {
    #[cfg(not(windows))]
    {
        autostart_file().exists()
    }
    #[cfg(windows)]
    {
        std::process::Command::new("reg")
            .args(["query", RUN_KEY, "/v", "ViRSHadmin"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
}

/// Start ViRSHadmin hidden in the tray when the user logs in (or stop doing so).
pub fn set_autostart(on: bool) -> io::Result<()> {
    let exe = std::env::current_exe()?;
    let exe = exe.to_string_lossy();
    #[cfg(not(windows))]
    {
        let f = autostart_file();
        if !on {
            return match std::fs::remove_file(&f) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            };
        }
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d)?;
        }
        std::fs::write(
            &f,
            format!(
                "[Desktop Entry]\nType=Application\nName=ViRSHadmin\nComment=Start ViRSHadmin in the tray\n\
                 Exec=\"{exe}\" --hidden\nIcon={APP_ID}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n\
                 X-KDE-autostart-after=panel\n"
            ),
        )
    }
    #[cfg(windows)]
    {
        let mut cmd = std::process::Command::new("reg");
        if on {
            cmd.args(["add", RUN_KEY, "/v", "ViRSHadmin", "/t", "REG_SZ", "/d", &format!("\"{exe}\" --hidden"), "/f"]);
        } else {
            cmd.args(["delete", RUN_KEY, "/v", "ViRSHadmin", "/f"]);
        }
        let st = cmd.status()?;
        if st.success() || !on { Ok(()) } else { Err(io::Error::other("reg.exe failed")) }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn agent_lookup() {
        let rt = std::path::Path::new("/run/user/1000");
        assert_eq!(super::find_ssh_agent(rt, |p| p.ends_with("gcr/ssh")), Some(rt.join("gcr/ssh")));
        assert_eq!(super::find_ssh_agent(rt, |p| p.ends_with("ssh-agent.socket") || p.ends_with("gcr/ssh")), Some(rt.join("ssh-agent.socket")));
        assert_eq!(super::find_ssh_agent(rt, |_| false), None);
    }

    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn autostart_entry() {
        let dir = std::env::temp_dir().join(format!("virshadmin-auto-{}", std::process::id()));
        // only this test reads XDG_CONFIG_HOME
        unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
        assert!(!autostart_enabled());
        set_autostart(true).unwrap();
        assert!(autostart_enabled());
        let text = std::fs::read_to_string(autostart_file()).unwrap();
        assert!(text.contains("--hidden") && text.contains(&format!("Icon={APP_ID}")));
        set_autostart(false).unwrap();
        set_autostart(false).unwrap(); // removing twice is fine
        assert!(!autostart_enabled());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn private_file_is_owner_only() {
        let dir = std::env::temp_dir().join(format!("virshadmin-test-{}", std::process::id()));
        let f = dir.join("x.json");
        write_private(&f, b"{}").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
