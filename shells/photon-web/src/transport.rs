//! Core's `HttpTransport` in a browser: a synchronous `XMLHttpRequest` to this origin.
//!
//! Core's player is a blocking state machine; it runs on a worker thread (`core::thread`), where a
//! synchronous request is allowed and takes a timeout. The page's thread never calls it: a
//! synchronous request there would freeze the page, and is refused here instead.
//!
//! The browser's own trust decides (no pin, no certificate review), and the request goes to the
//! page's origin, so the cookie-less bearer token core attaches is the only credential.

use quasar_client_core::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::PoisonError;

use js_sys::Uint8Array;
use quasar_client_core::control::exchange::{Exchange, XhrOutcome};
use quasar_client_core::control::{
    ApiError, HttpMethod, HttpRequest, HttpResponse, HttpTransport, TransportBaseUrl,
};
use quasar_client_core::control_http::{TransportFailure, MAX_CONTROL_RESPONSE_BYTES};
use quasar_client_core::timing::{Duration, Instant};
use wasm_bindgen::JsCast;
use web_sys::{XmlHttpRequest, XmlHttpRequestResponseType};

use photon::runtime::ControlPlane;

/// The longest any request may take (core's native transport uses the same bound).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// Set when the server refused the bearer token: a `401` on a request that carried one, unless
/// its body says that it was a password the person typed, and not the token, that the server
/// did not accept (`sign_in::token_refused`). The page's thread reads it ([`take_signed_out`])
/// and sends the person to sign-in.
static SIGNED_OUT: AtomicBool = AtomicBool::new(false);

/// Whether the server refused the token since the last call.
pub fn take_signed_out() -> bool {
    SIGNED_OUT.swap(false, Ordering::AcqRel)
}

/// Core's transport over `XMLHttpRequest`, for `base` (this page's origin).
#[derive(Debug)]
pub struct XhrControlPlane {
    base: String,
    /// A `401` here means the web token is dead (the player's transport, not the artwork's).
    reports_sign_out: bool,
    limit: Mutex<Option<Duration>>,
    failure: Mutex<Option<TransportFailure>>,
}

impl XhrControlPlane {
    pub fn new(base: String) -> Self {
        XhrControlPlane {
            base,
            reports_sign_out: true,
            limit: Mutex::new(None),
            failure: Mutex::new(None),
        }
    }

    /// One whose `401`s do not send the person to sign-in.
    pub fn without_sign_out(mut self) -> Self {
        self.reports_sign_out = false;
        self
    }

    fn note(&self, failure: Option<TransportFailure>) {
        *self.failure.lock().unwrap_or_else(PoisonError::into_inner) = failure;
    }

    /// Send `request` and say how it ended, in what a browser lets a page see. What each ending
    /// means is core's ([`XhrOutcome::exchange`]).
    fn send(&self, request: &HttpRequest) -> XhrOutcome {
        match self.prepare(request) {
            Ok((xhr, body)) => {
                if let Err(thrown) = xhr.send_with_opt_str(body.as_deref()) {
                    return XhrOutcome::Threw {
                        name: exception_name(&thrown),
                        message: js_error(thrown),
                    };
                }
                self.returned(request, &xhr)
            }
            Err(message) => XhrOutcome::Refused(message),
        }
    }

    /// Everything up to `send()`: an error here means that nothing was sent.
    fn prepare(&self, request: &HttpRequest) -> Result<(XmlHttpRequest, Option<String>), String> {
        if web_sys::window().is_some() {
            // The page's thread may not block: this is a bug in the caller, not a network error.
            return Err("a control-plane request was made on the page's thread".into());
        }
        let xhr = XmlHttpRequest::new().map_err(js_error)?;
        let method = match request.method {
            HttpMethod::Get => "GET",
            HttpMethod::Post => "POST",
            HttpMethod::Put => "PUT",
            HttpMethod::Delete => "DELETE",
            HttpMethod::Patch => "PATCH",
        };
        let url = format!("{}{}", self.base, request.path);
        xhr.open_with_async(method, &url, false).map_err(js_error)?;
        let limit = self
            .limit
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .unwrap_or(REQUEST_TIMEOUT)
            .min(REQUEST_TIMEOUT);
        xhr.set_timeout(u32::try_from(limit.as_millis()).unwrap_or(u32::MAX));
        xhr.set_response_type(XmlHttpRequestResponseType::Arraybuffer);
        let mut has_content_type = false;
        for (name, value) in &request.headers {
            has_content_type |= name.eq_ignore_ascii_case("content-type");
            xhr.set_request_header(name, value).map_err(js_error)?;
        }
        let body = match &request.body {
            Some(value) => {
                if !has_content_type {
                    xhr.set_request_header("Content-Type", "application/json")
                        .map_err(js_error)?;
                }
                Some(serde_json::to_string(value).map_err(|error| error.to_string())?)
            }
            None => None,
        };
        Ok((xhr, body))
    }

    /// After `send()` came back.
    fn returned(&self, request: &HttpRequest, xhr: &XmlHttpRequest) -> XhrOutcome {
        // An unreadable status is no status.
        let status = xhr.status().unwrap_or(0);
        if status == 0 {
            return XhrOutcome::Threw {
                name: None,
                message: format!("{} could not be reached", self.base),
            };
        }
        let bytes = match xhr.response() {
            Ok(value) if value.is_instance_of::<js_sys::ArrayBuffer>() => {
                Uint8Array::new(&value).to_vec()
            }
            _ => Vec::new(),
        };
        let headers = xhr
            .get_all_response_headers()
            .unwrap_or_default()
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned()))
            .collect();
        let authorised = request
            .headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("authorization"));
        let body = if bytes.len() > MAX_CONTROL_RESPONSE_BYTES {
            Err(format!(
                "the response was larger than {MAX_CONTROL_RESPONSE_BYTES} bytes"
            ))
        } else {
            Ok(bytes)
        };
        // A `401` to a request with the token is the token's, whatever the path, unless the answer
        // names a password as the reason: a wrong current password on a change of password is no
        // dead sign-in. A dead token on that same request still ends the page.
        let refused = status == 401
            && authorised
            && self.reports_sign_out
            && body
                .as_ref()
                .is_ok_and(|bytes| crate::sign_in::token_refused(bytes));
        if refused {
            SIGNED_OUT.store(true, Ordering::Release);
        }
        XhrOutcome::Returned {
            status,
            headers,
            body,
        }
    }
}

/// The `name` of what a call threw (`NetworkError`, `TimeoutError`): a `DOMException`'s.
fn exception_name(value: &wasm_bindgen::JsValue) -> Option<String> {
    js_sys::Reflect::get(value, &"name".into())
        .ok()?
        .as_string()
}

fn js_error(value: wasm_bindgen::JsValue) -> String {
    value
        .dyn_ref::<js_sys::Error>()
        .map(|error| String::from(error.message()))
        .or_else(|| value.as_string())
        .unwrap_or_else(|| format!("{value:?}"))
}

/// The answer, or the one error `execute` has for every other ending.
fn response(outcome: XhrOutcome) -> Result<HttpResponse, String> {
    match outcome {
        XhrOutcome::Returned {
            status,
            headers,
            body,
        } => body.map(|body| HttpResponse {
            status,
            headers,
            body,
        }),
        XhrOutcome::Refused(message) | XhrOutcome::Threw { message, .. } => Err(message),
    }
}

impl HttpTransport for XhrControlPlane {
    fn execute(&self, request: HttpRequest) -> Result<HttpResponse, ApiError> {
        match response(self.send(&request)) {
            Ok(response) => {
                self.note(None);
                Ok(response)
            }
            Err(message) => {
                self.note(Some(TransportFailure::Unreachable(message.clone())));
                Err(ApiError::Transport(message))
            }
        }
    }

    fn exchange(&self, request: HttpRequest) -> Exchange {
        let exchange = self.send(&request).exchange();
        self.note(match &exchange {
            Exchange::Answered(_) => None,
            Exchange::Unanswered(silent) => {
                Some(TransportFailure::Unreachable(silent.message.clone()))
            }
        });
        exchange
    }

    fn set_request_limit(&self, limit: Option<Duration>) {
        *self.limit.lock().unwrap_or_else(PoisonError::into_inner) = limit;
    }
}

impl TransportBaseUrl for XhrControlPlane {
    fn transport_base_url(&self) -> String {
        self.base.clone()
    }
}

impl ControlPlane for XhrControlPlane {
    fn base_url(&self) -> String {
        self.base.clone()
    }

    fn last_failure(&self) -> Option<TransportFailure> {
        self.failure
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// As core's native transport measures it: the best of three `GET /health` after a warm-up.
    fn measure_warm_rtt_ms(&self) -> Option<i64> {
        let request = HttpRequest {
            method: HttpMethod::Get,
            path: "/health".into(),
            headers: Vec::new(),
            body: None,
        };
        let _ = response(self.send(&request));
        let mut best: Option<Duration> = None;
        for _ in 0..3 {
            let started = Instant::now();
            match response(self.send(&request)) {
                Ok(response) if response.status >= 500 => return None,
                Ok(_) => {
                    let elapsed = started.elapsed();
                    best = Some(best.map_or(elapsed, |best| best.min(elapsed)));
                }
                Err(_) => break,
            }
        }
        best.map(|rtt| (rtt.as_secs_f64() * 1000.0).round().max(1.0) as i64)
    }
}
