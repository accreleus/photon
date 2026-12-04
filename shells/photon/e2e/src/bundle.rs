//! The run bundle, format 1, as quasar's `scripts/validate/stream/bundle.mjs` defines it: what a
//! valid one is ([`validate`], the same rules, so the gate needs no quasar checkout), and the
//! scrub every file goes through before the bundle is finished ([`scrub_dir`]).
//!
//! Sample sources here are `app`: quasar-bench's source for a native client. The validator checks
//! `agent` and `browser` sample keys against quasar's metric manifest, which is not in this repo;
//! a photon bundle writes neither, and this port refuses them rather than pass them unchecked.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::scrub;

pub const FORMAT: u64 = 1;
pub const STATUSES: [&str; 4] = ["pass", "fail", "error", "skipped"];
pub const SOURCES: [&str; 5] = ["agent", "browser", "app", "netem", "harness"];
pub const CLOCKS: [&str; 2] = ["client", "host"];

/// Every regular file under `dir`, relative, sorted; an entry that is neither a file nor a
/// directory is an error (a bundle holds no links).
fn walk(dir: &Path, rel: &Path, files: &mut Vec<PathBuf>, errors: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir.join(rel)) else {
        errors.push(format!("{}: cannot be read", rel.display()));
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = rel.join(entry.file_name());
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => walk(dir, &path, files, errors),
            Ok(kind) if kind.is_file() => files.push(path),
            _ => errors.push(format!(
                "{}: is not a regular file (a bundle holds no links)",
                path.display()
            )),
        }
    }
}

fn is_identifier(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

fn is_dir_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// Every way `dir` is not a valid bundle. Empty means valid.
pub fn validate(dir: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let mut files = Vec::new();
    walk(dir, Path::new(""), &mut files, &mut errors);
    if !errors.is_empty() {
        return errors;
    }
    let mut err = |at: &str, what: String| errors.push(format!("{at}: {what}"));
    let read_json = |rel: &str, err: &mut dyn FnMut(&str, String)| -> Option<Map<String, Value>> {
        match fs::read_to_string(dir.join(rel)) {
            Ok(text) => match serde_json::from_str::<Value>(&text) {
                Ok(Value::Object(object)) => Some(object),
                Ok(_) => {
                    err(rel, "not an object".into());
                    None
                }
                Err(error) => {
                    err(rel, format!("not JSON ({error})"));
                    None
                }
            },
            Err(_) => {
                err(rel, "missing".into());
                None
            }
        }
    };
    let read_jsonl =
        |rel: &str, err: &mut dyn FnMut(&str, String)| -> Option<Vec<Map<String, Value>>> {
            let text = fs::read_to_string(dir.join(rel)).ok()?;
            let mut rows = Vec::new();
            for (index, line) in text.split('\n').enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(line) {
                    Ok(Value::Object(object)) => rows.push(object),
                    Ok(_) => err(&format!("{rel}:{}", index + 1), "not an object".into()),
                    Err(_) => err(&format!("{rel}:{}", index + 1), "not JSON".into()),
                }
            }
            Some(rows)
        };

    let manifest = read_json("manifest.json", &mut err);
    let client = read_json("client.json", &mut err);
    let builds = read_json("builds.json", &mut err);
    let network = read_json("network.json", &mut err);

    let mut scenarios: Vec<String> = Vec::new();
    let mut not_recorded: BTreeSet<String> = BTreeSet::new();
    if let Some(manifest) = &manifest {
        if manifest.get("format").and_then(Value::as_u64) != Some(FORMAT) {
            err("manifest.json", format!("format must be {FORMAT}"));
        }
        for key in [
            "suite_run_id",
            "plan",
            "started_at_ms",
            "ended_at_ms",
            "runner",
            "halves",
            "scenarios",
            "not_recorded",
        ] {
            if !manifest.contains_key(key) {
                err("manifest.json", format!("no {key}"));
            }
        }
        match manifest.get("scenarios") {
            Some(Value::Array(list))
                if list
                    .iter()
                    .all(|name| name.as_str().is_some_and(is_dir_name)) =>
            {
                let mut names = BTreeSet::new();
                for name in list.iter().filter_map(Value::as_str) {
                    if !names.insert(name) {
                        err("manifest.json", format!("scenario {name} is listed twice"));
                    }
                    scenarios.push(name.to_owned());
                }
            }
            None => {}
            Some(_) => err(
                "manifest.json",
                "scenarios must be a list of directory names".into(),
            ),
        }
        match manifest.get("not_recorded") {
            Some(Value::Array(list)) => {
                for entry in list {
                    let fact = entry
                        .get("fact")
                        .and_then(Value::as_str)
                        .filter(|f| !f.is_empty());
                    let why = entry
                        .get("why")
                        .and_then(Value::as_str)
                        .filter(|w| !w.is_empty());
                    match (fact, why) {
                        (Some(fact), Some(_)) => {
                            not_recorded.insert(fact.to_owned());
                        }
                        _ => err(
                            "manifest.json",
                            "a not_recorded entry needs fact and why".into(),
                        ),
                    }
                }
            }
            None => {}
            Some(_) => err("manifest.json", "not_recorded must be a list".into()),
        }
        if manifest.contains_key("web_build") {
            err(
                "manifest.json",
                "web_build is set and a native bundle serves no web build".into(),
            );
        }
    }
    if let Some(client) = &client {
        if !matches!(
            client.get("kind").and_then(Value::as_str),
            Some("web" | "native")
        ) {
            err("client.json", "kind must be web or native".into());
        }
    }
    if let Some(builds) = &builds {
        match builds.get("components") {
            Some(Value::Object(components)) => {
                let unknown = builds.get("unknown").and_then(Value::as_object);
                for (name, value) in components {
                    let reason = unknown
                        .and_then(|unknown| unknown.get(name))
                        .is_some_and(|why| !why.is_null() && why != "" && why != false);
                    if value.is_null() && !reason {
                        err(
                            "builds.json",
                            format!("{name} is null with no reason in unknown"),
                        );
                    }
                }
                if components.get("web").is_some_and(|web| !web.is_null()) {
                    err(
                        "builds.json",
                        "web must be null in a native bundle (quasar's rules for it are the web client's)".into(),
                    );
                }
                if let Some(encoder) = components.get("encoder").filter(|e| !e.is_null()) {
                    let ok = encoder.as_object().is_some_and(|e| {
                        !e.is_empty()
                            && e.iter().all(|(k, v)| {
                                ["factory", "codec", "profile", "level"].contains(&k.as_str())
                                    && v.as_str().is_some_and(|s| {
                                        !s.is_empty()
                                            && s.len() <= 64
                                            && s.chars().all(|c| {
                                                c.is_ascii_alphanumeric()
                                                    || matches!(c, '_' | '.' | ':' | '+' | '-')
                                            })
                                    })
                            })
                    });
                    if !ok {
                        err(
                            "builds.json",
                            "encoder must be factory, codec, profile and level, each a plain name"
                                .into(),
                        );
                    }
                }
            }
            _ => err("builds.json", "no components".into()),
        }
    }
    if let Some(network) = &network {
        if !network.contains_key("shaping") {
            err(
                "network.json",
                "no shaping (null when none was applied)".into(),
            );
        }
    }

    for name in &scenarios {
        let at = format!("{name}/scenario.json");
        let Some(sc) = read_json(&at, &mut err) else {
            continue;
        };
        for key in ["id", "params", "sessions"] {
            if !sc.contains_key(key) {
                err(&at, format!("no {key}"));
            }
        }
        if let Some(sessions) = sc.get("sessions") {
            if !sessions
                .as_array()
                .is_some_and(|list| list.iter().all(Value::is_string))
            {
                err(&at, "sessions must be a list of strings".into());
            }
        }
        let status = sc.get("status").and_then(Value::as_str).unwrap_or("");
        if !STATUSES.contains(&status) {
            err(
                &at,
                format!("status must be one of {}", STATUSES.join(", ")),
            );
        }
        let has_reason = sc.get("reason").is_some_and(|reason| {
            !reason.is_null() && reason != "" && reason != false && reason != 0
        });
        if matches!(status, "skipped" | "error") && !has_reason {
            err(&at, format!("status {status} needs a reason"));
        }
        if !sc.contains_key("clock_offset_ms") {
            err(
                &at,
                "no clock_offset_ms (null when the offset was not measured)".into(),
            );
        }
        let criteria = sc.get("criteria").and_then(Value::as_array);
        if criteria.is_none() {
            err(&at, "no criteria".into());
        }
        let criteria = criteria.cloned().unwrap_or_default();
        let mut ids = BTreeSet::new();
        for criterion in &criteria {
            let Some(id) = criterion.get("id") else {
                continue;
            };
            match id.as_str().filter(|id| is_identifier(id, 64)) {
                Some(id) => {
                    if !ids.insert(id.to_owned()) {
                        err(&at, format!("criterion id {id} is not unique"));
                    }
                }
                None => err(
                    &at,
                    format!(
                        "criterion id {id} must be an identifier (letters, digits, _ . -, at most 64)"
                    ),
                ),
            }
        }
        let pass_of = |c: &Value| c.get("pass").cloned();
        if status == "pass"
            && criteria
                .iter()
                .any(|c| pass_of(c) == Some(Value::Bool(false)))
        {
            err(&at, "a pass status with a criterion that failed".into());
        }
        if status == "pass"
            && !criteria
                .iter()
                .any(|c| pass_of(c) == Some(Value::Bool(true)))
        {
            err(&at, "a pass status with no criterion that passed".into());
        }
        for criterion in &criteria {
            let id = criterion.get("id");
            let pass = criterion.get("pass");
            let shaped = id.is_some()
                && criterion.get("observed").is_some()
                && criterion.get("expected").is_some()
                && matches!(pass, Some(Value::Bool(_) | Value::Null));
            let label = id.and_then(Value::as_str).unwrap_or("?");
            let observed = criterion.get("observed").unwrap_or(&Value::Null);
            if !shaped {
                err(
                    &at,
                    format!("criterion {label} needs id, pass (true, false or null), observed and expected"),
                );
            } else if pass == Some(&Value::Null) && !observed.is_null() {
                err(
                    &at,
                    format!("criterion {label} was not judged, so observed must be null"),
                );
            } else if not_recorded.contains(label) && !observed.is_null() {
                err(
                    &at,
                    format!("criterion {label} has a value for a fact the manifest says was not recorded"),
                );
            }
        }

        let timeline = read_jsonl(&format!("{name}/timeline.jsonl"), &mut err);
        if timeline.is_none() && status != "skipped" {
            err(&format!("{name}/timeline.jsonl"), "missing".into());
        }
        for (index, row) in timeline.unwrap_or_default().iter().enumerate() {
            let ok = row.get("ts_unix_ms").is_some_and(Value::is_number)
                && row
                    .get("clock")
                    .and_then(Value::as_str)
                    .is_some_and(|clock| CLOCKS.contains(&clock))
                && row.get("ev").is_some_and(Value::is_string);
            if !ok {
                err(
                    &format!("{name}/timeline.jsonl:{}", index + 1),
                    format!("needs ts_unix_ms, clock ({}) and ev", CLOCKS.join(" or ")),
                );
            }
        }
        let metrics = read_jsonl(&format!("{name}/metrics.jsonl"), &mut err);
        for (index, row) in metrics.unwrap_or_default().iter().enumerate() {
            let where_ = format!("{name}/metrics.jsonl:{}", index + 1);
            let Some(values) = row
                .get("metrics")
                .and_then(Value::as_object)
                .filter(|_| row.get("ts_unix_ms").is_some_and(Value::is_number))
            else {
                err(&where_, "needs ts_unix_ms and metrics".into());
                continue;
            };
            let source = row.get("source").and_then(Value::as_str).unwrap_or("");
            if !SOURCES.contains(&source) {
                err(
                    &where_,
                    format!("source must be one of {}", SOURCES.join(", ")),
                );
                continue;
            }
            if matches!(source, "agent" | "browser") {
                err(
                    &where_,
                    format!("{source} keys are checked against quasar's metric manifest, which this validator does not have; a photon bundle writes app samples"),
                );
            }
            for (key, value) in values {
                if not_recorded.contains(key) && !value.is_null() {
                    err(
                        &where_,
                        format!("{key} has a value, and the manifest says it was not recorded"),
                    );
                }
            }
        }
    }

    // Every text file, whatever its name; a file with a NUL in its first 4 KB is binary.
    for rel in &files {
        let path = dir.join(rel);
        let mut head = [0u8; 4096];
        let n = fs::File::open(&path)
            .and_then(|mut file| file.read(&mut head))
            .unwrap_or(0);
        let head = &head[..n];
        let bom16 = n >= 2 && matches!(&head[..2], [0xff, 0xfe] | [0xfe, 0xff]);
        let bom32 = n >= 4 && head[..4] == [0, 0, 0xfe, 0xff];
        let shown = rel.display().to_string();
        if bom16 || bom32 {
            err(
                &shown,
                "is UTF-16 or UTF-32 (a bundle's text is UTF-8)".into(),
            );
        } else if !head.contains(&0) {
            let bytes = fs::read(&path).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            for what in scrub::leaks(&text, &shown) {
                err(&shown, format!("holds {what}"));
            }
        }
    }
    errors
}

/// Replace every known secret, then every address, token and credential the check would refuse,
/// in every text file under `dir`. `known` are the run's literals (a token, a password, an
/// e-mail, the stack's address and host), replaced in every form (`scrub::replace_known`): secrets
/// shorter than 8 characters are not (they would damage unrelated text), so a caller refuses them
/// before the run; a host is replaced however short. Returns the counts per kind.
pub fn scrub_dir(dir: &Path, known: &[scrub::Known]) -> std::io::Result<BTreeMap<String, u64>> {
    let mut counts = BTreeMap::new();
    let mut files = Vec::new();
    let mut problems = Vec::new();
    walk(dir, Path::new(""), &mut files, &mut problems);
    for rel in files {
        let path = dir.join(&rel);
        let bytes = fs::read(&path)?;
        if bytes.iter().take(4096).any(|b| *b == 0) {
            continue;
        }
        let original = String::from_utf8_lossy(&bytes).into_owned();
        let mut text = scrub::replace_known(&original, known, &mut counts);
        let name = rel.display().to_string();
        if name.ends_with(".json") {
            if let Ok(mut value) = serde_json::from_str::<Value>(&text) {
                let before = counts.get("credentials").copied();
                scrub::scrub_json(&mut value, &mut counts);
                if counts.get("credentials").copied() != before {
                    text = serde_json::to_string_pretty(&value).unwrap_or(text) + "\n";
                }
            }
        } else if name.ends_with(".jsonl") {
            let before = counts.get("credentials").copied();
            let lines: Vec<String> = text
                .split('\n')
                .map(|line| match serde_json::from_str::<Value>(line) {
                    Ok(mut value) => {
                        let inner = counts.get("credentials").copied();
                        scrub::scrub_json(&mut value, &mut counts);
                        if counts.get("credentials").copied() != inner {
                            value.to_string()
                        } else {
                            line.to_owned()
                        }
                    }
                    Err(_) => line.to_owned(),
                })
                .collect();
            if counts.get("credentials").copied() != before {
                text = lines.join("\n");
            }
        }
        let text = scrub::scrub(&text, &mut counts);
        if text != original {
            fs::write(&path, text)?;
        }
    }
    Ok(counts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("photon-e2e-bundle-{}", uuid::Uuid::new_v4()));
        let write = |rel: &str, value: Value| {
            let path = dir.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, serde_json::to_string_pretty(&value).unwrap()).unwrap();
        };
        write(
            "manifest.json",
            json!({
                "format": 1, "suite_run_id": "photon-x-1", "plan": {"name": "x"},
                "started_at_ms": 1, "ended_at_ms": 2, "runner": {"name": "photon-e2e"},
                "halves": {"client": true, "host": false}, "scenarios": ["01-stop"],
                "not_recorded": [{"fact": "glass_to_glass_ms", "why": "no bench yet"}],
            }),
        );
        write("client.json", json!({"kind": "native"}));
        write(
            "builds.json",
            json!({"components": {"photon": {"commit": "abc1234"}, "gpu_driver": null},
                   "unknown": {"gpu_driver": "not read"}}),
        );
        write(
            "network.json",
            json!({"path": {"kind": "loopback"}, "shaping": null}),
        );
        write(
            "01-stop/scenario.json",
            json!({"id": "01-stop", "params": {}, "sessions": ["s"], "status": "pass",
                   "clock_offset_ms": null,
                   "criteria": [{"id": "back_to_library", "pass": true, "observed": "library", "expected": "library"},
                                {"id": "glass_to_glass_ms", "pass": null, "observed": null, "expected": "<= 80"}]}),
        );
        fs::write(
            dir.join("01-stop/timeline.jsonl"),
            "{\"ts_unix_ms\": 1, \"clock\": \"client\", \"ev\": \"act\"}\n",
        )
        .unwrap();
        fs::write(
            dir.join("01-stop/metrics.jsonl"),
            "{\"ts_unix_ms\": 1, \"source\": \"app\", \"metrics\": {\"present_fps\": 60}}\n",
        )
        .unwrap();
        fs::write(
            dir.join("01-stop/shot.png"),
            [0x89, b'P', b'N', b'G', 0, 1, 2],
        )
        .unwrap();
        dir
    }

    fn edit(dir: &Path, rel: &str, change: impl FnOnce(&mut Value)) {
        let path = dir.join(rel);
        let mut value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        change(&mut value);
        fs::write(path, value.to_string()).unwrap();
    }

    #[test]
    fn the_fixture_is_valid() {
        let dir = fixture();
        assert_eq!(validate(&dir), Vec::<String>::new());
        fs::remove_dir_all(dir).unwrap();
    }

    /// One break per rule, as quasar's `bundle.test.mjs` does.
    #[test]
    fn each_rule_is_enforced() {
        type Break = Box<dyn Fn(&Path)>;
        let cases: Vec<(&str, Break)> = vec![
            (
                "format must be 1",
                Box::new(|d| edit(d, "manifest.json", |m| m["format"] = json!(2))),
            ),
            (
                "no suite_run_id",
                Box::new(|d| {
                    edit(d, "manifest.json", |m| {
                        m.as_object_mut().unwrap().remove("suite_run_id");
                    })
                }),
            ),
            (
                "scenarios must be a list of directory names",
                Box::new(|d| edit(d, "manifest.json", |m| m["scenarios"] = json!(["../x"]))),
            ),
            (
                "listed twice",
                Box::new(|d| {
                    edit(d, "manifest.json", |m| {
                        m["scenarios"] = json!(["01-stop", "01-stop"])
                    })
                }),
            ),
            (
                "needs fact and why",
                Box::new(|d| {
                    edit(d, "manifest.json", |m| {
                        m["not_recorded"] = json!([{"fact": "x"}])
                    })
                }),
            ),
            (
                "kind must be web or native",
                Box::new(|d| edit(d, "client.json", |c| c["kind"] = json!("app"))),
            ),
            (
                "is null with no reason",
                Box::new(|d| {
                    edit(d, "builds.json", |b| {
                        b["unknown"] = json!({});
                    })
                }),
            ),
            (
                "no components",
                Box::new(|d| edit(d, "builds.json", |b| *b = json!({}))),
            ),
            (
                "no shaping",
                Box::new(|d| edit(d, "network.json", |n| *n = json!({"path": null}))),
            ),
            (
                "status must be one of",
                Box::new(|d| edit(d, "01-stop/scenario.json", |s| s["status"] = json!("ok"))),
            ),
            (
                "needs a reason",
                Box::new(|d| edit(d, "01-stop/scenario.json", |s| s["status"] = json!("error"))),
            ),
            (
                "no clock_offset_ms",
                Box::new(|d| {
                    edit(d, "01-stop/scenario.json", |s| {
                        s.as_object_mut().unwrap().remove("clock_offset_ms");
                    })
                }),
            ),
            (
                "must be an identifier",
                Box::new(|d| {
                    edit(d, "01-stop/scenario.json", |s| {
                        s["criteria"][0]["id"] = json!("a b")
                    })
                }),
            ),
            (
                "is not unique",
                Box::new(|d| {
                    edit(d, "01-stop/scenario.json", |s| {
                        s["criteria"][1]["id"] = json!("back_to_library")
                    })
                }),
            ),
            (
                "a pass status with a criterion that failed",
                Box::new(|d| {
                    edit(d, "01-stop/scenario.json", |s| {
                        s["criteria"][0]["pass"] = json!(false)
                    })
                }),
            ),
            (
                "no criterion that passed",
                Box::new(|d| edit(d, "01-stop/scenario.json", |s| s["criteria"] = json!([]))),
            ),
            (
                "observed must be null",
                Box::new(|d| {
                    edit(d, "01-stop/scenario.json", |s| {
                        s["criteria"][1]["observed"] = json!(3)
                    })
                }),
            ),
            (
                "sessions must be a list of strings",
                Box::new(|d| edit(d, "01-stop/scenario.json", |s| s["sessions"] = json!([1]))),
            ),
            (
                "timeline.jsonl: missing",
                Box::new(|d| fs::remove_file(d.join("01-stop/timeline.jsonl")).unwrap()),
            ),
            (
                "needs ts_unix_ms, clock",
                Box::new(|d| {
                    fs::write(
                        d.join("01-stop/timeline.jsonl"),
                        "{\"ts_unix_ms\": 1, \"clock\": \"wall\", \"ev\": \"x\"}\n",
                    )
                    .unwrap()
                }),
            ),
            (
                "source must be one of",
                Box::new(|d| {
                    fs::write(
                        d.join("01-stop/metrics.jsonl"),
                        "{\"ts_unix_ms\": 1, \"source\": \"photon\", \"metrics\": {}}\n",
                    )
                    .unwrap()
                }),
            ),
            (
                "says it was not recorded",
                Box::new(|d| {
                    fs::write(d.join("01-stop/metrics.jsonl"), "{\"ts_unix_ms\": 1, \"source\": \"app\", \"metrics\": {\"glass_to_glass_ms\": 5}}\n").unwrap()
                }),
            ),
            (
                "holds an address",
                Box::new(|d| {
                    fs::write(d.join("01-stop/app.log"), "connected to 10.2.3.4\n").unwrap()
                }),
            ),
            (
                "holds a credential",
                Box::new(|d| edit(d, "client.json", |c| c["apiKey"] = json!("abc"))),
            ),
            (
                "UTF-16",
                Box::new(|d| fs::write(d.join("01-stop/u.txt"), [0xff, 0xfe, b'a', 0]).unwrap()),
            ),
            (
                "not a regular file",
                Box::new(|d| std::os::unix::fs::symlink("/etc/hosts", d.join("link")).unwrap()),
            ),
        ];
        for (expected, break_it) in cases {
            let dir = fixture();
            break_it(&dir);
            let errors = validate(&dir);
            assert!(
                errors.iter().any(|error| error.contains(expected)),
                "{expected}: {errors:?}"
            );
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn a_scrubbed_bundle_has_nothing_left_to_find() {
        let dir = fixture();
        fs::write(
            dir.join("01-stop/events.jsonl"),
            "{\"event\":\"problem\",\"message\":\"stack-host.example at 10.9.8.7 refused\"}\n{\"event\":\"x\",\"session_token\":\"zzzz\"}\n",
        )
        .unwrap();
        fs::write(
            dir.join("01-stop/notes.txt"),
            "token=abcd1234efgh sign-in as someone@example.org\n",
        )
        .unwrap();
        assert!(!validate(&dir).is_empty());
        let counts = scrub_dir(
            &dir,
            &[
                scrub::Known {
                    literal: "stack-host.example".to_owned(),
                    marker: "<stack>",
                },
                scrub::Known {
                    literal: "someone@example.org".to_owned(),
                    marker: "<user>",
                },
            ],
        )
        .unwrap();
        assert_eq!(validate(&dir), Vec::<String>::new());
        assert!(
            counts["addresses"] >= 1 && counts["credentials"] >= 2,
            "{counts:?}"
        );
        let events = fs::read_to_string(dir.join("01-stop/events.jsonl")).unwrap();
        assert!(events.contains("<stack> at <address>"), "{events}");
        let notes = fs::read_to_string(dir.join("01-stop/notes.txt")).unwrap();
        assert!(
            notes.contains("<user>") && !notes.contains("abcd1234"),
            "{notes}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
