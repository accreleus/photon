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

The licences of what the app bundles are: GStreamer (LGPL-2.0-or-later, LGPL-2.1-or-later, MIT), libnice and
its GStreamer plugin (LGPL-2.1-or-later or MPL-1.1), GLib and gettext's libintl (LGPL-2.1-or-later), OpenSSL
(Apache-2.0), X11/XCB (MIT), PCRE2 (BSD-3-Clause with the PCRE2 exception), ORC (BSD-2-Clause/BSD-3-Clause), Opus and SRTP
(BSD-3-Clause). They are those of the Homebrew formulae, which a release compares with this table's, with
three exceptions. For gettext the formula gives the licence of the whole package, whose programs are under the GPL,
and the app has only `libintl`, which gettext puts under the LGPL (`ThirdPartyLicenses/runtime/gettext-COPYING`).
For GStreamer it leaves out the MPL-2.0 of the `rsrtp` plugin, and for PCRE2 the exception, which PCRE2's own
`LICENCE.md` names. `libusrsctp` (the SCTP stack the `sctp` plugin links)
comes from Homebrew's own `libusrsctp` formula and retains its upstream BSD license, so it has its own package
row.

**Nothing in the app is under the terms of the GPL.** Two libraries contain a parser that GNU Bison wrote:
`libintl` (`plural.c`, for plural forms) and `libgstreamer-1.0` (the grammar of pipeline descriptions). The
skeleton of such a parser names the GPL-3.0-or-later in its header, with this exception:

> As a special exception, you may create a larger work that contains part or all of the Bison parser skeleton and
> distribute that work under terms of your choice, so long as that work isn't itself a parser generator using the
> skeleton or a modified version thereof as a parser skeleton.

Neither library is a parser generator, so each stays under its own licence, the LGPL.

`libgstreamer-1.0` also has a scanner that Flex 2.6.4 wrote, for the same pipeline descriptions. By Flex's terms such a
scanner carries no conditions: "You are free to do whatever you please with scanners generated using flex; for them, you
are not even bound by the above copyright." Flex's text is in the app for completeness
(`ThirdPartyLicenses/runtime/gstreamer-flex-COPYING`).

Two of the Perl scripts that write assembler code for OpenSSL's `libcrypto` on Apple Silicon offer the GPL as a
choice. The app has neither under the GPL:

- `crypto/poly1305/asm/poly1305-armv9-sve2.pl` is under the Apache License 2.0. The notice of the part from CRYPTOGAMS
  has BSD terms and then says: "ALTERNATIVELY, provided that this notice is retained in full, this product may be
  distributed under the terms of the GNU General Public License (GPL), in which case the provisions of the GPL apply
  INSTEAD OF those given above." The app has the file under the Apache License 2.0, and that part under the BSD terms.
- `crypto/sha/asm/sha512-armv8.pl`, which writes the code for SHA-256 and SHA-512, is under the Apache License 2.0
  and adds: "Permission to use under GPLv2 terms is granted." The app has it under the Apache License 2.0.

In Photon's repository, `docs/licenses/gstreamer-macos-gpl-files.tsv` lists each file that names the GPL near its
beginning, in every source archive of the runtime, code or not: why the app has nothing of it or, for the few that it
has, under what terms they are. A release searches the archives again (`scripts/release/gpl_headers.py`) and stops at a
file that is not in the list.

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
4. run `check-macos-bundle-licences.sh`: every file and package in the SBOM must be under licences that the
   script knows, none of them the GPL; every native file in the app must be in the SBOM; a GStreamer plugin must be
   on the staging script's list or be `libgstnice.dylib`, and lie in `Contents/PlugIns/gstreamer`; each plugin must
   itself give the LGPL, MPL, BSD, MIT or Apache License as its licence; and libnice and libintl must be Photon's
   builds. The check does not look at which source files are in a library; the build scripts of those two do; and
5. complete codec-patent and legal review for the intended distribution regions.

`scripts/release/generate-gstreamer-sbom.sh` emits a file-level SPDX 2.3 manifest and copies every
installed package's license, notice and authors files into each assembled app, under
`ThirdPartyLicenses/runtime/`. Texts that a Homebrew package does not install, such as the LGPL-2.1
text for gettext's `libintl` (`gettext-COPYING.LIB`), come from
`packaging/licenses/gstreamer-macos/`, where `texts.tsv` names the source archive of each. It rejects
unknown files or package-version drift, a license file that only points to a file that is not there,
texts made for another version, and any file that is not the text `texts.tsv` has the SHA-256 of.
`check-macos-bundle-licences.sh` repeats these checks on the built app, by the versions in its SBOM.

The corresponding source of the bundled runtime is offered in the same place as the app: the
release attaches it beside the `.dmg`, as `Photon-<version>-macos-gstreamer-source.tar`. It has, for each
package from Homebrew, the formula that its bottle was built with, taken from the installed package and compared
with the release lock, and everything that this formula downloads; the source of the three packages whose code is
in a library; and for each library that Photon builds itself its source, its patches and its build script. The
Rust crates that cargo downloads, and Rust's standard library, which `libgstrsrtp.dylib` is built with,
are not in it. Their source is public:

- `THIRD-PARTY-NOTICES-gst-plugin-rtp.txt` names each crate with its version, and `Cargo.lock` in the
  gst-plugins-rs source pins it. The crates are on <https://crates.io>, except these two groups.
- `glib`, `glib-macros`, `glib-sys`, `gobject-sys`, `gio` and `gio-sys` come from
  <https://github.com/gtk-rs/gtk-rs-core>, commit `33d328cfce9cc79ce3475d242ba3ebf68cfe619a`.
- `gstreamer` and the crates whose names begin with `gstreamer-` come from
  <https://gitlab.freedesktop.org/gstreamer/gstreamer-rs>, commit
  `725dd161763ec4840377d3750adf78983703a563`. This commit and the one before are written by hand here and in both
  release workflows; after a GStreamer bump take them from the new `Cargo.lock`.
- The standard library is at `https://static.rust-lang.org/dist/rust-src-<version>.tar.xz`, with the version
  that the notices file names.

The notices of the Rust crates inside `libgstrsrtp.dylib` are in
`THIRD-PARTY-NOTICES-gst-plugin-rtp.txt`, which also names the plugin's exact source; the MPL-2.0 text
is beside it. The list of the crates is committed, because it is made with cargo-about from the locked
source. After a GStreamer bump, update the `gst-plugin-rtp` rows in `texts.tsv`, write it again, and put
the SHA-256 that the script prints in its row:

```sh
scripts/release/third-party-notices.sh --gst-plugin-rtp-macos <gst-plugins-rs archive> \
    packaging/licenses/gstreamer-macos/THIRD-PARTY-NOTICES-gst-plugin-rtp.txt
```

The plugin also contains the standard library of the Rust that Homebrew built it with. The library names
that compiler, and when the app is staged `scripts/release/runtime_notices.py` adds the notices for
exactly that one to the app's copy of the list. They come from the one record that every output uses
(`docs/licenses/rust-standard-library.md`); a compiler that the record does not have stops a release
build. The bundle check then compares the list with what the shipped library's own strings name, its
crates and its standard library, in the same way as for the Flatpak's plugin. The strings name only 28 of the
110 listed crates with a version, so the comparison does not notice when the list lacks a crate that leaves
no string. What protects there is that the library itself is pinned: when a release is staged, the installed
version must be the locked one, and the staged code must be that of the installed library.

`scripts/release/package-macos.sh` fails before building unless an external approval
record identifies the reviewed GStreamer/libnice versions, exact runtime-manifest digest, reviewer,
date, and distribution regions. Because a GitHub Release is publicly downloadable without regional
enforcement, the record must explicitly approve `public_worldwide` distribution and include the
`worldwide` region.

## Where the libraries look for modules and configuration

| Library | Variable | Place in `Photon.app/Contents` |
|---|---|---|
| GLib's `libgio` | `GIO_MODULE_DIR` | `PlugIns/gio-modules/` |
| OpenSSL's `libcrypto` | `OPENSSL_CONF` | `Resources/openssl.cnf` |

The app sets these variables itself, over a value from your shell, and removes `GIO_EXTRA_MODULES`. It has
nothing at these places, which means each library's defaults. A library that you build yourself and put into the
app looks in the same place, whatever folder is built into it.
`scripts/release/test_macos_runtime_paths.py <Photon.app>` tries this on copies of the app's libraries.

The translated messages of GLib, GStreamer and gettext are not in the app. The libraries look for them in the
folder that they were built with. They are data, and no variable changes that folder.

## Source files checked

Many source files carry a notice that no licence file of their package has. Two readers looked for them,
independently, in the locked source archives on 2026-12-25. What they found is in
`<package>-SOURCE-NOTICES.txt` (`packaging/licenses/gstreamer-macos/`), with what the Flatpak's record
(`docs/licenses/gstreamer-linux.md`) has for files that both bundle. The rule:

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
| gettext | 1.0 | 176, all that the compiler read | nothing further: libintl only. Its files are under the LGPL; `plural.c` and `plural.h` have the skeleton of Bison, with its exception |
| libx11 | 1.8.14 | 499 | `COPYING` has most; Tektronix, Silicon Graphics, FUJITSU, Sony, Fuji Xerox, TOSHIBA, Wyse, and variants of The Open Group's |
| libxcb | 1.17.0 | 12 | holder lines with other years; Golani |
| libxau | 1.0.12 | 9 | one holder line of The Open Group |
| libxdmcp | 1.1.5 | 11 | `Xdmcp.h` (Network Computing Devices), `Wraphelp.c` (DES code by eay, with terms of its own) |
| pcre2 | 10.50 | 79 | holder lines with other years; sljit in a file of its own |
| orc | 0.4.44 | 110 | holder lines with other years; MIPS Technologies; the code for RISC-V (Samsung Electronics) and LoongArch (Loongson Technology), which is built for every processor |
| opus | 1.6.1 | 231 | holders that `COPYING` does not name: Borgerding (KISS FFT), de Castro Lopo, Arm, Parrot, Vidyo, Octasic, Google and others |
| srtp | 2.8.3 | 47 | Dolby, and other years of Cisco. The mbedtls and NSS variants are not compiled |
| libusrsctp | 0.9.5.0 | 61 | Cisco, Stewart, Tüxen, Rüngeler, Penoff, Kamal, Seggelmann, Singh, UC Regents, FreeBSD Foundation, Watson, WIDE Project, Intel. The ACE/TAO notice is Windows code |

The Rust plugin `libgstrsrtp.dylib` has its own list, described above.

After a version bump, look at the changed source files again before the new texts go in.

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
   `third_party/build/`. The source archive of a release has the source, the patches and the script in
   `photon-applemedia/`, from where the script runs:
   `photon-applemedia/scripts/build/build-gstreamer-patched-macos.sh`.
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

## Packages whose code is in a library

Three packages are no libraries of their own in the app, but their code comes into one when Homebrew builds it:

| Package | Version | Library | How it comes in | How the version is known |
|---|---|---|---|---|
| xtrans | 1.6.0 | `libX11.6.dylib` | `src/xlibi18n/xim_trans.c` includes its `transport.c`, which includes the others | Homebrew has had 1.6.0 since 2025-03-09, and built this libX11 on 2026-10-17. The library has the code (`__XimXTransConnect` and others) and does not show the version |
| xorgproto | 2026.1 | `libX11.6.dylib` | `src/util/makekeys` makes the table of key names from `keysymdef.h`, `XF86keysym.h`, `Sunkeysym.h`, `DECkeysym.h` and `HPkeysym.h` | the record of the libX11 bottle in Homebrew's registry names it, and the library has key names that 2025.1 lacks, such as `XF86ContextualInsert` |
| xcb-proto | 1.17.0 | `libxcb.1.dylib` | `src/c_client.py` makes `xproto.c`, `bigreq.c` and `xc_misc.c` from its XML files | libxcb 1.17.0 asks for 1.17.0 at least, which is the newest |

No bottle records xtrans or xcb-proto. The packages are in the release lock under `built_in`, in the SBOM, and with
their notices in `ThirdPartyLicenses/runtime/`: The Open Group, Digital, Hewlett-Packard, NCR, Oracle, The XFree86
Project, Apollo, and Massey, Sharp, Triplett and Torni, all under permissive licences. The second text in
`HPkeysym.h`, counted as HPND in the lock and the SBOM, is that licence with a second disclaimer.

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

The recipes are pinned in `gstreamer-macos-release-lock.json` under `rebuilt_libraries`. Source and script are in
the source archive of a release, in `photon-libnice/` and `photon-libintl/`, from where the scripts run. The SBOM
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
