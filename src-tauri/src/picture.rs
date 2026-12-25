//! Where the picture is in the window: zoom, pan, crop and aspect ratio, and
//! which spot of the video is under the mouse.
//!
//! libVLC 3 fits the picture to its window or scales it from the middle;
//! it can't pan. But it crops to any rectangle while drawing, which costs
//! nothing and leaves hardware decoding alone. So a picture larger than the
//! window is a crop to the part the window has room for, which libVLC then
//! fits to the window, and panning moves that crop. Subtitles are drawn over
//! the result, so they stay put and in view (VLC's own zoom enlarges them
//! with the picture and pushes them off the edge).
//!
//! Everything is worked out again when the window, the video or a setting
//! changes, from the same rules libVLC places the picture by
//! (vout_display_PlacePicture in its src/video_output/display.c).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use serde::Serialize;

use crate::effects::{Effects, Transform};
use crate::kept::Look;
use crate::{Player, Res, Session, off_main};

/// Whether zoom and crop reach the screen. On Linux libVLC draws to memory
/// and GTK shows whole frames, fitted by their pixels (see surface_linux).
const PLACED_BY_VLC: bool = !cfg!(target_os = "linux");

/// How far zooming goes, as a multiple of the size it starts from.
const MIN_MAGNIFY: f64 = 0.25;
const MAX_MAGNIFY: f64 = 10.0;
/// What the zoom keys step through.
const STEPS: [f64; 16] = [0.25, 0.33, 0.5, 0.67, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];
/// Past the last step: this much at a time.
const STEP_BEYOND: f64 = 1.25;

/// A video track's shape, as libVLC reports it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    pub width: u32,
    pub height: u32,
    /// The width of a pixel over its height.
    pub sar: f64,
    /// libvlc_video_orient_t: how the stored picture is turned.
    pub orientation: i32,
}

/// A rectangle in fractions of something.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// What decides where the picture goes.
#[derive(Clone, Debug)]
pub struct Picture {
    /// The window's size in physical pixels, once known.
    window: (u32, u32),
    /// The video that shows, or `None` until it's known.
    source: Option<Source>,
    /// Turned or mirrored under Effects.
    transform: Transform,
    /// The chosen crop and aspect ratio, like "16:9".
    crop: Option<String>,
    aspect: Option<String>,
    /// VLC's zoom preset: 0 fits the window, 1 is the video's own size.
    zoom: f64,
    /// Zoomed in or out from there.
    magnify: f64,
    /// The spot of the picture in the middle of the window, when it's
    /// larger, in fractions of the (cropped, upright) picture.
    centre: (f64, f64),
    /// The crop and scale libVLC was last given.
    applied: Applied,
    /// It was ever given one, which its video output may still have.
    used: bool,
    /// What the UI was last told.
    told: Shown,
}

/// The crop geometry and the scale (0 fits the window).
type Applied = (Option<String>, f32);

/// What the UI needs to know about it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Shown {
    pub magnify: f64,
    /// The picture is larger than the window, so it can be moved.
    pub pannable: bool,
}

/// Where the picture goes, for one window size and video.
struct Layout {
    /// Window pixels per pixel of the video.
    scale: f64,
    /// The upright, cropped picture's size at scale 1.
    natural: (f64, f64),
    /// The user's crop, in fractions of the stored picture.
    cropped: Rect,
    /// How much of the cropped picture the window has room for, each way.
    room: (f64, f64),
    /// The middle of what's shown, in fractions of the cropped picture.
    centre: (f64, f64),
}

impl Default for Picture {
    fn default() -> Self {
        Self {
            window: (0, 0),
            source: None,
            transform: Transform::None,
            crop: None,
            aspect: None,
            zoom: 0.0,
            magnify: 1.0,
            centre: (0.5, 0.5),
            applied: (None, 0.0),
            used: false,
            told: Shown { magnify: 1.0, pannable: false },
        }
    }
}

/// "2.35:1" as whole numbers: libVLC reads ratios as integers only.
fn ratio(text: &str) -> Option<(u32, u32)> {
    let (a, b) = text.split_once(':')?;
    let (a, b) = (a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?);
    if !(a > 0.0 && b > 0.0 && a < 1e4 && b < 1e4) {
        return None;
    }
    let by = if a.fract() == 0.0 && b.fract() == 0.0 { 1.0 } else { 100.0 };
    Some(((a * by).round() as u32, (b * by).round() as u32)).filter(|r| r.0 > 0 && r.1 > 0)
}

/// A ratio as libVLC reads it. Anything else passes as it is.
pub fn vlc_ratio(text: &str) -> String {
    ratio(text).map_or_else(|| text.to_string(), |(a, b)| format!("{a}:{b}"))
}

/// The spot of the stored picture shown at `(x, y)` of the upright one, in
/// fractions (as libVLC's vout_display_SendMouseMovedDisplayCoordinates).
fn stored(orientation: i32, (x, y): (f64, f64)) -> (f64, f64) {
    match orientation {
        1 => (1.0 - x, y),
        2 => (x, 1.0 - y),
        3 => (1.0 - x, 1.0 - y),
        4 => (y, x),
        5 => (1.0 - y, x),
        6 => (y, 1.0 - x),
        7 => (1.0 - y, 1.0 - x),
        _ => (x, y),
    }
}

/// The spot of the video that VLC's transform filter shows at `(x, y)`
/// (its modules/video_filter/transform.c).
fn untransformed(transform: Transform, (x, y): (f64, f64)) -> (f64, f64) {
    match transform {
        Transform::None => (x, y),
        Transform::Rotate90 => (y, 1.0 - x),
        Transform::Rotate180 => (1.0 - x, 1.0 - y),
        Transform::Rotate270 => (1.0 - y, x),
        Transform::FlipHorizontal => (1.0 - x, y),
        Transform::FlipVertical => (x, 1.0 - y),
        Transform::Transpose => (y, x),
        Transform::AntiTranspose => (1.0 - y, 1.0 - x),
    }
}

/// The nearest rounding of a `w` × `h` region whose shape stays closest to
/// what was asked for, so the picture still fills the window: a pixel off
/// would show as a thin black line.
fn whole((w, h): (f64, f64), max: (u32, u32)) -> (u32, u32) {
    let mut best = (f64::MAX, (1, 1));
    for by in [0, -1, 1, -2, 2, -3, 3, -4, 4] {
        let rows = h.round() as i64 + by;
        let columns = (rows as f64 * w / h).round();
        if rows < 1 || rows > max.1 as i64 || columns < 1.0 || columns > max.0 as f64 {
            continue;
        }
        let off = (columns - rows as f64 * w / h).abs() / columns;
        if off < best.0 - 1e-9 {
            best = (off, (columns as u32, rows as u32));
        }
    }
    if best.0 == f64::MAX { ((w.round() as u32).clamp(1, max.0), (h.round() as u32).clamp(1, max.1)) } else { best.1 }
}

/// The width of a pixel over its height, once VLC's transform filter has
/// turned the picture. libVLC scales a picture on its side back to the size
/// the video has in pixels, in the same frame, and gives those another shape
/// to make up for it (ThreadChangeFilters in its video_output.c).
fn pixel_shape(source: Source, transform: Transform) -> f64 {
    if transform.sideways() { (source.height as f64 / source.width as f64).powi(2) / source.sar } else { source.sar }
}

impl Picture {
    fn layout(&self) -> Option<Layout> {
        let source = self.source.filter(|s| s.width > 0 && s.height > 0 && s.sar > 0.0)?;
        let window = (self.window.0 as f64, self.window.1 as f64);
        if window.0 < 1.0 || window.1 < 1.0 {
            return None;
        }
        let (w, h) = (source.width as f64, source.height as f64);
        let sar = self.aspect.as_deref().and_then(ratio).map_or(pixel_shape(source, self.transform), |(a, b)| a as f64 * h / (b as f64 * w));
        let (cw, ch) = match self.crop.as_deref().and_then(ratio) {
            Some((a, b)) => {
                let want = a as f64 / b as f64;
                if h * want / sar < w { (h * want / sar, h) } else { (w, w * sar / want) }
            }
            None => (w, h),
        };
        // Pixels that aren't square are stretched, never squeezed.
        let size = if sar >= 1.0 { (cw * sar, ch) } else { (cw, ch / sar) };
        let natural = if source.orientation >= 4 { (size.1, size.0) } else { size };
        let fit = (window.0 / natural.0).min(window.1 / natural.1);
        let scale = if self.zoom > 0.0 { self.zoom } else { fit } * self.magnify;
        // All of it, give or take a rounding error.
        let room = |window: f64, natural: f64| Some(window / (scale * natural)).filter(|&r| r < 0.9995).unwrap_or(1.0);
        let room = (room(window.0, natural.0), room(window.1, natural.1));
        let clamp = |c: f64, room: f64| c.clamp(room / 2.0, 1.0 - room / 2.0);
        Some(Layout {
            scale,
            natural,
            cropped: Rect { x: (1.0 - cw / w) / 2.0, y: (1.0 - ch / h) / 2.0, w: cw / w, h: ch / h },
            room,
            centre: (clamp(self.centre.0, room.0), clamp(self.centre.1, room.1)),
        })
    }

    pub fn shown(&self) -> Shown {
        Shown { magnify: self.magnify, pannable: self.layout().is_some_and(|l| l.room.0 < 1.0 || l.room.1 < 1.0) }
    }

    /// The crop and scale that show it.
    fn wanted(&self) -> Applied {
        let crop = self.crop.as_deref().map(vlc_ratio);
        let (Some(layout), Some(source)) = (self.layout(), self.source) else {
            // Fitted, for as long as its size isn't known.
            return (crop, (self.zoom * self.magnify) as f32);
        };
        if layout.room == (1.0, 1.0) {
            let plain = self.zoom == 0.0 && self.magnify == 1.0;
            return (crop, if plain { 0.0 } else { layout.scale as f32 });
        }
        let turned = source.orientation >= 4;
        let room = if turned { (layout.room.1, layout.room.0) } else { layout.room };
        let size = (source.width as f64, source.height as f64);
        let (w, h) = whole((room.0 * layout.cropped.w * size.0, room.1 * layout.cropped.h * size.1), (source.width, source.height));
        let (u, v) = stored(source.orientation, layout.centre);
        let at = |c: f64, from: f64, of: f64, size: f64, part: u32| ((from + c * of) * size - part as f64 / 2.0).round().clamp(0.0, size - part as f64) as u32;
        let x = at(u, layout.cropped.x, layout.cropped.w, size.0, w);
        let y = at(v, layout.cropped.y, layout.cropped.h, size.1, h);
        // What to cut from the left, top, right and bottom. libVLC's other
        // form, "WxH+X+Y", takes the size for the far corner (in 3.0).
        (Some(format!("{x}+{y}+{}+{}", source.width - x - w, source.height - y - h)), 0.0)
    }

    /// Zooms to `magnify`, keeping what's at `at` (in fractions of the
    /// window) where it is.
    fn magnify_to(&mut self, magnify: f64, at: (f64, f64)) {
        let before = self.layout();
        let magnify = if magnify.is_finite() { magnify.clamp(MIN_MAGNIFY, MAX_MAGNIFY) } else { 1.0 };
        // Passing the size it started from stops there, which is easy to miss otherwise.
        self.magnify = if (self.magnify - 1.0) * (magnify - 1.0) < 0.0 { 1.0 } else { magnify };
        let Some(before) = before else { return };
        let window = (self.window.0 as f64, self.window.1 as f64);
        let part = |l: &Layout| (window.0 / (l.scale * l.natural.0), window.1 / (l.scale * l.natural.1));
        let old = part(&before);
        self.centre = before.centre;
        if let Some(after) = self.layout() {
            let new = part(&after);
            self.centre = (before.centre.0 + (at.0 - 0.5) * (old.0 - new.0), before.centre.1 + (at.1 - 0.5) * (old.1 - new.1));
            if let Some(l) = self.layout() {
                self.centre = l.centre;
            }
        }
    }

    /// The next step from here, in or out.
    fn step(&self, by: i32) -> f64 {
        let last = STEPS[STEPS.len() - 1];
        if by > 0 {
            STEPS.into_iter().find(|&s| s > self.magnify * 1.001).unwrap_or(self.magnify * STEP_BEYOND)
        } else if self.magnify > last * STEP_BEYOND {
            self.magnify / STEP_BEYOND
        } else {
            STEPS.into_iter().rev().find(|&s| s < self.magnify * 0.999).unwrap_or(MIN_MAGNIFY)
        }
    }

    /// Moves the picture by fractions of the window.
    fn pan(&mut self, by: (f64, f64)) {
        let Some(l) = self.layout() else { return };
        if !by.0.is_finite() || !by.1.is_finite() {
            return;
        }
        self.centre = (l.centre.0 - by.0 * l.room.0, l.centre.1 - by.1 * l.room.1);
        if let Some(l) = self.layout() {
            self.centre = l.centre;
        }
    }

    /// The video's own pixel shown at `(x, y)` of the window (in fractions),
    /// or `None` beside the picture.
    fn pixel_at(&self, (x, y): (f64, f64)) -> Option<(i32, i32)> {
        let (l, source) = (self.layout()?, self.source?);
        let along = |at: f64, window: u32, natural: f64, room: f64, centre: f64| {
            let shown = room * natural * l.scale / window as f64;
            let spot = (at - (1.0 - shown) / 2.0) / shown;
            (0.0..1.0).contains(&spot).then_some(centre + (spot - 0.5) * room)
        };
        let u = along(x, self.window.0, l.natural.0, l.room.0, l.centre.0)?;
        let v = along(y, self.window.1, l.natural.1, l.room.1, l.centre.1)?;
        let (u, v) = stored(source.orientation, (u, v));
        let (u, v) = untransformed(self.transform, (l.cropped.x + u * l.cropped.w, l.cropped.y + v * l.cropped.h));
        Some(((u * source.width as f64) as i32, (v * source.height as f64) as i32))
    }

    /// The picture as it's really on screen, for finding what's under the mouse.
    fn on_screen(&self) -> Self {
        if PLACED_BY_VLC {
            return self.clone();
        }
        let square = |s: Source| Source { sar: pixel_shape(Source { sar: 1.0, ..s }, self.transform), ..s };
        Self { window: self.window, source: self.source.map(square), transform: self.transform, ..Self::default() }
    }

    /// Whether nothing about it depends on the window or the video.
    fn plain(&self) -> bool {
        self.zoom == 0.0 && self.magnify == 1.0
    }
}

/// A session's picture. Its lock is held while libVLC is told, so what the
/// main thread has to say is kept beside it.
#[derive(Default)]
pub struct SessionPicture {
    picture: Mutex<Picture>,
    /// The window's newest size (see [`packed`]), or 0 until it's known.
    window: AtomicU64,
    /// The picture is about to be worked out again, for that size.
    queued: AtomicBool,
}

fn packed((width, height): (u32, u32)) -> u64 {
    (width as u64) << 32 | height as u64
}

impl Session {
    /// The picture, for the window's size now.
    fn picture(&self) -> MutexGuard<'_, Picture> {
        let mut picture = self.picture.picture.lock().unwrap_or_else(|e| e.into_inner());
        let window = self.picture.window.load(Ordering::Acquire);
        picture.window = ((window >> 32) as u32, window as u32);
        picture
    }

    /// Changes the picture, then hands libVLC and the UI what's new. The
    /// lock is held throughout, so the last change is the one that shows.
    fn change_picture(&self, change: impl FnOnce(&mut Picture)) -> Shown {
        self.place_picture(change, false)
    }

    /// The same; `again` also sends what libVLC was already given.
    fn place_picture(&self, change: impl FnOnce(&mut Picture), again: bool) -> Shown {
        let mut picture = self.picture();
        change(&mut picture);
        let wanted = picture.wanted();
        picture.used |= wanted != (None, 0.0);
        let again = again && picture.used;
        if again || wanted.0 != picture.applied.0 {
            self.engine.set_crop(wanted.0.as_deref());
        }
        if again || wanted.1 != picture.applied.1 {
            self.engine.set_zoom(wanted.1);
        }
        picture.applied = wanted;
        let mut shown = picture.shown();
        shown.pannable &= PLACED_BY_VLC;
        if shown != picture.told {
            picture.told = shown;
            self.emit("player://picture", shown);
        }
        shown
    }

    /// The video on screen may be another one now, or another size. libVLC
    /// goes on with the last item's video output and its crop, and a new
    /// crop only reaches it once it belongs to the new item: whatever was
    /// sent before `new_output` may have been missed.
    pub fn picture_changed(&self, new_output: bool) {
        let plain = self.picture().plain();
        let source = if plain { None } else { self.engine.source() };
        let change = |p: &mut Picture| {
            if plain || source.is_some() {
                p.source = source;
            }
        };
        self.place_picture(change, new_output);
    }

    /// Another video opens, or none: the last one's size says nothing any more.
    pub fn picture_gone(&self) {
        self.change_picture(|p| p.source = None);
    }

    /// The picture was turned or mirrored under Effects.
    pub fn picture_turned(&self) {
        self.change_picture(|p| p.transform = self.effects().transform);
    }

    /// The window has a new size. Called on the main thread, which mustn't
    /// wait for libVLC, so the picture follows from another one.
    pub fn window_resized(self: &Arc<Self>, size: (u32, u32)) {
        // Minimised on Windows.
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        self.picture.window.store(packed(size), Ordering::Release);
        // While it's being changed, that may still be for the old size.
        let plain = self.picture.picture.try_lock().is_ok_and(|p| p.plain());
        if plain || self.picture.queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let session = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            // Before the size is read: a newer one queues another round.
            session.picture.queued.swap(false, Ordering::AcqRel);
            session.change_picture(|_| {});
        });
    }

    /// Goes from one video's `before` to another's `look` and `effects`.
    /// The new one's size follows with [`Self::picture_changed`].
    pub fn place_look(&self, before: &Look, look: &Look, effects: &Effects) {
        if look.aspect != before.aspect {
            self.engine.set_aspect_ratio(look.aspect.as_deref().map(vlc_ratio).as_deref());
        }
        self.change_picture(|p| {
            (p.aspect, p.crop) = (look.aspect.clone(), look.crop.clone());
            (p.zoom, p.transform) = (effects.zoom as f64, effects.transform);
            p.magnify = if PLACED_BY_VLC && look.magnify.is_finite() { look.magnify.clamp(MIN_MAGNIFY, MAX_MAGNIFY) } else { 1.0 };
            p.centre = look.centre;
        });
    }

    pub fn picture_shown(&self) -> Shown {
        let mut shown = self.picture().shown();
        shown.pannable &= PLACED_BY_VLC;
        shown
    }

    /// Zooms by one `step`, or by `factor`, around `at` of the window.
    pub fn zoom_by(&self, step: i32, factor: Option<f64>, at: (f64, f64)) -> Shown {
        let shown = self.change_picture(|p| {
            let to = factor.map_or_else(|| p.step(step), |f| p.magnify * f);
            p.magnify_to(to, at);
        });
        self.view_changed();
        shown
    }

    /// The user zoomed or moved the picture: part of what's kept for a video.
    fn view_changed(&self) {
        let (magnify, centre) = {
            let picture = self.picture();
            (picture.magnify, picture.centre)
        };
        self.adjusted(|look| (look.magnify, look.centre) = (magnify, centre));
    }

    /// Learns the window's size if it isn't known, and the video's.
    fn measure(&self, window: &tauri::Window) {
        let known = self.picture.window.load(Ordering::Acquire);
        if let Some(size) = window.inner_size().ok().filter(|s| s.width > 0 && s.height > 0) {
            // Unless it was resized meanwhile.
            let _ = self.picture.window.compare_exchange(known, packed((size.width, size.height)), Ordering::AcqRel, Ordering::Acquire);
        }
        let source = self.engine.source();
        let mut picture = self.picture();
        picture.source = source.or(picture.source);
    }
}

#[tauri::command]
pub async fn set_aspect_ratio(player: Player, ratio: Option<String>) -> Res {
    off_main(player, move |core| {
        core.engine.set_aspect_ratio(ratio.as_deref().map(vlc_ratio).as_deref());
        core.change_picture(|p| p.aspect = ratio.clone());
        core.adjusted(|look| look.aspect = ratio);
    })
    .await
}

#[tauri::command]
pub async fn set_crop(player: Player, geometry: Option<String>) -> Res {
    off_main(player, move |core| {
        core.change_picture(|p| p.crop = geometry.clone());
        core.adjusted(|look| look.crop = geometry);
    })
    .await
}

/// One of VLC's zoom presets, in the middle.
#[tauri::command]
pub async fn set_zoom(window: tauri::Window, player: Player, zoom: f32) -> Res {
    let zoom = crate::effects::zoom_preset(zoom);
    off_main(player, move |core| {
        core.measure(&window);
        core.change_picture(|p| (p.zoom, p.magnify, p.centre) = (zoom as f64, 1.0, (0.5, 0.5)));
        core.view_changed();
        core.update_effects(|e| e.zoom = zoom);
    })
    .await
}

/// Zooms in or out from the current size: by one step, or by `factor`.
/// `x` and `y` are the spot of the window that stays put, in fractions.
#[tauri::command]
pub async fn zoom_picture(window: tauri::Window, player: Player, step: i32, factor: Option<f64>, x: Option<f64>, y: Option<f64>) -> Result<Shown, String> {
    if !PLACED_BY_VLC {
        return Err("Zooming in isn't available on Linux yet".into());
    }
    off_main(player, move |core| {
        core.measure(&window);
        let at = (x.unwrap_or(0.5).clamp(0.0, 1.0), y.unwrap_or(0.5).clamp(0.0, 1.0));
        core.zoom_by(step, factor, at)
    })
    .await
}

/// Moves a picture larger than the window, by fractions of the window.
#[tauri::command]
pub async fn pan_picture(player: Player, dx: f64, dy: f64) -> Res {
    off_main(player, move |core| {
        core.change_picture(|p| p.pan((dx, dy)));
        core.view_changed();
    })
    .await
}

/// Points at a disc menu, at `x` and `y` of the window in fractions, and
/// with `click` chooses the button there. As in VLC, pointing highlights it.
#[tauri::command]
pub async fn menu_pointer(window: tauri::Window, player: Player, x: f64, y: f64, click: bool) -> Res {
    off_main(player, move |core| {
        core.measure(&window);
        let at = core.picture().on_screen().pixel_at((x, y));
        if let Some((x, y)) = at {
            core.engine.menu_pointer(x, y, click);
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picture(window: (u32, u32), width: u32, height: u32, sar: f64) -> Picture {
        Picture { window, source: Some(Source { width, height, sar, orientation: 0 }), ..Picture::default() }
    }

    /// The size and place of the part that shows.
    fn crop_of(p: &Picture) -> (u32, u32, u32, u32) {
        let (text, source) = (p.wanted().0.expect("a crop"), p.source.unwrap());
        let n: Vec<u32> = text.split('+').map(|n| n.parse().unwrap()).collect();
        (source.width - n[0] - n[2], source.height - n[1] - n[3], n[0], n[1])
    }

    #[test]
    fn ratios_become_whole_numbers() {
        assert_eq!(vlc_ratio("16:9"), "16:9");
        assert_eq!(vlc_ratio("2.35:1"), "235:100");
        assert_eq!(vlc_ratio("10x20+1+2"), "10x20+1+2");
        assert_eq!(ratio("0:1"), None);
    }

    #[test]
    fn presets_scale_until_the_picture_outgrows_the_window() {
        let mut p = picture((1280, 720), 1920, 1080, 1.0);
        assert_eq!(p.wanted(), (None, 0.0));
        p.crop = Some("2.35:1".into());
        assert_eq!(p.wanted(), (Some("235:100".into()), 0.0));
        p.crop = None;
        p.zoom = 0.5;
        assert_eq!(p.wanted(), (None, 0.5));
        assert!(!p.shown().pannable);
        // At its own size the window has room for two thirds of it.
        p.zoom = 1.0;
        assert_eq!(crop_of(&p), (1280, 720, 320, 180));
        assert!(p.shown().pannable);
    }

    #[test]
    fn zooming_keeps_the_spot_under_the_pointer() {
        let mut p = picture((1000, 500), 2000, 1000, 1.0);
        let at = (0.25, 0.75);
        let spot = p.pixel_at(at).unwrap();
        for magnify in [1.5, 4.0, 2.0] {
            p.magnify_to(magnify, at);
            let now = p.pixel_at(at).unwrap();
            assert!((now.0 - spot.0).abs() <= 2 && (now.1 - spot.1).abs() <= 2, "{now:?} not {spot:?} at {magnify}×");
        }
        // Going past the fitted size stops at it.
        p.magnify_to(0.97, at);
        assert_eq!(p.wanted(), (None, 0.0));
    }

    #[test]
    fn panning_stops_at_the_edges_and_keeps_the_size() {
        let mut p = picture((1280, 720), 1920, 1080, 1.0);
        p.magnify_to(2.0, (0.5, 0.5));
        let (w, h, ..) = crop_of(&p);
        // Drawn right by a tenth of the window: a tenth less of the left is cut.
        let before = crop_of(&p).2;
        p.pan((0.1, 0.0));
        assert!((before as i32 - crop_of(&p).2 as i32 - 96).abs() <= 1);
        p.pan((5.0, -5.0));
        assert_eq!(crop_of(&p), (w, h, 0, 1080 - h));
        // Straight back, not first through what was past the edge.
        p.pan((-0.1, 0.0));
        assert!((crop_of(&p).2 as i32 - 96).abs() <= 1);
    }

    #[test]
    fn the_part_shown_has_the_windows_shape() {
        for window in [(1280, 720), (1511, 947), (3024, 1890), (800, 1200)] {
            for magnify in [1.1, 1.75, 3.0, 9.0] {
                let mut p = picture(window, 1920, 1080, 1.0);
                p.magnify = magnify;
                let l = p.layout().unwrap();
                if l.room.0 < 1.0 && l.room.1 < 1.0 {
                    let (w, h, ..) = crop_of(&p);
                    let bars = (window.0 as f64 - window.1 as f64 * w as f64 / h as f64).abs();
                    assert!(bars < 3.0, "{bars:.1} px of bars at {window:?}, {magnify}×");
                }
            }
        }
    }

    #[test]
    fn the_pointer_finds_dvd_pixels_through_bars_crop_and_rotation() {
        // An anamorphic 16:9 PAL picture in a 4:3 window: bars above and below.
        let mut p = picture((1200, 900), 720, 576, 64.0 / 45.0);
        assert_eq!(p.pixel_at((0.5, 0.5)), Some((360, 288)));
        assert_eq!(p.pixel_at((0.5, 0.05)), None);
        // 900 px high with 112.5 px bars: a quarter down the picture.
        assert_eq!(p.pixel_at((0.0, (112.5 + 168.75) / 900.0)), Some((0, 144)));
        // Cropped to the window's 4:3, the picture fills it and loses its sides.
        p.crop = Some("4:3".into());
        assert_eq!(p.pixel_at((0.0, 0.0)), Some((90, 0)));
        p.transform = Transform::Rotate180;
        assert_eq!(p.pixel_at((0.0, 0.0)), Some((630, 576)));
        p.transform = Transform::None;
        // Zoomed in, only the middle is there to point at.
        p.crop = None;
        p.magnify = 4.0;
        let (x, _) = p.pixel_at((0.0, 0.5)).unwrap();
        assert!((269..=271).contains(&x), "{x}");
    }

    #[test]
    fn a_turned_phone_video_pans_the_way_it_looks() {
        // Stored 1920×1080, shown upright 1080×1920 (EXIF's "right top").
        let mut p = picture((1080, 1920), 1920, 1080, 1.0);
        p.source.as_mut().unwrap().orientation = 6;
        p.magnify_to(2.0, (0.5, 0.5));
        // Its left edge, upright, is the stored picture's last rows.
        p.pan((5.0, 0.0));
        let (w, h, x, y) = crop_of(&p);
        assert_eq!((w, h), (960, 540));
        assert_eq!((x, y), (480, 540));
    }

    /// As measured on screen with libVLC 3.0.24.
    #[test]
    fn a_video_turned_under_effects_is_placed_on_its_side() {
        // A PAL DVD's pixels aren't square; it's 16:9 like the other.
        for (w, h, sar) in [(1280, 720, 1.0), (720, 576, 64.0 / 45.0)] {
            let mut p = picture((1280, 770), w, h, sar);
            p.transform = Transform::Rotate90;
            // 9:16 in the middle, so 433 pixels wide. Its top left is the video's bottom left.
            let left = (1280.0 - 770.0 * 9.0 / 16.0) / 2.0 / 1280.0;
            assert_eq!(p.pixel_at((left - 0.001, 0.0)), None);
            let (x, y) = p.pixel_at((left + 0.0001, 0.0)).unwrap();
            assert!(x == 0 && y >= h as i32 - 2, "{x},{y}");
            // Twice that still fits across; half shows from top to bottom,
            // which libVLC cuts from the frame as if it weren't turned.
            p.magnify_to(2.0, (0.5, 0.5));
            assert_eq!(crop_of(&p), (w, h / 2, 0, h / 4));
            // The bottom of what shows is three quarters along the video.
            let (x, y) = p.pixel_at((0.5, 0.9999)).unwrap();
            assert!((x - w as i32 * 3 / 4).abs() <= 1 && (y - h as i32 / 2).abs() <= 1, "{x},{y}");
            // Not turned any more, it's wide again.
            p.transform = Transform::FlipHorizontal;
            assert!(crop_of(&p).0 < w);
        }
    }

    #[test]
    fn steps_go_there_and_back() {
        let mut p = picture((1280, 720), 1920, 1080, 1.0);
        for _ in 0..40 {
            p.magnify_to(p.step(1), (0.5, 0.5));
        }
        assert_eq!(p.magnify, MAX_MAGNIFY);
        for _ in 0..40 {
            p.magnify_to(p.step(-1), (0.5, 0.5));
        }
        assert_eq!(p.magnify, MIN_MAGNIFY);
        while p.magnify < 1.0 {
            p.magnify_to(p.step(1), (0.5, 0.5));
        }
        assert_eq!(p.magnify, 1.0);
    }
}
