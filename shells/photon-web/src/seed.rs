//! The browser build's storage: in memory, seeded with this origin and the web app's token.
//!
//! The person signed in through the React app; its token is in `localStorage` or
//! `sessionStorage` (`quasar.auth.token`). The page's server is the only server, so the app model
//! starts with it saved and signed in, and restores that sign-in as it does a stored one on any
//! platform (`AppModel::start_from_storage`, core's `Storage::restore`). Nothing is written back to
//! the web app's stores, and nothing outlives the page.

use quasar_client_core::sync::Mutex;
use std::sync::PoisonError;

use photon::storage::{AnyList, AnyVault, AppStorage};
use quasar_client_core::player::SessionToken;
use quasar_client_core::storage::{
    Attempt, Credentials, ListStore, NewServer, SecretVault, SignInPort, Storage, StoreError,
    StoredTrust, VaultItem,
};

const TOKEN_KEY: &str = "quasar.auth.token";
const EXPIRES_KEY: &str = "quasar.auth.expires_at";
const USER_KEY: &str = "quasar.auth.user";

/// The web app's token, from whichever store holds it.
pub fn web_token() -> Option<SessionToken> {
    let (_, token, expires) = signed_in_store()?;
    Some(SessionToken {
        access_token: token,
        expires_at_unix_ms: Some(expires as i64),
    })
}

/// The id of the account that sign-in is for: the web app's stored user (JSON with an `id`),
/// which it keeps in the same store as the token.
pub fn web_account_id() -> Option<String> {
    let (store, _, _) = signed_in_store()?;
    let user = store.get_item(USER_KEY).ok().flatten()?;
    let user: serde_json::Value = serde_json::from_str(&user).ok()?;
    match &user["id"] {
        serde_json::Value::String(id) if !id.is_empty() => Some(id.clone()),
        serde_json::Value::Number(id) => Some(id.to_string()),
        _ => None,
    }
}

/// The store that holds the web app's usable sign-in, with its token and when that expires
/// (UNIX ms).
fn signed_in_store() -> Option<(web_sys::Storage, String, f64)> {
    let window = web_sys::window()?;
    let stores = [window.local_storage(), window.session_storage()];
    for store in stores.into_iter().flatten().flatten() {
        let Ok(Some(token)) = store.get_item(TOKEN_KEY) else {
            continue;
        };
        if token.is_empty() {
            continue;
        }
        // As the bootstrap reads it (`routes.js` `webToken`): no or an unreadable expiry, or a
        // past one, is skipped so a valid token in a later store is not shadowed.
        let Some(expires) = store
            .get_item(EXPIRES_KEY)
            .ok()
            .flatten()
            .map(|text| js_sys::Date::parse(&text))
            .filter(|ms| ms.is_finite() && *ms > js_sys::Date::now())
        else {
            continue;
        };
        return Some((store, token, expires));
    }
    None
}

/// The page's origin (`scheme://host[:port]`).
pub fn origin() -> Option<String> {
    web_sys::window()?.location().origin().ok()
}

/// A list store in memory.
#[derive(Default)]
struct MemoryList(Mutex<Option<Vec<u8>>>);

impl ListStore for MemoryList {
    fn read(&self) -> Result<Option<Vec<u8>>, StoreError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone())
    }

    fn write(&self, bytes: &[u8]) -> Result<(), StoreError> {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(bytes.to_vec());
        Ok(())
    }

    fn set_aside(&self) -> Result<String, StoreError> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
        Ok("(memory)".into())
    }
}

/// Hands storage the token the web app already holds, as a sign-in that has just succeeded.
struct WebSignIn {
    origin: String,
    token: SessionToken,
}

impl SignInPort for WebSignIn {
    fn server_origin(&self) -> Option<String> {
        Some(self.origin.clone())
    }

    fn has_device_key(&self) -> bool {
        // The token was issued to the web app; storage keeps it for this page only.
        true
    }

    fn restore(&mut self, _token: &SessionToken) -> Attempt {
        Attempt::SignedIn
    }

    fn sign_in(&mut self, _email: &str, _password: &str) -> Attempt {
        Attempt::SignedIn
    }

    fn session_token(&self) -> Option<SessionToken> {
        Some(self.token.clone())
    }

    fn revoke(&mut self) {
        // Never revoke the web app's token: it is the person's sign-in in the other document.
    }
}

/// Storage holding this origin, signed in with the web token. `Err`: why it could not be made
/// (no token: the bootstrap sends the person to sign-in before the module starts, so this is a
/// token that expired or was cleared meanwhile).
pub fn storage(now_unix_ms: i64) -> Result<AppStorage, String> {
    let origin = origin().ok_or("the page has no origin")?;
    let token = web_token().ok_or("signed out")?;
    let vault = photon::platform::secure_vault(photon::storage::naming());
    // The web app's device key, so this page's capability report lands on the device row the
    // shared token is bound to (the row the server plans this page's launches from). The vault
    // is this page's memory only; without the key, core makes one up and no report is sent.
    if let Some(key) = crate::page::device_facts().key {
        if let Err(error) = vault.set(VaultItem::DeviceKey, key.as_bytes()) {
            photon::log_line!("photon-web: the device key could not be kept: {error:?}");
        }
    }
    let storage = Storage::open(AnyVault::new(vault), AnyList::new(MemoryList::default()));
    let trust = StoredTrust {
        leaf_sha256: None,
        // A page served over plain http is on a LAN or this machine; the browser already loaded
        // it so, and core's gate would otherwise refuse to send the token.
        lan_http_acknowledged: origin.starts_with("http://"),
    };
    let new = NewServer {
        name: web_sys::window()
            .and_then(|w| w.location().host().ok())
            .unwrap_or_else(|| "Quasar".into()),
        url: origin.clone(),
        trust,
    };
    let mut port = WebSignIn { origin, token };
    let credentials = Credentials {
        email: String::new(),
        password: Default::default(),
    };
    storage
        .add_after_sign_in(new, &mut port, credentials, false, now_unix_ms)
        .map_err(|error| error.to_string())?;
    Ok(storage)
}
