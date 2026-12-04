//! The catalogue mode's responses are contract-shaped, at every preset size: every page of
//! `GET /v1/apps`, the play history, highlights and storage decode into core's generated types
//! with no field the types do not know, every id the side lists name is in the library, and the
//! library has the edge cases on purpose.

use std::collections::BTreeSet;

use fake_quasar::catalogue::{Catalogue, CatalogueSpec, PRESETS};
use quasar_client_core::api::generated as api;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

/// Every non-null field of `value` survives a decode and encode as `T` (as `tests/fixtures.rs`).
fn conforms<T: DeserializeOwned + Serialize>(name: &str, value: &Value) {
    fn known(fixture: &Value, typed: &Value, at: &str, problems: &mut Vec<String>) {
        match (fixture, typed) {
            (Value::Object(fields), Value::Object(kept)) => {
                for (key, value) in fields {
                    let empty = value.as_array().is_some_and(Vec::is_empty)
                        || value.as_object().is_some_and(serde_json::Map::is_empty);
                    if value.is_null() || empty {
                        continue;
                    }
                    match kept.get(key) {
                        Some(inner) => known(value, inner, &format!("{at}.{key}"), problems),
                        None => problems.push(format!("{at}.{key} is not in the contract type")),
                    }
                }
            }
            (Value::Array(items), Value::Array(kept)) => {
                for (index, (item, inner)) in items.iter().zip(kept).enumerate() {
                    known(item, inner, &format!("{at}[{index}]"), problems);
                }
            }
            _ => {}
        }
    }
    let typed: T = serde_json::from_value(value.clone())
        .unwrap_or_else(|e| panic!("{name} does not decode: {e}"));
    let again = serde_json::to_value(&typed).expect("encode");
    let mut problems = Vec::new();
    known(value, &again, name, &mut problems);
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn every_catalogue_response_decodes_into_its_contract_type() {
    for apps in PRESETS {
        let cat = Catalogue::generate(CatalogueSpec {
            apps,
            seed: 1,
            real: false,
        });
        let mut cursor: Option<String> = None;
        let mut items = Vec::new();
        loop {
            let page = cat.page(cursor.as_deref()).expect("a page");
            conforms::<api::AppList>(&format!("catalogue {apps} page"), &page);
            items.extend(page["items"].as_array().unwrap().clone());
            match page["next_cursor"].as_str() {
                Some(next) => cursor = Some(next.to_owned()),
                None => break,
            }
        }
        assert_eq!(items.len(), apps);
        conforms::<api::PlayHistoryList>("catalogue play-history", &cat.play_history);
        conforms::<api::HighlightList>("catalogue highlights", &cat.highlights);
        conforms::<api::MyStorageResponse>("catalogue storage", &cat.storage);
        let ids: BTreeSet<&str> = items.iter().map(|i| i["id"].as_str().unwrap()).collect();
        assert_eq!(ids.len(), apps, "ids are unique");
        for list in [&cat.play_history, &cat.highlights, &cat.storage] {
            for row in list["items"].as_array().unwrap() {
                assert!(ids.contains(row["app_id"].as_str().unwrap()));
            }
        }
        assert!(cat.highlights["items"].as_array().unwrap().len() <= 5);
        for item in &items {
            // Every artwork URL is one the catalogue can draw.
            for field in ["cover_url", "hero_url", "logo_url", "icon_url"] {
                if let Some(url) = item[field].as_str() {
                    let name = url.strip_prefix("/v1/artwork/").unwrap();
                    assert!(cat.art.contains_key(name), "{url}");
                }
            }
            // `external_id`'s grammar: "" or a bare positive integer of up to ten digits.
            let external_id = item["external_id"].as_str().unwrap();
            assert!(
                external_id.is_empty()
                    || (!external_id.starts_with('0')
                        && external_id.len() <= 10
                        && external_id.bytes().all(|b| b.is_ascii_digit())),
                "{external_id}"
            );
        }
        if apps >= 500 {
            let has = |item: &Value, field: &str| item[field].is_string();
            let any = |f: &dyn Fn(&Value) -> bool| items.iter().any(f);
            assert!(
                any(&|i| !has(i, "cover_url") && has(i, "hero_url")),
                "no cover"
            );
            assert!(
                any(&|i| has(i, "cover_url") && !has(i, "hero_url")),
                "no hero"
            );
            assert!(
                any(&|i| has(i, "cover_url") && !has(i, "logo_url")),
                "no logo"
            );
            assert!(
                any(&|i| i["kind"] == "game" && !has(i, "icon_url")),
                "no art"
            );
            assert!(any(&|i| i["kind"] == "launcher"));
            assert!(any(&|i| i["kind"] == "desktop"));
            assert!(any(&|i| i["parent_app_id"].is_string()));
            assert!(any(&|i| !i["name"].as_str().unwrap().is_ascii()), "unicode");
            assert!(
                any(&|i| i["name"].as_str().unwrap().chars().count() > 60),
                "long"
            );
            assert!(any(&|i| i["favourite"] == true));
            assert!(any(&|i| i["genres"].as_array().unwrap().is_empty()));
            assert!(any(&|i| i["profile_policy"] != "inherit"));
            assert!(any(&|i| i["release_date"].is_null() && i["kind"] == "game"));
        }
    }
}
