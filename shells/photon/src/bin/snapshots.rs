//! `cargo run --features snapshots --bin photon-snapshots [-- --out DIR] [--only NAME] [--all-light]`
//!
//! Renders every screen from fixed state to a PNG, offscreen: dark for every screen, light
//! (`<name>-light.png`) for the key screens, the committed set; `--all-light` draws every screen
//! light too. `--list [--all-light]` prints the file names such a run writes, drawing nothing;
//! `--same-pixels A B` exits 0 when two PNGs decode to the same pixels, 1 when they do not;
//! `--near-pixels A B` the same within ±1 per channel (any screen drawn on another GPU). See the
//! README, "Screen snapshots".

// A command-line tool: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]

#[cfg(photon_macos)]
fn main() {
    use photon::snapshot::{self, Lights};

    const USAGE: &str = "usage: photon-snapshots [--out DIR] [--only NAME] [--all-light] [--list]\n       photon-snapshots --same-pixels A.png B.png\n       photon-snapshots --near-pixels A.png B.png";
    let mut out = std::path::PathBuf::from("../../docs/evidence/gpui-screens");
    let mut only = None;
    let mut lights = Lights::Key;
    let mut list = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out = args.next().expect("--out needs a directory").into(),
            "--only" => only = Some(args.next().expect("--only needs a name")),
            "--all-light" => lights = Lights::All,
            "--list" => list = true,
            "--same-pixels" => {
                let (Some(a), Some(b)) = (args.next(), args.next()) else {
                    eprintln!("photon-snapshots: --same-pixels needs two files\n{USAGE}");
                    std::process::exit(2);
                };
                match snapshot::same_pixels(a.as_ref(), b.as_ref()) {
                    Ok(same) => std::process::exit(if same { 0 } else { 1 }),
                    Err(error) => {
                        eprintln!("photon-snapshots: {error:#}");
                        std::process::exit(2);
                    }
                }
            }
            "--near-pixels" => {
                let (Some(a), Some(b)) = (args.next(), args.next()) else {
                    eprintln!("photon-snapshots: --near-pixels needs two files\n{USAGE}");
                    std::process::exit(2);
                };
                match snapshot::near_pixels(a.as_ref(), b.as_ref(), snapshot::GLASS_TOLERANCE) {
                    Ok(near) => std::process::exit(if near { 0 } else { 1 }),
                    Err(error) => {
                        eprintln!("photon-snapshots: {error:#}");
                        std::process::exit(2);
                    }
                }
            }
            other => {
                eprintln!("photon-snapshots: unknown argument {other}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    if list {
        for name in snapshot::file_names(lights) {
            println!("{name}.png");
        }
        return;
    }
    match snapshot::render_all(&out, only.as_deref(), lights) {
        Ok(rendered) => {
            for shot in &rendered {
                println!(
                    "{}  {}x{}  {} colours  {}",
                    shot.name,
                    shot.width,
                    shot.height,
                    shot.distinct_colors,
                    shot.path.display()
                );
            }
            println!("photon-snapshots: {} screens rendered", rendered.len());
        }
        Err(error) => {
            eprintln!("photon-snapshots: {error:#}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(photon_macos))]
fn main() {
    eprintln!("photon-snapshots: macOS only");
    std::process::exit(2);
}
