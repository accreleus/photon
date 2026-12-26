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
(BSD-3-Clause), GMP/nettle/libunistring/libtasn1 under their published dual or LGPL terms, and
libidn2 as below. `libusrsctp` (the SCTP stack the `sctp` plugin links) comes from Homebrew's own `libusrsctp`
formula and retains its upstream BSD license, so it has its own package row.

**`libidn2.0.dylib` is modified:** Photon changed libidn2 2.3.8 on 2026-12-26 and builds it without
`gl/progname.c` and `gl/progname.h`. Those two files are under GPL-3.0-or-later only and serve libidn2's
command-line tool, which the app does not have.
The files with a GNU licence that the library is compiled from are under GPL-2.0-or-later or
LGPL-3.0-or-later, at the recipient's choice, or under the LGPL. See "libidn2, built from source" below.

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
4. run `check-macos-bundle-licences.sh`: a library from a package whose license expression has a GPL term
   must have one of the names allowed for that package, and a file in `Contents/PlugIns/gstreamer` must be a
   plugin of the staging script's list or `libgstnice.dylib`. The check does not look at which source files
   are in a library, except that libidn2 must not have the symbols of
   `gl/progname.c`; and
5. complete codec-patent and legal review for the intended distribution regions.

`scripts/release/generate-gstreamer-sbom.sh` now emits a file-level SPDX 2.3 manifest and copies every
installed package's license, notice and authors files into each assembled app, under
`ThirdPartyLicenses/runtime/`. Texts that a Homebrew package does not install, such as the LGPL-2.1
text for gettext's `libintl` (`gettext-libintl-COPYING.LIB`), come from
`packaging/licenses/gstreamer-macos/`, where `texts.tsv` names the source archive of each. It rejects
unknown files or package-version drift, a license file that only points to a file that is not there,
texts made for another version, and any file that is not the text `texts.tsv` has the SHA-256 of.
`check-macos-bundle-licences.sh` repeats these checks on the built app.

The corresponding source of the bundled runtime is offered in the same place as the app: the
alpha release attaches it beside the `.dmg`, as `Photon-<version>-macos-gstreamer-source.tar`. The
Rust crates that cargo downloads, and Rust's standard library, which `libgstrsrtp.dylib` is built with,
are not in it. Their source is public:

- `THIRD-PARTY-NOTICES-gst-plugin-rtp.txt` names each crate with its version, and `Cargo.lock` in the
  gst-plugins-rs source pins it. The crates are on <https://crates.io>, except these two groups.
- `glib`, `glib-macros`, `glib-sys`, `gobject-sys`, `gio` and `gio-sys` come from
  <https://github.com/gtk-rs/gtk-rs-core>, commit `33d328cfce9cc79ce3475d242ba3ebf68cfe619a`.
- `gstreamer` and the crates whose names begin with `gstreamer-` come from
  <https://gitlab.freedesktop.org/gstreamer/gstreamer-rs>, commit
  `725dd161763ec4840377d3750adf78983703a563`.
- The standard library is that of Rust 1.100.1: <https://static.rust-lang.org/dist/rust-src-1.100.1.tar.xz>.

The notices of the Rust crates inside `libgstrsrtp.dylib` are in
`THIRD-PARTY-NOTICES-gst-plugin-rtp.txt`, which also names the plugin's exact source; the MPL-2.0 text
is beside it. The file is committed, because it is made with cargo-about from the locked source. After
a GStreamer bump, update the `gst-plugin-rtp` rows in `texts.tsv`, write it again, and put the SHA-256
that the script prints in its row:

```sh
scripts/release/third-party-notices.sh --gst-plugin-rtp-macos <gst-plugins-rs archive> \
    packaging/licenses/gstreamer-macos/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt
```

The bundle check compares it with the crates that the shipped library's own strings name. `scripts/release/package-macos.sh` fails before building unless an external approval
record identifies the reviewed GStreamer/libnice versions, exact runtime-manifest digest, reviewer,
date, and distribution regions. Because a GitHub Release is publicly downloadable without regional
enforcement, the record must explicitly approve `public_worldwide` distribution and include the
`worldwide` region.

## Source files checked

Many source files carry a notice that no licence file of their package has. Two readers looked for them,
independently, in the locked source archives on 2026-12-25, and what they found is in
`<package>-SOURCE-NOTICES.txt` (`packaging/licenses/gstreamer-macos/`). The rule:

- Code that is compiled into a library or plugin the app bundles counts. Tests, tools, documentation and
  build scripts do not. A file is left out only when it is certain that it is not in the library, by its
  build files or by the symbols of the bottle.
- Holder lines of files under the package's own LGPL or GPL are not listed one by one, on purpose: the
  licence text, the `AUTHORS` file and the source offer cover them.
- Code that was copied without any comment is not found this way.

| Package | Version | Files compared | Found only in source files |
|---|---|---|---|
| gstreamer | 1.28.10 | 1197 | `gstcpuid.c` (Segovia; Mabille and others of xsimd), `gsturi.c` (UC Regents), `dbesi0.c` (Ooura), `dboolhuff` in the rtp plugin (Google), `dboolhuff`, `vp8utils.c` and `gstvp8rangedecoder.c` in libgstcodecparsers (WebM Project), the channel map in the opus plugin (Xiph.Org), MIT headers in the srtp and osxaudio plugins and libgstsdp, `drm_fourcc.h` (Intel); dtls, sctp and `vp9utils` in files of their own. `ext/sctp/usrsctp` is not compiled |
| libnice | 0.1.24 | 84 | `pseudotcp.c` (Google), `stuncrc32.c` (Brown) |
| libnice-gstreamer | 0.1.24 | with libnice | nothing further: built from `gst/` of the libnice archive, only LGPL or MPL headers |
| glib | 2.90.3 | 824 | `gio/kqueue` (Matveev), `gutils.c` (Red Hat), `gbsearcharray.h` (Janik), `gchecksum.c` (Plumb, Kuchling), `gdatetime.c` (Tondering), `valgrind.h` (Seward), c-utf8, and notes on GNU libc and gettext code |
| openssl@4 | 4.1.1 | 1458 | `LPdir_unix.c` and `o_dir.h` (Levitte), `seed.c` (KISA), `v3_pci.c` (KTH), `siphash.c`, `camellia.c` (NTT), `poly1305-armv9-sve2.pl` and others; the other holders under its Apache-2.0, as lines |
| gnutls | 3.8.14 | 572 | arm64 assembly (Polyakov; OpenSSL Project), GOST code (Eremin-Solenikov, Kravchenko), `randomart.c` (Friedl, von Gernler), `crau.h`, the zlib wrapper (Gailly, Adler), public-domain notes. Not compiled: `tpm2`, the brotli and zstd wrappers, x86 |
| gettext | 1.0 | 109 | nothing further: libintl only, all LGPL |
| libx11 | 1.8.14 | 499 | `COPYING` has most; Tektronix, Silicon Graphics, FUJITSU, Sony, Fuji Xerox, TOSHIBA, Wyse, and variants of The Open Group's |
| libxcb | 1.17.0 | 12 | holder lines with other years; Golani |
| libxau | 1.0.12 | 9 | one holder line of The Open Group |
| libxdmcp | 1.1.5 | 11 | `Xdmcp.h` (Network Computing Devices), `Wraphelp.c` (DES code by eay, with terms of its own) |
| pcre2 | 10.50 | 79 | holder lines with other years; sljit in a file of its own |
| orc | 0.4.44 | 110 | holder lines with other years; MIPS Technologies; the code for RISC-V (Samsung Electronics) and LoongArch (Loongson Technology), which is built for every processor |
| opus | 1.6.1 | 231 | holders that `COPYING` does not name: Borgerding (KISS FFT), de Castro Lopo, Arm, Parrot, Vidyo, Octasic, Google and others |
| srtp | 2.8.3 | 47 | Dolby, and other years of Cisco. The mbedtls and NSS variants are not compiled |
| libusrsctp | 0.9.5.0 | 61 | Cisco, Stewart, Tüxen, Rüngeler, Penoff, Kamal, Seggelmann, Singh, UC Regents, FreeBSD Foundation, Watson, WIDE Project, Intel. The ACE/TAO notice is Windows code |
| p11-kit | 0.26.6 | 97 | holders that `COPYING` does not name: Red Hat, Collabora, Walter, Amazon; `compat.c` (UC Regents, Barcroft), `hash.c` (ISC), `pkcs11.h` (g10 Code, Jellinghaus) |
| gmp | 6.3.0 | 122 | one holder line without licence words; otherwise all LGPL or GPL |
| nettle | 4.0 | 493 | GOST code (Kravchenko, Eremin-Solenikov), `poly1305-internal.c` (floodyberry), `blowfish-bcrypt.c` (Solar Designer), DES (How), Serpent, public-domain notes |
| libidn2 | 2.3.8 | 71 | `punycode.c` (Costello); otherwise all LGPL, or LGPL or GPL. `gl/progname.c` is not compiled |
| libunistring | 1.5 | 625 | nothing further: all LGPL or GPL |
| libtasn1 | 4.21.0 | 20 | nothing further: all LGPL or GPL |

The Rust plugin `libgstrsrtp.dylib` has its own list, of crates. It includes the standard library of the
Rust that Homebrew built the plugin with, and the crates inside that library.

After a version bump, look at the changed source files again before the new texts go in.

## Modified LGPL binaries: the patched `applemedia` plugin

Photon can ship `libgstapplemedia.dylib` built from patched `gst-plugins-bad` sources instead of
Homebrew's. **That plugin is modified:** Photon changed `sys/applemedia/vtdec.c` and
`sys/applemedia/vtdec.h` on 2026-09-03, with the patches below, and both files say so. It is **opt-in** — `PHOTON_PATCHED_APPLEMEDIA=1` when staging, which `photon-macos-app.sh` sets
by default for dev bundles and `package-macos.sh` does not — and a bundle built without it contains the unmodified
bottle. Five patches, all in `third_party/patches/gst-plugins-bad/`:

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

`gst-plugins-bad` is LGPL-2.1-or-later. This is published with the modified build:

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

`generate-gstreamer-sbom.sh` detects that the staged `libgstapplemedia.dylib` is not the bottle's — by
comparing its code and data, not by trusting the staging flag — and records it in the SBOM as a
Photon-patched build with a pointer to the patch directory and the build script, so the shipped
manifest never describes a modified binary as Homebrew's. Every other plugin must be the bottle's, apart
from the load commands and the signature that staging rewrites, and the SBOM calls it Homebrew's.

## Modified library: libidn2, built from source

- **Source:** <https://ftpmirror.gnu.org/gnu/libidn/libidn2-2.3.8.tar.gz>, SHA-256
  `f557911bf6171621e1f72ff35f5b1825bb35b52ed45325dcdee931e5d3c0787a`.
- **Change:** `third_party/patches/libidn2/0001-gl-leave-progname-out-of-the-library.patch` takes
  `gl/progname.c` and `gl/progname.h` off the list of sources, in `gl/Makefile.am` and `gl/Makefile.in`. Both
  say at their top that Photon modified them on 2026-12-26. The build script then deletes `gl/progname.c` and
  `gl/progname.h` from the source tree. No other file is changed or deleted.
- **Build:** `scripts/build/build-libidn2-macos.sh` checks both SHA-256 values, builds only the library, with
  the options and the deployment target of Homebrew's, and compares the interface of the two. It installs
  nothing.

The recipe is pinned in `gstreamer-macos-release-lock.json` under `rebuilt_libraries`. The source, the patch
and the script are in the source archive of a release, in `photon-libidn2/`, from where the script runs:
`photon-libidn2/scripts/build/build-libidn2-macos.sh`. The SBOM calls the library
Photon-patched, after comparing its code with what the script made.

To use another build, replace `Contents/Frameworks/libidn2.0.dylib`: its own name and the libraries it is
linked with must be `@rpath/<name>`, as in the commands above, and the file must be signed again.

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
