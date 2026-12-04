//! The real-catalogue fetcher (`fake-quasar-sgdb`): Steam's top-selling games and their
//! SteamGridDB artwork, kept in a local dev cache OUTSIDE the repository, for the catalogue mode's
//! `--real` variant (`crate::real`).
//!
//! - **The list.** Steam's store search, top sellers, games only (`category1=998`), 100 a page:
//!   name and appid in rank order. (`ISteamApps/GetAppList/v2` is gone, and its successor needs a
//!   Steam key; the search gives popularity order besides.) `--details` adds each title's genres,
//!   release date, developer, publisher and controller support from `store/api/appdetails`, slowly
//!   (the store allows about 200 a five minutes).
//! - **The art.** SteamGridDB API v2 by Steam appid, as Quasar's artwork service resolves it: a
//!   600×900 grid (the cover), a hero, a logo and an icon, static only, downloaded from its CDN.
//! - **The key.** Read from a file (`--key-file` or `SGDB_API_KEY_FILE`), sent only to the API
//!   host as a bearer token, never to the CDN, never printed: every line this module writes goes
//!   through [`Masker`].
//! - **Polite and resumable.** One request at a time with a pause between (`--rate-ms`), `429`
//!   honoured, and an app whose `manifest.json` exists is done: a second run picks up where the
//!   first stopped.
//!
//! The cache: `catalogue.json` (the list) and `<appid>/{manifest.json, cover.*, hero.*, logo.*,
//! icon.*}`. Real names and art never enter the repository, a bundle or a committed snapshot.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::artwork::{sha256_hex, ArtKind};

/// The default cache: `~/Library/Caches/photon-dev/sgdb` (macOS), `~/.cache/photon-dev/sgdb`
/// elsewhere.
pub fn default_cache_dir() -> PathBuf {
    let home = std::env::var_os("HOME").map_or_else(std::env::temp_dir, PathBuf::from);
    if cfg!(target_os = "macos") {
        home.join("Library/Caches/photon-dev/sgdb")
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map_or_else(|| home.join(".cache"), PathBuf::from)
            .join("photon-dev/sgdb")
    }
}

/// The repository this crate is built from: a cache must not be inside it.
pub fn repository_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// `path` made absolute (against the current directory) with `.` and `..` resolved lexically,
/// so `<outside>/../<repo>/x` is judged by where it lands.
pub fn normalise(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut out = PathBuf::new();
    for part in absolute.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `path` normalised, then its nearest existing ancestor resolved (symlinks, `/private/tmp`) and
/// the rest appended: a directory that does not exist yet is judged where it would be.
fn resolved(path: &Path) -> PathBuf {
    let path = normalise(path);
    let mut probe = path.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(found) = probe.canonicalize() {
            return rest
                .into_iter()
                .rev()
                .fold(found, |acc, part| acc.join(part));
        }
        match (probe.file_name().map(ToOwned::to_owned), probe.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                probe = parent.to_path_buf();
            }
            _ => return path,
        }
    }
}

/// The repositories a path must stay out of: the one this crate was built from, and the one the
/// current directory is in (`git rev-parse --show-toplevel`), when there is one.
fn repositories() -> Vec<PathBuf> {
    let mut roots = vec![resolved(&repository_root())];
    if let Ok(out) = std::process::Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .stderr(std::process::Stdio::null())
        .output()
    {
        let top = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if out.status.success() && !top.is_empty() {
            roots.push(resolved(Path::new(&top)));
        }
    }
    roots
}

/// Whether `dir` is inside the repository (where real names and art, keys and caches must never
/// go).
pub fn inside_repository(dir: &Path) -> bool {
    let dir = resolved(dir);
    repositories().iter().any(|root| dir.starts_with(root))
}

/// `Err` naming `what` when `dir` is inside the repository.
pub fn refuse_inside_repository(what: &str, dir: &Path) -> Result<(), String> {
    if inside_repository(dir) {
        Err(format!(
            "{what} {} is inside the repository; keep it outside (caches, keys and real art are \
             never committed)",
            dir.display()
        ))
    } else {
        Ok(())
    }
}

/// What to fetch.
#[derive(Debug, Clone)]
pub struct Config {
    /// How many games (at most [`crate::catalogue::MAX_APPS`]).
    pub apps: usize,
    pub cache: PathBuf,
    /// The SteamGridDB key's file; `None`: the list only.
    pub key_file: Option<PathBuf>,
    /// Also fetch each title's store facts (`appdetails`).
    pub details: bool,
    /// Fetch the list again even when the cache has enough.
    pub refresh: bool,
    /// The store's origin (tests point it at a mock).
    pub store: String,
    /// SteamGridDB's API base, `…/api/v2`.
    pub sgdb_api: String,
    /// Hosts artwork may be downloaded from.
    pub cdn_hosts: Vec<String>,
    /// The pause between two SteamGridDB requests.
    pub sgdb_interval: Duration,
    /// The pause between two store requests.
    pub store_interval: Duration,
    /// The first wait before a transient failure is retried (doubled each time, three tries).
    pub retry_base: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            apps: 500,
            cache: default_cache_dir(),
            key_file: None,
            details: false,
            refresh: false,
            store: "https://store.steampowered.com".to_owned(),
            sgdb_api: "https://www.steamgriddb.com/api/v2".to_owned(),
            cdn_hosts: vec!["cdn2.steamgriddb.com".to_owned()],
            sgdb_interval: Duration::from_millis(350),
            store_interval: Duration::from_millis(1500),
            retry_base: Duration::from_secs(2),
        }
    }
}

/// Replaces the key wherever it would appear in a line about to be written.
#[derive(Clone)]
pub struct Masker(Option<String>);

impl Masker {
    pub fn mask(&self, text: &str) -> String {
        match &self.0 {
            Some(key) if !key.is_empty() => text.replace(key.as_str(), "<redacted>"),
            _ => text.to_owned(),
        }
    }
}

impl std::fmt::Debug for Masker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Masker(<redacted>)")
    }
}

/// Read the key: the file's first line, trimmed. The error never quotes the file's content.
pub fn read_key(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("the key file {}: {}", path.display(), error.kind()))?;
    let key = text.lines().next().unwrap_or_default().trim().to_owned();
    if key.is_empty() {
        return Err(format!("the key file {} is empty", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.permissions().mode() & 0o077 != 0 {
                return Err(format!(
                    "the key file {} is readable by others; chmod 600 it",
                    path.display()
                ));
            }
        }
    }
    Ok(key)
}

/// One entry of `catalogue.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedApp {
    pub appid: u64,
    pub name: String,
    /// `appdetails`' facts, when fetched.
    pub details: Option<Value>,
}

/// The fetcher. Every line it writes goes through the masker.
pub struct Fetcher<'a> {
    config: Config,
    http: reqwest::blocking::Client,
    key: Option<String>,
    masker: Masker,
    out: &'a mut dyn Write,
    last_sgdb: Option<Instant>,
    last_store: Option<Instant>,
    /// Titles left without a manifest by a transient failure this run.
    retry_later: usize,
}

/// Why a run stopped early.
#[derive(Debug)]
pub enum Stop {
    /// The key was refused (`401`/`403`): nothing more will work.
    KeyRefused,
    Other(String),
}

/// What one crop came to.
#[derive(Debug)]
enum Crop {
    /// Kept: its manifest entry.
    Got(Value),
    /// SteamGridDB has none, or what it has is not an image this route serves: final.
    None,
    /// The network, a `5xx` or a `429` that would not clear: try again on a later run.
    Transient(String),
}

/// The most a JSON answer may weigh, and an image.
pub const JSON_CAP: u64 = 8 << 20;
pub const IMAGE_CAP: u64 = 32 << 20;

/// The body, refused when it is bigger than `cap`: by its `Content-Length` before reading, and
/// by reading at most `cap + 1` bytes whatever the header said.
pub fn read_capped(response: reqwest::blocking::Response, cap: u64) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|length| length > cap) {
        return Err(format!("the answer is over {cap} bytes"));
    }
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut std::io::Read::take(response, cap + 1), &mut bytes)
        .map_err(|error| format!("reading the answer: {error}"))?;
    if bytes.len() as u64 > cap {
        return Err(format!("the answer is over {cap} bytes"));
    }
    Ok(bytes)
}

/// A JSON body of at most [`JSON_CAP`].
fn json_capped(response: reqwest::blocking::Response) -> Result<Value, String> {
    let bytes = read_capped(response, JSON_CAP)?;
    serde_json::from_slice(&bytes).map_err(|error| format!("not JSON: {error}"))
}

/// Whether a bearer token may go to `url`: https, or plain http to this machine (a test's mock).
pub fn bearer_allowed(url: &str) -> bool {
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    let host = rest
        .split(['/', '?'])
        .next()
        .unwrap_or_default()
        .rsplit_once(':')
        .map_or(
            rest.split(['/', '?']).next().unwrap_or_default(),
            |(host, _)| host,
        );
    scheme == "https" || (scheme == "http" && matches!(host, "127.0.0.1" | "localhost" | "[::1]"))
}

impl<'a> Fetcher<'a> {
    pub fn new(config: Config, out: &'a mut dyn Write) -> Result<Fetcher<'a>, String> {
        let key = config.key_file.as_deref().map(read_key).transpose()?;
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|error| error.to_string())?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let http = reqwest::blocking::Client::builder()
            .use_preconfigured_tls(tls)
            .user_agent("fake-quasar-dev-fetcher/0 (local test catalogue)")
            .timeout(Duration::from_secs(60))
            // A redirect could carry the bearer elsewhere: none followed.
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        let masker = Masker(key.clone());
        Ok(Fetcher {
            config,
            http,
            key,
            masker,
            out,
            last_sgdb: None,
            last_store: None,
            retry_later: 0,
        })
    }

    fn say(&mut self, line: &str) {
        let line = self.masker.mask(line);
        let _ = writeln!(self.out, "{line}");
    }

    fn pause(last: &mut Option<Instant>, interval: Duration) {
        if let Some(at) = *last {
            let since = at.elapsed();
            if since < interval {
                std::thread::sleep(interval - since);
            }
        }
        *last = Some(Instant::now());
    }

    /// The whole run: the list (when the cache lacks it), the details, the art.
    pub fn run(&mut self) -> Result<(), String> {
        refuse_inside_repository("the cache", &self.config.cache)?;
        if self.key.is_some() && !bearer_allowed(&self.config.sgdb_api) {
            return Err(format!(
                "{} is neither https nor this machine: the key is not sent there",
                self.config.sgdb_api
            ));
        }
        std::fs::create_dir_all(&self.config.cache)
            .map_err(|error| format!("{}: {error}", self.config.cache.display()))?;
        let mut list = self.list()?;
        if self.config.details {
            self.details(&mut list)?;
        }
        if self.key.is_some() {
            match self.art(&list) {
                Ok(()) => {}
                Err(Stop::KeyRefused) => {
                    return Err("SteamGridDB refused the key (401/403); check the key file".into())
                }
                Err(Stop::Other(error)) => return Err(self.masker.mask(&error)),
            }
        } else {
            self.say("no key file: the list only (pass --key-file or SGDB_API_KEY_FILE for art)");
        }
        Ok(())
    }

    fn catalogue_path(&self) -> PathBuf {
        self.config.cache.join("catalogue.json")
    }

    /// The cached list, if any.
    pub fn cached_list(cache: &Path) -> Vec<ListedApp> {
        let Ok(text) = std::fs::read_to_string(cache.join("catalogue.json")) else {
            return Vec::new();
        };
        let Ok(body) = serde_json::from_str::<Value>(&text) else {
            return Vec::new();
        };
        body["apps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|app| {
                Some(ListedApp {
                    appid: app["appid"].as_u64()?,
                    name: app["name"].as_str()?.to_owned(),
                    details: app.get("details").filter(|d| d.is_object()).cloned(),
                })
            })
            .collect()
    }

    fn save_list(&self, list: &[ListedApp]) -> Result<(), String> {
        let apps: Vec<Value> = list
            .iter()
            .map(|app| {
                let mut entry = json!({"appid": app.appid, "name": app.name});
                if let Some(details) = &app.details {
                    entry["details"] = details.clone();
                }
                entry
            })
            .collect();
        let body = json!({
            "source": "Steam store search, top sellers, games only",
            "fetched_at": chrono::Utc::now().to_rfc3339(),
            "apps": apps,
        });
        write_atomic(
            &self.catalogue_path(),
            serde_json::to_string_pretty(&body)
                .unwrap_or_default()
                .as_bytes(),
        )
    }

    /// Steam's top sellers (games), `apps` of them, from the cache when it has enough.
    fn list(&mut self) -> Result<Vec<ListedApp>, String> {
        let cached = Fetcher::cached_list(&self.config.cache);
        if !self.config.refresh && cached.len() >= self.config.apps {
            self.say(&format!("list: {} games cached", cached.len()));
            return Ok(cached);
        }
        let mut list: Vec<ListedApp> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut start = 0;
        while list.len() < self.config.apps {
            let url = format!(
                "{}/search/results/?filter=topsellers&category1=998&json=1&start={start}&count=100",
                self.config.store
            );
            Fetcher::pause(&mut self.last_store, self.config.store_interval);
            let response = self
                .http
                .get(&url)
                .send()
                .map_err(|error| format!("the store's search: {error}"))?;
            if !response.status().is_success() {
                return Err(format!("the store's search answered {}", response.status()));
            }
            let body =
                json_capped(response).map_err(|error| format!("the store's search: {error}"))?;
            let items = body["items"].as_array().cloned().unwrap_or_default();
            if items.is_empty() {
                break;
            }
            for item in items {
                let (Some(name), Some(logo)) = (item["name"].as_str(), item["logo"].as_str())
                else {
                    continue;
                };
                // Only `…/apps/<appid>/…` (a bundle or a package has another path).
                let Some(appid) = appid_from_url(logo) else {
                    continue;
                };
                if seen.insert(appid) && list.len() < self.config.apps {
                    let details = cached
                        .iter()
                        .find(|app| app.appid == appid)
                        .and_then(|app| app.details.clone());
                    list.push(ListedApp {
                        appid,
                        name: name.to_owned(),
                        details,
                    });
                }
            }
            start += 100;
            self.say(&format!("list: {} games", list.len()));
            if start > 20_000 {
                break;
            }
        }
        self.save_list(&list)?;
        Ok(list)
    }

    /// Each listed title's store facts, saved every 25 so a stopped run keeps them.
    fn details(&mut self, list: &mut [ListedApp]) -> Result<(), String> {
        let todo: Vec<usize> = (0..list.len())
            .filter(|&at| list[at].details.is_none())
            .collect();
        for (done, at) in todo.iter().enumerate() {
            let appid = list[*at].appid;
            let url = format!(
                "{}/api/appdetails?appids={appid}&filters=basic,genres,release_date,developers,publishers",
                self.config.store
            );
            let mut tries = 0;
            let body = loop {
                Fetcher::pause(&mut self.last_store, self.config.store_interval);
                let response = self.http.get(&url).send();
                match response {
                    Ok(response) if response.status() == 429 || response.status() == 403 => {
                        tries += 1;
                        if tries > 5 {
                            self.save_list(list)?;
                            return Err(
                                "the store keeps refusing appdetails (429); try later".into()
                            );
                        }
                        self.say("details: the store asks to slow down; waiting 60 s");
                        std::thread::sleep(Duration::from_secs(60));
                    }
                    Ok(response) if response.status().is_success() => match json_capped(response) {
                        Ok(body) => break body,
                        Err(error) => {
                            self.say(&format!("details: {appid}: {error}"));
                            break Value::Null;
                        }
                    },
                    // A server or network failure is not "no facts": keep what is done and stop,
                    // so the next run asks again.
                    Ok(response) if response.status().is_server_error() => {
                        self.save_list(list)?;
                        return Err(format!(
                            "details: {appid}: the store answered {}; run again to resume",
                            response.status()
                        ));
                    }
                    Ok(response) => {
                        self.say(&format!("details: {appid}: {}", response.status()));
                        break Value::Null;
                    }
                    Err(error) => {
                        self.save_list(list)?;
                        return Err(format!("details: {appid}: {error}; run again to resume"));
                    }
                }
            };
            let data = &body[appid.to_string()]["data"];
            list[*at].details = Some(store_facts(data));
            if done % 25 == 24 {
                self.save_list(list)?;
                self.say(&format!("details: {}/{}", done + 1, todo.len()));
            }
        }
        self.save_list(list)
    }

    /// The four crops of every listed app without a manifest.
    fn art(&mut self, list: &[ListedApp]) -> Result<(), Stop> {
        let total = list.len();
        for (index, app) in list.iter().enumerate() {
            let dir = self.config.cache.join(app.appid.to_string());
            if dir.join("manifest.json").is_file() {
                continue;
            }
            std::fs::create_dir_all(&dir).map_err(|e| Stop::Other(e.to_string()))?;
            let mut manifest =
                json!({"appid": app.appid, "fetched_at": chrono::Utc::now().to_rfc3339()});
            let mut got = Vec::new();
            let mut transient = Vec::new();
            for kind in [ArtKind::Cover, ArtKind::Hero, ArtKind::Logo, ArtKind::Icon] {
                let entry = match self.crop(app.appid, kind, &dir)? {
                    Crop::Got(entry) => {
                        got.push(crop_name(kind));
                        entry
                    }
                    Crop::None => Value::Null,
                    Crop::Transient(why) => {
                        transient.push(format!("{} ({why})", crop_name(kind)));
                        Value::Null
                    }
                };
                manifest[crop_name(kind)] = entry;
            }
            // A transient failure is not "SteamGridDB has none": no manifest, so the next run
            // asks again.
            if !transient.is_empty() {
                self.retry_later += 1;
                self.say(&format!(
                    "art: [{}/{total}] {}: {} failed for now; asked again on the next run",
                    index + 1,
                    app.appid,
                    transient.join(", ")
                ));
                continue;
            }
            write_atomic(
                &dir.join("manifest.json"),
                serde_json::to_string_pretty(&manifest)
                    .unwrap_or_default()
                    .as_bytes(),
            )
            .map_err(Stop::Other)?;
            self.say(&format!(
                "art: [{}/{total}] {}: {}",
                index + 1,
                app.appid,
                if got.is_empty() {
                    "none".to_owned()
                } else {
                    got.join(" ")
                }
            ));
        }
        if self.retry_later > 0 {
            self.say(&format!(
                "art: {} titles had a transient failure; run again to finish them",
                self.retry_later
            ));
        }
        Ok(())
    }

    /// One crop: ask the API, download the first static image, keep it. `null` when SteamGridDB has
    /// none (or the download is not an image this route serves).
    fn crop(&mut self, appid: u64, kind: ArtKind, dir: &Path) -> Result<Crop, Stop> {
        let query = match kind {
            ArtKind::Cover => {
                "grids/steam/{id}?dimensions=600x900&types=static&mimes=image/png,image/jpeg,image/webp"
            }
            ArtKind::Hero => "heroes/steam/{id}?types=static&mimes=image/png,image/jpeg,image/webp",
            ArtKind::Logo => "logos/steam/{id}?types=static&mimes=image/png,image/webp",
            ArtKind::Icon => "icons/steam/{id}?types=static&mimes=image/png",
        }
        .replace("{id}", &appid.to_string());
        let url = format!("{}/{query}", self.config.sgdb_api);
        let key = self.key.clone().unwrap_or_default();
        let name = crop_name(kind);
        let mut tries = 0u32;
        let body: Value = loop {
            Fetcher::pause(&mut self.last_sgdb, self.config.sgdb_interval);
            let failure = match self.http.get(&url).bearer_auth(&key).send() {
                Err(error) => format!("{error}"),
                Ok(response) => match response.status().as_u16() {
                    200 => match json_capped(response) {
                        Ok(body) => break body,
                        Err(error) => return Ok(Crop::Transient(error)),
                    },
                    401 | 403 => return Err(Stop::KeyRefused),
                    429 | 503 => {
                        let wait = response
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|v| v.parse::<u64>().ok())
                            .map(|secs| Duration::from_secs(secs.min(300)));
                        if let Some(wait) = wait.filter(|_| tries < 6) {
                            tries += 1;
                            self.say(&format!(
                                "art: SteamGridDB asks to slow down; waiting {} s",
                                wait.as_secs()
                            ));
                            std::thread::sleep(wait);
                            continue;
                        }
                        format!("{}", response.status())
                    }
                    status if status >= 500 => format!("{}", response.status()),
                    // 404 and every other refusal: SteamGridDB has none for this title.
                    _ => return Ok(Crop::None),
                },
            };
            tries += 1;
            if tries >= 3 {
                self.say(&format!("art: {appid} {name}: {failure}"));
                return Ok(Crop::Transient(failure));
            }
            std::thread::sleep(self.config.retry_base * 2u32.pow(tries - 1));
        };
        let Some(image) = body["data"].as_array().and_then(|images| images.first()) else {
            return Ok(Crop::None);
        };
        let Some(source) = image["url"].as_str() else {
            return Ok(Crop::None);
        };
        if !self.cdn_allowed(source) {
            self.say(&format!("art: {appid} {name}: not a CDN URL, skipped"));
            return Ok(Crop::None);
        }
        // The CDN gets no key. A network failure or a 5xx is retried with a backoff.
        let mut tries = 0u32;
        let bytes = loop {
            Fetcher::pause(&mut self.last_sgdb, self.config.sgdb_interval);
            let failure = match self.http.get(source).send() {
                Err(error) => format!("{error}"),
                Ok(response) if response.status().is_success() => {
                    match read_capped(response, IMAGE_CAP) {
                        Ok(bytes) => break bytes,
                        // Too big: not an image this route serves, whatever a retry says.
                        Err(error) => {
                            self.say(&format!("art: {appid} {name}: {error}"));
                            return Ok(Crop::None);
                        }
                    }
                }
                Ok(response) if response.status().is_server_error() || response.status() == 429 => {
                    format!("the CDN answered {}", response.status())
                }
                Ok(_) => return Ok(Crop::None),
            };
            tries += 1;
            if tries >= 3 {
                self.say(&format!("art: {appid} {name}: {failure}"));
                return Ok(Crop::Transient(failure));
            }
            std::thread::sleep(self.config.retry_base * 2u32.pow(tries - 1));
        };
        let Some(extension) = sniff(&bytes) else {
            return Ok(Crop::None);
        };
        let file = format!("{name}.{extension}");
        write_atomic(&dir.join(&file), &bytes).map_err(Stop::Other)?;
        Ok(Crop::Got(json!({
            "file": file,
            "sha256": sha256_hex(&bytes),
            "source": source,
            "sgdb_id": image["id"],
            "author": image["author"]["name"],
        })))
    }

    fn cdn_allowed(&self, url: &str) -> bool {
        let Some((scheme, rest)) = url.split_once("://") else {
            return false;
        };
        let host = rest.split(['/', ':', '?']).next().unwrap_or_default();
        let api_host = self
            .config
            .sgdb_api
            .split_once("://")
            .map(|(_, rest)| rest.split(['/', ':']).next().unwrap_or_default())
            .unwrap_or_default();
        // https to the CDN; plain http only to the API's own host when that is local (tests).
        (scheme == "https" && self.config.cdn_hosts.iter().any(|allowed| allowed == host))
            || (host == api_host && host == "127.0.0.1")
    }
}

/// The crop's name in the cache and the manifest.
pub fn crop_name(kind: ArtKind) -> &'static str {
    match kind {
        ArtKind::Cover => "cover",
        ArtKind::Hero => "hero",
        ArtKind::Logo => "logo",
        ArtKind::Icon => "icon",
    }
}

/// `…/apps/<appid>/…` in a store asset URL.
pub fn appid_from_url(url: &str) -> Option<u64> {
    let (_, rest) = url.split_once("/apps/")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let next = rest[digits.len()..].chars().next();
    if digits.is_empty() || next != Some('/') {
        return None;
    }
    digits.parse().ok().filter(|appid| *appid > 0)
}

/// The facts the contract's `AppListItem` carries, from an `appdetails` `data` object.
pub fn store_facts(data: &Value) -> Value {
    let join = |field: &str| -> Value {
        let names: Vec<&str> = data[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if names.is_empty() {
            Value::Null
        } else {
            json!(names.join(", "))
        }
    };
    let mut genres: Vec<&str> = Vec::new();
    for genre in data["genres"].as_array().into_iter().flatten() {
        if let Some(name) = genre["description"].as_str() {
            if !genres.contains(&name) {
                genres.push(name);
            }
        }
    }
    json!({
        "genres": genres,
        "developer": join("developers"),
        "publisher": join("publishers"),
        "release_date": data["release_date"]["date"].as_str().filter(|d| !d.is_empty()),
        "controller_support": match data["controller_support"].as_str() {
            Some("full") => json!("full"),
            Some("partial") => json!("partial"),
            _ => Value::Null,
        },
    })
}

/// `jpg`, `png` or `webp` by the bytes; `None` for anything else.
pub fn sniff(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let temp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&temp, bytes).map_err(|error| format!("{}: {error}", temp.display()))?;
    std::fs::rename(&temp, path).map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appids_come_from_app_asset_urls_only() {
        assert_eq!(
            appid_from_url(
                "https://x.example/store_item_assets/steam/apps/1172470/abc/capsule.jpg"
            ),
            Some(1_172_470)
        );
        assert_eq!(
            appid_from_url("https://x.example/steam/bundles/123/capsule.jpg"),
            None
        );
        assert_eq!(
            appid_from_url("https://x.example/steam/apps/12a/capsule.jpg"),
            None
        );
    }

    #[test]
    fn the_masker_hides_the_key() {
        let masker = Masker(Some("sekret-123".into()));
        assert_eq!(masker.mask("bearer sekret-123!"), "bearer <redacted>!");
        assert_eq!(format!("{masker:?}"), "Masker(<redacted>)");
    }

    #[test]
    fn the_repository_is_no_place_for_the_cache() {
        let root = repository_root();
        assert!(inside_repository(&root.join("fixtures/sgdb")));
        assert!(inside_repository(&root.join("target/not-yet/made")));
        assert!(!inside_repository(&default_cache_dir()));
        // `..` is resolved before the ancestor walk: in by way of out, and out by way of in.
        let outside = std::env::temp_dir().join("fake-quasar-outside");
        let back_in = outside.join("..").join(
            std::iter::repeat_n("..", outside.components().count() + 2)
                .collect::<PathBuf>()
                .join(normalise(&root).strip_prefix("/").unwrap_or(&root)),
        );
        assert!(
            inside_repository(&back_in.join("cache")),
            "{}",
            back_in.display()
        );
        assert!(!inside_repository(
            &root.join("..").join("..").join("elsewhere-cache")
        ));
        assert!(refuse_inside_repository("the art cache", &root.join("x")).is_err());
        assert!(refuse_inside_repository("the art cache", &outside).is_ok());
    }

    #[test]
    fn the_bearer_goes_to_https_or_this_machine_only() {
        assert!(bearer_allowed("https://www.steamgriddb.com/api/v2"));
        assert!(bearer_allowed("http://127.0.0.1:5000/api/v2"));
        assert!(bearer_allowed("http://localhost/api"));
        assert!(!bearer_allowed("http://www.steamgriddb.com/api/v2"));
        assert!(!bearer_allowed("http://127.0.0.1.example/api"));
        assert!(!bearer_allowed("ftp://127.0.0.1/"));
    }
}
