//! What Android's engine does with an access unit and a decoder, with nothing of Android's or
//! GStreamer's in it (ADR-0008 §2, #248), so that any host tests it: the units as `AMediaCodec`
//! takes them ([`access_unit`]), the decoder's states ([`decode_loop`]) and the threads that drive them
//! ([`decoder`]). `media_gstreamer::android` joins them to the pipeline and the NDK.

pub(crate) mod access_unit;
pub(crate) mod decode_loop;
pub(crate) mod decoder;
