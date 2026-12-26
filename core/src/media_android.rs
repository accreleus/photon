//! What Android's engine does with an access unit and a decoder, with nothing of Android's or
//! GStreamer's in it (ADR-0008 §2, #248), so that any host tests it: the units as `AMediaCodec`
//! takes them ([`access_unit`]), the decoder's states ([`decode_loop`]), the threads that drive them
//! ([`decoder`]) and what the statistics are told while the surface comes and goes ([`books`]).
//! `media_gstreamer::android` joins them to the pipeline and the NDK.
//!
//! What a decoded frame closes in the statistics is the same on every platform, and Android's engine
//! repeats Linux's until #314 makes one shared copy.

pub(crate) mod access_unit;
pub(crate) mod books;
pub(crate) mod decode_loop;
pub(crate) mod decoder;
