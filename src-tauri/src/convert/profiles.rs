//! What a converted file or a stream is made of: container, codecs and their
//! settings, and VLC's ready-made profiles.
//!
//! Only combinations that came out right (checked with ffprobe against the
//! libVLC ReVLC ships, see scripts/prepare-libvlc.sh) are offered. Left out
//! of what VLC lists: DIV3, whose files don't decode cleanly, Motion JPEG
//! (no video is written) and VP9 (drops frames).

use serde::{Deserialize, Serialize};

use super::sout::Module;
use crate::engine::TrackInfo;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Container {
    #[default]
    Mp4,
    Mov,
    Mkv,
    Webm,
    Ts,
    Ps,
    Avi,
    Asf,
    Ogg,
    Flv,
    /// A bare audio stream.
    Mp3,
    Flac,
    Ac3,
    Wav,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VideoCodec {
    #[default]
    H264,
    H265,
    Mpeg4,
    Mpeg2,
    Mpeg1,
    Vp8,
    Theora,
    Wmv,
    Dirac,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioCodec {
    Aac,
    #[default]
    Mp3,
    Mp2,
    Ac3,
    Vorbis,
    Opus,
    Flac,
    Wma,
    Pcm,
}

/// What happens to the video, or the audio.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Left out.
    Off,
    /// Copied as it is, which is quick and loses nothing.
    Keep,
    #[default]
    Encode,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Video {
    pub mode: Mode,
    pub codec: VideoCodec,
    /// kb/s; 0 leaves it to `quality`, or to the encoder.
    pub bitrate: u32,
    /// H.264's constant rate factor, lower is better; 0 is the encoder's own.
    pub quality: u32,
    /// 0 keeps the source's; with only one set, the other follows.
    pub width: u32,
    pub height: u32,
    /// A factor like 0.5, used when neither width nor height is set; 0 is 1.
    pub scale: f64,
    /// 0 keeps the source's.
    pub fps: f64,
    /// H.264's baseline profile, for old phones and players.
    pub baseline: bool,
    pub deinterlace: bool,
    pub denoise: bool,
    pub sharpen: bool,
    /// Draw the subtitles into the picture.
    pub subtitles: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Audio {
    pub mode: Mode,
    pub codec: AudioCodec,
    /// kb/s; 0 leaves it to the encoder.
    pub bitrate: u32,
    /// 0 keeps the source's.
    pub channels: u32,
    /// Hz; 0 keeps the source's.
    pub rate: u32,
    /// Evens out the volume.
    pub normalize: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Profile {
    pub container: Container,
    pub video: Video,
    pub audio: Audio,
}

/// A profile in the list, VLC's or one the user saved.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Named {
    pub id: String,
    pub name: String,
    pub profile: Profile,
}

/// What a container can hold, for the dialog.
#[derive(Clone, Debug, Serialize)]
pub struct ContainerInfo {
    pub id: Container,
    pub name: &'static str,
    pub video: &'static [VideoCodec],
    pub audio: &'static [AudioCodec],
    /// Whether it can be sent over HTTP, and over RTP, RTSP and UDP.
    pub http: bool,
    pub network: bool,
}

pub const CONTAINERS: [Container; 14] = {
    use Container::*;
    [Mp4, Mkv, Webm, Mov, Ts, Ps, Avi, Asf, Ogg, Flv, Mp3, Flac, Ac3, Wav]
};

impl Container {
    pub fn info(self) -> ContainerInfo {
        use AudioCodec::*;
        use VideoCodec::*;
        let (name, video, audio): (_, &'static [VideoCodec], &'static [AudioCodec]) = match self {
            Self::Mp4 => ("MP4", &[H264, H265, Mpeg4], &[Aac, AudioCodec::Mp3, AudioCodec::Ac3]),
            Self::Mov => ("QuickTime (MOV)", &[H264, H265, Mpeg4], &[Aac, AudioCodec::Mp3]),
            Self::Mkv => ("Matroska (MKV)", &[H264, Mpeg4, Mpeg2, Vp8, Theora], &[Aac, AudioCodec::Mp3, AudioCodec::Ac3, Vorbis, Opus]),
            Self::Webm => ("WebM", &[Vp8], &[Vorbis, Opus]),
            Self::Ts => ("MPEG-TS", &[H264, H265, Mpeg4, Mpeg2, Dirac], &[Aac, AudioCodec::Mp3, Mp2, AudioCodec::Ac3]),
            Self::Ps => ("MPEG-PS (MPG)", &[Mpeg2, Mpeg1], &[Mp2, AudioCodec::Ac3]),
            Self::Avi => ("AVI", &[Mpeg4], &[AudioCodec::Mp3, AudioCodec::Ac3, Pcm]),
            Self::Asf => ("Windows Media (WMV)", &[Wmv], &[Wma, AudioCodec::Mp3]),
            Self::Ogg => ("Ogg", &[Theora], &[Vorbis, Opus, AudioCodec::Flac]),
            Self::Flv => ("Flash (FLV)", &[H264], &[Aac, AudioCodec::Mp3]),
            Self::Mp3 => ("MP3", &[], &[AudioCodec::Mp3]),
            Self::Flac => ("FLAC", &[], &[AudioCodec::Flac]),
            Self::Ac3 => ("AC-3", &[], &[AudioCodec::Ac3]),
            Self::Wav => ("WAV", &[], &[Pcm]),
        };
        // The index of an MP4, MOV or AVI file is written at the end, by
        // going back in the file; FLAC and WAV fill in their length so.
        let http = matches!(self, Self::Ts | Self::Webm | Self::Ogg | Self::Flv | Self::Asf | Self::Mp3);
        ContainerInfo { id: self, name, video, audio, http, network: self == Self::Ts }
    }

    /// Adds the muxer to an output module.
    pub fn mux(self, output: Module) -> Module {
        let ffmpeg = |format| [Module::new("avformat").word("mux", format)];
        match self {
            Self::Mp4 => output.word("mux", "mp4"),
            Self::Mov => output.word("mux", "mov"),
            Self::Mkv => output.chain("mux", &ffmpeg("matroska")),
            Self::Webm => output.chain("mux", &ffmpeg("webm")),
            Self::Flv => output.chain("mux", &ffmpeg("flv")),
            Self::Ts => output.word("mux", "ts"),
            Self::Ps => output.word("mux", "ps"),
            Self::Avi => output.word("mux", "avi"),
            Self::Asf => output.word("mux", "asf"),
            Self::Ogg => output.word("mux", "ogg"),
            Self::Mp3 | Self::Flac | Self::Ac3 => output.word("mux", "raw"),
            Self::Wav => output.word("mux", "wav"),
        }
    }

    /// Whether it can hold more than one audio track.
    pub fn many_audio(self) -> bool {
        matches!(self, Self::Mp4 | Self::Mov | Self::Mkv | Self::Ts)
    }

    /// Whether libVLC writes subtitles that are kept into it.
    pub fn subtitles(self) -> bool {
        matches!(self, Self::Mp4 | Self::Mov)
    }

    /// The file name extension; audio on its own has another in some.
    pub fn extension(self, video: bool) -> &'static str {
        match self {
            Self::Mp4 if video => "mp4",
            Self::Mp4 => "m4a",
            Self::Mov => "mov",
            Self::Mkv if video => "mkv",
            Self::Mkv => "mka",
            Self::Webm => "webm",
            Self::Ts => "ts",
            Self::Ps => "mpg",
            Self::Avi => "avi",
            Self::Asf if video => "wmv",
            Self::Asf => "wma",
            Self::Ogg if video => "ogv",
            Self::Ogg => "ogg",
            Self::Flv => "flv",
            Self::Mp3 => "mp3",
            Self::Flac => "flac",
            Self::Ac3 => "ac3",
            Self::Wav => "wav",
        }
    }
}

impl VideoCodec {
    fn fourcc(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::H265 => "hevc",
            Self::Mpeg4 => "mp4v",
            Self::Mpeg2 => "mp2v",
            Self::Mpeg1 => "mp1v",
            Self::Vp8 => "VP80",
            Self::Theora => "theo",
            Self::Wmv => "WMV2",
            Self::Dirac => "drac",
        }
    }

    /// Whether the encoder aims for a quality of its own without a bitrate.
    fn has_quality(self) -> bool {
        matches!(self, Self::H264 | Self::H265)
    }
}

impl AudioCodec {
    fn fourcc(self) -> &'static str {
        match self {
            Self::Aac => "mp4a",
            // Not VLC's "mpga", which picks the MP2 encoder.
            Self::Mp3 => "mp3",
            Self::Mp2 => "mpga",
            Self::Ac3 => "a52",
            Self::Vorbis => "vorb",
            Self::Opus => "opus",
            Self::Flac => "flac",
            Self::Wma => "wma2",
            Self::Pcm => "s16l",
        }
    }

    fn lossless(self) -> bool {
        matches!(self, Self::Flac | Self::Pcm)
    }
}

impl Profile {
    /// Says what's wrong with a profile, or puts its numbers in range.
    pub fn check(mut self) -> Result<Self, String> {
        let info = self.container.info();
        let (video, audio) = (&mut self.video, &mut self.audio);
        if info.video.is_empty() {
            video.mode = Mode::Off;
        }
        if video.mode == Mode::Off && audio.mode == Mode::Off {
            return Err("Choose video or audio to keep".into());
        }
        if video.mode == Mode::Encode && !info.video.contains(&video.codec) {
            return Err(format!("{} can't hold that video codec", info.name));
        }
        if audio.mode == Mode::Encode && !info.audio.contains(&audio.codec) {
            return Err(format!("{} can't hold that audio codec", info.name));
        }
        if video.subtitles && video.mode != Mode::Encode {
            return Err("Subtitles can only be drawn into video that is converted".into());
        }
        // Most encoders have no default worth using.
        if video.bitrate == 0 && !video.codec.has_quality() {
            video.bitrate = 2000;
        }
        video.bitrate = video.bitrate.min(200_000);
        video.quality = video.quality.min(51);
        // Encoders take even sizes only.
        video.width = video.width.min(8192) & !1;
        video.height = video.height.min(8192) & !1;
        let within = |n: f64, max: f64| if n.is_finite() { n.clamp(0.0, max) } else { 0.0 };
        video.scale = within(video.scale, 4.0);
        video.fps = within(video.fps, 240.0);
        audio.bitrate = audio.bitrate.min(1024);
        audio.channels = audio.channels.min(8);
        if audio.rate != 0 {
            audio.rate = audio.rate.clamp(8000, 192_000);
        }
        // Opus only knows these; libVLC gives up on others.
        if audio.codec == AudioCodec::Opus && ![0, 8000, 12000, 16000, 24000, 48000].contains(&audio.rate) {
            audio.rate = 48_000;
        }
        Ok(self)
    }

    /// The profile with its size and frame rate set to what the encoder
    /// takes, for a source that has none of these. Without a word to anyone,
    /// libVLC leaves the video out when its encoder refuses it.
    pub fn fitted(mut self, source: &TrackInfo) -> Self {
        let video = &mut self.video;
        // The sizes x265 takes.
        const STEP: u32 = 8;
        if video.codec == VideoCodec::H265 && source.width > 0 && source.height > 0 {
            let (w, h) = (f64::from(source.width), f64::from(source.height));
            let scale = match (video.width, video.height) {
                (0, 0) if video.scale > 0.0 => video.scale,
                (0, 0) => 1.0,
                (width, 0) => f64::from(width) / w,
                (_, height) => f64::from(height) / h,
            };
            let round = |set: u32, size: f64| {
                let size = if set > 0 { f64::from(set) } else { size * scale };
                ((size / f64::from(STEP)).round().max(1.0) as u32) * STEP
            };
            (video.width, video.height) = (round(video.width, w), round(video.height, h));
        }
        // MPEG-4 can't write a rate like the 500000/20833 that Matroska's
        // rounded frame times come to.
        if video.codec == VideoCodec::Mpeg4 && video.fps == 0.0 && source.fps > 0.0 {
            video.fps = (f64::from(source.fps) * 1000.0).round() / 1000.0;
        }
        self
    }

    pub fn has_video(&self) -> bool {
        self.video.mode != Mode::Off
    }

    /// The module that converts, or `None` when everything is kept as it is.
    /// `live` puts keeping up with playback before the smallest size.
    pub fn transcode(&self, live: bool) -> Option<Module> {
        let (video, audio) = (&self.video, &self.audio);
        let mut m = Module::new("transcode");
        if video.mode == Mode::Encode {
            m = m.word("vcodec", video.codec.fourcc());
            if video.bitrate > 0 {
                // libVLC takes a number under 16000 as kb/s, and any other as
                // bits a second. (For sound that starts at 4000, which no
                // bitrate here reaches.)
                m = m.number("vb", if video.bitrate < 16_000 { video.bitrate } else { video.bitrate * 1000 });
            }
            let encoder = match video.codec {
                VideoCodec::H264 => Some({
                    let mut x264 = Module::new("x264");
                    if video.bitrate == 0 && video.quality > 0 {
                        x264 = x264.number("crf", video.quality);
                    }
                    if live {
                        // A picture can only start at a keyframe, and x264's
                        // default is up to 250 frames for who joins to wait.
                        x264 = x264.word("preset", "veryfast").number("keyint", 50);
                    }
                    if video.baseline { x264.word("profile", "baseline") } else { x264 }
                }),
                // Twice as quick as its default, for the same size.
                VideoCodec::Vp8 => Some(Module::new("vpx").number("quality-mode", 1)),
                _ => None,
            };
            if let Some(encoder) = encoder {
                m = m.chain("venc", &[encoder]);
            }
            if video.width > 0 || video.height > 0 {
                if video.width > 0 {
                    m = m.number("width", video.width);
                }
                if video.height > 0 {
                    m = m.number("height", video.height);
                }
            } else if video.scale > 0.0 && video.scale != 1.0 {
                m = m.number("scale", video.scale);
            }
            if video.fps > 0.0 {
                m = m.number("fps", video.fps);
            }
            if video.deinterlace {
                m = m.flag("deinterlace").chain("deinterlace-module", &[Module::new("deinterlace").word("mode", "yadif")]);
            }
            let mut filters = Vec::new();
            if video.denoise {
                filters.push(Module::new("hqdn3d"));
            }
            if video.sharpen {
                filters.push(Module::new("sharpen").number("sigma", 0.5));
            }
            if !filters.is_empty() {
                m = m.chain("vfilter", &filters);
            }
            if video.subtitles {
                m = m.flag("soverlay");
            }
        }
        if audio.mode == Mode::Encode {
            m = m.word("acodec", audio.codec.fourcc());
            if audio.bitrate > 0 && !audio.codec.lossless() {
                m = m.number("ab", audio.bitrate);
            }
            if audio.codec == AudioCodec::Aac {
                // The encoder's default way takes seconds to settle in
                // libVLC, and can be heard until then.
                m = m.chain("aenc", &[Module::new("avcodec").text("options", "{aac_coder=fast}")]);
            }
            if audio.channels > 0 {
                m = m.number("channels", audio.channels);
            }
            if audio.rate > 0 {
                m = m.number("samplerate", audio.rate);
            }
            if audio.normalize {
                m = m.word("afilter", "normvol");
            }
        }
        (m != Module::new("transcode")).then_some(m)
    }

    /// Options picking which of the source's tracks are used. `audio_all`
    /// takes every audio track instead of the first (or the preferred
    /// language's), `subtitle` a subtitle track by its place in the list.
    pub fn track_options(&self, audio_all: bool, subtitle: Option<u32>) -> Vec<String> {
        // The user's own settings may turn video, audio or streaming parts off.
        let on = |name: &str, on: bool| format!(":{}{name}", if on { "" } else { "no-" });
        // Every track also means every video and subtitle track.
        let all = audio_all && self.container.many_audio() && !self.video.subtitles;
        let subtitles = self.video.subtitles || (all && self.container.subtitles() && self.has_video());
        let mut options = vec![
            on("sout-video", self.has_video()),
            on("sout-audio", self.audio.mode != Mode::Off),
            on("sout-spu", subtitles),
            on("sout-all", all),
        ];
        if self.video.subtitles
            && let Some(n) = subtitle
        {
            options.push(format!(":sub-track={n}"));
        }
        options
    }

    /// Bytes a second the result is likely to take, or `None` when it isn't
    /// set by the profile (kept tracks, constant quality, lossless audio).
    pub fn rate(&self) -> Option<u64> {
        let video = match self.video.mode {
            Mode::Off => 0,
            Mode::Encode if self.video.bitrate > 0 => self.video.bitrate,
            _ => return None,
        };
        let audio = match self.audio.mode {
            Mode::Off => 0,
            Mode::Encode if self.audio.codec.lossless() => return None,
            Mode::Encode => self.audio.bitrate.max(128),
            Mode::Keep => return None,
        };
        Some(u64::from(video + audio) * 1000 / 8)
    }
}

/// The default, then VLC's profiles, in its order. Its "MP3" ones ask for a
/// codec that comes out as MP2; these really are MP3.
pub fn builtin() -> Vec<Named> {
    use Container as C;
    let video = |codec, bitrate| Video { codec, bitrate, ..Video::default() };
    let sized = |bitrate, width, height| Video { width, height, ..video(VideoCodec::H264, bitrate) };
    let audio = |codec, bitrate| Audio { codec, bitrate, channels: 2, rate: 44_100, ..Audio::default() };
    let none = || Video { mode: Mode::Off, ..Video::default() };
    let mp3 = |bitrate| audio(AudioCodec::Mp3, bitrate);
    let keep = |container| {
        let video = Video { mode: Mode::Keep, ..Video::default() };
        (container, video, Audio { mode: Mode::Keep, ..Audio::default() })
    };
    let list: Vec<(&str, &str, (Container, Video, Audio))> = vec![
        // VLC's own default is the next one, but Apple's players have no sound
        // for MP3 in an MP4 file, and don't open one with only that.
        ("h264-aac-mp4", "Video - H.264 + AAC (MP4)", (C::Mp4, video(VideoCodec::H264, 0), Audio { rate: 48_000, ..audio(AudioCodec::Aac, 192) })),
        ("h264-mp4", "Video - H.264 + MP3 (MP4)", (C::Mp4, video(VideoCodec::H264, 0), mp3(128))),
        ("vp8-webm", "Video - VP8 + Vorbis (WebM)", (C::Webm, video(VideoCodec::Vp8, 2000), audio(AudioCodec::Vorbis, 128))),
        ("h264-ts", "Video - H.264 + MP3 (TS)", (C::Ts, video(VideoCodec::H264, 800), mp3(128))),
        ("h265-mp4", "Video - H.265 + MP3 (MP4)", (C::Mp4, video(VideoCodec::H265, 0), mp3(128))),
        ("theora-ogg", "Video - Theora + Vorbis (OGG)", (C::Ogg, video(VideoCodec::Theora, 800), audio(AudioCodec::Vorbis, 128))),
        ("mpeg2-ts", "Video - MPEG-2 + MPGA (TS)", (C::Ts, video(VideoCodec::Mpeg2, 800), audio(AudioCodec::Mp2, 128))),
        ("dirac-ts", "Video - Dirac + MP3 (TS)", (C::Ts, video(VideoCodec::Dirac, 800), mp3(128))),
        ("wmv-asf", "Video - WMV + WMA (ASF)", (C::Asf, video(VideoCodec::Wmv, 800), audio(AudioCodec::Wma, 128))),
        ("vorbis", "Audio - Vorbis (OGG)", (C::Ogg, none(), audio(AudioCodec::Vorbis, 128))),
        ("mp3", "Audio - MP3", (C::Mp3, none(), mp3(128))),
        ("flac", "Audio - FLAC", (C::Flac, none(), audio(AudioCodec::Flac, 0))),
        ("cd", "Audio - CD (WAV)", (C::Wav, none(), audio(AudioCodec::Pcm, 0))),
        ("tv-720p", "Video for MPEG4 720p TV/device", (C::Mp4, sized(1500, 1280, 720), mp3(192))),
        ("tv-1080p", "Video for MPEG4 1080p TV/device", (C::Mp4, sized(3500, 1920, 1080), mp3(192))),
        ("divx", "Video for DivX compatible player", (C::Avi, Video { width: 720, height: 576, ..video(VideoCodec::Mpeg4, 900) }, mp3(128))),
        ("ipod-sd", "Video for iPod SD", (C::Mp4, sized(600, 320, 180), mp3(128))),
        ("ipod-hd", "Video for iPod HD/iPhone/PSP", (C::Mp4, sized(700, 480, 272), mp3(128))),
        (
            "android-low",
            "Video for Android SD Low",
            (C::Mp4, Video { fps: 12.0, baseline: true, ..sized(56, 176, 144) }, Audio { channels: 1, ..mp3(24) }),
        ),
        ("android-high", "Video for Android SD High", (C::Mp4, Video { baseline: true, ..sized(500, 480, 360) }, mp3(128))),
        ("android-hd", "Video for Android HD", (C::Mp4, Video { baseline: true, ..sized(2000, 1280, 720) }, mp3(192))),
        ("youtube-sd", "Video for YouTube SD", (C::Mp4, sized(800, 640, 480), mp3(128))),
        ("youtube-hd", "Video for YouTube HD", (C::Mp4, sized(1500, 1280, 720), mp3(128))),
        // VLC has no profile for these, though it can do them ("Dump raw
        // input" and an edited profile); they're the quickest conversions.
        ("keep-mp4", "Keep the original quality (MP4)", keep(C::Mp4)),
        ("keep-mkv", "Keep the original quality (MKV)", keep(C::Mkv)),
        ("keep-ts", "Keep the original quality (TS)", keep(C::Ts)),
    ];
    list.into_iter()
        .map(|(id, name, (container, video, audio))| Named {
            id: id.into(),
            name: name.into(),
            profile: Profile { container, video, audio },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::sout::chain;

    fn written(profile: &Profile) -> String {
        profile.transcode(false).map(|m| chain(&[m])).unwrap_or_default()
    }

    #[test]
    fn every_profile_is_valid_and_distinct() {
        let all = builtin();
        for (i, named) in all.iter().enumerate() {
            let checked = named.profile.clone().check().unwrap_or_else(|e| panic!("{}: {e}", named.name));
            assert_eq!(checked, named.profile, "{}", named.name);
            assert!(all[..i].iter().all(|n| n.id != named.id && n.name != named.name));
        }
        // The dialog and saved files name them the same way.
        let json = serde_json::to_value(&all[0]).unwrap();
        assert_eq!(json["profile"]["container"], "mp4");
        assert_eq!(serde_json::from_value::<Named>(json).unwrap().profile, all[0].profile);
    }

    #[test]
    fn writes_transcoding() {
        let of = |id: &str| written(&builtin().into_iter().find(|n| n.id == id).unwrap().profile);
        assert_eq!(
            of("h264-aac-mp4"),
            r"transcode{vcodec=h264,venc='x264',acodec=mp4a,ab=192,aenc='avcodec{options=\'{aac_coder=fast}\'}',channels=2,samplerate=48000}"
        );
        assert_eq!(of("h264-mp4"), "transcode{vcodec=h264,venc='x264',acodec=mp3,ab=128,channels=2,samplerate=44100}");
        assert_eq!(of("vp8-webm"), "transcode{vcodec=VP80,vb=2000,venc='vpx{quality-mode=1}',acodec=vorb,ab=128,channels=2,samplerate=44100}");
        assert_eq!(
            of("android-low"),
            "transcode{vcodec=h264,vb=56,venc='x264{profile=baseline}',width=176,height=144,fps=12,acodec=mp3,ab=24,channels=1,samplerate=44100}"
        );
        assert_eq!(of("flac"), "transcode{acodec=flac,channels=2,samplerate=44100}");
        assert_eq!(of("keep-mkv"), "");
        // What's typed is always kb/s, on both sides of where libVLC changes its mind.
        for (typed, vb) in [(15_999, "vb=15999,"), (16_000, "vb=16000000,"), (200_000, "vb=200000000,")] {
            let mut p = Profile::default();
            p.video.bitrate = typed;
            assert!(written(&p.check().unwrap()).contains(vb), "{typed}");
        }
        let mut p = Profile::default();
        p.video = Video { quality: 20, scale: 0.5, deinterlace: true, denoise: true, sharpen: true, subtitles: true, ..p.video };
        p.audio.mode = Mode::Keep;
        assert_eq!(
            written(&p),
            "transcode{vcodec=h264,venc='x264{crf=20}',scale=0.5,deinterlace,deinterlace-module='deinterlace{mode=yadif}',vfilter='hqdn3d:sharpen{sigma=0.5}',soverlay}"
        );
    }

    #[test]
    fn fits_what_encoders_take() {
        let source = TrackInfo { width: 1280, height: 534, fps: 24.00038, ..Default::default() };
        let of = |codec, width, height, scale| {
            let mut p = Profile::default();
            p.video = Video { codec, width, height, scale, ..p.video };
            let v = p.fitted(&source).video;
            (v.width, v.height, v.fps)
        };
        assert_eq!(of(VideoCodec::H265, 0, 0, 0.0), (1280, 536, 0.0));
        assert_eq!(of(VideoCodec::H265, 0, 0, 0.5), (640, 264, 0.0));
        assert_eq!(of(VideoCodec::H265, 854, 0, 0.0), (856, 360, 0.0));
        assert_eq!(of(VideoCodec::H265, 640, 482, 0.0), (640, 480, 0.0));
        assert_eq!(of(VideoCodec::Mpeg4, 0, 0, 0.0), (0, 0, 24.0));
        assert_eq!(of(VideoCodec::H264, 0, 0, 0.0), (0, 0, 0.0));
    }

    #[test]
    fn refuses_what_cannot_work() {
        let bad = |edit: fn(&mut Profile)| {
            let mut p = Profile::default();
            edit(&mut p);
            p.check().unwrap_err()
        };
        assert!(bad(|p| p.container = Container::Webm).contains("WebM"));
        assert!(bad(|p| p.audio.codec = AudioCodec::Vorbis).contains("audio codec"));
        assert!(bad(|p| (p.video.mode, p.audio.mode) = (Mode::Off, Mode::Off)).contains("video or audio"));
        assert!(bad(|p| (p.video.mode, p.video.subtitles) = (Mode::Keep, true)).contains("Subtitles"));
        // An audio-only container drops the video rather than failing.
        let mut p = Profile { container: Container::Mp3, ..Profile::default() };
        p.video.width = 641;
        p.video.fps = f64::NAN;
        p.audio.rate = 1;
        let p = p.check().unwrap();
        assert_eq!((p.video.mode, p.video.width, p.video.fps, p.audio.rate), (Mode::Off, 640, 0.0, 8000));
    }

    #[test]
    fn picks_tracks() {
        let mut p = Profile::default();
        assert_eq!(p.track_options(true, None), [":sout-video", ":sout-audio", ":sout-spu", ":sout-all"]);
        assert_eq!(p.track_options(false, None), [":sout-video", ":sout-audio", ":no-sout-spu", ":no-sout-all"]);
        p.video.subtitles = true;
        assert_eq!(p.track_options(true, Some(2)), [":sout-video", ":sout-audio", ":sout-spu", ":no-sout-all", ":sub-track=2"]);
        p = Profile { container: Container::Mp3, ..Profile::default() }.check().unwrap();
        assert_eq!(p.track_options(true, None), [":no-sout-video", ":sout-audio", ":no-sout-spu", ":no-sout-all"]);
    }
}
