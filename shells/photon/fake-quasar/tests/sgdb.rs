//! `fake-quasar-sgdb` against a mocked store and SteamGridDB on 127.0.0.1: it lists the games,
//! fetches their facts and art into the cache, resumes without asking again, never prints the
//! key (even when the server refuses it), sends the key to the API host only, and the fake serves
//! the result as a `real` catalogue. No real network, no real names or art.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use fake_quasar::artwork::ArtKind;
use fake_quasar::genart::{self, Format, GenArt};
use fake_quasar::{CatalogueSpec, FakeQuasar, Options};
use serde_json::{json, Value};

const KEY: &str = "test-sgdb-key-5f3a9c1e7b2d";

#[derive(Default)]
struct Mock {
    /// Every request: method-less path, and whether it carried the key.
    seen: Vec<(String, bool)>,
    refuse: bool,
    /// The next this many CDN downloads answer 500 (a retry gets through).
    cdn_failures: u32,
    /// This app's hero lookups answer 500 (a transient failure that does not clear in the run).
    hero_down: Option<u64>,
}

type Shared = Arc<Mutex<Mock>>;

fn image(kind: ArtKind, format: Format, seed: u64) -> Vec<u8> {
    let art = GenArt {
        kind,
        format,
        seed,
        title: "MOCK".into(),
    };
    genart::render_original(&art)
}

fn record(state: &Shared, path: &str, headers: &HeaderMap) {
    let keyed = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == format!("Bearer {KEY}"));
    state.lock().unwrap().seen.push((path.to_owned(), keyed));
}

async fn search(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    record(&state, "/search/results/", &headers);
    let items = if query.get("start").map(String::as_str) == Some("0") {
        json!([
            {"name": "Mock Title One", "logo": "http://127.0.0.1/steam/apps/1001/capsule.jpg"},
            {"name": "A Bundle", "logo": "http://127.0.0.1/steam/bundles/77/capsule.jpg"},
            {"name": "Mock Title Two", "logo": "http://127.0.0.1/steam/apps/1002/x/capsule.jpg"},
            {"name": "Mock Title Three", "logo": "http://127.0.0.1/steam/apps/1003/capsule.jpg"},
        ])
    } else {
        json!([])
    };
    axum::Json(json!({"desc": "", "items": items})).into_response()
}

async fn details(
    State(state): State<Shared>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    record(&state, "/api/appdetails", &headers);
    let id = query.get("appids").cloned().unwrap_or_default();
    axum::Json(json!({ id: {"success": true, "data": {
        "type": "game", "name": "x",
        "genres": [{"id": "1", "description": "Action"}, {"id": "1", "description": "Action"}],
        "developers": ["Mock Dev", "Second Dev"], "publishers": [],
        "release_date": {"coming_soon": false, "date": "4 Nov, 2020"},
        "controller_support": "full",
    }}}))
    .into_response()
}

async fn api(
    State(state): State<Shared>,
    headers: HeaderMap,
    UrlPath((crop, appid)): UrlPath<(String, u64)>,
) -> Response {
    record(&state, &format!("/api/v2/{crop}/steam/{appid}"), &headers);
    let keyed = state.lock().unwrap().seen.last().unwrap().1;
    if state.lock().unwrap().refuse || !keyed {
        // A careless server echoing the credential: the fetcher must still never print it.
        return (
            StatusCode::UNAUTHORIZED,
            format!("{{\"success\":false,\"errors\":[\"bad key {KEY}\"]}}"),
        )
            .into_response();
    }
    // 1002 has no hero; 1003 is unknown to SteamGridDB.
    if appid == 1003 {
        return (StatusCode::NOT_FOUND, "{\"success\":false}").into_response();
    }
    if crop == "heroes" && state.lock().unwrap().hero_down == Some(appid) {
        return (StatusCode::INTERNAL_SERVER_ERROR, "down").into_response();
    }
    if appid == 1002 && crop == "heroes" {
        return axum::Json(json!({"success": true, "data": []})).into_response();
    }
    let port = headers
        .get("host")
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    axum::Json(json!({"success": true, "data": [
        {"id": 5, "url": format!("http://{port}/cdn/{crop}/{appid}"), "author": {"name": "someone"}}
    ]}))
    .into_response()
}

async fn cdn(
    State(state): State<Shared>,
    headers: HeaderMap,
    UrlPath((crop, appid)): UrlPath<(String, u64)>,
) -> Response {
    record(&state, &format!("/cdn/{crop}/{appid}"), &headers);
    {
        let mut mock = state.lock().unwrap();
        if mock.cdn_failures > 0 {
            mock.cdn_failures -= 1;
            return (StatusCode::INTERNAL_SERVER_ERROR, "busy").into_response();
        }
    }
    let (kind, format) = match crop.as_str() {
        "grids" => (ArtKind::Cover, Format::Jpeg),
        "heroes" => (ArtKind::Hero, Format::Webp),
        "logos" => (ArtKind::Logo, Format::Png),
        _ => (ArtKind::Icon, Format::Png),
    };
    image(kind, format, appid).into_response()
}

/// The mock on an ephemeral port, on its own runtime thread.
fn mock(refuse: bool) -> (String, Shared) {
    let state: Shared = Arc::new(Mutex::new(Mock {
        refuse,
        ..Mock::default()
    }));
    let router = Router::new()
        .route("/search/results/", get(search))
        .route("/api/appdetails", get(details))
        .route("/api/v2/{crop}/steam/{appid}", get(api))
        .route("/cdn/{crop}/{appid}", get(cdn))
        .with_state(Arc::clone(&state));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, router).await.unwrap();
            });
    });
    (origin, state)
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fake-quasar-sgdb-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn key_file(dir: &Path) -> PathBuf {
    let path = dir.join("key");
    std::fs::write(&path, format!("{KEY}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    path
}

fn fetch(origin: &str, cache: &Path, key: &Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_fake-quasar-sgdb"))
        .args([
            "--apps",
            "3",
            "--rate-ms",
            "0",
            "--store-rate-ms",
            "0",
            "--retry-ms",
            "10",
        ])
        .args(["--store", origin, "--sgdb-api", &format!("{origin}/api/v2")])
        .arg("--cache")
        .arg(cache)
        .arg("--key-file")
        .arg(key)
        .args(extra)
        .env_remove("SGDB_API_KEY_FILE")
        .output()
        .unwrap()
}

fn printed(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn it_fetches_resumes_and_the_fake_serves_the_result() {
    let (origin, state) = mock(false);
    let dir = temp("ok");
    let cache = dir.join("cache");
    let key = key_file(&dir);
    let output = fetch(&origin, &cache, &key, &["--details"]);
    let text = printed(&output);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains(KEY), "the key was printed: {text}");

    let list: Value =
        serde_json::from_str(&std::fs::read_to_string(cache.join("catalogue.json")).unwrap())
            .unwrap();
    let appids: Vec<u64> = list["apps"]
        .as_array()
        .unwrap()
        .iter()
        .map(|app| app["appid"].as_u64().unwrap())
        .collect();
    assert_eq!(appids, [1001, 1002, 1003], "the bundle is skipped");
    assert_eq!(
        list["apps"][0]["details"],
        json!({"genres": ["Action"], "developer": "Mock Dev, Second Dev", "publisher": null,
               "release_date": "4 Nov, 2020", "controller_support": "full"})
    );
    let manifest = |appid: u64| -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(cache.join(format!("{appid}/manifest.json"))).unwrap(),
        )
        .unwrap()
    };
    let one = manifest(1001);
    for crop in ["cover", "hero", "logo", "icon"] {
        let file = one[crop]["file"].as_str().expect(crop);
        let bytes = std::fs::read(cache.join("1001").join(file)).unwrap();
        assert_eq!(
            one[crop]["sha256"],
            fake_quasar::artwork::sha256_hex(&bytes)
        );
    }
    assert_eq!(one["cover"]["file"], "cover.jpg");
    assert_eq!(one["hero"]["file"], "hero.webp");
    assert!(manifest(1002)["hero"].is_null());
    assert!(manifest(1003)["cover"].is_null());

    // The key went to the API and nowhere else.
    {
        let mock = state.lock().unwrap();
        for (path, keyed) in &mock.seen {
            assert_eq!(*keyed, path.starts_with("/api/v2/"), "{path}");
        }
    }

    // A second run asks nothing of SteamGridDB: every app has its manifest.
    let before = state.lock().unwrap().seen.len();
    let again = fetch(&origin, &cache, &key, &[]);
    assert!(again.status.success(), "{}", printed(&again));
    assert_eq!(state.lock().unwrap().seen.len(), before);

    // The fake serves it: real names and appids, the cached art by its content hash (resized for
    // `?w=`), and drawn art where the cache has none.
    let fake = FakeQuasar::start(Options {
        catalogue: Some(CatalogueSpec {
            apps: 20,
            seed: 1,
            real: true,
        }),
        real_cache: cache.clone(),
        art_cache: dir.join("art"),
        ..Options::default()
    })
    .unwrap();
    let http = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let apps: Value = http
        .get(format!("{}/v1/apps", fake.api()))
        .bearer_auth(fake.token())
        .send()
        .unwrap()
        .json()
        .unwrap();
    let items = apps["items"].as_array().unwrap();
    let first = items
        .iter()
        .find(|item| item["name"] == "Mock Title One")
        .expect("the real title");
    assert_eq!(first["external_id"], "1001");
    assert_eq!(first["genres"], json!(["Action"]));
    let cover = first["cover_url"].as_str().unwrap();
    assert_eq!(
        cover,
        format!(
            "/v1/artwork/{}.jpg",
            one["cover"]["sha256"].as_str().unwrap()
        )
    );
    let served = http.get(format!("{}{cover}", fake.api())).send().unwrap();
    assert_eq!(served.headers()["content-type"], "image/jpeg");
    assert_eq!(
        served.bytes().unwrap(),
        std::fs::read(cache.join("1001/cover.jpg")).unwrap()
    );
    let small = http
        .get(format!("{}{cover}?w=96", fake.api()))
        .send()
        .unwrap()
        .bytes()
        .unwrap();
    let decoded = ::image::load_from_memory(&small).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (96, 144));
    // 1002 has no hero in the cache: one is drawn.
    let two = items
        .iter()
        .find(|item| item["name"] == "Mock Title Two")
        .unwrap();
    let hero = two["hero_url"].as_str().expect("a drawn hero");
    assert_eq!(
        http.get(format!("{}{hero}", fake.api()))
            .send()
            .unwrap()
            .status(),
        200
    );
    // Made-up titles fill the slots past the list's end.
    assert_eq!(items.len(), 20);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_refused_key_stops_the_run_and_is_never_printed() {
    let (origin, _state) = mock(true);
    let dir = temp("refused");
    let key = key_file(&dir);
    let output = fetch(&origin, &dir.join("cache"), &key, &[]);
    let text = printed(&output);
    assert!(!output.status.success());
    assert!(text.contains("refused the key"), "{text}");
    assert!(!text.contains(KEY), "the key was printed: {text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_loose_key_file_and_a_cache_in_the_repository_are_refused() {
    let (origin, _state) = mock(false);
    let dir = temp("loose");
    let key = key_file(&dir);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o644)).unwrap();
        let output = fetch(&origin, &dir.join("cache"), &key, &[]);
        let text = printed(&output);
        assert!(!output.status.success());
        assert!(text.contains("chmod 600"), "{text}");
        assert!(!text.contains(KEY));
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let inside = fake_quasar::sgdb::repository_root().join("target/sgdb-must-not-be-here");
    let output = fetch(&origin, &inside, &key, &[]);
    assert!(!output.status.success());
    assert!(printed(&output).contains("inside the repository"));
    assert!(!inside.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_transient_failure_is_asked_again_and_a_cdn_hiccup_is_retried() {
    let (origin, state) = mock(false);
    {
        let mut mock = state.lock().unwrap();
        // The first two downloads fail, then the CDN answers: retried within the run.
        mock.cdn_failures = 2;
        // 1002's hero lookup is down for the whole run.
        mock.hero_down = Some(1002);
    }
    let dir = temp("transient");
    let cache = dir.join("cache");
    let key = key_file(&dir);
    let output = fetch(&origin, &cache, &key, &[]);
    let text = printed(&output);
    assert!(output.status.success(), "{text}");
    assert!(!text.contains(KEY));
    // 1001 was fetched whole despite the CDN's two 500s.
    let one: Value =
        serde_json::from_str(&std::fs::read_to_string(cache.join("1001/manifest.json")).unwrap())
            .unwrap();
    assert_eq!(one["cover"]["file"], "cover.jpg", "{text}");
    // 1002 has no manifest: its hero failed for now, not for good.
    assert!(!cache.join("1002/manifest.json").exists(), "{text}");
    assert!(text.contains("asked again on the next run"), "{text}");
    // The next run, with the API back, finishes it (and asks nothing about 1001).
    state.lock().unwrap().hero_down = None;
    let before = state.lock().unwrap().seen.len();
    let again = fetch(&origin, &cache, &key, &[]);
    assert!(again.status.success(), "{}", printed(&again));
    let two: Value =
        serde_json::from_str(&std::fs::read_to_string(cache.join("1002/manifest.json")).unwrap())
            .unwrap();
    assert!(two["cover"].is_object());
    let asked: Vec<String> = state.lock().unwrap().seen[before..]
        .iter()
        .map(|(path, _)| path.clone())
        .collect();
    assert!(
        asked.iter().all(|path| !path.contains("/1001")),
        "{asked:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_fake_keeps_its_caches_and_key_out_of_the_repository() {
    let root = fake_quasar::sgdb::repository_root();
    let outside = temp("dirs");
    let start = |options: Options| FakeQuasar::start(options).err().unwrap_or_default();
    let refused = start(Options {
        art_cache: root.join("target/art-must-not-be-here"),
        ..Options::default()
    });
    assert!(refused.contains("the art cache"), "{refused}");
    let refused = start(Options {
        art_cache: outside.join("art"),
        tls_dir: Some(outside.join("..").join(root.join("tls-must-not-be-here"))),
        ..Options::default()
    });
    assert!(refused.contains("the TLS directory"), "{refused}");
    let refused = start(Options {
        art_cache: outside.join("art"),
        catalogue: Some(CatalogueSpec {
            apps: 10,
            seed: 1,
            real: true,
        }),
        real_cache: root.join("fixtures/sgdb-must-not-be-here"),
        ..Options::default()
    });
    assert!(refused.contains("the real-catalogue cache"), "{refused}");
    assert!(!root.join("target/art-must-not-be-here").exists());
    assert!(!root.join("tls-must-not-be-here").exists());
    // Outside, the kept leaf's directory is 0700 and its key 0600.
    let tls = outside.join("tls");
    let fake = FakeQuasar::start(Options {
        art_cache: outside.join("art"),
        tls_dir: Some(tls.clone()),
        ..Options::default()
    })
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&tls), 0o700);
        assert_eq!(mode(&tls.join("leaf.key.der")), 0o600);
    }
    drop(fake);
    let _ = std::fs::remove_dir_all(&outside);
}
