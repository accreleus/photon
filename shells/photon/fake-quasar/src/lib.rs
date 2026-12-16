//! A fake Quasar control plane for offline Photon runs.
//!
//! It serves the `/v1` routes core calls from recorded responses (`fixtures/fake-quasar/`), the
//! artwork those responses name, and scripted launch scenarios, over HTTPS with a self-signed leaf
//! made at start (core sends credentials only over `https://`). A control API under `/__fake`
//! picks the launch scenario and returns the request log. See the crate README.
//!
//! [`FakeQuasar::start`] runs it on its own thread with its own runtime, so a blocking caller (core's
//! transport, a test, the app model) can use it in-process; the `fake-quasar` binary runs the
//! same thing and prints how to reach it.

pub mod artstore;
pub mod artwork;
pub mod catalogue;
pub mod genart;
pub mod network;
pub mod real;
mod routes;
mod scenario;
pub mod sgdb;
pub mod telemetry;
mod webtransport;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Instant;

use serde_json::Value;

pub use catalogue::{Catalogue, CatalogueSpec};
pub use network::Network;
pub use scenario::{AccountFailure, Launch, Scenario, ACCOUNT_SCENARIOS, LAUNCH_SCENARIOS};

/// The account the fixtures describe. Form sign-in takes exactly these.
pub const EMAIL: &str = "player@fake-quasar.example";
/// The fixture account's password.
pub const PASSWORD: &str = "fake-password";

/// The checked-in fixtures: `fixtures/fake-quasar` at the repository root.
pub fn default_fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../fixtures/fake-quasar")
}

/// How to start the fake.
#[derive(Debug, Clone)]
pub struct Options {
    /// `0` (the default) takes an ephemeral port.
    pub port: u16,
    pub fixtures: PathBuf,
    /// The bearer token sign-in hands out and every authenticated route requires. `None` makes a
    /// random one.
    pub token: Option<String>,
    /// Serve a generated catalogue of this many apps instead of the fixtures' library
    /// (`--catalogue N [--seed S]`). `None`: the fixtures.
    pub catalogue: Option<CatalogueSpec>,
    /// Where the catalogue's artwork is kept once drawn (`--art-cache DIR`), outside the
    /// repository.
    pub art_cache: PathBuf,
    /// The art cache's cap in MiB (`--art-cache-max-mb`): past it the least recently used go.
    pub art_cache_max_mb: u64,
    /// Latency, bandwidth and failures (`--art-latency-ms` …); all off by default.
    pub network: Network,
    /// The real-catalogue cache `fake-quasar-sgdb` fills, for a `real` catalogue (`--sgdb-cache`).
    pub real_cache: PathBuf,
    /// Keep the leaf and its key here and reuse them on the next start, so its pin (and a
    /// Photon that trusted it) survives a restart (`--tls-dir`). `None`: a new leaf every start.
    pub tls_dir: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            port: 0,
            fixtures: default_fixtures_dir(),
            token: None,
            catalogue: None,
            art_cache: artstore::default_dir(),
            art_cache_max_mb: artstore::DEFAULT_MAX_MB,
            network: Network::default(),
            real_cache: sgdb::default_cache_dir(),
            tls_dir: None,
        }
    }
}

/// One request the fake answered (the `/__fake` routes are not logged).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoggedRequest {
    pub method: String,
    /// Path and query, as sent.
    pub path: String,
    pub status: u16,
    /// Milliseconds since the fake started.
    pub t_ms: u64,
    /// The JSON body, kept only for the requests in `routes::LOGGED_BODIES` (a launch, the
    /// preference and device changes, the HUD's changes), and only their contract fields; `None`
    /// for everything else. Never a password.
    pub body: Option<Value>,
}

impl LoggedRequest {
    fn to_json(&self) -> Value {
        let mut line = serde_json::json!({
            "method": self.method, "path": self.path, "status": self.status, "t_ms": self.t_ms,
        });
        if let Some(body) = &self.body {
            line["body"] = body.clone();
        }
        line
    }
}

/// The recorded responses, read once at start.
pub(crate) struct Fixtures {
    pub login: Value,
    pub me: Value,
    pub apps_pages: Vec<Value>,
    pub profiles: Value,
    pub profile_preferences: Value,
    pub ui_preferences: Value,
    pub region_input: Value,
    /// `settings-descriptor.json`, optional: without it the fake answers `GET
    /// /v1/settings/descriptor` as an older server does (`404`), so the app draws its built-in
    /// settings. Not among the checked-in fixtures.
    pub settings_descriptor: Option<Value>,
    pub play_history: Value,
    pub highlights: Value,
    pub devices: Value,
    pub storage: Value,
    pub session: Value,
    pub sessions: Value,
    pub launch: Value,
    pub signaling: Value,
    pub verdict: Value,
    pub errors: HashMap<String, Value>,
    /// File name (`<sha256>.<ext>`) to bytes.
    pub artwork: HashMap<String, Vec<u8>>,
}

/// Every JSON fixture file the fake reads, by name (without `.json`).
pub const FIXTURE_FILES: &[&str] = &[
    "login",
    "me",
    "apps-page-1",
    "apps-page-2",
    "profiles",
    "profile-preferences",
    "ui-preferences",
    "region-input",
    "play-history",
    "highlights",
    "devices",
    "storage",
    "session",
    "sessions",
    "launch",
    "signaling-token",
    "verdict",
];

impl Fixtures {
    fn load(dir: &Path) -> Result<Fixtures, String> {
        let read = |name: &str| -> Result<Value, String> {
            let path = dir.join(format!("{name}.json"));
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))
        };
        let mut errors = HashMap::new();
        let errors_dir = dir.join("errors");
        for entry in std::fs::read_dir(&errors_dir)
            .map_err(|error| format!("{}: {error}", errors_dir.display()))?
        {
            let path = entry.map_err(|error| error.to_string())?.path();
            let Some(name) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".json"))
            else {
                continue;
            };
            let text = std::fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let body = serde_json::from_str(&text)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            errors.insert(name.to_owned(), body);
        }
        let mut artwork = HashMap::new();
        let art_dir = dir.join("artwork");
        for entry in std::fs::read_dir(&art_dir)
            .map_err(|error| format!("{}: {error}", art_dir.display()))?
        {
            let path = entry.map_err(|error| error.to_string())?.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if routes::artwork_name_ok(name) {
                let bytes =
                    std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
                artwork.insert(name.to_owned(), bytes);
            }
        }
        Ok(Fixtures {
            login: read("login")?,
            me: read("me")?,
            apps_pages: vec![read("apps-page-1")?, read("apps-page-2")?],
            profiles: read("profiles")?,
            profile_preferences: read("profile-preferences")?,
            ui_preferences: read("ui-preferences")?,
            region_input: read("region-input")?,
            settings_descriptor: if dir.join("settings-descriptor.json").exists() {
                Some(read("settings-descriptor")?)
            } else {
                None
            },
            play_history: read("play-history")?,
            highlights: read("highlights")?,
            devices: read("devices")?,
            storage: read("storage")?,
            session: read("session")?,
            sessions: read("sessions")?,
            launch: read("launch")?,
            signaling: read("signaling-token")?,
            verdict: read("verdict")?,
            errors,
            artwork,
        })
    }
}

/// The self-signed leaf (DER), its PKCS#8 key (DER) and the leaf as PEM: read from `dir` when it
/// holds them, else made (and, with a `dir`, written there with mode 0600 for the key).
fn leaf(dir: Option<&Path>) -> Result<(Vec<u8>, Vec<u8>, String), String> {
    if let Some(dir) = dir {
        if let (Ok(cert), Ok(key), Ok(pem)) = (
            std::fs::read(dir.join("leaf.der")),
            std::fs::read(dir.join("leaf.key.der")),
            std::fs::read_to_string(dir.join("leaf.pem")),
        ) {
            return Ok((cert, key, pem));
        }
    }
    let mut params =
        rcgen::CertificateParams::new(vec!["127.0.0.1".to_owned(), "localhost".to_owned()])
            .map_err(|error| error.to_string())?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "fake-quasar");
    if dir.is_some() {
        // A kept leaf outlives a session: valid for a year from now.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        let year = |secs: u64| {
            let days = i64::try_from(secs / 86_400).unwrap_or(0);
            let date = chrono::DateTime::from_timestamp(days * 86_400, 0).unwrap_or_default();
            rcgen::date_time_ymd(
                chrono::Datelike::year(&date),
                u8::try_from(chrono::Datelike::month(&date)).unwrap_or(1),
                u8::try_from(chrono::Datelike::day(&date)).unwrap_or(1),
            )
        };
        params.not_before = year(now.saturating_sub(86_400));
        params.not_after = year(now + 365 * 86_400);
    }
    let key = rcgen::KeyPair::generate().map_err(|error| error.to_string())?;
    let cert = params
        .self_signed(&key)
        .map_err(|error| error.to_string())?;
    let out = (cert.der().to_vec(), key.serialize_der(), cert.pem());
    if let Some(dir) = dir {
        // The directory 0700, each file created 0600 (never readable by others, even briefly).
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            builder.mode(0o700);
        }
        builder
            .create(dir)
            .map_err(|error| format!("{}: {error}", dir.display()))?;
        let write = |name: &str, bytes: &[u8]| -> Result<(), String> {
            let path = dir.join(name);
            let mut open = std::fs::OpenOptions::new();
            open.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                open.mode(0o600);
            }
            let mut file = open
                .open(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            std::io::Write::write_all(&mut file, bytes)
                .map_err(|error| format!("{}: {error}", path.display()))
        };
        write("leaf.key.der", &out.1)?;
        write("leaf.der", &out.0)?;
        write("leaf.pem", out.2.as_bytes())?;
    }
    Ok(out)
}

/// Everything the routes share.
pub(crate) struct State {
    pub fixtures: Fixtures,
    pub token: String,
    pub cert_pem: String,
    /// `https://127.0.0.1:<port>`.
    pub origin: String,
    pub started: Instant,
    pub inner: Mutex<scenario::World>,
    /// The telemetry posted, checked against the contract (`GET /__fake/telemetry`).
    pub telemetry: Mutex<telemetry::Telemetry>,
    /// The generated catalogue in force, if any: it replaces the fixtures' library, play history,
    /// highlights and storage.
    pub catalogue: RwLock<Option<Arc<Catalogue>>>,
    pub network: Mutex<Network>,
    pub dice: network::Dice,
    pub art_store: artstore::ArtStore,
    pub real_cache: PathBuf,
    /// The `pyrowave` scenario's WebTransport agents (OF2-P).
    pub wt_agents: webtransport::Agents,
}

impl State {
    pub fn world(&self) -> std::sync::MutexGuard<'_, scenario::World> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn telemetry(&self) -> std::sync::MutexGuard<'_, telemetry::Telemetry> {
        self.telemetry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn catalogue(&self) -> Option<Arc<Catalogue>> {
        self.catalogue
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn network(&self) -> Network {
        *self.network.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `spec`'s catalogue, made (or `None` for the fixtures), without putting it in force: the
    /// fallible half of a change. `Ok(None)` when `spec` is already in force. Generating 5000 apps
    /// takes a moment; no lock is held while it runs. `Err` for a real catalogue when the cache
    /// has none, or is inside the repository.
    fn prepare_catalogue(
        &self,
        spec: Option<CatalogueSpec>,
    ) -> Result<Option<Option<Arc<Catalogue>>>, String> {
        if self.catalogue().map(|cat| cat.spec) == spec {
            return Ok(None);
        }
        let real = match spec {
            Some(spec) if spec.real => {
                sgdb::refuse_inside_repository("the real-catalogue cache", &self.real_cache)?;
                real::load(&self.real_cache)?
            }
            _ => Vec::new(),
        };
        Ok(Some(spec.map(|spec| {
            Arc::new(Catalogue::generate_with(spec, &real))
        })))
    }

    /// Put a prepared catalogue in force with its favourites, under one hold of both locks (the
    /// world's first, the order every route takes them in), so no request sees one without the
    /// other.
    fn install_catalogue(&self, catalogue: Option<Arc<Catalogue>>) {
        let favourites = match &catalogue {
            Some(cat) => cat.favourites.clone(),
            None => scenario::fixture_favourites(&self.fixtures),
        };
        let mut world = self.world();
        let mut slot = self
            .catalogue
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        *slot = catalogue;
        world.favourites = favourites;
    }

    /// Put `spec`'s catalogue in force (`None`: back to the fixtures), and reset the favourites to
    /// its own.
    pub fn set_catalogue(&self, spec: Option<CatalogueSpec>) -> Result<(), String> {
        if let Some(catalogue) = self.prepare_catalogue(spec)? {
            self.install_catalogue(catalogue);
        }
        Ok(())
    }

    /// Apply a `POST /__fake/scenario` body: the launch scenario (unless the body sets only the
    /// catalogue or the network), the account failure, the catalogue and the network knobs. All
    /// or nothing: every part is read and checked, and a catalogue made, before anything changes.
    /// Returns the scenario in force, as `GET /__fake/scenario` reports it.
    pub fn apply_scenario(&self, body: &Value) -> Result<Value, String> {
        let only_other = body.get("launch").is_none()
            && (body.get("catalogue").is_some()
                || body.get("network").is_some()
                || body.get("home_layout").is_some());
        let scenario = if only_other {
            None
        } else {
            Some(Scenario::from_json(body)?)
        };
        let account = AccountFailure::from_body(body)?;
        let home_layout = scenario::HomeLayoutScenario::from_body(body)?;
        let catalogue = match body.get("catalogue") {
            None => None,
            Some(Value::Null) => Some(None),
            Some(value) => Some(Some(CatalogueSpec::from_json(value)?)),
        };
        let network = match body.get("network") {
            None => None,
            Some(value) => Some(self.network().merged(value)?),
        };
        let catalogue = match catalogue {
            Some(spec) => self.prepare_catalogue(spec)?,
            None => None,
        };
        // Everything is valid: apply.
        if let Some(network) = network {
            *self.network.lock().unwrap_or_else(PoisonError::into_inner) = network;
        }
        if let Some(catalogue) = catalogue {
            self.install_catalogue(catalogue);
        }
        let mut world = self.world();
        if let Some(scenario) = scenario {
            world.set_scenario(scenario);
        }
        if let Some(account) = account {
            world.account = account;
        }
        if let Some(home_layout) = home_layout {
            world.home_layout = home_layout;
        }
        let (scenario, account, home_layout) =
            (world.scenario, world.account, world.home_layout.clone());
        drop(world);
        Ok(self.scenario_json(scenario, account, &home_layout))
    }

    /// The scenario as the control API reports it.
    pub fn scenario_json(
        &self,
        scenario: Scenario,
        account: AccountFailure,
        home_layout: &scenario::HomeLayoutScenario,
    ) -> Value {
        let mut out = scenario.to_json();
        out["account"] = account.name();
        out["home_layout"] = home_layout.reported();
        out["catalogue"] = self
            .catalogue()
            .map_or(Value::Null, |cat| cat.spec.to_json());
        out["network"] = self.network().to_json();
        out
    }
}

/// A running fake. Dropping it stops the server.
pub struct FakeQuasar {
    state: Arc<State>,
    tls_sha256: String,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeQuasar {
    /// Read the fixtures, make the certificate, bind `127.0.0.1:<port>` and serve on a thread of
    /// its own. Returns once the socket is listening.
    pub fn start(options: Options) -> Result<FakeQuasar, String> {
        let fixtures = Fixtures::load(&options.fixtures)?;
        let token = options
            .token
            .unwrap_or_else(|| format!("fake-{}", uuid::Uuid::new_v4().simple()));
        // Caches and the leaf's key stay out of the repository.
        sgdb::refuse_inside_repository("the art cache", &options.art_cache)?;
        if let Some(dir) = &options.tls_dir {
            sgdb::refuse_inside_repository("the TLS directory", dir)?;
        }
        if options.catalogue.is_some_and(|spec| spec.real) {
            sgdb::refuse_inside_repository("the real-catalogue cache", &options.real_cache)?;
        }
        let (der, key_der, cert_pem) = leaf(options.tls_dir.as_deref())?;
        let tls_sha256 = artwork::sha256_hex(&der);
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .with_no_client_auth()
        .with_single_cert(
            vec![rustls::pki_types::CertificateDer::from(der)],
            rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
                key_der,
            )),
        )
        .map_err(|error| error.to_string())?;

        let listener = std::net::TcpListener::bind(("127.0.0.1", options.port))
            .map_err(|error| format!("bind 127.0.0.1:{}: {error}", options.port))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| error.to_string())?;
        let port = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .port();
        let world = scenario::World::new(&fixtures);
        let state = Arc::new(State {
            fixtures,
            token,
            cert_pem,
            origin: format!("https://127.0.0.1:{port}"),
            started: Instant::now(),
            inner: Mutex::new(world),
            telemetry: Mutex::new(telemetry::Telemetry::default()),
            catalogue: RwLock::new(None),
            network: Mutex::new(options.network),
            dice: network::Dice::default(),
            art_store: artstore::ArtStore::new(options.art_cache, options.art_cache_max_mb),
            real_cache: options.real_cache,
            wt_agents: webtransport::Agents::default(),
        });
        state.set_catalogue(options.catalogue)?;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| error.to_string())?;
        let (shutdown, stop) = tokio::sync::oneshot::channel();
        let served = Arc::clone(&state);
        let (ready_tx, ready) = std::sync::mpsc::channel::<Result<(), String>>();
        let thread = std::thread::Builder::new()
            .name("fake-quasar".into())
            .spawn(move || {
                runtime.block_on(async move {
                    match tokio::net::TcpListener::from_std(listener) {
                        Ok(listener) => {
                            let _ = ready_tx.send(Ok(()));
                            routes::serve(listener, Arc::new(config), served, stop).await;
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error.to_string()));
                        }
                    }
                });
            })
            .map_err(|error| error.to_string())?;
        ready
            .recv()
            .map_err(|_| "the server thread ended before it listened".to_owned())??;
        Ok(FakeQuasar {
            state,
            tls_sha256,
            shutdown: Some(shutdown),
            thread: Some(thread),
        })
    }

    /// `https://127.0.0.1:<port>`.
    pub fn api(&self) -> &str {
        &self.state.origin
    }

    /// Lowercase hex SHA-256 of the leaf's DER: `PHOTON_DEV_TLS_SHA256`.
    pub fn tls_sha256(&self) -> &str {
        &self.tls_sha256
    }

    /// The bearer token sign-in returns: `PHOTON_DEV_TOKEN`.
    pub fn token(&self) -> &str {
        &self.state.token
    }

    /// The leaf, PEM (what `GET /v1/tls/certificate.pem` serves).
    pub fn certificate_pem(&self) -> &str {
        &self.state.cert_pem
    }

    /// The line the binary prints: `{"api", "tls_sha256", "token"}`.
    pub fn announcement(&self) -> String {
        serde_json::json!({
            "api": self.api(), "tls_sha256": self.tls_sha256(), "token": self.token(),
        })
        .to_string()
    }

    /// Set the launch scenario, as `POST /__fake/scenario` does. The body is
    /// `{"launch": "<name>", "fail_after_ms": n?, "account": "<name>"?}`; `account` is left as it
    /// is when the body has no such key.
    pub fn set_scenario(&self, body: &Value) -> Result<(), String> {
        self.state.apply_scenario(body).map(drop)
    }

    /// A session of `app_id` this account left running `running_for` ago, as `POST /__fake/live`
    /// adds one (U9's Continue playing). `grace_expired`: resuming it is refused (`409`). Returns
    /// its id.
    pub fn add_live_session(
        &self,
        app_id: uuid::Uuid,
        running_for: std::time::Duration,
        grace_expired: bool,
    ) -> uuid::Uuid {
        self.state
            .world()
            .add_live(app_id, running_for, grace_expired)
    }

    /// The request log so far, oldest first.
    pub fn requests(&self) -> Vec<LoggedRequest> {
        self.state.world().log.clone()
    }

    /// The telemetry posted so far, checked against the contract: `GET /__fake/telemetry`'s body
    /// (`telemetry`).
    pub fn telemetry(&self) -> serde_json::Value {
        self.state.telemetry().to_json()
    }

    /// Every app id the library lists (the catalogue's when one is in force), in page order.
    pub fn app_ids(&self) -> Vec<String> {
        if let Some(cat) = self.state.catalogue() {
            return cat
                .items
                .iter()
                .filter_map(|item| item["id"].as_str().map(str::to_owned))
                .collect();
        }
        self.state
            .fixtures
            .apps_pages
            .iter()
            .flat_map(|page| page["items"].as_array().cloned().unwrap_or_default())
            .filter_map(|item| item["id"].as_str().map(str::to_owned))
            .collect()
    }
}

impl Drop for FakeQuasar {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
