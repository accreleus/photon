//! Everything this shell keeps on disk: the server list, each server's transport-trust
//! decision, this device's stable key, and the bearer tokens the policy mints.
//!
//! Nothing here is policy. The core owns what a token *means* — attaching it, watching it
//! expire, dropping it on sign-out; the shell only persists it between runs, because a
//! credential store is a platform facility no shared policy can own (see
//! `player::SessionToken`'s doc comment).
//!
//! ## Where the token lives, and why that is weaker than macOS
//!
//! The macOS shell puts tokens in the Keychain. Linux has no equivalent that is guaranteed to
//! exist: the Secret Service API needs a running keyring daemon and a session bus, neither of
//! which a headless Wayland session (or the `weston --backend=headless-backend.so` verification
//! run) has. Rather than fail to sign in on the machines this ticket must run on, tokens go to
//! `$XDG_CONFIG_HOME/photon/tokens.json` with mode `0600`, and **passwords are never persisted
//! at all**. Wiring the Secret Service in as the preferred store, with this file as the
//! fallback, is a follow-up — see `shells/linux/README.md`.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The current on-disk schema revision. Bumped when a field's meaning changes; additive fields
/// do not need it, because every optional field below decodes from an older file.
const SCHEMA_VERSION: u32 = 1;

/// One saved control plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEntry {
    pub id: Uuid,
    pub name: String,
    /// Base URL, no trailing slash, e.g. `https://10.0.0.5:8443`.
    pub url: String,
    /// The player's explicit acknowledgement that this server is reached over plain HTTP.
    /// Meaningless — and ignored — for an `https` URL.
    #[serde(default)]
    pub allows_insecure_http: bool,
    /// Lowercase hex SHA-256 of the DER leaf certificate the player chose to trust. When set,
    /// it is the **only** thing trusted for this server: the CA chain is not consulted (see
    /// [`crate::tls`]).
    #[serde(default)]
    pub pinned_sha256: Option<String>,
}

impl ServerEntry {
    pub fn new(name: impl Into<String>, url: impl Into<String>) -> Self {
        ServerEntry {
            id: Uuid::new_v4(),
            name: name.into(),
            url: url.into(),
            allows_insecure_http: false,
            pinned_sha256: None,
        }
    }

    pub fn is_https(&self) -> bool {
        // ASCII case-insensitive, matching the core's credential guard
        // (`CredentialTransport::from_base_url`).
        self.url
            .get(..8)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ServersFile {
    version: u32,
    /// This device's stable identifier. It binds the minted token to the device and names the
    /// capability probe native profile lift resolves against; a client that omits it can only
    /// ever be floored to constrained baseline.
    device_key: Uuid,
    active: Option<Uuid>,
    servers: Vec<ServerEntry>,
}

impl Default for ServersFile {
    fn default() -> Self {
        ServersFile {
            version: SCHEMA_VERSION,
            device_key: Uuid::new_v4(),
            active: None,
            servers: Vec::new(),
        }
    }
}

/// The bearer token a shell keeps between runs, mirroring `player::SessionToken`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredToken {
    pub access_token: String,
    #[serde(default)]
    pub expires_at_unix_ms: Option<i64>,
}

/// The saved server list plus the token store, both rooted at the same config directory.
#[derive(Debug)]
pub struct Store {
    directory: PathBuf,
    servers: ServersFile,
    tokens: BTreeMap<Uuid, StoredToken>,
    /// Set when this process created a dev-injected server (`PHOTON_DEV_*`), so termination
    /// removes exactly that entry and never a player-created one that shares its URL.
    injected: Option<Uuid>,
}

impl Store {
    /// Load from `$XDG_CONFIG_HOME/photon` (falling back to `$HOME/.config/photon`).
    ///
    /// A missing or unreadable file yields an empty store rather than an error: a first run has
    /// no file, and a corrupt one must not make the app unstartable. A decode failure is
    /// reported so the caller can surface it once, not swallowed.
    pub fn load() -> (Store, Vec<String>) {
        let mut warnings = Vec::new();
        let directory = config_directory();

        let servers = match read_json::<ServersFile>(&directory.join("servers.json")) {
            Ok(Some(file)) => file,
            Ok(None) => ServersFile::default(),
            Err(error) => {
                warnings.push(format!("could not read the saved server list: {error}"));
                ServersFile::default()
            }
        };
        let tokens = match read_json::<BTreeMap<Uuid, StoredToken>>(&directory.join("tokens.json"))
        {
            Ok(Some(map)) => map,
            Ok(None) => BTreeMap::new(),
            Err(error) => {
                warnings.push(format!("could not read the saved sign-ins: {error}"));
                BTreeMap::new()
            }
        };

        (
            Store {
                directory,
                servers,
                tokens,
                injected: None,
            },
            warnings,
        )
    }

    pub fn device_key(&self) -> String {
        self.servers.device_key.to_string()
    }

    pub fn servers(&self) -> &[ServerEntry] {
        &self.servers.servers
    }

    pub fn active_id(&self) -> Option<Uuid> {
        self.servers.active
    }

    pub fn active(&self) -> Option<&ServerEntry> {
        let id = self.servers.active?;
        self.servers.servers.iter().find(|entry| entry.id == id)
    }

    pub fn entry(&self, id: Uuid) -> Option<&ServerEntry> {
        self.servers.servers.iter().find(|entry| entry.id == id)
    }

    /// Add (or replace, by id) a server and persist.
    pub fn add(&mut self, entry: ServerEntry) -> Result<(), String> {
        match self
            .servers
            .servers
            .iter_mut()
            .find(|existing| existing.id == entry.id)
        {
            Some(existing) => *existing = entry,
            None => self.servers.servers.push(entry),
        }
        self.write_servers()
    }

    pub fn set_active(&mut self, id: Option<Uuid>) -> Result<(), String> {
        self.servers.active = id;
        self.write_servers()
    }

    /// Remove a server, its token, and — when it was the active one — promote the first
    /// remaining entry so the app always has somewhere to go.
    pub fn remove(&mut self, id: Uuid) -> Result<(), String> {
        self.servers.servers.retain(|entry| entry.id != id);
        self.tokens.remove(&id);
        if self.servers.active == Some(id) {
            self.servers.active = self.servers.servers.first().map(|entry| entry.id);
        }
        if self.injected == Some(id) {
            self.injected = None;
        }
        self.write_tokens()?;
        self.write_servers()
    }

    /// Record the certificate the player chose to trust for `id`.
    pub fn set_pin(&mut self, id: Uuid, pin: Option<String>) -> Result<(), String> {
        let Some(entry) = self.servers.servers.iter_mut().find(|entry| entry.id == id) else {
            return Err("no such server".into());
        };
        entry.pinned_sha256 = pin;
        self.write_servers()
    }

    // There is deliberately no `acknowledge_insecure_http` mutator. The plain-HTTP
    // acknowledgement is made once, on the add-server screen, in front of the warning that
    // explains it — `ServerEntry::allows_insecure_http` is set before the entry is stored. A
    // method to turn it on for a server that already exists would be a way to downgrade a
    // server's security after the fact, from a screen that is not showing that warning.

    pub fn token(&self, id: Uuid) -> Option<&StoredToken> {
        self.tokens.get(&id)
    }

    /// Persist the token the policy is actually using, or clear it when there is none.
    ///
    /// TODO(#60-followup): this writes the bearer to `tokens.json` at `0600`. The intended
    /// replacement is the Secret Service API (libsecret / `org.freedesktop.secrets`), used when a
    /// keyring daemon and session bus are present and falling back to this file when they are
    /// not — which is the case in the headless container run NCR-08 must pass. Deliberately a
    /// tracked gap, not a silent one; see `shells/linux/README.md`.
    pub fn set_token(&mut self, id: Uuid, token: Option<StoredToken>) -> Result<(), String> {
        match token {
            Some(token) => self.tokens.insert(id, token),
            None => self.tokens.remove(&id),
        };
        self.write_tokens()
    }

    /// Remember that this process injected `id` from the `PHOTON_DEV_*` environment.
    pub fn mark_injected(&mut self, id: Uuid) {
        self.injected = Some(id);
    }

    /// Remove the dev-injected server and its token, if this run created one.
    pub fn remove_injected(&mut self) {
        let Some(id) = self.injected.take() else {
            return;
        };
        if let Err(error) = self.remove(id) {
            eprintln!("photon: could not remove the dev-injected server: {error}");
        }
    }

    fn write_servers(&mut self) -> Result<(), String> {
        self.servers.version = SCHEMA_VERSION;
        write_json(&self.directory, "servers.json", &self.servers)
    }

    fn write_tokens(&self) -> Result<(), String> {
        write_json(&self.directory, "tokens.json", &self.tokens)
    }
}

/// `$XDG_CONFIG_HOME/photon`, or `$HOME/.config/photon`, or `./.photon` when the environment
/// names neither (a container with no `HOME` set, which the CI image can be).
fn config_directory() -> PathBuf {
    if let Some(base) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(base).join("photon");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|value| !value.is_empty()) {
        return PathBuf::from(home).join(".config").join("photon");
    }
    PathBuf::from(".photon")
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// Write `value` to `directory/name` atomically and owner-readable only.
///
/// Temp-file-then-rename, so an interrupted write cannot truncate a good file into an empty one
/// — losing the server list on a crash would be a needless re-onboarding. The `0600` is applied
/// to the temp file *before* the rename, so the token file is never briefly world-readable.
fn write_json<T: Serialize>(directory: &Path, name: &str, value: &T) -> Result<(), String> {
    fs::create_dir_all(directory).map_err(|error| error.to_string())?;
    fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
        .map_err(|error| error.to_string())?;

    let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    let temporary = directory.join(format!("{name}.tmp"));
    fs::write(&temporary, &bytes).map_err(|error| error.to_string())?;
    fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600))
        .map_err(|error| error.to_string())?;
    fs::rename(&temporary, directory.join(name)).map_err(|error| error.to_string())
}

/// Normalize and validate a player-typed server URL.
///
/// Returns the origin with no trailing slash and no path, which is what [`ServerEntry::url`]
/// stores and what [`crate::transport`] concatenates the core's `/v1/…` paths onto. Rejecting a
/// path here rather than silently dropping it is deliberate: a player who typed
/// `https://host/quasar` should be told it will not be honoured.
pub fn normalize_server_url(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Enter a server address.".into());
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_owned()
    } else {
        format!("https://{trimmed}")
    };
    let parsed =
        url::Url::parse(&candidate).map_err(|error| format!("Not a valid URL: {error}"))?;
    match parsed.scheme() {
        "https" | "http" => {}
        other => return Err(format!("Unsupported scheme '{other}': use https or http.")),
    }
    if parsed.host_str().is_none() {
        return Err("The address is missing a host name.".into());
    }
    if !matches!(parsed.path(), "" | "/") {
        return Err("Enter the server's address only, with no path.".into());
    }
    let mut origin = format!(
        "{}://{}",
        parsed.scheme(),
        parsed.host_str().unwrap_or_default()
    );
    if let Some(port) = parsed.port() {
        origin.push_str(&format!(":{port}"));
    }
    Ok(origin)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_https_ignores_scheme_case_like_the_core_guard() {
        assert!(ServerEntry::new("a", "https://host:8443").is_https());
        assert!(ServerEntry::new("a", "HTTPS://host:8443").is_https());
        assert!(!ServerEntry::new("a", "http://host:8080").is_https());
        assert!(!ServerEntry::new("a", "https:").is_https());
    }

    #[test]
    fn a_bare_host_defaults_to_https() {
        assert_eq!(
            normalize_server_url("10.0.0.5:8443").as_deref(),
            Ok("https://10.0.0.5:8443")
        );
    }

    #[test]
    fn a_trailing_slash_is_dropped_but_a_path_is_refused() {
        assert_eq!(
            normalize_server_url("https://host:8443/").as_deref(),
            Ok("https://host:8443")
        );
        assert!(normalize_server_url("https://host:8443/quasar").is_err());
    }

    #[test]
    fn unsupported_schemes_are_refused_rather_than_coerced() {
        assert!(normalize_server_url("ftp://host").is_err());
        assert!(normalize_server_url("   ").is_err());
    }
}
