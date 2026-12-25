//! MPNowPlayingInfoCenter and MPRemoteCommandCenter, through their classes'
//! names: MediaPlayer.framework is only loaded once something plays, so it
//! costs a launch nothing.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, AnyObject};
use objc2::{AnyThread, msg_send};
use objc2_app_kit::NSImage;
use objc2_foundation::{NSArray, NSData, NSMutableDictionary, NSNumber, NSSize, NSString};
use tauri::AppHandle;

use super::{Now, Press, SKIP_SECONDS, pressed};

/// macOS runs the clock by itself from the position and speed it's given.
pub const REFRESH: Option<Duration> = None;

/// macOS knows the app by its bundle.
pub fn name_app() {}

const FRAMEWORK: &str = "/System/Library/Frameworks/MediaPlayer.framework/MediaPlayer";

/// The framework's string constants, as leaked `NSString*`s.
struct Keys {
    title: usize,
    artist: usize,
    album: usize,
    artwork: usize,
    duration: usize,
    elapsed: usize,
    rate: usize,
    default_rate: usize,
    live: usize,
    media_type: usize,
}

static KEYS: OnceLock<Keys> = OnceLock::new();

pub fn load() -> Result<(), String> {
    if KEYS.get().is_some() {
        return Ok(());
    }
    // SAFETY: a system framework; loading it runs only Apple's own initializers.
    let lib = unsafe { libloading::Library::new(FRAMEWORK) }.map_err(|e| e.to_string())?;
    let key = |name: &str| -> Result<usize, String> {
        // SAFETY: each of these symbols is an `NSString * const`.
        let symbol = unsafe { lib.get::<*const usize>(name.as_bytes()) }.map_err(|e| e.to_string())?;
        Ok(unsafe { **symbol })
    };
    let keys = Keys {
        title: key("MPMediaItemPropertyTitle")?,
        artist: key("MPMediaItemPropertyArtist")?,
        album: key("MPMediaItemPropertyAlbumTitle")?,
        artwork: key("MPMediaItemPropertyArtwork")?,
        duration: key("MPMediaItemPropertyPlaybackDuration")?,
        elapsed: key("MPNowPlayingInfoPropertyElapsedPlaybackTime")?,
        rate: key("MPNowPlayingInfoPropertyPlaybackRate")?,
        default_rate: key("MPNowPlayingInfoPropertyDefaultPlaybackRate")?,
        live: key("MPNowPlayingInfoPropertyIsLiveStream")?,
        media_type: key("MPNowPlayingInfoPropertyMediaType")?,
    };
    // Its classes and constants are used from now on.
    std::mem::forget(lib);
    let _ = KEYS.set(keys);
    Ok(())
}

/// Shows `now`. macOS wants this on the main thread.
pub fn show(app: &AppHandle, now: Now) {
    let _ = app.run_on_main_thread(move || {
        if show_here(&now).is_none() {
            eprintln!("revlc: could not update Now Playing");
        }
    });
}

pub fn clear(app: &AppHandle) {
    let _ = app.run_on_main_thread(|| {
        ARTWORK.with(|a| a.borrow_mut().take());
        // The commands stay, so Play still starts the last item again.
        if let Some(center) = info_center() {
            // SAFETY: both take what they're given here: nil, and a state.
            unsafe {
                let _: () = msg_send![&*center, setNowPlayingInfo: std::ptr::null::<AnyObject>()];
                let _: () = msg_send![&*center, setPlaybackState: STOPPED];
            }
        }
    });
}

// MPNowPlayingPlaybackState and MPNowPlayingInfoMediaType.
const PLAYING: usize = 1;
const PAUSED: usize = 2;
const STOPPED: usize = 3;
const AUDIO: usize = 1;
const VIDEO: usize = 2;

type Cover = Arc<Vec<u8>>;

thread_local! {
    /// The artwork shown last and the JPEG it was made from. Main thread only.
    static ARTWORK: RefCell<Option<(Cover, Retained<AnyObject>)>> = const { RefCell::new(None) };
    /// Set once the commands have their handlers.
    static LISTENING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn info_center() -> Option<Retained<AnyObject>> {
    let class = AnyClass::get(c"MPNowPlayingInfoCenter")?;
    // SAFETY: a class method that returns the shared center.
    unsafe { msg_send![class, defaultCenter] }
}

fn show_here(now: &Now) -> Option<()> {
    let keys = KEYS.get()?;
    let center = info_center()?;
    let status = &now.status;
    let info = NSMutableDictionary::<NSString, AnyObject>::new();
    let set = |key: usize, value: &AnyObject| {
        // SAFETY: the keys are the framework's own NSStrings, which live forever.
        let key = unsafe { &*(key as *const NSString) };
        // SAFETY: NSString keys copy, and the dictionary keeps the value.
        unsafe { info.setObject_forKey(value, objc2::runtime::ProtocolObject::from_ref(key)) };
    };
    set(keys.title, &NSString::from_str(&now.title));
    if let Some(artist) = &now.artist {
        set(keys.artist, &NSString::from_str(artist));
    }
    if let Some(album) = &now.album {
        set(keys.album, &NSString::from_str(album));
    }
    let position = status.position_at(Instant::now());
    match status.length {
        Some(length) => {
            set(keys.duration, &NSNumber::new_f64(length as f64 / 1000.0));
            set(keys.elapsed, &NSNumber::new_f64(position.min(length) as f64 / 1000.0));
        }
        None => set(keys.live, &NSNumber::new_bool(true)),
    }
    set(keys.rate, &NSNumber::new_f64(status.pace));
    set(keys.default_rate, &NSNumber::new_f64(1.0));
    set(keys.media_type, &NSNumber::new_usize(if status.video { VIDEO } else { AUDIO }));
    if let Some(artwork) = now.cover.as_ref().and_then(artwork) {
        set(keys.artwork, &artwork);
    }
    set_commands(now)?;
    // SAFETY: a dictionary with the documented value for each key, and a state.
    unsafe {
        let _: () = msg_send![&*center, setNowPlayingInfo: &*info];
        let _: () = msg_send![&*center, setPlaybackState: if status.playing { PLAYING } else { PAUSED }];
    }
    Some(())
}

/// The cover as an MPMediaItemArtwork, made once per cover.
fn artwork(cover: &Cover) -> Option<Retained<AnyObject>> {
    ARTWORK.with(|kept| {
        let mut kept = kept.borrow_mut();
        if let Some((from, artwork)) = kept.as_ref()
            && Arc::ptr_eq(from, cover)
        {
            return Some(artwork.clone());
        }
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(cover))?;
        let size = image.size();
        let class = AnyClass::get(c"MPMediaItemArtwork")?;
        // Called on a thread of the framework's, with the size it wants; it scales what it gets.
        let handler = RcBlock::new(move |_: NSSize| -> NonNull<NSImage> { NonNull::from(&*image) });
        // SAFETY: the documented initializer; the artwork keeps the block, which keeps the image.
        let artwork: Retained<AnyObject> = unsafe {
            let new: Allocated<AnyObject> = msg_send![class, alloc];
            msg_send![new, initWithBoundsSize: size, requestHandler: &*handler]
        };
        *kept = Some((cover.clone(), artwork.clone()));
        Some(artwork)
    })
}

/// An `MPRemoteCommand`, whether it can do something now, and what it asks for.
type Command = (Retained<AnyObject>, bool, fn(&AnyObject) -> Press);

/// Turns on the commands that can do something now, giving them their
/// handlers the first time.
fn set_commands(now: &Now) -> Option<()> {
    let status = &now.status;
    let class = AnyClass::get(c"MPRemoteCommandCenter")?;
    // SAFETY: a class method that returns the shared center.
    let center: Retained<AnyObject> = unsafe { msg_send![class, sharedCommandCenter] };
    // Skip buttons only stand where there's nothing to move on to.
    let skip = status.seekable && !status.next && !status.previous;
    // SAFETY: each is a property holding an MPRemoteCommand (or a subclass of it).
    let commands: [Command; 9] = unsafe {
        [
            (msg_send![&*center, playCommand], true, |_| Press::Play),
            (msg_send![&*center, pauseCommand], true, |_| Press::Pause),
            (msg_send![&*center, togglePlayPauseCommand], true, |_| Press::Toggle),
            (msg_send![&*center, stopCommand], true, |_| Press::Stop),
            (msg_send![&*center, nextTrackCommand], status.next, |_| Press::Next),
            (msg_send![&*center, previousTrackCommand], status.previous, |_| Press::Previous),
            (msg_send![&*center, skipForwardCommand], skip, |e| Press::Skip(seconds(e, "interval"))),
            (msg_send![&*center, skipBackwardCommand], skip, |e| Press::Skip(-seconds(e, "interval"))),
            (msg_send![&*center, changePlaybackPositionCommand], status.seekable && status.length.is_some(), |e| Press::Seek(seconds(e, "positionTime"))),
        ]
    };
    let first = !LISTENING.replace(true);
    for (i, (command, enabled, press)) in commands.iter().enumerate() {
        // SAFETY: MPRemoteCommand's own methods. The handler's status is an
        // NSInteger, 0 for success; the center keeps the handler for good.
        unsafe {
            if first {
                if matches!(i, 6 | 7) {
                    let every = NSArray::from_retained_slice(&[NSNumber::new_i64(SKIP_SECONDS)]);
                    let _: () = msg_send![&**command, setPreferredIntervals: &*every];
                }
                let press = *press;
                let handler = RcBlock::new(move |event: NonNull<AnyObject>| -> isize {
                    pressed(press(event.as_ref()));
                    0
                });
                let _: Retained<AnyObject> = msg_send![&**command, addTargetWithHandler: &*handler];
            }
            let _: () = msg_send![&**command, setEnabled: *enabled];
        }
    }
    Some(())
}

/// A command event's time in ms.
fn seconds(event: &AnyObject, property: &str) -> i64 {
    // SAFETY: only called for the events that have these `NSTimeInterval`s.
    let seconds: f64 = unsafe { if property == "interval" { msg_send![event, interval] } else { msg_send![event, positionTime] } };
    (seconds * 1000.0) as i64
}
