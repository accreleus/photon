//! `builds.json` and `client.json`: what was tested, on what. A part that cannot say is `null`
//! with its reason in `unknown` (quasar's rule).

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Map, Value};

/// A command's trimmed stdout, if it ran and succeeded.
fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|text| !text.is_empty())
}

/// The app's executable for `--app`: a `.app` bundle's `Contents/MacOS/Photon`, or the binary.
pub fn executable(app: &Path) -> PathBuf {
    if app.extension().is_some_and(|ext| ext == "app") {
        app.join("Contents/MacOS/Photon")
    } else {
        app.to_path_buf()
    }
}

/// The `.app` bundle an executable lives in, if any.
fn bundle_of(executable: &Path) -> Option<PathBuf> {
    let macos = executable.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    (bundle.extension().is_some_and(|ext| ext == "app")
        && contents.file_name().is_some_and(|name| name == "Contents"))
    .then(|| bundle.to_path_buf())
}

/// The GStreamer version and whether applemedia is Photon's patched build, from the bundle's SBOM
/// (`generate-gstreamer-sbom.sh`).
fn gstreamer_from_sbom(bundle: &Path) -> Option<Value> {
    let sbom = bundle.join("Contents/Resources/ThirdPartyLicenses/gstreamer-runtime.spdx.json");
    let sbom: Value = serde_json::from_str(&std::fs::read_to_string(sbom).ok()?).ok()?;
    let version = sbom["packages"]
        .as_array()?
        .iter()
        .find(|package| package["name"] == json!("gstreamer"))
        .and_then(|package| package["versionInfo"].as_str())
        .map(str::to_owned);
    let applemedia = sbom["files"].as_array()?.iter().find(|file| {
        file["fileName"]
            .as_str()
            .is_some_and(|name| name.ends_with("libgstapplemedia.dylib"))
    });
    Some(json!({
        "version": version,
        "applemedia_patched": applemedia.map(|file| file["comment"]
            .as_str()
            .is_some_and(|comment| comment.starts_with("Photon-patched"))),
        "source": "bundled",
    }))
}

/// `builds.json`. `app_build` is the pilot's `state.build`, when the app answered; `built` the
/// features the runner built the bundle with, when it did.
pub fn builds(
    repo: &Path,
    executable: &Path,
    app_build: Option<&Value>,
    built_with: Option<&str>,
    offline: bool,
) -> Value {
    let mut components = Map::new();
    let mut unknown = Map::new();
    let git = |args: &[&str]| {
        let mut all = vec!["-C", repo.to_str().unwrap_or(".")];
        all.extend_from_slice(args);
        output("git", &all)
    };
    let commit = git(&["rev-parse", "HEAD"]);
    let dirty = git(&["status", "--porcelain", "--untracked-files=no"]).is_some();
    let bundle = bundle_of(executable);
    let bundle_id = bundle.as_ref().and_then(|bundle| {
        output(
            "plutil",
            &[
                "-extract",
                "CFBundleIdentifier",
                "raw",
                bundle.join("Contents/Info.plist").to_str().unwrap_or(""),
            ],
        )
    });
    let profile = match (&bundle_id, app_build) {
        (Some(id), _) if id.ends_with(".dev") => Some("dev-app"),
        (None, Some(build)) if build["debug_assertions"] == json!(true) => Some("dev"),
        _ => None,
    };
    let features = app_build
        .and_then(|build| build["features"].as_array().cloned())
        .map(Value::Array)
        .or_else(|| built_with.map(|features| json!(features.split(',').collect::<Vec<_>>())));
    components.insert(
        "photon".into(),
        json!({
            "commit": commit,
            "dirty": dirty,
            "profile": profile,
            "features": features,
            "bundle_id": bundle_id,
            "packaging": if bundle.is_some() { "app bundle" } else { "binary" },
        }),
    );
    match app_build {
        Some(build) => {
            components.insert(
                "core".into(),
                json!({"version": build["core_version"], "contract": build["contract_version"]}),
            );
        }
        None => {
            components.insert("core".into(), Value::Null);
            unknown.insert(
                "core".into(),
                json!("the app's pilot did not answer state, which reports it"),
            );
        }
    }
    let pin = std::fs::read_to_string(repo.join("protocol.pin")).ok();
    let mut parts = pin.as_deref().unwrap_or("").split_whitespace();
    match (parts.next(), parts.next()) {
        (Some(name), Some(sha)) => {
            components.insert("protocol".into(), json!({"pin": name, "commit": sha}));
        }
        _ => {
            components.insert("protocol".into(), Value::Null);
            unknown.insert("protocol".into(), json!("protocol.pin could not be read"));
        }
    }
    components.insert(
        "macos".into(),
        json!({
            "version": output("sw_vers", &["-productVersion"]),
            "build": output("sw_vers", &["-buildVersion"]),
        }),
    );
    match gpu() {
        Some(name) => {
            components.insert("gpu".into(), json!({"name": name}));
        }
        None => {
            components.insert("gpu".into(), Value::Null);
            unknown.insert(
                "gpu".into(),
                json!("system_profiler named no display adapter"),
            );
        }
    }
    let fake_engine = features
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|features| features.contains(&json!("fake-engine")));
    let gstreamer = match &bundle {
        Some(bundle) => gstreamer_from_sbom(bundle),
        None => output(
            "pkg-config",
            &["--modversion", "gstreamer-1.0"],
        )
        .map(|version| json!({"version": version, "applemedia_patched": false, "source": "system (pkg-config)"})),
    };
    match gstreamer {
        Some(mut gstreamer) => {
            gstreamer["used"] = json!(!fake_engine);
            components.insert("gstreamer".into(), gstreamer);
        }
        None => {
            components.insert("gstreamer".into(), Value::Null);
            unknown.insert(
                "gstreamer".into(),
                json!("no SBOM in the bundle and no pkg-config answer"),
            );
        }
    }
    if offline {
        components.insert(
            "control_plane".into(),
            json!({"name": "fake-quasar", "commit": commit}),
        );
    } else {
        components.insert("control_plane".into(), Value::Null);
        unknown.insert(
            "control_plane".into(),
            json!("photon-e2e reads no build identity from the stack (an admin route)"),
        );
    }
    components.insert("web".into(), Value::Null);
    unknown.insert("web".into(), json!("a native client: no web build"));
    json!({"components": components, "unknown": unknown})
}

fn gpu() -> Option<String> {
    let text = output("system_profiler", &["SPDisplaysDataType", "-json"])?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value["SPDisplaysDataType"]
        .as_array()?
        .iter()
        .find_map(|adapter| adapter["sppci_model"].as_str().map(str::to_owned))
}

/// `client.json`: the test client (this Mac), by role, never by host name.
pub fn client() -> Value {
    json!({
        "kind": "native",
        "label": "photon-macos",
        "app": {"name": "Photon", "ui": "gpui"},
        "os": {"name": "macOS", "version": output("sw_vers", &["-productVersion"])},
        "cpu": {
            "brand": output("sysctl", &["-n", "machdep.cpu.brand_string"]),
            "cores": output("sysctl", &["-n", "hw.ncpu"]).and_then(|n| n.parse::<u64>().ok()),
            "arch": std::env::consts::ARCH,
        },
        "gpu": {"adapter": gpu()},
        "displays": null,
        "decode": null,
        "power": null,
    })
}
