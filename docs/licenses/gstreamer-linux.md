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

- `gstreamer/`: the upstream licence texts of everything above;
- `THIRD-PARTY-NOTICES-gst-plugin-rtp.txt`: the notices of the crates in the `rsrtp` plugin;
- this file and `gstreamer-linux-runtime.tsv`.

## Corresponding source, and using your own build

The alpha release attaches `Photon-<version>-linux-gstreamer-source.tar`: the sources in the
table, the manifest that builds them, and this record. None of the sources is modified.

To run Photon with your own build of any of these libraries, change its module in
`packaging/flatpak/com.accreleus.Photon.yml` and run `packaging/flatpak/photon-flatpak.sh build` and
`install`. The app links them dynamically, so an ABI-compatible build needs no change to Photon.

`scripts/release/check-flatpak-runtime.sh` checks that the manifest and the table name the same sources
and, given a build, that it holds exactly the plugins and licence texts listed here. With
`--same-as-macos` it checks that the macOS release lock names the same GStreamer and libnice versions. There is no SBOM for
the Linux package.
