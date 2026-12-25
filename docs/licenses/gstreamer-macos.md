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
closure: GStreamer (LGPL-2.0-or-later, LGPL-2.1-or-later, MIT), libnice-gstreamer
(LGPL-2.1-or-later or MPL-1.1), GLib/libintl (LGPL with formula-level gettext GPL components),
OpenSSL (Apache-2.0), GnuTLS and its dependencies (LGPL/GPL formula-level combinations), X11/XCB
(MIT), PCRE2 (BSD-3-Clause), ORC (BSD-2-Clause/BSD-3-Clause), Opus/SRTP/p11-kit
(BSD-3-Clause), and GMP/nettle/libidn2/libunistring/libtasn1 under their published dual or LGPL
terms. `libusrsctp` (the SCTP stack the `sctp` plugin links) comes from Homebrew's own `libusrsctp`
formula and retains its upstream BSD license, so it has its own package row.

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
installed package's license, notice and authors files into each assembled app, under
`ThirdPartyLicenses/runtime/`. Texts that a Homebrew package does not install, such as the LGPL-2.1
text for gettext's `libintl` (`gettext-libintl-COPYING.LIB`), come from
`packaging/licenses/gstreamer-macos/`, where `texts.tsv` names the source archive of each. It rejects
unknown files or package-version drift, a license file that only points to a file that is not there,
and texts made for another version. `check-macos-bundle-licences.sh` repeats these checks on the
built app.

The notices of the Rust crates inside `libgstrsrtp.dylib` are in
`THIRD-PARTY-NOTICES-gst-plugin-rtp.txt`, which also names the plugin's exact source; the MPL-2.0 text
is beside it. The file is committed, because it is made with cargo-about from the locked source. After
a GStreamer bump, update the `gst-plugin-rtp` row in `texts.tsv` and write it again:

```sh
scripts/release/third-party-notices.sh --gst-plugin-rtp-macos <gst-plugins-rs archive> \
    packaging/licenses/gstreamer-macos/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt
```

The bundle check compares it with the crates that the shipped library's own strings name. `scripts/release/package-macos.sh` fails before building unless an external approval
record identifies the reviewed GStreamer/libnice versions, exact runtime-manifest digest, reviewer,
date, and distribution regions. Because a GitHub Release is publicly downloadable without regional
enforcement, the record must explicitly approve `public_worldwide` distribution and include the
`worldwide` region.

## Modified LGPL binaries: the patched `applemedia` plugin

Photon can ship `libgstapplemedia.dylib` built from patched `gst-plugins-bad` sources instead of
Homebrew's. It is **opt-in** — `PHOTON_PATCHED_APPLEMEDIA=1` when staging, which `photon-macos-app.sh` sets
by default for dev bundles and `package-macos.sh` does not — and a bundle built without it contains the unmodified
bottle. Four patches, all in `third_party/patches/gst-plugins-bad/`:

| patch | what it fixes | upstream? |
|---|---|---|
| 0001 | `vtdec` never reads the HEVC SPS, holds a 16-frame reorder queue for every stream — 266.67 ms at 60 fps (accreleus/photon#116) | yes |
| 0002 | `vtdec` dereferences NULL when an AV1 stream has no `codec_data`, which every WebRTC AV1 stream lacks; builds the `av1C` record from the sequence header instead (accreleus/photon#125) | yes |
| 0003 | marks the build so the engine can tell it from a stock plugin at runtime | **no — local only** |
| 0004 | `vtdec` uses AV1's reference-frame count as its reorder depth, delaying every frame by 8 frame durations (133 ms at 60 fps) | yes |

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

`generate-gstreamer-sbom.sh` detects a staged plugin whose bytes differ from the bottle's — by
comparing hashes, not by trusting the staging flag — and records it in the SBOM as a
Photon-patched build with a pointer to the patch directory and the build script, so the shipped
manifest never describes a modified binary as Homebrew's.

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
