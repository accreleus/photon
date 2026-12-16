//! Plans: `{"name", "mode"?, "scenarios": [{"scenario", "params"?}]}`, the shape of quasar's
//! `scripts/validate/stream/plans/*.json` plus an optional `mode` (`offline` or `lab`).
//!
//! Strict, as quasar's runner is: an unknown top-level key is a usage error; an unknown scenario,
//! an unknown parameter or a parameter of the wrong type is that entry's `error`, decided before
//! anything is launched, and the run goes on with the rest.

use serde_json::{Map, Value};

/// Where a plan runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `fake-quasar` and the fake engine, on this Mac.
    Offline,
    /// A real Quasar stack named by `PHOTON_E2E_*`.
    Lab,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Offline => "offline",
            Mode::Lab => "lab",
        }
    }
}

/// The scenario kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    SignIn,
    Home,
    Library,
    LibraryBrowse,
    GamePage,
    LaunchOptions,
    LaunchMatrix,
    Artwork,
    LaunchHold,
    LaunchFailure,
    Loader,
    Hud,
    ContinuePlaying,
    Lifecycle,
    Account,
    AccountFailures,
    Audio,
    AudioFailures,
    Macos,
    Minimize,
    Couch,
    Bench,
    Telemetry,
    CataloguePerf,
    ActLatency,
    Stop,
    Idle,
    LaunchCycles,
    StreamHold,
    ResourceBudget,
}

impl Kind {
    pub const ALL: [(Kind, &'static str); 30] = [
        (Kind::SignIn, "sign-in"),
        (Kind::Home, "home"),
        (Kind::Library, "library"),
        (Kind::LibraryBrowse, "library-browse"),
        (Kind::GamePage, "game-page"),
        (Kind::LaunchOptions, "launch-options"),
        (Kind::LaunchMatrix, "launch-matrix"),
        (Kind::Artwork, "artwork"),
        (Kind::LaunchHold, "launch-hold"),
        (Kind::LaunchFailure, "launch-failure"),
        (Kind::Loader, "loader"),
        (Kind::Hud, "hud"),
        (Kind::ContinuePlaying, "continue-playing"),
        (Kind::Lifecycle, "lifecycle"),
        (Kind::Account, "account"),
        (Kind::AccountFailures, "account-failures"),
        (Kind::Audio, "audio"),
        (Kind::AudioFailures, "audio-failures"),
        (Kind::Macos, "macos"),
        (Kind::Minimize, "minimize"),
        (Kind::Couch, "couch"),
        (Kind::Bench, "bench"),
        (Kind::Telemetry, "telemetry"),
        (Kind::CataloguePerf, "catalogue-perf"),
        (Kind::ActLatency, "act-latency"),
        (Kind::Stop, "stop"),
        (Kind::Idle, "idle"),
        (Kind::LaunchCycles, "launch-cycles"),
        (Kind::StreamHold, "stream-hold"),
        (Kind::ResourceBudget, "resource-budget"),
    ];

    pub fn name(self) -> &'static str {
        Kind::ALL
            .iter()
            .find(|(kind, _)| *kind == self)
            .map(|(_, name)| *name)
            .unwrap_or("?")
    }

    fn parse(name: &str) -> Option<Kind> {
        Kind::ALL
            .iter()
            .find(|(_, known)| *known == name)
            .map(|(kind, _)| *kind)
    }

    /// The parameters this kind takes, each with the type it must have.
    fn params(self) -> &'static [(&'static str, Type)] {
        use Type::*;
        match self {
            Kind::SignIn => &[("via", Via), ("timeout_s", Positive(MAX_WAIT_S))],
            Kind::Home => &[
                ("expect_hero", Text),
                ("expect_highlights", Text),
                ("expect_recent", Text),
                ("expect_favourites", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::Library => &[
                ("min_apps", Whole(100_000)),
                ("timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::LibraryBrowse => &[
                ("search", Text),
                ("expect_search", Text),
                ("palette", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::GamePage => &[
                ("app", Text),
                ("expect_related", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::LaunchOptions => &[
                ("app", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::LaunchMatrix => &[
                ("app", Text),
                ("hold_s", Positive(MAX_HOLD_S)),
                ("frames_at_least", Whole(1_000_000)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::Artwork => &[
                ("settle_s", Positive(MAX_WAIT_S)),
                ("hit_budget_ms", Positive(60_000.0)),
            ],
            Kind::LaunchHold => &[
                ("app", Text),
                ("hold_s", Positive(MAX_HOLD_S)),
                ("screenshot_every_s", Positive(MAX_HOLD_S)),
                ("frames_at_least", Whole(1_000_000)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
                ("verdict", Flag),
                ("fake_launch", Text),
                ("codec", Text),
                ("capture_stream_mb", Whole(1024)),
                ("expect_fallback", Flag),
            ],
            Kind::LaunchFailure => &[
                ("scenario", Text),
                ("expect", Expect),
                ("app", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("fail_after_ms", Whole(600_000)),
                ("retry_after_secs", Whole(3600)),
            ],
            Kind::Loader => &[
                ("case", LoaderCase),
                ("app", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("fail_after_ms", Whole(600_000)),
                ("retry_after_secs", Whole(3600)),
                ("step_ms", Whole(60_000)),
            ],
            Kind::Hud => &[
                ("app", Text),
                ("summon_budget_ms", Positive(60_000.0)),
                ("summon_fail_ms", Positive(60_000.0)),
                ("swap_timeout_s", Positive(MAX_WAIT_S)),
                ("signal_levels", Flag),
            ],
            Kind::ContinuePlaying => &[
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::Lifecycle => &[
                ("case", LifecycleCase),
                ("app", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("fail_after_ms", Whole(600_000)),
                ("rejoin_after_ms", Whole(600_000)),
            ],
            Kind::Account => &[("timeout_s", Positive(MAX_WAIT_S))],
            Kind::AccountFailures => &[("case", AccountCase), ("timeout_s", Positive(MAX_WAIT_S))],
            Kind::Audio => &[("timeout_s", Positive(MAX_WAIT_S))],
            Kind::AudioFailures => &[("case", AudioCase), ("timeout_s", Positive(MAX_WAIT_S))],
            Kind::Macos => &[("app", Text), ("timeout_s", Positive(MAX_WAIT_S))],
            Kind::Minimize => &[("app", Text), ("timeout_s", Positive(MAX_WAIT_S))],
            Kind::Couch => &[("search", Text), ("timeout_s", Positive(MAX_WAIT_S))],
            Kind::Bench => &[
                ("app", Text),
                ("warmup_s", Positive(MAX_WAIT_S)),
                ("hold_s", Positive(MAX_HOLD_S)),
                ("presses", Whole(1_000)),
                ("press_every_ms", Whole(60_000)),
                ("keycode", Whole(127)),
                ("min_decoded", Whole(1_000_000)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::Telemetry => &[
                ("min_posts", Whole(10_000)),
                ("cadence_s", Positive(MAX_WAIT_S)),
                ("tolerance_s", Positive(MAX_WAIT_S)),
            ],
            Kind::CataloguePerf => &[
                ("apps", Whole(5_000)),
                ("seed", Whole(4_294_967_295)),
                ("stride", Whole(100)),
                ("step_ms", Whole(10_000)),
                ("search", Text),
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("scroll", Flag),
                ("walk", Flag),
            ],
            Kind::ActLatency => &[
                ("budget_refreshes", Positive(100.0)),
                ("min_acts", Whole(100_000)),
                (
                    "high_load_per_cpu",
                    Range(crate::timings::MIN_HIGH_LOAD_PER_CPU, 100.0),
                ),
            ],
            Kind::Stop => &[
                ("timeout_s", Positive(MAX_WAIT_S)),
                ("verdict", Flag),
                ("back_to", Text),
            ],
            Kind::Idle => &[
                ("where", IdleWhere),
                ("hold_s", Positive(MAX_HOLD_S)),
                ("settle_s", Positive(MAX_WAIT_S)),
                ("quiet", Flag),
                ("sample_s", Whole(30)),
                ("timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::LaunchCycles => &[
                ("app", Text),
                ("cycles", Whole(500)),
                ("hold_s", Positive(MAX_HOLD_S)),
                ("settle_s", Positive(MAX_WAIT_S)),
                ("warmup_cycles", Whole(100)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::StreamHold => &[
                ("app", Text),
                ("hold_s", Positive(MAX_HOLD_S)),
                ("hud_every_s", Positive(MAX_HOLD_S)),
                ("warmup_s", Positive(MAX_WAIT_S)),
                ("sample_s", Whole(30)),
                ("step_timeout_s", Positive(MAX_WAIT_S)),
            ],
            Kind::ResourceBudget => &[
                ("max_growth_mb", Positive(10_000.0)),
                ("idle_cpu_pct", Positive(100.0)),
                ("idle_wakeups_per_s", Positive(100_000.0)),
                ("minimized_cpu_pct", Positive(100.0)),
                ("minimized_wakeups_per_s", Positive(100_000.0)),
                ("background_cpu_pct", Positive(100.0)),
                ("background_wakeups_per_s", Positive(100_000.0)),
                ("leaks", Flag),
            ],
        }
    }
}

/// The longest hold a plan may ask for: an hour (a soak is its own tool).
pub const MAX_HOLD_S: f64 = 3600.0;
/// The longest wait a plan may ask for.
pub const MAX_WAIT_S: f64 = 600.0;

#[derive(Debug, Clone, Copy)]
enum Type {
    Text,
    /// More than 0, at most this.
    Positive(f64),
    /// At least `min`, at most `max`.
    Range(f64, f64),
    /// A whole number, at most this.
    Whole(u64),
    Flag,
    Via,
    Expect,
    LoaderCase,
    LifecycleCase,
    AccountCase,
    AudioCase,
    IdleWhere,
}

/// Where the `idle` scenario leaves the app (PF-1).
pub const IDLE_WHERE: [&str; 4] = ["home", "library", "minimized", "background"];

/// The cases the `loader` scenario runs.
pub const LOADER_CASES: [&str; 4] = ["stall", "capacity", "failure", "cancel"];

/// The cases the `lifecycle` scenario runs (U9).
pub const LIFECYCLE_CASES: [&str; 4] = ["takeover", "host_lost", "rejoin", "rejoin_expired"];

/// The cases the `account-failures` scenario runs (U10).
pub const ACCOUNT_CASES: [&str; 2] = ["wrong_password", "save_rolled_back"];

/// The cases the `audio-failures` scenario runs (U12).
pub const AUDIO_CASES: [&str; 2] = ["denied", "device_removed"];

/// The keys `launch-failure`'s `expect` takes.
pub const EXPECT_KEYS: [&str; 6] = [
    "problem",
    "launch_refusal",
    "retryable",
    "phase",
    "played_first",
    "launches_at_least",
];

fn check(name: &str, value: &Value, kind: Type) -> Result<(), String> {
    let ok = match kind {
        Type::Text => value.as_str().is_some_and(|text| !text.is_empty()),
        Type::Positive(max) => value.as_f64().is_some_and(|n| n > 0.0 && n <= max),
        Type::Range(min, max) => value.as_f64().is_some_and(|n| n >= min && n <= max),
        Type::Whole(max) => value.as_u64().is_some_and(|n| n <= max),
        Type::Flag => value.is_boolean(),
        Type::Via => matches!(value.as_str(), Some("dev" | "form")),
        Type::LoaderCase => value
            .as_str()
            .is_some_and(|case| LOADER_CASES.contains(&case)),
        Type::LifecycleCase => value
            .as_str()
            .is_some_and(|case| LIFECYCLE_CASES.contains(&case)),
        Type::AccountCase => value
            .as_str()
            .is_some_and(|case| ACCOUNT_CASES.contains(&case)),
        Type::AudioCase => value
            .as_str()
            .is_some_and(|case| AUDIO_CASES.contains(&case)),
        Type::IdleWhere => value
            .as_str()
            .is_some_and(|place| IDLE_WHERE.contains(&place)),
        Type::Expect => match value.as_object() {
            Some(expect) => {
                if let Some(key) = expect
                    .keys()
                    .find(|key| !EXPECT_KEYS.contains(&key.as_str()))
                {
                    return Err(format!(
                        "expect.{key} is not a key expect takes ({})",
                        EXPECT_KEYS.join(", ")
                    ));
                }
                true
            }
            None => false,
        },
    };
    if ok {
        Ok(())
    } else {
        let what = match kind {
            Type::Text => "a non-empty string",
            Type::Positive(max) => {
                return Err(format!("{name} must be a positive number, at most {max}"))
            }
            Type::Range(min, max) => {
                return Err(format!("{name} must be a number between {min} and {max}"))
            }
            Type::Whole(max) => {
                return Err(format!("{name} must be a whole number, at most {max}"))
            }
            Type::Flag => "true or false",
            Type::Via => "\"dev\" or \"form\"",
            Type::Expect => "an object",
            Type::LoaderCase => "one of stall, capacity, failure, cancel",
            Type::LifecycleCase => "one of takeover, host_lost, rejoin, rejoin_expired",
            Type::AccountCase => "one of wrong_password, save_rolled_back",
            Type::AudioCase => "one of denied, device_removed",
            Type::IdleWhere => "one of home, library, minimized, background",
        };
        Err(format!("{name} must be {what}"))
    }
}

/// One plan entry as it will run.
#[derive(Debug, Clone)]
pub struct Entry {
    /// The scenario's directory in the bundle: `NN-<scenario>`.
    pub id: String,
    /// The name as the plan spelt it.
    pub scenario: String,
    pub params: Map<String, Value>,
    /// The kind, or why this entry cannot run (it is that scenario's `error`).
    pub kind: Result<Kind, String>,
}

impl Entry {
    pub fn text(&self, key: &str) -> Option<&str> {
        self.params.get(key).and_then(Value::as_str)
    }

    pub fn number(&self, key: &str, default: f64) -> f64 {
        self.params
            .get(key)
            .and_then(Value::as_f64)
            .unwrap_or(default)
    }

    pub fn whole(&self, key: &str, default: u64) -> u64 {
        self.params
            .get(key)
            .and_then(Value::as_u64)
            .unwrap_or(default)
    }

    pub fn flag(&self, key: &str, default: bool) -> bool {
        self.params
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub name: String,
    pub mode: Option<Mode>,
    pub entries: Vec<Entry>,
}

impl Plan {
    /// The plan as the manifest records it: each entry with its id.
    pub fn as_run(&self) -> Value {
        serde_json::json!({
            "name": self.name,
            "mode": self.mode.map(Mode::name),
            "scenarios": self.entries.iter().map(|entry| serde_json::json!({
                "id": entry.id,
                "scenario": entry.scenario,
                "params": entry.params,
            })).collect::<Vec<_>>(),
        })
    }

    /// How the app should sign in: the first `sign-in` entry's `via`, when it names one.
    pub fn sign_in_via(&self) -> Option<&str> {
        self.entries
            .iter()
            .find(|entry| entry.kind == Ok(Kind::SignIn))
            .and_then(|entry| entry.text("via"))
    }

    /// Whether the app must find a session left running at its cold start (an offline plan with a
    /// `continue-playing` entry, U9): the supervisor has the fake add one before it starts the app.
    pub fn seeds_live_session(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.kind == Ok(Kind::ContinuePlaying))
    }

    /// The catalogue fake-quasar serves (offline): the first `catalogue-perf` entry's `apps`
    /// (default 500) and `seed` (default 1). `None`: the fixtures' library.
    pub fn catalogue(&self) -> Option<(usize, u64)> {
        self.entries
            .iter()
            .find(|entry| entry.kind == Ok(Kind::CataloguePerf))
            .map(|entry| (entry.whole("apps", 500) as usize, entry.whole("seed", 1)))
    }

    /// The largest `capture_stream_mb` any `launch-hold` asks for: the app then writes each H.265
    /// session's elementary stream, up to that many megabytes, under the run's `stream-capture/`.
    pub fn stream_capture_mb(&self) -> Option<u64> {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.kind, Ok(Kind::LaunchHold)))
            .map(|entry| entry.whole("capture_stream_mb", 0))
            .filter(|mb| *mb > 0)
            .max()
    }

    /// A generous bound on how long the plan can take, for the supervisor's budget.
    pub fn budget_s(&self) -> f64 {
        self.entries
            .iter()
            .map(|entry| {
                let base = 120.0;
                match entry.kind {
                    Ok(Kind::LaunchHold) => {
                        base + entry.number("hold_s", 60.0)
                            + 3.0 * entry.number("step_timeout_s", 60.0)
                    }
                    // Every combination a menu can offer (a few dozen at most), each launched,
                    // held and ended.
                    Ok(Kind::LaunchMatrix) => {
                        base + 48.0
                            * (entry.number("hold_s", 10.0)
                                + 2.0 * entry.number("step_timeout_s", 60.0))
                    }
                    Ok(Kind::LaunchOptions) => base + 2.0 * entry.number("step_timeout_s", 30.0),
                    Ok(Kind::Bench) => {
                        base + entry.number("warmup_s", 2.0)
                            + entry.number("hold_s", 5.0)
                            + entry.whole("presses", 5) as f64
                                * entry.whole("press_every_ms", 700) as f64
                                / 1000.0
                            + entry.number("step_timeout_s", 60.0)
                    }
                    // Up to 5000 tiles walked a step at a time, and three settles.
                    Ok(Kind::CataloguePerf) => {
                        base + 3.0 * entry.number("timeout_s", 60.0)
                            + entry.whole("apps", 500) as f64
                                / entry.whole("stride", 6).max(1) as f64
                                * (entry.whole("step_ms", 100) as f64 / 1000.0 + 0.1)
                    }
                    Ok(Kind::Idle) => {
                        base + entry.number("hold_s", 60.0)
                            + entry.number("settle_s", 10.0)
                            + entry.number("timeout_s", 30.0)
                    }
                    Ok(Kind::LaunchCycles) => {
                        base + entry.whole("cycles", 20) as f64
                            * (entry.number("hold_s", 20.0) + entry.number("settle_s", 3.0) + 30.0)
                    }
                    Ok(Kind::StreamHold) => {
                        base + entry.number("hold_s", 600.0)
                            + entry.number("warmup_s", 10.0)
                            + entry.whole("sample_s", 3) as f64
                            + 2.0 * entry.number("step_timeout_s", 60.0)
                    }
                    Ok(_) => base + entry.number("timeout_s", 30.0),
                    Err(_) => 0.0,
                }
            })
            .sum()
    }
}

/// Read a plan. `Err` is a usage error (the file is not a plan at all).
pub fn parse(text: &str) -> Result<Plan, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| format!("not JSON: {error}"))?;
    let Value::Object(top) = value else {
        return Err("a plan is a JSON object".into());
    };
    if let Some(key) = top
        .keys()
        .find(|key| !["name", "mode", "scenarios"].contains(&key.as_str()))
    {
        return Err(format!(
            "unknown plan key \"{key}\" (name, mode, scenarios)"
        ));
    }
    let name = top
        .get("name")
        .and_then(Value::as_str)
        .filter(|name| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
        })
        .ok_or("the plan needs a name (letters, digits, _ . -)")?
        .to_owned();
    let mode = match top.get("mode") {
        None => None,
        Some(Value::String(mode)) if mode == "offline" => Some(Mode::Offline),
        Some(Value::String(mode)) if mode == "lab" => Some(Mode::Lab),
        Some(_) => return Err("mode must be \"offline\" or \"lab\"".into()),
    };
    let scenarios = top
        .get("scenarios")
        .and_then(Value::as_array)
        .filter(|list| !list.is_empty())
        .ok_or("the plan needs a non-empty scenarios list")?;
    let entries = scenarios
        .iter()
        .enumerate()
        .map(|(index, entry)| entry_of(index, entry))
        .collect();
    Ok(Plan {
        name,
        mode,
        entries,
    })
}

fn entry_of(index: usize, value: &Value) -> Entry {
    let scenario = value
        .get("scenario")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let safe: String = scenario
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    let id = format!(
        "{:02}-{}",
        index + 1,
        if safe.is_empty() { "unnamed" } else { &safe }
    );
    let params = value
        .get("params")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let kind = (|| {
        let Some(object) = value.as_object() else {
            return Err("an entry is an object".to_owned());
        };
        if let Some(key) = object
            .keys()
            .find(|key| !["scenario", "params"].contains(&key.as_str()))
        {
            return Err(format!("unknown entry key \"{key}\" (scenario, params)"));
        }
        if let Some(params) = object.get("params") {
            if !params.is_object() && !params.is_null() {
                return Err("params must be an object".into());
            }
        }
        let kind = Kind::parse(&scenario).ok_or_else(|| {
            format!(
                "unknown scenario \"{scenario}\" ({})",
                Kind::ALL.map(|(_, name)| name).join(", ")
            )
        })?;
        let known = kind.params();
        for (key, value) in &params {
            let Some((_, kind)) = known.iter().find(|(name, _)| name == key) else {
                return Err(format!(
                    "{scenario} takes no parameter \"{key}\" ({})",
                    known
                        .iter()
                        .map(|(name, _)| *name)
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            };
            check(key, value, *kind)?;
        }
        if kind == Kind::LaunchFailure && !params.contains_key("scenario") {
            return Err("launch-failure needs params.scenario (a fake-quasar scenario)".into());
        }
        if kind == Kind::Loader && !params.contains_key("case") {
            return Err(format!(
                "loader needs params.case ({})",
                LOADER_CASES.join(", ")
            ));
        }
        if kind == Kind::AudioFailures && !params.contains_key("case") {
            return Err(format!(
                "audio-failures needs params.case ({})",
                AUDIO_CASES.join(", ")
            ));
        }
        if kind == Kind::AccountFailures && !params.contains_key("case") {
            return Err(format!(
                "account-failures needs params.case ({})",
                ACCOUNT_CASES.join(", ")
            ));
        }
        Ok(kind)
    })();
    Entry {
        id,
        scenario,
        params,
        kind,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_parses_with_ids_and_kinds() {
        let plan = parse(
            r#"{"name": "smoke-offline", "mode": "offline", "scenarios": [
                {"scenario": "sign-in", "params": {"via": "dev"}},
                {"scenario": "library"},
                {"scenario": "launch-hold", "params": {"app": "first", "hold_s": 10}},
                {"scenario": "stop"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(plan.name, "smoke-offline");
        assert_eq!(plan.mode, Some(Mode::Offline));
        let ids: Vec<&str> = plan.entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(
            ids,
            ["01-sign-in", "02-library", "03-launch-hold", "04-stop"]
        );
        assert!(plan.entries.iter().all(|entry| entry.kind.is_ok()));
        assert_eq!(plan.entries[2].number("hold_s", 60.0), 10.0);
        assert_eq!(plan.sign_in_via(), Some("dev"));
        assert_eq!(plan.as_run()["scenarios"][2]["id"], "03-launch-hold");
    }

    #[test]
    fn every_shipped_plan_parses_with_no_entry_error() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plans");
        let mut seen = 0;
        for file in std::fs::read_dir(&dir).unwrap() {
            let path = file.unwrap().path();
            if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
                continue;
            }
            let plan = parse(&std::fs::read_to_string(&path).unwrap())
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            for entry in &plan.entries {
                assert!(
                    entry.kind.is_ok(),
                    "{} {}: {:?}",
                    path.display(),
                    entry.id,
                    entry.kind
                );
            }
            seen += 1;
        }
        assert!(seen > 0, "no plans in {}", dir.display());
    }

    #[test]
    fn launch_hold_takes_a_codec_to_pick() {
        let plan = parse(
            r#"{"name": "x", "scenarios": [
                {"scenario": "launch-hold", "params": {"codec": "hevc"}},
                {"scenario": "launch-hold", "params": {"codec": ""}}
            ]}"#,
        )
        .unwrap();
        assert!(plan.entries[0].kind.is_ok());
        assert_eq!(plan.entries[0].text("codec"), Some("hevc"));
        assert!(plan.entries[1].kind.is_err(), "an empty codec is refused");
    }

    #[test]
    fn a_stream_capture_is_asked_for_by_launch_hold_only() {
        let plan = parse(
            r#"{"name": "x", "scenarios": [
                {"scenario": "launch-hold", "params": {"codec": "hevc", "capture_stream_mb": 32}},
                {"scenario": "launch-hold", "params": {"codec": "av1", "capture_stream_mb": 8}},
                {"scenario": "stop"}
            ]}"#,
        )
        .unwrap();
        assert_eq!(plan.stream_capture_mb(), Some(32));
        let plan = parse(r#"{"name": "x", "scenarios": [{"scenario": "launch-hold"}]}"#).unwrap();
        assert_eq!(plan.stream_capture_mb(), None);
    }

    #[test]
    fn a_plan_that_is_not_one_is_a_usage_error() {
        for bad in [
            "[]",
            "nope",
            r#"{"scenarios": [{"scenario": "stop"}]}"#,
            r#"{"name": "a b", "scenarios": [{"scenario": "stop"}]}"#,
            r#"{"name": "x", "scenarios": []}"#,
            r#"{"name": "x", "scenarios": [{"scenario": "stop"}], "extra": 1}"#,
            r#"{"name": "x", "mode": "cloud", "scenarios": [{"scenario": "stop"}]}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_bad_entry_is_that_entrys_error_and_the_rest_still_run() {
        let plan = parse(
            r#"{"name": "x", "scenarios": [
                {"scenario": "warp-drive"},
                {"scenario": "launch-hold", "params": {"hold_s": -1}},
                {"scenario": "launch-hold", "params": {"hold": 5}},
                {"scenario": "sign-in", "params": {"via": "magic"}},
                {"scenario": "stop", "extra": true},
                {"scenario": "launch-failure", "params": {"expect": {}}},
                {"scenario": "launch-failure", "params": {"scenario": "host_lost", "expect": {"nope": 1}}},
                {"scenario": "launch-failure", "params": {"scenario": "host_lost", "expect": {"problem": "control"}}},
                {"scenario": "library", "params": {"min_apps": 2.5}},
                {"scenario": "launch-hold", "params": {"hold_s": 1e9}},
                {"scenario": "stop", "params": {"timeout_s": 86400}}
            ]}"#,
        )
        .unwrap();
        let errors: Vec<String> = plan
            .entries
            .iter()
            .map(|entry| entry.kind.clone().err().unwrap_or_default())
            .collect();
        assert!(errors[0].contains("unknown scenario"), "{errors:?}");
        assert!(errors[1].contains("hold_s must be a positive number"));
        assert!(errors[2].contains("no parameter \"hold\""));
        assert!(errors[3].contains("via"));
        assert!(errors[4].contains("unknown entry key"));
        assert!(errors[5].contains("needs params.scenario"));
        assert!(errors[6].contains("expect.nope"));
        assert_eq!(errors[7], "");
        assert!(errors[8].contains("min_apps must be a whole number"));
        assert!(
            errors[9].contains("hold_s must be a positive number, at most 3600"),
            "{errors:?}"
        );
        assert!(errors[10].contains("timeout_s must be a positive number, at most 600"));
        assert_eq!(plan.entries[0].id, "01-warp-drive");
    }

    #[test]
    fn the_account_scenarios_parse_and_check_their_case() {
        let plan = parse(
            r#"{"name": "x", "scenarios": [
                {"scenario": "account"},
                {"scenario": "account", "params": {"timeout_s": 30}},
                {"scenario": "account-failures", "params": {"case": "wrong_password"}},
                {"scenario": "account-failures", "params": {"case": "save_rolled_back", "timeout_s": 15}},
                {"scenario": "account-failures"},
                {"scenario": "account-failures", "params": {"case": "forgot_password"}},
                {"scenario": "account", "params": {"case": "wrong_password"}}
            ]}"#,
        )
        .unwrap();
        let kinds: Vec<_> = plan
            .entries
            .iter()
            .map(|entry| entry.kind.clone())
            .collect();
        assert_eq!(kinds[0], Ok(Kind::Account));
        assert_eq!(kinds[1], Ok(Kind::Account));
        assert_eq!(kinds[2], Ok(Kind::AccountFailures));
        assert_eq!(kinds[3], Ok(Kind::AccountFailures));
        assert!(kinds[4].clone().unwrap_err().contains("needs params.case"));
        assert!(kinds[5]
            .clone()
            .unwrap_err()
            .contains("one of wrong_password, save_rolled_back"));
        assert!(kinds[6]
            .clone()
            .unwrap_err()
            .contains("no parameter \"case\""));
        assert_eq!(plan.entries[3].text("case"), Some("save_rolled_back"));
        assert_eq!(Kind::AccountFailures.name(), "account-failures");
    }

    #[test]
    fn the_resource_scenarios_parse_and_check_their_params() {
        let plan = parse(
            r#"{"name": "x", "scenarios": [
                {"scenario": "idle", "params": {"where": "minimized", "hold_s": 180}},
                {"scenario": "idle", "params": {"where": "attic"}},
                {"scenario": "launch-cycles", "params": {"cycles": 20, "hold_s": 20}},
                {"scenario": "stream-hold", "params": {"hold_s": 720, "hud_every_s": 120}},
                {"scenario": "resource-budget", "params": {"max_growth_mb": 32, "idle_cpu_pct": 1}},
                {"scenario": "resource-budget", "params": {"idle_cpu_pct": 0}}
            ]}"#,
        )
        .unwrap();
        let kinds: Vec<_> = plan.entries.iter().map(|e| e.kind.clone()).collect();
        assert_eq!(kinds[0], Ok(Kind::Idle));
        assert!(kinds[1]
            .clone()
            .unwrap_err()
            .contains("one of home, library"));
        assert_eq!(kinds[2], Ok(Kind::LaunchCycles));
        assert_eq!(kinds[3], Ok(Kind::StreamHold));
        assert_eq!(kinds[4], Ok(Kind::ResourceBudget));
        assert!(kinds[5].is_err());
        // The budget covers the holds.
        assert!(plan.budget_s() > 180.0 + 20.0 * 20.0 + 720.0);
    }

    #[test]
    fn act_latency_accepts_optional_high_load_threshold() {
        let plan = parse(
            r#"{"name": "x", "scenarios": [
                {"scenario": "act-latency", "params": {"budget_refreshes": 2.4, "min_acts": 30, "high_load_per_cpu": 0.75}},
                {"scenario": "act-latency", "params": {"high_load_per_cpu": 0.5}},
                {"scenario": "act-latency", "params": {"high_load_per_cpu": 0}},
                {"scenario": "act-latency", "params": {"high_load_per_cpu": 0.0001}},
                {"scenario": "act-latency", "params": {"high_load_per_cpu": 0.49}},
                {"scenario": "act-latency", "params": {"high_load_per_cpu": 100.1}}
            ]}"#,
        )
        .unwrap();
        assert_eq!(plan.entries[0].kind, Ok(Kind::ActLatency));
        assert_eq!(plan.entries[0].number("high_load_per_cpu", 1.0), 0.75);
        assert_eq!(plan.entries[1].kind, Ok(Kind::ActLatency));
        assert_eq!(plan.entries[1].number("high_load_per_cpu", 1.0), 0.5);
        for entry in &plan.entries[2..] {
            let err = entry
                .kind
                .clone()
                .expect_err("threshold out of [0.5, 100] must be rejected");
            assert!(
                err.contains("high_load_per_cpu must be a number between 0.5 and 100"),
                "{err}"
            );
        }
    }

    #[test]
    fn the_shipped_plans_parse_cleanly() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("plans");
        let mut seen = 0;
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            let plan = parse(&std::fs::read_to_string(&path).unwrap())
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            for entry in &plan.entries {
                assert!(entry.kind.is_ok(), "{}: {:?}", path.display(), entry.kind);
            }
            assert_eq!(
                path.file_stem().unwrap().to_str().unwrap(),
                plan.name,
                "a plan file is named after its plan"
            );
            seen += 1;
        }
        assert!(seen >= 3);
    }
}
