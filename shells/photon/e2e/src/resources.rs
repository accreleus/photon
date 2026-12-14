//! Resource sampling (PF-1): what the app costs while a plan runs, read from outside.
//!
//! A sampler thread in the worker reads the app's process once a second (`proc_pid_rusage` and
//! `proc_pidinfo`, the kernel's own counters, so the app does no work and takes no wakeup for it):
//! physical footprint, resident size, CPU time, the package-idle and interrupt wakeups, the
//! kernel's energy estimate and the thread count. Each sample carries the phase the worker set
//! (the scenario's id, or a part of one), and rates (CPU %, wakeups a second, milliwatts) over the
//! time since the sample before. The worker adds a reading at each scenario's start and end, and
//! from the pilot's own `resources` command (in-app: per-thread CPU, the main thread's, timer
//! wakeups, GPU time) where a scenario wants the split. Everything goes to `resources.json` at the
//! bundle's root, and each scenario's `result.json` gets its phase's summary.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

/// How often the sampler reads the app.
pub const EVERY: Duration = Duration::from_secs(1);

/// Host 1-, 5-, and 15-minute load averages (`getloadavg(3)`).
pub fn host_load_avg() -> Option<[f64; 3]> {
    let mut avg = [0.0f64; 3];
    // SAFETY: `avg` holds 3 `f64` slots and we pass 3.
    let got = unsafe { libc::getloadavg(avg.as_mut_ptr(), 3) };
    (got >= 1 && avg[0].is_finite()).then_some(avg)
}

/// Logical CPU count on this host (at least 1).
pub fn host_cpus() -> usize {
    std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(1)
}

/// One reading of the app's counters, cumulative since it started.
#[derive(Debug, Clone, Copy)]
pub struct Raw {
    pub at: Instant,
    pub footprint_bytes: u64,
    pub resident_bytes: u64,
    pub cpu_ns: u64,
    pub wakeups_idle: u64,
    pub wakeups_interrupt: u64,
    pub energy_nj: Option<u64>,
    pub threads: Option<u32>,
}

/// `RUSAGE_INFO_V6`: a UUID and 56 counters (`<sys/resource.h>`), read by position.
#[repr(C)]
struct RusageV6 {
    uuid: [u8; 16],
    counters: [u64; 56],
}

/// Read `pid`'s counters. `None` when the process is gone (or the kernel refused).
#[allow(deprecated)] // libc's Mach time base: the same symbol the `mach2` crate binds.
pub fn read(pid: i32) -> Option<Raw> {
    let at = Instant::now();
    let mut usage = RusageV6 {
        uuid: [0; 16],
        counters: [0; 56],
    };
    // SAFETY: the buffer is as large as the flavor writes (v6), and v4 is a prefix of it.
    let v6 = unsafe {
        libc::proc_pid_rusage(
            pid,
            6,
            (&mut usage as *mut RusageV6).cast::<libc::rusage_info_t>(),
        )
    } == 0;
    if !v6 {
        // SAFETY: as above.
        let ok = unsafe {
            libc::proc_pid_rusage(
                pid,
                libc::RUSAGE_INFO_V4,
                (&mut usage as *mut RusageV6).cast::<libc::rusage_info_t>(),
            )
        } == 0;
        if !ok {
            return None;
        }
    }
    let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
    // SAFETY: a valid out-pointer.
    unsafe { libc::mach_timebase_info(&mut base) };
    let (numer, denom) = if base.denom == 0 {
        (1, 1)
    } else {
        (u128::from(base.numer), u128::from(base.denom))
    };
    let ns = |ticks: u64| (u128::from(ticks) * numer / denom) as u64;
    let mut task: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: `task` is `size` bytes.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTASKINFO,
            0,
            (&mut task as *mut libc::proc_taskinfo).cast(),
            size,
        )
    };
    let c = &usage.counters;
    Some(Raw {
        at,
        footprint_bytes: c[7],
        resident_bytes: c[6],
        cpu_ns: ns(c[0]) + ns(c[1]),
        wakeups_idle: c[2],
        wakeups_interrupt: c[3],
        energy_nj: v6.then_some(c[40]),
        threads: (got == size).then_some(task.pti_threadnum as u32),
    })
}

fn mib(bytes: u64) -> f64 {
    round(bytes as f64 / (1024.0 * 1024.0), 2)
}

pub fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

/// One sample as `resources.json` keeps it: levels, and rates over `dt_ms` since the sample
/// before (none for the first, or a boundary reading).
pub fn sample_row(raw: &Raw, before: Option<&Raw>, phase: &str, unix_ms: i64) -> Value {
    let mut row = json!({
        "ts_unix_ms": unix_ms,
        "phase": phase,
        "footprint_mb": mib(raw.footprint_bytes),
        "resident_mb": mib(raw.resident_bytes),
        "threads": raw.threads,
    });
    if let Some(before) = before {
        let dt = raw.at.saturating_duration_since(before.at).as_secs_f64();
        if dt > 0.0 {
            let per_s = |now: u64, then: u64| round(now.saturating_sub(then) as f64 / dt, 2);
            row["dt_ms"] = json!(round(dt * 1000.0, 1));
            row["cpu_pct"] = json!(round(
                raw.cpu_ns.saturating_sub(before.cpu_ns) as f64 / (dt * 1e9) * 100.0,
                3
            ));
            row["wakeups_per_s"] = json!(per_s(
                raw.wakeups_idle + raw.wakeups_interrupt,
                before.wakeups_idle + before.wakeups_interrupt
            ));
            row["idle_wakeups_per_s"] = json!(per_s(raw.wakeups_idle, before.wakeups_idle));
            if let (Some(now), Some(then)) = (raw.energy_nj, before.energy_nj) {
                // nJ / ns is W; a thousand of them, mW.
                row["energy_mw"] = json!(round(
                    now.saturating_sub(then) as f64 / (dt * 1e9) * 1000.0,
                    3
                ));
            }
        }
    }
    row
}

struct Shared {
    pid: i32,
    phase: Mutex<String>,
    /// Unix ms minus `Instant` elapsed since `origin`: places samples on the wall clock.
    origin: Instant,
    origin_unix_ms: i64,
    samples: Mutex<Vec<Value>>,
    /// Host 1-minute load average sampled alongside each periodic tick: `(ts_unix_ms, load_1m)`.
    load_1m: Mutex<Vec<(i64, f64)>>,
    last: Mutex<Option<Raw>>,
    /// What each periodic reading cost the sampler (µs).
    cost_us: Mutex<Vec<f64>>,
    stop: AtomicBool,
}

impl Shared {
    fn unix_ms(&self, at: Instant) -> i64 {
        self.origin_unix_ms + at.saturating_duration_since(self.origin).as_millis() as i64
    }

    fn phase(&self) -> String {
        self.phase
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// One periodic reading: rates against the last periodic one.
    fn tick(&self) -> bool {
        let started = Instant::now();
        let Some(raw) = read(self.pid) else {
            return false;
        };
        let cost = started.elapsed().as_secs_f64() * 1e6;
        let phase = self.phase();
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        let unix_ms = self.unix_ms(raw.at);
        let row = sample_row(&raw, last.as_ref(), &phase, unix_ms);
        *last = Some(raw);
        drop(last);
        self.samples
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(row);
        if let Some(avg) = host_load_avg() {
            self.load_1m
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((unix_ms, avg[0]));
        }
        self.cost_us
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(cost);
        true
    }
}

/// The sampler: a thread reading the app every [`EVERY`] until stopped or the app is gone.
pub struct Sampler {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
    every: Duration,
}

impl Sampler {
    pub fn start(pid: i32, every: Duration) -> Sampler {
        let shared = Arc::new(Shared {
            pid,
            phase: Mutex::new("start".into()),
            origin: Instant::now(),
            origin_unix_ms: crate::now_ms(),
            samples: Mutex::new(Vec::new()),
            load_1m: Mutex::new(Vec::new()),
            last: Mutex::new(None),
            cost_us: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
        });
        let thread = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("resource-sampler".into())
                .spawn(move || {
                    let mut next = Instant::now();
                    while !shared.stop.load(Ordering::Relaxed) {
                        if !shared.tick() {
                            break;
                        }
                        next += every;
                        let now = Instant::now();
                        if next > now {
                            std::thread::park_timeout(next - now);
                        } else {
                            next = now;
                        }
                    }
                })
                .ok()
        };
        Sampler {
            shared,
            thread,
            every,
        }
    }

    /// Label the samples from now on.
    pub fn set_phase(&self, phase: &str) {
        *self
            .shared
            .phase
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = phase.to_owned();
    }

    pub fn phase(&self) -> String {
        self.shared.phase()
    }

    /// A reading now, outside the periodic ones (a phase's boundary): levels only, not kept as
    /// the base of the next rate.
    pub fn now(&self) -> Option<Value> {
        let raw = read(self.shared.pid)?;
        Some(sample_row(
            &raw,
            None,
            &self.shared.phase(),
            self.shared.unix_ms(raw.at),
        ))
    }

    pub fn samples(&self) -> Vec<Value> {
        self.shared
            .samples
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Host 1-minute load averages observed on the sampler's periodic ticks as `(ts_unix_ms, load_1m)`.
    pub fn host_load_1m_samples(&self) -> Vec<(i64, f64)> {
        self.shared
            .load_1m
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// What the sampler cost: per reading (µs), and the period.
    pub fn cost(&self) -> Value {
        let mut costs = self
            .shared
            .cost_us
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        costs.sort_by(f64::total_cmp);
        json!({
            "every_ms": self.every.as_millis() as u64,
            "readings": costs.len(),
            "per_reading_us": {
                "p50": percentile(&costs, 0.5).map(|v| round(v, 1)),
                "p95": percentile(&costs, 0.95).map(|v| round(v, 1)),
                "max": costs.last().map(|v| round(*v, 1)),
            },
            "where": "the runner's own thread (proc_pid_rusage + proc_pidinfo of the app): no request to the app, no work or wakeup in it",
        })
    }

    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The `p`th percentile of sorted values (nearest rank).
pub fn percentile(sorted: &[f64], p: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    Some(sorted[rank - 1])
}

/// Mean, p50, p95 and the extremes of one column. The budgets judge p95, and the max is reported
/// beside it: nothing is left out, so a periodic spike (one sample in ten or more) moves p95, while
/// one stray sample (a pointer crossing the window) shows only in the max.
fn stats(mut values: Vec<f64>, places: i32) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    values.sort_by(f64::total_cmp);
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    json!({
        "mean": round(mean, places),
        "p50": percentile(&values, 0.5).map(|v| round(v, places)),
        "p95": percentile(&values, 0.95).map(|v| round(v, places)),
        "min": values.first().map(|v| round(*v, places)),
        "max": values.last().map(|v| round(*v, places)),
    })
}

/// The summary of the periodic samples in `phase`: footprint, CPU %, wakeups a second, threads,
/// energy. A sample whose interval began in another phase is left out (its rate is partly that
/// phase's).
pub fn summary(samples: &[Value], phase: &str) -> Value {
    let mut rows: Vec<&Value> = Vec::new();
    let mut previous: Option<&str> = None;
    for sample in samples {
        let this = sample["phase"].as_str();
        if this == Some(phase) && previous == Some(phase) && sample["dt_ms"].is_number() {
            rows.push(sample);
        }
        previous = this;
    }
    if rows.is_empty() {
        return json!({"n": 0});
    }
    let column = |key: &str| -> Vec<f64> { rows.iter().filter_map(|r| r[key].as_f64()).collect() };
    let first = rows
        .first()
        .and_then(|r| r["ts_unix_ms"].as_i64())
        .unwrap_or(0);
    let last = rows
        .last()
        .and_then(|r| r["ts_unix_ms"].as_i64())
        .unwrap_or(0);
    let footprint = column("footprint_mb");
    json!({
        "n": rows.len(),
        "duration_s": round((last - first) as f64 / 1000.0, 1),
        "footprint_mb": {
            "first": footprint.first(),
            "last": footprint.last(),
            "p50": percentile(&sorted(&footprint), 0.5),
            "max": sorted(&footprint).last(),
        },
        "resident_mb": stats(column("resident_mb"), 2),
        "cpu_pct": stats(column("cpu_pct"), 3),
        "wakeups_per_s": stats(column("wakeups_per_s"), 2),
        "idle_wakeups_per_s": stats(column("idle_wakeups_per_s"), 2),
        "threads": stats(column("threads"), 0),
        "energy_mw": stats(column("energy_mw"), 2),
    })
}

fn sorted(values: &[f64]) -> Vec<f64> {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    values
}

/// The least-squares slope of `y` over `x`, and how well a line fits (r²). `None` under 2 points
/// or with every `x` the same.
pub fn slope(points: &[(f64, f64)]) -> Option<(f64, f64)> {
    let n = points.len() as f64;
    if points.len() < 2 {
        return None;
    }
    let mx = points.iter().map(|p| p.0).sum::<f64>() / n;
    let my = points.iter().map(|p| p.1).sum::<f64>() / n;
    let sxx: f64 = points.iter().map(|p| (p.0 - mx).powi(2)).sum();
    let sxy: f64 = points.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
    let syy: f64 = points.iter().map(|p| (p.1 - my).powi(2)).sum();
    if sxx == 0.0 {
        return None;
    }
    let b = sxy / sxx;
    let r2 = if syy == 0.0 {
        1.0
    } else {
        (sxy * sxy) / (sxx * syy)
    };
    Some((b, r2))
}

/// How far `y` moved from the start of `points` to their end: the median of the last `ends` values
/// less the median of the first `ends` (fewer when there are not two such ends), so one odd reading
/// at either end moves it by nothing. The footprint's total growth across the launch cycles: the
/// leak measure, against a cap with room for the allocator's noise (a few MB, once, not a cycle).
/// `None` under 2 points.
pub fn total_growth(points: &[(f64, f64)], ends: usize) -> Option<f64> {
    if points.len() < 2 {
        return None;
    }
    let k = ends.clamp(1, points.len() / 2);
    let median = |values: &[(f64, f64)]| {
        let ys = sorted(&values.iter().map(|p| p.1).collect::<Vec<_>>());
        let mid = ys.len() / 2;
        if ys.len().is_multiple_of(2) {
            (ys[mid - 1] + ys[mid]) / 2.0
        } else {
            ys[mid]
        }
    };
    Some(median(&points[points.len() - k..]) - median(&points[..k]))
}

/// The median of the slopes between every pair of points (Theil–Sen): a growth rate one odd
/// reading cannot move (a footprint read while the window still held its drawables, say). `None`
/// under 2 points with distinct `x`.
pub fn median_slope(points: &[(f64, f64)]) -> Option<f64> {
    let mut slopes: Vec<f64> = Vec::new();
    for (i, a) in points.iter().enumerate() {
        for b in &points[i + 1..] {
            if b.0 != a.0 {
                slopes.push((b.1 - a.1) / (b.0 - a.0));
            }
        }
    }
    if slopes.is_empty() {
        return None;
    }
    slopes.sort_by(f64::total_cmp);
    let mid = slopes.len() / 2;
    Some(if slopes.len().is_multiple_of(2) {
        (slopes[mid - 1] + slopes[mid]) / 2.0
    } else {
        slopes[mid]
    })
}

/// A thread's group, by its name (the in-app `resources` reading's): where a stream's CPU goes.
pub fn thread_group(name: &str, main: bool) -> &'static str {
    let lower = name.to_ascii_lowercase();
    if main {
        "main"
    } else if lower.contains("audio") || lower.contains("coreaudio") || lower.starts_with("au") {
        "audio"
    } else if lower.contains("gst")
        || lower.contains("queue")
        || lower.contains("rtp")
        || lower.contains("nice")
        || lower.contains("webrtc")
        || lower.contains("vtdec")
        || lower.contains("dtls")
        || lower.contains("srtp")
        || lower.contains("pipeline")
    {
        "media"
    } else if lower.contains("tokio") || lower.contains("quasar") || lower.contains("runtime") {
        "runtime"
    } else if lower.starts_with("photon") {
        "photon"
    } else if lower.contains("cvdisplaylink") || lower.contains("displaylink") {
        "display_link"
    } else if lower.is_empty() {
        "unnamed"
    } else {
        "other"
    }
}

/// The CPU each thread group used between two in-app readings (`threads: true`), and the
/// busiest threads, as a share of the wall time between them (`wall_ms`).
pub fn thread_split(before: &Value, after: &Value, wall_ms: f64) -> Value {
    let cpu_of = |reading: &Value| -> BTreeMap<u64, (String, bool, u64)> {
        reading["threads"]
            .as_array()
            .map(|threads| {
                threads
                    .iter()
                    .filter_map(|t| {
                        Some((
                            t["id"].as_u64()?,
                            (
                                t["name"].as_str().unwrap_or("").to_owned(),
                                t["main"] == json!(true),
                                t["cpu_ns"].as_u64().unwrap_or(0),
                            ),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let then = cpu_of(before);
    let now = cpu_of(after);
    let mut groups: BTreeMap<&'static str, f64> = BTreeMap::new();
    let mut busiest: Vec<(String, f64)> = Vec::new();
    for (id, (name, main, cpu)) in &now {
        let used = cpu.saturating_sub(then.get(id).map_or(0, |t| t.2)) as f64 / 1e6;
        *groups.entry(thread_group(name, *main)).or_default() += used;
        let label = if *main {
            "main".to_owned()
        } else if name.is_empty() {
            format!("#{id}")
        } else {
            name.clone()
        };
        busiest.push((label, used));
    }
    busiest.sort_by(|a, b| b.1.total_cmp(&a.1));
    busiest.truncate(12);
    let pct = |ms: f64| {
        if wall_ms > 0.0 {
            round(ms / wall_ms * 100.0, 3)
        } else {
            0.0
        }
    };
    json!({
        "wall_ms": round(wall_ms, 1),
        "cpu_pct_by_group": groups.iter().map(|(g, ms)| (g.to_string(), json!(pct(*ms)))).collect::<serde_json::Map<_, _>>(),
        "busiest_threads": busiest.iter().map(|(name, ms)| json!({"name": name, "cpu_pct": pct(*ms)})).collect::<Vec<_>>(),
        "threads_before": then.len(),
        "threads_after": now.len(),
        "thread_names_new": now.iter().filter(|(id, _)| !then.contains_key(id)).map(|(_, t)| t.0.clone()).collect::<Vec<_>>(),
    })
}

/// The difference of two in-app readings' counters, as rates over the time between them: what
/// the reading's own `cost_us` and the counters the runner cannot read from outside (timer
/// wakeups, GPU time) say.
pub fn in_app_rates(before: &Value, after: &Value, wall_ms: f64) -> Value {
    let delta = |key: &str| -> Option<f64> { Some(after[key].as_f64()? - before[key].as_f64()?) };
    let per_s = |v: Option<f64>| v.map(|v| round(v / (wall_ms / 1000.0), 2));
    let timers = |reading: &Value, i: usize| reading["timer_wakeups"][i].as_f64();
    json!({
        "wall_ms": round(wall_ms, 1),
        "gpu_pct": delta("gpu_ns").map(|ns| round(ns / (wall_ms * 1e6) * 100.0, 3)),
        "timer_wakeups_per_s": [
            per_s(timers(after, 0).zip(timers(before, 0)).map(|(a, b)| a - b)),
            per_s(timers(after, 1).zip(timers(before, 1)).map(|(a, b)| a - b)),
        ],
        "energy_mw": delta("energy_nj").map(|nj| round(nj / (wall_ms * 1e6) * 1000.0, 3)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_reads_from_outside() {
        let pid = std::process::id() as i32;
        let first = read(pid).expect("a reading of this process");
        assert!(first.footprint_bytes > 0);
        assert!(first.threads.unwrap_or(0) >= 1);
        let mut x = 0u64;
        for i in 0..30_000_000u64 {
            x = x.wrapping_mul(31).wrapping_add(i);
        }
        std::hint::black_box(x);
        let second = read(pid).unwrap();
        assert!(second.cpu_ns > first.cpu_ns);
        let row = sample_row(&second, Some(&first), "p", 0);
        assert!(row["cpu_pct"].as_f64().unwrap() > 0.0, "{row}");
        assert!(row["dt_ms"].as_f64().unwrap() > 0.0);
    }

    #[test]
    fn a_summary_leaves_out_the_sample_that_straddles_a_phase_change() {
        let row = |phase: &str, cpu: f64| json!({"phase": phase, "dt_ms": 1000.0, "cpu_pct": cpu, "footprint_mb": 100.0, "ts_unix_ms": 0});
        let samples = vec![
            row("a", 50.0),
            row("b", 40.0), // straddles a→b: left out
            row("b", 1.0),
            row("b", 3.0),
            row("c", 9.0),
        ];
        let summary = summary(&samples, "b");
        assert_eq!(summary["n"], 2);
        assert_eq!(summary["cpu_pct"]["mean"], 2.0);
        assert_eq!(summary["cpu_pct"]["max"], 3.0);
        // Twenty samples, one a stray spike: p95 leaves it to the max. A spike every tenth
        // sample (a periodic wake) moves p95.
        let mut stray = vec![row("d", 0.0)];
        stray.extend((0..19).map(|_| row("d", 0.1)));
        stray.push(row("d", 9.0));
        let summary = super::summary(&stray, "d");
        assert_eq!(summary["n"], 20);
        assert_eq!(summary["cpu_pct"]["p95"], 0.1);
        assert_eq!(summary["cpu_pct"]["max"], 9.0);
        let mut periodic = vec![row("e", 0.0)];
        periodic.extend((1..=20).map(|i| row("e", if i % 10 == 0 { 9.0 } else { 0.1 })));
        assert_eq!(super::summary(&periodic, "e")["cpu_pct"]["p95"], 9.0);
        assert_eq!(super::summary(&samples, "z")["n"], 0);
    }

    #[test]
    fn slope_is_least_squares() {
        let (b, r2) = slope(&[(1.0, 10.0), (2.0, 12.0), (3.0, 14.0)]).unwrap();
        assert!((b - 2.0).abs() < 1e-9 && (r2 - 1.0).abs() < 1e-9);
        let (b, _) = slope(&[(1.0, 5.0), (2.0, 5.0), (3.0, 5.0)]).unwrap();
        assert_eq!(b, 0.0);
        assert!(slope(&[(1.0, 1.0)]).is_none());
    }

    #[test]
    fn total_growth_is_end_to_end_and_ignores_one_odd_reading() {
        let flat = [
            (3.0, 53.0),
            (4.0, 53.2),
            (5.0, 140.0),
            (6.0, 53.4),
            (7.0, 53.5),
            (8.0, 53.1),
            (9.0, 53.6),
        ];
        let growth = total_growth(&flat, 3).unwrap();
        assert!(growth.abs() < 1.0, "{growth}");
        let leaking: Vec<(f64, f64)> = (0..10).map(|i| (i as f64, 50.0 + 3.0 * i as f64)).collect();
        assert_eq!(total_growth(&leaking, 3), Some(21.0));
        assert_eq!(total_growth(&[(1.0, 1.0), (2.0, 4.0)], 3), Some(3.0));
        assert_eq!(total_growth(&[(1.0, 1.0)], 3), None);
    }

    #[test]
    fn the_median_slope_ignores_one_odd_reading() {
        let steady = [
            (3.0, 53.0),
            (4.0, 53.2),
            (5.0, 140.0),
            (6.0, 53.4),
            (7.0, 53.5),
        ];
        let theil_sen = median_slope(&steady).unwrap();
        assert!(theil_sen < 1.0, "{theil_sen}");
        let (least_squares, _) = slope(&steady).unwrap();
        assert!(least_squares > theil_sen);
        assert_eq!(median_slope(&[(1.0, 1.0), (2.0, 3.0)]), Some(2.0));
        assert_eq!(median_slope(&[(1.0, 1.0)]), None);
    }

    #[test]
    fn threads_split_by_group() {
        let before = json!({"threads": [
            {"id": 1, "name": "", "main": true, "cpu_ns": 0},
            {"id": 2, "name": "gstreamer-pipeline", "main": false, "cpu_ns": 0},
        ]});
        let after = json!({"threads": [
            {"id": 1, "name": "", "main": true, "cpu_ns": 100_000_000},
            {"id": 2, "name": "gstreamer-pipeline", "main": false, "cpu_ns": 50_000_000},
            {"id": 3, "name": "com.apple.audio.IOThread.client", "main": false, "cpu_ns": 10_000_000},
        ]});
        let split = thread_split(&before, &after, 1000.0);
        assert_eq!(split["cpu_pct_by_group"]["main"], 10.0);
        assert_eq!(split["cpu_pct_by_group"]["media"], 5.0);
        assert_eq!(split["cpu_pct_by_group"]["audio"], 1.0);
        assert_eq!(split["busiest_threads"][0]["name"], "main");
        assert_eq!(
            split["thread_names_new"][0],
            "com.apple.audio.IOThread.client"
        );
    }
}
