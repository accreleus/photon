//! Where the control plane is and who signs in. Lab credentials come from the environment only
//! (`PHOTON_E2E_*`); they are handed to the worker and the app in their environment, never written
//! to disk, and every literal is replaced in the bundle before it is checked.

use std::process::Command;

use crate::scrub::Known;

pub const API: &str = "PHOTON_E2E_API";
pub const TLS_SHA256: &str = "PHOTON_E2E_TLS_SHA256";
pub const TOKEN: &str = "PHOTON_E2E_TOKEN";
pub const EMAIL: &str = "PHOTON_E2E_EMAIL";
pub const PASSWORD: &str = "PHOTON_E2E_PASSWORD";
/// The lab app `launch-hold` takes for `"default"`: an app id or its exact name.
pub const APP: &str = "PHOTON_E2E_APP";

#[derive(Clone, Default)]
pub struct Creds {
    /// `https://host:port`.
    pub api: String,
    /// The leaf's SHA-256 (lowercase hex) for a self-signed control plane.
    pub tls_sha256: Option<String>,
    pub token: Option<String>,
    pub email: Option<String>,
    pub password: Option<String>,
}

/// Never printed: only which parts are present.
impl std::fmt::Debug for Creds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Creds")
            .field("tls_sha256", &self.tls_sha256.is_some())
            .field("token", &self.token.is_some())
            .field("email", &self.email.is_some())
            .field("password", &self.password.is_some())
            .finish_non_exhaustive()
    }
}

fn var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

impl Creds {
    /// From `PHOTON_E2E_*`: the API, and a token or an e-mail and password.
    pub fn from_env() -> Result<Creds, String> {
        let api = var(API).ok_or(format!("{API} is not set"))?;
        if !api.starts_with("https://") {
            return Err(format!("{API} must be an https:// origin"));
        }
        let creds = Creds {
            api,
            tls_sha256: var(TLS_SHA256),
            token: var(TOKEN),
            email: var(EMAIL),
            password: var(PASSWORD),
        };
        if creds.token.is_none() && (creds.email.is_none() || creds.password.is_none()) {
            return Err(format!("set {TOKEN}, or {EMAIL} and {PASSWORD}"));
        }
        creds.check_lengths()?;
        Ok(creds)
    }

    /// A secret shorter than 8 characters cannot be removed from a bundle without damaging
    /// unrelated text (quasar's rule), so the run refuses to start with one.
    pub fn check_lengths(&self) -> Result<(), String> {
        let short = |value: &Option<String>| value.as_ref().is_some_and(|v| v.chars().count() < 8);
        let local = self
            .email
            .as_ref()
            .map(|email| email.split('@').next().unwrap_or("").to_owned());
        if short(&self.token) || short(&self.password) || short(&local) {
            return Err(
                "the token, the password and the e-mail's local part must each be at least 8 characters (shorter ones cannot be scrubbed from a bundle)"
                    .into(),
            );
        }
        Ok(())
    }

    /// Keep these out of a child's environment (the app: it signs in with `PHOTON_DEV_*`, or with
    /// what the worker types).
    pub fn remove_from(command: &mut Command) {
        for name in [API, TLS_SHA256, TOKEN, EMAIL, PASSWORD] {
            command.env_remove(name);
        }
    }

    /// Hand these to a child process (the worker) in its environment.
    pub fn apply(&self, command: &mut Command) {
        command.env(API, &self.api);
        for (name, value) in [
            (TLS_SHA256, &self.tls_sha256),
            (TOKEN, &self.token),
            (EMAIL, &self.email),
            (PASSWORD, &self.password),
        ] {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }

    /// The host part of the API (`host` or `host:port` without the scheme).
    pub fn host(&self) -> String {
        let rest = self.api.trim_start_matches("https://");
        let authority = rest.split('/').next().unwrap_or(rest);
        let host = match authority.rfind(':') {
            Some(colon) if !authority.ends_with(']') => &authority[..colon],
            _ => authority,
        };
        host.trim_start_matches('[')
            .trim_end_matches(']')
            .to_owned()
    }

    /// The literals replaced in every bundle file, with their markers: the token, the password,
    /// the e-mail, and (in a lab) the stack's host.
    pub fn known_secrets(&self, lab: bool) -> Vec<Known> {
        let mut known = Vec::new();
        let mut add = |literal: &str, marker: &'static str| {
            known.push(Known {
                literal: literal.to_owned(),
                marker,
            })
        };
        if let Some(token) = &self.token {
            add(token, "<token>");
        }
        if let Some(password) = &self.password {
            add(password, "<credential>");
        }
        if lab {
            if let Some(email) = &self.email {
                add(email, "<user>");
            }
            add(&self.api, "<stack>");
            add(&self.host(), "<stack>");
        }
        known
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_and_the_known_secrets() {
        let creds = Creds {
            api: "https://stack.example:8443".into(),
            tls_sha256: None,
            token: Some("tok-123456789".into()),
            email: Some("tester-one@example.com".into()),
            password: Some("long-enough-pw".into()),
        };
        assert_eq!(creds.host(), "stack.example");
        let known = creds.known_secrets(true);
        let has = |literal: &str, marker: &str| {
            known
                .iter()
                .any(|k| k.literal == literal && k.marker == marker)
        };
        assert!(has("stack.example", "<stack>"));
        assert!(has("tok-123456789", "<token>"));
        assert!(has("tester-one@example.com", "<user>"));
        assert!(
            !format!("{creds:?}").contains("tok-"),
            "Debug hides the token"
        );
        let v6 = Creds {
            api: "https://[2001:db8::1]:8443".into(),
            ..Creds::default()
        };
        assert_eq!(v6.host(), "2001:db8::1");
    }

    #[test]
    fn short_secrets_are_refused() {
        let creds = Creds {
            api: "https://stack.example".into(),
            email: Some("abc@example.com".into()),
            password: Some("long-enough-pw".into()),
            ..Creds::default()
        };
        assert!(creds.check_lengths().is_err());
    }
}
