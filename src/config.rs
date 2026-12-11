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
}

fn path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("virshadmin").join("connections.json")
}

impl Config {
    pub fn load() -> Self {
        let mut c: Config = std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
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
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(s) = serde_json::to_vec_pretty(self) {
            let _ = std::fs::write(p, s);
        }
    }
}

/// Build a qemu+ssh URI from friendly fields.
pub fn ssh_uri(user: &str, host: &str, session: bool) -> String {
    let who = if user.trim().is_empty() { host.trim().to_string() } else { format!("{}@{}", user.trim(), host.trim()) };
    format!("qemu+ssh://{who}/{}", if session { "session" } else { "system" })
}
