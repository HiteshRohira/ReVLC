//! How loud what's heard is, from low to high: the player's bars for music,
//! podcasts and radio. Where the sound comes from is in `vlc_sound.rs`.

use serde::Serialize;

/// How many parts the sound is split in, from low to high.
pub const BANDS: usize = 16;
/// Looks at the sound this many times a second,
const PER_SECOND: u32 = 30;
/// this many samples at a time (43 ms of most sound).
const WINDOW: usize = 2048;
/// The parts go from here to here, each as much higher than the last.
const LOW: f32 = 100.0;
const HIGH: f32 = 9_000.0;
/// What counts as silence, and as loudest, in dB. Speech in a podcast is
/// mostly about halfway.
const SILENT: f32 = -60.0;
const LOUD: f32 = -6.0;

/// The sound at one moment.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Frame {
    /// How long until it's heard, in ms.
    pub wait: f64,
    /// 0 (silent) to 100 (as loud as it gets).
    pub bands: [u8; BANDS],
}

/// Puts pieces of sound together and splits it into [`BANDS`].
#[derive(Default)]
pub struct Analyser {
    samples: Vec<f32>,
    /// When the first of `samples` is heard, in µs.
    at: i64,
    rate: u32,
}

impl Analyser {
    /// Adds sound that's heard at `at` (µs), and gives what it completes.
    pub fn add(&mut self, at: i64, rate: u32, mono: &[f32], mut found: impl FnMut(i64, [u8; BANDS])) {
        let next = self.at + micros(self.samples.len(), self.rate);
        // Elsewhere after a seek, or something else.
        if rate != self.rate || (at - next).abs() > 60_000 {
            self.samples.clear();
        }
        if self.samples.is_empty() {
            (self.at, self.rate) = (at, rate);
        }
        self.samples.extend_from_slice(mono);
        let step = (rate / PER_SECOND).max(1) as usize;
        let mut from = 0;
        while from + WINDOW <= self.samples.len() {
            let window = &self.samples[from..from + WINDOW];
            found(self.at + micros(from + WINDOW / 2, rate), bands(window, rate));
            from += step;
        }
        let from = from.min(self.samples.len());
        self.samples.drain(..from);
        self.at += micros(from, rate);
    }
}

fn micros(samples: usize, rate: u32) -> i64 {
    samples as i64 * 1_000_000 / i64::from(rate.max(1))
}

fn bands(window: &[f32], rate: u32) -> [u8; BANDS] {
    let n = window.len();
    let mut re: Vec<f32> = window
        .iter()
        .enumerate()
        // A Hann window, so that a tone stays in its own part.
        .map(|(i, s)| if s.is_finite() { s * (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()) } else { 0.0 })
        .collect();
    let mut im = vec![0.0; n];
    fft(&mut re, &mut im);
    let edge = |k: usize| LOW * (HIGH / LOW).powf(k as f32 / BANDS as f32) * n as f32 / rate as f32;
    std::array::from_fn(|k| {
        let from = (edge(k).round() as usize).clamp(1, n / 2 - 1);
        let to = (edge(k + 1).round() as usize).clamp(from + 1, n / 2);
        // A full-scale sine is 0 dB: its peak is a quarter of the window, in
        // three places (1, ½ and ½ of it).
        let power: f32 = (from..to).map(|i| re[i] * re[i] + im[i] * im[i]).sum::<f32>() / (n as f32 / 4.0).powi(2) / 1.5;
        // Sound has less of the high parts, so they count for more.
        let db = 10.0 * power.max(1e-12).log10() + k as f32 * 0.6;
        (((db - SILENT) / (LOUD - SILENT)).clamp(0.0, 1.0) * 100.0) as u8
    })
}

/// The Fourier transform, in place, for a length that's a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    let bits = n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - bits);
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut half = 1;
    while half < n {
        for k in 0..half {
            let (sin, cos) = (-std::f32::consts::PI * k as f32 / half as f32).sin_cos();
            for a in (k..n).step_by(half * 2) {
                let b = a + half;
                let (x, y) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                (re[a], im[a]) = (re[a] + x, im[a] + y);
            }
        }
        half *= 2;
    }
}

/// What the player's page is about to hear; `null` if that can't be known.
#[tauri::command]
pub(crate) async fn player_sound(player: super::Player) -> Result<Option<Vec<Frame>>, String> {
    super::off_main(player, |core| core.engine.sound()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tone_shows_in_its_own_part_at_its_own_time_and_silence_shows_nothing() {
        let rate = 48_000;
        let tone = |hz: f32, volume: f32| (0..rate).map(|i| volume * (std::f32::consts::TAU * hz * i as f32 / rate as f32).sin()).collect::<Vec<_>>();
        let mut analyser = Analyser::default();
        let mut frames = Vec::new();
        // In pieces, as it comes: a second of 1 kHz, a second of nothing.
        let sound: Vec<f32> = tone(1_000.0, 0.5).into_iter().chain(tone(0.0, 0.0)).collect();
        for (i, piece) in sound.chunks(1_152).enumerate() {
            analyser.add(5_000_000 + micros(i * 1_152, rate as u32), rate as u32, piece, |at, b| frames.push((at, b)));
        }
        assert!(frames.windows(2).all(|w| (33_000..34_000).contains(&(w[1].0 - w[0].0))));
        let k = (0..BANDS).max_by_key(|&k| frames[5].1[k]).unwrap();
        let edge = |k: usize| LOW * (HIGH / LOW).powf(k as f32 / BANDS as f32);
        assert!(frames[5].1[k] > 80 && edge(k) < 1_050.0 && edge(k + 1) > 950.0, "{:?}", frames[5]);
        for (at, b) in &frames {
            let quiet = b.iter().all(|v| *v == 0);
            assert!(if *at < 5_970_000 { !quiet } else { *at < 6_030_000 || quiet }, "{at} {b:?}");
        }
        // A seek starts over rather than joining what doesn't follow.
        let mut next = Vec::new();
        analyser.add(20_000_000, rate as u32, &sound[..WINDOW], |at, _| next.push(at));
        assert_eq!(next, [20_000_000 + micros(WINDOW / 2, rate as u32)]);
    }
}
