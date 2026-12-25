//! The browser build's storage: in memory, seeded with this origin and the web app's token.
//!
//! The person signed in through the React app; its token is in `localStorage` or
//! `sessionStorage` (`quasar.auth.token`). The page's server is the only server, so the app model
//! starts with it saved and signed in, and restores that sign-in as it does a stored one on any
//! platform (`AppModel::start_from_storage`, core's `Storage::restore`). The module writes nothing
//! to the web app's stores and removes nothing from them (the bootstrap does what a sign-out or a
//! refused token asks for, `web/routes.js`), and nothing outlives the page.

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

/// The web app's token, from whichever store holds it.
pub fn web_token() -> Option<SessionToken> {
    let (token, expires) = signed_in_store()?;
    Some(SessionToken {
        access_token: token,
        expires_at_unix_ms: Some(expires as i64),
    })
}

/// The id of the account whose stored sign-in the bootstrap chose for this page, where it
/// could tell, written as core writes an account's id.
pub fn web_account_id() -> Option<String> {
    let id = chosen_sign_in()?.1?;
    Some(match uuid::Uuid::parse_str(&id) {
        Ok(id) => id.to_string(),
        Err(_) => id,
    })
}

/// The sign-in the bootstrap chose for this page (`globalThis.photonSignIn`, `routes.js`
/// `signInForModule`): which store holds it, the account's id, and its answer to "is this
/// token the one you chose?". Never the token. The module chooses no store itself, so it
/// cannot choose another one than the page did.
fn chosen_sign_in() -> Option<(web_sys::Storage, Option<String>, js_sys::Function)> {
    use wasm_bindgen::{JsCast, JsValue};
    let handed =
        js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("photonSignIn")).ok()?;
    let read = |key: &str| js_sys::Reflect::get(&handed, &JsValue::from_str(key)).ok();
    let window = web_sys::window()?;
    let store = match read("store")?.as_string()?.as_str() {
        "local" => window.local_storage(),
        "session" => window.session_storage(),
        _ => return None,
    };
    let chose = read("chose")?.dyn_into::<js_sys::Function>().ok()?;
    let account = read("id").and_then(|id| id.as_string());
    Some((store.ok().flatten()?, account, chose))
}

/// The page's token and when it expires (UNIX ms): read from the store the bootstrap chose,
/// while it is usable (as the bootstrap reads it, `routes.js` `storedSignIn`: no or an
/// unreadable expiry, or a past one, is none) and still the token the bootstrap chose. A
/// sign-in written there since, whole or half, is not this page's.
fn signed_in_store() -> Option<(String, f64)> {
    use wasm_bindgen::JsValue;
    let (store, _, chose) = chosen_sign_in()?;
    let token = store
        .get_item(TOKEN_KEY)
        .ok()
        .flatten()
        .filter(|token| !token.is_empty())?;
    let expires = store
        .get_item(EXPIRES_KEY)
        .ok()
        .flatten()
        .map(|text| js_sys::Date::parse(&text))
        .filter(|ms| ms.is_finite() && *ms > js_sys::Date::now())?;
    let chosen = chose
        .call1(&JsValue::NULL, &JsValue::from_str(&token))
        .ok()?
        .as_bool()?;
    chosen.then_some((token, expires))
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
        // Storage asks this of a sign-in it was handed and could not keep. The token is the web
        // app's, in use by this page and perhaps by other tabs, and that is no reason to end
        // it. It is revoked where its account's sign-in ends: by a sign-out inside the page
        // (core's `sign_out`), and by the bootstrap when an open page ends because of the
        // stored sign-in and its own token is the stored one no more (`web/routes.js`).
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
