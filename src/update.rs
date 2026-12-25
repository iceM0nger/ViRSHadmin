//! Updates from the GitHub releases: find the newest release, download its
//! tarball, check its SHA-256, unpack it and run its install.sh (the same
//! steps as by hand). Only a copy installed in ~/.local can update itself;
//! a system-wide one (/usr/local) needs `sudo ./install.sh --system`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

pub const REPO: &str = "iceM0nger/ViRSHadmin";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How often to look: (config value, label, seconds).
pub const INTERVALS: &[(&str, &str, u64)] = &[("off", "Never", 0), ("6h", "Every 6 hours", 21_600), ("12h", "Every 12 hours", 43_200), ("daily", "Every day", 86_400), ("weekly", "Every week", 604_800)];

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    /// the release notes (the changelog section)
    pub notes: String,
    pub url: String,
    pub tarball: String,
    pub sha256: String,
}

/// Where the newest release is described: GitHub, or a file for tests.
fn feed() -> String {
    std::env::var("VIRSHADMIN_UPDATE_FEED").unwrap_or_else(|_| format!("https://api.github.com/repos/{REPO}/releases/latest"))
}

fn curl(args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("curl")
        .args(["-fsSL", "--connect-timeout", "15", "--max-time", "300", "-H", "User-Agent: ViRSHadmin-updater"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { anyhow!("curl isn't installed (pala -S curl)") } else { anyhow!("running curl: {e}") })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{}", err.trim().trim_start_matches("curl: "));
    }
    Ok(out.stdout)
}

/// 1.2.10 > 1.2.9; anything after a '-' is ignored.
pub fn parse_version(v: &str) -> Vec<u64> {
    v.trim().trim_start_matches('v').split('-').next().unwrap_or("").split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

pub fn is_newer(candidate: &str, current: &str) -> bool {
    parse_version(candidate) > parse_version(current)
}

pub fn parse_release(json: &str) -> Result<Release> {
    let v: Value = serde_json::from_str(json).context("the release feed isn't JSON")?;
    if let Some(m) = v["message"].as_str() {
        bail!("GitHub says: {m}");
    }
    let tag = v["tag_name"].as_str().ok_or_else(|| anyhow!("no release found"))?;
    let version = tag.trim_start_matches('v').to_string();
    let assets = v["assets"].as_array().cloned().unwrap_or_default();
    let asset = |suffix: &str| {
        assets
            .iter()
            .find(|a| a["name"].as_str().is_some_and(|n| n.ends_with(suffix) && n.contains("x86_64-linux")))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(str::to_string)
    };
    let tarball = asset(".tar.gz").ok_or_else(|| anyhow!("release {version} has no Linux tarball"))?;
    let sha256 = asset(".tar.gz.sha256").ok_or_else(|| anyhow!("release {version} has no checksum file"))?;
    // the notes start with the banner picture: leave it out
    let notes = v["body"].as_str().unwrap_or("").lines().filter(|l| !l.trim_start().starts_with("<p align")).collect::<Vec<_>>().join("\n");
    Ok(Release { version, notes: notes.trim().to_string(), url: v["html_url"].as_str().unwrap_or("").to_string(), tarball, sha256 })
}

/// The newest release (network: run it off the main thread).
pub fn latest() -> Result<Release> {
    let f = feed();
    let body = curl(&["-H", "Accept: application/vnd.github+json", &f]).with_context(|| "looking for updates")?;
    parse_release(&String::from_utf8_lossy(&body))
}

/// The release notes as plain text for a label: no markdown stars or backticks.
pub fn plain_notes(notes: &str) -> String {
    notes.lines().map(|l| l.replace("**", "").replace('`', "").replace("### ", "")).collect::<Vec<_>>().join("\n").trim().to_string()
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn interval_secs(name: &str) -> u64 {
    INTERVALS.iter().find(|i| i.0 == name).map(|i| i.2).unwrap_or(86_400)
}

/// The changelog section of this very version: "what's new" when nothing newer is out.
pub fn own_notes() -> &'static str {
    let log = include_str!("../CHANGELOG.md");
    let Some(at) = log.find(&format!("## [{VERSION}]")) else { return "" };
    let body = log[at..].split_once('\n').map(|x| x.1).unwrap_or("");
    body.split("\n## [").next().unwrap_or("").split("\n[Unreleased]:").next().unwrap_or("").trim()
}

/// A check is due when they're on and the last one is older than the interval.
pub fn due(interval: &str, last: u64, now: u64) -> bool {
    let s = interval_secs(interval);
    s > 0 && now.saturating_sub(last) >= s
}

/// The ~/.local install this program runs from, or why it can't update itself.
/// What the update button says for a copy the package manager installed.
pub const MANAGED: &str = "it comes with the system update. Run pala -Syu";

/// This program's file. After an update the running file was replaced and Linux
/// calls it "… (deleted)".
pub fn own_exe() -> Result<PathBuf> {
    let exe = std::env::current_exe().context("finding this program")?;
    let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)").to_string());
    Ok(exe.canonicalize().unwrap_or(exe))
}

/// A copy under /usr (not /usr/local) that a package owns: the package manager
/// updates it, so the app never downloads or installs anything itself.
pub fn is_managed(exe: &Path, owned: impl Fn(&Path) -> bool) -> bool {
    exe.starts_with("/usr") && !exe.starts_with("/usr/local") && owned(exe)
}

fn owned_by_package(path: &Path) -> bool {
    Command::new("pacman")
        .arg("-Qqo")
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Whether the package manager installed this copy (asked once per run).
pub fn managed() -> bool {
    static M: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *M.get_or_init(|| own_exe().is_ok_and(|e| is_managed(&e, owned_by_package)))
}

pub fn own_prefix() -> Result<PathBuf> {
    if managed() {
        bail!("this copy came with a package: {MANAGED}");
    }
    let home = dirs::home_dir().ok_or_else(|| anyhow!("no home folder"))?;
    let prefix = home.join(".local");
    let exe = own_exe()?;
    let bin = prefix.join("bin").join("virshadmin");
    let bin = bin.canonicalize().unwrap_or(bin);
    if exe == bin {
        return Ok(prefix);
    }
    if exe.starts_with("/usr/local") {
        bail!("this copy is installed system-wide ({}): update it with sudo ./install.sh --system from the new release", exe.display());
    }
    if exe.starts_with("/usr") {
        bail!("this copy is in {} and no package owns it: update it the way it was put there", exe.display());
    }
    bail!("this copy runs from {} (a build folder?), not from {}: install it with ./install.sh to update it here", exe.display(), bin.display())
}

fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("virshadmin").join("update")
}

fn file_name(url: &str) -> Result<String> {
    let n = url.rsplit('/').next().unwrap_or("");
    if n.is_empty() || n.contains("..") || !n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) {
        bail!("odd download name {n:?}");
    }
    Ok(n.to_string())
}

/// Download, check, unpack and install `r`. Returns what install.sh said.
pub fn install(r: &Release) -> Result<String> {
    own_prefix()?;
    let dir = cache_dir();
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    let tar = file_name(&r.tarball)?;
    let sum = file_name(&r.sha256)?;
    curl(&["-o", &dir.join(&tar).to_string_lossy(), &r.tarball]).with_context(|| format!("downloading {tar}"))?;
    curl(&["-o", &dir.join(&sum).to_string_lossy(), &r.sha256]).with_context(|| format!("downloading {sum}"))?;
    check_sha256(&dir, &tar, &sum)?;
    run_in(&dir, Command::new("tar").args(["xzf", &tar])).context("unpacking")?;
    let top = dir.join(tar.trim_end_matches(".tar.gz"));
    if !top.join("install.sh").is_file() || !top.join("virshadmin").is_file() {
        bail!("the download has no install.sh / virshadmin in {}", top.display());
    }
    let out = run_in(&top, Command::new("bash").arg("./install.sh")).context("running install.sh")?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(out)
}

/// The .sha256 file must name the tarball, and its hash must match.
fn check_sha256(dir: &Path, tar: &str, sum: &str) -> Result<()> {
    let text = std::fs::read_to_string(dir.join(sum)).context("reading the checksum")?;
    let want = text.split_whitespace().next().unwrap_or("");
    let names = text.split_whitespace().nth(1).unwrap_or("").trim_start_matches('*');
    if want.len() != 64 || names != tar {
        bail!("the checksum file doesn't describe {tar}");
    }
    let got = run_in(dir, Command::new("sha256sum").arg("--").arg(tar))?;
    if got.split_whitespace().next() != Some(want) {
        bail!("the download is damaged or changed: its SHA-256 doesn't match the release's. Nothing was installed");
    }
    Ok(())
}

fn run_in(dir: &Path, cmd: &mut Command) -> Result<String> {
    let out = cmd.current_dir(dir).stdin(Stdio::null()).output().map_err(|e| anyhow!("{e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        bail!("{}", text.trim());
    }
    Ok(text.trim().to_string())
}

/// Start the installed copy again once this one has gone (single instance).
pub fn restart() -> Result<()> {
    let bin = own_prefix()?.join("bin").join("virshadmin");
    Command::new("sh")
        .arg("-c")
        // wait (up to 30 s) for this copy to end, or the new one would just hand over to it
        .arg("i=0; while kill -0 \"$1\" 2>/dev/null && [ $i -lt 150 ]; do sleep 0.2; i=$((i+1)); done; exec \"$0\"")
        .arg(&bin)
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("starting the new version")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_notes_are_this_version_only() {
        let n = own_notes();
        assert!(n.starts_with("###"), "{n}");
        assert!(!n.contains("\n## ") && !n.contains("[Unreleased]"), "{n}");
        assert_eq!((interval_secs("off"), interval_secs("6h"), interval_secs("junk")), (0, 21_600, 86_400));
    }

    #[test]
    fn versions_and_feed() {
        assert!(is_newer("0.1.31", "0.1.30") && is_newer("v0.2.0", "0.1.99") && is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.30", "0.1.30") && !is_newer("0.1.29", "0.1.30"));
        let j = r#"{"tag_name":"v0.1.32","html_url":"https://x/r","body":"<p align=\"center\"><img></p>\n\n### Added\n\n- **Thing**: `a`",
            "assets":[{"name":"virshadmin-0.1.32-x86_64-linux.tar.gz","browser_download_url":"https://x/a.tar.gz"},
                      {"name":"virshadmin-0.1.32-x86_64-linux.tar.gz.sha256","browser_download_url":"https://x/a.tar.gz.sha256"}]}"#;
        let r = parse_release(j).unwrap();
        assert_eq!((r.version.as_str(), r.tarball.as_str(), r.sha256.as_str()), ("0.1.32", "https://x/a.tar.gz", "https://x/a.tar.gz.sha256"));
        assert_eq!(plain_notes(&r.notes), "Added\n\n- Thing: a");
        assert!(parse_release(r#"{"message":"Not Found"}"#).unwrap_err().to_string().contains("Not Found"));
        assert!(parse_release(r#"{"tag_name":"v1","assets":[]}"#).is_err());
        assert!(due("daily", 0, 90_000) && !due("daily", 10_000, 90_000) && !due("off", 0, u64::MAX));
        let owned = |_: &Path| true;
        assert!(is_managed(Path::new("/usr/bin/virshadmin"), owned));
        assert!(!is_managed(Path::new("/usr/local/bin/virshadmin"), owned));
        assert!(!is_managed(Path::new("/home/u/.local/bin/virshadmin"), owned));
        assert!(!is_managed(Path::new("/usr/bin/virshadmin"), |_: &Path| false));
        assert!(file_name("https://x/virshadmin-0.1.32-x86_64-linux.tar.gz").is_ok() && file_name("https://x/a b").is_err());
    }
}
