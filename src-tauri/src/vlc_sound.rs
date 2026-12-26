//! What's being heard, for the bars the player shows with music and podcasts.
//!
//! libVLC only shows the sound to its own filters. One of them, "scaletempo"
//! (which keeps the pitch at other speeds), is in every audio output that
//! ReVLC opens, and gets each piece of sound with the moment it'll be heard.
//! While the bars show, its function is called through [`listen`], which
//! copies what comes out. The sound itself passes as it was, and nothing in
//! libVLC restarts for it.

use std::collections::VecDeque;
use std::sync::atomic::AtomicPtr;
use std::sync::{RwLock, Weak};
use std::time::{Duration, Instant};

use super::*;
use crate::sound::{Analyser, Frame};

/// libVLC 3.0's filter_t, block_t and formats, where they're the same on every
/// 64-bit system (counted by a compiler from its headers): what's used of them.
mod layout {
    /// filter_t: pf_audio_filter.
    pub const RUN: usize = 608;
    /// filter_t: fmt_out.audio's i_format, i_rate and i_channels.
    pub const FORMAT: usize = 376;
    pub const RATE: usize = 380;
    pub const CHANNELS: usize = 408;

    /// block_t, up to its time.
    #[repr(C)]
    pub struct Block {
        next: *mut Block,
        pub data: *const u8,
        pub size: usize,
        start: *const u8,
        whole: usize,
        flags: u32,
        pub samples: u32,
        /// When it's heard, by libVLC's clock, in µs.
        pub at: i64,
    }
}
use layout::Block;

type Run = unsafe extern "C" fn(*mut c_void, *mut Block) -> *mut Block;

/// Sound is only copied this long after it was last asked for.
const LISTENING: Duration = Duration::from_secs(2);
/// Sound waiting to be looked at, at most (libVLC is at most 3 s ahead).
const MAX_WAITING: usize = 512;

/// scaletempo's own function: one for all its filters.
static OWN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// Whose sound each filter has. Filters are only compared, never followed.
static FILTERS: RwLock<Vec<(usize, Weak<Tap>)>> = RwLock::new(Vec::new());

struct Piece {
    at: i64,
    rate: u32,
    mono: Vec<f32>,
}

#[derive(Default)]
struct Tap {
    until: Mutex<Option<Instant>>,
    pieces: Mutex<VecDeque<Piece>>,
}

/// A player's sound.
#[derive(Default)]
pub(super) struct Sound {
    tap: Arc<Tap>,
    analyser: Mutex<Analyser>,
}

unsafe extern "C" fn listen(filter: *mut c_void, block: *mut Block) -> *mut Block {
    let own = OWN.load(Ordering::Acquire);
    // SAFETY: set, from a function of this type, before any filter gets this
    // one; libVLC calls it as it would call its own.
    let out = unsafe { std::mem::transmute::<*mut c_void, Run>(own)(filter, block) };
    // Never waits: this is the thread that feeds the speakers.
    if !out.is_null()
        && let Ok(filters) = FILTERS.try_read()
        && let Some(tap) = filters.iter().find(|(f, _)| *f == filter as usize).and_then(|(_, tap)| tap.upgrade())
    {
        // SAFETY: the filter and its block are libVLC's, valid for the call.
        unsafe { tap.hear(filter, out) };
    }
    out
}

impl Tap {
    unsafe fn hear(&self, filter: *mut c_void, block: *const Block) {
        if !self.until.try_lock().is_ok_and(|until| until.is_some_and(|t| t > Instant::now())) {
            return;
        }
        let field = |at: usize| unsafe { filter.cast::<u8>().add(at) };
        let (format, rate, channels, block) =
            unsafe { (field(layout::FORMAT).cast::<[u8; 4]>().read(), field(layout::RATE).cast::<u32>().read(), field(layout::CHANNELS).read() as usize, &*block) };
        let values = block.samples as usize * channels;
        if &format != b"f32l" || rate == 0 || values == 0 || block.data.is_null() || block.size < values * 4 || !block.data.cast::<f32>().is_aligned() {
            return;
        }
        // SAFETY: as many samples as the block says, within its size.
        let all = unsafe { std::slice::from_raw_parts(block.data.cast::<f32>(), values) };
        let mono = all.chunks_exact(channels).map(|c| c.iter().sum::<f32>() / channels as f32).collect();
        if let Ok(mut pieces) = self.pieces.try_lock() {
            if pieces.len() >= MAX_WAITING {
                pieces.pop_front();
            }
            pieces.push_back(Piece { at: block.at, rate, mono });
        }
    }
}

impl VlcEngine {
    /// What's heard from now on, as far as libVLC has it ready, without what
    /// was given before. `None` if this libVLC doesn't let it be known.
    pub(super) fn heard(&self) -> Option<Vec<Frame>> {
        let clock = self.core.mdate?;
        let lock = |e: std::sync::PoisonError<_>| e.into_inner();
        let was_listening = self.sound.tap.until.lock().unwrap_or_else(lock).replace(Instant::now() + LISTENING).is_some_and(|t| t > Instant::now());
        if !self.follow_sound() {
            return None;
        }
        let pieces = std::mem::take(&mut *self.sound.tap.pieces.lock().unwrap_or_else(|e| e.into_inner()));
        let mut analyser = self.sound.analyser.lock().unwrap_or_else(|e| e.into_inner());
        if !was_listening {
            *analyser = Analyser::default();
            return Some(Vec::new());
        }
        // SAFETY: takes nothing and only reads the clock.
        let now = unsafe { clock() };
        let mut frames = Vec::new();
        for piece in pieces {
            analyser.add(piece.at, piece.rate, &piece.mono, |at, bands| frames.push(Frame { wait: (at - now) as f64 / 1000.0, bands }));
        }
        Some(frames)
    }

    /// Has the filters of what's playing go through [`listen`]. libVLC makes
    /// new ones for new media and when the effects change. Whether any do.
    fn follow_sound(&self) -> bool {
        let found = std::cell::RefCell::new(Vec::new());
        self.each_child("audio output", |aout| {
            self.each_child_of(aout, "audio filter", |filter| {
                // SAFETY: a filter_t, held for the call. The function is only
                // read by the thread that plays, whole, so it's either one.
                let run = unsafe { AtomicPtr::<c_void>::from_ptr(filter.cast::<u8>().add(layout::RUN).cast()) };
                let now = run.load(Ordering::Acquire);
                let ours = listen as Run as *mut c_void;
                if now != ours && !is_scaletempo(now) {
                    return;
                }
                found.borrow_mut().push(filter as usize);
                self.know_filter(filter as usize);
                if now != ours {
                    OWN.store(now, Ordering::Release);
                    run.store(ours, Ordering::Release);
                }
            })
        });
        !found.borrow().is_empty()
    }

    fn know_filter(&self, filter: usize) {
        let mine = Arc::downgrade(&self.sound.tap);
        let known = |list: &[(usize, Weak<Tap>)]| list.iter().any(|(f, tap)| *f == filter && tap.ptr_eq(&mine));
        if known(&FILTERS.read().unwrap_or_else(|e| e.into_inner())) {
            return;
        }
        let mut filters = FILTERS.write().unwrap_or_else(|e| e.into_inner());
        // Gone with their player, or this one's from before.
        filters.retain(|(f, tap)| *f != filter && tap.strong_count() > 0 && !tap.ptr_eq(&mine));
        filters.push((filter, mine));
    }
}

/// Whether `function` is in scaletempo's own file. That's also how a libVLC
/// that lays its filters out in another way is told apart: what's there is
/// then something else, and left alone.
fn is_scaletempo(function: *mut c_void) -> bool {
    !function.is_null() && file_of(function).is_some_and(|name| name.contains("libscaletempo_plugin"))
}

#[cfg(unix)]
fn file_of(address: *mut c_void) -> Option<String> {
    // SAFETY: only looks the address up among the loaded files.
    unsafe {
        let mut info: libc::Dl_info = std::mem::zeroed();
        (libc::dladdr(address, &mut info) != 0 && !info.dli_fname.is_null()).then(|| CStr::from_ptr(info.dli_fname).to_string_lossy().into_owned())
    }
}

#[cfg(windows)]
fn file_of(address: *mut c_void) -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
    };
    let mut module = std::ptr::null_mut();
    let mut name = [0u16; 1024];
    // SAFETY: only looks the address up among the loaded files; the buffer is
    // as long as said.
    let len = unsafe {
        if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, address.cast(), &mut module) == 0 {
            return None;
        }
        GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32)
    };
    Some(String::from_utf16_lossy(&name[..(len as usize).min(name.len())]))
}
