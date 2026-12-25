# Photon's vendored gpui-android

`pierreaubert/gpui-toolkit`, `crates/gpui-android`, at **eb292cf** (`eb292cf5b114b190cd0bd053203d8fa9b44e75c6`,
the `rev` `shells/photon/android/Cargo.toml` pins), used through
`[patch."https://github.com/pierreaubert/gpui-toolkit"]` in `shells/photon/Cargo.toml` (ADR-0008).
`src/`, `android/` (the Java host) and the toolkit's `LICENSE` (ISC) are copied; this file is
Photon's delta.

eb292cf does not compile against the `gpui` Photon pins (the fork at 233ef4e). The base stays there
anyway, because `gpui-ios` and `gpui-ui-kit` are vendored at the same `rev`; item 2 is the repair,
written against the pinned `gpui`, not taken from a later toolkit commit.

## Origin and licences

Part of this crate derives from `itsbalamurali/gpui-mobile`.

- **Commit:** `1d3ec2a1d14a63b74d1f4269340441d4eeada27a` (2026-04-15), the best match by file content.
- **Licence taken:** Apache-2.0. gpui-mobile's manifest offers
  `GPL-3.0-or-later OR AGPL-3.0-or-later OR Apache-2.0`; Photon uses these files under Apache-2.0.
- **Notices:** No NOTICE file or copyright line applies to the files used here. gpui-mobile's
  manifest names the author, Balamurali Pandranki.
- **Files that derive from it**, all changed since (in the toolkit, then as "Delta" lists):
  `src/{lib,momentum,platform_view}.rs` and
  `src/android/{dispatcher,display,jni,keyboard,mod,platform,platform_view,window}.rs`.
- **In the files:** Photon put one comment line at the top of each file that derives from it. Those lines
  are not part of the patch for upstream.
- **Files that do not:** the Java host under `android/`,
  `src/{accessibility,event_stages,lifecycle,packages}.rs` and `src/android/foreign_parent.rs`.

The licence files here:

| File | What it is | SHA-256 |
|---|---|---|
| `LICENSE` | ISC, the toolkit's file | `acacb8c452576ce69f408c9c00785b90133acb3b9859db7e605d89fb066bb2d9` |
| `LICENSE-APACHE` | The Apache License 2.0, from `https://www.apache.org/licenses/LICENSE-2.0.txt` | `cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30` |
| `LICENSE-APACHE-gpui-mobile` | `LICENSE-APACHE` of gpui-mobile, verbatim, from `https://raw.githubusercontent.com/itsbalamurali/gpui-mobile/1d3ec2a1d14a63b74d1f4269340441d4eeada27a/LICENSE-APACHE` | `ab07d6742de2a566c3d54ab9a2944161ab2c1cbe7f3f8b684cb7e8b0302e2b2d` |

`scripts/release/mobile_backend_licences.py` puts these texts into the APK and checks that they are there.

## Delta

1. **Manifest.** The workspace-inherited package fields and dependencies are written out with the
   toolkit workspace's versions and features. The sibling `gpui-foreign-parent` names the toolkit's
   git URL at the same `rev`, and the fork's crates (`gpui`, `gpui_wgpu`) the fork's URL with no
   `rev`, so all of them resolve to the locked crates and there is one `gpui`. The changelog and the
   workspace's lint table are not copied.
2. **Builds against the pinned `gpui`** (`src/android/{platform,window,display}.rs`). `on_quit`'s
   callback answers whether GPUI could shut down: one that could not (quit asked for inside an app
   update) stays pending, and the event loop asks again; it also runs outside the callback
   registry's borrow. `restart` takes arguments. `on_displays_changed`, `on_system_sleep`,
   `on_system_wake`, `prevent_idle_sleep` (refused), `visibility` (always visible),
   `on_visibility_change`, `on_display_changed` and `refresh_interval` (unknown) exist.
   `completed_frame` is gone. `RequestFrameOptions::signal_source` is `LocalSchedule`. The atlas key
   is taken by value. `MainThreadCallback::lock` returns `parking_lot`'s guard, which it always was.
3. **Queued tasks run without the platform's lock** (`AndroidPlatform::flush_main_thread_tasks`). It
   held the state mutex, which is not reentrant, while it ran every queued task, so a task that
   asked the platform for its window, clipboard or displays hung the app for good. Test:
   `a_flushed_task_may_ask_the_platform`.
4. **Text survives the background** (`AndroidWindow::{init_window, term_window}`). Every new surface
   got a new renderer with an empty sprite atlas, but GPUI's window keeps the atlas it was opened
   with and went on rasterising glyphs into that one: after the first return from the background no
   text was drawn. `term_window` now parks the renderer with its surface released, and
   `init_window` gives it the new surface with `WgpuRenderer::recover`, which keeps the atlas; the
   next frame renders every view again (`render_all`). A recovery that fails leaves the renderer
   parked and is tried again from the frame pump, after 100 ms and then ever more rarely up to 5 s
   (`event_stages::recovery_backoff`, tested); nothing is drawn meanwhile, and no other renderer
   takes its place.
5. **No busy polling before a timer** (`event_stages::frame_poll_timeout_with_interval`). The looper
   takes whole milliseconds and the glue truncates, so the last fraction before a delayed task was
   polled as zero, hundreds of times over. It is rounded up. Test:
   `poll_blocks_without_frame_or_delayed_work`.
6. **Accessibility bounds** (`GpuiActivity.java`). A node's screen bounds were offset by the input
   view's own position, which is below the status bar, while GPUI draws from the window's corner:
   every control was reported a status bar's height too low. The root view's position is used.
7. **`KeyboardType::Password`** (`src/lib.rs`, `src/android/jni.rs`): `TYPE_TEXT_VARIATION_PASSWORD`,
   so the input method neither suggests nor learns a password.
8. **The appearance at launch** (`apply_init_window`). The window started light whatever the system
   said, until the next configuration change.
9. **No platform views, no lookup** (`src/android/jni.rs`). Every pause and resume looked for
   `GpuiPlatformView`, a class the crate does not ship, and logged a Java exception. It is asked for
   only when a platform view is registered. `event_loop_poll_timeout` is compiled for tests only.
10. **URLs are logged as scheme and host** (`event_stages::url_for_log`, tested): a deep link, a
   dropped one (`src/packages.rs`) and `open_url` were logged whole, path and query included.

Not changed, and known: every motion event is a touch and every key is consumed, the volume keys
included (ADR-0008, A2); the safe area comes from the activity's content rectangle, which needs
Android 15's edge-to-edge opt-out (A3); Android 15 ships its system font as one variable file, of
which only the regular weight is drawn, so semibold body text looks regular; the system's emoji font
(COLR v1) is not drawn.

## Checking it

It is compiled by `scripts/build/photon-build.sh android`. Its unit tests in `src/android/` build
only for Android; `src/event_stages.rs` stands alone and its tests run anywhere:
`rustc --edition 2024 --test third_party/gpui_android/src/event_stages.rs -o /tmp/t && /tmp/t`.

## Upstream

Items 2 to 10 are meant for `pierreaubert/gpui-toolkit`, through the owner; nothing has been filed or
pushed there. The patch is the diff of this directory against `crates/gpui-android` at eb292cf,
minus the manifest (item 1).

## Dropping it

When the toolkit carries the delta, delete the `[patch]` entry and this directory, move the `rev`
to that commit (with the other vendored toolkit crates), and run the gates. Until then, moving the
`rev` means re-vendoring this crate from the new commit and re-applying the delta.
