# Native decoder probe fixtures

Four blue frames at 30 fps, 1920×1080 or 3840×2160, and 1280×720 for `h264-high-720.h264`. Generated locally with FFmpeg;
no external media. These exercise the streaming parser, VideoToolbox decoder, and
native surface handoff. They prove format and size acceptance, not sustained pacing.

Reproduce each H.264 profile (baseline, main, high) and height:

```sh
ffmpeg -f lavfi -i color=c=blue:s=1920x1080:r=30 -frames:v 4 -c:v libx264 \
  -profile:v high -pix_fmt yuv420p -x264-params keyint=1:bframes=0 -f h264 output.h264
```

HEVC main uses `-c:v libx265 -profile:v main -pix_fmt yuv420p -x265-params keyint=30:bframes=0:pools=1 -f hevc`.
Substitute the dimensions and profile for each filename. `h264-high-720.h264` proves an Android
decoder that ends at 720 lines (`core/src/capability/android.rs`). The ignored native tests
also concatenate low/high/low streams to verify in-band resolution changes through
one decoder pipeline without signaling or renegotiation.
