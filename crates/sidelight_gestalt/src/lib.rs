//! The Mac's UDID, for installing an app on the Mac itself, from macOS's private MobileGestalt library. Other
//! systems have no such library, so no answer.

/// This Mac's UDID, or `None` when macOS gives none.
#[cfg(target_os = "macos")]
pub fn get_udid() -> Option<String> {
    mobile_gestalt::text_answer(c"UniqueDeviceID")
}

/// Off the Mac there's no UDID to give.
#[cfg(not(target_os = "macos"))]
pub fn get_udid() -> Option<String> {
    None
}

/// macOS's MobileGestalt and the CoreFoundation calls needed to ask it.
#[cfg(target_os = "macos")]
mod mobile_gestalt {
    use std::ffi::{CStr, c_char, c_void};

    type CfRef = *const c_void;

    const UTF8: u32 = 0x0800_0100; // kCFStringEncodingUTF8

    #[link(name = "MobileGestalt")]
    unsafe extern "C" {
        fn MGCopyAnswer(question: CfRef) -> CfRef;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(allocator: CfRef, text: *const c_char, encoding: u32)
        -> CfRef;
        fn CFStringGetCStringPtr(string: CfRef, encoding: u32) -> *const c_char;
        fn CFStringGetCString(string: CfRef, into: *mut c_char, room: isize, encoding: u32)
        -> bool;
        fn CFGetTypeID(value: CfRef) -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFRelease(value: CfRef);
    }

    /// MobileGestalt's answer to `question`, when the answer is text.
    pub(crate) fn text_answer(question: &CStr) -> Option<String> {
        unsafe {
            let key = CFStringCreateWithCString(std::ptr::null(), question.as_ptr(), UTF8);
            if key.is_null() {
                return None;
            }
            let value = MGCopyAnswer(key);
            CFRelease(key);
            if value.is_null() {
                return None;
            }
            let mut room = [0 as c_char; 256];
            let text = if CFGetTypeID(value) != CFStringGetTypeID() {
                None
            } else if let Some(whole) = CFStringGetCStringPtr(value, UTF8).as_ref() {
                Some(CStr::from_ptr(whole).to_string_lossy().into_owned()) // any length
            } else {
                CFStringGetCString(value, room.as_mut_ptr(), room.len() as isize, UTF8)
                    .then(|| CStr::from_ptr(room.as_ptr()).to_string_lossy().into_owned())
            };
            CFRelease(value);
            text
        }
    }
}
