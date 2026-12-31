//! Sound and subtitles moved earlier or later, while the picture plays on.
//!
//! To play something earlier than the picture, libVLC has to read further
//! ahead, by that much. Set while playing, its own way to get there is to have
//! everything due later: the picture and sound stand still until it has read
//! that far. And it never takes that back: with the delay gone, the clock runs
//! ahead of the picture by as much, and each seek stands still for as long.
//!
//! So, right before libVLC takes a new delay (see [`on_input`]):
//!
//! - when it's about to read further ahead, what it plays is made due earlier
//!   by as much. The two cancel out: it only reads faster for a moment.
//! - when it's about to forget how far ahead it reads, it's given an empty
//!   file to play along that asks for just that. A file added while playing
//!   disturbs nothing, but can't be taken away again until the video closes.
//!   So while a delay keeps changing, as when its slider is dragged, that waits,
//!   and the time libVLC gives is put right (see [`Clock`]).

use std::path::PathBuf;
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use super::*;

/// The empty file's name starts with this.
const FILE: &str = "revlc-ahead-";

/// What's left alone, in µs: a clock this far off can't be seen, and small
/// steps would each add a file.
const SLACK: i64 = 100_000;

/// Changes that come sooner after one another than this are one.
const TOGETHER: Duration = Duration::from_millis(500);

/// libVLC takes no more than this from a file, in µs (INPUT_PTS_DELAY_MAX).
const MOST: i64 = 60_000_000;

/// input_Control.
pub(super) type InputControl = unsafe extern "C" fn(*mut c_void, c_int, ...) -> c_int;

// What input_Control is asked, the same in every libVLC 3.0.
const ADD_SLAVE: c_int = 36;
const GET_PCR_SYSTEM: c_int = 46;
const MODIFY_PCR_SYSTEM: c_int = 47;

/// How far ahead of the picture the time libVLC gives is, in µs, and the
/// thread it's given on. Where a seek is asked for, it gives the time asked for.
#[derive(Default)]
pub(super) struct Clock(Mutex<(Option<ThreadId>, i64)>);

impl Clock {
    pub(super) fn ahead(&self) -> i64 {
        let (reader, ahead) = *self.0.lock().unwrap_or_else(|e| e.into_inner());
        if reader == Some(std::thread::current().id()) { ahead } else { 0 }
    }
}

/// What the callback on the input reads; freed after the player.
pub(super) struct Delays {
    instance: Arc<Instance>,
    clock: Arc<Clock>,
    now: Mutex<Now>,
    /// Empty files that couldn't be deleted yet: Windows doesn't while they're open.
    left: Mutex<Vec<PathBuf>>,
    /// Loads the plugins that opening one needs.
    loading: std::sync::Once,
}

/// About the media that's playing.
#[derive(Default)]
struct Now {
    generation: Option<u64>,
    /// The thread that reads it.
    reader: Option<ThreadId>,
    /// When a delay was last set.
    changed: Option<Instant>,
    /// How far ahead its files ask to read, in µs.
    files: i64,
    /// One of them comes at its own pace, like live TV.
    live: bool,
    /// The same for the empty files added.
    added: i64,
    adding: Option<Adding>,
    /// How far ahead libVLC really reads, when it last said.
    ahead: i64,
    /// There's something left to do for the last change.
    unsettled: bool,
    /// An empty file couldn't be added.
    failed: bool,
}

struct Adding {
    file: PathBuf,
    ahead: i64,
    /// How many files were open before.
    open: usize,
    /// "file-caching", to put back.
    caching: i64,
}

impl Delays {
    pub(super) fn new(instance: Arc<Instance>, clock: Arc<Clock>) -> Self {
        Self { instance, clock, now: Mutex::default(), left: Mutex::default(), loading: std::sync::Once::new() }
    }

    /// Follows the delays of `input`, which plays the media `generation`.
    /// To be called before the first one is set.
    pub(super) fn follow(&self, input: *mut c_void, generation: u64) {
        let mut now = self.now.lock().unwrap_or_else(|e| e.into_inner());
        if self.instance.core.input_control.is_some() && now.generation != Some(generation) {
            if let Some(adding) = now.adding.take() {
                self.left.lock().unwrap_or_else(|e| e.into_inner()).push(adding.file);
            }
            self.delete_left();
            *now = Now { generation: Some(generation), ..Now::default() };
            // SAFETY: this outlives the player, and so its inputs.
            unsafe { (self.instance.core.var_add_callback)(input, c"intf-event".as_ptr(), on_input, self as *const Self as *mut c_void) };
        }
    }

    /// libVLC is about to take the delays that are set (`changing`), or has.
    /// Only the thread that reads the files may look at them, and only it
    /// says the former. The position is also sent from where a seek is asked for.
    fn settle(&self, input: *mut c_void, changing: bool) {
        let Some(control) = self.instance.core.input_control else { return };
        let mut now = self.now.lock().unwrap_or_else(|e| e.into_inner());
        let thread = std::thread::current().id();
        if !changing && now.reader != Some(thread) {
            return;
        }
        now.reader = Some(thread);
        if !changing {
            self.put_time_right(input);
            if !now.unsettled && now.adding.is_none() {
                return;
            }
        }
        // Set again by what's added below: that's no change.
        let again = changing && now.adding.is_some();
        self.finish_adding(input, &mut now, !changing);
        let resting = now.changed.is_none_or(|at| at.elapsed() >= TOGETHER);
        if changing && !again {
            now.changed = Some(Instant::now());
        }
        if now.adding.is_none() {
            (_, now.files, now.live) = self.files(input);
        }
        let earliest = self.int(input, c"audio-delay").min(self.int(input, c"spu-delay"));
        let early = (-earliest).max(0);
        if early > 0 {
            // An empty file is only added once this is taken back.
            self.loading.call_once(|| self.instance.load_for_delays());
        }
        // How far ahead it'll say it reads, and how far it does.
        let says = now.files.max(now.added) + early;
        let (mut origin, mut ahead) = (0i64, 0i64);
        // It can't tell while it fills up, as after a seek.
        let known = unsafe { control(input, GET_PCR_SYSTEM, &mut origin as *mut i64, &mut ahead as *mut i64) } == 0;
        if known {
            now.ahead = ahead;
        }
        let over = now.ahead - says;
        *self.clock.0.lock().unwrap_or_else(|e| e.into_inner()) = (Some(thread), over.max(0));
        now.unsettled = !known;
        // What's live isn't there to read yet, so that has to be waited for.
        if known && changing && over < 0 && !now.live {
            // The first moves nothing: only the difference between two counts.
            // It's in the time that passes, which is less at a higher speed.
            let mut speed = 0;
            unsafe { (self.instance.core.var_get)(input, c"rate".as_ptr(), VAR_FLOAT, &mut speed) };
            let speed = f32::from_bits(speed as u32) as f64;
            let by = over as f64 / if speed > 0.0 { speed } else { 1.0 };
            for to in [0, by as i64] {
                unsafe { control(input, MODIFY_PCR_SYSTEM, 0 as c_int, to) };
            }
        }
        now.ahead = now.ahead.max(says);
        if known && over >= SLACK && now.adding.is_none() && !now.failed {
            if resting {
                self.add(control, input, &mut now, (ahead - early).min(MOST));
            } else {
                now.unsettled = true;
            }
        }
    }

    /// Once libVLC has given the time: takes off what it's ahead.
    fn put_time_right(&self, input: *mut c_void) {
        const SET_VALUE: c_int = 0x13;
        let (ahead, Some(change)) = (self.clock.ahead(), self.instance.core.var_change) else { return };
        if ahead > 0 {
            let mut time = (self.int(input, c"time") - ahead).max(0);
            unsafe { change(input, c"time".as_ptr(), SET_VALUE, &mut time, std::ptr::null_mut()) };
        }
    }

    /// Has libVLC open an empty file that asks to be read `ahead`, and then
    /// take the delays again: it only looks at what files ask for then.
    fn add(&self, control: InputControl, input: *mut c_void, now: &mut Now, ahead: i64) {
        let Some((trigger, file)) = self.instance.core.var_trigger.zip(empty_file()) else {
            now.failed = true;
            return;
        };
        let mut caching = 0i64;
        // var_Inherit writes any kind of value there.
        unsafe { (self.instance.core.inherit_psz)(input, c"file-caching".as_ptr(), VAR_INTEGER, (&raw mut caching).cast()) };
        self.instance.set_var(input, "file-caching", &Var::Int((ahead + 999) / 1000));
        // Says what's in it: left to find out, libVLC tries some thirty plugins
        // first, and gives no new time meanwhile.
        let uri = cstr(&crate::playlist_file::file_uri(&file.to_string_lossy()).replacen("file://", "file/ts://", 1));
        // As a subtitle file, not chosen, without a notice or a look at its name.
        unsafe {
            control(input, ADD_SLAVE, 0 as c_int, uri.as_ptr(), 0 as c_int, 0 as c_int, 0 as c_int);
            trigger(input, c"spu-delay".as_ptr());
        }
        now.adding = Some(Adding { file, ahead, open: self.files(input).0, caching });
    }

    /// Notes that the empty file has been opened, or with `last` that it can't be.
    fn finish_adding(&self, input: *mut c_void, now: &mut Now, last: bool) {
        let Some(adding) = &now.adding else { return };
        let opened = self.files(input).0 > adding.open;
        if !opened && !last {
            return;
        }
        self.instance.set_var(input, "file-caching", &Var::Int(adding.caching));
        if std::fs::remove_file(&adding.file).is_err() {
            self.left.lock().unwrap_or_else(|e| e.into_inner()).push(adding.file.clone());
        }
        if opened {
            now.added = adding.ahead;
        }
        now.failed = !opened;
        now.adding = None;
    }

    /// How many files are playing, how far ahead they ask to be read, in µs,
    /// and whether one of them comes at its own pace.
    fn files(&self, input: *mut c_void) -> (usize, i64, bool) {
        const CAN_CONTROL_PACE: c_int = 0x003;
        const GET_PTS_DELAY: c_int = 0x101;
        let Some((control, _)) = self.instance.core.reread else { return (0, 0, false) };
        let (open, ahead, live) = (std::cell::Cell::new(0), std::cell::Cell::new(0), std::cell::Cell::new(false));
        self.instance.each_child_of(input, "input source", |source| {
            open.set(open.get() + 1);
            self.instance.each_child_of(source, "demux", |demux| {
                let mut asks = 0i64;
                if unsafe { demux_control(control, demux, GET_PTS_DELAY, [&raw mut asks as i64, 0]) } == 0 {
                    ahead.set(ahead.get().max(asks.min(MOST)));
                }
                let mut paced = true;
                if unsafe { demux_control(control, demux, CAN_CONTROL_PACE, [&raw mut paced as i64, 0]) } == 0 && !paced {
                    live.set(true);
                }
            });
        });
        (open.get(), ahead.get(), live.get())
    }

    fn delete_left(&self) {
        for file in self.left.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            let _ = std::fs::remove_file(file);
        }
    }

    fn int(&self, input: *mut c_void, name: &CStr) -> i64 {
        let mut value = 0;
        unsafe { (self.instance.core.var_get)(input, name.as_ptr(), VAR_INTEGER, &mut value) };
        value
    }
}

impl Drop for Delays {
    fn drop(&mut self) {
        if let Some(adding) = self.now.get_mut().unwrap_or_else(|e| e.into_inner()).adding.take() {
            self.left.get_mut().unwrap_or_else(|e| e.into_inner()).push(adding.file);
        }
        self.delete_left();
    }
}

/// Called right before libVLC takes a delay that was set, and about four times
/// a second with the position.
unsafe extern "C" fn on_input(input: *mut c_void, _: *const c_char, _: i64, event: i64, data: *mut c_void) -> c_int {
    // INPUT_EVENT_POSITION, INPUT_EVENT_AUDIO_DELAY and INPUT_EVENT_SUBTITLE_DELAY.
    // vlc_value_t is a union, and only its int is set.
    let changing = match event as i32 {
        3 => false,
        16 | 17 => true,
        _ => return 0,
    };
    // SAFETY: see `follow`.
    unsafe { &*(data as *const Delays) }.settle(input, changing);
    0
}

/// A new file of a few empty MPEG-TS packets: libVLC opens it, and finds no
/// tracks in it.
fn empty_file() -> Option<PathBuf> {
    static MADE: AtomicU64 = AtomicU64::new(0);
    let mut packet = [0xff; 188];
    packet[..4].copy_from_slice(&[0x47, 0x1f, 0xff, 0x10]);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
    let file = std::env::temp_dir().join(format!("{FILE}{}-{now}-{}.ts", std::process::id(), MADE.fetch_add(1, Ordering::Relaxed)));
    let mut out = std::fs::File::create_new(&file).ok()?;
    std::io::Write::write_all(&mut out, &packet.repeat(8)).ok()?;
    Some(file)
}

/// Whether a file libVLC lists as playing along is one of these.
pub(super) fn is_empty_file(uri: &str) -> bool {
    uri.rsplit('/').next().is_some_and(|name| name.starts_with(FILE))
}
