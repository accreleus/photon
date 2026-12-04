//! `fake-quasar [--port N] [--fixtures DIR] [--token T] [--catalogue N] [--seed S]
//! [--art-cache DIR] [--art-latency-ms N] [--art-jitter-ms N] [--art-bandwidth-kbps N]
//! [--art-fail-rate F] [--api-latency-ms N] [--api-jitter-ms N]`
//!
//! Serves the fake control plane on `https://127.0.0.1:<port>` (ephemeral by default) and prints
//! one JSON line on stdout, `{"api", "tls_sha256", "token"}`, which is what Photon's dev sign-in
//! takes (`PHOTON_DEV_API`, `PHOTON_DEV_TLS_SHA256`, `PHOTON_DEV_TOKEN`). Runs until killed.

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::io::Write as _;
use std::path::PathBuf;

use fake_quasar::{catalogue, CatalogueSpec, FakeQuasar, Options};

fn usage() -> ! {
    eprintln!(
        "usage: fake-quasar [--port N] [--fixtures DIR] [--token T]\n\
         \x20                  [--catalogue N (1-{max}; presets {presets:?})] [--seed S] [--art-cache DIR] [--art-cache-max-mb N]\n\
         \x20                  [--real [--sgdb-cache DIR]] (real names and art from fake-quasar-sgdb's cache)\n\
         \x20                  [--tls-dir DIR] (keep the leaf there: the same pin every start)\n\
         \x20                  [--art-latency-ms N] [--art-jitter-ms N] [--art-bandwidth-kbps N]\n\
         \x20                  [--art-fail-rate 0..1] [--api-latency-ms N] [--api-jitter-ms N]",
        max = catalogue::MAX_APPS,
        presets = catalogue::PRESETS,
    );
    std::process::exit(2);
}

fn main() {
    let mut options = Options::default();
    let mut apps = None;
    let mut seed = catalogue::DEFAULT_SEED;
    let mut real = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage());
        match arg.as_str() {
            "--port" => options.port = value().parse().unwrap_or_else(|_| usage()),
            "--fixtures" => options.fixtures = PathBuf::from(value()),
            "--token" => options.token = Some(value()),
            "--catalogue" => apps = Some(value().parse::<usize>().unwrap_or_else(|_| usage())),
            "--seed" => seed = value().parse().unwrap_or_else(|_| usage()),
            "--art-cache" => options.art_cache = PathBuf::from(value()),
            "--art-cache-max-mb" => {
                options.art_cache_max_mb = value().parse().unwrap_or_else(|_| usage());
            }
            "--real" => real = true,
            "--sgdb-cache" => options.real_cache = PathBuf::from(value()),
            "--tls-dir" => options.tls_dir = Some(PathBuf::from(value())),
            flag if flag.starts_with("--art-") || flag.starts_with("--api-") => {
                let key = flag.trim_start_matches("--").replace('-', "_");
                let raw = value();
                let parsed: serde_json::Value =
                    serde_json::from_str(&raw).unwrap_or_else(|_| usage());
                if let Err(error) = options.network.set(&key, &parsed) {
                    eprintln!("fake-quasar: {error}");
                    usage();
                }
            }
            "-h" | "--help" => usage(),
            _ => usage(),
        }
    }
    if let Some(apps) = apps {
        if apps == 0 || apps > catalogue::MAX_APPS {
            usage();
        }
        options.catalogue = Some(CatalogueSpec { apps, seed, real });
    } else if real {
        options.catalogue = Some(CatalogueSpec {
            apps: 500,
            seed,
            real,
        });
    }
    let options_catalogue = options.catalogue;
    let art_cache = options.art_cache.clone();
    let fake = match FakeQuasar::start(options) {
        Ok(fake) => fake,
        Err(error) => {
            eprintln!("fake-quasar: {error}");
            std::process::exit(1);
        }
    };
    println!("{}", fake.announcement());
    let _ = std::io::stdout().flush();
    eprintln!(
        "fake-quasar: serving {} (sign in as {} / {}; control API {}/__fake)",
        fake.api(),
        fake_quasar::EMAIL,
        fake_quasar::PASSWORD,
        fake.api()
    );
    if let Some(spec) = options_catalogue {
        eprintln!(
            "fake-quasar: {} catalogue of {} apps (seed {}), artwork drawn or resized on demand into {}",
            if spec.real { "real (dev only)" } else { "generated" },
            spec.apps,
            spec.seed,
            art_cache.display()
        );
    }
    loop {
        std::thread::park();
    }
}
