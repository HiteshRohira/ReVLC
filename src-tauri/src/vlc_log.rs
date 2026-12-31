//! libVLC's log, handed to [`crate::messages`]. libVLC calls back for every
//! message, on whichever thread has it, so an unwanted one goes no further
//! than its level.

use super::*;
use crate::messages::{self, Level};

/// Longer messages are cut: they're formatted on the stack.
const LONGEST: usize = 2048;

/// The variable of a player that holds where it counts the web servers it
/// couldn't reach. What it plays inherits it.
const UNREACHED: &CStr = c"revlc-unreached";

/// Has libVLC's messages come here instead of its console logger.
pub(super) fn install(api: &Api, core: &CoreApi, inst: *mut Inst) {
    // Of no player, for what belongs to none. As in `put_config`.
    unsafe { (core.var_create)(*(inst as *mut *mut c_void), UNREACHED.as_ptr(), VAR_INTEGER) };
    // Never freed: a message can come at any time.
    let about = Box::leak(Box::new(About { context: api.libvlc_log_get_context, object: api.libvlc_log_get_object, inherit: core.inherit_psz }));
    unsafe { (api.libvlc_log_set)(inst, on_message, about as *mut About as *mut c_void) }
}

/// Has `count` go up whenever the player `mp` can't reach a web server. It
/// must outlive the player.
pub(super) fn count_unreached(instance: &Instance, mp: *mut Player, count: &AtomicU64) {
    instance.set_var(mp.cast(), &UNREACHED.to_string_lossy(), &Var::Int(count as *const AtomicU64 as i64));
}

/// The functions that say where a message comes from.
struct About {
    context: unsafe extern "C" fn(*const c_void, *mut *const c_char, *mut *const c_char, *mut c_uint),
    object: unsafe extern "C" fn(*const c_void, *mut *const c_char, *mut *const c_char, *mut usize),
    /// var_Inherit.
    inherit: unsafe extern "C" fn(*mut c_void, *const c_char, c_int, *mut *mut c_char) -> c_int,
}

/// libvlc_log_cb. `args` is a `va_list`: on the 64-bit systems ReVLC runs on
/// it's a pointer, or passed as one, so it can go on to the C library as it is.
unsafe extern "C" fn on_message(data: *mut c_void, level: c_int, context: *const c_void, format: *const c_char, args: *mut c_void) {
    let level = match level {
        4 => Level::Error,
        3 => Level::Warning,
        2 => Level::Info,
        _ => Level::Debug,
    };
    // Its web access says this once every address of a server has failed.
    if matches!(level, Level::Error) && !format.is_null() && unsafe { CStr::from_ptr(format) } == c"HTTP connection failure" {
        let (mut object, mut count) = (0usize, 0i64);
        // SAFETY: as below. The id is the address of the object that says it,
        // which is there meanwhile, and so is the player it belongs to.
        unsafe {
            let about = &*(data as *const About);
            (about.object)(context, std::ptr::null_mut(), std::ptr::null_mut(), &mut object);
            if object != 0 && (about.inherit)(object as *mut c_void, UNREACHED.as_ptr(), VAR_INTEGER, (&raw mut count).cast()) == 0 && count != 0 {
                (*(count as *const AtomicU64)).fetch_add(1, Ordering::AcqRel);
            }
        }
    }
    if !messages::wanted(level) || format.is_null() {
        return;
    }
    let text = |p: *const c_char| if p.is_null() { "".into() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy() };
    // SAFETY: `data` is what `install` leaked. The strings belong to the
    // message and last as long as this call.
    unsafe {
        let about = &*(data as *const About);
        let (mut module, mut object) = (std::ptr::null(), std::ptr::null());
        (about.context)(context, &mut module, std::ptr::null_mut(), std::ptr::null_mut());
        (about.object)(context, &mut object, std::ptr::null_mut(), std::ptr::null_mut());
        let message = format_message(format, args);
        // libVLC says these two of its own defaults for every picture it
        // encodes, such as a snapshot, though nothing is wrong.
        if matches!(message.as_str(), "Unknown option \"border_mask\"" | "Unknown option \"noise_reduction\"") {
            return;
        }
        messages::push(level, format!("{} {}", text(module), text(object)), message);
    }
}

unsafe fn format_message(format: *const c_char, args: *mut c_void) -> String {
    unsafe {
        let plain = CStr::from_ptr(format).to_bytes();
        if !printable(plain) {
            return String::from_utf8_lossy(plain).into_owned();
        }
        let mut buffer = [0u8; LONGEST];
        if vsnprintf(buffer.as_mut_ptr().cast(), buffer.len(), format, args) < 0 {
            return String::from_utf8_lossy(plain).into_owned();
        }
        buffer[LONGEST - 1] = 0;
        let end = buffer.iter().position(|b| *b == 0).unwrap_or(LONGEST);
        String::from_utf8_lossy(&buffer[..end]).trim_end().to_string()
    }
}

/// Whether the C library knows everything in `format`. Windows' ends the
/// program over a conversion it doesn't, such as glibc's "%m".
fn printable(format: &[u8]) -> bool {
    if !cfg!(windows) {
        return true;
    }
    known_conversions(format)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn known_conversions(format: &[u8]) -> bool {
    let mut rest = format.iter().copied();
    while let Some(b) = rest.next() {
        if b != b'%' {
            continue;
        }
        let conversion = rest.by_ref().find(|b| !b"0123456789.*-+ #hlLqjzt".contains(b));
        if !conversion.is_some_and(|c| b"%diouxXeEfFgGaAcsp".contains(&c)) {
            return false;
        }
    }
    true
}

#[cfg(unix)]
unsafe extern "C" {
    fn vsnprintf(buffer: *mut c_char, size: usize, format: *const c_char, args: *mut c_void) -> c_int;
}

/// The Universal C Runtime has vsnprintf only as an inline function around this.
#[cfg(windows)]
unsafe fn vsnprintf(buffer: *mut c_char, size: usize, format: *const c_char, args: *mut c_void) -> c_int {
    unsafe extern "C" {
        fn __stdio_common_vsprintf(options: u64, buffer: *mut c_char, size: usize, format: *const c_char, locale: *mut c_void, args: *mut c_void) -> c_int;
    }
    /// _CRT_INTERNAL_PRINTF_STANDARD_SNPRINTF_BEHAVIOR
    const STANDARD: u64 = 1 << 1;
    unsafe { __stdio_common_vsprintf(STANDARD, buffer, size, format, std::ptr::null_mut(), args) }
}

#[cfg(test)]
mod tests {
    #[test]
    fn unknown_conversions_are_noticed() {
        for good in [&b"plain"[..], b"100%% of %s", b"%-5.3f %08lx %lld %zu %.*s %p"] {
            assert!(super::known_conversions(good), "{}", String::from_utf8_lossy(good));
        }
        for bad in [&b"%m"[..], b"%1$s", b"half %"] {
            assert!(!super::known_conversions(bad), "{}", String::from_utf8_lossy(bad));
        }
    }
}
