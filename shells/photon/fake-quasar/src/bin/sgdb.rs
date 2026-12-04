//! `fake-quasar-sgdb [--apps N] [--key-file PATH] [--cache DIR] [--details] [--refresh]
//! [--rate-ms N]`: fetch Steam's top-selling games and their SteamGridDB art into the local dev
//! cache (default `~/Library/Caches/photon-dev/sgdb`), for `fake-quasar --real`. See
//! `fake_quasar::sgdb`. The key comes from a file (`--key-file`, or `SGDB_API_KEY_FILE`), mode
//! 0600, and is never printed.

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::path::PathBuf;
use std::time::Duration;

use fake_quasar::sgdb::{Config, Fetcher};

fn usage() -> ! {
    eprintln!(
        "usage: fake-quasar-sgdb [--apps N (1-{})] [--key-file PATH] [--cache DIR] [--details] \
         [--refresh] [--rate-ms N]\n\
         \x20 --key-file defaults to $SGDB_API_KEY_FILE; without a key only the list is fetched.\n\
         \x20 --store URL and --sgdb-api URL point it elsewhere (tests).",
        fake_quasar::catalogue::MAX_APPS
    );
    std::process::exit(2);
}

fn main() {
    let mut config = Config {
        key_file: std::env::var_os("SGDB_API_KEY_FILE").map(PathBuf::from),
        ..Config::default()
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().unwrap_or_else(|| usage());
        match arg.as_str() {
            "--apps" => config.apps = value().parse().unwrap_or_else(|_| usage()),
            "--key-file" => config.key_file = Some(PathBuf::from(value())),
            "--cache" => config.cache = PathBuf::from(value()),
            "--details" => config.details = true,
            "--refresh" => config.refresh = true,
            "--rate-ms" => {
                config.sgdb_interval =
                    Duration::from_millis(value().parse().unwrap_or_else(|_| usage()));
            }
            "--store" => config.store = value(),
            "--store-rate-ms" => {
                config.store_interval =
                    Duration::from_millis(value().parse().unwrap_or_else(|_| usage()));
            }
            "--sgdb-api" => config.sgdb_api = value(),
            "--retry-ms" => {
                config.retry_base =
                    Duration::from_millis(value().parse().unwrap_or_else(|_| usage()));
            }
            _ => usage(),
        }
    }
    if config.apps == 0 || config.apps > fake_quasar::catalogue::MAX_APPS {
        usage();
    }
    let cache = config.cache.clone();
    let mut stderr = std::io::stderr();
    let result = Fetcher::new(config, &mut stderr).and_then(|mut fetcher| fetcher.run());
    match result {
        Ok(()) => println!("{}", cache.display()),
        Err(error) => {
            // Already masked by the fetcher; `Fetcher::new`'s errors never quote the key.
            eprintln!("fake-quasar-sgdb: {error}");
            std::process::exit(1);
        }
    }
}
