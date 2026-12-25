//! What Android's engine does with an access unit and a decoder, with nothing of Android's or
//! GStreamer's in it (ADR-0008 §2, #248), so that any host tests it: the units as `AMediaCodec`
//! takes them ([`access_unit`]) and the decoder's states ([`decode_loop`], which explains how the
//! engine drives them). `media_gstreamer::android` will join the two to the pipeline and the NDK.
//!
//! What a decoded frame closes (the capture-time probe and the frame books) is not here: Android's
//! branch repeats Linux's until #314 makes one shared copy.

pub(crate) mod access_unit;
pub(crate) mod decode_loop;
