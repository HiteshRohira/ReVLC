//! Drawing visualisations with libVLC 3.
//!
//! A visualiser is an audio filter that opens a video output of its own (or
//! an OpenGL surface) and draws there. VLC picks it with variables on the
//! audio output: "audio-visual" names the module and "effect-list" the effect
//! of the "visual" one; setting "visual" fills in both and rebuilds the
//! filters of what's playing, so changing it needs no reopening.
//!
//! It must never run along with video: both would want ReVLC's one video
//! view, and the one that comes second opens a window of its own. So media
//! starts without one, and it's added once the media turns out to have only
//! sound. Rebuilding the filters throws away the sound libVLC has ready,
//! about a second of it, so sound files are recognised beforehand and start
//! with it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::*;

/// How long a visualiser gets to start before it counts as not working.
const STARTING: Duration = Duration::from_millis(1500);

/// Files libVLC seeks in exactly. (In an Ogg file or a variable-bitrate MP3
/// it can end up seconds away.)
const EXACT_SEEK: &[&str] = &["wav", "aif", "aiff", "flac", "m4a", "m4b"];

/// A player's visualiser.
#[derive(Default)]
pub(super) struct Visual {
    state: Mutex<VisualState>,
    /// The audio output has been told to show one.
    on: AtomicBool,
    /// One may still be running after being turned off: libVLC only rebuilds
    /// the filters with the next sound, so not while paused.
    lingering: AtomicBool,
    /// The player was stopped to start the next media: until that opens,
    /// it hasn't really stopped (see [`VlcEngine::free_visual_window`]).
    pub(super) switching: AtomicBool,
    /// The window libVLC draws in.
    #[cfg(windows)]
    hwnd: std::sync::atomic::AtomicIsize,
}

/// How the visualiser goes with media about to play.
#[derive(Clone, Copy, Default)]
pub(super) struct Start {
    /// Known to have sound and no video, so the chosen one can start with it.
    with_it: bool,
    /// See [`VisualState::exact_seek`].
    exact_seek: bool,
}

#[derive(Default)]
struct VisualState {
    /// The user's choice.
    chosen: Visualisation,
    /// What the audio output has been told to show.
    shown: Visualisation,
    since: Option<Instant>,
    /// It didn't start, and has been asked for again.
    retried: bool,
    /// A file on this computer, of a kind to seek in quickly and exactly.
    exact_seek: bool,
    /// The size an OpenGL one was started at (0 before the first), and the
    /// window's size when last looked at.
    size: (i32, i32),
    seen: (i32, i32),
    /// An OpenGL one has painted the window itself. Its last picture stays,
    /// and would show around a video that doesn't fill the window.
    painted: bool,
}

impl VlcEngine {
    fn visual_state(&self) -> MutexGuard<'_, VisualState> {
        self.visual.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The visualisations this libVLC can draw in ReVLC's video view, "off" first.
    pub(super) fn available_visualisations(&self) -> Vec<Visualisation> {
        Visualisation::ALL
            .into_iter()
            .filter(|&v| v == Visualisation::Off || self.can_draw(v))
            .collect()
    }

    fn can_draw(&self, v: Visualisation) -> bool {
        // libVLC 3 only gives these an OpenGL surface inside another
        // program's window on Windows.
        if v.uses_opengl() && !cfg!(windows) {
            return false;
        }
        let name = cstr(v.module());
        self.core.module_find.is_some_and(|find| unsafe { !find(name.as_ptr()).is_null() })
    }

    pub(super) fn choose_visualisation(&self, chosen: Visualisation) {
        let changed = std::mem::replace(&mut self.visual_state().chosen, chosen) != chosen;
        if changed {
            self.follow_visualisation();
        }
    }

    #[cfg(windows)]
    pub(super) fn set_visual_window(&self, hwnd: *mut c_void) {
        self.visual.hwnd.store(hwnd as isize, Ordering::Relaxed);
    }

    /// Looks at what's about to play. Reads a sound file on this computer
    /// for it, unless visualisations are off.
    pub(super) fn visual_start(&self, location: &str) -> Start {
        if location.contains("://") {
            return Start::default();
        }
        let path = Path::new(location);
        let chosen = self.visual_state().chosen;
        Start {
            with_it: chosen != Visualisation::Off
                && self.can_draw(chosen)
                && crate::library::has_ext(path, crate::library::AUDIO_EXTENSIONS)
                && self.is_sound_file(location),
            exact_seek: crate::library::has_ext(path, EXACT_SEEK),
        }
    }

    /// Whether the file has sound and no video. Gives up soon, as playing
    /// waits for it; the visualiser then comes in a moment later.
    fn is_sound_file(&self, path: &str) -> bool {
        const PARSE_LOCAL: c_int = 0;
        const PARSED_DONE: c_int = 4;
        const TIMEOUT_MS: c_int = 400;
        let c = path_cstr(path);
        // SAFETY: the media is released once, after its last use.
        unsafe {
            let media = (self.api.libvlc_media_new_path)(self.inst, c.as_ptr());
            if media.is_null() {
                return false;
            }
            let mut status = 0;
            if (self.api.libvlc_media_parse_with_options)(media, PARSE_LOCAL, TIMEOUT_MS) == 0 {
                let start = Instant::now();
                while status == 0 && start.elapsed() < Duration::from_millis(TIMEOUT_MS as u64) {
                    std::thread::sleep(Duration::from_millis(3));
                    status = (self.api.libvlc_media_get_parsed_status)(media);
                }
            }
            let sound = status == PARSED_DONE && self.with_tracks_of(media, only_sound);
            (self.api.libvlc_media_release)(media);
            sound
        }
    }

    /// Before a sound file starts with a visualisation, and before the player
    /// gets it: takes away the last video's output, which keeps the window
    /// until something without video is playing. The visualiser would have to
    /// be added after that, dropping a second of the song. Only stopping
    /// libVLC's player closes it.
    pub(super) fn free_visual_window(&self, start: Start) {
        self.visual.switching.store(false, Ordering::Release);
        if !start.with_it {
            return;
        }
        {
            let state = self.visual_state();
            // Any output is the visualiser's own, except that the OpenGL ones
            // have none: then it's from the one before, changed while paused.
            if state.shown == state.chosen && !state.chosen.uses_opengl() {
                return;
            }
        }
        let taken = std::cell::Cell::new(false);
        self.each_child("video output", |_| taken.set(true));
        if taken.get() {
            self.visual.switching.store(true, Ordering::Release);
            // Not with the lock held: closing the output can wait for the
            // main thread, which may be asking whether one is showing.
            let _closing = self.closing();
            // SAFETY: the player lives as long as the engine.
            unsafe { (self.api.libvlc_media_player_stop)(self.mp) };
        }
    }

    /// Starts new media with the chosen visualisation if it can, and
    /// otherwise without one. Called once the last media has stopped and
    /// before the next one starts.
    pub(super) fn reset_visualisation(&self, start: Start) {
        let mut state = self.visual_state();
        state.exact_seek = start.exact_seek;
        let want = if start.with_it { state.chosen } else { Visualisation::Off };
        if want != Visualisation::Off || state.shown != Visualisation::Off {
            self.show(&mut state, want, self.visual_window_size());
        }
        self.clear_window(&mut state);
    }

    /// Whether what's playing has sound and no video; `None` until it plays:
    /// some streams (HLS, say) list their tracks one by one at first.
    fn sound_only(&self) -> Option<bool> {
        if !matches!(self.state(), State::Playing | State::Paused) || self.time() <= 0 {
            return None;
        }
        // With the audio track switched off there's nothing to draw.
        Some(self.audio_track() >= 0 && self.with_tracks(|_, tracks| only_sound(tracks)).unwrap_or(false))
    }

    /// Shows the chosen visualisation if what's playing can have one, or
    /// takes it away. Called as playback goes on; does nothing when off.
    pub(super) fn follow_visualisation(&self) {
        let mut state = self.visual_state();
        // Once the one that painted has had the time to go.
        if self.state() == State::Playing && state.since.is_some_and(|t| t.elapsed() > STARTING / 3) {
            self.clear_window(&mut state);
        }
        if state.chosen == Visualisation::Off && state.shown == Visualisation::Off {
            if self.visual.lingering.load(Ordering::Acquire) && !self.visualiser_running() {
                self.visual.lingering.store(false, Ordering::Release);
            }
            return;
        }
        let want = if state.chosen == Visualisation::Off || !self.can_draw(state.chosen) {
            Visualisation::Off
        } else {
            match self.sound_only() {
                Some(true) => state.chosen,
                Some(false) => Visualisation::Off,
                None => return,
            }
        };
        let size = self.visual_window_size();
        // The OpenGL ones can't follow the window's size, so they're started
        // again once it has settled. A minimised window has none.
        let resized = size.is_some_and(|size| want.uses_opengl() && state.size != size && state.seen == size);
        state.seen = size.unwrap_or(state.seen);
        // One that started with the media can find the window still taken.
        let failed = want != Visualisation::Off
            && !state.retried
            && self.state() == State::Playing
            && state.since.is_some_and(|t| t.elapsed() > STARTING)
            && !self.visualiser_running();
        if want == state.shown && !resized && !failed {
            return;
        }
        self.show(&mut state, want, size);
        state.retried = failed;
        // The filters are rebuilt with the next sound, dropping what was
        // ready to play. Going back to where it was gets that again.
        if state.exact_seek && self.state() == State::Playing && self.seekable() {
            self.set_time(self.time());
        }
    }

    /// Tells the audio output what to show. What's playing changes at once;
    /// what hasn't started yet, starts with it.
    fn show(&self, state: &mut VisualState, want: Visualisation, size: Option<(i32, i32)>) {
        state.since = Some(Instant::now());
        state.retried = false;
        state.shown = want;
        state.painted |= want.uses_opengl();
        // Without a size (minimised), the last one is the best guess.
        state.size = size.unwrap_or(state.size);
        let size = state.size;
        if want != Visualisation::Off {
            self.visual.lingering.store(true, Ordering::Release);
        }
        self.visual.on.store(want != Visualisation::Off, Ordering::Release);
        let name = cstr(want.vlc_name());
        let module = cstr(if want == Visualisation::Off { "none" } else { want.module() });
        let prepare = |object: *mut c_void| {
            if want.uses_opengl() && size != (0, 0) {
                self.set_var(object, &format!("{}-width", want.module()), &Var::Int(size.0.into()));
                self.set_var(object, &format!("{}-height", want.module()), &Var::Int(size.1.into()));
            }
            if want == Visualisation::ProjectM
                && let Some(presets) = self.presets.as_deref()
            {
                self.set_var(object, "projectm-preset-path", &Var::Str(presets));
            }
            // "visual" only works while there are audio filters; these are
            // for ones made later (the audio track was off, say).
            self.set_var(object, "effect-list", &Var::Str(&name));
            self.set_var(object, "audio-visual", &Var::Str(&module));
        };
        // Stopping throws the audio output away. The next one takes these
        // from the player.
        prepare(self.mp);
        self.each_child("audio output", |aout| {
            prepare(aout);
            self.set_var(aout, "visual", &Var::Str(&name));
        });
    }

    /// Makes the window black again after an OpenGL visualiser.
    fn clear_window(&self, state: &mut VisualState) {
        if !state.painted || state.shown.uses_opengl() {
            return;
        }
        state.painted = false;
        #[cfg(windows)]
        {
            use windows_sys::Win32::Graphics::Gdi::InvalidateRect;
            // SAFETY: only asks for a repaint, by the window's own thread; a
            // window that has gone just makes the call fail.
            unsafe { InvalidateRect(self.visual.hwnd.load(Ordering::Relaxed) as _, std::ptr::null(), 1) };
        }
    }

    /// Whether there's a visualiser in the audio output.
    pub(super) fn visualiser_running(&self) -> bool {
        let running = std::cell::Cell::new(false);
        self.each_child("audio output", |aout| self.each_child_of(aout, "visualization", |_| running.set(true)));
        running.get()
    }

    /// Whether the picture is a visualisation, or about to be one.
    pub(super) fn is_visualising(&self) -> bool {
        self.visual.on.load(Ordering::Acquire)
            && (self.visualiser_running()
                || (self.state() == State::Playing && self.visual_state().since.is_some_and(|t| t.elapsed() < STARTING)))
    }

    /// Whether libVLC's video output, if it has one, is a visualiser's
    /// rather than the media's.
    pub(super) fn visual_output(&self) -> bool {
        self.visual.on.load(Ordering::Acquire) || (self.visual.lingering.load(Ordering::Acquire) && self.visualiser_running())
    }

    /// The window's size, unless it's minimised: Windows then makes it as
    /// small as a title bar.
    #[cfg(windows)]
    fn visual_window_size(&self) -> Option<(i32, i32)> {
        use windows_sys::Win32::Foundation::{HWND, RECT};
        use windows_sys::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetClientRect, IsIconic};
        let hwnd = self.visual.hwnd.load(Ordering::Relaxed) as HWND;
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a window that has gone just makes the call fail.
        unsafe {
            GetClientRect(hwnd, &mut rect);
            // Asked last, so a size from while it was being minimised isn't used.
            if IsIconic(GetAncestor(hwnd, GA_ROOT)) != 0 {
                return None;
            }
        }
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        (width > 0 && height > 0).then_some((width, height))
    }

    /// Only the OpenGL ones need it.
    #[cfg(not(windows))]
    fn visual_window_size(&self) -> Option<(i32, i32)> {
        None
    }
}

fn only_sound(tracks: &[&MediaTrack]) -> bool {
    tracks.iter().any(|t| t.kind == 0) && !tracks.iter().any(|t| t.kind == 1)
}

/// projectM's presets, which come with the bundled libVLC (VLC has none of
/// its own on Windows; projectM then only shows its logo). It opens them
/// with the old Windows file calls, which take no names outside the system's
/// code page, so such a folder is given by its short name.
pub(super) fn preset_dir(vlc_dir: Option<&Path>) -> Option<CString> {
    let dir = vlc_dir?.join("visualization");
    if !dir.is_dir() {
        return None;
    }
    #[cfg(windows)]
    let dir = short_path(&dir);
    Some(path_cstr(dir.to_str()?))
}

#[cfg(windows)]
fn short_path(path: &Path) -> PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    if path.as_os_str().is_ascii() {
        return path.to_path_buf();
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = [0u16; 1024];
    // SAFETY: both buffers are NUL-terminated and as long as said.
    let len = unsafe { GetShortPathNameW(wide.as_ptr(), short.as_mut_ptr(), short.len() as u32) } as usize;
    if len == 0 || len >= short.len() { path.to_path_buf() } else { std::ffi::OsString::from_wide(&short[..len]).into() }
}
