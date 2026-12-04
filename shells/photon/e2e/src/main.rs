//! `photon-e2e run <plan.json> [--app <Photon.app|binary>] [--out <dir>] [--offline | --lab]
//!                [--quasar-validator <bundle.mjs>]`
//! `photon-e2e validate <bundle-dir>`
//!
//! README. Exit 0: at least one scenario passed and none failed or errored; 1: one did, or nothing
//! passed; 2: a usage error, or a bundle that did not pass the check.

#![allow(clippy::print_stderr, clippy::print_stdout)]

use std::path::PathBuf;

use photon_e2e::plan::{self, Mode};
use photon_e2e::{bundle, supervisor, worker};

fn usage() -> ! {
    eprintln!(
        "usage: photon-e2e run <plan.json> [--app <Photon.app|binary>] [--out <dir>] [--offline | --lab] [--quasar-validator <bundle.mjs>]\n       photon-e2e validate <bundle-dir>"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        Some("validate") => validate(&args[1..]),
        Some("--worker") => work(&args[1..]),
        _ => usage(),
    }
}

fn run(args: &[String]) {
    let mut options = supervisor::Options::default();
    let mut plan = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = || PathBuf::from(rest.next().unwrap_or_else(|| usage()));
        match arg.as_str() {
            "--app" => options.app = Some(value()),
            "--out" => options.out = Some(value()),
            "--quasar-validator" => options.quasar_validator = Some(value()),
            "--offline" | "--lab" if options.mode.is_some() => usage(),
            "--offline" => options.mode = Some(Mode::Offline),
            "--lab" => options.mode = Some(Mode::Lab),
            other if other.starts_with('-') => usage(),
            other if plan.is_none() => plan = Some(PathBuf::from(other)),
            _ => usage(),
        }
    }
    let Some(plan) = plan else { usage() };
    // A bare name is a shipped plan (`e2e/plans/<name>.json`).
    options.plan = if plan.exists() || plan.components().count() > 1 {
        plan
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plans")
            .join(format!("{}.json", plan.display()))
    };
    let outcome = supervisor::run(options);
    if let Some(bundle) = outcome.bundle {
        println!("{}", bundle.display());
    }
    std::process::exit(outcome.code);
}

fn validate(args: &[String]) {
    let [dir] = args else { usage() };
    let errors = bundle::validate(std::path::Path::new(dir));
    for error in &errors {
        eprintln!("{error}");
    }
    println!(
        "RESULT status={} target=e2e-bundle errors={}",
        if errors.is_empty() { "ok" } else { "failed" },
        errors.len()
    );
    std::process::exit(if errors.is_empty() { 0 } else { 1 });
}

/// The worker half: `--worker <plan> --socket S --stage D --session-file F --mode M --via V
/// [--app-pid P]`.
fn work(args: &[String]) {
    let mut rest = args.iter();
    let plan_path = PathBuf::from(rest.next().unwrap_or_else(|| usage()));
    let (mut socket, mut stage, mut session_file, mut mode, mut via) =
        (None, None, None, Mode::Offline, "dev".to_owned());
    let mut app_pid = None;
    while let Some(arg) = rest.next() {
        let value = rest.next().unwrap_or_else(|| usage()).clone();
        match arg.as_str() {
            "--socket" => socket = Some(PathBuf::from(value)),
            "--stage" => stage = Some(PathBuf::from(value)),
            "--session-file" => session_file = Some(PathBuf::from(value)),
            "--mode" => {
                mode = if value == "lab" {
                    Mode::Lab
                } else {
                    Mode::Offline
                }
            }
            "--via" => via = value,
            "--app-pid" => app_pid = value.parse::<i32>().ok(),
            _ => usage(),
        }
    }
    let text = std::fs::read_to_string(&plan_path).unwrap_or_else(|_| usage());
    let plan = plan::parse(&text).unwrap_or_else(|_| usage());
    let (Some(socket), Some(stage), Some(session_file)) = (socket, stage, session_file) else {
        usage()
    };
    std::process::exit(worker::main(worker::Args {
        plan,
        socket,
        stage,
        session_file,
        mode,
        via,
        app_pid,
    }));
}
