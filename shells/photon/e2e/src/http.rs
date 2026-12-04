//! The runner's own requests to the control plane: sign-in (lab e-mail and password), a session's
//! state, `DELETE /v1/sessions/{id}`, the verdict, and the fake's control API. TLS trusts what the
//! app trusts: the public roots, or the one leaf whose SHA-256 is given (core's `tls_pin`).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use quasar_client_core::media_candidate::{ServerPin, TrustPolicy};
use quasar_client_core::tls_pin;
use serde_json::{json, Value};

/// Where the control plane is and how to reach it. The token is never printed (`Debug` hides it).
///
/// With an e-mail and password ([`Api::with_login`]) a token that has expired is replaced: a
/// `401` on any route but the sign-in itself signs in again and retries that request once, and
/// [`Api::refresh`] signs in again on demand (the supervisor does before its cleanup, which may
/// come hours after the token was minted). Clones share the token.
#[derive(Clone)]
pub struct Api {
    base: String,
    client: reqwest::blocking::Client,
    token: Arc<Mutex<Option<String>>>,
    login: Option<Arc<(String, String)>>,
}

impl std::fmt::Debug for Api {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Api")
            .field("token", &self.token().map(|_| "<token>"))
            .field("login", &self.login.as_ref().map(|_| "<credential>"))
            .finish_non_exhaustive()
    }
}

/// An answer: status and body (JSON, or `null`).
#[derive(Debug, Clone)]
pub struct Answer {
    pub status: u16,
    pub body: Value,
}

impl Api {
    /// `base` is `https://host:port`; `tls_sha256` the pin for a server the public roots do not
    /// trust.
    pub fn new(base: &str, tls_sha256: Option<&str>) -> Result<Api, String> {
        let pin = match tls_sha256.filter(|pin| !pin.is_empty()) {
            Some(pin) => ServerPin::Leaf {
                sha256: tls_pin::parse_pin(pin)?,
            },
            None => ServerPin::None,
        };
        let tls = tls_pin::client_config(&TrustPolicy {
            pin,
            allow_insecure_http: false,
        })?;
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .use_preconfigured_tls(tls)
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Api {
            base: base.trim_end_matches('/').to_owned(),
            client,
            token: Arc::new(Mutex::new(None)),
            login: None,
        })
    }

    pub fn with_token(self, token: String) -> Api {
        *self.token.lock().unwrap_or_else(PoisonError::into_inner) = Some(token);
        self
    }

    /// Keep an e-mail and password to sign in again with when the token is refused.
    pub fn with_login(mut self, email: String, password: String) -> Api {
        self.login = Some(Arc::new((email, password)));
        self
    }

    fn token(&self) -> Option<String> {
        self.token
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn has_token(&self) -> bool {
        self.token().is_some()
    }

    /// Sign in again with the kept e-mail and password, if any: `Ok(true)` when a new token was
    /// taken.
    pub fn refresh(&self) -> Result<bool, String> {
        let Some(login) = self.login.clone() else {
            return Ok(false);
        };
        let token = self.login(&login.0, &login.1)?;
        *self.token.lock().unwrap_or_else(PoisonError::into_inner) = Some(token);
        Ok(true)
    }

    fn send(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        fake: bool,
    ) -> Result<Answer, String> {
        let answer = self.send_once(method.clone(), path, body.clone(), fake)?;
        if answer.status == 401 && path != "/v1/auth/login" && self.refresh()? {
            return self.send_once(method, path, body, fake);
        }
        Ok(answer)
    }

    fn send_once(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
        fake: bool,
    ) -> Result<Answer, String> {
        let mut request = self
            .client
            .request(method.clone(), format!("{}{path}", self.base));
        if let Some(token) = self.token() {
            request = request.bearer_auth(token);
        }
        if fake {
            request = request.header("X-Fake", "1");
        }
        if let Some(body) = body {
            request = request
                .header("Content-Type", "application/json")
                .body(body.to_string());
        }
        // The error names the method and path only: reqwest's own text carries the URL, and a
        // lab URL is an address that must not reach a bundle or a log.
        let response = request
            .send()
            .map_err(|error| format!("{method} {path}: {}", describe(&error)))?;
        let status = response.status().as_u16();
        let text = response.text().unwrap_or_default();
        Ok(Answer {
            status,
            body: serde_json::from_str(&text).unwrap_or(Value::Null),
        })
    }

    /// `POST /v1/auth/login`: the bearer token for this e-mail and password.
    pub fn login(&self, email: &str, password: &str) -> Result<String, String> {
        let answer = self.send(
            reqwest::Method::POST,
            "/v1/auth/login",
            Some(json!({"email": email, "password": password})),
            false,
        )?;
        if answer.status != 200 {
            return Err(format!("sign-in refused ({})", answer.status));
        }
        answer.body["access_token"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "the sign-in answer has no access_token".to_owned())
    }

    /// The session's server state (`running`, `stopping`, `stopped`, …), `None` for a 404.
    pub fn session_state(&self, id: &str) -> Result<Option<String>, String> {
        let answer = self.send(
            reqwest::Method::GET,
            &format!("/v1/sessions/{id}"),
            None,
            false,
        )?;
        match answer.status {
            200 => Ok(answer.body["session"]["state"].as_str().map(str::to_owned)),
            404 => Ok(None),
            status => Err(format!("GET /v1/sessions/{{id}}: {status}")),
        }
    }

    /// `DELETE /v1/sessions/{id}`: the status.
    pub fn delete_session(&self, id: &str) -> Result<u16, String> {
        self.send(
            reqwest::Method::DELETE,
            &format!("/v1/sessions/{id}"),
            None,
            false,
        )
        .map(|answer| answer.status)
    }

    /// `GET /v1/sessions/{id}/verdict`: the verdict, or `None` when the server has none (404).
    pub fn verdict(&self, id: &str) -> Result<Option<Value>, String> {
        let answer = self.send(
            reqwest::Method::GET,
            &format!("/v1/sessions/{id}/verdict"),
            None,
            false,
        )?;
        match answer.status {
            200 => Ok(Some(answer.body)),
            404 => Ok(None),
            status => Err(format!("GET /v1/sessions/{{id}}/verdict: {status}")),
        }
    }

    /// `POST /__fake/scenario` (fake-quasar only).
    pub fn fake_scenario(&self, body: &Value) -> Result<(), String> {
        let answer = self.send(
            reqwest::Method::POST,
            "/__fake/scenario",
            Some(body.clone()),
            true,
        )?;
        if answer.status == 200 {
            Ok(())
        } else {
            Err(format!(
                "POST /__fake/scenario: {} {}",
                answer.status, answer.body
            ))
        }
    }

    /// `POST /__fake/live` (fake-quasar only): a session of the account left running. Answers its
    /// id.
    pub fn fake_live(&self, body: &Value) -> Result<String, String> {
        let answer = self.send(
            reqwest::Method::POST,
            "/__fake/live",
            Some(body.clone()),
            true,
        )?;
        match answer.body["session_id"].as_str() {
            Some(id) if answer.status == 200 => Ok(id.to_owned()),
            _ => Err(format!(
                "POST /__fake/live: {} {}",
                answer.status, answer.body
            )),
        }
    }

    /// `GET /__fake/telemetry` (fake-quasar only): every stats, trace-events and trace-clock post,
    /// each checked against the contract.
    pub fn fake_telemetry(&self) -> Result<Value, String> {
        let answer = self.send(reqwest::Method::GET, "/__fake/telemetry", None, true)?;
        match answer.status {
            200 => Ok(answer.body),
            status => Err(format!("GET /__fake/telemetry: {status} {}", answer.body)),
        }
    }

    /// `GET /__fake/requests` (fake-quasar only): the request log.
    pub fn fake_requests(&self) -> Result<Vec<Value>, String> {
        let answer = self.send(reqwest::Method::GET, "/__fake/requests", None, true)?;
        Ok(answer.body["requests"]
            .as_array()
            .cloned()
            .unwrap_or_default())
    }
}

/// A transport error without its URL: its kind, then its cause chain with any address scrubbed,
/// so a failure is diagnosable (a TLS refusal reads differently from a refused connection)
/// without a lab address reaching a bundle or a log.
fn describe(error: &reqwest::Error) -> String {
    let kind = if error.is_timeout() {
        "timed out"
    } else if error.is_connect() {
        "could not connect"
    } else if error.is_request() {
        "the request failed"
    } else {
        "the transport failed"
    };
    let mut causes = Vec::new();
    let mut counts = std::collections::BTreeMap::new();
    let mut source = std::error::Error::source(error);
    while let Some(cause) = source {
        causes.push(crate::scrub::scrub(&cause.to_string(), &mut counts));
        source = cause.source();
    }
    // A host name or a certificate's names in a TLS error are not addresses the patterns see:
    // the run's known literals are replaced too.
    crate::scrub::redact_known(&if causes.is_empty() {
        kind.to_owned()
    } else {
        format!("{kind}: {}", causes.join(": "))
    })
}
