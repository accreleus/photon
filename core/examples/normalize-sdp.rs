//! Print Photon's deterministic, secret-free semantic projection of an SDP file.
//!
//! This is intentionally a thin adapter over the same normalizer the NCR-04 harness will use.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::ExitCode,
};

use quasar_client_core::wire::{normalize_sdp, SdpSignature};
use serde::Serialize;

#[derive(Serialize)]
struct SignaturePack {
    cases: BTreeMap<String, SdpSignature>,
}

fn main() -> ExitCode {
    let mut arguments = env::args_os();
    let program = arguments.next().unwrap_or_default();
    let Some(path) = arguments.next() else {
        eprintln!(
            "usage: {} <offer.sdp | fixture-sdp-directory>",
            program.to_string_lossy()
        );
        return ExitCode::from(2);
    };
    if arguments.next().is_some() {
        eprintln!("expected exactly one SDP path");
        return ExitCode::from(2);
    }

    let path = PathBuf::from(path);
    let json = if path.is_dir() {
        normalize_directory(&path).and_then(|pack| {
            serde_json::to_string_pretty(&pack)
                .map_err(|error| format!("failed to encode normalized SDP pack: {error}"))
        })
    } else {
        normalize_file(&path).and_then(|signature| {
            serde_json::to_string_pretty(&signature)
                .map_err(|error| format!("failed to encode normalized SDP: {error}"))
        })
    };
    match json {
        Ok(json) => println!("{json}"),
        Err(error) => {
            eprintln!("{error}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

fn normalize_directory(path: &Path) -> Result<SignaturePack, String> {
    let entries = fs::read_dir(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    let mut paths: Vec<_> = entries
        .map(|entry| {
            entry
                .map(|entry| entry.path())
                .map_err(|error| format!("failed to read {}: {error}", path.display()))
        })
        .collect::<Result<_, _>>()?;
    paths.retain(|entry| {
        entry
            .extension()
            .is_some_and(|extension| extension == "sdp")
    });
    paths.sort();

    let mut cases = BTreeMap::new();
    for entry in paths {
        let name = entry
            .file_name()
            .expect("directory entry must have a file name")
            .to_string_lossy()
            .into_owned();
        cases.insert(name, normalize_file(&entry)?);
    }
    if cases.is_empty() {
        return Err(format!("{} contains no .sdp fixtures", path.display()));
    }
    Ok(SignaturePack { cases })
}

fn normalize_file(path: &Path) -> Result<SdpSignature, String> {
    let source = fs::read_to_string(path)
        .map_err(|error| format!("failed to read {}: {error}", path.display()))?;
    normalize_sdp(&source)
        .map_err(|error| format!("failed to normalize {}: {error}", path.display()))
}
