//! Every function the iOS/tvOS staticlib exports to its Swift host runs its body in
//! `photon::entry::guarded`, and the header lists exactly those functions.
//!
//! A panic may not unwind across `extern "C"`: the runtime aborts the process. `apple-mobile` only
//! compiles for iOS and tvOS, so this reads its source as text (on any host) rather than calling
//! it. An export added without the guard, or one the header does not declare, fails here.

use std::collections::BTreeSet;

const SOURCE: &str = include_str!("../apple-mobile/src/lib.rs");
const HEADER: &str = include_str!("../apple-mobile/xcode/Support/PhotonMobile.h");

/// One exported function: its name and the start of its body.
struct Export<'a> {
    name: &'a str,
    body: &'a str,
}

/// Every `#[no_mangle] pub [unsafe] extern "C" fn name(...) [-> T] {` in `source`, with the text
/// after the opening brace of its body.
fn exports(source: &str) -> Vec<Export<'_>> {
    let mut found = Vec::new();
    let mut rest = source;
    while let Some(at) = rest.find("#[no_mangle]") {
        rest = &rest[at + "#[no_mangle]".len()..];
        let item_end = rest.find("#[no_mangle]").unwrap_or(rest.len());
        let item = &rest[..item_end];
        let signature = item
            .find("extern \"C\" fn ")
            .map(|at| &item[at + "extern \"C\" fn ".len()..])
            .expect("a #[no_mangle] item that is not an extern \"C\" fn");
        let name_end = signature.find('(').expect("a parameter list");
        let name = &signature[..name_end];
        // The body opens at the first `{` after the parameter list's closing parenthesis.
        let mut depth = 0_i32;
        let mut params_end = None;
        for (index, byte) in signature.bytes().enumerate() {
            match byte {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        params_end = Some(index);
                        break;
                    }
                }
                _ => {}
            }
        }
        let after_params = &signature[params_end.expect("a closed parameter list")..];
        let open = after_params.find('{').expect("a function body");
        found.push(Export {
            name,
            body: &after_params[open + 1..],
        });
    }
    found
}

/// The function names the header declares for the host.
fn declared(header: &str) -> BTreeSet<&str> {
    header
        .lines()
        .flat_map(|line| line.split(|c: char| !(c.is_alphanumeric() || c == '_')))
        .filter(|word| word.starts_with("photon_mobile_"))
        .collect()
}

#[test]
fn every_export_runs_its_body_in_the_panic_guard() {
    let exports = exports(SOURCE);
    assert!(
        exports.len() >= 10,
        "found only {} exports: the scanner no longer reads the source",
        exports.len()
    );
    for export in &exports {
        // Comments may precede the guard; nothing else.
        let mut body = export.body.trim_start();
        while body.starts_with("//") {
            body = body
                .split_once('\n')
                .map_or("", |(_, rest)| rest)
                .trim_start();
        }
        let expected = format!("guarded(\"{}\"", export.name);
        assert!(
            body.starts_with(&expected),
            "`{}` does not start with `{expected}`: an unguarded export aborts the host on a \
             panic (starts: {:?})",
            export.name,
            body.lines().next().unwrap_or_default()
        );
    }
}

/// The header and the library agree: a function the host can call is guarded, and a guarded one
/// is declared.
#[test]
fn the_header_declares_exactly_the_exports() {
    let exported: BTreeSet<&str> = exports(SOURCE).iter().map(|export| export.name).collect();
    assert_eq!(declared(HEADER), exported);
}

/// A `#[no_mangle]` that the scanner above would skip is a hole in it: every exported symbol of the
/// library is one of the scanned ones.
#[test]
fn no_other_symbol_is_exported() {
    assert_eq!(
        SOURCE.matches("#[no_mangle]").count(),
        exports(SOURCE).len()
    );
    assert!(
        !SOURCE.contains("#[unsafe(no_mangle)]") && !SOURCE.contains("#[export_name"),
        "an export the guard test does not read"
    );
}

/// The text of export `name`'s body, up to the end of the function.
fn body_of(name: &str) -> &'static str {
    let export = exports(SOURCE)
        .into_iter()
        .find(|export| export.name == name)
        .unwrap_or_else(|| panic!("no export {name}"));
    let body = export.body;
    &body[..body.find("\n}\n").expect("the end of the function")]
}

/// The scene decisions live in `photon::frames::Scene`, where macOS tests cover them; an entry
/// point that goes around it takes them out of the tests' reach. Creating a context goes through
/// `Scene::created` (which reopens the frame gate), the frame request through
/// `Scene::request_frame` (which consults it), leaving the foreground through
/// `Scene::entered_background` (which queues the model work), and coming back through
/// `Scene::entering_foreground`; and the host's calls happen inside them, not beside them.
#[test]
fn the_scene_entry_points_go_through_the_scene() {
    for (export, through, host_call) in [
        (
            "photon_mobile_create",
            "scene.created(",
            "gpui_ios_foreign_create_with(",
        ),
        (
            "photon_mobile_request_frame",
            "scene.request_frame(",
            "gpui_ios_foreign_request_frame(",
        ),
    ] {
        let body = body_of(export);
        let via = body
            .find(through)
            .unwrap_or_else(|| panic!("`{export}` no longer goes through `{through}`"));
        let call = body
            .find(host_call)
            .unwrap_or_else(|| panic!("`{export}` no longer calls the host's `{host_call}`"));
        assert!(
            via < call,
            "`{export}` calls `{host_call}` outside `{through}`"
        );
    }
    assert!(
        body_of("photon_mobile_entered_background").contains("scene.entered_background"),
        "`photon_mobile_entered_background` no longer goes through the scene"
    );
    assert!(
        body_of("photon_mobile_entering_foreground").contains("Scene::entering_foreground"),
        "`photon_mobile_entering_foreground` no longer goes through the scene"
    );
}
