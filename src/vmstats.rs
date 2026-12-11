//! Live numbers for one VM: raw libvirt counters in, per-second rates and
//! 60-second histories out (shown on the Stats tab). Pure, so it's testable.

use std::time::Instant;

use crate::hoststats::Ring;

/// One reading of a VM's counters (from `Backend::vm_sample`).
#[derive(Clone, Debug)]
pub struct Raw {
    pub at: Instant,
    pub active: bool,
    /// whole QEMU process CPU time (vCPUs + emulator + I/O threads)
    pub cpu_ns: u64,
    /// per vCPU: CPU time and the host CPU it's on right now
    pub vcpu_ns: Vec<u64>,
    pub vcpu_host: Vec<i32>,
    pub mem_max_kib: u64,
    pub mem_cur_kib: u64,
    /// balloon driver numbers (KiB), when the guest reports them
    pub mem: Option<MemStats>,
    /// summed over all disks / NICs; None when libvirt can't tell
    pub disk: Option<(u64, u64)>,
    pub net: Option<(u64, u64)>,
    /// per disk: (target like "vda", bytes read, bytes written)
    pub disks: Vec<(String, u64, u64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemStats {
    /// memory the guest has right now (balloon)
    pub actual: Option<u64>,
    pub unused: Option<u64>,
    pub available: Option<u64>,
    pub usable: Option<u64>,
    pub caches: Option<u64>,
    /// QEMU process resident memory on the host
    pub rss: Option<u64>,
}

impl MemStats {
    /// From libvirt's (tag, value) pairs.
    pub fn from_tags(tags: &[(u32, u64)]) -> MemStats {
        let get = |t: u32| tags.iter().find(|x| x.0 == t).map(|x| x.1);
        MemStats { unused: get(4), available: get(5), actual: get(6), rss: get(7), usable: get(8), caches: get(10) }
    }

    /// What the guest itself is using (KiB): its total minus what's free.
    pub fn guest_used(&self) -> Option<u64> {
        let total = self.available?;
        let free = self.usable.or(self.unused)?;
        Some(total.saturating_sub(free))
    }
}

#[derive(Clone, Debug, Default)]
pub struct VmHistory {
    prev: Option<Raw>,
    pub last: Option<Raw>,
    /// % of all its vCPUs (100 = every vCPU flat out)
    pub cpu: Ring,
    /// % of the whole host
    pub host_cpu: Ring,
    /// emulator + I/O threads, % of one host core
    pub overhead: Ring,
    /// latest % per vCPU
    pub vcpu: Vec<f64>,
    /// bytes
    pub rss: Ring,
    pub guest_used: Ring,
    /// bytes per second
    pub disk_r: Ring,
    pub disk_w: Ring,
    pub net_rx: Ring,
    pub net_tx: Ring,
    /// per disk: (target, read, write) in bytes per second
    pub per_disk: Vec<(String, Ring, Ring)>,
    /// at least two samples, so rates exist
    pub ready: bool,
}

fn delta(now: u64, before: u64) -> u64 {
    // a counter going backwards means the VM restarted
    now.saturating_sub(before)
}

impl VmHistory {
    pub fn push(&mut self, r: Raw, host_cpus: usize) {
        if !r.active {
            *self = VmHistory { last: Some(r), ..Default::default() };
            return;
        }
        if let Some(p) = self.prev.take().filter(|p| p.active) {
            let dt = r.at.duration_since(p.at).as_secs_f64();
            if dt > 0.05 {
                let ns = dt * 1e9;
                let total = delta(r.cpu_ns, p.cpu_ns) as f64;
                let n = r.vcpu_ns.len().max(1) as f64;
                self.vcpu = r
                    .vcpu_ns
                    .iter()
                    .enumerate()
                    .map(|(i, v)| (delta(*v, p.vcpu_ns.get(i).copied().unwrap_or(*v)) as f64 / ns * 100.0).clamp(0.0, 100.0))
                    .collect();
                let vsum: f64 = r.vcpu_ns.iter().enumerate().map(|(i, v)| delta(*v, p.vcpu_ns.get(i).copied().unwrap_or(*v)) as f64).sum();
                self.cpu.push((total / ns / n * 100.0).clamp(0.0, 100.0));
                self.host_cpu.push((total / ns / host_cpus.max(1) as f64 * 100.0).clamp(0.0, 100.0));
                self.overhead.push(if r.vcpu_ns.is_empty() { 0.0 } else { ((total - vsum).max(0.0) / ns * 100.0).max(0.0) });
                let rate = |a: Option<(u64, u64)>, b: Option<(u64, u64)>, pick: fn((u64, u64)) -> u64| match (a, b) {
                    (Some(a), Some(b)) => delta(pick(a), pick(b)) as f64 / dt,
                    _ => 0.0,
                };
                self.disk_r.push(rate(r.disk, p.disk, |x| x.0));
                self.disk_w.push(rate(r.disk, p.disk, |x| x.1));
                self.net_rx.push(rate(r.net, p.net, |x| x.0));
                self.net_tx.push(rate(r.net, p.net, |x| x.1));
                for (t, rd, wr) in &r.disks {
                    let Some((_, prd, pwr)) = p.disks.iter().find(|d| d.0 == *t) else { continue };
                    let i = match self.per_disk.iter().position(|d| d.0 == *t) {
                        Some(i) => i,
                        None => {
                            self.per_disk.push((t.clone(), Ring::default(), Ring::default()));
                            self.per_disk.len() - 1
                        }
                    };
                    self.per_disk[i].1.push(delta(*rd, *prd) as f64 / dt);
                    self.per_disk[i].2.push(delta(*wr, *pwr) as f64 / dt);
                }
                self.ready = true;
            }
        }
        let m = r.mem.clone().unwrap_or_default();
        self.rss.push(m.rss.unwrap_or(0) as f64 * 1024.0);
        self.guest_used.push(m.guest_used().unwrap_or(0) as f64 * 1024.0);
        self.last = Some(r.clone());
        self.prev = Some(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn raw(at: Instant, cpu: u64, vcpus: [u64; 2], disk: u64, net: u64) -> Raw {
        Raw {
            at,
            active: true,
            cpu_ns: cpu,
            vcpu_ns: vcpus.to_vec(),
            vcpu_host: vec![0, 16],
            mem_max_kib: 4 << 20,
            mem_cur_kib: 4 << 20,
            mem: Some(MemStats::from_tags(&[(5, 4 << 20), (8, 3 << 20), (7, 4200000)])),
            disk: Some((disk, disk / 2)),
            net: Some((net, 0)),
            disks: vec![("vda".into(), disk, disk / 2)],
        }
    }

    #[test]
    fn rates_from_counters() {
        let t0 = Instant::now();
        let mut h = VmHistory::default();
        h.push(raw(t0, 0, [0, 0], 0, 0), 32);
        assert!(!h.ready);
        // 1 s later: vCPU0 busy 0.5 s, vCPU1 1 s, plus 0.1 s of QEMU overhead
        h.push(raw(t0 + Duration::from_secs(1), 1_600_000_000, [500_000_000, 1_000_000_000], 10_000_000, 2_000), 32);
        assert!(h.ready);
        assert!((h.vcpu[0] - 50.0).abs() < 0.01 && (h.vcpu[1] - 100.0).abs() < 0.01);
        assert!((h.cpu.last() - 80.0).abs() < 0.01, "{}", h.cpu.last());
        assert!((h.host_cpu.last() - 5.0).abs() < 0.01);
        assert!((h.overhead.last() - 10.0).abs() < 0.01);
        assert_eq!(h.disk_r.last(), 10_000_000.0);
        assert_eq!(h.disk_w.last(), 5_000_000.0);
        assert_eq!((h.per_disk[0].0.as_str(), h.per_disk[0].1.last(), h.per_disk[0].2.last()), ("vda", 10_000_000.0, 5_000_000.0));
        assert_eq!(h.net_rx.last(), 2_000.0);
        assert_eq!(h.guest_used.last(), (1u64 << 30) as f64);
        // VM restarted: counters went down, no negative spikes
        h.push(raw(t0 + Duration::from_secs(2), 1_000, [0, 0], 0, 0), 32);
        assert_eq!(h.cpu.last(), 0.0);
        assert_eq!(h.disk_r.last(), 0.0);
        // stopped: history cleared
        let mut off = raw(t0 + Duration::from_secs(3), 0, [0, 0], 0, 0);
        off.active = false;
        h.push(off, 32);
        assert!(!h.ready && h.cpu.0.is_empty());
    }
}
