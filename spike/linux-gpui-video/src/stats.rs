//! What the spike measures, and how.
//!
//! - **Latency** is from the decoder's output pad (a pad probe on `vah264dec`'s src) to the
//!   compositor's `wp_presentation.presented` time for the commit that carried the frame: the
//!   whole present path, including any VPP pass, GPUI's frame wait and the compositor's latch.
//!   Both ends are `CLOCK_MONOTONIC` (the probe reads it directly; KWin reports it as the
//!   presentation clock, checked at bind).
//! - **Dropped** frames are decoded frames that never reached the screen: overwritten in the
//!   latest-frame slot before a draw took them, or reported `discarded` by the compositor.
//! - **CPU** is this process's user+system time over the wall time (`getrusage`).
//! - **GPU** is DRM fdinfo engine time (`drm-engine-*`, nanoseconds busy) for this process and for
//!   the compositor, over the wall time: per-client engine occupancy, no root or PMU needed.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;

/// `CLOCK_MONOTONIC` now, in nanoseconds.
pub fn now_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: a valid out pointer to a timespec.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

#[derive(Default)]
pub struct Stats {
    /// Decoder output time of each frame still in flight, by PTS.
    pub decoded_at: Mutex<HashMap<u64, u64>>,
    pub decoded: AtomicU64,
    /// Frames handed to the present path (attached to the subsurface, or drawn into GPUI's frame).
    pub submitted: AtomicU64,
    pub presented: AtomicU64,
    pub discarded: AtomicU64,
    /// Frames replaced in the latest-frame slot before anything took them.
    pub overwritten: AtomicU64,
    /// GPUI frames drawn (render calls), for the UI's own cadence.
    pub ui_frames: AtomicU64,
    /// Decode-out to on-screen, milliseconds, one per presented frame.
    pub latency_ms: Mutex<Vec<f64>>,
    /// Decode-out to submit (commit or draw), milliseconds.
    pub submit_ms: Mutex<Vec<f64>>,
    /// Presented-time intervals between consecutive presented frames, milliseconds.
    pub interval_ms: Mutex<Vec<f64>>,
    pub last_presented_ns: AtomicU64,
    /// The compositor's refresh period from presentation feedback, nanoseconds.
    pub refresh_ns: AtomicU64,
}

impl Stats {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn mark_decoded(&self, pts: u64) {
        self.decoded.fetch_add(1, Ordering::Relaxed);
        let mut map = self.decoded_at.lock();
        map.insert(pts, now_ns());
        // Bound the map: frames that never reach a present (dropped) must not accumulate.
        if map.len() > 512 {
            let oldest = *map.keys().min().unwrap();
            map.remove(&oldest);
        }
    }

    pub fn decoded_time(&self, pts: u64) -> Option<u64> {
        self.decoded_at.lock().get(&pts).copied()
    }

    pub fn mark_submitted(&self, decoded_ns: u64) {
        self.submitted.fetch_add(1, Ordering::Relaxed);
        let ms = (now_ns().saturating_sub(decoded_ns)) as f64 / 1e6;
        self.submit_ms.lock().push(ms);
    }

    pub fn mark_presented(&self, decoded_ns: u64, presented_ns: u64, refresh_ns: u32) {
        self.presented.fetch_add(1, Ordering::Relaxed);
        if refresh_ns > 0 {
            self.refresh_ns.store(refresh_ns as u64, Ordering::Relaxed);
        }
        let ms = presented_ns.saturating_sub(decoded_ns) as f64 / 1e6;
        self.latency_ms.lock().push(ms);
        let last = self.last_presented_ns.swap(presented_ns, Ordering::Relaxed);
        if last != 0 && presented_ns > last {
            self.interval_ms
                .lock()
                .push((presented_ns - last) as f64 / 1e6);
        }
    }

    pub fn mark_discarded(&self) {
        self.discarded.fetch_add(1, Ordering::Relaxed);
    }
}

/// p50/p95/p99/max/mean of a sample, in its unit.
pub fn summary(values: &[f64]) -> serde_json::Value {
    if values.is_empty() {
        return serde_json::json!(null);
    }
    let mut v = values.to_vec();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize];
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    serde_json::json!({
        "n": v.len(),
        "p50": round2(at(0.5)),
        "p95": round2(at(0.95)),
        "p99": round2(at(0.99)),
        "max": round2(*v.last().unwrap()),
        "mean": round2(mean),
    })
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// This process's CPU time (user + system), nanoseconds.
pub fn cpu_ns() -> u64 {
    // SAFETY: a zeroed rusage is a valid out value.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: valid out pointer.
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    let tv = |t: libc::timeval| t.tv_sec as u64 * 1_000_000_000 + t.tv_usec as u64 * 1000;
    tv(usage.ru_utime) + tv(usage.ru_stime)
}

/// DRM engine busy time per engine name, nanoseconds, summed over every DRM fd `pid` holds
/// (deduplicated by `drm-client-id`, since one client can be reachable through several fds).
pub fn drm_engine_ns(pid: u32) -> BTreeMap<String, u64> {
    let mut by_client: HashMap<String, BTreeMap<String, u64>> = HashMap::new();
    let Ok(dir) = std::fs::read_dir(format!("/proc/{pid}/fdinfo")) else {
        return BTreeMap::new();
    };
    for entry in dir.flatten() {
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let mut client = None;
        let mut engines = BTreeMap::new();
        for line in text.lines() {
            if let Some(id) = line.strip_prefix("drm-client-id:") {
                client = Some(id.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("drm-engine-") {
                if let Some((name, value)) = rest.split_once(':') {
                    let ns = value
                        .trim()
                        .trim_end_matches("ns")
                        .trim()
                        .parse::<u64>()
                        .unwrap_or(0);
                    engines.insert(name.to_string(), ns);
                }
            }
        }
        if let Some(client) = client {
            by_client.insert(client, engines);
        }
    }
    let mut total = BTreeMap::new();
    for engines in by_client.into_values() {
        for (name, ns) in engines {
            *total.entry(name).or_insert(0) += ns;
        }
    }
    total
}

/// The compositor's pid (KWin, else any process named like a Wayland compositor).
pub fn compositor_pid() -> Option<u32> {
    let names = ["kwin_wayland", "gnome-shell", "sway", "weston", "mutter"];
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) {
            if names.contains(&comm.trim()) {
                return Some(pid);
            }
        }
    }
    None
}

/// The Intel GPU's cumulative RC6 (idle) residency, milliseconds: whole-GPU busy is the wall time
/// not spent in RC6. Readable without privileges, unlike the compositor's fdinfo (KWin is not
/// dumpable) or the i915 PMU (`perf_event_paranoid`).
pub fn rc6_ms() -> Option<u64> {
    for entry in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
        let path = entry.path().join("gt/gt0/rc6_residency_ms");
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(ms) = text.trim().parse() {
                return Some(ms);
            }
        }
    }
    None
}

/// Engine busy fractions between two readings, percent of `wall_ns`.
pub fn engine_busy(
    before: &BTreeMap<String, u64>,
    after: &BTreeMap<String, u64>,
    wall_ns: u64,
) -> serde_json::Value {
    let mut out = serde_json::Map::new();
    for (name, end) in after {
        let start = before.get(name).copied().unwrap_or(0);
        let pct = end.saturating_sub(start) as f64 / wall_ns as f64 * 100.0;
        out.insert(name.clone(), serde_json::json!(round2(pct)));
    }
    serde_json::Value::Object(out)
}
