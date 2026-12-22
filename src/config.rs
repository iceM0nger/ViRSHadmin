//! Saved connections, in ~/.config/virshadmin/connections.json

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Conn {
    pub name: String,
    pub uri: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct Config {
    pub connections: Vec<Conn>,
    #[serde(default)]
    pub last: Option<String>,
    /// "system" | "light" | "dark"
    #[serde(default)]
    pub theme: Option<String>,
    /// window background opacity, 0.3..=1.0
    #[serde(default)]
    pub opacity: Option<f64>,
    #[serde(default)]
    pub web: WebConfig,
    /// banner strip at the top of the window
    #[serde(default = "yes")]
    pub show_banner: bool,
    /// build id last started, and how often (for the NEW BUILD marker)
    #[serde(default)]
    pub build_seen: String,
    #[serde(default)]
    pub build_runs: u32,
    /// last window size (not maximized) and whether it was maximized
    #[serde(default)]
    pub window_width: Option<i32>,
    #[serde(default)]
    pub window_height: Option<i32>,
    #[serde(default)]
    pub window_maximized: bool,
    /// closing the window hides it to the tray (when there is a tray)
    #[serde(default = "yes")]
    pub close_to_tray: bool,
    /// look for new releases: "off" | "daily" | "weekly"
    #[serde(default = "daily")]
    pub update_interval: String,
    /// when it last looked (seconds since 1970)
    #[serde(default)]
    pub update_last: u64,
    /// the newest release seen and its notes ("" = none newer than this build)
    #[serde(default)]
    pub update_version: String,
    #[serde(default)]
    pub update_notes: String,
    /// what the last check said when it failed
    #[serde(default)]
    pub update_error: String,
}

fn daily() -> String {
    "daily".into()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WebConfig {
    /// start the web UI together with the desktop app (on by default)
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default = "default_port")]
    pub port: u16,
    /// listen on all interfaces instead of 127.0.0.1
    #[serde(default)]
    pub lan: bool,
    /// web UI password; empty = no password (open to anyone who can reach it)
    #[serde(default)]
    pub password: String,
}

fn yes() -> bool {
    true
}

fn default_port() -> u16 {
    8090
}

impl Default for WebConfig {
    fn default() -> Self {
        WebConfig { enabled: true, port: default_port(), lan: false, password: String::new() }
    }
}

/// Random hex string from the kernel RNG (16 bytes → 32 chars).
pub fn new_token() -> String {
    use std::io::Read;
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn path() -> PathBuf {
    // --config DIR (used by the system service) sets this
    if let Some(d) = std::env::var_os("VIRSHADMIN_CONFIG_DIR") {
        return PathBuf::from(d).join("connections.json");
    }
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("virshadmin").join("connections.json")
}

pub fn path_display() -> String {
    path().display().to_string()
}

impl Config {
    /// A new config: the serde defaults (banner, close to tray, web UI on, daily
    /// update check), which `Default` would all turn off.
    pub fn fresh() -> Self {
        serde_json::from_str(r#"{"connections":[]}"#).expect("config defaults")
    }

    pub fn load() -> Self {
        let mut c: Config = std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            // no file yet: the serde defaults (banner, close to tray, web UI on)
            .unwrap_or_else(Config::fresh);
        if c.connections.is_empty() {
            c.connections = vec![
                Conn { name: "Local (system)".into(), uri: "qemu:///system".into() },
                Conn { name: "Local (session)".into(), uri: "qemu:///session".into() },
            ];
        }
        // VIRSHADMIN_URI=test:///default virshadmin  → handy for trying things out
        if let Ok(uri) = std::env::var("VIRSHADMIN_URI") {
            if !c.connections.iter().any(|x| x.uri == uri) {
                c.connections.insert(0, Conn { name: uri.clone(), uri: uri.clone() });
            }
            c.last = Some(uri);
        }
        c
    }

    pub fn save(&self) {
        let p = path();
        if let Ok(s) = serde_json::to_vec_pretty(self) {
            // holds the web UI password: owner-only
            let _ = crate::platform::write_private(&p, &s);
        }
    }
}

/// Build a qemu+ssh URI from friendly fields.
pub fn ssh_uri(user: &str, host: &str, session: bool) -> String {
    let who = if user.trim().is_empty() { host.trim().to_string() } else { format!("{}@{}", user.trim(), host.trim()) };
    format!("qemu+ssh://{who}/{}", if session { "session" } else { "system" })
}

#[cfg(test)]
mod tests {
    #[test]
    fn fresh_config_has_the_defaults() {
        let c = super::Config::fresh();
        assert!(c.show_banner && c.close_to_tray && c.web.enabled);
        assert_eq!(c.update_interval, "daily");
    }
}
