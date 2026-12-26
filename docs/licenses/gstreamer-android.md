# Photon Android GStreamer redistribution record

No APK with GStreamer may be given out before `scripts/release/check-android-apk.py` has passed on that exact file.

Photon's own source is MIT licensed. On Android its media engine uses GStreamer and what GStreamer needs, all of
it in one shared library, `libgstreamer_android.so`, that holds nothing of Photon but the few lines, generated, that register the plugins. Photon's library,
`libphoton_android.so`, loads it and holds nothing of GStreamer, so a person can build the one again, changed,
and leave the other as it is.

| File | What it records |
|---|---|
| `gstreamer-android-lock.json` | the binaries of GStreamer that are downloaded, with their SHA-256; the native libraries of the APK and what they may load |
| `openssl-lock.json` | OpenSSL's release with its SHA-256, the options it is built with, and the lowest version allowed; not Android's alone |
| `gstreamer-android-libraries.tsv` | **every archive that is linked**, with its SHA-256, licence and GPL class; no other may be |
| `gstreamer-android-runtime.tsv` | the source archive of each package, with its SHA-256 |
| `packaging/licenses/gstreamer-android/` | the licence texts, from those source archives, and the notice for the app |

## Where it is from

- **GStreamer 1.28.10** and the libraries below it: the arm64 part of the project's official Android binaries.
  `scripts/build/fetch-android-gstreamer.sh` refuses another SHA-256, and compares each library with the list.
- **OpenSSL 3.5.10**: built by `scripts/build/build-openssl.sh` from OpenSSL's own release, unmodified, so
  that its version can be raised without a new GStreamer. It is of the 3.5 series that GStreamer's binaries are
  built for. Parts that nothing here uses are left out; the lock has the options.

The library is linked by `scripts/build/link-gstreamer-android.py`, a script of Photon's own and not the
makefiles that come with the binaries, because the check needs to know exactly what was linked. It compares the linker's
map with the list, both ways, and writes the result to `build-record.json`, which goes into the APK.

## The list

12 plugins: `coreelements`, `app`, `audioconvert`, `audioresample`, `opus`, `rtpmanager`, `webrtc`, `nice`, `dtls`,
`srtp`, `sctp` and `opensles`; 11 elements out of two more, `rtp` and `videoparsersbad`, which the lock names; and 30
libraries. Those two plugins have about a hundred elements that Photon does not use, so they are not registered, and the
linker leaves them out. There is no
video decoder among them: Android's own decodes H.264 and HEVC. AV1 is left out at first. Its depayloader is a plugin of its own, in
Rust, with about 60 crates.

**The rule is a list of names, not a filter by licence.** The archive also holds x264, x265, a52dec, dtsdec, FFmpeg
and OpenH264. A filter would not be enough: the `mpegpsmux` plugin calls itself LGPL and compiles a header that is under the GPL.

### How the licences were judged

By the source files that are compiled, not by what a package says of itself. The debug information of the binaries
names them, they were found in the pinned source archives, and the headers they include were added. The words of
each file were read by a program, and those that stood out by a person.

- **Nothing is under the AGPL**, and nothing under the GPL without a choice.
- **"GPL with the Bison exception", allowed by name: `gst/parse/grammar.tab.c`** in libgstreamer, the parser that
  GNU Bison 3.8.2 generates for `gst_parse_launch`. It is under GPL-3.0-or-later with this exception:

  > As a special exception, you may create a larger work that contains part or all of the Bison parser skeleton
  > and distribute that work under terms of your choice, so long as that work isn't itself a parser generator using
  > the skeleton or a modified version thereof as a parser skeleton.

  GStreamer is no parser generator. Every GStreamer with this function has the file.
- **"GPL as one of two choices", also by name: the SHA-2 assembly of OpenSSL for arm64** is under Apache-2.0 and also permits use
  under the GPL version 2. Photon uses it under Apache-2.0.
- **libnice: MPL-1.1 OR LGPL-2.1-only, as its files say; used under the MPL-1.1.** Its `COPYING` offers the same two and adds a
  line with "or later" for the LGPL. What the MPL asks of a binary, and where it is met:
  - the source of libnice's files, with any change: the release's source archive and the place that
    `gstreamer-android-runtime.tsv` names, kept for at least 12 months (section 3.2). Photon changes none of them;
  - a notice in the app that this source is available under the MPL, and where (section 3.6): `NOTICE.txt`;
  - the licence text: `libnice-COPYING.MPL`.
- `libintl` is proxy-libintl, not GNU gettext.
- GLib's `gcharset.c` says that it is partly taken from the gettext package; it is listed here under LGPL-2.1-or-later, the
  licence that GLib gives it out under.

Not established:

- The generated Bison parser is not in the archive. That it was made with Bison 3.8.2 is from the build recipe.
- Two objects have no debug information; they were judged by their package.
- A header that was found by its name may be one too many.
- The sources were read as released, before the changes below.
- OpenSSL is built here, so its licences were read in every file of the release that is common or for arm64, compiled or not.

From the Android NDK the compiler adds to every library `libclang_rt.builtins`, arithmetic under Apache-2.0 with the LLVM
exception, which asks for no notice in what is compiled, and two small objects of Android's C library that start and end a
library, `crtbegin_so.o` and `crtend_so.o`. Photon's own library has the same ones.

### No GnuTLS

libnice can be built with OpenSSL or with GnuTLS. The binaries' libnice is built with OpenSSL, by its build recipe and by the
functions that it calls, and none of the listed archives names GnuTLS, Nettle, Hogweed, GMP, p11-kit, libtasn1, libidn2
or libunistring. The link takes listed archives only, and the check looks for these names in the finished library too.
That last search is a second look and no proof by itself: a stripped library keeps messages, not every name.

### Code from other packages that comes in when a library is built

Known so far: the Bison parser above, the scanner that Flex writes for the same grammar, and `drm_fourcc.h`, a header of the
Linux kernel under the MIT licence, in GStreamer's video library.

## Changes to the sources

Photon changes none. GStreamer's makers apply patches before they build the binaries: to GLib 14, PCRE2 4, zlib 3,
Opus 2, and libiconv and proxy-libintl 1 each. None is applied to GStreamer itself,
libnice, libsrtp, libffi or Orc. The patches and the settings of each build are in the project's build recipes, cerbero, at the
commit that the lock names.

## Build it again and put it into the app

Not yet tried from start to finish by somebody who did not write it; #374 asks for that.

1. Get the Android SDK with the NDK that `scripts/build/photon-build.sh` names, then run:

   ```sh
   scripts/build/fetch-android-gstreamer.sh
   scripts/build/build-openssl.sh android-arm64 build/android-deps/openssl
   scripts/build/link-gstreamer-android.py
   ```

   The last two need `ANDROID_HOME`, the SDK's folder. The machine needs `jq`, `perl`, `make`, `curl` and `python3`.
2. To change a library, build it from its source with the recipes, put the `.a` file in its place under
   `build/android-deps/gstreamer/lib`, enter its new SHA-256 in `gstreamer-android-libraries.tsv`, and run
   `scripts/build/link-gstreamer-android.py --changed`, only that script: the first knows the original alone. For another
   OpenSSL, change `openssl-lock.json` and run the last two. With `--changed` the script tells what the finished
   library has that Photon's lists do not, and does not refuse it. An archive that is not in the list, or that nothing was
   taken from, it refuses still.
3. Put `build/android-deps/library/libgstreamer_android.so` into the APK as
   `lib/arm64-v8a/libgstreamer_android.so`, uncompressed (`zip -0`).
4. Align and sign it with a key of your own, with the SDK's build tools, version 35 or newer:
   `zipalign -P 16 4 <in.apk> <out.apk>`, then `apksigner sign --ks <keystore> <out.apk>`. Android installs it only
   after an app with another signature has been removed, and that removes the app's data.

## The check

`scripts/release/check-android-apk.py <app.apk>` compares the finished APK with everything above. **The build record proves
nothing by itself, so one job links, packages and checks, on its own output.** The tests,
`scripts/release/test_check_android_apk.py`, make a wrong APK for each case.

What it reads from the finished files:

- The plugins of the library, by the names that it exports, and the OpenSSL versions that it names: any but the locked one
  fails, and the locked one may not be below the lock's lowest.
- The licence texts, by the SHA-256 in the lock; Photon's own two, `NOTICE.txt` and `SOURCE-NOTICES.txt`, by the repository.
- Code in Photon's own library that belongs in the other: under the LGPL by a text that each library has and no other, and a
  second OpenSSL by its version or by a text of its errors.
- Any other native library that lies in the APK as it is. A file that begins like a zip, gzip, xz, zstd or bzip2
  file is refused, not opened.
- What each library needs from the system and how it is aligned, the start functions that Android would call by themselves,
  and words of GnuTLS and its libraries.

What it cannot see:

- The archives in a stripped library. For those it relies on the build record.
- Single elements. It looks for a text of the ones that are used and of the two plugins' others, one for each plugin, and
  takes the list of all eleven from the build record; the link script registers the lock's list and nothing else.
- proxy-libintl in Photon's own library, for it has no text, and a second copy of the libraries under other licences there.
- GStreamer's Java code under another name than its package's.
- A native library in a file packed in another way, or inside another library.

## What is missing

The check fails for as long as this section is here.

- The approval of this record for a release. Until then no Android build with this library is given to anyone.
- `SOURCE-NOTICES.txt`, the notices that stand only in source files, as on Linux.
- The texts and the build record in the APK, and a page in the app that shows them.
- The source archive that goes with each release, and the SBOM.
- The rebuild, tried by somebody else.
- The table of code from other packages, complete, and the list of every file that the compiler read for OpenSSL. Both are to be
  made with the scripts that the macOS app uses, not with a second set.
- The build scripts as they were used for a given release, beside its source archive.
- An APK that passes the check: `photon-build.sh android --gstreamer` packs this library, for use on the machine that
  built it, and does not run the check yet.
