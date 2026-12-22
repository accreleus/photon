//! The settings descriptor read against fixture documents (amendment 109's client rules).

use super::*;
use crate::player::{InputSettings, RegionSettings};
use serde_json::json;

fn fixture(name: &str) -> Value {
    let text = match name {
        "region_input" => include_str!("../../testdata/settings_descriptor/region_input.json"),
        "unknowns" => include_str!("../../testdata/settings_descriptor/unknowns.json"),
        _ => unreachable!("no fixture {name}"),
    };
    serde_json::from_str(text).expect("fixture parses")
}

fn ids(descriptor: &SettingsDescriptor) -> Vec<(String, Vec<&'static str>)> {
    descriptor
        .groups
        .iter()
        .map(|g| {
            (
                g.id.clone(),
                g.fields.iter().map(|f| f.binding.id()).collect(),
            )
        })
        .collect()
}

fn settings() -> RegionInput {
    RegionInput {
        region: RegionSettings {
            timezone: Some("Pacific/Chatham".into()),
            language: None,
            region_format: None,
        },
        input: InputSettings {
            mouse_sensitivity: Some(1.5),
            raw_mouse: None,
            ..InputSettings::default()
        },
        default_region: RegionSettings {
            timezone: Some("UTC".into()),
            language: Some("en-US".into()),
            region_format: None,
        },
        default_input: InputSettings {
            raw_mouse: Some(true),
            ..InputSettings::default()
        },
        parked_session_stopped: false,
    }
}

#[test]
fn a_known_descriptor_reads_whole_in_the_servers_order() {
    let descriptor = SettingsDescriptor::parse(&fixture("region_input")).unwrap();
    assert_eq!(descriptor.revision, "3f9c2a1e");
    assert_eq!(
        ids(&descriptor),
        vec![
            ("region".into(), vec!["region.timezone", "region.language"]),
            (
                "input".into(),
                vec![
                    "input.match_cursor",
                    "input.mouse_sensitivity",
                    "input.raw_mouse"
                ]
            ),
        ]
    );
    let region = descriptor.group("region").unwrap();
    assert_eq!(region.title, "Region");
    assert_eq!(
        region.description.as_deref(),
        Some("Used by your games from your next launch.")
    );
    let tz = &region.fields[0];
    assert_eq!(tz.kind, FieldKind::Timezone);
    assert_eq!(tz.options.len(), 2);
    let language = &region.fields[1];
    assert_eq!(
        language.kind,
        FieldKind::Choice {
            pattern: SettingsPattern::compile("^[a-z]{2,3}-[A-Z]{2}$")
        }
    );
    assert!(language.options.is_empty(), "the client keeps its own list");
    let sensitivity = descriptor
        .field(SettingBinding::RegionInput(
            RegionInputField::MouseSensitivity,
        ))
        .unwrap();
    assert_eq!(
        sensitivity.kind,
        FieldKind::Number {
            min: 0.25,
            max: 4.0
        }
    );
    let raw = descriptor
        .field(SettingBinding::RegionInput(RegionInputField::RawMouse))
        .unwrap();
    assert_eq!(
        raw.help.as_deref(),
        Some("Asks the browser for unadjusted pointer movement.")
    );
    assert!(descriptor.describes(SettingBinding::RegionInput(RegionInputField::Timezone)));
    assert!(!descriptor.describes(SettingBinding::RegionInput(RegionInputField::FlipScroll)));
}

#[test]
fn unknown_kinds_resources_and_ids_are_skipped_and_an_empty_group_with_them() {
    let descriptor = SettingsDescriptor::parse(&fixture("unknowns")).unwrap();
    assert_eq!(
        ids(&descriptor),
        vec![
            // `input.haptics` (unknown id), the `slider` kind and `audio_output` are gone.
            ("input".into(), vec!["input.flip_scroll"]),
            // `only-unknowns` had nothing left to render (rule 3).
            (
                "accessibility".into(),
                vec!["input.nintendo_layout", "region.region_format"]
            ),
        ]
    );
}

#[test]
fn an_unknown_group_keeps_its_fields_read_only_flag_and_unique_options() {
    let descriptor = SettingsDescriptor::parse(&fixture("unknowns")).unwrap();
    let group = descriptor.group("accessibility").unwrap();
    assert_eq!(group.title, "Accessibility");
    assert!(group.fields[0].read_only);
    assert_eq!(
        group.fields[1].options,
        vec![SettingsOption {
            value: "en-GB".into(),
            label: "English (UK)".into()
        }]
    );
}

#[test]
fn a_read_only_field_is_never_written() {
    let descriptor = SettingsDescriptor::parse(&fixture("unknowns")).unwrap();
    let field = &descriptor.group("accessibility").unwrap().fields[0];
    assert_eq!(
        field.edit(FieldUpdate::Set(SettingValue::Bool(true))),
        Err(SettingsEditError::ReadOnly)
    );
    assert_eq!(
        field.edit(FieldUpdate::Clear),
        Err(SettingsEditError::ReadOnly)
    );
}

#[test]
fn a_kind_that_does_not_fit_the_bound_value_is_skipped() {
    let document = json!({ "revision": "r", "groups": [ { "id": "g", "title": "G", "fields": [
        { "id": "input.raw_mouse", "resource": "region_input", "kind": "text", "label": "Raw",
          "constraints": { "max_length": 4 } },
        { "id": "region.timezone", "resource": "region_input", "kind": "toggle", "label": "Zone" },
        { "id": "input.mouse_sensitivity", "resource": "region_input", "kind": "number", "label": "No bounds" },
        { "id": "region.language", "resource": "region_input", "kind": "text", "label": "Language",
          "constraints": { "max_length": 5 } }
    ] } ] });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    assert_eq!(
        ids(&descriptor),
        vec![("g".into(), vec!["region.language"])]
    );
}

#[test]
fn a_document_without_a_revision_or_groups_is_unreadable() {
    assert!(SettingsDescriptor::parse(&json!({ "groups": [] })).is_err());
    assert!(SettingsDescriptor::parse(&json!({ "revision": "", "groups": [] })).is_err());
    assert!(SettingsDescriptor::parse(&json!({ "revision": "r" })).is_err());
    let empty = SettingsDescriptor::parse(&json!({ "revision": "r", "groups": [] })).unwrap();
    assert!(empty.groups.is_empty());
}

#[test]
fn a_value_already_shown_by_an_earlier_group_is_not_shown_twice() {
    let document = json!({ "revision": "r", "groups": [
        { "id": "a", "title": "A", "fields": [
            { "id": "input.flip_scroll", "resource": "region_input", "kind": "toggle", "label": "Flip" } ] },
        { "id": "b", "title": "B", "fields": [
            { "id": "input.flip_scroll", "resource": "region_input", "kind": "toggle", "label": "Again" } ] },
        { "id": "a", "title": "Repeat", "fields": [
            { "id": "input.raw_mouse", "resource": "region_input", "kind": "toggle", "label": "Raw" } ] }
    ] });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    assert_eq!(
        ids(&descriptor),
        vec![("a".into(), vec!["input.flip_scroll"])]
    );
}

#[test]
fn current_values_come_from_the_typed_resource() {
    let descriptor = SettingsDescriptor::parse(&fixture("region_input")).unwrap();
    let shown = settings();
    let tz = descriptor.group("region").unwrap().fields[0].read(&shown);
    assert_eq!(tz.saved, Some(SettingValue::Text("Pacific/Chatham".into())));
    let language = descriptor.group("region").unwrap().fields[1].read(&shown);
    assert_eq!(language.saved, None);
    assert_eq!(
        language.effective(),
        Some(&SettingValue::Text("en-US".into()))
    );
    let raw = descriptor
        .field(SettingBinding::RegionInput(RegionInputField::RawMouse))
        .unwrap()
        .read(&shown);
    assert_eq!(raw.effective(), Some(&SettingValue::Bool(true)));
}

#[test]
fn a_saved_value_outside_the_options_is_kept_and_round_trips() {
    let descriptor = SettingsDescriptor::parse(&fixture("region_input")).unwrap();
    let tz = &descriptor.group("region").unwrap().fields[0];
    let shown = settings();
    let saved = tz.read(&shown).saved;
    let saved = saved.as_ref().and_then(SettingValue::as_text);
    let options = tz.options_with(saved);
    assert_eq!(options.len(), 3);
    assert_eq!(
        options.last().unwrap(),
        &SettingsOption {
            value: "Pacific/Chatham".into(),
            label: "Pacific/Chatham".into()
        }
    );
    // Picking it again writes it back unchanged through the typed edit.
    let patch = tz
        .edit(FieldUpdate::Set(SettingValue::Text(
            "Pacific/Chatham".into(),
        )))
        .unwrap();
    assert_eq!(
        patch.timezone,
        Some(FieldUpdate::Set("Pacific/Chatham".to_owned()))
    );
    // Already a listed value: nothing is added.
    assert_eq!(tz.options_with(Some("Europe/London")).len(), 2);
}

#[test]
fn edits_become_the_typed_patch_and_respect_constraints() {
    let descriptor = SettingsDescriptor::parse(&fixture("region_input")).unwrap();
    let field = |f| {
        descriptor
            .field(SettingBinding::RegionInput(f))
            .unwrap()
            .clone()
    };
    let sensitivity = field(RegionInputField::MouseSensitivity);
    assert_eq!(
        sensitivity
            .edit(FieldUpdate::Set(SettingValue::Number(2.0)))
            .unwrap()
            .mouse_sensitivity,
        Some(FieldUpdate::Set(2.0))
    );
    for bad in [0.1, 4.5, f64::NAN] {
        assert_eq!(
            sensitivity.edit(FieldUpdate::Set(SettingValue::Number(bad))),
            Err(SettingsEditError::OutOfRange)
        );
    }
    assert_eq!(
        sensitivity.edit(FieldUpdate::Set(SettingValue::Bool(true))),
        Err(SettingsEditError::WrongType)
    );
    let matching = field(RegionInputField::MatchCursor);
    let patch = matching
        .edit(FieldUpdate::Set(SettingValue::Text("on".into())))
        .unwrap();
    assert_eq!(patch.match_cursor, Some(FieldUpdate::Set(MatchCursor::On)));
    assert_eq!(
        patch.to_json(),
        json!({ "input": { "match_cursor": "on" } }),
        "only the changed value is sent"
    );
    let cleared = field(RegionInputField::Timezone)
        .edit(FieldUpdate::Clear)
        .unwrap();
    assert_eq!(cleared.to_json(), json!({ "region": { "timezone": null } }));
}

#[test]
fn text_is_bounded_by_max_length_in_code_points() {
    let document = json!({ "revision": "r", "groups": [ { "id": "g", "title": "G", "fields": [
        { "id": "region.language", "resource": "region_input", "kind": "text", "label": "Language",
          "constraints": { "max_length": 5 } } ] } ] });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let field = &descriptor.groups[0].fields[0];
    assert!(field
        .edit(FieldUpdate::Set(SettingValue::Text("ééééé".into())))
        .is_ok());
    assert_eq!(
        field.edit(FieldUpdate::Set(SettingValue::Text("en-GBx".into()))),
        Err(SettingsEditError::TooLong)
    );
}

#[test]
fn display_strings_that_break_the_contract_drop_what_carries_them() {
    let document = json!({ "revision": "r", "groups": [
        { "id": "blank", "title": "   ", "fields": [
            { "id": "input.flip_scroll", "resource": "region_input", "kind": "toggle", "label": "Flip" } ] },
        { "id": "ok", "title": "Ok", "description": "bell\u{7}", "fields": [
            { "id": "input.raw_mouse", "resource": "region_input", "kind": "toggle", "label": "" },
            { "id": "input.nintendo_layout", "resource": "region_input", "kind": "toggle", "label": "Nintendo" } ] },
        { "id": "Bad Id", "title": "Bad", "fields": [
            { "id": "region.timezone", "resource": "region_input", "kind": "timezone", "label": "Zone" } ] }
    ] });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    assert_eq!(
        ids(&descriptor),
        vec![("ok".into(), vec!["input.nintendo_layout"])]
    );
    assert_eq!(descriptor.groups[0].description, None);
}

#[test]
fn default_region_input_covers_every_bound_field_and_merges_partial_descriptors() {
    let default = SettingsDescriptor::default_region_input();
    for field in RegionInputField::ALL {
        let binding = SettingBinding::RegionInput(field);
        assert!(
            default.describes(binding),
            "default descriptor must cover {}",
            field.id()
        );
    }
    assert_eq!(SettingsDescriptor::with_defaults(None), default);

    let partial = SettingsDescriptor::parse(&fixture("region_input")).unwrap();
    let merged = SettingsDescriptor::with_defaults(Some(&partial));
    assert_eq!(
        ids(&merged),
        vec![
            (
                "region".into(),
                vec!["region.timezone", "region.language", "region.region_format"]
            ),
            (
                "input".into(),
                vec![
                    "input.match_cursor",
                    "input.mouse_sensitivity",
                    "input.raw_mouse",
                    "input.flip_scroll",
                    "input.nintendo_layout",
                ]
            ),
        ]
    );
    // Server's own label/help wins for fields the server described.
    assert_eq!(
        merged
            .field(SettingBinding::RegionInput(RegionInputField::Timezone))
            .unwrap()
            .label,
        "Time zone"
    );

    let unknowns = SettingsDescriptor::parse(&fixture("unknowns")).unwrap();
    let merged_unknowns = SettingsDescriptor::with_defaults(Some(&unknowns));
    assert_eq!(
        ids(&merged_unknowns),
        vec![
            (
                "input".into(),
                vec![
                    "input.flip_scroll",
                    "input.match_cursor",
                    "input.mouse_sensitivity",
                    "input.raw_mouse",
                ]
            ),
            (
                "accessibility".into(),
                vec!["input.nintendo_layout", "region.region_format"]
            ),
            ("region".into(), vec!["region.timezone", "region.language"]),
        ]
    );
}

#[test]
fn text_constraints_parse_and_validate_max_length_and_pattern() {
    let document = json!({
        "revision": "text-1",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                {
                    "id": "region.language",
                    "resource": "region_input",
                    "kind": "text",
                    "label": "Language tag",
                    "constraints": {
                        "max_length": 6,
                        "pattern": "^[a-z]{2,3}-[A-Z]{2}$",
                        "future_constraint": 42
                    },
                    "options": [ { "value": "en-GB", "label": "Ignored on text" } ]
                },
                {
                    "id": "region.region_format",
                    "resource": "region_input",
                    "kind": "text",
                    "label": "Unanchored",
                    "constraints": {
                        "pattern": "[a-z]{2}|[0-9]{2}"
                    }
                },
                {
                    "id": "region.timezone",
                    "resource": "region_input",
                    "kind": "text",
                    "label": "Malformed constraints",
                    "constraints": {
                        "max_length": 0,
                        "pattern": "[unclosed"
                    }
                }
            ]
        } ]
    });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let fields = &descriptor.group("region").unwrap().fields;

    let language = &fields[0];
    assert_eq!(
        language.kind,
        FieldKind::Text {
            pattern: SettingsPattern::compile("^[a-z]{2,3}-[A-Z]{2}$"),
            max_length: Some(6),
        }
    );
    assert!(language.options.is_empty(), "text ignores options");
    assert!(language
        .edit(FieldUpdate::Set(SettingValue::Text("en-GB".into())))
        .is_ok());
    assert!(language
        .edit(FieldUpdate::Set(SettingValue::Text("ast-ES".into())))
        .is_ok());
    // Clear (null) always passes value constraints.
    assert_eq!(
        language.edit(FieldUpdate::Clear).unwrap().to_json(),
        json!({ "region": { "language": null } })
    );
    // Pattern mismatch (must match whole string, including no trailing newline).
    for bad in ["", "EN-gb", "en_GB", "en-GB ", "en-GB\n", "x"] {
        assert_eq!(
            language.edit(FieldUpdate::Set(SettingValue::Text(bad.into()))),
            Err(SettingsEditError::PatternMismatch),
            "pattern must reject {bad:?}"
        );
    }
    // TooLong checked before/independently in Unicode code points.
    assert_eq!(
        language.edit(FieldUpdate::Set(SettingValue::Text("en-GBxx".into()))),
        Err(SettingsEditError::TooLong)
    );

    // Unanchored pattern still matches the whole value, not a substring.
    let unanchored = &fields[1];
    assert!(unanchored
        .edit(FieldUpdate::Set(SettingValue::Text("ab".into())))
        .is_ok());
    assert!(unanchored
        .edit(FieldUpdate::Set(SettingValue::Text("42".into())))
        .is_ok());
    for bad in ["abc", "xab", "ab42", "ab\n"] {
        assert_eq!(
            unanchored.edit(FieldUpdate::Set(SettingValue::Text(bad.into()))),
            Err(SettingsEditError::PatternMismatch),
            "unanchored pattern must match whole string, rejecting {bad:?}"
        );
    }

    // Invalid max_length (0) and uncompilable regex are treated as absent (no bound).
    let malformed = &fields[2];
    assert_eq!(
        malformed.kind,
        FieldKind::Text {
            pattern: None,
            max_length: None,
        }
    );
    assert!(malformed
        .edit(FieldUpdate::Set(SettingValue::Text("Europe/London".into())))
        .is_ok());
}

#[test]
fn choice_pattern_is_checked_only_without_options() {
    let document = json!({
        "revision": "choice-pat",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                {
                    "id": "region.language",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Language",
                    "constraints": { "pattern": "^[a-z]{2,3}-[A-Z]{2}$" }
                },
                {
                    "id": "region.region_format",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Format",
                    "constraints": { "pattern": "^[a-z]{2,3}-[A-Z]{2}$" },
                    "options": [ { "value": "custom-server-opt", "label": "Server Custom" } ]
                }
            ]
        } ]
    });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let fields = &descriptor.group("region").unwrap().fields;

    assert!(fields[0]
        .edit(FieldUpdate::Set(SettingValue::Text("de-DE".into())))
        .is_ok());
    assert_eq!(
        fields[0].edit(FieldUpdate::Set(SettingValue::Text("not-a-tag".into()))),
        Err(SettingsEditError::PatternMismatch)
    );
    // When the server supplies options, an unknown option value is not rejected by pattern.
    assert!(fields[1]
        .edit(FieldUpdate::Set(SettingValue::Text(
            "custom-server-opt".into()
        )))
        .is_ok());
}

#[test]
fn options_parse_preserves_server_order_labels_and_unknown_values() {
    let document = json!({
        "revision": "opts-1",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                {
                    "id": "region.language",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Language",
                    "options": [
                        { "value": "eo-XX", "label": "Esperanto (Server)", "extra": true },
                        { "value": "ja-JP", "label": "Japanese (Custom)" },
                        { "value": "eo-XX", "label": "Duplicate ignored" },
                        { "value": "bad-blank", "label": "   " },
                        { "value": "bad-ctrl", "label": "bell\u{7}" },
                        { "value": "en-GB", "label": "UK English" }
                    ]
                },
                {
                    "id": "region.timezone",
                    "resource": "region_input",
                    "kind": "timezone",
                    "label": "Zone",
                    "options": [
                        { "value": "Mars/Olympus", "label": "Olympus Mons" },
                        { "value": "UTC", "label": "Universal" }
                    ]
                }
            ]
        }, {
            "id": "input",
            "title": "Input",
            "fields": [
                {
                    "id": "input.match_cursor",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Cursor",
                    "options": [
                        { "value": "off", "label": "Disabled" },
                        { "value": "adaptive", "label": "Adaptive" }
                    ]
                },
                {
                    "id": "input.keyboard",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Excluded keyboard",
                    "options": [ { "value": "us", "label": "US" } ]
                }
            ]
        } ]
    });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let lang = descriptor
        .field(SettingBinding::RegionInput(RegionInputField::Language))
        .unwrap();
    assert_eq!(
        lang.options,
        vec![
            SettingsOption {
                value: "eo-XX".into(),
                label: "Esperanto (Server)".into(),
            },
            SettingsOption {
                value: "ja-JP".into(),
                label: "Japanese (Custom)".into(),
            },
            SettingsOption {
                value: "en-GB".into(),
                label: "UK English".into(),
            },
        ]
    );
    let tz = descriptor
        .field(SettingBinding::RegionInput(RegionInputField::Timezone))
        .unwrap();
    assert_eq!(
        tz.options,
        vec![
            SettingsOption {
                value: "Mars/Olympus".into(),
                label: "Olympus Mons".into(),
            },
            SettingsOption {
                value: "UTC".into(),
                label: "Universal".into(),
            },
        ]
    );
    let cursor = descriptor
        .field(SettingBinding::RegionInput(RegionInputField::MatchCursor))
        .unwrap();
    assert_eq!(
        cursor.options,
        vec![
            SettingsOption {
                value: "off".into(),
                label: "Disabled".into(),
            },
            SettingsOption {
                value: "adaptive".into(),
                label: "Adaptive".into(),
            },
        ]
    );
    // An unknown server option for match_cursor round-trips into the JSON patch verbatim.
    let patch = cursor
        .edit(FieldUpdate::Set(SettingValue::Text("adaptive".into())))
        .unwrap();
    assert_eq!(
        patch.to_json(),
        json!({ "input": { "match_cursor": "adaptive" } })
    );
    // `input.keyboard` is excluded by the contract.
    assert_eq!(
        SettingBinding::parse("region_input", "input.keyboard"),
        None
    );
    assert_eq!(descriptor.group("input").unwrap().fields.len(), 1);
}

#[test]
fn pattern_is_compiled_once_at_parse_and_reused_across_edits() {
    let document = json!({
        "revision": "compile-once",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                {
                    "id": "region.language",
                    "resource": "region_input",
                    "kind": "text",
                    "label": "Language tag",
                    "constraints": { "pattern": "^[a-z]{2,3}-[A-Z]{2}$" }
                },
                {
                    "id": "region.region_format",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Format",
                    "constraints": { "pattern": "^[a-z]{2}-[A-Z]{2}$" }
                }
            ]
        } ]
    });
    let before_parse = PATTERN_COMPILES.with(std::cell::Cell::get);
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let after_parse = PATTERN_COMPILES.with(std::cell::Cell::get);
    assert_eq!(
        after_parse - before_parse,
        2,
        "each pattern compiles exactly once at parse time"
    );

    let fields = &descriptor.group("region").unwrap().fields;
    let text_pattern = match &fields[0].kind {
        FieldKind::Text {
            pattern: Some(compiled),
            ..
        } => compiled,
        other => panic!("expected compiled Text pattern, got {other:?}"),
    };
    assert_eq!(text_pattern.as_str(), "^[a-z]{2,3}-[A-Z]{2}$");
    assert!(text_pattern.is_match("en-GB"));
    assert!(!text_pattern.is_match("invalid"));

    for sample in ["en-GB", "fr-FR", "bad", "de-DE", "nope"] {
        let _ = fields[0].edit(FieldUpdate::Set(SettingValue::Text(sample.into())));
        let _ = fields[1].edit(FieldUpdate::Set(SettingValue::Text(sample.into())));
    }
    let after_edits = PATTERN_COMPILES.with(std::cell::Cell::get);
    assert_eq!(
        after_edits, after_parse,
        "checking edits must reuse the compiled regex without recompiling"
    );
}

#[test]
fn pathological_patterns_complete_in_bounded_time() {
    use crate::timing::{Duration, Instant};

    const N: usize = 10_000;
    // Generous wall-clock bound for unoptimized debug builds (PikeVM on `(.*a){20}` at N=10_000
    // is ~60 ms in debug on Apple Silicon and ~1 ms in release, vs. exponential hang under a
    // backtracking engine).
    const LIMIT: Duration = Duration::from_millis(500);

    let cases: &[(&str, String, bool)] = &[
        ("(a+)+b", format!("{}c", "a".repeat(N)), false),
        ("(a+)+b", format!("{}b", "a".repeat(N)), true),
        ("(a|aa)+$", format!("{}c", "a".repeat(N)), false),
        ("(a|aa)+$", "a".repeat(N), true),
        ("(.*a){20}", format!("{}c", "a".repeat(N)), false),
        (
            "(.*a){20}",
            format!("{}{}", "a".repeat(19), "b".repeat(N)),
            false,
        ),
        ("(.*a){20}", "a".repeat(N), true),
    ];

    for (raw, input, expected) in cases {
        let pat = SettingsPattern::compile(raw)
            .unwrap_or_else(|| panic!("pattern {raw:?} should compile"));
        let start = Instant::now();
        let matched = pat.is_match(input);
        let elapsed = start.elapsed();
        assert_eq!(
            matched,
            *expected,
            "pattern {raw:?} returned wrong result for len={}",
            input.len()
        );
        assert!(
            elapsed < LIMIT,
            "pattern {raw:?} took {elapsed:?} (>= {LIMIT:?}) on len={}",
            input.len()
        );
    }

    // Also verify end-to-end through SettingsField::edit on a text field without max_length.
    let document = json!({
        "revision": "redos",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [ {
                "id": "region.language",
                "resource": "region_input",
                "kind": "text",
                "label": "Language",
                "constraints": { "pattern": "(a+)+b" }
            } ]
        } ]
    });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let field = &descriptor.groups[0].fields[0];
    // At the match cap the client still checks the pattern (longer values go to the server).
    let adversarial = format!("{}c", "a".repeat(MAX_MATCH_VALUE_LEN - 1));
    let start = Instant::now();
    assert_eq!(
        field.edit(FieldUpdate::Set(SettingValue::Text(adversarial))),
        Err(SettingsEditError::PatternMismatch)
    );
    let elapsed = start.elapsed();
    assert!(
        elapsed < LIMIT,
        "field.edit took {elapsed:?} (>= {LIMIT:?}) on adversarial text input"
    );
}

#[test]
fn pattern_over_length_cap_or_disallowed_construct_is_treated_as_absent() {
    // Exactly MAX_PATTERN_LEN (1024) Unicode code points (multi-byte: 2048 UTF-8 bytes) is accepted.
    let at_cap = "é".repeat(MAX_PATTERN_LEN);
    let compiled = SettingsPattern::compile(&at_cap)
        .expect("MAX_PATTERN_LEN-code-point pattern must compile (count code points, not bytes)");
    assert!(compiled.is_match(&at_cap));
    assert!(!compiled.is_match(&"é".repeat(MAX_PATTERN_LEN - 1)));

    // MAX_PATTERN_LEN + 1 code points (both ASCII and multi-byte) are treated as uncompilable (None).
    assert_eq!(
        SettingsPattern::compile(&"a".repeat(MAX_PATTERN_LEN + 1)),
        None
    );
    assert_eq!(
        SettingsPattern::compile(&"é".repeat(MAX_PATTERN_LEN + 1)),
        None
    );

    // Short pattern with huge quantifier is rejected by compiled-size bound.
    assert_eq!(SettingsPattern::compile("a{100000}"), None);

    // Unbalanced parentheses cannot escape the whole-string wrapper.
    assert_eq!(SettingsPattern::compile("a)|(?:b"), None);

    // Alternation matches the whole value (not just a leftmost prefix), and inline `(?m)` cannot
    // weaken the outer `\A...\z` whole-string anchors.
    let alt = SettingsPattern::compile("a|ab").unwrap();
    assert!(alt.is_match("a"));
    assert!(alt.is_match("ab"));
    assert!(!alt.is_match("abc"));
    let multiline = SettingsPattern::compile("(?m)^foo$").unwrap();
    assert!(multiline.is_match("foo"));
    assert!(!multiline.is_match("foo\nbar"));

    // Constructs outside the ECMAScript/RE2 common subset return None (server stays authority).
    for unsupported in ["(?=a)a", "(a)\\1", "\\p{L}+"] {
        assert_eq!(
            SettingsPattern::compile(unsupported),
            None,
            "{unsupported:?} should be treated as uncompilable"
        );
    }

    // In a descriptor, an over-cap pattern leaves the field usable with pattern: None.
    let document = json!({
        "revision": "over-cap",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [ {
                "id": "region.language",
                "resource": "region_input",
                "kind": "text",
                "label": "Language",
                "constraints": { "pattern": "a".repeat(MAX_PATTERN_LEN + 1) }
            } ]
        } ]
    });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let field = &descriptor.groups[0].fields[0];
    assert_eq!(
        field.kind,
        FieldKind::Text {
            pattern: None,
            max_length: None,
        }
    );
    assert!(field
        .edit(FieldUpdate::Set(SettingValue::Text("en-GB".into())))
        .is_ok());
}

#[test]
fn choice_without_options_is_capped_at_256_code_points_before_matching() {
    let document = json!({
        "revision": "choice-cap",
        "groups": [ {
            "id": "region",
            "title": "Region",
            "fields": [
                {
                    "id": "region.language",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Language",
                    "constraints": { "pattern": "^[a-zé]+$" }
                },
                {
                    "id": "region.region_format",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "Format"
                },
                {
                    "id": "region.timezone",
                    "resource": "region_input",
                    "kind": "choice",
                    "label": "With options",
                    "options": [
                        { "value": "x".repeat(MAX_CHOICE_VALUE_LEN + 44), "label": "Long server option" }
                    ]
                }
            ]
        } ]
    });
    let descriptor = SettingsDescriptor::parse(&document).unwrap();
    let fields = &descriptor.groups[0].fields;

    let with_pattern = &fields[0];
    // Exactly MAX_CHOICE_VALUE_LEN (256) multi-byte code points (512 UTF-8 bytes) is accepted.
    assert!(with_pattern
        .edit(FieldUpdate::Set(SettingValue::Text(
            "é".repeat(MAX_CHOICE_VALUE_LEN)
        )))
        .is_ok());
    // 257 multi-byte code points is rejected as TooLong.
    assert_eq!(
        with_pattern.edit(FieldUpdate::Set(SettingValue::Text(
            "é".repeat(MAX_CHOICE_VALUE_LEN + 1)
        ))),
        Err(SettingsEditError::TooLong)
    );
    // 257 code points that ALSO fail the pattern still returns TooLong (length checked BEFORE matching).
    assert_eq!(
        with_pattern.edit(FieldUpdate::Set(SettingValue::Text(
            "!".repeat(MAX_CHOICE_VALUE_LEN + 1)
        ))),
        Err(SettingsEditError::TooLong)
    );
    // Under the cap, pattern mismatch still returns PatternMismatch.
    assert_eq!(
        with_pattern.edit(FieldUpdate::Set(SettingValue::Text(
            "!".repeat(MAX_CHOICE_VALUE_LEN)
        ))),
        Err(SettingsEditError::PatternMismatch)
    );
    // Clear still bypasses value constraints.
    assert!(with_pattern.edit(FieldUpdate::Clear).is_ok());

    // Choice without options AND without pattern is still capped at 256 code points.
    let without_pattern = &fields[1];
    assert!(without_pattern
        .edit(FieldUpdate::Set(SettingValue::Text(
            "é".repeat(MAX_CHOICE_VALUE_LEN)
        )))
        .is_ok());
    assert_eq!(
        without_pattern.edit(FieldUpdate::Set(SettingValue::Text(
            "é".repeat(MAX_CHOICE_VALUE_LEN + 1)
        ))),
        Err(SettingsEditError::TooLong)
    );

    // Choice WITH server-supplied options is not restricted by the no-options cap.
    let with_options = &fields[2];
    assert!(with_options
        .edit(FieldUpdate::Set(SettingValue::Text(
            "x".repeat(MAX_CHOICE_VALUE_LEN + 44)
        )))
        .is_ok());
}

/// `\<` and `\>` are the literal `<` and `>` in the contract's ECMAScript/RE2 subset, not
/// regex-lite's word boundaries; an escaped backslash before them stays a backslash (#192 review).
#[test]
fn angle_escapes_are_literal_as_ecmascript_and_re2_read_them() {
    let lt = SettingsPattern::compile(r"x\<y").expect("compiles");
    assert!(lt.is_match("x<y"));
    assert!(!lt.is_match("xy"));
    let only = SettingsPattern::compile(r"\<").expect("compiles");
    assert!(only.is_match("<"));
    let leading = SettingsPattern::compile(r"\<x").expect("compiles");
    assert!(!leading.is_match("x"), "not a start-of-word assertion");
    assert!(leading.is_match("<x"));
    let gt = SettingsPattern::compile(r"a\>").expect("compiles");
    assert!(gt.is_match("a>"));
    assert!(!gt.is_match("a"));
    let class = SettingsPattern::compile(r"[\<\>]+").expect("a class with them compiles");
    assert!(class.is_match("<><"));
    assert!(!class.is_match("a"));
    let backslash = SettingsPattern::compile(r"\\<").expect("compiles");
    assert!(backslash.is_match(r"\<"));
    assert!(!backslash.is_match("<"));
    assert_eq!(lt.as_str(), r"x\<y", "the source pattern is kept as sent");
}

/// A value longer than `MAX_MATCH_VALUE_LEN` is left to the server (rule 7), so a worst-case
/// pattern cannot cost more than matching `MAX_MATCH_VALUE_LEN` code points (#192 review).
#[test]
fn values_over_the_match_cap_are_left_to_the_server_and_matching_stays_bounded() {
    use crate::timing::{Duration, Instant};

    let digits = SettingsPattern::compile("[0-9]+").expect("compiles");
    assert!(digits.allows(&"1".repeat(MAX_MATCH_VALUE_LEN)));
    assert!(!digits.allows(&format!("{}x", "1".repeat(MAX_MATCH_VALUE_LEN - 1))));
    assert!(
        digits.allows(&"x".repeat(MAX_MATCH_VALUE_LEN + 1)),
        "over the cap: not checked here, the server's typed route decides"
    );
    assert!(
        digits.allows(&"é".repeat(MAX_MATCH_VALUE_LEN + 1)),
        "the cap counts code points"
    );
    assert!(!digits.allows(&"é".repeat(MAX_MATCH_VALUE_LEN)));

    // The seat's slowest patterns that still fit the compiled-size budget, at the cap.
    let mut compiled = 0;
    for raw in ["(a|aa)+.{1300}", "(.*){200}", "((a|b)*a){100}"] {
        let Some(pat) = SettingsPattern::compile(raw) else {
            continue; // over the size budget: absent, nothing to match
        };
        compiled += 1;
        let value = "a".repeat(MAX_MATCH_VALUE_LEN);
        let start = Instant::now();
        let _ = pat.allows(&value);
        let elapsed = start.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "pattern {raw:?} took {elapsed:?} at the match cap"
        );
    }
    assert!(
        compiled > 0,
        "at least one worst case fits the budget and is timed"
    );
}
