# shellcheck shell=bash
# scripts/lib/android-gstreamer-env.sh — where the GStreamer crates find the library they link on
# Android. Sourced.
#
# The -sys crates ask pkg-config on every platform. For Android there is one shared library with all of
# GStreamer and GLib in it and no .pc files, so `system-deps` is told its name and its directory for each
# of them instead.

# android_gstreamer_env DIRECTORY: DIRECTORY has libgstreamer_android.so. A `cargo check` links nothing
# and needs no library there.
android_gstreamer_env() {
    local name
    for name in GLIB_2_0 GOBJECT_2_0 GIO_2_0 GMODULE_2_0 GSTREAMER_1_0 GSTREAMER_BASE_1_0 \
        GSTREAMER_APP_1_0 GSTREAMER_VIDEO_1_0 GSTREAMER_SDP_1_0 GSTREAMER_WEBRTC_1_0 \
        GSTREAMER_RTP_1_0; do
        export "SYSTEM_DEPS_${name}_NO_PKG_CONFIG=1" \
            "SYSTEM_DEPS_${name}_LIB=gstreamer_android" \
            "SYSTEM_DEPS_${name}_SEARCH_NATIVE=$1"
    done
}
