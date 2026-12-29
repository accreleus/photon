# Photon macOS GStreamer redistribution record

Photon's original source remains MIT licensed. The macOS GStreamer candidate dynamically links
the following pinned native media stack and ships it as replaceable files under
`Photon.app/Contents/Frameworks`, `PlugIns/gstreamer`, and `Helpers`:

- GStreamer 1.28.10 and its plugin scanner;
- libnice 0.1.24 and the matching GStreamer plugin;
- `webrtc`, `dtls`, `srtp`, `sctp`, `rtpmanager`, `rtp`, `coreelements`,
  `typefindfunctions`, `videoparsersbad`, `rsrtp`, `applemedia`, `app`, `opus`, `audioconvert`,
  `audioresample`, and `osxaudio` plugins.

The build recursively includes only the dynamic libraries referenced by that curated plugin set.
It rejects unpinned GStreamer/libnice versions and rewrites all non-system load commands to
bundle-relative `@rpath` locations. `scripts/build/stage-gstreamer-macos.sh` is the executable manifest;
the signed app must pass a scan proving that no Homebrew/other non-system absolute dependency
remains.

## Licensing and release obligations

The Homebrew formula metadata for the pinned build reports these license families in the runtime
closure: GStreamer (LGPL-2.0-or-later, LGPL-2.1-or-later, MIT), libnice and its GStreamer plugin
(LGPL-2.1-or-later or MPL-1.1), GLib/libintl (LGPL with formula-level gettext GPL components),
OpenSSL (Apache-2.0), X11/XCB (MIT), PCRE2 (BSD-3-Clause), ORC (BSD-2-Clause/BSD-3-Clause) and
Opus/SRTP (BSD-3-Clause). `libusrsctp` (the SCTP stack the `sctp` plugin links) comes from Homebrew's own `libusrsctp`
formula and retains its upstream BSD license, so it has its own package row.

`libnice.10.dylib` and `libintl.8.dylib` are Photon's own builds, from unchanged source. See "Two libraries
built from source" below.

The `rsrtp` plugin (gst-plugins-rs `gst-plugin-rtp` 0.15.4) is staged for one reason: its
`rtpav1depay` is the only AV1 RTP depayloader GStreamer ships, and it is the twin of the
`rtpav1pay` Quasar's encoder uses. It is built and installed by the same pinned `gstreamer`
formula, so it is not a separate package row; it is **MPL-2.0**, which is why the GStreamer row's
SPDX expression now carries `AND MPL-2.0`. MPL-2.0 is file-level copyleft and is satisfied by
shipping the plugin as a replaceable dynamic library alongside its source offer, which the
staging layout already does for every plugin — but the release job must supply the
gst-plugins-rs corresponding source specifically, not only the core GStreamer tarball.

Before a public binary release, the release job must:

1. emit an SBOM containing every file in the staged runtime closure and its source package/version;
2. include the complete corresponding copyright and license texts, not only this summary;
3. provide the LGPL notices, relinking/replacement instructions, and corresponding-source offer
   required by the exact distribution method;
4. confirm that no GPL-only component from a broad Homebrew formula was copied merely because the
   formula advertises it; and
5. complete codec-patent and legal review for the intended distribution regions.

`scripts/release/generate-gstreamer-sbom.sh` now emits a file-level SPDX 2.3 manifest and copies every
installed package's complete license files into each assembled app. It rejects unknown files or
package-version drift. `scripts/release/package-macos.sh` fails before building unless an external approval
record identifies the reviewed GStreamer/libnice versions, exact runtime-manifest digest, reviewer,
date, and distribution regions. Because a GitHub Release is publicly downloadable without regional
enforcement, the record must explicitly approve `public_worldwide` distribution and include the
`worldwide` region.

## OpenSSL's configuration

OpenSSL reads `Photon.app/Contents/Resources/openssl.cnf` and no other configuration: the app sets
`OPENSSL_CONF` to that place itself, over a value from your shell. The app has no file there, which means
OpenSSL's defaults. To use your own, put it there and sign the app again. An OpenSSL that you build yourself and
put into the app reads the same file, whatever folder is built into it.

## Modified LGPL binaries: the patched `applemedia` plugin

Photon ships `libgstapplemedia.dylib` built from patched `gst-plugins-bad` sources instead of
Homebrew's. **That plugin is modified:** Photon changed `sys/applemedia/vtdec.c` and
`sys/applemedia/vtdec.h` on 2026-09-03, with the patches below, and both files say so.
`photon-macos-app.sh` stages it by default, and `package-macos.sh` makes no release without
it. A local bundle built with `PHOTON_PATCHED_APPLEMEDIA=0` contains the unmodified bottle.
Five patches, all in `third_party/patches/gst-plugins-bad/`:

| patch | what it fixes | upstream? |
|---|---|---|
| 0001 | `vtdec` never reads the HEVC SPS, holds a 16-frame reorder queue for every stream — 266.67 ms at 60 fps (accreleus/photon#116) | yes |
| 0002 | `vtdec` dereferences NULL when an AV1 stream has no `codec_data`, which every WebRTC AV1 stream lacks; builds the `av1C` record from the sequence header instead (accreleus/photon#125) | yes |
| 0003 | marks the build so the engine can tell it from a stock plugin at runtime | **no — local only** |
| 0004 | `vtdec` uses AV1's reference-frame count as its reorder depth, delaying every frame by 8 frame durations (133 ms at 60 fps) | yes |
| 0005 | says in the header of `vtdec.c` and `vtdec.h` that Photon modified them on 2026-09-03; the compiled plugin stays the same | **no — local only** |

0003 exists because "which applemedia am I loaded against" is not otherwise answerable — file
name, plugin version and element API are identical — and the engine has to know: it is what lets
the AV1 crash guard stand down and the capability report advertise AV1 at all. It is deliberately
excluded from the series prepared for upstream submission (`docs/upstream/`).

`gst-plugins-bad` is LGPL-2.1-or-later, and shipping a modified build brings obligations the stock
one does not. All three are satisfied in-tree and must stay that way:

1. **The modification is published.** `third_party/patches/gst-plugins-bad/` holds every patch, in
   upstream `git format-patch` shape, with the reasoning in the commit message.
2. **The means to rebuild it is published.** `scripts/build/build-gstreamer-patched-macos.sh` fetches the
   pinned upstream tarball (SHA-256 verified), applies the patches (SHA-256 verified), and builds
   the one plugin with meson. It installs nothing and touches nothing outside
   `third_party/build/`.
3. **The means to relink it is published.** The plugin is a standalone `.dylib` loaded from
   `Contents/PlugIns/gstreamer`, so replacing it requires no relinking of Photon itself. It does
   require one rewrite, because a freshly built plugin and a staged one resolve their
   dependencies differently:

   - `build-gstreamer-patched-macos.sh` leaves the plugin pointing at Homebrew by absolute path
     (`/opt/homebrew/opt/gstreamer/lib/libgstcodecparsers-1.0.0.dylib` and friends), which is
     what makes it usable in place via `GST_PLUGIN_PATH`.
   - `stage-gstreamer-macos.sh` then rewrites every non-system dependency to `@rpath/<name>` and
     adds `@loader_path/../../Frameworks`, so the staged copy resolves against the bundle's own
     `Contents/Frameworks` and the app runs on a Mac with no Homebrew at all.

   A recipient substituting their own build must do the same rewrite. For each non-system entry
   in `otool -L`:

   ```sh
   install_name_tool -change /opt/homebrew/opt/gstreamer/lib/libgstvideo-1.0.0.dylib \
       @rpath/libgstvideo-1.0.0.dylib \
       Photon.app/Contents/PlugIns/gstreamer/libgstapplemedia.dylib
   # ... once per dependency, then:
   install_name_tool -id @rpath/libgstapplemedia.dylib \
       Photon.app/Contents/PlugIns/gstreamer/libgstapplemedia.dylib
   install_name_tool -add_rpath @loader_path/../../Frameworks \
       Photon.app/Contents/PlugIns/gstreamer/libgstapplemedia.dylib
   codesign --force --sign - Photon.app/Contents/PlugIns/gstreamer/libgstapplemedia.dylib
   ```

   Re-signing is required because `install_name_tool` invalidates the existing signature. The
   simplest supported route is to run `PHOTON_PATCHED_APPLEMEDIA=1 scripts/build/stage-gstreamer-macos.sh
   <Photon.app>` after building, which performs all of the above; the commands are spelled out
   here so the obligation does not depend on our scripts remaining available.

The recipe is pinned in `gstreamer-macos-release-lock.json` under `patched_plugins`: the source
tarball URL and hash, and each patch's path and hash. The *resulting* dylib's hash is deliberately
not pinned — the linker records paths and timestamps, so the build is not reproducible byte for
byte, and pinning an artifact hash would fail the next rebuild for no security benefit.

`generate-gstreamer-sbom.sh` compares the code of each staged plugin with the bottle's
(`mach_o_same_code.py`), without trusting the staging flag. It cannot compare the whole files, because
staging rewrites the load commands of every plugin. An `applemedia` with other code is recorded in the
SBOM as a Photon-patched build with a pointer to the patch directory and the build script, so the
shipped manifest never describes a modified binary as Homebrew's. Any other plugin with other code
stops the build, because Photon patches no other.

## Two libraries built from source: libnice and libintl

Photon builds these two itself, from the unchanged source archives in the table, instead of taking Homebrew's:

| Library | Source | What the build does otherwise than Homebrew's | Script |
|---|---|---|---|
| `libnice.10.dylib` | libnice 0.1.24 | OpenSSL as the crypto library, by libnice's own option `-Dcrypto-library=openssl`; Homebrew's has GnuTLS | `scripts/build/build-libnice-macos.sh` |
| `libintl.8.dylib` | gettext 1.0 | macOS's `<alloca.h>` instead of the one that gettext makes from gnulib's `alloca.in.h`, whose header names the GPL alone (`gl_cv_rpl_alloca=no` for `configure`) | `scripts/build/build-libintl-macos.sh` |

Each script checks the SHA-256 of the source, builds only the library, with the optimisation level and the
deployment target of Homebrew's, and compares the two: the same install name, versions and exported symbols, and
the same linked libraries but for OpenSSL in the place of GnuTLS. It installs nothing.

Each script also leaves a list of every file that the compiler read, `compiled-files.tsv` beside the library:
source files, headers of other packages and of macOS, each with its SHA-256 and the GNU licence that its header
names. The list comes from the compiler, and the script names the files that say
nothing on a licence. A file under the GPL stops the build. One exception is made by name: `plural.c` and
`plural.h` of libintl, and only if their header has the words of Bison's exception.

The recipes are pinned in `gstreamer-macos-release-lock.json` under `rebuilt_libraries`. The SBOM
calls each library Photon's build, after comparing its code with what the script made.

To use another build, replace the file in `Contents/Frameworks`: its own name and the libraries it is linked with
must be `@rpath/<name>`, as in the commands above, and the file must be signed again.

## Release lock and approval

`gstreamer-macos-release-lock.json` pins the Apple Silicon runner family, exact Xcode version/build,
Homebrew/core commit, and top-level bottle digests. The release job disables Homebrew API installs
and updates, checks out that exact formula commit, and verifies the installed revisions and bottle
definitions before any signing credential is imported. The runtime manifest then verifies the
versions and source digests of the entire staged transitive closure before codesigning.

The release environment must store that approved JSON record as the
`GSTREAMER_COMPLIANCE_APPROVAL_JSON` secret. The committed
`gstreamer-macos-compliance-approval.example.json` is deliberately pending and is only a schema
example; changing it cannot authorize a release. Approval must be issued externally after the
obligations above are satisfied, and its `release_lock_sha256` must match the committed release
lock.
