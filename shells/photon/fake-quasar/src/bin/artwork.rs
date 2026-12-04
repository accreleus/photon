//! `fake-quasar-artwork [DIR]`: write the fake's artwork into DIR (default: the checked-in
//! `fixtures/fake-quasar/artwork`) and print, as one JSON object, which slot and crop got which
//! file. The output is deterministic: running it again rewrites the same bytes under the same
//! names (`tests/fixtures.rs` checks the checked-in files are exactly this output).

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::path::PathBuf;

fn main() {
    let dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| fake_quasar::default_fixtures_dir().join("artwork"));
    if let Err(error) = std::fs::create_dir_all(&dir) {
        eprintln!("fake-quasar-artwork: {}: {error}", dir.display());
        std::process::exit(1);
    }
    let mut manifest = serde_json::Map::new();
    for art in fake_quasar::artwork::generate() {
        let name = art.file_name();
        if let Err(error) = std::fs::write(dir.join(&name), &art.png) {
            eprintln!("fake-quasar-artwork: {name}: {error}");
            std::process::exit(1);
        }
        let slot = manifest
            .entry(art.slot.to_owned())
            .or_insert_with(|| serde_json::json!({}));
        slot[art.kind.field()] = serde_json::Value::String(format!("/v1/artwork/{name}"));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&manifest).unwrap_or_default()
    );
}
