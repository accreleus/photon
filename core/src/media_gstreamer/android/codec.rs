//! NDK `AMediaCodec` for [`decoder`](crate::media_android::decoder), which has the threads and says who
//! calls it when, and the proof of a decoder.
//!
//! **Callbacks** (`AMediaCodec_setAsyncNotifyCallback`, API 28) and not waits inside the codec:
//! `decoder` has the reason. Android makes them on a thread of the codec's own, which
//! `AMediaCodec_delete` joins, so none comes after that has returned: by reading `ALooper::stop` and
//! `NdkMediaCodec.cpp` of Android 9 and of the main branch, not run. Android 9 never makes the one for
//! an error (the message carries it as `actionCode`, and the NDK there looks for `action`), which is
//! what [`Codec::works`] is for.

use std::cell::Cell;
use std::ffi::{c_char, c_void, CStr, CString};
use std::ptr::NonNull;

use super::*;
use crate::capability::{AndroidAttempt, AndroidProof, AndroidProofResult};
use crate::media_android::access_unit::{
    access_units, picture_size, AccessUnit, StreamFormat, UnitCodec,
};
use crate::media_android::decode_loop::Queued;
use crate::media_android::decoder::{has_output_format, Codec as _, Event, Tell};
use crate::media_candidate::Lease;

// --- the NDK -------------------------------------------------------------------------------------

/// `AMediaCodecBufferInfo`.
#[repr(C)]
struct BufferInfo {
    offset: i32,
    size: i32,
    presentation_time_us: i64,
    flags: u32,
}

/// `AMediaCodecOnAsyncNotifyCallback`: each with the codec and our pointer first.
#[repr(C)]
struct Callbacks {
    input: extern "C" fn(*mut c_void, *mut c_void, i32),
    output: extern "C" fn(*mut c_void, *mut c_void, i32, *const BufferInfo),
    format: extern "C" fn(*mut c_void, *mut c_void, *mut c_void),
    error: extern "C" fn(*mut c_void, *mut c_void, i32, i32, *const c_char),
}

const END_OF_STREAM: u32 = 4;

// `NdkMediaCodec.h` and `NdkMediaFormat.h`: all from API 21, but `AMediaFormat_getRect` and
// `AMediaCodec_setAsyncNotifyCallback` from 28, which is the oldest Android the app runs on. Declared
// here, so that core takes no crate for them. The codec, the format and the window are opaque;
// `offset` is an `off_t`, a word on 64-bit Android.
#[link(name = "mediandk")]
extern "C" {
    fn AMediaCodec_createCodecByName(name: *const c_char) -> *mut c_void;
    fn AMediaCodec_setAsyncNotifyCallback(
        codec: *mut c_void,
        callbacks: Callbacks,
        data: *mut c_void,
    ) -> i32;
    fn AMediaCodec_configure(
        codec: *mut c_void,
        format: *const c_void,
        surface: *mut c_void,
        crypto: *mut c_void,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_start(codec: *mut c_void) -> i32;
    fn AMediaCodec_stop(codec: *mut c_void) -> i32;
    fn AMediaCodec_delete(codec: *mut c_void) -> i32;
    fn AMediaCodec_getInputBuffer(codec: *mut c_void, index: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(
        codec: *mut c_void,
        index: usize,
        offset: isize,
        size: usize,
        time_us: u64,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_getOutputFormat(codec: *mut c_void) -> *mut c_void;
    fn AMediaCodec_releaseOutputBuffer(codec: *mut c_void, index: usize, render: bool) -> i32;
    fn AMediaCodec_releaseOutputBufferAtTime(
        codec: *mut c_void,
        index: usize,
        timestamp_ns: i64,
    ) -> i32;
    fn AMediaFormat_new() -> *mut c_void;
    fn AMediaFormat_delete(format: *mut c_void) -> i32;
    fn AMediaFormat_setString(format: *mut c_void, key: *const c_char, value: *const c_char);
    fn AMediaFormat_setInt32(format: *mut c_void, key: *const c_char, value: i32);
    fn AMediaFormat_setBuffer(
        format: *mut c_void,
        key: *const c_char,
        data: *const c_void,
        size: usize,
    );
    fn AMediaFormat_getInt32(format: *mut c_void, key: *const c_char, value: *mut i32) -> bool;
    fn AMediaFormat_getString(
        format: *mut c_void,
        key: *const c_char,
        value: *mut *const c_char,
    ) -> bool;
    fn AMediaFormat_getRect(
        format: *mut c_void,
        key: *const c_char,
        left: *mut i32,
        top: *mut i32,
        right: *mut i32,
        bottom: *mut i32,
    ) -> bool;
}

/// `Err` names the call and its status.
fn check(call: &str, status: i32) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{call}: {status}"))
    }
}

/// An `AMediaFormat` of ours.
struct Format(NonNull<c_void>);

impl Format {
    fn new() -> Option<Self> {
        // SAFETY: no arguments; the format returned is ours to delete.
        NonNull::new(unsafe { AMediaFormat_new() }).map(Format)
    }

    fn set_string(&self, key: &CStr, value: &CStr) {
        // SAFETY: a live format; both strings are copied.
        unsafe { AMediaFormat_setString(self.0.as_ptr(), key.as_ptr(), value.as_ptr()) };
    }

    fn set_int(&self, key: &CStr, value: i32) {
        // SAFETY: a live format; the key is copied.
        unsafe { AMediaFormat_setInt32(self.0.as_ptr(), key.as_ptr(), value) };
    }

    fn set_bytes(&self, key: &CStr, value: &[u8]) {
        let (data, size) = (value.as_ptr().cast(), value.len());
        // SAFETY: a live format; `size` bytes at `data` are copied, and the key.
        unsafe { AMediaFormat_setBuffer(self.0.as_ptr(), key.as_ptr(), data, size) };
    }

    fn int(&self, key: &CStr) -> Option<i32> {
        let mut value = 0;
        // SAFETY: a live format, and a place for the answer.
        unsafe { AMediaFormat_getInt32(self.0.as_ptr(), key.as_ptr(), &mut value) }.then_some(value)
    }

    fn has_string(&self, key: &CStr) -> bool {
        let mut value = std::ptr::null();
        // SAFETY: a live format, and a place for the answer, which is not read.
        unsafe { AMediaFormat_getString(self.0.as_ptr(), key.as_ptr(), &mut value) }
    }

    /// Left, top, right, bottom.
    fn rect(&self, key: &CStr) -> Option<[i32; 4]> {
        let [mut left, mut top, mut right, mut bottom] = [0; 4];
        // SAFETY: a live format, and a place for each answer.
        unsafe {
            AMediaFormat_getRect(
                self.0.as_ptr(),
                key.as_ptr(),
                &mut left,
                &mut top,
                &mut right,
                &mut bottom,
            )
        }
        .then_some([left, top, right, bottom])
    }
}

impl Drop for Format {
    fn drop(&mut self) {
        // SAFETY: ours, and deleted once.
        unsafe { AMediaFormat_delete(self.0.as_ptr()) };
    }
}

/// Why a decoder did not open. The words name the call and its status.
#[derive(Debug)]
pub(super) enum OpenError {
    NotConfigured(String),
    NotStarted(String),
}

impl OpenError {
    pub(super) fn into_words(self) -> String {
        match self {
            OpenError::NotConfigured(words) | OpenError::NotStarted(words) => words,
        }
    }
}

/// One `AMediaCodec`, started. Stopped and deleted when dropped.
pub(super) struct Codec {
    codec: NonNull<c_void>,
    /// What the callbacks get: a `Box<Tell>`, freed after the codec is deleted.
    tell: NonNull<Tell>,
    /// The size of an input buffer was logged.
    logged: Cell<bool>,
}

/// For the four callbacks below: `data` is [`Codec::tell`].
fn tell(data: *mut c_void, event: Event) {
    // SAFETY: a `Tell`, which outlives the callbacks (the module docs) and may be called on any thread.
    let tell = unsafe { &*data.cast_const().cast::<Tell>() };
    tell(event);
}

extern "C" fn input_available(_: *mut c_void, data: *mut c_void, index: i32) {
    tell(data, Event::Room(index as usize));
}

extern "C" fn output_available(
    _: *mut c_void,
    data: *mut c_void,
    index: i32,
    info: *const BufferInfo,
) {
    // SAFETY: Android passes one, valid for the call.
    let info = unsafe { &*info };
    let frame = Event::Frame {
        index: index as usize,
        pts_us: info.presentation_time_us,
        bytes: info.size,
    };
    tell(data, frame);
}

/// The format is asked for later (`AMediaCodec_getOutputFormat`), on the codec thread. The one that comes
/// here is ours too: the NDK makes it for this call and never deletes it (`NdkMediaCodec.cpp`, Android 9
/// to main).
extern "C" fn format_changed(_: *mut c_void, data: *mut c_void, format: *mut c_void) {
    if !format.is_null() {
        // SAFETY: made for this call, and nobody reads it after us.
        unsafe { AMediaFormat_delete(format) };
    }
    tell(data, Event::Format);
}

extern "C" fn failed(
    _: *mut c_void,
    data: *mut c_void,
    error: i32,
    action: i32,
    detail: *const c_char,
) {
    let detail = if detail.is_null() {
        String::new()
    } else {
        // SAFETY: a C string, valid for the call.
        let detail = unsafe { CStr::from_ptr(detail) };
        detail.to_string_lossy().into_owned()
    };
    let words = format!("error {error}, action {action}: {detail}");
    tell(data, Event::Failed(words));
}

impl Codec {
    /// Create the decoder by its name, configure it for `format` onto the lease's window (or onto
    /// none), start it. The codec takes a reference of its own on the window; the lease has to stay
    /// until the codec is dropped, since that is what the shell waits for.
    pub(super) fn open(
        (decoder, low_latency): (&str, bool),
        format: &StreamFormat,
        lease: Option<&Lease>,
        tell: Tell,
    ) -> Result<Self, OpenError> {
        let missing = |what: &str| OpenError::NotConfigured(what.to_owned());
        let name = CString::new(decoder).map_err(|_| missing("a decoder with no name"))?;
        let settings = Format::new().ok_or_else(|| missing("AMediaFormat_new"))?;
        settings.set_string(
            c"mime",
            match format.codec {
                UnitCodec::H264 => c"video/avc",
                UnitCodec::H265 => c"video/hevc",
            },
        );
        settings.set_int(c"width", format.width.try_into().unwrap_or(i32::MAX));
        settings.set_int(c"height", format.height.try_into().unwrap_or(i32::MAX));
        settings.set_int(c"max-input-size", format.max_input_size());
        let [first, second] = format.codec_specific_data();
        settings.set_bytes(c"csd-0", &first);
        if !second.is_empty() {
            settings.set_bytes(c"csd-1", &second);
        }
        // The keys are written out: some of the NDK's constants for them are newer symbols than the
        // oldest Android has, and a library that names one does not load there.
        if low_latency {
            settings.set_int(c"low-latency", 1);
        }
        // SAFETY: a C string; the codec returned is ours to delete.
        let codec = NonNull::new(unsafe { AMediaCodec_createCodecByName(name.as_ptr()) })
            .map(|codec| Codec {
                codec,
                tell: NonNull::from(Box::leak(Box::new(tell))),
                logged: Cell::new(false),
            })
            .ok_or_else(|| missing("AMediaCodec_createCodecByName"))?;
        let callbacks = Callbacks {
            input: input_available,
            output: output_available,
            format: format_changed,
            error: failed,
        };
        let data = codec.tell.as_ptr().cast();
        // Before the codec is configured: a running one takes none.
        // SAFETY: a live codec; `data` stays where it is until the codec is deleted.
        let status =
            unsafe { AMediaCodec_setAsyncNotifyCallback(codec.codec.as_ptr(), callbacks, data) };
        check("AMediaCodec_setAsyncNotifyCallback", status).map_err(OpenError::NotConfigured)?;
        let window = lease.map_or(std::ptr::null_mut(), |lease| lease.window().as_ptr());
        // SAFETY: a live codec that was not configured yet, a live format, and a window that the
        // lease keeps valid for this call (or none); no crypto, and a decoder's flags.
        let status = unsafe {
            let format = settings.0.as_ptr().cast_const();
            AMediaCodec_configure(
                codec.codec.as_ptr(),
                format,
                window,
                std::ptr::null_mut(),
                0,
            )
        };
        check("AMediaCodec_configure", status).map_err(OpenError::NotConfigured)?;
        // SAFETY: a live codec, configured.
        let status = unsafe { AMediaCodec_start(codec.codec.as_ptr()) };
        check("AMediaCodec_start", status).map_err(OpenError::NotStarted)?;
        Ok(codec)
    }

    fn output_format(&self) -> Option<Format> {
        // SAFETY: a live codec; the format returned is ours to delete.
        NonNull::new(unsafe { AMediaCodec_getOutputFormat(self.codec.as_ptr()) }).map(Format)
    }

    fn queue_with(
        &self,
        index: usize,
        unit: &[u8],
        pts_us: i64,
        flags: u32,
    ) -> Result<Queued, String> {
        let codec = self.codec.as_ptr();
        let mut space = 0;
        // SAFETY: a live, started codec, an input buffer it gave us, and a place for its size.
        let buffer = unsafe { AMediaCodec_getInputBuffer(codec, index, &mut space) };
        let buffer = NonNull::new(buffer).ok_or("AMediaCodec_getInputBuffer")?;
        if unit.len() > space {
            // The buffer stays ours for the next unit. It is not queued empty: Android's code for that
            // does not say that the codec gets it back.
            crate::log_line!(
                "photon-mediacodec: a unit of {} bytes does not fit into an input buffer of {space}",
                unit.len()
            );
            return Ok(Queued::TooLarge { space });
        }
        if !self.logged.replace(true) {
            crate::log_line!("photon-mediacodec: input buffers of {space} bytes");
        }
        // SAFETY: `buffer` has room for `space` bytes, at least the unit's, and is no part of it.
        unsafe { std::ptr::copy_nonoverlapping(unit.as_ptr(), buffer.as_ptr(), unit.len()) };
        // SAFETY: the buffer from above, with that many bytes in it.
        let status = unsafe {
            AMediaCodec_queueInputBuffer(codec, index, 0, unit.len(), pts_us as u64, flags)
        };
        check("AMediaCodec_queueInputBuffer", status).map(|()| Queued::Taken)
    }
}

impl crate::media_android::decoder::Codec for Codec {
    fn queue(&self, index: usize, unit: &[u8], pts_us: i64) -> Result<Queued, String> {
        self.queue_with(index, unit, pts_us, 0)
    }

    fn picture(&self) -> Option<(u32, u32)> {
        let format = self.output_format()?;
        let side = |key| format.int(key).unwrap_or(0);
        Some(picture_size(
            (side(c"width"), side(c"height")),
            format.rect(c"crop"),
        ))
    }

    /// The time is what lets the surface's queue skip a frame. Of two that wait in it, Android leaves
    /// the older one out only if the newer one's time is due and less than a second old, on the
    /// monotonic clock (`BufferQueueConsumer::acquireBuffer`). Released without a time, a frame has
    /// that of its unit, which is the stream's own: then none is ever left out, and a queue that
    /// filled up once stays that long. So nothing here looks for the newest of several frames: the
    /// queue does, later than this thread could.
    fn show(&self, index: usize) -> Result<(), String> {
        let now_ns = glib::monotonic_time().saturating_mul(1_000);
        // SAFETY: a live codec, and a buffer it gave out that was not given back yet.
        let status =
            unsafe { AMediaCodec_releaseOutputBufferAtTime(self.codec.as_ptr(), index, now_ns) };
        check("AMediaCodec_releaseOutputBufferAtTime", status)
    }

    fn discard(&self, index: usize) -> Result<(), String> {
        // SAFETY: a live codec, and a buffer it gave out that was not given back yet.
        let status = unsafe { AMediaCodec_releaseOutputBuffer(self.codec.as_ptr(), index, false) };
        check("AMediaCodec_releaseOutputBuffer", status)
    }

    fn works(&self) -> bool {
        let format = self.output_format();
        format.is_some_and(|format| {
            has_output_format(format.has_string(c"mime"), format.int(c"width").is_some())
        })
    }
}

impl Drop for Codec {
    fn drop(&mut self) {
        // SAFETY: a live codec that nobody calls any more. One that was never started, or failed,
        // answers the stop with an error, and is deleted.
        unsafe {
            AMediaCodec_stop(self.codec.as_ptr());
            AMediaCodec_delete(self.codec.as_ptr());
        }
        // SAFETY: from `Box::leak` in `open`, and no callback comes any more (the module docs).
        drop(unsafe { Box::from_raw(self.tell.as_ptr()) });
    }
}

// --- the proof of a decoder ----------------------------------------------------------------------

/// How long a decoder has for the first picture of a fixture, once it is open.
const PROOF_PICTURE: Duration = Duration::from_millis(1_500);

/// What `ask` answers, asked on a thread of its own, since Android's side of it may hang. `Err`: how
/// long it was waited for. After `limit` the thread stays behind; zero if there was none.
pub(super) fn within<T: Send + 'static>(
    limit: Duration,
    ask: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Duration> {
    let (answer, answered) = std_mpsc::channel();
    let thread = std::thread::Builder::new()
        .name("photon-amc-ask".into())
        .spawn(move || {
            let _ = answer.send(ask());
        });
    if let Err(error) = thread {
        crate::log_line!("photon-mediacodec: no thread to ask on: {error}");
        return Err(Duration::ZERO);
    }
    answered.recv_timeout(limit).map_err(|_| limit)
}

/// Decode core's fixture with a decoder, opened as a session opens it but for the surface, of which
/// there is none. On a thread of its own, since a decoder may hang: after `limit` it is not waited
/// for any longer, and stays behind.
pub(super) fn prove(attempt: AndroidAttempt<'_>, limit: Duration) -> AndroidProofResult {
    let AndroidAttempt {
        decoder,
        proof,
        low_latency,
    } = attempt;
    let name = decoder.to_owned();
    let result = match within(limit, move || decode_fixture((&name, low_latency), proof)) {
        Ok(result) => result,
        Err(Duration::ZERO) => AndroidProofResult::NoPicture,
        Err(_) => AndroidProofResult::NoAnswer,
    };
    crate::log_line!(
        "photon-mediacodec: proof {proof:?} with {decoder} low_latency={low_latency}: {result:?} \
         (within {} ms)",
        limit.as_millis()
    );
    result
}

fn decode_fixture(way: (&str, bool), proof: AndroidProof) -> AndroidProofResult {
    let (codec, size, stream): (_, _, &[u8]) = match proof {
        AndroidProof::H264At1080 => (
            UnitCodec::H264,
            (1920, 1080),
            include_bytes!("../../../fixtures/decode/h264-high-1080.h264"),
        ),
        AndroidProof::H264At720 => (
            UnitCodec::H264,
            (1280, 720),
            include_bytes!("../../../fixtures/decode/h264-high-720.h264"),
        ),
        AndroidProof::HevcAt1080 => (
            UnitCodec::H265,
            (1920, 1080),
            include_bytes!("../../../fixtures/decode/hevc-main-1080.h265"),
        ),
    };
    let units = access_units(codec, stream);
    let start = units
        .first()
        .and_then(|unit| AccessUnit::read(codec, size, unit).start);
    let Some(format) = start else {
        return AndroidProofResult::NotConfigured;
    };
    let (event, events) = std_mpsc::channel();
    let tell: Tell = Box::new(move |told| {
        let _ = event.send(told);
    });
    let decoder = match Codec::open(way, &format, None, tell) {
        Ok(decoder) => decoder,
        Err(OpenError::NotConfigured(error)) => {
            crate::log_line!("photon-mediacodec: {}: {error}", way.0);
            return AndroidProofResult::NotConfigured;
        }
        Err(OpenError::NotStarted(error)) => {
            crate::log_line!("photon-mediacodec: {}: {error}", way.0);
            return AndroidProofResult::NotStarted;
        }
    };
    match first_picture(&decoder, &events, &units) {
        Ok(true) => AndroidProofResult::Picture,
        Ok(false) => AndroidProofResult::NoPicture,
        Err(error) => {
            crate::log_line!("photon-mediacodec: {}: {error}", way.0);
            AndroidProofResult::NoPicture
        }
    }
}

/// Whether a picture comes out of `units`. The end of the stream follows them, so a decoder that
/// keeps frames back gives them out.
fn first_picture(
    decoder: &Codec,
    events: &std_mpsc::Receiver<Event>,
    units: &[Vec<u8>],
) -> Result<bool, String> {
    let until = Instant::now() + PROOF_PICTURE;
    let mut queued = 0;
    loop {
        let left = until.saturating_duration_since(Instant::now());
        // Android 9 loses the word of an error; the time runs out then.
        let Ok(event) = events.recv_timeout(left) else {
            return Ok(false);
        };
        match event {
            Event::Room(index) if queued <= units.len() => {
                let (unit, flags) = match units.get(queued) {
                    Some(unit) => (&unit[..], 0),
                    None => (&[][..], END_OF_STREAM),
                };
                match decoder.queue_with(index, unit, queued as i64 * 33_333, flags)? {
                    Queued::Taken => queued += 1,
                    Queued::TooLarge { space } => {
                        return Err(format!("an input buffer has {space} bytes"));
                    }
                }
            }
            Event::Room(_) | Event::Format => {}
            Event::Frame { index, bytes, .. } => {
                decoder.discard(index)?;
                if bytes > 0 {
                    return Ok(true);
                }
            }
            Event::Failed(error) => return Err(error),
        }
    }
}
