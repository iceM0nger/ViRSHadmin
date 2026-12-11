//! Per-engine GPU load (3D, Compute, Copy, Video…) the way Windows shows it,
//! from the DRM fdinfo every GPU client has: `drm-engine-<name>: <ns> ns`
//! (amdgpu, i915, xe, nouveau…). The NVIDIA blob doesn't report these;
//! its engines come from nvidia-smi instead.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::time::Instant;

/// Windows-style name for a driver's engine name.
pub fn label(engine: &str) -> String {
    let base = engine.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    match base {
        "gfx" | "render" | "rcs" => "3D".into(),
        "compute" | "ccs" => "Compute".into(),
        "dma" | "copy" | "bcs" | "sdma" => "Copy".into(),
        "enc" => "Video Encode".into(),
        "dec" => "Video Decode".into(),
        "video" | "vcs" | "vcn" => "Video".into(),
        "video-enhance" | "vecs" => "Video Enhance".into(),
        "jpeg" => "JPEG".into(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Order like Windows: 3D, Compute, Copy, video engines, the rest.
fn rank(l: &str) -> usize {
    ["3D", "Compute", "Copy", "Video Encode", "Video Decode", "Video", "Video Enhance", "JPEG"].iter().position(|x| *x == l).unwrap_or(99)
}

/// One fdinfo: (pci address, client id, engine -> busy ns, engine -> capacity).
pub fn parse_fdinfo(t: &str) -> Option<(String, String, HashMap<String, u64>, HashMap<String, u64>)> {
    let mut pdev = None;
    let mut client = None;
    let mut busy = HashMap::new();
    let mut cap = HashMap::new();
    for l in t.lines() {
        let Some((k, v)) = l.split_once(':') else { continue };
        let v = v.trim();
        if k == "drm-pdev" {
            pdev = Some(v.to_string());
        } else if k == "drm-client-id" {
            client = Some(v.to_string());
        } else if let Some(e) = k.strip_prefix("drm-engine-capacity-") {
            cap.insert(e.to_string(), v.parse().unwrap_or(1));
        } else if let Some(e) = k.strip_prefix("drm-engine-") {
            if let Some(ns) = v.strip_suffix("ns").and_then(|n| n.trim().parse::<u64>().ok()) {
                busy.insert(e.to_string(), ns);
            }
        }
    }
    Some((pdev?, client?, busy, cap))
}

#[derive(Default)]
pub struct Sampler {
    /// (pid, fd) of DRM files, refreshed every few seconds
    fds: Vec<(u32, u32)>,
    scans: u64,
    /// (pci, client, engine) -> ns seen last time
    prev: HashMap<(String, String, String), u64>,
    at: Option<Instant>,
}

impl Sampler {
    fn rescan(&mut self) {
        self.fds.clear();
        let Ok(procs) = fs::read_dir("/proc") else { return };
        for p in procs.flatten() {
            let Some(pid) = p.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            let Ok(fds) = fs::read_dir(p.path().join("fd")) else { continue };
            for f in fds.flatten() {
                if fs::read_link(f.path()).is_ok_and(|t| t.starts_with("/dev/dri/")) {
                    if let Some(fd) = f.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) {
                        self.fds.push((pid, fd));
                    }
                }
            }
        }
    }

    /// Engine loads per PCI address, e.g. "0000:7c:00.0" -> [("3D", 12.0), …].
    /// Only processes this user can read are counted (the user's own apps
    /// and games).
    pub fn sample(&mut self) -> HashMap<String, Vec<(String, f64)>> {
        if self.scans % 5 == 0 {
            self.rescan();
        }
        self.scans += 1;
        let now = Instant::now();
        let secs = self.at.map(|t| now.duration_since(t).as_secs_f64());
        self.at = Some(now);
        let mut seen = HashSet::new();
        let mut cur: HashMap<(String, String, String), u64> = HashMap::new();
        let mut caps: HashMap<(String, String), u64> = HashMap::new();
        let mut engines: HashMap<String, HashSet<String>> = HashMap::new();
        for (pid, fd) in &self.fds {
            let Ok(t) = fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd}")) else { continue };
            let Some((pdev, client, busy, cap)) = parse_fdinfo(&t) else { continue };
            // one client can be open through several fds
            if !seen.insert((pdev.clone(), client.clone())) {
                continue;
            }
            for (e, ns) in busy {
                engines.entry(pdev.clone()).or_default().insert(e.clone());
                cur.insert((pdev.clone(), client.clone(), e), ns);
            }
            for (e, c) in cap {
                caps.insert((pdev.clone(), e), c.max(1));
            }
        }
        let mut out: HashMap<String, Vec<(String, f64)>> = HashMap::new();
        if let Some(secs) = secs.filter(|s| *s > 0.05) {
            let mut sums: HashMap<(String, String), f64> = HashMap::new();
            for (k, ns) in &cur {
                let d = self.prev.get(k).map(|p| ns.saturating_sub(*p)).unwrap_or(0);
                *sums.entry((k.0.clone(), k.2.clone())).or_default() += d as f64;
            }
            for (pdev, list) in engines {
                // engines that share a Windows name (enc, enc_1) add up
                let mut named: HashMap<String, (f64, u64)> = HashMap::new();
                for e in list {
                    let ns = sums.get(&(pdev.clone(), e.clone())).copied().unwrap_or(0.0);
                    let cap = caps.get(&(pdev.clone(), e.clone())).copied().unwrap_or(1);
                    let n = named.entry(label(&e)).or_default();
                    n.0 += ns;
                    n.1 += cap;
                }
                let mut v: Vec<(String, f64)> = named
                    .into_iter()
                    .map(|(l, (ns, cap))| (l, (ns / (secs * 1e9 * cap as f64) * 100.0).clamp(0.0, 100.0)))
                    .collect();
                v.sort_by_key(|(l, _)| (rank(l), l.clone()));
                out.insert(pdev, v);
            }
        }
        self.prev = cur;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fdinfo_and_names() {
        let t = "pos:\t0\nflags:\t02100002\ndrm-driver:\tamdgpu\ndrm-client-id:\t42\ndrm-pdev:\t0000:7c:00.0\n\
                 drm-memory-vram:\t1024 KiB\ndrm-engine-gfx:\t1500000 ns\ndrm-engine-compute:\t0 ns\ndrm-engine-dec:\t20 ns\n\
                 drm-engine-capacity-rcs:\t2\n";
        let (pdev, client, busy, cap) = parse_fdinfo(t).unwrap();
        assert_eq!((pdev.as_str(), client.as_str()), ("0000:7c:00.0", "42"));
        assert_eq!(busy.get("gfx"), Some(&1_500_000));
        assert_eq!(busy.len(), 3);
        assert_eq!(cap.get("rcs"), Some(&2));
        assert!(parse_fdinfo("drm-driver: x").is_none());
        assert_eq!(label("gfx"), "3D");
        assert_eq!(label("enc_1"), "Video Encode");
        assert_eq!(label("bcs"), "Copy");
        assert_eq!(label("ccs"), "Compute");
        assert_eq!(label("weird"), "Weird");
    }
}
