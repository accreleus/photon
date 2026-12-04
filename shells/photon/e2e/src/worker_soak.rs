//! The resource scenarios (PF-1): `idle`, `launch-cycles`, `stream-hold` and `resource-budget`,
//! and the worker's side of the resource sampler (`crate::resources`).
//!
//! The sampler reads the app from outside once a second all run long, each sample labelled with
//! the phase set here (the scenario's id; `<id>:settle` while a scenario lets the app come to
//! rest). These scenarios add what only the app can say (the pilot's `resources`: each thread's
//! CPU, the timer wakeups, the GPU time) at their edges, and record their own numbers
//! (`observed.resources`, and the soak record [`Worker::soak`] that `resource-budget` judges).

use std::collections::BTreeMap;

use super::*;
use crate::resources;

impl Worker {
    /// Label the sampler's samples from now on.
    pub(super) fn set_phase(&self, phase: &str) {
        if let Some(sampler) = &self.sampler {
            sampler.set_phase(phase);
        }
    }

    /// An outside reading now, kept in `resources.json`'s `boundaries` as `label`.
    pub(super) fn boundary(&mut self, label: &str) -> Option<Value> {
        let mut reading = self.sampler.as_ref()?.now()?;
        reading["label"] = json!(label);
        self.boundaries.push(reading.clone());
        Some(reading)
    }

    /// The pilot's in-app `resources` reading (with each thread's CPU when `threads`), stamped
    /// with the runner's clock (`at_ms`). Its own cost is kept for `resources.json`.
    pub(super) fn in_app(&mut self, run: &mut Run, threads: bool) -> Option<Value> {
        let answer = self
            .pilot
            .request(
                json!({"cmd": "resources", "threads": threads}),
                Duration::from_secs(10),
            )
            .map_err(|error| run.notes.push(format!("resources: {}", short(&error))))
            .ok()?;
        self.pump(run);
        if let Some(cost) = answer["cost_us"].as_f64() {
            self.pilot_costs.push(cost);
        }
        let mut reading = answer;
        reading["at_ms"] = json!(now_ms());
        Some(reading)
    }

    /// The pilot's quiet mode (`quiet`) on or off: while on, its pump follows the model every
    /// 10 s, so an idle phase measures the app's own wakeups.
    fn quiet(&mut self, run: &mut Run, on: bool) {
        if let Err(error) = self
            .pilot
            .request(json!({"cmd": "quiet", "on": on}), Duration::from_secs(10))
        {
            run.notes.push(format!("quiet {on}: {}", short(&error)));
        }
    }

    /// Sit still for `hold`, sending the app nothing, reading the events it sends (each one is
    /// work it did). Returns how many of each it sent.
    fn sit(&mut self, run: &mut Run, hold: Duration) -> BTreeMap<String, u64> {
        let from = run.seen.len();
        let _ = self.wait_seen(run, from, hold, |_| None::<()>);
        let mut counts: BTreeMap<String, u64> = BTreeMap::new();
        for event in &run.seen[from.min(run.seen.len())..] {
            *counts
                .entry(event["event"].as_str().unwrap_or("?").to_owned())
                .or_default() += 1;
        }
        counts
    }

    /// `idle`: the app left alone on Home or the library, minimised, or with another app in
    /// front, for `hold_s` after `settle_s`, with the pilot quiet (`quiet`, default on). What it
    /// costs then: the phase's samples, the in-app split (each thread's CPU, timer wakeups, GPU
    /// time) across the hold, and every event the app sent meanwhile (a `paint` is a frame drawn).
    pub(super) fn idle(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let place = entry.text("where").unwrap_or("home").to_owned();
        let hold = Duration::from_secs_f64(entry.number("hold_s", 60.0));
        let settle = Duration::from_secs_f64(entry.number("settle_s", 10.0));
        let timeout = Duration::from_secs_f64(entry.number("timeout_s", 30.0));
        let quiet = entry.flag("quiet", true);
        run.observed.insert("where".into(), json!(place));
        self.set_phase(&format!("{}:settle", entry.id));
        self.wait_frame(run, timeout)?;
        // From the window in front, on the page asked for (Home for the window's own states).
        self.bring_back(run);
        let route = if place == "library" {
            "library"
        } else {
            "home"
        };
        if self.state(run)?["route"]["name"] != json!(route) {
            self.act(run, json!({"kind": "navigate", "to": route}))?;
        }
        let there = self.wait_for(run, json!({"screen": route}), timeout)?;
        run.criterion(
            "on_the_page",
            Some(there),
            json!(there),
            json!(format!("{route} on screen")),
        );
        let mut placed = true;
        match place.as_str() {
            "minimized" => {
                run.cursor = run.seen.len();
                self.act(run, json!({"kind": "minimize"}))?;
                placed = self
                    .wait_event(run, Duration::from_secs(5), |event| {
                        (event["event"] == json!("window_visibility")
                            && event["visible"] == json!(false))
                        .then_some(())
                    })
                    .is_some();
            }
            "background" => {
                // Another app in front, as a person switching away does: Finder (always running,
                // never quit by these runs). Launch Services, so no Automation prompt.
                run.cursor = run.seen.len();
                let opened = std::process::Command::new("open")
                    .args(["-a", "Finder"])
                    .status()
                    .is_ok_and(|status| status.success());
                placed = opened
                    && self
                        .wait_event(run, Duration::from_secs(5), |event| {
                            (event["event"] == json!("window_key") && event["key"] == json!(false))
                                .then_some(())
                        })
                        .is_some();
            }
            _ => {}
        }
        run.criterion(
            "placed",
            Some(placed),
            json!(placed),
            json!(format!("the app {place}")),
        );
        let _ = self.sit(run, settle);
        if quiet {
            self.quiet(run, true);
        }
        self.set_phase(&entry.id);
        let before = self.in_app(run, true);
        let started = Instant::now();
        // A `sample` of the app's stacks while it sits (`sample_s`, off by default): what wakes
        // the main thread, by name. Taken in the hold's first seconds, from outside.
        let sample_s = entry.whole("sample_s", 0);
        let sample = if sample_s > 0 {
            self.sample_app(run, sample_s)
        } else {
            Value::Null
        };
        let events = self.sit(run, hold.saturating_sub(started.elapsed()));
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        let after = self.in_app(run, true);
        self.set_phase(&format!("{}:after", entry.id));
        if quiet {
            self.quiet(run, false);
        }
        // Back in front for whatever runs next.
        match place.as_str() {
            "minimized" => {
                self.act(run, json!({"kind": "deminiaturize"}))?;
                let _ = self.bring_back(run);
            }
            "background" => {
                let _ = self.bring_back(run);
            }
            _ => {}
        }
        let summary = resources::summary(&self.sampler_samples(), &entry.id);
        let measured = summary["n"].as_u64().unwrap_or(0);
        let wanted = (hold.as_secs_f64() / 2.0).floor() as u64;
        run.criterion(
            "measured",
            Some(measured >= wanted.max(1)),
            json!(measured),
            json!(format!("at least {} one-second samples", wanted.max(1))),
        );
        let split = match (&before, &after) {
            (Some(before), Some(after)) => json!({
                "threads": resources::thread_split(before, after, wall_ms),
                "in_app": resources::in_app_rates(before, after, wall_ms),
            }),
            _ => Value::Null,
        };
        let record = json!({
            "where": place,
            "quiet_pilot": quiet,
            "summary": summary,
            "split": split,
            "events_while_idle": events,
            "sample": sample,
        });
        run.observed.insert("resources".into(), record.clone());
        if let Some(list) = self
            .soak
            .entry(format!("idle_{place}"))
            .or_insert_with(|| json!([]))
            .as_array_mut()
        {
            list.push(record);
        }
        Ok(())
    }

    /// `launch-cycles`: `cycles` times, Play the app, hold `hold_s` playing, End session, and let
    /// the app settle `settle_s` back on the library; then read its footprint (outside) and its
    /// threads (in-app). The footprint's total growth past `warmup_cycles` (end to end, each end
    /// a median of three cycles) is the leak measure `resource-budget` judges; the slopes a cycle
    /// are reported beside it.
    pub(super) fn launch_cycles(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let cycles = entry.whole("cycles", 20);
        let hold = Duration::from_secs_f64(entry.number("hold_s", 20.0));
        let settle = Duration::from_secs_f64(entry.number("settle_s", 3.0));
        let warmup = entry.whole("warmup_cycles", 2);
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 60.0));
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        let mut per_cycle: Vec<Value> = Vec::new();
        let mut played = 0;
        if let Some(first) = self.boundary(&format!("{} before", entry.id)) {
            run.observed.insert("before".into(), first);
        }
        for cycle in 1..=cycles {
            self.set_phase(&format!("{}:play", entry.id));
            run.cursor = run.seen.len();
            self.act(run, json!({"kind": "play", "app_id": app_id}))?;
            let playing = self.wait_playing(run, step_timeout)?;
            if playing {
                played += 1;
            }
            self.set_phase(&entry.id);
            let _ = self.sit(run, hold);
            self.set_phase(&format!("{}:end", entry.id));
            let back = self.back_to_library(run)?;
            let _ = self.sit(run, settle);
            let outside = self.boundary(&format!("{} cycle {cycle}", entry.id));
            let inside = self.in_app(run, true);
            per_cycle.push(json!({
                "cycle": cycle,
                "played": playing,
                "back_on_library": back,
                "footprint_mb": outside.as_ref().map(|r| r["footprint_mb"].clone()),
                "resident_mb": outside.as_ref().map(|r| r["resident_mb"].clone()),
                "threads": inside.as_ref().map(|r| r["thread_count"].clone()),
                "lifetime_max_footprint_mb": inside.as_ref().and_then(|r| r["lifetime_max_footprint_bytes"].as_f64()).map(|b| resources::round(b / 1048576.0, 2)),
            }));
            if !back {
                break;
            }
        }
        self.set_phase(&format!("{}:after", entry.id));
        let points = |key: &str| -> Vec<(f64, f64)> {
            per_cycle
                .iter()
                .filter(|c| c["cycle"].as_u64().unwrap_or(0) > warmup)
                .filter_map(|c| Some((c["cycle"].as_f64()?, c[key].as_f64()?)))
                .collect()
        };
        // The judged growth is end to end, each end a median (one cycle read while the window
        // still held its drawables moves the footprint by tens of MB); the median pairwise slope
        // and least squares beside it.
        let total = resources::total_growth(&points("footprint_mb"), 3);
        let growth = resources::median_slope(&points("footprint_mb"));
        let fitted = resources::slope(&points("footprint_mb"));
        let threads = resources::median_slope(&points("threads"));
        let all = resources::median_slope(
            &per_cycle
                .iter()
                .filter_map(|c| Some((c["cycle"].as_f64()?, c["footprint_mb"].as_f64()?)))
                .collect::<Vec<_>>(),
        );
        run.criterion(
            "every_cycle_played",
            Some(played == cycles && per_cycle.len() as u64 == cycles),
            json!({"played": played, "cycles": per_cycle.len()}),
            json!(format!("{cycles} cycles, each playing")),
        );
        let record = json!({
            "cycles": per_cycle,
            "warmup_cycles": warmup,
            "hold_s": hold.as_secs_f64(),
            "footprint_growth_mb": total.map(|g| resources::round(g, 2)),
            "footprint_growth_mb_per_cycle": growth.map(|b| resources::round(b, 3)),
            "footprint_growth_least_squares": fitted.map(|(b, r2)| json!({"mb_per_cycle": resources::round(b, 3), "r2": resources::round(r2, 3)})),
            "footprint_growth_mb_per_cycle_all": all.map(|b| resources::round(b, 3)),
            "thread_growth_per_cycle": threads.map(|b| resources::round(b, 3)),
            "summary_playing": resources::summary(&self.sampler_samples(), &entry.id),
        });
        run.observed.insert("resources".into(), record.clone());
        self.soak.insert("launch_cycles".into(), record);
        Ok(())
    }

    /// `stream-hold`: one session held `hold_s`, the HUD summoned and put away every
    /// `hud_every_s`; after `warmup_s`, the in-app split (each thread group's CPU, GPU time,
    /// timer wakeups) across the hold, and a `sample` of the app for `sample_s` seconds when the
    /// system lets the runner take one. Ends the session, back on the library.
    pub(super) fn stream_hold(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let hold = Duration::from_secs_f64(entry.number("hold_s", 600.0));
        let hud_every = Duration::from_secs_f64(entry.number("hud_every_s", 120.0));
        let warmup = Duration::from_secs_f64(entry.number("warmup_s", 10.0));
        let sample_s = entry.whole("sample_s", 3);
        let step_timeout = Duration::from_secs_f64(entry.number("step_timeout_s", 60.0));
        let (app_id, _) = self.launchable(run, entry.text("app").unwrap_or("first"))?;
        self.set_phase(&format!("{}:start", entry.id));
        self.act(run, json!({"kind": "play", "app_id": app_id}))?;
        let playing = self.wait_playing(run, step_timeout)?;
        run.criterion(
            "playing",
            Some(playing),
            json!(playing),
            json!("playing within the step timeout"),
        );
        if !playing {
            let _ = self.back_to_library(run);
            return Ok(());
        }
        let _ = self.sit(run, warmup);
        self.set_phase(&entry.id);
        let before = self.in_app(run, true);
        let started = Instant::now();
        let mut huds = 0;
        let mut next_hud = started + hud_every;
        while started.elapsed() < hold {
            let left = hold.saturating_sub(started.elapsed());
            let until_hud = next_hud.saturating_duration_since(Instant::now());
            if until_hud < left {
                let _ = self.sit(run, until_hud);
                // Summon the bar, leave it a moment, put it away (Escape steps it back to rest).
                if self.act(run, json!({"kind": "hud"})).is_ok() {
                    huds += 1;
                    let _ = self.sit(run, Duration::from_secs(3));
                    let _ = self.act(run, json!({"kind": "escape"}));
                    let _ = self.sit(run, Duration::from_secs(1));
                    let _ = self.act(run, json!({"kind": "escape"}));
                }
                next_hud += hud_every;
            } else {
                let _ = self.sit(run, left);
            }
        }
        let sample = if sample_s > 0 {
            self.sample_app(run, sample_s)
        } else {
            Value::Null
        };
        let wall_ms = started.elapsed().as_secs_f64() * 1000.0;
        let after = self.in_app(run, true);
        let state = self.sample(run)?;
        run.criterion(
            "held_playing",
            Some(state["phase"] == json!("playing")),
            state["phase"].clone(),
            json!("playing at the end of the hold"),
        );
        self.set_phase(&format!("{}:end", entry.id));
        let back = self.back_to_library(run)?;
        run.criterion(
            "back_to_library",
            Some(back),
            json!(back),
            json!("the library after End session"),
        );
        let split = match (&before, &after) {
            (Some(before), Some(after)) => json!({
                "threads": resources::thread_split(before, after, wall_ms),
                "in_app": resources::in_app_rates(before, after, wall_ms),
            }),
            _ => Value::Null,
        };
        let record = json!({
            "summary": resources::summary(&self.sampler_samples(), &entry.id),
            "hud_summons": huds,
            "split": split,
            "sample": sample,
            "engine": if self.args.mode == Mode::Offline { "fake-engine (no decode: the lab run measures GStreamer and VideoToolbox)" } else { "gstreamer" },
        });
        run.observed.insert("resources".into(), record.clone());
        self.soak.insert("stream_hold".into(), record);
        Ok(())
    }

    /// `sample <pid> <seconds>` into the scenario's `sample.txt`, and the heaviest frames by
    /// thread from its call graph's top lines. Refused (no task port for this signing) is a note.
    fn sample_app(&mut self, run: &mut Run, seconds: u64) -> Value {
        let Some(pid) = self.args.app_pid else {
            return json!({"taken": false, "why": "no app pid"});
        };
        let path = run.dir.join("sample.txt");
        let output = std::process::Command::new("/usr/bin/sample")
            .arg(pid.to_string())
            .arg(seconds.to_string())
            .arg("-mayDie")
            .arg("-file")
            .arg(&path)
            .output();
        match output {
            Ok(output) if output.status.success() && path.exists() => {
                json!({"taken": true, "seconds": seconds, "file": "sample.txt"})
            }
            Ok(output) => {
                let why = String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .last()
                    .unwrap_or("")
                    .to_owned();
                run.notes.push(format!("sample refused: {why}"));
                json!({"taken": false, "why": why})
            }
            Err(error) => json!({"taken": false, "why": error.to_string()}),
        }
    }

    /// `resource-budget`: the run's resource record so far against the budgets. Judged only where
    /// the run measured (no `launch-cycles`, no judgement of growth); a budget with no parameter
    /// is reported, not judged, except the defaults below. Put it last.
    pub(super) fn resource_budget(&mut self, entry: &Entry, run: &mut Run) -> Result<(), String> {
        let growth_budget = entry.number("max_growth_mb", 24.0);
        let column = |records: &Value, key: &str, stat: &str| -> Vec<f64> {
            records
                .as_array()
                .map(|list| {
                    list.iter()
                        .filter_map(|r| r["summary"][key][stat].as_f64())
                        .collect()
                })
                .unwrap_or_default()
        };
        let worst = |values: &[f64]| {
            values
                .iter()
                .copied()
                .fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v))))
        };
        // Footprint growth across the launch cycles, end to end.
        let cycles = &self.soak["launch_cycles"];
        let growth = cycles["footprint_growth_mb"].as_f64();
        run.criterion(
            "footprint_growth",
            growth.map(|g| g < growth_budget),
            json!({
                "mb": growth,
                "mb_per_cycle": cycles["footprint_growth_mb_per_cycle"],
            }),
            json!(format!(
                "< {growth_budget} MB in all past the warm-up (median of the last three cycles less the first three)"
            )),
        );
        for (place, cpu_key, wake_key, cpu_default, wake_default) in [
            (
                "home",
                "idle_cpu_pct",
                "idle_wakeups_per_s",
                Some(1.0),
                None,
            ),
            (
                "minimized",
                "minimized_cpu_pct",
                "minimized_wakeups_per_s",
                Some(0.5),
                None,
            ),
            (
                "background",
                "background_cpu_pct",
                "background_wakeups_per_s",
                None,
                None,
            ),
            ("library", "idle_cpu_pct", "idle_wakeups_per_s", None, None),
        ] {
            let records = self
                .soak
                .get(&format!("idle_{place}"))
                .cloned()
                .unwrap_or(Value::Null);
            if records.is_null() {
                continue;
            }
            let cpu = worst(&column(&records, "cpu_pct", "p95"));
            let cpu_max = worst(&column(&records, "cpu_pct", "max"));
            let wakeups = worst(&column(&records, "wakeups_per_s", "p95"));
            let wakeups_max = worst(&column(&records, "wakeups_per_s", "max"));
            let cpu_budget = entry
                .params
                .get(cpu_key)
                .and_then(Value::as_f64)
                .or(cpu_default);
            let wake_budget = entry
                .params
                .get(wake_key)
                .and_then(Value::as_f64)
                .or(wake_default);
            run.criterion(
                &format!("idle_{place}_cpu"),
                cpu_budget.zip(cpu).map(|(budget, cpu)| cpu < budget),
                json!({"p95": cpu, "max": cpu_max}),
                json!(cpu_budget.map(|b| format!(
                    "p95 CPU < {b} % in every {place} idle phase (max reported)"
                ))),
            );
            run.criterion(
                &format!("idle_{place}_wakeups"),
                wake_budget
                    .zip(wakeups)
                    .map(|(budget, wakeups)| wakeups < budget),
                json!({"p95": wakeups, "max": wakeups_max}),
                json!(wake_budget.map(|b| format!(
                    "p95 wakeups < {b}/s in every {place} idle phase (max reported)"
                ))),
            );
        }
        if entry.flag("leaks", false) {
            let leaks = self.leaks(run);
            run.observed.insert("leaks".into(), leaks);
        }
        run.observed
            .insert("soak".into(), Value::Object(self.soak.clone()));
        Ok(())
    }

    /// `leaks <pid>` (it suspends the app while it scans its heap) into the scenario's
    /// `leaks.txt`: the count and bytes it reports, not judged. Refused (no task port for this
    /// signing) is a note.
    fn leaks(&mut self, run: &mut Run) -> Value {
        let Some(pid) = self.args.app_pid else {
            return json!({"ran": false, "why": "no app pid"});
        };
        let started = Instant::now();
        let output = std::process::Command::new("/usr/bin/leaks")
            .arg(pid.to_string())
            .output();
        let output = match output {
            Ok(output) => output,
            Err(error) => return json!({"ran": false, "why": error.to_string()}),
        };
        let text = String::from_utf8_lossy(&output.stdout).into_owned();
        let _ = fs::write(run.dir.join("leaks.txt"), &text);
        // "Process 1234: 5 leaks for 640 total leaked bytes."
        let summary = text
            .lines()
            .find(|line| line.contains(" leaks for ") && line.contains("total leaked bytes"))
            .map(str::to_owned);
        let number = |after: &str| -> Option<u64> {
            let line = summary.as_deref()?;
            let (head, _) = line.split_once(after)?;
            head.rsplit(|c: char| !c.is_ascii_digit())
                .find(|part| !part.is_empty())?
                .parse()
                .ok()
        };
        match &summary {
            Some(line) => json!({
                "ran": true,
                "summary": line.trim(),
                "leaks": number(" leaks for "),
                "leaked_bytes": number(" total leaked bytes"),
                "took_ms": started.elapsed().as_millis() as u64,
                "file": "leaks.txt",
            }),
            None => {
                let why = String::from_utf8_lossy(&output.stderr)
                    .lines()
                    .last()
                    .unwrap_or("no summary line")
                    .to_owned();
                run.notes.push(format!("leaks did not run: {why}"));
                json!({"ran": false, "why": why})
            }
        }
    }

    pub(super) fn sampler_samples(&self) -> Vec<Value> {
        self.sampler
            .as_ref()
            .map(resources::Sampler::samples)
            .unwrap_or_default()
    }

    /// `resources.json` at the stage's root: every sample, the boundaries, each phase's summary,
    /// what sampling cost (outside and in-app). Written once the plan has run.
    pub(super) fn write_resources(&mut self) {
        let Some(sampler) = self.sampler.as_mut() else {
            return;
        };
        sampler.stop();
        let samples = sampler.samples();
        let mut phases: Vec<String> = Vec::new();
        for sample in &samples {
            if let Some(phase) = sample["phase"].as_str() {
                if !phases.iter().any(|p| p == phase) {
                    phases.push(phase.to_owned());
                }
            }
        }
        let summaries: Map<String, Value> = phases
            .iter()
            .map(|phase| (phase.clone(), resources::summary(&samples, phase)))
            .collect();
        let mut costs = self.pilot_costs.clone();
        costs.sort_by(f64::total_cmp);
        let file = json!({
            "format": 1,
            "pid_source": "the app the supervisor started",
            "sampler": sampler.cost(),
            "pilot_resources": {
                "requests": costs.len(),
                "cost_us": {
                    "p50": resources::percentile(&costs, 0.5),
                    "max": costs.last(),
                },
                "where": "the app's main thread, at scenario edges only; draws nothing",
            },
            "phases": summaries,
            "boundaries": self.boundaries,
            "samples": samples,
            "units": {
                "footprint_mb": "phys_footprint (the TASK_VM_INFO ledger, via proc_pid_rusage), MiB",
                "cpu_pct": "user + system time over wall time, % of one core",
                "wakeups_per_s": "package-idle + interrupt wakeups a second",
                "energy_mw": "the kernel's energy estimate (ri_energy_nj) a second, mW",
            },
        });
        if let Err(error) = write_json(&self.args.stage.join("resources.json"), &file) {
            say!("resources.json: {error}");
        }
    }
}
