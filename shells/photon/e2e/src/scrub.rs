//! The secret scan, as quasar's `scripts/validate/stream/bundle.mjs` runs it: the same patterns,
//! the same exemptions, the same markers. `leaks` is what the validator refuses; `scrub` replaces
//! what `leaks` would find.
//!
//! The JavaScript patterns use look-behind and look-ahead, which the `regex` crate does not have.
//! Each is a plain pattern here plus a hand-written check of the context it looked at, applied at
//! every position the JavaScript engine would try: a rejected candidate moves the search on by one
//! character, as a failed match attempt does there.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

/// RFC 5737 documentation networks: addresses here may stay.
pub const DOC_NETS: [&str; 3] = ["192.0.2.", "198.51.100.", "203.0.113."];

/// What a redaction leaves in place of an address.
pub const ADDRESS: &str = "<address>";

fn re(cell: &'static OnceLock<Regex>, pattern: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pattern).expect("a valid pattern"))
}

fn jwt() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(
        &CELL,
        r"(?-u:\b)eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.",
    )
}

fn bearer() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(&CELL, r"(?i)(?-u:\b)Bearer\s+([A-Za-z0-9_.~+/-]{8,})")
}

fn credential() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(
        &CELL,
        r#"(?i)(authorization|cookie|password|passwd|secret|token|api[_-]?key)["']?\s*[=:]\s*["']?([^\s"',}]{4,})"#,
    )
}

fn prose_authorization() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(
        &CELL,
        r#"(?i)^authorization:[ \t]+required[.;!?]?[ \t]*(?:[\r\n"']|$)"#,
    )
}

fn marker() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(&CELL, r"^<(?:credential|token|address|stack|user)>")
}

fn none_value() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(
        &CELL,
        r#"(?i)^\[?(?:null|none|n/?a|redacted|omitted|unknown|true|false|bearer)\]?[.;!?]?(?:[\s"',}]|$)"#,
    )
}

fn none_word() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(
        &CELL,
        r"(?i)^\[?(null|none|n/?a|redacted|omitted|unknown|true|false)\]?[.;!?,]?$",
    )
}

fn credential_name() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(
        &CELL,
        r"(^|_)(authorization|cookies?|set_cookie|passwords?|passwd|secret|(api|private|secret|access|signing)_?key)$|token$",
    )
}

fn ipv6_full() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(&CELL, r"(?i)^(?:[0-9a-f]{1,4}:){3,7}[0-9a-f]{0,4}$")
}

fn ipv6_short() -> &'static Regex {
    static CELL: OnceLock<Regex> = OnceLock::new();
    re(
        &CELL,
        r"(?i)^(?:[0-9a-f]{1,4}:){1,7}:(?:[0-9a-f]{1,4}(?::[0-9a-f]{1,4}){0,6})?$",
    )
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn char_before(text: &str, at: usize) -> Option<char> {
    text[..at].chars().next_back()
}

fn char_after(text: &str, at: usize) -> Option<char> {
    text[at..].chars().next()
}

fn next_boundary(text: &str, at: usize) -> usize {
    at + char_after(text, at).map_or(1, char::len_utf8)
}

/// `(?<![\d.])(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})(?!\d|\.\d)`: every match, with its octets.
fn ipv4_matches(text: &str) -> Vec<(usize, usize, [u32; 4])> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let starts = bytes[i].is_ascii_digit()
            && (i == 0 || !(bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b'.'));
        if starts {
            if let Some((end, octets)) = ipv4_at(bytes, i) {
                found.push((i, end, octets));
                i = end;
                continue;
            }
        }
        i += 1;
    }
    found
}

fn ipv4_at(bytes: &[u8], start: usize) -> Option<(usize, [u32; 4])> {
    let mut at = start;
    let mut octets = [0u32; 4];
    for (index, octet) in octets.iter_mut().enumerate() {
        let from = at;
        while at < bytes.len() && bytes[at].is_ascii_digit() && at - from < 3 {
            at += 1;
        }
        if at == from {
            return None;
        }
        *octet = std::str::from_utf8(&bytes[from..at]).ok()?.parse().ok()?;
        if index < 3 {
            if bytes.get(at) != Some(&b'.') {
                return None;
            }
            at += 1;
        } else {
            let next = bytes.get(at).copied();
            let digit_after_dot =
                next == Some(b'.') && bytes.get(at + 1).is_some_and(u8::is_ascii_digit);
            if next.is_some_and(|b| b.is_ascii_digit()) || digit_after_dot {
                return None;
            }
        }
    }
    Some((at, octets))
}

/// Whether an IPv4 match may stay: a version number (an octet over 255), `x.0.0.0`, loopback,
/// or a documentation network.
fn ipv4_allowed(text: &str, octets: &[u32; 4]) -> bool {
    octets.iter().any(|octet| *octet > 255)
        || text.ends_with(".0.0.0")
        || text == "127.0.0.1"
        || DOC_NETS.iter().any(|net| text.starts_with(net))
}

/// The secret patterns' matches the JavaScript engine would find, in order, without overlaps:
/// `(start, end, kind)` with kind `jwt`, `bearer` or `credential`.
fn secret_matches(text: &str, kind: &str) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at <= text.len() {
        let candidate = match kind {
            "jwt" => jwt().find_at(text, at).map(|m| (m.start(), m.end(), true)),
            "bearer" => bearer().captures_at(text, at).map(|caps| {
                let whole = caps.get(0).expect("group 0");
                let token = caps.get(1).expect("group 1").as_str();
                (
                    whole.start(),
                    whole.end(),
                    token.chars().any(|c| c.is_ascii_digit()),
                )
            }),
            _ => credential().captures_at(text, at).map(|caps| {
                let whole = caps.get(0).expect("group 0");
                let name = caps.get(1).expect("group 1");
                let value = caps.get(2).expect("group 2");
                let mut ok = true;
                if name.as_str().eq_ignore_ascii_case("authorization") {
                    let before = char_before(text, name.start());
                    if before.is_some_and(|c| c.is_ascii_alphabetic()) {
                        ok = false;
                    }
                    let prose_context = !before.is_some_and(|c| is_word(c) || c == '-');
                    if prose_context && prose_authorization().is_match(&text[name.start()..]) {
                        ok = false;
                    }
                }
                let rest = &text[value.start()..];
                if let Some(m) = marker().find(rest) {
                    if !char_after(rest, m.end()).is_some_and(is_word) {
                        ok = false;
                    }
                }
                if none_value().is_match(rest) {
                    ok = false;
                }
                (whole.start(), whole.end(), ok)
            }),
        };
        let Some((start, end, ok)) = candidate else {
            break;
        };
        if ok {
            found.push((start, end));
            at = if end > start {
                end
            } else {
                next_boundary(text, end)
            };
        } else {
            at = next_boundary(text, start);
        }
    }
    found
}

/// Does a JSON key name a credential? Case, hyphens, spaces, underscores and camelCase are
/// normalised away first (`Authorization`, `x-api-key`, `accessToken`, `Set-Cookie`).
pub fn is_credential_name(key: &str) -> bool {
    let mut split = String::with_capacity(key.len() + 4);
    let mut previous: Option<char> = None;
    for c in key.chars() {
        if c.is_ascii_uppercase()
            && previous.is_some_and(|p| p.is_ascii_lowercase() || p.is_ascii_digit())
        {
            split.push('_');
        }
        split.push(c);
        previous = Some(c);
    }
    let lower = split.to_lowercase();
    let mut normal = String::with_capacity(lower.len());
    let mut in_run = false;
    for c in lower.chars() {
        if c.is_whitespace() || c == '-' {
            if !in_run {
                normal.push('_');
            }
            in_run = true;
        } else {
            normal.push(c);
            in_run = false;
        }
    }
    credential_name().is_match(&normal)
}

/// A credential-named key must hold nothing: null, false, "", a none-word, or an empty container.
fn holds_nothing(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::String(text) => text.trim().is_empty() || none_word().is_match(text.trim()),
        Value::Array(items) => items.is_empty(),
        Value::Object(fields) => fields.is_empty(),
        _ => false,
    }
}

fn json_bad(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(json_bad),
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            (is_credential_name(key) && !holds_nothing(value)) || json_bad(value)
        }),
        _ => false,
    }
}

/// A JSON file (or JSONL) with a credential-named key whose value is anything but "there is none".
fn json_credential(text: &str) -> bool {
    match serde_json::from_str::<Value>(text) {
        Ok(value) => json_bad(&value),
        Err(_) => text
            .split('\n')
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .any(|value| json_bad(&value)),
    }
}

/// What the validator refuses in a text file named `file`: "an address", "a JWT", "a bearer
/// token", "a credential". Empty when the text is clean.
pub fn leaks(text: &str, file: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    if ipv4_matches(text)
        .iter()
        .any(|(start, end, octets)| !ipv4_allowed(&text[*start..*end], octets))
    {
        found.push("an address");
    }
    for (kind, what) in [
        ("jwt", "a JWT"),
        ("bearer", "a bearer token"),
        ("credential", "a credential"),
    ] {
        if !secret_matches(text, kind).is_empty() {
            found.push(what);
        }
    }
    let json_file = file.ends_with(".json") || file.ends_with(".jsonl");
    if json_file && !found.contains(&"a credential") && json_credential(text) {
        found.push("a credential");
    }
    found
}

fn replace_spans(text: &str, spans: &[(usize, usize)], with: impl Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (start, end) in spans {
        out.push_str(&text[last..*start]);
        out.push_str(&with(&text[*start..*end]));
        last = *end;
    }
    out.push_str(&text[last..]);
    out
}

/// The maximal runs of hex digits and colons that the IPv6 patterns could match whole: bounded by
/// characters that are neither word characters nor colons.
fn ipv6_spans(text: &str, pattern: &Regex) -> Vec<(usize, usize)> {
    let is_run = |c: char| c.is_ascii_hexdigit() || c == ':';
    let mut spans = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if !is_run(c) {
            continue;
        }
        let mut end = start + c.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if !is_run(next) {
                break;
            }
            end = at + next.len_utf8();
            chars.next();
        }
        let open = !char_before(text, start).is_some_and(|b| is_word(b) || b == ':');
        let close = !char_after(text, end).is_some_and(|a| is_word(a) || a == ':');
        if open && close && pattern.is_match(&text[start..end]) {
            spans.push((start, end));
        }
    }
    spans
}

/// `text` with every address, token and credential the check would refuse replaced by a marker;
/// `counts` is bumped per kind (`addresses`, `tokens`, `credentials`). IPv6 is replaced here
/// though not checked, as quasar does.
pub fn scrub(text: &str, counts: &mut BTreeMap<String, u64>) -> String {
    let mut hit = |kind: &str, n: usize| {
        if n > 0 {
            *counts.entry(kind.to_owned()).or_default() += n as u64;
        }
    };
    let v4: Vec<(usize, usize)> = ipv4_matches(text)
        .into_iter()
        .filter(|(start, end, octets)| !ipv4_allowed(&text[*start..*end], octets))
        .map(|(start, end, _)| (start, end))
        .collect();
    hit("addresses", v4.len());
    let mut out = replace_spans(text, &v4, |_| ADDRESS.to_owned());
    for pattern in [ipv6_full(), ipv6_short()] {
        let spans = ipv6_spans(&out, pattern);
        hit("addresses", spans.len());
        out = replace_spans(&out, &spans, |_| ADDRESS.to_owned());
    }
    for kind in ["jwt", "bearer", "credential"] {
        let spans = secret_matches(&out, kind);
        hit(
            if kind == "credential" {
                "credentials"
            } else {
                "tokens"
            },
            spans.len(),
        );
        out = replace_spans(&out, &spans, |m| {
            if m.len() >= 6 && m[..6].eq_ignore_ascii_case("bearer") {
                "Bearer <token>".to_owned()
            } else if kind == "jwt" {
                "<token>".to_owned()
            } else {
                "<credential>".to_owned()
            }
        });
    }
    out
}

/// A JSON value with every credential-named key that holds something set to `"redacted"` (a
/// none-word the check accepts). `counts` is bumped under `credentials`.
pub fn scrub_json(value: &mut Value, counts: &mut BTreeMap<String, u64>) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| scrub_json(item, counts)),
        Value::Object(fields) => {
            for (key, value) in fields.iter_mut() {
                if is_credential_name(key) && !holds_nothing(value) {
                    *value = Value::String("redacted".into());
                    *counts.entry("credentials".into()).or_default() += 1;
                } else {
                    scrub_json(value, counts);
                }
            }
        }
        _ => {}
    }
}

/// A literal the run knows is secret or identifying (a token, a password, an e-mail, the stack's
/// address and host), with the marker that replaces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    pub literal: String,
    pub marker: &'static str,
}

impl Known {
    /// The shortest literal replaced: 8 characters (quasar's rule: a shorter secret cannot be
    /// removed without damaging unrelated text), but 3 for a host, which is short and must go.
    fn long_enough(&self) -> bool {
        let min = if self.marker == "<stack>" { 3 } else { 8 };
        self.literal.chars().count() >= min
    }

    /// The literal as written, and as JSON escapes it (inside a string), and with `/` escaped as
    /// some encoders write it.
    fn forms(&self) -> Vec<String> {
        let mut forms = vec![self.literal.clone()];
        let escaped = serde_json::to_string(&self.literal).unwrap_or_default();
        let escaped = escaped
            .strip_prefix('"')
            .and_then(|e| e.strip_suffix('"'))
            .unwrap_or("")
            .to_owned();
        for form in [escaped.clone(), escaped.replace('/', "\\/")] {
            if !form.is_empty() && !forms.contains(&form) {
                forms.push(form);
            }
        }
        forms
    }
}

/// `text` with every known literal (each of its forms, longest literal first) replaced by its
/// marker; `counts` is bumped under `known`.
pub fn replace_known(text: &str, known: &[Known], counts: &mut BTreeMap<String, u64>) -> String {
    let mut sorted: Vec<&Known> = known.iter().filter(|k| k.long_enough()).collect();
    sorted.sort_by_key(|k| std::cmp::Reverse(k.literal.len()));
    let mut out = text.to_owned();
    for known in sorted {
        for form in known.forms() {
            let n = out.matches(form.as_str()).count();
            if n > 0 {
                *counts.entry("known".into()).or_default() += n as u64;
                out = out.replace(form.as_str(), known.marker);
            }
        }
    }
    out
}

static KNOWN: std::sync::Mutex<Vec<Known>> = std::sync::Mutex::new(Vec::new());

/// Set the run's known literals, for [`redact_known`].
pub fn set_known(known: Vec<Known>) {
    *KNOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = known;
}

/// A message (an error, a log line) with the run's known literals and quasar's patterns removed:
/// what every line the runner prints goes through.
pub fn redact_known(text: &str) -> String {
    let known = KNOWN
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let mut counts = BTreeMap::new();
    scrub(&replace_known(text, &known, &mut counts), &mut counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_literals_go_in_every_form_and_hosts_however_short() {
        let known = vec![
            Known {
                literal: "lab".into(),
                marker: "<stack>",
            },
            Known {
                literal: "https://lab:8443/x".into(),
                marker: "<stack>",
            },
            Known {
                literal: "pa\"ss/w0rd!".into(),
                marker: "<credential>",
            },
            Known {
                literal: "short".into(),
                marker: "<token>",
            },
        ];
        let mut counts = BTreeMap::new();
        let text = r#"{"url": "https:\/\/lab:8443\/x", "pw": "pa\"ss/w0rd!", "esc": "pa\"ss\/w0rd!", "host": "lab", "t": "short"}"#;
        let out = replace_known(text, &known, &mut counts);
        assert!(!out.contains("lab"), "{out}");
        assert!(!out.contains("w0rd"), "{out}");
        assert!(
            out.contains("short"),
            "a short secret is not replaced: {out}"
        );
        assert_eq!(counts["known"], 4, "{out}");
        set_known(known);
        assert_eq!(
            redact_known("invalid peer certificate: NotValidForName for lab at 10.1.2.3"),
            "invalid peer certificate: NotValidForName for <stack> at <address>"
        );
        set_known(Vec::new());
    }

    fn scrubbed(text: &str) -> String {
        scrub(text, &mut BTreeMap::new())
    }

    #[test]
    fn addresses_outside_the_documentation_nets_are_found_and_replaced() {
        for clean in [
            "127.0.0.1",
            "0.0.0.0",
            "10.0.0.0",
            "192.0.2.7",
            "198.51.100.1",
            "203.0.113.9:8443",
            "GStreamer 1.28.7",
            "version 999.1.2.3",
            "1.2.3.4.5",
            "a 1234.5.6.7 b",
        ] {
            assert!(leaks(clean, "x.txt").is_empty(), "{clean}");
            assert_eq!(scrubbed(clean), clean);
        }
        for dirty in ["10.1.2.3", "https://172.16.4.20:8443/v1", "x=192.168.1.10."] {
            assert_eq!(leaks(dirty, "x.txt"), ["an address"], "{dirty}");
            assert!(scrubbed(dirty).contains("<address>"), "{dirty}");
            assert!(leaks(&scrubbed(dirty), "x.txt").is_empty(), "{dirty}");
        }
        assert_eq!(scrubbed("at 10.1.2.3, then"), "at <address>, then");
    }

    #[test]
    fn ipv6_is_replaced_but_times_and_ids_are_not() {
        assert_eq!(scrubbed("fe80::1 here"), "<address> here");
        assert_eq!(scrubbed("[2001:db8:0:0:1:2:3:4]"), "[<address>]");
        for keep in [
            "2026-11-24T01:02:03Z",
            "c0000000-0000-4000-8000-000000000000",
            "deadbeef",
            "12:34",
        ] {
            assert_eq!(scrubbed(keep), keep);
        }
    }

    #[test]
    fn tokens_and_credentials_are_found_with_quasars_exemptions() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.sig";
        assert_eq!(leaks(jwt, "x.txt"), ["a JWT"]);
        assert_eq!(scrubbed(jwt), "<token>sig");
        // "Bearer" after the name is a none-word to the credential pattern; the token is found.
        assert_eq!(
            leaks("Authorization: Bearer abc123defg", "x.txt"),
            ["a bearer token"]
        );
        assert_eq!(scrubbed("Bearer abc123defg"), "Bearer <token>");
        // Prose and the markers a redaction leaves are not credentials.
        for clean in [
            "Bearer authentication.",
            "authorization: required.",
            "password: none",
            "\"password\": null",
            "token=[REDACTED]",
            "token=<credential>",
            "secret: n/a,",
            "the token was used",
        ] {
            assert!(leaks(clean, "x.txt").is_empty(), "{clean}");
        }
        for dirty in [
            "password=hunter22",
            "accessToken: abcd1234",
            "\"api_key\": \"s3cr3t-value\"",
            "token=<credentialx>",
        ] {
            assert_eq!(leaks(dirty, "x.txt"), ["a credential"], "{dirty}");
            assert!(leaks(&scrubbed(dirty), "x.txt").is_empty(), "{dirty}");
        }
    }

    #[test]
    fn credential_named_json_keys_must_hold_nothing() {
        for name in [
            "Authorization",
            "x-api-key",
            "accessToken",
            "Set-Cookie",
            "private key",
            "password",
            "session_token",
        ] {
            assert!(is_credential_name(name), "{name}");
        }
        for name in ["tokens", "keyboard", "passwordless_hint", "author"] {
            assert!(!is_credential_name(name), "{name}");
        }
        let masked = r#"{"screen": {"password": {"redacted": true, "length": 13}}}"#;
        assert_eq!(leaks(masked, "state.json"), ["a credential"]);
        assert!(
            leaks(masked, "state.txt").is_empty(),
            "JSON keys only in .json files"
        );
        let mut value: Value = serde_json::from_str(masked).unwrap();
        let mut counts = BTreeMap::new();
        scrub_json(&mut value, &mut counts);
        assert_eq!(value["screen"]["password"], "redacted");
        assert_eq!(counts["credentials"], 1);
        assert!(leaks(&value.to_string(), "state.json").is_empty());
        let lines = "{\"a\": 1}\n{\"token\": \"\"}\n{\"refresh_token\": \"xyz\"}\n";
        assert_eq!(leaks(lines, "e.jsonl"), ["a credential"]);
    }
}
