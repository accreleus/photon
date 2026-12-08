//! What a player shell keeps between runs, and when it writes or forgets it.
//!
//! This module owns the rules; a shell supplies two adapters and nothing else:
//!
//! - a [`SecretVault`] (the macOS Keychain, later the iOS/tvOS Keychain or a Secret Service) for
//!   the secrets: each server's session token, saved password, certificate pin and plain-HTTP
//!   acknowledgement, plus the installation's device key;
//! - a [`ListStore`] for the non-secret server list (id, name, normalised address, order,
//!   last use), stored as bytes this module encodes.
//!
//! The pin and the acknowledgement are secrets on purpose, as the Apple shells decided
//! (`ServerStore.swift`, PR #84): a plain file any user-level process can rewrite would let it
//! pin its own certificate or acknowledge plain HTTP for a server, defeating both controls. The
//! Linux shell's plain JSON copy is not the model.
//!
//! The list is not trusted. Another local process or a sync tool may rewrite it, so nothing
//! security-relevant is derived from it alone. Every server secret (token, saved password, pin,
//! acknowledgement) records, inside its vault item, the normalised origin it was stored for
//! ([`normalised_origin`]), and is used only for a player whose own transport sends to that same
//! origin ([`SignInPort::server_origin`]). A record for any other origin is never used, and it is
//! left where it is: the list alone must never cause a secret to be deleted or used (a recorded
//! sign-out included, below), so an edit (a sync tool, a restored backup, a typo in a port)
//! costs the person a [`Warning::SavedForAnotherAddress`] when the sign-in is affected, and a
//! second certificate review or plain-HTTP warning when the pin or acknowledgement is
//! ([`Opening::trust_for_another_address`]). Editing the address back makes the records usable
//! again, but only until a sign-in the person types is kept at the new address: that explicit
//! act makes the old address's records stale, and they are deleted then. A record with no origin
//! at all (this branch's first format, which only ever existed in development builds) is
//! deleted. So an edited list can point a saved server at another host, but it cannot make a
//! secret follow it there: the server opens with no pin, no acknowledgement and no sign-in, and
//! the person sees the new address on the certificate review and the sign-in screen.
//! [`normalised_origin`] compares spellings, not hosts: a trailing-dot hostname
//! (`quasar.example.`) and an IPv4-mapped IPv6 address (`[::ffff:192.0.2.1]`) are different
//! origins from their plain forms, which costs that warning, never a deletion by the list alone.
//! The list holds one entry per normalised origin ([`Storage::saved_at`]).
//! The address itself stays in the list (with the name and order): the list is
//! read on the UI thread to draw the saved servers, and a vault read per row there would put the
//! Keychain back on that thread; and an address with no secret bound to it grants nothing that
//! adding a server with that address would not.
//!
//! The rules, each tested against in-memory adapters in `storage_tests.rs`:
//!
//! - **Device key** ([`Storage::device_key`]): one per installation, in the vault, created only
//!   when the vault says it holds none, with "add only if absent", and then read back: the key
//!   used is always the one the vault holds, even when another launch created one first. A
//!   vault that cannot be read never yields a fresh key, and a key the vault would not store is
//!   never handed out: either would register a second device for this installation
//!   (`DeviceKeyStore.swift`).
//! - **Restore** ([`Storage::restore`]): the stored token if unexpired, else the saved password if
//!   the person opted in and a device key is sent, else signed out. A token or password the
//!   server *rejects* is deleted, but only if the vault still holds that very record; one that
//!   could not be tried (no network, server down) is kept.
//! - **Writes are ordered** ([`Storage::begin_sign_out`]): every vault write or delete for a
//!   server happens under one writer lock, with a re-check. A sign-in is kept only if no sign-out,
//!   removal or change of origin was asked for since it began, and no attempt that began after it
//!   has stored a sign-in or is a typed sign-in the person completed (newest begun wins: a typed
//!   sign-in is the person's newest intent even when nothing could be stored for it); a keep
//!   counts only when something was stored; a sign-out removes only what was stored when the
//!   person asked, never a sign-in kept after that.
//! - **Address change** ([`Storage::change_address`]): a different origin (scheme, host, port)
//!   loses the token, saved password, pin and acknowledgement before the address moves; the same
//!   origin keeps them (`ServerAddressChange.swift`).
//! - **Remove** ([`Storage::remove`]): every vault item of the server goes with it.
//! - **Sign out** ([`Storage::sign_out`]): the token and the saved password go
//!   (`AppState.swift` `logout`, lines 911-913). Durably, in this order: the server's token in the
//!   vault is replaced by a small "signed out" record bound to the server's origin (the
//!   tombstone; best effort), the sign-out is marked in the list ([`SavedServer::signed_out`]),
//!   then the saved password (and the token, if no tombstone was written) is deleted; once every
//!   delete has landed the tombstone and the mark go too. What a sign-out cut short leaves behind
//!   is handled by one rule: **only the vault can make a secret be deleted; the list can only make
//!   a restore refuse.** At launch ([`Storage::finish_sign_outs`]) a pending sign-out is finished
//!   (the tombstone and the saved password deleted) only for a server whose vault holds the
//!   tombstone, and the shell says so. [`Storage::restore`] refuses when the vault holds a
//!   tombstone, whatever the list says, and refuses when the list carries the mark, but then
//!   deletes nothing (and the shell says the server was treated as signed out because of the
//!   list). A kept sign-in replaces the tombstone with its token and clears the mark; Remove
//!   deletes both. The list mark is still written because the tombstone write is best effort: a
//!   vault that refuses writes leaves the mark as the only record, which keeps a restore from
//!   signing back in with what the sign-out could not delete. **Residual:** the list is not
//!   trusted. A process that can rewrite it can set the mark, which makes the next launches treat
//!   that server as signed out (the person is told; nothing is deleted, and their next kept
//!   sign-in clears it); and it can clear the mark, which re-enables a restore only of what the
//!   vault holds with no tombstone, which is to say only when the vault refused the tombstone at
//!   sign-out and then refused the deletes as well. It cannot delete, restore or redirect a
//!   secret.
//! - **Add** ([`Storage::add_after_sign_in`]): a server reaches the list only through a sign-in
//!   that succeeded (`AppState.swift` `addServer`, line 602).
//! - **No device key, no saved sign-in** ([`Warning::NoDeviceKey`]): a sign-in made without a
//!   device key mints a token bound to no device, which the account's device list cannot revoke,
//!   so its token and password are never stored; it lasts for the run. For the same reason a
//!   saved password is not used to sign in while there is no device key.
//! - **Passwords** are held in [`Zeroizing`] buffers and wiped after use.

use crate::sync::Mutex;
use std::collections::HashMap;
use std::sync::{MutexGuard, PoisonError};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::media_candidate::{ServerPin, TrustPolicy};
use crate::player::{
    AuthenticationState, Player, PlayerAction, PlayerState, ProblemKind, SessionToken,
};

/// A saved server's identity: the vault's account name for its items.
pub type ServerId = Uuid;

// --- naming ------------------------------------------------------------------------------------

/// The GPUI shell's application identifier: the prefix of its vault service names and the name of
/// its data directory. Deliberately not the Swift app's (`com.quasar.photon.token`,
/// `com.quasar.photon.securitypolicy`, ...): the two apps must never read, write or contend for
/// each other's items, which on macOS would also raise a Keychain access dialog.
pub const PHOTON_APP_ID: &str = "com.quasar.photon.gpui";

/// The service names the shipped Swift app uses, release and dev (`Keychain.swift`,
/// `KeychainNamespace.names`). Listed only so a test can prove this scheme never produces them.
pub const SWIFT_APP_SERVICE_PREFIXES: [&str; 4] = [
    "com.quasar.photon.token",
    "com.quasar.photon.credentials",
    "com.quasar.photon.securitypolicy",
    "com.quasar.photon.devicekey",
];

/// Which build is running. A development build gets its own service names and data directory,
/// so a debug run or a test can never read, change or delete what a release install stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildFlavor {
    Release,
    Development,
}

impl BuildFlavor {
    /// `Development` when `debug_assertions` is set. A shell passes its own crate's
    /// `cfg!(debug_assertions)`: this crate's build profile says nothing about the shell's.
    pub fn from_debug_assertions(debug_assertions: bool) -> Self {
        if debug_assertions {
            BuildFlavor::Development
        } else {
            BuildFlavor::Release
        }
    }
}

/// One server's kinds of secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerSecret {
    /// The bearer token and its expiry.
    SessionToken,
    /// The email and password, only when the person opted in.
    SavedPassword,
    /// The SHA-256 of the leaf certificate the person reviewed and trusted.
    CertificatePin,
    /// The person's "LAN only, unencrypted" acknowledgement for an `http://` server.
    LanHttpAcknowledgement,
}

impl ServerSecret {
    /// Every kind, in the order they are deleted.
    pub const ALL: [ServerSecret; 4] = [
        ServerSecret::SessionToken,
        ServerSecret::SavedPassword,
        ServerSecret::CertificatePin,
        ServerSecret::LanHttpAcknowledgement,
    ];
}

/// One item in the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VaultItem {
    /// The installation's device key: one item, not per server.
    DeviceKey,
    Server(ServerId, ServerSecret),
}

/// When an item may be read. Mirrors the Apple shells' classes (`Keychain.swift`): the device key
/// is `AfterFirstUnlockThisDeviceOnly` (line 344) because iOS and tvOS can launch before first
/// unlock; everything else is the default `WhenUnlockedThisDeviceOnly` (line 496). Enforced only
/// by a vault that honours it (the iOS/tvOS Keychain, the macOS data-protection keychain); the
/// macOS login keychain the GPUI shell uses stores it but does not enforce it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accessibility {
    WhenUnlockedThisDeviceOnly,
    AfterFirstUnlockThisDeviceOnly,
}

impl VaultItem {
    /// The service-name segment of this item's kind. A service per kind, as the Apple shells do,
    /// so each kind's items can be listed and cleared together.
    pub fn kind_name(&self) -> &'static str {
        match self {
            VaultItem::DeviceKey => "device-key",
            VaultItem::Server(_, ServerSecret::SessionToken) => "token",
            VaultItem::Server(_, ServerSecret::SavedPassword) => "password",
            VaultItem::Server(_, ServerSecret::CertificatePin) => "pin",
            VaultItem::Server(_, ServerSecret::LanHttpAcknowledgement) => "lan-http",
        }
    }

    /// The account name within the service: the server id, or `device_key`.
    pub fn account(&self) -> String {
        match self {
            VaultItem::DeviceKey => "device_key".to_owned(),
            VaultItem::Server(id, _) => id.hyphenated().to_string(),
        }
    }

    pub fn accessibility(&self) -> Accessibility {
        match self {
            VaultItem::DeviceKey => Accessibility::AfterFirstUnlockThisDeviceOnly,
            VaultItem::Server(..) => Accessibility::WhenUnlockedThisDeviceOnly,
        }
    }
}

/// How an app names its vault items and its data directory, per build flavor. iOS and tvOS reuse
/// it with their own adapters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VaultNaming {
    pub app_id: &'static str,
    pub flavor: BuildFlavor,
}

impl VaultNaming {
    pub const fn new(app_id: &'static str, flavor: BuildFlavor) -> Self {
        VaultNaming { app_id, flavor }
    }

    /// `<app>.<kind>` for a release build, `<app>.<kind>.dev` for a development build.
    pub fn service(&self, item: &VaultItem) -> String {
        format!("{}.{}{}", self.app_id, item.kind_name(), self.suffix())
    }

    /// The data directory's name: `<app>` or `<app>.dev`.
    pub fn data_directory(&self) -> String {
        format!("{}{}", self.app_id, self.suffix())
    }

    fn suffix(&self) -> &'static str {
        match self.flavor {
            BuildFlavor::Release => "",
            BuildFlavor::Development => ".dev",
        }
    }
}

/// The server list's file name inside the data directory.
pub const SERVER_LIST_FILE: &str = "servers.json";

// --- adapters ----------------------------------------------------------------------------------

/// A vault operation that did not complete: the vault is locked, refused access, or answered
/// something unreadable. "No such item" is not an error ([`SecretVault::get`] returns `None`,
/// [`SecretVault::delete`] succeeds).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the keychain could not be used: {0}")]
pub struct VaultError(pub String);

/// The platform's secret store. Implementations must never show UI (a dialog nobody answers
/// stalls the app): an item that would need one is an error.
pub trait SecretVault: Send + Sync {
    /// The item's bytes, `None` when the vault holds no such item.
    fn get(&self, item: VaultItem) -> Result<Option<Zeroizing<Vec<u8>>>, VaultError>;
    /// Create or replace the item.
    fn set(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError>;
    /// Create the item only if the vault holds none; an item that already exists is left as it
    /// is, and that is not an error. Atomic in the vault (the Keychain's `SecItemAdd` answers
    /// `errSecDuplicateItem`), so two processes racing to create one item cannot both win.
    fn add(&self, item: VaultItem, value: &[u8]) -> Result<(), VaultError>;
    /// Delete the item. Deleting an item that does not exist succeeds.
    fn delete(&self, item: VaultItem) -> Result<(), VaultError>;
}

/// The plain store could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("the server list could not be stored: {0}")]
pub struct StoreError(pub String);

/// Where the non-secret server list lives (a file in the app's data directory). The bytes are
/// this module's encoding; the adapter only reads and replaces them, atomically.
pub trait ListStore: Send + Sync {
    /// The stored bytes, `None` when nothing has been stored yet. An adapter bounds what it
    /// reads; more than that is an error.
    fn read(&self) -> Result<Option<Vec<u8>>, StoreError>;
    fn write(&self, bytes: &[u8]) -> Result<(), StoreError>;
    /// Move the stored list out of the way under a new name, untouched, and say where it went.
    /// Used for a list that could not be read or decoded, so the next write does not destroy it.
    fn set_aside(&self) -> Result<String, StoreError>;
}

/// The most servers a list may hold. A longer list is treated as corrupt (set aside).
pub const MAX_SERVERS: usize = 256;

// --- what is stored ----------------------------------------------------------------------------

/// One saved server: no secrets. The list's order is the order shown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedServer {
    pub id: ServerId,
    /// The name shown in the list.
    pub name: String,
    /// The normalised base URL (`server_url::connect_candidates`).
    pub url: String,
    /// When this server was last signed in to, UNIX ms.
    pub last_used_unix_ms: Option<i64>,
    /// The person signed out of this server and the sign-out has not finished: written after the
    /// vault's tombstone and before the sign-out's deletes, cleared once they have all landed or
    /// a sign-in is kept. While it is set [`Storage::restore`] refuses; it never makes anything
    /// be deleted (only the vault's tombstone does, [`Storage::finish_sign_outs`]). Not a secret,
    /// and not trusted: an edit can set or clear it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub signed_out: bool,
}

#[derive(Serialize, Deserialize)]
struct ListFile {
    version: u32,
    servers: Vec<SavedServer>,
    /// Entries set aside at load because an earlier entry has the same origin (one entry per
    /// origin, #336). Kept in the file so nothing is lost, never opened or used; their vault
    /// items are left where they are. One comes back as a normal entry at the first load where
    /// no listed entry has its origin; the person can remove one ([`Storage::remove`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    set_aside: Vec<SavedServer>,
}

const LIST_VERSION: u32 = 1;

/// A server's stored trust decisions, read from the vault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StoredTrust {
    /// The pinned leaf, when the person trusted a certificate the public roots do not.
    pub leaf_sha256: Option<[u8; 32]>,
    /// The person acknowledged plain HTTP for this server.
    pub lan_http_acknowledged: bool,
}

impl StoredTrust {
    /// The transport trust a player for this server is built with.
    pub fn trust_policy(&self) -> TrustPolicy {
        TrustPolicy {
            pin: match self.leaf_sha256 {
                Some(sha256) => ServerPin::Leaf { sha256 },
                None => ServerPin::None,
            },
            allow_insecure_http: self.lan_http_acknowledged,
        }
    }
}

/// An email and password, wiped from memory when dropped.
pub struct Credentials {
    pub email: String,
    pub password: Zeroizing<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials")
            .field("email", &self.email)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// The normalised base URL a server address names: what [`crate::server_url::connect_candidates`]
/// makes of it (lower-case host, default port dropped, no trailing slash). `None` for an address
/// that is not a base address. Every origin comparison in this module goes through it, so two
/// spellings of one origin match and nothing else does.
pub fn normalised_origin(address: &str) -> Option<String> {
    crate::server_url::connect_candidates(address, true)
        .ok()?
        .into_iter()
        .next()
}

/// A record read from the vault, with the stored bytes it was decoded from (so that exactly this
/// record, and never a newer one, can be deleted later).
type Stored<T> = (T, Zeroizing<Vec<u8>>);

/// A vault record that names the origin it was stored for.
trait OriginBound {
    fn origin(&self) -> Option<&str>;
}

/// What a server record read found.
enum Record<T> {
    /// No item, or one in the first format (no origin), which has now been deleted.
    Absent,
    /// An item whose bytes do not decode.
    Unreadable,
    /// An item stored for another origin: not used, and left in place.
    ForAnotherOrigin,
    /// The record, and the stored bytes it was decoded from (to delete exactly this record later).
    Held(T, Zeroizing<Vec<u8>>),
}

#[derive(Serialize, Deserialize)]
struct TokenRecord {
    /// The normalised origin the token was minted by. `None` only when reading the first format.
    #[serde(default)]
    origin: Option<String>,
    access_token: String,
    expires_at_unix_ms: Option<i64>,
}

impl OriginBound for TokenRecord {
    fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }
}

impl Drop for TokenRecord {
    fn drop(&mut self) {
        self.access_token.zeroize();
    }
}

/// What replaces a server's token in the vault when the person signs out, until the sign-out has
/// finished (the tombstone): the vault's own record that the sign-out happened, so a sign-out
/// cut short is finished at the next launch on the vault's word, never the list's. It holds no
/// secret. It does not decode as a [`TokenRecord`] (no token), nor a token as this (no
/// `signed_out`).
#[derive(Serialize, Deserialize)]
struct SignedOutRecord {
    /// The normalised origin the server was listed under when the person signed out.
    origin: String,
    /// Always `true`; present so that no other record decodes as this one.
    signed_out: bool,
}

#[derive(Serialize)]
struct PasswordRecordOut<'a> {
    origin: &'a str,
    email: &'a str,
    password: &'a str,
}

#[derive(Deserialize)]
struct PasswordRecordIn {
    #[serde(default)]
    origin: Option<String>,
    email: String,
    password: String,
}

impl OriginBound for PasswordRecordIn {
    fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }
}

impl Drop for PasswordRecordIn {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
struct PinRecord {
    #[serde(default)]
    origin: Option<String>,
    /// Lower-case hex.
    leaf_sha256: String,
}

impl OriginBound for PinRecord {
    fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }
}

#[derive(Serialize, Deserialize)]
struct AcknowledgementRecord {
    #[serde(default)]
    origin: Option<String>,
    acknowledged_at_unix_ms: i64,
}

impl OriginBound for AcknowledgementRecord {
    fn origin(&self) -> Option<&str> {
        self.origin.as_deref()
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex32(text: &str) -> Option<[u8; 32]> {
    if text.len() != 64 || !text.is_ascii() {
        return None;
    }
    let mut out = [0_u8; 32];
    for (index, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(out)
}

fn json<T: Serialize>(value: &T) -> Zeroizing<Vec<u8>> {
    // Every record here is a plain struct of strings and integers, so encoding cannot fail.
    Zeroizing::new(serde_json::to_vec(value).unwrap_or_default())
}

// --- the sign-in port --------------------------------------------------------------------------

/// How a sign-in or token restore ended, as far as storage is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    SignedIn,
    /// The server answered and refused the secret (`401`): it is dead and is deleted.
    Rejected,
    /// The secret could not be tried (no connection, server error, refused locally, version
    /// skew): it is kept. Carries the problem shown to the person.
    NotCompleted(String),
}

impl Attempt {
    /// Classify the player's state after a `SignIn` or `RestoreSession`.
    pub fn from_state(state: &PlayerState) -> Self {
        if matches!(state.authentication, AuthenticationState::SignedIn { .. }) {
            return Attempt::SignedIn;
        }
        match &state.problem {
            Some(problem) if problem.kind == ProblemKind::Authentication => Attempt::Rejected,
            Some(problem) => Attempt::NotCompleted(problem.message.clone()),
            None => Attempt::NotCompleted("The sign-in did not complete.".to_owned()),
        }
    }
}

/// What storage needs from a player: where it sends, try a token, try a password, read the token
/// to keep. [`Player`] implements it; tests use a fake.
pub trait SignInPort {
    /// The base URL this player's requests go to, from its own transport. `None` when unknown:
    /// then storage hands it no secret and files nothing under any server.
    fn server_origin(&self) -> Option<String>;
    /// Whether this player's sign-ins send a device key. A sign-in made without one is never
    /// persisted: its token is bound to no device, so it could not be revoked from the account's
    /// device list.
    fn has_device_key(&self) -> bool;
    fn restore(&mut self, token: &SessionToken) -> Attempt;
    fn sign_in(&mut self, email: &str, password: &str) -> Attempt;
    /// The token the player holds now, to persist after a sign-in.
    fn session_token(&self) -> Option<SessionToken>;
    /// Sign the player out, revoking the token it holds (best effort; nothing when it holds
    /// none). Called when a sign-in's result is discarded after the server issued a token, so
    /// that token's device entry does not outlive it on the server.
    fn revoke(&mut self);
}

impl SignInPort for Player {
    fn server_origin(&self) -> Option<String> {
        self.server_base_url().map(str::to_owned)
    }

    fn has_device_key(&self) -> bool {
        Player::has_device_key(self)
    }

    fn restore(&mut self, token: &SessionToken) -> Attempt {
        let state = self.dispatch(PlayerAction::RestoreSession {
            access_token: token.access_token.clone(),
            expires_at_unix_ms: token.expires_at_unix_ms,
        });
        Attempt::from_state(&state)
    }

    fn sign_in(&mut self, email: &str, password: &str) -> Attempt {
        // `dispatch` wipes the action's password copy once it has been used.
        let state = self.dispatch(PlayerAction::SignIn {
            email: email.to_owned(),
            password: password.to_owned(),
        });
        Attempt::from_state(&state)
    }

    fn session_token(&self) -> Option<SessionToken> {
        Player::session_token(self)
    }

    fn revoke(&mut self) {
        // A player that holds no token has nothing to revoke; a sign-out then would only report
        // "not signed in" as a problem.
        if Player::session_token(self).is_some() {
            self.dispatch(PlayerAction::SignOut);
        }
    }
}

// --- outcomes ----------------------------------------------------------------------------------

/// How [`Storage::restore`] ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restored {
    /// Signed in with the stored token.
    WithToken,
    /// Signed in with the saved password (the token was missing, expired or rejected).
    WithSavedPassword,
    /// Nothing usable is stored: show the sign-in screen.
    SignedOut,
    /// A stored secret could not be tried; it was kept. Show the sign-in screen with this.
    NotCompleted(String),
    /// The vault could not be read; nothing was tried or deleted.
    VaultUnavailable(VaultError),
    /// The player does not send to the server's listed origin: nothing was tried or deleted.
    OriginMismatch,
    /// The server list records a sign-out of this server that the vault does not (the vault
    /// refused the sign-out's record, or the list was edited): a sign-in is stored, but it was
    /// not tried, and nothing was deleted. Show the sign-in screen, and tell the person once;
    /// their next kept sign-in, or removing the server, clears it.
    ListedAsSignedOut,
}

/// What [`Storage::finish_sign_outs`] did at launch.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct FinishedSignOuts {
    /// Servers whose sign-out had been cut short (the vault still held its record) and is now
    /// finished: their saved password and the record are deleted. The person is told.
    pub finished: Vec<ServerId>,
    /// The first vault failure; those servers are tried again at the next launch.
    pub error: Option<VaultError>,
}

/// Something that did not stop the operation but did not happen either: the person should be
/// told (for example, that their password was not remembered).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warning {
    TokenNotSaved(VaultError),
    PasswordNotSaved(VaultError),
    PasswordNotDeleted(VaultError),
    LastUsedNotSaved(StoreError),
    /// The sign-in was stored, but the list on disk still marks the earlier sign-out: clearing
    /// the mark failed and so did every later list write in the same operation (each writes the
    /// whole list, in which the mark is already cleared). Raised only then, so it is true when
    /// said: the next launch treats the server as signed out ([`Restored::ListedAsSignedOut`])
    /// until a sign-in is kept.
    SignOutMarkNotCleared(StoreError),
    /// The sign-in was made without a device key (the vault could not provide one), so it holds
    /// for this run only: neither its token nor its password was stored, and a token stored
    /// before was forgotten.
    NoDeviceKey,
    /// The server's saved sign-in (its token or saved password) was stored for a different
    /// address than the list now gives, so it will not be used. It is kept until a sign-in is
    /// kept at the listed address: changing the address back before that makes it usable again.
    /// A pin or acknowledgement for another address does not raise it
    /// ([`Opening::trust_for_another_address`]).
    SavedForAnotherAddress,
}

/// A sign-in through [`Storage::add_after_sign_in`] or [`Storage::sign_in`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignedIn {
    Yes {
        id: ServerId,
        warnings: Vec<Warning>,
    },
    /// The server refused the credentials; nothing was stored.
    Rejected,
    /// The sign-in did not complete; nothing was stored.
    NotCompleted(String),
}

/// Why a storage change was refused or only partly made.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StorageError {
    #[error(transparent)]
    Vault(#[from] VaultError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("no saved server has that id")]
    UnknownServer,
    #[error("this server is already saved")]
    AlreadySaved(ServerId),
    /// The list holds [`MAX_SERVERS`] entries (set-aside ones included): another would make a
    /// list the next launch refuses whole.
    #[error("Photon can keep at most {MAX_SERVERS} servers. Remove one to add another.")]
    Full,
    #[error("{0}")]
    InvalidAddress(String),
    /// The player sends somewhere other than the server's origin: nothing was sent or stored.
    #[error("the player is not connected to this server's address")]
    OriginMismatch,
    /// The sign-in succeeded but was not kept: the person signed out of, removed or moved the
    /// server while it was in flight.
    #[error("the sign-in was not saved: the server was signed out of, removed or moved meanwhile")]
    Superseded,
}

/// A sign-out whose vault deletes did not all succeed ([`Storage::sign_out`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignOutError {
    pub vault: VaultError,
    /// The vault holds the sign-out's record (the tombstone): what could not be deleted is never
    /// restored, and is deleted at the next launch.
    pub recorded_in_vault: bool,
    /// Set when the sign-out could not be marked in the list either.
    pub not_recorded: Option<StoreError>,
}

impl std::fmt::Display for SignOutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match (self.recorded_in_vault, &self.not_recorded) {
            (true, _) => write!(
                f,
                "the saved sign-in could not be removed ({}). It will not be used, and removing \
                 it will be tried again at the next launch.",
                self.vault
            ),
            (false, None) => write!(
                f,
                "the saved sign-in could not be removed ({}). It will not be used; signing in \
                 again replaces it, and removing the server deletes it.",
                self.vault
            ),
            (false, Some(store)) => write!(
                f,
                "the saved sign-in could not be removed ({}), and the sign-out could not be \
                 recorded ({store}), so Photon may sign in again after a restart.",
                self.vault
            ),
        }
    }
}

impl std::error::Error for SignOutError {}

/// What [`Storage::change_address`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressChanged {
    pub url: String,
    /// The origin changed, so the token, saved password, pin and acknowledgement were deleted.
    pub secrets_cleared: bool,
}

/// What [`Storage::keep_sign_in`] did: whether anything was stored (a keep was counted), and
/// what the person should be told.
struct Kept {
    stored: bool,
    warnings: Vec<Warning>,
    /// Clearing the list's sign-out mark was not written. Cleared in memory all the same, so the
    /// next list write that lands clears it on disk: the caller warns
    /// ([`Warning::SignOutMarkNotCleared`]) only if no later write in the operation landed.
    mark_not_cleared: Option<StoreError>,
}

/// Proof that the writer lock is held.
struct Writing<'a> {
    _guard: MutexGuard<'a, ()>,
}

/// A sign-in attempt for a listed server: its id, the origin it was made against, and where the
/// server's sign-in stood when it began.
#[derive(Clone, Copy)]
struct Attempting<'a> {
    id: ServerId,
    origin: &'a str,
    started: Generation,
}

/// What a saved server is opened with: its entry, the origin the player must be built for, and
/// the trust stored for exactly that origin ([`Storage::opening`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opening {
    pub server: SavedServer,
    /// The normalised origin of the entry's address. Build the player for this.
    pub origin: String,
    pub trust: StoredTrust,
    /// For the person, once: [`Warning::SavedForAnotherAddress`] when something stored for this
    /// server was for a different address and was not used.
    pub warnings: Vec<Warning>,
    /// A certificate pin or plain-HTTP acknowledgement is stored for this server, but for a
    /// different address, so it was not applied (and raises no warning: it is not a sign-in).
    /// The shell reviews the certificate, or asks about plain HTTP, again as for a new server,
    /// and stores what the person accepts with [`Storage::save_trust`].
    pub trust_for_another_address: bool,
}

/// Where a server's sign-in stood when an attempt began or a sign-out was asked for: how many
/// forgets (sign-out, remove, change of origin) and how many keeps (a sign-in stored) there had
/// been, and the attempts' order. In memory only, per run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Generation {
    forgets: u64,
    keeps: u64,
    /// Sign-in attempts begun so far ([`Storage::begin_attempt`]). In a snapshot taken when an
    /// attempt began, this is that attempt's place in the order.
    attempts: u64,
    /// The place of the latest-begun attempt that has stored a sign-in, or that was a typed
    /// sign-in the person completed (stored or not): an attempt that began before it stores
    /// nothing more (a slow restore must not overwrite, or bring back, what the person did
    /// after it began).
    kept_attempt: u64,
    /// The `keeps` count at the last sign-out request: while it still equals `keeps`, no sign-in
    /// has been kept since the person signed out, so nothing stored is restored.
    signed_out_at: Option<u64>,
}

/// A sign-out the person asked for ([`Storage::begin_sign_out`]), to be carried out off the UI
/// thread ([`Storage::sign_out`]). It forgets only what was stored when it was asked for.
#[derive(Debug)]
#[must_use = "a sign-out request forgets nothing until it is passed to `Storage::sign_out`"]
pub struct SignOutRequest {
    id: ServerId,
    keeps: u64,
}

impl SignOutRequest {
    pub fn server(&self) -> ServerId {
        self.id
    }
}

/// A server that is not saved yet: what the person chose before signing in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewServer {
    pub name: String,
    /// The normalised base URL the player was built for.
    pub url: String,
    pub trust: StoredTrust,
}

// --- the policy --------------------------------------------------------------------------------

/// The storage policy over a vault and a list store. Every method is synchronous and may block
/// on the vault or the disk: shells call it off their UI thread (the player worker), except for
/// the list reads, which are in memory.
///
/// Two locks. `servers` guards the in-memory list and is held only for a read or an edit, never
/// across I/O, so a list read on the UI thread never waits on the vault or the disk. `writer`
/// serialises every change: each list edit is persisted under it, in the order the edits were
/// made, and every vault write or delete for a server is made under it after a re-check. A
/// sign-in is filed only if the server is still listed under the same origin and no sign-out,
/// removal or change of origin was asked for since the attempt began (`generations`); a
/// sign-out deletes only if no sign-in was filed since it was asked for; a delete for a rejected
/// or expired record deletes only if the vault still holds that very record. So a late write
/// cannot resurrect a removed server on disk, nothing is filed in the vault for an id that is no
/// longer listed, a sign-out always forgets what was stored when the person asked, and nothing
/// erases a sign-in made after the decision to delete was taken.
pub struct Storage<V, S> {
    vault: V,
    store: S,
    servers: Mutex<Vec<SavedServer>>,
    /// Entries for an origin an earlier entry already has, set aside at load and written back
    /// with every list change ([`ListFile::set_aside`]). Locked like `servers`, never together
    /// with it.
    set_aside: Mutex<Vec<SavedServer>>,
    writer: Mutex<()>,
    /// Per server: forgets and keeps so far this run. Locked only for a read or a bump, never
    /// across I/O, so `begin_sign_out` may run on a UI thread.
    generations: Mutex<HashMap<ServerId, Generation>>,
    /// Set when the stored list could not be read and the app started with an empty one.
    load_problem: Option<String>,
    /// `false` when an unreadable list could not be set aside: then it is never overwritten this
    /// run, and every list change is refused.
    list_writable: bool,
}

impl<V: SecretVault, S: ListStore> Storage<V, S> {
    /// Load the server list.
    ///
    /// A list that cannot be read, does not decode, is a version this build does not know, holds
    /// more than [`MAX_SERVERS`] servers or lists one id twice is never silently overwritten: it
    /// is set aside under a new name ([`ListStore::set_aside`]), the app starts with an empty
    /// list, and [`Storage::load_problem`] says what happened, for the shell to tell the person
    /// once. If it cannot be set aside, the list is left exactly as it is and no change is
    /// written this run. The vault items of the servers it listed stay in the vault, orphaned:
    /// the vault has no way to list them.
    ///
    /// A list with two entries for one origin (an earlier build, a hand edit) keeps the first;
    /// each later one is set aside in the list file (its `set_aside` array), never opened and not
    /// lost, its vault items untouched; [`Storage::set_aside`] lists them for the person to
    /// remove, and [`Storage::set_aside_notice`] says why while any is there. A set-aside entry
    /// whose origin no listed entry has any more (the person removed the one shown) is listed
    /// again as a normal entry.
    pub fn open(vault: V, store: S) -> Self {
        let decoded = match store.read() {
            Ok(None) => Ok((Vec::new(), Vec::new())),
            Ok(Some(bytes)) => decode_list(&bytes),
            Err(error) => Err(error.to_string()),
        };
        let (servers, set_aside, load_problem, list_writable) = match decoded {
            Ok((servers, set_aside)) => (servers, set_aside, None, true),
            Err(problem) => match store.set_aside() {
                Ok(kept) => (
                    Vec::new(),
                    Vec::new(),
                    Some(format!(
                        "The saved server list could not be read ({problem}). It was kept as \
                         {kept}, and Photon started with no saved servers."
                    )),
                    true,
                ),
                Err(error) => (
                    Vec::new(),
                    Vec::new(),
                    Some(format!(
                        "The saved server list could not be read ({problem}) or moved aside \
                         ({error}). It is left as it is, and no server will be saved this run."
                    )),
                    false,
                ),
            },
        };
        Storage {
            vault,
            store,
            servers: Mutex::new(servers),
            set_aside: Mutex::new(set_aside),
            writer: Mutex::new(()),
            generations: Mutex::new(HashMap::new()),
            load_problem,
            list_writable,
        }
    }

    /// Why the stored list could not be used, when it could not (it was set aside whole, or
    /// left alone): for the shell to tell the person once.
    pub fn load_problem(&self) -> Option<&str> {
        self.load_problem.as_deref()
    }

    /// The entries set aside for an origin a listed entry already has: never opened, offered to
    /// the person only to be removed ([`Storage::remove`]).
    pub fn set_aside(&self) -> Vec<SavedServer> {
        self.aside().clone()
    }

    /// What to tell the person while any entry is set aside, `None` otherwise.
    pub fn set_aside_notice(&self) -> Option<String> {
        describe_set_aside(&self.aside())
    }

    fn aside(&self) -> MutexGuard<'_, Vec<SavedServer>> {
        self.set_aside
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub fn vault(&self) -> &V {
        &self.vault
    }

    fn list(&self) -> MutexGuard<'_, Vec<SavedServer>> {
        self.servers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take the writer lock: every list change and every server vault write or delete happens
    /// under it. Not reentrant: nothing that takes it (a record read that deletes a first-format
    /// record, [`Storage::delete_if_unchanged`]) may be called while it is held.
    fn writing(&self) -> Writing<'_> {
        Writing {
            _guard: self.writer.lock().unwrap_or_else(PoisonError::into_inner),
        }
    }

    fn generations(&self) -> MutexGuard<'_, HashMap<ServerId, Generation>> {
        self.generations
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn generation(&self, id: ServerId) -> Generation {
        self.generations().get(&id).copied().unwrap_or_default()
    }

    /// A sign-in attempt for `id` begins: where the server's sign-in stands, with this attempt's
    /// place in the order.
    fn begin_attempt(&self, id: ServerId) -> Generation {
        let mut generations = self.generations();
        let generation = generations.entry(id).or_default();
        generation.attempts += 1;
        *generation
    }

    /// A sign-out, removal or change of origin was asked for: a sign-in in flight is not kept.
    fn bump_forgets(&self, id: ServerId) {
        self.generations().entry(id).or_default().forgets += 1;
    }

    /// Whether the person signed out of `id` and nothing has been kept since: then whatever is
    /// still stored (its delete may be queued, or may have failed) is not restored.
    fn signed_out_since_last_keep(&self, id: ServerId) -> bool {
        let generation = self.generation(id);
        generation.signed_out_at == Some(generation.keeps)
    }

    /// Delete `item` only if the vault still holds exactly `expected`, under the writer lock: a
    /// rejected or expired record is deleted, never a newer one another sign-in stored after it
    /// was read. The caller must not hold the lock.
    fn delete_if_unchanged(&self, item: VaultItem, expected: &[u8]) -> Result<(), VaultError> {
        let _writing = self.writing();
        match self.vault.get(item)? {
            Some(stored) if stored.as_slice() == expected => self.vault.delete(item),
            _ => Ok(()),
        }
    }

    /// Apply `edit` to the list and persist the result, under the writer lock (`_writing`
    /// proves it is held), so edits reach the disk in the order they were made. The in-memory
    /// list is locked only for the edit itself.
    fn edit_list<T>(
        &self,
        _writing: &Writing<'_>,
        edit: impl FnOnce(&mut Vec<SavedServer>) -> T,
    ) -> (T, Result<(), StoreError>) {
        let (out, snapshot) = {
            let mut servers = self.list();
            let out = edit(&mut servers);
            (out, servers.clone())
        };
        if !self.list_writable {
            return (
                out,
                Err(StoreError(
                    "the server list on disk could not be read, so it is not overwritten".into(),
                )),
            );
        }
        let file = ListFile {
            version: LIST_VERSION,
            servers: snapshot,
            set_aside: self.aside().clone(),
        };
        let written = serde_json::to_vec_pretty(&file)
            .map_err(|e| StoreError(e.to_string()))
            .and_then(|bytes| self.store.write(&bytes));
        (out, written)
    }

    /// The saved servers, in order.
    pub fn servers(&self) -> Vec<SavedServer> {
        self.list().clone()
    }

    /// The saved server whose address names the same origin as `address` (any spelling: case,
    /// an explicit default port, a trailing slash, no scheme), if one is listed. One entry per
    /// origin: the shell opens this entry instead of adding a second one.
    pub fn saved_at(&self, address: &str) -> Option<SavedServer> {
        let origin = normalised_origin(address)?;
        self.list()
            .iter()
            .find(|server| normalised_origin(&server.url).as_deref() == Some(origin.as_str()))
            .cloned()
    }

    /// Whether the list holds [`MAX_SERVERS`] entries, set-aside ones included: what a launch
    /// would refuse one more of.
    fn full(&self) -> bool {
        let listed = self.list().len();
        listed + self.aside().len() >= MAX_SERVERS
    }

    pub fn server(&self, id: ServerId) -> Option<SavedServer> {
        self.list().iter().find(|server| server.id == id).cloned()
    }

    /// The server to open at launch: the one used last.
    pub fn last_used(&self) -> Option<SavedServer> {
        self.list()
            .iter()
            .filter(|server| server.last_used_unix_ms.is_some())
            .max_by_key(|server| server.last_used_unix_ms)
            .cloned()
    }

    // --- rule a: the device key ----------------------------------------------------------------

    /// The installation's device key, created on first use.
    ///
    /// A new key is made only when the vault answers that it holds none, added only if the vault
    /// still holds none ([`SecretVault::add`]), and then read back: what is handed out is what
    /// the vault holds. Two launches that both found no key therefore end up with the same one,
    /// whichever added first, and never sign in with a key the vault does not hold. If the vault
    /// cannot be read it may still hold the key, so the error is returned and nothing is created.
    /// Blocks on the vault: never call it on a UI thread.
    pub fn device_key(&self) -> Result<String, VaultError> {
        if let Some(key) = self.read_device_key()? {
            return Ok(key);
        }
        let fresh = Uuid::new_v4().to_string();
        self.vault.add(VaultItem::DeviceKey, fresh.as_bytes())?;
        // Ours, or the one another launch added between the read and the add.
        self.read_device_key()?
            .ok_or_else(|| VaultError("the device key was not stored".to_owned()))
    }

    fn read_device_key(&self) -> Result<Option<String>, VaultError> {
        match self.vault.get(VaultItem::DeviceKey)? {
            None => Ok(None),
            Some(bytes) => match std::str::from_utf8(&bytes) {
                Ok(key) if !key.trim().is_empty() => Ok(Some(key.to_owned())),
                // Present but unreadable: the item is ours and may be repaired by hand, so it is
                // neither replaced nor deleted.
                _ => Err(VaultError(
                    "the stored device key is not readable text".to_owned(),
                )),
            },
        }
    }

    // --- origins -------------------------------------------------------------------------------

    /// Read one server record and check that it was stored for `origin` (already normalised). A
    /// record for another origin is never handed out, whatever the list now says, and is left in
    /// place: the list alone must not be able to delete it. A record with no origin (the first
    /// format) is deleted. Takes the writer lock for that delete, so it must not be called with
    /// the lock held.
    fn read_bound<T: DeserializeOwned + OriginBound>(
        &self,
        id: ServerId,
        kind: ServerSecret,
        origin: &str,
    ) -> Result<Record<T>, VaultError> {
        let item = VaultItem::Server(id, kind);
        let Some(bytes) = self.vault.get(item)? else {
            return Ok(Record::Absent);
        };
        let Ok(record) = serde_json::from_slice::<T>(&bytes) else {
            return Ok(Record::Unreadable);
        };
        match record.origin() {
            Some(stored) if normalised_origin(stored).as_deref() == Some(origin) => {
                Ok(Record::Held(record, bytes))
            }
            Some(_) => Ok(Record::ForAnotherOrigin),
            None => {
                // Best effort: it is not used either way.
                let _ = self.delete_if_unchanged(item, &bytes);
                Ok(Record::Absent)
            }
        }
    }

    /// The normalised origin of the listed server `id`, `None` when it is not listed or its
    /// address is not a base address.
    fn listed_origin(&self, id: ServerId) -> Option<String> {
        self.server(id)
            .and_then(|server| normalised_origin(&server.url))
    }

    /// The port's origin, when it equals `expected`.
    fn port_matches(port: &impl SignInPort, expected: &str) -> bool {
        port.server_origin()
            .as_deref()
            .and_then(normalised_origin)
            .is_some_and(|origin| origin == expected)
    }

    // --- trust ---------------------------------------------------------------------------------

    /// What a saved server is opened with: its entry, the origin to build the player for, and the
    /// pin and acknowledgement stored for that origin. A pin or acknowledgement stored for any
    /// other origin is not applied (and is kept): [`Opening::trust_for_another_address`]. An
    /// unreadable vault or pin is an error, never "nothing pinned": failing closed means the
    /// server cannot be opened until the vault answers. When the server's sign-in (token or
    /// saved password) was stored for another origin, so it will not be used,
    /// [`Warning::SavedForAnotherAddress`] says so.
    pub fn opening(&self, id: ServerId) -> Result<Opening, StorageError> {
        let server = self.server(id).ok_or(StorageError::UnknownServer)?;
        let origin = normalised_origin(&server.url).ok_or_else(|| {
            StorageError::InvalidAddress(format!("{} is not a server address", server.url))
        })?;
        let (trust, trust_for_another_address) = self.trust_for(id, &origin)?;
        // Only the origin matters here; the sign-in itself is read by `restore`. A failed read
        // is `restore`'s to report, not a reason to refuse opening the server.
        let elsewhere = matches!(
            self.read_bound::<TokenRecord>(id, ServerSecret::SessionToken, &origin),
            Ok(Record::ForAnotherOrigin)
        ) || matches!(
            self.read_bound::<PasswordRecordIn>(id, ServerSecret::SavedPassword, &origin),
            Ok(Record::ForAnotherOrigin)
        );
        Ok(Opening {
            server,
            origin,
            trust,
            trust_for_another_address,
            warnings: if elsewhere {
                vec![Warning::SavedForAnotherAddress]
            } else {
                Vec::new()
            },
        })
    }

    /// The trust stored for `origin`, and whether a pin or acknowledgement was stored for another
    /// origin (and so not applied).
    fn trust_for(&self, id: ServerId, origin: &str) -> Result<(StoredTrust, bool), VaultError> {
        let mut elsewhere = false;
        let leaf_sha256 =
            match self.read_bound::<PinRecord>(id, ServerSecret::CertificatePin, origin)? {
                Record::Absent => None,
                Record::ForAnotherOrigin => {
                    elsewhere = true;
                    None
                }
                Record::Unreadable => {
                    return Err(VaultError(
                        "the stored certificate pin is unreadable".into(),
                    ))
                }
                Record::Held(record, _) => Some(unhex32(&record.leaf_sha256).ok_or_else(|| {
                    VaultError("the stored certificate pin is unreadable".into())
                })?),
            };
        // An acknowledgement that does not decode is not one: refusing plain HTTP is the safe
        // reading.
        let lan_http_acknowledged = match self.read_bound::<AcknowledgementRecord>(
            id,
            ServerSecret::LanHttpAcknowledgement,
            origin,
        )? {
            Record::Held(..) => true,
            Record::ForAnotherOrigin => {
                elsewhere = true;
                false
            }
            Record::Absent | Record::Unreadable => false,
        };
        Ok((
            StoredTrust {
                leaf_sha256,
                lan_http_acknowledged,
            },
            elsewhere,
        ))
    }

    /// Store trust the person accepted again for a saved server: the certificate they reviewed
    /// and trusted, or their plain-HTTP acknowledgement, after [`Opening::trust_for_another_address`]
    /// sent them through the review again. Bound to `origin`, which must be the server's listed
    /// origin now (checked under the writer lock). Accepting is the person's explicit act at this
    /// origin, so the server's pin and acknowledgement records for any other origin are stale and
    /// are deleted (this server only); otherwise they would send the person through the review
    /// again at every launch. Its token and saved password for another origin are left for a kept
    /// sign-in to clear.
    pub fn save_trust(
        &self,
        id: ServerId,
        origin: &str,
        trust: &StoredTrust,
        now_unix_ms: i64,
    ) -> Result<(), StorageError> {
        let writing = self.writing();
        if self.listed_origin(id).as_deref() != Some(origin) {
            return Err(StorageError::UnknownServer);
        }
        if let Some(sha256) = trust.leaf_sha256 {
            self.vault.set(
                VaultItem::Server(id, ServerSecret::CertificatePin),
                &json(&PinRecord {
                    origin: Some(origin.to_owned()),
                    leaf_sha256: hex(&sha256),
                }),
            )?;
        }
        if trust.lan_http_acknowledged {
            self.vault.set(
                VaultItem::Server(id, ServerSecret::LanHttpAcknowledgement),
                &json(&AcknowledgementRecord {
                    origin: Some(origin.to_owned()),
                    acknowledged_at_unix_ms: now_unix_ms,
                }),
            )?;
        }
        self.forget_other_origins(
            &writing,
            id,
            origin,
            &[
                ServerSecret::CertificatePin,
                ServerSecret::LanHttpAcknowledgement,
            ],
        );
        Ok(())
    }

    /// Delete each of `kinds` of `id`'s records that was stored for an origin other than
    /// `origin`, under the writer lock (`_writing`). Called only after an explicit act of the
    /// person at `origin` (a typed sign-in kept there, trust accepted for it), so the other
    /// address's records are stale. Best effort; a record that does not decode is left.
    fn forget_other_origins(
        &self,
        _writing: &Writing<'_>,
        id: ServerId,
        origin: &str,
        kinds: &[ServerSecret],
    ) {
        #[derive(Deserialize)]
        struct AnyOrigin {
            #[serde(default)]
            origin: Option<String>,
        }
        for &kind in kinds {
            let item = VaultItem::Server(id, kind);
            let Ok(Some(bytes)) = self.vault.get(item) else {
                continue;
            };
            let stale = serde_json::from_slice::<AnyOrigin>(&bytes)
                .ok()
                .and_then(|record| record.origin)
                .is_some_and(|stored| normalised_origin(&stored).as_deref() != Some(origin));
            if stale {
                let _ = self.vault.delete(item);
            }
        }
    }

    fn write_trust(
        &self,
        id: ServerId,
        origin: &str,
        trust: &StoredTrust,
        now_unix_ms: i64,
    ) -> Result<(), VaultError> {
        let pin = VaultItem::Server(id, ServerSecret::CertificatePin);
        match trust.leaf_sha256 {
            Some(sha256) => self.vault.set(
                pin,
                &json(&PinRecord {
                    origin: Some(origin.to_owned()),
                    leaf_sha256: hex(&sha256),
                }),
            )?,
            None => self.vault.delete(pin)?,
        }
        let ack = VaultItem::Server(id, ServerSecret::LanHttpAcknowledgement);
        if trust.lan_http_acknowledged {
            self.vault.set(
                ack,
                &json(&AcknowledgementRecord {
                    origin: Some(origin.to_owned()),
                    acknowledged_at_unix_ms: now_unix_ms,
                }),
            )
        } else {
            self.vault.delete(ack)
        }
    }

    // --- tokens and passwords ------------------------------------------------------------------

    /// The token stored for `origin`. An undecodable item is as good as absent; it is replaced
    /// on the next sign-in.
    #[cfg(test)]
    fn read_token(&self, id: ServerId, origin: &str) -> Result<Option<SessionToken>, VaultError> {
        Ok(self.stored_token(id, origin)?.map(|(token, _)| token))
    }

    /// The token stored for `origin`, with the stored bytes it came from.
    fn stored_token(
        &self,
        id: ServerId,
        origin: &str,
    ) -> Result<Option<Stored<SessionToken>>, VaultError> {
        Ok(
            match self.read_bound::<TokenRecord>(id, ServerSecret::SessionToken, origin)? {
                Record::Held(mut record, bytes) => Some((
                    SessionToken {
                        access_token: std::mem::take(&mut record.access_token),
                        expires_at_unix_ms: record.expires_at_unix_ms,
                    },
                    bytes,
                )),
                Record::Absent | Record::Unreadable | Record::ForAnotherOrigin => None,
            },
        )
    }

    fn save_token(
        &self,
        id: ServerId,
        origin: &str,
        token: &SessionToken,
    ) -> Result<(), VaultError> {
        let record = TokenRecord {
            origin: Some(origin.to_owned()),
            access_token: token.access_token.clone(),
            expires_at_unix_ms: token.expires_at_unix_ms,
        };
        self.vault.set(
            VaultItem::Server(id, ServerSecret::SessionToken),
            &json(&record),
        )
    }

    #[cfg(test)]
    fn read_password(&self, id: ServerId, origin: &str) -> Result<Option<Credentials>, VaultError> {
        Ok(self
            .stored_password(id, origin)?
            .map(|(credentials, _)| credentials))
    }

    /// The saved password stored for `origin`, with the stored bytes it came from.
    fn stored_password(
        &self,
        id: ServerId,
        origin: &str,
    ) -> Result<Option<Stored<Credentials>>, VaultError> {
        Ok(
            match self.read_bound::<PasswordRecordIn>(id, ServerSecret::SavedPassword, origin)? {
                Record::Held(mut record, bytes) => Some((
                    Credentials {
                        email: std::mem::take(&mut record.email),
                        password: Zeroizing::new(std::mem::take(&mut record.password)),
                    },
                    bytes,
                )),
                Record::Absent | Record::Unreadable | Record::ForAnotherOrigin => None,
            },
        )
    }

    fn save_password(
        &self,
        id: ServerId,
        origin: &str,
        credentials: &Credentials,
    ) -> Result<(), VaultError> {
        self.vault.set(
            VaultItem::Server(id, ServerSecret::SavedPassword),
            &json(&PasswordRecordOut {
                origin,
                email: &credentials.email,
                password: &credentials.password,
            }),
        )
    }

    /// The re-check before a sign-in is filed, under the writer lock (`_writing`): the server is
    /// still listed under `origin`, no sign-out, removal or change of origin was asked for since
    /// the attempt began (`started`), and no attempt that began after this one has stored a
    /// sign-in or completed a typed one (newest begun wins: a slow restore on a retired runtime
    /// must not overwrite the token of a sign-in the person made after it began, nor store
    /// after a typed sign-in that could store nothing, while the person's sign-in is kept even
    /// if an older restore stored a refreshed token while it was out). Counts nothing: a keep is
    /// counted ([`Storage::count_keep`]) only once something was actually stored.
    fn may_keep(
        &self,
        _writing: &Writing<'_>,
        id: ServerId,
        origin: &str,
        started: Generation,
    ) -> Result<(), StorageError> {
        if self.listed_origin(id).as_deref() != Some(origin) {
            return Err(StorageError::UnknownServer);
        }
        let now = self.generation(id);
        if now.forgets != started.forgets || now.kept_attempt > started.attempts {
            return Err(StorageError::Superseded);
        }
        Ok(())
    }

    /// Something was stored for `id` by the attempt that began at `started` (under the writer
    /// lock, `writing`, after [`Storage::may_keep`] allowed it): count the keep, so a sign-out
    /// asked for before it does not delete what was stored, and an older attempt does not
    /// overwrite it; and clear a recorded sign-out ([`SavedServer::signed_out`]), so the next
    /// launch restores it. Never called when nothing was stored: a sign-out queued before such a
    /// sign-in must still forget what was stored before it.
    fn count_keep(
        &self,
        writing: &Writing<'_>,
        id: ServerId,
        started: Generation,
    ) -> Result<(), StoreError> {
        {
            let mut generations = self.generations();
            let generation = generations.entry(id).or_default();
            generation.keeps += 1;
            generation.kept_attempt = generation.kept_attempt.max(started.attempts);
        }
        self.mark_signed_out(writing, id, false)
    }

    /// A typed sign-in that began at `started` was completed and allowed by
    /// [`Storage::may_keep`] (under the writer lock, `_writing`): it is the person's newest
    /// intent whether or not anything could be stored for it, so no attempt that began before it
    /// stores anything after it. Counts no keep.
    fn order_after(&self, _writing: &Writing<'_>, id: ServerId, started: Generation) {
        let mut generations = self.generations();
        let generation = generations.entry(id).or_default();
        generation.kept_attempt = generation.kept_attempt.max(started.attempts);
    }

    /// Record (or clear) a sign-out of `id` in the list, under the writer lock. Writes only when
    /// the entry is listed and the mark changes.
    fn mark_signed_out(
        &self,
        writing: &Writing<'_>,
        id: ServerId,
        signed_out: bool,
    ) -> Result<(), StoreError> {
        if self
            .server(id)
            .is_none_or(|server| server.signed_out == signed_out)
        {
            return Ok(());
        }
        let ((), written) = self.edit_list(writing, |servers| {
            if let Some(server) = servers.iter_mut().find(|server| server.id == id) {
                server.signed_out = signed_out;
            }
        });
        written
    }

    /// Whether the list marks a sign-out of `id`. Not trusted: it only ever makes a restore
    /// refuse.
    fn marked_signed_out(&self, id: ServerId) -> bool {
        self.server(id).is_some_and(|server| server.signed_out)
    }

    /// Whether the vault holds the record of a sign-out of `id` (the tombstone,
    /// [`SignedOutRecord`]) in place of its token.
    fn vault_signed_out(&self, id: ServerId) -> Result<bool, VaultError> {
        let Some(bytes) = self
            .vault
            .get(VaultItem::Server(id, ServerSecret::SessionToken))?
        else {
            return Ok(false);
        };
        Ok(serde_json::from_slice::<SignedOutRecord>(&bytes).is_ok_and(|record| record.signed_out))
    }

    /// Delete the token item of `id` unless it holds the record of a sign-out: a sign-in that
    /// keeps nothing must not erase the vault's word that the person signed out (it is what
    /// stops a restore of a password the sign-out could not delete). Under the writer lock.
    fn delete_token_unless_signed_out(&self, id: ServerId) -> Result<(), VaultError> {
        if self.vault_signed_out(id)? {
            return Ok(());
        }
        self.vault
            .delete(VaultItem::Server(id, ServerSecret::SessionToken))
    }

    /// Persist the player's token after a sign-in, and the password per the opt-in, bound to
    /// `origin`. Under the writer lock, nothing is written unless [`Storage::may_keep`] allows
    /// it: a sign-in that finishes after the server was removed leaves no orphaned item, and one
    /// that finishes after the person signed out is not stored. Every caller has checked, before
    /// any secret was sent, that the port sends to `origin`; a player's transport never changes
    /// its origin, so that is not asked again here.
    fn keep_sign_in(
        &self,
        writing: &Writing<'_>,
        attempt: &Attempting<'_>,
        port: &impl SignInPort,
        credentials: &Credentials,
        remember_password: bool,
    ) -> Result<Kept, StorageError> {
        let Attempting {
            id,
            origin,
            started,
        } = *attempt;
        let mut warnings = Vec::new();
        self.may_keep(writing, id, origin, started)?;
        if !port.has_device_key() {
            // A token minted without a device key cannot be revoked from Account > Devices, so
            // it is never kept, and neither is a password typed with it. The token stored before
            // belongs to a sign-in this one replaced. Opting out still forgets a saved password.
            // Nothing is stored, so no keep is counted: a sign-out asked for before this still
            // forgets a password saved before it, and the record of a sign-out stays.
            let _ = self.delete_token_unless_signed_out(id);
            if !remember_password {
                if let Err(error) = self
                    .vault
                    .delete(VaultItem::Server(id, ServerSecret::SavedPassword))
                {
                    warnings.push(Warning::PasswordNotDeleted(error));
                }
            }
            warnings.push(Warning::NoDeviceKey);
            return Ok(Kept {
                stored: false,
                warnings,
                mark_not_cleared: None,
            });
        }
        // Saving the token replaces whatever the item held: a token from before, or the record of
        // a sign-out.
        let token_saved = match port.session_token() {
            Some(token) => match self.save_token(id, origin, &token) {
                Ok(()) => true,
                Err(error) => {
                    warnings.push(Warning::TokenNotSaved(error));
                    false
                }
            },
            None => false,
        };
        let password_saved = if remember_password {
            match self.save_password(id, origin, credentials) {
                Ok(()) => true,
                Err(error) => {
                    warnings.push(Warning::PasswordNotSaved(error));
                    false
                }
            }
        } else {
            if let Err(error) = self
                .vault
                .delete(VaultItem::Server(id, ServerSecret::SavedPassword))
            {
                // Opting out forgets a password saved earlier (`AppState.swift` line 849).
                warnings.push(Warning::PasswordNotDeleted(error));
            }
            false
        };
        let stored = token_saved || password_saved;
        if !token_saved {
            // A token left from before must not be restored next time. A kept sign-in (its
            // password was stored) also replaces the record of a sign-out; one that kept nothing
            // leaves that record in place.
            let _ = if stored {
                self.vault
                    .delete(VaultItem::Server(id, ServerSecret::SessionToken))
            } else {
                self.delete_token_unless_signed_out(id)
            };
        }
        let mark_not_cleared = if stored {
            self.count_keep(writing, id, started).err()
        } else {
            None
        };
        Ok(Kept {
            stored,
            warnings,
            mark_not_cleared,
        })
    }

    fn touch(
        &self,
        writing: &Writing<'_>,
        id: ServerId,
        now_unix_ms: i64,
    ) -> Result<(), StoreError> {
        if self.server(id).is_none() {
            return Ok(());
        }
        let ((), written) = self.edit_list(writing, |servers| {
            if let Some(server) = servers.iter_mut().find(|server| server.id == id) {
                server.last_used_unix_ms = Some(now_unix_ms);
            }
        });
        written
    }

    // --- rule f: add only after a successful sign-in -------------------------------------------

    /// Sign in to a server that is not saved yet, and save it only if that succeeds.
    ///
    /// One entry per origin: an origin already listed is refused with
    /// [`StorageError::AlreadySaved`] before the password is posted, and again under the writer
    /// lock (another add may have listed it meanwhile), whatever the shell asks. A list already
    /// holding [`MAX_SERVERS`] entries is refused the same way with [`StorageError::Full`].
    ///
    /// The player must send to `new.url`'s origin, checked before the password is posted; the
    /// entry is listed under that normalised origin and every secret is bound to it. On success
    /// the trust decisions are written first; if the vault refuses them the server is not added
    /// and whatever was written is removed (`AppState.swift` lines 602-618). A token or password
    /// that could not be stored does not undo the add: it is reported as a [`Warning`], as the
    /// Apple shells report it.
    ///
    /// When the sign-in succeeded but the server is not added (listed meanwhile, the vault
    /// refused the trust, the list could not be written), the token the server just issued is
    /// revoked through the player ([`SignInPort::revoke`]), outside the writer lock.
    pub fn add_after_sign_in(
        &self,
        new: NewServer,
        port: &mut impl SignInPort,
        credentials: Credentials,
        remember_password: bool,
        now_unix_ms: i64,
    ) -> Result<SignedIn, StorageError> {
        let origin = normalised_origin(&new.url).ok_or_else(|| {
            StorageError::InvalidAddress(format!("{} is not a server address", new.url))
        })?;
        if !Self::port_matches(port, &origin) {
            return Err(StorageError::OriginMismatch);
        }
        // One entry per origin: an origin already listed is that entry, opened with its own
        // trust and sign-in, never a second one.
        if let Some(saved) = self.saved_at(&origin) {
            return Err(StorageError::AlreadySaved(saved.id));
        }
        if self.full() {
            return Err(StorageError::Full);
        }
        match port.sign_in(&credentials.email, &credentials.password) {
            Attempt::SignedIn => {}
            Attempt::Rejected => return Ok(SignedIn::Rejected),
            Attempt::NotCompleted(message) => return Ok(SignedIn::NotCompleted(message)),
        }
        let outcome = self.file_new_server(
            new,
            &origin,
            port,
            &credentials,
            remember_password,
            now_unix_ms,
        );
        if outcome.is_err() {
            port.revoke();
        }
        outcome
    }

    /// [`Storage::add_after_sign_in`] once the sign-in succeeded: file the new server and its
    /// secrets under the writer lock. An error means nothing was kept.
    fn file_new_server(
        &self,
        new: NewServer,
        origin: &str,
        port: &impl SignInPort,
        credentials: &Credentials,
        remember_password: bool,
        now_unix_ms: i64,
    ) -> Result<SignedIn, StorageError> {
        let origin = origin.to_owned();
        let id = Uuid::new_v4();
        let writing = self.writing();
        // Listed by another add while this sign-in was out: nothing is written for a second
        // entry, and the token is revoked.
        if let Some(saved) = self.saved_at(&origin) {
            return Err(StorageError::AlreadySaved(saved.id));
        }
        if self.full() {
            return Err(StorageError::Full);
        }
        if let Err(error) = self.write_trust(id, &origin, &new.trust, now_unix_ms) {
            let _ = self.delete_all(id);
            return Err(error.into());
        }
        let server = SavedServer {
            id,
            name: new.name,
            url: origin.clone(),
            last_used_unix_ms: Some(now_unix_ms),
            signed_out: false,
        };
        let ((), written) = self.edit_list(&writing, |servers| servers.push(server));
        if let Err(error) = written {
            self.list().retain(|server| server.id != id);
            let _ = self.delete_all(id);
            return Err(error.into());
        }
        // A new id: nothing can have been forgotten or kept for it yet.
        let attempt = Attempting {
            id,
            origin: &origin,
            started: self.begin_attempt(id),
        };
        let Kept {
            mut warnings,
            mark_not_cleared,
            ..
        } = self.keep_sign_in(&writing, &attempt, port, credentials, remember_password)?;
        // A new entry is listed unmarked, so there is no mark to clear; said if it ever is.
        warnings.extend(mark_not_cleared.map(Warning::SignOutMarkNotCleared));
        Ok(SignedIn::Yes { id, warnings })
    }

    /// Sign in to a saved server with typed credentials (after its token was rejected or the
    /// person signed out). The player must send to the server's listed origin, checked before
    /// the password is posted and again before anything is written. A sign-in that succeeded but
    /// may not be kept ([`StorageError::Superseded`], [`StorageError::UnknownServer`]) has its
    /// token revoked through the player, outside the writer lock.
    pub fn sign_in(
        &self,
        id: ServerId,
        port: &mut impl SignInPort,
        credentials: Credentials,
        remember_password: bool,
        now_unix_ms: i64,
    ) -> Result<SignedIn, StorageError> {
        let started = self.begin_attempt(id);
        let origin = self.listed_origin(id).ok_or(StorageError::UnknownServer)?;
        if !Self::port_matches(port, &origin) {
            return Err(StorageError::OriginMismatch);
        }
        match port.sign_in(&credentials.email, &credentials.password) {
            Attempt::SignedIn => {}
            Attempt::Rejected => return Ok(SignedIn::Rejected),
            Attempt::NotCompleted(message) => return Ok(SignedIn::NotCompleted(message)),
        }
        let outcome = {
            let writing = self.writing();
            let attempt = Attempting {
                id,
                origin: &origin,
                started,
            };
            match self.keep_sign_in(&writing, &attempt, port, &credentials, remember_password) {
                Err(error) => Err(error),
                Ok(Kept {
                    stored,
                    mut warnings,
                    mark_not_cleared,
                }) => {
                    self.order_after(&writing, id, started);
                    if stored {
                        // The person signed in at this address and it was kept: what the server
                        // still holds for any other address is stale (#336).
                        self.forget_other_origins(&writing, id, &origin, &ServerSecret::ALL);
                    }
                    // The last-used write carries the whole list, mark cleared: if it lands, the
                    // mark is gone from disk and there is nothing to warn about.
                    if let Err(error) = self.touch(&writing, id, now_unix_ms) {
                        warnings.extend(mark_not_cleared.map(Warning::SignOutMarkNotCleared));
                        warnings.push(Warning::LastUsedNotSaved(error));
                    }
                    Ok(SignedIn::Yes { id, warnings })
                }
            }
        };
        if outcome.is_err() {
            port.revoke();
        }
        outcome
    }

    // --- rule b: restore -----------------------------------------------------------------------

    /// Sign a saved server's player in from what is stored: the token if it has not expired,
    /// else the saved password if the person opted in and the player sends a device key, else
    /// nothing.
    ///
    /// Only secrets stored for the origin the player sends to are tried; the player must send to
    /// the server's listed origin, or nothing is tried. A secret stored for another origin is
    /// neither sent nor deleted. Nothing is tried after the person signed out of the server and
    /// before a sign-in was kept again, even if the sign-out's delete has not landed yet.
    ///
    /// A secret the server rejects is deleted so it is not tried again, unless the vault holds a
    /// different one by then (another sign-in stored it meanwhile). A secret that could not be
    /// tried (the server is unreachable, answered with an error, or the vault is locked) is kept,
    /// and the password is not tried after a token that could not be tried: it would fail the
    /// same way, and posting it would only mint a second token. A refreshed token, or the token a
    /// saved-password sign-in minted, is kept only under [`Storage::may_keep`]'s rule; one that
    /// may not be kept is revoked through the player, and the restore ends signed out.
    pub fn restore(&self, id: ServerId, port: &mut impl SignInPort, now_unix_ms: i64) -> Restored {
        let started = self.begin_attempt(id);
        let Some(origin) = self.listed_origin(id) else {
            return Restored::SignedOut;
        };
        if !Self::port_matches(port, &origin) {
            return Restored::OriginMismatch;
        }
        if self.signed_out_since_last_keep(id) {
            return Restored::SignedOut;
        }
        // The vault's record of a sign-out in an earlier run that did not finish: nothing is
        // tried, whatever the list says (an edit that clears the list's mark changes nothing).
        // The deletes are `finish_sign_outs`'s, at launch.
        match self.vault_signed_out(id) {
            Err(error) => return Restored::VaultUnavailable(error),
            Ok(true) => return Restored::SignedOut,
            Ok(false) => {}
        }
        if self.marked_signed_out(id) {
            // Only the list says so: refuse, and delete nothing. The list alone never makes a
            // secret be used or deleted. The person is told when there was something to use.
            let held = matches!(self.stored_token(id, &origin), Ok(Some(_)))
                || matches!(self.stored_password(id, &origin), Ok(Some(_)));
            return if held {
                Restored::ListedAsSignedOut
            } else {
                Restored::SignedOut
            };
        }
        let token_item = VaultItem::Server(id, ServerSecret::SessionToken);
        match self.stored_token(id, &origin) {
            Err(error) => return Restored::VaultUnavailable(error),
            Ok(Some((token, stored))) => {
                let expired = token
                    .expires_at_unix_ms
                    .is_some_and(|expires| expires <= now_unix_ms);
                if expired {
                    let _ = self.delete_if_unchanged(token_item, &stored);
                } else {
                    match port.restore(&token) {
                        Attempt::SignedIn => {
                            // The player may hold a refreshed copy; keep what it uses, under the
                            // same rule as any sign-in. A copy that may not be kept was issued
                            // for a result that is discarded.
                            let discarded = {
                                let writing = self.writing();
                                let discarded = match port.session_token() {
                                    Some(current) if current != token => {
                                        match self.may_keep(&writing, id, &origin, started) {
                                            Ok(()) => {
                                                if self.save_token(id, &origin, &current).is_ok() {
                                                    let _ = self.count_keep(&writing, id, started);
                                                }
                                                false
                                            }
                                            Err(_) => true,
                                        }
                                    }
                                    _ => false,
                                };
                                if !discarded {
                                    let _ = self.touch(&writing, id, now_unix_ms);
                                }
                                discarded
                            };
                            if discarded {
                                port.revoke();
                                return Restored::SignedOut;
                            }
                            return Restored::WithToken;
                        }
                        Attempt::Rejected => {
                            let _ = self.delete_if_unchanged(token_item, &stored);
                        }
                        Attempt::NotCompleted(message) => return Restored::NotCompleted(message),
                    }
                }
            }
            Ok(None) => {}
        }

        // A password sign-in without a device key would mint a token no device entry can revoke,
        // and one more at every launch: the person signs in by hand instead (and is told the
        // sign-in will not be remembered).
        if !port.has_device_key() {
            return Restored::SignedOut;
        }
        let (credentials, stored) = match self.stored_password(id, &origin) {
            Err(error) => return Restored::VaultUnavailable(error),
            Ok(None) => return Restored::SignedOut,
            Ok(Some(found)) => found,
        };
        match port.sign_in(&credentials.email, &credentials.password) {
            Attempt::SignedIn => {
                let kept = {
                    let writing = self.writing();
                    let attempt = Attempting {
                        id,
                        origin: &origin,
                        started,
                    };
                    let kept = self.keep_sign_in(&writing, &attempt, port, &credentials, true);
                    if kept.is_ok() {
                        let _ = self.touch(&writing, id, now_unix_ms);
                    }
                    kept
                };
                if kept.is_err() {
                    // Not listed any more, signed out meanwhile, or a newer attempt was kept: the
                    // token this sign-in minted is not kept, so it is revoked.
                    port.revoke();
                    return Restored::SignedOut;
                }
                Restored::WithSavedPassword
            }
            Attempt::Rejected => {
                // The password changed on the server: stop retrying a dead secret
                // (`AppState.swift` lines 817-820).
                let _ = self.delete_if_unchanged(
                    VaultItem::Server(id, ServerSecret::SavedPassword),
                    &stored,
                );
                Restored::SignedOut
            }
            Attempt::NotCompleted(message) => Restored::NotCompleted(message),
        }
    }

    /// Whether a sign-in (token or saved password) is stored for the server's listed origin.
    pub fn has_sign_in(&self, id: ServerId) -> Result<bool, VaultError> {
        let Some(origin) = self.listed_origin(id) else {
            return Ok(false);
        };
        Ok(self.stored_token(id, &origin)?.is_some()
            || self.stored_password(id, &origin)?.is_some())
    }

    // --- rule e: sign out ----------------------------------------------------------------------

    /// The person signed out of `id`: record it now, at once and without touching the vault (so
    /// a UI thread may call it), and return the request [`Storage::sign_out`] carries out.
    ///
    /// From this call on, a sign-in or restore that began before it is not kept, and nothing
    /// stored is restored until a sign-in is kept again.
    pub fn begin_sign_out(&self, id: ServerId) -> SignOutRequest {
        let mut generations = self.generations();
        let generation = generations.entry(id).or_default();
        generation.forgets += 1;
        generation.signed_out_at = Some(generation.keeps);
        SignOutRequest {
            id,
            keeps: generation.keeps,
        }
    }

    /// Forget the server's sign-in on this machine: the token and the saved password, as the
    /// Apple shells' `logout` does (`AppState.swift` lines 911-913). The pin and the
    /// acknowledgement stay: they describe the server, not the account. The caller revokes the
    /// token through the player first; the local secrets go whether or not that reached the
    /// server.
    ///
    /// Under the writer lock, and only what was stored when the person asked: if a sign-in was
    /// kept since [`Storage::begin_sign_out`] (the person signed in again before this ran), it is
    /// theirs and nothing is deleted.
    ///
    /// Durable, in this order: (1) the token item is replaced by the vault's record of the
    /// sign-out, bound to the listed origin ([`SignedOutRecord`]; best effort: a vault that
    /// refuses it does not stop the sign-out); (2) the sign-out is marked in the list
    /// ([`SavedServer::signed_out`]); (3) the saved password is deleted, and the token too when
    /// no record replaced it. When every delete has landed the record and the mark go as well.
    /// If the process dies before that, or a delete fails, nothing stored is restored, and the
    /// next launch finishes the deletes if the vault holds the record
    /// ([`Storage::finish_sign_outs`]).
    pub fn sign_out(&self, request: SignOutRequest) -> Result<(), SignOutError> {
        let id = request.id;
        let writing = self.writing();
        if self.generation(id).keeps != request.keeps {
            return Ok(());
        }
        let token_item = VaultItem::Server(id, ServerSecret::SessionToken);
        let recorded_in_vault = self.listed_origin(id).is_some_and(|origin| {
            self.vault
                .set(
                    token_item,
                    &json(&SignedOutRecord {
                        origin,
                        signed_out: true,
                    }),
                )
                .is_ok()
        });
        let recorded = self.mark_signed_out(&writing, id, true);
        let password = self
            .vault
            .delete(VaultItem::Server(id, ServerSecret::SavedPassword));
        let token = if recorded_in_vault {
            Ok(())
        } else {
            self.vault.delete(token_item)
        };
        match password.and(token) {
            Ok(()) => {
                // Finished: nothing is left for the record or the mark to protect.
                if !recorded_in_vault || self.vault.delete(token_item).is_ok() {
                    let _ = self.mark_signed_out(&writing, id, false);
                }
                Ok(())
            }
            Err(vault) => Err(SignOutError {
                vault,
                recorded_in_vault,
                not_recorded: recorded.err(),
            }),
        }
    }

    /// At launch, off the UI thread: finish every sign-out an earlier run began and did not
    /// finish (cut short, or a delete refused), on the vault's word only. For each listed server
    /// whose vault holds the record of a sign-out ([`SignedOutRecord`]), the saved password and
    /// then the record are deleted, and the list's mark is cleared; the shell tells the person.
    /// A server the list marks as signed out but whose vault holds no record is left alone
    /// ([`Storage::restore`] refuses it). Reads each listed server's token item once. Each
    /// server is checked under the writer lock, so a sign-in kept meanwhile is never deleted.
    pub fn finish_sign_outs(&self) -> FinishedSignOuts {
        let ids: Vec<ServerId> = self.list().iter().map(|server| server.id).collect();
        let mut report = FinishedSignOuts::default();
        for id in ids {
            let writing = self.writing();
            if self.server(id).is_none() {
                continue;
            }
            match self.finish_sign_out(&writing, id) {
                Ok(true) => report.finished.push(id),
                Ok(false) => {}
                Err(error) => {
                    report.error.get_or_insert(error);
                }
            }
        }
        report
    }

    /// [`Storage::finish_sign_outs`] for one server, under the writer lock (`writing`): whether
    /// the vault held the record and the sign-out is now finished.
    fn finish_sign_out(&self, writing: &Writing<'_>, id: ServerId) -> Result<bool, VaultError> {
        if !self.vault_signed_out(id)? {
            return Ok(false);
        }
        self.vault
            .delete(VaultItem::Server(id, ServerSecret::SavedPassword))?;
        self.vault
            .delete(VaultItem::Server(id, ServerSecret::SessionToken))?;
        let _ = self.mark_signed_out(writing, id, false);
        Ok(true)
    }

    // --- rule d: remove ------------------------------------------------------------------------

    fn delete_all(&self, id: ServerId) -> Result<(), VaultError> {
        let mut first_error = None;
        for kind in ServerSecret::ALL {
            if let Err(error) = self.vault.delete(VaultItem::Server(id, kind)) {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Remove a server and every vault item it has. The entry leaves the list even if a vault
    /// delete fails (a server the person removed must not stay in the list), and the failure is
    /// returned so the person can be told (`ServerStore.swift` `remove`). An entry set aside
    /// ([`Storage::set_aside`]) is removed the same way.
    ///
    /// Under the writer lock: a sign-in being filed for this server finishes first and its items
    /// are deleted here, or it starts after and finds the server gone. If the list cannot be
    /// written the entry is still gone from this run and every vault item is still deleted; the
    /// error says the entry may be listed again at the next launch (with nothing stored).
    pub fn remove(&self, id: ServerId) -> Result<(), StorageError> {
        let writing = self.writing();
        self.bump_forgets(id);
        let was_set_aside = {
            let mut aside = self.aside();
            let before = aside.len();
            aside.retain(|server| server.id != id);
            aside.len() != before
        };
        let (listed, written) = self.edit_list(&writing, |servers| {
            let before = servers.len();
            servers.retain(|server| server.id != id);
            servers.len() != before || was_set_aside
        });
        if !listed {
            return Err(StorageError::UnknownServer);
        }
        let vault = self.delete_all(id);
        written?;
        vault.map_err(Into::into)
    }

    // --- rule c: address change ----------------------------------------------------------------

    /// Move a saved server to `new_address`.
    ///
    /// Everything stored for a server was issued for, or granted to, one origin. When the origin
    /// changes the token, saved password, pin and acknowledgement are deleted first, and the
    /// address moves only if every delete succeeded (`ServerAddressChange.swift`); a sign-in in
    /// flight for the old origin is not kept. All of it under the writer lock, which every vault
    /// write for a server takes, so no sign-in can be filed between the deletes and the move.
    /// The same origin, spelt differently, keeps them. One entry per origin: an origin another
    /// listed entry already has is refused with [`StorageError::AlreadySaved`] (that entry's id)
    /// before anything is deleted.
    pub fn change_address(
        &self,
        id: ServerId,
        new_address: &str,
    ) -> Result<AddressChanged, StorageError> {
        let writing = self.writing();
        let old = self.server(id).ok_or(StorageError::UnknownServer)?;
        // Normalise only: whether an `http://` address may be used is the acknowledgement's
        // question, asked separately.
        let url = crate::server_url::connect_candidates(new_address, true)
            .map_err(|error| StorageError::InvalidAddress(error.to_string()))?
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::InvalidAddress("no address".into()))?;
        let taken = self
            .list()
            .iter()
            .find(|server| {
                server.id != id && normalised_origin(&server.url).as_deref() == Some(url.as_str())
            })
            .map(|server| server.id);
        if let Some(other) = taken {
            return Err(StorageError::AlreadySaved(other));
        }
        let secrets_cleared = changes_origin(&old.url, &url);
        if secrets_cleared {
            self.bump_forgets(id);
            self.delete_all(id)?;
        }
        let ((), written) = self.edit_list(&writing, |servers| {
            if let Some(server) = servers.iter_mut().find(|server| server.id == id) {
                server.url.clone_from(&url);
            }
        });
        written?;
        Ok(AddressChanged {
            url,
            secrets_cleared,
        })
    }
}

/// The servers in a stored list and the entries set aside (one entry per origin: a later entry
/// for an origin an earlier one has joins those set aside, and an entry set aside before whose
/// origin no listed entry has any more is listed again), or why the list cannot be used.
fn decode_list(bytes: &[u8]) -> Result<(Vec<SavedServer>, Vec<SavedServer>), String> {
    let file = serde_json::from_slice::<ListFile>(bytes).map_err(|error| error.to_string())?;
    if file.version != LIST_VERSION {
        return Err(format!("version {} is not supported", file.version));
    }
    let total = file.servers.len() + file.set_aside.len();
    if total > MAX_SERVERS {
        return Err(format!(
            "{total} servers, more than the {MAX_SERVERS} allowed"
        ));
    }
    let mut ids = std::collections::HashSet::new();
    if !file
        .servers
        .iter()
        .chain(&file.set_aside)
        .all(|server| ids.insert(server.id))
    {
        return Err("a server is listed twice".into());
    }
    let mut origins = std::collections::HashSet::new();
    let mut servers = Vec::with_capacity(file.servers.len());
    let mut set_aside = Vec::new();
    // Entries set aside earlier come after the listed ones: one whose origin is listed stays
    // aside, and the first of any others for an origin nobody lists comes back.
    let listed = file.servers.len();
    for (index, server) in file.servers.into_iter().chain(file.set_aside).enumerate() {
        let duplicate =
            normalised_origin(&server.url).is_some_and(|origin| !origins.insert(origin));
        if duplicate || (index >= listed && normalised_origin(&server.url).is_none()) {
            set_aside.push(server);
        } else {
            servers.push(server);
        }
    }
    Ok((servers, set_aside))
}

/// What to tell the person about entries set aside for a duplicate origin, if any.
fn describe_set_aside(set_aside: &[SavedServer]) -> Option<String> {
    if set_aside.is_empty() {
        return None;
    }
    Some(format!(
        "The saved server list has the same address more than once, so only the first entry for \
         it is used. {} not in use; removing {} deletes what this Mac stored for {}.",
        if set_aside.len() == 1 {
            "The other entry is shown below as"
        } else {
            "The others are shown below as"
        },
        if set_aside.len() == 1 { "it" } else { "one" },
        if set_aside.len() == 1 {
            "it"
        } else {
            "that entry"
        },
    ))
}

/// Whether two base URLs name different origins (scheme, host, port; default ports filled in).
/// Anything that does not parse counts as different, so an unreadable address keeps no secrets.
pub fn changes_origin(old: &str, new: &str) -> bool {
    match (url::Url::parse(old), url::Url::parse(new)) {
        (Ok(a), Ok(b)) => {
            let (a, b) = (a.origin(), b.origin());
            !(a.is_tuple() && a == b)
        }
        _ => true,
    }
}

#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
