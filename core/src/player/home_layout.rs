//! Server-owned Home layout (amendment 101, `control-api.md` §Home layout).
//!
//! `GET /v1/me/home` returns the ordered list of sections Home should render, with their titles
//! and enabled flags. Sections carry no content data: the existing reads (`GET /v1/me/highlights`,
//! `GET /v1/me/play-history`, `GET /v1/apps`) still own the content for each kind.
//!
//! Parsing is lenient per client rules 1–3:
//! - Each section is decoded individually through the generated [`crate::api::HomeSection`] type,
//!   so a malformed section is skipped rather than failing the whole layout.
//! - Unknown `kind` values are skipped (rule 1).
//! - Unknown `params` keys are ignored (rule 3; no kind defines any parameters today).
//! - `enabled: false` is preserved on [`HomeSection`] so callers can see and skip disabled
//!   sections (rule 2).

use std::fmt;

use serde_json::Value;

/// Which content a Home layout section renders (`control-api.md` §Home layout).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HomeSectionKind {
    Highlights,
    JumpBackIn,
    Favourites,
    /// A `kind` this build does not recognize (amendment 101, client rule 1). Skipped by
    /// [`parse_home_layout`] and defensively skipped by shells.
    Unknown(String),
}

impl HomeSectionKind {
    /// Parse a wire `kind` string.
    pub fn parse(kind: &str) -> Self {
        match kind {
            "highlights" => Self::Highlights,
            "jump_back_in" => Self::JumpBackIn,
            "favourites" => Self::Favourites,
            other => Self::Unknown(other.to_owned()),
        }
    }

    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
}

/// One section of a server-owned Home layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeSection {
    pub id: String,
    pub kind: HomeSectionKind,
    pub title: String,
    pub enabled: bool,
}

/// Published state of `GET /v1/me/home` on [`super::PlayerState`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HomeLayoutState {
    /// Not fetched yet (before sign-in or before the first request).
    #[default]
    Unloaded,
    /// Fetch in flight.
    Loading,
    /// Older server (`404`): render the client's built-in Home layout (client rule 4).
    Unavailable,
    /// 5xx, transport error, or invalid layout envelope: render the built-in Home layout
    /// (client rule 4).
    Failed,
    /// Server-owned layout sections, in server order.
    Ready(Vec<HomeSection>),
}

/// Why a `GET /v1/me/home` document's top-level envelope could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HomeLayoutError {
    message: String,
}

impl HomeLayoutError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for HomeLayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "home layout: {}", self.message)
    }
}

impl std::error::Error for HomeLayoutError {}

/// Leniently parse a `GET /v1/me/home` JSON response using the generated wire types
/// ([`crate::api::HomeLayoutSource`] and [`crate::api::HomeSection`]).
///
/// An invalid top-level envelope (not an object, missing/invalid `source`, or missing/non-array
/// `sections`) returns `Err`. Individual malformed sections and unknown `kind` values are skipped
/// instead of failing the whole layout. Unknown `params` keys are ignored.
pub fn parse_home_layout(document: &Value) -> Result<Vec<HomeSection>, HomeLayoutError> {
    let obj = document
        .as_object()
        .ok_or_else(|| HomeLayoutError::new("expected a JSON object"))?;

    let raw_source = obj
        .get("source")
        .ok_or_else(|| HomeLayoutError::new("missing `source`"))?;
    let _source: crate::api::HomeLayoutSource = serde_json::from_value(raw_source.clone())
        .map_err(|err| HomeLayoutError::new(format!("invalid `source`: {err}")))?;

    let raw_sections = obj
        .get("sections")
        .and_then(Value::as_array)
        .ok_or_else(|| HomeLayoutError::new("missing or non-array `sections`"))?;

    let mut sections = Vec::with_capacity(raw_sections.len());
    for (index, raw) in raw_sections.iter().enumerate() {
        let wire: crate::api::HomeSection = match serde_json::from_value(raw.clone()) {
            Ok(section) => section,
            Err(err) => {
                crate::log_line!("player: skipping malformed home section[{index}]: {err}");
                continue;
            }
        };
        let title: String = wire.title.into();
        if title.trim().is_empty() || title.chars().any(char::is_control) {
            crate::log_line!("player: skipping home section[{index}] with invalid title");
            continue;
        }
        let kind = HomeSectionKind::parse(&wire.kind);
        if !kind.is_known() {
            crate::log_line!(
                "player: skipping home section[{index}] with unknown kind `{}`",
                wire.kind
            );
            continue;
        }
        // `wire.params` is validated as a JSON object by `crate::api::HomeSection`; no kind
        // defines any parameter keys today, so unknown keys are ignored (client rule 3).
        sections.push(HomeSection {
            id: wire.id.into(),
            kind,
            title,
            enabled: wire.enabled,
        });
    }
    Ok(sections)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_builtin_and_custom_layouts_in_server_order() {
        let doc = json!({
            "source": "admin",
            "sections": [
                {
                    "id": "favs",
                    "kind": "favourites",
                    "title": "Pinned",
                    "enabled": true,
                    "params": {}
                },
                {
                    "id": "recent",
                    "kind": "jump_back_in",
                    "title": "Keep playing",
                    "enabled": false,
                    "params": { "limit": 8 }
                },
                {
                    "id": "hero_picks",
                    "kind": "highlights",
                    "title": "Staff picks",
                    "enabled": true,
                    "params": {}
                }
            ]
        });
        let sections = parse_home_layout(&doc).expect("valid layout");
        assert_eq!(
            sections,
            vec![
                HomeSection {
                    id: "favs".into(),
                    kind: HomeSectionKind::Favourites,
                    title: "Pinned".into(),
                    enabled: true,
                },
                HomeSection {
                    id: "recent".into(),
                    kind: HomeSectionKind::JumpBackIn,
                    title: "Keep playing".into(),
                    enabled: false,
                },
                HomeSection {
                    id: "hero_picks".into(),
                    kind: HomeSectionKind::Highlights,
                    title: "Staff picks".into(),
                    enabled: true,
                },
            ]
        );
    }

    #[test]
    fn accepts_user_builtin_and_future_source_values() {
        for source in ["builtin", "admin", "user", "future_layer"] {
            let doc = json!({ "source": source, "sections": [] });
            assert_eq!(parse_home_layout(&doc), Ok(Vec::new()), "source={source}");
        }
    }

    #[test]
    fn skips_unknown_kinds_and_malformed_sections_without_failing_the_layout() {
        let doc = json!({
            "source": "user",
            "sections": [
                {
                    "id": "unknown_kind",
                    "kind": "curated_collection",
                    "title": "Curated",
                    "enabled": true,
                    "params": { "slug": "indies" }
                },
                "not-an-object",
                {
                    "id": "INVALID ID!",
                    "kind": "highlights",
                    "title": "Bad id",
                    "enabled": true,
                    "params": {}
                },
                {
                    "id": "blank_title",
                    "kind": "highlights",
                    "title": "   ",
                    "enabled": true,
                    "params": {}
                },
                {
                    "id": "ctrl_title",
                    "kind": "highlights",
                    "title": "Hi\u{0007}",
                    "enabled": true,
                    "params": {}
                },
                {
                    "id": "missing_params",
                    "kind": "favourites",
                    "title": "Missing params",
                    "enabled": true
                },
                {
                    "id": "favs",
                    "kind": "favourites",
                    "title": "Favourites",
                    "enabled": true,
                    "params": { "unknown_key": [1, 2, 3] },
                    "future_field": "ignored"
                }
            ]
        });
        let sections = parse_home_layout(&doc).expect("lenient parse");
        assert_eq!(
            sections,
            vec![HomeSection {
                id: "favs".into(),
                kind: HomeSectionKind::Favourites,
                title: "Favourites".into(),
                enabled: true,
            }]
        );
    }

    #[test]
    fn preserves_repeated_kinds_in_server_order() {
        let doc = json!({
            "source": "admin",
            "sections": [
                { "id": "h1", "kind": "highlights", "title": "First", "enabled": true, "params": {} },
                { "id": "h2", "kind": "highlights", "title": "Second", "enabled": true, "params": {} }
            ]
        });
        let sections = parse_home_layout(&doc).unwrap();
        assert_eq!(sections.len(), 2);
        assert_eq!(sections[0].title, "First");
        assert_eq!(sections[1].title, "Second");
    }

    #[test]
    fn rejects_invalid_top_level_envelopes() {
        assert!(parse_home_layout(&json!(null)).is_err());
        assert!(parse_home_layout(&json!([])).is_err());
        assert!(parse_home_layout(&json!({ "sections": [] })).is_err());
        assert!(parse_home_layout(&json!({ "source": 123, "sections": [] })).is_err());
        assert!(parse_home_layout(&json!({ "source": "builtin" })).is_err());
        assert!(parse_home_layout(&json!({ "source": "builtin", "sections": {} })).is_err());
    }
}
