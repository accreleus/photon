//! The catalogue mode served: core's client reads every page of a 500-app library, the side
//! lists join to it, artwork is drawn on demand at each `?w=` in the contract's types and sizes,
//! the network knobs delay and fail art, and the control API switches catalogues at run time.

use std::sync::Arc;
use std::time::{Duration, Instant};

use fake_quasar::{CatalogueSpec, FakeQuasar, Options};
use quasar_client_core::control::{Client, ClientConfig, CredentialTransport};
use quasar_client_core::control_http::ControlTransport;
use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};
use quasar_client_core::tls_pin;
use serde_json::{json, Value};

fn start(apps: usize, art_cache: &std::path::Path) -> FakeQuasar {
    FakeQuasar::start(Options {
        catalogue: Some(CatalogueSpec {
            apps,
            seed: 1,
            real: false,
        }),
        art_cache: art_cache.to_owned(),
        ..Options::default()
    })
    .expect("the fake starts")
}

fn client(fake: &FakeQuasar) -> Client<Arc<ControlTransport>> {
    let trust = TrustPolicy {
        pin: ServerPin::Leaf {
            sha256: tls_pin::parse_pin(fake.tls_sha256()).unwrap(),
        },
        allow_insecure_http: false,
    };
    let transport = Arc::new(ControlTransport::new(fake.api(), &trust).unwrap());
    let mut client = Client::new(
        transport,
        ClientConfig::new(),
        CredentialTransport::from_base_url(fake.api()),
    );
    client
        .login(fake_quasar::EMAIL, fake_quasar::PASSWORD)
        .unwrap();
    client
}

fn raw() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap()
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("fake-quasar-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn core_reads_a_500_app_catalogue_and_its_side_lists() {
    let cache = temp_dir("lists");
    let fake = start(500, &cache);
    let client = client(&fake);
    let apps = client.list_apps().expect("every page");
    assert_eq!(apps.len(), 500);
    assert_eq!(
        apps.iter()
            .map(|app| app.id.to_string())
            .collect::<Vec<_>>(),
        fake.app_ids()
    );
    let ids: std::collections::HashSet<String> =
        apps.iter().map(|app| app.id.to_string()).collect();
    for item in client.play_history().unwrap().items {
        assert!(ids.contains(&item.app_id.to_string()));
    }
    let highlights = client.highlights().unwrap().items;
    assert!(!highlights.is_empty() && highlights.len() <= 5);
    let one = &apps[123];
    assert_eq!(client.get_app(&one.id.to_string()).unwrap().name, one.name);
    // Favourites follow the catalogue.
    client.favourite_app(&one.id.to_string()).unwrap();
    assert!(client.get_app(&one.id.to_string()).unwrap().favourite);
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn catalogue_art_is_drawn_once_at_every_width_in_the_contracts_types() {
    let cache = temp_dir("art");
    let fake = start(50, &cache);
    let client = client(&fake);
    let apps = client.list_apps().unwrap();
    let app = apps
        .iter()
        .find(|app| app.cover_url.is_some() && app.hero_url.is_some())
        .expect("an app with a cover and a hero");
    let http = raw();
    let get = |path: &str| http.get(format!("{}{path}", fake.api())).send().unwrap();
    let cover = app.cover_url.clone().unwrap();
    let original = get(&cover);
    assert_eq!(original.status(), 200);
    assert_eq!(
        original.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    let original_type = original.headers()["content-type"]
        .to_str()
        .unwrap()
        .to_owned();
    let original = original.bytes().unwrap();
    let decoded = image::load_from_memory(&original).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (600, 900));
    let extension = cover.rsplit('.').next().unwrap();
    assert_eq!(
        original_type,
        match extension {
            "jpg" => "image/jpeg",
            "png" => "image/png",
            _ => "image/webp",
        }
    );
    for (w, size) in [
        (96, (96, 144)),
        (320, (320, 480)),
        (480, (480, 720)),
        (560, (560, 840)),
    ] {
        let response = get(&format!("{cover}?w={w}"));
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers()["content-type"],
            "image/jpeg",
            "an opaque copy"
        );
        let bytes = response.bytes().unwrap();
        assert!(bytes.len() < original.len());
        let copy = image::load_from_memory(&bytes).unwrap();
        assert_eq!((copy.width(), copy.height()), size);
    }
    // Drawn once: a second fetch reads the same bytes back from the cache.
    assert_eq!(get(&cover).bytes().unwrap(), original);
    assert!(std::fs::read_dir(&cache).unwrap().count() >= 5);
    // An unknown name and a bad width are still 404.
    assert_eq!(
        get(&format!("/v1/artwork/{}.jpg", "a".repeat(64))).status(),
        404
    );
    assert_eq!(get(&format!("{cover}?w=300")).status(), 404);
    let _ = std::fs::remove_dir_all(&cache);
}

#[test]
fn the_network_knobs_delay_throttle_and_fail_art_and_the_catalogue_switches_at_run_time() {
    let cache = temp_dir("net");
    let fake = start(50, &cache);
    let http = raw();
    let control = |body: Value| {
        let response = http
            .post(format!("{}/__fake/scenario", fake.api()))
            .header("X-Fake", "1")
            .json(&body)
            .send()
            .unwrap();
        let status = response.status();
        (status, response.json::<Value>().unwrap())
    };
    let icon = client(&fake)
        .list_apps()
        .unwrap()
        .into_iter()
        .find_map(|app| app.icon_url)
        .unwrap();
    let get = |path: &str| http.get(format!("{}{path}", fake.api())).send().unwrap();
    assert_eq!(get(&icon).status(), 200);

    // A catalogue-only body leaves the launch scenario alone.
    control(json!({"launch": "host_lost"}));
    let (status, body) = control(json!({"network": {"art_latency_ms": 300}}));
    assert_eq!(status, 200);
    assert_eq!(body["scenario"]["launch"], "host_lost");
    assert_eq!(body["scenario"]["network"]["art_latency_ms"], 300);
    let started = Instant::now();
    assert_eq!(get(&icon).status(), 200);
    assert!(started.elapsed() >= Duration::from_millis(300));

    // 80 kbit/s: 10 KB a second.
    control(json!({"network": {"art_latency_ms": 0, "art_bandwidth_kbps": 80}}));
    let started = Instant::now();
    let bytes = get(&icon).bytes().unwrap();
    let expected = Duration::from_secs_f64(bytes.len() as f64 * 8.0 / 80_000.0);
    assert!(
        started.elapsed() >= expected.mul_f64(0.8),
        "{} bytes in {:?}",
        bytes.len(),
        started.elapsed()
    );

    // Every request fails: 404 or 500, both seen.
    control(json!({"network": {"art_bandwidth_kbps": 0, "art_fail_rate": 1.0}}));
    let statuses: std::collections::BTreeSet<u16> =
        (0..40).map(|_| get(&icon).status().as_u16()).collect();
    assert_eq!(statuses.into_iter().collect::<Vec<_>>(), [404, 500]);
    let (status, _) = control(json!({"network": {"art_fail_rate": 2.0}}));
    assert_eq!(status, 400);
    // Latency is capped at a minute.
    assert_eq!(
        control(json!({"network": {"art_latency_ms": 60_001}})).0,
        400
    );
    // All or nothing: a bad part leaves every other part as it was.
    let (status, _) = control(json!({
        "launch": "host_lost", "catalogue": {"apps": 7}, "network": {"api_jitter_ms": "x"},
    }));
    assert_eq!(status, 400);
    let (_, now) = control(json!({"network": {}}));
    assert_eq!(now["scenario"]["catalogue"]["apps"], 50, "{now}");
    assert_eq!(now["scenario"]["network"]["art_fail_rate"], 1.0);
    control(json!({"network": {"art_fail_rate": 0.0}}));

    // API latency applies to /v1, not to the control API.
    control(json!({"network": {"api_latency_ms": 250}}));
    let started = Instant::now();
    let client = client(&fake);
    assert!(started.elapsed() >= Duration::from_millis(250));
    control(json!({"network": {"api_latency_ms": 0}}));

    // Another catalogue at run time, then back to the fixtures.
    let (status, body) = control(json!({"catalogue": {"apps": 2000, "seed": 9}}));
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body["scenario"]["catalogue"],
        json!({"apps": 2000, "seed": 9, "real": false})
    );
    assert_eq!(client.list_apps().unwrap().len(), 2000);
    assert_eq!(control(json!({"catalogue": {"apps": 5001}})).0, 400);
    control(json!({"catalogue": null}));
    assert_eq!(
        client.list_apps().unwrap().len(),
        fake_quasar::FakeQuasar::start(Options::default())
            .unwrap()
            .app_ids()
            .len()
    );
    let _ = std::fs::remove_dir_all(&cache);
}
