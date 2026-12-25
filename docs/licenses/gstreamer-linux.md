# Photon Linux GStreamer redistribution record

Photon's original source is MIT licensed. The Flatpak (`packaging/flatpak/`) builds the following from
unmodified upstream sources and ships them as replaceable shared libraries under `/app/lib` and
`/app/lib/gstreamer-1.0`. `gstreamer-linux-runtime.tsv` has the source of each, upstream's release archive
with its SHA-256; the Flatpak manifest pins the same ones. gst-plugin-rtp has no such archive, so it is
a git tag with its commit.

- **GStreamer 1.28.10** (LGPL): the core, base, good and bad libraries, `gst-plugin-scanner`,
  `gst-inspect-1.0`, and the plugins `coreelements`, `app`, `audioconvert`, `audioresample`, `opus`,
  `videoconvertscale`, `videotestsrc`, `pulseaudio`, `rtp`, `rtpmanager`, `dtls`, `sctp`, `srtp`,
  `svtav1`, `va`, `videoparsersbad` and `webrtc`. The `sctp` plugin contains GStreamer's copy of usrsctp
  (BSD-3-Clause).
- **libnice 0.1.24** (LGPL-2.1-or-later or MPL-1.1) and its GStreamer plugin, `nice`.
- **gst-plugin-rtp 0.15.4** (MPL-2.0), the `rsrtp` plugin, for its AV1 RTP depayloader. It is Rust, so its
  library contains the crates it depends on.

No plugin that needs a GPL library is enabled, and `gst-plugins-ugly` is not built. Everything below
these libraries (GLib, libva, libpulse, OpenSSL, libsrtp2, Opus, SVT-AV1 and the rest) comes from the
freedesktop runtime, which Photon does not redistribute.

## What the package carries

Under `/app/share/licenses/com.accreleus.Photon`:

- `gstreamer/`: the licence files of everything above, and `SOURCE-NOTICES.txt`, below;
- `THIRD-PARTY-NOTICES-gst-plugin-rtp.txt`: the notices of the crates in the `rsrtp` plugin, and of the
  Rust standard library in the app and the plugin;
- this file and `gstreamer-linux-runtime.tsv`.

## Notices that stand only in source files

Many source files are under a licence that only the file itself states: BSD in the `dtls` and `sctp`
plugins, KISS FFT, the VP8 and VP9 code, `gsth264decoder.c`, `gsturi.c`, `gstcpuid.c` and libnice's
`pseudotcp.c`, MIT in the `srtp` plugin and the RTSP and SDP libraries, and a few others.
`gstreamer/SOURCE-NOTICES.txt` (here: `packaging/licenses/gstreamer-linux/`) has the notice of each, with
the files it is from. The rule:

- Code that is compiled into a library or plugin of the package counts, and every header it includes. The
  build log says which that is; a header may be one too many.
- Files under the package's own LGPL or MPL-1.1 are not listed: the licence files and the source cover
  them.
- Code that was copied without any comment is not found this way. Where a comment only says what the code
  was taken from, the script has a list with the project's own text: the Opus channel map in
  `gstopuscommon.c` (BSD-2-Clause) and the formats in `gstvajpegdec.c` (Intel Media SDK, MIT).
- `gst/videoparsers/dirac_parse.c` and `dirac_parse.h` have no header. David Schleef added them on
  2010-10-09 in the commit "videoparsers: Add dirac parser", together with `gstdiracparse.c`, which carries
  the same author's copyright and the LGPL header, so the package's licence covers them.
- Of the files that the script counts, 26 more have no header, and the package's licence covers those too: 15
  `.orc` files, the grammar and the two lexers (`grammar.y.in`, `parse.l`, `goomsl_lex.l`), and eight small
  headers.

`scripts/release/gstreamer_linux_notices.py` writes the file from the source archives and a build log, and
the hosted Flatpak build (`photon-portable.yml`) compares it with both. After a version bump:

```sh
packaging/flatpak/photon-flatpak.sh sources <dir>
packaging/flatpak/photon-flatpak.sh build 2>&1 | tee <log>
scripts/release/gstreamer_linux_notices.py write <dir> <log>
```

The licences of KISS FFT, xsimd (`gstcpuid.c`), Opus and the Media SDK are not in GStreamer's archives. Their
texts are beside the file, from the projects themselves at the places it names.

## The Rust standard library in the app and the `rsrtp` plugin

**Before any Linux release**, first look at the Rust version that Flathub has now, in
`org.freedesktop.Sdk.Extension.rust-stable.json` on the branch `branch/26.08` of
<https://github.com/flathub/org.freedesktop.Sdk.Extension.rust-stable>. If it is not the one below, do the
steps below before the release.

The compiler links its standard library, and the crates inside that, into the app and the plugin. Their
notices are in `packaging/licenses/gstreamer-linux/RUST-STD-NOTICES.txt`, for one compiler: the one of the
freedesktop SDK's rust-stable extension that builds both, Rust 1.100.1. The plugin's strings name the
compiler's commit, and `check-flatpak-runtime.sh` fails a build whose plugin names another one, or a crate
that the notices do not have. The extension moves with Flathub, so that will happen. Then:

1. take the version and the commit from the message (`git ls-remote` of rust-lang/rust has its tag);
2. compare each text with the one at the place its "Notice from" line names, at the new commit, and the
   crates with `library/Cargo.lock` there: those that `std` has for x86_64 Linux;
3. look for new holders in the changed files of `library/`.

## Corresponding source, and using your own build

The alpha release attaches `Photon-<version>-linux-gstreamer-source.tar`: the sources in the
table, the manifest that builds them, and this record. None of the sources is modified.

To run Photon with your own build of any of these libraries, change its module in
`packaging/flatpak/com.accreleus.Photon.yml` and run `packaging/flatpak/photon-flatpak.sh build` and
`install`. The app links them dynamically, so an ABI-compatible build needs no change to Photon.

`scripts/release/check-flatpak-runtime.sh` checks that the manifest and the table name the same sources and
that no command of the modules built from them changes them, and, given a build, that it holds exactly the
libraries, plugins, programs and licence texts recorded. It does not check the commands of Photon's own
module, the one whose only source is this repository. With `--same-as-macos` it checks that the macOS
release lock names the same GStreamer and libnice versions. There is no SBOM for the Linux package.
