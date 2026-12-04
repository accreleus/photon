//! This Mac's audio for the model (U12, `photon::model::audio`): the microphone's TCC permission
//! through `AVCaptureDevice`, System Settings' microphone pane through `NSWorkspace`, and the
//! output devices through core's device provider (the same `osxaudiodeviceprovider` the sink
//! uses, so the UIDs listed are the ones `SetAudioOutput` takes).
//!
//! The prompt needs `NSMicrophoneUsageDescription` in the bundle's Info.plist
//! (`scripts/build/photon-macos-app.sh`); without it macOS ends the process when it is asked. An
//! unbundled `target/debug/photon` has no Info.plist, so it never asks: it reads the permission
//! and reports what macOS says, and the prompt is the bundle's.
//!
//! The offline stack (`fake-engine`) never builds this: it uses `model::audio::FakeAudio`, so an
//! automated run cannot show a real prompt.

use std::ptr::NonNull;
use std::sync::Mutex;

use crate::model::audio::{Audio, MicPermission, OutputDevice};
use block2::RcBlock;
use objc2::msg_send;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2_foundation::NSString;

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {
    /// `AVMediaTypeAudio`, an `NSString *` constant.
    static AVMediaTypeAudio: &'static NSString;
}

/// System Settings › Privacy & Security › Microphone.
const MIC_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";

pub struct MacAudio;

fn capture_device_class() -> Option<&'static AnyClass> {
    AnyClass::get(c"AVCaptureDevice")
}

/// Whether this process may show the prompt: macOS ends a process that asks with no usage
/// description in its Info.plist, so an unbundled binary must not ask.
fn has_usage_description() -> bool {
    let key = NSString::from_str("NSMicrophoneUsageDescription");
    // SAFETY: `+[NSBundle mainBundle]` and `-objectForInfoDictionaryKey:` take and return
    // Objective-C objects; a missing key answers nil.
    unsafe {
        let Some(bundle_class) = AnyClass::get(c"NSBundle") else {
            return false;
        };
        let bundle: *mut AnyObject = msg_send![bundle_class, mainBundle];
        if bundle.is_null() {
            return false;
        }
        let value: *mut AnyObject = msg_send![bundle, objectForInfoDictionaryKey: &*key];
        !value.is_null()
    }
}

impl Audio for MacAudio {
    fn can_capture(&self) -> bool {
        true
    }

    fn mic_permission(&self) -> MicPermission {
        let Some(class) = capture_device_class() else {
            return MicPermission::Restricted;
        };
        // SAFETY: `+[AVCaptureDevice authorizationStatusForMediaType:]` takes the media type
        // constant and returns an `NSInteger` (`AVAuthorizationStatus`). It never prompts.
        let status: isize =
            unsafe { msg_send![class, authorizationStatusForMediaType: AVMediaTypeAudio] };
        match status {
            0 => MicPermission::NotDetermined,
            1 => MicPermission::Restricted,
            2 => MicPermission::Denied,
            _ => MicPermission::Granted,
        }
    }

    fn request_mic(&self, done: Box<dyn FnOnce(bool) + Send>) {
        let Some(class) = capture_device_class() else {
            done(false);
            return;
        };
        if !has_usage_description() {
            crate::log_line!(
                "photon: not asking for the microphone: this binary has no \
                 NSMicrophoneUsageDescription (run the Photon.app bundle)"
            );
            done(false);
            return;
        }
        let done = Mutex::new(Some(done));
        let block = RcBlock::new(move |granted: Bool| {
            if let Some(done) = done.lock().ok().and_then(|mut slot| slot.take()) {
                done(granted.as_bool());
            }
        });
        // SAFETY: `+[AVCaptureDevice requestAccessForMediaType:completionHandler:]` copies the
        // block and calls it once, on an arbitrary queue; the block owns everything it touches.
        unsafe {
            let _: () = msg_send![
                class,
                requestAccessForMediaType: AVMediaTypeAudio,
                completionHandler: &*block
            ];
        }
    }

    fn open_mic_settings(&self) {
        let url = NSString::from_str(MIC_SETTINGS_URL);
        // SAFETY: `+[NSURL URLWithString:]` answers an NSURL or nil; `-[NSWorkspace openURL:]`
        // takes it and answers a BOOL.
        unsafe {
            let Some(url_class) = AnyClass::get(c"NSURL") else {
                return;
            };
            let url: *mut AnyObject = msg_send![url_class, URLWithString: &*url];
            let Some(url) = NonNull::new(url) else {
                return;
            };
            let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
            let opened: Bool = msg_send![&*workspace, openURL: url.as_ptr()];
            if !opened.as_bool() {
                crate::log_line!("photon: System Settings' microphone pane did not open");
            }
        }
    }

    fn output_devices(&self) -> Vec<OutputDevice> {
        quasar_client_core::ffi_media::list_audio_output_devices()
            .into_iter()
            .map(|device| OutputDevice {
                uid: device.uid,
                name: device.name,
                is_default: device.is_default,
            })
            .collect()
    }
}
