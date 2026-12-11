// Stamps each build with when it was compiled, for the "NEW BUILD" marker.
// Re-runs whenever the sources change, so every real rebuild gets a new stamp.
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=data");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    // reproducible builds may pin the time
    let epoch = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or_else(|| SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0));
    // local time of the machine that builds it, e.g. "2026-12-11 14:05"
    let human = Command::new("date")
        .args(["-d", &format!("@{epoch}"), "+%Y-%m-%d %H:%M"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("cargo:rustc-env=VIRSHADMIN_BUILD_ID={epoch}");
    println!("cargo:rustc-env=VIRSHADMIN_BUILD_TIME={human}");
}
