//! The recorded responses cannot drift from the contract: every fixture decodes into core's
//! generated type for its route, and carries no field that type does not know. The artwork is
//! exactly what the generator draws, named by its SHA-256, and every URL the apps name exists.

use std::collections::BTreeSet;
use std::path::Path;

use fake_quasar::artwork;
use quasar_client_core::api::generated as api;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

fn dir() -> std::path::PathBuf {
    fake_quasar::default_fixtures_dir()
}

fn read(path: &Path) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Every non-null field of `fixture` is also in `typed` (the fixture decoded and encoded again):
/// a field the type does not know would be dropped, and a typo is caught here. (Nulls and empty
/// lists are skipped: the types leave those out when they encode.)
fn known_fields(fixture: &Value, typed: &Value, at: &str, problems: &mut Vec<String>) {
    match (fixture, typed) {
        (Value::Object(fields), Value::Object(known)) => {
            for (key, value) in fields {
                let empty = value.as_array().is_some_and(Vec::is_empty)
                    || value.as_object().is_some_and(serde_json::Map::is_empty);
                if value.is_null() || empty {
                    continue;
                }
                match known.get(key) {
                    Some(inner) => known_fields(value, inner, &format!("{at}.{key}"), problems),
                    None => problems.push(format!("{at}.{key} is not in the contract type")),
                }
            }
        }
        (Value::Array(items), Value::Array(known)) => {
            for (index, (item, inner)) in items.iter().zip(known).enumerate() {
                known_fields(item, inner, &format!("{at}[{index}]"), problems);
            }
        }
        _ => {}
    }
}

/// Decode `value` as `T` and check it round-trips every field it has.
fn conforms<T: DeserializeOwned + Serialize>(name: &str, value: &Value) {
    let typed: T = serde_json::from_value(value.clone()).unwrap_or_else(|e| {
        panic!(
            "{name} does not decode as {}: {e}",
            std::any::type_name::<T>()
        )
    });
    let again = serde_json::to_value(&typed).expect("encode");
    let mut problems = Vec::new();
    known_fields(value, &again, name, &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Devices {
    devices: Vec<api::Device>,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct Me {
    user: api::User,
}

#[test]
fn every_fixture_decodes_into_its_contract_type() {
    let dir = dir();
    let file = |name: &str| read(&dir.join(format!("{name}.json")));
    conforms::<api::LoginResponse>("login", &file("login"));
    conforms::<Me>("me", &file("me"));
    conforms::<api::AppList>("apps-page-1", &file("apps-page-1"));
    conforms::<api::AppList>("apps-page-2", &file("apps-page-2"));
    conforms::<api::ProfilesResponse>("profiles", &file("profiles"));
    conforms::<api::ProfilePreferencesResponse>(
        "profile-preferences",
        &file("profile-preferences"),
    );
    conforms::<api::UiPreferences>("ui-preferences", &file("ui-preferences"));
    conforms::<api::RegionInputSettings>("region-input", &file("region-input"));
    conforms::<api::PlayHistoryList>("play-history", &file("play-history"));
    conforms::<api::HighlightList>("highlights", &file("highlights"));
    conforms::<Devices>("devices", &file("devices"));
    conforms::<api::MyStorageResponse>("storage", &file("storage"));
    conforms::<api::SessionEnvelope>("session", &file("session"));
    conforms::<api::SessionList>("sessions", &file("sessions"));
    conforms::<api::LaunchResponse>("launch", &file("launch"));
    conforms::<api::SignalingEnvelope>("signaling-token", &file("signaling-token"));
    conforms::<api::Verdict>("verdict", &file("verdict"));

    // The list the fake reads is the list checked here.
    for name in fake_quasar::FIXTURE_FILES {
        assert!(dir.join(format!("{name}.json")).is_file(), "{name}");
    }
}

#[test]
fn every_error_body_is_the_uniform_error_shape() {
    let errors = dir().join("errors");
    let mut seen = 0;
    for entry in std::fs::read_dir(&errors).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let body = read(&path);
        if name == "client_too_old.json" {
            conforms::<api::ClientTooOldError>(&name, &body);
        } else {
            conforms::<api::ErrorEnvelope>(&name, &body);
        }
        seen += 1;
    }
    assert!(seen >= 10, "{seen} error bodies");
}

fn apps() -> Vec<Value> {
    ["apps-page-1", "apps-page-2"]
        .iter()
        .flat_map(|page| {
            read(&dir().join(format!("{page}.json")))["items"]
                .as_array()
                .unwrap()
                .clone()
        })
        .collect()
}

#[test]
fn the_library_has_two_pages_varied_apps_and_every_art_fallback() {
    let apps = apps();
    assert!(apps.len() >= 12, "{} apps", apps.len());
    let genres: BTreeSet<&str> = apps
        .iter()
        .flat_map(|app| app["genres"].as_array().unwrap())
        .map(|genre| genre.as_str().unwrap())
        .collect();
    assert!(genres.len() >= 6, "{genres:?}");
    let sources: BTreeSet<&str> = apps
        .iter()
        .map(|app| app["external_source"].as_str().unwrap())
        .collect();
    assert!(sources.len() >= 2, "{sources:?}");
    let has = |app: &Value, field: &str| app[field].is_string();
    assert!(apps
        .iter()
        .any(|app| !has(app, "cover_url") && has(app, "hero_url")));
    assert!(apps
        .iter()
        .any(|app| has(app, "cover_url") && !has(app, "hero_url")));
    assert!(apps.iter().any(|app| {
        ["cover_url", "hero_url", "logo_url", "icon_url"]
            .iter()
            .all(|field| !has(app, field))
    }));
}

#[test]
fn the_artwork_is_the_generators_output_named_by_its_hash() {
    let art_dir = dir().join("artwork");
    let mut on_disk = BTreeSet::new();
    let mut total = 0;
    for entry in std::fs::read_dir(&art_dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let bytes = std::fs::read(&path).unwrap();
        total += bytes.len();
        assert_eq!(
            name,
            format!("{}.png", artwork::sha256_hex(&bytes)),
            "a file not named by its hash"
        );
        on_disk.insert(name);
    }
    assert!(total < 300 * 1024, "{total} bytes of artwork");
    let generated: BTreeSet<String> = artwork::generate()
        .iter()
        .map(artwork::Art::file_name)
        .collect();
    assert_eq!(
        on_disk, generated,
        "the checked-in artwork is not what `fake-quasar-artwork` draws; run it again"
    );

    // Every URL the apps name is one of them.
    for app in apps() {
        for field in ["cover_url", "hero_url", "logo_url", "icon_url"] {
            if let Some(url) = app[field].as_str() {
                let name = url.strip_prefix("/v1/artwork/").expect(url);
                assert!(on_disk.contains(name), "{} {field}: {url}", app["name"]);
            }
        }
    }
}

/// The fixtures name nothing real: every URL is on 127.0.0.1 or a `.example` host, and every
/// e-mail address is at a `.example` domain.
#[test]
fn no_real_hosts_in_the_fixtures() {
    fn walk(value: &Value, problems: &mut Vec<String>) {
        match value {
            Value::String(text) => {
                if let Some((_, rest)) = text.split_once("://") {
                    let host = rest.split(['/', ':']).next().unwrap_or_default();
                    if host != "127.0.0.1" && !host.ends_with(".example") {
                        problems.push(text.clone());
                    }
                }
                if let Some((_, domain)) = text.split_once('@') {
                    if !domain.ends_with(".example") {
                        problems.push(text.clone());
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| walk(item, problems)),
            Value::Object(fields) => fields.values().for_each(|item| walk(item, problems)),
            _ => {}
        }
    }
    let mut problems = Vec::new();
    for name in fake_quasar::FIXTURE_FILES {
        walk(&read(&dir().join(format!("{name}.json"))), &mut problems);
    }
    assert!(problems.is_empty(), "{problems:?}");
}
