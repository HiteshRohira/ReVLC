//! Drawing visualisations with libVLC 3.
//!
//! A visualiser is an audio filter that opens a video output of its own (or
//! an OpenGL surface) and draws there. VLC picks it with variables on the
//! audio output: "audio-visual" names the module and "effect-list" the effect
//! of the "visual" one; setting "visual" fills in both and rebuilds the
//! filters of what's playing, so changing it needs no reopening.
//!
//! It must never run along with video: both would want ReVLC's one video
//! view, and the one that comes second opens a window of its own. So every
//! media starts without one, and it's added once the media turns out to have
//! only sound.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::*;

/// How long a visualiser gets to start before it counts as not working.
const STARTING: Duration = Duration::from_millis(1500);

/// A player's visualiser.
#[derive(Default)]
pub(super) struct Visual {
    state: Mutex<VisualState>,
    /// The audio output has been told to show one.
    on: AtomicBool,
    /// One may still be running after being turned off: libVLC only rebuilds
    /// the filters with the next sound, so not while paused.
    lingering: AtomicBool,
    /// The window libVLC draws in.
    #[cfg(windows)]
    hwnd: std::sync::atomic::AtomicIsize,
}

#[derive(Default)]
struct VisualState {
    /// The user's choice.
    chosen: Visualisation,
    /// What the audio output has been told to show.
    shown: Visualisation,
    since: Option<Instant>,
    /// The size an OpenGL one was started at, and the window's size when last looked at.
    size: (i32, i32),
    seen: (i32, i32),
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

    /// Starts new media without a visualiser. Called once the last media has
    /// stopped and before the next one starts.
    pub(super) fn reset_visualisation(&self) {
        let mut state = self.visual_state();
        if state.shown == Visualisation::Off {
            return;
        }
        state.shown = Visualisation::Off;
        self.visual.on.store(false, Ordering::Release);
        // Not "visual": there are no filters to rebuild.
        let none = cstr("none");
        self.each_child("audio output", |aout| self.set_var(aout, "audio-visual", &Var::Str(&none)));
    }

    /// Whether what's playing has sound and no video. Only told once it
    /// plays: some streams (HLS, say) list their tracks one by one at first.
    fn sound_only(&self) -> bool {
        matches!(self.state(), State::Playing | State::Paused)
            && self.time() > 0
            && self
                .with_tracks(|_, tracks| tracks.iter().any(|t| t.kind == 0) && !tracks.iter().any(|t| t.kind == 1))
                .unwrap_or(false)
    }

    /// Shows the chosen visualisation if what's playing can have one, or
    /// takes it away. Called as playback goes on; does nothing when off.
    pub(super) fn follow_visualisation(&self) {
        let mut state = self.visual_state();
        if state.chosen == Visualisation::Off && state.shown == Visualisation::Off {
            if self.visual.lingering.load(Ordering::Acquire) && !self.visualiser_running() {
                self.visual.lingering.store(false, Ordering::Release);
            }
            return;
        }
        let want = if state.chosen != Visualisation::Off && self.sound_only() && self.can_draw(state.chosen) {
            state.chosen
        } else {
            Visualisation::Off
        };
        let size = self.visual_window_size();
        // The OpenGL ones can't follow the window's size, so they're started
        // again once it has settled.
        let resized = want.uses_opengl() && state.size != size && state.seen == size;
        state.seen = size;
        if want == state.shown && !resized {
            return;
        }
        if want != state.shown {
            state.since = Some(Instant::now());
        }
        state.shown = want;
        state.size = size;
        if want != Visualisation::Off {
            self.visual.lingering.store(true, Ordering::Release);
        }
        self.visual.on.store(want != Visualisation::Off, Ordering::Release);
        let name = cstr(want.vlc_name());
        let module = cstr(if want == Visualisation::Off { "none" } else { want.module() });
        self.each_child("audio output", |aout| {
            if want.uses_opengl() {
                self.set_var(aout, &format!("{}-width", want.module()), &Var::Int(size.0.into()));
                self.set_var(aout, &format!("{}-height", want.module()), &Var::Int(size.1.into()));
            }
            if want == Visualisation::ProjectM
                && let Some(presets) = self.presets.as_deref()
            {
                self.set_var(aout, "projectm-preset-path", &Var::Str(presets));
            }
            // "visual" only works while there are audio filters; these are
            // for ones made later (the audio track was off, say).
            self.set_var(aout, "effect-list", &Var::Str(&name));
            self.set_var(aout, "audio-visual", &Var::Str(&module));
            self.set_var(aout, "visual", &Var::Str(&name));
        });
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

    #[cfg(windows)]
    fn visual_window_size(&self) -> (i32, i32) {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
        let mut rect = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: a window that has gone just makes the call fail.
        unsafe { GetClientRect(self.visual.hwnd.load(Ordering::Relaxed) as _, &mut rect) };
        ((rect.right - rect.left).max(1), (rect.bottom - rect.top).max(1))
    }

    #[cfg(not(windows))]
    fn visual_window_size(&self) -> (i32, i32) {
        (0, 0)
    }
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
