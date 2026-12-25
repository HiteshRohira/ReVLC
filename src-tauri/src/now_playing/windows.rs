//! SystemMediaTransportControls: the media flyout, media keys and headset
//! buttons. Each window has controls of its own; only the ones of the window
//! that has the turn are switched on.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, PlaybackPositionChangeRequestedEventArgs, SystemMediaTransportControls,
    SystemMediaTransportControlsButton as Button, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Storage::Streams::{DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;
use windows::core::{HSTRING, Result, factory, w};

use super::{Now, Press, SKIP_SECONDS, pressed};

/// Windows doesn't move the position by itself; Microsoft asks for it every
/// five seconds or so. It goes along with a state change that comes anyway.
pub const REFRESH: Option<Duration> = Some(Duration::from_secs(5));

/// Names the process after the installer's shortcut, so the media flyout
/// shows ReVLC's name and icon rather than "Unknown app".
pub fn name_app() {
    // SAFETY: a NUL-terminated string.
    unsafe { windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(w!("app.revlc").as_ptr()) };
}

pub fn load() -> std::result::Result<(), String> {
    Ok(())
}

struct Controls {
    controls: SystemMediaTransportControls,
    on: bool,
    /// The cover shown last, which isn't sent again.
    cover: Option<Arc<Vec<u8>>>,
    /// What the text shown last says.
    text: Option<(String, Option<String>, Option<String>, bool)>,
}

thread_local! {
    /// Each window's controls, by label. Main thread only.
    static CONTROLS: RefCell<HashMap<String, Controls>> = RefCell::default();
}

/// Shows `now`, on the main thread, which owns the window the controls are for.
pub fn show(app: &AppHandle, now: Now) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(hwnd) = handle.get_window(&now.status.label).and_then(|w| w.hwnd().ok()) else { return };
        CONTROLS.with(|all| {
            let mut all = all.borrow_mut();
            forget_closed(&mut all, &handle);
            for (label, other) in all.iter_mut() {
                if *label != now.status.label {
                    other.switch_off();
                }
            }
            let mine = match all.entry(now.status.label.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => Ok(e.into_mut()),
                std::collections::hash_map::Entry::Vacant(e) => Controls::new(HWND(hwnd.0)).map(|c| e.insert(c)),
            };
            if let Err(e) = mine.and_then(|c| c.show(&now)) {
                eprintln!("revlc: could not update the media controls: {e}");
            }
        });
    });
}

pub fn clear(app: &AppHandle) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        CONTROLS.with(|all| {
            let mut all = all.borrow_mut();
            forget_closed(&mut all, &handle);
            all.values_mut().for_each(Controls::switch_off);
        });
    });
}

/// Switches off the controls of windows that have closed: Windows would go on
/// showing them, with what played last, until the app quits.
fn forget_closed(all: &mut HashMap<String, Controls>, app: &AppHandle) {
    all.retain(|label, controls| {
        let open = app.get_window(label).is_some();
        if !open {
            controls.switch_off();
        }
        open
    });
}

impl Controls {
    fn new(window: HWND) -> Result<Self> {
        let interop = factory::<SystemMediaTransportControls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: a live window of this process, on its own thread.
        let controls: SystemMediaTransportControls = unsafe { interop.GetForWindow(window) }?;
        controls.ButtonPressed(&TypedEventHandler::<SystemMediaTransportControls, SystemMediaTransportControlsButtonPressedEventArgs>::new(
            |_, args| {
                let press = match args.ok()?.Button()? {
                    Button::Play => Press::Play,
                    Button::Pause => Press::Pause,
                    Button::Stop => Press::Stop,
                    Button::Next => Press::Next,
                    Button::Previous => Press::Previous,
                    Button::FastForward => Press::Skip(SKIP_SECONDS * 1000),
                    Button::Rewind => Press::Skip(-SKIP_SECONDS * 1000),
                    _ => return Ok(()),
                };
                pressed(press);
                Ok(())
            },
        ))?;
        controls.PlaybackPositionChangeRequested(
            &TypedEventHandler::<SystemMediaTransportControls, PlaybackPositionChangeRequestedEventArgs>::new(|_, args| {
                pressed(Press::Seek(args.ok()?.RequestedPlaybackPosition()?.Duration / 10_000));
                Ok(())
            }),
        )?;
        Ok(Self { controls, on: false, cover: None, text: None })
    }

    fn switch_off(&mut self) {
        if !std::mem::take(&mut self.on) {
            return;
        }
        (self.cover, self.text) = (None, None);
        // The window may have gone; these work without it.
        let _ = self.controls.SetPlaybackStatus(MediaPlaybackStatus::Closed);
        let _ = self.controls.DisplayUpdater().and_then(|d| {
            d.ClearAll()?;
            d.Update()
        });
        let _ = self.controls.SetIsEnabled(false);
    }

    fn show(&mut self, now: &Now) -> Result<()> {
        // Before anything that can fail, so it's switched off again even then.
        self.on = true;
        let (controls, status) = (&self.controls, &now.status);
        controls.SetIsEnabled(true)?;
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsStopEnabled(true)?;
        controls.SetIsNextEnabled(status.next)?;
        controls.SetIsPreviousEnabled(status.previous)?;
        // Skipping only stands where there's nothing to move on to.
        let skip = status.seekable && !status.next && !status.previous;
        controls.SetIsFastForwardEnabled(skip)?;
        controls.SetIsRewindEnabled(skip)?;
        controls.SetPlaybackStatus(if status.playing { MediaPlaybackStatus::Playing } else { MediaPlaybackStatus::Paused })?;
        controls.SetPlaybackRate(status.speed)?;

        let ms = |ms: i64| TimeSpan { Duration: ms * 10_000 };
        let timeline = SystemMediaTransportControlsTimelineProperties::new()?;
        if let Some(length) = status.length {
            let position = status.position_at(Instant::now()).clamp(0, length);
            timeline.SetStartTime(ms(0))?;
            timeline.SetEndTime(ms(length))?;
            timeline.SetPosition(ms(position))?;
            // Where it can be dragged to: nowhere else, if it can't be.
            timeline.SetMinSeekTime(ms(if status.seekable { 0 } else { position }))?;
            timeline.SetMaxSeekTime(ms(if status.seekable { length } else { position }))?;
        }
        controls.UpdateTimelineProperties(&timeline)?;

        let text = (now.title.clone(), now.artist.clone(), now.album.clone(), status.video);
        let same_cover = match (&self.cover, &now.cover) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        if self.text.as_ref() == Some(&text) && same_cover {
            return Ok(());
        }
        let display = controls.DisplayUpdater()?;
        display.ClearAll()?;
        let (title, artist) = (HSTRING::from(&now.title), HSTRING::from(now.artist.as_deref().unwrap_or_default()));
        if status.video {
            display.SetType(MediaPlaybackType::Video)?;
            let video = display.VideoProperties()?;
            video.SetTitle(&title)?;
            video.SetSubtitle(&artist)?;
        } else {
            display.SetType(MediaPlaybackType::Music)?;
            let music = display.MusicProperties()?;
            music.SetTitle(&title)?;
            music.SetArtist(&artist)?;
            music.SetAlbumTitle(&HSTRING::from(now.album.as_deref().unwrap_or_default()))?;
        }
        if let Some(cover) = &now.cover {
            display.SetThumbnail(&picture(cover)?)?;
        }
        display.Update()?;
        (self.text, self.cover) = (Some(text), now.cover.clone());
        Ok(())
    }
}

/// A JPEG in memory, as the kind of stream Windows reads thumbnails from.
fn picture(jpeg: &[u8]) -> Result<RandomAccessStreamReference> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(jpeg)?;
    // To memory, so there's nothing to wait for on the main thread.
    writer.StoreAsync()?.join()?;
    // Or closing the writer closes the stream.
    writer.DetachStream()?;
    stream.Seek(0)?;
    RandomAccessStreamReference::CreateFromStream(&stream)
}
