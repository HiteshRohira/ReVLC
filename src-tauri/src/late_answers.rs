//! Lets an answer to a page's request come too late, on macOS.
//!
//! A page gets its files, pictures and answers to commands through requests
//! that Tauri answers from other threads. WebKit takes each answer on the main
//! thread, and raises an exception if the request has been stopped by then: its
//! window closed, or the picture isn't needed any more. The web view library
//! checks before it answers, but the request can still stop while the answer
//! waits for the main thread, and the exception then ended the whole app with
//! `panic = "abort"`. wry 0.58.3 answers on the main thread itself; once Tauri
//! brings that, this can go.

use std::ffi::{CStr, c_char};

unsafe extern "C" {
    fn revlc_ignore_late_answers(class_name: *const c_char) -> bool;
}

/// Call once, before the first window.
pub fn ignore() {
    if !guard(c"WKURLSchemeTaskImpl") {
        eprintln!("revlc: WebKit's page requests have changed, late answers aren't ignored");
    }
}

fn guard(class: &CStr) -> bool {
    // SAFETY: a valid C string; a class that doesn't exist has no methods to change.
    unsafe { revlc_ignore_late_answers(class.as_ptr()) }
}

#[cfg(test)]
mod tests {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, ClassBuilder, Imp};
    use objc2::{class, msg_send, sel};
    use objc2_foundation::NSString;

    #[test]
    fn an_answer_to_a_stopped_request_is_ignored() {
        assert!(super::guard(c"WKURLSchemeTaskImpl"), "WebKit's own class");
        // An exception that raises itself for every answer, like a request WebKit has stopped.
        let raise = class!(NSException).instance_method(sel!(raise)).unwrap().implementation();
        let mut stopped = ClassBuilder::new(c"RevlcStoppedRequest", class!(NSException)).unwrap();
        // SAFETY: `raise` only uses the object itself, whatever else is passed.
        unsafe {
            let one: extern "C-unwind" fn(&AnyObject, objc2::runtime::Sel, *mut AnyObject) = std::mem::transmute::<Imp, _>(raise);
            let none: extern "C-unwind" fn(&AnyObject, objc2::runtime::Sel) = std::mem::transmute::<Imp, _>(raise);
            stopped.add_method(sel!(didReceiveResponse:), one as extern "C-unwind" fn(_, _, _));
            stopped.add_method(sel!(didReceiveData:), one as extern "C-unwind" fn(_, _, _));
            stopped.add_method(sel!(didFailWithError:), one as extern "C-unwind" fn(_, _, _));
            stopped.add_method(sel!(didFinish), none as extern "C-unwind" fn(_, _));
        }
        let stopped: &AnyClass = stopped.register();
        assert!(super::guard(c"RevlcStoppedRequest"));
        let nothing = std::ptr::null_mut::<AnyObject>();
        // SAFETY: NSException's own initialiser, and the methods added above.
        unsafe {
            let task: *mut AnyObject = msg_send![stopped, alloc];
            let name = NSString::from_str("Stopped");
            let task: *mut AnyObject = msg_send![task, initWithName: &*name, reason: nothing, userInfo: nothing];
            let task = Retained::from_raw(task).unwrap();
            let _: () = msg_send![&*task, didReceiveResponse: nothing];
            let _: () = msg_send![&*task, didReceiveData: nothing];
            let _: () = msg_send![&*task, didFailWithError: nothing];
            let _: () = msg_send![&*task, didFinish];
        }
    }
}
