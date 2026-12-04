//! The wake/sleep assertion on macOS: IOKit's power assertions (`crate::awake` holds the rule).

/// IOKit's power assertions (`IOPMLib.h`).
#[derive(Debug, Default)]
pub struct IoPm;

mod iokit {
    use std::ffi::c_void;

    pub const ASSERTION_LEVEL_ON: u32 = 255;
    pub const SUCCESS: i32 = 0;

    #[link(name = "IOKit", kind = "framework")]
    extern "C" {
        pub fn IOPMAssertionCreateWithName(
            assertion_type: *const c_void,
            level: u32,
            name: *const c_void,
            id: *mut u32,
        ) -> i32;
        pub fn IOPMAssertionRelease(id: u32) -> i32;
    }
}

impl crate::awake::AssertionApi for IoPm {
    fn take(&mut self, reason: &str) -> Result<u32, String> {
        use objc2_foundation::NSString;
        // `kIOPMAssertionTypePreventUserIdleDisplaySleep`; an `NSString` is a `CFStringRef`
        // (toll-free bridged), held for the length of the call.
        let kind = NSString::from_str("PreventUserIdleDisplaySleep");
        let name = NSString::from_str(reason);
        let mut id = 0u32;
        // SAFETY: two live CFStrings, a valid out pointer; IOKit copies what it keeps.
        let status = unsafe {
            iokit::IOPMAssertionCreateWithName(
                std::ptr::from_ref(&*kind).cast(),
                iokit::ASSERTION_LEVEL_ON,
                std::ptr::from_ref(&*name).cast(),
                &mut id,
            )
        };
        if status == iokit::SUCCESS {
            Ok(id)
        } else {
            Err(format!("IOPMAssertionCreateWithName returned {status:#x}"))
        }
    }

    fn release(&mut self, id: u32) {
        // SAFETY: an id `take` returned, released once (`KeepAwake` forgets it first).
        let status = unsafe { iokit::IOPMAssertionRelease(id) };
        if status != iokit::SUCCESS {
            crate::log_line!("photon: IOPMAssertionRelease returned {status:#x}");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::awake::KeepAwake;

    /// The real call: macOS grants the assertion and takes it back (`pmset -g assertions`
    /// lists it in between).
    #[test]
    fn iokit_grants_and_takes_back_the_assertion() {
        let mut awake = KeepAwake::new(super::IoPm);
        assert!(awake.follow(true), "IOPMAssertionCreateWithName refused");
        assert!(awake.release());
    }
}
