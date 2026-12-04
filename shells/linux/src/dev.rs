//! Development-only auto-login for unattended verification against a live test rig.
//!
//! The Linux counterpart of `shells/macos/Sources/QuasarClient/Models/DevTokenLogin.swift`, with
//! the same semantics:
//!
//! - Active only when **all three** of `PHOTON_DEV_API`, `PHOTON_DEV_TOKEN` and
//!   `PHOTON_DEV_TLS_SHA256` are set. Any one missing and this is a no-op.
//! - **No trust-on-first-contact.** The certificate the control plane presents is read back by
//!   [`crate::tls::probe_leaf`] and pinned *only* if its SHA-256 matches `PHOTON_DEV_TLS_SHA256`
//!   exactly. That expected value comes from an out-of-band handshake the operator's own machine
//!   performed (`scripts/dev/rig-dev-login.sh`'s `openssl s_client`), never from anything this app or
//!   the server claims about itself. No match, no login: the app falls through to the normal
//!   server list with a message on stderr.
//! - The injected server is removed, with its token, when the app exits.
//!
//! Unlike the macOS path this checks the **leaf only**, not every certificate in the chain. That
//! is strictly narrower and matches what [`crate::tls`] enforces afterwards: pinning an
//! intermediate would create a pin that later connections could not satisfy.
//!
//! The token is never logged, never printed, and goes only where every other token goes.

use crate::config::{self, ServerEntry, Store, StoredToken};
use crate::tls;

/// What the dev path decided, for the caller to act on and (for a failure) to show.
pub enum DevLogin {
    /// Not configured — the ordinary flow applies.
    NotConfigured,
    /// A server was injected, pinned, and made active; the ordinary restore-from-stored-token
    /// path takes it from here.
    ///
    /// Carries no id on purpose: the store already remembers which entry this run injected
    /// (`Store::mark_injected`), because that is what has to survive until the termination
    /// cleanup. A second copy here would be a second source of truth for the same fact.
    Injected,
    /// Configured but refused. The message is already on stderr; the app continues normally.
    Refused(String),
}

/// Attempt the dev login, mutating `store` only on success.
pub fn attempt(store: &mut Store) -> DevLogin {
    let (Ok(api), Ok(token), Ok(expected_hex)) = (
        std::env::var("PHOTON_DEV_API"),
        std::env::var("PHOTON_DEV_TOKEN"),
        std::env::var("PHOTON_DEV_TLS_SHA256"),
    ) else {
        return DevLogin::NotConfigured;
    };
    if api.trim().is_empty() || token.trim().is_empty() || expected_hex.trim().is_empty() {
        return DevLogin::NotConfigured;
    }

    let base_url = match config::normalize_server_url(&api) {
        Ok(url) => url,
        Err(error) => return refuse(format!("PHOTON_DEV_API ('{api}') is unusable: {error}")),
    };
    let expected = match quasar_client_core::tls_pin::parse_pin(&expected_hex) {
        Ok(pin) => quasar_client_core::tls_pin::hex_lower(&pin),
        Err(error) => return refuse(format!("PHOTON_DEV_TLS_SHA256 is unusable: {error}")),
    };

    let presented = match tls::probe_leaf(&base_url) {
        Ok(Some(leaf)) => leaf,
        Ok(None) => {
            return refuse(format!(
                "{base_url} is plain HTTP, so there is no certificate to match against \
                 PHOTON_DEV_TLS_SHA256"
            ))
        }
        Err(error) => {
            return refuse(format!(
                "could not read {base_url}'s TLS certificate ({error})"
            ))
        }
    };
    if presented.sha256 != expected {
        return refuse(format!(
            "{base_url} presented {} but PHOTON_DEV_TLS_SHA256 expects {expected}; \
             refusing to trust an unverified certificate",
            presented.sha256
        ));
    }

    let mut entry = ServerEntry::new("Dev (rig)", base_url.clone());
    entry.pinned_sha256 = Some(presented.sha256);
    entry.allows_insecure_http = false;
    let id = entry.id;

    if let Err(error) = store.add(entry) {
        return refuse(format!("could not save the dev server entry ({error})"));
    }
    if let Err(error) = store.set_token(
        id,
        Some(StoredToken {
            access_token: token,
            // The rig mints the token out of band and does not say when it expires. Policy treats
            // an unknown expiry as "the server declared none" — which is the honest reading, and
            // better than inventing a deadline the shell would then warn about.
            expires_at_unix_ms: None,
        }),
    ) {
        let _ = store.remove(id);
        return refuse(format!("could not save the dev token ({error})"));
    }
    if let Err(error) = store.set_active(Some(id)) {
        let _ = store.remove(id);
        return refuse(format!("could not select the dev server ({error})"));
    }
    store.mark_injected(id);

    eprintln!("photon-dev-login: pinned and selected {base_url} as a dev-injected server");
    DevLogin::Injected
}

fn refuse(message: String) -> DevLogin {
    eprintln!("photon-dev-login: aborted — {message}");
    DevLogin::Refused(message)
}
